# Elnath

Elnath is an open-source anime MMO in early development. Players rebuild settlements together. The world keeps a record of who helped and what changed.

## The flooded road

A flood has cut off the far bank. Take the long ridge trail or craft a seal and time a crossing at the ford. Bring the crate back to the potter. The bridge opens, the potter remembers the crew, and a new commission appears across the river.

## Play in a terminal

Use Rust 1.95 or newer with Cargo. From the repository root, run

```sh
cargo run --locked
```

This is an offline prototype. Travel runs at 30 simulated ticks per second and skips ahead between decisions. Type one command per line. The board suggests the next move. Use `help` to see all commands, `potter` or `apprentice` to talk in town, and `quit` to leave.

**Solo ridge route**

```text
join
ridge
pickup
home
deliver
cross
inspect
check
cross
file
```

**Ford route with two players at one keyboard**

Start a separate valley with `cargo run --locked -- ford.save`. Have A type `join`, `cache`, `craft`, then `switch`. B types `join` and switches back. A types `offer` then `switch`. B can now `take` the seal, approach the `ford`, wait for `ebb` and `wade`. Continue from `pickup` above. Switch back to A and ask the potter who made the seal.

Try `wait 181` between `ebb` and `wade`. The surge catches you one step short. Keep the seal and retry, or go `home` and take the ridge.

**Let another player finish**

Only the carrier can give up the crate. Type `release` to preview the change, then enter the numbered command shown on the board (for example, `release 1`). The crate returns to the depot. A partner waiting there can pick it up immediately. If you give it up at the depot, go home before making a new trip.

Quitting keeps the crate with its carrier. Releasing it ends that trip and keeps any used seal spent. The potter credits only the final delivery and the maker of a seal used on that trip.

## Saves and checks

Every turn appends to `valley.save` by default. Run the same command again to resume as A. Type `switch` for B. Each file holds one expedition and up to 2,048 commands. Use a new filename for a fresh world.

The local journal replays the ordered commands and checks a BLAKE3 digest of each command, result and valley state. It rejects incomplete records and incompatible content. Keep a backup of saves you care about. It cannot detect removal of a complete suffix or protect against deliberate editing.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
```

The simulation uses CPU-only Bevy ECS and one fixed valley. Dialogue is authored. A graphical client, online multiplayer, model-driven conversations and database recovery remain future work.

## Design

- [Play through the expedition on paper](CORE_LOOP.md)
- [Review the proposed rules and failure cases](MECHANICS_LOCK.md)
- [Read the architecture and milestones](SPEC.md)
- [Browse the open-source research](OSS_LANDSCAPE.md)

[MIT license](LICENSE)
