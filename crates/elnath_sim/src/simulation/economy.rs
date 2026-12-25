//! Resident memories, gossip and order book commands.
use super::*;

impl Simulation {
    fn validate_memory_subject(&self, subject: MemorySubject) -> Result<(), &'static str> {
        match subject {
            MemorySubject::Actor(slot) if slot < self.state.actors.len() => Ok(()),
            MemorySubject::Resident(slot) if slot < self.state.residents.len() => Ok(()),
            _ => Err("Unknown memory subject"),
        }
    }

    fn validate_market_participant(
        &self,
        participant: MarketParticipant,
    ) -> Result<(), &'static str> {
        match participant {
            MarketParticipant::Actor(slot) if slot < self.state.actors.len() => Ok(()),
            MarketParticipant::Resident(slot) if slot < self.state.residents.len() => Ok(()),
            _ => Err("Unknown market participant"),
        }
    }

    /// Record a firsthand episodic memory for `resident_slot` at the current simulation tick.
    ///
    /// Headless library/test entry point: not yet wired through [`RegionIntent`], desktop
    /// UI, or zone network replication.
    pub fn record_npc_memory(
        &mut self,
        resident_slot: usize,
        subject: MemorySubject,
        event: MemoryEvent,
        sentiment_delta: i32,
    ) -> Result<bool, &'static str> {
        if resident_slot >= self.state.residents.len() {
            return Err("Unknown resident");
        }
        self.validate_memory_subject(subject)?;
        if !event.valid_for_world(self.state.actors.len()) {
            return Err("Invalid episodic memory event");
        }
        self.encoded.npc_memories.clear();
        self.state.npc_memories.record_firsthand(
            resident_slot,
            self.state.tick,
            subject,
            event,
            sentiment_delta,
        )
    }

    /// Run one deterministic resident-to-resident spatial gossip pass at the current tick.
    ///
    /// Headless library/test entry point (also triggered automatically by
    /// [`Simulation::step`] every [`GOSSIP_INTERVAL_TICKS`] when `npc_memories` is non-empty).
    pub fn propagate_npc_gossip(&mut self, hearing_radius_mm: i64) -> usize {
        self.encoded.npc_memories.clear();
        let State {
            tick,
            residents,
            npc_memories,
            ..
        } = &mut self.state;
        npc_memories.propagate_gossip_with(
            residents.len(),
            |slot| residents[slot].body.position,
            *tick,
            hearing_radius_mm,
        )
    }

    /// Configure the region order book's fee sink (basis points) and optional per-resident cap.
    ///
    /// Headless library/test entry point: lowering `resident_inventory_cap` below a
    /// resident's existing holdings never seizes or drops items; it only blocks new
    /// resident deposits and new resident buy orders until holdings fall below the cap.
    pub fn configure_order_book(&mut self, config: MarketConfig) -> Result<(), &'static str> {
        self.encoded.order_book.clear();
        self.state.order_book.set_config(config)
    }

    /// Credit integer coin units to a participant's order-book account.
    ///
    /// Headless library/test entry point: not yet wired through [`RegionIntent`],
    /// currency faucets, or zone network replication.
    pub fn deposit_market_coins(
        &mut self,
        participant: MarketParticipant,
        coins: u64,
    ) -> Result<(), &'static str> {
        self.validate_market_participant(participant)?;
        self.encoded.order_book.clear();
        self.state.order_book.deposit_coins(participant, coins)
    }

    /// Deposit an item into a participant's order-book account.
    ///
    /// Headless library/test entry point: does not pull from or mutate a player's
    /// [`Crafter`] inventory yet, and is not yet wired through [`RegionIntent`] or
    /// zone network replication.
    pub fn deposit_market_item(
        &mut self,
        participant: MarketParticipant,
        item: Item,
    ) -> Result<(), &'static str> {
        self.validate_market_participant(participant)?;
        if !item.valid(self.state.actors.len(), self.state.tick)
            || !self.off_market(item, &self.state)
        {
            return Err("Invalid market item");
        }
        if let Some(id) = ListingId::of(item)
            && (self
                .state
                .crafters
                .iter()
                .flat_map(|c| c.inventory().items())
                .copied()
                .chain(self.state.order_book.all_items())
                .any(|existing| ListingId::of(existing) == Some(id)))
        {
            return Err("Duplicate resident item");
        }
        self.encoded.order_book.clear();
        self.state.order_book.deposit_item(participant, item)
    }

    /// Execute an authoritative limit-order command at the current simulation tick.
    /// Any fill involving a resident also records a [`MemoryEvent::MarketTrade`] memory.
    ///
    /// Headless library/test entry point: trades settle inside the region [`OrderBook`]
    /// accounts and are not yet wired through [`RegionIntent`], [`Crafter`] inventories,
    /// desktop UI, or zone network replication.
    pub fn submit_order_book_command(
        &mut self,
        command: &OrderCommand,
    ) -> Result<OrderOutcome, &'static str> {
        let owner = match command {
            OrderCommand::PlaceBuy { owner, .. }
            | OrderCommand::PlaceSell { owner, .. }
            | OrderCommand::Cancel { owner, .. } => *owner,
        };
        self.validate_market_participant(owner)?;
        let tick = self.state.tick;
        // A fill may also leave its resident a memory.
        self.encoded.order_book.clear();
        self.encoded.npc_memories.clear();
        let outcome = self.state.order_book.execute(command, tick)?;
        if let OrderOutcome::Placed(ref receipt) = outcome {
            let as_subject = |who: MarketParticipant| match who {
                MarketParticipant::Actor(slot) => MemorySubject::Actor(slot),
                MarketParticipant::Resident(slot) => MemorySubject::Resident(slot),
            };
            for fill in &receipt.fills {
                let event = MemoryEvent::MarketTrade {
                    item_kind: fill.item_kind,
                    price_coins: fill.price_coins,
                    quantity: 1,
                };
                let sentiment = event.default_sentiment();
                if let MarketParticipant::Resident(slot) = fill.seller {
                    let _ = self.state.npc_memories.record_firsthand(
                        slot,
                        fill.tick,
                        as_subject(fill.buyer),
                        event,
                        sentiment,
                    );
                }
                if let MarketParticipant::Resident(slot) = fill.buyer {
                    let _ = self.state.npc_memories.record_firsthand(
                        slot,
                        fill.tick,
                        as_subject(fill.seller),
                        event,
                        sentiment,
                    );
                }
            }
        }
        Ok(outcome)
    }
}
