#!/usr/bin/env python3
"""Unit tests for tools/audit_privacy.py."""

from __future__ import annotations

import unittest
from pathlib import Path
import sys

TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import audit_privacy


class AuditPrivacyTests(unittest.TestCase):
    def test_clean_text_passes(self) -> None:
        sample = (
            "Host: Windows 11 desktop, Ryzen 7 7800X3D, RTX 2080 Ti.\n"
            "Author: Maintainer <12345+user@users.noreply.github.com>\n"
        )
        self.assertEqual(audit_privacy.scan_text("docs/evidence/sample.md", sample), [])

    def test_detects_windows_user_path(self) -> None:
        hits = audit_privacy.scan_text(
            "docs/note.md", "Checkout at C:/Users/alice/repo/main.rs\n"
        )
        self.assertEqual(len(hits), 1)
        self.assertIn("local-windows-user-path", hits[0])

    def test_detects_windows_default_hostname_and_pc_name(self) -> None:
        hits = audit_privacy.scan_text(
            "docs/note.md",
            "Host: desktop-9a8b7c6 and Bobs-PC on Windows-PC\n",
        )
        self.assertEqual(len(hits), 2)
        self.assertIn("windows-default-hostname", hits[0])
        self.assertIn("personal-pc-hostname", hits[1])

    def test_detects_posix_home_without_trailing_slash(self) -> None:
        hits = audit_privacy.scan_text("docs/note.md", "Home dir: /home/alice\n")
        self.assertEqual(len(hits), 1)
        self.assertIn("local-posix-home-path", hits[0])

    def test_detects_non_noreply_email(self) -> None:
        hits = audit_privacy.scan_text(
            "docs/note.md", "Contact: a,person@company.org for details.\n"
        )
        self.assertEqual(len(hits), 1)
        self.assertIn("non-noreply-email", hits[0])

    def test_allows_synthetic_redaction_test_in_introspect(self) -> None:
        hits = audit_privacy.scan_text(
            "crates/elnath_client/src/introspect.rs",
            'let s = r"C:\\Users\\Some One\\hero.vrm";\n',
        )
        self.assertEqual(hits, [])


if __name__ == "__main__":
    unittest.main()
