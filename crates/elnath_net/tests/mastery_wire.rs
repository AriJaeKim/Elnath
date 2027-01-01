//! The living-world views on the wire, and how a save from before them opens.
//!
//! Postcard is positional: a field that is skipped, or a type that only
//! round-trips through JSON, breaks everything after it.
mod common;

use bevy_app::{App, AppExit};
use bevy_replicon::postcard;
use common::{HOME, KEY, SEATS, manual, seat_file, token};
use elnath_core::{
    CLASS_ARTISAN, DISCIPLINE_SMITHING, Disciplines, ItemKind, PositionMm, RECIPE_BLADE,
    RulesRegistry,
    agronomy::{Cultivar, TeaPlot},
    chronicle::{BroadsheetIssue, BroadsheetTemplate, EditionKind, HeadlineEntry, HeadlineList},
    craft_session::{self, SessionStatus},
    notice::{NoticeAuthor, NoticeCard, NoticeKind},
    skill_forge::{Catalyst, Delivery, FollowUp, Footwork, Trigger},
    specialization::{ActivityLock, CharacterSpecialization},
};
use elnath_net::*;
use elnath_sim::{
    arc::{ArcOutcome, ArcPhase},
    combat::CombatActionState,
    ecology::{HarvestPressure, RegionEcology},
    pve::WildlifeState,
    *,
};
use elnath_worldgen::{BiomeKind, generate};
use serde::{Serialize, de::DeserializeOwned};
use std::{fs, path::Path};

fn wire(value: &impl Serialize) -> Vec<u8> {
    let mut buffer = [0; 4096];
    postcard::to_slice(value, &mut buffer).unwrap().to_vec()
}

/// The value alone, and with a neighbour that any stray byte would shift.
fn assert_round_trip<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let bytes = wire(value);
    let (back, rest) = postcard::take_from_bytes::<T>(&bytes).unwrap();
    assert_eq!((&back, rest), (value, &[][..]));
    let (back, after): (T, u32) = postcard::from_bytes(&wire(&(value, 0xDEAD_BEEF_u32))).unwrap();
    assert_eq!((&back, after), (value, 0xDEAD_BEEF));
}

/// Every option present, every list filled and every number off its default.
fn mastery() -> OwnerMastery {
    let reg = RulesRegistry::builtin();
    let mut disciplines = Disciplines::default();
    disciplines.practise(DISCIPLINE_SMITHING, 4, reg).unwrap();
    let mut specialization = CharacterSpecialization::default();
    specialization
        .class_progress
        .switch_tier1(CLASS_ARTISAN, &disciplines, ActivityLock::None, reg)
        .unwrap();
    specialization
        .focus
        .set_slot(0, Some(DISCIPLINE_SMITHING), ActivityLock::None, reg)
        .unwrap();
    let slot = TechniqueSlotSummary {
        delivery: Delivery::Thrust,
        footwork: Footwork::Planted,
        trigger: Trigger::Immediate,
        catalyst: Catalyst::None,
        follow_up: FollowUp::None,
        scroll_digest: [0xA5; 32],
    };
    OwnerMastery {
        progression: ProgressionView { specialization },
        mastery: MasteryView {
            active_recipe: Some(RECIPE_BLADE),
            temp_dc: -12_345,
            elapsed_ticks: 9_001,
            impurity_bp: 4_000,
            catalyst: craft_session::Catalyst::None,
            status: Some(SessionStatus::Active),
            work_progress_bp: 6_250,
            quality_preview: Some(88),
            purity_preview: Some(92),
            window: 2,
        },
        fighter: FighterView {
            hp: 850,
            max_hp: 1_200,
            poise_damage: 17,
            poise_threshold: 300,
            action: CombatActionState::Guard {
                facing: [-1_000, 7],
                guard_ticks: 4,
            },
            cooldown_ticks: 33,
            pvp_opted_in: true,
            duel_id: Some(1 << 40),
            in_sanctuary: true,
        },
        belt: TechniqueBeltView {
            slots: [Some(slot), None, None, Some(slot)],
        },
    }
}

fn board() -> RegionBoard {
    let notice = NoticeCard {
        id: 1,
        kind: NoticeKind::Commission,
        author: NoticeAuthor::Player(0),
        item: ItemKind::Pot,
        quantity: 2,
        min_quality: 50,
        price_coins: 120,
        region_id: HOME,
        origin_biome: None,
        posted_day: 3,
        expiry_day: 6,
    };
    let headline = HeadlineEntry {
        template: BroadsheetTemplate::CraftMasterwork,
        subject: 0,
        secondary: 1,
        value: 85,
        salience: 720,
    };
    RegionBoard {
        living_rev: LIVING_REV,
        wilds: WildsView {
            ecology: Some(RegionEcology::at_carrying_capacity(
                BiomeKind::MeadowValley,
                3,
            )),
            wildlife: vec![
                WildlifeView {
                    slot: 0,
                    state: WildlifeState::Alert,
                    threat_level: 3_500,
                    target_actor: Some(300),
                    alarm_active: false,
                },
                WildlifeView {
                    slot: 7,
                    state: WildlifeState::Recover,
                    threat_level: 0,
                    target_actor: None,
                    alarm_active: true,
                },
            ],
            pressure: HarvestPressure {
                flora_bp: 500,
                prey_bp: 0,
                predator_bp: 0,
            },
        },
        plots: PlotsView {
            plots: vec![(5, TeaPlot::new(Cultivar::Yabukita, 3))],
            owners: vec![(5, 0)],
        },
        civics: CivicsView {
            notices: vec![notice],
            latest_broadsheet: Some(BroadsheetIssue {
                issue: 1,
                day: 3,
                region: [HOME.x, HOME.z],
                edition: EditionKind::Daily,
                headlines: HeadlineList::from_slice(&[headline]).unwrap(),
            }),
            arc_phase: Some(ArcPhase::Ten),
            arc_outcome: Some(ArcOutcome::GentlyConcluded),
            arc_discovered_clues: 0b101,
        },
        duels: DuelsView {
            offers: vec![DuelOfferRecord {
                duel_id: 2,
                challenger: 0,
                opponent: 1,
                expires_tick: 1 << 33,
            }],
            active: vec![ActiveDuel {
                duel_id: 1,
                challenger: 2,
                opponent: 3,
                started_tick: 900,
            }],
        },
    }
}

fn sites() -> Vec<PlotSiteView> {
    let site = |x, z, flow| PlotSiteView {
        xz_mm: [x, z],
        flow,
    };
    vec![site(20_250, 99_750, 84), site(31_500, 7_000, 300)]
}

const NEXT_DOOR: RegionId = RegionId {
    x: HOME.x + 1,
    ..HOME
};

/// A new owner in a new world.
fn owner_state() -> OwnerState {
    let atlas = common::hamlet(1);
    let sim = atlas.region([0, 0]).unwrap();
    OwnerState {
        slot: 0,
        body: sim.actor_body(0).unwrap(),
        seq: 1,
        remaining: 2,
        region: Some(HOME),
        inventory: Default::default(),
        expedition: atlas.expedition_pack(0),
        skills: Default::default(),
        disciplines: Default::default(),
        boosts: Default::default(),
        commissions: vec![sim.commission(0)],
        material: ItemKind::Clay,
        work_ticks: [180, 240],
        met: vec![1],
        task: None,
        rejected: None,
        mastery: OwnerMastery::default(),
        board: RegionBoard::default(),
        world_id: WorldInstanceId::from_bytes([0xA5; 16]),
        world_generation: 7,
        plot_sites: sites(),
        help: None,
    }
}

fn delta(state: &OwnerState, dirty: u16) -> OwnerLedgerDelta {
    OwnerLedgerDelta {
        dirty,
        ack: OwnerTickAck::new(9, state.seq, state.remaining, state.body, None, None, 0),
        region: Some(Some(NEXT_DOOR)),
        inventory: None,
        expedition: None,
        skills: None,
        disciplines: None,
        boosts: None,
        commissions: None,
        material: None,
        work_ticks: None,
        met: None,
        task: None,
        rejected: None,
        help: None,
        mastery: Some(mastery()),
        board: Some(board()),
        plot_sites: Some(vec![]),
    }
}

#[test]
fn owner_mastery_and_region_board_round_trip_through_postcard() {
    assert_round_trip(&OwnerMastery::default());
    assert_round_trip(&mastery());
    assert_round_trip(&RegionBoard::default());
    assert_round_trip(&board());
    for action in [
        CombatActionState::Neutral,
        CombatActionState::Startup,
        CombatActionState::Active,
        CombatActionState::Recovery { punishable: true },
        CombatActionState::Dodge { offset: 21 },
        CombatActionState::GuardBroken { remaining_ticks: 9 },
        CombatActionState::Staggered { remaining_ticks: 8 },
    ] {
        let mut mastery = mastery();
        mastery.fighter.action = action;
        assert_round_trip(&mastery);
    }

    // `help` is a trailer that is left out when empty, so the state is only ever
    // the whole of a message and is read as one here, not beside a neighbour.
    let alone = |state: &OwnerState| {
        assert_eq!(
            &postcard::from_bytes::<OwnerState>(&wire(state)).unwrap(),
            state
        );
    };
    let mut state = OwnerState {
        mastery: mastery(),
        board: board(),
        ..owner_state()
    };
    alone(&state);
    state.help = Some(HelpReply {
        resident: 2,
        line: HelpLine::NewsHelp(1),
    });
    alone(&state);
}

#[test]
fn owner_ledger_delta_round_trips_and_applies_only_its_dirty_fields() {
    use ledger_dirty::{BOARD, MASTERY, REGION};
    let before = owner_state();
    for dirty in [0, MASTERY, BOARD, MASTERY | BOARD, REGION] {
        let sent = delta(&before, dirty);
        assert_round_trip(&sent);
        let received: OwnerLedgerDelta = postcard::from_bytes(&wire(&sent)).unwrap();
        let mut state = before.clone();
        received.apply_ledger(&mut state);
        let mut expected = before.clone();
        if dirty & MASTERY != 0 {
            expected.mastery = mastery();
        }
        if dirty & BOARD != 0 {
            expected.board = board();
        }
        if dirty & REGION != 0 {
            expected.region = Some(NEXT_DOOR);
            expected.plot_sites.clear();
        }
        assert_eq!(state, expected, "dirty {dirty:#06x}");
    }
}

#[test]
fn a_region_and_its_plot_sites_apply_together_or_not_at_all() {
    let before = owner_state();
    let whole = delta(&before, ledger_dirty::REGION);
    let mut no_sites = whole.clone();
    no_sites.plot_sites = None;
    let mut no_region = whole;
    no_region.region = None;
    for half in [no_sites, no_region] {
        let mut state = before.clone();
        half.apply_ledger(&mut state);
        assert_eq!(state, before);
    }
}

#[test]
fn more_plot_sites_than_a_region_can_have_are_refused() {
    let listed = |count| vec![sites()[0]; count];
    let state = |count| OwnerState {
        plot_sites: listed(count),
        ..owner_state()
    };
    let crossing = |count| OwnerLedgerDelta {
        plot_sites: Some(listed(count)),
        ..delta(&owner_state(), ledger_dirty::REGION)
    };
    let full = (state(MAX_REGION_PLOTS), crossing(MAX_REGION_PLOTS));
    assert_eq!(postcard::from_bytes(&wire(&full.0)), Ok(full.0));
    assert_eq!(postcard::from_bytes(&wire(&full.1)), Ok(full.1));
    for count in [MAX_REGION_PLOTS + 1, 64] {
        assert!(postcard::from_bytes::<OwnerState>(&wire(&state(count))).is_err());
        assert!(postcard::from_bytes::<OwnerLedgerDelta>(&wire(&crossing(count))).is_err());
    }
    let long = serde_json::to_string(&crossing(MAX_REGION_PLOTS + 1)).unwrap();
    let error = serde_json::from_str::<OwnerLedgerDelta>(&long).unwrap_err();
    assert!(error.to_string().contains("at most 4 entries"), "{error}");
}

#[test]
fn harvest_pressure_above_the_whole_stock_is_refused() {
    use elnath_sim::ecology::CAPACITY_BP;
    let over = |bp| {
        let mut board = board();
        board.wilds.pressure.flora_bp = bp;
        let mut sent = delta(&owner_state(), ledger_dirty::BOARD);
        sent.board = Some(board.clone());
        let state = OwnerState {
            board,
            ..owner_state()
        };
        (wire(&state), wire(&sent))
    };
    let (state, sent) = over(CAPACITY_BP);
    assert!(postcard::from_bytes::<OwnerState>(&state).is_ok());
    assert!(postcard::from_bytes::<OwnerLedgerDelta>(&sent).is_ok());
    for bp in [CAPACITY_BP + 1, u16::MAX] {
        let (state, sent) = over(bp);
        assert!(postcard::from_bytes::<OwnerState>(&state).is_err());
        assert!(postcard::from_bytes::<OwnerLedgerDelta>(&sent).is_err());
    }
}

#[test]
fn wildlife_is_a_third_kind_of_body_and_leaves_the_other_two_as_they_were() {
    let pose = Pose(PositionMm([-1, 900, 127_999]), [-3, 70_000]);
    for (who, bytes) in [
        (Who::Actor(5), [0, 5]),
        (Who::Resident(5), [1, 5]),
        (Who::Wildlife(5), [2, 5]),
    ] {
        assert_eq!(wire(&who), bytes);
        assert_round_trip(&(who, pose));
    }
    assert_round_trip(&Who::Wildlife(u16::MAX));
}

/// Serve `atlas` for a while to one player, who walks and works, then quit.
fn play_and_save(atlas: Atlas, save: ZoneSave) {
    let mut server: App = server(atlas, KEY, SEATS, None);
    enable_zone_saves(&mut server, save);
    let mut server = manual(server);
    let mut client = manual(client());
    join_local(&mut client, &mut server, token(1, 1)).unwrap();
    for frame in 0..90 {
        match frame {
            20 => drop(submit(&mut client, RegionIntent::Move([75, 0, 0]), 20)),
            50 => drop(submit(&mut client, RegionIntent::Gather, 20)),
            _ => {}
        }
        client.update();
        server.update();
    }
    assert_eq!(ZoneView::read(&mut client).owner.unwrap().seq, 2);
    server.world_mut().write_message(AppExit::Success);
    server.update();
}

/// The payload of `["<64 hex digits>",<payload>]`.
fn payload(path: &Path) -> String {
    let saved = fs::read_to_string(path).unwrap();
    saved[68..saved.len() - 1].to_string()
}

/// The seat numbers that go with the atlas now at `path`.
fn seats(path: &Path) -> serde_json::Value {
    let atlas = blake3::hash(&fs::read(path).unwrap()).to_hex();
    let bytes = fs::read(seat_file(path)).unwrap();
    let file: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let newest = &file[1]["checkpoints"][0];
    assert_eq!(newest["atlas"], atlas.as_str());
    newest["seats"].clone()
}

#[test]
fn legacy_zone_save_opens_and_gains_living_rev_once() {
    const SEED: u64 = 8;
    let dir = std::env::temp_dir().join(format!("elnath-living-rev-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("zone");

    // A server from before the living world: its atlas never opted in.
    let legacy = Atlas::new(SEED, 2, generate).unwrap();
    let (opened, save) = load_zone(&path, SEED, 2).unwrap();
    assert_eq!((legacy.living_rev(), opened.living_rev()), (0, LIVING_REV));
    play_and_save(legacy, save);
    let old = payload(&path);
    let old_seats = seats(&path);
    assert_eq!(old_seats[0]["seq"], 2);
    assert!(!old.contains("living"), "{old}");

    // Both loaders take it, and neither writes anything by itself.
    let solo = load_atlas(Some(&path), SEED, 2).unwrap();
    let (zone, save) = load_zone(&path, SEED, 2).unwrap();
    assert_eq!(
        (solo.living_rev(), zone.living_rev()),
        (LIVING_REV, LIVING_REV)
    );
    assert_eq!(solo.save().unwrap(), zone.save().unwrap());
    assert_eq!(payload(&path), old);
    let opted_in = zone.save().unwrap();

    // Only the revision was added.
    let mut idle = manual(server(zone, KEY, SEATS, None));
    enable_zone_saves(&mut idle, save);
    idle.world_mut().write_message(AppExit::Success);
    idle.update();
    let written = payload(&path);
    assert_eq!(written.matches("\"living_rev\"").count(), 1);
    assert_eq!(fs::read(&path).unwrap(), opted_in);
    let expected = format!("{},\"living_rev\":1}}", old.strip_suffix('}').unwrap());
    assert_eq!(written, expected);

    // Opening it again changes nothing, and the seat's numbers came along.
    let (again, save) = load_zone(&path, SEED, 2).unwrap();
    assert_eq!(again.living_rev(), LIVING_REV);
    assert_eq!(again.save().unwrap(), opted_in);
    let mut idle = manual(server(again, KEY, SEATS, None));
    enable_zone_saves(&mut idle, save);
    idle.world_mut().write_message(AppExit::Success);
    idle.update();
    assert_eq!(fs::read(&path).unwrap(), opted_in);
    assert_eq!(seats(&path), old_seats);

    fs::remove_dir_all(&dir).unwrap();
}
