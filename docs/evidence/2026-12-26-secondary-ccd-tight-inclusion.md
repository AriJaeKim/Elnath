# Secondary motion CCD verification

2026-12-26 JST · Code commit `46b91d139241854eb57480d5b8baab98baba63de` · Base `8a398853f44309799afb9c59da61819e1006fef1`

The client exposes vertex–face and edge–edge queries for linear motion. Both return a conservative time bound in the closed step or certify separation. Invalid input, exhaustion and finite precision can produce early stops. The tolerance applies to the relative-position enclosure in world units.

## Focused checks

| Check | Result |
| --- | --- |
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- secondary::ccd::` | 8 passed, 0 failed, 0 ignored, 887 filtered out |
| Seeded contact cases | 10,000 vertex–face and 10,000 edge–edge. 0 misses and 0 bounds after the known impact |
| Warm allocation counter | 10,000 queries of each kind, 20,000 total. 0 allocations or reallocations on the calling thread |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | Passed with 0 warnings and 0 errors |
| `cargo fmt --all -- --check` | 0 formatting differences |
| `python -I -B tools/audit_privacy.py` | 0 findings across 526 tracked files at the code commit |
| `git diff --check` and `git diff --cached --check` | 0 whitespace errors |

The seeded test uses 2,000 pairs per family. It covers oblique fast crossings, isolated coplanar grazes, boundary and parallel contacts, collapsed primitives, and nonzero layer gaps. Each pair has a witness at `k/257`. The test rejects bounds more than 0.02 of a step early. Separate cases check tighter timing, Euclidean tangency, clear misses, multiple impacts, invalid inputs and exhausted budgets.

The build used two jobs, zero debug info for test and dev profiles, and an empty compiler wrapper. Cargo reused a local third-party dependency cache for the same lockfile and compiled the workspace crates in isolation. Host load interrupted earlier attempts. The table records the completed checks.

## Rollup

`python -I -B tools/generate_architecture_map.py --check` exited 1. The map lacks the new module and has stale line references. The rollup will wire the queries into `cloth::separate` and refresh the architecture map, feature catalog, systems list and backlog. This branch has no gameplay caller. No full suite, GPU run or playtest was performed.
