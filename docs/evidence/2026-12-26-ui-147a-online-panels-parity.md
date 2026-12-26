# Online panel parity for focus, craft, combat, plots and civics

- Date: 2026-12-26 JST
- Tested commit: 16258e954e67c088fca2726c469b581de315306b
- Base: `origin/main` at `3fc4fe9caf860a3084e08d0863effd6324f9ab01`
- Host: Windows, Intel Core i7-11370H, CPU-only debug tests, two Cargo jobs, dev and test debug info disabled

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo test --locked -j 2 -p elnath_client --bin elnath_client -- live::panels::` | 38 | 0 | 0 ignored, 923 filtered out |
| `elnath_client-07debac2d11a20bb.exe live::input_owner:: live::tests::queued_intent_reaches_solo_and_online_once` (same test binary, run from the client crate) | 11 | 0 | 0 ignored, 950 filtered out |
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | none |
| `cargo clippy --locked -j 2 -p elnath_client --bins --tests -- -D warnings` | pass (exit 0) | 0 warnings, 0 errors | none |
| `python -I -B tools/audit_privacy.py` | pass (exit 0) | 0 findings | none |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 898 crates and 60 assets | 0 errors | none |
| `git diff --check` and `git diff --check HEAD^ HEAD` | pass (exit 0 each) | 0 | none |
| `python -I -B tools/generate_architecture_map.py --check` | 0 | stale map (exit 1) | refresh assigned to rollup |

## Callers checked

The five online regression tests run each panel's registered Bevy systems with a populated `Snapshot` and no `RegionJournal`. They replace owner or board state, verify rendered values and exercise exclusive input and single submission through `QueuedIntent`. The existing solo tests still exercise the journal path.

- Focus reads class, equipped slots and discipline XP. Slot cycling skips another slot's discipline. Permanent advancement requires two presses and loses its confirmation across an owner change, tick rewind or panel switch.
- Craft reads the session, temperature, progress, process window and previews. It submits the replicated recipe and catalyst. Start requires a nearby station in the matching living region. A repeated click, interrupted press or press spanning a tick rewind cannot submit.
- Combat reads HP, poise, cooldown and sanctuary status. Outside sanctuary, gameplay owns J/N/H for the light strike, heavy strike and guard intents. Solo practice keeps its existing input path.
- Plots uses slot IDs to join planted tea with owners, displays growth and cultivation metrics, and toggles the replicated shade state.
- Civics displays the latest issue, headlines, notices, phase, discovery count and resolution. Posting and resolving remain available through the existing queue.

The in-process Lightyear test holds competing keys for 60 frames with Focus open. The owner receives the selected discipline, one submission and its idle separator. The extra routing checks cover Studio, Photo, gameplay transitions and one-shot delivery in solo and online sessions.

## Performance and coding practices

Each populated panel warmed its refresh system twice, then advanced only the snapshot tick for 60 refreshes. The thread-local heap counter recorded zero additional allocations for each of the five systems (300 refreshes total). This measures steady refresh work, excluding first render and changes to displayed content. The online path borrows mastery and board data, and caches the civics view only on a render change. No new dependencies, simulation writes, save changes or protocol changes were introduced.

## Limitations

Protocol 12 omits plot sites, coordinates, flow and reach, training-spirit HP and phase, and clue IDs and prerequisites. Online plot rows use dashes for unavailable details, including unknown owners. Combat shows unavailable spirit HP and makes no claim about its phase. Civics suppresses the investigation shortcut and never infers a clue ID from the discovery mask. Solo retains the full local views.

Host CPU briefly exceeded the 90% target during concurrent builds. The build was throttled with processor affinity and lower priority. Sampled RAM stayed below 85%.

The rollup owns regeneration of the architecture map and updates to the feature catalog, systems list and backlog. Independent blind review remains a rollup prerequisite. No GPU run, human playtest, external server or WAN test was performed.
