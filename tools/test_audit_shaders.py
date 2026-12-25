"""Unit and repository tests for tools/audit_shaders.py."""

from __future__ import annotations

from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest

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
        self.assertEqual(by_name["masonry.wesl"]["binding_count"], 1)
        self.assertEqual(by_name["impostor.wesl"]["binding_count"], 4)
        self.assertEqual(by_name["impostor.wesl"]["texture_sample_count"], 5)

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


if __name__ == "__main__":
    unittest.main()
