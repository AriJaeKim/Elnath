# HUD guidance and forge kickplate | 2027-01-01 JST

Implementation `cc05b65491904a121c1a37e894588097628b9f02` on `b2980d19f5f0cbc1f997d7f88d73173a924c9003`.

`live` runs `hud::guidance` after photo positioning. `GuidanceVisibility` groups input ownership, studio, optional camera and help-card state. The prompt cache, language change check and label writes are unchanged. The HUD suite exercised steady and walking zero-allocation checks. Help tests exercised onboarding, photo mode and dismissal.

## Geometry

`scenery` calls `facade::blocks`. The forge branch of `door` seats a bolted 880 by 100 mm strip below the panels. Two bright tapered scuffs sit on the knob side beside a contrasting splice with two rivets. Replacement is a visual cue only. The geometry test checks bounds, attachment, localized contrast and cottage exclusion across profiles.

`kickplate_reuses_batches_and_preserves_far_bytes` removes only the new parts from each assembled house for the baseline. It compares ordered near finishes and far finishes, indices and packed vertex bytes for all 453 houses in 64 regions. These are sums of house mesh batches before block merging. Non-indexed triangles use three vertices each.

| Set | Triangles before | After | Vertices before | After | Batches before | After |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Near | 4,380,660 | 4,387,860 | 13,141,980 | 13,163,580 | 2,868 | 2,868 |
| Far | 1,318,304 | 1,318,304 | 3,954,912 | 3,954,912 | 2,415 | 2,415 |
| Largest near forge | 11,952 | 12,000 | 35,856 | 36,000 | 7 | 7 |

The initial eight-box version failed two budget tests at 12,048 triangles. Two boxes and six closed wedges now add 48 triangles and 144 vertices per forge in the existing iron batch. The largest forge has no triangle headroom. No GPU draw capture or human playtest was performed.

## Verification

`CARGO_BUILD_JOBS=4` throughout. Clippy used `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_INCREMENTAL=0`. Tests used an isolated target directory and `RUST_TEST_NOCAPTURE=1`. All commands exited 0. Selected output follows with the checkout path omitted.

```text
cargo fmt --all -- --check
(no output)

cargo clippy -p elnath_client --all-targets -- -D warnings
    Finished `dev` profile [unoptimized] target(s) in 35.11s

cargo test -p elnath_client --bin elnath_client hud -- --test-threads=2
test hud::tests::walking_rewrites_rows_only_on_shown_changes_without_allocating ... ok
test result: ok. 37 passed; 0 failed; 0 ignored; 0 measured; 1564 filtered out; finished in 73.48s

cargo test -p elnath_client --bin elnath_client facade -- --test-threads=2
Forge: near 7 entities 11752..=12000 tris, far 6 entities 3188..=3632 tris
150 forges, [vertices, batches] near before, near after, far: [[13141980, 2868], [13163580, 2868], [3954912, 2415]]
test result: ok. 45 passed; 0 failed; 0 ignored; 0 measured; 1556 filtered out; finished in 334.36s

cargo test -p elnath_client --bin elnath_client help:: -- --test-threads=2
test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 1590 filtered out; finished in 20.15s

python -I -B tools/generate_architecture_map.py --check
docs/ARCHITECTURE_MAP.md is current

python -I -B tools/audit_privacy.py
privacy audit OK: 0 findings across tracked files.

git diff --check origin/main..HEAD
(no output)
```
