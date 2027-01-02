#!/usr/bin/env python3
"""Offline replay & prompt-contract verification harness for Elnath local LLM NPCs.

Standard-library only. Validates recorded DecisionTape JSONL files against the
exact Rust contract in crates/elnath_client/src/npc_llm.rs:
- schema version & strict field sets (deny unknown / duplicate JSON keys)
- canonical SHA-256 context_hash integrity
- bounded UTF-8 reply length, control-char/BiDi & SFW policy checks
- deterministic authored fallback coverage and offline replay equivalence
- optional loopback-only probe of a local llama-server (--probe-loopback)

Strictly presentation/proposal-only: never mutates authoritative simulation state.
"""

from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import http.client
import json
from pathlib import Path
import re
import socket
import sys
from typing import Any
from urllib.parse import urlsplit

DECISION_TAPE_SCHEMA_VERSION = 1
DECISION_TAPE_SCHEMA_VERSION_V2 = 2
SUPPORTED_SCHEMA_VERSIONS = frozenset(
    {DECISION_TAPE_SCHEMA_VERSION, DECISION_TAPE_SCHEMA_VERSION_V2}
)

DEFAULT_LOOPBACK_ENDPOINT = "http://127.0.0.1:8080/v1/chat/completions"
DEFAULT_MODEL_NAME = "local-npc"

DEFAULT_TIMEOUT_MS = 1_500
MIN_TIMEOUT_MS = 50
MAX_TIMEOUT_MS = 10_000

DEFAULT_MAX_RESPONSE_BYTES = 16_384
MAX_RESPONSE_BYTES_LIMIT = 65_536

MAX_LINE_CHARS = 180
MAX_LINE_BYTES = 512
MAX_PROPOSAL_TARGET_CHARS = 48
MAX_PROPOSAL_TARGET_BYTES = 128
MAX_RESIDENT_ID_CHARS = 64
MAX_TAPE_RECORDS = 10_000
MAX_TAPE_LINE_BYTES = 8_192
MAX_TAPE_FILE_BYTES = MAX_TAPE_RECORDS * MAX_TAPE_LINE_BYTES
U64_MAX = (1 << 64) - 1

VALID_MOODS = frozenset({"calm", "warm", "guarded", "weary", "curious", "concerned"})
VALID_EXPRESSION_HINTS = frozenset(
    {"neutral", "happy", "relaxed", "surprised", "angry", "sad"}
)
VALID_PROPOSAL_KINDS = frozenset(
    {
        "none",
        "wave",
        "bow",
        "offer_direction",
        "mention_craft",
        "suggest_shelter",
        "express_thanks",
    }
)
VALID_SOURCES = frozenset({"local_llm", "authored_fallback", "recorded_tape"})
VALID_SEAT_KINDS = frozenset({"human", "ai_resident", "ai_visitor"})
VALID_POLICY_VERDICTS = frozenset(
    {
        "accepted",
        "fallback_authored",
        "rejected_whitelist",
        "rejected_injection",
        "rejected_stale",
        "rejected_policy",
    }
)
VALID_FALLBACK_REASONS = frozenset(
    {
        "offline",
        "timeout",
        "response_too_large",
        "malformed_json",
        "policy_violation",
        "transport_error",
        "non_loopback_refused",
    }
)
BLOCKED_SFW_TOKENS = frozenset(
    {
        "nsfw",
        "erotica",
        "erotic",
        "explicit",
        "porn",
        "pornography",
        "hentai",
        "lewd",
        "nude",
        "nudity",
        "sexually",
        "fetish",
    }
)

CONTEXT_KEYS = frozenset(
    {
        "memory_summaries",
        "mood",
        "personality_tags",
        "player_action",
        "player_utterance",
        "region_time",
        "region_weather",
        "resident_id",
    }
)
RECORD_REQUIRED_KEYS = frozenset(
    {"schema_version", "tick", "resident_id", "context_hash", "reply", "source"}
)
RECORD_ALLOWED_KEYS = RECORD_REQUIRED_KEYS | {"fallback_reason"}
V2_PROVENANCE_KEYS = frozenset({"seat_kind", "observation_digest", "policy_verdict"})
RECORD_V2_REQUIRED_KEYS = RECORD_REQUIRED_KEYS | V2_PROVENANCE_KEYS
RECORD_V2_ALLOWED_KEYS = RECORD_ALLOWED_KEYS | V2_PROVENANCE_KEYS
REPLY_REQUIRED_KEYS = frozenset({"line", "mood", "expression_hint"})
REPLY_ALLOWED_KEYS = REPLY_REQUIRED_KEYS | {"proposal"}
PROPOSAL_ALLOWED_KEYS = frozenset({"kind", "target"})

_HEX64_RE = re.compile(r"\A[0-9a-f]{64}\Z")
_TOKEN_SPLIT_RE = re.compile(r"[^A-Za-z0-9]+")


class LoopbackPolicyError(ValueError):
    """Raised when a URL fails the strict loopback-only security guard."""


class DuplicateKeyError(ValueError):
    """Raised when a JSON object contains duplicate keys."""


class NonFiniteJsonError(ValueError):
    """Raised when JSON contains NaN, Infinity, or -Infinity."""


def _reject_duplicate_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj: dict[str, Any] = {}
    for key, value in pairs:
        if key in obj:
            raise DuplicateKeyError(f"duplicate JSON key {key!r}")
        obj[key] = value
    return obj


def _reject_json_constant(token: str) -> Any:
    raise NonFiniteJsonError(f"non-finite JSON constant {token!r} is forbidden")


def loads_strict_json(raw: str) -> Any:
    return json.loads(
        raw,
        object_pairs_hook=_reject_duplicate_keys,
        parse_constant=_reject_json_constant,
    )


def is_forbidden_char(ch: str) -> bool:
    code = ord(ch)
    if code < 0x20 or (0x7F <= code <= 0x9F):
        return True
    if code == 0x061C or code == 0xFEFF:
        return True
    if 0x200B <= code <= 0x200F:
        return True
    if 0x202A <= code <= 0x202E or 0x2066 <= code <= 0x2069:
        return True
    return False


def has_forbidden_chars(text: str) -> bool:
    return any(is_forbidden_char(ch) for ch in text)


def sanitize_text(text: str, max_chars: int, max_bytes: int) -> str:
    out_chars: list[str] = []
    byte_len = 0
    pending_space = False
    for ch in text:
        if ch in ("\n", "\r", "\t", " "):
            if out_chars:
                pending_space = True
            continue
        if is_forbidden_char(ch):
            continue
        ch_bytes = len(ch.encode("utf-8"))
        space_add = 1 if pending_space else 0
        if (
            len(out_chars) + space_add + 1 > max_chars
            or byte_len + space_add + ch_bytes > max_bytes
        ):
            break
        if pending_space:
            out_chars.append(" ")
            byte_len += 1
            pending_space = False
        out_chars.append(ch)
        byte_len += ch_bytes
    return "".join(out_chars).rstrip()


def is_sfw_text(text: str) -> bool:
    for token in _TOKEN_SPLIT_RE.split(text):
        if token and token.lower() in BLOCKED_SFW_TOKENS:
            return False
    return True


def is_exact_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def is_u64(value: Any) -> bool:
    return is_exact_int(value) and 0 <= value <= U64_MAX


def split_lf_lines(text: str) -> list[str]:
    """Split strictly on LF (stripping optional trailing CR), matching Rust str::lines()."""
    if not text:
        return []
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    return [line[:-1] if line.endswith("\r") else line for line in lines]


def canonical_context_json(context: dict[str, Any]) -> str:
    return json.dumps(context, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def compute_context_hash(context: dict[str, Any]) -> str:
    canonical = canonical_context_json(context)
    return hashlib.sha256(canonical.encode("utf-8")).hexdigest()


def validate_context(context: Any) -> list[str]:
    errors: list[str] = []
    if not isinstance(context, dict):
        return ["context must be a JSON object"]
    keys = set(context.keys())
    missing = sorted(CONTEXT_KEYS - keys)
    extra = sorted(keys - CONTEXT_KEYS)
    if missing:
        errors.append(f"context missing fields: {', '.join(missing)}")
    if extra:
        errors.append(f"context has unknown fields: {', '.join(extra)}")
    if errors:
        return errors

    for list_key in ("memory_summaries", "personality_tags"):
        val = context[list_key]
        if not isinstance(val, list) or not all(isinstance(x, str) for x in val):
            errors.append(f"context.{list_key} must be an array of strings")
    if not isinstance(context["mood"], str) or context["mood"] not in VALID_MOODS:
        errors.append(f"context.mood invalid: {context['mood']!r}")
    for str_key in (
        "player_action",
        "player_utterance",
        "region_time",
        "region_weather",
        "resident_id",
    ):
        if not isinstance(context[str_key], str):
            errors.append(f"context.{str_key} must be a string")
    if isinstance(context.get("resident_id"), str) and (
        not context["resident_id"]
        or len(context["resident_id"]) > MAX_RESIDENT_ID_CHARS
        or has_forbidden_chars(context["resident_id"])
    ):
        errors.append("context.resident_id violates bounds or control-char rules")
    return errors


def validate_reply(reply: Any, prefix: str = "reply") -> list[str]:
    errors: list[str] = []
    if not isinstance(reply, dict):
        return [f"{prefix} must be a JSON object"]
    keys = set(reply.keys())
    missing = sorted(REPLY_REQUIRED_KEYS - keys)
    extra = sorted(keys - REPLY_ALLOWED_KEYS)
    if missing:
        errors.append(f"{prefix} missing fields: {', '.join(missing)}")
    if extra:
        errors.append(f"{prefix} has unknown fields: {', '.join(extra)}")

    line = reply.get("line")
    if not isinstance(line, str):
        errors.append(f"{prefix}.line must be a string")
    else:
        encoded = line.encode("utf-8")
        if not line:
            errors.append(f"{prefix}.line must be non-empty")
        if len(line) > MAX_LINE_CHARS:
            errors.append(
                f"{prefix}.line exceeds {MAX_LINE_CHARS} chars (got {len(line)})"
            )
        if len(encoded) > MAX_LINE_BYTES:
            errors.append(
                f"{prefix}.line exceeds {MAX_LINE_BYTES} bytes (got {len(encoded)})"
            )
        if has_forbidden_chars(line):
            errors.append(f"{prefix}.line contains forbidden control/BiDi characters")
        if not is_sfw_text(line):
            errors.append(f"{prefix}.line failed SFW policy check")

    mood = reply.get("mood")
    if not isinstance(mood, str) or mood not in VALID_MOODS:
        errors.append(f"{prefix}.mood invalid: {mood!r}")
    expr_hint = reply.get("expression_hint")
    if not isinstance(expr_hint, str) or expr_hint not in VALID_EXPRESSION_HINTS:
        errors.append(f"{prefix}.expression_hint invalid: {expr_hint!r}")

    if "proposal" in reply and reply["proposal"] is not None:
        proposal = reply["proposal"]
        if not isinstance(proposal, dict):
            errors.append(f"{prefix}.proposal must be an object or null")
        else:
            p_extra = sorted(set(proposal.keys()) - PROPOSAL_ALLOWED_KEYS)
            if p_extra:
                errors.append(
                    f"{prefix}.proposal has unknown fields: {', '.join(p_extra)}"
                )
            proposal_kind = proposal.get("kind")
            if not isinstance(proposal_kind, str) or proposal_kind not in VALID_PROPOSAL_KINDS:
                errors.append(f"{prefix}.proposal.kind invalid: {proposal_kind!r}")
            if "target" in proposal and proposal["target"] is not None:
                target = proposal["target"]
                if not isinstance(target, str) or not target:
                    errors.append(
                        f"{prefix}.proposal.target must be a non-empty string or null"
                    )
                else:
                    if len(target) > MAX_PROPOSAL_TARGET_CHARS:
                        errors.append(
                            f"{prefix}.proposal.target exceeds {MAX_PROPOSAL_TARGET_CHARS} chars"
                        )
                    if len(target.encode("utf-8")) > MAX_PROPOSAL_TARGET_BYTES:
                        errors.append(
                            f"{prefix}.proposal.target exceeds {MAX_PROPOSAL_TARGET_BYTES} bytes"
                        )
                    if has_forbidden_chars(target):
                        errors.append(
                            f"{prefix}.proposal.target contains forbidden control/BiDi characters"
                        )
                    if not is_sfw_text(target):
                        errors.append(
                            f"{prefix}.proposal.target failed SFW policy check"
                        )
    return errors


def authored_fallback(context: dict[str, Any]) -> dict[str, Any]:
    """Deterministic authored fallback mirroring crates/elnath_client/src/npc_llm.rs."""
    action = str(context.get("player_action", "")).strip().lower()
    weather = str(context.get("region_weather", "")).strip().lower()
    time_of_day = str(context.get("region_time", "")).strip().lower()
    tags = {str(t).strip().lower() for t in context.get("personality_tags", [])}
    mood = str(context.get("mood", "calm"))

    if weather == "storm":
        return {
            "line": "The wind is picking up; let us step beneath the eaves until the squall passes.",
            "mood": "concerned",
            "expression_hint": "neutral",
            "proposal": {"kind": "suggest_shelter", "target": "plaza_eaves"},
        }
    if action == "gift":
        return {
            "line": "You brought this for me? Thank you—I will keep it safe on the bench.",
            "mood": "warm",
            "expression_hint": "happy",
            "proposal": {"kind": "express_thanks"},
        }
    if action == "help":
        return {
            "line": "That saves me half an hour of hauling. I appreciate the steady hand.",
            "mood": "warm",
            "expression_hint": "happy",
            "proposal": {"kind": "bow"},
        }
    if action in ("barter", "buy"):
        return {
            "line": "Take a look at the rack—every piece carries the kiln mark of who shaped it.",
            "mood": "calm",
            "expression_hint": "relaxed",
            "proposal": {"kind": "mention_craft", "target": "village_stall"},
        }
    if action == "greet":
        if "cautious" in tags or mood == "guarded":
            return {
                "line": "Good day, traveler. Keep to the dry stones by the lane.",
                "mood": "guarded",
                "expression_hint": "neutral",
                "proposal": {"kind": "offer_direction", "target": "plaza"},
            }
        if "curious" in tags:
            return {
                "line": "Hello there! Did you come over the ridge road today?",
                "mood": "curious",
                "expression_hint": "surprised",
                "proposal": {"kind": "wave"},
            }
        if "sociable" in tags:
            return {
                "line": "Welcome back to the square! Plenty of folks are out by the kiln today.",
                "mood": "warm",
                "expression_hint": "happy",
                "proposal": {"kind": "wave"},
            }
        if time_of_day in ("night", "dusk"):
            return {
                "line": "Evening. The lanterns are lit along the cobbles if you are heading home.",
                "mood": "calm",
                "expression_hint": "relaxed",
                "proposal": {"kind": "wave"},
            }
        return {
            "line": "Good to see you. The road holds steady in this light.",
            "mood": "calm",
            "expression_hint": "relaxed",
            "proposal": {"kind": "wave"},
        }
    if weather == "rain":
        return {
            "line": "Steady rain today—good weather for tending the hearth and letting clay settle.",
            "mood": "calm",
            "expression_hint": "relaxed",
            "proposal": {"kind": "suggest_shelter", "target": "workshop"},
        }

    hint_by_mood = {
        "warm": "happy",
        "calm": "relaxed",
        "curious": "surprised",
        "weary": "sad",
        "guarded": "neutral",
        "concerned": "neutral",
    }
    return {
        "line": "Quiet watch around the plaza today. Let me know if you need directions.",
        "mood": mood if mood in VALID_MOODS else "calm",
        "expression_hint": hint_by_mood.get(mood, "neutral"),
        "proposal": {"kind": "offer_direction", "target": "plaza"},
    }


def parse_jsonl_strict(tape_text: str) -> tuple[list[dict[str, Any]], list[str]]:
    records: list[dict[str, Any]] = []
    errors: list[str] = []
    for idx, raw_line in enumerate(split_lf_lines(tape_text), start=1):
        trimmed = raw_line.strip()
        if not trimmed:
            continue
        if len(trimmed.encode("utf-8")) > MAX_TAPE_LINE_BYTES:
            errors.append(f"line {idx}: exceeds {MAX_TAPE_LINE_BYTES} bytes")
            continue
        if len(records) >= MAX_TAPE_RECORDS:
            errors.append(f"line {idx}: exceeds {MAX_TAPE_RECORDS} record limit")
            break
        try:
            parsed = loads_strict_json(trimmed)
        except (ValueError, OverflowError, RecursionError) as exc:
            errors.append(f"line {idx}: invalid JSON ({exc})")
            continue
        if not isinstance(parsed, dict):
            errors.append(f"line {idx}: record must be a JSON object")
            continue
        records.append(parsed)
    return records, errors


def replay_offline(
    records: list[dict[str, Any]], contexts: list[dict[str, Any]]
) -> tuple[list[dict[str, Any]], list[str]]:
    """Zero-network deterministic replay of context turns against recorded rows."""
    index: dict[tuple[int, str], dict[str, Any]] = {}
    duplicate_keys: set[tuple[int, str]] = set()
    errors: list[str] = []
    for rec_idx, rec in enumerate(records, start=1):
        if not isinstance(rec, dict):
            errors.append(f"record {rec_idx}: record must be a JSON object")
            continue
        tick = rec.get("tick")
        resident_id = rec.get("resident_id")
        if (
            not is_u64(tick)
            or not isinstance(resident_id, str)
            or not resident_id
            or len(resident_id) > MAX_RESIDENT_ID_CHARS
            or has_forbidden_chars(resident_id)
        ):
            errors.append(f"record {rec_idx}: invalid (tick, resident_id) key")
            continue
        key = (tick, resident_id)
        if key in index or key in duplicate_keys:
            errors.append(
                f"record {rec_idx}: duplicate (tick={tick}, resident_id={resident_id!r})"
            )
            duplicate_keys.add(key)
            index.pop(key, None)
            continue
        index[key] = rec

    replayed: list[dict[str, Any]] = []
    for i, entry in enumerate(contexts, start=1):
        if not isinstance(entry, dict) or "tick" not in entry or "context" not in entry:
            errors.append(f"context[{i}]: expected object with 'tick' and 'context'")
            continue
        tick = entry["tick"]
        ctx = entry["context"]
        if not is_u64(tick):
            errors.append(f"context[{i}]: tick must be an integer in 0..={U64_MAX}")
            continue
        ctx_errors = validate_context(ctx)
        if ctx_errors:
            errors.extend(f"context[{i}]: {e}" for e in ctx_errors)
            continue
        resident_id = ctx["resident_id"]
        if (tick, resident_id) in duplicate_keys:
            continue
        expected_hash = compute_context_hash(ctx)
        rec = index.get((tick, resident_id))
        if rec is None:
            errors.append(
                f"context[{i}]: missing tape record for tick={tick}, resident_id={resident_id!r}"
            )
            continue
        if rec["context_hash"] != expected_hash:
            errors.append(
                f"context[{i}]: context_hash mismatch at tick={tick}, resident_id={resident_id!r} "
                f"(expected {expected_hash}, tape has {rec['context_hash']})"
            )
            continue
        entry_out: dict[str, Any] = {
            "tick": tick,
            "resident_id": resident_id,
            "context_hash": expected_hash,
            "reply": rec["reply"],
            "source": "recorded_tape",
            "fallback_reason": rec.get("fallback_reason"),
        }
        if rec.get("schema_version") == DECISION_TAPE_SCHEMA_VERSION_V2:
            entry_out["seat_kind"] = rec.get("seat_kind")
            entry_out["observation_digest"] = rec.get("observation_digest")
            entry_out["policy_verdict"] = rec.get("policy_verdict")
        replayed.append(entry_out)
    return replayed, errors


def validate_tape_text(
    tape_text: str, contexts: list[dict[str, Any]] | None = None
) -> dict[str, Any]:
    records, errors = parse_jsonl_strict(tape_text)
    seen_keys: set[tuple[int, str]] = set()
    source_counts: Counter[str] = Counter()
    fallback_reasons: Counter[str] = Counter()
    schema_counts: Counter[int] = Counter()
    seat_kind_counts: Counter[str] = Counter()
    policy_verdict_counts: Counter[str] = Counter()

    for idx, rec in enumerate(records, start=1):
        keys = set(rec.keys())
        schema = rec.get("schema_version")
        if not is_exact_int(schema) or schema not in SUPPORTED_SCHEMA_VERSIONS:
            errors.append(
                f"record {idx}: unsupported schema_version {schema!r} "
                f"(expected {DECISION_TAPE_SCHEMA_VERSION} or {DECISION_TAPE_SCHEMA_VERSION_V2})"
            )
            required_keys = RECORD_REQUIRED_KEYS
            allowed_keys = RECORD_V2_ALLOWED_KEYS
        elif schema == DECISION_TAPE_SCHEMA_VERSION_V2:
            schema_counts[schema] += 1
            required_keys = RECORD_V2_REQUIRED_KEYS
            allowed_keys = RECORD_V2_ALLOWED_KEYS
        else:
            schema_counts[schema] += 1
            required_keys = RECORD_REQUIRED_KEYS
            allowed_keys = RECORD_ALLOWED_KEYS

        missing = sorted(required_keys - keys)
        extra = sorted(keys - allowed_keys)
        if missing:
            errors.append(f"record {idx}: missing fields: {', '.join(missing)}")
        if extra:
            errors.append(f"record {idx}: unknown fields: {', '.join(extra)}")

        if schema == DECISION_TAPE_SCHEMA_VERSION_V2:
            seat_kind = rec.get("seat_kind")
            if not isinstance(seat_kind, str) or seat_kind not in VALID_SEAT_KINDS:
                errors.append(f"record {idx}: invalid seat_kind {seat_kind!r}")
            else:
                seat_kind_counts[seat_kind] += 1

            obs_digest = rec.get("observation_digest")
            if not isinstance(obs_digest, str) or not _HEX64_RE.fullmatch(obs_digest):
                errors.append(
                    f"record {idx}: observation_digest must be 64 lowercase hex digits"
                )

            verdict = rec.get("policy_verdict")
            if not isinstance(verdict, str) or verdict not in VALID_POLICY_VERDICTS:
                errors.append(f"record {idx}: invalid policy_verdict {verdict!r}")
            else:
                policy_verdict_counts[verdict] += 1

        tick = rec.get("tick")
        if not is_u64(tick):
            errors.append(f"record {idx}: tick must be an integer in 0..={U64_MAX}")

        resident_id = rec.get("resident_id")
        if (
            not isinstance(resident_id, str)
            or not resident_id
            or len(resident_id) > MAX_RESIDENT_ID_CHARS
            or has_forbidden_chars(resident_id)
        ):
            errors.append(f"record {idx}: invalid resident_id")

        if is_u64(tick) and isinstance(resident_id, str):
            key = (tick, resident_id)
            if key in seen_keys:
                errors.append(
                    f"record {idx}: duplicate (tick={tick}, resident_id={resident_id!r})"
                )
            seen_keys.add(key)

        ctx_hash = rec.get("context_hash")
        if not isinstance(ctx_hash, str) or not _HEX64_RE.fullmatch(ctx_hash):
            errors.append(f"record {idx}: context_hash must be 64 lowercase hex digits")

        errors.extend(validate_reply(rec.get("reply"), prefix=f"record {idx}.reply"))

        source = rec.get("source")
        reason = rec.get("fallback_reason")
        if not isinstance(source, str) or source not in VALID_SOURCES:
            errors.append(f"record {idx}: invalid source {source!r}")
        else:
            source_counts[source] += 1
            if source == "local_llm" and reason is not None:
                errors.append(
                    f"record {idx}: local_llm record must not set fallback_reason"
                )
            elif source == "authored_fallback":
                if not isinstance(reason, str) or reason not in VALID_FALLBACK_REASONS:
                    errors.append(
                        f"record {idx}: authored_fallback requires valid fallback_reason"
                    )
                else:
                    fallback_reasons[reason] += 1
            elif reason is not None and (
                not isinstance(reason, str) or reason not in VALID_FALLBACK_REASONS
            ):
                errors.append(f"record {idx}: invalid fallback_reason {reason!r}")

    canonical_lines = [
        json.dumps(r, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
        for r in records
    ]
    tape_digest = hashlib.sha256(
        ("\n".join(canonical_lines) + ("\n" if canonical_lines else "")).encode("utf-8")
    ).hexdigest()

    context_hashes_verified = 0
    replay_equivalent: bool | None = None
    replay_digest: str | None = None
    if contexts is not None and not errors:
        pass_a, replay_errors_a = replay_offline(records, contexts)
        pass_b, replay_errors_b = replay_offline(records, contexts)
        errors.extend(replay_errors_a)
        if replay_errors_b != replay_errors_a:
            errors.append("non-deterministic replay errors across passes")
        if not replay_errors_a:
            context_hashes_verified = len(pass_a)
            enc_a = json.dumps(
                pass_a, sort_keys=True, separators=(",", ":"), ensure_ascii=False
            )
            enc_b = json.dumps(
                pass_b, sort_keys=True, separators=(",", ":"), ensure_ascii=False
            )
            replay_equivalent = enc_a == enc_b
            if not replay_equivalent:
                errors.append("offline replay passes diverged")
            replay_digest = hashlib.sha256(enc_a.encode("utf-8")).hexdigest()

    return {
        "ok": len(errors) == 0,
        "errors": errors,
        "total_records": len(records),
        "v1_record_count": schema_counts[DECISION_TAPE_SCHEMA_VERSION],
        "v2_record_count": schema_counts[DECISION_TAPE_SCHEMA_VERSION_V2],
        "local_llm_count": source_counts["local_llm"],
        "authored_fallback_count": source_counts["authored_fallback"],
        "recorded_tape_count": source_counts["recorded_tape"],
        "fallback_reasons": dict(sorted(fallback_reasons.items())),
        "seat_kinds": dict(sorted(seat_kind_counts.items())),
        "policy_verdicts": dict(sorted(policy_verdict_counts.items())),
        "context_hashes_verified": context_hashes_verified,
        "replay_equivalent": replay_equivalent,
        "tape_digest": tape_digest,
        "replay_digest": replay_digest,
    }


def verify_replay_equivalence(
    tape_text_a: str, tape_text_b: str
) -> tuple[bool, list[str]]:
    rep_a = validate_tape_text(tape_text_a)
    rep_b = validate_tape_text(tape_text_b)
    errors: list[str] = []
    if not rep_a["ok"]:
        errors.extend(f"tape_a: {e}" for e in rep_a["errors"])
    if not rep_b["ok"]:
        errors.extend(f"tape_b: {e}" for e in rep_b["errors"])
    if errors:
        return False, errors

    rec_a, _ = parse_jsonl_strict(tape_text_a)
    rec_b, _ = parse_jsonl_strict(tape_text_b)
    if len(rec_a) != len(rec_b):
        return False, [
            f"record count mismatch: tape_a has {len(rec_a)}, tape_b has {len(rec_b)}"
        ]

    for idx, (a, b) in enumerate(zip(rec_a, rec_b), start=1):
        for field in (
            "schema_version",
            "tick",
            "resident_id",
            "context_hash",
            "reply",
            "seat_kind",
            "observation_digest",
            "policy_verdict",
        ):
            if a.get(field) != b.get(field):
                errors.append(
                    f"record {idx}: field '{field}' differs between tape_a and tape_b"
                )
    return len(errors) == 0, errors


def validate_loopback_url(url: str) -> tuple[str, int, str]:
    """Strict loopback-only URL parser matching LoopbackEndpoint::parse in Rust."""
    if not url or any(ch.isspace() or is_forbidden_char(ch) for ch in url):
        raise LoopbackPolicyError("URL must be non-empty without whitespace or controls")
    if not url.startswith("http://"):
        raise LoopbackPolicyError("only plain http:// loopback URLs are permitted")

    rest = url[len("http://") :]
    slash = rest.find("/")
    if slash == -1:
        authority, path = rest, "/v1/chat/completions"
    else:
        authority, path = rest[:slash], rest[slash:]

    if not authority:
        raise LoopbackPolicyError("missing host in URL")
    if "@" in authority:
        raise LoopbackPolicyError("userinfo (@) is forbidden in loopback endpoints")
    if "?" in authority or "#" in authority:
        raise LoopbackPolicyError("query or fragment in authority is forbidden")
    if not path.startswith("/") or "#" in path:
        raise LoopbackPolicyError("invalid request path")

    parsed = urlsplit(f"http://{authority}{path}")
    if parsed.username is not None or parsed.password is not None:
        raise LoopbackPolicyError("userinfo is forbidden")

    if authority.startswith("["):
        close = authority.find("]")
        if close == -1:
            raise LoopbackPolicyError("unclosed IPv6 bracket")
        host = authority[1:close]
        if host != "::1":
            raise LoopbackPolicyError(f"host '[{host}]' is not loopback")
        rem = authority[close + 1 :]
        if not rem:
            port = 80
        elif rem.startswith(":") and rem[1:].isdigit():
            port = int(rem[1:])
        else:
            raise LoopbackPolicyError("invalid port after IPv6 host")
        connect_host = "::1"
    else:
        parts = authority.split(":")
        if len(parts) > 2:
            raise LoopbackPolicyError("unexpected extra colon in authority")
        host = parts[0]
        if len(parts) == 2:
            if not parts[1].isdigit():
                raise LoopbackPolicyError("port must be digits")
            port = int(parts[1])
        else:
            port = 80
        if host == "127.0.0.1" or host.lower() == "localhost":
            # Always connect directly to 127.0.0.1 without DNS lookup.
            connect_host = "127.0.0.1"
        else:
            raise LoopbackPolicyError(
                f"host {host!r} is not 127.0.0.1, localhost, or [::1]"
            )

    if not (1 <= port <= 65535):
        raise LoopbackPolicyError("port out of range (1..=65535)")
    return connect_host, port, path


def probe_loopback_server(
    url: str,
    *,
    context: dict[str, Any] | None = None,
    model: str = DEFAULT_MODEL_NAME,
    timeout_ms: int = DEFAULT_TIMEOUT_MS,
    max_response_bytes: int = DEFAULT_MAX_RESPONSE_BYTES,
) -> dict[str, Any]:
    """Optional loopback-only contract probe against a local llama-server."""
    connect_host, port, path = validate_loopback_url(url)
    clamped_timeout = max(MIN_TIMEOUT_MS, min(MAX_TIMEOUT_MS, int(timeout_ms))) / 1000.0
    clamped_bytes = max(256, min(MAX_RESPONSE_BYTES_LIMIT, int(max_response_bytes)))

    probe_ctx = context or {
        "memory_summaries": ["Player greeted Ren near the kiln."],
        "mood": "calm",
        "personality_tags": ["patient", "craftsman"],
        "player_action": "greet",
        "player_utterance": "Good morning!",
        "region_time": "midday",
        "region_weather": "clear",
        "resident_id": "resident:42:0:0:1",
    }
    body = json.dumps(
        {
            "model": model,
            "temperature": 0.0,
            "max_tokens": 160,
            "response_format": {"type": "json_object"},
            "messages": [
                {
                    "role": "system",
                    "content": (
                        "Respond with one strictly SFW JSON object containing only: "
                        "line, mood, expression_hint, optional proposal."
                    ),
                },
                {"role": "user", "content": canonical_context_json(probe_ctx)},
            ],
        },
        separators=(",", ":"),
        ensure_ascii=False,
    ).encode("utf-8")

    conn = http.client.HTTPConnection(connect_host, port, timeout=clamped_timeout)
    try:
        conn.request(
            "POST",
            path,
            body=body,
            headers={
                "Content-Type": "application/json",
                "Accept": "application/json",
                "Connection": "close",
            },
        )
        resp = conn.getresponse()
        status = resp.status
        raw = resp.read(clamped_bytes + 1)
    except (TimeoutError, socket.timeout):
        return {
            "ok": False,
            "fallback_reason": "timeout",
            "reply": authored_fallback(probe_ctx),
            "error": "loopback server timed out",
        }
    except ConnectionRefusedError:
        return {
            "ok": False,
            "fallback_reason": "offline",
            "reply": authored_fallback(probe_ctx),
            "error": "loopback server offline (connection refused)",
        }
    except OSError as exc:
        return {
            "ok": False,
            "fallback_reason": "transport_error",
            "reply": authored_fallback(probe_ctx),
            "error": f"transport error: {exc}",
        }
    finally:
        conn.close()

    if len(raw) > clamped_bytes:
        return {
            "ok": False,
            "status": status,
            "fallback_reason": "response_too_large",
            "reply": authored_fallback(probe_ctx),
            "error": f"response exceeded {clamped_bytes} bytes",
        }
    if status != 200:
        return {
            "ok": False,
            "status": status,
            "fallback_reason": "transport_error",
            "reply": authored_fallback(probe_ctx),
            "error": f"HTTP {status}",
        }
    try:
        envelope = loads_strict_json(raw.decode("utf-8"))
        content = envelope["choices"][0]["message"]["content"]
        if not isinstance(content, str) or not content.strip():
            raise ValueError("empty choices[0].message.content")
        reply = loads_strict_json(content.strip())
    except (
        UnicodeDecodeError,
        KeyError,
        IndexError,
        TypeError,
        ValueError,
        OverflowError,
        RecursionError,
    ) as exc:
        return {
            "ok": False,
            "status": status,
            "fallback_reason": "malformed_json",
            "reply": authored_fallback(probe_ctx),
            "error": f"malformed JSON: {exc}",
        }

    reply_errors = validate_reply(reply)
    if reply_errors:
        is_policy = any("SFW" in err for err in reply_errors)
        return {
            "ok": False,
            "status": status,
            "fallback_reason": "policy_violation" if is_policy else "malformed_json",
            "reply": authored_fallback(probe_ctx),
            "error": "; ".join(reply_errors),
        }

    return {
        "ok": True,
        "status": status,
        "fallback_reason": None,
        "reply": reply,
        "context_hash": compute_context_hash(probe_ctx),
    }


def run_self_check() -> dict[str, Any]:
    """Deterministic zero-network self-check over a mixed live + fallback fixture."""
    contexts = [
        {
            "tick": 60,
            "context": {
                "memory_summaries": [
                    "Player delivered kiln clay before the dusk rain.",
                    "Shared tea by the plaza lantern.",
                ],
                "mood": "calm",
                "personality_tags": ["patient", "craftsman"],
                "player_action": "greet",
                "player_utterance": "Good morning, Ren!",
                "region_time": "midday",
                "region_weather": "clear",
                "resident_id": "resident:42:0:0:1",
            },
        },
        {
            "tick": 120,
            "context": {
                "memory_summaries": ["Sheltered together at the plaza eaves."],
                "mood": "concerned",
                "personality_tags": ["cautious"],
                "player_action": "greet",
                "player_utterance": "How is the road?",
                "region_time": "dusk",
                "region_weather": "storm",
                "resident_id": "resident:42:0:0:2",
            },
        },
        {
            "tick": 180,
            "context": {
                "memory_summaries": [],
                "mood": "warm",
                "personality_tags": ["sociable"],
                "player_action": "gift",
                "player_utterance": "Made this pot for your bench.",
                "region_time": "dawn",
                "region_weather": "breeze",
                "resident_id": "resident:42:0:0:3",
            },
        },
    ]

    records = [
        {
            "schema_version": DECISION_TAPE_SCHEMA_VERSION,
            "tick": contexts[0]["tick"],
            "resident_id": contexts[0]["context"]["resident_id"],
            "context_hash": compute_context_hash(contexts[0]["context"]),
            "reply": {
                "line": "Fresh clay is ready by the kiln this morning.",
                "mood": "warm",
                "expression_hint": "happy",
                "proposal": {"kind": "mention_craft", "target": "kiln"},
            },
            "source": "local_llm",
        },
        {
            "schema_version": DECISION_TAPE_SCHEMA_VERSION,
            "tick": contexts[1]["tick"],
            "resident_id": contexts[1]["context"]["resident_id"],
            "context_hash": compute_context_hash(contexts[1]["context"]),
            "reply": authored_fallback(contexts[1]["context"]),
            "source": "authored_fallback",
            "fallback_reason": "offline",
        },
        {
            "schema_version": DECISION_TAPE_SCHEMA_VERSION_V2,
            "tick": contexts[2]["tick"],
            "resident_id": contexts[2]["context"]["resident_id"],
            "context_hash": compute_context_hash(contexts[2]["context"]),
            "reply": authored_fallback(contexts[2]["context"]),
            "source": "authored_fallback",
            "fallback_reason": "timeout",
            "seat_kind": "ai_resident",
            "observation_digest": hashlib.sha256(
                b"elnath:self_check:obs:180"
            ).hexdigest(),
            "policy_verdict": "fallback_authored",
        },
    ]

    tape_text = (
        "\n".join(
            json.dumps(rec, separators=(",", ":"), ensure_ascii=False)
            for rec in records
        )
        + "\n"
    )
    report = validate_tape_text(tape_text, contexts=contexts)
    equiv_ok, equiv_errors = verify_replay_equivalence(tape_text, tape_text)
    if not equiv_ok:
        report["ok"] = False
        report["errors"].extend(equiv_errors)
    return report


def read_utf8_raw(path: Path, *, max_bytes: int | None = None) -> str:
    """Read bounded UTF-8 bytes without universal newline translation (matches Rust take(MAX_TAPE_FILE_BYTES + 1))."""
    limit = MAX_TAPE_FILE_BYTES if max_bytes is None else max_bytes
    if limit <= 0:
        raise ValueError("max_bytes must be positive")
    if path.is_symlink():
        raise ValueError(f"symlink file refused: {path}")
    if not path.is_file():
        raise FileNotFoundError(f"missing or non-regular file: {path}")
    with path.open("rb") as handle:
        raw = handle.read(limit + 1)
    if len(raw) > limit:
        raise ValueError(f"tape file exceeds {limit} bytes: {path}")
    return raw.decode("utf-8")


def _load_contexts_file(path: Path) -> list[dict[str, Any]]:
    raw = read_utf8_raw(path)
    stripped = raw.strip()
    if stripped.startswith("["):
        data = loads_strict_json(stripped)
        if not isinstance(data, list):
            raise ValueError("contexts JSON must be a list")
        return data
    items: list[dict[str, Any]] = []
    for line_no, line in enumerate(split_lf_lines(raw), start=1):
        line = line.strip()
        if not line:
            continue
        parsed = loads_strict_json(line)
        if not isinstance(parsed, dict):
            raise ValueError(f"contexts line {line_no} must be a JSON object")
        items.append(parsed)
    return items


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Validate Elnath local-LLM NPC DecisionTape JSONL files offline "
            "and optionally probe a local loopback llama-server."
        ),
        allow_abbrev=False,
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--validate",
        type=Path,
        metavar="TAPE_JSONL",
        help="Validate a recorded DecisionTape JSONL file offline.",
    )
    mode.add_argument(
        "--self-check",
        action="store_true",
        help="Run built-in deterministic offline fixture and replay verification.",
    )
    mode.add_argument(
        "--probe-loopback",
        metavar="URL",
        help=(
            "Probe a local loopback OpenAI-compatible server "
            "(127.0.0.1 / localhost / [::1] only)."
        ),
    )
    parser.add_argument(
        "--contexts",
        type=Path,
        metavar="CONTEXTS_FILE",
        help="Optional JSON/JSONL file of {tick, context} entries for hash & replay checks.",
    )
    parser.add_argument(
        "--compare",
        type=Path,
        metavar="OTHER_TAPE_JSONL",
        help="Optional second DecisionTape JSONL file to check replay equivalence.",
    )
    parser.add_argument(
        "--model",
        default=None,
        help=f"Model name used with --probe-loopback (default: {DEFAULT_MODEL_NAME}).",
    )
    parser.add_argument(
        "--timeout-ms",
        type=int,
        default=None,
        help=f"Timeout in milliseconds for --probe-loopback (default: {DEFAULT_TIMEOUT_MS}).",
    )
    parser.add_argument(
        "--max-bytes",
        type=int,
        default=None,
        help=f"Response byte cap for --probe-loopback (default: {DEFAULT_MAX_RESPONSE_BYTES}).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Print structured JSON output.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.validate is None:
        if args.contexts is not None:
            parser.error("--contexts is only valid with --validate")
        if args.compare is not None:
            parser.error("--compare is only valid with --validate")
    if args.probe_loopback is None:
        if args.model is not None:
            parser.error("--model is only valid with --probe-loopback")
        if args.timeout_ms is not None:
            parser.error("--timeout-ms is only valid with --probe-loopback")
        if args.max_bytes is not None:
            parser.error("--max-bytes is only valid with --probe-loopback")

    if args.self_check:
        report = run_self_check()
        if args.json:
            print(json.dumps(report, indent=2, sort_keys=True, ensure_ascii=False))
        else:
            status = "PASS" if report["ok"] else "FAIL"
            print(
                f"npc_llm_replay self-check: {status} "
                f"(records={report['total_records']}, "
                f"local_llm={report['local_llm_count']}, "
                f"fallbacks={report['authored_fallback_count']}, "
                f"hashes_verified={report['context_hashes_verified']}, "
                f"tape_digest={report['tape_digest'][:16]})"
            )
            for err in report["errors"]:
                print(f"ERROR: {err}", file=sys.stderr)
        return 0 if report["ok"] else 1

    if args.probe_loopback is not None:
        try:
            result = probe_loopback_server(
                args.probe_loopback,
                model=args.model if args.model is not None else DEFAULT_MODEL_NAME,
                timeout_ms=(
                    args.timeout_ms if args.timeout_ms is not None else DEFAULT_TIMEOUT_MS
                ),
                max_response_bytes=(
                    args.max_bytes
                    if args.max_bytes is not None
                    else DEFAULT_MAX_RESPONSE_BYTES
                ),
            )
        except LoopbackPolicyError as exc:
            print(f"REFUSED: {exc}", file=sys.stderr)
            return 2
        if args.json:
            print(json.dumps(result, indent=2, sort_keys=True, ensure_ascii=False))
        else:
            status = "PASS" if result["ok"] else "FALLBACK"
            print(f"loopback probe: {status} ({result.get('error') or 'contract valid'})")
        return 0 if result["ok"] else 1

    tape_path: Path = args.validate
    try:
        tape_text = read_utf8_raw(tape_path)
        contexts = _load_contexts_file(args.contexts) if args.contexts else None
    except (OSError, ValueError, OverflowError, RecursionError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1

    report = validate_tape_text(tape_text, contexts=contexts)
    if args.compare is not None:
        try:
            other_text = read_utf8_raw(args.compare)
        except (OSError, ValueError) as exc:
            print(f"ERROR: {exc}", file=sys.stderr)
            return 1
        equiv_ok, equiv_errors = verify_replay_equivalence(tape_text, other_text)
        report["compare_equivalent"] = equiv_ok
        if not equiv_ok:
            report["ok"] = False
            report["errors"].extend(equiv_errors)

    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True, ensure_ascii=False))
    else:
        status = "PASS" if report["ok"] else "FAIL"
        print(
            f"validate {tape_path.name}: {status} "
            f"(records={report['total_records']}, "
            f"local_llm={report['local_llm_count']}, "
            f"fallbacks={report['authored_fallback_count']}, "
            f"hashes_verified={report['context_hashes_verified']})"
        )
        for err in report["errors"]:
            print(f"ERROR: {err}", file=sys.stderr)
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
