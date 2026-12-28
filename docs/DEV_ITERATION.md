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

## Shaders

**Shader edits are not hot-reloaded.** The client compiles its `.wgsl` and `.wesl` sources into the binary with `include_str!`, so Bevy's `file_watcher` never sees them. Rebuild and restart to see a shader change. The `shader-watch` feature only reloads assets that Bevy loads from disk. Live shader reload needs a change to how the client loads shaders.

What you can do without a build is check shaders as you save:

```sh
python -I -B tools/dev_fast.py watch-shaders
python -I -B tools/dev_fast.py watch-shaders --once
```

This polls `crates/elnath_client/src` and runs `tools/audit_shaders.py --strict` after each change. `--once` audits once and returns the audit's exit code. The audit is static and does not compile the shaders.
