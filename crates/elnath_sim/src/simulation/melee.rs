//! Melee combat (`UseSkill`, per-tick 4-phase simultaneous resolution, and
//! optional Training Spirit clearing encounter per `MECHANICS_LOCK.md` §4).
use super::{duels::Duels, sanctuary::Sanctuary, *};
use crate::combat::{
    ActiveAttackContacts, ActorId, CombatActionState, CombatEvent, CombatFaction, CombatRuleset,
    CombatScratch, CombatantSnapshot, DEFAULT_CHIP_PERMILLE, GUARD_BROKEN_DURATION_TICKS,
    HEAVY_GUARD_STAMINA_COST, STAGGER_DURATION_TICKS, StrikeSpec, position_mm_to_i64,
};
use crate::fighter::{
    BASE_POISE_THRESHOLD, BufferedMeleeKind, Fighter, GUARD_STANCE_DURATION_TICKS,
    LONGEST_FLINCH_TICKS, MAX_FIGHTER_HP, PendingStrike, SPIRIT_APPROACH_SPEED_MM, SPIRIT_DAMAGE,
    SPIRIT_ENGAGE_RANGE_MM, SPIRIT_LEASH_MM, SPIRIT_POISE_DAMAGE, SPIRIT_RECOVERY_TICKS,
    SPIRIT_TELEGRAPH_TICKS, SpiritPhase, TechniqueSwing, TrainingSpirit,
};
use crate::hitbox::{
    HEAVY_FLINCH_TICKS, HEAVY_HITSTOP_TICKS, STRIKE_COS_PERMILLE, STRIKE_REACH_MM, StrikeWeight,
};
use elnath_core::skill_forge::CompiledSkill;
use elnath_core::{
    DISCIPLINE_COMBAT, MAX_PRIMITIVE_COOLDOWN_TICKS, MAX_STAMINA, PRIMITIVE_ALCHEMIC_DISTILL,
    PRIMITIVE_FORAGE_HARVEST, PRIMITIVE_FORGE_TEMPER, PRIMITIVE_GUARD_STANCE, PRIMITIVE_HAIR_STYLE,
    PRIMITIVE_HEAVY_STRIKE, PRIMITIVE_LIGHT_STRIKE,
};
use std::cell::RefCell;

/// Training Spirit strike pushback in millimetres (small enough that an idle
/// actor reaches 0 HP inside the 6 m leash while exercising `terrain.walk`).
const SPIRIT_PUSHBACK_MM: u32 = 80;
/// Maximum horizontal sweep per `terrain.walk` pushback step in millimetres.
const MAX_PUSHBACK_STEP_MM: i64 = 1_500;
/// Preferred clearing offset in front of an actor when waking a Training Spirit.
const SPIRIT_SPAWN_OFFSET_MM: i64 = 1_500;
/// Combat discipline XP awarded per valid landed strike.
const COMBAT_XP_PER_HIT: u32 = 1;
/// Combat discipline XP bonus awarded on defeating a Training Spirit.
const COMBAT_XP_PER_VICTORY: u32 = 2;
/// Base synthetic `ActorId` namespace for per-actor Training Spirits.
const SPIRIT_ACTOR_ID_BASE: u64 = 1u64 << 32;

/// Default starter primitives usable before an actor selects a Tier-1 class.
const STARTER_PRIMITIVES: [SkillPrimitiveId; 4] = [
    PRIMITIVE_LIGHT_STRIKE,
    PRIMITIVE_HEAVY_STRIKE,
    PRIMITIVE_GUARD_STANCE,
    PRIMITIVE_FORAGE_HARVEST,
];

/// Owner-visible combatant state summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FighterView {
    pub hp: u32,
    pub max_hp: u32,
    pub poise_damage: u32,
    pub poise_threshold: u32,
    pub action: CombatActionState,
    pub cooldown_ticks: u16,
    pub pvp_opted_in: bool,
    pub duel_id: Option<u64>,
    pub in_sanctuary: bool,
}

impl Default for FighterView {
    fn default() -> Self {
        Self {
            hp: MAX_FIGHTER_HP,
            max_hp: MAX_FIGHTER_HP,
            poise_damage: 0,
            poise_threshold: BASE_POISE_THRESHOLD,
            action: CombatActionState::Neutral,
            cooldown_ticks: 0,
            pvp_opted_in: false,
            duel_id: None,
            in_sanctuary: false,
        }
    }
}

/// Reusable unsaved working memory for zero-allocation 60 Hz combat ticks.
struct MeleeScratch {
    combat: CombatScratch,
    snapshots: Vec<CombatantSnapshot>,
}

impl MeleeScratch {
    fn new() -> Self {
        Self {
            combat: CombatScratch::with_capacity(8),
            snapshots: Vec::with_capacity(8),
        }
    }
}

thread_local! {
    static MELEE_SCRATCH: RefCell<MeleeScratch> = RefCell::new(MeleeScratch::new());
}

fn primitive_unlocked(crafter: &Crafter, skill: SkillPrimitiveId, reg: &RulesRegistry) -> bool {
    let class_progress = &crafter.specialization().class_progress;
    if class_progress.active_class().is_some() {
        class_progress.active_primitives(reg).contains(&skill)
    } else {
        STARTER_PRIMITIVES.contains(&skill)
    }
}

/// Pure-integer X/Z unit-ish direction in permille (`-1000..=1000`) from `from`
/// to `to`. Returns `None` when both positions coincide on X/Z.
fn direction_permille(from: PositionMm, to: PositionMm) -> Option<[i16; 2]> {
    let dx = i128::from(to.0[0]) - i128::from(from.0[0]);
    let dz = i128::from(to.0[2]) - i128::from(from.0[2]);
    let len = (dx * dx + dz * dz).unsigned_abs().isqrt() as i128;
    if len == 0 {
        return None;
    }
    let x = ((dx * 1_000) / len).clamp(-1_000, 1_000) as i16;
    let z = ((dz * 1_000) / len).clamp(-1_000, 1_000) as i16;
    if [x, z] == [0, 0] {
        Some([dx.signum() as i16, dz.signum() as i16])
    } else {
        Some([x, z])
    }
}

fn horizontal_dist_mm(a: PositionMm, b: PositionMm) -> i64 {
    let dx = i128::from(b.0[0]) - i128::from(a.0[0]);
    let dz = i128::from(b.0[2]) - i128::from(a.0[2]);
    (dx * dx + dz * dz).unsigned_abs().isqrt() as i64
}

fn spirit_strike_spec(attack_id: u32, facing: [i16; 2]) -> StrikeSpec {
    StrikeSpec {
        attack_id,
        weight: StrikeWeight::Heavy,
        facing,
        reach_mm: STRIKE_REACH_MM,
        cos_half_permille: STRIKE_COS_PERMILLE,
        rise_mm: 500,
        base_damage: SPIRIT_DAMAGE,
        poise_damage: SPIRIT_POISE_DAMAGE,
        hyper_armor_poise: 0,
        hitstun_ticks: HEAVY_FLINCH_TICKS,
        blockstun_ticks: 12,
        hitstop_ticks: HEAVY_HITSTOP_TICKS,
        guard_stamina_cost: HEAVY_GUARD_STAMINA_COST,
        chip_permille: DEFAULT_CHIP_PERMILLE,
        pushback_mm: SPIRIT_PUSHBACK_MM,
        whiff_extra_recovery_ticks: 0,
    }
}

/// Apply horizontal pushback exclusively through [`Terrain::push`] so bodies
/// never embed in walls or leave valid ground heights. The pieces belong to a
/// tick that has already moved the body, so none counts as another tick.
pub(super) fn apply_pushback(terrain: &Terrain, body: &mut Body, delta_mm: [i64; 3]) {
    let mut rem_x = delta_mm[0];
    let mut rem_z = delta_mm[2];
    while rem_x != 0 || rem_z != 0 {
        let step_x = rem_x.clamp(-MAX_PUSHBACK_STEP_MM, MAX_PUSHBACK_STEP_MM);
        let step_z = rem_z.clamp(-MAX_PUSHBACK_STEP_MM, MAX_PUSHBACK_STEP_MM);
        terrain.push(body, [step_x as i16, step_z as i16]);
        rem_x -= step_x;
        rem_z -= step_z;
    }
}

/// Spawn a grounded, non-sanctuary Training Spirit marker in front of the
/// actor along `aim`, trying fallback angles if a wall or sanctuary blocks the
/// preferred spot.
fn spawn_spirit_marker(
    actor_body: Body,
    aim: [i16; 2],
    terrain: &Terrain,
    sanctuary: &Sanctuary,
) -> Body {
    // Widened first: `i16::MIN` has no `i16` negation for the fallback angles.
    let dir = if aim == [0, 0] {
        [1_000, 0]
    } else {
        aim.map(i32::from)
    };
    let candidates = [
        (dir, SPIRIT_SPAWN_OFFSET_MM),
        (dir, 1_000),
        ([dir[1], -dir[0]], SPIRIT_SPAWN_OFFSET_MM),
        ([-dir[1], dir[0]], SPIRIT_SPAWN_OFFSET_MM),
        ([-dir[0], -dir[1]], SPIRIT_SPAWN_OFFSET_MM),
    ];
    let [ax, _, az] = actor_body.position.0;
    for ([dx, dz], dist) in candidates {
        let (dx, dz) = (i128::from(dx), i128::from(dz));
        let len = (dx * dx + dz * dz).unsigned_abs().isqrt() as i128;
        if len == 0 {
            continue;
        }
        let ox = ((dx * i128::from(dist)) / len) as i32;
        let oz = ((dz * i128::from(dist)) / len) as i32;
        let target = PositionMm([ax.saturating_add(ox), 0, az.saturating_add(oz)]);
        if let Ok(body) = terrain.spawn(target)
            && terrain.valid(body)
            && !sanctuary.contains(xz(body.position))
            && terrain.sight_line_clear(actor_body.position, body.position)
        {
            return body;
        }
    }
    actor_body
}

/// What every strike and guard needs of its actor, whatever starts it.
fn check_ready(
    sim: &Simulation,
    actor: usize,
    guard: bool,
    stamina_cost: u16,
    target: Option<Target>,
    aim: [i16; 2],
) -> Result<(), &'static str> {
    let crafter = &sim.state.crafters[actor];
    crafter
        .fighter()
        .ticks_until_skill_ready(crafter.dodge(), guard, sim.living_rev() >= 1)?;
    if target == Some(Target::Actor(actor)) && aim == [0; 2] {
        return Err("Skill aim needs a direction");
    }
    crafter.can_spend_stamina(stamina_cost)
}

/// Whether a buffered melee action can fire immediately on this tick.
pub(super) fn can_fire_buffered(
    crafter: &Crafter,
    actor: &Body,
    actor_slot: usize,
    actor_count: usize,
    resident_count: usize,
    in_sanctuary: bool,
    kind: BufferedMeleeKind,
) -> bool {
    let valid_target = |target: Option<Target>| {
        target.is_none_or(|t| match t {
            Target::Actor(other) => other < actor_count,
            Target::Resident(res) => res < resident_count,
        })
    };
    match kind {
        BufferedMeleeKind::Dodge { direction } => {
            actor.grounded()
                && crafter
                    .fighter()
                    .ticks_until_evade_ready(crafter.dodge(), false)
                    == Ok(0)
                && crafter.check_dodge(direction).is_ok()
        }
        BufferedMeleeKind::Skill { skill, target, aim } => {
            let reg = RulesRegistry::builtin();
            let Some(prim) = reg.primitive(skill) else {
                return false;
            };
            (!prim.requires_out_of_sanctuary || !in_sanctuary)
                && primitive_unlocked(crafter, skill, reg)
                && valid_target(target)
                && !(target == Some(Target::Actor(actor_slot)) && aim == [0; 2])
                && crafter.fighter().ticks_until_skill_ready(
                    crafter.dodge(),
                    skill == PRIMITIVE_GUARD_STANCE,
                    false,
                ) == Ok(0)
                && crafter.can_spend_stamina(prim.stamina_cost).is_ok()
        }
        BufferedMeleeKind::Technique { belt, target, aim } => {
            if in_sanctuary || !valid_target(target) {
                return false;
            }
            let Ok(skill) = techniques::equipped(crafter, belt) else {
                return false;
            };
            !(target == Some(Target::Actor(actor_slot)) && aim == [0; 2])
                && crafter
                    .fighter()
                    .ticks_until_skill_ready(crafter.dodge(), false, false)
                    == Ok(0)
                && crafter.can_spend_stamina(skill.stamina_cost).is_ok()
        }
    }
}

/// Whether `actor` can throw `skill` now. The caller checks target and aim.
pub(super) fn check_technique(
    sim: &Simulation,
    actor: usize,
    skill: &CompiledSkill,
    target: Option<Target>,
    aim: [i16; 2],
) -> Result<(), &'static str> {
    if sim.in_sanctuary(xz(sim.state.actors[actor].position)) {
        return Err("Cannot use combat skill in sanctuary");
    }
    check_ready(sim, actor, false, skill.stamina_cost, target, aim)
}

pub(super) fn check(
    sim: &Simulation,
    actor: usize,
    skill: SkillPrimitiveId,
    target: Option<Target>,
    aim: [i16; 2],
) -> Result<(), &'static str> {
    let reg = RulesRegistry::builtin();
    let Some(prim) = reg.primitive(skill) else {
        return Err("Unknown skill primitive");
    };
    if target.is_none() && aim == [0; 2] {
        return Err("Skill aim needs a direction");
    }
    if let Some(target) = target {
        let valid_target = match target {
            Target::Actor(other) => other < sim.state.actors.len(),
            Target::Resident(res) => res < sim.state.residents.len(),
        };
        if !valid_target {
            return Err("Unknown target");
        }
    }
    // Option A rev-0 gate: legacy simulations keep refusing UseSkill unchanged.
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }

    let crafter = &sim.state.crafters[actor];
    let fighter = crafter.fighter();

    match skill {
        PRIMITIVE_LIGHT_STRIKE | PRIMITIVE_HEAVY_STRIKE | PRIMITIVE_GUARD_STANCE => {
            if !primitive_unlocked(crafter, skill, reg) {
                return Err("Skill not unlocked by active class");
            }
            if prim.requires_out_of_sanctuary
                && sim.in_sanctuary(xz(sim.state.actors[actor].position))
            {
                return Err("Cannot use combat skill in sanctuary");
            }
            check_ready(
                sim,
                actor,
                skill == PRIMITIVE_GUARD_STANCE,
                prim.stamina_cost,
                target,
                aim,
            )
        }
        PRIMITIVE_FORAGE_HARVEST => {
            if !primitive_unlocked(crafter, skill, reg) {
                return Err("Skill not unlocked by active class");
            }
            fighter.check_control()?;
            if crafter.has_active_craft_session() {
                return Err("Finish or cancel your craft first");
            }
            if crafter.inventory().is_full() {
                return Err("Inventory full");
            }
            fighter.check_hitstop()?;
            if fighter.cooldown_ticks > 0 {
                return Err("Skill on cooldown");
            }
            crafter.can_spend_stamina(prim.stamina_cost)?;
            Ok(())
        }
        PRIMITIVE_FORGE_TEMPER => Err("Forge temper requires an active smithing session"),
        PRIMITIVE_ALCHEMIC_DISTILL => Err("Alchemic distill requires an active alchemy session"),
        PRIMITIVE_HAIR_STYLE => Err("Hair style requires a styling mirror"),
        _ => Err("Skill primitive unavailable in melee combat"),
    }
}

/// `aim`, or the way to a targeted resident. An actor target is tracked later.
fn resolve_aim(
    actor_pos: PositionMm,
    residents: &[Resident],
    target: Option<Target>,
    aim: [i16; 2],
) -> [i16; 2] {
    match target {
        Some(Target::Resident(res)) => residents
            .get(res)
            .and_then(|r| direction_permille(actor_pos, r.position()))
            .or_else(|| (aim != [0, 0]).then_some(aim))
            .unwrap_or([1_000, 0]),
        _ => aim,
    }
}

/// The one way a strike starts. [`resolve`] times it and deals its damage.
fn start_strike(
    fighter: &mut Fighter,
    weight: StrikeWeight,
    cooldown_ticks: u16,
    technique: Option<TechniqueSwing>,
    target: Option<Target>,
    aim: [i16; 2],
) {
    let attack_id = fighter.next_attack_id.wrapping_add(1).max(1);
    fighter.clear_strike();
    fighter.next_attack_id = attack_id;
    fighter.cooldown_ticks = cooldown_ticks.min(MAX_PRIMITIVE_COOLDOWN_TICKS);
    fighter.technique = technique;
    fighter.action = CombatActionState::Startup;
    // +1 so the same tick's resolve() decrements to the full startup, making a
    // strike entered at tick T first connect on tick T + startup.
    fighter.phase_ticks = fighter.startup_ticks().saturating_add(1);
    fighter.pending_strike = Some(PendingStrike {
        attack_id,
        weight,
        target,
        aim,
    });
}

/// Start a checked technique.
pub(super) fn apply_technique(
    crafter: &mut Crafter,
    actor_pos: PositionMm,
    residents: &[Resident],
    skill: &CompiledSkill,
    target: Option<Target>,
    aim: [i16; 2],
) {
    if crafter.try_spend_stamina(skill.stamina_cost).is_err() {
        return;
    }
    let swing = TechniqueSwing::from_compiled(skill);
    start_strike(
        crafter.fighter_mut(),
        swing.strike.weight,
        skill.cooldown_ticks,
        Some(swing),
        target,
        resolve_aim(actor_pos, residents, target, aim),
    );
}

/// Start a checked skill and return the material gained by a successful harvest. `locked` is where a [`Target::Actor`] stands now.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    crafter: &mut Crafter,
    actor_pos: PositionMm,
    locked: Option<PositionMm>,
    ground: ItemKind,
    residents: &[Resident],
    skill: SkillPrimitiveId,
    target: Option<Target>,
    aim: [i16; 2],
) -> Option<ItemKind> {
    let prim = RulesRegistry::builtin().primitive(skill)?;
    crafter.try_spend_stamina(prim.stamina_cost).ok()?;

    let resolved_aim = resolve_aim(actor_pos, residents, target, aim);

    match skill {
        PRIMITIVE_LIGHT_STRIKE | PRIMITIVE_HEAVY_STRIKE => {
            let weight = if skill == PRIMITIVE_HEAVY_STRIKE {
                StrikeWeight::Heavy
            } else {
                StrikeWeight::Light
            };
            start_strike(
                crafter.fighter_mut(),
                weight,
                prim.cooldown_ticks,
                None,
                target,
                resolved_aim,
            );
        }
        PRIMITIVE_GUARD_STANCE => {
            // A stance never turns, so a lock without an aim is resolved here.
            // Strikes track theirs through startup in `resolve`.
            let facing = if resolved_aim != [0, 0] {
                resolved_aim
            } else {
                locked
                    .and_then(|at| direction_permille(actor_pos, at))
                    .unwrap_or([1_000, 0])
            };
            let fighter = crafter.fighter_mut();
            fighter.cooldown_ticks = prim.cooldown_ticks.min(MAX_PRIMITIVE_COOLDOWN_TICKS);
            fighter.action = CombatActionState::Guard {
                facing,
                guard_ticks: 0,
            };
            // +1 so same-tick resolve() leaves GUARD_STANCE_DURATION_TICKS ticks.
            fighter.phase_ticks = GUARD_STANCE_DURATION_TICKS.saturating_add(1);
            fighter.clear_strike();
        }
        PRIMITIVE_FORAGE_HARVEST => {
            let before = crafter.inventory().items().len();
            crafter.forage_harvest(ground);
            crafter.fighter_mut().cooldown_ticks =
                prim.cooldown_ticks.min(MAX_PRIMITIVE_COOLDOWN_TICKS);
            return (crafter.inventory().items().len() > before).then_some(ground);
        }
        _ => {}
    }
    None
}

/// Per-tick 4-phase simultaneous combat resolution invoked after actor movement
/// and before resident ticks. Zero heap allocations once warm.
pub(super) fn resolve(
    actors: &mut [Body],
    crafters: &mut [Crafter],
    terrain: &Terrain,
    sanctuary: &Sanctuary,
    _duels: &mut Duels,
    _tick: u64,
) {
    if crafters.iter().all(|c| c.fighter().is_idle()) {
        return;
    }

    // -------------------------------------------------------------------------
    // Step 1: Advance per-actor timers, target-lock aim, and Training Spirit AI
    // -------------------------------------------------------------------------
    let actor_count = actors.len().min(crafters.len());
    for slot in 0..actor_count {
        let dodge = crafters[slot].dodge();
        let actor_body = actors[slot];

        // Resolve target-lock aim for Target::Actor before mutating fighter.
        let target_actor_facing =
            crafters[slot]
                .fighter()
                .pending_strike
                .and_then(|ps| match ps.target {
                    Some(Target::Actor(other)) if other < actor_count && other != slot => {
                        direction_permille(actor_body.position, actors[other].position)
                    }
                    _ => None,
                });

        let fighter = crafters[slot].fighter_mut();
        fighter.cooldown_ticks = fighter.cooldown_ticks.saturating_sub(1);

        if let Some(ps) = fighter.pending_strike.as_mut()
            && let Some(facing) = target_actor_facing
        {
            ps.aim = facing;
        }

        let mut just_started_strike_aim: Option<[i16; 2]> = None;

        if dodge.is_some() && fighter.check_control().is_ok() {
            // `Fighter::ticks_until_evade_ready` only lets a dodge cut late recovery short.
            // A stagger or flinch taken during a dodge still counts down below.
            fighter.action = CombatActionState::Neutral;
            fighter.phase_ticks = 0;
            fighter.clear_strike();
        } else if fighter.hitstop_ticks == 0 {
            // A hitstop freezes the action and flinch, not the cooldown.
            if fighter.flinch_ticks > 0 {
                fighter.flinch_ticks -= 1;
            }
            match fighter.action {
                CombatActionState::Startup => {
                    if fighter.phase_ticks > fighter.startup_ticks() {
                        // Tick T entry: decrement to the full startup.
                        fighter.phase_ticks -= 1;
                        just_started_strike_aim = fighter
                            .pending_strike
                            .map(|ps| if ps.aim != [0, 0] { ps.aim } else { [1_000, 0] });
                    } else if fighter.phase_ticks > 1 {
                        fighter.phase_ticks -= 1;
                    } else if let Some(ps) = fighter.pending_strike.take() {
                        let facing = if ps.aim != [0, 0] { ps.aim } else { [1_000, 0] };
                        let spec = fighter.strike_spec(ps.weight, ps.attack_id, facing);
                        fighter.action = CombatActionState::Active;
                        fighter.phase_ticks = fighter.active_ticks();
                        fighter.active_strike = Some(spec);
                        fighter.active_contacts = ActiveAttackContacts::for_attack(ps.attack_id);
                    } else {
                        fighter.action = CombatActionState::Neutral;
                        fighter.phase_ticks = 0;
                        fighter.technique = None;
                    }
                }
                CombatActionState::Active => {
                    if fighter.phase_ticks > 1 {
                        fighter.phase_ticks -= 1;
                    } else {
                        let whiff_extra = if fighter.active_contacts.had_solid_contact {
                            0
                        } else {
                            fighter
                                .active_strike
                                .map_or(0, |s| s.whiff_extra_recovery_ticks)
                        };
                        fighter.action = CombatActionState::Recovery { punishable: true };
                        fighter.phase_ticks = fighter.recovery_ticks().saturating_add(whiff_extra);
                        fighter.active_strike = None;
                        fighter.active_contacts = ActiveAttackContacts::empty();
                    }
                }
                CombatActionState::Recovery { .. } => {
                    if fighter.phase_ticks > 1 {
                        fighter.phase_ticks -= 1;
                    } else {
                        fighter.action = CombatActionState::Neutral;
                        fighter.phase_ticks = 0;
                        fighter.combo_hits = 0;
                        fighter.technique = None;
                    }
                }
                CombatActionState::Guard {
                    facing,
                    guard_ticks,
                } => {
                    if fighter.phase_ticks > GUARD_STANCE_DURATION_TICKS {
                        // Tick T entry: leave guard_ticks at 0 for Just Guard window.
                        fighter.phase_ticks -= 1;
                    } else if fighter.phase_ticks > 1 {
                        fighter.phase_ticks -= 1;
                        fighter.action = CombatActionState::Guard {
                            facing,
                            guard_ticks: guard_ticks.saturating_add(1),
                        };
                    } else {
                        fighter.action = CombatActionState::Neutral;
                        fighter.phase_ticks = 0;
                    }
                }
                CombatActionState::GuardBroken { remaining_ticks } => {
                    if remaining_ticks > 1 {
                        fighter.action = CombatActionState::GuardBroken {
                            remaining_ticks: remaining_ticks - 1,
                        };
                    } else {
                        fighter.action = CombatActionState::Neutral;
                    }
                }
                CombatActionState::Staggered { remaining_ticks } => {
                    if remaining_ticks > 1 {
                        fighter.action = CombatActionState::Staggered {
                            remaining_ticks: remaining_ticks - 1,
                        };
                    } else {
                        fighter.action = CombatActionState::Neutral;
                    }
                }
                CombatActionState::Dodge { .. } => {
                    fighter.action = CombatActionState::Neutral;
                    fighter.phase_ticks = 0;
                }
                CombatActionState::Neutral => {
                    fighter.phase_ticks = 0;
                    if fighter.flinch_ticks == 0 {
                        fighter.combo_hits = 0;
                    }
                }
            }
        }

        // Wake the clearing Training Spirit on a strike outside sanctuary.
        if let Some(aim) = just_started_strike_aim
            && fighter.training_spirit.is_none()
            && !sanctuary.contains(xz(actor_body.position))
        {
            let marker = spawn_spirit_marker(actor_body, aim, terrain, sanctuary);
            fighter.training_spirit = Some(TrainingSpirit::awake(marker, actor_body));
        }

        // Advance awake Training Spirit AI (approach -> 60t telegraph -> 1t active -> 90t recovery).
        if fighter.spirit_hitstop_ticks == 0
            && let Some(spirit) = fighter.training_spirit.as_mut()
        {
            if spirit.staggered_ticks > 0 {
                spirit.staggered_ticks -= 1;
            } else {
                spirit.combo_hits = 0;
                match spirit.phase {
                    SpiritPhase::Approach => {
                        let dist = horizontal_dist_mm(spirit.body.position, actor_body.position);
                        if dist <= SPIRIT_ENGAGE_RANGE_MM {
                            let facing =
                                direction_permille(spirit.body.position, actor_body.position)
                                    .unwrap_or([1_000, 0]);
                            spirit.phase = SpiritPhase::Telegraph {
                                remaining_ticks: SPIRIT_TELEGRAPH_TICKS,
                                facing,
                            };
                        } else {
                            let dx = i128::from(actor_body.position.0[0])
                                - i128::from(spirit.body.position.0[0]);
                            let dz = i128::from(actor_body.position.0[2])
                                - i128::from(spirit.body.position.0[2]);
                            let step = i128::from(SPIRIT_APPROACH_SPEED_MM).min(i128::from(dist));
                            let sx = ((dx * step) / i128::from(dist.max(1))) as i16;
                            let sz = ((dz * step) / i128::from(dist.max(1))) as i16;
                            terrain.walk(&mut spirit.body, [sx, 0, sz]);
                        }
                    }
                    SpiritPhase::Telegraph {
                        remaining_ticks,
                        facing,
                    } => {
                        if remaining_ticks > 1 {
                            spirit.phase = SpiritPhase::Telegraph {
                                remaining_ticks: remaining_ticks - 1,
                                facing,
                            };
                        } else {
                            let attack_id = spirit.next_attack_id.wrapping_add(1).max(1);
                            spirit.next_attack_id = attack_id;
                            spirit.active_contacts = ActiveAttackContacts::for_attack(attack_id);
                            spirit.phase = SpiritPhase::Active { facing, attack_id };
                        }
                    }
                    SpiritPhase::Active { .. } => {
                        spirit.active_contacts = ActiveAttackContacts::empty();
                        spirit.phase = SpiritPhase::Recovery {
                            remaining_ticks: SPIRIT_RECOVERY_TICKS,
                        };
                    }
                    SpiritPhase::Recovery { remaining_ticks } => {
                        if remaining_ticks > 1 {
                            spirit.phase = SpiritPhase::Recovery {
                                remaining_ticks: remaining_ticks - 1,
                            };
                        } else {
                            spirit.phase = SpiritPhase::Approach;
                        }
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Step 2: Run 4-phase simultaneous CombatScratch::resolve (0 allocs warm)
    // -------------------------------------------------------------------------
    MELEE_SCRATCH.with(|cell| {
        let mut scratch = cell.borrow_mut();
        let MeleeScratch { combat, snapshots } = &mut *scratch;
        snapshots.clear();

        for slot in 0..actor_count {
            // A frozen strike touches nobody new until its owner is released,
            // but it is still the strike whose hyper armor covers them.
            let [held, spirit_held] = crafters[slot].fighter_mut().spend_hitstop();
            let crafter = &crafters[slot];
            let fighter = crafter.fighter();
            let pos = actors[slot].position;
            let stamina = crafter.stamina().current();
            let snapshot_action = if let Some(dodge) = crafter.dodge() {
                // The active dodge owns defense even if a startup hit left
                // the underlying fighter staggered. Resolve the whole hit group
                // against the actual motion offset before applying any damage.
                match dodge.motion_offset() {
                    Some(offset) => CombatActionState::Dodge { offset },
                    None => CombatActionState::Recovery { punishable: false },
                }
            } else {
                fighter.action
            };
            let active_strike = if snapshot_action == CombatActionState::Active {
                fighter.active_strike
            } else {
                None
            };

            snapshots.push(CombatantSnapshot {
                actor_id: ActorId(slot as u64),
                faction: CombatFaction::Player,
                pos_mm: position_mm_to_i64(pos),
                move_delta_mm: [0, 0, 0],
                hp: fighter.hp,
                max_hp: fighter.max_hp,
                stamina,
                max_stamina: crafter
                    .dodge()
                    .map_or(MAX_STAMINA, crate::Dodge::stamina_ceiling),
                exhausted: stamina == 0,
                poise_damage_taken: fighter.poise_damage,
                poise_threshold: fighter.poise_threshold,
                combo_hits_received: fighter.combo_hits,
                post_stagger_immunity_ticks: fighter.post_stagger_immunity_ticks,
                in_sanctuary: sanctuary.contains(xz(pos)),
                duel_id: fighter.duel_id,
                action: snapshot_action,
                active_strike,
                held,
                active_contacts: fighter.active_contacts,
            });

            if let Some(spirit) = fighter.training_spirit {
                let (spirit_action, spirit_strike) = if spirit.staggered_ticks > 0 {
                    (
                        CombatActionState::Staggered {
                            remaining_ticks: spirit.staggered_ticks,
                        },
                        None,
                    )
                } else {
                    match spirit.phase {
                        SpiritPhase::Approach => (CombatActionState::Neutral, None),
                        SpiritPhase::Telegraph { .. } => (CombatActionState::Startup, None),
                        SpiritPhase::Active { facing, attack_id } => (
                            CombatActionState::Active,
                            Some(spirit_strike_spec(attack_id, facing)),
                        ),
                        SpiritPhase::Recovery { .. } => {
                            (CombatActionState::Recovery { punishable: true }, None)
                        }
                    }
                };

                snapshots.push(CombatantSnapshot {
                    actor_id: ActorId(SPIRIT_ACTOR_ID_BASE + slot as u64),
                    faction: CombatFaction::HostileNpc,
                    pos_mm: position_mm_to_i64(spirit.body.position),
                    move_delta_mm: [0, 0, 0],
                    hp: spirit.hp,
                    max_hp: spirit.max_hp,
                    stamina: MAX_STAMINA,
                    max_stamina: MAX_STAMINA,
                    exhausted: false,
                    poise_damage_taken: spirit.poise_damage,
                    poise_threshold: spirit.poise_threshold,
                    combo_hits_received: spirit.combo_hits,
                    post_stagger_immunity_ticks: spirit.post_stagger_immunity_ticks,
                    in_sanctuary: sanctuary.contains(xz(spirit.body.position)),
                    duel_id: None,
                    action: spirit_action,
                    active_strike: spirit_strike,
                    held: spirit_held,
                    active_contacts: spirit.active_contacts,
                });
            }
        }

        let Ok(view) = combat.resolve(CombatRuleset::Pve, snapshots) else {
            return;
        };

        // Post-stagger immunity is time spent free to act. The resolver counts it
        // down for every snapshot not shown as staggered, so a combatant held by
        // hitstop keeps the count here.
        let held = |id: ActorId| snapshots.iter().any(|s| s.actor_id == id && s.held);

        // Apply resolved outcomes to actors and Training Spirits.
        for outcome in view.outcomes {
            if outcome.actor_id.0 < actor_count as u64 {
                let slot = outcome.actor_id.0 as usize;
                crafters[slot].apply_combat_stamina(outcome.stamina);
                let fighter = crafters[slot].fighter_mut();
                fighter.hp = outcome.hp;
                fighter.poise_damage = outcome.poise_damage_taken;
                fighter.combo_hits = outcome.combo_hits_received;
                // A dodge hides a stagger from the resolver, so ask the fighter.
                // No new stagger can land while the count is above zero.
                if fighter.post_stagger_immunity_ticks == 0
                    || !(matches!(fighter.action, CombatActionState::Staggered { .. })
                        || held(outcome.actor_id))
                {
                    fighter.post_stagger_immunity_ticks = outcome.post_stagger_immunity_ticks;
                }
                Fighter::hold(&mut fighter.hitstop_ticks, outcome.hitstop_ticks);
                if fighter.action == CombatActionState::Active
                    && outcome.active_contacts.attack_id.is_some()
                {
                    fighter.active_contacts = outcome.active_contacts;
                }
                if outcome.staggered_ticks > 0 {
                    fighter.action = CombatActionState::Staggered {
                        remaining_ticks: outcome.staggered_ticks.min(STAGGER_DURATION_TICKS),
                    };
                    fighter.phase_ticks = 0;
                    fighter.flinch_ticks = 0;
                    fighter.buffered_action = None;
                    fighter.clear_strike();
                } else if outcome.guard_broken_ticks > 0 {
                    fighter.action = CombatActionState::GuardBroken {
                        remaining_ticks: outcome
                            .guard_broken_ticks
                            .min(GUARD_BROKEN_DURATION_TICKS),
                    };
                    fighter.phase_ticks = 0;
                    fighter.flinch_ticks = 0;
                    fighter.buffered_action = None;
                    fighter.clear_strike();
                } else if outcome.hitstun_ticks > 0
                    && !matches!(
                        fighter.action,
                        CombatActionState::Staggered { .. } | CombatActionState::GuardBroken { .. }
                    )
                {
                    fighter.flinch_ticks = fighter
                        .flinch_ticks
                        .max(outcome.hitstun_ticks.min(LONGEST_FLINCH_TICKS));
                    fighter.action = CombatActionState::Neutral;
                    fighter.phase_ticks = 0;
                    fighter.clear_strike();
                }
                if outcome.pushback_delta_mm[0] != 0 || outcome.pushback_delta_mm[2] != 0 {
                    apply_pushback(terrain, &mut actors[slot], outcome.pushback_delta_mm);
                }
            } else if outcome.actor_id.0 >= SPIRIT_ACTOR_ID_BASE {
                let slot = (outcome.actor_id.0 - SPIRIT_ACTOR_ID_BASE) as usize;
                if slot < actor_count
                    && let fighter = crafters[slot].fighter_mut()
                    && let Some(spirit) = fighter.training_spirit.as_mut()
                {
                    Fighter::hold(&mut fighter.spirit_hitstop_ticks, outcome.hitstop_ticks);
                    spirit.hp = outcome.hp;
                    spirit.poise_damage = outcome.poise_damage_taken;
                    spirit.combo_hits = outcome.combo_hits_received;
                    if spirit.post_stagger_immunity_ticks == 0 || !held(outcome.actor_id) {
                        spirit.post_stagger_immunity_ticks = outcome.post_stagger_immunity_ticks;
                    }
                    if matches!(spirit.phase, SpiritPhase::Active { .. })
                        && outcome.active_contacts.attack_id.is_some()
                    {
                        spirit.active_contacts = outcome.active_contacts;
                    }
                    if outcome.staggered_ticks > 0 {
                        spirit.staggered_ticks =
                            outcome.staggered_ticks.min(STAGGER_DURATION_TICKS);
                        spirit.phase = SpiritPhase::Approach;
                        spirit.active_contacts = ActiveAttackContacts::empty();
                    }
                    if outcome.pushback_delta_mm[0] != 0 || outcome.pushback_delta_mm[2] != 0 {
                        apply_pushback(terrain, &mut spirit.body, outcome.pushback_delta_mm);
                    }
                }
            }
        }

        // Award Combat discipline XP for valid landed hits.
        for event in view.events {
            if let CombatEvent::Hit {
                attacker, damage, ..
            } = *event
                && damage > 0
                && attacker.0 < actor_count as u64
            {
                crafters[attacker.0 as usize]
                    .practise_discipline(DISCIPLINE_COMBAT, COMBAT_XP_PER_HIT);
            }
        }
    });

    // -------------------------------------------------------------------------
    // Step 3: Encounter outcome (defeat before victory on ties) & leash checks
    // -------------------------------------------------------------------------
    for slot in 0..actor_count {
        let (body, crafter) = (&mut actors[slot], &mut crafters[slot]);
        let fighter = crafter.fighter();
        let spirit = fighter.training_spirit;
        // Leash break when outside 6 m from the clearing marker (once not mid-swing).
        let mid_swing = matches!(
            fighter.action,
            CombatActionState::Startup | CombatActionState::Active
        );
        let strayed = |at: PositionMm, spirit: &TrainingSpirit| {
            horizontal_dist_mm(at, spirit.marker.position) > SPIRIT_LEASH_MM
        };
        if fighter.hp == 0 {
            if let Some(spirit) = spirit {
                *body = spirit.entrance;
            }
            crafter.fighter_mut().reset_encounter();
            crafter.reset_combat_defeat();
        } else if spirit.is_some_and(|s| s.hp == 0) {
            crafter.practise_discipline(DISCIPLINE_COMBAT, COMBAT_XP_PER_VICTORY);
            crafter.fighter_mut().reset_encounter();
        } else if !mid_swing
            && spirit.is_some_and(|s| strayed(body.position, &s) || strayed(s.body.position, &s))
        {
            crafter.fighter_mut().reset_encounter();
        }
        crafter.settle_combat();
    }
}

pub fn view(crafter: &Crafter, in_sanctuary: bool) -> FighterView {
    let f = crafter.fighter();
    FighterView {
        hp: f.hp,
        max_hp: f.max_hp,
        poise_damage: f.poise_damage,
        poise_threshold: f.poise_threshold,
        action: f.action,
        cooldown_ticks: f.cooldown_ticks,
        pvp_opted_in: f.pvp_opted_in,
        duel_id: f.duel_id,
        in_sanctuary,
    }
}

impl Simulation {
    /// Active fighter combat state for `slot`.
    pub fn fighter(&self, slot: usize) -> Option<&Fighter> {
        self.state.crafters.get(slot).map(Crafter::fighter)
    }

    /// Awake Training Spirit state for `slot`, or `None` while idle/asleep.
    pub fn training_spirit(&self, slot: usize) -> Option<&TrainingSpirit> {
        self.state
            .crafters
            .get(slot)
            .and_then(|c| c.fighter().training_spirit.as_ref())
    }

    /// Deterministic non-sanctuary clearing point in this region suitable for
    /// waking the optional Training Spirit encounter.
    pub fn training_clearing(&self) -> Option<PositionMm> {
        let [sx, _, sz] = self.spawn.position.0;
        let width = self.terrain.width_mm;
        let step = 4_000_i32;
        for ring in 1..=((width / step).max(1)) {
            let r = ring * step;
            let probes = [
                [sx + r, sz],
                [sx, sz + r],
                [sx - r, sz],
                [sx, sz - r],
                [sx + r, sz + r],
                [sx - r, sz + r],
                [sx + r, sz - r],
                [sx - r, sz - r],
            ];
            for [x, z] in probes {
                if !(EDGE_MARGIN_MM..=width - EDGE_MARGIN_MM).contains(&x)
                    || !(EDGE_MARGIN_MM..=width - EDGE_MARGIN_MM).contains(&z)
                {
                    continue;
                }
                if self.in_sanctuary([x, z]) {
                    continue;
                }
                if let Ok(body) = self.terrain.spawn(PositionMm([x, 0, z]))
                    && self.terrain.valid(body)
                {
                    return Some(body.position);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::{COMBO_HITSTUN_DECAY_PER_HIT, POST_STAGGER_IMMUNITY_TICKS as WINDOW};
    use elnath_core::RegionId;

    const IDLE: RegionIntent = RegionIntent::Move([0; 3]);
    const STAGGERED: CombatActionState = CombatActionState::Staggered {
        remaining_ticks: STAGGER_DURATION_TICKS,
    };

    fn arena_bundle() -> WorldBundle {
        elnath_worldgen::generate(RegionId {
            seed: 7,
            x: 0,
            z: 0,
        })
        .unwrap()
    }

    /// One actor in open ground with a Training Spirit 1.2 m to the east.
    fn arena() -> Simulation {
        let mut sim = Simulation::new(&arena_bundle(), 1).unwrap();
        sim.enable_living();
        let clearing = sim.training_clearing().unwrap();
        let body = sim.terrain.spawn(clearing).unwrap();
        sim.state.actors[0] = body;
        let mut spirit = TrainingSpirit::awake(body, body);
        let [x, _, z] = clearing.0;
        spirit.body = sim.terrain.spawn(PositionMm([x + 1_200, 0, z])).unwrap();
        spirit.phase = SpiritPhase::Recovery {
            remaining_ticks: SPIRIT_RECOVERY_TICKS,
        };
        sim.state.crafters[0].fighter_mut().training_spirit = Some(spirit);
        sim
    }

    fn fighter(sim: &mut Simulation) -> &mut Fighter {
        sim.state.crafters[0].fighter_mut()
    }

    fn spirit(sim: &mut Simulation) -> &mut TrainingSpirit {
        fighter(sim).training_spirit.as_mut().unwrap()
    }

    /// Land a spirit blow that would break the fighter's poise on this tick.
    fn blow_on_fighter(sim: &mut Simulation) {
        let [x, y, z] = sim.state.actors[0].position.0;
        let fighter = fighter(sim);
        fighter.hp = fighter.max_hp;
        fighter.poise_damage = fighter.poise_threshold - 1;
        fighter.spirit_hitstop_ticks = 0;
        let spirit = fighter.training_spirit.as_mut().unwrap();
        spirit.body.position = PositionMm([x + 1_200, y, z]);
        spirit.phase = SpiritPhase::Telegraph {
            remaining_ticks: 1,
            facing: [-1_000, 0],
        };
        sim.step(&[IDLE]).unwrap();
    }

    /// Land a fighter blow that would break the spirit's poise on this tick.
    fn blow_on_spirit(sim: &mut Simulation) {
        let [x, y, z] = sim.state.actors[0].position.0;
        let fighter = fighter(sim);
        fighter.hitstop_ticks = 0;
        fighter.next_attack_id += 1;
        let id = fighter.next_attack_id;
        fighter.action = CombatActionState::Active;
        fighter.phase_ticks = 2;
        fighter.active_strike = Some(fighter.strike_spec(StrikeWeight::Heavy, id, [1_000, 0]));
        fighter.active_contacts = ActiveAttackContacts::for_attack(id);
        let spirit = fighter.training_spirit.as_mut().unwrap();
        spirit.hp = spirit.max_hp;
        spirit.poise_damage = spirit.poise_threshold - 1;
        spirit.body.position = PositionMm([x + 1_200, y, z]);
        sim.step(&[IDLE]).unwrap();
    }

    #[test]
    fn a_fighter_keeps_the_whole_window_for_free_ticks_then_staggers_again() {
        let mut sim = arena();
        blow_on_fighter(&mut sim);
        assert_eq!(fighter(&mut sim).action, STAGGERED);
        assert!(fighter(&mut sim).hitstop_ticks > 0);
        while matches!(
            fighter(&mut sim).action,
            CombatActionState::Staggered { .. }
        ) {
            assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW);
            sim.step(&[IDLE]).unwrap();
        }
        // The tick that ends the stagger is the first of the window.
        assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW - 1);

        blow_on_fighter(&mut sim);
        assert_eq!(fighter(&mut sim).action, CombatActionState::Neutral);
        assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW - 2);
        let hold = fighter(&mut sim).hitstop_ticks;
        assert!(hold > 0, "the blow must still connect");
        for _ in 0..hold {
            sim.step(&[IDLE]).unwrap();
            assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW - 2);
        }
        for left in (0..WINDOW - 2).rev() {
            sim.step(&[IDLE]).unwrap();
            assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, left);
        }
        sim.step(&[IDLE]).unwrap();
        assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, 0);

        blow_on_fighter(&mut sim);
        assert_eq!(fighter(&mut sim).action, STAGGERED);
        assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW);
    }

    #[test]
    fn perfect_evade_refunds_exactly_120_and_replays_through_recovery() {
        let bundle = arena_bundle();
        let mut live = arena();
        spirit(&mut live).phase = SpiritPhase::Telegraph {
            remaining_ticks: 5,
            facing: [-1_000, 0],
        };
        live.step(&[RegionIntent::Dodge([1_000, 0])]).unwrap();
        for _ in 1..4 {
            live.step(&[IDLE]).unwrap();
        }
        let before = live.stamina(0).unwrap();
        assert_eq!(before.current(), 420);
        let mut replay = Simulation::restore(&bundle, &live.save().unwrap()).unwrap();
        for sim in [&mut live, &mut replay] {
            sim.step(&[IDLE]).unwrap();
            let paid = sim.stamina(0).unwrap();
            assert_eq!(paid.current(), before.current() + 120);
            assert_eq!(paid.regen_delay(), before.regen_delay() - 1);
        }
        assert_eq!(live.digest().unwrap(), replay.digest().unwrap());
        let mut restored = Simulation::restore(&bundle, &live.save().unwrap()).unwrap();
        while live.dodge(0).is_some() {
            assert_eq!(live.stamina(0).unwrap().current(), 540);
            live.step(&[IDLE]).unwrap();
            restored.step(&[IDLE]).unwrap();
            assert_eq!(live.digest().unwrap(), restored.digest().unwrap());
        }
    }

    #[test]
    fn dodge_blocks_poise_breaks_only_inside_the_iframes() {
        for offset in 3..=16 {
            let mut sim = arena();
            sim.step(&[RegionIntent::Dodge([1_000, 0])]).unwrap();
            for _ in 1..offset {
                sim.step(&[IDLE]).unwrap();
            }
            blow_on_fighter(&mut sim);
            assert_eq!(spirit(&mut sim).active_contacts.targets(), &[ActorId(0)]);
            let f = fighter(&mut sim);
            if (4..=15).contains(&offset) {
                assert_eq!(f.hp, f.max_hp);
                assert_eq!(f.poise_damage, f.poise_threshold - 1);
                assert_eq!(f.action, CombatActionState::Neutral);
                assert_eq!(f.hitstop_ticks, 0);
                assert_eq!(f.post_stagger_immunity_ticks, 0);
                assert_eq!(
                    sim.stamina(0).unwrap().current(),
                    if offset <= 9 { 540 } else { 420 }
                );
            } else {
                assert!(f.hp < f.max_hp);
                assert_eq!(f.action, STAGGERED);
                assert_eq!(f.post_stagger_immunity_ticks, WINDOW);
            }
        }
    }

    #[test]
    fn a_dodge_under_way_does_not_spend_the_window_during_a_stagger() {
        let mut sim = arena();
        sim.step(&[RegionIntent::Dodge([1_000, 0])]).unwrap();
        fighter(&mut sim).action = STAGGERED;
        fighter(&mut sim).post_stagger_immunity_ticks = WINDOW;
        for offset in 1..STAGGER_DURATION_TICKS {
            if offset == 4 {
                blow_on_fighter(&mut sim);
                let f = fighter(&mut sim);
                assert_eq!(f.hp, f.max_hp);
                assert_eq!(f.poise_damage, f.poise_threshold - 1);
                assert_eq!(
                    f.action,
                    CombatActionState::Staggered {
                        remaining_ticks: STAGGER_DURATION_TICKS - offset,
                    }
                );
            } else {
                sim.step(&[IDLE]).unwrap();
            }
            assert!(sim.dodge(0).is_some());
            assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW);
        }
        sim.step(&[IDLE]).unwrap();
        assert_eq!(fighter(&mut sim).action, CombatActionState::Neutral);
        assert_eq!(fighter(&mut sim).post_stagger_immunity_ticks, WINDOW - 1);
    }

    #[test]
    fn a_spirit_keeps_the_whole_window_for_free_ticks_then_staggers_again() {
        let mut sim = arena();
        blow_on_spirit(&mut sim);
        assert_eq!(spirit(&mut sim).staggered_ticks, STAGGER_DURATION_TICKS);
        while spirit(&mut sim).staggered_ticks > 0 {
            assert_eq!(spirit(&mut sim).post_stagger_immunity_ticks, WINDOW);
            sim.step(&[IDLE]).unwrap();
        }
        assert_eq!(spirit(&mut sim).post_stagger_immunity_ticks, WINDOW - 1);

        blow_on_spirit(&mut sim);
        assert_eq!(spirit(&mut sim).staggered_ticks, 0);
        assert_eq!(spirit(&mut sim).post_stagger_immunity_ticks, WINDOW - 2);
        let hold = fighter(&mut sim).spirit_hitstop_ticks;
        assert!(hold > 0, "the blow must still connect");
        for _ in 0..hold {
            sim.step(&[IDLE]).unwrap();
            assert_eq!(spirit(&mut sim).post_stagger_immunity_ticks, WINDOW - 2);
        }
        for left in (0..WINDOW - 2).rev() {
            sim.step(&[IDLE]).unwrap();
            assert_eq!(spirit(&mut sim).post_stagger_immunity_ticks, left);
        }

        blow_on_spirit(&mut sim);
        assert_eq!(spirit(&mut sim).staggered_ticks, STAGGER_DURATION_TICKS);
        assert_eq!(spirit(&mut sim).post_stagger_immunity_ticks, WINDOW);
    }

    #[test]
    fn flinch_preserves_combo_until_recovery_and_stagger_supersedes_flinch_and_buffer() {
        let mut sim = arena();
        // First non-staggering blow (poise_damage 0 + 35 < 100): applies flinch, combo_hits = 1.
        let [x, y, z] = sim.state.actors[0].position.0;
        let hit_once = |sim: &mut Simulation| {
            let f = fighter(sim);
            f.hp = f.max_hp;
            f.spirit_hitstop_ticks = 0;
            let s = f.training_spirit.as_mut().unwrap();
            s.body.position = PositionMm([x + 1_200, y, z]);
            s.phase = SpiritPhase::Telegraph {
                remaining_ticks: 1,
                facing: [-1_000, 0],
            };
            sim.step(&[IDLE]).unwrap();
        };

        hit_once(&mut sim);
        assert_eq!(fighter(&mut sim).flinch_ticks, HEAVY_FLINCH_TICKS);
        assert_eq!(fighter(&mut sim).combo_hits, 1);

        // Wait out hitstop + 5 ticks of flinch: combo_hits must stay 1 while flinching.
        let hitstop = fighter(&mut sim).hitstop_ticks;
        for _ in 0..hitstop + 5 {
            sim.step(&[IDLE]).unwrap();
        }
        assert!(fighter(&mut sim).flinch_ticks > 0);
        assert_eq!(fighter(&mut sim).combo_hits, 1);

        // Second non-staggering blow during flinch: combo_hits -> 2, flinch takes max
        // (with -4 hitstun decay -> 32 ticks > remaining flinch).
        hit_once(&mut sim);
        assert_eq!(fighter(&mut sim).combo_hits, 2);
        assert_eq!(
            fighter(&mut sim).flinch_ticks,
            HEAVY_FLINCH_TICKS - COMBO_HITSTUN_DECAY_PER_HIT
        );

        // Wait until late flinch and buffer a Light Strike, then land a poise-breaking blow.
        while fighter(&mut sim).hitstop_ticks > 0 || fighter(&mut sim).flinch_ticks > 3 {
            sim.step(&[IDLE]).unwrap();
        }
        sim.step(&[RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1_000, 0],
        }])
        .unwrap();
        assert!(fighter(&mut sim).buffered_action.is_some());

        // Third blow breaks poise -> Staggered supersedes flinch and clears buffered_action!
        blow_on_fighter(&mut sim);
        let f = fighter(&mut sim);
        assert_eq!(f.action, STAGGERED);
        assert_eq!(f.flinch_ticks, 0);
        assert_eq!(f.buffered_action, None);
    }

    #[test]
    fn armored_trade_resists_flinch_while_post_stagger_immunity_still_flinches() {
        let mut sim = arena();
        let [x, y, z] = sim.state.actors[0].position.0;

        // Heavy strike Active (hyper_armor_poise = 40, remaining poise = 100 >= 35) trading with spirit:
        // combat.rs classifies ArmoredTrade and sets hitstun_ticks = 0 -> fighter does NOT flinch!
        {
            let f = fighter(&mut sim);
            f.next_attack_id += 1;
            let id = f.next_attack_id;
            f.action = CombatActionState::Active;
            f.phase_ticks = 3;
            f.active_strike = Some(f.strike_spec(StrikeWeight::Heavy, id, [1_000, 0]));
            f.active_contacts = ActiveAttackContacts::for_attack(id);
            let s = f.training_spirit.as_mut().unwrap();
            s.body.position = PositionMm([x + 1_200, y, z]);
            s.phase = SpiritPhase::Telegraph {
                remaining_ticks: 1,
                facing: [-1_000, 0],
            };
        }
        sim.step(&[IDLE]).unwrap();
        let f = fighter(&mut sim);
        assert_eq!(f.action, CombatActionState::Active);
        assert_eq!(f.flinch_ticks, 0);
        assert!(f.hp < f.max_hp);

        // During post-stagger immunity, a poise-threshold blow cannot re-stagger,
        // yet it still applies flinch!
        let mut imm = arena();
        fighter(&mut imm).post_stagger_immunity_ticks = WINDOW;
        blow_on_fighter(&mut imm);
        let f = fighter(&mut imm);
        assert_eq!(f.action, CombatActionState::Neutral);
        assert_eq!(f.flinch_ticks, HEAVY_FLINCH_TICKS);
        assert_eq!(f.post_stagger_immunity_ticks, WINDOW - 1);
    }

    #[test]
    fn dodge_recovery_buffers_strike_and_fires_on_first_free_tick() {
        let mut sim = arena();
        let light = RegionIntent::UseSkill {
            skill: PRIMITIVE_LIGHT_STRIKE,
            target: None,
            aim: [1_000, 0],
        };
        sim.step(&[RegionIntent::Dodge([1_000, 0])]).unwrap();
        // Earlier than MELEE_INPUT_BUFFER_TICKS before dodge ends: refused.
        assert_eq!(sim.check(0, light), Err("Still dodging"));
        while sim.dodge(0).is_some_and(|d| d.remaining_ticks() > 4) {
            sim.step(&[IDLE]).unwrap();
        }
        assert_eq!(sim.dodge(0).unwrap().remaining_ticks(), 4);
        assert_eq!(sim.check(0, light), Ok(()));
        sim.step(&[light]).unwrap();
        assert!(fighter(&mut sim).buffered_action.is_some());
        assert_eq!(fighter(&mut sim).action, CombatActionState::Neutral);
        for _ in 1..4 {
            sim.step(&[IDLE]).unwrap();
            assert_eq!(fighter(&mut sim).action, CombatActionState::Neutral);
        }
        sim.step(&[IDLE]).unwrap();
        assert!(sim.dodge(0).is_none());
        assert_eq!(fighter(&mut sim).action, CombatActionState::Startup);
        assert_eq!(fighter(&mut sim).buffered_action, None);
    }
}
