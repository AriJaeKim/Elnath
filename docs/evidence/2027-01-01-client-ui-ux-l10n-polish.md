# Desktop controls and Japanese forge comparison

- Date: 2027-01-01 JST
- Tested commit: `65192c38d77842cbd71fe7123aaa7d6e1711512c`
- Base: `main` at `a4b7c261df4e8b866a3c6652154e39a8ea6a8e6c`
- Host: Windows, AMD Ryzen 7 7800X3D, Rust 1.101.0, unoptimized test profile. Python 3.12.14 for map and audit checks, Python 3.14.7 with Pillow 12.2.0 for unittest discovery.
- Environment: `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0`. Reused dependency artifacts and rebuilt the workspace crates.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0), 60 assets and 898 crates | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_*.py"` | 526 | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client -- --test-threads=2` | 1,585 | 0 | 11 ignored (8 release profiles or benchmarks, 2 Vulkan, 1 audio output) |

## Callers checked

- At an idle workshop, `input_owner::resolve` reserves Escape + 1 when leaving Forge or Focus. Both intent queues remain empty. A fresh 1 on the next frame queues Start through `craft::keyboard`. The pointer test also checks interrupted presses.
- `hud::guidance` hides the E prompt in Civics, Plots, Forge and Focus and on the Escape frame. It restores the prompt when gameplay resumes. Studio, Photo, help and dismissal have separate checks.
- `framing::pose` and `help::toggle` cover WASD orbit and tilt, stick walking, F1 camera help and F12 shutter visibility. Replay parity compares journal entries, digest and save bytes.
- Craft keys 1-7 reuse the pointer actions for Start, Work, Refine, Temper, Finish, Cancel and option cycling. Forge tests exercise English and Japanese comparison prompts, questions and answers. Locale checks pin 279 base keys and 253 panel keys per language, including 64 Forge keys.

## Limitations

An earlier Python 3.12.14 run failed three build-hygiene tests. All passed on 3.14.7 with the existing Pillow package in an isolated environment. Host CPU and RAM guards interrupted earlier builds. The completed client run took 1,781.46 seconds with 0 filtered tests.

CPU tests only. No GPU capture, human playtest or native-language review. Strict Clippy previously exited 101 on unchanged `sound.rs:1869` (`clippy::unnecessary_lazy_evaluations`) and was not rerun for this revision.

## Raw log SHA-256

- Python suite `e4aa68f85a22ea3b30ccc45351935b9e219fce0a8ce51fb6ad9f1b455439e2a2`
- Client suite stdout `920b85cfe5af866107b9f38887a375007a11a1b9e6c4d8285a6aecfe85843c45`
