# Polymath 4.1 dual-lobe skin specular

- Date 2026-12-27 JST
- Tested commit `7dbe8fa7e2f03be194bebfbdf1dbae0486663ece`
- Base `origin/main` at `ba28780574536b96a15bd3218d853ee8c43d525e`
- Windows 11 Home, Core i7-11370H, Rust 1.100.1, unoptimized dev and test profiles with debug info disabled, two build jobs and one test thread

## Commands

| Command | Passed | Failed | Skipped or filtered |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client -- silk` | 60 | 0 | 0 ignored, 961 filtered (943 unit, 11 motion_qa, 3 qa_suite, 4 render_qa) |
| `python -I -B tools/audit_shaders.py` | 11 shaders | 0 errors, 0 warnings | 0 |
| `python -I -B tools/audit_shaders.py --strict` | 11 shaders | 0 errors, 0 warnings | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | 60 assets, 898 crates | 0 errors | 0 |
| `git diff --check` and `git diff --check HEAD^ HEAD` | both pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | refresh deferred to rollup |

The test run used `RUST_TEST_NOCAPTURE=1` to report the integration values.

## Callers and energy

In Hybrid and Endfield, the Silk fragment's `semi_pbr` block calls `response` and `sun_specular`. FACE and SKIN now combine 70% broad GGX (perceptual roughness 0.58) and 30% narrow GGX (0.44) before the existing sun shoulder. Both use the same `normal_spread` through `widened`. The clean-room implementation reuses Bevy's GGX and Schlick terms. No new dependencies.

`skin_sun_preserves_integrated_energy_over_32_angles` compares against roughness 0.52 at 32 views from normal to grazing. Each view integrates 32 equal cosine intervals and 64 azimuths over the light hemisphere. The raw white furnace uses unit Fresnel. The sun includes dielectric Schlick (F0 0.04), gain 3.927 and the shared shoulder. The test checks both integrals at every view against the 5% tolerance, caps the head-on peak increase at 5% and checks zero light cosines and opposing directions. Means below are over the 32 views. Maxima are absolute relative differences from the baseline at individual views.

| Added squared alpha | Mean single sun | Mean dual sun | Max sun change | Max furnace change |
|---|---:|---:|---:|---:|
| 0 | 0.14111325 | 0.1403083 | 1.9949% | 2.7577% |
| 0.02 | 0.14275622 | 0.14186566 | 1.8558% | 2.5855% |
| 0.18 | 0.13250081 | 0.13096176 | 2.0206% | 2.2436% |

A separate double-precision calculation with 128 cosine intervals and 256 azimuths at the same views gave a maximum sun change of 2.03% or less across all three spreads.

## Performance and regression checks

- Source comparison against the base found 9 bindings, 8 texture sampling sites and 1 normal spread evaluation before and after. The shader uniform declaration is identical and the Rust and shader layout checks agree at 192 bytes. Only semi-PBR skin adds a second GGX evaluation. No draw submission, heap allocation, simulation or replay changes.
- The shader routing tests cover the ZZZ exclusion and both skin guards. Removing the skin branches and inlining the single reflection recovered the original non-skin shader after dropping the unused spread argument. A local probe parsed the assembled Silk, mist and lantern source with WESL and validated the isolated sun fragment with Naga.

## Limitations

RTX 2080 Ti portrait GPU capture, frame timing and index refresh (architecture map, feature catalog, systems and backlog) are deferred to rollup. The two new tests change the generated map. No hidden GPU run or human playtest was performed. Independent blind review remains pending.
