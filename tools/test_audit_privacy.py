#!/usr/bin/env python3
"""Unit tests for tools/audit_privacy.py."""

from __future__ import annotations

import unittest
from pathlib import Path
import sys
import tempfile
from unittest.mock import patch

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

    def test_detects_wsl_msys2_and_unc_user_paths(self) -> None:
        wsl_hits = audit_privacy.scan_text(
            "docs/note.md", "Checkout at /mnt/c/Users/alice/repo and /c/Users/bob/src\n"
        )
        self.assertEqual(len(wsl_hits), 2, wsl_hits)
        self.assertTrue(all("local-wsl-msys-user-path" in h for h in wsl_hits))

        unc_hits = audit_privacy.scan_text(
            "docs/note.md", r"Share at \\buildhost\Users\alice\out and \\srv\c$\Users\bob" + "\n"
        )
        self.assertEqual(len(unc_hits), 2, unc_hits)
        self.assertTrue(all("local-unc-user-path" in h for h in unc_hits))

    def test_escaped_windows_non_profile_paths_do_not_false_positive_as_unc(self) -> None:
        safe = (
            r"Path: D:\\Projects\\Users\\widget" + "\n"
            r'JSON path: "D:\\Projects\\Users\\widget"' + "\n"
            r"Double-escaped: D:\\\\Projects\\\\Users\\\\widget" + "\n"
            r"Nested: foo\\bar\\Users\\widget" + "\n"
            r"Double-nested: foo\\\\bar\\\\Users\\\\widget" + "\n"
            r"Single: D:\Projects\Users\widget" + "\n"
        )
        self.assertEqual(audit_privacy.scan_text("docs/note.md", safe), [])

        unc = (
            r"Direct UNC: \\host\Users\alice" + "\n"
            r"Colon prefix: path:\\host\Users\alice" + "\n"
            r"File scheme: file:\\host\Users\alice" + "\n"
            r"Colon admin share: path:\\host\C$\Users\alice" + "\n"
            r'JSON UNC: "\\\\host\\Users\\alice"' + "\n"
            r'JSON extended UNC: "\\\\?\\UNC\\host\\Users\\alice"' + "\n"
            r"Extended UNC: \\?\UNC\host\Users\alice" + "\n"
            r"Extended admin share: \\?\UNC\host\C$\Users\alice" + "\n"
            r"Colon extended UNC: path:\\?\UNC\host\Users\alice" + "\n"
        )
        hits = audit_privacy.scan_text("docs/note.md", unc)
        self.assertEqual(len(hits), 9, hits)
        self.assertTrue(all("local-unc-user-path" in h for h in hits))

    def test_detects_utf16le_bom_leak(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            leak = root / "utf16_note.txt"
            leak.write_bytes("Checkout at /mnt/c/Users/alice/repo\r\n".encode("utf-16"))
            clean = root / "utf16_clean.txt"
            clean.write_bytes("Host: Windows 11 desktop\r\n".encode("utf-16"))
            with patch.object(
                audit_privacy,
                "tracked_files",
                return_value=["utf16_note.txt", "utf16_clean.txt"],
            ):
                hits = audit_privacy.audit_repo(root)
            self.assertEqual(len(hits), 1, hits)
            self.assertIn("utf16_note.txt:1:", hits[0])
            self.assertIn("local-wsl-msys-user-path", hits[0])

    def test_binary_probe_reads_at_most_8192_bytes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            blob = root / "asset.bin"
            # 32 KiB binary payload with a NUL byte inside the first 8 KiB probe window.
            blob.write_bytes((b"glTF\x00" + b"X" * 1019) * 32)
            read_sizes: list[int] = []
            real_open = Path.open

            class CountingFile:
                def __init__(self, inner):
                    self._inner = inner

                def read(self, n: int = -1) -> bytes:
                    data = self._inner.read(n)
                    read_sizes.append(len(data))
                    return data

                def __enter__(self):
                    return self

                def __exit__(self, *exc):
                    return self._inner.__exit__(*exc)

            def spy_open(path_self: Path, *args, **kwargs):
                return CountingFile(real_open(path_self, *args, **kwargs))

            with patch.object(audit_privacy, "tracked_files", return_value=["asset.bin"]):
                with patch.object(Path, "open", new=spy_open):
                    hits = audit_privacy.audit_repo(root)
            self.assertEqual(hits, [])
            self.assertEqual(read_sizes, [8192])
            self.assertLessEqual(sum(read_sizes), 8192)


if __name__ == "__main__":
    unittest.main()
