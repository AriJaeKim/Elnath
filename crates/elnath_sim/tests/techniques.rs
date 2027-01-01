//! Acceptance suite for Live-Wiring Slice 3A: Skill Forge techniques.
#[path = "support/heap.rs"]
mod heap;

use elnath_core::skill_forge::{
    Catalyst, CompiledSkill, Delivery, FollowUp, Footwork, MAX_SCROLL_BINARY_BYTES,
    MAX_SCROLL_JSON_BYTES, SkillRecipe, TechniqueScroll, Trigger, compile_skill,
};
use elnath_core::{DISCIPLINE_COMBAT, DISCIPLINE_SMITHING, Maker, RulesRegistry};
use elnath_sim::combat::{
    COUNTER_HIT_DAMAGE_PERMILLE, CombatActionState, GUARD_BROKEN_DURATION_TICKS,
    PUNISH_COUNTER_DAMAGE_PERMILLE, STAGGER_DURATION_TICKS, StrikeSpec, classify_spacing,
};
use elnath_sim::fighter::{Fighter, SPIRIT_MAX_HP, SpiritPhase, TechniqueSwing};
use elnath_sim::*;

type Slots = (Delivery, Footwork, Trigger, Catalyst, FollowUp);

const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
const CLEARING: [i32; 2] = [36_000, 36_000];
/// Just south of the forge, inside its station reach and the sanctuary.
const BENCH: [i32; 2] = [12_000, 14_900];
const THRUST: Slots = (
    Delivery::Thrust,
    Footwork::Planted,
    Trigger::Immediate,
    Catalyst::None,
    FollowUp::None,
);
const SMASH: Slots = (
    Delivery::OverheadSmash,
    Footwork::Planted,
    Trigger::ChargeHold,
    Catalyst::None,
    FollowUp::None,
);
const SPIN: Slots = (
    Delivery::SpinSweep,
    Footwork::LungeStep,
    Trigger::Immediate,
    Catalyst::None,
    FollowUp::GuardFlow,
);
/// A guard pulse cannot answer its own parry.
const RECURSIVE: Slots = (
    Delivery::GuardPulse,
    Footwork::Planted,
    Trigger::OnParryCounter,
    Catalyst::None,
    FollowUp::None,
);
/// Needs Smithing level 2.
const HEAVY_EDGE: Slots = (
    Delivery::Thrust,
    Footwork::Planted,
    Trigger::Immediate,
    Catalyst::HeavyEdge,
    FollowUp::None,
);

/// Flat 64 m region with one forge at (12 m, 12 m). The sanctuary covers its
/// corner, and the eastern half is open ground.
fn forge_bundle(seed: u64) -> WorldBundle {
    let id = RegionId { seed, x: 0, z: 0 };
    let lot = LotId {
        region: id,
        slot: 0,
    };
    let forge = Building {
        id: lot,
        base: PositionMm([12_000, 0, 12_000]),
        kind: BuildingKind::Forge,
        size_mm: [4_000, 3_000, 4_000],
        layers: Vec::new(),
        resident: elnath_core::Resident {
            npc: Npc {
                id: NpcId::Resident(lot),
                personality: Personality::Patient,
                background: Background::RiverPotter,
                motivation: Motivation::TeachAnApprentice,
                memories: vec![Memory::Settled(lot)],
            },
            name: "Ren".to_string(),
            secondary_trait: Personality::Curious,
            history: "Tends the forge.".to_string(),
            daily_drive: "Keeps the fire.".to_string(),
            home: lot,
            workplace: lot,
        },
    };
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 9,
        spacing_mm: 8_000,
        water_mm: vec![None; 81],
        heights_mm: vec![0; 81],
        biome_weights: vec![[255, 0, 0, 0]; 81],
        scatter: Vec::new(),
        settlement: Settlement {
            centre: PositionMm([12_000, 0, 12_000]),
            plaza: None,
            roads: Vec::new(),
            buildings: vec![forge],
        },
    })
    .unwrap()
}

/// Walk `slot` along X/Z to within 50 mm of `goal`.
fn walk_to(sim: &mut Simulation, slot: usize, goal: [i32; 2]) {
    let actors = 1 + usize::from(sim.fighter(1).is_some());
    for _ in 0..2_000 {
        let pos = sim.actor(slot).unwrap();
        let dx = i64::from(goal[0] - pos.0[0]);
        let dz = i64::from(goal[1] - pos.0[2]);
        let dist = (dx * dx + dz * dz).isqrt() + 1;
        if dist <= 50 {
            return;
        }
        let step = dist.min(i64::from(MM_PER_TICK));
        let mut frame = vec![IDLE; actors];
        frame[slot] = RegionIntent::Move([(dx * step / dist) as i16, 0, (dz * step / dist) as i16]);
        sim.step(&frame).unwrap();
    }
    panic!("actor {slot} did not reach {goal:?}: {:?}", sim.actor(slot));
}

/// Walk `slot` to the bench around the forge walls.
fn walk_to_bench(sim: &mut Simulation, slot: usize) {
    walk_to(sim, slot, [18_000, 18_000]);
    walk_to(sim, slot, BENCH);
}

fn at_bench(bundle: &WorldBundle) -> Simulation {
    let mut sim = Simulation::new(bundle, 1).unwrap();
    sim.enable_living();
    walk_to_bench(&mut sim, 0);
    sim
}

/// One actor in the clearing with `slots` in belt slot 0.
fn armed(bundle: &WorldBundle, slots: Slots) -> Simulation {
    let mut sim = at_bench(bundle);
    sim.step(&[inscribe(0, slots)]).unwrap();
    walk_to(&mut sim, 0, [18_000, 18_000]);
    walk_to(&mut sim, 0, CLEARING);
    sim
}

fn inscribe(belt: u8, (delivery, footwork, trigger, catalyst, follow_up): Slots) -> RegionIntent {
    RegionIntent::InscribeScroll {
        belt,
        delivery,
        footwork,
        trigger,
        catalyst,
        follow_up,
    }
}

fn technique(belt: u8) -> RegionIntent {
    RegionIntent::UseTechnique {
        belt,
        target: None,
        aim: [1_000, 0],
    }
}

fn recipe((delivery, footwork, trigger, catalyst, follow_up): Slots) -> SkillRecipe {
    SkillRecipe::from_slots(delivery, footwork, trigger, catalyst, follow_up)
}

fn compiled(slots: Slots) -> CompiledSkill {
    compile_skill(&recipe(slots), RulesRegistry::builtin()).unwrap()
}

/// The payload of a save, without its digest envelope.
fn payload(saved: &[u8]) -> &str {
    let text = std::str::from_utf8(saved).unwrap();
    &text[68..text.len() - 1]
}

/// Restore `sim` with one piece of its save replaced and the envelope sealed
/// again, so that only validation can refuse it.
fn forged(
    bundle: &WorldBundle,
    sim: &Simulation,
    from: &str,
    to: &str,
) -> Result<Simulation, &'static str> {
    let saved = sim.save().unwrap();
    let text = payload(&saved);
    assert_eq!(text.matches(from).count(), 1, "{from}");
    let raw = serde_json::value::RawValue::from_string(text.replace(from, to)).unwrap();
    Simulation::restore(bundle, &seal(&raw, 0).unwrap().1)
}

fn round_trip(bundle: &WorldBundle, sim: &Simulation) -> Simulation {
    let restored = Simulation::restore(bundle, &sim.save().unwrap())
        .unwrap_or_else(|reason| panic!("tick {}: {reason}: {:?}", sim.tick(), sim.fighter(0)));
    assert_eq!(restored.digest().unwrap(), sim.digest().unwrap());
    restored
}

/// `intent` is refused with `reason` and changes nothing.
fn refused(sim: &mut Simulation, intent: RegionIntent, reason: &str) {
    assert_eq!(sim.check(0, intent), Err(reason), "{intent:?}");
    let before = sim.digest().unwrap();
    assert_eq!(sim.step(&[intent]), Err(reason), "{intent:?}");
    assert_eq!(sim.digest().unwrap(), before, "{intent:?}");
}

#[test]
fn inscribed_technique_uses_compiled_timing_and_damage() {
    for (seed, slots) in [(1, THRUST), (2, SMASH), (3, SPIN)] {
        let skill = compiled(slots);
        let bundle = forge_bundle(seed);
        let mut sim = armed(&bundle, slots);
        let stamina = sim.stamina(0).unwrap().current();

        sim.step(&[technique(0)]).unwrap();
        let entered = sim.tick();
        assert_eq!(
            sim.stamina(0).unwrap().current(),
            stamina - skill.stamina_cost,
            "{slots:?}"
        );
        assert_eq!(
            sim.fighter(0).unwrap().cooldown_ticks,
            skill.cooldown_ticks - 1
        );
        assert_eq!(sim.training_spirit(0).unwrap().hp, SPIRIT_MAX_HP);

        let mut damage_at = None;
        let mut spec = None;
        // The contact on the first active tick holds the swing for its hitstop.
        let hitstop = u64::from(skill.hitstop_ticks);
        let total = phase_ends(&skill)[2] + hitstop;
        for offset in 1..=total {
            let before = *sim.training_spirit(0).unwrap();
            let at = sim.actor(0).unwrap().0;
            sim.step(&[IDLE]).unwrap();
            assert_eq!(sim.tick(), entered + offset);
            let fighter = sim.fighter(0).unwrap();
            let startup = u64::from(skill.startup_ticks);
            let active_end = startup + u64::from(skill.active_ticks) + hitstop;
            let expected = if offset < startup {
                CombatActionState::Startup
            } else if offset < active_end {
                CombatActionState::Active
            } else if offset < total {
                CombatActionState::Recovery { punishable: true }
            } else {
                CombatActionState::Neutral
            };
            assert_eq!(fighter.action, expected, "{slots:?} T+{offset}");
            assert_eq!(fighter.technique.is_some(), offset < total);
            if let Some(strike) = fighter.active_strike {
                spec = Some(strike);
            }
            let spirit = sim.training_spirit(0).unwrap();
            if spirit.hp < SPIRIT_MAX_HP && damage_at.is_none() {
                damage_at = Some(offset);
                // The resolver scales the compiled damage by spacing, then by
                // what the target was doing, as it does for every strike.
                let gap = [0, 2].map(|axis| i64::from(before.body.position.0[axis] - at[axis]));
                let gap = (gap[0] * gap[0] + gap[1] * gap[1]).isqrt() as u64;
                let spacing = classify_spacing(gap, skill.reach_mm).damage_permille();
                let timing = match before.phase {
                    SpiritPhase::Telegraph { .. } => COUNTER_HIT_DAMAGE_PERMILLE,
                    SpiritPhase::Recovery { .. } => PUNISH_COUNTER_DAMAGE_PERMILLE,
                    _ => 1_000,
                };
                assert_eq!(
                    SPIRIT_MAX_HP - spirit.hp,
                    u32::from(skill.base_damage) * spacing / 1_000 * timing / 1_000,
                    "{slots:?} {gap} mm away in {:?}",
                    before.phase
                );
                assert!(spirit.poise_damage > before.poise_damage || spirit.staggered_ticks > 0);
            }
        }
        assert_eq!(
            damage_at,
            Some(u64::from(skill.startup_ticks)),
            "{slots:?} first connects on its first active tick"
        );
        let spec = spec.unwrap();
        assert_eq!(spec.base_damage, u32::from(skill.base_damage));
        assert_eq!(spec.poise_damage, u32::from(skill.poise_damage));
        assert_eq!(spec.reach_mm, skill.reach_mm);
        assert_eq!(spec.cos_half_permille, skill.cos_half_permille);
        assert_eq!(spec.rise_mm, skill.rise_mm);
        assert_eq!(spec.hitstun_ticks, skill.stagger_ticks);
        assert_eq!(spec.hitstop_ticks, skill.hitstop_ticks);
    }
}

#[test]
fn rev_0_refuses_both_intents() {
    let mut sim = Simulation::new(&forge_bundle(4), 1).unwrap();
    walk_to_bench(&mut sim, 0);
    refused(&mut sim, inscribe(0, THRUST), NOT_YET_IMPLEMENTED);
    refused(&mut sim, technique(0), NOT_YET_IMPLEMENTED);
}

#[test]
fn inscription_refusals_change_nothing() {
    let bundle = forge_bundle(5);
    let mut sim = at_bench(&bundle);
    refused(
        &mut sim,
        inscribe(4, THRUST),
        "Technique belt slot out of range",
    );
    refused(
        &mut sim,
        inscribe(0, RECURSIVE),
        "Those technique parts cannot be combined",
    );
    refused(
        &mut sim,
        inscribe(0, HEAVY_EDGE),
        "Discipline level too low for that catalyst",
    );
    assert!(!payload(&sim.save().unwrap()).contains("\"belt\""));

    walk_to(&mut sim, 0, [18_000, 18_000]);
    refused(
        &mut sim,
        inscribe(0, THRUST),
        "No workshop for that within reach",
    );
}

#[test]
fn a_catalyst_opens_at_its_discipline_level() {
    let bundle = forge_bundle(6);
    let sim = at_bench(&bundle);
    let registry = RulesRegistry::builtin();
    for (xp, expected) in [
        // Level 2 takes 5 XP.
        (4, Err("Discipline level too low for that catalyst")),
        (5, Ok(())),
    ] {
        let mut disciplines = Disciplines::default();
        disciplines
            .practise(DISCIPLINE_SMITHING, xp, registry)
            .unwrap();
        let skilled = format!(
            "\"progress\":0,\"disciplines\":{}",
            serde_json::to_string(&disciplines).unwrap()
        );
        let sim = forged(&bundle, &sim, "\"progress\":0", &skilled).unwrap();
        assert_eq!(sim.check(0, inscribe(0, HEAVY_EDGE)), expected, "{xp} XP");
    }
}

#[test]
fn inscribing_replaces_one_slot_and_survives_a_save() {
    let bundle = forge_bundle(7);
    let mut sim = at_bench(&bundle);
    for (belt, slots) in [(0, THRUST), (3, SPIN), (0, SMASH)] {
        sim.step(&[inscribe(belt, slots)]).unwrap();
    }
    let sim = round_trip(&bundle, &sim);
    let belt = sim.owner_mastery(0).unwrap().belt;
    let held = belt
        .slots
        .map(|slot| slot.map(|s| (s.delivery, s.footwork, s.trigger, s.catalyst, s.follow_up)));
    assert_eq!(held, [Some(SMASH), None, None, Some(SPIN)]);
    // The slot holds exactly the scroll the core inscribes for this maker and tick.
    let scroll = TechniqueScroll::inscribe(
        recipe(SMASH),
        Maker::Actor(0),
        sim.tick() - 1,
        RulesRegistry::builtin(),
    )
    .unwrap();
    assert_eq!(belt.slots[0].unwrap().scroll_digest, scroll.scroll_digest);
}

#[test]
fn use_refusals_change_nothing() {
    let bundle = forge_bundle(8);
    let mut sim = at_bench(&bundle);
    sim.step(&[inscribe(0, THRUST)]).unwrap();
    refused(
        &mut sim,
        technique(0),
        "Cannot use combat skill in sanctuary",
    );
    walk_to(&mut sim, 0, [18_000, 18_000]);
    walk_to(&mut sim, 0, CLEARING);
    refused(&mut sim, technique(1), "Technique belt slot is empty");
    refused(&mut sim, technique(4), "Technique belt slot out of range");
    let own = RegionIntent::UseTechnique {
        belt: 0,
        target: Some(Target::Actor(0)),
        aim: [0, 0],
    };
    refused(&mut sim, own, "Skill aim needs a direction");

    sim.step(&[technique(0)]).unwrap();
    refused(&mut sim, technique(0), "Already mid-strike");
    let skill = compiled(THRUST);
    while sim.fighter(0).unwrap().action != CombatActionState::Neutral {
        sim.step(&[IDLE]).unwrap();
    }
    if sim.fighter(0).unwrap().cooldown_ticks > 0 {
        refused(&mut sim, technique(0), "Skill on cooldown");
    }
    assert!(skill.cooldown_ticks > 0);

    // Any cooldown keeps the fighter in the save, where the edit finds it.
    let mut sim = armed(&bundle, THRUST);
    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_FORAGE_HARVEST,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    for (action, ticks, reason) in [
        ("Staggered", STAGGER_DURATION_TICKS, "Staggered"),
        ("GuardBroken", GUARD_BROKEN_DURATION_TICKS, "Guard broken"),
    ] {
        let held = format!("\"action\":{{\"{action}\":{{\"remaining_ticks\":{ticks}}}}}");
        let mut held = forged(&bundle, &sim, "\"action\":\"Neutral\"", &held).unwrap();
        refused(&mut held, technique(0), reason);
        refused(&mut held, inscribe(0, THRUST), reason);
    }
}

#[test]
fn a_technique_needs_its_compiled_stamina() {
    let bundle = forge_bundle(9);
    let mut sim = armed(&bundle, SMASH);
    let cost = compiled(SMASH).stamina_cost;
    let mut refusals = 0;
    for _ in 0..1_200 {
        let fighter = sim.fighter(0).unwrap();
        // A blow from the spirit holds even an idle fighter.
        let ready = fighter.cooldown_ticks == 0
            && fighter.hitstop_ticks == 0
            && fighter.flinch_ticks == 0
            && matches!(
                fighter.action,
                CombatActionState::Neutral | CombatActionState::Recovery { .. }
            );
        if ready {
            let affordable = sim.stamina(0).unwrap().current() >= cost;
            match sim.check(0, technique(0)) {
                Ok(()) => {
                    assert!(affordable);
                    sim.step(&[technique(0)]).unwrap();
                    continue;
                }
                Err(reason) => {
                    assert!(!affordable, "{reason}");
                    refused(&mut sim, technique(0), "Not enough stamina");
                    refusals += 1;
                }
            }
        }
        sim.step(&[IDLE]).unwrap();
    }
    assert!(refusals > 0);
}

/// More actors than any region holds.
const MAX_MAKERS: usize = 1_000;

/// The tick at which each phase of `skill` ends, counted from its entry.
fn phase_ends(skill: &CompiledSkill) -> [u64; 3] {
    let startup = u64::from(skill.startup_ticks);
    let active = startup + u64::from(skill.active_ticks);
    [startup, active, active + u64::from(skill.recovery_ticks)]
}

#[test]
fn tampered_scroll_is_rejected_on_restore() {
    let bundle = forge_bundle(10);
    let mut sim = at_bench(&bundle);
    sim.step(&[inscribe(0, THRUST)]).unwrap();
    let registry = RulesRegistry::builtin();
    let inscribed = sim.tick() - 1;
    let scroll =
        TechniqueScroll::inscribe(recipe(THRUST), Maker::Actor(0), inscribed, registry).unwrap();
    let json = |scroll: &TechniqueScroll| serde_json::to_string(scroll).unwrap();
    let plain = json(&scroll);
    // Resealing the untouched payload restores, so each refusal below is the edit's.
    forged(&bundle, &sim, &plain, &plain).unwrap();

    let mut edits = Vec::new();
    let mut edit = |change: &dyn Fn(&mut TechniqueScroll)| {
        let mut altered = scroll.clone();
        change(&mut altered);
        edits.push(json(&altered));
    };
    edit(&|s| s.scroll_digest[0] ^= 1);
    edit(&|s| s.rules_digest[31] ^= 1);
    edit(&|s| s.version += 1);
    edit(&|s| s.tick_inscribed += 1);
    edit(&|s| s.maker_id = Maker::Actor(1));
    edit(&|s| s.recipe.delivery = Delivery::OverheadSmash);
    edit(&|s| s.recipe.footwork = Footwork::LungeStep);
    edit(&|s| s.recipe.trigger = Trigger::ChargeHold);
    edit(&|s| s.recipe.catalyst = Catalyst::HeavyEdge);
    edit(&|s| s.recipe.follow_up = FollowUp::GuardFlow);
    // Sealed again under a correct digest, these still name what cannot be.
    edit(&|s| {
        (s.recipe.delivery, s.recipe.trigger) = (RECURSIVE.0, RECURSIVE.2);
        s.scroll_digest = s.compute_scroll_digest();
    });
    edit(&|s| {
        s.maker_id = Maker::Actor(1);
        s.scroll_digest = s.compute_scroll_digest();
    });
    edit(&|s| {
        s.tick_inscribed = u64::MAX;
        s.scroll_digest = s.compute_scroll_digest();
    });
    edit(&|s| {
        s.rules_digest[0] ^= 1;
        s.scroll_digest = s.compute_scroll_digest();
    });
    edits.push(plain.replacen("\"Thrust\"", "\"Teleport\"", 1));
    edits.push(plain.replacen('{', "{\"extra\":1,", 1));
    for altered in edits {
        assert_ne!(altered, plain);
        assert!(
            forged(&bundle, &sim, &plain, &altered).is_err(),
            "restored {altered}"
        );
    }
}

#[test]
fn tampered_swing_is_rejected_on_restore() {
    let bundle = forge_bundle(11);
    let skill = compiled(THRUST);
    let [startup, active, _] = phase_ends(&skill);
    let swing = TechniqueSwing::from_compiled(&skill);
    let json =
        |swing: &TechniqueSwing| format!("\"technique\":{}", serde_json::to_string(swing).unwrap());
    let plain = json(&swing);
    let mut sim = armed(&bundle, THRUST);
    sim.step(&[technique(0)]).unwrap();
    for offset in 0..=active {
        if offset > 0 {
            sim.step(&[IDLE]).unwrap();
        }
        if ![0, startup, active].contains(&offset) {
            continue;
        }
        forged(&bundle, &sim, &plain, &plain).unwrap();
        let edits: [&dyn Fn(&mut TechniqueSwing); 7] = [
            &|t| t.strike.base_damage += 1,
            &|t| t.strike.reach_mm += 1,
            &|t| t.strike.attack_id = 1,
            &|t| t.startup_ticks -= 1,
            &|t| t.recovery_ticks += 1,
            &|t| t.dodge_lock_ticks -= 1,
            &|t| t.delivery = Delivery::WideCleave,
        ];
        for (index, change) in edits.into_iter().enumerate() {
            let mut altered = swing;
            change(&mut altered);
            assert!(
                forged(&bundle, &sim, &plain, &json(&altered)).is_err(),
                "edit {index} restored at T+{offset}"
            );
        }
    }
    // The live strike must be the technique's own.
    let mut sim = armed(&bundle, THRUST);
    sim.step(&[technique(0)]).unwrap();
    for _ in 0..startup {
        sim.step(&[IDLE]).unwrap();
    }
    let strike = sim.fighter(0).unwrap().active_strike.unwrap();
    let live = |strike: &StrikeSpec| {
        format!(
            "\"active_strike\":{}",
            serde_json::to_string(strike).unwrap()
        )
    };
    let mut stronger = strike;
    stronger.base_damage += 1;
    assert!(forged(&bundle, &sim, &live(&strike), &live(&stronger)).is_err());

    // Strip the technique on the last active tick, when the phase counter
    // alone is also legal for an ordinary strike.
    for _ in 1..skill.active_ticks + skill.hitstop_ticks {
        sim.step(&[IDLE]).unwrap();
    }
    assert_eq!(sim.fighter(0).unwrap().phase_ticks, 1);
    assert!(forged(&bundle, &sim, &format!(",{plain}"), "").is_err());
}

#[test]
fn every_legal_combination_fits_the_belt_format() {
    let registry = RulesRegistry::builtin();
    let (mut legal, mut illegal) = (0, 0);
    for delivery in Delivery::ALL {
        for footwork in Footwork::ALL {
            for trigger in Trigger::ALL {
                for catalyst in Catalyst::ALL {
                    for follow_up in FollowUp::ALL {
                        let slots = (delivery, footwork, trigger, catalyst, follow_up);
                        let Ok(skill) = compile_skill(&recipe(slots), registry) else {
                            illegal += 1;
                            continue;
                        };
                        legal += 1;
                        // The widest maker and tick a scroll can carry.
                        let scroll = TechniqueScroll::inscribe(
                            recipe(slots),
                            Maker::Actor(MAX_MAKERS - 1),
                            u64::MAX,
                            registry,
                        )
                        .unwrap();
                        let binary = scroll.to_canonical_bytes().unwrap();
                        let json = scroll.to_json().unwrap();
                        assert!(binary.len() <= MAX_SCROLL_BINARY_BYTES, "{slots:?}");
                        assert!(json.len() <= MAX_SCROLL_JSON_BYTES, "{slots:?}");
                        assert_eq!(
                            TechniqueScroll::from_canonical_bytes(&binary).unwrap(),
                            scroll
                        );
                        assert_eq!(TechniqueScroll::from_json(&json).unwrap(), scroll);

                        let mut belt = TechniqueBelt::default();
                        for slot in 0..MAX_TECHNIQUE_BELT_SLOTS {
                            belt.set(slot, Some(scroll.clone())).unwrap();
                        }
                        assert!(belt.valid_with_rules(MAX_MAKERS, u64::MAX, registry));
                        assert!(
                            TechniqueSwing::from_compiled(&skill)
                                .spec(1, [1_000, 0])
                                .is_valid(),
                            "{slots:?}"
                        );
                        assert!(skill.cooldown_ticks <= MAX_PRIMITIVE_COOLDOWN_TICKS);
                        assert!(skill.stamina_cost <= MAX_STAMINA);
                    }
                }
            }
        }
    }
    assert_eq!((legal, illegal), (10_152, 1_944));
}

#[test]
fn a_swing_survives_a_save_on_every_tick_and_then_leaves_no_trace() {
    let bundle = forge_bundle(12);
    let mut sim = armed(&bundle, THRUST);
    let idle = Fighter::default();
    sim.step(&[technique(0)]).unwrap();
    // The swing carries its own compiled numbers.
    let swing = sim.fighter(0).unwrap().technique;
    assert_eq!(
        swing,
        Some(TechniqueSwing::from_compiled(&compiled(THRUST)))
    );
    let mut twin = round_trip(&bundle, &sim);
    let mut ticks = 0;
    while *sim.fighter(0).unwrap() != idle {
        // Walk off so that the spirit gives up and sleeps.
        let frame = [RegionIntent::Move([MM_PER_TICK as i16, 0, 0])];
        let frame = if sim.actor(0).unwrap().0[0] < 60_000 {
            frame
        } else {
            [IDLE]
        };
        sim.step(&frame).unwrap();
        twin.step(&frame).unwrap();
        assert_eq!(twin.digest().unwrap(), sim.digest().unwrap());
        twin = round_trip(&bundle, &sim);
        ticks += 1;
        assert!(ticks < 2_000, "{:?}", sim.fighter(0));
    }
    let saved = sim.save().unwrap();
    assert!(!payload(&saved).contains("\"fighter\""));
    assert!(payload(&saved).contains("\"belt\""));
}

#[test]
fn an_ordinary_strike_saves_without_a_technique() {
    let bundle = forge_bundle(13);
    let mut sim = armed(&bundle, THRUST);
    sim.step(&[RegionIntent::UseSkill {
        skill: PRIMITIVE_LIGHT_STRIKE,
        target: None,
        aim: [1_000, 0],
    }])
    .unwrap();
    let saved = sim.save().unwrap();
    assert!(payload(&saved).contains("\"fighter\""));
    assert!(!payload(&saved).contains("\"technique\""));
}

#[test]
fn forged_ordinary_strikes_are_rejected_on_restore() {
    let bundle = forge_bundle(13);
    for skill in [PRIMITIVE_LIGHT_STRIKE, PRIMITIVE_HEAVY_STRIKE] {
        let mut sim = armed(&bundle, THRUST);
        sim.step(&[RegionIntent::UseSkill {
            skill,
            target: None,
            aim: [1_000, 0],
        }])
        .unwrap();
        for _ in 0..action_fsm::STARTUP_TICKS {
            sim.step(&[IDLE]).unwrap();
        }
        let strike = sim.fighter(0).unwrap().active_strike.unwrap();
        round_trip(&bundle, &sim);
        let plain = serde_json::to_string(&strike).unwrap();
        let edits: [fn(&mut StrikeSpec); 5] = [
            |s| s.base_damage += 1,
            |s| s.poise_damage += 1,
            |s| s.hitstun_ticks += 1,
            |s| s.hitstop_ticks += 1,
            |s| s.whiff_extra_recovery_ticks += 1,
        ];
        for change in edits {
            let mut altered = strike;
            change(&mut altered);
            let json = serde_json::to_string(&altered).unwrap();
            assert!(forged(&bundle, &sim, &plain, &json).is_err(), "{json}");
        }
    }
}

#[test]
fn sanctuary_rejects_a_technique_in_flight() {
    let bundle = forge_bundle(14);
    let mut sim = armed(&bundle, THRUST);
    let startup = compiled(THRUST).startup_ticks;
    let mut edge = 12_000;
    while sim.in_sanctuary([edge, 12_000]) {
        edge += 100;
    }
    walk_to(&mut sim, 0, [edge + 1_000, 20_000]);
    walk_to(&mut sim, 0, [edge + 120, 12_000]);
    sim.step(&[technique(0)]).unwrap();
    for _ in 1..startup {
        sim.step(&[RegionIntent::Move([-(MM_PER_TICK as i16), 0, 0])])
            .unwrap();
    }
    let at = sim.actor(0).unwrap();
    assert!(sim.in_sanctuary([at.0[0], at.0[2]]), "{at:?}");
    while sim.fighter(0).unwrap().technique.is_some() {
        sim.step(&[IDLE]).unwrap();
        assert_eq!(sim.training_spirit(0).unwrap().hp, SPIRIT_MAX_HP);
    }
    assert_eq!(sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT), 0);
}

#[test]
fn one_technique_hits_a_target_once_and_pushes_it_back() {
    let bundle = forge_bundle(15);
    let mut sim = armed(&bundle, THRUST);
    sim.step(&[technique(0)]).unwrap();
    let start = sim.training_spirit(0).unwrap().body.position;
    let mut hits = 0;
    let mut hp = SPIRIT_MAX_HP;
    while sim.fighter(0).unwrap().technique.is_some() {
        sim.step(&[IDLE]).unwrap();
        let spirit = sim.training_spirit(0).unwrap();
        if spirit.hp < hp {
            hits += 1;
            assert!(spirit.body.position.0[0] > start.0[0], "pushed east");
        }
        hp = spirit.hp;
    }
    assert_eq!(hits, 1);
    assert!(sim.disciplines(0).unwrap().xp(DISCIPLINE_COMBAT) > 0);
}

#[test]
fn a_technique_locks_dodges_for_its_compiled_window() {
    use elnath_sim::fighter::MELEE_INPUT_BUFFER_TICKS;
    let bundle = forge_bundle(16);
    for slots in [THRUST, SMASH] {
        let skill = compiled(slots);
        // The contact holds the swing inside its active window.
        let active = phase_ends(&skill)[1] + u64::from(skill.hitstop_ticks);
        let unlock = active + u64::from(skill.dodge_cancel_lock_ticks);
        let buffer_start = unlock.saturating_sub(u64::from(MELEE_INPUT_BUFFER_TICKS));
        let mut sim = armed(&bundle, slots);
        sim.step(&[technique(0)]).unwrap();
        let dodge = RegionIntent::Dodge([0, 1_000]);
        for offset in 1..=unlock {
            if offset <= active {
                assert_eq!(
                    sim.check(0, dodge),
                    Err("Already mid-strike"),
                    "{slots:?} T+{offset}"
                );
            } else if offset <= buffer_start {
                assert_eq!(
                    sim.check(0, dodge),
                    Err("Still recovering from a strike"),
                    "{slots:?} T+{offset}"
                );
            } else {
                // Inside the early-press buffer window: accepted, but dodge must
                // wait until the compiled lock finishes.
                assert_eq!(sim.check(0, dodge), Ok(()), "{slots:?} T+{offset}");
                let mut queued = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
                queued.step(&[dodge]).unwrap();
                assert!(queued.dodge(0).is_none(), "{slots:?} T+{offset}");
                for _ in offset..unlock {
                    queued.step(&[IDLE]).unwrap();
                    assert!(queued.dodge(0).is_none(), "{slots:?} T+{offset}");
                }
                queued.step(&[IDLE]).unwrap();
                assert!(queued.dodge(0).is_some(), "{slots:?} T+{offset}");
            }
            sim.step(&[IDLE]).unwrap();
        }
        assert_eq!(sim.check(0, dodge), Ok(()), "{slots:?}");
    }
}

#[test]
fn a_locked_technique_tracks_its_target_and_steady_ticks_do_not_allocate() {
    let bundle = forge_bundle(17);
    let mut sim = Simulation::new(&bundle, 2).unwrap();
    sim.enable_living();
    walk_to_bench(&mut sim, 0);
    sim.step(&[inscribe(0, THRUST), IDLE]).unwrap();
    walk_to(&mut sim, 0, [18_000, 18_000]);
    walk_to(&mut sim, 0, CLEARING);
    walk_to(&mut sim, 1, [CLEARING[0], CLEARING[1] + 1_500]);
    let locked = RegionIntent::UseTechnique {
        belt: 0,
        target: Some(Target::Actor(1)),
        aim: [0, 0],
    };
    let unknown = RegionIntent::UseTechnique {
        belt: 0,
        target: Some(Target::Actor(2)),
        aim: [0, 0],
    };
    assert_eq!(sim.check(0, unknown), Err("Unknown target"));
    sim.step(&[locked, IDLE]).unwrap();
    for _ in 0..compiled(THRUST).startup_ticks {
        sim.step(&[IDLE, IDLE]).unwrap();
    }
    let facing = sim.fighter(0).unwrap().active_strike.unwrap().facing;
    assert!(facing[1] > 950 && facing[0].abs() < 200, "{facing:?}");

    // The same swing on ground without residents, whose routing would allocate,
    // and away from wildlife. A debug build checks the footing of every walking
    // body a second time, and that check allocates.
    let mut flat = forge_bundle(20).region;
    flat.settlement.buildings.clear();
    let flat = WorldBundle::new(flat).unwrap();
    let scroll =
        TechniqueScroll::inscribe(recipe(THRUST), Maker::Actor(0), 0, RulesRegistry::builtin())
            .unwrap();
    let mut belt = TechniqueBelt::default();
    belt.set(0, Some(scroll)).unwrap();
    let carrying = format!(
        "\"progress\":0,\"belt\":{}",
        serde_json::to_string(&belt).unwrap()
    );
    let mut sim = Simulation::new(&flat, 1).unwrap();
    sim.enable_living();
    let mut sim = forged(&flat, &sim, "\"progress\":0", &carrying).unwrap();
    walk_to(&mut sim, 0, CLEARING);
    sim.step(&[technique(0)]).unwrap();
    for _ in 0..=compiled(THRUST).startup_ticks {
        sim.step(&[IDLE]).unwrap();
    }
    assert!(sim.fighter(0).unwrap().technique.is_some());
    let roaming = sim.living().wilds.moved.clone();
    let (_, used) = heap::allocated(|| {
        for _ in 0..10 {
            sim.step(&[IDLE]).unwrap();
        }
    });
    assert_eq!(sim.living().wilds.moved, roaming, "a creature walked");
    assert!(sim.fighter(0).unwrap().technique.is_some());
    assert_eq!(used.calls, 0, "{used:?}");
}

#[test]
fn buffered_technique_fires_on_first_legal_tick() {
    use elnath_sim::fighter::MELEE_INPUT_BUFFER_TICKS;
    let bundle = forge_bundle(21);
    let mut sim = armed(&bundle, THRUST);
    sim.step(&[technique(0)]).unwrap();

    // Wait until cooldown_ticks enters the 6-tick buffer window after active frames.
    while sim.fighter(0).unwrap().cooldown_ticks > u16::from(MELEE_INPUT_BUFFER_TICKS)
        || matches!(
            sim.fighter(0).unwrap().action,
            CombatActionState::Startup | CombatActionState::Active
        )
        || sim.fighter(0).unwrap().hitstop_ticks > 0
        || sim.fighter(0).unwrap().flinch_ticks > 0
    {
        sim.step(&[IDLE]).unwrap();
    }
    let wait = sim.fighter(0).unwrap().cooldown_ticks;
    assert!(
        (1..=u16::from(MELEE_INPUT_BUFFER_TICKS)).contains(&wait),
        "expected cooldown inside buffer window, got {wait}"
    );
    assert_eq!(sim.check(0, technique(0)), Ok(()));

    let mut buffered = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
    buffered.step(&[technique(0)]).unwrap();
    sim.step(&[IDLE]).unwrap();
    assert!(buffered.fighter(0).unwrap().buffered_action.is_some());
    assert_ne!(
        buffered.fighter(0).unwrap().action,
        CombatActionState::Startup
    );

    // Advance the remaining cooldown ticks: buffered fires on the exact tick
    // cooldown hits 0, matching an unbuffered press on that same tick bit-for-bit.
    for _ in 1..wait {
        buffered.step(&[IDLE]).unwrap();
        assert!(buffered.fighter(0).unwrap().buffered_action.is_some());
        sim.step(&[IDLE]).unwrap();
    }
    buffered.step(&[IDLE]).unwrap();
    sim.step(&[technique(0)]).unwrap();
    assert_eq!(
        buffered.fighter(0).unwrap().action,
        CombatActionState::Startup
    );
    assert!(buffered.fighter(0).unwrap().technique.is_some());
    assert_eq!(buffered.fighter(0).unwrap().buffered_action, None);
    assert_eq!(buffered.digest().unwrap(), sim.digest().unwrap());
}
