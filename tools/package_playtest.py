#!/usr/bin/env python3
"""Stage, checksum, verify, and manifest a reproducible Windows x86_64 playtest release.

    python -I -B tools/package_playtest.py ^
        --tag v0.1.0-playtest.1 ^
        --client-bin target/release/elnath_client.exe ^
        --server-bin target/release/elnath_server.exe ^
        --repo-root . ^
        --out-dir C:/Temp/elnath-out

Pure Python standard library. Produces inside ``--out-dir``:
- ``elnath-<tag>-windows-x86_64/`` (staged directory + inner ``SHA256SUMS.txt``)
- ``elnath-<tag>-windows-x86_64.zip`` (deterministic archive)
- ``SHA256SUMS.txt`` (outer checksum for the zip)
- ``release_manifest.json`` (deterministic release metadata)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        from audit_provenance import TEXT_CRLF_SUFFIXES
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    from audit_provenance import TEXT_CRLF_SUFFIXES

PLATFORM = "windows-x86_64"
PROVENANCE_REL = "assets/PROVENANCE.json"
INNER_SUMS_NAME = "SHA256SUMS.txt"
OUTER_SUMS_NAME = "SHA256SUMS.txt"
MANIFEST_NAME = "release_manifest.json"
MANIFEST_SCHEMA_VERSION = 1

STAGED_CLIENT_NAME = "elnath_client.exe"
STAGED_SERVER_NAME = "elnath_server.exe"
REQUIRED_DOCS = ("LICENSE", "README.md")
OPTIONAL_DOCS = ("NOTICE", "THANKS.md")

APPROVED_ASSET_LICENSES = frozenset({"MIT", "Apache-2.0", "CC0-1.0"})
REQUIRED_PROVENANCE_FIELDS = frozenset({"sha256", "license", "origin", "author"})
OPTIONAL_PROVENANCE_FIELDS = frozenset({"generator"})
CRLF_NORMALIZED_SUFFIXES = frozenset(TEXT_CRLF_SUFFIXES)

FORBIDDEN_EXACT_NAMES = frozenset({
    "start.html",
    "thumbs.db",
    ".ds_store",
    "desktop.ini",
    ".env",
})
FORBIDDEN_SUFFIXES = frozenset({
    ".ajian",
    ".env",
    ".journal",
    ".key",
    ".mark",
    ".pdb",
    ".pem",
    ".save",
    ".seats",
})

TAG_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")

HASH_CHUNK_BYTES = 1024 * 1024
COPY_CHUNK_BYTES = 1024 * 1024
ZIP_COMPRESS_LEVEL = 6
REPRODUCIBLE_ZIP_DATE_TIME = (1980, 1, 1, 0, 0, 0)
ZIP_UNIX_CREATE_SYSTEM = 3
ZIP_FILE_MODE_REGULAR = 0o100644
ZIP_FILE_MODE_EXECUTABLE = 0o100755


class PackagingError(Exception):
    """Raised when validation, staging, archiving, or verification fails."""


def _unique_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise PackagingError(f"duplicate JSON key {key!r} in {PROVENANCE_REL}")
        result[key] = value
    return result


def validate_tag(tag: str) -> str:
    """Validate a release tag so archive and stage names stay safe and portable."""
    if not isinstance(tag, str) or not TAG_RE.fullmatch(tag) or ".." in tag:
        raise PackagingError(
            f"invalid release tag {tag!r}: must match {TAG_RE.pattern} without '..'"
        )
    return tag


def is_forbidden_filename(path_str: str) -> str | None:
    """Return a rejection reason if any path component is forbidden/private."""
    normalized = path_str.replace("\\", "/")
    parts = [part for part in normalized.split("/") if part and part != "."]
    if not parts:
        return "empty path"
    for part in parts:
        lower = part.lower()
        if lower in FORBIDDEN_EXACT_NAMES or lower.startswith(".env."):
            return f"forbidden filename {part!r}"
        for suffix in FORBIDDEN_SUFFIXES:
            if lower.endswith(suffix):
                return f"forbidden extension {suffix!r} in {part!r}"
    return None


def _normalize_repo_rel(raw: object, where: str) -> str:
    if not isinstance(raw, str) or not raw or "\\" in raw or ":" in raw or "\x00" in raw:
        raise PackagingError(f"{where}: expected normalized POSIX relative path, got {raw!r}")
    pure = PurePosixPath(raw)
    if pure.is_absolute() or ".." in pure.parts or str(pure) != raw or raw == ".":
        raise PackagingError(f"{where}: path must stay normalized inside repo, got {raw!r}")
    return raw


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(HASH_CHUNK_BYTES):
            digest.update(chunk)
    return digest.hexdigest()


def _sha256_provenance_file(path: Path) -> str:
    """Match tools/audit_provenance.py CRLF normalization for TEXT_CRLF_SUFFIXES."""
    if path.suffix.lower() in CRLF_NORMALIZED_SUFFIXES:
        data = path.read_bytes().replace(b"\r\n", b"\n")
        return hashlib.sha256(data).hexdigest()
    return _sha256_file(path)


def _is_reparse_or_symlink(path: Path) -> bool:
    """Return True if path is a symlink or a Windows NTFS junction/reparse point."""
    try:
        info = os.lstat(path)
    except (FileNotFoundError, NotADirectoryError):
        return False
    if stat.S_ISLNK(info.st_mode):
        return True
    file_attrs = getattr(info, "st_file_attributes", 0)
    if file_attrs & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400):
        return True
    if hasattr(path, "is_junction") and path.is_junction():
        return True
    return False


def _has_extended_or_unc_prefix(path: Path) -> bool:
    """Return True if path uses Windows extended/device (\\\\?\\, \\\\.\\) or UNC syntax."""
    raw = str(path)
    if raw.startswith(("\\\\", "\\??\\", "//")):
        return True
    if os.name == "nt" and os.path.abspath(path).startswith("\\\\"):
        return True
    return False


def _same_file(first: Path, second: Path) -> bool:
    try:
        return os.path.samefile(first, second)
    except OSError:
        return False


def _nearest_existing_ancestor(path: Path) -> Path | None:
    for candidate in (path, *path.parents):
        try:
            if candidate.exists():
                return candidate
        except OSError:
            continue
    return None


def _is_within_existing_dir(candidate: Path, existing_dir: Path) -> bool:
    """Return True if candidate's nearest existing ancestor is inside existing_dir."""
    nearest = _nearest_existing_ancestor(candidate)
    if nearest is None:
        return False
    return any(_same_file(anc, existing_dir) for anc in (nearest, *nearest.parents))


def _assert_no_reparse_in_tree(root: Path, label: str) -> None:
    """Refuse trees containing symlinks or Windows junctions/reparse points."""
    if _is_reparse_or_symlink(root):
        raise PackagingError(f"{label} must not be a symlink or reparse point: {root}")
    if not root.exists() or not root.is_dir():
        return
    pending = [root]
    while pending:
        folder = pending.pop()
        with os.scandir(folder) as entries:
            for entry in entries:
                entry_path = Path(entry.path)
                if _is_reparse_or_symlink(entry_path):
                    raise PackagingError(
                        f"{label} contains a symlink or reparse point: {entry_path}"
                    )
                if entry.is_dir(follow_symlinks=False):
                    pending.append(entry_path)


def _check_regular_file(path: Path, label: str, *, allow_empty: bool = False) -> Path:
    if _is_reparse_or_symlink(path):
        raise PackagingError(f"{label} must not be a symlink or reparse point: {path}")
    if not path.exists():
        raise PackagingError(f"{label} does not exist: {path}")
    if not path.is_file():
        raise PackagingError(f"{label} is not a regular file: {path}")
    if not allow_empty and path.stat().st_size == 0:
        raise PackagingError(f"{label} is empty (0 bytes): {path}")
    return path


def _check_regular_file_within(root: Path, rel_posix: str, label: str, *, allow_empty: bool = True) -> Path:
    if _is_reparse_or_symlink(root):
        raise PackagingError(f"{label} root must not be a symlink or reparse point: {root}")
    root_resolved = root.resolve()
    candidate = root / Path(*PurePosixPath(rel_posix).parts)
    # Check every path component between root and candidate for symlinks or reparse points.
    current = root
    for part in PurePosixPath(rel_posix).parts:
        current = current / part
        if _is_reparse_or_symlink(current):
            raise PackagingError(f"{label} traverses a symlink or reparse point at {current}")
    _check_regular_file(candidate, label, allow_empty=allow_empty)
    resolved = candidate.resolve()
    if not resolved.is_relative_to(root_resolved):
        raise PackagingError(f"{label} escapes repository root: {rel_posix}")
    return candidate


def validate_binary(path: Path, role: str) -> Path:
    """Validate that a client or server binary exists, is regular, non-empty, and safe."""
    _check_regular_file(path, f"{role} binary", allow_empty=False)
    reason = is_forbidden_filename(path.name)
    if reason is not None:
        raise PackagingError(f"{role} binary rejected ({reason}): {path.name}")
    return path


def validate_provenance_and_assets(repo_root: Path) -> list[str]:
    """Validate assets/PROVENANCE.json and every file under assets/.

    Returns the sorted list of POSIX relative paths under ``assets/`` to stage
    (including ``assets/PROVENANCE.json`` itself).
    """
    if _is_reparse_or_symlink(repo_root) or not repo_root.exists() or not repo_root.is_dir():
        raise PackagingError(f"repository root is not a regular directory: {repo_root}")

    assets_dir = repo_root / "assets"
    if _is_reparse_or_symlink(assets_dir) or not assets_dir.is_dir():
        raise PackagingError(f"missing assets directory under {repo_root}")

    provenance_path = _check_regular_file_within(
        repo_root, PROVENANCE_REL, PROVENANCE_REL, allow_empty=False
    )
    try:
        raw_text = provenance_path.read_text(encoding="utf-8")
        records = json.loads(raw_text, object_pairs_hook=_unique_object)
    except (OSError, ValueError) as exc:
        raise PackagingError(f"failed to parse {PROVENANCE_REL}: {exc}") from exc

    if not isinstance(records, dict) or not records:
        raise PackagingError(f"{PROVENANCE_REL} must be a non-empty JSON object")

    errors: list[str] = []
    disk_assets: set[str] = set()
    assets_resolved = assets_dir.resolve()

    for dirpath, dirnames, filenames in os.walk(assets_dir, followlinks=False):
        dirnames.sort()
        filenames.sort()
        current_dir = Path(dirpath)
        for dirname in list(dirnames):
            sub = current_dir / dirname
            rel = sub.relative_to(repo_root).as_posix()
            if _is_reparse_or_symlink(sub):
                errors.append(f"{rel}: symlink or reparse directory is not allowed under assets/")
                dirnames.remove(dirname)
                continue
            reason = is_forbidden_filename(rel)
            if reason is not None:
                errors.append(f"{rel}: {reason}")
        for filename in filenames:
            file_path = current_dir / filename
            rel = file_path.relative_to(repo_root).as_posix()
            reason = is_forbidden_filename(rel)
            if reason is not None:
                errors.append(f"{rel}: {reason}")
                continue
            if _is_reparse_or_symlink(file_path):
                errors.append(f"{rel}: symlink or reparse file is not allowed under assets/")
                continue
            if not file_path.is_file():
                errors.append(f"{rel}: non-regular file under assets/")
                continue
            if not file_path.resolve().is_relative_to(assets_resolved):
                errors.append(f"{rel}: escapes assets/ directory")
                continue
            if rel != PROVENANCE_REL:
                disk_assets.add(rel)

    manifest_assets_under_dir: set[str] = set()
    allowed_fields = REQUIRED_PROVENANCE_FIELDS | OPTIONAL_PROVENANCE_FIELDS

    for raw_key in sorted(records.keys()):
        try:
            key = _normalize_repo_rel(raw_key, PROVENANCE_REL)
        except PackagingError as exc:
            errors.append(str(exc))
            continue

        reason = is_forbidden_filename(key)
        if reason is not None:
            errors.append(f"{key}: {reason}")
            continue

        record = records[raw_key]
        if not isinstance(record, dict):
            errors.append(f"{key}: provenance entry must be a JSON object")
            continue

        unknown = sorted(set(record.keys()) - allowed_fields)
        if unknown:
            errors.append(f"{key}: unknown provenance fields {unknown}")

        missing_or_blank = [
            field for field in sorted(REQUIRED_PROVENANCE_FIELDS)
            if not isinstance(record.get(field), str) or not record[field].strip()
        ]
        if missing_or_blank:
            errors.append(f"{key}: missing or invalid fields {missing_or_blank}")
            continue

        if "generator" in record:
            raw_generator = record["generator"]
            if not isinstance(raw_generator, str) or not raw_generator.strip():
                errors.append(f"{key}: invalid generator field")
            else:
                try:
                    gen_rel = _normalize_repo_rel(raw_generator, f"{key} generator")
                    _check_regular_file_within(
                        repo_root, gen_rel, f"generator {gen_rel}", allow_empty=False
                    )
                except PackagingError as exc:
                    errors.append(f"{key}: invalid generator ({exc})")

        if record["license"] not in APPROVED_ASSET_LICENSES:
            errors.append(f"{key}: unapproved asset license {record['license']!r}")

        expected_sha = record["sha256"]
        if not SHA256_RE.fullmatch(expected_sha):
            errors.append(f"{key}: invalid sha256 format {expected_sha!r}")
            continue

        try:
            asset_path = _check_regular_file_within(repo_root, key, f"tracked asset {key}")
        except PackagingError as exc:
            errors.append(f"{key}: missing tracked asset ({exc})")
            continue

        actual_sha = _sha256_provenance_file(asset_path)
        if actual_sha != expected_sha:
            errors.append(f"{key}: SHA-256 mismatch (expected {expected_sha}, got {actual_sha})")

        if key.startswith("assets/"):
            manifest_assets_under_dir.add(key)

    untracked = sorted(disk_assets - manifest_assets_under_dir)
    for rel in untracked:
        errors.append(f"{rel}: untracked file under assets/ missing from {PROVENANCE_REL}")

    if errors:
        joined = "\n  - ".join(errors)
        raise PackagingError(f"asset provenance validation failed:\n  - {joined}")

    return sorted(manifest_assets_under_dir | {PROVENANCE_REL})


def _collect_docs(repo_root: Path) -> list[str]:
    docs: list[str] = []
    for name in REQUIRED_DOCS:
        _check_regular_file_within(repo_root, name, f"required document {name}", allow_empty=False)
        docs.append(name)
    for name in OPTIONAL_DOCS:
        candidate = repo_root / name
        if candidate.exists() or _is_reparse_or_symlink(candidate):
            _check_regular_file_within(
                repo_root, name, f"optional document {name}", allow_empty=False
            )
            docs.append(name)
    return sorted(docs)


def _format_sha256sums(entries: list[tuple[str, str]]) -> bytes:
    """Format sorted (rel_posix, sha256) pairs as UTF-8 LF without BOM."""
    lines = [f"{digest}  {rel}" for rel, digest in entries]
    return ("\n".join(lines) + "\n").encode("utf-8")


def _parse_sha256sums(raw: bytes, label: str) -> list[tuple[str, str]]:
    if raw.startswith(b"\xef\xbb\xbf"):
        raise PackagingError(f"{label} must not contain a UTF-8 BOM")
    if b"\r" in raw:
        raise PackagingError(f"{label} must use LF line endings only")
    if not raw or not raw.endswith(b"\n"):
        raise PackagingError(f"{label} must be non-empty and end with LF")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise PackagingError(f"{label} is not valid UTF-8: {exc}") from exc

    parsed: list[tuple[str, str]] = []
    seen: set[str] = set()
    for lineno, line in enumerate(text.splitlines(), start=1):
        if "  " not in line:
            raise PackagingError(f"{label}:{lineno}: malformed checksum line")
        digest, rel = line.split("  ", 1)
        if not SHA256_RE.fullmatch(digest):
            raise PackagingError(f"{label}:{lineno}: invalid SHA-256 digest {digest!r}")
        rel = _normalize_repo_rel(rel, f"{label}:{lineno}")
        if rel in seen:
            raise PackagingError(f"{label}:{lineno}: duplicate entry {rel!r}")
        seen.add(rel)
        parsed.append((rel, digest))

    rels = [rel for rel, _ in parsed]
    if rels != sorted(rels):
        raise PackagingError(f"{label} entries are not sorted lexicographically")
    return parsed


def _write_reproducible_zip(stage_dir: Path, zip_path: Path, staged_rels: list[str]) -> None:
    with zipfile.ZipFile(
        zip_path,
        "w",
        compression=zipfile.ZIP_DEFLATED,
        compresslevel=ZIP_COMPRESS_LEVEL,
    ) as zf:
        for rel in sorted(staged_rels):
            src = stage_dir / Path(*PurePosixPath(rel).parts)
            mode = (
                ZIP_FILE_MODE_EXECUTABLE
                if rel in {STAGED_CLIENT_NAME, STAGED_SERVER_NAME}
                else ZIP_FILE_MODE_REGULAR
            )
            info = zipfile.ZipInfo(filename=rel, date_time=REPRODUCIBLE_ZIP_DATE_TIME)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = ZIP_UNIX_CREATE_SYSTEM
            info.external_attr = (mode & 0xFFFF) << 16
            with src.open("rb") as reader, zf.open(info, "w") as writer:
                shutil.copyfileobj(reader, writer, length=COPY_CHUNK_BYTES)


def verify_release_archive(
    zip_path: Path,
    outer_sums_path: Path,
    stage_dir: Path | None = None,
) -> dict[str, object]:
    """Verify zip CRC integrity, member hygiene, inner SHA256SUMS.txt, and outer SHA256SUMS.txt."""
    _check_regular_file(zip_path, "release zip", allow_empty=False)
    _check_regular_file(outer_sums_path, f"outer {OUTER_SUMS_NAME}", allow_empty=False)

    outer_entries = _parse_sha256sums(outer_sums_path.read_bytes(), f"outer {OUTER_SUMS_NAME}")
    if len(outer_entries) != 1:
        raise PackagingError(
            f"outer {OUTER_SUMS_NAME} must contain exactly 1 entry, got {len(outer_entries)}"
        )
    outer_rel, expected_zip_sha = outer_entries[0]
    if outer_rel != zip_path.name:
        raise PackagingError(
            f"outer {OUTER_SUMS_NAME} references {outer_rel!r}, expected {zip_path.name!r}"
        )
    actual_zip_sha = _sha256_file(zip_path)
    if actual_zip_sha != expected_zip_sha:
        raise PackagingError(
            f"outer {OUTER_SUMS_NAME} mismatch for {zip_path.name}: "
            f"expected {expected_zip_sha}, got {actual_zip_sha}"
        )

    try:
        zf = zipfile.ZipFile(zip_path, "r")
    except zipfile.BadZipFile as exc:
        raise PackagingError(f"invalid zip archive {zip_path}: {exc}") from exc

    with zf:
        bad_member = zf.testzip()
        if bad_member is not None:
            raise PackagingError(f"zip CRC/integrity check failed on member {bad_member!r}")

        infos = zf.infolist()
        member_names: list[str] = []
        seen_members: set[str] = set()
        for info in infos:
            name = info.filename
            if info.is_dir():
                raise PackagingError(f"unexpected directory entry in zip: {name!r}")
            normalized = _normalize_repo_rel(name, "zip member")
            if normalized in seen_members:
                raise PackagingError(f"duplicate zip member {normalized!r}")
            seen_members.add(normalized)
            reason = is_forbidden_filename(normalized)
            if reason is not None:
                raise PackagingError(f"zip contains forbidden file {normalized!r} ({reason})")
            unix_mode = info.external_attr >> 16
            if stat.S_ISLNK(unix_mode):
                raise PackagingError(f"zip contains symlink entry {normalized!r}")
            member_names.append(normalized)

        if member_names != sorted(member_names):
            raise PackagingError("zip archive members are not sorted lexicographically")
        if INNER_SUMS_NAME not in seen_members:
            raise PackagingError(f"zip archive is missing inner {INNER_SUMS_NAME}")

        inner_raw = zf.read(INNER_SUMS_NAME)
        inner_entries = _parse_sha256sums(inner_raw, f"inner {INNER_SUMS_NAME}")
        expected_payload_names = sorted(seen_members - {INNER_SUMS_NAME})
        inner_names = [rel for rel, _ in inner_entries]
        if inner_names != expected_payload_names:
            raise PackagingError(
                f"inner {INNER_SUMS_NAME} file list does not match zip payload members"
            )

        if stage_dir is not None:
            _assert_no_reparse_in_tree(stage_dir, "stage directory")

        for rel, expected_digest in inner_entries:
            digest = hashlib.sha256()
            with zf.open(rel, "r") as handle:
                while chunk := handle.read(HASH_CHUNK_BYTES):
                    digest.update(chunk)
            actual_digest = digest.hexdigest()
            if actual_digest != expected_digest:
                raise PackagingError(
                    f"inner {INNER_SUMS_NAME} mismatch for {rel}: "
                    f"expected {expected_digest}, got {actual_digest}"
                )
            if stage_dir is not None:
                staged_file = stage_dir / Path(*PurePosixPath(rel).parts)
                if _is_reparse_or_symlink(staged_file) or not staged_file.is_file():
                    raise PackagingError(f"staged file missing or symlink during verification: {rel}")
                staged_digest = _sha256_file(staged_file)
                if staged_digest != expected_digest:
                    raise PackagingError(
                        f"staged file mismatch for {rel}: expected {expected_digest}, got {staged_digest}"
                    )

        if stage_dir is not None:
            staged_all = sorted(
                p.relative_to(stage_dir).as_posix()
                for p in stage_dir.rglob("*")
                if p.is_file() or _is_reparse_or_symlink(p)
            )
            if staged_all != member_names:
                raise PackagingError("staged directory file set does not match zip member set")

        inner_sha256 = hashlib.sha256(inner_raw).hexdigest()

    return {
        "archive_name": zip_path.name,
        "archive_sha256": actual_zip_sha,
        "archive_size_bytes": zip_path.stat().st_size,
        "inner_sha256sums_sha256": inner_sha256,
        "payload_file_count": len(inner_entries),
        "zip_member_count": len(member_names),
        "zip_verified": True,
    }


def package_playtest(
    *,
    tag: str,
    client_bin: Path,
    server_bin: Path,
    repo_root: Path,
    out_dir: Path,
    force_clean: bool = False,
) -> dict[str, object]:
    """Validate inputs, stage files, write checksums and zip, verify, and emit manifest."""
    clean_tag = validate_tag(tag)
    if _has_extended_or_unc_prefix(repo_root):
        raise PackagingError(
            f"repository root must not use extended-length, device, or UNC path syntax: {repo_root}"
        )
    if _has_extended_or_unc_prefix(out_dir):
        raise PackagingError(
            f"--out-dir must not use extended-length, device, or UNC path syntax: {out_dir}"
        )
    if _is_reparse_or_symlink(repo_root):
        raise PackagingError(f"repository root must not be a symlink or reparse point: {repo_root}")
    if not repo_root.exists() or not repo_root.is_dir():
        raise PackagingError(f"repository root is not a regular directory: {repo_root}")

    repo_abs = Path(os.path.abspath(repo_root))
    out_abs = Path(os.path.abspath(out_dir))
    repo_existing_ancestors = [p for p in (repo_abs, *repo_abs.parents) if p.exists()]
    for component in (out_abs, *out_abs.parents):
        if (
            not _is_reparse_or_symlink(component)
            and component.exists()
            and any(_same_file(component, anc) for anc in repo_existing_ancestors)
        ):
            break
        if _is_reparse_or_symlink(component):
            raise PackagingError(
                f"--out-dir must not be or traverse a symlink or reparse point: {out_dir}"
            )
    if out_abs.exists() and not out_abs.is_dir():
        raise PackagingError(f"--out-dir is not a directory: {out_dir}")

    repo_resolved = repo_root.resolve()
    out_resolved = out_dir.resolve()

    if _is_within_existing_dir(out_abs, repo_root) or out_resolved.is_relative_to(repo_resolved):
        raise PackagingError(
            f"--out-dir must live outside the repository root ({repo_resolved}): {out_dir}"
        )

    client_path = validate_binary(client_bin, "client")
    server_path = validate_binary(server_bin, "server")
    docs = _collect_docs(repo_root)
    asset_rels = validate_provenance_and_assets(repo_root)

    archive_stem = f"elnath-{clean_tag}-{PLATFORM}"
    stage_dir = out_dir / archive_stem
    if _is_reparse_or_symlink(stage_dir):
        raise PackagingError(
            f"stage directory must not be a symlink or reparse point: {stage_dir}"
        )
    stage_resolved = stage_dir.resolve()
    if (stage_dir.exists() and _is_within_existing_dir(repo_abs, stage_dir)) or (
        repo_resolved.is_relative_to(stage_resolved)
    ):
        raise PackagingError(f"stage directory would overlap repository root: {stage_dir}")
    if (stage_dir.exists() and _is_within_existing_dir(client_path, stage_dir)) or (
        client_path.resolve().is_relative_to(stage_resolved)
    ):
        raise PackagingError(f"stage directory would overwrite client binary: {stage_dir}")
    if (stage_dir.exists() and _is_within_existing_dir(server_path, stage_dir)) or (
        server_path.resolve().is_relative_to(stage_resolved)
    ):
        raise PackagingError(f"stage directory would overwrite server binary: {stage_dir}")

    zip_path = out_dir / f"{archive_stem}.zip"
    outer_sums_path = out_dir / OUTER_SUMS_NAME
    manifest_path = out_dir / MANIFEST_NAME

    for target in (zip_path, outer_sums_path, manifest_path):
        if _is_reparse_or_symlink(target):
            raise PackagingError(
                f"output artifact must not be a symlink or reparse point: {target}"
            )
        if target.exists() and not target.is_file():
            raise PackagingError(
                f"output artifact path is not a regular file: {target}"
            )

    for role, bin_path in (("client", client_path), ("server", server_path)):
        bin_resolved = bin_path.resolve()
        for artifact in (stage_dir, zip_path, outer_sums_path, manifest_path):
            if (artifact.exists() and _same_file(bin_path, artifact)) or (
                bin_resolved == artifact.resolve()
            ):
                raise PackagingError(
                    f"{role} binary must not coincide with output artifact: {artifact}"
                )

    if stage_dir.exists():
        if not force_clean:
            raise PackagingError(
                f"stage directory already exists (pass --force-clean to remove): {stage_dir}"
            )
        if not stage_dir.is_dir():
            stage_dir.unlink()
        else:
            _assert_no_reparse_in_tree(stage_dir, "stage directory")
            shutil.rmtree(stage_dir)
    for target in (zip_path, outer_sums_path, manifest_path):
        if target.exists():
            if not force_clean:
                raise PackagingError(
                    f"output artifact already exists (pass --force-clean to overwrite): {target}"
                )
            target.unlink()

    out_dir.mkdir(parents=True, exist_ok=True)
    stage_dir.mkdir(parents=True, exist_ok=False)

    copy_plan: list[tuple[str, Path]] = [
        (STAGED_CLIENT_NAME, client_path),
        (STAGED_SERVER_NAME, server_path),
    ]
    for doc in docs:
        copy_plan.append((doc, repo_root / doc))
    for asset_rel in asset_rels:
        copy_plan.append((asset_rel, repo_root / Path(*PurePosixPath(asset_rel).parts)))

    copy_plan.sort(key=lambda item: item[0])

    payload_entries: list[tuple[str, str]] = []
    manifest_files: list[dict[str, object]] = []
    file_index: dict[str, dict[str, object]] = {}

    try:
        for rel_posix, src in copy_plan:
            reason = is_forbidden_filename(rel_posix)
            if reason is not None:
                raise PackagingError(f"refusing to stage forbidden file {rel_posix!r} ({reason})")
            dest = stage_dir / Path(*PurePosixPath(rel_posix).parts)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src, dest)
            digest = _sha256_file(dest)
            size_bytes = dest.stat().st_size
            payload_entries.append((rel_posix, digest))
            entry_meta: dict[str, object] = {
                "path": rel_posix,
                "sha256": digest,
                "size_bytes": size_bytes,
            }
            manifest_files.append(entry_meta)
            file_index[rel_posix] = entry_meta

        inner_sums_bytes = _format_sha256sums(payload_entries)
        inner_sums_path = stage_dir / INNER_SUMS_NAME
        inner_sums_path.write_bytes(inner_sums_bytes)

        all_staged_rels = sorted([rel for rel, _ in payload_entries] + [INNER_SUMS_NAME])
        _write_reproducible_zip(stage_dir, zip_path, all_staged_rels)

        zip_sha = _sha256_file(zip_path)
        outer_sums_path.write_bytes(_format_sha256sums([(zip_path.name, zip_sha)]))

        verified = verify_release_archive(zip_path, outer_sums_path, stage_dir=stage_dir)

        manifest: dict[str, object] = {
            "archive_name": verified["archive_name"],
            "archive_sha256": verified["archive_sha256"],
            "archive_size_bytes": verified["archive_size_bytes"],
            "archive_stem": archive_stem,
            "assets_verified_count": len(asset_rels) - 1,
            "binaries": {
                "client": {
                    "sha256": file_index[STAGED_CLIENT_NAME]["sha256"],
                    "size_bytes": file_index[STAGED_CLIENT_NAME]["size_bytes"],
                    "staged_path": STAGED_CLIENT_NAME,
                },
                "server": {
                    "sha256": file_index[STAGED_SERVER_NAME]["sha256"],
                    "size_bytes": file_index[STAGED_SERVER_NAME]["size_bytes"],
                    "staged_path": STAGED_SERVER_NAME,
                },
            },
            "docs": docs,
            "files": manifest_files,
            "inner_sha256sums_sha256": verified["inner_sha256sums_sha256"],
            "outer_sha256sums_file": OUTER_SUMS_NAME,
            "payload_file_count": verified["payload_file_count"],
            "platform": PLATFORM,
            "provenance_manifest": PROVENANCE_REL,
            "schema_version": MANIFEST_SCHEMA_VERSION,
            "stage_dir": archive_stem,
            "tag": clean_tag,
            "zip_member_count": verified["zip_member_count"],
            "zip_verified": verified["zip_verified"],
        }
        manifest_bytes = (json.dumps(manifest, indent=2, sort_keys=True) + "\n").encode("utf-8")
        manifest_path.write_bytes(manifest_bytes)
        return manifest
    except BaseException:
        for partial in (zip_path, outer_sums_path, manifest_path):
            if not _is_reparse_or_symlink(partial) and partial.exists() and partial.is_file():
                partial.unlink(missing_ok=True)
        if stage_dir.exists() and not _is_reparse_or_symlink(stage_dir):
            try:
                _assert_no_reparse_in_tree(stage_dir, "stage directory")
            except PackagingError:
                pass
            else:
                shutil.rmtree(stage_dir, ignore_errors=True)
        raise


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Stage, checksum, verify, and manifest a reproducible Elnath Windows x86_64 playtest release.",
        allow_abbrev=False,
    )
    parser.add_argument(
        "--tag",
        required=True,
        help="Release tag, e.g. v0.1.0-playtest.1 (used in elnath-<tag>-windows-x86_64).",
    )
    parser.add_argument(
        "--client-bin",
        required=True,
        type=Path,
        help="Path to the compiled elnath_client.exe binary.",
    )
    parser.add_argument(
        "--server-bin",
        required=True,
        type=Path,
        help="Path to the compiled elnath_server.exe binary.",
    )
    parser.add_argument(
        "--repo-root",
        default=ROOT,
        type=Path,
        help="Path to the Elnath repository root (defaults to parent of tools/).",
    )
    parser.add_argument(
        "--out-dir",
        required=True,
        type=Path,
        help="Output directory for staged folder, zip archive, SHA256SUMS.txt, and release_manifest.json.",
    )
    parser.add_argument(
        "--force-clean",
        action="store_true",
        help="Remove a pre-existing stage directory and release outputs after verifying no symlinks or reparse points exist.",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        manifest = package_playtest(
            tag=args.tag,
            client_bin=args.client_bin,
            server_bin=args.server_bin,
            repo_root=args.repo_root,
            out_dir=args.out_dir,
            force_clean=args.force_clean,
        )
    except PackagingError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    print(
        json.dumps(
            {
                "archive_name": manifest["archive_name"],
                "archive_sha256": manifest["archive_sha256"],
                "archive_size_bytes": manifest["archive_size_bytes"],
                "assets_verified_count": manifest["assets_verified_count"],
                "manifest_file": MANIFEST_NAME,
                "payload_file_count": manifest["payload_file_count"],
                "status": "pass",
                "tag": manifest["tag"],
                "zip_member_count": manifest["zip_member_count"],
                "zip_verified": manifest["zip_verified"],
            },
            sort_keys=True,
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
