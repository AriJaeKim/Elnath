"""Exercise the hygiene tool only in disposable directories and real temporary Git repos."""

from contextlib import ExitStack, redirect_stdout
import io
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import build_hygiene as hygiene  # noqa: E402


def age(path, hours=72):
    when = time.time() - hours * 3600
    os.utime(path, (when, when))


def file(path, size=1, hours=0):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"x" * size)
    if hours:
        age(path, hours)
    return path


def junction(path, destination):
    if os.name == "nt":
        import _winapi
        _winapi.CreateJunction(str(destination), str(path))
    else:
        path.symlink_to(destination, target_is_directory=True)
    return path


class Sandbox(unittest.TestCase):
    def setUp(self):
        env = mock.patch.dict(os.environ)
        env.start()
        self.addCleanup(env.stop)
        os.environ.pop("CARGO_TARGET_DIR", None)
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.root = self.base / "project"
        self.root.mkdir()
        self.target = self.root / "target"

    def sweep(self, *args):
        report = hygiene.sweep(self.root, hygiene.parse_args(args))
        self.assertEqual(report["errors"], [])
        return report


class Worktrees(Sandbox):
    def setUp(self):
        super().setUp()
        processes = mock.patch.object(hygiene, "process_paths", return_value=[])
        self.processes = processes.start()
        self.addCleanup(processes.stop)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "commit.gpgSign", "false")
        self.git("config", "core.hooksPath", str(self.root / ".git/hooks"))
        (self.root / ".gitignore").write_text("/target/\n*.save\n")
        file(self.root / "tracked")
        self.git("add", ".")
        self.git("commit", "-qm", "base")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def git(self, *args):
        return hygiene.git(self.root, *args).strip()

    def checkout(self, name, detached=False):
        path = self.base / name
        branch = ["--detach"] if detached else ["-b", path.name]
        self.git("worktree", "add", "-q", *branch, str(path), "HEAD")
        return path

    def clean(self, *args):
        return self.sweep("clean-worktrees", "--min-age-minutes", "0", "--include-empty-branches", *args)

    def test_merged_age_dry_run_and_optional_branch_pruning(self):
        path = self.checkout("agent-merged")
        self.git("-C", str(path), "branch", "-m", "w12/merged")
        self.git("branch", "personal")
        self.assertFalse(self.sweep("clean-worktrees", "--dry-run")["removed_worktrees"])
        before = self.git("worktree", "list")
        preview = self.clean("--dry-run", "--prune-merged-branches")
        self.assertEqual(preview["removed_worktrees"], [str(path)])
        self.assertEqual(before, self.git("worktree", "list"))
        self.assertTrue(path.exists())
        self.assertFalse(self.target.exists())
        result = self.clean("--prune-merged-branches")
        self.assertEqual(result["removed_branches"], ["w12/merged"])
        self.assertFalse(path.exists())
        self.assertEqual(self.git("branch", "--format=%(refname:short)"), "main\npersonal")
        self.assertTrue((self.root / "tracked").exists())

    def test_refused_branch_does_not_stop_pruning(self):
        for name in ("t3/first", "t3/second"):
            self.git("branch", name)
        original = hygiene.git

        def refuse(root, *args):
            if args == ("branch", "-d", "--", "t3/first"):
                raise OSError("Git refused deletion")
            return original(root, *args)

        args = hygiene.parse_args(["clean-worktrees", "--include-empty-branches", "--prune-merged-branches"])
        with mock.patch.object(hygiene, "git", side_effect=refuse):
            result = hygiene.sweep(self.root, args)
        self.assertEqual(result["errors"], ["t3/first: Git refused deletion"])
        self.assertEqual(result["removed_branches"], ["t3/second"])
        self.assertEqual(self.git("branch", "--list", "t3/*"), "t3/first")

    def test_unmerged_branch_and_old_detached(self):
        path = self.checkout("agent-pending")
        self.git("-C", str(path), "commit", "--allow-empty", "-qm", "pending")
        detached = self.checkout("agent-detached", detached=True)
        self.git("-C", str(detached), "checkout", "--detach", path.name)
        self.assertFalse(self.clean()["removed_worktrees"])
        self.assertFalse(self.clean("--orphan-age-hours", "0")["removed_worktrees"])
        self.assertTrue(detached.exists())
        self.assertTrue(path.exists())

    def test_detached_only_commit_survives_real_orphan_age(self):
        path = self.checkout("agent-unpublished", detached=True)
        self.git("-C", str(path), "commit", "--allow-empty", "-qm", "only here")
        head = self.git("-C", str(path), "rev-parse", "HEAD")
        self.assertFalse(self.git("for-each-ref", "--contains", head))
        admin = Path(self.git("-C", str(path), "rev-parse", "--absolute-git-dir"))
        for entry in (path, path / ".git", admin, admin / "HEAD", admin / "index", admin / "logs/HEAD"):
            age(entry)
        self.assertFalse(self.sweep("clean-worktrees", "--force-dirty")["removed_worktrees"])
        self.assertEqual(self.git("-C", str(path), "rev-parse", "HEAD"), head)

    def test_orphan_branch_needs_its_own_grace_period(self):
        path = self.checkout("agent-orphan")
        self.git("-C", str(path), "switch", "--orphan", "unborn")
        self.assertFalse(self.clean()["removed_worktrees"])
        self.assertEqual(self.clean("--orphan-age-hours", "0")["removed_worktrees"], [str(path)])

    def test_dirty_and_ignored_data(self):
        path = self.checkout("agent-changes")
        file(path / "tracked", 7)
        self.assertFalse(self.clean()["removed_worktrees"])
        self.git("-C", str(path), "restore", "tracked")
        file(path / "personal.save")
        self.assertFalse(self.clean()["removed_worktrees"])
        file(path / "untracked")
        self.assertEqual(self.clean("--force-dirty")["removed_worktrees"], [str(path)])

    def test_main_cwd_and_protected_paths_even_when_forced(self):
        self.root = self.root.rename(self.base / "agent-main")
        current = self.checkout("agent-busy")
        other = self.checkout("agent-other")
        for name in ("elnath-gpu-qa", "yura-medium-firm", "agent-keep", "Documents/Ariex/agent-a"):
            self.checkout(name)
        for name in ("Ariex", "HeavyPlayToys", "asdf", "Other"):
            self.assertTrue(hygiene.protected(self.base / "Documents" / name / "child", set()))
        with mock.patch.object(Path, "cwd", return_value=other / "src"):
            result = hygiene.sweep(current, hygiene.parse_args([
                "clean-worktrees", "--extra-roots", str(self.base), "--min-age-minutes", "0",
                "--protect", "agent-keep", "--force-dirty", "--include-empty-branches",
            ]))
        self.assertEqual(result["errors"], [])
        self.assertFalse(result["removed_worktrees"])
        self.assertEqual(len(list(hygiene.worktrees(current))), 7)

    def test_extra_root_only_admits_registered_checkouts(self):
        path = self.checkout("pool/worker")
        outside = file(path.parent / "misc/important")
        self.assertFalse(self.clean()["removed_worktrees"])
        self.assertEqual(self.clean("--extra-roots", str(path.parent))["removed_worktrees"], [str(path)])
        self.assertTrue(outside.exists())

    def test_git_index_and_cargo_locks(self):
        path = self.checkout("agent-locked")
        admin = Path(self.git("-C", str(path), "rev-parse", "--absolute-git-dir"))
        index_lock = file(admin / "index.lock")
        self.assertFalse(self.clean("--force-dirty")["removed_worktrees"])
        index_lock.unlink()
        cargo = file(path / "target/.cargo-lock")
        self.assertFalse(self.clean("--force-dirty")["removed_worktrees"])
        cargo.unlink()
        self.git("worktree", "lock", str(path))
        self.assertFalse(self.clean("--force-dirty")["removed_worktrees"])

    def test_worktree_junction_does_not_delete_destination(self):
        path = self.checkout("agent-with-link")
        marker = file(self.base / "outside/important")
        (path / "target").mkdir()
        junction(path / "target/link", marker.parent)
        self.assertFalse(self.clean()["removed_worktrees"])
        self.assertTrue(path.exists())
        self.assertEqual(marker.read_bytes(), b"x")

    def test_all_worktrees_cache_and_combined_json(self):
        path = self.checkout("agent-cache")
        stale = file(path / "target/debug/deps/example", hours=72)
        self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertTrue(stale.exists())
        self.sweep("clean-rust-cache", "--all-worktrees", "--force-age-evict")
        self.assertFalse(stale.exists())
        local = file(self.target / "debug/deps/example", hours=72)
        with mock.patch.object(hygiene, "ROOT", self.root), redirect_stdout(io.StringIO()) as out:
            self.assertEqual(hygiene.main(["self-heal", "--json", "--dry-run", "--min-age-minutes", "0",
                                           "--include-empty-branches", "--force-age-evict"]), 0)
        report = json.loads(out.getvalue())
        self.assertEqual(report["removed_worktrees"], [str(path)])
        self.assertEqual(report["removed_artifacts"], 1)
        self.assertTrue(local.exists() and path.exists())

    def test_hooks_preserve_existing_shell_and_are_idempotent(self):
        hooks = self.root / ".git/hooks"
        existing = hooks / "post-merge"
        original = b"echo original\nexit 3\n"
        existing.write_bytes(b"#!/bin/sh\n" + original)
        existing.chmod(0o755)
        with redirect_stdout(io.StringIO()) as output:
            hygiene.install_hooks(self.root)
            first = existing.read_bytes()
            hygiene.install_hooks(self.root)
        self.assertIn("watch --interval-minutes", output.getvalue())
        self.assertEqual(existing.read_bytes(), first)
        self.assertTrue(first.endswith(original))
        self.assertFalse((hooks / "post-checkout").exists())
        self.assertEqual(first.count(hygiene.BEGIN), 1)
        self.assertEqual(first.count(hygiene.END), 1)
        for executable in ("python3", "python"):
            self.assertIn(f"command -v {executable}".encode(), first)
            self.assertIn(f"{executable} -I -B tools/build_hygiene.py post-build".encode(), first)

    def test_default_preserves_empty_even_after_main_advances(self):
        path = self.checkout("agent-new")
        for _ in range(2):
            report = self.sweep("clean-worktrees", "--min-age-minutes", "0")
            self.assertEqual(report["removed_worktrees"], [])
            self.git("commit", "--allow-empty", "-qm", "advance")
            self.git("update-ref", hygiene.BASE, "HEAD")
        self.assertTrue(path.exists())

    def test_fast_forward_alone_is_not_branch_work(self):
        path = self.checkout("agent-follow")
        self.git("commit", "--allow-empty", "-qm", "first advance")
        self.git("update-ref", hygiene.BASE, "HEAD")
        self.git("-C", str(path), "merge", "--ff-only", "origin/main")
        self.assertIn(": Fast-forward", self.git("reflog", "show", "--format=%gs", path.name))
        self.git("commit", "--allow-empty", "-qm", "second advance")
        self.git("update-ref", hygiene.BASE, "HEAD")
        self.assertFalse(self.sweep("clean-worktrees", "--min-age-minutes", "0")["removed_worktrees"])
        self.assertTrue(path.exists())

    def test_default_accepts_inactive_merged_commit(self):
        path = self.checkout("agent-done")
        self.git("-C", str(path), "commit", "--allow-empty", "-qm", "work")
        self.git("merge", "--ff-only", path.name)
        self.git("commit", "--allow-empty", "-qm", "advance")
        self.git("update-ref", hygiene.BASE, "HEAD")
        result = self.sweep("clean-worktrees", "--min-age-minutes", "0")
        self.assertEqual(result["removed_worktrees"], [str(path)])

    def test_detached_needs_age_no_process_and_no_admin_state(self):
        path = self.checkout("agent-paused", detached=True)
        admin = Path(self.git("-C", str(path), "rev-parse", "--absolute-git-dir"))
        self.assertFalse(self.clean()["removed_worktrees"])
        for marker in hygiene.GIT_STATE:
            with self.subTest(marker=marker):
                state = admin / marker
                if marker in ("rebase-apply", "rebase-merge", "sequencer"):
                    state.mkdir()
                else:
                    file(state)
                self.assertFalse(self.clean("--orphan-age-hours", "0", "--force-dirty")["removed_worktrees"])
                state.rmdir() if state.is_dir() else state.unlink()
        self.processes.return_value = [str(path / "target/tool")]
        self.assertFalse(self.clean("--orphan-age-hours", "0")["removed_worktrees"])
        self.processes.return_value = []
        self.assertEqual(self.clean("--orphan-age-hours", "0")["removed_worktrees"], [str(path)])

    def test_unavailable_registrations_are_never_pruned(self):
        self.git("config", "gc.worktreePruneExpire", "now")
        for name in ("agent-absent", "elnath-gpu-qa", "personal"):
            self.checkout(name).rename(self.base / ("moved-" + name))
        before = self.git("worktree", "list", "--porcelain")
        self.assertIn("prunable", before)
        self.clean("--force-dirty")
        self.assertEqual(self.git("worktree", "list", "--porcelain"), before)

    def test_smoke_and_online_captures_require_force_dirty(self):
        paths = [self.checkout("agent-" + name) for name in ("smoke", "online")]
        captures = [file(path / "target" / path.name.removeprefix("agent-") / "frame.png")
                    for path in paths]
        self.assertFalse(self.clean()["removed_worktrees"])
        self.assertTrue(all(capture.exists() for capture in captures))
        self.assertCountEqual(self.clean("--force-dirty")["removed_worktrees"], list(map(str, paths)))

    def test_qa_and_forwarded_caller(self):
        path = self.checkout("agent-captures")
        for name in hygiene.QA_DIRS:
            capture = file(path / "target" / name / "capture.png")
            self.assertFalse(self.clean()["removed_worktrees"])
            capture.unlink()
            capture.parent.rmdir()
        alias = junction(self.base / "caller", path)
        try:
            with (mock.patch.object(Path, "cwd", return_value=alias),
                  mock.patch.object(subprocess, "Popen") as spawn,
                  mock.patch.dict(os.environ, {"ELNATH_NO_BUILD_HYGIENE": "0"})):
                hygiene.trigger_post_build(self.root)
            command = spawn.call_args.args[0]
            args = hygiene.parse_args(command[command.index("self-heal"):])
            self.assertEqual(args.protect_path, [alias, path])
            args.min_age_minutes = 0
            args.include_empty_branches = True
            self.assertFalse(hygiene.sweep(self.root, args)["removed_worktrees"])
        finally:
            alias.rmdir() if os.name == "nt" else alias.unlink()
        file(path / "target/qa/image")
        self.assertEqual(self.clean("--force-dirty")["removed_worktrees"], [str(path)])

    def test_detached_worker_runs_from_copied_tool(self):
        (self.root / "tools").mkdir()
        shutil.copyfile(hygiene.__file__, self.root / "tools/build_hygiene.py")
        stale = file(self.target / "debug/deps/stale", hours=72)
        popen = subprocess.Popen
        started = []

        def start(*args, **kwargs):
            process = popen(*args, **kwargs)
            started.append(process)
            return process

        with (mock.patch.dict(os.environ, {"ELNATH_NO_BUILD_HYGIENE": "0"}),
              mock.patch.object(subprocess, "Popen", side_effect=start)):
            hygiene.trigger_post_build(self.root)
            self.assertEqual(started[0].wait(timeout=30), 0)
        log = json.loads((self.target / ".build_hygiene.log").read_text())
        self.assertEqual(log["errors"], [])
        self.assertEqual(log["removed_artifacts"], 0)
        self.assertTrue(stale.exists())

    def test_all_worktrees_respects_linked_worker(self):
        path = self.checkout("agent-cache-busy")
        old = file(path / "target/debug/deps/old", hours=72)
        with ExitStack() as handles:
            self.assertTrue(hygiene.acquire_worker(path / "target", handles))
            self.sweep("clean-rust-cache", "--all-worktrees", "--force-age-evict")
            self.assertTrue(old.exists())

    def test_paused_linked_cache_and_new_worktree_lock(self):
        path = self.checkout("agent-qa")
        old = file(path / "target/debug/deps/old", hours=72)
        admin = Path(self.git("-C", str(path), "rev-parse", "--absolute-git-dir"))
        marker = file(admin / "MERGE_HEAD")
        self.sweep("clean-rust-cache", "--all-worktrees", "--force-age-evict")
        self.assertTrue(old.exists())
        marker.unlink()

        def concurrent():
            file(path / "target/triple/new/.cargo-lock")
            return []

        self.processes.side_effect = concurrent
        self.assertFalse(self.clean()["removed_worktrees"])
        self.assertTrue(old.exists())

    def test_cargo_starts_during_final_eligibility_check(self):
        path = self.checkout("agent-final")
        original = hygiene.eligible
        checks = []

        def start_after_git(*args):
            result = original(*args)
            checks.append(bool(result))
            if len(checks) == 2:
                file(path / "target/new-profile/.cargo-lock")
            return result

        with mock.patch.object(hygiene, "eligible", side_effect=start_after_git):
            self.assertFalse(self.clean()["removed_worktrees"])
        self.assertEqual(checks, [True, True])
        self.assertTrue(path.exists())

    def test_worktree_lock_held_through_git_remove(self):
        path = self.checkout("agent-remove")
        lock = file(path / "target/triple/qa/.cargo-build-lock", hours=72)
        original = hygiene.git
        checked = []

        def verify(root, *args):
            if args[:2] == ("worktree", "remove"):
                with ExitStack() as other:
                    checked.append(hygiene.lock_busy(lock, other, time.time()))
            return original(root, *args)

        with mock.patch.object(hygiene, "git", side_effect=verify):
            self.assertEqual(self.clean()["removed_worktrees"], [str(path)])
        self.assertEqual(checked, [True])

    def test_configured_branch_namespace_and_changed_sha(self):
        for name in ("team/keep", "team/remove", "rollup/keep", "personal"):
            self.git("branch", name)
        original = hygiene.git

        def moved(root, *args):
            if args == ("rev-parse", "--verify", "refs/heads/team/keep"):
                return "a" * 40
            return original(root, *args)

        with mock.patch.object(hygiene, "git", side_effect=moved):
            result = self.clean("--prune-merged-branches", "--branch-prefix", "team/")
        self.assertEqual(result["removed_branches"], ["team/remove"])
        for name in ("team/keep", "rollup/keep", "personal"):
            self.git("show-ref", "--verify", "refs/heads/" + name)

    def test_contiguous_agent_root_and_extra_normalization(self):
        self.assertFalse(hygiene.agent_path(self.base / ".t3/misc/worktrees/x", []))
        self.assertTrue(hygiene.agent_path(self.base / ".t3/worktrees/x", []))
        args = hygiene.parse_args(["clean-worktrees", "--extra-roots", str(self.base / "p/../pool")])
        self.assertEqual(args.extra_roots, [self.base / "pool"])

    def test_hook_refuses_external_and_disabled(self):
        hooks = self.root / ".git/hooks"
        self.git("config", "core.hooksPath", str(self.base / "shared"))
        with self.assertRaises(OSError):
            hygiene.install_hooks(self.root)
        self.assertFalse((self.base / "shared").exists())
        self.git("config", "core.hooksPath", str(hooks))
        disabled = hooks / "post-merge"
        original = b"echo disabled\n" if os.name == "nt" else b"#!/bin/sh\necho disabled\n"
        disabled.write_bytes(original)
        disabled.chmod(0o644)
        with self.assertRaises(OSError):
            hygiene.install_hooks(self.root)
        self.assertEqual(disabled.read_bytes(), original)

    def test_install_executes_only_post_merge(self):
        (self.root / "tools").mkdir()
        (self.root / "tools/build_hygiene.py").write_text(
            "from pathlib import Path\nimport sys\n"
            "Path('invoked').write_text(' '.join(sys.argv[1:]))\n")
        scripts = self.root / "bin"
        scripts.mkdir()
        for name, body in (("python3", 'echo "$*" > probe\nexit 1'),
                           ("python", f'exec {shlex.quote(Path(sys.executable).as_posix())} "$@"')):
            script = scripts / name
            script.write_text("#!/bin/sh\n" + body + "\n", newline="\n")
            script.chmod(0o755)
        with redirect_stdout(io.StringIO()):
            hygiene.install_hooks(self.root)
        with mock.patch.dict(os.environ, {"PATH": str(scripts) + os.pathsep + os.environ["PATH"],
                                          "ELNATH_NO_BUILD_HYGIENE": "0"}):
            self.assertEqual(self.git("hook", "run", "post-merge"), "")
        self.assertEqual((self.root / "probe").read_text().strip(), "-c import sys")
        self.assertEqual((self.root / "invoked").read_text(), "post-build")
        self.assertFalse((self.root / ".git/hooks/post-checkout").exists())

    def test_refuses_non_shell_hook(self):
        existing = self.root / ".git/hooks/post-merge"
        original = b"#!/usr/bin/python3\nprint(1)\n"
        existing.write_bytes(original)
        existing.chmod(0o755)
        with self.assertRaises(OSError):
            hygiene.install_hooks(self.root)
        self.assertEqual(existing.read_bytes(), original)
        self.assertFalse((existing.parent / "post-checkout").exists())


class RustCache(Sandbox):
    def test_full_scans_are_bounded_across_many_evictions(self):
        for index in range(130):
            file(self.target / "debug/deps" / str(index), hours=72)
        with (mock.patch.object(time, "monotonic", return_value=0),
              mock.patch.object(hygiene, "lock_snapshot", wraps=hygiene.lock_snapshot) as scans):
            result = self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertEqual(result["removed_artifacts"], 130)
        self.assertEqual(scans.call_count, 1)

    def test_periodic_scan_detects_new_lock_in_unrelated_profile(self):
        other = self.target / "triple/custom"
        other.mkdir(parents=True)
        first = file(self.target / "debug/deps/a", hours=80)
        second = file(self.target / "debug/deps/b", hours=72)
        evict = hygiene.evict

        def concurrent(*args):
            evict(*args)
            file(other / ".cargo-lock")
            clock.return_value += 5

        with (mock.patch.object(time, "monotonic", return_value=0) as clock,
              mock.patch.object(hygiene, "evict", side_effect=concurrent)):
            result = self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertFalse(first.exists())
        self.assertTrue(second.exists())
        self.assertFalse(result["budget_exceeded"])

    def test_budget_releases_locks_and_next_sweep_resumes(self):
        lock = file(self.target / "debug/.cargo-lock", hours=72)
        first = file(self.target / "debug/deps/a", hours=80)
        second = file(self.target / "debug/deps/b", hours=72)
        evict = hygiene.evict

        def advance(*args):
            evict(*args)
            clock.return_value += 1

        with (mock.patch.object(time, "monotonic", return_value=0) as clock,
              mock.patch.object(hygiene, "evict", side_effect=advance)):
            result = self.sweep("clean-rust-cache", "--force-age-evict", "--max-sweep-seconds", "1")
        self.assertTrue(result["budget_exceeded"])
        self.assertEqual(result["removed_artifacts"], 1)
        self.assertFalse(first.exists())
        self.assertTrue(second.exists())
        self.assertEqual(json.loads((self.target / ".build_hygiene.log").read_text()), result)
        with ExitStack() as handles:
            self.assertFalse(hygiene.lock_busy(lock, handles, time.time()))
        self.assertFalse(self.sweep("clean-rust-cache", "--force-age-evict")["budget_exceeded"])
        self.assertFalse(second.exists())

    def test_build_markers_removed_before_partial_failure_in_out(self):
        package = self.target / "debug/build/lib-a0123456789bcdef"
        generated = file(package / "out/generated", hours=72)
        markers = [file(package / name, hours=72) for name in ("output", "root-output")]
        age(generated.parent)
        age(package)
        original = Path.unlink

        def fail(path):
            if path == generated:
                raise OSError("busy generated file")
            original(path)

        with mock.patch.object(Path, "unlink", fail):
            result = hygiene.sweep(self.root, hygiene.parse_args(["clean-rust-cache", "--force-age-evict"]))
        self.assertEqual(result["errors"], ["busy generated file"])
        self.assertTrue(generated.exists())
        self.assertFalse(any(marker.exists() for marker in markers))

    def test_split_layout_build_markers_removed_before_partial_failure_in_out(self):
        package = self.target / "debug/build/lib/a0123456789bcdef"
        generated = file(package / "out/generated", hours=72)
        run_root_output = file(package / "run/root-output", hours=72)
        run_stdout = file(package / "run/stdout", hours=72)
        run_stderr = file(package / "run/stderr", hours=72)
        fp_dep = file(package / "fingerprint/dep-build-script", hours=72)
        fp_stamp = file(package / "fingerprint/invoked.timestamp", hours=72)
        for directory in (
            generated.parent,
            run_root_output.parent,
            fp_dep.parent,
            package,
            package.parent,
        ):
            age(directory)
        original = Path.unlink
        unlinked = []

        def fail(path):
            unlinked.append(path)
            if path == generated:
                raise OSError("busy split generated file")
            original(path)

        with mock.patch.object(Path, "unlink", fail):
            result = hygiene.sweep(self.root, hygiene.parse_args(["clean-rust-cache", "--force-age-evict"]))
        self.assertEqual(result["errors"], ["busy split generated file"])
        self.assertTrue(generated.exists())
        self.assertFalse(run_root_output.exists())
        self.assertFalse(run_stdout.exists())
        self.assertFalse(run_stderr.exists())
        self.assertFalse((package / "run").exists())
        self.assertFalse(fp_dep.exists())
        self.assertFalse(fp_stamp.exists())
        self.assertFalse((package / "fingerprint").exists())
        self.assertEqual(unlinked[:2], [run_root_output, run_stdout])
        for marker in (run_root_output, run_stdout, fp_dep, fp_stamp):
            self.assertLess(unlinked.index(marker), unlinked.index(generated))

    def test_no_pressure_no_expiry_and_split_build_layout(self):
        build = self.target / "debug/build"
        classic = file(build / "lib-a0123456789bcdef/out/o", size=40, hours=90)
        split_dir = build / "package/0123456789abcdef"
        split = file(split_dir / "out/o", size=10, hours=72)
        for extra in ("run/root-output", "run/stdout", "run/stderr", "fingerprint/run-build-script"):
            file(split_dir / extra, size=10, hours=72)
        for folder in (split_dir / "run", split_dir / "fingerprint", split_dir / "out", split_dir, split_dir.parent):
            age(folder, 72)
        age(classic.parent, 90)
        age(classic.parent.parent, 90)
        hot = file(build / "package/abcdef0123456789/out/o", size=40)
        self.assertEqual(self.sweep("clean-rust-cache")["removed_artifacts"], 0)
        report = self.sweep("clean-rust-cache", "--cache-max-gb", str(100 / hygiene.GIB))
        self.assertEqual(report["removed_artifacts"], 2)
        self.assertFalse(split.parent.parent.exists() or classic.parent.parent.exists())
        self.assertTrue(hot.exists() and (build / "package").exists())

    def test_external_target_lock_is_checked_but_never_evicted(self):
        old = file(self.target / "debug/deps/old", hours=72)
        custom = self.base / "cargo"
        other = file(custom / "debug/deps/other", hours=72)
        lock = file(custom / "triple/qa/.cargo-artifact-lock", hours=72)
        os.environ["CARGO_TARGET_DIR"] = str(custom)
        with ExitStack() as handles:
            self.assertFalse(hygiene.lock_busy(lock, handles, time.time()))
            self.sweep("clean-rust-cache", "--force-age-evict")
            self.assertTrue(old.exists())
        self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertFalse(old.exists())
        self.assertTrue(other.exists())

    def test_resolved_cwd_and_protect_path(self):
        old = file(self.target / "debug/deps/old", hours=72)
        alias = junction(self.base / "alias", old.parent)
        with mock.patch.object(Path, "cwd", return_value=alias):
            self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertTrue(old.exists())
        self.sweep("clean-rust-cache", "--force-age-evict", "--protect-path", str(old.parent))
        self.assertTrue(old.exists())

    def test_detects_replaced_or_touched_artifact_and_new_link(self):
        old = file(self.target / "debug/deps/old", hours=72)
        external = file(self.base / "external/saved")
        inventory = hygiene.cache_inventory

        def change(target, names):
            result = inventory(target, names)
            action()
            return result

        def replace():
            other = file(old.with_suffix(".tmp"))
            os.utime(other, ns=(old.stat().st_atime_ns, old.stat().st_mtime_ns))
            other.replace(old)

        for action in (replace, old.touch, lambda: junction(self.target / "late", external.parent)):
            age(old)
            with mock.patch.object(hygiene, "cache_inventory", side_effect=change):
                self.sweep("clean-rust-cache", "--force-age-evict")
            self.assertTrue(old.exists() and external.exists())

    def test_existing_lock_held_and_new_lock_aborts_next_eviction(self):
        lock = file(self.target / "qa/.cargo-build-lock", hours=72)
        first = file(self.target / "debug/deps/a", hours=80)
        second = file(self.target / "debug/deps/b", hours=72)
        evict = hygiene.evict

        def concurrent(*args):
            with ExitStack() as other:
                self.assertTrue(hygiene.lock_busy(lock, other, time.time()))
            evict(*args)
            file(self.target / "triple/new/.cargo-artifact-lock")

        with mock.patch.object(hygiene, "evict", side_effect=concurrent):
            self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertFalse(first.exists())
        self.assertTrue(second.exists())

    def test_age_preview_and_manifests(self):
        old = [file(self.target / profile / bucket / "old", 5, 72)
               for profile in hygiene.PROFILES for bucket in hygiene.BUCKETS]
        keep = [file(self.target / "debug/build/a/Cargo.toml", hours=72),
                file(self.target / "release/deps/Cargo.lock", hours=72),
                file(self.root / "debug/deps/external", hours=72),
                file(self.target / "debug/example.exe", hours=72),
                file(self.target / "release/incremental/new"),
                file(self.target / "debug/build/live/object")]
        age(keep[0].parent)
        age(keep[-1].parent)
        preview = self.sweep("clean-rust-cache", "--dry-run", "--force-age-evict")
        self.assertEqual(preview["reclaimed_bytes"], 60)
        self.assertTrue(all(p.exists() for p in old))
        result = self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertEqual(result["removed_artifacts"], 12)
        self.assertFalse(any(p.exists() for p in old))
        self.assertTrue(all(p.exists() for p in keep))

    def test_cap_prefers_oldest_and_preserves_hot(self):
        debug = self.target / "debug"
        inc = file(debug / "incremental/newer", 20, 1)
        oldest = file(debug / "deps/oldest", 20, 4)
        build = file(debug / "build/older", 20, 3)
        hot = file(debug / "deps/new", 50)
        self.sweep("clean-rust-cache", "--cache-max-gb", str(100 / hygiene.GIB))
        self.assertFalse(build.exists() or oldest.exists())
        self.assertTrue(inc.exists() and hot.exists())
        self.sweep("clean-rust-cache", "--cache-max-gb", "0")
        self.assertFalse(inc.exists())
        self.assertTrue(hot.exists())

    def test_locks_recent_and_held_even_when_old(self):
        old = file(self.target / "debug/deps/old", hours=72)
        for rel in (".cargo-lock", "qa/.cargo-build-lock", "triple/custom/.cargo-artifact-lock"):
            lock = file(self.target / rel)
            self.sweep("clean-rust-cache", "--force-age-evict")
            self.assertTrue(old.exists())
            age(lock)
            with ExitStack() as handles:
                self.assertFalse(hygiene.lock_busy(lock, handles, time.time()))
                self.sweep("clean-rust-cache", "--force-age-evict")
                self.assertTrue(old.exists())
            lock.unlink()
        self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertFalse(old.exists())

    def test_cargo_starts_during_inventory(self):
        old = file(self.target / "debug/deps/old", hours=72)
        inventory = hygiene.cache_inventory

        def start_cargo(target, names):
            result = inventory(target, names)
            file(target / "debug/.cargo-lock")
            return result

        with mock.patch.object(hygiene, "cache_inventory", side_effect=start_cargo):
            self.sweep("clean-rust-cache", "--force-age-evict")
        self.assertTrue(old.exists())

    def test_junctions_at_entry_and_bucket(self):
        external = file(self.base / "elsewhere/file", hours=72)
        deps = self.target / "debug/deps"
        deps.mkdir(parents=True)
        link = junction(deps / "linked", external.parent)
        bucket = junction(deps.parent / "build", external.parent)
        self.sweep("clean-rust-cache", "--cache-max-age-hours", "0", "--force-age-evict")
        self.assertTrue(link.exists())
        self.assertTrue(bucket.exists())
        self.assertEqual(external.read_bytes(), b"x")

    def test_junction_target_is_never_swept_or_logged_to(self):
        external = file(self.base / "elsewhere/debug/deps/old", hours=72)
        junction(self.target, self.base / "elsewhere")
        self.sweep("clean-rust-cache", "--force-age-evict")
        hygiene.trigger_post_build(self.root)
        self.assertTrue(external.exists())
        self.assertEqual(list(self.target.iterdir()), [self.target / "debug"])


class PostBuild(Sandbox):
    def setUp(self):
        super().setUp()
        env = mock.patch.dict(os.environ, {"ELNATH_NO_BUILD_HYGIENE": "0"})
        env.start()
        self.addCleanup(env.stop)

    def test_cooldown_low_disk_and_elapsed(self):
        with (mock.patch.object(subprocess, "Popen") as spawn,
              mock.patch.object(shutil, "disk_usage") as usage):
            usage.return_value.free = 40 * hygiene.GIB
            hygiene.trigger_post_build(self.root)
            hygiene.trigger_post_build(self.root)
            spawn.assert_called_once()
            self.assertIn("self-heal", spawn.call_args.args[0])
            if os.name == "nt":
                self.assertEqual(spawn.call_args.kwargs["creationflags"],
                                 subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS)
            else:
                self.assertTrue(spawn.call_args.kwargs["start_new_session"])
            usage.return_value.free -= 1
            hygiene.trigger_post_build(self.root)
            spawn.assert_called_once()
            with mock.patch.object(time, "time", return_value=time.time() + 121):
                hygiene.trigger_post_build(self.root)
            self.assertEqual(spawn.call_count, 2)
            usage.return_value.free += 1
            hygiene.trigger_post_build(self.root, cooldown_minutes=0)
            self.assertEqual(spawn.call_count, 3)

    def test_sync_and_bounded_log_with_errors(self):
        stale = file(self.target / "debug/deps/old", hours=72)
        log = file(self.target / ".build_hygiene.log", hygiene.LOG_BYTES)
        with mock.patch.object(subprocess, "Popen", side_effect=OSError("git unavailable")):
            report = hygiene.trigger_post_build(self.root, sync=True)
        self.assertTrue(stale.exists())
        self.assertIn("git unavailable", report["errors"][0])
        self.assertTrue(log.with_suffix(".log.1").exists())
        self.assertEqual(json.loads(log.read_text()), report)

    def test_worker_is_exclusive_during_cooldown_and_sweep(self):
        calls = []

        def concurrent(root, args):
            with ExitStack() as handles:
                self.assertFalse(hygiene.acquire_worker(self.target, handles))
            calls.append(args.command)
            hygiene.trigger_post_build(self.root, cooldown_minutes=0)
            return hygiene.empty_report(args)

        with (mock.patch.object(hygiene, "run_sweep", side_effect=concurrent),
              mock.patch.object(subprocess, "Popen") as spawn):
            hygiene.trigger_post_build(self.root, sync=True)
            spawn.assert_not_called()
            hygiene.trigger_post_build(self.root, cooldown_minutes=0, low_disk_gb=0)
            command = spawn.call_args.args[0]
            hygiene.sweep(self.root, hygiene.parse_args(command[command.index("self-heal"):]))
            spawn.assert_called_once()
        self.assertEqual(calls, ["self-heal", "self-heal"])

    def test_failed_spawn_retries(self):
        with mock.patch.object(subprocess, "Popen", side_effect=OSError("no child")):
            with self.assertRaises(OSError):
                hygiene.trigger_post_build(self.root)
        self.assertFalse((self.target / ".build_hygiene_state.json").exists())
        self.assertIn("no child", (self.target / ".build_hygiene.log").read_text())

    def test_lock_busy_grace_zero_tolerates_future_mtime_clock_skew(self):
        lock = file(self.target / ".build_hygiene.lock")
        now = time.time()
        future = now + 1.0
        os.utime(lock, (future, future))
        self.assertGreater(lock.lstat().st_mtime, now)
        with mock.patch.object(time, "time", return_value=now):
            with ExitStack() as handles:
                self.assertFalse(hygiene.lock_busy(lock, handles, time.time(), grace=0))
                with ExitStack() as other:
                    self.assertTrue(hygiene.lock_busy(lock, other, time.time(), grace=0))
            with ExitStack() as handles:
                self.assertTrue(hygiene.lock_busy(lock, handles, time.time(), grace=60))

    def test_watch_interval_and_dry_run(self):
        with (mock.patch.object(hygiene, "ROOT", self.root),
              mock.patch.object(time, "sleep", side_effect=KeyboardInterrupt) as sleep,
              mock.patch.object(hygiene, "worktrees", return_value=[]),
              mock.patch.object(hygiene, "git", return_value=str(self.root)), redirect_stdout(io.StringIO())):
            self.assertEqual(hygiene.main(["watch", "--interval-minutes", "3", "--dry-run"]), 130)
            sleep.assert_called_once_with(180)
            self.assertFalse(self.target.exists())


if __name__ == "__main__":
    unittest.main()
