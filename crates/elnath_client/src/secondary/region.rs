//! Anchor-relative, metre-space XPBD. The first four points are kinematic.
use super::clock::Anchor;
use bevy::prelude::*;
use serde::Deserialize;

const H: f32 = 1. / 120.;
const MASS_KG: f32 = 0.1;
const INV_MASS: f32 = 1. / MASS_KG;
// Pinned-to-pinned edges have zero inverse mass at both ends.
const EDGES: [(usize, usize); 8] = [
    (4, 5),
    (6, 7),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

#[cfg_attr(test, derive(serde::Serialize))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tet {
    ids: [usize; 4],
    volume: f32,
}

#[cfg_attr(test, derive(serde::Serialize))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Region {
    pub name: String,
    pub anchor: usize,
    hz: Vec3,
    damping: f32,
    gain: f32,
    gravity: f32,
    travel_mm: Vec3,
    axes: [Vec3; 3],
    pinned: [usize; 4],
    surface: [usize; 4],
    points: [Vec3; 8],
    tets: [Tet; 6],
}

fn volume([a, b, c, d]: [Vec3; 4]) -> f32 {
    (b - a).cross(c - a).dot(d - a) / 6.
}

impl Region {
    pub fn reach_m(&self, scale: f32) -> f32 {
        self.travel_mm.max_element() * scale * 0.001
    }

    pub fn valid(&self) -> bool {
        let axes = self.axes;
        self.pinned == [0, 1, 2, 3]
            && self.surface == [4, 5, 6, 7]
            && self.hz.cmpge(Vec3::ONE).all()
            && self.hz.cmple(Vec3::splat(20.)).all()
            && self.travel_mm.cmpge(Vec3::ONE).all()
            && self.travel_mm.cmple(Vec3::splat(50.)).all()
            && [self.damping, self.gain, self.gravity]
                .into_iter()
                .all(|x| (0. ..=1.).contains(&x))
            && axes.iter().all(|a| a.is_normalized())
            && axes[0].cross(axes[1]).abs_diff_eq(axes[2], 1e-5)
            && self.points.iter().all(|p| p.length() < 2.)
            && (self.points[1] - self.points[0])
                .cross(self.points[2] - self.points[0])
                .length()
                > 1e-8
            && self.tets.iter().enumerate().all(|(i, t)| {
                let mut ids = t.ids;
                ids.sort_unstable();
                t.ids.iter().all(|&j| j < 8)
                    && !self.tets[..i].iter().any(|other| {
                        let mut old = other.ids;
                        old.sort_unstable();
                        ids == old
                    })
                    && t.volume > 1e-9
                    && (volume(t.ids.map(|j| self.points[j])) / t.volume - 1.).abs() < 1e-4
            })
    }
}

pub(super) struct Cage {
    pub spec: Region,
    pub entity: Entity,
    // World offsets relative to animated targets, including calibrated gravity.
    pub u: [Vec3; 8],
    pub v: [Vec3; 8],
    pub sag: Vec3,
    pub error: f32,
    pub invalid: bool,
}

fn inverse_mass(i: usize) -> f32 {
    if i < 4 { 0. } else { INV_MASS }
}

fn xpbd(c: f32, alpha: f32, denominator: f32, lambda: &mut f32) -> f32 {
    let change = (-c - alpha * *lambda) / (denominator + alpha);
    *lambda += change;
    change
}

fn cage_volume(x: &[Vec3; 8], spec: &Region) -> (f32, [Vec3; 8]) {
    let mut gradients = [Vec3::ZERO; 8];
    let mut total = 0.;
    for flip in 0usize..4 {
        // Reflect in the two surface axes. Odd reflections change winding.
        let factor = if flip.count_ones() == 1 {
            -1. / 24.
        } else {
            1. / 24.
        };
        for tet in &spec.tets {
            // The exporter swaps the middle pair on a reflected patch.
            // Evaluate matching edges in the same order on both sides and
            // carry the winding in the sign to avoid asymmetric rounding.
            let mut order = tet.ids;
            let factor = if order[1] > order[2] {
                order.swap(1, 2);
                -factor
            } else {
                factor
            };
            let ids = order.map(|i| i ^ flip);
            let [a, b, c, d] = ids.map(|i| x[i]);
            let gb = (c - a).cross(d - a) * factor;
            let gc = (d - a).cross(b - a) * factor;
            let gd = (b - a).cross(c - a) * factor;
            total += (b - a).dot(gb);
            for (i, g) in ids.into_iter().zip([-gb - gc - gd, gb, gc, gd]) {
                gradients[i] += g;
            }
        }
    }
    (total, gradients)
}

impl Cage {
    pub fn new(spec: Region, entity: Entity) -> Self {
        Self {
            spec,
            entity,
            u: default(),
            v: default(),
            sag: Vec3::ZERO,
            error: 0.,
            invalid: false,
        }
    }

    pub fn reset(&mut self) {
        self.u = default();
        self.v = default();
        self.error = 0.;
        self.invalid = false;
    }

    // Shift load into the nearest free corners, redistributing it at the
    // other corners. Accept only a positive, volume-safe configuration.
    pub fn indent(&mut self, a: &Anchor, delta: Vec3, u: f32, v: f32) {
        let scale = a.pose.scale.y;
        let rest = self.spec.points.map(|p| a.pose.rotation * (p * scale));
        let v0 = cage_volume(&rest, &self.spec).0;
        let weights = [(1. - u) * (1. - v), u * (1. - v), (1. - u) * v, u * v];
        let mut change = delta.clamp_length_max(0.003 * scale);
        for _ in 0..8 {
            let mut x = rest;
            for (i, w) in weights.into_iter().enumerate() {
                x[4 + i] += self.clamp(a, self.u[4 + i] + (w - 0.25) * change);
            }
            let error = (cage_volume(&x, &self.spec).0 / v0 - 1.).abs();
            if error <= 0.05
                && self
                    .spec
                    .tets
                    .iter()
                    .all(|t| volume(t.ids.map(|i| x[i])) > 0.)
            {
                for i in 4..8 {
                    let next = x[i] - rest[i];
                    self.v[i] += (next - self.u[i]) / H;
                    self.u[i] = next;
                }
                self.error = error;
                return;
            }
            change *= 0.5;
        }
    }

    pub fn clamp(&self, a: &Anchor, d: Vec3) -> Vec3 {
        let v = a.pose.rotation.inverse() * d;
        let local = Vec3::from_array(self.spec.axes.map(|axis| axis.dot(v)));
        d / (local / (self.spec.travel_mm * (0.001 * a.pose.scale.y)))
            .length()
            .max(1.)
    }

    #[cfg(test)]
    pub fn step(&mut self, a: &Anchor, breath: f32) {
        self.solve(a, breath, Vec3::ZERO);
    }

    pub fn solve(&mut self, a: &Anchor, breath: f32, flex: Vec3) {
        let spec = &self.spec;
        let scale = a.pose.scale.y;
        let axes = spec.axes.map(|x| a.pose.rotation * x);
        let frame = Mat3::from_cols(axes[0], axes[1], axes[2]);
        let local = frame.transpose();
        let omega = spec.hz * std::f32::consts::TAU;
        let decay = (-2. * spec.damping * H * omega).exp();
        let alpha = Vec3::ONE / (MASS_KG * omega * omega * H * H);
        let limit = spec.travel_mm * (scale * 0.001);
        let gravity = Vec3::NEG_Y * (9.81 * spec.gravity);
        // V1 binds are translation-only. Compensate gravity in that pose,
        // retaining changes in gravity direction when the anchor tilts.
        let bind = Mat3::from_cols(spec.axes[0], spec.axes[1], spec.axes[2]);
        let sag_local = (bind.transpose() * gravity) / (omega * omega);
        self.sag = frame * sag_local;
        // Split the velocity update: exponentially damp the previous
        // velocity, then apply the full gravity and anchor impulse once.
        // This keeps the static XPBD equilibrium at g / omega squared.
        let target = (frame.z_axis + 0.5 * frame.y_axis) * breath * scale + flex - self.sag;
        let rest = spec.points.map(|p| a.pose.rotation * (p * scale));
        let old = self.u;
        let mut x = rest;
        for i in 4..8 {
            let w = a.angular_velocity;
            let accel =
                a.acceleration + a.angular_acceleration.cross(rest[i]) + w.cross(w.cross(rest[i]));
            let velocity =
                frame * ((local * self.v[i]) * decay) + (gravity - spec.gain * accel) * H;
            x[i] += old[i] + velocity * H;
        }
        let mut attachments = [Vec3::ZERO; 8];
        let mut edges = [0.; EDGES.len()];
        let mut volume_lambda = 0.;
        // Normalize the volume constraint by rest area so its compliance
        // is in m/N, independent of the size of the authored patch.
        let area = (rest[1] - rest[0]).cross(rest[2] - rest[0]).length();
        let v0 = spec.tets.iter().map(|t| t.volume).sum::<f32>() * scale.powi(3);
        for _ in 0..4 {
            x[..4].copy_from_slice(&rest[..4]);
            for i in 4..8 {
                for j in 0..3 {
                    let c = axes[j].dot(x[i] - rest[i] - target);
                    x[i] +=
                        axes[j] * (INV_MASS * xpbd(c, alpha[j], INV_MASS, &mut attachments[i][j]));
                }
            }
            for (k, (i, j)) in EDGES.iter().copied().enumerate() {
                let delta = x[i] - x[j];
                let c = delta.length() - rest[i].distance(rest[j]);
                let change = delta.normalize_or_zero()
                    * xpbd(
                        c,
                        0.2 / (H * H),
                        inverse_mass(i) + inverse_mass(j),
                        &mut edges[k],
                    );
                x[i] += change * inverse_mass(i);
                x[j] -= change * inverse_mass(j);
            }
            // One compliant volume constraint for the whole cage. Average
            // the four possible body diagonals to give every corner the
            // same influence. A hard constraint per tet would pin the free
            // apex of every tetrahedron on the fixed face.
            let (v, mut gradients) = cage_volume(&x, spec);
            let mut denom = 0.;
            for g in &mut gradients[4..] {
                *g /= area;
                denom += INV_MASS * g.length_squared();
            }
            let dl = xpbd((v - v0) / area, 0.04 / (H * H), denom, &mut volume_lambda);
            for i in 4..8 {
                x[i] += gradients[i] * (INV_MASS * dl);
            }
            for i in 4..8 {
                let delta = x[i] - rest[i];
                x[i] = rest[i] + delta / ((local * delta) / limit).length().max(1.);
            }
        }
        // Backtrack toward the known valid rest configuration on a conflicting
        // travel/volume projection. Never publish an inverted element.
        for _ in 0..12 {
            let error = (cage_volume(&x, spec).0 / v0 - 1.).abs();
            for t in &spec.tets {
                let v = volume(t.ids.map(|i| x[i])) / (t.volume * scale.powi(3));
                if !v.is_finite() || v <= 0. {
                    self.reset();
                    self.invalid = true;
                    return;
                }
            }
            if error <= 0.05 {
                self.error = error;
                for i in 4..8 {
                    self.u[i] = x[i] - rest[i];
                    self.v[i] = (self.u[i] - old[i]) / H;
                }
                return;
            }
            for i in 4..8 {
                x[i] = rest[i].lerp(x[i], (0.049 / error).min(0.98));
            }
        }
        self.reset();
        self.invalid = true;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::secondary::clock::Clock;

    pub(crate) fn sample() -> Region {
        let points = std::array::from_fn(|i| {
            Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, (i >> 2) as f32) * 0.07
        });
        let tets = [
            [0, 1, 3, 7],
            [0, 5, 1, 7],
            [0, 3, 2, 7],
            [0, 2, 6, 7],
            [0, 4, 5, 7],
            [0, 6, 4, 7],
        ]
        .map(|ids| Tet {
            ids,
            volume: volume(ids.map(|i| points[i])),
        });
        Region {
            name: String::from("belly"),
            anchor: 0,
            hz: Vec3::new(5., 5., 4.),
            damping: 0.72,
            gain: 0.5,
            gravity: 0.2,
            travel_mm: Vec3::new(9., 12., 14.),
            axes: [Vec3::X, Vec3::Y, Vec3::Z],
            pinned: [0, 1, 2, 3],
            surface: [4, 5, 6, 7],
            points,
            tets,
        }
    }

    #[test]
    fn calibrated_sag_and_mirror_pulse() {
        for sign in [1., -1.] {
            let mut clock = Clock::default();
            let mut cage = Cage::new(sample(), Entity::PLACEHOLDER);
            assert!(cage.spec.valid());
            for i in 0..=126 {
                let t = (i - 120_i32).max(0) as f32 / 60.;
                let pose = Transform::from_xyz(0., sign * 3. * t * t, 0.);
                clock
                    .advance_with(f64::from(i) / 60., None, vec![pose], |a| {
                        cage.step(&a[0], 0.)
                    })
                    .unwrap();
                if i == 120 {
                    assert!((cage.sag.y + 0.001988).abs() < 1e-5);
                    assert!(cage.u.iter().all(|p| p.length() < 1e-5));
                }
                assert!(!cage.invalid && cage.error <= 0.05);
                assert_eq!(cage.u[..4], [Vec3::ZERO; 4]);
            }
            assert!(sign * cage.u[4..].iter().map(|p| p.y).sum::<f32>() < -0.004);
        }
    }

    #[test]
    fn mirrored_pulses_and_breathing_move_every_surface_corner() {
        for (axis, breath) in [
            (Vec3::X, 0.),
            (Vec3::Y, 0.),
            (Vec3::Z, 0.),
            (Vec3::ZERO, 0.0024),
        ] {
            let reflect = Vec3::new(-1., 1., 1.);
            let mut right = sample();
            right.points = right.points.map(|p| p * reflect);
            for tet in &mut right.tets {
                tet.ids.swap(1, 2);
            }
            assert!(right.valid());
            let mut l = Cage::new(sample(), Entity::PLACEHOLDER);
            let mut r = Cage::new(right, Entity::PLACEHOLDER);
            for _ in 0..if breath > 0. { 240 } else { 12 } {
                l.step(
                    &Anchor {
                        acceleration: axis * 6.,
                        ..default()
                    },
                    breath,
                );
                r.step(
                    &Anchor {
                        acceleration: axis * reflect * 6.,
                        ..default()
                    },
                    breath,
                );
                for i in 4..8 {
                    assert_eq!(l.u[i] * reflect, r.u[i]);
                    assert!(!l.invalid && !r.invalid && l.error <= 0.05 && r.error <= 0.05);
                }
            }
            for p in &l.u[4..] {
                if breath > 0. {
                    assert!(p.z > 0.0015 && p.x.abs() < 0.0002, "{p:?}");
                } else {
                    assert!(p.dot(axis) < -0.001, "{p:?}");
                }
            }
        }
    }

    #[test]
    fn indentation_cap_scales_with_the_fitted_anchor() {
        for scale in [0.8, 1., 1.2] {
            let mut c = Cage::new(sample(), Entity::PLACEHOLDER);
            let a = Anchor {
                pose: Transform::from_scale(Vec3::splat(scale)),
                ..default()
            };
            c.indent(&a, Vec3::Z * 0.01, 1., 1.);
            assert!((c.u[7].z - 0.003 * scale * 0.75).abs() < 1e-7);
        }
    }

    #[test]
    fn pressure_moves_corner_seven_beyond_the_old_tet_volume_cap() {
        let mut c = Cage::new(sample(), Entity::PLACEHOLDER);
        let a = Anchor::default();
        for _ in 0..4 {
            c.indent(&a, Vec3::NEG_Z * 0.01, 1., 1.);
        }
        assert!(c.u[7].z < -0.007 && c.u[4].z > 0. && c.error <= 0.05);
        assert_eq!(c.u[..4], [Vec3::ZERO; 4]);
    }

    #[test]
    fn rejects_inversions_invalid_indices_and_bad_frames() {
        let mut r = sample();
        r.tets[1].ids.swap(0, 1);
        assert!(!r.valid());
        r.tets[1].ids[2] = 8;
        assert!(!r.valid());
        let mut r = sample();
        r.axes[1] = Vec3::X;
        assert!(!r.valid());
        let mut r = sample();
        r.hz.x = f32::NAN;
        assert!(!r.valid());
    }
}
