#!/usr/bin/env python3
"""Audit Elnath save JSON invariants and PROTOCOL_ID/schema consistency.

Pure Python standard library only. Does not build Rust or modify repository files.
Note: pure stdlib checks BLAKE3 digests for 64-character lowercase hex format only
(cryptographic digest verification runs in the Rust workspace crates).

    python -I -B tools/audit_save_compat.py --check-repo
    python -I -B tools/audit_save_compat.py --save-json path/to/valley.save
    python -I -B tools/audit_save_compat.py --check-repo --save-json path/to/valley.save
"""

from __future__ import annotations

import argparse
import json
import math
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
_TOOLS_DIR = str(Path(__file__).resolve().parent)
_added_tools_dir = _TOOLS_DIR not in sys.path
if _added_tools_dir:
    sys.path.insert(0, _TOOLS_DIR)
try:
    import lint_hotpaths as _rust_lex
finally:
    if _added_tools_dir:
        try:
            sys.path.remove(_TOOLS_DIR)
        except ValueError:
            pass

# Bounded file size cap matching crates/elnath_sim/src/session.rs (4 MiB).
MAX_SAVE_BYTES = 4 * 1024 * 1024
BLAKE3_HEX_CHARS = 64
BLAKE3_HEX_RE = re.compile(r"^[0-9a-f]{64}$")

# ASCII "ELNATH" in the high 48 bits of PROTOCOL_ID.
PROTOCOL_MAGIC_PREFIX = 0x454C_4E41_5448
PROTOCOL_LITERAL_RE = re.compile(
    r"\b0x454[Cc]_?4[Ee]41_?5448_?[0-9A-Fa-f]{4}(?:_?[iu](?:8|16|32|64|128|size))?\b"
)
_INT_TYPE_SUFFIX_RE = re.compile(r"(?:_?[iu](?:8|16|32|64|128|size))$")

# Integer bounds matching Rust wire/save types.
I16_MIN = -(1 << 15)
I16_MAX = (1 << 15) - 1
I32_MIN = -(1 << 31)
I32_MAX = (1 << 31) - 1
U16_MAX = (1 << 16) - 1
U32_MAX = (1 << 32) - 1
U64_MAX = (1 << 64) - 1

# Structural bounds pinned in crates/elnath_sim/src/{simulation,session,journal}.rs.
MAX_ATLAS_ACTORS = 1_000_000
MAX_EXPEDITION_COMMANDS = 2048
MAX_SESSION_ACTORS = 16
MAX_SESSION_TICKS = 36_000
MAX_SESSION_ACTOR_TICKS = 144_000
MAX_SESSION_ENTRIES = 16_384

# Default expected schema versions (cross-checked live against Rust sources).
DEFAULT_SCHEMAS = {
    "atlas_schema": 1,
    "checkpoint_schema": 5,
    "session_schema": 1,
    "region_schema": 2,
    "xr_schema": 1,
    "seat_schema": 1,
}

VALID_TIMES_OF_DAY = frozenset({"Dawn", "Morning", "Midday", "Dusk", "Night"})
VALID_WEATHERS = frozenset({"Clear", "Breeze", "Rain", "Storm"})
VALID_EXPEDITION_ACTORS = frozenset({"A", "B"})
VALID_SESSION_MODES = frozenset({"Region", "Atlas"})

ATLAS_SAVE_REQUIRED_KEYS = frozenset({"schema", "seed", "tick", "actors", "regions"})
ATLAS_SAVE_OPTIONAL_KEYS = frozenset({"expedition", "rules_digest", "living_rev"})
ACTOR_SAVE_REQUIRED_KEYS = frozenset({"region", "body", "crafter"})
ACTOR_ID_KEYS = ("id", "actor_id", "slot")
BODY_REQUIRED_KEYS = frozenset({"position", "vertical_qmm", "grounded"})
CRAFTER_REQUIRED_KEYS = frozenset({"inventory", "skills", "task", "progress"})
CRAFTER_OPTIONAL_KEYS = frozenset({"streak", "boosts", "stamina", "dodge", "disciplines"})
REGION_DELTA_REQUIRED_KEYS = frozenset({"region_hash", "tick", "residents", "events"})
REGION_DELTA_OPTIONAL_KEYS = frozenset({"market", "npc_memories", "order_book"})
RESIDENT_DELTA_REQUIRED_KEYS = frozenset({"routine", "skills", "body"})
EXPEDITION_REQUIRED_KEYS = frozenset({"commands", "digest"})

CHECKPOINT_REQUIRED_KEYS = frozenset({
    "schema",
    "region_hash",
    "tick",
    "clock",
    "actors",
    "crafters",
    "residents",
    "events",
})
CHECKPOINT_OPTIONAL_KEYS = frozenset({"market", "npc_memories", "order_book", "rules_digest"})
CLOCK_REQUIRED_KEYS = frozenset({"day", "second_of_day", "time", "weather"})

SESSION_DOC_KEYS = frozenset({"session", "expected_digest"})
SESSION_RECORDING_KEYS = frozenset({
    "schema",
    "mode",
    "seed",
    "initial_region",
    "actors",
    "final_tick",
    "entries",
})
LIVING_REV = 1  # crates/elnath_sim/src/simulation/living.rs
SESSION_RECORDING_OPTIONAL_KEYS = frozenset({"rules_digest", "living_rev", "living_since"})
SESSION_ENTRY_KEYS = frozenset({"tick", "inputs"})

SEAT_FILE_KEYS = frozenset({"schema", "seed", "checkpoints"})
SEAT_CHECKPOINT_KEYS = frozenset({"atlas", "seats"})
SEAT_NUMBERS_KEYS = frozenset({"seq", "started"})

NET_PROTOCOL_CONSUMERS = (
    "crates/elnath_net/src/server.rs",
    "crates/elnath_net/src/login.rs",
    "crates/elnath_net/src/token.rs",
    "crates/elnath_net/src/bin/elnath_server.rs",
)


def is_strict_int(value: object) -> bool:
    """Return True only for exact Python ints, excluding booleans."""
    return isinstance(value, int) and not isinstance(value, bool)


def is_valid_blake3_hex(value: object) -> bool:
    """Return True if value is a 64-character lowercase hex BLAKE3 digest."""
    return isinstance(value, str) and bool(BLAKE3_HEX_RE.fullmatch(value))


def _reject_json_constant(token: str) -> None:
    raise ValueError(f"forbidden non-finite JSON token {token!r}")


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def _parse_protocol_literal(literal: str) -> int:
    stem = _INT_TYPE_SUFFIX_RE.sub("", literal.strip()).replace("_", "")
    return int(stem, 16)


def strip_rust_comments(source: str) -> str:
    """Blank Rust // and nested /* */ comments while preserving string/char literals."""
    n = len(source)
    parts: list[str] = []
    pos = 0
    while pos < n:
        match = _rust_lex.SANITIZE_LEAD_RE.search(source, pos)
        if not match:
            parts.append(source[pos:])
            break
        start = match.start()
        tok = match.group(0)
        if tok == "//":
            parts.append(source[pos:start])
            end = source.find("\n", match.end())
            end = n if end < 0 else end
            parts.append(" " * (end - start))
            pos = end
        elif tok == "/*":
            parts.append(source[pos:start])
            depth = 1
            cur = match.end()
            while cur < n and depth > 0:
                if source[cur] == "/" and cur + 1 < n and source[cur + 1] == "*":
                    depth += 1
                    cur += 2
                elif source[cur] == "*" and cur + 1 < n and source[cur + 1] == "/":
                    depth -= 1
                    cur += 2
                else:
                    cur += 1
            parts.append(_rust_lex._blank_segment(source[start:cur]))
            pos = cur
        elif tok == '"':
            cur = match.end()
            while cur < n and source[cur] != '"':
                cur += 2 if source[cur] == "\\" else 1
            end = min(cur + 1, n)
            parts.append(source[pos:end])
            pos = end
        elif tok == "'":
            end_char = _rust_lex._scan_char_literal(source, start)
            if end_char is None:
                parts.append(source[pos : match.end()])
                pos = match.end()
            else:
                parts.append(source[pos:end_char])
                pos = end_char
        else:
            # Raw string: r"...", r#"..."#, br#"..."#, cr#"..."#
            close = '"' + (match.group(1) or "")
            close_pos = source.find(close, match.end())
            end = n if close_pos < 0 else close_pos + len(close)
            parts.append(source[pos:end])
            pos = end
    return "".join(parts)


def strip_cfg_test_blocks(source: str) -> str:
    """Remove #[cfg(test)] / #![cfg(test)] / #[test] blocks without desyncing on strings or chars."""
    sanitized = _rust_lex.sanitize_rust(source)
    comment_stripped = strip_rust_comments(source)
    n = len(sanitized)
    out = list(comment_stripped)
    work = list(sanitized)

    inner_matches = list(_rust_lex.INNER_CFG_TEST_RE.finditer(sanitized))
    if inner_matches:
        inline_mod_braces = {
            m.end() - 1: m.group(1)
            for m in _rust_lex.INLINE_MOD_HEADER_RE.finditer(sanitized)
        }
        brace_stack: list[tuple[int, str | None]] = []
        paren_depth = 0
        bracket_depth = 0
        delim_iter = _rust_lex.DELIM_RE.finditer(sanitized)
        next_delim = next(delim_iter, None)

        for m in inner_matches:
            target = m.start()
            while next_delim is not None and next_delim.start() < target:
                ch = next_delim.group(0)
                pos_d = next_delim.start()
                if ch == "{":
                    brace_stack.append((pos_d, inline_mod_braces.get(pos_d)))
                elif ch == "}":
                    if brace_stack:
                        brace_stack.pop()
                elif ch == "(":
                    paren_depth += 1
                elif ch == ")":
                    if paren_depth > 0:
                        paren_depth -= 1
                elif ch == "[":
                    bracket_depth += 1
                elif ch == "]":
                    if bracket_depth > 0:
                        bracket_depth -= 1
                next_delim = next(delim_iter, None)

            if not brace_stack and paren_depth == 0 and bracket_depth == 0:
                return "".join("\n" if c == "\n" else " " for c in source)

            if brace_stack and paren_depth == 0 and bracket_depth == 0:
                open_pos, _ = brace_stack[-1]
                close_end = _rust_lex._find_matching(sanitized, open_pos, "{", "}")
                inner_end = (
                    close_end - 1
                    if close_end > open_pos + 1 and sanitized[close_end - 1] == "}"
                    else close_end
                )
                _rust_lex._blank_span(out, open_pos + 1, inner_end)
                _rust_lex._blank_span(work, open_pos + 1, inner_end)

    work_src = "".join(work)
    pos = 0
    while pos < n:
        m = _rust_lex.OUTER_TEST_ATTR_RE.search(work_src, pos)
        if not m:
            break
        item_end = _rust_lex._scan_attributed_item_end(work_src, m.end())
        _rust_lex._blank_span(out, m.start(), item_end)
        pos = item_end
    return "".join(out)


def _sanitize_production_rust(
    source: str, file_path: Path | None = None
) -> tuple[str, set[Path]]:
    """Return comment/literal-sanitized and test-stripped Rust code plus test submodule paths."""
    sanitized = _rust_lex.sanitize_rust(source)
    stripped, _, outline_test_files = _rust_lex.strip_cfg_test(source, sanitized, file_path)
    return stripped, outline_test_files


def _clean_int_token(token: str) -> str:
    s = token.strip()
    while len(s) >= 2 and s[0] == "(" and s[-1] == ")":
        depth = 0
        outer_matches = True
        for idx, ch in enumerate(s):
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0 and idx < len(s) - 1:
                    outer_matches = False
                    break
        if not outer_matches or depth != 0:
            break
        s = s[1:-1].strip()
    return _INT_TYPE_SUFFIX_RE.sub("", s).replace("_", "")


def parse_rust_int_expr(expr: str) -> int:
    """Parse a bounded Rust integer constant expression (literal, *, or <<)."""
    cleaned = _clean_int_token(expr)
    if re.fullmatch(r"0[xX][0-9A-Fa-f]+|\d+", cleaned):
        return int(cleaned, 0)
    if "*" in cleaned:
        product = 1
        for part in cleaned.split("*"):
            token = _clean_int_token(part)
            if not re.fullmatch(r"0[xX][0-9A-Fa-f]+|\d+", token):
                raise ValueError(f"unsupported integer expression {expr!r}")
            product *= int(token, 0)
        return product
    if "<<" in cleaned:
        parts = [_clean_int_token(p) for p in cleaned.split("<<")]
        if len(parts) != 2 or not all(re.fullmatch(r"0[xX][0-9A-Fa-f]+|\d+", p) for p in parts):
            raise ValueError(f"unsupported shift expression {expr!r}")
        return int(parts[0], 0) << int(parts[1], 0)
    raise ValueError(f"unsupported integer expression {expr!r}")


def extract_rust_const(text: str, name: str, rust_type: str) -> int | None:
    """Extract a single Rust const integer value from sanitized production source."""
    clean, _ = _sanitize_production_rust(text)
    pattern = re.compile(
        rf"\b(?:pub(?:\s*\([^)]*\))?\s+)?const\s+{re.escape(name)}\s*:\s*{re.escape(rust_type)}\s*=\s*([^;]+);"
    )
    matches = pattern.findall(clean)
    if len(matches) != 1:
        return None
    return parse_rust_int_expr(matches[0])


def _has_symlink_within(root: Path, target: Path) -> bool:
    """Return True if `target` or any ancestor strictly inside `root` is a symlink or escapes `root`."""
    if target.is_symlink():
        return True
    try:
        rel_parts = target.relative_to(root).parts
    except ValueError:
        return True
    cur = root
    for part in rel_parts:
        cur = cur / part
        if cur.is_symlink():
            return True
    try:
        if not target.resolve().is_relative_to(root.resolve()):
            return True
    except OSError:
        return True
    return False


def _collect_rs_files_checked(root: Path, src_dir: Path, errors: list[str]) -> list[Path]:
    """Recursively collect regular `.rs` files under `src_dir`, recording an error on any symlink."""
    if _has_symlink_within(root, src_dir):
        try:
            rel_dir = src_dir.relative_to(root).as_posix()
        except ValueError:
            rel_dir = src_dir.as_posix()
        errors.append(f"{rel_dir}: symlink not allowed")
        return []
    if not src_dir.is_dir():
        return []

    found: list[Path] = []
    stack = [src_dir]
    while stack:
        current = stack.pop()
        try:
            entries = sorted(current.iterdir(), key=lambda p: p.name)
        except OSError as exc:
            rel_cur = current.relative_to(root).as_posix()
            errors.append(f"{rel_cur}: unreadable directory ({exc})")
            continue
        dirs: list[Path] = []
        for entry in entries:
            rel = entry.relative_to(root).as_posix()
            if entry.is_symlink():
                errors.append(f"{rel}: symlink not allowed")
                continue
            if entry.is_dir():
                dirs.append(entry)
            elif entry.is_file() and entry.suffix == ".rs":
                found.append(entry)
        for sub in reversed(dirs):
            stack.append(sub)
    return found


def read_text_checked(root: Path, rel_path: str, errors: list[str]) -> str | None:
    path = root / rel_path
    if _has_symlink_within(root, path):
        errors.append(f"{rel_path}: symlink not allowed")
        return None
    if not path.is_file():
        errors.append(f"{rel_path}: missing required file")
        return None
    try:
        return path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        errors.append(f"{rel_path}: unreadable ({exc})")
        return None


def extract_repo_schemas(root: Path, errors: list[str]) -> dict[str, int | None]:
    """Read pinned save/protocol schema constants from the Rust workspace."""
    schemas: dict[str, int | None] = {
        "atlas_schema": None,
        "checkpoint_schema": None,
        "session_schema": None,
        "session_max_bytes": None,
        "region_schema": None,
        "region_generator": None,
        "xr_schema": None,
        "seat_schema": None,
        "max_actors": None,
    }
    specs = (
        ("crates/elnath_sim/src/atlas.rs", "ATLAS_SCHEMA", "u32", "atlas_schema"),
        ("crates/elnath_sim/src/simulation.rs", "CHECKPOINT_SCHEMA", "u32", "checkpoint_schema"),
        ("crates/elnath_sim/src/simulation.rs", "MAX_ACTORS", "usize", "max_actors"),
        ("crates/elnath_sim/src/session.rs", "SCHEMA", "u32", "session_schema"),
        ("crates/elnath_sim/src/session.rs", "MAX_BYTES", "u64", "session_max_bytes"),
        ("crates/elnath_core/src/region.rs", "REGION_SCHEMA", "u32", "region_schema"),
        ("crates/elnath_core/src/region.rs", "REGION_GENERATOR", "u32", "region_generator"),
        ("crates/elnath_core/src/xr.rs", "XR_BRIDGE_SCHEMA_VERSION", "u32", "xr_schema"),
        ("crates/elnath_net/src/persistence/seat_numbers.rs", "SCHEMA", "u32", "seat_schema"),
    )
    cache: dict[str, str | None] = {}
    for rel_path, const_name, rust_type, key in specs:
        if rel_path not in cache:
            cache[rel_path] = read_text_checked(root, rel_path, errors)
        text = cache[rel_path]
        if text is None:
            continue
        try:
            value = extract_rust_const(text, const_name, rust_type)
        except ValueError as exc:
            errors.append(f"{rel_path}: could not parse {const_name} ({exc})")
            continue
        if value is None or value <= 0:
            errors.append(f"{rel_path}: missing or non-positive {const_name}: {rust_type}")
            continue
        schemas[key] = value

    # Verify Atlas struct Save declares the required fields.
    atlas_text = cache.get("crates/elnath_sim/src/atlas.rs")
    if atlas_text is not None:
        clean_atlas, _ = _sanitize_production_rust(atlas_text)
        save_match = re.search(r"struct\s+Save[^{]*\{([^}]*)\}", clean_atlas, re.S)
        if not save_match:
            errors.append("crates/elnath_sim/src/atlas.rs: missing struct Save definition")
        else:
            body = save_match.group(1)
            fields = set(re.findall(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(\w+)\s*:", body, re.M))
            missing = sorted(ATLAS_SAVE_REQUIRED_KEYS - fields)
            if missing:
                errors.append(f"crates/elnath_sim/src/atlas.rs: struct Save missing required fields {missing}")

    if schemas["session_max_bytes"] is not None and schemas["session_max_bytes"] > MAX_SAVE_BYTES:
        errors.append(
            f"crates/elnath_sim/src/session.rs: MAX_BYTES={schemas['session_max_bytes']} exceeds {MAX_SAVE_BYTES}"
        )

    return schemas


def audit_repo(root: Path) -> tuple[dict[str, object], list[str]]:
    """Audit PROTOCOL_ID and save schema consistency across code and docs."""
    errors: list[str] = []
    report: dict[str, object] = {
        "root": str(root),
        "protocol_id_hex": None,
        "protocol_version": None,
        "schemas": {},
        "checked_components": [],
    }

    # 1. Extract authoritative PROTOCOL_ID from crates/elnath_net/src/lib.rs.
    net_lib_rel = "crates/elnath_net/src/lib.rs"
    net_lib_text = read_text_checked(root, net_lib_rel, errors)
    protocol_id: int | None = None
    protocol_version: int | None = None
    if net_lib_text is not None:
        try:
            protocol_id = extract_rust_const(net_lib_text, "PROTOCOL_ID", "u64")
        except ValueError as exc:
            errors.append(f"{net_lib_rel}: invalid PROTOCOL_ID ({exc})")
        if protocol_id is None:
            errors.append(f"{net_lib_rel}: missing pub const PROTOCOL_ID: u64")
        else:
            prefix = protocol_id >> 16
            version = protocol_id & 0xFFFF
            if prefix != PROTOCOL_MAGIC_PREFIX or version == 0:
                errors.append(
                    f"{net_lib_rel}: PROTOCOL_ID 0x{protocol_id:016X} does not match expected ELNATH prefix"
                )
            else:
                protocol_version = version
                report["protocol_id_hex"] = f"0x{protocol_id:016X}"
                report["protocol_version"] = protocol_version
                report["checked_components"].append("elnath_net")

    # 2. Check elnath_net consumers and forbid conflicting production protocol literals.
    if protocol_id is not None:
        net_outline_tests: set[Path] = set()
        if net_lib_text is not None:
            _, discovered = _sanitize_production_rust(net_lib_text, root / net_lib_rel)
            net_outline_tests.update(discovered)

        for consumer_rel in NET_PROTOCOL_CONSUMERS:
            consumer_text = read_text_checked(root, consumer_rel, errors)
            if consumer_text is None:
                continue
            clean, discovered = _sanitize_production_rust(consumer_text, root / consumer_rel)
            net_outline_tests.update(discovered)
            if not re.search(r"\bPROTOCOL_ID\b", clean):
                errors.append(f"{consumer_rel}: does not reference PROTOCOL_ID")
            for literal in PROTOCOL_LITERAL_RE.findall(clean):
                if _parse_protocol_literal(literal) != protocol_id:
                    errors.append(
                        f"{consumer_rel}: conflicting protocol literal {literal} (expected 0x{protocol_id:016X})"
                    )

        net_src_dir = root / "crates" / "elnath_net" / "src"
        net_rs_files = _collect_rs_files_checked(root, net_src_dir, errors)
        net_cleaned: list[tuple[Path, str, str]] = []
        for rs_file in net_rs_files:
            rel = rs_file.relative_to(root).as_posix()
            if rel == net_lib_rel:
                continue
            raw_text = read_text_checked(root, rel, errors)
            if raw_text is None:
                continue
            clean, discovered = _sanitize_production_rust(raw_text, rs_file)
            net_outline_tests.update(discovered)
            net_cleaned.append((rs_file, rel, clean))

        for rs_file, rel, clean in net_cleaned:
            if rs_file.resolve() in net_outline_tests:
                continue
            if re.search(r"\b(?:const|static(?:\s+mut)?)\s+PROTOCOL_ID\b", clean):
                errors.append(f"{rel}: duplicate PROTOCOL_ID definition outside {net_lib_rel}")
            for literal in PROTOCOL_LITERAL_RE.findall(clean):
                if _parse_protocol_literal(literal) != protocol_id:
                    errors.append(
                        f"{rel}: conflicting protocol literal {literal} (expected 0x{protocol_id:016X})"
                    )

    # 3. Check elnath_client shares elnath_net::PROTOCOL_ID with zero conflicting overrides.
    client_cargo_rel = "crates/elnath_client/Cargo.toml"
    client_cargo = read_text_checked(root, client_cargo_rel, errors)
    if client_cargo is not None:
        if not re.search(r'(?m)^\s*elnath_net\s*=\s*\{[^}]*path\s*=\s*"\.\./elnath_net"', client_cargo):
            errors.append(f"{client_cargo_rel}: missing workspace dependency on ../elnath_net")
        else:
            report["checked_components"].append("elnath_client")

    client_online_rel = "crates/elnath_client/src/online.rs"
    client_online = read_text_checked(root, client_online_rel, errors)
    if client_online is not None:
        clean_online, _ = _sanitize_production_rust(client_online, root / client_online_rel)
        if not re.search(r"\belnath_net\b", clean_online):
            errors.append(f"{client_online_rel}: does not import elnath_net protocol client")

    client_src_dir = root / "crates" / "elnath_client" / "src"
    if protocol_id is not None:
        client_rs_files = _collect_rs_files_checked(root, client_src_dir, errors)
        client_outline_tests: set[Path] = set()
        client_cleaned: list[tuple[Path, str, str]] = []
        for rs_file in client_rs_files:
            rel = rs_file.relative_to(root).as_posix()
            raw_text = read_text_checked(root, rel, errors)
            if raw_text is None:
                continue
            clean, discovered = _sanitize_production_rust(raw_text, rs_file)
            client_outline_tests.update(discovered)
            client_cleaned.append((rs_file, rel, clean))

        for rs_file, rel, clean in client_cleaned:
            if rs_file.resolve() in client_outline_tests:
                continue
            for decl_match in re.finditer(
                r"\b(const|static(?:\s+mut)?)\s+PROTOCOL_ID\b(?:\s*:\s*([^=;]+))?(?:\s*=\s*([^;]+))?;",
                clean,
            ):
                decl_kind = " ".join(decl_match.group(1).split())
                if decl_kind != "const":
                    errors.append(
                        f"{rel}: conflicting PROTOCOL_ID definition ({decl_kind} PROTOCOL_ID not allowed; expected const u64 = 0x{protocol_id:016X})"
                    )
                    continue
                raw_type = decl_match.group(2) or ""
                raw_expr = (decl_match.group(3) or "").strip()
                norm_type = "".join(raw_type.split())
                norm_expr = "".join(raw_expr.split())
                if norm_type != "u64":
                    errors.append(
                        f"{rel}: conflicting PROTOCOL_ID definition (type {norm_type or '<missing>'}, expected u64 = 0x{protocol_id:016X})"
                    )
                    continue
                if norm_expr in ("elnath_net::PROTOCOL_ID", "::elnath_net::PROTOCOL_ID"):
                    continue
                try:
                    val = parse_rust_int_expr(raw_expr)
                except ValueError:
                    val = -1
                if val != protocol_id:
                    errors.append(
                        f"{rel}: conflicting PROTOCOL_ID definition (expected 0x{protocol_id:016X})"
                    )
            for literal in PROTOCOL_LITERAL_RE.findall(clean):
                if _parse_protocol_literal(literal) != protocol_id:
                    errors.append(
                        f"{rel}: conflicting protocol literal {literal} (expected 0x{protocol_id:016X})"
                    )

    # 4. Extract save schema constants from Rust crates.
    schemas = extract_repo_schemas(root, errors)
    report["schemas"] = schemas

    # 5. Check README.md consistency.
    readme_text = read_text_checked(root, "README.md", errors)
    if readme_text is not None and protocol_version is not None and protocol_id is not None:
        report["checked_components"].append("README.md")
        matching_versions = [
            int(v)
            for v in re.findall(r"\bUse matching protocol (\d+) client and server builds\b", readme_text)
        ]
        if not matching_versions:
            errors.append("README.md: missing 'Use matching protocol <N> client and server builds' statement")
        else:
            for ver in matching_versions:
                if ver != protocol_version:
                    errors.append(
                        f"README.md: protocol version mismatch (found protocol {ver}, expected {protocol_version})"
                    )
        all_readme_protos = [int(v) for v in re.findall(r"\b[Pp]rotocol\s+(\d+)\b", readme_text)]
        if all_readme_protos and max(all_readme_protos) > protocol_version:
            errors.append(
                f"README.md: mentions protocol {max(all_readme_protos)} newer than PROTOCOL_ID version {protocol_version}"
            )
        for literal in PROTOCOL_LITERAL_RE.findall(readme_text):
            if _parse_protocol_literal(literal) != protocol_id:
                errors.append(
                    f"README.md: conflicting protocol literal {literal} (expected 0x{protocol_id:016X})"
                )

    # 6. Check docs/SYSTEMS.md consistency (protocol + schema table pins).
    systems_text = read_text_checked(root, "docs/SYSTEMS.md", errors)
    if systems_text is not None and protocol_version is not None and protocol_id is not None:
        report["checked_components"].append("docs/SYSTEMS.md")
        matching_sys = [
            int(v)
            for v in re.findall(r"\bUse matching protocol (\d+) client and server builds\b", systems_text)
        ]
        if not matching_sys:
            errors.append(
                "docs/SYSTEMS.md: missing 'Use matching protocol <N> client and server builds' statement"
            )
        else:
            for ver in matching_sys:
                if ver != protocol_version:
                    errors.append(
                        f"docs/SYSTEMS.md: protocol version mismatch (found protocol {ver}, expected {protocol_version})"
                    )

        for label, pattern in (
            ("PROTOCOL_ID stays", r"`PROTOCOL_ID`\s+stays\s+(\d+)"),
            ("SeatToken layout", r"\bProtocol\s+(\d+)\s+retains the 66-byte `SeatToken` layout\b"),
            ("seat format", r"\bthe protocol\s+(\d+)\s+seat format\b"),
        ):
            for ver_str in re.findall(pattern, systems_text):
                ver = int(ver_str)
                if ver != protocol_version:
                    errors.append(
                        f"docs/SYSTEMS.md: {label} names protocol {ver}, expected {protocol_version}"
                    )

        all_sys_protos = [int(v) for v in re.findall(r"\b[Pp]rotocol\s+(\d+)\b", systems_text)]
        if not all_sys_protos:
            errors.append("docs/SYSTEMS.md: no protocol version mentions found")
        elif max(all_sys_protos) != protocol_version:
            errors.append(
                f"docs/SYSTEMS.md: highest mentioned protocol is {max(all_sys_protos)}, expected {protocol_version}"
            )

        for literal in PROTOCOL_LITERAL_RE.findall(systems_text):
            if _parse_protocol_literal(literal) != protocol_id:
                errors.append(
                    f"docs/SYSTEMS.md: conflicting protocol literal {literal} (expected 0x{protocol_id:016X})"
                )

        # Verify documented Checkpoint schema and Atlas save schema table rows.
        for label, pattern, schema_key in (
            ("Checkpoint schema", r"\|\s*Checkpoint schema\s*\|\s*(\d+)\s*\|\s*`CHECKPOINT_SCHEMA`\s*\|", "checkpoint_schema"),
            ("Atlas save schema", r"\|\s*Atlas save schema\s*\|\s*(\d+)\s*\|\s*`ATLAS_SCHEMA`\s*\|", "atlas_schema"),
        ):
            found = re.findall(pattern, systems_text)
            expected = schemas.get(schema_key)
            if not found:
                errors.append(f"docs/SYSTEMS.md: missing '{label}' constant table row")
            elif expected is not None and any(int(v) != expected for v in found):
                errors.append(
                    f"docs/SYSTEMS.md: '{label}' documents {found}, expected {expected}"
                )

    return report, errors


def _check_finite_numbers(value: object, path: str, errors: list[str]) -> None:
    """Recursively verify no NaN or Infinity float exists anywhere in decoded data."""
    if isinstance(value, float):
        if not math.isfinite(value):
            errors.append(f"{path}: non-finite float value {value!r}")
    elif isinstance(value, list):
        for idx, item in enumerate(value):
            _check_finite_numbers(item, f"{path}[{idx}]", errors)
    elif isinstance(value, dict):
        for k, v in value.items():
            _check_finite_numbers(v, f"{path}.{k}", errors)


def _check_int_range(
    value: object,
    low: int,
    high: int,
    label: str,
    errors: list[str],
) -> bool:
    if not is_strict_int(value):
        errors.append(f"{label}: expected integer, got {type(value).__name__}")
        return False
    if not (low <= value <= high):
        errors.append(f"{label}: integer {value} out of bounds [{low}, {high}]")
        return False
    return True


def _check_int_vec(
    value: object,
    length: int,
    low: int,
    high: int,
    label: str,
    errors: list[str],
) -> tuple[int, ...] | None:
    if not isinstance(value, list) or len(value) != length:
        errors.append(f"{label}: expected {length}-element integer coordinate array")
        return None
    coords: list[int] = []
    ok = True
    for idx, elem in enumerate(value):
        if not _check_int_range(elem, low, high, f"{label}[{idx}]", errors):
            ok = False
        else:
            coords.append(elem)
    return tuple(coords) if ok else None


def _check_body(body: object, label: str, errors: list[str]) -> None:
    if not isinstance(body, dict):
        errors.append(f"{label}: expected object")
        return
    missing = sorted(BODY_REQUIRED_KEYS - body.keys())
    if missing:
        errors.append(f"{label}: missing required fields {missing}")
    unknown = sorted(body.keys() - BODY_REQUIRED_KEYS - set(ACTOR_ID_KEYS))
    if unknown:
        errors.append(f"{label}: unknown fields {unknown}")
    if "position" in body:
        _check_int_vec(body["position"], 3, I32_MIN, I32_MAX, f"{label}.position", errors)
    if "vertical_qmm" in body:
        _check_int_range(body["vertical_qmm"], I32_MIN, I32_MAX, f"{label}.vertical_qmm", errors)
    if "grounded" in body and not isinstance(body["grounded"], bool):
        errors.append(f"{label}.grounded: expected boolean")


def _extract_explicit_id(record: dict[str, object], label: str, errors: list[str]) -> str | None:
    """Return canonical explicit actor/resident ID if present, rejecting invalid types."""
    present = [k for k in ACTOR_ID_KEYS if k in record]
    if len(present) > 1:
        errors.append(f"{label}: ambiguous actor identifier keys {present}")
        return None
    if not present:
        return None
    key = present[0]
    raw_id = record[key]
    if is_strict_int(raw_id):
        if raw_id < 0 or raw_id > U64_MAX:
            errors.append(f"{label}.{key}: actor ID {raw_id} out of u64 bounds")
            return None
        return f"int:{raw_id}"
    if isinstance(raw_id, str) and raw_id.strip():
        return f"str:{raw_id}"
    errors.append(f"{label}.{key}: actor ID must be a non-negative integer or non-empty string")
    return None


def _collect_resident_listings(
    items: object,
    label: str,
    seen_listings: dict[str, str],
    errors: list[str],
) -> None:
    """Mirror atlas.rs unique_ownership: resident-made items cannot be duplicated."""
    if not isinstance(items, list):
        return
    for idx, item in enumerate(items):
        if not isinstance(item, dict):
            continue
        prov = item.get("provenance")
        if not isinstance(prov, dict):
            continue
        maker = prov.get("maker_id")
        tick_crafted = prov.get("tick_crafted")
        # Resident maker serializes as LotId dict {"region": {"seed", "x", "z"}, "slot": u8}.
        if isinstance(maker, dict) and is_strict_int(tick_crafted):
            listing_key = json.dumps([maker, tick_crafted], sort_keys=True, separators=(",", ":"))
            where = f"{label}[{idx}]"
            if listing_key in seen_listings:
                errors.append(
                    f"{where}: duplicate resident-crafted item provenance (also at {seen_listings[listing_key]})"
                )
            else:
                seen_listings[listing_key] = where


def _check_crafter(
    crafter: object,
    label: str,
    seen_listings: dict[str, str],
    errors: list[str],
) -> None:
    if not isinstance(crafter, dict):
        errors.append(f"{label}: expected object")
        return
    missing = sorted(CRAFTER_REQUIRED_KEYS - crafter.keys())
    if missing:
        errors.append(f"{label}: missing required fields {missing}")
    unknown = sorted(crafter.keys() - CRAFTER_REQUIRED_KEYS - CRAFTER_OPTIONAL_KEYS)
    if unknown:
        errors.append(f"{label}: unknown fields {unknown}")
    if "progress" in crafter:
        _check_int_range(crafter["progress"], 0, U16_MAX, f"{label}.progress", errors)
    inv = crafter.get("inventory")
    if isinstance(inv, dict):
        if "items" not in inv or not isinstance(inv["items"], list):
            errors.append(f"{label}.inventory: expected object with 'items' array")
        else:
            _collect_resident_listings(inv["items"], f"{label}.inventory.items", seen_listings, errors)
    elif inv is not None:
        errors.append(f"{label}.inventory: expected object")


def _validate_atlas_save(
    payload: dict[str, object],
    schemas: dict[str, int],
    errors: list[str],
) -> dict[str, object]:
    missing = sorted(ATLAS_SAVE_REQUIRED_KEYS - payload.keys())
    if missing:
        errors.append(f"atlas save: missing required fields {missing}")
    unknown = sorted(payload.keys() - ATLAS_SAVE_REQUIRED_KEYS - ATLAS_SAVE_OPTIONAL_KEYS)
    if unknown:
        errors.append(f"atlas save: unknown fields {unknown}")

    expected_schema = schemas["atlas_schema"]
    schema_val = payload.get("schema")
    if not is_strict_int(schema_val) or schema_val != expected_schema:
        errors.append(
            f"atlas save: schema mismatch (got {schema_val!r}, expected {expected_schema})"
        )

    _check_int_range(payload.get("living_rev", 0), 0, LIVING_REV, "atlas save.living_rev", errors)
    if "seed" in payload:
        _check_int_range(payload["seed"], 0, U64_MAX, "atlas save.seed", errors)
    if "rules_digest" in payload and not is_valid_blake3_hex(payload["rules_digest"]):
        errors.append(
            f"atlas save.rules_digest: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
        )
    save_tick: int | None = None
    if "tick" in payload and _check_int_range(payload["tick"], 0, U64_MAX, "atlas save.tick", errors):
        save_tick = payload["tick"]  # type: ignore[assignment]

    seen_actor_ids: dict[str, int] = {}
    seen_listings: dict[str, str] = {}
    actor_count = 0
    actors = payload.get("actors")
    if not isinstance(actors, list):
        errors.append("atlas save.actors: expected array")
    else:
        actor_count = len(actors)
        if actor_count > MAX_ATLAS_ACTORS:
            errors.append(f"atlas save.actors: count {actor_count} exceeds limit {MAX_ATLAS_ACTORS}")
        for idx, actor in enumerate(actors):
            label = f"atlas save.actors[{idx}]"
            if not isinstance(actor, dict):
                errors.append(f"{label}: expected object")
                continue
            actor_missing = sorted(ACTOR_SAVE_REQUIRED_KEYS - actor.keys())
            if actor_missing:
                errors.append(f"{label}: missing required fields {actor_missing}")
            actor_unknown = sorted(actor.keys() - ACTOR_SAVE_REQUIRED_KEYS - set(ACTOR_ID_KEYS))
            if actor_unknown:
                errors.append(f"{label}: unknown fields {actor_unknown}")
            explicit_id = _extract_explicit_id(actor, label, errors)
            if explicit_id is not None:
                if explicit_id in seen_actor_ids:
                    errors.append(
                        f"{label}: duplicate actor ID {explicit_id!r} (first seen at index {seen_actor_ids[explicit_id]})"
                    )
                else:
                    seen_actor_ids[explicit_id] = idx
            if "region" in actor:
                _check_int_vec(actor["region"], 2, I32_MIN, I32_MAX, f"{label}.region", errors)
            if "body" in actor:
                _check_body(actor["body"], f"{label}.body", errors)
            if "crafter" in actor:
                _check_crafter(actor["crafter"], f"{label}.crafter", seen_listings, errors)

    region_count = 0
    regions = payload.get("regions")
    if not isinstance(regions, list):
        errors.append("atlas save.regions: expected array")
    else:
        region_count = len(regions)
        prev_coord: tuple[int, ...] | None = None
        for idx, entry in enumerate(regions):
            label = f"atlas save.regions[{idx}]"
            if not isinstance(entry, list) or len(entry) != 2:
                errors.append(f"{label}: expected [coord, delta] pair")
                continue
            coord_raw, delta = entry
            coord = _check_int_vec(coord_raw, 2, I32_MIN, I32_MAX, f"{label}[0]", errors)
            if coord is not None:
                if prev_coord is not None and not (prev_coord < coord):
                    errors.append(
                        f"{label}[0]: region coordinates not strictly increasing ({list(prev_coord)} -> {list(coord)})"
                    )
                prev_coord = coord
            if not isinstance(delta, dict):
                errors.append(f"{label}[1]: expected region delta object")
                continue
            delta_missing = sorted(REGION_DELTA_REQUIRED_KEYS - delta.keys())
            if delta_missing:
                errors.append(f"{label}[1]: missing required fields {delta_missing}")
            delta_unknown = sorted(delta.keys() - REGION_DELTA_REQUIRED_KEYS - REGION_DELTA_OPTIONAL_KEYS)
            if delta_unknown:
                errors.append(f"{label}[1]: unknown fields {delta_unknown}")
            if "region_hash" in delta and not is_valid_blake3_hex(delta["region_hash"]):
                errors.append(
                    f"{label}[1].region_hash: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
                )
            if "tick" in delta and _check_int_range(delta["tick"], 1, U64_MAX, f"{label}[1].tick", errors):
                if save_tick is not None and delta["tick"] > save_tick:
                    errors.append(
                        f"{label}[1].tick: region tick {delta['tick']} exceeds world tick {save_tick}"
                    )
            residents = delta.get("residents")
            if not isinstance(residents, list):
                errors.append(f"{label}[1].residents: expected array")
            else:
                seen_res_ids: set[str] = set()
                for r_idx, res in enumerate(residents):
                    r_label = f"{label}[1].residents[{r_idx}]"
                    if not isinstance(res, dict):
                        errors.append(f"{r_label}: expected object")
                        continue
                    res_missing = sorted(RESIDENT_DELTA_REQUIRED_KEYS - res.keys())
                    if res_missing:
                        errors.append(f"{r_label}: missing required fields {res_missing}")
                    res_unknown = sorted(res.keys() - RESIDENT_DELTA_REQUIRED_KEYS - set(ACTOR_ID_KEYS))
                    if res_unknown:
                        errors.append(f"{r_label}: unknown fields {res_unknown}")
                    if "body" in res:
                        _check_body(res["body"], f"{r_label}.body", errors)
                    r_id = _extract_explicit_id(res, r_label, errors)
                    if r_id is not None:
                        if r_id in seen_res_ids:
                            errors.append(f"{r_label}: duplicate resident ID {r_id!r}")
                        seen_res_ids.add(r_id)
            if "events" in delta and not isinstance(delta["events"], dict):
                errors.append(f"{label}[1].events: expected object")
            market = delta.get("market")
            if market is not None:
                if not isinstance(market, dict):
                    errors.append(f"{label}[1].market: expected object")
                else:
                    for key in ("pots", "blades", "items"):
                        if key in market:
                            _collect_resident_listings(
                                market[key], f"{label}[1].market.{key}", seen_listings, errors
                            )

    expedition = payload.get("expedition")
    if expedition is not None:
        if not isinstance(expedition, dict):
            errors.append("atlas save.expedition: expected object")
        else:
            exp_missing = sorted(EXPEDITION_REQUIRED_KEYS - expedition.keys())
            if exp_missing:
                errors.append(f"atlas save.expedition: missing required fields {exp_missing}")
            exp_unknown = sorted(expedition.keys() - EXPEDITION_REQUIRED_KEYS)
            if exp_unknown:
                errors.append(f"atlas save.expedition: unknown fields {exp_unknown}")
            if "digest" in expedition and not is_valid_blake3_hex(expedition["digest"]):
                errors.append(
                    f"atlas save.expedition.digest: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
                )
            commands = expedition.get("commands")
            if not isinstance(commands, list):
                errors.append("atlas save.expedition.commands: expected array")
            else:
                if len(commands) > MAX_EXPEDITION_COMMANDS:
                    errors.append(
                        f"atlas save.expedition.commands: count {len(commands)} exceeds {MAX_EXPEDITION_COMMANDS}"
                    )
                seen_ops: set[tuple[str, int]] = set()
                for c_idx, cmd in enumerate(commands):
                    c_label = f"atlas save.expedition.commands[{c_idx}]"
                    if not isinstance(cmd, dict):
                        errors.append(f"{c_label}: expected object")
                        continue
                    actor = cmd.get("actor")
                    op_id = cmd.get("id")
                    if actor not in VALID_EXPEDITION_ACTORS:
                        errors.append(f"{c_label}.actor: expected one of {sorted(VALID_EXPEDITION_ACTORS)}")
                    if _check_int_range(op_id, 0, U64_MAX, f"{c_label}.id", errors) and isinstance(actor, str):
                        pair = (actor, op_id)  # type: ignore[assignment]
                        if pair in seen_ops:
                            errors.append(f"{c_label}: duplicate expedition actor/operation pair {pair}")
                        seen_ops.add(pair)
                    if "action" not in cmd:
                        errors.append(f"{c_label}: missing 'action'")

    return {"schema": schema_val, "actors": actor_count, "regions": region_count}


def _validate_checkpoint_save(
    payload: dict[str, object],
    schemas: dict[str, int],
    errors: list[str],
) -> dict[str, object]:
    missing = sorted(CHECKPOINT_REQUIRED_KEYS - payload.keys())
    if missing:
        errors.append(f"checkpoint save: missing required fields {missing}")
    unknown = sorted(payload.keys() - CHECKPOINT_REQUIRED_KEYS - CHECKPOINT_OPTIONAL_KEYS)
    if unknown:
        errors.append(f"checkpoint save: unknown fields {unknown}")

    expected_schema = schemas["checkpoint_schema"]
    schema_val = payload.get("schema")
    if not is_strict_int(schema_val) or schema_val != expected_schema:
        errors.append(
            f"checkpoint save: schema mismatch (got {schema_val!r}, expected {expected_schema})"
        )

    if "region_hash" in payload and not is_valid_blake3_hex(payload["region_hash"]):
        errors.append(
            f"checkpoint save.region_hash: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
        )
    if "rules_digest" in payload and not is_valid_blake3_hex(payload["rules_digest"]):
        errors.append(
            f"checkpoint save.rules_digest: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
        )
    if "tick" in payload:
        _check_int_range(payload["tick"], 0, U64_MAX, "checkpoint save.tick", errors)

    clock = payload.get("clock")
    if not isinstance(clock, dict):
        errors.append("checkpoint save.clock: expected object")
    else:
        clock_missing = sorted(CLOCK_REQUIRED_KEYS - clock.keys())
        if clock_missing:
            errors.append(f"checkpoint save.clock: missing required fields {clock_missing}")
        clock_unknown = sorted(clock.keys() - CLOCK_REQUIRED_KEYS)
        if clock_unknown:
            errors.append(f"checkpoint save.clock: unknown fields {clock_unknown}")
        if "day" in clock:
            _check_int_range(clock["day"], 0, U64_MAX, "checkpoint save.clock.day", errors)
        if "second_of_day" in clock:
            _check_int_range(clock["second_of_day"], 0, 239, "checkpoint save.clock.second_of_day", errors)
        if "time" in clock and clock["time"] not in VALID_TIMES_OF_DAY:
            errors.append(f"checkpoint save.clock.time: invalid value {clock['time']!r}")
        if "weather" in clock and clock["weather"] not in VALID_WEATHERS:
            errors.append(f"checkpoint save.clock.weather: invalid value {clock['weather']!r}")

    seen_actor_ids: dict[str, int] = {}
    seen_listings: dict[str, str] = {}
    actors = payload.get("actors")
    crafters = payload.get("crafters")
    actor_count = 0
    if not isinstance(actors, list):
        errors.append("checkpoint save.actors: expected array")
    else:
        actor_count = len(actors)
        if actor_count > MAX_ATLAS_ACTORS:
            errors.append(f"checkpoint save.actors: count {actor_count} exceeds {MAX_ATLAS_ACTORS}")
        for idx, body in enumerate(actors):
            label = f"checkpoint save.actors[{idx}]"
            _check_body(body, label, errors)
            if isinstance(body, dict):
                explicit_id = _extract_explicit_id(body, label, errors)
                if explicit_id is not None:
                    if explicit_id in seen_actor_ids:
                        errors.append(
                            f"{label}: duplicate actor ID {explicit_id!r} (first seen at index {seen_actor_ids[explicit_id]})"
                        )
                    else:
                        seen_actor_ids[explicit_id] = idx

    if not isinstance(crafters, list):
        errors.append("checkpoint save.crafters: expected array")
    else:
        if isinstance(actors, list) and len(crafters) != len(actors):
            errors.append(
                f"checkpoint save.crafters: length {len(crafters)} does not match actors length {len(actors)}"
            )
        for idx, crafter in enumerate(crafters):
            _check_crafter(crafter, f"checkpoint save.crafters[{idx}]", seen_listings, errors)

    residents = payload.get("residents")
    resident_count = 0
    if not isinstance(residents, list):
        errors.append("checkpoint save.residents: expected array")
    else:
        resident_count = len(residents)
        seen_resident_ids: dict[str, int] = {}
        for idx, resident in enumerate(residents):
            label = f"checkpoint save.residents[{idx}]"
            if not isinstance(resident, dict):
                errors.append(f"{label}: expected object")
                continue
            if "body" in resident:
                _check_body(resident["body"], f"{label}.body", errors)
            else:
                errors.append(f"{label}: missing 'body'")
            for pos_field in ("home", "workplace"):
                if pos_field in resident:
                    _check_int_vec(resident[pos_field], 3, I32_MIN, I32_MAX, f"{label}.{pos_field}", errors)
            profile = resident.get("profile")
            res_id = profile.get("id") if isinstance(profile, dict) else resident.get("id")
            if res_id is not None:
                canonical = json.dumps(res_id, sort_keys=True, separators=(",", ":"))
                if canonical in seen_resident_ids:
                    errors.append(
                        f"{label}: duplicate resident/actor ID {canonical} (first seen at index {seen_resident_ids[canonical]})"
                    )
                else:
                    seen_resident_ids[canonical] = idx

    if "events" in payload and not isinstance(payload["events"], dict):
        errors.append("checkpoint save.events: expected object")

    return {"schema": schema_val, "actors": actor_count, "residents": resident_count}


def _validate_session_journal(
    doc: dict[str, object],
    schemas: dict[str, int],
    errors: list[str],
) -> dict[str, object]:
    missing = sorted(SESSION_DOC_KEYS - doc.keys())
    if missing:
        errors.append(f"session journal: missing required fields {missing}")
    unknown = sorted(doc.keys() - SESSION_DOC_KEYS)
    if unknown:
        errors.append(f"session journal: unknown fields {unknown}")

    if "expected_digest" in doc and not is_valid_blake3_hex(doc["expected_digest"]):
        errors.append(
            f"session journal.expected_digest: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
        )

    session = doc.get("session")
    if not isinstance(session, dict):
        errors.append("session journal.session: expected object")
        return {"schema": None}

    rec_missing = sorted(SESSION_RECORDING_KEYS - session.keys())
    if rec_missing:
        errors.append(f"session journal.session: missing required fields {rec_missing}")
    rec_unknown = sorted(session.keys() - SESSION_RECORDING_KEYS - SESSION_RECORDING_OPTIONAL_KEYS)
    if rec_unknown:
        errors.append(f"session journal.session: unknown fields {rec_unknown}")
    if "rules_digest" in session and not is_valid_blake3_hex(session["rules_digest"]):
        errors.append(
            f"session journal.session.rules_digest: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
        )

    expected_schema = schemas["session_schema"]
    schema_val = session.get("schema")
    if not is_strict_int(schema_val) or schema_val != expected_schema:
        errors.append(
            f"session journal: schema mismatch (got {schema_val!r}, expected {expected_schema})"
        )

    mode = session.get("mode")
    if mode not in VALID_SESSION_MODES:
        errors.append(f"session journal.session.mode: expected one of {sorted(VALID_SESSION_MODES)}")

    if "seed" in session:
        _check_int_range(session["seed"], 0, U64_MAX, "session journal.session.seed", errors)

    coord = None
    if "initial_region" in session:
        coord = _check_int_vec(
            session["initial_region"], 2, I32_MIN, I32_MAX, "session journal.session.initial_region", errors
        )
        if mode == "Atlas" and coord is not None and coord != (0, 0):
            errors.append("session journal.session.initial_region: Atlas mode must start at [0, 0]")

    actors = session.get("actors")
    final_tick = session.get("final_tick")
    actors_ok = _check_int_range(actors, 1, MAX_SESSION_ACTORS, "session journal.session.actors", errors)
    tick_ok = _check_int_range(final_tick, 0, MAX_SESSION_TICKS, "session journal.session.final_tick", errors)
    living_rev = session.get("living_rev", 0)
    living_since = session.get("living_since", 0)
    _check_int_range(living_rev, 0, LIVING_REV, "session journal.session.living_rev", errors)
    latest_activation = final_tick if tick_ok and living_rev == LIVING_REV else 0
    _check_int_range(living_since, 0, latest_activation, "session journal.session.living_since", errors)
    if actors_ok and tick_ok and actors * final_tick > MAX_SESSION_ACTOR_TICKS:  # type: ignore[operator]
        errors.append(
            f"session journal.session: actors*final_tick exceeds {MAX_SESSION_ACTOR_TICKS}"
        )

    entries = session.get("entries")
    if not isinstance(entries, list):
        errors.append("session journal.session.entries: expected array")
    else:
        if len(entries) > MAX_SESSION_ENTRIES:
            errors.append(f"session journal.session.entries: count {len(entries)} exceeds {MAX_SESSION_ENTRIES}")
        if tick_ok:
            if final_tick == 0 and entries:
                errors.append("session journal.session.entries: non-empty entries for final_tick == 0")
            elif final_tick > 0 and (not entries or not isinstance(entries[0], dict) or entries[0].get("tick") != 0):
                errors.append("session journal.session.entries: must start at tick 0 when final_tick > 0")
        prev_tick: int | None = None
        prev_inputs: object = None
        for idx, entry in enumerate(entries):
            label = f"session journal.session.entries[{idx}]"
            if not isinstance(entry, dict):
                errors.append(f"{label}: expected object")
                continue
            e_missing = sorted(SESSION_ENTRY_KEYS - entry.keys())
            if e_missing:
                errors.append(f"{label}: missing required fields {e_missing}")
            e_unknown = sorted(entry.keys() - SESSION_ENTRY_KEYS)
            if e_unknown:
                errors.append(f"{label}: unknown fields {e_unknown}")
            e_tick = entry.get("tick")
            if _check_int_range(e_tick, 0, U64_MAX, f"{label}.tick", errors):
                if tick_ok and e_tick >= final_tick:  # type: ignore[operator]
                    errors.append(f"{label}.tick: {e_tick} must be strictly less than final_tick {final_tick}")
                if prev_tick is not None and e_tick <= prev_tick:  # type: ignore[operator]
                    errors.append(f"{label}.tick: out-of-order tick {e_tick} after {prev_tick}")
                prev_tick = e_tick  # type: ignore[assignment]
            inputs = entry.get("inputs")
            if not isinstance(inputs, list):
                errors.append(f"{label}.inputs: expected array")
            else:
                if actors_ok and len(inputs) > actors:  # type: ignore[operator]
                    errors.append(f"{label}.inputs: {len(inputs)} inputs exceed actors {actors}")
                if prev_inputs is not None and inputs == prev_inputs:
                    errors.append(f"{label}.inputs: redundant entry identical to previous entry")
                prev_inputs = inputs
                for slot_idx, intent in enumerate(inputs):
                    if isinstance(intent, dict):
                        if "Move" in intent:
                            _check_int_vec(
                                intent["Move"], 3, I16_MIN, I16_MAX, f"{label}.inputs[{slot_idx}].Move", errors
                            )
                        if "Dodge" in intent:
                            _check_int_vec(
                                intent["Dodge"], 2, I16_MIN, I16_MAX, f"{label}.inputs[{slot_idx}].Dodge", errors
                            )

    return {"schema": schema_val, "actors": actors if actors_ok else None, "entries": len(entries) if isinstance(entries, list) else None}


def _validate_seat_file(
    payload: dict[str, object],
    schemas: dict[str, int],
    errors: list[str],
) -> dict[str, object]:
    missing = sorted(SEAT_FILE_KEYS - payload.keys())
    if missing:
        errors.append(f"seat file: missing required fields {missing}")
    unknown = sorted(payload.keys() - SEAT_FILE_KEYS)
    if unknown:
        errors.append(f"seat file: unknown fields {unknown}")

    expected_schema = schemas["seat_schema"]
    schema_val = payload.get("schema")
    if not is_strict_int(schema_val) or schema_val != expected_schema:
        errors.append(f"seat file: schema mismatch (got {schema_val!r}, expected {expected_schema})")
    if "seed" in payload:
        _check_int_range(payload["seed"], 0, U64_MAX, "seat file.seed", errors)
    checkpoints = payload.get("checkpoints")
    if not isinstance(checkpoints, list) or not checkpoints:
        errors.append("seat file.checkpoints: expected non-empty array")
    else:
        for idx, cp in enumerate(checkpoints):
            label = f"seat file.checkpoints[{idx}]"
            if not isinstance(cp, dict):
                errors.append(f"{label}: expected object")
                continue
            cp_missing = sorted(SEAT_CHECKPOINT_KEYS - cp.keys())
            if cp_missing:
                errors.append(f"{label}: missing required fields {cp_missing}")
            if "atlas" in cp and not is_valid_blake3_hex(cp["atlas"]):
                errors.append(f"{label}.atlas: invalid BLAKE3 hex digest")
            seats = cp.get("seats")
            if not isinstance(seats, list):
                errors.append(f"{label}.seats: expected array")
            else:
                for s_idx, seat in enumerate(seats):
                    s_label = f"{label}.seats[{s_idx}]"
                    if not isinstance(seat, dict):
                        errors.append(f"{s_label}: expected object")
                        continue
                    for key in SEAT_NUMBERS_KEYS:
                        if key not in seat:
                            errors.append(f"{s_label}: missing {key!r}")
                        else:
                            _check_int_range(seat[key], 0, U32_MAX, f"{s_label}.{key}", errors)
    return {"schema": schema_val, "checkpoints": len(checkpoints) if isinstance(checkpoints, list) else None}


def audit_save_data(
    data: object,
    schemas: dict[str, int] | None = None,
) -> tuple[dict[str, object], list[str]]:
    """Validate structural invariants of a decoded Elnath save JSON object."""
    active_schemas = dict(DEFAULT_SCHEMAS)
    if schemas:
        for key, value in schemas.items():
            if value is not None:
                active_schemas[key] = value

    errors: list[str] = []
    _check_finite_numbers(data, "$", errors)
    meta: dict[str, object] = {"kind": None}

    if isinstance(data, list):
        if len(data) != 2:
            errors.append("sealed save: expected 2-element [blake3_hex, payload] JSON array")
            return meta, errors
        digest_hex, payload = data
        if not is_valid_blake3_hex(digest_hex):
            errors.append(
                f"sealed save[0]: invalid BLAKE3 hex digest (expected {BLAKE3_HEX_CHARS} lowercase hex chars)"
            )
        if not isinstance(payload, dict):
            errors.append("sealed save[1]: expected JSON object payload")
            return meta, errors

        if "region_hash" in payload or "crafters" in payload or "clock" in payload:
            meta["kind"] = "checkpoint_save"
            meta.update(_validate_checkpoint_save(payload, active_schemas, errors))
        elif "checkpoints" in payload and "regions" not in payload and "actors" not in payload:
            meta["kind"] = "seat_file"
            meta.update(_validate_seat_file(payload, active_schemas, errors))
        else:
            meta["kind"] = "atlas_save"
            meta.update(_validate_atlas_save(payload, active_schemas, errors))
        return meta, errors

    if isinstance(data, dict) and ("session" in data or "expected_digest" in data):
        meta["kind"] = "session_journal"
        meta.update(_validate_session_journal(data, active_schemas, errors))
        return meta, errors

    errors.append(
        "unrecognized or unsealed save JSON format: expected [blake3_hex, payload] or {session, expected_digest}"
    )
    return meta, errors


def audit_save_file(
    path: Path,
    schemas: dict[str, int] | None = None,
    max_bytes: int = MAX_SAVE_BYTES,
) -> tuple[dict[str, object], list[str]]:
    """Read and audit one Elnath save JSON file under a strict byte size bound."""
    errors: list[str] = []
    summary: dict[str, object] = {
        "path": str(path),
        "bytes": None,
        "kind": None,
        "status": "fail",
    }

    if path.is_symlink():
        errors.append(f"{path}: symlink not allowed")
        return summary, errors

    if not path.exists() or not path.is_file():
        errors.append(f"{path}: missing or non-regular file")
        return summary, errors

    try:
        with path.open("rb") as handle:
            raw = handle.read(max_bytes + 1)
    except OSError as exc:
        errors.append(f"{path}: unreadable ({exc})")
        return summary, errors

    if len(raw) == 0:
        summary["bytes"] = 0
        errors.append(f"{path}: empty save file")
        return summary, errors

    if len(raw) > max_bytes:
        summary["bytes"] = len(raw)
        errors.append(f"{path}: file exceeds maximum size of {max_bytes} bytes (4 MiB cap)")
        return summary, errors

    summary["bytes"] = len(raw)

    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        errors.append(f"{path}: invalid UTF-8 ({exc})")
        return summary, errors

    try:
        decoded = json.loads(
            text,
            parse_constant=_reject_json_constant,
            object_pairs_hook=_unique_object,
        )
    except (ValueError, RecursionError) as exc:
        errors.append(f"{path}: invalid JSON ({exc})")
        return summary, errors

    meta, data_errors = audit_save_data(decoded, schemas=schemas)
    summary.update(meta)
    errors.extend(f"{path}: {err}" for err in data_errors)
    summary["status"] = "fail" if errors else "pass"
    return summary, errors


def resolve_live_schemas(root: Path) -> dict[str, int]:
    """Read schema constants from root if available, falling back to DEFAULT_SCHEMAS."""
    live = dict(DEFAULT_SCHEMAS)
    atlas_rs = root / "crates" / "elnath_sim" / "src" / "atlas.rs"
    if not _has_symlink_within(root, atlas_rs) and atlas_rs.is_file():
        probe_errors: list[str] = []
        extracted = extract_repo_schemas(root, probe_errors)
        for key in DEFAULT_SCHEMAS:
            val = extracted.get(key)
            if val is not None:
                live[key] = val
    return live


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument(
        "--check-repo",
        action="store_true",
        help="verify PROTOCOL_ID and save schema consistency across Rust crates and docs",
    )
    parser.add_argument(
        "--save-json",
        action="append",
        type=Path,
        default=[],
        metavar="PATH",
        help="audit an Elnath save JSON file (repeatable)",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="override repository root directory",
    )
    parser.add_argument(
        "--max-bytes",
        type=int,
        default=MAX_SAVE_BYTES,
        help=f"maximum save JSON file size in bytes (default: {MAX_SAVE_BYTES})",
    )
    args = parser.parse_args(argv)

    if not args.check_repo and not args.save_json:
        args.check_repo = True
    if args.max_bytes <= 0 or args.max_bytes > MAX_SAVE_BYTES:
        parser.error(f"--max-bytes must be between 1 and {MAX_SAVE_BYTES}")

    root = args.root.resolve()
    errors: list[str] = []
    output: dict[str, object] = {}

    schemas = resolve_live_schemas(root)
    if args.check_repo:
        repo_report, repo_errors = audit_repo(root)
        output["repo"] = repo_report
        errors.extend(repo_errors)
        extracted_schemas = repo_report.get("schemas")
        if isinstance(extracted_schemas, dict):
            for key in DEFAULT_SCHEMAS:
                val = extracted_schemas.get(key)
                if is_strict_int(val):
                    schemas[key] = val

    if args.save_json:
        save_reports: list[dict[str, object]] = []
        for save_path in args.save_json:
            save_report, save_errors = audit_save_file(
                save_path, schemas=schemas, max_bytes=args.max_bytes
            )
            save_reports.append(save_report)
            errors.extend(save_errors)
        output["saves"] = save_reports

    output["status"] = "fail" if errors else "pass"
    output["errors"] = errors
    print(json.dumps(output, sort_keys=True))
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
