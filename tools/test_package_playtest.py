"""Standard-library tests for tools/package_playtest.py."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

import package_playtest as packager


def _sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class SyntheticRepoMixin:
    """Helpers for building isolated synthetic repositories and binaries."""

    def make_workspace(self) -> tuple[Path, Path, Path, Path]:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name)
        repo = base / "repo"
        bins = base / "bins"
        out_dir = base / "out"
        repo.mkdir()
        bins.mkdir()

        (repo / "LICENSE").write_text("MIT License\n", encoding="utf-8")
        (repo / "README.md").write_text("# Elnath Test\n", encoding="utf-8")
        (repo / "NOTICE").write_text("Third-party notices\n", encoding="utf-8")

        assets = {
            "assets/avatars/traveler.vrm": b"glTF-traveler-vrm-bytes",
            "assets/locales/en-US.ftl": b"title = Elnath\n",
            "assets/textures/meadow.png": b"\x89PNG\r\n\x1a\nmeadow",
            "assets/textures/README.md": b"Textures guide\n",
        }
        provenance: dict[str, dict[str, str]] = {}
        for rel, content in assets.items():
            path = repo / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
            provenance[rel] = {
                "sha256": _sha256(content),
                "license": "MIT",
                "origin": "Synthetic test asset",
                "author": "Test",
            }
        (repo / "assets" / "PROVENANCE.json").write_text(
            json.dumps(provenance, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )

        client_bin = bins / "elnath_client.exe"
        server_bin = bins / "elnath_server.exe"
        client_bin.write_bytes(b"MZ-synthetic-client-binary-v1")
        server_bin.write_bytes(b"MZ-synthetic-server-binary-v1")
        return repo, client_bin, server_bin, out_dir


class StagingAndChecksumsTests(SyntheticRepoMixin, unittest.TestCase):
    def test_synthetic_staging_and_manifest_outputs(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        manifest = packager.package_playtest(
            tag="v0.2.0-playtest.1",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )

        stem = "elnath-v0.2.0-playtest.1-windows-x86_64"
        stage_dir = out_dir / stem
        zip_path = out_dir / f"{stem}.zip"
        outer_sums = out_dir / "SHA256SUMS.txt"
        manifest_path = out_dir / "release_manifest.json"

        self.assertTrue(stage_dir.is_dir())
        self.assertTrue(zip_path.is_file())
        self.assertTrue(outer_sums.is_file())
        self.assertTrue(manifest_path.is_file())

        expected_payload = sorted([
            "LICENSE",
            "NOTICE",
            "README.md",
            "assets/PROVENANCE.json",
            "assets/avatars/traveler.vrm",
            "assets/locales/en-US.ftl",
            "assets/textures/README.md",
            "assets/textures/meadow.png",
            "elnath_client.exe",
            "elnath_server.exe",
        ])

        inner_sums_path = stage_dir / "SHA256SUMS.txt"
        inner_raw = inner_sums_path.read_bytes()
        self.assertFalse(inner_raw.startswith(b"\xef\xbb\xbf"))
        self.assertNotIn(b"\r", inner_raw)
        self.assertTrue(inner_raw.endswith(b"\n"))

        inner_lines = inner_raw.decode("utf-8").splitlines()
        self.assertEqual(len(inner_lines), len(expected_payload))
        parsed_paths = []
        for line in inner_lines:
            digest, rel = line.split("  ", 1)
            parsed_paths.append(rel)
            self.assertEqual(digest, _sha256((stage_dir / rel).read_bytes()))
        self.assertEqual(parsed_paths, expected_payload)

        outer_raw = outer_sums.read_bytes()
        self.assertFalse(outer_raw.startswith(b"\xef\xbb\xbf"))
        self.assertNotIn(b"\r", outer_raw)
        self.assertTrue(outer_raw.endswith(b"\n"))
        self.assertEqual(
            outer_raw.decode("utf-8"),
            f"{_sha256(zip_path.read_bytes())}  {zip_path.name}\n",
        )

        loaded_manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertEqual(loaded_manifest, manifest)
        self.assertEqual(loaded_manifest["tag"], "v0.2.0-playtest.1")
        self.assertEqual(loaded_manifest["archive_stem"], stem)
        self.assertEqual(loaded_manifest["assets_verified_count"], 4)
        self.assertEqual(loaded_manifest["payload_file_count"], len(expected_payload))
        self.assertEqual(loaded_manifest["zip_member_count"], len(expected_payload) + 1)
        self.assertTrue(loaded_manifest["zip_verified"])
        self.assertEqual(
            loaded_manifest["binaries"]["client"]["sha256"],
            _sha256(client_bin.read_bytes()),
        )
        self.assertEqual(
            loaded_manifest["binaries"]["server"]["sha256"],
            _sha256(server_bin.read_bytes()),
        )

    def test_reproducible_zip_and_manifest_across_runs(self):
        repo, client_bin, server_bin, out_dir_1 = self.make_workspace()
        out_dir_2 = out_dir_1.parent / "out_second"

        packager.package_playtest(
            tag="v0.2.0-playtest.2",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir_1,
        )

        # Perturb source file mtimes between runs to prove archive bytes stay identical.
        os.utime(client_bin, (1_700_000_000, 1_700_000_000))
        os.utime(repo / "README.md", (1_710_000_000, 1_710_000_000))

        packager.package_playtest(
            tag="v0.2.0-playtest.2",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir_2,
        )

        zip_name = "elnath-v0.2.0-playtest.2-windows-x86_64.zip"
        self.assertEqual((out_dir_1 / zip_name).read_bytes(), (out_dir_2 / zip_name).read_bytes())
        self.assertEqual(
            (out_dir_1 / "SHA256SUMS.txt").read_bytes(),
            (out_dir_2 / "SHA256SUMS.txt").read_bytes(),
        )
        self.assertEqual(
            (out_dir_1 / "release_manifest.json").read_bytes(),
            (out_dir_2 / "release_manifest.json").read_bytes(),
        )

    def test_crlf_ftl_and_md_accepted_against_lf_provenance(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        ftl = repo / "assets" / "locales" / "en-US.ftl"
        ftl.write_bytes(b"title = Elnath\r\n")

        manifest = packager.package_playtest(
            tag="v0.2.0-playtest.3",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )
        self.assertTrue(manifest["zip_verified"])

    def test_cli_invocation_succeeds_and_emits_json(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        result = subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                str(Path(packager.__file__).resolve()),
                "--tag",
                "v0.2.0-playtest.cli",
                "--client-bin",
                str(client_bin),
                "--server-bin",
                str(server_bin),
                "--repo-root",
                str(repo),
                "--out-dir",
                str(out_dir),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, msg=result.stderr)
        self.assertEqual(result.stderr, "")
        summary = json.loads(result.stdout)
        self.assertEqual(summary["status"], "pass")
        self.assertEqual(summary["tag"], "v0.2.0-playtest.cli")
        self.assertTrue(summary["zip_verified"])


class ForbiddenFileTests(SyntheticRepoMixin, unittest.TestCase):
    def test_forbidden_files_under_assets_rejected(self):
        cases = [
            "assets/avatars/Ajian-AC02.ajian",
            "assets/avatars/UPPER.AJIAN",
            "assets/Start.html",
            "assets/sub/START.HTML",
            "assets/textures/Thumbs.db",
            "assets/thumbs.db",
            "assets/.DS_Store",
            "assets/avatars/.ds_store",
            "assets/debug.pdb",
            "assets/solo.save",
            "assets/world.seats",
            "assets/world.mark",
        ]
        for rel in cases:
            with self.subTest(rel=rel):
                repo, client_bin, server_bin, out_dir = self.make_workspace()
                bad_file = repo / rel
                bad_file.parent.mkdir(parents=True, exist_ok=True)
                bad_file.write_bytes(b"forbidden-content")
                with self.assertRaisesRegex(packager.PackagingError, "forbidden"):
                    packager.package_playtest(
                        tag="v0.2.0-playtest.bad",
                        client_bin=client_bin,
                        server_bin=server_bin,
                        repo_root=repo,
                        out_dir=out_dir,
                    )

    def test_forbidden_file_listed_in_provenance_still_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        rel = "assets/avatars/private.ajian"
        content = b"private-ajian"
        (repo / rel).write_bytes(content)
        prov_path = repo / "assets" / "PROVENANCE.json"
        records = json.loads(prov_path.read_text(encoding="utf-8"))
        records[rel] = {
            "sha256": _sha256(content),
            "license": "MIT",
            "origin": "Forbidden even if listed",
            "author": "Test",
        }
        prov_path.write_text(json.dumps(records), encoding="utf-8")

        with self.assertRaisesRegex(packager.PackagingError, "forbidden"):
            packager.package_playtest(
                tag="v0.2.0-playtest.bad",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

    def test_forbidden_binary_filename_rejected(self):
        repo, _, server_bin, out_dir = self.make_workspace()
        bad_bin = server_bin.parent / "elnath_client.pdb"
        bad_bin.write_bytes(b"pdb-bytes")
        with self.assertRaisesRegex(packager.PackagingError, "forbidden"):
            packager.package_playtest(
                tag="v0.2.0-playtest.bad",
                client_bin=bad_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )


class ValidationErrorTests(SyntheticRepoMixin, unittest.TestCase):
    def test_missing_binaries_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        missing_client = client_bin.parent / "missing_client.exe"
        with self.assertRaisesRegex(packager.PackagingError, "client binary does not exist"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=missing_client,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

        missing_server = server_bin.parent / "missing_server.exe"
        with self.assertRaisesRegex(packager.PackagingError, "server binary does not exist"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin,
                server_bin=missing_server,
                repo_root=repo,
                out_dir=out_dir,
            )

    def test_directory_or_empty_binary_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        dir_path = client_bin.parent / "not_a_file"
        dir_path.mkdir()
        with self.assertRaisesRegex(packager.PackagingError, "not a regular file"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=dir_path,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

        client_bin.write_bytes(b"")
        with self.assertRaisesRegex(packager.PackagingError, "is empty"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

    def test_cli_missing_binary_exits_nonzero(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        client_bin.unlink()
        result = subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                str(Path(packager.__file__).resolve()),
                "--tag",
                "v0.2.0-playtest.1",
                "--client-bin",
                str(client_bin),
                "--server-bin",
                str(server_bin),
                "--repo-root",
                str(repo),
                "--out-dir",
                str(out_dir),
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("client binary does not exist", result.stderr)

    def test_missing_tracked_asset_and_untracked_stray_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        (repo / "assets" / "textures" / "meadow.png").unlink()
        with self.assertRaisesRegex(packager.PackagingError, "missing tracked asset"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

        repo2, client_bin2, server_bin2, out_dir2 = self.make_workspace()
        (repo2 / "assets" / "textures" / "unlisted.png").write_bytes(b"stray")
        with self.assertRaisesRegex(packager.PackagingError, "untracked file under assets/"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin2,
                server_bin=server_bin2,
                repo_root=repo2,
                out_dir=out_dir2,
            )

    def test_provenance_hash_mismatch_and_unapproved_license_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        (repo / "assets" / "textures" / "meadow.png").write_bytes(b"tampered")
        with self.assertRaisesRegex(packager.PackagingError, "SHA-256 mismatch"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

        repo2, client_bin2, server_bin2, out_dir2 = self.make_workspace()
        prov = repo2 / "assets" / "PROVENANCE.json"
        records = json.loads(prov.read_text(encoding="utf-8"))
        records["assets/textures/meadow.png"]["license"] = "CC-BY-NC-4.0"
        prov.write_text(json.dumps(records), encoding="utf-8")
        with self.assertRaisesRegex(packager.PackagingError, "unapproved asset license"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin2,
                server_bin=server_bin2,
                repo_root=repo2,
                out_dir=out_dir2,
            )

    def test_invalid_tag_and_missing_required_doc_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        for bad_tag in ("../escape", "v1/bad", "v1 bad", ".hidden", "v1..2"):
            with self.subTest(bad_tag=bad_tag):
                with self.assertRaisesRegex(packager.PackagingError, "invalid release tag"):
                    packager.package_playtest(
                        tag=bad_tag,
                        client_bin=client_bin,
                        server_bin=server_bin,
                        repo_root=repo,
                        out_dir=out_dir,
                    )

        (repo / "LICENSE").unlink()
        with self.assertRaisesRegex(packager.PackagingError, "required document LICENSE"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

    def test_duplicate_provenance_keys_and_unsafe_out_dir_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        (repo / "assets" / "PROVENANCE.json").write_text(
            '{"assets/locales/en-US.ftl": {}, "assets/locales/en-US.ftl": {}}',
            encoding="utf-8",
        )
        with self.assertRaisesRegex(packager.PackagingError, "duplicate JSON key"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )

        repo2, client_bin2, server_bin2, out_dir2 = self.make_workspace()
        for bad_out in (repo2, repo2 / "assets"):
            with self.subTest(bad_out=bad_out):
                with self.assertRaisesRegex(packager.PackagingError, "--out-dir"):
                    packager.package_playtest(
                        tag="v0.2.0-playtest.1",
                        client_bin=client_bin2,
                        server_bin=server_bin2,
                        repo_root=repo2,
                        out_dir=bad_out,
                    )

        overlapping_stage = out_dir2 / "elnath-v0.2.0-playtest.1-windows-x86_64"
        overlapping_stage.mkdir(parents=True)
        nested_client = overlapping_stage / "elnath_client.exe"
        nested_client.write_bytes(b"nested-client")
        with self.assertRaisesRegex(packager.PackagingError, "overwrite client binary"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=nested_client,
                server_bin=server_bin2,
                repo_root=repo2,
                out_dir=out_dir2,
            )


class ZipRoundTripTests(SyntheticRepoMixin, unittest.TestCase):
    def test_zip_round_trip_extraction_matches_inner_and_outer_sums(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        tag = "v0.2.0-playtest.rt"
        manifest = packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )

        stem = f"elnath-{tag}-windows-x86_64"
        zip_path = out_dir / f"{stem}.zip"
        outer_sums = out_dir / "SHA256SUMS.txt"
        stage_dir = out_dir / stem

        verified = packager.verify_release_archive(zip_path, outer_sums, stage_dir=stage_dir)
        self.assertTrue(verified["zip_verified"])
        self.assertEqual(verified["archive_sha256"], manifest["archive_sha256"])

        extract_dir = out_dir / "extracted"
        with zipfile.ZipFile(zip_path, "r") as zf:
            self.assertIsNone(zf.testzip())
            zf.extractall(extract_dir)

        inner_lines = (extract_dir / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines()
        self.assertEqual(len(inner_lines), manifest["payload_file_count"])
        for line in inner_lines:
            expected, rel = line.split("  ", 1)
            extracted_file = extract_dir / rel
            self.assertTrue(extracted_file.is_file(), f"missing extracted {rel}")
            self.assertEqual(_sha256(extracted_file.read_bytes()), expected)
            self.assertEqual(extracted_file.read_bytes(), (stage_dir / rel).read_bytes())

    def test_tampered_outer_and_inner_checksums_detected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        tag = "v0.2.0-playtest.tamper"
        packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )
        stem = f"elnath-{tag}-windows-x86_64"
        zip_path = out_dir / f"{stem}.zip"
        outer_sums = out_dir / "SHA256SUMS.txt"

        # Tamper with outer SHA256SUMS.txt
        outer_sums.write_bytes(f"{'0' * 64}  {zip_path.name}\n".encode("utf-8"))
        with self.assertRaisesRegex(packager.PackagingError, "outer SHA256SUMS.txt mismatch"):
            packager.verify_release_archive(zip_path, outer_sums)

        # Build a zip where a payload file diverges from inner SHA256SUMS.txt
        tampered_zip = out_dir / "tampered.zip"
        with zipfile.ZipFile(zip_path, "r") as src, zipfile.ZipFile(tampered_zip, "w") as dst:
            for info in src.infolist():
                data = src.read(info.filename)
                if info.filename == "README.md":
                    data = b"tampered readme\n"
                dst.writestr(info, data)
        tampered_outer = out_dir / "tampered_SHA256SUMS.txt"
        tampered_outer.write_bytes(
            f"{_sha256(tampered_zip.read_bytes())}  {tampered_zip.name}\n".encode("utf-8")
        )
        with self.assertRaisesRegex(packager.PackagingError, "inner SHA256SUMS.txt mismatch"):
            packager.verify_release_archive(tampered_zip, tampered_outer)

    def test_zip_with_forbidden_member_or_traversal_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        bad_zip = out_dir / "bad_member.zip"
        out_dir.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(bad_zip, "w") as zf:
            zf.writestr("SHA256SUMS.txt", f"{_sha256(b'x')}  Start.html\n")
            zf.writestr("Start.html", b"x")
        bad_outer = out_dir / "bad_outer.txt"
        bad_outer.write_bytes(
            f"{_sha256(bad_zip.read_bytes())}  {bad_zip.name}\n".encode("utf-8")
        )
        with self.assertRaisesRegex(packager.PackagingError, "forbidden"):
            packager.verify_release_archive(bad_zip, bad_outer)

        traversal_zip = out_dir / "traversal.zip"
        with zipfile.ZipFile(traversal_zip, "w") as zf:
            zf.writestr("../evil.txt", b"evil")
            zf.writestr("SHA256SUMS.txt", f"{_sha256(b'evil')}  ../evil.txt\n")
        traversal_outer = out_dir / "traversal_outer.txt"
        traversal_outer.write_bytes(
            f"{_sha256(traversal_zip.read_bytes())}  {traversal_zip.name}\n".encode("utf-8")
        )
        with self.assertRaisesRegex(packager.PackagingError, "must stay normalized"):
            packager.verify_release_archive(traversal_zip, traversal_outer)

    def test_bom_and_crlf_checksum_files_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        tag = "v0.2.0-playtest.enc"
        packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )
        zip_path = out_dir / f"elnath-{tag}-windows-x86_64.zip"
        outer_sums = out_dir / "SHA256SUMS.txt"
        original = outer_sums.read_bytes()

        outer_sums.write_bytes(b"\xef\xbb\xbf" + original)
        with self.assertRaisesRegex(packager.PackagingError, "UTF-8 BOM"):
            packager.verify_release_archive(zip_path, outer_sums)

        outer_sums.write_bytes(original.replace(b"\n", b"\r\n"))
        with self.assertRaisesRegex(packager.PackagingError, "LF line endings"):
            packager.verify_release_archive(zip_path, outer_sums)


class RealRepositoryTests(unittest.TestCase):
    def test_real_repo_assets_package_cleanly_into_tempdir(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            client_bin = base / "elnath_client.exe"
            server_bin = base / "elnath_server.exe"
            out_dir = base / "out"
            client_bin.write_bytes(b"MZ-real-repo-smoke-client")
            server_bin.write_bytes(b"MZ-real-repo-smoke-server")

            manifest = packager.package_playtest(
                tag="v0.0.0-playtest.check",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=packager.ROOT,
                out_dir=out_dir,
            )
            self.assertTrue(manifest["zip_verified"])
            self.assertGreaterEqual(manifest["assets_verified_count"], 40)
            self.assertIn("LICENSE", manifest["docs"])
            self.assertIn("README.md", manifest["docs"])


if __name__ == "__main__":
    unittest.main()
