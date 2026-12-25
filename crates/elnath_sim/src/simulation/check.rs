//! Interaction reach, targeting and pre-tick intent validation.
use super::*;

impl Simulation {
    fn reach(&self, actor: &Body, id: NpcId) -> Result<(), &'static str> {
        let slot = *self.slots.get(&id).ok_or("Unknown resident")?;
        let target = self.state.residents[slot].position();
        Self::check_distance(actor, target)?;
        // Greeting, helping and giving need a clear view, not only distance.
        if !self.terrain.sight_line_clear(actor.position, target) {
            return Err("Out of sight");
        }
        Ok(())
    }

    fn check_distance(actor: &Body, target: PositionMm) -> Result<(), &'static str> {
        let distance_sq = actor
            .position
            .0
            .into_iter()
            .zip(target.0)
            .map(|(a, b)| (i64::from(a) - i64::from(b)).pow(2))
            .sum::<i64>();
        if distance_sq > INTERACTION_REACH_MM.pow(2) {
            return Err("Outside interaction range");
        }
        Ok(())
    }

    /// Where a target's capsule centre is. `None` for an unknown slot.
    pub fn target_position(&self, target: Target) -> Option<PositionMm> {
        match target {
            Target::Actor(slot) => self.actor(slot),
            Target::Resident(slot) => self.state.residents.get(slot).map(Resident::position),
        }
    }

    /// Whether the straight line between two points crosses no terrain,
    /// region wall or building. Use capsule centres for actors and residents.
    pub fn has_line_of_sight(&self, from: PositionMm, to: PositionMm) -> bool {
        self.terrain.sight_line_clear(from, to)
    }

    /// Every actor and resident capsule the swing touches from `origin` and
    /// can be seen from it, nearest first. Actors in a dodge's invulnerable
    /// window are left out. Read-only and repeatable: the result depends only
    /// on saved state and the region bundle. Actor slots parked by an [`crate::Atlas`] are included; use
    /// [`crate::Atlas::query_actors_in_arc`] to skip them.
    pub fn query_actors_in_arc(
        &self,
        origin: PositionMm,
        swing: &Swing,
        exclude: Option<Target>,
    ) -> Result<Vec<Hit>, &'static str> {
        swing.validate()?;
        let crafters = &self.state.crafters;
        let actors = (self.state.actors.iter().enumerate())
            .filter(|&(slot, _)| !crafters[slot].invulnerable())
            .map(|(slot, body)| (Target::Actor(slot), body.position));
        let residents = (self.state.residents.iter().enumerate())
            .map(|(slot, resident)| (Target::Resident(slot), resident.position()));
        let mut hits: Vec<Hit> = actors
            .chain(residents)
            .filter(|&(target, at)| {
                Some(target) != exclude
                    && swing.touches(origin, at)
                    && self.terrain.sight_line_clear(origin, at)
            })
            .map(|(target, at)| Hit {
                target,
                distance_mm: hitbox::distance_mm(origin, at),
            })
            .collect();
        hitbox::sort(&mut hits);
        Ok(hits)
    }

    /// Whether `step` would accept this intent from this actor slot at the
    /// current tick. `step` applies the same rule to every slot, so a caller
    /// with several independent submitters can drop one bad intent instead of
    /// losing the frame.
    pub fn check(&self, slot: usize, intent: RegionIntent) -> Result<(), &'static str> {
        use RegionIntent::*;
        let (Some(actor), Some(crafter)) =
            (self.state.actors.get(slot), self.state.crafters.get(slot))
        else {
            return Err("Unknown actor");
        };
        if crafter.dodge().is_some() && !matches!(intent, Move(_)) {
            return Err("Still dodging");
        }
        match intent {
            Expedition { .. } => return Err("Expedition requires an atlas"),
            Move(delta) => validate_move(delta, MM_PER_TICK)?,
            Help(id) | Greet(id) => self.reach(actor, id)?,
            Gather if crafter.inventory().is_full() => return Err("Inventory full"),
            Gather => {}
            Craft(kind) => {
                let recipe = kind.recipe().ok_or("Not a craftable item")?;
                let obstacles = &self.terrain.obstacles;
                if !obstacles.near(recipe.station, actor.position, STATION_REACH_MM) {
                    return Err("No workshop for that within reach");
                }
                if !crafter.inventory().can_craft(kind) {
                    return Err("Missing materials");
                }
            }
            UseItem(slot) => crafter.check_use(slot)?,
            Barter { payment, wanted } => {
                Self::check_distance(actor, self.stall())?;
                crafter.check_barter(payment, wanted)?;
            }
            Buy { payment, listing } => {
                Self::check_distance(actor, self.stall())?;
                crafter.check_payment(&payment)?;
                if self.state.market.position(listing).is_none() {
                    return Err("Unknown market listing");
                }
            }
            Gift(id, slot) => {
                self.reach(actor, id)?;
                if slot >= crafter.inventory().items().len() {
                    return Err("No item in that slot");
                }
            }
            Dodge(_) if !actor.grounded() => return Err("Dodge needs footing"),
            Dodge(direction) => crafter.check_dodge(direction)?,
            UseSkill { skill, target, aim } => {
                if RulesRegistry::builtin().primitive(skill).is_none() {
                    return Err("Unknown skill primitive");
                }
                if target.is_none() && aim == [0; 2] {
                    return Err("Skill aim needs a direction");
                }
                if let Some(target) = target {
                    let valid_target = match target {
                        Target::Actor(other) => other < self.state.actors.len(),
                        Target::Resident(res) => res < self.state.residents.len(),
                    };
                    if !valid_target {
                        return Err("Unknown target");
                    }
                }
                return Err(NOT_YET_IMPLEMENTED);
            }
            CraftAction { recipe, step: _ } => {
                if RulesRegistry::builtin().recipe(recipe).is_none() {
                    return Err("Unknown recipe");
                }
                return Err(NOT_YET_IMPLEMENTED);
            }
            AdvanceClass { class } => {
                if RulesRegistry::builtin().class(class).is_none() {
                    return Err("Unknown class");
                }
                return Err(NOT_YET_IMPLEMENTED);
            }
            SetFocus { discipline } => {
                if discipline.is_some_and(|id| RulesRegistry::builtin().discipline(id).is_none()) {
                    return Err("Unknown discipline");
                }
                return Err(NOT_YET_IMPLEMENTED);
            }
            DuelAccept {
                challenger,
                duel_id,
            } => {
                if challenger >= self.state.actors.len() || challenger == slot {
                    return Err("Invalid duel challenger");
                }
                if duel_id == 0 {
                    return Err("Invalid duel id");
                }
                return Err(NOT_YET_IMPLEMENTED);
            }
            TogglePvp { .. } => return Err(NOT_YET_IMPLEMENTED),
        }
        Ok(())
    }
}
