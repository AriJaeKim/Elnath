#!/usr/bin/env python3
"""Generate docs/ARCHITECTURE_MAP.md from the Cargo workspace.

Standard library only. Output depends only on tracked manifests and Rust
sources, so two runs on the same tree are byte-identical.

    python -I -B tools/generate_architecture_map.py          # rewrite the map
    python -I -B tools/generate_architecture_map.py --check  # exit 1 if stale

Rust is read with regular expressions over rustfmt-formatted source, not a
compiler. Calls are resolved by name. The limits are printed in the map.
"""

from __future__ import annotations

import argparse
import bisect
from collections import deque
import difflib
import os
import re
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUTPUT = "docs/ARCHITECTURE_MAP.md"
MAX_DIFF_LINES = 60

# Receiver calls (`x.name(`) with these names are never resolved to a workspace
# method, because the same name is a common standard-library method.
AMBIGUOUS_METHODS = frozenset(
    "apply as_str capacity clear clone contains finish first get insert into_iter is_empty "
    "is_none is_some iter last len map max min new next open parse push remove state step "
    "take".split()
)

FN_RE = re.compile(
    r"^[ \t]*(pub(?:\([^)]*\))?[ \t]+)?"
    r"(?:(?:const|async|unsafe|extern(?:[ \t]*\"[^\"]*\")?)[ \t]+)*fn[ \t]+(\w+)",
    re.M,
)
IMPL_RE = re.compile(r"^[ \t]*(?:unsafe[ \t]+)?impl\b([^{;]*)\{", re.M)
MOD_RE = re.compile(r"^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*\{", re.M)
MOD_DECL_RE = re.compile(r"^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?mod[ \t]+(\w+)[ \t]*;", re.M)
PATH_ATTR_RE = re.compile(r'#\[path\s*=\s*"([^"]+)"\]')
USE_ALIAS_RE = re.compile(r"\buse[ \t]+(\w+)[ \t]+as[ \t]+(\w+)\s*;")
USE_SELF_ALIAS_RE = re.compile(r"\buse[ \t]+(\w+)::\{[^}]*\bself[ \t]+as[ \t]+(\w+)\b")
ITEM_RE = re.compile(
    r"^(pub(?:\([^)]*\))?[ \t]+)?(struct|enum|trait|type|const|static)[ \t]+(\w+)", re.M
)
REEXPORT_RE = re.compile(r"^pub use ([^;]+);", re.M)
CALL_RE = re.compile(r"(\w+)(?:\s*::\s*<[^;{}()]*>)?\s*\(")
PATH_VALUE_RE = re.compile(r"\b([a-z_]\w*)::([a-z_]\w*)\b")
MAP_CALLBACK_RE = re.compile(
    r"\.(?:(?:map|and_then|unwrap_or_else|or_else)\(\s*([a-z_]\w*)\s*\)|map_or\([^,]+,\s*([a-z_]\w*)\s*\))"
)
ADD_SYSTEMS_START_RE = re.compile(r"\badd_systems\s*\(")
ADD_PLUGINS_START_RE = re.compile(r"\badd_plugins\s*\(")
SYSTEM_COMBINATOR_RE = re.compile(
    r"\.(?:after|before|in_set|ambiguous_with|run_if|distributive_run_if|chain)\s*\("
)
RUN_SCHEDULE_RE = re.compile(r"run_schedule\(\s*(\w+)\s*\)")
RESOURCE_SETUP_RE = re.compile(r"(?:insert_resource\(\s*|init_resource::<\s*)(\w+)")
RESOURCE_PARAM_RE = re.compile(r"\b(Res|ResMut)<\s*(\w+)\s*>")
SERDE_FN_RE = re.compile(r"(?:skip_serializing_if|with|default)\s*=\s*\"([\w:]+)\"")
BIN_ENV_RE = re.compile(r"CARGO_BIN_EXE_(\w+)")
INCLUDE_RE = re.compile(r"include_(?:str|bytes)!\(\s*\"([^\"]+)\"")
MACRO_RULES_RE = re.compile(r"\bmacro_rules!\s+(\w+)\s*\{")
CONCAT_INCLUDE_RE = re.compile(
    r'include_(?:str|bytes)!\(\s*concat!\(\s*"([^"]+)"\s*,\s*\$(\w+)\s*,\s*"([^"]+)"\s*\)\s*\)'
)
RUST_KEYWORDS = frozenset(
    "as break const continue crate else enum extern false fn for if impl in let loop "
    "match mod move mut pub ref return self Self static struct super trait true type "
    "unsafe use where while".split()
)
IO_MARKERS = (
    ("argv", re.compile(r"\benv::args(?:_os)?\(")),
    ("stdin", re.compile(r"\bstdin\(\)")),
    ("stdout", re.compile(r"\bstdout\(\)")),
    ("file open", re.compile(r"\bOpenOptions::new\(|\bFile::(?:open|create)\(")),
    ("file lock", re.compile(r"\.try_lock\(|\.lock_exclusive\(")),
    ("fsync", re.compile(r"\.sync_all\(|\.sync_data\(")),
)
SANITIZE_TRIGGER_RE = re.compile(r'//|/\*|["\']|(?:b|c)?r(#*)"')
STR_END_RE = re.compile(r'["\\]')
FN_TRAIL_RE = re.compile(r"\bfn$")
SELF_DOT_RE = re.compile(r"(?<![\w.])self\s*\.$")
SEG_COLON_RE = re.compile(r"(\w+)\s*::$")
UPPER_IDENT_RE = re.compile(r"\b([A-Z]\w*)\b")
DECL_KW_RE = re.compile(r"\b(?:use|mod|fn|struct|enum|trait|type)\b")
IDENT_WORD_RE = re.compile(r"\b\w+\b")
SCHED_LEAF_RE = re.compile(r"(\w+)\s*$")
SYS_PATH_RE = re.compile(r"(?:\b\w+::)*\b[a-z_]\w*")
FIELD_RE = re.compile(r"\s*(?:pub(?:\([^)]*\))?\s+)?(\w+):\s*(.+?),?\s*$")
DERIVE_RE = re.compile(r"derive\(([^)]*)\)")
GENERICS_RE = re.compile(r"<[^<>]*>")
WORD_HEAD_RE = re.compile(r"\w+")
IMPL_REF_PREFIX_RE = re.compile(r"^(?:(?:&\s*(?:'[A-Za-z_]\w*\s+)?|\*\s*(?:const|mut)\s+)(?:mut\s+)?)+")
CFG_ATTR_START_RE = re.compile(r"#\s*\[\s*cfg\s*\(")
BRACE_DELIM_RE = re.compile(r"[{}]")
PAREN_DELIM_RE = re.compile(r"[()]")
FN_SIG_DELIM_RE = re.compile(r"[()\[\]{};]")


def _blank_preserve_newlines(chunk: str) -> str:
    if "\n" not in chunk:
        return " " * len(chunk)
    return "\n".join(" " * len(line) for line in chunk.split("\n"))


def sanitize(src: str) -> str:
    """Blank comments, string contents and char literals. Offsets are kept."""
    n = len(src)
    parts: list[str] = []
    last = 0
    i = 0
    while i < n:
        m = SANITIZE_TRIGGER_RE.search(src, i)
        if not m:
            break
        pos = m.start()
        tok = m.group(0)
        if tok == "//":
            j = src.find("\n", pos + 2)
            j = n if j < 0 else j
            parts.append(src[last:pos])
            parts.append(" " * (j - pos))
            last = i = j
        elif tok == "/*":
            depth = 1
            j = pos + 2
            while j < n and depth:
                open_at = src.find("/*", j)
                close_at = src.find("*/", j)
                if close_at < 0:
                    j = n
                    break
                if 0 <= open_at < close_at:
                    depth += 1
                    j = open_at + 2
                else:
                    depth -= 1
                    j = close_at + 2
            parts.append(src[last:pos])
            parts.append(_blank_preserve_newlines(src[pos:j]))
            last = i = j
        elif tok == '"':
            j = pos + 1
            while j < n:
                em = STR_END_RE.search(src, j)
                if not em:
                    j = n
                    break
                if em.group(0) == "\\":
                    j = em.end() + 1
                else:
                    j = em.start()
                    break
            end_blank = min(j, n)
            parts.append(src[last : pos + 1])
            parts.append(_blank_preserve_newlines(src[pos + 1 : end_blank]))
            last = end_blank
            i = j + 1
        elif tok == "'":
            if pos + 1 < n and src[pos + 1] == "\\":
                j = src.find("'", pos + 3)
                j = n if j < 0 else j
                parts.append(src[last : pos + 1])
                parts.append(_blank_preserve_newlines(src[pos + 1 : j]))
                last = j
                i = j + 1
            elif pos + 2 < n and src[pos + 2] == "'":
                parts.append(src[last : pos + 1])
                parts.append(_blank_preserve_newlines(src[pos + 1 : pos + 2]))
                last = pos + 2
                i = pos + 3
            else:  # lifetime
                i = pos + 1
        else:
            # Raw string literal: r"...", r#"..."#, br#"..."#, cr#"..."#
            if pos > 0 and (src[pos - 1].isalnum() or src[pos - 1] == "_"):
                i = pos + 1
                continue
            close = '"' + m.group(1)
            j = src.find(close, m.end())
            j = n if j < 0 else j
            parts.append(src[last : m.end()])
            parts.append(_blank_preserve_newlines(src[m.end() : j]))
            last = j
            i = j + len(close)
    if not parts:
        return src
    parts.append(src[last:])
    return "".join(parts)


def match_delim(clean: str, open_idx: int, open_ch: str, close_ch: str) -> int:
    """Index of the delimiter closing open_idx in sanitized text."""
    if open_ch == "{" and close_ch == "}":
        pat = BRACE_DELIM_RE
    elif open_ch == "(" and close_ch == ")":
        pat = PAREN_DELIM_RE
    else:
        pat = re.compile(f"[{re.escape(open_ch)}{re.escape(close_ch)}]")
    depth = 0
    for m in pat.finditer(clean, open_idx):
        if m.group(0) == open_ch:
            depth += 1
        else:
            depth -= 1
            if depth == 0:
                return m.start()
    return len(clean) - 1


def match_brace(clean: str, open_idx: int) -> int:
    """Index of the brace closing the one at open_idx, in sanitized text."""
    return match_delim(clean, open_idx, "{", "}")


def split_top_level_first(text: str, sep: str = ",") -> tuple[str, str] | None:
    """Split text at the first separator outside nested delimiters."""
    depth = 0
    for idx, ch in enumerate(text):
        if ch in "([{<":
            depth += 1
        elif ch in ")]}>":
            depth = max(0, depth - 1)
        elif depth == 0 and ch == sep:
            return text[:idx], text[idx + 1 :]
    return None


def strip_system_combinators(expr: str) -> str:
    """Remove Bevy system-ordering combinator calls while keeping the systems."""
    out = list(expr)
    pos = 0
    while True:
        m = SYSTEM_COMBINATOR_RE.search(expr, pos)
        if not m:
            break
        open_idx = m.end() - 1
        close_idx = match_delim(expr, open_idx, "(", ")")
        for k in range(m.start(), close_idx + 1):
            out[k] = " "
        pos = close_idx + 1
    return "".join(out)


def normalize_posix(path: PurePosixPath) -> str:
    parts: list[str] = []
    for part in path.parts:
        if part in ("", "."):
            continue
        if part == ".." and parts and parts[-1] not in ("..", "/"):
            parts.pop()
        else:
            parts.append(part)
    if parts and parts[0] == "/":
        return "/" + "/".join(parts[1:])
    return "/".join(parts)


def has_cfg_test_attr(attrs: str) -> bool:
    """Return True if `attrs` contains `#[cfg(test)]` or `#[cfg(all(..., test, ...))]`."""
    for m in CFG_ATTR_START_RE.finditer(attrs):
        open_idx = m.end() - 1
        close_idx = match_delim(attrs, open_idx, "(", ")")
        if close_idx <= open_idx or attrs[close_idx] != ")":
            continue
        inner = attrs[open_idx + 1 : close_idx].strip()
        if inner == "test":
            return True
        if inner.startswith("all") and inner.endswith(")"):
            after_all = inner[3:].lstrip()
            if after_all.startswith("(") and match_delim(after_all, 0, "(", ")") == len(after_all) - 1:
                body = after_all[1:-1]
                depth = 0
                start = 0
                for idx, ch in enumerate(body):
                    if ch in "([{":
                        depth += 1
                    elif ch in ")]}":
                        depth = max(0, depth - 1)
                    elif depth == 0 and ch == ",":
                        if body[start:idx].strip() == "test":
                            return True
                        start = idx + 1
                if body[start:].strip() == "test":
                    return True
    return False


def _has_symlink_component(path: Path, stop_at: Path) -> bool:
    """Return True if `path` or any ancestor component strictly below `stop_at` is a symlink."""
    cur = path
    while True:
        if cur == stop_at:
            return False
        if cur.is_symlink():
            return True
        if cur.parent == cur:
            return False
        cur = cur.parent


def strip_generics(text: str) -> str:
    previous = None
    while previous != text:
        previous = text
        text = GENERICS_RE.sub("", text)
    return text


@dataclass
class Fn:
    file: str
    crate: str
    target: str  # lib | bin | test
    name: str
    owner: str | None
    line: int
    vis: str
    is_test: bool
    test_scope: bool
    signature: str
    body: tuple[int, int] | None

    @property
    def qual(self) -> str:
        return f"{self.owner}::{self.name}" if self.owner else self.name

    @property
    def key(self) -> tuple[str, str, int]:
        return (self.file, self.qual, self.line)

    @property
    def label(self) -> str:
        return f"`{self.crate}::{self.qual}`"

    @property
    def where(self) -> str:
        return f"`{self.file}:{self.line}`"


@dataclass
class Item:
    file: str
    crate: str
    kind: str
    name: str
    line: int
    vis: str
    derives: tuple[str, ...]
    fields: tuple[tuple[str, str], ...]


@dataclass
class SourceFile:
    rel: str
    crate: str
    target: str
    text: str
    clean: str
    line_starts: list[int]
    doc: str = ""
    test_file: bool = False
    crate_aliases: dict[str, str] = field(default_factory=dict)
    fns: list[Fn] = field(default_factory=list)
    items: list[Item] = field(default_factory=list)
    reexports: list[str] = field(default_factory=list)

    def line_of(self, offset: int) -> int:
        return bisect.bisect_right(self.line_starts, offset)

    def fn_at(self, offset: int) -> Fn | None:
        best = None
        for f in self.fns:
            if f.body and f.body[0] <= offset <= f.body[1]:
                if best is None or f.body[0] > best.body[0]:
                    best = f
        return best


@dataclass
class Crate:
    name: str
    dir: str
    default_member: bool
    has_lib: bool
    deps: list[dict]
    bins: list[tuple[str, str]]  # (binary name, relative source path)
    files: list[SourceFile] = field(default_factory=list)


def attrs_above(lines: list[str], line_no: int) -> str:
    """Attribute lines directly above a 1-based line."""
    found = []
    k = line_no - 2
    while k >= 0:
        stripped = lines[k].strip()
        if stripped.startswith("#["):
            found.append(stripped)
        elif not stripped.startswith("///"):
            break
        k -= 1
    return " ".join(found)


def parse_fields(clean: str, start: int) -> tuple[tuple[str, str], ...]:
    """Fields of the struct whose name ends at start."""
    k = start
    while k < len(clean) and clean[k] not in "{(;":
        k += 1
    if k >= len(clean) or clean[k] == ";":
        return ()
    if clean[k] == "(":
        end = clean.find(")", k)
        return (("0", " ".join(clean[k + 1 : end].split())),)
    body = clean[k + 1 : match_brace(clean, k)]
    fields = []
    for line in body.splitlines():
        m = FIELD_RE.match(line)
        if m:
            fields.append((m.group(1), m.group(2)))
    return tuple(fields)


def parse_source(crate: str, target: str, rel: str, text: str) -> SourceFile:
    text = text.replace("\r\n", "\n")
    clean = sanitize(text)
    starts = [0] + [m.end() for m in re.finditer("\n", text)]
    sf = SourceFile(rel, crate, target, text, clean, starts)
    lines = text.split("\n")
    doc = [ln[3:].strip() for ln in lines if ln.startswith("//!")]
    sf.doc = doc[0] if doc else ""

    impls = []
    for m in IMPL_RE.finditer(clean):
        header = strip_generics(m.group(1)).split(" where ")[0]
        header = IMPL_REF_PREFIX_RE.sub("", header.split(" for ")[-1].strip()).split("::")[-1]
        name = WORD_HEAD_RE.match(header)
        if name:
            impls.append((m.end() - 1, match_brace(clean, m.end() - 1), name.group(0)))
    test_spans = []
    for m in MOD_RE.finditer(clean):
        if has_cfg_test_attr(attrs_above(lines, sf.line_of(m.start()))):
            test_spans.append((m.end() - 1, match_brace(clean, m.end() - 1)))

    sf.crate_aliases = {m.group(2): m.group(1) for m in USE_ALIAS_RE.finditer(clean)}
    for m in USE_SELF_ALIAS_RE.finditer(clean):
        sf.crate_aliases[m.group(2)] = m.group(1)
    for m in FN_RE.finditer(clean):
        name_at = m.start(2)
        line = sf.line_of(name_at)
        depth, k, body = 0, len(clean), None
        for dm in FN_SIG_DELIM_RE.finditer(clean, m.end()):
            ch = dm.group(0)
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth -= 1
            elif depth == 0 and ch == ";":
                k = dm.start()
                break
            elif depth == 0 and ch == "{":
                k = dm.start()
                body = (k, match_brace(clean, k))
                break
        owner = None
        for a, b, type_name in impls:
            if a < name_at < b:
                owner = type_name  # impl blocks do not nest; last match wins
        fn_attrs = attrs_above(lines, line)
        is_test = "#[test]" in fn_attrs
        sf.fns.append(
            Fn(
                file=rel,
                crate=crate,
                target=target,
                name=m.group(2),
                owner=owner,
                line=line,
                vis=(m.group(1) or "").strip(),
                is_test=is_test,
                # Unit tests in src/.../tests/ or marked #[test]/#[cfg(test)] are test-only.
                test_scope=target == "test"
                or is_test
                or has_cfg_test_attr(fn_attrs)
                or "/tests/" in rel.partition("/src/")[2]
                or any(a < name_at < b for a, b in test_spans),
                signature=" ".join(clean[m.start() : k].split()),
                body=body,
            )
        )

    for m in ITEM_RE.finditer(clean):
        line = sf.line_of(m.start())
        derives = DERIVE_RE.findall(attrs_above(lines, line))
        names = tuple(sorted({d.strip() for group in derives for d in group.split(",") if d.strip()}))
        fields = parse_fields(clean, m.end()) if m.group(2) == "struct" else ()
        sf.items.append(
            Item(rel, crate, m.group(2), m.group(3), line, (m.group(1) or "").strip(), names, fields)
        )
    sf.reexports = [" ".join(m.group(1).split()) for m in REEXPORT_RE.finditer(clean)]
    return sf


def load_workspace(root: Path) -> list[Crate]:
    root_manifest = root / "Cargo.toml"
    if root_manifest.is_symlink():
        raise ValueError(f"Workspace manifest is a symlink: {root_manifest}")
    manifest = tomllib.loads(root_manifest.read_text(encoding="utf-8"))
    workspace = manifest["workspace"]
    shared = workspace.get("dependencies", {})
    defaults = set(workspace.get("default-members", workspace["members"]))
    crates = []
    for member in sorted(workspace["members"]):
        crate_dir = root / member
        member_manifest = crate_dir / "Cargo.toml"
        if _has_symlink_component(member_manifest, root):
            continue
        cargo = tomllib.loads(member_manifest.read_text(encoding="utf-8"))
        name = cargo["package"]["name"]
        deps = []
        for dep, spec in sorted(cargo.get("dependencies", {}).items()):
            spec = {"version": spec} if isinstance(spec, str) else dict(spec)
            if spec.pop("workspace", False):
                base = shared[dep]
                base = {"version": base} if isinstance(base, str) else dict(base)
                spec = {**base, **spec}
            deps.append(
                {
                    "name": dep,
                    "version": spec.get("version", ""),
                    "local": "path" in spec,
                    "default_features": spec.get("default-features", True),
                    "features": sorted(spec.get("features", [])),
                }
            )
        lib_rs = crate_dir / "src" / "lib.rs"
        has_lib = "lib" in cargo or (not _has_symlink_component(lib_rs, root) and lib_rs.is_file())
        bins = [(b["name"], f"{member}/{b['path']}") for b in cargo.get("bin", [])]
        main_rs = crate_dir / "src" / "main.rs"
        if not bins and not _has_symlink_component(main_rs, root) and main_rs.is_file():
            bins = [(name, f"{member}/src/main.rs")]
        crate = Crate(name, member, member in defaults, has_lib, deps, sorted(bins))
        bin_paths = {path for _, path in bins}
        for path in sorted(crate_dir.rglob("*.rs"), key=lambda p: p.as_posix()):
            if _has_symlink_component(path, root) or not path.is_file():
                continue
            rel = path.relative_to(root).as_posix()
            sub = path.relative_to(crate_dir).parts
            if sub[0] == "tests":
                target = "test"
            elif sub[0] == "src":
                target = (
                    "bin"
                    if rel in bin_paths or not has_lib or (len(sub) >= 2 and sub[1] == "bin")
                    else "lib"
                )
            elif sub == ("build.rs",):
                target = "build"
            elif sub[0] == "examples":
                target = "example"
            else:
                continue
            crate.files.append(parse_source(name, target, rel, path.read_text(encoding="utf-8")))
        mark_cfg_test_files(crate)
        crates.append(crate)
    return crates


def mark_cfg_test_files(crate: Crate) -> None:
    """Mark external files declared under #[cfg(test)] mod ...; as test-only."""
    by_rel = {sf.rel: sf for sf in crate.files}
    test_rels = {sf.rel for sf in crate.files if sf.target == "test" or "/tests/" in sf.rel.partition("/src/")[2]}
    changed = True
    while changed:
        changed = False
        for sf in crate.files:
            matches = list(MOD_DECL_RE.finditer(sf.clean))
            if not matches:
                continue
            lines = sf.text.split("\n")
            for m in matches:
                attrs = attrs_above(lines, sf.line_of(m.start()))
                if sf.rel not in test_rels and not has_cfg_test_attr(attrs):
                    continue
                mod_name = m.group(1)
                parent = PurePosixPath(sf.rel).parent
                path_match = PATH_ATTR_RE.search(attrs)
                if path_match:
                    candidates = [normalize_posix(parent / path_match.group(1))]
                    prefixes = ()
                else:
                    stem = PurePosixPath(sf.rel).stem
                    base = parent / mod_name if stem in ("lib", "main", "mod") else parent / stem / mod_name
                    candidates = [normalize_posix(PurePosixPath(f"{base}.rs")), normalize_posix(base / "mod.rs")]
                    prefixes = (normalize_posix(base) + "/",)
                for cand in candidates:
                    if cand in by_rel and cand not in test_rels:
                        test_rels.add(cand)
                        changed = True
                for prefix in prefixes:
                    for rel in by_rel:
                        if rel.startswith(prefix) and rel not in test_rels:
                            test_rels.add(rel)
                            changed = True
    for rel in test_rels:
        sf = by_rel[rel]
        sf.test_file = True
        for fn in sf.fns:
            fn.test_scope = True


class Workspace:
    def __init__(self, crates: list[Crate]):
        self.crates = crates
        self.by_name = {c.name: c for c in crates}
        self.files = [f for c in crates for f in c.files]
        self.fns = [fn for f in self.files for fn in f.fns]
        self.by_key = {fn.key: fn for fn in self.fns}
        self._fn_order: dict[tuple, int] = {fn.key: idx for idx, fn in enumerate(self.fns)}
        self.closure = {c.name: self._closure(c.name) for c in crates}
        self.edges: dict[tuple, list[tuple[tuple, str]]] = {fn.key: [] for fn in self.fns}
        self.attr_callers: dict[tuple, list[str]] = {}
        self.systems: list[tuple[str, str, Fn, Fn | None, int, str]] = []
        self._prod_by_crate_name: dict[tuple[str, str], list[Fn]] = {}
        for fn in self.fns:
            if not fn.test_scope and not fn.owner:
                self._prod_by_crate_name.setdefault((fn.crate, fn.name), []).append(fn)
        self._visible_base: dict[tuple[str, bool], dict[str, list[Fn]]] = {}
        self._resolve()

    def _closure(self, name: str) -> frozenset[str]:
        seen, stack = set(), [name]
        while stack:
            current = stack.pop()
            if current in seen:
                continue
            seen.add(current)
            stack += [d["name"] for d in self.by_name[current].deps if d["name"] in self.by_name]
        return frozenset(seen)

    def _visible_by_name(self, sf: SourceFile) -> dict[str, list[Fn]]:
        """Keep workspace order within each name. Only this file sees its test helpers."""
        bin_only = sf.target == "bin" and not self.by_name[sf.crate].has_lib
        base_key = (sf.crate, bin_only)
        base = self._visible_base.get(base_key)
        if base is None:
            crates = self.closure[sf.crate]
            base = {}
            for fn in self.fns:
                if fn.test_scope or fn.crate not in crates:
                    continue
                if fn.target != "lib" and not (bin_only and fn.crate == sf.crate and fn.target == "bin"):
                    continue
                base.setdefault(fn.name, []).append(fn)
            self._visible_base[base_key] = base
        extras = [
            fn for fn in sf.fns
            if fn.test_scope or (fn.target != "lib" and not (bin_only and fn.target == "bin"))
        ]
        if not extras:
            return base
        visible = dict(base)
        extras_by_name: dict[str, list[Fn]] = {}
        for fn in extras:
            extras_by_name.setdefault(fn.name, []).append(fn)
        order = self._fn_order
        for name, extra_fns in extras_by_name.items():
            existing = visible.get(name)
            if existing is None:
                visible[name] = extra_fns
            else:
                merged = [*existing, *extra_fns]
                merged.sort(key=lambda f: order[f.key])
                visible[name] = merged
        return visible

    def _add(self, caller: Fn, callee: Fn, via: str = "") -> None:
        if callee.key != caller.key and all(k != callee.key for k, _ in self.edges[caller.key]):
            self.edges[caller.key].append((callee.key, via))

    @staticmethod
    def _nearest(caller: Fn, found: list[Fn]) -> list[Fn]:
        for tier in (
            [f for f in found if f.file == caller.file],
            [f for f in found if f.crate == caller.crate],
            found,
        ):
            if tier:
                return tier if len(tier) == 1 else []
        return []

    def _resolve(self) -> None:
        for sf in self.files:
            visible = self._visible_by_name(sf) if any(fn.body for fn in sf.fns) else {}
            for caller in sf.fns:
                if caller.body:
                    self._resolve_body(sf, caller, visible)
            for m in SERDE_FN_RE.finditer(sf.text):
                if sf.clean[m.start()] == " ":
                    continue
                attr = m.group(0)
                owner, _, name = m.group(1).rpartition("::")
                note = f"serde attribute at `{sf.rel}:{sf.line_of(m.start())}`"
                for fn in self.fns:
                    in_scope = fn.crate in self.closure[sf.crate] and not fn.test_scope
                    if in_scope and fn.name == name and (fn.owner or "") == owner.split("::")[-1]:
                        self.attr_callers.setdefault(fn.key, []).append(note)
                if attr.startswith("with"):
                    for mod_m in MOD_RE.finditer(sf.clean):
                        if mod_m.group(1) == name:
                            a, b = mod_m.end() - 1, match_brace(sf.clean, mod_m.end() - 1)
                            for fn in sf.fns:
                                if (
                                    not fn.test_scope
                                    and fn.body
                                    and a < fn.body[0] < b
                                    and fn.name in ("serialize", "deserialize")
                                ):
                                    self.attr_callers.setdefault(fn.key, []).append(note)
        self._resolve_schedules()

    def _resolve_body(self, sf: SourceFile, caller: Fn, visible: dict[str, list[Fn]]) -> None:
        start, end = caller.body
        for m in CALL_RE.finditer(sf.clean, start, end):
            name = m.group(1)
            before = sf.clean[max(start, m.start() - 120) : m.start()].rstrip()
            if FN_TRAIL_RE.search(before):
                continue
            named = visible.get(name)
            if not named:
                continue
            if before.endswith("."):
                methods = [f for f in named if f.owner]
                if SELF_DOT_RE.search(before):
                    found = [f for f in methods if f.owner == caller.owner]
                elif name in AMBIGUOUS_METHODS or len(methods) != 1:
                    found = []
                else:
                    found = methods
            elif before.endswith("::"):
                segment = SEG_COLON_RE.search(before)
                seg = segment.group(1) if segment else ""
                if seg == "Self":
                    seg = caller.owner or ""
                aliased = sf.crate_aliases.get(seg, seg)
                if seg[:1].isupper():
                    found = [f for f in named if f.owner == seg]
                elif aliased in self.by_name:
                    found = [f for f in named if not f.owner and f.crate == aliased and f.target == "lib"]
                elif seg == "crate":
                    free = [f for f in named if not f.owner and f.crate == caller.crate]
                    roots = [f for f in free if PurePosixPath(f.file).name in ("lib.rs", "main.rs")]
                    found = roots if len(roots) == 1 else self._nearest(caller, free)
                else:
                    free = [f for f in named if not f.owner and f.crate == caller.crate]
                    stem = [f for f in free if PurePosixPath(f.file).stem == seg]
                    found = stem or self._nearest(caller, free)
            else:
                found = self._nearest(caller, [f for f in named if not f.owner])
            for callee in found:
                self._add(caller, callee)
        if "add_plugins" in sf.clean:
            for m in ADD_PLUGINS_START_RE.finditer(sf.clean, start, end):
                open_idx = m.end() - 1
                close_idx = match_delim(sf.clean, open_idx, "(", ")")
                body = sf.clean[open_idx + 1 : close_idx]
                for type_name in dict.fromkeys(UPPER_IDENT_RE.findall(body)):
                    builds = [f for f in visible.get("build", ()) if f.owner == type_name]
                    for callee in self._nearest(caller, builds):
                        self._add(caller, callee, "plugin")
        for m in PATH_VALUE_RE.finditer(sf.clean, start, end):
            after = sf.clean[m.end() : min(end, m.end() + 12)].lstrip()
            if after.startswith("(") or after.startswith("::"):
                continue
            line_before = sf.clean[sf.clean.rfind("\n", start, m.start()) + 1 : m.start()]
            if DECL_KW_RE.search(line_before):
                continue
            seg, name = m.group(1), m.group(2)
            if name in RUST_KEYWORDS:
                continue
            named = visible.get(name)
            if not named:
                continue
            aliased = sf.crate_aliases.get(seg, seg)
            if aliased in self.by_name:
                found = [f for f in named if not f.owner and f.crate == aliased and f.target == "lib"]
            elif seg == "crate":
                free = [f for f in named if not f.owner and f.crate == caller.crate]
                roots = [f for f in free if PurePosixPath(f.file).name in ("lib.rs", "main.rs")]
                found = roots if len(roots) == 1 else self._nearest(caller, free)
            else:
                found = [
                    f
                    for f in named
                    if not f.owner and f.crate == caller.crate and PurePosixPath(f.file).stem == seg
                ]
            if len(found) == 1:
                self._add(caller, found[0])
        for m in MAP_CALLBACK_RE.finditer(sf.clean, start, end):
            name = m.group(1) or m.group(2)
            for callee in self._nearest(caller, [f for f in visible.get(name, ()) if not f.owner]):
                self._add(caller, callee)
        if "CARGO_BIN_EXE_" in sf.text:
            for m in BIN_ENV_RE.finditer(sf.text, start, end):
                if not (
                    m.start() > 0
                    and sf.clean[m.start() - 1] == '"'
                    and m.end() < len(sf.clean)
                    and sf.clean[m.end()] == '"'
                ):
                    continue
                for crate in self.crates:
                    for bin_name, path in crate.bins:
                        if bin_name == m.group(1):
                            for fn in self.fns:
                                if fn.file == path and fn.qual == "main":
                                    self._add(caller, fn, f"spawns `{bin_name}`")

    def _resolve_system(self, sf: SourceFile, reg: Fn, path: str) -> Fn | None:
        if "::" in path:
            parent, _, name = path.rpartition("::")
            seg = parent.rpartition("::")[2]
            aliased = sf.crate_aliases.get(seg, seg)
            if aliased in self.by_name and aliased in self.closure[sf.crate]:
                found = [f for f in self._prod_by_crate_name.get((aliased, name), ()) if f.target == "lib"]
            elif seg == "crate":
                same = self._prod_by_crate_name.get((sf.crate, name), [])
                roots = [f for f in same if PurePosixPath(f.file).name in ("main.rs", "lib.rs")]
                found = roots if len(roots) == 1 else self._nearest(reg, same)
            else:
                same = self._prod_by_crate_name.get((sf.crate, name), [])
                stem = [f for f in same if PurePosixPath(f.file).stem == seg]
                found = stem if len(stem) == 1 else self._nearest(reg, same)
        else:
            found = self._nearest(reg, self._prod_by_crate_name.get((sf.crate, path), []))
        return found[0] if len(found) == 1 else None

    def _resolve_schedules(self) -> None:
        registered = []
        seen_regs: set[tuple[str, str, tuple, tuple, int]] = set()
        runners: dict[tuple[str, str], list[Fn]] = {}
        for sf in self.files:
            if sf.test_file or sf.target in ("test", "build", "example"):
                continue
            for m in RUN_SCHEDULE_RE.finditer(sf.clean):
                fn = sf.fn_at(m.start())
                if fn and not fn.test_scope:
                    runners.setdefault((sf.crate, m.group(1)), []).append(fn)
            for m in ADD_SYSTEMS_START_RE.finditer(sf.clean):
                reg = sf.fn_at(m.start())
                if not reg or reg.test_scope:
                    continue
                open_idx = m.end() - 1
                close_idx = match_delim(sf.clean, open_idx, "(", ")")
                split = split_top_level_first(sf.clean[open_idx + 1 : close_idx], ",")
                if not split:
                    continue
                schedule_raw, systems_expr = split
                sched_match = SCHED_LEAF_RE.search(schedule_raw.strip())
                if not sched_match:
                    continue
                schedule = sched_match.group(1)
                cleaned = strip_system_combinators(systems_expr)
                cleaned = strip_generics(cleaned)
                line = sf.line_of(m.start())
                for path in SYS_PATH_RE.findall(cleaned):
                    leaf = path.rpartition("::")[2]
                    if leaf in RUST_KEYWORDS:
                        continue
                    system = self._resolve_system(sf, reg, path)
                    if system:
                        reg_key = (sf.crate, schedule, system.key, reg.key, line)
                        if reg_key not in seen_regs:
                            seen_regs.add(reg_key)
                            registered.append((sf, schedule, reg, system, line))
        for sf, schedule, reg, system, line in registered:
            run_by = runners.get((sf.crate, schedule), [])
            for fn in run_by or [reg]:
                self._add(fn, system, f"schedule `{schedule}`")
            runner = ", ".join(f.label for f in run_by) or "Bevy app runner"
            self.systems.append((sf.crate, schedule, system, reg, line, runner))
        self.systems.sort(key=lambda s: (s[0], s[1], s[2].qual, s[3].file, s[4]))

    def callers(self) -> dict[tuple, list[Fn]]:
        out: dict[tuple, list[Fn]] = {fn.key: [] for fn in self.fns}
        for caller_key, callees in self.edges.items():
            for callee_key, _ in callees:
                out[callee_key].append(self.by_key[caller_key])
        return out

    def reachable(self, root: Fn) -> set[tuple]:
        seen, stack = set(), [root.key]
        while stack:
            key = stack.pop()
            if key not in seen:
                seen.add(key)
                stack += [k for k, _ in self.edges[key]]
        return seen


def cell(text: str) -> str:
    return text.replace("|", "\\|") if text else "-"


def table(header: list[str], rows: list[list[str]]) -> list[str]:
    out = ["| " + " | ".join(header) + " |", "|" + "---|" * len(header)]
    out += ["| " + " | ".join(cell(c) for c in row) + " |" for row in rows]
    return out + [""]


def render(ws: Workspace) -> str:
    out: list[str] = [
        "# Elnath architecture map",
        "",
        "Generated by `tools/generate_architecture_map.py`. Do not edit by hand.",
        "",
        "```sh",
        "python -I -B tools/generate_architecture_map.py          # regenerate",
        "python -I -B tools/generate_architecture_map.py --check  # CI gate, exit 1 if stale",
        "```",
        "",
        "How to read it:",
        "",
        "- Sources are scanned with regular expressions, not compiled. Calls are resolved by name.",
        "- `Type::f(`, `self.f(`, `module::f(`, `alias::f(`, turbofish calls `f::<T>(`, bare `f(`,"
        " `add_plugins(Plugin)` → `Plugin::build`, and single-literal `include_bytes!(concat!(...))`"
        " macros resolve to workspace items visible through the crate dependency graph.",
        "- `x.f(` on any other receiver resolves only when exactly one visible workspace method is"
        " named `f` and `f` is not one of: "
        + ", ".join(f"`{n}`" for n in sorted(AMBIGUOUS_METHODS))
        + ".",
        "- Trait dispatch, dynamic closures and arbitrary macros are not followed. A missing edge is"
        " not proof that a call does not exist.",
        "",
    ]

    # 1. Workspace
    out += ["## 1. Workspace", ""]
    rows = []
    for c in ws.crates:
        kinds = sorted({f.target for f in c.files})
        doc = next((f.doc for f in c.files if f.rel.endswith(("src/lib.rs", "src/main.rs")) and f.doc), "")
        local = [d["name"] for d in c.deps if d["name"] in ws.by_name]
        rows.append(
            [
                f"`{c.name}`",
                f"`{c.dir}`",
                "yes" if c.default_member else "no",
                ", ".join(kinds),
                ", ".join(f"`{d}`" for d in local),
                doc,
            ]
        )
    out += table(["Crate", "Path", "Default member", "Targets", "Workspace deps", "Crate doc"], rows)
    out += ["```mermaid", "graph TD"]
    for c in ws.crates:
        local = [d["name"] for d in c.deps if d["name"] in ws.by_name]
        out += [f"    {c.name} --> {d}" for d in local] or [f"    {c.name}"]
    out += ["```", "", "### Direct dependency pins", ""]
    rows = []
    for c in ws.crates:
        for d in c.deps:
            if d["name"] in ws.by_name:
                continue
            rows.append(
                [
                    f"`{c.name}`",
                    f"`{d['name']}`",
                    f"`{d['version']}`",
                    "on" if d["default_features"] else "off",
                    ", ".join(f"`{f}`" for f in d["features"]),
                ]
            )
    out += table(["Crate", "Dependency", "Version requirement", "Default features", "Features"], rows)

    out += ["### Source files", ""]
    rows = []
    for f in ws.files:
        rows.append(
            [
                f"`{f.rel}`",
                f.crate,
                f.target,
                str(f.text.count("\n") + (not f.text.endswith("\n"))),
                str(sum(not fn.is_test for fn in f.fns)),
                str(sum(fn.is_test for fn in f.fns)),
            ]
        )
    out += table(["File", "Crate", "Target", "Lines", "Functions", "Tests"], rows)

    # 2. Entry points
    out += ["## 2. Entry points", "", "### Binaries", ""]
    mains: list[tuple[str, Fn]] = []
    rows = []
    for c in ws.crates:
        for bin_name, path in c.bins:
            for fn in ws.fns:
                if fn.file == path and fn.qual == "main":
                    mains.append((bin_name, fn))
                    target = f" --bin {bin_name}" if len(c.bins) > 1 else ""
                    rows.append([f"`{bin_name}`", f"`{c.name}`", fn.where, f"`cargo run --locked -p {c.name}{target}`"])
    out += table(["Binary", "Crate", "`main`", "Run"], rows)

    specials = [
        (f, fn)
        for f in ws.files
        if f.target in ("build", "example")
        for fn in f.fns
        if fn.qual == "main"
    ]
    if specials:
        out += ["### Build scripts and examples", ""]
        rows = []
        for f, fn in specials:
            if f.target == "build":
                cmd = f"Cargo build script for `{f.crate}`"
            else:
                ex_name = PurePosixPath(f.rel).stem
                cmd = f"`cargo run --release -p {f.crate} --example {ex_name}`"
            rows.append([f"`{f.rel}`", f"`{f.crate}`", f.target, fn.where, cmd])
        out += table(["File", "Crate", "Kind", "`main`", "Run"], rows)

    out += ["### Bevy systems", ""]
    rows = [
        [f"`{crate}`", f"`{schedule}`", f"{system.label} {system.where}", f"{reg.label} `{reg.file}:{line}`", runner]
        for crate, schedule, system, reg, line, runner in ws.systems
    ]
    out += table(["Crate", "Schedule", "System", "Registered in", "Schedule run by"], rows)

    out += ["### Library surface", ""]
    for c in ws.crates:
        lib = [f for f in c.files if f.target == "lib"]
        if not lib:
            continue
        out += [f"#### `{c.name}`", ""]
        for f in lib:
            out += [f"- Re-export in `{f.rel}`: `pub use {r};`" for r in f.reexports]
        types = [i for f in lib for i in f.items if i.vis == "pub"]
        if types:
            out.append(
                "- Public items: "
                + ", ".join(f"`{i.kind} {i.name}` (`{i.file}:{i.line}`)" for i in sorted(types, key=lambda i: i.name))
            )
        fns = [fn for f in lib for fn in f.fns if fn.vis == "pub" and not fn.test_scope]
        if fns:
            out.append(
                "- Public functions: "
                + ", ".join(f"`{fn.qual}` (`{fn.file}:{fn.line}`)" for fn in sorted(fns, key=lambda fn: fn.qual))
            )
        out.append("")

    # 3. Call paths
    out += ["## 3. Call paths", ""]
    reached: set[tuple] = set()
    for bin_name, main in mains:
        out += [f"### `{bin_name}` from {main.label}", "", "```text"]
        seen: set[tuple] = set()

        def walk(fn: Fn, depth: int, via: str) -> None:
            prefix = "  " * depth + (f"[{via.replace('`', '')}] " if via else "")
            repeat = fn.key in seen
            suffix = "  (expanded above)" if repeat and ws.edges[fn.key] else ""
            out.append(f"{prefix}{fn.crate}::{fn.qual}  {fn.file}:{fn.line}{suffix}")
            if repeat:
                return
            seen.add(fn.key)
            for key, edge_via in ws.edges[fn.key]:
                walk(ws.by_key[key], depth + 1, edge_via)

        walk(main, 0, "")
        reached |= seen
        out += ["```", ""]

    callers = ws.callers()
    out += ["### Function index", ""]
    rows = []
    for fn in sorted((f for f in ws.fns if not f.test_scope), key=lambda f: (f.crate, f.file, f.line)):
        prod = sorted({c.label for c in callers[fn.key] if not c.test_scope})
        prod += sorted(ws.attr_callers.get(fn.key, []))
        tests: dict[str, set[str]] = {}
        for c in callers[fn.key]:
            if c.test_scope:
                tests.setdefault(c.file, set()).add(c.qual)
        test_text = ", ".join(f"`{path}` ({len(names)})" for path, names in sorted(tests.items()))
        rows.append([fn.label, fn.vis or "private", fn.where, ", ".join(prod), test_text])
    out += table(["Function", "Visibility", "Defined", "Production callers", "Test callers (functions)"], rows)

    out += ["### Public functions no binary reaches", ""]
    orphans = [
        fn
        for fn in ws.fns
        if fn.vis == "pub" and not fn.test_scope and fn.target == "lib" and fn.key not in reached
        and fn.key not in ws.attr_callers
    ]
    if orphans:
        for fn in sorted(orphans, key=lambda f: (f.crate, f.qual)):
            tests = sorted({c.file for c in callers[fn.key] if c.test_scope})
            note = "tests only: " + ", ".join(f"`{t}`" for t in tests) if tests else "no resolved caller"
            out.append(f"- {fn.label} {fn.where} ({note})")
    else:
        out.append("None.")
    out.append("")

    # 4. State ownership
    out += ["## 4. State ownership", "", "### ECS resources and components", ""]
    structs = [i for f in ws.files for i in f.items if i.kind in ("struct", "enum")]
    res_setup: dict[tuple[str, str], set[str]] = {}
    res_readers: dict[tuple[str, str], set[str]] = {}
    res_writers: dict[tuple[str, str], set[str]] = {}
    for c in ws.crates:
        for f in c.files:
            if f.test_file or f.target in ("test", "build", "example"):
                continue
            for m in RESOURCE_SETUP_RE.finditer(f.clean):
                fn = f.fn_at(m.start())
                if fn and not fn.test_scope:
                    res_setup.setdefault((c.name, m.group(1)), set()).add(fn.label)
            for fn in f.fns:
                if fn.test_scope:
                    continue
                for access, name in RESOURCE_PARAM_RE.findall(fn.signature):
                    (res_writers if access == "ResMut" else res_readers).setdefault(
                        (c.name, name), set()
                    ).add(fn.label)
    rows = []
    for item in sorted(structs, key=lambda i: (i.crate, i.name)):
        kinds = [k for k in ("Resource", "Component") if k in item.derives]
        if not kinds:
            continue
        key = (item.crate, item.name)
        rows.append(
            [
                f"`{item.crate}::{item.name}`",
                ", ".join(kinds),
                f"`{item.file}:{item.line}`",
                ", ".join(sorted(res_setup.get(key, ()))),
                ", ".join(sorted(res_readers.get(key, ()))),
                ", ".join(sorted(res_writers.get(key, ()))),
            ]
        )
    out += table(["Type", "Kind", "Defined", "Inserted or initialised in", "Read by (`Res`)", "Written by (`ResMut`)"], rows)

    out += ["### Types with mutating methods", ""]
    mutators_by_type: dict[tuple[str, str], list[str]] = {}
    for fn in ws.fns:
        if fn.owner and not fn.test_scope and "&mut self" in fn.signature:
            mutators_by_type.setdefault((fn.crate, fn.owner), []).append(fn.name)
    holders_by_ident: dict[str, list[tuple[str, str]]] = {}
    for other in structs:
        for name, type_text in other.fields:
            entry = (other.crate, f"`{other.crate}::{other.name}.{name}`")
            for tok in set(IDENT_WORD_RE.findall(type_text)):
                holders_by_ident.setdefault(tok, []).append(entry)
    rows = []
    for item in sorted(structs, key=lambda i: (i.crate, i.name)):
        mutators = sorted(mutators_by_type.get((item.crate, item.name), ()))
        if not mutators:
            continue
        holders = sorted(
            label
            for other_crate, label in holders_by_ident.get(item.name, ())
            if item.crate in ws.closure[other_crate]
        )
        rows.append(
            [
                f"`{item.crate}::{item.name}`",
                f"`{item.file}:{item.line}`",
                ", ".join(f"`{n}: {t}`" for n, t in item.fields),
                ", ".join(f"`{m}`" for m in mutators),
                ", ".join(holders),
            ]
        )
    out += table(["Type", "Defined", "Fields", "`&mut self` methods", "Held in"], rows)

    out += ["### Embedded content and I/O", ""]
    rows = []
    for f in ws.files:
        if f.target == "test" or f.test_file:
            continue
        for m in INCLUDE_RE.finditer(f.text):
            if not f.clean.startswith("include_", m.start()):
                continue
            resolved = normalize_posix(PurePosixPath(f.rel).parent / m.group(1))
            rows.append(["embedded content", f"`{resolved}`", f"`{f.rel}:{f.line_of(m.start())}`", "compile time"])
        macro_templates: list[tuple[str, int, int, list[tuple[str, str]]]] = []
        for m in MACRO_RULES_RE.finditer(f.clean):
            m_name = m.group(1)
            open_idx = m.end() - 1
            close_idx = match_brace(f.clean, open_idx)
            body = f.text[open_idx : close_idx + 1]
            templates = [
                (cm.group(1), cm.group(3))
                for cm in CONCAT_INCLUDE_RE.finditer(body)
                if f.clean.startswith("include_", open_idx + cm.start())
            ]
            if templates:
                macro_templates.append((m_name, m.start(), close_idx, templates))
        for m_name, def_start, def_end, templates in macro_templates:
            inv_re = re.compile(rf"\b{re.escape(m_name)}!\(\s*\"([^\"]+)\"")
            for inv in inv_re.finditer(f.text):
                if def_start <= inv.start() <= def_end:
                    continue
                if not f.clean.startswith(m_name, inv.start()):
                    continue
                arg = inv.group(1)
                loc = f"`{f.rel}:{f.line_of(inv.start())}`"
                for prefix, suffix in templates:
                    resolved = normalize_posix(PurePosixPath(f.rel).parent / f"{prefix}{arg}{suffix}")
                    rows.append(["embedded content", f"`{resolved}`", loc, "compile time"])
        for kind, pattern in IO_MARKERS:
            for m in pattern.finditer(f.clean):
                fn = f.fn_at(m.start())
                if fn and fn.test_scope:
                    continue
                rows.append([kind, fn.label if fn else "-", f"`{f.rel}:{f.line_of(m.start())}`", "run time"])
    out += table(["Kind", "Path or function", "Location", "When"], sorted(rows))

    # 5. Tests
    out += ["## 5. Tests", ""]
    tests = [fn for fn in ws.fns if fn.is_test]
    summary: dict[tuple[str, str, str], int] = {}
    for fn in tests:
        key = fn.crate, fn.file, fn.target
        summary[key] = summary.get(key, 0) + 1
    rows = [
        [f"`{crate}`", f"`{path}`", "integration" if target == "test" else "unit", str(count), f"`cargo test --locked -p {crate}`"]
        for (crate, path, target), count in sorted(summary.items())
    ]
    out += table(["Crate", "File", "Kind", "Tests", "Run"], rows)
    out += [f"Total test functions: {len(tests)}.", ""]
    untested = [c.name for c in ws.crates if not any(fn.crate == c.name for fn in tests)]
    out += ["Crates with no test functions: " + (", ".join(f"`{n}`" for n in untested) or "none") + ".", ""]
    main_keys = {main.key: name for name, main in mains}
    spawned_by_fn: dict[tuple, list[str]] = {}
    for main_key, bin_name in sorted(main_keys.items(), key=lambda kv: kv[1]):
        seen_rev: set[tuple] = {main_key}
        queue = deque([main_key])
        while queue:
            cur = queue.popleft()
            spawned_by_fn.setdefault(cur, []).append(bin_name)
            for caller in callers[cur]:
                if caller.key not in seen_rev:
                    seen_rev.add(caller.key)
                    queue.append(caller.key)
    rows = []
    for fn in sorted(tests, key=lambda f: (f.file, f.line)):
        spawned = spawned_by_fn.get(fn.key, ())
        direct = sorted({ws.by_key[k].qual for k, via in ws.edges[fn.key] if not via and not ws.by_key[k].test_scope})
        rows.append(
            [f"`{fn.name}`", fn.where, ", ".join(f"`{s}`" for s in spawned), ", ".join(f"`{d}`" for d in direct)]
        )
    out += table(["Test", "Location", "Binaries spawned", "Workspace functions called directly"], rows)
    return "\n".join(out).rstrip("\n") + "\n"


def generate(root: Path = ROOT) -> str:
    return render(Workspace(load_workspace(root)))


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="exit 1 if the map on disk is stale")
    parser.add_argument("--root", type=Path, default=ROOT, help="workspace root")
    parser.add_argument("--output", type=Path, help=f"map path (default: <root>/{DEFAULT_OUTPUT})")
    args = parser.parse_args(argv)
    root = args.root.resolve()
    output = args.output or root / DEFAULT_OUTPUT
    expected = generate(root)
    if not args.check:
        output.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(
            prefix=f".{output.name}.",
            suffix=".tmp",
            dir=output.parent,
        )
        tmp_path = Path(tmp_name)
        try:
            with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as handle:
                handle.write(expected)
            os.replace(tmp_path, output)
        except BaseException:
            try:
                tmp_path.unlink(missing_ok=True)
            except OSError:
                pass
            raise
        print(f"wrote {output}")
        return 0
    actual = output.read_text(encoding="utf-8").replace("\r\n", "\n") if output.is_file() else ""
    if actual == expected:
        print(f"{output} is current")
        return 0
    diff = list(
        difflib.unified_diff(actual.splitlines(), expected.splitlines(), "on disk", "generated", lineterm="", n=1)
    )
    for line in diff[:MAX_DIFF_LINES]:
        print(line, file=sys.stderr)
    if len(diff) > MAX_DIFF_LINES:
        print(f"... {len(diff) - MAX_DIFF_LINES} more diff lines", file=sys.stderr)
    print(f"{output} is stale. Run: python -I -B tools/generate_architecture_map.py", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
