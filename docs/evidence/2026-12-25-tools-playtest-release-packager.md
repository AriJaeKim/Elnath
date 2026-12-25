# Reproducible playtest release packager (`tools/package_playtest.py`)

- Date: 2026-12-25 JST
- Tested commit: c41d12e0520ba136cedf0acc02b8dd2b3d47238f
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. No GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_package_playtest.py" -v` | 19 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Summary of checks

- Synthetic staging produces `elnath-<tag>-windows-x86_64/` (`elnath_client.exe`, `elnath_server.exe`, `LICENSE`, `README.md`, optional `NOTICE`/`THANKS.md`, `assets/`), deterministic zip archive `elnath-<tag>-windows-x86_64.zip`, sorted UTF-8 no-BOM LF inner and outer `SHA256SUMS.txt`, and `release_manifest.json`.
- Bit-for-bit reproducibility confirmed across two independent runs with perturbed source mtimes.
- Forbidden/private filename rejection verified for `*.ajian`, `Start.html`, `Thumbs.db`, `.DS_Store`, `*.pdb`, `*.save`, and `*.seats` (including case variants, provenance-listed entries, and binary inputs).
- Validation failures verified for missing/directory/empty binaries, missing tracked assets, untracked stray files under `assets/`, SHA-256 mismatches, unapproved asset licenses, duplicate provenance JSON keys, invalid release tags, missing required docs, unsafe `--out-dir` overlap, and BOM/CRLF checksum files.
- Zip round-trip extraction and tamper detection verified against inner/outer `SHA256SUMS.txt` and `release_manifest.json`.
- Real repository `assets/` tree and `assets/PROVENANCE.json` packaged cleanly into a temporary directory with synthetic binaries.

## Callers checked

None in the Rust game crates. `tools/package_playtest.py` is a standalone release-packaging CLI automating `elnath-playtest-release` staging, checksums, zip integrity checks, and manifest emission. GitHub Actions CI discovers and runs `tools/test_package_playtest.py` via the `tools/test_*.py` loop in `.github/workflows/ci.yml`.

## Limitations

- Pure Python stdlib slice: zero Rust builds were run, and no compiled `elnath_client.exe` / `elnath_server.exe` binaries were packaged.
- No hidden GPU Vulkan `--smoke` run and no human playtest were performed.
- Executed locally on Windows 11 with Python 3.14.7; Linux (`ubuntu-24.04`) execution relies on hosted CI.
