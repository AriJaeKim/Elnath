//! Village stock belongs to the region. A maker can finish at most one
//! piece per decision tick, so a lot and tick identify a specific item.
use crate::{Crafter, Item, ItemKind, LotId, Maker, NpcId, Resident, Skill};
use serde::{Deserialize, Serialize};

pub const MARKET_CAPACITY: usize = 8;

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

    /// Renew the oldest listing when full. Work still trains the resident
    /// even if yesterday's stock went unsold.
    pub fn stock(&mut self, resident: &Resident, trade: Skill, tick: u64) {
        let NpcId::Resident(lot) = resident.profile.id else {
            return;
        };
        let kind = match trade {
            Skill::Smithing => ItemKind::Blade,
            Skill::Pottery => ItemKind::Pot,
            _ => return,
        };
        let level = resident.skills().level(trade);
        let streak = resident
            .routine
            .goods_made
            .min(u32::from(crate::MAX_STREAK)) as u8;
        if self.0.len() == MARKET_CAPACITY {
            self.0.remove(0);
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
        self.0.len() <= MARKET_CAPACITY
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
