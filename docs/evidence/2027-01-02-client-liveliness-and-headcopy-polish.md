# Breathing by rotation, expression allocations and head-copy polish

- Date: 2027-01-02 JST
- Tested commit: 4d4aa0cd20b2c770f70019213533a656c2038101
- Base: `main` at a38ff485e8c0b236137baa38d4daf4312cddf107
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Change

- **Breathing:** `secondary::breath::breathe` turns the chest, neck, shoulders and upper arms of Yura and Aster after `locomotion::Posed`. It writes no scale or translation. `Gait::effort` moves the rate from 14.5 to 30 breaths a minute and the depth up to 2.1 times. `ClipPose` takes the turns back before the next clip sample. The opt-in XPBD cages read the same phase. Yura did not breathe before, apart from her idle clip.
- **Landing:** the chest pitches forward by at most 0.03 rad. This replaces the old chest squash on Aster.
- **Expressions:** `override_slots` and `seeded` reserve every name at spawn. On `main` the steady state was already free of allocations after a warm-up; the first use of each blink, vowel and mood was not.
- **Head copies:** `silk::dress` drops the importer's `/VrmHeadOnly` suffix before reading eye labels. `Sibling` reads edited colors through `render::Source` when regional soft tissue has taken the body half's `Silk` component.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client expression -- --test-threads=2` | 34 | 0 | 0 |
| `cargo test --locked -p elnath_client silk -- --test-threads=2` | 115 | 0 | 0 |
| `cargo test --locked -p elnath_client secondary -- --test-threads=2` | 279 | 0 | 5 ignored |
| `cargo test --locked --no-fail-fast -p elnath_client -- --skip secondary --test-threads=2` | 1442 | 0 | 22 ignored |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/test_architecture_map.py` | 18 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (15 shaders, 0 warnings) | 0 | 0 |

The last two test rows cover the whole client: 1,721 passed, 0 failed, 27 ignored. The ignored tests are marked `#[ignore]` in the source and were not run.

## Gates

- **Performance:** no heap allocation in 1,200 warm breathing frames per rig, or in 3,600 expression frames from the first one. Breathing touches at most six bones per rig. Frame time was not measured.
- **Good coding practices:** breathing reuses the `ClipPose` restore path, one `Breath` replaces two phases, and constants carry units. No dependency was added.

## Callers checked

- `secondary::register` runs `breathe` in `PostUpdate`. Both shipped files' skeletons are driven at rest and at 4.5 m/s, through resets, non-finite input and 30 to 144 Hz.
- `secondary::solo` and `replicated` reset `Response` and keep its `Breath`. `render::Skin::update` reads it for the cages.
- `avatar::DressingRoom::dress` inserts `override_slots`. `expression::animate` writes to it.
- `silk::register` runs `dress`. Head copies are tested with plain, unlabelled, eye and head names, together and late.
- `dressed_aster_keeps_the_same_journal_across_presentation_clocks` compares the journal while Aster breathes.

## Limitations

- No GPU run, hidden capture or human playtest. The look of the breathing has not been reviewed.
- The `smoke.rs` capture check now looks for breathing without scale on both rigs. It compiles but was not run.
- Aster has no shoulder bones, so only its chest and neck move. Other local avatars keep their authored chest.
- The late regional head copy is a synthetic ECS test. The new tests were not run against the old code.
