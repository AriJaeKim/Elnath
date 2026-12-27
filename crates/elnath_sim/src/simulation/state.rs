//! Region construction, queries and atlas actor transfers.
use super::*;

impl Simulation {
    pub fn new(bundle: &WorldBundle, actors: usize) -> Result<Self, &'static str> {
        if !bundle.verify() {
            return Err("Invalid region or population");
        }
        Self::build(bundle, actors, || NavBake::bake(bundle))
    }

    /// [`Simulation::new`] without hashing a region that was already checked.
    pub(crate) fn from_verified(
        bundle: &VerifiedBundle,
        actors: usize,
    ) -> Result<Self, &'static str> {
        Self::build(bundle, actors, || NavBake::bake_verified(bundle))
    }

    fn build(
        bundle: &WorldBundle,
        actors: usize,
        bake: impl FnOnce() -> Result<NavBake, &'static str>,
    ) -> Result<Self, &'static str> {
        if actors > MAX_ACTORS {
            return Err("Invalid region or population");
        }
        let terrain = Terrain::new(&bundle.region)?;
        let settlement = &bundle.region.settlement;
        let seed = bundle.region.id.seed;
        let clock = WorldClock::at(seed, 0);
        let plaza = settlement
            .plaza
            .as_ref()
            .map_or(settlement.centre, |paving| paving.centre);
        // Steering and whereabouts add offsets to the plaza and to lot bases.
        if !terrain.contains(plaza) {
            return Err("Plaza outside terrain");
        }
        let (obstacles, width) = (&terrain.obstacles, terrain.width_mm);
        let [x, z] = spawn_place(&bundle.region, &terrain);
        let spawn = terrain.spawn(PositionMm([x, 0, z]))?;
        let mut lots = HashMap::<LotId, usize>::new();
        for (index, building) in settlement.buildings.iter().enumerate() {
            if lots.insert(building.id, index).is_some() {
                return Err("Duplicate lot");
            }
        }
        let mut slots = HashMap::new();
        let mut residents = Vec::new();
        let mut places = Vec::new();
        for building in &settlement.buildings {
            let profile = building.resident.clone();
            if slots.insert(profile.id, residents.len()).is_some() {
                return Err("Duplicate resident");
            }
            let (Some(&home), Some(&workplace)) =
                (lots.get(&profile.home), lots.get(&profile.workplace))
            else {
                return Err("Resident home or workplace is not a settlement lot");
            };
            let (home, workplace) = (obstacles.0[home], obstacles.0[workplace]);
            let beside = |[x, z]: [i32; 2]| standing_place(obstacles, width, [x, z]);
            let [hx, hz] = home.centre;
            let [wx, wz] = workplace.centre;
            let door = beside([hx, hz + home.half[1] + CLEARANCE_MM]);
            let bench = beside([wx + workplace.half[0] + BENCH_GAP_MM, wz]);
            let plot = beside([hx, hz + home.half[1] + PLOT_GAP_MM]);
            let ring = PLAZA_RING_MM[residents.len() % PLAZA_RING_MM.len()];
            let lookouts = [
                [-EXPLORE_MM, 0],
                [0, -EXPLORE_MM],
                [EXPLORE_MM, 0],
                [0, EXPLORE_MM],
            ];
            let spots = Places {
                door,
                bench,
                plot,
                errands: Errands {
                    work: beside(bench),
                    gather: beside(plot),
                    rest: beside(door),
                    socialize: beside(offset(plaza, ring)),
                    explore: lookouts.map(|[dx, dz]| beside([door[0] + dx, door[1] + dz])),
                },
                trade: match workplace.kind {
                    BuildingKind::Forge => Skill::Smithing,
                    BuildingKind::Cottage => Skill::Pottery,
                },
            };
            let mut routine = Routine::default();
            routine.decide(&profile, Some(profile.secondary_trait), &clock, 0, false);
            residents.push(Resident {
                body: terrain.spawn(PositionMm([spots.door[0], 0, spots.door[1]]))?,
                home: settlement.buildings[lots[&profile.home]].base,
                workplace: settlement.buildings[lots[&profile.workplace]].base,
                skills: Skills::default(),
                profile,
                routine,
            });
            places.push(spots);
        }
        // Nobody to route in the wilderness. A grid the bake does not support
        // leaves its residents on the corner detours.
        let bake = (!residents.is_empty()).then(bake).and_then(Result::ok);
        Ok(Self {
            terrain,
            navigator: Navigator::new(bake),
            routes: residents.iter().map(|_| RouteMemo::default()).collect(),
            wild_spawns: OnceLock::new(),
            wild_paths: Default::default(),
            region: bundle.region.id,
            plaza,
            sanctuary: sanctuary::Sanctuary::from_region(&bundle.region, spawn.position),
            places,
            materials: materials(&bundle.region),
            shore: Shore::new(&bundle.region),
            side: i32::from(bundle.region.side),
            spacing_mm: bundle.region.spacing_mm as i32,
            slots,
            trail: Trail::default(),
            crowd: Crowd::default(),
            spawn,
            encoded: Fragments::new(residents.len()),
            state: State {
                schema: CHECKPOINT_SCHEMA,
                region_hash: bundle.blake3.clone(),
                tick: 0,
                clock,
                actors: vec![spawn; actors],
                crafters: vec![Crafter::default(); actors],
                residents,
                events: LocalEvents::default(),
                market: Market::default(),
                npc_memories: ResidentMemoryBank::default(),
                order_book: OrderBook::default(),
                living: LivingRegion::default(),
                rules_digest: elnath_core::builtin_rules_digest(),
            },
        })
    }

    pub fn tick(&self) -> u64 {
        self.state.tick
    }
    /// The tick a successful frame would commit. Rejections use the same tick.
    pub fn next_tick(&self) -> Result<u64, &'static str> {
        self.tick()
            .checked_add(1)
            .ok_or("Simulation clock exhausted")
    }
    /// Day, time of day and weather at the current tick.
    pub fn clock(&self) -> WorldClock {
        self.state.clock
    }
    /// Where residents gather: the settlement plaza, or its centre without one.
    pub fn plaza(&self) -> PositionMm {
        self.plaza
    }
    /// Atomic movement checkpoint for the owning client, including jump velocity.
    pub fn actor_body(&self, slot: usize) -> Option<Body> {
        self.state.actors.get(slot).copied()
    }
    pub fn actor(&self, slot: usize) -> Option<PositionMm> {
        self.state.actors.get(slot).map(|b| b.position)
    }
    pub(crate) fn actor_count(&self) -> usize {
        self.state.actors.len()
    }
    pub(crate) fn region_hash(&self) -> &str {
        &self.state.region_hash
    }
    pub fn residents(&self) -> &[Resident] {
        &self.state.residents
    }
    #[cfg(test)]
    pub(crate) fn residents_mut(&mut self) -> &mut [Resident] {
        &mut self.state.residents
    }
    /// The settlement event in force. It arises from the weather and the
    /// residents' own state.
    pub fn local_event(&self) -> Option<LocalEvent> {
        self.state.events.active()
    }
    /// Supplies the settlement still wants. Zero without a shortage.
    pub fn shortage(&self) -> u16 {
        self.state.events.shortage()
    }
    pub fn slot(&self, id: NpcId) -> Option<usize> {
        self.slots.get(&id).copied()
    }
    /// Remaining accelerated tasks for this actor.
    pub fn boosts(&self, slot: usize) -> Option<crate::Boosts> {
        self.state.crafters.get(slot).map(Crafter::boosts)
    }
    /// This actor's stamina and the wait before it returns.
    pub fn stamina(&self, slot: usize) -> Option<crate::Stamina> {
        self.state.crafters.get(slot).map(Crafter::stamina)
    }
    /// The dodge this actor is in, including its recovery.
    pub fn dodge(&self, slot: usize) -> Option<crate::Dodge> {
        self.state.crafters.get(slot).and_then(Crafter::dodge)
    }

    pub fn commission(&self, slot: usize) -> Option<crate::Commission> {
        let r = self.state.residents.get(slot)?;
        r.routine.commission(
            r.profile.background,
            self.state.clock.day,
            self.local_event(),
        )
    }

    /// Where new actors start: open ground at the settlement centre, or the
    /// nearest dry ground if that is flooded. Also the fallback exchange point
    /// in regions with no workshops.
    pub fn stall(&self) -> PositionMm {
        self.spawn.position
    }

    /// Oldest first. Use ListingId::of to select a piece across ticks.
    pub fn market(&self) -> &[Item] {
        self.state.market.items()
    }

    /// Bounded episodic memory rings and spatial gossip state for this region.
    pub fn npc_memories(&self) -> &ResidentMemoryBank {
        &self.state.npc_memories
    }

    /// Authoritative fixed-tick limit-order market board for this region.
    pub fn order_book(&self) -> &OrderBook {
        &self.state.order_book
    }

    /// Optional living-world subsystem state for this region.
    pub fn living(&self) -> &LivingRegion {
        &self.state.living
    }

    /// Opt-in living-world revision pinned to this region (`0` = untouched legacy).
    pub fn living_rev(&self) -> u8 {
        self.state.living.rev
    }

    /// Opt this region into the living-world simulation revision ([`LIVING_REV`]).
    pub fn enable_living(&mut self) {
        if self.state.living.rev != LIVING_REV {
            self.state.living.rev = LIVING_REV;
            self.encoded.living.clear();
        }
    }

    pub fn inventory(&self, slot: usize) -> Option<&Inventory> {
        self.state.crafters.get(slot).map(Crafter::inventory)
    }
    /// Canonical BLAKE3 digest of the rules registry pinned to this simulation.
    pub fn rules_digest(&self) -> RulesDigest {
        self.state.rules_digest
    }
    /// Bounded per-character discipline XP map.
    pub fn disciplines(&self, slot: usize) -> Option<&Disciplines> {
        self.state.crafters.get(slot).map(Crafter::disciplines)
    }
    /// What this actor has practised.
    pub fn skills(&self, slot: usize) -> Option<&Skills> {
        self.state.crafters.get(slot).map(Crafter::skills)
    }
    /// The task this actor is holding and the ticks spent on it so far.
    pub fn task(&self, slot: usize) -> Option<(Task, u16)> {
        self.state.crafters.get(slot).and_then(Crafter::task)
    }
    /// Ticks this actor needs to finish `task` without interruption.
    pub fn task_ticks(&self, slot: usize, task: Task) -> Option<u16> {
        self.state.crafters.get(slot).map(|c| c.duration(task))
    }
    /// The raw material `RegionIntent::Gather` yields at `at`.
    pub fn material(&self, at: PositionMm) -> ItemKind {
        material_at(&self.materials, self.side, self.spacing_mm, at)
    }
    /// The doorstep a resident rests, shelters and spawns at, and the bench
    /// outside the workplace. Both are clear of every building.
    pub fn doorstep(&self, slot: usize) -> Option<[i32; 2]> {
        self.places.get(slot).map(|places| places.door)
    }
    pub fn bench(&self, slot: usize) -> Option<[i32; 2]> {
        self.places.get(slot).map(|places| places.bench)
    }
    /// The resident's gathering destination in local X/Z millimetres.
    pub fn plot(&self, slot: usize) -> Option<[i32; 2]> {
        self.places.get(slot).map(|places| places.plot)
    }
    pub fn whereabouts(&self, slot: usize) -> Option<Whereabouts> {
        let resident = self.state.residents.get(slot)?;
        let places = &self.places[slot];
        let at = resident.position();
        Some(if within(at, places.door, AT_LOT_MM) {
            Whereabouts::Home
        } else if within(at, places.bench, AT_LOT_MM) {
            Whereabouts::Workplace
        } else if within(at, xz(self.plaza), AT_PLAZA_MM) {
            Whereabouts::Plaza
        } else {
            Whereabouts::Outdoors
        })
    }

    pub(crate) fn width_mm(&self) -> i32 {
        self.terrain.width_mm
    }

    /// The body an actor arriving at `[x, z]` would have: grounded on the
    /// surface there and clear of every building.
    pub(crate) fn entry(&self, [x, z]: [i32; 2]) -> Result<Body, &'static str> {
        let body = self.terrain.spawn(PositionMm([x, 0, z]))?;
        if !self.terrain.valid(body) {
            return Err("No room to arrive there");
        }
        Ok(body)
    }

    /// Where an actor crossing a border to `at` comes to stand. Dry ground
    /// clear of buildings is taken as it is. From under water, inside a wall
    /// or on a roof they move to the nearest ground that is dry and open,
    /// `margin_mm` or more from the edges. A region without any keeps `at`,
    /// so a lake that fills a region can still be crossed.
    pub(crate) fn arrival(&self, at: [i32; 2], margin_mm: i32) -> Result<Body, &'static str> {
        let obstacles = &self.terrain.obstacles;
        if !self.shore.submerged(at) && obstacles.open(at, EMBEDDED_MM) {
            return self.entry(at);
        }
        self.shore
            .dry_near(at, margin_mm)
            .filter(|&dry| obstacles.open(dry, i64::from(CLEARANCE_MM)))
            .find_map(|dry| self.entry(dry).ok())
            .map_or_else(|| self.entry(at), Ok)
    }

    /// Stand an arriving actor in this region with what they carry and know.
    /// `body` comes from [`Self::arrival`] or a save.
    pub(crate) fn admit(
        &mut self,
        slot: usize,
        body: Body,
        crafter: Crafter,
    ) -> Result<(), &'static str> {
        let actors = self.state.actors.len();
        if slot >= actors
            || !self.terrain.valid(body)
            || !self.valid_crafter(slot, &crafter, &self.state)
        {
            return Err("Invalid actor");
        }
        self.state.actors[slot] = body;
        self.state.crafters[slot] = crafter;
        Ok(())
    }

    /// End the Training Spirit encounter of the actor in `slot`, if any.
    pub(crate) fn end_encounter(&mut self, slot: usize) {
        if let Some(crafter) = self.state.crafters.get_mut(slot) {
            crafter.exit_encounter();
        }
    }

    /// Take an actor out of this region. Their slot parks at the spawn with
    /// nothing in hand, no resident keeps waiting on them, and any Training
    /// Spirit encounter ends here.
    pub(crate) fn depart(&mut self, slot: usize) -> (Body, Crafter) {
        let body = std::mem::replace(&mut self.state.actors[slot], self.spawn);
        let mut crafter = std::mem::take(&mut self.state.crafters[slot]);
        crafter.exit_encounter();
        let residents = self.state.residents.iter_mut();
        for (resident, encoded) in residents.zip(&mut self.encoded.routines) {
            if resident.routine.responding_to == Some(slot) {
                resident.routine.responding_to = None;
                encoded.clear();
            }
        }
        (body, crafter)
    }

    /// The saved body and crafter of an actor standing here.
    pub(crate) fn occupant(&self, slot: usize) -> (Body, &Crafter) {
        (self.state.actors[slot], &self.state.crafters[slot])
    }
}
