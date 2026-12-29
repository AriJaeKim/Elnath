# Fast development iteration

Opt-in shortcuts for the edit, build and check loop. Default `dev`, `test` and `release` builds and CI do not use them.

All commands run from the repository root with Python 3 and no third-party packages.

## Focused tests

```sh
python -I -B tools/dev_fast.py test --filter silk
python -I -B tools/dev_fast.py test --crate elnath_sim --filter journal
python -I -B tools/dev_fast.py test --filter silk --disposable --dry-run
python -I -B tools/dev_fast.py test --filter silk -- --nocapture
```

- The client default is `cargo test --locked -p elnath_client --bin elnath_client`, which skips the integration test executables. Other crates use `--lib`.
- `--all-targets` builds everything in the chosen crate, including integration tests.
- `--disposable` sets `CARGO_INCREMENTAL=0`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`, `CARGO_BUILD_JOBS=1` and `RUST_TEST_THREADS=1`. Use it on a low-disk or busy machine. It is slower.
- `--dry-run` prints the command and environment without starting Cargo.

A focused run does not replace the [checks](../README.md#saves-and-checks) before handoff.

## Running the client

```sh
python -I -B tools/dev_fast.py run
python -I -B tools/dev_fast.py run --dynamic
python -I -B tools/dev_fast.py run -- --render-style zzz
```

`run` uses the `dev-fast` profile unless `--profile` names another. Arguments after `--` go to the client.

### The `dev-fast` profile

It inherits `dev`, drops debug info, turns incremental compilation off and builds non-workspace dependencies at `opt-level = 2`. Elnath's own crates stay unoptimized.

- The first build is much slower than `dev` and uses its own `target/dev-fast` directory.
- With incremental compilation off, each edit rebuilds the whole edited crate. Set `CARGO_INCREMENTAL=1` if that rebuild matters more than disk space.
- For a debugger, use `--profile dev`.

### Cargo features

| Feature | Enables | Flag |
|---|---|---|
| `dev-fast` | `bevy/dynamic_linking`, `bevy/file_watcher` | `run --dynamic` |
| `shader-watch` | `bevy/file_watcher` | `run --shader-watch` |

The `dev-fast` feature and the `dev-fast` profile are separate: the profile is the default for `run`, the feature needs `--dynamic`. Never ship a build with dynamic linking, because the executable then needs the Bevy and Rust libraries from `target/`.

### Fast linker

`run` adds a linker to `RUSTFLAGS` only when it is on `PATH`: `lld-link` or `rust-lld` on Windows, `mold` on Linux. It keeps flags you already set, and changes nothing when `RUSTFLAGS` already picks a linker or `CARGO_ENCODED_RUSTFLAGS` is set. See what it would use:

```sh
python -I -B tools/dev_fast.py env
```

Changing `RUSTFLAGS` rebuilds dependencies, and the variable replaces any `rustflags` in your Cargo config files.

## Self-healing build hygiene

After Cargo exits, `dev_fast.py test` and `run` schedule a low-priority cleanup, even on a failed build. Cargo's exit code is preserved. Pass `--no-hygiene` for one command or set `ELNATH_NO_BUILD_HYGIENE=1` to disable automatic triggers. A dry run starts neither Cargo nor cleanup. Direct Cargo commands have no hook.

Preview the proposed removals first. The last command below applies both sweeps.

```sh
python -I -B tools/build_hygiene.py clean-worktrees --extra-roots ~/neon-wt --dry-run --json
python -I -B tools/build_hygiene.py clean-rust-cache --all-worktrees --dry-run --json
python -I -B tools/build_hygiene.py self-heal --dry-run --json
python -I -B tools/build_hygiene.py self-heal --json
```

### Worktree removal

Only registered agent checkouts qualify. The path must have an `agent-`, `t3-` or `neon-` basename, contain `neon-wt` or consecutive `.t3/worktrees` components, or sit below a normalized `--extra-roots` path. No registration pruning runs. The main and invoking checkouts, caller directory (including its resolved path), nested checkouts, Git locks, paused operations, visible process references, links and reparse points prevent removal. The protected names include `elnath-gpu-qa`, `yura-medium-firm`, the four private Documents trees and any `--protect NAME`. Use `git worktree lock` for ongoing work. A process without a visible checkout path can escape detection.

- Committed HEADs must be reachable from local `origin/main`. The tool never fetches. Checkout and Git metadata must be idle for 15 minutes (`--min-age-minutes`). Detached checkouts also need 24 hours (`--orphan-age-hours`).
- The default keeps branches at the main tip or without commit or merge evidence in their local reflog. `--include-empty-branches` relaxes that check and admits unborn branches after the orphan grace period.
- Dirty files, ignored files outside `target/` and captures in `target/{qa,holdout,motion_qa,render_qa}` block removal. **`--force-dirty` can discard those files and captures.** It leaves ancestry, age and lock checks in place.
- `--prune-merged-branches` restricts deletion to unchecked-out merged branches under `w<number>/`, `rollup/` or `t3/`. Repeat `--branch-prefix team/` to replace those defaults with explicit namespaces. The tool rechecks the expected commit before `git branch -d`. Git can still refuse deletion.

### Cargo cache

Eviction is limited to this checkout's `target/`. `--all-worktrees` adds unlocked linked checkouts. The cleaner recursively checks `.cargo-lock`, `.cargo-build-lock` and `.cargo-artifact-lock` in every profile and target triple, including a configured `CARGO_TARGET_DIR`. External targets are checked for locks only. Locks modified within 60 seconds or held elsewhere block cleanup. The worker holds exclusive locks during removal and rechecks lock paths, artifact identity and modification times. A changed entry or a link stops cleanup. These checks cannot make filesystem changes by other programs atomic with deletion.

At or below 12 GiB (`--cache-max-gb`), age alone removes nothing unless you pass `--force-age-evict`. Above the cap the cleaner visits oldest entries first until it reaches 75% of the cap or runs out of eligible entries. It considers `incremental`, `deps`, `build` and `.fingerprint` under debug, release and dev-fast. Classic build directories and individual hex hash directories inside package directories are separate eviction units. Split-layout package containers stay in place.

The default protects the last ten minutes of activity. Within the 48-hour age limit (`--cache-max-age-hours`) it also keeps fingerprints and the newest ten-minute window per profile. Forced age eviction removes eligible entries past that limit even below budget. Manifests, locks and out-of-scope files can leave a cache above budget. Reported bytes use file lengths, so hard links and sparse files can change actual savings.

### Scheduling

`post-build` reserves a start in `target/.build_hygiene_state.json` under the nonblocking `target/.build_hygiene.lock`. The detached worker reacquires that lock and verifies its reservation before sweeping. A busy worker skips overlapping runs in the same checkout. The default cooldown is ten minutes, or 120 seconds below 40 GiB of free space. Use `--cooldown-minutes`, `--low-disk-gb` or `--sync` to adjust the normal delay, disk threshold or execution mode. Live sweeps log JSON to `target/.build_hygiene.log` with one backup at 1 MiB.

`install-hooks` updates only the repository's own `post-merge` shell hook. It refuses external hook directories and disabled or unsupported scripts. It looks for `python3`, then `python`. Use it only with trusted merges, since the script runs from the merged checkout. Existing `post-checkout` files stay untouched. Periodic mode runs immediately and sleeps between sweeps until Ctrl+C.

```sh
python -I -B tools/build_hygiene.py install-hooks
python -I -B tools/build_hygiene.py watch --interval-minutes 10
```

## Shaders

**Shader edits are not hot-reloaded.** The client compiles its `.wgsl` and `.wesl` sources into the binary with `include_str!`, so Bevy's `file_watcher` never sees them. Rebuild and restart to see a shader change. The `shader-watch` feature only reloads assets that Bevy loads from disk. Live shader reload needs a change to how the client loads shaders.

What you can do without a build is check shaders as you save:

```sh
python -I -B tools/dev_fast.py watch-shaders
python -I -B tools/dev_fast.py watch-shaders --once
```

This polls `crates/elnath_client/src` and runs `tools/audit_shaders.py --strict` after each change. `--once` audits once and returns the audit's exit code. The audit is static and does not compile the shaders.
