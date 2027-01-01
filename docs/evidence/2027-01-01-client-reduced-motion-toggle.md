# F11 reduced-motion toggle

- Date: 2027-01-01 JST
- Tested commit: `a649d3c278f4c2d7e8a3c05d8bf0ea62a072897d`
- Base: `main` at `fbc91ee4c0615198908c694d8a1e3b3d6e50a907`
- Host: Windows, AMD Ryzen 7 7800X3D, Rust 1.101.0, unoptimized test profile, Python 3.14.7
- Environment: `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_INCREMENTAL=0`. Clippy used its own target directory.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `cargo fmt --all -- --check` | pass (exit 0) | 0 | 0 |
| `cargo clippy -p elnath_client --all-targets -- -D warnings` | pass (exit 0) | 0 | 0 |
| `cargo test -p elnath_client --bin elnath_client -- framing:: input_owner:: shake:: exposure:: dialogue:: photo_export:: --test-threads=2` | 97 | 0 | 1,529 filtered out |
| `cargo test -p elnath_client --bin elnath_client -- help:: hud:: practice focus:: --skip live::tests:: --test-threads=2` | 76 | 0 | 1,550 filtered out |
| `cargo test -p elnath_client --bin elnath_client -- live::tests:: --test-threads=2` | 79 | 0 | 1,547 filtered out |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (62 assets, 899 crates) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_locales.py"` | 23 | 0 | 0 |
| The same `unittest discover` command for each `tools/test_*.py` except `test_textures.py`, as CI runs them | 522 in 26 files | 0 | 1 file |

The 522 include the 23 locale audit tests.

## Callers checked

- `framing::toggle_motion` runs in `PreUpdate` after `input_owner::resolve`. `f11_changes_reduced_motion_only_while_play_or_photo_owns_the_keys` presses F11 in play, Photo, Civics, Plots, Focus, Forge, the customizer and a capture. Opening and Escape frames of a panel ignore it, and a held key counts once.
- `f11_shows_its_state_on_the_hud_the_photo_strip_and_the_open_card` checks `MotionLabel`, `hud::guidance` and the open F1 card in solo and connected play, in `en-US` and `ja-JP`. Backspace and leaving Photo keep the choice.
- `caption_anchor_matrix_stays_on_the_speaker_and_off_protected_areas` now turns the flag on by running `toggle_motion` with F11 pressed. Replies then use the fixed toast.
- `f11_waits_when_f12_takes_a_photo_on_the_same_frame` presses F11 and F12 together in Photo, in both orders, from OFF and from ON. The flag and the visible roll stay as they were, and F11 alone still works next.
- `roll_keys_store_nothing_while_reduced_motion_hides_the_roll` holds `[` and `]` while the flag is on. The stored roll does not change, so turning the flag off returns to the roll last shown.
- `shake`, `exposure` and the photo roll and boom already read the flag. Their existing tests set it directly.
- `toggling_reduced_motion_during_play_leaves_the_journal_and_save_unchanged` compares tick, digest and save bytes with a run that never presses F11, then replays both journals.

## Limitations

The full client suite and the workspace suite were not run. No GPU capture, human playtest or native-language review. Layout is checked at 1280x720 only. The choice lasts for the session and has no gamepad button. Walking, cloth, hair, weather and the chase camera still move.

## Earlier runs

- The first revision failed nine camera tests because their app had no `Speech` resource. `framing::register` now initializes it.
- `a361ccd804e1204b95ebfbabd1ed33e30f080ec2` passed the client checks above (95 and 155 tests), but CI failed on the pull request. `assets/PROVENANCE.json` still had the old locale hashes, and `tools/test_audit_locales.py` still expected 279 messages and 45 help messages instead of 283 and 47. Those two tools had not been run locally.
- Review of the same revision found that F11 with F12 could change the framing on the photo frame, and that the roll keys stored a hidden roll while the flag was on. The tested commit fixes all four.
- `a83eec6b547c0fc0b3e879006cd5a909cd038cb8` held those fixes on base `511720abe5c7253a270fc061bbdd9f1b8d9fe844` and passed the same checks with the same counts. The rebase onto the base above changed only the regenerated architecture map.

## Raw log SHA-256

- Camera, input owner and locale tests `47fddf7e2131ab7c3f70f05d1908df838658a27376845f9626466e178d5b2379`
- Help, HUD, practice and focus tests `a24b68b095a97141195c900c325581346b89abfa472d36c353c4c72b06c4e155`
- Live play tests `8086db0510459b1af7ebd048a73d728ca3c76f2e5320485fac34312521a13214`
- Clippy `72933b8972d16dcbe81bbc8c20e14ddfbc9008d097ab2052357a5e10bf503c80`
- Tool test summary `9c2b6759f314d39a12576b0b7e9facd7ddbf96dcdbeb4c6f10336fca4edcc2ad`
