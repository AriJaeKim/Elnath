"""Checks for tools/generate_architecture_map.py. Standard library only.

    python -I -B -m unittest tools/test_architecture_map.py
"""

import contextlib
import importlib.util
import io
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
SCRIPT = TOOLS / "generate_architecture_map.py"

_spec = importlib.util.spec_from_file_location("generate_architecture_map", SCRIPT)
gen = importlib.util.module_from_spec(_spec)
sys.modules[_spec.name] = gen
_spec.loader.exec_module(gen)


def run_main(*argv: str) -> tuple[int, str]:
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = gen.main(list(argv))
    return code, out.getvalue() + err.getvalue()


class CommittedMap(unittest.TestCase):
    def test_check_passes_on_committed_map(self):
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), "--check"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_generation_is_deterministic(self):
        self.assertEqual(gen.generate(ROOT), gen.generate(ROOT))

    def test_map_covers_every_workspace_crate_and_binary(self):
        text = gen.generate(ROOT)
        for crate in ("elnath_core", "elnath_sim", "elnath_worldgen", "elnath_client"):
            self.assertIn(f"| `{crate}` | `crates/{crate}` |", text)
        for heading in ("## 2. Entry points", "## 3. Call paths", "## 4. State ownership", "## 5. Tests"):
            self.assertIn(heading, text)
        self.assertIn("elnath_sim::main  crates/elnath_sim/src/main.rs", text)
        for binary in ("elnath_cli", "elnath_server"):
            self.assertIn(f"`cargo run --locked -p elnath_net --bin {binary}`", text)


class CheckMode(unittest.TestCase):
    def test_stale_missing_and_crlf_maps(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "map.md"
            code, output = run_main("--check", "--output", str(target))
            self.assertEqual(code, 1, "a missing map must fail")
            self.assertIn("is stale", output)

            code, _ = run_main("--output", str(target))
            self.assertEqual(code, 0)
            self.assertNotIn(b"\r", target.read_bytes())
            self.assertEqual(run_main("--check", "--output", str(target))[0], 0)

            # A CRLF checkout of the same content is still current.
            target.write_bytes(target.read_bytes().replace(b"\n", b"\r\n"))
            self.assertEqual(run_main("--check", "--output", str(target))[0], 0)

            target.write_text(target.read_text(encoding="utf-8") + "edited\n", encoding="utf-8")
            code, output = run_main("--check", "--output", str(target))
            self.assertEqual(code, 1)
            self.assertIn("+++ generated", output)


class RustScanning(unittest.TestCase):
    def test_nested_unit_test_helpers_are_not_runtime_callers(self):
        path = "crates/app/src/simulation/tests/economy.rs"
        source = gen.parse_source("app", "lib", path, "fn audit() {}\n#[test]\nfn balances() {}")
        self.assertEqual([fn.test_scope for fn in source.fns], [True, True])

    def test_sanitize_keeps_offsets_and_hides_non_code(self):
        src = 'fn a<\'x>() { let s = "}{"; let c = \'{\'; let r = r#"}"#; } // }\n/* { */ fn b() {}\n'
        clean = gen.sanitize(src)
        self.assertEqual(len(clean), len(src))
        self.assertEqual(clean.count("{"), 2)
        self.assertEqual(clean.count("}"), 2)
        self.assertIn("fn a<'x>()", clean)

    def test_calls_resolve_through_impls_schedules_and_crates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app", "crates/base"]\n',
                "crates/base/Cargo.toml": '[package]\nname = "base"\n',
                "crates/base/src/lib.rs": "pub fn helper() {}\npub fn unused() {}\n",
                "crates/base/src/engine/tests/check.rs": "#[test]\nfn check() {}\n",
                "crates/app/Cargo.toml": (
                    '[package]\nname = "app"\n[dependencies]\nbase = { path = "../base" }\n'
                    'serde = { version = "=1.0.0", default-features = false }\n'
                ),
                "crates/app/src/main.rs": (
                    "#[derive(Resource)]\nstruct World {\n    tick: u64,\n}\n"
                    "impl World {\n    fn bump(&mut self) {\n        self.log();\n    }\n"
                    "    fn log(&self) {\n        base::helper();\n    }\n}\n"
                    "fn tick(mut w: ResMut<World>) {\n    w.bump();\n}\n"
                    "fn main() {\n    app.init_resource::<World>().add_systems(Update, tick);\n}\n"
                    "#[cfg(test)]\nmod tests {\n    #[test]\n    fn bumps() {\n        super::tick();\n    }\n}\n"
                ),
            }
            for rel, body in files.items():
                path = root / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body, encoding="utf-8")
            text = gen.generate(root)
        tree = text.split("### `app` from `app::main`")[1].split("```text\n")[1].split("```")[0]
        self.assertEqual(
            [line.strip() for line in tree.strip().splitlines()],
            [
                "app::main  crates/app/src/main.rs:16",
                "[schedule Update] app::tick  crates/app/src/main.rs:13",
                "app::World::bump  crates/app/src/main.rs:6",
                "app::World::log  crates/app/src/main.rs:9",
                "base::helper  crates/base/src/lib.rs:1",
            ],
        )
        self.assertIn("| `app::World` | Resource | `crates/app/src/main.rs:2` | `app::main` | - | `app::tick` |", text)
        self.assertIn("- `base::unused` `crates/base/src/lib.rs:2` (no resolved caller)", text)
        self.assertIn("| `app` | `serde` | `=1.0.0` | off | - |", text)
        self.assertIn("| `bumps` | `crates/app/src/main.rs:22` | - | `tick` |", text)
        self.assertIn("| `base` | `crates/base/src/engine/tests/check.rs` | unit | 1 |", text)


if __name__ == "__main__":
    unittest.main()
