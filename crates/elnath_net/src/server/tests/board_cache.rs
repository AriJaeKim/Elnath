use super::*;
use std::{hint::black_box, time::Instant};

const SEATS: usize = 100;
const PUBLICATIONS: usize = 60;
const REGIONS: [RegionCoord; 2] = [[0, 0], [1, 0]];

fn interleaved() -> Atlas {
    let mut atlas = Atlas::new(42, SEATS, |id| {
        let mut region = village::village(id)?.region;
        region.settlement.centre = PositionMm([31_550, 0, 6_000]);
        if id.x == 1 {
            region.settlement.buildings.pop();
        }
        WorldBundle::new(region)
    })
    .unwrap();
    let mut inputs = [IDLE; SEATS];
    for input in inputs.iter_mut().skip(1).step_by(2) {
        *input = RegionIntent::Move([elnath_sim::MM_PER_TICK as i16, 0, 0]);
    }
    let crossings = atlas.step(&inputs).unwrap();
    assert_eq!(crossings.len(), SEATS / 2);
    assert!(crossings.iter().all(|c| c.outcome.is_ok()));
    atlas
}

// The previous publication algorithm kept only the immediately preceding region.
#[derive(Default)]
struct Previous {
    region: Option<RegionCoord>,
    orders: Vec<Option<Commission>>,
    board: RegionBoard,
    builds: usize,
}

impl Previous {
    fn listing(
        &mut self,
        region: RegionCoord,
        sim: &Simulation,
    ) -> (&[Option<Commission>], &RegionBoard) {
        if self.region != Some(region) {
            self.region = Some(region);
            self.orders.clear();
            self.orders
                .extend((0..sim.residents().len()).map(|i| sim.commission(i)));
            self.board = sim.region_board();
            self.builds += 1;
        }
        (&self.orders, &self.board)
    }
}

fn wire(update: Option<OwnerUpdate<'_>>) -> (u8, Vec<u8>) {
    fn encode(v: &impl serde::Serialize) -> Vec<u8> {
        bevy_replicon::postcard::to_slice(v, &mut [0; 4096])
            .unwrap()
            .to_vec()
    }
    match update {
        None => (0, vec![]),
        Some(OwnerUpdate::Full(state)) => (1, encode(state)),
        Some(OwnerUpdate::TickAck { ack, reliable }) => {
            (if reliable { 2 } else { 3 }, encode(&ack))
        }
        Some(OwnerUpdate::LedgerDelta(delta)) => (4, encode(&*delta)),
    }
}

#[test]
fn alternating_and_grouped_publications_preserve_protocol_13_bytes() {
    let mut atlas = interleaved();
    let natural: Vec<_> = (0..SEATS).collect();
    let mut grouped = natural.clone();
    grouped.sort_by_key(|slot| slot % 2);
    let seats = || (0..SEATS).map(|_| Seat::default()).collect::<Vec<_>>();
    let (mut old, mut alternating, mut by_region) = (seats(), seats(), seats());
    let mut previous = Previous::default();
    let mut scratch = Scratch {
        active: REGIONS.to_vec(),
        ..Default::default()
    };
    let mut sites = PlotSites::default();
    let mut kinds = [0; 5];
    let walk = RegionIntent::Move([0, 0, 30]);
    for tick in 0..PUBLICATIONS {
        if tick == 1 {
            // Force a board ledger delta after the initial sync.
            atlas.enable_living();
        }
        for seat in old.iter_mut().chain(&mut alternating).chain(&mut by_region) {
            if tick <= 30 {
                seat.accept_submission(Submit {
                    seq: tick as u32 + 1,
                    intent: walk,
                    ticks: 30 - tick as u16,
                });
            }
        }
        previous.region = None;
        let mut expected = Vec::with_capacity(SEATS);
        for (slot, seat) in old.iter_mut().enumerate() {
            let at = atlas.whereabouts(slot).unwrap();
            let sim = atlas.region(at.0).unwrap();
            let (orders, board) = previous.listing(at.0, sim);
            let public = (orders, board, &mut sites);
            let bytes = wire(seat.update_owner(&atlas, sim, slot, at, public, REVISION));
            kinds[bytes.0 as usize] += 1;
            expected.push(bytes);
        }
        // Only the test traverses slots out of order. Compare by owner so
        // the slot, body, private ledger, message kind and channel all matter.
        for (order, owners) in [(&natural, &mut alternating), (&grouped, &mut by_region)] {
            scratch.begin_publication();
            for &slot in order {
                let at = atlas.whereabouts(slot).unwrap();
                let sim = atlas.region(at.0).unwrap();
                let (orders, board) = scratch.listing(at.0, sim);
                let public = (orders, board, &mut sites);
                let actual = owners[slot].update_owner(&atlas, sim, slot, at, public, REVISION);
                assert_eq!(wire(actual), expected[slot], "tick {tick} slot {slot}");
            }
        }
        let step = if tick < 30 { walk } else { IDLE };
        let mut inputs = [step; SEATS];
        if tick == 2 {
            inputs[0] = RegionIntent::PostNotice {
                kind: elnath_core::notice::NoticeKind::TeaGathering,
                wanted: ItemKind::Reed,
                quantity: 0,
                min_quality: 0,
            };
        }
        atlas.step(&inputs).unwrap();
    }
    assert_eq!(kinds[1], SEATS);
    assert!(kinds[3] > 0 && kinds[4] >= SEATS);
    assert_eq!(previous.builds, 6000);
    assert_eq!(scratch.listings[0].board.civics.notices.len(), 1);
    assert!(scratch.listings[1].board.civics.notices.is_empty());
    assert!(
        scratch
            .listings
            .iter()
            .all(|l| l.builds == 2 * PUBLICATIONS)
    );
}

#[test]
fn publish_waits_for_all_senders_and_rebuilds_even_at_the_same_tick() {
    let (mut app, mut zone) = zone_of(interleaved());
    let world = app.world_mut();
    let link = world
        .spawn((
            MessageSender::<OwnerState>::default(),
            MessageSender::<OwnerTickAck>::default(),
        ))
        .id();
    zone.seats[1].link = Some(link);
    zone.publish(world);
    assert!(zone.seats[1].sent.is_none());
    assert!(zone.scratch.listings.iter().all(|l| l.builds == 0));
    world
        .entity_mut(link)
        .insert(MessageSender::<OwnerLedgerDelta>::default());
    zone.publish(world);
    assert!(zone.seats[1].sent.is_some());
    zone.atlas.enable_living();
    zone.publish(world);
    assert_eq!(
        zone.seats[1].sent.as_ref().unwrap().board,
        zone.sim(1).unwrap().region_board()
    );
    assert_eq!(zone.scratch.listings[0].builds, 0);
    assert_eq!(zone.scratch.listings[1].builds, 2);
}

#[test]
fn board_build_counts_and_cpu_time() {
    let atlas = interleaved();
    for grouped in [false, true] {
        let mut order: Vec<_> = (0..SEATS)
            .map(|slot| {
                let region = atlas.whereabouts(slot).unwrap().0;
                (region, atlas.region(region).unwrap())
            })
            .collect();
        if grouped {
            order.sort_by_key(|&(region, _)| region);
        }
        let mut previous = Previous::default();
        let mut scratch = Scratch {
            active: REGIONS.to_vec(),
            ..Default::default()
        };
        scratch.begin_publication();
        for &(region, sim) in &order {
            assert_eq!(previous.listing(region, sim), scratch.listing(region, sim));
        }
        previous.builds = 0;
        let buffers = scratch
            .listings
            .iter_mut()
            .map(|l| {
                l.builds = 0;
                l.commissions.as_ptr()
            })
            .collect::<Vec<_>>();
        let start = Instant::now();
        for _ in 0..PUBLICATIONS {
            previous.region = None;
            for &(region, sim) in &order {
                black_box(previous.listing(region, sim));
            }
        }
        let before = start.elapsed();
        let start = Instant::now();
        for _ in 0..PUBLICATIONS {
            scratch.begin_publication();
            for &(region, sim) in &order {
                black_box(scratch.listing(region, sim));
            }
        }
        let after = start.elapsed();
        let builds = scratch.listings.iter().map(|l| l.builds).sum::<usize>();
        assert_eq!(previous.builds, if grouped { 120 } else { 6000 });
        assert_eq!(builds, 120);
        assert!(
            scratch
                .listings
                .iter()
                .zip(buffers)
                .all(|(l, p)| l.commissions.as_ptr() == p)
        );
        println!(
            "grouped={grouped}, 60 publications: {} -> {builds} builds, {before:?} -> {after:?}",
            previous.builds
        );
    }
}
