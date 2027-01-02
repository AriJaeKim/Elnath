#!/usr/bin/env python3
"""Merge reviewed slice branches into one rollup branch.

    python -I -B tools/rollup_merge.py --dry-run feat/a feat/b
    python -I -B tools/rollup_merge.py feat/a feat/b

Branches merge into the current HEAD in the order given, each with --no-ff.
A conflict is resolved only when every conflicting path is a configured
generated file that both sides still have. Its command rebuilds it from the
merged sources. Any other conflict stops the run and restores the starting
commit. Nothing is pushed.

Standard library and Git 2.38 or newer. Repository rules live in a JSON file
(default: tools/rollup_merge.json in the target repository). All keys are
optional:

    base               commit the rollup starts from, for {base} in post_checks
    generated_files    [{"path", "command", "check_command" (optional)}]
    ftl_locale_files   Fluent files that must share one set of unique keys
    post_checks        commands to run after all merges

Commands are argument lists run from the repository root without a shell. A
leading "python" or "python3" becomes the interpreter running this tool.

Exit codes: 0 success, 1 conflict or failed check, 2 bad input or repository
state.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile
from collections import Counter
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath

DEFAULT_CONFIG = "tools/rollup_merge.json"
DEFAULT_BASE = "origin/main"
REGULAR_MODES = {"100644", "100755"}
MAX_OUTPUT_LINES = 60
OURS, THEIRS = "2", "3"

FTL_ENTRY_RE = re.compile(r"(-?[A-Za-z][\w-]*)[ \t]*=")
FTL_ATTRIBUTE_RE = re.compile(r"[ \t]+\.([A-Za-z][\w-]*)[ \t]*=")
CONFLICT_MARKER_RE = re.compile(rb"^(?:<{7}|>{7}) ", re.M)


class UsageError(Exception):
    """Bad arguments, configuration or repository state. Nothing was changed."""


class RollupError(Exception):
    """A conflict or a failed check."""


@dataclass(frozen=True)
class Generated:
    path: str
    command: list[str]
    check_command: list[str] | None = None


@dataclass
class Config:
    base: str = DEFAULT_BASE
    generated_files: list[Generated] = field(default_factory=list)
    ftl_locale_files: list[str] = field(default_factory=list)
    post_checks: list[list[str]] = field(default_factory=list)


@dataclass(frozen=True)
class Branch:
    name: str
    tip: str


# Configuration


def repo_path(value: object, where: str) -> str:
    if not isinstance(value, str) or not value or "\\" in value or ":" in value:
        raise UsageError(f"{where}: expected a repository path with forward slashes, got {value!r}")
    path = PurePosixPath(value)
    if path.is_absolute() or ".." in path.parts or str(path) != value or value == ".":
        raise UsageError(f"{where}: path must be normalized and inside the repository, got {value!r}")
    return value


def command_list(value: object, where: str) -> list[str]:
    if not isinstance(value, list) or not value or not all(isinstance(a, str) and a for a in value):
        raise UsageError(f"{where}: expected a non-empty list of non-empty strings")
    return value


def items(data: dict, key: str) -> list:
    value = data.get(key, [])
    if not isinstance(value, list):
        raise UsageError(f"{key}: expected a list")
    return value


def reject_unknown(data: object, allowed: set[str], where: str) -> dict:
    if not isinstance(data, dict):
        raise UsageError(f"{where}: expected a JSON object")
    unknown = sorted(set(data) - allowed)
    if unknown:
        raise UsageError(f"{where}: unknown keys {', '.join(unknown)}")
    return data


def parse_config(raw_config: object) -> Config:
    data = reject_unknown(raw_config, set(Config.__dataclass_fields__), "config")
    base = data.get("base", DEFAULT_BASE)
    if not isinstance(base, str) or not base:
        raise UsageError("base: expected a commit name")
    generated = []
    for index, raw in enumerate(items(data, "generated_files")):
        where = f"generated_files[{index}]"
        entry = reject_unknown(raw, set(Generated.__dataclass_fields__), where)
        check = entry.get("check_command")
        generated.append(
            Generated(
                repo_path(entry.get("path"), f"{where}.path"),
                command_list(entry.get("command"), f"{where}.command"),
                None if check is None else command_list(check, f"{where}.check_command"),
            )
        )
    if len({g.path for g in generated}) != len(generated):
        raise UsageError("generated_files: a path is listed twice")
    return Config(
        base,
        generated,
        [repo_path(p, f"ftl_locale_files[{i}]") for i, p in enumerate(items(data, "ftl_locale_files"))],
        [command_list(c, f"post_checks[{i}]") for i, c in enumerate(items(data, "post_checks"))],
    )


def unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise UsageError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def reject_constant(token: str) -> object:
    raise UsageError(f"non-standard JSON constant {token!r}")


def load_config(root: Path, explicit: Path | None) -> Config:
    path = explicit or root / DEFAULT_CONFIG
    if explicit is None and not path.is_file():
        print(f"No {DEFAULT_CONFIG}. Every conflict will stop the rollup and no checks are configured.")
        return Config()
    try:
        raw = json.loads(
            path.read_text(encoding="utf-8"),
            object_pairs_hook=unique_object,
            parse_constant=reject_constant,
        )
        return parse_config(raw)
    except (OSError, ValueError, UsageError) as error:
        raise UsageError(f"cannot read {path}: {error}") from error


def split_command(text: str, option: str) -> list[str]:
    try:
        return command_list(shlex.split(text), option)
    except ValueError as error:
        raise UsageError(f"{option}: {error}") from error


def apply_overrides(config: Config, args: argparse.Namespace) -> None:
    if args.base:
        config.base = args.base
    if args.generated is not None:
        data = []
        for text in args.generated:
            path, separator, command = text.partition("=")
            if not separator:
                raise UsageError("--generated: expected PATH=COMMAND")
            data.append({"path": path, "command": split_command(command, "--generated")})
        config.generated_files = parse_config({"generated_files": data}).generated_files
    if args.ftl is not None:
        config.ftl_locale_files = [repo_path(p, "--ftl") for p in args.ftl]
    if args.post_check is not None:
        config.post_checks = [split_command(c, "--post-check") for c in args.post_check]


# Processes and Git


def run_process(command: list[str], cwd: Path, env: dict[str, str] | None = None) -> subprocess.CompletedProcess:
    try:
        return subprocess.run(
            command,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            encoding="utf-8",
            errors="surrogateescape",
        )
    except OSError as error:
        raise RollupError(f"cannot run {command[0]}: {error}") from error


def output_tail(result: subprocess.CompletedProcess) -> str:
    lines = (result.stdout + result.stderr).strip().splitlines()
    return "\n".join(lines[-MAX_OUTPUT_LINES:])


def clean_git_env() -> dict[str, str]:
    """Strip inherited GIT_* hook variables so child processes inspect `root`."""
    return {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}


def run_configured(root: Path, command: list[str]) -> None:
    argv = [sys.executable, *command[1:]] if command[0] in ("python", "python3") else command
    result = run_process(argv, root, env=clean_git_env())
    if result.returncode:
        raise RollupError(f"exit {result.returncode}: {shlex.join(command)}\n{output_tail(result)}")
    print(f"  ok: {shlex.join(command)}")


class Repo:
    def __init__(self, root: Path, env: dict[str, str] | None = None):
        self.root = root
        self.env = env

    def try_git(self, *args: str) -> subprocess.CompletedProcess:
        return run_process(["git", *args], self.root, self.env)

    def git(self, *args: str) -> str:
        result = self.try_git(*args)
        if result.returncode:
            raise RollupError(f"git {args[0]} failed with exit {result.returncode}\n{output_tail(result)}")
        return result.stdout

    def paths(self, *args: str) -> list[str]:
        return [p for p in self.git(*args).split("\0") if p]

    def commit(self, name: str) -> str | None:
        result = self.try_git("rev-parse", "--verify", "--quiet", "--end-of-options", f"{name}^{{commit}}")
        return result.stdout.strip() if result.returncode == 0 else None

    def head(self) -> str:
        return self.git("rev-parse", "HEAD").strip()

    def is_ancestor(self, older: str, newer: str) -> bool:
        result = self.try_git("merge-base", "--is-ancestor", older, newer)
        if result.returncode not in (0, 1):
            raise RollupError(f"cannot compare {older} and {newer}\n{output_tail(result)}")
        return result.returncode == 0

    def status(self) -> str:
        return self.git("status", "--porcelain", "--untracked-files=all").rstrip()


def open_repo(start: Path) -> Repo:
    if not start.is_dir():
        raise UsageError(f"{start} is not a directory")
    result = run_process(["git", "rev-parse", "--show-toplevel"], start)
    if result.returncode:
        raise UsageError(f"{start} is not in a Git working tree")
    return Repo(Path(result.stdout.rstrip("\n")))


def require_clean(repo: Repo) -> None:
    for name in ("MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"):
        if repo.commit(name):
            raise UsageError(f"{name} exists. Finish or abort that operation first.")
    status = repo.status()
    if status:
        raise UsageError(f"the working tree is not clean:\n{status}")


# Conflicts


@dataclass
class Conflict:
    """Unmerged index entries by path, then stage: (mode, object)."""

    entries: dict[str, dict[str, tuple[str, str]]]
    generated: list[Generated]
    blocking: list[str]


def classify(records: list[str], config: Config) -> Conflict:
    """Sort `<mode> <object> <stage>\\t<path>` records into generated and blocking paths."""
    entries: dict[str, dict[str, tuple[str, str]]] = {}
    for record in records:
        info, path = record.split("\t", 1)
        mode, blob, stage = info.split()
        entries.setdefault(path, {})[stage] = mode, blob
    by_path = {g.path: g for g in config.generated_files}
    generated, blocking = [], []
    for path, stages in sorted(entries.items()):
        # A side that deleted or retyped the file made a decision. Leave it to a person.
        both_regular = all(stages.get(s, ("", ""))[0] in REGULAR_MODES for s in (OURS, THEIRS))
        if path in by_path and both_regular:
            generated.append(by_path[path])
        else:
            blocking.append(path)
    return Conflict(entries, generated, blocking)


def describe_blocking(branch: Branch, conflict: Conflict) -> str:
    lines = [f"{branch.name} conflicts in files that need a person:"]
    lines += [f"  {path}" for path in conflict.blocking]
    if conflict.generated:
        lines.append("Generated files that also conflict: " + ", ".join(g.path for g in conflict.generated))
    return "\n".join(lines)


# Dry run


def dry_run(repo: Repo, config: Config, branches: list[Branch]) -> int:
    """Trial-merge in a throwaway object store. No ref, index or file changes."""
    objects = Path(repo.root, repo.git("rev-parse", "--git-path", "objects").rstrip("\n")).resolve()
    with tempfile.TemporaryDirectory(prefix="rollup-dry-run-") as temporary:
        env = dict(os.environ)
        inherited = env.get("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        env["GIT_ALTERNATE_OBJECT_DIRECTORIES"] = os.pathsep.join(filter(None, [str(objects), inherited]))
        env["GIT_OBJECT_DIRECTORY"] = str(Path(temporary, "objects"))
        env["GIT_INDEX_FILE"] = str(Path(temporary, "index"))
        for role in ("AUTHOR", "COMMITTER"):
            env[f"GIT_{role}_NAME"] = "rollup dry run"
            env[f"GIT_{role}_EMAIL"] = "rollup@localhost"
        Path(temporary, "objects").mkdir()
        blocked = trial_merges(Repo(repo.root, env), config, branches, repo.head())
    print("Dry run only. HEAD and the working tree are unchanged. No configured command ran.")
    if blocked:
        print(f"Blocked: {', '.join(blocked)}", file=sys.stderr)
        return 1
    return 0


def trial_merges(trial: Repo, config: Config, branches: list[Branch], head: str) -> list[str]:
    blocked = []
    for number, branch in enumerate(branches, 1):
        label = f"{number}. {branch.name} ({branch.tip[:12]})"
        if trial.is_ancestor(branch.tip, head):
            print(f"{label}: already merged, would skip")
            continue
        result = trial.try_git("merge-tree", "--write-tree", "-z", "--no-messages", head, branch.tip)
        if result.returncode not in (0, 1):
            raise RollupError(f"trial merge of {branch.name} failed\n{output_tail(result)}")
        tree, *records = [r for r in result.stdout.split("\0") if r]
        if result.returncode == 1:
            conflict = classify(records, config)
            if conflict.blocking or not conflict.generated:
                print(f"{label}: BLOCKED, left out of the later trial merges")
                print(describe_blocking(branch, conflict))
                blocked.append(branch.name)
                continue
            # The real run rebuilds these files. Any clean version works for later trials.
            trial.git("read-tree", tree)
            for generated in conflict.generated:
                mode, blob = conflict.entries[generated.path][OURS]
                trial.git("update-index", "--add", "--cacheinfo", f"{mode},{blob},{generated.path}")
            tree = trial.git("write-tree").strip()
            print(f"{label}: would regenerate {', '.join(g.path for g in conflict.generated)}")
        else:
            print(f"{label}: merges cleanly")
        head = trial.git("commit-tree", tree, "-p", head, "-p", branch.tip, "-m", "trial").strip()
    return blocked


# Real run


def regenerate(repo: Repo, targets: list[Generated]) -> None:
    """Rebuild and stage targets. Fail if a command touches any other file."""
    before_stage = set(repo.paths("ls-files", "--stage", "-z"))
    before_cached = set(repo.paths("diff", "--cached", "--name-only", "-z"))
    for target in targets:
        run_configured(repo.root, target.command)
    after_stage = set(repo.paths("ls-files", "--stage", "-z"))
    after_cached = set(repo.paths("diff", "--cached", "--name-only", "-z"))
    changed = set(repo.paths("diff", "--name-only", "-z"))
    changed.update(after_cached - before_cached)
    changed.update(record.split("\t", 1)[1] for record in (before_stage ^ after_stage) if "\t" in record)
    changed.update(repo.paths("ls-files", "--others", "--exclude-standard", "-z"))
    stray = sorted(changed - {g.path for g in targets})
    if stray:
        raise RollupError("a generated-file command changed other files:\n" + "\n".join(f"  {p}" for p in stray))
    for target in targets:
        path = repo.root / target.path
        if not path.is_file():
            raise RollupError(f"{target.path} is missing after its command ran")
        if CONFLICT_MARKER_RE.search(path.read_bytes()):
            raise RollupError(f"{target.path} still has conflict markers after its command ran")
        if target.check_command:
            run_configured(repo.root, target.check_command)
        repo.git("add", "--", target.path)


def merge_branch(repo: Repo, config: Config, branch: Branch) -> None:
    message = f"Merge {branch.name} into rollup"
    # A remembered rerere resolution would be a silent guess.
    result = repo.try_git("-c", "rerere.enabled=false", "merge", "--no-ff", "--no-edit", "-m", message, branch.tip)
    if result.returncode == 0:
        return
    conflict = classify(repo.paths("ls-files", "--unmerged", "-z"), config)
    if conflict.blocking:
        raise RollupError(describe_blocking(branch, conflict))
    if not conflict.generated:
        raise RollupError(f"git merge of {branch.name} failed\n{output_tail(result)}")
    print(f"  regenerating {', '.join(g.path for g in conflict.generated)}")
    regenerate(repo, conflict.generated)
    repo.git("commit", "-m", message)


def refresh_generated(repo: Repo, config: Config) -> None:
    """Rebuild files that merged as text but no longer match the merged sources."""
    if not config.generated_files:
        return
    regenerate(repo, config.generated_files)
    if repo.try_git("diff", "--cached", "--quiet").returncode:
        paths = ", ".join(g.path for g in config.generated_files)
        repo.git("commit", "-m", f"Regenerate {paths} after rollup")
        print(f"  committed a refresh of {paths}")


def restore(repo: Repo, config: Config, start: str) -> None:
    """Return to the starting commit. Only generated files are overwritten.

    `reset --keep` refuses to discard any other uncommitted edit.
    """
    if repo.commit("MERGE_HEAD"):
        repo.git("merge", "--abort")
    for generated in config.generated_files:
        if repo.paths("ls-files", "-z", "--", generated.path):
            repo.git("checkout", "HEAD", "--", generated.path)
    repo.git("reset", "--keep", start)
    print(f"Restored {start}.", file=sys.stderr)
    leftovers = repo.status()
    if leftovers:
        print(f"These changes were not made by a merge and were left in place:\n{leftovers}", file=sys.stderr)


def merge_all(repo: Repo, config: Config, branches: list[Branch], start: str, keep_conflict: bool) -> None:
    try:
        merged = False
        for number, branch in enumerate(branches, 1):
            label = f"{number}. {branch.name} ({branch.tip[:12]})"
            if repo.is_ancestor(branch.tip, "HEAD"):
                print(f"{label}: already merged, skipped")
                continue
            print(f"{label}: merging")
            merge_branch(repo, config, branch)
            merged = True
        if merged:
            refresh_generated(repo, config)
        missing = [b.name for b in branches if not repo.is_ancestor(b.tip, "HEAD")]
        if missing:
            raise RollupError(f"not ancestors of HEAD: {', '.join(missing)}")
    except BaseException as failure:
        if keep_conflict:
            print(f"Left as is. The rollup started at {start}.", file=sys.stderr)
            raise
        try:
            restore(repo, config, start)
        except RollupError as error:
            raise RollupError(f"{failure}\nCould not restore {start}. Inspect the tree by hand.\n{error}") from failure
        raise
    print(f"All {len(branches)} branch tips are ancestors of HEAD.")


# Checks after the merges


def ftl_keys(text: str) -> Counter[str]:
    """Count messages, terms and their attributes in one Fluent file."""
    keys: Counter[str] = Counter()
    entry = None
    for line in text.splitlines():
        if match := FTL_ENTRY_RE.match(line):
            entry = match[1]
            keys[entry] += 1
        elif entry and (match := FTL_ATTRIBUTE_RE.match(line)):
            keys[f"{entry}.{match[1]}"] += 1
    return keys


def ftl_problems(root: Path, paths: list[str]) -> list[str]:
    problems, found = [], {}
    for path in paths:
        try:
            found[path] = ftl_keys(Path(root, path).read_text(encoding="utf-8-sig"))
        except (OSError, UnicodeDecodeError) as error:
            problems.append(f"{path}: cannot read: {error}")
    every_key = set().union(*found.values())
    for path, keys in found.items():
        problems += [f"{path}: duplicate key {k}" for k, count in sorted(keys.items()) if count > 1]
        problems += [f"{path}: missing key {k}" for k in sorted(every_key - set(keys))]
    return problems


def verify(repo: Repo, config: Config, base: str) -> list[str]:
    """Run every check and return the failures."""
    head = repo.head()
    failures = ftl_problems(repo.root, config.ftl_locale_files)
    if config.ftl_locale_files and not failures:
        print(f"  ok: {len(config.ftl_locale_files)} locale files share one set of unique keys")
    for command in config.post_checks:
        try:
            run_configured(repo.root, [a.replace("{base}", base) for a in command])
        except RollupError as error:
            failures.append(str(error))
    if repo.head() != head:
        failures.append("a post check moved HEAD")
    if status := repo.status():
        failures.append(f"the working tree is not clean after the checks:\n{status}")
    return failures


# Command line


def parse_args(argv: list[str] | None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("branches", nargs="+", metavar="BRANCH", help="branch or commit, in merge order")
    parser.add_argument("--repo", type=Path, default=Path("."), help="target working tree (default: current directory)")
    parser.add_argument("--config", type=Path, help=f"JSON config (default: {DEFAULT_CONFIG} in the target)")
    parser.add_argument("--base", help="override the config's base")
    parser.add_argument(
        "--generated", action="append", metavar="PATH=COMMAND", help="replace generated_files (repeatable)"
    )
    parser.add_argument("--ftl", action="append", metavar="PATH", help="replace ftl_locale_files (repeatable)")
    parser.add_argument("--post-check", action="append", metavar="COMMAND", help="replace post_checks (repeatable)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dry-run", action="store_true", help="classify each merge without changing HEAD or files")
    mode.add_argument(
        "--keep-conflict", action="store_true", help="on failure keep finished merges and the open conflict"
    )
    return parser.parse_args(argv)


def rollup(args: argparse.Namespace) -> int:
    repo = open_repo(args.repo)
    config = load_config(repo.root, args.config)
    apply_overrides(config, args)
    require_clean(repo)
    start = repo.commit("HEAD")
    if not start:
        raise UsageError("HEAD has no commit")
    base = repo.commit(config.base)
    if not base:
        raise UsageError(f"base {config.base!r} is not a commit here")
    if not repo.is_ancestor(base, start):
        raise UsageError(f"HEAD does not contain base {config.base}. Start from it or pass --base.")
    branches = []
    for name in args.branches:
        tip = repo.commit(name)
        if not tip:
            raise UsageError(f"{name!r} is not a commit here")
        branches.append(Branch(name, tip))
    print(f"Base {config.base} ({base[:12]}), start {start}")
    if args.dry_run:
        return dry_run(repo, config, branches)
    merge_all(repo, config, branches, start, args.keep_conflict)
    print("Checks:")
    failures = verify(repo, config, base)
    print(f"HEAD {repo.head()}")
    if failures:
        raise RollupError("\n".join(failures) + f"\nThe merges are kept for inspection. The rollup started at {start}.")
    print("Rollup complete. Nothing was pushed.")
    return 0


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="backslashreplace", line_buffering=True)
    args = parse_args(argv)
    try:
        return rollup(args)
    except UsageError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    except RollupError as error:
        print(f"FAILED: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
