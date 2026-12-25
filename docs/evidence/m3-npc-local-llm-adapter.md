# Client-side local LLM NPC adapter and deterministic offline replay harness

- Date: 2026-12-25 JST
- Tested commit: `a510b1dec746e199c3ae7bb47c21d2d3f9238924` (Rust targets unchanged since `de9f6331bf279aea200cccd978c633e45d001e01`)
- Base: `origin/main` at `94645d3910886a651b5c870d6837d8bcd8920b35`
- Host: Windows 11 Pro (`primary Windows 11 desktop`), AMD Ryzen 7 7800X3D, 31.1 GB RAM, `rustc 1.100.1`, Python 3.14.7. Debug build, CPU only (no GPU run).

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0` while host RAM was `55.6%` (`<= 85%` guard) and CPU was `1%`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass, exit 0 | | |
| `cargo test --locked -p elnath_client --bin elnath_client npc_llm -- --test-threads=2` (3 consecutive passes) | 10 (×3 = 30) | 0 | 0 (542 filtered out) |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | | |
| `python -I -B -m unittest discover -s tools -p test_npc_llm_replay.py -v` | 13 | 0 | 0 |
| `python -I -B tools/npc_llm_replay.py --self-check` | pass, exit 0 | | |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B -m unittest discover -s tools -p test_architecture_map.py` | 7 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 (`884` crates, `42` assets, `0` errors) | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Performance pass

- **60 Hz / per-frame hot path:** `N/A` for runtime frame cost because `npc_llm.rs` is presentation/proposal-only and is never called from `Simulation::step`, `Atlas::step`, or per-frame Bevy systems yet. Future live wiring will run requests off the main/tick thread on a dedicated worker with hard timeouts (`50`–`10,000 ms`, default `1,500 ms`) and response byte caps (`256`–`65,536 B`, default `16 KiB`).
- **Replay parity:** `npc_llm::tests::llm_adapter_and_replay_never_change_simulation_digest` steps a 180-tick seed 42 `SessionJournal` across five modes (baseline, online mock server, offline, timeout, and offline `DecisionTape` replay) and verifies identical BLAKE3 simulation digests.
- **Cross-language hash parity:** Both `crates/elnath_client/src/npc_llm.rs` and `tools/npc_llm_replay.py` pin the identical canonical JSON SHA-256 `context_hash` vector (`787e4a8cd13fe20176ae832a1bba3df4f131be9aeffd5c7cb68c88a19f0177e0`).

## Good coding practices pass

- Zero new crates added (`Cargo.toml` and `Cargo.lock` unchanged). Pure Rust `std` TCP/HTTP + already-pinned `serde`, `serde_json`, `sha2`; pure Python standard library in `tools/npc_llm_replay.py` and `tools/test_npc_llm_replay.py`.
- Strict loopback-only URL guard (`127.0.0.1`, `localhost` bound directly to `127.0.0.1` without DNS lookup, or `[::1]` over plain `http://` only); rejects remote hosts, `https://`, userinfo (`@`), non-loopback IPv4/IPv6, port `0`, and control/header-injection characters.
- Named constants with units for all timeouts, HTTP header/body caps, UTF-8 char/byte limits (`180` chars / `512` bytes), tape size limits (`10,000` records / `8 KiB` per line), and SFW/control-char/BiDi sanitization.
- Single simulation authority preserved: zero edits to `elnath_sim`, `elnath_net`, `elnath_worldgen`, `elnath_core`, `locomotion.rs`, `expression.rs`, `hand_pose.rs`, `ajian_gestures.rs`, `practice.rs`, or `assets/avatars/yura.vrm`.
- Clean `cargo fmt --check`, `cargo clippy --locked -p elnath_client --all-targets -- -D warnings`, `generate_architecture_map.py --check`, `audit_provenance.py`, and `git diff --check`.

## Callers checked

None in the shipped runtime yet. `crates/elnath_client/src/main.rs` declares `mod npc_llm;`, and the module is listed as **Tests only** in `docs/FEATURE_CATALOG.md`. `tools/npc_llm_replay.py` is a developer CLI whose tests (`tools/test_npc_llm_replay.py`) run automatically in CI's `tools/test_*.py` loop.

## Limitations

- No live runtime caller wires `NpcLlmClient` into `dialogue.rs` or `expression.rs` yet; live dialogue still renders embedded Fluent lines.
- `--probe-loopback` was exercised only against local in-process mock HTTP servers in Rust and Python unit tests, not against a live `llama-server` binary or real GGUF weights.
- The other `elnath_client` unit tests (542 filtered out), the headless crates (unchanged), GPU Vulkan QA suites, and a human playtest were not run in this slice.
- Tested on Windows 11 only.
