# Save and protocol schema compatibility auditor

- Date: 2026-12-25 JST
- Tested commit: 54c60b4a4396135d66623ef255ed2d49e38bd64c
- Base: origin/main at 94645d3910886a651b5c870d6837d8bcd8920b35
- Host: Windows 11, AMD Ryzen 7 7800X3D, Python 3.14.7. No GPU and no Rust build.

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -I -B tools/audit_save_compat.py --check-repo` | pass, exit 0 | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "test_audit_save_compat.py" -v` | 14 | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass, exit 0 | 0 | 0 |
| `git diff --check origin/main..HEAD` | pass, exit 0 | 0 | 0 |

## Extracted repository pins

`--check-repo` verified `elnath_net`, `elnath_client`, `README.md`, and `docs/SYSTEMS.md`:

- `PROTOCOL_ID`: `0x454C4E4154480009` (protocol version `9`)
- `ATLAS_SCHEMA`: `1`
- `CHECKPOINT_SCHEMA`: `5`
- `SESSION_SCHEMA`: `1` (`MAX_BYTES`: `4194304` bytes / 4 MiB)
- `REGION_SCHEMA`: `2` (`REGION_GENERATOR`: `2`)
- `XR_BRIDGE_SCHEMA_VERSION`: `1`
- `SeatFile` `SCHEMA`: `1`
- `MAX_ACTORS`: `1000000`

## Callers checked

None in the Rust game binaries. `tools/audit_save_compat.py` is a standalone pure-Python developer and CI audit CLI. `tools/test_audit_save_compat.py` exercises both the isolated CLI (`python -I -B`) and library API and is picked up by the existing `tools/test_*.py` discovery pattern.

## Limitations

- Pure Python stdlib only; no Rust build, Cargo test, or GPU run was executed in this slice.
- BLAKE3 digest validation checks strict 64-character lowercase hexadecimal format and structural placement across envelopes, `region_hash`, `expected_digest`, `expedition.digest`, and `seat_file` checkpoints, without recomputing cryptographic BLAKE3 hashes (which requires the Rust `blake3` crate outside Python stdlib).
- Synthetic save JSON fixtures were tested rather than live saves emitted by compiled Rust binaries; Linux execution and human playtest do not apply.
