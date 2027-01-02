# Late first-person head halves and the bundled avatar license check

- Date: 2027-01-01 JST
- Tested commit: 2361f3066fa02f515055f4856f171f8550b964e1
- Base: `main` at 29ef2c9514872650f86768d8272de93e95204334
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Change

- `silk::dress` finds the body half of a `VrmHeadOnly` part among the children of the same parent. It matches the shared MToon source through `MeshMaterial3d<MToonMaterial>` or, once the body half is dressed, `fitting::OriginalPaint`. Before, it only saw parts added in the same frame.
- The head half takes the body half's material and mesh names. If the body half is already dressed, its `SkinShade`, colors and skin tint carry over, because `fit` may not run again for the avatar.
- Eye sides also use the inherited names, so a split iris blinks with its own eye.
- The link is a component on the body entity. Nothing is cached, so nothing needs clearing on despawn.
- `fast-checks` runs `patch_vrm_metadata.py --check <vrm> --require-mit` on every `assets/avatars/*.vrm` and fails if there are none.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -p elnath_client silk -- --test-threads=2` | 113 | 0 | 0 |
| The same test binary with `fitting:: avatar:: mesh_lod:: --test-threads=2` | 45 | 0 | 2 ignored |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| The new CI step's script, extracted from `ci.yml`, with `python` in place of `python3` | 3 avatars (`traveler-layered.vrm`, `traveler.vrm`, `yura.vrm`) | 0 | 0 |
| The same script in a folder without avatars | fails as intended (exit 1) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/test_architecture_map.py` | 18 | 0 | 0 |
| `python -I -B tools/test_patch_vrm_metadata.py` | 14 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (15 shaders, 0 warnings) | 0 | 0 |

## Callers checked

- `silk::register` runs `dress` in `PostUpdate`. `head_copies_match_their_body_half_in_the_same_or_a_later_frame` compares the whole `Silk` material of five head and body pairs in both orders. `late_head_copies_ignore_other_parents_and_despawned_avatars` covers one source shared by three avatars, a neighbor with another source, and the source's handle count after despawn.
- `fitting::fit` reads the same `OriginalPaint` and `SkinShade`. `custom_silk_keeps_authored_paint_and_morphs_on_reset` dresses a split face with it.

## Limitations

- No GPU run, capture or human playtest. The full client test suite was not run, and CI does not compile the client.
- `bevy_vrm1` 0.11.1 normally spawns both halves together. The later-frame tests spawn the parts by hand, without loading a VRM.
- The new tests were not run against the old lookup.
