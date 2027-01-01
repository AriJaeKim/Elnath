//! Presentation only. Picks the coordinated gesture of one avatar from what it
//! is doing and fades it in and out over the gait. Reads no clock or journal.
use super::{STEP_S, settle};
use crate::ajian_gestures::conversational_hands::{self, Hand, Phrase};
use crate::ajian_gestures::{Bone, GestureKind, GesturePose, GestureState, Legs, sample_gesture};
use bevy::prelude::*;
use elnath_sim::Task;

/// Critically damped release in rad/s: 80% gone in 0.19 s.
const RELEASE_RATE: f32 = 16.;
/// A released gesture ends below this gain.
const GONE: f32 = 5e-3;
/// A hold waits here. Every channel of `WeightShiftLook` rests on its plateau.
const HOLD_PHASE: f32 = 0.5;

/// A gesture that plays once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Take {
    Wave,
    Bow,
    Offer,
}

/// A stance kept for as long as its action lasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hold {
    Gather,
    Craft,
    Tea,
}

impl Hold {
    pub(super) fn of(work: Option<Task>, tea: bool) -> Option<Self> {
        match work {
            Some(Task::Gather) => Some(Self::Gather),
            Some(Task::Craft(_)) => Some(Self::Craft),
            Some(_) => None,
            None => tea.then_some(Self::Tea),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cue {
    Take(Take),
    Hold(Hold),
}

impl Cue {
    fn state(self) -> GestureState {
        use GestureKind::*;
        // Kind, waving hand or planted leg, seconds, then yaw and pitch of the
        // sightline in degrees. Whoever is addressed stands roughly ahead.
        let (kind, side, duration_s, yaw_deg, pitch_deg) = match self {
            Self::Take(Take::Wave) => (TurnWave, 1, 2.2, -10., 0.),
            Self::Take(Take::Bow) => (Bow, 0, 2.4, 0., 0.),
            Self::Take(Take::Offer) => (TwoHandOffer, 0, 2.6, 0., 0.),
            // The right arm reaches, so the left leg carries. The eyes follow.
            Self::Hold(Hold::Gather) => (WeightShiftLook, 0, 1.8, -10., 18.),
            Self::Hold(Hold::Craft) => (WeightShiftLook, 1, 1.8, 0., 15.),
            // The cup meets the mouth only while the head stays over the chest.
            Self::Hold(Hold::Tea) => (WeightShiftLook, 1, 2.6, 0., 0.),
        };
        GestureState {
            duration_s,
            yaw_deg,
            pitch_deg,
            ..GestureState::new(kind, side)
        }
    }

    /// Arms the gesture owns. A stance leaves both to the work or the cup.
    fn arms(self) -> [bool; 2] {
        match self {
            Self::Take(Take::Wave) => [false, true],
            Self::Take(Take::Bow | Take::Offer) => [true; 2],
            Self::Hold(_) => [false; 2],
        }
    }
}

#[derive(Debug)]
struct Act {
    cue: Cue,
    state: GestureState,
    gain: f32,
    gain_rate: f32,
    live: bool,
}

/// The line being spoken and how much of each hand it has.
#[derive(Debug)]
struct Talk {
    phrase: Phrase,
    time_s: f32,
    stroke: usize,
    /// Chosen as each stroke starts, among the hands that are free then.
    lead: usize,
    gain: [f32; 2],
    gain_rate: [f32; 2],
}

#[derive(Default, Debug)]
pub(super) struct Gestures {
    act: Option<Act>,
    asked: Option<Take>,
    talk: Option<Talk>,
    /// A line that waits for the hands of the one before it to drop, and the
    /// seconds the mouth has already been saying it.
    next: Option<(Phrase, f32)>,
}

/// One frame of the gesture, ready to lay over the gait.
#[derive(Clone, Copy)]
pub(super) struct Overlay {
    pose: GesturePose,
    pub(super) weight: f32,
    arms: [bool; 2],
}

impl Gestures {
    pub(super) fn ask(&mut self, take: Take) {
        self.asked = Some(take);
    }

    /// The avatar starts to say `line`. A line too short to gesture to still
    /// ends the gestures of the one before.
    pub(super) fn talk(&mut self, line: &str) {
        self.next = Some((conversational_hands::plan(line), 0.));
    }

    pub(super) fn acknowledge(&mut self, line: &str) {
        self.next = Some((conversational_hands::acknowledgement(line), 0.));
    }

    /// One pose tick of the speech. `free` marks the hands that hold nothing and
    /// have no other pose. A hand that is taken fades out and may come back.
    pub(super) fn converse(&mut self, free: [bool; 2]) {
        let arms = self.act.as_ref().map_or([false; 2], |act| act.cue.arms());
        let free = [0, 1].map(|side| free[side] && !arms[side]);
        let replaced = self.next.is_some();
        if let Some(talk) = &mut self.talk {
            talk.time_s += STEP_S;
            let strokes = talk.phrase.strokes();
            while strokes
                .get(talk.stroke)
                .is_some_and(|s| talk.time_s >= s.until)
            {
                talk.stroke += 1;
                talk.lead = usize::from(free[1]);
            }
            for (side, &free) in free.iter().enumerate() {
                settle(
                    &mut talk.gain[side],
                    &mut talk.gain_rate[side],
                    f32::from(free && !replaced),
                    RELEASE_RATE,
                );
            }
            let over = talk.time_s >= talk.phrase.end_s();
            if over || (replaced && talk.gain.iter().all(|&g| g < GONE)) {
                self.talk = None;
            }
        }
        if self.talk.is_none()
            && let Some((phrase, time_s)) = self.next.take()
            && time_s < phrase.end_s()
        {
            let stroke = phrase.strokes().iter().take_while(|s| time_s >= s.until);
            // A stroke that starts on time rises from rest, so the gain need
            // not. A late one may be under way and fades in.
            self.talk = Some(Talk {
                phrase,
                time_s,
                stroke: stroke.count(),
                lead: usize::from(free[1]),
                gain: free.map(|free| f32::from(free && time_s == 0.)),
                gain_rate: [0.; 2],
            });
        }
        // The mouth does not wait, so neither does the clock of a waiting line.
        if let Some((_, age_s)) = &mut self.next {
            *age_s += STEP_S;
        }
    }

    /// The hands of this frame that follow the speech. The stroke is sampled at
    /// its own time and only the gain is damped, so a short accent survives.
    pub(super) fn speaking(&self) -> [Option<Hand>; 2] {
        let Some(talk) = &self.talk else {
            return [None; 2];
        };
        let Some(stroke) = talk.phrase.strokes().get(talk.stroke) else {
            return [None; 2];
        };
        // Only the last planned stroke comes down ahead of the line's end.
        let sample = if talk.stroke + 1 == talk.phrase.strokes().len() {
            conversational_hands::sample_final
        } else {
            conversational_hands::sample
        };
        let mut hands = sample(stroke, talk.lead, talk.time_s);
        for (hand, gain) in hands.iter_mut().zip(talk.gain) {
            *hand = hand.filter(|_| gain >= GONE).map(|hand| hand.faded(gain));
        }
        hands
    }

    /// One pose tick. `free` is false while the feet or the arms have something
    /// more urgent to do. Returns a requested take that has to be dropped.
    pub(super) fn advance(&mut self, free: bool, hold: Option<Hold>) -> Option<Take> {
        let refused = if !free || hold.is_some() {
            self.asked.take()
        } else {
            None
        };
        let wanted = hold
            .filter(|_| free)
            .map(Cue::Hold)
            .or(self.asked.map(Cue::Take));
        if let Some(act) = &mut self.act {
            let same = wanted == Some(act.cue);
            let take = matches!(act.cue, Cue::Take(_));
            // A take runs on by itself. A stance lasts while it is wanted.
            act.live = same || (act.live && take && free && wanted.is_none());
            settle(
                &mut act.gain,
                &mut act.gain_rate,
                f32::from(act.live),
                RELEASE_RATE,
            );
            let runs = act.state.advance(STEP_S);
            if !take {
                act.state.phase = act.state.phase.min(HOLD_PHASE);
            }
            if same {
                self.asked = None;
            }
            if !runs || (!act.live && act.gain < GONE) {
                self.act = None;
            }
        }
        if self.act.is_none()
            && let Some(cue) = wanted
        {
            // The sampled weight starts at zero, so the gain need not.
            self.act = Some(Act {
                cue,
                state: cue.state(),
                gain: 1.,
                gain_rate: 0.,
                live: true,
            });
            self.asked = None;
        }
        refused
    }

    /// The take that is playing and its phase. None once it is released.
    pub(super) fn playing(&self) -> Option<(Take, f32)> {
        match self.act.as_ref()? {
            Act {
                cue: Cue::Take(take),
                live: true,
                state,
                ..
            } => Some((*take, state.phase)),
            _ => None,
        }
    }

    /// A cancelled take still owns its arms until the release has drained.
    pub(super) fn owns_arms(&self) -> bool {
        self.act
            .as_ref()
            .is_some_and(|act| act.cue.arms() != [false; 2])
    }

    pub(super) fn sample(&self, legs: Legs) -> Option<Overlay> {
        let act = self.act.as_ref()?;
        let pose = sample_gesture(&GestureState { legs, ..act.state });
        let weight = pose.weight * act.gain.clamp(0., 1.);
        (weight > 0.).then_some(Overlay {
            pose,
            weight,
            arms: act.cue.arms(),
        })
    }
}

impl Overlay {
    /// A share of the pelvis turn, and its shift over the feet in model metres.
    pub(super) fn pelvis(&self, amplitude: f32) -> (Quat, Vec3) {
        let weight = self.weight * amplitude;
        (
            Quat::IDENTITY.slerp(self.pose.turn(Bone::Hips), weight),
            self.pose.root_m.with_y(0.) * weight,
        )
    }

    /// How far the gesture itself crouches, in model metres. The leg solver adds
    /// what the turn and the shift need.
    pub(super) fn drop_m(&self) -> f32 {
        self.pose.drop_m * self.weight
    }

    /// Spine, chest, neck and head. The turn of a missing bone goes to its
    /// neighbour, so the head keeps its sightline.
    pub(super) fn trunk(&self, chest: bool, neck: bool) -> [Quat; 4] {
        let [spine, upper, lower_head, head] =
            [Bone::Spine, Bone::Chest, Bone::Neck, Bone::Head].map(|bone| self.pose.turn(bone));
        let [spine, upper] = if chest {
            [spine, upper]
        } else {
            [spine * upper, Quat::IDENTITY]
        };
        let [lower_head, head] = if neck {
            [lower_head, head]
        } else {
            [Quat::IDENTITY, lower_head * head]
        };
        [spine, upper, lower_head, head].map(|turn| Quat::IDENTITY.slerp(turn, self.weight))
    }

    /// Shoulder, upper arm, forearm and wrist of an arm the gesture owns.
    pub(super) fn arm(&self, side: usize, shoulder: bool) -> Option<[Quat; 4]> {
        let [blade, upper, fore, wrist] = [
            Bone::Shoulder(side),
            Bone::UpperArm(side),
            Bone::LowerArm(side),
            Bone::Hand(side),
        ]
        .map(|bone| self.pose.turn(bone));
        self.arms[side].then_some(if shoulder {
            [Quat::IDENTITY.slerp(blade, self.weight), upper, fore, wrist]
        } else {
            [Quat::IDENTITY, blade * upper, fore, wrist]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAKES: [Take; 3] = [Take::Wave, Take::Bow, Take::Offer];
    const HOLDS: [Hold; 3] = [Hold::Gather, Hold::Craft, Hold::Tea];

    fn weight(track: &Gestures) -> f32 {
        track.sample(Legs::default()).map_or(0., |o| o.weight)
    }

    /// Ticks until the track is empty, checking that no frame steps far.
    fn drain(track: &mut Gestures, free: bool) -> usize {
        for tick in 0..300 {
            let before = weight(track);
            track.advance(free, None);
            assert!((weight(track) - before).abs() < 0.2, "tick {tick}");
            if track.act.is_none() {
                return tick;
            }
        }
        panic!("the gesture never ended: {track:?}");
    }

    #[test]
    fn a_take_plays_once_from_rest_to_rest() {
        for take in TAKES {
            let mut track = Gestures::default();
            track.ask(take);
            assert_eq!(track.advance(true, None), None);
            assert_eq!((weight(&track), track.playing()), (0., Some((take, 0.))));
            let mut peak = 0_f32;
            for _ in 0..60 {
                track.advance(true, None);
                peak = peak.max(weight(&track));
            }
            assert!(peak > 0.999, "{take:?} {peak}");
            // Asking again does not restart it.
            let phase = track.playing().unwrap().1;
            track.ask(take);
            assert_eq!(track.advance(true, None), None);
            assert!(track.playing().unwrap().1 > phase);
            assert!((60..120).contains(&drain(&mut track, true)));
        }
    }

    #[test]
    fn every_gesture_releases_within_half_a_second_and_is_refused_while_busy() {
        for take in TAKES {
            let mut track = Gestures::default();
            track.ask(take);
            for _ in 0..50 {
                track.advance(true, None);
            }
            track.advance(false, None);
            assert_eq!(track.playing(), None);
            assert!(weight(&track) > 0.9, "a cancel must not cut the pose");
            assert!(drain(&mut track, false) < 30);
            // Busy feet drop the request instead of saving it for later.
            track.ask(take);
            assert_eq!(track.advance(false, None), Some(take));
            assert_eq!(track.advance(true, None), None);
            assert!(track.act.is_none());
        }
        for hold in HOLDS {
            let mut track = Gestures::default();
            for _ in 0..600 {
                track.advance(true, Some(hold));
            }
            assert_eq!(weight(&track), 1., "{hold:?} must last");
            assert!(drain(&mut track, true) < 30);
        }
    }

    #[test]
    fn a_new_gesture_waits_for_the_old_one_and_a_stance_can_resume() {
        let mut track = Gestures::default();
        track.ask(Take::Wave);
        for _ in 0..50 {
            track.advance(true, None);
        }
        track.ask(Take::Offer);
        let mut swapped = false;
        for _ in 0..40 {
            let before = weight(&track);
            assert_eq!(track.advance(true, None), None);
            swapped |= track.playing().is_some_and(|(take, _)| take == Take::Offer);
            assert!((weight(&track) - before).abs() < 0.2);
        }
        assert!(swapped);

        // Work interrupts a take, and a gap of a few ticks between two tasks
        // does not restart the stance.
        for _ in 0..90 {
            track.advance(true, Some(Hold::Gather));
        }
        assert_eq!(weight(&track), 1.);
        for _ in 0..4 {
            track.advance(true, None);
        }
        let dip = weight(&track);
        for _ in 0..30 {
            track.advance(true, Some(Hold::Gather));
            assert!(weight(&track) > dip - 0.2);
        }
        assert!(weight(&track) > 0.99);
        // No greeting is queued up behind the work.
        track.ask(Take::Wave);
        assert_eq!(track.advance(true, Some(Hold::Gather)), Some(Take::Wave));
        assert!(drain(&mut track, true) < 30);
    }

    #[test]
    fn missing_bones_hand_their_turn_to_a_neighbour() {
        let mut track = Gestures::default();
        track.ask(Take::Wave);
        for _ in 0..60 {
            track.advance(true, None);
        }
        let overlay = track.sample(Legs::default()).unwrap();
        assert_eq!(overlay.weight, 1.);
        let total = |chest, neck| overlay.trunk(chest, neck).into_iter().product::<Quat>();
        for (chest, neck) in [(false, false), (true, false), (false, true)] {
            assert!(total(chest, neck).angle_between(total(true, true)) < 1e-3);
        }
        let [blade, upper, ..] = overlay.arm(1, true).unwrap();
        let [none, whole, ..] = overlay.arm(1, false).unwrap();
        assert_eq!(none, Quat::IDENTITY);
        assert!((blade * upper).angle_between(whole) < 1e-3);
        assert!(overlay.arm(0, true).is_none(), "the left hand stays free");
    }

    #[test]
    fn cue_arm_masks_survive_shoulder_layout() {
        for (cue, arms) in [
            (Cue::Take(Take::Wave), [false, true]),
            (Cue::Take(Take::Bow), [true, true]),
            (Cue::Take(Take::Offer), [true, true]),
            (Cue::Hold(Hold::Gather), [false, false]),
            (Cue::Hold(Hold::Craft), [false, false]),
            (Cue::Hold(Hold::Tea), [false, false]),
        ] {
            let mut track = Gestures::default();
            let hold = match cue {
                Cue::Take(take) => {
                    track.ask(take);
                    None
                }
                Cue::Hold(hold) => Some(hold),
            };
            for _ in 0..60 {
                track.advance(true, hold);
            }
            let overlay = track.sample(Legs::default()).unwrap();
            for shoulder in [false, true] {
                let owned = [
                    overlay.arm(0, shoulder).is_some(),
                    overlay.arm(1, shoulder).is_some(),
                ];
                assert_eq!(owned, arms, "{cue:?} shoulder {shoulder}");
            }
            assert_eq!(track.owns_arms(), matches!(cue, Cue::Take(_)), "{cue:?}");
        }
    }

    #[test]
    fn work_and_tea_choose_a_stance_and_barter_does_not() {
        use elnath_core::ItemKind::Pot;
        assert_eq!(Hold::of(Some(Task::Gather), true), Some(Hold::Gather));
        assert_eq!(Hold::of(Some(Task::Craft(Pot)), false), Some(Hold::Craft));
        assert_eq!(Hold::of(None, true), Some(Hold::Tea));
        assert_eq!(Hold::of(None, false), None);
    }

    #[test]
    fn a_running_track_never_allocates() {
        let mut track = Gestures::default();
        let count = crate::heap::allocs(|| {
            for tick in 0..400 {
                if tick % 90 == 0 {
                    track.ask(TAKES[tick / 90 % 3]);
                }
                track.advance(tick % 130 != 0, (tick > 300).then_some(Hold::Craft));
                std::hint::black_box(weight(&track));
            }
        });
        assert_eq!(count, 0);
    }

    const LINE: &str = "Welcome to the valley! Come and meet the others.";

    fn shown(track: &Gestures) -> [f32; 2] {
        track
            .speaking()
            .map(|hand| hand.map_or(0., |h| h.weights[0]))
    }

    #[test]
    fn speech_moves_a_free_hand_and_ends_at_rest() {
        let mut track = Gestures::default();
        track.talk(LINE);
        let (mut peak, mut last) = ([0_f32; 2], [0.; 2]);
        for tick in 0..600 {
            track.converse([true; 2]);
            let now = shown(&track);
            for side in 0..2 {
                assert!((now[side] - last[side]).abs() < 0.1, "tick {tick}");
                peak[side] = peak[side].max(now[side]);
            }
            last = now;
        }
        assert!(peak[1] > 0.99 && peak[0] == 0., "{peak:?}");
        assert!(track.talk.is_none() && last == [0.; 2]);
    }

    #[test]
    fn an_unfiltered_stroke_reaches_the_screen_on_its_own_frame() {
        let mut track = Gestures::default();
        track.talk(LINE);
        let phrase = conversational_hands::plan(LINE);
        for tick in 0..200 {
            track.converse([true; 2]);
            let Some(talk) = &track.talk else { break };
            let stroke = phrase.strokes()[talk.stroke];
            let sample = if talk.stroke + 1 == phrase.strokes().len() {
                conversational_hands::sample_final
            } else {
                conversational_hands::sample
            };
            let pure = sample(&stroke, 1, tick as f32 * STEP_S);
            let near = |a: Option<Hand>, b: Option<Hand>| match (a, b) {
                (Some(a), Some(b)) => {
                    a.lower.angle_between(b.lower) < 1e-2
                        && (a.weights[1] - b.weights[1]).abs() < 1e-3
                }
                (a, b) => a.or(b).is_none_or(|h| h.weights[1] < 1e-3),
            };
            assert!(near(track.speaking()[1], pure[1]), "tick {tick}");
        }
    }

    #[test]
    fn a_taken_hand_yields_smoothly_and_the_other_leads() {
        // A grip on the right from the start: the left hand speaks.
        let mut track = Gestures::default();
        track.talk(LINE);
        let mut peak = [0_f32; 2];
        for _ in 0..90 {
            track.converse([true, false]);
            peak = [0, 1].map(|side| peak[side].max(shown(&track)[side]));
        }
        assert!(peak[0] > 0.99 && peak[1] == 0., "{peak:?}");

        // A cup arrives in mid stroke.
        let mut track = Gestures::default();
        track.talk(LINE);
        for _ in 0..40 {
            track.converse([true; 2]);
        }
        let mut last = shown(&track)[1];
        assert!(last > 0.99);
        for tick in 0..40 {
            track.converse([false; 2]);
            let now = shown(&track)[1];
            assert!(now <= last && last - now < 0.2, "tick {tick}");
            last = now;
        }
        assert_eq!(track.speaking(), [None; 2]);
    }

    #[test]
    fn a_waving_arm_is_never_spoken_with() {
        let mut track = Gestures::default();
        track.ask(Take::Wave);
        track.talk(LINE);
        let mut left = 0_f32;
        for _ in 0..120 {
            track.advance(true, None);
            track.converse([true; 2]);
            assert_eq!(track.speaking()[1], None);
            left = left.max(shown(&track)[0]);
        }
        assert!(left > 0.9);
    }

    #[test]
    fn a_new_line_waits_for_the_hands_to_drop() {
        let mut track = Gestures::default();
        track.talk(LINE);
        for _ in 0..40 {
            track.converse([true; 2]);
        }
        track.talk("What lies beyond the ridge?");
        let mut last = shown(&track)[1];
        for tick in 0..300 {
            track.converse([true; 2]);
            let now = shown(&track)[1];
            assert!((now - last).abs() < 0.2, "tick {tick}");
            last = now;
        }
        assert!(track.talk.is_none() && track.next.is_none());
    }

    #[test]
    fn an_interrupted_reply_keeps_time_with_the_speech() {
        const REPLY: &str = "What lies beyond the ridge? Tell me all you know of it.";
        let mut track = Gestures::default();
        track.talk(LINE);
        for _ in 0..40 {
            track.converse([true; 2]);
        }
        track.talk(REPLY);
        let phrase = conversational_hands::plan(REPLY);
        let (mut last, mut waited) = (shown(&track)[1], 0);
        for tick in 0..120 {
            track.converse([true; 2]);
            let now = shown(&track)[1];
            assert!((now - last).abs() < 0.2, "tick {tick}");
            last = now;
            match &track.talk {
                Some(talk) if talk.phrase == phrase => {
                    let spoken = tick as f32 * STEP_S;
                    assert!((talk.time_s - spoken).abs() < 1e-4, "tick {tick}");
                }
                _ => waited += 1,
            }
        }
        assert!((10..60).contains(&waited), "{waited}");
        // Once faded in, the hand is where a reply never held back would be.
        let talk = track.talk.as_ref().unwrap();
        let stroke = phrase.strokes()[talk.stroke];
        let pure = conversational_hands::sample(&stroke, talk.lead, 119. * STEP_S)[1];
        let pure = pure.unwrap().weights[0];
        assert!(pure > 0.1 && (last - pure).abs() < 1e-3, "{last} {pure}");
    }

    #[test]
    fn a_reply_that_ran_out_while_waiting_is_dropped() {
        let mut track = Gestures::default();
        track.talk(LINE);
        for _ in 0..40 {
            track.converse([true; 2]);
        }
        track.talk("What lies beyond the ridge?");
        let (phrase, age_s) = track.next.as_mut().unwrap();
        *age_s = phrase.end_s();
        for _ in 0..60 {
            track.converse([true; 2]);
        }
        assert!(track.talk.is_none() && track.next.is_none());
    }

    #[test]
    fn only_the_last_planned_stroke_comes_down_early() {
        const TURNS: &str =
            "Welcome to the valley, traveler. Come and meet all of the others by the old mill.";
        let phrase = conversational_hands::plan(TURNS);
        let strokes = phrase.strokes();
        let last = strokes.len() - 1;
        assert!(last > 0);
        assert!((phrase.end_s() - crate::viseme::duration(TURNS)).abs() < 1e-3);
        let mut track = Gestures::default();
        track.talk(TURNS);
        let (mut down, mut changed, mut ticks) = (0, 0, 0);
        loop {
            track.converse([true; 2]);
            let Some(talk) = &track.talk else { break };
            ticks += 1;
            let (index, time_s) = (talk.stroke, talk.time_s);
            let shown = track.speaking();
            // The gain of a hand that stays free is one, so these are exact.
            let old = strokes
                .get(index)
                .map(|s| conversational_hands::sample(s, 1, time_s)[1]);
            if index < last {
                assert_eq!(Some(shown[1]), old, "tick {ticks}");
            } else {
                changed += usize::from(Some(shown[1]) != old);
                if time_s >= phrase.end_s() - 0.12 {
                    let weight = shown[1].map_or(0., |h| h.weights.into_iter().fold(0., f32::max));
                    assert!(weight <= 0.01, "tick {ticks} {weight}");
                    down += 1;
                }
            }
        }
        // The line lasts as long as it did.
        assert_eq!(ticks, (phrase.end_s() / STEP_S).ceil() as usize);
        assert!(down >= 6 && changed > down, "{down} {changed}");

        // A hand taken during the last recovery still fades from the early one.
        let mut track = Gestures::default();
        track.talk(TURNS);
        while track
            .talk
            .as_ref()
            .is_none_or(|t| t.time_s < phrase.end_s() - 0.4)
        {
            track.converse([true; 2]);
        }
        let mut was = shown(&track)[1];
        assert!(was > 0.);
        while track.talk.is_some() {
            track.converse([false; 2]);
            let now = shown(&track)[1];
            assert!(now <= was && was - now < 0.2, "{was} {now}");
            was = now;
        }
    }

    #[test]
    fn speaking_never_allocates() {
        let mut track = Gestures::default();
        let count = crate::heap::allocs(|| {
            for tick in 0..400 {
                if tick % 90 == 0 {
                    track.talk(LINE);
                }
                track.converse([tick % 130 != 0, true]);
                std::hint::black_box(track.speaking());
            }
        });
        assert_eq!(count, 0);
    }

    #[test]
    fn staggered_waves_preserve_entry_gaps() {
        let (mut idle, mut live, mut entries) = (0, 0, 0);
        for starts in [
            [0, 6, 12, 18, 24],
            [0, 18, 36, 54, 72],
            [0, 6, 18, 18, 24],
            [0, 18, 54, 54, 72],
        ] {
            let mut tracks: [Gestures; 5] = std::array::from_fn(|_| Gestures::default());
            for tick in 0..=72_i32 {
                for (track, start) in tracks.iter_mut().zip(starts) {
                    if tick == start {
                        track.ask(Take::Wave);
                    }
                    assert_eq!(track.advance(true, None), None);
                    if tick < start {
                        assert_eq!(track.playing(), None, "{starts:?} tick {tick}");
                        idle += 1;
                        continue;
                    }
                    let (take, phase) = track.playing().unwrap();
                    assert_eq!(take, Take::Wave);
                    let expected = (tick - start) as f32 / 132.0;
                    assert!(
                        (phase - expected).abs() <= 1e-6,
                        "{starts:?} start {start} tick {tick}: {phase} != {expected}"
                    );
                    live += 1;
                    if tick == start {
                        assert!(phase.abs() <= 1e-6);
                        entries += 1;
                    }
                }
            }
        }
        assert_eq!((idle, live, entries), (504, 956, 20));
    }
}
