#!/usr/bin/env python3
"""Validate and patch VRM 1.0 MIT/SFW metadata without touching binary data.

Pure Python standard library GLB/VRM 1.0 JSON chunk parser and writer:
- Preserves the BIN chunk (geometry, normals, skin weights, _SOFT_* masks,
  textures) and any trailing GLB chunks byte-for-byte.
- Pads the JSON chunk with 0x20 ASCII spaces to 4-byte alignment.
- Updates the 12-byte GLB header total length accurately.

Usage:
    python -I -B tools/patch_vrm_metadata.py --check path/to/avatar.vrm
    python -I -B tools/patch_vrm_metadata.py --check --require-mit path/to/avatar.vrm
    python -I -B tools/patch_vrm_metadata.py --apply-mit in.vrm --out out.vrm
"""
from __future__ import annotations

import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import sys
import tempfile
import unicodedata

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        import validate_props as vp
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    import validate_props as vp

GLB_MAGIC = b"glTF"
GLB_VERSION = 2
GLB_ALIGNMENT_BYTES = 4
JSON_PAD_BYTE = b" "  # 0x20 per glTF 2.0 specification
MAX_UINT32_BYTES = 0xFFFFFFFF

VRM_EXTENSION = "VRMC_vrm"
VRM_SPEC_VERSION = "1.0"
MIT_SPDX_URL = "https://spdx.org/licenses/MIT.html"
DEFAULT_AUTHORS = ("Elnath contributors",)

# Optional VRM 1.0 VRMC_vrm.meta fields whose types are constrained by the spec.
OPTIONAL_STRING_META_FIELDS = (
    "version",
    "copyrightInformation",
    "contactInformation",
    "thirdPartyLicenses",
    "otherLicenseUrl",
)

# Explicit permission fields required by --check (all VRM 1.0 meta permission keys).
REQUIRED_EXPLICIT_FIELDS = (
    "name",
    "authors",
    "licenseUrl",
    "avatarPermission",
    "commercialUsage",
    "modification",
    "creditNotation",
    "allowRedistribution",
    "allowExcessivelyViolentUsage",
    "allowExcessivelySexualUsage",
    "allowPoliticalOrReligiousUsage",
    "allowAntisocialOrHateUsage",
)

# Clean public-repo MIT / strictly SFW VRM 1.0 metadata values.
MIT_SFW_META = {
    "licenseUrl": vp.VRM_LICENSE_URL,
    "otherLicenseUrl": MIT_SPDX_URL,
    "avatarPermission": "everyone",
    "commercialUsage": "corporation",
    "creditNotation": "required",
    "modification": "allowModificationRedistribution",
    "allowRedistribution": True,
    "allowExcessivelyViolentUsage": False,
    "allowExcessivelySexualUsage": False,
    "allowPoliticalOrReligiousUsage": False,
    "allowAntisocialOrHateUsage": False,
}

ALLOWED_META_KEYS = (
    frozenset(REQUIRED_EXPLICIT_FIELDS)
    | frozenset(OPTIONAL_STRING_META_FIELDS)
    | frozenset({"references", "thumbnailImage", "extensions", "extras"})
)
_MAX_COPYRIGHT_CHARS = 256
_COPYRIGHT_PREFIX = r"(?:Copyright(?:\s*(?:\(c\)|©))?|\(c\)|©)"
_COPYRIGHT_YEARS = r"\d{4}(?:\s*[-–]\s*\d{4})?(?:\s*,\s*\d{4}(?:\s*[-–]\s*\d{4})?)*,?"
# Clean author/holder tokens: Unicode letters/digits with optional internal
# apostrophes/hyphens/dots, or '&', separated by whitespace (no underscores,
# commas, semicolons, slashes, quotes, or clause punctuation).
_HOLDER_TOKEN = r"(?:[^\W_]+(?:['\-.][^\W_]+)*\.?|&)"
_HOLDER = rf"(?P<holder>{_HOLDER_TOKEN}(?:\s+{_HOLDER_TOKEN}){{0,11}})"
_MIT_LICENSE_DECL = (
    r"(?:"
    r"SPDX-License-Identifier\s*:\s*MIT"
    r"|(?:Licensed|Released)\s+under\s+(?:the\s+MIT\s+Licen[cs]e|MIT(?:\s+Licen[cs]e)?)"
    r"|The\s+MIT\s+Licen[cs]e"
    r"|MIT(?:\s+Licen[cs]e)?"
    r")"
)
_MIT_STANDALONE_RE = re.compile(
    rf"\A(?:{_MIT_LICENSE_DECL}|\(\s*{_MIT_LICENSE_DECL}\s*\))\.?\Z",
    re.IGNORECASE,
)
_MIT_AFTER_COPYRIGHT_RE = re.compile(
    rf"\A{_COPYRIGHT_PREFIX}\s+(?:{_COPYRIGHT_YEARS}\s+)?{_HOLDER}"
    rf"(?:"
    rf"(?:\s*[—–;,]\s*|\s+-\s+|\.\s+){_MIT_LICENSE_DECL}"
    rf"|(?:\s*[—–;,]\s*|\s+-\s+|\.\s+|\s+)\(\s*{_MIT_LICENSE_DECL}\s*\)"
    rf")\.?\Z",
    re.IGNORECASE,
)
_MIT_BEFORE_COPYRIGHT_RE = re.compile(
    rf"\A{_MIT_LICENSE_DECL}"
    rf"(?:\s*[—–;,]\s*|\s+-\s+|\.\s+)"
    rf"{_COPYRIGHT_PREFIX}\s+(?:{_COPYRIGHT_YEARS}\s+)?{_HOLDER}\.?\Z",
    re.IGNORECASE,
)
_FORBIDDEN_HOLDER_WORDS = frozenset({
    "not",
    "no",
    "non",
    "never",
    "cannot",
    "without",
    "except",
    "excluding",
    "unlike",
    "only",
    "prohibited",
    "forbidden",
    "restricted",
    "reserved",
    "proprietary",
    "commercial",
    "noncommercial",
    "redistribution",
    "derivative",
    "derivatives",
    "sharealike",
    "personal",
    "internal",
    "evaluation",
    "applicable",
    "apply",
    "longer",
    "rights",
    "license",
    "licence",
    "licensed",
    "unlicensed",
    "copyleft",
    "mit",
    "gpl",
    "lgpl",
    "agpl",
    "mpl",
    "sspl",
    "apache",
    "bsd",
    "cc",
    "spdx",
    "gnu",
})
_FORBIDDEN_HOLDER_PREFIX_RE = re.compile(r"\A(?:[al]?gpl|mpl|sspl)v?\d", re.IGNORECASE)


def _is_clean_copyright_holder(holder: str) -> bool:
    """Reject negation, restriction, caveat, or other-license words inside a copyright holder."""
    if not any(ch.isalnum() for ch in holder):
        return False
    for raw_token in re.split(r"[\s\-.]+", holder):
        token = raw_token.lower()
        if not token or token == "&":
            continue
        if token in _FORBIDDEN_HOLDER_WORDS or token.endswith("n't"):
            return False
        if _FORBIDDEN_HOLDER_PREFIX_RE.match(token):
            return False
    return True


def is_mit_compatible_copyright(text: str) -> bool:
    """Return True only if copyrightInformation matches a clean, unambiguous MIT allowlist form."""
    if not isinstance(text, str):
        return False
    if any(unicodedata.category(ch)[0] == "C" or ch in "\u2028\u2029" for ch in text):
        return False
    cleaned = text.strip()
    if not cleaned or len(cleaned) > _MAX_COPYRIGHT_CHARS:
        return False
    if _MIT_STANDALONE_RE.fullmatch(cleaned):
        return True
    match = _MIT_AFTER_COPYRIGHT_RE.fullmatch(cleaned) or _MIT_BEFORE_COPYRIGHT_RE.fullmatch(cleaned)
    if match is None:
        return False
    return _is_clean_copyright_holder(match.group("holder"))


class PatchError(vp.Broken):
    """Raised when a VRM/GLB file cannot be safely parsed or written."""


def parse_glb_chunks(data: bytes) -> tuple[dict, list[tuple[int, bytes]]]:
    """Parse a GLB 2.0 container into (json_doc, trailing_chunks).

    Every chunk after the first JSON chunk (including BIN and any custom chunks)
    is returned as (chunk_type, exact_payload_bytes) without modification.
    """
    if len(data) < vp.GLB_HEADER_BYTES:
        raise PatchError("GLB header is truncated")
    magic, version, total_length = struct.unpack_from("<4sII", data, 0)
    if magic != GLB_MAGIC:
        raise PatchError("GLB magic is not glTF")
    if version != GLB_VERSION:
        raise PatchError(f"GLB version is {version}, expected {GLB_VERSION}")
    if total_length != len(data):
        raise PatchError(f"GLB header says {total_length} bytes, file has {len(data)}")

    chunks: list[tuple[int, int, int]] = []
    offset = vp.GLB_HEADER_BYTES
    while offset < total_length:
        if total_length - offset < vp.CHUNK_HEADER_BYTES:
            raise PatchError("GLB chunk header is truncated")
        chunk_len, chunk_type = struct.unpack_from("<II", data, offset)
        offset += vp.CHUNK_HEADER_BYTES
        if chunk_len % GLB_ALIGNMENT_BYTES != 0:
            raise PatchError(f"GLB chunk length {chunk_len} is not 4-byte aligned")
        if chunk_len > total_length - offset:
            raise PatchError("GLB chunk runs past the end of the file")
        chunks.append((chunk_type, offset, chunk_len))
        offset += chunk_len

    if not chunks or chunks[0][0] != vp.JSON_CHUNK:
        raise PatchError("First GLB chunk is not JSON")
    if any(kind == vp.JSON_CHUNK for kind, _, _ in chunks[1:]):
        raise PatchError("GLB has a repeated JSON chunk")
    if any(kind == vp.BIN_CHUNK for kind, _, _ in chunks[2:]):
        raise PatchError("GLB has a misplaced BIN chunk")

    _, json_start, json_len = chunks[0]
    if json_len > vp.MAX_JSON_BYTES:
        raise PatchError(f"JSON exceeds {vp.MAX_JSON_BYTES // vp.MIB} MiB")
    try:
        document = vp.parse_json(data[json_start:json_start + json_len])
    except vp.Broken as error:
        raise PatchError(str(error)) from error

    trailing = [(kind, bytes(data[start:start + size])) for kind, start, size in chunks[1:]]
    return document, trailing


def pack_glb_chunks(document: dict, trailing_chunks: list[tuple[int, bytes]]) -> bytes:
    """Serialize (json_doc, trailing_chunks) to a valid 4-byte-aligned GLB 2.0 container."""
    if not isinstance(document, dict):
        raise PatchError("JSON root must be an object")
    raw_json = json.dumps(
        document, ensure_ascii=False, allow_nan=False, separators=(",", ":")
    ).encode("utf-8")
    pad_len = (-len(raw_json)) % GLB_ALIGNMENT_BYTES
    padded_json = raw_json + (JSON_PAD_BYTE * pad_len)
    if len(padded_json) > vp.MAX_JSON_BYTES:
        raise PatchError(f"Serialized JSON exceeds {vp.MAX_JSON_BYTES // vp.MIB} MiB")

    parts = [struct.pack("<II", len(padded_json), vp.JSON_CHUNK), padded_json]
    for kind, payload in trailing_chunks:
        if len(payload) % GLB_ALIGNMENT_BYTES != 0:
            raise PatchError(f"Trailing GLB chunk 0x{kind:08X} length {len(payload)} is not 4-byte aligned")
        parts.append(struct.pack("<II", len(payload), kind))
        parts.append(payload)

    body_len = sum(len(part) for part in parts)
    total_length = vp.GLB_HEADER_BYTES + body_len
    if total_length > MAX_UINT32_BYTES or total_length > vp.MAX_FILE_BYTES:
        raise PatchError(f"Output GLB exceeds {vp.MAX_FILE_BYTES // vp.MIB} MiB")
    header = struct.pack("<4sII", GLB_MAGIC, GLB_VERSION, total_length)
    return b"".join([header, *parts])


def bin_chunk_sha256(trailing_chunks: list[tuple[int, bytes]]) -> str | None:
    """Return SHA-256 hex digest of the BIN chunk payload, or None if absent."""
    if trailing_chunks and trailing_chunks[0][0] == vp.BIN_CHUNK:
        return hashlib.sha256(trailing_chunks[0][1]).hexdigest()
    return None


def _valid_authors(value: object) -> bool:
    return (
        isinstance(value, list)
        and len(value) > 0
        and all(isinstance(author, str) and bool(author.strip()) for author in value)
    )


def validate_vrm_metadata(document: dict, require_mit: bool = False) -> list[str]:
    """Return a list of validation error messages for VRM 1.0 metadata."""
    errors: list[str] = []
    extensions = document.get("extensions")
    vrm = extensions.get(VRM_EXTENSION) if isinstance(extensions, dict) else None
    if not isinstance(vrm, dict):
        return [f"{VRM_EXTENSION} extension is missing"]
    if vrm.get("specVersion") != VRM_SPEC_VERSION:
        errors.append(
            f"{VRM_EXTENSION}.specVersion is {vrm.get('specVersion')!r}, expected {VRM_SPEC_VERSION!r}"
        )
    used = document.get("extensionsUsed")
    if not isinstance(used, list) or VRM_EXTENSION not in used:
        errors.append(f"extensionsUsed does not list {VRM_EXTENSION}")

    meta = vrm.get("meta")
    if not isinstance(meta, dict):
        errors.append(f"{VRM_EXTENSION}.meta is missing or not an object")
        return errors

    name = meta.get("name")
    if not isinstance(name, str) or not name.strip():
        errors.append("meta.name is missing or blank")

    if not _valid_authors(meta.get("authors")):
        errors.append("meta.authors must be a non-empty list of non-blank strings")

    license_url = meta.get("licenseUrl")
    if license_url != vp.VRM_LICENSE_URL:
        errors.append(f"meta.licenseUrl is {license_url!r}, expected {vp.VRM_LICENSE_URL!r}")

    for key, allowed in vp.PERMISSIONS.items():
        if key not in meta:
            errors.append(f"meta.{key} is missing (must be set explicitly)")
            continue
        value = meta[key]
        expected_type = bool if any(type(v) is bool for v in allowed) else str
        if type(value) is not expected_type or value not in allowed:
            errors.append(f"meta.{key} has invalid value {value!r}")

    for key in OPTIONAL_STRING_META_FIELDS:
        if key in meta and type(meta[key]) is not str:
            errors.append(f"meta.{key} must be a string, got {type(meta[key]).__name__}")

    if "references" in meta:
        refs = meta["references"]
        if not isinstance(refs, list) or not all(type(item) is str for item in refs):
            errors.append("meta.references must be a list of strings")

    if "thumbnailImage" in meta:
        thumb = meta["thumbnailImage"]
        if type(thumb) is not int or thumb < 0:
            errors.append(f"meta.thumbnailImage must be a non-negative integer, got {thumb!r}")
        else:
            images = document.get("images")
            if not isinstance(images, list) or thumb >= len(images):
                count = len(images) if isinstance(images, list) else 0
                errors.append(f"meta.thumbnailImage index {thumb} is out of range (images={count})")

    if "extensions" in meta and not isinstance(meta["extensions"], dict):
        errors.append("meta.extensions must be an object")

    if require_mit:
        for key, expected in MIT_SFW_META.items():
            actual = meta.get(key)
            if type(actual) is not type(expected) or actual != expected:
                errors.append(f"MIT/SFW policy requires meta.{key}={expected!r}, got {actual!r}")
        if "copyrightInformation" in meta and isinstance(meta["copyrightInformation"], str):
            if not is_mit_compatible_copyright(meta["copyrightInformation"]):
                errors.append(
                    "MIT/SFW policy requires meta.copyrightInformation to match an unambiguous MIT notice "
                    f"without negation, restrictions, or extra license caveats, got {meta['copyrightInformation']!r}"
                )
        unexpected = sorted(set(meta) - ALLOWED_META_KEYS)
        if unexpected:
            errors.append(
                f"MIT/SFW policy rejects unexpected meta keys: {', '.join(unexpected)}"
            )

    return errors


def check_vrm_file(
    path: Path,
    *,
    require_mit: bool = False,
    max_bytes: int = vp.MAX_FILE_BYTES,
) -> dict:
    """Read and validate VRM 1.0 metadata in a .vrm/.glb file without modifying it."""
    report: dict = {
        "path": str(path),
        "valid": False,
        "require_mit": require_mit,
        "errors": [],
        "meta": None,
        "bin_sha256": None,
    }
    try:
        with path.open("rb") as handle:
            data = handle.read(max_bytes + 1)
        if len(data) > max_bytes:
            raise PatchError(f"File exceeds {max_bytes} bytes")
        document, trailing = parse_glb_chunks(data)
        report["bytes"] = len(data)
        report["bin_sha256"] = bin_chunk_sha256(trailing)
        errors = validate_vrm_metadata(document, require_mit=require_mit)
        ext = document.get("extensions")
        vrm = ext.get(VRM_EXTENSION) if isinstance(ext, dict) else None
        meta = vrm.get("meta") if isinstance(vrm, dict) else None
        if isinstance(meta, dict):
            report["meta"] = meta
        report["errors"] = errors
        report["valid"] = len(errors) == 0
    except (OSError, PatchError) as error:
        report["errors"] = [str(error)]
    return report


def patch_vrm_document(
    document: dict,
    *,
    name: str | None = None,
    authors: list[str] | None = None,
    copyright_info: str | None = None,
    fallback_name: str = "Elnath Avatar",
) -> dict:
    """Return a deep-copied document with clean MIT/SFW VRM 1.0 metadata applied.

    Only `extensions.VRMC_vrm.meta` (and ensuring `VRMC_vrm` is listed in
    `extensionsUsed`) is touched. All meshes, accessors, skins, materials,
    textures, morph targets, spring bones, and `_SOFT_*` attributes remain
    unchanged.
    """
    patched = copy.deepcopy(document)
    extensions = patched.get("extensions")
    vrm = extensions.get(VRM_EXTENSION) if isinstance(extensions, dict) else None
    if not isinstance(vrm, dict):
        raise PatchError(f"Cannot patch: {VRM_EXTENSION} extension is missing")
    if vrm.get("specVersion") != VRM_SPEC_VERSION:
        raise PatchError(
            f"Cannot patch: {VRM_EXTENSION}.specVersion is {vrm.get('specVersion')!r}, expected {VRM_SPEC_VERSION!r}"
        )

    used = patched.get("extensionsUsed")
    if used is None:
        patched["extensionsUsed"] = [VRM_EXTENSION]
    elif isinstance(used, list):
        if VRM_EXTENSION not in used:
            used.append(VRM_EXTENSION)
    else:
        raise PatchError("Cannot patch: extensionsUsed is not an array")

    existing_meta = vrm.get("meta")
    if existing_meta is None:
        existing_meta = {}
    elif not isinstance(existing_meta, dict):
        raise PatchError(f"Cannot patch: {VRM_EXTENSION}.meta is not an object")

    if name is not None:
        if not isinstance(name, str) or not name.strip():
            raise PatchError("--name must be a non-blank string")
        resolved_name = name.strip()
    else:
        prev_name = existing_meta.get("name")
        if isinstance(prev_name, str) and prev_name.strip():
            resolved_name = prev_name.strip()
        else:
            resolved_name = fallback_name.strip() or "Elnath Avatar"

    if authors is not None:
        cleaned = [a.strip() for a in authors if isinstance(a, str) and a.strip()]
        if not cleaned:
            raise PatchError("--author requires at least one non-blank author name")
        resolved_authors = cleaned
    elif _valid_authors(existing_meta.get("authors")):
        resolved_authors = [a.strip() for a in existing_meta["authors"]]
    else:
        resolved_authors = list(DEFAULT_AUTHORS)

    # Preserve extra VRM 1.0 meta fields (version, thumbnailImage, references, etc.)
    # while writing deterministic canonical MIT/SFW fields in stable order.
    new_meta: dict = {
        "name": resolved_name,
        "authors": resolved_authors,
    }
    if "version" in existing_meta:
        new_meta["version"] = existing_meta["version"]
    for key, value in MIT_SFW_META.items():
        new_meta[key] = value
    if copyright_info is not None:
        if not isinstance(copyright_info, str) or not copyright_info.strip():
            raise PatchError("--copyright must be a non-blank string mentioning MIT")
        cleaned_copyright = copyright_info.strip()
        if not is_mit_compatible_copyright(cleaned_copyright):
            raise PatchError(
                "--copyright must match an unambiguous MIT notice without negation, restrictions, or extra license caveats"
            )
        new_meta["copyrightInformation"] = cleaned_copyright
    elif "copyrightInformation" in existing_meta:
        prev_copy = existing_meta["copyrightInformation"]
        if not isinstance(prev_copy, str) or not is_mit_compatible_copyright(prev_copy):
            raise PatchError(
                "Existing meta.copyrightInformation is not MIT-compatible "
                f"({prev_copy!r}); pass --copyright with a MIT-compatible notice to replace it"
            )
        new_meta["copyrightInformation"] = prev_copy
    for key, value in existing_meta.items():
        if key not in new_meta:
            new_meta[key] = value

    vrm["meta"] = new_meta
    errors = validate_vrm_metadata(patched, require_mit=True)
    if errors:
        raise PatchError("Patched metadata failed self-check: " + "; ".join(errors))
    return patched


def _write_atomic(out: Path, payload: bytes, *, overwrite: bool) -> None:
    """Write `payload` to `out` via a same-directory temp file without truncating existing files."""
    out.parent.mkdir(parents=True, exist_ok=True)
    tmp_path: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="wb",
            dir=out.parent,
            prefix=f".{out.name}.",
            suffix=".tmp",
            delete=False,
        ) as handle:
            tmp_path = Path(handle.name)
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())

        if overwrite:
            os.replace(tmp_path, out)
            tmp_path = None
        else:
            try:
                os.link(tmp_path, out)
            except FileExistsError as exc:
                raise PatchError(
                    f"Output file already exists (pass --overwrite to replace): {out}"
                ) from exc
            except OSError as exc:
                raise PatchError(
                    f"Atomic hard-link publish failed for {out} "
                    f"(refusing non-atomic fallback write; pass --overwrite to use atomic replace): {exc}"
                ) from exc
    finally:
        if tmp_path is not None:
            try:
                tmp_path.unlink()
            except OSError:
                pass


def apply_mit_file(
    src: Path,
    out: Path,
    *,
    name: str | None = None,
    authors: list[str] | None = None,
    copyright_info: str | None = None,
    overwrite: bool = False,
    max_bytes: int = vp.MAX_FILE_BYTES,
) -> dict:
    """Write a MIT/SFW metadata-patched copy of `src` to `out`."""
    src_resolved = src.resolve()
    out_resolved = out.resolve()
    if src_resolved == out_resolved:
        raise PatchError("Refusing in-place overwrite: --out must differ from input path")
    if (out.exists() or out.is_symlink()) and not overwrite:
        raise PatchError(f"Output file already exists (pass --overwrite to replace): {out}")

    with src.open("rb") as handle:
        raw_in = handle.read(max_bytes + 1)
    if len(raw_in) > max_bytes:
        raise PatchError(f"Input file exceeds {max_bytes} bytes")

    document, trailing = parse_glb_chunks(raw_in)
    in_bin_hash = bin_chunk_sha256(trailing)
    patched_doc = patch_vrm_document(
        document,
        name=name,
        authors=authors,
        copyright_info=copyright_info,
        fallback_name=src.stem or "Elnath Avatar",
    )
    raw_out = pack_glb_chunks(patched_doc, trailing)

    # Round-trip verify before touching disk.
    verify_doc, verify_trailing = parse_glb_chunks(raw_out)
    out_bin_hash = bin_chunk_sha256(verify_trailing)
    if out_bin_hash != in_bin_hash:
        raise PatchError("Internal error: BIN chunk digest changed during patch")
    verify_errors = validate_vrm_metadata(verify_doc, require_mit=True)
    if verify_errors:
        raise PatchError("Internal error: serialized output failed verification")

    _write_atomic(out, raw_out, overwrite=overwrite)

    return {
        "input": str(src),
        "output": str(out),
        "input_bytes": len(raw_in),
        "output_bytes": len(raw_out),
        "bin_sha256": out_bin_hash,
        "output_sha256": hashlib.sha256(raw_out).hexdigest(),
        "meta": verify_doc["extensions"][VRM_EXTENSION]["meta"],
    }


def _emit(text: str, stream=None) -> None:
    target = stream or sys.stdout
    encoding = getattr(target, "encoding", None) or "utf-8"
    target.write(text.encode(encoding, "backslashreplace").decode(encoding) + "\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", type=Path, metavar="PATH", help="validate VRM 1.0 metadata without modifying file")
    mode.add_argument("--apply-mit", type=Path, metavar="PATH", help="apply MIT/SFW VRM 1.0 metadata to a copy")
    parser.add_argument("--out", type=Path, metavar="PATH", help="destination .vrm path for --apply-mit")
    parser.add_argument("--require-mit", action="store_true", help="with --check, enforce MIT/SFW policy values")
    parser.add_argument("--name", type=str, help="override meta.name when using --apply-mit")
    parser.add_argument("--author", action="append", dest="authors", help="override meta.authors (repeatable)")
    parser.add_argument("--copyright", type=str, dest="copyright_info",
                        help="override meta.copyrightInformation with a MIT-compatible notice when using --apply-mit")
    parser.add_argument("--overwrite", action="store_true", help="allow replacing an existing --out file")
    parser.add_argument("--max-bytes", type=int, default=vp.MAX_FILE_BYTES)
    parser.add_argument("--json", action="store_true", dest="as_json", help="print machine-readable JSON summary")
    args = parser.parse_args(argv)

    if args.max_bytes < 1:
        parser.error("--max-bytes must be positive")

    if args.check is not None:
        if (args.out is not None or args.name is not None or args.authors is not None
                or args.copyright_info is not None or args.overwrite):
            parser.error("--out, --name, --author, --copyright and --overwrite can only be used with --apply-mit")
        report = check_vrm_file(args.check, require_mit=args.require_mit, max_bytes=args.max_bytes)
        if args.as_json:
            _emit(json.dumps(report, indent=2))
        else:
            status = "PASS" if report["valid"] else "FAIL"
            _emit(f"{status} {args.check} (errors={len(report['errors'])})")
            for err in report["errors"]:
                _emit(f"  error: {err}")
        return 0 if report["valid"] else 1

    # --apply-mit mode
    if args.out is None:
        parser.error("--apply-mit requires --out PATH")
    if args.require_mit:
        parser.error("--require-mit can only be used with --check")
    try:
        summary = apply_mit_file(
            args.apply_mit,
            args.out,
            name=args.name,
            authors=args.authors,
            copyright_info=args.copyright_info,
            overwrite=args.overwrite,
            max_bytes=args.max_bytes,
        )
    except (OSError, PatchError) as error:
        _emit(f"error: {error}", sys.stderr)
        return 2

    if args.as_json:
        _emit(json.dumps(summary, indent=2))
    else:
        _emit(
            f"PATCHED {args.apply_mit} -> {args.out} "
            f"({summary['input_bytes']} -> {summary['output_bytes']} bytes, bin_sha256={summary['bin_sha256']})"
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
