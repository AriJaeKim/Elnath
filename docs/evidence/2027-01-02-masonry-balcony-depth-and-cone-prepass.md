# Balcony mirror hit distance and lamp cone depth prepass

- Code commit: `79bfeacb8b864c9ecbe403f5911f3c69513cdd82`
- Base: `8b9628d255c75c7cead02465d4c9333f21208108` (`origin/main`)
- Host: Windows 11, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Changes

- `house_look` in `masonry.wesl`, and its CPU mirror in `masonry.rs`, draw the balcony
  rail and deck only when the ray reaches them no later than the house part it hits.
- `cone::cones_enabled` requires glow and either occlusion or contact shadows, the
  condition under which `detail.rs` adds the depth prepass.

## Checks

| Command | Result |
| --- | --- |
| `cargo fmt --check` | pass |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass |
| `cargo test -p elnath_client --bin elnath_client -- masonry:: cone:: atmosphere:: --test-threads=2` | 116 passed, 0 failed, 0 ignored, 1581 filtered out |
| `python -I -B tools/audit_shaders.py --strict` | pass: 15 shaders, 0 errors, 0 warnings |
| `python -I -B tools/generate_architecture_map.py --check` | current |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `git diff --check 8b9628d2..79bfeacb` | pass |

With the Rust balcony gate and the `cones_enabled` condition temporarily reverted,
`a_hit_in_front_of_the_balcony_takes_no_rail_or_deck` and
`uniform_alignment_size_and_material_flags` both failed (0 passed, 2 failed).

## Limits

- No GPU compile or capture. The WESL gate is pinned by the source contract in
  `mirrored_house_shader_matches_rust`.
- The reproduced house-geometry case is the blurred deck edge on the front wall just
  below the deck. The rail case and the larger deck case use a constructed `HouseHit`.
- The deck gate is a hard step, so the blurred joint between deck and wall is sharper
  than before at higher roughness. This has not been looked at on screen.
- No current `Detail` level sets glow without occlusion or contact shadows. The cone
  change guards a partial `Effects` value.
- The full crate test suite was not run.
