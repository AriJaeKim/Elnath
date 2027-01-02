#!/usr/bin/env python3
"""Unit tests for tools/audit_privacy.py."""

from __future__ import annotations

import os
from pathlib import Path
import sys
import tempfile
import unittest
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

    def test_broadened_personal_pc_hostnames_without_technical_false_positives(self) -> None:
        leaks = (
            "Peers: alice-pc, bob_pc, dev01-pc, pc-12345, pc_9876, PC-9A8B7C, "
            "Alices-PC, DevHost-PC, Bobs-PC-2, mary-jones-PC, mary-jones-PC-01.\n"
        )
        hits = audit_privacy.scan_text("docs/note.md", leaks)
        self.assertEqual(len(hits), 11, hits)
        self.assertTrue(all("personal-pc-hostname" in h for h in hits), hits)
        for expected in ("Alices-PC", "DevHost-PC", "Bobs-PC-2", "mary-jones-PC", "mary-jones-PC-01"):
            self.assertTrue(any(h.endswith(expected) for h in hits), (expected, hits))

        safe = (
            "Targets: Windows-PC, Windows-11-PC, graphics-pc, gaming-pc, modern-gaming-pc,\n"
            "low-end-pc, linux-pc, desktop-pc, mini-pc, PC-to-PC, x86_64-pc,\n"
            "x86_64-pc-windows-msvc, i686-pc-windows-gnu, winapi-x86_64-pc-windows-gnu,\n"
            "i686-pc-mingw32, personal-pc-hostname, multi-pc-dispatch, PC-only,\n"
            "PC-compatible, vr-pc, xr-pc, next_pc, saved_pc, frame_pc, prev_frame_pc, next_pc_1.\n"
        )
        self.assertEqual(audit_privacy.scan_text("docs/note.md", safe), [])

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

    def test_scans_assets_text_files_for_emails(self) -> None:
        for rel_path in (
            "assets/locales/en-US.ftl",
            "assets/PROVENANCE.json",
            "assets/avatars/README.md",
        ):
            with self.subTest(rel_path=rel_path):
                hits = audit_privacy.scan_text(
                    rel_path, "contact = real.person@gmail.com\n"
                )
                self.assertEqual(len(hits), 1, hits)
                self.assertIn("non-noreply-email", hits[0])
                clean = audit_privacy.scan_text(
                    rel_path, "contact = 12345+dev@users.noreply.github.com\n"
                )
                self.assertEqual(clean, [])

        self.assertEqual(
            audit_privacy.scan_text("licenses/third_party.txt", "author@vendor.org\n"),
            [],
        )

    def test_scopes_synthetic_test_email_domains_to_test_contexts(self) -> None:
        for domain in ("evil.com", "db.hunter.example", "leak.example"):
            sample = f"url = postgres://user:pass@{domain}/db\n"
            for non_test in (
                "docs/x.md",
                "assets/locales/en-US.ftl",
                "tools/audit_locales.py",
                "docs/test_notes.md",
            ):
                with self.subTest(domain=domain, path=non_test):
                    hits = audit_privacy.scan_text(non_test, sample)
                    self.assertEqual(len(hits), 1, hits)
                    self.assertIn("non-noreply-email", hits[0])

            for test_file in (
                "tools/test_npc_llm_replay.py",
                "crates/elnath_net/tests/transactional_persistence.rs",
            ):
                with self.subTest(domain=domain, path=test_file):
                    self.assertEqual(audit_privacy.scan_text(test_file, sample), [])

        rust_src = (
            'fn prod() -> &\'static str { "postgres://u:p@db.hunter.example/db" }\n'
            "#[cfg(test)]\n"
            "mod tests {\n"
            '    const RAW: &str = r#"}"#;\n'
            '    const URL: &str = "postgres://u:p@db.hunter.example/db";\n'
            '    const REAL: &str = "real.person@gmail.com";\n'
            "}\n"
        )
        hits = audit_privacy.scan_text(
            "crates/elnath_net/src/persistence/pg_store.rs", rust_src
        )
        self.assertEqual(len(hits), 2, hits)
        self.assertIn("pg_store.rs:1: [non-noreply-email] p@db.hunter.example", hits[0])
        self.assertIn("pg_store.rs:6: [non-noreply-email] real.person@gmail.com", hits[1])

    def test_allows_synthetic_redaction_test_only_inside_introspect_cfg_test(self) -> None:
        cfg_test_src = (
            "pub fn prod_ok() -> usize { 1 }\n"
            "#[cfg(test)]\n"
            "mod tests {\n"
            '    const BRACE_IN_RAW: &str = r#"}"#;\n'
            "    #[test]\n"
            "    fn redacts() {\n"
            '        let s = r"C:\\Users\\Some One\\hero.vrm";\n'
            "    }\n"
            "}\n"
        )
        self.assertEqual(
            audit_privacy.scan_text(
                "crates/elnath_client/src/introspect.rs", cfg_test_src
            ),
            [],
        )

        prod_leak_src = (
            'fn prod() { let p = r"C:\\Users\\alice\\secret"; }\n'
            "// Comment leak: /home/alice/private\n"
            '#[cfg(test)] mod tests {} fn after() { let q = "C:/Users/bob/key"; }\n'
        )
        hits = audit_privacy.scan_text(
            "crates/elnath_client/src/introspect.rs", prod_leak_src
        )
        self.assertEqual(len(hits), 3, hits)
        self.assertIn("introspect.rs:1: [local-windows-user-path]", hits[0])
        self.assertIn("introspect.rs:2: [local-posix-home-path]", hits[1])
        self.assertIn("introspect.rs:3: [local-windows-user-path]", hits[2])

        # Non-allowlisted Rust files must still flag leaked paths inside #[cfg(test)].
        other_hits = audit_privacy.scan_text(
            "crates/elnath_sim/src/simulation.rs", cfg_test_src
        )
        self.assertEqual(len(other_hits), 1, other_hits)
        self.assertIn("local-windows-user-path", other_hits[0])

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

    def test_detects_utf16_and_utf32_bom_leaks_and_skips_binary(self) -> None:
        cases = (
            ("utf16le", b"\xff\xfe", "utf-16-le"),
            ("utf16be", b"\xfe\xff", "utf-16-be"),
            ("utf32le", b"\xff\xfe\x00\x00", "utf-32-le"),
            ("utf32be", b"\x00\x00\xfe\xff", "utf-32-be"),
            ("utf8bom", b"\xef\xbb\xbf", "utf-8"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tracked: list[str] = []
            for label, bom, enc in cases:
                if enc != "utf-8":
                    self.assertEqual(audit_privacy.detect_bom_encoding(bom + b"xxxx"), enc)
                leak_name = f"{label}_leak.txt"
                clean_name = f"{label}_clean.txt"
                (root / leak_name).write_bytes(
                    bom + "Checkout at C:/Users/alice/secret\r\n".encode(enc)
                )
                (root / clean_name).write_bytes(
                    bom + "Host: Windows 11 desktop\r\n".encode(enc)
                )
                tracked.extend([leak_name, clean_name])

            # Surrogate pair straddling byte 8192 in UTF-16BE must not look binary.
            prefix = "A" * 4094  # 2-byte BOM + 8188 bytes = 8190 bytes; emoji spans 8190..8194.
            straddle_name = "utf16be_straddle.txt"
            (root / straddle_name).write_bytes(
                b"\xfe\xff" + (prefix + "\U0001f338\n/home/alice/repo\n").encode("utf-16-be")
            )
            tracked.append(straddle_name)

            # Binary payloads starting with BOM bytes + decoded NUL must skip.
            for idx, payload in enumerate(
                (
                    b"\xff\xfe\x00\x00\x00\x00\x00\x00",
                    b"\xff\xfe\x41\x00\x00\x00",
                    b"\xfe\xff\x00\x00",
                    b"\x00\x00\xfe\xff\x00\x00\x00\x00",
                )
            ):
                bin_name = f"bom_bin_{idx}.bin"
                (root / bin_name).write_bytes(payload)
                self.assertIsNone(audit_privacy.read_text_if_not_binary(root / bin_name))
                tracked.append(bin_name)

            with patch.object(audit_privacy, "tracked_files", return_value=tracked):
                hits = audit_privacy.audit_repo(root)

            self.assertEqual(len(hits), 6, hits)
            for label, _, _ in cases:
                self.assertTrue(
                    any(h.startswith(f"{label}_leak.txt:1:") and "local-windows-user-path" in h for h in hits),
                    hits,
                )
            self.assertTrue(
                any(h.startswith("utf16be_straddle.txt:2:") and "local-posix-home-path" in h for h in hits),
                hits,
            )

    def test_malformed_utf16_and_utf32_bom_files_are_scanned_not_skipped(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            # Odd-length UTF-16LE (trailing truncated byte) containing a leaked user path.
            odd_utf16le = root / "odd_utf16le.txt"
            odd_utf16le.write_bytes(
                b"\xff\xfe"
                + "Checkout at C:/Users/alice/odd_leak\r\n".encode("utf-16-le")
                + b"\xff"
            )
            # Lone high surrogate (U+D800) and lone low surrogate (U+DC00) in UTF-16LE.
            lone_high_utf16le = root / "lone_high_utf16le.txt"
            lone_high_utf16le.write_bytes(
                b"\xff\xfe\x00\xd8"
                + " path C:/Users/alice/high_surrogate\n".encode("utf-16-le")
            )
            lone_low_utf16le = root / "lone_low_utf16le.txt"
            lone_low_utf16le.write_bytes(
                b"\xff\xfe\x00\xdc"
                + " path /home/alice/low_surrogate\n".encode("utf-16-le")
            )
            # Odd-length and lone-surrogate UTF-16BE containing leaked user paths.
            odd_utf16be = root / "odd_utf16be.txt"
            odd_utf16be.write_bytes(
                b"\xfe\xff"
                + "Checkout at C:/Users/alice/odd_be\n".encode("utf-16-be")
                + b"\xff"
            )
            lone_utf16be = root / "lone_utf16be.txt"
            lone_utf16be.write_bytes(
                b"\xfe\xff\xd8\x00"
                + " path /Users/alice/be_surrogate\n".encode("utf-16-be")
            )
            # Invalid UTF-32LE code unit (> U+10FFFF) followed by a leaked user path.
            malformed_utf32le = root / "malformed_utf32le.txt"
            malformed_utf32le.write_bytes(
                b"\xff\xfe\x00\x00ABCD"
                + " path C:/Users/alice/utf32_leak\n".encode("utf-32-le")
            )

            tracked = [
                "odd_utf16le.txt",
                "lone_high_utf16le.txt",
                "lone_low_utf16le.txt",
                "odd_utf16be.txt",
                "lone_utf16be.txt",
                "malformed_utf32le.txt",
            ]
            for name in tracked:
                self.assertIsNotNone(
                    audit_privacy.read_text_if_not_binary(root / name), name
                )

            with patch.object(audit_privacy, "tracked_files", return_value=tracked):
                hits = audit_privacy.audit_repo(root)

            self.assertEqual(len(hits), 6, hits)
            self.assertTrue(
                any(h.startswith("odd_utf16le.txt:1: [local-windows-user-path]") for h in hits),
                hits,
            )
            self.assertTrue(
                any(h.startswith("lone_high_utf16le.txt:1: [local-windows-user-path]") for h in hits),
                hits,
            )
            self.assertTrue(
                any(h.startswith("lone_low_utf16le.txt:1: [local-posix-home-path]") for h in hits),
                hits,
            )
            self.assertTrue(
                any(h.startswith("odd_utf16be.txt:1: [local-windows-user-path]") for h in hits),
                hits,
            )
            self.assertTrue(
                any(h.startswith("lone_utf16be.txt:1: [local-posix-home-path]") for h in hits),
                hits,
            )
            self.assertTrue(
                any(h.startswith("malformed_utf32le.txt:1: [local-windows-user-path]") for h in hits),
                hits,
            )

    def test_audit_repo_never_follows_symlinks_and_flags_escaping_links(self) -> None:
        with tempfile.TemporaryDirectory() as outer_tmp:
            outer = Path(outer_tmp).resolve()
            outside_secret = outer / "outside_secret.txt"
            outside_secret.write_text("C:/Users/alice/outside\n", encoding="utf-8")

            root = outer / "repo"
            root.mkdir()
            clean = root / "clean.txt"
            clean.write_text("Safe note\n", encoding="utf-8")

            escape_link = root / "escape.txt"
            internal_link = root / "alias.txt"
            broken_leak_link = root / "broken_leak.txt"

            symlinks_created = False
            try:
                os.symlink(outside_secret, escape_link)
                os.symlink("clean.txt", internal_link)
                os.symlink("/Users/alice/private.vrm", broken_leak_link)
                symlinks_created = True
            except (OSError, NotImplementedError):
                # Windows without Developer Mode symlink privilege: exercise via mock below.
                pass

            opened_paths: list[Path] = []
            real_open = Path.open

            def spy_open(path_self: Path, *args, **kwargs):
                opened_paths.append(path_self.resolve())
                return real_open(path_self, *args, **kwargs)

            if symlinks_created:
                with patch.object(
                    audit_privacy,
                    "tracked_files",
                    return_value=["clean.txt", "escape.txt", "alias.txt", "broken_leak.txt"],
                ):
                    with patch.object(Path, "open", new=spy_open):
                        hits = audit_privacy.audit_repo(root)

                self.assertEqual(opened_paths, [clean.resolve()])
                self.assertIsNone(audit_privacy.read_text_if_not_binary(escape_link))
                self.assertTrue(
                    any(h.startswith("escape.txt:1: [symlink-escape]") for h in hits),
                    hits,
                )
                self.assertFalse(any(h.startswith("alias.txt:") for h in hits), hits)
                self.assertTrue(
                    any(h.startswith("broken_leak.txt:1: [local-posix-home-path]") for h in hits),
                    hits,
                )
                self.assertTrue(
                    any(h.startswith("broken_leak.txt:1: [symlink-escape]") for h in hits),
                    hits,
                )

            # Always exercise deterministic mocked symlink behavior as well.
            fake_links = {
                root / "mock_escape.txt": "../outside_secret.txt",
                root / "mock_internal.txt": "clean.txt",
                root / "mock_user_link.txt": "/Users/alice/private.vrm",
            }
            opened_paths.clear()
            with patch.object(
                audit_privacy,
                "tracked_files",
                return_value=[
                    "clean.txt",
                    "mock_escape.txt",
                    "mock_internal.txt",
                    "mock_user_link.txt",
                ],
            ), patch.object(
                audit_privacy,
                "_is_symlink_or_reparse",
                side_effect=lambda p: p in fake_links,
            ), patch.object(
                os,
                "readlink",
                side_effect=lambda p: fake_links[Path(p)],
            ), patch.object(Path, "open", new=spy_open):
                mock_hits = audit_privacy.audit_repo(root)

            self.assertEqual(opened_paths, [clean.resolve()])
            self.assertEqual(
                mock_hits,
                [
                    "mock_escape.txt:1: [symlink-escape] ../outside_secret.txt",
                    "mock_user_link.txt:1: [local-posix-home-path] /Users/alice/",
                    "mock_user_link.txt:1: [symlink-escape] /Users/alice/private.vrm",
                ],
            )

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

    def test_posix_backslash_filenames_are_preserved_and_scanned(self) -> None:
        self.assertEqual(
            audit_privacy._split_tracked_path("docs/back\\slash.md", is_windows=False),
            ("docs", "back\\slash.md"),
        )
        self.assertIsNone(
            audit_privacy._split_tracked_path("/etc/passwd", is_windows=False)
        )
        self.assertIsNone(
            audit_privacy._split_tracked_path("docs/../outside.md", is_windows=False)
        )

        # On POSIX, a literal backslash filename must not spoof allowlisted paths.
        with patch.object(audit_privacy.os, "name", "posix"):
            spoof_hits = audit_privacy.scan_text(
                "tools\\test_audit_privacy.py", "Leak: C:/Users/alice/secret\n"
            )
            self.assertEqual(
                spoof_hits,
                ["tools\\test_audit_privacy.py:1: [local-windows-user-path] C:/Users/alice"],
            )

        if os.name != "nt":
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                (root / "docs").mkdir()
                backslash_file = root / "docs" / "back\\slash.md"
                backslash_file.write_text("Leak: C:/Users/alice/posix_backslash\n", encoding="utf-8")
                with patch.object(
                    audit_privacy, "tracked_files", return_value=["docs/back\\slash.md"]
                ):
                    hits = audit_privacy.audit_repo(root)
                self.assertEqual(
                    hits,
                    ["docs/back\\slash.md:1: [local-windows-user-path] C:/Users/alice"],
                )
        else:
            # Exercise `audit_repo` POSIX component joining deterministically on Windows hosts.
            joined_parts: list[str] = []

            class FakePosixNode:
                def __init__(self, parts: tuple[str, ...] = ()) -> None:
                    self._parts = parts

                def resolve(self, strict: bool = False) -> FakePosixNode:
                    return self

                def __truediv__(self, part: str) -> FakePosixNode:
                    joined_parts.append(part)
                    return FakePosixNode(self._parts + (part,))

                def is_file(self) -> bool:
                    return self._parts == ("docs", "back\\slash.md")

                def is_relative_to(self, other: FakePosixNode) -> bool:
                    return True

            fake_root = FakePosixNode()
            with patch.object(audit_privacy.os, "name", "posix"), patch.object(
                audit_privacy, "tracked_files", return_value=["docs/back\\slash.md"]
            ), patch.object(
                audit_privacy, "_is_symlink_or_reparse", return_value=False
            ), patch.object(
                audit_privacy,
                "read_text_if_not_binary",
                side_effect=lambda p: "Leak: C:/Users/alice/posix_backslash\n"
                if getattr(p, "_parts", ()) == ("docs", "back\\slash.md")
                else None,
            ):
                hits = audit_privacy.audit_repo(fake_root)  # type: ignore[arg-type]

            self.assertEqual(joined_parts, ["docs", "back\\slash.md"])
            self.assertEqual(
                hits,
                ["docs/back\\slash.md:1: [local-windows-user-path] C:/Users/alice"],
            )

    def test_symlink_loop_runtime_error_reports_finding_without_crashing(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            clean = root / "clean.txt"
            clean.write_text("Safe note\n", encoding="utf-8")

            # Real self-referential symlink loop when OS privileges permit creating symlinks.
            loop_link = root / "real_loop.txt"
            try:
                os.symlink("real_loop.txt", loop_link)
            except (OSError, NotImplementedError):
                pass
            else:
                with patch.object(
                    audit_privacy, "tracked_files", return_value=["real_loop.txt"]
                ):
                    real_hits = audit_privacy.audit_repo(root)
                self.assertEqual(
                    real_hits, ["real_loop.txt:1: [symlink-escape] real_loop.txt"]
                )

            # Deterministically exercise RuntimeError across all three Path.resolve() sites.
            real_resolve = Path.resolve
            loop_targets = {
                root / "link_loop.txt",
                root / "reparse_loop.txt",
                root / "file_loop.txt",
            }
            (root / "file_loop.txt").write_text("Safe note\n", encoding="utf-8")

            def fake_resolve(path_self: Path, *args, **kwargs) -> Path:
                if path_self in loop_targets:
                    raise RuntimeError(f"Symlink loop from {path_self!r}")
                return real_resolve(path_self, *args, **kwargs)

            def fake_is_link(path_obj: Path) -> bool:
                return path_obj in {root / "link_loop.txt", root / "reparse_loop.txt"}

            def fake_readlink(path_obj: Path) -> str:
                if Path(path_obj) == root / "link_loop.txt":
                    return "link_loop.txt"
                raise OSError("reparse point without readlink target")

            with patch.object(
                audit_privacy,
                "tracked_files",
                return_value=[
                    "clean.txt",
                    "link_loop.txt",
                    "reparse_loop.txt",
                    "file_loop.txt",
                ],
            ), patch.object(
                audit_privacy, "_is_symlink_or_reparse", side_effect=fake_is_link
            ), patch.object(
                os, "readlink", side_effect=fake_readlink
            ), patch.object(
                Path, "resolve", new=fake_resolve
            ):
                hits = audit_privacy.audit_repo(root)

            self.assertEqual(
                hits,
                [
                    "link_loop.txt:1: [symlink-escape] link_loop.txt",
                    "reparse_loop.txt:1: [symlink-escape] reparse_loop.txt",
                    "file_loop.txt:1: [symlink-escape] file_loop.txt",
                ],
            )

    def test_symlink_loop_py313_non_strict_resolve_caught(self) -> None:
        import errno

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            eloop_link = root / "eloop_link.txt"
            unresolved_link = root / "unresolved_link.txt"
            real_resolve = Path.resolve

            def fake_resolve(path_self: Path, strict: bool = False) -> Path:
                if path_self == eloop_link:
                    if strict:
                        raise OSError(errno.ELOOP, "Too many levels of symbolic links")
                    return path_self
                if path_self == unresolved_link:
                    return path_self
                return real_resolve(path_self, strict=strict)

            def fake_is_link(path_obj: Path) -> bool:
                return path_obj in {eloop_link, unresolved_link}

            def fake_readlink(path_obj: Path) -> str:
                return Path(path_obj).name

            with patch.object(
                audit_privacy,
                "tracked_files",
                return_value=["eloop_link.txt", "unresolved_link.txt"],
            ), patch.object(
                audit_privacy, "_is_symlink_or_reparse", side_effect=fake_is_link
            ), patch.object(
                os, "readlink", side_effect=fake_readlink
            ), patch.object(
                Path, "resolve", new=fake_resolve
            ):
                hits = audit_privacy.audit_repo(root)

            self.assertEqual(
                hits,
                [
                    "eloop_link.txt:1: [symlink-escape] eloop_link.txt",
                    "unresolved_link.txt:1: [symlink-escape] unresolved_link.txt",
                ],
            )

    def test_hostname_regex_no_catastrophic_backtracking(self) -> None:
        import time

        prefix = "x86_64-" * 200
        start = time.monotonic()
        hits_pc = audit_privacy.scan_text("docs/perf.md", f"{prefix}pc\n")
        hits_miss = audit_privacy.scan_text("docs/perf.md", f"{prefix}host\n")
        elapsed = time.monotonic() - start
        self.assertEqual(hits_pc, [])
        self.assertEqual(hits_miss, [])
        self.assertLess(elapsed, 0.5)

    def test_real_repository_passes(self) -> None:
        self.assertEqual(audit_privacy.audit_repo(audit_privacy.ROOT), [])


if __name__ == "__main__":
    unittest.main()
