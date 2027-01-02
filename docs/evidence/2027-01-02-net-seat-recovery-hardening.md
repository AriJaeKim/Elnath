# Named seats across a saved restart, and dodge handoffs

- Date: 2027-01-02 JST
- Tested commit: f01bd56e7113ec374528f96069d995f8588e3277
- Base: `main` at 43d74cb8f69c2a97ca1121327b23b94ceb37e85f
- Host: Windows 11, CPU only, debug build, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`

## Change

- `<save>.seats` records `named_owner`, the Netcode client ID of each seat claimed by name. `ZoneServer::restore_seat_numbers` restores it before any link is seated, so an open token skips the seat.
- The seat file schema stays 2. The field is left out when empty, because the loader compares the encoding byte for byte. Files from before it load unchanged.
- The seat file size limit goes from 8 MiB to 12 MiB, so two checkpoints of 65,536 named seats fit.
- A dodge is handed from solo to server and back after 1, 4, 15, 20 and 43 ticks. This is test coverage only.

## Commands

All ran on the tested commit.

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_core -p elnath_sim -p elnath_net --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test --locked -p elnath_net --test seat_recovery --test seat_tokens --test persistence -- --test-threads=2` | 5 (1, 1 and 3) | 0 | 0 |
| `cargo test --locked -p elnath_net --lib -- seat --test-threads=2` | 26 | 0 | 1 ignored, opt-in; 164 filtered out |
| `cargo test --locked -p elnath_net --no-fail-fast -- --test-threads=2` | 304 (33 targets) | 0 | 13 ignored, opt-in |
| `python -I -B tools/audit_save_compat.py` | pass (exit 0), `seat_schema` 2 | 0 | 0 |
| `python -I -B tools/test_audit_save_compat.py` | 18 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0), 0 findings | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0) | 0 | 0 |
| `git diff --check 43d74cb8f69c2a97ca1121327b23b94ceb37e85f..HEAD` | pass (exit 0) | 0 | 0 |

Failures before the tested commit, both fixed in it:

- The full `elnath_net` run failed `replicated_state_and_saved_files_are_pinned`. The seat file pin grew from 540 B to 604 B, 16 B for each of four named seats. The pin was updated. The atlas and both replicated state pins did not move.
- Clippy rejected a needless `clone` in `seat_recovery.rs`.

## What the new tests show

- `seats_are_recovered_after_a_saved_restart_over_udp` runs over loopback UDP:
  - A newcomer with an open token joins first after the restart and gets seat 1. The owner of seat 0 then returns to the same position, pack and skills.
  - With both seats named and nobody online, the newcomer is refused with `Refusal::ZoneFull`. The owner of seat 0 still gets it back, here with an open token.
  - A seat file with the owner removed and sealed again loads. The owner recovers the seat, and the next checkpoint saves the owner.
- The same test failed with the owner restore line disabled: the newcomer got seat 0 instead of seat 1.
- `a_schema_2_file_without_owners_is_read_and_gains_them_on_the_next_commit` loads a hand-sealed older file and checks that the digest covers the owner.
- `a_dodge_survives_solo_server_solo_at_every_phase` compares atlas digest, serialized bytes, stamina, position and remaining dodge with uninterrupted play on every tick until the dodge has ended.

## Callers checked

- `ZoneServer::restore_seat_numbers`: called by `enable_zone_saves`. Exercised by the restart test.
- `Seat::numbers`: called by `ZoneServer::seat_numbers` for each checkpoint. Exercised by the restart test and the `net_perf` pin.
- `ZoneServer::admit` and `slot`: unchanged. They read the restored owner. Exercised with named and open tokens.
- `ZoneSave::import_solo` and `--restore-backup` carry the whole seat list. The import unit test carries an owner. No test checks an owner through `--restore-backup`.

## Performance pass

- A named seat adds 16 to 35 B to the seat file. A claim by name now changes the file, so the next checkpoint writes it.
- No change to the tick, the protocol or replication. No timing was measured.

## Good coding practices pass

- No new dependency, `unsafe`, schema constant or second store.
- Independent blind review: not done yet.

## Limitations

- A server build from before this change refuses a seat file with an owner as damaged. This follows from its byte comparison and was not run against an older binary. Going back needs a backup of the save and seat file from before the upgrade.
- A seat held only by an open token is not saved. After a restart the next open token can take it with its actor.
- After an upgrade, an old file has no owners. Each seat is open to anyone until its owner rejoins by name and a checkpoint is saved.
- A named seat stays reserved until the operator issues a token naming it to someone else.
- After a restart, a player who owned several named seats gets the last of them with an open token.
- `audit_save_compat.py --save-json` still expects the schema 1 keys in a seat file, from reading its code. It was not run on a seat file and was not changed.
- `main` moved to e563affe92799e1694502ce0ef8373a2648bf9e6 during the work. The combination was not tested.
- Client tests were not run. There was no GPU run or human playtest.
