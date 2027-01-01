//! Checkpoint validation, atlas deltas and their wire encoding.
use super::*;
use serde::ser::{Error, SerializeSeq};

/// [`RegionDelta`] over [`Fragments`]. Field for field it encodes to the same bytes.
#[derive(Serialize)]
pub(crate) struct EncodedDelta<'a> {
    region_hash: &'a str,
    tick: u64,
    residents: EncodedResidents<'a>,
    events: &'a RawValue,
    #[serde(skip_serializing_if = "Option::is_none")]
    market: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    npc_memories: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    order_book: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    living: Option<&'a RawValue>,
}

/// Pair cached routines with live skills and bodies one resident at a time.
struct EncodedResidents<'a> {
    residents: &'a [Resident],
    fragments: &'a Fragments,
}

impl Serialize for EncodedResidents<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let routines = &self.fragments.routines;
        if self.residents.len() != routines.len() {
            return Err(S::Error::custom("resident and routine counts differ"));
        }
        let mut seq = serializer.serialize_seq(Some(self.residents.len()))?;
        for (resident, routine) in self.residents.iter().zip(routines) {
            seq.serialize_element(&EncodedResident {
                routine: routine.get(&resident.routine).map_err(S::Error::custom)?,
                skills: &resident.skills,
                body: &resident.body,
            })?;
        }
        seq.end()
    }
}

#[derive(Serialize)]
struct EncodedResident<'a> {
    routine: &'a RawValue,
    skills: &'a Skills,
    body: &'a Body,
}

/// A resident's saved state without the profile and lots the seed regenerates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResidentDelta<'a> {
    routine: Cow<'a, Routine>,
    skills: Skills,
    body: Body,
}

/// Borrowed reference or boxed owned value, keeping [`RegionDelta`] small even
/// when optional region subsystems are attached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefOrBox<'a, T> {
    Borrowed(&'a T),
    Owned(Box<T>),
}

impl<T> std::ops::Deref for RefOrBox<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            Self::Borrowed(v) => v,
            Self::Owned(v) => v,
        }
    }
}

impl<T: Clone> RefOrBox<'_, T> {
    fn into_owned(self) -> T {
        match self {
            Self::Borrowed(v) => v.clone(),
            Self::Owned(v) => *v,
        }
    }

    fn into_static(self) -> RefOrBox<'static, T> {
        match self {
            Self::Borrowed(v) => RefOrBox::Owned(Box::new(v.clone())),
            Self::Owned(v) => RefOrBox::Owned(v),
        }
    }
}

impl<T: Serialize> Serialize for RefOrBox<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for RefOrBox<'_, T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(|v| Self::Owned(Box::new(v)))
    }
}

fn living_empty(living: &Option<RefOrBox<'_, LivingRegion>>) -> bool {
    living.as_deref().is_none_or(|l| !l.is_populated())
}

/// Everything one region holds that its seed does not: its last simulated
/// tick, each resident's routine, skills and body, and the settlement's
/// events. No terrain, profile or lot is in here, only the digest of the
/// bundle this state was simulated on. It borrows from a loaded region and
/// owns what a save or an unloaded region holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegionDelta<'a> {
    pub region_hash: Cow<'a, str>,
    pub tick: u64,
    residents: Vec<ResidentDelta<'a>>,
    events: Cow<'a, LocalEvents>,
    #[serde(default, skip_serializing_if = "Market::is_empty")]
    pub(crate) market: Cow<'a, Market>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) npc_memories: Option<RefOrBox<'a, ResidentMemoryBank>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) order_book: Option<RefOrBox<'a, OrderBook>>,
    #[serde(default, skip_serializing_if = "living_empty")]
    pub(crate) living: Option<RefOrBox<'a, LivingRegion>>,
}

impl RegionDelta<'_> {
    /// Both delta encoders omit empty banks and books. Accepting either as
    /// present would leave the restored atlas hash covering bytes lost on load.
    pub fn has_empty_bank_or_book(&self) -> bool {
        self.npc_memories
            .as_deref()
            .is_some_and(ResidentMemoryBank::is_empty)
            || self.order_book.as_deref().is_some_and(OrderBook::is_empty)
    }

    /// Whether living state is populated and carries the revision of the atlas
    /// around it. Loading would rewrite any other, under a stale digest.
    pub fn living_matches(&self, rev: u8) -> bool {
        let living = self.living.as_deref();
        living.is_none_or(|living| rev != 0 && living.rev == rev && living.is_populated())
    }

    /// See [`Routine::clamp_supplies`]. Returns whether any store shrank.
    pub fn clamp_supplies(&mut self) -> bool {
        self.residents.iter_mut().fold(false, |any, resident| {
            let over = resident.routine.supplies > MAX_RESIDENT_SUPPLIES;
            any | (over && resident.routine.to_mut().clamp_supplies())
        })
    }

    /// Deterministically trim legacy pre-cap `people` maps above
    /// [`crate::routine::MAX_KNOWN_PLAYERS`], validating all entries first so malformed
    /// excess entries are rejected instead of silently evicted.
    pub fn trim_known_players(&mut self, actors: usize, day: u64) -> Result<bool, &'static str> {
        let mut trimmed = false;
        let tick = self.tick;
        for resident in &mut self.residents {
            if resident.routine.people.len() > crate::routine::MAX_KNOWN_PLAYERS {
                if !resident.routine.people_entries_valid(actors, tick, day)
                    || !resident
                        .routine
                        .responding_to
                        .is_none_or(|i| resident.routine.has_met(i))
                {
                    return Err("Invalid checkpoint population");
                }
                trimmed |= resident.routine.to_mut().trim_known_players();
            }
        }
        Ok(trimmed)
    }

    #[cfg(test)]
    pub fn supplies_mut(&mut self) -> impl Iterator<Item = &mut u16> {
        let residents = self.residents.iter_mut();
        residents.map(|resident| &mut resident.routine.to_mut().supplies)
    }

    pub fn into_owned(self) -> RegionDelta<'static> {
        let residents = self.residents.into_iter().map(|resident| ResidentDelta {
            routine: Cow::Owned(resident.routine.into_owned()),
            skills: resident.skills,
            body: resident.body,
        });
        RegionDelta {
            region_hash: Cow::Owned(self.region_hash.into_owned()),
            tick: self.tick,
            residents: residents.collect(),
            events: Cow::Owned(self.events.into_owned()),
            market: Cow::Owned(self.market.into_owned()),
            npc_memories: self.npc_memories.map(RefOrBox::into_static),
            order_book: self.order_book.map(RefOrBox::into_static),
            living: self.living.map(RefOrBox::into_static),
        }
    }
}

impl Simulation {
    pub fn digest(&self) -> serde_json::Result<String> {
        digest(&self.state)
    }

    /// A local checkpoint. The original verified region supplies the static collision scene.
    pub fn save(&self) -> serde_json::Result<Vec<u8>> {
        seal(&self.state, 0).and_then(|(_, bytes)| crate::checked_save(bytes))
    }

    pub fn restore(bundle: &WorldBundle, bytes: &[u8]) -> Result<Self, &'static str> {
        let (hash, state): (String, State) = crate::decode_save(bytes, "Invalid checkpoint")?;
        if state.schema != CHECKPOINT_SCHEMA {
            return Err("Unsupported checkpoint schema");
        }
        if state.region_hash != bundle.blake3 || digest(&state).ok() != Some(hash) {
            return Err("Checkpoint digest mismatch");
        }
        if state.rules_digest != elnath_core::builtin_rules_digest() {
            return Err("Rules digest mismatch");
        }
        Self::new(bundle, state.actors.len())?.adopt(state)
    }

    /// A local stamp must match a real workshop and its saved production.
    /// Travelling items retain their original lot without loading remote terrain.
    fn authentic(&self, item: Item, residents: &[Resident]) -> bool {
        let Some(id) = ListingId::of(item) else {
            return true;
        };
        if id.maker.region != self.region {
            return id.maker.region.seed == self.region.seed;
        }
        let Some(slot) = self.slot(NpcId::Resident(id.maker)) else {
            return false;
        };
        let trade = self.places[slot].trade;
        let maker = &residents[slot];
        let stamp = item.provenance.expect("resident listing");
        item.kind
            .recipe()
            .is_some_and(|recipe| recipe.skill == trade)
            && maker.routine.goods_made >= u32::from(stamp.streak)
            && maker.skills.level(trade) >= stamp.skill_level
    }

    fn valid_memories(&self, resident: &Resident, state: &State) -> bool {
        let routine = &resident.routine;
        let heard = routine.heard.iter().map(|news| &news.episode);
        routine.episodes.iter().chain(heard).all(|episode| {
            let item = match episode.event {
                Event::SoldAtMarket { item, .. } => {
                    let Some(id) = ListingId::of(item) else {
                        return false;
                    };
                    if NpcId::Resident(id.maker) != resident.profile.id {
                        return false;
                    }
                    item
                }
                Event::ReceivedGift { item, .. } | Event::FilledCommission { item, .. } => item,
                _ => return true,
            };
            self.off_market(item, state)
        })
    }

    pub(super) fn off_market(&self, item: Item, state: &State) -> bool {
        self.authentic(item, &state.residents)
            && ListingId::of(item).is_none_or(|id| state.market.position(id).is_none())
    }

    /// `slot` is the actor who owns this crafter. Nothing starts a mastery
    /// session, melee input buffer, or fighter flinch at living revision 0, so
    /// any saved there is forged.
    pub(super) fn valid_crafter(&self, slot: usize, crafter: &Crafter, state: &State) -> bool {
        crafter.valid(slot, state.actors.len(), state.tick)
            && (state.living.rev != 0
                || (crafter.craft_session().is_none()
                    && crafter.fighter().buffered_action.is_none()
                    && crafter.fighter().flinch_ticks == 0))
            && crafter
                .inventory()
                .items()
                .iter()
                .all(|&item| self.off_market(item, state))
            && crafter.fighter().training_spirit.is_none_or(|spirit| {
                [spirit.marker, spirit.entrance, spirit.body]
                    .into_iter()
                    .all(|body| self.terrain.valid(body))
            })
            && crafter.fighter().buffered_action.is_none_or(|buffered| {
                let target = match buffered.kind {
                    crate::fighter::BufferedMeleeKind::Skill { target, .. }
                    | crate::fighter::BufferedMeleeKind::Technique { target, .. } => target,
                    crate::fighter::BufferedMeleeKind::Dodge { .. } => None,
                };
                target.is_none_or(|t| match t {
                    Target::Actor(other) => other < state.actors.len(),
                    Target::Resident(res) => res < state.residents.len(),
                })
            })
    }

    /// Replace a fresh simulation's state with a saved one that fits it. Stores
    /// saved before [`MAX_RESIDENT_SUPPLIES`] existed are cut down to it, and
    /// legacy saves with more than [`crate::routine::MAX_KNOWN_PLAYERS`] relationships
    /// are deterministically trimmed after validating every entry.
    /// Dodges and strikes saved under older tick counts are brought to the
    /// current ones.
    fn adopt(mut self, mut state: State) -> Result<Self, &'static str> {
        let sim = &mut self;
        for crafter in &mut state.crafters {
            crafter.upgrade_legacy_combat();
        }
        let (actors, population) = (state.actors.len(), state.residents.len());
        let second = state.tick / u64::from(TICKS_PER_SECOND);
        if state.clock != WorldClock::at(sim.region.seed, state.tick) {
            return Err("Invalid checkpoint population");
        }
        for resident in &mut state.residents {
            if resident.routine.people.len() > crate::routine::MAX_KNOWN_PLAYERS {
                if !resident
                    .routine
                    .people_entries_valid(actors, state.tick, state.clock.day)
                    || !resident
                        .routine
                        .responding_to
                        .is_none_or(|i| resident.routine.has_met(i))
                {
                    return Err("Invalid checkpoint population");
                }
                resident.routine.trim_known_players();
            }
        }
        if !state.events.valid(&state.clock, second)
            || population != sim.slots.len()
            || !state.market.valid(state.tick, |item| {
                ListingId::of(item).is_some_and(|id| id.maker.region == sim.region)
                    && sim.authentic(item, &state.residents)
            })
            || state.crafters.len() != actors
            || !crate::market::unique_ownership(
                &state.crafters,
                [&state.market],
                [&state.order_book],
            )
            || !state
                .npc_memories
                .valid_for_world(actors, population, state.tick)
            || !state
                .order_book
                .valid_for_world(actors, population, state.tick)
            || !state.living.valid(actors, state.tick, state.clock.day)
            || state
                .living
                .civics
                .notices
                .cards()
                .iter()
                .any(|card| card.region_id != sim.region)
            || state
                .order_book
                .all_items()
                .any(|item| !sim.off_market(item, &state))
            || state
                .crafters
                .iter()
                .enumerate()
                .any(|(slot, crafter)| !sim.valid_crafter(slot, crafter, &state))
            || state
                .residents
                .iter()
                .zip(&sim.state.residents)
                .enumerate()
                .any(|(slot, (saved, initial))| {
                    saved.profile != initial.profile
                        || saved.home != initial.home
                        || saved.workplace != initial.workplace
                        || saved.routine.neighbours.contains_key(&slot)
                        // Nobody hears their own story, or anything from themselves.
                        || saved
                            .routine
                            .heard
                            .iter()
                            .any(|heard| heard.teller == slot || heard.witness == slot)
                        || !saved
                            .routine
                            .valid(actors, population, state.tick, state.clock.day)
                        || !sim.valid_memories(saved, &state)
                        || !saved.skills.valid()
                        || !sim.terrain.valid(saved.body)
                })
            || state.actors.iter().any(|&body| !sim.terrain.valid(body))
        {
            return Err("Invalid checkpoint population");
        }
        for resident in &mut state.residents {
            resident.routine.clamp_supplies();
        }
        sim.encoded = Fragments::new(population);
        sim.state = state;
        Ok(self)
    }

    /// What the seed cannot regenerate. Actors are saved by the atlas.
    pub(crate) fn delta(&self) -> RegionDelta<'_> {
        let residents = self.state.residents.iter().map(|resident| ResidentDelta {
            routine: Cow::Borrowed(&resident.routine),
            skills: resident.skills,
            body: resident.body,
        });
        RegionDelta {
            region_hash: Cow::Borrowed(&self.state.region_hash),
            tick: self.state.tick,
            residents: residents.collect(),
            events: Cow::Borrowed(&self.state.events),
            market: Cow::Borrowed(&self.state.market),
            npc_memories: (!self.state.npc_memories.is_empty())
                .then_some(RefOrBox::Borrowed(&self.state.npc_memories)),
            order_book: (!self.state.order_book.is_empty())
                .then_some(RefOrBox::Borrowed(&self.state.order_book)),
            living: self
                .state
                .living
                .is_populated()
                .then_some(RefOrBox::Borrowed(&self.state.living)),
        }
    }

    /// [`Self::delta`] with the JSON of whatever has not changed since last time.
    pub(crate) fn encoded_delta(&self) -> serde_json::Result<EncodedDelta<'_>> {
        let (state, encoded) = (&self.state, &self.encoded);
        Ok(EncodedDelta {
            region_hash: &state.region_hash,
            tick: state.tick,
            residents: EncodedResidents {
                residents: &state.residents,
                fragments: encoded,
            },
            events: encoded.events.get(&state.events)?,
            market: (!state.market.is_empty())
                .then(|| encoded.market.get(&state.market))
                .transpose()?,
            npc_memories: (!state.npc_memories.is_empty())
                .then(|| encoded.npc_memories.get(&state.npc_memories))
                .transpose()?,
            order_book: (!state.order_book.is_empty())
                .then(|| encoded.order_book.get(&state.order_book))
                .transpose()?,
            living: state
                .living
                .is_populated()
                .then(|| encoded.living.get(&state.living))
                .transpose()?,
        })
    }

    /// Rebuild a region from its regenerated bundle and saved delta, with every
    /// actor parked. Rejects whatever `restore` would reject.
    pub(crate) fn rebuild(
        bundle: &VerifiedBundle,
        actors: usize,
        delta: RegionDelta<'_>,
    ) -> Result<Self, &'static str> {
        let sim = Self::from_verified(bundle, actors)?;
        // A changed generator must not put saved residents on different ground.
        if delta.region_hash != bundle.blake3 {
            return Err("Region differs from the one saved");
        }
        if delta.residents.len() != sim.state.residents.len() {
            return Err("Invalid checkpoint population");
        }
        let residents = sim.state.residents.iter().zip(delta.residents);
        let residents = residents.map(|(initial, saved)| Resident {
            routine: saved.routine.into_owned(),
            skills: saved.skills,
            body: saved.body,
            profile: initial.profile.clone(),
            home: initial.home,
            workplace: initial.workplace,
        });
        let state = State {
            schema: CHECKPOINT_SCHEMA,
            region_hash: delta.region_hash.into_owned(),
            tick: delta.tick,
            clock: WorldClock::at(sim.region.seed, delta.tick),
            actors: sim.state.actors.clone(),
            crafters: sim.state.crafters.clone(),
            residents: residents.collect(),
            events: delta.events.into_owned(),
            market: delta.market.into_owned(),
            npc_memories: delta
                .npc_memories
                .map(RefOrBox::into_owned)
                .unwrap_or_default(),
            order_book: delta
                .order_book
                .map(RefOrBox::into_owned)
                .unwrap_or_default(),
            living: delta.living.map(RefOrBox::into_owned).unwrap_or_default(),
            rules_digest: elnath_core::builtin_rules_digest(),
        };
        sim.adopt(state)
    }
}

#[test]
fn empty_residents_encode_as_an_array_and_reject_extra_fragments() {
    let encode = |fragments: &Fragments| {
        serde_json::to_string(&EncodedResidents {
            residents: &[],
            fragments,
        })
    };
    assert_eq!(encode(&Fragments::new(0)).unwrap(), "[]");
    assert!(encode(&Fragments::new(1)).is_err());
}
