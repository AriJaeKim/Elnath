//! Model-space humanoid poses. Only the VRM child is written. The actor's
//! interpolated feet and the terrain under them are presentation inputs.
use crate::{
    Player, Resident, Valley,
    expression::Reply,
    secondary::{Response, STEP_S},
};
use bevy::{
    app::AnimationSystems,
    light::NotShadowCaster,
    mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use elnath_sim::Task;
use std::f32::consts::{PI, TAU};

#[path = "ajian_gait.rs"]
mod ajian_gait;
#[path = "gesture_track.rs"]
mod gesture_track;
#[path = "hand_pose.rs"]
mod hand_pose;
use crate::ajian_gestures::Legs;
use ajian_gait::{Cadence, SHOE_ENDS_M, Turn, rocker, shoe_ends, soft_over};
use gesture_track::{Hold, Take};
pub(crate) use hand_pose::{CUP_GRIP_M, SAUCER_GRIP_M};

/// The nod and reach of an avatar that is too busy for a full gesture.
const SOCIAL_S: f32 = 0.65;
/// A gesture starts from a stand and ends once the player walks off, in m/s.
const STANDING_MPS: f32 = 0.05;
/// A gesturing palm turns away from its greeting as the arm comes down.
const PALM_PHASE: f32 = 0.85;
/// Rounds the pelvis over the change of the standing leg, in model metres.
const GESTURE_HANDOVER_M: f32 = 0.01;
const RUN_MPS: f32 = elnath_sim::MM_PER_TICK as f32 * 0.001 / STEP_S;
const WALK_MPS: f32 = 1.55;

// Critically damped rates in rad/s. Each step reaches 80% of its target in
// 3 divided by the rate: 188 ms into flight, 100 ms out of it, 125 ms into a
// crouch. The slow takeoff is what keeps a nearly straight knee under its limit.
const TAKEOFF_RATE: f32 = 16.;
// The ride speed. Input steps from rest to a run in one tick, and the legs
// take up that speed without a jump in their own. The cap spreads the gain
// evenly over a start, so the feet catch up sooner for the same peak.
const SPEED_RATE: f32 = 20.;
const SPEED_GAIN_MPS2: f32 = 22.;
// The speed that shapes the trunk and arms. They hold no foot down, so they take
// longer than the legs. At the leg rate a stop drops an elbow by 75 degrees in
// five ticks.
const POISE_RATE: f32 = 10.;
// The stride phase takes up a speed ahead of the stride length and drops it
// almost at once. A leg that keeps cycling after the actor has stopped drags
// its planted foot back.
const PACE_RATE: f32 = 24.;
const BRAKE_RATE: f32 = 100.;
// Share of the gap to the stride speed that the phase makes up at once when the
// actor moves again in the middle of a brake. Without it the feet drag for the
// whole new gain. Closing all of it snaps a leg after a five tick release.
const RESUME_SHARE: f32 = 0.7;
// Stride weight below which the legs stand and the phase cannot be seen. It
// moves a foot by less than 0.1 mm.
const REST_WEIGHT: f32 = 1e-4;
// Where a standing stride waits, in radians after a half cycle. One foot is
// halfway through its stance and pushes off, the other is already in swing.
const REST_PHASE: f32 = 2.;
const LANDING_RATE: f32 = 30.;
const PLANT_RATE: f32 = 33.;
const COAST_RATE: f32 = 16.;
const TUCK_RATE: f32 = 30.;
const CROUCH_RATE: f32 = 24.;
// 75% of the dash pose in 100 ms of the 167 ms burst, and out again through
// the 200 ms recovery.
const DASH_RATE: f32 = 27.;
// The full dash pose: pelvis drop in model metres, then radians.
const DASH_DROP_M: f32 = 0.09;
const DASH_LEAN: f32 = 0.46;
const DASH_ARM_SWEEP: f32 = 0.44;
const DASH_ARM_SPREAD: f32 = 0.18;
// The legs reach for the ground this long before a fall meets it.
const REACH_S: f32 = 0.12;
// Model metres of support difference over which the pelvis changes legs, for a
// walk and the extra for a run.
const HANDOVER_M: [f32; 2] = [0.06, 0.06];
// The extra while the reaching legs take the weight of a landing.
const LANDING_HANDOVER_M: f32 = 0.12;
// Rounds which of two bent legs is the lower one, in model metres.
const SINK_BLEND_M: f32 = 0.02;
// A foot stays flat below the first speed. From the second it rolls off as in a
// run.
const SHUFFLE_MPS: f32 = 0.5;
const JOG_MPS: f32 = 3.;
// The run's stance leg keeps this much reach in hand, in model metres.
const RUN_SLACK_M: f32 = 0.055;
// Share of the run's pelvis height that follows the spring, and the speed from
// which it does. The rest follows the reach of the legs. Below a share of about
// 0.8 a run is highest over its standing leg, as a walk is. The full spring bends
// that leg so far that it has to snap straight to push off.
const RUN_SPRING: f32 = 0.9;
const SPRING_MPS: f32 = 4.;
// How gently the swinging foot is held off the ground, in model metres.
const SCUFF_M: f32 = 0.03;
// Rounds the fold of a swing leg that cannot reach its path, in model metres. Any
// wider than the slack, and it would lift the standing foot too.
const RUN_FOLD_M: f32 = 0.04;
const _: () = assert!(RUN_FOLD_M < RUN_SLACK_M);
// Share of the head's half of a lean that a dash or a crouch gives back.
const HEAD_LEVEL: f32 = 0.48;
// Elbow flexion of an arm that hangs, and the share of any more that a dash opens.
const HANG_ELBOW: f32 = 0.26;
const DASH_ELBOW_SHARE: f32 = 0.5;
// Hip, knee and ankle pitch in flight: legs tucked, then reaching to land. The
// second row is the lead of the left leg, mirrored for the right.
const TUCK: [[f32; 3]; 2] = [[-0.68, 1.18, -0.22], [-0.28, 0.1, 0.]];
const REACH: [[f32; 3]; 2] = [[-0.22, 0.42, -0.16], [-0.06, 0., 0.]];

pub fn register(app: &mut App) {
    if app.world().contains_resource::<Assets<Mesh>>() {
        app.add_systems(Update, bind).add_systems(
            Update,
            lighten
                .after(bind)
                .run_if(resource_exists::<crate::detail::Effects>),
        );
    }
    app.init_resource::<ClipPose>()
        .add_systems(PostUpdate, restore_clip.before(AnimationSystems))
        .add_systems(
            PostUpdate,
            pose.after(AnimationSystems)
                .after(restore_clip)
                .before(TransformSystems::Propagate),
        );
}

pub(crate) fn react(
    mut cues: MessageReader<Reply>,
    mut products: MessageReader<crate::sound::Cue>,
    actors: Query<(Has<Player>, Option<&Resident>)>,
    mut rigs: Query<(&ChildOf, &mut Response)>,
) {
    // A second reader of confirmed results, independent of audio playback.
    use crate::sound::Cue;
    for product in products.read() {
        let held = match product {
            Cue::Gather => hand_pose::Held::Bundle,
            Cue::Forge => hand_pose::Held::Tool,
            _ => continue,
        };
        for (parent, mut response) in &mut rigs {
            if matches!(actors.get(parent.parent()), Ok((true, _))) {
                response.gait.hands.carry(held);
            }
        }
    }
    for cue in cues.read() {
        for (parent, mut response) in &mut rigs {
            let Ok((player, resident)) = actors.get(parent.parent()) else {
                continue;
            };
            if player || resident.is_some_and(|r| r.slot == cue.slot) {
                response.gait.gestures.ask(match (cue.happy, player) {
                    (false, _) => Take::Wave,
                    (true, true) => Take::Offer,
                    (true, false) => Take::Bow,
                });
            }
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct Gait {
    phase: f32,
    speed: f32,
    speed_rate: f32,
    poise: f32,
    poise_rate: f32,
    // Ground speed of the stride phase. It leads `speed`, which shapes the
    // stride.
    pace: f32,
    pace_rate: f32,
    bank: f32,
    lean: f32,
    air: f32,
    air_rate: f32,
    tuck: f32,
    tuck_rate: f32,
    flying: bool,
    // 1 while the legs answer to the ground they are about to meet or just met.
    plant: f32,
    plant_rate: f32,
    // The stride stops at takeoff. Its last speed runs out through this offset,
    // in radians of phase, so the legs do not stop dead.
    stride_rate: f32,
    coast: f32,
    coast_rate: f32,
    impact: f32,
    crouch: f32,
    crouch_rate: f32,
    work_s: f32,
    gather: f32,
    craft: f32,
    social_s: f32,
    offer: bool,
    /// Set through recovery, for the hands. `dashing` covers only the burst.
    pub(crate) dodging: bool,
    pub(crate) dashing: bool,
    dash: f32,
    dash_rate: f32,
    pub(crate) blow: crate::practice::Blow,
    /// The player holds a cup. The arms are `tea`'s, the stance is a gesture.
    pub(crate) tea: bool,
    gestures: gesture_track::Gestures,
    hands: hand_pose::Layer,
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn mix<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| lerp(a[i], b[i], t))
}

pub(crate) fn smooth(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

// Exact critically damped step. A held target gives no overshoot, and a target
// that jumps changes the acceleration, never the velocity.
fn settle(x: &mut f32, rate: &mut f32, target: f32, omega: f32) {
    let offset = *x - target;
    let slope = (*rate + omega * offset) * STEP_S;
    let decay = (-omega * STEP_S).exp();
    *x = target + (offset + slope) * decay;
    *rate = (*rate - omega * slope) * decay;
}

// Follow a speed with a bounded gain and an unbounded loss.
fn follow(x: &mut f32, rate: &mut f32, target: f32, omega: f32) {
    let old = *x;
    settle(x, rate, target, omega);
    if *rate > SPEED_GAIN_MPS2 {
        *rate = SPEED_GAIN_MPS2;
        *x = x.min(old + SPEED_GAIN_MPS2 * STEP_S);
    }
}

// The smaller value, rounded where the two cross. Exact once they differ by
// `width`, and never above the true minimum.
fn soft_min(a: f32, b: f32, width: f32) -> f32 {
    let overlap = (width - (a - b).abs()).max(0.);
    a.min(b) - overlap * overlap / (4. * width.max(1e-6))
}

// How far a speed has gone from a walk to a run.
fn run_share(speed: f32) -> f32 {
    smooth((speed - WALK_MPS) / (RUN_MPS - WALK_MPS))
}

fn contact_at(run: f32) -> f32 {
    0.5 - 0.2 * run
}

impl Gait {
    pub(crate) fn advance(
        &mut self,
        velocity: Vec3,
        dv: Vec3,
        yaw: f32,
        clearance_m: f32,
        work: Option<Task>,
    ) {
        let speed = velocity.xz().length().min(RUN_MPS);
        let acceleration = speed - (velocity - dv).xz().length().min(RUN_MPS);
        follow(&mut self.speed, &mut self.speed_rate, speed, SPEED_RATE);
        settle(&mut self.poise, &mut self.poise_rate, speed, POISE_RATE);
        let rate = if speed < self.pace {
            BRAKE_RATE
        } else {
            PACE_RATE
        };
        if speed > self.pace && self.pace_rate < 0. {
            self.pace_rate = 0.;
            self.pace += RESUME_SHARE * (self.speed.min(speed) - self.pace).max(0.);
        }
        follow(&mut self.pace, &mut self.pace_rate, speed, rate);
        // A stride never turns backwards.
        if self.pace < 0. {
            self.pace = 0.;
            self.pace_rate = self.pace_rate.max(0.);
        }
        self.lean = (self.lean * 0.87 + acceleration * 0.04).clamp(-0.09, 0.18);
        self.bank = (self.bank * 0.87 - yaw * 0.19 * speed / RUN_MPS).clamp(-0.19, 0.19);
        // Hysteresis keeps the jump at its apex, ignores capsule skin and 0.045 m curbs,
        // and enters airborne on real drops (>= 0.08 m) or jump takeoffs (> 0.06 m at > 3.0 m/s).
        const AIRBORNE_ENTER_M: f32 = 0.08;
        const AIRBORNE_TAKEOFF_M: f32 = 0.06;
        const AIRBORNE_TAKEOFF_MPS: f32 = 3.0;
        const AIRBORNE_STAY_M: f32 = 0.055;
        let airborne = clearance_m >= AIRBORNE_ENTER_M
            || (self.flying && clearance_m > AIRBORNE_STAY_M)
            || (clearance_m > AIRBORNE_TAKEOFF_M && velocity.y > AIRBORNE_TAKEOFF_MPS);
        if self.flying && !airborne {
            self.impact = ((dv.y - velocity.y) / 4.5).clamp(0.35, 1.);
        }
        if airborne && !self.flying {
            self.coast_rate += self.stride_rate;
        }
        self.flying = airborne;
        let landing = velocity.y < 0. && clearance_m < -velocity.y * REACH_S;
        let tucked = f32::from(airborne && !landing);
        settle(
            &mut self.air,
            &mut self.air_rate,
            f32::from(airborne),
            if airborne { TAKEOFF_RATE } else { LANDING_RATE },
        );
        let planting = landing || (!airborne && self.air > 0.02);
        settle(
            &mut self.plant,
            &mut self.plant_rate,
            f32::from(planting),
            PLANT_RATE,
        );
        settle(&mut self.coast, &mut self.coast_rate, 0., COAST_RATE);
        settle(&mut self.tuck, &mut self.tuck_rate, tucked, TUCK_RATE);
        settle(
            &mut self.crouch,
            &mut self.crouch_rate,
            self.impact,
            CROUCH_RATE,
        );
        self.impact *= 0.86;
        settle(
            &mut self.dash,
            &mut self.dash_rate,
            f32::from(self.dashing),
            DASH_RATE,
        );
        self.stride_rate = if airborne {
            0.
        } else {
            TAU * self.pace * (1. - self.air) / self.stride_m()
        };
        self.phase = (self.phase + STEP_S * self.stride_rate).rem_euclid(TAU);
        // The same half cycle keeps the next step on the same foot.
        if self.weights().0 < REST_WEIGHT {
            self.phase = (self.phase / PI).floor() * PI + REST_PHASE;
        }

        self.social_s = (self.social_s - STEP_S).max(0.);
        self.work_s = if work.is_some() {
            (self.work_s + STEP_S) % 1.
        } else {
            0.
        };
        let striking = self.blow.weight > 0.;
        let free =
            speed < STANDING_MPS && !(self.flying || self.dodging || self.dashing || striking);
        if let Some(refused) = self.gestures.advance(free, Hold::of(work, self.tea)) {
            self.social_s = SOCIAL_S;
            self.offer = refused == Take::Offer;
        }
        let (walk, run) = self.weights();
        let action = hand_pose::Action {
            work,
            work_s: self.work_s,
            social: self.social(),
            dodging: self.dodging,
            striking,
            flying: self.flying,
            walk,
            run,
        };
        self.hands.advance(&action, STEP_S);
        let pulse = 0.78 - 0.22 * (TAU * self.work_s * 2.).cos();
        self.gather += (pulse * f32::from(work == Some(Task::Gather)) - self.gather) * 0.18;
        self.craft += (pulse * f32::from(matches!(work, Some(Task::Craft(_)))) - self.craft) * 0.18;
    }

    // What the hands show, from the full gesture or its short stand-in.
    fn social(&self) -> Option<hand_pose::Social> {
        let (offer, phase) = match self.gestures.playing() {
            Some((take, phase)) if take != Take::Bow && phase < PALM_PHASE => {
                (take == Take::Offer, phase)
            }
            _ if self.social_s > 0. => (self.offer, 1. - self.social_s / SOCIAL_S),
            _ => return None,
        };
        Some(hand_pose::Social { offer, phase })
    }

    fn stride_m(&self) -> f32 {
        1.26 + 0.94 * self.weights().1
    }

    // Share of a stride that each foot stands. Shorter ground contact at speed
    // leaves a brief unsupported running phase.
    fn contact(&self) -> f32 {
        contact_at(self.weights().1)
    }

    fn contact_phase(&self, phase: f32) -> (f32, f32) {
        let contact = self.contact();
        ((phase / TAU - 0.25 + contact * 0.5).rem_euclid(1.), contact)
    }

    pub(crate) fn footfall(&self) -> (bool, bool, bool) {
        (
            self.flying,
            self.contact_phase(self.phase).0 >= 0.5,
            self.speed > 0.35,
        )
    }

    /// How much of a coordinated gesture shows, 0 to 1.
    #[cfg(test)]
    pub(crate) fn gesture_weight(&self) -> f32 {
        let gesture = self.gestures.sample(Legs::default());
        gesture.map_or(0., |g| g.weight)
    }

    pub(crate) fn stance(&self) -> [f32; 2] {
        let grounded = 1. - self.air;
        [0, 1].map(|i| (1. - self.foot_path(i, self.phase + self.coast, grounded).1) * grounded)
    }

    // Forward travel in metres and swing height from 0 to 1. A stance travels back
    // by exactly the distance the actor moves. A cubic return matches that velocity
    // at lift-off and touchdown.
    fn foot_path(&self, side: usize, phase: f32, amplitude: f32) -> (f32, f32) {
        let (walking, _) = self.weights();
        let (phase, contact) = self.contact_phase(phase);
        let t = (phase + side as f32 * 0.5).rem_euclid(1.);
        let swing = ((t - contact) / (1. - contact)).max(0.);
        let distance = self.stride_m() * (contact * 0.5 - t + smooth(swing));
        let amplitude = walking * amplitude;
        (distance * amplitude, (PI * swing).sin().powi(2) * amplitude)
    }

    fn cadence(&self, phase: f32) -> Cadence {
        Cadence::new(phase, self.speed, self.weights().1, self.contact(), RUN_MPS)
    }

    // The stride as the trunk and arms carry it.
    fn carriage(&self, phase: f32) -> Cadence {
        let run = run_share(self.poise);
        Cadence::new(phase, self.poise, run, contact_at(run), RUN_MPS)
    }

    // Pitch of the foot as it rolls off, and how much its ankle still turns about
    // the ground.
    fn roll_off(&self, side: usize, phase: f32, amplitude: f32) -> (f32, f32) {
        let t = (self.contact_phase(phase).0 + side as f32 * 0.5).rem_euclid(1.);
        // A run rolls off as a run from a jog up, so a start keeps its soles down.
        let run = smooth((self.speed - WALK_MPS) / (JOG_MPS - WALK_MPS));
        let cadence = Cadence::new(phase, self.speed, run, self.contact(), RUN_MPS);
        let weight = smooth((self.speed - SHUFFLE_MPS) / (WALK_MPS - SHUFFLE_MPS)) * amplitude;
        (cadence.foot_pitch(t) * weight, cadence.pivot(t))
    }

    fn flight_pose(&self, sign: f32) -> [f32; 3] {
        let at = |pose: [[f32; 3]; 2], i: usize| pose[0][i] + sign * pose[1][i];
        [0, 1, 2].map(|i| at(REACH, i) + (at(TUCK, i) - at(REACH, i)) * self.tuck)
    }

    fn weights(&self) -> (f32, f32) {
        (smooth(self.speed / WALK_MPS), run_share(self.speed))
    }
}

#[derive(Clone, Copy)]
struct Joint {
    entity: Entity,
    rest: Transform,
    model: Transform,
}

impl Joint {
    // Conjugate a model-axis delta into the joint's local rest frame. This
    // also handles authoring tools with rotated parents and bone rolls.
    fn rotated(self, delta: Quat) -> Quat {
        let basis = self.model.rotation;
        (self.rest.rotation * basis.inverse() * delta * basis).normalize()
    }

    // The same delta on top of the current pose, which the clip and the gait
    // keep shaping underneath.
    fn over(self, posed: Quat, delta: Quat) -> Quat {
        let target = self.rotated(delta) * self.rest.rotation.inverse() * posed;
        if posed.is_normalized() && target.is_finite() {
            target.normalize()
        } else {
            posed
        }
    }
}

#[derive(Clone, Copy)]
struct Side {
    thigh: Joint,
    shin: Joint,
    foot: Joint,
    sole_y: f32,
    // Where the shoe starts and ends along +Z from the ankle.
    ends: [f32; 2],
    shadow: Option<Entity>,
    shoulder: Option<Joint>,
    arm: Joint,
    elbow: Joint,
    wrist: Option<Joint>,
}

#[derive(Component)]
pub(crate) struct Skeleton {
    hips: Joint,
    spine: Joint,
    chest: Option<Joint>,
    neck: Option<Joint>,
    head: Joint,
    sides: [Side; 2],
    hands: hand_pose::Hands,
}

impl Skeleton {
    // Measure after transform propagation, independently of the IK target.
    pub(crate) fn sole_positions(&self, globals: &Query<&GlobalTransform>) -> Option<[Vec3; 2]> {
        let position = |side: Side| {
            let foot = side.foot;
            let mut sole = foot.model.translation;
            sole.y = side.sole_y;
            let local = foot.model.compute_affine().inverse().transform_point3(sole);
            Some(globals.get(foot.entity).ok()?.transform_point(local))
        };
        Some([position(self.sides[0])?, position(self.sides[1])?])
    }

    pub(crate) fn head(&self) -> Entity {
        self.head.entity
    }

    /// Where the left and the right hand hold something, in world space. A grip
    /// is metres along the hand from the wrist, then out of the palm. It follows
    /// the wrist as posed, so a bent hand takes its prop along.
    pub(crate) fn grips(
        &self,
        grips_m: [Vec2; 2],
        global: impl Fn(Entity) -> Option<GlobalTransform>,
    ) -> Option<[Vec3; 2]> {
        let grip = |i: usize| {
            let wrist = self.sides[i].wrist?;
            // The bind pose holds the arms out with the palms down.
            let along = (wrist.model.translation - self.sides[i].elbow.model.translation)
                .try_normalize()?;
            let at = wrist.model.translation + along * grips_m[i].x - Vec3::Y * grips_m[i].y;
            let local = wrist.model.compute_affine().inverse().transform_point3(at);
            let at = global(wrist.entity)?.transform_point(local);
            at.is_finite().then_some(at)
        };
        Some([grip(0)?, grip(1)?])
    }

    fn tea_arms(&self, lift: f32) -> Option<[[Quat; 3]; 2]> {
        let arm = |i: usize| {
            let side = self.sides[i];
            crate::tea::Arm {
                shoulder: side.arm.model.translation,
                elbow: side.elbow.model.translation,
                wrist: side.wrist?.model.translation,
                head: self.head.model.translation,
            }
            .hold(i == 1, lift)
        };
        Some([arm(0)?, arm(1)?])
    }

    // Every joint `pose` writes except the optional fingers.
    fn joints_mut(&mut self) -> Vec<(&'static str, &mut Joint)> {
        let mut out = vec![
            ("hips", &mut self.hips),
            ("spine", &mut self.spine),
            ("head", &mut self.head),
        ];
        out.extend(self.chest.as_mut().map(|chest| ("chest", chest)));
        out.extend(self.neck.as_mut().map(|neck| ("neck", neck)));
        let [left, right] = &mut self.sides;
        for (name, shoulder) in [
            ("left_shoulder", &mut left.shoulder),
            ("right_shoulder", &mut right.shoulder),
        ] {
            out.extend(shoulder.as_mut().map(|shoulder| (name, shoulder)));
        }
        out.extend([
            ("left_thigh", &mut left.thigh),
            ("left_shin", &mut left.shin),
            ("left_foot", &mut left.foot),
            ("left_arm", &mut left.arm),
            ("left_elbow", &mut left.elbow),
            ("right_thigh", &mut right.thigh),
            ("right_shin", &mut right.shin),
            ("right_foot", &mut right.foot),
            ("right_arm", &mut right.arm),
            ("right_elbow", &mut right.elbow),
        ]);
        out
    }

    /// Named entities in a stable order for the motion QA trace.
    pub(crate) fn joints(&self) -> Vec<(&'static str, Entity)> {
        let mut copy = self.without_hands();
        copy.joints_mut()
            .into_iter()
            .map(|(name, joint)| (name, joint.entity))
            .collect()
    }

    /// Where `eye` is from the head as the head is turned now. +X is the actor's
    /// left and +Z straight ahead.
    pub(crate) fn seen_from(
        &self,
        eye: Vec3,
        global: impl Fn(Entity) -> Option<GlobalTransform>,
    ) -> Option<Vec3> {
        let head = global(self.head.entity)?;
        let facing = head.rotation() * self.head.model.rotation.inverse();
        Some(facing.inverse() * (eye - head.translation()))
    }

    fn without_hands(&self) -> Self {
        Self {
            hips: self.hips,
            spine: self.spine,
            chest: self.chest,
            neck: self.neck,
            head: self.head,
            sides: self.sides.map(|side| Side {
                shadow: None,
                ..side
            }),
            hands: default(),
        }
    }

    /// Run the player's pose system over one steady gait cycle on flat ground.
    /// The scratch world leaves the live scene untouched. The hidden input
    /// script never walks long enough to complete a cycle.
    pub(crate) fn gait_cycle(&self, run: bool) -> (Vec<Vec<(&'static str, Quat)>>, f32) {
        let mut world = World::new();
        world.insert_resource(Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        });
        world.init_resource::<ClipPose>();
        let mut rig = self.without_hands();
        for (_, joint) in rig.joints_mut() {
            joint.entity = world.spawn(joint.rest).id();
        }
        let joints = rig.joints();
        let speed = if run { RUN_MPS } else { WALK_MPS };
        let gait = Gait {
            speed,
            poise: speed,
            ..default()
        };
        let period_s = gait.stride_m() / speed;
        // Whole frames close the cycle exactly at just under or over 60 Hz.
        let frames = (period_s / STEP_S).round();
        let actor = world.spawn(Transform::from_xyz(1., 0., 1.)).id();
        let mut response = Response::default();
        response.gait = gait;
        let root = world
            .spawn((ChildOf(actor), Transform::default(), response, rig))
            .id();
        let mut schedule = Schedule::default();
        schedule.add_systems((restore_clip, pose).chain());
        let cycle = (0..frames as u32)
            .map(|i| {
                world.get_mut::<Response>(root).unwrap().gait.phase = TAU * i as f32 / frames;
                schedule.run(&mut world);
                joints
                    .iter()
                    .map(|&(name, e)| (name, world.get::<Transform>(e).unwrap().rotation))
                    .collect()
            })
            .collect();
        (cycle, period_s / frames)
    }
}

type Unbound = (With<Response>, With<Initialized>, Without<Skeleton>);

// One feathered oval shared by all feet. No per-frame material edits or
// additional shadow-map casters. Local units follow the fitted VRM scale.
struct ContactShadow(Handle<Mesh>, Handle<StandardMaterial>);

// Unit-oval vertex tint. The feathered alpha sets the footprint, and a darker
// core under the sole keeps the same peak opacity.
fn contact_tone(p: Vec3) -> [f32; 4] {
    let falloff = (1. - p.length_squared()).max(0.);
    let core = (1. - p.length_squared() / 0.3).max(0.);
    let tone = 1. - 0.55 * core;
    [tone, tone, tone, falloff * falloff]
}

#[derive(Component)]
struct Footprint;

/// The ovals carry less of the weight where the renderer traces contact shadows.
fn footprint(traced: bool) -> Color {
    Color::srgba(0.12, 0.075, 0.17, if traced { 0.2 } else { 0.45 })
}

fn lighten(
    effects: Res<crate::detail::Effects>,
    added: Query<(), Added<Footprint>>,
    ovals: Query<&MeshMaterial3d<StandardMaterial>, With<Footprint>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !effects.is_changed() && added.is_empty() {
        return;
    }
    // Every foot wears the same material.
    if let Some(oval) = ovals.iter().next()
        && let Some(mut material) = materials.get_mut(&oval.0)
    {
        material.base_color = footprint(effects.contact);
    }
}

const FOOTPRINT_SEGMENTS: usize = 16;

/// Low-poly 16-triangle radial disk footprint mesh in the XZ plane (radius 1 m, +Y normal).
fn footprint_mesh() -> Mesh {
    let mut positions = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);
    let mut normals = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);
    let mut uvs = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);
    let mut colors = Vec::with_capacity(FOOTPRINT_SEGMENTS + 1);

    positions.push([0., 0., 0.]);
    normals.push([0., 1., 0.]);
    uvs.push([0.5, 0.5]);
    colors.push(contact_tone(Vec3::ZERO));

    for i in 0..FOOTPRINT_SEGMENTS {
        let angle = TAU * i as f32 / FOOTPRINT_SEGMENTS as f32;
        let (s, c) = angle.sin_cos();
        let pos = Vec3::new(c, 0., s);
        positions.push(pos.to_array());
        normals.push([0., 1., 0.]);
        uvs.push([0.5 + 0.5 * c, 0.5 + 0.5 * s]);
        colors.push(contact_tone(pos));
    }

    let mut indices = Vec::with_capacity(FOOTPRINT_SEGMENTS * 3);
    for i in 0..FOOTPRINT_SEGMENTS {
        let curr = (i + 1) as u16;
        let next = ((i + 1) % FOOTPRINT_SEGMENTS + 1) as u16;
        // CCW viewed from +Y so outward normal faces +Y.
        indices.extend_from_slice(&[0, next, curr]);
    }

    let mut mesh = Mesh::new(
        bevy::mesh::PrimitiveTopology::TriangleList,
        bevy::asset::RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_indices(bevy::mesh::Indices::U16(indices));
    mesh
}

impl FromWorld for ContactShadow {
    fn from_world(world: &mut World) -> Self {
        let mesh = footprint_mesh();
        Self(
            world.resource_mut::<Assets<Mesh>>().add(mesh),
            world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    base_color: footprint(false),
                    alpha_mode: AlphaMode::Blend,
                    unlit: true,
                    ..default()
                }),
        )
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct Footwear<'w, 's> {
    meshes: Res<'w, Assets<Mesh>>,
    binds: Option<Res<'w, Assets<SkinnedMeshInverseBindposes>>>,
    parts: Query<'w, 's, (&'static Mesh3d, &'static SkinnedMesh)>,
    children: Query<'w, 's, &'static Children>,
}

impl Footwear<'_, '_> {
    // Bevy already computed per-joint bounds at import. Recover the bottom and
    // the heel and toe ends in rig space once, including shoes and optional
    // separately weighted toes.
    fn sole(&self, root: Entity, foot: Joint, toes: Option<Joint>) -> (f32, [f32; 2]) {
        let mut bottom = f32::INFINITY;
        let [mut heel, mut toe] = [f32::INFINITY, f32::NEG_INFINITY];
        for entity in self.children.iter_descendants(root) {
            let Ok((mesh, skin)) = self.parts.get(entity) else {
                continue;
            };
            let Some(bounds) = self.meshes.get(mesh).and_then(Mesh::skinned_mesh_bounds) else {
                continue;
            };
            let Some(binds) = self
                .binds
                .as_ref()
                .and_then(|b| b.get(&skin.inverse_bindposes))
            else {
                continue;
            };
            for (index, bounds) in bounds.iter() {
                let i = index.0 as usize;
                let (Some(&id), Some(bind)) = (skin.joints.get(i), binds.get(i)) else {
                    continue;
                };
                let Some(joint) = [Some(foot), toes]
                    .into_iter()
                    .flatten()
                    .find(|j| j.entity == id)
                else {
                    continue;
                };
                let model = joint.model.to_matrix() * *bind;
                let centre = model.transform_point3(bounds.center);
                let half = |row| model.row(row).truncate().abs().dot(bounds.half_size);
                let y = centre.y - half(1);
                if y.is_finite() && y <= foot.model.translation.y {
                    bottom = bottom.min(y);
                    let z = centre.z - foot.model.translation.z;
                    heel = heel.min(z - half(2));
                    toe = toe.max(z + half(2));
                }
            }
        }
        if bottom.is_finite() {
            (bottom, shoe_ends(heel, toe))
        } else {
            (0., SHOE_ENDS_M)
        }
    }
}

fn bind(
    mut commands: Commands,
    roots: Query<EntityRef, Unbound>,
    bones: Query<(&RestTransform, &RestGlobalTransform)>,
    footwear: Footwear,
    shadow: Local<ContactShadow>,
) {
    for root in &roots {
        let Some(prefix) = root.get::<RestWorldTransform>() else {
            continue;
        };
        let joint = |e| {
            let (local, global) = bones.get(e).ok()?;
            let model = global.0.reparented_to(&prefix.0);
            (model.translation.is_finite()
                && model.rotation.is_normalized()
                && local.0.rotation.is_normalized())
            .then_some(Joint {
                entity: e,
                rest: local.0,
                model,
            })
        };
        macro_rules! bone {
            ($holder:ty) => {
                joint(root.get::<$holder>()?.0)?
            };
        }
        let skeleton = || {
            Some(Skeleton {
                hips: bone!(HipsBoneEntity),
                spine: bone!(SpineBoneEntity),
                chest: root.get::<ChestBoneEntity>().and_then(|c| joint(c.0)),
                neck: root.get::<NeckBoneEntity>().and_then(|n| joint(n.0)),
                head: bone!(HeadBoneEntity),
                hands: hand_pose::Hands::bind(&root, joint),
                sides: [
                    Side {
                        thigh: bone!(LeftUpperLegBoneEntity),
                        shin: bone!(LeftLowerLegBoneEntity),
                        foot: bone!(LeftFootBoneEntity),
                        sole_y: 0.,
                        ends: SHOE_ENDS_M,
                        shadow: None,
                        shoulder: root
                            .get::<LeftShoulderBoneEntity>()
                            .and_then(|s| joint(s.0)),
                        arm: bone!(LeftUpperArmBoneEntity),
                        elbow: bone!(LeftLowerArmBoneEntity),
                        wrist: root.get::<LeftHandBoneEntity>().and_then(|h| joint(h.0)),
                    },
                    Side {
                        thigh: bone!(RightUpperLegBoneEntity),
                        shin: bone!(RightLowerLegBoneEntity),
                        foot: bone!(RightFootBoneEntity),
                        sole_y: 0.,
                        ends: SHOE_ENDS_M,
                        shadow: None,
                        shoulder: root
                            .get::<RightShoulderBoneEntity>()
                            .and_then(|s| joint(s.0)),
                        arm: bone!(RightUpperArmBoneEntity),
                        elbow: bone!(RightLowerArmBoneEntity),
                        wrist: root.get::<RightHandBoneEntity>().and_then(|h| joint(h.0)),
                    },
                ],
            })
        };
        if let Some(mut rig) = skeleton() {
            if root.contains::<crate::silk::Aster>() || root.contains::<crate::silk::CustomAvatar>()
            {
                let toes = [
                    root.get::<LeftToesBoneEntity>().and_then(|t| joint(t.0)),
                    root.get::<RightToesBoneEntity>().and_then(|t| joint(t.0)),
                ];
                for (side, toe) in rig.sides.iter_mut().zip(toes) {
                    (side.sole_y, side.ends) = footwear.sole(root.id(), side.foot, toe);
                    side.shadow = Some(
                        commands
                            .spawn((
                                ChildOf(root.id()),
                                Footprint,
                                Mesh3d(shadow.0.clone()),
                                MeshMaterial3d(shadow.1.clone()),
                                NotShadowCaster,
                            ))
                            .id(),
                    );
                }
            }
            commands.entity(root.id()).insert(rig);
        }
    }
}

// Restore before sampling the next clip, including joints without animation
// tracks. Never feed last frame's procedural contribution back into a blend.
#[derive(Resource, Default)]
struct ClipPose(Vec<(Entity, Quat, Vec3)>);

fn restore_clip(mut saved: ResMut<ClipPose>, mut bones: Query<&mut Transform>) {
    // Newest first, so a joint posed twice ends on its sampled value.
    for (id, rotation, translation) in saved.0.drain(..).rev() {
        if let Ok(mut bone) = bones.get_mut(id) {
            bone.rotation = rotation;
            bone.translation = translation;
        }
    }
}

fn turn(axis: Vec3, angle: f32) -> Quat {
    if angle.is_finite() {
        Quat::from_axis_angle(axis, angle.clamp(-2.2, 2.2))
    } else {
        Quat::IDENTITY
    }
}

// A zero weight or an invalid rotation keeps the sampled clip bit for bit.
fn blend(sampled: Quat, target: Quat, weight: f32) -> Quat {
    if weight > 0. && sampled.is_normalized() && target.is_normalized() {
        sampled.slerp(target, weight.min(1.)).normalize()
    } else {
        sampled
    }
}

fn pitch(angle: f32) -> Quat {
    turn(Vec3::X, angle)
}

// The pelvis or a trunk joint turned out of its parent.
fn turned(by: Turn) -> Quat {
    turn(Vec3::Y, by.yaw) * turn(Vec3::Z, by.roll) * pitch(by.pitch)
}

// The stance ankle follows the ground. `swing` is the pitch of a foot that rolls
// off its toe or meets the ground heel first. Distances are model metres.
#[derive(Clone, Copy)]
struct Step {
    upper: f32,
    lower: f32,
    forward: f32,
    rise: f32,
    slope: f32,
    swing: f32,
}

impl Step {
    fn support(self) -> f32 {
        let length = self.upper + self.lower;
        self.rise + (length * length - self.forward.powi(2)).max(0.).sqrt() - length
    }

    fn angles(self, pelvis: f32) -> [f32; 3] {
        let down = self.upper + self.lower + pelvis - self.rise;
        let distance = down.hypot(self.forward).max(0.001);
        let cosine = |a: f32, b: f32, c: f32| {
            ((a * a + b * b - c * c) / (2. * a * b).max(1e-6))
                .clamp(-1., 1.)
                .acos()
        };
        let hip = -self.forward.atan2(down) - cosine(self.upper, distance, self.lower);
        let knee = PI - cosine(self.upper, self.lower, distance);
        [hip, knee, self.slope - hip - knee + self.swing]
    }
}

// One leg of the bind pose. A pre-bent knee has different rest pitches and
// less vertical reach than a straight leg.
#[derive(Clone, Copy)]
struct Leg {
    upper: f32,
    lower: f32,
    thigh: Vec3,
    foot: Vec3,
    // Ankle height over the sole.
    lever: f32,
    ends: [f32; 2],
    // Ankle height that leaves the leg straight at the bind pelvis height.
    rest: f32,
    // Bind pitches of the thigh and shin.
    pitch: [f32; 2],
    // Hip, knee and ankle in flight, in leg pitch.
    flight: [f32; 3],
}

impl Leg {
    fn new(side: &Side, flight: [f32; 3]) -> Self {
        let [thigh, knee, foot] =
            [side.thigh, side.shin, side.foot].map(|joint| joint.model.translation);
        let upper = (knee - thigh).yz().length();
        let lower = (foot - knee).yz().length();
        let pitch = [knee - thigh, foot - knee].map(|v| (-v.z).atan2(-v.y));
        let [hip, bend, ankle] = flight;
        Self {
            upper,
            lower,
            thigh,
            foot,
            lever: foot.y - side.sole_y,
            ends: side.ends,
            rest: upper + lower - (thigh.y - foot.y) - side.sole_y,
            pitch,
            flight: [hip + pitch[0], bend - pitch[0] + pitch[1], ankle - pitch[1]],
        }
    }

    // `advance` is measured from the bind foot, `rise` from flat ground.
    fn step(&self, advance: f32, rise: f32, slope: f32, swing: f32) -> Step {
        Step {
            upper: self.upper,
            lower: self.lower,
            forward: self.foot.z - self.thigh.z + advance,
            rise: self.rest + rise,
            slope,
            swing,
        }
    }

    fn advance(&self, travel: f32) -> f32 {
        let reach = (self.upper + self.lower) * 0.6;
        travel.clamp(-reach, reach)
    }

    // Where the flight pose holds the ankle: its advance, how far the bent leg
    // lifts it, and the pitch of the foot.
    fn aloft(&self) -> (f32, f32, f32) {
        let [hip, knee, ankle] = self.flight;
        let shin = hip + knee;
        let forward = -self.upper * hip.sin() - self.lower * shin.sin();
        let bent = self.upper * (1. - hip.cos()) + self.lower * (1. - shin.cos());
        (forward - (self.foot.z - self.thigh.z), bent, shin + ankle)
    }
}

// A leg solved from the hip joint of a pelvis that turns and shifts over a foot
// that does neither.
#[derive(Clone, Copy)]
struct Reach {
    step: Step,
    // Ankle sideways from the hip joint, now and in the bind pose.
    side: f32,
    bind: f32,
    pelvis: Quat,
}

impl Reach {
    // `shift` is the pelvis off its rest, without its height.
    fn new(leg: &Leg, step: Step, hips: Vec3, pelvis: Quat, shift: Vec3) -> Self {
        let arm = leg.thigh - hips;
        let shift = pelvis * arm - arm + shift;
        let bind = leg.foot.x - leg.thigh.x;
        Self {
            step: Step {
                forward: step.forward - shift.z,
                rise: step.rise - shift.y,
                ..step
            },
            side: bind - shift.x,
            bind,
            pelvis,
        }
    }

    fn raised(self, by: f32) -> Self {
        let rise = self.step.rise + by;
        Self {
            step: Step { rise, ..self.step },
            ..self
        }
    }

    // The highest pelvis that still reaches the foot.
    fn support(self) -> f32 {
        let length = self.step.upper + self.step.lower;
        let across = self.side.powi(2) - self.bind.powi(2);
        self.step.rise
            + (length * length - self.step.forward.powi(2) - across)
                .max(0.)
                .sqrt()
            - length
    }

    // Hip, knee and ankle pitch, then the splay of the whole leg.
    fn angles(self, pelvis: f32) -> [f32; 4] {
        let length = self.step.upper + self.step.lower;
        let down = length + pelvis - self.step.rise;
        let to = self.pelvis.inverse() * Vec3::new(self.side, -down, self.step.forward);
        let flat = (to.xy().length_squared() - self.bind.powi(2))
            .max(0.)
            .sqrt();
        let splay = to.x.atan2(-to.y) - self.bind.atan2(flat);
        let [hip, knee, ankle] = Step {
            forward: to.z,
            rise: length + pelvis - flat,
            ..self.step
        }
        .angles(pelvis);
        [hip, knee, ankle, splay.clamp(-0.6, 0.6)]
    }
}

fn pose(
    valley: Option<Res<Valley>>,
    paving: Option<Res<crate::scenery::Paving>>,
    (qa, tea): (
        Option<Res<crate::secondary::render::Metrics>>,
        Option<Res<crate::tea::TeaBreak>>,
    ),
    journal: Option<Res<crate::RegionJournal>>,
    rigs: Query<(
        Entity,
        &ChildOf,
        &Response,
        &Skeleton,
        Has<crate::avatar::PlayerRig>,
    )>,
    mut bones: Query<&mut Transform>,
    mut saved: ResMut<ClipPose>,
) {
    let Some(valley) = valley else { return };
    for (entity, parent, response, rig, player) in &rigs {
        let clip = if player && qa.is_some() {
            journal.as_ref().map_or(0, |j| j.sim().tick())
        } else {
            0
        };
        let squat = crate::motion_qa::hold(clip, 1020, 1080);
        let high = crate::motion_qa::hold(clip, 1080, 1140);
        let arm_raise = crate::motion_qa::hold(clip, 660, 740);
        let Ok(&actor) = bones.get(parent.parent()) else {
            continue;
        };
        let Ok(root) = bones.get(entity) else {
            continue;
        };
        let scale = root.scale.y.max(0.01);
        let height = |local: Vec3| {
            let at = actor.translation + actor.rotation * (local * scale);
            let terrain = valley.point(at.xz()).y;
            paving
                .as_ref()
                .map_or(terrain, |p| p.height(at.xz(), terrain))
        };
        // The ground under the actor, and the relief under each foot against
        // it. A landing must follow the relief before the actor is down.
        let origin = height(Vec3::ZERO);
        let base = ((origin - actor.translation.y) / scale).clamp(-0.22, 0.22);
        let relief = |local: Vec3| ((height(local) - origin) / scale).clamp(-0.22, 0.22);
        let gait = &response.gait;
        let (walking, run) = gait.weights();
        let (air, plant) = (gait.air, gait.plant);
        // Lets go of the ground as fast as the actor leaves it.
        let hold = (1. - air).powi(4);
        let stride = walking * (1. - air);
        let phase = gait.phase + gait.coast;
        let hips = rig.hips.model.translation;
        let legs = [0, 1].map(|i| Leg::new(&rig.sides[i], gait.flight_pose([1., -1.][i])));
        // Laid over the gait. Its pelvis goes through the same leg solver, so the
        // soles stay where the ground and the stride put them.
        let gesture = gait.gestures.sample(Legs {
            thigh_m: legs[0].upper,
            shin_m: legs[0].lower,
            hip_m: legs[0].thigh - hips,
        });
        let stance =
            |amplitude: f32| gesture.map_or((Quat::IDENTITY, Vec3::ZERO), |g| g.pelvis(amplitude));
        // The feet stay on the actor's line of travel while the pelvis turns and
        // shifts over them.
        let ankle_at = |leg: &Leg, advance: f32| leg.foot + Vec3::Z * advance;
        // Ankle rise, pitch and roll that rest the sole on the relief.
        let footing = |leg: &Leg, advance: f32| {
            let ankle = ankle_at(leg, advance);
            let heel = relief(ankle - Vec3::Z * 0.08);
            let toe = relief(ankle + Vec3::Z * 0.16);
            let slope = ((heel - toe) / 0.24).atan().clamp(-0.5, 0.5);
            let cross = Vec3::X * 0.065;
            let roll = ((relief(ankle + cross) - relief(ankle - cross)) / 0.13)
                .atan()
                .clamp(-0.45, 0.45);
            // A tilted foot holds its ankle higher over the same ground.
            let tilt = Vec3::new(slope.tan(), 1., roll.tan()).length() - 1.;
            let floor = relief(ankle).max((2. * heel + toe) / 3.) + leg.lever * tilt;
            (floor, slope, roll)
        };
        let clear = 0.09;
        let handover = walking * (HANDOVER_M[0] + HANDOVER_M[1] * run)
            + GESTURE_HANDOVER_M * gesture.map_or(0., |g| g.weight);
        let bob = |phase: f32| walking * phase.sin().powi(2) * 0.025;
        let dash = gait.dash;
        let crouch =
            0.003 + 0.135 * gait.crouch + DASH_DROP_M * dash + gesture.map_or(0., |g| g.drop_m());
        let rolls = [0, 1].map(|i| {
            let (travel, swing) = gait.foot_path(i, phase, 1. - air);
            let advance = legs[i].advance(travel / scale);
            let (_, slope, roll) = footing(&legs[i], advance);
            if let Some(mut shadow) = rig.sides[i].shadow.and_then(|id| bones.get_mut(id).ok()) {
                let centre = ankle_at(&legs[i], advance) + Vec3::Z * 0.04;
                let ground = (base + relief(centre)).clamp(-0.22, 0.22);
                let strength = lerp(hold, 1. - air, plant) * (1. - swing);
                shadow.translation = Vec3::new(centre.x, ground + 0.0006 / scale, centre.z);
                shadow.rotation = pitch(slope) * turn(Vec3::Z, roll);
                shadow.scale = Vec3::new(0.115 * strength, 1., 0.205 * strength);
            }
            roll * (1. - air)
        });
        // The pelvis at a share of the stride, and a leg solved from it.
        let posture = |phase: f32, amplitude: f32| {
            let trunk = gait.carriage(phase).trunk().scaled(walking * amplitude);
            let (facing, shift) = stance(amplitude);
            (facing * turned(trunk.hips), shift + Vec3::X * trunk.sway)
        };
        // A pitched foot turns about its toe or heel while it is on the ground. In
        // the swing it only has to stay high enough to keep that end off it.
        let rolled = |leg: &Leg, i: usize, phase: f32, amplitude: f32| {
            let (roll_off, pivot) = gait.roll_off(i, phase, amplitude);
            let (_, swing) = gait.foot_path(i, phase, amplitude);
            let full = rocker(roll_off, leg.lever, leg.ends);
            let spare = swing * clear - full.y * (1. - pivot);
            let raised = soft_over(spare, SCUFF_M * swing) - spare;
            (roll_off, full * pivot + Vec3::Y * raised)
        };
        let folded = |reach: Reach, pelvis: f32, weight: f32| {
            let over = pelvis - reach.support();
            reach.raised(if weight > 0. {
                soft_over(over, RUN_FOLD_M * weight)
            } else {
                0.
            })
        };
        // The stride on the ground. Lower the shared pelvis enough for both
        // legs to reach. A hard minimum would snap both knees as support
        // changes sides.
        let supported = |phase: f32, level: bool| {
            let (facing, sway) = posture(phase, 1.);
            let reaches = [0, 1].map(|i| {
                let leg = &legs[i];
                let (travel, swing) = gait.foot_path(i, phase, 1.);
                let advance = leg.advance(travel / scale);
                let (floor, slope) = if level {
                    (0., 0.)
                } else {
                    let (floor, slope, _) = footing(leg, advance);
                    (floor + base * hold, slope)
                };
                let (roll_off, ankle) = rolled(leg, i, phase, 1.);
                let ankle = pitch(slope) * ankle;
                let rise = floor + swing * clear + ankle.y;
                let step = leg.step(advance + ankle.z, rise, slope, roll_off);
                Reach::new(leg, step, hips, facing, sway)
            });
            let support = soft_min(reaches[0].support(), reaches[1].support(), handover);
            (reaches, support)
        };
        // A walk vaults over its standing leg, less a bob. A run sinks on it and
        // rises in flight, so its pelvis leans towards a spring from the height
        // at which either leg can touch down and leave.
        let heave = |phase: f32| {
            if run <= 0. {
                return -bob(phase);
            }
            let (facing, sway) = posture(phase, 1.);
            let reach = gait.stride_m() * gait.contact() * 0.5 / scale;
            let ends = [0, 1].map(|i| {
                let [front, back] = [reach, -reach].map(|travel| {
                    let step = legs[i].step(legs[i].advance(travel), 0., 0., 0.);
                    Reach::new(&legs[i], step, hips, facing, sway).support()
                });
                soft_min(front, back, SINK_BLEND_M)
            });
            let touch = soft_min(ends[0], ends[1], SINK_BLEND_M) - RUN_SLACK_M;
            let stride_s = gait.stride_m() / gait.speed.max(WALK_MPS);
            let spring = gait.cadence(phase).spring(stride_s) / scale;
            let rise = touch + spring - supported(phase, true).1;
            let sprung = smooth((gait.speed - WALK_MPS) / (SPRING_MPS - WALK_MPS));
            lerp(-bob(phase), RUN_SPRING * rise, sprung)
        };
        let striding = |phase: f32| {
            let (reaches, support) = supported(phase, false);
            let pelvis = support + heave(phase) - crouch - 0.56 * squat;
            let joints = reaches.map(|reach| folded(reach, pelvis, run).angles(pelvis));
            (joints, pelvis)
        };
        // Takeoff blends joints, not ankles. A nearly straight knee turns very
        // fast as its ankle starts to rise. The stride runs out
        // along the line of its last frame rather than around its own bends.
        let (mut joints, mut pelvis) = striding(gait.phase);
        let last = TAU * STEP_S * gait.speed / gait.stride_m();
        if last > 1e-4 && gait.coast.abs() > 1e-6 {
            let (before, low) = striding(gait.phase - last);
            let ahead = 1. + gait.coast / last;
            joints = [0, 1].map(|i| mix(before[i], joints[i], ahead));
            pelvis = lerp(low, pelvis, ahead);
        }
        joints = [0, 1].map(|i| {
            let [hip, knee, ankle] = legs[i].flight;
            mix(joints[i], [hip, knee, ankle, 0.], air)
        });
        let [left, right] = legs.map(|leg| leg.step(0., 0., 0., 0.).support());
        let aloft = left.min(right);
        pelvis = lerp(pelvis, aloft, air);
        // Landing blends ankles, so a sole follows the relief under where it is
        // and not under where the stride would have put it.
        // Eased, so that a short drop has let go of its flight pose at touchdown. What
        // is left of it would sink a sole into the ground.
        let plant = smooth(plant);
        if plant > 1e-4 {
            let weight = 1. - air * (1. - plant);
            let under = base.max(0.) * weight + base.min(0.) * (1. - air);
            let (facing, sway) = posture(phase, 1. - air);
            let steps = [0, 1].map(|i| {
                let (travel, swing) = gait.foot_path(i, phase, 1. - air);
                let (forward, bent, foot) = legs[i].aloft();
                let advance = lerp(legs[i].advance(travel / scale), forward, air);
                let (floor, slope, _) = footing(&legs[i], advance);
                let lift = swing * clear;
                let (roll_off, ankle) = rolled(&legs[i], i, phase, 1. - air);
                let ankle = pitch(slope) * ankle;
                let rise = floor * weight + under + lift + ankle.y;
                let slope = lerp(slope, foot, air);
                let step = legs[i].step(advance + ankle.z, rise, slope, roll_off);
                let reach = Reach::new(&legs[i], step, hips, facing, sway);
                (reach, bent * air, lift)
            });
            let support = soft_min(
                steps[0].0.support(),
                steps[1].0.support(),
                handover * (1. - air) + LANDING_HANDOVER_M * air * plant,
            );
            // Bent legs hang above the ground. Lower the body until one meets it.
            let [left, right] = steps.map(|(_, bent, lift)| bent + lift);
            let sink = plant * air * soft_min(left, right, SINK_BLEND_M);
            let low = aloft
                + (support - aloft - under) * weight
                + under
                + (heave(phase) - crouch) * (1. - air)
                - 0.56 * squat
                - sink;
            joints = [0, 1].map(|i| {
                let (reach, bent, _) = steps[i];
                let reach = folded(reach.raised(bent - sink), low, run * (1. - air));
                mix(joints[i], reach.angles(low), plant)
            });
            pelvis = lerp(pelvis, low, plant);
        }
        let social = (PI * gait.social_s / SOCIAL_S).sin().powi(2);
        let reach = if gait.offer { social } else { 0. };
        let nod = 0.21 * social + 0.14 * gait.gather + 0.09 * gait.craft;
        // The pelvis settles with the feet as the actor leaves the ground. The
        // trunk keeps its lean.
        let cadence = gait.carriage(phase);
        let full = cadence.trunk().scaled(walking);
        let mut trunk = full.scaled(1. - air);
        trunk.chest.pitch = full.chest.pitch;
        trunk.head.pitch = full.head.pitch;
        let (hips_turn, hips_shift) = posture(phase, 1. - air);
        let chest = trunk.chest.within(trunk.hips);
        let head = trunk.head.within(trunk.chest);
        let lean = gait.lean
            + 0.18 * gait.crouch
            + 0.24 * gait.gather
            + 0.1 * gait.craft
            + 0.12 * gait.blow.weight
            + DASH_LEAN * dash;
        // A smooth union. Switching the largest weight kinks the arms.
        let still = (1. - gait.air) * (1. - gait.crouch) * (1. - dash);
        let moving = 1. - (1. - walking) * still;
        // The arms come down at their own rate. Their swing is gone before the
        // resting stride moves to its next phase.
        let carried = 1. - (1. - smooth(gait.poise / WALK_MPS)) * still;
        // Fades under a landing, a dash or a stride that is still coasting to rest.
        let tea = tea.as_ref().filter(|_| player).and_then(|tea| {
            let weight = tea.weight() * (1. - moving) * (1. - gait.blow.weight);
            (weight > 0.).then_some((weight, rig.tea_arms(tea.lift())?))
        });
        let mut apply = |joint: Joint, delta: Quat, weight: f32| {
            let Ok(mut bone) = bones.get_mut(joint.entity) else {
                return;
            };
            saved
                .0
                .push((joint.entity, bone.rotation, bone.translation));
            bone.rotation = blend(bone.rotation, joint.rotated(delta), weight);
            if joint.entity == rig.hips.entity {
                let offset = hips_shift + Vec3::Y * pelvis;
                let parent = joint.model.compute_affine() * joint.rest.compute_affine().inverse();
                let local = parent.inverse().transform_vector3(offset);
                if local.is_finite() {
                    bone.translation = joint.rest.translation + local;
                }
            }
        };
        apply(rig.hips, hips_turn, 1.);
        let torso = moving
            .max(gait.gather)
            .max(gait.craft)
            .max(social)
            .max(gait.blow.weight);
        let chest_share = if rig.chest.is_some() { 0.45 } else { 0. };
        let bend = |weight| {
            turn(Vec3::Z, (gait.bank + chest.roll) * weight)
                * pitch((lean + chest.pitch) * weight)
                * turn(Vec3::Y, chest.yaw * weight)
        };
        apply(rig.spine, bend(1. - chest_share), torso);
        if let Some(chest) = rig.chest {
            apply(chest, bend(chest_share), torso);
        }
        apply(
            rig.head,
            pitch(nod - lean * HEAD_LEVEL + head.pitch)
                * turn(Vec3::Y, head.yaw)
                * turn(Vec3::Z, head.roll),
            torso,
        );
        for i in 0..2 {
            let side = rig.sides[i];
            let sign = if i == 0 { 1. } else { -1. };
            // Solved in leg pitch. Apply as turns from the bind pose.
            let ([hip, knee, ankle, splay], [upper, lower]) = (joints[i], legs[i].pitch);
            let (hip, knee, ankle) = (hip - upper, knee + upper - lower, ankle + lower);
            let lift = if i == 0 { high } else { 0. };
            let bend = squat + lift;
            let shin = (hip + knee) * (1. - bend);
            let hip = hip * (1. - bend) - 1.31 * squat - 1.922 * lift;
            apply(
                side.thigh,
                turn(Vec3::Z, splay * (1. - bend))
                    * pitch(hip)
                    * turn(Vec3::Z, -sign * 0.103 * squat),
                1.,
            );
            apply(
                side.shin,
                pitch(knee * (1. - bend) + 1.85 * lift) * Quat::from_rotation_x(2.60 * squat),
                1.,
            );
            // The sole faces the ground whatever the pelvis and the leg do.
            let level = pitch(-shin)
                * turn(Vec3::Z, -splay * (1. - bend))
                * hips_turn.inverse()
                * pitch(shin);
            apply(
                side.foot,
                level * pitch(ankle * (1. - bend) - 1.29 * squat) * turn(Vec3::Z, rolls[i]),
                1.,
            );
            let arm = cadence.arm(i, stride);
            let action = if i == 1 {
                gait.gather * 0.7 + reach * 0.98
            } else {
                reach * 0.42
            };
            let lift = action + 0.74 * gait.craft;
            let spread = 1.34 - 0.07 * run - 0.53 * gait.air - DASH_ARM_SPREAD * dash - arm.out;
            let raise = if i == 0 { arm_raise } else { 0. };
            // The right arm strikes. Its weight is separate because the lift
            // passes one radian.
            let blow = if i == 1 { gait.blow } else { default() };
            let arm_weight = carried
                .max(lift)
                .max(gait.craft)
                .max(raise)
                .max(blow.weight);
            apply(
                side.arm,
                // The arms swing less and trail behind a dash.
                pitch(
                    ((arm.swing - trunk.chest.pitch) * (1. - 0.5 * dash) + DASH_ARM_SWEEP * dash)
                        * (1. - blow.weight)
                        - lift
                        - blow.lift
                        - 0.28 * gait.air,
                ) * turn(Vec3::Y, -sign * 1.3 * raise)
                    * turn(Vec3::Z, -sign * spread * (1. - raise))
                    * pitch(arm.inward * (1. - raise) * (1. - blow.weight)),
                arm_weight,
            );
            apply(
                side.elbow,
                turn(
                    Vec3::Y,
                    -sign
                        * (1.48 * raise
                            + lerp(arm.elbow, HANG_ELBOW, DASH_ELBOW_SHARE * dash)
                            + 0.39 * gait.air
                            + 0.43 * gait.craft),
                ),
                arm_weight,
            );
            if let Some((weight, arms)) = tea {
                apply(side.arm, arms[i][0], weight);
                apply(side.elbow, arms[i][1], weight);
            }
        }
        let mut repose = |id: Entity, pose: &dyn Fn(Quat) -> Quat| {
            if let Ok(mut bone) = bones.get_mut(id) {
                saved.0.push((id, bone.rotation, bone.translation));
                bone.rotation = pose(bone.rotation);
            }
        };
        let mut wrists = [None; 2];
        if let Some(gesture) = gesture {
            let turns = gesture.trunk(rig.chest.is_some(), rig.neck.is_some());
            let trunk = [Some(rig.spine), rig.chest, rig.neck, Some(rig.head)];
            for (joint, delta) in trunk.into_iter().zip(turns) {
                if let Some(joint) = joint {
                    repose(joint.entity, &|posed| joint.over(posed, delta));
                }
            }
            for (i, side) in rig.sides.iter().enumerate() {
                let Some([blade, upper, fore, wrist]) = gesture.arm(i, side.shoulder.is_some())
                else {
                    continue;
                };
                if let Some(shoulder) = side.shoulder {
                    repose(shoulder.entity, &|posed| shoulder.over(posed, blade));
                }
                for (joint, delta) in [(side.arm, upper), (side.elbow, fore)] {
                    repose(joint.entity, &|posed| {
                        blend(posed, joint.rotated(delta), gesture.weight)
                    });
                }
                wrists[i] = Some((gesture.weight, wrist));
            }
        }
        let tea = tea.map(|(weight, arms)| (weight, arms.map(|[_, _, wrist]| wrist)));
        rig.hands.blend_hands(&gait.hands, wrists, tea, repose);
    }
}

#[cfg(test)]
pub(crate) fn test_rig(world: &mut World, actor: Entity) -> [Entity; 4] {
    // A minimalist rig with no chest or animation player exercises the
    // unkeyed bones and the optional-chest fallback in the CPU scene.
    let mut joint = |y| {
        let model = Transform::from_xyz(0., y, 0.);
        Joint {
            entity: world.spawn(model).id(),
            model,
            rest: model,
        }
    };
    let skeleton = Skeleton {
        hips: joint(0.85),
        spine: joint(1.),
        chest: None,
        neck: None,
        head: joint(1.4),
        hands: default(),
        sides: [0, 1].map(|_| Side {
            thigh: joint(0.83),
            shin: joint(0.47),
            foot: joint(0.1),
            sole_y: 0.,
            ends: SHOE_ENDS_M,
            shadow: None,
            shoulder: None,
            arm: joint(1.26),
            elbow: joint(1.26),
            wrist: None,
        }),
    };
    let [head, arm, knee] = [
        skeleton.head.entity,
        skeleton.sides[1].arm.entity,
        skeleton.sides[0].shin.entity,
    ];
    let rig = world
        .spawn((
            ChildOf(actor),
            Transform::default(),
            Response::default(),
            skeleton,
        ))
        .id();
    [rig, head, arm, knee]
}

#[cfg(test)]
#[path = "gait_continuity.rs"]
mod gait_continuity;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_blob_has_a_darker_core_inside_the_same_feather() {
        let [core, _, _, peak] = contact_tone(Vec3::ZERO);
        let [mid, _, _, soft] = contact_tone(Vec3::X * 0.7);
        assert_eq!((peak, mid), (1., 1.));
        assert!(core < mid && soft < peak);
        assert_eq!(contact_tone(Vec3::X)[3], 0.);
    }

    #[test]
    fn footprint_mesh_has_16_tris_and_valid_attributes() {
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        let shadow = ContactShadow::from_world(&mut world);
        let mesh = world.resource::<Assets<Mesh>>().get(&shadow.0).unwrap();

        assert_eq!(
            mesh.primitive_topology(),
            bevy::mesh::PrimitiveTopology::TriangleList
        );
        let indices: Vec<usize> = mesh.indices().unwrap().iter().collect();
        assert_eq!(indices.len() % 3, 0);
        let tri_count = indices.len() / 3;
        assert_eq!(tri_count, 16, "Footprint mesh must be exactly 16 triangles");

        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        let normals = mesh
            .attribute(Mesh::ATTRIBUTE_NORMAL)
            .unwrap()
            .as_float3()
            .unwrap();
        let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0).unwrap() {
            bevy::mesh::VertexAttributeValues::Float32x2(v) => v,
            other => panic!("expected Float32x2 UVs, got {other:?}"),
        };
        let colors = match mesh.attribute(Mesh::ATTRIBUTE_COLOR).unwrap() {
            bevy::mesh::VertexAttributeValues::Float32x4(v) => v,
            other => panic!("expected Float32x4 colors, got {other:?}"),
        };

        assert_eq!(positions.len(), 17);
        assert_eq!(normals.len(), positions.len());
        assert_eq!(uvs.len(), positions.len());
        assert_eq!(colors.len(), positions.len());

        for (i, ((&p, &n), (&uv, &c))) in positions
            .iter()
            .zip(normals)
            .zip(uvs.iter().zip(colors))
            .enumerate()
        {
            assert!(p.iter().all(|v| v.is_finite()), "non-finite pos {i}");
            assert!(n.iter().all(|v| v.is_finite()), "non-finite normal {i}");
            assert!(uv.iter().all(|v| v.is_finite()), "non-finite uv {i}");
            assert!(c.iter().all(|v| v.is_finite()), "non-finite color {i}");
            assert_eq!(n, [0., 1., 0.]);
            assert!((0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1]));
            let r = Vec2::new(p[0], p[2]).length();
            if i == 0 {
                assert_eq!(p, [0., 0., 0.]);
                assert_eq!(c[3], 1.);
                assert!(c[0] < 0.5);
            } else {
                assert!((r - 1.).abs() < 1e-5, "rim vertex {i} radius {r}");
                assert!(c[3] < 1e-6, "rim vertex {i} alpha {}", c[3]);
            }
        }

        // Every triangle must wind CCW from +Y so it is never back-face culled.
        for tri in indices.as_chunks::<3>().0 {
            let a = Vec3::from(positions[tri[0]]);
            let b = Vec3::from(positions[tri[1]]);
            let c = Vec3::from(positions[tri[2]]);
            let cross = (b - a).cross(c - a);
            assert!(cross.y > 0., "triangle {tri:?} wound downwards: {cross:?}");
        }
    }

    #[test]
    fn fitted_soles_and_shadows_meet_the_paving() {
        let mut app = App::new();
        let mut paving = crate::scenery::Paving::default();
        let top = 0.019;
        paving.slab(Vec3::new(1., top, 1.), Vec2::splat(2.));
        app.insert_resource(paving)
            .insert_resource(Valley {
                id: crate::REGION,
                ground: crate::HeightMap::new(3, 3, 1.),
                houses: vec![],
            })
            .init_resource::<ClipPose>()
            .add_systems(Update, pose);
        let world = app.world_mut();
        let actor = world.spawn(Transform::from_xyz(1., 0.004, 1.)).id();
        let [root, ..] = test_rig(world, actor);
        let shadows = [0, 1].map(|_| world.spawn(Transform::default()).id());
        let mut rig = world.get_mut::<Skeleton>(root).unwrap();
        for (i, side) in rig.sides.iter_mut().enumerate() {
            side.sole_y = [0.006, -0.003][i];
            side.shin.model.translation.z = 0.035;
            side.shadow = Some(shadows[i]);
        }
        for scale in [0.88, 1., 1.12] {
            app.world_mut().get_mut::<Transform>(root).unwrap().scale = Vec3::splat(scale);
            app.update();
            let world = app.world();
            let rig = world.get::<Skeleton>(root).unwrap();
            let pose = |joint: Joint| *world.get::<Transform>(joint.entity).unwrap();
            for side in rig.sides {
                let hip = pose(side.thigh).rotation;
                let knee = hip * pose(side.shin).rotation;
                let thigh = side.thigh.model.translation;
                let shin = side.shin.model.translation;
                let foot = side.foot.model.translation;
                let ankle = thigh + pose(rig.hips).translation - rig.hips.rest.translation
                    + hip * (shin - thigh)
                    + knee * (foot - shin);
                let sole =
                    ankle + knee * pose(side.foot).rotation * Vec3::Y * (side.sole_y - foot.y);
                assert!((0.004 + scale * sole.y - top).abs() <= 0.002);
                let shadow = world.get::<Transform>(side.shadow.unwrap()).unwrap();
                assert!((0.004 + scale * shadow.translation.y - top).abs() < 0.001);
                assert!(shadow.scale.x > 0.);
            }
        }
    }

    #[test]
    fn stride_phase_survives_speed_changes_and_wraps() {
        let mut gait = Gait {
            phase: TAU - 0.02,
            ..default()
        };
        let mut prev = Vec3::ZERO;
        for speed in [WALK_MPS, RUN_MPS, 0.] {
            for _ in 0..90 {
                let before = gait.phase;
                let v = Vec3::Z * speed;
                gait.advance(v, v - prev, 0., 0., None);
                prev = v;
                let change = (gait.phase - before).rem_euclid(TAU);
                // A stand may move the phase, but only within its half cycle.
                if gait.weights().0 < REST_WEIGHT {
                    assert_eq!((gait.phase / PI) as i32, (before / PI) as i32);
                } else {
                    assert!(change < 0.22, "{before} -> {}", gait.phase);
                }
            }
        }
        assert!(gait.weights().0 < 1e-5);
        assert!((gait.phase % PI - REST_PHASE).abs() < 1e-5);
    }

    #[test]
    fn planted_feet_track_travel_and_switch_sides_half_a_cycle_apart() {
        for speed in [WALK_MPS, RUN_MPS] {
            let mut gait = Gait {
                speed,
                pace: speed,
                phase: TAU * 0.2,
                ..default()
            };
            let (before, lift) = gait.foot_path(0, gait.phase, 1.);
            assert_eq!(lift, 0.);
            assert!(gait.foot_path(1, gait.phase, 1.).1 > 0.8);
            gait.advance(Vec3::Z * speed, Vec3::ZERO, 0., 0., None);
            let (after, lift) = gait.foot_path(0, gait.phase, 1.);
            assert_eq!(lift, 0.);
            assert!((before - after - speed * STEP_S).abs() < 1e-5);
            gait.phase += PI;
            assert!((gait.foot_path(1, gait.phase, 1.).0 - after).abs() < 1e-5);
        }
    }

    #[test]
    fn speed_blends_monotonically_and_turns_decay() {
        let mut gait = Gait::default();
        assert_eq!(gait.weights(), (0., 0.));
        let mut old = (0., 0.);
        for i in 1..=100 {
            gait.speed = RUN_MPS * i as f32 / 100.;
            let (walk, run) = gait.weights();
            assert!(walk >= old.0 && run >= old.1 && run <= walk);
            old = (walk, run);
        }
        assert_eq!(old, (1., 1.));
        let v = Vec3::Z * RUN_MPS;
        gait.advance(v, v, PI / 2., 0., None);
        assert!(gait.bank < 0. && gait.lean > 0.);
        for _ in 0..100 {
            gait.advance(v, Vec3::ZERO, 0., 0., None);
        }
        assert!(gait.bank.abs() + gait.lean.abs() < 1e-5);
    }

    #[test]
    fn descending_drop_airborne_threshold_is_inclusive_at_80mm() {
        for velocity in [Vec3::new(0., -1.2, 0.), Vec3::new(1.5, -0.8, 0.)] {
            for (clearance_mm, clearance_m, expect_airborne) in [
                (79, 0.079_f32, false),
                (80, 0.08_f32, true),
                (81, 0.081_f32, true),
            ] {
                let mut gait = Gait::default();
                gait.advance(velocity, Vec3::ZERO, 0., clearance_m, None);
                assert_eq!(
                    gait.flying, expect_airborne,
                    "velocity={velocity:?} clearance={clearance_mm}mm"
                );
                assert_eq!(
                    gait.footfall().0,
                    expect_airborne,
                    "footfall flying mismatch at {clearance_mm}mm"
                );
                if expect_airborne {
                    assert!(gait.air > 0., "air blend should rise at {clearance_mm}mm");
                } else {
                    assert_eq!(gait.air, 0., "air blend should stay 0 at {clearance_mm}mm");
                }
            }
        }
    }

    #[test]
    fn takeoff_apex_landing_and_recovery_are_bounded() {
        let mut gait = Gait::default();
        let mut prev = Vec3::ZERO;
        for i in 0..54 {
            let v = Vec3::Y * (4.5 - 0.165 * i as f32);
            gait.advance(
                v,
                v - prev,
                0.,
                0.075 + 0.065 * (i.min(53 - i)) as f32,
                None,
            );
            assert!(gait.flying && gait.air > 0. && gait.crouch == 0.);
            if i == 27 {
                assert!(gait.air > 0.99);
            }
            prev = v;
        }
        gait.advance(Vec3::ZERO, -prev, 0., 0.01, None);
        let first = gait.crouch;
        assert!(!gait.flying && first > 0.);
        // The blend keeps its velocity on contact, so it leaves slowly.
        assert!((0.8..1.).contains(&gait.air));
        for i in 0..120 {
            gait.advance(Vec3::ZERO, Vec3::ZERO, 0., 0.01, None);
            if i == 2 {
                assert!(gait.crouch > first);
            }
            if i == 5 {
                assert!(gait.air < 0.15 && gait.crouch > 0.25, "{gait:?}");
            }
            assert!((0.0..=1.).contains(&gait.crouch));
        }
        assert!(gait.crouch + gait.air < 1e-5);
    }

    #[test]
    fn a_grip_follows_the_wrist_and_the_view_follows_the_head() {
        let mut world = World::new();
        let actor = world.spawn_empty().id();
        let [root, ..] = test_rig(&mut world, actor);
        let mut rig = world.get::<Skeleton>(root).unwrap().without_hands();
        for (side, sign) in rig.sides.iter_mut().zip([1., -1.]) {
            let model = Transform::from_xyz(sign * 0.658, 1.26, 0.);
            side.elbow.model.translation = Vec3::new(sign * 0.426, 1.26, 0.);
            side.wrist = Some(Joint {
                entity: side.foot.entity,
                model,
                rest: model,
            });
        }
        let grips = [SAUCER_GRIP_M, CUP_GRIP_M];
        for bent in [
            Quat::IDENTITY,
            pitch(0.7),
            turn(Vec3::Z, -1.2) * pitch(-0.4),
        ] {
            let at = Vec3::new(2., 1., -3.);
            let wrist = Transform::from_translation(at).with_rotation(bent);
            let held = rig.grips(grips, |_| Some(wrist.into())).unwrap();
            for ((held, grip), sign) in held.into_iter().zip(grips).zip([1., -1.]) {
                let expected = at + bent * Vec3::new(sign * grip.x, -grip.y, 0.);
                assert!(held.distance(expected) < 1e-5, "{held} {expected}");
            }
        }
        assert!(rig.grips(grips, |_| None).is_none());
        rig.sides[0].wrist = None;
        assert!(
            rig.grips(grips, |_| Some(GlobalTransform::IDENTITY))
                .is_none()
        );

        // Turned to its left, the head has a camera straight ahead on its right.
        let head = Transform::from_xyz(0., 1.4, 0.).with_rotation(turn(Vec3::Y, 0.5));
        let eye = Vec3::new(0., 1.4, 3.);
        let seen = rig.seen_from(eye, |_| Some(head.into())).unwrap();
        assert!(seen.distance(3. * Vec3::new(-0.5_f32.sin(), 0., 0.5_f32.cos())) < 1e-5);
        assert!(rig.seen_from(eye, |_| None).is_none());
    }

    #[test]
    fn stance_reaches_both_heights_and_matches_pitch() {
        let step = Step {
            upper: 0.356,
            lower: 0.374,
            forward: 0.24,
            rise: 0.06,
            slope: -0.24,
            swing: 0.,
        };
        let opposite = Step {
            forward: -0.24,
            rise: -0.06,
            ..step
        };
        let pelvis = step.support().min(opposite.support()) - 0.003;
        for leg in [step, opposite] {
            let [hip, knee, foot] = leg.angles(pelvis);
            let offset =
                pitch(hip) * Vec3::NEG_Y * leg.upper + pitch(hip + knee) * Vec3::NEG_Y * leg.lower;
            assert!((offset.z - leg.forward).abs() < 1e-5);
            assert!((offset.y + leg.upper + leg.lower + pelvis - leg.rise).abs() < 1e-5);
            assert!((hip + knee + foot - leg.slope).abs() < 1e-5);
        }
    }

    #[test]
    fn rotated_rest_axes_and_extreme_inputs_stay_normalized() {
        let rest = Transform::from_rotation(Quat::from_rotation_z(PI / 2.));
        let joint = Joint {
            entity: Entity::PLACEHOLDER,
            rest,
            model: rest,
        };
        for angle in [f32::NAN, f32::INFINITY, -1e20, 1e20, PI / 2.] {
            let r = joint.rotated(pitch(angle));
            assert!(r.is_normalized() && r.angle_between(rest.rotation) <= 2.2001);
            assert!((r * Vec3::X).abs_diff_eq(pitch(angle) * Vec3::Y, 1e-5));
        }
    }
}
