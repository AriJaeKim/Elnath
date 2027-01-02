# CI provenance, CodeQL client scope, and repository audit gates (Slice T1)

- Date: 2027-01-02 JST
- Tested commit: `4e45b3d166748a6dc0035f09cb0a7f2121d284ed` (R1 P2 fixes on top of `b297f10ed144156c02a57b90a844e20a1d4b5373` / `9e39b84f93330691eb27ef8357ccc2f91e4c32e4`)
- Base: `origin/main` at `43d74cb8f69c2a97ca1121327b23b94ceb37e85f`
- Host: Windows 11 x86_64, Python 3.14.2 (pure workflow/YAML/TOML and documentation slice; no Cargo build, GPU capture, or Blender run)

## Commands

| Command | Passed | Failed | Skipped |
|---|---|---|---|
| `python -B -c "import pathlib, yaml; ..."` YAML parse + 40-hex SHA-pin, `permissions: contents: read`, `persist-credentials: false`, `cache-on-failure: false`, and zero `${{ }}` in `run:` checks across `.github/workflows/{ci,codeql,scorecard}.yml` and `.github/dependabot.yml` | pass (exit 0; 4 YAML files parsed, 23 40-hex SHA-pinned uses, 12 checkouts with `persist-credentials: false`, 2/2 `Swatinem/rust-cache` steps with `cache-on-failure: false`, 23 expression-free `run:` blocks) | 0 | 0 |
| `python -I -B -c "import pathlib, tomllib; tomllib.loads(pathlib.Path('.osv-scanner.toml').read_text(encoding='utf-8'))"` | pass (exit 0; 12 advisory entries parsed) | 0 | 0 |
| Extracted `ci.yml` `fast-checks` inline hygiene script (real repository + synthetic per-family OSV advisory ID tests + synthetic 6-class negative fixture) | pass (exit 0 on real repo: 62 assets, 809 tracked files, 5 workspace crates, 12 OSV exceptions; synthetic per-family regex and end-to-end `.osv-scanner.toml` fixture passed 3/3 valid IDs `RUSTSEC-2026-0574`, `CVE-2026-12345`, `GHSA-c2qf-rxjj-qqgw` and rejected 6/6 malformed IDs `GHSA-2026-1234`, `CVE-abcd-1234`, `RUSTSEC-2026-12`, `GHSA-C2QF-RXJJ-QQGW`, `GHSA-c2qf-rxjj`, `CVE-2026-123`; 6-class negative fixture exited 1 with 0 echoed secrets) | 0 | 0 |
| `python -I -B tools/generate_architecture_map.py --check` | pass (exit 0; current) | 0 | 0 |
| `python -I -B tools/audit_privacy.py` | pass (exit 0; 0 findings) | 0 | 0 |
| `python -I -B tools/audit_provenance.py` | pass (exit 0; 62 assets, 899 crates, 39 SPDX expressions) | 0 | 0 |
| `python -I -B tools/audit_save_compat.py --check-repo` | pass (exit 0; protocol 15 / `0x454C4E415448000F` across `elnath_net`, `elnath_client`, `README.md`, and `docs/SYSTEMS.md`) | 0 | 0 |
| `python -I -B tools/audit_locales.py` | pass (exit 0; 283 base keys + 8 panels / 253 panel keys per locale) | 0 | 0 |
| `python -I -B tools/audit_shaders.py --strict` | pass (exit 0; 15 shaders, 0 errors, 0 warnings) | 0 | 0 |
| `python -I -B tools/economy_audit.py` | pass (exit 0; 30/90/365-day conservation and surplus bounds verified) | 0 | 0 |
| `python -I -B tools/lint_hotpaths.py` | pass (exit 0; 202 runtime files scanned, 23 test-only files skipped, 219 advisory findings reported) | 0 | 0 |
| `python -I -B -m unittest discover -s tools -p "<file>"` stdlib suites on Windows | 28/28 modules passed at `b297f10e`; 4 affected suites (`test_audit_save_compat.py`, `test_provenance_audit.py`, `test_architecture_map.py`, `test_package_playtest.py`) re-run at `4e45b3d1` (73/73 tests passed, exit 0) | 0 | 1 (`tools/test_textures.py` requires Pillow 12.2; verified separately in 4/4 tests at `b297f10e`) |
| `git diff --check 43d74cb8f69c2a97ca1121327b23b94ceb37e85f..HEAD` | pass (exit 0) | 0 | 0 |

## Summary of verified changes

- **`T-01` (P1) — Close `docs/*`-only asset and tracked-media provenance bypass (`.github/workflows/ci.yml`):**
  - Added offline `audit_provenance.audit_assets` verification directly inside the unconditional `fast-checks` job so tracked media anywhere in the repository (including `.svg`, `.png`, `.glb`, `.vrm` under `docs/`) is verified against `assets/PROVENANCE.json` and SHA-256 digests on every workflow run without requiring a Rust toolchain.
  - Added `needs.changes.outputs.docs == 'true'` to `rust-fmt-and-provenance` so the full `python3 -I -B tools/audit_provenance.py` CLI also runs on documentation-only pull requests.
- **`T-02` (P1) — Include `crates/elnath_client` in CodeQL Rust analysis (`.github/workflows/codeql.yml`):**
  - Routed all `crates/*` path changes (including `crates/elnath_client/*`) to `rust=true` in `changes` and added `crates/elnath_client` to `analyze-rust` `config.paths` under `build-mode: none`.
  - Installed Ubuntu 24.04 development headers (`pkg-config`, `libx11-dev`, `libasound2-dev`, `libudev-dev`, `libwayland-dev`, `libxkbcommon-dev`) with `--no-install-recommends` before `rust-analyzer` extraction so client `-sys` build scripts (`alsa-sys`, `libudev-sys`, `wayland-sys`, X11/XKB) evaluate cleanly on Linux runners without a GPU driver, and raised `analyze-rust` `timeout-minutes` from `45` to `60` for the 5-crate (309-file) workspace.
- **`T-03` (P1) — Wire direct repository auditors, secret/forbidden-file scanning, and Windows Python CI (`.github/workflows/ci.yml`):**
  - Added a bounded (32 MiB cap), BOM-aware (`utf-8`, `utf-16-le`, `utf-16-be`, `utf-32-le`, `utf-32-be`), symlink-safe credential and forbidden-filename scan in `fast-checks` reusing `tools/package_playtest.py::is_forbidden_filename` plus `.env*` (excluding `.env.{example,sample,template}`), `.pem`, `.key`, `.p12`, `.pfx`, `.journal`, SSH private key filenames, and high-confidence GitHub/AWS/Slack/PEM/API token patterns without echoing matched credential text to logs.
  - Wired `tools/audit_save_compat.py --check-repo`, `tools/audit_locales.py`, `tools/audit_shaders.py --strict`, `tools/economy_audit.py`, and `tools/lint_hotpaths.py` (automatically upgrading to `--baseline tools/hotpaths_baseline.json` once a baseline file is committed) directly into `fast-checks`.
  - Added `python-tools-windows` (`runs-on: windows-2025`, `core.autocrlf=false` before checkout) gated on `ci` or `python` changes to exercise Windows-specific tool paths (`_win_which.py`, `build_hygiene.py`, `package_playtest.py`, `dev_fast.py`) natively on Windows while keeping the existing `Python tool tests` (`ubuntu-24.04`) job name stable.
- **`T-04` (P2) — Workflow hygiene, crate-drift guard, Dependabot, and OSV expiry watch (`.github/workflows/{ci,codeql,scorecard}.yml`, `.github/dependabot.yml`, `.osv-scanner.toml`):**
  - Replaced hardcoded 4-crate `changes` globs in `ci.yml` and `codeql.yml` with wildcard `crates/*` matching and added an automated `Cargo.toml` / `crates/*/Cargo.toml` workspace-member coverage check in `fast-checks` verifying every workspace crate is accounted for in both `ci.yml` and `codeql.yml`.
  - Removed the `branches: [main]` filter from `pull_request` and added `workflow_dispatch:` in `codeql.yml`; added `workflow_dispatch:` and a `concurrency:` group to `scorecard.yml`; added `--no-install-recommends` to `apt-get install -y lld` and set `cache-on-failure: false` on both Cargo cache steps (`cargo-registry-` in `rust-fmt-and-provenance` and `headless-` in `rust`) in `ci.yml`.
  - Added `.github/dependabot.yml` for grouped weekly `github-actions` and `cargo` updates against the default branch (`open-pull-requests-limit: 2`).
  - Added `.osv-scanner.toml` schema, strict per-family advisory ID (`^(?:RUSTSEC-\d{4}-\d{4,}|CVE-\d{4}-\d{4,}|GHSA(?:-[0-9a-z]{4}){3})$`), and `ignoreUntil` expiry enforcement in `fast-checks` (failing immediately on expired entries across all PRs and emitting a GitHub Actions warning within 21 days of the `2027-03-01T00:00:00Z` expiry window) and recorded the `2027-01-02` review note in `.osv-scanner.toml`.
  - Preserved all 40-hex SHA-pinned GitHub Actions, `persist-credentials: false` on every checkout, top-level `permissions: contents: read`, and zero `${{ ... }}` untrusted expression interpolations inside `run:` blocks.
- **R1 blind-review P2 follow-up (`4e45b3d166748a6dc0035f09cb0a7f2121d284ed`):**
  - Tightened `.osv-scanner.toml` `advisory_re` in `.github/workflows/ci.yml` from `^(?:RUSTSEC|GHSA|CVE)-\d{4}-[0-9A-Za-z-]+$` to per-family `^(?:RUSTSEC-\d{4}-\d{4,}|CVE-\d{4}-\d{4,}|GHSA(?:-[0-9a-z]{4}){3})$` so year-style `GHSA` IDs or truncated `RUSTSEC`/`CVE` suffixes fail closed.
  - Set `cache-on-failure: false` on the `rust-fmt-and-provenance` Cargo registry cache step in `.github/workflows/ci.yml` so neither CI cache step persists partial caches on failure.
  - Synced `docs/SYSTEMS.md` (`## Gates` + `Client outside CI`), `README.md` (`## Saves and checks`), and `docs/FEATURE_CATALOG.md` (`## Developer checks` + `## Gaps`) with the hardened `fast-checks`, `python-tools-windows`, `cache-on-failure: false`, and five-crate (`crates/*`, including `crates/elnath_client`) all-PR + `workflow_dispatch:` CodeQL configuration.

## Mandatory per-slice gates

- **Domain Tool Alignment:** Uses the locked GitHub Actions + CodeQL + OpenSSF Scorecard + OSV-Scanner + pure Python 3 standard-library audit stack from `docs/TOOL_RULESET.md` §1 with zero new runtime or Python dependencies.
- **Performance Pass:** Runtime 60 Hz CPU simulation and 1080p Vulkan GPU frame budgets are N/A (pure `.github/` workflow YAML and `.osv-scanner.toml` configuration slice; zero Rust, shader, asset, save, or replay changes). `fast-checks` scans binary headers in 8 KiB probes and bounds text reads to 32 MiB.
- **Good Coding Practices Pass:** Reuses `tools/audit_provenance.py` and `tools/package_playtest.py` helpers instead of duplicating provenance or forbidden-filename tables; never logs matched secret material; keeps all action SHAs 40-hex pinned with minimal `contents: read` permissions; passes `generate_architecture_map.py --check`, `audit_privacy.py`, `audit_provenance.py`, and `git diff --check`.

## Items intentionally deferred to Slice T4 / external-package policy

- **`tools/patch_vrm_metadata.py --check <vrm> --require-mit` on shipped traveler VRMs (deferred to Slice T4 / `T-14`):** Not enabled in `ci.yml` yet because `assets/avatars/traveler.vrm` and `assets/avatars/traveler-layered.vrm` on `43d74cb8` currently omit four VRM 1.0 safety/permission keys (`allowExcessivelyViolentUsage`, `allowExcessivelySexualUsage`, `allowPoliticalOrReligiousUsage`, `allowAntisocialOrHateUsage`) and exit `1` with 8 errors until Slice T4 (`T-14`) updates `tools/generate_traveler.py` and regenerates both VRMs (`assets/avatars/yura.vrm` already passes with `errors=0`). Documented inline in `.github/workflows/ci.yml` for activation after Slice T4 lands.
- **`tools/test_textures.py` Pillow rebuild in CI:** Kept skipped in `python-tools` / `python-tools-windows` because `tools/generate_textures.py` requires exact `Pillow 12.2` + Windows `ucrtbase` float rasterization parity (`ubuntu-24.04` `python3-pil` ships Pillow 10.2), and adding an unhashed `pip install` command in workflows would violate OpenSSF Scorecard's `Pinned-Dependencies` check.

## Callers checked

- `.github/workflows/ci.yml`: YAML parsed via PyYAML; inline `fast-checks` Python block extracted and executed directly against the repository, synthetic per-family `RUSTSEC`/`CVE`/`GHSA` valid/invalid `.osv-scanner.toml` fixtures, and a 6-failure synthetic hygiene fixture; every newly wired CLI script (`audit_save_compat.py --check-repo`, `audit_locales.py`, `audit_shaders.py --strict`, `economy_audit.py`, `lint_hotpaths.py`, `generate_architecture_map.py --check`, `audit_privacy.py`, `audit_provenance.py`), all 28 stdlib `tools/test_*.py` suites at `b297f10e`, and the 4 affected doc/provenance/map/packager suites at `4e45b3d1` verified locally with exit `0`.
- `.github/workflows/codeql.yml`, `.github/workflows/scorecard.yml`, `.github/dependabot.yml`, `.osv-scanner.toml`, `docs/SYSTEMS.md`, `README.md`, `docs/FEATURE_CATALOG.md`: parsed and verified for 40-hex action SHA pins, `persist-credentials: false`, `cache-on-failure: false`, `permissions: contents: read`, workspace-crate path parity with `Cargo.toml`, `run:` expression hygiene, and `audit_save_compat.py --check-repo` protocol/schema documentation parity.

## Limitations

- Pure workflow/configuration slice; no local `cargo` build/test/clippy, hidden Vulkan GPU capture, Blender run, or human playtest was executed.
- Hosted GitHub Actions execution (`ubuntu-24.04` `ci.yml` / `codeql.yml` with `crates/elnath_client` `build-mode: none` extraction and `windows-2025` `python-tools-windows`) runs on GitHub runners after push rather than locally.
