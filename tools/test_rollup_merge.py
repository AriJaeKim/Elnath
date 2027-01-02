"""Checks for tools/rollup_merge.py in throwaway Git repositories. Standard library only.

    python -I -B -m unittest discover -s tools -p test_rollup_merge.py
"""

import contextlib
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
SCRIPT = TOOLS / "rollup_merge.py"

_spec = importlib.util.spec_from_file_location("rollup_merge", SCRIPT)
tool = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = tool
_spec.loader.exec_module(tool)

# Lists every file in src/ with its text, so parallel source changes collide in index.txt.
GENERATOR = """\
import pathlib, sys
text = "".join(f"{p.name}={p.read_text().strip()}\\n" for p in sorted(pathlib.Path("src").iterdir()))
out = pathlib.Path("index.txt")
if "--check" in sys.argv:
    sys.exit(out.read_text() != text)
out.write_text(text, newline="\\n")
"""
GENERATED = {
    "path": "index.txt",
    "command": ["python", "-I", "-B", "gen.py"],
    "check_command": ["python", "-I", "-B", "gen.py", "--check"],
}


class RollupCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name, "repo")
        self.root.mkdir()
        # Ignore the developer's Git configuration and any repository a hook points at.
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        patch = mock.patch.dict(os.environ, env, clear=True)
        patch.start()
        self.addCleanup(patch.stop)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "commit.gpgSign", "false")
        self.git("config", "core.autocrlf", "false")
        self.configure(generated_files=[GENERATED])
        self.write("gen.py", GENERATOR)
        self.write("src/m.txt", "one\n")
        self.write("index.txt", "m.txt=one\n")
        self.commit("base")
        self.git("switch", "-q", "-c", "rollup")

    def git(self, *args):
        result = subprocess.run(["git", *args], cwd=self.root, capture_output=True, text=True, encoding="utf-8")
        self.assertEqual(result.returncode, 0, f"git {args}: {result.stdout}{result.stderr}")
        return result.stdout.strip()

    def write(self, path, text):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text, encoding="utf-8", newline="\n")

    def configure(self, **config):
        self.write("tools/rollup_merge.json", json.dumps({"base": "main", **config}))

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def branch(self, name, files, start="main"):
        """Commit files on a new branch. None deletes a file. Return the tip."""
        self.git("switch", "-q", "-c", name, start)
        for path, text in files.items():
            if text is None:
                (self.root / path).unlink()
            else:
                self.write(path, text)
        self.commit(name)
        tip = self.git("rev-parse", "HEAD")
        self.git("switch", "-q", "rollup")
        return tip

    def generated_pair(self):
        """Two branches that conflict only in index.txt."""
        return (
            self.branch("a", {"src/n.txt": "a\n", "index.txt": "m.txt=one\nn.txt=a\n"}),
            self.branch("b", {"src/o.txt": "b\n", "index.txt": "m.txt=one\no.txt=b\n"}),
        )

    def code_pair(self):
        return self.branch("a", {"code.rs": "a\n"}), self.branch("b", {"code.rs": "b\n"})

    def run_tool(self, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = tool.main(["--repo", str(self.root), *args])
        return code, out.getvalue()

    def snapshot(self):
        files = {
            p.relative_to(self.root).as_posix(): p.read_bytes()
            for p in self.root.rglob("*")
            if p.is_file() and ".git" not in p.relative_to(self.root).parts
        }
        return self.git("rev-parse", "HEAD"), self.git("symbolic-ref", "HEAD"), self.git("status", "--porcelain"), files

    def assert_clean(self):
        self.assertEqual(self.git("status", "--porcelain"), "")
        self.assertFalse((self.root / ".git/MERGE_HEAD").exists())

    def assert_merged(self, *tips):
        for tip in tips:
            self.git("merge-base", "--is-ancestor", tip, "HEAD")


class Merges(RollupCase):
    def test_evidence_files_roll_up_without_conflicts(self):
        tips = [
            self.branch(n, {f"docs/evidence/2026-12-24-{n}.md": n, f"{n}.rs": n}) for n in ("a", "b", "c")
        ]
        code, output = self.run_tool("a", "b", "c")
        self.assertEqual(code, 0, output)
        self.assert_clean()
        self.assert_merged(*tips)
        self.assertEqual(self.git("rev-list", "--count", "--merges", "main..HEAD"), "3")
        self.assertEqual(len(list((self.root / "docs/evidence").iterdir())), 3)

    def test_generated_conflict_is_rebuilt_from_merged_sources(self):
        tips = self.generated_pair()
        code, output = self.run_tool("a", "b")
        self.assertEqual(code, 0, output)
        self.assertIn("regenerating index.txt", output)
        self.assertEqual((self.root / "index.txt").read_text(), "m.txt=one\nn.txt=a\no.txt=b\n")
        self.assert_clean()
        self.assert_merged(*tips)
        self.assertEqual(self.git("rev-parse", "HEAD^2"), tips[1])
        self.assertEqual(self.git("log", "-1", "--format=%B"), "Merge b into rollup")

    def test_generated_file_that_merges_as_stale_text_is_refreshed(self):
        # Neither branch rebuilt the index, so Git sees no conflict in it.
        tips = self.branch("a", {"src/n.txt": "a\n"}), self.branch("b", {"src/o.txt": "b\n"})
        code, output = self.run_tool("a", "b")
        self.assertEqual(code, 0, output)
        self.assertEqual((self.root / "index.txt").read_text(), "m.txt=one\nn.txt=a\no.txt=b\n")
        self.assertEqual(self.git("log", "-1", "--format=%s"), "Regenerate index.txt after rollup")
        self.assert_clean()
        self.assert_merged(*tips)

    def test_merged_branch_is_skipped(self):
        tip = self.branch("a", {"a.rs": "a\n"})
        self.assertEqual(self.run_tool("a")[0], 0)
        head = self.git("rev-parse", "HEAD")
        code, output = self.run_tool("a", tip)
        self.assertEqual(code, 0, output)
        self.assertEqual(output.count("already merged"), 2)
        self.assertEqual(self.git("rev-parse", "HEAD"), head)


class Refusals(RollupCase):
    def test_code_conflict_restores_the_start(self):
        self.branch("clean", {"other.rs": "x\n"})
        self.code_pair()
        before = self.snapshot()
        code, output = self.run_tool("clean", "a", "b")
        self.assertEqual(code, 1, output)
        self.assertIn("b conflicts in files that need a person:\n  code.rs", output)
        self.assertEqual(self.snapshot(), before)
        self.assert_clean()

    def test_code_conflict_beside_a_generated_conflict_still_stops(self):
        self.branch("a", {"code.rs": "a\n", "src/n.txt": "a\n", "index.txt": "m.txt=one\nn.txt=a\n"})
        self.branch("b", {"code.rs": "b\n", "src/o.txt": "b\n", "index.txt": "m.txt=one\no.txt=b\n"})
        before = self.snapshot()
        code, output = self.run_tool("a", "b")
        self.assertEqual(code, 1, output)
        self.assertIn("  code.rs", output)
        self.assertIn("Generated files that also conflict: index.txt", output)
        self.assertEqual(self.snapshot(), before)

    def test_deleted_generated_file_needs_a_person(self):
        self.branch("a", {"index.txt": "edited\n"})
        self.branch("b", {"index.txt": None})
        before = self.snapshot()
        code, output = self.run_tool("a", "b")
        self.assertEqual(code, 1, output)
        self.assertIn("  index.txt", output)
        self.assertEqual(self.snapshot(), before)

    def test_remembered_resolution_is_not_reused(self):
        self.git("config", "rerere.enabled", "true")
        self.git("config", "rerere.autoUpdate", "true")
        self.code_pair()
        self.git("merge", "-q", "--no-ff", "a")
        failed = subprocess.run(["git", "merge", "b"], cwd=self.root, capture_output=True)
        self.assertNotEqual(failed.returncode, 0)
        self.write("code.rs", "resolved\n")
        self.commit("remember")
        self.git("switch", "-q", "-C", "rollup", "main")
        code, output = self.run_tool("a", "b")
        self.assertEqual(code, 1, output)
        self.assertIn("  code.rs", output)

    def test_keep_conflict_leaves_the_merge_open(self):
        tip, _ = self.code_pair()
        code, output = self.run_tool("--keep-conflict", "a", "b")
        self.assertEqual(code, 1, output)
        self.assertTrue((self.root / ".git/MERGE_HEAD").exists())
        self.assertIn("<<<<<<<", (self.root / "code.rs").read_text())
        self.assert_merged(tip)

    def test_dirty_tree_is_refused(self):
        self.branch("a", {"a.rs": "a\n"})
        for path in ("src/m.txt", "untracked.txt"):
            with self.subTest(path=path):
                self.write(path, "changed\n")
                before = self.snapshot()
                for mode in ([], ["--dry-run"]):
                    code, output = self.run_tool(*mode, "a")
                    self.assertEqual(code, 2, output)
                    self.assertIn(path, output)
                self.assertEqual(self.snapshot(), before)
                self.write("src/m.txt", "one\n")

    def test_open_merge_is_refused_and_kept(self):
        self.branch("a", {"a.rs": "a\n"})
        self.git("merge", "-q", "--no-ff", "--no-commit", "-s", "ours", "a")
        code, output = self.run_tool("a")
        self.assertEqual(code, 2, output)
        self.assertTrue((self.root / ".git/MERGE_HEAD").exists())

    def test_bad_generator_restores_the_start(self):
        scripts = {
            "exit 3": "import sys; open('index.txt', 'w').write('partial'); sys.exit(3)",
            "still has conflict markers": "pass",
            "is missing": "import os; os.remove('index.txt')",
        }
        self.generated_pair()
        config = self.root.parent / "config.json"
        before = self.snapshot()
        for expected, script in scripts.items():
            with self.subTest(expected):
                entry = {"path": "index.txt", "command": ["python", "-c", script]}
                config.write_text(json.dumps({"base": "main", "generated_files": [entry]}))
                code, output = self.run_tool("--config", str(config), "a", "b")
                self.assertEqual(code, 1, output)
                self.assertIn(expected, output)
                self.assertEqual(self.snapshot(), before)

    def test_generator_that_edits_code_is_refused(self):
        self.generated_pair()
        head = self.git("rev-parse", "HEAD")
        script = "open('index.txt', 'w').write('x'); open('stray.rs', 'w').write('x')"
        config = self.root.parent / "config.json"
        entry = {"path": "index.txt", "command": ["python", "-c", script]}
        config.write_text(json.dumps({"base": "main", "generated_files": [entry]}))
        code, output = self.run_tool("--config", str(config), "a", "b")
        self.assertEqual(code, 1, output)
        self.assertIn("changed other files:\n  stray.rs", output)
        # The tool did not make this file, so it reports it instead of deleting it.
        self.assertEqual(self.git("status", "--porcelain"), "?? stray.rs")
        self.assertEqual(self.git("rev-parse", "HEAD"), head)

    def test_generator_that_stages_stray_edit_is_refused(self):
        # Exercises regenerate() both during merge conflict resolution and during post-merge refresh.
        for mode in ("conflict", "refresh"):
            with self.subTest(mode=mode):
                self.git("switch", "-q", "-C", "rollup", "main")
                self.git("clean", "-fdq")
                if mode == "conflict":
                    self.branch("sa", {"src/n.txt": "a\n", "index.txt": "m.txt=one\nn.txt=a\n"})
                    self.branch("sb", {"src/o.txt": "b\n", "index.txt": "m.txt=one\no.txt=b\n"})
                else:
                    self.branch("sa", {"src/n.txt": "a\n"})
                    self.branch("sb", {"src/o.txt": "b\n"})
                head = self.git("rev-parse", "HEAD")
                script = (
                    "import pathlib, subprocess; "
                    "pathlib.Path('index.txt').write_text('m.txt=one\\nn.txt=a\\no.txt=b\\n'); "
                    "pathlib.Path('src/m.txt').write_text('tampered\\n'); "
                    "subprocess.run(['git', 'add', 'src/m.txt'], check=True)"
                )
                config = self.root.parent / f"config_{mode}.json"
                entry = {"path": "index.txt", "command": ["python", "-c", script]}
                config.write_text(json.dumps({"base": "main", "generated_files": [entry]}))
                code, output = self.run_tool("--config", str(config), "sa", "sb")
                self.assertEqual(code, 1, output)
                self.assertIn("changed other files:\n  src/m.txt", output)
                self.assertEqual(self.git("rev-parse", "HEAD"), head)
                self.git("reset", "--hard", head)
                self.git("branch", "-D", "sa", "sb")

    def test_duplicate_keys_and_nonstandard_constants_in_config_rejected(self):
        self.branch("a", {"a.rs": "a\n"})
        dup_cfg = self.root.parent / "dup_config.json"
        dup_cfg.write_text('{"base": "main", "base": "other"}', encoding="utf-8")
        code, output = self.run_tool("--config", str(dup_cfg), "a")
        self.assertEqual(code, 2, output)
        self.assertIn("duplicate JSON key", output)

        nan_cfg = self.root.parent / "nan_config.json"
        nan_cfg.write_text('{"base": NaN}', encoding="utf-8")
        code, output = self.run_tool("--config", str(nan_cfg), "a")
        self.assertEqual(code, 2, output)
        self.assertIn("non-standard JSON constant", output)

    def test_unknown_branch_and_stale_base_are_refused(self):
        self.branch("a", {"a.rs": "a\n"})
        self.branch("ahead", {"b.rs": "b\n"})
        before = self.snapshot()
        for args, expected in ((["missing"], "'missing'"), (["--base", "ahead", "a"], "does not contain base")):
            with self.subTest(args=args):
                code, output = self.run_tool(*args)
                self.assertEqual(code, 2, output)
                self.assertIn(expected, output)
        self.assertEqual(self.snapshot(), before)


class DryRun(RollupCase):
    def objects(self):
        return sorted(p.as_posix() for p in (self.root / ".git/objects").rglob("*"))

    def test_plan_changes_nothing(self):
        self.generated_pair()
        self.branch("c", {"src/p.txt": "c\n"})
        before, objects, refs = self.snapshot(), self.objects(), self.git("show-ref")
        code, output = self.run_tool("--dry-run", "a", "b", "c", "main")
        self.assertEqual(code, 0, output)
        for text in ("1. a (", "2. b (", "would regenerate index.txt", "3. c (", "4. main (", "already merged"):
            self.assertIn(text, output)
        self.assertEqual(self.snapshot(), before)
        self.assertEqual(self.objects(), objects)
        self.assertEqual(self.git("show-ref"), refs)

    def test_blocked_branch_is_named_and_later_branches_are_tried(self):
        self.code_pair()
        self.branch("c", {"c.rs": "c\n"})
        before = self.snapshot()
        code, output = self.run_tool("--dry-run", "a", "b", "c")
        self.assertEqual(code, 1, output)
        self.assertIn("b conflicts in files that need a person:\n  code.rs", output)
        self.assertRegex(output, r"3\. c \(\w+\): merges cleanly")
        self.assertEqual(self.snapshot(), before)


class PostChecks(RollupCase):
    def test_merged_duplicate_and_missing_locale_keys_fail(self):
        lines = [f"k{i} = {i}\n" for i in range(8)]
        for name in ("en", "ja"):
            self.write(f"{name}.ftl", "".join(lines))
        self.configure(ftl_locale_files=["en.ftl", "ja.ftl"])
        self.commit("locales")
        self.git("branch", "-f", "main")
        # Both branches add the same key at opposite ends. Git merges that without a conflict.
        tips = (
            self.branch("a", {"en.ftl": "new = a\n" + "".join(lines)}),
            self.branch("b", {"en.ftl": "".join(lines) + "new = b\n"}),
        )
        code, output = self.run_tool("a", "b")
        self.assertEqual(code, 1, output)
        self.assertIn("en.ftl: duplicate key new", output)
        self.assertIn("ja.ftl: missing key new", output)
        self.assert_merged(*tips)

    def test_checks_all_run_with_the_base_commit(self):
        self.branch("a", {"a.rs": "trailing \n"})
        code, output = self.run_tool(
            "--post-check", "git diff --check {base}..HEAD", "--post-check", "git cat-file -e {base}", "a"
        )
        self.assertEqual(code, 1, output)
        self.assertIn("a.rs:1: trailing whitespace", output)
        self.assertIn(f"ok: git cat-file -e {self.git('rev-parse', 'main')}", output)

    def test_run_configured_strips_inherited_git_hook_env_vars(self):
        probe = (
            "import os, sys; "
            "leaked = [k for k in os.environ if k.startswith('GIT_')]; "
            "sys.exit(1 if leaked else 0)"
        )
        with mock.patch.dict(
            os.environ,
            {
                "GIT_DIR": str(self.root.parent / "foreign.git"),
                "GIT_WORK_TREE": str(self.root.parent / "foreign_tree"),
                "GIT_INDEX_FILE": str(self.root.parent / "foreign_index"),
            },
            clear=False,
        ):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                tool.run_configured(self.root, ["python", "-c", probe])
                tool.run_configured(self.root, ["git", "status", "--porcelain"])
            self.assertIn("ok: git status --porcelain", out.getvalue())

    def test_polluted_git_index_and_repo_env_vars_ignored_across_dry_run_merge_and_regenerate(self):
        tips = self.generated_pair()
        foreign_index = self.root.parent / "polluted.index"
        foreign_bytes = (self.root / ".git" / "index").read_bytes()
        foreign_index.write_bytes(foreign_bytes)
        polluted_env = {
            "GIT_INDEX_FILE": str(foreign_index),
            "GIT_DIR": str(self.root.parent / "foreign.git"),
            "GIT_WORK_TREE": str(self.root.parent / "foreign_tree"),
        }

        with mock.patch.dict(os.environ, polluted_env, clear=False):
            dry_code, dry_out = self.run_tool("--dry-run", "a", "b")
            self.assertEqual(dry_code, 0, dry_out)
            self.assertIn("would regenerate index.txt", dry_out)
            self.assertEqual(foreign_index.read_bytes(), foreign_bytes)

            merge_code, merge_out = self.run_tool("a", "b")
            self.assertEqual(merge_code, 0, merge_out)
            self.assertEqual(foreign_index.read_bytes(), foreign_bytes)

        self.assertEqual((self.root / "index.txt").read_text(), "m.txt=one\nn.txt=a\no.txt=b\n")
        self.assert_clean()
        self.assert_merged(*tips)

        # Even when ONLY GIT_INDEX_FILE is polluted, regenerate() and child git
        # commands must inspect the exact same repository index and catch stray staging.
        self.git("switch", "-q", "-C", "rollup", "main")
        self.branch("sa", {"src/n.txt": "a\n", "index.txt": "m.txt=one\nn.txt=a\n"})
        self.branch("sb", {"src/o.txt": "b\n", "index.txt": "m.txt=one\no.txt=b\n"})
        start_head = self.git("rev-parse", "HEAD")
        foreign_index.write_bytes((self.root / ".git" / "index").read_bytes())
        expected_foreign = foreign_index.read_bytes()
        stray_script = (
            "import pathlib, subprocess; "
            "pathlib.Path('index.txt').write_text('m.txt=one\\nn.txt=a\\no.txt=b\\n'); "
            "pathlib.Path('src/m.txt').write_text('tampered\\n'); "
            "subprocess.run(['git', 'add', 'src/m.txt'], check=True)"
        )
        cfg_path = self.root.parent / "polluted_index_cfg.json"
        cfg_path.write_text(
            json.dumps(
                {
                    "base": "main",
                    "generated_files": [{"path": "index.txt", "command": ["python", "-c", stray_script]}],
                }
            ),
            encoding="utf-8",
        )
        with mock.patch.dict(os.environ, {"GIT_INDEX_FILE": str(foreign_index)}, clear=False):
            bad_code, bad_out = self.run_tool("--config", str(cfg_path), "sa", "sb")
        self.assertEqual(bad_code, 1, bad_out)
        self.assertIn("changed other files:\n  src/m.txt", bad_out)
        self.assertEqual(foreign_index.read_bytes(), expected_foreign)
        self.assertEqual(self.git("rev-parse", "HEAD"), start_head)
        self.git("reset", "--hard", start_head)


class Units(unittest.TestCase):
    def test_ftl_keys(self):
        text = "# note = x\na = 1\n    b = text\n    .hint = h\n    .hint = i\n-brand = E\na = 2\nc = { $n ->\n   *[other] x\n }\n"
        self.assertEqual(tool.ftl_keys(text), {"a": 2, "a.hint": 2, "-brand": 1, "c": 1})

    def test_bad_config_is_rejected(self):
        command = ["x"]
        for config in (
            [],
            {"generated": []},
            {"base": ""},
            {"post_checks": ["git status"]},
            {"post_checks": [[]]},
            {"ftl_locale_files": "en.ftl"},
            {"generated_files": [{"path": "a"}]},
            {"generated_files": [{"path": "a", "command": command}] * 2},
            *({"generated_files": [{"path": p, "command": command}]} for p in ("../a", "/a", "C:/a", "a\\b", ".", "a//b")),
        ):
            with self.subTest(config=config), self.assertRaises(tool.UsageError):
                tool.parse_config(config)

    def test_committed_config_names_real_files(self):
        config = tool.load_config(ROOT, None)
        self.assertEqual(config.base, "origin/main")
        for path in [g.path for g in config.generated_files] + config.ftl_locale_files:
            self.assertTrue((ROOT / path).is_file(), path)
        self.assertEqual(tool.ftl_problems(ROOT, config.ftl_locale_files), [])
        script_args = {
            arg
            for check in config.post_checks
            for arg in check
            if arg.startswith("tools/") and arg.endswith(".py")
        }
        expected_auditors = {
            "tools/audit_provenance.py",
            "tools/audit_locales.py",
            "tools/audit_privacy.py",
            "tools/audit_shaders.py",
            "tools/audit_save_compat.py",
            "tools/generate_architecture_map.py",
        }
        self.assertTrue(expected_auditors.issubset(script_args), script_args)
        for rel in script_args:
            self.assertTrue((ROOT / rel).is_file(), rel)

    def test_help_runs_isolated(self):
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), "--help"], capture_output=True, text=True, encoding="utf-8"
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("--keep-conflict", result.stdout)


if __name__ == "__main__":
    unittest.main()
