//! Six frozen viewpoints. The withheld pair never feeds the tune verdict.
use super::scalp::{Coverage, Scalp};
use crate::holdout;
use bevy::prelude::*;
use serde::Serialize;

/// Fewer than the pixel turntable shoots. Each angle here also costs a scalp
/// measurement of a moving rig.
pub(crate) const TUNE: [i32; 4] = [-60, -30, 30, 60];
pub(crate) const HOLDOUT: [i32; 2] = holdout::HOLDOUT;
pub(crate) const COUNT: usize = TUNE.len() + HOLDOUT.len();
/// Share of the half-frame the avatar may reach before it counts as clipped.
const MAX_NDC: f32 = 0.98;
const MAX_YAW_ERROR_DEG: f32 = 0.5;
/// Camera target above the feet. It centres the traveler, whose toes nearly
/// touch the frame edge at the pixel turntable's 0.9 m.
const FOCUS_M: f32 = 0.85;

pub(crate) fn all() -> impl Iterator<Item = i32> {
    TUNE.into_iter().chain(HOLDOUT)
}

pub(crate) fn yaw(index: usize) -> i32 {
    all().nth(index.min(COUNT - 1)).unwrap()
}

pub(crate) fn png(yaw_deg: i32) -> String {
    format!("motion-{}", holdout::filename(yaw_deg))
}

pub(crate) fn camera(subject: &Transform, yaw_deg: i32) -> Transform {
    let target = subject.translation + Vec3::Y * FOCUS_M;
    Transform::from_translation(target + subject.rotation * holdout::offset(yaw_deg))
        .looking_at(target, Vec3::Y)
}

/// What the scene camera sees, measured after transform propagation.
pub(crate) struct Lens {
    pub eye: Vec3,
    pub clip_from_world: Mat4,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Framing {
    // Null when a point is behind the camera or not finite.
    ndc_min: Option<[f32; 2]>,
    ndc_max: Option<[f32; 2]>,
    camera_yaw_deg: f32,
    pub(crate) passed: bool,
}

impl Framing {
    fn new(lens: &Lens, subject: &Transform, yaw_deg: i32, points: &[Vec3]) -> Self {
        let local = subject.rotation.inverse() * (lens.eye - subject.translation);
        let camera_yaw_deg = local.x.atan2(local.z).to_degrees();
        let mut bounds = (!points.is_empty()).then_some((Vec2::INFINITY, Vec2::NEG_INFINITY));
        for &p in points {
            let clip = lens.clip_from_world * p.extend(1.);
            let ndc = clip.truncate().truncate() / clip.w;
            if clip.w <= 0. || !ndc.is_finite() {
                bounds = None;
                break;
            }
            bounds = bounds.map(|(low, high)| (low.min(ndc), high.max(ndc)));
        }
        Self {
            ndc_min: bounds.map(|b| b.0.to_array()),
            ndc_max: bounds.map(|b| b.1.to_array()),
            camera_yaw_deg,
            passed: (camera_yaw_deg - yaw_deg as f32).abs() <= MAX_YAW_ERROR_DEG
                && bounds
                    .is_some_and(|(low, high)| low.abs().max(high.abs()).max_element() <= MAX_NDC),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct View {
    yaw_deg: i32,
    split: &'static str,
    png: String,
    // Filled by the later readback. Null means the frame never arrived.
    png_sha256: Option<String>,
    framing: Framing,
    scalp: Option<Coverage>,
    errors: Vec<&'static str>,
}

impl View {
    pub fn new(
        yaw_deg: i32,
        subject: &Transform,
        lens: &Lens,
        points: &[Vec3],
        scalp: Option<&Scalp>,
    ) -> Self {
        let framing = Framing::new(lens, subject, yaw_deg, points);
        let scalp = scalp.and_then(|s| s.at_yaw(subject.rotation, yaw_deg));
        let mut errors = Vec::new();
        if !framing.passed {
            errors.push("avatar out of frame or wrong camera yaw");
        }
        if scalp.as_ref().is_some_and(|s| !s.passed) {
            errors.push("exposed scalp");
        }
        Self {
            yaw_deg,
            split: holdout::split(yaw_deg),
            png: png(yaw_deg),
            png_sha256: None,
            framing,
            scalp,
            errors,
        }
    }

    // A known failure outranks a missing measurement.
    fn verdict(&self) -> Option<bool> {
        if !self.errors.is_empty() {
            return Some(false);
        }
        (self.scalp.is_some() && self.png_sha256.is_some()).then_some(true)
    }
}

/// Views in capture order: every tune angle, then the withheld pair.
#[derive(Default)]
pub(crate) struct Sweep(pub Vec<View>);

impl Sweep {
    pub fn captured(&self) -> usize {
        self.0.iter().filter(|v| v.png_sha256.is_some()).count()
    }

    pub fn attach(&mut self, index: usize, hash: String) {
        // Blame the later copy, so the holdout cannot change a tune verdict.
        let repeated = self.0[..index]
            .iter()
            .any(|v| v.png_sha256.as_ref() == Some(&hash));
        let view = &mut self.0[index];
        if repeated {
            view.errors.push("duplicate pixels");
        }
        view.png_sha256 = Some(hash);
    }

    /// `None` until every angle in the split has been measured.
    pub fn verdict(&self, angles: &[i32]) -> Option<bool> {
        let verdicts: Vec<_> = angles
            .iter()
            .map(|yaw| self.0.iter().find(|v| v.yaw_deg == *yaw)?.verdict())
            .collect();
        if verdicts.contains(&Some(false)) {
            return Some(false);
        }
        verdicts.iter().all(Option::is_some).then_some(true)
    }

    pub fn failures(&self) -> Vec<String> {
        self.0
            .iter()
            .filter(|v| !v.errors.is_empty())
            .map(|v| format!("{} yaw {:+}: {}", v.split, v.yaw_deg, v.errors.join(", ")))
            .collect()
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "tune_angles_deg": TUNE,
            "holdout_angles_deg": HOLDOUT,
            "tune_pass": self.verdict(&TUNE),
            "holdout_pass": self.verdict(&HOLDOUT),
            "min_scalp_coverage": super::scalp::MIN_COVERAGE,
            "angles": self.0,
        })
    }
}
