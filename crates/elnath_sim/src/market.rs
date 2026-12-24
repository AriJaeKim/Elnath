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
/// At most this many open slots of a kind wait for makers who have listed less.
/// The rest go to whoever finishes first, so makers who never work cannot
/// empty a stall.
const RESERVED_SLOTS: usize = SLOTS_PER_KIND / 2;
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

    /// Slots a piece finished now could take: the free ones, and those whose
    /// listing is past its shelf life. `None` for a trade without stall goods.
    fn open_slots(&self, trade: Skill, tick: u64) -> Option<usize> {
        let kind = ware(trade)?;
        let fresh = self.0.iter().filter(|item| item.kind == kind).filter(|i| {
            ListingId::of(**i).is_some_and(|id| tick.saturating_sub(id.tick) < SHELF_LIFE_TICKS)
        });
        Some(SLOTS_PER_KIND.saturating_sub(fresh.count()))
    }

    /// Whether a piece finished now could be displayed. A resident whose trade
    /// has no stall goods is never held back.
    pub fn has_room(&self, trade: Skill, tick: u64) -> bool {
        self.open_slots(trade, tick).is_none_or(|open| open > 0)
    }

    /// Whether a maker with `made` pieces behind them may display one now.
    /// `trade_output` is the lifetime output of everyone in the settlement who
    /// shares the trade. Each of them who has made less keeps one open slot
    /// waiting, up to [`RESERVED_SLOTS`]. The saved piece counts decide it, so
    /// it needs no state of its own.
    pub fn has_turn(
        &self,
        trade: Skill,
        tick: u64,
        made: u32,
        trade_output: impl Iterator<Item = u32>,
    ) -> bool {
        self.open_slots(trade, tick).is_none_or(|open| {
            let behind = trade_output.filter(|&other| other < made);
            open > behind.take(RESERVED_SLOTS).count()
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RegionId;

    const TRADE: Skill = Skill::Pottery;

    /// A stall of `fresh` pots made at the end of the shelf life and `stale`
    /// ones from the start, looked at when only the stale have outlived it.
    fn stall(stale: usize, fresh: usize) -> (Market, u64) {
        let region = RegionId {
            seed: 1,
            x: 0,
            z: 0,
        };
        let pot = |i: usize| {
            let maker = Maker::Resident(LotId {
                region,
                slot: i as u8,
            });
            let tick = if i < stale { 0 } else { SHELF_LIFE_TICKS };
            Item::crafted(ItemKind::Pot, maker, tick, 1, 1)
        };
        (
            Market((0..stale + fresh).map(pot).collect()),
            SHELF_LIFE_TICKS,
        )
    }

    #[test]
    fn open_slots_wait_for_makers_who_have_listed_less() {
        let turn = |(market, tick): &(Market, u64), made, all: &[u32]| {
            market.has_turn(TRADE, *tick, made, all.iter().copied())
        };
        // One slot, free or past its shelf life, goes to whoever made least.
        for stall in [stall(0, 7), stall(1, 7)] {
            assert!(turn(&stall, 2, &[2, 3, 3]));
            assert!(!turn(&stall, 3, &[2, 3, 3]));
            // Equals do not wait for each other, and nobody waits for more.
            assert!(turn(&stall, 3, &[3, 3, 9]));
        }
        // A second slot is enough for someone with one maker behind them.
        assert!(turn(&stall(0, 6), 3, &[2, 3, 3]));
        // A full, fresh stall takes nothing from anyone.
        assert!(!turn(&stall(0, 8), 0, &[0, 5]));
        // However many never work, half the slots stay in use.
        let idle = [0; 20];
        assert!(turn(&stall(0, 3), 50, &idle));
        assert!(!turn(&stall(0, 4), 50, &idle));
        // Blades have their own slots, and other trades no stall goods.
        let (market, tick) = stall(0, 8);
        assert!(market.has_turn(Skill::Smithing, tick, 0, [0].into_iter()));
        assert!(market.has_turn(Skill::Cooking, tick, 9, [0].into_iter()));
    }
}
