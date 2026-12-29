//! Presentation timestamps only. Two anchor samples per authored VRM step.
use bevy::prelude::*;

const STEP_S: f64 = 1. / 120.;
const MAX_STEPS: usize = 4;
pub(super) const MAX_PACKET_GAP_TICKS: u64 = 12;
const CUTOFF_HZ: f32 = 12.;
const TELEPORT_M: f32 = 1.;

#[derive(Default)]
pub(super) struct Clock {
    time: Option<f64>,
    packet: Option<u64>,
    debt_s: f64,
    half_step: bool,
    source: Vec<Transform>,
    pub anchors: Vec<Anchor>,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Anchor {
    pub pose: Transform,
    pub velocity: Vec3,
    pub angular_velocity: Vec3,
    pub acceleration: Vec3,
    pub angular_acceleration: Vec3,
}

#[derive(Default)]
pub(super) struct Batch {
    pub reset: Option<&'static str>,
    #[cfg(test)]
    pub steps: usize,
    #[cfg(test)]
    pub spring_fractions: Vec<f32>,
    #[cfg(test)]
    pub display: f32,
}

#[derive(Default, Clone, Copy)]
pub(super) struct StepBatch {
    pub reset: Option<&'static str>,
    pub steps: usize,
}

// Remove shear before extracting a rotation. Keep fitted axis lengths separate.
pub(super) fn basis(global: GlobalTransform) -> Option<Transform> {
    let m = global.affine().matrix3;
    let x = Vec3::from(m.x_axis).try_normalize()?;
    let z = x.cross(m.y_axis.into()).try_normalize()?;
    let y = z.cross(x);
    let pose = Transform {
        translation: global.translation(),
        rotation: Quat::from_mat3(&Mat3::from_cols(x, y, z)).normalize(),
        scale: Vec3::new(m.x_axis.length(), m.y_axis.length(), m.z_axis.length()),
    };
    valid(&pose).then_some(pose)
}

pub(super) fn valid(t: &Transform) -> bool {
    t.translation.is_finite()
        && t.rotation.is_normalized()
        && t.scale.is_finite()
        && t.scale.abs().min_element() > 1e-8
}

pub(super) fn interpolate(a: Transform, b: Transform, t: f32) -> Transform {
    Transform {
        translation: a.translation.lerp(b.translation, t),
        rotation: a.rotation.slerp(b.rotation, t).normalize(),
        scale: a.scale.lerp(b.scale, t),
    }
}

impl Clock {
    /// Keep the clock timestamp and packet current while a solver sleeps,
    /// without disturbing the saved rest poses or allocating.
    pub fn hold_at(&mut self, now: f64, packet: Option<u64>) {
        if self.time.is_some() && now.is_finite() {
            self.time = Some(now);
            self.packet = packet;
            self.debt_s = 0.;
            self.half_step = false;
        }
    }

    /// Whether advancing to `(now, packet)` would trigger a seek or packet-gap reset.
    pub fn would_discontinue(&self, now: f64, packet: Option<u64>) -> bool {
        !now.is_finite()
            || self.time.is_some_and(|t| now < t)
            || packet
                .zip(self.packet)
                .is_some_and(|(t, p)| t < p || t.saturating_sub(p) > MAX_PACKET_GAP_TICKS)
    }

    /// Seconds from the last sample to `now`.
    pub fn elapsed_s(&self, now: f64) -> f64 {
        self.time.map_or(0., |t| now - t)
    }

    /// Seconds a hitch puts beyond the step budget if the clock advances to `now`.
    /// The first sample after it is a mean over this time as well as its own.
    pub fn dropped_s(&self, now: f64) -> f64 {
        let elapsed = self.time.map_or(0., |t| self.debt_s + (now - t));
        if elapsed.is_finite() {
            (elapsed - MAX_STEPS as f64 * STEP_S).max(0.)
        } else {
            0.
        }
    }

    /// Take the time a hitch dropped into the phase of the authored steps, and
    /// return how many whole ones it holds. The rest shows in `display` and
    /// brings the next step forward. Call it after `advance_into` with the
    /// `dropped_s` from before it.
    pub fn repay(&mut self, dropped_s: f64) -> usize {
        // Rounding this small, in authored steps, cannot withhold a step.
        const SLACK: f64 = 1e-3;
        if dropped_s <= 0. {
            return 0;
        }
        let half_steps = f64::from(self.half_step) + (self.debt_s + dropped_s) / STEP_S;
        let whole = (half_steps * 0.5 + SLACK).floor();
        let rest = (half_steps - 2. * whole).max(0.);
        self.half_step = rest + 2. * SLACK >= 1.;
        self.debt_s = (rest - f64::from(self.half_step)).max(0.) * STEP_S;
        whole as usize
    }

    #[cfg(test)]
    pub fn advance(
        &mut self,
        now: f64,
        packet: Option<u64>,
        source: Vec<Transform>,
    ) -> Option<Batch> {
        self.advance_with(now, packet, source, |_| {})
    }

    pub fn advance_with(
        &mut self,
        now: f64,
        packet: Option<u64>,
        source: Vec<Transform>,
        step: impl FnMut(&[Anchor]),
    ) -> Option<Batch> {
        let mut spring_fractions = Vec::new();
        let batch = self.advance_into(now, packet, &source, &mut spring_fractions, step)?;
        Some(Batch {
            reset: batch.reset,
            #[cfg(test)]
            steps: batch.steps,
            #[cfg(test)]
            spring_fractions,
            #[cfg(test)]
            display: self.display(),
        })
    }

    /// Zero-allocation clock step reusing `self.source`, `self.anchors`, and `spring_fractions`.
    pub fn advance_into(
        &mut self,
        now: f64,
        packet: Option<u64>,
        source: &[Transform],
        spring_fractions: &mut Vec<f32>,
        mut step: impl FnMut(&[Anchor]),
    ) -> Option<StepBatch> {
        spring_fractions.clear();
        if !now.is_finite() || !source.iter().all(valid) {
            *self = default();
            return None;
        }
        let dt = now - self.time.unwrap_or(now);
        let dropped_s = self.dropped_s(now);
        let reset = if self.time.is_none() || self.source.len() != source.len() {
            Some("seed")
        } else if dt < 0. || packet.zip(self.packet).is_some_and(|(t, p)| t < p) {
            Some("seek")
        } else if packet
            .zip(self.packet)
            .is_some_and(|(t, p)| t.saturating_sub(p) > MAX_PACKET_GAP_TICKS)
        {
            Some("packet_gap")
        } else if dt == 0. {
            return Some(default());
        } else if self
            .source
            .iter()
            .zip(source)
            .any(|(a, b)| a.translation.distance(b.translation) > TELEPORT_M)
        {
            Some("teleport")
        } else {
            None
        };
        self.time = Some(now);
        self.packet = packet;
        let mut batch = StepBatch { reset, ..default() };
        if reset.is_some() {
            self.debt_s = 0.;
            self.half_step = false;
            self.anchors.clear();
            self.anchors
                .extend(source.iter().map(|&pose| Anchor { pose, ..default() }));
        } else {
            self.debt_s = (self.debt_s + dt).min(MAX_STEPS as f64 * STEP_S);
            // The first derivative spans any time dropped on a hitch.
            let mut sample_s = (STEP_S + dropped_s) as f32;
            while self.debt_s + 1e-9 >= STEP_S && batch.steps < MAX_STEPS {
                self.debt_s = (self.debt_s - STEP_S).max(0.);
                let fraction = (1. - self.debt_s / dt).clamp(0., 1.) as f32;
                // The filter forgets for as long as the sample lasted.
                let alpha = 1. - (-std::f32::consts::TAU * CUTOFF_HZ * sample_s).exp();
                for ((a, &from), &to) in self.anchors.iter_mut().zip(&self.source).zip(source) {
                    let pose = interpolate(from, to, fraction);
                    let v = (pose.translation - a.pose.translation) / sample_s;
                    let mut delta = pose.rotation * a.pose.rotation.inverse();
                    if delta.w < 0. {
                        delta = -delta;
                    }
                    let w = delta.to_scaled_axis() / sample_s;
                    a.acceleration = a.acceleration.lerp((v - a.velocity) / sample_s, alpha);
                    a.angular_acceleration = a
                        .angular_acceleration
                        .lerp((w - a.angular_velocity) / sample_s, alpha);
                    a.velocity = v;
                    a.angular_velocity = w;
                    a.pose = pose;
                }
                step(&self.anchors);
                sample_s = STEP_S as f32;
                batch.steps += 1;
                self.half_step = !self.half_step;
                if !self.half_step {
                    spring_fractions.push(fraction);
                }
            }
        }
        self.source.clear();
        self.source.extend_from_slice(source);
        Some(batch)
    }

    /// How far the time shown runs past the last authored step, as a share of one.
    pub fn display(&self) -> f32 {
        (f32::from(self.half_step) + (self.debt_s / STEP_S) as f32) * 0.5
    }

    /// Where an authored step falls within a frame of `elapsed_s`, from 0 at the
    /// last sample to 1 now, when `left` more steps follow it. Call it after
    /// `repay`: the fractions from `advance_into` leave dropped time out.
    pub fn fraction(&self, left: f64, elapsed_s: f64) -> f32 {
        let half_steps = f64::from(self.half_step) + 2. * left;
        (1. - (self.debt_s + half_steps * STEP_S) / elapsed_s).clamp(0., 1.) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pose(x: f32) -> Vec<Transform> {
        vec![Transform::from_xyz(x, 0., 0.).with_rotation(Quat::from_rotation_y(x))]
    }

    #[test]
    fn timestamped_translation_and_shortest_arc_survive_pause() {
        let mut clock = Clock::default();
        clock.advance(0., None, pose(0.)).unwrap();
        assert_eq!(clock.anchors[0].velocity, Vec3::ZERO);
        let mut target = pose(0.02);
        target[0].rotation = -target[0].rotation;
        let batch = clock.advance(2. * STEP_S, None, target).unwrap();
        assert_eq!(batch.steps, 2);
        assert_eq!(batch.spring_fractions, [1.]);
        let a = &clock.anchors[0];
        assert!((a.velocity.x - 1.2).abs() < 1e-4);
        assert!((a.angular_velocity.y - 1.2).abs() < 1e-4);
        assert!(a.acceleration.x > 0. && a.angular_acceleration.y > 0.);
        assert_eq!(
            clock.advance(2. * STEP_S, None, pose(0.4)).unwrap().steps,
            0
        );
        assert_eq!(clock.anchors[0].pose.translation.x, 0.02);
    }

    #[test]
    fn a_hitch_keeps_its_phase_whatever_came_before() {
        for lead in 0..8 {
            for hitch in 0..60 {
                // Leads and hitches in quarters of an authored step.
                let [lead_s, hitch_s] = [lead, hitch].map(|q| q as f64 * STEP_S * 0.5);
                let mut c = Clock::default();
                c.advance(0., None, pose(0.)).unwrap();
                let mut steps = 0;
                let mut now = 0.;
                for dt in [lead_s, hitch_s, 0., 3.5 * STEP_S] {
                    now += dt;
                    let dropped_s = c.dropped_s(now);
                    steps += c
                        .advance(now, None, pose(0.))
                        .unwrap()
                        .spring_fractions
                        .len();
                    steps += c.repay(dropped_s);
                    let shown = steps as f64 + f64::from(c.display());
                    let due = now / (2. * STEP_S);
                    assert!((shown - due).abs() < 1e-5, "{lead} {hitch}: {shown} {due}");
                    assert!((0. ..1.).contains(&c.display()), "{lead} {hitch}");
                }
            }
        }
    }

    #[test]
    fn each_step_of_a_hitch_has_its_own_share_of_the_frame() {
        // Frames in half steps, after a lead that leaves a half step over or not.
        for (lead, halves, expected) in [
            (0, 2, &[1.][..]),
            (0, 6, &[1. / 3., 2. / 3., 1.]),
            (0, 5, &[0.4, 0.8]),
            (1, 6, &[1. / 6., 0.5, 5. / 6.]),
            (1, 5, &[0.2, 0.6, 1.]),
            (0, 10, &[0.2, 0.4, 0.6, 0.8, 1.]),
        ] {
            let mut c = Clock::default();
            c.advance(0., None, pose(0.)).unwrap();
            let lead_s = f64::from(lead) * STEP_S;
            c.advance(lead_s, None, pose(0.)).unwrap();
            let now = lead_s + f64::from(halves) * STEP_S;
            let (elapsed_s, dropped_s) = (c.elapsed_s(now), c.dropped_s(now));
            let own = c.advance(now, None, pose(0.)).unwrap().spring_fractions;
            let steps = own.len() + c.repay(dropped_s);
            let seen: Vec<_> = (0..steps)
                .rev()
                .map(|left| c.fraction(left as f64, elapsed_s))
                .collect();
            assert_eq!(seen.len(), expected.len(), "{lead} {halves}");
            for (a, b) in seen.iter().zip(expected) {
                assert!((a - b).abs() < 1e-5, "{lead} {halves}: {seen:?}");
            }
        }
    }

    #[test]
    fn authored_step_count_is_independent_of_present_rate() {
        for hz in [30, 60, 120] {
            let mut c = Clock::default();
            let mut ticks = 0;
            let mut springs = 0;
            for frame in 0..=hz {
                let t = frame as f64 / hz as f64;
                let b = c.advance(t, None, pose(t as f32)).unwrap();
                ticks += b.steps;
                springs += b.spring_fractions.len();
            }
            assert_eq!((ticks, springs), (120, 60));
            assert!((c.anchors[0].velocity.x - 1.).abs() < 1e-4);
        }
    }

    #[test]
    fn hitch_caps_steps_without_losing_history_or_carrying_debt() {
        let mut c = Clock::default();
        c.advance(0., None, pose(0.)).unwrap();
        c.advance(0.025, None, pose(0.025)).unwrap();
        assert_eq!(c.dropped_s(0.026), 0.);
        assert!((c.dropped_s(0.525) - (0.5 - 4. * STEP_S)).abs() < 1e-9);
        assert_eq!((c.dropped_s(0.), c.dropped_s(f64::NAN)), (0., 0.));
        let b = c.advance(0.067, None, pose(0.067)).unwrap();
        assert_eq!(b.reset, None);
        assert_eq!((b.steps, b.spring_fractions.len()), (MAX_STEPS, 2));
        assert!((b.display - 0.5).abs() < 1e-6);
        assert!((c.anchors[0].velocity.x - 1.).abs() < 1e-4);
        assert_eq!(
            c.advance(0.067 + STEP_S, None, pose(0.075)).unwrap().steps,
            1
        );
    }

    #[test]
    fn a_hitch_forgets_old_acceleration_as_time_passing_would() {
        let mut c = Clock::default();
        c.advance(0., None, pose(0.)).unwrap();
        c.advance(STEP_S, None, pose(0.01)).unwrap();
        assert!(c.anchors[0].acceleration.x > 50.);
        // Half a second at rest. Only the mean deceleration over it remains.
        c.advance(STEP_S + 0.5, None, pose(0.01)).unwrap();
        let a = &c.anchors[0];
        assert!(a.acceleration.length() < 1., "{}", a.acceleration);
        assert!(a.angular_acceleration.length() < 1.);
    }

    #[test]
    fn discontinuities_clear_derivatives_and_bound_work() {
        let mut c = Clock::default();
        c.advance(0., Some(0), pose(0.)).unwrap();
        assert_eq!(
            c.advance(4. * STEP_S, Some(12), pose(0.1)).unwrap().steps,
            4
        );
        for (t, tick, x, reason) in [
            (5., 13, 2., "teleport"),
            (6., 26, 2., "packet_gap"),
            (5., 27, 2., "seek"),
        ] {
            assert_eq!(
                c.advance(t * STEP_S, Some(tick), pose(x)).unwrap().reset,
                Some(reason)
            );
            assert_eq!(c.anchors[0].velocity, Vec3::ZERO);
        }
        assert!(c.advance(1., None, pose(f32::NAN)).is_none());
        assert_eq!(c.advance(2., None, pose(1.)).unwrap().reset, Some("seed"));
    }

    #[test]
    fn equal_endpoints_can_hide_a_midstep_lift() {
        let mut held = Clock::default();
        let mut lifted = Clock::default();
        for clock in [&mut held, &mut lifted] {
            let mut calls = 0;
            let batch = clock
                .advance_with(0., None, pose(0.), |_| calls += 1)
                .unwrap();
            assert_eq!((batch.reset, batch.steps, calls), (Some("seed"), 0, 0));
        }

        let mut held_samples = Vec::new();
        let batch = held
            .advance_with(2. / 60., None, pose(0.), |samples| {
                held_samples.push((samples[0].pose.translation.x, samples[0].velocity.x));
            })
            .unwrap();
        assert_eq!((batch.reset, batch.steps), (None, 4));
        assert_eq!(batch.spring_fractions.len(), 2);
        for (actual, expected) in batch.spring_fractions.iter().zip([0.5, 1.]) {
            assert!((actual - expected).abs() <= 1e-6);
        }
        assert!(batch.display.abs() <= 1e-6);
        assert_eq!(held_samples, [(0., 0.); 4]);

        let mut lifted_samples = Vec::new();
        for (now, x) in [(1. / 60., 0.02), (2. / 60., 0.)] {
            let batch = lifted
                .advance_with(now, None, pose(x), |samples| {
                    lifted_samples.push((samples[0].pose.translation.x, samples[0].velocity.x));
                })
                .unwrap();
            assert_eq!((batch.reset, batch.steps), (None, 2));
            assert_eq!(batch.spring_fractions.len(), 1);
            assert!((batch.spring_fractions[0] - 1.).abs() <= 1e-6);
            assert!(batch.display.abs() <= 1e-6);
        }
        assert_eq!(lifted_samples.len(), 4);
        let expected = [(0.01, 1.2), (0.02, 1.2), (0.01, -1.2), (0., -1.2)];
        for ((x, velocity), (expected_x, expected_velocity)) in
            lifted_samples.into_iter().zip(expected)
        {
            assert!((x - expected_x).abs() <= 1e-6, "{x} {expected_x}");
            assert!(
                (velocity - expected_velocity).abs() <= 1e-5,
                "{velocity} {expected_velocity}"
            );
        }
    }
}
