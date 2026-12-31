//! Turn steering and support bearing, a causal procedural adaptation of Ajian
//! Motion 6.4.0 (MIT, commit 73f579e6e436990937cc557ed9128f97de1f97cf),
//! `steering.py`, `banking.py` and `feet.py`.
//!
//! Upstream smooths a whole take and reads its future heading. This reads only
//! the turns already made: a lead is the filtered yaw rate times a lead time.
//! None of upstream's fitted parameters are used.
//!
//! `+X` is the character's own left, so a positive yaw is a left turn. A left
//! turn leads with a positive yaw and banks with a negative roll. Upstream names
//! the sides the other way round.

use super::{PIN_UNPIN_S, QuinticBlend};

/// Upstream `phase.py` rejects a faster heading change. This limits it instead.
pub(crate) const MAX_RATE_RAD_S: f32 = 3.13;
pub(crate) const BANK_CAP_RAD: f32 = 0.19;
const HIP_CAP_RAD: f32 = 0.128;
const CHEST_CAP_RAD: f32 = 0.249;
const HEAD_CAP_RAD: f32 = 0.627;
// Upstream reads the heading 0.083 s ahead for the chest and 0.237 s for the
// gaze, and gives the pelvis 0.58 of its turn.
const HIP_LEAD_S: f32 = 0.58 * CHEST_LEAD_S;
const CHEST_LEAD_S: f32 = 0.083;
const HEAD_LEAD_S: f32 = 0.237;
const BANK_SHARE: f32 = 0.79;
const GRAVITY_MPS2: f32 = 9.81;
// A turn made in one tick is spread over this time, then eased again.
const SPREAD_S: f32 = 0.06;
const EASE_RATE: f32 = 16.;
/// A held foot lets go of its bearing past this, before the leg winds.
pub(crate) const BEARING_MAX_RAD: f32 = 0.6;

// The bearing a planted shoe holds while the body turns over it.
#[derive(Clone, Copy, Debug, Default)]
struct Bearing {
    // The turn made since the shoe was planted, undone.
    held: Option<f32>,
    // Off the visible heading, as posed.
    yaw: f32,
    release: QuinticBlend,
}

/// Yaw of each segment ahead of the body, positive to the left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Leads {
    pub(crate) hip: f32,
    pub(crate) chest: f32,
    pub(crate) head: f32,
}

impl Leads {
    pub(crate) fn scaled(self, by: f32) -> Self {
        Self {
            hip: self.hip * by,
            chest: self.chest * by,
            head: self.head * by,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Steering {
    spread: f32,
    rate: f32,
    accel: f32,
    feet: [Bearing; 2],
}

fn ease(x: f32, low: f32, high: f32) -> f32 {
    let t = ((x - low) / (high - low)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn soft(x: f32, cap: f32) -> f32 {
    cap * (x / cap).tanh()
}

/// How far the speed is enough to steer by: none standing, all at a walk.
pub(crate) fn load(speed: f32) -> f32 {
    ease(speed, 0.10, 0.72)
}

/// Share of its bearing a planted foot holds. It fades out toward a sprint.
pub(crate) fn curve_lock(speed: f32) -> f32 {
    load(speed) * (1. - ease(speed, 3.15, 4.15))
}

impl Steering {
    /// Takes one fixed tick's yaw. `cancel` lets a turn run out without taking
    /// more, for a jump, a dash or a dodge.
    pub(crate) fn advance(&mut self, yaw: f32, dt: f32, cancel: bool) {
        if !(dt.is_finite() && dt > 0.) {
            return;
        }
        let yaw = if cancel || !yaw.is_finite() { 0. } else { yaw };
        if cancel {
            self.spread = 0.;
        }
        let keep = (-dt / SPREAD_S).exp();
        self.spread =
            (self.spread * keep + yaw / dt * (1. - keep)).clamp(-MAX_RATE_RAD_S, MAX_RATE_RAD_S);
        // Exact critically damped step.
        let offset = self.rate - self.spread;
        let slope = (self.accel + EASE_RATE * offset) * dt;
        let decay = (-EASE_RATE * dt).exp();
        self.rate = self.spread + (offset + slope) * decay;
        self.accel = (self.accel - EASE_RATE * slope) * decay;
    }

    /// Takes one fixed tick of foot `side`. A planted shoe stays on the bearing
    /// it landed with. A lifted one gives it back over the release of its pin.
    pub(crate) fn hold_foot(&mut self, side: usize, planted: bool, turn: f32, speed: f32, dt: f32) {
        let Some(foot) = self.feet.get_mut(side) else {
            return;
        };
        let weight = curve_lock(speed);
        if !(turn.is_finite() && weight.is_finite() && dt.is_finite() && dt > 0.) {
            *foot = Bearing::default();
            return;
        }
        if planted && !foot.release.is_active() {
            // Standing still there is nothing to hold, so the next step starts
            // from the heading it has then.
            let held = match foot.held {
                Some(held) if weight > 0. => (held - turn).clamp(-BEARING_MAX_RAD, BEARING_MAX_RAD),
                _ => 0.,
            };
            foot.held = Some(held);
            foot.yaw = held * weight;
            return;
        }
        if foot.held.take().is_some() {
            foot.release = QuinticBlend::clamped(foot.yaw, 0., 0., PIN_UNPIN_S);
        }
        foot.release.advance(dt);
        foot.yaw = foot.release.value();
    }

    /// The yaw foot `side` is posed with, off the visible heading.
    pub(crate) fn foot_yaw(&self, side: usize) -> f32 {
        self.feet.get(side).map_or(0., |foot| foot.yaw)
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }

    /// Filtered yaw rate in rad/s.
    #[cfg(test)]
    pub(crate) fn rate(&self) -> f32 {
        self.rate
    }

    /// Roll about the line of travel that leans into the turn.
    pub(crate) fn bank(&self, speed: f32) -> f32 {
        let lean = (speed * self.rate).atan2(GRAVITY_MPS2);
        -soft(BANK_SHARE * lean, BANK_CAP_RAD) * load(speed)
    }

    pub(crate) fn leads(&self, speed: f32) -> Leads {
        let lead = |seconds: f32, cap: f32| soft(self.rate * seconds, cap) * load(speed);
        Leads {
            hip: lead(HIP_LEAD_S, HIP_CAP_RAD),
            chest: lead(CHEST_LEAD_S, CHEST_CAP_RAD),
            head: lead(HEAD_LEAD_S, HEAD_CAP_RAD),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const STEP: f32 = 1. / 60.;

    fn steady(rate: f32) -> Steering {
        let mut steering = Steering::default();
        for _ in 0..120 {
            steering.advance(rate * STEP, STEP, false);
        }
        steering
    }

    #[test]
    fn a_left_turn_leads_left_and_banks_left_and_a_right_turn_mirrors_it() {
        let (left, right) = (steady(1.), steady(-1.));
        assert!((left.rate() - 1.).abs() < 1e-4);
        let (l, r) = (left.leads(1.55), right.leads(1.55));
        // `+X` is the left: a positive yaw carries `+Z` there, and a negative
        // roll carries `+Y` there.
        assert!(left.bank(1.55) < 0. && right.bank(1.55) > 0.);
        assert!(0. < l.hip && l.hip < l.chest && l.chest < l.head);
        assert_eq!(l, r.scaled(-1.));
        assert_eq!(left.bank(1.55), -right.bank(1.55));
        let ideal = 0.79 * (1.55_f32 / 9.81).atan();
        assert!((left.bank(1.55) + soft(ideal, BANK_CAP_RAD)).abs() < 1e-4);
    }

    #[test]
    fn every_output_stays_in_bounds_and_runs_out() {
        for yaw in [PI, -PI, 30., f32::NAN, f32::INFINITY] {
            let mut steering = Steering::default();
            for _ in 0..60 {
                steering.advance(yaw, STEP, false);
                let leads = steering.leads(4.5);
                assert!(steering.rate().abs() <= MAX_RATE_RAD_S);
                assert!(steering.bank(4.5).abs() <= BANK_CAP_RAD);
                assert!(leads.hip.abs() <= HIP_CAP_RAD && leads.chest.abs() <= CHEST_CAP_RAD);
                assert!(leads.head.abs() <= HEAD_CAP_RAD);
            }
            for _ in 0..120 {
                steering.advance(yaw, STEP, true);
            }
            assert!(steering.rate().abs() < 1e-6);
        }
    }

    #[test]
    fn a_turn_made_in_one_tick_never_snaps_the_head() {
        let mut steering = Steering::default();
        let (mut last, mut most) = (0_f32, 0_f32);
        for tick in 0..90 {
            steering.advance(if tick == 0 { PI / 2. } else { 0. }, STEP, false);
            let head = steering.leads(1.55).head;
            assert!((head - last).abs() < 0.07, "tick {tick}: {last} to {head}");
            (last, most) = (head, most.max(head));
        }
        assert!(most > 0.1 && last.abs() < 1e-3, "{most} {last}");
    }

    #[test]
    fn a_standing_or_sprinting_foot_holds_no_bearing() {
        assert_eq!((curve_lock(0.), curve_lock(4.15)), (0., 0.));
        assert_eq!((curve_lock(1.55), curve_lock(3.15)), (1., 1.));
        assert!((curve_lock(3.65) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn a_planted_shoe_holds_its_bearing_and_gives_it_back_without_a_snap() {
        let mut steering = Steering::default();
        for _ in 0..11 {
            steering.hold_foot(0, true, 0.02, 1.55, STEP);
        }
        assert!((steering.foot_yaw(0) + 0.2).abs() < 1e-6);
        assert_eq!(steering.foot_yaw(1), 0.);
        let mut last = steering.foot_yaw(0);
        for _ in 0..6 {
            steering.hold_foot(0, false, 0.02, 1.55, STEP);
            let yaw = steering.foot_yaw(0);
            assert!(yaw >= last && yaw - last < 0.09, "{last} to {yaw}");
            last = yaw;
        }
        assert_eq!(last, 0.);
        for _ in 0..90 {
            steering.hold_foot(0, true, -0.05, 1.55, STEP);
        }
        assert_eq!(steering.foot_yaw(0), BEARING_MAX_RAD);
        steering.hold_foot(0, true, -0.05, 0., STEP);
        assert_eq!(steering.foot_yaw(0), 0.);
        steering.reset();
        assert_eq!(steering.foot_yaw(0), 0.);
    }
}
