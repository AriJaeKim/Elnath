#!/usr/bin/env python3
"""Static linter for Elnath WGSL and WESL shaders.

Standard library only. Inspects shaders for WGSL/WESL hazards without invoking
Cargo or a GPU driver:

1. discard-uniformity: uniformity-sensitive calls (`textureSample`, `dpdx`,
   `dpdy`, `fwidth`, and variants) appearing after `discard;` inside the same
   function scope when not in a compile-time mutually exclusive `@if` branch.
2. prepass-import-guard: unguarded `screen_space_ambient_occlusion_texture` or
   `contact_shadows*` imports, or imports in prepass-capable shaders missing a
   `!PREPASS_PIPELINE` guard.
3. smoothstep-constant-order: `smoothstep(a, b, x)` calls where constant `a >= b`
   (indeterminate/NaN in WGSL).
4. duplicate-binding: duplicate `@binding(n)` within the same `@group(g)` outside
   mutually exclusive `@if` / `@elif` / `@else` guards.

Usage:
    python -I -B tools/audit_shaders.py
    python -I -B tools/audit_shaders.py --json
    python -I -B tools/audit_shaders.py --strict path/to/shader.wesl
"""

from __future__ import annotations

import argparse
import bisect
from dataclasses import dataclass
import json
import math
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parent.parent
DEFAULT_SHADER_DIR = ROOT / "crates" / "elnath_client" / "src"
SHADER_SUFFIXES = frozenset({".wgsl", ".wesl"})

# WGSL built-ins that require uniform control flow (implicit derivatives).
UNIFORMITY_CALLS = frozenset({
    "textureSample",
    "textureSampleBias",
    "textureSampleCompare",
    "dpdx",
    "dpdxCoarse",
    "dpdxFine",
    "dpdy",
    "dpdyCoarse",
    "dpdyFine",
    "fwidth",
    "fwidthCoarse",
    "fwidthFine",
})

UNIFORMITY_CALL_RE = re.compile(
    r"(?<!\.)\b(" + "|".join(sorted(UNIFORMITY_CALLS)) + r")\s*\("
)
TEXTURE_SAMPLE_ANY_RE = re.compile(r"(?<!\.)\b(textureSample\w*)\s*\(")
SMOOTHSTEP_RE = re.compile(r"(?<!\.)\bsmoothstep\s*\(")
DISCARD_RE = re.compile(r"\bdiscard\s*;")
PREPASS_MARKER_RE = re.compile(
    r"\b(?:PREPASS_PIPELINE|PREPASS_FRAGMENT)\b|\bbevy_pbr::prepass\b"
)
SSAO_IMPORT_RE = re.compile(r"\bscreen_space_ambient_occlusion_texture\b")
CONTACT_SHADOWS_IMPORT_RE = re.compile(r"\b(contact_shadows\w*)\b")
IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
INT_SUFFIX_RE = re.compile(r"^(-?(?:0[xX][0-9a-fA-F]+|\d+))[uUiI]?$")
FLOAT_LIT_RE = re.compile(
    r"^(?:\d+\.\d*|\.\d+|\d+(?:[eE][+-]?\d+))(?:[eE][+-]?\d+)?[fFhH]?$"
)
MAX_SAT_VARS = 12


# ---------------------------------------------------------------------------
# Boolean expression AST and exact SAT evaluator for WESL @if / @elif / @else
# ---------------------------------------------------------------------------

class BoolExpr:
    """Base node for WESL conditional compilation boolean expressions."""


@dataclass(frozen=True)
class BoolConst(BoolExpr):
    value: bool


@dataclass(frozen=True)
class BoolVar(BoolExpr):
    name: str


@dataclass(frozen=True)
class BoolNot(BoolExpr):
    operand: BoolExpr


@dataclass(frozen=True)
class BoolAnd(BoolExpr):
    operands: tuple[BoolExpr, ...]


@dataclass(frozen=True)
class BoolOr(BoolExpr):
    operands: tuple[BoolExpr, ...]


TRUE_EXPR = BoolConst(True)
FALSE_EXPR = BoolConst(False)


def bool_not(expr: BoolExpr) -> BoolExpr:
    if isinstance(expr, BoolConst):
        return BoolConst(not expr.value)
    if isinstance(expr, BoolNot):
        return expr.operand
    return BoolNot(expr)


def bool_and(*exprs: BoolExpr) -> BoolExpr:
    flat: list[BoolExpr] = []
    for expr in exprs:
        if isinstance(expr, BoolConst):
            if not expr.value:
                return FALSE_EXPR
            continue
        if isinstance(expr, BoolAnd):
            flat.extend(expr.operands)
        else:
            flat.append(expr)
    if not flat:
        return TRUE_EXPR
    if len(flat) == 1:
        return flat[0]
    return BoolAnd(tuple(flat))


def bool_or(*exprs: BoolExpr) -> BoolExpr:
    flat: list[BoolExpr] = []
    for expr in exprs:
        if isinstance(expr, BoolConst):
            if expr.value:
                return TRUE_EXPR
            continue
        if isinstance(expr, BoolOr):
            flat.extend(expr.operands)
        else:
            flat.append(expr)
    if not flat:
        return FALSE_EXPR
    if len(flat) == 1:
        return flat[0]
    return BoolOr(tuple(flat))


BOOL_TOKEN_RE = re.compile(r"\s*(?:(\|\||&&|[!()])|([A-Za-z_][A-Za-z0-9_:]*)|(\S))")


def parse_bool_expr(text: str) -> BoolExpr:
    """Parse a WESL `@if(...)` condition into a BoolExpr AST."""
    tokens: list[str] = []
    pos = 0
    while pos < len(text):
        match = BOOL_TOKEN_RE.match(text, pos)
        if not match:
            break
        pos = match.end()
        tok = match.group(1) or match.group(2) or match.group(3)
        if tok:
            tokens.append(tok)

    idx = 0

    def parse_or() -> BoolExpr:
        nonlocal idx
        parts = [parse_and()]
        while idx < len(tokens) and tokens[idx] == "||":
            idx += 1
            parts.append(parse_and())
        return bool_or(*parts)

    def parse_and() -> BoolExpr:
        nonlocal idx
        parts = [parse_unary()]
        while idx < len(tokens) and tokens[idx] == "&&":
            idx += 1
            parts.append(parse_unary())
        return bool_and(*parts)

    def parse_unary() -> BoolExpr:
        nonlocal idx
        if idx >= len(tokens):
            raise ValueError("unexpected end of condition")
        tok = tokens[idx]
        if tok == "!":
            idx += 1
            return bool_not(parse_unary())
        if tok == "(":
            idx += 1
            inner = parse_or()
            if idx >= len(tokens) or tokens[idx] != ")":
                raise ValueError("unclosed parenthesis")
            idx += 1
            return inner
        if tok in {"true", "TRUE"}:
            idx += 1
            return TRUE_EXPR
        if tok in {"false", "FALSE"}:
            idx += 1
            return FALSE_EXPR
        if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_:]*", tok):
            idx += 1
            return BoolVar(tok)
        raise ValueError(f"unexpected token {tok!r}")

    try:
        expr = parse_or()
        if idx != len(tokens):
            raise ValueError("trailing tokens")
        return expr
    except ValueError:
        cleaned = " ".join(text.split())
        return BoolVar(cleaned) if cleaned else TRUE_EXPR


def collect_vars(expr: BoolExpr, out: set[str] | None = None) -> set[str]:
    if out is None:
        out = set()
    if isinstance(expr, BoolVar):
        out.add(expr.name)
    elif isinstance(expr, BoolNot):
        collect_vars(expr.operand, out)
    elif isinstance(expr, (BoolAnd, BoolOr)):
        for op in expr.operands:
            collect_vars(op, out)
    return out


def eval_bool(expr: BoolExpr, env: dict[str, bool]) -> bool:
    if isinstance(expr, BoolConst):
        return expr.value
    if isinstance(expr, BoolVar):
        return env[expr.name]
    if isinstance(expr, BoolNot):
        return not eval_bool(expr.operand, env)
    if isinstance(expr, BoolAnd):
        return all(eval_bool(op, env) for op in expr.operands)
    if isinstance(expr, BoolOr):
        return any(eval_bool(op, env) for op in expr.operands)
    return True


def _direct_literals(expr: BoolExpr) -> tuple[set[str], set[str]]:
    """Extract top-level positive and negative unit literals from a conjunction."""
    pos: set[str] = set()
    neg: set[str] = set()
    stack = [expr]
    while stack:
        cur = stack.pop()
        if isinstance(cur, BoolAnd):
            stack.extend(cur.operands)
        elif isinstance(cur, BoolVar):
            pos.add(cur.name)
        elif isinstance(cur, BoolNot) and isinstance(cur.operand, BoolVar):
            neg.add(cur.operand.name)
    return pos, neg


def is_satisfiable(expr: BoolExpr, fixed: dict[str, bool] | None = None) -> bool:
    """Return True if `expr` can evaluate to True under optional fixed bindings."""
    fixed_map = dict(fixed or {})
    if isinstance(expr, BoolConst):
        return expr.value
    variables = sorted(collect_vars(expr) - fixed_map.keys())
    if len(variables) > MAX_SAT_VARS:
        # Conservative fallback when condition has many variables: check direct
        # unit contradictions, otherwise treat as satisfiable.
        pos, neg = _direct_literals(expr)
        if pos & neg:
            return False
        for name, val in fixed_map.items():
            if val and name in neg:
                return False
            if not val and name in pos:
                return False
        return True
    count = len(variables)
    env = dict(fixed_map)
    for mask in range(1 << count):
        for bit, name in enumerate(variables):
            env[name] = bool((mask >> bit) & 1)
        if eval_bool(expr, env):
            return True
    return False


def are_mutually_exclusive(a: BoolExpr, b: BoolExpr) -> bool:
    """Return True when two WESL guards cannot both be active simultaneously."""
    return not is_satisfiable(bool_and(a, b))


def implies_true(guard: BoolExpr, flag: str) -> bool:
    """Return True if `guard` being active guarantees `flag == True`."""
    return not is_satisfiable(guard, fixed={flag: False})


def implies_false(guard: BoolExpr, flag: str) -> bool:
    """Return True if `guard` being active guarantees `flag == False`."""
    return not is_satisfiable(guard, fixed={flag: True})


def format_guard(expr: BoolExpr) -> str:
    if isinstance(expr, BoolConst):
        return "unconditional" if expr.value else "false"
    if isinstance(expr, BoolVar):
        return expr.name
    if isinstance(expr, BoolNot):
        inner = expr.operand
        if isinstance(inner, (BoolVar, BoolConst)):
            return f"!{format_guard(inner)}"
        return f"!({format_guard(inner)})"
    if isinstance(expr, BoolAnd):
        parts = [
            f"({format_guard(op)})" if isinstance(op, BoolOr) else format_guard(op)
            for op in expr.operands
        ]
        return " && ".join(parts)
    if isinstance(expr, BoolOr):
        return " || ".join(format_guard(op) for op in expr.operands)
    return str(expr)


# ---------------------------------------------------------------------------
# Comment stripping and delimiter helpers
# ---------------------------------------------------------------------------

def strip_comments(src: str) -> str:
    """Replace // and nested /* ... */ comments with spaces, preserving newlines."""
    out = list(src)
    n = len(src)
    i = 0
    while i < n:
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            for k in range(i, j):
                out[k] = " "
            i = j
        elif src.startswith("/*", i):
            depth = 1
            j = i + 2
            while j < n and depth > 0:
                if src.startswith("/*", j):
                    depth += 1
                    j += 2
                elif src.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            for k in range(i, j):
                if out[k] != "\n":
                    out[k] = " "
            i = j
        else:
            i += 1
    return "".join(out)


def build_line_starts(src: str) -> list[int]:
    starts = [0]
    pos = 0
    while True:
        nl = src.find("\n", pos)
        if nl < 0:
            break
        starts.append(nl + 1)
        pos = nl + 1
    return starts


def offset_to_line(line_starts: list[int], offset: int) -> int:
    return bisect.bisect_right(line_starts, offset)


def skip_ws(clean: str, pos: int, end: int) -> int:
    while pos < end and clean[pos].isspace():
        pos += 1
    return pos


def match_delim(clean: str, open_idx: int, end: int, open_ch: str, close_ch: str) -> int:
    """Return index of matching `close_ch`, or `end - 1` if unclosed."""
    depth = 0
    for k in range(open_idx, end):
        ch = clean[k]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return k
    return end - 1


def split_top_level_args(text: str) -> list[str]:
    """Split a comma-separated argument list while respecting (), [] and <>."""
    args: list[str] = []
    depth_paren = 0
    depth_brack = 0
    depth_brace = 0
    start = 0
    for i, ch in enumerate(text):
        if ch == "(":
            depth_paren += 1
        elif ch == ")":
            depth_paren = max(0, depth_paren - 1)
        elif ch == "[":
            depth_brack += 1
        elif ch == "]":
            depth_brack = max(0, depth_brack - 1)
        elif ch == "{":
            depth_brace += 1
        elif ch == "}":
            depth_brace = max(0, depth_brace - 1)
        elif ch == "," and depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
            args.append(text[start:i].strip())
            start = i + 1
    tail = text[start:].strip()
    if tail or args:
        args.append(tail)
    return args


# ---------------------------------------------------------------------------
# Constant arithmetic / vector expression evaluator (for smoothstep & bindings)
# ---------------------------------------------------------------------------

ConstValue = float | tuple[float, ...]


CONST_DECL_RE = re.compile(
    r"\bconst\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?::\s*[^=]+)?=\s*([^;]+);"
)


def _eval_const_expr(expr: str, constants: dict[str, ConstValue]) -> ConstValue | None:
    """Safely evaluate WGSL constant scalar/vector arithmetic expressions."""
    tokens = _tokenize_arith(expr)
    if not tokens:
        return None
    idx = 0

    def parse_add() -> ConstValue | None:
        nonlocal idx
        left = parse_mul()
        if left is None:
            return None
        while idx < len(tokens) and tokens[idx] in {"+", "-"}:
            op = tokens[idx]
            idx += 1
            right = parse_mul()
            if right is None:
                return None
            left = _apply_binop(op, left, right)
            if left is None:
                return None
        return left

    def parse_mul() -> ConstValue | None:
        nonlocal idx
        left = parse_unary()
        if left is None:
            return None
        while idx < len(tokens) and tokens[idx] in {"*", "/"}:
            op = tokens[idx]
            idx += 1
            right = parse_unary()
            if right is None:
                return None
            left = _apply_binop(op, left, right)
            if left is None:
                return None
        return left

    def parse_unary() -> ConstValue | None:
        nonlocal idx
        if idx >= len(tokens):
            return None
        tok = tokens[idx]
        if tok == "+":
            idx += 1
            return parse_unary()
        if tok == "-":
            idx += 1
            val = parse_unary()
            if val is None:
                return None
            if isinstance(val, tuple):
                return tuple(-c for c in val)
            return -val
        return parse_primary()

    def parse_primary() -> ConstValue | None:
        nonlocal idx
        if idx >= len(tokens):
            return None
        tok = tokens[idx]
        if tok == "(":
            idx += 1
            val = parse_add()
            if val is None or idx >= len(tokens) or tokens[idx] != ")":
                return None
            idx += 1
            return val
        # Numeric literal
        num = _parse_numeric_literal(tok)
        if num is not None:
            idx += 1
            return num
        # Scalar casts f32(x), f16(x), i32(x), u32(x)
        if tok in {"f32", "f16", "i32", "u32"} and idx + 1 < len(tokens) and tokens[idx + 1] == "(":
            idx += 2
            val = parse_add()
            if val is None or isinstance(val, tuple) or idx >= len(tokens) or tokens[idx] != ")":
                return None
            idx += 1
            return float(val)
        # Vector constructor vec2/vec3/vec4 with optional <T>
        vec_match = re.fullmatch(r"vec([234])([fhiu])?", tok)
        if vec_match:
            arity = int(vec_match.group(1))
            idx += 1
            # Skip optional <type>
            if idx < len(tokens) and tokens[idx] == "<":
                idx += 1
                while idx < len(tokens) and tokens[idx] != ">":
                    idx += 1
                if idx >= len(tokens):
                    return None
                idx += 1
            if idx >= len(tokens) or tokens[idx] != "(":
                return None
            idx += 1
            components: list[float] = []
            if idx < len(tokens) and tokens[idx] == ")":
                idx += 1
                return tuple(0.0 for _ in range(arity))
            while True:
                part = parse_add()
                if part is None:
                    return None
                if isinstance(part, tuple):
                    components.extend(part)
                else:
                    components.append(part)
                if idx < len(tokens) and tokens[idx] == ",":
                    idx += 1
                    continue
                if idx < len(tokens) and tokens[idx] == ")":
                    idx += 1
                    break
                return None
            if len(components) == 1:
                return tuple(components[0] for _ in range(arity))
            if len(components) == arity:
                return tuple(components)
            return None
        # Named constant reference
        if tok in constants:
            idx += 1
            val = constants[tok]
            # Handle simple swizzle like CONST.x / CONST.y / CONST.z / CONST.w
            if (
                isinstance(val, tuple)
                and idx + 1 < len(tokens)
                and tokens[idx] == "."
            ):
                swizzle = tokens[idx + 1]
                axes = {"x": 0, "y": 1, "z": 2, "w": 3, "r": 0, "g": 1, "b": 2, "a": 3}
                if all(ch in axes and axes[ch] < len(val) for ch in swizzle):
                    idx += 2
                    if len(swizzle) == 1:
                        return val[axes[swizzle]]
                    return tuple(val[axes[ch]] for ch in swizzle)
            return val
        return None

    result = parse_add()
    if result is None or idx != len(tokens):
        return None
    if isinstance(result, tuple):
        if not all(math.isfinite(c) for c in result):
            return None
    elif not math.isfinite(result):
        return None
    return result


ARITH_TOKEN_RE = re.compile(
    r"\s*(?:"
    r"(0[xX][0-9a-fA-F]+[uUiI]?)"
    r"|((?:\d+\.\d*|\.\d+)(?:[eE][+-]?\d+)?[fFhH]?)"
    r"|(\d+[eE][+-]?\d+[fFhH]?)"
    r"|(\d+[uUiIfFhH]?)"
    r"|([A-Za-z_][A-Za-z0-9_]*)"
    r"|([+\-*/(),<>.])"
    r"|(\S)"
    r")"
)


def _tokenize_arith(text: str) -> list[str] | None:
    tokens: list[str] = []
    pos = 0
    while pos < len(text):
        match = ARITH_TOKEN_RE.match(text, pos)
        if not match:
            break
        pos = match.end()
        if match.group(7):
            return None
        tok = next(g for g in match.groups()[:6] if g is not None)
        tokens.append(tok)
    return tokens


def _parse_numeric_literal(tok: str) -> float | None:
    if FLOAT_LIT_RE.fullmatch(tok):
        stripped = tok.rstrip("fFhH")
        try:
            return float(stripped)
        except ValueError:
            return None
    int_match = INT_SUFFIX_RE.fullmatch(tok)
    if int_match:
        raw = int_match.group(1)
        try:
            return float(int(raw, 0))
        except ValueError:
            return None
    return None


def _apply_binop(op: str, a: ConstValue, b: ConstValue) -> ConstValue | None:
    if isinstance(a, tuple) and isinstance(b, tuple):
        if len(a) != len(b):
            return None
        out = []
        for x, y in zip(a, b):
            v = _scalar_binop(op, x, y)
            if v is None:
                return None
            out.append(v)
        return tuple(out)
    if isinstance(a, tuple) and not isinstance(b, tuple):
        out = []
        for x in a:
            v = _scalar_binop(op, x, b)
            if v is None:
                return None
            out.append(v)
        return tuple(out)
    if not isinstance(a, tuple) and isinstance(b, tuple):
        out = []
        for y in b:
            v = _scalar_binop(op, a, y)
            if v is None:
                return None
            out.append(v)
        return tuple(out)
    assert not isinstance(a, tuple) and not isinstance(b, tuple)
    return _scalar_binop(op, a, b)


def _scalar_binop(op: str, a: float, b: float) -> float | None:
    if op == "+":
        return a + b
    if op == "-":
        return a - b
    if op == "*":
        return a * b
    if op == "/":
        if b == 0.0:
            return None
        return a / b
    return None


def collect_file_constants(clean: str) -> dict[str, ConstValue]:
    """Collect unambiguous scalar/vector `const` definitions in declaration order."""
    constants: dict[str, ConstValue] = {}
    seen: set[str] = set()
    ambiguous: set[str] = set()
    for match in CONST_DECL_RE.finditer(clean):
        name = match.group(1)
        if name in seen:
            ambiguous.add(name)
            constants.pop(name, None)
            continue
        seen.add(name)
        expr = match.group(2).strip()
        val = _eval_const_expr(expr, constants)
        if val is not None:
            constants[name] = val
    for name in ambiguous:
        constants.pop(name, None)
    return constants


# ---------------------------------------------------------------------------
# Parsed shader items and WESL guard-aware scanner
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class ImportItem:
    line: int
    text: str
    guard: BoolExpr


@dataclass(frozen=True)
class BindingItem:
    line: int
    group: str
    binding: str
    var_name: str
    guard: BoolExpr


@dataclass(frozen=True)
class FunctionItem:
    name: str
    stage: str | None  # "vertex", "fragment", "compute", or None
    line: int
    body_start: int
    body_end: int
    guard: BoolExpr


@dataclass(frozen=True)
class Finding:
    rule: str
    severity: str  # "error" or "warning"
    line: int
    message: str

    def to_dict(self) -> dict[str, object]:
        return {
            "rule": self.rule,
            "severity": self.severity,
            "line": self.line,
            "message": self.message,
        }


def _normalize_group(raw: str) -> str:
    compact = re.sub(r"\s+", "", raw)
    int_match = INT_SUFFIX_RE.fullmatch(compact)
    if int_match:
        try:
            return str(int(int_match.group(1), 0))
        except ValueError:
            pass
    return compact


def _normalize_binding(raw: str, constants: dict[str, ConstValue]) -> str:
    compact = re.sub(r"\s+", "", raw)
    int_match = INT_SUFFIX_RE.fullmatch(compact)
    if int_match:
        try:
            return str(int(int_match.group(1), 0))
        except ValueError:
            pass
    val = _eval_const_expr(compact, constants)
    if isinstance(val, float) and val.is_integer():
        return str(int(val))
    return compact


def _read_attr_args(clean: str, pos: int, end: int) -> tuple[str | None, int]:
    """If '(' follows optional whitespace at pos, return (inner_text, after_paren)."""
    ws_pos = skip_ws(clean, pos, end)
    if ws_pos < end and clean[ws_pos] == "(":
        close = match_delim(clean, ws_pos, end, "(", ")")
        return clean[ws_pos + 1:close], close + 1
    return None, pos


def _scan_module(
    clean: str,
    start: int,
    end: int,
    scope_guard: BoolExpr,
    line_starts: list[int],
    constants: dict[str, ConstValue],
    imports: list[ImportItem],
    bindings: list[BindingItem],
    functions: list[FunctionItem],
) -> None:
    """Walk top-level WGSL/WESL declarations while tracking @if/@elif/@else guards."""
    pos = start
    branch_chain: list[BoolExpr] = []

    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            branch_chain = []
            continue

        # Collect leading attributes (@if, @elif, @else, @group, @binding, @vertex, ...)
        cond_expr: BoolExpr | None = None
        cond_kind: str | None = None
        raw_if_conds: list[BoolExpr] = []
        group_arg: str | None = None
        binding_arg: str | None = None
        binding_line: int | None = None
        stage: str | None = None
        item_start = pos

        while pos < end and clean[pos] == "@":
            attr_start = pos
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            attr_name = ident_match.group(0)
            after_name = ident_match.end()
            args, next_pos = _read_attr_args(clean, after_name, end)

            if attr_name == "if" and args is not None:
                parsed = parse_bool_expr(args)
                raw_if_conds.append(parsed)
                cond_expr = bool_and(cond_expr, parsed) if cond_expr is not None else parsed
                cond_kind = "if"
            elif attr_name == "elif" and args is not None:
                parsed = parse_bool_expr(args)
                neg_prior = bool_not(bool_or(*branch_chain)) if branch_chain else TRUE_EXPR
                eff = bool_and(neg_prior, parsed)
                raw_if_conds = [parsed]
                cond_expr = eff
                cond_kind = "elif"
            elif attr_name == "else":
                neg_prior = bool_not(bool_or(*branch_chain)) if branch_chain else TRUE_EXPR
                raw_if_conds = []
                cond_expr = neg_prior
                cond_kind = "else"
            elif attr_name == "group" and args is not None:
                group_arg = _normalize_group(args)
            elif attr_name == "binding" and args is not None:
                binding_arg = _normalize_binding(args, constants)
                binding_line = offset_to_line(line_starts, attr_start)
            elif attr_name in {"vertex", "fragment", "compute"}:
                stage = attr_name

            pos = skip_ws(clean, next_pos, end)

        effective_guard = (
            bool_and(scope_guard, cond_expr) if cond_expr is not None else scope_guard
        )

        # Update branch chain for the NEXT sibling at this scope level.
        def update_chain() -> None:
            nonlocal branch_chain
            if cond_kind == "if":
                branch_chain = [bool_and(*raw_if_conds)] if raw_if_conds else []
            elif cond_kind == "elif":
                if raw_if_conds:
                    branch_chain = [*branch_chain, raw_if_conds[0]]
            elif cond_kind == "else":
                branch_chain = []
            else:
                branch_chain = []

        if pos >= end:
            break

        # Block-scoped @if(...) { ... } / @elif(...) { ... } / @else { ... }
        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            _scan_module(
                clean,
                pos + 1,
                close,
                effective_guard,
                line_starts,
                constants,
                imports,
                bindings,
                functions,
            )
            update_chain()
            pos = close + 1
            continue

        kw_match = IDENT_RE.match(clean, pos)
        kw = kw_match.group(0) if kw_match else ""

        if kw == "import":
            # Scan to terminating ';' (import paths can contain nested `{ ... }`).
            semi = _find_statement_end(clean, pos, end)
            imports.append(
                ImportItem(
                    line=offset_to_line(line_starts, pos),
                    text=clean[pos:semi],
                    guard=effective_guard,
                )
            )
            update_chain()
            pos = semi + 1
            continue

        if kw == "fn":
            fn_line = offset_to_line(line_starts, pos)
            name_pos = skip_ws(clean, kw_match.end(), end)
            name_match = IDENT_RE.match(clean, name_pos)
            fn_name = name_match.group(0) if name_match else "<anonymous>"
            body_open = _find_fn_body_open(clean, name_pos, end)
            if body_open is not None:
                body_close = match_delim(clean, body_open, end, "{", "}")
                functions.append(
                    FunctionItem(
                        name=fn_name,
                        stage=stage,
                        line=fn_line,
                        body_start=body_open + 1,
                        body_end=body_close,
                        guard=effective_guard,
                    )
                )
                update_chain()
                pos = body_close + 1
                continue

        if kw in {"struct", "const_assert"}:
            if kw == "struct":
                brace = clean.find("{", pos, end)
                if brace >= 0:
                    close = match_delim(clean, brace, end, "{", "}")
                    after = skip_ws(clean, close + 1, end)
                    if after < end and clean[after] == ";":
                        after += 1
                    update_chain()
                    pos = after
                    continue

        # Variable / binding declaration or other semicolon-terminated item
        semi = _find_statement_end(clean, pos, end)
        if group_arg is not None and binding_arg is not None:
            decl_text = clean[pos:semi]
            var_match = re.search(r"\bvar(?:\s*<[^>]*>)?\s+([A-Za-z_][A-Za-z0-9_]*)", decl_text)
            var_name = var_match.group(1) if var_match else "<unnamed>"
            bindings.append(
                BindingItem(
                    line=binding_line or offset_to_line(line_starts, item_start),
                    group=group_arg,
                    binding=binding_arg,
                    var_name=var_name,
                    guard=effective_guard,
                )
            )
        update_chain()
        pos = semi + 1 if semi < end else end


def _find_statement_end(clean: str, start: int, end: int) -> int:
    """Find next ';' at paren/bracket depth 0 (allowing braces inside imports)."""
    paren = 0
    brack = 0
    brace = 0
    for k in range(start, end):
        ch = clean[k]
        if ch == "(":
            paren += 1
        elif ch == ")":
            paren = max(0, paren - 1)
        elif ch == "[":
            brack += 1
        elif ch == "]":
            brack = max(0, brack - 1)
        elif ch == "{":
            brace += 1
        elif ch == "}":
            brace = max(0, brace - 1)
        elif ch == ";" and paren == 0 and brack == 0 and brace == 0:
            return k
    return end


def _find_fn_body_open(clean: str, start: int, end: int) -> int | None:
    """Locate the opening '{' of a function body starting after `fn`."""
    paren = 0
    for k in range(start, end):
        ch = clean[k]
        if ch == "(":
            paren += 1
        elif ch == ")":
            paren = max(0, paren - 1)
        elif ch == "{" and paren == 0:
            return k
        elif ch == ";" and paren == 0:
            return None
    return None


# ---------------------------------------------------------------------------
# Function-body scanner for Hazard 1 (discard uniformity) & stage derivatives
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class DiscardEvent:
    line: int
    guard: BoolExpr


@dataclass(frozen=True)
class CallEvent:
    name: str
    line: int
    guard: BoolExpr


def _scan_function_events(
    clean: str,
    start: int,
    end: int,
    scope_guard: BoolExpr,
    line_starts: list[int],
    events: list[DiscardEvent | CallEvent],
) -> None:
    """Walk statements in a function body, preserving @if/@elif/@else guards."""
    pos = start
    branch_chain: list[BoolExpr] = []

    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            branch_chain = []
            continue

        cond_expr: BoolExpr | None = None
        cond_kind: str | None = None
        raw_if_conds: list[BoolExpr] = []

        while pos < end and clean[pos] == "@":
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            attr_name = ident_match.group(0)
            after_name = ident_match.end()
            args, next_pos = _read_attr_args(clean, after_name, end)
            if attr_name == "if" and args is not None:
                parsed = parse_bool_expr(args)
                raw_if_conds.append(parsed)
                cond_expr = bool_and(cond_expr, parsed) if cond_expr is not None else parsed
                cond_kind = "if"
            elif attr_name == "elif" and args is not None:
                parsed = parse_bool_expr(args)
                neg_prior = bool_not(bool_or(*branch_chain)) if branch_chain else TRUE_EXPR
                raw_if_conds = [parsed]
                cond_expr = bool_and(neg_prior, parsed)
                cond_kind = "elif"
            elif attr_name == "else":
                neg_prior = bool_not(bool_or(*branch_chain)) if branch_chain else TRUE_EXPR
                raw_if_conds = []
                cond_expr = neg_prior
                cond_kind = "else"
            pos = skip_ws(clean, next_pos, end)

        effective_guard = (
            bool_and(scope_guard, cond_expr) if cond_expr is not None else scope_guard
        )

        def update_chain() -> None:
            nonlocal branch_chain
            if cond_kind == "if":
                branch_chain = [bool_and(*raw_if_conds)] if raw_if_conds else []
            elif cond_kind == "elif":
                if raw_if_conds:
                    branch_chain = [*branch_chain, raw_if_conds[0]]
            elif cond_kind == "else":
                branch_chain = []
            else:
                branch_chain = []

        if pos >= end:
            break

        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            _scan_function_events(
                clean, pos + 1, close, effective_guard, line_starts, events
            )
            update_chain()
            pos = close + 1
            continue

        # Scan a statement until either ';' or a block '{ ... }' at paren depth 0.
        stmt_start = pos
        paren = 0
        brack = 0
        brace_at: int | None = None
        semi_at: int | None = None
        k = pos
        while k < end:
            ch = clean[k]
            if ch == "(":
                paren += 1
            elif ch == ")":
                paren = max(0, paren - 1)
            elif ch == "[":
                brack += 1
            elif ch == "]":
                brack = max(0, brack - 1)
            elif ch == "{" and paren == 0 and brack == 0:
                brace_at = k
                break
            elif ch == ";" and paren == 0 and brack == 0:
                semi_at = k
                break
            k += 1

        if brace_at is not None:
            # Header (e.g. `if textureSample(...) < 0.42`) runs BEFORE the block body!
            _record_inline_events(
                clean, stmt_start, brace_at, effective_guard, line_starts, events
            )
            close = match_delim(clean, brace_at, end, "{", "}")
            _scan_function_events(
                clean, brace_at + 1, close, effective_guard, line_starts, events
            )
            cur = close + 1
            # Consume chained runtime `else if (...) { ... }` / `else { ... }`
            # under the same compile-time guard so `@if(...) if ... {} else {}`
            # keeps its guard across all runtime branches.
            while True:
                next_pos = skip_ws(clean, cur, end)
                else_match = IDENT_RE.match(clean, next_pos)
                if not else_match or else_match.group(0) != "else":
                    break
                header_start = else_match.end()
                p2 = 0
                b2 = 0
                else_brace: int | None = None
                j = header_start
                while j < end:
                    c2 = clean[j]
                    if c2 == "(":
                        p2 += 1
                    elif c2 == ")":
                        p2 = max(0, p2 - 1)
                    elif c2 == "[":
                        b2 += 1
                    elif c2 == "]":
                        b2 = max(0, b2 - 1)
                    elif c2 == "{" and p2 == 0 and b2 == 0:
                        else_brace = j
                        break
                    elif c2 == ";" and p2 == 0 and b2 == 0:
                        break
                    j += 1
                if else_brace is None:
                    break
                _record_inline_events(
                    clean, header_start, else_brace, effective_guard, line_starts, events
                )
                else_close = match_delim(clean, else_brace, end, "{", "}")
                _scan_function_events(
                    clean, else_brace + 1, else_close, effective_guard, line_starts, events
                )
                cur = else_close + 1
            update_chain()
            pos = cur
            continue

        stmt_end = (semi_at + 1) if semi_at is not None else end
        _record_inline_events(
            clean, stmt_start, stmt_end, effective_guard, line_starts, events
        )
        update_chain()
        pos = stmt_end


def _record_inline_events(
    clean: str,
    start: int,
    end: int,
    guard: BoolExpr,
    line_starts: list[int],
    events: list[DiscardEvent | CallEvent],
) -> None:
    """Extract ordered discard and uniformity-call events from a flat span."""
    span = clean[start:end]
    found: list[tuple[int, DiscardEvent | CallEvent]] = []
    for match in DISCARD_RE.finditer(span):
        abs_off = start + match.start()
        found.append((abs_off, DiscardEvent(offset_to_line(line_starts, abs_off), guard)))
    for match in UNIFORMITY_CALL_RE.finditer(span):
        abs_off = start + match.start()
        found.append(
            (abs_off, CallEvent(match.group(1), offset_to_line(line_starts, abs_off), guard))
        )
    found.sort(key=lambda pair: pair[0])
    for _, ev in found:
        events.append(ev)


# ---------------------------------------------------------------------------
# Feature-guard & summary extraction
# ---------------------------------------------------------------------------

IF_DIRECTIVE_RE = re.compile(r"@(if|elif)\s*\(")


def extract_feature_guards(clean: str) -> tuple[list[str], int]:
    """Return (sorted unique feature guard identifiers, total @if/@elif count)."""
    guards: set[str] = set()
    directive_count = 0
    for match in IF_DIRECTIVE_RE.finditer(clean):
        directive_count += 1
        open_idx = match.end() - 1
        close_idx = match_delim(clean, open_idx, len(clean), "(", ")")
        expr = parse_bool_expr(clean[open_idx + 1:close_idx])
        guards.update(collect_vars(expr))
    return sorted(guards), directive_count


# ---------------------------------------------------------------------------
# The 4 hazard checks
# ---------------------------------------------------------------------------

def check_discard_uniformity(
    clean: str,
    functions: list[FunctionItem],
    line_starts: list[int],
    findings: list[Finding],
) -> None:
    for fn in functions:
        events: list[DiscardEvent | CallEvent] = []
        _scan_function_events(
            clean, fn.body_start, fn.body_end, fn.guard, line_starts, events
        )
        prior_discards: list[DiscardEvent] = []
        for ev in events:
            if isinstance(ev, DiscardEvent):
                prior_discards.append(ev)
                continue
            # Also warn if implicit-derivative call appears directly in vertex/compute entry.
            if fn.stage in {"vertex", "compute"}:
                findings.append(
                    Finding(
                        rule="stage-derivative-hazard",
                        severity="warning",
                        line=ev.line,
                        message=(
                            f"'{ev.name}()' called inside @{fn.stage} entry point "
                            f"'{fn.name}' (implicit derivatives are fragment-only in WGSL)"
                        ),
                    )
                )
            for disc in prior_discards:
                if not are_mutually_exclusive(disc.guard, ev.guard):
                    findings.append(
                        Finding(
                            rule="discard-uniformity",
                            severity="error",
                            line=ev.line,
                            message=(
                                f"'{ev.name}()' in fn '{fn.name}' appears after "
                                f"'discard;' on line {disc.line} (WGSL uniformity hazard)"
                            ),
                        )
                    )
                    break


def check_prepass_import_guards(
    clean: str,
    imports: list[ImportItem],
    findings: list[Finding],
) -> None:
    has_prepass_pipeline = bool(PREPASS_MARKER_RE.search(clean))
    for imp in imports:
        symbols: list[tuple[str, str]] = []
        if SSAO_IMPORT_RE.search(imp.text):
            symbols.append(("screen_space_ambient_occlusion_texture", "SCREEN_SPACE_AMBIENT_OCCLUSION"))
        for match in CONTACT_SHADOWS_IMPORT_RE.finditer(imp.text):
            symbols.append((match.group(1), "CONTACT_SHADOWS"))
        if not symbols:
            continue

        # Deduplicate while preserving order.
        seen: set[str] = set()
        for sym, feature_flag in symbols:
            if sym in seen:
                continue
            seen.add(sym)

            if imp.guard == TRUE_EXPR:
                findings.append(
                    Finding(
                        rule="prepass-import-guard",
                        severity="error",
                        line=imp.line,
                        message=(
                            f"unguarded import of '{sym}'; require '@if({feature_flag})' "
                            f"(and '&& !PREPASS_PIPELINE' in prepass-capable shaders)"
                        ),
                    )
                )
                continue

            if has_prepass_pipeline and not implies_false(imp.guard, "PREPASS_PIPELINE"):
                findings.append(
                    Finding(
                        rule="prepass-import-guard",
                        severity="error",
                        line=imp.line,
                        message=(
                            f"import of '{sym}' in prepass-capable shader is missing "
                            f"'!PREPASS_PIPELINE' guard (found '@if({format_guard(imp.guard)})')"
                        ),
                    )
                )
                continue

            if not implies_true(imp.guard, feature_flag):
                findings.append(
                    Finding(
                        rule="prepass-import-guard",
                        severity="error",
                        line=imp.line,
                        message=(
                            f"import of '{sym}' is not guarded by '{feature_flag}' "
                            f"(found '@if({format_guard(imp.guard)})')"
                        ),
                    )
                )
                continue

            if feature_flag == "CONTACT_SHADOWS" and not implies_true(imp.guard, "DEPTH_PREPASS"):
                findings.append(
                    Finding(
                        rule="prepass-import-guard",
                        severity="warning",
                        line=imp.line,
                        message=(
                            f"import of '{sym}' guards 'CONTACT_SHADOWS' without "
                            f"'DEPTH_PREPASS' (found '@if({format_guard(imp.guard)})')"
                        ),
                    )
                )


def check_smoothstep_order(
    clean: str,
    constants: dict[str, ConstValue],
    line_starts: list[int],
    findings: list[Finding],
) -> None:
    for match in SMOOTHSTEP_RE.finditer(clean):
        open_idx = match.end() - 1
        close_idx = match_delim(clean, open_idx, len(clean), "(", ")")
        inner = clean[open_idx + 1:close_idx]
        args = split_top_level_args(inner)
        if len(args) != 3:
            continue
        edge0_raw, edge1_raw, _ = args
        line = offset_to_line(line_starts, match.start())
        val0 = _eval_const_expr(edge0_raw, constants)
        val1 = _eval_const_expr(edge1_raw, constants)

        if val0 is not None and val1 is not None:
            bad = _edges_violate_order(val0, val1)
            if bad is not None:
                findings.append(
                    Finding(
                        rule="smoothstep-constant-order",
                        severity="error",
                        line=line,
                        message=(
                            f"smoothstep({edge0_raw}, {edge1_raw}, ...) has constant "
                            f"{bad} (WGSL requires edge0 < edge1; undefined/NaN hazard)"
                        ),
                    )
                )
        else:
            norm0 = re.sub(r"\s+", "", edge0_raw)
            norm1 = re.sub(r"\s+", "", edge1_raw)
            if norm0 and norm0 == norm1:
                findings.append(
                    Finding(
                        rule="smoothstep-constant-order",
                        severity="warning",
                        line=line,
                        message=(
                            f"smoothstep({edge0_raw}, {edge1_raw}, ...) has identical "
                            f"edge0 and edge1 expressions (WGSL requires edge0 < edge1)"
                        ),
                    )
                )


def _edges_violate_order(a: ConstValue, b: ConstValue) -> str | None:
    if isinstance(a, tuple) and isinstance(b, tuple):
        if len(a) != len(b):
            return None
        for lane, (x, y) in enumerate(zip(a, b)):
            if x >= y:
                return f"edge0[{lane}]={x:g} >= edge1[{lane}]={y:g}"
        return None
    if not isinstance(a, tuple) and not isinstance(b, tuple):
        if a >= b:
            return f"edge0={a:g} >= edge1={b:g}"
        return None
    return None


def check_duplicate_bindings(
    bindings: list[BindingItem],
    findings: list[Finding],
) -> None:
    by_slot: dict[tuple[str, str], list[BindingItem]] = {}
    for item in bindings:
        by_slot.setdefault((item.group, item.binding), []).append(item)

    for (group, binding), items in sorted(by_slot.items()):
        if len(items) < 2:
            continue
        for i in range(len(items)):
            for j in range(i + 1, len(items)):
                first, second = items[i], items[j]
                if not are_mutually_exclusive(first.guard, second.guard):
                    findings.append(
                        Finding(
                            rule="duplicate-binding",
                            severity="error",
                            line=second.line,
                            message=(
                                f"duplicate @group({group}) @binding({binding}) on "
                                f"'{second.var_name}' (conflicts with '{first.var_name}' "
                                f"on line {first.line}; guards '{format_guard(first.guard)}' "
                                f"and '{format_guard(second.guard)}' are not mutually exclusive)"
                            ),
                        )
                    )


# ---------------------------------------------------------------------------
# Shader auditing entry points
# ---------------------------------------------------------------------------

def audit_shader_source(
    source: str,
    display_path: str,
    *,
    strict: bool = False,
) -> dict[str, object]:
    """Audit a single WGSL/WESL shader string and return a structured report."""
    normalized = source.replace("\r\n", "\n").replace("\r", "\n")
    clean = strip_comments(normalized)
    line_starts = build_line_starts(normalized)
    loc = len(normalized.splitlines())
    code_loc = sum(1 for line in clean.splitlines() if line.strip())

    constants = collect_file_constants(clean)
    imports: list[ImportItem] = []
    bindings: list[BindingItem] = []
    functions: list[FunctionItem] = []
    _scan_module(
        clean,
        0,
        len(clean),
        TRUE_EXPR,
        line_starts,
        constants,
        imports,
        bindings,
        functions,
    )

    findings: list[Finding] = []
    check_discard_uniformity(clean, functions, line_starts, findings)
    check_prepass_import_guards(clean, imports, findings)
    check_smoothstep_order(clean, constants, line_starts, findings)
    check_duplicate_bindings(bindings, findings)
    findings.sort(key=lambda f: (f.line, f.rule, f.message))

    feature_guards, if_directive_count = extract_feature_guards(clean)
    texture_sample_count = len(TEXTURE_SAMPLE_ANY_RE.findall(clean))
    error_count = sum(1 for f in findings if f.severity == "error")
    warning_count = sum(1 for f in findings if f.severity == "warning")
    failed = error_count > 0 or (strict and warning_count > 0)
    status = "fail" if failed else "warn" if warning_count > 0 else "pass"

    return {
        "path": display_path,
        "status": status,
        "loc": loc,
        "code_loc": code_loc,
        "binding_count": len(bindings),
        "texture_sample_count": texture_sample_count,
        "if_directive_count": if_directive_count,
        "feature_guards": feature_guards,
        "error_count": error_count,
        "warning_count": warning_count,
        "findings": [f.to_dict() for f in findings],
    }


def discover_shaders(paths: list[Path]) -> list[Path]:
    """Resolve CLI paths (or default shader dir) to sorted WGSL/WESL files."""
    targets = paths or [DEFAULT_SHADER_DIR]
    discovered: list[Path] = []
    seen: set[Path] = set()
    for target in targets:
        if not target.exists():
            raise FileNotFoundError(f"path does not exist: {target}")
        if target.is_dir():
            for child in sorted(target.iterdir()):
                if child.is_file() and child.suffix.lower() in SHADER_SUFFIXES:
                    resolved = child.resolve()
                    if resolved not in seen:
                        seen.add(resolved)
                        discovered.append(child)
        elif target.is_file():
            resolved = target.resolve()
            if resolved not in seen:
                seen.add(resolved)
                discovered.append(target)
        else:
            raise ValueError(f"not a file or directory: {target}")
    if not discovered:
        raise ValueError("no .wgsl or .wesl shader files found")
    discovered.sort(key=lambda p: _display_path(p))
    return discovered


def _display_path(path: Path) -> str:
    try:
        return path.resolve().relative_to(ROOT.resolve()).as_posix()
    except ValueError:
        return path.as_posix()


def audit_paths(paths: list[Path], *, strict: bool = False) -> dict[str, object]:
    files = discover_shaders(paths)
    reports: list[dict[str, object]] = []
    all_guards: set[str] = set()
    for path in files:
        source = path.read_text(encoding="utf-8")
        report = audit_shader_source(source, _display_path(path), strict=strict)
        reports.append(report)
        all_guards.update(report["feature_guards"])  # type: ignore[arg-type]

    error_count = sum(int(r["error_count"]) for r in reports)
    warning_count = sum(int(r["warning_count"]) for r in reports)
    failed = error_count > 0 or (strict and warning_count > 0)
    status = "fail" if failed else "warn" if warning_count > 0 else "pass"

    return {
        "status": status,
        "strict": strict,
        "shader_count": len(reports),
        "error_count": error_count,
        "warning_count": warning_count,
        "totals": {
            "loc": sum(int(r["loc"]) for r in reports),
            "code_loc": sum(int(r["code_loc"]) for r in reports),
            "binding_count": sum(int(r["binding_count"]) for r in reports),
            "texture_sample_count": sum(int(r["texture_sample_count"]) for r in reports),
            "if_directive_count": sum(int(r["if_directive_count"]) for r in reports),
            "feature_guards": sorted(all_guards),
        },
        "shaders": reports,
    }


def format_text_report(report: dict[str, object]) -> str:
    lines: list[str] = []
    shaders = report["shaders"]
    assert isinstance(shaders, list)
    for item in shaders:
        guards = item["feature_guards"]
        guard_text = ", ".join(guards) if guards else "-"
        lines.append(
            f"{str(item['status']).upper():4s} {item['path']} "
            f"(loc={item['loc']}, bindings={item['binding_count']}, "
            f"textureSample*={item['texture_sample_count']}, "
            f"@if={len(guards)} [{guard_text}])"
        )
        for finding in item["findings"]:
            lines.append(
                f"  {finding['severity'].upper()} line {finding['line']} "
                f"[{finding['rule']}]: {finding['message']}"
            )
    totals = report["totals"]
    assert isinstance(totals, dict)
    lines.append(
        f"SUMMARY status={report['status']} shaders={report['shader_count']} "
        f"loc={totals['loc']} bindings={totals['binding_count']} "
        f"textureSample*={totals['texture_sample_count']} "
        f"guards={len(totals['feature_guards'])} "
        f"errors={report['error_count']} warnings={report['warning_count']}"
    )
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "paths",
        nargs="*",
        type=Path,
        help="shader files or directories (default: crates/elnath_client/src)",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="emit structured JSON report to stdout",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="fail with exit code 1 when warnings are present",
    )
    args = parser.parse_args(argv)
    try:
        report = audit_paths(args.paths, strict=args.strict)
    except (OSError, ValueError) as error:
        print(f"shader audit failed: {error}", file=sys.stderr)
        return 2

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(format_text_report(report))

    return 1 if report["status"] == "fail" else 0


if __name__ == "__main__":
    sys.exit(main())
