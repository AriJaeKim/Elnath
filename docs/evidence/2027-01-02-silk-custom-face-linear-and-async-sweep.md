# Linear face maps and late map loads on custom avatars

- Date: 2027-01-02 JST
- Tested commit: 6798dde4d122eea1a12a361f47d87f5ca756d883
- Base: `main` at d59febba5583381872e12775abaeb34ecd352ba5
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

The Rust tests and clippy ran on the working tree just before it was committed. No file changed between those runs and the commit.

## Change

- Face shift maps on external avatars are copied from `Rgba8UnormSrgb` to `Rgba8Unorm` with the same bytes. The source image is not modified.
- A part dressed before its face or iris map has decoded gets a `PendingLinearSweep`. `resolve_pending_sweeps` sets the map once it loads, or stops waiting if the load fails.
- `LinearMaps` keeps one linear copy per source image across avatars and frames. `forget_linear_maps` drops it when the source unloads.

## Shipped rigs are excluded

The audit blueprint excluded only Yura's built-in maps. Traveler also has a face shift map, and `tools/generate_textures.py` encodes it as sRGB. `tools/generate_yura_face_maps.py` does the same for Yura. Reading those bytes as linear would move the shadow split, so faces on any rig with a `ShippedId` keep the sRGB image.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- silk:: --test-threads=2` | 106 | 0 | 0 |
| Same test binary, `fitting:: secondary:: avatar:: --test-threads=2` | 290 | 0 | 5 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/test_architecture_map.py` | 18 | 0 | 0 |
| `python -I -B tools/test_generate_yura_face_maps.py` | 9 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (15 shaders, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |

## Limitations

- No GPU run, capture or human playtest. The change in the face shadow on an external avatar has not been seen.
- An external rig whose face map was encoded as sRGB, including an edited copy of Yura or Traveler, now needs that map re-encoded as linear. Bevy does not expose which encoding the author used.
- If a source image is replaced in place, its existing linear copy is not refreshed.
- `tools/test_textures.py` did not run because Pillow is not installed on this host. The full client test suite was not run.
