# Rollup M Evidence — Victorian Architectural Depth + Net/Sim Perf & Option B Economy Sink

- **Tested commit:** `7426c40ece3f9d0c8cf431071b51ffda7c011aa4`
- **Base:** `origin/main` at `b53e743cafc46fecb1443abd50b15363a229f0c5` (PR `#122` Rollup L)
- **Host:** `Ariels-PC` (Windows 11 Pro, AMD Ryzen 7 7800X3D, 31.1 GiB RAM, NVIDIA GeForce RTX 2080 Ti, Vulkan driver 621.40)
- **Date:** 2026-12-25 JST
- **Constituent blind-accepted slices:**
  1. `origin/feat/sp-l4-victorian-architectural-depth` (`9f932d035c438d8b2cc5d431f49377f61779a6f0`) — Silver Palace L4 Victorian architectural depth (see [slice evidence](2026-12-25-sp-l4-victorian-architectural-depth.md) and [fix evidence](2026-12-25-s1-blind-review-fix.md) if present).
  2. `origin/feat/wave-l5-net-sim-perf-and-econ-option-b` (`5d7bd205f086689570f49f83de69d75b641eca51`) — `ZoneServer::frames` cap, open-seat/disconnect cleanup, `Atlas::digest()` cache, 16-byte `Trail`, Option B resident store economy sink `cap_64_spoilage_1250bps_tax_1` (see [slice evidence](2026-12-25-wave-l5-net-sim-econ-option-b.md)).
- **Rollup integration fix (`7426c40e`):** Reconciled `docs/BACKLOG.md` and `docs/SYSTEMS.md` conflicts, regenerated `docs/ARCHITECTURE_MAP.md`, and updated `tools/test_economy_option_b.py` to pass `sinks=False` when comparing against the pre-sink unbounded baseline now that `tools/economy_sim.py` defaults to `sinks=True` (Option B).

## Commands

| Check | Outcome | Details |
|---|---|---|
| `cargo fmt --all -- --check` | Passed | Clean formatting across workspace |
| `cargo clippy --locked --workspace --all-targets --keep-going -- -D warnings` | Passed | Zero warnings |
| `cargo test --locked --no-fail-fast -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net -- --test-threads=2` | Passed | Included in `1,200` Rust CPU passed, `0` failed |
| `cargo test --locked --no-fail-fast -p elnath_client -- --test-threads=4` | Passed | Included in `1,200` Rust CPU passed, `0` failed (`50` ignored GPU/live-DB tests) |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` + `test_economy_option_b.py` | Passed (stdlib) | `367` stdlib tests passed (`15/15` in `test_economy_option_b.py` after `7426c40e`); `test_textures.py` skipped under `-I` (requires optional Pillow) |
| `python -I -B tools/generate_architecture_map.py --check` | Passed | `docs/ARCHITECTURE_MAP.md` current |
| `python -I -B tools/audit_provenance.py` | Passed | `42` assets, `884` crates, `0` errors |
| `python -I -B tools/audit_locales.py` | Passed | `en-US.ftl` & `ja-JP.ftl` parity (`244` keys, `28` help keys, `0` errors) |
| `python -I -B tools/audit_shaders.py` | Passed | `9` shaders, `1,860` LOC, `0` errors, `0` warnings |
| `python -I -B tools/audit_save_compat.py --check-repo` | Passed | Protocol `0x454C4E4154480009` (v9), schemas verified, `0` errors |
| `git diff --check origin/main..HEAD` | Passed | Zero whitespace/conflict markers |
| `cargo test --locked -p elnath_client --test qa_suite -- --ignored --nocapture --test-threads=1` | Passed | `3/3` hidden Vulkan QA tests on RTX 2080 Ti |
| `cargo test --locked -p elnath_client --test render_qa -- --ignored --nocapture --test-threads=1` | Passed | `4/4` hidden Vulkan render QA tests on RTX 2080 Ti |
| `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | Passed | `8/8` hidden Vulkan motion QA tests on RTX 2080 Ti (`2` non-ignored filtered out) |

## Callers checked

- `crates/elnath_client/src/scenery.rs` / `props.rs` / `masonry.rs` — Victorian architectural depth props, curb paving, doorway clearance, and plaza curb corners exercised by CPU unit tests and RTX 2080 Ti `qa_suite` / `render_qa`.
- `crates/elnath_net/src/server.rs` & `bin/elnath_server.rs` — `ZoneServer::frames` cap, disconnect/open-seat release, and named-seat reservation exercised by `seat_cleanup.rs`, `seat_tokens.rs`, `convergence.rs`, and `restart_gift*.rs`.
- `crates/elnath_sim/src/atlas.rs`, `simulation.rs`, `trail.rs`, `routine.rs` — cached `Atlas::digest()`, 16-byte `Trail`, and Option B resident store cap (`64`), midnight spoilage (`12.5%`), and stall tax (`1` raw) exercised by `atlas_codec.rs`, `crafting.rs`, `economy_stress.rs`, `sim_perf.rs`, and `economy_invariants.rs`.
- `tools/economy_sim.py`, `tools/economy_report.py`, `tools/economy_option_b.py` — Option B default parity and pre-sink baseline parity (`sinks=False`).

## Limitations

- Hidden Vulkan GPU tests (`15/15`) verify rendering, shading, prepass, and motion determinism on RTX 2080 Ti, not a live human playtest.
- `tools/test_textures.py` was not run under `-I` because Pillow is an optional dev dependency outside stdlib.
- Live PostgreSQL 18.7 integration tests remain `#[ignore]` (`unknown` live-DB run in this rollup; untouched by Rollup M).
