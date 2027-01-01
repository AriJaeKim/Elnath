//! What an onlooker may see of an actor's fight, derived from `Fighter` and `Dodge`.
//!
//! Nothing here is saved, journaled or read back by the simulation. The caller
//! keeps one [`ActionTracker`] per actor and shows it every published tick.
use super::Simulation;
use crate::{
    Dodge, Fighter, StrikeWeight,
    combat::{ActiveAttackContacts, CombatActionState},
};
use bevy_ecs::component::Component;
use elnath_core::DISCIPLINE_COMBAT;
use serde::{Deserialize, Serialize};

/// The one posture shown for an actor. Where several hold at once the order is
/// `Staggered` or `GuardBroken`, then `Flinch`, then `Dodge`, then the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionKind {
    #[default]
    Neutral,
    Startup(StrikeWeight),
    Active(StrikeWeight),
    Recovery,
    Guard,
    /// The motion and the recovery of a dodge.
    Dodge,
    Flinch,
    GuardBroken,
    Staggered,
}

/// The last contact an actor had a part in. When one tick holds several, the
/// order is `Struck`, then `Blocked`, then the landed kinds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionContact {
    #[default]
    None,
    /// This actor's strike met a body, a guard or another strike. An evaded
    /// strike is not a contact.
    LandedLight,
    LandedHeavy,
    /// This actor's guard held.
    Blocked,
    /// This actor was hit, or the guard broke.
    Struck,
}

/// Public action state of one actor. It holds no countdown, so it changes only
/// when there is something new to show. `seq` and `contacts` wrap, and an
/// observer's first sight of them is a baseline and not an event.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorAction {
    pub kind: ActionKind,
    /// Counts up when `kind` or the attack changes, or the same kind restarts.
    pub seq: u8,
    /// Kept until the next contact.
    pub contact: ActionContact,
    /// Counts up once for each tick with a contact.
    pub contacts: u8,
}

/// The parts of one tick that the next is compared with.
#[derive(Clone, Copy, Debug)]
struct Sample {
    kind: ActionKind,
    /// Ticks left of `kind`. It only falls until the action restarts.
    remaining: u8,
    /// The strike in startup or active, if any.
    strike: Option<(u32, StrikeWeight)>,
    /// The active strike that has already met something solid.
    landed: Option<u32>,
    /// The same for the Training Spirit's strike at this actor.
    incoming: Option<u32>,
    /// Ticks left of a stagger or guard break.
    stun: u8,
    flinch: u8,
    combo_hits: u8,
    hp: u32,
    guarding: bool,
    in_encounter: bool,
    combat_xp: u32,
}

/// The attack that has met something solid, if these contacts have one.
fn solid(contacts: &ActiveAttackContacts) -> Option<u32> {
    contacts.attack_id.filter(|_| contacts.had_solid_contact)
}

impl Sample {
    fn of(fighter: &Fighter, dodge: Option<Dodge>, combat_xp: u32) -> Self {
        let pending = fighter.pending_strike.map(|s| (s.attack_id, s.weight));
        let active = fighter.active_strike.map(|s| (s.attack_id, s.weight));
        let strike = active.or(pending);
        let weight = strike.map_or(StrikeWeight::Light, |(_, weight)| weight);
        let stun = match fighter.action {
            CombatActionState::Staggered { remaining_ticks }
            | CombatActionState::GuardBroken { remaining_ticks } => remaining_ticks,
            _ => 0,
        };
        let (kind, remaining) = match (fighter.action, dodge) {
            (CombatActionState::Staggered { .. }, _) => (ActionKind::Staggered, stun),
            (CombatActionState::GuardBroken { .. }, _) => (ActionKind::GuardBroken, stun),
            _ if fighter.flinch_ticks > 0 => (ActionKind::Flinch, fighter.flinch_ticks),
            (_, Some(dodge)) => (ActionKind::Dodge, dodge.remaining_ticks()),
            (CombatActionState::Startup, _) => (ActionKind::Startup(weight), fighter.phase_ticks),
            (CombatActionState::Active, _) => (ActionKind::Active(weight), fighter.phase_ticks),
            (CombatActionState::Recovery { .. }, _) => (ActionKind::Recovery, fighter.phase_ticks),
            (CombatActionState::Guard { .. }, _) => (ActionKind::Guard, fighter.phase_ticks),
            // No fighter keeps `Dodge`: the crafter holds the dodge itself.
            (CombatActionState::Neutral | CombatActionState::Dodge { .. }, _) => {
                (ActionKind::Neutral, 0)
            }
        };
        let spirit = fighter.training_spirit.as_ref();
        Self {
            kind,
            remaining,
            strike,
            landed: solid(&fighter.active_contacts),
            incoming: spirit.and_then(|spirit| solid(&spirit.active_contacts)),
            stun,
            flinch: fighter.flinch_ticks,
            combo_hits: fighter.combo_hits,
            hp: fighter.hp,
            guarding: matches!(fighter.action, CombatActionState::Guard { .. }),
            in_encounter: spirit.is_some(),
            combat_xp,
        }
    }

    /// The contact made since `last`, the tick before.
    fn contact_since(&self, last: &Self) -> ActionContact {
        let hurt = self.hp < last.hp;
        if self.stun > last.stun
            || self.flinch > last.flinch
            || self.combo_hits > last.combo_hits
            || (hurt && !self.guarding)
        {
            return ActionContact::Struck;
        }
        // A just guard costs no health, so the spirit's own record counts too.
        let met = self.incoming.is_some() && self.incoming != last.incoming;
        if self.guarding && (met || hurt) {
            return ActionContact::Blocked;
        }
        // The blow that beats the spirit ends the encounter and its record in
        // the same tick. The experience it earned is what remains.
        let won = last.in_encounter && !self.in_encounter && self.combat_xp > last.combat_xp;
        if won || (self.landed.is_some() && self.landed != last.landed) {
            return match self.strike.or(last.strike) {
                Some((_, StrikeWeight::Heavy)) => ActionContact::LandedHeavy,
                _ => ActionContact::LandedLight,
            };
        }
        ActionContact::None
    }
}

/// Derives one actor's [`ActorAction`] from successive ticks. Show it every
/// tick, because a contact is the difference between two of them.
///
/// The blow that defeats the actor is not reported: it restores their health
/// and ends the encounter in the same tick, as walking out of the leash does.
#[derive(Clone, Copy, Debug, Default)]
pub struct ActionTracker {
    view: ActorAction,
    last: Option<Sample>,
}

impl ActionTracker {
    pub fn view(&self) -> ActorAction {
        self.view
    }

    /// Take in the tick `sim` has just finished. Returns whether the view
    /// changed. The first tick seen is a baseline and holds no contact.
    pub fn observe(&mut self, sim: &Simulation, slot: usize) -> bool {
        let Some(fighter) = sim.fighter(slot) else {
            return false;
        };
        let xp = sim
            .disciplines(slot)
            .map_or(0, |disciplines| disciplines.xp(DISCIPLINE_COMBAT));
        self.advance(Sample::of(fighter, sim.dodge(slot), xp))
    }

    fn advance(&mut self, now: Sample) -> bool {
        let before = self.view;
        let Some(last) = self.last.replace(now) else {
            self.view.kind = now.kind;
            return self.view != before;
        };
        let contact = now.contact_since(&last);
        if contact != ActionContact::None {
            self.view.contact = contact;
            self.view.contacts = self.view.contacts.wrapping_add(1);
        }
        // A second blow may leave the flinch no longer than it was.
        let flinched_again = now.kind == ActionKind::Flinch && contact == ActionContact::Struck;
        let other_attack = now.strike.is_some() && now.strike != last.strike;
        if now.kind != last.kind || now.remaining > last.remaining || other_attack || flinched_again
        {
            self.view.kind = now.kind;
            self.view.seq = self.view.seq.wrapping_add(1);
        }
        self.view != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        PositionMm, RegionIntent, WorldBundle,
        combat::STAGGER_DURATION_TICKS,
        fighter::{GUARD_STANCE_DURATION_TICKS, SpiritPhase, TrainingSpirit},
        hitbox::HEAVY_FLINCH_TICKS,
    };
    use ActionContact::{Blocked, LandedHeavy, LandedLight, Struck};
    use StrikeWeight::{Heavy, Light};
    use elnath_core::{PRIMITIVE_GUARD_STANCE, PRIMITIVE_HEAVY_STRIKE, RegionId};

    const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
    const EAST: [i16; 2] = [1_000, 0];
    const WEST: [i16; 2] = [-1_000, 0];

    fn bundle() -> WorldBundle {
        elnath_worldgen::generate(RegionId {
            seed: 7,
            x: 0,
            z: 0,
        })
        .unwrap()
    }

    /// One actor in open ground, a Training Spirit 1.2 m to the east that will
    /// not strike for a while, and a tracker that has seen them.
    fn arena() -> (Simulation, ActionTracker) {
        let mut sim = Simulation::new(&bundle(), 1).unwrap();
        sim.enable_living();
        let clearing = sim.training_clearing().unwrap();
        let body = sim.terrain.spawn(clearing).unwrap();
        sim.state.actors[0] = body;
        let mut spirit = TrainingSpirit::awake(body, body);
        let [x, _, z] = clearing.0;
        spirit.body = sim.terrain.spawn(PositionMm([x + 1_200, 0, z])).unwrap();
        spirit.phase = SpiritPhase::Recovery {
            remaining_ticks: crate::fighter::SPIRIT_RECOVERY_TICKS,
        };
        fighter(&mut sim).training_spirit = Some(spirit);
        let mut tracker = ActionTracker::default();
        assert!(!tracker.observe(&sim, 0));
        (sim, tracker)
    }

    fn fighter(sim: &mut Simulation) -> &mut Fighter {
        sim.state.crafters[0].fighter_mut()
    }

    /// Step once and return what the tracker then shows.
    fn step(
        sim: &mut Simulation,
        tracker: &mut ActionTracker,
        intent: RegionIntent,
    ) -> ActorAction {
        sim.step(&[intent]).unwrap();
        let before = tracker.view();
        assert_eq!(tracker.observe(sim, 0), tracker.view() != before);
        tracker.view()
    }

    /// Have the spirit strike the actor on the next tick.
    fn wind_up(sim: &mut Simulation) {
        let [x, y, z] = sim.state.actors[0].position.0;
        let fighter = fighter(sim);
        fighter.spirit_hitstop_ticks = 0;
        let spirit = fighter.training_spirit.as_mut().unwrap();
        spirit.body.position = PositionMm([x + 1_200, y, z]);
        spirit.phase = SpiritPhase::Telegraph {
            remaining_ticks: 1,
            facing: WEST,
        };
    }

    /// Put the actor in the active part of a new strike at the spirit.
    fn swing(sim: &mut Simulation, weight: StrikeWeight) {
        let fighter = fighter(sim);
        fighter.next_attack_id += 1;
        let id = fighter.next_attack_id;
        fighter.action = CombatActionState::Active;
        fighter.phase_ticks = 2;
        fighter.active_strike = Some(fighter.strike_spec(weight, id, EAST));
        fighter.active_contacts = ActiveAttackContacts::for_attack(id);
    }

    fn use_skill(skill: elnath_core::SkillPrimitiveId) -> RegionIntent {
        RegionIntent::UseSkill {
            skill,
            target: None,
            aim: EAST,
        }
    }

    #[test]
    fn the_posture_shown_follows_the_priority_order() {
        let kind = |action, flinch_ticks, dodge: bool| {
            let fighter = Fighter {
                action,
                flinch_ticks,
                phase_ticks: 5,
                ..Default::default()
            };
            Sample::of(&fighter, dodge.then(|| Dodge::new(EAST)), 0).kind
        };
        let staggered = CombatActionState::Staggered { remaining_ticks: 9 };
        let broken = CombatActionState::GuardBroken { remaining_ticks: 9 };
        let guard = CombatActionState::Guard {
            facing: EAST,
            guard_ticks: 3,
        };
        let recovery = CombatActionState::Recovery { punishable: true };
        let neutral = CombatActionState::Neutral;
        for (action, alone) in [
            (neutral, ActionKind::Neutral),
            (CombatActionState::Startup, ActionKind::Startup(Light)),
            (CombatActionState::Active, ActionKind::Active(Light)),
            (recovery, ActionKind::Recovery),
            (guard, ActionKind::Guard),
        ] {
            assert_eq!(kind(action, 0, false), alone);
            assert_eq!(kind(action, 0, true), ActionKind::Dodge, "{action:?}");
            assert_eq!(kind(action, 1, true), ActionKind::Flinch, "{action:?}");
        }
        for (flinch, dodge) in [(0, false), (7, false), (0, true), (7, true)] {
            assert_eq!(kind(staggered, flinch, dodge), ActionKind::Staggered);
            assert_eq!(kind(broken, flinch, dodge), ActionKind::GuardBroken);
        }
    }

    #[test]
    fn a_stagger_taken_during_a_dodge_is_shown_over_it() {
        let (mut sim, mut tracker) = arena();
        let dodging = step(&mut sim, &mut tracker, RegionIntent::Dodge(EAST));
        assert_eq!((dodging.kind, dodging.seq), (ActionKind::Dodge, 1));
        // The second tick of a dodge is not yet protected.
        let f = fighter(&mut sim);
        f.poise_damage = f.poise_threshold - 1;
        wind_up(&mut sim);
        let hit = step(&mut sim, &mut tracker, IDLE);
        assert!(sim.dodge(0).is_some());
        assert_eq!((hit.kind, hit.seq), (ActionKind::Staggered, 2));
        assert_eq!((hit.contact, hit.contacts), (Struck, 1));
        // Whichever ends first, nothing else counts as an event.
        while sim.dodge(0).is_some() || tracker.view().kind == ActionKind::Staggered {
            let shown = step(&mut sim, &mut tracker, IDLE);
            let staggered = matches!(
                sim.fighter(0).unwrap().action,
                CombatActionState::Staggered { .. }
            );
            if staggered {
                assert_eq!(shown, hit);
            }
            assert_eq!(shown.contacts, 1);
        }
    }

    #[test]
    fn a_whole_strike_counts_each_phase_once() {
        let (mut sim, mut tracker) = arena();
        let mut shown = vec![step(
            &mut sim,
            &mut tracker,
            use_skill(PRIMITIVE_HEAVY_STRIKE),
        )];
        while shown.last().unwrap().kind != ActionKind::Neutral {
            let now = step(&mut sim, &mut tracker, IDLE);
            if now != *shown.last().unwrap() {
                shown.push(now);
            }
        }
        let at = |kind, seq, contact, contacts| ActorAction {
            kind,
            seq,
            contact,
            contacts,
        };
        // The blow lands on the first active tick, so that is one change.
        assert_eq!(
            shown,
            [
                at(ActionKind::Startup(Heavy), 1, ActionContact::None, 0),
                at(ActionKind::Active(Heavy), 2, LandedHeavy, 1),
                at(ActionKind::Recovery, 3, LandedHeavy, 1),
                at(ActionKind::Neutral, 4, LandedHeavy, 1),
            ]
        );
    }

    #[test]
    fn the_same_action_again_is_a_new_one() {
        let (mut sim, mut tracker) = arena();
        // A guard renewed on the last tick of another.
        let first = step(&mut sim, &mut tracker, use_skill(PRIMITIVE_GUARD_STANCE));
        assert_eq!((first.kind, first.seq), (ActionKind::Guard, 1));
        let held = step(&mut sim, &mut tracker, IDLE);
        assert_eq!(held, first);
        fighter(&mut sim).phase_ticks = GUARD_STANCE_DURATION_TICKS + 1;
        let again = step(&mut sim, &mut tracker, IDLE);
        assert_eq!((again.kind, again.seq), (ActionKind::Guard, 2));

        // One strike straight after another, without a tick between them.
        let sample = |id, phase_ticks, weight| {
            let fighter = Fighter {
                action: CombatActionState::Startup,
                phase_ticks,
                pending_strike: Some(crate::fighter::PendingStrike {
                    attack_id: id,
                    weight,
                    target: None,
                    aim: EAST,
                }),
                ..Default::default()
            };
            Sample::of(&fighter, None, 0)
        };
        let mut tracker = ActionTracker::default();
        tracker.advance(sample(1, 4, Light));
        assert!(!tracker.advance(sample(1, 3, Light)));
        assert!(tracker.advance(sample(2, 3, Light)));
        assert!(tracker.advance(sample(3, 2, Heavy)));
        assert_eq!(tracker.view().seq, 2);
        assert_eq!(tracker.view().kind, ActionKind::Startup(Heavy));
        // The count wraps rather than stopping.
        for id in 4..=u32::from(u8::MAX) + 4 {
            assert!(tracker.advance(sample(id, 2, Heavy)));
        }
        assert_eq!(tracker.view().seq, 2);
    }

    #[test]
    fn a_hit_shows_a_flinch_and_a_second_restarts_it() {
        let (mut sim, mut tracker) = arena();
        wind_up(&mut sim);
        let first = step(&mut sim, &mut tracker, IDLE);
        assert_eq!((first.kind, first.seq), (ActionKind::Flinch, 1));
        assert_eq!((first.contact, first.contacts), (Struck, 1));
        // The hold after the blow freezes the flinch, and shows nothing.
        assert_eq!(fighter(&mut sim).flinch_ticks, HEAVY_FLINCH_TICKS);
        assert_eq!(step(&mut sim, &mut tracker, IDLE), first);
        wind_up(&mut sim);
        let second = step(&mut sim, &mut tracker, IDLE);
        assert_eq!((second.kind, second.seq), (ActionKind::Flinch, 2));
        assert_eq!((second.contact, second.contacts), (Struck, 2));
    }

    #[test]
    fn a_guard_that_holds_is_blocked_and_one_that_breaks_is_struck() {
        // A just guard, which costs no health, and a late one, which does.
        for held_ticks in [0, 10] {
            let (mut sim, mut tracker) = arena();
            let mut shown = step(&mut sim, &mut tracker, use_skill(PRIMITIVE_GUARD_STANCE));
            // The stamina a stance costs is not a blow on it.
            assert_eq!(shown.contacts, 0);
            for _ in 0..held_ticks {
                shown = step(&mut sim, &mut tracker, IDLE);
            }
            let hp = fighter(&mut sim).hp;
            wind_up(&mut sim);
            let blocked = step(&mut sim, &mut tracker, IDLE);
            assert_eq!(fighter(&mut sim).hp < hp, held_ticks > 0);
            assert_eq!((blocked.kind, blocked.seq), (ActionKind::Guard, shown.seq));
            assert_eq!((blocked.contact, blocked.contacts), (Blocked, 1));
            assert_eq!(step(&mut sim, &mut tracker, IDLE).contacts, 1);
        }

        let (mut sim, mut tracker) = arena();
        step(&mut sim, &mut tracker, use_skill(PRIMITIVE_GUARD_STANCE));
        for _ in 0..10 {
            step(&mut sim, &mut tracker, IDLE);
        }
        sim.state.crafters[0].apply_combat_stamina(1);
        wind_up(&mut sim);
        let broken = step(&mut sim, &mut tracker, IDLE);
        assert_eq!((broken.kind, broken.seq), (ActionKind::GuardBroken, 2));
        assert_eq!((broken.contact, broken.contacts), (Struck, 1));
    }

    #[test]
    fn a_clash_lands_for_the_actor_and_hurts_nobody() {
        let (mut sim, mut tracker) = arena();
        wind_up(&mut sim);
        swing(&mut sim, Heavy);
        // Only an exact tie clashes. No strike in the rules ties with the
        // spirit's, so make one that does.
        let f = fighter(&mut sim);
        let strike = f.active_strike.as_mut().unwrap();
        strike.poise_damage = crate::fighter::SPIRIT_POISE_DAMAGE;
        strike.hyper_armor_poise = 0;
        strike.reach_mm = crate::hitbox::STRIKE_REACH_MM;
        f.poise_damage = f.poise_threshold - crate::fighter::SPIRIT_POISE_THRESHOLD;
        let hp = f.hp;
        let shown = step(&mut sim, &mut tracker, IDLE);
        let f = fighter(&mut sim);
        assert_eq!(f.hp, hp);
        assert!(f.training_spirit.unwrap().active_contacts.had_solid_contact);
        assert_eq!(f.training_spirit.unwrap().hp, crate::fighter::SPIRIT_MAX_HP);
        assert_eq!(shown.kind, ActionKind::Active(Heavy));
        assert_eq!((shown.contact, shown.contacts), (LandedHeavy, 1));
    }

    #[test]
    fn a_contact_without_a_hold_still_counts() {
        let (mut sim, mut tracker) = arena();
        swing(&mut sim, Light);
        let strike = fighter(&mut sim).active_strike.as_mut().unwrap();
        strike.hitstop_ticks = 0;
        let shown = step(&mut sim, &mut tracker, IDLE);
        assert_eq!(fighter(&mut sim).hitstop_ticks, 0);
        assert_eq!((shown.contact, shown.contacts), (LandedLight, 1));
        // The same strike goes on touching the spirit without landing again.
        assert_eq!(step(&mut sim, &mut tracker, IDLE).contacts, 1);
    }

    #[test]
    fn an_evaded_blow_is_no_contact() {
        let (mut sim, mut tracker) = arena();
        step(&mut sim, &mut tracker, RegionIntent::Dodge(EAST));
        for _ in 1..6 {
            step(&mut sim, &mut tracker, IDLE);
        }
        wind_up(&mut sim);
        let shown = step(&mut sim, &mut tracker, IDLE);
        let contacts = fighter(&mut sim).training_spirit.unwrap().active_contacts;
        // The resolver records the actor as met, though not as solid.
        assert_eq!((contacts.len, contacts.had_solid_contact), (1, false));
        assert_eq!((shown.kind, shown.contacts), (ActionKind::Dodge, 0));
    }

    #[test]
    fn the_blow_that_wins_the_encounter_lands() {
        for (weight, contact) in [(Light, LandedLight), (Heavy, LandedHeavy)] {
            let (mut sim, mut tracker) = arena();
            swing(&mut sim, weight);
            fighter(&mut sim).training_spirit.as_mut().unwrap().hp = 1;
            // The strike was under way before its last tick.
            tracker.observe(&sim, 0);
            let shown = step(&mut sim, &mut tracker, IDLE);
            assert!(sim.training_spirit(0).is_none());
            assert_eq!(shown.kind, ActionKind::Neutral);
            assert_eq!((shown.contact, shown.contacts), (contact, 1));
        }
    }

    #[test]
    fn leaving_an_encounter_is_no_contact() {
        let (mut sim, mut tracker) = arena();
        fighter(&mut sim).reset_encounter();
        assert_eq!(step(&mut sim, &mut tracker, IDLE), ActorAction::default());
    }

    #[test]
    fn the_first_sight_of_a_fight_is_a_baseline() {
        let (mut sim, mut tracker) = arena();
        wind_up(&mut sim);
        let seen = step(&mut sim, &mut tracker, IDLE);
        assert_eq!(seen.contacts, 1);
        let mut late = ActionTracker::default();
        assert!(late.observe(&sim, 0));
        assert_eq!(
            late.view(),
            ActorAction {
                kind: ActionKind::Flinch,
                ..Default::default()
            }
        );
        assert!(!late.observe(&sim, 1), "there is no such actor");
    }

    #[test]
    fn watching_a_fight_changes_neither_the_save_nor_the_digest() {
        let (mut watched, mut tracker) = arena();
        let (mut alone, _) = arena();
        wind_up(&mut watched);
        wind_up(&mut alone);
        for tick in 0..u32::from(STAGGER_DURATION_TICKS) + 120 {
            let intent = match tick {
                50 => use_skill(PRIMITIVE_HEAVY_STRIKE),
                130 => RegionIntent::Dodge(WEST),
                _ => IDLE,
            };
            alone.step(&[intent]).unwrap();
            watched.step(&[intent]).unwrap();
            let before = (watched.save().unwrap(), watched.digest().unwrap());
            tracker.observe(&watched, 0);
            assert_eq!((watched.save().unwrap(), watched.digest().unwrap()), before);
            assert_eq!(watched.digest().unwrap(), alone.digest().unwrap());
        }
        assert!(tracker.view().seq > 4);
    }
}
