#!/usr/bin/env python3
"""Audit Fluent (.ftl) locale files for key, placeholder, and encoding parity.

Standard library only. Checks all *.ftl files under assets/locales/ against the
base locale (en-US):
  - valid UTF-8 (no BOM) and LF-only line endings
  - valid message syntax and non-empty message values
  - no duplicate keys within any single locale file
  - zero missing or extra keys relative to the base locale
  - exact { $var } placeholder set parity per message key
  - exact total key count and help-* controls-card key count summary

Panel files, assets/locales/panels/<feature>.<locale>.ftl, load into the same
bundle as their locale's base file. When that directory exists it also checks:
  - every panel has one file per base-file locale, and no others
  - the same encoding, syntax, key and placeholder rules within each panel
  - no key is defined twice across a locale's base and panel files
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import json
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_LOCALES_DIR = ROOT / "assets" / "locales"
DEFAULT_BASE_LOCALE = "en-US"
HELP_KEY_PREFIX = "help-"
PANELS_DIR_NAME = "panels"

KEY_HEADER_RE = re.compile(r"^(-?[A-Za-z][A-Za-z0-9_-]*)[ \t]*=(.*)$")
ATTR_HEADER_RE = re.compile(r"^[ \t]+\.([A-Za-z][A-Za-z0-9_-]*)[ \t]*=(.*)$")
MALFORMED_ATTR_RE = re.compile(r"^[ \t]+\.[^\s=]*[ \t]*=.*$")
VAR_IDENT_RE = re.compile(r"[A-Za-z][A-Za-z0-9_-]*")
PANEL_FILE_RE = re.compile(r"^([a-z][a-z0-9_-]*)\.([A-Za-z0-9-]+)\.ftl$")


@dataclass(frozen=True)
class MessageEntry:
    key: str
    line: int
    value: str
    placeholders: frozenset[str]


@dataclass
class LocaleFileResult:
    locale: str
    file: str
    utf8_valid: bool = True
    has_bom: bool = False
    utf8_decoded: bool = True
    lf_only: bool = True
    messages: dict[str, MessageEntry] = field(default_factory=dict)
    duplicate_keys: list[str] = field(default_factory=list)
    empty_keys: list[str] = field(default_factory=list)
    errors: list[str] = field(default_factory=list)

    @property
    def total_keys(self) -> int:
        return len(self.messages)

    @property
    def help_key_count(self) -> int:
        return sum(1 for key in self.messages if key.startswith(HELP_KEY_PREFIX))


def _skip_variant_key(value: str, start: int) -> tuple[int, str | None]:
    """Advance past a Fluent select variant header (`[key]` or `*[key]`)."""
    i = start + 1 if value[start] == "*" else start
    close = value.find("]", i + 1)
    newline = value.find("\n", i + 1)
    if close < 0 or (newline >= 0 and close > newline):
        end = newline if newline >= 0 else len(value)
        return end, "unterminated select variant key"
    if not value[i + 1 : close].strip():
        return close + 1, "empty select variant key"
    return close + 1, None


def extract_placeholders(value: str) -> tuple[frozenset[str], list[str]]:
    """Extract all `$var` variable placeholder names inside `{ ... }` blocks."""
    placeholders: set[str] = set()
    errors: list[str] = []
    stack: list[str] = ["pattern"]
    select_defaults: list[int] = []
    at_line_start = False
    i = 0
    n = len(value)

    def close_select() -> None:
        defaults = select_defaults.pop()
        if defaults == 0:
            errors.append("select expression missing required default variant '*[...]'")
        elif defaults > 1:
            errors.append(
                f"select expression has {defaults} default variants (expected exactly 1)"
            )

    while i < n:
        state = stack[-1]
        ch = value[i]

        if state == "pattern":
            if (
                len(stack) >= 2
                and stack[-2] == "select"
                and at_line_start
                and (ch == "[" or (ch == "*" and i + 1 < n and value[i + 1] == "["))
            ):
                is_default = ch == "*"
                i, err = _skip_variant_key(value, i)
                if err:
                    errors.append(err)
                elif is_default:
                    select_defaults[-1] += 1
                at_line_start = False
                continue

            if ch == "{":
                stack.append("expr")
                at_line_start = False
                i += 1
            elif ch == "}":
                if len(stack) >= 2 and stack[-2] == "select":
                    stack.pop()
                    stack.pop()
                    close_select()
                else:
                    errors.append("unmatched '}'")
                at_line_start = False
                i += 1
            else:
                if ch == "\n":
                    at_line_start = True
                elif ch not in (" ", "\t"):
                    at_line_start = False
                i += 1

        elif state == "expr":
            if ch == '"':
                i += 1
                closed = False
                while i < n:
                    c = value[i]
                    if c == "\\":
                        i += 2
                    elif c == '"':
                        i += 1
                        closed = True
                        break
                    elif c == "\n":
                        break
                    else:
                        i += 1
                if not closed:
                    errors.append("unterminated string literal in placeable")
            elif value.startswith("->", i):
                stack[-1] = "select"
                select_defaults.append(0)
                i += 2
            elif ch == "}":
                stack.pop()
                i += 1
            elif ch == "{":
                stack.append("expr")
                i += 1
            elif ch == "$":
                match = VAR_IDENT_RE.match(value, i + 1)
                if match:
                    placeholders.add(match.group(0))
                    i = match.end()
                else:
                    errors.append("invalid variable reference '$'")
                    i += 1
            else:
                i += 1

        elif state == "select":
            if ch in (" ", "\t", "\n"):
                i += 1
            elif ch == "}":
                stack.pop()
                close_select()
                i += 1
            elif ch == "[" or (ch == "*" and i + 1 < n and value[i + 1] == "["):
                is_default = ch == "*"
                i, err = _skip_variant_key(value, i)
                if err:
                    errors.append(err)
                elif is_default:
                    select_defaults[-1] += 1
                stack.append("pattern")
                at_line_start = False
            else:
                errors.append(f"unexpected character {ch!r} in select expression")
                i += 1

    if stack != ["pattern"]:
        errors.append("unclosed '{' placeable")

    return frozenset(placeholders), errors


def parse_ftl_file(path: Path) -> LocaleFileResult:
    """Parse one Fluent (.ftl) file and validate encoding, LF, syntax, and keys."""
    result = LocaleFileResult(locale=path.stem, file=path.name)
    try:
        raw = path.read_bytes()
    except OSError as exc:
        result.utf8_valid = False
        result.utf8_decoded = False
        result.lf_only = False
        result.errors.append(f"{path.name}: failed to read file: {exc}")
        return result

    if raw.startswith(b"\xef\xbb\xbf"):
        result.has_bom = True
        result.utf8_valid = False
        result.errors.append(f"{path.name}: unexpected UTF-8 BOM")
        raw = raw[3:]

    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        result.utf8_valid = False
        result.utf8_decoded = False
        result.errors.append(
            f"{path.name}: invalid UTF-8 at byte {exc.start}: {exc.reason}"
        )
        return result

    if b"\r" in raw:
        crlf_count = raw.count(b"\r\n")
        bare_cr_count = raw.count(b"\r") - crlf_count
        result.lf_only = False
        result.errors.append(
            f"{path.name}: non-LF line endings detected "
            f"({crlf_count} CRLF, {bare_cr_count} bare CR)"
        )
        text = text.replace("\r\n", "\n").replace("\r", "\n")

    duplicates_seen: set[str] = set()
    empty_seen: set[str] = set()

    parent_key: str | None = None
    current_key: str | None = None
    current_is_attr = False
    current_line = 0
    current_parts: list[str] = []

    def flush_current(*, has_following_attr: bool = False) -> None:
        nonlocal current_key, current_is_attr, current_line, current_parts
        if current_key is None:
            return
        while len(current_parts) > 1 and current_parts[-1].strip() == "":
            current_parts.pop()
        value = "\n".join(current_parts)
        if not value.strip():
            if not current_is_attr and has_following_attr:
                placeholders: frozenset[str] = frozenset()
            else:
                empty_seen.add(current_key)
                result.errors.append(
                    f"{path.name}: empty value for key '{current_key}' at line {current_line}"
                )
                placeholders = frozenset()
        else:
            placeholders, syntax_errors = extract_placeholders(value)
            for err in syntax_errors:
                result.errors.append(
                    f"{path.name}: line {current_line} (key '{current_key}'): {err}"
                )

        if current_key in result.messages:
            duplicates_seen.add(current_key)
            first_line = result.messages[current_key].line
            result.errors.append(
                f"{path.name}: duplicate key '{current_key}' at line {current_line} "
                f"(first defined at line {first_line})"
            )
        else:
            result.messages[current_key] = MessageEntry(
                key=current_key,
                line=current_line,
                value=value,
                placeholders=placeholders,
            )

        current_key = None
        current_is_attr = False
        current_line = 0
        current_parts = []

    for lineno, line in enumerate(text.split("\n"), start=1):
        if line.strip() == "":
            if current_key is not None:
                current_parts.append("")
            continue
        if line.startswith("#"):
            flush_current()
            parent_key = None
            continue
        if line[0] in (" ", "\t"):
            if parent_key is None:
                result.errors.append(
                    f"{path.name}: line {lineno}: unexpected indented line outside a message"
                )
                continue
            attr_match = ATTR_HEADER_RE.match(line)
            if attr_match:
                flush_current(has_following_attr=True)
                current_key = f"{parent_key}.{attr_match.group(1)}"
                current_is_attr = True
                current_line = lineno
                current_parts = [attr_match.group(2)]
                continue
            if MALFORMED_ATTR_RE.match(line):
                flush_current(has_following_attr=True)
                result.errors.append(
                    f"{path.name}: line {lineno}: malformed attribute {line!r}"
                )
                continue
            if current_key is None:
                result.errors.append(
                    f"{path.name}: line {lineno}: unexpected indented line outside a message"
                )
            else:
                current_parts.append(line)
            continue
        if line[0] == "}" and current_key is not None:
            current_parts.append(line)
            continue

        flush_current()
        parent_key = None
        match = KEY_HEADER_RE.match(line)
        if match:
            parent_key = match.group(1)
            current_key = parent_key
            current_is_attr = False
            current_line = lineno
            current_parts = [match.group(2)]
        else:
            result.errors.append(
                f"{path.name}: line {lineno}: malformed entry {line!r}"
            )

    flush_current()
    result.duplicate_keys = sorted(duplicates_seen)
    result.empty_keys = sorted(empty_seen)
    return result


def _display_dir(locales_dir: Path) -> str:
    try:
        return locales_dir.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return locales_dir.as_posix()


def _compare_with_base(
    base: LocaleFileResult | None, res: LocaleFileResult, errors: list[str]
) -> dict[str, object]:
    """Check `res` against `base`, append any errors and return its report."""
    missing_keys: list[str] = []
    extra_keys: list[str] = []
    placeholder_mismatches: dict[str, dict[str, list[str]]] = {}

    if base is not None and base is not res and base.utf8_decoded and res.utf8_decoded:
        base_keys = set(base.messages)
        locale_keys = set(res.messages)
        missing_keys = sorted(base_keys - locale_keys)
        extra_keys = sorted(locale_keys - base_keys)

        for key in missing_keys:
            errors.append(f"{res.file}: missing key '{key}' (present in {base.file})")
        for key in extra_keys:
            errors.append(f"{res.file}: extra key '{key}' (not in {base.file})")

        for key in sorted(base_keys & locale_keys):
            base_has_val = bool(base.messages[key].value.strip())
            res_has_val = bool(res.messages[key].value.strip())
            if base_has_val != res_has_val:
                if base_has_val:
                    errors.append(
                        f"{res.file}: empty value for key '{key}' (present in {base.file})"
                    )
                else:
                    errors.append(
                        f"{res.file}: unexpected direct value for attribute-only key '{key}' "
                        f"(attribute-only in {base.file})"
                    )
            expected = base.messages[key].placeholders
            actual = res.messages[key].placeholders
            if expected != actual:
                missing_vars = sorted(expected - actual)
                extra_vars = sorted(actual - expected)
                placeholder_mismatches[key] = {
                    "expected": sorted(expected),
                    "actual": sorted(actual),
                    "missing": missing_vars,
                    "extra": extra_vars,
                }
                expected_fmt = [f"${v}" for v in sorted(expected)]
                actual_fmt = [f"${v}" for v in sorted(actual)]
                parts = []
                if missing_vars:
                    parts.append("missing: " + ", ".join(f"${v}" for v in missing_vars))
                if extra_vars:
                    parts.append("extra: " + ", ".join(f"${v}" for v in extra_vars))
                detail = "; ".join(parts)
                errors.append(
                    f"{res.file}: placeholder mismatch for key '{key}': "
                    f"expected {expected_fmt}, found {actual_fmt} ({detail})"
                )

    return {
        "file": res.file,
        "utf8_valid": res.utf8_valid,
        "has_bom": res.has_bom,
        "lf_only": res.lf_only,
        "total_keys": res.total_keys,
        "help_key_count": res.help_key_count,
        "duplicate_keys": res.duplicate_keys,
        "empty_keys": res.empty_keys,
        "missing_keys": missing_keys,
        "extra_keys": extra_keys,
        "placeholder_mismatches": placeholder_mismatches,
    }


def _audit_panels(
    panels_dir: Path,
    base_files: dict[str, LocaleFileResult],
    base_locale: str,
    errors: list[str],
) -> dict[str, dict[str, dict[str, object]]]:
    """Audit `<feature>.<locale>.ftl` files and return reports by feature and locale."""
    panels: dict[str, dict[str, LocaleFileResult]] = {}
    # Where each locale's bundle first defines a key. Its base file loads first.
    owners = {
        locale: dict.fromkeys(res.messages, res.file)
        for locale, res in base_files.items()
    }
    for path in sorted(panels_dir.iterdir(), key=lambda p: p.name):
        match = PANEL_FILE_RE.fullmatch(path.name)
        if match is None or path.is_symlink() or not path.is_file():
            errors.append(
                f"{PANELS_DIR_NAME}/{path.name}: "
                "must be a regular file named <feature>.<locale>.ftl"
            )
            continue
        feature, locale = match.groups()
        res = parse_ftl_file(path)
        res.locale = locale
        errors.extend(f"{PANELS_DIR_NAME}/{err}" for err in res.errors)
        res.file = f"{PANELS_DIR_NAME}/{path.name}"
        if locale not in base_files:
            errors.append(f"{res.file}: no base locale file '{locale}.ftl'")
        owned = owners.setdefault(locale, {})
        for key in res.messages:
            first = owned.setdefault(key, res.file)
            if first != res.file:
                errors.append(f"{res.file}: duplicate key '{key}' (already in {first})")
        panels.setdefault(feature, {})[locale] = res

    reports: dict[str, dict[str, dict[str, object]]] = {}
    for feature, files in panels.items():
        for locale in base_files:
            if locale not in files:
                errors.append(
                    f"{PANELS_DIR_NAME}/{feature}.{locale}.ftl: missing panel locale file"
                )
        base = files.get(base_locale)
        reports[feature] = {
            locale: _compare_with_base(base, res, errors)
            for locale, res in files.items()
        }
    return reports


def audit_locales(
    locales_dir: Path = DEFAULT_LOCALES_DIR,
    base_locale: str = DEFAULT_BASE_LOCALE,
) -> dict[str, object]:
    """Audit the Fluent (.ftl) files in `locales_dir`, and its panels, against `base_locale`."""
    errors: list[str] = []
    locale_reports: dict[str, dict[str, object]] = {}

    if not locales_dir.exists() or not locales_dir.is_dir():
        errors.append(f"locales directory not found: {locales_dir}")
        return {
            "status": "fail",
            "locales_dir": _display_dir(locales_dir),
            "base_locale": base_locale,
            "total_keys": 0,
            "help_key_count": 0,
            "locales": locale_reports,
            "panel_key_count": 0,
            "panels": {},
            "errors": errors,
        }

    ftl_paths: list[Path] = []
    has_panels_dir = False
    for entry in sorted(locales_dir.iterdir(), key=lambda p: p.name):
        if entry.name == PANELS_DIR_NAME:
            if entry.is_symlink() or not entry.is_dir():
                errors.append(f"{PANELS_DIR_NAME}: must be a regular directory")
            else:
                has_panels_dir = True
            continue
        if entry.is_symlink():
            errors.append(f"{entry.name}: must be a regular file")
            continue
        if entry.is_dir():
            errors.append(f"{entry.name}: unexpected directory in locales directory")
            continue
        if entry.suffix.lower() == ".ftl":
            ftl_paths.append(entry)

    if not ftl_paths:
        errors.append(f"no .ftl locale files found in {locales_dir}")
        return {
            "status": "fail",
            "locales_dir": _display_dir(locales_dir),
            "base_locale": base_locale,
            "total_keys": 0,
            "help_key_count": 0,
            "locales": locale_reports,
            "panel_key_count": 0,
            "panels": {},
            "errors": errors,
        }

    parsed: dict[str, LocaleFileResult] = {}
    for path in ftl_paths:
        if path.is_symlink() or not path.is_file():
            errors.append(f"{path.name}: must be a regular file")
            continue
        res = parse_ftl_file(path)
        errors.extend(res.errors)
        if res.locale in parsed:
            errors.append(
                f"{path.name}: duplicate locale '{res.locale}' "
                f"(already defined in {parsed[res.locale].file})"
            )
            continue
        parsed[res.locale] = res

    base = parsed.get(base_locale)
    if base is None:
        errors.append(f"base locale '{base_locale}.ftl' not found in {locales_dir}")

    for locale, res in parsed.items():
        locale_reports[locale] = _compare_with_base(base, res, errors)

    panels_dir = locales_dir / PANELS_DIR_NAME
    panels = (
        _audit_panels(panels_dir, parsed, base_locale, errors)
        if has_panels_dir
        else {}
    )
    panel_key_count = sum(
        files[base_locale]["total_keys"]
        for files in panels.values()
        if base_locale in files
    )

    return {
        "status": "fail" if errors else "pass",
        "locales_dir": _display_dir(locales_dir),
        "base_locale": base_locale,
        "total_keys": base.total_keys if base is not None else 0,
        "help_key_count": base.help_key_count if base is not None else 0,
        "locales": locale_reports,
        "panel_key_count": panel_key_count,
        "panels": panels,
        "errors": errors,
    }


def format_human_report(report: dict[str, object]) -> str:
    """Format an audit report dictionary for human-readable terminal output."""
    status = str(report["status"]).upper()
    lines = [
        f"Fluent locale parity audit: {status}",
        f"Locales directory: {report['locales_dir']}",
        (
            f"Base locale: {report['base_locale']} "
            f"({report['total_keys']} keys, {report['help_key_count']} {HELP_KEY_PREFIX}* card keys)"
        ),
    ]
    locales = report.get("locales")
    if isinstance(locales, dict) and locales:
        lines.append("Locales checked:")
        for info in locales.values():
            if not isinstance(info, dict):
                continue
            utf8_tag = "UTF-8 OK" if info["utf8_valid"] else "UTF-8 FAIL"
            lf_tag = "LF OK" if info["lf_only"] else "LF FAIL"
            lines.append(
                f"  - {info['file']}: {info['total_keys']} keys "
                f"({info['help_key_count']} {HELP_KEY_PREFIX}*), {utf8_tag}, {lf_tag}"
            )
    panels = report.get("panels")
    if isinstance(panels, dict) and panels:
        lines.append(
            f"Panels checked: {len(panels)} ({report['panel_key_count']} keys per locale)"
        )
        for feature, files in panels.items():
            counts = ", ".join(
                f"{locale} {info['total_keys']} keys" for locale, info in files.items()
            )
            lines.append(f"  - {feature}: {counts}")
    errors = report.get("errors")
    if isinstance(errors, list) and errors:
        lines.append(f"Errors ({len(errors)}):")
        for err in errors:
            lines.append(f"  - {err}")
    else:
        lines.append("Errors: 0")
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument(
        "--locales-dir",
        type=Path,
        default=DEFAULT_LOCALES_DIR,
        help="directory containing Fluent (.ftl) locale files (default: assets/locales)",
    )
    parser.add_argument(
        "--base-locale",
        default=DEFAULT_BASE_LOCALE,
        help="base locale stem to compare other locales against (default: en-US)",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="emit machine-readable JSON instead of human-readable text",
    )
    args = parser.parse_args(argv)

    report = audit_locales(args.locales_dir, args.base_locale)
    if args.json:
        print(json.dumps(report, indent=2, sort_keys=True))
    else:
        print(format_human_report(report))
    return 0 if report["status"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())
