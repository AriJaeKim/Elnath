"""Offline unit tests for tools/npc_llm_replay.py (standard library only)."""

from __future__ import annotations

import contextlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import threading
import time
import unittest
from unittest import mock

_spec = importlib.util.spec_from_file_location(
    "npc_llm_replay", Path(__file__).with_name("npc_llm_replay.py")
)
harness = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(harness)


def sample_context(**overrides):
    ctx = {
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
    }
    ctx.update(overrides)
    return ctx


def sample_record(ctx, *, tick=60, source="local_llm", fallback_reason=None, reply=None):
    rec = {
        "schema_version": harness.DECISION_TAPE_SCHEMA_VERSION,
        "tick": tick,
        "resident_id": ctx["resident_id"],
        "context_hash": harness.compute_context_hash(ctx),
        "reply": reply
        or {
            "line": "Fresh clay is dry enough to throw this afternoon.",
            "mood": "warm",
            "expression_hint": "happy",
            "proposal": {"kind": "mention_craft", "target": "kiln"},
        },
        "source": source,
    }
    if fallback_reason is not None:
        rec["fallback_reason"] = fallback_reason
    return rec


def to_jsonl(records):
    return "\n".join(json.dumps(r, ensure_ascii=False) for r in records) + "\n"


class ContextHashParityTests(unittest.TestCase):
    def test_golden_sha256_matches_rust_adapter(self):
        ctx = sample_context()
        # Identical SHA-256 pinned in crates/elnath_client/src/npc_llm.rs.
        self.assertEqual(
            harness.compute_context_hash(ctx),
            "787e4a8cd13fe20176ae832a1bba3df4f131be9aeffd5c7cb68c88a19f0177e0",
        )

    def test_key_insertion_order_does_not_change_hash(self):
        a = sample_context()
        b = dict(reversed(list(a.items())))
        self.assertEqual(
            harness.compute_context_hash(a), harness.compute_context_hash(b)
        )


class DecisionTapeValidationTests(unittest.TestCase):
    def test_valid_mixed_tape_with_contexts_and_replay_equivalence(self):
        ctx1 = sample_context()
        ctx2 = sample_context(
            resident_id="resident:42:0:0:2",
            player_action="gift",
            region_weather="storm",
        )
        tape = to_jsonl(
            [
                sample_record(ctx1, tick=60, source="local_llm"),
                sample_record(
                    ctx2,
                    tick=120,
                    source="authored_fallback",
                    fallback_reason="timeout",
                    reply=harness.authored_fallback(ctx2),
                ),
            ]
        )
        contexts = [
            {"tick": 60, "context": ctx1},
            {"tick": 120, "context": ctx2},
        ]
        report = harness.validate_tape_text(tape, contexts=contexts)
        self.assertTrue(report["ok"], report["errors"])
        self.assertEqual(report["total_records"], 2)
        self.assertEqual(report["local_llm_count"], 1)
        self.assertEqual(report["authored_fallback_count"], 1)
        self.assertEqual(report["fallback_reasons"], {"timeout": 1})
        self.assertEqual(report["context_hashes_verified"], 2)
        self.assertTrue(report["replay_equivalent"])

        equiv_ok, equiv_errs = harness.verify_replay_equivalence(tape, tape)
        self.assertTrue(equiv_ok, equiv_errs)

    def test_rejects_bad_schema_unknown_field_duplicate_json_key_and_bool_tick(self):
        ctx = sample_context()
        bad_schema = sample_record(ctx)
        bad_schema["schema_version"] = 2
        self.assertFalse(harness.validate_tape_text(to_jsonl([bad_schema]))["ok"])

        unknown_field = sample_record(ctx)
        unknown_field["extra"] = 1
        self.assertFalse(harness.validate_tape_text(to_jsonl([unknown_field]))["ok"])

        bool_tick = sample_record(ctx)
        bool_tick["tick"] = True
        self.assertFalse(harness.validate_tape_text(to_jsonl([bool_tick]))["ok"])

        dup_key_line = (
            '{"schema_version":1,"tick":60,"tick":60,"resident_id":"r1",'
            f'"context_hash":"{harness.compute_context_hash(ctx)}",'
            '"reply":{"line":"Hi","mood":"calm","expression_hint":"relaxed"},'
            '"source":"local_llm"}\n'
        )
        rep = harness.validate_tape_text(dup_key_line)
        self.assertFalse(rep["ok"])
        self.assertTrue(any("duplicate JSON key" in e for e in rep["errors"]))

    def test_rejects_tick_above_u64_max(self):
        ctx = sample_context()
        u64_max = (1 << 64) - 1
        u64_max_rec = sample_record(ctx, tick=u64_max)
        u64_max_rep = harness.validate_tape_text(
            to_jsonl([u64_max_rec]),
            contexts=[{"tick": u64_max, "context": ctx}],
        )
        self.assertTrue(u64_max_rep["ok"], u64_max_rep["errors"])

        over_u64_rec = sample_record(ctx, tick=1 << 64)
        over_u64_rep = harness.validate_tape_text(to_jsonl([over_u64_rec]))
        self.assertFalse(over_u64_rep["ok"])
        self.assertTrue(
            any("tick must be an integer" in e for e in over_u64_rep["errors"])
        )

        valid_rec = sample_record(ctx, tick=60)
        over_u64_ctx_rep = harness.validate_tape_text(
            to_jsonl([valid_rec]),
            contexts=[{"tick": 1 << 64, "context": ctx}],
        )
        self.assertFalse(over_u64_ctx_rep["ok"])
        self.assertTrue(
            any("tick must be an integer" in e for e in over_u64_ctx_rep["errors"])
        )

    def test_jsonl_preserves_unicode_line_and_paragraph_separators(self):
        unicode_sep_ctx = sample_context(
            player_utterance="Line one\u2028line two\u2029line three"
        )
        unicode_sep_rec = sample_record(
            unicode_sep_ctx,
            tick=90,
            reply={
                "line": "Calm rain\u2028over the plaza\u2029tonight.",
                "mood": "calm",
                "expression_hint": "relaxed",
            },
        )
        unicode_sep_jsonl = json.dumps(unicode_sep_rec, ensure_ascii=False) + "\r\n"
        unicode_sep_rep = harness.validate_tape_text(
            unicode_sep_jsonl,
            contexts=[{"tick": 90, "context": unicode_sep_ctx}],
        )
        self.assertTrue(unicode_sep_rep["ok"], unicode_sep_rep["errors"])
        self.assertEqual(unicode_sep_rep["total_records"], 1)
        self.assertEqual(unicode_sep_rep["context_hashes_verified"], 1)

        with tempfile.TemporaryDirectory() as tmp:
            ctx_path = Path(tmp) / "contexts.jsonl"
            ctx_path.write_text(
                json.dumps(
                    {"tick": 90, "context": unicode_sep_ctx}, ensure_ascii=False
                )
                + "\r\n",
                encoding="utf-8",
            )
            loaded = harness._load_contexts_file(ctx_path)
            self.assertEqual(len(loaded), 1)
            self.assertEqual(loaded[0]["context"], unicode_sep_ctx)

    def test_rejects_duplicate_tick_resident_and_context_hash_mismatch(self):
        ctx = sample_context()
        rec = sample_record(ctx, tick=60)
        dup_tape = to_jsonl([rec, rec])
        rep = harness.validate_tape_text(dup_tape)
        self.assertFalse(rep["ok"])
        self.assertTrue(any("duplicate (tick=60" in e for e in rep["errors"]))

        valid_tape = to_jsonl([rec])
        mutated = sample_context(player_utterance="Changed line")
        mismatch = harness.validate_tape_text(
            valid_tape, contexts=[{"tick": 60, "context": mutated}]
        )
        self.assertFalse(mismatch["ok"])
        self.assertTrue(any("context_hash mismatch" in e for e in mismatch["errors"]))

    def test_enforces_length_control_char_and_sfw_policy(self):
        ctx = sample_context()

        # Multi-byte UTF-8 within limits passes.
        jp_ok = sample_record(
            ctx,
            reply={
                "line": "あ" * 170,  # 170 chars, 510 bytes <= 512 bytes
                "mood": "calm",
                "expression_hint": "relaxed",
            },
        )
        self.assertTrue(harness.validate_tape_text(to_jsonl([jp_ok]))["ok"])

        # Multi-byte UTF-8 exceeding 512 bytes fails even when <= 180 chars.
        jp_over = sample_record(
            ctx,
            reply={
                "line": "あ" * 171,  # 513 bytes > 512 bytes
                "mood": "calm",
                "expression_hint": "relaxed",
            },
        )
        self.assertFalse(harness.validate_tape_text(to_jsonl([jp_over]))["ok"])

        # Control chars / BiDi override rejected.
        ctrl = sample_record(
            ctx,
            reply={
                "line": "Hello\u202Eworld",
                "mood": "calm",
                "expression_hint": "relaxed",
            },
        )
        self.assertFalse(harness.validate_tape_text(to_jsonl([ctrl]))["ok"])

        # SFW violation rejected.
        unsafe = sample_record(
            ctx,
            reply={
                "line": "Contains explicit nsfw content",
                "mood": "calm",
                "expression_hint": "neutral",
            },
        )
        self.assertFalse(harness.validate_tape_text(to_jsonl([unsafe]))["ok"])

    def test_source_fallback_consistency_and_equivalence_diff(self):
        ctx = sample_context()
        missing_reason = sample_record(ctx, source="authored_fallback")
        self.assertFalse(harness.validate_tape_text(to_jsonl([missing_reason]))["ok"])

        unexpected_reason = sample_record(
            ctx, source="local_llm", fallback_reason="offline"
        )
        self.assertFalse(
            harness.validate_tape_text(to_jsonl([unexpected_reason]))["ok"]
        )

        tape_a = to_jsonl([sample_record(ctx, tick=60)])
        tape_b = to_jsonl(
            [
                sample_record(
                    ctx,
                    tick=60,
                    reply={
                        "line": "Different line",
                        "mood": "warm",
                        "expression_hint": "happy",
                    },
                )
            ]
        )
        ok, errs = harness.verify_replay_equivalence(tape_a, tape_b)
        self.assertFalse(ok)
        self.assertTrue(any("reply" in e for e in errs))

    def test_v2_provenance_rejects_unhashable_types_and_trailing_newline_digests(self):
        ctx = sample_context()
        valid_obs_digest = "ab" * 32

        def sample_v2(**overrides):
            rec = sample_record(ctx, tick=120, source="local_llm")
            rec["schema_version"] = harness.DECISION_TAPE_SCHEMA_VERSION_V2
            rec["seat_kind"] = "ai_resident"
            rec["observation_digest"] = valid_obs_digest
            rec["policy_verdict"] = "accepted"
            rec.update(overrides)
            return rec

        # Valid v2 record passes cleanly.
        valid_rep = harness.validate_tape_text(to_jsonl([sample_v2()]))
        self.assertTrue(valid_rep["ok"], valid_rep["errors"])
        self.assertEqual(valid_rep["v2_record_count"], 1)
        self.assertEqual(valid_rep["seat_kinds"], {"ai_resident": 1})
        self.assertEqual(valid_rep["policy_verdicts"], {"accepted": 1})

        # Unhashable array/object values for seat_kind and policy_verdict must
        # return clean validation errors without raising TypeError.
        bad_seat_rep = harness.validate_tape_text(
            to_jsonl([sample_v2(seat_kind=["ai_resident"])])
        )
        self.assertFalse(bad_seat_rep["ok"])
        self.assertTrue(any("invalid seat_kind" in e for e in bad_seat_rep["errors"]))

        bad_verdict_rep = harness.validate_tape_text(
            to_jsonl([sample_v2(policy_verdict={"verdict": "accepted"})])
        )
        self.assertFalse(bad_verdict_rep["ok"])
        self.assertTrue(
            any("invalid policy_verdict" in e for e in bad_verdict_rep["errors"])
        )

        # Unhashable types on source, fallback_reason, and reply enum fields also fail cleanly.
        bad_source_rep = harness.validate_tape_text(
            to_jsonl([sample_v2(source=["local_llm"])])
        )
        self.assertFalse(bad_source_rep["ok"])
        self.assertTrue(any("invalid source" in e for e in bad_source_rep["errors"]))

        bad_reason_rep = harness.validate_tape_text(
            to_jsonl(
                [
                    sample_v2(
                        source="authored_fallback",
                        fallback_reason={"reason": "timeout"},
                    )
                ]
            )
        )
        self.assertFalse(bad_reason_rep["ok"])
        self.assertTrue(
            any("authored_fallback requires valid fallback_reason" in e for e in bad_reason_rep["errors"])
        )

        bad_reply_enums_rep = harness.validate_tape_text(
            to_jsonl(
                [
                    sample_v2(
                        reply={
                            "line": "Fresh clay by the kiln.",
                            "mood": ["calm"],
                            "expression_hint": {"hint": "happy"},
                            "proposal": {"kind": ["wave"]},
                        }
                    )
                ]
            )
        )
        self.assertFalse(bad_reply_enums_rep["ok"])
        self.assertTrue(any(".mood invalid" in e for e in bad_reply_enums_rep["errors"]))
        self.assertTrue(
            any(".expression_hint invalid" in e for e in bad_reply_enums_rep["errors"])
        )
        self.assertTrue(
            any(".proposal.kind invalid" in e for e in bad_reply_enums_rep["errors"])
        )

        # Trailing newline in observation_digest or context_hash must be rejected.
        nl_obs_rep = harness.validate_tape_text(
            to_jsonl([sample_v2(observation_digest=valid_obs_digest + "\n")])
        )
        self.assertFalse(nl_obs_rep["ok"])
        self.assertTrue(
            any("observation_digest must be 64 lowercase hex digits" in e for e in nl_obs_rep["errors"])
        )

        nl_ctx_rep = harness.validate_tape_text(
            to_jsonl([sample_v2(context_hash=harness.compute_context_hash(ctx) + "\n")])
        )
        self.assertFalse(nl_ctx_rep["ok"])
        self.assertTrue(
            any("context_hash must be 64 lowercase hex digits" in e for e in nl_ctx_rep["errors"])
        )


class LoopbackGuardAndProbeTests(unittest.TestCase):
    def test_loopback_url_guard_allows_only_loopback(self):
        for valid, expected_host, expected_port in [
            ("http://127.0.0.1:8080/v1/chat/completions", "127.0.0.1", 8080),
            ("http://localhost:11434/v1/chat/completions", "127.0.0.1", 11434),
            ("http://LOCALHOST:8080", "127.0.0.1", 8080),
            ("http://[::1]:8080/v1/chat/completions", "::1", 8080),
        ]:
            host, port, path = harness.validate_loopback_url(valid)
            self.assertEqual((host, port), (expected_host, expected_port))
            self.assertTrue(path.startswith("/"))

        for refused in [
            "",
            "https://127.0.0.1:8080/v1/chat/completions",
            "http://example.com/v1/chat/completions",
            "http://192.168.1.5:8080/v1/chat/completions",
            "http://169.254.169.254/latest/meta-data/",
            "http://0.0.0.0:8080/v1/chat/completions",
            "http://127.0.0.2:8080/v1/chat/completions",
            "http://localhost.evil.com:8080/v1/chat/completions",
            "http://127.0.0.1@evil.com:8080/v1/chat/completions",
            "http://[::ffff:127.0.0.1]:8080/v1/chat/completions",
            "http://127.0.0.1:0/v1/chat/completions",
            "http://127.0.0.1:8080/v1/chat\r\nX-Test: 1",
        ]:
            with self.assertRaises(harness.LoopbackPolicyError, msg=refused):
                harness.validate_loopback_url(refused)

    def _run_mock_server(self, handler_cls):
        server = HTTPServer(("127.0.0.1", 0), handler_cls)
        port = server.server_address[1]
        thread = threading.Thread(target=server.handle_request, daemon=True)
        thread.start()
        return server, thread, f"http://127.0.0.1:{port}/v1/chat/completions"

    def test_probe_loopback_valid_malformed_oversized_and_timeout(self):
        # 1. Valid response.
        class ValidHandler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(length)
                inner = json.dumps(
                    {
                        "line": "The cobbles are dry by the smithy.",
                        "mood": "calm",
                        "expression_hint": "relaxed",
                        "proposal": {"kind": "wave"},
                    }
                )
                body = json.dumps(
                    {"choices": [{"message": {"content": inner}}]}
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format, *args):
                pass

        srv, th, url = self._run_mock_server(ValidHandler)
        res = harness.probe_loopback_server(url)
        th.join(timeout=2.0)
        srv.server_close()
        self.assertTrue(res["ok"], res)
        self.assertEqual(res["reply"]["line"], "The cobbles are dry by the smithy.")

        # 2. Malformed JSON response triggers deterministic authored fallback.
        class BadJsonHandler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(length)
                body = json.dumps(
                    {"choices": [{"message": {"content": "{not json"}}]}
                ).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format, *args):
                pass

        srv, th, url = self._run_mock_server(BadJsonHandler)
        res = harness.probe_loopback_server(url)
        th.join(timeout=2.0)
        srv.server_close()
        self.assertFalse(res["ok"])
        self.assertEqual(res["fallback_reason"], "malformed_json")

        # 3. Oversized response triggers response_too_large fallback.
        class HugeHandler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(length)
                body = b"x" * 2048
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format, *args):
                pass

        srv, th, url = self._run_mock_server(HugeHandler)
        res = harness.probe_loopback_server(url, max_response_bytes=512)
        th.join(timeout=2.0)
        srv.server_close()
        self.assertFalse(res["ok"])
        self.assertEqual(res["fallback_reason"], "response_too_large")

        # 4. Slow server triggers timeout fallback.
        class SlowHandler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                _ = self.rfile.read(length)
                time.sleep(0.25)

            def log_message(self, format, *args):
                pass

        srv, th, url = self._run_mock_server(SlowHandler)
        res = harness.probe_loopback_server(url, timeout_ms=70)
        th.join(timeout=2.0)
        srv.server_close()
        self.assertFalse(res["ok"])
        self.assertEqual(res["fallback_reason"], "timeout")


class CliTests(unittest.TestCase):
    def _invoke(self, argv):
        out = io.StringIO()
        err = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = harness.main(argv)
        return code, out.getvalue(), err.getvalue()

    def test_self_check_and_validate_and_remote_refusal(self):
        code, out, err = self._invoke(["--self-check", "--json"])
        self.assertEqual(code, 0, err)
        parsed = json.loads(out)
        self.assertTrue(parsed["ok"])
        self.assertEqual(parsed["context_hashes_verified"], 3)
        self.assertTrue(parsed["replay_equivalent"])

        code, _, err = self._invoke(
            ["--probe-loopback", "http://example.com/v1/chat/completions"]
        )
        self.assertEqual(code, 2)
        self.assertIn("REFUSED", err)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx = sample_context()
            tape_path = root / "tape.jsonl"
            ctx_path = root / "contexts.jsonl"
            tape_path.write_text(to_jsonl([sample_record(ctx, tick=60)]), encoding="utf-8")
            ctx_path.write_text(
                json.dumps({"tick": 60, "context": ctx}) + "\n", encoding="utf-8"
            )
            code, out, err = self._invoke(
                [
                    "--validate",
                    str(tape_path),
                    "--contexts",
                    str(ctx_path),
                    "--compare",
                    str(tape_path),
                    "--json",
                ]
            )
            self.assertEqual(code, 0, err)
            data = json.loads(out)
            self.assertTrue(data["ok"])
            self.assertTrue(data["compare_equivalent"])

    def test_file_loading_rejects_standalone_cr_record_separator(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ctx1 = sample_context()
            ctx2 = sample_context(resident_id="resident:42:0:0:2")
            rec1 = json.dumps(sample_record(ctx1, tick=60), ensure_ascii=False)
            rec2 = json.dumps(sample_record(ctx2, tick=120), ensure_ascii=False)

            # Standalone '\r' between two JSON objects must NOT be translated into '\n'.
            cr_tape = root / "cr_tape.jsonl"
            cr_tape.write_bytes((rec1 + "\r" + rec2 + "\n").encode("utf-8"))
            code, out, _ = self._invoke(["--validate", str(cr_tape), "--json"])
            self.assertEqual(code, 1)
            data = json.loads(out)
            self.assertFalse(data["ok"])
            self.assertTrue(any("invalid JSON" in e for e in data["errors"]))

            # Same standalone '\r' rejection for --compare tape file.
            good_tape = root / "good_tape.jsonl"
            good_tape.write_bytes((rec1 + "\n" + rec2 + "\n").encode("utf-8"))
            code, out, _ = self._invoke(
                ["--validate", str(good_tape), "--compare", str(cr_tape), "--json"]
            )
            self.assertEqual(code, 1)
            cmp_data = json.loads(out)
            self.assertFalse(cmp_data["ok"])
            self.assertFalse(cmp_data["compare_equivalent"])

            # Same standalone '\r' rejection for --contexts JSONL file.
            c1 = json.dumps({"tick": 60, "context": ctx1}, ensure_ascii=False)
            c2 = json.dumps({"tick": 120, "context": ctx2}, ensure_ascii=False)
            cr_ctx = root / "cr_contexts.jsonl"
            cr_ctx.write_bytes((c1 + "\r" + c2 + "\n").encode("utf-8"))
            code, _, err = self._invoke(
                ["--validate", str(good_tape), "--contexts", str(cr_ctx)]
            )
            self.assertEqual(code, 1)
            self.assertIn("ERROR:", err)

    def test_loads_strict_json_rejects_nan_and_infinity(self):
        for bad_token in ("NaN", "Infinity", "-Infinity"):
            with self.subTest(token=bad_token):
                with self.assertRaises(harness.NonFiniteJsonError):
                    harness.loads_strict_json(f'{{"tick": {bad_token}}}')

                ctx = sample_context()
                raw_line = (
                    f'{{"schema_version":1,"tick":{bad_token},"resident_id":"r1",'
                    f'"context_hash":"{harness.compute_context_hash(ctx)}",'
                    '"reply":{"line":"Hi","mood":"calm","expression_hint":"relaxed"},'
                    '"source":"local_llm"}\n'
                )
                rep = harness.validate_tape_text(raw_line)
                self.assertFalse(rep["ok"])
                self.assertTrue(
                    any("non-finite JSON constant" in e for e in rep["errors"]),
                    rep["errors"],
                )

    def test_read_utf8_raw_enforces_max_tape_file_bytes_and_rejects_symlinks(self):
        self.assertEqual(
            harness.MAX_TAPE_FILE_BYTES,
            harness.MAX_TAPE_RECORDS * harness.MAX_TAPE_LINE_BYTES,
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            tape_path = root / "tape.jsonl"
            sample_line = '{"schema_version":1,"tick":60}\n'
            encoded_line = sample_line.encode("utf-8")
            tape_path.write_bytes(encoded_line)
            exact_len = len(encoded_line)

            self.assertEqual(
                harness.read_utf8_raw(tape_path, max_bytes=exact_len),
                sample_line,
            )
            with self.assertRaises(ValueError) as cm:
                harness.read_utf8_raw(tape_path, max_bytes=exact_len - 1)
            self.assertIn("tape file exceeds", str(cm.exception))

            with mock.patch.object(harness, "MAX_TAPE_FILE_BYTES", exact_len - 1):
                code_big, _, err_big = self._invoke(["--validate", str(tape_path)])
                self.assertEqual(code_big, 1)
                self.assertIn("tape file exceeds", err_big)

            orig_is_symlink = Path.is_symlink

            def fake_is_symlink(p: Path) -> bool:
                try:
                    return orig_is_symlink(p) or p.resolve() == tape_path.resolve()
                except OSError:
                    return False

            with mock.patch.object(Path, "is_symlink", fake_is_symlink):
                code, _, err = self._invoke(["--validate", str(tape_path)])
                self.assertEqual(code, 1)
                self.assertIn("symlink file refused", err)

    def test_replay_offline_rejects_duplicate_tick_and_resident_entries(self):
        ctx = sample_context()
        rec_first = sample_record(
            ctx,
            tick=60,
            reply={
                "line": "First recorded line.",
                "mood": "calm",
                "expression_hint": "relaxed",
            },
        )
        rec_second = sample_record(
            ctx,
            tick=60,
            reply={
                "line": "Conflicting duplicate line.",
                "mood": "warm",
                "expression_hint": "happy",
            },
        )
        replayed, errors = harness.replay_offline(
            [rec_first, rec_second],
            [{"tick": 60, "context": ctx}],
        )
        self.assertEqual(replayed, [])
        self.assertTrue(
            any("duplicate (tick=60" in e for e in errors),
            errors,
        )

    def test_cli_rejects_ignored_flag_combinations_and_abbreviations(self):
        invalid_argvs = (
            ["--self-check", "--contexts", "ctx.jsonl"],
            ["--self-check", "--compare", "other.jsonl"],
            ["--self-check", "--model", "custom"],
            ["--probe-loopback", "http://127.0.0.1:8080/v1/chat/completions", "--contexts", "ctx.jsonl"],
            ["--probe-loopback", "http://127.0.0.1:8080/v1/chat/completions", "--compare", "other.jsonl"],
            ["--validate", "tape.jsonl", "--timeout-ms", "200"],
            ["--validate", "tape.jsonl", "--max-bytes", "1024"],
            ["--validate", "tape.jsonl", "--model", "custom"],
            ["--self"],
        )
        for argv in invalid_argvs:
            with self.subTest(argv=argv):
                with self.assertRaises(SystemExit) as cm:
                    self._invoke(argv)
                self.assertEqual(cm.exception.code, 2)

    def test_validate_rejects_oversized_5000_digit_json_integer_cleanly(self):
        oversized_line = '{"tick":' + ("9" * 5000) + "}\n"
        rep = harness.validate_tape_text(oversized_line)
        self.assertFalse(rep["ok"])
        self.assertTrue(
            any(e.startswith("line 1: invalid JSON") for e in rep["errors"]),
            rep["errors"],
        )

        with tempfile.TemporaryDirectory() as tmp:
            tape_path = Path(tmp).resolve() / "oversized_tick.jsonl"
            tape_path.write_bytes(oversized_line.encode("utf-8"))
            code, out, err = self._invoke(["--validate", str(tape_path), "--json"])
            self.assertEqual(code, 1, err)
            parsed = json.loads(out)
            self.assertFalse(parsed["ok"])
            self.assertTrue(
                any(e.startswith("line 1: invalid JSON") for e in parsed["errors"]),
                parsed["errors"],
            )


if __name__ == "__main__":
    unittest.main()
