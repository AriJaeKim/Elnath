//! Read-only hitbox queries on the authoritative region scene. Upright actor
//! capsules are tested in integer millimetres, so arc results never depend on
//! float rounding. Sight lines use the same Rapier query world as movement.
//! Strikes add damage, dodge, guard and hitstop rules on the same swings.
//! Nothing here mutates region state, enters its checkpoint or changes its
//! digest. The practice dummy keeps its own.
use crate::{Dodge, PositionMm, digest};
use serde::{Deserialize, Serialize};

/// Radius of every actor and resident capsule. Matches the movement capsule.
pub const CAPSULE_RADIUS_MM: u32 = 300;
/// Half the straight section of the capsule. Its centre is the body position.
pub const CAPSULE_HALF_SEGMENT_MM: u32 = 550;
/// Longest accepted swing reach.
pub const MAX_SWING_REACH_MM: u32 = 50_000;
/// Largest accepted vertical half-extent of a swing.
pub const MAX_SWING_RISE_MM: u32 = 10_000;
/// Cosine of a swing's half-angle, in thousandths. A 30° half-angle.
pub const NARROW_SWING_COS_PERMILLE: i16 = 866;
/// A 60° half-angle.
pub const WIDE_SWING_COS_PERMILLE: i16 = 500;
/// A 90° half-angle: everything in front.
pub const HALF_CIRCLE_COS_PERMILLE: i16 = 0;
/// Every direction.
pub const FULL_CIRCLE_COS_PERMILLE: i16 = -1_000;

const PERMILLE: i128 = 1_000;

/// Who a query found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Target {
    /// A player actor slot.
    Actor(usize),
    /// A resident slot, in settlement order.
    Resident(usize),
}

/// One capsule inside a swing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub target: Target,
    /// Straight-line distance between the swing origin and the target's
    /// capsule centre, rounded down. Hits are ordered by it, then by target.
    pub distance_mm: u64,
}

/// A horizontal sector swept from an origin, with a vertical band. A capsule
/// is inside when any part of it touches the sector prism.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Swing {
    /// Direction on the X/Z plane, any nonzero length.
    pub facing: [i16; 2],
    /// Sector radius from the origin.
    pub reach_mm: u32,
    /// Cosine of the half-angle in thousandths, from -1000 (every direction)
    /// to 1000 (a single ray).
    pub cos_half_permille: i16,
    /// How far the band reaches above and below the origin.
    pub rise_mm: u32,
}

impl Swing {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.facing == [0; 2] {
            return Err("Swing needs a facing");
        }
        if self.reach_mm > MAX_SWING_REACH_MM || self.rise_mm > MAX_SWING_RISE_MM {
            return Err("Swing too large");
        }
        if !(-1_000..=1_000).contains(&self.cos_half_permille) {
            return Err("Swing angle out of range");
        }
        Ok(())
    }

    /// Whether the capsule centred at `centre` touches this swing from
    /// `origin`. Exact apart from the integer square root used for the sine
    /// of the half-angle. The facing's length never changes the result.
    pub(crate) fn touches(&self, origin: PositionMm, centre: PositionMm) -> bool {
        let radius = i128::from(CAPSULE_RADIUS_MM);
        let half = i128::from(CAPSULE_HALF_SEGMENT_MM);
        let reach = i128::from(self.reach_mm);
        let rise = i128::from(self.rise_mm);
        let [dx, dy, dz] = [0, 1, 2].map(|k| i128::from(centre.0[k]) - i128::from(origin.0[k]));
        // The capsule axis spans dy ± half. The band spans ± rise.
        let vertical_gap = (dy - half - rise).max(-dy - half - rise).max(0);
        if vertical_gap > radius || dx.abs() > reach + radius || dz.abs() > reach + radius {
            return false;
        }
        // The axis may come this close to the sector, horizontally.
        let allowance_sq = radius * radius - vertical_gap * vertical_gap;
        let length_sq = dx * dx + dz * dz;
        if length_sq <= allowance_sq {
            return true;
        }
        let facing = self.facing.map(i128::from);
        let cos = i128::from(self.cos_half_permille);
        if within_angle(facing, [dx, dz], cos) {
            // Beyond the rim, the nearest point of the sector is on the rim:
            // |p| ≤ reach + √a  ⇔  |p|² − reach² − a ≤ 2 · reach · √a.
            let excess = length_sq - reach * reach - allowance_sq;
            return excess <= 0 || excess * excess <= 4 * reach * reach * allowance_sq;
        }
        // Outside the angle the nearest point is on one of the two edges.
        let sin = (PERMILLE * PERMILLE - cos * cos).isqrt();
        let perpendicular = [-facing[1], facing[0]];
        [1, -1].into_iter().any(|side| {
            let edge = [0, 1].map(|k| facing[k] * cos + side * perpendicular[k] * sin);
            near_segment([dx, dz], edge, reach, allowance_sq)
        })
    }
}

/// Whether `point` lies within the half-angle whose cosine is `cos` thousandths
/// of `facing`. Compares squares, so no root is taken.
fn within_angle(facing: [i128; 2], point: [i128; 2], cos: i128) -> bool {
    let dot = facing[0] * point[0] + facing[1] * point[1];
    let lengths_sq = (facing[0].pow(2) + facing[1].pow(2)) * (point[0].pow(2) + point[1].pow(2));
    // dot ≥ cos · |f| · |p|, with cos in thousandths.
    let lhs = dot * dot * PERMILLE * PERMILLE;
    let rhs = cos * cos * lengths_sq;
    match (dot >= 0, cos >= 0) {
        (true, true) => lhs >= rhs,
        (true, false) => true,
        (false, true) => false,
        (false, false) => lhs <= rhs,
    }
}

/// Whether `point` is within `sqrt(allowance_sq)` of the segment from the
/// origin along `edge` for `reach` millimetres.
fn near_segment(point: [i128; 2], edge: [i128; 2], reach: i128, allowance_sq: i128) -> bool {
    let edge_sq = edge[0].pow(2) + edge[1].pow(2);
    let point_sq = point[0].pow(2) + point[1].pow(2);
    let dot = point[0] * edge[0] + point[1] * edge[1];
    if dot <= 0 {
        return point_sq <= allowance_sq;
    }
    if dot * dot >= reach * reach * edge_sq {
        // Distance to the end point reach · e/|e|, without rooting |e|:
        // |p − end|² ≤ a  ⇔  |p|² + reach² − a ≤ 2 · reach · (p·e)/|e|.
        let excess = point_sq + reach * reach - allowance_sq;
        return excess <= 0 || excess * excess * edge_sq <= 4 * reach * reach * dot * dot;
    }
    let cross = point[0] * edge[1] - point[1] * edge[0];
    cross * cross <= allowance_sq * edge_sq
}

/// Straight-line distance between two positions, rounded down.
pub(crate) fn distance_mm(a: PositionMm, b: PositionMm) -> u64 {
    let squares = (0..3)
        .map(|k| (i128::from(a.0[k]) - i128::from(b.0[k])).pow(2))
        .sum::<i128>();
    squares.isqrt() as u64
}

/// Hits ordered nearest first, then by target. Repeatable across runs.
pub(crate) fn sort(hits: &mut [Hit]) {
    hits.sort_unstable_by_key(|hit| (hit.distance_mm, hit.target));
}

/// Damage, hitstop and flinch values are provisional except where
/// MECHANICS_LOCK §4 proposes one.
pub const LIGHT_HITSTOP_TICKS: u8 = 3;
pub const HEAVY_HITSTOP_TICKS: u8 = 6;
/// 60 Hz ticks a target flinches once its hitstop ends: 300 ms and 600 ms.
pub const LIGHT_FLINCH_TICKS: u8 = 18;
pub const HEAVY_FLINCH_TICKS: u8 = 36;
/// A guarded strike deals this fraction of its damage, rounded down.
pub const GUARD_CHIP_DIVISOR: u16 = 4;
/// A guarded strike has this fraction of its hitstop and flinch, rounded down.
pub const GUARD_IMPACT_DIVISOR: u8 = 2;
/// §4: a strike's recovery, on a hit or a miss.
pub const STRIKE_RECOVERY_TICKS: u8 = 24;
/// §4: 2.5 m within a frontal 90° sector.
pub const STRIKE_REACH_MM: u32 = 2_500;
/// Cosine of 45° in thousandths.
pub const STRIKE_COS_PERMILLE: i16 = 707;
const STRIKE_RISE_MM: u32 = 500;
/// §4: the first two combo steps deal 10 and the last 15.
const LIGHT_DAMAGE: u16 = 10;
const HEAVY_DAMAGE: u16 = 15;
/// §4: the training opponent's health.
pub const DUMMY_HEALTH: u16 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StrikeWeight {
    Light,
    Heavy,
}

impl StrikeWeight {
    pub fn hitstop_ticks(self) -> u8 {
        match self {
            Self::Light => LIGHT_HITSTOP_TICKS,
            Self::Heavy => HEAVY_HITSTOP_TICKS,
        }
    }
    pub fn flinch_ticks(self) -> u8 {
        match self {
            Self::Light => LIGHT_FLINCH_TICKS,
            Self::Heavy => HEAVY_FLINCH_TICKS,
        }
    }
}

/// One melee contact check. Landing once per activation is the caller's rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Strike {
    pub swing: Swing,
    pub weight: StrikeWeight,
    pub damage: u16,
}

/// What a target is doing when a strike reaches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Defence {
    Open,
    /// Guarding the half circle in front of this X/Z facing, any nonzero length.
    Guard([i16; 2]),
    Dodge(Dodge),
}

/// A target's upright capsule and its defence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hurtbox {
    pub centre: PositionMm,
    pub defence: Defence,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StrikeOutcome {
    /// Outside the swing.
    Missed,
    /// Inside the swing, during a dodge's invulnerable ticks.
    Evaded,
    Blocked {
        damage: u16,
        hitstop_ticks: u8,
    },
    Hit {
        damage: u16,
        hitstop_ticks: u8,
    },
}

impl StrikeOutcome {
    pub fn damage(self) -> u16 {
        match self {
            Self::Missed | Self::Evaded => 0,
            Self::Blocked { damage, .. } | Self::Hit { damage, .. } => damage,
        }
    }
    /// Hitstop for the attacker and the target alike.
    pub fn hitstop_ticks(self) -> u8 {
        match self {
            Self::Missed | Self::Evaded => 0,
            Self::Blocked { hitstop_ticks, .. } | Self::Hit { hitstop_ticks, .. } => hitstop_ticks,
        }
    }
}

impl Strike {
    /// The §4 training strike.
    pub fn practice(weight: StrikeWeight, facing: [i16; 2]) -> Self {
        Self {
            swing: Swing {
                facing,
                reach_mm: STRIKE_REACH_MM,
                cos_half_permille: STRIKE_COS_PERMILLE,
                rise_mm: STRIKE_RISE_MM,
            },
            weight,
            damage: match weight {
                StrikeWeight::Light => LIGHT_DAMAGE,
                StrikeWeight::Heavy => HEAVY_DAMAGE,
            },
        }
    }

    /// Resolve this strike from `origin` against one target. Checks geometry
    /// only: a caller in a region also needs [`crate::Simulation::has_line_of_sight`].
    pub fn resolve(
        &self,
        origin: PositionMm,
        target: &Hurtbox,
    ) -> Result<StrikeOutcome, &'static str> {
        self.swing.validate()?;
        if target.defence == Defence::Guard([0; 2]) {
            return Err("Guard needs a facing");
        }
        if !self.swing.touches(origin, target.centre) {
            return Ok(StrikeOutcome::Missed);
        }
        let hitstop_ticks = self.weight.hitstop_ticks();
        Ok(match target.defence {
            Defence::Dodge(dodge) if dodge.invulnerable_ticks() > 0 => StrikeOutcome::Evaded,
            Defence::Guard(facing) if guards(facing, target.centre, origin) => {
                StrikeOutcome::Blocked {
                    damage: self.damage / GUARD_CHIP_DIVISOR,
                    hitstop_ticks: hitstop_ticks / GUARD_IMPACT_DIVISOR,
                }
            }
            _ => StrikeOutcome::Hit {
                damage: self.damage,
                hitstop_ticks,
            },
        })
    }
}

/// Whether `from` is in the front half circle of a guard held at `centre`.
fn guards(facing: [i16; 2], centre: PositionMm, from: PositionMm) -> bool {
    let toward = [0, 2].map(|k| i128::from(from.0[k]) - i128::from(centre.0[k]));
    let front = i128::from(HALF_CIRCLE_COS_PERMILLE);
    within_angle(facing.map(i128::from), toward, front)
}

/// Motion that hitstop holds still before it plays: a target's flinch or an
/// attacker's recovery. Counts simulation ticks. The world clock never stops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HitReaction {
    hitstop: u8,
    motion: u8,
}

impl HitReaction {
    /// The attacker's recovery after a strike, held by the hitstop it caused.
    pub fn recovery(outcome: StrikeOutcome) -> Self {
        Self {
            hitstop: outcome.hitstop_ticks(),
            motion: STRIKE_RECOVERY_TICKS,
        }
    }
    /// Frozen ticks left.
    pub fn hitstop_ticks(&self) -> u8 {
        self.hitstop
    }
    /// Ticks of motion left once the hitstop ends.
    pub fn motion_ticks(&self) -> u8 {
        self.motion
    }

    /// Simulate one tick. Returns whether the motion advanced.
    pub fn advance(&mut self) -> bool {
        if self.hitstop > 0 {
            self.hitstop -= 1;
            return false;
        }
        let moving = self.motion > 0;
        self.motion = self.motion.saturating_sub(1);
        moving
    }

    /// Overlapping strikes keep the longer count of each. They never add up.
    fn keep_longer(&mut self, other: Self) {
        self.hitstop = self.hitstop.max(other.hitstop);
        self.motion = self.motion.max(other.motion);
    }
}

/// A stationary target for tests and combat tuning. It belongs to no region,
/// so region saves and replay digests never include it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PracticeDummy {
    centre: PositionMm,
    guard: Option<[i16; 2]>,
    health: u16,
    reaction: HitReaction,
}

impl PracticeDummy {
    pub fn new(centre: PositionMm) -> Self {
        Self {
            centre,
            guard: None,
            health: DUMMY_HEALTH,
            reaction: HitReaction::default(),
        }
    }

    /// Hold a guard toward `facing`, or drop it.
    pub fn set_guard(&mut self, facing: Option<[i16; 2]>) -> Result<(), &'static str> {
        if facing == Some([0; 2]) {
            return Err("Guard needs a facing");
        }
        self.guard = facing;
        Ok(())
    }

    pub fn health(&self) -> u16 {
        self.health
    }
    pub fn reaction(&self) -> HitReaction {
        self.reaction
    }
    pub fn hurtbox(&self) -> Hurtbox {
        Hurtbox {
            centre: self.centre,
            defence: self.guard.map_or(Defence::Open, Defence::Guard),
        }
    }

    /// Resolve a strike and apply it. Health stops at zero. A refused strike
    /// changes nothing.
    pub fn take(
        &mut self,
        origin: PositionMm,
        strike: &Strike,
    ) -> Result<StrikeOutcome, &'static str> {
        let outcome = strike.resolve(origin, &self.hurtbox())?;
        let flinch = strike.weight.flinch_ticks();
        self.health = self.health.saturating_sub(outcome.damage());
        self.reaction.keep_longer(HitReaction {
            hitstop: outcome.hitstop_ticks(),
            motion: match outcome {
                StrikeOutcome::Missed | StrikeOutcome::Evaded => 0,
                StrikeOutcome::Blocked { .. } => flinch / GUARD_IMPACT_DIVISOR,
                StrikeOutcome::Hit { .. } => flinch,
            },
        });
        Ok(outcome)
    }

    /// Simulate one tick of hitstop or flinch.
    pub fn step(&mut self) {
        self.reaction.advance();
    }

    pub fn digest(&self) -> serde_json::Result<String> {
        digest(self)
    }
    pub fn save(&self) -> serde_json::Result<Vec<u8>> {
        serde_json::to_vec(&(self.digest()?, self)).and_then(crate::checked_save)
    }
    pub fn restore(bytes: &[u8]) -> Result<Self, &'static str> {
        let (hash, dummy): (String, Self) = crate::decode_save(bytes, "Invalid practice dummy")?;
        if dummy.digest().ok() != Some(hash) {
            return Err("Practice dummy digest mismatch");
        }
        let reachable = dummy.guard != Some([0; 2])
            && dummy.health <= DUMMY_HEALTH
            && dummy.reaction.hitstop <= HEAVY_HITSTOP_TICKS
            && dummy.reaction.motion <= HEAVY_FLINCH_TICKS;
        reachable.then_some(dummy).ok_or("Invalid practice dummy")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: PositionMm = PositionMm([10_000, 850, 10_000]);

    fn swing(facing: [i16; 2], reach_mm: u32, cos_half_permille: i16) -> Swing {
        Swing {
            facing,
            reach_mm,
            cos_half_permille,
            rise_mm: 0,
        }
    }

    fn at(dx: i32, dy: i32, dz: i32) -> PositionMm {
        PositionMm([ORIGIN.0[0] + dx, ORIGIN.0[1] + dy, ORIGIN.0[2] + dz])
    }

    #[test]
    fn reach_counts_to_the_capsule_surface() {
        let front = swing([1, 0], 2_000, HALF_CIRCLE_COS_PERMILLE);
        assert!(front.touches(ORIGIN, at(2_300, 0, 0)));
        assert!(!front.touches(ORIGIN, at(2_301, 0, 0)));
        // Straight behind is outside a half circle, unless the capsule
        // overlaps the origin itself.
        assert!(!front.touches(ORIGIN, at(-400, 0, 0)));
        assert!(front.touches(ORIGIN, at(-300, 0, 0)));
        // A full circle reaches behind as far as in front.
        let around = swing([1, 0], 2_000, FULL_CIRCLE_COS_PERMILLE);
        assert!(around.touches(ORIGIN, at(-2_300, 0, 0)));
        assert!(!around.touches(ORIGIN, at(-2_301, 0, 0)));
    }

    #[test]
    fn the_half_angle_is_grown_by_the_capsule_radius() {
        // 30° either side of +X.
        let narrow = swing([1, 0], 3_000, NARROW_SWING_COS_PERMILLE);
        // On the edge ray at 2 m: (1732, 1000).
        assert!(narrow.touches(ORIGIN, at(1_732, 0, 1_000)));
        // 300 mm beyond that edge, perpendicular to it, still grazes.
        assert!(narrow.touches(ORIGIN, at(1_582, 0, 1_259)));
        // 330 mm beyond it does not.
        assert!(!narrow.touches(ORIGIN, at(1_567, 0, 1_286)));
        // Facing need not be normalised, and both sides are symmetric.
        let scaled = swing([200, 0], 3_000, NARROW_SWING_COS_PERMILLE);
        assert!(scaled.touches(ORIGIN, at(1_582, 0, -1_259)));
        assert!(!scaled.touches(ORIGIN, at(1_567, 0, -1_286)));
        // Past the edge's far end the rounded tip still counts.
        let tip = at(2_598 + 212, 0, 1_500 + 212);
        assert!(narrow.touches(ORIGIN, tip));
        assert!(!narrow.touches(ORIGIN, at(2_598 + 250, 0, 1_500 + 250)));
    }

    #[test]
    fn the_edge_tip_does_not_depend_on_facing_length() {
        // 50_340.54 mm away on the 60° edge: past reach plus capsule radius.
        for facing in [[1, 0], [1_000, 0], [i16::MAX, 0]] {
            let wide = swing(facing, MAX_SWING_REACH_MM, WIDE_SWING_COS_PERMILLE);
            for dz in [43_605, -43_605] {
                assert!(!wide.touches(ORIGIN, at(25_155, 0, dz)), "{facing:?} {dz}");
                // 46 mm nearer on each axis is inside the rounded tip.
                assert!(wide.touches(ORIGIN, at(25_109, 0, dz - 46 * dz.signum())));
            }
        }
    }

    #[test]
    fn the_band_and_capsule_height_bound_the_swing_vertically() {
        let flat = swing([0, 1], 2_000, HALF_CIRCLE_COS_PERMILLE);
        // 850 mm up, the bottom of the capsule (850 - 550 - 300) is level
        // with a flat band. Symmetric below.
        assert!(flat.touches(ORIGIN, at(0, 850, 1_000)));
        assert!(!flat.touches(ORIGIN, at(0, 851, 1_000)));
        assert!(flat.touches(ORIGIN, at(0, -850, 1_000)));
        assert!(!flat.touches(ORIGIN, at(0, -851, 1_000)));
        let tall = Swing {
            rise_mm: 2_000,
            ..flat
        };
        assert!(tall.touches(ORIGIN, at(0, 2_850, 1_000)));
        assert!(!tall.touches(ORIGIN, at(0, 2_851, 1_000)));
        // Height eats into the radius: 180 mm above the band, the cap is
        // 240 mm wide, so the capsule must be closer to the rim.
        assert!(flat.touches(ORIGIN, at(0, 0, 2_290)));
        assert!(flat.touches(ORIGIN, at(0, 730, 2_240)));
        assert!(!flat.touches(ORIGIN, at(0, 730, 2_250)));
    }

    #[test]
    fn invalid_swings_are_rejected_and_extremes_do_not_overflow() {
        assert!(swing([0, 0], 1, 0).validate().is_err());
        assert!(swing([1, 0], MAX_SWING_REACH_MM + 1, 0).validate().is_err());
        assert!(swing([1, 0], 1, 1_001).validate().is_err());
        assert!(swing([1, 0], 1, -1_001).validate().is_err());
        let wide = Swing {
            facing: [i16::MIN, i16::MAX],
            reach_mm: MAX_SWING_REACH_MM,
            cos_half_permille: -999,
            rise_mm: MAX_SWING_RISE_MM,
        };
        assert_eq!(wide.validate(), Ok(()));
        let far = PositionMm([i32::MAX, i32::MIN, i32::MAX]);
        assert!(!wide.touches(PositionMm([i32::MIN, i32::MAX, i32::MIN]), far));
        assert!(wide.touches(far, far));
        // A single ray still has a capsule-wide footprint.
        let ray = swing([1, 1], 5_000, 1_000);
        assert!(ray.touches(ORIGIN, at(3_000, 0, 3_000)));
        assert!(ray.touches(ORIGIN, at(3_000, 0, 3_400)));
        assert!(!ray.touches(ORIGIN, at(3_000, 0, 3_500)));
    }

    #[test]
    fn hits_sort_by_distance_then_target() {
        let mut hits = vec![
            Hit {
                target: Target::Resident(0),
                distance_mm: 5,
            },
            Hit {
                target: Target::Actor(3),
                distance_mm: 5,
            },
            Hit {
                target: Target::Actor(9),
                distance_mm: 1,
            },
        ];
        sort(&mut hits);
        let order: Vec<Target> = hits.iter().map(|hit| hit.target).collect();
        assert_eq!(
            order,
            [Target::Actor(9), Target::Actor(3), Target::Resident(0)]
        );
        assert_eq!(distance_mm(at(3, 4, 0), at(0, 0, 0)), 5);
    }

    #[test]
    fn a_guard_covers_its_front_half_circle_only() {
        let strike = Strike::practice(StrikeWeight::Heavy, [1, 0]);
        let outcome = |guard| {
            let target = Hurtbox {
                centre: at(1_500, 0, 0),
                defence: Defence::Guard(guard),
            };
            strike.resolve(ORIGIN, &target)
        };
        let blocked = Ok(StrikeOutcome::Blocked {
            damage: 3,
            hitstop_ticks: 3,
        });
        let hit = Ok(StrikeOutcome::Hit {
            damage: 15,
            hitstop_ticks: 6,
        });
        // The attacker stands toward -X. Exactly side-on still guards.
        for guard in [[-1, 0], [i16::MIN, 0], [-1, 9], [0, 1], [0, -1]] {
            assert_eq!(outcome(guard), blocked, "{guard:?}");
        }
        for guard in [[1, 0], [1, 900], [1, -900]] {
            assert_eq!(outcome(guard), hit, "{guard:?}");
        }
        assert_eq!(outcome([0, 0]), Err("Guard needs a facing"));
    }

    #[test]
    fn overlapping_hits_keep_the_longer_hitstop_and_health_stops_at_zero() {
        let mut dummy = PracticeDummy::new(at(1_500, 0, 0));
        let [light, heavy] = [StrikeWeight::Light, StrikeWeight::Heavy]
            .map(|weight| Strike::practice(weight, [1, 0]));
        dummy.take(ORIGIN, &heavy).unwrap();
        dummy.step();
        dummy.take(ORIGIN, &light).unwrap();
        let reaction = dummy.reaction();
        assert_eq!((reaction.hitstop_ticks(), reaction.motion_ticks()), (5, 36));
        for _ in 0..4 {
            dummy.take(ORIGIN, &heavy).unwrap();
        }
        assert_eq!(dummy.health(), 0);
        // Invalid input is refused before anything changes.
        let before = dummy.clone();
        let aimless = Strike::practice(StrikeWeight::Light, [0, 0]);
        assert_eq!(dummy.take(ORIGIN, &aimless), Err("Swing needs a facing"));
        assert_eq!(dummy.set_guard(Some([0, 0])), Err("Guard needs a facing"));
        assert_eq!(dummy, before);
    }

    #[test]
    fn restore_rejects_dummies_no_strike_could_leave() {
        let sound = PracticeDummy::new(ORIGIN);
        let saved = sound.save().unwrap();
        assert_eq!(PracticeDummy::restore(&saved), Ok(sound.clone()));
        let edits: [fn(&mut PracticeDummy); 4] = [
            |dummy| dummy.guard = Some([0, 0]),
            |dummy| dummy.health = DUMMY_HEALTH + 1,
            |dummy| dummy.reaction.hitstop = HEAVY_HITSTOP_TICKS + 1,
            |dummy| dummy.reaction.motion = HEAVY_FLINCH_TICKS + 1,
        ];
        for edit in edits {
            let mut broken = sound.clone();
            edit(&mut broken);
            let saved = broken.save().unwrap();
            let refused = Err("Invalid practice dummy");
            assert_eq!(PracticeDummy::restore(&saved), refused);
        }
        let mut other = sound.clone();
        other.health -= 1;
        let forged = serde_json::to_vec(&(sound.digest().unwrap(), other)).unwrap();
        let refused = Err("Practice dummy digest mismatch");
        assert_eq!(PracticeDummy::restore(&forged), refused);
    }
}
