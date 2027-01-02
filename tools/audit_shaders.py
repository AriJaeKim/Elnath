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
5. math-domain-hazard: unguarded `pow(`, `acos(`, `asin(`, `sqrt(`,
   `inverseSqrt(`, `log(`, and `log2(` calls whose inputs can fall outside
   WGSL's defined domain (`base < 0`, `pow(0, <=0)`, `|x| > 1`, `x < 0`, `x <= 0`).
6. binding-uniform-consistency: incomplete `@group`/`@binding` pairs, negative
   slot indices, invalid address spaces on handles/buffers, WGSL-illegal `bool`
   or `ptr` fields inside `var<uniform>` / `var<storage>` buffers and structs,
   and unsized `array<T>` or `atomic` fields inside `var<uniform>`.

Usage:
    python -I -B tools/audit_shaders.py
    python -I -B tools/audit_shaders.py --json
    python -I -B tools/audit_shaders.py --strict path/to/shader.wesl
    python -I -B tools/audit_shaders.py --self-test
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
MAX_SHADER_BYTES = 4 * 1024 * 1024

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
MATH_DOMAIN_RE = re.compile(
    r"(?<!\.)\b(pow|acos|asin|sqrt|inverseSqrt|log|log2)\s*\("
)
HANDLE_TYPE_RE = re.compile(
    r"^(?:texture_(?:1d|2d|2d_array|3d|cube|cube_array|multisampled_2d|depth_2d|depth_2d_array|depth_cube|depth_cube_array|depth_multisampled_2d|storage_1d|storage_2d|storage_2d_array|storage_3d|external)|sampler|sampler_comparison)\b"
)
VAR_DECL_FULL_RE = re.compile(
    r"^var(?:\s*<([^>]*)>)?\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=;]+)"
)
ALIAS_DECL_RE = re.compile(
    r"^alias\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.+)$",
    re.DOTALL,
)
STRUCT_HEADER_RE = re.compile(r"^struct\s+([A-Za-z_][A-Za-z0-9_]*)\b")
DISCARD_RE = re.compile(r"\bdiscard\s*;")
BREAK_STMT_RE = re.compile(r"^break$")
RETURN_STMT_RE = re.compile(r"^return\b")
CONTINUE_STMT_RE = re.compile(r"^continue$")
PREPASS_MARKER_RE = re.compile(
    r"\b(?:PREPASS_PIPELINE|PREPASS_FRAGMENT)\b|\bbevy_pbr::prepass\b"
)
SSAO_IMPORT_RE = re.compile(r"\bscreen_space_ambient_occlusion_texture\b")
CONTACT_SHADOWS_IMPORT_RE = re.compile(r"\b(contact_shadows\w*)\b")
IDENT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
INT_SUFFIX_RE = re.compile(r"^(-?(?:0[xX][0-9a-fA-F]+|\d+))[uUiI]?$")
FLOAT_LIT_RE = re.compile(
    r"^(?:(?:\d+\.\d*|\.\d+)(?:[eE][+-]?\d+)?[fFhH]?|\d+[eE][+-]?\d+[fFhH]?|\d+[fFhH])$"
)
MAX_SAT_VARS = 12
MAX_NESTING_DEPTH = 200


class ShaderParseDepthError(ValueError):
    """Raised when shader nesting depth exceeds MAX_NESTING_DEPTH."""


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

    def parse_or(depth: int = 0) -> BoolExpr:
        nonlocal idx
        if depth > MAX_NESTING_DEPTH:
            raise ShaderParseDepthError(
                f"boolean expression nesting depth exceeds {MAX_NESTING_DEPTH}"
            )
        parts = [parse_and(depth)]
        while idx < len(tokens) and tokens[idx] == "||":
            idx += 1
            parts.append(parse_and(depth))
        return bool_or(*parts)

    def parse_and(depth: int = 0) -> BoolExpr:
        nonlocal idx
        parts = [parse_unary(depth)]
        while idx < len(tokens) and tokens[idx] == "&&":
            idx += 1
            parts.append(parse_unary(depth))
        return bool_and(*parts)

    def parse_unary(depth: int = 0) -> BoolExpr:
        nonlocal idx
        if depth > MAX_NESTING_DEPTH:
            raise ShaderParseDepthError(
                f"boolean expression nesting depth exceeds {MAX_NESTING_DEPTH}"
            )
        if idx >= len(tokens):
            raise ValueError("unexpected end of condition")
        tok = tokens[idx]
        if tok == "!":
            idx += 1
            return bool_not(parse_unary(depth + 1))
        if tok == "(":
            idx += 1
            inner = parse_or(depth + 1)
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
        expr = parse_or(0)
        if idx != len(tokens):
            raise ValueError("trailing tokens")
        return expr
    except ShaderParseDepthError:
        raise
    except ValueError:
        cleaned = " ".join(text.split())
        return BoolVar(cleaned) if cleaned else TRUE_EXPR


def collect_vars(expr: BoolExpr, out: set[str] | None = None) -> set[str]:
    if out is None:
        out = set()
    stack: list[BoolExpr] = [expr]
    while stack:
        cur = stack.pop()
        if isinstance(cur, BoolVar):
            out.add(cur.name)
        elif isinstance(cur, BoolNot):
            stack.append(cur.operand)
        elif isinstance(cur, (BoolAnd, BoolOr)):
            stack.extend(cur.operands)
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


def _collect_conjuncts(
    expr: BoolExpr,
    fixed_map: dict[str, bool],
) -> tuple[bool, set[BoolExpr], set[BoolExpr]]:
    """Decompose top-level conjunctions and De Morgan `!(a || b)` into sets.

    Returns (has_false, pos_set, neg_set) where every `e in pos_set` must be
    True and every `e in neg_set` must be False.
    """
    pos: set[BoolExpr] = set()
    neg: set[BoolExpr] = set()
    stack: list[BoolExpr] = [expr]
    for name, val in fixed_map.items():
        stack.append(BoolVar(name) if val else BoolNot(BoolVar(name)))

    while stack:
        cur = stack.pop()
        if isinstance(cur, BoolConst):
            if not cur.value:
                return True, pos, neg
            continue
        if isinstance(cur, BoolAnd):
            stack.extend(cur.operands)
        elif isinstance(cur, BoolNot):
            inner = cur.operand
            if isinstance(inner, BoolConst):
                if inner.value:
                    return True, pos, neg
                continue
            if isinstance(inner, BoolNot):
                stack.append(inner.operand)
                continue
            neg.add(inner)
            if isinstance(inner, BoolOr):
                # !(a || b || ...) == !a && !b && ...
                for op in inner.operands:
                    stack.append(bool_not(op))
        else:
            pos.add(cur)
    return False, pos, neg


def _is_entailed(
    target: BoolExpr,
    pos: set[BoolExpr],
    neg: set[BoolExpr],
    depth: int = 0,
) -> bool:
    """Return True when `pos` (must-be-true) and `neg` (must-be-false) entail `target`."""
    if depth > MAX_NESTING_DEPTH:
        return False
    if isinstance(target, BoolConst):
        return target.value
    if target in pos:
        return True
    if isinstance(target, BoolNot):
        inner = target.operand
        if isinstance(inner, BoolConst):
            return not inner.value
        if inner in neg:
            return True
        if isinstance(inner, BoolNot):
            return _is_entailed(inner.operand, pos, neg, depth + 1)
        if isinstance(inner, BoolOr):
            return all(_is_entailed(bool_not(op), pos, neg, depth + 1) for op in inner.operands)
        if isinstance(inner, BoolAnd):
            return any(_is_entailed(bool_not(op), pos, neg, depth + 1) for op in inner.operands)
        return False
    if isinstance(target, BoolAnd):
        return all(_is_entailed(op, pos, neg, depth + 1) for op in target.operands)
    if isinstance(target, BoolOr):
        return any(_is_entailed(op, pos, neg, depth + 1) for op in target.operands)
    return False


def _has_structural_contradiction(expr: BoolExpr, fixed_map: dict[str, bool]) -> bool:
    """Detect direct structural contradictions regardless of variable count.

    Handles `@if(cond)` vs `@else` (even when `cond` is a conjunction flattened
    into `BoolAnd`) and mutually exclusive `@elif` siblings (`!(c1 || c2 || ...)`).
    """
    has_false, pos, neg = _collect_conjuncts(expr, fixed_map)
    if has_false:
        return True
    if pos & neg:
        return True
    for neg_target in neg:
        if _is_entailed(neg_target, pos, neg):
            return True
    for pos_item in pos:
        if isinstance(pos_item, BoolOr) and all(
            _is_entailed(bool_not(op), pos, neg) for op in pos_item.operands
        ):
            return True
    return False


def is_satisfiable(expr: BoolExpr, fixed: dict[str, bool] | None = None) -> bool:
    """Return True if `expr` can evaluate to True under optional fixed bindings."""
    fixed_map = dict(fixed or {})
    if isinstance(expr, BoolConst):
        return expr.value
    if _has_structural_contradiction(expr, fixed_map):
        return False
    variables = sorted(collect_vars(expr) - fixed_map.keys())
    if len(variables) > MAX_SAT_VARS:
        # Conservative fallback for complex formulas exceeding the SAT limit
        # after structural contradiction checks pass.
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
    n = len(src)
    parts: list[str] = []
    i = 0
    while i < n:
        slash = src.find("/", i)
        if slash < 0:
            parts.append(src[i:])
            break
        nxt = slash + 1
        if nxt >= n:
            parts.append(src[i:])
            break
        ch = src[nxt]
        if ch == "/":
            parts.append(src[i:slash])
            j = src.find("\n", slash + 2)
            j = n if j < 0 else j
            parts.append(" " * (j - slash))
            i = j
        elif ch == "*":
            parts.append(src[i:slash])
            depth = 1
            j = slash + 2
            while j < n and depth > 0:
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
            comment = src[slash:j]
            if "\n" in comment:
                parts.append("\n".join(" " * len(line) for line in comment.split("\n")))
            else:
                parts.append(" " * len(comment))
            i = j
        else:
            parts.append(src[i:nxt])
            i = nxt
    return "".join(parts)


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
    if tail:
        args.append(tail)
    return args


def _split_top_level_semis(text: str) -> list[tuple[int, str]]:
    """Split a string by top-level ';' returning (start_offset, segment) pairs."""
    parts: list[tuple[int, str]] = []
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
        elif ch == ";" and depth_paren == 0 and depth_brack == 0 and depth_brace == 0:
            parts.append((start, text[start:i]))
            start = i + 1
    parts.append((start, text[start:]))
    return parts


# ---------------------------------------------------------------------------
# Constant arithmetic / vector expression evaluator (for smoothstep & bindings)
# ---------------------------------------------------------------------------

ScalarValue = int | float
ConstValue = ScalarValue | tuple[ScalarValue, ...]
ConstScope = dict[str, ConstValue | None]


CONST_STMT_RE = re.compile(
    r"^const\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?::\s*([^=]+?))?\s*=\s*(.+)$",
    re.DOTALL,
)
LET_STMT_RE = re.compile(r"^let\s+([A-Za-z_][A-Za-z0-9_]*)\b")
VAR_STMT_RE = re.compile(r"^var(?:\s*<[^>]*>)?\s+([A-Za-z_][A-Za-z0-9_]*)\b")
OVERRIDE_STMT_RE = re.compile(r"^override\s+([A-Za-z_][A-Za-z0-9_]*)\b")


def _parse_const_stmt(stmt: str) -> tuple[str, str | None, str] | None:
    match = CONST_STMT_RE.match(stmt.strip())
    if not match:
        return None
    name = match.group(1)
    type_ann = match.group(2).strip() if match.group(2) is not None else None
    expr = match.group(3).strip()
    return name, type_ann, expr


def _coerce_const_type(val: ConstValue, type_ann: str | None) -> ConstValue | None:
    if type_ann is None:
        return val
    compact = re.sub(r"\s+", "", type_ann)
    if compact in {"f32", "f16"}:
        if isinstance(val, tuple):
            return None
        try:
            res = float(val)
        except OverflowError:
            return None
        return res if math.isfinite(res) else None
    if compact in {"i32", "u32"}:
        if isinstance(val, tuple):
            return None
        if isinstance(val, float) and not math.isfinite(val):
            return None
        return int(val)
    vec_type = re.fullmatch(r"vec([234])(?:<(f32|f16|i32|u32)>|([fhiu]))", compact)
    if vec_type and isinstance(val, tuple):
        if len(val) != int(vec_type.group(1)):
            return None
        kind = vec_type.group(2) or vec_type.group(3)
        if kind in {"f32", "f16", "f", "h"}:
            try:
                floats = tuple(float(c) for c in val)
            except OverflowError:
                return None
            return floats if all(math.isfinite(c) for c in floats) else None
        if kind in {"i32", "u32", "i", "u"}:
            if any(isinstance(c, float) and not math.isfinite(c) for c in val):
                return None
            return tuple(int(c) for c in val)
    return val


def _is_finite_scalar(val: ScalarValue) -> bool:
    return isinstance(val, int) or math.isfinite(val)


def _eval_const_expr(expr: str, constants: ConstScope) -> ConstValue | None:
    """Safely evaluate WGSL constant scalar/vector arithmetic expressions."""
    tokens = _tokenize_arith(expr)
    if not tokens:
        return None
    idx = 0

    def parse_add(depth: int = 0) -> ConstValue | None:
        nonlocal idx
        if depth > MAX_NESTING_DEPTH:
            raise ShaderParseDepthError(
                f"constant expression nesting depth exceeds {MAX_NESTING_DEPTH}"
            )
        left = parse_mul(depth)
        if left is None:
            return None
        while idx < len(tokens) and tokens[idx] in {"+", "-"}:
            op = tokens[idx]
            idx += 1
            right = parse_mul(depth)
            if right is None:
                return None
            left = _apply_binop(op, left, right)
            if left is None:
                return None
        return left

    def parse_mul(depth: int = 0) -> ConstValue | None:
        nonlocal idx
        left = parse_unary(depth)
        if left is None:
            return None
        while idx < len(tokens) and tokens[idx] in {"*", "/"}:
            op = tokens[idx]
            idx += 1
            right = parse_unary(depth)
            if right is None:
                return None
            left = _apply_binop(op, left, right)
            if left is None:
                return None
        return left

    def parse_unary(depth: int = 0) -> ConstValue | None:
        nonlocal idx
        if depth > MAX_NESTING_DEPTH:
            raise ShaderParseDepthError(
                f"constant expression nesting depth exceeds {MAX_NESTING_DEPTH}"
            )
        if idx >= len(tokens):
            return None
        tok = tokens[idx]
        if tok == "+":
            idx += 1
            return parse_unary(depth + 1)
        if tok == "-":
            idx += 1
            val = parse_unary(depth + 1)
            if val is None:
                return None
            if isinstance(val, tuple):
                return tuple(-c for c in val)
            return -val
        return parse_primary(depth)

    def parse_primary(depth: int = 0) -> ConstValue | None:
        nonlocal idx
        if depth > MAX_NESTING_DEPTH:
            raise ShaderParseDepthError(
                f"constant expression nesting depth exceeds {MAX_NESTING_DEPTH}"
            )
        if idx >= len(tokens):
            return None
        tok = tokens[idx]
        if tok == "(":
            idx += 1
            val = parse_add(depth + 1)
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
            val = parse_add(depth + 1)
            if val is None or isinstance(val, tuple):
                return None
            if idx < len(tokens) and tokens[idx] == ",":
                idx += 1
            if idx >= len(tokens) or tokens[idx] != ")":
                return None
            idx += 1
            if tok in {"f32", "f16"}:
                try:
                    return float(val)
                except OverflowError:
                    return None
            if isinstance(val, float) and not math.isfinite(val):
                return None
            return int(val)
        # Vector constructor vec2/vec3/vec4 with optional <T>
        vec_match = re.fullmatch(r"vec([234])([fhiu])?", tok)
        if vec_match:
            arity = int(vec_match.group(1))
            vec_suffix = vec_match.group(2)
            elem_type: str | None = None
            if vec_suffix in {"f", "h"}:
                elem_type = "float"
            elif vec_suffix in {"i", "u"}:
                elem_type = "int"
            idx += 1
            # Skip optional <type>
            if idx < len(tokens) and tokens[idx] == "<":
                idx += 1
                type_toks: list[str] = []
                while idx < len(tokens) and tokens[idx] != ">":
                    type_toks.append(tokens[idx])
                    idx += 1
                if idx >= len(tokens):
                    return None
                idx += 1
                type_name = "".join(type_toks)
                if type_name in {"f32", "f16"}:
                    elem_type = "float"
                elif type_name in {"i32", "u32"}:
                    elem_type = "int"
            if idx >= len(tokens) or tokens[idx] != "(":
                return None
            idx += 1
            components: list[ScalarValue] = []
            if idx < len(tokens) and tokens[idx] == ")":
                idx += 1
                zero: ScalarValue = 0 if elem_type == "int" else 0.0
                return tuple(zero for _ in range(arity))
            while True:
                part = parse_add(depth + 1)
                if part is None:
                    return None
                if isinstance(part, tuple):
                    components.extend(part)
                else:
                    components.append(part)
                if idx < len(tokens) and tokens[idx] == ",":
                    idx += 1
                    if idx < len(tokens) and tokens[idx] == ")":
                        idx += 1
                        break
                    continue
                if idx < len(tokens) and tokens[idx] == ")":
                    idx += 1
                    break
                return None
            if len(components) == 1:
                components = [components[0] for _ in range(arity)]
            elif len(components) != arity:
                return None
            if elem_type == "float":
                try:
                    return tuple(float(c) for c in components)
                except OverflowError:
                    return None
            if elem_type == "int":
                if any(isinstance(c, float) and not math.isfinite(c) for c in components):
                    return None
                return tuple(int(c) for c in components)
            if any(isinstance(c, float) for c in components):
                try:
                    return tuple(float(c) for c in components)
                except OverflowError:
                    return None
            return tuple(components)
        # Named constant reference
        val = constants.get(tok)
        if val is not None:
            idx += 1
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

    result = parse_add(0)
    if result is None or idx != len(tokens):
        return None
    if isinstance(result, tuple):
        if not all(_is_finite_scalar(c) for c in result):
            return None
    elif not _is_finite_scalar(result):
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


def _parse_numeric_literal(tok: str) -> ScalarValue | None:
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
            return int(raw, 0)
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


def _scalar_binop(op: str, a: ScalarValue, b: ScalarValue) -> ScalarValue | None:
    both_int = isinstance(a, int) and isinstance(b, int)
    try:
        if op == "+":
            return (a + b) if both_int else (float(a) + float(b))
        if op == "-":
            return (a - b) if both_int else (float(a) - float(b))
        if op == "*":
            return (a * b) if both_int else (float(a) * float(b))
        if op == "/":
            if b == 0:
                return None
            if both_int:
                # WGSL integer division truncates toward zero.
                q = abs(a) // abs(b)
                return -q if (a < 0) ^ (b < 0) else q
            return float(a) / float(b)
    except OverflowError:
        return None
    return None


def _collect_module_const_decls(
    clean: str,
    start: int,
    end: int,
    decls: list[tuple[str, str | None, str]],
    seen: set[str],
    ambiguous: set[str],
    non_const_names: set[str],
    depth: int = 0,
) -> None:
    """Walk module scope (excluding function/struct bodies) to gather consts."""
    if depth > MAX_NESTING_DEPTH:
        raise ShaderParseDepthError(
            f"module block nesting depth exceeds {MAX_NESTING_DEPTH}"
        )
    pos = start
    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            continue

        while pos < end and clean[pos] == "@":
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            _, next_pos = _read_attr_args(clean, ident_match.end(), end)
            pos = skip_ws(clean, next_pos, end)

        if pos >= end:
            break

        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            _collect_module_const_decls(
                clean,
                pos + 1,
                close,
                decls,
                seen,
                ambiguous,
                non_const_names,
                depth + 1,
            )
            pos = close + 1
            continue

        kw_match = IDENT_RE.match(clean, pos)
        kw = kw_match.group(0) if kw_match else ""

        if kw == "fn":
            name_pos = skip_ws(clean, kw_match.end(), end)
            body_open = _find_fn_body_open(clean, name_pos, end)
            if body_open is not None:
                body_close = match_delim(clean, body_open, end, "{", "}")
                pos = body_close + 1
                continue

        if kw == "struct":
            brace = clean.find("{", pos, end)
            if brace >= 0:
                close = match_delim(clean, brace, end, "{", "}")
                after = skip_ws(clean, close + 1, end)
                if after < end and clean[after] == ";":
                    after += 1
                pos = after
                continue

        semi = _find_statement_end(clean, pos, end)
        stmt = clean[pos:semi].strip()
        if kw == "const":
            parsed = _parse_const_stmt(stmt)
            if parsed is not None:
                name, type_ann, expr = parsed
                if name in seen:
                    ambiguous.add(name)
                else:
                    seen.add(name)
                    decls.append((name, type_ann, expr))
        elif kw == "var":
            m = VAR_STMT_RE.match(stmt)
            if m:
                non_const_names.add(m.group(1))
        elif kw == "override":
            m = OVERRIDE_STMT_RE.match(stmt)
            if m:
                non_const_names.add(m.group(1))
        pos = semi + 1 if semi < end else end


def collect_module_constants(clean: str) -> ConstScope:
    """Collect unambiguous module-scope scalar/vector `const` definitions."""
    decls: list[tuple[str, str | None, str]] = []
    seen: set[str] = set()
    ambiguous: set[str] = set()
    non_const_names: set[str] = set()
    _collect_module_const_decls(
        clean, 0, len(clean), decls, seen, ambiguous, non_const_names, 0
    )

    constants: ConstScope = {}
    unresolved = [
        (name, type_ann, expr)
        for (name, type_ann, expr) in decls
        if name not in ambiguous and name not in non_const_names
    ]
    while unresolved:
        progressed = False
        next_unresolved: list[tuple[str, str | None, str]] = []
        for name, type_ann, expr in unresolved:
            val = _eval_const_expr(expr, constants)
            if val is not None:
                coerced = _coerce_const_type(val, type_ann)
                if coerced is not None:
                    constants[name] = coerced
                    progressed = True
                    continue
            next_unresolved.append((name, type_ann, expr))
        if not progressed:
            break
        unresolved = next_unresolved
    return constants


def collect_file_constants(clean: str) -> ConstScope:
    """Backward-compatible alias for module-scope constant collection."""
    return collect_module_constants(clean)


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
    addr_space: str | None = None
    type_name: str = ""


@dataclass(frozen=True)
class ModuleVarItem:
    line: int
    group: str | None
    binding: str | None
    addr_space: str | None
    var_name: str
    type_name: str
    guard: BoolExpr


@dataclass(frozen=True)
class StructItem:
    name: str
    line: int
    body: str


@dataclass(frozen=True)
class FunctionItem:
    name: str
    stage: str | None  # "vertex", "fragment", "compute", or None
    line: int
    body_start: int
    body_end: int
    guard: BoolExpr
    params: tuple[str, ...] = ()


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


def _normalize_slot_index(raw: str, constants: ConstScope) -> str:
    compact = re.sub(r"\s+", "", raw)
    int_match = INT_SUFFIX_RE.fullmatch(compact)
    if int_match:
        try:
            return str(int(int_match.group(1), 0))
        except ValueError:
            pass
    val = _eval_const_expr(compact, constants)
    if isinstance(val, int):
        return str(val)
    if isinstance(val, float) and val.is_integer():
        return str(int(val))
    return compact


def _normalize_group(raw: str, constants: ConstScope | None = None) -> str:
    return _normalize_slot_index(raw, constants or {})


def _normalize_binding(raw: str, constants: ConstScope) -> str:
    return _normalize_slot_index(raw, constants)


def _extract_fn_params(clean: str, start: int, end: int) -> tuple[str, ...]:
    """Extract parameter identifier names from a WGSL function signature."""
    open_idx = skip_ws(clean, start, end)
    if open_idx >= end or clean[open_idx] != "(":
        return ()
    close_idx = match_delim(clean, open_idx, end, "(", ")")
    inner = clean[open_idx + 1:close_idx]
    names: list[str] = []
    for raw_param in split_top_level_args(inner):
        p = 0
        n = len(raw_param)
        while True:
            p = skip_ws(raw_param, p, n)
            if p < n and raw_param[p] == "@":
                attr_match = IDENT_RE.match(raw_param, p + 1)
                if not attr_match:
                    break
                _, p = _read_attr_args(raw_param, attr_match.end(), n)
                continue
            break
        ident_match = IDENT_RE.match(raw_param, p)
        if not ident_match:
            continue
        after_ident = skip_ws(raw_param, ident_match.end(), n)
        if after_ident < n and raw_param[after_ident] == ":":
            names.append(ident_match.group(0))
    return tuple(names)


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
    constants: ConstScope,
    imports: list[ImportItem],
    bindings: list[BindingItem],
    functions: list[FunctionItem],
    depth: int = 0,
    module_vars: list[ModuleVarItem] | None = None,
    structs: dict[str, StructItem] | None = None,
    type_aliases: dict[str, list[str]] | None = None,
) -> None:
    """Walk top-level WGSL/WESL declarations while tracking @if/@elif/@else guards."""
    if depth > MAX_NESTING_DEPTH:
        raise ShaderParseDepthError(
            f"module block nesting depth exceeds {MAX_NESTING_DEPTH}"
        )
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
                group_arg = _normalize_group(args, constants)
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
                depth + 1,
                module_vars,
                structs,
                type_aliases,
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
            after_name = name_match.end() if name_match else name_pos
            params = _extract_fn_params(clean, after_name, end)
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
                        params=params,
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
                    if structs is not None:
                        hdr = STRUCT_HEADER_RE.match(clean[pos:brace].strip())
                        if hdr:
                            structs[hdr.group(1)] = StructItem(
                                name=hdr.group(1),
                                line=offset_to_line(line_starts, pos),
                                body=clean[brace + 1:close],
                            )
                    after = skip_ws(clean, close + 1, end)
                    if after < end and clean[after] == ";":
                        after += 1
                    update_chain()
                    pos = after
                    continue

        if kw == "alias":
            semi = _find_statement_end(clean, pos, end)
            if type_aliases is not None:
                alias_m = ALIAS_DECL_RE.match(clean[pos:semi].strip())
                if alias_m:
                    alias_name = alias_m.group(1)
                    alias_target = re.sub(r"\s+", " ", alias_m.group(2).strip())
                    if alias_target:
                        targets = type_aliases.setdefault(alias_name, [])
                        if alias_target not in targets:
                            targets.append(alias_target)
            update_chain()
            pos = semi + 1 if semi < end else end
            continue

        # Variable / binding declaration or other semicolon-terminated item
        semi = _find_statement_end(clean, pos, end)
        decl_text = clean[pos:semi].strip()
        full_var = VAR_DECL_FULL_RE.match(decl_text)
        var_addr: str | None = None
        var_name = "<unnamed>"
        var_type = ""
        if full_var:
            raw_addr = full_var.group(1)
            var_addr = re.sub(r"\s+", "", raw_addr).split(",")[0] if raw_addr else None
            var_name = full_var.group(2)
            var_type = full_var.group(3).strip()
        else:
            var_match = re.search(r"\bvar(?:\s*<([^>]*)>)?\s+([A-Za-z_][A-Za-z0-9_]*)", decl_text)
            if var_match:
                raw_addr = var_match.group(1)
                var_addr = re.sub(r"\s+", "", raw_addr).split(",")[0] if raw_addr else None
                var_name = var_match.group(2)
        if module_vars is not None and (
            group_arg is not None
            or binding_arg is not None
            or var_addr in {"uniform", "storage"}
        ):
            module_vars.append(
                ModuleVarItem(
                    line=binding_line or offset_to_line(line_starts, item_start),
                    group=group_arg,
                    binding=binding_arg,
                    addr_space=var_addr,
                    var_name=var_name,
                    type_name=var_type,
                    guard=effective_guard,
                )
            )
        if group_arg is not None and binding_arg is not None:
            bindings.append(
                BindingItem(
                    line=binding_line or offset_to_line(line_starts, item_start),
                    group=group_arg,
                    binding=binding_arg,
                    var_name=var_name,
                    guard=effective_guard,
                    addr_space=var_addr,
                    type_name=var_type,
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


def _compute_loop_backedge_guard(
    loop_guard: BoolExpr,
    ctrl: dict[str, list[BoolExpr]],
) -> BoolExpr:
    """Return the compile-time guard under which a loop can reach its back-edge."""
    exits = ctrl["exits"]
    if not exits:
        return loop_guard
    fallthrough = bool_and(loop_guard, bool_not(bool_or(*exits)))
    continues = ctrl["continues"]
    if not continues:
        return fallthrough
    return bool_and(loop_guard, bool_or(fallthrough, *continues))


def _scan_function_events(
    clean: str,
    start: int,
    end: int,
    scope_guard: BoolExpr,
    line_starts: list[int],
    events: list[DiscardEvent | CallEvent],
    depth: int = 0,
    loop_spans: list[tuple[int, int, BoolExpr]] | None = None,
    loop_ctrl: dict[str, list[BoolExpr]] | None = None,
    at_loop_top: bool = False,
) -> None:
    """Walk statements in a function body, preserving @if/@elif/@else guards."""
    if depth > MAX_NESTING_DEPTH:
        raise ShaderParseDepthError(
            f"function block nesting depth exceeds {MAX_NESTING_DEPTH}"
        )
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
                clean,
                pos + 1,
                close,
                effective_guard,
                line_starts,
                events,
                depth + 1,
                loop_spans,
                loop_ctrl,
                at_loop_top,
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
            close = match_delim(clean, brace_at, end, "{", "}")
            kw_match = IDENT_RE.match(clean, stmt_start)
            kw = kw_match.group(0) if kw_match else ""
            if kw == "for":
                inner_ctrl: dict[str, list[BoolExpr]] = {"exits": [], "continues": []}
                header_open = skip_ws(clean, kw_match.end(), brace_at)
                if header_open < brace_at and clean[header_open] == "(":
                    header_close = match_delim(clean, header_open, brace_at, "(", ")")
                    parts = _split_top_level_semis(clean[header_open + 1:header_close])
                    if parts:
                        init_off, init_seg = parts[0]
                        init_abs = header_open + 1 + init_off
                        _record_inline_events(
                            clean, init_abs, init_abs + len(init_seg), effective_guard, line_starts, events
                        )
                    loop_start = len(events)
                    if len(parts) > 1:
                        cond_off, cond_seg = parts[1]
                        cond_abs = header_open + 1 + cond_off
                        _record_inline_events(
                            clean, cond_abs, cond_abs + len(cond_seg), effective_guard, line_starts, events
                        )
                    _scan_function_events(
                        clean,
                        brace_at + 1,
                        close,
                        effective_guard,
                        line_starts,
                        events,
                        depth + 1,
                        loop_spans,
                        inner_ctrl,
                        True,
                    )
                    for part_off, part_seg in parts[2:]:
                        part_abs = header_open + 1 + part_off
                        _record_inline_events(
                            clean, part_abs, part_abs + len(part_seg), effective_guard, line_starts, events
                        )
                else:
                    loop_start = len(events)
                    _record_inline_events(
                        clean, stmt_start, brace_at, effective_guard, line_starts, events
                    )
                    _scan_function_events(
                        clean,
                        brace_at + 1,
                        close,
                        effective_guard,
                        line_starts,
                        events,
                        depth + 1,
                        loop_spans,
                        inner_ctrl,
                        True,
                    )
                backedge_guard = _compute_loop_backedge_guard(effective_guard, inner_ctrl)
                if loop_spans is not None and len(events) > loop_start and is_satisfiable(backedge_guard):
                    loop_spans.append((loop_start, len(events), backedge_guard))
                update_chain()
                pos = close + 1
                continue
            if kw in {"while", "loop"}:
                inner_ctrl = {"exits": [], "continues": []}
                loop_start = len(events)
                _record_inline_events(
                    clean, stmt_start, brace_at, effective_guard, line_starts, events
                )
                _scan_function_events(
                    clean,
                    brace_at + 1,
                    close,
                    effective_guard,
                    line_starts,
                    events,
                    depth + 1,
                    loop_spans,
                    inner_ctrl,
                    True,
                )
                backedge_guard = _compute_loop_backedge_guard(effective_guard, inner_ctrl)
                if loop_spans is not None and len(events) > loop_start and is_satisfiable(backedge_guard):
                    loop_spans.append((loop_start, len(events), backedge_guard))
                update_chain()
                pos = close + 1
                continue
            # Header (e.g. `if textureSample(...) < 0.42`) runs BEFORE the block body!
            _record_inline_events(
                clean, stmt_start, brace_at, effective_guard, line_starts, events
            )
            _scan_function_events(
                clean,
                brace_at + 1,
                close,
                effective_guard,
                line_starts,
                events,
                depth + 1,
                loop_spans,
                loop_ctrl,
                False,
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
                    clean,
                    else_brace + 1,
                    else_close,
                    effective_guard,
                    line_starts,
                    events,
                    depth + 1,
                    loop_spans,
                    loop_ctrl,
                    False,
                )
                cur = else_close + 1
            update_chain()
            pos = cur
            continue

        stmt_end = (semi_at + 1) if semi_at is not None else end
        _record_inline_events(
            clean, stmt_start, stmt_end, effective_guard, line_starts, events
        )
        if loop_ctrl is not None:
            stmt_body_end = semi_at if semi_at is not None else end
            stmt_body = clean[stmt_start:stmt_body_end].strip()
            if CONTINUE_STMT_RE.match(stmt_body):
                prior_exit = bool_or(*loop_ctrl["exits"]) if loop_ctrl["exits"] else FALSE_EXPR
                active_cont = bool_and(effective_guard, bool_not(prior_exit))
                if is_satisfiable(active_cont):
                    loop_ctrl["continues"].append(active_cont)
            elif at_loop_top and (BREAK_STMT_RE.match(stmt_body) or RETURN_STMT_RE.match(stmt_body)):
                loop_ctrl["exits"].append(effective_guard)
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
        loop_spans: list[tuple[int, int, BoolExpr]] = []
        _scan_function_events(
            clean, fn.body_start, fn.body_end, fn.guard, line_starts, events, 0, loop_spans
        )
        prior_discards: list[DiscardEvent] = []
        for idx, ev in enumerate(events):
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
            flagged = False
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
                    flagged = True
                    break
            if not flagged and loop_spans:
                max_hi = max((hi for lo, hi, _ in loop_spans if lo <= idx < hi), default=0)
                for d_idx in range(idx + 1, max_hi):
                    later = events[d_idx]
                    if not isinstance(later, DiscardEvent) or are_mutually_exclusive(later.guard, ev.guard):
                        continue
                    if any(
                        bg == TRUE_EXPR or is_satisfiable(bool_and(ev.guard, later.guard, bg))
                        for lo, hi, bg in loop_spans
                        if lo <= idx < d_idx < hi
                    ):
                        findings.append(
                            Finding(
                                rule="discard-uniformity",
                                severity="error",
                                line=ev.line,
                                message=(
                                    f"'{ev.name}()' in fn '{fn.name}' can execute after "
                                    f"'discard;' on line {later.line} via loop back-edge "
                                    f"(WGSL uniformity hazard)"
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


def _check_smoothstep_in_span(
    clean: str,
    start: int,
    end: int,
    constants: ConstScope,
    line_starts: list[int],
    findings: list[Finding],
) -> None:
    span = clean[start:end]
    for match in SMOOTHSTEP_RE.finditer(span):
        abs_start = start + match.start()
        open_idx = start + match.end() - 1
        close_idx = match_delim(clean, open_idx, end, "(", ")")
        inner = clean[open_idx + 1:close_idx]
        args = split_top_level_args(inner)
        if len(args) != 3 or any(not arg for arg in args):
            continue
        edge0_raw, edge1_raw, _ = args
        line = offset_to_line(line_starts, abs_start)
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


def _apply_local_decl(
    stmt_text: str,
    has_cond_attr: bool,
    local_env: ConstScope,
    declared_here: set[str],
) -> None:
    """Update `local_env` with a local `const`, `let`, or `var` declaration."""
    stripped = stmt_text.strip()
    parsed_const = _parse_const_stmt(stripped)
    if parsed_const is not None:
        name, type_ann, expr = parsed_const
        if name in declared_here or (has_cond_attr and name in local_env):
            local_env[name] = None
        else:
            val = _eval_const_expr(expr, local_env)
            local_env[name] = (
                _coerce_const_type(val, type_ann) if val is not None else None
            )
        declared_here.add(name)
        return
    let_match = LET_STMT_RE.match(stripped)
    if let_match:
        name = let_match.group(1)
        local_env[name] = None
        declared_here.add(name)
        return
    var_match = VAR_STMT_RE.match(stripped)
    if var_match:
        name = var_match.group(1)
        local_env[name] = None
        declared_here.add(name)


def _check_smoothstep_in_block(
    clean: str,
    start: int,
    end: int,
    env: ConstScope,
    line_starts: list[int],
    findings: list[Finding],
    depth: int = 0,
) -> None:
    """Audit `smoothstep(...)` inside a lexical block with scoped `const` resolution."""
    if depth > MAX_NESTING_DEPTH:
        raise ShaderParseDepthError(
            f"function block nesting depth exceeds {MAX_NESTING_DEPTH}"
        )
    local_env: ConstScope = dict(env)
    declared_here: set[str] = set()
    pos = start

    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            continue

        has_cond_attr = False
        while pos < end and clean[pos] == "@":
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            attr_name = ident_match.group(0)
            if attr_name in {"if", "elif", "else"}:
                has_cond_attr = True
            _, next_pos = _read_attr_args(clean, ident_match.end(), end)
            pos = skip_ws(clean, next_pos, end)

        if pos >= end:
            break

        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            _check_smoothstep_in_block(
                clean, pos + 1, close, local_env, line_starts, findings, depth + 1
            )
            pos = close + 1
            continue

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
            close = match_delim(clean, brace_at, end, "{", "}")
            kw_match = IDENT_RE.match(clean, stmt_start)
            if kw_match and kw_match.group(0) == "for":
                header_open = skip_ws(clean, kw_match.end(), brace_at)
                if header_open < brace_at and clean[header_open] == "(":
                    header_close = match_delim(clean, header_open, brace_at, "(", ")")
                    loop_env: ConstScope = dict(local_env)
                    loop_declared: set[str] = set()
                    parts = _split_top_level_semis(clean[header_open + 1:header_close])
                    if parts:
                        init_off, init_seg = parts[0]
                        init_abs = header_open + 1 + init_off
                        _check_smoothstep_in_span(
                            clean,
                            init_abs,
                            init_abs + len(init_seg),
                            loop_env,
                            line_starts,
                            findings,
                        )
                        _apply_local_decl(init_seg, False, loop_env, loop_declared)
                    for part_off, part_seg in parts[1:]:
                        part_abs = header_open + 1 + part_off
                        _check_smoothstep_in_span(
                            clean,
                            part_abs,
                            part_abs + len(part_seg),
                            loop_env,
                            line_starts,
                            findings,
                        )
                    _check_smoothstep_in_block(
                        clean,
                        brace_at + 1,
                        close,
                        loop_env,
                        line_starts,
                        findings,
                        depth + 1,
                    )
                    pos = close + 1
                    continue
            _check_smoothstep_in_span(
                clean, stmt_start, brace_at, local_env, line_starts, findings
            )
            _check_smoothstep_in_block(
                clean, brace_at + 1, close, local_env, line_starts, findings, depth + 1
            )
            pos = close + 1
            continue

        stmt_body_end = semi_at if semi_at is not None else end
        stmt_end = (semi_at + 1) if semi_at is not None else end
        # Evaluate RHS / statement expressions BEFORE binding the declared name.
        _check_smoothstep_in_span(
            clean, stmt_start, stmt_body_end, local_env, line_starts, findings
        )
        _apply_local_decl(
            clean[stmt_start:stmt_body_end], has_cond_attr, local_env, declared_here
        )
        pos = stmt_end


def check_smoothstep_order(
    clean: str,
    constants: ConstScope,
    line_starts: list[int],
    findings: list[Finding],
    functions: list[FunctionItem] | None = None,
) -> None:
    if functions is None:
        _check_smoothstep_in_span(clean, 0, len(clean), constants, line_starts, findings)
        return

    # Check module-level smoothstep calls (outside all function bodies).
    body_ranges = sorted((fn.body_start, fn.body_end) for fn in functions)
    cursor = 0
    for body_start, body_end in body_ranges:
        if cursor < body_start:
            _check_smoothstep_in_span(
                clean, cursor, body_start, constants, line_starts, findings
            )
        cursor = max(cursor, body_end)
    if cursor < len(clean):
        _check_smoothstep_in_span(
            clean, cursor, len(clean), constants, line_starts, findings
        )

    # Check each function body with its own lexical scope and parameter shadowing.
    for fn in functions:
        fn_env: ConstScope = dict(constants)
        for param in fn.params:
            fn_env[param] = None
        _check_smoothstep_in_block(
            clean, fn.body_start, fn.body_end, fn_env, line_starts, findings, 0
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
# Hazard 5: Math domain guards (pow, acos, asin, sqrt)
# ---------------------------------------------------------------------------

def _strip_outer_parens(expr: str) -> str:
    s = expr.strip()
    while len(s) >= 2 and s[0] == "(" and match_delim(s, 0, len(s), "(", ")") == len(s) - 1:
        s = s[1:-1].strip()
    return s


def _const_all_ge(val: ConstValue | None, bound: float) -> bool:
    if val is None:
        return False
    if isinstance(val, tuple):
        return all(float(c) >= bound for c in val)
    return float(val) >= bound


def _const_all_gt(val: ConstValue | None, bound: float) -> bool:
    if val is None:
        return False
    if isinstance(val, tuple):
        return all(float(c) > bound for c in val)
    return float(val) > bound


def _const_all_le(val: ConstValue | None, bound: float) -> bool:
    if val is None:
        return False
    if isinstance(val, tuple):
        return all(float(c) <= bound for c in val)
    return float(val) <= bound


def _const_any_le(val: ConstValue | None, bound: float) -> bool:
    if val is None:
        return False
    if isinstance(val, tuple):
        return any(float(c) <= bound for c in val)
    return float(val) <= bound


def _match_top_call(expr: str) -> tuple[str, list[str]] | None:
    s = _strip_outer_parens(expr)
    m = re.match(r"^([A-Za-z_][A-Za-z0-9_]*)\s*\(", s)
    if not m:
        return None
    open_idx = m.end() - 1
    close_idx = match_delim(s, open_idx, len(s), "(", ")")
    if close_idx != len(s) - 1:
        return None
    return m.group(1), split_top_level_args(s[open_idx + 1:close_idx])


def _split_top_level_add_sub(expr: str) -> list[tuple[str, str]]:
    """Split `expr` into top-level `(sign, term)` pairs outside parens/brackets."""
    s = _strip_outer_parens(expr)
    terms: list[tuple[str, str]] = []
    paren = brack = brace = 0
    sign = "+"
    start = 0
    i = 0
    while i < len(s):
        ch = s[i]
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
        elif ch in "+-" and paren == 0 and brack == 0 and brace == 0:
            prev = s[:i].rstrip()
            # Ignore exponent signs (1e-5) and unary signs after operators.
            if prev and prev[-1] not in "+-*/(,=<>" and not re.search(r"[0-9][eE]$", prev):
                terms.append((sign, s[start:i].strip()))
                sign = ch
                start = i + 1
        i += 1
    tail = s[start:].strip()
    if tail:
        terms.append((sign, tail))
    return terms


def _split_top_level_mul_div(expr: str) -> list[tuple[str, str]]:
    """Split `expr` into top-level `(op, factor)` pairs (`*` or `/`) outside parens/brackets."""
    s = _strip_outer_parens(expr)
    factors: list[tuple[str, str]] = []
    paren = brack = brace = 0
    op = "*"
    start = 0
    for i, ch in enumerate(s):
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
        elif ch in "*/" and paren == 0 and brack == 0 and brace == 0:
            factors.append((op, s[start:i].strip()))
            op = ch
            start = i + 1
    tail = s[start:].strip()
    if tail:
        factors.append((op, tail))
    return factors


def _is_unit_interval_expr(
    expr: str,
    constants: ConstScope,
    unit_vars: set[str],
    depth: int = 0,
    nonneg_vars: set[str] | None = None,
    pos_vars: set[str] | None = None,
) -> bool:
    """Return True when `expr` is statically known to lie in [0.0, 1.0]."""
    if depth > 16:
        return False
    s = _strip_outer_parens(expr)
    val = _eval_const_expr(s, constants)
    if _const_all_ge(val, 0.0) and _const_all_le(val, 1.0):
        return True
    if s in unit_vars:
        return True
    known_nonneg = nonneg_vars if nonneg_vars is not None else set()
    known_pos = pos_vars if pos_vars is not None else set()
    call = _match_top_call(s)
    if call is not None:
        name, args = call
        if name in {"saturate", "smoothstep"}:
            return True
        if name == "clamp" and len(args) == 3:
            lo = _eval_const_expr(args[1], constants)
            hi = _eval_const_expr(args[2], constants)
            return _const_all_ge(lo, 0.0) and _const_all_le(hi, 1.0)
        if name == "min" and len(args) == 2:
            # min(a, b) is in [0, 1] only when BOTH args are >= 0 and at least one is <= 1.
            if not (
                _is_nonneg_expr(args[0], constants, unit_vars, known_nonneg, depth + 1, known_pos)
                and _is_nonneg_expr(args[1], constants, unit_vars, known_nonneg, depth + 1, known_pos)
            ):
                return False
            v0 = _eval_const_expr(args[0], constants)
            v1 = _eval_const_expr(args[1], constants)
            return (
                _const_all_le(v0, 1.0)
                or _const_all_le(v1, 1.0)
                or _is_unit_interval_expr(
                    args[0], constants, unit_vars, depth + 1, known_nonneg, known_pos
                )
                or _is_unit_interval_expr(
                    args[1], constants, unit_vars, depth + 1, known_nonneg, known_pos
                )
            )
    return False


def _is_signed_unit_expr(
    expr: str,
    constants: ConstScope,
    unit_vars: set[str],
    signed_unit_vars: set[str],
    depth: int = 0,
) -> bool:
    """Return True when `expr` is statically guarded to [-1.0, 1.0] (for acos/asin)."""
    if depth > 16:
        return False
    s = _strip_outer_parens(expr)
    val = _eval_const_expr(s, constants)
    if _const_all_ge(val, -1.0) and _const_all_le(val, 1.0):
        return True
    if s in signed_unit_vars or s in unit_vars:
        return True
    call = _match_top_call(s)
    if call is not None:
        name, args = call
        if name in {"saturate", "smoothstep"}:
            return True
        if name == "clamp" and len(args) == 3:
            lo = _eval_const_expr(args[1], constants)
            hi = _eval_const_expr(args[2], constants)
            return _const_all_ge(lo, -1.0) and _const_all_le(hi, 1.0)
    return False


def _is_nonneg_expr(
    expr: str,
    constants: ConstScope,
    unit_vars: set[str],
    nonneg_vars: set[str],
    depth: int = 0,
    pos_vars: set[str] | None = None,
) -> bool:
    """Return True when `expr` is statically guarded >= 0.0 (for sqrt/pow base)."""
    if depth > 16:
        return False
    s = _strip_outer_parens(expr)
    val = _eval_const_expr(s, constants)
    if _const_all_ge(val, 0.0):
        return True
    known_pos = pos_vars if pos_vars is not None else set()
    if s in nonneg_vars or s in unit_vars or s in known_pos:
        return True
    call = _match_top_call(s)
    if call is not None:
        name, args = call
        if name in {"saturate", "abs", "length", "distance", "sqrt", "exp", "exp2", "smoothstep"}:
            return True
        if name == "inverseSqrt" and len(args) == 1:
            return _is_strictly_pos_expr(
                args[0], constants, known_pos, depth + 1, unit_vars, nonneg_vars
            )
        if name == "max" and len(args) == 2:
            return any(
                _is_nonneg_expr(arg, constants, unit_vars, nonneg_vars, depth + 1, known_pos)
                for arg in args
            )
        if name == "min" and len(args) == 2:
            return all(
                _is_nonneg_expr(arg, constants, unit_vars, nonneg_vars, depth + 1, known_pos)
                for arg in args
            )
        if name == "clamp" and len(args) == 3:
            lo = _eval_const_expr(args[1], constants)
            return _const_all_ge(lo, 0.0) or _is_nonneg_expr(
                args[1], constants, unit_vars, nonneg_vars, depth + 1, known_pos
            )
        if name == "dot" and len(args) == 2:
            if re.sub(r"\s+", "", args[0]) == re.sub(r"\s+", "", args[1]):
                return True
        if name == "mix" and len(args) == 3:
            return (
                _is_nonneg_expr(args[0], constants, unit_vars, nonneg_vars, depth + 1, known_pos)
                and _is_nonneg_expr(args[1], constants, unit_vars, nonneg_vars, depth + 1, known_pos)
                and _is_unit_interval_expr(
                    args[2], constants, unit_vars, depth + 1, nonneg_vars, known_pos
                )
            )
        if name == "select" and len(args) == 3:
            return (
                _is_nonneg_expr(args[0], constants, unit_vars, nonneg_vars, depth + 1, known_pos)
                and _is_nonneg_expr(args[1], constants, unit_vars, nonneg_vars, depth + 1, known_pos)
            )
    # Handle `1.0 - x` when `x` is statically known to be in [0, 1].
    terms = _split_top_level_add_sub(s)
    if len(terms) == 2 and terms[0][0] == "+" and terms[1][0] == "-":
        v0 = _eval_const_expr(terms[0][1], constants)
        if _const_all_ge(v0, 1.0) and _is_unit_interval_expr(
            terms[1][1], constants, unit_vars, depth + 1, nonneg_vars, known_pos
        ):
            return True
    if len(terms) > 1 and all(sign == "+" for sign, _ in terms):
        if all(
            _is_nonneg_expr(term, constants, unit_vars, nonneg_vars, depth + 1, known_pos)
            for _, term in terms
        ):
            return True
    # Handle top-level multiplication of identical factors (`x * x`) or provably
    # nonnegative products / strictly-positive-divisor quotients.
    if len(terms) == 1:
        factors = _split_top_level_mul_div(s)
        if len(factors) > 1 and all(f for _, f in factors):
            if (
                len(factors) == 2
                and factors[0][0] == "*"
                and factors[1][0] == "*"
                and re.sub(r"\s+", "", factors[0][1]) == re.sub(r"\s+", "", factors[1][1])
            ):
                return True
            if all(
                (
                    _is_nonneg_expr(f, constants, unit_vars, nonneg_vars, depth + 1, known_pos)
                    if op == "*"
                    else _is_strictly_pos_expr(
                        f, constants, known_pos, depth + 1, unit_vars, nonneg_vars
                    )
                )
                for op, f in factors
            ):
                return True
    return False


def _is_strictly_pos_expr(
    expr: str,
    constants: ConstScope,
    pos_vars: set[str],
    depth: int = 0,
    unit_vars: set[str] | None = None,
    nonneg_vars: set[str] | None = None,
) -> bool:
    """Return True when `expr` is statically guarded > 0.0 (for inverseSqrt/log/log2/pow)."""
    if depth > 16:
        return False
    s = _strip_outer_parens(expr)
    val = _eval_const_expr(s, constants)
    if _const_all_gt(val, 0.0):
        return True
    if s in pos_vars:
        return True
    known_unit = unit_vars if unit_vars is not None else set()
    known_nonneg = nonneg_vars if nonneg_vars is not None else set()
    call = _match_top_call(s)
    if call is not None:
        name, args = call
        if name in {"exp", "exp2"}:
            return True
        if name in {"sqrt", "inverseSqrt"} and len(args) == 1:
            return _is_strictly_pos_expr(
                args[0], constants, pos_vars, depth + 1, known_unit, known_nonneg
            )
        if name == "max" and len(args) == 2:
            return any(
                _is_strictly_pos_expr(
                    arg, constants, pos_vars, depth + 1, known_unit, known_nonneg
                )
                for arg in args
            )
        if name == "min" and len(args) == 2:
            return all(
                _is_strictly_pos_expr(
                    arg, constants, pos_vars, depth + 1, known_unit, known_nonneg
                )
                for arg in args
            )
        if name == "clamp" and len(args) == 3:
            hi = _eval_const_expr(args[2], constants)
            return _is_strictly_pos_expr(
                args[1], constants, pos_vars, depth + 1, known_unit, known_nonneg
            ) and (hi is None or _const_all_gt(hi, 0.0))
        if name == "mix" and len(args) == 3:
            return (
                _is_strictly_pos_expr(
                    args[0], constants, pos_vars, depth + 1, known_unit, known_nonneg
                )
                and _is_strictly_pos_expr(
                    args[1], constants, pos_vars, depth + 1, known_unit, known_nonneg
                )
                and _is_unit_interval_expr(
                    args[2], constants, known_unit, depth + 1, known_nonneg, pos_vars
                )
            )
        if name == "select" and len(args) == 3:
            return _is_strictly_pos_expr(
                args[0], constants, pos_vars, depth + 1, known_unit, known_nonneg
            ) and _is_strictly_pos_expr(
                args[1], constants, pos_vars, depth + 1, known_unit, known_nonneg
            )
    terms = _split_top_level_add_sub(s)
    if len(terms) > 1 and all(sign == "+" for sign, _ in terms):
        if all(
            _is_nonneg_expr(
                term, constants, known_unit, known_nonneg, depth + 1, pos_vars
            )
            for _, term in terms
        ) and any(
            _is_strictly_pos_expr(
                term, constants, pos_vars, depth + 1, known_unit, known_nonneg
            )
            for _, term in terms
        ):
            return True
    if len(terms) == 1:
        factors = _split_top_level_mul_div(s)
        if len(factors) > 1 and all(
            f
            and _is_strictly_pos_expr(
                f, constants, pos_vars, depth + 1, known_unit, known_nonneg
            )
            for _, f in factors
        ):
            return True
    return False


_FN_DECL_PREFIX_RE = re.compile(r"\bfn\s+$")
ASSIGN_IDENT_RE = re.compile(
    r"^([A-Za-z_][A-Za-z0-9_]*)\s*(?:[+\-*/%&|^]|<<|>>)?=(?!=)"
)
DISCARD_STMT_RE = re.compile(r"^discard$")


def _split_top_level_logical_or(expr: str) -> list[str]:
    """Split `expr` into top-level `||` disjuncts outside parens/brackets."""
    s = _strip_outer_parens(expr)
    parts: list[str] = []
    paren = brack = brace = 0
    start = 0
    i = 0
    while i < len(s):
        ch = s[i]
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
        elif (
            paren == 0
            and brack == 0
            and brace == 0
            and ch == "|"
            and i + 1 < len(s)
            and s[i + 1] == "|"
        ):
            clause = s[start:i].strip()
            if clause:
                parts.append(clause)
            start = i + 2
            i += 2
            continue
        i += 1
    tail = s[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def _split_top_level_comparison(expr: str) -> tuple[str, str, str] | None:
    """Parse a top-level `<`, `<=`, `>`, or `>=` comparison into `(lhs, op, rhs)`."""
    s = _strip_outer_parens(expr)
    paren = brack = brace = 0
    i = 0
    found: tuple[str, str, str] | None = None
    while i < len(s):
        ch = s[i]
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
        elif paren == 0 and brack == 0 and brace == 0 and ch in "<>":
            # Skip shift operators (`<<`, `>>`) and arrows (`->`)
            if i > 0 and s[i - 1] in ("-", "<", ">"):
                i += 1
                continue
            if i + 1 < len(s) and s[i + 1] == ch:
                i += 2
                continue
            if i + 1 < len(s) and s[i + 1] == "=":
                op = ch + "="
                rhs_start = i + 2
            else:
                op = ch
                rhs_start = i + 1
            if found is not None:
                return None
            found = (s[:i].strip(), op, s[rhs_start:].strip())
            i = rhs_start
            continue
        elif (
            paren == 0
            and brack == 0
            and brace == 0
            and ch == "&"
            and i + 1 < len(s)
            and s[i + 1] == "&"
        ):
            # Conjunction inside a disjunct cannot simply negate into independent facts.
            return None
        i += 1
    return found


def _block_unconditionally_exits(clean: str, start: int, end: int) -> bool:
    """Return True if a block contains an unconditional top-level return/discard/break/continue."""
    pos = start
    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            continue
        has_cond_attr = False
        while pos < end and clean[pos] == "@":
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            if ident_match.group(0) in {"if", "elif", "else"}:
                has_cond_attr = True
            _, next_pos = _read_attr_args(clean, ident_match.end(), end)
            pos = skip_ws(clean, next_pos, end)
        if pos >= end:
            break
        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            if not has_cond_attr and _block_unconditionally_exits(clean, pos + 1, close):
                return True
            pos = close + 1
            continue
        paren = brack = 0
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
            close = match_delim(clean, brace_at, end, "{", "}")
            pos = close + 1
            continue
        stmt_body_end = semi_at if semi_at is not None else end
        stmt = clean[pos:stmt_body_end].strip()
        if not has_cond_attr and (
            RETURN_STMT_RE.match(stmt)
            or DISCARD_STMT_RE.match(stmt)
            or BREAK_STMT_RE.match(stmt)
            or CONTINUE_STMT_RE.match(stmt)
        ):
            return True
        pos = (semi_at + 1) if semi_at is not None else end
    return False


def _apply_negated_guard_bounds(
    cond_text: str,
    local_consts: ConstScope,
    local_unit: set[str],
    local_nonneg: set[str],
    local_pos: set[str],
    immutable_vars: set[str] | None = None,
) -> None:
    """Refine `local_nonneg`/`local_pos` after falling past `if <cond> { return; }`.

    Restricted strictly to immutable bindings (`let`, `const`, and formal
    function parameters) so mutable `var` bindings cannot carry stale guard
    facts past reassignments, pointer mutations, or loop back-edges.
    """
    if not immutable_vars:
        return
    for clause in _split_top_level_logical_or(cond_text):
        cmp_parts = _split_top_level_comparison(clause)
        if cmp_parts is None:
            continue
        lhs, op, rhs = cmp_parts
        # Normalize `rhs >= ident` -> `ident <= rhs` and `rhs > ident` -> `ident < rhs`.
        if op in {">=", ">"} and IDENT_RE.fullmatch(rhs) and not IDENT_RE.fullmatch(lhs):
            lhs, rhs = rhs, lhs
            op = "<=" if op == ">=" else "<"
        if not IDENT_RE.fullmatch(lhs) or lhs not in immutable_vars:
            continue
        if op == "<=":
            # Negation: lhs > rhs
            if _is_nonneg_expr(rhs, local_consts, local_unit, local_nonneg, 0, local_pos):
                local_pos.add(lhs)
                local_nonneg.add(lhs)
        elif op == "<":
            # Negation: lhs >= rhs
            if _is_strictly_pos_expr(
                rhs, local_consts, local_pos, 0, local_unit, local_nonneg
            ):
                local_pos.add(lhs)
                local_nonneg.add(lhs)
            elif _is_nonneg_expr(
                rhs, local_consts, local_unit, local_nonneg, 0, local_pos
            ):
                local_nonneg.add(lhs)


def _check_math_domain_in_span(
    clean: str,
    start: int,
    end: int,
    constants: ConstScope,
    unit_vars: set[str],
    signed_unit_vars: set[str],
    nonneg_vars: set[str],
    pos_vars: set[str],
    line_starts: list[int],
    findings: list[Finding],
    helper_call_re: re.Pattern[str] | None = None,
    helper_call_sites: dict[str, list[list[tuple[bool, bool, bool, bool]]]] | None = None,
) -> None:
    span = clean[start:end]
    if helper_call_re is not None and helper_call_sites is not None:
        for call_m in helper_call_re.finditer(span):
            fn_name = call_m.group(1)
            abs_call = start + call_m.start()
            prefix = clean[max(0, abs_call - 16):abs_call]
            if _FN_DECL_PREFIX_RE.search(prefix):
                continue
            c_open = start + call_m.end() - 1
            c_close = match_delim(clean, c_open, end, "(", ")")
            c_args = split_top_level_args(clean[c_open + 1:c_close])
            arg_bounds = [
                (
                    _is_unit_interval_expr(a, constants, unit_vars, 0, nonneg_vars, pos_vars),
                    _is_signed_unit_expr(a, constants, unit_vars, signed_unit_vars),
                    _is_nonneg_expr(a, constants, unit_vars, nonneg_vars, 0, pos_vars),
                    _is_strictly_pos_expr(a, constants, pos_vars, 0, unit_vars, nonneg_vars),
                )
                for a in c_args
            ]
            helper_call_sites.setdefault(fn_name, []).append(arg_bounds)

    for match in MATH_DOMAIN_RE.finditer(span):
        fn_name = match.group(1)
        abs_start = start + match.start()
        open_idx = start + match.end() - 1
        close_idx = match_delim(clean, open_idx, end, "(", ")")
        inner = clean[open_idx + 1:close_idx]
        args = split_top_level_args(inner)
        line = offset_to_line(line_starts, abs_start)

        if fn_name in {"acos", "asin"}:
            if len(args) != 1 or not args[0]:
                continue
            if not _is_signed_unit_expr(args[0], constants, unit_vars, signed_unit_vars):
                findings.append(
                    Finding(
                        rule="math-domain-hazard",
                        severity="error",
                        line=line,
                        message=(
                            f"unguarded {fn_name}({args[0]}) — clamp input to "
                            f"[-1.0, 1.0] to avoid NaN outside domain"
                        ),
                    )
                )
        elif fn_name == "sqrt":
            if len(args) != 1 or not args[0]:
                continue
            if not _is_nonneg_expr(args[0], constants, unit_vars, nonneg_vars, 0, pos_vars):
                findings.append(
                    Finding(
                        rule="math-domain-hazard",
                        severity="error",
                        line=line,
                        message=(
                            f"unguarded sqrt({args[0]}) — guard input with "
                            f"max(..., 0.0) or saturate(...) to avoid NaN"
                        ),
                    )
                )
        elif fn_name in {"inverseSqrt", "log", "log2"}:
            if len(args) != 1 or not args[0]:
                continue
            if not _is_strictly_pos_expr(
                args[0], constants, pos_vars, 0, unit_vars, nonneg_vars
            ):
                findings.append(
                    Finding(
                        rule="math-domain-hazard",
                        severity="error",
                        line=line,
                        message=(
                            f"unguarded {fn_name}({args[0]}) — guard input strictly > 0.0 "
                            f"(e.g. max(..., 1e-6)) to avoid WGSL NaN/Inf"
                        ),
                    )
                )
        elif fn_name == "pow":
            if len(args) != 2 or not args[0] or not args[1]:
                continue
            base_arg, exp_arg = args[0], args[1]
            if not _is_nonneg_expr(base_arg, constants, unit_vars, nonneg_vars, 0, pos_vars):
                findings.append(
                    Finding(
                        rule="math-domain-hazard",
                        severity="error",
                        line=line,
                        message=(
                            f"unguarded pow({base_arg}, {exp_arg}) — clamp base "
                            f"with max(..., 0.0) or saturate(...) (WGSL NaN for base < 0)"
                        ),
                    )
                )
                continue
            exp_const = _eval_const_expr(exp_arg, constants)
            if _const_any_le(exp_const, 0.0) and not _is_strictly_pos_expr(
                base_arg, constants, pos_vars, 0, unit_vars, nonneg_vars
            ):
                findings.append(
                    Finding(
                        rule="math-domain-hazard",
                        severity="error",
                        line=line,
                        message=(
                            f"pow({base_arg}, {exp_arg}) has non-positive exponent "
                            f"with potentially zero base (pow(0, <=0) NaN hazard)"
                        ),
                    )
                )


LET_INIT_RE = re.compile(
    r"^(?:let|const)\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?::[^=]+)?=\s*(.+)$",
    re.DOTALL,
)
INC_DEC_PREFIX_RE = re.compile(
    r"(?:\+\+|--)\s*(?:[\(*]\s*)*([A-Za-z_][A-Za-z0-9_]*)\b"
)
INC_DEC_POSTFIX_RE = re.compile(
    r"\b([A-Za-z_][A-Za-z0-9_]*)\s*\)?(?:\s*(?:\.[A-Za-z_][A-Za-z0-9_]*|\[[^\]]*\]))*\s*(?:\+\+|--)"
)


def _extract_addr_taken_idents(span: str) -> set[str]:
    """Return identifiers whose address is taken via unary `&ident` in `span`."""
    taken: set[str] = set()
    n = len(span)
    i = 0
    while i < n:
        if span[i] != "&":
            i += 1
            continue
        if i + 1 < n and span[i + 1] in ("&", "="):
            i += 2
            continue
        if i > 0 and span[i - 1] == "&":
            i += 1
            continue
        prev_idx = i - 1
        while prev_idx >= 0 and span[prev_idx].isspace():
            prev_idx -= 1
        is_unary = True
        if prev_idx >= 0 and (span[prev_idx].isalnum() or span[prev_idx] in "_.)]"):
            word_start = prev_idx
            while word_start >= 0 and (
                span[word_start].isalnum() or span[word_start] == "_"
            ):
                word_start -= 1
            prev_word = span[word_start + 1:prev_idx + 1]
            if prev_word not in {"return"}:
                is_unary = False
        if is_unary:
            k = i + 1
            while k < n and (span[k].isspace() or span[k] in "(*"):
                k += 1
            m = IDENT_RE.match(span, k)
            if m:
                taken.add(m.group(0))
        i += 1
    return taken


def _extract_stmt_mutated_idents(stmt_text: str) -> set[str]:
    """Return identifiers mutated in `stmt_text` via assignment, `++`/`--`, or `&x`."""
    stmt = stmt_text.strip()
    if not stmt:
        return set()
    mutated = _extract_addr_taken_idents(stmt)
    for m in INC_DEC_PREFIX_RE.finditer(stmt):
        mutated.add(m.group(1))
    for m in INC_DEC_POSTFIX_RE.finditer(stmt):
        mutated.add(m.group(1))

    if LET_STMT_RE.match(stmt) or VAR_STMT_RE.match(stmt) or CONST_STMT_RE.match(stmt):
        return mutated

    paren = brack = brace = 0
    n = len(stmt)
    for i, ch in enumerate(stmt):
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
        elif ch == "=" and paren == 0 and brack == 0 and brace == 0:
            if i + 1 < n and stmt[i + 1] == "=":
                continue
            if i > 0 and stmt[i - 1] in ("!", "<", ">", "="):
                if not (i >= 2 and stmt[i - 2:i] in ("<<", ">>")):
                    continue
            lhs_end = i
            if i >= 2 and stmt[i - 2:i] in ("<<", ">>"):
                lhs_end = i - 2
            elif i >= 1 and stmt[i - 1] in "+-*/%&|^":
                lhs_end = i - 1
            lhs = stmt[:lhs_end].lstrip()
            while lhs and lhs[0] in "(*":
                lhs = lhs[1:].lstrip()
            m_lhs = IDENT_RE.match(lhs)
            if m_lhs:
                mutated.add(m_lhs.group(0))
            break
    return mutated


def _collect_outer_mutations_in_block(
    clean: str,
    start: int,
    end: int,
    depth: int = 0,
) -> set[str]:
    """Return identifiers mutated in `start..end` prior to any local declaration."""
    if depth > MAX_NESTING_DEPTH:
        raise ShaderParseDepthError(
            f"function block nesting depth exceeds {MAX_NESTING_DEPTH}"
        )
    declared_here: set[str] = set()
    outer_mutated: set[str] = set()
    pos = start

    def record_stmt(seg: str, decl_set: set[str]) -> None:
        stripped = seg.strip()
        if not stripped:
            return
        for name in _extract_stmt_mutated_idents(stripped):
            if name not in decl_set:
                outer_mutated.add(name)
        for decl_re in (CONST_STMT_RE, LET_STMT_RE, VAR_STMT_RE):
            dm = decl_re.match(stripped)
            if dm:
                decl_set.add(dm.group(1))
                break

    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            continue
        while pos < end and clean[pos] == "@":
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            _, next_pos = _read_attr_args(clean, ident_match.end(), end)
            pos = skip_ws(clean, next_pos, end)
        if pos >= end:
            break
        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            for name in _collect_outer_mutations_in_block(
                clean, pos + 1, close, depth + 1
            ):
                if name not in declared_here:
                    outer_mutated.add(name)
            pos = close + 1
            continue

        stmt_start = pos
        paren = brack = 0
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
            close = match_delim(clean, brace_at, end, "{", "}")
            kw_match = IDENT_RE.match(clean, stmt_start)
            if kw_match and kw_match.group(0) == "for":
                header_open = skip_ws(clean, kw_match.end(), brace_at)
                if header_open < brace_at and clean[header_open] == "(":
                    header_close = match_delim(clean, header_open, brace_at, "(", ")")
                    loop_decls = set(declared_here)
                    parts = _split_top_level_semis(clean[header_open + 1:header_close])
                    for _, seg in parts:
                        record_stmt(seg, loop_decls)
                    for name in _collect_outer_mutations_in_block(
                        clean, brace_at + 1, close, depth + 1
                    ):
                        if name not in loop_decls:
                            outer_mutated.add(name)
                    pos = close + 1
                    continue
            hdr = clean[stmt_start:brace_at]
            for name in _extract_addr_taken_idents(hdr):
                if name not in declared_here:
                    outer_mutated.add(name)
            for m in INC_DEC_PREFIX_RE.finditer(hdr):
                if m.group(1) not in declared_here:
                    outer_mutated.add(m.group(1))
            for m in INC_DEC_POSTFIX_RE.finditer(hdr):
                if m.group(1) not in declared_here:
                    outer_mutated.add(m.group(1))
            for name in _collect_outer_mutations_in_block(
                clean, brace_at + 1, close, depth + 1
            ):
                if name not in declared_here:
                    outer_mutated.add(name)
            pos = close + 1
            continue

        stmt_body_end = semi_at if semi_at is not None else end
        record_stmt(clean[stmt_start:stmt_body_end], declared_here)
        pos = (semi_at + 1) if semi_at is not None else end

    return outer_mutated


def _invalidate_math_ident(
    name: str,
    local_consts: ConstScope,
    local_unit: set[str],
    local_signed: set[str],
    local_nonneg: set[str],
    local_pos: set[str],
    local_immutable: set[str],
) -> None:
    local_unit.discard(name)
    local_signed.discard(name)
    local_nonneg.discard(name)
    local_pos.discard(name)
    local_immutable.discard(name)
    if name in local_consts:
        local_consts[name] = None


def _apply_math_local_decl(
    stmt_text: str,
    has_cond_attr: bool,
    local_consts: ConstScope,
    declared_here: set[str],
    local_unit: set[str],
    local_signed: set[str],
    local_nonneg: set[str],
    local_pos: set[str],
    local_immutable: set[str] | None = None,
    outer_mutated: set[str] | None = None,
) -> None:
    """Update local constant values, immutability, and math-domain sets."""
    stmt = stmt_text.strip()
    imm = local_immutable if local_immutable is not None else set()
    for mut_name in _extract_stmt_mutated_idents(stmt):
        _invalidate_math_ident(
            mut_name,
            local_consts,
            local_unit,
            local_signed,
            local_nonneg,
            local_pos,
            imm,
        )
        if outer_mutated is not None and mut_name not in declared_here:
            outer_mutated.add(mut_name)

    m_let = LET_INIT_RE.match(stmt)
    if m_let:
        name, rhs = m_let.group(1), m_let.group(2).strip()
        rhs_unit = _is_unit_interval_expr(
            rhs, local_consts, local_unit, 0, local_nonneg, local_pos
        )
        rhs_signed = rhs_unit or _is_signed_unit_expr(rhs, local_consts, local_unit, local_signed)
        rhs_nonneg = rhs_unit or _is_nonneg_expr(
            rhs, local_consts, local_unit, local_nonneg, 0, local_pos
        )
        rhs_pos = _is_strictly_pos_expr(
            rhs, local_consts, local_pos, 0, local_unit, local_nonneg
        )
        ambiguous_cond = name in declared_here or (has_cond_attr and name in local_consts)
        _apply_local_decl(stmt, has_cond_attr, local_consts, declared_here)
        local_unit.discard(name)
        local_signed.discard(name)
        local_nonneg.discard(name)
        local_pos.discard(name)
        if ambiguous_cond:
            imm.discard(name)
        else:
            imm.add(name)
            if rhs_unit:
                local_unit.add(name)
            if rhs_signed:
                local_signed.add(name)
            if rhs_nonneg or rhs_pos:
                local_nonneg.add(name)
            if rhs_pos:
                local_pos.add(name)
        return
    m_let_any = LET_STMT_RE.match(stmt)
    if m_let_any:
        name = m_let_any.group(1)
        ambiguous_cond = name in declared_here or (has_cond_attr and name in local_consts)
        _apply_local_decl(stmt, has_cond_attr, local_consts, declared_here)
        local_unit.discard(name)
        local_signed.discard(name)
        local_nonneg.discard(name)
        local_pos.discard(name)
        if ambiguous_cond:
            imm.discard(name)
        else:
            imm.add(name)
        return
    m_var = VAR_STMT_RE.match(stmt)
    if m_var:
        name = m_var.group(1)
        _apply_local_decl(stmt, has_cond_attr, local_consts, declared_here)
        local_unit.discard(name)
        local_signed.discard(name)
        local_nonneg.discard(name)
        local_pos.discard(name)
        imm.discard(name)
        return
    m_assign = ASSIGN_IDENT_RE.match(stmt)
    if m_assign:
        name = m_assign.group(1)
        _invalidate_math_ident(
            name,
            local_consts,
            local_unit,
            local_signed,
            local_nonneg,
            local_pos,
            imm,
        )
        if outer_mutated is not None and name not in declared_here:
            outer_mutated.add(name)


def _track_math_bounds_in_block(
    clean: str,
    start: int,
    end: int,
    constants: ConstScope,
    unit_vars: set[str],
    signed_unit_vars: set[str],
    nonneg_vars: set[str],
    pos_vars: set[str],
    line_starts: list[int],
    findings: list[Finding],
    depth: int = 0,
    helper_call_re: re.Pattern[str] | None = None,
    helper_call_sites: dict[str, list[list[tuple[bool, bool, bool, bool]]]] | None = None,
    immutable_vars: set[str] | None = None,
) -> set[str]:
    if depth > MAX_NESTING_DEPTH:
        raise ShaderParseDepthError(
            f"function block nesting depth exceeds {MAX_NESTING_DEPTH}"
        )
    local_consts = dict(constants)
    declared_here: set[str] = set()
    outer_mutated: set[str] = set()
    local_unit = set(unit_vars)
    local_signed = set(signed_unit_vars)
    local_nonneg = set(nonneg_vars)
    local_pos = set(pos_vars)
    local_immutable = set(immutable_vars) if immutable_vars is not None else set()
    pos = start

    def invalidate_outer_or_local(name: str) -> None:
        _invalidate_math_ident(
            name,
            local_consts,
            local_unit,
            local_signed,
            local_nonneg,
            local_pos,
            local_immutable,
        )
        if name not in declared_here:
            outer_mutated.add(name)

    while pos < end:
        pos = skip_ws(clean, pos, end)
        if pos >= end:
            break
        if clean[pos] == ";":
            pos += 1
            continue
        has_cond_attr = False
        while pos < end and clean[pos] == "@":
            ident_match = IDENT_RE.match(clean, pos + 1)
            if not ident_match:
                pos += 1
                break
            if ident_match.group(0) in {"if", "elif", "else"}:
                has_cond_attr = True
            _, next_pos = _read_attr_args(clean, ident_match.end(), end)
            pos = skip_ws(clean, next_pos, end)
        if pos >= end:
            break
        if clean[pos] == "{":
            close = match_delim(clean, pos, end, "{", "}")
            child_muts = _track_math_bounds_in_block(
                clean,
                pos + 1,
                close,
                local_consts,
                local_unit,
                local_signed,
                local_nonneg,
                local_pos,
                line_starts,
                findings,
                depth + 1,
                helper_call_re,
                helper_call_sites,
                local_immutable,
            )
            for mut_name in child_muts:
                invalidate_outer_or_local(mut_name)
            pos = close + 1
            continue

        stmt_start = pos
        paren = brack = 0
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
            close = match_delim(clean, brace_at, end, "{", "}")
            kw_match = IDENT_RE.match(clean, stmt_start)
            kw = kw_match.group(0) if kw_match else ""
            if kw == "for":
                header_open = skip_ws(clean, kw_match.end(), brace_at)
                if header_open < brace_at and clean[header_open] == "(":
                    header_close = match_delim(clean, header_open, brace_at, "(", ")")
                    loop_consts: ConstScope = dict(local_consts)
                    loop_declared: set[str] = set()
                    loop_outer_muts: set[str] = set()
                    loop_unit = set(local_unit)
                    loop_signed = set(local_signed)
                    loop_nonneg = set(local_nonneg)
                    loop_pos = set(local_pos)
                    loop_immutable = set(local_immutable)
                    parts = _split_top_level_semis(clean[header_open + 1:header_close])
                    if parts:
                        init_off, init_seg = parts[0]
                        init_abs = header_open + 1 + init_off
                        _check_math_domain_in_span(
                            clean,
                            init_abs,
                            init_abs + len(init_seg),
                            loop_consts,
                            loop_unit,
                            loop_signed,
                            loop_nonneg,
                            loop_pos,
                            line_starts,
                            findings,
                            helper_call_re,
                            helper_call_sites,
                        )
                        _apply_math_local_decl(
                            init_seg,
                            False,
                            loop_consts,
                            loop_declared,
                            loop_unit,
                            loop_signed,
                            loop_nonneg,
                            loop_pos,
                            loop_immutable,
                            loop_outer_muts,
                        )
                    backedge_muts: set[str] = set()
                    for _, part_seg in parts[1:]:
                        backedge_muts.update(_extract_stmt_mutated_idents(part_seg))
                    backedge_muts.update(
                        _collect_outer_mutations_in_block(
                            clean, brace_at + 1, close, depth + 1
                        )
                    )
                    for mut_name in backedge_muts:
                        _invalidate_math_ident(
                            mut_name,
                            loop_consts,
                            loop_unit,
                            loop_signed,
                            loop_nonneg,
                            loop_pos,
                            loop_immutable,
                        )
                        if mut_name not in loop_declared:
                            loop_outer_muts.add(mut_name)
                    for part_off, part_seg in parts[1:]:
                        part_abs = header_open + 1 + part_off
                        _check_math_domain_in_span(
                            clean,
                            part_abs,
                            part_abs + len(part_seg),
                            loop_consts,
                            loop_unit,
                            loop_signed,
                            loop_nonneg,
                            loop_pos,
                            line_starts,
                            findings,
                            helper_call_re,
                            helper_call_sites,
                        )
                    body_muts = _track_math_bounds_in_block(
                        clean,
                        brace_at + 1,
                        close,
                        loop_consts,
                        loop_unit,
                        loop_signed,
                        loop_nonneg,
                        loop_pos,
                        line_starts,
                        findings,
                        depth + 1,
                        helper_call_re,
                        helper_call_sites,
                        loop_immutable,
                    )
                    for mut_name in body_muts:
                        if mut_name not in loop_declared:
                            loop_outer_muts.add(mut_name)
                    for mut_name in loop_outer_muts:
                        invalidate_outer_or_local(mut_name)
                    pos = close + 1
                    continue

            header_span = clean[stmt_start:brace_at]
            header_muts = set(_extract_addr_taken_idents(header_span))
            for m in INC_DEC_PREFIX_RE.finditer(header_span):
                header_muts.add(m.group(1))
            for m in INC_DEC_POSTFIX_RE.finditer(header_span):
                header_muts.add(m.group(1))
            if kw in {"while", "loop"}:
                loop_body_muts = _collect_outer_mutations_in_block(
                    clean, brace_at + 1, close, depth + 1
                )
                for mut_name in header_muts | loop_body_muts:
                    invalidate_outer_or_local(mut_name)

            _check_math_domain_in_span(
                clean,
                stmt_start,
                brace_at,
                local_consts,
                local_unit,
                local_signed,
                local_nonneg,
                local_pos,
                line_starts,
                findings,
                helper_call_re,
                helper_call_sites,
            )
            for mut_name in header_muts:
                invalidate_outer_or_local(mut_name)
            child_muts = _track_math_bounds_in_block(
                clean,
                brace_at + 1,
                close,
                local_consts,
                local_unit,
                local_signed,
                local_nonneg,
                local_pos,
                line_starts,
                findings,
                depth + 1,
                helper_call_re,
                helper_call_sites,
                local_immutable,
            )
            for mut_name in child_muts:
                invalidate_outer_or_local(mut_name)
            if kw == "if" and not has_cond_attr:
                after_if = skip_ws(clean, close + 1, end)
                else_m = IDENT_RE.match(clean, after_if)
                has_else = bool(else_m and else_m.group(0) == "else")
                if not has_else and _block_unconditionally_exits(clean, brace_at + 1, close):
                    cond_text = clean[kw_match.end():brace_at].strip()
                    _apply_negated_guard_bounds(
                        cond_text,
                        local_consts,
                        local_unit,
                        local_nonneg,
                        local_pos,
                        local_immutable,
                    )
            pos = close + 1
            continue

        stmt_body_end = semi_at if semi_at is not None else end
        stmt_end = (semi_at + 1) if semi_at is not None else end
        _check_math_domain_in_span(
            clean,
            stmt_start,
            stmt_body_end,
            local_consts,
            local_unit,
            local_signed,
            local_nonneg,
            local_pos,
            line_starts,
            findings,
            helper_call_re,
            helper_call_sites,
        )
        _apply_math_local_decl(
            clean[stmt_start:stmt_body_end],
            has_cond_attr,
            local_consts,
            declared_here,
            local_unit,
            local_signed,
            local_nonneg,
            local_pos,
            local_immutable,
            outer_mutated,
        )
        pos = stmt_end

    return outer_mutated


def check_math_domain_hazards(
    clean: str,
    constants: ConstScope,
    functions: list[FunctionItem],
    line_starts: list[int],
    findings: list[Finding],
) -> None:
    body_ranges = sorted((fn.body_start, fn.body_end) for fn in functions)
    fn_name_counts: dict[str, int] = {}
    for fn in functions:
        fn_name_counts[fn.name] = fn_name_counts.get(fn.name, 0) + 1
    candidate_helpers = {
        fn.name: fn
        for fn in functions
        if fn.stage is None and fn.params and fn_name_counts.get(fn.name) == 1
    }

    seeded_bounds: dict[str, tuple[set[str], set[str], set[str], set[str]]] = {}
    if candidate_helpers:
        helper_call_re = re.compile(
            r"(?<!\.)\b("
            + "|".join(re.escape(name) for name in sorted(candidate_helpers))
            + r")\s*\("
        )
        for _ in range(min(len(candidate_helpers), 2)):
            call_sites: dict[str, list[list[tuple[bool, bool, bool, bool]]]] = {}
            scratch_findings: list[Finding] = []
            cursor = 0
            for body_start, body_end in body_ranges:
                if cursor < body_start:
                    _check_math_domain_in_span(
                        clean,
                        cursor,
                        body_start,
                        constants,
                        set(),
                        set(),
                        set(),
                        set(),
                        line_starts,
                        scratch_findings,
                        helper_call_re,
                        call_sites,
                    )
                cursor = max(cursor, body_end)
            if cursor < len(clean):
                _check_math_domain_in_span(
                    clean,
                    cursor,
                    len(clean),
                    constants,
                    set(),
                    set(),
                    set(),
                    set(),
                    line_starts,
                    scratch_findings,
                    helper_call_re,
                    call_sites,
                )
            for fn in functions:
                fn_consts = dict(constants)
                for param in fn.params:
                    fn_consts[param] = None
                fn_immutable = set(constants) | set(fn.params)
                s_unit, s_signed, s_nonneg, s_pos = seeded_bounds.get(
                    fn.name, (set(), set(), set(), set())
                )
                _track_math_bounds_in_block(
                    clean,
                    fn.body_start,
                    fn.body_end,
                    fn_consts,
                    s_unit,
                    s_signed,
                    s_nonneg,
                    s_pos,
                    line_starts,
                    scratch_findings,
                    0,
                    helper_call_re,
                    call_sites,
                    fn_immutable,
                )
            next_seeded: dict[str, tuple[set[str], set[str], set[str], set[str]]] = {}
            for name, helper_fn in candidate_helpers.items():
                sites = call_sites.get(name)
                if not sites or any(len(site) != len(helper_fn.params) for site in sites):
                    continue
                p_unit: set[str] = set()
                p_signed: set[str] = set()
                p_nonneg: set[str] = set()
                p_pos: set[str] = set()
                for idx, param_name in enumerate(helper_fn.params):
                    if all(site[idx][0] for site in sites):
                        p_unit.add(param_name)
                    if all(site[idx][1] for site in sites):
                        p_signed.add(param_name)
                    if all(site[idx][2] for site in sites):
                        p_nonneg.add(param_name)
                    if all(site[idx][3] for site in sites):
                        p_pos.add(param_name)
                        p_nonneg.add(param_name)
                if p_unit or p_signed or p_nonneg or p_pos:
                    next_seeded[name] = (p_unit, p_signed, p_nonneg, p_pos)
            if next_seeded == seeded_bounds:
                break
            seeded_bounds = next_seeded

    cursor = 0
    for body_start, body_end in body_ranges:
        if cursor < body_start:
            _check_math_domain_in_span(
                clean,
                cursor,
                body_start,
                constants,
                set(),
                set(),
                set(),
                set(),
                line_starts,
                findings,
            )
        cursor = max(cursor, body_end)
    if cursor < len(clean):
        _check_math_domain_in_span(
            clean,
            cursor,
            len(clean),
            constants,
            set(),
            set(),
            set(),
            set(),
            line_starts,
            findings,
        )
    for fn in functions:
        fn_consts = dict(constants)
        for param in fn.params:
            fn_consts[param] = None
        fn_immutable = set(constants) | set(fn.params)
        s_unit, s_signed, s_nonneg, s_pos = seeded_bounds.get(
            fn.name, (set(), set(), set(), set())
        )
        _track_math_bounds_in_block(
            clean,
            fn.body_start,
            fn.body_end,
            fn_consts,
            s_unit,
            s_signed,
            s_nonneg,
            s_pos,
            line_starts,
            findings,
            0,
            immutable_vars=fn_immutable,
        )


# ---------------------------------------------------------------------------
# Hazard 6: Binding & uniform structural consistency
# ---------------------------------------------------------------------------

STRUCT_FIELD_RE = re.compile(r"([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^,;]+)")
UNSIZED_ARRAY_RE = re.compile(r"\barray\s*<\s*[^,<>]+\s*>")
ARRAY_START_RE = re.compile(r"\barray\s*<")
NON_HOST_SHAREABLE_RE = re.compile(r"\b(?:bool|atomic|ptr)\b")
NON_STORAGE_SHAREABLE_RE = re.compile(r"\b(?:bool|ptr)\b")
MAX_ALIAS_EXPANSION_DEPTH = 32
MAX_ALIAS_VARIANTS = 16
MAX_ALIAS_EXPANSION_CHARS = 4096


def _has_unsized_array(type_expr: str) -> bool:
    """Return True if `type_expr` contains a runtime-sized `array<Elem>` (no length arg)."""
    for match in ARRAY_START_RE.finditer(type_expr):
        open_idx = match.end() - 1
        depth = 0
        has_top_comma = False
        closed = False
        for k in range(open_idx, len(type_expr)):
            ch = type_expr[k]
            if ch == "<":
                depth += 1
            elif ch == ">":
                depth -= 1
                if depth == 0:
                    closed = True
                    break
            elif ch == "," and depth == 1:
                has_top_comma = True
        if closed and not has_top_comma:
            return True
    return False


def _expand_type_variants(
    type_expr: str,
    type_aliases: dict[str, list[str]] | None,
    expanding: frozenset[str] = frozenset(),
    depth: int = 0,
) -> list[str]:
    """Resolve WGSL `alias Name = Target;` type names with a cycle guard."""
    norm = re.sub(r"\s+", " ", type_expr.strip())
    if (
        not type_aliases
        or not norm
        or depth >= MAX_ALIAS_EXPANSION_DEPTH
        or len(norm) > MAX_ALIAS_EXPANSION_CHARS
    ):
        return [norm]

    variants: list[str] = [""]
    last = 0
    for match in IDENT_RE.finditer(norm):
        ident = match.group(0)
        prefix = norm[last:match.start()]
        last = match.end()
        if ident in type_aliases and ident not in expanding:
            target_expansions: list[str] = []
            for target in type_aliases[ident]:
                for expanded in _expand_type_variants(
                    target,
                    type_aliases,
                    expanding | {ident},
                    depth + 1,
                ):
                    if expanded not in target_expansions:
                        target_expansions.append(expanded)
                    if len(target_expansions) >= MAX_ALIAS_VARIANTS:
                        break
                if len(target_expansions) >= MAX_ALIAS_VARIANTS:
                    break
            if not target_expansions:
                target_expansions = [ident]
            next_variants: list[str] = []
            for base in variants:
                for repl in target_expansions:
                    candidate = base + prefix + repl
                    if len(candidate) > MAX_ALIAS_EXPANSION_CHARS:
                        candidate = base + prefix + ident
                    if candidate not in next_variants:
                        next_variants.append(candidate)
                    if len(next_variants) >= MAX_ALIAS_VARIANTS:
                        break
                if len(next_variants) >= MAX_ALIAS_VARIANTS:
                    break
            variants = next_variants
        else:
            variants = [base + prefix + ident for base in variants]
    tail = norm[last:]
    if tail:
        variants = [base + tail for base in variants]
    return variants


def _check_storage_struct_fields(
    struct_name: str,
    structs: dict[str, StructItem],
    var_name: str,
    var_line: int,
    findings: list[Finding],
    visited: set[str],
    type_aliases: dict[str, list[str]] | None = None,
) -> None:
    if struct_name in visited or struct_name not in structs:
        return
    visited.add(struct_name)
    item = structs[struct_name]
    for match in STRUCT_FIELD_RE.finditer(item.body):
        field_name = match.group(1)
        field_type = re.sub(r"\s+", " ", match.group(2).strip())
        resolved_variants = _expand_type_variants(field_type, type_aliases)
        reported_kinds: set[str] = set()
        for resolved_field_type in resolved_variants:
            for bad_kind in NON_STORAGE_SHAREABLE_RE.finditer(resolved_field_type):
                kind = bad_kind.group(0)
                if kind in reported_kinds:
                    continue
                reported_kinds.add(kind)
                findings.append(
                    Finding(
                        rule="binding-uniform-consistency",
                        severity="error",
                        line=var_line,
                        message=(
                            f"storage '{var_name}' uses struct '{struct_name}' containing "
                            f"non-host-shareable '{kind}' field '{field_name}'"
                        ),
                    )
                )
            for nested in IDENT_RE.finditer(resolved_field_type):
                if nested.group(0) in structs:
                    _check_storage_struct_fields(
                        nested.group(0),
                        structs,
                        var_name,
                        var_line,
                        findings,
                        visited,
                        type_aliases,
                    )


def _check_uniform_struct_fields(
    struct_name: str,
    structs: dict[str, StructItem],
    var_name: str,
    var_line: int,
    findings: list[Finding],
    visited: set[str],
    type_aliases: dict[str, list[str]] | None = None,
) -> None:
    if struct_name in visited or struct_name not in structs:
        return
    visited.add(struct_name)
    item = structs[struct_name]
    for match in STRUCT_FIELD_RE.finditer(item.body):
        field_name = match.group(1)
        field_type = re.sub(r"\s+", " ", match.group(2).strip())
        resolved_variants = _expand_type_variants(field_type, type_aliases)
        reported_kinds: set[str] = set()
        reported_unsized = False
        for resolved_field_type in resolved_variants:
            for bad_kind in NON_HOST_SHAREABLE_RE.finditer(resolved_field_type):
                kind = bad_kind.group(0)
                if kind in reported_kinds:
                    continue
                reported_kinds.add(kind)
                findings.append(
                    Finding(
                        rule="binding-uniform-consistency",
                        severity="error",
                        line=var_line,
                        message=(
                            f"uniform '{var_name}' uses struct '{struct_name}' containing "
                            f"non-host-shareable '{kind}' field '{field_name}'"
                        ),
                    )
                )
            if not reported_unsized and _has_unsized_array(resolved_field_type):
                reported_unsized = True
                findings.append(
                    Finding(
                        rule="binding-uniform-consistency",
                        severity="error",
                        line=var_line,
                        message=(
                            f"uniform '{var_name}' uses struct '{struct_name}' containing "
                            f"runtime-sized array field '{field_name}: {field_type}' "
                            f"(illegal in var<uniform>; use var<storage> or fixed length)"
                        ),
                    )
                )
            for nested in IDENT_RE.finditer(resolved_field_type):
                if nested.group(0) in structs:
                    _check_uniform_struct_fields(
                        nested.group(0),
                        structs,
                        var_name,
                        var_line,
                        findings,
                        visited,
                        type_aliases,
                    )


def check_binding_uniform_consistency(
    module_vars: list[ModuleVarItem],
    structs: dict[str, StructItem],
    findings: list[Finding],
    type_aliases: dict[str, list[str]] | None = None,
) -> None:
    for item in module_vars:
        if (item.group is None) != (item.binding is None):
            missing = "@binding" if item.binding is None else "@group"
            findings.append(
                Finding(
                    rule="binding-uniform-consistency",
                    severity="error",
                    line=item.line,
                    message=(
                        f"resource declaration '{item.var_name}' is missing {missing} attribute"
                    ),
                )
            )
        elif item.addr_space in {"uniform", "storage"} and (
            item.group is None or item.binding is None
        ):
            findings.append(
                Finding(
                    rule="binding-uniform-consistency",
                    severity="error",
                    line=item.line,
                    message=(
                        f"var<{item.addr_space}> '{item.var_name}' must declare both "
                        f"@group(...) and @binding(...)"
                    ),
                )
            )

        for label, slot in (("@group", item.group), ("@binding", item.binding)):
            if slot is not None and re.fullmatch(r"-\d+", slot):
                findings.append(
                    Finding(
                        rule="binding-uniform-consistency",
                        severity="error",
                        line=item.line,
                        message=(
                            f"resource '{item.var_name}' has negative {label}({slot})"
                        ),
                    )
                )

        if item.type_name:
            resolved_types = _expand_type_variants(item.type_name, type_aliases)
            any_handle = any(bool(HANDLE_TYPE_RE.match(rt)) for rt in resolved_types)
            any_non_handle = any(not HANDLE_TYPE_RE.match(rt) for rt in resolved_types)
            if any_handle and item.addr_space in {"uniform", "storage"}:
                findings.append(
                    Finding(
                        rule="binding-uniform-consistency",
                        severity="error",
                        line=item.line,
                        message=(
                            f"handle '{item.var_name}: {item.type_name}' must use plain 'var', "
                            f"not 'var<{item.addr_space}>'"
                        ),
                    )
                )
            elif any_non_handle and item.addr_space is None and item.group is not None:
                findings.append(
                    Finding(
                        rule="binding-uniform-consistency",
                        severity="error",
                        line=item.line,
                        message=(
                            f"bound buffer '{item.var_name}: {item.type_name}' must specify "
                            f"var<uniform> or var<storage, ...>"
                        ),
                    )
                )

            if item.addr_space == "uniform":
                if any(_has_unsized_array(rt) for rt in resolved_types):
                    findings.append(
                        Finding(
                            rule="binding-uniform-consistency",
                            severity="error",
                            line=item.line,
                            message=(
                                f"var<uniform> '{item.var_name}: {item.type_name}' cannot "
                                f"use a runtime-sized array"
                            ),
                        )
                    )
                reported_uniform_kinds: set[str] = set()
                for rt in resolved_types:
                    for bad_uniform in NON_HOST_SHAREABLE_RE.finditer(rt):
                        kind = bad_uniform.group(0)
                        if kind in reported_uniform_kinds:
                            continue
                        reported_uniform_kinds.add(kind)
                        findings.append(
                            Finding(
                                rule="binding-uniform-consistency",
                                severity="error",
                                line=item.line,
                                message=(
                                    f"var<uniform> '{item.var_name}: {item.type_name}' uses "
                                    f"non-host-shareable type '{kind}'"
                                ),
                            )
                        )
                visited_structs: set[str] = set()
                for rt in resolved_types:
                    for ident in IDENT_RE.finditer(rt):
                        if ident.group(0) in structs:
                            _check_uniform_struct_fields(
                                ident.group(0),
                                structs,
                                item.var_name,
                                item.line,
                                findings,
                                visited_structs,
                                type_aliases,
                            )
            elif item.addr_space == "storage":
                reported_storage_kinds: set[str] = set()
                for rt in resolved_types:
                    for bad_storage in NON_STORAGE_SHAREABLE_RE.finditer(rt):
                        kind = bad_storage.group(0)
                        if kind in reported_storage_kinds:
                            continue
                        reported_storage_kinds.add(kind)
                        findings.append(
                            Finding(
                                rule="binding-uniform-consistency",
                                severity="error",
                                line=item.line,
                                message=(
                                    f"var<storage> '{item.var_name}: {item.type_name}' uses "
                                    f"non-host-shareable type '{kind}'"
                                ),
                            )
                        )
                visited_storage_structs: set[str] = set()
                for rt in resolved_types:
                    for ident in IDENT_RE.finditer(rt):
                        if ident.group(0) in structs:
                            _check_storage_struct_fields(
                                ident.group(0),
                                structs,
                                item.var_name,
                                item.line,
                                findings,
                                visited_storage_structs,
                                type_aliases,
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

    constants = collect_module_constants(clean)
    imports: list[ImportItem] = []
    bindings: list[BindingItem] = []
    functions: list[FunctionItem] = []
    module_vars: list[ModuleVarItem] = []
    structs: dict[str, StructItem] = {}
    type_aliases: dict[str, list[str]] = {}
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
        0,
        module_vars,
        structs,
        type_aliases,
    )

    findings: list[Finding] = []
    check_discard_uniformity(clean, functions, line_starts, findings)
    check_prepass_import_guards(clean, imports, findings)
    check_smoothstep_order(clean, constants, line_starts, findings, functions)
    check_duplicate_bindings(bindings, findings)
    check_math_domain_hazards(clean, constants, functions, line_starts, findings)
    check_binding_uniform_consistency(module_vars, structs, findings, type_aliases)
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


def _has_symlink_between(base: Path, child: Path) -> bool:
    if child.is_symlink():
        return True
    try:
        rel_parts = child.relative_to(base).parts
    except ValueError:
        return True
    cur = base
    for part in rel_parts:
        cur = cur / part
        if cur.is_symlink():
            return True
    return False


def discover_shaders(paths: list[Path]) -> list[Path]:
    """Resolve CLI paths (or default shader dir) to sorted regular WGSL/WESL files."""
    targets = paths or [DEFAULT_SHADER_DIR]
    discovered: list[Path] = []
    seen: set[Path] = set()
    for target in targets:
        if target.is_symlink():
            raise ValueError(f"symlink shader path is not allowed: {target}")
        if not target.exists():
            raise FileNotFoundError(f"path does not exist: {target}")
        if target.is_dir():
            for child in sorted(target.rglob("*")):
                if _has_symlink_between(target, child):
                    continue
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


def _read_shader_checked(path: Path, max_bytes: int | None = None) -> str:
    limit = MAX_SHADER_BYTES if max_bytes is None else max_bytes
    if limit <= 0:
        raise ValueError("max_bytes must be positive")
    if path.is_symlink():
        raise ValueError(f"symlink shader file is not allowed: {path}")
    with path.open("rb") as handle:
        raw = handle.read(limit + 1)
    if len(raw) > limit:
        raise ValueError(f"shader file exceeds {limit} bytes: {path}")
    return raw.decode("utf-8")


def audit_paths(
    paths: list[Path],
    *,
    strict: bool = False,
    max_bytes: int | None = None,
) -> dict[str, object]:
    files = discover_shaders(paths)
    reports: list[dict[str, object]] = []
    all_guards: set[str] = set()
    for path in files:
        source = _read_shader_checked(path, max_bytes=max_bytes)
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


def run_self_test() -> int:
    """Run deterministic inline self-tests for math-domain and binding/uniform checks."""
    # 1. Unguarded pow, acos, asin, sqrt, inverseSqrt, log, log2, pow(0, <=0), and negative min() must fail.
    bad_math = """
    fn bad(x: f32, y: f32) -> f32 {
        let a = pow(x, 2.0);
        let b = pow(max(x, 0.0), 0.0);
        let c = acos(x);
        let d = asin(y);
        let e = sqrt(x);
        let m1 = min(abs(x), -2.0);
        let m2 = min(-2.0, abs(x));
        let f = sqrt(m1);
        let g = sqrt(m2);
        let h = inverseSqrt(x);
        let i = log(max(x, 0.0));
        let j = log2(x);
        return a + b + c + d + e + f + g + h + i + j;
    }
    """
    r_bad_math = audit_shader_source(bad_math, "bad_math.wgsl", strict=True)
    assert r_bad_math["status"] == "fail", r_bad_math
    assert r_bad_math["error_count"] == 10, r_bad_math
    assert all(f["rule"] == "math-domain-hazard" for f in r_bad_math["findings"]), r_bad_math

    # 2. Properly guarded math calls (including strictly positive domains) pass cleanly.
    ok_math = """
    fn ok(x: f32, v: vec3<f32>) -> f32 {
        let unit = saturate(x);
        let clamped = clamp(x, -1.0, 1.0);
        let a = pow(max(x, 0.0), 3.0);
        let b = pow(1.0 - unit, 5.0);
        let c = acos(clamped);
        let d = asin(clamp(x, -1.0, 1.0));
        let e = sqrt(max(x, 0.0));
        let f = sqrt(saturate(dot(v, v)));
        let g = sqrt(max(0.0, x) * 2.0);
        let h = sqrt(min(abs(x), 1.0));
        let i = inverseSqrt(max(dot(v, v), 1e-6));
        let j = log(x * x + 0.001);
        let k = log2(clamp(x, 0.01, 4.0));
        return a + b + c + d + e + f + g + h + i + j + k;
    }
    """
    r_ok_math = audit_shader_source(ok_math, "ok_math.wgsl", strict=True)
    assert r_ok_math["status"] == "pass" and r_ok_math["findings"] == [], r_ok_math

    # 3. Binding, uniform, and storage consistency violations (struct & non-struct) must fail.
    bad_bindings = """
    struct BadUniform {
        flag: bool,
        items: array<f32>,
    }
    struct BadStorage {
        flag: bool,
    }
    @group(0) @binding(0) var<uniform> u_bad: BadUniform;
    @group(0) @binding(1) var<uniform> tex_bad: texture_2d<f32>;
    @group(0) @binding(2) var buf_missing_space: BadUniform;
    @group(0) var<uniform> missing_binding: vec4<f32>;
    @group(0) @binding(-1) var<storage, read> neg_slot: array<f32>;
    @group(0) @binding(3) var<uniform> data: bool;
    @group(0) @binding(4) var<storage, read> s_bad: BadStorage;
    @group(0) @binding(5) var<storage, read> s_bool: array<bool>;
    @group(0) @binding(6) var<storage, read_write> s_atomic_ok: array<atomic<u32>>;
    """
    r_bad_bind = audit_shader_source(bad_bindings, "bad_bind.wgsl", strict=True)
    assert r_bad_bind["status"] == "fail", r_bad_bind
    bind_rules = [f["rule"] for f in r_bad_bind["findings"]]
    assert bind_rules.count("binding-uniform-consistency") == 9, r_bad_bind

    # 4. Real repository shaders pass strictly with zero findings.
    r_repo = audit_paths([], strict=True)
    assert r_repo["status"] == "pass" and r_repo["error_count"] == 0 and r_repo["warning_count"] == 0, r_repo
    print(f"SELF-TEST PASS (math-domain-hazard, binding-uniform-consistency, {r_repo['shader_count']} repo shaders)")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__.splitlines()[0],
        allow_abbrev=False,
    )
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
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="run built-in self-tests for static shader rules",
    )
    args = parser.parse_args(argv)
    if args.self_test:
        return run_self_test()
    try:
        report = audit_paths(args.paths, strict=args.strict)
    except (OSError, ValueError, RecursionError) as error:
        print(f"shader audit failed: {error}", file=sys.stderr)
        return 2

    if args.json:
        print(json.dumps(report, indent=2))
    else:
        print(format_text_report(report))

    return 1 if report["status"] == "fail" else 0


if __name__ == "__main__":
    sys.exit(main())
