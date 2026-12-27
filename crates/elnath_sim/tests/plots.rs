//! Acceptance tests for Live-Wiring Slice 2C: Tea Plots & Hydrology.
use elnath_core::agronomy::{Cultivar, GrowthStage, HONZU_SHADE_MIN_BP};
use elnath_sim::*;
use elnath_worldgen::{generate, hydrology::HydrologyBake};
use std::time::Instant;

const STRIDE: i32 = MM_PER_TICK as i32;

/// Compact deterministic 17x17 (32 m x 32 m) sloped valley region with a dry
/// settlement edge, road, and shallow brook so active-vs-dormant multi-day
/// `Atlas` stepping runs quickly while exercising real `HydrologyBake` flow
/// accumulation, `Shore` filtering, road/building exclusion, and border crossing.
fn satoyama_valley(id: RegionId) -> Result<WorldBundle, &'static str> {
    let side: usize = 17;
    let spacing_mm: u32 = 2_000;
    let mut heights_mm = vec![0i32; side * side];
    let mut water_mm = vec![None; side * side];
    for z in 0..side {
        for x in 0..side {
            // Gentle valley sloping toward the creek along x == 5, keeping
            // terraces level (<= 250 mm step) and dry on the eastern bank.
            let dist_from_creek = x.abs_diff(5) as i32;
            let north_slope = (side - 1 - z) as i32 * 80;
            let h = 2_000 + dist_from_creek * 180 + north_slope;
            let idx = z * side + x;
            heights_mm[idx] = h;
            if x == 5 && (2..14).contains(&z) {
                // Shallow brook at creek bottom so Shore::submerged is exercised.
                heights_mm[idx] = 1_600;
                water_mm[idx] = Some(1_850);
            }
        }
    }
    let home = LotId {
        region: id,
        slot: 0,
    };
    let building = Building {
        id: home,
        base: PositionMm([26_000, heights_mm[13 * side + 13], 26_000]),
        kind: BuildingKind::Cottage,
        size_mm: [2_000, 3_000, 2_000],
        layers: Vec::new(),
        resident: elnath_core::Resident {
            npc: Npc {
                id: NpcId::Resident(home),
                personality: Personality::Patient,
                background: Background::HillFarmer,
                motivation: Motivation::FeedNeighbours,
                memories: vec![Memory::Settled(home)],
            },
            name: "Ren".to_string(),
            secondary_trait: Personality::Cautious,
            history: "Tends terraced tea plots.".to_string(),
            daily_drive: "Watches the morning mist.".to_string(),
            home,
            workplace: home,
        },
    };
    let road = Paving {
        centre: PositionMm([20_000, heights_mm[8 * side + 10], 16_000]),
        size_xz_mm: [2_000, 20_000],
    };
    let centre_y = heights_mm[11 * side + 11];
    WorldBundle::new(Region {
        schema: REGION_SCHEMA,
        generator: REGION_GENERATOR,
        id,
        side: side as u16,
        spacing_mm,
        heights_mm,
        water_mm,
        biome_weights: vec![[255, 0, 0, 0]; side * side],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([22_000, centre_y, 22_000]),
            roads: vec![road],
            plaza: None,
            buildings: vec![building],
        },
    })
    .map_err(|_| "Failed to build valley bundle")
}

/// Enable `living_rev = 1` on `atlas` and its loaded regions.
fn living_atlas(
    seed: u64,
    actors: usize,
    source: fn(RegionId) -> Result<WorldBundle, &'static str>,
) -> Atlas {
    let mut atlas = Atlas::new(seed, actors, source).unwrap();
    atlas.step(&[]).unwrap();
    atlas.enable_living();
    atlas
}

fn step_toward(cur: PositionMm, target: PositionMm) -> [i16; 3] {
    let dx = target.0[0] - cur.0[0];
    let dz = target.0[2] - cur.0[2];
    let dist_sq = i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz);
    if dist_sq == 0 {
        return [0, 0, 0];
    }
    let dist = dist_sq.isqrt();
    let step = i64::from(STRIDE).min(dist);
    [
        (dx as i64 * step / dist) as i16,
        0,
        (dz as i64 * step / dist) as i16,
    ]
}

fn walk_sim_actor_to(sim: &mut Simulation, actor: usize, target: PositionMm) {
    let actors = sim.living().rev; // keep borrow clean
    let _ = actors;
    let count = (0..16).take_while(|&i| sim.actor(i).is_some()).count();
    for _ in 0..2_000 {
        let cur = sim.actor(actor).unwrap();
        let dx = i64::from(cur.0[0]) - i64::from(target.0[0]);
        let dz = i64::from(cur.0[2]) - i64::from(target.0[2]);
        if dx * dx + dz * dz <= 1_200_i64.pow(2) {
            return;
        }
        let mut intents = vec![RegionIntent::Move([0; 3]); count];
        intents[actor] = RegionIntent::Move(step_toward(cur, target));
        sim.step(&intents).unwrap();
    }
    panic!(
        "actor {actor} failed to reach {target:?}; ended at {:?}",
        sim.actor(actor)
    );
}

fn walk_atlas_actor0_to(atlas: &mut Atlas, target: PositionMm) {
    for _ in 0..2_000 {
        let (_, cur) = atlas.whereabouts(0).unwrap();
        let dx = i64::from(cur.0[0]) - i64::from(target.0[0]);
        let dz = i64::from(cur.0[2]) - i64::from(target.0[2]);
        if dx * dx + dz * dz <= 1_200_i64.pow(2) {
            return;
        }
        let delta = step_toward(cur, target);
        atlas.step(&[RegionIntent::Move(delta)]).unwrap();
    }
    panic!("atlas actor 0 failed to reach {target:?}");
}

fn walk_atlas_border(atlas: &mut Atlas, dir_x: i16) -> RegionCoord {
    let start_region = atlas.whereabouts(0).unwrap().0;
    for _ in 0..2_000 {
        let crossings = atlas
            .step(&[RegionIntent::Move([dir_x * STRIDE as i16, 0, 0])])
            .unwrap();
        if let Some(c) = crossings
            .into_iter()
            .find(|c| c.actor == 0 && c.outcome.is_ok())
        {
            assert_ne!(c.to, start_region);
            return c.to;
        }
    }
    panic!("failed to cross border from {start_region:?} with dir_x={dir_x}");
}

#[test]
fn planted_tea_matures_at_the_same_day_active_and_dormant() {
    let mut base = living_atlas(7, 1, satoyama_valley);
    let site0 = base.region([0, 0]).unwrap().plot_site_position(0).unwrap();
    walk_atlas_actor0_to(&mut base, site0);

    // Plant Asatsuyu, water, and mulch on day 0.
    base.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Plant(Cultivar::Asatsuyu),
    }])
    .unwrap();
    base.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Water,
    }])
    .unwrap();
    base.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Mulch,
    }])
    .unwrap();
    let planted_save = base.save().unwrap();

    // Branch A: stay active in [0, 0] and step tick-by-tick until FlushReady.
    let mut active = Atlas::restore(satoyama_valley, &planted_save).unwrap();
    let mut active_maturity_day = None;
    for _day in 1..=20 {
        let target_tick = (active.clock().day + 1) * DAY_TICKS;
        while active.tick() < target_tick {
            active.step(&[]).unwrap();
        }
        let tea = active.region([0, 0]).unwrap().living().plots.plots[&0];
        if tea.stage() == GrowthStage::FlushReady {
            active_maturity_day = Some(active.clock().day);
            break;
        }
    }
    let maturity_day =
        active_maturity_day.expect("tea plot should reach FlushReady within 20 days");
    assert!(maturity_day >= 2, "maturity should take multiple days");
    let active_at_maturity = active.region([0, 0]).unwrap().living().plots.plots[&0];
    let active_maturity_tick = active.tick();

    // Branch B1: leave [0, 0] dormant until `maturity_day - 1`, return and confirm NOT yet ready.
    let mut dormant_early = Atlas::restore(satoyama_valley, &planted_save).unwrap();
    let east = walk_atlas_border(&mut dormant_early, 1);
    assert_eq!(east, [1, 0]);
    assert!(matches!(
        dormant_early.status([0, 0]),
        Some(RegionStatus::Dormant { .. })
    ));
    dormant_early.unload_dormant();
    assert_eq!(dormant_early.dormant_loaded(), 0);
    let pre_maturity_tick = (maturity_day - 1) * DAY_TICKS + 60;
    while dormant_early.tick() < pre_maturity_tick {
        dormant_early.step(&[]).unwrap();
    }
    let returned = walk_atlas_border(&mut dormant_early, -1);
    assert_eq!(returned, [0, 0]);
    assert_eq!(dormant_early.clock().day, maturity_day - 1);
    let early_plot = dormant_early.region([0, 0]).unwrap().living().plots.plots[&0];
    assert_ne!(
        early_plot.stage(),
        GrowthStage::FlushReady,
        "dormant plot must not mature earlier than active plot"
    );

    // Branch B2: leave [0, 0] dormant across the exact maturity midnight, then return!
    let mut dormant = Atlas::restore(satoyama_valley, &planted_save).unwrap();
    walk_atlas_border(&mut dormant, 1);
    assert!(matches!(
        dormant.status([0, 0]),
        Some(RegionStatus::Dormant { .. })
    ));
    dormant.unload_dormant();
    while dormant.tick() < active_maturity_tick {
        dormant.step(&[]).unwrap();
    }
    let returned = walk_atlas_border(&mut dormant, -1);
    assert_eq!(returned, [0, 0]);
    assert_eq!(dormant.clock().day, maturity_day);
    let dormant_plot = dormant.region([0, 0]).unwrap().living().plots.plots[&0];
    assert_eq!(dormant_plot.stage(), GrowthStage::FlushReady);
    assert_eq!(
        dormant_plot, active_at_maturity,
        "dormant fast-forward and active day-by-day stepping must produce identical TeaPlot state"
    );
}

#[test]
fn only_the_owner_harvests() {
    let bundle = satoyama_valley(RegionId {
        seed: 11,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 2).unwrap();

    // Rev-0 gate: TendPlot returns Err(NOT_YET_IMPLEMENTED) until living_rev >= 1.
    assert_eq!(sim.living_rev(), 0);
    assert_eq!(
        sim.check(
            0,
            RegionIntent::TendPlot {
                plot: 0,
                action: PlotAction::Plant(Cultivar::Gokou),
            }
        ),
        Err(NOT_YET_IMPLEMENTED)
    );

    sim.enable_living();
    let site0 = sim.plot_site_position(0).unwrap();

    // Out-of-reach planting is rejected before walking up to the site.
    assert_eq!(
        sim.check(
            0,
            RegionIntent::TendPlot {
                plot: 0,
                action: PlotAction::Plant(Cultivar::Gokou),
            }
        ),
        Err("Move closer to the tea plot")
    );

    walk_sim_actor_to(&mut sim, 0, site0);
    walk_sim_actor_to(&mut sim, 1, site0);

    // Actor 0 plants and applies shade cloth.
    sim.step(&[
        RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Plant(Cultivar::Gokou),
        },
        RegionIntent::Move([0; 3]),
    ])
    .unwrap();
    assert_eq!(sim.plot_owner(0), Some(0));

    // Actor 1 cannot tend or plant over actor 0's plot.
    for action in [
        PlotAction::Plant(Cultivar::Yabukita),
        PlotAction::Water,
        PlotAction::Mulch,
        PlotAction::Shade(true),
        PlotAction::Prune,
    ] {
        assert!(
            sim.check(1, RegionIntent::TendPlot { plot: 0, action })
                .is_err(),
            "non-owner actor 1 must be rejected for {action:?}"
        );
    }

    // Actor 0 tends (Shade(true), Water, Mulch) and steps to FlushReady.
    for action in [
        PlotAction::Shade(true),
        PlotAction::Water,
        PlotAction::Mulch,
    ] {
        sim.step(&[
            RegionIntent::TendPlot { plot: 0, action },
            RegionIntent::Move([0; 3]),
        ])
        .unwrap();
    }
    assert!(sim.living().plots.plots[&0].shade_bp() >= HONZU_SHADE_MIN_BP);

    for _ in 0..(20 * DAY_TICKS) {
        sim.step(&[]).unwrap();
        if sim.living().plots.plots[&0].stage() == GrowthStage::FlushReady {
            break;
        }
    }
    assert_eq!(
        sim.living().plots.plots[&0].stage(),
        GrowthStage::FlushReady
    );

    // Non-owner actor 1 is rejected on Harvest and crop remains FlushReady.
    let before = sim.living().plots.plots[&0];
    assert_eq!(
        sim.step(&[
            RegionIntent::Move([0; 3]),
            RegionIntent::TendPlot {
                plot: 0,
                action: PlotAction::Harvest,
            },
        ]),
        Err("Only the plot owner can tend this plot")
    );
    assert_eq!(sim.living().plots.plots[&0], before);

    // Owner actor 0 harvests cleanly -> resets to Vegetative, owner preserved.
    sim.step(&[
        RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Harvest,
        },
        RegionIntent::Move([0; 3]),
    ])
    .unwrap();
    let after = sim.living().plots.plots[&0];
    assert_eq!(after.stage(), GrowthStage::Vegetative);
    assert_eq!(sim.plot_owner(0), Some(0));
    assert_eq!(sim.region_board().plots.owner(0), Some(0));
}

#[test]
fn plot_sites_are_stable_across_restore() {
    for seed in [3u64, 8, 15] {
        let bundle = generate(RegionId { seed, x: 0, z: 0 }).unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        assert!(
            !sim.hydrology_cached(),
            "hydrology OnceLock must remain lazy until first use"
        );

        let sites_before = sim.plot_sites();
        assert!(sim.hydrology_cached());
        assert_eq!(
            sites_before.len(),
            MAX_REGION_PLOTS,
            "generated 65x65 seed {seed} should derive {MAX_REGION_PLOTS} plot sites"
        );

        // Verify parity with HydrologyBake::bake_region and site quality invariants.
        let direct_bake = HydrologyBake::bake_region(&bundle.region).unwrap();
        assert_eq!(sim.hydrology(), &direct_bake);

        for &(slot, pos, flow_acc, bonus) in &sites_before {
            assert!(usize::from(slot) < MAX_REGION_PLOTS);
            assert!(flow_acc >= 1);
            assert!(bonus <= 2_000);
            // Site must be dry (not submerged in region water).
            let gx = (pos.0[0] / bundle.region.spacing_mm as i32) as usize;
            let gz = (pos.0[2] / bundle.region.spacing_mm as i32) as usize;
            let idx = gz * usize::from(bundle.region.side) + gx;
            assert!(
                bundle.region.water_mm[idx].is_none(),
                "seed {seed} plot {slot} fell on submerged sample"
            );
            assert_eq!(pos.0[1], bundle.region.heights_mm[idx]);
            // Site must be outside every building and every road/plaza.
            for b in &bundle.region.settlement.buildings {
                let hx = (b.size_mm[0] / 2) as i32;
                let hz = (b.size_mm[2] / 2) as i32;
                let inside = pos.0[0] >= b.base.0[0] - hx
                    && pos.0[0] <= b.base.0[0] + hx
                    && pos.0[2] >= b.base.0[2] - hz
                    && pos.0[2] <= b.base.0[2] + hz;
                assert!(!inside, "seed {seed} plot {slot} overlapped building");
            }
            for road in &bundle.region.settlement.roads {
                let hx = (road.size_xz_mm[0] / 2) as i32;
                let hz = (road.size_xz_mm[1] / 2) as i32;
                let inside = pos.0[0] >= road.centre.0[0] - hx
                    && pos.0[0] <= road.centre.0[0] + hx
                    && pos.0[2] >= road.centre.0[2] - hz
                    && pos.0[2] <= road.centre.0[2] + hz;
                assert!(!inside, "seed {seed} plot {slot} overlapped road");
            }
            if let Some(plaza) = &bundle.region.settlement.plaza {
                let hx = (plaza.size_xz_mm[0] / 2) as i32;
                let hz = (plaza.size_xz_mm[1] / 2) as i32;
                let inside = pos.0[0] >= plaza.centre.0[0] - hx
                    && pos.0[0] <= plaza.centre.0[0] + hx
                    && pos.0[2] >= plaza.centre.0[2] - hz
                    && pos.0[2] <= plaza.centre.0[2] + hz;
                assert!(!inside, "seed {seed} plot {slot} overlapped plaza");
            }
        }

        // Save, restore, and confirm derived sites are bit-for-bit identical.
        sim.enable_living();
        let saved = sim.save().unwrap();
        let restored = Simulation::restore(&bundle, &saved).unwrap();
        assert!(!restored.hydrology_cached());
        assert_eq!(restored.plot_sites(), sites_before);
    }
}

#[test]
fn hydrology_never_enters_a_save() {
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let sim = Simulation::new(&bundle, 1).unwrap();

    // Save BEFORE triggering hydrology on rev-0.
    let rev0_before = sim.save().unwrap();

    // Trigger hydrology bake & plot site derivation on rev-0.
    let sites = sim.plot_sites();
    assert_eq!(sites.len(), MAX_REGION_PLOTS);
    assert!(sim.hydrology_cached());

    // Rev-0 save MUST remain byte-identical (0 bytes added!).
    let rev0_after = sim.save().unwrap();
    assert_eq!(rev0_before, rev0_after);

    // Enable living + plant a plot and inspect the serialized save JSON.
    let valley_bundle = satoyama_valley(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut living_sim = Simulation::new(&valley_bundle, 1).unwrap();
    living_sim.enable_living();
    let site0 = living_sim.plot_site_position(0).unwrap();
    walk_sim_actor_to(&mut living_sim, 0, site0);
    living_sim
        .step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Plant(Cultivar::Samidori),
        }])
        .unwrap();
    let living_save = living_sim.save().unwrap();
    let living_json = String::from_utf8(living_save.clone()).unwrap();

    for forbidden in [
        "hydrology",
        "flow_acc",
        "flow_dir",
        "filled_mm",
        "strahler",
        "watermill",
        "stream_bonus",
        "plot_sites",
    ] {
        assert!(
            !living_json.contains(forbidden),
            "derived hydrology token {forbidden:?} leaked into save"
        );
    }

    // Restoring the save succeeds with an uninitialized hydrology cache and matches digest.
    let restored = Simulation::restore(&valley_bundle, &living_save).unwrap();
    assert!(!restored.hydrology_cached());
    assert_eq!(restored.save().unwrap(), living_save);
    assert_eq!(restored.digest().unwrap(), living_sim.digest().unwrap());

    // Also confirm Atlas save never contains hydrology fields after planting.
    let mut atlas = living_atlas(8, 1, satoyama_valley);
    let atlas_site0 = atlas.region([0, 0]).unwrap().plot_site_position(0).unwrap();
    walk_atlas_actor0_to(&mut atlas, atlas_site0);
    atlas
        .step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Plant(Cultivar::Yabukita),
        }])
        .unwrap();
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());
    let atlas_json = String::from_utf8(atlas.save().unwrap()).unwrap();
    for forbidden in ["hydrology", "flow_acc", "flow_dir", "filled_mm", "strahler"] {
        assert!(
            !atlas_json.contains(forbidden),
            "derived hydrology token {forbidden:?} leaked into atlas save"
        );
    }
}

#[test]
fn harvest_with_a_full_pack_keeps_the_crop() {
    let bundle = satoyama_valley(RegionId {
        seed: 19,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    let site0 = sim.plot_site_position(0).unwrap();
    walk_sim_actor_to(&mut sim, 0, site0);

    // Plant, water, mulch, and advance to FlushReady.
    sim.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Plant(Cultivar::Asatsuyu),
    }])
    .unwrap();
    sim.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Water,
    }])
    .unwrap();
    sim.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Mulch,
    }])
    .unwrap();

    for _ in 0..(20 * DAY_TICKS) {
        sim.step(&[]).unwrap();
        if sim.living().plots.plots[&0].stage() == GrowthStage::FlushReady {
            break;
        }
    }
    assert_eq!(
        sim.living().plots.plots[&0].stage(),
        GrowthStage::FlushReady
    );

    // Fill all 16 inventory slots via Gather.
    while !sim.inventory(0).unwrap().is_full() {
        sim.step(&[RegionIntent::Gather]).unwrap();
    }
    assert_eq!(sim.inventory(0).unwrap().items().len(), INVENTORY_SLOTS);
    assert!(sim.inventory(0).unwrap().is_full());

    // Harvest with a full pack MUST be rejected and keep the crop intact!
    let before_plot = sim.living().plots.plots[&0];
    let before_digest = sim.digest().unwrap();
    assert_eq!(
        sim.step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Harvest,
        }]),
        Err("Inventory full")
    );
    assert_eq!(sim.living().plots.plots[&0], before_plot);
    assert_eq!(sim.digest().unwrap(), before_digest);
    assert_eq!(
        sim.living().plots.plots[&0].stage(),
        GrowthStage::FlushReady
    );

    // Make room in the pack by walking to a cottage? Or even simpler: verify
    // that with 15/16 items (before filling the last slot), harvest succeeds!
    let mut sim_room = Simulation::new(&bundle, 1).unwrap();
    sim_room.enable_living();
    walk_sim_actor_to(&mut sim_room, 0, site0);
    sim_room
        .step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Plant(Cultivar::Asatsuyu),
        }])
        .unwrap();
    sim_room
        .step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Water,
        }])
        .unwrap();
    sim_room
        .step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Mulch,
        }])
        .unwrap();
    for _ in 0..(20 * DAY_TICKS) {
        sim_room.step(&[]).unwrap();
        if sim_room.living().plots.plots[&0].stage() == GrowthStage::FlushReady {
            break;
        }
    }
    while sim_room.inventory(0).unwrap().items().len() + 1 < INVENTORY_SLOTS {
        sim_room.step(&[RegionIntent::Gather]).unwrap();
    }
    assert!(!sim_room.inventory(0).unwrap().is_full());
    sim_room
        .step(&[RegionIntent::TendPlot {
            plot: 0,
            action: PlotAction::Harvest,
        }])
        .unwrap();
    assert_eq!(
        sim_room.living().plots.plots[&0].stage(),
        GrowthStage::Vegetative
    );
    // The leaf took the last slot, and the ungraded gathers kept theirs.
    let pack = sim_room.inventory(0).unwrap();
    assert!(pack.is_full());
    assert_eq!(pack.items()[INVENTORY_SLOTS - 1].kind, ItemKind::TeaLeaf);
    assert!(
        pack.items()[..INVENTORY_SLOTS - 1]
            .iter()
            .all(|item| item.kind != ItemKind::TeaLeaf)
    );
}

/// Plants a Gokou plot, tends it with or without the honzu cloth and picks it
/// on the first ready day. Returns the world and the leaf.
fn pick_gokou(shaded: bool) -> (Simulation, Item) {
    let bundle = satoyama_valley(RegionId {
        seed: 11,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    let site = sim.plot_site_position(0).unwrap();
    walk_sim_actor_to(&mut sim, 0, site);
    let tend = |action| [RegionIntent::TendPlot { plot: 0, action }];
    for action in [
        PlotAction::Plant(Cultivar::Gokou),
        PlotAction::Shade(shaded),
        PlotAction::Water,
        PlotAction::Mulch,
    ] {
        sim.step(&tend(action)).unwrap();
    }
    // An unripe plot gives nothing.
    assert_eq!(
        sim.step(&tend(PlotAction::Harvest)),
        Err("Tea plot is not ready to harvest")
    );
    // Both crops stand for the same days, long enough to grade the cloth.
    for _ in 0..(20 * DAY_TICKS) {
        sim.step(&[]).unwrap();
    }
    let crop = sim.living().plots.plots[&0];
    assert_eq!(crop.stage(), GrowthStage::FlushReady);
    let graded = crop.preview_harvest().unwrap();
    let skill = sim.skills(0).unwrap().xp(Skill::Foraging);
    let discipline = sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING);

    sim.step(&tend(PlotAction::Harvest)).unwrap();
    let leaf = Item::raw_with_purity(ItemKind::TeaLeaf, graded.purity);
    assert_eq!(sim.inventory(0).unwrap().items(), [leaf]);
    assert_eq!(sim.skills(0).unwrap().xp(Skill::Foraging), skill + 1);
    assert_eq!(
        sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING),
        discipline + 1
    );
    assert_eq!(
        sim.living().plots.plots[&0].stage(),
        GrowthStage::Vegetative
    );
    // One crop, one leaf.
    assert!(sim.check(0, tend(PlotAction::Harvest)[0]).is_err());
    (sim, leaf)
}

#[test]
fn a_harvest_yields_one_graded_leaf_and_shade_grades_it_higher() {
    let (sim, honzu) = pick_gokou(true);
    let (_, sencha) = pick_gokou(false);
    assert!(honzu.purity > sencha.purity, "{honzu:?} {sencha:?}");
    assert!(sencha.purity > 0);

    // The leaf and its grade survive a save.
    let bundle = satoyama_valley(RegionId {
        seed: 11,
        x: 0,
        z: 0,
    })
    .unwrap();
    let restored = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    assert_eq!(restored.inventory(0).unwrap().items(), [honzu]);
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
}

#[test]
fn hydrology_bake_region_timing_and_prune_flow() {
    // Measure real 65x65 HydrologyBake::bake_region duration (logged with --nocapture).
    let bundle = generate(RegionId {
        seed: 8,
        x: 0,
        z: 0,
    })
    .unwrap();
    let start = Instant::now();
    let bake = HydrologyBake::bake_region(&bundle.region).unwrap();
    let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(bake.cell_count(), 65 * 65);
    eprintln!("HydrologyBake::bake_region (65x65, seed 8): {elapsed_ms:.3} ms");

    // Verify Prune recovers an Overgrown plot cleanly to Vegetative.
    let valley = satoyama_valley(RegionId {
        seed: 23,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&valley, 1).unwrap();
    sim.enable_living();
    let site0 = sim.plot_site_position(0).unwrap();
    walk_sim_actor_to(&mut sim, 0, site0);
    sim.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Plant(Cultivar::Yabukita),
    }])
    .unwrap();
    sim.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Water,
    }])
    .unwrap();

    // Advance 46 days (Spring + Summer + Autumn, before Winter at day 48) -> Overgrown.
    for _ in 0..(46 * DAY_TICKS) {
        sim.step(&[]).unwrap();
        if sim.living().plots.plots[&0].stage() == GrowthStage::Overgrown {
            break;
        }
    }
    assert_eq!(sim.living().plots.plots[&0].stage(), GrowthStage::Overgrown);
    sim.step(&[RegionIntent::TendPlot {
        plot: 0,
        action: PlotAction::Prune,
    }])
    .unwrap();
    assert_eq!(
        sim.living().plots.plots[&0].stage(),
        GrowthStage::Vegetative
    );
}

#[test]
fn plots_valid_rejects_out_of_range_owner_slot() {
    use elnath_core::agronomy::TeaPlot;
    use elnath_sim::Plots;
    use std::collections::BTreeMap;

    let valid = Plots {
        plots: BTreeMap::from([(0, TeaPlot::new(Cultivar::Yabukita, 1))]),
        owners: BTreeMap::from([(0, 0)]),
    };
    assert!(valid.valid(1, 1));
    assert!(!valid.valid(0, 1));

    let out_of_bounds_owner = Plots {
        plots: BTreeMap::from([(0, TeaPlot::new(Cultivar::Yabukita, 1))]),
        owners: BTreeMap::from([(0, 2)]),
    };
    assert!(!out_of_bounds_owner.valid(2, 1));
    assert!(out_of_bounds_owner.valid(3, 1));
}
