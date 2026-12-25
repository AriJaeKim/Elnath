# Reproducible playtest release packager

- Date: 2026-12-25 JST
- Tested commit: 853e294befc1c4f931a9837804bd02f344cd6625
- Base: main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D 8-Core Processor, Python 3.14.7. No GPU run and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_package_playtest.py" -v` | 14 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (42 assets, 884 crates) | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Callers checked

None in the shipped Rust binaries. `tools/package_playtest.py` is a standalone developer release command using the Python standard library only. CI executes `tools/test_package_playtest.py` automatically through the existing `tools/test_*.py` discovery loop in `.github/workflows/ci.yml`.

## Limitations

- Tested on Windows 11 with Python 3.14.7 only; not yet executed on Ubuntu Linux CI.
- Real-repository packaging test (`test_real_repository_assets_package_and_verify_cleanly`) validated all 42 tracked assets in `assets/PROVENANCE.json` using synthetic dummy client/server executables; no compiled `--release` Rust binaries were packaged or executed.
- No hidden Vulkan smoke run and no human playtest apply to this tooling-only slice.
- Shared documentation indexes (`docs/FEATURE_CATALOG.md`, `docs/SYSTEMS.md`, `docs/BACKLOG.md`) were not modified on this parallel slice.
