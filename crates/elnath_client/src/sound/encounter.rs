//! Combat music and the block sound follow the local fight. Both only read the
//! world: no intent, journal entry, input, random draw or save changes.
use super::{Cue, EncounterAudio};
use crate::{RegionJournal, online::Snapshot};
use bevy::prelude::*;
use elnath_core::RegionId;
use elnath_net::WorldInstanceId;
use elnath_sim::{Fighter, FighterView, combat::CombatActionState};

/// The solo fight as the fixed ticks saw it since [`encounter`] last read it.
/// Hitstop can run out between two render frames, so `Update` alone can miss
/// the first contact.
#[derive(Resource, Default)]
pub(crate) struct Contact(bool);

/// Holds from the first contact until the fight is over. Entering the sanctuary
/// always clears it, so the boundary cannot race the next contact.
fn engaged(was: bool, in_sanctuary: bool, open: bool, contact: bool) -> bool {
    !in_sanctuary && open && (was || contact)
}

/// The fight is open while the Training Spirit is awake or damage remains.
fn solo(was: bool, in_sanctuary: bool, f: &Fighter) -> bool {
    let contact = f.hitstop_ticks > 0
        || f.spirit_hitstop_ticks > 0
        || f.hp < f.max_hp
        || f.poise_damage > 0
        || f.training_spirit
            .is_some_and(|s| s.hp < s.max_hp || s.poise_damage > 0);
    let open = f.training_spirit.is_some() || f.hp < f.max_hp;
    engaged(was, in_sanctuary, open, contact)
}

/// The server's view has no spirit and no hitstop, so only its effects count.
/// A first contact that is a Just Guard with no chip damage starts no music.
fn online(f: &FighterView) -> bool {
    !f.in_sanctuary
        && (f.hp < f.max_hp
            || f.poise_damage > 0
            || matches!(
                f.action,
                CombatActionState::GuardBroken { .. } | CombatActionState::Staggered { .. }
            ))
}

/// The region, and online also the world and character, that a reading is of.
type Place = (RegionId, Option<(WorldInstanceId, u16)>);

/// Whether the reading is of somewhere else than the last one. The caller then
/// goes one frame without a reading, so the next one is a new baseline.
fn moved(place: &mut Option<Place>, now: Place) -> bool {
    place.replace(now).is_some_and(|old| old != now)
}

fn sheltered(journal: &RegionJournal) -> bool {
    let sim = journal.sim();
    sim.actor(0)
        .is_some_and(|at| sim.in_sanctuary([at.0[0], at.0[2]]))
}

/// Keeps [`EncounterAudio`] current. Without a journal or snapshot it does nothing.
pub(super) fn encounter(
    mut commands: Commands,
    current: Option<ResMut<EncounterAudio>>,
    journal: Option<Res<RegionJournal>>,
    snapshot: Option<Res<Snapshot>>,
    mut latch: ResMut<Contact>,
    mut place: Local<Option<Place>>,
) {
    let latched = std::mem::take(&mut latch.0);
    let was = current.as_ref().is_some_and(|a| a.combat_intensity > 0.);
    let (in_sanctuary, engaged) = if let Some(snapshot) = snapshot {
        let owner = &snapshot.owner;
        let now = (snapshot.region, Some((owner.world_id, owner.slot)));
        if moved(&mut place, now) {
            commands.remove_resource::<EncounterAudio>();
            return;
        }
        let fighter = &owner.mastery.fighter;
        (fighter.in_sanctuary, online(fighter))
    } else if let Some(journal) = journal {
        if moved(&mut place, (journal.region(), None)) {
            commands.remove_resource::<EncounterAudio>();
            return;
        }
        let sim = journal.sim();
        let in_sanctuary = sheltered(&journal);
        let engaged = sim
            .fighter(0)
            .is_some_and(|fighter| solo(was || latched, in_sanctuary, fighter));
        (in_sanctuary, engaged)
    } else {
        return;
    };
    let next = EncounterAudio {
        in_sanctuary,
        combat_intensity: if engaged { 1. } else { 0. },
    };
    match current {
        Some(mut current) => {
            current.set_if_neq(next);
        }
        None => commands.insert_resource(next),
    }
}

/// Follows the simulation, so a blocked spirit strike is heard once. A guard
/// break, a stagger or the flinch from a hit outside the guard replaces the
/// guard action and stays quiet. Only an unblocked hit raises the combo count.
/// A save resumed during hitstop stays quiet too. Also latches [`Contact`] for
/// [`encounter`].
pub(crate) fn blocks(
    journal: Res<RegionJournal>,
    mut latch: ResMut<Contact>,
    mut previous: Local<Option<(bool, u8)>>,
    mut cues: MessageWriter<Cue>,
) {
    let fighter = journal.sim().fighter(0);
    let frozen = fighter.is_some_and(|f| f.hitstop_ticks > 0);
    let guarding = fighter.is_some_and(|f| matches!(f.action, CombatActionState::Guard { .. }));
    let combo = fighter.map_or(0, |f| f.combo_hits);
    if previous.replace((frozen, combo)) == Some((false, combo)) && frozen && guarding {
        cues.write(Cue::Guard);
    }
    let in_sanctuary = sheltered(&journal);
    latch.0 = fighter.is_some_and(|f| solo(latch.0, in_sanctuary, f));
}

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_sim::{Atlas, fighter::TrainingSpirit};

    /// An awake spirit, taken from a real strike in a living region.
    fn spirit() -> TrainingSpirit {
        let atlas = crate::sound::tests::awake_atlas();
        atlas
            .region([0, 0])
            .unwrap()
            .fighter(0)
            .unwrap()
            .training_spirit
            .unwrap()
    }

    #[test]
    fn engaged_latch_follows_contact_and_sanctuary() {
        let spirit = Some(spirit());
        let fighter = |spirit: Option<TrainingSpirit>, hp_lost: u32, hitstop: u8| {
            let base = Fighter::default();
            Fighter {
                training_spirit: spirit,
                hp: base.hp - hp_lost,
                hitstop_ticks: hitstop,
                ..base
            }
        };
        let idle = fighter(None, 0, 0);
        let awake = fighter(spirit, 0, 0);
        let struck = fighter(spirit, 20, 3);
        let poised = Fighter {
            poise_damage: 5,
            ..awake
        };
        let spirit_frozen = Fighter {
            spirit_hitstop_ticks: 2,
            ..awake
        };
        let with_spirit = |change: fn(&mut TrainingSpirit)| {
            let mut spirit = spirit;
            spirit.as_mut().map(change);
            fighter(spirit, 0, 0)
        };
        let spirit_hurt = with_spirit(|s| s.hp = s.max_hp - 1);
        let spirit_poised = with_spirit(|s| s.poise_damage = 1);
        for (row, was, in_sanctuary, fighter, expected) in [
            ("idle", false, false, idle, false),
            ("spirit awake, no contact", false, false, awake, false),
            ("contact outside", false, false, struck, true),
            ("poise contact", false, false, poised, true),
            ("spirit hurt", false, false, spirit_hurt, true),
            ("spirit poise", false, false, spirit_poised, true),
            ("spirit hitstop", false, false, spirit_frozen, true),
            ("latch holds after hitstop", true, false, awake, true),
            ("contact in sanctuary", false, true, struck, false),
            ("sanctuary clears latch", true, true, struck, false),
            ("back out without contact", false, false, awake, false),
            ("spirit gone, full HP", true, false, idle, false),
            ("hurt, spirit gone", true, false, fighter(None, 20, 0), true),
        ] {
            assert_eq!(solo(was, in_sanctuary, &fighter), expected, "{row}");
        }

        let view = |hp, in_sanctuary, action| FighterView {
            hp,
            in_sanctuary,
            action,
            ..FighterView::default()
        };
        let full = FighterView::default().max_hp;
        let neutral = CombatActionState::Neutral;
        for (row, view, expected) in [
            ("online idle", view(full, false, neutral), false),
            ("online HP < max", view(full - 1, false, neutral), true),
            ("online in sanctuary", view(full - 1, true, neutral), false),
            (
                "online guard broken",
                view(
                    full,
                    false,
                    CombatActionState::GuardBroken { remaining_ticks: 1 },
                ),
                true,
            ),
        ] {
            assert_eq!(online(&view), expected, "{row}");
        }
    }

    #[test]
    fn region_change_rebaselines_without_an_edge() {
        use crate::sound::{Feedback, controls};

        #[derive(Resource, Default)]
        struct Edges(Vec<Feedback>);

        // A fight under way in one region, and another region at peace.
        let fight = || {
            let mut atlas = crate::sound::tests::awake_atlas();
            for _ in 0..600 {
                if atlas
                    .region([0, 0])
                    .unwrap()
                    .fighter(0)
                    .is_some_and(|f| f.hp < f.max_hp)
                {
                    break;
                }
                atlas
                    .step(&[elnath_sim::RegionIntent::Move([0; 3])])
                    .unwrap();
            }
            RegionJournal::new(atlas)
        };
        let peace = || RegionJournal::new(Atlas::new(8, 1, elnath_worldgen::generate).unwrap());
        assert_ne!(fight().region(), peace().region());

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Edges>()
            .insert_resource(crate::atmosphere::Sky(elnath_sim::WorldClock::at(42, 0)))
            .add_systems(
                Last,
                |mut feedback: MessageReader<Feedback>, mut edges: ResMut<Edges>| {
                    edges.0.extend(feedback.read().copied());
                },
            );
        controls(&mut app);
        let intensity = |app: &App| {
            app.world()
                .get_resource::<EncounterAudio>()
                .map(|a| a.combat_intensity)
        };
        for (journal, reading) in [(peace(), 0.), (fight(), 1.), (peace(), 0.), (fight(), 1.)] {
            let first = !app.world().contains_resource::<RegionJournal>();
            app.insert_resource(journal);
            app.update();
            // A change of region drops the reading for one frame.
            assert_eq!(intensity(&app), first.then_some(reading));
            app.update();
            app.update();
            assert_eq!(intensity(&app), Some(reading));
        }
        assert!(app.world().resource::<Edges>().0.is_empty());
    }
}
