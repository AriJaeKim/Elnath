#!/usr/bin/env python3
"""Audit tracked repository files for leaked local paths, hostnames, and personal emails.

Stdlib-only script intended for local checks and CI. Uses pattern classes rather
than hardcoded personal strings so the auditor itself contains no personal data.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import re
import stat
import subprocess
import sys

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        from _win_which import resolve_non_cwd_binary
        from lint_hotpaths import (
            DELIM_RE,
            IDENT_RE,
            INNER_CFG_TEST_RE,
            ITEM_KEYWORDS,
            MODIFIER_KEYWORDS,
            NO_ANGLE_KEYWORDS,
            OUTER_TEST_ATTR_RE,
            sanitize_rust,
        )
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    from _win_which import resolve_non_cwd_binary
    from lint_hotpaths import (
        DELIM_RE,
        IDENT_RE,
        INNER_CFG_TEST_RE,
        ITEM_KEYWORDS,
        MODIFIER_KEYWORDS,
        NO_ANGLE_KEYWORDS,
        OUTER_TEST_ATTR_RE,
        sanitize_rust,
    )

ROOT = Path(__file__).resolve().parent.parent

# Files exempt from generic email scanning (third-party notices and lockfiles).
EMAIL_EXEMPT_FILES = {
    "Cargo.lock",
    "LICENSE",
    "NOTICE",
    "THIRD_PARTY_NOTICES.md",
}
EMAIL_EXEMPT_PREFIXES = (
    "licenses/",
)
PATH_TEST_ALLOWLIST = {
    "tools/test_audit_privacy.py",
}
# Rust files whose `#[cfg(test)]` / `#[test]` spans exercise path redaction on
# synthetic paths; production code and comments outside test spans stay audited.
PATH_CFG_TEST_ALLOWLIST = {
    "crates/elnath_client/src/introspect.rs",
}
HOSTNAME_TEST_ALLOWLIST = {
    "tools/test_audit_privacy.py",
}

GENERIC_PC_PREFIX_RE = (
    r"(?:windows(?:[-_][0-9]+)?|linux|macos|mac|unix|desktop|laptop|notebook|tablet|"
    r"console|mobile|handheld|pocket|mini|micro|gaming|game|graphics|client|server|"
    r"host|guest|local|remote|target|virtual|cloud|modern|legacy|custom|generic|"
    r"standard|budget|personal|single|multi|cross|non|per|ibm|intel|amd|apple|arm|"
    r"aarch64|x86[-_]64|x86|x64|amd64|arm64|i386|i486|i586|i686|"
    r"in|on|to|at|by|of|or|as|no|is|vs|vr|xr|ai|ui|os|io|"
    r"next|prev|cur|current|saved|start|end|base|ret|return|caller|insn|inst|"
    r"branch|jump|fault|trap|frame|last|init|old|new|min|max|mean|avg|"
    r"low|mid|high|pc)"
)

PATTERNS: tuple[tuple[str, re.Pattern[str], set[str]], ...] = (
    (
        "local-windows-user-path",
        re.compile(r"(?i)[A-Z]:[\\/]+Users[\\/]+[A-Za-z0-9._-]+"),
        PATH_TEST_ALLOWLIST,
    ),
    (
        "local-wsl-msys-user-path",
        re.compile(r"(?i)(?<![A-Za-z0-9_:])/(?:mnt/)?[A-Za-z]/Users/[A-Za-z0-9._-]+(?:/|\b)"),
        PATH_TEST_ALLOWLIST,
    ),
    (
        "local-unc-user-path",
        re.compile(
            r"(?i)(?<!\b[A-Za-z]:)(?<![\w\\])\\{2,}(?:\?\\+UNC\\+)?[A-Za-z0-9._-]+\\+(?:[A-Za-z]\$\\+)?Users\\+[A-Za-z0-9._-]+"
        ),
        PATH_TEST_ALLOWLIST,
    ),
    (
        "local-posix-home-path",
        re.compile(r"(?<![A-Za-z0-9_:])/(?:Users|home)/[A-Za-z0-9._-]+(?:/|\b)"),
        PATH_TEST_ALLOWLIST,
    ),
    (
        "windows-default-hostname",
        re.compile(r"(?i)\b(?:DESKTOP|LAPTOP|WIN)-[A-Z0-9]{6,}\b"),
        HOSTNAME_TEST_ALLOWLIST,
    ),
    (
        "personal-pc-hostname",
        re.compile(
            rf"(?i)(?<![-_A-Za-z0-9])(?:"
            rf"(?!(?:{GENERIC_PC_PREFIX_RE}[-_])+pc(?:[-_][0-9][A-Za-z0-9]{{0,7}})?(?![-_A-Za-z0-9]))"
            rf"(?:[A-Za-z][A-Za-z0-9]{{1,30}}|[A-Za-z][A-Za-z0-9]{{0,30}}(?:[-_][A-Za-z0-9]{{1,30}}){{1,4}})"
            rf"[-_]pc(?:[-_][0-9][A-Za-z0-9]{{0,7}})?"
            rf"|pc[-_](?=[A-Za-z0-9]*[0-9])[A-Za-z0-9]{{2,30}}"
            rf")(?![-_A-Za-z0-9])"
        ),
        HOSTNAME_TEST_ALLOWLIST,
    ),
    (
        "local-mesh-transfer",
        re.compile(r"(?i)\btail(?:scale|drop)\b"),
        {"tools/audit_privacy.py", "tools/test_audit_privacy.py"},
    ),
)

PATH_RULE_NAMES = frozenset({
    "local-windows-user-path",
    "local-wsl-msys-user-path",
    "local-unc-user-path",
    "local-posix-home-path",
})

EMAIL_RE = re.compile(
    r"(?<![A-Za-z0-9._%+/\-])([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})\b"
)
ALLOWED_EMAIL_DOMAINS = (
    "users.noreply.github.com",
    "noreply.github.com",
    "example.com",
    "example.org",
    "example.net",
    "example.invalid",
)
# Synthetic test domains permitted only in dedicated test files or Rust
# `#[cfg(test)]` / `#[test]` items.
TEST_ONLY_EMAIL_DOMAINS = (
    "evil.com",
    "db.hunter.example",
    "leak.example",
)

BINARY_PROBE_BYTES = 8192
UTF32LE_BOM = b"\xff\xfe\x00\x00"
UTF32BE_BOM = b"\x00\x00\xfe\xff"
UTF16LE_BOM = b"\xff\xfe"
UTF16BE_BOM = b"\xfe\xff"
UTF8_BOM = b"\xef\xbb\xbf"

BOM_ENCODINGS: tuple[tuple[bytes, str, int], ...] = (
    (UTF32LE_BOM, "utf-32-le", 4),
    (UTF32BE_BOM, "utf-32-be", 4),
    (UTF16LE_BOM, "utf-16-le", 2),
    (UTF16BE_BOM, "utf-16-be", 2),
)

_PAIR_REGEXES = {
    ("{", "}"): re.compile(r"[{}]"),
    ("[", "]"): re.compile(r"[\[\]]"),
    ("(", ")"): re.compile(r"[()]"),
}


def detect_bom_encoding(raw: bytes) -> str | None:
    for bom, encoding, _ in BOM_ENCODINGS:
        if raw.startswith(bom):
            return encoding
    return None


def is_utf16le_bom(raw: bytes) -> bool:
    return detect_bom_encoding(raw) == "utf-16-le"


def is_binary_bytes(raw: bytes) -> bool:
    head = raw[:BINARY_PROBE_BYTES]
    enc = detect_bom_encoding(head)
    if enc is not None:
        bom_len = 4 if enc.startswith("utf-32") else 2
        decoded = head[bom_len:].decode(enc, errors="replace")
        return "\x00" in decoded
    return b"\x00" in head


def _is_symlink_or_reparse(path: Path) -> bool:
    try:
        st = os.lstat(path)
    except OSError:
        return False
    if stat.S_ISLNK(st.st_mode):
        return True
    file_attrs = getattr(st, "st_file_attributes", 0)
    return bool(file_attrs & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0))


def read_text_if_not_binary(path: Path) -> str | None:
    if _is_symlink_or_reparse(path):
        return None
    with path.open("rb") as fh:
        head = fh.read(BINARY_PROBE_BYTES)
        if is_binary_bytes(head):
            return None
        rest = fh.read()
    raw = head + rest
    enc = detect_bom_encoding(raw)
    if enc is not None:
        bom_len = 4 if enc.startswith("utf-32") else 2
        return raw[bom_len:].decode(enc, errors="replace")
    if raw.startswith(UTF8_BOM):
        return raw[len(UTF8_BOM) :].decode("utf-8", errors="replace")
    return raw.decode("utf-8", errors="replace")


def _skip_ws(src: str, pos: int) -> int:
    n = len(src)
    while pos < n and src[pos].isspace():
        pos += 1
    return pos


def _find_matching(src: str, open_pos: int, open_ch: str, close_ch: str) -> int:
    pair_re = _PAIR_REGEXES[(open_ch, close_ch)]
    depth = 0
    for m in pair_re.finditer(src, open_pos):
        if m.group(0) == open_ch:
            depth += 1
        else:
            depth -= 1
            if depth == 0:
                return m.end()
    return len(src)


def _skip_rust_attributes(src: str, pos: int) -> int:
    n = len(src)
    while True:
        pos = _skip_ws(src, pos)
        if pos < n and src[pos] == "#":
            j = _skip_ws(src, pos + 1)
            if j < n and src[j] == "[":
                pos = _find_matching(src, j, "[", "]")
                continue
        return pos


def _rust_item_head_keyword(src: str, pos: int) -> str | None:
    n = len(src)
    i = _skip_ws(src, pos)
    if i >= n:
        return None
    m = IDENT_RE.match(src, i)
    if not m:
        return None
    word = m.group(0)
    if word == "pub":
        i = _skip_ws(src, m.end())
        if i < n and src[i] == "(":
            i = _find_matching(src, i, "(", ")")
            i = _skip_ws(src, i)
        m = IDENT_RE.match(src, i)
        if not m:
            return None
        word = m.group(0)
    while word in MODIFIER_KEYWORDS:
        next_pos = _skip_ws(src, m.end())
        if word == "extern" and next_pos < n and src[next_pos] == '"':
            end_q = src.find('"', next_pos + 1)
            next_pos = _skip_ws(src, n if end_q < 0 else end_q + 1)
        m_next = IDENT_RE.match(src, next_pos)
        if not m_next:
            return word
        if word == "const" and m_next.group(0) not in ("fn", "unsafe", "extern"):
            return "const"
        m = m_next
        word = m.group(0)
    return word


def _is_standalone_eq(src: str, pos: int) -> bool:
    if src[pos] != "=":
        return False
    prev_ch = src[pos - 1] if pos > 0 else ""
    next_ch = src[pos + 1] if pos + 1 < len(src) else ""
    return prev_ch not in ("=", "!", "<", ">") and next_ch not in ("=", ">")


def _scan_rust_item_end(src: str, start: int) -> int:
    n = len(src)
    pos = _skip_rust_attributes(src, start)
    if pos >= n:
        return n
    if src[pos] == "{":
        return _find_matching(src, pos, "{", "}")

    keyword = _rust_item_head_keyword(src, pos)
    is_item_or_stmt = keyword in ITEM_KEYWORDS
    count_angles = is_item_or_stmt and keyword not in NO_ANGLE_KEYWORDS
    seen_top_level_eq = False

    paren = 0
    bracket = 0
    angle = 0
    i = pos
    while i < n:
        ch = src[i]
        if ch == "(":
            paren += 1
        elif ch == ")":
            if paren == 0 and not is_item_or_stmt:
                return i
            if paren > 0:
                paren -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            if bracket == 0 and not is_item_or_stmt:
                return i
            if bracket > 0:
                bracket -= 1
        elif ch == "<" and paren == 0 and bracket == 0 and count_angles:
            angle += 1
        elif ch == ">" and angle > 0 and paren == 0 and bracket == 0:
            if i == 0 or src[i - 1] not in ("-", "="):
                angle -= 1
        elif paren == 0 and bracket == 0 and angle == 0:
            if _is_standalone_eq(src, i):
                seen_top_level_eq = True
                count_angles = False
            elif ch == ";":
                return i + 1
            elif ch == "," and not is_item_or_stmt:
                return i + 1
            elif ch == "}" and not is_item_or_stmt:
                return i
            elif ch == "{":
                end = _find_matching(src, i, "{", "}")
                if keyword == "let" or (
                    seen_top_level_eq and keyword in ("const", "static", "type")
                ):
                    i = end
                    continue
                if keyword == "if":
                    probe = _skip_ws(src, end)
                    m = IDENT_RE.match(src, probe)
                    if m and m.group(0) == "else":
                        i = m.end()
                        continue
                return end
        i += 1
    return n


def rust_cfg_test_spans(src: str) -> list[tuple[int, int]]:
    """Return `[start, end)` character spans covered by `#[cfg(test)]` or `#[test]`."""
    clean = sanitize_rust(src)
    n = len(clean)
    spans: list[tuple[int, int]] = []

    inner_matches = list(INNER_CFG_TEST_RE.finditer(clean))
    if inner_matches:
        brace_stack: list[int] = []
        paren_depth = 0
        bracket_depth = 0
        delim_iter = DELIM_RE.finditer(clean)
        next_delim = next(delim_iter, None)
        for m in inner_matches:
            target = m.start()
            while next_delim is not None and next_delim.start() < target:
                ch = next_delim.group(0)
                if ch == "{":
                    brace_stack.append(next_delim.start())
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
                return [(0, n)]
            if brace_stack and paren_depth == 0 and bracket_depth == 0:
                open_pos = brace_stack[-1]
                close_end = _find_matching(clean, open_pos, "{", "}")
                spans.append((open_pos, close_end))

    pos = 0
    while pos < n:
        m = OUTER_TEST_ATTR_RE.search(clean, pos)
        if not m:
            break
        item_end = _scan_rust_item_end(clean, m.end())
        spans.append((m.start(), item_end))
        pos = max(m.end(), item_end)
    return spans


def _offset_in_spans(offset: int, spans: list[tuple[int, int]]) -> bool:
    return any(start <= offset < end for start, end in spans)


def _normalize_rel_path(rel_path: str) -> str:
    return rel_path.replace("\\", "/") if os.name == "nt" else rel_path


def is_test_file_path(rel_path: str) -> bool:
    """Return True if `rel_path` is a dedicated Python or Rust test source file."""
    pure = PurePosixPath(_normalize_rel_path(rel_path))
    parts = pure.parts
    if not parts:
        return False
    name = parts[-1]
    suffix = pure.suffix.lower()
    stem = pure.stem.lower()
    if suffix == ".py":
        return (
            name.lower().startswith("test_")
            or stem.endswith("_test")
            or stem.endswith("_tests")
            or "tests" in (p.lower() for p in parts[:-1])
        )
    if suffix == ".rs":
        return (
            name.lower() == "tests.rs"
            or stem.endswith("_test")
            or stem.endswith("_tests")
            or "tests" in (p.lower() for p in parts[:-1])
        )
    return False


def _domain_matches(domain: str, allowed_domains: tuple[str, ...]) -> bool:
    return any(
        domain == allowed or domain.endswith("." + allowed)
        for allowed in allowed_domains
    )


def _strip_line_ending(raw_line: str) -> str:
    if raw_line.endswith("\r\n"):
        return raw_line[:-2]
    if raw_line and raw_line[-1] in "\r\n\v\f\x1c\x1d\x1e\x85\u2028\u2029":
        return raw_line[:-1]
    return raw_line


def scan_text(rel_path: str, text: str) -> list[str]:
    findings: list[str] = []
    norm_path = _normalize_rel_path(rel_path)
    is_rust = norm_path.endswith(".rs")
    is_dedicated_test_file = is_test_file_path(norm_path)
    skip_email = norm_path in EMAIL_EXEMPT_FILES or norm_path.startswith(
        EMAIL_EXEMPT_PREFIXES
    )
    rust_test_spans: list[tuple[int, int]] | None = None

    def in_rust_cfg_test(match_offset: int) -> bool:
        nonlocal rust_test_spans
        if not is_rust:
            return False
        if rust_test_spans is None:
            rust_test_spans = rust_cfg_test_spans(text)
        return _offset_in_spans(match_offset, rust_test_spans)

    offset = 0
    for line_no, raw_line in enumerate(text.splitlines(keepends=True), start=1):
        line = _strip_line_ending(raw_line)
        for rule_name, pattern, allowlist in PATTERNS:
            if norm_path in allowlist:
                continue
            for match in pattern.finditer(line):
                if (
                    rule_name in PATH_RULE_NAMES
                    and norm_path in PATH_CFG_TEST_ALLOWLIST
                    and in_rust_cfg_test(offset + match.start())
                ):
                    continue
                findings.append(
                    f"{rel_path}:{line_no}: [{rule_name}] {match.group(0)}"
                )
        if not skip_email and norm_path != "tools/test_audit_privacy.py":
            for match in EMAIL_RE.finditer(line):
                addr = match.group(1)
                domain = addr.rsplit("@", 1)[1].lower()
                if _domain_matches(domain, ALLOWED_EMAIL_DOMAINS):
                    continue
                if _domain_matches(domain, TEST_ONLY_EMAIL_DOMAINS) and (
                    is_dedicated_test_file
                    or in_rust_cfg_test(offset + match.start())
                ):
                    continue
                findings.append(f"{rel_path}:{line_no}: [non-noreply-email] {addr}")
        offset += len(raw_line)
    return findings


def tracked_files(root: Path) -> list[str]:
    git_bin = resolve_non_cwd_binary("git")
    if git_bin is None:
        raise RuntimeError("git executable not found on PATH")
    proc = subprocess.run(
        [str(git_bin), "-C", str(root), "ls-files", "-z"],
        check=True,
        capture_output=True,
    )
    return [p for p in proc.stdout.decode("utf-8", "surrogateescape").split("\0") if p]


def _resolve_within_root(root_resolved: Path, path: Path) -> bool:
    """Return True iff `path` resolves cleanly within `root_resolved` without a symlink loop."""
    try:
        resolved = path.resolve(strict=True)
    except FileNotFoundError:
        try:
            resolved = path.resolve(strict=False)
        except (OSError, RuntimeError):
            return False
    except (OSError, RuntimeError):
        return False
    else:
        if _is_symlink_or_reparse(resolved):
            return False
    return resolved.is_relative_to(root_resolved)


def _link_escapes_root(root_resolved: Path, link_path: Path, link_target: str) -> bool:
    if (
        link_target.startswith(("/", "\\"))
        or os.path.isabs(link_target)
        or bool(PureWindowsPath(link_target).drive)
    ):
        return True
    lexical = Path(os.path.abspath(link_path.parent / link_target))
    if not lexical.is_relative_to(root_resolved):
        return True
    return not _resolve_within_root(root_resolved, link_path)


def _split_tracked_path(
    rel_path: str, *, is_windows: bool | None = None
) -> tuple[str, ...] | None:
    if is_windows is None:
        is_windows = os.name == "nt"
    if is_windows:
        pure_win = PureWindowsPath(rel_path)
        if (
            pure_win.is_absolute()
            or bool(pure_win.anchor)
            or ".." in pure_win.parts
        ):
            return None
        return pure_win.parts
    pure_posix = PurePosixPath(rel_path)
    if pure_posix.is_absolute() or ".." in pure_posix.parts:
        return None
    return pure_posix.parts


def audit_repo(root: Path) -> list[str]:
    root_resolved = root.resolve()
    findings: list[str] = []
    for rel_path in tracked_files(root_resolved):
        parts = _split_tracked_path(rel_path)
        if parts is None:
            findings.append(f"{rel_path}:1: [symlink-escape] {rel_path}")
            continue
        if not parts:
            continue

        current = root_resolved
        hit_link = False
        for part in parts:
            current = current / part
            if _is_symlink_or_reparse(current):
                hit_link = True
                try:
                    link_target = os.readlink(current)
                except OSError:
                    if not _resolve_within_root(root_resolved, current):
                        findings.append(f"{rel_path}:1: [symlink-escape] {rel_path}")
                else:
                    findings.extend(scan_text(rel_path, link_target))
                    if _link_escapes_root(root_resolved, current, link_target):
                        findings.append(
                            f"{rel_path}:1: [symlink-escape] {link_target}"
                        )
                break
        if hit_link:
            continue

        full_path = current
        if not full_path.is_file():
            continue
        if not _resolve_within_root(root_resolved, full_path):
            findings.append(f"{rel_path}:1: [symlink-escape] {rel_path}")
            continue

        text = read_text_if_not_binary(full_path)
        if text is None:
            continue
        findings.extend(scan_text(rel_path, text))
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Audit tracked files for personal paths, hostnames, and emails.",
        allow_abbrev=False,
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Repository root to audit (defaults to repo containing this script).",
    )
    args = parser.parse_args(argv)
    findings = audit_repo(args.root.resolve())
    if findings:
        for item in findings:
            print(item, file=sys.stderr)
        print(
            f"privacy audit FAILED: {len(findings)} finding(s) in tracked files.",
            file=sys.stderr,
        )
        return 1
    print("privacy audit OK: 0 findings across tracked files.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
