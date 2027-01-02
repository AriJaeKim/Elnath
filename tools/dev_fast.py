#!/usr/bin/env python3
"""Fast inner-loop commands for Elnath development. Standard library only.

Usage:
    python -I -B tools/dev_fast.py env
    python -I -B tools/dev_fast.py test --filter silk [--disposable] [--dry-run]
    python -I -B tools/dev_fast.py run [--dynamic] [--shader-watch] [-- ARGS]
    python -I -B tools/dev_fast.py watch-shaders [--once]

Nothing here writes global or repository configuration. Environment changes
apply only to the Cargo process this script starts.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import platform as platform_mod
import re
import shlex
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parent.parent
_TOOLS_DIR = str(ROOT / "tools")
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        import build_hygiene
        from _win_which import resolve_non_cwd_binary
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    import build_hygiene
    from _win_which import resolve_non_cwd_binary


SHADER_DIR = ROOT / "crates" / "elnath_client" / "src"
SHADER_SUFFIXES = frozenset({".wgsl", ".wesl"})
AUDIT = ROOT / "tools" / "audit_shaders.py"
CLIENT = "elnath_client"
LINKERS = ("lld-link", "rust-lld", "mold")
DISPOSABLE_ENV = {
    "CARGO_INCREMENTAL": "0",
    "CARGO_PROFILE_DEV_DEBUG": "0",
    "CARGO_PROFILE_TEST_DEBUG": "0",
    "CARGO_BUILD_JOBS": "1",
    "RUST_TEST_THREADS": "1",
}
SHADER_NOTE = (
    "note: saved .wgsl/.wesl edits in crates/elnath_client/src reload in the open "
    "window. Captures draw the compiled-in shaders, so rebuild before one."
)


def _default_which(spec: str) -> str | None:
    resolved = resolve_non_cwd_binary(spec)
    return str(resolved) if resolved is not None else None


def detect_linkers(which=_default_which) -> dict[str, str]:
    """Return the known fast linkers that are on PATH (excluding CWD)."""
    found = {}
    for name in LINKERS:
        path = which(name)
        if path:
            found[name] = str(path)
    return found


def windows_linker_var(environ, machine: str | None = None) -> str | None:
    """Return Cargo's target-specific linker variable for this Windows MSVC target."""
    target = environ.get("CARGO_BUILD_TARGET", "").strip()
    if not target:
        arch = (machine or platform_mod.machine()).lower()
        cpu = "aarch64" if arch in ("arm64", "aarch64") else "x86_64"
        target = f"{cpu}-pc-windows-msvc"
    elif "windows-msvc" not in target.lower():
        return None
    sanitized = re.sub(r"[^A-Za-z0-9]", "_", target).upper()
    return f"CARGO_TARGET_{sanitized}_LINKER"


def linker_flags(found: dict[str, str], platform: str = sys.platform) -> str | None:
    """Return the rustc flags for the best usable linker on this host."""
    if platform == "win32":
        for name in ("lld-link", "rust-lld"):
            if name in found:
                return f"-C linker={found[name]}"
    elif platform.startswith("linux") and "mold" in found:
        # rust-lld is left alone: flags would not improve on the toolchain default.
        return "-C link-arg=-fuse-ld=mold"
    return None


def linker_env(environ, which=_default_which, platform: str = sys.platform) -> dict[str, str]:
    """Cargo environment override for a fast linker, keeping caller settings."""
    found = detect_linkers(which)
    # CARGO_ENCODED_RUSTFLAGS wins over RUSTFLAGS, so leave that setup alone.
    if environ.get("CARGO_ENCODED_RUSTFLAGS"):
        return {}
    current = environ.get("RUSTFLAGS", "").strip()
    if "linker=" in current or "fuse-ld=" in current:
        return {}
    if platform == "win32":
        key = windows_linker_var(environ)
        if not key or environ.get(key, "").strip():
            return {}
        target_rustflags_key = key.removesuffix("_LINKER") + "_RUSTFLAGS"
        target_rustflags = environ.get(target_rustflags_key, "")
        if "linker=" in target_rustflags or "fuse-ld=" in target_rustflags:
            return {}
        for name in ("lld-link", "rust-lld"):
            if path := found.get(name):
                return {key: path}
        return {}
    flags = linker_flags(found, platform)
    if not flags:
        return {}
    return {"RUSTFLAGS": f"{current} {flags}".strip()}


def test_command(crate: str, pattern: str | None, all_targets: bool, extra: list[str]) -> list[str]:
    command = ["cargo", "test", "--locked", "-p", crate]
    if all_targets:
        command.append("--all-targets")
    elif crate == CLIENT:
        command += ["--bin", CLIENT]
    else:
        command.append("--lib")
    harness = ([pattern] if pattern else []) + extra
    return command + ["--", *harness] if harness else command


def run_command(profile: str, dynamic: bool, shader_watch: bool, extra: list[str]) -> list[str]:
    command = ["cargo", "run", "--locked", "-p", CLIENT, "--profile", profile]
    features = [name for name, on in (("dev-fast", dynamic), ("shader-watch", shader_watch)) if on]
    if features:
        command += ["--features", ",".join(features)]
    return command + ["--", *extra] if extra else command


def format_assignment(key: str, value: str, platform: str = sys.platform) -> str:
    if platform == "win32":
        escaped = value.replace("'", "''")
        return f"$env:{key}='{escaped}'"
    return f"export {key}={shlex.quote(value)}"


def execute(
    command: list[str],
    overrides: dict[str, str],
    dry_run: bool,
    no_hygiene: bool = False,
    hygiene_on_failure: bool = False,
) -> int:
    for key, value in overrides.items():
        print(format_assignment(key, value))
    print(subprocess.list2cmdline(command) if sys.platform == "win32" else shlex.join(command))
    if dry_run:
        return 0
    sys.stdout.flush()
    try:
        status = subprocess.run(command, cwd=ROOT, env={**os.environ, **overrides}).returncode
    except FileNotFoundError:
        print(f"dev_fast: {command[0]} was not found on PATH", file=sys.stderr)
        return 127
    except KeyboardInterrupt:
        return 130
    should_run_hygiene = (
        not no_hygiene
        and os.environ.get("ELNATH_NO_BUILD_HYGIENE") != "1"
        and (status == 0 or hygiene_on_failure)
    )
    if should_run_hygiene:
        try:
            build_hygiene.trigger_post_build(ROOT)
        except Exception as error:
            # Cleanup is best effort and never overrides Cargo's exit status.
            print(f"dev_fast: hygiene skipped: {error}", file=sys.stderr)
    return status


def print_env() -> int:
    found = detect_linkers()
    for name in LINKERS:
        print(f"# {name}: {found.get(name, 'not on PATH')}")
    overrides = linker_env(os.environ)
    if overrides:
        for key, value in overrides.items():
            print(format_assignment(key, value))
    else:
        print("# no RUSTFLAGS change recommended")
    print("# optional low-disk, low-memory values (applied by `test --disposable`):")
    for key, value in DISPOSABLE_ENV.items():
        print(f"# {format_assignment(key, value)}")
    return 0


def shader_snapshot(directory: Path) -> dict[Path, tuple[int, int]]:
    snapshot = {}
    for path in directory.rglob("*"):
        if path.suffix in SHADER_SUFFIXES:
            try:
                stat = path.stat()
            except OSError:
                # Editors replace files on save; the next poll sees the new one.
                continue
            snapshot[path] = (stat.st_mtime_ns, stat.st_size)
    return snapshot


def audit_shaders() -> int:
    return subprocess.run(
        [sys.executable, "-I", "-B", str(AUDIT), "--strict"], cwd=ROOT
    ).returncode


def watch_shaders(
    once: bool,
    interval: float = 1.0,
    directory: Path = SHADER_DIR,
    audit=audit_shaders,
    sleep=time.sleep,
) -> int:
    seen = shader_snapshot(directory)
    status = audit()
    if once:
        return status
    print(f"watching {len(seen)} shaders, Ctrl+C to stop", flush=True)
    try:
        while True:
            sleep(interval)
            current = shader_snapshot(directory)
            if current != seen:
                seen = current
                status = audit()
                sys.stdout.flush()
    except KeyboardInterrupt:
        return status


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("env", help="print detected linkers and suggested variables")

    test = commands.add_parser("test", help="run focused tests; args after -- go to libtest")
    test.add_argument("--filter", help="test name pattern")
    test.add_argument("--crate", default=CLIENT, help=f"package to test (default: {CLIENT})")
    test.add_argument("--all-targets", action="store_true", help="also build integration tests")
    test.add_argument("--disposable", action="store_true", help="low-disk, one-job environment")
    test.add_argument("--dry-run", action="store_true", help="print the command only")

    run = commands.add_parser("run", help="launch the client; args after -- go to the client")
    run.add_argument("--dynamic", action="store_true", help="link Bevy dynamically and reload shaders on save")
    run.add_argument("--shader-watch", action="store_true", help="reload shaders on save")
    run.add_argument("--profile", default="dev-fast", help="Cargo profile (default: dev-fast)")
    run.add_argument("--dry-run", action="store_true", help="print the command only")
    for build in (test, run):
        build.add_argument("--no-hygiene", action="store_true", help="skip post-build cleanup")
        build.add_argument(
            "--hygiene-on-failure",
            action="store_true",
            help="also schedule post-build cleanup when Cargo exits non-zero",
        )

    watch = commands.add_parser("watch-shaders", help="audit shaders whenever one changes")
    watch.add_argument("--once", action="store_true", help="audit once and exit")
    watch.add_argument("--interval", type=float, default=1.0, help="poll seconds (default: 1)")
    return parser


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    extra: list[str] = []
    if "--" in argv:
        split = argv.index("--")
        argv, extra = argv[:split], argv[split + 1 :]
    parser = build_parser()
    args = parser.parse_args(argv)
    if extra and args.command not in ("test", "run"):
        parser.error(f"{args.command} takes no arguments after --")

    if args.command == "env":
        return print_env()
    if args.command == "test":
        command = test_command(args.crate, args.filter, args.all_targets, extra)
        overrides = dict(DISPOSABLE_ENV) if args.disposable else {}
        return execute(command, overrides, args.dry_run, args.no_hygiene, args.hygiene_on_failure)
    if args.command == "run":
        if args.dynamic or args.shader_watch:
            print(SHADER_NOTE, file=sys.stderr)
        command = run_command(args.profile, args.dynamic, args.shader_watch, extra)
        return execute(command, linker_env(os.environ), args.dry_run, args.no_hygiene, args.hygiene_on_failure)
    if args.interval <= 0:
        parser.error("--interval must be positive")
    return watch_shaders(args.once, args.interval)


if __name__ == "__main__":
    sys.exit(main())
