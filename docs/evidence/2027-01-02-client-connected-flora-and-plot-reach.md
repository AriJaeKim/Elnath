# Flora forecast and plot reach in connected play

- Date: 2027-01-02 JST
- Tested commit: 357c7d96bb5f0c492134c7816a81215c2f1ee993
- Base: main at 7f5fb222ad07df0eff4a096a1ec06eef312e00e5
- Host: Windows 11 Pro, debug build, no GPU run

## Commands

Cargo ran with `CARGO_BUILD_JOBS=2` and `CARGO_PROFILE_DEV_DEBUG=0`.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass, exit 0 | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass, exit 0 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client panels:: -- --test-threads=2` | 86 | 0 | 0 ignored, 1592 filtered out by name |
| `cargo test -p elnath_client --bin elnath_client online:: -- --test-threads=2` | 7 | 0 | 0 ignored, 1671 filtered out by name |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass, exit 0 | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | 0 | 0 |
| `git diff --check 7f5fb222ad07df0eff4a096a1ec06eef312e00e5..HEAD` | pass, exit 0 | 0 | 0 |

Before the commit, one panels run had 85 passed and 1 failed. The new forecast test built its zero-pressure world by editing a save, and the save was rejected. The test now builds that world directly. The client code did not change for it.

## Callers checked

- `panels/wilds.rs::refresh`: solo through `RegionJournal`, connected through `online::Snapshot`, and with no session. One test runs the connected panel against an in-process server.
- `panels/plots.rs` slot rows: solo, and connected with no sites, a site in reach, a site out of reach and a region crossing. Both use `SlotDisplay::place`.
- Parity: the connected forecast matches solo with no, moderate and heavy pressure, and matches the simulation in every biome. A connected refresh allocates nothing after warm-up.

`elnath_sim`, `elnath_net`, the journal, saves and replay are unchanged.

## Limitations

- No GPU run, hidden or visible, and no person played it.
- The full workspace tests were not run locally.
- The server does not send the animal total. Connected play shows `--` for it.
- Flinching and dodging are not sent, so the server can refuse a gather that the panel shows as ready.
- The client keeps its own copy of the 250 bp gather cost because the simulation constant is private. The biome parity test fails if the two differ.
- Connected play still draws no animals and has no controls for the combat actions.
