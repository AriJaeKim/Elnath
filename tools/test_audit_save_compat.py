"""Tests for tools/audit_save_compat.py (pure Python stdlib, isolated CLI + API)."""

from __future__ import annotations

import copy
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
sys.path.insert(0, str(TOOLS))

import audit_save_compat as auditor  # noqa: E402

VALID_DIGEST_A = "a" * 64
VALID_DIGEST_B = "0123456789abcdef" * 4
VALID_DIGEST_C = "fedcba9876543210" * 4


def make_valid_atlas_save() -> list[object]:
    """Construct a valid synthetic Atlas schema-1 save matching crates/elnath_sim/src/atlas.rs."""
    return [
        VALID_DIGEST_A,
        {
            "schema": 1,
            "seed": 42,
            "tick": 180,
            "actors": [
                {
                    "region": [0, 0],
                    "body": {
                        "position": [64000, 1200, 64000],
                        "vertical_qmm": 0,
                        "grounded": True,
                    },
                    "crafter": {
                        "inventory": {"items": []},
                        "skills": {"xp": [0, 0, 0, 0], "stride_mm": 0},
                        "task": None,
                        "progress": 0,
                    },
                }
            ],
            "regions": [
                [
                    [0, 0],
                    {
                        "region_hash": VALID_DIGEST_B,
                        "tick": 180,
                        "residents": [
                            {
                                "routine": {},
                                "skills": {"xp": [0, 0, 0, 0], "stride_mm": 0},
                                "body": {
                                    "position": [62000, 1200, 61000],
                                    "vertical_qmm": 0,
                                    "grounded": True,
                                },
                            }
                        ],
                        "events": {},
                    },
                ]
            ],
            "expedition": {
                "commands": [
                    {"actor": "A", "id": 1, "action": "Join"},
                    {"actor": "B", "id": 1, "action": "Join"},
                ],
                "digest": VALID_DIGEST_C,
            },
        },
    ]


def make_valid_checkpoint_save() -> list[object]:
    """Construct a valid synthetic Checkpoint schema-5 save matching simulation.rs."""
    return [
        VALID_DIGEST_A,
        {
            "schema": 5,
            "region_hash": VALID_DIGEST_B,
            "tick": 120,
            "clock": {
                "day": 0,
                "second_of_day": 2,
                "time": "Dawn",
                "weather": "Clear",
            },
            "actors": [
                {
                    "position": [64000, 1200, 64000],
                    "vertical_qmm": 0,
                    "grounded": True,
                }
            ],
            "crafters": [
                {
                    "inventory": {"items": []},
                    "skills": {"xp": [0, 0, 0, 0], "stride_mm": 0},
                    "task": None,
                    "progress": 0,
                }
            ],
            "residents": [
                {
                    "profile": {
                        "id": {"Resident": {"region": {"seed": 42, "x": 0, "z": 0}, "slot": 0}},
                        "name": "Mio",
                    },
                    "routine": {},
                    "home": [60000, 1200, 60000],
                    "workplace": [61000, 1200, 60000],
                    "skills": {"xp": [0, 0, 0, 0], "stride_mm": 0},
                    "body": {
                        "position": [60000, 1200, 60000],
                        "vertical_qmm": 0,
                        "grounded": True,
                    },
                }
            ],
            "events": {},
        },
    ]


def make_valid_session_journal() -> dict[str, object]:
    """Construct a valid synthetic SessionJournal schema-1 document matching session.rs."""
    return {
        "session": {
            "schema": 1,
            "mode": "Atlas",
            "seed": 42,
            "initial_region": [0, 0],
            "actors": 2,
            "final_tick": 60,
            "entries": [
                {"tick": 0, "inputs": [{"Move": [37, 0, 0]}, {"Move": [0, 0, 0]}]},
                {"tick": 30, "inputs": ["Gather", {"Dodge": [1, 0]}]},
            ],
        },
        "expected_digest": VALID_DIGEST_A,
    }


def make_minimal_repo_copy(dst: Path) -> None:
    """Copy only the files inspected by --check-repo into a temporary directory."""
    rel_files = (
        "README.md",
        "docs/SYSTEMS.md",
        "crates/elnath_core/src/region.rs",
        "crates/elnath_core/src/xr.rs",
        "crates/elnath_sim/src/atlas.rs",
        "crates/elnath_sim/src/simulation.rs",
        "crates/elnath_sim/src/session.rs",
        "crates/elnath_net/src/lib.rs",
        "crates/elnath_net/src/server.rs",
        "crates/elnath_net/src/login.rs",
        "crates/elnath_net/src/token.rs",
        "crates/elnath_net/src/bin/elnath_server.rs",
        "crates/elnath_net/src/persistence/seat_numbers.rs",
        "crates/elnath_client/Cargo.toml",
        "crates/elnath_client/src/online.rs",
    )
    for rel in rel_files:
        src = ROOT / rel
        target = dst / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, target)


class SaveCompatAuditorTests(unittest.TestCase):
    def cli(self, *args: str | Path) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-I", "-B", str(TOOLS / "audit_save_compat.py"), *(str(a) for a in args)],
            capture_output=True,
            text=True,
            check=False,
        )

    def write_and_audit(self, content: str | bytes, expect_pass: bool = True) -> dict[str, object]:
        with tempfile.TemporaryDirectory() as tmp:
            save_path = Path(tmp) / "save.json"
            if isinstance(content, bytes):
                save_path.write_bytes(content)
            else:
                save_path.write_text(content, encoding="utf-8")
            result = self.cli("--save-json", save_path)
        payload = json.loads(result.stdout)
        if expect_pass:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(payload["status"], "pass")
            self.assertEqual(payload["errors"], [])
        else:
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertEqual(payload["status"], "fail")
            self.assertTrue(payload["errors"])
        return payload

    def test_check_repo_passes_on_real_codebase(self) -> None:
        result = self.cli("--check-repo")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["errors"], [])
        repo = report["repo"]
        self.assertEqual(repo["protocol_id_hex"], "0x454C4E415448000F")
        self.assertEqual(repo["protocol_version"], 15)
        self.assertEqual(repo["schemas"]["atlas_schema"], 1)
        self.assertEqual(repo["schemas"]["checkpoint_schema"], 5)
        self.assertEqual(repo["schemas"]["session_schema"], 1)
        self.assertEqual(repo["schemas"]["region_schema"], 2)
        self.assertEqual(repo["schemas"]["xr_schema"], 1)
        self.assertEqual(
            sorted(repo["checked_components"]),
            ["README.md", "docs/SYSTEMS.md", "elnath_client", "elnath_net"],
        )

    def test_check_repo_rejects_readme_protocol_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            readme = fake_root / "README.md"
            readme.write_text(
                readme.read_text(encoding="utf-8").replace(
                    "Use matching protocol 15 client and server builds",
                    "Use matching protocol 11 client and server builds",
                ),
                encoding="utf-8",
            )
            result = self.cli("--check-repo", "--root", fake_root)
        self.assertEqual(result.returncode, 1)
        payload = json.loads(result.stdout)
        self.assertTrue(any("README.md: protocol version mismatch" in err for err in payload["errors"]))

    def test_check_repo_rejects_systems_doc_protocol_and_schema_drift(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            systems = fake_root / "docs" / "SYSTEMS.md"
            text = systems.read_text(encoding="utf-8")
            text = text.replace(
                "Use matching protocol 15 client and server builds.",
                "Use matching protocol 11 client and server builds.",
            )
            text = text.replace(
                "| Checkpoint schema | 5 | `CHECKPOINT_SCHEMA` |",
                "| Checkpoint schema | 4 | `CHECKPOINT_SCHEMA` |",
            )
            systems.write_text(text, encoding="utf-8")
            result = self.cli("--check-repo", "--root", fake_root)
        self.assertEqual(result.returncode, 1)
        payload = json.loads(result.stdout)
        self.assertTrue(any("docs/SYSTEMS.md: protocol version mismatch" in err for err in payload["errors"]))
        self.assertTrue(any("Checkpoint schema" in err for err in payload["errors"]))

    def test_check_repo_rejects_client_conflicting_protocol_literal(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            online = fake_root / "crates" / "elnath_client" / "src" / "online.rs"
            online.write_text(
                online.read_text(encoding="utf-8") + "\nconst STALE: u64 = 0x454C_4E41_5448_0008;\n",
                encoding="utf-8",
            )
            result = self.cli("--check-repo", "--root", fake_root)
        self.assertEqual(result.returncode, 1)
        payload = json.loads(result.stdout)
        self.assertTrue(any("conflicting protocol literal" in err for err in payload["errors"]))

    def test_valid_synthetic_saves_pass(self) -> None:
        for expected_kind, fixture in (
            ("atlas_save", make_valid_atlas_save()),
            ("checkpoint_save", make_valid_checkpoint_save()),
            ("session_journal", make_valid_session_journal()),
        ):
            with self.subTest(kind=expected_kind):
                payload = self.write_and_audit(json.dumps(fixture), expect_pass=True)
                self.assertEqual(payload["saves"][0]["kind"], expected_kind)

    def test_combined_check_repo_and_save_json_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            save_path = Path(tmp) / "atlas.save"
            save_path.write_text(json.dumps(make_valid_atlas_save()), encoding="utf-8")
            result = self.cli("--check-repo", "--save-json", save_path)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        payload = json.loads(result.stdout)
        self.assertEqual(payload["status"], "pass")
        self.assertIn("repo", payload)
        self.assertEqual(len(payload["saves"]), 1)

    def test_rejects_oversized_save_file(self) -> None:
        oversized = b" " * (auditor.MAX_SAVE_BYTES + 1)
        payload = self.write_and_audit(oversized, expect_pass=False)
        self.assertTrue(any("exceeds maximum size" in err for err in payload["errors"]))

    def test_rejects_malformed_blake3_digests(self) -> None:
        bad_digests = (
            "A" * 64,         # uppercase forbidden
            "a" * 63,         # too short
            "a" * 65,         # too long
            "g" + ("a" * 63), # non-hex char
            "",               # empty
            12345,            # wrong type
        )
        for bad in bad_digests:
            with self.subTest(digest=bad):
                save = make_valid_atlas_save()
                save[0] = bad
                payload = self.write_and_audit(json.dumps(save), expect_pass=False)
                self.assertTrue(any("BLAKE3" in err for err in payload["errors"]))

        # Nested region_hash must also be valid 64-char lowercase hex.
        save = make_valid_atlas_save()
        save[1]["regions"][0][1]["region_hash"] = "Z" * 64  # type: ignore[index]
        payload = self.write_and_audit(json.dumps(save), expect_pass=False)
        self.assertTrue(any("region_hash" in err for err in payload["errors"]))

    def test_rejects_duplicate_actor_ids(self) -> None:
        # 1. Explicit duplicate actor IDs in Atlas actors list.
        atlas = make_valid_atlas_save()
        actor0 = copy.deepcopy(atlas[1]["actors"][0])  # type: ignore[index]
        actor0["id"] = 7
        actor1 = copy.deepcopy(actor0)
        atlas[1]["actors"] = [actor0, actor1]  # type: ignore[index]
        payload = self.write_and_audit(json.dumps(atlas), expect_pass=False)
        self.assertTrue(any("duplicate actor ID" in err for err in payload["errors"]))

        # 2. Duplicate expedition (actor, operation_id) pair.
        atlas_exp = make_valid_atlas_save()
        atlas_exp[1]["expedition"]["commands"].append(  # type: ignore[index]
            {"actor": "A", "id": 1, "action": "Ridge"}
        )
        payload = self.write_and_audit(json.dumps(atlas_exp), expect_pass=False)
        self.assertTrue(any("duplicate expedition actor/operation pair" in err for err in payload["errors"]))

        # 3. Duplicate resident profile ID in checkpoint save.
        cp = make_valid_checkpoint_save()
        cp[1]["residents"].append(copy.deepcopy(cp[1]["residents"][0]))  # type: ignore[index]
        payload = self.write_and_audit(json.dumps(cp), expect_pass=False)
        self.assertTrue(any("duplicate resident/actor ID" in err for err in payload["errors"]))

    def test_rejects_schema_mismatches(self) -> None:
        for bad_schema in (0, 2, 99, True, "1", None):
            with self.subTest(atlas_schema=bad_schema):
                save = make_valid_atlas_save()
                save[1]["schema"] = bad_schema  # type: ignore[index]
                payload = self.write_and_audit(json.dumps(save), expect_pass=False)
                self.assertTrue(any("schema mismatch" in err for err in payload["errors"]))

        cp = make_valid_checkpoint_save()
        cp[1]["schema"] = 4  # type: ignore[index]
        payload = self.write_and_audit(json.dumps(cp), expect_pass=False)
        self.assertTrue(any("schema mismatch" in err for err in payload["errors"]))

        sess = make_valid_session_journal()
        sess["session"]["schema"] = 2  # type: ignore[index]
        payload = self.write_and_audit(json.dumps(sess), expect_pass=False)
        self.assertTrue(any("schema mismatch" in err for err in payload["errors"]))

    def test_atlas_living_revision(self) -> None:
        for fields in ({}, {"living_rev": 0}, {"living_rev": auditor.LIVING_REV}):
            with self.subTest(fields=fields):
                save = make_valid_atlas_save()
                save[1].update(fields)  # type: ignore[union-attr]
                self.write_and_audit(json.dumps(save))

    def test_atlas_rejects_invalid_living_revision(self) -> None:
        for revision in (-1, auditor.LIVING_REV + 1, False, True, 1.0, "1", None):
            with self.subTest(revision=revision):
                save = make_valid_atlas_save()
                save[1]["living_rev"] = revision  # type: ignore[index]
                result = self.write_and_audit(json.dumps(save), expect_pass=False)
                self.assertTrue(any("atlas save.living_rev" in err for err in result["errors"]))

    def test_session_living_activation(self) -> None:
        for fields in (
            {}, {"living_rev": 0, "living_since": 0}, {"living_rev": 1},
            {"living_rev": 1, "living_since": 30}, {"living_rev": 1, "living_since": 60},
        ):
            with self.subTest(fields=fields):
                doc = make_valid_session_journal()
                doc["session"].update(fields)  # type: ignore[union-attr]
                self.write_and_audit(json.dumps(doc))

    def test_session_rejects_invalid_living_activation(self) -> None:
        for fields in (
            {"living_rev": 2}, {"living_rev": -1}, {"living_rev": True}, {"living_rev": 1.0},
            {"living_rev": "1"}, {"living_rev": None}, {"living_since": 1},
            {"living_rev": 0, "living_since": 1}, {"living_rev": 1, "living_since": 61},
            {"living_rev": 1, "living_since": -1}, {"living_rev": 1, "living_since": False},
            {"living_rev": 1, "living_since": 1.0}, {"living_rev": 1, "living_since": "1"},
            {"living_rev": 1, "living_since": None}, {"living_start": 0},
        ):
            with self.subTest(fields=fields):
                doc = make_valid_session_journal()
                doc["session"].update(fields)  # type: ignore[union-attr]
                result = self.write_and_audit(json.dumps(doc), expect_pass=False)
                self.assertTrue(any("living_" in error for error in result["errors"]))

    def test_rejects_nan_infinity_and_non_integer_coordinates(self) -> None:
        # Raw NaN / Infinity tokens must fail JSON parsing.
        raw_nan = json.dumps(make_valid_atlas_save()).replace("64000", "NaN", 1)
        payload = self.write_and_audit(raw_nan, expect_pass=False)
        self.assertTrue(any("non-finite JSON token" in err for err in payload["errors"]))

        raw_inf = json.dumps(make_valid_atlas_save()).replace("64000", "Infinity", 1)
        payload = self.write_and_audit(raw_inf, expect_pass=False)
        self.assertTrue(any("non-finite JSON token" in err for err in payload["errors"]))

        # Float or boolean coordinates must fail coordinate checks.
        for bad_pos in ([64000.5, 1200, 64000], [True, 1200, 64000], [64000, 1200], [1 << 40, 0, 0]):
            with self.subTest(position=bad_pos):
                save = make_valid_atlas_save()
                save[1]["actors"][0]["body"]["position"] = bad_pos  # type: ignore[index]
                payload = self.write_and_audit(json.dumps(save), expect_pass=False)
                self.assertTrue(any("position" in err for err in payload["errors"]))

    def test_rejects_unsorted_or_duplicate_regions_and_duplicate_keys(self) -> None:
        # Unsorted / duplicate region coordinates.
        save = make_valid_atlas_save()
        save[1]["regions"].append(copy.deepcopy(save[1]["regions"][0]))  # type: ignore[index]
        payload = self.write_and_audit(json.dumps(save), expect_pass=False)
        self.assertTrue(any("not strictly increasing" in err for err in payload["errors"]))

        # Duplicate JSON key at object level.
        dup_json = '["' + VALID_DIGEST_A + '", {"schema": 1, "schema": 1, "seed": 1, "tick": 0, "actors": [], "regions": []}]'
        payload = self.write_and_audit(dup_json, expect_pass=False)
        self.assertTrue(any("duplicate JSON key" in err for err in payload["errors"]))

        # Unsealed top-level dict without BLAKE3 envelope.
        unsealed = json.dumps(make_valid_atlas_save()[1])
        payload = self.write_and_audit(unsealed, expect_pass=False)
        self.assertTrue(any("unrecognized or unsealed" in err for err in payload["errors"]))

    def test_rejects_missing_or_unknown_fields_and_duplicate_resident_provenance(self) -> None:
        # Missing required field.
        save = make_valid_atlas_save()
        del save[1]["regions"]  # type: ignore[index]
        _, errors = auditor.audit_save_data(save)
        self.assertTrue(any("missing required fields" in err for err in errors))

        # Unknown field rejected (deny_unknown_fields).
        save_extra = make_valid_atlas_save()
        save_extra[1]["unexpected"] = 123  # type: ignore[index]
        _, errors = auditor.audit_save_data(save_extra)
        self.assertTrue(any("unknown fields" in err for err in errors))

        # Duplicate resident-crafted item provenance across two actors.
        save_dup_item = make_valid_atlas_save()
        crafted_pot = {
            "kind": "Pot",
            "provenance": {
                "maker_id": {"region": {"seed": 42, "x": 0, "z": 0}, "slot": 0},
                "tick_crafted": 60,
                "quality": 44,
                "skill_level": 1,
                "streak": 1,
            },
        }
        actor0 = copy.deepcopy(save_dup_item[1]["actors"][0])  # type: ignore[index]
        actor0["crafter"]["inventory"]["items"] = [crafted_pot]
        actor1 = copy.deepcopy(actor0)
        save_dup_item[1]["actors"] = [actor0, actor1]  # type: ignore[index]
        _, errors = auditor.audit_save_data(save_dup_item)
        self.assertTrue(any("duplicate resident-crafted item provenance" in err for err in errors))

        # Programmatic non-finite float caught even without JSON parsing.
        save_nan = make_valid_atlas_save()
        save_nan[1]["actors"][0]["body"]["position"] = [float("nan"), 0, 0]  # type: ignore[index]
        _, errors = auditor.audit_save_data(save_nan)
        self.assertTrue(any("non-finite float" in err for err in errors))

    def test_check_repo_rejects_missing_client_net_dependency(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            cargo = fake_root / "crates" / "elnath_client" / "Cargo.toml"
            cargo.write_text(
                "\n".join(
                    line for line in cargo.read_text(encoding="utf-8").splitlines()
                    if not line.strip().startswith("elnath_net")
                ) + "\n",
                encoding="utf-8",
            )
            _, errors = auditor.audit_repo(fake_root)
        self.assertTrue(any("missing workspace dependency on ../elnath_net" in err for err in errors))

    def test_strip_cfg_test_blocks_handles_raw_strings_escaped_chars_and_comments(self) -> None:
        # 1. Raw string `r#"}"#`, `br#"}"#`, `cr#"}"#`, escaped chars `'\}'`, `'\{'`, `'\''`,
        #    and comments inside `#[cfg(test)]` must not close the test block early.
        early_close_src = """
        pub const KEEP_BEFORE: u64 = 1;
        #[cfg(test)]
        mod tests {
            const RAW_CLOSE: &str = r#"}"#;
            const BRAW_CLOSE: &[u8] = br##"}"##;
            const CRAW_CLOSE: &core::ffi::CStr = cr#"}"#;
            const ESC_BRACE_CLOSE: char = '\\}';
            const ESC_BRACE_OPEN: char = '\\{';
            const ESC_QUOTE: char = '\\'';
            // } comment brace
            /* } nested /* } */ block comment */
            pub const PROTOCOL_ID: u64 = 0x454C_4E41_5448_0099;
        }
        pub const KEEP_AFTER: u64 = 2;
        """
        stripped_early = auditor.strip_cfg_test_blocks(early_close_src)
        self.assertIn("KEEP_BEFORE", stripped_early)
        self.assertIn("KEEP_AFTER", stripped_early)
        self.assertNotIn("0x454C_4E41_5448_0099", stripped_early)
        self.assertNotIn("PROTOCOL_ID", stripped_early)

        # 2. Raw string `r#"{"#` inside `#[cfg(test)]` must not leave depth > 0 and swallow
        #    conflicting production code after `mod tests`.
        swallow_src = """
        #[cfg(test)]
        mod tests {
            const RAW_OPEN: &str = r#"{"#;
            const ESC_OPEN: char = '\\{';
        }
        pub const PROTOCOL_ID: u64 = 0x454C_4E41_5448_0099;
        """
        stripped_swallow = auditor.strip_cfg_test_blocks(swallow_src)
        self.assertNotIn("RAW_OPEN", stripped_swallow)
        self.assertIn("0x454C_4E41_5448_0099", stripped_swallow)

        # 3. End-to-end `audit_repo` verification on both hazards.
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            token_rs = fake_root / "crates" / "elnath_net" / "src" / "token.rs"
            base_token = token_rs.read_text(encoding="utf-8")

            token_rs.write_text(base_token + "\n" + early_close_src, encoding="utf-8")
            _, ok_errors = auditor.audit_repo(fake_root)
            self.assertEqual(ok_errors, [])

            token_rs.write_text(base_token + "\n" + swallow_src, encoding="utf-8")
            _, bad_errors = auditor.audit_repo(fake_root)
            self.assertTrue(
                any("duplicate PROTOCOL_ID" in err for err in bad_errors),
                bad_errors,
            )
            self.assertTrue(
                any("conflicting protocol literal" in err for err in bad_errors),
                bad_errors,
            )

    def test_check_repo_rejects_non_u64_static_and_suffixed_client_protocol_overrides(self) -> None:
        bad_snippets = (
            "const PROTOCOL_ID: u32 = 15;\n",
            "const   PROTOCOL_ID : usize = 0x454C_4E41_5448_000F;\n",
            "static PROTOCOL_ID: u64 = 0x454C_4E41_5448_0099;\n",
            "const STALE_SUFFIXED: u64 = 0x454C_4E41_5448_000Eu64;\n",
        )
        for snippet in bad_snippets:
            with self.subTest(snippet=snippet.strip()), tempfile.TemporaryDirectory() as tmp:
                fake_root = Path(tmp)
                make_minimal_repo_copy(fake_root)
                online = fake_root / "crates" / "elnath_client" / "src" / "online.rs"
                online.write_text(
                    online.read_text(encoding="utf-8") + "\n" + snippet,
                    encoding="utf-8",
                )
                _, errors = auditor.audit_repo(fake_root)
                self.assertTrue(
                    any(
                        "conflicting PROTOCOL_ID" in err or "conflicting protocol literal" in err
                        for err in errors
                    ),
                    errors,
                )

    def test_check_repo_rejects_static_and_static_mut_protocol_id(self) -> None:
        client_static_snippets = (
            "static PROTOCOL_ID: u64 = 0x454C_4E41_5448_000F;\n",
            "static PROTOCOL_ID: u64 = elnath_net::PROTOCOL_ID;\n",
            "static mut PROTOCOL_ID: u64 = 0x454C_4E41_5448_0099;\n",
            "static mut PROTOCOL_ID: u64 = 0x454C_4E41_5448_000F;\n",
            "static   mut   PROTOCOL_ID: u64 = elnath_net::PROTOCOL_ID;\n",
        )
        for snippet in client_static_snippets:
            with self.subTest(snippet=snippet.strip()), tempfile.TemporaryDirectory() as tmp:
                fake_root = Path(tmp)
                make_minimal_repo_copy(fake_root)
                online = fake_root / "crates" / "elnath_client" / "src" / "online.rs"
                online.write_text(
                    online.read_text(encoding="utf-8") + "\n" + snippet,
                    encoding="utf-8",
                )
                _, errors = auditor.audit_repo(fake_root)
                self.assertTrue(
                    any("conflicting PROTOCOL_ID" in err for err in errors),
                    errors,
                )

        # `static mut PROTOCOL_ID` in elnath_net outside lib.rs is also rejected.
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            token_rs = fake_root / "crates" / "elnath_net" / "src" / "token.rs"
            token_rs.write_text(
                token_rs.read_text(encoding="utf-8")
                + "\nstatic mut PROTOCOL_ID: u64 = 0x454C_4E41_5448_000F;\n",
                encoding="utf-8",
            )
            _, errors = auditor.audit_repo(fake_root)
            self.assertTrue(
                any("duplicate PROTOCOL_ID" in err for err in errors),
                errors,
            )

        # Matching u64 re-alias to elnath_net::PROTOCOL_ID remains valid.
        with tempfile.TemporaryDirectory() as tmp:
            fake_root = Path(tmp)
            make_minimal_repo_copy(fake_root)
            online = fake_root / "crates" / "elnath_client" / "src" / "online.rs"
            online.write_text(
                online.read_text(encoding="utf-8")
                + "\nconst PROTOCOL_ID: u64 = elnath_net::PROTOCOL_ID;\n",
                encoding="utf-8",
            )
            _, errors = auditor.audit_repo(fake_root)
            self.assertEqual(errors, [])

    def test_rejects_symlinks_in_read_text_checked_crate_walk_and_audit_save_file(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            make_minimal_repo_copy(root)
            outside = root.parent / f"{root.name}_outside.json"
            outside.write_text(json.dumps(make_valid_atlas_save()), encoding="utf-8")
            self.addCleanup(lambda: outside.unlink(missing_ok=True))

            save_link = root / "linked_save.json"
            rs_link = root / "crates" / "elnath_net" / "src" / "linked_extra.rs"
            symlink_supported = True
            try:
                save_link.symlink_to(outside)
                rs_link.symlink_to(root / "crates" / "elnath_net" / "src" / "login.rs")
            except OSError:
                symlink_supported = False

            if symlink_supported:
                summary, save_errs = auditor.audit_save_file(save_link)
                self.assertEqual(summary["status"], "fail")
                self.assertTrue(any("symlink not allowed" in e for e in save_errs), save_errs)

                _, repo_errs = auditor.audit_repo(root)
                self.assertTrue(
                    any("linked_extra.rs: symlink not allowed" in e for e in repo_errs),
                    repo_errs,
                )

            # Also verify deterministic symlink rejection via Path.is_symlink mock
            # so non-elevated Windows environments exercise every branch.
            real_save = root / "real_save.json"
            real_save.write_text(json.dumps(make_valid_atlas_save()), encoding="utf-8")
            readme_path = root / "README.md"
            extra_rs = root / "crates" / "elnath_client" / "src" / "extra_link.rs"
            extra_rs.write_text("pub fn ok() {}\n", encoding="utf-8")

            flagged = {real_save.resolve(), readme_path.resolve(), extra_rs.resolve()}
            orig_is_symlink = Path.is_symlink

            def fake_is_symlink(p: Path) -> bool:
                try:
                    if orig_is_symlink(p):
                        return True
                    return p.resolve() in flagged
                except OSError:
                    return False

            with mock.patch.object(Path, "is_symlink", fake_is_symlink):
                summary_m, save_errs_m = auditor.audit_save_file(real_save)
                self.assertEqual(summary_m["status"], "fail")
                self.assertTrue(any("symlink not allowed" in e for e in save_errs_m), save_errs_m)

                read_errs: list[str] = []
                self.assertIsNone(auditor.read_text_checked(root, "README.md", read_errs))
                self.assertEqual(read_errs, ["README.md: symlink not allowed"])

                _, repo_errs_m = auditor.audit_repo(root)
                self.assertTrue(
                    any("extra_link.rs: symlink not allowed" in e for e in repo_errs_m),
                    repo_errs_m,
                )


if __name__ == "__main__":
    unittest.main()
