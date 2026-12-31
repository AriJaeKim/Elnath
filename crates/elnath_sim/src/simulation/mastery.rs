//! Interactive mastery crafting (`CraftAction` lifecycle + per-tick thermal solver).
use super::*;
use elnath_core::craft_session::{
    BP_SCALE, Catalyst, CraftSession, CraftSessionConfig, CulinaryFocus, DisciplineProcess,
    InputPurities, MAX_SESSION_EVENTS, OrtonCone, SMITH_QUENCH_START_MIN_DC, SessionStatus,
    StepOption, StepOutcome, TemperColor,
};
use elnath_core::{INVENTORY_SLOTS, MAX_RECIPE_INPUTS, Maker, RECIPE_BLADE, RECIPE_POT};

/// Physical window tags carried by [`MasteryView`] so the UI never recomputes
/// discipline temperature or phase thresholds.
const WINDOW_IDLE: u8 = 0;
const WINDOW_HEAT: u8 = 1;
const WINDOW_AUSTENITE: u8 = 2;
const WINDOW_QUENCH: u8 = 3;
const WINDOW_TEMPER: u8 = 4;
const WINDOW_OVERHEAT: u8 = 5;
const WINDOW_SHAPE: u8 = 6;
const WINDOW_FIRE: u8 = 7;
const WINDOW_CONE10: u8 = 8;
const WINDOW_EXTRACT: u8 = 9;
const WINDOW_SEAL: u8 = 10;
const WINDOW_SEALED: u8 = 11;
const WINDOW_SCORCH: u8 = 12;
const WINDOW_BOIL: u8 = 13;
const WINDOW_MAILLARD: u8 = 14;
const WINDOW_STEEP: u8 = 15;

/// Owner-visible interactive crafting session summary for Wave 1 `N0` wiring.
///
/// All fields serialize unconditionally so positional binary codecs (`postcard`)
/// and JSON round-trip identically.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasteryView {
    pub active_recipe: Option<RecipeId>,
    pub temp_dc: i32,
    pub elapsed_ticks: u32,
    pub impurity_bp: u16,
    pub catalyst: Catalyst,
    pub status: Option<SessionStatus>,
    pub work_progress_bp: u16,
    pub quality_preview: Option<u8>,
    pub purity_preview: Option<u8>,
    pub window: u8,
}

impl MasteryView {
    /// Whether an interactive mastery session is currently active.
    pub fn is_active(&self) -> bool {
        self.status == Some(SessionStatus::Active) && self.active_recipe.is_some()
    }

    /// Filter recipe options whose meaning depends on the visible process phase.
    pub fn phase_allows(&self, step: CraftStep, option: StepOption) -> bool {
        match (self.active_recipe, step, option) {
            (Some(RECIPE_BLADE), CraftStep::Temper, StepOption::Quench(_)) => {
                self.temp_dc >= SMITH_QUENCH_START_MIN_DC
            }
            (Some(RECIPE_BLADE), CraftStep::Temper, StepOption::TargetTempDc(_)) => {
                self.temp_dc < SMITH_QUENCH_START_MIN_DC && self.window == WINDOW_TEMPER
            }
            (Some(RECIPE_POT), CraftStep::Work, StepOption::TargetTempDc(_)) => {
                // A centered, unfired pot reports heat before the first firing step.
                matches!(
                    self.window,
                    WINDOW_HEAT | WINDOW_FIRE | WINDOW_CONE10 | WINDOW_OVERHEAT
                )
            }
            _ => true,
        }
    }

    /// Integer completion percentage (`0..=100`) derived from `work_progress_bp`.
    pub fn progress_percent(&self) -> u8 {
        (self.work_progress_bp / 100).min(100) as u8
    }

    /// Fluent localization key describing the current physical process window.
    pub fn window_key(&self) -> &'static str {
        match self.window {
            WINDOW_HEAT => "craft-window-heat",
            WINDOW_AUSTENITE => "craft-window-austenite",
            WINDOW_QUENCH => "craft-window-quench",
            WINDOW_TEMPER => "craft-window-temper",
            WINDOW_OVERHEAT => "craft-window-overheat",
            WINDOW_SHAPE => "craft-window-shape",
            WINDOW_FIRE => "craft-window-fire",
            WINDOW_CONE10 => "craft-window-cone10",
            WINDOW_EXTRACT => "craft-window-extract",
            WINDOW_SEAL => "craft-window-seal",
            WINDOW_SEALED => "craft-window-sealed",
            WINDOW_SCORCH => "craft-window-scorch",
            WINDOW_BOIL => "craft-window-boil",
            WINDOW_MAILLARD => "craft-window-maillard",
            WINDOW_STEEP => "craft-window-steep",
            _ => "craft-window-idle",
        }
    }

    /// Whether the current physical window is a thermal warning state.
    pub fn is_warning_window(&self) -> bool {
        matches!(self.window, WINDOW_OVERHEAT | WINDOW_SCORCH)
    }

    /// Whether the current physical window is a sweet-spot mastery band.
    pub fn is_sweet_window(&self) -> bool {
        if self.window == WINDOW_TEMPER {
            return matches!(
                TemperColor::for_temp_dc(self.temp_dc),
                TemperColor::PaleStraw | TemperColor::Purple | TemperColor::SpringBlue
            );
        }
        matches!(
            self.window,
            WINDOW_AUSTENITE
                | WINDOW_CONE10
                | WINDOW_EXTRACT
                | WINDOW_SEALED
                | WINDOW_MAILLARD
                | WINDOW_STEEP
        )
    }
}

/// Find distinct oldest-first inventory slot indices matching every required input.
/// Zero heap allocations.
pub(crate) fn find_input_slots(
    inventory: &Inventory,
    inputs: &[ItemKind],
) -> Option<([usize; MAX_RECIPE_INPUTS], usize)> {
    if inputs.is_empty() || inputs.len() > MAX_RECIPE_INPUTS {
        return None;
    }
    let items = inventory.items();
    let mut slots = [0usize; MAX_RECIPE_INPUTS];
    let mut count = 0usize;
    for &needed in inputs {
        let pos = (0..items.len())
            .find(|&idx| items[idx].kind == needed && !slots[..count].contains(&idx))?;
        slots[count] = pos;
        count += 1;
    }
    Some((slots, count))
}

pub(crate) fn input_purities_for_slots(inventory: &Inventory, slots: &[usize]) -> InputPurities {
    let items = inventory.items();
    let mut raw = [0u8; MAX_RECIPE_INPUTS];
    let count = slots.len().min(MAX_RECIPE_INPUTS);
    for (dst, &slot) in raw.iter_mut().zip(slots.iter().take(count)) {
        *dst = items[slot].purity;
    }
    InputPurities::from_clamped(&raw[..count])
}

fn classify_window(session: &CraftSession) -> u8 {
    if !session.is_active() {
        return WINDOW_IDLE;
    }
    match session.process {
        DisciplineProcess::Smithing(s) => {
            if s.quenching {
                WINDOW_QUENCH
            } else if session.temp_dc > 9_600 || s.temper_color == TemperColor::OverTemperedGrey {
                WINDOW_OVERHEAT
            } else if (7_800..=9_200).contains(&session.temp_dc) {
                WINDOW_AUSTENITE
            } else if s.martensite_bp > 0 && session.temp_dc < SMITH_QUENCH_START_MIN_DC {
                // Reheating is available before the first oxide color appears.
                WINDOW_TEMPER
            } else if s.martensite_bp > 0 {
                WINDOW_QUENCH
            } else {
                WINDOW_HEAT
            }
        }
        DisciplineProcess::Pottery(s) => {
            if !s.firing && s.centering_bp < BP_SCALE {
                WINDOW_SHAPE
            } else {
                match s.cone {
                    OrtonCone::StonewareCone10 => WINDOW_CONE10,
                    OrtonCone::OverFiredBlister => WINDOW_OVERHEAT,
                    OrtonCone::BisqueCone06 | OrtonCone::MidFireCone6 => WINDOW_FIRE,
                    OrtonCone::Unfired => WINDOW_HEAT,
                }
            }
        }
        DisciplineProcess::Alchemy(s) => {
            let (sweet_min, sweet_max, scorch_dc) = s.solvent.temp_band_dc();
            if session.temp_dc > scorch_dc {
                WINDOW_SCORCH
            } else if s.sealed_bp >= 7_000 {
                WINDOW_SEALED
            } else if (sweet_min..=sweet_max).contains(&session.temp_dc) {
                WINDOW_EXTRACT
            } else if s.extracted_potency_bp >= 6_000 && session.temp_dc <= 450 {
                WINDOW_SEAL
            } else {
                WINDOW_HEAT
            }
        }
        DisciplineProcess::CookingTea(s) => match s.focus {
            CulinaryFocus::TeaInfusion => {
                if (600..=850).contains(&session.temp_dc) {
                    WINDOW_STEEP
                } else if session.temp_dc > 850 {
                    WINDOW_SCORCH
                } else {
                    WINDOW_HEAT
                }
            }
            CulinaryFocus::RationSear => {
                if session.temp_dc > 1_850 {
                    WINDOW_SCORCH
                } else if (1_350..=1_850).contains(&session.temp_dc) && s.moisture_bp <= 1_500 {
                    WINDOW_MAILLARD
                } else if session.temp_dc >= 1_000 && s.moisture_bp > 1_500 {
                    WINDOW_BOIL
                } else {
                    WINDOW_HEAT
                }
            }
        },
    }
}

pub(super) fn check(
    sim: &Simulation,
    actor: usize,
    recipe: RecipeId,
    step: CraftStep,
    option: StepOption,
    catalyst: Catalyst,
) -> Result<(), &'static str> {
    let registry = RulesRegistry::builtin();
    let Some(recipe_def) = registry.recipe(recipe) else {
        return Err("Unknown recipe");
    };
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let body = &sim.state.actors[actor];
    let crafter = &sim.state.crafters[actor];
    match step {
        CraftStep::Start => {
            if !catalyst.is_none() {
                return Err("Catalysts are not yet available");
            }
            if crafter.has_active_craft_session() {
                return Err("Finish or cancel your craft first");
            }
            let legacy_recipe = recipe_def.output.recipe().ok_or("Not a craftable item")?;
            if !sim
                .terrain
                .obstacles
                .near(legacy_recipe.station, body.position, STATION_REACH_MM)
            {
                return Err("No workshop for that within reach");
            }
            if !crafter.inventory().can_craft(recipe_def.output)
                || find_input_slots(crafter.inventory(), &recipe_def.inputs).is_none()
            {
                return Err("Missing materials");
            }
            Ok(())
        }
        CraftStep::Work | CraftStep::Refine | CraftStep::Temper => {
            let Some(session) = crafter.craft_session().filter(|s| s.is_active()) else {
                return Err("No active craft session");
            };
            if session.recipe_id != recipe {
                return Err("Active craft is for a different recipe");
            }
            if !catalyst.is_none() && catalyst != session.catalyst {
                return Err("Catalyst cannot change mid-session");
            }
            if !sim
                .terrain
                .obstacles
                .near(recipe_def.station, body.position, STATION_REACH_MM)
            {
                return Err("No workshop for that within reach");
            }
            if session.events().len() >= MAX_SESSION_EVENTS {
                return Err("Crafting session action log is full");
            }
            if !session.valid(registry) {
                return Err("Invalid craft session");
            }
            // The session may have cooled since the player chose this option.
            // Skip the previews of a full view, because they replay the session.
            let phase = MasteryView {
                active_recipe: Some(session.recipe_id),
                temp_dc: session.temp_dc,
                window: classify_window(session),
                ..MasteryView::default()
            };
            if !phase.phase_allows(step, option) {
                return Err("That option does not fit the current craft phase");
            }
            Ok(())
        }
        CraftStep::Finish => {
            let Some(session) = crafter.craft_session().filter(|s| s.is_active()) else {
                return Err("No active craft session");
            };
            if session.recipe_id != recipe {
                return Err("Active craft is for a different recipe");
            }
            if !catalyst.is_none() && catalyst != session.catalyst {
                return Err("Catalyst cannot change mid-session");
            }
            if !sim
                .terrain
                .obstacles
                .near(recipe_def.station, body.position, STATION_REACH_MM)
            {
                return Err("No workshop for that within reach");
            }
            // Interactive Finish requires either positive work progress or a recorded
            // Work step (e.g., pottery kiln-firing Work after Temper). Waiting or
            // adjusting the process alone is insufficient.
            if session.work_progress_bp == 0
                && !session.events().iter().any(|e| e.step == CraftStep::Work)
            {
                return Err("Work on your craft before finishing");
            }
            let (_, count) = find_input_slots(crafter.inventory(), &recipe_def.inputs)
                .ok_or("Missing materials")?;
            if crafter.inventory().items().len().saturating_sub(count) + 1 > INVENTORY_SLOTS {
                return Err("Inventory full");
            }
            if !session.valid(registry) {
                return Err("Invalid craft session");
            }
            Ok(())
        }
        CraftStep::Cancel => {
            let Some(session) = crafter.craft_session().filter(|s| s.is_active()) else {
                return Err("No active craft session");
            };
            if session.recipe_id != recipe {
                return Err("Active craft is for a different recipe");
            }
            Ok(())
        }
    }
}

pub(super) fn apply(
    actor: usize,
    crafter: &mut Crafter,
    tick: u64,
    recipe: RecipeId,
    step: CraftStep,
    option: StepOption,
    catalyst: Catalyst,
) {
    let registry = RulesRegistry::builtin();
    let Some(recipe_def) = registry.recipe(recipe) else {
        return;
    };
    match step {
        CraftStep::Start => {
            if !catalyst.is_none() {
                return;
            }
            let Some((slots, count)) = find_input_slots(crafter.inventory(), &recipe_def.inputs)
            else {
                return;
            };
            let input_purities = input_purities_for_slots(crafter.inventory(), &slots[..count]);
            let config = CraftSessionConfig {
                recipe_id: recipe,
                maker_id: Maker::Actor(actor),
                started_tick: tick,
                dedication_level: crafter.disciplines().level(recipe_def.discipline, registry),
                input_purities,
                streak: crafter.craft_streak_for(recipe_def.output),
                catalyst,
            };
            if let Ok(mut session) = CraftSession::start(config, registry) {
                if option != StepOption::None {
                    let _ = session.apply_step(CraftStep::Start, option, registry);
                }
                crafter.set_craft_session(Some(session));
            }
        }
        CraftStep::Work | CraftStep::Refine | CraftStep::Temper => {
            if let Some(session) = crafter.craft_session_mut() {
                let _ = session.apply_step(step, option, registry);
            }
        }
        CraftStep::Finish => {
            let Some((mut slots, count)) =
                find_input_slots(crafter.inventory(), &recipe_def.inputs)
            else {
                return;
            };
            if crafter.inventory().items().len().saturating_sub(count) + 1 > INVENTORY_SLOTS {
                return;
            }
            let finished = crafter
                .craft_session_mut()
                .and_then(|session| session.apply_step(CraftStep::Finish, option, registry).ok());
            if let Some(StepOutcome::Finished(outcome)) = finished {
                // Consume highest indices first so lower indices remain valid.
                slots[..count].sort_unstable_by(|a, b| b.cmp(a));
                for &slot in &slots[..count] {
                    crafter
                        .inventory_mut()
                        .take(slot)
                        .expect("validated craft input");
                }
                crafter
                    .inventory_mut()
                    .add(outcome.item)
                    .expect("consumed inputs freed room for crafted item");
                let _ = crafter
                    .disciplines_mut()
                    .practise(recipe_def.discipline, 1, registry);
                crafter.set_craft_session(None);
            }
        }
        CraftStep::Cancel => {
            if let Some(session) = crafter.craft_session_mut() {
                session.cancel();
            }
            crafter.set_craft_session(None);
        }
    }
}

/// Per-tick hook invoked after actor intent execution and before residents.
/// Advances every active session by one fixed tick and cancels cleanly on dodge
/// or leaving station reach without consuming inputs.
pub(super) fn tick(actors: &[Body], crafters: &mut [Crafter], obstacles: &Obstacles) {
    let registry = RulesRegistry::builtin();
    for (actor, crafter) in actors.iter().zip(crafters.iter_mut()) {
        let Some(session) = crafter.craft_session() else {
            continue;
        };
        let keep = session.is_active()
            && crafter.dodge().is_none()
            && registry.recipe(session.recipe_id).is_some_and(|recipe| {
                obstacles.near(recipe.station, actor.position, STATION_REACH_MM)
            });
        if !keep {
            crafter.set_craft_session(None);
            continue;
        }
        if let Some(session) = crafter.craft_session_mut() {
            session.tick_one();
        }
    }
}

pub fn view(crafter: &Crafter) -> MasteryView {
    crafter
        .craft_session()
        .map(MasteryView::from)
        .unwrap_or_default()
}

impl From<&CraftSession> for MasteryView {
    fn from(session: &CraftSession) -> Self {
        let registry = RulesRegistry::builtin();
        let (quality_preview, purity_preview) = match session.previews(registry) {
            Some((quality, purity)) => (Some(quality), Some(purity)),
            None => (None, None),
        };
        MasteryView {
            active_recipe: Some(session.recipe_id),
            temp_dc: session.temp_dc,
            elapsed_ticks: session.elapsed_ticks,
            impurity_bp: session.impurity_bp,
            catalyst: session.catalyst,
            status: Some(session.status),
            work_progress_bp: session.work_progress_bp,
            quality_preview,
            purity_preview,
            window: classify_window(session),
        }
    }
}
