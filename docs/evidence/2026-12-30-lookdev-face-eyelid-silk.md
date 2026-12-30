# Resolve eye line materials and warm the unset skin shade

- Date: 2026-12-30 JST
- Tested implementation f237c3f584c82ba6d6008f561efae36f1d6e5ff2
- Base 53a4ac8b7088ee1c3f192e7fa5c28bc28ea758fb
- Host: Windows 11, debug, CPU only, `CARGO_BUILD_JOBS=2`

## Round 1 review fixes

- Owner labels split on camelCase (`CS_LowerLash_L`). A lid crease is a painted line with no hull; bare `Eyelid` stays face skin.
- Clothing and trim words share one vocabulary with the scalp check, so `Coat` under `Head` or `Head_Bow` stays cloth with `AmbiguousPaint`.
- `CS / Lower_L` and `CS_Crease_R` reach the label resolver.
- Parts resolved to eyelid skin follow Studio skin edits and reset.
- `assets/avatars/README.md` documents the rules; its hash in `assets/PROVENANCE.json` is updated.

camelCase splitting applies to owner labels only. Material names keep their tokens, so `BaseLayer` still matches and `JacketTrim` does not join the jacket layer.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --bin elnath_client --tests -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client silk:: -- --test-threads=2` | 86 | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client fitting:: -- --test-threads=2` | 7 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, 0 errors | 0 | 0 |
| `git diff --check 53a4ac8b7088ee1c3f192e7fa5c28bc28ea758fb` | pass (exit 0) | 0 | 0 |

The package has no library target, so `--bin elnath_client` stands in for `--lib`.

Performance: the label and shade lookups run once when a part is dressed. Refit adds one material lookup for bare `lower` and `crease` parts. Nothing was added per frame, to the shader or to the Silk uniform. Frame time was not measured.

## Callers checked

`silk::dress` and `fitting::fit` run chained in the unit tests, including a palette edit and reset. `material_tokens` callers are unchanged; `label_tokens` is called only by `owned_surface`. `fitting::colors` is also read by the customizer's palette check, which now counts `eyelid` materials.

## Limitations

No GPU run and no human playtest. Ownership comes from mesh, primitive and owning node names only; sibling primitives are not consulted. The customizer's palette check reads material names, so a rig whose only skin part is a bare `Lower` or `Crease` does not enable the palette rows by itself. CI is pending.
