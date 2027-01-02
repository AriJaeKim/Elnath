# Linear face maps and late map loads on custom avatars

- Date: 2027-01-02 JST
- Tested commit: c197e895d9c00cd769b5710e1e9f5c3435a328cd
- Base: `main` at 8b9628d255c75c7cead02465d4c9333f21208108 (merged into the branch)
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

The Rust tests, clippy and Python checks ran on the working tree just before it was committed. No file changed between those runs and the commit.

## Change

- Face shift maps on external avatars are copied from `Rgba8UnormSrgb` to `Rgba8Unorm` with the same bytes. The source image is not modified.
- A part dressed before its face or iris map has decoded gets a `PendingLinearSweep`. `resolve_pending_sweeps` sets the map once it loads, or stops waiting if the load fails.
- `LinearMaps` keeps one linear copy per source image across avatars and frames. `forget_linear_maps` drops it when the source unloads.

## Rigs in `assets/avatars` are excluded

The audit blueprint excluded only Yura's built-in maps. Traveler also has a face shift map, and `tools/generate_textures.py` encodes it as sRGB. `tools/generate_yura_face_maps.py` does the same for Yura. Reading those bytes as linear would move the shadow split.

The first version exempted rigs with a `ShippedId`. Review found that plain `assets/avatars/traveler.vrm` has the same sRGB map but no `ShippedId`, so its map was converted. The exemption now follows a separate `SrgbFaceShift` marker:

- `ShippedId` requires the marker, so `yura.vrm` and `traveler-layered.vrm` carry it.
- `avatar::register_from` compares canonical paths to recognize `traveler.vrm` in the public folder, and `dress` adds the marker alone. The rig still has no `ShippedId` or `Shipped`, so reports treat it as local.
- A copy of `traveler.vrm` at another path has no marker and is converted.

`the_bare_traveler_file_keeps_its_srgb_face_map_and_a_copy_does_not` selects both files through `register_from` and `DressingRoom::dress`, then dresses a synthetic sRGB map under each rig. It does not decode the map embedded in the VRM. `only_the_public_bare_traveler_is_marked_outside_the_registry` checks the path match, including another spelling of the same path.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy --locked -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_client --bin elnath_client -- silk:: avatar:: --test-threads=2` | 121 | 0 | 0 |
| Same command with `fitting:: secondary::` | 277 | 0 | 5 ignored |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/test_architecture_map.py` | 18 | 0 | 0 |
| `python -I -B tools/test_generate_yura_face_maps.py` | 9 | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (0 findings) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (15 shaders, 0 warnings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass (exit 0) | 0 | 0 |

## Limitations

- No GPU run, capture or human playtest. The change in the face shadow on an external avatar has not been seen.
- An external rig whose face map was encoded as sRGB, including a copy of a Traveler file at another path, now needs that map re-encoded as linear. Bevy does not expose which encoding the author used.
- If a source image is replaced in place, its existing linear copy is not refreshed.
- `tools/test_textures.py` did not run because Pillow is not installed on this host. The full client test suite was not run.
