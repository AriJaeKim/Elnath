#!/usr/bin/env python3
"""Build and verify a reproducible Windows x86_64 Elnath playtest archive.

Standard library only. Automates staging, provenance checks, forbidden-file
rejection, deterministic inner/outer SHA256SUMS.txt generation (UTF-8 without
BOM, LF line endings), deterministic ZIP_DEFLATED packaging, full zip SHA-256
verification, and machine-readable release_manifest.json output.

    python -I -B tools/package_playtest.py \\
        --tag v0.1.0-playtest.1 \\
        --client-bin target/release/elnath_client.exe \\
        --server-bin target/release/elnath_server.exe \\
        --repo-root . \\
        --out-dir C:/Temp/elnath-release

Exit codes: 0 success, 1 validation or verification failure, 2 usage error.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import sys
import zipfile


ROOT = Path(__file__).resolve().parent.parent
MANIFEST_SCHEMA_VERSION = 1
PLATFORM_ID = "windows-x86_64"
PROVENANCE_REL_PATH = "assets/PROVENANCE.json"
SHA256SUMS_FILENAME = "SHA256SUMS.txt"
RELEASE_MANIFEST_FILENAME = "release_manifest.json"
CLIENT_STAGE_NAME = "elnath_client.exe"
SERVER_STAGE_NAME = "elnath_server.exe"

REQUIRED_DOCS = ("LICENSE", "README.md")
OPTIONAL_DOCS = ("NOTICE", "THANKS.md")

APPROVED_ASSET_LICENSES = frozenset({"MIT", "Apache-2.0", "CC0-1.0"})
REQUIRED_PROVENANCE_FIELDS = frozenset({"sha256", "license", "origin", "author"})
OPTIONAL_PROVENANCE_FIELDS = frozenset({"generator"})
CRLF_NORMALIZED_SUFFIXES = frozenset({".md", ".ftl"})

# Case-insensitive forbidden private, OS-clutter, debug, and local runtime names.
FORBIDDEN_FILENAMES = frozenset({
    "start.html",
    "thumbs.db",
    ".ds_store",
    "desktop.ini",
})
FORBIDDEN_EXTENSIONS = frozenset({
    ".ajian",
    ".pdb",
    ".save",
    ".seats",
})
FORBIDDEN_DIR_NAMES = frozenset({
    "ajian-motion-beta",
})

TAG_RE = re.compile(
    r"^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)-playtest\.(?:0|[1-9]\d*)$"
)
SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")

HASH_CHUNK_BYTES = 1 << 20  # 1 MiB
ZIP_COMPRESS_LEVEL = 6
ZIP_MIN_YEAR = 1980
DEFAULT_FIXED_ZIP_TIMESTAMP_ISO = "2026-01-01T00:00:00Z"
DEFAULT_FIXED_ZIP_TIMESTAMP = (2026, 1, 1, 0, 0, 0)
ZIP_POSIX_SYSTEM = 3
ZIP_FILE_MODE_REGULAR = 0o100644 << 16
ZIP_FILE_MODE_EXECUTABLE = 0o100755 << 16
UTF8_BOM_BYTES = b"\xef\xbb\xbf"


class UsageError(ValueError):
    """Bad CLI arguments or invalid invocation paths."""


class PackagingError(RuntimeError):
    """Validation, staging, packaging, or integrity verification failure."""


@dataclass(frozen=True)
class StagedFile:
    rel_path: str
    sha256: str
    size_bytes: int


@dataclass(frozen=True)
class PackageResult:
    tag: str
    archive_stem: str
    stage_dir: Path
    zip_path: Path
    inner_sums_path: Path
    outer_sums_path: Path
    manifest_path: Path
    zip_sha256: str
    zip_size_bytes: int
    inner_sums_sha256: str
    file_count: int
    zip_member_count: int
    asset_count: int
    manifest: dict[str, object]


def is_link_or_junction(path: Path) -> bool:
    """Return True if path is a symlink or Windows NTFS junction."""
    if path.is_symlink():
        return True
    isjunction = getattr(os.path, "isjunction", None)
    if isjunction is not None:
        try:
            return bool(isjunction(path))
        except OSError:
            return False
    return False


def is_regular_file(path: Path) -> bool:
    """Return True only for non-symlink, non-junction regular files."""
    if is_link_or_junction(path):
        return False
    try:
        st = os.lstat(path)
    except OSError:
        return False
    return stat.S_ISREG(st.st_mode)


def reject_json_constant(name: str) -> None:
    raise PackagingError(f"JSON contains unsupported constant {name!r}")


def unique_json_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise PackagingError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def parse_fixed_timestamp(raw: str) -> tuple[tuple[int, int, int, int, int, int], str]:
    """Parse an ISO-8601 UTC timestamp into a ZIP date_time tuple and canonical string."""
    text = raw.strip()
    if text.endswith("Z"):
        text = text[:-1] + "+00:00"
    try:
        dt = datetime.fromisoformat(text)
    except ValueError as exc:
        raise UsageError(f"invalid --fixed-timestamp {raw!r}: {exc}") from exc
    if dt.tzinfo is None:
        dt = dt.replace(tzinfo=timezone.utc)
    else:
        dt = dt.astimezone(timezone.utc)
    if dt.year < ZIP_MIN_YEAR or dt.year > 2107:
        raise UsageError(
            f"--fixed-timestamp year must be in {ZIP_MIN_YEAR}..2107, got {dt.year}"
        )
    # DOS timestamps in ZIP headers have 2-second granularity.
    second = dt.second - (dt.second % 2)
    dt = dt.replace(second=second, microsecond=0)
    return (
        (dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second),
        dt.strftime("%Y-%m-%dT%H:%M:%SZ"),
    )


def validate_tag(tag: str) -> str:
    if not isinstance(tag, str) or not TAG_RE.fullmatch(tag):
        raise UsageError(
            f"invalid --tag {tag!r}: expected format vX.Y.Z-playtest.N (e.g. v0.1.0-playtest.1)"
        )
    return tag


def check_forbidden_path(rel_or_name: str, context: str = "") -> None:
    """Raise PackagingError if any segment or filename is forbidden/private."""
    normalized = rel_or_name.replace("\\", "/")
    parts = [part for part in normalized.split("/") if part and part != "."]
    if not parts:
        return
    prefix = f"{context}: " if context else ""
    for directory in parts[:-1]:
        if directory.lower() in FORBIDDEN_DIR_NAMES:
            raise PackagingError(f"{prefix}forbidden directory name in {rel_or_name!r}")
    leaf = parts[-1]
    leaf_lower = leaf.lower()
    if leaf_lower in FORBIDDEN_FILENAMES:
        raise PackagingError(f"{prefix}forbidden filename {rel_or_name!r}")
    suffix = Path(leaf_lower).suffix
    if suffix in FORBIDDEN_EXTENSIONS:
        raise PackagingError(f"{prefix}forbidden file extension {suffix!r} in {rel_or_name!r}")


def normalize_repo_rel_path(raw: object, context: str) -> str:
    if not isinstance(raw, str) or not raw or "\\" in raw or ":" in raw:
        raise PackagingError(
            f"{context}: expected normalized forward-slash relative path, got {raw!r}"
        )
    posix = PurePosixPath(raw)
    if posix.is_absolute() or ".." in posix.parts or raw == "." or str(posix) != raw:
        raise PackagingError(
            f"{context}: path must be normalized and stay inside repository, got {raw!r}"
        )
    return raw


def sha256_file(path: Path, normalize_crlf: bool = False) -> tuple[str, int]:
    """Compute SHA-256 hex digest and raw byte size without loading huge binaries."""
    if normalize_crlf:
        raw = path.read_bytes()
        digest = hashlib.sha256(raw.replace(b"\r\n", b"\n")).hexdigest()
        return digest, len(raw)
    hasher = hashlib.sha256()
    size_bytes = 0
    with path.open("rb") as handle:
        while chunk := handle.read(HASH_CHUNK_BYTES):
            hasher.update(chunk)
            size_bytes += len(chunk)
    return hasher.hexdigest(), size_bytes


def validate_binary(path: Path, label: str) -> Path:
    check_forbidden_path(path.name, context=label)
    if not path.exists():
        raise PackagingError(f"{label} does not exist: {path}")
    if not is_regular_file(path):
        raise PackagingError(f"{label} must be a regular non-symlink file: {path}")
    size_bytes = path.stat().st_size
    if size_bytes <= 0:
        raise PackagingError(f"{label} is empty (0 bytes): {path}")
    return path.resolve()


def validate_out_dir(out_dir: Path, repo_root: Path) -> Path:
    if out_dir.exists():
        if is_link_or_junction(out_dir):
            raise UsageError(f"--out-dir must not be a symlink or junction: {out_dir}")
        if not out_dir.is_dir():
            raise UsageError(f"--out-dir exists and is not a directory: {out_dir}")
    resolved_out = out_dir.resolve()
    resolved_repo = repo_root.resolve()
    assets_dir = (resolved_repo / "assets").resolve()
    if resolved_out == resolved_repo:
        raise UsageError(f"--out-dir must not equal --repo-root: {resolved_out}")
    if resolved_repo.is_relative_to(resolved_out):
        raise UsageError(f"--out-dir must not contain --repo-root: {resolved_out}")
    if resolved_out.is_relative_to(assets_dir):
        raise UsageError(f"--out-dir must not be inside assets/: {resolved_out}")
    return resolved_out


def scan_assets_tree(repo_root: Path) -> set[str]:
    """Walk repo_root/assets without following links/junctions; reject forbidden files."""
    assets_root = repo_root / "assets"
    if not assets_root.exists() or is_link_or_junction(assets_root) or not assets_root.is_dir():
        raise PackagingError(f"missing or non-directory assets/ folder: {assets_root}")

    discovered: set[str] = set()
    resolved_root = repo_root.resolve()
    for current_dir, dirnames, filenames in os.walk(assets_root, followlinks=False):
        current_path = Path(current_dir)
        dirnames.sort()
        filenames.sort()
        for dirname in dirnames:
            subdir = current_path / dirname
            rel_dir = subdir.relative_to(repo_root).as_posix()
            if is_link_or_junction(subdir):
                raise PackagingError(f"symlink or junction not allowed under assets/: {rel_dir}")
            if dirname.lower() in FORBIDDEN_DIR_NAMES:
                raise PackagingError(f"forbidden directory under assets/: {rel_dir}")
        for filename in filenames:
            file_path = current_path / filename
            rel_file = file_path.relative_to(repo_root).as_posix()
            check_forbidden_path(rel_file, context="assets scan")
            if not is_regular_file(file_path):
                raise PackagingError(f"non-regular file or symlink under assets/: {rel_file}")
            if not file_path.resolve().is_relative_to(resolved_root):
                raise PackagingError(f"asset resolves outside repository root: {rel_file}")
            if rel_file != PROVENANCE_REL_PATH:
                discovered.add(rel_file)
    return discovered


def validate_provenance(repo_root: Path) -> list[str]:
    """Validate assets/PROVENANCE.json and every file under assets/.

    Returns the sorted list of verified relative paths under assets/ (excluding
    assets/PROVENANCE.json itself).
    """
    resolved_root = repo_root.resolve()
    manifest_path = repo_root / PROVENANCE_REL_PATH
    if not manifest_path.exists():
        raise PackagingError(f"missing {PROVENANCE_REL_PATH}: {manifest_path}")
    if not is_regular_file(manifest_path) or not manifest_path.resolve().is_relative_to(resolved_root):
        raise PackagingError(f"{PROVENANCE_REL_PATH} must be a regular file inside repository")

    # Scan assets/ first so forbidden filenames are always reported directly.
    disk_assets = scan_assets_tree(repo_root)

    try:
        raw_text = manifest_path.read_text(encoding="utf-8")
        records = json.loads(
            raw_text,
            object_pairs_hook=unique_json_object,
            parse_constant=reject_json_constant,
        )
    except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise PackagingError(f"failed to parse {PROVENANCE_REL_PATH}: {exc}") from exc

    if not isinstance(records, dict):
        raise PackagingError(f"{PROVENANCE_REL_PATH} must map repository paths to objects")

    errors: list[str] = []
    tracked_under_assets: set[str] = set()
    allowed_fields = REQUIRED_PROVENANCE_FIELDS | OPTIONAL_PROVENANCE_FIELDS

    for raw_key, record in sorted(records.items()):
        try:
            rel_path = normalize_repo_rel_path(raw_key, PROVENANCE_REL_PATH)
            check_forbidden_path(rel_path, context=PROVENANCE_REL_PATH)
        except PackagingError as exc:
            errors.append(str(exc))
            continue

        if rel_path == PROVENANCE_REL_PATH:
            errors.append(f"{rel_path}: manifest must not list itself")
            continue

        if rel_path.startswith("assets/"):
            tracked_under_assets.add(rel_path)

        if not isinstance(record, dict):
            errors.append(f"{rel_path}: provenance entry must be an object")
            continue

        unknown = sorted(set(record.keys()) - allowed_fields)
        if unknown:
            errors.append(f"{rel_path}: unknown provenance fields {unknown}")

        missing_or_bad = [
            key
            for key in sorted(REQUIRED_PROVENANCE_FIELDS)
            if not isinstance(record.get(key), str) or not str(record.get(key)).strip()
        ]
        if missing_or_bad:
            errors.append(f"{rel_path}: missing or invalid fields {missing_or_bad}")
            continue

        for key in OPTIONAL_PROVENANCE_FIELDS & set(record.keys()):
            if not isinstance(record[key], str) or not record[key].strip():
                errors.append(f"{rel_path}: invalid optional field {key!r}")

        license_id = record["license"]
        if license_id not in APPROVED_ASSET_LICENSES:
            errors.append(f"{rel_path}: unapproved asset license {license_id!r}")

        expected_sha = record["sha256"]
        if not SHA256_HEX_RE.fullmatch(expected_sha):
            errors.append(f"{rel_path}: invalid sha256 {expected_sha!r}")

        target = repo_root / rel_path
        if not target.exists():
            errors.append(f"{rel_path}: missing tracked asset")
            continue
        if not is_regular_file(target) or not target.resolve().is_relative_to(resolved_root):
            errors.append(f"{rel_path}: tracked asset is not a regular file inside repository")
            continue

        normalize_crlf = target.suffix.lower() in CRLF_NORMALIZED_SUFFIXES
        actual_sha, _ = sha256_file(target, normalize_crlf=normalize_crlf)
        if actual_sha != expected_sha:
            errors.append(
                f"{rel_path}: provenance SHA-256 mismatch (expected {expected_sha}, got {actual_sha})"
            )

    untracked_assets = sorted(disk_assets - tracked_under_assets)
    for rel_path in untracked_assets:
        errors.append(f"{rel_path}: untracked file under assets/ (missing from {PROVENANCE_REL_PATH})")

    if errors:
        raise PackagingError("provenance validation failed:\n  " + "\n  ".join(errors))

    return sorted(tracked_under_assets)


def collect_docs(repo_root: Path) -> list[str]:
    """Validate required docs and include optional docs when present."""
    resolved_root = repo_root.resolve()
    docs: list[str] = []
    for name in REQUIRED_DOCS:
        doc_path = repo_root / name
        if not doc_path.exists() or not is_regular_file(doc_path):
            raise PackagingError(f"missing required documentation file: {name}")
        if not doc_path.resolve().is_relative_to(resolved_root):
            raise PackagingError(f"documentation file resolves outside repository: {name}")
        docs.append(name)
    for name in OPTIONAL_DOCS:
        doc_path = repo_root / name
        if doc_path.exists():
            if not is_regular_file(doc_path) or not doc_path.resolve().is_relative_to(resolved_root):
                raise PackagingError(f"optional documentation file must be a regular file: {name}")
            docs.append(name)
    return docs


def copy_file_bytes(src: Path, dst: Path) -> None:
    dst.parent.mkdir(parents=True, exist_ok=True)
    with src.open("rb") as reader, dst.open("wb") as writer:
        shutil.copyfileobj(reader, writer, length=HASH_CHUNK_BYTES)
    st = src.stat()
    os.utime(dst, ns=(st.st_atime_ns, st.st_mtime_ns))


def zip_date_time_for_file(
    file_path: Path, fixed_timestamp: tuple[int, int, int, int, int, int] | None
) -> tuple[int, int, int, int, int, int]:
    if fixed_timestamp is not None:
        return fixed_timestamp
    mtime = datetime.fromtimestamp(file_path.stat().st_mtime, tz=timezone.utc)
    if mtime.year < ZIP_MIN_YEAR:
        return (ZIP_MIN_YEAR, 1, 1, 0, 0, 0)
    if mtime.year > 2107:
        return (2107, 12, 31, 23, 59, 58)
    return (mtime.year, mtime.month, mtime.day, mtime.hour, mtime.minute, mtime.second - (mtime.second % 2))


def format_sha256sums(entries: list[tuple[str, str]]) -> bytes:
    """Format sorted (sha256, rel_path) rows as UTF-8 (no BOM) with LF endings."""
    lines = [f"{digest}  {rel_path}\n" for digest, rel_path in entries]
    return "".join(lines).encode("utf-8")


def parse_sha256sums(raw_bytes: bytes, source_label: str) -> list[tuple[str, str]]:
    """Strictly parse UTF-8 (no BOM), LF-only SHA256SUMS.txt content."""
    if raw_bytes.startswith(UTF8_BOM_BYTES):
        raise PackagingError(f"{source_label}: UTF-8 BOM is not allowed")
    if b"\r" in raw_bytes:
        raise PackagingError(f"{source_label}: CR/CRLF line endings are not allowed (must be LF)")
    if not raw_bytes or not raw_bytes.endswith(b"\n"):
        raise PackagingError(f"{source_label}: must be non-empty and end with LF")
    try:
        text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise PackagingError(f"{source_label}: invalid UTF-8: {exc}") from exc

    rows: list[tuple[str, str]] = []
    seen_paths: set[str] = set()
    for line_no, line in enumerate(text.split("\n")[:-1], start=1):
        if "  " not in line:
            raise PackagingError(f"{source_label}:{line_no}: expected '<sha256>  <path>'")
        digest, rel_path = line.split("  ", 1)
        if not SHA256_HEX_RE.fullmatch(digest):
            raise PackagingError(f"{source_label}:{line_no}: invalid SHA-256 {digest!r}")
        normalized = normalize_repo_rel_path(rel_path, f"{source_label}:{line_no}")
        if normalized in seen_paths:
            raise PackagingError(f"{source_label}:{line_no}: duplicate path {normalized!r}")
        seen_paths.add(normalized)
        rows.append((digest, normalized))

    paths = [rel_path for _, rel_path in rows]
    if paths != sorted(paths):
        raise PackagingError(f"{source_label}: entries must be sorted lexicographically")
    return rows


def verify_release_zip(
    zip_path: Path,
    expected_digests: dict[str, str] | None = None,
    outer_sums_path: Path | None = None,
) -> dict[str, str]:
    """Verify zip CRC integrity, inner SHA256SUMS.txt, every member's SHA-256, and outer sums.

    Returns a mapping of member relative path -> verified SHA-256 hex digest for
    every file in the zip.
    """
    if not is_regular_file(zip_path):
        raise PackagingError(f"zip archive is missing or not a regular file: {zip_path}")

    verified: dict[str, str] = {}
    with zipfile.ZipFile(zip_path, "r") as zf:
        bad_member = zf.testzip()
        if bad_member is not None:
            raise PackagingError(f"zip CRC check failed on member {bad_member!r}")

        namelist = zf.namelist()
        if not namelist:
            raise PackagingError("zip archive is empty")
        if len(set(namelist)) != len(namelist):
            raise PackagingError("zip archive contains duplicate member names")

        for name in namelist:
            if name.endswith("/"):
                raise PackagingError(f"unexpected directory entry in zip: {name!r}")
            normalize_repo_rel_path(name, "zip member")
            check_forbidden_path(name, context="zip member")

        if SHA256SUMS_FILENAME not in namelist:
            raise PackagingError(f"zip archive is missing inner {SHA256SUMS_FILENAME}")

        inner_raw = zf.read(SHA256SUMS_FILENAME)
        inner_rows = parse_sha256sums(inner_raw, f"{zip_path.name}:{SHA256SUMS_FILENAME}")
        inner_map = {rel_path: digest for digest, rel_path in inner_rows}

        if SHA256SUMS_FILENAME in inner_map:
            raise PackagingError(f"inner {SHA256SUMS_FILENAME} must not hash itself")

        non_manifest_members = sorted(name for name in namelist if name != SHA256SUMS_FILENAME)
        if sorted(inner_map.keys()) != non_manifest_members:
            missing_in_sums = sorted(set(non_manifest_members) - set(inner_map.keys()))
            extra_in_sums = sorted(set(inner_map.keys()) - set(non_manifest_members))
            raise PackagingError(
                f"inner {SHA256SUMS_FILENAME} mismatch with zip contents: "
                f"missing={missing_in_sums}, extra={extra_in_sums}"
            )

        for name in namelist:
            hasher = hashlib.sha256()
            with zf.open(name, "r") as reader:
                while chunk := reader.read(HASH_CHUNK_BYTES):
                    hasher.update(chunk)
            actual = hasher.hexdigest()
            verified[name] = actual
            if name != SHA256SUMS_FILENAME and actual != inner_map[name]:
                raise PackagingError(
                    f"zip member SHA-256 mismatch for {name}: "
                    f"inner sums has {inner_map[name]}, archive has {actual}"
                )

    if expected_digests is not None:
        if verified != expected_digests:
            missing = sorted(set(expected_digests.keys()) - set(verified.keys()))
            extra = sorted(set(verified.keys()) - set(expected_digests.keys()))
            mismatched = sorted(
                name
                for name in set(expected_digests.keys()) & set(verified.keys())
                if expected_digests[name] != verified[name]
            )
            raise PackagingError(
                f"zip verification against staged files failed: "
                f"missing={missing}, extra={extra}, mismatched={mismatched}"
            )

    if outer_sums_path is not None:
        if not is_regular_file(outer_sums_path):
            raise PackagingError(f"missing outer {SHA256SUMS_FILENAME}: {outer_sums_path}")
        outer_rows = parse_sha256sums(outer_sums_path.read_bytes(), str(outer_sums_path))
        if len(outer_rows) != 1:
            raise PackagingError(
                f"outer {SHA256SUMS_FILENAME} must contain exactly 1 entry, got {len(outer_rows)}"
            )
        expected_zip_sha, expected_zip_name = outer_rows[0]
        if expected_zip_name != zip_path.name:
            raise PackagingError(
                f"outer {SHA256SUMS_FILENAME} names {expected_zip_name!r}, expected {zip_path.name!r}"
            )
        actual_zip_sha, _ = sha256_file(zip_path)
        if actual_zip_sha != expected_zip_sha:
            raise PackagingError(
                f"outer {SHA256SUMS_FILENAME} SHA-256 mismatch: "
                f"expected {expected_zip_sha}, got {actual_zip_sha}"
            )

    return verified


def build_zip_from_stage(
    stage_dir: Path,
    member_rel_paths: list[str],
    zip_path: Path,
    fixed_timestamp: tuple[int, int, int, int, int, int] | None,
) -> None:
    """Create a deterministic ZIP_DEFLATED archive from staged files."""
    tmp_zip = zip_path.with_suffix(".zip.tmp")
    if tmp_zip.exists():
        tmp_zip.unlink()
    try:
        with zipfile.ZipFile(
            tmp_zip,
            mode="w",
            compression=zipfile.ZIP_DEFLATED,
            compresslevel=ZIP_COMPRESS_LEVEL,
        ) as zf:
            for rel_path in member_rel_paths:
                src = stage_dir / rel_path
                info = zipfile.ZipInfo(
                    filename=rel_path,
                    date_time=zip_date_time_for_file(src, fixed_timestamp),
                )
                info.compress_type = zipfile.ZIP_DEFLATED
                info.create_system = ZIP_POSIX_SYSTEM
                info.external_attr = (
                    ZIP_FILE_MODE_EXECUTABLE
                    if rel_path.lower().endswith(".exe")
                    else ZIP_FILE_MODE_REGULAR
                )
                with src.open("rb") as reader, zf.open(info, "w") as writer:
                    shutil.copyfileobj(reader, writer, length=HASH_CHUNK_BYTES)
        os.replace(tmp_zip, zip_path)
    except BaseException:
        if tmp_zip.exists():
            tmp_zip.unlink()
        raise


def package_playtest(
    *,
    tag: str,
    client_bin: Path,
    server_bin: Path,
    repo_root: Path,
    out_dir: Path,
    fixed_timestamp: tuple[int, int, int, int, int, int] | None = DEFAULT_FIXED_ZIP_TIMESTAMP,
    fixed_timestamp_iso: str | None = DEFAULT_FIXED_ZIP_TIMESTAMP_ISO,
) -> PackageResult:
    """Validate inputs, stage files, write checksums, build and verify the release zip."""
    validate_tag(tag)
    if not repo_root.exists() or is_link_or_junction(repo_root) or not repo_root.is_dir():
        raise UsageError(f"--repo-root must be an existing directory: {repo_root}")
    resolved_repo = repo_root.resolve()
    resolved_out = validate_out_dir(out_dir, resolved_repo)

    resolved_client = validate_binary(client_bin, "--client-bin")
    resolved_server = validate_binary(server_bin, "--server-bin")
    if resolved_client == resolved_server:
        raise PackagingError("--client-bin and --server-bin must not refer to the same file")

    docs = collect_docs(resolved_repo)
    tracked_assets = validate_provenance(resolved_repo)

    archive_stem = f"elnath-{tag}-{PLATFORM_ID}"
    stage_dir = resolved_out / archive_stem
    zip_path = resolved_out / f"{archive_stem}.zip"
    outer_sums_path = resolved_out / SHA256SUMS_FILENAME
    manifest_path = resolved_out / RELEASE_MANIFEST_FILENAME

    resolved_out.mkdir(parents=True, exist_ok=True)
    for out_file in (zip_path, outer_sums_path, manifest_path):
        if is_link_or_junction(out_file):
            raise PackagingError(f"refusing to overwrite symlink or junction: {out_file}")
        if out_file.exists() and not is_regular_file(out_file):
            raise PackagingError(f"existing output path is not a regular file: {out_file}")
    if stage_dir.exists():
        if is_link_or_junction(stage_dir) or not stage_dir.is_dir():
            raise PackagingError(f"existing stage path is not a regular directory: {stage_dir}")
        shutil.rmtree(stage_dir)
    stage_dir.mkdir(parents=True, exist_ok=False)

    # Copy binaries, docs, provenance manifest, and all verified assets into stage_dir.
    copy_file_bytes(resolved_client, stage_dir / CLIENT_STAGE_NAME)
    copy_file_bytes(resolved_server, stage_dir / SERVER_STAGE_NAME)
    for doc_name in docs:
        copy_file_bytes(resolved_repo / doc_name, stage_dir / doc_name)
    copy_file_bytes(resolved_repo / PROVENANCE_REL_PATH, stage_dir / PROVENANCE_REL_PATH)
    for asset_rel in tracked_assets:
        copy_file_bytes(resolved_repo / asset_rel, stage_dir / asset_rel)

    # Collect staged files in sorted POSIX order and compute raw-byte SHA-256 digests.
    staged_rel_paths: list[str] = []
    for current_dir, dirnames, filenames in os.walk(stage_dir, followlinks=False):
        dirnames.sort()
        filenames.sort()
        current_path = Path(current_dir)
        for filename in filenames:
            file_path = current_path / filename
            rel = file_path.relative_to(stage_dir).as_posix()
            check_forbidden_path(rel, context="staged file")
            if not is_regular_file(file_path):
                raise PackagingError(f"staged entry is not a regular file: {rel}")
            staged_rel_paths.append(rel)
    staged_rel_paths.sort()

    staged_files: list[StagedFile] = []
    expected_digests: dict[str, str] = {}
    for rel in staged_rel_paths:
        digest, size_bytes = sha256_file(stage_dir / rel, normalize_crlf=False)
        staged_files.append(StagedFile(rel_path=rel, sha256=digest, size_bytes=size_bytes))
        expected_digests[rel] = digest

    # Write inner SHA256SUMS.txt (sorted forward-slash paths, LF, UTF-8 without BOM).
    inner_bytes = format_sha256sums([(item.sha256, item.rel_path) for item in staged_files])
    inner_sums_path = stage_dir / SHA256SUMS_FILENAME
    inner_sums_path.write_bytes(inner_bytes)
    inner_sums_sha256 = hashlib.sha256(inner_bytes).hexdigest()
    expected_digests[SHA256SUMS_FILENAME] = inner_sums_sha256

    # Build deterministic zip archive with all staged files plus inner SHA256SUMS.txt.
    all_members = sorted([*staged_rel_paths, SHA256SUMS_FILENAME])
    build_zip_from_stage(stage_dir, all_members, zip_path, fixed_timestamp)

    # Compute outer SHA256SUMS.txt and verify zip round-trip integrity.
    zip_sha256, zip_size_bytes = sha256_file(zip_path, normalize_crlf=False)
    outer_bytes = format_sha256sums([(zip_sha256, zip_path.name)])
    outer_sums_path.write_bytes(outer_bytes)

    verify_release_zip(zip_path, expected_digests=expected_digests, outer_sums_path=outer_sums_path)

    manifest: dict[str, object] = {
        "schema_version": MANIFEST_SCHEMA_VERSION,
        "tag": tag,
        "platform": PLATFORM_ID,
        "archive_stem": archive_stem,
        "zip_filename": zip_path.name,
        "zip_sha256": zip_sha256,
        "zip_size_bytes": zip_size_bytes,
        "outer_sha256sums_filename": SHA256SUMS_FILENAME,
        "inner_sha256sums_filename": SHA256SUMS_FILENAME,
        "inner_sha256sums_sha256": inner_sums_sha256,
        "fixed_zip_timestamp": fixed_timestamp_iso if fixed_timestamp is not None else None,
        "file_count": len(staged_files),
        "zip_member_count": len(all_members),
        "asset_count": len(tracked_assets),
        "files": [
            {
                "path": item.rel_path,
                "sha256": item.sha256,
                "size_bytes": item.size_bytes,
            }
            for item in staged_files
        ],
    }
    manifest_bytes = (json.dumps(manifest, indent=2, sort_keys=True) + "\n").encode("utf-8")
    manifest_path.write_bytes(manifest_bytes)

    return PackageResult(
        tag=tag,
        archive_stem=archive_stem,
        stage_dir=stage_dir,
        zip_path=zip_path,
        inner_sums_path=inner_sums_path,
        outer_sums_path=outer_sums_path,
        manifest_path=manifest_path,
        zip_sha256=zip_sha256,
        zip_size_bytes=zip_size_bytes,
        inner_sums_sha256=inner_sums_sha256,
        file_count=len(staged_files),
        zip_member_count=len(all_members),
        asset_count=len(tracked_assets),
        manifest=manifest,
    )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--tag",
        required=True,
        help="playtest release tag in vX.Y.Z-playtest.N format",
    )
    parser.add_argument(
        "--client-bin",
        required=True,
        type=Path,
        help="path to built elnath_client.exe binary",
    )
    parser.add_argument(
        "--server-bin",
        required=True,
        type=Path,
        help="path to built elnath_server.exe binary",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=ROOT,
        help="path to Elnath repository checkout (default: repository containing this tool)",
    )
    parser.add_argument(
        "--out-dir",
        required=True,
        type=Path,
        help="output directory outside repo-root for staged folder, zip, SHA256SUMS.txt, and manifest",
    )
    ts_group = parser.add_mutually_exclusive_group()
    ts_group.add_argument(
        "--fixed-timestamp",
        default=DEFAULT_FIXED_ZIP_TIMESTAMP_ISO,
        help=(
            "fixed UTC ISO-8601 timestamp for deterministic ZIP headers "
            f"(default: {DEFAULT_FIXED_ZIP_TIMESTAMP_ISO})"
        ),
    )
    ts_group.add_argument(
        "--preserve-timestamps",
        action="store_true",
        help="use source file modification times in ZIP headers instead of a fixed timestamp",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    args = parse_args(argv)
    try:
        if args.preserve_timestamps:
            fixed_ts = None
            fixed_iso = None
        else:
            fixed_ts, fixed_iso = parse_fixed_timestamp(args.fixed_timestamp)

        result = package_playtest(
            tag=args.tag,
            client_bin=args.client_bin,
            server_bin=args.server_bin,
            repo_root=args.repo_root,
            out_dir=args.out_dir,
            fixed_timestamp=fixed_ts,
            fixed_timestamp_iso=fixed_iso,
        )
    except UsageError as exc:
        print(f"usage error: {exc}", file=sys.stderr)
        return 2
    except PackagingError as exc:
        print(f"packaging error: {exc}", file=sys.stderr)
        return 1

    print(
        json.dumps(
            {
                "status": "ok",
                "tag": result.tag,
                "archive_stem": result.archive_stem,
                "zip_path": str(result.zip_path),
                "zip_sha256": result.zip_sha256,
                "zip_size_bytes": result.zip_size_bytes,
                "outer_sha256sums": str(result.outer_sums_path),
                "release_manifest": str(result.manifest_path),
                "file_count": result.file_count,
                "zip_member_count": result.zip_member_count,
                "asset_count": result.asset_count,
            },
            sort_keys=True,
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
