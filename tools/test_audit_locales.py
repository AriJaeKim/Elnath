"""Unit and CLI tests for tools/audit_locales.py."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

import audit_locales as audit


class RealRepositoryLocalesTests(unittest.TestCase):
    def test_repo_locales_pass_with_exact_key_counts(self):
        report = audit.audit_locales()
        self.assertEqual(report["status"], "pass", report["errors"])
        self.assertEqual(report["errors"], [])
        self.assertEqual(report["base_locale"], "en-US")
        self.assertEqual(report["total_keys"], 283)
        self.assertEqual(report["help_key_count"], 47)

        locales = report["locales"]
        self.assertIn("en-US", locales)
        self.assertIn("ja-JP", locales)
        for locale in ("en-US", "ja-JP"):
            info = locales[locale]
            self.assertTrue(info["utf8_valid"])
            self.assertTrue(info["lf_only"])
            self.assertEqual(info["total_keys"], 283)
            self.assertEqual(info["help_key_count"], 47)
            self.assertEqual(info["duplicate_keys"], [])
            self.assertEqual(info["empty_keys"], [])
            self.assertEqual(info["missing_keys"], [])
            self.assertEqual(info["extra_keys"], [])
            self.assertEqual(info["placeholder_mismatches"], {})

    def test_repo_panels_are_paired_with_exact_key_counts(self):
        report = audit.audit_locales()
        self.assertEqual(
            sorted(report["panels"]),
            ["civics", "combat", "craft", "duel", "focus", "forge", "plots", "wilds"],
        )
        self.assertEqual(report["panel_key_count"], 253)
        expected_counts = {
            "civics": 68,
            "combat": 10,
            "craft": 41,
            "duel": 2,
            "focus": 25,
            "forge": 64,
            "plots": 27,
            "wilds": 16,
        }
        for feature, files in report["panels"].items():
            self.assertEqual(sorted(files), ["en-US", "ja-JP"], feature)
            for info in files.values():
                self.assertEqual(info["total_keys"], expected_counts[feature], info["file"])

    def test_cli_human_and_json_output_on_repo(self):
        human = subprocess.run(
            [sys.executable, "-I", "-B", audit.__file__],
            capture_output=True,
            text=True,
        )
        self.assertEqual(human.returncode, 0, human.stderr)
        self.assertEqual(human.stderr, "")
        self.assertIn("Fluent locale parity audit: PASS", human.stdout)
        self.assertIn("283 keys, 47 help-* card keys", human.stdout)
        self.assertIn("Panels checked: 8 (253 keys per locale)", human.stdout)
        self.assertIn("Errors: 0", human.stdout)

        as_json = subprocess.run(
            [sys.executable, "-I", "-B", audit.__file__, "--json"],
            capture_output=True,
            text=True,
        )
        self.assertEqual(as_json.returncode, 0, as_json.stderr)
        self.assertEqual(as_json.stderr, "")
        payload = json.loads(as_json.stdout)
        self.assertEqual(payload["status"], "pass")
        self.assertEqual(payload["total_keys"], 283)
        self.assertEqual(payload["help_key_count"], 47)
        self.assertEqual(payload["errors"], [])


class SyntheticFixtureTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)

    def write_ftl(self, name: str, content: str | bytes) -> Path:
        path = self.dir / name
        if isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_bytes(content.encode("utf-8"))
        return path

    def test_matching_multi_locale_with_reordered_vars_and_select(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "# Base\n"
                "greet = Hello { $who }!\n"
                "offer = Bring { $item } of quality { $quality }\n"
                "help = { $count ->\n"
                "    [0] None\n"
                "    [one] One favour\n"
                "   *[other] { $count } favours\n"
                "    }\n"
                "help-walk = Walk\n"
                "help-jump = Jump\n"
                "price = Costs $5 for { $item }\n"
                'literal-dollar = { "$fake" } { $real }\n'
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "greet = Konnichiwa { $who }!\n"
                "offer = Hinshitsu { $quality } no { $item }\n"
                "help = { $count ->\n"
                "    [0] Zero\n"
                "   *[other] { $count } kai\n"
                "    }\n"
                "help-walk = Aruku\n"
                "help-jump = Tobu\n"
                "price = { $item } wa $5\n"
                "literal-dollar = { $real }\n"
            ),
        )
        self.write_ftl(
            "fr-FR.ftl",
            (
                "greet = Bonjour { $who }!\n"
                "offer = Apporte { $item } qualite { $quality }\n"
                "help = { $count ->\n"
                "   *[other] { $count } faveurs\n"
                "    }\n"
                "help-walk = Marcher\n"
                "help-jump = Sauter\n"
                "price = Coute $5 pour { $item }\n"
                "literal-dollar = { $real }\n"
            ),
        )
        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "pass", report["errors"])
        self.assertEqual(report["total_keys"], 7)
        self.assertEqual(report["help_key_count"], 2)
        self.assertEqual(sorted(report["locales"].keys()), ["en-US", "fr-FR", "ja-JP"])

    def test_catches_missing_keys(self):
        self.write_ftl("en-US.ftl", "greet = Hello\nhelp-walk = Walk\n")
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\n")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["locales"]["ja-JP"]["missing_keys"], ["help-walk"])
        self.assertTrue(
            any("missing key 'help-walk'" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_extra_keys(self):
        self.write_ftl("en-US.ftl", "greet = Hello\n")
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\nstray-key = Extra\n")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["locales"]["ja-JP"]["extra_keys"], ["stray-key"])
        self.assertTrue(
            any("extra key 'stray-key'" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_duplicate_keys(self):
        self.write_ftl("en-US.ftl", "greet = Hello\ngreet = Hi again\n")
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\n")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["locales"]["en-US"]["duplicate_keys"], ["greet"])
        self.assertTrue(
            any("duplicate key 'greet'" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_mismatched_placeholders(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "offer = Bring { $item } of quality { $quality }\n"
                "greet = Hello { $name }\n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "offer = Bring { $item }\n"
                "greet = Hello { $name } from { $town }\n"
            ),
        )

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        mismatches = report["locales"]["ja-JP"]["placeholder_mismatches"]
        self.assertEqual(sorted(mismatches.keys()), ["greet", "offer"])
        self.assertEqual(mismatches["offer"]["missing"], ["quality"])
        self.assertEqual(mismatches["offer"]["extra"], [])
        self.assertEqual(mismatches["greet"]["missing"], [])
        self.assertEqual(mismatches["greet"]["extra"], ["town"])
        self.assertTrue(
            any("placeholder mismatch for key 'offer'" in err for err in report["errors"]),
            report["errors"],
        )
        self.assertTrue(
            any("placeholder mismatch for key 'greet'" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_empty_values(self):
        self.write_ftl("en-US.ftl", "greet = Hello\nblank =   \n")
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\nblank =\n    \n")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["locales"]["en-US"]["empty_keys"], ["blank"])
        self.assertEqual(report["locales"]["ja-JP"]["empty_keys"], ["blank"])
        self.assertTrue(
            any("empty value for key 'blank'" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_crlf_and_bare_cr(self):
        self.write_ftl("en-US.ftl", b"greet = Hello\n")
        self.write_ftl("ja-JP.ftl", b"greet = Konnichiwa\r\n")
        self.write_ftl("es-ES.ftl", b"greet = Hola\r")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertTrue(report["locales"]["en-US"]["lf_only"])
        self.assertFalse(report["locales"]["ja-JP"]["lf_only"])
        self.assertFalse(report["locales"]["es-ES"]["lf_only"])
        self.assertTrue(
            any("ja-JP.ftl: non-LF line endings" in err for err in report["errors"]),
            report["errors"],
        )
        self.assertTrue(
            any("es-ES.ftl: non-LF line endings" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_invalid_utf8_and_bom(self):
        self.write_ftl("en-US.ftl", b"greet = Hello\n")
        self.write_ftl("ja-JP.ftl", b"greet = \xff\xfe\n")
        self.write_ftl("de-DE.ftl", b"\xef\xbb\xbfgreet = Hallo\n")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertFalse(report["locales"]["ja-JP"]["utf8_valid"])
        self.assertFalse(report["locales"]["de-DE"]["utf8_valid"])
        self.assertTrue(
            any("invalid UTF-8" in err for err in report["errors"]),
            report["errors"],
        )
        self.assertTrue(
            any("UTF-8 BOM" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_unclosed_placeable_and_malformed_line(self):
        self.write_ftl(
            "en-US.ftl",
            "    orphaned = nope\ngreet = Hello { $name\nbad line without equals\n",
        )
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa { $name }\n")

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertTrue(
            any("unexpected indented line" in err for err in report["errors"]),
            report["errors"],
        )
        self.assertTrue(
            any("unclosed '{'" in err for err in report["errors"]),
            report["errors"],
        )
        self.assertTrue(
            any("malformed entry" in err for err in report["errors"]),
            report["errors"],
        )

    def test_missing_directory_and_missing_base_locale(self):
        missing_dir_report = audit.audit_locales(self.dir / "does-not-exist")
        self.assertEqual(missing_dir_report["status"], "fail")
        self.assertTrue(
            any("not found" in err for err in missing_dir_report["errors"]),
            missing_dir_report["errors"],
        )

        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\n")
        missing_base_report = audit.audit_locales(self.dir)
        self.assertEqual(missing_base_report["status"], "fail")
        self.assertTrue(
            any("base locale 'en-US.ftl' not found" in err for err in missing_base_report["errors"]),
            missing_base_report["errors"],
        )

    def test_nested_select_expressions_extract_all_placeholders(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "nested = { $gender ->\n"
                "    [female] { $count ->\n"
                "        [one] She has one { $item }\n"
                "       *[other] She has { $count } { $item }\n"
                "    }\n"
                "   *[other] They have { $count } { $item }\n"
                "}\n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "nested = { $gender ->\n"
                "   *[other] { $item } ga { $count } ko\n"
                "}\n"
            ),
        )

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "pass", report["errors"])
        self.assertEqual(report["total_keys"], 1)
        self.assertEqual(report["help_key_count"], 0)

    def test_catches_select_missing_default_variant(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "help = { $count ->\n"
                "    [0] Good to see you.\n"
                "    [other] { $count } favours.\n"
                "    }\n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "help = { $count ->\n"
                "    [0] Aete yokatta.\n"
                "   *[other] { $count } kai.\n"
                "    }\n"
            ),
        )

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertTrue(
            any("missing required default variant" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_select_duplicate_default_variant(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "help = { $count ->\n"
                "   *[0] Good to see you.\n"
                "   *[other] { $count } favours.\n"
                "    }\n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "help = { $count ->\n"
                "   *[other] { $count } kai.\n"
                "    }\n"
            ),
        )

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertTrue(
            any("2 default variants (expected exactly 1)" in err for err in report["errors"]),
            report["errors"],
        )

    def test_catches_nested_select_missing_default_variant(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "nested = { $gender ->\n"
                "    [female] { $count ->\n"
                "        [one] She has one { $item }\n"
                "        [other] She has { $count } { $item }\n"
                "    }\n"
                "   *[other] They have { $count } { $item }\n"
                "}\n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "nested = { $gender ->\n"
                "   *[other] { $item } ga { $count } ko\n"
                "}\n"
            ),
        )

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertTrue(
            any("missing required default variant" in err for err in report["errors"]),
            report["errors"],
        )

    def panel_report(self, panels: dict[str, str]) -> dict[str, object]:
        """Audit `panels` beside a valid two-locale base with one key, `greet`."""
        self.write_ftl("en-US.ftl", "greet = Hello\n")
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\n")
        (self.dir / "panels").mkdir()
        for name, content in panels.items():
            self.write_ftl(f"panels/{name}", content)
        return audit.audit_locales(self.dir)

    def test_panels_directory_is_optional(self):
        self.write_ftl("en-US.ftl", "greet = Hello\n")
        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "pass", report["errors"])
        self.assertEqual(report["panels"], {})
        self.assertEqual(report["panel_key_count"], 0)

    def test_matching_panel_pairs_pass_and_leave_base_counts_alone(self):
        report = self.panel_report(
            {
                "duel.en-US.ftl": "duel-title = Duel { $who }\n",
                "duel.ja-JP.ftl": "duel-title = { $who } to kettou\n",
                "focus.en-US.ftl": "focus-title = Focus\nfocus-head = Slots\n",
                "focus.ja-JP.ftl": "focus-head = Waku\nfocus-title = Shuuchuu\n",
            }
        )
        self.assertEqual(report["status"], "pass", report["errors"])
        self.assertEqual(report["total_keys"], 1)
        self.assertEqual(report["panel_key_count"], 3)
        self.assertEqual(sorted(report["panels"]), ["duel", "focus"])

    def test_panel_faults_are_reported_once_with_their_path(self):
        good = {"duel.en-US.ftl": "duel-title = Duel { $who }\n"}
        ja = "duel-title = Kettou { $who }\n"
        cases = {
            "missing pair": (
                good,
                "panels/duel.ja-JP.ftl: missing panel locale file",
            ),
            "missing base pair": (
                {"duel.ja-JP.ftl": ja},
                "panels/duel.en-US.ftl: missing panel locale file",
            ),
            "missing key": (
                {**good, "duel.ja-JP.ftl": "# none\n"},
                "panels/duel.ja-JP.ftl: missing key 'duel-title' "
                "(present in panels/duel.en-US.ftl)",
            ),
            "extra key": (
                {**good, "duel.ja-JP.ftl": ja + "duel-stray = Yobun\n"},
                "panels/duel.ja-JP.ftl: extra key 'duel-stray' "
                "(not in panels/duel.en-US.ftl)",
            ),
            "placeholder mismatch": (
                {**good, "duel.ja-JP.ftl": "duel-title = Kettou\n"},
                "panels/duel.ja-JP.ftl: placeholder mismatch for key 'duel-title': "
                "expected ['$who'], found [] (missing: $who)",
            ),
            "repeated in one file": (
                {**good, "duel.ja-JP.ftl": ja + ja},
                "panels/duel.ja-JP.ftl: duplicate key 'duel-title' at line 2 "
                "(first defined at line 1)",
            ),
            "unknown locale": (
                {**good, "duel.ja-JP.ftl": ja, "duel.fr-FR.ftl": ja},
                "panels/duel.fr-FR.ftl: no base locale file 'fr-FR.ftl'",
            ),
            "bad name": (
                {**good, "duel.ja-JP.ftl": ja, "notes.txt": "x"},
                "panels/notes.txt: must be a regular file named <feature>.<locale>.ftl",
            ),
        }
        for name, (panels, expected) in cases.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as directory:
                self.dir = Path(directory)
                report = self.panel_report(panels)
                self.assertEqual(report["status"], "fail")
                self.assertEqual(report["errors"], [expected])

    def test_panel_name_with_trailing_newline_is_rejected(self):
        # Windows cannot create this name, so stand in for the directory entry.
        entry = mock.Mock(**{"is_symlink.return_value": False, "is_file.return_value": True})
        entry.name = "duel.en-US.ftl\n"
        panels_dir = mock.Mock(**{"iterdir.return_value": [entry]})
        errors: list[str] = []
        with mock.patch.object(audit, "parse_ftl_file") as parse:
            reports = audit._audit_panels(panels_dir, {}, "en-US", errors)
        parse.assert_not_called()
        self.assertEqual(reports, {})
        self.assertEqual(
            errors,
            [
                "panels/duel.en-US.ftl\n: "
                "must be a regular file named <feature>.<locale>.ftl"
            ],
        )

    def test_catches_keys_repeated_across_base_and_panels(self):
        report = self.panel_report(
            {
                "duel.en-US.ftl": "title = Duel\ngreet = Bow\n",
                "duel.ja-JP.ftl": "title = Kettou\ngreet = Rei\n",
                "focus.en-US.ftl": "title = Focus\n",
                "focus.ja-JP.ftl": "title = Shuuchuu\n",
            }
        )
        self.assertEqual(report["status"], "fail")
        self.assertEqual(
            sorted(report["errors"]),
            [
                "panels/duel.en-US.ftl: duplicate key 'greet' (already in en-US.ftl)",
                "panels/duel.ja-JP.ftl: duplicate key 'greet' (already in ja-JP.ftl)",
                "panels/focus.en-US.ftl: duplicate key 'title' "
                "(already in panels/duel.en-US.ftl)",
                "panels/focus.ja-JP.ftl: duplicate key 'title' "
                "(already in panels/duel.ja-JP.ftl)",
            ],
        )

    def test_cli_returns_nonzero_on_failure(self):
        self.write_ftl("en-US.ftl", "greet = Hello { $who }\n")
        self.write_ftl("ja-JP.ftl", "greet = Konnichiwa\n")

        result = subprocess.run(
            [
                sys.executable,
                "-I",
                "-B",
                audit.__file__,
                "--locales-dir",
                str(self.dir),
                "--json",
            ],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stderr, "")
        payload = json.loads(result.stdout)
        self.assertEqual(payload["status"], "fail")
        self.assertIn("greet", payload["locales"]["ja-JP"]["placeholder_mismatches"])

    def test_fluent_attributes_are_parsed_and_checked_for_parity(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "save-btn = Save\n"
                "    .tooltip = Save to { $slot }\n"
                "    .aria-label = Save progress\n"
                "search-box =\n"
                "    .placeholder = Filter { $category }\n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "save-btn = Hozon\n"
                "    .tooltip = { $slot } ni hozon\n"
                "    .aria-label = Shinkou wo hozon\n"
                "search-box =\n"
                "    .placeholder = { $category } de shiboru\n"
            ),
        )
        ok_report = audit.audit_locales(self.dir)
        self.assertEqual(ok_report["status"], "pass", ok_report["errors"])
        # Keys: save-btn, save-btn.tooltip, save-btn.aria-label, search-box, search-box.placeholder
        self.assertEqual(ok_report["total_keys"], 5)

        # Dropping `.tooltip`, adding `.extra`, or mismatching attribute placeholders must fail.
        self.write_ftl(
            "ja-JP.ftl",
            (
                "save-btn = Hozon\n"
                "    .aria-label = Shinkou wo hozon\n"
                "    .extra = Yobun\n"
                "search-box =\n"
                "    .placeholder = Shiboru\n"
            ),
        )
        bad_report = audit.audit_locales(self.dir)
        self.assertEqual(bad_report["status"], "fail")
        ja_info = bad_report["locales"]["ja-JP"]
        self.assertEqual(ja_info["missing_keys"], ["save-btn.tooltip"])
        self.assertEqual(ja_info["extra_keys"], ["save-btn.extra"])
        self.assertIn("search-box.placeholder", ja_info["placeholder_mismatches"])

    def test_fluent_attribute_empty_duplicate_and_dropped_parent_value_fail(self):
        self.write_ftl(
            "en-US.ftl",
            (
                "save-btn = Save\n"
                "    .tooltip = Save now\n"
                "    .tooltip = Duplicate tooltip\n"
                "    .empty-attr =   \n"
            ),
        )
        self.write_ftl(
            "ja-JP.ftl",
            (
                "save-btn =\n"
                "    .tooltip = Ima hozon\n"
                "    .empty-attr = Kara\n"
            ),
        )
        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertIn("save-btn.tooltip", report["locales"]["en-US"]["duplicate_keys"])
        self.assertIn("save-btn.empty-attr", report["locales"]["en-US"]["empty_keys"])
        self.assertTrue(
            any("ja-JP.ftl: empty value for key 'save-btn'" in e for e in report["errors"]),
            report["errors"],
        )

    def test_utf8_bom_still_runs_key_and_placeholder_parity_checks(self):
        self.write_ftl(
            "en-US.ftl",
            b"greet = Hello { $who }\nfarewell = Goodbye\n",
        )
        self.write_ftl(
            "ja-JP.ftl",
            b"\xef\xbb\xbfgreet = Konnichiwa\n",
        )
        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        ja_info = report["locales"]["ja-JP"]
        self.assertFalse(ja_info["utf8_valid"])
        self.assertTrue(ja_info["has_bom"])
        self.assertEqual(ja_info["missing_keys"], ["farewell"])
        self.assertIn("greet", ja_info["placeholder_mismatches"])
        self.assertTrue(any("unexpected UTF-8 BOM" in e for e in report["errors"]))
        self.assertTrue(any("missing key 'farewell'" in e for e in report["errors"]))
        self.assertTrue(any("placeholder mismatch for key 'greet'" in e for e in report["errors"]))

    def test_case_insensitive_ftl_discovery_and_unexpected_subdirectories(self):
        self.write_ftl("en-US.ftl", "greet = Hello\nfarewell = Bye\n")
        self.write_ftl("ja-JP.FTL", "greet = Konnichiwa\n")
        (self.dir / "unexpected_sub").mkdir()

        report = audit.audit_locales(self.dir)
        self.assertEqual(report["status"], "fail")
        self.assertIn("ja-JP", report["locales"])
        self.assertEqual(report["locales"]["ja-JP"]["missing_keys"], ["farewell"])
        self.assertTrue(
            any("unexpected_sub: unexpected directory in locales directory" in e for e in report["errors"]),
            report["errors"],
        )


if __name__ == "__main__":
    unittest.main()
