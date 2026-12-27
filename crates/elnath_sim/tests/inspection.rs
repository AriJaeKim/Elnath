use elnath_sim::{
    RegionId, RegionIntent, Simulation, WorldBundle,
    inspect::{Entity, EntityPage, Kind, LogFilter, MAX_PAGE_LIMIT, PlaytestPlan},
};
use elnath_worldgen::generate;
use std::cell::Cell;

const ID: RegionId = RegionId {
    seed: 42,
    x: 0,
    z: 0,
};

#[test]
fn pages_use_live_slots_and_never_change_checkpoints() {
    let bundle = generate(ID).unwrap();
    let mut observed = Simulation::new(&bundle, 1).unwrap();
    let mut baseline = Simulation::new(&bundle, 1).unwrap();
    for tick in 0..=60 {
        if tick > 0 {
            observed.step(&[RegionIntent::Gather]).unwrap();
            baseline.step(&[RegionIntent::Gather]).unwrap();
        }
        if ![0, 1, 30, 60].contains(&tick) {
            continue;
        }
        let read = |cursor, limit| EntityPage::read(&observed, &bundle, cursor, limit).unwrap();
        let all = read(0, MAX_PAGE_LIMIT);
        assert_eq!(all.tick, tick);
        assert_eq!(all.region, ID);
        assert_eq!(all.state_hash, baseline.digest().unwrap());
        let population = observed.residents().len();
        let orders = (0..population)
            .filter(|&slot| observed.commission(slot).is_some())
            .count();
        assert!(population > 0 && orders > 0);
        assert_eq!(all.total, 2 + 2 * population + orders);
        assert!(matches!(all.items[0], Entity::Region { .. }));
        assert!(
            matches!(all.items[1], Entity::Actor {slot:0, inventory_count,..} if inventory_count==usize::from(tick==60))
        );
        assert!(
            matches!(all.items[2], Entity::Resident {slot:0,position,..} if position==observed.residents()[0].position())
        );
        assert!(matches!(
            all.items[2 + population],
            Entity::Building { slot: 0, .. }
        ));
        assert!(matches!(all.items.last(), Some(Entity::Commission { .. })));
        let mut cursor = 0;
        let mut rows = Vec::new();
        loop {
            let part = read(cursor, 7);
            assert_eq!((part.cursor, part.total), (cursor, all.total));
            rows.extend(part.items);
            let Some(next) = part.next_cursor else { break };
            assert_eq!(next, cursor + 7);
            cursor = next;
        }
        assert_eq!(
            serde_json::to_vec(&rows).unwrap(),
            serde_json::to_vec(&all.items).unwrap()
        );
        assert_eq!(read(0, 0).next_cursor, Some(1));
        assert!(read(usize::MAX, 2).items.is_empty());
        assert_eq!(observed.save().unwrap(), baseline.save().unwrap());
    }
    let many = Simulation::new(&bundle, MAX_PAGE_LIMIT + 1).unwrap();
    let capped = EntityPage::read(&many, &bundle, 0, usize::MAX).unwrap();
    assert_eq!(capped.items.len(), MAX_PAGE_LIMIT);
    assert_eq!(capped.next_cursor, Some(MAX_PAGE_LIMIT));
    let mut forged = bundle.clone();
    forged.region.id.x = 1;
    assert!(EntityPage::read(&many, &forged, 0, 1).is_err());
    assert!(EntityPage::read(&many, &WorldBundle::new(forged.region).unwrap(), 0, 1).is_err());

    let bytes = observed.save().unwrap();
    let restored = Simulation::restore(&bundle, &bytes).unwrap();
    assert_eq!(restored.save().unwrap(), bytes);
    let mut damaged: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    damaged[1]["tick"] = 61.into();
    assert!(matches!(
        Simulation::restore(&bundle, &serde_json::to_vec(&damaged).unwrap()),
        Err("Checkpoint digest mismatch")
    ));
}

#[test]
fn log_filters_precede_pagination_and_probes_see_only_committed_ticks() {
    let report = PlaytestPlan::parse(
        br#"{
        "seed":42,"actors":2,"max_ticks":4,
        "steps":[{"tick":1,"inputs":["Gather",{"Move":[1,0,0]}]},
                 {"tick":2,"inputs":["Gather","Gather"]},
                 {"tick":4,"inputs":[{"Move":[0,0,0]},"Gather"]}],
        "log_ticks":[0,1,3,4],"hierarchy_ticks":[4],
        "filter":{"actor":1,"kind":"gather","min_tick":2,"max_tick":4},"limit":1
    }"#,
    )
    .unwrap()
    .run_playtest(generate)
    .unwrap();
    assert_eq!(report.hierarchy[0].state_hash, report.state_hash);
    assert_eq!(report.receipt_count, 6);
    assert_eq!(report.by_kind[&Kind::Gather], 4);
    assert_eq!(
        report.logs.iter().map(|p| p.total).collect::<Vec<_>>(),
        [0, 0, 1, 2]
    );
    assert_eq!(report.logs[3].next_cursor, Some(1));
    let read = |filter| report.receipts.query(&filter, 0, 100);
    let all = read(LogFilter::default());
    assert_eq!(
        all.items
            .iter()
            .map(|r| (r.tick, r.actor))
            .collect::<Vec<_>>(),
        [(1, 0), (1, 1), (2, 0), (2, 1), (4, 0), (4, 1)]
    );
    assert_eq!(
        read(LogFilter {
            min_tick: Some(2),
            max_tick: Some(2),
            ..Default::default()
        })
        .total,
        2
    );
    assert_eq!(
        read(LogFilter {
            actor: Some(0),
            ..Default::default()
        })
        .total,
        3
    );
    assert_eq!(
        read(LogFilter {
            kind: Some(Kind::Move),
            ..Default::default()
        })
        .total,
        2
    );
    assert_eq!(
        read(LogFilter {
            kind: Some(Kind::Gift),
            ..Default::default()
        })
        .total,
        0
    );
    let last = report.receipts.query(
        &LogFilter {
            actor: Some(1),
            kind: Some(Kind::Gather),
            ..Default::default()
        },
        1,
        1,
    );
    assert_eq!((last.items[0].tick, last.next_cursor), (4, None));
}

#[test]
fn playtest_checks_coordinates_and_integrity_on_both_passes() {
    let plan = PlaytestPlan::parse(br#"{"seed":42,"max_ticks":1,"steps":[]}"#).unwrap();
    for bad_pass in 1..=2 {
        for wrong_id in [false, true] {
            let calls = Cell::new(0);
            let error = plan
                .run_playtest(|mut id| {
                    calls.set(calls.get() + 1);
                    if calls.get() == bad_pass && wrong_id {
                        id.x += 1;
                    }
                    let mut world = generate(id)?;
                    if calls.get() == bad_pass && !wrong_id {
                        world.region.settlement.buildings[0].resident.name.push('!');
                    }
                    Ok::<_, Box<dyn std::error::Error>>(world)
                })
                .unwrap_err();
            assert_eq!(calls.get(), bad_pass);
            assert_eq!(
                error,
                if wrong_id {
                    "Unexpected region"
                } else {
                    "Invalid region or population"
                }
            );
        }
    }
}

#[test]
fn independent_generation_detects_replay_divergence() {
    let calls = Cell::new(0);
    let plan = PlaytestPlan::parse(br#"{"seed":42,"max_ticks":1,"steps":[]}"#).unwrap();
    let error = plan
        .run_playtest(|id| {
            let mut region = generate(id)?.region;
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                region.settlement.buildings[0].resident.name.push('!');
            }
            Ok::<_, Box<dyn std::error::Error>>(WorldBundle::new(region)?)
        })
        .unwrap_err();
    assert_eq!(calls.get(), 2);
    assert_eq!(error, "Replay state hash mismatch");
}
