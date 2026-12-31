//! Wind sway for scenery: tree crowns, tufts, hanging lanterns and banners.
//! Presentation only. Each pose depends on the wind and the clock alone, so a
//! frozen clock holds it and no frame rate can make it drift.
use crate::atmosphere::{EnvironmentWind, MAX_WIND_MPS};
use bevy::prelude::*;
use std::f32::consts::{FRAC_PI_2, TAU};

/// How a prop is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hold {
    /// Boughs and leaves above a joint in the trunk.
    Crown,
    /// A bush or grass tuft standing on its roots.
    Tuft,
    /// A lantern on a hook, free to swing any way.
    Lantern,
    /// Cloth on a bracket arm along the local Z axis of its pose.
    Banner,
}

struct Give {
    /// Steady turn in a wind far above `SWAY_MPS`.
    lean_rad: f32,
    /// Swing to either side of the lean at `SWAY_MPS` and above.
    flutter_rad: f32,
    /// One flutter. Divides the hourly wrap of `Time::elapsed_secs_wrapped`,
    /// and still does after stretching by `CROSS_PERIOD`.
    period_s: f32,
}

/// Air speed at which a prop nears its full lean.
const SWAY_MPS: f32 = 6.;
/// The sideways flutter is slower and half as wide, so tips trace loops.
const CROSS_PERIOD: f32 = 1.25;
const CROSS_SHARE: f32 = 0.5;
/// Radians of phase per metre east and south. Neighbours move out of step.
const PHASE_PER_M: Vec2 = Vec2::new(1.1, 0.7);
/// Maximum total delta time integrated in one call so frame-rate spikes stay O(1).
const MAX_STEP_S: f32 = 1.0;
/// Clamped substep ceiling for critically damped spring integration.
const MAX_SPRING_SUBSTEP_S: f32 = 1.0 / 30.0;
/// Exponent beyond which `exp(-omega * dt)` is negligible (`< 5e-18`), avoiding `Inf * 0.0`.
const DECAY_SNAP_LIMIT: f32 = 40.0;
/// Solution to `(1 + x) * exp(-x) = 0.5` for critically damped half-life conversion.
const HALF_LIFE_OMEGA: f32 = 1.678_347;
/// Default natural angular frequency (rad/s) for critically damped wind sway.
const DEFAULT_SWAY_OMEGA_RAD_S: f32 = 8.0;
/// Number of articulated links in a short hanging cord (lanterns, tassels, coat cords).
pub(crate) const CORD_LINKS: usize = 3;
/// Clamped substep ceiling for the 3-pendulum short-cord solver.
const MAX_CORD_SUBSTEP_S: f32 = 1.0 / 60.0;
/// Mass-weighted Gauss-Seidel projection iterations per cord substep before top-down lock.
const CORD_CONSTRAINT_ITERS: usize = 7;
const MIN_LINK_LENGTH_M: f32 = 1e-3;
const MIN_MASS_KG: f32 = 1e-3;
const DEFAULT_GRAVITY_MPS2: f32 = 9.81;
const DEFAULT_CORD_DAMPING_HZ: f32 = 2.5;
const DEFAULT_CORD_WIND_DRAG: f32 = 1.4;
const MIN_DIR_LEN_SQ: f32 = 1e-12;

impl Hold {
    const fn give(self) -> Give {
        let (lean_rad, flutter_rad, period_s) = match self {
            Self::Crown => (0.075, 0.035, 3.),
            Self::Tuft => (0.07, 0.035, 1.2),
            Self::Lantern => (0.2, 0.1, 1.5),
            Self::Banner => (0.14, 0.02, 1.5),
        };
        Give {
            lean_rad,
            flutter_rad,
            period_s,
        }
    }

    /// The largest turn from rest in any wind.
    pub(crate) const fn limit_rad(self) -> f32 {
        let give = self.give();
        give.lean_rad + give.flutter_rad
    }
}

/// A prop that turns about a fixed point, and the pose it takes in still air.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sway {
    pub hold: Hold,
    pub rest: Transform,
    /// World position that never moves. Parts of one prop share it, and so
    /// share a phase.
    pub pivot: Vec3,
}

impl Sway {
    /// `pivot` is in the local space of `rest`.
    pub(crate) fn new(hold: Hold, rest: Transform, pivot: Vec3) -> Self {
        Self {
            hold,
            rest,
            pivot: rest.transform_point(pivot),
        }
    }

    pub(crate) fn pose(&self, velocity: Vec3, seconds: f32) -> Transform {
        self.pose_from_turn(turn(WindFrame::new(velocity, seconds).as_ref(), self))
    }

    pub(crate) fn pose_from_turn(&self, turn: Vec3) -> Transform {
        let mut pose = self.rest;
        // Still air returns the exact rest pose, without rounding.
        if turn != Vec3::ZERO && turn.is_finite() {
            pose.rotate_around(self.pivot, Quat::from_scaled_axis(turn));
        }
        pose
    }
}

/// What every prop of one hold shares in a frame.
#[derive(Clone, Copy)]
struct Beat {
    /// Steady turn in this wind. A banner leans by its own bearing instead.
    lean: f32,
    /// Flutter at this wind strength.
    swing: f32,
    /// Flutter angles at this time, before each prop adds its phase.
    main: f32,
    cross: f32,
}

/// The wind and clock terms of [`Sway`], worked out once for all props. Each
/// float operation keeps its order, so poses do not move by a bit.
struct WindFrame {
    air: Vec3,
    downwind: Vec3,
    side: Vec3,
    /// Indexed by `Hold as usize`.
    beats: [Beat; 4],
}

impl WindFrame {
    /// `None` for a wind that is not finite. Props then rest.
    fn new(velocity: Vec3, seconds: f32) -> Option<Self> {
        if !velocity.is_finite() {
            return None;
        }
        // Clamp each axis first: the length of a huge vector overflows.
        let air = sanitize_wind(velocity);
        let speed = air.length();
        let strength = (speed / SWAY_MPS).min(1.);
        let downwind = air.normalize_or_zero();
        let beats = [Hold::Crown, Hold::Tuft, Hold::Lantern, Hold::Banner].map(|hold| {
            let Give {
                lean_rad,
                flutter_rad,
                period_s,
            } = hold.give();
            Beat {
                lean: lean_rad * (speed / SWAY_MPS).tanh(),
                swing: flutter_rad * strength,
                main: TAU * seconds / period_s,
                cross: TAU * seconds / (period_s * CROSS_PERIOD),
            }
        });
        Some(Self {
            air,
            downwind,
            side: downwind.cross(Vec3::Y) * CROSS_SHARE,
            beats,
        })
    }
}

/// World rotation axis scaled by the angle in radians.
fn turn(frame: Option<&WindFrame>, sway: &Sway) -> Vec3 {
    let Some(frame) = frame else {
        return Vec3::ZERO;
    };
    let beat = frame.beats[sway.hold as usize];
    let phase = sway.pivot.xz().dot(PHASE_PER_M);
    let wave = |angle: f32| beat.swing * (angle + phase).sin();
    if sway.hold == Hold::Banner {
        // Positive X at the hem, below the pivot, is a positive turn about Z.
        let across = frame.air.dot(sway.rest.rotation * Vec3::X);
        let lean = sway.hold.give().lean_rad * (across / SWAY_MPS).tanh();
        return sway.rest.rotation * Vec3::Z * (lean + wave(beat.main));
    }
    let tilt = frame.downwind * (beat.lean + wave(beat.main)) + frame.side * wave(beat.cross);
    let tilt = tilt.clamp_length_max(sway.hold.limit_rad());
    // The free end moves downwind: up from roots, down from a hook.
    let free = if sway.hold == Hold::Lantern {
        Vec3::NEG_Y
    } else {
        Vec3::Y
    };
    free.cross(tilt)
}

fn sanitize_wind(velocity: Vec3) -> Vec3 {
    if !velocity.is_finite() {
        return Vec3::ZERO;
    }
    let max = Vec3::splat(MAX_WIND_MPS);
    velocity
        .with_y(0.0)
        .clamp(-max, max)
        .clamp_length_max(MAX_WIND_MPS)
}

fn substep_plan(dt_s: f32, max_substep_s: f32) -> Option<(u32, f32)> {
    if !dt_s.is_finite() || dt_s <= 0.0 {
        return None;
    }
    let clamped = dt_s.min(MAX_STEP_S);
    let steps = (clamped / max_substep_s).ceil().max(1.0) as u32;
    Some((steps, clamped / steps as f32))
}

/// Exact analytic step of the critically damped ODE `u'' + 2*w*u' + w^2*u = 0`.
///
/// From rest (`velocity == 0`) toward a fixed `target`, the trajectory is strictly
/// monotonic with zero overshoot for any positive `omega` and `dt`. With non-zero
/// initial velocity (e.g. after retargeting mid-motion), a critically damped system
/// can cross the new target at most once before decaying monotonically without oscillation.
fn step_critically_damped_axis(
    value: f32,
    velocity: f32,
    target: f32,
    omega: f32,
    dt: f32,
) -> (f32, f32) {
    let u = value - target;
    let x = omega * dt;
    if x >= DECAY_SNAP_LIMIT {
        return (target, 0.0);
    }
    let decay = (-x).exp();
    let c2 = velocity + omega * u;
    let next_u = (u + c2 * dt) * decay;
    let next_v = (velocity - omega * c2 * dt) * decay;
    if next_u.is_finite() && next_v.is_finite() {
        (target + next_u, next_v)
    } else {
        (target, 0.0)
    }
}

/// Scalar critically damped spring using exact exponential integration.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct CriticallyDampedSpring {
    pub value: f32,
    pub velocity: f32,
}

#[cfg_attr(not(test), allow(dead_code))]
impl CriticallyDampedSpring {
    pub(crate) const fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
        }
    }

    /// Natural angular frequency `omega` (rad/s) whose critically damped step halves in `half_life_s`.
    pub(crate) fn omega_from_half_life(half_life_s: f32) -> f32 {
        if !half_life_s.is_finite() || half_life_s <= 1e-4 {
            return HALF_LIFE_OMEGA / 1e-4;
        }
        HALF_LIFE_OMEGA / half_life_s
    }

    /// Advances the spring toward `target` with clamped substepping and unconditional stability.
    ///
    /// Monotonic with zero overshoot from rest toward a fixed target; when retargeted with
    /// retained velocity, exhibits a bounded critically damped response (at most one target
    /// crossing, no oscillation).
    pub(crate) fn step(&mut self, target: f32, omega_rad_s: f32, dt_s: f32) -> f32 {
        if !target.is_finite() {
            if !self.value.is_finite() {
                self.value = 0.0;
            }
            self.velocity = 0.0;
            return self.value;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.value = target;
            self.velocity = 0.0;
            return self.value;
        }
        if !omega_rad_s.is_finite() || omega_rad_s <= 0.0 {
            self.velocity = 0.0;
            return self.value;
        }
        let Some((steps, sub_dt)) = substep_plan(dt_s, MAX_SPRING_SUBSTEP_S) else {
            return self.value;
        };
        for _ in 0..steps {
            let (v, dv) =
                step_critically_damped_axis(self.value, self.velocity, target, omega_rad_s, sub_dt);
            self.value = v;
            self.velocity = dv;
        }
        self.value
    }
}

/// 3D vector critically damped spring using exact exponential integration per axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CriticallyDampedSpring3 {
    pub value: Vec3,
    pub velocity: Vec3,
}

impl CriticallyDampedSpring3 {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn new(value: Vec3) -> Self {
        Self {
            value,
            velocity: Vec3::ZERO,
        }
    }

    /// Advances all three axes toward `target` with clamped substepping.
    ///
    /// Monotonic with zero overshoot from rest toward a fixed target; when retargeted with
    /// retained velocity, each axis exhibits a bounded critically damped response (at most
    /// one target crossing, no oscillation).
    pub(crate) fn step(&mut self, target: Vec3, omega_rad_s: f32, dt_s: f32) -> Vec3 {
        if !target.is_finite() {
            if !self.value.is_finite() {
                self.value = Vec3::ZERO;
            }
            self.velocity = Vec3::ZERO;
            return self.value;
        }
        if !self.value.is_finite() || !self.velocity.is_finite() {
            self.value = target;
            self.velocity = Vec3::ZERO;
            return self.value;
        }
        if !omega_rad_s.is_finite() || omega_rad_s <= 0.0 {
            self.velocity = Vec3::ZERO;
            return self.value;
        }
        let Some((steps, sub_dt)) = substep_plan(dt_s, MAX_SPRING_SUBSTEP_S) else {
            return self.value;
        };
        for _ in 0..steps {
            let (x, vx) = step_critically_damped_axis(
                self.value.x,
                self.velocity.x,
                target.x,
                omega_rad_s,
                sub_dt,
            );
            let (y, vy) = step_critically_damped_axis(
                self.value.y,
                self.velocity.y,
                target.y,
                omega_rad_s,
                sub_dt,
            );
            let (z, vz) = step_critically_damped_axis(
                self.value.z,
                self.velocity.z,
                target.z,
                omega_rad_s,
                sub_dt,
            );
            self.value = Vec3::new(x, y, z);
            self.velocity = Vec3::new(vx, vy, vz);
        }
        self.value
    }
}

/// Optional critically damped wind-response filter attached alongside [`Sway`].
///
/// Props without this component keep the stateless closed-form `Sway::pose` behavior;
/// props with it smoothly track wind gusts with critically damped response (zero overshoot
/// from rest toward a fixed target; bounded non-oscillatory decay on retargeting).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct DampedSway {
    pub spring: CriticallyDampedSpring3,
    pub omega_rad_s: f32,
}

impl Default for DampedSway {
    fn default() -> Self {
        Self {
            spring: CriticallyDampedSpring3::default(),
            omega_rad_s: DEFAULT_SWAY_OMEGA_RAD_S,
        }
    }
}

impl DampedSway {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(omega_rad_s: f32) -> Self {
        let omega = if omega_rad_s.is_finite() && omega_rad_s > 0.0 {
            omega_rad_s
        } else {
            DEFAULT_SWAY_OMEGA_RAD_S
        };
        Self {
            spring: CriticallyDampedSpring3::default(),
            omega_rad_s: omega,
        }
    }
}

/// Zero-allocation 3-pendulum short-cord solver for porch lanterns, tassels, and coat cords.
///
/// Uses clamped substepping, mass-weighted Gauss-Seidel distance projection, a final
/// top-down length lock, optional cone clamping around `-Y`, and exponential velocity damping
/// so link lengths remain exact and mechanical energy stays strictly bounded under `dt` spikes.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct ShortCord3 {
    pub anchor: Vec3,
    pub lengths: [f32; CORD_LINKS],
    pub masses: [f32; CORD_LINKS],
    pub nodes: [Vec3; CORD_LINKS],
    pub velocities: [Vec3; CORD_LINKS],
    pub gravity_mps2: f32,
    pub damping_hz: f32,
    pub wind_drag: f32,
    pub max_angle_rad: f32,
}

#[cfg_attr(not(test), allow(dead_code))]
impl ShortCord3 {
    pub(crate) fn new(anchor: Vec3, lengths: [f32; CORD_LINKS], masses: [f32; CORD_LINKS]) -> Self {
        let anchor = if anchor.is_finite() {
            anchor
        } else {
            Vec3::ZERO
        };
        let lengths = lengths.map(|l| {
            if l.is_finite() && l >= MIN_LINK_LENGTH_M {
                l
            } else {
                MIN_LINK_LENGTH_M
            }
        });
        let masses = masses.map(|m| {
            if m.is_finite() && m >= MIN_MASS_KG {
                m
            } else {
                MIN_MASS_KG
            }
        });
        let mut nodes = [Vec3::ZERO; CORD_LINKS];
        let mut cursor = anchor;
        for i in 0..CORD_LINKS {
            cursor += Vec3::NEG_Y * lengths[i];
            nodes[i] = cursor;
        }
        Self {
            anchor,
            lengths,
            masses,
            nodes,
            velocities: [Vec3::ZERO; CORD_LINKS],
            gravity_mps2: DEFAULT_GRAVITY_MPS2,
            damping_hz: DEFAULT_CORD_DAMPING_HZ,
            wind_drag: DEFAULT_CORD_WIND_DRAG,
            max_angle_rad: FRAC_PI_2,
        }
    }

    /// Hanging Victorian porch lantern on a short chain/cord with a heavier lantern bob.
    pub(crate) fn porch_lantern(anchor: Vec3) -> Self {
        Self::new(anchor, [0.12, 0.14, 0.18], [0.25, 0.25, 1.5])
    }

    /// Light decorative tassel hanging from a sleeve, hat, or lantern base.
    pub(crate) fn tassel(anchor: Vec3) -> Self {
        Self::new(anchor, [0.06, 0.07, 0.08], [0.15, 0.15, 0.35])
    }

    /// Short coat cord or lanyard with balanced segment weights.
    pub(crate) fn coat_cord(anchor: Vec3) -> Self {
        Self::new(anchor, [0.08, 0.09, 0.10], [0.20, 0.20, 0.30])
    }

    fn clamp_link(parent: Vec3, child: Vec3, length: f32, max_angle_rad: f32) -> Vec3 {
        let delta = child - parent;
        let len_sq = delta.length_squared();
        let mut dir = if len_sq > MIN_DIR_LEN_SQ && delta.is_finite() {
            delta / len_sq.sqrt()
        } else {
            Vec3::NEG_Y
        };
        let max_angle = max_angle_rad.clamp(0.05, std::f32::consts::PI);
        let min_cos = max_angle.cos();
        if dir.dot(Vec3::NEG_Y) < min_cos {
            let horiz = Vec3::new(dir.x, 0.0, dir.z);
            let h_len_sq = horiz.length_squared();
            let h_dir = if h_len_sq > MIN_DIR_LEN_SQ {
                horiz / h_len_sq.sqrt()
            } else {
                Vec3::X
            };
            dir = Vec3::NEG_Y * min_cos + h_dir * max_angle.sin();
        }
        parent + dir * length
    }

    /// Advances the 3-pendulum chain with clamped substeps, exact distance constraints,
    /// and dissipative velocity damping.
    pub(crate) fn step(&mut self, target_anchor: Vec3, wind: Vec3, dt_s: f32) {
        let target_anchor = if target_anchor.is_finite() {
            target_anchor
        } else {
            self.anchor
        };
        if !self.is_finite() {
            *self = Self::new(target_anchor, self.lengths, self.masses);
            return;
        }
        let Some((steps, sub_dt)) = substep_plan(dt_s, MAX_CORD_SUBSTEP_S) else {
            return;
        };
        let gravity = if self.gravity_mps2.is_finite() && self.gravity_mps2 >= 0.0 {
            self.gravity_mps2
        } else {
            DEFAULT_GRAVITY_MPS2
        };
        let damping = if self.damping_hz.is_finite() && self.damping_hz >= 0.0 {
            self.damping_hz
        } else {
            DEFAULT_CORD_DAMPING_HZ
        };
        let drag = if self.wind_drag.is_finite() && self.wind_drag >= 0.0 {
            self.wind_drag
        } else {
            DEFAULT_CORD_WIND_DRAG
        };
        let max_angle = if self.max_angle_rad.is_finite() {
            self.max_angle_rad.clamp(0.05, std::f32::consts::PI)
        } else {
            FRAC_PI_2
        };
        let wind_accel = sanitize_wind(wind) * drag;
        let start_anchor = self.anchor;
        let inv_masses = self.masses.map(|m| 1.0 / m.max(MIN_MASS_KG));
        let decay = (-damping * sub_dt).exp();

        for s in 1..=steps {
            let frac = s as f32 / steps as f32;
            self.anchor = start_anchor.lerp(target_anchor, frac);
            let prev = self.nodes;

            for i in 0..CORD_LINKS {
                let accel = Vec3::new(0.0, -gravity, 0.0) + wind_accel;
                self.velocities[i] += accel * sub_dt;
                self.nodes[i] += self.velocities[i] * sub_dt;
            }

            // Mass-weighted Gauss-Seidel distance passes for coupled pendulum momentum.
            for _ in 0..CORD_CONSTRAINT_ITERS {
                self.nodes[0] =
                    Self::clamp_link(self.anchor, self.nodes[0], self.lengths[0], max_angle);
                for i in 1..CORD_LINKS {
                    let delta = self.nodes[i] - self.nodes[i - 1];
                    let len_sq = delta.length_squared();
                    let (dir, dist) = if len_sq > MIN_DIR_LEN_SQ && delta.is_finite() {
                        let d = len_sq.sqrt();
                        (delta / d, d)
                    } else {
                        (Vec3::NEG_Y, 0.0)
                    };
                    let err = dist - self.lengths[i];
                    let wa = inv_masses[i - 1];
                    let wb = inv_masses[i];
                    let w_sum = wa + wb;
                    self.nodes[i - 1] += dir * (err * (wa / w_sum));
                    self.nodes[i] -= dir * (err * (wb / w_sum));
                }
            }

            // Final top-down lock enforces exact segment lengths and cone limits.
            let mut parent = self.anchor;
            for i in 0..CORD_LINKS {
                self.nodes[i] = Self::clamp_link(parent, self.nodes[i], self.lengths[i], max_angle);
                parent = self.nodes[i];
            }

            for i in 0..CORD_LINKS {
                self.velocities[i] = ((self.nodes[i] - prev[i]) / sub_dt) * decay;
            }
        }
    }

    /// Measured Euclidean length of each of the 3 cord segments.
    pub(crate) fn link_lengths(&self) -> [f32; CORD_LINKS] {
        [
            self.anchor.distance(self.nodes[0]),
            self.nodes[0].distance(self.nodes[1]),
            self.nodes[1].distance(self.nodes[2]),
        ]
    }

    /// World rotation of each link, mapping local `-Y` onto the segment direction.
    pub(crate) fn link_rotations(&self) -> [Quat; CORD_LINKS] {
        let parents = [self.anchor, self.nodes[0], self.nodes[1]];
        std::array::from_fn(|i| {
            let dir = (self.nodes[i] - parents[i]).normalize_or(Vec3::NEG_Y);
            Quat::from_rotation_arc(Vec3::NEG_Y, dir)
        })
    }

    /// Total mechanical energy (kinetic + gravitational potential relative to hanging rest).
    pub(crate) fn total_energy(&self) -> f32 {
        let gravity = if self.gravity_mps2.is_finite() && self.gravity_mps2 >= 0.0 {
            self.gravity_mps2
        } else {
            DEFAULT_GRAVITY_MPS2
        };
        let mut y_rest = self.anchor.y;
        let mut energy = 0.0_f32;
        for i in 0..CORD_LINKS {
            y_rest -= self.lengths[i];
            let potential = self.masses[i] * gravity * (self.nodes[i].y - y_rest).max(0.0);
            let kinetic = 0.5 * self.masses[i] * self.velocities[i].length_squared();
            energy += potential + kinetic;
        }
        energy
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.anchor.is_finite()
            && self.nodes.iter().all(|n| n.is_finite())
            && self.velocities.iter().all(|v| v.is_finite())
            && self.lengths.iter().all(|l| l.is_finite() && *l > 0.0)
            && self.masses.iter().all(|m| m.is_finite() && *m > 0.0)
    }
}

pub(crate) fn swing(
    wind: Res<EnvironmentWind>,
    time: Res<Time>,
    mut props: Query<(&Sway, Option<&mut DampedSway>, &mut Transform)>,
) {
    let seconds = time.elapsed_secs_wrapped();
    let dt = time.delta_secs();
    let frame = WindFrame::new(wind.velocity, seconds);
    for (sway, damped, mut pose) in &mut props {
        let next = match damped {
            Some(mut spring) => {
                let target = turn(frame.as_ref(), sway);
                let omega = spring.omega_rad_s;
                let turn = spring
                    .spring
                    .step(target, omega, dt)
                    .clamp_length_max(sway.hold.limit_rad());
                sway.pose_from_turn(turn)
            }
            None => sway.pose_from_turn(turn(frame.as_ref(), sway)),
        };
        // Still props are not uploaded again.
        pose.set_if_neq(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use std::time::Duration;

    const HOLDS: [Hold; 4] = [Hold::Crown, Hold::Tuft, Hold::Lantern, Hold::Banner];

    fn prop(hold: Hold, at: Vec3) -> Sway {
        let rest = Transform::from_translation(at)
            .with_rotation(Quat::from_rotation_y(0.7))
            .with_scale(Vec3::new(0.8, 1.1, 0.8));
        Sway::new(hold, rest, Vec3::Y * 1.5)
    }

    // `angle_between` loses small angles to rounding near one.
    fn angle(from: &Transform, to: &Transform) -> f32 {
        let turn = to.rotation * from.rotation.inverse();
        2. * turn.xyz().length().atan2(turn.w.abs())
    }

    fn airs() -> impl Iterator<Item = Vec3> {
        (0..16).map(|i| Quat::from_rotation_y(i as f32 * TAU / 16.) * Vec3::X)
    }

    #[test]
    fn sway_grows_with_the_wind_and_stops_in_still_air() {
        for hold in HOLDS {
            let sway = prop(hold, Vec3::new(12., 3., -7.));
            // Across the banner's cloth. The others lean any way.
            let air = sway.rest.rotation * Vec3::X;
            for tick in 0..240 {
                assert_eq!(sway.pose(Vec3::ZERO, tick as f32 / 4.), sway.rest);
            }
            let mut last = (0., 0.);
            for speed in [0.3, 1.2, 2.6, 4.2, 6.5] {
                // One minute holds whole cycles of every period.
                let angles: Vec<_> = (0..1200)
                    .map(|i| angle(&sway.rest, &sway.pose(air * speed, i as f32 / 20.)))
                    .collect();
                let mean = angles.iter().sum::<f32>() / angles.len() as f32;
                let peak = angles.iter().copied().fold(0., f32::max);
                println!(
                    "{hold:?} at {speed} m/s: mean {:.2}, peak {:.2} degrees",
                    mean.to_degrees(),
                    peak.to_degrees()
                );
                assert!(mean > last.0 && peak > last.1, "{hold:?} {speed}");
                assert!(peak > mean * 1.05, "{hold:?} {speed} never flutters");
                last = (mean, peak);
            }
        }
    }

    #[test]
    fn free_ends_move_downwind() {
        for hold in [Hold::Crown, Hold::Tuft, Hold::Lantern] {
            let sway = prop(hold, Vec3::new(-4., 1., 9.));
            let side = if hold == Hold::Lantern { -1. } else { 1. };
            let tip = sway.pivot + Vec3::Y * side;
            let local = sway.rest.to_matrix().inverse().transform_point3(tip);
            for air in airs() {
                for tick in 0..60 {
                    let pose = sway.pose(air * 2.6, tick as f32 / 4.);
                    let moved = pose.transform_point(local) - tip;
                    assert!(moved.dot(air) > 0., "{hold:?} {air} {moved}");
                }
            }
        }
    }

    #[test]
    fn sway_is_finite_bounded_and_anchored_in_any_wind() {
        for hold in HOLDS {
            let plant = matches!(hold, Hold::Crown | Hold::Tuft);
            assert!(hold.limit_rad().to_degrees() <= if plant { 18. } else { 25. });
            let sway = prop(hold, Vec3::new(140., 12., 90.));
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                for velocity in [[bad; 3], [bad, 0., 1.], [1., bad, 0.]].map(Vec3::from) {
                    assert_eq!(sway.pose(velocity, 1.), sway.rest, "{velocity}");
                }
            }
            let speeds = [f32::MIN_POSITIVE, 1e-20, 0.5, 6.5, 10., 1e6, f32::MAX];
            let mut peak: f32 = 0.;
            for velocity in airs().flat_map(|air| speeds.map(|speed| air * speed)) {
                for tick in 0..400 {
                    let pose = sway.pose(velocity, tick as f32 * 8.9);
                    assert!(pose.is_finite(), "{hold:?} {velocity}");
                    assert_eq!(pose.scale, sway.rest.scale);
                    let turn = angle(&sway.rest, &pose);
                    assert!(turn <= hold.limit_rad() + 1e-4, "{hold:?} {turn}");
                    let drift = pose.transform_point(Vec3::Y * 1.5).distance(sway.pivot);
                    assert!(drift < 1e-3, "{hold:?} {drift}");
                    peak = peak.max(turn);
                }
            }
            assert!(peak > hold.limit_rad() * 0.8, "{hold:?} {peak}");
        }
    }

    #[test]
    fn flutter_wraps_without_a_jump() {
        const WRAP_S: f32 = 3600.;
        for hold in HOLDS {
            let sway = prop(hold, Vec3::ZERO);
            for period in [1., CROSS_PERIOD].map(|k| hold.give().period_s * k) {
                assert!((WRAP_S / period).fract() < 1e-3, "{hold:?} {period}");
            }
            let [last, first] = [WRAP_S, 0.].map(|t| sway.pose(Vec3::X * 6., t));
            assert!(angle(&last, &first) < 1e-3);
        }
    }

    #[test]
    fn any_frame_step_gives_the_pose_for_that_time() {
        for hold in HOLDS {
            let sway = prop(hold, Vec3::new(5., 0., 2.));
            let mut world = World::new();
            world.init_resource::<Time>();
            let id = world.spawn((sway, sway.rest)).id();
            let mut run = |velocity: Vec3, step: Duration| {
                world.insert_resource(EnvironmentWind {
                    velocity,
                    acceleration: velocity,
                });
                world.resource_mut::<Time>().advance_by(step);
                world.run_system_once(swing).unwrap();
                *world.get::<Transform>(id).unwrap()
            };
            let gale = Vec3::new(5.9, 0., 2.7);
            let first = run(gale, Duration::from_millis(400));
            assert_ne!(first, sway.rest);
            assert_eq!(run(gale, Duration::ZERO), first);
            for step in [Duration::from_nanos(1), Duration::from_secs(1_000_000)] {
                let pose = run(gale, step);
                assert!(pose.is_finite());
                assert!(angle(&sway.rest, &pose) <= hold.limit_rad() + 1e-4);
            }
            // Bad wind settles the prop, and it recovers afterwards.
            assert_eq!(run(Vec3::NAN, Duration::ZERO), sway.rest);
            assert_ne!(run(gale, Duration::from_millis(16)), sway.rest);
            assert_eq!(run(Vec3::ZERO, Duration::from_millis(16)), sway.rest);
        }
    }

    /// The turn as each prop worked it out alone, before the frame terms moved
    /// out of the loop.
    fn lone_turn(sway: &Sway, velocity: Vec3, seconds: f32) -> Vec3 {
        if !velocity.is_finite() {
            return Vec3::ZERO;
        }
        let max = Vec3::splat(MAX_WIND_MPS);
        let air = velocity.with_y(0.).clamp(-max, max);
        let air = air.clamp_length_max(MAX_WIND_MPS);
        let Give {
            lean_rad,
            flutter_rad,
            period_s,
        } = sway.hold.give();
        let strength = (air.length() / SWAY_MPS).min(1.);
        let phase = sway.pivot.xz().dot(PHASE_PER_M);
        let wave = |period: f32| flutter_rad * strength * (TAU * seconds / period + phase).sin();
        let lean = |mps: f32| lean_rad * (mps / SWAY_MPS).tanh();
        if sway.hold == Hold::Banner {
            let across = air.dot(sway.rest.rotation * Vec3::X);
            return sway.rest.rotation * Vec3::Z * (lean(across) + wave(period_s));
        }
        let downwind = air.normalize_or_zero();
        let tilt = downwind * (lean(air.length()) + wave(period_s))
            + downwind.cross(Vec3::Y) * CROSS_SHARE * wave(period_s * CROSS_PERIOD);
        let tilt = tilt.clamp_length_max(sway.hold.limit_rad());
        let free = if sway.hold == Hold::Lantern {
            Vec3::NEG_Y
        } else {
            Vec3::Y
        };
        free.cross(tilt)
    }

    #[test]
    fn shared_wind_terms_match_the_lone_turn_bit_for_bit() {
        let props: Vec<_> = (0..64)
            .map(|i| {
                let at = Vec3::new(i as f32 * 3.7 - 90., i as f32 % 5., 70. - i as f32 * 2.3);
                prop(HOLDS[i % 4], at)
            })
            .collect();
        let winds = [
            Vec3::ZERO,
            Vec3::new(1.2, 0., 0.4),
            Vec3::new(-2.6, 3., 4.2),
            Vec3::new(0., 0., -6.5),
            Vec3::new(f32::MAX, 0., -1e6),
            Vec3::splat(1e-20),
            Vec3::NAN,
        ];
        let bits = |v: Vec3| v.to_array().map(f32::to_bits);
        let mut world = World::new();
        world.init_resource::<Time>();
        let ids: Vec<_> = props
            .iter()
            .map(|&sway| world.spawn((sway, sway.rest)).id())
            .collect();
        for step_ms in [0, 16, 437, 61_003, 3_000_000] {
            world
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(step_ms));
            let seconds = world.resource::<Time>().elapsed_secs_wrapped();
            for velocity in winds {
                world.insert_resource(EnvironmentWind {
                    velocity,
                    acceleration: velocity,
                });
                world.run_system_once(swing).unwrap();
                let frame = WindFrame::new(velocity, seconds);
                for (sway, &id) in props.iter().zip(&ids) {
                    let want = lone_turn(sway, velocity, seconds);
                    let got = turn(frame.as_ref(), sway);
                    assert_eq!(
                        bits(got),
                        bits(want),
                        "{:?} {velocity} {seconds}",
                        sway.hold
                    );
                    let posed = *world.get::<Transform>(id).unwrap();
                    assert_eq!(posed, sway.pose_from_turn(want));
                }
            }
        }
    }

    #[test]
    fn neighbours_sway_out_of_step() {
        // One tuft or one tree apart, along both street axes and diagonals.
        for hold in HOLDS {
            let base = prop(hold, Vec3::new(30., 2., 30.));
            for [x, z] in [[1., 0.], [0., 1.], [1., 1.], [1., -1.]] {
                for gap in [1., 12.] {
                    let next = prop(hold, Vec3::new(30. + x * gap, 2., 30. + z * gap));
                    let apart = (0..60)
                        .map(|i| {
                            let [a, b] = [&base, &next]
                                .map(|sway| sway.pose(Vec3::new(2., 0., 1.), i as f32 / 10.));
                            angle(&a, &b)
                        })
                        .fold(0., f32::max);
                    let flutter = hold.give().flutter_rad;
                    assert!(apart > flutter * 0.1, "{hold:?} {x} {z} {gap} {apart}");
                }
            }
        }
    }

    #[test]
    fn critically_damped_spring_converges_monotonically_from_rest_without_overshoot() {
        // From rest (velocity == 0) toward a fixed target, critically damped response is
        // strictly monotonic with zero overshoot.
        for (start, target) in [(0.0_f32, 1.0), (2.5, -1.5), (-3.0, 0.0)] {
            for omega in [2.0_f32, 8.0, 20.0] {
                let mut spring = CriticallyDampedSpring::new(start);
                let sign = (target - start).signum();
                let mut prev_err = (target - start).abs();
                let dt = 1.0 / 60.0;
                for tick in 1..=360 {
                    let v = spring.step(target, omega, dt);
                    assert!(v.is_finite() && spring.velocity.is_finite());
                    let err = (target - v) * sign;
                    // Never crosses target (zero overshoot) and decreases monotonically.
                    assert!(
                        err >= -1e-6 && err <= prev_err + 1e-6,
                        "start={start} target={target} omega={omega} tick={tick} err={err} prev={prev_err}"
                    );
                    // Matches exact analytic solution `(1 + w*t)*exp(-w*t)`.
                    let t = tick as f32 * dt;
                    let expected =
                        target + (start - target) * (1.0 + omega * t) * (-omega * t).exp();
                    assert!((v - expected).abs() < 1e-4, "{v} vs {expected}");
                    prev_err = err.max(0.0);
                }
                assert!(prev_err < 1e-3, "omega={omega} err={prev_err}");
            }
        }

        // Half-life calibration: error halves at exactly `t = half_life_s`.
        let half_life = 0.25_f32;
        let omega = CriticallyDampedSpring::omega_from_half_life(half_life);
        let mut spring = CriticallyDampedSpring::new(0.0);
        let v = spring.step(1.0, omega, half_life);
        assert!((v - 0.5).abs() < 1e-3, "at half_life got {v}");

        // 3D spring converges monotonically per axis with zero overshoot.
        let start3 = Vec3::new(-1.0, 2.0, 0.5);
        let target3 = Vec3::new(1.5, -0.5, 2.5);
        let mut spring3 = CriticallyDampedSpring3::new(start3);
        let mut prev_dist = start3.distance(target3);
        for _ in 0..180 {
            let p = spring3.step(target3, 10.0, 1.0 / 60.0);
            assert!(p.is_finite() && spring3.velocity.is_finite());
            let dist = p.distance(target3);
            assert!(dist <= prev_dist + 1e-5, "{dist} > {prev_dist}");
            for axis in 0..3 {
                let lo = start3[axis].min(target3[axis]) - 1e-5;
                let hi = start3[axis].max(target3[axis]) + 1e-5;
                assert!((lo..=hi).contains(&p[axis]), "axis {axis}: {}", p[axis]);
            }
            prev_dist = dist;
        }
        assert!(prev_dist < 1e-4);
    }

    #[test]
    fn critically_damped_spring_is_stable_across_dt_spikes_and_non_finite_inputs() {
        // Explicit stability verification at dt = 0.0, 1/60, 0.25, 1.0 plus extreme spikes.
        for dt in [0.0_f32, 1.0 / 60.0, 0.25, 1.0, 10.0, 1e6] {
            let mut s1 = CriticallyDampedSpring::new(0.0);
            let out1 = s1.step(1.0, 8.0, dt);
            assert!(out1.is_finite() && s1.velocity.is_finite(), "dt={dt}");
            assert!((0.0..=1.0 + 1e-6).contains(&out1), "dt={dt} out={out1}");
            if dt == 0.0 {
                assert_eq!(out1, 0.0);
                assert_eq!(s1.velocity, 0.0);
            } else {
                assert!(out1 > 0.0, "dt={dt}");
            }

            let mut s3 = CriticallyDampedSpring3::new(Vec3::ZERO);
            let out3 = s3.step(Vec3::new(1.0, -2.0, 0.5), 8.0, dt);
            assert!(out3.is_finite() && s3.velocity.is_finite(), "dt={dt}");
            if dt == 0.0 {
                assert_eq!(out3, Vec3::ZERO);
            }
        }

        // Huge omega hits DECAY_SNAP_LIMIT cleanly with zero Inf*0 NaN.
        let mut stiff = CriticallyDampedSpring::new(0.0);
        let snapped = stiff.step(3.0, 1e5, 1.0);
        assert_eq!(snapped, 3.0);
        assert_eq!(stiff.velocity, 0.0);

        // Negative/NaN/Inf dt, non-positive omega, and poisoned state never yield NaN/Inf.
        for bad_dt in [-1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut s = CriticallyDampedSpring::new(1.25);
            assert_eq!(s.step(5.0, 8.0, bad_dt), 1.25);
            assert!(s.velocity.is_finite());
        }
        for bad_omega in [0.0, -4.0, f32::NAN, f32::INFINITY] {
            let mut s = CriticallyDampedSpring::new(1.25);
            s.velocity = 2.0;
            assert_eq!(s.step(5.0, bad_omega, 1.0 / 60.0), 1.25);
            assert_eq!(s.velocity, 0.0);
        }
        let mut poisoned = CriticallyDampedSpring3 {
            value: Vec3::splat(f32::NAN),
            velocity: Vec3::splat(f32::INFINITY),
        };
        let recovered = poisoned.step(Vec3::X, 8.0, 1.0 / 60.0);
        assert_eq!(recovered, Vec3::X);
        assert_eq!(poisoned.velocity, Vec3::ZERO);
    }

    #[test]
    fn critically_damped_spring_retargeting_is_bounded_non_oscillatory_and_stable() {
        let omega = 8.0_f32;
        let dt = 1.0 / 60.0;

        // 1. Mid-motion retarget to a closer target: retained momentum can cross the new
        // target at most once, reaches one bounded peak, then decays monotonically with no
        // oscillation and matches the exact analytic critically damped ODE.
        let mut spring = CriticallyDampedSpring::new(0.0);
        for _ in 0..9 {
            spring.step(1.0, omega, dt);
        }
        assert!(spring.value > 0.25 && spring.value < 0.45 && spring.velocity > 2.0);

        let retarget = 0.5_f32;
        let u0 = spring.value - retarget;
        let v0 = spring.velocity;
        let c2 = v0 + omega * u0;
        assert!(u0 < 0.0 && c2 > 0.0, "setup should produce one crossing");

        let mut crossings = 0_u32;
        let mut prev_u = u0;
        let mut peak_overshoot = 0.0_f32;
        let mut passed_peak = false;
        let mut prev_abs_u_after_peak = f32::INFINITY;

        for tick in 1..=240 {
            let v = spring.step(retarget, omega, dt);
            assert!(v.is_finite() && spring.velocity.is_finite());
            let t = tick as f32 * dt;
            let expected = retarget + (u0 + c2 * t) * (-omega * t).exp();
            assert!(
                (v - expected).abs() < 1e-4,
                "tick={tick}: {v} vs {expected}"
            );

            let u = v - retarget;
            if prev_u * u < 0.0 {
                crossings += 1;
            }
            if u > 0.0 {
                peak_overshoot = peak_overshoot.max(u);
                if spring.velocity <= 0.0 {
                    if passed_peak {
                        assert!(
                            u <= prev_abs_u_after_peak + 1e-6,
                            "non-monotonic decay after peak at tick={tick}: {u} > {prev_abs_u_after_peak}"
                        );
                    }
                    passed_peak = true;
                    prev_abs_u_after_peak = u;
                }
            }
            prev_u = u;
        }
        assert_eq!(
            crossings, 1,
            "critically damped retarget crosses at most once"
        );
        let analytic_peak = (c2 / (omega * std::f32::consts::E)) * (omega * u0 / c2).exp();
        assert!((peak_overshoot - analytic_peak).abs() < 1e-3);
        assert!((spring.value - retarget).abs() < 1e-4);

        // 2. Full target reversal (0 -> 1, then reverse to 0 or -1): retained velocity turns
        // around smoothly with zero oscillation, stays bounded, and converges to target.
        for reversed_target in [0.0_f32, -1.0] {
            let mut rev = CriticallyDampedSpring::new(0.0);
            for _ in 0..9 {
                rev.step(1.0, omega, dt);
            }
            let v_before = rev.value;
            let mut turn_around = false;
            let mut prev_dist = f32::INFINITY;
            let mut sign_changes = 0_u32;
            let mut prev_err = rev.value - reversed_target;
            for tick in 1..=240 {
                let v = rev.step(reversed_target, omega, dt);
                assert!(v.is_finite() && rev.velocity.is_finite());
                assert!(
                    v <= v_before + 0.25 && v >= reversed_target - 1e-5,
                    "tick={tick} v={v}"
                );
                let err = v - reversed_target;
                if prev_err * err < 0.0 {
                    sign_changes += 1;
                }
                if rev.velocity <= 0.0 {
                    let dist = err.abs();
                    if turn_around {
                        assert!(
                            dist <= prev_dist + 1e-6,
                            "tick={tick}: {dist} > {prev_dist}"
                        );
                    }
                    turn_around = true;
                    prev_dist = dist;
                }
                prev_err = err;
            }
            assert!(turn_around);
            assert!(
                sign_changes <= 1,
                "reversed_target={reversed_target} sign_changes={sign_changes}"
            );
            assert!((rev.value - reversed_target).abs() < 1e-4);
        }

        // 3. Retargeting stability & zero NaN across dt = 0, normal dt, and large dt spikes
        // for both scalar and 3D springs.
        for step_dt in [0.0_f32, 1.0 / 60.0, 0.25, 1.0, 10.0, 1e6] {
            let mut s1 = CriticallyDampedSpring::new(0.0);
            s1.step(1.0, omega, 0.15);
            let before1 = s1;
            let out1 = s1.step(-1.0, omega, step_dt);
            assert!(out1.is_finite() && s1.velocity.is_finite(), "dt={step_dt}");
            if step_dt == 0.0 {
                assert_eq!(s1, before1);
            } else {
                assert!(out1.abs() < 2.0, "dt={step_dt} out1={out1}");
            }

            let mut s3 = CriticallyDampedSpring3::new(Vec3::ZERO);
            s3.step(Vec3::new(1.0, -0.5, 0.75), omega, 0.15);
            let before3 = s3;
            let out3 = s3.step(Vec3::new(-1.0, 0.5, 0.25), omega, step_dt);
            assert!(out3.is_finite() && s3.velocity.is_finite(), "dt={step_dt}");
            if step_dt == 0.0 {
                assert_eq!(s3, before3);
            } else {
                assert!(out3.length() < 3.0, "dt={step_dt} out3={out3}");
            }
        }
    }

    #[test]
    fn damped_sway_wires_into_swing_smoothly_while_preserving_undamped_sway() {
        let sway = prop(Hold::Lantern, Vec3::new(4.0, 2.5, -3.0));
        let mut world = World::new();
        world.init_resource::<Time>();
        let undamped = world.spawn((sway, sway.rest)).id();
        let damped = world.spawn((sway, DampedSway::new(10.0), sway.rest)).id();

        let gale = Vec3::new(5.5, 0.0, 1.5);
        let run = |world: &mut World, velocity: Vec3, dt: Duration| {
            world.insert_resource(EnvironmentWind {
                velocity,
                acceleration: velocity,
            });
            world.resource_mut::<Time>().advance_by(dt);
            world.run_system_once(swing).unwrap();
            (
                *world.get::<Transform>(undamped).unwrap(),
                *world.get::<Transform>(damped).unwrap(),
            )
        };

        // At dt = 0 the damped prop stays at rest while undamped matches closed-form pose.
        let (u0, d0) = run(&mut world, gale, Duration::ZERO);
        assert_ne!(u0, sway.rest);
        assert_eq!(d0, sway.rest);

        // Over 1/60s frames, damped prop smoothly tracks wind within limit_rad.
        for _ in 0..90 {
            let (u, d) = run(&mut world, gale, Duration::from_secs_f32(1.0 / 60.0));
            assert!(u.is_finite() && d.is_finite());
            assert!(angle(&sway.rest, &d) <= Hold::Lantern.limit_rad() + 1e-4);
        }
        let (_, settled_wind) = run(&mut world, gale, Duration::from_secs_f32(1.0 / 60.0));
        assert!(angle(&sway.rest, &settled_wind) > 0.05);

        // Large dt spikes (0.25s, 1.0s) stay finite and within angular bounds.
        let mut before_calm = settled_wind;
        for spike in [0.25_f32, 1.0] {
            let (_, d) = run(&mut world, gale, Duration::from_secs_f32(spike));
            assert!(d.is_finite());
            assert!(angle(&sway.rest, &d) <= Hold::Lantern.limit_rad() + 1e-4);
            before_calm = d;
        }
        assert!(angle(&sway.rest, &before_calm) > 0.05);

        // When wind stops, undamped snaps to rest immediately and damped converges smoothly.
        // Zero any residual flutter velocity first to also verify strict monotonic rest decay.
        world.get_mut::<DampedSway>(damped).unwrap().spring.velocity = Vec3::ZERO;
        let (u_calm, d_calm_first) =
            run(&mut world, Vec3::ZERO, Duration::from_secs_f32(1.0 / 60.0));
        assert_eq!(u_calm, sway.rest);
        assert!(angle(&sway.rest, &d_calm_first) < angle(&sway.rest, &before_calm));
        let mut prev = angle(&sway.rest, &d_calm_first);
        for _ in 0..120 {
            let (_, d) = run(&mut world, Vec3::ZERO, Duration::from_secs_f32(1.0 / 60.0));
            let err = angle(&sway.rest, &d);
            assert!(err <= prev + 1e-4, "{err} > {prev}");
            prev = err;
        }
        assert!(prev < 1e-3, "residual rest angle {prev}");
    }

    #[test]
    fn short_cord_preserves_link_lengths_and_energy_bounds_across_dt_spikes() {
        let anchor = Vec3::new(2.0, 3.0, -1.0);
        for mut cord in [
            ShortCord3::porch_lantern(anchor),
            ShortCord3::tassel(anchor),
            ShortCord3::coat_cord(anchor),
        ] {
            // 1. Exact rest equilibrium in still air: zero energy, exact lengths.
            assert!(cord.total_energy() < 1e-6);
            cord.step(anchor, Vec3::ZERO, 1.0 / 60.0);
            assert!(cord.total_energy() < 1e-6);
            for (got, want) in cord.link_lengths().into_iter().zip(cord.lengths) {
                assert!((got - want).abs() < 1e-5, "{got} vs {want}");
            }

            // 2. Drop from horizontal displacement in still air: exact lengths and bounded
            // decaying mechanical energy (never exceeds initial energy).
            let mut offset = 0.0_f32;
            for i in 0..CORD_LINKS {
                offset += cord.lengths[i];
                cord.nodes[i] = anchor + Vec3::X * offset;
                cord.velocities[i] = Vec3::ZERO;
            }
            let e0 = cord.total_energy();
            assert!(e0 > 0.0);
            for tick in 0..240 {
                cord.step(anchor, Vec3::ZERO, 1.0 / 60.0);
                assert!(cord.is_finite(), "tick {tick}");
                for (got, want) in cord.link_lengths().into_iter().zip(cord.lengths) {
                    assert!((got - want).abs() < 1e-4, "tick {tick}: {got} vs {want}");
                }
                let e = cord.total_energy();
                assert!(e.is_finite() && e <= e0 + 1e-4, "tick {tick}: {e} > {e0}");
            }
            assert!(
                cord.total_energy() < e0 * 0.05,
                "cord failed to damp: {} vs {e0}",
                cord.total_energy()
            );

            // 3. Stability across dt = 0.0, 1/60, 0.25, 1.0, extreme wind, and moving anchor.
            let before_zero = cord;
            cord.step(anchor, Vec3::new(6.0, 0.0, 2.0), 0.0);
            assert_eq!(cord, before_zero);

            let mut cur_anchor = anchor;
            for (dt, wind) in [
                (1.0 / 60.0, Vec3::new(4.0, 0.0, -2.0)),
                (0.25, Vec3::new(-8.0, 0.0, 6.0)),
                (1.0, Vec3::new(1e6, 0.0, -1e6)),
                (1.0 / 60.0, Vec3::splat(f32::NAN)),
                (0.25, Vec3::splat(f32::INFINITY)),
            ] {
                cur_anchor += Vec3::new(0.15, 0.02, -0.1);
                cord.step(cur_anchor, wind, dt);
                assert!(cord.is_finite(), "dt={dt} wind={wind}");
                for (got, want) in cord.link_lengths().into_iter().zip(cord.lengths) {
                    assert!((got - want).abs() < 1e-4, "dt={dt}: {got} vs {want}");
                }
                // Every link obeys the cone limit around -Y and yields finite unit rotations.
                let parents = [cord.anchor, cord.nodes[0], cord.nodes[1]];
                let min_cos = cord.max_angle_rad.cos() - 1e-4;
                for (i, rot) in cord.link_rotations().into_iter().enumerate() {
                    assert!(rot.is_finite() && (rot.length() - 1.0).abs() < 1e-4);
                    let dir = (cord.nodes[i] - parents[i]).normalize();
                    assert!(
                        dir.dot(Vec3::NEG_Y) >= min_cos,
                        "dt={dt} link {i} violated cone: {}",
                        dir.dot(Vec3::NEG_Y)
                    );
                }
            }
        }
    }

    #[test]
    fn cord_limit_preserves_the_horizontal_bearing() {
        let p = Vec3::new(1.0, 2.0, -1.0);
        for (d, want) in [
            (Vec3::X, Vec3::new(0.4330127, -0.25, 0.0)),
            (Vec3::NEG_X, Vec3::new(-0.4330127, -0.25, 0.0)),
            (Vec3::Z, Vec3::new(0.0, -0.25, 0.4330127)),
            (Vec3::NEG_Z, Vec3::new(0.0, -0.25, -0.4330127)),
            (
                Vec3::new(3.0, 0.0, 4.0),
                Vec3::new(0.25980762, -0.25, 0.34641016),
            ),
            (Vec3::NEG_Y, Vec3::new(0.0, -0.5, 0.0)),
        ] {
            let got = ShortCord3::clamp_link(p, p + d, 0.5, std::f32::consts::FRAC_PI_3) - p;
            assert!(
                (got - want).abs().max_element() <= 1e-6,
                "d={d}: {got} vs {want}"
            );
            assert!(
                (got.length() - 0.5).abs() <= 1e-6,
                "d={d}: length {}",
                got.length()
            );
        }
    }
}
