//! Acceptance suite for Live-Wiring Slice 3B:
//! Story Arcs, Kawaraban Broadsheets, Noticeboard & Omiyage.
#[path = "support/village.rs"]
#[allow(dead_code)]
mod village;

use elnath_core::chronicle::{BroadsheetTemplate, EditionKind, OriginBiome};
use elnath_core::notice::NoticeKind;
use elnath_sim::arc::{ArcOutcome, ArcPhase, ClueId, ResolutionPath};
use elnath_sim::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use village::village;

const HOME: RegionCoord = [0, 0];
const EAST: RegionCoord = [1, 0];
const STRIDE: i16 = MM_PER_TICK as i16;

fn reseal_raw(payload_json: String) -> Vec<u8> {
    let raw = serde_json::value::RawValue::from_string(payload_json).unwrap();
    seal(&raw, 0).unwrap().1
}

fn unseal_payload(bytes: &[u8]) -> &str {
    let s = std::str::from_utf8(bytes).unwrap();
    &s[68..s.len() - 1]
}

/// Find a seed that has a storm transitioning out of storm within `max_days`
/// so both `StormShelter` and `ShortageStarted` fire organically.
fn stormy_seed(max_days: u64) -> u64 {
    (0..128u64)
        .find(|&seed| {
            let mut saw_storm = false;
            for sec in 0..(max_days * DAY_SECONDS) {
                let w = WorldClock::at_second(seed, sec).weather;
                if w == Weather::Storm {
                    saw_storm = true;
                } else if saw_storm {
                    return true;
                }
            }
            false
        })
        .expect("a seed with a storm within max_days")
}

/// Walk `actors` simultaneously until every listed actor is within gift reach
/// (with clear sight) of Resident 0.
fn walk_actors_to_resident0(sim: &mut Simulation, actors: &[usize]) {
    let max_actor = actors.iter().copied().max().unwrap_or(0);
    let resident_id = sim.residents()[0].profile.id;
    for _ in 0..4_000 {
        let ready = actors
            .iter()
            .all(|&actor| sim.check(actor, RegionIntent::Greet(resident_id)).is_ok());
        if ready {
            return;
        }
        let target = sim.residents()[0].position().0;
        let mut inputs = vec![RegionIntent::Move([0; 3]); max_actor + 1];
        for &actor in actors {
            let pos = sim.actor(actor).unwrap().0;
            let dx = target[0] - pos[0];
            let dz = target[2] - pos[2];
            let step_x = dx.clamp(-i32::from(STRIDE / 2), i32::from(STRIDE / 2)) as i16;
            let step_z = dz.clamp(-i32::from(STRIDE / 2), i32::from(STRIDE / 2)) as i16;
            inputs[actor] = RegionIntent::Move([step_x, 0, step_z]);
        }
        sim.step(&inputs).unwrap();
    }
    panic!("actors {actors:?} failed to reach resident 0");
}

/// Walk actor 0 east across the border of `HOME`, detouring around cottages.
fn walk_east_across_border(atlas: &mut Atlas) -> Crossing {
    let mut stuck = 0u32;
    let mut detour = 0u32;
    let mut side = STRIDE;
    for _ in 0..8_000 {
        let before = atlas.world_position(0).unwrap();
        let delta = if detour > 0 {
            detour -= 1;
            [0, 0, side]
        } else {
            [STRIDE, 0, 0]
        };
        if let Some(crossing) = atlas
            .step(&[RegionIntent::Move(delta)])
            .unwrap()
            .into_iter()
            .find(|c| c.to == EAST && c.outcome.is_ok())
        {
            return crossing;
        }
        let after = atlas.world_position(0).unwrap();
        if after[0] == before[0] && detour == 0 {
            stuck += 1;
            if stuck == 20 {
                stuck = 0;
                detour = 90;
                side = -side;
            }
        } else {
            stuck = 0;
        }
    }
    panic!("actor 0 failed to cross from HOME to EAST");
}

/// Gather one raw material for `actor` in place.
fn gather_one(sim: &mut Simulation, actor: usize) {
    let ticks = sim.task_ticks(actor, Task::Gather).unwrap();
    let mut inputs = vec![RegionIntent::Move([0; 3]); actor + 1];
    inputs[actor] = RegionIntent::Gather;
    for _ in 0..ticks {
        sim.step(&inputs).unwrap();
    }
}

/// Parse Fluent message keys and their `{ $var }` placeholder sets from one `.ftl` file.
fn parse_ftl_keys_and_placeholders(path: &Path) -> BTreeMap<String, BTreeSet<String>> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let mut map = BTreeMap::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        let key = key.trim().to_string();
        let mut vars = BTreeSet::new();
        let bytes = value.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'$' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || bytes[end] == b'_'
                        || bytes[end] == b'-')
                {
                    end += 1;
                }
                if end > start {
                    vars.insert(value[start..end].to_string());
                }
                i = end;
            } else {
                i += 1;
            }
        }
        assert!(
            map.insert(key.clone(), vars).is_none(),
            "duplicate key {key} in {path:?}"
        );
    }
    map
}

#[test]
fn rev_0_worlds_publish_nothing() {
    let seed = stormy_seed(2);
    let bundle = village(RegionId { seed, x: 0, z: 0 }).unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    assert_eq!(sim.living_rev(), 0);

    // Every civics intent returns NOT_YET_IMPLEMENTED at rev 0.
    for intent in [
        RegionIntent::InvestigateClue { clue: ClueId(1) },
        RegionIntent::ResolveArc {
            path: ResolutionPath::SharedTea,
        },
        RegionIntent::PostNotice {
            kind: NoticeKind::TeaGathering,
            wanted: ItemKind::WayfarerRation,
            quantity: 0,
            min_quality: 0,
        },
    ] {
        assert_eq!(sim.check(0, intent), Err(NOT_YET_IMPLEMENTED));
        assert_eq!(sim.step(&[intent]), Err(NOT_YET_IMPLEMENTED));
    }

    // Step across 2 full stormy days at rev 0.
    for _ in 0..(2 * DAY_TICKS) {
        sim.step(&[]).unwrap();
    }

    assert_eq!(sim.living_rev(), 0);
    assert!(sim.living().is_empty());
    assert!(sim.living().civics.is_empty());
    assert!(sim.living().civics.broadsheets.is_empty());
    assert!(sim.living().civics.notices.is_empty());
    assert!(sim.living().civics.arc.is_idle());
    assert!(sim.living().civics.events_today.is_empty());
    assert!(sim.living().civics.omiyage.is_empty());

    // Zero bytes persisted for living/civics in rev-0 saves.
    let saved = String::from_utf8(sim.save().unwrap()).unwrap();
    for forbidden in ["\"living\"", "\"civics\"", "\"broadsheets\"", "\"omiyage\""] {
        assert!(
            !saved.contains(forbidden),
            "rev-0 save unexpectedly contained {forbidden}"
        );
    }
}

#[test]
fn same_day_gives_the_same_issue_after_restart() {
    let seed = stormy_seed(1);
    let bundle = village(RegionId { seed, x: 0, z: 0 }).unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Advance partway through day 0 until at least one civic event is buffered,
    // plus resolve the story arc peacefully so multiple headline candidates exist.
    for clue in [ClueId(1), ClueId(2), ClueId(3)] {
        sim.step(&[RegionIntent::InvestigateClue { clue }]).unwrap();
    }
    sim.step(&[RegionIntent::ResolveArc {
        path: ResolutionPath::Dialogue,
    }])
    .unwrap();
    let midpoint = DAY_TICKS / 2;
    while sim.tick() < midpoint {
        sim.step(&[]).unwrap();
    }
    assert!(!sim.living().civics.events_today.is_empty());
    assert!(sim.living().civics.broadsheets.is_empty());

    // Persist mid-day and restore into a brand new Simulation instance.
    let mid_day_save = sim.save().unwrap();
    let mut restarted = Simulation::restore(&bundle, &mid_day_save).unwrap();
    assert_eq!(
        restarted.living().civics.events_today,
        sim.living().civics.events_today
    );

    // Step both through midnight (day 1) and verify exact issue and digest parity.
    for _ in midpoint..=DAY_TICKS {
        sim.step(&[]).unwrap();
        restarted.step(&[]).unwrap();
    }

    assert_eq!(sim.living().civics.broadsheets.len(), 1);
    assert!(sim.living().civics.events_today.is_empty());
    assert_eq!(
        sim.living().civics.broadsheets,
        restarted.living().civics.broadsheets
    );
    assert_eq!(sim.digest().unwrap(), restarted.digest().unwrap());
}

#[test]
fn active_and_dormant_regions_publish_identical_archives() {
    let seed = stormy_seed(3);
    let mut atlas = Atlas::new(seed, 1, village).unwrap();
    // Advance one second so HOME is saved as a delta, then opt HOME into living_rev = 1.
    for _ in 0..TICKS_PER_SECOND {
        atlas.step(&[]).unwrap();
    }
    atlas.enable_living();
    assert_eq!(atlas.region(HOME).unwrap().living_rev(), LIVING_REV);

    // Walk actor 0 east across the border so HOME becomes dormant.
    let _crossing = walk_east_across_border(&mut atlas);
    let left_at = atlas.tick();
    assert_eq!(
        atlas.status(HOME),
        Some(RegionStatus::Dormant { since: left_at })
    );

    // Clone HOME's exact state at `left_at` into an active day-by-day Simulation.
    let home_bundle = village(RegionId { seed, x: 0, z: 0 }).unwrap();
    let home_snapshot = atlas.region(HOME).unwrap().save().unwrap();
    let mut active = Simulation::restore(&home_bundle, &home_snapshot).unwrap();
    assert_eq!(active.tick(), left_at);

    // Idle in EAST for 3 full days while HOME stays dormant, then step back into HOME
    // (triggering Atlas::cross -> Simulation::fast_forward).
    let dormant_ticks = 3 * DAY_TICKS;
    for _ in 0..dormant_ticks {
        atlas.step(&[]).unwrap();
    }
    assert_eq!(
        atlas.status(HOME),
        Some(RegionStatus::Dormant { since: left_at })
    );

    let returned = atlas.step(&[RegionIntent::Move([-STRIDE, 0, 0])]).unwrap();
    assert!(
        returned.iter().any(|c| c.to == HOME && c.outcome.is_ok()),
        "actor should return from EAST to HOME"
    );
    let end_tick = atlas.tick();
    assert_eq!(atlas.status(HOME), Some(RegionStatus::Active));

    // Step the active copy tick-by-tick over the exact same interval.
    while active.tick() < end_tick {
        active.step(&[]).unwrap();
    }

    let dormant_civics = &atlas.region(HOME).unwrap().living().civics;
    let active_civics = &active.living().civics;

    assert!(
        !active_civics.broadsheets.is_empty(),
        "expected published broadsheets across stormy days"
    );
    assert_eq!(dormant_civics.broadsheets, active_civics.broadsheets);
    assert_eq!(dormant_civics.arc, active_civics.arc);
    assert_eq!(dormant_civics.events_today, active_civics.events_today);
}

#[test]
fn notice_reward_is_paid_exactly_once() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 3).unwrap();
    sim.enable_living();

    // Fund Actor 0 (poster) with 500 coins.
    sim.deposit_market_coins(MarketParticipant::Actor(0), 500)
        .unwrap();

    // Actor 0 posts a Commission notice requesting 1 Reed (min quality 0).
    sim.step(&[RegionIntent::PostNotice {
        kind: NoticeKind::Commission,
        wanted: ItemKind::Reed,
        quantity: 1,
        min_quality: 0,
    }])
    .unwrap();

    assert_eq!(sim.living().civics.notices.len(), 1);
    let card = sim.living().civics.notices.cards()[0];
    assert!(card.price_coins > 0);
    let bounty = card.price_coins;

    // Poster's coins were reserved immediately at posting time.
    let poster_after_post = sim
        .order_book()
        .account(MarketParticipant::Actor(0))
        .unwrap()
        .coins;
    assert_eq!(poster_after_post, 500 - bounty);
    assert_eq!(
        sim.living()
            .civics
            .notice_escrows
            .get(&card.id)
            .unwrap()
            .coins,
        bounty
    );

    // Actors 1 and 2 gather a Reed each and walk into gift range of Resident 0.
    gather_one(&mut sim, 1);
    gather_one(&mut sim, 2);
    gather_one(&mut sim, 1);
    let resident_id = sim.residents()[0].profile.id;
    walk_actors_to_resident0(&mut sim, &[1, 2]);

    // Both Actor 1 and Actor 2 submit Gift on the exact same tick.
    sim.step(&[
        RegionIntent::Move([0; 3]),
        RegionIntent::Gift(resident_id, 0),
        RegionIntent::Gift(resident_id, 0),
    ])
    .unwrap();

    // Notice and escrow are gone; Actor 1 got paid ONCE, Actor 2 got 0.
    assert!(sim.living().civics.notices.is_empty());
    assert!(sim.living().civics.notice_escrows.is_empty());
    let actor1_coins = sim
        .order_book()
        .account(MarketParticipant::Actor(1))
        .map_or(0, |a| a.coins);
    let actor2_coins = sim
        .order_book()
        .account(MarketParticipant::Actor(2))
        .map_or(0, |a| a.coins);
    assert_eq!(actor1_coins, bounty);
    assert_eq!(actor2_coins, 0);

    // A follow-up gift from Actor 1 yields zero duplicate payout.
    sim.step(&[
        RegionIntent::Move([0; 3]),
        RegionIntent::Gift(resident_id, 0),
    ])
    .unwrap();
    let actor1_after = sim
        .order_book()
        .account(MarketParticipant::Actor(1))
        .map_or(0, |a| a.coins);
    assert_eq!(actor1_after, bounty);

    // Strict coin conservation across all actors.
    let poster_final = sim
        .order_book()
        .account(MarketParticipant::Actor(0))
        .unwrap()
        .coins;
    assert_eq!(poster_final + actor1_after + actor2_coins, 500);
}

#[test]
fn expired_notice_prunes_at_midnight_and_refunds_escrow() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    sim.deposit_market_coins(MarketParticipant::Actor(0), 300)
        .unwrap();
    sim.step(&[RegionIntent::PostNotice {
        kind: NoticeKind::Commission,
        wanted: ItemKind::Pot,
        quantity: 1,
        min_quality: 30,
    }])
    .unwrap();

    let card = sim.living().civics.notices.cards()[0];
    let expiry_day = card.expiry_day;
    let after_post = sim
        .order_book()
        .account(MarketParticipant::Actor(0))
        .unwrap()
        .coins;
    assert_eq!(after_post, 300 - card.price_coins);

    // Step across `expiry_day` midnights without fulfilling the notice.
    let target_tick = expiry_day * DAY_TICKS;
    while sim.tick() < target_tick {
        sim.step(&[]).unwrap();
    }

    assert!(sim.living().civics.notices.is_empty());
    assert!(sim.living().civics.notice_escrows.is_empty());
    let refunded = sim
        .order_book()
        .account(MarketParticipant::Actor(0))
        .unwrap()
        .coins;
    assert_eq!(refunded, 300);
}

fn coins(sim: &Simulation, actor: usize) -> u64 {
    sim.order_book()
        .account(MarketParticipant::Actor(actor))
        .map_or(0, |account| account.coins)
}

#[test]
fn a_tea_leaf_commission_is_posted_and_pays_one_gifted_leaf() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();
    sim.deposit_market_coins(MarketParticipant::Actor(0), 500)
        .unwrap();
    gather_one(&mut sim, 1);
    // Actor 1 holds one raw item. Make it the leaf a tea plot would have given.
    let leaf = Item::raw_with_purity(ItemKind::TeaLeaf, 70);
    let held = serde_json::to_string(&sim.inventory(1).unwrap().items()[0]).unwrap();
    let saved = sim.save().unwrap();
    let payload = unseal_payload(&saved);
    let held = format!("\"items\":[{held}]");
    assert_eq!(payload.matches(&held).count(), 1);
    let tea = format!("\"items\":[{}]", serde_json::to_string(&leaf).unwrap());
    let bytes = reseal_raw(payload.replacen(&held, &tea, 1));
    let mut sim = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(sim.inventory(1).unwrap().items(), [leaf]);

    sim.step(&[RegionIntent::PostNotice {
        kind: NoticeKind::Commission,
        wanted: ItemKind::TeaLeaf,
        quantity: 1,
        min_quality: 0,
    }])
    .unwrap();
    let card = sim.living().civics.notices.cards()[0];
    assert_eq!(card.item, ItemKind::TeaLeaf);
    assert!(card.price_coins > 0);
    assert_eq!(coins(&sim, 0), 500 - card.price_coins);

    let resident = sim.residents()[0].profile.id;
    walk_actors_to_resident0(&mut sim, &[1]);
    let gift = [RegionIntent::Move([0; 3]), RegionIntent::Gift(resident, 0)];
    sim.step(&gift).unwrap();
    assert!(sim.inventory(1).unwrap().items().is_empty());
    assert_eq!(coins(&sim, 1), card.price_coins);
    assert!(sim.living().civics.notice_escrows.is_empty());
    assert!(sim.step(&gift).is_err());
    assert_eq!(coins(&sim, 1), card.price_coins);
}

#[test]
fn multi_unit_bounty_pays_each_deliverer_and_refunds_only_the_remainder() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 3).unwrap();
    sim.enable_living();
    sim.deposit_market_coins(MarketParticipant::Actor(0), 500)
        .unwrap();
    for actor in 0..3 {
        gather_one(&mut sim, actor);
    }
    sim.step(&[RegionIntent::PostNotice {
        kind: NoticeKind::Commission,
        wanted: ItemKind::Reed,
        quantity: 3,
        min_quality: 0,
    }])
    .unwrap();
    let card = sim.living().civics.notices.cards()[0];
    let share = card.price_coins / 3;
    assert!(share > 0);
    assert_eq!(card.price_coins % 3, 0);

    let resident_id = sim.residents()[0].profile.id;
    walk_actors_to_resident0(&mut sim, &[0, 1, 2]);

    // The poster's own gift is only a gift: nothing is paid or counted.
    sim.step(&[RegionIntent::Gift(resident_id, 0)]).unwrap();
    assert_eq!(coins(&sim, 0), 500 - card.price_coins);
    assert_eq!(sim.living().civics.notice_escrows[&card.id].delivered, 0);

    // Two actors deliver one unit each on the same tick and are paid one share each.
    sim.step(&[
        RegionIntent::Move([0; 3]),
        RegionIntent::Gift(resident_id, 0),
        RegionIntent::Gift(resident_id, 0),
    ])
    .unwrap();
    assert_eq!((coins(&sim, 1), coins(&sim, 2)), (share, share));
    let escrow = &sim.living().civics.notice_escrows[&card.id];
    assert_eq!((escrow.delivered, escrow.coins), (2, share));

    // A partly paid escrow survives a restart, then expires with one unit unfilled.
    let mut sim = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    while sim.tick() < card.expiry_day * DAY_TICKS {
        sim.step(&[]).unwrap();
    }
    assert!(sim.living().civics.notices.is_empty());
    assert!(sim.living().civics.notice_escrows.is_empty());
    assert_eq!(coins(&sim, 0), 500 - 2 * share);
    assert_eq!((coins(&sim, 1), coins(&sim, 2)), (share, share));
}

#[test]
fn offering_notice_is_rejected_without_touching_inventory() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    gather_one(&mut sim, 0);
    let held = sim.inventory(0).unwrap().items().to_vec();
    assert_eq!(held.len(), 1);
    let before = sim.digest().unwrap();

    let offering = RegionIntent::PostNotice {
        kind: NoticeKind::Offering,
        wanted: held[0].kind,
        quantity: 1,
        min_quality: 0,
    };
    let expected = Err("Offering notices are not yet available");
    assert_eq!(sim.check(0, offering), expected);
    assert_eq!(sim.step(&[offering]), expected);
    assert_eq!(sim.inventory(0).unwrap().items(), held);
    assert!(sim.living().civics.notices.is_empty());
    assert!(sim.living().civics.notice_escrows.is_empty());
    assert_eq!(sim.digest().unwrap(), before);
}

#[test]
fn arc_can_be_resolved_without_combat() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Resolving before investigating any clues is rejected.
    assert_eq!(
        sim.check(
            0,
            RegionIntent::ResolveArc {
                path: ResolutionPath::SharedTea,
            },
        ),
        Err("No active story arc")
    );

    // Investigate 3 independent clues without touching any combat intent.
    sim.step(&[RegionIntent::InvestigateClue { clue: ClueId(1) }])
        .unwrap();
    assert_eq!(
        sim.living().civics.arc.active().unwrap().phase,
        ArcPhase::Sho
    );
    // Duplicate clue investigation is rejected.
    assert_eq!(
        sim.check(0, RegionIntent::InvestigateClue { clue: ClueId(1) }),
        Err("Clue already discovered")
    );
    // Still in Sho: cannot resolve yet.
    assert_eq!(
        sim.check(
            0,
            RegionIntent::ResolveArc {
                path: ResolutionPath::SharedTea,
            },
        ),
        Err("Not enough twist clues discovered to enter Ten")
    );

    sim.step(&[RegionIntent::InvestigateClue { clue: ClueId(2) }])
        .unwrap();
    assert_eq!(
        sim.living().civics.arc.active().unwrap().phase,
        ArcPhase::Sho
    );

    sim.step(&[RegionIntent::InvestigateClue { clue: ClueId(3) }])
        .unwrap();
    assert_eq!(
        sim.living().civics.arc.active().unwrap().phase,
        ArcPhase::Ten
    );

    // Resolve peacefully via SharedTea (zero combat).
    sim.step(&[RegionIntent::ResolveArc {
        path: ResolutionPath::SharedTea,
    }])
    .unwrap();

    let arc = sim.living().civics.arc.active().unwrap();
    assert_eq!(arc.phase, ArcPhase::Ketsu);
    assert_eq!(arc.outcome, ArcOutcome::Resolved(ResolutionPath::SharedTea));
    assert_eq!(sim.region_board().civics.arc_phase, Some(ArcPhase::Ketsu));
    assert_eq!(
        sim.region_board().civics.arc_outcome,
        Some(ArcOutcome::Resolved(ResolutionPath::SharedTea))
    );

    // Re-resolving a completed arc is rejected.
    assert!(
        sim.check(
            0,
            RegionIntent::ResolveArc {
                path: ResolutionPath::Dialogue,
            },
        )
        .is_err()
    );

    // Midnight publishes the peaceful arc resolution in the daily Kawaraban.
    while sim.tick() < DAY_TICKS {
        sim.step(&[]).unwrap();
    }
    let issue = sim.living().civics.broadsheets.latest().unwrap();
    assert!(
        issue
            .headlines
            .as_slice()
            .iter()
            .any(|h| h.template == BroadsheetTemplate::ArcResolved),
        "expected ArcResolved headline in daily broadsheet: {issue:?}"
    );
}

#[test]
fn omiyage_meibutsu_bonus_applies_only_at_rev_1() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut rev0 = Simulation::new(&bundle, 1).unwrap();
    let mut rev1 = Simulation::new(&bundle, 1).unwrap();
    rev1.enable_living();

    // Advance 60 ticks so a distant resident-crafted item stamped at tick 60 is valid.
    for _ in 0..TICKS_PER_SECOND {
        rev0.step(&[]).unwrap();
        rev1.step(&[]).unwrap();
    }
    let resident_id = rev0.residents()[0].profile.id;
    walk_actors_to_resident0(&mut rev0, &[0]);
    walk_actors_to_resident0(&mut rev1, &[0]);

    // Inject an authentic resident-crafted Pot from a distant region [8, 6]
    // into actor 0's inventory on both rev-0 and rev-1 sims.
    let distant_lot = LotId {
        region: RegionId {
            seed: 3,
            x: 8,
            z: 6,
        },
        slot: 0,
    };
    let distant_pot = Item::crafted(ItemKind::Pot, Maker::Resident(distant_lot), 60, 3, 2);
    let item_json = serde_json::to_string(&distant_pot).unwrap();

    let inject_item = |sim: &Simulation| -> Simulation {
        let saved = sim.save().unwrap();
        let payload = unseal_payload(&saved);
        let replaced = payload.replacen(
            "\"inventory\":{\"items\":[]}",
            &format!("\"inventory\":{{\"items\":[{item_json}]}}"),
            1,
        );
        assert_ne!(replaced, payload);
        Simulation::restore(&bundle, &reseal_raw(replaced)).unwrap()
    };

    let mut rev0 = inject_item(&rev0);
    let mut rev1 = inject_item(&rev1);

    rev0.step(&[RegionIntent::Gift(resident_id, 0)]).unwrap();
    rev1.step(&[RegionIntent::Gift(resident_id, 0)]).unwrap();

    let rev0_trust = rev0.residents()[0].routine.people[&0].trust;
    let rev1_trust = rev1.residents()[0].routine.people[&0].trust;

    assert!(rev0.living().civics.omiyage.is_empty());
    assert!(!rev1.living().civics.omiyage.is_empty());
    assert!(
        rev1_trust > rev0_trust,
        "rev-1 omiyage trust ({rev1_trust}) should exceed rev-0 base trust ({rev0_trust})"
    );
    assert!(
        rev1.living()
            .civics
            .events_today
            .iter()
            .any(|ev| ev.template == BroadsheetTemplate::MeibutsuArrived)
    );
}

#[test]
fn every_headline_key_exists_in_both_locales() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let en_path = root.join("assets/locales/panels/civics.en-US.ftl");
    let ja_path = root.join("assets/locales/panels/civics.ja-JP.ftl");

    let en = parse_ftl_keys_and_placeholders(&en_path);
    let ja = parse_ftl_keys_and_placeholders(&ja_path);

    // Exact 1:1 key & placeholder parity across both locale files.
    assert_eq!(
        en.keys().collect::<Vec<_>>(),
        ja.keys().collect::<Vec<_>>(),
        "en-US and ja-JP civics panel files must define identical key sets"
    );
    for (key, en_vars) in &en {
        assert_eq!(
            en_vars, &ja[key],
            "placeholder mismatch between en-US and ja-JP for key {key}"
        );
    }

    // Every Kawaraban broadsheet headline template and edition key exists in both locales.
    for template in BroadsheetTemplate::ALL {
        let key = template.fluent_key();
        assert!(en.contains_key(key), "missing {key} in en-US");
        assert!(ja.contains_key(key), "missing {key} in ja-JP");
    }
    for edition in [EditionKind::Daily, EditionKind::Gogai] {
        let key = edition.fluent_key();
        assert!(en.contains_key(key), "missing {key} in en-US");
        assert!(ja.contains_key(key), "missing {key} in ja-JP");
    }
    for biome in OriginBiome::ALL {
        let key = biome.fluent_key();
        assert!(en.contains_key(key), "missing {key} in en-US");
        assert!(ja.contains_key(key), "missing {key} in ja-JP");
    }
    for kind in NoticeKind::ALL {
        let key = kind.fluent_key();
        assert!(en.contains_key(key), "missing {key} in en-US");
        assert!(ja.contains_key(key), "missing {key} in ja-JP");
    }
    for phase in [ArcPhase::Ki, ArcPhase::Sho, ArcPhase::Ten, ArcPhase::Ketsu] {
        let key = phase.fluent_key();
        assert!(en.contains_key(key), "missing {key} in en-US");
        assert!(ja.contains_key(key), "missing {key} in ja-JP");
    }
    for path in [
        ResolutionPath::Craft,
        ResolutionPath::Dialogue,
        ResolutionPath::Observation,
        ResolutionPath::SharedTea,
        ResolutionPath::CivicAid,
    ] {
        let key = path.fluent_key();
        assert!(en.contains_key(key), "missing {key} in en-US");
        assert!(ja.contains_key(key), "missing {key} in ja-JP");
    }
}

#[test]
fn restore_rejects_a_notice_escrow_its_poster_never_funded() {
    let bundle = village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();
    sim.deposit_market_coins(MarketParticipant::Actor(0), 300)
        .unwrap();
    sim.step(&[RegionIntent::PostNotice {
        kind: NoticeKind::Commission,
        wanted: ItemKind::Pot,
        quantity: 1,
        min_quality: 30,
    }])
    .unwrap();
    let living = sim.living();
    let card = living.civics.notices.cards()[0];
    let saved = sim.save().unwrap();
    let payload = unseal_payload(&saved);
    assert!(Simulation::restore(&bundle, &saved).is_ok());

    let civics = serde_json::to_string(&living.civics).unwrap();
    assert!(payload.contains(&civics));
    let forged = |label: &str, forge: &dyn Fn(&mut serde_json::Value)| {
        let mut value = serde_json::to_value(&living.civics).unwrap();
        forge(&mut value);
        // Through the type again, for the field order of a real save.
        let forged: Civics = serde_json::from_value(value).unwrap();
        assert_ne!(forged, living.civics, "{label}");
        let forged = serde_json::to_string(&forged).unwrap();
        let bytes = reseal_raw(payload.replacen(&civics, &forged, 1));
        assert_eq!(
            Simulation::restore(&bundle, &bytes).err(),
            Some("Invalid checkpoint population"),
            "{label}"
        );
    };
    let id = card.id.to_string();
    forged("a poster who does not exist", &|civics| {
        civics["notice_escrows"][&id]["poster"] = 2.into();
    });
    forged("a poster who is not the author", &|civics| {
        civics["notice_escrows"][&id]["poster"] = 1.into();
    });
    forged("an author and poster who do not exist", &|civics| {
        civics["notice_escrows"][&id]["poster"] = 2.into();
        civics["notices"]["cards"][0]["author"] = serde_json::json!({ "Player": 2 });
    });
    forged("a funded card without its escrow", &|civics| {
        civics["notice_escrows"] = serde_json::json!({});
    });
    // The card and its escrow agree in each of these, but not with the formula.
    for (label, coins) in [
        ("a raised bounty", card.price_coins + 1),
        ("a lowered bounty", card.price_coins - 1),
    ] {
        forged(label, &|civics| {
            civics["notices"]["cards"][0]["price_coins"] = coins.into();
            civics["notice_escrows"][&id]["coins"] = coins.into();
        });
    }
    forged("a bounty for more units than were funded", &|civics| {
        civics["notices"]["cards"][0]["quantity"] = 2.into();
    });
    forged("an unfunded shortage card", &|civics| {
        civics["notices"]["cards"][0]["kind"] = "ShortageHelp".into();
        civics["notices"]["cards"][0]["price_coins"] = 0.into();
        civics["notice_escrows"] = serde_json::json!({});
    });
    forged("a card from another region", &|civics| {
        civics["notices"]["cards"][0]["region_id"]["x"] = 1.into();
    });
}
