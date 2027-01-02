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


def _dir_link(link_path: Path, destination: Path) -> Path:
    if os.name == "nt":
        import _winapi

        _winapi.CreateJunction(str(destination), str(link_path))
    else:
        link_path.symlink_to(destination, target_is_directory=True)
    return link_path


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

    def test_crlf_ftl_md_svg_and_gltf_accepted_against_lf_provenance(self):
        self.assertEqual(
            packager.CRLF_NORMALIZED_SUFFIXES,
            frozenset(packager.TEXT_CRLF_SUFFIXES),
        )
        for required_suffix in (".md", ".ftl", ".svg", ".gltf"):
            self.assertIn(required_suffix, packager.CRLF_NORMALIZED_SUFFIXES)

        repo, client_bin, server_bin, out_dir = self.make_workspace()
        svg_rel = "assets/textures/badge.svg"
        gltf_rel = "assets/avatars/prop.gltf"
        svg_lf = b"<svg xmlns='http://www.w3.org/2000/svg'>\n</svg>\n"
        gltf_lf = b'{\n  "asset": {"version": "2.0"}\n}\n'
        (repo / svg_rel).write_bytes(svg_lf.replace(b"\n", b"\r\n"))
        (repo / gltf_rel).write_bytes(gltf_lf.replace(b"\n", b"\r\n"))

        prov_path = repo / "assets" / "PROVENANCE.json"
        records = json.loads(prov_path.read_text(encoding="utf-8"))
        for rel, lf_bytes in ((svg_rel, svg_lf), (gltf_rel, gltf_lf)):
            records[rel] = {
                "sha256": _sha256(lf_bytes),
                "license": "MIT",
                "origin": "Synthetic text asset",
                "author": "Test",
            }
        prov_path.write_text(json.dumps(records, indent=2, sort_keys=True) + "\n", encoding="utf-8")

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
            "assets/.env",
            "assets/sub/.env.local",
            "assets/secrets.env",
            "assets/tls.pem",
            "assets/signing.key",
            "assets/session.journal",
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
        for bad_out in (
            repo2,
            repo2 / "assets",
            repo2 / "docs",
            repo2 / "tools",
            repo2 / "crates",
            repo2 / "target",
            repo2 / "docs" / "nested",
        ):
            with self.subTest(bad_out=bad_out):
                sentinel_stage = bad_out / "elnath-v0.2.0-playtest.1-windows-x86_64"
                sentinel_stage.mkdir(parents=True, exist_ok=True)
                sentinel = sentinel_stage / "keep.txt"
                sentinel.write_text("must survive", encoding="utf-8")
                with self.assertRaisesRegex(packager.PackagingError, "--out-dir"):
                    packager.package_playtest(
                        tag="v0.2.0-playtest.1",
                        client_bin=client_bin2,
                        server_bin=server_bin2,
                        repo_root=repo2,
                        out_dir=bad_out,
                        force_clean=True,
                    )
                self.assertTrue(sentinel.is_file())

        repo3, client_bin3, server_bin3, out_dir3 = self.make_workspace()
        overlapping_stage = out_dir3 / "elnath-v0.2.0-playtest.1-windows-x86_64"
        overlapping_stage.mkdir(parents=True)
        nested_client = overlapping_stage / "elnath_client.exe"
        nested_client.write_bytes(b"nested-client")
        with self.assertRaisesRegex(packager.PackagingError, "overwrite client binary"):
            packager.package_playtest(
                tag="v0.2.0-playtest.1",
                client_bin=nested_client,
                server_bin=server_bin3,
                repo_root=repo3,
                out_dir=out_dir3,
            )

    def test_extended_length_unc_and_samefile_out_dir_spellings_rejected(self):
        repo, client_bin, server_bin, _ = self.make_workspace()
        bad_spellings = [
            Path("\\\\?\\" + str(repo / "out_inside")),
            Path("//?/" + repo.as_posix().lstrip("/") + "/out_inside"),
            Path(r"\\localhost\share\elnath_out"),
            Path("//localhost/share/elnath_out"),
            Path(r"\\.\C:\elnath_out"),
        ]
        if os.name == "nt":
            flipped_case = str(repo / "docs" / "nested_out").swapcase()
            bad_spellings.append(Path(flipped_case))

        for bad_out in bad_spellings:
            with self.subTest(bad_out=str(bad_out)):
                with self.assertRaisesRegex(packager.PackagingError, "--out-dir"):
                    packager.package_playtest(
                        tag="v0.2.0-playtest.1",
                        client_bin=client_bin,
                        server_bin=server_bin,
                        repo_root=repo,
                        out_dir=bad_out,
                        force_clean=True,
                    )

        # Also verify nearest-existing-ancestor containment directly via _is_within_existing_dir.
        self.assertTrue(packager._is_within_existing_dir(repo / "new_a" / "new_b", repo))
        self.assertFalse(packager._is_within_existing_dir(repo.parent / "sibling_out", repo))

    def test_input_binary_coinciding_with_output_artifact_rejected_before_force_clean(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        tag = "v0.2.0-playtest.overlap"
        packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )
        stem = f"elnath-{tag}-windows-x86_64"
        artifacts = (
            out_dir / f"{stem}.zip",
            out_dir / "SHA256SUMS.txt",
            out_dir / "release_manifest.json",
        )
        before_bytes = {artifact: artifact.read_bytes() for artifact in artifacts}

        for artifact in artifacts:
            with self.subTest(role="client", artifact=artifact.name):
                with self.assertRaisesRegex(packager.PackagingError, "coincide with output artifact"):
                    packager.package_playtest(
                        tag=tag,
                        client_bin=artifact,
                        server_bin=server_bin,
                        repo_root=repo,
                        out_dir=out_dir,
                        force_clean=True,
                    )
                self.assertTrue(artifact.is_file())
                self.assertEqual(artifact.read_bytes(), before_bytes[artifact])

            with self.subTest(role="server", artifact=artifact.name):
                with self.assertRaisesRegex(packager.PackagingError, "coincide with output artifact"):
                    packager.package_playtest(
                        tag=tag,
                        client_bin=client_bin,
                        server_bin=artifact,
                        repo_root=repo,
                        out_dir=out_dir,
                        force_clean=True,
                    )
                self.assertTrue(artifact.is_file())
                self.assertEqual(artifact.read_bytes(), before_bytes[artifact])

        # Also check hardlinked input binary coinciding with an output artifact.
        linked_zip = out_dir.parent / "hardlinked_client.exe"
        os.link(out_dir / f"{stem}.zip", linked_zip)
        with self.assertRaisesRegex(packager.PackagingError, "coincide with output artifact"):
            packager.package_playtest(
                tag=tag,
                client_bin=linked_zip,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
                force_clean=True,
            )
        self.assertEqual((out_dir / f"{stem}.zip").read_bytes(), before_bytes[out_dir / f"{stem}.zip"])

    def test_existing_stage_dir_requires_force_clean(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        tag = "v0.2.0-playtest.clean"
        packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )
        stage_dir = out_dir / f"elnath-{tag}-windows-x86_64"
        stale_marker = stage_dir / "stale.txt"
        stale_marker.write_text("keep unless force_clean", encoding="utf-8")

        with self.assertRaisesRegex(packager.PackagingError, "--force-clean"):
            packager.package_playtest(
                tag=tag,
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
            )
        self.assertTrue(stale_marker.is_file())

        manifest = packager.package_playtest(
            tag=tag,
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
            force_clean=True,
        )
        self.assertTrue(manifest["zip_verified"])
        self.assertFalse(stale_marker.exists())

    def test_junction_or_symlink_in_out_dir_stage_dir_or_assets_rejected(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        external = out_dir.parent / "external_precious"
        external.mkdir()
        precious = external / "important.txt"
        precious.write_text("do not delete", encoding="utf-8")

        # 1. --out-dir itself is a junction/symlink (including one pointing to a repo ancestor).
        linked_out = _dir_link(out_dir.parent / "linked_out", external)
        with self.assertRaisesRegex(packager.PackagingError, "symlink or reparse"):
            packager.package_playtest(
                tag="v0.2.0-playtest.link1",
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=linked_out,
                force_clean=True,
            )
        self.assertTrue(precious.is_file())

        linked_ancestor = _dir_link(out_dir.parent / "linked_ancestor", repo.parent)
        try:
            with self.assertRaisesRegex(packager.PackagingError, "symlink or reparse"):
                packager.package_playtest(
                    tag="v0.2.0-playtest.link1b",
                    client_bin=client_bin,
                    server_bin=server_bin,
                    repo_root=repo,
                    out_dir=linked_ancestor,
                    force_clean=True,
                )
        finally:
            linked_ancestor.rmdir() if os.name == "nt" else linked_ancestor.unlink()

        # 2. stage_dir itself is a junction/symlink (even with force_clean=True).
        out_dir.mkdir(parents=True, exist_ok=True)
        tag = "v0.2.0-playtest.link2"
        stage_link = _dir_link(out_dir / f"elnath-{tag}-windows-x86_64", external)
        with self.assertRaisesRegex(packager.PackagingError, "symlink or reparse"):
            packager.package_playtest(
                tag=tag,
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
                force_clean=True,
            )
        self.assertTrue(precious.is_file())
        stage_link.rmdir() if os.name == "nt" else stage_link.unlink()

        # 3. Real stage_dir containing a nested junction/symlink before force_clean rmtree.
        tag3 = "v0.2.0-playtest.link3"
        stage_real = out_dir / f"elnath-{tag3}-windows-x86_64"
        stage_real.mkdir()
        nested_link = _dir_link(stage_real / "nested_junction", external)
        with self.assertRaisesRegex(packager.PackagingError, "symlink or reparse"):
            packager.package_playtest(
                tag=tag3,
                client_bin=client_bin,
                server_bin=server_bin,
                repo_root=repo,
                out_dir=out_dir,
                force_clean=True,
            )
        self.assertTrue(precious.is_file())
        nested_link.rmdir() if os.name == "nt" else nested_link.unlink()

        # 4. Junction/symlink under assets/ rejected.
        assets_link = _dir_link(repo / "assets" / "linked_sub", external)
        try:
            with self.assertRaisesRegex(packager.PackagingError, "symlink or reparse"):
                packager.package_playtest(
                    tag="v0.2.0-playtest.link4",
                    client_bin=client_bin,
                    server_bin=server_bin,
                    repo_root=repo,
                    out_dir=out_dir.parent / "fresh_out",
                )
        finally:
            assets_link.rmdir() if os.name == "nt" else assets_link.unlink()

    def test_provenance_generator_must_exist_inside_repo(self):
        repo, client_bin, server_bin, out_dir = self.make_workspace()
        gen_file = repo / "tools" / "gen_avatar.py"
        gen_file.parent.mkdir(parents=True, exist_ok=True)
        gen_file.write_text("# generator\n", encoding="utf-8")

        prov_path = repo / "assets" / "PROVENANCE.json"
        base_records = json.loads(prov_path.read_text(encoding="utf-8"))
        base_records["assets/avatars/traveler.vrm"]["generator"] = "tools/gen_avatar.py"
        prov_path.write_text(json.dumps(base_records), encoding="utf-8")

        manifest = packager.package_playtest(
            tag="v0.2.0-playtest.genok",
            client_bin=client_bin,
            server_bin=server_bin,
            repo_root=repo,
            out_dir=out_dir,
        )
        self.assertTrue(manifest["zip_verified"])

        empty_gen = repo / "tools" / "empty_gen.py"
        empty_gen.write_bytes(b"")
        outside_gen = repo.parent / "outside_gen.py"
        outside_gen.write_text("# outside\n", encoding="utf-8")

        for idx, bad_gen in enumerate(
            ("tools/missing.py", "../outside_gen.py", "tools\\gen_avatar.py", "tools/empty_gen.py")
        ):
            with self.subTest(bad_gen=bad_gen):
                records = json.loads(json.dumps(base_records))
                records["assets/avatars/traveler.vrm"]["generator"] = bad_gen
                prov_path.write_text(json.dumps(records), encoding="utf-8")
                with self.assertRaisesRegex(packager.PackagingError, "invalid generator"):
                    packager.package_playtest(
                        tag=f"v0.2.0-playtest.genbad{idx}",
                        client_bin=client_bin,
                        server_bin=server_bin,
                        repo_root=repo,
                        out_dir=out_dir.parent / f"out_genbad_{idx}",
                    )

    def test_base_exception_cleans_partial_release_artifacts(self):
        from unittest import mock

        repo, client_bin, server_bin, out_dir = self.make_workspace()
        tag = "v0.2.0-playtest.interrupt"
        stem = f"elnath-{tag}-windows-x86_64"

        with mock.patch.object(
            packager, "verify_release_archive", side_effect=KeyboardInterrupt
        ):
            with self.assertRaises(KeyboardInterrupt):
                packager.package_playtest(
                    tag=tag,
                    client_bin=client_bin,
                    server_bin=server_bin,
                    repo_root=repo,
                    out_dir=out_dir,
                )

        self.assertFalse((out_dir / f"{stem}.zip").exists())
        self.assertFalse((out_dir / "SHA256SUMS.txt").exists())
        self.assertFalse((out_dir / "release_manifest.json").exists())
        self.assertFalse((out_dir / stem).exists())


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
