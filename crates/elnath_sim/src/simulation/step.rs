//! Active frames and dormant catch-up share resident decisions.
use super::*;

/// Whether the stall takes the piece this resident may finish this second. See
/// [`Market::has_turn`]. It goes through every peer, so only somebody about to
/// finish one is looked up. Nobody else's decision reads the answer.
fn stall_turn(
    residents: &[Resident],
    places: &[Places],
    slot: usize,
    tick: u64,
    market: &Market,
) -> bool {
    if !residents[slot].routine.finishing_goods() {
        return false;
    }
    let trade = places[slot].trade;
    let made = |resident: &Resident| resident.routine.goods_made;
    let peers = residents.iter().zip(places);
    let output = peers.filter(|(_, at)| at.trade == trade);
    market.has_turn(
        trade,
        tick,
        made(&residents[slot]),
        output.map(|(peer, _)| made(peer)),
    )
}

/// One resident's once-a-second decision and the practice it earns. `room` is
/// their [`stall_turn`]. Returns whether the resident spent the last second
/// standing at the plaza.
#[allow(clippy::too_many_arguments)]
fn decide(
    resident: &mut Resident,
    trade: Skill,
    arrived: bool,
    time: DecisionTime<'_>,
    events: &mut LocalEvents,
    source: &mut NpcDecisionSource<'_>,
    market: &mut Market,
    room: bool,
) -> bool {
    let DecisionTime {
        local,
        clock,
        tick: next,
    } = time;
    let routine = &mut resident.routine;
    let gathered = arrived && routine.goal == Goal::Socialize && routine.responding_to.is_none();
    let profile = &resident.profile;
    let done = (routine.completed, routine.supplies, routine.goods_made);
    let secondary = Some(profile.secondary_trait);
    routine.decide_amid(time, profile, secondary, arrived, room, source);
    if routine.completed[Goal::Gather as usize] != done.0[Goal::Gather as usize] {
        resident.skills.practise(Skill::Foraging);
        if local == Some(LocalEvent::SupplyShortage) {
            events.relieve(1);
            routine.remember(clock, Event::RelievedShortage);
        }
    }
    // Without a turn at the stall the session is practice. Skill and the daily
    // round keep their pace, and neither material nor a finished piece is lost.
    let practised = routine.completed[Goal::Work as usize] != done.0[Goal::Work as usize];
    if routine.goods_made != done.2 {
        market.stock(resident, trade, next);
    }
    if practised && done.1 > 0 {
        resident.skills.practise(trade);
    }
    gathered
}

/// One second of plaza talk among `gathered`. Linear in the crowd: each
/// resident talks to the neighbour a rotating number of places ahead and to
/// the one who chose them.
fn converse(
    residents: &mut [Resident],
    gathered: &[usize],
    told: &mut Vec<(usize, HeardFrom)>,
    next: u64,
    clock: &WorldClock,
) {
    let crowd = gathered.len();
    if crowd < 2 {
        return;
    }
    let second = next / u64::from(TICKS_PER_SECOND);
    let shift = 1 + (second / CHAT_ROTATION_SECONDS % (crowd as u64 - 1)) as usize;
    for (i, &slot) in gathered.iter().enumerate() {
        let ahead = gathered[(i + shift) % crowd];
        let behind = gathered[(i + crowd - shift) % crowd];
        let routine = &mut residents[slot].routine;
        routine.chat(ahead, next, clock);
        if behind != ahead {
            routine.chat(behind, next, clock);
        }
    }
    // Each resident may tell each partner one thing. All of it is chosen
    // before any of it is heard, so news travels one telling a second.
    for (i, &slot) in gathered.iter().enumerate() {
        let ahead = gathered[(i + shift) % crowd];
        let behind = gathered[(i + crowd - shift) % crowd];
        let routine = &residents[slot].routine;
        let partners = [Some(ahead), (behind != ahead).then_some(behind)];
        for partner in partners.into_iter().flatten() {
            if let Some(news) = routine.tell(slot, partner, next, clock) {
                told.push((partner, news));
            }
        }
    }
    for (listener, news) in told.drain(..) {
        residents[listener].routine.hear(listener, news);
    }
}

/// Part of every store spoils on the tick a day ends. That tick is always a
/// whole second, so [`Simulation::step`] and a skipped night agree.
fn spoil_at_midnight(residents: &mut [Resident], next: u64) {
    if next.is_multiple_of(DAY_TICKS) {
        for resident in residents {
            resident.routine.spoil();
        }
    }
}

impl Simulation {
    /// Catch an empty region up to `to` without physics. The clock, weather and
    /// settlement events advance exactly as in `step`. Residents decide once per
    /// elapsed second as if each had reached where it was going, and plaza
    /// company, bonds and hearsay follow from those decisions. Walking is not
    /// simulated: afterwards a resident stands at their destination when the
    /// elapsed time covers the walk, and otherwise where they were.
    pub(crate) fn fast_forward(&mut self, to: u64) {
        let rate = u64::from(TICKS_PER_SECOND);
        let State {
            tick,
            clock,
            actors,
            residents,
            events,
            market,
            ..
        } = &mut self.state;
        let elapsed = to.saturating_sub(*tick);
        if elapsed == 0 {
            return;
        }
        self.encoded.clear_second();
        let Crowd { gathered, told } = &mut self.crowd;
        for second in *tick / rate + 1..=to / rate {
            let next = second * rate;
            *clock = WorldClock::at(self.region.seed, next);
            let goodwill = residents.iter().map(|r| r.routine.goodwill()).sum();
            events.advance(clock, second, goodwill, residents.len());
            let local = events.active();
            gathered.clear();
            for slot in 0..residents.len() {
                let room = stall_turn(residents, &self.places, slot, next, market);
                if decide(
                    &mut residents[slot],
                    self.places[slot].trade,
                    true,
                    DecisionTime {
                        local,
                        clock,
                        tick: next,
                    },
                    events,
                    &mut NpcDecisionSource::Authored,
                    market,
                    room,
                ) {
                    gathered.push(slot);
                }
            }
            converse(residents, gathered, told, next, clock);
            spoil_at_midnight(residents, next);
        }
        let scene = Scene {
            actors,
            obstacles: &self.terrain.obstacles,
            navigator: &self.navigator,
            width: self.terrain.width_mm,
            stride_mm: 0,
        };
        let reach_mm = (u128::from(elapsed) * u128::from(WALK_MM_PER_SECOND) / u128::from(rate))
            .min(i64::MAX as u128) as i64;
        for (resident, places) in residents.iter_mut().zip(&self.places) {
            let [x, z] = resident.destination(places, &scene);
            if within(resident.body.position, [x, z], reach_mm)
                && let Ok(body) = self.terrain.spawn(PositionMm([x, 0, z]))
            {
                resident.body = body;
            }
        }
        *tick = to;
    }

    /// One 60 Hz frame. Missing trailing slots idle. Validate the entire input
    /// against pre-tick positions before mutating anything, including memories.
    pub fn step(&mut self, inputs: &[RegionIntent]) -> Result<(), &'static str> {
        self.step_with_decisions(inputs, NpcDecisionSource::Authored)
    }

    /// Offline harness for the same frame. Rejected frames consume no decisions.
    /// With [`NpcDecisionSource::Recorded`], replay depends on the external
    /// decision log as well as the player journal. Keep both to reproduce the run.
    /// An unsupported recording version rejects the frame before any mutation.
    pub fn step_with_decisions(
        &mut self,
        inputs: &[RegionIntent],
        mut source: NpcDecisionSource<'_>,
    ) -> Result<(), &'static str> {
        use RegionIntent::*;
        source.validate()?;
        let next = self.next_tick()?;
        if inputs.len() > self.state.actors.len() {
            return Err("Unknown actor");
        }
        for (slot, input) in inputs.iter().enumerate() {
            self.check(slot, *input)?;
        }
        let State {
            tick,
            clock,
            actors,
            crafters,
            residents,
            events,
            market,
            npc_memories,
            ..
        } = &mut self.state;
        for (i, (actor, crafter)) in actors.iter_mut().zip(crafters.iter_mut()).enumerate() {
            let input = inputs.get(i).copied();
            match input {
                Some(Gather) => {
                    // Raw materials come from the ground the actor stood on before this tick.
                    let ground =
                        material_at(&self.materials, self.side, self.spacing_mm, actor.position);
                    crafter.work(Task::Gather, i, *tick, ground);
                }
                Some(Craft(kind)) => crafter.work(Task::Craft(kind), i, *tick, kind),
                Some(Barter { payment, wanted }) => {
                    crafter.work(Task::Barter { payment, wanted }, i, *tick, wanted)
                }
                _ => crafter.rest(),
            }
            let start = match input {
                Some(Dodge(direction)) => Some(direction),
                _ => None,
            };
            let burst = crafter.exert(start);
            let delta = match input {
                Some(Move(delta)) => burst.unwrap_or(delta),
                // A burst runs on when its actor sends nothing.
                Some(Dodge(_)) | None => burst.unwrap_or_default(),
                Some(action @ (Help(id) | Greet(id))) => {
                    let slot = self.slots[&id];
                    self.encoded.routines[slot].clear();
                    residents[slot]
                        .routine
                        .meet(i, matches!(action, Help(_)), *tick, clock);
                    [0; 3]
                }
                Some(Buy { payment, listing }) => {
                    // Slot order resolves simultaneous claims. A later buyer
                    // keeps their payment and never gets a different piece.
                    if let Some(item) = market.take(listing) {
                        let paid = crafter.pay(payment, item);
                        let seller = self.slots[&NpcId::Resident(listing.maker)];
                        self.encoded.market.clear();
                        self.encoded.routines[seller].clear();
                        residents[seller].routine.sell(i, item, paid, clock);
                    }
                    [0; 3]
                }
                Some(UseItem(slot)) => {
                    crafter.consume(slot);
                    [0; 3]
                }
                Some(Gift(id, slot)) => {
                    if let Some(item) = crafter.give(slot) {
                        let slot = self.slots[&id];
                        self.encoded.routines[slot].clear();
                        let resident = &mut residents[slot];
                        let routine = &mut resident.routine;
                        let local = events.active();
                        // Slot order breaks ties. A second delivery is still a gift.
                        let order =
                            routine.commission(resident.profile.background, clock.day, local);
                        routine.receive(i, item, *tick, clock, local);
                        if order.is_some_and(|request| request.accepts(item)) {
                            routine.fill(i, item, clock);
                            crafter.commission_xp(item.kind);
                        }
                        if local == Some(LocalEvent::SupplyShortage) {
                            self.encoded.events.clear();
                            events.relieve(SHORTAGE_GIFT_RELIEF);
                        }
                    }
                    [0; 3]
                }
                Some(
                    Gather
                    | Craft(_)
                    | Barter { .. }
                    | Expedition { .. }
                    | UseSkill { .. }
                    | CraftAction { .. }
                    | AdvanceClass { .. }
                    | SetFocus { .. }
                    | DuelAccept { .. }
                    | TogglePvp { .. },
                ) => [0; 3],
            };
            let from = actor.position;
            self.terrain.walk(actor, delta);
            if delta != [0; 3] {
                crafter.travel(from, actor.position);
            }
        }
        let deciding = next.is_multiple_of(u64::from(TICKS_PER_SECOND));
        let scene = Scene {
            actors,
            obstacles: &self.terrain.obstacles,
            navigator: &self.navigator,
            width: self.terrain.width_mm,
            stride_mm: stride_mm(next),
        };
        if deciding {
            self.encoded.clear_second();
            *clock = WorldClock::at(self.region.seed, next);
            let goodwill = residents.iter().map(|r| r.routine.goodwill()).sum();
            let second = next / u64::from(TICKS_PER_SECOND);
            events.advance(clock, second, goodwill, residents.len());
        }
        // Every resident decides this second under the same event.
        let local = events.active();
        // Residents who spent the last second standing together at the plaza.
        let Crowd { gathered, told } = &mut self.crowd;
        gathered.clear();
        let errands = self.places.iter().zip(&mut self.routes);
        for (slot, (places, memo)) in errands.enumerate() {
            let room = deciding && stall_turn(residents, &self.places, slot, next, market);
            let resident = &mut residents[slot];
            if deciding {
                let goal = resident.destination(places, &scene);
                let arrived = within(resident.body.position, goal, ARRIVAL_MM);
                if decide(
                    resident,
                    places.trade,
                    arrived,
                    DecisionTime {
                        local,
                        clock,
                        tick: next,
                    },
                    events,
                    &mut source,
                    market,
                    room,
                ) {
                    gathered.push(slot);
                }
            }
            let from = resident.body.position;
            let goal = resident.destination(places, &scene);
            if within(from, goal, ARRIVAL_MM) {
                continue;
            }
            let stride_mm = scene.stride_mm;
            let setting = Setting {
                from,
                goal,
                stride_mm,
            };
            let firm = resident.body.grounded();
            if let Some(to) = self.trail.get(&setting).filter(|_| firm) {
                resident.body.position = to;
            } else {
                let delta = resident.steering(goal, &scene, memo);
                self.terrain.walk(&mut resident.body, delta);
                if firm && resident.body.grounded() {
                    self.trail.learn(setting, resident.body.position);
                }
            }
            let covered = ground_covered(from, resident.body.position);
            resident.skills.travel(covered);
        }
        converse(residents, gathered, told, next, clock);
        spoil_at_midnight(residents, next);
        if !npc_memories.is_empty() && next.is_multiple_of(GOSSIP_INTERVAL_TICKS) {
            self.encoded.npc_memories.clear();
            npc_memories.propagate_gossip_with(
                residents.len(),
                |slot| residents[slot].body.position,
                next,
                GOSSIP_HEARING_RADIUS_MM,
            );
        }
        *tick = next;
        Ok(())
    }
}
