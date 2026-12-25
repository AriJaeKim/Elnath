"""Offline unit tests for tools/package_playtest.py. Standard library only.

    python -I -B -m unittest discover -s tools -p "test_package_playtest.py" -v
"""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import zipfile

TOOLS = Path(__file__).resolve().parent
REPO_ROOT = TOOLS.parent
SCRIPT = TOOLS / "package_playtest.py"

_spec = importlib.util.spec_from_file_location("package_playtest", SCRIPT)
assert _spec is not None and _spec.loader is not None
packager = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = packager
_spec.loader.exec_module(packager)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


class SyntheticRepoMixin:
    """Create an isolated synthetic Elnath repository and dummy release binaries."""

    def make_fixture(self) -> tuple[Path, Path, Path, Path]:
        temp_dir = tempfile.TemporaryDirectory(prefix="elnath-pkg-test-")
        self.addCleanup(temp_dir.cleanup)
        base = Path(temp_dir.name)
        repo = base / "repo"
        bins = base / "bins"
        out = base / "out"
        (repo / "assets" / "avatars").mkdir(parents=True)
        (repo / "assets" / "locales").mkdir(parents=True)
        (repo / "assets" / "textures").mkdir(parents=True)
        bins.mkdir(parents=True)

        (repo / "LICENSE").write_bytes(b"MIT License\n")
        (repo / "README.md").write_bytes(b"# Elnath\n")
        (repo / "NOTICE").write_bytes(b"Elnath Notice\n")

        assets = {
            "assets/avatars/traveler.vrm": b"VRM-BINARY-PAYLOAD-001",
            "assets/locales/en-US.ftl": b"greeting = Hello\n",
            "assets/textures/stone.png": b"\x89PNG\r\n\x1a\nFAKEPNG",
        }
        provenance = {}
        for rel, data in assets.items():
            target = repo / rel
            target.write_bytes(data)
            provenance[rel] = {
                "sha256": sha256_bytes(data),
                "license": "MIT",
                "origin": "Synthetic unit test asset",
                "author": "Test",
            }
        (repo / "assets" / "PROVENANCE.json").write_text(
            json.dumps(provenance, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
            newline="\n",
        )

        client_bin = bins / "elnath_client.exe"
        server_bin = bins / "elnath_server.exe"
        client_bin.write_bytes(b"MZ-SYNTHETIC-CLIENT-BINARY")
        server_bin.write_bytes(b"MZ-SYNTHETIC-SERVER-BINARY")
        return repo, client_bin, server_bin, out

    def run_cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )


class PlaytestPackagerTests(SyntheticRepoMixin, unittest.TestCase):
    def test_synthetic_staging_checksums_manifest_and_zip_round_trip(self):
        repo, client_bin, server_bin, out = self.make_fixture()
        tag = "v0.3.1-playtest.2"

        proc = self.run_cli(
            "--tag", tag,
            "--client-bin", str(client_bin),
            "--server-bin", str(server_bin),
            "--repo-root", str(repo),
            "--out-dir", str(out),
        )
        self.assertEqual(proc.returncode, 0, f"stdout={proc.stdout}\nstderr={proc.stderr}")
        summary = json.loads(proc.stdout)
        self.assertEqual(summary["status"], "ok")
        self.assertEqual(summary["tag"], tag)

        stem = f"elnath-{tag}-windows-x86_64"
        stage_dir = out / stem
        zip_path = out / f"{stem}.zip"
        inner_sums = stage_dir / "SHA256SUMS.txt"
        outer_sums = out / "SHA256SUMS.txt"
        manifest_path = out / "release_manifest.json"

        for expected_path in (stage_dir, zip_path, inner_sums, outer_sums, manifest_path):
            self.assertTrue(expected_path.exists(), f"missing {expected_path}")

        # Verify expected staged layout.
        expected_non_manifest = sorted([
            "LICENSE",
            "NOTICE",
            "README.md",
            "assets/PROVENANCE.json",
            "assets/avatars/traveler.vrm",
            "assets/locales/en-US.ftl",
            "assets/textures/stone.png",
            "elnath_client.exe",
            "elnath_server.exe",
        ])
        actual_stage_files = sorted(
            p.relative_to(stage_dir).as_posix()
            for p in stage_dir.rglob("*")
            if p.is_file()
        )
        self.assertEqual(actual_stage_files, sorted([*expected_non_manifest, "SHA256SUMS.txt"]))

        # Verify inner SHA256SUMS.txt format: UTF-8 without BOM, LF only, sorted forward slashes.
        inner_raw = inner_sums.read_bytes()
        self.assertFalse(inner_raw.startswith(b"\xef\xbb\xbf"))
        self.assertNotIn(b"\r", inner_raw)
        self.assertNotIn(b"\\", inner_raw)
        inner_rows = packager.parse_sha256sums(inner_raw, "inner")
        self.assertEqual([rel for _, rel in inner_rows], expected_non_manifest)
        for digest, rel in inner_rows:
            self.assertEqual(digest, sha256_bytes((stage_dir / rel).read_bytes()))

        # Verify outer SHA256SUMS.txt format and digest.
        outer_raw = outer_sums.read_bytes()
        self.assertFalse(outer_raw.startswith(b"\xef\xbb\xbf"))
        self.assertNotIn(b"\r", outer_raw)
        expected_zip_sha = sha256_bytes(zip_path.read_bytes())
        self.assertEqual(outer_raw.decode("utf-8"), f"{expected_zip_sha}  {zip_path.name}\n")

        # Verify release_manifest.json contents.
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        self.assertEqual(manifest["schema_version"], 1)
        self.assertEqual(manifest["tag"], tag)
        self.assertEqual(manifest["archive_stem"], stem)
        self.assertEqual(manifest["zip_filename"], zip_path.name)
        self.assertEqual(manifest["zip_sha256"], expected_zip_sha)
        self.assertEqual(manifest["zip_size_bytes"], zip_path.stat().st_size)
        self.assertEqual(manifest["file_count"], len(expected_non_manifest))
        self.assertEqual(manifest["zip_member_count"], len(expected_non_manifest) + 1)
        self.assertEqual(manifest["asset_count"], 3)
        self.assertEqual(manifest["fixed_zip_timestamp"], packager.DEFAULT_FIXED_ZIP_TIMESTAMP_ISO)
        self.assertEqual([f["path"] for f in manifest["files"]], expected_non_manifest)

        # Round-trip extract zip to a fresh folder and verify every extracted file against inner SHA256SUMS.txt.
        extract_dir = out / "extracted"
        with zipfile.ZipFile(zip_path, "r") as zf:
            self.assertIsNone(zf.testzip())
            self.assertEqual(zf.namelist(), sorted([*expected_non_manifest, "SHA256SUMS.txt"]))
            for info in zf.infolist():
                self.assertEqual(info.compress_type, zipfile.ZIP_DEFLATED)
                self.assertEqual(info.date_time, packager.DEFAULT_FIXED_ZIP_TIMESTAMP)
            zf.extractall(extract_dir)

        extracted_inner_rows = packager.parse_sha256sums(
            (extract_dir / "SHA256SUMS.txt").read_bytes(), "extracted"
        )
        self.assertEqual(extracted_inner_rows, inner_rows)
        for digest, rel in extracted_inner_rows:
            self.assertEqual(digest, sha256_bytes((extract_dir / rel).read_bytes()))

    def test_deterministic_zip_and_manifest_across_runs(self):
        repo, client_bin, server_bin, out1 = self.make_fixture()
        out2 = out1.parent / "out2"
        tag = "v0.4.0-playtest.1"

        res1 = packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out1,
        )
        # Shift source file mtime between runs to verify fixed timestamps keep zip byte-identical.
        os.utime(client_bin, (1_700_000_000, 1_700_000_000))
        os.utime(repo / "README.md", (1_700_000_100, 1_700_000_100))

        res2 = packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out2,
        )
        self.assertEqual(res1.zip_path.read_bytes(), res2.zip_path.read_bytes())
        self.assertEqual(res1.outer_sums_path.read_bytes(), res2.outer_sums_path.read_bytes())
        self.assertEqual(res1.manifest_path.read_bytes(), res2.manifest_path.read_bytes())

    def test_preserve_timestamps_mode(self):
        repo, client_bin, server_bin, out = self.make_fixture()
        # Set a known even-second UTC mtime: 2025-06-15 12:30:40 UTC
        known_ts = 1749990640
        os.utime(client_bin, (known_ts, known_ts))

        proc = self.run_cli(
            "--tag", "v0.4.0-playtest.2",
            "--client-bin", str(client_bin),
            "--server-bin", str(server_bin),
            "--repo-root", str(repo),
            "--out-dir", str(out),
            "--preserve-timestamps",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        manifest = json.loads((out / "release_manifest.json").read_text(encoding="utf-8"))
        self.assertIsNone(manifest["fixed_zip_timestamp"])

        zip_path = out / "elnath-v0.4.0-playtest.2-windows-x86_64.zip"
        with zipfile.ZipFile(zip_path, "r") as zf:
            self.assertEqual(zf.getinfo("elnath_client.exe").date_time, (2025, 6, 15, 12, 30, 40))

    def test_forbidden_files_rejected(self):
        forbidden_cases = [
            "assets/avatars/Ajian-AC02.ajian",
            "assets/Start.html",
            "assets/textures/Thumbs.db",
            "assets/.DS_Store",
            "assets/avatars/debug.pdb",
            "assets/solo.save",
            "assets/zone.seats",
        ]
        for rel in forbidden_cases:
            with self.subTest(forbidden=rel):
                repo, client_bin, server_bin, out = self.make_fixture()
                bad_file = repo / rel
                bad_file.parent.mkdir(parents=True, exist_ok=True)
                bad_file.write_bytes(b"forbidden")

                proc = self.run_cli(
                    "--tag", "v0.3.1-playtest.1",
                    "--client-bin", str(client_bin),
                    "--server-bin", str(server_bin),
                    "--repo-root", str(repo),
                    "--out-dir", str(out),
                )
                self.assertEqual(proc.returncode, 1)
                self.assertIn("forbidden", proc.stderr.lower())
                self.assertFalse(out.exists(), "failed validation must not write output artifacts")

    def test_forbidden_file_even_if_listed_in_provenance_is_rejected(self):
        repo, client_bin, server_bin, out = self.make_fixture()
        bad_rel = "assets/avatars/Ajian-AC02.ajian"
        data = b"private-avatar"
        (repo / bad_rel).write_bytes(data)
        prov_path = repo / "assets" / "PROVENANCE.json"
        prov = json.loads(prov_path.read_text(encoding="utf-8"))
        prov[bad_rel] = {
            "sha256": sha256_bytes(data),
            "license": "MIT",
            "origin": "Forbidden test",
            "author": "Test",
        }
        prov_path.write_text(json.dumps(prov), encoding="utf-8")

        with self.assertRaisesRegex(packager.PackagingError, "forbidden"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

    def test_missing_or_invalid_binaries_rejected(self):
        repo, client_bin, server_bin, out = self.make_fixture()

        # Missing client binary
        missing_client = client_bin.parent / "missing_client.exe"
        proc = self.run_cli(
            "--tag", "v0.3.1-playtest.1",
            "--client-bin", str(missing_client),
            "--server-bin", str(server_bin),
            "--repo-root", str(repo),
            "--out-dir", str(out),
        )
        self.assertEqual(proc.returncode, 1)
        self.assertIn("--client-bin", proc.stderr)

        # Missing server binary
        missing_server = server_bin.parent / "missing_server.exe"
        proc = self.run_cli(
            "--tag", "v0.3.1-playtest.1",
            "--client-bin", str(client_bin),
            "--server-bin", str(missing_server),
            "--repo-root", str(repo),
            "--out-dir", str(out),
        )
        self.assertEqual(proc.returncode, 1)
        self.assertIn("--server-bin", proc.stderr)

        # Directory passed instead of regular file
        dir_bin = client_bin.parent / "not_a_file"
        dir_bin.mkdir()
        with self.assertRaisesRegex(packager.PackagingError, "regular"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=dir_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

        # Empty binary rejected
        empty_bin = client_bin.parent / "empty.exe"
        empty_bin.write_bytes(b"")
        with self.assertRaisesRegex(packager.PackagingError, "empty"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=empty_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

        # Identical client and server path rejected
        with self.assertRaisesRegex(packager.PackagingError, "same file"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=client_bin,
                repo_root=repo,
                out_dir=out,
            )

    def test_provenance_missing_asset_hash_mismatch_and_untracked_file(self):
        # Missing tracked asset
        repo, client_bin, server_bin, out = self.make_fixture()
        (repo / "assets/textures/stone.png").unlink()
        with self.assertRaisesRegex(packager.PackagingError, "missing tracked asset"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

        # SHA-256 mismatch
        repo, client_bin, server_bin, out = self.make_fixture()
        (repo / "assets/textures/stone.png").write_bytes(b"tampered")
        with self.assertRaisesRegex(packager.PackagingError, "SHA-256 mismatch"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

        # Untracked file under assets/
        repo, client_bin, server_bin, out = self.make_fixture()
        (repo / "assets/textures/stray.png").write_bytes(b"untracked")
        with self.assertRaisesRegex(packager.PackagingError, "untracked file"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

    def test_crlf_normalization_for_ftl_and_md_in_provenance(self):
        repo, client_bin, server_bin, out = self.make_fixture()
        # Simulate Windows core.autocrlf checkout on .ftl while PROVENANCE.json stores LF SHA-256.
        (repo / "assets/locales/en-US.ftl").write_bytes(b"greeting = Hello\r\n")
        res = packager.package_playtest(
            tag="v0.3.1-playtest.1",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out,
        )
        # Inner SHA256SUMS.txt hashes exact staged raw bytes so end-user checksum tools pass.
        inner_rows = dict(
            (rel, digest)
            for digest, rel in packager.parse_sha256sums(res.inner_sums_path.read_bytes(), "inner")
        )
        self.assertEqual(
            inner_rows["assets/locales/en-US.ftl"],
            sha256_bytes(b"greeting = Hello\r\n"),
        )

    def test_verify_release_zip_detects_tampered_member_and_outer_sums(self):
        repo, client_bin, server_bin, out = self.make_fixture()
        res = packager.package_playtest(
            tag="v0.3.1-playtest.1",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out,
        )
        # Clean verification passes.
        packager.verify_release_zip(res.zip_path, outer_sums_path=res.outer_sums_path)

        # Tamper a member inside the zip while leaving inner SHA256SUMS.txt unchanged.
        tampered_zip = out / "tampered.zip"
        with zipfile.ZipFile(res.zip_path, "r") as zin, zipfile.ZipFile(
            tampered_zip, "w", compression=zipfile.ZIP_DEFLATED
        ) as zout:
            for info in zin.infolist():
                data = zin.read(info.filename)
                if info.filename == "README.md":
                    data = b"# Tampered\n"
                zout.writestr(info, data)
        with self.assertRaisesRegex(packager.PackagingError, "SHA-256 mismatch"):
            packager.verify_release_zip(tampered_zip)

        # Tamper outer SHA256SUMS.txt.
        bad_outer = out / "BAD_SHA256SUMS.txt"
        bad_outer.write_bytes(f"{'0' * 64}  {res.zip_path.name}\n".encode("utf-8"))
        with self.assertRaisesRegex(packager.PackagingError, "SHA-256 mismatch"):
            packager.verify_release_zip(res.zip_path, outer_sums_path=bad_outer)

    def test_invalid_tag_and_out_dir_usage_errors(self):
        repo, client_bin, server_bin, out = self.make_fixture()

        for bad_tag in ("v0.1.0", "0.1.0-playtest.1", "../v0.1.0-playtest.1", "v01.0.0-playtest.1"):
            with self.subTest(tag=bad_tag):
                proc = self.run_cli(
                    "--tag", bad_tag,
                    "--client-bin", str(client_bin),
                    "--server-bin", str(server_bin),
                    "--repo-root", str(repo),
                    "--out-dir", str(out),
                )
                self.assertEqual(proc.returncode, 2)

        # --out-dir equal to --repo-root must fail with usage error.
        proc = self.run_cli(
            "--tag", "v0.1.0-playtest.1",
            "--client-bin", str(client_bin),
            "--server-bin", str(server_bin),
            "--repo-root", str(repo),
            "--out-dir", str(repo),
        )
        self.assertEqual(proc.returncode, 2)

    def test_provenance_rejects_unapproved_license_duplicate_keys_and_missing_docs(self):
        # Unapproved asset license
        repo, client_bin, server_bin, out = self.make_fixture()
        prov_path = repo / "assets" / "PROVENANCE.json"
        prov = json.loads(prov_path.read_text(encoding="utf-8"))
        prov["assets/textures/stone.png"]["license"] = "GPL-3.0"
        prov_path.write_text(json.dumps(prov), encoding="utf-8")
        with self.assertRaisesRegex(packager.PackagingError, "unapproved asset license"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

        # Duplicate JSON keys in PROVENANCE.json
        repo, client_bin, server_bin, out = self.make_fixture()
        (repo / "assets" / "PROVENANCE.json").write_text('{"a": {}, "a": {}}', encoding="utf-8")
        with self.assertRaisesRegex(packager.PackagingError, "duplicate JSON key"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

        # Missing required LICENSE
        repo, client_bin, server_bin, out = self.make_fixture()
        (repo / "LICENSE").unlink()
        with self.assertRaisesRegex(packager.PackagingError, "LICENSE"):
            packager.package_playtest(
                tag="v0.3.1-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out,
            )

    def test_parse_sha256sums_strict_formatting_rules(self):
        good_hash = "a" * 64
        with self.assertRaisesRegex(packager.PackagingError, "BOM"):
            packager.parse_sha256sums(b"\xef\xbb\xbf" + f"{good_hash}  a.txt\n".encode("utf-8"), "test")
        with self.assertRaisesRegex(packager.PackagingError, "CRLF"):
            packager.parse_sha256sums(f"{good_hash}  a.txt\r\n".encode("utf-8"), "test")
        with self.assertRaisesRegex(packager.PackagingError, "sorted"):
            packager.parse_sha256sums(
                f"{good_hash}  z.txt\n{good_hash}  a.txt\n".encode("utf-8"), "test"
            )
        with self.assertRaisesRegex(packager.PackagingError, "forward-slash"):
            packager.parse_sha256sums(f"{good_hash}  assets\\a.txt\n".encode("utf-8"), "test")

    def test_rerun_into_existing_out_dir_replaces_stale_files(self):
        repo, client_bin, server_bin, out = self.make_fixture()
        tag = "v0.3.1-playtest.3"
        res1 = packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out,
        )
        # Drop a stray file inside the existing stage directory; re-running must wipe and rebuild cleanly.
        stray = res1.stage_dir / "stale.tmp"
        stray.write_bytes(b"stale")

        res2 = packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out,
        )
        self.assertFalse(stray.exists())
        self.assertEqual(res1.zip_sha256, res2.zip_sha256)

    def test_real_repository_assets_package_and_verify_cleanly(self):
        with tempfile.TemporaryDirectory(prefix="elnath-real-pkg-") as temp_dir:
            base = Path(temp_dir)
            client_bin = base / "elnath_client.exe"
            server_bin = base / "elnath_server.exe"
            out_dir = base / "out"
            client_bin.write_bytes(b"MZ-DUMMY-CLIENT")
            server_bin.write_bytes(b"MZ-DUMMY-SERVER")

            res = packager.package_playtest(
                tag="v0.9.0-playtest.1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=REPO_ROOT,
                out_dir=out_dir,
            )
            self.assertGreaterEqual(res.asset_count, 26)
            self.assertTrue(res.zip_path.is_file())
            self.assertTrue(res.outer_sums_path.is_file())
            self.assertTrue(res.manifest_path.is_file())
            verified = packager.verify_release_zip(res.zip_path, outer_sums_path=res.outer_sums_path)
            self.assertIn("assets/avatars/traveler.vrm", verified)
            self.assertIn("assets/PROVENANCE.json", verified)
            self.assertIn("elnath_client.exe", verified)
            self.assertIn("elnath_server.exe", verified)


if __name__ == "__main__":
    unittest.main()
