"""Unit and repository tests for tools/audit_shaders.py."""

from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

TOOLS_DIR = Path(__file__).resolve().parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import audit_shaders  # noqa: E402


def _run_cli(*args: str) -> tuple[int, str, str]:
    out = io.StringIO()
    err = io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        code = audit_shaders.main(list(args))
    return code, out.getvalue(), err.getvalue()


class RepoShadersTest(unittest.TestCase):
    def test_real_repo_shaders_pass_cleanly(self) -> None:
        report = audit_shaders.audit_paths([], strict=True)
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["error_count"], 0)
        self.assertEqual(report["warning_count"], 0)
        self.assertGreaterEqual(report["shader_count"], 9)

        by_name = {Path(s["path"]).name: s for s in report["shaders"]}
        for expected in (
            "forward.wesl",
            "gleam.wgsl",
            "impostor.wesl",
            "lantern.wgsl",
            "mask.wesl",
            "masonry.wesl",
            "mist.wgsl",
            "silk.wesl",
            "world.wgsl",
        ):
            self.assertIn(expected, by_name)
            self.assertEqual(by_name[expected]["status"], "pass")
            self.assertEqual(by_name[expected]["findings"], [])

        # Verify summary counts reflect actual shader contents.
        self.assertEqual(by_name["silk.wesl"]["binding_count"], 9)
        self.assertGreater(by_name["silk.wesl"]["texture_sample_count"], 0)
        self.assertIn("PREPASS_PIPELINE", by_name["silk.wesl"]["feature_guards"])
        self.assertEqual(by_name["forward.wesl"]["binding_count"], 3)
        self.assertIn("SCREEN_SPACE_AMBIENT_OCCLUSION", by_name["forward.wesl"]["feature_guards"])
        self.assertEqual(by_name["masonry.wesl"]["binding_count"], 2)
        self.assertEqual(by_name["impostor.wesl"]["binding_count"], 4)
        self.assertEqual(by_name["impostor.wesl"]["texture_sample_count"], 4)

    def test_cli_json_and_text_on_repo(self) -> None:
        code, stdout, stderr = _run_cli("--json")
        self.assertEqual(code, 0, stderr)
        self.assertEqual(stderr, "")
        payload = json.loads(stdout)
        self.assertEqual(payload["status"], "pass")
        self.assertEqual(payload["error_count"], 0)
        self.assertEqual(payload["warning_count"], 0)
        self.assertIn("totals", payload)
        self.assertGreater(payload["totals"]["loc"], 1000)

        code_text, stdout_text, stderr_text = _run_cli("--strict")
        self.assertEqual(code_text, 0, stderr_text)
        self.assertIn("SUMMARY status=pass", stdout_text)


class DiscardUniformityHazardTest(unittest.TestCase):
    def test_detects_texture_sample_and_derivatives_after_discard(self) -> None:
        for call in (
            "textureSample(sheet, brush, uv)",
            "dpdx(uv.x)",
            "dpdy(uv.y)",
            "fwidth(uv.x)",
        ):
            src = f"""
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {{
                if uv.x < 0.5 {{
                    discard;
                }}
                let v = {call};
                return vec4<f32>(0.0);
            }}
            """
            report = audit_shaders.audit_shader_source(src, "hazard.wgsl")
            self.assertEqual(report["status"], "fail", call)
            rules = [f["rule"] for f in report["findings"]]
            self.assertEqual(rules, ["discard-uniformity"], call)
            self.assertIn("line 5", report["findings"][0]["message"])

    def test_allows_sampling_before_discard_and_explicit_lod_after_discard(self) -> None:
        src = """
        @fragment
        fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
            let a = textureSample(sheet, brush, uv).a;
            let dx = dpdx(uv.x);
            if a < 0.5 {
                discard;
            }
            let b = textureSampleLevel(sheet, brush, uv, 0.0);
            let c = textureLoad(sheet, vec2<i32>(0, 0), 0);
            return b + c + vec4<f32>(dx);
        }
        """
        report = audit_shaders.audit_shader_source(src, "safe.wgsl")
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["findings"], [])

    def test_allows_discard_in_separate_function_or_mutually_exclusive_if(self) -> None:
        src = """
        fn maybe_cut(a: f32) {
            if a < 0.5 {
                discard;
            }
        }
        @fragment
        fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
            @if(ALPHA_CUTOUT)
            if uv.x < 0.5 {
                discard;
            }
            @else
            let color = textureSample(sheet, brush, uv);
            // discard; inside comment must be ignored
            /* /* discard; */ nested block comment */
            return vec4<f32>(1.0);
        }
        """
        report = audit_shaders.audit_shader_source(src, "separate.wesl")
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["findings"], [])

    def test_detects_loop_back_edge_discard_uniformity_hazards(self) -> None:
        cases = {
            "for_body": """
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
                var acc = vec4<f32>(0.0);
                for (var i = 0; i < 4; i++) {
                    acc += textureSample(sheet, brush, uv);
                    if acc.a < 0.1 {
                        discard;
                    }
                }
                return acc;
            }
            """,
            "while_body": """
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
                var i = 0;
                while (i < 4) {
                    let dx = dpdx(uv.x);
                    if dx < 0.0 {
                        discard;
                    }
                    i += 1;
                }
                return vec4<f32>(1.0);
            }
            """,
            "loop_continuing": """
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
                loop {
                    let fw = fwidth(uv.x);
                    continuing {
                        if fw > 1.0 {
                            discard;
                        }
                        break if true;
                    }
                }
                return vec4<f32>(1.0);
            }
            """,
            "nested_loop": """
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
                for (var i = 0; i < 2; i++) {
                    let c = textureSample(sheet, brush, uv);
                    for (var j = 0; j < 2; j++) {
                        if c.a < 0.1 {
                            discard;
                        }
                    }
                }
                return vec4<f32>(1.0);
            }
            """,
        }
        for label, src in cases.items():
            with self.subTest(case=label):
                report = audit_shaders.audit_shader_source(src, f"{label}.wgsl")
                self.assertEqual(report["status"], "fail", report)
                self.assertEqual(report["error_count"], 1, report)
                self.assertEqual(report["findings"][0]["rule"], "discard-uniformity")
                self.assertIn("loop back-edge", report["findings"][0]["message"])

    def test_loop_discard_respects_for_init_mutual_exclusion_and_dedup(self) -> None:
        safe_for_init = """
        @fragment
        fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
            for (var x = textureSample(sheet, brush, uv).r; x < 1.0; x += 0.25) {
                if x < 0.5 {
                    discard;
                }
            }
            return vec4<f32>(1.0);
        }
        """
        r_init = audit_shaders.audit_shader_source(safe_for_init, "for_init_ok.wgsl")
        self.assertEqual(r_init["status"], "pass", r_init)
        self.assertEqual(r_init["findings"], [])

        safe_exclusive = """
        @fragment
        fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
            for (var i = 0; i < 4; i++) {
                @if(SAMPLE_PATH)
                let c = textureSample(sheet, brush, uv);
                @else
                discard;
            }
            return vec4<f32>(1.0);
        }
        """
        r_excl = audit_shaders.audit_shader_source(safe_exclusive, "loop_excl_ok.wesl")
        self.assertEqual(r_excl["status"], "pass", r_excl)
        self.assertEqual(r_excl["findings"], [])

        forward_in_loop = """
        @fragment
        fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
            for (var i = 0; i < 4; i++) {
                if uv.x < 0.5 {
                    discard;
                }
                let c = textureSample(sheet, brush, uv);
            }
            return vec4<f32>(1.0);
        }
        """
        r_fwd = audit_shaders.audit_shader_source(forward_in_loop, "loop_fwd.wgsl")
        self.assertEqual(r_fwd["status"], "fail", r_fwd)
        self.assertEqual(r_fwd["error_count"], 1, r_fwd)
        self.assertEqual(r_fwd["findings"][0]["rule"], "discard-uniformity")

    def test_loop_unconditional_top_level_exits_avoid_false_positives(self) -> None:
        safe_cases = {
            "loop_top_break": """
            @fragment
            fn frag(x: f32) -> @location(0) vec4<f32> {
                loop {
                    let c = dpdx(x);
                    if c < 0.0 {
                        discard;
                    }
                    break;
                }
                return vec4<f32>(1.0);
            }
            """,
            "loop_top_return": """
            @fragment
            fn frag(x: f32) -> @location(0) vec4<f32> {
                loop {
                    let c = dpdx(x);
                    if c < 0.0 {
                        discard;
                    }
                    return vec4<f32>(c);
                }
            }
            """,
            "for_top_break": """
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
                for (var i = 0; i < 4; i++) {
                    let c = textureSample(sheet, brush, uv);
                    if c.a < 0.5 {
                        discard;
                    }
                    break;
                }
                return vec4<f32>(1.0);
            }
            """,
        }
        for label, src in safe_cases.items():
            with self.subTest(safe=label):
                report = audit_shaders.audit_shader_source(src, f"{label}.wgsl")
                self.assertEqual(report["status"], "pass", report)
                self.assertEqual(report["findings"], [])

        hazard_cases = {
            "continue_reaches_back_edge": """
            @fragment
            fn frag(x: f32) -> @location(0) vec4<f32> {
                loop {
                    let c = dpdx(x);
                    if c < 0.0 {
                        discard;
                        continue;
                    }
                    break;
                }
                return vec4<f32>(1.0);
            }
            """,
            "conditional_break_still_loops": """
            @fragment
            fn frag(x: f32, done: bool) -> @location(0) vec4<f32> {
                loop {
                    let c = dpdx(x);
                    if c < 0.0 {
                        discard;
                    }
                    if done {
                        break;
                    }
                }
                return vec4<f32>(1.0);
            }
            """,
            "inner_break_does_not_exit_outer_loop": """
            @fragment
            fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {
                for (var i = 0; i < 2; i++) {
                    let c = textureSample(sheet, brush, uv);
                    loop {
                        if c.a < 0.1 {
                            discard;
                        }
                        break;
                    }
                }
                return vec4<f32>(1.0);
            }
            """,
            "wesl_guarded_break_still_loops_when_flag_false": """
            @fragment
            fn frag(x: f32) -> @location(0) vec4<f32> {
                loop {
                    let c = dpdx(x);
                    if c < 0.0 {
                        discard;
                    }
                    @if(ONE_SHOT)
                    break;
                }
                return vec4<f32>(1.0);
            }
            """,
        }
        for label, src in hazard_cases.items():
            with self.subTest(hazard=label):
                report = audit_shaders.audit_shader_source(src, f"{label}.wesl")
                self.assertEqual(report["status"], "fail", report)
                self.assertEqual(report["error_count"], 1, report)
                self.assertEqual(report["findings"][0]["rule"], "discard-uniformity")
                self.assertIn("loop back-edge", report["findings"][0]["message"])

    def test_strip_comments_preserves_offsets_and_nested_blocks(self) -> None:
        samples = [
            "",
            "let a = 1.0;",
            "let a = x / y;",
            "let a = x /",
            "let a = 1; // comment\nlet b = 2; /// doc",
            "/* outer /* inner */ still comment */let ok = 1;",
            "/*/",
            "/*/**/*/let ok = 1;",
            "/*/*/ */let unclosed = 1;",
            "a /* line1\nline2\n*/ b",
        ]
        for sample in samples:
            with self.subTest(sample=sample):
                stripped = audit_shaders.strip_comments(sample)
                self.assertEqual(len(stripped), len(sample))
                self.assertEqual(
                    [idx for idx, ch in enumerate(stripped) if ch == "\n"],
                    [idx for idx, ch in enumerate(sample) if ch == "\n"],
                )
        self.assertEqual(
            audit_shaders.strip_comments("a /* outer /* inner */ x */ b // tail\nc / d").strip(),
            "a                           b        \nc / d",
        )
        self.assertEqual(audit_shaders.strip_comments("/*/*/ */let unclosed = 1;").strip(), "")


class PrepassImportGuardTest(unittest.TestCase):
    def test_detects_unguarded_ssao_and_contact_shadows_imports(self) -> None:
        src = """
        import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
        import bevy_pbr::render::mesh_view_bindings::contact_shadows_settings;
        """
        report = audit_shaders.audit_shader_source(src, "unguarded.wesl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 2)
        self.assertTrue(all(f["rule"] == "prepass-import-guard" for f in report["findings"]))

    def test_detects_missing_not_prepass_pipeline_in_dual_pipeline_shader(self) -> None:
        src = """
        @if(PREPASS_PIPELINE)
        import bevy_pbr::prepass::io::Vertex;
        @if(SCREEN_SPACE_AMBIENT_OCCLUSION)
        import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
        @if(CONTACT_SHADOWS && DEPTH_PREPASS)
        import bevy_pbr::render::mesh_view_bindings::{contact_shadows_settings, depth_prepass_texture};
        """
        report = audit_shaders.audit_shader_source(src, "dual.wesl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 2)
        for finding in report["findings"]:
            self.assertEqual(finding["rule"], "prepass-import-guard")
            self.assertIn("!PREPASS_PIPELINE", finding["message"])

    def test_detects_disjunction_that_does_not_guarantee_not_prepass(self) -> None:
        src = """
        @if(PREPASS_PIPELINE)
        import bevy_pbr::prepass::io::Vertex;
        @if(SCREEN_SPACE_AMBIENT_OCCLUSION || !PREPASS_PIPELINE)
        import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
        """
        report = audit_shaders.audit_shader_source(src, "weak_or.wesl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 1)

    def test_allows_properly_guarded_dual_pipeline_and_forward_only_imports(self) -> None:
        dual = """
        @if(PREPASS_PIPELINE)
        import bevy_pbr::prepass::io::Vertex;
        @if(SCREEN_SPACE_AMBIENT_OCCLUSION && !PREPASS_PIPELINE)
        import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
        @if(CONTACT_SHADOWS && DEPTH_PREPASS && !PREPASS_PIPELINE)
        import bevy_pbr::render::mesh_view_bindings::contact_shadows_settings;
        """
        self.assertEqual(audit_shaders.audit_shader_source(dual, "ok_dual.wesl")["status"], "pass")

        forward_only = """
        @if(SCREEN_SPACE_AMBIENT_OCCLUSION)
        import bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
        @if(CONTACT_SHADOWS && DEPTH_PREPASS)
        import bevy_pbr::render::mesh_view_bindings::contact_shadows_settings;
        """
        self.assertEqual(
            audit_shaders.audit_shader_source(forward_only, "ok_fwd.wesl")["status"],
            "pass",
        )

    def test_warns_contact_shadows_without_depth_prepass_and_fails_strict(self) -> None:
        src = """
        @if(CONTACT_SHADOWS)
        import bevy_pbr::render::mesh_view_bindings::contact_shadows_settings;
        """
        normal = audit_shaders.audit_shader_source(src, "warn.wesl", strict=False)
        strict = audit_shaders.audit_shader_source(src, "warn.wesl", strict=True)
        self.assertEqual(normal["status"], "warn")
        self.assertEqual(normal["error_count"], 0)
        self.assertEqual(normal["warning_count"], 1)
        self.assertEqual(strict["status"], "fail")


class SmoothstepConstantOrderTest(unittest.TestCase):
    def test_detects_reversed_equal_negative_const_and_vector_smoothstep(self) -> None:
        src = """
        const HIGH: f32 = 0.8;
        const LOW: f32 = 0.2;
        fn f(x: f32, uv: vec2<f32>) -> f32 {
            let a = smoothstep(0.9, 0.1, x);
            let b = smoothstep(0.5, 0.5, x);
            let c = smoothstep(-0.2, -0.5, x);
            let d = smoothstep(1.0 - 0.1, 0.3 + 0.2, x);
            let e = smoothstep(HIGH, LOW, x);
            let v = smoothstep(vec2<f32>(0.1, 0.9), vec2<f32>(0.5, 0.4), uv);
            return a + b + c + d + e + v.x;
        }
        """
        report = audit_shaders.audit_shader_source(src, "bad_smooth.wgsl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 6)
        self.assertTrue(all(f["rule"] == "smoothstep-constant-order" for f in report["findings"]))

    def test_allows_valid_constants_dynamic_expressions_and_ambiguous_conditional_consts(self) -> None:
        src = """
        @if(STYLE_A)
        const EDGE: f32 = 0.2;
        @else
        const EDGE: f32 = 0.8;
        fn ok(x: f32, edge: f32, uv: vec2<f32>) -> f32 {
            let a = smoothstep(-0.45, 0.48, x);
            let b = smoothstep(-edge, edge, x);
            let c = smoothstep(EDGE, 0.5, x);
            let d = smoothstep(vec2<f32>(0.1, 0.2), vec2<f32>(0.5, 0.8), uv);
            // smoothstep(1.0, 0.0, x) in comment must be ignored
            return a + b + c + d.x;
        }
        """
        report = audit_shaders.audit_shader_source(src, "good_smooth.wesl")
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["findings"], [])

    def test_warns_identical_non_constant_edges(self) -> None:
        src = """
        fn bad_same(x: f32, edge: f32) -> f32 {
            return smoothstep(edge, edge, x);
        }
        """
        normal = audit_shaders.audit_shader_source(src, "same.wgsl", strict=False)
        strict = audit_shaders.audit_shader_source(src, "same.wgsl", strict=True)
        self.assertEqual(normal["status"], "warn")
        self.assertEqual(normal["warning_count"], 1)
        self.assertEqual(strict["status"], "fail")

    def test_detects_trailing_comma_single_and_multiline_smoothstep(self) -> None:
        src = """
        fn trailing(x: f32, uv: vec2<f32>) -> f32 {
            let single = smoothstep(1.0, 0.0, x,);
            let multi = smoothstep(
                0.8,
                0.2,
                x,
            );
            let vec_bad = smoothstep(vec2<f32>(0.9, 0.1,), vec2<f32>(0.5, 0.4,), uv,);
            let ok = smoothstep(0.0, 1.0, x,);
            let malformed_double = smoothstep(1.0, 0.0, x,,);
            return single + multi + vec_bad.x + ok + malformed_double;
        }
        """
        report = audit_shaders.audit_shader_source(src, "trailing.wgsl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 3)
        self.assertTrue(all(f["rule"] == "smoothstep-constant-order" for f in report["findings"]))

    def test_lexical_const_scoping_and_shadowing_prevent_false_positives(self) -> None:
        # Parameter shadowing module-level const
        param_shadow = """
        const E = 0.8;
        fn f(E: f32, x: f32) -> f32 {
            return smoothstep(E, 0.5, x);
        }
        """
        report_param = audit_shaders.audit_shader_source(param_shadow, "param_shadow.wgsl")
        self.assertEqual(report_param["status"], "pass")
        self.assertEqual(report_param["findings"], [])

        # Function-local const in `a` must not leak into `b`
        no_leak = """
        fn a(x: f32) -> f32 {
            const e = 0.9;
            return smoothstep(0.1, e, x);
        }
        fn b(e: f32, x: f32) -> f32 {
            return smoothstep(e, 0.5, x);
        }
        fn c(x: f32) -> f32 {
            var e: f32 = 0.1;
            return smoothstep(e, 0.5, x);
        }
        """
        report_no_leak = audit_shaders.audit_shader_source(no_leak, "no_leak.wgsl")
        self.assertEqual(report_no_leak["status"], "pass")
        self.assertEqual(report_no_leak["findings"], [])

        # Shadowing by let, var, for-init, and inner const; unshadowed outer still caught
        block_shadow = """
        const E: f32 = 0.8;
        fn f(x: f32) -> f32 {
            {
                let E = x;
                let ok1 = smoothstep(E, 0.5, x);
            }
            {
                var E: f32 = 0.1;
                let ok2 = smoothstep(E, 0.5, x);
            }
            {
                const E = 0.2;
                let ok3 = smoothstep(E, 0.5, x);
            }
            for (var E: f32 = 0.0; E < 0.4; E += 0.1) {
                let ok4 = smoothstep(E, 0.5, x);
            }
            // Local const hazard inside this function must still be caught,
            // and outer module const E=0.8 must still be caught after inner blocks.
            const LOCAL_HIGH = 0.9;
            let bad_local = smoothstep(LOCAL_HIGH, 0.5, x);
            let bad_module = smoothstep(E, 0.5, x);
            return bad_local + bad_module;
        }
        """
        report_blocks = audit_shaders.audit_shader_source(block_shadow, "block_shadow.wgsl")
        self.assertEqual(report_blocks["status"], "fail")
        self.assertEqual(report_blocks["error_count"], 2)
        self.assertTrue(
            all(f["rule"] == "smoothstep-constant-order" for f in report_blocks["findings"])
        )

    def test_integer_division_truncates_toward_zero_vs_float_division(self) -> None:
        safe_src = """
        const INT_A: i32 = 1;
        const INT_B: i32 = 2;
        fn safe(x: f32) -> f32 {
            let a = smoothstep(1 / 2, 0.4, x);
            let b = smoothstep(INT_A / INT_B, 0.4, x);
            let c = smoothstep(-3 / 2, -0.5, x);
            return a + b + c;
        }
        """
        safe_report = audit_shaders.audit_shader_source(safe_src, "int_div_ok.wgsl")
        self.assertEqual(safe_report["status"], "pass")
        self.assertEqual(safe_report["findings"], [])

        bad_src = """
        const FLT_A: f32 = 1;
        const FLT_B: f32 = 2;
        fn bad(x: f32) -> f32 {
            let a = smoothstep(3 / 2, 1.0, x);
            let b = smoothstep(-1 / 2, -0.2, x);
            let c = smoothstep(1.0 / 2.0, 0.4, x);
            let d = smoothstep(1.0 / 2, 0.4, x);
            let e = smoothstep(1f / 2f, 0.4, x);
            let f = smoothstep(FLT_A / FLT_B, 0.4, x);
            return a + b + c + d + e + f;
        }
        """
        bad_report = audit_shaders.audit_shader_source(bad_src, "int_div_bad.wgsl")
        self.assertEqual(bad_report["status"], "fail")
        self.assertEqual(bad_report["error_count"], 6)
        self.assertTrue(
            all(f["rule"] == "smoothstep-constant-order" for f in bad_report["findings"])
        )


class DuplicateBindingTest(unittest.TestCase):
    def test_detects_unconditional_and_overlapping_conditional_duplicates(self) -> None:
        src = """
        @group(0) @binding(1) var a: texture_2d<f32>;
        @binding(1u) @group(0) var b: texture_2d<f32>;

        @if(FEATURE_A)
        @group(constants::MATERIAL_BIND_GROUP) @binding(5) var<storage, read> s1: array<u32>;
        @if(FEATURE_B)
        @group(constants::MATERIAL_BIND_GROUP) @binding(5) var<storage, read> s2: array<u32>;
        """
        report = audit_shaders.audit_shader_source(src, "dup.wesl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 2)
        self.assertTrue(all(f["rule"] == "duplicate-binding" for f in report["findings"]))

    def test_allows_mutually_exclusive_if_elif_else_and_different_groups(self) -> None:
        src = """
        @group(0) @binding(0) var u0: texture_2d<f32>;
        @group(1) @binding(0) var u1: texture_2d<f32>;

        @if(MODE_A)
        @group(2) @binding(1) var m_a: texture_2d<f32>;
        @elif(MODE_B)
        @group(2) @binding(1) var m_b: texture_2d<f32>;
        @else
        @group(2) @binding(1) var m_c: texture_2d<f32>;

        @if(SKINNED) {
            @if(MORPH_TARGETS) {
                @group(2) @binding(2) var<storage, read> skinned_morph: array<f32>;
            }
        }
        @if(!SKINNED) {
            @group(2) @binding(2) var<storage, read> rigid_buf: array<f32>;
        }
        """
        report = audit_shaders.audit_shader_source(src, "exclusive.wesl")
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["findings"], [])
        self.assertEqual(report["binding_count"], 7)

    def test_resolves_module_const_in_group_attribute(self) -> None:
        dup_src = """
        const MAT_GROUP: u32 = 2u;
        const BASE_GROUP = 1;
        @group(MAT_GROUP) @binding(0) var a: texture_2d<f32>;
        @group(2) @binding(0) var b: texture_2d<f32>;
        @group(BASE_GROUP + 1) @binding(1) var c: texture_2d<f32>;
        @group(2u) @binding(1) var d: texture_2d<f32>;
        """
        report = audit_shaders.audit_shader_source(dup_src, "group_const_dup.wesl")
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 2)
        self.assertTrue(all(f["rule"] == "duplicate-binding" for f in report["findings"]))

        ok_src = """
        const MAT_GROUP: u32 = 2u;
        fn helper() {
            const OTHER_GROUP: u32 = 2u;
        }
        @group(MAT_GROUP) @binding(0) var a: texture_2d<f32>;
        @group(3) @binding(0) var b: texture_2d<f32>;
        @group(OTHER_GROUP) @binding(0) var c: texture_2d<f32>;
        """
        ok_report = audit_shaders.audit_shader_source(ok_src, "group_const_ok.wesl")
        self.assertEqual(ok_report["status"], "pass")
        self.assertEqual(ok_report["findings"], [])

    def test_many_variable_if_elif_else_siblings_are_mutually_exclusive(self) -> None:
        vars_and = " && ".join(f"FLAG_{i}" for i in range(1, 15))
        vars_or = " || ".join(f"OPT_{i}" for i in range(1, 15))
        src = f"""
        @if({vars_and})
        @group(0) @binding(1) var a1: texture_2d<f32>;
        @else
        @group(0) @binding(1) var a2: texture_2d<f32>;

        @if({vars_or})
        @group(0) @binding(2) var b1: texture_2d<f32>;
        @elif(EXTRA_1 && EXTRA_2)
        @group(0) @binding(2) var b2: texture_2d<f32>;
        @else
        @group(0) @binding(2) var b3: texture_2d<f32>;

        @fragment
        fn frag(uv: vec2<f32>) -> @location(0) vec4<f32> {{
            @if({vars_and})
            if uv.x < 0.5 {{
                discard;
            }}
            @else
            let color = textureSample(a2, s, uv);
            return vec4<f32>(1.0);
        }}
        """
        report = audit_shaders.audit_shader_source(src, "many_vars_ok.wesl")
        self.assertEqual(report["status"], "pass")
        self.assertEqual(report["findings"], [])

        overlap_src = f"""
        @if({vars_and})
        @group(0) @binding(3) var c1: texture_2d<f32>;
        @if(UNRELATED_15)
        @group(0) @binding(3) var c2: texture_2d<f32>;
        """
        overlap_report = audit_shaders.audit_shader_source(overlap_src, "many_vars_dup.wesl")
        self.assertEqual(overlap_report["status"], "fail")
        self.assertEqual(overlap_report["error_count"], 1)
        self.assertEqual(overlap_report["findings"][0]["rule"], "duplicate-binding")


class CliBehaviorTest(unittest.TestCase):
    def test_cli_reports_failure_json_and_strict_mode_on_temp_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bad = root / "bad.wesl"
            bad.write_text(
                "fn f(x: f32) -> f32 { return smoothstep(2.0, 1.0, x); }\n",
                encoding="utf-8",
            )
            code, stdout, stderr = _run_cli("--json", str(root))
            self.assertEqual(code, 1, stderr)
            data = json.loads(stdout)
            self.assertEqual(data["status"], "fail")
            self.assertEqual(data["error_count"], 1)
            self.assertEqual(data["shaders"][0]["findings"][0]["rule"], "smoothstep-constant-order")

            warn_file = root / "warn.wgsl"
            warn_file.write_text(
                "fn g(x: f32, e: f32) -> f32 { return smoothstep(e, e, x); }\n",
                encoding="utf-8",
            )
            code_warn, _, _ = _run_cli(str(warn_file))
            self.assertEqual(code_warn, 0)
            code_strict, _, _ = _run_cli("--strict", str(warn_file))
            self.assertEqual(code_strict, 1)

    def test_cli_returns_exit_2_for_missing_or_empty_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            missing = Path(tmp) / "does_not_exist.wgsl"
            code, _, stderr = _run_cli(str(missing))
            self.assertEqual(code, 2)
            self.assertIn("does not exist", stderr)

            code_empty, _, stderr_empty = _run_cli(tmp)
            self.assertEqual(code_empty, 2)
            self.assertIn("no .wgsl or .wesl", stderr_empty)

    def test_discovers_shaders_recursively_in_subdirectories(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "top.wgsl").write_text(
                "fn ok(x: f32) -> f32 { return smoothstep(0.0, 1.0, x); }\n",
                encoding="utf-8",
            )
            nested_dir = root / "sub" / "nested"
            nested_dir.mkdir(parents=True)
            (nested_dir / "deep_bad.wesl").write_text(
                "fn bad(x: f32) -> f32 { return smoothstep(1.0, 0.0, x); }\n",
                encoding="utf-8",
            )
            code, stdout, stderr = _run_cli("--json", str(root))
            self.assertEqual(code, 1, stderr)
            data = json.loads(stdout)
            self.assertEqual(data["shader_count"], 2)
            self.assertEqual(data["error_count"], 1)
            paths = [s["path"] for s in data["shaders"]]
            self.assertEqual(paths, sorted(paths))
            self.assertTrue(any(p.endswith("sub/nested/deep_bad.wesl") for p in paths))

    def test_pathological_nesting_and_recursion_error_exit_2_cleanly(self) -> None:
        depth = 400
        cases = {
            "deep_blocks.wgsl": "fn f() {" + "{" * depth + "}" * depth + "}\n",
            "deep_if.wesl": "@if(" + "(" * depth + "A" + ")" * depth + ")\nfn f() {}\n",
            "deep_expr.wgsl": (
                "fn f(x: f32) -> f32 { return smoothstep("
                + "(" * depth + "1.0" + ")" * depth + ", 0.0, x); }\n"
            ),
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, content in cases.items():
                path = root / name
                path.write_text(content, encoding="utf-8")
                code, stdout, stderr = _run_cli(str(path))
                self.assertEqual(code, 2, f"{name}: stderr={stderr!r}")
                self.assertEqual(stdout, "")
                self.assertIn("shader audit failed:", stderr)
                self.assertNotIn("Traceback", stderr)

        # Also confirm an unexpected RecursionError exits 2 cleanly.
        orig = audit_shaders.audit_paths
        try:
            def _raise_recursion(*_a: object, **_kw: object) -> dict[str, object]:
                raise RecursionError("synthetic recursion overflow")

            audit_shaders.audit_paths = _raise_recursion  # type: ignore[assignment]
            code, stdout, stderr = _run_cli()
            self.assertEqual(code, 2)
            self.assertEqual(stdout, "")
            self.assertIn("shader audit failed:", stderr)
            self.assertIn("synthetic recursion overflow", stderr)
        finally:
            audit_shaders.audit_paths = orig  # type: ignore[assignment]


class MathDomainAndUniformBindingTest(unittest.TestCase):
    def test_min_requires_both_operands_nonnegative_in_both_orders(self) -> None:
        bad_src = """
        fn bad(x: f32) -> f32 {
            let y1 = min(abs(x), -2.0);
            let y2 = min(-2.0, abs(x));
            let a = sqrt(y1);
            let b = sqrt(y2);
            let c = sqrt(min(abs(x), -2.0));
            let d = sqrt(min(-2.0, abs(x)));
            let e = sqrt(min(abs(x), x));
            return a + b + c + d + e;
        }
        """
        report = audit_shaders.audit_shader_source(bad_src, "bad_min.wgsl", strict=True)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 5)
        self.assertTrue(all(f["rule"] == "math-domain-hazard" for f in report["findings"]))

        ok_src = """
        fn ok(x: f32) -> f32 {
            let y1 = min(abs(x), 1.0);
            let y2 = min(1.0, abs(x));
            let y3 = min(abs(x), 2.0);
            let a = sqrt(y1);
            let b = sqrt(y2);
            let c = sqrt(y3);
            let d = sqrt(1.0 - y1);
            return a + b + c + d;
        }
        """
        ok_report = audit_shaders.audit_shader_source(ok_src, "ok_min.wgsl", strict=True)
        self.assertEqual(ok_report["status"], "pass")
        self.assertEqual(ok_report["findings"], [])

    def test_nonnegative_product_is_accepted_and_signed_product_is_rejected(self) -> None:
        ok_src = """
        fn ok(x: f32, y: f32) -> f32 {
            let a = sqrt(max(0.0, x) * 2.0);
            let b = sqrt(2.0 * max(0.0, x));
            let c = sqrt(abs(x - y) * saturate(y) * 3.0);
            let d = sqrt((1.0 - saturate(x)) * max(0.0, y));
            return a + b + c + d;
        }
        """
        ok_report = audit_shaders.audit_shader_source(ok_src, "ok_mul.wgsl", strict=True)
        self.assertEqual(ok_report["status"], "pass")
        self.assertEqual(ok_report["findings"], [])

        bad_src = """
        fn bad(x: f32, y: f32) -> f32 {
            let a = sqrt(max(0.0, x) * -2.0);
            let b = sqrt(max(0.0, x) * y);
            let c = sqrt(max(0.0, x) * 2.0 - 1.0);
            return a + b + c;
        }
        """
        bad_report = audit_shaders.audit_shader_source(bad_src, "bad_mul.wgsl", strict=True)
        self.assertEqual(bad_report["status"], "fail")
        self.assertEqual(bad_report["error_count"], 3)
        self.assertTrue(all(f["rule"] == "math-domain-hazard" for f in bad_report["findings"]))

    def test_non_struct_uniform_host_shareability_validation(self) -> None:
        bad_src = """
        struct InnerBad {
            flag: bool,
        }
        @group(0) @binding(0) var<uniform> data: bool;
        @group(0) @binding(1) var<uniform> mask: vec4<bool>;
        @group(0) @binding(2) var<uniform> flags: array<bool, 4>;
        @group(0) @binding(3) var<uniform> counter: atomic<u32>;
        @group(0) @binding(4) var<uniform> nested: array<InnerBad, 2>;
        """
        report = audit_shaders.audit_shader_source(bad_src, "bad_uniform_types.wgsl", strict=True)
        self.assertEqual(report["status"], "fail")
        self.assertEqual(report["error_count"], 5)
        self.assertTrue(
            all(f["rule"] == "binding-uniform-consistency" for f in report["findings"])
        )

        ok_src = """
        @group(0) @binding(0) var<uniform> data: vec4<f32>;
        @group(0) @binding(1) var<uniform> arr: array<vec4<f32>, 4>;
        """
        ok_report = audit_shaders.audit_shader_source(ok_src, "ok_uniform_types.wgsl", strict=True)
        self.assertEqual(ok_report["status"], "pass")
        self.assertEqual(ok_report["findings"], [])

    def test_math_domain_tracks_local_consts_and_invalidates_shadowed_module_consts(self) -> None:
        bad_src = """
        const X: f32 = 1.0;
        const EXP: f32 = 2.0;
        fn f(u: f32) -> f32 {
            var acc = 0.0;
            {
                let X = u;
                acc += sqrt(X);
            }
            {
                var X: f32 = 1.0;
                acc += pow(X, 2.0);
            }
            for (var X: f32 = 1.0; X > -2.0; X -= 1.0) {
                acc += sqrt(X);
            }
            {
                const X: f32 = -0.5;
                acc += sqrt(X);
            }
            {
                const EXP: f32 = -1.0;
                acc += pow(max(u, 0.0), EXP);
            }
            const GOOD: f32 = 4.0;
            acc += sqrt(GOOD - 1.0);
            acc += sqrt(X);
            return acc;
        }
        """
        report = audit_shaders.audit_shader_source(bad_src, "shadow_math.wgsl", strict=True)
        self.assertEqual(report["status"], "fail", report)
        self.assertEqual(report["error_count"], 5, report)
        self.assertTrue(
            all(f["rule"] == "math-domain-hazard" for f in report["findings"]),
            report,
        )

    def test_conditional_let_redeclarations_invalidate_math_bounds(self) -> None:
        cases = {
            "local_const_then_if_let": """
            fn f(u: f32) -> f32 {
                const X: f32 = -1.0;
                @if(A)
                let X = saturate(u);
                return sqrt(X);
            }
            """,
            "module_const_then_if_let": """
            const X: f32 = -1.0;
            fn f(u: f32) -> f32 {
                @if(A)
                let X = saturate(u);
                return sqrt(X);
            }
            """,
            "if_unsafe_else_safe_let": """
            fn f(u: f32) -> f32 {
                @if(A)
                let x = u;
                @else
                let x = saturate(u);
                return sqrt(x);
            }
            """,
            "if_safe_else_unsafe_let": """
            fn f(u: f32) -> f32 {
                @if(A)
                let x = saturate(u);
                @else
                let x = u;
                return sqrt(x);
            }
            """,
        }
        for label, src in cases.items():
            with self.subTest(case=label):
                report = audit_shaders.audit_shader_source(src, f"{label}.wesl", strict=True)
                self.assertEqual(report["status"], "fail", report)
                self.assertEqual(report["error_count"], 1, report)
                self.assertEqual(report["findings"][0]["rule"], "math-domain-hazard")

    def test_inverse_sqrt_log_and_log2_require_strictly_positive_domain(self) -> None:
        bad_src = """
        fn helper_bad(d2: f32) -> f32 {
            return inverseSqrt(d2);
        }
        fn caller_mixed(x: f32) -> f32 {
            return helper_bad(max(x, 0.001)) + helper_bad(x);
        }
        fn bad(x: f32) -> f32 {
            let a = inverseSqrt(x);
            let b = log(x);
            let c = log2(x);
            let d = inverseSqrt(max(x, 0.0));
            let e = log(saturate(x));
            let f = log2(abs(x));
            if x < 0.0 {
                return 0.0;
            }
            let g = inverseSqrt(x);
            return a + b + c + d + e + f + g;
        }
        """
        bad_report = audit_shaders.audit_shader_source(bad_src, "bad_pos_math.wgsl", strict=True)
        self.assertEqual(bad_report["status"], "fail", bad_report)
        self.assertEqual(bad_report["error_count"], 8, bad_report)
        self.assertTrue(
            all(f["rule"] == "math-domain-hazard" for f in bad_report["findings"]),
            bad_report,
        )

        ok_src = """
        const EPS: f32 = 1e-5;
        fn helper_ok(d2: f32) -> f32 {
            return inverseSqrt(d2);
        }
        fn ok(x: f32, v: vec3<f32>) -> f32 {
            let len_sq = dot(v, v);
            let max_off = 0.5;
            let a = inverseSqrt(max(len_sq, 1e-6));
            let b = log(x * x + 0.25);
            let c = log2(1.0 + len_sq / (max_off * max_off));
            let d = log(clamp(x, 0.01, 4.0));
            let e = helper_ok(max(len_sq, 0.001));
            if len_sq <= EPS * EPS || x <= 0.0 {
                return 0.0;
            }
            let f = inverseSqrt(len_sq) + log2(x);
            return a + b + c + d + e + f;
        }
        """
        ok_report = audit_shaders.audit_shader_source(ok_src, "ok_pos_math.wgsl", strict=True)
        self.assertEqual(ok_report["status"], "pass", ok_report)
        self.assertEqual(ok_report["findings"], [])

    def test_storage_host_shareability_rejects_bool_and_ptr_allows_atomic(self) -> None:
        bad_src = """
        struct BadStorage {
            flag: bool,
        }
        struct OuterBad {
            nested: array<BadStorage, 2>,
        }
        struct BadPtr {
            p: ptr<storage, u32>,
        }
        @group(0) @binding(0) var<storage, read> s0: BadStorage;
        @group(0) @binding(1) var<storage, read> s1: OuterBad;
        @group(0) @binding(2) var<storage, read> s2: BadPtr;
        @group(0) @binding(3) var<storage, read> s3: array<bool>;
        @group(0) @binding(4) var<storage, read> s4: ptr<storage, u32>;
        """
        bad_report = audit_shaders.audit_shader_source(bad_src, "bad_storage.wgsl", strict=True)
        self.assertEqual(bad_report["status"], "fail", bad_report)
        self.assertEqual(bad_report["error_count"], 5, bad_report)
        self.assertTrue(
            all(f["rule"] == "binding-uniform-consistency" for f in bad_report["findings"]),
            bad_report,
        )

        ok_src = """
        struct GoodStorage {
            counter: atomic<u32>,
            values: array<vec4<f32>>,
        }
        @group(0) @binding(0) var<storage, read_write> probes: array<atomic<u32>>;
        @group(0) @binding(1) var<storage, read_write> buf: GoodStorage;
        """
        ok_report = audit_shaders.audit_shader_source(ok_src, "ok_storage.wgsl", strict=True)
        self.assertEqual(ok_report["status"], "pass", ok_report)
        self.assertEqual(ok_report["findings"], [])

    def test_symlinks_size_cap_and_disable_abbrev(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            good = root / "good.wgsl"
            good.write_text(
                "fn ok(x: f32) -> f32 { return smoothstep(0.0, 1.0, x); }\n",
                encoding="utf-8",
            )
            linked = root / "linked_bad.wgsl"
            outside = root.parent / f"{root.name}_outside_bad.wgsl"
            outside.write_text(
                "fn bad(x: f32) -> f32 { return smoothstep(1.0, 0.0, x); }\n",
                encoding="utf-8",
            )
            self.addCleanup(lambda: outside.unlink(missing_ok=True))

            symlink_ok = True
            try:
                linked.symlink_to(outside)
            except OSError:
                symlink_ok = False

            if symlink_ok:
                # Directory scan skips symlinked shader files; explicit symlink path fails.
                rep = audit_shaders.audit_paths([root], strict=True)
                self.assertEqual(rep["status"], "pass")
                self.assertEqual(rep["shader_count"], 1)
                code_sym, _, err_sym = _run_cli(str(linked))
                self.assertEqual(code_sym, 2)
                self.assertIn("symlink", err_sym)

            # Deterministic symlink test via mock for non-elevated Windows hosts.
            fake_sym = root / "mock_sym.wgsl"
            fake_sym.write_text(
                "fn bad(x: f32) -> f32 { return smoothstep(1.0, 0.0, x); }\n",
                encoding="utf-8",
            )
            orig_is_symlink = Path.is_symlink

            def fake_is_symlink(p: Path) -> bool:
                try:
                    return orig_is_symlink(p) or p.resolve() == fake_sym.resolve()
                except OSError:
                    return False

            with mock.patch.object(Path, "is_symlink", fake_is_symlink):
                rep_m = audit_shaders.audit_paths([root], strict=True)
                self.assertEqual(rep_m["status"], "pass")
                self.assertEqual(rep_m["shader_count"], 1)
                code_m, _, err_m = _run_cli(str(fake_sym))
                self.assertEqual(code_m, 2)
                self.assertIn("symlink", err_m)

            fake_sym.unlink()

            # File size cap enforcement.
            with self.assertRaises(ValueError) as cm:
                audit_shaders.audit_paths([good], max_bytes=16)
            self.assertIn("exceeds 16 bytes", str(cm.exception))

            with mock.patch.object(audit_shaders, "MAX_SHADER_BYTES", 16):
                code_big, _, err_big = _run_cli(str(good))
                self.assertEqual(code_big, 2)
                self.assertIn("shader audit failed:", err_big)

            # `allow_abbrev=False` rejects abbreviated `--str` for `--strict`.
            with self.assertRaises(SystemExit) as abbr_cm:
                _run_cli("--str", str(good))
            self.assertEqual(abbr_cm.exception.code, 2)

    def test_early_exit_guard_bounds_do_not_survive_mutations(self) -> None:
        bad_cases = {
            "if_block_reassignment": """
            fn bad(x: f32, c: bool) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                if c {
                    y = -1.0;
                }
                return sqrt(y);
            }
            """,
            "postfix_decrement": """
            fn bad(x: f32) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                y--;
                return sqrt(y);
            }
            """,
            "loop_mutation": """
            fn bad(x: f32) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                loop {
                    y = -1.0;
                    break;
                }
                return sqrt(y);
            }
            """,
            "bare_block_mutation": """
            fn bad(x: f32) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                {
                    y = -1.0;
                }
                return sqrt(y);
            }
            """,
            "address_taken_call": """
            fn clobber(p: ptr<function, f32>) {
                *p = -1.0;
            }
            fn bad(x: f32) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                clobber(&y);
                return sqrt(y);
            }
            """,
            "address_taken_let_ptr": """
            fn bad(x: f32) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                let p = &y;
                *p = -1.0;
                return sqrt(y);
            }
            """,
            "for_backedge_mutation": """
            fn bad(x: f32) -> f32 {
                var y: f32 = x;
                if y <= 0.0 {
                    return 0.0;
                }
                var acc: f32 = 0.0;
                for (var i: i32 = 0; i < 2; i++) {
                    acc += sqrt(y);
                    y = -1.0;
                }
                return acc;
            }
            """,
            "let_nested_if_mutation_invalid_wgsl": """
            fn bad(x: f32, c: bool) -> f32 {
                let y = saturate(x);
                if c {
                    y = -1.0;
                }
                return sqrt(y);
            }
            """,
            "let_decrement_invalid_wgsl": """
            fn bad(x: f32) -> f32 {
                let y = saturate(x);
                y--;
                return sqrt(y);
            }
            """,
            "param_loop_and_addr_mutation_invalid_wgsl": """
            fn clobber(p: ptr<function, f32>) { *p = -1.0; }
            fn bad(y: f32) -> f32 {
                if y <= 0.0 {
                    return 0.0;
                }
                {
                    clobber(&y);
                }
                return sqrt(y);
            }
            """,
        }
        for label, src in bad_cases.items():
            with self.subTest(case=label):
                rep = audit_shaders.audit_shader_source(src, f"{label}.wgsl", strict=True)
                self.assertEqual(rep["status"], "fail", rep)
                self.assertGreaterEqual(rep["error_count"], 1, rep)
                self.assertTrue(
                    all(f["rule"] == "math-domain-hazard" for f in rep["findings"]),
                    rep,
                )

    def test_wgsl_type_aliases_resolved_for_host_shareability_and_cycles(self) -> None:
        prompt_src = """
        alias Flag = bool;
        @group(0) @binding(0) var<storage, read> flags: array<Flag>;
        """
        prompt_rep = audit_shaders.audit_shader_source(prompt_src, "alias_flag.wgsl", strict=True)
        self.assertEqual(prompt_rep["status"], "fail", prompt_rep)
        self.assertEqual(prompt_rep["error_count"], 1, prompt_rep)
        self.assertEqual(prompt_rep["findings"][0]["rule"], "binding-uniform-consistency")
        self.assertIn("bool", prompt_rep["findings"][0]["message"])

        chained_bad_src = """
        alias RawFlag = bool;
        alias Flag2 = RawFlag;
        alias StoragePtr = ptr<storage, u32>;
        alias UniformCounter = atomic<u32>;
        alias DynamicVecs = array<vec4<f32>>;
        struct InnerBad {
            f: Flag2,
        }
        alias InnerAlias = InnerBad;
        struct OuterBad {
            items: array<InnerAlias, 2>,
        }
        @group(0) @binding(0) var<storage, read> s_struct: OuterBad;
        @group(0) @binding(1) var<storage, read> s_ptr: StoragePtr;
        @group(0) @binding(2) var<uniform> u_atom: UniformCounter;
        @group(0) @binding(3) var<uniform> u_dyn: DynamicVecs;
        """
        chained_rep = audit_shaders.audit_shader_source(
            chained_bad_src, "alias_chained_bad.wgsl", strict=True
        )
        self.assertEqual(chained_rep["status"], "fail", chained_rep)
        self.assertEqual(chained_rep["error_count"], 4, chained_rep)
        self.assertTrue(
            all(f["rule"] == "binding-uniform-consistency" for f in chained_rep["findings"]),
            chained_rep,
        )

        # Cyclic aliases must terminate cleanly without hanging or missing real errors.
        cycle_src = """
        alias CycleA = CycleB;
        alias CycleB = CycleA;
        alias SelfArr = array<SelfArr, 2>;
        alias Tex2D = texture_2d<f32>;
        alias SafeWord = u32;
        @group(0) @binding(0) var<storage, read> s_cycle: array<CycleA, 4>;
        @group(0) @binding(1) var<storage, read> s_self: SelfArr;
        @group(0) @binding(2) var tex: Tex2D;
        @group(0) @binding(3) var<storage, read> words: array<SafeWord>;
        """
        cycle_rep = audit_shaders.audit_shader_source(cycle_src, "alias_cycle.wgsl", strict=True)
        self.assertEqual(cycle_rep["status"], "pass", cycle_rep)
        self.assertEqual(cycle_rep["findings"], [])


if __name__ == "__main__":
    unittest.main()
