"""Unit tests for tools/lint_hotpaths.py (pure Python stdlib)."""

from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import io
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lint_hotpaths
sys.path.pop(0)


class HotpathLinterTests(unittest.TestCase):
    def setUp(self) -> None:
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def write_crate_file(self, crate: str, rel_under_src: str, content: str) -> Path:
        path = self.root / "crates" / crate / "src" / rel_under_src
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def run_cli(self, *args: str) -> tuple[int, str, str]:
        out = io.StringIO()
        err = io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = lint_hotpaths.main(["--root", str(self.root), *args])
        return code, out.getvalue(), err.getvalue()

    def test_ignores_comments_doc_comments_and_nested_block_comments(self) -> None:
        self.write_crate_file(
            "elnath_sim",
            "comments.rs",
            """//! Module doc with std::fs::read("a") and x.unwrap()
/// Function doc with SystemTime::now() and HashMap::new()
pub fn clean(v: Option<u32>) -> u32 {
    // let _ = v.unwrap();
    /* block comment: v.expect("boom");
       /* nested block: std::collections::HashMap::new(); Instant::now(); */
       std::fs::read_to_string("cfg")
    */
    v.unwrap_or(0)
}
""",
        )
        code, out, err = self.run_cli("--strict", "--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(report["summary"]["total"], 0)

    def test_ignores_strings_raw_strings_and_chars_while_preserving_lifetimes(self) -> None:
        self.write_crate_file(
            "elnath_sim",
            "literals.rs",
            r'''
pub fn literals<'a>(r#type: &'a str, val: Option<&'a str>) -> &'a str {
    let _a = "foo.unwrap() and bar.expect(\"x\")";
    let _b = "escaped quote \" std::fs::read(p) SystemTime::now()";
    let _c = r"HashMap::new() and x.unwrap()";
    let _d = r#"multiline
        Instant::now()
        std::fs::read_to_string("a")
    "#;
    let _e = b"fs::read(p)";
    let _f = br#"foo.expect("bar")"#;
    let _g = c"x.unwrap()";
    let _h = cr#"y.unwrap()"#;
    let _ch1 = '\'';
    let _ch2 = '"';
    let _ch3 = b'"';
    let _ = r#type;
    val.unwrap()
}
''',
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(report["summary"]["total"], 1)
        finding = report["findings"][0]
        self.assertEqual(finding["rule"], "hotpath.unwrap")
        self.assertEqual(finding["line"], 18)

    def test_excludes_inline_cfg_test_items_and_keeps_cfg_not_test(self) -> None:
        self.write_crate_file(
            "elnath_sim",
            "cfg_test.rs",
            """
#[cfg(test)]
use std::collections::HashMap;

pub struct State {
    pub tick: u64,
    #[cfg(test)]
    pub probe: f32,
}

#[cfg(test)]
pub(crate) fn test_helper(v: Option<u32>) -> u32 {
    let _ = std::time::SystemTime::now();
    v.unwrap()
}

#[test]
fn standalone_test() {
    let _ = std::fs::read("x").unwrap();
}

#[cfg(all(test, unix))]
fn unix_test_only() {
    let _ = std::time::Instant::now();
}

#[cfg(not(test))]
pub fn runtime_only(v: Option<u32>) -> u32 {
    v.unwrap()
}

#[cfg(all(not(test), unix))]
pub fn runtime_unix(v: Option<u32>) -> u32 {
    v.expect("runtime unix")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inside_mod() {
        let _m: HashMap<u32, u32> = HashMap::new();
        let _ = std::fs::read_to_string("f").unwrap();
    }
}
""",
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        rules = [(f["rule"], f["line"]) for f in report["findings"]]
        self.assertEqual(
            rules,
            [
                ("hotpath.unwrap", 29),
                ("hotpath.expect", 34),
            ],
        )

    def test_excludes_outline_and_nested_cfg_test_modules_and_inner_attr(self) -> None:
        self.write_crate_file(
            "elnath_client",
            "feature.rs",
            """
#[cfg(test)]
#[path = "feature_tests.rs"]
mod tests;

#[cfg(test)]
mod inline_tests {
    mod sub_case;
}

pub fn safe() -> u32 { 1 }
""",
        )
        self.write_crate_file(
            "elnath_client",
            "feature_tests.rs",
            'pub fn t() { let _ = std::fs::read("x").unwrap(); }\n',
        )
        self.write_crate_file(
            "elnath_client",
            "feature/inline_tests/sub_case.rs",
            'pub fn t() { let _ = Some(1).expect("test"); }\n',
        )
        self.write_crate_file(
            "elnath_client",
            "inner_test.rs",
            '#! [cfg(test)]\npub fn t() { Some(1).unwrap(); }\n',
        )
        code, out, err = self.run_cli("--strict", "--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(report["files_scanned"], 1)
        self.assertEqual(report["files_skipped_test"], 3)
        self.assertEqual(report["summary"]["total"], 0)

    def test_detects_runtime_unwrap_and_expect_and_respects_crate_scope(self) -> None:
        for crate in ("elnath_net", "elnath_sim", "elnath_worldgen", "elnath_client"):
            self.write_crate_file(
                crate,
                "rt.rs",
                """
pub fn run(a: Option<u32>, b: Result<u32, ()>) -> u32 {
    let x = a.unwrap();
    let y = b.expect("bad");
    let z = a.unwrap_or(0) + a.unwrap_or_else(|| 1) + a.unwrap_or_default();
    x + y + z
}
""",
            )
        # elnath_core is excluded from RUNTIME_PANIC_CRATES per spec.
        self.write_crate_file(
            "elnath_core",
            "core_only.rs",
            "pub fn f(a: Option<u32>) -> u32 { a.unwrap() }\n",
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(report["summary"]["by_rule"], {"hotpath.expect": 4, "hotpath.unwrap": 4})
        self.assertNotIn("elnath_core", report["summary"]["by_crate"])

    def test_detects_determinism_hazards_in_core_sim_worldgen_only(self) -> None:
        self.write_crate_file(
            "elnath_sim",
            "hazards.rs",
            """
use std::collections::{HashMap, HashSet};
use std::time::{Instant, SystemTime};

pub struct SimState {
    pub weight: f32,
    pub table: HashMap<u32, u32>,
    pub visited: HashSet<u32>,
}

pub enum SimDelta {
    Step(f64),
}

pub fn tick(state: &SimState, extra: &HashSet<u32>, items: &[u32]) -> u64 {
    let _now = SystemTime::now();
    let _t0 = Instant::now();
    let mut local_set = HashSet::new();
    local_set.insert(1_u32);
    let _ok_membership = local_set.contains(&1);
    let mut sum = 0_u64;
    for k in &local_set {
        sum += u64::from(*k);
    }
    for k in extra.iter() {
        sum += u64::from(*k);
    }
    for k in state.visited.iter() {
        sum += u64::from(*k);
    }
    let _ = items.iter().count();
    sum
}

impl SimState {
    pub fn drain_visited(&mut self) -> usize {
        self.visited.iter().count()
    }
}

pub fn helper_math(a: f32, b: f64) -> f32 {
    a + (b as f32)
}
""",
        )
        # Non-deterministic crates (client/net) should not trigger determinism rules.
        self.write_crate_file(
            "elnath_client",
            "render.rs",
            """
use std::collections::{HashMap, HashSet};
use std::time::{Instant, SystemTime};
pub struct Frame { pub dt: f32, pub map: HashMap<u32, u32> }
pub fn draw() {
    let _ = SystemTime::now();
    let _ = Instant::now();
    let s: HashSet<u32> = HashSet::new();
    for _ in s.iter() {}
}
""",
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        by_rule = report["summary"]["by_rule"]
        self.assertEqual(by_rule.get("determinism.hashmap"), 2)
        self.assertEqual(by_rule.get("determinism.system_time"), 1)
        self.assertEqual(by_rule.get("determinism.instant_now"), 1)
        self.assertEqual(by_rule.get("determinism.float_in_sim_state"), 2)
        # local_set for-loop, extra.iter(), self.visited.iter()
        self.assertEqual(by_rule.get("determinism.hashset_iter"), 3)
        self.assertNotIn("elnath_client", report["summary"]["by_crate"])

    def test_hashset_local_name_does_not_collide_with_struct_field_iter(self) -> None:
        self.write_crate_file(
            "elnath_core",
            "dedup.rs",
            """
use std::collections::HashSet;
pub struct Recipe { pub inputs: Vec<u32> }
pub fn check(recipe: &Recipe) -> usize {
    let mut inputs = HashSet::new();
    inputs.insert(1_u32);
    let _ = inputs.contains(&1);
    recipe.inputs.iter().count()
}
""",
        )
        code, out, err = self.run_cli("--strict", "--json")
        self.assertEqual(code, 0, msg=out + err)
        self.assertEqual(json.loads(out)["summary"]["total"], 0)

    def test_detects_unbounded_fs_reads_and_allows_bounded_take(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "io_cases.rs",
            """
use std::fs::{self, File, read_to_string};
use std::io::{self, Read};
use std::path::Path;

const MAX_BYTES: u64 = 4096;

pub fn bad_std_read(p: &Path) -> io::Result<Vec<u8>> {
    std::fs::read(p)
}

pub fn bad_short_read(p: &Path) -> io::Result<String> {
    fs::read_to_string(p)
}

pub fn bad_imported_read(p: &Path) -> io::Result<String> {
    read_to_string(p)
}

pub fn bad_method_read(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    File::open(p)?.read_to_string(&mut s)?;
    Ok(s)
}

pub fn good_chained_take(p: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(p)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn good_bound_take(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    let mut limited = File::open(p)?.take(MAX_BYTES + 1);
    limited.read_to_string(&mut s)?;
    Ok(s)
}
""",
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(report["summary"]["by_rule"], {"io.unbounded_fs_read": 4})
        lines = [f["line"] for f in report["findings"]]
        self.assertEqual(lines, [9, 13, 17, 22])

    def test_baseline_ratchet_mode_pass_shift_regress_and_improve(self) -> None:
        target = self.write_crate_file(
            "elnath_sim",
            "debt.rs",
            """
pub fn a(v: Option<u32>) -> u32 {
    v.unwrap()
}
pub fn b(v: Option<u32>) -> u32 {
    v.expect("debt")
}
""",
        )
        baseline_path = self.root / "baseline.json"

        # 1. Generate baseline and verify exact pass.
        code, _, err = self.run_cli("--write-baseline", str(baseline_path))
        self.assertEqual(code, 0, msg=err)
        code, out, _ = self.run_cli("--baseline", str(baseline_path), "--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(report["baseline"]["status"], "pass")
        self.assertEqual(report["baseline"]["regression_count"], 0)

        # 2. Shift lines with comments: baseline still passes.
        target.write_text("// shifted line 1\n// shifted line 2\n" + target.read_text(encoding="utf-8"), encoding="utf-8")
        code, out, _ = self.run_cli("--baseline", str(baseline_path), "--strict", "--json")
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(out)["baseline"]["status"], "pass")

        # 3. Introduce a new regression: fails with exit 1.
        target.write_text(
            target.read_text(encoding="utf-8") + "\npub fn c(v: Option<u32>) -> u32 { v.unwrap() }\n",
            encoding="utf-8",
        )
        code, out, _ = self.run_cli("--baseline", str(baseline_path), "--json")
        self.assertEqual(code, 1)
        report = json.loads(out)
        self.assertEqual(report["baseline"]["status"], "regressed")
        self.assertEqual(report["baseline"]["regression_count"], 1)
        self.assertEqual(report["baseline"]["regressions"][0]["rule"], "hotpath.unwrap")
        self.assertEqual(report["baseline"]["regressions"][0]["delta"], 1)

        # 4. Pay down debt below baseline: exits 0 normally, exits 1 with --strict (ratchet reminder).
        target.write_text("pub fn a(v: Option<u32>) -> u32 { v.unwrap_or(0) }\n", encoding="utf-8")
        code, out, _ = self.run_cli("--baseline", str(baseline_path), "--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(report["baseline"]["status"], "ratchet_available")
        self.assertEqual(report["baseline"]["resolved_count"], 2)

        code_strict, _, _ = self.run_cli("--baseline", str(baseline_path), "--strict", "--json")
        self.assertEqual(code_strict, 1)

    def test_baseline_accepts_full_json_report_and_rejects_invalid_baseline(self) -> None:
        self.write_crate_file(
            "elnath_worldgen",
            "gen.rs",
            "pub fn f(v: Option<u32>) -> u32 { v.unwrap() }\n",
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        full_report = self.root / "full_report.json"
        full_report.write_text(out, encoding="utf-8")

        code2, out2, _ = self.run_cli("--baseline", str(full_report), "--json")
        self.assertEqual(code2, 0)
        self.assertEqual(json.loads(out2)["baseline"]["status"], "pass")

        bad_baseline = self.root / "bad.json"
        bad_baseline.write_text('{"counts": {"a.rs": {"hotpath.unwrap": -1}}}', encoding="utf-8")
        code3, _, err3 = self.run_cli("--baseline", str(bad_baseline))
        self.assertEqual(code3, 2)
        self.assertIn("Invalid baseline count", err3)

        missing = self.root / "does_not_exist.json"
        code4, _, err4 = self.run_cli("--baseline", str(missing))
        self.assertEqual(code4, 2)
        self.assertIn("lint_hotpaths error", err4)

    def test_strict_flag_without_baseline_and_cp1252_stdout(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "日本語.rs",
            "pub fn f(v: Option<u32>) -> u32 { v.unwrap() }\n",
        )
        raw = io.BytesIO()
        cp1252_out = io.TextIOWrapper(raw, encoding="cp1252", errors="strict")
        err_buf = io.StringIO()
        with redirect_stdout(cp1252_out), redirect_stderr(err_buf):
            code = lint_hotpaths.main(["--root", str(self.root), "--strict"])
        cp1252_out.flush()
        self.assertEqual(code, 1)
        text = raw.getvalue().decode("cp1252")
        self.assertIn("hotpath.unwrap", text)

    def test_cfg_test_if_else_and_struct_init_field_and_tuple_struct_float(self) -> None:
        self.write_crate_file(
            "elnath_core",
            "misc.rs",
            """
pub struct Meters(pub f64);
pub struct Flags {
    pub count: u32,
    #[cfg(test)]
    pub misses: u32,
}
pub fn build(cond: bool) -> Flags {
    #[cfg(test)]
    if cond {
        let _ = std::time::SystemTime::now();
    } else {
        let _ = std::time::Instant::now();
    }
    Flags {
        count: 1,
        #[cfg(test)]
        misses: std::time::Instant::now().elapsed().as_secs() as u32,
    }
}
""",
        )
        code, out, _ = self.run_cli("--json")
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(
            report["summary"]["by_rule"],
            {"determinism.float_in_sim_state": 1},
        )
        self.assertEqual(report["findings"][0]["line"], 2)

    def test_standalone_file_path_runs_all_rule_groups(self) -> None:
        standalone = self.root / "scratch.rs"
        standalone.write_text(
            """
use std::collections::HashSet;
pub fn f(v: Option<u32>) {
    let _ = v.unwrap();
    let _ = std::time::SystemTime::now();
    let _ = std::fs::read("x");
    for _ in HashSet::from([1_u32]).iter() {}
}
""",
            encoding="utf-8",
        )
        code, out, _ = self.run_cli("--json", str(standalone))
        self.assertEqual(code, 0)
        report = json.loads(out)
        self.assertEqual(
            set(report["summary"]["by_rule"]),
            {
                "hotpath.unwrap",
                "determinism.system_time",
                "io.unbounded_fs_read",
                "determinism.hashset_iter",
            },
        )
        self.assertIsNone(report["findings"][0]["crate"])

    def test_cfg_test_angle_operators_do_not_hide_following_runtime_code(self) -> None:
        cases = [
            (
                "const_shift.rs",
                """
#[cfg(test)]
const M: u32 = 1 << 4;

pub fn runtime(v: Option<u32>) -> u32 {
    v.unwrap()
}
""",
                6,
            ),
            (
                "static_lt.rs",
                """
#[cfg(test)]
static B: bool = 1 < 2;

pub fn runtime(v: Option<u32>) -> u32 {
    v.unwrap()
}
""",
                6,
            ),
            (
                "let_lt.rs",
                """
pub fn runtime(v: Option<u32>) -> u32 {
    #[cfg(test)]
    let x = 1 < 2;
    v.unwrap()
}
""",
                5,
            ),
            (
                "if_lt.rs",
                """
pub fn runtime(n: u32, v: Option<u32>) -> u32 {
    #[cfg(test)]
    if n < 2 {}
    v.unwrap()
}
""",
                5,
            ),
            (
                "while_match_for_lt.rs",
                """
pub fn runtime(mut n: u32, v: Option<u32>) -> u32 {
    #[cfg(test)]
    while n < 2 {
        n += 1;
    }
    #[cfg(test)]
    match n < 2 {
        true => {}
        false => {}
    }
    #[cfg(test)]
    for _ in 0..n {}
    #[cfg(test)]
    const MASK: Option<u32> = if 1 < 2 { Some(1 << 3) } else { None };
    v.unwrap()
}
""",
                16,
            ),
        ]
        for filename, source, expected_line in cases:
            with self.subTest(filename=filename):
                path = self.write_crate_file("elnath_sim", filename, source)
                code, out, err = self.run_cli("--json", str(path))
                self.assertEqual(code, 0, msg=out + err)
                report = json.loads(out)
                self.assertEqual(report["summary"]["total"], 1, msg=out)
                finding = report["findings"][0]
                self.assertEqual(finding["rule"], "hotpath.unwrap")
                self.assertEqual(finding["line"], expected_line)

    def test_inner_cfg_test_in_inline_module_skips_only_that_module(self) -> None:
        self.write_crate_file(
            "elnath_client",
            "feature.rs",
            """
mod t {
    #![cfg(test)]
    mod sub_helper;
    fn helper(v: Option<u32>) -> u32 {
        v.unwrap()
    }
}

pub fn runtime(v: Option<u32>) -> u32 {
    v.unwrap()
}
""",
        )
        self.write_crate_file(
            "elnath_client",
            "feature/t/sub_helper.rs",
            "pub fn helper() { Some(1).unwrap(); }\n",
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(report["files_scanned"], 1)
        self.assertEqual(report["files_skipped_test"], 1)
        self.assertEqual(report["summary"]["total"], 1)
        finding = report["findings"][0]
        self.assertEqual(finding["file"], "crates/elnath_client/src/feature.rs")
        self.assertEqual(finding["rule"], "hotpath.unwrap")
        self.assertEqual(finding["line"], 11)

    def test_outline_cfg_test_mod_in_non_root_file_does_not_skip_sibling(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "feature.rs",
            """
#[cfg(test)]
mod helpers;

pub fn safe() -> u32 { 1 }
""",
        )
        self.write_crate_file(
            "elnath_net",
            "feature/helpers.rs",
            "pub fn test_only() { Some(1).unwrap(); }\n",
        )
        # Sibling src/helpers.rs is a runtime module, NOT feature::helpers!
        self.write_crate_file(
            "elnath_net",
            "helpers.rs",
            "pub fn runtime_sibling(v: Option<u32>) -> u32 { v.unwrap() }\n",
        )
        # Root files (lib.rs / main.rs / mod.rs) DO resolve sibling modules.
        self.write_crate_file(
            "elnath_net",
            "lib.rs",
            """
#[cfg(test)]
mod root_tests;
pub mod feature;
pub mod helpers;
pub mod sub;
""",
        )
        self.write_crate_file(
            "elnath_net",
            "root_tests.rs",
            "pub fn t() { Some(1).unwrap(); }\n",
        )
        self.write_crate_file(
            "elnath_net",
            "sub/mod.rs",
            "#[cfg(test)]\nmod sub_tests;\npub fn ok() -> u32 { 2 }\n",
        )
        self.write_crate_file(
            "elnath_net",
            "sub/sub_tests.rs",
            "pub fn t() { Some(1).unwrap(); }\n",
        )

        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(report["files_scanned"], 4)
        self.assertEqual(report["files_skipped_test"], 3)
        self.assertEqual(report["summary"]["total"], 1)
        finding = report["findings"][0]
        self.assertEqual(finding["file"], "crates/elnath_net/src/helpers.rs")
        self.assertEqual(finding["rule"], "hotpath.unwrap")

    def test_bounded_read_tracking_is_block_scoped_and_ignores_option_take(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "scoped_io.rs",
            """
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const MAX_BYTES: u64 = 4096;

pub fn safe_fn(p: &Path, cond: bool) -> io::Result<String> {
    let mut s = String::new();
    let mut reader = File::open(p)?.take(MAX_BYTES + 1);
    if cond {
        reader.read_to_string(&mut s)?;
    }
    Ok(s)
}

pub fn unsafe_other_fn_redecl(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    let mut reader = File::open(p)?;
    reader.read_to_string(&mut s)?;
    Ok(s)
}

pub fn unsafe_other_fn_param(reader: &mut File) -> io::Result<String> {
    let mut s = String::new();
    reader.read_to_string(&mut s)?;
    Ok(s)
}

pub fn unsafe_after_inner_block(p: &Path) -> io::Result<String> {
    {
        let mut inner = File::open(p)?.take(MAX_BYTES + 1);
        let mut tmp = String::new();
        inner.read_to_string(&mut tmp)?;
    }
    let mut s = String::new();
    let mut inner = File::open(p)?;
    inner.read_to_string(&mut s)?;
    Ok(s)
}

pub fn unsafe_shadowed_in_same_block(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    let mut f = File::open(p)?.take(MAX_BYTES + 1);
    f.read_to_string(&mut s)?;
    let mut f = File::open(p)?;
    f.read_to_string(&mut s)?;
    Ok(s)
}

pub fn unsafe_option_take_bound(opt: &mut Option<File>) -> io::Result<String> {
    let mut s = String::new();
    if let Some(mut f) = opt.take() {
        f.read_to_string(&mut s)?;
    }
    let mut f2 = opt.take().ok_or_else(|| io::Error::other("missing"))?;
    f2.read_to_string(&mut s)?;
    Ok(s)
}

pub fn unsafe_option_take_chained(opt: &mut Option<File>) -> io::Result<String> {
    let mut s = String::new();
    opt.take().ok_or_else(|| io::Error::other("missing"))?.read_to_string(&mut s)?;
    Ok(s)
}
""",
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        io_lines = [
            f["line"]
            for f in report["findings"]
            if f["rule"] == "io.unbounded_fs_read"
        ]
        self.assertEqual(io_lines, [20, 26, 38, 47, 54, 57, 63])

    def test_baseline_and_write_baseline_same_path_rejected_without_overwrite(self) -> None:
        target = self.write_crate_file(
            "elnath_sim",
            "reg.rs",
            "pub fn a(v: Option<u32>) -> u32 { v.unwrap() }\n",
        )
        baseline_path = self.root / "baseline.json"
        code, _, err = self.run_cli("--write-baseline", str(baseline_path))
        self.assertEqual(code, 0, msg=err)
        original_baseline = baseline_path.read_text(encoding="utf-8")

        # Introduce a regression and pass the same file to both flags.
        target.write_text(
            "pub fn a(v: Option<u32>) -> u32 { v.unwrap() }\n"
            "pub fn b(v: Option<u32>) -> u32 { v.unwrap() }\n",
            encoding="utf-8",
        )
        code_same, _, err_same = self.run_cli(
            "--baseline", str(baseline_path), "--write-baseline", str(baseline_path)
        )
        self.assertEqual(code_same, 2)
        self.assertIn("same file", err_same)
        self.assertEqual(baseline_path.read_text(encoding="utf-8"), original_baseline)

        # Confirm the preserved baseline still catches the regression.
        code_check, out_check, _ = self.run_cli(
            "--baseline", str(baseline_path), "--json"
        )
        self.assertEqual(code_check, 1)
        self.assertEqual(json.loads(out_check)["baseline"]["regression_count"], 1)

        # Distinct paths read --baseline first, report regression (exit 1), and write the new file.
        new_baseline = self.root / "next_baseline.json"
        code_diff, out_diff, _ = self.run_cli(
            "--baseline",
            str(baseline_path),
            "--write-baseline",
            str(new_baseline),
            "--json",
        )
        self.assertEqual(code_diff, 1)
        self.assertEqual(json.loads(out_diff)["baseline"]["regression_count"], 1)
        self.assertTrue(new_baseline.is_file())

    def test_detects_unwrap_unchecked_unwrap_err_and_panic_macros(self) -> None:
        self.write_crate_file(
            "elnath_sim",
            "panics.rs",
            """
pub fn bad(a: Option<u32>, b: Result<u32, &'static str>, cond: bool) -> u32 {
    // panic!("commented out") and a.unwrap_unchecked()
    let _s = "todo!() unreachable!() b.unwrap_err()";
    if cond {
        panic!("boom");
    }
    if !cond {
        todo!("later");
    }
    let _ = unimplemented!();
    let _ = std::panic!("std");
    let _ = core::unreachable!();
    let _e = b.unwrap_err();
    unsafe { a.unwrap_unchecked() }
}

#[cfg(test)]
fn in_test(a: Option<u32>, b: Result<u32, ()>) {
    let _ = unsafe { a.unwrap_unchecked() };
    let _ = b.unwrap_err();
    panic!("allowed in tests");
}
""",
        )
        # elnath_core is outside RUNTIME_PANIC_CRATES.
        self.write_crate_file(
            "elnath_core",
            "core_panic.rs",
            'pub fn f(a: Option<u32>) -> u32 { if a.is_none() { panic!("core"); } unsafe { a.unwrap_unchecked() } }\n',
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(
            report["summary"]["by_rule"],
            {
                "hotpath.panic_macro": 5,
                "hotpath.unwrap_err": 1,
                "hotpath.unwrap_unchecked": 1,
            },
        )
        self.assertNotIn("elnath_core", report["summary"]["by_crate"])

    def test_detects_non_std_hashmap_and_hashset_crates(self) -> None:
        self.write_crate_file(
            "elnath_sim",
            "maps.rs",
            """
use ahash::{AHashMap, AHashSet};
use bevy::utils::HashMap as BevyMap;
use fxhash::{FxHashMap, FxHashSet};
use hashbrown::{HashMap as HbMap, HashSet as HbSet};
use rustc_hash::FxHashMap as RhMap;

pub fn check() -> usize {
    let _m1: bevy::utils::HashMap<u32, u32> = Default::default();
    let _m2: hashbrown::HashMap<u32, u32> = Default::default();
    let _m3: ahash::AHashMap<u32, u32> = Default::default();
    let _m4: fxhash::FxHashMap<u32, u32> = Default::default();
    let _m5: rustc_hash::FxHashMap<u32, u32> = Default::default();
    let s1: ahash::AHashSet<u32> = Default::default();
    let s2: fxhash::FxHashSet<u32> = Default::default();
    let s3: hashbrown::HashSet<u32> = Default::default();
    s1.iter().count() + s2.iter().count() + s3.iter().count()
}
""",
        )
        # Non-deterministic crates should ignore all map variants.
        self.write_crate_file(
            "elnath_client",
            "client_maps.rs",
            """
pub fn ok() {
    let _m1: bevy::utils::HashMap<u32, u32> = Default::default();
    let _m2: ahash::AHashMap<u32, u32> = Default::default();
    let _m3: fxhash::FxHashMap<u32, u32> = Default::default();
}
""",
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(report["summary"]["by_rule"].get("determinism.hashmap"), 10)
        self.assertEqual(report["summary"]["by_rule"].get("determinism.hashset_iter"), 3)
        self.assertNotIn("elnath_client", report["summary"]["by_crate"])

    def test_detects_aliased_fs_read_imports_outside_braces(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "aliased_fs.rs",
            """
use std::fs::read as read_file;
use fs::read_to_string as load_text;
use std::fs::read as _;
use std::io;
use std::path::Path;

pub fn bad_one(p: &Path) -> io::Result<Vec<u8>> {
    read_file(p)
}

pub fn bad_two(p: &Path) -> io::Result<String> {
    load_text(p)
}
""",
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        self.assertEqual(report["summary"]["by_rule"], {"io.unbounded_fs_read": 2})
        self.assertEqual([f["line"] for f in report["findings"]], [9, 13])

    def test_rejects_unbounded_take_max_and_unrelated_take_in_expression(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "take_edge_cases.rs",
            """
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

const MAX_BYTES: u64 = 4096;

pub fn bad_u64_max(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(u64::MAX).read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_usize_max_bound(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    let mut r = File::open(p)?.take(usize::MAX as u64);
    r.read_to_string(&mut s)?;
    Ok(s)
}

pub fn bad_hex_max(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(0xFFFF_FFFF_FFFF_FFFF).read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_unrelated_take_in_let(paths: &[&Path]) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    let mut f = File::open(paths.iter().take(1).next().ok_or_else(|| io::Error::other("none"))?)?;
    f.read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_unrelated_take_in_chain(paths: &[&Path]) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(paths.iter().take(1).next().ok_or_else(|| io::Error::other("none"))?)?.read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_unrelated_take_sibling_arg(xs: &[u8], file: &mut File) -> io::Result<usize> {
    let mut b = Vec::new();
    let _ = (xs.iter().take(4).count(), file.read_to_end(&mut b)?);
    Ok(b.len())
}

pub fn good_wrapped_and_and_then(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    let mut f = File::open(p)?;
    (&mut f).take(MAX_BYTES + 1).read_to_string(&mut s)?;
    let mut r = BufReader::new(File::open(p)?.take(MAX_BYTES + 1));
    r.read_to_string(&mut s)?;
    File::open(p).and_then(|file| file.take((MAX_BYTES + 1) as u64).read_to_string(&mut s))?;
    Ok(s)
}
""",
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        io_lines = [f["line"] for f in report["findings"] if f["rule"] == "io.unbounded_fs_read"]
        self.assertEqual(io_lines, [10, 17, 23, 30, 36, 42])

    def test_discover_rust_files_skips_symlinks(self) -> None:
        real_file = self.write_crate_file(
            "elnath_sim",
            "real.rs",
            "pub fn ok() -> u32 { 1 }\n",
        )
        fake_link = self.write_crate_file(
            "elnath_sim",
            "linked.rs",
            "pub fn bad(v: Option<u32>) -> u32 { v.unwrap() }\n",
        )
        outside = self.root / "outside.rs"
        outside.write_text("pub fn bad(v: Option<u32>) -> u32 { v.unwrap() }\n", encoding="utf-8")

        # Deterministic symlink check (runs on every OS regardless of symlink privileges).
        orig_is_symlink = Path.is_symlink

        def patched_is_symlink(p: Path) -> bool:
            if p.name == "linked.rs":
                return True
            return orig_is_symlink(p)

        with mock.patch.object(Path, "is_symlink", patched_is_symlink):
            found = lint_hotpaths.discover_rust_files([], self.root)
            self.assertEqual([p.resolve() for p in found], [real_file.resolve()])
            found_explicit = lint_hotpaths.discover_rust_files([fake_link, real_file], self.root)
            self.assertEqual([p.resolve() for p in found_explicit], [real_file.resolve()])

        # Also exercise a real OS symlink when the host allows creating one.
        os_link = self.root / "crates" / "elnath_sim" / "src" / "os_symlink.rs"
        try:
            os.symlink(outside, os_link)
        except OSError:
            return
        found_os = lint_hotpaths.discover_rust_files([], self.root)
        self.assertNotIn(os_link.resolve(), [p.resolve() for p in found_os])
        self.assertNotIn("os_symlink.rs", [p.name for p in found_os])

    def test_unbounded_take_whitespace_colon_suffixes_and_trailing_comma(self) -> None:
        self.write_crate_file(
            "elnath_net",
            "take_syntax_variants.rs",
            """
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub fn bad_spaced_u64_max(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(u64 :: MAX).read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_spaced_usize_max_comma(p: &Path) -> io::Result<String> {
    let mut s = String::new();
    let mut r = File::open(p)?.take(usize :: MAX as u64,);
    r.read_to_string(&mut s)?;
    Ok(s)
}

pub fn bad_decimal_suffix_trailing_comma(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(18446744073709551615u64,).read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_hex_suffix_trailing_comma(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(0xFFFF_FFFF_FFFF_FFFF_u64 , ).read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_u64_max_value(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(u64::max_value()).read_to_end(&mut b)?;
    Ok(b)
}

pub fn bad_spaced_max_value_comma(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(u64 :: max_value ( ),).read_to_end(&mut b)?;
    Ok(b)
}

pub fn good_bounded_suffix_trailing_comma(p: &Path) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    File::open(p)?.take(4096u64,).read_to_end(&mut b)?;
    Ok(b)
}
""",
        )
        code, out, err = self.run_cli("--json")
        self.assertEqual(code, 0, msg=out + err)
        report = json.loads(out)
        io_lines = [f["line"] for f in report["findings"] if f["rule"] == "io.unbounded_fs_read"]
        self.assertEqual(io_lines, [8, 15, 21, 27, 33, 39])

    def test_discover_rust_files_skips_symlinked_ancestors_on_explicit_paths(self) -> None:
        real_file = self.write_crate_file(
            "elnath_sim",
            "real.rs",
            "pub fn ok() -> u32 { 1 }\n",
        )
        nested_file = self.write_crate_file(
            "elnath_sim",
            "sym_parent/sub/leaf.rs",
            "pub fn bad(v: Option<u32>) -> u32 { v.unwrap() }\n",
        )
        nested_dir = nested_file.parent

        orig_is_symlink = Path.is_symlink

        def patched_is_symlink(p: Path) -> bool:
            if p.name == "sym_parent":
                return True
            return orig_is_symlink(p)

        with mock.patch.object(Path, "is_symlink", patched_is_symlink):
            found_explicit_file = lint_hotpaths.discover_rust_files([nested_file, real_file], self.root)
            self.assertEqual([p.resolve() for p in found_explicit_file], [real_file.resolve()])

            found_explicit_dir = lint_hotpaths.discover_rust_files([nested_dir, real_file], self.root)
            self.assertEqual([p.resolve() for p in found_explicit_dir], [real_file.resolve()])

        # Also exercise a real OS symlinked ancestor directory when permitted by the host.
        outside_dir = self.root / "outside_dir"
        outside_dir.mkdir()
        (outside_dir / "escaped.rs").write_text(
            "pub fn bad(v: Option<u32>) -> u32 { v.unwrap() }\n",
            encoding="utf-8",
        )
        sym_dir = self.root / "crates" / "elnath_sim" / "src" / "os_sym_dir"
        try:
            os.symlink(outside_dir, sym_dir, target_is_directory=True)
        except OSError:
            return
        found_os_explicit = lint_hotpaths.discover_rust_files([sym_dir / "escaped.rs", real_file], self.root)
        self.assertEqual([p.resolve() for p in found_os_explicit], [real_file.resolve()])


if __name__ == "__main__":
    unittest.main()
