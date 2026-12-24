# Economy simulator and asset validation checks

- Date: 2026-12-25 JST
- Tested commit: 753482220508297899b7cfb34edceeb44fd9a6b9
- Base: main at 436fc0ecb4ec44ce3a887d5b32eca71f45c82a02
- Host: Windows 11, Intel Core i7-11370H, Python 3.14.5. No GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B -m unittest discover -s tools -p "test_economy_sim.py"` | 23 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_validate_props.py"` | 16 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_lint_layers.py"` | 14 | 0 | 0 |
| `python -I -B tools/economy_sim.py --days 365 --residents 64 --seed 42 --summary` | pass, exit 0 | | |
| `python -I -B tools/validate_props.py assets/avatars/yura.vrm assets/avatars/traveler-layered.vrm` | pass with warnings, exit 0 | | glTF-Validator, not on PATH |
| The same command with `--gltf-validator` naming glTF-Validator 2.0.0-dev.3.10 | `traveler-layered.vrm` | `yura.vrm`, exit 1 | |
| `python -I -B tools/lint_layers.py --check-installed` | pass, exit 0 | | Sculta, not installed |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | | |
| `python -I -B tools/audit_provenance.py` | pass, exit 0 | | |
| `git diff --check origin/main..HEAD` | pass, exit 0 | | |

## Economy forecast

16 players, 64 residents, seed 42. The 365-day command took 0.73 s in one run, including Python startup. The target was under 1.0 s. Values are raw-material units, because Elnath has no currency.

| Day | Side | Net | Faucet/sink | Gini | Masterwork and Legendary share |
|---|---|---|---|---|---|
| 30 | players | 196 | 1.0740 | 0.2015 | 0.3043 |
| 30 | residents | 5,259 | 8.8259 | 0.2398 | 0.6615 |
| 90 | players | 190 | 1.0228 | 0.2309 | 0.3794 |
| 90 | residents | 16,173 | 8.9827 | 0.2353 | 0.8769 |
| 365 | players | 220 | 1.0064 | 0.2375 | 0.3875 |
| 365 | residents | 65,711 | 8.7581 | 0.2391 | 0.9693 |

All three horizons raise `RUNAWAY_INFLATION:residents` and `TIER_INFLATION:resident`. The stall is balanced at about 14 of 16 slots.

## Avatars

| File | Built-in errors | Built-in warnings | glTF-Validator |
|---|---|---|---|
| `yura.vrm` | 0 | 46 zero-length normals in mesh 64, nine license permissions left at their defaults | 46 errors, all `ACCESSOR_VECTOR3_NON_UNIT` |
| `traveler-layered.vrm` | 0 | Four license permissions left at their defaults | 0 errors, 0 warnings |

## Callers checked

None in the game. These are developer commands. CI runs their tests through the existing `tools/test_*.py` loop.

## Limitations

- The simulator is a forecast. Player habits, commute times and friendship timing are assumptions. For 16 residents without a customer it gives 15,833, 15,245 and 15,542 stored units on seeds 7, 42 and 99, against 5,600, 21,360 and 12,634 recorded from the game.
- The glTF-Validator row and column were recorded at c54441fa32c92580669f2f62a193c3713b6a0a61 and not repeated at the tested commit. The avatars have not changed since.
- Sculta has not run. Its tests use mocked results.
- The zero-length normals in `yura.vrm` are not fixed. This slice does not change assets.
- The `--html` and `--marimo` exports ran once with plotly 7.3.0 and marimo 0.26.1 in a temporary environment, before the tested commit. CI covers the missing-library message and the notebook's syntax.
- The new tests ran on Windows only. No GPU run and no human playtest apply.
- `AGENTS.md` was off-limits for this slice. It still lists `glTF-Validator` and `sculta lint` as planned.
