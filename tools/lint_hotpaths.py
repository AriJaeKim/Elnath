#!/usr/bin/env python3
"""Static linter for Elnath Rust hot paths, determinism hazards, and unbounded reads.

Pure Python standard library. Scans `crates/*/src/**/*.rs`, automatically
skipping comments, string/char literals, inline `#[cfg(test)]` / `#[test]`
blocks, and out-of-line modules declared under `#[cfg(test)]`.

Usage:
    python -I -B tools/lint_hotpaths.py
    python -I -B tools/lint_hotpaths.py --json
    python -I -B tools/lint_hotpaths.py --strict
    python -I -B tools/lint_hotpaths.py --baseline tools/hotpaths_baseline.json
"""

from __future__ import annotations

import argparse
import bisect
from dataclasses import asdict, dataclass
import json
import os
from pathlib import Path, PurePosixPath
import re
import sys
from typing import Iterable

ROOT = Path(__file__).resolve().parent.parent
SCHEMA_VERSION = 1

RUNTIME_PANIC_CRATES = frozenset({
    "elnath_net",
    "elnath_sim",
    "elnath_worldgen",
    "elnath_client",
})
DETERMINISM_CRATES = frozenset({
    "elnath_core",
    "elnath_sim",
    "elnath_worldgen",
})
RUNTIME_IO_CRATES = frozenset({
    "elnath_core",
    "elnath_net",
    "elnath_sim",
    "elnath_worldgen",
    "elnath_client",
})

# Lexical regexes (precompiled for single-pass speed).
SANITIZE_LEAD_RE = re.compile(
    r"//|/\*|(?<![A-Za-z0-9_])(?:br|cr|r)(#*)\"|\"|'"
)
INNER_CFG_TEST_RE = re.compile(
    r"#!\s*\[\s*cfg\s*\(\s*(?:test|all\s*\([^()]*\btest\b[^()]*\))\s*\)\s*\]"
)
OUTER_TEST_ATTR_RE = re.compile(
    r"#\s*\[\s*(?:cfg\s*\(\s*(?:test|all\s*\([^()]*\btest\b[^()]*\))\s*\)|test)\s*\]"
)
PATH_ATTR_RE = re.compile(r'#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]')
OUTLINE_MOD_RE = re.compile(
    r"\b(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;"
)
INLINE_MOD_HEADER_RE = re.compile(
    r"\b(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*\{"
)
IDENT_RE = re.compile(r"[A-Za-z_]\w*")
ITEM_KEYWORDS = frozenset({
    "mod", "fn", "struct", "enum", "union", "trait", "impl", "type",
    "const", "static", "use", "extern", "let", "if", "match", "for",
    "while", "loop", "macro_rules",
})
NO_ANGLE_KEYWORDS = frozenset({"if", "while", "match", "for"})
MODIFIER_KEYWORDS = frozenset({"default", "unsafe", "async", "const", "extern"})
DELIM_RE = re.compile(r"[{}()\[\]]")

# Rule regexes (run over sanitized, test-stripped code).
UNWRAP_RE = re.compile(r"\.\s*unwrap\s*\(\s*\)")
UNWRAP_UNCHECKED_RE = re.compile(r"\.\s*unwrap_unchecked\s*\(\s*\)")
UNWRAP_ERR_RE = re.compile(r"\.\s*unwrap_err\s*\(\s*\)")
EXPECT_RE = re.compile(r"\.\s*expect\s*\(")
PANIC_MACRO_RE = re.compile(
    r"(?<![.\w])(?<!::)(?:(?:::)?(?:std|core)::)?\b(panic|todo|unimplemented|unreachable)\s*!\s*[\(\[\{]"
)
HASHMAP_RE = re.compile(
    r"\b(?:(?:std::collections|collections|std|hashbrown|ahash|bevy::utils|bevy::platform::collections|bevy_utils|bevy_platform::collections)::)?HashMap\b"
    r"|\b(?:ahash::)?AHashMap\b"
    r"|\b(?:(?:fxhash|rustc_hash)::)?FxHashMap\b"
)
SYSTEM_TIME_NOW_RE = re.compile(r"\b(?:std::time::|time::)?SystemTime::now\s*\(")
INSTANT_NOW_RE = re.compile(r"\b(?:std::time::|time::)?Instant::now\s*\(")
FS_READ_RE = re.compile(r"\b(?:std::)?fs::read(?:_to_string)?\s*\(")
FS_USE_IMPORT_RE = re.compile(
    r"\buse\s+(?:std::)?fs::(?:\{([^}]+)\}|(read(?:_to_string)?)\b(?:\s+as\s+([A-Za-z_]\w*))?)"
)
METHOD_READ_ALL_RE = re.compile(r"\.\s*(read_to_string|read_to_end)\s*\(")
TAKE_TAIL_RE = re.compile(r"\.\s*take\s*$")
BY_REF_TAIL_RE = re.compile(r"\.\s*by_ref\s*$")
BUFREADER_NEW_TAIL_RE = re.compile(r"\b(?:(?:std::)?io::)?BufReader::new\s*$")
UNBOUNDED_TAKE_ARG_RE = re.compile(
    r"\b(?:u64|usize|u128)\s*::\s*(?:MAX|max_value\s*\(\s*\))\b"
)
INT_LITERAL_RE = re.compile(
    r"^(?P<digits>0[xX][0-9a-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|[0-9][0-9_]*)"
    r"(?:_*(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize))?$"
)
INT_CAST_TAIL_RE = re.compile(
    r"\s+as\s+(?:u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize)$"
)
U64_MAX = (1 << 64) - 1
LET_BINDING_START_RE = re.compile(r"\blet\s+(?:mut\s+)?([A-Za-z_]\w*)\b")
FLOAT_TYPE_RE = re.compile(r"\bf(?:32|64)\b")
STATE_TYPE_DECL_RE = re.compile(
    r"\b(?:pub(?:\s*\([^)]*\))?\s+)?(struct|enum)\s+([A-Za-z_]\w*)\b"
)
_HASHSET_TYPE_PAT = (
    r"(?:(?:(?:std::collections|collections|std|hashbrown|ahash|bevy::utils|"
    r"bevy::platform::collections|bevy_utils|bevy_platform::collections|fxhash|rustc_hash)::)?HashSet"
    r"|(?:ahash::)?AHashSet"
    r"|(?:(?:fxhash|rustc_hash)::)?FxHashSet)"
)
HASHSET_LOCAL_DECL_PATTERNS = (
    re.compile(rf"\blet\s+(?:mut\s+)?([A-Za-z_]\w*)\s*:\s*[^=;]*\b{_HASHSET_TYPE_PAT}\b"),
    re.compile(
        rf"\blet\s+(?:mut\s+)?([A-Za-z_]\w*)\s*=\s*{_HASHSET_TYPE_PAT}\b"
    ),
    re.compile(
        rf"\blet\s+(?:mut\s+)?([A-Za-z_]\w*)\s*=\s*[^;]*\.collect::<[^;]*\b{_HASHSET_TYPE_PAT}\b"
    ),
    re.compile(
        rf"(?:[(,]\s*(?:mut\s+)?)([A-Za-z_]\w*)\s*:\s*(?:&\s*(?:mut\s+)?)?{_HASHSET_TYPE_PAT}\b"
    ),
)
HASHSET_FIELD_DECL_RE = re.compile(
    rf"\b(?:pub(?:\s*\([^)]*\))?\s+)?([A-Za-z_]\w*)\s*:\s*{_HASHSET_TYPE_PAT}\b"
)
HASHSET_INLINE_ITER_RE = re.compile(
    rf"\b{_HASHSET_TYPE_PAT}(?:::<[^>]+>)?::\w+\s*\([^)]*\)"
    r"\s*\.\s*(?:iter|into_iter|drain)\s*\("
)
HASHSET_INLINE_FOR_RE = re.compile(
    rf"\bfor\b[^\{{\n;]+\bin\s+(?:&\s*(?:mut\s+)?)?{_HASHSET_TYPE_PAT}\b"
)
HASHSET_ITER_METHODS = (
    "iter", "into_iter", "drain", "difference", "intersection",
    "union", "symmetric_difference",
)


@dataclass(frozen=True)
class Finding:
    file: str
    crate: str | None
    line: int
    column: int
    rule: str
    severity: str
    message: str
    snippet: str


def _write_line(stream, text: str) -> None:
    encoding = getattr(stream, "encoding", None) or "utf-8"
    safe = text.encode(encoding, errors="backslashreplace").decode(encoding)
    stream.write(safe + "\n")


def _line_starts(src: str) -> list[int]:
    starts = [0]
    pos = src.find("\n")
    while pos >= 0:
        starts.append(pos + 1)
        pos = src.find("\n", pos + 1)
    return starts


def _offset_to_line_col(starts: list[int], offset: int) -> tuple[int, int]:
    idx = bisect.bisect_right(starts, offset) - 1
    return idx + 1, (offset - starts[idx]) + 1


def _blank_segment(segment: str) -> str:
    if "\n" not in segment:
        return " " * len(segment)
    return "\n".join(" " * len(part) for part in segment.split("\n"))


def sanitize_rust(src: str) -> str:
    """Blank comments, string contents, and char literals while preserving offsets."""
    n = len(src)
    parts: list[str] = []
    pos = 0
    while pos < n:
        m = SANITIZE_LEAD_RE.search(src, pos)
        if not m:
            parts.append(src[pos:])
            break
        start = m.start()
        tok = m.group(0)
        if tok == "//":
            parts.append(src[pos:start])
            j = src.find("\n", m.end())
            j = n if j < 0 else j
            parts.append(" " * (j - start))
            pos = j
        elif tok == "/*":
            parts.append(src[pos:start])
            depth = 1
            j = m.end()
            while j < n and depth > 0:
                if src[j] == "/" and j + 1 < n and src[j + 1] == "*":
                    depth += 1
                    j += 2
                elif src[j] == "*" and j + 1 < n and src[j + 1] == "/":
                    depth -= 1
                    j += 2
                else:
                    j += 1
            parts.append(_blank_segment(src[start:j]))
            pos = j
        elif tok == '"':
            parts.append(src[pos : m.end()])
            j = m.end()
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            parts.append(_blank_segment(src[m.end() : j]))
            if j < n:
                parts.append('"')
                pos = j + 1
            else:
                pos = n
        elif tok == "'":
            j = _scan_char_literal(src, start)
            if j is None:
                parts.append(src[pos : m.end()])
                pos = m.end()
            else:
                parts.append(src[pos : start + 1])
                parts.append(_blank_segment(src[start + 1 : j - 1]))
                parts.append("'")
                pos = j
        else:
            # Raw string: r"...", r#"..."#, br#"..."#, cr#"..."#
            parts.append(src[pos : m.end()])
            close = '"' + (m.group(1) or "")
            j = src.find(close, m.end())
            if j < 0:
                parts.append(_blank_segment(src[m.end() : n]))
                pos = n
            else:
                parts.append(_blank_segment(src[m.end() : j]))
                parts.append(close)
                pos = j + len(close)
    return "".join(parts)


def _scan_char_literal(src: str, quote_pos: int) -> int | None:
    """If quote_pos starts a char literal, return offset just past closing quote."""
    n = len(src)
    if quote_pos + 2 >= n:
        return None
    nxt = src[quote_pos + 1]
    if nxt == "\n" or nxt == "'":
        return None
    if nxt == "\\":
        # Escaped char literal: '\n', '\'', '\\', '\x7f', '\u{1F600}'
        j = quote_pos + 2
        if j >= n:
            return None
        j += 1  # consume escaped char
        limit = min(n, quote_pos + 16)
        while j < limit and src[j] != "\n":
            if src[j] == "'":
                return j + 1
            j += 1
        return None
    if src[quote_pos + 2] == "'":
        return quote_pos + 3
    return None


def _skip_ws(src: str, pos: int) -> int:
    n = len(src)
    while pos < n and src[pos].isspace():
        pos += 1
    return pos


PAIR_REGEXES = {
    ("{", "}"): re.compile(r"[{}]"),
    ("[", "]"): re.compile(r"[\[\]]"),
    ("(", ")"): re.compile(r"[()]"),
}


def _find_matching(src: str, open_pos: int, open_ch: str, close_ch: str) -> int:
    """Return index just past matching close_ch, or len(src) if unmatched."""
    n = len(src)
    pair_re = PAIR_REGEXES.get((open_ch, close_ch))
    if pair_re is not None:
        depth = 0
        for m in pair_re.finditer(src, open_pos):
            if m.group(0) == open_ch:
                depth += 1
            else:
                depth -= 1
                if depth == 0:
                    return m.end()
        return n
    depth = 0
    i = open_pos
    while i < n:
        ch = src[i]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return n


def _skip_attributes(src: str, pos: int) -> int:
    n = len(src)
    while True:
        pos = _skip_ws(src, pos)
        if pos < n and src[pos] == "#":
            j = _skip_ws(src, pos + 1)
            if j < n and src[j] == "[":
                pos = _find_matching(src, j, "[", "]")
                continue
        return pos


def _item_head_keyword(src: str, pos: int) -> str | None:
    """Return leading Rust item/statement keyword after visibility & modifiers."""
    n = len(src)
    i = _skip_ws(src, pos)
    if i >= n:
        return None
    m = IDENT_RE.match(src, i)
    if not m:
        return None
    word = m.group(0)
    # Skip `pub` or `pub(...)`
    if word == "pub":
        i = _skip_ws(src, m.end())
        if i < n and src[i] == "(":
            i = _find_matching(src, i, "(", ")")
            i = _skip_ws(src, i)
        m = IDENT_RE.match(src, i)
        if not m:
            return None
        word = m.group(0)
    # Skip leading modifiers like `async`, `unsafe`, `const` (before `fn`), `extern`
    while word in MODIFIER_KEYWORDS:
        next_pos = _skip_ws(src, m.end())
        if word == "extern" and next_pos < n and src[next_pos] == '"':
            end_q = src.find('"', next_pos + 1)
            next_pos = _skip_ws(src, n if end_q < 0 else end_q + 1)
        m_next = IDENT_RE.match(src, next_pos)
        if not m_next:
            return word
        # `const NAME: Type = ...;` keeps `const` as keyword; `const fn` advances to `fn`
        if word == "const" and m_next.group(0) not in ("fn", "unsafe", "extern"):
            return "const"
        m = m_next
        word = m.group(0)
    return word


def _is_standalone_eq(src: str, pos: int) -> bool:
    """Return True if `src[pos]` is an assignment `=` (not `==`, `!=`, `<=`, `>=`, `=>`)."""
    if src[pos] != "=":
        return False
    prev_ch = src[pos - 1] if pos > 0 else ""
    next_ch = src[pos + 1] if pos + 1 < len(src) else ""
    return prev_ch not in ("=", "!", "<", ">") and next_ch not in ("=", ">")


def _scan_attributed_item_end(src: str, start: int) -> int:
    """Given sanitized source at the start of an item after `#[cfg(test)]`, find its end."""
    n = len(src)
    pos = _skip_attributes(src, start)
    if pos >= n:
        return n
    if src[pos] == "{":
        return _find_matching(src, pos, "{", "}")

    keyword = _item_head_keyword(src, pos)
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
            # Skip `->` and `=>` arrows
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
                    # `let x = if ... { ... } else { ... };` or `const X: S = S { ... };`
                    # continues until the terminating `;`.
                    i = end
                    continue
                if keyword == "if":
                    # Consume chained `else if { ... } else { ... }`
                    probe = _skip_ws(src, end)
                    m = IDENT_RE.match(src, probe)
                    if m and m.group(0) == "else":
                        i = m.end()
                        continue
                return end
        i += 1
    return n


def _resolve_mod_files(
    decl_file: Path,
    mod_name: str,
    mod_stack: list[str],
    path_attr: str | None,
) -> list[Path]:
    """Resolve candidate .rs files for an out-of-line `mod <name>;` declaration."""
    parent = decl_file.parent
    stem = decl_file.stem
    base_dir = parent if stem in ("lib", "main", "mod") else parent / stem
    if path_attr is not None:
        nested_base = base_dir / Path(*mod_stack) if mod_stack else base_dir
        candidates = [parent / path_attr]
        if nested_base != parent:
            candidates.append(nested_base / path_attr)
        if mod_stack and base_dir != parent:
            candidates.append(parent / Path(*mod_stack) / path_attr)
    else:
        search_dir = base_dir / Path(*mod_stack) if mod_stack else base_dir
        candidates = [
            search_dir / f"{mod_name}.rs",
            search_dir / mod_name / "mod.rs",
        ]

    resolved: list[Path] = []
    seen: set[Path] = set()
    for candidate in candidates:
        try:
            canon = candidate.resolve()
        except OSError:
            continue
        if canon.is_file() and canon not in seen:
            seen.add(canon)
            resolved.append(canon)
    return resolved


def _extract_test_mod_files(
    raw_src: str,
    sanitized_src: str,
    span_start: int,
    span_end: int,
    decl_file: Path,
    mod_stack: list[str],
) -> set[Path]:
    """Find out-of-line `mod foo;` files referenced inside a `#[cfg(test)]` span."""
    found: set[Path] = set()
    pos = span_start
    n = min(span_end, len(sanitized_src))
    pending_path: str | None = None

    while pos < n:
        pos = _skip_ws(sanitized_src, pos)
        if pos >= n:
            break
        # Track `#[path = "..."]` attributes on raw source.
        if sanitized_src[pos] == "#":
            j = _skip_ws(sanitized_src, pos + 1)
            if j < n and sanitized_src[j] == "[":
                end_attr = _find_matching(sanitized_src, j, "[", "]")
                raw_attr = raw_src[pos:end_attr]
                pm = PATH_ATTR_RE.match(raw_attr)
                if pm:
                    pending_path = pm.group(1)
                pos = end_attr
                continue
        m_out = OUTLINE_MOD_RE.match(sanitized_src, pos)
        if m_out and m_out.end() <= n:
            mod_name = m_out.group(1)
            found.update(_resolve_mod_files(decl_file, mod_name, mod_stack, pending_path))
            pending_path = None
            pos = m_out.end()
            continue
        m_in = INLINE_MOD_HEADER_RE.match(sanitized_src, pos)
        if m_in and m_in.end() <= n:
            mod_name = m_in.group(1)
            brace_open = m_in.end() - 1
            brace_end = _find_matching(sanitized_src, brace_open, "{", "}")
            found.update(
                _extract_test_mod_files(
                    raw_src,
                    sanitized_src,
                    brace_open + 1,
                    min(brace_end - 1, n),
                    decl_file,
                    [*mod_stack, mod_name],
                )
            )
            pending_path = None
            pos = brace_end
            continue
        if sanitized_src[pos] == "{":
            pos = _find_matching(sanitized_src, pos, "{", "}")
            pending_path = None
            continue
        # Advance past current token.
        m_id = IDENT_RE.match(sanitized_src, pos)
        if m_id:
            if m_id.group(0) not in ("pub", "crate", "super", "in"):
                pending_path = None
            pos = m_id.end()
        else:
            if sanitized_src[pos] not in ("(", ")", ":", " "):
                pending_path = None
            pos += 1
    return found


def _blank_span(buf: list[str], start: int, end: int) -> None:
    for k in range(start, min(end, len(buf))):
        if buf[k] != "\n":
            buf[k] = " "


def strip_cfg_test(
    raw_src: str,
    sanitized_src: str,
    file_path: Path | None = None,
) -> tuple[str, bool, set[Path]]:
    """Blank all `#[cfg(test)]` / `#[test]` items while preserving line numbers.

    Returns `(stripped_source, whole_file_is_test, discovered_outline_test_files)`.
    """
    out = list(sanitized_src)
    discovered_files: set[Path] = set()
    n = len(sanitized_src)

    inner_matches = list(INNER_CFG_TEST_RE.finditer(sanitized_src))
    if inner_matches:
        inline_mod_braces = {
            m.end() - 1: m.group(1)
            for m in INLINE_MOD_HEADER_RE.finditer(sanitized_src)
        }
        brace_stack: list[tuple[int, str | None]] = []
        paren_depth = 0
        bracket_depth = 0
        delim_iter = DELIM_RE.finditer(sanitized_src)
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
                blanked = "".join("\n" if c == "\n" else " " for c in sanitized_src)
                if file_path is not None:
                    discovered_files.update(
                        _extract_test_mod_files(
                            raw_src, sanitized_src, 0, n, file_path, []
                        )
                    )
                return blanked, True, discovered_files

            if brace_stack and paren_depth == 0 and bracket_depth == 0:
                open_pos, _ = brace_stack[-1]
                close_end = _find_matching(sanitized_src, open_pos, "{", "}")
                inner_end = (
                    close_end - 1
                    if close_end > open_pos + 1 and sanitized_src[close_end - 1] == "}"
                    else close_end
                )
                if file_path is not None:
                    mod_stack = [name for _, name in brace_stack if name is not None]
                    discovered_files.update(
                        _extract_test_mod_files(
                            raw_src,
                            sanitized_src,
                            open_pos + 1,
                            inner_end,
                            file_path,
                            mod_stack,
                        )
                    )
                _blank_span(out, open_pos + 1, inner_end)

    work_src = "".join(out)
    pos = 0
    while pos < n:
        m = OUTER_TEST_ATTR_RE.search(work_src, pos)
        if not m:
            break
        item_end = _scan_attributed_item_end(work_src, m.end())
        if file_path is not None:
            discovered_files.update(
                _extract_test_mod_files(
                    raw_src, work_src, m.end(), item_end, file_path, []
                )
            )
        _blank_span(out, m.start(), item_end)
        pos = item_end
    return "".join(out), False, discovered_files


def _detect_crate(path: Path, root: Path) -> str | None:
    try:
        rel = path.resolve().relative_to(root.resolve())
        parts = rel.parts
    except ValueError:
        parts = path.parts
    for idx, part in enumerate(parts):
        if part == "crates" and idx + 2 < len(parts) and parts[idx + 2] == "src":
            return parts[idx + 1]
    return None


def _rel_posix(path: Path, root: Path) -> str:
    try:
        return PurePosixPath(*path.resolve().relative_to(root.resolve()).parts).as_posix()
    except ValueError:
        return PurePosixPath(*path.resolve().parts).as_posix()


def _statement_prefix(src: str, pos: int) -> str:
    """Return the current statement slice immediately preceding `pos`."""
    i = pos - 1
    paren = 0
    bracket = 0
    while i >= 0:
        ch = src[i]
        if ch == ")":
            paren += 1
        elif ch == "(":
            if paren > 0:
                paren -= 1
            else:
                break
        elif ch == "]":
            bracket += 1
        elif ch == "[":
            if bracket > 0:
                bracket -= 1
            else:
                break
        elif paren == 0 and bracket == 0 and ch in (";", "{", "}"):
            break
        i -= 1
    return src[i + 1 : pos]


def _check_float_in_sim_state(
    code: str,
    raw_lines: list[str],
    starts: list[int],
    rel_path: str,
    crate: str | None,
) -> list[Finding]:
    findings: list[Finding] = []
    n = len(code)
    for m in STATE_TYPE_DECL_RE.finditer(code):
        kind, type_name = m.group(1), m.group(2)
        i = m.end()
        # Skip optional generics `<...>` and `where ...` until `{`, `(`, or `;`.
        angle = 0
        body_start = -1
        body_end = -1
        while i < n:
            ch = code[i]
            if ch == "<":
                angle += 1
            elif ch == ">" and angle > 0:
                if i == 0 or code[i - 1] not in ("-", "="):
                    angle -= 1
            elif angle == 0:
                if ch == ";":
                    break
                if ch == "{":
                    body_start = i + 1
                    body_end = _find_matching(code, i, "{", "}") - 1
                    break
                if ch == "(" and kind == "struct":
                    body_start = i + 1
                    body_end = _find_matching(code, i, "(", ")") - 1
                    break
            i += 1
        if body_start < 0 or body_end <= body_start:
            continue
        body = code[body_start:body_end]
        for fm in FLOAT_TYPE_RE.finditer(body):
            abs_off = body_start + fm.start()
            line, col = _offset_to_line_col(starts, abs_off)
            ftype = fm.group(0)
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="determinism.float_in_sim_state",
                    severity="warning",
                    message=(
                        f"Floating-point `{ftype}` in {kind} `{type_name}`; "
                        "prefer fixed-point integers in deterministic sim state"
                    ),
                    snippet=raw_lines[line - 1].strip(),
                )
            )
    return findings


def _check_hashset_iteration(
    code: str,
    raw_lines: list[str],
    starts: list[int],
    rel_path: str,
    crate: str | None,
) -> list[Finding]:
    findings: list[Finding] = []
    seen_offsets: set[int] = set()

    def record(offset: int, detail: str) -> None:
        if offset in seen_offsets:
            return
        seen_offsets.add(offset)
        line, col = _offset_to_line_col(starts, offset)
        findings.append(
            Finding(
                file=rel_path,
                crate=crate,
                line=line,
                column=col,
                rule="determinism.hashset_iter",
                severity="error",
                message=f"Non-deterministic HashSet iteration ({detail}); use BTreeSet or sort keys",
                snippet=raw_lines[line - 1].strip(),
            )
        )

    for m in HASHSET_INLINE_ITER_RE.finditer(code):
        record(m.start(), "inline HashSet iterator")
    for m in HASHSET_INLINE_FOR_RE.finditer(code):
        record(m.start(), "for-loop over HashSet")

    local_idents: set[str] = set()
    for pat in HASHSET_LOCAL_DECL_PATTERNS:
        for m in pat.finditer(code):
            ident = m.group(1)
            if ident not in ("mut", "ref", "self", "Self"):
                local_idents.add(ident)

    field_idents: set[str] = set()
    for m in STATE_TYPE_DECL_RE.finditer(code):
        if m.group(1) != "struct":
            continue
        brace = code.find("{", m.end())
        semi = code.find(";", m.end())
        if brace < 0 or (0 <= semi < brace):
            continue
        body_end = _find_matching(code, brace, "{", "}") - 1
        for fm in HASHSET_FIELD_DECL_RE.finditer(code, brace + 1, body_end):
            field_idents.add(fm.group(1))

    methods_alt = "|".join(HASHSET_ITER_METHODS)
    if local_idents:
        locals_alt = "|".join(re.escape(name) for name in sorted(local_idents))
        local_method_re = re.compile(
            rf"(?<![.\w])(?:{locals_alt})\s*\.\s*(?:{methods_alt})\s*\("
        )
        local_for_re = re.compile(
            rf"\bfor\b[^\{{\n;]+\bin\s+(?:&\s*(?:mut\s+)?)?(?<![.\w])(?:{locals_alt})\b(?!\s*\.)"
        )
        for m in local_method_re.finditer(code):
            record(m.start(), "HashSet iterator method")
        for m in local_for_re.finditer(code):
            record(m.start(), "for-loop over HashSet binding")

    if field_idents:
        fields_alt = "|".join(re.escape(name) for name in sorted(field_idents))
        field_method_re = re.compile(
            rf"\bself\.(?:{fields_alt})\s*\.\s*(?:{methods_alt})\s*\("
        )
        field_for_re = re.compile(
            rf"\bfor\b[^\{{\n;]+\bin\s+(?:&\s*(?:mut\s+)?)?self\.(?:{fields_alt})\b(?!\s*\.)"
        )
        for m in field_method_re.finditer(code):
            record(m.start(), "HashSet field iterator method")
        for m in field_for_re.finditer(code):
            record(m.start(), "for-loop over HashSet field")
    return findings


def _find_matching_open_paren(src: str, close_pos: int) -> int | None:
    """Return index of `(` matching `src[close_pos] == ')'`, or None."""
    depth = 0
    for idx in range(close_pos, -1, -1):
        ch = src[idx]
        if ch == ")":
            depth += 1
        elif ch == "(":
            depth -= 1
            if depth == 0:
                return idx
    return None


def _is_unbounded_take_arg(arg_text: str) -> bool:
    """Return True if a `.take(<arg>)` limit is empty or effectively unbounded."""
    arg = arg_text.strip()
    if arg.endswith(","):
        arg = arg[:-1].strip()
    if not arg:
        return True
    while True:
        if arg.startswith("(") and arg.endswith(")"):
            open_idx = _find_matching_open_paren(arg, len(arg) - 1)
            if open_idx == 0:
                arg = arg[1:-1].strip()
                continue
        cast_m = INT_CAST_TAIL_RE.search(arg)
        if cast_m:
            arg = arg[: cast_m.start()].strip()
            continue
        break
    if not arg:
        return True
    if UNBOUNDED_TAKE_ARG_RE.search(arg):
        return True
    lit_m = INT_LITERAL_RE.match(arg)
    if lit_m:
        digits = lit_m.group("digits").replace("_", "")
        try:
            if digits.startswith(("0x", "0X")):
                val = int(digits[2:], 16)
            elif digits.startswith(("0o", "0O")):
                val = int(digits[2:], 8)
            elif digits.startswith(("0b", "0B")):
                val = int(digits[2:], 2)
            else:
                val = int(digits, 10)
            if val >= U64_MAX:
                return True
        except ValueError:
            pass
    return False


def _has_bounded_take_call(src: str, start: int = 0, end: int | None = None) -> bool:
    """Return True if the tail receiver expression of `src[start:end]` is a bounded `.take(...)`."""
    expr = (src[start:] if end is None else src[start:end]).strip()
    while expr.endswith(")"):
        open_idx = _find_matching_open_paren(expr, len(expr) - 1)
        if open_idx is None:
            return False
        before = expr[:open_idx].rstrip()
        inner = expr[open_idx + 1 : -1].strip()
        if TAKE_TAIL_RE.search(before):
            return not _is_unbounded_take_arg(inner)
        by_ref_m = BY_REF_TAIL_RE.search(before)
        if by_ref_m and not inner:
            expr = before[: by_ref_m.start()].rstrip()
            continue
        if BUFREADER_NEW_TAIL_RE.search(before):
            expr = inner
            continue
        # Grouping parentheses around a receiver expression, e.g. `(file.take(N))`
        if not before or before[-1] in ("=", "(", "[", "{", ",", "|", "&", ";", ":"):
            expr = inner
            continue
        return False
    return False


def _scan_let_binding(
    code: str, let_match: re.Match[str]
) -> tuple[int, str, bool] | None:
    """For a simple `let [mut] ident [: Type] = expr;`, return `(semi_pos, ident, is_bounded)`."""
    before = code[: let_match.start()].rstrip()
    if re.search(r"(?:\b(?:if|while)|&&)\s*$", before):
        return None
    n = len(code)
    var_name = let_match.group(1)
    i = _skip_ws(code, let_match.end())
    if i >= n:
        return None
    if code[i] not in (":", "=", ";") or code[i : i + 2] == "::":
        return None

    paren = 0
    bracket = 0
    brace = 0
    eq_pos: int | None = None
    j = i
    while j < n:
        ch = code[j]
        if ch == "(":
            paren += 1
        elif ch == ")":
            if paren == 0:
                return None
            paren -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            if bracket == 0:
                return None
            bracket -= 1
        elif ch == "{":
            if eq_pos is None and paren == 0 and bracket == 0 and brace == 0:
                return None
            brace += 1
        elif ch == "}":
            if brace == 0:
                return None
            brace -= 1
        elif paren == 0 and bracket == 0 and brace == 0:
            if eq_pos is None and _is_standalone_eq(code, j):
                eq_pos = j
            elif ch == ";":
                is_bounded = eq_pos is not None and _has_bounded_take_call(
                    code, eq_pos + 1, j
                )
                return j, var_name, is_bounded
        j += 1
    return None


def _check_unbounded_reads(
    code: str,
    raw_lines: list[str],
    starts: list[int],
    rel_path: str,
    crate: str | None,
) -> list[Finding]:
    findings: list[Finding] = []
    seen_offsets: set[int] = set()

    def record(offset: int, api: str) -> None:
        if offset in seen_offsets:
            return
        seen_offsets.add(offset)
        line, col = _offset_to_line_col(starts, offset)
        findings.append(
            Finding(
                file=rel_path,
                crate=crate,
                line=line,
                column=col,
                rule="io.unbounded_fs_read",
                severity="error",
                message=(
                    f"Unbounded `{api}` without size cap; "
                    "use File::open(...).take(MAX_BYTES + 1)"
                ),
                snippet=raw_lines[line - 1].strip(),
            )
        )

    # 1. Qualified `std::fs::read` / `fs::read` / `std::fs::read_to_string` / `fs::read_to_string`
    for m in FS_READ_RE.finditer(code):
        api = re.sub(r"\s*\($", "", m.group(0))
        record(m.start(), api)

    # 2. Bare `read(...)` / `read_to_string(...)` (or alias) explicitly imported from `std::fs`
    imported_fs_fns: set[str] = set()
    for um in FS_USE_IMPORT_RE.finditer(code):
        if um.group(2):
            alias = um.group(3)
            if alias:
                if alias != "_":
                    imported_fs_fns.add(alias)
            else:
                imported_fs_fns.add(um.group(2))
        elif um.group(1):
            for entry in um.group(1).split(","):
                item = entry.strip()
                if item in ("read", "read_to_string"):
                    imported_fs_fns.add(item)
                elif " as " in item:
                    orig, _, alias = item.partition(" as ")
                    alias = alias.strip()
                    if orig.strip() in ("read", "read_to_string") and alias and alias != "_":
                        imported_fs_fns.add(alias)
    for fn_name in sorted(imported_fs_fns):
        bare_re = re.compile(rf"(?<!\.)(?<!::)\b{re.escape(fn_name)}\s*\(")
        for m in bare_re.finditer(code):
            if re.search(r"\bfn\s+$", code[max(0, m.start() - 16) : m.start()]):
                continue
            record(m.start(), f"fs::{fn_name}")

    # 3. Unbounded `.read_to_string(...)` / `.read_to_end(...)` without `.take(<limit>)`,
    #    with bounded-reader bindings scoped to their enclosing lexical block.
    events: list[tuple[int, int, str, object]] = []
    for m in PAIR_REGEXES[("{", "}")].finditer(code):
        events.append((m.start(), 0, m.group(0), None))
    for lm in LET_BINDING_START_RE.finditer(code):
        parsed = _scan_let_binding(code, lm)
        if parsed is not None:
            semi_pos, var_name, is_bounded = parsed
            events.append((semi_pos, 1, "let", (var_name, is_bounded)))
    for rm in METHOD_READ_ALL_RE.finditer(code):
        events.append((rm.start(), 2, "read", rm))
    events.sort(key=lambda item: (item[0], item[1]))

    scope_stack: list[dict[str, bool]] = [{}]
    for _, _, kind, payload in events:
        if kind == "{":
            scope_stack.append({})
        elif kind == "}":
            if len(scope_stack) > 1:
                scope_stack.pop()
        elif kind == "let":
            var_name, is_bounded = payload  # type: ignore[misc]
            scope_stack[-1][var_name] = is_bounded
        elif kind == "read":
            rm = payload  # type: ignore[assignment]
            prefix = _statement_prefix(code, rm.start())
            if _has_bounded_take_call(prefix):
                continue
            recv_prefix = re.sub(r"(?:\.\s*by_ref\s*\(\s*\)\s*)+$", "", prefix.rstrip())
            recv_match = re.search(r"(?<![.\w])(?<!::)([A-Za-z_]\w*)\s*$", recv_prefix)
            if recv_match:
                recv_name = recv_match.group(1)
                is_bounded = False
                for frame in reversed(scope_stack):
                    if recv_name in frame:
                        is_bounded = frame[recv_name]
                        break
                if is_bounded:
                    continue
            record(rm.start(), f".{rm.group(1)}")

    return findings


def lint_source(
    raw_src: str,
    rel_path: str,
    crate: str | None,
    file_path: Path | None = None,
    *,
    prestripped: tuple[str, bool] | None = None,
) -> tuple[list[Finding], bool, set[Path]]:
    """Lint a single Rust source string.

    Returns `(findings, whole_file_is_test, outline_test_files)`.
    """
    if prestripped is not None:
        code, whole_test = prestripped
        outline_tests: set[Path] = set()
    else:
        sanitized = sanitize_rust(raw_src)
        code, whole_test, outline_tests = strip_cfg_test(raw_src, sanitized, file_path)
    if whole_test:
        return [], True, outline_tests

    raw_lines = raw_src.splitlines()
    starts = _line_starts(raw_src)
    findings: list[Finding] = []

    check_panics = crate is None or crate in RUNTIME_PANIC_CRATES
    check_determinism = crate is None or crate in DETERMINISM_CRATES
    check_io = crate is None or crate in RUNTIME_IO_CRATES

    if check_panics:
        for m in UNWRAP_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="hotpath.unwrap",
                    severity="error",
                    message="Non-test `.unwrap()` in runtime module; propagate Result/Option or handle explicitly",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        for m in UNWRAP_UNCHECKED_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="hotpath.unwrap_unchecked",
                    severity="error",
                    message="Non-test `.unwrap_unchecked()` in runtime module; propagate Result/Option or handle explicitly",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        for m in UNWRAP_ERR_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="hotpath.unwrap_err",
                    severity="error",
                    message="Non-test `.unwrap_err()` in runtime module; match or handle the Err variant explicitly",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        for m in EXPECT_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="hotpath.expect",
                    severity="error",
                    message="Non-test `.expect(...)` in runtime module; propagate Result/Option or handle explicitly",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        for m in PANIC_MACRO_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            macro_name = m.group(1)
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="hotpath.panic_macro",
                    severity="error",
                    message=f"Non-test `{macro_name}!` in runtime module; return an explicit error instead of panicking",
                    snippet=raw_lines[line - 1].strip(),
                )
            )

    if check_determinism:
        for m in HASHMAP_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="determinism.hashmap",
                    severity="error",
                    message="Non-deterministic `HashMap` in core/sim/worldgen; prefer `BTreeMap`",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        findings.extend(
            _check_hashset_iteration(code, raw_lines, starts, rel_path, crate)
        )
        for m in SYSTEM_TIME_NOW_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="determinism.system_time",
                    severity="error",
                    message="Wall-clock `SystemTime::now()` in deterministic crate; derive time from simulation ticks",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        for m in INSTANT_NOW_RE.finditer(code):
            line, col = _offset_to_line_col(starts, m.start())
            findings.append(
                Finding(
                    file=rel_path,
                    crate=crate,
                    line=line,
                    column=col,
                    rule="determinism.instant_now",
                    severity="error",
                    message="Monotonic clock `Instant::now()` in deterministic crate; keep timing out of core/sim/worldgen",
                    snippet=raw_lines[line - 1].strip(),
                )
            )
        findings.extend(
            _check_float_in_sim_state(code, raw_lines, starts, rel_path, crate)
        )

    if check_io:
        findings.extend(
            _check_unbounded_reads(code, raw_lines, starts, rel_path, crate)
        )

    findings.sort(key=lambda f: (f.file, f.line, f.column, f.rule))
    return findings, False, outline_tests


def _has_symlink_component(path: Path, stop_at: Path | None = None) -> bool:
    """Return True if `path` or any ancestor directory strictly below `stop_at` is a symlink."""
    cur = path
    while True:
        if stop_at is not None and cur == stop_at:
            return False
        if cur.is_symlink():
            return True
        if cur.parent == cur:
            return False
        cur = cur.parent


def _explicit_symlink_stop(abs_item: Path, root: Path) -> Path | None:
    """Return the ancestor directory at which symlink checks stop for an explicit path."""
    abs_root = root if root.is_absolute() else (Path.cwd() / root)
    if abs_item == abs_root or abs_root in abs_item.parents:
        return abs_root
    root_ancestors = {abs_root, *abs_root.parents}
    for parent in abs_item.parents:
        if parent in root_ancestors:
            return parent
    return None


def discover_rust_files(paths: Iterable[Path], root: Path) -> list[Path]:
    """Collect sorted `.rs` files from default `crates/*/src` or explicit paths, skipping symlinks."""
    explicit = list(paths)
    collected: dict[Path, Path] = {}
    if not explicit:
        crates_dir = root / "crates"
        if not crates_dir.is_dir() or crates_dir.is_symlink():
            raise ValueError(f"Crates directory not found: {crates_dir}")
        for crate_dir in sorted(crates_dir.iterdir()):
            if crate_dir.is_symlink():
                continue
            src_dir = crate_dir / "src"
            if src_dir.is_dir() and not src_dir.is_symlink():
                for rs_file in sorted(src_dir.rglob("*.rs")):
                    if not _has_symlink_component(rs_file, src_dir) and rs_file.is_file():
                        collected.setdefault(rs_file.resolve(), rs_file)
    else:
        for item in explicit:
            abs_item = item if item.is_absolute() else (Path.cwd() / item)
            stop_at = _explicit_symlink_stop(abs_item, root)
            if item.is_symlink() or _has_symlink_component(abs_item, stop_at):
                continue
            if not item.exists():
                raise ValueError(f"Path not found: {item}")
            if item.is_file():
                if item.suffix == ".rs":
                    collected.setdefault(item.resolve(), item)
            elif item.is_dir():
                for rs_file in sorted(item.rglob("*.rs")):
                    if not _has_symlink_component(rs_file, item) and rs_file.is_file():
                        collected.setdefault(rs_file.resolve(), rs_file)
    return sorted(collected.values(), key=lambda p: _rel_posix(p, root))


def lint_files(paths: Iterable[Path], root: Path) -> dict:
    """Lint all discovered Rust files, skipping out-of-line `#[cfg(test)]` modules."""
    files = discover_rust_files(paths, root)
    parsed_cache: dict[Path, tuple[str, str, str, bool]] = {}
    outline_test_files: set[Path] = set()

    # Pass 1: sanitize and discover all out-of-line `#[cfg(test)]` module files.
    for path in files:
        canon = path.resolve()
        raw_src = path.read_text(encoding="utf-8")
        sanitized = sanitize_rust(raw_src)
        stripped, whole_test, discovered = strip_cfg_test(raw_src, sanitized, canon)
        parsed_cache[canon] = (raw_src, sanitized, stripped, whole_test)
        outline_test_files.update(discovered)

    # Propagate test-only status transitively (e.g., mod tests -> mod subtests;).
    queue = list(outline_test_files)
    while queue:
        current = queue.pop()
        if current not in parsed_cache:
            continue
        raw_src, sanitized, _, _ = parsed_cache[current]
        nested = _extract_test_mod_files(
            raw_src, sanitized, 0, len(sanitized), current, []
        )
        for child in nested:
            if child not in outline_test_files:
                outline_test_files.add(child)
                queue.append(child)

    findings: list[Finding] = []
    files_scanned = 0
    files_skipped_test = 0

    for path in files:
        canon = path.resolve()
        if canon in outline_test_files:
            files_skipped_test += 1
            continue
        raw_src, _, stripped, whole_test = parsed_cache[canon]
        rel = _rel_posix(canon, root)
        crate = _detect_crate(canon, root)
        file_findings, whole_test, _ = lint_source(
            raw_src, rel, crate, canon, prestripped=(stripped, whole_test)
        )
        if whole_test:
            files_skipped_test += 1
            continue
        files_scanned += 1
        findings.extend(file_findings)

    findings.sort(key=lambda f: (f.file, f.line, f.column, f.rule))
    return build_report(findings, root, files_scanned, files_skipped_test)


def _counts_from_findings(findings: Iterable[dict]) -> dict[str, dict[str, int]]:
    counts: dict[str, dict[str, int]] = {}
    for item in findings:
        file_key = item["file"]
        rule_key = item["rule"]
        per_file = counts.setdefault(file_key, {})
        per_file[rule_key] = per_file.get(rule_key, 0) + 1
    return {
        file_key: dict(sorted(rules.items()))
        for file_key, rules in sorted(counts.items())
    }


def build_report(
    findings: list[Finding],
    root: Path,
    files_scanned: int,
    files_skipped_test: int,
) -> dict:
    finding_dicts = [asdict(f) for f in findings]
    by_rule: dict[str, int] = {}
    by_crate: dict[str, int] = {}
    by_severity: dict[str, int] = {}
    for item in finding_dicts:
        by_rule[item["rule"]] = by_rule.get(item["rule"], 0) + 1
        crate_label = item["crate"] or "<standalone>"
        by_crate[crate_label] = by_crate.get(crate_label, 0) + 1
        by_severity[item["severity"]] = by_severity.get(item["severity"], 0) + 1

    return {
        "schema_version": SCHEMA_VERSION,
        "root": PurePosixPath(*root.resolve().parts).as_posix(),
        "files_scanned": files_scanned,
        "files_skipped_test": files_skipped_test,
        "summary": {
            "total": len(finding_dicts),
            "by_rule": dict(sorted(by_rule.items())),
            "by_crate": dict(sorted(by_crate.items())),
            "by_severity": dict(sorted(by_severity.items())),
        },
        "findings": finding_dicts,
    }


def build_baseline_payload(report: dict) -> dict:
    return {
        "schema_version": SCHEMA_VERSION,
        "counts": _counts_from_findings(report["findings"]),
    }


def load_baseline(path: Path) -> dict[str, dict[str, int]]:
    raw = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(raw, dict):
        raise ValueError("Baseline JSON must be an object")
    if "counts" in raw:
        counts_obj = raw["counts"]
        if not isinstance(counts_obj, dict):
            raise ValueError("Baseline `counts` must be an object")
        normalized: dict[str, dict[str, int]] = {}
        for file_key, rules in counts_obj.items():
            if not isinstance(file_key, str) or not isinstance(rules, dict):
                raise ValueError(f"Invalid baseline entry for {file_key!r}")
            posix_file = file_key.replace("\\", "/")
            per_file: dict[str, int] = {}
            for rule_key, count in rules.items():
                if (
                    not isinstance(rule_key, str)
                    or type(count) is not int
                    or count < 0
                ):
                    raise ValueError(
                        f"Invalid baseline count for {file_key!r} / {rule_key!r}"
                    )
                if count > 0:
                    per_file[rule_key] = count
            if per_file:
                normalized[posix_file] = dict(sorted(per_file.items()))
        return dict(sorted(normalized.items()))
    if "findings" in raw and isinstance(raw["findings"], list):
        entries = []
        for entry in raw["findings"]:
            if (
                not isinstance(entry, dict)
                or not isinstance(entry.get("file"), str)
                or not isinstance(entry.get("rule"), str)
            ):
                raise ValueError("Invalid finding entry in baseline report")
            entries.append({
                "file": entry["file"].replace("\\", "/"),
                "rule": entry["rule"],
            })
        return _counts_from_findings(entries)
    raise ValueError("Baseline JSON must contain `counts` or `findings`")


def compare_baseline(
    report: dict,
    baseline_counts: dict[str, dict[str, int]],
    baseline_path: Path,
) -> dict:
    current_counts = _counts_from_findings(report["findings"])
    all_files = sorted(set(baseline_counts) | set(current_counts))
    regressions = []
    resolved = []
    regression_count = 0
    resolved_count = 0

    for file_key in all_files:
        base_rules = baseline_counts.get(file_key, {})
        curr_rules = current_counts.get(file_key, {})
        for rule_key in sorted(set(base_rules) | set(curr_rules)):
            base_n = base_rules.get(rule_key, 0)
            curr_n = curr_rules.get(rule_key, 0)
            if curr_n > base_n:
                delta = curr_n - base_n
                regression_count += delta
                regressions.append({
                    "file": file_key,
                    "rule": rule_key,
                    "baseline": base_n,
                    "current": curr_n,
                    "delta": delta,
                })
            elif curr_n < base_n:
                delta = base_n - curr_n
                resolved_count += delta
                resolved.append({
                    "file": file_key,
                    "rule": rule_key,
                    "baseline": base_n,
                    "current": curr_n,
                    "delta": -delta,
                })

    if regressions:
        status = "regressed"
    elif resolved:
        status = "ratchet_available"
    else:
        status = "pass"

    return {
        "path": PurePosixPath(*baseline_path.resolve().parts).as_posix(),
        "status": status,
        "regression_count": regression_count,
        "resolved_count": resolved_count,
        "regressions": regressions,
        "resolved": resolved,
    }


def _format_text(report: dict) -> list[str]:
    lines: list[str] = []
    for item in report["findings"]:
        lines.append(
            f"{item['file']}:{item['line']}:{item['column']}: "
            f"[{item['severity']}] {item['rule']}: {item['message']}"
        )
    summary = report["summary"]
    lines.append(
        f"Scanned {report['files_scanned']} runtime files "
        f"(skipped {report['files_skipped_test']} test-only files): "
        f"{summary['total']} findings."
    )
    if summary["by_rule"]:
        counts_str = ", ".join(
            f"{rule}={count}" for rule, count in summary["by_rule"].items()
        )
        lines.append(f"By rule: {counts_str}")
    baseline = report.get("baseline")
    if baseline is not None:
        lines.append(
            f"Baseline ({baseline['status']}): "
            f"{baseline['regression_count']} regressions, "
            f"{baseline['resolved_count']} resolved."
        )
        for reg in baseline["regressions"]:
            lines.append(
                f"  REGRESSION {reg['file']} [{reg['rule']}]: "
                f"{reg['baseline']} -> {reg['current']} (+{reg['delta']})"
            )
        for res in baseline["resolved"]:
            lines.append(
                f"  RATCHET {res['file']} [{res['rule']}]: "
                f"{res['baseline']} -> {res['current']} ({res['delta']})"
            )
    return lines


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument(
        "paths",
        nargs="*",
        type=Path,
        help="Optional Rust files or directories (defaults to crates/*/src/**/*.rs)",
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=ROOT,
        help="Workspace root for relative paths and crate detection",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        dest="as_json",
        help="Emit machine-readable JSON report to stdout",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        help="JSON baseline file; fail with exit 1 on any new regressions",
    )
    parser.add_argument(
        "--write-baseline",
        type=Path,
        help="Write current per-file rule counts to a JSON baseline file",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help=(
            "Fail with exit 1 on any finding (or, with --baseline, also fail when "
            "the baseline has stale debt that can be ratcheted down)"
        ),
    )
    args = parser.parse_args(argv)

    try:
        if (
            args.baseline is not None
            and args.write_baseline is not None
            and os.path.normcase(str(args.baseline.resolve()))
            == os.path.normcase(str(args.write_baseline.resolve()))
        ):
            raise ValueError(
                "--baseline and --write-baseline must not refer to the same file"
            )
        report = lint_files(args.paths, args.root)
        if args.baseline is not None:
            baseline_counts = load_baseline(args.baseline)
            report["baseline"] = compare_baseline(
                report, baseline_counts, args.baseline
            )
        if args.write_baseline is not None:
            payload = build_baseline_payload(report)
            args.write_baseline.write_text(
                json.dumps(payload, indent=2) + "\n", encoding="utf-8"
            )
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        _write_line(sys.stderr, f"lint_hotpaths error: {exc}")
        return 2

    if args.as_json:
        _write_line(sys.stdout, json.dumps(report, indent=2))
    else:
        for line in _format_text(report):
            _write_line(sys.stdout, line)

    baseline = report.get("baseline")
    if baseline is not None:
        if baseline["regression_count"] > 0:
            return 1
        if args.strict and baseline["resolved_count"] > 0:
            return 1
        return 0
    if args.strict and report["summary"]["total"] > 0:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
