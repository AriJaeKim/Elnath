//! Active frames and dormant catch-up share resident decisions.
use super::*;
use crate::{TimeOfDay, Weather, market::WorkshopRound};

/// Only finishing makers can need the trade's ranking this second.
fn stall_turn(
    residents: &[Resident],
    places: &[Places],
    slot: usize,
    tick: u64,
    round: &mut WorkshopRound<'_>,
) -> bool {
    if !residents[slot].routine.finishing_goods() {
        return false;
    }
    let trade = places[slot].trade;
    let made = |resident: &Resident| resident.routine.goods_made;
    let peers = residents.iter().zip(places);
    let output = peers.filter(|(_, at)| at.trade == trade);
    round.has_turn(
        trade,
        tick,
        made(&residents[slot]),
        output.map(|(peer, _)| made(peer)),
    )
}

/// What a decision can change that [`Resident::destination`] reads.
fn destination_inputs(routine: &Routine) -> (Goal, Option<usize>, u32) {
    (
        routine.goal,
        routine.responding_to,
        routine.completed[Goal::Explore as usize],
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
    round: &mut WorkshopRound<'_>,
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
        round.stock(resident, trade, next, done.2);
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

/// Propagate spatial episodic gossip on [`GOSSIP_INTERVAL_TICKS`] boundaries.
/// Shared by active [`Simulation::step_with_decisions`] and dormant
/// [`Simulation::fast_forward`].
fn step_npc_gossip(
    npc_memories: &mut ResidentMemoryBank,
    encoded: &mut Fragment,
    resident_count: usize,
    position_of: impl Fn(usize) -> PositionMm,
    next: u64,
) {
    if !npc_memories.is_empty() && next.is_multiple_of(GOSSIP_INTERVAL_TICKS) {
        encoded.clear();
        npc_memories.propagate_gossip_with(
            resident_count,
            position_of,
            next,
            GOSSIP_HEARING_RADIUS_MM,
        );
    }
}

/// Exact horizontal walking budget (mm) accumulated across `(from_tick, to_tick]`,
/// matching the sum of [`stride_mm`] over every tick in that interval.
fn walk_budget_mm(from_tick: u64, to_tick: u64) -> i64 {
    if to_tick <= from_tick {
        return 0;
    }
    let rate = u128::from(TICKS_PER_SECOND);
    let walk = u128::from(WALK_MM_PER_SECOND);
    // Distance covered by ticks `0..n`. Stride differences telescope.
    let prefix = |n: u128| (n / rate) * walk + (n % rate) * walk / rate;
    (prefix(u128::from(to_tick) + 1) - prefix(u128::from(from_tick) + 1)).min(i64::MAX as u128)
        as i64
}

/// Summed goodwill for [`LocalEvents::advance`], which reads it only to call a
/// gathering on a fair dusk. Every other second skips the scan of all bonds. A
/// value cached for the day would go stale, as trust grows while residents talk.
fn morale_goodwill(events: &LocalEvents, clock: &WorldClock, residents: &[Resident]) -> u64 {
    let may_call = clock.time == TimeOfDay::Dusk
        && clock.weather <= Weather::Breeze
        && events.active() != Some(LocalEvent::DuskGathering);
    if !may_call {
        return 0;
    }
    residents
        .iter()
        .map(|r| r.routine.goodwill_at(clock.day))
        .sum()
}

fn within_xz(a: [i32; 2], b: [i32; 2], reach_mm: i64) -> bool {
    let (dx, dz) = (
        i128::from(a[0]) - i128::from(b[0]),
        i128::from(a[1]) - i128::from(b[1]),
    );
    let r = i128::from(reach_mm);
    dx * dx + dz * dz <= r * r
}

/// Advance a resident's dormant horizontal position toward `goal` along the
/// same obstacle/navigation waypoints used by active [`Resident::steering`],
/// stopping inside [`ARRIVAL_MM`] just like [`Simulation::step_with_decisions`].
fn advance_dormant_xz(
    mut cur: [i32; 2],
    goal: [i32; 2],
    mut remaining_mm: i64,
    scene: &Scene<'_>,
    memo: &mut RouteMemo,
) -> ([i32; 2], bool) {
    // Active 60 Hz stepping stops once distance <= ARRIVAL_MM (500 mm),
    // typically 462..=500 mm from the goal. Targeting ARRIVAL_MM - 19 keeps
    // dormant arrival strictly inside ARRIVAL_MM even with integer truncation.
    const TARGET_ARRIVAL_MM: i64 = ARRIVAL_MM - 19;
    const MAX_LEGS: usize = 32;
    let mut moved = false;
    for _ in 0..MAX_LEGS {
        if remaining_mm <= 0 || within_xz(cur, goal, ARRIVAL_MM) {
            break;
        }
        let mut wp = scene
            .obstacles
            .step_clear(cur)
            .or_else(|| scene.navigator.next(scene.obstacles, memo, cur, goal))
            .unwrap_or_else(|| scene.obstacles.waypoint(cur, goal));
        if wp == cur {
            wp = goal;
        }
        let (dx, dz) = (i64::from(wp[0] - cur[0]), i64::from(wp[1] - cur[1]));
        let dist = (dx * dx + dz * dz).isqrt();
        if dist == 0 {
            break;
        }
        if wp == goal {
            let need = dist.saturating_sub(TARGET_ARRIVAL_MM).max(1);
            let step = remaining_mm.min(need);
            let next = [
                cur[0] + (dx * step / dist) as i32,
                cur[1] + (dz * step / dist) as i32,
            ];
            if next != cur {
                cur = next;
                moved = true;
            }
            break;
        }
        if remaining_mm >= dist {
            cur = wp;
            moved = true;
            remaining_mm -= dist;
        } else {
            let next = [
                cur[0] + (dx * remaining_mm / dist) as i32,
                cur[1] + (dz * remaining_mm / dist) as i32,
            ];
            if next != cur {
                cur = next;
                moved = true;
            }
            break;
        }
    }
    (cur, moved)
}

/// Resolve true grounded terrain elevation at `pos` X/Z for dormant gossip.
fn ground_dormant_position(terrain: &Terrain, pos: PositionMm) -> PositionMm {
    let clear = standing_place(&terrain.obstacles, terrain.width_mm, xz(pos));
    terrain
        .spawn(PositionMm([clear[0], 0, clear[1]]))
        .or_else(|_| terrain.spawn(PositionMm([pos.0[0], 0, pos.0[2]])))
        .map_or(pos, |body| body.position)
}

impl Simulation {
    /// Catch an empty region up to `to` without physics. The clock, weather and
    /// settlement events advance exactly as in `step`. Residents decide once per
    /// elapsed second as if each had reached where it was going, and plaza
    /// company, bonds and hearsay follow from those decisions. Episodic
    /// `npc_memories` gossip evaluates movement-derived, terrain-grounded
    /// resident positions at each [`GOSSIP_INTERVAL_TICKS`] boundary. Walking is
    /// not physics-stepped: afterwards a resident stands at their destination
    /// when the elapsed time covers the walk, and otherwise where they were.
    pub(crate) fn fast_forward(&mut self, to: u64) {
        self.fast_forward_with_refund_policy(to, false);
    }

    pub(crate) fn fast_forward_with_refund_policy(&mut self, to: u64, defer_refunds: bool) {
        let rate = u64::from(TICKS_PER_SECOND);
        let State {
            tick,
            clock,
            actors,
            residents,
            events,
            market,
            npc_memories,
            order_book,
            living,
            ..
        } = &mut self.state;
        let elapsed = to.saturating_sub(*tick);
        if elapsed == 0 {
            return;
        }
        self.encoded.clear_second();
        let scene = Scene {
            actors,
            obstacles: &self.terrain.obstacles,
            navigator: &self.navigator,
            width: self.terrain.width_mm,
            stride_mm: 0,
        };
        let places = &self.places;
        let routes = &mut self.routes;
        let terrain = &self.terrain;
        let Crowd {
            gathered,
            told,
            gossip_positions,
        } = &mut self.crowd;
        let track_gossip = !npc_memories.is_empty();
        if track_gossip {
            gossip_positions.clear();
            gossip_positions.extend(residents.iter().map(|r| (r.body.position, false)));
        }
        let mut prev_tick = *tick;
        for second in *tick / rate + 1..=to / rate {
            let next = second * rate;
            if track_gossip && prev_tick < next - 1 {
                let budget = walk_budget_mm(prev_tick, next - 1);
                for (slot, ((resident, place), memo)) in residents
                    .iter()
                    .zip(places)
                    .zip(routes.iter_mut())
                    .enumerate()
                {
                    let goal = resident.destination(place, &scene);
                    let (pos, moved) = &mut gossip_positions[slot];
                    let ([nx, nz], stepped) =
                        advance_dormant_xz(xz(*pos), goal, budget, &scene, memo);
                    if stepped {
                        pos.0[0] = nx;
                        pos.0[2] = nz;
                        *moved = true;
                    }
                }
            }
            let prev_weather = clock.weather;
            *clock = WorldClock::at(self.region.seed, next);
            let goodwill = morale_goodwill(events, clock, residents);
            events.advance(clock, second, goodwill, residents.len());
            // Yesterday's issue goes out before today's first event is recorded.
            if next.is_multiple_of(DAY_TICKS) {
                let (civics_changed, book_changed) = civics::midnight_region(
                    living,
                    (!defer_refunds).then_some(&mut *order_book),
                    self.region,
                    clock.day,
                );
                if civics_changed {
                    self.encoded.living.clear();
                }
                if book_changed {
                    self.encoded.order_book.clear();
                }
            }
            if civics::record_second_events(
                &mut living.civics,
                living.rev,
                clock,
                next,
                prev_weather,
                residents.len(),
            ) {
                self.encoded.living.clear();
            }
            let local = events.active();
            gathered.clear();
            let mut round = market.workshop_round();
            for slot in 0..residents.len() {
                let room = stall_turn(residents, places, slot, next, &mut round);
                if decide(
                    &mut residents[slot],
                    places[slot].trade,
                    true,
                    DecisionTime {
                        local,
                        clock,
                        tick: next,
                    },
                    events,
                    &mut NpcDecisionSource::Authored,
                    &mut round,
                    room,
                ) {
                    gathered.push(slot);
                }
            }
            converse(residents, gathered, told, next, clock);
            spoil_at_midnight(residents, next);
            if next.is_multiple_of(DAY_TICKS) {
                living::midnight(
                    living,
                    &mut self.encoded.living,
                    clock,
                    plots::MidnightHydrology {
                        surface: &self.materials,
                        shore: &self.shore,
                        obstacles: &self.terrain.obstacles,
                        side: self.side,
                        spacing_mm: self.spacing_mm,
                    },
                );
            }
            if track_gossip {
                let step_from = (next - 1).max(prev_tick);
                let budget = walk_budget_mm(step_from, next);
                for (slot, ((resident, place), memo)) in residents
                    .iter()
                    .zip(places)
                    .zip(routes.iter_mut())
                    .enumerate()
                {
                    let goal = resident.destination(place, &scene);
                    let (pos, moved) = &mut gossip_positions[slot];
                    let ([nx, nz], stepped) =
                        advance_dormant_xz(xz(*pos), goal, budget, &scene, memo);
                    if stepped {
                        pos.0[0] = nx;
                        pos.0[2] = nz;
                        *moved = true;
                    }
                }
                prev_tick = next;
                if next.is_multiple_of(GOSSIP_INTERVAL_TICKS) {
                    for (pos, moved) in gossip_positions.iter_mut() {
                        if *moved {
                            *pos = ground_dormant_position(terrain, *pos);
                            *moved = false;
                        }
                    }
                    step_npc_gossip(
                        npc_memories,
                        &mut self.encoded.npc_memories,
                        residents.len(),
                        |slot| gossip_positions[slot].0,
                        next,
                    );
                }
            }
        }
        let reach_mm = (u128::from(elapsed) * u128::from(WALK_MM_PER_SECOND) / u128::from(rate))
            .min(i64::MAX as u128) as i64;
        for (resident, places) in residents.iter_mut().zip(places) {
            let [x, z] = resident.destination(places, &scene);
            if within(resident.body.position, [x, z], reach_mm)
                && let Ok(body) = self.terrain.spawn(PositionMm([x, 0, z]))
            {
                resident.body = body;
            }
        }
        let elapsed_days = (to / DAY_TICKS).saturating_sub(*tick / DAY_TICKS);
        if elapsed_days > 0 {
            wilds::midnight_days(
                living,
                self.region,
                to / DAY_TICKS,
                elapsed_days,
                &mut self.encoded.living,
            );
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
        source: NpcDecisionSource<'_>,
    ) -> Result<(), &'static str> {
        self.step_with_refund_policy(inputs, source, false)
    }

    pub(crate) fn step_with_refund_policy(
        &mut self,
        inputs: &[RegionIntent],
        mut source: NpcDecisionSource<'_>,
        defer_refunds: bool,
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
            order_book,
            living,
            ..
        } = &mut self.state;
        let actor_count = actors.len();
        let can_buffer = living.rev >= 1;
        for (i, crafter) in crafters.iter_mut().enumerate() {
            let raw_input = inputs.get(i).copied();
            let input = match raw_input {
                Some(Dodge(direction)) => {
                    if crafter
                        .fighter()
                        .ticks_until_evade_ready(crafter.dodge(), can_buffer)
                        .is_ok_and(|wait| wait > 0)
                    {
                        crafter
                            .fighter_mut()
                            .buffer_action(crate::fighter::BufferedMeleeKind::Dodge { direction });
                        None
                    } else {
                        crafter.fighter_mut().buffered_action = None;
                        raw_input
                    }
                }
                Some(UseSkill { skill, target, aim })
                    if matches!(
                        skill,
                        elnath_core::PRIMITIVE_LIGHT_STRIKE
                            | elnath_core::PRIMITIVE_HEAVY_STRIKE
                            | elnath_core::PRIMITIVE_GUARD_STANCE
                    ) =>
                {
                    if crafter
                        .fighter()
                        .ticks_until_skill_ready(
                            crafter.dodge(),
                            skill == elnath_core::PRIMITIVE_GUARD_STANCE,
                            can_buffer,
                        )
                        .is_ok_and(|wait| wait > 0)
                    {
                        crafter.fighter_mut().buffer_action(
                            crate::fighter::BufferedMeleeKind::Skill { skill, target, aim },
                        );
                        None
                    } else {
                        crafter.fighter_mut().buffered_action = None;
                        raw_input
                    }
                }
                Some(UseTechnique { belt, target, aim }) => {
                    if crafter
                        .fighter()
                        .ticks_until_skill_ready(crafter.dodge(), false, can_buffer)
                        .is_ok_and(|wait| wait > 0)
                    {
                        crafter.fighter_mut().buffer_action(
                            crate::fighter::BufferedMeleeKind::Technique { belt, target, aim },
                        );
                        None
                    } else {
                        crafter.fighter_mut().buffered_action = None;
                        raw_input
                    }
                }
                None | Some(Move(_)) => {
                    if can_buffer && let Some(buf) = crafter.fighter().buffered_action {
                        let in_sanctuary = self.sanctuary.contains(xz(actors[i].position));
                        if melee::can_fire_buffered(
                            crafter,
                            &actors[i],
                            i,
                            actor_count,
                            residents.len(),
                            in_sanctuary,
                            buf.kind,
                        ) {
                            crafter.fighter_mut().buffered_action = None;
                            match buf.kind {
                                crate::fighter::BufferedMeleeKind::Dodge { direction } => {
                                    Some(Dodge(direction))
                                }
                                crate::fighter::BufferedMeleeKind::Skill { skill, target, aim } => {
                                    Some(UseSkill { skill, target, aim })
                                }
                                crate::fighter::BufferedMeleeKind::Technique {
                                    belt,
                                    target,
                                    aim,
                                } => Some(UseTechnique { belt, target, aim }),
                            }
                        } else {
                            if buf.remaining_ticks > 1 {
                                crafter.fighter_mut().buffered_action =
                                    Some(crate::fighter::BufferedMeleeAction {
                                        kind: buf.kind,
                                        remaining_ticks: buf.remaining_ticks - 1,
                                    });
                            } else {
                                crafter.fighter_mut().buffered_action = None;
                            }
                            raw_input
                        }
                    } else {
                        raw_input
                    }
                }
                other => {
                    crafter.fighter_mut().buffered_action = None;
                    other
                }
            };
            let locked = match input {
                Some(UseSkill {
                    target: Some(Target::Actor(other)),
                    ..
                }) => actors.get(other).map(|body| body.position),
                _ => None,
            };
            let actor = &mut actors[i];
            let completed = match input {
                Some(Gather) => {
                    // Raw materials come from the ground the actor stood on before this tick.
                    let ground =
                        material_at(&self.materials, self.side, self.spacing_mm, actor.position);
                    crafter.work(Task::Gather, i, *tick, ground)
                }
                Some(Craft(kind)) => crafter.work(Task::Craft(kind), i, *tick, kind),
                Some(Barter { payment, wanted }) => {
                    crafter.work(Task::Barter { payment, wanted }, i, *tick, wanted)
                }
                _ => {
                    crafter.rest();
                    None
                }
            };
            progression::award_completed(living.rev, crafter, completed);
            let mut harvested = match completed {
                Some(crate::Completed::Gathered(kind)) => Some(kind),
                _ => None,
            };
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
                        let filled_commission = order.is_some_and(|request| request.accepts(item));
                        if filled_commission {
                            routine.fill(i, item, clock);
                            crafter.commission_xp(item.kind);
                        }
                        let mut cleared_shortage = false;
                        if local == Some(LocalEvent::SupplyShortage) {
                            self.encoded.events.clear();
                            events.relieve(SHORTAGE_GIFT_RELIEF);
                            cleared_shortage = events.shortage() == 0;
                        }
                        if living.rev >= 1 {
                            let (civics_changed, book_changed) = civics::on_gift_delivered(
                                &mut living.civics,
                                living.rev,
                                order_book,
                                resident,
                                slot,
                                i,
                                item,
                                self.region,
                                clock.day,
                                *tick,
                                filled_commission,
                                cleared_shortage,
                            );
                            if civics_changed {
                                self.encoded.living.clear();
                            }
                            if book_changed {
                                self.encoded.order_book.clear();
                            }
                        }
                    }
                    [0; 3]
                }
                Some(UseSkill { skill, target, aim }) => {
                    let ground =
                        material_at(&self.materials, self.side, self.spacing_mm, actor.position);
                    harvested = melee::apply(
                        crafter,
                        actor.position,
                        locked,
                        ground,
                        residents,
                        skill,
                        target,
                        aim,
                    );
                    [0; 3]
                }
                Some(CraftAction {
                    recipe,
                    step,
                    option,
                    catalyst,
                }) => {
                    mastery::apply(i, crafter, *tick, recipe, step, option, catalyst);
                    [0; 3]
                }
                Some(AdvanceClass { class, confirm }) => {
                    progression::apply_advance_class(i, crafter, class, confirm);
                    [0; 3]
                }
                Some(SetFocus { slot, discipline }) => {
                    progression::apply_set_focus(i, crafter, slot, discipline);
                    [0; 3]
                }
                Some(DuelOffer { opponent }) => {
                    duels::apply_offer(&mut living.duels, i, opponent);
                    [0; 3]
                }
                Some(DuelAccept {
                    challenger,
                    duel_id,
                }) => {
                    duels::apply_accept(&mut living.duels, i, challenger, duel_id);
                    [0; 3]
                }
                Some(TogglePvp { enabled }) => {
                    duels::apply_toggle_pvp(crafter, enabled);
                    [0; 3]
                }
                Some(InscribeScroll {
                    belt,
                    delivery,
                    footwork,
                    trigger,
                    catalyst,
                    follow_up,
                }) => {
                    techniques::apply_inscribe(
                        i, crafter, *tick, belt, delivery, footwork, trigger, catalyst, follow_up,
                    );
                    [0; 3]
                }
                Some(UseTechnique { belt, target, aim }) => {
                    techniques::apply_use(crafter, actor.position, residents, belt, target, aim);
                    [0; 3]
                }
                Some(TendPlot { plot, action }) => {
                    if plots::apply(&mut living.plots, crafter, i, plot, action, clock.day) {
                        if matches!(action, PlotAction::Harvest) {
                            harvested = Some(ItemKind::TeaLeaf);
                        }
                        self.encoded.living.clear();
                    }
                    [0; 3]
                }
                Some(InvestigateClue { clue }) => {
                    if civics::apply_investigate_clue(
                        &mut living.civics,
                        self.region,
                        clock.day,
                        i,
                        clue,
                    ) {
                        self.encoded.living.clear();
                    }
                    [0; 3]
                }
                Some(ResolveArc { path }) => {
                    if civics::apply_resolve_arc(
                        &mut living.civics,
                        living.rev,
                        clock.day,
                        *tick,
                        i,
                        path,
                    ) {
                        self.encoded.living.clear();
                    }
                    [0; 3]
                }
                Some(PostNotice {
                    kind,
                    wanted,
                    quantity,
                    min_quality,
                }) => {
                    let (civics_changed, book_changed) = civics::apply_post_notice(
                        &mut living.civics,
                        order_book,
                        self.region,
                        clock.day,
                        i,
                        kind,
                        wanted,
                        quantity,
                        min_quality,
                    );
                    if civics_changed {
                        self.encoded.living.clear();
                    }
                    if book_changed {
                        self.encoded.order_book.clear();
                    }
                    [0; 3]
                }
                Some(Gather | Craft(_) | Barter { .. } | Expedition { .. }) => [0; 3],
            };
            if matches!(harvested, Some(ItemKind::Reed | ItemKind::TeaLeaf)) {
                wilds::record_gather(living, &mut self.encoded.living);
            }
            let from = actor.position;
            self.terrain.walk(actor, delta);
            if delta != [0; 3] {
                crafter.travel(from, actor.position);
            }
        }
        mastery::tick(actors, crafters, &self.terrain.obstacles);
        melee::resolve(
            actors,
            crafters,
            &self.terrain,
            &self.sanctuary,
            &mut living.duels,
            next,
        );
        wilds::tick(
            living,
            actors,
            &self.terrain,
            &self.shore,
            &self.sanctuary,
            &mut self.wild_paths,
            self.region,
            &self.wild_spawns,
            &mut self.encoded.living,
        );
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
            let prev_weather = clock.weather;
            *clock = WorldClock::at(self.region.seed, next);
            let goodwill = residents
                .iter()
                .map(|r| r.routine.goodwill_at(clock.day))
                .sum();
            let second = next / u64::from(TICKS_PER_SECOND);
            events.advance(clock, second, goodwill, residents.len());
            // Yesterday's issue goes out before today's first event is recorded.
            if next.is_multiple_of(DAY_TICKS) {
                let (civics_changed, book_changed) = civics::midnight_region(
                    living,
                    (!defer_refunds).then_some(&mut *order_book),
                    self.region,
                    clock.day,
                );
                if civics_changed {
                    self.encoded.living.clear();
                }
                if book_changed {
                    self.encoded.order_book.clear();
                }
            }
            if civics::record_second_events(
                &mut living.civics,
                living.rev,
                clock,
                next,
                prev_weather,
                residents.len(),
            ) {
                self.encoded.living.clear();
            }
        }
        // Every resident decides this second under the same event.
        let local = events.active();
        // Residents who spent the last second standing together at the plaza.
        let Crowd { gathered, told, .. } = &mut self.crowd;
        gathered.clear();
        let errands = self.places.iter().zip(&mut self.routes);
        let mut round = deciding.then(|| market.workshop_round());
        for (slot, (places, memo)) in errands.enumerate() {
            // Kept from the decision when it leaves the destination alone.
            let mut aim = None;
            if let Some(round) = &mut round {
                let room = stall_turn(residents, &self.places, slot, next, round);
                let resident = &mut residents[slot];
                let goal = resident.destination(places, &scene);
                let arrived = within(resident.body.position, goal, ARRIVAL_MM);
                let before = destination_inputs(&resident.routine);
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
                    round,
                    room,
                ) {
                    gathered.push(slot);
                }
                if destination_inputs(&resident.routine) == before {
                    aim = Some((goal, arrived));
                }
            }
            let resident = &mut residents[slot];
            let from = resident.body.position;
            let (goal, arrived) = aim.unwrap_or_else(|| {
                let goal = resident.destination(places, &scene);
                (goal, within(from, goal, ARRIVAL_MM))
            });
            if arrived {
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
        if next.is_multiple_of(DAY_TICKS) {
            living::midnight(
                living,
                &mut self.encoded.living,
                clock,
                plots::MidnightHydrology {
                    surface: &self.materials,
                    shore: &self.shore,
                    obstacles: &self.terrain.obstacles,
                    side: self.side,
                    spacing_mm: self.spacing_mm,
                },
            );
            wilds::midnight_days(living, self.region, clock.day, 1, &mut self.encoded.living);
        }
        step_npc_gossip(
            npc_memories,
            &mut self.encoded.npc_memories,
            residents.len(),
            |slot| residents[slot].body.position,
            next,
        );
        *tick = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Actor, Background, Building, BuildingKind, Memory, Motivation, Npc, Personality, Region,
        RegionId, Settlement, Weather,
    };

    fn three_resident_hamlet(seed: u64) -> WorldBundle {
        let id = RegionId { seed, x: 0, z: 0 };
        let lot = |slot| LotId { region: id, slot };
        // Three cottages 3.5 m apart along X: 0 <-> 1 (3.5 m <= 6 m), 1 <-> 2 (3.5 m <= 6 m),
        // and 0 <-> 2 (7.0 m > 6 m), so gossip reaches resident 1 on hop 1 and resident 2 on hop 2.
        let xs = [4_000, 7_500, 11_000];
        let names = ["Ren", "Mio", "Aya"];
        let buildings = xs
            .into_iter()
            .zip(names)
            .enumerate()
            .map(|(slot, (x, name))| {
                let home = lot(slot as u8);
                Building {
                    id: home,
                    base: PositionMm([x, 0, 5_000]),
                    kind: BuildingKind::Cottage,
                    size_mm: [1_000; 3],
                    layers: Vec::new(),
                    resident: Profile {
                        npc: Npc {
                            id: NpcId::Resident(home),
                            personality: Personality::Patient,
                            background: Background::HillFarmer,
                            motivation: Motivation::FeedNeighbours,
                            memories: vec![Memory::Settled(home)],
                        },
                        name: name.to_string(),
                        secondary_trait: Personality::Cautious,
                        history: format!("{name} settled here."),
                        daily_drive: "Tends the plot.".to_string(),
                        home,
                        workplace: home,
                    },
                }
            })
            .collect();
        WorldBundle::new(Region {
            schema: 2,
            generator: 2,
            id,
            side: 5,
            spacing_mm: 4_000,
            water_mm: vec![None; 25],
            heights_mm: vec![0; 25],
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: PositionMm([7_500, 0, 8_000]),
                plaza: None,
                roads: Vec::new(),
                buildings,
            },
        })
        .unwrap()
    }

    #[test]
    fn only_picking_ripe_tea_adds_plot_pressure() {
        let mut sim = Simulation::new(&three_resident_hamlet(42), 1).unwrap();
        sim.enable_living();
        sim.state.actors[0].position = sim.plot_site_position(0).unwrap();
        let tend = |action| [RegionIntent::TendPlot { plot: 0, action }];
        for action in [
            PlotAction::Plant(elnath_core::agronomy::Cultivar::Gokou),
            PlotAction::Shade(true),
            PlotAction::Water,
            PlotAction::Mulch,
        ] {
            sim.step(&tend(action)).unwrap();
            assert!(sim.living().wilds.pressure_today.is_zero());
        }
        assert!(sim.step(&tend(PlotAction::Harvest)).is_err());
        assert!(sim.living().wilds.pressure_today.is_zero());
        sim.fast_forward_dormant(20 * DAY_TICKS);
        sim.step(&tend(PlotAction::Harvest)).unwrap();
        assert_eq!(sim.living().wilds.pressure_today.flora_bp, 250);
    }

    #[test]
    fn only_successful_flora_harvests_add_pressure_across_restore() {
        let forage = RegionIntent::UseSkill {
            skill: elnath_core::PRIMITIVE_FORAGE_HARVEST,
            target: None,
            aim: [1_000, 0],
        };
        for (kind, weights) in [
            (ItemKind::Ore, [0, 0, 255, 0]),
            (ItemKind::Clay, [0, 255, 0, 0]),
            (ItemKind::Reed, [255, 0, 0, 0]),
        ] {
            let mut region = three_resident_hamlet(42).region;
            region.biome_weights.fill(weights);
            let bundle = WorldBundle::new(region).unwrap();
            let mut sim = Simulation::new(&bundle, 1).unwrap();
            sim.enable_living();
            let pressure = if kind == ItemKind::Reed {
                wilds::GATHER_FLORA_PRESSURE_BP
            } else {
                0
            };
            sim.step(&[RegionIntent::Gather]).unwrap();
            sim.step(&[RegionIntent::Move([0; 3])]).unwrap();
            assert!(sim.task(0).is_none());
            assert!(sim.living().wilds.pressure_today.is_zero());

            let [stop, gather] = sim.wilds_tonight().unwrap();
            assert_eq!(stop == gather, kind != ItemKind::Reed);
            for _ in 0..sim.task_ticks(0, Task::Gather).unwrap() {
                sim.step(&[RegionIntent::Gather]).unwrap();
            }
            assert_eq!(sim.living().wilds.pressure_today.flora_bp, pressure);
            let mut night = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
            night.fast_forward_dormant(DAY_TICKS);
            assert_eq!(night.wilds_effective_ecology(), Some(gather));
            sim.step(&[forage]).unwrap();
            let items = sim.inventory(0).unwrap().items();
            assert_eq!(items.len(), 2);
            assert!(items.iter().all(|item| item.kind == kind));
            assert!(sim.step(&[forage]).is_err());
            let pending = sim.living().wilds.pressure_today;
            assert_eq!(pending.flora_bp, 2 * pressure);
            // The board a client gets carries what the forecast reads.
            assert_eq!(sim.region_board().wilds.pressure, pending);
            let mut restored = Simulation::restore(&bundle, &sim.save().unwrap()).unwrap();
            assert_eq!(restored.living().wilds.pressure_today, pending);
            for run in [&mut sim, &mut restored] {
                run.fast_forward_dormant(DAY_TICKS);
                assert!(run.living().wilds.pressure_today.is_zero());
                assert_eq!(run.wilds_ecology().is_some(), kind == ItemKind::Reed);
            }
            assert_eq!(
                sim.wilds_effective_ecology(),
                restored.wilds_effective_ecology()
            );
        }
    }

    #[test]
    fn active_stepping_and_fast_forward_produce_identical_npc_memories() {
        let bundle = three_resident_hamlet(42);
        let mut active = Simulation::new(&bundle, 1).unwrap();
        // Record a firsthand episodic memory on resident 0.
        active
            .record_npc_memory(
                0,
                MemorySubject::Actor(0),
                MemoryEvent::BridgeRepair {
                    carrier: Actor::A,
                    maker: Some(Actor::B),
                },
                1_000,
            )
            .unwrap();
        let saved = active.save().unwrap();
        let mut dormant = Simulation::restore(&bundle, &saved).unwrap();

        // Advance 15 seconds (3 GOSSIP_INTERVAL_TICKS boundaries) actively vs via fast_forward.
        let target_tick = 3 * GOSSIP_INTERVAL_TICKS;
        for _ in 0..target_tick {
            active.step(&[]).unwrap();
        }
        dormant.fast_forward(target_tick);

        // Hop 1 reached resident 1 (at tick 300) and hop 2 reached resident 2 (at tick 600).
        let r1 = active.npc_memories().ring(1).unwrap().newest().unwrap();
        let r2 = active.npc_memories().ring(2).unwrap().newest().unwrap();
        assert_eq!((r1.hops, r1.recorded_tick), (1, GOSSIP_INTERVAL_TICKS));
        assert_eq!((r2.hops, r2.recorded_tick), (2, 2 * GOSSIP_INTERVAL_TICKS));

        // Exact npc_memories parity and canonical digest parity between active and fast_forward.
        assert_eq!(active.npc_memories(), dormant.npc_memories());
        assert_eq!(
            active.npc_memories().digest().unwrap(),
            dormant.npc_memories().digest().unwrap()
        );

        // Cached encoded_delta matches uncached save/restore after fast_forward.
        let dormant_saved = dormant.save().unwrap();
        let restored = Simulation::restore(&bundle, &dormant_saved).unwrap();
        assert_eq!(restored.npc_memories(), active.npc_memories());
        assert_eq!(
            serde_json::to_vec(&dormant.encoded_delta().unwrap()).unwrap(),
            serde_json::to_vec(&dormant.delta()).unwrap()
        );
    }

    fn custom_hamlet(
        seed: u64,
        side: u16,
        spacing_mm: u32,
        heights_mm: Vec<i32>,
        plaza: PositionMm,
        homes: &[(PositionMm, &str, Personality)],
    ) -> WorldBundle {
        let id = RegionId { seed, x: 0, z: 0 };
        let cells = usize::from(side) * usize::from(side);
        let buildings = homes
            .iter()
            .enumerate()
            .map(|(slot, &(base, name, personality))| {
                let home = LotId {
                    region: id,
                    slot: slot as u8,
                };
                Building {
                    id: home,
                    base,
                    kind: BuildingKind::Cottage,
                    size_mm: [1_000; 3],
                    layers: Vec::new(),
                    resident: Profile {
                        npc: Npc {
                            id: NpcId::Resident(home),
                            personality,
                            background: Background::HillFarmer,
                            motivation: Motivation::TeachAnApprentice,
                            memories: vec![Memory::Settled(home)],
                        },
                        name: name.to_string(),
                        secondary_trait: personality,
                        history: format!("{name} settled here."),
                        daily_drive: "Tends the plot.".to_string(),
                        home,
                        workplace: home,
                    },
                }
            })
            .collect();
        WorldBundle::new(Region {
            schema: 2,
            generator: 2,
            id,
            side,
            spacing_mm,
            water_mm: vec![None; cells],
            heights_mm,
            biome_weights: vec![[255, 0, 0, 0]; cells],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: plaza,
                plaza: Some(crate::Paving {
                    centre: plaza,
                    size_xz_mm: [4_000; 2],
                }),
                roads: Vec::new(),
                buildings,
            },
        })
        .unwrap()
    }

    fn fair_seed_for_gossip() -> u64 {
        (0..10_000)
            .find(|&seed| {
                WorldClock::at(seed, 0).weather <= Weather::Breeze
                    && WorldClock::at(seed, 2 * GOSSIP_INTERVAL_TICKS).weather <= Weather::Breeze
            })
            .unwrap()
    }

    #[test]
    fn fast_forward_gossip_respects_partial_interval_from_tick_299_to_300() {
        // Two cottages 26 m apart with a shared plaza midway between them (13 m each).
        // Walking to the plaza takes ~5.8 s, so at tick 299 (4.98 s) they are still
        // moving toward the plaza; start them far enough apart (36 m, plaza at 22 m)
        // that at tick 299 they are > 6 m apart even though their plaza destinations
        // are within 2.4 m of each other!
        let seed = fair_seed_for_gossip();
        let side = 12u16;
        let spacing = 4_000u32;
        let bundle = custom_hamlet(
            seed,
            side,
            spacing,
            vec![0; usize::from(side) * usize::from(side)],
            PositionMm([22_000, 0, 22_000]),
            &[
                (PositionMm([4_000, 0, 22_000]), "Ren", Personality::Sociable),
                (
                    PositionMm([40_000, 0, 22_000]),
                    "Mio",
                    Personality::Sociable,
                ),
            ],
        );
        let mut active = Simulation::new(&bundle, 1).unwrap();
        // Force both residents to head toward the shared plaza.
        for resident in &mut active.state.residents {
            resident.routine.goal = Goal::Socialize;
        }
        active
            .record_npc_memory(
                0,
                MemorySubject::Actor(0),
                MemoryEvent::BridgeRepair {
                    carrier: Actor::A,
                    maker: Some(Actor::B),
                },
                1_000,
            )
            .unwrap();

        // Actively step 299 ticks (just before the first GOSSIP_INTERVAL_TICKS = 300).
        for _ in 0..(GOSSIP_INTERVAL_TICKS - 1) {
            active.step(&[]).unwrap();
        }
        assert_eq!(active.tick(), 299);
        // Physically still outside hearing range (> 6 m apart) at tick 299!
        let p0 = active.residents()[0].position();
        let p1 = active.residents()[1].position();
        assert!(
            !crate::within_hearing_radius(p0, p1, GOSSIP_HEARING_RADIUS_MM),
            "expected residents outside hearing radius at tick 299: {p0:?} vs {p1:?}"
        );

        let saved_299 = active.save().unwrap();
        let mut dormant = Simulation::restore(&bundle, &saved_299).unwrap();

        // Advance the single partial-interval tick 299 -> 300 actively vs via fast_forward.
        active.step(&[]).unwrap();
        dormant.fast_forward(GOSSIP_INTERVAL_TICKS);

        // Neither active nor fast_forward may propagate gossip across > 6 m on a 1-tick jump!
        assert!(active.npc_memories().ring(1).is_none());
        assert!(dormant.npc_memories().ring(1).is_none());
        assert_eq!(active.npc_memories(), dormant.npc_memories());
    }

    #[test]
    fn fast_forward_gossip_tracks_moving_residents_across_gossip_boundaries() {
        // Residents start 36 m apart (x = 4 m and x = 40 m), walking to the shared
        // plaza at x = 22 m (18 m each, ~8 s walk).
        // - At tick 300 (5 s = 11.25 m each): x ≈ 15.25 m and 28.75 m -> 13.5 m apart (> 6 m) -> NO gossip!
        // - At tick 600 (10 s > 8 s): both arrived at plaza ring (~2.4 m apart <= 6 m) -> GOSSIP!
        let seed = fair_seed_for_gossip();
        let side = 12u16;
        let spacing = 4_000u32;
        let bundle = custom_hamlet(
            seed,
            side,
            spacing,
            vec![0; usize::from(side) * usize::from(side)],
            PositionMm([22_000, 0, 22_000]),
            &[
                (PositionMm([4_000, 0, 22_000]), "Ren", Personality::Sociable),
                (
                    PositionMm([40_000, 0, 22_000]),
                    "Mio",
                    Personality::Sociable,
                ),
            ],
        );
        let mut active = Simulation::new(&bundle, 1).unwrap();
        // Advance to dusk so Sociable residents choose Goal::Socialize (plaza) naturally.
        let dusk_tick = 150 * u64::from(TICKS_PER_SECOND);
        active.state.tick = dusk_tick;
        active.state.clock = WorldClock::at(seed, dusk_tick);
        for resident in &mut active.state.residents {
            resident.routine.goal = Goal::Socialize;
        }
        active
            .record_npc_memory(0, MemorySubject::Actor(0), MemoryEvent::HelpedTask, 800)
            .unwrap();
        let saved = active.save().unwrap();
        let mut dormant = Simulation::restore(&bundle, &saved).unwrap();

        // After 5 s (1 gossip boundary): still > 6 m apart -> neither propagates!
        let t1 = dusk_tick + GOSSIP_INTERVAL_TICKS;
        for _ in 0..GOSSIP_INTERVAL_TICKS {
            active.step(&[]).unwrap();
        }
        dormant.fast_forward(t1);
        assert!(
            active.npc_memories().ring(1).is_none(),
            "active should not gossip before moving residents enter range"
        );
        assert_eq!(active.npc_memories(), dormant.npc_memories());

        // After 10 s total (2nd gossip boundary): both reached plaza -> gossip propagates at t2!
        let t2 = dusk_tick + 2 * GOSSIP_INTERVAL_TICKS;
        for _ in 0..GOSSIP_INTERVAL_TICKS {
            active.step(&[]).unwrap();
        }
        let mut dormant_full = Simulation::restore(&bundle, &saved).unwrap();
        dormant_full.fast_forward(t2);
        let r1_active = active.npc_memories().ring(1).unwrap().newest().unwrap();
        let r1_dormant = dormant_full
            .npc_memories()
            .ring(1)
            .unwrap()
            .newest()
            .unwrap();
        assert_eq!(r1_active.recorded_tick, t2);
        assert_eq!(r1_dormant.recorded_tick, t2);
        assert_eq!(active.npc_memories(), dormant_full.npc_memories());
    }

    #[test]
    fn fast_forward_gossip_respects_uneven_terrain_elevation() {
        // Two cottages 5.6 m apart horizontally (well within the 6.0 m hearing
        // radius in X/Z) on a walkable terraced hillside:
        // - x <= 6 m sits at y = 0 m (Resident 0's door, plot, and bench)
        // - x = 8 m ramps through y = 1.5 m (36.8 deg walkable slope)
        // - x >= 10 m sits at y = 3.0 m (Resident 1's door, plot, and bench)
        // Both buildings record base.y = 0, so inferring y from building bases
        // would compute dy = 0 (dist = 5.6 m <= 6.0 m) and falsely gossip, while
        // real terrain elevation separates them by >= 2.7 m vertically (3D dist
        // >= 6.2 m > 6.0 m) so neither active stepping nor fast_forward gossips!
        let seed = fair_seed_for_gossip();
        let side = 10u16;
        let spacing = 2_000u32;
        let mut heights = vec![0i32; usize::from(side) * usize::from(side)];
        for z in 0..usize::from(side) {
            heights[z * usize::from(side) + 4] = 1_500;
            for x in 5..usize::from(side) {
                heights[z * usize::from(side) + x] = 3_000;
            }
        }
        let bundle = custom_hamlet(
            seed,
            side,
            spacing,
            heights,
            PositionMm([6_000, 0, 14_000]),
            &[
                (PositionMm([4_000, 0, 5_000]), "Ren", Personality::Patient),
                (PositionMm([9_600, 0, 5_000]), "Mio", Personality::Patient),
            ],
        );
        let mut active = Simulation::new(&bundle, 1).unwrap();
        active
            .record_npc_memory(
                0,
                MemorySubject::Actor(0),
                MemoryEvent::BridgeRepair {
                    carrier: Actor::A,
                    maker: Some(Actor::B),
                },
                1_000,
            )
            .unwrap();
        let saved = active.save().unwrap();
        let mut dormant = Simulation::restore(&bundle, &saved).unwrap();

        let target_tick = 2 * GOSSIP_INTERVAL_TICKS;
        for _ in 0..target_tick {
            active.step(&[]).unwrap();
        }
        dormant.fast_forward(target_tick);

        // Verify horizontal distance is within 6 m while 3D terrain distance exceeds 6 m.
        let p0 = active.residents()[0].position();
        let p1 = active.residents()[1].position();
        assert!(within_xz(xz(p0), xz(p1), GOSSIP_HEARING_RADIUS_MM));
        assert!(!crate::within_hearing_radius(
            p0,
            p1,
            GOSSIP_HEARING_RADIUS_MM
        ));

        // Neither active nor fast_forward may propagate across the elevation gap!
        assert!(active.npc_memories().ring(1).is_none());
        assert!(dormant.npc_memories().ring(1).is_none());
        assert_eq!(active.npc_memories(), dormant.npc_memories());
    }

    #[test]
    fn walk_budget_matches_the_tick_by_tick_loop() {
        let rate = u64::from(TICKS_PER_SECOND);
        // Whole seconds at once, then the remainder one stride at a time.
        let looped = |from: u64, to: u64| {
            let dt = to.saturating_sub(from);
            let full = u128::from(dt / rate) * u128::from(WALK_MM_PER_SECOND);
            let rem = dt % rate;
            let tail: u128 = (1..=rem)
                .map(|offset| u128::from(stride_mm(to - rem + offset) as u64))
                .sum();
            (full + tail).min(i64::MAX as u128) as i64
        };
        for from in 0..=2 * rate + 1 {
            for to in 0..=4 * rate + 1 {
                assert_eq!(walk_budget_mm(from, to), looped(from, to), "({from}, {to}]");
            }
        }
        let far = [
            DAY_TICKS - 1,
            DAY_TICKS,
            DAY_TICKS + 1,
            u64::from(u32::MAX),
            u64::MAX - rate,
            u64::MAX - 1,
            u64::MAX,
        ];
        for edge in far {
            for back in 0..=2 * rate + 1 {
                let from = edge - back;
                assert_eq!(
                    walk_budget_mm(from, edge),
                    looped(from, edge),
                    "{from} {edge}"
                );
            }
            assert_eq!(walk_budget_mm(0, edge), looped(0, edge), "0 {edge}");
        }
        assert_eq!(walk_budget_mm(0, u64::MAX), i64::MAX);
    }

    #[test]
    fn gated_goodwill_leaves_every_event_outcome_unchanged() {
        let bundle = three_resident_hamlet(42);
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        // Long enough for neighbours to earn trust in one another.
        for _ in 0..3_000 * u64::from(TICKS_PER_SECOND) {
            sim.step(&[]).unwrap();
        }
        let residents = &sim.state.residents;
        let day = sim.state.clock.day;
        let goodwill: u64 = residents.iter().map(|r| r.routine.goodwill_at(day)).sum();
        assert!(goodwill >= crate::GATHERING_MORALE * 3, "{goodwill}");
        let times = [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ];
        let weathers = [
            Weather::Clear,
            Weather::Breeze,
            Weather::Rain,
            Weather::Storm,
        ];
        let clock = |time, weather| WorldClock {
            day,
            second_of_day: 0,
            time,
            weather,
        };
        let mut gathering = LocalEvents::default();
        gathering.advance(&clock(TimeOfDay::Dusk, Weather::Clear), 1, u64::MAX, 3);
        assert_eq!(gathering.active(), Some(LocalEvent::DuskGathering));
        for before in [LocalEvents::default(), gathering] {
            for time in times {
                for weather in weathers {
                    let clock = clock(time, weather);
                    let mut full = before.clone();
                    let mut gated = before.clone();
                    let skipped = morale_goodwill(&gated, &clock, residents);
                    full.advance(&clock, 2, goodwill, residents.len());
                    gated.advance(&clock, 2, skipped, residents.len());
                    assert_eq!(full, gated, "{time:?} {weather:?}");
                }
            }
        }
    }
}
