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
            .map(|(a, b)| u128::from(a.abs_diff(b)).pow(2))
            .sum::<u128>();
        if distance_sq > u128::from(INTERACTION_REACH_MM.unsigned_abs()).pow(2) {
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
        let bufferable_while_dodging = self.living_rev() >= 1
            && matches!(
                intent,
                Dodge(_)
                    | UseTechnique { .. }
                    | UseSkill {
                        skill: elnath_core::PRIMITIVE_LIGHT_STRIKE
                            | elnath_core::PRIMITIVE_HEAVY_STRIKE
                            | elnath_core::PRIMITIVE_GUARD_STANCE,
                        ..
                    }
            );
        if crafter.dodge().is_some() && !matches!(intent, Move(_)) && !bufferable_while_dodging {
            return Err("Still dodging");
        }
        if crafter.has_active_craft_session()
            && matches!(
                intent,
                Gather
                    | Craft(_)
                    | Barter { .. }
                    | Buy { .. }
                    | Gift(..)
                    | UseItem(_)
                    | TendPlot {
                        action: PlotAction::Harvest,
                        ..
                    }
            )
        {
            return Err("Finish or cancel your craft first");
        }
        match intent {
            Expedition { .. } => return Err("Expedition requires an atlas"),
            Move(delta) => {
                validate_move(delta, MM_PER_TICK)?;
                // Standing still stays legal, so a refused frame can always idle.
                if delta != [0; 3] {
                    crafter.fighter().check_control()?;
                }
            }
            Help(id) | Greet(id) => self.reach(actor, id)?,
            Gather if crafter.inventory().is_full() => return Err("Inventory full"),
            Gather => crafter.fighter().check_control()?,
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
            Dodge(direction) => {
                crafter
                    .fighter()
                    .ticks_until_evade_ready(crafter.dodge(), self.living_rev() >= 1)?;
                crafter.check_dodge(direction)?;
            }
            UseSkill { skill, target, aim } => melee::check(self, slot, skill, target, aim)?,
            CraftAction {
                recipe,
                step,
                option,
                catalyst,
            } => mastery::check(self, slot, recipe, step, option, catalyst)?,
            AdvanceClass { class, confirm } => {
                progression::check_advance_class(self, slot, class, confirm)?
            }
            SetFocus {
                slot: focus_slot,
                discipline,
            } => progression::check_set_focus(self, slot, focus_slot, discipline)?,
            DuelOffer { opponent } => duels::check_offer(self, slot, opponent)?,
            DuelAccept {
                challenger,
                duel_id,
            } => duels::check_accept(self, slot, challenger, duel_id)?,
            TogglePvp { enabled } => duels::check_toggle_pvp(self, slot, enabled)?,
            InscribeScroll {
                belt,
                delivery,
                footwork,
                trigger,
                catalyst,
                follow_up,
            } => techniques::check_inscribe(
                self, slot, belt, delivery, footwork, trigger, catalyst, follow_up,
            )?,
            UseTechnique { belt, target, aim } => {
                techniques::check_use(self, slot, belt, target, aim)?
            }
            TendPlot { plot, action } => plots::check(self, slot, plot, action)?,
            InvestigateClue { clue } => civics::check_investigate_clue(self, slot, clue)?,
            ResolveArc { path } => civics::check_resolve_arc(self, slot, path)?,
            PostNotice {
                kind,
                wanted,
                quantity,
                min_quality,
            } => civics::check_post_notice(self, slot, kind, wanted, quantity, min_quality)?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reach_is_measured_without_overflow_at_the_coordinate_limits() {
        const FAR: Result<(), &str> = Err("Outside interaction range");
        let region = elnath_core::RegionId {
            seed: 1,
            x: 0,
            z: 0,
        };
        let bundle = elnath_worldgen::generate(region).unwrap();
        let mut actor = Simulation::new(&bundle, 1).unwrap().state.actors[0];
        let mut check = |from, to| {
            actor.position = PositionMm(from);
            Simulation::check_distance(&actor, PositionMm(to))
        };
        let (low, high) = (i32::MIN, i32::MAX);
        for (a, b) in [
            ([low, 0, 0], [high, 0, 0]),
            ([0, low, 0], [0, high, 0]),
            ([0, 0, low], [0, 0, high]),
            ([low; 3], [high; 3]),
            // Each square fits in an `i64`, but their sum does not.
            ([0; 3], [1_800_000_000; 3]),
        ] {
            assert_eq!(check(a, b), FAR, "{a:?} to {b:?}");
            assert_eq!(check(b, a), FAR, "{b:?} to {a:?}");
        }
        // The reach itself has not moved, wherever it is measured.
        let reach = INTERACTION_REACH_MM as i32;
        for x in [low, 0, high - reach - 1] {
            assert_eq!(check([x, 0, 0], [x + reach, 0, 0]), Ok(()));
            assert_eq!(check([x, 0, 0], [x + reach + 1, 0, 0]), FAR);
        }
    }
}
