//! Camera views for the open customizer, and photo mode. Presentation only:
//! nothing here reaches `Chase`, the controls or the journal, and a capture
//! turns it off.
//!
//! F10 toggles Photo, Escape exits, F1 shows controls. A/D or comma/period
//! orbit, W/S or Page Up/Down tilt, Home and End move in and out,
//! `-` `=` change the lens, `[` `]` roll, Backspace starts over. F11 turns
//! reduced motion on or off here and in play.
use crate::customizer::Studio;
use crate::dialogue::Speech;
use crate::hud::{INK, LIME, row};
use crate::{Chase, Valley, avatar::PlayerRig, locomotion::smooth, smoke::Capture};
use bevy::shape::{Aabb2d, RayCast2d};
use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_vrm1::prelude::{HeadBoneEntity, RestGlobalTransform, RestWorldTransform};
use std::f32::consts::{PI, TAU};

const EASE_S: f32 = 0.32;
/// A stalled frame advances the ease by no more than this.
const LONGEST_STEP_S: f32 = 0.05;
/// Head-bone height the views are written for. Other rigs scale from it.
const HEAD_M: f32 = 1.41;
const LOWEST_HEAD_M: f32 = 0.7;
const HIGHEST_HEAD_M: f32 = 2.4;
/// How fast the view follows the traveler round. A turn is 95% done after 0.34 s.
const FOLLOW_PER_S: f32 = 14.;
/// Closer and slower than this, the followed heading lands on the real one.
const FACING_RAD: f32 = 0.001;
const FACING_RAD_PER_S: f32 = 0.01;
const CLOSEST_ZOOM: f32 = 0.7;
const WIDEST_ZOOM: f32 = 1.4;
const NEAREST_M: f32 = 0.35;
const CHASE_NEAREST_M: f32 = 0.6;
const GROUND_CLEARANCE_M: f32 = 0.25;
/// Default gameplay chase vertical FOV in degrees (matches `main::setup`).
const CHASE_FOV_DEG: f32 = 55.;
/// Optical portrait vertical FOV targets for K-studio views, in degrees.
/// Full/Back ~35 mm (38 deg), Bust ~54 mm (25 deg), Face ~80 mm (17 deg).
const FULL_FOV_DEG: f32 = 38.;
const BUST_FOV_DEG: f32 = 25.;
const FACE_FOV_DEG: f32 = 17.;
const BACK_FOV_DEG: f32 = 38.;
/// Fraction of perspective removed at the head plane in telephoto mode.
const TELEPHOTO_STRENGTH: f32 = 1. / 3.;
/// Also covers the transition back to the fully extended 13 m chase boom.
const MAX_PORTRAIT_DEPTH_M: f32 = 16.;
/// Probe the extension at intervals shorter than a terrain cell.
const PORTRAIT_GROUND_STEP_M: f32 = 0.25;
/// Lateral offset of the left and right occlusion whisker feelers, in metres.
const BOOM_WHISKER_OFFSET_M: f32 = 0.28;
/// Clearance kept in front of an occluding wall, in metres.
const BOOM_WALL_MARGIN_M: f32 = 0.2;
/// Leave room for the near plane even at the player's minimum wall gap. Its
/// corners reach 0.146 m from the eye at 55 degrees and 16:9.
const BOOM_SKIN_M: f32 = 0.15;
/// A perspective projection still needs a positive near distance at zero gap.
const MIN_NEAR_M: f32 = 0.0001;
/// The padded wall takes hold over this much gap past `HOUSE_CLEARANCE_M`, so
/// a step away from a wall never swings the boom from full to nearest.
const BOOM_PADDING_EASE_M: f32 = 0.3;
/// A ray segment takes hold over this much depth inside the padded wall, so
/// one that slides onto a free corner never swings the boom.
const BOOM_CORNER_EASE_M: f32 = 0.12;
/// At a grazing angle, trade a radian of turn for this many boom lengths.
/// A wider orbit needs more lateral clearance to start closing in time.
const BOOM_LENGTHS_PER_RAD: f32 = 1.2;
/// Slow critically-damped occlusion pull-out time constant, in seconds.
/// Inward occlusion clamps immediately to `raw_reach` so the camera never
/// enters a newly encountered wall.
const BOOM_PULL_OUT_TAU_S: f32 = 0.35;
const BOOM_SETTLE_M: f32 = 1e-4;
const BOOM_SETTLE_MPS: f32 = 1e-3;

/// Distance-compensated reach `r' = r_0 * tan(FOV_0 / 2) / tan(FOV_1 / 2)`
/// preserving framed subject height at a narrower portrait lens.
fn compensated_reach(base_reach_m: f32, base_fov_deg: f32, target_fov_deg: f32) -> f32 {
    let base_tan = (base_fov_deg.to_radians() * 0.5).tan();
    let target_tan = (target_fov_deg.to_radians() * 0.5).tan();
    if !base_reach_m.is_finite()
        || !base_tan.is_finite()
        || !target_tan.is_finite()
        || target_tan <= 1e-6
    {
        return base_reach_m.max(NEAREST_M);
    }
    base_reach_m * (base_tan / target_tan)
}

/// Tight-wall fallback FOV: widens from `wanted_fov_rad` up to `CHASE_FOV_DEG`
/// when `boom()` clamps the camera closer than `wanted_reach_m`, keeping the
/// portrait framed without cropping or fisheye distortion.
fn tight_wall_fov_rad(wanted_fov_rad: f32, wanted_reach_m: f32, clamped_reach_m: f32) -> f32 {
    let max_fov = CHASE_FOV_DEG.to_radians();
    if !wanted_fov_rad.is_finite() || !wanted_reach_m.is_finite() || !clamped_reach_m.is_finite() {
        return max_fov;
    }
    let base = wanted_fov_rad.clamp(1_f32.to_radians(), max_fov);
    if clamped_reach_m >= wanted_reach_m || clamped_reach_m <= 1e-4 || wanted_reach_m <= 1e-4 {
        return base;
    }
    let half_tan = (base * 0.5).tan() * (wanted_reach_m / clamped_reach_m);
    (2. * half_tan.atan()).clamp(base, max_fov)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Full,
    Bust,
    Face,
    Back,
}

impl View {
    pub(crate) const ALL: [(Self, KeyCode, &'static str); 4] = [
        (Self::Full, KeyCode::Digit1, "studio-view-full"),
        (Self::Bust, KeyCode::Digit2, "studio-view-bust"),
        (Self::Face, KeyCode::Digit3, "studio-view-face"),
        (Self::Back, KeyCode::Digit4, "studio-view-back"),
    ];

    /// Optical vertical FOV target for this K-studio shot, in degrees.
    pub(crate) fn fov_deg(self) -> f32 {
        match self {
            Self::Full => FULL_FOV_DEG,
            Self::Bust => BUST_FOV_DEG,
            Self::Face => FACE_FOV_DEG,
            Self::Back => BACK_FOV_DEG,
        }
    }

    fn fov_rad(self) -> f32 {
        self.fov_deg().to_radians()
    }

    /// Yaw is measured from the way the traveler faces.
    fn shot(self) -> Shot {
        let [yaw, base_reach, eye, look, side] = match self {
            Self::Full => [0.5, 2.45, 1.2, 0.93, 0.],
            Self::Bust => [0.3, 1.2, 1.42, 1.34, 0.],
            Self::Face => [0.2, 0.7, 1.57, 1.55, 0.04],
            Self::Back => [PI, 2.35, 1.32, 0.95, 0.],
        };
        let reach = compensated_reach(base_reach, CHASE_FOV_DEG, self.fov_deg());
        Shot {
            yaw,
            reach,
            eye,
            look,
            side,
        }
    }
}

/// A camera pose around the traveler's feet. Easing these numbers instead of
/// the eye position swings the camera around the traveler, never through them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Shot {
    pub yaw: f32,
    /// Level distance from the traveler to the eye.
    pub reach: f32,
    pub eye: f32,
    pub look: f32,
    /// How far right of the traveler the camera aims.
    pub side: f32,
}

impl Shot {
    fn blend(self, to: Self, turn: f32, t: f32) -> Self {
        Self {
            yaw: self.yaw + turn * t,
            reach: self.reach.lerp(to.reach, t),
            eye: self.eye.lerp(to.eye, t),
            look: self.look.lerp(to.look, t),
            side: self.side.lerp(to.side, t),
        }
    }

    fn place_at_reach(self, feet: Vec3, valley: &Valley, reach: f32) -> Transform {
        let rotation = Quat::from_rotation_y(self.yaw);
        let back = rotation * Vec3::Z;
        let mut eye = feet + back * reach + Vec3::Y * self.eye;
        eye.y = eye.y.max(valley.point(eye.xz()).y + GROUND_CLEARANCE_M);
        let look = feet + Vec3::Y * self.look + rotation * Vec3::X * self.side;
        Transform::from_translation(eye).looking_at(look, Vec3::Y)
    }

    #[cfg(test)]
    fn place(self, feet: Vec3, valley: &Valley) -> Transform {
        let back = Quat::from_rotation_y(self.yaw) * Vec3::Z;
        let reach = boom(valley, feet, back, self.reach, NEAREST_M);
        self.place_at_reach(feet, valley, reach)
    }

    fn place_with_lens(
        self,
        feet: Vec3,
        valley: &Valley,
        wanted_fov_rad: f32,
        spring: &mut BoomSpring,
        dt_s: f32,
    ) -> (Transform, f32) {
        let back = Quat::from_rotation_y(self.yaw) * Vec3::Z;
        let raw_reach = boom(valley, feet, back, self.reach, NEAREST_M);
        let reach = spring.reach(self.reach, raw_reach, dt_s);
        let eff_fov = tight_wall_fov_rad(wanted_fov_rad, self.reach, reach);
        (self.place_at_reach(feet, valley, reach), eff_fov)
    }
}

/// Asymmetric occlusion boom damper: inward occlusion clamps immediately to the
/// unobstructed reach (synchronizing spring state with zero outward velocity so
/// the camera never enters a wall), while outward recovery glides smoothly with
/// critically-damped `BOOM_PULL_OUT_TAU_S` to prevent jarring pop.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BoomSpring {
    current: Option<f32>,
    velocity: f32,
    wanted_m: f32,
}

impl BoomSpring {
    /// Dampen wall compression only, leaving player-controlled zoom immediate.
    fn reach(&mut self, wanted: f32, limit: f32, dt_s: f32) -> f32 {
        if !wanted.is_finite() || wanted <= 0. {
            return limit;
        }
        // While compressed, preserve metres across zoom changes. A shorter
        // requested boom can immediately remove the compression altogether.
        if let Some(ratio) = &mut self.current
            && *ratio < 1.
            && self.wanted_m != wanted
        {
            let scale = self.wanted_m / wanted;
            *ratio = (*ratio * scale).min(1.);
            self.velocity *= scale;
        }
        self.wanted_m = wanted;
        let ratio = self.step((limit / wanted).min(1.), dt_s);
        (wanted * ratio).min(limit)
    }

    pub(crate) fn step(&mut self, target: f32, dt_s: f32) -> f32 {
        if !target.is_finite() {
            return self.current.unwrap_or(1.);
        }
        let Some(cur) = self.current else {
            self.current = Some(target);
            self.velocity = 0.;
            return target;
        };
        if target <= cur {
            // Immediate inward clamp on occlusion (even when dt == 0) so the
            // camera never renders inside a newly encountered wall.
            self.current = Some(target);
            self.velocity = 0.;
            return target;
        }
        let dt = dt_s.clamp(0., 1.);
        if dt <= 0. {
            return cur;
        }
        let omega = 1. / BOOM_PULL_OUT_TAU_S;
        let offset = cur - target;
        let slope = (self.velocity + omega * offset) * dt;
        let decay = (-omega * dt).exp();
        let left = (offset + slope) * decay;
        self.velocity = (self.velocity - omega * slope) * decay;
        let next = if left.abs() < BOOM_SETTLE_M && self.velocity.abs() < BOOM_SETTLE_MPS {
            self.velocity = 0.;
            target
        } else {
            (target + left).min(target)
        };
        self.current = Some(next);
        next
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Minimum signed gap to a box along a segment (negative inside). For the
/// center probe, minimize the allowed reach derived from that gap instead.
fn wall_minimum(ray: &RayCast2d, base: Vec2, half: Vec2, boom_m: Option<f32>) -> f32 {
    let from = ray.ray.origin - base;
    let dir = *ray.ray.direction;
    // Gap is the maximum of four linear distances to the sides.
    let sides = [
        (from.x - half.x, dir.x),
        (-from.x - half.x, -dir.x),
        (from.y - half.y, dir.y),
        (-from.y - half.y, -dir.y),
    ];
    let sample = |t: f32| {
        let gap = sides
            .iter()
            .map(|(start, slope)| start + slope * t)
            .fold(f32::NEG_INFINITY, f32::max);
        match boom_m {
            // At distance t, gap / t approximates the turn left before
            // collision. Keep the original fixed taper near the pivot,
            // where even the parallel boom must retract as the gap closes.
            Some(wanted) => t + wanted * gap / BOOM_CORNER_EASE_M.max(t / BOOM_LENGTHS_PER_RAD),
            None => gap,
        }
    };
    let mut best = sample(0.).min(sample(ray.max));
    for (i, a) in sides.iter().enumerate() {
        // On each side t + k * (start / t + slope) can also bottom out
        // at sqrt(k * start). The fixed taper is linear, so its minimum
        // needs only the endpoints and crossings between sides.
        if let Some(wanted) = boom_m
            && a.0 > 0.
        {
            let t = (wanted * BOOM_LENGTHS_PER_RAD * a.0).sqrt();
            if t < ray.max {
                best = best.min(sample(t));
            }
        }
        for b in &sides[i + 1..] {
            let slope = b.1 - a.1;
            if slope != 0. {
                let t = (a.0 - b.0) / slope;
                if t > 0. && t < ray.max {
                    best = best.min(sample(t));
                }
            }
        }
    }
    best
}

/// Shorten the boom before a 3-ray whisker fan (center + ±0.28 m lateral
/// feelers) passes through a wall.
pub(crate) fn boom(valley: &Valley, from: Vec3, back: Vec3, wanted: f32, nearest: f32) -> f32 {
    let nearest = nearest.max(0.);
    if !wanted.is_finite() {
        return nearest;
    }
    let wanted = wanted.max(0.);
    let nearest = nearest.min(wanted);
    let origin = from.xz();
    let Ok(dir) = Dir2::new(back.xz()) else {
        return wanted;
    };
    let right = Vec2::new(-dir.y, dir.x);
    // Each side ray fans out over the nominal minimum, then runs parallel
    // to the center. Cast both segments so even a grazing hit at full zoom
    // cannot fall between samples.
    let ramp_m = nearest.max(0.25).min(wanted);
    let center = RayCast2d::new(origin, dir, wanted);
    let sides = [-BOOM_WHISKER_OFFSET_M, BOOM_WHISKER_OFFSET_M].map(|offset| {
        let segment = dir * ramp_m + right * offset;
        let (out, length) = Dir2::new_and_length(segment).expect("nonzero whisker offset");
        (
            origin + right * offset,
            RayCast2d::new(origin, out, length),
            RayCast2d::new(origin + segment, dir, wanted - ramp_m),
        )
    });
    // The angular probe can shorten the boom only within
    // t * (wanted - t) / (wanted * BOOM_LENGTHS_PER_RAD) of the skin.
    // Its widest point is halfway along the boom.
    let width = BOOM_CORNER_EASE_M.max(wanted / (4. * BOOM_LENGTHS_PER_RAD));
    let mut limit = wanted;
    for (base, half) in valley.house_bounds() {
        let padded = half + Valley::HOUSE_CLEARANCE_M;
        let wall = Aabb2d::new(base, padded);
        let center_hit = center.aabb_intersection_at(&wall);
        let skin = half + BOOM_SKIN_M;
        let approach = Aabb2d::new(base, skin + width);
        if let Some(entry) = center.aabb_intersection_at(&approach)
            && entry < limit
        {
            // Always enforce the physical stop, even on a teleport or hitch.
            if let Some(hit) = center.aabb_intersection_at(&Aabb2d::new(base, skin)) {
                limit = limit.min(hit);
            }
            let mut probe = center.clone();
            probe.max = limit;
            limit = limit.min(wall_minimum(&probe, base, skin, Some(wanted)).max(0.));
        }
        // A segment counts by how far outside the padding both the traveler
        // and its own line start, and by how deep it runs inside the padding.
        // One that slides along a wall or off its free corner fades out
        // before it leaves it. Both segments of a whisker count, so the bend
        // between them can cross any side of the wall.
        let outside = |start: Vec2| ((start - base).abs() - padded).max_element();
        let mut shorten = |start: Vec2, ray: &RayCast2d, hit_m: f32| {
            let gap = outside(origin).min(outside(start));
            let depth = -wall_minimum(ray, base, padded, None);
            let weight = smooth(gap / BOOM_PADDING_EASE_M) * smooth(depth / BOOM_CORNER_EASE_M);
            let reach = (hit_m - BOOM_WALL_MARGIN_M).max(nearest);
            limit = limit.min(wanted.lerp(reach, weight));
        };
        if let Some(hit) = center_hit {
            shorten(origin, &center, hit);
        }
        for (start, fan, parallel) in &sides {
            if let Some(hit) = fan.aabb_intersection_at(&wall) {
                shorten(*start, fan, hit * ramp_m / fan.max);
            }
            if let Some(hit) = parallel.aabb_intersection_at(&wall) {
                shorten(*start, parallel, ramp_m + hit);
            }
        }
    }
    limit
}

/// Dolly along the placed lens axis, preserving scale at the head plane.
/// H is axial depth, not the horizontal boom length (the shot can aim off-center).
pub(crate) fn telephoto(
    pose: Transform,
    fov: f32,
    head: Vec3,
    strength: f32,
    valley: &Valley,
    spring: &mut BoomSpring,
    dt: f32,
) -> (Transform, f32) {
    let original = (pose, fov);
    // Even lerp(17°, 17°, t) can round one ULP below the Face target.
    let min_fov = FACE_FOV_DEG.to_radians().next_down();
    if !(strength > 0. && strength <= TELEPHOTO_STRENGTH)
        || !(min_fov..=CHASE_FOV_DEG.to_radians()).contains(&fov)
        || !pose.rotation.is_normalized()
        || !dt.is_finite()
    {
        spring.reset();
        return original;
    }
    let back = pose.rotation * Vec3::Z;
    let depth = (pose.translation - head).dot(back);
    let horizontal = back.xz().length();
    if !(NEAREST_M..=MAX_PORTRAIT_DEPTH_M).contains(&depth) || horizontal < 1e-4 {
        spring.reset();
        return original;
    }

    // Sweep through the original eye along the actual optical axis. Starting
    // at the eye itself would discard the wall margin on an already short boom.
    let pivot = pose.translation - back * depth;
    let wanted = strength * depth / (1. - strength);
    let reach = (depth + wanted) * horizontal;
    let limit = boom(valley, pivot, back, reach, NEAREST_M);
    let wall_limit = if limit >= reach {
        wanted
    } else {
        (limit / horizontal - depth).max(0.)
    };
    // Sweep to the actual spring endpoint. It can land on a crest between
    // two clear probes even when the full extension is clear.
    let mut pull = spring.reach(wanted, wall_limit, dt);
    // Keep the optical axis fixed on slopes. Raising the eye would change it.
    let clear = |distance| {
        let eye: Vec3 = pose.translation + back * distance;
        eye.y - valley.point(eye.xz()).y >= GROUND_CLEARANCE_M
    };
    let mut checked = 0.;
    while checked < pull {
        let mut next = (checked + PORTRAIT_GROUND_STEP_M).min(pull);
        if !clear(next) {
            for _ in 0..10 {
                let mid = (checked + next) * 0.5;
                if clear(mid) {
                    checked = mid;
                } else {
                    next = mid;
                }
            }
            // Stop outward velocity at the last clear point without advancing time.
            spring.reach(wanted, checked, 0.);
            pull = checked;
            break;
        }
        checked = next;
    }
    if pull <= 0. {
        return original;
    }
    let eye = pose.translation + back * pull;
    // 1 - s = H / (H + b). Always use the actual, collision-limited b.
    let corrected = 2. * ((fov * 0.5).tan() * depth / (depth + pull)).atan();
    (
        Transform {
            translation: eye,
            ..pose
        },
        corrected,
    )
}

/// The signed shortest way round.
fn wrap(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

#[derive(Resource)]
pub(crate) struct Framing {
    view: View,
    orbit: f32,
    zoom: f32,
    /// The traveler's heading, smoothed. In connected play it is worked out
    /// from millimetre steps, so it shakes on a straight walk.
    heading: f32,
    /// How fast `heading` is turning, in radians per second.
    spin: f32,
    open: bool,
    /// Set when the next frame must ease away from the pose on screen.
    recut: bool,
    from: Shot,
    from_fov_rad: f32,
    turn: f32,
    progress: f32,
    /// The pose on screen. Empty while the gameplay camera has control.
    shown: Option<Shot>,
    /// The vertical FOV on screen in radians. Empty while gameplay has control.
    shown_fov_rad: Option<f32>,
    /// Asymmetric occlusion hysteresis spring for K-studio camera compression.
    boom_spring: BoomSpring,
    telephoto: bool,
    from_strength: f32,
    strength: f32,
    telephoto_spring: BoomSpring,
}

impl Default for Framing {
    fn default() -> Self {
        Self {
            view: View::Full,
            orbit: 0.,
            zoom: 1.,
            heading: 0.,
            spin: 0.,
            open: false,
            recut: false,
            from: Shot::default(),
            from_fov_rad: CHASE_FOV_DEG.to_radians(),
            turn: 0.,
            progress: 1.,
            shown: None,
            shown_fov_rad: None,
            boom_spring: BoomSpring::default(),
            telephoto: false,
            from_strength: 0.,
            strength: 0.,
            telephoto_spring: BoomSpring::default(),
        }
    }
}

impl Framing {
    pub(crate) fn choose(&mut self, view: View) {
        self.view = view;
        self.telephoto = false;
        self.orbit = 0.;
        self.zoom = 1.;
        self.recut = true;
    }

    fn toggle_telephoto(&mut self) {
        if self.view != View::Face {
            self.choose(View::Face);
        }
        self.telephoto = !self.telephoto;
        self.recut = true;
    }

    #[cfg(test)]
    pub(crate) fn view(&self) -> View {
        self.view
    }

    /// Arrow keys, while the editor is open.
    pub(crate) fn nudge(&mut self, orbit: f32, zoom: f32) {
        self.orbit = wrap(self.orbit + orbit);
        self.zoom = (self.zoom + zoom).clamp(CLOSEST_ZOOM, WIDEST_ZOOM);
    }

    /// Critically damped, so it neither overshoots nor depends on frame rate.
    fn face(&mut self, heading: f32, dt: f32) {
        let error = wrap(self.heading - heading);
        let pull = (self.spin + FOLLOW_PER_S * error) * dt;
        let decay = (-FOLLOW_PER_S * dt).exp();
        let left = (error + pull) * decay;
        self.spin = (self.spin - FOLLOW_PER_S * pull) * decay;
        self.heading = if left.abs() < FACING_RAD && self.spin.abs() < FACING_RAD_PER_S {
            self.spin = 0.;
            heading
        } else {
            wrap(heading + left)
        };
    }

    /// The pose for this frame, or `None` once the gameplay camera is back.
    fn advance(
        &mut self,
        open: bool,
        heading: f32,
        scale: f32,
        game: Shot,
        dt: f32,
    ) -> Option<Shot> {
        let dt = dt.clamp(0., LONGEST_STEP_S);
        if open != self.open {
            self.open = open;
            if open {
                self.choose(View::Full);
                self.heading = heading;
                self.spin = 0.;
                self.boom_spring.reset();
            }
            self.recut = true;
        }
        // Turning only moves the target. Restarting the ease here would let a
        // shaking heading hold a change of view at its first frame.
        if open {
            self.face(heading, dt);
        }
        let target = if open {
            let shot = self.view.shot();
            Shot {
                yaw: self.heading + shot.yaw + self.orbit,
                reach: shot.reach * self.zoom * scale,
                eye: shot.eye * scale,
                look: shot.look * scale,
                side: shot.side * scale,
            }
        } else {
            game
        };
        let target_fov_rad = if open {
            self.view.fov_rad()
        } else {
            CHASE_FOV_DEG.to_radians()
        };
        let target_strength = if open && self.telephoto {
            TELEPHOTO_STRENGTH
        } else {
            0.
        };
        if std::mem::take(&mut self.recut) {
            self.from = self.shown.unwrap_or(game);
            self.from_strength = self.strength;
            self.from_fov_rad = self.shown_fov_rad.unwrap_or(CHASE_FOV_DEG.to_radians());
            self.turn = 0.;
            self.progress = 0.;
        }
        self.progress = (self.progress + dt / EASE_S).min(1.);
        if self.progress < 1. {
            // Continue the same way round when the target moves mid-ease.
            self.turn += wrap(target.yaw - self.from.yaw - self.turn);
            let t = self.progress;
            let eased = t * t * (3. - 2. * t);
            self.shown = Some(self.from.blend(target, self.turn, eased));
            self.shown_fov_rad = Some(self.from_fov_rad.lerp(target_fov_rad, eased));
            self.strength = self.from_strength.lerp(target_strength, eased);
        } else {
            self.strength = target_strength;
            if self.strength == 0. && self.telephoto_spring.current.is_some() {
                self.telephoto_spring.reset();
            }
            self.shown = open.then_some(target);
            self.shown_fov_rad = open.then_some(target_fov_rad);
            if !open {
                self.boom_spring.reset();
            }
        }
        self.shown
    }
}

type RigParts = (
    &'static Transform,
    &'static RestWorldTransform,
    &'static HeadBoneEntity,
);

#[derive(SystemParam)]
pub(crate) struct Director<'w, 's> {
    time: Res<'w, Time>,
    studio: Res<'w, Studio>,
    framing: ResMut<'w, Framing>,
    capture: Option<Res<'w, Capture>>,
    // `Chase` keeps this apart from the camera transform `follow` writes.
    rigs: Query<'w, 's, RigParts, (With<PlayerRig>, Without<Chase>)>,
    bones: Query<'w, 's, &'static RestGlobalTransform>,
    lens: Query<'w, 's, &'static mut Projection, With<Chase>>,
    photo: Option<ResMut<'w, PhotoCameraRig>>,
    /// Photo mode set the lens last, so leaving it must put the lens back.
    photographing: Local<'s, bool>,
    chase_spring: Local<'s, BoomSpring>,
    original_near: Local<'s, Option<f32>>,
}

impl Director<'_, '_> {
    pub(crate) fn gameplay_reach(
        &mut self,
        valley: &Valley,
        focus: Vec3,
        back: Vec3,
        wanted: f32,
    ) -> f32 {
        let limit = boom(valley, focus, back, wanted, CHASE_NEAREST_M);
        self.fit_near_plane(valley, focus.xz(), limit);
        let dt = self.time.delta_secs().min(LONGEST_STEP_S);
        // While the editor closes, inherit any shorter on-screen boom before
        // computing the eye, shoulder and focus from the chase reach. The ease
        // then ends on the height and shoulder the chase continues from.
        let editor = self.framing.boom_spring;
        if !self.studio.open
            && !self.framing.open
            && self.framing.shown.is_some()
            && let Some(ratio) = editor.current
            && ratio < 1.
            && ratio * editor.wanted_m < self.chase_spring.current.unwrap_or(1.) * wanted
        {
            *self.chase_spring = editor;
        }
        self.chase_spring.reach(wanted, limit, dt)
    }

    /// All three views share the same horizontal pivot and at most 55 degrees
    /// of vertical FOV. If the pivot itself is inside the skin, even a fully
    /// retracted boom cannot protect the corners of the default near plane.
    fn fit_near_plane(&mut self, valley: &Valley, pivot: Vec2, limit: f32) {
        let Ok(projection) = self.lens.single_mut() else {
            return;
        };
        let Some(mut lens) = projection.filter_map_unchanged(|projection| match projection {
            Projection::Perspective(lens) => Some(lens),
            _ => None,
        }) else {
            return;
        };
        let mut clearance = BOOM_SKIN_M;
        if limit == 0. {
            for (base, half) in valley.house_bounds() {
                clearance = clearance.min(((pivot - base).abs() - half).max_element());
            }
        }
        let height = (CHASE_FOV_DEG.to_radians() * 0.5).tan();
        let corner = Vec3::new(height * lens.aspect_ratio, height, 1.).length();
        let original = self.original_near.unwrap_or(lens.near);
        let near = original.min((clearance / corner).max(MIN_NEAR_M));
        *self.original_near = (near < original).then_some(original);
        if lens.near != near {
            lens.near = near;
        }
    }

    /// Height against the rig the views are written for. The rest pose keeps
    /// breathing and head turns out of the camera.
    fn scale(&self) -> f32 {
        let head = self.rigs.iter().next().and_then(|(rig, root, head)| {
            let rest = self.bones.get(head.0).ok()?.0.reparented_to(&root.0);
            Some(rest.translation.y * rig.scale.y).filter(|y| y.is_finite())
        });
        head.map_or(1., |y| y.clamp(LOWEST_HEAD_M, HIGHEST_HEAD_M) / HEAD_M)
    }

    fn set_fov(&mut self, fov_rad: f32) {
        if let Ok(mut projection) = self.lens.single_mut()
            && let Projection::Perspective(lens) = &mut *projection
        {
            lens.fov = fov_rad;
        }
    }

    /// The photo camera, or `None` while photo mode is off.
    fn photograph(&mut self, player: &Transform, valley: &Valley) -> Option<Transform> {
        let active = self.photo.as_ref().is_some_and(|rig| rig.active);
        if std::mem::replace(&mut *self.photographing, active) && !active {
            self.set_fov(CHASE_FOV_DEG.to_radians());
        }
        if !active {
            return None;
        }
        let head = player.translation + Vec3::Y * HEAD_M * self.scale();
        let facing = player.rotation * Vec3::Z;
        let dt = self.time.delta_secs();
        let pose = self
            .photo
            .as_mut()?
            .place(player.translation, head, facing, valley, dt);
        self.set_fov(pose.vfov_rad);
        Some(pose.transform)
    }

    /// The photo or customizer camera, or `None` to keep the gameplay one.
    pub(crate) fn frame(
        &mut self,
        player: &Transform,
        game: Shot,
        valley: &Valley,
    ) -> Option<Transform> {
        if self.capture.is_some() {
            return None;
        }
        if let Some(photo) = self.photograph(player, valley) {
            return Some(photo);
        }
        if !self.studio.open && !self.framing.open && self.framing.shown.is_none() {
            return None;
        }
        let facing = player.rotation * Vec3::Z;
        let scale = self.scale();
        let dt = self.time.delta_secs().clamp(0., LONGEST_STEP_S);
        let shot =
            self.framing
                .advance(self.studio.open, facing.x.atan2(facing.z), scale, game, dt);
        match shot {
            Some(shot) => {
                let wanted_fov = self
                    .framing
                    .shown_fov_rad
                    .unwrap_or(CHASE_FOV_DEG.to_radians());
                let (transform, eff_fov) = shot.place_with_lens(
                    player.translation,
                    valley,
                    wanted_fov,
                    &mut self.framing.boom_spring,
                    dt,
                );
                let (transform, eff_fov) = if self.framing.strength > 0. {
                    telephoto(
                        transform,
                        eff_fov,
                        player.translation + Vec3::Y * HEAD_M * scale,
                        self.framing.strength,
                        valley,
                        &mut self.framing.telephoto_spring,
                        dt,
                    )
                } else {
                    (transform, eff_fov)
                };
                self.set_fov(eff_fov);
                Some(transform)
            }
            None => {
                self.set_fov(CHASE_FOV_DEG.to_radians());
                None
            }
        }
    }
}

/// 35 mm full-frame sensor height in millimetres (`36 mm x 24 mm`).
pub const PHOTO_SENSOR_HEIGHT_MM: f32 = 24.0;
/// Widest thin-lens photo mode focal length in millimetres.
pub const PHOTO_MIN_FOCAL_MM: f32 = 24.0;
/// Longest thin-lens photo mode focal length in millimetres.
pub const PHOTO_MAX_FOCAL_MM: f32 = 135.0;
/// Default standard portrait focal length in millimetres.
pub const PHOTO_DEFAULT_FOCAL_MM: f32 = 50.0;
/// Maximum Dutch-angle roll magnitude in degrees (`±45 deg`).
pub const PHOTO_MAX_ROLL_DEG: f32 = 45.0;
/// Maximum 3D wall-safe collision tether distance from subject in metres.
pub const PHOTO_MAX_TETHER_M: f32 = 6.0;
/// Closest allowed photo camera reach in metres.
pub const PHOTO_MIN_REACH_M: f32 = NEAREST_M;
/// Default photo camera reach in metres.
pub const PHOTO_DEFAULT_REACH_M: f32 = 2.6;
/// Maximum vertical elevation pitch angle in radians (`~54 deg`) to prevent gimbal flip.
pub const PHOTO_MAX_PITCH_RAD: f32 = 0.95;
/// Minimum virtual gaze distance in metres ("Look at Lens" without cross-eye).
pub const GAZE_ANCHOR_MIN_DISTANCE_M: f32 = 1.8;

/// Exact thin-lens vertical FOV in radians for a 35 mm full-frame `24 mm`
/// sensor height: `2 * atan(sensor_height / (2 * focal_mm))`, clamped to
/// `24.0..=135.0 mm`.
pub fn thin_lens_vfov_rad(focal_mm: f32) -> f32 {
    let f = if focal_mm.is_finite() {
        focal_mm.clamp(PHOTO_MIN_FOCAL_MM, PHOTO_MAX_FOCAL_MM)
    } else {
        PHOTO_DEFAULT_FOCAL_MM
    };
    2.0 * (PHOTO_SENSOR_HEIGHT_MM / (2.0 * f)).atan()
}

/// Photo mode framing overlay guide (presentation only).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "photo mode does not draw guides yet")
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CompositionGuide {
    #[default]
    None,
    RuleOfThirds,
    GoldenRatio,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "photo mode does not draw guides yet")
)]
impl CompositionGuide {
    /// Normalized `[0, 1]` horizontal/vertical guide positions.
    pub const fn grid_lines(self) -> Option<[f32; 2]> {
        match self {
            Self::None => None,
            Self::RuleOfThirds => Some([1.0 / 3.0, 2.0 / 3.0]),
            Self::GoldenRatio => Some([0.381_966_02, 0.618_034]),
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::None => Self::RuleOfThirds,
            Self::RuleOfThirds => Self::GoldenRatio,
            Self::GoldenRatio => Self::None,
        }
    }
}

/// Virtual look-at target enforcing `>= 1.8 m` lens distance so close-up
/// portraits look straight into the camera without cross-eye vergence.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GazeAnchor {
    pub target: Vec3,
    pub lens_distance_m: f32,
    pub effective_distance_m: f32,
}

impl GazeAnchor {
    pub fn resolve(head_world: Vec3, camera_eye: Vec3, fallback_forward: Vec3) -> Self {
        let head = if head_world.is_finite() {
            head_world
        } else {
            Vec3::ZERO
        };
        let fallback = fallback_forward
            .is_finite()
            .then(|| fallback_forward.try_normalize())
            .flatten()
            .unwrap_or(Vec3::Z);
        let (dir, lens_distance_m) = if camera_eye.is_finite() {
            let delta = camera_eye - head;
            let dist = delta.length();
            if dist.is_finite() && dist > 1e-4 {
                (delta / dist, dist)
            } else {
                (fallback, 0.0)
            }
        } else {
            (fallback, 0.0)
        };
        let effective_distance_m = lens_distance_m.max(GAZE_ANCHOR_MIN_DISTANCE_M);
        Self {
            target: head + dir * effective_distance_m,
            lens_distance_m,
            effective_distance_m,
        }
    }
}

/// Resolved presentation-only camera pose produced by [`PhotoCameraRig::place`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhotoPose {
    pub transform: Transform,
    pub vfov_rad: f32,
    pub gaze: Option<GazeAnchor>,
    pub guide: CompositionGuide,
    pub tether_distance_m: f32,
}

/// Strictly presentation-only thin-lens (`24–135 mm`) photo camera rig with
/// bounded `±45°` roll, composition guides, `<= 6.0 m` wall-safe 3D collision
/// tether reusing [`boom`], `>= 1.8 m` [`GazeAnchor`], and `reduce_motion`-safe
/// clamping. Never mutates `Chase`, controls, or the authoritative journal.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct PhotoCameraRig {
    pub active: bool,
    pub focal_mm: f32,
    pub roll_deg: f32,
    pub guide: CompositionGuide,
    pub look_at_lens: bool,
    pub reduce_motion: bool,
    pub yaw: f32,
    pub pitch: f32,
    pub reach_m: f32,
    pub vertical_offset_m: f32,
    pub lateral_offset_m: f32,
    boom_spring: BoomSpring,
}

impl Default for PhotoCameraRig {
    fn default() -> Self {
        Self {
            active: false,
            focal_mm: PHOTO_DEFAULT_FOCAL_MM,
            roll_deg: 0.0,
            guide: CompositionGuide::None,
            look_at_lens: true,
            reduce_motion: false,
            yaw: 0.35,
            pitch: 0.0,
            reach_m: PHOTO_DEFAULT_REACH_M,
            vertical_offset_m: 0.0,
            lateral_offset_m: 0.0,
            boom_spring: BoomSpring::default(),
        }
    }
}

impl PhotoCameraRig {
    pub fn clamp(&mut self) {
        self.focal_mm = if self.focal_mm.is_finite() {
            self.focal_mm.clamp(PHOTO_MIN_FOCAL_MM, PHOTO_MAX_FOCAL_MM)
        } else {
            PHOTO_DEFAULT_FOCAL_MM
        };
        self.roll_deg = if self.roll_deg.is_finite() {
            self.roll_deg.clamp(-PHOTO_MAX_ROLL_DEG, PHOTO_MAX_ROLL_DEG)
        } else {
            0.0
        };
        self.yaw = if self.yaw.is_finite() {
            wrap(self.yaw)
        } else {
            0.0
        };
        self.pitch = if self.pitch.is_finite() {
            self.pitch.clamp(-PHOTO_MAX_PITCH_RAD, PHOTO_MAX_PITCH_RAD)
        } else {
            0.0
        };
        self.reach_m = if self.reach_m.is_finite() {
            self.reach_m.clamp(PHOTO_MIN_REACH_M, PHOTO_MAX_TETHER_M)
        } else {
            PHOTO_DEFAULT_REACH_M
        };
        self.vertical_offset_m = if self.vertical_offset_m.is_finite() {
            self.vertical_offset_m.clamp(-0.8, 2.2)
        } else {
            0.0
        };
        self.lateral_offset_m = if self.lateral_offset_m.is_finite() {
            self.lateral_offset_m.clamp(-1.5, 1.5)
        } else {
            0.0
        };
    }

    pub fn set_focal_mm(&mut self, focal_mm: f32) {
        if focal_mm.is_finite() {
            self.focal_mm = focal_mm.clamp(PHOTO_MIN_FOCAL_MM, PHOTO_MAX_FOCAL_MM);
        }
    }

    pub fn set_roll_deg(&mut self, roll_deg: f32) {
        if roll_deg.is_finite() {
            self.roll_deg = roll_deg.clamp(-PHOTO_MAX_ROLL_DEG, PHOTO_MAX_ROLL_DEG);
        }
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "photo mode does not draw guides yet")
    )]
    pub fn cycle_guide(&mut self) {
        self.guide = self.guide.next();
    }

    pub fn nudge(&mut self, yaw_rad: f32, pitch_rad: f32, reach_m: f32) {
        if yaw_rad.is_finite() {
            self.yaw = wrap(self.yaw + yaw_rad);
        }
        if pitch_rad.is_finite() {
            self.pitch = (self.pitch + pitch_rad).clamp(-PHOTO_MAX_PITCH_RAD, PHOTO_MAX_PITCH_RAD);
        }
        if reach_m.is_finite() {
            self.reach_m = (self.reach_m + reach_m).clamp(PHOTO_MIN_REACH_M, PHOTO_MAX_TETHER_M);
        }
    }

    pub fn reset(&mut self) {
        let reduce_motion = self.reduce_motion;
        let active = self.active;
        *self = Self {
            active,
            reduce_motion,
            ..Self::default()
        };
    }

    /// Exact thin-lens vertical FOV in radians for the current focal length.
    pub fn vfov_rad(&self) -> f32 {
        thin_lens_vfov_rad(self.focal_mm)
    }

    /// Active roll angle in degrees (`0.0` when `reduce_motion` is enabled).
    pub fn effective_roll_deg(&self) -> f32 {
        if self.reduce_motion {
            0.0
        } else if self.roll_deg.is_finite() {
            self.roll_deg.clamp(-PHOTO_MAX_ROLL_DEG, PHOTO_MAX_ROLL_DEG)
        } else {
            0.0
        }
    }

    /// Active roll angle in radians (`0.0` when `reduce_motion` is enabled).
    pub fn effective_roll_rad(&self) -> f32 {
        self.effective_roll_deg().to_radians()
    }

    /// Compute a wall-safe, ground-safe, `<= 6.0 m` tethered camera pose and
    /// optional `>= 1.8 m` [`GazeAnchor`].
    pub fn place(
        &mut self,
        subject_feet: Vec3,
        subject_head: Vec3,
        subject_forward: Vec3,
        valley: &Valley,
        dt_s: f32,
    ) -> PhotoPose {
        self.clamp();
        let feet = if subject_feet.is_finite() {
            subject_feet
        } else {
            Vec3::ZERO
        };
        let head = if subject_head.is_finite() {
            subject_head
        } else {
            feet + Vec3::Y * HEAD_M
        };
        let tether_origin = Vec3::new(feet.x, head.y, feet.z);
        let yaw_rot = Quat::from_rotation_y(self.yaw);
        let back_xz = yaw_rot * Vec3::Z;
        let right_xz = yaw_rot * Vec3::X;
        let wanted_horiz = (self.reach_m * self.pitch.cos()).max(PHOTO_MIN_REACH_M);
        let raw_horiz = boom(
            valley,
            tether_origin,
            back_xz,
            wanted_horiz,
            PHOTO_MIN_REACH_M,
        );
        let safe_horiz = if self.reduce_motion {
            self.boom_spring.reset();
            raw_horiz
        } else {
            let dt = if dt_s.is_finite() {
                dt_s.clamp(0.0, LONGEST_STEP_S)
            } else {
                0.0
            };
            self.boom_spring.reach(wanted_horiz, raw_horiz, dt)
        };
        let vertical_span = self.reach_m * self.pitch.sin() + self.vertical_offset_m;
        let mut eye = tether_origin + back_xz * safe_horiz + Vec3::Y * vertical_span;
        let ground_y = valley.point(eye.xz()).y + GROUND_CLEARANCE_M;
        eye.y = eye.y.max(ground_y);

        // Hard 3D collision tether ceiling: keep Euclidean distance <= 6.0 m
        // while only pulling inward toward `tether_origin` (never past `boom()`).
        let offset = eye - tether_origin;
        let dist = offset.length();
        if dist > PHOTO_MAX_TETHER_M && dist.is_finite() {
            let clamped_dy = offset.y.clamp(-PHOTO_MAX_TETHER_M, PHOTO_MAX_TETHER_M);
            let max_horiz = (PHOTO_MAX_TETHER_M * PHOTO_MAX_TETHER_M - clamped_dy * clamped_dy)
                .max(0.0)
                .sqrt();
            let horiz_vec = Vec2::new(offset.x, offset.z);
            let horiz_len = horiz_vec.length();
            let clamped_xz = if horiz_len > max_horiz && horiz_len > 1e-6 {
                horiz_vec * (max_horiz / horiz_len)
            } else {
                horiz_vec
            };
            eye = Vec3::new(
                tether_origin.x + clamped_xz.x,
                tether_origin.y + clamped_dy,
                tether_origin.z + clamped_xz.y,
            );
            eye.y = eye.y.max(valley.point(eye.xz()).y + GROUND_CLEARANCE_M);
        }

        let look_target =
            tether_origin + Vec3::Y * self.vertical_offset_m + right_xz * self.lateral_offset_m;
        let mut transform = if (eye - look_target).xz().length_squared() > 1e-6 {
            Transform::from_translation(eye).looking_at(look_target, Vec3::Y)
        } else {
            // A vertical sightline has no heading. Positive pitch lifts the
            // eye above the subject, so the camera's -Z axis tilts down.
            Transform::from_translation(eye)
                .with_rotation(yaw_rot * Quat::from_rotation_x(-self.pitch))
        };
        let roll_rad = self.effective_roll_rad();
        if roll_rad.abs() > 1e-6 {
            transform.rotation *= Quat::from_rotation_z(roll_rad);
        }
        let gaze = self
            .look_at_lens
            .then(|| GazeAnchor::resolve(head, transform.translation, subject_forward));
        PhotoPose {
            transform,
            vfov_rad: self.vfov_rad(),
            gaze,
            guide: self.guide,
            tether_distance_m: transform.translation.distance(tether_origin),
        }
    }
}

const PHOTO_TURN_RAD_PER_S: f32 = 1.4;
const PHOTO_REACH_MPS: f32 = 2.;
const PHOTO_FOCAL_MM_PER_S: f32 = 40.;
const PHOTO_ROLL_DEG_PER_S: f32 = 30.;
/// Where photo mode opens, to one side of the traveler's face.
const PHOTO_ENTRY_YAW_RAD: f32 = 0.35;

/// F10 photo mode. Nothing registered here writes the controls or the journal.
pub(crate) fn register(app: &mut App) {
    app.init_resource::<PhotoCameraRig>()
        .init_resource::<Speech>()
        .add_systems(
            PreUpdate,
            toggle_motion.after(crate::live::input_owner::resolve),
        )
        .add_systems(
            Update,
            (pose, clear_view)
                .chain()
                .after(crate::customizer::edit)
                .before(crate::follow),
        );
}

/// HUD strip that names F11 and the current reduced-motion state.
#[derive(Component)]
pub(crate) struct MotionLabel;

/// The message that names F11 and the state it is in.
pub(crate) fn motion_message(reduced: bool) -> &'static str {
    if reduced { "motion-on" } else { "motion-off" }
}

/// F11 flips reduced motion while play or photo mode owns the keys. The
/// customizer, an open panel and a capture ignore it, and so does the frame F12
/// takes a photo on, so the picture keeps the framing on screen. Camera shake,
/// photo roll and boom, the exposure ease and the speech caption read the flag.
pub(crate) fn toggle_motion(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Option<Res<crate::live::input_owner::InputOwner>>,
    capture: Option<Res<Capture>>,
    speech: Res<Speech>,
    mut rig: ResMut<PhotoCameraRig>,
    mut shown: Local<Option<bool>>,
    mut labels: Query<&mut Text, With<MotionLabel>>,
) {
    if keys.just_pressed(KeyCode::F11)
        && !keys.just_pressed(KeyCode::F12)
        && capture.is_none()
        && owner.is_some_and(|owner| owner.gameplay() || owner.photo())
    {
        rig.reduce_motion = !rig.reduce_motion;
    }
    if *shown == Some(rig.reduce_motion) && !speech.is_changed() {
        return;
    }
    *shown = Some(rig.reduce_motion);
    for mut label in &mut labels {
        label.0 = speech.label(motion_message(rig.reduce_motion));
    }
}

pub(crate) fn pose(
    (keys, time, studio): (Res<ButtonInput<KeyCode>>, Res<Time>, Res<Studio>),
    capture: Option<Res<Capture>>,
    player: Single<&Transform, With<crate::Player>>,
    mut rig: ResMut<PhotoCameraRig>,
) {
    // The editor has its own camera, so opening it leaves photo mode.
    if studio.open || capture.is_some() {
        if rig.active {
            rig.active = false;
        }
        return;
    }
    let facing = player.rotation * Vec3::Z;
    let entry_yaw = wrap(facing.x.atan2(facing.z) + PHOTO_ENTRY_YAW_RAD);
    if keys.just_pressed(KeyCode::Escape) {
        rig.active = false;
        return;
    }
    if keys.just_pressed(KeyCode::F10) {
        rig.active = !rig.active;
        if rig.active {
            rig.yaw = entry_yaw;
            rig.boom_spring.reset();
        }
        return;
    }
    if !rig.active {
        return;
    }
    if keys.just_pressed(KeyCode::Backspace) {
        rig.reset();
        rig.yaw = entry_yaw;
    }
    let dt = time.delta_secs().clamp(0., LONGEST_STEP_S);
    let held = |less, more| (f32::from(keys.pressed(more)) - f32::from(keys.pressed(less))) * dt;
    let turn = (held(KeyCode::Comma, KeyCode::Period) + held(KeyCode::KeyA, KeyCode::KeyD))
        .clamp(-dt, dt)
        * PHOTO_TURN_RAD_PER_S;
    let tilt = (held(KeyCode::PageDown, KeyCode::PageUp) + held(KeyCode::KeyS, KeyCode::KeyW))
        .clamp(-dt, dt)
        * PHOTO_TURN_RAD_PER_S;
    let reach = held(KeyCode::Home, KeyCode::End) * PHOTO_REACH_MPS;
    rig.nudge(turn, tilt, reach);
    let focal = rig.focal_mm + held(KeyCode::Minus, KeyCode::Equal) * PHOTO_FOCAL_MM_PER_S;
    rig.set_focal_mm(focal);
    // Reduced motion shows no roll, so the keys must not store one to jump to later.
    if !rig.reduce_motion {
        let roll =
            rig.roll_deg + held(KeyCode::BracketLeft, KeyCode::BracketRight) * PHOTO_ROLL_DEG_PER_S;
        rig.set_roll_deg(roll);
    }
}

/// A root UI node that photo mode took off the screen.
#[derive(Component)]
pub(crate) struct Unseen;

/// Only the camera controls and F1 card survive Photo mode.
#[derive(Component)]
pub(crate) struct PhotoOverlay;

type ShownRoot = (
    With<Node>,
    Without<ChildOf>,
    Without<Unseen>,
    Without<PhotoOverlay>,
);

/// Points gameplay UI roots at no camera while photo mode is on. The panels keep
/// their own `Visibility`, so each comes back as its owner left it.
pub(crate) fn clear_view(
    mut commands: Commands,
    rig: Res<PhotoCameraRig>,
    keys: Res<ButtonInput<KeyCode>>,
    mut overlays: Query<&mut Visibility, With<PhotoOverlay>>,
    shown: Query<Entity, ShownRoot>,
    unseen: Query<Entity, With<Unseen>>,
) {
    // The screenshot is taken from this frame's primary window.
    for mut visibility in &mut overlays {
        visibility.set_if_neq(if rig.active && keys.just_pressed(KeyCode::F12) {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
    if rig.active {
        for root in &shown {
            commands
                .entity(root)
                .insert((Unseen, UiTargetCamera(Entity::PLACEHOLDER)));
        }
    } else {
        for root in &unseen {
            commands.entity(root).remove::<(Unseen, UiTargetCamera)>();
        }
    }
}

#[derive(Component)]
pub(crate) struct ViewButton(pub View);

#[derive(Component)]
pub(crate) struct FramingButton;

pub(crate) fn buttons(
    parent: &mut ChildSpawnerCommands,
    speech: &Speech,
    top: i32,
    telephoto_at: [i32; 2],
) {
    let mut button = |[x, y]: [i32; 2], width, label, view| {
        let mut control = parent.spawn((
            Node {
                position_type: PositionType::Absolute,
                left: px(x),
                top: px(y),
                width: px(width),
                height: px(30),
                ..default()
            },
            BackgroundColor(INK),
            FramingButton,
        ));
        if let Some(view) = view {
            control.insert(ViewButton(view));
        }
        control.observe(click).with_children(|button| {
            button.spawn(row(label, 14., Color::WHITE, [6, 6], width - 11));
        });
    };
    for (i, (view, _, key)) in (0..).zip(View::ALL) {
        let label = format!("{} {}", i + 1, speech.label(key));
        button([16 + i * 84, top], 77, label, Some(view));
    }
    // Nominal full-frame equivalent. A wall may shorten the effective lens.
    button(
        telephoto_at,
        110,
        format!("5 {} 120mm", speech.label("studio-view-face")),
        None,
    );
}

fn click(
    click: On<PointerClick>,
    buttons: Query<Option<&ViewButton>, With<FramingButton>>,
    studio: Res<Studio>,
    mut framing: ResMut<Framing>,
) {
    if studio.open
        && click.button == PointerButton::Primary
        && let Ok(button) = buttons.get(click.entity)
    {
        if let Some(button) = button {
            framing.choose(button.0);
        } else {
            framing.toggle_telephoto();
        }
    }
}

type ButtonParts = (
    Option<&'static ViewButton>,
    &'static mut BackgroundColor,
    &'static Children,
);

/// 1–4 select the stock views. 5 toggles telephoto and frames the face.
pub(crate) fn choose(
    keys: Res<ButtonInput<KeyCode>>,
    studio: Res<Studio>,
    mut framing: ResMut<Framing>,
    mut buttons: Query<ButtonParts, With<FramingButton>>,
    mut labels: Query<&mut TextColor>,
) {
    if !studio.open {
        return;
    }
    if let Some((view, ..)) = View::ALL.into_iter().find(|v| keys.just_pressed(v.1)) {
        framing.choose(view);
    } else if keys.just_pressed(KeyCode::Digit5) {
        framing.toggle_telephoto();
    }
    for (button, mut plate, children) in &mut buttons {
        let active = button.map_or(framing.telephoto, |button| button.0 == framing.view);
        let [back, ink] = if active {
            [LIME, INK]
        } else {
            [Color::srgb_u8(36, 39, 55), Color::WHITE]
        };
        plate.set_if_neq(BackgroundColor(back));
        for &child in children {
            if let Ok(mut color) = labels.get_mut(child) {
                color.set_if_neq(TextColor(ink));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Player;
    use crate::live::tests::{client, frame, press, sim};
    use KeyCode::*;

    const FRAME_MS: u64 = 16;

    fn tap(app: &mut App, key: KeyCode) {
        press(app, key);
        frame(app, FRAME_MS);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    fn settle(app: &mut App) {
        for _ in 0..30 {
            frame(app, FRAME_MS);
        }
        assert_eq!(app.world().resource::<Framing>().progress, 1.);
    }

    fn camera(app: &mut App) -> Transform {
        let world = app.world_mut();
        *world
            .query_filtered::<&Transform, With<Chase>>()
            .single(world)
            .unwrap()
    }

    fn camera_lens(app: &mut App) -> &PerspectiveProjection {
        let world = app.world_mut();
        let projection = world
            .query_filtered::<&Projection, With<Chase>>()
            .single(world)
            .unwrap();
        match projection {
            Projection::Perspective(lens) => lens,
            _ => panic!("expected perspective camera"),
        }
    }

    fn camera_fov_deg(app: &mut App) -> f32 {
        camera_lens(app).fov.to_degrees()
    }

    fn chase(app: &mut App) -> [f32; 2] {
        let world = app.world_mut();
        let chase = world.query::<&Chase>().single(world).unwrap();
        [chase.yaw, chase.distance]
    }

    fn player(app: &mut App) -> Transform {
        let world = app.world_mut();
        *world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap()
    }

    fn photo_client() -> App {
        let mut app = client();
        register(&mut app);
        frame(&mut app, FRAME_MS);
        app
    }

    fn photo(app: &App) -> PhotoCameraRig {
        *app.world().resource()
    }

    fn unseen(app: &mut App) -> [usize; 2] {
        let world = app.world_mut();
        let roots = world
            .query_filtered::<Entity, (With<Node>, Without<ChildOf>)>()
            .iter(world)
            .count();
        let unseen = world
            .query::<(&Unseen, &UiTargetCamera)>()
            .iter(world)
            .count();
        [roots, unseen]
    }

    #[test]
    fn photo_mode_leaves_replay_unchanged() {
        let run = |photo: bool| {
            let mut app = photo_client();
            let initial = chase(&mut app);
            // Walk for the same 60 frames in both clients. The stick still drives
            // the actor while WASD belongs to the photo camera.
            let pad = crate::live::tests::plug(&mut app, "Xbox");
            let mut digests = vec![];
            for i in 0..90 {
                if photo && i == 10 {
                    press(&mut app, ArrowLeft);
                    press(&mut app, ArrowUp);
                }
                if photo && i == 61 {
                    let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
                    keys.release(ArrowLeft);
                    keys.release(ArrowUp);
                }
                match i {
                    5 => crate::live::tests::push(&mut app, pad, Vec2::Y),
                    65 => crate::live::tests::push(&mut app, pad, Vec2::ZERO),
                    _ => {}
                }
                // On, adjusted while walking, off, on again.
                if photo && matches!(i, 10 | 60 | 70) {
                    press(&mut app, F10);
                    frame(&mut app, FRAME_MS);
                    app.world_mut()
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .release(F10);
                } else if photo && (20..50).contains(&i) {
                    let keys = [
                        KeyA,
                        KeyD,
                        KeyW,
                        KeyS,
                        Comma,
                        Period,
                        PageUp,
                        PageDown,
                        Home,
                        End,
                        Minus,
                        Equal,
                        BracketLeft,
                        BracketRight,
                        Backspace,
                    ];
                    let key = keys[i % keys.len()];
                    press(&mut app, key);
                    frame(&mut app, FRAME_MS);
                    app.world_mut()
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .release(key);
                } else {
                    frame(&mut app, FRAME_MS);
                }
                assert_eq!(chase(&mut app), initial, "chase changed on frame {i}");
                digests.push((sim(&app).tick(), sim(&app).digest().unwrap()));
            }
            assert_eq!(photo_active(&app), photo);
            let chase = chase(&mut app);
            crate::live::tests::assert_replay(&app);
            (digests, chase, player(&mut app))
        };
        let (plain, posed) = (run(false), run(true));
        assert_ne!(plain.0[0], plain.0[89], "the walk must reach the journal");
        assert_eq!(plain, posed);
    }

    fn photo_active(app: &App) -> bool {
        photo(app).active
    }

    #[test]
    fn photo_mode_owns_the_lens_and_clears_the_hud_until_it_is_left() {
        let mut app = photo_client();
        let before = (camera(&mut app), camera_fov_deg(&mut app));
        let [roots, hidden] = unseen(&mut app);
        assert!(roots > 0 && hidden == 0);

        tap(&mut app, F10);
        assert_eq!(unseen(&mut app), [roots, roots - 1]); // camera hint remains
        assert_ne!(camera(&mut app), before.0);
        let fov = thin_lens_vfov_rad(PHOTO_DEFAULT_FOCAL_MM).to_degrees();
        assert!((camera_fov_deg(&mut app) - fov).abs() < 1e-3);
        // It opens on the face, not on the back the gameplay camera shows.
        assert!(seen(&mut app).z > 0.);

        press(&mut app, Equal);
        frame(&mut app, FRAME_MS);
        assert!(photo(&app).focal_mm > PHOTO_DEFAULT_FOCAL_MM);
        assert!(camera_fov_deg(&mut app) < fov);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(Equal);

        tap(&mut app, F10);
        assert_eq!(unseen(&mut app), [roots, 0]);
        assert_eq!((camera(&mut app), camera_fov_deg(&mut app)), before);
    }

    #[test]
    fn roll_keys_store_nothing_while_reduced_motion_hides_the_roll() {
        let mut app = photo_client();
        tap(&mut app, F10);
        let roll = |app: &mut App, key| {
            press(app, key);
            for _ in 0..10 {
                frame(app, FRAME_MS);
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
            photo(app).roll_deg
        };
        let chosen = roll(&mut app, BracketRight);
        assert!(chosen > 0.);
        app.world_mut()
            .resource_mut::<PhotoCameraRig>()
            .reduce_motion = true;
        for key in [BracketLeft, BracketRight, BracketRight] {
            assert_eq!(roll(&mut app, key), chosen);
            assert_eq!(photo(&app).effective_roll_deg(), 0.);
        }
        // Turning it off returns to the roll the player last saw, and the keys work.
        app.world_mut()
            .resource_mut::<PhotoCameraRig>()
            .reduce_motion = false;
        assert_eq!(photo(&app).effective_roll_deg(), chosen);
        assert!(roll(&mut app, BracketLeft) < chosen);
    }

    #[test]
    fn the_editor_takes_the_camera_from_photo_mode() {
        let mut app = photo_client();
        tap(&mut app, F10);
        assert!(photo_active(&app));
        tap(&mut app, KeyK);
        assert!(!photo_active(&app));
        assert_eq!(unseen(&mut app)[1], 0);
        // The editor is open, so F10 must not take the camera back.
        tap(&mut app, F10);
        assert!(!photo_active(&app));
        settle(&mut app);
        assert!((camera_fov_deg(&mut app) - FULL_FOV_DEG).abs() < 1e-3);
    }

    /// The eye as the traveler sees it: right, up and forward of the feet.
    fn seen(app: &mut App) -> Vec3 {
        let player = player(app);
        player.rotation.inverse() * (camera(app).translation - player.translation)
    }

    #[test]
    fn the_editor_opens_on_the_full_view_and_every_view_settles_on_its_own_pose() {
        let mut app = client();
        tap(&mut app, KeyK);
        settle(&mut app);
        assert_eq!(app.world().resource::<Framing>().view, View::Full);
        let mut poses = vec![seen(&mut app)];
        for (view, key, _) in View::ALL {
            tap(&mut app, key);
            settle(&mut app);
            let shot = view.shot();
            let feet = player(&mut app);
            let facing = feet.rotation * Vec3::Z;
            let target = Shot {
                yaw: facing.x.atan2(facing.z) + shot.yaw,
                ..shot
            };
            // Exact, not close: nothing may creep once the ease has ended.
            assert_eq!(app.world().resource::<Framing>().shown, Some(target));
            let world = app.world();
            let pose = target.place(feet.translation, world.resource::<Valley>());
            assert_eq!(camera(&mut app), pose, "{view:?}");
            assert!(
                (camera_fov_deg(&mut app) - view.fov_deg()).abs() < 1e-3,
                "{view:?}: {}",
                camera_fov_deg(&mut app)
            );
            poses.push(seen(&mut app));
        }
        let opened = poses.remove(0);
        assert_eq!(opened, poses[0]);
        let [full, bust, face, back] = poses[..] else {
            unreachable!()
        };
        // Three views stand in front of the traveler and one behind.
        assert!(full.z > 1. && bust.z > 0.5 && face.z > 0.5 && back.z < -1.);
        // The full view is a three-quarter one, and the rear view is square on.
        assert!(full.x > 1. && back.x.abs() < 0.01, "{full} {back}");
        let reach = [full, bust, face, back].map(|p| p.xz().length());
        assert!(reach[2] < reach[1] - 0.3 && reach[1] < reach[0] - 0.8);
        for (i, a) in poses.iter().enumerate() {
            for b in &poses[i + 1..] {
                assert!((a.xz().length() - b.xz().length()).abs() > 0.05);
                assert!((a.y - b.y).abs() > 0.05, "{a} {b}");
                assert!(a.distance(*b) > 0.4, "{a} {b}");
            }
        }
    }

    #[test]
    fn every_change_of_view_eases_in_bounded_finite_steps() {
        let shots = [View::Full, View::Bust, View::Face, View::Back];
        let game = Shot {
            yaw: 0.39,
            reach: 4.,
            eye: 1.7,
            look: 1.25,
            side: 0.84,
        };
        let place = |s: Shot| Quat::from_rotation_y(s.yaw) * Vec3::Z * s.reach + Vec3::Y * s.eye;
        for a in shots {
            for b in shots {
                for heading in [0., 1.4, 3.1, -3.1] {
                    let mut f = Framing::default();
                    f.advance(true, heading, 1., game, 1.);
                    f.choose(a);
                    while f.progress < 1. || f.recut {
                        f.advance(true, heading, 1., game, 0.016);
                    }
                    f.choose(b);
                    let mut last = f.shown.unwrap();
                    let nearest = a.shot().reach.min(b.shot().reach);
                    let mut frames = 0;
                    while f.progress < 1. || f.recut {
                        let shot = f.advance(true, heading, 1., game, 0.016).unwrap();
                        assert!(place(shot).is_finite());
                        // Round the traveler, never through them.
                        assert!(shot.reach >= nearest - 1e-4, "{a:?} {b:?} {shot:?}");
                        let step = place(shot).distance(place(last));
                        assert!(step < 0.75, "{a:?} {b:?} jumped {step}");
                        last = shot;
                        frames += 1;
                    }
                    assert_eq!(frames, 20);
                    assert_eq!(last.yaw, heading + b.shot().yaw);
                }
            }
        }
        // Zero-length and stalled frames neither divide by zero nor skip ahead.
        let mut f = Framing::default();
        assert_eq!(f.advance(true, 0., 1., game, 0.), Some(game));
        let stalled = f.advance(true, 0., 1., game, 9.).unwrap();
        assert!(f.progress < 0.16 && stalled.reach > 3.8, "{stalled:?}");
        // Choosing again mid-ease starts from the pose on screen.
        f.choose(View::Back);
        let turned = f.advance(true, 0., 1., game, 0.).unwrap();
        assert!((turned.reach - stalled.reach).abs() < 1e-5);
        assert!((turned.yaw - stalled.yaw).abs() < 1e-5);
    }

    #[test]
    fn closing_the_editor_restores_the_gameplay_camera_exactly() {
        let mut app = client();
        let mut baseline = client();
        // Keep the whole orbit clear. A wall on the return arc deliberately
        // extends recovery past the pose ease, covered by the handoff test.
        for scene in [&mut app, &mut baseline] {
            scene.world_mut().resource_mut::<Valley>().houses.clear();
        }
        let before = chase(&mut app);
        tap(&mut app, KeyK);
        frame(&mut baseline, FRAME_MS);
        for key in [Digit3, Digit4] {
            tap(&mut app, key);
            frame(&mut baseline, FRAME_MS);
        }
        // Orbit and zoom the view. The gameplay camera must not notice.
        let settled = seen(&mut app);
        for key in [ArrowLeft, ArrowDown] {
            press(&mut app, key);
            for _ in 0..20 {
                frame(&mut app, FRAME_MS);
                frame(&mut baseline, FRAME_MS);
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        }
        assert!(seen(&mut app).distance(settled) > 0.3);
        assert_eq!(chase(&mut app), before);
        tap(&mut app, KeyK);
        frame(&mut baseline, FRAME_MS);
        assert_ne!(camera(&mut app), camera(&mut baseline));
        for _ in 0..30 {
            frame(&mut app, FRAME_MS);
            frame(&mut baseline, FRAME_MS);
        }
        assert_eq!(camera(&mut app), camera(&mut baseline));
        assert!((camera_fov_deg(&mut app) - CHASE_FOV_DEG).abs() < 1e-4);
        assert_eq!(app.world().resource::<Framing>().shown, None);
        assert_eq!(chase(&mut app), before);
        assert_eq!(
            sim(&app).digest().unwrap(),
            sim(&baseline).digest().unwrap()
        );
        // Reopening forgets the last view and its orbit.
        tap(&mut app, KeyK);
        settle(&mut app);
        let framing = app.world().resource::<Framing>();
        assert_eq!(
            (framing.view, framing.orbit, framing.zoom),
            (View::Full, 0., 1.)
        );
    }

    #[test]
    fn the_closed_editor_and_a_running_capture_leave_the_camera_alone() {
        for capture in [false, true] {
            let mut app = client();
            let mut baseline = client();
            if capture {
                app.insert_resource(Capture::marker());
                tap(&mut app, KeyK);
                frame(&mut baseline, FRAME_MS);
                assert!(app.world().resource::<Studio>().open);
            }
            for key in [Digit1, Digit2, Digit3, Digit4, Digit5, ArrowLeft, ArrowDown] {
                tap(&mut app, key);
                // The baseline shares the gameplay arrows but no number keys.
                if matches!(key, ArrowLeft | ArrowDown) {
                    tap(&mut baseline, key);
                } else {
                    frame(&mut baseline, FRAME_MS);
                }
                assert_eq!(camera(&mut app), camera(&mut baseline), "{key:?}");
            }
            assert_eq!(chase(&mut app), chase(&mut baseline));
            assert_eq!(app.world().resource::<Framing>().shown, None);
        }
    }

    #[test]
    fn views_never_reach_the_journal_while_walking() {
        let walk = |views: bool| {
            let mut app = client();
            if views {
                tap(&mut app, KeyK);
            } else {
                frame(&mut app, FRAME_MS);
            }
            press(&mut app, KeyW);
            for i in 0..90 {
                if views && i % 9 == 0 {
                    press(&mut app, View::ALL[i / 9 % 4].1);
                    press(&mut app, ArrowRight);
                }
                frame(&mut app, FRAME_MS);
                assert!(camera(&mut app).is_finite());
                if i % 9 == 4 {
                    for (_, key, _) in View::ALL {
                        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
                        keys.release(key);
                        keys.release(ArrowRight);
                    }
                }
            }
            (sim(&app).digest().unwrap(), player(&mut app))
        };
        assert_eq!(walk(true), walk(false));
    }

    #[test]
    fn a_turning_traveler_swings_the_view_round_smoothly() {
        let game = Shot::default();
        let mut f = Framing::default();
        for _ in 0..30 {
            f.advance(true, 0., 1., game, 0.016);
        }
        let before = f.shown.unwrap();
        let first = f.advance(true, 2., 1., game, 0.016).unwrap();
        assert!((first.yaw - before.yaw).abs() < 0.1);
        let mut last = first.yaw;
        for _ in 0..60 {
            let yaw = f.advance(true, 2., 1., game, 0.016).unwrap().yaw;
            assert!(yaw >= last - 1e-5 && yaw < last + 0.2, "{last} {yaw}");
            last = yaw;
        }
        assert_eq!(last, 2. + View::Full.shot().yaw);
        // Turning round past the seam takes the short way.
        for _ in 0..60 {
            let yaw = f.advance(true, -2.2, 1., game, 0.016).unwrap().yaw;
            let step = wrap(yaw - last);
            assert!((-1e-5..0.2).contains(&step), "{step}");
            last = yaw;
        }
        assert_eq!(last, -2.2 + View::Full.shot().yaw);
    }

    /// Opens on the full view, then changes to the face view mid-walk.
    fn change_view_while_walking(fps: f32, truth: f32, mut heading: impl FnMut() -> f32) {
        let game = Shot::default();
        let dt = fps.recip();
        let mut f = Framing::default();
        for _ in 0..fps as i32 {
            f.advance(true, heading(), 1., game, dt);
        }
        f.choose(View::Face);
        let mut last = f.shown.unwrap();
        // One spare frame for rounding in the sum of the steps.
        for _ in 0..(EASE_S * fps).ceil() as i32 + 1 {
            let shot = f.advance(true, heading(), 1., game, dt).unwrap();
            assert!(shot.reach <= last.reach + 1e-5, "{fps} fps stalled");
            assert!(wrap(shot.yaw - last.yaw).abs() < 0.05, "{fps} fps jumped");
            last = shot;
        }
        assert_eq!(f.progress, 1., "{fps} fps never settled");
        let face = View::Face.shot();
        // Settled and still walking, the picture holds steady.
        for _ in 0..fps as i32 {
            let shot = f.advance(true, heading(), 1., game, dt).unwrap();
            assert_eq!(f.progress, 1.);
            assert_eq!(
                Shot {
                    yaw: face.yaw,
                    ..shot
                },
                face
            );
            let off = wrap(shot.yaw - truth - face.yaw).abs();
            assert!(off < 0.01, "{fps} fps, {off} rad off");
            assert!(wrap(shot.yaw - last.yaw).abs() < 0.003, "{fps} fps shakes");
            last = shot;
        }
        // Standing still, it lands on the exact heading.
        for _ in 0..fps as i32 {
            f.advance(true, truth, 1., game, dt);
        }
        assert_eq!(f.shown.unwrap().yaw, truth + face.yaw);
    }

    #[test]
    fn a_shaking_heading_never_stalls_a_change_of_view() {
        for fps in [120., 144., 240.] {
            for truth in [0., 1.4, PI - 0.01] {
                let mut side = 0.03;
                change_view_while_walking(fps, truth, || {
                    side = -side;
                    wrap(truth + side)
                });
                // The heading connected play gets from whole-millimetre steps.
                let way = Vec2::new(truth.sin(), truth.cos());
                let (mut walked, mut at) = (0., Vec2::ZERO);
                change_view_while_walking(fps, truth, || {
                    walked += 3000. / fps;
                    let next = (way * walked).round();
                    let step = next - at;
                    at = next;
                    step.x.atan2(step.y)
                });
            }
        }
    }

    #[test]
    fn views_scale_with_the_height_of_the_rig() {
        let mut app = client();
        let world = app.world_mut();
        let actor = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let rest = |y| RestGlobalTransform(GlobalTransform::from_xyz(0., y, 0.));
        let head = world.spawn(rest(HEAD_M)).id();
        let rig = world
            .spawn((
                ChildOf(actor),
                PlayerRig,
                Transform::from_scale(Vec3::splat(0.9)),
                RestWorldTransform::default(),
                HeadBoneEntity(head),
            ))
            .id();
        tap(&mut app, KeyK);
        settle(&mut app);
        let full = View::Full.shot().reach;
        let reach = |app: &App| app.world().resource::<Framing>().shown.unwrap().reach;
        assert!((reach(&app) - full * 0.9).abs() < 1e-4);
        // A broken rig falls back or clamps. It never yields a wild camera.
        for (y, limits) in [
            (f32::NAN, [full, full]),
            (900., [full * 1.6, full * 1.8]),
            (0., [full * 0.45, full * 0.55]),
        ] {
            app.world_mut().entity_mut(head).insert(rest(y));
            frame(&mut app, FRAME_MS);
            assert!((limits[0]..=limits[1]).contains(&reach(&app)), "{y}");
            assert!(camera(&mut app).is_finite());
        }
        app.world_mut().entity_mut(rig).despawn();
        frame(&mut app, FRAME_MS);
        assert_eq!(reach(&app), full);
    }

    #[test]
    fn no_view_stands_inside_a_house_or_under_the_ground() {
        let app = client();
        let valley = app.world().resource::<Valley>();
        let mut shortened = 0;
        for house in &valley.houses {
            let base = Vec3::from_array(house.base.metres()).xz();
            let half = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 2000.)).xz();
            for side in 0..4 {
                let out = Vec2::from_angle(side as f32 * PI / 2.).round();
                let at = base + out * (half + Vec2::splat(0.5));
                if !valley.clear(at) {
                    continue;
                }
                let feet = valley.point(at);
                for (view, ..) in View::ALL {
                    for turn in 0..16 {
                        let mut shot = view.shot();
                        shot.yaw = turn as f32 * TAU / 16.;
                        let eye = shot.place(feet, valley);
                        assert!(eye.is_finite());
                        let eye = eye.translation;
                        assert!((eye.xz() - base).abs().cmpgt(half).any(), "{view:?} {eye}");
                        assert!(eye.y > valley.point(eye.xz()).y + 0.2);
                        shortened += usize::from(eye.xz().distance(at) < shot.reach - 0.1);
                    }
                }
            }
        }
        assert!(shortened > 50, "{shortened}");
    }

    #[test]
    fn both_locales_name_every_view() {
        let [en, ja] = ["en-US", "ja-JP"].map(|tag| {
            let speech = Speech::new(tag);
            View::ALL.map(|(_, _, key)| speech.label(key))
        });
        assert_eq!(en, ["FULL", "BUST", "FACE", "BACK"]);
        for (en, ja) in en.iter().zip(&ja) {
            assert!(en != ja && !ja.contains("studio-"), "{en} {ja}");
            assert!(en.len().max(ja.len()) <= 8);
        }
    }

    #[test]
    fn optical_portrait_fov_targets_distance_compensation_and_tight_wall_fallback() {
        assert_eq!(View::Full.fov_deg(), 38.);
        assert_eq!(View::Back.fov_deg(), 38.);
        assert_eq!(View::Bust.fov_deg(), 25.);
        assert_eq!(View::Face.fov_deg(), 17.);

        // Distance-compensated reach preserves framed subject height:
        // r' * tan(FOV_1 / 2) == r_0 * tan(55 deg / 2).
        let base_tan = (CHASE_FOV_DEG.to_radians() * 0.5).tan();
        for (view, base_r) in [
            (View::Full, 2.45),
            (View::Bust, 1.2),
            (View::Face, 0.7),
            (View::Back, 2.35),
        ] {
            let shot = view.shot();
            let framed = shot.reach * (view.fov_rad() * 0.5).tan();
            let expected = base_r * base_tan;
            assert!(
                (framed - expected).abs() < 1e-4,
                "{view:?}: {framed} vs {expected}"
            );
            assert!(
                shot.reach > base_r,
                "{view:?} must pull back for narrower portrait FOV"
            );
        }

        // Tight-wall fallback widens FOV cleanly when boom() clamps, capped at CHASE_FOV_DEG.
        let face = View::Face.shot();
        let face_fov = View::Face.fov_rad();
        assert_eq!(
            tight_wall_fov_rad(face_fov, face.reach, face.reach),
            face_fov
        );
        let mid_clamped = face.reach * 0.5;
        let mid_fov = tight_wall_fov_rad(face_fov, face.reach, mid_clamped);
        assert!(mid_fov > face_fov && mid_fov < CHASE_FOV_DEG.to_radians());
        assert!(
            ((mid_clamped * (mid_fov * 0.5).tan()) - (face.reach * (face_fov * 0.5).tan())).abs()
                < 1e-4
        );
        // At the original 55-deg distance (0.7 m) or closer, FOV caps at CHASE_FOV_DEG.
        let tight_fov = tight_wall_fov_rad(face_fov, face.reach, 0.7);
        assert!((tight_fov.to_degrees() - CHASE_FOV_DEG).abs() < 1e-3);
        let extreme_fov = tight_wall_fov_rad(face_fov, face.reach, NEAREST_M);
        assert!((extreme_fov.to_degrees() - CHASE_FOV_DEG).abs() < 1e-4);

        // Default chase camera remains 55 deg untouched when K is closed.
        let mut app = client();
        assert!((camera_fov_deg(&mut app) - CHASE_FOV_DEG).abs() < 1e-4);
    }

    fn wall_camera(gap_mm: i32, yaw: f32) -> (App, Entity) {
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .remove(0);
        wall.base = elnath_sim::PositionMm([0, 0, gap_mm + 500]);
        wall.size_mm = [2_000, 3_000, 1_000];
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Studio>()
            .init_resource::<Framing>()
            .insert_resource(Valley {
                id: crate::REGION,
                ground: crate::HeightMap::new(3, 3, 1.),
                houses: vec![wall],
            })
            .add_systems(Update, crate::follow);
        register(&mut app);
        let traveler = app.world_mut().spawn((Player, Transform::default())).id();
        app.world_mut().spawn((
            Chase { yaw, distance: 4. },
            Transform::default(),
            Projection::default(),
        ));
        (app, traveler)
    }

    #[test]
    fn wall_gaps_keep_the_chase_eye_outside_and_preserve_yaw() {
        for gap_mm in [310, 380, 450, 460, 600] {
            let gap = gap_mm as f32 / 1000.;
            for yaw in [PI, PI / 2., 0.] {
                let (mut app, _) = wall_camera(gap_mm, yaw);
                app.update();
                let pose = camera(&mut app);
                let reach = pose.translation.xz().length();
                assert!(pose.is_finite() && reach > 0. && pose.translation.z < gap);
                if yaw == PI {
                    assert!((reach - 4.).abs() < 1e-5);
                } else if yaw == 0. {
                    assert!((reach - (gap - BOOM_SKIN_M)).abs() < 1e-5);
                } else {
                    assert!(reach >= CHASE_NEAREST_M - 1e-5);
                }
                let rotation = Quat::from_rotation_y(yaw);
                let back = rotation * Vec3::Z;
                assert!(pose.translation.xz().normalize().dot(back.xz()) > 0.9999);
                // The chase aims over the shoulder, 21% of the boom to the right.
                let aim = rotation * Vec3::new(0.21, 0., -1.);
                assert!(pose.forward().xz().normalize().dot(aim.xz().normalize()) > 0.9999);
            }
        }
    }

    #[test]
    fn stepping_away_from_a_wall_never_jumps_the_boom() {
        // A long wall, so no ray leaves past its end.
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .remove(0);
        wall.base = elnath_sim::PositionMm([0, 0, 500]);
        wall.size_mm = [40_000, 3_000, 1_000];
        let valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![wall],
        };
        // From facing into the wall, through along it, to turned away from it.
        for degrees in [-90_f32, -45., -12., -6., 0., 6., 12.] {
            let back = Quat::from_rotation_y(PI / 2. + degrees.to_radians()) * Vec3::Z;
            let reach = |gap_mm: i32| {
                let from = Vec3::NEG_Z * (gap_mm as f32 / 1000.);
                boom(&valley, from, back, 4., CHASE_NEAREST_M)
            };
            for gap_mm in 310..1_600 {
                let (near, far) = (reach(gap_mm), reach(gap_mm + 1));
                assert!(
                    (near - far).abs() < 0.05,
                    "{degrees} deg, {gap_mm} mm: {near} -> {far}"
                );
                // Even parallel, the probe now gives the next turn room.
                // Moving away must release that compression monotonically.
                assert!(
                    degrees < 0. || far >= near - 1e-5,
                    "{degrees} deg, {gap_mm} mm"
                );
            }
            if degrees >= 0. {
                assert_eq!(reach(1_600), 4.);
            }
        }
        // The padding still holds the boom off a wall it heads into.
        let into = |gap: f32| boom(&valley, Vec3::NEG_Z * gap, Vec3::Z, 4., CHASE_NEAREST_M);
        assert!((into(2.) - (2. - Valley::HOUSE_CLEARANCE_M - BOOM_WALL_MARGIN_M)).abs() < 1e-5);
    }

    #[test]
    fn orbiting_a_close_corner_keeps_the_eye_clear_without_a_one_frame_snap() {
        // Just 1 cm outside the padded wall. Sweep into both corners and back.
        let (app, _) = wall_camera(460, 0.);
        let valley = app.world().resource::<Valley>();
        let (base, half) = valley.house_bounds().next().unwrap();
        let mut worst = 0_f32;
        for sign in [-1., 1.] {
            let mut spring = BoomSpring::default();
            let mut previous: Option<Vec2> = None;
            for tick in (-500..=400).chain((-500..400).rev()) {
                let yaw = sign * (90. - tick as f32 * 0.1).to_radians();
                let back = Quat::from_rotation_y(yaw) * Vec3::Z;
                let limit = boom(valley, Vec3::ZERO, back, 4., CHASE_NEAREST_M);
                let reach = spring.reach(4., limit, 1. / 60.);
                let eye = back.xz() * reach;
                // Check the entire sight line, even when the eye is beyond the corner.
                let at_side = ((half.x + BOOM_SKIN_M) / eye.x.abs()).min(1.);
                assert!(eye.y * at_side <= base.y - half.y - BOOM_SKIN_M + 1e-5);
                if let Some(last) = previous {
                    worst = worst.max(eye.distance(last));
                } else {
                    assert_eq!(reach, 4.);
                }
                previous = Some(eye);
            }
        }
        println!("largest corner step: {worst} m");
        assert!(worst < 0.1, "{worst} m");
    }

    #[test]
    fn gameplay_orbit_at_wall_corners_stays_smooth_across_chase_zoom() {
        // Match live::sample's held arrow speed. Start in open space, pass
        // through parallel, turn into the wall and retrace the same arc.
        let mut worst_ratio = 0_f32;
        for hz in [30, 60, 144] {
            let dt = std::time::Duration::from_secs_f64(1. / f64::from(hz));
            let step = 1.8 * dt.as_secs_f32();
            let frames = ((PI / 2.) / step).floor() as i32;
            for zoom in 3..=13 {
                let wanted = zoom as f32;
                let mut worst = 0_f32;
                let mut horizontal = 0_f32;
                for sign in [-1., 1.] {
                    let (mut app, _) = wall_camera(460, 0.);
                    let world = app.world_mut();
                    let mut chase = world.query::<(&mut Chase, &Transform)>();
                    let mut previous: Option<Vec3> = None;
                    for tick in (-frames..=frames).chain((-frames..frames).rev()) {
                        let world = app.world_mut();
                        *chase.single_mut(world).unwrap().0 = Chase {
                            yaw: sign * (PI / 2. - tick as f32 * step),
                            distance: wanted,
                        };
                        world.resource_mut::<Time>().advance_by(dt);
                        app.update();
                        let eye = chase.single(app.world()).unwrap().1.translation;
                        assert!(eye.is_finite());
                        // The entire sight line must clear the near face until
                        // it passes the side of this two-metre-wide wall.
                        let at_side = ((1. + BOOM_SKIN_M) / eye.x.abs()).min(1.);
                        assert!(eye.z * at_side <= 0.46 - BOOM_SKIN_M + 1e-5);
                        if let Some(last) = previous {
                            worst = worst.max(eye.distance(last));
                            horizontal = horizontal.max(eye.xz().distance(last.xz()));
                        } else {
                            assert!((eye.xz().length() - wanted).abs() < 1e-5);
                        }
                        previous = Some(eye);
                    }
                }
                println!("{hz} Hz, {zoom} m: {worst:.7} m (XZ {horizontal:.7} m)");
                // Compare with the natural travel of a full-radius orbit.
                worst_ratio = worst_ratio.max(worst / (wanted * step));
            }
        }
        assert!(
            worst_ratio < 1.8,
            "corner step was {worst_ratio} times free travel"
        );
    }

    #[test]
    fn photo_entry_teleport_and_recovery_keep_yaw_at_zero_reach() {
        photo_wall_recovery(None);
    }

    #[test]
    fn photo_page_up_preserves_yaw_and_pitch_at_the_wall_and_on_recovery() {
        photo_wall_recovery(Some(PageUp));
    }

    #[test]
    fn photo_page_down_preserves_yaw_and_pitch_at_the_wall_and_on_recovery() {
        photo_wall_recovery(Some(PageDown));
    }

    fn photo_wall_recovery(tilt: Option<KeyCode>) {
        let (mut app, traveler) = wall_camera(10, 0.);
        press(&mut app, F10);
        if let Some(key) = tilt {
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
            press(&mut app, key);
        }
        let pitch = match tilt {
            Some(PageUp) => 1.,
            Some(PageDown) => -1.,
            _ => 0.,
        } * PHOTO_TURN_RAD_PER_S
            * FRAME_MS as f32
            / 1000.;
        let yaw = Quat::from_rotation_y(PHOTO_ENTRY_YAW_RAD);
        let expected = yaw * Quat::from_rotation_x(-pitch);
        let full = PHOTO_DEFAULT_REACH_M * pitch.cos();
        let mut step = |x| {
            app.world_mut()
                .get_mut::<Transform>(traveler)
                .unwrap()
                .translation
                .x = x;
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(FRAME_MS));
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
            assert!(photo_active(&app));
            let pose = camera(&mut app);
            let reach = pose.translation.xz().distance(Vec2::new(x, 0.));
            // The spring changes elevation during recovery, but never heading.
            assert!(pose.right().dot(yaw * Vec3::X) > 0.99999, "{pose:?}");
            if pitch == 0. || reach == 0. || (reach - full).abs() < 1e-5 {
                assert!(pose.rotation.dot(expected).abs() > 0.99999, "{pose:?}");
            }
            reach
        };
        // First enter against the wall, then teleport back to it from
        // full reach. Both recoveries must retain the original heading.
        for _ in 0..2 {
            assert_eq!(step(0.), 0.);
            let first = step(5.);
            assert!(first > 0. && first < full);
            let mut reach = first;
            for _ in 0..300 {
                reach = step(5.);
            }
            assert!((reach - full).abs() < 1e-5);
        }
    }

    #[test]
    fn backing_into_the_near_plane_margin_does_not_drop_a_parallel_boom_at_once() {
        let (app, _) = wall_camera(0, 0.);
        let valley = app.world().resource::<Valley>();
        let mut previous = 4.;
        let mut spring = BoomSpring::default();
        for gap_mm in (10..=1_100).rev() {
            let from = Vec3::NEG_Z * (gap_mm as f32 / 1000.);
            let limit = boom(valley, from, Vec3::X, 4., CHASE_NEAREST_M);
            let reach = spring.reach(4., limit, 1. / 60.);
            assert!((0.0..=previous).contains(&reach));
            assert!(
                previous - reach < 0.05,
                "{gap_mm} mm: {previous} -> {reach}"
            );
            previous = reach;
        }
        assert_eq!(previous, 0.);
        for _ in 0..300 {
            let reach = spring.reach(4., 4., 1. / 60.);
            assert!((previous..=4.).contains(&reach) && reach - previous < 0.08);
            previous = reach;
        }
        assert_eq!(previous, 4.);
    }

    #[test]
    fn a_centimetre_gap_protects_the_near_plane_then_restores_the_lens() {
        let (mut app, traveler) = wall_camera(10, PI / 2.);
        let original = camera_lens(&mut app).near;
        app.update();
        let pose = camera(&mut app);
        let tight = camera_lens(&mut app);
        let half_height = tight.near * (tight.fov * 0.5).tan();
        for x in [-1., 1.] {
            for y in [-1., 1.] {
                let corner = Vec3::new(
                    x * half_height * tight.aspect_ratio,
                    y * half_height,
                    -tight.near,
                );
                assert!(pose.transform_point(corner).z < 0.01);
            }
        }
        assert!(tight.near > 0. && tight.near < original);
        app.world_mut()
            .get_mut::<Transform>(traveler)
            .unwrap()
            .translation
            .z = -1.;
        app.update();
        assert_eq!(camera_lens(&mut app).near, original);
    }

    #[test]
    fn coincident_chase_eye_and_focus_keep_the_requested_heading() {
        let (mut app, _) = wall_camera(0, PI / 2.);
        app.update();
        let pose = camera(&mut app);
        assert_eq!(pose.translation.xz(), Vec2::ZERO);
        assert!(pose.forward().dot(Vec3::NEG_X) > 0.9999);
    }

    #[test]
    fn closing_an_obstructed_editor_passes_recovery_to_the_clear_chase() {
        let (mut app, _) = wall_camera(950, PI);
        let step = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(FRAME_MS));
            app.update();
            camera(app).translation.xz().length()
        };
        assert_eq!(step(&mut app), 4.);
        app.world_mut().resource_mut::<Studio>().open = true;
        for _ in 0..30 {
            step(&mut app);
        }
        assert!(step(&mut app) < 1.);
        app.world_mut().resource_mut::<Studio>().open = false;
        // The twentieth 16 ms frame completes the 320 ms ease.
        for _ in 0..19 {
            step(&mut app);
        }
        assert!(app.world().resource::<Framing>().shown.is_some());
        let last = camera(&mut app);
        let before = last.translation.xz().length();
        let mut reach = step(&mut app);
        assert!(app.world().resource::<Framing>().shown.is_none());
        // Height and shoulder arrive with the reach, not one frame later.
        let first = camera(&mut app);
        let moved = first.translation.distance(last.translation);
        let turned = first.rotation.angle_between(last.rotation).to_degrees();
        assert!(moved < 0.06 && turned < 2., "{moved} m, {turned} deg");
        assert!(
            before < 2. && (before..before + 0.1).contains(&reach),
            "{before} -> {reach}"
        );
        for _ in 0..320 {
            let next = step(&mut app);
            assert!((reach..=4.).contains(&next) && next - reach < 0.1);
            reach = next;
        }
        assert_eq!(reach, 4.);
    }

    #[test]
    fn gameplay_follow_clamps_on_entry_and_glides_after_dodge_and_photo_return() {
        use std::time::Duration;
        for hz in [30, 60, 144] {
            let dt = Duration::from_secs_f64(1. / f64::from(hz));
            let hitch = Duration::from_millis(250);
            let (mut app, traveler) = wall_camera(950, 0.);
            let mut step = |x, z, elapsed, toggle| {
                let feet = Vec3::new(x, 0., z);
                app.world_mut()
                    .get_mut::<Transform>(traveler)
                    .unwrap()
                    .translation = feet;
                app.world_mut().resource_mut::<Time>().advance_by(elapsed);
                if toggle {
                    press(&mut app, F10);
                }
                app.update();
                app.world_mut()
                    .resource_mut::<ButtonInput<KeyCode>>()
                    .reset_all();
                let eye = camera(&mut app);
                assert!(eye.is_finite(), "{hz} Hz");
                assert!(eye.translation.x.abs() > 1. || eye.translation.z < 0.95);
                (eye.translation.xz().distance(feet.xz()), photo_active(&app))
            };
            assert_eq!(step(2., 0., dt, false), (4., false));
            let blocked = step(0., 0., hitch, false).0;
            assert!((blocked - CHASE_NEAREST_M).abs() < 1e-5);
            // Dodge sideways past the center ray, but still within a whisker.
            assert!(step(1.6, 0., dt, false).0 <= blocked + 1e-5);
            let leaving = step(2., 0., dt, false).0;
            assert!(leaving > blocked && leaving < 4.);
            assert!(step(2., 0., dt, true).1);
            let (returned, active) = step(0., 0., hitch, true);
            assert!(!active && returned <= blocked + 1e-5);
            let mut previous = returned;
            for frame in 0..5 * hz {
                let elapsed = if frame == 3 { hitch } else { dt };
                let reach = step(2., 0., elapsed, false).0;
                assert!(
                    (previous..=4.).contains(&reach),
                    "{hz} Hz: {previous} -> {reach}"
                );
                if frame <= 3 {
                    assert!(reach > previous && reach < 4.);
                }
                previous = reach;
            }
            assert_eq!(previous, 4.);
            // The physical face is only 0.50 m away here.
            assert!((step(0., 0.45, dt, false).0 - (0.50 - BOOM_SKIN_M)).abs() < 1e-5);
        }
    }

    #[test]
    fn gameplay_boom_sweep_allocates_nothing() {
        let mut app = client();
        let feet = player(&mut app).translation;
        let valley = app.world().resource::<Valley>();
        let directions: [_; 64] =
            std::array::from_fn(|i| Quat::from_rotation_y(i as f32 * TAU / 64.) * Vec3::Z);
        let start = std::time::Instant::now();
        let allocations = crate::heap::allocs(|| {
            for _ in 0..64 {
                for back in directions {
                    std::hint::black_box(boom(valley, feet, back, 4., CHASE_NEAREST_M));
                }
            }
        });
        println!("4096 boom queries: {:?}", start.elapsed());
        assert_eq!(allocations, 0);
    }

    #[test]
    fn boom_three_ray_whiskers_detect_lateral_wall_corners() {
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .into_iter()
            .next()
            .unwrap();
        wall.base = elnath_sim::PositionMm([1_000, 0, 2_000]);
        wall.size_mm = [1_000, 3_000, 1_000];
        let valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![wall],
        };
        // Wall forbidden X span in Valley::clear is [1.0 - 0.95, 1.0 + 0.95] = [0.05, 1.95],
        // Z span is [2.0 - 0.95, 2.0 + 0.95] = [1.05, 2.95].
        // Shooting along +Z from x = -0.10 leaves the center ray clear (x = -0.10 < 0.05),
        // while the +0.28 m lateral whisker reaches x = +0.18 > 0.05 and detects the corner.
        let origin = Vec3::new(-0.10, 0., 0.);
        let back = Vec3::Z;
        let wanted = 3.2;
        assert!((1..=32).all(|i| valley.clear(Vec2::new(origin.x, wanted * i as f32 / 32.))));
        let clamped = boom(&valley, origin, back, wanted, NEAREST_M);
        assert!(
            clamped < 1.3,
            "lateral whisker must detect corner: {clamped}"
        );

        // Farther laterally (> 0.28 m clearance from the wall margin), all 3 whiskers pass.
        let wide_origin = Vec3::new(-0.35, 0., 0.);
        assert_eq!(boom(&valley, wide_origin, back, wanted, NEAREST_M), wanted);

        // Sliding past either free corner eases the reach, in 1 mm steps.
        let reach = |x_mm: i32| {
            let from = Vec3::X * (x_mm as f32 / 1000.);
            boom(&valley, from, back, wanted, NEAREST_M)
        };
        for x_mm in -400..2_400 {
            let (here, next) = (reach(x_mm), reach(x_mm + 1));
            assert!((here - next).abs() < 0.035, "{x_mm} mm: {here} -> {next}");
        }
        // The whisker is fully in before the center ray meets the padding.
        let held = reach(1_000);
        assert!(held < 0.9);
        for x_mm in 50..=1_950 {
            assert_eq!(reach(x_mm), held, "{x_mm} mm");
        }
        assert_eq!([reach(-400), reach(2_400)], [wanted; 2]);

        // At a slant the bend between a whisker's two segments can cross the
        // side of the wall. Sweep past both corners at every chase heading.
        let mut worst = (0_f32, 0., 0);
        for degrees in [0_f32, 15., 18., 20., 22., 25., 30.] {
            let slant = Quat::from_rotation_y(degrees.to_radians()) * Vec3::Z;
            let reach = |x_mm: i32| {
                let from = Vec3::new(x_mm as f32 / 1000., 0., 0.7);
                boom(&valley, from, slant, 4., CHASE_NEAREST_M)
            };
            for x_mm in -3_500..3_000 {
                let step = (reach(x_mm) - reach(x_mm + 1)).abs();
                if step > worst.0 {
                    worst = (step, degrees, x_mm);
                }
            }
            assert_eq!(reach(1_000), CHASE_NEAREST_M, "{degrees} deg");
            assert_eq!([reach(-3_500), reach(3_000)], [4.; 2], "{degrees} deg");
        }
        let (step, degrees, x_mm) = worst;
        println!("largest 1 mm step: {step} m at {degrees} deg, {x_mm} mm");
        assert!(step < 0.05, "{step} m at {degrees} deg, {x_mm} mm");
    }

    #[test]
    fn zooming_in_at_a_wall_preserves_the_effective_reach() {
        let mut spring = BoomSpring::default();
        assert_eq!(spring.reach(8., 2., 0.), 2.);
        assert_eq!(spring.reach(4., 2., 0.), 2.);
        assert_eq!(spring.reach(1., 1., 0.), 1.);
        assert_eq!(spring.reach(4., 4., 0.), 4.);
    }

    #[test]
    fn telephoto_spring_recovery_clears_a_ridge_between_ground_probes() {
        let mut valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 4, 2.),
            houses: vec![],
        };
        // The crest at z = 4 m falls halfway between clear probes at 3.875 and 4.125 m.
        valley.ground.data_mut()[6..9].fill(1.35);
        let pose = Transform::from_xyz(1., 1.55, 3.375);
        let head = pose.translation - Vec3::Z * 2.5;
        let fov = FACE_FOV_DEG.to_radians();
        let mut spring = BoomSpring::default();
        spring.reach(1.25, 0., 0.); // Start fully compressed.
        let mut min_gap = f32::INFINITY;
        let mut place = |valley: &Valley| {
            telephoto(
                pose,
                fov,
                head,
                TELEPHOTO_STRENGTH,
                valley,
                &mut spring,
                1. / 60.,
            )
        };
        for _ in 0..180 {
            let (camera, lens) = place(&valley);
            let eye = camera.translation;
            min_gap = min_gap.min(eye.y - valley.point(eye.xz()).y);
            assert_eq!(eye.xy(), pose.translation.xy());
            let span = (eye.z - head.z) * (lens * 0.5).tan();
            assert!((span - 2.5 * (fov * 0.5).tan()).abs() < 1e-6);
        }
        println!("Minimum ridge clearance during recovery: {min_gap:.6} m");
        assert!((0.25..0.251).contains(&min_gap));

        valley.ground.data_mut().fill(0.);
        let first = place(&valley).0.translation.z;
        assert!((3.875..4.).contains(&first));
        for _ in 0..240 {
            place(&valley);
        }
        assert!((place(&valley).0.translation.z - 4.625).abs() < 1e-5);
    }

    #[test]
    fn boom_spring_clamps_inward_immediately_and_recovers_outward_without_overshoot() {
        let mut spring = BoomSpring::default();
        assert_eq!(spring.step(1., 0.016), 1.);

        // Inward occlusion clamps immediately to target with zero outward velocity.
        let mut pull_in = spring;
        assert_eq!(pull_in.step(0.3, 1. / 60.), 0.3);
        assert_eq!(pull_in.velocity, 0.);

        // Slow critically-damped outward recovery: barely moves in 0.045 s (< 5%),
        // then smoothly converges over ~tau_out without ever overshooting target.
        let early_out = pull_in.step(1., 0.045);
        let early_out_fraction = (early_out - 0.3) / (1. - 0.3);
        assert!(
            early_out_fraction < 0.05,
            "pull-out must resist popping: {early_out_fraction}"
        );

        // Step at 60 Hz for 3 seconds: monotonic, zero overshoot, exact settle at 1.0.
        let mut prev = early_out;
        for _ in 0..180 {
            let now = pull_in.step(1., 1. / 60.);
            assert!(now >= prev - 1e-6 && now <= 1., "{prev} -> {now}");
            prev = now;
        }
        assert!(prev > 0.99, "pull-out should settle near 1.0: {prev}");
    }

    #[test]
    fn sudden_wall_occlusion_never_renders_inside_wall_across_dt_spikes() {
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .into_iter()
            .next()
            .unwrap();
        // Wall centered at Z = 2.05 m, half-depth 0.5 m + clear margin 0.45 m =>
        // blocked starting at Z = 1.10 m => boom() clamps 3.2 m to ~0.9 m.
        wall.base = elnath_sim::PositionMm([0, 0, 2_050]);
        wall.size_mm = [2_000, 3_000, 1_000];
        let clear_valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        };
        let blocked_valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![wall],
        };
        let shot = Shot {
            yaw: 0.,
            reach: 3.2,
            eye: 1.4,
            look: 1.3,
            side: 0.,
        };
        let feet = Vec3::ZERO;
        let expected_clamped = boom(&blocked_valley, feet, Vec3::Z, shot.reach, NEAREST_M);
        assert!(
            expected_clamped < 1.0,
            "fixture must clamp ~3.2 m -> ~0.9 m: {expected_clamped}"
        );

        for dt in [0.0, 1. / 60., 0.25, 1.0] {
            let mut spring = BoomSpring::default();
            // Start fully unobstructed at 3.2 m.
            let (open_tf, open_fov) = shot.place_with_lens(
                feet,
                &clear_valley,
                View::Bust.fov_rad(),
                &mut spring,
                1. / 60.,
            );
            assert!((open_tf.translation.xz().length() - 3.2).abs() < 1e-4);
            assert!((open_fov - View::Bust.fov_rad()).abs() < 1e-5);

            // Suddenly encounter wall at dt: rendered reach must clamp immediately to <= raw_reach.
            let (blocked_tf, blocked_fov) =
                shot.place_with_lens(feet, &blocked_valley, View::Bust.fov_rad(), &mut spring, dt);
            let rendered_reach = blocked_tf.translation.xz().length();
            assert!(
                rendered_reach <= expected_clamped + 1e-5,
                "dt={dt}: rendered {rendered_reach} m exceeds unobstructed {expected_clamped} m"
            );
            assert!(
                (rendered_reach - expected_clamped).abs() < 1e-4,
                "dt={dt}: rendered {rendered_reach} m vs expected {expected_clamped} m"
            );
            assert!(
                blocked_fov > open_fov,
                "dt={dt}: tight-wall fallback must widen FOV immediately on clamp"
            );
            // Spring state must be synchronized to the clamped ratio with zero velocity.
            assert_eq!(spring.velocity, 0., "dt={dt}");
            assert!(
                (spring.current.unwrap() - expected_clamped / shot.reach).abs() < 1e-5,
                "dt={dt}"
            );

            // Clearing the wall recovers smoothly outward (zero movement on dt == 0,
            // strictly monotonic and bounded <= shot.reach for positive dt).
            let (recover_tf, _) =
                shot.place_with_lens(feet, &clear_valley, View::Bust.fov_rad(), &mut spring, dt);
            let recovered_reach = recover_tf.translation.xz().length();
            if dt == 0.0 {
                assert!((recovered_reach - expected_clamped).abs() < 1e-4);
            } else {
                assert!(
                    recovered_reach > expected_clamped && recovered_reach <= shot.reach + 1e-5,
                    "dt={dt}: recovered {recovered_reach} m"
                );
            }
        }
    }

    #[test]
    fn thin_lens_vfov_matches_35mm_full_frame_sensor_across_24_to_135mm() {
        // Exact 24 mm sensor height thin-lens vertical FOV: 2 * atan(12 / f).
        let fov_24 = thin_lens_vfov_rad(24.0).to_degrees();
        let fov_50 = thin_lens_vfov_rad(50.0).to_degrees();
        let fov_85 = thin_lens_vfov_rad(85.0).to_degrees();
        let fov_135 = thin_lens_vfov_rad(135.0).to_degrees();
        assert!((fov_24 - 53.1301).abs() < 1e-3, "{fov_24}");
        assert!((fov_50 - 26.9915).abs() < 1e-3, "{fov_50}");
        assert!((fov_85 - 16.0713).abs() < 1e-3, "{fov_85}");
        assert!((fov_135 - 10.1592).abs() < 1e-3, "{fov_135}");
        assert!(fov_24 > fov_50 && fov_50 > fov_85 && fov_85 > fov_135);

        // Out-of-range and non-finite focal lengths clamp cleanly.
        assert_eq!(thin_lens_vfov_rad(8.0), thin_lens_vfov_rad(24.0));
        assert_eq!(thin_lens_vfov_rad(400.0), thin_lens_vfov_rad(135.0));
        assert_eq!(thin_lens_vfov_rad(f32::NAN), thin_lens_vfov_rad(50.0));
        assert_eq!(thin_lens_vfov_rad(f32::INFINITY), thin_lens_vfov_rad(50.0));
    }

    #[test]
    fn photo_camera_rig_enforces_roll_tether_wall_collision_guides_and_reduce_motion() {
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .into_iter()
            .next()
            .unwrap();
        wall.base = elnath_sim::PositionMm([0, 0, 2_200]);
        wall.size_mm = [2_000, 3_000, 1_000];
        let clear_valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        };
        let blocked_valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![wall],
        };

        let mut rig = PhotoCameraRig::default();
        assert_eq!(rig.guide, CompositionGuide::None);
        assert_eq!(rig.guide.grid_lines(), None);
        rig.cycle_guide();
        assert_eq!(rig.guide, CompositionGuide::RuleOfThirds);
        let thirds = rig.guide.grid_lines().unwrap();
        assert!((thirds[0] - 1.0 / 3.0).abs() < 1e-6 && (thirds[1] - 2.0 / 3.0).abs() < 1e-6);
        rig.cycle_guide();
        assert_eq!(rig.guide, CompositionGuide::GoldenRatio);
        let golden = rig.guide.grid_lines().unwrap();
        assert!((golden[0] + golden[1] - 1.0).abs() < 1e-6);
        rig.cycle_guide();
        assert_eq!(rig.guide, CompositionGuide::None);

        // Roll clamps to ±45 deg and zeroes out under reduce_motion.
        rig.set_roll_deg(90.0);
        assert_eq!(rig.roll_deg, 45.0);
        assert_eq!(rig.effective_roll_deg(), 45.0);
        rig.set_roll_deg(-120.0);
        assert_eq!(rig.roll_deg, -45.0);
        rig.reduce_motion = true;
        assert_eq!(rig.effective_roll_deg(), 0.0);
        assert_eq!(rig.effective_roll_rad(), 0.0);
        rig.reduce_motion = false;

        // 3D tether distance never exceeds 6.0 m even with extreme reach + vertical offset.
        rig.yaw = 0.0;
        rig.pitch = 0.7;
        rig.reach_m = 50.0;
        rig.vertical_offset_m = 10.0;
        rig.set_focal_mm(85.0);
        let feet = Vec3::ZERO;
        let head = Vec3::new(0.0, HEAD_M, 0.0);
        let open_pose = rig.place(feet, head, Vec3::Z, &clear_valley, 1. / 60.);
        assert!(open_pose.transform.is_finite());
        assert!(
            open_pose.tether_distance_m <= PHOTO_MAX_TETHER_M + 1e-4,
            "{}",
            open_pose.tether_distance_m
        );
        assert!((open_pose.vfov_rad - thin_lens_vfov_rad(85.0)).abs() < 1e-6);

        // Wall occlusion clamps immediately via boom() so the camera never enters a building.
        rig.pitch = 0.0;
        rig.vertical_offset_m = 0.0;
        rig.reach_m = 5.0;
        let expected_wall_limit = boom(&blocked_valley, head, Vec3::Z, 5.0, PHOTO_MIN_REACH_M);
        let blocked_pose = rig.place(feet, head, Vec3::Z, &blocked_valley, 1. / 60.);
        assert!(
            blocked_pose.transform.translation.xz().length() <= expected_wall_limit + 1e-4,
            "camera entered wall: {} > {}",
            blocked_pose.transform.translation.xz().length(),
            expected_wall_limit
        );

        // Under reduce_motion, clearing the wall snaps cleanly without slow spring lag.
        rig.reduce_motion = true;
        let snapped_pose = rig.place(feet, head, Vec3::Z, &clear_valley, 1. / 60.);
        assert!((snapped_pose.transform.translation.xz().length() - 5.0).abs() < 1e-4);
        // Roll is suppressed under reduce_motion (camera up aligns with +Y on level pitch).
        let cam_up = snapped_pose.transform.rotation * Vec3::Y;
        assert!(cam_up.y > 0.999, "reduce_motion must zero roll: {cam_up}");

        // Reset restores defaults while preserving active and reduce_motion flags.
        rig.active = true;
        rig.reset();
        assert!(rig.active);
        assert!(rig.reduce_motion);
        assert_eq!(rig.focal_mm, PHOTO_DEFAULT_FOCAL_MM);
        assert_eq!(rig.roll_deg, 0.0);
        assert_eq!(rig.reach_m, PHOTO_DEFAULT_REACH_M);
    }

    #[test]
    fn gaze_anchor_enforces_1_8m_minimum_without_cross_eye() {
        let head = Vec3::new(1.0, 1.45, -2.0);
        // Close-up wide-angle lens at 0.55 m pushes virtual gaze anchor out to 1.8 m along the exact ray.
        let close_eye = head + Vec3::new(0.0, 0.0, 0.55);
        let close = GazeAnchor::resolve(head, close_eye, Vec3::Z);
        assert!((close.lens_distance_m - 0.55).abs() < 1e-5);
        assert_eq!(close.effective_distance_m, GAZE_ANCHOR_MIN_DISTANCE_M);
        assert!((close.target.distance(head) - GAZE_ANCHOR_MIN_DISTANCE_M).abs() < 1e-5);
        assert!((close.target - (head + Vec3::Z * 1.8)).length() < 1e-5);

        // Telephoto lens at 3.6 m keeps the exact camera position as the gaze target.
        let far_eye = head + Vec3::new(0.6, 0.2, 3.5);
        let far = GazeAnchor::resolve(head, far_eye, Vec3::Z);
        assert!((far.lens_distance_m - far_eye.distance(head)).abs() < 1e-5);
        assert_eq!(far.effective_distance_m, far.lens_distance_m);
        assert!((far.target - far_eye).length() < 1e-5);

        // Coincident or non-finite camera positions fall back along subject forward at >= 1.8 m.
        for bad_eye in [head, Vec3::splat(f32::NAN)] {
            let fallback = GazeAnchor::resolve(head, bad_eye, Vec3::X);
            assert!(fallback.target.is_finite());
            assert!((fallback.target.distance(head) - GAZE_ANCHOR_MIN_DISTANCE_M).abs() < 1e-5);
        }
    }

    #[test]
    fn photo_camera_rig_is_strictly_presentation_only_with_zero_replay_impact() {
        let mut with_photo = client();
        let mut baseline = client();
        let mut rig = PhotoCameraRig {
            active: true,
            focal_mm: 35.0,
            roll_deg: 18.0,
            guide: CompositionGuide::GoldenRatio,
            look_at_lens: true,
            ..Default::default()
        };
        for i in 0..30 {
            frame(&mut with_photo, FRAME_MS);
            frame(&mut baseline, FRAME_MS);
            let feet = player(&mut with_photo).translation;
            let head = feet + Vec3::Y * HEAD_M;
            let valley = with_photo.world().resource::<Valley>();
            rig.nudge(0.05, if i % 2 == 0 { 0.01 } else { -0.01 }, 0.02);
            let pose = rig.place(feet, head, Vec3::Z, valley, 1. / 60.);
            assert!(pose.transform.is_finite());
            assert!(pose.gaze.unwrap().effective_distance_m >= GAZE_ANCHOR_MIN_DISTANCE_M);
        }
        assert_eq!(chase(&mut with_photo), chase(&mut baseline));
        assert_eq!(
            sim(&with_photo).digest().unwrap(),
            sim(&baseline).digest().unwrap()
        );
    }

    #[test]
    fn opposed_shots_keep_local_side() {
        let valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        };
        for yaw in [0., PI] {
            for side in [-0.5, 0.5] {
                let shot = Shot {
                    yaw,
                    reach: 1.,
                    eye: 2.,
                    look: 2.,
                    side,
                };
                let pose = shot.place_at_reach(Vec3::ZERO, &valley, 1.);
                let (eye, aim) = if yaw == 0. {
                    (Vec3::new(0., 2., 1.), Vec3::new(side, 0., -1.))
                } else {
                    (Vec3::new(0., 2., -1.), Vec3::new(-side, 0., 1.))
                };
                let forward = pose.rotation * Vec3::NEG_Z;
                assert!(
                    pose.translation.distance(eye) <= 1e-5,
                    "yaw={yaw} side={side}: translation {} expected {eye}",
                    pose.translation
                );
                assert!(
                    forward.distance(aim.normalize()) <= 1e-5,
                    "yaw={yaw} side={side}: forward {forward} expected {}",
                    aim.normalize()
                );
            }
        }
    }
}
