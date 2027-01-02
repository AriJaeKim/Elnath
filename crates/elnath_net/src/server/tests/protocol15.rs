//! What Protocol 15 added: [`ActorAction`] on player bodies and the plot sites of
//! a region. `tests/mastery_wire.rs` covers the harvest pressure.
use super::*;
use crate::{ZoneView, client, credentials_with_rules, join_local, leave, submit};
use bevy_ecs::change_detection::Tick;
use bevy_time::TimeUpdateStrategy;
use elnath_core::{PRIMITIVE_GUARD_STANCE, PRIMITIVE_LIGHT_STRIKE};
use elnath_sim::{
    ActionContact, ActionKind, StrikeWeight, combat::CombatActionState, fighter::SpiritPhase,
};

/// Enough for a join, or for the last change to reach every client.
const SETTLE: usize = 30;
const FIGHTER: usize = 1;
/// `borderland` has plot sites on both sides of the border.
const SITE_SEED: u64 = 42;

struct Net {
    server: App,
    clients: Vec<App>,
}

fn manual(mut app: App) -> App {
    app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
    app.finish();
    app.cleanup();
    app
}

impl Net {
    fn new(atlas: Atlas) -> Self {
        let players = atlas.actors();
        let server = manual(server(atlas, TEST_KEYS.0, TEST_KEYS.1, None));
        let mut net = Self {
            server,
            clients: Vec::new(),
        };
        for slot in 0..players {
            net.join(slot);
        }
        net.pump(SETTLE);
        net
    }

    fn join(&mut self, slot: usize) {
        let peer = 70 + slot as u64;
        let now = crate::unix_now();
        let token = SeatToken::issue(&TEST_KEYS.1, Some(slot as u16), peer, now, 3_600).unwrap();
        let address = SocketAddr::from(([127, 0, 0, 1], 4000));
        let rules = self.zone().atlas.rules_digest();
        let auth = credentials_with_rules(address, TEST_KEYS.0, &token, rules).unwrap();
        let mut app = manual(client());
        join_local(&mut app, &mut self.server, auth).unwrap();
        self.clients.push(app);
    }

    fn pump(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.server.update();
            for client in &mut self.clients {
                client.update();
            }
        }
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource()
    }

    /// The component of the fighter's body on the server.
    fn served(&self) -> ActorAction {
        let body = self.zone().seats[FIGHTER].body.unwrap().entity;
        *self.server.world().get::<ActorAction>(body).unwrap()
    }

    /// What the first client sees of the fighter, and when it last arrived.
    fn watched(&mut self) -> (ActorAction, Tick) {
        let world = self.clients[0].world_mut();
        let mut bodies = world.query::<(&Who, Ref<ActorAction>)>();
        let (_, action) = bodies
            .iter(world)
            .find(|(who, _)| **who == Who::Actor(FIGHTER as u16))
            .unwrap();
        (*action, action.last_changed())
    }
}

/// What the fighter does next to go through every posture and contact.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lesson {
    Strike,
    Flinch,
    Block,
    Dodge,
    Break,
    Stagger,
    Rest,
}

/// Presses for `lesson`, if now is the time. A guard is raised this long before
/// the blow, so that it is no longer a just guard.
fn press(lesson: Lesson, zone: &ZoneServer, tick: usize) -> Option<RegionIntent> {
    const GUARD_LEAD: u8 = 14;
    const LAST_DODGE: u8 = 45;
    const ARMS_LENGTH_MM: i32 = 1_000;
    let sim = zone.sim(FIGHTER).unwrap();
    // The spirit, as seen from the fighter. The first strike wakes it.
    let [dx, dz] = sim.training_spirit(FIGHTER).map_or([1, 0], |spirit| {
        let (to, from) = (spirit.body.position.0, sim.actor(FIGHTER).unwrap().0);
        [to[0] - from[0], to[2] - from[2]]
    });
    let skill = |skill| RegionIntent::UseSkill {
        skill,
        target: None,
        aim: [dx, dz].map(|d| d.clamp(-2_000, 2_000) as i16),
    };
    let free = sim.fighter(FIGHTER).unwrap().action == CombatActionState::Neutral
        && sim.dodge(FIGHTER).is_none();
    let phase = sim.training_spirit(FIGHTER).map(|spirit| spirit.phase);
    let telegraph = match phase {
        Some(SpiritPhase::Telegraph {
            remaining_ticks, ..
        }) => Some(remaining_ticks),
        _ => None,
    };
    let aside = RegionIntent::Dodge(if tick.is_multiple_of(2) {
        [0, 1_000]
    } else {
        [0, -1_000]
    });
    let stamina = sim.stamina(FIGHTER).unwrap().current();
    let spent = stamina < 2 * elnath_sim::combat::HEAVY_GUARD_STAMINA_COST;
    match lesson {
        Lesson::Strike if free && dx.abs().max(dz.abs()) > ARMS_LENGTH_MM => {
            let [x, z] = [dx, dz].map(|d| d.clamp(-50, 50) as i16);
            Some(RegionIntent::Move([x, 0, z]))
        }
        Lesson::Strike if free => Some(skill(PRIMITIVE_LIGHT_STRIKE)),
        Lesson::Block if free && telegraph == Some(GUARD_LEAD) => {
            Some(skill(PRIMITIVE_GUARD_STANCE))
        }
        Lesson::Dodge if free => Some(aside),
        // Too little stamina left to hold the guard against a blow.
        Lesson::Break if free && telegraph == Some(GUARD_LEAD) => {
            Some(skill(PRIMITIVE_GUARD_STANCE))
        }
        Lesson::Break if free && !spent && telegraph.is_none_or(|left| left > LAST_DODGE) => {
            Some(aside)
        }
        _ => None,
    }
}

#[test]
fn another_client_sees_each_change_of_a_fight_once() {
    let mut net = Net::new(land());
    assert_eq!(net.watched().0, ActorAction::default());
    let mut served = vec![net.served()];
    let mut watched = vec![net.watched()];
    let mut lesson = Lesson::Strike;
    let mut ticks = 0;
    while lesson != Lesson::Rest {
        assert!(ticks < 6_000, "stuck at {lesson:?}: {served:?}");
        if let Some(intent) = press(lesson, net.zone(), ticks) {
            submit(&mut net.clients[FIGHTER], intent, 1);
        }
        net.pump(1);
        ticks += 1;
        let now = net.served();
        if now != *served.last().unwrap() {
            served.push(now);
        }
        let seen = net.watched();
        if seen != *watched.last().unwrap() {
            watched.push(seen);
        }
        lesson = match (lesson, now.kind, now.contact) {
            (Lesson::Strike, ActionKind::Recovery, ActionContact::LandedLight) => Lesson::Flinch,
            (Lesson::Flinch, ActionKind::Flinch, ActionContact::Struck) => Lesson::Block,
            (Lesson::Block, ActionKind::Guard, ActionContact::Blocked) => Lesson::Dodge,
            (Lesson::Dodge, ActionKind::Dodge, _) => Lesson::Break,
            (Lesson::Break, ActionKind::GuardBroken, ActionContact::Struck) => Lesson::Stagger,
            (Lesson::Stagger, ActionKind::Staggered, ActionContact::Struck) => Lesson::Rest,
            (lesson, ..) => lesson,
        };
    }
    // Every change arrived, in order, and nothing was sent without one: a
    // resend would move the arrival tick and leave the value as it was.
    net.pump(SETTLE);
    let last = net.watched();
    if last != *watched.last().unwrap() {
        watched.push(last);
    }
    let arrived: Vec<_> = watched.iter().map(|(action, _)| *action).collect();
    assert_eq!(arrived, served);
    assert!(
        served.len() < ticks / 4,
        "{} changes in {ticks}",
        served.len()
    );
    let light = StrikeWeight::Light;
    for kind in [
        ActionKind::Neutral,
        ActionKind::Startup(light),
        ActionKind::Active(light),
        ActionKind::Recovery,
        ActionKind::Flinch,
        ActionKind::Guard,
        ActionKind::Dodge,
        ActionKind::GuardBroken,
        ActionKind::Staggered,
    ] {
        assert!(arrived.iter().any(|a| a.kind == kind), "{kind:?}");
    }
}

#[test]
fn a_steady_action_is_neither_written_nor_resent() {
    let mut net = Net::new(land());
    let body = net.zone().seats[FIGHTER].body.unwrap().entity;
    let written = |net: &Net| {
        let body = net.server.world().entity(body);
        body.get_change_ticks::<ActorAction>().unwrap().changed
    };
    let before = (written(&net), net.watched());
    // Walking moves the body, whose pose is sent, and not its action.
    let pose = |net: &mut Net| ZoneView::read(&mut net.clients[0]).poses[&Who::Actor(1)];
    let from = pose(&mut net);
    submit(
        &mut net.clients[FIGHTER],
        RegionIntent::Move([-75, 0, 0]),
        20,
    );
    net.pump(elnath_core::TICKS_PER_SECOND as usize);
    assert_ne!(pose(&mut net), from);
    assert_eq!((written(&net), net.watched()), before);
}

#[test]
fn residents_and_wildlife_have_no_action() {
    let mut net = Net::new(Atlas::new(8, 2, village::village).unwrap());
    let (region, at) = net.zone().atlas.whereabouts(0).unwrap();
    let world = net.server.world_mut();
    world.resource_scope(|world, mut zone: Mut<ZoneServer>| {
        zone.cells.spawn(world, Who::Wildlife(3), region, at);
    });
    net.pump(SETTLE);
    let view = ZoneView::read(&mut net.clients[0]);
    let who: Vec<_> = view.poses.keys().copied().collect();
    assert!(who.contains(&Who::Wildlife(3)), "{who:?}");
    assert!(who.iter().any(|who| matches!(who, Who::Resident(_))));
    let fighters: Vec<_> = view.actions.keys().copied().collect();
    assert_eq!(fighters, [Who::Actor(0), Who::Actor(1)]);
    // The digest of what is shared does not know of actions.
    let silent = ZoneView {
        actions: BTreeMap::new(),
        ..view.clone()
    };
    assert_eq!(view.digest().unwrap(), silent.digest().unwrap());
}

/// Generated land on which players start beside the eastern border.
fn borderland(id: RegionId) -> Result<WorldBundle, &'static str> {
    let mut region = elnath_worldgen::generate(id)
        .map_err(|_| "no terrain")?
        .region;
    region.settlement.buildings.clear();
    let width = i32::from(region.side - 1) * region.spacing_mm as i32;
    region.settlement.centre = PositionMm([width - 2_000, 0, width / 2]);
    WorldBundle::new(region).map_err(|_| "invalid land")
}

fn sites(net: &Net) -> Vec<PlotSiteView> {
    let zone = net.zone();
    let (region, _) = zone.atlas.whereabouts(0).unwrap();
    let sim = zone.atlas.region(region).unwrap();
    let derived = sim.plot_sites().into_iter();
    derived
        .map(|(_, PositionMm([x, _, z]), flow, _)| PlotSiteView {
            xz_mm: [x, z],
            flow,
        })
        .collect()
}

fn told(net: &mut Net, client: usize) -> Vec<PlotSiteView> {
    let owner = ZoneView::read(&mut net.clients[client]).owner;
    owner.unwrap().plot_sites
}

#[test]
fn plot_sites_are_those_of_the_region_on_join_crossing_and_reconnect() {
    let mut atlas = Atlas::new(SITE_SEED, 1, borderland).unwrap();
    atlas.enable_living();
    let mut net = Net::new(atlas);
    let home = sites(&net);
    assert!(!home.is_empty());
    assert_eq!(told(&mut net, 0), home);

    for _ in 0..200 {
        if net.zone().atlas.whereabouts(0).unwrap().0 != [0, 0] {
            break;
        }
        submit(&mut net.clients[0], RegionIntent::Move([75, 0, 0]), 1);
        net.pump(1);
    }
    assert_eq!(net.zone().atlas.whereabouts(0).unwrap().0, [1, 0]);
    net.pump(SETTLE);
    let away = sites(&net);
    assert!(!away.is_empty());
    assert_ne!(away, home);
    assert_eq!(told(&mut net, 0), away);

    leave(&mut net.clients[0]);
    net.pump(SETTLE);
    assert!(!net.zone().connected(0));
    net.clients.clear();
    net.join(0);
    net.pump(SETTLE);
    assert_eq!(told(&mut net, 0), away);
    assert_eq!(net.zone().plot_sites.builds, 2, "one for each region");
}

#[test]
fn a_stationary_owner_is_never_sent_its_region_again() {
    const TICKS: usize = 600;
    let mut atlas = Atlas::new(42, 2, elnath_worldgen::generate).unwrap();
    atlas.enable_living();
    let (_app, mut zone) = zone_of(atlas);
    let mut sites = PlotSites::default();
    let mut seats = [Seat::default(), Seat::default()];
    let mut full = 0;
    for _ in 0..TICKS {
        zone.step();
        for (slot, seat) in seats.iter_mut().enumerate() {
            let at = zone.atlas.whereabouts(slot).unwrap();
            let sim = zone.atlas.region(at.0).unwrap();
            let public = (&[][..], &sim.region_board(), &mut sites);
            match seat.update_owner(&zone.atlas, sim, slot, at, public, REVISION) {
                Some(OwnerUpdate::Full(state)) => {
                    assert!(!state.plot_sites.is_empty());
                    assert_eq!(state.plot_sites, sim.plot_site_views());
                    full += 1;
                }
                Some(OwnerUpdate::LedgerDelta(delta)) => {
                    assert_eq!(delta.dirty & ledger_dirty::REGION, 0);
                    assert_eq!(delta.plot_sites, None);
                }
                _ => {}
            }
        }
    }
    assert_eq!(full, 2);
    assert_eq!(sites.builds, 1);
}

#[test]
fn no_sites_are_kept_for_a_world_without_the_living_rules() {
    let mut atlas = Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
    let mut sites = PlotSites::default();
    assert!(sites.of([0, 0], atlas.region([0, 0]).unwrap()).is_empty());
    assert_eq!(sites.builds, 0);
    atlas.enable_living();
    assert!(!sites.of([0, 0], atlas.region([0, 0]).unwrap()).is_empty());
    assert_eq!(sites.builds, 1);
}

#[test]
fn the_site_cache_drops_the_region_read_longest_ago() {
    const VISITED: i32 = MAX_CACHED_PLOT_SITE_REGIONS as i32 + 8;
    // Two lands stand in for many: the cache only sees the coordinate.
    let worlds = [SITE_SEED, SITE_SEED + 1].map(|seed| {
        let mut atlas = Atlas::new(seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        atlas
    });
    let land = |x: i32| worlds[x as usize % 2].region([0, 0]).unwrap();
    let derived = [0, 1].map(|x| land(x).plot_site_views());
    assert!(!derived[0].is_empty());
    assert_ne!(derived[0], derived[1]);
    let expected = |x: i32| &derived[x as usize % 2][..];

    let mut sites = PlotSites::default();
    for x in 0..VISITED {
        assert_eq!(sites.of([x, 0], land(x)), expected(x));
        // Read again each time, the first region is never the oldest.
        assert_eq!(sites.of([0, 0], land(0)), expected(0));
        assert!(sites.regions.len() <= MAX_CACHED_PLOT_SITE_REGIONS);
    }
    assert_eq!(sites.regions.len(), MAX_CACHED_PLOT_SITE_REGIONS);
    assert_eq!(sites.builds, VISITED as usize);
    let kept: Vec<_> = sites.regions.keys().map(|at| at[0]).collect();
    let newest = VISITED - MAX_CACHED_PLOT_SITE_REGIONS as i32 + 1..VISITED;
    assert_eq!(kept, std::iter::once(0).chain(newest).collect::<Vec<_>>());

    // A dropped region derives the same sites. A kept one is not derived again.
    for _ in 0..2 {
        assert_eq!(sites.of([1, 0], land(1)), expected(1));
        assert_eq!(sites.builds, VISITED as usize + 1);
        assert_eq!(sites.regions.len(), MAX_CACHED_PLOT_SITE_REGIONS);
    }
}

/// How long the first owner in a region holds up publication. Run by hand.
#[test]
#[ignore = "measures"]
fn first_site_read_cost() {
    for seed in 0..8 {
        let mut atlas = Atlas::new(seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        let sim = atlas.region([0, 0]).unwrap();
        let mut sites = PlotSites::default();
        let start = std::time::Instant::now();
        let found = sites.of([0, 0], sim).len();
        let first = start.elapsed();
        let start = std::time::Instant::now();
        std::hint::black_box(sites.of([0, 0], sim));
        println!(
            "seed {seed}: {found} sites, first {first:?}, then {:?}",
            start.elapsed()
        );
    }
}
