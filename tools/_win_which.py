"""Windows CWD-safe executable lookup shared by developer CLI wrappers."""

from __future__ import annotations

import os
from pathlib import Path
import shutil


def non_cwd_path_entries(cwd: Path) -> list[str]:
    """Return PATH entries excluding empty segments, '.', and `cwd`."""
    entries: list[str] = []
    for raw in os.environ.get("PATH", "").split(os.pathsep):
        cleaned = raw.strip().strip('"')
        if not cleaned or cleaned == os.curdir:
            continue
        try:
            if Path(cleaned).resolve() == cwd:
                continue
        except OSError:
            continue
        entries.append(cleaned)
    return entries


def resolve_non_cwd_binary(spec: str) -> Path | None:
    """Resolve an executable path; bare names never resolve to the current folder."""
    if not spec:
        return None
    if os.path.split(spec)[0]:
        found = shutil.which(spec)
        return Path(found).absolute() if found else None
    cwd = Path.cwd().resolve()
    entries = non_cwd_path_entries(cwd)
    search_path = os.pathsep.join(entries)
    found = shutil.which(spec, path=search_path)
    if found and Path(found).absolute().parent.resolve() == cwd:
        found = None
        for entry in entries:
            candidate = shutil.which(os.path.join(entry, spec))
            if candidate and Path(candidate).absolute().parent.resolve() != cwd:
                found = candidate
                break
    return Path(found).absolute() if found else None
