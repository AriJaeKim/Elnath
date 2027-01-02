"""Check locked Cargo declarations and tracked Elnath assets without building."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
    try:
        from _win_which import resolve_non_cwd_binary
    finally:
        sys.path.remove(_TOOLS_DIR)
else:
    from _win_which import resolve_non_cwd_binary


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "assets/PROVENANCE.json"
MEDIA = frozenset({
    ".vrm", ".vrma", ".glb", ".gltf", ".obj", ".stl", ".ply",
    ".usdz", ".usda", ".usdc", ".blend", ".fbx", ".bin",
    ".png", ".jpg", ".jpeg", ".webp", ".ktx2", ".exr", ".hdr", ".dds",
    ".tga", ".gif", ".svg", ".bmp", ".tif", ".tiff", ".avif", ".ico",
    ".wav", ".ogg", ".mp3", ".flac", ".m4a", ".opus", ".aac",
    ".mp4", ".webm", ".mov",
    ".ttf", ".otf", ".woff", ".woff2", ".eot",
})
ASSET_LICENSES = {"MIT", "Apache-2.0", "CC0-1.0"}
DIRECT_LICENSES = {
    "MIT", "Apache-2.0", "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause", "BSD-3-Clause", "Zlib", "PostgreSQL",
}
TRANSITIVE_LICENSES = DIRECT_LICENSES | {"BSL-1.0", "ISC", "MIT-0", "Unicode-3.0"}
TEXT_CRLF_SUFFIXES = frozenset({
    ".md", ".ftl", ".svg", ".gltf", ".json", ".txt", ".ron", ".toml",
})


def approved(expression, allowed=TRANSITIVE_LICENSES):
    """Parse the whole expression, including both branches of every choice."""
    if not isinstance(expression, str):
        return False
    # Cargo historically used a slash for dual licensing.
    if "/" in expression:
        if not re.fullmatch(r"\s*[\w.-]+\s*/\s*[\w.-]+\s*", expression, re.ASCII):
            return False
        expression = expression.replace("/", " OR ")
    tokens = re.findall(r"[()]|[^\s()]+", expression)[::-1]

    def take(token):
        if tokens and tokens[-1] == token:
            tokens.pop()
            return True
        return False

    def identifier():
        if not tokens or tokens[-1] in {"AND", "OR", "WITH"}:
            raise ValueError
        token = tokens.pop()
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*\+?", token):
            raise ValueError
        return token

    def atom():
        if take("("):
            result = choice()
            if not take(")"):
                raise ValueError
            return result
        term = identifier()
        if take("WITH"):
            term += " WITH " + identifier()
        return term in allowed

    def conjunction():
        result = atom()
        while take("AND"):
            result &= atom()
        return result

    def choice():
        result = conjunction()
        while take("OR"):
            result |= conjunction()
        return result

    try:
        return choice() and not tokens
    except (ValueError, RecursionError):
        return False


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def _has_surrogate(text):
    return any(0xD800 <= ord(ch) <= 0xDFFF for ch in text)


def _display_path(text):
    if not _has_surrogate(text):
        return text
    return text.encode("utf-8", "surrogateescape").decode("utf-8", "backslashreplace")


def _resolve_tool(spec, root=None):
    binary = resolve_non_cwd_binary(str(spec))
    if binary is None:
        raise ValueError(f"{spec} executable not found on PATH")
    if root is not None and not os.path.split(str(spec))[0]:
        try:
            root_resolved = Path(root).resolve()
            if binary.resolve().parent == root_resolved:
                raise ValueError(f"refusing to execute {spec} from audited root {root_resolved}")
        except OSError as exc:
            raise ValueError(f"failed to validate {spec} executable path: {exc}") from exc
    return str(binary)


def run(root, *args):
    cmd = (_resolve_tool(args[0], root), *args[1:])
    result = subprocess.run(cmd, cwd=root, capture_output=True)
    if result.returncode:
        raise ValueError(f"{args[0]} failed: {result.stderr.decode('utf-8', 'replace').strip()}")
    return result.stdout.decode("utf-8", errors="surrogateescape")


def inactive_leafwing(package, nodes, members):
    """Cargo reports weak feature edges even with Lightyear's leafwing off."""
    registry = "registry+https://github.com/rust-lang/crates.io-index#"
    chain = [
        registry + "dyn-eq@0.1.4",
        registry + "leafwing-input-manager@0.22.0",
        registry + "lightyear_inputs_leafwing@0.31.0",
        registry + "lightyear@0.31.0",
    ]
    if (package.get("id") != chain[0] or package["name"] != "dyn-eq"
            or package["version"] != "0.1.4" or package["license"] != "MPL-2.0"):
        return False
    for child, parent in zip(chain, chain[1:]):
        parents = {key for key, node in nodes.items() if child in node["dependencies"]}
        if child in members or parents != {parent}:
            return False
    features = nodes[chain[-1]]["features"]
    return isinstance(features, list) and "leafwing" not in features


def audit_crates(metadata, errors):
    if not isinstance(metadata, dict):
        raise ValueError("expected a Cargo metadata object")
    packages = metadata.get("packages")
    if not isinstance(packages, list) or not packages:
        raise ValueError("expected a nonempty Cargo packages array")
    resolve = metadata.get("resolve")
    workspace_members = metadata.get("workspace_members")
    if not isinstance(resolve, dict) or not isinstance(workspace_members, list):
        raise ValueError(
            "expected Cargo metadata with a resolve object and workspace_members array "
            "(do not use --no-deps)"
        )
    graph = resolve.get("nodes")
    if not isinstance(graph, list):
        raise ValueError("expected a Cargo resolve.nodes array")
    if not all(isinstance(member, str) for member in workspace_members):
        raise ValueError("expected string entries in Cargo workspace_members")
    members = set(workspace_members)
    if not all(isinstance(node, dict) and isinstance(node.get("id"), str) for node in graph):
        raise ValueError("expected Cargo resolve nodes with string IDs")
    nodes = {node["id"]: node for node in graph}
    if not all(isinstance(p, dict) and isinstance(p.get("id"), str) for p in packages):
        raise ValueError("expected Cargo packages with string IDs")
    if (not members or not members <= nodes.keys() or len(nodes) != len(graph)
            or len(packages) != len(nodes) or {p["id"] for p in packages} != nodes.keys()):
        raise ValueError("inconsistent Cargo package and resolve IDs")
    direct = set()
    for key, node in nodes.items():
        deps = node.get("dependencies")
        if (not isinstance(deps, list) or not all(isinstance(d, str) for d in deps)
                or not set(deps) <= nodes.keys()):
            raise ValueError(f"invalid dependencies for {key}")
        if key in members:
            direct.update(deps)
    graph_checked = True

    expressions, inactive = set(), []
    for package in packages:
        if not isinstance(package, dict) or not isinstance(package.get("name"), str):
            raise ValueError("missing Cargo package name")
        if not package["name"].strip():
            raise ValueError("empty Cargo package name")
        label = f"{package['name']} {package.get('version', '')}".strip()
        expression = package.get("license")
        if package.get("license_file") is not None:
            errors.append(f"{label}: unreviewed license_file {package['license_file']!r}")
        if not isinstance(expression, str) or not expression.strip():
            errors.append(f"{label}: missing SPDX license")
            continue
        expressions.add(expression)
        key = package.get("id")
        allowed = DIRECT_LICENSES if key in members or key in direct else TRANSITIVE_LICENSES
        if not approved(expression, allowed):
            if inactive_leafwing(package, nodes, members):
                inactive.append(label)
            else:
                errors.append(f"{label}: unapproved license {expression!r}")
    return len(packages), sorted(expressions), inactive, graph_checked


def audit_assets(root, errors):
    root = Path(root).resolve()
    tracked = set(run(root, "git", "ls-files", "-z").split("\0"))
    tracked.discard("")
    if MANIFEST not in tracked:
        raise ValueError("manifest must be tracked by Git")
    untracked = set(
        run(root, "git", "ls-files", "--others", "-z", "--", "assets")
        .split("\0")
    )
    untracked.discard("")
    for name in sorted(untracked):
        errors.append(f"{_display_path(name)}: untracked asset under assets/")
    assets = {name for name in tracked if name.startswith("assets/")
              or Path(name).suffix.lower() in MEDIA} - {MANIFEST}
    path = root / MANIFEST
    if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(root):
        raise ValueError(f"{MANIFEST} must be a regular file")
    records = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    if not isinstance(records, dict):
        raise ValueError(f"{MANIFEST} must map repository paths to records")
    for name in sorted(records.keys() - assets):
        errors.append(f"{_display_path(name)}: stale manifest entry")
    for name in sorted(assets - records.keys()):
        errors.append(f"{_display_path(name)}: missing manifest entry")

    required = {"sha256", "license", "origin", "author"}
    for name in sorted(assets & records.keys()):
        record = records[name]
        if not isinstance(record, dict):
            errors.append(f"{name}: expected an object")
            continue
        unknown = record.keys() - required - {"generator"}
        if unknown:
            errors.append(f"{name}: unknown fields {sorted(unknown)}")
        if any(not isinstance(record.get(k), str) or not record[k].strip()
               for k in required | record.keys()):
            errors.append(f"{name}: missing or invalid provenance fields")
            continue
        if record["license"] not in ASSET_LICENSES:
            errors.append(f"{name}: unapproved asset license {record['license']!r}")
        generator = record.get("generator")
        if generator:
            gen_path = root / generator
            if (generator not in tracked or gen_path.is_symlink()
                    or not gen_path.is_file() or not gen_path.resolve().is_relative_to(root)):
                errors.append(f"{name}: missing tracked generator {generator!r}")
        path = root / name
        if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(root):
            errors.append(f"{name}: missing or non-regular file")
            continue
        data = path.read_bytes()
        if path.suffix.lower() in TEXT_CRLF_SUFFIXES:
            data = data.replace(b"\r\n", b"\n")
        digest = hashlib.sha256(data).hexdigest()
        if record["sha256"] != digest:
            errors.append(f"{name}: SHA-256 mismatch, got {digest}")
    return len(assets)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--metadata-json", type=Path, help="use a saved Cargo metadata document")
    args = parser.parse_args(argv)
    errors = []
    crates = assets = None
    expressions, inactive, graph_checked = [], [], False
    try:
        if args.metadata_json:
            raw = args.metadata_json.read_text(encoding="utf-8")
        else:
            raw = run(ROOT, "cargo", "metadata", "--locked", "--format-version", "1", "--offline")
            if _has_surrogate(raw):
                raise ValueError("Cargo metadata output is not valid UTF-8")
        metadata = json.loads(raw, object_pairs_hook=unique_object)
        crates, expressions, inactive, graph_checked = audit_crates(metadata, errors)
    except (OSError, ValueError, TypeError, KeyError, RecursionError) as exc:
        errors.append(f"Cargo metadata: {exc}")
    try:
        assets = audit_assets(ROOT, errors)
    except (OSError, ValueError, RecursionError) as exc:
        errors.append(f"{MANIFEST}: {exc}")
    print(json.dumps({
        "status": "fail" if errors else "pass",
        "audited_crates": crates, "audited_assets": assets,
        "graph_checked": graph_checked,
        "unique_spdx_expressions": len(expressions) if crates is not None else None,
        "expressions": expressions, "inactive_optional": inactive, "errors": errors,
    }, sort_keys=True))
    return int(bool(errors))


if __name__ == "__main__":
    sys.exit(main())
