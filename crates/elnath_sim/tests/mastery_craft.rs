//! Integration acceptance suite for Live-Wiring Slice 1B: Mastery Crafting.
#[path = "support/village.rs"]
#[allow(dead_code)]
mod village;

use RegionIntent::*;
use elnath_core::craft_session::{
    Catalyst, CraftSessionConfig, InputPurities, QuenchMedium, SMITH_QUENCH_START_MIN_DC,
    SessionStatus, StepOption, quick_craft,
};
use elnath_sim::*;
use village::*;

const SECOND: u64 = TICKS_PER_SECOND as u64;
const DAY_TICKS: u64 = DAY_SECONDS * SECOND;
/// South of the cottage wall: clay underfoot, the cottage within reach.
const CLAY_PIT: [i32; 2] = [11_000, 15_450];
/// One and a half metres east of the clay: reeds, the cottage still within reach.
const REED_BED: [i32; 2] = [12_500, 15_450];
/// South of the forge wall: ore underfoot, the forge within reach.
const ORE_SEAM: [i32; 2] = [21_000, 15_450];
/// Open ground far from both the cottage and the forge.
const OPEN_FIELD: [i32; 2] = [16_000, 22_000];

fn hamlet() -> WorldBundle {
    village(RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap()
}

fn potter() -> NpcId {
    hamlet().region.settlement.buildings[0].resident.id
}

fn walk(sim: &mut Simulation, route: &[[i32; 2]]) {
    for &point in route {
        let mut ticks = 0;
        while let Some(step) = toward(sim, point) {
            sim.step(&[step]).unwrap();
            ticks += 1;
            assert!(
                ticks < 20 * SECOND,
                "stuck at {:?} walking to {point:?}",
                sim.actor(0)
            );
        }
    }
}

fn hold(sim: &mut Simulation, intent: RegionIntent, task: Task) {
    for _ in 0..sim.task_ticks(0, task).unwrap() {
        sim.step(&[intent]).unwrap();
    }
    assert_eq!(sim.task(0), None);
}

fn gather(sim: &mut Simulation, spot: [i32; 2]) {
    walk(sim, &[spot]);
    hold(sim, Gather, Task::Gather);
}

fn craft_action(
    recipe: RecipeId,
    step: CraftStep,
    option: StepOption,
    catalyst: Catalyst,
) -> RegionIntent {
    CraftAction {
        recipe,
        step,
        option,
        catalyst,
    }
}

/// Walk actor 0 to gather ore + reed and stand within forge reach.
fn prepare_blade_at_forge(sim: &mut Simulation) {
    walk(sim, &[[14_950, 15_450]]);
    gather(sim, REED_BED);
    gather(sim, [ORE_SEAM[0], 16_000]);
    walk(sim, &[ORE_SEAM]);
}

/// From the forge, inputs for another blade and back.
fn prepare_second_blade(sim: &mut Simulation) {
    walk(sim, &[[ORE_SEAM[0], 16_000]]);
    gather(sim, REED_BED);
    gather(sim, [ORE_SEAM[0], 16_000]);
    walk(sim, &[ORE_SEAM]);
}

/// Execute a clean smithing sequence (heat into austenite, forge, refine,
/// oil-quench to martensite, temper in purple band) without finishing yet.
fn smith_blade_to_temper(sim: &mut Simulation, catalyst: Catalyst) {
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        catalyst,
    )])
    .unwrap();

    // Bring steel into austenite window (780..=920 C) and complete forging work.
    for _ in 0..6 {
        sim.step(&[craft_action(
            RECIPE_BLADE,
            CraftStep::Work,
            StepOption::TargetTempDc(8_500),
            catalyst,
        )])
        .unwrap();
    }
    // Hold in austenite for pearlite -> austenite conversion across idle ticks.
    for _ in 0..22 {
        let temp = sim.owner_mastery(0).unwrap().mastery.temp_dc;
        if temp < 8_000 {
            sim.step(&[craft_action(
                RECIPE_BLADE,
                CraftStep::Work,
                StepOption::TargetTempDc(8_500),
                catalyst,
            )])
            .unwrap();
        } else {
            sim.step(&[]).unwrap();
        }
    }
    // Four genuine refinement passes scrub impurity and raise the purity cap.
    for _ in 0..4 {
        sim.step(&[craft_action(
            RECIPE_BLADE,
            CraftStep::Refine,
            StepOption::None,
            catalyst,
        )])
        .unwrap();
    }
    // Oil-quench from austenite to martensite finish (<= 100 C).
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::Quench(QuenchMedium::EmulsionOil),
        catalyst,
    )])
    .unwrap();
    for _ in 0..105 {
        sim.step(&[]).unwrap();
        if sim.owner_mastery(0).unwrap().mastery.temp_dc <= 1_000 {
            break;
        }
    }
    // Reheat into the purple temper band (240..=279.9 C) and soak out stress.
    for _ in 0..4 {
        sim.step(&[craft_action(
            RECIPE_BLADE,
            CraftStep::Temper,
            StepOption::TargetTempDc(2_550),
            catalyst,
        )])
        .unwrap();
    }
    for _ in 0..14 {
        let temp = sim.owner_mastery(0).unwrap().mastery.temp_dc;
        if temp < 2_450 {
            sim.step(&[craft_action(
                RECIPE_BLADE,
                CraftStep::Temper,
                StepOption::TargetTempDc(2_550),
                catalyst,
            )])
            .unwrap();
        } else {
            sim.step(&[]).unwrap();
        }
    }
}

#[test]
fn a_mastered_blade_beats_quick_craft_quality() {
    let bundle = hamlet();
    let registry = RulesRegistry::builtin();

    // Rev-0 still refuses CraftAction with NOT_YET_IMPLEMENTED.
    let rev0 = Simulation::new(&bundle, 1).unwrap();
    assert_eq!(rev0.living_rev(), 0);
    assert_eq!(
        rev0.check(
            0,
            craft_action(
                RECIPE_BLADE,
                CraftStep::Start,
                StepOption::None,
                Catalyst::None,
            )
        ),
        Err(NOT_YET_IMPLEMENTED)
    );

    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    prepare_blade_at_forge(&mut sim);

    // Quick-craft baseline at identical level, inputs, and zero catalyst.
    let quick = quick_craft(
        &CraftSessionConfig {
            recipe_id: RECIPE_BLADE,
            maker_id: Maker::Actor(0),
            started_tick: sim.tick(),
            dedication_level: sim
                .disciplines(0)
                .unwrap()
                .level(DISCIPLINE_SMITHING, registry),
            input_purities: InputPurities::new(&[0, 0]).unwrap(),
            streak: 0,
            catalyst: Catalyst::None,
        },
        registry,
    )
    .unwrap();

    smith_blade_to_temper(&mut sim, Catalyst::None);

    let view = sim.owner_mastery(0).unwrap().mastery;
    assert!(view.is_active());
    assert_eq!(view.active_recipe, Some(RECIPE_BLADE));
    assert_eq!(view.status, Some(SessionStatus::Active));
    let preview_q = view.quality_preview.expect("quality preview");
    let preview_p = view.purity_preview.expect("purity preview");
    assert!(
        preview_q > quick.quality,
        "mastered preview {preview_q} must beat quick_craft {}",
        quick.quality
    );
    assert!(preview_p > quick.purity);

    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Finish,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();

    // Session closed cleanly, inputs consumed, stamped blade added, Smithing XP awarded.
    assert!(!sim.owner_mastery(0).unwrap().mastery.is_active());
    let items = sim.inventory(0).unwrap().items();
    assert_eq!(items.len(), 1);
    let blade = items[0];
    assert_eq!(blade.kind, ItemKind::Blade);
    assert!(blade.craft_stamp.is_some());
    assert!(blade.valid(1, sim.tick()));
    assert_eq!(blade.purity, preview_p);
    let mastered_q = blade.provenance.unwrap().quality;
    let quick_q = quick.item.provenance.unwrap().quality;
    assert!(
        mastered_q > quick_q,
        "mastered provenance quality {mastered_q} must beat quick_craft {quick_q}"
    );
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_SMITHING), 1);

    // Also exercise Alchemy and Foraging recipes to confirm every registry craft discipline works.
    walk(&mut sim, &[[14_950, 15_450]]);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);
    // Non-None catalysts are rejected on Start until a catalyst inventory cost exists.
    assert!(
        sim.check(
            0,
            craft_action(
                RECIPE_HERBAL_TONIC,
                CraftStep::Start,
                StepOption::None,
                Catalyst::PureSolvent,
            )
        )
        .is_err()
    );
    sim.step(&[craft_action(
        RECIPE_HERBAL_TONIC,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_HERBAL_TONIC,
        CraftStep::Work,
        StepOption::TargetTempDc(830),
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_HERBAL_TONIC,
        CraftStep::Finish,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_ALCHEMY), 1);

    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);
    let foraging_before_pot = sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING);
    assert_eq!(foraging_before_pot, 6);
    sim.step(&[craft_action(
        RECIPE_POT,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    let finish = craft_action(
        RECIPE_POT,
        CraftStep::Finish,
        StepOption::None,
        Catalyst::None,
    );
    let before = sim.digest().unwrap();
    let refused = Err("Work on your craft before finishing");
    assert_eq!(sim.check(0, finish), refused);
    assert_eq!(sim.step(&[finish]), refused);
    assert_eq!(sim.digest().unwrap(), before);
    sim.step(&[craft_action(
        RECIPE_POT,
        CraftStep::Work,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[finish]).unwrap();
    assert_eq!(
        sim.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING),
        foraging_before_pot + 1
    );
}

#[test]
fn pottery_finish_after_early_temper_requires_work_and_survives_restore() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    walk(&mut sim, &[[14_950, 15_450]]);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);

    sim.step(&[craft_action(
        RECIPE_POT,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_POT,
        CraftStep::Temper,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();

    let finish = craft_action(
        RECIPE_POT,
        CraftStep::Finish,
        StepOption::None,
        Catalyst::None,
    );
    let refused = Err("Work on your craft before finishing");
    let before = sim.digest().unwrap();
    assert_eq!(sim.check(0, finish), refused);
    assert_eq!(sim.step(&[finish]), refused);
    assert_eq!(sim.digest().unwrap(), before);

    // Firing-branch Work leaves work_progress_bp at 0 but records a Work step.
    sim.step(&[craft_action(
        RECIPE_POT,
        CraftStep::Work,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert_eq!(sim.owner_mastery(0).unwrap().mastery.work_progress_bp, 0);

    let checkpoint = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &checkpoint).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.save().unwrap(), checkpoint);

    sim.step(&[finish]).unwrap();
    restored.step(&[finish]).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert!(!sim.owner_mastery(0).unwrap().mastery.is_active());
    assert!(!restored.owner_mastery(0).unwrap().mastery.is_active());
    assert_eq!(sim.inventory(0), restored.inventory(0));
    assert!(
        sim.inventory(0)
            .unwrap()
            .items()
            .iter()
            .any(|item| item.kind == ItemKind::Pot)
    );
    assert_eq!(sim.inventory(0).unwrap().items().len(), 1);
}

#[test]
fn cancel_disconnect_and_walkaway_keep_all_inputs() {
    let mut sim = Simulation::new(&hamlet(), 1).unwrap();
    sim.enable_living();
    prepare_blade_at_forge(&mut sim);
    let original_pack = sim.inventory(0).unwrap().items().to_vec();
    assert_eq!(
        original_pack,
        [Item::raw(ItemKind::Reed), Item::raw(ItemKind::Ore)]
    );

    // 1. Explicit Cancel consumes nothing and grants no XP.
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Work,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Cancel,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert!(!sim.owner_mastery(0).unwrap().mastery.is_active());
    assert_eq!(sim.inventory(0).unwrap().items(), original_pack);
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_SMITHING), 0);

    // 2. Simulated disconnect (no player inputs for 300 ticks) ticks thermally
    //    without losing inputs; cancel after reconnect still keeps all inputs.
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Work,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    let before_idle = sim.owner_mastery(0).unwrap().mastery;
    for _ in 0..300 {
        sim.step(&[]).unwrap();
    }
    let after_idle = sim.owner_mastery(0).unwrap().mastery;
    assert!(after_idle.is_active());
    assert_eq!(after_idle.elapsed_ticks, before_idle.elapsed_ticks + 300);
    assert!(after_idle.temp_dc < before_idle.temp_dc);
    assert_eq!(sim.inventory(0).unwrap().items(), original_pack);
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Cancel,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert_eq!(sim.inventory(0).unwrap().items(), original_pack);

    // 3. Walking outside forge reach cancels cleanly without consuming inputs.
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert!(sim.owner_mastery(0).unwrap().mastery.is_active());
    walk(&mut sim, &[OPEN_FIELD]);
    assert!(!sim.owner_mastery(0).unwrap().mastery.is_active());
    assert_eq!(sim.inventory(0).unwrap().items(), original_pack);
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_SMITHING), 0);

    // 4. Dodging while crafting cancels cleanly without consuming inputs.
    walk(&mut sim, &[ORE_SEAM]);
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert!(sim.owner_mastery(0).unwrap().mastery.is_active());
    sim.step(&[Dodge([1_000, 0])]).unwrap();
    assert!(!sim.owner_mastery(0).unwrap().mastery.is_active());
    assert_eq!(sim.inventory(0).unwrap().items(), original_pack);
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_SMITHING), 0);
}

#[test]
fn inputs_cannot_be_swapped_mid_session() {
    let mut sim = Simulation::new(&hamlet(), 1).unwrap();
    sim.enable_living();

    // Wait for one market listing so Buy has a real listing ID.
    while sim.market().is_empty() && sim.tick() < DAY_TICKS {
        sim.step(&[]).unwrap();
    }
    let listing = ListingId::of(sim.market()[0]).unwrap();

    // Prepare materials + a consumable tonic so UseItem would otherwise be legal.
    walk(&mut sim, &[[14_950, 15_450]]);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, REED_BED);
    hold(
        &mut sim,
        Craft(ItemKind::HerbalTonic),
        Task::Craft(ItemKind::HerbalTonic),
    );
    gather(&mut sim, REED_BED);
    gather(&mut sim, CLAY_PIT);
    gather(&mut sim, [ORE_SEAM[0], 16_000]);
    walk(&mut sim, &[ORE_SEAM]);

    let pack_before = sim.inventory(0).unwrap().items().to_vec();
    let tonic_slot = pack_before
        .iter()
        .position(|i| i.kind == ItemKind::HerbalTonic)
        .unwrap();

    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert_eq!(sim.inventory(0).unwrap().items(), pack_before);

    let locked_digest = sim.digest().unwrap();
    let blocked_intents = [
        Gather,
        Craft(ItemKind::Blade),
        Barter {
            payment: [1, 2],
            wanted: ItemKind::Ore,
        },
        Buy {
            payment: [1, 2, 3],
            listing,
        },
        Gift(potter(), 1),
        UseItem(tonic_slot),
        craft_action(
            RECIPE_BLADE,
            CraftStep::Start,
            StepOption::None,
            Catalyst::None,
        ),
    ];
    for intent in blocked_intents {
        assert_eq!(
            sim.check(0, intent),
            Err("Finish or cancel your craft first"),
            "{intent:?}"
        );
        assert_eq!(
            sim.step(&[intent]),
            Err("Finish or cancel your craft first"),
            "{intent:?}"
        );
    }
    assert_eq!(sim.digest().unwrap(), locked_digest);
    assert_eq!(sim.inventory(0).unwrap().items(), pack_before);

    // Cancelling unlocks pack actions again.
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Cancel,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[UseItem(tonic_slot)]).unwrap();
    assert_eq!(sim.boosts(0).unwrap().gathers, 3);
}

#[test]
fn full_pack_finish_neither_loses_nor_duplicates_items() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();

    // Fill all 16 slots: 1 Reed, 14 Clay, 1 Ore (exact full pack).
    walk(&mut sim, &[[14_950, 15_450]]);
    gather(&mut sim, REED_BED);
    for _ in 0..(INVENTORY_SLOTS - 2) {
        gather(&mut sim, CLAY_PIT);
    }
    gather(&mut sim, [ORE_SEAM[0], 16_000]);
    walk(&mut sim, &[ORE_SEAM]);
    assert!(sim.inventory(0).unwrap().is_full());
    assert_eq!(sim.inventory(0).unwrap().items().len(), INVENTORY_SLOTS);

    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    // Inputs remain in pack until Finish.
    assert_eq!(sim.inventory(0).unwrap().items().len(), INVENTORY_SLOTS);

    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Work,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Finish,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();

    let items = sim.inventory(0).unwrap().items();
    assert_eq!(items.len(), INVENTORY_SLOTS - 1);
    let clay_count = items.iter().filter(|i| i.kind == ItemKind::Clay).count();
    let ore_count = items.iter().filter(|i| i.kind == ItemKind::Ore).count();
    let reed_count = items.iter().filter(|i| i.kind == ItemKind::Reed).count();
    let blade_count = items.iter().filter(|i| i.kind == ItemKind::Blade).count();
    assert_eq!(
        (clay_count, ore_count, reed_count, blade_count),
        (14, 0, 0, 1)
    );
    let blade = items.last().unwrap();
    assert_eq!(blade.kind, ItemKind::Blade);
    assert!(blade.craft_stamp.is_some());
    assert!(blade.valid(1, sim.tick()));

    // Full-pack finish result persists cleanly across save/restore.
    let saved = sim.save().unwrap();
    let restored = Simulation::restore(&bundle, &saved).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.inventory(0), sim.inventory(0));
}

#[test]
fn session_resumes_exactly_after_save_and_restore() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    prepare_blade_at_forge(&mut sim);

    // Start session, heat, refine, and begin oil quench.
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    for _ in 0..5 {
        sim.step(&[craft_action(
            RECIPE_BLADE,
            CraftStep::Work,
            StepOption::TargetTempDc(8_500),
            Catalyst::None,
        )])
        .unwrap();
    }
    for _ in 0..10 {
        sim.step(&[]).unwrap();
    }
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Refine,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::Quench(QuenchMedium::EmulsionOil),
        Catalyst::None,
    )])
    .unwrap();
    for _ in 0..25 {
        sim.step(&[]).unwrap();
    }

    // Save mid-quench and restore into an independent Simulation.
    let checkpoint = sim.save().unwrap();
    let mut restored = Simulation::restore(&bundle, &checkpoint).unwrap();
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.save().unwrap(), checkpoint);
    assert_eq!(restored.owner_mastery(0), sim.owner_mastery(0));

    // Continue both simulations identically through quench completion, temper, and Finish.
    for _ in 0..80 {
        sim.step(&[]).unwrap();
        restored.step(&[]).unwrap();
    }
    let temper = craft_action(
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::TargetTempDc(2_500),
        Catalyst::None,
    );
    for _ in 0..4 {
        sim.step(&[temper]).unwrap();
        restored.step(&[temper]).unwrap();
    }
    assert_eq!(restored.owner_mastery(0), sim.owner_mastery(0));

    let finish = craft_action(
        RECIPE_BLADE,
        CraftStep::Finish,
        StepOption::None,
        Catalyst::None,
    );
    sim.step(&[finish]).unwrap();
    restored.step(&[finish]).unwrap();

    assert_eq!(restored.owner_mastery(0), sim.owner_mastery(0));
    assert_eq!(restored.inventory(0), sim.inventory(0));
    assert_eq!(restored.disciplines(0), sim.disciplines(0));
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    assert_eq!(restored.save().unwrap(), sim.save().unwrap());
}

/// A quench chosen while the blade was hot can arrive after it has cooled.
#[test]
fn a_delayed_quench_below_650_c_is_refused_and_changes_nothing() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    prepare_blade_at_forge(&mut sim);
    let act = |step, option| craft_action(RECIPE_BLADE, step, option, Catalyst::None);
    let heat = act(CraftStep::Work, StepOption::TargetTempDc(8_500));
    let quench = act(
        CraftStep::Temper,
        StepOption::Quench(QuenchMedium::EmulsionOil),
    );
    let temper = act(CraftStep::Temper, StepOption::TargetTempDc(2_550));
    let temp = |sim: &Simulation| sim.owner_mastery(0).unwrap().mastery.temp_dc;
    let refused = Err("That option does not fit the current craft phase");
    // The refused step must leave the event log and the saved bytes alone.
    let refuse = |sim: &mut Simulation, intent| {
        let before = (sim.save().unwrap(), sim.owner_mastery(0));
        assert_eq!(sim.check(0, intent), refused);
        assert_eq!(sim.step(&[intent]), refused);
        assert_eq!((sim.save().unwrap(), sim.owner_mastery(0)), before);
    };

    sim.step(&[act(CraftStep::Start, StepOption::None)])
        .unwrap();
    for _ in 0..6 {
        sim.step(&[heat]).unwrap();
    }
    refuse(&mut sim, temper);
    while temp(&sim) >= SMITH_QUENCH_START_MIN_DC {
        assert_eq!(sim.check(0, quench), Ok(()));
        sim.step(&[]).unwrap();
    }
    refuse(&mut sim, quench);
    // An unspecified option keeps its meaning in every phase.
    assert_eq!(
        sim.check(0, act(CraftStep::Temper, StepOption::None)),
        Ok(())
    );

    // Reheating makes the same quench valid. It hardens the blade, and a
    // repeat that arrives below 650 C must not start the temper.
    while temp(&sim) < 8_000 {
        sim.step(&[heat]).unwrap();
    }
    for _ in 0..20 {
        sim.step(&[]).unwrap();
    }
    sim.step(&[quench]).unwrap();
    while temp(&sim) > 1_000 {
        sim.step(&[]).unwrap();
    }
    refuse(&mut sim, quench);
    sim.step(&[temper]).unwrap();
}

#[test]
fn legacy_craft_output_is_unchanged() {
    let bundle = hamlet();
    let mut rev0 = Simulation::new(&bundle, 1).unwrap();
    let mut rev1 = Simulation::new(&bundle, 1).unwrap();
    rev1.enable_living();

    // Run identical legacy Craft(Pot) and Craft(Blade) sequences on rev-0 and rev-1.
    for sim in [&mut rev0, &mut rev1] {
        walk(sim, &[[14_950, 15_450]]);
        gather(sim, CLAY_PIT);
        gather(sim, REED_BED);
        hold(sim, Craft(ItemKind::Pot), Task::Craft(ItemKind::Pot));
        gather(sim, REED_BED);
        gather(sim, [ORE_SEAM[0], 16_000]);
        walk(sim, &[ORE_SEAM]);
        hold(sim, Craft(ItemKind::Blade), Task::Craft(ItemKind::Blade));
    }

    assert_eq!(rev0.inventory(0), rev1.inventory(0));
    assert_eq!(rev0.skills(0), rev1.skills(0));
    assert!(rev0.disciplines(0).unwrap().is_empty());
    // At living_rev >= 1, Slice 1A awards +1 discipline XP per completed Gather/Craft
    // (4 gathers + 1 Pot -> 5 Foraging, 1 Blade -> 1 Smithing) without altering output.
    assert_eq!(rev1.disciplines(0).unwrap().xp(DISCIPLINE_FORAGING), 5);
    assert_eq!(rev1.disciplines(0).unwrap().xp(DISCIPLINE_SMITHING), 1);

    // Plain Craft(kind) must NEVER route through quick_craft: purity stays 0 and craft_stamp stays None.
    let items = rev1.inventory(0).unwrap().items();
    assert_eq!(items.len(), 2);
    for (item, expected_kind) in items.iter().zip([ItemKind::Pot, ItemKind::Blade]) {
        assert_eq!(item.kind, expected_kind);
        assert_eq!(item.purity, 0);
        assert_eq!(item.craft_stamp, None);
        let prov = item.provenance.unwrap();
        assert_eq!(prov.quality, 30);
        assert_eq!(prov.skill_level, 0);
        assert_eq!(prov.streak, 1);
    }

    // Rev-0 still rejects CraftAction without changing state.
    let rev0_before = rev0.digest().unwrap();
    assert_eq!(
        rev0.step(&[craft_action(
            RECIPE_BLADE,
            CraftStep::Start,
            StepOption::None,
            Catalyst::None,
        )]),
        Err(NOT_YET_IMPLEMENTED)
    );
    assert_eq!(rev0.digest().unwrap(), rev0_before);
}

/// Two actors, the first of them part-way through a blade at the forge.
fn two_with_a_blade_begun(bundle: &WorldBundle) -> Simulation {
    let mut sim = Simulation::new(bundle, 2).unwrap();
    sim.enable_living();
    prepare_blade_at_forge(&mut sim);
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert!(sim.owner_mastery(0).unwrap().mastery.is_active());
    sim
}

#[test]
fn restore_rejects_a_craft_session_its_owner_could_not_have_started() {
    let bundle = hamlet();
    let sim = two_with_a_blade_begun(&bundle);
    let saved = sim.save().unwrap();
    assert!(Simulation::restore(&bundle, &saved).is_ok());
    // `["<64 hex digits>",<payload>]`
    let payload = std::str::from_utf8(&saved[68..saved.len() - 1]).unwrap();
    let restore = |own: &str, forged: &str| {
        assert_eq!(payload.matches(own).count(), 1, "{own}");
        let forged = payload.replacen(own, forged, 1);
        let raw = serde_json::value::RawValue::from_string(forged).unwrap();
        Simulation::restore(&bundle, &seal(&raw, 0).unwrap().1).map(|_| ())
    };
    let purities = r#""input_purities":[0,0]"#;
    assert_eq!(restore(purities, purities), Ok(()), "the unforged state");

    let reed = r#"{"kind":"Reed","provenance":null}"#;
    let ore = r#"{"kind":"Ore","provenance":null}"#;
    let catalyst = format!(r#"{purities},"catalyst":"FluxSalt""#);
    for (label, own, forged) in [
        ("another maker", r#""maker_id":0"#, r#""maker_id":1"#),
        ("no such maker", r#""maker_id":0"#, r#""maker_id":2"#),
        ("a free catalyst", purities, &catalyst),
        ("better inputs", purities, r#""input_purities":[100,100]"#),
        ("inputs already gone", &format!("{reed},{ore}"), reed),
    ] {
        assert_eq!(
            restore(own, forged),
            Err("Invalid checkpoint population"),
            "{label}"
        );
    }
}

/// `sim` with each `(own, forged)` text replaced once, sealed and restored.
fn restore_forged(
    bundle: &WorldBundle,
    sim: &Simulation,
    edits: &[(&str, &str)],
) -> Result<(), &'static str> {
    let saved = sim.save().unwrap();
    // `["<64 hex digits>",<payload>]`
    let mut payload = String::from_utf8(saved[68..saved.len() - 1].to_vec()).unwrap();
    for (own, forged) in edits {
        assert_eq!(payload.matches(own).count(), 1, "{own}");
        payload = payload.replacen(own, forged, 1);
    }
    let raw = serde_json::value::RawValue::from_string(payload).unwrap();
    Simulation::restore(bundle, &seal(&raw, 0).unwrap().1).map(|_| ())
}

const FORGED: Result<(), &str> = Err("Invalid checkpoint population");

#[test]
fn restore_rejects_a_forged_dedication_level() {
    let bundle = hamlet();
    let sim = two_with_a_blade_begun(&bundle);
    let own = r#""dedication_level":0"#;
    let level = |n: u8| format!(r#""dedication_level":{n}"#);
    // Foraging alone was practised, on the way to the forge.
    let known = r#""disciplines":{"1":2}"#;
    let smith = r#""disciplines":{"1":2,"2":5}"#;
    for (label, edits, expected) in [
        ("unforged", vec![(own, own)], Ok(())),
        ("one level", vec![(own, &*level(1))], FORGED),
        ("the highest level", vec![(own, &*level(5))], FORGED),
        (
            "a level earned",
            vec![(own, &*level(2)), (known, smith)],
            Ok(()),
        ),
        (
            "a level too few",
            vec![(own, &*level(1)), (known, smith)],
            FORGED,
        ),
        (
            "a level too many",
            vec![(own, &*level(3)), (known, smith)],
            FORGED,
        ),
    ] {
        assert_eq!(restore_forged(&bundle, &sim, &edits), expected, "{label}");
    }
}

#[test]
fn restore_rejects_a_forged_streak() {
    let bundle = hamlet();
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();
    // One plain blade starts a streak of blades.
    prepare_blade_at_forge(&mut sim);
    hold(
        &mut sim,
        Craft(ItemKind::Blade),
        Task::Craft(ItemKind::Blade),
    );
    prepare_second_blade(&mut sim);
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert_eq!(
        sim.owner_mastery(0).unwrap().mastery.status,
        Some(SessionStatus::Active)
    );

    let own = r#""input_purities":[0,0],"streak":1"#;
    let last = r#""streak":["Blade",1]"#;
    for (label, edits, expected) in [
        ("unforged", vec![(own, own)], Ok(())),
        (
            "longer",
            vec![(own, r#""input_purities":[0,0],"streak":2"#)],
            FORGED,
        ),
        (
            "the longest",
            vec![(own, r#""input_purities":[0,0],"streak":5"#)],
            FORGED,
        ),
        ("dropped", vec![(own, r#""input_purities":[0,0]"#)], FORGED),
        ("never earned", vec![(&*format!("{last},"), "")], FORGED),
    ] {
        assert_eq!(restore_forged(&bundle, &sim, &edits), expected, "{label}");
    }
}

#[test]
fn restore_rejects_a_craft_session_at_living_revision_zero() {
    let bundle = hamlet();
    let sim = two_with_a_blade_begun(&bundle);
    let mut idle = Simulation::new(&bundle, 2).unwrap();
    prepare_blade_at_forge(&mut idle);
    assert_eq!(idle.living_rev(), 0);
    idle.step(&[Move([0; 3])]).unwrap();

    // The session of a living world, put in the same pack at revision 0.
    let living = sim.save().unwrap();
    let living = std::str::from_utf8(&living).unwrap();
    let from = living.find(r#","session":"#).unwrap() + 1;
    let mut depth = 0;
    let len = living[from..]
        .find(|c| {
            depth += i32::from(c == '{') - i32::from(c == '}');
            c == '}' && depth == 0
        })
        .unwrap();
    let session = &living[from..=from + len];
    let own = r#""task":null,"progress":0}"#;
    let saved = idle.save().unwrap();
    let saved = std::str::from_utf8(&saved).unwrap();
    // The first actor of the save is the one at the forge.
    let at = saved.find(own).unwrap();
    let head = saved[..at].rfind(r#"{"inventory""#).unwrap();
    let crafter = &saved[head..at + own.len()];
    let busy = format!("{},{session}}}", crafter.strip_suffix('}').unwrap());
    assert_eq!(
        restore_forged(&bundle, &idle, &[(crafter, crafter)]),
        Ok(())
    );
    assert_eq!(restore_forged(&bundle, &idle, &[(crafter, &busy)]), FORGED);
    // The same save is fine once living rules are on.
    idle.enable_living();
    assert_eq!(restore_forged(&bundle, &idle, &[(crafter, &busy)]), Ok(()));
}

/// The compatibility boundary in `session.rs`: a recording that forages during
/// a craft session, which was legal before H1, is refused at that tick.
#[test]
fn a_recording_that_forages_during_a_craft_session_is_refused_at_its_tick() {
    let file = std::env::temp_dir().join(format!("elnath-forage-{}.json", std::process::id()));
    let mut session = SessionJournal::new_region(&hamlet(), 1).unwrap();
    session.enable_living();
    let walk = |session: &mut SessionJournal, point| {
        while let Some(step) = toward(session.region([0, 0]).unwrap(), point) {
            session.step(&[step]).unwrap();
        }
    };
    let gather = |session: &mut SessionJournal| {
        let ticks = session.region([0, 0]).unwrap().task_ticks(0, Task::Gather);
        for _ in 0..ticks.unwrap() {
            session.step(&[Gather]).unwrap();
        }
    };
    walk(&mut session, [14_950, 15_450]);
    walk(&mut session, REED_BED);
    gather(&mut session);
    walk(&mut session, [ORE_SEAM[0], 16_000]);
    gather(&mut session);
    walk(&mut session, ORE_SEAM);
    let start = craft_action(
        RECIPE_BLADE,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    );
    session.step(&[start]).unwrap();
    let tick = session.tick();
    session.step(&[Move([0; 3])]).unwrap();
    session.save(&file).unwrap();
    let source = village;
    assert!(SessionJournal::load_verified(&file, source).is_ok());

    let forage = UseSkill {
        skill: PRIMITIVE_FORAGE_HARVEST,
        target: None,
        aim: [1_000, 0],
    };
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let last = doc["session"]["entries"].as_array_mut().unwrap().last_mut();
    let last = last.unwrap();
    assert_eq!(last["tick"], tick);
    last["inputs"] = serde_json::to_value([forage]).unwrap();
    std::fs::write(&file, doc.to_string()).unwrap();
    let error = SessionJournal::load_verified(&file, source).err().unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(
        error.to_string(),
        format!("Tick {tick}: Finish or cancel your craft first")
    );
}

#[test]
fn foraging_waits_for_an_active_craft_session() {
    let bundle = hamlet();
    let mut sim = two_with_a_blade_begun(&bundle);
    let forage = UseSkill {
        skill: PRIMITIVE_FORAGE_HARVEST,
        target: None,
        aim: [1_000, 0],
    };
    let before = sim.digest().unwrap();
    let refused = Err("Finish or cancel your craft first");
    assert_eq!(sim.check(0, forage), refused);
    assert_eq!(sim.step(&[forage]), refused);
    assert_eq!(sim.digest().unwrap(), before);
    assert_eq!(sim.check(1, forage), Ok(()));
    sim.step(&[craft_action(
        RECIPE_BLADE,
        CraftStep::Cancel,
        StepOption::None,
        Catalyst::None,
    )])
    .unwrap();
    assert_eq!(sim.check(0, forage), Ok(()));
}
