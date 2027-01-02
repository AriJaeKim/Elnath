"""Tests for tools/dev_fast.py. No Cargo build or GPU is needed."""

import contextlib
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import dev_fast  # noqa: E402


def which_only(*names):
    return lambda name: f"/bin/{name}" if name in names else None


def invoke(argv, environ=None, linkers=()):
    """Run main() with a fixed environment and PATH; return code, out, subprocess mock."""
    out, err = io.StringIO(), io.StringIO()
    with (
        mock.patch.dict(os.environ, environ or {}, clear=True),
        mock.patch.object(dev_fast.detect_linkers, "__defaults__", (which_only(*linkers),)),
        mock.patch.object(dev_fast.linker_env, "__defaults__", (which_only(*linkers), "win32")),
        mock.patch.object(dev_fast.subprocess, "run") as run,
        contextlib.redirect_stdout(out),
        contextlib.redirect_stderr(err),
    ):
        run.return_value.returncode = 0
        code = dev_fast.main(argv)
    return code, out.getvalue(), run


class LinkerTests(unittest.TestCase):
    def test_detects_only_linkers_on_path(self):
        self.assertEqual(dev_fast.detect_linkers(which_only()), {})
        self.assertEqual(
            dev_fast.detect_linkers(which_only("mold", "rust-lld")),
            {"rust-lld": "/bin/rust-lld", "mold": "/bin/mold"},
        )

    def test_default_linker_lookup_ignores_cwd_shadow_binary(self):
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp).resolve()
            cwd_dir = base / "cwd"
            real_dir = base / "real"
            cwd_dir.mkdir()
            real_dir.mkdir()
            exe_name = "lld-link.cmd" if os.name == "nt" else "lld-link"
            for folder in (cwd_dir, real_dir):
                binary = folder / exe_name
                binary.write_text("@echo off\n" if os.name == "nt" else "#!/bin/sh\n", encoding="utf-8")
                if os.name != "nt":
                    binary.chmod(0o755)

            with (
                mock.patch.object(Path, "cwd", return_value=cwd_dir),
                mock.patch.dict(os.environ, {"PATH": str(cwd_dir)}, clear=False),
            ):
                self.assertEqual(dev_fast.detect_linkers(), {})

            with (
                mock.patch.object(Path, "cwd", return_value=cwd_dir),
                mock.patch.dict(
                    os.environ,
                    {"PATH": f"{cwd_dir}{os.pathsep}{real_dir}"},
                    clear=False,
                ),
            ):
                found = dev_fast.detect_linkers()
                self.assertIn("lld-link", found)
                self.assertEqual(Path(found["lld-link"]).resolve().parent, real_dir)

    def test_flags_follow_host(self):
        both = {
            "lld-link": "C:/LLVM/bin/lld-link.exe",
            "rust-lld": "C:/Rust/bin/rust-lld.exe",
            "mold": "/usr/bin/mold",
        }
        self.assertEqual(dev_fast.linker_flags(both, "win32"), "-C linker=C:/LLVM/bin/lld-link.exe")
        self.assertEqual(
            dev_fast.linker_flags({"rust-lld": "C:/Rust/bin/rust-lld.exe"}, "win32"),
            "-C linker=C:/Rust/bin/rust-lld.exe",
        )
        self.assertEqual(dev_fast.linker_flags(both, "linux"), "-C link-arg=-fuse-ld=mold")
        self.assertIsNone(dev_fast.linker_flags({"rust-lld": "y"}, "linux"))
        self.assertIsNone(dev_fast.linker_flags(both, "darwin"))
        self.assertIsNone(dev_fast.linker_flags({}, "win32"))

    def test_env_keeps_caller_flags_and_uses_resolved_windows_path(self):
        spaced_path = r"C:\Program Files\LLVM\bin\lld-link.exe"
        which_win = lambda name: spaced_path if name == "lld-link" else None
        win_var = dev_fast.windows_linker_var({})
        self.assertEqual(
            dev_fast.linker_env({"RUSTFLAGS": "-D warnings"}, which_win, "win32"),
            {win_var: spaced_path},
        )
        for environ in (
            {"RUSTFLAGS": "-C linker=other"},
            {"CARGO_ENCODED_RUSTFLAGS": "-g"},
            {win_var: "custom-lld.exe"},
        ):
            self.assertEqual(dev_fast.linker_env(environ, which_win, "win32"), {})
        self.assertEqual(dev_fast.linker_env({}, which_only(), "win32"), {})

        which_linux = which_only("mold")
        self.assertEqual(
            dev_fast.linker_env({"RUSTFLAGS": "-D warnings"}, which_linux, "linux"),
            {"RUSTFLAGS": "-D warnings -C link-arg=-fuse-ld=mold"},
        )

    def test_windows_linker_env_resolves_non_cwd_executable_path(self):
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp).resolve()
            cwd_dir = base / "cwd"
            real_dir = base / "Program Files" / "LLVM"
            cwd_dir.mkdir()
            real_dir.mkdir(parents=True)
            exe_name = "lld-link.cmd" if os.name == "nt" else "lld-link"
            for folder in (cwd_dir, real_dir):
                binary = folder / exe_name
                binary.write_text("@echo off\n" if os.name == "nt" else "#!/bin/sh\n", encoding="utf-8")
                if os.name != "nt":
                    binary.chmod(0o755)

            with (
                mock.patch.object(Path, "cwd", return_value=cwd_dir),
                mock.patch.dict(
                    os.environ,
                    {"PATH": f"{cwd_dir}{os.pathsep}{real_dir}"},
                    clear=False,
                ),
            ):
                win_var = dev_fast.windows_linker_var({})
                overrides = dev_fast.linker_env({}, platform="win32")
                self.assertIn(win_var, overrides)
                resolved_path = Path(overrides[win_var]).resolve()
                self.assertEqual(resolved_path, (real_dir / exe_name).resolve())
                flags = dev_fast.linker_flags(dev_fast.detect_linkers(), "win32")
                self.assertEqual(flags, f"-C linker={overrides[win_var]}")


class CommandTests(unittest.TestCase):
    def test_client_tests_build_only_the_bin(self):
        self.assertEqual(
            dev_fast.test_command("elnath_client", "silk", False, []),
            ["cargo", "test", "--locked", "-p", "elnath_client", "--bin", "elnath_client",
             "--", "silk"],
        )

    def test_other_targets(self):
        self.assertEqual(
            dev_fast.test_command("elnath_core", None, False, []),
            ["cargo", "test", "--locked", "-p", "elnath_core", "--lib"],
        )
        self.assertEqual(
            dev_fast.test_command("elnath_client", None, True, ["--nocapture"]),
            ["cargo", "test", "--locked", "-p", "elnath_client", "--all-targets",
             "--", "--nocapture"],
        )

    def test_run_features(self):
        base = ["cargo", "run", "--locked", "-p", "elnath_client", "--profile", "dev-fast"]
        self.assertEqual(dev_fast.run_command("dev-fast", False, False, []), base)
        for dynamic, watch, features in (
            (True, False, "dev-fast"),
            (False, True, "shader-watch"),
            (True, True, "dev-fast,shader-watch"),
        ):
            self.assertEqual(
                dev_fast.run_command("dev-fast", dynamic, watch, ["--qa"]),
                [*base, "--features", features, "--", "--qa"],
            )

    def test_assignment_quoting(self):
        self.assertEqual(dev_fast.format_assignment("A", "b c", "win32"), "$env:A='b c'")
        self.assertEqual(dev_fast.format_assignment("A", "b c", "linux"), "export A='b c'")


class CliTests(unittest.TestCase):
    def setUp(self):
        patcher = mock.patch.object(dev_fast.build_hygiene, "trigger_post_build")
        self.hygiene = patcher.start()
        self.addCleanup(patcher.stop)

    def test_hygiene_after_build_and_opt_out(self):
        for command in ("run", "test"):
            invoke([command])
            self.hygiene.assert_called_once_with(dev_fast.ROOT)
            self.hygiene.reset_mock()
            invoke([command, "--dry-run"])
            invoke([command, "--no-hygiene"])
            invoke([command], {"ELNATH_NO_BUILD_HYGIENE": "1"})
            self.hygiene.assert_not_called()

    def test_failed_cleanup_keeps_cargo_status_and_skips_failed_cargo_by_default(self):
        self.hygiene.side_effect = OSError("disk full")
        with mock.patch.dict(os.environ, {"ELNATH_NO_BUILD_HYGIENE": "0"}), \
                mock.patch.object(dev_fast.subprocess, "run") as run, \
                contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            run.return_value.returncode = 0
            self.assertEqual(dev_fast.main(["test"]), 0)
            self.assertEqual(self.hygiene.call_count, 1)

            run.return_value.returncode = 101
            self.assertEqual(dev_fast.main(["test"]), 101)
            self.assertEqual(self.hygiene.call_count, 1)

            self.assertEqual(dev_fast.main(["test", "--hygiene-on-failure"]), 101)
            self.assertEqual(self.hygiene.call_count, 2)

    def test_test_dry_run_starts_nothing(self):
        code, out, run = invoke(["test", "--filter", "silk", "--dry-run"])
        self.assertEqual(code, 0)
        self.assertIn("--bin elnath_client -- silk", out)
        self.assertNotIn("CARGO_BUILD_JOBS", out)
        run.assert_not_called()

    def test_disposable_env_reaches_cargo(self):
        code, _, run = invoke(["test", "--disposable"], {"CARGO_BUILD_JOBS": "8", "KEEP": "1"})
        self.assertEqual(code, 0)
        env = run.call_args.kwargs["env"]
        self.assertEqual({key: env[key] for key in dev_fast.DISPOSABLE_ENV}, dev_fast.DISPOSABLE_ENV)
        self.assertEqual(env["KEEP"], "1")
        self.assertEqual(run.call_args.kwargs["cwd"], dev_fast.ROOT)

    def test_disposable_dry_run_prints_env(self):
        _, out, run = invoke(["test", "--disposable", "--dry-run"])
        for key in dev_fast.DISPOSABLE_ENV:
            self.assertIn(key, out)
        run.assert_not_called()

    def test_run_dry_run_with_linker_and_client_args(self):
        win_var = dev_fast.windows_linker_var({})
        code, out, run = invoke(
            ["run", "--dynamic", "--dry-run", "--", "--render-style", "zzz", "--dry-run"],
            linkers=("lld-link",),
        )
        self.assertEqual(code, 0)
        self.assertIn(win_var, out)
        self.assertIn("/bin/lld-link", out)
        self.assertIn("--features dev-fast -- --render-style zzz --dry-run", out)
        run.assert_not_called()

    def test_shader_note_only_when_shaders_reload(self):
        for flags, noted in (([], False), (["--dynamic"], True), (["--shader-watch"], True)):
            with mock.patch("builtins.print") as shown:
                invoke(["run", "--dry-run", *flags])
            notes = [call for call in shown.mock_calls if call.args == (dev_fast.SHADER_NOTE,)]
            self.assertEqual(len(notes), noted, flags)
        self.assertIn("reload in the open window", dev_fast.SHADER_NOTE)

    def test_run_without_linker_sets_no_flags(self):
        win_var = dev_fast.windows_linker_var({})
        _, out, run = invoke(["run", "--profile", "dev"])
        self.assertNotIn("RUSTFLAGS", out)
        self.assertNotIn(win_var, out)
        self.assertNotIn("RUSTFLAGS", run.call_args.kwargs["env"])
        self.assertNotIn(win_var, run.call_args.kwargs["env"])
        self.assertIn("dev", run.call_args.args[0])

    def test_cargo_exit_code_and_missing_cargo(self):
        with mock.patch.object(dev_fast.subprocess, "run") as run, \
                contextlib.redirect_stdout(io.StringIO()), \
                contextlib.redirect_stderr(io.StringIO()):
            run.return_value.returncode = 101
            self.assertEqual(dev_fast.main(["test"]), 101)
            run.side_effect = FileNotFoundError
            self.assertEqual(dev_fast.main(["test"]), 127)

    def test_env_reports_without_mutating(self):
        win_var = dev_fast.windows_linker_var({})
        before = dict(os.environ)
        code, out, run = invoke(["env"], linkers=("lld-link",))
        self.assertEqual(code, 0)
        self.assertIn("lld-link: /bin/lld-link", out)
        self.assertIn("mold: not on PATH", out)
        self.assertIn(win_var, out)
        self.assertIn("/bin/lld-link", out)
        run.assert_not_called()
        self.assertEqual(dict(os.environ), before)

    def test_extra_args_rejected_elsewhere(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            dev_fast.main(["env", "--", "x"])

    def test_watch_once_runs_strict_audit(self):
        code, _, run = invoke(["watch-shaders", "--once"])
        self.assertEqual(code, 0)
        run.assert_called_once()
        self.assertEqual(
            run.call_args.args[0],
            [sys.executable, "-I", "-B", str(dev_fast.AUDIT), "--strict"],
        )


class WatchTests(unittest.TestCase):
    def test_audits_again_only_after_a_shader_change(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            shader = root / "nested" / "a.wesl"
            shader.parent.mkdir()
            shader.write_text("a", encoding="utf-8")
            statuses = iter([0, 1, 0])
            calls = []

            def audit():
                calls.append(None)
                return next(statuses)

            steps = iter([
                lambda: (root / "ignored.rs").write_text("x", encoding="utf-8"),
                lambda: shader.write_text("changed", encoding="utf-8"),
                lambda: None,
            ])

            def sleep(_):
                step = next(steps, None)
                if step is None:
                    raise KeyboardInterrupt
                step()

            with contextlib.redirect_stdout(io.StringIO()):
                status = dev_fast.watch_shaders(False, 0.0, root, audit, sleep)
            self.assertEqual((len(calls), status), (2, 1))


if __name__ == "__main__":
    unittest.main()
