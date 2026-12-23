//! Village stock belongs to the region. A maker can finish at most one
//! piece per decision tick, so a lot and tick identify a specific item.
use crate::{
    Crafter, DAY_SECONDS, Item, ItemKind, LotId, Maker, NpcId, Resident, Skill, TICKS_PER_SECOND,
};
use serde::{Deserialize, Serialize};

/// Pots and blades each have their own slots, so one trade cannot crowd out
/// the other.
pub const SLOTS_PER_KIND: usize = 8;
pub const MARKET_CAPACITY: usize = 2 * SLOTS_PER_KIND;
/// A full stall replaces a piece only after this many days unsold.
pub const SHELF_LIFE_DAYS: u64 = 14;
const SHELF_LIFE_TICKS: u64 = SHELF_LIFE_DAYS * DAY_SECONDS * TICKS_PER_SECOND as u64;

/// What a trade brings to the stall.
fn ware(trade: Skill) -> Option<ItemKind> {
    match trade {
        Skill::Smithing => Some(ItemKind::Blade),
        Skill::Pottery => Some(ItemKind::Pot),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListingId {
    pub maker: LotId,
    pub tick: u64,
}

impl ListingId {
    pub fn of(item: Item) -> Option<Self> {
        let stamp = item.provenance?;
        let Maker::Resident(maker) = stamp.maker_id else {
            return None;
        };
        Some(Self {
            maker,
            tick: stamp.tick_crafted,
        })
    }
}

/// Only live inventories and stock own pieces. Sale and gift memories can
/// refer to the same piece any number of times.
pub(crate) fn unique_ownership<'a>(
    crafters: impl IntoIterator<Item = &'a Crafter>,
    stalls: impl IntoIterator<Item = &'a Market>,
) -> bool {
    let carried = crafters.into_iter().flat_map(|c| c.inventory().items());
    let listed = stalls.into_iter().flat_map(Market::items);
    let mut seen = std::collections::HashSet::new();
    carried
        .chain(listed)
        .copied()
        .filter_map(ListingId::of)
        .all(|id| seen.insert(id))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Market(Vec<Item>);

impl Market {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn items(&self) -> &[Item] {
        &self.0
    }

    pub fn position(&self, id: ListingId) -> Option<usize> {
        self.0
            .iter()
            .position(|&item| ListingId::of(item) == Some(id))
    }

    pub fn take(&mut self, id: ListingId) -> Option<Item> {
        self.position(id).map(|index| self.0.remove(index))
    }

    fn count(&self, kind: ItemKind) -> usize {
        self.0.iter().filter(|item| item.kind == kind).count()
    }

    /// Whether a piece finished now would be displayed: its kind has a free
    /// slot, or its oldest listing is past its shelf life. A resident whose
    /// trade has no stall goods is never held back.
    pub fn has_room(&self, trade: Skill, tick: u64) -> bool {
        let Some(kind) = ware(trade) else {
            return true;
        };
        // Oldest first, so the first of a kind is the oldest of that kind.
        let oldest = self.0.iter().find(|item| item.kind == kind);
        self.count(kind) < SLOTS_PER_KIND
            || oldest
                .and_then(|&item| ListingId::of(item))
                .is_some_and(|id| tick.saturating_sub(id.tick) >= SHELF_LIFE_TICKS)
    }

    /// Display a finished piece. When its kind is full it takes the place of
    /// the oldest one, which the caller has checked with [`Self::has_room`].
    pub fn stock(&mut self, resident: &Resident, trade: Skill, tick: u64) {
        debug_assert!(self.has_room(trade, tick));
        let NpcId::Resident(lot) = resident.profile.id else {
            return;
        };
        let Some(kind) = ware(trade) else {
            return;
        };
        let level = resident.skills().level(trade);
        let streak = resident
            .routine
            .goods_made
            .min(u32::from(crate::MAX_STREAK)) as u8;
        if self.count(kind) == SLOTS_PER_KIND
            && let Some(oldest) = self.0.iter().position(|item| item.kind == kind)
        {
            self.0.remove(oldest);
        }
        self.0.push(Item::crafted(
            kind,
            Maker::Resident(lot),
            tick,
            level,
            streak,
        ));
    }

    pub fn valid(&self, tick: u64, authentic: impl Fn(Item) -> bool) -> bool {
        let mut previous = 0;
        // Bound the list before the quadratic scan. Stalls saved with the older
        // limit of eight in total also satisfy the limit per kind.
        self.0.len() <= MARKET_CAPACITY
            && [ItemKind::Pot, ItemKind::Blade]
                .into_iter()
                .all(|kind| self.count(kind) <= SLOTS_PER_KIND)
            && self.0.iter().enumerate().all(|(i, &item)| {
                let Some(id) = ListingId::of(item) else {
                    return false;
                };
                let ordered = id.tick >= previous;
                previous = id.tick;
                ordered && self.position(id) == Some(i) && item.valid(0, tick) && authentic(item)
            })
    }
}
