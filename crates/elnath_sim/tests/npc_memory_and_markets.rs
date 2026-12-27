//! Integration, invariant, determinism, and zero-allocation tests for
//! bounded NPC episodic memory, spatial gossip propagation, and the
//! authoritative player/resident limit-order market board.
#[path = "support/heap.rs"]
mod heap;

use elnath_sim::*;
use elnath_worldgen::generate;
use heap::allocated;
use std::collections::BTreeMap;
use std::time::Instant;

/// SplitMix64 deterministic PRNG for property-style invariant sweeps.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

fn pos(x_mm: i32, z_mm: i32) -> PositionMm {
    PositionMm([x_mm, 0, z_mm])
}

#[test]
fn npc_memory_ring_capacity_eviction_dedupe_and_validation() {
    let mut ring = ResidentMemoryRing::new();

    // Validation rejects malformed events.
    assert!(
        EpisodicMemory::firsthand(
            1,
            MemorySubject::Actor(0),
            MemoryEvent::GiftedCraft {
                item_kind: ItemKind::Reed, // raw material is not crafted
                quality: 50,
                maker: Maker::Actor(0),
            },
            300,
        )
        .is_err()
    );
    assert!(
        EpisodicMemory::firsthand(
            1,
            MemorySubject::Actor(0),
            MemoryEvent::GiftedCraft {
                item_kind: ItemKind::Pot,
                quality: MAX_QUALITY + 1,
                maker: Maker::Actor(0),
            },
            300,
        )
        .is_err()
    );
    assert!(
        EpisodicMemory::firsthand(
            1,
            MemorySubject::Actor(0),
            MemoryEvent::MarketTrade {
                item_kind: ItemKind::Pot,
                price_coins: 0,
                quantity: 1,
            },
            100,
        )
        .is_err()
    );

    // Record all 4 salient event kinds at the same tick — distinct kinds do not collide.
    let events = [
        MemoryEvent::GiftedCraft {
            item_kind: ItemKind::Blade,
            quality: 86,
            maker: Maker::Actor(0),
        },
        MemoryEvent::HelpedTask,
        MemoryEvent::BridgeRepair {
            carrier: Actor::A,
            maker: Some(Actor::B),
        },
        MemoryEvent::MarketTrade {
            item_kind: ItemKind::Pot,
            price_coins: 40,
            quantity: 2,
        },
    ];
    for event in events {
        let mem = EpisodicMemory::firsthand(
            10,
            MemorySubject::Actor(0),
            event,
            event.default_sentiment(),
        )
        .unwrap();
        assert_eq!(ring.record(mem), Ok(true));
        // Same (origin_tick, subject_actor, event_kind) is deduplicated even with different sentiment.
        let dup = EpisodicMemory::firsthand(10, MemorySubject::Actor(0), event, -500).unwrap();
        assert_eq!(ring.record(dup), Ok(false));
    }
    assert_eq!(ring.len(), 4);

    // Fill beyond MAX_MEMORIES_PER_RESIDENT to exercise wraparound eviction.
    for tick in 11..(11 + MAX_MEMORIES_PER_RESIDENT as u64) {
        let mem =
            EpisodicMemory::firsthand(tick, MemorySubject::Actor(0), MemoryEvent::HelpedTask, 400)
                .unwrap();
        assert_eq!(ring.record(mem), Ok(true));
    }
    assert_eq!(ring.len(), MAX_MEMORIES_PER_RESIDENT);
    assert!(ring.valid());
    // All 4 entries from tick 10 were evicted in FIFO order.
    assert_eq!(ring.oldest().unwrap().origin_tick, 11);
    assert_eq!(
        ring.newest().unwrap().origin_tick,
        10 + MAX_MEMORIES_PER_RESIDENT as u64
    );

    // Decay decreases sentiment monotonically and prune_decayed clears faded entries.
    let s0 = ring.net_sentiment(MemorySubject::Actor(0), 100);
    let s1 = ring.net_sentiment(MemorySubject::Actor(0), 100 + MEMORY_DECAY_HALF_LIFE_TICKS);
    let s2 = ring.net_sentiment(
        MemorySubject::Actor(0),
        100 + 10 * MEMORY_DECAY_HALF_LIFE_TICKS,
    );
    assert!(s0 > s1 && s1 > s2 && s2 > 0);
    let pruned = ring.prune_decayed(u64::MAX);
    assert_eq!(pruned, MAX_MEMORIES_PER_RESIDENT);
    assert!(ring.is_empty());
}

#[test]
fn gossip_enforces_spatial_radius_hop_bound_attenuation_and_diamond_dedupe() {
    let mut bank = ResidentMemoryBank::new();
    let gift = MemoryEvent::GiftedCraft {
        item_kind: ItemKind::Pot,
        quality: 100,
        maker: Maker::Actor(0),
    };
    bank.record_firsthand(0, 60, MemorySubject::Actor(0), gift, 1_000)
        .unwrap();

    // Diamond topology:
    //   0 at (0, 0)
    //   1 at (6000, 0)     -- exact hearing radius from 0
    //   2 at (0, 6000)     -- exact hearing radius from 0
    //   3 at (6000, 6000)  -- within 6000 mm of both 1 and 2, > 6000 mm from 0
    //   4 at (12000, 6000) -- within 6000 mm of 3 only (hop 3, MUST NOT receive)
    //   5 at (6001, 0)     -- 1 mm outside hearing radius from 0
    let positions = [
        pos(0, 0),
        pos(6_000, 0),
        pos(0, 6_000),
        pos(6_000, 6_000),
        pos(12_000, 6_000),
        pos(6_001, 0),
    ];

    // Tick 300: 0 tells 1 and 2 (both at exact radius 6000 mm). 5 is at 6001 mm and hears nothing.
    // Note: 5 is 1 mm from 1, but 1 didn't have the memory yet during Phase 1 (simultaneous snapshot!).
    let delivered_1 = bank.propagate_gossip(&positions, 300, GOSSIP_HEARING_RADIUS_MM);
    assert_eq!(delivered_1, 2);
    assert_eq!(bank.ring(1).unwrap().newest().unwrap().hops, 1);
    assert_eq!(bank.ring(2).unwrap().newest().unwrap().hops, 1);
    assert_eq!(
        bank.ring(1).unwrap().newest().unwrap().initial_sentiment,
        500
    );
    assert!(bank.ring(3).is_none());
    assert!(bank.ring(5).is_none());

    // Tick 600: both 1 and 2 attempt to tell 3 simultaneously; 1 also tells 5 (1 mm away).
    // Resident 3 must record the rumor EXACTLY ONCE (deduplicated by (origin_tick, subject, kind))
    // with deterministic speaker selection (speaker 1 < speaker 2).
    let delivered_2 = bank.propagate_gossip(&positions, 600, GOSSIP_HEARING_RADIUS_MM);
    assert_eq!(delivered_2, 2); // 3 and 5 each receive once
    assert_eq!(bank.ring(3).unwrap().len(), 1);
    let r3 = bank.ring(3).unwrap().newest().unwrap();
    assert_eq!(r3.hops, MAX_GOSSIP_HOPS);
    assert_eq!(r3.source_resident, Some(1));
    assert_eq!(r3.initial_sentiment, 250);
    assert_eq!(bank.ring(5).unwrap().len(), 1);
    assert_eq!(
        bank.ring(5).unwrap().newest().unwrap().hops,
        MAX_GOSSIP_HOPS
    );

    // Tick 900..1500: resident 4 is adjacent to 3, but 3 is already at MAX_GOSSIP_HOPS = 2.
    for tick in [900, 1_200, 1_500] {
        assert_eq!(
            bank.propagate_gossip(&positions, tick, GOSSIP_HEARING_RADIUS_MM),
            0
        );
    }
    assert!(bank.ring(4).is_none());
    assert!(bank.valid());
}

#[test]
fn order_book_property_conservation_and_determinism_across_randomized_sequences() {
    let participants = [
        MarketParticipant::Actor(0),
        MarketParticipant::Actor(1),
        MarketParticipant::Resident(0),
        MarketParticipant::Resident(1),
    ];
    let kinds = [
        ItemKind::Reed,
        ItemKind::Clay,
        ItemKind::Pot,
        ItemKind::Blade,
    ];

    for seed in 1..=8_u64 {
        let run = |seed: u64| -> (String, Vec<u8>, MarketLedgerTotals) {
            let mut rng = Rng(seed);
            let mut book = OrderBook::new(MarketConfig {
                fee_bps: ((seed * 125) % 1_000) as u16,
                resident_inventory_cap: Some(20),
            })
            .unwrap();

            // Seed coins and uniquely stamped items so we can verify exact provenance conservation.
            let mut expected_items: BTreeMap<(ItemKind, Option<u64>), usize> = BTreeMap::new();
            let mut next_stamp = 1u64;
            for (idx, &who) in participants.iter().enumerate() {
                book.deposit_coins(who, 50_000 + idx as u64 * 10_000)
                    .unwrap();
                for &kind in &kinds {
                    for _ in 0..3 {
                        let item = if kind.recipe().is_some() {
                            let stamp_tick = next_stamp;
                            next_stamp += 1;
                            Item::crafted(kind, Maker::Actor(idx % 2), stamp_tick, 2, 1)
                        } else {
                            Item::raw(kind)
                        };
                        let key = (item.kind, item.provenance.map(|p| p.tick_crafted));
                        *expected_items.entry(key).or_insert(0) += 1;
                        book.deposit_item(who, item).unwrap();
                    }
                }
            }

            let initial = book.ledger_totals();
            let mut open_ids: Vec<(MarketParticipant, OrderId)> = Vec::new();
            let mut fills_buf = Vec::new();

            for step in 1..=500_u64 {
                let who = participants[rng.range(participants.len())];
                let action = rng.range(10);
                match action {
                    0..=3 => {
                        let kind = kinds[rng.range(kinds.len())];
                        let price = 5 + rng.range(45) as u64;
                        let qty = 1 + rng.range(4) as u32;
                        fills_buf.clear();
                        if let Ok((id, resting, _, _)) =
                            book.place_buy_order_into(who, kind, price, qty, step, &mut fills_buf)
                            && resting
                        {
                            open_ids.push((who, id));
                        }
                    }
                    4..=7 => {
                        let kind = kinds[rng.range(kinds.len())];
                        let matching_slots: Vec<usize> = book
                            .account(who)
                            .map(|acc| {
                                acc.items
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, item)| item.kind == kind)
                                    .map(|(i, _)| i)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !matching_slots.is_empty() {
                            let take = (1 + rng.range(3)).min(matching_slots.len());
                            let price = 5 + rng.range(45) as u64;
                            fills_buf.clear();
                            if let Ok((id, resting, _, _)) = book.place_sell_order_into(
                                who,
                                kind,
                                price,
                                &matching_slots[..take],
                                step,
                                &mut fills_buf,
                            ) && resting
                            {
                                open_ids.push((who, id));
                            }
                        }
                    }
                    8 => {
                        if !open_ids.is_empty() {
                            let pick = rng.range(open_ids.len());
                            let (owner, id) = open_ids.swap_remove(pick);
                            let _ = book.cancel_order(owner, id);
                        }
                    }
                    _ => {
                        // Occasionally adjust fee_bps within valid bounds; conservation still holds!
                        let new_fee = (rng.range(11) * 100) as u16;
                        book.set_config(MarketConfig {
                            fee_bps: new_fee,
                            resident_inventory_cap: Some(20),
                        })
                        .unwrap();
                    }
                }

                // Every single step must uphold double-entry & conservation invariants.
                book.check_invariants().unwrap();
                let totals = book.ledger_totals();
                assert_eq!(
                    totals.total_coins, initial.total_coins,
                    "seed {seed} step {step}"
                );
                assert_eq!(
                    totals.account_escrowed_coins, totals.order_escrowed_coins,
                    "seed {seed} step {step}"
                );
                assert_eq!(
                    totals.total_items, initial.total_items,
                    "seed {seed} step {step}"
                );
                for resident in 0..2 {
                    assert!(
                        book.resident_committed_items(resident) <= 20,
                        "resident cap violated on seed {seed} step {step}"
                    );
                }
            }

            // Exact provenance multiset conservation across all accounts & escrowed orders.
            let mut actual_items: BTreeMap<(ItemKind, Option<u64>), usize> = BTreeMap::new();
            for item in book.all_items() {
                let key = (item.kind, item.provenance.map(|p| p.tick_crafted));
                *actual_items.entry(key).or_insert(0) += 1;
            }
            assert_eq!(
                actual_items, expected_items,
                "seed {seed} provenance mismatch"
            );

            // Snapshot / restore round-trip equality.
            let digest_before = book.digest().unwrap();
            let saved = book.save().unwrap();
            let restored = OrderBook::restore(&saved).unwrap();
            assert_eq!(restored, book);
            assert_eq!(restored.digest().unwrap(), digest_before);
            assert_eq!(restored.save().unwrap(), saved);

            (digest_before, saved, book.ledger_totals())
        };

        // Repeated canonical digest equality across independent runs.
        let first = run(seed);
        let second = run(seed);
        assert_eq!(first, second);
    }
}

#[test]
fn order_book_partial_fills_cancel_refunds_and_self_trade_rejection() {
    let mut book = OrderBook::new(MarketConfig {
        fee_bps: 1_000, // 10%
        resident_inventory_cap: None,
    })
    .unwrap();
    let alice = MarketParticipant::Actor(0);
    let bob = MarketParticipant::Actor(1);
    let carol = MarketParticipant::Resident(0);

    book.deposit_coins(alice, 1_000).unwrap();
    book.deposit_coins(bob, 1_000).unwrap();
    for tick in 1..=3_u64 {
        book.deposit_item(
            bob,
            Item::crafted(ItemKind::Blade, Maker::Actor(1), tick, 3, 2),
        )
        .unwrap();
    }
    book.deposit_item(
        carol,
        Item::crafted(ItemKind::Blade, Maker::Actor(0), 4, 5, 5),
    )
    .unwrap();
    let start_totals = book.ledger_totals();

    // Alice posts a buy for 4 blades at 100 coins (400 escrowed).
    let buy = book
        .place_buy_order(alice, ItemKind::Blade, 100, 4, 10)
        .unwrap();
    assert!(buy.resting);
    assert_eq!(book.account(alice).unwrap().coins, 600);
    assert_eq!(book.account(alice).unwrap().escrowed_coins, 400);

    // Alice cannot cross her own resting buy order.
    book.deposit_item(alice, Item::raw(ItemKind::Reed)).unwrap();
    book.deposit_item(
        alice,
        Item::crafted(ItemKind::Blade, Maker::Actor(0), 5, 1, 1),
    )
    .unwrap();
    let before_self = book.digest().unwrap();
    assert_eq!(
        book.place_sell_order(alice, ItemKind::Blade, 90, &[1], 11),
        Err("Order would cross own resting order")
    );
    assert_eq!(book.digest().unwrap(), before_self);

    // Bob sells 2 blades at 80: executes against Alice's resting bid at 100 (partial fill).
    let sell_bob = book
        .place_sell_order(bob, ItemKind::Blade, 80, &[0, 2], 12)
        .unwrap();
    assert!(!sell_bob.resting);
    assert_eq!(sell_bob.filled_qty, 2);
    assert_eq!(sell_bob.fills[0].price_coins, 100);
    assert_eq!(sell_bob.fills[0].fee_coins, 10);
    assert_eq!(sell_bob.fills[0].item.provenance.unwrap().tick_crafted, 1);
    assert_eq!(sell_bob.fills[1].item.provenance.unwrap().tick_crafted, 3);
    assert_eq!(book.account(bob).unwrap().coins, 1_180);
    assert_eq!(book.fee_sink_coins(), 20);
    assert_eq!(book.order(buy.order_id).unwrap().remaining_qty, 2);
    assert_eq!(book.order(buy.order_id).unwrap().escrowed_coins, 200);

    // Alice cancels the remaining 2 units -> exact 200 coin refund.
    assert_eq!(book.cancel_order(alice, buy.order_id), Ok((200, 0)));
    assert_eq!(book.account(alice).unwrap().coins, 800);
    assert_eq!(book.account(alice).unwrap().escrowed_coins, 0);

    // Carol cannot cancel Bob's order; unknown order rejected.
    let sell_rest = book
        .place_sell_order(bob, ItemKind::Blade, 150, &[0], 13)
        .unwrap();
    assert!(sell_rest.resting);
    assert_eq!(
        book.cancel_order(carol, sell_rest.order_id),
        Err("Not order owner")
    );
    assert_eq!(book.cancel_order(bob, 999_999), Err("Unknown order"));

    let end_totals = book.ledger_totals();
    // Alice received 2 extra items deposited mid-test above, so check delta == 2.
    assert_eq!(end_totals.total_coins, start_totals.total_coins);
    assert_eq!(end_totals.total_items, start_totals.total_items + 2);
    assert!(book.valid());
}

#[test]
fn simulation_preserves_legacy_bytes_and_persists_memory_and_order_book() {
    let id = RegionId {
        seed: 42,
        x: 0,
        z: 0,
    };
    let bundle = generate(id).unwrap();

    // 1. Legacy parity: untouched memory bank and order book are omitted from both
    //    Simulation and Atlas saves.
    let mut legacy_sim = Simulation::new(&bundle, 2).unwrap();
    for _ in 0..120 {
        legacy_sim.step(&[RegionIntent::Gather]).unwrap();
    }
    let legacy_bytes = legacy_sim.save().unwrap();
    let legacy_str = std::str::from_utf8(&legacy_bytes).unwrap();
    assert!(!legacy_str.contains("npc_memories"));
    assert!(!legacy_str.contains("order_book"));
    assert_eq!(
        Simulation::restore(&bundle, &legacy_bytes)
            .unwrap()
            .digest()
            .unwrap(),
        legacy_sim.digest().unwrap()
    );

    let mut legacy_atlas = Atlas::new(42, 1, generate).unwrap();
    legacy_atlas.step(&[RegionIntent::Gather]).unwrap();
    let legacy_atlas_bytes = legacy_atlas.save().unwrap();
    let legacy_atlas_str = std::str::from_utf8(&legacy_atlas_bytes).unwrap();
    assert!(!legacy_atlas_str.contains("npc_memories"));
    assert!(!legacy_atlas_str.contains("order_book"));

    // 2. Active usage inside Simulation: record memory, trade on order book,
    //    step across GOSSIP_INTERVAL_TICKS, save & restore, and verify bit-identical continuation.
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    assert!(sim.residents().len() >= 2);

    sim.configure_order_book(MarketConfig {
        fee_bps: 300,
        resident_inventory_cap: Some(12),
    })
    .unwrap();
    sim.deposit_market_coins(MarketParticipant::Actor(0), 500)
        .unwrap();
    sim.deposit_market_item(MarketParticipant::Resident(0), Item::raw(ItemKind::Clay))
        .unwrap();

    // Resident 0 posts sell at 40; Actor 0 buys at 50 -> fills at 40 and records MarketTrade memory.
    let sell = sim
        .submit_order_book_command(&OrderCommand::PlaceSell {
            owner: MarketParticipant::Resident(0),
            item_kind: ItemKind::Clay,
            limit_price: 40,
            item_indices: vec![0],
        })
        .unwrap();
    assert!(matches!(
        sell,
        OrderOutcome::Placed(OrderReceipt { resting: true, .. })
    ));

    let buy = sim
        .submit_order_book_command(&OrderCommand::PlaceBuy {
            owner: MarketParticipant::Actor(0),
            item_kind: ItemKind::Clay,
            limit_price: 50,
            quantity: 1,
        })
        .unwrap();
    assert!(matches!(
        buy,
        OrderOutcome::Placed(OrderReceipt {
            resting: false,
            filled_qty: 1,
            ..
        })
    ));
    assert_eq!(sim.npc_memories().ring(0).unwrap().len(), 1);
    assert_eq!(
        sim.npc_memories()
            .ring(0)
            .unwrap()
            .newest()
            .unwrap()
            .event
            .kind(),
        MemoryEventKind::MarketTrade
    );

    // Record a bridge repair memory on resident 0 and step across gossip ticks.
    sim.record_npc_memory(
        0,
        MemorySubject::Actor(1),
        MemoryEvent::BridgeRepair {
            carrier: Actor::A,
            maker: Some(Actor::B),
        },
        1_000,
    )
    .unwrap();
    for _ in 0..GOSSIP_INTERVAL_TICKS {
        sim.step(&[]).unwrap();
    }

    let before_digest = sim.digest().unwrap();
    let saved = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &saved).unwrap();
    assert_eq!(restored.digest().unwrap(), before_digest);
    assert_eq!(restored.save().unwrap(), saved);

    // Continued stepping from live vs restored simulation stays bit-identical.
    for _ in 0..60 {
        sim.step(&[]).unwrap();
        restored.step(&[]).unwrap();
    }
    assert_eq!(sim.digest().unwrap(), restored.digest().unwrap());

    // Tampering with order book fee_bps over the cap or digest fails restore cleanly.
    let mut tampered = saved.clone();
    if let Some(pos) = tampered.windows(3).position(|w| w == b"300") {
        tampered[pos..pos + 3].copy_from_slice(b"301");
        assert!(Simulation::restore(&bundle, &tampered).is_err());
    }
}

#[test]
fn gossip_preallocation_covers_growth_first_build_reuse_and_rebuild() {
    // Cross a word boundary and require every directed transfer. Reserving
    // only the difference in capacities leaves the empty scratch vector short.
    let mut bank = ResidentMemoryBank::new();
    bank.preallocate_for_residents(64);
    bank.preallocate_for_residents(65);
    let mut positions = [pos(0, 0); 65];
    for (tick, elevation) in [(1, 0), (2, 999), (3, 1_000)] {
        positions[64].0[1] = elevation;
        for slot in 0..positions.len() {
            bank.record_firsthand(
                slot,
                tick,
                MemorySubject::Actor(slot),
                MemoryEvent::HelpedTask,
                1_000,
            )
            .unwrap();
        }
        let (delivered, used) =
            allocated(|| bank.propagate_gossip(&positions, tick, GOSSIP_HEARING_RADIUS_MM));
        assert_eq!(used.calls, 0, "tick {tick} allocated {used:?}");
        assert_eq!(delivered, 65 * 64);
    }
}

#[test]
fn hot_paths_allocate_zero_heap_once_warm() {
    // 1. Ring buffer record + wraparound eviction: strictly 0 heap allocations.
    let mut ring = ResidentMemoryRing::new();
    let (_, ring_used) = allocated(|| {
        for tick in 0..64_u64 {
            let mem = EpisodicMemory::firsthand(
                tick,
                MemorySubject::Actor(0),
                MemoryEvent::HelpedTask,
                400,
            )
            .unwrap();
            ring.record(mem).unwrap();
        }
        ring.prune_decayed(u64::MAX)
    });
    assert_eq!(ring_used.calls, 0, "ring buffer allocated {ring_used:?}");

    // 2. Spatial gossip propagation once preallocated: strictly 0 heap allocations.
    let mut bank = ResidentMemoryBank::new();
    let residents = 16;
    bank.preallocate_for_residents(residents);
    let positions: Vec<PositionMm> = (0..residents).map(|i| pos((i as i32) * 1_000, 0)).collect();
    bank.record_firsthand(
        0,
        10,
        MemorySubject::Actor(0),
        MemoryEvent::HelpedTask,
        1_000,
    )
    .unwrap();
    let (_, gossip_used) = allocated(|| {
        for step in 1..=10_u64 {
            bank.propagate_gossip(
                &positions,
                step * GOSSIP_INTERVAL_TICKS,
                GOSSIP_HEARING_RADIUS_MM,
            );
        }
    });
    assert_eq!(gossip_used.calls, 0, "gossip allocated {gossip_used:?}");

    // 3. Order book matching into a preallocated fills buffer (resting ask already present,
    //    buyer account already present with capacity): 0 allocations during match execution.
    let mut book = OrderBook::new(MarketConfig::default()).unwrap();
    book.preallocate_scratch(16);
    let buyer = MarketParticipant::Actor(0);
    let seller = MarketParticipant::Actor(1);
    book.deposit_coins(buyer, 100_000).unwrap();
    book.deposit_coins(seller, 0).unwrap();
    for _ in 0..32 {
        book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
    }
    // Pre-reserve buyer items buffer by depositing & withdrawing once.
    for _ in 0..32 {
        book.deposit_item(buyer, Item::raw(ItemKind::Ore)).unwrap();
    }
    for _ in 0..32 {
        book.withdraw_item(buyer, 0).unwrap();
    }
    // Place 16 resting asks of 1 item each (warm the BTreeMap/BTreeSet).
    let mut fills = Vec::with_capacity(32);
    for i in 0..16_u64 {
        book.place_sell_order_into(seller, ItemKind::Ore, 10 + i, &[0], i + 1, &mut fills)
            .unwrap();
    }
    // Now sweep 8 of those resting asks in one buy order (full fill, no new resting order):
    // should perform 0 heap allocations!
    fills.clear();
    let (res, match_used) =
        allocated(|| book.place_buy_order_into(buyer, ItemKind::Ore, 25, 8, 100, &mut fills));
    assert_eq!(res.unwrap().2, 8);
    assert_eq!(
        match_used.calls, 0,
        "order book sweep allocated {match_used:?}"
    );
}

#[test]
#[ignore = "opt-in performance measurement, run with --release -- --ignored --nocapture"]
fn profile_npc_memory_and_order_book() {
    // Profile 1: 1,000 spatial gossip ticks across 16 residents.
    let mut bank = ResidentMemoryBank::new();
    let residents = 16;
    bank.preallocate_for_residents(residents);
    let positions: Vec<PositionMm> = (0..residents)
        .map(|i| pos((i as i32 % 4) * 3_000, (i as i32 / 4) * 3_000))
        .collect();
    for r in 0..residents {
        bank.record_firsthand(
            r,
            r as u64 + 1,
            MemorySubject::Actor(r % 2),
            MemoryEvent::HelpedTask,
            800,
        )
        .unwrap();
    }
    let start = Instant::now();
    let (_, gossip_heap) = allocated(|| {
        for t in 1..=1_000_u64 {
            bank.propagate_gossip(
                &positions,
                t * GOSSIP_INTERVAL_TICKS,
                GOSSIP_HEARING_RADIUS_MM,
            );
        }
    });
    let gossip_us = start.elapsed().as_secs_f64() * 1e6 / 1_000.0;
    println!(
        "gossip (16 residents, 1000 ticks): {gossip_us:.3} us/tick, heap calls={}, bytes={}",
        gossip_heap.calls, gossip_heap.bytes
    );

    // Profile 2: 1,000 order book place/match/cancel cycles.
    let mut book = OrderBook::new(MarketConfig::default()).unwrap();
    book.preallocate_scratch(16);
    let buyer = MarketParticipant::Actor(0);
    let seller = MarketParticipant::Actor(1);
    book.deposit_coins(buyer, 10_000_000).unwrap();
    book.deposit_coins(seller, 0).unwrap();
    for _ in 0..1_000 {
        book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
    }
    let mut fills = Vec::with_capacity(16);
    let start = Instant::now();
    let (_, book_heap) = allocated(|| {
        for tick in 1..=1_000_u64 {
            fills.clear();
            book.place_sell_order_into(seller, ItemKind::Ore, 50, &[0], tick, &mut fills)
                .unwrap();
            book.place_buy_order_into(buyer, ItemKind::Ore, 50, 1, tick, &mut fills)
                .unwrap();
        }
    });
    let order_us = start.elapsed().as_secs_f64() * 1e6 / 2_000.0;
    println!(
        "order_book (2000 place+match ops): {order_us:.3} us/op, heap calls={}, bytes={}",
        book_heap.calls, book_heap.bytes
    );
}
