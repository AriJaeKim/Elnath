"""Offline unit tests for tools/patch_vrm_metadata.py on synthetic GLB/VRM fixtures."""
from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import patch_vrm_metadata as pvm
import validate_props as vp
sys.path.pop(0)

SYNTHETIC_POSITIONS = (0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0)
SYNTHETIC_NORMALS = (0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0)
SYNTHETIC_JOINTS = (1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0)
SYNTHETIC_WEIGHTS = (1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0)
SYNTHETIC_SOFT_MASK = (0.25, 0.5, 0.75)
# Minimal 1x1 PNG bytes embedded inside the BIN chunk to verify texture byte preservation.
TINY_PNG = (
    b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01"
    b"\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0dIDATx\x9cc`\x00"
    b"\x00\x00\x02\x00\x01\xe2!\xbc3\x00\x00\x00\x00IEND\xaeB`\x82"
)


def make_synthetic_vrm(meta: dict | None = None, *, extra_chunk: tuple[int, bytes] | None = None) -> tuple[dict, bytes, bytes]:
    """Build a synthetic VRM 1.0 fixture with geometry, normals, skin, _SOFT_* masks and PNG texture."""
    pos_bytes = struct.pack("<9f", *SYNTHETIC_POSITIONS)
    norm_bytes = struct.pack("<9f", *SYNTHETIC_NORMALS)
    joint_bytes = struct.pack("<12B", *SYNTHETIC_JOINTS)
    weight_bytes = struct.pack("<12f", *SYNTHETIC_WEIGHTS)
    soft_bytes = struct.pack("<3f", *SYNTHETIC_SOFT_MASK)
    png_bytes = TINY_PNG

    chunks_data = [pos_bytes, norm_bytes, joint_bytes, weight_bytes, soft_bytes, png_bytes]
    buffer_views = []
    blob = bytearray()
    for part in chunks_data:
        while len(blob) % 4 != 0:
            blob.append(0)
        buffer_views.append({"buffer": 0, "byteOffset": len(blob), "byteLength": len(part)})
        blob.extend(part)
    while len(blob) % 4 != 0:
        blob.append(0)
    bin_bytes = bytes(blob)

    bone_names = vp.REQUIRED_BONES
    nodes = [{"mesh": 0, "skin": 0, "rotation": [0, 0, 0, 1]}] + [
        {"name": bone} for bone in bone_names
    ]
    attributes = {
        "POSITION": 0,
        "NORMAL": 1,
        "JOINTS_0": 2,
        "WEIGHTS_0": 3,
        **{mask_name: 4 for mask_name in vp.SOFT_MASKS},
    }
    default_meta = {
        "name": "Synthetic Avatar",
        "version": "1.0",
        "authors": ["Ariel"],
        "licenseUrl": vp.VRM_LICENSE_URL,
    }
    doc = {
        "asset": {"version": "2.0", "generator": "synthetic-test"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": nodes,
        "skins": [{"joints": list(range(1, len(bone_names) + 1))}],
        "meshes": [{"name": "Body", "primitives": [{"attributes": attributes, "material": 0}]}],
        "materials": [{
            "name": "Skin",
            "pbrMetallicRoughness": {
                "baseColorFactor": [1, 1, 1, 1],
                "baseColorTexture": {"index": 0},
            },
        }],
        "textures": [{"source": 0}],
        "images": [{"bufferView": 5, "mimeType": "image/png"}],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
             "min": [0, 0, 0], "max": [1, 1, 0]},
            {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5121, "count": 3, "type": "VEC4"},
            {"bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC4"},
            {"bufferView": 4, "componentType": 5126, "count": 3, "type": "SCALAR"},
        ],
        "bufferViews": buffer_views,
        "buffers": [{"byteLength": len(bin_bytes)}],
        "extensionsUsed": ["VRMC_vrm"],
        "extensions": {
            "VRMC_vrm": {
                "specVersion": "1.0",
                "meta": copy.deepcopy(default_meta if meta is None else meta),
                "humanoid": {"humanBones": {b: {"node": i + 1} for i, b in enumerate(bone_names)}},
            }
        },
    }
    trailing = [(vp.BIN_CHUNK, bin_bytes)]
    if extra_chunk is not None:
        trailing.append(extra_chunk)
    glb_bytes = pvm.pack_glb_chunks(doc, trailing)
    return doc, bin_bytes, glb_bytes


class PatchVrmMetadataTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def run_cli(self, *args: str) -> tuple[int, str, str]:
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = pvm.main(list(args))
        return code, out.getvalue(), err.getvalue()

    def test_round_trip_bin_preservation_and_alignment(self):
        """BIN chunk, _SOFT_* masks, textures and extra chunks survive byte-for-byte with 4-byte padding."""
        custom_chunk = (0x54534554, b"TESTDATA")  # 8 bytes, 4-byte aligned
        for pad_variant in range(4):
            # Vary meta.name length by 0..3 bytes to force every JSON length mod 4 residue.
            meta = {
                "name": "Avatar" + ("x" * pad_variant),
                "version": "2.1",
                "authors": ["Ariel"],
                "licenseUrl": vp.VRM_LICENSE_URL,
                "contactInformation": "https://example.invalid/contact",
            }
            orig_doc, orig_bin, orig_glb = make_synthetic_vrm(meta, extra_chunk=custom_chunk)
            src = self.root / f"in_{pad_variant}.vrm"
            dst = self.root / f"out_{pad_variant}.vrm"
            src.write_bytes(orig_glb)
            src_hash_before = hashlib.sha256(src.read_bytes()).hexdigest()

            code, stdout, stderr = self.run_cli("--apply-mit", str(src), "--out", str(dst))
            self.assertEqual(code, 0, (stdout, stderr))
            self.assertEqual(hashlib.sha256(src.read_bytes()).hexdigest(), src_hash_before)

            out_bytes = dst.read_bytes()
            magic, version, total_len = struct.unpack_from("<4sII", out_bytes, 0)
            self.assertEqual((magic, version, total_len), (b"glTF", 2, len(out_bytes)))
            self.assertEqual(len(out_bytes) % 4, 0)

            # Inspect raw JSON chunk header and 0x20 padding bytes directly.
            json_len, json_type = struct.unpack_from("<II", out_bytes, 12)
            self.assertEqual(json_type, vp.JSON_CHUNK)
            self.assertEqual(json_len % 4, 0)
            raw_json_chunk = out_bytes[20:20 + json_len]
            stripped = raw_json_chunk.rstrip(b" ")
            pad_bytes = raw_json_chunk[len(stripped):]
            self.assertTrue(len(pad_bytes) < 4 and set(pad_bytes) <= {0x20})

            parsed_doc, trailing = pvm.parse_glb_chunks(out_bytes)
            self.assertEqual(len(trailing), 2)
            self.assertEqual(trailing[0][0], vp.BIN_CHUNK)
            self.assertEqual(trailing[0][1], orig_bin)
            self.assertEqual(trailing[1], custom_chunk)

            # Verify geometry, normals, skins, materials, textures, and _SOFT_* masks are identical.
            for section in ("meshes", "skins", "accessors", "bufferViews", "buffers", "materials", "textures", "images", "nodes"):
                self.assertEqual(parsed_doc[section], orig_doc[section])
            # Extra meta fields are preserved.
            out_meta = parsed_doc["extensions"]["VRMC_vrm"]["meta"]
            self.assertEqual(out_meta["version"], "2.1")
            self.assertEqual(out_meta["contactInformation"], "https://example.invalid/contact")
            self.assertEqual(out_meta["authors"], ["Ariel"])
            self.assertEqual(out_meta["name"], meta["name"])

            # validate_props must pass with zero errors and zero warnings!
            vp_report = vp.check_file(dst, require_soft_masks=True)
            self.assertEqual((vp_report["errors"], vp_report["warnings"]), ([], []))

    def test_apply_mit_is_idempotent(self):
        """Applying --apply-mit twice produces byte-for-byte identical output."""
        _, _, orig_glb = make_synthetic_vrm()
        src = self.root / "raw.vrm"
        once = self.root / "once.vrm"
        twice = self.root / "twice.vrm"
        src.write_bytes(orig_glb)

        code1, _, err1 = self.run_cli("--apply-mit", str(src), "--out", str(once))
        self.assertEqual(code1, 0, err1)
        code2, _, err2 = self.run_cli("--apply-mit", str(once), "--out", str(twice))
        self.assertEqual(code2, 0, err2)

        self.assertEqual(once.read_bytes(), twice.read_bytes())

    def test_check_pass_and_fail_detection(self):
        """--check fails when any explicit required field is missing or invalid, and passes when complete."""
        _, _, bare_glb = make_synthetic_vrm()
        bare_path = self.root / "bare.vrm"
        bare_path.write_bytes(bare_glb)

        # Bare fixture (like unpatched yura.vrm) fails --check.
        code, stdout, _ = self.run_cli("--check", str(bare_path), "--json")
        self.assertEqual(code, 1)
        report = json.loads(stdout)
        self.assertFalse(report["valid"])
        for field in (
            "commercialUsage",
            "modification",
            "creditNotation",
            "allowExcessivelyViolentUsage",
            "allowExcessivelySexualUsage",
            "allowPoliticalOrReligiousUsage",
            "allowAntisocialOrHateUsage",
            "avatarPermission",
            "allowRedistribution",
        ):
            self.assertTrue(any(field in e for e in report["errors"]), (field, report["errors"]))

        # Patched fixture passes both --check and --check --require-mit.
        patched_path = self.root / "patched.vrm"
        self.assertEqual(self.run_cli("--apply-mit", str(bare_path), "--out", str(patched_path))[0], 0)
        code_ok, out_ok, _ = self.run_cli("--check", str(patched_path))
        self.assertEqual(code_ok, 0, out_ok)
        self.assertIn("PASS", out_ok)
        code_mit, out_mit, _ = self.run_cli("--check", str(patched_path), "--require-mit")
        self.assertEqual(code_mit, 0, out_mit)

        # Removing any single required field must fail --check.
        base_meta = {
            "name": "Complete",
            "authors": ["Elnath"],
            **pvm.MIT_SFW_META,
        }
        for key in pvm.REQUIRED_EXPLICIT_FIELDS:
            broken_meta = dict(base_meta)
            del broken_meta[key]
            _, _, data = make_synthetic_vrm(broken_meta)
            bad_file = self.root / f"missing_{key}.vrm"
            bad_file.write_bytes(data)
            res = pvm.check_vrm_file(bad_file)
            self.assertFalse(res["valid"], f"Expected failure when {key} is missing")
            self.assertTrue(any(key in e for e in res["errors"]), (key, res["errors"]))

    def test_check_rejects_invalid_types_and_non_mit_under_require_mit(self):
        base_meta = {"name": "Typed", "authors": ["Elnath"], **pvm.MIT_SFW_META}
        bad_mutations = [
            ("licenseUrl", "https://example.com/custom"),
            ("authors", []),
            ("authors", ["   "]),
            ("name", "  "),
            ("commercialUsage", "freeForAll"),
            ("modification", "anything"),
            ("creditNotation", "optional"),
            ("allowRedistribution", 1),  # int must not pass for bool
            ("allowExcessivelySexualUsage", "false"),
        ]
        for key, bad_val in bad_mutations:
            mutated = dict(base_meta)
            mutated[key] = bad_val
            _, _, data = make_synthetic_vrm(mutated)
            path = self.root / f"bad_{key}_{type(bad_val).__name__}.vrm"
            path.write_bytes(data)
            with self.subTest(key=key, bad_val=bad_val):
                report = pvm.check_vrm_file(path)
                self.assertFalse(report["valid"])

        # Valid VRM 1.0 metadata that violates public MIT/SFW policy passes plain --check
        # but fails --check --require-mit.
        non_sfw = dict(base_meta)
        non_sfw["allowExcessivelySexualUsage"] = True
        non_sfw["modification"] = "prohibited"
        _, _, data = make_synthetic_vrm(non_sfw)
        non_sfw_path = self.root / "non_sfw.vrm"
        non_sfw_path.write_bytes(data)
        self.assertTrue(pvm.check_vrm_file(non_sfw_path, require_mit=False)["valid"])
        mit_report = pvm.check_vrm_file(non_sfw_path, require_mit=True)
        self.assertFalse(mit_report["valid"])
        self.assertTrue(any("allowExcessivelySexualUsage" in e for e in mit_report["errors"]))
        self.assertTrue(any("modification" in e for e in mit_report["errors"]))

    def test_author_and_name_overrides_and_defaults(self):
        """Missing name/authors get clean defaults; --name and --author override explicitly."""
        _, _, empty_meta_glb = make_synthetic_vrm({"licenseUrl": vp.VRM_LICENSE_URL})
        src = self.root / "nameless.vrm"
        out_default = self.root / "defaulted.vrm"
        out_custom = self.root / "custom.vrm"
        src.write_bytes(empty_meta_glb)

        self.assertEqual(self.run_cli("--apply-mit", str(src), "--out", str(out_default))[0], 0)
        rep_def = pvm.check_vrm_file(out_default, require_mit=True)
        self.assertTrue(rep_def["valid"])
        self.assertEqual(rep_def["meta"]["name"], "nameless")
        self.assertEqual(rep_def["meta"]["authors"], list(pvm.DEFAULT_AUTHORS))

        code, _, err = self.run_cli(
            "--apply-mit", str(src), "--out", str(out_custom),
            "--name", "Yura Public", "--author", "Ariel", "--author", "Elnath contributors",
        )
        self.assertEqual(code, 0, err)
        rep_custom = pvm.check_vrm_file(out_custom, require_mit=True)
        self.assertTrue(rep_custom["valid"])
        self.assertEqual(rep_custom["meta"]["name"], "Yura Public")
        self.assertEqual(rep_custom["meta"]["authors"], ["Ariel", "Elnath contributors"])

    def test_safety_guards_and_broken_containers(self):
        """Refuses in-place overwrite, existing output without --overwrite, and malformed GLBs."""
        _, _, valid_glb = make_synthetic_vrm()
        src = self.root / "src.vrm"
        dst = self.root / "dst.vrm"
        src.write_bytes(valid_glb)

        # Refuses in-place overwrite.
        code, _, stderr = self.run_cli("--apply-mit", str(src), "--out", str(src))
        self.assertEqual(code, 2)
        self.assertIn("in-place", stderr)

        # First write succeeds; second without --overwrite fails; with --overwrite succeeds.
        self.assertEqual(self.run_cli("--apply-mit", str(src), "--out", str(dst))[0], 0)
        code_dup, _, stderr_dup = self.run_cli("--apply-mit", str(src), "--out", str(dst))
        self.assertEqual(code_dup, 2)
        self.assertIn("already exists", stderr_dup)
        self.assertEqual(self.run_cli("--apply-mit", str(src), "--out", str(dst), "--overwrite")[0], 0)

        # Broken GLB containers are rejected cleanly.
        for label, bad_bytes in (
            ("truncated", b"glTF\x02\x00"),
            ("bad_magic", b"NOPE" + valid_glb[4:]),
            ("bad_version", b"glTF" + struct.pack("<I", 1) + valid_glb[8:]),
            ("bad_length", valid_glb + b"\x00\x00\x00\x00"),
            ("misaligned_chunk", valid_glb[:12] + struct.pack("<I", 13) + valid_glb[16:]),
        ):
            bad_path = self.root / f"{label}.vrm"
            bad_path.write_bytes(bad_bytes)
            with self.subTest(label=label):
                self.assertEqual(self.run_cli("--check", str(bad_path))[0], 1)
                self.assertEqual(
                    self.run_cli("--apply-mit", str(bad_path), "--out", str(self.root / f"out_{label}.vrm"))[0],
                    2,
                )

    def test_atomic_overwrite_preserves_hard_linked_source_and_cleans_up_on_error(self):
        """--overwrite writes atomically via temp file + os.replace without corrupting hard-linked input."""
        _, _, orig_glb = make_synthetic_vrm()
        src = self.root / "source.vrm"
        dst = self.root / "hardlinked_dest.vrm"
        src.write_bytes(orig_glb)
        orig_sha = hashlib.sha256(orig_glb).hexdigest()

        os.link(src, dst)
        self.assertTrue(os.path.samefile(src, dst))

        code, _, stderr = self.run_cli("--apply-mit", str(src), "--out", str(dst), "--overwrite")
        self.assertEqual(code, 0, stderr)
        # Source must stay byte-for-byte untouched (not truncated via the hard link).
        self.assertEqual(hashlib.sha256(src.read_bytes()).hexdigest(), orig_sha)
        self.assertFalse(os.path.samefile(src, dst))
        self.assertTrue(pvm.check_vrm_file(dst, require_mit=True)["valid"])
        self.assertEqual([p.name for p in self.root.glob("*.tmp")], [])

        # Simulated failure during os.replace leaves existing dst intact and removes temp file.
        dst_before = dst.read_bytes()
        with patch("os.replace", side_effect=OSError("simulated replace failure")):
            fail_code, _, fail_err = self.run_cli(
                "--apply-mit", str(src), "--out", str(dst), "--name", "Other Name", "--overwrite"
            )
        self.assertEqual(fail_code, 2)
        self.assertIn("simulated replace failure", fail_err)
        self.assertEqual(dst.read_bytes(), dst_before)
        self.assertEqual([p.name for p in self.root.glob("*.tmp")], [])

    def test_invalid_optional_meta_fields_rejected_by_check_and_apply_mit(self):
        """Invalid optional VRM 1.0 meta field types (e.g. numeric version) fail both --check and --apply-mit."""
        base_meta = {"name": "Typed", "authors": ["Elnath"], **pvm.MIT_SFW_META}
        invalid_optional_cases = [
            ("version", 1.5),
            ("version", 2),
            ("copyrightInformation", 123),
            ("contactInformation", ["not-a-string"]),
            ("thirdPartyLicenses", True),
            ("otherLicenseUrl", 99),
            ("references", "https://example.invalid"),
            ("references", ["https://ok.invalid", 42]),
            ("thumbnailImage", True),
            ("thumbnailImage", -1),
            ("thumbnailImage", 5),  # fixture has only 1 image (index 0)
            ("extensions", ["not-an-object"]),
        ]
        for key, bad_val in invalid_optional_cases:
            mutated = dict(base_meta)
            mutated[key] = bad_val
            _, _, data = make_synthetic_vrm(mutated)
            src = self.root / f"opt_bad_{key}_{type(bad_val).__name__}_{abs(hash(str(bad_val))) % 1000}.vrm"
            out = self.root / f"opt_out_{src.name}"
            src.write_bytes(data)
            with self.subTest(key=key, bad_val=bad_val):
                rep = pvm.check_vrm_file(src, require_mit=True)
                self.assertFalse(rep["valid"])
                self.assertTrue(any(key in err for err in rep["errors"]), rep["errors"])
                # --apply-mit must also reject invalid preserved optional fields (except otherLicenseUrl,
                # which --apply-mit explicitly replaces with the canonical MIT SPDX URL).
                if key != "otherLicenseUrl":
                    code, _, stderr = self.run_cli("--apply-mit", str(src), "--out", str(out))
                    self.assertEqual(code, 2, (key, bad_val, stderr))
                    self.assertFalse(out.exists())

        # Valid optional fields pass both --check --require-mit and --apply-mit.
        valid_opt = {
            **base_meta,
            "version": "1.2",
            "copyrightInformation": "(c) Elnath contributors (MIT)",
            "contactInformation": "https://example.invalid/contact",
            "thirdPartyLicenses": "None",
            "references": ["https://example.invalid/ref"],
            "thumbnailImage": 0,
        }
        _, _, valid_data = make_synthetic_vrm(valid_opt)
        ok_src = self.root / "opt_valid.vrm"
        ok_out = self.root / "opt_valid_out.vrm"
        ok_src.write_bytes(valid_data)
        self.assertTrue(pvm.check_vrm_file(ok_src, require_mit=True)["valid"])
        self.assertEqual(self.run_cli("--apply-mit", str(ok_src), "--out", str(ok_out))[0], 0)
        self.assertTrue(pvm.check_vrm_file(ok_out, require_mit=True)["valid"])

    def test_thumbnail_image_rejected_when_images_missing_or_not_list(self):
        """thumbnailImage: 0 must fail --check, --require-mit, and --apply-mit if glTF images is missing or non-list."""
        base_meta = {"name": "ThumbCheck", "authors": ["Elnath"], **pvm.MIT_SFW_META, "thumbnailImage": 0}
        for label, images_override in (("missing", None), ("non_list", {"bad": True}), ("empty_list", [])):
            doc, bin_bytes, _ = make_synthetic_vrm(base_meta)
            if images_override is None:
                doc.pop("images", None)
            else:
                doc["images"] = images_override
            src = self.root / f"thumb_{label}.vrm"
            out = self.root / f"thumb_{label}_out.vrm"
            src.write_bytes(pvm.pack_glb_chunks(doc, [(vp.BIN_CHUNK, bin_bytes)]))
            with self.subTest(label=label):
                rep = pvm.check_vrm_file(src, require_mit=False)
                self.assertFalse(rep["valid"])
                self.assertTrue(any("thumbnailImage" in e for e in rep["errors"]), rep["errors"])
                rep_mit = pvm.check_vrm_file(src, require_mit=True)
                self.assertFalse(rep_mit["valid"])
                code, _, _ = self.run_cli("--apply-mit", str(src), "--out", str(out))
                self.assertEqual(code, 2)
                self.assertFalse(out.exists())

    def test_copyright_policy_override_and_unexpected_meta_keys(self):
        base_meta = {"name": "CopyCheck", "authors": ["Elnath"], **pvm.MIT_SFW_META}
        for bad_copy in (
            "All rights reserved - Proprietary",
            "(c) Elnath contributors",
            "MIT License - All rights reserved",
            "MIT Proprietary",
            "Not MIT licensed",
            "GPL-3.0-only, not MIT",
            "CC BY-NC 4.0; MIT for code",
            "MIT, non-commercial use only",
            "MIT, no-derivatives",
            "MIT / LGPL-2.1",
            "AGPL-3.0 / MIT",
            "CC BY-ND 4.0 + MIT",
        ):
            with self.subTest(bad_copy=bad_copy):
                _, _, data = make_synthetic_vrm({**base_meta, "copyrightInformation": bad_copy})
                src = self.root / f"copy_{abs(hash(bad_copy)) % 10000}.vrm"
                out = self.root / f"copy_out_{abs(hash(bad_copy)) % 10000}.vrm"
                src.write_bytes(data)
                # Plain VRM 1.0 --check passes, but --require-mit rejects it.
                self.assertTrue(pvm.check_vrm_file(src, require_mit=False)["valid"])
                rep = pvm.check_vrm_file(src, require_mit=True)
                self.assertFalse(rep["valid"])
                self.assertTrue(any("copyrightInformation" in e for e in rep["errors"]))
                # --apply-mit without --copyright refuses to carry contradictory copyright.
                code, _, stderr = self.run_cli("--apply-mit", str(src), "--out", str(out))
                self.assertEqual(code, 2)
                self.assertIn("--copyright", stderr)
                self.assertFalse(out.exists())
                # --apply-mit WITH MIT-compatible --copyright succeeds and replaces it.
                ok_code, _, ok_err = self.run_cli(
                    "--apply-mit", str(src), "--out", str(out),
                    "--copyright", "Copyright (c) Elnath contributors. MIT License.",
                )
                self.assertEqual(ok_code, 0, ok_err)
                ok_rep = pvm.check_vrm_file(out, require_mit=True)
                self.assertTrue(ok_rep["valid"])
                self.assertEqual(
                    ok_rep["meta"]["copyrightInformation"],
                    "Copyright (c) Elnath contributors. MIT License.",
                )

        # Invalid --copyright override is refused, and --copyright with --check is refused.
        _, _, clean_data = make_synthetic_vrm(base_meta)
        clean_src = self.root / "clean.vrm"
        clean_out = self.root / "clean_out.vrm"
        clean_src.write_bytes(clean_data)
        self.assertEqual(
            self.run_cli("--apply-mit", str(clean_src), "--out", str(clean_out), "--copyright", "All rights reserved")[0],
            2,
        )
        with self.assertRaises(SystemExit) as stop:
            self.run_cli("--check", str(clean_src), "--copyright", "MIT")
        self.assertEqual(stop.exception.code, 2)

        # Unexpected extra meta keys are rejected under --require-mit and --apply-mit.
        _, _, extra_data = make_synthetic_vrm({**base_meta, "internalNote": "do not ship"})
        extra_src = self.root / "extra.vrm"
        extra_out = self.root / "extra_out.vrm"
        extra_src.write_bytes(extra_data)
        extra_rep = pvm.check_vrm_file(extra_src, require_mit=True)
        self.assertFalse(extra_rep["valid"])
        self.assertTrue(any("internalNote" in e for e in extra_rep["errors"]))
        self.assertEqual(self.run_cli("--apply-mit", str(extra_src), "--out", str(extra_out))[0], 2)
        self.assertFalse(extra_out.exists())

    def test_is_mit_compatible_copyright_fail_closed_allowlist(self):
        """Allowlist accepts exact MIT declarations and trusted Elnath holders, and rejects untrusted/caveated/homoglyph notices."""
        valid_notices = (
            "MIT",
            "MIT License",
            "The MIT License",
            "The MIT License (MIT)",
            "MIT License (MIT)",
            "Licensed under MIT",
            "Licensed under the MIT License",
            "Released under MIT",
            "Released under the MIT License",
            "SPDX-License-Identifier: MIT",
            pvm.DEFAULT_COPYRIGHT,
            "Copyright (c) 2026 Elnath Contributors — MIT License",
            "Copyright (c) Elnath contributors. MIT License.",
            "(c) Elnath contributors (MIT)",
            "© 2026 Elnath Contributors (MIT License)",
            "Copyright (c) 2025-2026 Elnath Contributors; SPDX-License-Identifier: MIT",
            "MIT License — Copyright (c) 2026 Elnath Contributors",
            "Copyright (c) 2026 Ariel - The MIT License (MIT)",
            "Copyright 2026 AriJaeKim, MIT License (MIT)",
            "Copyright 2026 Elnath Project – MIT License",
            "Copyright 2026 Elnath Authors; MIT",
            "Copyright 2026 Yura (MIT)",
            "Copyright 2026 Elnath / Yura — MIT License",
        )
        for notice in valid_notices:
            with self.subTest(valid=notice):
                self.assertTrue(pvm.is_mit_compatible_copyright(notice))

        rejected_notices = (
            # R3 adversarial caveat, restriction, untrusted-holder, and homoglyph cases
            "MIT License — Copyright 2026 Alice. Resale banned.",
            "Copyright 2026 Alice. Permission required for reuse. MIT License.",
            "MIT; Copyright 2026 Foo resale banned",
            "Copyright 2026 Foo prohibits resale; MIT",
            "Copyright 2026 Foo academic use; MIT",
            "MIT; Copyright 2026 Foo for code",
            "MIT; Copyright 2026 Foo until 2027",
            "MIT; Copyright 2026 Foo EULA applies",
            "Copyright 2026 Foo revoked; MIT",
            "Copyright 2026 Foo Nobody may use under; MIT",
            "MIT; Copyright 2026 Foo \uff2e\uff2f\uff34 valid",  # full-width NOT
            "MIT; Copyright 2026 Foo n\u043et valid",  # Cyrillic small o
            # Untrusted holder even with clean MIT wording, and trusted holder with extra words or homoglyphs
            "Copyright 2026 Alice — MIT License",
            "MIT; Copyright 2026 Elnath resale banned",
            "MIT License — Copyright 2026 Elnath. Resale banned.",
            "Copyright 2026 Elnath Contributors. Permission required for reuse. MIT License.",
            "Copyright 2026 Elnath Contributors — \u041cIT License",  # Cyrillic M
            "Copyright 2026 \u0415lnath — MIT",  # Cyrillic E
            # Existing negation, caveat, dual-license, control-char, and blank rejections
            "MIT License does not apply",
            "MIT License is not applicable",
            "Not released under the terms of the MIT License",
            "no longer MIT",
            "never MIT",
            "isn't MIT",
            "not (MIT)",
            'not "MIT"',
            "MIT; commercial use is prohibited",
            "MIT, commercial use is prohibited",
            "MIT; no commercial use",
            "no commercial use, MIT",
            "MIT for scripts only",
            "CC_BY_NC MIT",
            "Copyright (c) 2026 Elnath Contributors — MIT License (scripts only)",
            "Copyright (c) 2026 Elnath Contributors, all rights reserved — MIT License",
            "Copyright (c) 2026 Non-commercial — MIT License",
            "Copyright (c) 2026 Elnath Contributors — Not MIT License",
            "MIT\nAll rights reserved",
            "MIT\tLicense",
            "MIT-0",
            "MIT OR GPL-3.0",
            "SPDX-License-Identifier: MIT AND Apache-2.0",
            "",
            "   ",
        )
        for notice in rejected_notices:
            with self.subTest(rejected=notice):
                self.assertFalse(pvm.is_mit_compatible_copyright(notice))

    def test_apply_mit_refuses_broken_symlink_without_overwrite(self):
        _, _, valid_glb = make_synthetic_vrm()
        src = self.root / "src_sym.vrm"
        out = self.root / "broken_link.vrm"
        src.write_bytes(valid_glb)
        # Always verify via mocked is_symlink (works even on Windows without SeCreateSymbolicLinkPrivilege).
        with patch.object(Path, "is_symlink", autospec=True, side_effect=lambda self_p: self_p == out):
            code, _, stderr = self.run_cli("--apply-mit", str(src), "--out", str(out))
        self.assertEqual(code, 2)
        self.assertIn("already exists", stderr)
        # Also test a real broken symlink if the host OS allows creating symlinks.
        try:
            os.symlink(self.root / "does_not_exist.vrm", out)
        except OSError:
            return
        code_real, _, stderr_real = self.run_cli("--apply-mit", str(src), "--out", str(out))
        self.assertEqual(code_real, 2)
        self.assertIn("already exists", stderr_real)
        self.assertTrue(out.is_symlink())

    def test_apply_mit_fails_closed_when_hard_link_fails(self):
        """Without --overwrite, a non-FileExistsError from os.link fails closed with no fallback write."""
        _, _, valid_glb = make_synthetic_vrm()
        src = self.root / "src_linkfail.vrm"
        dst = self.root / "dst_linkfail.vrm"
        src.write_bytes(valid_glb)

        with patch("os.link", side_effect=OSError("hardlink unsupported")):
            code, _, stderr = self.run_cli("--apply-mit", str(src), "--out", str(dst))
        self.assertEqual(code, 2)
        self.assertIn("Atomic hard-link publish failed", stderr)
        self.assertIn("hardlink unsupported", stderr)
        self.assertFalse(dst.exists())
        self.assertEqual([p.name for p in self.root.glob("*.tmp")], [])

        # FileExistsError from racing os.link reports already exists and leaves no temp files.
        with patch("os.link", side_effect=FileExistsError("exists")):
            code_exists, _, stderr_exists = self.run_cli("--apply-mit", str(src), "--out", str(dst))
        self.assertEqual(code_exists, 2)
        self.assertIn("already exists", stderr_exists)
        self.assertFalse(dst.exists())
        self.assertEqual([p.name for p in self.root.glob("*.tmp")], [])

    def test_bundled_yura_passes_require_mit(self):
        yura = Path(__file__).resolve().parents[1] / "assets" / "avatars" / "yura.vrm"
        rep = pvm.check_vrm_file(yura, require_mit=True)
        self.assertTrue(rep["valid"], rep["errors"])


if __name__ == "__main__":
    unittest.main()
