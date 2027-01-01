//! Presentation only. Neither predicted nor interpolated poses feed ZoneView.
use crate::{OwnerState, TICK, Who};
use elnath_core::{PositionMm, Region};
use elnath_sim::{Body, MovementTerrain, RegionIntent};
use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

const SNAP_MM: f32 = 1_000.;
const CORRECTION_SECONDS: f32 = 0.075;
const DELAY_TICKS: f64 = 3.;
const HISTORY: usize = 120;
const REMOTE_SAMPLES: usize = 16;
// 255 other seats, 16 residents and 8 wildlife. A reserve, not an admission cap.
const REMOTE_CAPACITY: usize = 255 + 16 + 8;
const REMOTE_MAX_GAP_TICKS: u64 = 12;
const REMOTE_TELEPORT_MM: f64 = 1_000.;
const REMOTE_CHORD_MM: f64 = 5.;
const REMOTE_BEND_MM: f64 = 13.;
const MAX_FRAME_TICKS: f64 = 15.;

fn saturate(mm: i64) -> i32 {
    mm.clamp(i32::MIN.into(), i32::MAX.into()) as i32
}

fn lerp(a: PositionMm, b: PositionMm, fraction: f32) -> PositionMm {
    PositionMm(std::array::from_fn(|i| {
        let (from, to) = (i64::from(a.0[i]), i64::from(b.0[i]));
        saturate(from + ((to - from) as f32 * fraction).round() as i64)
    }))
}

struct PendingStep {
    seq: u32,
    remaining_after: u16,
    delta: [i16; 3],
}

/// The authoritative checkpoint, replayed movement and a separate visual error.
/// Record actual elapsed steps, never the entire requested hold. New submissions
/// replace older holds, so replaying each requested duration would multiply speed.
pub struct Prediction {
    terrain: MovementTerrain,
    anchor: (u32, Body, u16),
    body: Body,
    pending: VecDeque<PendingStep>,
    seq: u32,
    delta: [i16; 3],
    left: u16,
    fraction: f64,
    error_mm: [f32; 3],
}

impl Prediction {
    pub fn new(region: &Region, owner: &OwnerState) -> Result<Self, &'static str> {
        Ok(Self {
            terrain: MovementTerrain::new(region)?,
            anchor: (owner.seq, owner.body, owner.remaining),
            body: owner.body,
            pending: VecDeque::with_capacity(HISTORY),
            seq: owner.seq,
            delta: [0; 3],
            left: 0,
            fraction: 0.,
            error_mm: [0.; 3],
        })
    }

    /// Call only after a successful submit. Non-movement cancels the hold.
    pub fn submitted(&mut self, seq: u32, intent: RegionIntent, ticks: u16) {
        let old_step = self.step();
        self.seq = seq;
        (self.delta, self.left) = match intent {
            RegionIntent::Move(delta) => (delta, ticks.min(crate::MAX_HOLD_TICKS)),
            _ => ([0; 3], 0),
        };
        // A release or turn between fixed ticks must not erase the partial
        // stride already drawn (or apply a new direction retroactively).
        if self.fraction > 0. && old_step != self.step() {
            let old_next = self.terrain.predict(self.body, old_step);
            let previous = lerp(self.body.position, old_next.position, self.fraction as f32);
            self.preserve_position(previous);
        }
    }

    fn step(&self) -> [i16; 3] {
        if self.left > 0 { self.delta } else { [0; 3] }
    }

    fn sample(&self) -> PositionMm {
        let next = self.terrain.predict(self.body, self.step());
        lerp(self.body.position, next.position, self.fraction as f32)
    }

    /// Rebase only on an ordered owner message. Replicated poses and the zone
    /// stamp travel independently and must never acknowledge local movement.
    fn reconcile(&mut self, owner: &OwnerState) {
        let last_acked_seq = owner.seq;
        let checkpoint = (last_acked_seq, owner.body, owner.remaining);
        // A hold can only count down. Equal remaining ticks still allow
        // new vertical motion after a one-tick jump has been acknowledged.
        if self.anchor == checkpoint
            || (last_acked_seq == self.anchor.0 && owner.remaining > self.anchor.2)
            || (last_acked_seq != self.anchor.0 && !crate::newer(last_acked_seq, self.anchor.0))
        {
            return;
        }
        let previous = self.sample();
        self.anchor = checkpoint;
        // Both counts are post-step. Equality identifies the acknowledged tick.
        self.pending.retain(|step| {
            crate::newer(step.seq, last_acked_seq)
                || (step.seq == last_acked_seq && step.remaining_after < owner.remaining)
        });
        if last_acked_seq == self.seq {
            self.left = self.left.min(owner.remaining);
        }
        self.body = owner.body;
        for step in &self.pending {
            self.body = self.terrain.predict(self.body, step.delta);
        }
        self.preserve_position(previous);
    }

    fn preserve_position(&mut self, previous: PositionMm) {
        let corrected = self.sample();
        for (i, error) in self.error_mm.iter_mut().enumerate() {
            *error += (i64::from(previous.0[i]) - i64::from(corrected.0[i])) as f32;
        }
        if self.error_mm.iter().map(|x| x * x).sum::<f32>() > SNAP_MM * SNAP_MM {
            self.error_mm = [0.; 3];
        }
    }

    /// Advance local input in simulation-sized sweeps and sample a fractional
    /// sweep between ticks. Limit work after a stalled window or lost link.
    pub fn frame(&mut self, elapsed: Duration, owner: &OwnerState) -> PositionMm {
        self.fraction += (elapsed.as_secs_f64() / TICK.as_secs_f64()).min(MAX_FRAME_TICKS);
        while self.fraction >= 1. {
            self.fraction -= 1.;
            let delta = self.step();
            let holding = self.left > 0;
            self.left = self.left.saturating_sub(1);
            self.body = self.terrain.predict(self.body, delta);
            // The first ack can arrive while this hold is still advancing.
            if crate::newer(self.seq, self.anchor.0) || (self.seq == self.anchor.0 && holding) {
                if self.pending.len() == HISTORY {
                    self.pending.pop_front();
                }
                self.pending.push_back(PendingStep {
                    seq: self.seq,
                    remaining_after: self.left,
                    delta,
                });
            }
        }
        self.reconcile(owner);
        let mut at = self.sample();
        let decay = (-elapsed.as_secs_f32() / CORRECTION_SECONDS).exp();
        for (axis, error) in at.0.iter_mut().zip(&mut self.error_mm) {
            *error *= decay;
            *axis = saturate(i64::from(*axis) + error.round() as i64);
        }
        at
    }
}

#[derive(Clone, Copy, Default)]
struct Knot {
    tick: u64,
    at: PositionMm,
}

impl Knot {
    fn edge(self, next: Self) -> Option<(f64, [f64; 3])> {
        let ticks = next.tick - self.tick;
        let delta = std::array::from_fn(|i| f64::from(next.at.0[i]) - f64::from(self.at.0[i]));
        (ticks <= REMOTE_MAX_GAP_TICKS && dot(delta, delta) <= REMOTE_TELEPORT_MM.powi(2))
            .then_some((ticks as f64, delta))
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

// PCHIP's weighted harmonic mean of the two secants, in mm/tick.
fn tangent(h0: f64, d0: f64, h1: f64, d1: f64) -> f64 {
    let (v0, v1) = (d0 / h0, d1 / h1);
    if v0 * v1 <= 0. {
        return 0.;
    }
    let (w0, w1) = (2. * h1 + h0, h1 + 2. * h0);
    (w0 + w1) / (w0 / v0 + w1 / v1)
}

#[derive(Clone, Copy)]
enum Segment {
    Linear,
    // Hermite endpoint derivatives scaled to the unit interval.
    Cubic { left: [f64; 3], right: [f64; 3] },
}

impl Segment {
    fn cubic(p: Knot, a: Knot, b: Knot, n: Knot) -> Option<Self> {
        let (before, incoming) = p.edge(a)?;
        let (span, chord) = a.edge(b)?;
        let (after, outgoing) = b.edge(n)?;
        let length_sq = dot(chord, chord);
        if length_sq == 0. {
            return None;
        }
        let left = std::array::from_fn(|i| span * tangent(before, incoming[i], span, chord[i]));
        let right = std::array::from_fn(|i| span * tangent(span, chord[i], after, outgoing[i]));

        // The offset from linear is t(1-t) times a convex blend of
        // (left - chord) and (chord - right). Bound both total bend and
        // perpendicular drift for the entire segment, including mm rounding.
        let rounding = 3_f64.sqrt() / 2.;
        for slope in [left, right] {
            let error = std::array::from_fn(|i| slope[i] - chord[i]);
            let total_sq = dot(error, error);
            let lateral_sq = total_sq - dot(error, chord).powi(2) / length_sq;
            if total_sq > (4. * (REMOTE_BEND_MM - rounding)).powi(2)
                || lateral_sq > (4. * (REMOTE_CHORD_MM - rounding)).powi(2)
            {
                return None;
            }
        }
        Some(Self::Cubic { left, right })
    }
}

#[derive(Default)]
struct Track {
    previous: Option<Knot>,
    ring: [Knot; REMOTE_SAMPLES - 1],
    head: usize,
    len: usize,
    segment: Option<Segment>,
}

impl Track {
    fn knot(&self, index: usize) -> Knot {
        self.ring[(self.head + index) % self.ring.len()]
    }

    fn advance(&mut self) {
        self.previous = Some(self.knot(0));
        self.head = (self.head + 1) % self.ring.len();
        self.len -= 1;
        self.segment = None;
    }

    fn push(&mut self, knot: Knot) {
        if self.len == self.ring.len() {
            self.advance();
        }
        let tail = (self.head + self.len) % self.ring.len();
        self.ring[tail] = knot;
        self.len += 1;
    }

    fn seek(&mut self, cursor: f64) {
        while self.len > 1 && self.knot(1).tick as f64 <= cursor {
            self.advance();
        }
        // Decide only inside A..B. A late N must never change an in-flight line.
        if self.segment.is_none() && self.len > 1 && cursor > self.knot(0).tick as f64 {
            let cubic = match self.previous {
                Some(p) if self.len >= 3 => {
                    Segment::cubic(p, self.knot(0), self.knot(1), self.knot(2))
                }
                _ => None,
            };
            self.segment = Some(cubic.unwrap_or(Segment::Linear));
        }
    }

    fn sample(&self, cursor: f64) -> PositionMm {
        let a = self.knot(0);
        let Some(segment) = self.segment else {
            return a.at;
        };
        let b = self.knot(1);
        let t = ((cursor - a.tick as f64) / (b.tick - a.tick) as f64).clamp(0., 1.);
        match segment {
            Segment::Linear => lerp(a.at, b.at, t as f32),
            Segment::Cubic { left, right } => PositionMm(std::array::from_fn(|i| {
                let start = f64::from(a.at.0[i]);
                let delta = f64::from(b.at.0[i]) - start;
                let offset = (1. - t) * (left[i] - delta) + t * (delta - right[i]);
                (start + t * delta + t * (1. - t) * offset).round() as i32
            })),
        }
    }
}

/// One delayed render cursor for every visible remote body. Never extrapolate.
/// Forget a body's history immediately on AOI exit, including a same-ID rejoin.
pub struct RemotePoses {
    cursor: f64,
    latest: Option<u64>,
    refill_ticks: f64,
    tracks: Vec<(Who, Track)>,
}

impl Default for RemotePoses {
    fn default() -> Self {
        Self {
            cursor: 0.,
            latest: None,
            refill_ticks: 0.,
            tracks: Vec::with_capacity(REMOTE_CAPACITY),
        }
    }
}

impl RemotePoses {
    pub fn frame(
        &mut self,
        elapsed: Duration,
        tick: u64,
        local: Who,
        poses: &BTreeMap<Who, PositionMm>,
    ) {
        let initial = self.latest.is_none();
        if self.latest.is_none_or(|last| tick >= last) {
            // Both lists are ordered. Remove departures before inserting newcomers
            // so even a full AOI replacement can reuse the same allocation.
            let mut visible = poses.keys().peekable();
            self.tracks.retain(|(who, _)| {
                while visible.next_if(|key| *key < who).is_some() {}
                *who != local && visible.peek() == Some(&who)
            });
        }
        if self.latest.is_none_or(|last| tick > last) {
            if self.latest.is_none() {
                self.cursor = tick as f64 - DELAY_TICKS;
            }
            self.latest = Some(tick);
            for (index, (&who, &at)) in poses.iter().filter(|(who, _)| **who != local).enumerate() {
                if self.tracks.get(index).is_none_or(|entry| entry.0 != who) {
                    self.tracks.insert(index, (who, Track::default()));
                }
                self.tracks[index].1.push(Knot { tick, at });
            }
        }
        let latest = self.latest.unwrap() as f64;
        // After an underrun, refill the delay without ever rewinding a pose.
        if initial {
            return;
        }
        let mut advance = elapsed.as_secs_f64() / TICK.as_secs_f64();
        if self.refill_ticks > 0. {
            let wait = advance.min(self.refill_ticks);
            advance -= wait;
            self.refill_ticks -= wait;
        }
        self.cursor = (self.cursor + advance).clamp(latest - DELAY_TICKS - 1., latest);
        if self.cursor >= latest {
            self.refill_ticks = DELAY_TICKS;
        }
        for (_, track) in &mut self.tracks {
            track.seek(self.cursor);
        }
    }

    pub fn sample(&self, who: Who) -> Option<PositionMm> {
        let index = self
            .tracks
            .binary_search_by_key(&who, |entry| entry.0)
            .ok()?;
        Some(self.tracks[index].1.sample(self.cursor))
    }
}

#[cfg(test)]
mod pchip_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_core::{ItemKind, RegionId};
    use elnath_sim::Simulation;

    fn fixture() -> (elnath_core::WorldBundle, OwnerState) {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 8,
            x: 0,
            z: 0,
        })
        .unwrap();
        let sim = Simulation::new(&bundle, 1).unwrap();
        let owner = OwnerState {
            expedition: None,
            boosts: Default::default(),
            commissions: vec![],
            body: sim.actor_body(0).unwrap(),
            slot: 0,
            region: None,
            seq: 0,
            remaining: 0,
            inventory: Default::default(),
            skills: Default::default(),
            disciplines: Default::default(),
            material: ItemKind::Clay,
            work_ticks: [60, 120],
            met: vec![],
            task: None,
            rejected: None,
            mastery: Default::default(),
            board: Default::default(),
            world_id: Default::default(),
            world_generation: 0,
            plot_sites: vec![],
            help: None,
        };
        (bundle, owner)
    }

    #[test]
    fn the_widest_positions_neither_overflow_nor_leave_the_i32_range() {
        let low = PositionMm([i32::MIN, 0, i32::MIN]);
        let high = PositionMm([i32::MAX, 0, i32::MAX]);
        for (from, to) in [(low, high), (high, low)] {
            assert_eq!(lerp(from, to, 0.), from);
            assert_eq!(lerp(from, to, 1.), to);
            let middle = lerp(from, to, 0.5);
            assert!(middle.0[0].abs() <= 1, "{middle:?}");
        }
        let (bundle, mut owner) = fixture();
        let mut prediction = Prediction::new(&bundle.region, &owner).unwrap();
        for (seq, position) in [(1, low), (2, high), (3, low)] {
            // The body the server would send, with only its position replaced.
            let mut body = serde_json::to_value(owner.body).unwrap();
            body["position"] = serde_json::to_value(position).unwrap();
            owner.body = serde_json::from_value(body).unwrap();
            owner.seq = seq;
            prediction.frame(Duration::ZERO, &owner);
            assert_eq!(prediction.error_mm, [0.; 3]);
        }
        // A correction at the edge of the range saturates instead of wrapping.
        prediction.error_mm = [-400., 0., -400.];
        let at = prediction.frame(Duration::ZERO, &owner);
        assert_eq!([at.0[0], at.0[2]], [i32::MIN; 2]);
    }

    #[test]
    fn owner_prefix_without_the_help_trailer_works_in_both_directions() {
        use crate::{HelpLine, HelpReply, Rejection, WorldInstanceId};
        use bevy_replicon::postcard::{from_bytes, take_from_bytes, to_slice};
        use elnath_core::{Disciplines, Inventory, Skills};
        use elnath_sim::{Body, Boosts, Commission, OwnerMastery, PlotSiteView, RegionBoard, Task};
        // Field order without the help trailer, independent of the extended struct.
        // Postcard writes the inner tuple in place, and serde stops at 16 members.
        type Legacy = (
            u16,
            Body,
            u32,
            u16,
            Option<RegionId>,
            Inventory,
            Option<elnath_sim::ExpeditionPack>,
            Skills,
            Disciplines,
            Boosts,
            Vec<Option<Commission>>,
            ItemKind,
            [u16; 2],
            Vec<u16>,
            Option<(Task, u16)>,
            (
                Option<Rejection>,
                OwnerMastery,
                RegionBoard,
                WorldInstanceId,
                u64,
                Vec<PlotSiteView>,
            ),
        );
        let (_, mut owner) = fixture();
        owner.plot_sites = vec![PlotSiteView {
            xz_mm: [64_000, -2_000],
            flow: 300,
        }];
        let mut bytes = [0; 1024];
        let prefix = to_slice(&owner, &mut bytes).unwrap().to_vec();
        assert_eq!(from_bytes::<OwnerState>(&prefix).unwrap(), owner);
        assert!(from_bytes::<OwnerState>(&prefix[..prefix.len() - 1]).is_err());
        let mut legacy_bytes = [0; 1024];
        for line in [
            HelpLine::Favours(3),
            HelpLine::NewsCraft {
                witness: 2,
                maker: 1,
                quality: 44,
            },
            HelpLine::NewsHelp(0),
            HelpLine::NewsStorm(2),
            HelpLine::NewsSpace(1),
            HelpLine::NewsSupplies(0),
        ] {
            owner.help = Some(HelpReply { resident: 1, line });
            let extended = to_slice(&owner, &mut bytes).unwrap();
            assert!(extended.starts_with(&prefix));
            let (old, tail) = take_from_bytes::<Legacy>(extended).unwrap();
            assert_eq!(
                to_slice(&old, &mut legacy_bytes).unwrap(),
                prefix.as_slice()
            );
            assert!(!tail.is_empty());
            let truncated = from_bytes::<OwnerState>(&extended[..extended.len() - 1]).unwrap();
            assert_eq!(truncated.help, None);
            assert_eq!(from_bytes::<OwnerState>(extended).unwrap(), owner);
        }
    }

    #[test]
    fn older_progress_on_the_same_hold_cannot_restart_motion() {
        let (bundle, mut owner) = fixture();
        let mut prediction = Prediction::new(&bundle.region, &owner).unwrap();
        prediction.submitted(1, RegionIntent::Move([75, 0, 0]), 20);
        owner.seq = 1;
        let mut stale = owner.clone();
        stale.remaining = 19;
        owner.body.position.0[0] += 1400;
        prediction.frame(TICK, &owner);
        assert_eq!(
            prediction.frame(Duration::ZERO, &stale),
            owner.body.position
        );
        assert_eq!(prediction.body, owner.body);
    }

    #[test]
    fn partial_acks_preserve_elapsed_hold_ticks_through_completion_and_wrap() {
        let (bundle, initial) = fixture();
        let walk = [0, 0, 75];
        for seq in [1_u32, 0] {
            let mut owner = initial.clone();
            owner.seq = seq.wrapping_sub(1);
            let mut prediction = Prediction::new(&bundle.region, &owner).unwrap();
            prediction.submitted(seq, RegionIntent::Move(walk), 6);
            prediction.frame(TICK * 3, &owner);
            assert_ne!(prediction.body.position, owner.body.position);
            for remaining in (0..6).rev() {
                let before = prediction.body;
                owner.seq = seq;
                owner.body = prediction.terrain.predict(owner.body, walk);
                owner.remaining = remaining;
                assert_eq!(prediction.frame(Duration::ZERO, &owner), before.position);
                assert_eq!(prediction.body, before);
                assert_eq!(prediction.error_mm, [0.; 3]);
                assert_eq!(prediction.pending.len(), usize::from(remaining.min(2)));
                if remaining > 2 {
                    prediction.frame(TICK, &owner);
                }
            }
            assert_eq!(prediction.body, owner.body);
            assert_eq!(prediction.left, 0);
        }
    }

    #[test]
    fn completed_hold_snaps_only_above_one_metre() {
        let (bundle, initial) = fixture();
        for offset in [1000, 1001] {
            let mut owner = initial.clone();
            let mut prediction = Prediction::new(&bundle.region, &owner).unwrap();
            prediction.submitted(1, RegionIntent::Move([0, 0, 75]), 2);
            let before = prediction.frame(TICK * 2, &owner);
            owner.seq = 1;
            owner.body = prediction.body;
            owner.body.position.0[0] += offset;
            let at = prediction.frame(Duration::ZERO, &owner);
            assert_eq!(prediction.body, owner.body);
            assert_eq!(
                at,
                if offset == 1000 {
                    before
                } else {
                    owner.body.position
                }
            );
        }
    }

    #[test]
    fn delayed_ack_replays_only_newer_steps_and_blends_small_errors() {
        let (bundle, mut owner) = fixture();
        let sim = Simulation::new(&bundle, 1).unwrap();
        let mut prediction = Prediction::new(&bundle.region, &owner).unwrap();
        let start = owner.body.position;
        let jump = [0, 75, 0];
        prediction.submitted(1, RegionIntent::Move(jump), 1);
        let half = prediction.frame(TICK / 2, &owner);
        assert!(half.0[1] > start.0[1] && half.0[1] < start.0[1] + 75);
        prediction.submitted(2, RegionIntent::Move([0; 3]), 0);
        assert_eq!(prediction.frame(Duration::ZERO, &owner), half);
        prediction.submitted(3, RegionIntent::Move(jump), 1);
        prediction.frame(TICK / 2, &owner);
        let walk = [0, 0, 75];
        prediction.submitted(4, RegionIntent::Move(walk), 15);
        let before = prediction.frame(TICK * 2, &owner);
        // The jump failed. No acknowledgement for the walk yet.
        owner.seq = 3;
        assert_eq!(prediction.frame(Duration::ZERO, &owner), before);
        let expected = prediction
            .terrain
            .predict(prediction.terrain.predict(owner.body, walk), walk);
        assert_eq!(prediction.body, expected);
        assert_eq!(prediction.pending.len(), 2);
        let after = prediction.frame(TICK, &owner);
        assert!(after.0[1] < before.0[1] && after.0[1] > start.0[1]);
        // A missing intermediate acknowledgement is superseded by the next one.
        prediction.submitted(5, RegionIntent::Gather, 60);
        owner.seq = 5;
        owner.body.position.0[0] += 2000;
        assert_eq!(prediction.frame(TICK, &owner), owner.body.position);
        assert!(prediction.pending.is_empty());
        assert_eq!(prediction.frame(TICK * 3, &owner), owner.body.position);
        assert!(owner.inventory.items().is_empty());
        assert_eq!(sim.tick(), 0);

        owner.seq = u32::MAX;
        let mut wrapping = Prediction::new(&bundle.region, &owner).unwrap();
        wrapping.submitted(0, RegionIntent::Move(walk), 2);
        wrapping.frame(TICK, &owner);
        assert_eq!(wrapping.pending.len(), 1);
        owner.seq = 0;
        wrapping.frame(Duration::ZERO, &owner);
        assert!(wrapping.pending.is_empty());
        owner.seq = u32::MAX;
        wrapping.frame(Duration::ZERO, &owner);
        assert_eq!(wrapping.anchor.0, 0);
    }

    #[test]
    fn remote_players_and_residents_glide_across_missing_ticks_and_forget_departures() {
        let mut remote = RemotePoses::default();
        let me = Who::Actor(0);
        let others = [Who::Actor(1), Who::Resident(0)];
        let poses = |x| {
            [me, others[0], others[1]]
                .map(|who| (who, PositionMm([x, 0, 0])))
                .into()
        };
        remote.frame(Duration::ZERO, 10, me, &poses(0));
        remote.frame(TICK * 3, 13, me, &poses(300));
        assert_eq!(remote.sample(me), None);
        for step in 1..=6 {
            // An older packet must not rewind either track.
            remote.frame(TICK / 2, 12, me, &poses(-100));
            for who in others {
                assert_eq!(remote.sample(who), Some(PositionMm([step * 50, 0, 0])));
            }
        }
        remote.frame(TICK, 13, me, &poses(900));
        assert_eq!(remote.sample(others[0]), Some(PositionMm([300, 0, 0])));
        remote.frame(TICK, 14, me, &BTreeMap::new());
        assert_eq!(remote.sample(others[0]), None);
        remote.frame(TICK, 15, me, &poses(5000));
        assert_eq!(remote.sample(others[0]), Some(PositionMm([5000, 0, 0])));
    }
}
