#!/usr/bin/env python3
"""Audit tracked repository files for leaked local paths, hostnames, and personal emails.

Stdlib-only script intended for local checks and CI. Uses pattern classes rather
than hardcoded personal strings so the auditor itself contains no personal data.
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# Files exempt from generic email or path scanning (third-party notices, lockfiles,
# and synthetic security/redaction unit tests that construct fake paths/URLs).
EMAIL_EXEMPT_FILES = {
    "Cargo.lock",
    "LICENSE",
    "NOTICE",
    "THIRD_PARTY_NOTICES.md",
}
EMAIL_EXEMPT_PREFIXES = (
    "assets/",
    "licenses/",
)
PATH_TEST_ALLOWLIST = {
    "crates/elnath_client/src/introspect.rs",
    "tools/test_audit_privacy.py",
}
HOSTNAME_TEST_ALLOWLIST = {
    "tools/test_audit_privacy.py",
}

PATTERNS: tuple[tuple[str, re.Pattern[str], set[str]], ...] = (
    (
        "local-windows-user-path",
        re.compile(r"(?i)[A-Z]:[\\/]+Users[\\/]+[A-Za-z0-9._-]+"),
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
        re.compile(r"(?i)\b(?!Windows\b)[A-Za-z]+s-PC\b"),
        HOSTNAME_TEST_ALLOWLIST,
    ),
    (
        "local-mesh-transfer",
        re.compile(r"(?i)\btail(?:scale|drop)\b"),
        {"tools/audit_privacy.py", "tools/test_audit_privacy.py"},
    ),
)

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
    "evil.com",
    "db.hunter.example",
    "leak.example",
)


def is_binary_bytes(raw: bytes) -> bool:
    return b"\x00" in raw[:8192]


def scan_text(rel_path: str, text: str) -> list[str]:
    findings: list[str] = []
    skip_email = rel_path in EMAIL_EXEMPT_FILES or rel_path.startswith(
        EMAIL_EXEMPT_PREFIXES
    )
    for line_no, line in enumerate(text.splitlines(), start=1):
        for rule_name, pattern, allowlist in PATTERNS:
            if rel_path in allowlist:
                continue
            for match in pattern.finditer(line):
                findings.append(
                    f"{rel_path}:{line_no}: [{rule_name}] {match.group(0)}"
                )
        if not skip_email and rel_path != "tools/test_audit_privacy.py":
            for match in EMAIL_RE.finditer(line):
                addr = match.group(1)
                domain = addr.rsplit("@", 1)[1].lower()
                if any(
                    domain == allowed or domain.endswith("." + allowed)
                    for allowed in ALLOWED_EMAIL_DOMAINS
                ):
                    continue
                findings.append(f"{rel_path}:{line_no}: [non-noreply-email] {addr}")
    return findings


def tracked_files(root: Path) -> list[str]:
    proc = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z"],
        check=True,
        capture_output=True,
    )
    return [p for p in proc.stdout.decode("utf-8", "surrogateescape").split("\0") if p]


def audit_repo(root: Path) -> list[str]:
    findings: list[str] = []
    for rel_path in tracked_files(root):
        full_path = root / rel_path
        if not full_path.is_file():
            continue
        raw = full_path.read_bytes()
        if is_binary_bytes(raw):
            continue
        text = raw.decode("utf-8", errors="replace")
        findings.extend(scan_text(rel_path, text))
    return findings


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Audit tracked files for personal paths, hostnames, and emails."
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
