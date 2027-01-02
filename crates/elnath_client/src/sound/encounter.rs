//! Combat music and the block sound follow the local fight. In connected play
//! [`blows`] also sounds the fights of every player in the region. All of them
//! only read the world: no intent, journal entry, input, random draw or save
//! changes.
use super::{Cue, EncounterAudio};
use crate::{Chase, Player, RegionJournal, Valley, live::Motion, online::Snapshot};
use bevy::prelude::*;
use elnath_core::RegionId;
use elnath_net::{Who, WorldInstanceId};
use elnath_sim::{
    ActionContact, ActionKind, ActorAction, Fighter, FighterView, StrikeWeight,
    combat::CombatActionState,
};
use std::collections::BTreeMap;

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

/// Full loudness up to this distance from the player.
const BLOW_NEAR_M: f32 = 2.;
/// Silent from this distance on.
const BLOW_FAR_M: f32 = 32.;
/// What the far ear loses when a blow is straight to one side.
const FAR_EAR_LOSS: f32 = 0.7;

/// What one player's action sounds like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlowKind {
    Strike(StrikeWeight),
    /// The guard goes up.
    Raise,
    /// The guard holds against a strike.
    Block,
    Dodge,
    Flinch,
    GuardBroken,
    Stagger,
}

impl BlowKind {
    /// The new sound in `now`, if any. One update makes one sound: a new
    /// posture goes first, then a contact, then a guard going up.
    fn between(last: ActorAction, now: ActorAction) -> Option<Self> {
        let steps = now.seq.wrapping_sub(last.seq);
        let contact = if now.contacts == last.contacts {
            ActionContact::None
        } else {
            now.contact
        };
        match now.kind {
            _ if steps == 0 => {}
            ActionKind::Active(weight) => return Some(Self::Strike(weight)),
            ActionKind::Dodge => return Some(Self::Dodge),
            ActionKind::Flinch => return Some(Self::Flinch),
            ActionKind::GuardBroken => return Some(Self::GuardBroken),
            ActionKind::Staggered => return Some(Self::Stagger),
            _ => {}
        }
        match (contact, last.kind, now.kind) {
            (ActionContact::Struck, ..) => Some(Self::Flinch),
            (ActionContact::Blocked, ..) => Some(Self::Block),
            // A slow frame can skip the tenth of a second a strike is active.
            (_, ActionKind::Startup(weight), ActionKind::Recovery) if steps == 2 => {
                Some(Self::Strike(weight))
            }
            // The blow that wins a fight also ends the strike, so the windup can
            // be followed by rest. Only a contact tells it from a broken-off one.
            (
                ActionContact::LandedLight,
                ActionKind::Startup(_),
                ActionKind::Neutral | ActionKind::Recovery,
            ) if steps != 0 => Some(Self::Strike(StrikeWeight::Light)),
            (
                ActionContact::LandedHeavy,
                ActionKind::Startup(_),
                ActionKind::Neutral | ActionKind::Recovery,
            ) if steps != 0 => Some(Self::Strike(StrikeWeight::Heavy)),
            (_, _, ActionKind::Guard) if steps != 0 => Some(Self::Raise),
            _ => None,
        }
    }

    /// The clip, its speed and its gain. Slowing a clip also lowers its pitch.
    pub(super) fn clip(self) -> (Cue, f32, f32) {
        match self {
            Self::Strike(StrikeWeight::Light) => (Cue::LightStrike, 1., 1.),
            Self::Strike(StrikeWeight::Heavy) => (Cue::HeavyStrike, 1., 1.),
            Self::Raise => (Cue::Guard, 1.15, 0.4),
            Self::Block => (Cue::Guard, 1., 1.),
            Self::Dodge => (Cue::Dodge, 1., 1.),
            Self::Flinch => (Cue::LightStrike, 0.7, 0.8),
            Self::GuardBroken => (Cue::Guard, 0.65, 1.),
            Self::Stagger => (Cue::HeavyStrike, 0.75, 1.),
        }
    }
}

/// One sound of a connected fight, placed around the player. Audio only: unlike
/// [`Cue`] it never shakes the camera, throws sparks or moves the held item, so
/// other players' fights leave the player's own view alone.
#[derive(Clone, Copy, Debug, Message, PartialEq)]
pub(super) struct Blow {
    pub(super) kind: BlowKind,
    /// The player's own, which is always in the middle at full loudness.
    pub(super) own: bool,
    pub(super) gain: f32,
    /// Left and right, each at most 1.
    pub(super) ears: [f32; 2],
}

impl Blow {
    pub(super) fn own_guard(&self) -> bool {
        self.own && matches!(self.kind, BlowKind::Raise | BlowKind::Block)
    }
}

/// Loudness and left and right gains at `offset` from the player. `right` is
/// the camera's. `None` when it is too far to hear.
fn placement(offset: Vec3, right: Vec3) -> Option<(f32, [f32; 2])> {
    let distance = offset.length();
    if !distance.is_finite() || distance >= BLOW_FAR_M {
        return None;
    }
    let left = ((distance - BLOW_NEAR_M) / (BLOW_FAR_M - BLOW_NEAR_M)).max(0.);
    // Inside the near distance the side fades to the middle, so a player who
    // walks past does not jump from ear to ear.
    let side = (right.dot(offset) / distance.max(BLOW_NEAR_M)).clamp(-1., 1.);
    let ears = [side, -side].map(|away| 1. - FAR_EAR_LOSS * away.max(0.));
    Some(((1. - left).powi(2), ears))
}

/// The last action heard of each player in view.
#[derive(Default)]
pub(super) struct Heard {
    place: Option<Place>,
    last: BTreeMap<Who, ActorAction>,
}

impl Heard {
    /// Forget players who have left. Call it once all of `actions` are in
    /// `last`, so that any extra entry is one of them.
    fn keep(&mut self, actions: &BTreeMap<Who, ActorAction>) {
        if self.last.len() > actions.len() {
            self.last.retain(|who, _| actions.contains_key(who));
        }
    }
}

/// Writes one [`Blow`] for each new action in [`Snapshot::actions`]. The first
/// sight of a player is a baseline and silent, and so is everyone after a change
/// of region, world or character.
pub(super) fn blows(
    snapshot: Res<Snapshot>,
    valley: Option<Res<Valley>>,
    player: Query<&Transform, With<Player>>,
    camera: Query<&Transform, With<Chase>>,
    mut heard: Local<Heard>,
    mut out: MessageWriter<Blow>,
) {
    let owner = &snapshot.owner;
    let now = (snapshot.region, Some((owner.world_id, owner.slot)));
    // Until the new region is drawn, positions and the player do not share an
    // origin.
    let undrawn = valley.is_some_and(|valley| valley.id != snapshot.region);
    if moved(&mut heard.place, now) || undrawn {
        heard.last.clear();
    }
    if undrawn {
        return;
    }
    for (&who, &action) in &snapshot.actions {
        let Some(last) = heard.last.insert(who, action) else {
            continue;
        };
        let Some(kind) = BlowKind::between(last, action) else {
            continue;
        };
        let own = who == Who::Actor(owner.slot);
        let placed = if own {
            Some((1., [1.; 2]))
        } else {
            snapshot.poses.get(&who).and_then(|&at| {
                let listener = player
                    .single()
                    .map_or_else(|_| Motion::feet(snapshot.me), |pose| pose.translation);
                let right = camera
                    .single()
                    .map_or(Vec3::ZERO, |pose| pose.right().as_vec3());
                placement(Motion::feet(at) - listener, right)
            })
        };
        if let Some((gain, ears)) = placed {
            out.write(Blow {
                kind,
                own,
                gain,
                ears,
            });
        }
    }
    heard.keep(&snapshot.actions);
}

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_core::PositionMm;
    use elnath_sim::{Atlas, fighter::TrainingSpirit};

    const OWN: Who = Who::Actor(1);
    const OTHER: Who = Who::Actor(0);

    /// What `blows` wrote, in order.
    #[derive(Resource, Default)]
    struct Written(Vec<Blow>);

    /// A connected client with the player in slot 1 and another player one
    /// metre to the east, both seen for a while.
    fn connected() -> App {
        let mut snapshot = crate::live::tests::network_snapshot();
        for who in [OWN, OTHER] {
            snapshot.actions.insert(who, ActorAction::default());
        }
        let mut app = App::new();
        app.insert_resource(snapshot)
            .init_resource::<Written>()
            .add_message::<Blow>()
            .add_systems(
                Update,
                (
                    blows,
                    |mut read: MessageReader<Blow>, mut written: ResMut<Written>| {
                        written.0.extend(read.read().copied());
                    },
                )
                    .chain(),
            );
        app.update();
        app
    }

    fn act(app: &mut App, who: Who, change: impl FnOnce(&mut ActorAction)) {
        let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
        change(snapshot.actions.entry(who).or_default());
    }

    /// Show `kind` as a new action and return what it wrote, over three
    /// updates that all hold the same snapshot.
    fn show(app: &mut App, who: Who, kind: ActionKind) -> Vec<Blow> {
        act(app, who, |action| {
            action.kind = kind;
            action.seq = action.seq.wrapping_add(1);
        });
        written(app)
    }

    fn written(app: &mut App) -> Vec<Blow> {
        for _ in 0..3 {
            app.update();
        }
        std::mem::take(&mut app.world_mut().resource_mut::<Written>().0)
    }

    fn kinds(blows: &[Blow]) -> Vec<BlowKind> {
        blows.iter().map(|blow| blow.kind).collect()
    }

    #[test]
    fn each_new_action_sounds_once_however_often_the_snapshot_repeats() {
        use StrikeWeight::{Heavy, Light};
        let mut app = connected();
        // Far enough for `seq` to wrap.
        for _ in 0..30 {
            for who in [OWN, OTHER] {
                for (kind, expected) in [
                    (ActionKind::Startup(Light), None),
                    (ActionKind::Active(Light), Some(BlowKind::Strike(Light))),
                    (ActionKind::Recovery, None),
                    (ActionKind::Startup(Heavy), None),
                    (ActionKind::Active(Heavy), Some(BlowKind::Strike(Heavy))),
                    (ActionKind::Guard, Some(BlowKind::Raise)),
                    (ActionKind::Dodge, Some(BlowKind::Dodge)),
                    // The same kind again is a new dodge.
                    (ActionKind::Dodge, Some(BlowKind::Dodge)),
                    (ActionKind::Flinch, Some(BlowKind::Flinch)),
                    (ActionKind::GuardBroken, Some(BlowKind::GuardBroken)),
                    (ActionKind::Staggered, Some(BlowKind::Stagger)),
                    (ActionKind::Neutral, None),
                ] {
                    let blows = show(&mut app, who, kind);
                    assert_eq!(kinds(&blows), Vec::from_iter(expected), "{who:?} {kind:?}");
                    assert!(blows.iter().all(|blow| blow.own == (who == OWN)));
                }
            }
        }
        // Both at once are two sounds.
        act(&mut app, OWN, |a| {
            (a.kind, a.seq) = (ActionKind::Dodge, 200)
        });
        act(&mut app, OTHER, |a| {
            (a.kind, a.seq) = (ActionKind::Dodge, 200)
        });
        assert_eq!(kinds(&written(&mut app)), [BlowKind::Dodge; 2]);
    }

    #[test]
    fn a_contact_sounds_once_and_never_on_top_of_its_own_posture() {
        let mut app = connected();
        let contact = |app: &mut App, contact| {
            act(app, OTHER, |action| {
                action.contact = contact;
                action.contacts = action.contacts.wrapping_add(1);
            });
        };
        show(&mut app, OTHER, ActionKind::Guard);
        contact(&mut app, ActionContact::Blocked);
        assert_eq!(kinds(&written(&mut app)), [BlowKind::Block]);
        // A hit that does not move the posture is still heard.
        contact(&mut app, ActionContact::Struck);
        assert_eq!(kinds(&written(&mut app)), [BlowKind::Flinch]);
        // The blow that staggers or flinches is one sound, not two.
        for (kind, expected) in [
            (ActionKind::Staggered, BlowKind::Stagger),
            (ActionKind::GuardBroken, BlowKind::GuardBroken),
            (ActionKind::Flinch, BlowKind::Flinch),
        ] {
            contact(&mut app, ActionContact::Struck);
            assert_eq!(kinds(&show(&mut app, OTHER, kind)), [expected]);
        }
        // So are a strike and the contact it makes.
        contact(&mut app, ActionContact::LandedLight);
        let blows = show(&mut app, OTHER, ActionKind::Active(StrikeWeight::Light));
        assert_eq!(kinds(&blows), [BlowKind::Strike(StrikeWeight::Light)]);
        contact(&mut app, ActionContact::LandedLight);
        assert!(written(&mut app).is_empty());
    }

    #[test]
    fn a_strike_that_fell_between_two_snapshots_is_still_heard_once() {
        let mut app = connected();
        show(&mut app, OTHER, ActionKind::Startup(StrikeWeight::Heavy));
        act(&mut app, OTHER, |action| {
            action.kind = ActionKind::Recovery;
            action.seq += 2;
        });
        assert_eq!(
            kinds(&written(&mut app)),
            [BlowKind::Strike(StrikeWeight::Heavy)]
        );
    }

    #[test]
    fn a_winning_strike_is_heard_once_whether_or_not_it_was_seen_active() {
        use ActionKind::*;
        for (weight, landed) in [
            (StrikeWeight::Light, ActionContact::LandedLight),
            (StrikeWeight::Heavy, ActionContact::LandedHeavy),
        ] {
            for who in [OWN, OTHER] {
                for end in [Neutral, Recovery] {
                    // The snapshot goes from the windup to the end of the
                    // strike. The steps between are one or two.
                    for steps in [1, 2] {
                        let mut app = connected();
                        assert!(show(&mut app, who, Startup(weight)).is_empty());
                        act(&mut app, who, |action| {
                            action.kind = end;
                            action.seq += steps;
                            action.contact = landed;
                            action.contacts += 1;
                        });
                        let blows = written(&mut app);
                        assert_eq!(kinds(&blows), [BlowKind::Strike(weight)], "{end:?} {steps}");
                        assert!(written(&mut app).is_empty());
                    }

                    // Seen active, it has been heard. The contact comes with
                    // the end of the strike or a snapshot before it.
                    for late in [true, false] {
                        let mut app = connected();
                        show(&mut app, who, Startup(weight));
                        let blows = show(&mut app, who, Active(weight));
                        assert_eq!(kinds(&blows), [BlowKind::Strike(weight)]);
                        let land = |action: &mut ActorAction| {
                            action.contact = landed;
                            action.contacts += 1;
                        };
                        if !late {
                            act(&mut app, who, land);
                            assert!(written(&mut app).is_empty());
                        }
                        act(&mut app, who, |action| {
                            action.kind = end;
                            action.seq += 1;
                            if late {
                                land(action);
                            }
                        });
                        assert!(written(&mut app).is_empty(), "{end:?} {late}");
                    }
                }
            }
        }
        // A windup broken off without a contact was no strike.
        let mut app = connected();
        show(&mut app, OTHER, Startup(StrikeWeight::Heavy));
        assert!(show(&mut app, OTHER, Neutral).is_empty());
    }

    #[test]
    fn a_first_sight_a_crossing_and_a_return_start_silent() {
        let mut app = connected();
        let dodge = ActorAction {
            kind: ActionKind::Dodge,
            seq: 9,
            contact: ActionContact::Struck,
            contacts: 4,
        };
        // Someone walks into view in the middle of a dodge.
        let third = Who::Actor(7);
        act(&mut app, third, |action| *action = dodge);
        let at = app.world().resource::<Snapshot>().me;
        let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
        snapshot.poses.insert(third, at);
        assert!(written(&mut app).is_empty());
        let blows = show(&mut app, third, ActionKind::Dodge);
        assert_eq!(kinds(&blows), [BlowKind::Dodge]);

        // They leave and come back: what they did meanwhile is not news.
        let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
        snapshot.actions.remove(&third);
        assert!(written(&mut app).is_empty());
        act(&mut app, third, |action| *action = dodge);
        assert!(written(&mut app).is_empty());

        // A new region, and a new character, with everyone in mid-action.
        let changes: [fn(&mut Snapshot); 2] = [|s| s.region.x += 1, |s| s.owner.slot = 0];
        for change in changes {
            let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
            change(&mut snapshot);
            for action in snapshot.actions.values_mut() {
                action.kind = ActionKind::Staggered;
                action.seq = action.seq.wrapping_add(3);
            }
            assert!(written(&mut app).is_empty());
            assert_eq!(show(&mut app, OTHER, ActionKind::Flinch).len(), 1);
        }
    }

    #[test]
    fn no_one_is_heard_until_the_new_region_is_drawn() {
        let mut app = connected();
        let region = app.world().resource::<Snapshot>().region;
        let bundle = elnath_worldgen::generate(region).unwrap();
        app.insert_resource(Valley::new(&bundle.region));
        assert_eq!(show(&mut app, OTHER, ActionKind::Dodge).len(), 1);
        app.world_mut().resource_mut::<Snapshot>().region.x += 1;
        assert!(show(&mut app, OTHER, ActionKind::Dodge).is_empty());
        app.world_mut().resource_mut::<Valley>().id.x += 1;
        assert!(written(&mut app).is_empty());
        assert_eq!(show(&mut app, OTHER, ActionKind::Dodge).len(), 1);
    }

    #[test]
    fn departed_players_are_forgotten() {
        let mut heard = Heard::default();
        for slot in 0..50 {
            let actions = BTreeMap::from([(Who::Actor(slot), ActorAction::default())]);
            heard.last.extend(actions.clone());
            heard.keep(&actions);
            assert_eq!(heard.last, actions);
        }
        heard.keep(&BTreeMap::new());
        assert!(heard.last.is_empty());
    }

    #[test]
    fn a_blow_is_placed_by_distance_and_side() {
        let right = Vec3::X;
        let at = |x, z| placement(Vec3::new(x, 0., z), right);
        // At the player's side, and straight ahead or behind, both ears match.
        assert_eq!(at(0., 0.), Some((1., [1.; 2])));
        assert_eq!(at(0., -2.), Some((1., [1.; 2])));
        let (near, [left, full]) = at(4., 0.).unwrap();
        assert!(near < 1. && left < full && full == 1.);
        assert_eq!(at(-4., 0.), Some((near, [full, left])));
        let mut last = f32::INFINITY;
        for metres in 2..32 {
            let (gain, ears) = at(metres as f32, 0.).unwrap();
            assert!(gain > 0. && gain < last, "{metres} m");
            assert!(ears.iter().all(|ear| (0.0..=1.0).contains(ear)));
            last = gain;
        }
        assert!(last < 0.01);
        assert_eq!(at(BLOW_FAR_M, 0.), None);
        assert_eq!(at(f32::NAN, 0.), None);
    }

    #[test]
    fn others_are_placed_around_the_player_and_the_player_is_in_the_middle() {
        let mut app = connected();
        // The camera looks south, so east is on its left.
        app.world_mut().spawn((
            Chase {
                yaw: 0.,
                distance: 4.,
            },
            Transform::default().looking_to(Vec3::Z, Vec3::Y),
        ));
        let [x, y, z] = app.world().resource::<Snapshot>().me.0;
        let mut dodge_at = |who, east_mm| {
            let mut snapshot = app.world_mut().resource_mut::<Snapshot>();
            snapshot.poses.insert(who, PositionMm([x + east_mm, y, z]));
            show(&mut app, who, ActionKind::Dodge)
        };
        let near = dodge_at(OTHER, 4_000)[0];
        let far = dodge_at(OTHER, 16_000)[0];
        let west = dodge_at(OTHER, -4_000)[0];
        assert!(near.gain > 2. * far.gain && far.gain > 0.);
        assert!(near.ears[0] == 1. && near.ears[1] < 0.5);
        assert!(west.ears[1] == 1. && west.ears[0] < 0.5);
        assert!(dodge_at(OTHER, 40_000).is_empty());
        // The drawn player lags the server, but hears itself in place.
        let own = dodge_at(OWN, 9_000)[0];
        assert_eq!((own.own, own.gain, own.ears), (true, 1., [1.; 2]));
    }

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
