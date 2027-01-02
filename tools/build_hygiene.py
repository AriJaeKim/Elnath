#!/usr/bin/env python3
"""Clean idle Elnath agent worktrees and Cargo artifacts. Preview with self-heal --dry-run --json."""

from __future__ import annotations

import argparse
from contextlib import ExitStack
import json
import math
import os
import re
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
GIB = 1024**3
LOCK_GRACE_SECONDS = 60
MAX_SWEEP_SECONDS = 15.0
LOCK_RESCAN_SECONDS = 5.0
HOT_SECONDS = 600
LOG_BYTES = 1024**2
PROFILES = ("debug", "release", "dev-fast")
BUCKETS = ("incremental", "deps", "build", ".fingerprint")
PROTECTED = {"elnath-gpu-qa", "yura-medium-firm"}
PRIVATE = {"ariex", "heavyplaytoys", "asdf", "other"}
BASE = "refs/remotes/origin/main"
CARGO_LOCKS = {".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock"}
PINNED = CARGO_LOCKS | {"cargo.toml", "cargo.lock", ".build_hygiene.lock"}
QA_DIRS = {"qa", "holdout", "motion_qa", "render_qa", "smoke", "online"}
GIT_STATE = ("index.lock", "locked", "MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD",
             "BISECT_LOG", "rebase-merge", "rebase-apply", "sequencer", "REVERT_HEAD")
LOW_DISK_SECONDS = 120


class Busy(Exception):
    """A protected path or concurrent change cancels this cleanup."""


class BudgetExceeded(Exception):
    """Resume cleanup with a fresh inventory on the next sweep."""


class SweepBudget:
    """Share one monotonic lock budget across all checkouts in a sweep."""

    def __init__(self, seconds):
        self.remaining = seconds

    def start(self, handles):
        self.deadline = time.monotonic() + self.remaining
        handles.callback(self.finish)
        self.check()

    def check(self):
        if time.monotonic() >= self.deadline:
            raise BudgetExceeded

    def finish(self):
        self.remaining = self.deadline - time.monotonic()


def absolute(path):
    return Path(os.path.abspath(path.expanduser()))


def caller_paths():
    cwd = Path.cwd()
    return (cwd, cwd.resolve())


def guarded(path, args):
    return any(p.is_relative_to(path) for p in (*caller_paths(), *args.protect_path))


def targets(root):
    yield root / "target"
    custom = os.getenv("CARGO_TARGET_DIR")
    if custom:
        path = absolute(root / Path(custom).expanduser())
        if path != root / "target":
            yield path


def identity(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_size, info.st_mtime_ns)


def stamp(path):
    info = path.lstat()
    if linked(info):
        raise Busy
    return identity(info)


def linked(info):
    return stat.S_ISLNK(info.st_mode) or bool(
        getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
    )


def plain(path):
    """Reject links even on Python versions without isjunction()."""
    try:
        return not linked(path.lstat())
    except FileNotFoundError:
        return True


def protected(path, names):
    parts = [part.casefold() for part in path.parts]
    return bool(names.intersection(parts)) or any(
        parent == "documents" and child in PRIVATE for parent, child in zip(parts, parts[1:])
    )


def safe_root(path, names):
    return (path.is_absolute() and ".." not in path.parts and not protected(path, names)
            and all(plain(p) for p in reversed(path.parents)) and plain(path))


def git(root, *args):
    # Hooks export repository variables which would override another checkout's -C.
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    result = subprocess.run(
        ["git", "--no-optional-locks", "-C", str(root), *args],
        capture_output=True, env=env, encoding="utf-8", errors="surrogateescape",
    )
    if result.returncode:
        raise OSError(f"{root}: git {args[0]}: {result.stderr.strip() or result.returncode}")
    return result.stdout


def open_lock(path):
    if os.name != "nt":
        return os.fdopen(os.open(path, os.O_RDWR | os.O_NOFOLLOW), "r+b")
    # Git must be able to unlink a locked file while our handle is still open.
    import _winapi
    import msvcrt
    share_read_write_delete = 7
    open_reparse_point = 0x00200000
    handle = _winapi.CreateFile(str(path), _winapi.GENERIC_READ | _winapi.GENERIC_WRITE,
                                share_read_write_delete, 0, _winapi.OPEN_EXISTING,
                                open_reparse_point, 0)
    try:
        fd = msvcrt.open_osfhandle(handle, os.O_RDWR | os.O_BINARY)
    except OSError:
        _winapi.CloseHandle(handle)
        raise
    return os.fdopen(fd, "r+b")


def lock_busy(path, handles, now, grace=LOCK_GRACE_SECONDS):
    info = path.lstat()
    if linked(info) or not stat.S_ISREG(info.st_mode) or (grace > 0 and now - info.st_mtime < grace):
        return True
    try:
        handle = handles.enter_context(open_lock(path))
        if os.name == "nt":
            import msvcrt
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return identity(os.fstat(handle.fileno())) != identity(info) or stamp(path) != identity(info)
    except OSError:
        return True


def cargo_locks(target, names, budget=None):
    if not safe_root(target, names):
        raise Busy
    if not target.exists():
        return
    pending = [target]
    while pending:
        folder = pending.pop()
        if not plain(folder) or protected(folder, names):
            raise Busy
        with os.scandir(folder) as items:
            for item in items:
                if budget:
                    budget.check()
                if item.is_symlink() or (os.name == "nt" and linked(item.stat(follow_symlinks=False))):
                    raise Busy
                if item.name.casefold() in CARGO_LOCKS:
                    yield Path(item.path)
                elif item.is_dir(follow_symlinks=False):
                    pending.append(Path(item.path))


def lock_snapshot(roots, names, budget=None):
    return {p: stamp(p) for target in roots for p in cargo_locks(target, names, budget)}


def hold_locks(roots, names, handles, budget):
    locks = lock_snapshot(roots, names)
    budget.start(handles)
    for path in locks:
        budget.check()
        if lock_busy(path, handles, time.time()):
            raise Busy
    return locks


def worktrees(root):
    if Path(git(root, "rev-parse", "--show-toplevel").rstrip("\n")) != root:
        raise OSError(f"not a repository root: {root}")
    records = git(root, "worktree", "list", "--porcelain", "-z").rstrip("\0")
    for record in records.split("\0\0"):
        fields = {}
        for line in record.split("\0"):
            key, _, value = line.partition(" ")
            fields[key] = value
        yield Path(fields["worktree"]), fields


def agent_path(path, extra_roots):
    parts = [part.casefold() for part in path.parts]
    return (path.name.casefold().startswith(("agent-", "t3-", "neon-"))
            or "neon-wt" in parts or any(pair == (".t3", "worktrees") for pair in zip(parts, parts[1:]))
            or any(path != parent and path.is_relative_to(parent) for parent in extra_roots))


def inspect_tree(path, names, snapshot, budget=None):
    """Record every node without following links. Refuse special files."""
    if budget:
        budget.check()
    if protected(path, names):
        raise Busy
    info = path.lstat()
    if linked(info):
        raise Busy
    snapshot[path] = identity(info)
    keep = path.name.casefold() in PINNED
    if stat.S_ISREG(info.st_mode):
        return info.st_size, info.st_mtime_ns, keep
    if not stat.S_ISDIR(info.st_mode):
        raise Busy
    size, newest = 0, info.st_mtime_ns
    for child in path.iterdir():
        length, modified, pinned = inspect_tree(child, names, snapshot, budget)
        size += length
        newest = max(newest, modified)
        keep |= pinned
    if stamp(path) != snapshot[path]:
        raise Busy
    return size, newest, keep


def process_paths():
    """Best-effort command-line references (plus /proc/<pid>/cwd on POSIX).

    On Windows, Win32_Process exposes CommandLine only — not another process's
    PEB CurrentDirectory — so an idle process whose CWD sits inside a candidate
    worktree without naming that path in argv is guarded instead by
    caller_paths(), LOCK_GRACE_SECONDS (60 s), held Cargo locks, and NTFS
    directory-in-use sharing locks during `git worktree remove`.
    """
    if os.name == "nt":
        result = subprocess.run(
            ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
             "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; "
             "Get-CimInstance Win32_Process | Select-Object -ExpandProperty CommandLine"],
            capture_output=True, encoding="utf-8", errors="replace", timeout=15,
            creationflags=subprocess.CREATE_NO_WINDOW)
    else:
        result = subprocess.run(["ps", "-ax", "-o", "args="], capture_output=True,
                                encoding="utf-8", errors="replace", timeout=15)
        for cwd in Path("/proc").glob("[0-9]*/cwd"):
            try:
                yield os.readlink(cwd)
            except OSError:
                continue
    if result.returncode:
        raise Busy
    yield result.stdout


def active_process(path):
    needle = os.path.normcase(str(path))
    try:
        return any(needle in os.path.normcase(value) for value in process_paths())
    except (OSError, subprocess.TimeoutExpired):
        return True


def paused(admin):
    return any(os.path.lexists(admin / name) for name in GIT_STATE)


def branch_has_work(root, ref, head, base):
    # Creating a branch at an older base is not evidence of completed work.
    if head == base:
        return False
    history = git(root, "reflog", "show", "--format=%gs", ref)
    return bool(re.search(r"^(?:commit(?: \([^)]+\))?:|merge .+:(?! Fast-forward$))", history, re.M))


def eligible(root, path, fields, args, admin_root):
    if not plain(path / ".git") or not (path / ".git").is_file():
        return False
    admin = Path(git(path, "rev-parse", "--absolute-git-dir").strip())
    if admin.parent != admin_root or not safe_root(admin, args.names) or paused(admin):
        return False
    touched = max(p.stat().st_mtime for p in (
        path, path / ".git", admin, admin / "HEAD", admin / "index", admin / "logs/HEAD"
    ) if p.exists())
    age = time.time() - touched
    head = fields.get("HEAD")
    branch = git(path, "branch", "--show-current").strip()
    if not head or age < args.min_age_minutes * 60:
        return False
    if branch:
        if fields.get("branch") != "refs/heads/" + branch:
            return False
    elif "detached" not in fields:
        return False
    if head in ("0" * 40, "0" * 64):
        if (not branch or not args.include_empty_branches or age < args.orphan_age_hours * 3600
                or git(path, "rev-parse", "--revs-only", "HEAD").strip()):
            return False
    else:
        if git(path, "rev-parse", "HEAD").strip() != head:
            return False
        base = git(root, "rev-parse", "--verify", BASE).strip()
        if BASE not in git(root, "for-each-ref", "--contains", head, "--format=%(refname)", BASE).splitlines():
            return False
        if not branch:
            if age < args.orphan_age_hours * 3600:
                return False
        elif not args.include_empty_branches and not branch_has_work(root, fields["branch"], head, base):
            return False
    if not args.force_dirty:
        for target in targets(path):
            if not safe_root(target, args.names) or any(os.path.lexists(target / d) for d in QA_DIRS):
                return False
        status = git(path, "status", "--porcelain", "-z", "--untracked-files=normal",
                     "--ignored=matching")
        if any(s not in ("", "!! target/") for s in status.split("\0")):
            return False
    return admin


def owned_branch(name, prefixes):
    if prefixes:
        return any(name.startswith(prefix) for prefix in prefixes)
    return bool(re.match(r"(?:w[0-9]+|rollup|t3)/", name))


def prune_branches(root, trees, args, report):
    checked = {f.get("branch") for p, f in trees if str(p) not in report["removed_worktrees"]}
    base = git(root, "rev-parse", BASE).strip()
    merged = git(root, "for-each-ref", "--merged", base, "--format=%(objectname) %(refname)", "refs/heads/")
    for line in merged.splitlines():
        expected, ref = line.split(" ", 1)
        name = ref.removeprefix("refs/heads/")
        if (ref in checked or not owned_branch(name, args.branch_prefix)
                or protected(Path(name), args.names | {"main", "master"})):
            continue
        if not args.include_empty_branches and not branch_has_work(root, ref, expected, base):
            continue
        if (git(root, "rev-parse", BASE).strip() != base
                or git(root, "rev-parse", "--verify", ref).strip() != expected):
            continue
        if not args.dry_run:
            try:
                git(root, "branch", "-d", "--", name)
            except (OSError, subprocess.CalledProcessError) as error:
                report["errors"].append(f"{name}: {error}")
                continue
        report["removed_branches"].append(name)


def clean_worktrees(root, trees, args, report, budget):
    common = git(root, "rev-parse", "--path-format=absolute", "--git-common-dir").strip()
    admin_root = Path(common) / "worktrees"
    for path, fields in trees[1:]:
        if ("locked" in fields or "prunable" in fields or not agent_path(path, args.extra_roots)
                or protected(Path(fields.get("branch", "")), args.names | {"main", "master"})
                or guarded(path, args) or root.is_relative_to(path) or trees[0][0].is_relative_to(path)
                or any(p != path and p.is_relative_to(path) for p, _ in trees)):
            continue
        try:
            if not safe_root(path, args.names) or not eligible(root, path, fields, args, admin_root):
                continue
            with ExitStack() as handles:
                roots = tuple(targets(path))
                if not safe_root(path / "target", args.names):
                    continue
                worker = path / "target/.build_hygiene.lock"
                if worker.exists() and lock_busy(worker, handles, time.time(), grace=0):
                    continue
                snapshot = {}
                size, _, _ = inspect_tree(path, args.names, snapshot)
                if active_process(path) or not safe_root(path, args.names):
                    continue
                if not args.dry_run:
                    admin = eligible(root, path, fields, args, admin_root)
                    if not admin:
                        continue
                locks = hold_locks(roots, args.names, handles, budget)
                if not args.dry_run:
                    if not safe_root(path, args.names):
                        continue
                    current = {}
                    inspect_tree(path, args.names, current, budget)
                    if (snapshot != current or locks != lock_snapshot(roots, args.names, budget)
                            or not safe_root(path, args.names) or paused(admin)
                            or stamp(path) != snapshot[path]):
                        continue
                    force = ["--force"] if args.force_dirty else []
                    budget.check()
                    git(root, "worktree", "remove", *force, "--", str(path))
                report["removed_worktrees"].append(str(path))
                report["reclaimed_bytes"] += size
                budget.check()
        except Busy:
            continue
        except OSError as error:
            report["errors"].append(str(error))
    if args.prune_merged_branches:
        prune_branches(root, trees, args, report)


def artifacts(bucket):
    for item in bucket.iterdir():
        if not plain(item):
            raise Busy
        if bucket.name == "build" and item.is_dir():
            # Classic package-hash directories are leaf artifacts. With the
            # split layout a package can contain both hot and cold hashes.
            children = list(item.iterdir())
            hashes = []
            for child in children:
                if not plain(child):
                    raise Busy
                if re.fullmatch(r"[0-9a-fA-F]{6,64}", child.name) and child.is_dir():
                    hashes.append(child)
            if hashes or not re.search(r"-[0-9a-fA-F]{6,64}$", item.name):
                for child in children:
                    yield child, child in hashes
                continue
        yield item, True


def cache_inventory(target, names):
    total, entries = 0, []
    for profile in target.iterdir():
        if profile.name not in PROFILES or not plain(profile) or not profile.is_dir():
            total += inspect_tree(profile, names, {})[0]
            continue
        for bucket in profile.iterdir():
            if bucket.name not in BUCKETS or not plain(bucket) or not bucket.is_dir():
                total += inspect_tree(bucket, names, {})[0]
                continue
            for item, disposable in artifacts(bucket):
                snapshot = {}
                size, modified, keep = inspect_tree(item, names, snapshot)
                total += size
                if disposable and not keep:
                    parents = {p: stamp(p)[:3] for p in item.parents if p.is_relative_to(target)}
                    entries.append((modified, item, size, profile, snapshot, parents))
    return total, entries


def is_build_unit(path):
    return (
        path.parent.name == "build"
        and path.parent.parent.name in PROFILES
        and bool(re.search(r"-[0-9a-fA-F]{6,64}$", path.name))
    ) or (
        path.parent.parent.name == "build"
        and path.parent.parent.parent.name in PROFILES
        and bool(re.fullmatch(r"[0-9a-fA-F]{6,64}", path.name))
    )


def evict(path, snapshot, parents, budget):
    # Refuse replacements and never recurse into an unrecorded child.
    budget.check()
    for parent in reversed(path.parents):
        if parent in parents and stamp(parent)[:3] != parents[parent]:
            raise Busy
        if parent in snapshot and stamp(parent)[:3] != snapshot[parent][:3]:
            raise Busy
    if stamp(path) != snapshot.get(path) or path.name.casefold() in PINNED:
        raise Busy
    if not stat.S_ISDIR(snapshot[path][2]):
        path.unlink()
        return
    if is_build_unit(path):
        # Invalidate Cargo's freshness markers before touching generated files
        # in both classic (`build/<pkg>-<hash>`) and Cargo 1.101+ split
        # (`build/<pkg>/<hash>`) layouts.
        for marker in (path / "output", path / "root-output", path / "run", path / "fingerprint"):
            if marker in snapshot:
                evict(marker, snapshot, parents, budget)
    elif path.name == "run" and is_build_unit(path.parent):
        for marker in (path / "root-output", path / "stdout"):
            if marker in snapshot:
                evict(marker, snapshot, parents, budget)
    for child in path.iterdir():
        if stamp(path)[:3] != snapshot[path][:3]:
            raise Busy
        evict(child, snapshot, parents, budget)
    if stamp(path)[:3] != snapshot[path][:3]:
        raise Busy
    path.rmdir()


def clean_cache(root, args, report, budget, *, linked_checkout=False):
    """Evict stale artifacts strictly inside `root / "target"`.

    Any external `CARGO_TARGET_DIR` returned by `targets(root)` is checked and
    locked via `hold_locks(roots, ...)` so concurrent shared-target builds block
    eviction, but external target directories are never inventoried or deleted.
    """
    target = root / "target"
    if not safe_root(target, args.names) or not target.is_dir() or guarded(target, args):
        return
    if os.path.lexists(root / ".git"):
        if not plain(root / ".git"):
            return
        admin = Path(git(root, "rev-parse", "--absolute-git-dir").strip())
        if not safe_root(admin, args.names) or paused(admin):
            return
    with ExitStack() as handles:
        if linked_checkout and not args.dry_run and not acquire_worker(target, handles):
            return
        roots = tuple(targets(root))
        total, entries = cache_inventory(target, args.names)
        cap = args.cache_max_gb * GIB
        pressure = total > cap
        if not pressure and not args.force_age_evict:
            return
        now = time.time_ns()
        cutoff = now - args.cache_max_age_hours * 3600 * 10**9
        hot = HOT_SECONDS * 10**9
        newest = {}
        for modified, _, _, profile, _, _ in entries:
            newest[profile] = max(newest.get(profile, 0), modified)
        entries.sort()
        locks = hold_locks(roots, args.names, handles, budget)
        root_stamps = {p: stamp(p) for p in roots if p.exists()}
        next_scan = time.monotonic() + LOCK_RESCAN_SECONDS
        for modified, path, size, profile, snapshot, parents in entries:
            budget.check()
            forced = args.force_age_evict and modified < cutoff
            if not forced:
                if not pressure or total <= cap * 0.75:
                    break
                if modified >= now - hot or (modified >= cutoff and (
                        modified >= newest[profile] - hot or path.parent.name == ".fingerprint")):
                    continue
            if not args.dry_run:
                if not safe_root(path, args.names):
                    raise Busy
                if time.monotonic() >= next_scan:
                    if locks != lock_snapshot(roots, args.names, budget):
                        raise Busy
                    next_scan = time.monotonic() + LOCK_RESCAN_SECONDS
                current = {}
                inspect_tree(path, args.names, current, budget)
                if current != snapshot or any(stamp(p) != s for p, s in root_stamps.items()):
                    raise Busy
                if any(stamp(p) != s for p, s in locks.items()):
                    raise Busy
                if any(parent / name not in locks and os.path.lexists(parent / name)
                       for parent in parents for name in CARGO_LOCKS):
                    raise Busy
                evict(path, snapshot, parents, budget)
            report["removed_artifacts"] += 1
            report["reclaimed_bytes"] += size
            total -= size
            budget.check()


def atomic_write(path, data, mode=None):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as temp:
        temp.write(data)
    try:
        if mode is not None:
            os.chmod(temp.name, mode)
        os.replace(temp.name, path)
    finally:
        Path(temp.name).unlink(missing_ok=True)


def log_report(target, report):
    target.mkdir(exist_ok=True)
    log = target / ".build_hygiene.log"
    if not plain(log) or (log.exists() and log.stat().st_nlink != 1):
        raise OSError(f"unsafe log: {log}")
    line = json.dumps(report) + "\n"
    if log.exists() and log.stat().st_size + len(line) > LOG_BYTES:
        log.replace(log.with_suffix(".log.1"))
    with log.open("a", encoding="utf-8", newline="\n") as stream:
        stream.write(line)


def empty_report(args):
    return dict(timestamp=time.time(), dry_run=args.dry_run, reclaimed_bytes=0, budget_exceeded=False,
                removed_worktrees=[], removed_branches=[], removed_artifacts=0, errors=[])


def run_sweep(root, args):
    report = empty_report(args)
    budget = SweepBudget(args.max_sweep_seconds)
    try:
        clean_checkouts(root, args, report, budget)
    except BudgetExceeded:
        report["budget_exceeded"] = True
    if not args.dry_run and plain(root / "target"):
        log_report(root / "target", report)
    return report


def clean_checkouts(root, args, report, budget):
    trees = []
    if args.command != "clean-rust-cache" or args.all_worktrees:
        try:
            trees = list(worktrees(root))
            if args.command != "clean-rust-cache":
                clean_worktrees(root, trees, args, report, budget)
        except OSError as error:
            report["errors"].append(str(error))
    if args.command != "clean-worktrees":
        roots = [root]
        if args.all_worktrees:
            roots.extend(p for p, f in trees[1:] if p != root and "locked" not in f
                         and "prunable" not in f and str(p) not in report["removed_worktrees"])
        for checkout in roots:
            try:
                clean_cache(checkout, args, report, budget, linked_checkout=checkout != root)
            except Busy:
                continue
            except OSError as error:
                report["errors"].append(str(error))


def acquire_worker(target, handles):
    if not safe_root(target, PROTECTED):
        return False
    target.mkdir(exist_ok=True)
    lock = target / ".build_hygiene.lock"
    if not plain(lock):
        return False
    try:
        lock.touch(exist_ok=False)
    except FileExistsError:
        pass
    return lock.lstat().st_nlink == 1 and not lock_busy(lock, handles, time.time(), grace=0)


def sweep(root, args):
    with ExitStack() as handles:
        if not args.dry_run:
            target = root / "target"
            if not acquire_worker(target, handles):
                return empty_report(args)
            if getattr(args, "background", False):
                # The parent reserved this start under the same lock before
                # spawning. A delayed worker must not consume a newer start.
                state = target / ".build_hygiene_state.json"
                if (not plain(state) or not args.reservation
                        or state.read_text(encoding="utf-8") != args.reservation):
                    return empty_report(args)
        return run_sweep(root, args)


def trigger_post_build(root=ROOT, *, cooldown_minutes=10, low_disk_gb=40, sync=False):
    """Reserve a start without running Git or walking the checkout."""
    target = root / "target"
    if os.environ.get("ELNATH_NO_BUILD_HYGIENE") == "1" or not safe_root(root, PROTECTED):
        return
    state = target / ".build_hygiene_state.json"
    with ExitStack() as handles:
        if not acquire_worker(target, handles) or not plain(state):
            return
        now = time.time()
        try:
            last = float(json.loads(state.read_text(encoding="utf-8"))["started"])
            delay = cooldown_minutes * 60
            if shutil.disk_usage(target).free < low_disk_gb * GIB:
                delay = LOW_DISK_SECONDS
            if 0 <= now - last < delay:
                return
        except (FileNotFoundError, ValueError, TypeError, KeyError):
            pass
        reservation = json.dumps({"started": now})
        atomic_write(state, reservation.encode())
        command = ["self-heal"]
        for path in caller_paths():
            command.extend(["--protect-path", str(path)])
        if sync:
            return run_sweep(root, parse_args(command))
    kwargs = {}
    if os.name == "nt":
        kwargs["creationflags"] = subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS
    else:
        kwargs["start_new_session"] = True
    try:
        subprocess.Popen(
            [sys.executable, "-I", "-B", str(root / "tools/build_hygiene.py"),
             *command, "--background", "--reservation", reservation],
            cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            **kwargs,
        )
    except OSError as error:
        with ExitStack() as handles:
            if (acquire_worker(target, handles) and plain(state)
                    and state.read_text(encoding="utf-8") == reservation):
                state.unlink()
                log_report(target, dict(timestamp=now, reclaimed_bytes=0,
                                        removed_worktrees=[], errors=[str(error)]))
        raise


BEGIN = b"# BEGIN ELNATH BUILD HYGIENE"
END = b"# END ELNATH BUILD HYGIENE"
HOOK = b"""
if test -f tools/build_hygiene.py && test "${ELNATH_NO_BUILD_HYGIENE:-}" != 1; then
    if command -v python3 >/dev/null 2>&1 && python3 -c "import sys" >/dev/null 2>&1; then
        python3 -I -B tools/build_hygiene.py post-build || :
    elif command -v python >/dev/null 2>&1; then
        python -I -B tools/build_hygiene.py post-build || :
    fi
fi
"""


def install_hooks(root):
    common = Path(git(root, "rev-parse", "--path-format=absolute", "--git-common-dir").strip())
    hooks = Path(git(root, "rev-parse", "--path-format=absolute", "--git-path", "hooks").strip())
    if not safe_root(hooks, PROTECTED) or hooks.resolve() != (common / "hooks").resolve():
        raise OSError(f"unsafe hook directory: {hooks}")
    hooks.mkdir(exist_ok=True)
    hook = hooks / "post-merge"
    if not plain(hook):
        raise OSError(f"linked hook: {hook}")
    data, mode = b"#!/bin/sh\n", 0o755
    if hook.exists():
        info = hook.stat()
        mode = stat.S_IMODE(info.st_mode)
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise OSError(f"unsafe hook: {hook}")
        data = hook.read_bytes()
        # Git for Windows recognizes a shell script by its shebang. NTFS
        # does not expose the POSIX executable bit through stat().
        if not data.startswith(b"#!") or (os.name != "nt" and not mode & stat.S_IXUSR):
            raise OSError(f"disabled or unsupported hook: {hook}")
    first, _, body = data.partition(b"\n")
    interpreter = first[2:].split()
    if interpreter and interpreter[0].endswith(b"/env"):
        interpreter = interpreter[1:]
    if not interpreter or interpreter[0].split(b"/")[-1] not in (b"sh", b"bash", b"dash", b"zsh"):
        raise OSError(f"cannot add shell commands to {hook}")
    if BEGIN in body or END in body:
        lines = body.splitlines(keepends=True)
        markers = [i for i, line in enumerate(lines) if line.rstrip(b"\r\n") in (BEGIN, END)]
        if (len(markers) != 2 or not lines[markers[0]].startswith(BEGIN)
                or not lines[markers[1]].startswith(END)):
            raise OSError(f"malformed hygiene block in {hook}")
        body = b"".join(lines[:markers[0]] + lines[markers[1] + 1:])
    updated = first + b"\n" + BEGIN + HOOK + END + b"\n" + body
    if updated != data:
        atomic_write(hook, updated, mode)
    print("Periodic mode: python -I -B tools/build_hygiene.py watch --interval-minutes 10")


def nonnegative(value):
    number = float(value)
    if not math.isfinite(number) or number < 0:
        raise argparse.ArgumentTypeError("expected a finite nonnegative number")
    return number


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("install-hooks", help="update post-merge and print the periodic command")
    post = commands.add_parser("post-build", help="schedule a low-priority self-heal")
    post.add_argument("--cooldown-minutes", type=nonnegative, default=10)
    post.add_argument("--low-disk-gb", type=nonnegative, default=40)
    post.add_argument("--sync", action="store_true")
    for command in ("clean-worktrees", "clean-rust-cache", "self-heal", "watch"):
        sub = commands.add_parser(command)
        sub.add_argument("--dry-run", action="store_true")
        sub.add_argument("--json", action="store_true")
        sub.add_argument("--max-sweep-seconds", type=nonnegative, default=MAX_SWEEP_SECONDS,
                         help="shared Cargo lock budget per sweep (default: 15 seconds)")
        sub.add_argument("--protect", action="extend", nargs="+", default=[], metavar="NAME")
        sub.add_argument("--protect-path", action="append", type=lambda v: absolute(Path(v)), default=[])
        if command != "clean-rust-cache":
            sub.add_argument("--extra-roots", type=lambda v: absolute(Path(v)), action="extend", nargs="+", default=[])
            sub.add_argument("--min-age-minutes", type=nonnegative, default=15)
            sub.add_argument("--orphan-age-hours", type=nonnegative, default=24)
            sub.add_argument("--include-empty-branches", action="store_true")
            sub.add_argument("--branch-prefix", action="append", default=[])
            sub.add_argument("--force-dirty", action="store_true")
            sub.add_argument("--prune-merged-branches", action="store_true")
        if command != "clean-worktrees":
            sub.add_argument("--force-age-evict", action="store_true")
            sub.add_argument("--cache-max-age-hours", type=nonnegative, default=48)
            sub.add_argument("--cache-max-gb", type=nonnegative, default=12)
            sub.add_argument("--all-worktrees", action="store_true", help="include linked Cargo caches")
        if command == "watch":
            sub.add_argument("--interval-minutes", type=nonnegative, default=10)
        if command == "self-heal":
            sub.add_argument("--reservation", help=argparse.SUPPRESS)
            sub.add_argument("--background", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args(argv)
    if getattr(args, "interval_minutes", 1) <= 0:
        parser.error("--interval-minutes must be positive")
    if any(not prefix.strip("/") or not prefix.endswith("/") for prefix in getattr(args, "branch_prefix", [])):
        parser.error("--branch-prefix must be a nonempty namespace ending in /")
    args.names = PROTECTED | {name.casefold() for name in getattr(args, "protect", [])}
    return args


def main(argv=None):
    args = parse_args(argv)
    try:
        if not safe_root(ROOT, args.names):
            raise OSError(f"protected checkout: {ROOT}")
        if args.command == "install-hooks":
            install_hooks(ROOT)
            return 0
        if args.command == "post-build":
            result = trigger_post_build(ROOT, cooldown_minutes=args.cooldown_minutes,
                                        low_disk_gb=args.low_disk_gb, sync=args.sync)
            if result:
                print(json.dumps(result))
                return int(bool(result["errors"]))
            return 0
        if getattr(args, "background", False) and os.name == "posix":
            os.nice(10)
        while True:
            result = sweep(ROOT, args)
            print(json.dumps(result, indent=None if args.json else 2), flush=True)
            if args.command != "watch":
                return int(bool(result["errors"]))
            time.sleep(args.interval_minutes * 60)
    except KeyboardInterrupt:
        return 130
    except OSError as error:
        print(f"build_hygiene: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
