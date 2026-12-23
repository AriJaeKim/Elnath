//! Wind sway for scenery: tree crowns, tufts, hanging lanterns and banners.
//! Presentation only. Each pose depends on the wind and the clock alone, so a
//! frozen clock holds it and no frame rate can make it drift.
use crate::atmosphere::{EnvironmentWind, MAX_WIND_MPS};
use bevy::prelude::*;
use std::f32::consts::TAU;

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
        let turn = self.turn(velocity, seconds);
        let mut pose = self.rest;
        // Still air returns the exact rest pose, without rounding.
        if turn != Vec3::ZERO {
            pose.rotate_around(self.pivot, Quat::from_scaled_axis(turn));
        }
        pose
    }

    /// World rotation axis scaled by the angle in radians.
    fn turn(&self, velocity: Vec3, seconds: f32) -> Vec3 {
        if !velocity.is_finite() {
            return Vec3::ZERO;
        }
        // Clamp each axis first: the length of a huge vector overflows.
        let max = Vec3::splat(MAX_WIND_MPS);
        let air = velocity.with_y(0.).clamp(-max, max);
        let air = air.clamp_length_max(MAX_WIND_MPS);
        let Give {
            lean_rad,
            flutter_rad,
            period_s,
        } = self.hold.give();
        let strength = (air.length() / SWAY_MPS).min(1.);
        let phase = self.pivot.xz().dot(PHASE_PER_M);
        let wave = |period: f32| flutter_rad * strength * (TAU * seconds / period + phase).sin();
        let lean = |mps: f32| lean_rad * (mps / SWAY_MPS).tanh();
        if self.hold == Hold::Banner {
            // Positive X at the hem, below the pivot, is a positive turn about Z.
            let across = air.dot(self.rest.rotation * Vec3::X);
            return self.rest.rotation * Vec3::Z * (lean(across) + wave(period_s));
        }
        let downwind = air.normalize_or_zero();
        let tilt = downwind * (lean(air.length()) + wave(period_s))
            + downwind.cross(Vec3::Y) * CROSS_SHARE * wave(period_s * CROSS_PERIOD);
        let tilt = tilt.clamp_length_max(self.hold.limit_rad());
        // The free end moves downwind: up from roots, down from a hook.
        let free = if self.hold == Hold::Lantern {
            Vec3::NEG_Y
        } else {
            Vec3::Y
        };
        free.cross(tilt)
    }
}

pub(crate) fn swing(
    wind: Res<EnvironmentWind>,
    time: Res<Time>,
    mut props: Query<(&Sway, &mut Transform)>,
) {
    let seconds = time.elapsed_secs_wrapped();
    for (sway, mut pose) in &mut props {
        // Still props are not uploaded again.
        pose.set_if_neq(sway.pose(wind.velocity, seconds));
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
}
