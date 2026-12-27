# M2-3 buffered gossip neighbor lists

Verified code and tests at `403377b4f896ab00f77a74c06f08046128be4ce5`, based on
`c46de5cffef35de37b8e57c448a314f3f9593fca`.

## Behavior

The default 6 m hearing path uses an 8 m candidate list. Each resident can
move less than 1 m from the last build before the list needs refreshing.
At 1 m or more, or on a population change, the next default propagation
rebuilds the list. Each candidate still has to pass the exact 3D hearing
check. Custom radii retain exhaustive enumeration.

The differential tests compare delivered counts, rings, serialized bank
bytes, sealed Schema 1 snapshots and canonical digests against the exhaustive
listener range using the same transfer rules. Cases cover both radius
boundaries, opposing motion, cumulative and diagonal displacement, elevation,
extreme teleports, population changes, custom radii and a cold restore.

## Measurements

The sparse fixture puts 256 speakers in 128 pairs, 5 m apart within a pair
and 15 m from the next pair. The last resident moves vertically from 0 to
999 to 1,000 mm. The counter covers exact squared 3D distances, including
the rebuild sweep, displacement checks and final hearing checks.

| Tick | Rebuild | Displacement | Hearing | Buffered total | Exhaustive |
| --- | ---: | ---: | ---: | ---: | ---: |
| Initial build | 128 | 0 | 256 | 384 | 65,280 |
| Reuse | 0 | 256 | 256 | 512 | 65,280 |
| Forced rebuild | 128 | 256 | 256 | 640 | 65,280 |
| Total | 256 | 512 | 768 | 1,536 | 195,840 |

**99.22% fewer exact distance checks** against an 80% minimum. The count
excludes single-axis filters, sorting and bit operations. It measures work
on this sparse fixture only.

After growing preallocation from 64 to 65 residents, the dense fixture
delivered all 4,160 directed transfers on each tick with **0 heap requests**
on initial build, reuse and forced rebuild. The allocator counts reallocations.
Setup and memory seeding occur outside the measured calls.

## Checks

| Command | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_sim --lib` | 248 passed, 0 failed, 3 ignored |
| `cargo test --locked -j 2 -p elnath_sim --test npc_memory_and_markets --test deterministic_race_invariants` | Memory and markets 7 passed, 0 failed, 1 ignored. Race invariants 9 passed, 0 failed, 1 ignored. |
| `cargo test --locked -j 2 -p elnath_sim --lib npc_memory::tests -- --nocapture` | 6 passed, 0 failed, 0 ignored. Includes the distance counter. |
| `cargo clippy --locked -j 2 -p elnath_sim --all-targets -- -D warnings` | 0 warnings |
| `cargo fmt --all -- --check` | 0 differences |
| `git diff --check` | 0 whitespace errors |
| `python -I -B tools/audit_privacy.py` | 0 findings |
| `python -I -B tools/generate_architecture_map.py --check` | Exit 1. The generated map is stale. Index updates are deferred to rollup #149. |

The two full test commands cover 264 passes and 5 ignored tests. The focused
run overlaps the library suite. The ignored tests cover three large simulation
sweeps, a longer race exploration and an opt-in performance profile.
