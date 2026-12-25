# Rollup M Evidence — Victorian Architectural Depth + Net/Sim Perf & Option B Economy Sink

- **Tested commit (full workspace + Vulkan GPU):** `7426c40ece3f9d0c8cf431071b51ffda7c011aa4`
- **Tested commit (blind-review P2 fixes — `elnath_net` + docs):** `ee54aaf6d743d583dbac579af38a6aa0c9ee38f4`
- **Base:** `origin/main` at `b53e743cafc46fecb1443abd50b15363a229f0c5` (PR `#122` Rollup L)
- **Host:** `primary Windows 11 desktop` (Windows 11 Pro, AMD Ryzen 7 7800X3D, 31.1 GiB RAM, NVIDIA GeForce RTX 2080 Ti, Vulkan driver 621.40)
- **Date:** 2026-12-25 JST
- **Constituent blind-accepted slices:**
  1. `origin/feat/sp-l4-victorian-architectural-depth` (`9f932d035c438d8b2cc5d431f49377f61779a6f0`) — Silver Palace L4 Victorian architectural depth (see [slice evidence](2026-12-25-sp-l4-victorian-architectural-depth.md)).
  2. `origin/feat/wave-l5-net-sim-perf-and-econ-option-b` (`5d7bd205f086689570f49f83de69d75b641eca51`) — `ZoneServer::frames` cap, open-seat/disconnect cleanup, `Atlas::digest()` cache, 16-byte `Trail`, Option B resident store economy sink `cap_64_spoilage_1250bps_tax_1` (see [slice evidence](2026-12-25-wave-l5-net-sim-econ-option-b.md)).
- **Rollup integration commits:**
  - `56e8b0e3`: Merged S1 + Wave L5, resolved `docs/BACKLOG.md` and `docs/SYSTEMS.md` conflicts, regenerated `docs/ARCHITECTURE_MAP.md`.
  - `7426c40e`: Updated `tools/test_economy_option_b.py` to pass `sinks=False` when comparing against the pre-sink unbounded baseline now that `tools/economy_sim.py` defaults to `sinks=True` (Option B).
  - `ee54aaf6`: Added monotonic `disconnect_seq` on `ZoneServer`/`Seat` so same-tick named-seat disconnects during a paused simulation preserve exact disconnect order, updated `docs/FEATURE_CATALOG.md` (S1 crowned roads, granite curbs, cleared door thresholds) and `docs/SYSTEMS.md` (`first free seat`), and regenerated `docs/ARCHITECTURE_MAP.md`.

## Commands

| Check | Commit | Outcome | Details |
|---|---|---|---|
| `cargo fmt --all -- --check` | `ee54aaf6` | Passed | Clean formatting across workspace |
| `cargo clippy --locked --workspace --all-targets --keep-going -- -D warnings` | `7426c40e` | Passed | Zero warnings across all crates (`elnath_net` re-verified at `ee54aaf6`) |
| `cargo test --locked --no-fail-fast -p elnath_core -p elnath_worldgen -p elnath_sim -p elnath_net -- --test-threads=2` | `7426c40e` | Passed | Included in `1,200` Rust CPU passed, `0` failed |
| `cargo test --locked -p elnath_net -- --test-threads=2` | `ee54aaf6` | Passed | All `elnath_net` unit (`82/82`) + integration tests passed including same-tick paused disconnect ordering |
| `cargo test --locked --no-fail-fast -p elnath_client -- --test-threads=4` | `7426c40e` | Passed | Included in `1,200` Rust CPU passed, `0` failed (`50` ignored GPU/live-DB tests; `elnath_client` untouched by `ee54aaf6`) |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` + `test_economy_option_b.py` | `7426c40e` | Passed (stdlib) | `367` stdlib tests passed (`15/15` in `test_economy_option_b.py`); `test_textures.py` skipped under `-I` (requires optional Pillow) |
| `python -I -B tools/generate_architecture_map.py --check` | `ee54aaf6` | Passed | `docs/ARCHITECTURE_MAP.md` current |
| `python -I -B tools/audit_provenance.py` | `ee54aaf6` | Passed | `42` assets, `884` crates, `0` errors |
| `python -I -B tools/audit_locales.py` | `7426c40e` | Passed | `en-US.ftl` & `ja-JP.ftl` parity (`244` keys, `28` help keys, `0` errors) |
| `python -I -B tools/audit_shaders.py` | `7426c40e` | Passed | `9` shaders, `1,860` LOC, `0` errors, `0` warnings |
| `python -I -B tools/audit_save_compat.py --check-repo` | `7426c40e` | Passed | Protocol `0x454C4E4154480009` (v9), schemas verified, `0` errors |
| `git diff --check origin/main..HEAD` | `ee54aaf6` | Passed | Zero whitespace/conflict markers |
| `cargo test --locked -p elnath_client --test qa_suite -- --ignored --nocapture --test-threads=1` | `7426c40e` | Passed | `3/3` hidden Vulkan QA tests on RTX 2080 Ti (`elnath_client` untouched by `ee54aaf6`) |
| `cargo test --locked -p elnath_client --test render_qa -- --ignored --nocapture --test-threads=1` | `7426c40e` | Passed | `4/4` hidden Vulkan render QA tests on RTX 2080 Ti |
| `cargo test --locked -p elnath_client --test motion_qa -- --ignored --nocapture --test-threads=1` | `7426c40e` | Passed | `8/8` hidden Vulkan motion QA tests on RTX 2080 Ti (`2` non-ignored filtered out) |

## Callers checked

- `crates/elnath_client/src/{facade,scenery,street}.rs` — Victorian architectural depth facades, crowned cobble roads, curb paving, doorway clearance, and plaza curb corners exercised by CPU unit tests and RTX 2080 Ti `qa_suite` / `render_qa`.
- `crates/elnath_net/src/{server,client,lib,bin/elnath_server}.rs` — `ZoneServer::frames` cap, disconnect/open-seat release, monotonic `disconnect_seq`, and named-seat reservation exercised by `server::tests`, `seat_cleanup.rs`, `seat_tokens.rs`, `convergence.rs`, and `restart_gift*.rs`.
- `crates/elnath_sim/src/{atlas,simulation,trail,routine,clock}.rs` — cached `Atlas::digest()`, 16-byte `Trail`, and Option B resident store cap (`64`), midnight spoilage (`12.5%`), and stall tax (`1` raw) exercised by `atlas_codec.rs`, `crafting.rs`, `economy_stress.rs`, `sim_perf.rs`, and `economy_invariants.rs`.
- `tools/{economy_sim,economy_report,economy_option_b,test_economy_option_b}.py` — Option B default parity and pre-sink baseline parity (`sinks=False`).

## Limitations

- Hidden Vulkan GPU tests (`15/15`) verify rendering, shading, prepass, and motion determinism on RTX 2080 Ti, not a live human playtest.
- `Atlas::digest()` fragment caching cuts digest cost on 59/60 non-deciding ticks, while the 1/60 deciding tick clears all routine fragments (205.9–240.3 µs vs. 100.6–116.8 µs full serialization; see Wave L5 evidence); per-resident dirty tracking is deferred past Gate 0A's `simulation.rs` split.
- `tools/test_textures.py` was not run under `-I` because Pillow is an optional dev dependency outside stdlib.
- Live PostgreSQL 18.7 integration tests remain `#[ignore]` (`unknown` live-DB run in this rollup; untouched by Rollup M).
