# W12-3 (Pass 19 C45) Plots shade cloth shortcut

- Date: 2026-12-29 JST
- Tested commit: c3a53f946f07cf4dd98d1718ab854acf75dc3c9a
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104
- Host: Windows 11 x86_64 CPU workstation, debug

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
$env:CARGO_TARGET_DIR=(Resolve-Path ../t3-b14aded8-52ea648fd8f407bc/target).Path
```

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `cargo test --locked -p elnath_client --bins plots -- --test-threads=1` | 8 | 0 | 0 (1299 filtered out) |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | 3 runs, zero findings before and after staging evidence | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 1 | 0 | 0 |
| `git diff --check origin/main..HEAD` | 1 per commit | 0 | 0 |

The initial evidence diff check flagged a CRLF ending. Normalizing to LF resolved it. The cold build was stopped before tests due to low disk space. The successful retry reused a Wave 11 target directory and rebuilt the project crates.

## Callers checked

The plots panel tests exercised both locales, key 8 shade intents, replicated toggles and planted plot metrics. The performance pass covered allocation-free warmed refresh and shade preview. For the coding practices pass, a byte comparison against the base confirmed only the two `plots-actions-tend` values changed, preserving digit order and using single spaces.

## SHA-256 for the rollup

| Asset | SHA-256 |
|---|---|
| `assets/locales/panels/plots.en-US.ftl` | `0adeffbff60917cd31a5471256aa0b255ec9872b227a71c3c3e2147d88bb6e1c` |
| `assets/locales/panels/plots.ja-JP.ftl` | `85f3308010a8d24e3ccf5c3fa727da8db90d71a24aa13c61339fe2350061face` |

## Limitations

The rows with `[8] SHADE CLOTH` and `[8] SHAKO NETTO` measure 57 and 61 ASCII bytes respectively, within the 61-byte budget for 488 px at 13 px. No pixel measurement, GPU run or human playtest. The rollup owner handles provenance, shared indexes and combined checks. Independent review remains pending.
