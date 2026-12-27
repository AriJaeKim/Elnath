use super::*;
use elnath_core::notice::NoticeKind;
use elnath_sim::{DAY_TICKS, MarketParticipant, OrderBook};

use village::village;

const FUNDS: u64 = 500;
const POST: RegionIntent = RegionIntent::PostNotice {
    kind: NoticeKind::Commission,
    wanted: ItemKind::Reed,
    quantity: 1,
    min_quality: 0,
};

// Seed a valid funded checkpoint without adding a production mint to Atlas.
fn funded() -> Atlas {
    let mut atlas = Atlas::new(3, 2, village).unwrap();
    atlas.step(&[]).unwrap();
    let mut book = OrderBook::default();
    book.deposit_coins(MarketParticipant::Actor(0), FUNDS)
        .unwrap();
    let json = serde_json::to_string(&book).unwrap();
    let mut atlas = edited(
        &atlas,
        village,
        &[("}]]}".into(), format!(",\"order_book\":{json}}}]]}}"))],
    );
    atlas.enable_living();
    atlas
}

fn balance(zone: &ZoneServer, slot: usize) -> u64 {
    zone.sim(slot)
        .unwrap()
        .order_book()
        .account(MarketParticipant::Actor(slot))
        .map_or(0, |a| a.coins)
}

// Advance the fixture clock and its first (active) region together. The
// canonical save validator still checks the resulting checkpoint.
fn at_tick(atlas: &Atlas, tick: u64) -> Atlas {
    let at = |field: &str| {
        (
            format!("\"tick\":{},\"{field}\"", atlas.tick()),
            format!("\"tick\":{tick},\"{field}\""),
        )
    };
    edited(atlas, village, &[at("actors"), at("residents")])
}

fn freeze(zone: &mut ZoneServer) {
    assert!(zone.begin_drain_with_config(DrainConfig {
        stop_logins_ticks: 1,
        ..Default::default()
    }));
    assert_eq!(
        zone.drain.advance(DrainStatus::default()),
        DrainPhase::FreezeOrderBook
    );
}

fn submit_once(zone: &mut ZoneServer, slot: usize, intent: RegionIntent) {
    let seat = &mut zone.seats[slot];
    seat.accept_submission(Submit {
        seq: seat.seq + 1,
        ticks: 1,
        intent,
    });
}

#[test]
fn frozen_funded_post_and_paying_gift_are_rejected_before_consuming_anything() {
    let (_app, mut zone) = zone_of(funded());
    submit_once(&mut zone, 0, POST);
    zone.step();
    let card = zone.sim(0).unwrap().living().civics.notices.cards()[0];
    assert!(card.price_coins > 0);
    assert_eq!(balance(&zone, 0), FUNDS - card.price_coins);

    // Give the other seat a real item and get within gift range.
    for _ in 0..zone.sim(1).unwrap().task_ticks(1, Task::Gather).unwrap() {
        zone.atlas.step(&[IDLE, RegionIntent::Gather]).unwrap();
    }
    let gift = RegionIntent::Gift(zone.sim(1).unwrap().residents()[0].profile.id, 0);
    for _ in 0..400 {
        if zone.atlas.check(1, gift).is_ok() {
            break;
        }
        let sim = zone.sim(1).unwrap();
        let target = sim.residents()[0].position().0;
        let pos = sim.actor(1).unwrap().0;
        let delta = |axis: usize| (target[axis] - pos[axis]).clamp(-35, 35) as i16;
        zone.atlas
            .step(&[IDLE, RegionIntent::Move([delta(0), 0, delta(2)])])
            .unwrap();
    }
    zone.atlas.check(0, POST).unwrap();
    zone.atlas.check(1, gift).unwrap();
    let before = zone.sim(0).unwrap();
    let book = before.order_book().clone();
    let escrow = before.living().civics.notice_escrows.clone();
    let inventory = before.inventory(1).unwrap().clone();
    let (_app, mut control) =
        zone_of(Atlas::restore(village, &zone.atlas.save().unwrap()).unwrap());
    submit_once(&mut control, 1, gift);
    control.step();
    assert_eq!(balance(&control, 1), card.price_coins);
    assert!(
        control
            .sim(0)
            .unwrap()
            .living()
            .civics
            .notice_escrows
            .is_empty()
    );

    // Already queued at the transition, so an ingress-only check would fail.
    submit_once(&mut zone, 0, POST);
    submit_once(&mut zone, 1, gift);
    freeze(&mut zone);
    zone.step();
    assert_eq!(zone.fault(), None);
    assert_eq!(zone.drain().frozen_orders_rejected(), 2);
    for seat in &zone.seats {
        let rejected = seat.rejected.as_ref().unwrap();
        assert_eq!(rejected.reason, "Shard draining: order book frozen");
        assert_eq!((rejected.tick, rejected.seq), (zone.atlas.tick(), seat.seq));
        assert!(seat.hold.is_none());
    }
    let after = zone.sim(0).unwrap();
    assert_eq!(after.inventory(1), Some(&inventory));
    assert_eq!(after.order_book(), &book);
    assert_eq!(after.living().civics.notices.cards(), &[card]);
    assert_eq!(after.living().civics.notice_escrows, escrow);
}

#[test]
fn frozen_midnight_defers_refund_across_replay_and_checkpoint() {
    let mut atlas = funded();
    atlas.step(&[POST]).unwrap();
    let card = atlas
        .region([0, 0])
        .unwrap()
        .living()
        .civics
        .notices
        .cards()[0];
    let midnight = card.expiry_day * DAY_TICKS;
    // Move the atlas and its one active region to just before expiry.
    let atlas = at_tick(&atlas, midnight - 2);
    let initial = atlas.save().unwrap();
    let (_app, mut zone) = zone_of(atlas);
    zone.step();
    assert_eq!(zone.sim(0).unwrap().region_board().civics.notices, [card]);
    let mut listing = RegionalListing::default();
    listing.refresh(zone.sim(0).unwrap());
    assert_eq!(listing.board.civics.notices, [card]);
    let checkpoint = zone.atlas.save().unwrap();
    let (_app, mut control) = zone_of(Atlas::restore(village, &checkpoint).unwrap());
    control.step();
    assert_eq!(balance(&control, 0), FUNDS);
    assert!(
        control
            .sim(0)
            .unwrap()
            .living()
            .civics
            .notice_escrows
            .is_empty()
    );

    freeze(&mut zone);
    zone.step();
    assert_eq!(zone.atlas.tick(), midnight);
    listing.refresh(zone.sim(0).unwrap());
    assert_eq!(listing.board, zone.sim(0).unwrap().region_board());
    assert_eq!(balance(&zone, 0), FUNDS - card.price_coins);
    let assert_hidden_and_held = |zone: &ZoneServer| {
        let sim = zone.sim(0).unwrap();
        assert!(sim.region_board().civics.notices.is_empty());
        let civics = &sim.living().civics;
        assert_eq!(civics.notices.cards(), &[card]);
        assert_eq!(civics.notice_escrows[&card.id].coins, card.price_coins);
    };
    assert_hidden_and_held(&zone);
    let frozen = zone.atlas.save().unwrap();
    for (start, save) in [(midnight - 2, initial), (midnight - 1, checkpoint)] {
        let frames = zone.frames().subrange(midnight - 2, start..midnight);
        let replayed = replay(Atlas::restore(village, &save).unwrap(), &frames).unwrap();
        assert_eq!(replayed.save().unwrap(), frozen);
    }

    // Even a free post would prune and refund the expired card.
    let free = RegionIntent::PostNotice {
        kind: NoticeKind::TeaGathering,
        wanted: ItemKind::Reed,
        quantity: 0,
        min_quality: 0,
    };
    submit_once(&mut zone, 0, free);
    zone.step();
    assert_eq!(zone.drain().frozen_orders_rejected(), 1);
    assert_eq!(balance(&zone, 0), FUNDS - card.price_coins);
    let midnight_save = frozen;
    let frozen = zone.atlas.save().unwrap();
    let frames = zone.frames().subrange(midnight - 2, midnight..midnight + 1);
    let replayed = replay(Atlas::restore(village, &midnight_save).unwrap(), &frames).unwrap();
    assert_eq!(replayed.save().unwrap(), frozen);

    // A normal post after restart prunes the expired card and refunds once.
    let (_app, mut resumed) = zone_of(Atlas::restore(village, &frozen).unwrap());
    assert_hidden_and_held(&resumed);
    for _ in 0..2 {
        submit_once(&mut resumed, 0, free);
        resumed.step();
        assert!(resumed.seats[0].rejected.is_none());
        assert_eq!(balance(&resumed, 0), FUNDS);
        assert!(
            resumed
                .sim(0)
                .unwrap()
                .living()
                .civics
                .notice_escrows
                .is_empty()
        );
    }
}

#[test]
fn frozen_return_to_a_dormant_region_defers_its_overdue_refund() {
    let mut atlas = funded();
    atlas.step(&[POST]).unwrap();
    let card = atlas
        .region([0, 0])
        .unwrap()
        .living()
        .civics
        .notices
        .cards()[0];
    let stride = elnath_sim::MM_PER_TICK as i16;
    // Leave the cottage wall before walking west along the open lane.
    for _ in 0..100 {
        atlas
            .step(&[RegionIntent::Move([0, 0, -stride]); 2])
            .unwrap();
    }
    for _ in 0..400 {
        atlas
            .step(&[RegionIntent::Move([-stride, 0, 0]); 2])
            .unwrap();
        if atlas.whereabouts(0).unwrap().0 == [-1, 0] {
            break;
        }
    }
    assert_eq!(
        atlas.whereabouts(1).unwrap().0,
        [-1, 0],
        "{:?}",
        atlas.whereabouts(1)
    );
    let atlas = at_tick(&atlas, card.expiry_day * DAY_TICKS);
    let save = atlas.save().unwrap();
    for frozen in [false, true] {
        let (_app, mut zone) = zone_of(Atlas::restore(village, &save).unwrap());
        if frozen {
            freeze(&mut zone);
        }
        submit_once(&mut zone, 0, RegionIntent::Move([stride, 0, 0]));
        zone.step();
        assert_eq!(zone.atlas.whereabouts(0).unwrap().0, [0, 0]);
        let held = if frozen { card.price_coins } else { 0 };
        assert_eq!(balance(&zone, 0), FUNDS - held);
        let civics = &zone.sim(0).unwrap().living().civics;
        assert_eq!(civics.notice_escrows.contains_key(&card.id), frozen);
        assert_eq!(
            replay(Atlas::restore(village, &save).unwrap(), zone.frames())
                .unwrap()
                .save()
                .unwrap(),
            zone.atlas.save().unwrap()
        );
    }
}
