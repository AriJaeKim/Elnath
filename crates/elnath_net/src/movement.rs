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

/// The authoritative checkpoint, replayed movement and a separate visual error.
/// Record actual elapsed steps, never the entire requested hold. New submissions
/// replace older holds, so replaying each requested duration would multiply speed.
pub struct Prediction {
    terrain: MovementTerrain,
    anchor: (u32, Body, u16),
    body: Body,
    pending: VecDeque<(u32, [i16; 3])>,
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
        self.pending
            .retain(|(seq, _)| crate::newer(*seq, last_acked_seq));
        if last_acked_seq == self.seq {
            self.left = self.left.min(owner.remaining);
        }
        self.body = owner.body;
        for &(_, delta) in &self.pending {
            self.body = self.terrain.predict(self.body, delta);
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
            self.left = self.left.saturating_sub(1);
            self.body = self.terrain.predict(self.body, delta);
            if crate::newer(self.seq, self.anchor.0) {
                if self.pending.len() == HISTORY {
                    self.pending.pop_front();
                }
                self.pending.push_back((self.seq, delta));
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

/// One delayed render cursor for every visible remote body. Never extrapolate.
/// Forget a body's history immediately on AOI exit, including a same-ID rejoin.
#[derive(Default)]
pub struct RemotePoses {
    cursor: f64,
    latest: Option<u64>,
    refill_ticks: f64,
    tracks: BTreeMap<Who, VecDeque<(u64, PositionMm)>>,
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
            self.tracks
                .retain(|who, _| poses.contains_key(who) && *who != local);
        }
        if self.latest.is_none_or(|last| tick > last) {
            if self.latest.is_none() {
                self.cursor = tick as f64 - DELAY_TICKS;
            }
            self.latest = Some(tick);
            for (&who, &at) in poses {
                if who != local {
                    let track = self.tracks.entry(who).or_default();
                    if track.len() == REMOTE_SAMPLES {
                        track.pop_front();
                    }
                    track.push_back((tick, at));
                }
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
        for track in self.tracks.values_mut() {
            while track.len() > 1 && track[1].0 as f64 <= self.cursor {
                track.pop_front();
            }
        }
    }

    pub fn sample(&self, who: Who) -> Option<PositionMm> {
        let track = self.tracks.get(&who)?;
        let (start, a) = track[0];
        Some(if let Some(&(end, b)) = track.get(1) {
            let alpha = (self.cursor - start as f64) / (end - start) as f64;
            lerp(a, b, alpha.clamp(0., 1.) as f32)
        } else {
            a
        })
    }
}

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
        use elnath_sim::{Body, Boosts, Commission, OwnerMastery, RegionBoard, Task};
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
            ),
        );
        let (_, mut owner) = fixture();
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
