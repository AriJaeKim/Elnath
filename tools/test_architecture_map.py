"""Checks for tools/generate_architecture_map.py. Standard library only.

    python -I -B -m unittest discover -s tools -p test_architecture_map.py
"""

import contextlib
import importlib.util
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path, PurePosixPath
from unittest import mock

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


def write_workspace(root: Path, files: dict[str, str]) -> None:
    for rel, body in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(body, encoding="utf-8")


class CommittedMap(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rendered = gen.generate(ROOT)

    def test_check_passes_on_committed_map(self):
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(SCRIPT), "--check"],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_generation_is_deterministic(self):
        self.assertEqual(self.rendered, gen.generate(ROOT))

    def test_generated_map_matches_committed_bytes_exactly(self):
        on_disk = (ROOT / gen.DEFAULT_OUTPUT).read_bytes()
        self.assertEqual(self.rendered.encode("utf-8"), on_disk)

    def test_map_covers_every_workspace_crate_and_binary(self):
        text = self.rendered
        for crate in ("elnath_core", "elnath_sim", "elnath_worldgen", "elnath_client"):
            self.assertIn(f"| `{crate}` | `crates/{crate}` |", text)
        # elnath_client is a binary-only crate (no lib target or Library surface).
        self.assertIn("| `elnath_client` | `crates/elnath_client` | no | bin, build, test |", text)
        self.assertNotIn("#### `elnath_client`", text)
        # Build script, example, and macro-expanded Victorian PBR sheets are listed.
        self.assertIn("| `crates/elnath_client/build.rs` | `elnath_client` | build |", text)
        self.assertIn("| `crates/elnath_sim/examples/bench_sim.rs` | `elnath_sim` | example |", text)
        for kind in ("cobble", "brick", "plaster", "slate", "timber"):
            for channel in ("albedo", "normal", "orm"):
                self.assertIn(f"`assets/textures/victorian/{kind}_{channel}.png`", text)
        # Production Bevy systems exclude test-only modules and integration tests.
        bevy_section = text.split("### Bevy systems")[1].split("### Library surface")[0]
        for forbidden in ("practice_tests.rs", "gait_continuity.rs", "tests/udp.rs", "tests/convergence.rs"):
            self.assertNotIn(forbidden, bevy_section)
        # Live binary-reached entry points are not falsely reported as unreachable.
        orphan_section = text.split("### Public functions no binary reaches")[1].split("## 4.")[0]
        for live in (
            "`elnath_client::",
            "`elnath_net::enable_saves`",
            "`elnath_net::client`",
            "`elnath_net::join_udp`",
            "`elnath_worldgen::DistantRegionLod::from_bundle`",
        ):
            self.assertNotIn(live, orphan_section)
        for heading in ("## 2. Entry points", "## 3. Call paths", "## 4. State ownership", "## 5. Tests"):
            self.assertIn(heading, text)
        self.assertIn("elnath_sim::main  crates/elnath_sim/src/main.rs", text)
        for binary in ("elnath_cli", "elnath_server"):
            self.assertIn(f"`cargo run --locked -p elnath_net --bin {binary}`", text)


class CheckMode(unittest.TestCase):
    def test_stale_missing_and_crlf_maps(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_workspace(root, {
                "Cargo.toml": '[workspace]\nmembers = ["app"]\n',
                "app/Cargo.toml": '[package]\nname = "app"\n',
                "app/src/main.rs": "fn main() {}\n",
            })
            target = root / "map.md"
            args = ("--root", str(root), "--output", str(target))
            code, output = run_main("--check", *args)
            self.assertEqual(code, 1, "a missing map must fail")
            self.assertIn("is stale", output)

            code, _ = run_main(*args)
            self.assertEqual(code, 0)
            self.assertNotIn(b"\r", target.read_bytes())
            self.assertEqual(run_main("--check", *args)[0], 0)

            # A CRLF checkout of the same content is still current.
            target.write_bytes(target.read_bytes().replace(b"\n", b"\r\n"))
            self.assertEqual(run_main("--check", *args)[0], 0)

            target.write_text(target.read_text(encoding="utf-8") + "edited\n", encoding="utf-8")
            code, output = run_main("--check", *args)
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

    def test_sanitize_handles_rust_2024_raw_byte_and_c_strings(self):
        src = (
            'fn a() {\n'
            '    let b = br#"a\\"b"#;\n'
            '    let c = cr##"c\\"#"d"##;\n'
            '    let r = br"x}y";\n'
            '    let k = cr"z{w";\n'
            '}\n'
            'fn b() {}\n'
        )
        clean = gen.sanitize(src)
        self.assertEqual(len(clean), len(src))
        self.assertEqual(clean.count("{"), 2)
        self.assertEqual(clean.count("}"), 2)
        self.assertIn("fn b() {}", clean)
        parsed = gen.parse_source("app", "lib", "crates/app/src/lib.rs", src)
        self.assertEqual([fn.name for fn in parsed.fns], ["a", "b"])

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
            write_workspace(root, files)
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

    def test_bin_only_plugins_cfg_test_files_aliases_and_macro_includes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app", "crates/base"]\n',
                "crates/base/Cargo.toml": '[package]\nname = "base"\n',
                "crates/base/src/lib.rs": (
                    "pub fn generic_helper<T>() {}\n"
                    "pub fn aliased_call() {}\n"
                    "pub fn truly_unused() {}\n"
                ),
                "crates/app/Cargo.toml": (
                    '[package]\nname = "app"\n[dependencies]\nbase = { path = "../base" }\n'
                ),
                "crates/app/build.rs": "fn main() {}\n",
                "crates/app/examples/demo.rs": "fn main() {}\n",
                "crates/app/src/sub.rs": (
                    "use base::{self as b};\n"
                    "macro_rules! sheet {\n"
                    '    ($n:literal) => { include_bytes!(concat!("../../../assets/", $n, "_albedo.png")) };\n'
                    "}\n"
                    'static S: &[u8] = sheet!("cobble");\n'
                    "pub struct MyPlugin;\n"
                    "impl MyPlugin {\n"
                    "    fn build(&self, app: &mut App) {\n"
                    "        app.add_systems(Update, (first_sys, second_sys.after(first_sys)).chain());\n"
                    "    }\n"
                    "}\n"
                    "fn first_sys() { b::aliased_call(); }\n"
                    "fn second_sys() { base::generic_helper::<u8>(); }\n"
                    '#[cfg(test)]\n#[path = "sub_tests.rs"]\nmod tests;\n'
                ),
                "crates/app/src/sub_tests.rs": (
                    'const FIXTURE: &str = include_str!("../../assets/test.txt");\n'
                    "fn test_sys() {}\n"
                    "#[test]\nfn runs() { app.add_systems(Update, test_sys); }\n"
                ),
                "crates/app/src/main.rs": (
                    "mod sub;\n"
                    "fn main() { app.add_plugins(sub::MyPlugin); }\n"
                ),
            }
            write_workspace(root, files)
            text = gen.generate(root)
        self.assertIn("| `app` | `crates/app` | yes | bin, build, example |", text)
        self.assertNotIn("#### `app`", text)
        self.assertIn("| `crates/app/build.rs` | `app` | build |", text)
        self.assertIn("| `crates/app/examples/demo.rs` | `app` | example |", text)
        self.assertIn("`assets/cobble_albedo.png`", text)
        self.assertNotIn("`assets/test.txt`", text)
        bevy = text.split("### Bevy systems")[1].split("### Library surface")[0]
        self.assertIn("`app::first_sys`", bevy)
        self.assertIn("`app::second_sys`", bevy)
        self.assertNotIn("`app::test_sys`", bevy)
        orphans = text.split("### Public functions no binary reaches")[1].split("## 4.")[0]
        self.assertNotIn("`base::generic_helper`", orphans)
        self.assertNotIn("`base::aliased_call`", orphans)
        self.assertIn("`base::truly_unused`", orphans)
        self.assertIn("| `app` | `crates/app/src/sub_tests.rs` | unit | 1 |", text)

    def test_stdlib_receiver_methods_not_misattributed_to_workspace_types(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app", "crates/base"]\n',
                "crates/base/Cargo.toml": '[package]\nname = "base"\n',
                "crates/base/src/lib.rs": (
                    "pub struct Custom;\n"
                    "impl Custom {\n"
                    "    pub fn is_none(&self) -> bool { true }\n"
                    "    pub fn clear(&mut self) {}\n"
                    "    pub fn contains(&self, _x: u32) -> bool { false }\n"
                    "    pub fn finish(&self) {}\n"
                    "    pub fn as_str(&self) -> &'static str { \"\" }\n"
                    "}\n"
                ),
                "crates/app/Cargo.toml": (
                    '[package]\nname = "app"\n[dependencies]\nbase = { path = "../base" }\n'
                ),
                "crates/app/src/main.rs": (
                    "fn main() {\n"
                    "    let opt: Option<u32> = None;\n"
                    "    let mut items = vec![1u32];\n"
                    "    let _ = opt.is_none();\n"
                    "    let _ = items.contains(&1);\n"
                    "    items.clear();\n"
                    "    let _ = String::new().as_str();\n"
                    "    let _ = std::collections::hash_map::DefaultHasher::new().finish();\n"
                    "}\n"
                ),
            }
            write_workspace(root, files)
            text = gen.generate(root)
        tree = text.split("### `app` from `app::main`")[1].split("```text\n")[1].split("```")[0]
        self.assertEqual(
            [line.strip() for line in tree.strip().splitlines()],
            ["app::main  crates/app/src/main.rs:1"],
        )
        orphans = text.split("### Public functions no binary reaches")[1].split("## 4.")[0]
        for method in ("is_none", "clear", "contains", "finish", "as_str"):
            self.assertIn(f"`base::Custom::{method}`", orphans)

    def test_visible_by_name_preserves_workspace_order_when_bin_precedes_lib(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app"]\n',
                "crates/app/Cargo.toml": (
                    '[package]\nname = "app"\n'
                    '[[bin]]\nname = "alpha"\npath = "src/bin/alpha.rs"\n'
                ),
                "crates/app/src/bin/alpha.rs": (
                    "struct Shared;\n"
                    "impl Shared {\n"
                    "    fn ping(&self) {}\n"
                    "}\n"
                    "fn main() {\n"
                    "    Shared::ping(&Shared);\n"
                    "}\n"
                ),
                "crates/app/src/lib.rs": (
                    "pub struct Shared;\n"
                    "impl Shared {\n"
                    "    pub fn ping(&self) {}\n"
                    "}\n"
                ),
            }
            write_workspace(root, files)
            ws = gen.Workspace(gen.load_workspace(root))
            bin_sf = next(sf for sf in ws.files if sf.rel == "crates/app/src/bin/alpha.rs")
            visible_ping = ws._visible_by_name(bin_sf)["ping"]
            self.assertEqual(
                [fn.file for fn in visible_ping],
                ["crates/app/src/bin/alpha.rs", "crates/app/src/lib.rs"],
            )
            text = gen.render(ws)
        tree = text.split("### `alpha` from `app::main`")[1].split("```text\n")[1].split("```")[0]
        self.assertEqual(
            [line.strip() for line in tree.strip().splitlines()],
            [
                "app::main  crates/app/src/bin/alpha.rs:5",
                "app::Shared::ping  crates/app/src/bin/alpha.rs:3",
                "app::Shared::ping  crates/app/src/lib.rs:3",
            ],
        )

    def test_normalize_posix_preserves_leading_parent_segments(self):
        self.assertEqual(gen.normalize_posix(PurePosixPath("../../foo")), "../../foo")
        self.assertEqual(gen.normalize_posix(PurePosixPath("../../../a/b/../c")), "../../../a/c")
        self.assertEqual(gen.normalize_posix(PurePosixPath("../a/../b")), "../b")
        self.assertEqual(gen.normalize_posix(PurePosixPath("a/b/../c")), "a/c")
        self.assertEqual(gen.normalize_posix(PurePosixPath("/a/../b")), "/b")

    def test_impl_for_ref_and_mut_ref_records_real_owner(self):
        src = (
            "struct Foo;\n"
            "struct Bar<'a>(&'a u8);\n"
            "struct Frames;\n"
            "impl Trait for &mut Foo {\n"
            "    fn encode(&mut self) {}\n"
            "}\n"
            "impl<'a> Trait for &'a mut Bar<'a> {\n"
            "    fn decode(&mut self) {}\n"
            "}\n"
            "impl<'a> IntoIterator for &'a Frames {\n"
            "    fn into_iter(self) {}\n"
            "}\n"
            "impl Trait for &sub::Baz {\n"
            "    fn read(&self) {}\n"
            "}\n"
        )
        parsed = gen.parse_source("app", "lib", "crates/app/src/lib.rs", src)
        owners = {fn.name: fn.owner for fn in parsed.fns}
        self.assertEqual(
            owners,
            {"encode": "Foo", "decode": "Bar", "into_iter": "Frames", "read": "Baz"},
        )

        # Ensure `into_iter` on another receiver is not misattributed to `Frames::into_iter`.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_workspace(root, {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app"]\n',
                "crates/app/Cargo.toml": '[package]\nname = "app"\n',
                "crates/app/src/main.rs": (
                    "struct Frames;\n"
                    "impl<'a> IntoIterator for &'a Frames {\n"
                    "    fn into_iter(self) {}\n"
                    "}\n"
                    "fn main() {\n"
                    "    let items = vec![1u32];\n"
                    "    let _ = items.into_iter();\n"
                    "}\n"
                ),
            })
            text = gen.generate(root)
        tree = text.split("### `app` from `app::main`")[1].split("```text\n")[1].split("```")[0]
        self.assertEqual([line.strip() for line in tree.strip().splitlines()], ["app::main  crates/app/src/main.rs:5"])

    def test_comments_do_not_create_phantom_bin_exe_include_or_serde_edges(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_workspace(root, {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app"]\n',
                "crates/app/Cargo.toml": '[package]\nname = "app"\n',
                "crates/app/src/main.rs": (
                    "/// Example: `skip_serializing_if = \"State::is_empty\"`\n"
                    "/// Embedded: `include_bytes!(\"../ghost_doc.bin\")`\n"
                    "struct State;\n"
                    "impl State {\n"
                    "    fn is_empty(&self) -> bool { true }\n"
                    "}\n"
                    "macro_rules! sheet {\n"
                    '    ($n:literal) => { include_bytes!(concat!("../", $n, ".png")) };\n'
                    "}\n"
                    "fn main() {\n"
                    '    // let _ = include_str!("../ghost_line.txt");\n'
                    '    /* let _ = sheet!("ghost_macro"); */\n'
                    '    let _real = include_bytes!("../real.bin");\n'
                    '    let _sheet = sheet!("real_sheet");\n'
                    "}\n"
                ),
                "crates/app/tests/cli.rs": (
                    "#[test]\n"
                    "fn commented_spawn() {\n"
                    '    // Command::new(env!("CARGO_BIN_EXE_app"));\n'
                    '    /* "CARGO_BIN_EXE_app" */\n'
                    "}\n"
                    "#[test]\n"
                    "fn real_spawn() {\n"
                    '    let _ = env!("CARGO_BIN_EXE_app");\n'
                    "}\n"
                ),
            })
            text = gen.generate(root)
        self.assertIn("`crates/app/real.bin`", text)
        self.assertIn("`crates/app/real_sheet.png`", text)
        self.assertNotIn("ghost_doc.bin", text)
        self.assertNotIn("ghost_line.txt", text)
        self.assertNotIn("ghost_macro.png", text)
        self.assertNotIn("serde attribute at `crates/app/src/main.rs:1`", text)
        tests_section = text.split("## 5. Tests")[1]
        self.assertIn("| `commented_spawn` | `crates/app/tests/cli.rs:2` | - |", tests_section)
        self.assertIn("| `real_spawn` | `crates/app/tests/cli.rs:7` | `app` |", tests_section)

    def test_cfg_all_test_modules_and_functions_are_test_scoped(self):
        self.assertTrue(gen.has_cfg_test_attr("#[cfg(test)]"))
        self.assertTrue(gen.has_cfg_test_attr("#[cfg(all(test, unix))]"))
        self.assertTrue(gen.has_cfg_test_attr('#[cfg(all(feature = "x", test, not(windows)))]'))
        self.assertFalse(gen.has_cfg_test_attr("#[cfg(not(test))]"))
        self.assertFalse(gen.has_cfg_test_attr("#[cfg(all(not(test), unix))]"))

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_workspace(root, {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app"]\n',
                "crates/app/Cargo.toml": '[package]\nname = "app"\n',
                "crates/app/src/lib.rs": (
                    "#[cfg(all(test, unix))]\n"
                    "mod ext_tests;\n"
                    "#[cfg(all(test, not(windows)))]\n"
                    "mod inline_tests {\n"
                    "    pub fn inline_helper() {}\n"
                    "}\n"
                    "#[cfg(all(test, unix))]\n"
                    "pub fn fn_test_only() {}\n"
                    "#[cfg(all(not(test), unix))]\n"
                    "pub fn prod_unix() {}\n"
                ),
                "crates/app/src/ext_tests.rs": (
                    "pub fn ext_helper() {}\n"
                    "#[test]\n"
                    "fn runs() {}\n"
                ),
            })
            ws = gen.Workspace(gen.load_workspace(root))
        by_name = {fn.name: fn.test_scope for fn in ws.fns}
        self.assertTrue(by_name["ext_helper"])
        self.assertTrue(by_name["inline_helper"])
        self.assertTrue(by_name["fn_test_only"])
        self.assertFalse(by_name["prod_unix"])

    def test_load_workspace_skips_symlinks_and_writes_atomically(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_workspace(root, {
                "Cargo.toml": '[workspace]\nmembers = ["crates/app"]\n',
                "crates/app/Cargo.toml": '[package]\nname = "app"\n',
                "crates/app/src/main.rs": "fn main() {}\n",
                "crates/app/src/linked.rs": "pub fn ghost() {}\n",
            })
            orig_is_symlink = Path.is_symlink

            def patched_is_symlink(p: Path) -> bool:
                if p.name == "linked.rs":
                    return True
                return orig_is_symlink(p)

            with mock.patch.object(Path, "is_symlink", patched_is_symlink):
                crates = gen.load_workspace(root)
            rels = [sf.rel for c in crates for sf in c.files]
            self.assertEqual(rels, ["crates/app/src/main.rs"])

            # Verify atomic write via os.replace and cleanup on failure.
            out_dir = root / "out"
            target = out_dir / "ARCHITECTURE_MAP.md"
            replace_calls: list[tuple[Path, Path]] = []
            real_replace = os.replace

            def spy_replace(src, dst):
                replace_calls.append((Path(src), Path(dst)))
                return real_replace(src, dst)

            with mock.patch.object(os, "replace", side_effect=spy_replace):
                code, _ = run_main("--root", str(root), "--output", str(target))
            self.assertEqual(code, 0)
            self.assertEqual(len(replace_calls), 1)
            self.assertEqual(replace_calls[0][1], target)
            self.assertEqual(list(out_dir.iterdir()), [target])

            # Failed os.replace must clean up the temporary file and leave existing target intact.
            before = target.read_bytes()
            with mock.patch.object(os, "replace", side_effect=OSError("disk full")):
                with self.assertRaises(OSError):
                    run_main("--root", str(root), "--output", str(target))
            self.assertEqual(target.read_bytes(), before)
            self.assertEqual(list(out_dir.iterdir()), [target])

    def test_load_workspace_skips_symlinked_member_manifest_and_ancestors(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            write_workspace(root, {
                "Cargo.toml": (
                    '[workspace]\n'
                    'members = [\n'
                    '  "crates/good",\n'
                    '  "crates/sym_manifest",\n'
                    '  "crates/sym_crate",\n'
                    '  "crates/sym_group/nested_app",\n'
                    ']\n'
                ),
                "crates/good/Cargo.toml": '[package]\nname = "good"\n',
                "crates/good/src/lib.rs": "pub fn ok() {}\n",
                "crates/sym_manifest/Cargo.toml": '[package]\nname = "sym_manifest"\n',
                "crates/sym_manifest/src/lib.rs": "pub fn bad1() {}\n",
                "crates/sym_crate/Cargo.toml": '[package]\nname = "sym_crate"\n',
                "crates/sym_crate/src/lib.rs": "pub fn bad2() {}\n",
                "crates/sym_group/nested_app/Cargo.toml": '[package]\nname = "nested_app"\n',
                "crates/sym_group/nested_app/src/lib.rs": "pub fn bad3() {}\n",
            })
            orig_is_symlink = Path.is_symlink
            orig_read_text = Path.read_text
            read_paths: list[Path] = []

            def patched_is_symlink(p: Path) -> bool:
                if p == root / "crates" / "sym_manifest" / "Cargo.toml":
                    return True
                if p.name in ("sym_crate", "sym_group"):
                    return True
                return orig_is_symlink(p)

            def spy_read_text(p: Path, *args, **kwargs):
                read_paths.append(p)
                return orig_read_text(p, *args, **kwargs)

            with (
                mock.patch.object(Path, "is_symlink", patched_is_symlink),
                mock.patch.object(Path, "read_text", spy_read_text),
            ):
                crates = gen.load_workspace(root)

            self.assertEqual([c.name for c in crates], ["good"])
            self.assertEqual([sf.rel for c in crates for sf in c.files], ["crates/good/src/lib.rs"])
            for forbidden in ("sym_manifest", "sym_crate", "sym_group"):
                self.assertFalse(
                    any(forbidden in p.parts for p in read_paths),
                    f"Unexpected file read through symlinked component {forbidden}: {read_paths}",
                )


if __name__ == "__main__":
    unittest.main()
