# W11-3 · Walking ends tea in solo F1 help

- Date: 2026-12-29 JST
- Tested commit: 7c843e35ae37ee8fac89c0c7317ce6ecd5dd1266
- Base: origin/main at 23edcec3d7a98b7de229676f9f8bd987dc32d104
- Host: Windows 11 x86_64 CPU workstation, debug build with debug info disabled

## Commands

```powershell
$env:CARGO_BUILD_JOBS="1"; $env:CARGO_INCREMENTAL="0"; $env:RUSTC_WRAPPER=""; $env:CARGO_PROFILE_DEV_DEBUG="0"; $env:RUST_TEST_THREADS="1"
```

| Command | Passed | Failed | Skipped |
|---|---:|---:|---:|
| `git fetch origin` | 1 | 0 | 0 |
| `cargo test --locked -p elnath_client --bins help -- --test-threads=1` | 13 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` before and after staging evidence | 2 | 0 | 0 |
| `git diff --check origin/main..HEAD` | 1 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 1 | 0 | 0 |

## Callers checked

The client help tests open the optional F1 card in both locales and compare solo and connected rows. Only solo shows T and the tea hint. The layout test checks the 42-byte limit. The help filter excluded 1,294 unrelated tests.

## Rollup SHA-256 values

- `assets/locales/en-US.ftl` — `de6009325c4625df5803a2f96dbc5b12aabfa03cebefba1c9858c36447c703e9`
- `assets/locales/ja-JP.ftl` — `6f4c3605028945a2ce82a03838df11d65c56711dfad84de5da65b202573f8b61`

## Slice gates

- Performance Pass — only existing text changed. English uses 37 bytes and romaji uses 36, both within the full-size layout budget.
- Good Coding Practices Pass — only line 267 changed in each locale. Both retain identical sets of 261 unique keys including 28 help keys.

## Limitations

No GPU run or human playtest. The rollup owner updates provenance and shared indexes. Independent review remains pending.
