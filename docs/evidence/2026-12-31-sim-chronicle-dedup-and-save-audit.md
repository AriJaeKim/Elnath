# Civic story retention and living-world journal validation

- Date: 2026-12-31 JST
- Tested commit: 837363761dc24efa6933a4a50455f904e0bff5ed
- Base: origin/main at 7dce1d1df9122b2b1ada9aee45c5175f83901a87
- Host: Windows x86_64 build host, Windows, Intel Core i7-11370H, unoptimized test profile, Python 3.14.5

All Cargo commands used `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=2` and `CARGO_INCREMENTAL=0`. Generated the map with `python -I -B tools/generate_architecture_map.py` before committing.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_sim --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_sim` | 617 | 0 | 21 opt-in profiles, long sweeps and recording-limit tests |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 519 | 1 loader error (Pillow missing, exit 1) | 0 |
| `target\texture-check\Scripts\python.exe -I -B -m unittest discover -s tools -p "test_textures.py"` | 4 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check 7dce1d1df9122b2b1ada9aee45c5175f83901a87..HEAD` | pass (exit 0) | 0 | 0 |

Python total across both runs was 523 tests passed. CI excludes the texture module. To resolve the import error I ran `python -I -B -m venv target\texture-check` and `target\texture-check\Scripts\python.exe -I -B -m pip install --only-binary=:all: --disable-pip-version-check Pillow==12.1.1` (both exit 0), then ran only that module. No repository dependency changed.

## Callers checked

- `simulation::civics::record_event` writes `Civics.events_today` through `EditorialDesk::record_bounded`. Midnight drains that vector into `EditorialDesk::for_archive` via `record_event`. The burst test round-trips civic JSON halfway through, resumes recording and compares the issue against uninterrupted ingestion. Other cases exercise permuted score, tick and ID ties and a full legacy buffer. The civics integration tests cover active and dormant publication.
- Compared `SessionJournal::enable_living` and recording validation in `session.rs` with `_validate_session_journal`. The Python tests submit synthetic documents through the file auditor for omitted, zero, late and final-tick activation, unsupported revisions, out-of-range ticks, wrong types and unknown fields.

## Performance and coding practices

A temporary test timed 10,000 batches of 34 calls to `record_bounded` in a reused 32-slot vector. Two storm stories preceded 32 masterworks for one subject. Before the change, `cargo test -p elnath_sim --lib burst_probe -- --nocapture` measured 47.846 ms, 32 occupied slots and one headline. With the change, `cargo test -p elnath_sim --lib chronicle::tests -- --nocapture` measured 43.0866 ms, three slots and three headlines. These single debug samples describe this workload only. The temporary probe was removed before commit. The committed permutation test checks zero allocations with reserved storage. Full saved buffers may scan up to 496 pairs for legacy duplicates.

Both paths use the existing uncapped retention order. Publication still applies the daily salience cap. The audit reuses strict integer checks. No schema, dependency, simulation ownership or presentation changes.

## Limitations

The auditor checks structure only. It does not verify digests or replay recordings. Existing saves can contain duplicate candidates. Stories already evicted before saving cannot be recovered. Replaying an older recording that depended on repeated candidates may produce a different digest. No desktop or terminal cross-load, GPU run, human playtest, remote CI or independent review was performed here.

## Rebase Provenance (2026-12-31 JST)

- Rebased cleanly onto `origin/main` `fb5d79a1a05b185cb737a0cf6d57431eacc25db9` (after PR #240 `fb5d79a1`).
- Conflict resolution touched `docs/ARCHITECTURE_MAP.md` (regenerated via `python -I -B tools/generate_architecture_map.py`) only.
- Rebased Commit 1: `4c3b595decd1cbb378572fc0d82d0971baf494aa`.
- All three PR-owned code/test files (`crates/elnath_sim/src/chronicle.rs`, `tools/audit_save_compat.py`, `tools/test_audit_save_compat.py`) are bit-identical to tested pre-rebase Commit 1 `83736376`; combined headless Rust + Python tests against `fb5d79a1a05b185cb737a0cf6d57431eacc25db9` are pending GitHub Actions CI on this rebased HEAD.
- Re-verified `cargo fmt --all -- --check`, `generate_architecture_map.py --check`, `audit_privacy.py` (0 findings), `git diff --check`, and UTF-8 BOM-free encoding.
