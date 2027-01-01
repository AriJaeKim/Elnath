//! Village stock belongs to the region. A maker can finish at most one
//! piece per decision tick, so a lot and tick identify a specific item.
//!
//! This module also provides [`OrderBook`], an authoritative, fixed-tick
//! limit-order market board with price-time priority, integer coin units,
//! double-entry escrow & settlement invariants, configurable basis-point fee
//! sink, and a per-resident inventory cap hook.
use crate::{
    Crafter, DAY_SECONDS, Item, ItemKind, LotId, Maker, NpcId, Resident, Skill, TICKS_PER_SECOND,
    digest, seal,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error as DeError};
use std::{
    borrow::Cow,
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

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

/// Only live inventories, village stalls, and order books own resident-stamped pieces.
/// Sale and gift memories can refer to the same piece any number of times.
pub(crate) fn unique_ownership<'a>(
    crafters: impl IntoIterator<Item = &'a Crafter>,
    stalls: impl IntoIterator<Item = &'a Market>,
    books: impl IntoIterator<Item = &'a OrderBook>,
) -> bool {
    let carried = crafters
        .into_iter()
        .flat_map(|c| c.inventory().items())
        .copied();
    let listed = stalls.into_iter().flat_map(Market::items).copied();
    let booked = books.into_iter().flat_map(OrderBook::all_items);
    let mut seen = std::collections::HashSet::new();
    carried
        .chain(listed)
        .chain(booked)
        .filter_map(ListingId::of)
        .all(|id| seen.insert(id))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Market(Vec<Item>);

#[derive(Default)]
struct LowestOutputs {
    values: [u64; RESERVED_SLOTS],
    count: usize,
}

impl LowestOutputs {
    fn collect(outputs: impl Iterator<Item = u32>) -> Self {
        let mut lowest = Self::default();
        for made in outputs.map(u64::from) {
            if lowest.count == RESERVED_SLOTS && made >= lowest.values[RESERVED_SLOTS - 1] {
                continue;
            }
            lowest.count = (lowest.count + 1).min(RESERVED_SLOTS);
            let mut i = lowest.count - 1;
            while i > 0 && lowest.values[i - 1] > made {
                lowest.values[i] = lowest.values[i - 1];
                i -= 1;
            }
            lowest.values[i] = made;
        }
        lowest
    }

    fn stocked(&mut self, previous: u32) {
        // Increment the last equal value to keep the integer counts sorted.
        // An omitted tie could change rank four, but stocking consumes a slot:
        // only the first k-1 ranks can be queried again this round.
        let i = self.values[..self.count]
            .iter()
            .rposition(|&value| value == u64::from(previous))
            .expect("an admitted maker is in the retained ranks");
        self.values[i] += 1;
    }
}

/// Borrow the stall for one ordered pass through the residents. No sales or
/// expirations can open another slot until the next decision round.
pub(crate) struct WorkshopRound<'a> {
    market: &'a mut Market,
    smiths: Option<LowestOutputs>,
    potters: Option<LowestOutputs>,
}

#[cfg(test)]
thread_local! {
    pub(crate) static SCAN_MAKERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Market {
    pub fn workshop_round(&mut self) -> WorkshopRound<'_> {
        WorkshopRound {
            market: self,
            smiths: None,
            potters: None,
        }
    }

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
}

impl WorkshopRound<'_> {
    fn ranking(&mut self, trade: Skill) -> &mut Option<LowestOutputs> {
        match trade {
            Skill::Smithing => &mut self.smiths,
            Skill::Pottery => &mut self.potters,
            _ => unreachable!("only stall trades have slots"),
        }
    }

    /// With k reserved slots open, fewer than k peers must have made less.
    /// Ties at rank k are decided in resident order.
    pub fn has_turn(
        &mut self,
        trade: Skill,
        tick: u64,
        made: u32,
        trade_output: impl Iterator<Item = u32>,
    ) -> bool {
        let Some(open) = self.market.open_slots(trade, tick) else {
            return true;
        };
        #[cfg(test)]
        if SCAN_MAKERS.get() {
            let behind = trade_output.filter(|&other| other < made);
            return open > behind.take(RESERVED_SLOTS).count();
        }
        if open == 0 || open > RESERVED_SLOTS {
            return open > 0;
        }
        let lowest = self
            .ranking(trade)
            .get_or_insert_with(|| LowestOutputs::collect(trade_output));
        lowest.count < open || u64::from(made) <= lowest.values[open - 1]
    }

    /// Display a finished piece. When its kind is full it takes the place of
    /// the oldest one, which the caller has checked with [`Self::has_turn`].
    pub fn stock(&mut self, resident: &Resident, trade: Skill, tick: u64, previous: u32) {
        debug_assert!(self.market.has_room(trade, tick));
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
        if self.market.count(kind) == SLOTS_PER_KIND
            && let Some(oldest) = self.market.0.iter().position(|item| item.kind == kind)
        {
            self.market.0.remove(oldest);
        }
        self.market.0.push(Item::crafted(
            kind,
            Maker::Resident(lot),
            tick,
            level,
            streak,
        ));
        if let Some(lowest) = self.ranking(trade) {
            lowest.stocked(previous);
        }
    }
}

impl Market {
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

/// Schema version for standalone [`OrderBook`] snapshots.
pub const ORDER_BOOK_SCHEMA: u32 = 1;
/// Basis-point denominator for market fees (10,000 = 100%).
pub const MARKET_FEE_BPS_SCALE: u128 = 10_000;
/// Default market fee sink in basis points (250 = 2.5%).
pub const DEFAULT_MARKET_FEE_BPS: u16 = 250;
/// Hard ceiling on configurable market fees in basis points (5,000 = 50%).
pub const MAX_MARKET_FEE_BPS: u16 = 5_000;
/// Maximum item quantity in a single limit order.
pub const MAX_ORDER_QUANTITY: u32 = 64;
/// Maximum simultaneous open resting orders in one order book.
pub const MAX_OPEN_ORDERS: usize = 4_096;

/// Monotonically assigned, never-reused limit order identifier (starts at 1).
pub type OrderId = u64;

/// A market participant: either a player actor slot or a settlement resident slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MarketParticipant {
    Actor(usize),
    Resident(usize),
}

/// Limit order side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum OrderSide {
    Buy,
    Sell,
}

/// Configurable economy hooks for [`OrderBook`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketConfig {
    /// Transaction fee sink in basis points (`0..=MAX_MARKET_FEE_BPS`).
    pub fee_bps: u16,
    /// Optional per-resident inventory cap hook (`None` = uncapped).
    /// When set, resident deposits and new resident buy orders are rejected if
    /// `held_items + escrowed_sell_items + open_buy_qty + added_qty > cap`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resident_inventory_cap: Option<usize>,
}

impl Default for MarketConfig {
    fn default() -> Self {
        Self {
            fee_bps: DEFAULT_MARKET_FEE_BPS,
            resident_inventory_cap: None,
        }
    }
}

impl MarketConfig {
    pub const fn valid(self) -> bool {
        self.fee_bps <= MAX_MARKET_FEE_BPS
    }
}

/// Double-entry account balance and held items for one participant.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketAccount {
    /// Available integer coin units not locked in open buy orders.
    pub coins: u64,
    /// Integer coin units currently escrowed across this participant's open buy orders.
    pub escrowed_coins: u64,
    /// Available items held in this participant's market account (not escrowed in sell orders).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<Item>,
}

/// An open resting limit order on the book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitOrder {
    pub id: OrderId,
    pub owner: MarketParticipant,
    pub side: OrderSide,
    pub item_kind: ItemKind,
    /// Limit price per unit in integer coin units (`>= 1`).
    pub limit_price: u64,
    pub original_qty: u32,
    pub remaining_qty: u32,
    pub created_tick: u64,
    /// Coins locked by this resting buy order (`limit_price * remaining_qty`; `0` for sells).
    pub escrowed_coins: u64,
    /// Items locked by this resting sell order (`len == remaining_qty`; empty for buys).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub escrowed_items: Vec<Item>,
}

impl LimitOrder {
    /// Resting orders share the stall shelf life without adding a wire field.
    pub fn expires_at(&self) -> u64 {
        self.created_tick.saturating_add(SHELF_LIFE_TICKS)
    }

    pub fn valid(&self) -> bool {
        if self.id == 0
            || self.limit_price == 0
            || self.original_qty == 0
            || self.original_qty > MAX_ORDER_QUANTITY
            || self.remaining_qty == 0
            || self.remaining_qty > self.original_qty
        {
            return false;
        }
        match self.side {
            OrderSide::Buy => {
                let expected = self.limit_price.checked_mul(u64::from(self.remaining_qty));
                expected == Some(self.escrowed_coins) && self.escrowed_items.is_empty()
            }
            OrderSide::Sell => {
                self.escrowed_coins == 0
                    && self.escrowed_items.len() == self.remaining_qty as usize
                    && self
                        .escrowed_items
                        .iter()
                        .all(|item| item.kind == self.item_kind)
            }
        }
    }
}

/// One settled item fill between a buyer and seller at integer coin precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TradeFill {
    pub buy_order_id: OrderId,
    pub sell_order_id: OrderId,
    pub buyer: MarketParticipant,
    pub seller: MarketParticipant,
    pub item_kind: ItemKind,
    pub item: Item,
    /// Execution price per unit (resting order's limit price) in integer coins.
    pub price_coins: u64,
    /// This item's share of the fee for the matched order pair.
    pub fee_coins: u64,
    pub tick: u64,
}

/// Authoritative order-book command submitted on a fixed simulation tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderCommand {
    PlaceBuy {
        owner: MarketParticipant,
        item_kind: ItemKind,
        limit_price: u64,
        quantity: u32,
    },
    PlaceSell {
        owner: MarketParticipant,
        item_kind: ItemKind,
        limit_price: u64,
        item_indices: Vec<usize>,
    },
    Cancel {
        owner: MarketParticipant,
        order_id: OrderId,
    },
}

/// Result of placing a buy or sell limit order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderReceipt {
    pub order_id: OrderId,
    pub resting: bool,
    pub filled_qty: u32,
    pub remaining_qty: u32,
    pub fills: Vec<TradeFill>,
}

/// Result of executing an [`OrderCommand`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderOutcome {
    Placed(OrderReceipt),
    Cancelled {
        order_id: OrderId,
        refunded_coins: u64,
        refunded_items: usize,
    },
}

/// Aggregate conservation snapshot across all participants, open orders, and the fee sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketLedgerTotals {
    pub available_coins: u128,
    pub account_escrowed_coins: u128,
    pub order_escrowed_coins: u128,
    pub fee_sink_coins: u128,
    pub total_coins: u128,
    pub held_items: usize,
    pub escrowed_items: usize,
    pub total_items: usize,
}

/// Round once on the gross coins exchanged by one matched order pair.
/// Rates below 100% leave the seller at least one coin on positive fills.
pub const fn fee_for_price(gross: u64, fee_bps: u16) -> u64 {
    if fee_bps as u128 >= MARKET_FEE_BPS_SCALE {
        return gross;
    }
    let fee = ((gross as u128) * (fee_bps as u128)).div_ceil(MARKET_FEE_BPS_SCALE);
    if fee >= gross as u128 {
        gross.saturating_sub(1)
    } else {
        fee as u64
    }
}

// Both sides are bounded by the validated bid escrow.
fn fill_amounts(price: u64, quantity: u32, fee_bps: u16) -> (u64, u64) {
    let gross = price * u64::from(quantity);
    (gross, fee_for_price(gross, fee_bps))
}

// Receipts are per item. Assign any indivisible coins in item order.
fn fee_shares(fee: u64, quantity: u32) -> impl Iterator<Item = u64> {
    let count = u64::from(quantity);
    let (base, extra) = (fee / count, fee % count);
    (0..count).map(move |i| base + u64::from(i < extra))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountEntry {
    participant: MarketParticipant,
    account: MarketAccount,
}

#[derive(Serialize)]
struct OrderBookWireRef<'a> {
    config: MarketConfig,
    next_order_id: OrderId,
    fee_sink_coins: u64,
    accounts: Vec<AccountEntryRef<'a>>,
    orders: &'a BTreeMap<OrderId, LimitOrder>,
}

#[derive(Serialize)]
struct AccountEntryRef<'a> {
    participant: MarketParticipant,
    account: &'a MarketAccount,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderBookWireOwned {
    config: MarketConfig,
    next_order_id: OrderId,
    fee_sink_coins: u64,
    accounts: Vec<AccountEntry>,
    orders: BTreeMap<OrderId, LimitOrder>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderBookSnapshot<'a> {
    schema: u32,
    book: Cow<'a, OrderBook>,
}

type BidKey = (Reverse<u64>, u64, OrderId);
type AskKey = (u64, u64, OrderId);

/// Drop the slots named by `ascending` (sorted and distinct) in one pass,
/// keeping the other items in order.
fn compact_items(items: &mut Vec<Item>, ascending: &[usize]) {
    let (mut index, mut next) = (0, 0);
    items.retain(|_| {
        let sold = ascending.get(next) == Some(&index);
        next += usize::from(sold);
        index += 1;
        !sold
    });
}

/// Authoritative, deterministic, fixed-tick limit-order market board with
/// price-time priority, integer coin units, and double-entry escrow accounting.
#[derive(Clone, Debug)]
pub struct OrderBook {
    config: MarketConfig,
    next_order_id: OrderId,
    fee_sink_coins: u64,
    accounts: BTreeMap<MarketParticipant, MarketAccount>,
    orders: BTreeMap<OrderId, LimitOrder>,
    /// Price-time index of resting bids per item kind (rebuilt on restore).
    bids: BTreeMap<ItemKind, BTreeSet<BidKey>>,
    /// Price-time index of resting asks per item kind (rebuilt on restore).
    asks: BTreeMap<ItemKind, BTreeSet<AskKey>>,
    /// Reusable scratch buffer of matched resting order IDs (zero alloc once warm).
    match_scratch: Vec<OrderId>,
}

impl Default for OrderBook {
    fn default() -> Self {
        Self::new(MarketConfig::default()).expect("default market config is valid")
    }
}

impl PartialEq for OrderBook {
    fn eq(&self, other: &Self) -> bool {
        self.config == other.config
            && self.next_order_id == other.next_order_id
            && self.fee_sink_coins == other.fee_sink_coins
            && self.accounts == other.accounts
            && self.orders == other.orders
    }
}

impl Eq for OrderBook {}

impl Serialize for OrderBook {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let accounts = self
            .accounts
            .iter()
            .map(|(&participant, account)| AccountEntryRef {
                participant,
                account,
            })
            .collect();
        let wire = OrderBookWireRef {
            config: self.config,
            next_order_id: self.next_order_id,
            fee_sink_coins: self.fee_sink_coins,
            accounts,
            orders: &self.orders,
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for OrderBook {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = OrderBookWireOwned::deserialize(deserializer)?;
        let mut accounts = BTreeMap::new();
        let mut prev: Option<MarketParticipant> = None;
        for entry in wire.accounts {
            if prev.is_some_and(|p| p >= entry.participant) {
                return Err(DeError::custom(
                    "Market accounts must be strictly ordered and unique",
                ));
            }
            prev = Some(entry.participant);
            accounts.insert(entry.participant, entry.account);
        }
        let mut book = Self {
            config: wire.config,
            next_order_id: wire.next_order_id,
            fee_sink_coins: wire.fee_sink_coins,
            accounts,
            orders: wire.orders,
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            match_scratch: Vec::new(),
        };
        book.rebuild_indices();
        if let Err(err) = book.check_invariants() {
            return Err(DeError::custom(err));
        }
        Ok(book)
    }
}

impl OrderBook {
    pub fn new(config: MarketConfig) -> Result<Self, &'static str> {
        if !config.valid() {
            return Err("Fee basis points exceed maximum");
        }
        Ok(Self {
            config,
            next_order_id: 1,
            fee_sink_coins: 0,
            accounts: BTreeMap::new(),
            orders: BTreeMap::new(),
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            match_scratch: Vec::new(),
        })
    }

    /// True when the book is untouched from its default empty state (omitted from saves).
    pub fn is_empty(&self) -> bool {
        self.accounts.is_empty()
            && self.orders.is_empty()
            && self.fee_sink_coins == 0
            && self.next_order_id == 1
            && self.config == MarketConfig::default()
    }

    pub fn config(&self) -> MarketConfig {
        self.config
    }

    /// Update the order book's fee sink and optional per-resident inventory cap.
    ///
    /// Headless library/test entry point: lowering `resident_inventory_cap` below a
    /// resident's existing holdings never seizes or drops items; it only blocks new
    /// resident deposits and new resident buy orders until holdings fall below the cap.
    pub fn set_config(&mut self, config: MarketConfig) -> Result<(), &'static str> {
        if !config.valid() {
            return Err("Fee basis points exceed maximum");
        }
        self.config = config;
        Ok(())
    }

    pub fn fee_sink_coins(&self) -> u64 {
        self.fee_sink_coins
    }

    pub fn account(&self, participant: MarketParticipant) -> Option<&MarketAccount> {
        self.accounts.get(&participant)
    }

    pub fn order(&self, order_id: OrderId) -> Option<&LimitOrder> {
        self.orders.get(&order_id)
    }

    pub fn open_order_count(&self) -> usize {
        self.orders.len()
    }

    /// Best (highest) resting bid price for `item_kind`, if any.
    pub fn best_bid(&self, item_kind: ItemKind) -> Option<u64> {
        self.bids
            .get(&item_kind)
            .and_then(BTreeSet::first)
            .map(|&(Reverse(price), _, _)| price)
    }

    /// Best (lowest) resting ask price for `item_kind`, if any.
    pub fn best_ask(&self, item_kind: ItemKind) -> Option<u64> {
        self.asks
            .get(&item_kind)
            .and_then(BTreeSet::first)
            .map(|&(price, _, _)| price)
    }

    /// All items currently held or escrowed across every account and open sell order.
    pub fn all_items(&self) -> impl Iterator<Item = Item> + '_ {
        let held = self
            .accounts
            .values()
            .flat_map(|account| account.items.iter().copied());
        let escrowed = self
            .orders
            .values()
            .flat_map(|order| order.escrowed_items.iter().copied());
        held.chain(escrowed)
    }

    /// Total items a resident holds, has escrowed for sale, or has reserved via open buy orders.
    pub fn resident_committed_items(&self, resident_slot: usize) -> usize {
        let who = MarketParticipant::Resident(resident_slot);
        let held = self.accounts.get(&who).map_or(0, |a| a.items.len());
        let open_reserved: usize = self
            .orders
            .values()
            .filter(|order| order.owner == who)
            .map(|order| order.remaining_qty as usize)
            .sum();
        held.saturating_add(open_reserved)
    }

    /// Remaining resident item capacity under `config.resident_inventory_cap` (`None` if uncapped).
    pub fn resident_remaining_capacity(&self, resident_slot: usize) -> Option<usize> {
        let cap = self.config.resident_inventory_cap?;
        Some(cap.saturating_sub(self.resident_committed_items(resident_slot)))
    }

    /// Mint/credit coins into a participant's available balance, preserving
    /// `coins + escrowed_coins <= u64::MAX` so any open buy order can always cancel
    /// without overflowing `coins`.
    pub fn deposit_coins(
        &mut self,
        participant: MarketParticipant,
        amount: u64,
    ) -> Result<(), &'static str> {
        let new_coins = self.balance_after_deposit(participant, amount)?;
        self.accounts.entry(participant).or_default().coins = new_coins;
        Ok(())
    }

    pub(crate) fn balance_after_deposit(
        &self,
        participant: MarketParticipant,
        amount: u64,
    ) -> Result<u64, &'static str> {
        let (current_coins, current_escrow) = self
            .accounts
            .get(&participant)
            .map_or((0, 0), |a| (a.coins, a.escrowed_coins));
        let new_coins = current_coins
            .checked_add(amount)
            .ok_or("Coin balance overflow")?;
        if new_coins.checked_add(current_escrow).is_none() {
            return Err("Coin balance overflow");
        }
        Ok(new_coins)
    }

    /// Withdraw available (non-escrowed) coins from a participant's account.
    pub fn withdraw_coins(
        &mut self,
        participant: MarketParticipant,
        amount: u64,
    ) -> Result<(), &'static str> {
        let account = self
            .accounts
            .get_mut(&participant)
            .ok_or("Insufficient coins")?;
        if account.coins < amount {
            return Err("Insufficient coins");
        }
        account.coins -= amount;
        Ok(())
    }

    /// Deposit an item into a participant's market account, enforcing the optional
    /// per-resident inventory cap hook.
    pub fn deposit_item(
        &mut self,
        participant: MarketParticipant,
        item: Item,
    ) -> Result<(), &'static str> {
        if let MarketParticipant::Resident(slot) = participant
            && let Some(cap) = self.config.resident_inventory_cap
            && self.resident_committed_items(slot) >= cap
        {
            return Err("Resident inventory cap reached");
        }
        self.accounts
            .entry(participant)
            .or_default()
            .items
            .push(item);
        Ok(())
    }

    /// Withdraw an available (non-escrowed) item from a participant's account by index.
    pub fn withdraw_item(&mut self, participant: MarketParticipant, index: usize) -> Option<Item> {
        let account = self.accounts.get_mut(&participant)?;
        (index < account.items.len()).then(|| account.items.remove(index))
    }

    /// Pre-allocate scratch storage for zero-allocation hot-path matching.
    pub fn preallocate_scratch(&mut self, expected_matches_per_order: usize) {
        if self.match_scratch.capacity() < expected_matches_per_order {
            self.match_scratch
                .reserve(expected_matches_per_order - self.match_scratch.capacity());
        }
    }

    /// Net coins `seller` would be credited if a buy of `quantity` settled the
    /// asks in `match_scratch`, in order. Fees are not the seller's coins.
    fn matched_seller_net(&self, seller: MarketParticipant, quantity: u32) -> u128 {
        let mut needed = quantity;
        let mut net: u128 = 0;
        for ask_id in &self.match_scratch {
            let ask = &self.orders[ask_id];
            let fill_qty = needed.min(ask.remaining_qty);
            needed -= fill_qty;
            if ask.owner == seller {
                let (gross, fee) = fill_amounts(ask.limit_price, fill_qty, self.config.fee_bps);
                net += u128::from(gross - fee);
            }
        }
        net
    }

    /// Place a limit buy order, escrowing `limit_price * quantity` coins and matching
    /// against resting asks in strict price-time priority.
    pub fn place_buy_order(
        &mut self,
        owner: MarketParticipant,
        item_kind: ItemKind,
        limit_price: u64,
        quantity: u32,
        tick: u64,
    ) -> Result<OrderReceipt, &'static str> {
        let mut fills = Vec::new();
        let (order_id, resting, filled_qty, remaining_qty) =
            self.place_buy_order_into(owner, item_kind, limit_price, quantity, tick, &mut fills)?;
        Ok(OrderReceipt {
            order_id,
            resting,
            filled_qty,
            remaining_qty,
            fills,
        })
    }

    /// Zero-alloc-friendly variant of [`Self::place_buy_order`] that appends settled
    /// fills into a caller-supplied reusable buffer.
    pub fn place_buy_order_into(
        &mut self,
        owner: MarketParticipant,
        item_kind: ItemKind,
        limit_price: u64,
        quantity: u32,
        tick: u64,
        fills: &mut Vec<TradeFill>,
    ) -> Result<(OrderId, bool, u32, u32), &'static str> {
        if limit_price == 0 {
            return Err("Limit price must be positive");
        }
        if quantity == 0 || quantity > MAX_ORDER_QUANTITY {
            return Err("Invalid order quantity");
        }
        let required_escrow = limit_price
            .checked_mul(u64::from(quantity))
            .ok_or("Order notional overflow")?;
        let next_id = self
            .next_order_id
            .checked_add(1)
            .ok_or("Order ID space exhausted")?;
        if let MarketParticipant::Resident(slot) = owner
            && let Some(cap) = self.config.resident_inventory_cap
        {
            let committed = self.resident_committed_items(slot);
            if committed.saturating_add(quantity as usize) > cap {
                return Err("Resident inventory cap reached");
            }
        }
        {
            let buyer = self.accounts.get(&owner).ok_or("Insufficient coins")?;
            if buyer.coins < required_escrow {
                return Err("Insufficient coins");
            }
            if buyer.escrowed_coins.checked_add(required_escrow).is_none() {
                return Err("Escrow balance overflow");
            }
        }

        // Pre-validate all resting asks that would match before mutating any state.
        self.match_scratch.clear();
        let mut needed = quantity;
        let mut total_fees: u128 = 0;
        let mut total_gross: u128 = 0;
        if let Some(ask_keys) = self.asks.get(&item_kind) {
            for &(ask_price, _, ask_id) in ask_keys {
                if needed == 0 || ask_price > limit_price {
                    break;
                }
                let ask = &self.orders[&ask_id];
                if ask.owner == owner {
                    self.match_scratch.clear();
                    return Err("Order would cross own resting order");
                }
                let fill_qty = needed.min(ask.remaining_qty);
                let (gross, fee) = fill_amounts(ask_price, fill_qty, self.config.fee_bps);
                total_fees += u128::from(fee);
                total_gross += u128::from(gross);
                self.match_scratch.push(ask_id);
                needed -= fill_qty;
            }
        }
        if u128::from(self.fee_sink_coins) + total_fees > u128::from(u64::MAX) {
            self.match_scratch.clear();
            return Err("Fee sink overflow");
        }
        for &ask_id in &self.match_scratch {
            let seller = self.orders[&ask_id].owner;
            let (seller_coins, seller_escrow) = self
                .accounts
                .get(&seller)
                .map_or((0, 0), |a| (a.coins, a.escrowed_coins));
            let balance = u128::from(seller_coins) + u128::from(seller_escrow);
            // The gross of every fill bounds each seller's share, so only a
            // balance near the limit needs its own proceeds summed.
            if balance + total_gross > u128::from(u64::MAX)
                && balance + self.matched_seller_net(seller, quantity) > u128::from(u64::MAX)
            {
                self.match_scratch.clear();
                return Err("Seller coin balance overflow");
            }
        }
        let will_rest = needed > 0;
        if will_rest && self.orders.len() >= MAX_OPEN_ORDERS {
            self.match_scratch.clear();
            return Err("Order book full");
        }

        // All preconditions verified: commit escrow and settlement atomically.
        let order_id = self.next_order_id;
        self.next_order_id = next_id;
        {
            let buyer = self.accounts.get_mut(&owner).expect("validated buyer");
            buyer.coins -= required_escrow;
            buyer.escrowed_coins += required_escrow;
        }

        let mut remaining_qty = quantity;
        let mut remaining_escrow = required_escrow;
        for idx in 0..self.match_scratch.len() {
            let ask_id = self.match_scratch[idx];
            if remaining_qty == 0 {
                break;
            }
            let (ask_price, ask_tick, seller, fill_qty) = {
                let ask = &self.orders[&ask_id];
                (
                    ask.limit_price,
                    ask.created_tick,
                    ask.owner,
                    remaining_qty.min(ask.remaining_qty),
                )
            };
            let (gross, fee) = fill_amounts(ask_price, fill_qty, self.config.fee_bps);
            let improvement_each = limit_price - ask_price;

            let ask_order = self.orders.get_mut(&ask_id).expect("indexed ask");
            let remove_ask = ask_order.remaining_qty == fill_qty;
            ask_order.remaining_qty -= fill_qty;
            // Matching leaves at least one unit per ask, and the checks above
            // bound these per-ask products.
            let filled = u64::from(fill_qty);
            let buyer = self.accounts.get_mut(&owner).expect("validated buyer");
            buyer.escrowed_coins -= limit_price * filled;
            buyer.coins += improvement_each * filled;
            let first = buyer.items.len();
            buyer
                .items
                .extend(ask_order.escrowed_items.drain(..fill_qty as usize));
            fills.extend(
                buyer.items[first..]
                    .iter()
                    .zip(fee_shares(fee, fill_qty))
                    .map(|(&item, fee_coins)| TradeFill {
                        buy_order_id: order_id,
                        sell_order_id: ask_id,
                        buyer: owner,
                        seller,
                        item_kind,
                        item,
                        price_coins: ask_price,
                        fee_coins,
                        tick,
                    }),
            );
            self.accounts.entry(seller).or_default().coins += gross - fee;
            self.fee_sink_coins += fee;
            remaining_qty -= fill_qty;
            remaining_escrow -= limit_price * u64::from(fill_qty);
            if remove_ask {
                self.orders.remove(&ask_id);
                if let Some(set) = self.asks.get_mut(&item_kind) {
                    set.remove(&(ask_price, ask_tick, ask_id));
                    if set.is_empty() {
                        self.asks.remove(&item_kind);
                    }
                }
            }
        }
        self.match_scratch.clear();

        if remaining_qty > 0 {
            let order = LimitOrder {
                id: order_id,
                owner,
                side: OrderSide::Buy,
                item_kind,
                limit_price,
                original_qty: quantity,
                remaining_qty,
                created_tick: tick,
                escrowed_coins: remaining_escrow,
                escrowed_items: Vec::new(),
            };
            self.orders.insert(order_id, order);
            self.bids
                .entry(item_kind)
                .or_default()
                .insert((Reverse(limit_price), tick, order_id));
        }

        let filled_qty = quantity - remaining_qty;
        Ok((order_id, remaining_qty > 0, filled_qty, remaining_qty))
    }

    /// Place a limit sell order by escrowing specific items from `owner`'s account
    /// (preserving exact maker provenance) and matching against resting bids in
    /// strict price-time priority.
    pub fn place_sell_order(
        &mut self,
        owner: MarketParticipant,
        item_kind: ItemKind,
        limit_price: u64,
        item_indices: &[usize],
        tick: u64,
    ) -> Result<OrderReceipt, &'static str> {
        let mut fills = Vec::new();
        let (order_id, resting, filled_qty, remaining_qty) = self.place_sell_order_into(
            owner,
            item_kind,
            limit_price,
            item_indices,
            tick,
            &mut fills,
        )?;
        Ok(OrderReceipt {
            order_id,
            resting,
            filled_qty,
            remaining_qty,
            fills,
        })
    }

    /// Zero-alloc-friendly variant of [`Self::place_sell_order`] that appends settled
    /// fills into a caller-supplied reusable buffer.
    pub fn place_sell_order_into(
        &mut self,
        owner: MarketParticipant,
        item_kind: ItemKind,
        limit_price: u64,
        item_indices: &[usize],
        tick: u64,
        fills: &mut Vec<TradeFill>,
    ) -> Result<(OrderId, bool, u32, u32), &'static str> {
        if limit_price == 0 {
            return Err("Limit price must be positive");
        }
        if item_indices.is_empty() || item_indices.len() > MAX_ORDER_QUANTITY as usize {
            return Err("Invalid order quantity");
        }
        let quantity = item_indices.len() as u32;
        if limit_price.checked_mul(u64::from(quantity)).is_none() {
            return Err("Order notional overflow");
        }
        let next_id = self
            .next_order_id
            .checked_add(1)
            .ok_or("Order ID space exhausted")?;

        // Stack-sort indices for duplicate check & safe descending removal (zero heap alloc).
        let mut sorted = [0usize; MAX_ORDER_QUANTITY as usize];
        let count = item_indices.len();
        sorted[..count].copy_from_slice(item_indices);
        sorted[..count].sort_unstable();
        for pair in sorted[..count].windows(2) {
            if pair[0] == pair[1] {
                return Err("Sell order requires distinct item slots");
            }
        }
        let (seller_coins, seller_escrow) = {
            let seller = self.accounts.get(&owner).ok_or("No item in that slot")?;
            for &idx in item_indices {
                let item = seller.items.get(idx).ok_or("No item in that slot")?;
                if item.kind != item_kind {
                    return Err("Sell item kind mismatch");
                }
            }
            (seller.coins, seller.escrowed_coins)
        };

        // Pre-validate matchable bids before mutating any state.
        self.match_scratch.clear();
        let mut needed = quantity;
        let mut total_fees: u128 = 0;
        let mut total_seller_net: u128 = 0;
        if let Some(bid_keys) = self.bids.get(&item_kind) {
            for &(Reverse(bid_price), _, bid_id) in bid_keys {
                if needed == 0 || bid_price < limit_price {
                    break;
                }
                let bid = &self.orders[&bid_id];
                if bid.owner == owner {
                    self.match_scratch.clear();
                    return Err("Order would cross own resting order");
                }
                let fill_qty = needed.min(bid.remaining_qty);
                let (gross, fee) = fill_amounts(bid_price, fill_qty, self.config.fee_bps);
                total_fees += u128::from(fee);
                total_seller_net += u128::from(gross - fee);
                self.match_scratch.push(bid_id);
                needed -= fill_qty;
            }
        }
        if u128::from(self.fee_sink_coins) + total_fees > u128::from(u64::MAX) {
            self.match_scratch.clear();
            return Err("Fee sink overflow");
        }
        if u128::from(seller_coins) + u128::from(seller_escrow) + total_seller_net
            > u128::from(u64::MAX)
        {
            self.match_scratch.clear();
            return Err("Seller coin balance overflow");
        }
        let will_rest = needed > 0;
        if will_rest && self.orders.len() >= MAX_OPEN_ORDERS {
            self.match_scratch.clear();
            return Err("Order book full");
        }

        // All preconditions verified: extract items in caller order, then compact.
        let order_id = self.next_order_id;
        self.next_order_id = next_id;
        let mut selected = [Item::raw(ItemKind::Reed); MAX_ORDER_QUANTITY as usize];
        {
            let seller = self.accounts.get_mut(&owner).expect("validated seller");
            for (dst, &idx) in selected[..count].iter_mut().zip(item_indices) {
                *dst = seller.items[idx];
            }
            compact_items(&mut seller.items, &sorted[..count]);
        }

        let mut next_item = 0usize;
        let mut remaining_qty = quantity;
        for idx in 0..self.match_scratch.len() {
            let bid_id = self.match_scratch[idx];
            if remaining_qty == 0 {
                break;
            }
            let (bid_price, bid_tick, buyer, fill_qty) = {
                let bid = &self.orders[&bid_id];
                (
                    bid.limit_price,
                    bid.created_tick,
                    bid.owner,
                    remaining_qty.min(bid.remaining_qty),
                )
            };
            let (gross, fee) = fill_amounts(bid_price, fill_qty, self.config.fee_bps);

            let bid_order = self.orders.get_mut(&bid_id).expect("indexed bid");
            let remove_bid = bid_order.remaining_qty == fill_qty;
            bid_order.remaining_qty -= fill_qty;
            bid_order.escrowed_coins -= gross;
            let sold = &selected[next_item..next_item + fill_qty as usize];
            next_item += sold.len();
            let buyer_acc = self.accounts.get_mut(&buyer).expect("indexed buyer");
            buyer_acc.escrowed_coins -= gross;
            buyer_acc.items.extend_from_slice(sold);
            fills.extend(
                sold.iter()
                    .zip(fee_shares(fee, fill_qty))
                    .map(|(&item, fee_coins)| TradeFill {
                        buy_order_id: bid_id,
                        sell_order_id: order_id,
                        buyer,
                        seller: owner,
                        item_kind,
                        item,
                        price_coins: bid_price,
                        fee_coins,
                        tick,
                    }),
            );
            let seller_acc = self.accounts.get_mut(&owner).expect("validated seller");
            seller_acc.coins += gross - fee;
            self.fee_sink_coins += fee;
            remaining_qty -= fill_qty;
            if remove_bid {
                self.orders.remove(&bid_id);
                if let Some(set) = self.bids.get_mut(&item_kind) {
                    set.remove(&(Reverse(bid_price), bid_tick, bid_id));
                    if set.is_empty() {
                        self.bids.remove(&item_kind);
                    }
                }
            }
        }
        self.match_scratch.clear();

        if remaining_qty > 0 {
            let order = LimitOrder {
                id: order_id,
                owner,
                side: OrderSide::Sell,
                item_kind,
                limit_price,
                original_qty: quantity,
                remaining_qty,
                created_tick: tick,
                escrowed_coins: 0,
                escrowed_items: selected[next_item..count].to_vec(),
            };
            self.orders.insert(order_id, order);
            self.asks
                .entry(item_kind)
                .or_default()
                .insert((limit_price, tick, order_id));
        }

        let filled_qty = quantity - remaining_qty;
        Ok((order_id, remaining_qty > 0, filled_qty, remaining_qty))
    }

    /// Cancel an open order owned by `owner` and refund its exact remaining escrow.
    pub fn cancel_order(
        &mut self,
        owner: MarketParticipant,
        order_id: OrderId,
    ) -> Result<(u64, usize), &'static str> {
        let Some(existing) = self.orders.get(&order_id) else {
            return Err("Unknown order");
        };
        if existing.owner != owner {
            return Err("Not order owner");
        }
        if existing.side == OrderSide::Buy {
            let account = self
                .accounts
                .get(&owner)
                .ok_or("Missing order owner account")?;
            if account.escrowed_coins < existing.escrowed_coins {
                return Err("Account escrow underflow");
            }
            if account.coins.checked_add(existing.escrowed_coins).is_none() {
                return Err("Coin balance overflow");
            }
        }
        let order = self.orders.remove(&order_id).expect("checked order");
        match order.side {
            OrderSide::Buy => {
                if let Some(set) = self.bids.get_mut(&order.item_kind) {
                    set.remove(&(Reverse(order.limit_price), order.created_tick, order.id));
                    if set.is_empty() {
                        self.bids.remove(&order.item_kind);
                    }
                }
                let account = self.accounts.get_mut(&owner).expect("order owner account");
                account.escrowed_coins -= order.escrowed_coins;
                account.coins = account
                    .coins
                    .checked_add(order.escrowed_coins)
                    .expect("validated coin refund");
                Ok((order.escrowed_coins, 0))
            }
            OrderSide::Sell => {
                if let Some(set) = self.asks.get_mut(&order.item_kind) {
                    set.remove(&(order.limit_price, order.created_tick, order.id));
                    if set.is_empty() {
                        self.asks.remove(&order.item_kind);
                    }
                }
                let refunded_items = order.escrowed_items.len();
                let account = self.accounts.entry(owner).or_default();
                account.items.extend(order.escrowed_items);
                Ok((0, refunded_items))
            }
        }
    }

    /// Explicitly refund all due remainders in order ID order, returning their count.
    /// Call before matching at the chosen simulation tick.
    pub fn expire_orders(&mut self, now_tick: u64) -> Result<usize, &'static str> {
        self.match_scratch.clear();
        self.match_scratch.extend(
            self.orders
                .values()
                .filter(|order| order.expires_at() <= now_tick)
                .map(|order| order.id),
        );
        let count = self.match_scratch.len();
        if count == 0 {
            return Ok(0);
        }
        // Verify aggregate escrow and available + locked balances before
        // the first refund. Credits only move coins within those totals.
        self.check_invariants()?;
        for i in 0..count {
            let id = self.match_scratch[i];
            let owner = self.orders[&id].owner;
            self.cancel_order(owner, id)
                .expect("validated escrow and ownership");
        }
        self.match_scratch.clear();
        Ok(count)
    }

    /// Execute one [`OrderCommand`] at authoritative simulation `tick`.
    pub fn execute(
        &mut self,
        command: &OrderCommand,
        tick: u64,
    ) -> Result<OrderOutcome, &'static str> {
        match command {
            OrderCommand::PlaceBuy {
                owner,
                item_kind,
                limit_price,
                quantity,
            } => self
                .place_buy_order(*owner, *item_kind, *limit_price, *quantity, tick)
                .map(OrderOutcome::Placed),
            OrderCommand::PlaceSell {
                owner,
                item_kind,
                limit_price,
                item_indices,
            } => self
                .place_sell_order(*owner, *item_kind, *limit_price, item_indices, tick)
                .map(OrderOutcome::Placed),
            OrderCommand::Cancel { owner, order_id } => {
                self.cancel_order(*owner, *order_id)
                    .map(|(refunded_coins, refunded_items)| OrderOutcome::Cancelled {
                        order_id: *order_id,
                        refunded_coins,
                        refunded_items,
                    })
            }
        }
    }

    /// Compute exact integer coin and item totals for conservation verification.
    pub fn ledger_totals(&self) -> MarketLedgerTotals {
        let mut available_coins: u128 = 0;
        let mut account_escrowed_coins: u128 = 0;
        let mut held_items: usize = 0;
        for account in self.accounts.values() {
            available_coins += u128::from(account.coins);
            account_escrowed_coins += u128::from(account.escrowed_coins);
            held_items += account.items.len();
        }
        let mut order_escrowed_coins: u128 = 0;
        let mut escrowed_items: usize = 0;
        for order in self.orders.values() {
            order_escrowed_coins += u128::from(order.escrowed_coins);
            escrowed_items += order.escrowed_items.len();
        }
        let fee_sink_coins = u128::from(self.fee_sink_coins);
        MarketLedgerTotals {
            available_coins,
            account_escrowed_coins,
            order_escrowed_coins,
            fee_sink_coins,
            total_coins: available_coins + account_escrowed_coins + fee_sink_coins,
            held_items,
            escrowed_items,
            total_items: held_items + escrowed_items,
        }
    }

    /// Verify every internal double-entry, escrow, price-time, and uncrossed-book invariant.
    pub fn check_invariants(&self) -> Result<(), &'static str> {
        if !self.config.valid() {
            return Err("Invalid market config");
        }
        if self.next_order_id == 0 {
            return Err("Invalid next_order_id");
        }
        if self.orders.len() > MAX_OPEN_ORDERS {
            return Err("Open order count exceeds limit");
        }
        let mut per_owner_escrow: BTreeMap<MarketParticipant, u128> = BTreeMap::new();
        let mut indexed_bids = 0usize;
        let mut indexed_asks = 0usize;
        for (&id, order) in &self.orders {
            if order.id != id || id >= self.next_order_id || !order.valid() {
                return Err("Invalid resting limit order");
            }
            match order.side {
                OrderSide::Buy => {
                    *per_owner_escrow.entry(order.owner).or_insert(0) +=
                        u128::from(order.escrowed_coins);
                    let present = self.bids.get(&order.item_kind).is_some_and(|set| {
                        set.contains(&(Reverse(order.limit_price), order.created_tick, id))
                    });
                    if !present {
                        return Err("Bid index out of sync");
                    }
                    indexed_bids += 1;
                }
                OrderSide::Sell => {
                    let present = self.asks.get(&order.item_kind).is_some_and(|set| {
                        set.contains(&(order.limit_price, order.created_tick, id))
                    });
                    if !present {
                        return Err("Ask index out of sync");
                    }
                    indexed_asks += 1;
                }
            }
        }
        let total_bid_entries: usize = self.bids.values().map(BTreeSet::len).sum();
        let total_ask_entries: usize = self.asks.values().map(BTreeSet::len).sum();
        if total_bid_entries != indexed_bids || total_ask_entries != indexed_asks {
            return Err("Order book index cardinality mismatch");
        }
        for (&participant, account) in &self.accounts {
            if account.coins.checked_add(account.escrowed_coins).is_none() {
                return Err("Account total coin overflow");
            }
            let expected = per_owner_escrow.remove(&participant).unwrap_or(0);
            if u128::from(account.escrowed_coins) != expected {
                return Err("Account escrow mismatch");
            }
        }
        if !per_owner_escrow.is_empty() {
            return Err("Orphan escrowed order without owner account");
        }
        for &kind in self.bids.keys() {
            if let (Some(bid), Some(ask)) = (self.best_bid(kind), self.best_ask(kind))
                && bid >= ask
            {
                return Err("Crossed order book");
            }
        }
        Ok(())
    }

    pub fn valid(&self) -> bool {
        self.check_invariants().is_ok()
    }

    pub fn valid_for_world(&self, actors: usize, residents: usize, tick: u64) -> bool {
        let valid_participant = |p: MarketParticipant| match p {
            MarketParticipant::Actor(slot) => slot < actors,
            MarketParticipant::Resident(slot) => slot < residents,
        };
        self.valid()
            && self.accounts.iter().all(|(&p, account)| {
                valid_participant(p) && account.items.iter().all(|item| item.valid(actors, tick))
            })
            && self.orders.values().all(|order| {
                valid_participant(order.owner)
                    && order.created_tick <= tick
                    && order
                        .escrowed_items
                        .iter()
                        .all(|item| item.valid(actors, tick))
            })
    }

    fn rebuild_indices(&mut self) {
        self.bids.clear();
        self.asks.clear();
        for (&id, order) in &self.orders {
            match order.side {
                OrderSide::Buy => {
                    self.bids.entry(order.item_kind).or_default().insert((
                        Reverse(order.limit_price),
                        order.created_tick,
                        id,
                    ));
                }
                OrderSide::Sell => {
                    self.asks.entry(order.item_kind).or_default().insert((
                        order.limit_price,
                        order.created_tick,
                        id,
                    ));
                }
            }
        }
    }

    /// Canonical BLAKE3 digest over the order book's serialized state.
    pub fn digest(&self) -> serde_json::Result<String> {
        let snapshot = OrderBookSnapshot {
            schema: ORDER_BOOK_SCHEMA,
            book: Cow::Borrowed(self),
        };
        digest(&snapshot)
    }

    /// Seal a standalone snapshot with its BLAKE3 digest.
    pub fn save(&self) -> serde_json::Result<Vec<u8>> {
        let snapshot = OrderBookSnapshot {
            schema: ORDER_BOOK_SCHEMA,
            book: Cow::Borrowed(self),
        };
        seal(&snapshot, 0).and_then(|(_, bytes)| crate::checked_save(bytes))
    }

    /// Restore and validate a standalone snapshot.
    pub fn restore(bytes: &[u8]) -> Result<Self, &'static str> {
        let (hash, snapshot): (String, OrderBookSnapshot<'static>) =
            crate::decode_save(bytes, "Invalid order book snapshot")?;
        if snapshot.schema != ORDER_BOOK_SCHEMA {
            return Err("Unsupported order book schema");
        }
        if digest(&snapshot).ok() != Some(hash) {
            return Err("Order book digest mismatch");
        }
        let book = snapshot.book.into_owned();
        book.check_invariants()?;
        Ok(book)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RegionId;

    #[test]
    fn same_slot_actor_and_resident_cancel_only_their_own_bids() {
        let a = MarketParticipant::Actor(3);
        let r = MarketParticipant::Resident(3);
        let state = |book: &OrderBook| {
            let actor = book.account(a).unwrap();
            let resident = book.account(r).unwrap();
            (
                (actor.coins, actor.escrowed_coins),
                (resident.coins, resident.escrowed_coins),
                book.open_order_count(),
                book.best_bid(ItemKind::Pot),
            )
        };
        let funded = ((50, 0), (60, 0), 0, None);
        let actor_only = ((29, 21), (60, 0), 1, Some(7));
        let resident_only = ((50, 0), (38, 22), 1, Some(11));
        let both = ((29, 21), (38, 22), 2, Some(11));
        let actor_bid = (a, 1, 21);
        let resident_bid = (r, 2, 22);

        for (first, second, remaining) in [
            (actor_bid, resident_bid, resident_only),
            (resident_bid, actor_bid, actor_only),
        ] {
            let mut book = OrderBook::default();
            assert_eq!(book.deposit_coins(a, 50), Ok(()));
            assert_eq!(book.deposit_coins(r, 60), Ok(()));
            assert_eq!(state(&book), funded);

            for (owner, price, qty, order_id, expected) in
                [(a, 7, 3, 1, actor_only), (r, 11, 2, 2, both)]
            {
                assert_eq!(
                    book.place_buy_order(owner, ItemKind::Pot, price, qty, 10),
                    Ok(OrderReceipt {
                        order_id,
                        resting: true,
                        filled_qty: 0,
                        remaining_qty: qty,
                        fills: vec![],
                    })
                );
                assert_eq!(state(&book), expected);
            }

            for (owner, id) in [(a, 2), (r, 1)] {
                assert_eq!(book.cancel_order(owner, id), Err("Not order owner"));
                assert_eq!(state(&book), both);
            }

            for ((owner, id, refund), expected) in [(first, remaining), (second, funded)] {
                assert_eq!(book.cancel_order(owner, id), Ok((refund, 0)));
                assert_eq!(state(&book), expected);
                assert_eq!(book.cancel_order(owner, id), Err("Unknown order"));
                assert_eq!(state(&book), expected);
            }
        }
    }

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
        let turn = |(market, tick): &mut (Market, u64), made, all: &[u32]| {
            market
                .workshop_round()
                .has_turn(TRADE, *tick, made, all.iter().copied())
        };
        // One slot, free or past its shelf life, goes to whoever made least.
        for mut stall in [stall(0, 7), stall(1, 7)] {
            assert!(turn(&mut stall, 2, &[2, 3, 3]));
            assert!(!turn(&mut stall, 3, &[2, 3, 3]));
            // Equals do not wait for each other, and nobody waits for more.
            assert!(turn(&mut stall, 3, &[3, 3, 9]));
        }
        // A second slot is enough for someone with one maker behind them.
        assert!(turn(&mut stall(0, 6), 3, &[2, 3, 3]));
        assert!(turn(&mut stall(0, 5), u32::MAX, &[0, u32::MAX]));
        // A full, fresh stall takes nothing from anyone.
        assert!(!turn(&mut stall(0, 8), 0, &[0, 5]));
        // However many never work, half the slots stay in use.
        let idle = [0; 20];
        assert!(turn(&mut stall(0, 3), 50, &idle));
        assert!(!turn(&mut stall(0, 4), 50, &idle));
        // Blades have their own slots, and other trades no stall goods.
        let (mut market, tick) = stall(0, 8);
        let mut round = market.workshop_round();
        assert!(round.has_turn(Skill::Smithing, tick, 0, [0].into_iter()));
        assert!(round.has_turn(Skill::Cooking, tick, 9, [0].into_iter()));
    }

    fn maker_village() -> crate::Simulation {
        let bundle = elnath_worldgen::generate(RegionId {
            seed: 42,
            x: 0,
            z: 0,
        })
        .unwrap();
        crate::Simulation::new(&bundle, 0).unwrap()
    }

    #[test]
    fn rankings_track_each_stocking_against_the_peer_scan() {
        let sim = maker_village();
        // All orders of six makers with three output levels, including ties
        // across the retained boundary and an initially unrestricted slot.
        for mut code in 0..3_u32.pow(6) {
            let initial: [u32; 6] = std::array::from_fn(|_| {
                let made = code % 3;
                code /= 3;
                made
            });
            for open in 1..=RESERVED_SLOTS + 1 {
                let (mut market, tick) = stall(open, SLOTS_PER_KIND - open);
                let mut output = initial;
                let mut round = market.workshop_round();
                for (slot, made) in initial.into_iter().enumerate() {
                    let remaining = round.market.open_slots(TRADE, tick).unwrap();
                    let behind = output.iter().filter(|&&other| other < made).count();
                    let allowed = round.has_turn(TRADE, tick, made, output.iter().copied());
                    assert_eq!(allowed, remaining > behind.min(RESERVED_SLOTS));
                    if allowed {
                        output[slot] += 1;
                        round.stock(&sim.residents()[slot], TRADE, tick, made);
                    }
                }
            }
        }
    }

    #[test]
    fn tied_makers_share_one_scan_without_allocating() {
        use std::{hint::black_box, time::Instant};

        let sim = maker_village();
        let makers = sim.residents();
        let (mut market, tick) = stall(0, SLOTS_PER_KIND - RESERVED_SLOTS);
        market.0.reserve(RESERVED_SLOTS);
        // Only every fourth maker arrives. All sixteen ask while slots remain.
        let mut run = |scan: bool, rounds: usize, count: bool| {
            SCAN_MAKERS.set(scan);
            let mut visits = 0;
            for _ in 0..rounds {
                market.0.truncate(SLOTS_PER_KIND - RESERVED_SLOTS);
                let mut round = market.workshop_round();
                let mut outputs = [0; 16];
                for (i, maker) in makers.iter().enumerate() {
                    let peers = outputs.iter().copied();
                    let allowed = if count {
                        round.has_turn(TRADE, tick, outputs[i], peers.inspect(|_| visits += 1))
                    } else {
                        round.has_turn(TRADE, tick, outputs[i], peers)
                    };
                    if allowed && (i + 1).is_multiple_of(4) {
                        outputs[i] += 1;
                        round.stock(maker, TRADE, tick, 0);
                    }
                }
                black_box(&market);
            }
            SCAN_MAKERS.set(false);
            (
                visits,
                std::array::from_fn::<_, RESERVED_SLOTS, _>(|i| {
                    ListingId::of(market.0[SLOTS_PER_KIND - RESERVED_SLOTS + i]).unwrap()
                }),
            )
        };
        let ((before, expected), old_heap) = crate::heap::allocated(|| run(true, 1, true));
        let ((after, actual), new_heap) = crate::heap::allocated(|| run(false, 1, true));
        assert_eq!(actual, expected);
        assert_eq!(before, makers.len() * makers.len());
        assert_eq!(after, makers.len());
        assert!(after * 2 <= before);
        assert_eq!(new_heap, old_heap);
        assert_eq!(new_heap, crate::heap::Allocated::default());
        println!("peer visits {before} -> {after}, heap {old_heap:?} -> {new_heap:?}");

        const ROUNDS: usize = 2_000;
        let mut samples = [[0; 2]; 5];
        for (sample, pair) in samples.iter_mut().enumerate() {
            for mode in [sample % 2, 1 - sample % 2] {
                let start = Instant::now();
                black_box(run(mode == 0, ROUNDS, false));
                pair[mode] = start.elapsed().as_nanos() / ROUNDS as u128;
            }
        }
        for (mode, label) in ["scan", "ranked"].into_iter().enumerate() {
            let mut times = samples.map(|pair| pair[mode]);
            times.sort_unstable();
            println!("{label} ns/round {times:?}, median {}", times[2]);
        }
    }

    #[test]
    fn order_book_enforces_price_time_priority_escrow_and_conservation() {
        let mut book = OrderBook::new(MarketConfig {
            fee_bps: 500, // 5%
            resident_inventory_cap: Some(4),
        })
        .unwrap();
        let buyer = MarketParticipant::Actor(0);
        let seller_a = MarketParticipant::Actor(1);
        let seller_b = MarketParticipant::Resident(0);

        book.deposit_coins(buyer, 1_000).unwrap();
        let pot_a = Item::crafted(ItemKind::Pot, Maker::Actor(1), 10, 2, 1);
        let pot_b = Item::crafted(ItemKind::Pot, Maker::Actor(1), 20, 4, 3);
        let pot_c = Item::crafted(ItemKind::Pot, Maker::Actor(1), 30, 5, 5);
        book.deposit_item(seller_a, pot_a).unwrap();
        book.deposit_item(seller_a, pot_b).unwrap();
        book.deposit_item(seller_b, pot_c).unwrap();
        let initial = book.ledger_totals();
        assert_eq!(initial.total_coins, 1_000);
        assert_eq!(initial.total_items, 3);

        // Seller B asks 100 at tick 1; Seller A asks 100 at tick 2 (later time) and 80 at tick 3 (better price).
        let r_b = book
            .place_sell_order(seller_b, ItemKind::Pot, 100, &[0], 1)
            .unwrap();
        let r_a1 = book
            .place_sell_order(seller_a, ItemKind::Pot, 100, &[0], 2)
            .unwrap();
        let r_a2 = book
            .place_sell_order(seller_a, ItemKind::Pot, 80, &[0], 3)
            .unwrap();
        assert_eq!(book.best_ask(ItemKind::Pot), Some(80));
        assert_eq!(book.ledger_totals().total_items, 3);

        // Buyer bids 120 for 2 pots at tick 4: fills r_a2 (price 80) first, then r_b (price 100, earlier than r_a1).
        let receipt = book
            .place_buy_order(buyer, ItemKind::Pot, 120, 2, 4)
            .unwrap();
        assert!(!receipt.resting);
        assert_eq!(receipt.filled_qty, 2);
        assert_eq!(receipt.fills.len(), 2);
        assert_eq!(
            (
                receipt.fills[0].sell_order_id,
                receipt.fills[0].price_coins,
                receipt.fills[0].fee_coins,
                receipt.fills[0].item
            ),
            (r_a2.order_id, 80, 4, pot_b)
        );
        assert_eq!(
            (
                receipt.fills[1].sell_order_id,
                receipt.fills[1].price_coins,
                receipt.fills[1].fee_coins,
                receipt.fills[1].item
            ),
            (r_b.order_id, 100, 5, pot_c)
        );
        // Price improvement refunded: buyer paid 80 + 100 = 180, has 820 left and 0 escrowed.
        assert_eq!(book.account(buyer).unwrap().coins, 820);
        assert_eq!(book.account(buyer).unwrap().escrowed_coins, 0);
        assert_eq!(book.account(seller_a).unwrap().coins, 76);
        assert_eq!(book.account(seller_b).unwrap().coins, 95);
        assert_eq!(book.fee_sink_coins(), 9);
        assert_eq!(book.best_ask(ItemKind::Pot), Some(100));

        // Cancel remaining ask r_a1 and verify exact item refund & conservation.
        assert_eq!(book.cancel_order(seller_a, r_a1.order_id), Ok((0, 1)));
        assert_eq!(book.account(seller_a).unwrap().items, [pot_a]);
        assert_eq!(book.open_order_count(), 0);

        let after = book.ledger_totals();
        assert_eq!(after.total_coins, initial.total_coins);
        assert_eq!(after.total_items, initial.total_items);
        assert_eq!(after.account_escrowed_coins, 0);
        assert_eq!(after.order_escrowed_coins, 0);
        assert!(book.valid());
    }

    #[test]
    fn order_book_enforces_resident_inventory_cap_and_snapshot_equality() {
        let mut book = OrderBook::new(MarketConfig {
            fee_bps: 250,
            resident_inventory_cap: Some(2),
        })
        .unwrap();
        let res = MarketParticipant::Resident(0);
        book.deposit_coins(res, 500).unwrap();
        book.deposit_item(res, Item::raw(ItemKind::Reed)).unwrap();
        assert_eq!(book.resident_remaining_capacity(0), Some(1));

        // Buying 2 exceeds cap of 2; buying 1 fits and reserves the final slot.
        assert_eq!(
            book.place_buy_order(res, ItemKind::Reed, 50, 2, 1),
            Err("Resident inventory cap reached")
        );
        let buy = book.place_buy_order(res, ItemKind::Reed, 50, 1, 1).unwrap();
        assert!(buy.resting);
        assert_eq!(book.resident_remaining_capacity(0), Some(0));
        assert_eq!(
            book.deposit_item(res, Item::raw(ItemKind::Clay)),
            Err("Resident inventory cap reached")
        );

        let before_digest = book.digest().unwrap();
        let bytes = book.save().unwrap();
        let restored = OrderBook::restore(&bytes).unwrap();
        assert_eq!(restored, book);
        assert_eq!(restored.digest().unwrap(), before_digest);
        assert_eq!(restored.save().unwrap(), bytes);

        // Lowering the cap below existing holdings never seizes items, and blocks new buys/deposits.
        book.set_config(MarketConfig {
            fee_bps: 250,
            resident_inventory_cap: Some(1),
        })
        .unwrap();
        assert_eq!(book.resident_committed_items(0), 2);
        assert_eq!(book.resident_remaining_capacity(0), Some(0));
        assert_eq!(
            book.deposit_item(res, Item::raw(ItemKind::Ore)),
            Err("Resident inventory cap reached")
        );
        assert!(book.valid());
    }

    #[test]
    fn order_book_prevents_coin_overflow_on_deposit_fill_cancel_and_tampered_restore() {
        let mut book = OrderBook::new(MarketConfig {
            fee_bps: 0,
            resident_inventory_cap: None,
        })
        .unwrap();
        let alice = MarketParticipant::Actor(0);
        let bob = MarketParticipant::Actor(1);

        // Place a resting buy order locking 100 coins in escrow.
        book.deposit_coins(alice, 100).unwrap();
        let buy = book
            .place_buy_order(alice, ItemKind::Reed, 100, 1, 1)
            .unwrap();
        assert!(buy.resting);
        assert_eq!(book.account(alice).unwrap().coins, 0);
        assert_eq!(book.account(alice).unwrap().escrowed_coins, 100);

        // Topping up past u64::MAX - escrowed_coins is rejected atomically.
        let before = book.digest().unwrap();
        assert_eq!(
            book.deposit_coins(alice, u64::MAX - 99),
            Err("Coin balance overflow")
        );
        assert_eq!(book.digest().unwrap(), before);

        // Topping up to exact u64::MAX - 100 succeeds, and cancelling refunds without overflow.
        book.deposit_coins(alice, u64::MAX - 100).unwrap();
        assert_eq!(book.account(alice).unwrap().coins, u64::MAX - 100);
        assert_eq!(book.cancel_order(alice, buy.order_id), Ok((100, 0)));
        assert_eq!(book.account(alice).unwrap().coins, u64::MAX);
        assert_eq!(book.account(alice).unwrap().escrowed_coins, 0);
        assert!(book.valid());

        // Seller-credit pre-check also accounts for the seller's own escrowed coins.
        let mut book2 = OrderBook::new(MarketConfig {
            fee_bps: 0,
            resident_inventory_cap: None,
        })
        .unwrap();
        book2.deposit_coins(alice, u64::MAX - 50).unwrap();
        book2.deposit_coins(bob, 1_000).unwrap();
        book2.deposit_item(alice, Item::raw(ItemKind::Ore)).unwrap();
        // Alice locks 100 coins in a resting Reed bid, leaving coins = u64::MAX - 150, escrow = 100.
        book2
            .place_buy_order(alice, ItemKind::Reed, 100, 1, 1)
            .unwrap();
        // Alice rests an Ore ask at 80 (would push coins + escrow to u64::MAX + 30 if filled).
        book2
            .place_sell_order(alice, ItemKind::Ore, 80, &[0], 2)
            .unwrap();
        let before_fill = book2.digest().unwrap();
        assert_eq!(
            book2.place_buy_order(bob, ItemKind::Ore, 80, 1, 3),
            Err("Seller coin balance overflow")
        );
        assert_eq!(book2.digest().unwrap(), before_fill);

        // Likewise when Alice is the aggressor selling into Bob's resting bid.
        book2
            .deposit_item(alice, Item::raw(ItemKind::Clay))
            .unwrap();
        book2
            .place_buy_order(bob, ItemKind::Clay, 80, 1, 4)
            .unwrap();
        let before_sell = book2.digest().unwrap();
        assert_eq!(
            book2.place_sell_order(alice, ItemKind::Clay, 80, &[0], 5),
            Err("Seller coin balance overflow")
        );
        assert_eq!(book2.digest().unwrap(), before_sell);

        // Tampered snapshot with coins = u64::MAX and escrowed_coins = 100 (resealed with valid digest)
        // is rejected by OrderBook::restore.
        let mut tampered_book = OrderBook::new(MarketConfig::default()).unwrap();
        tampered_book.deposit_coins(alice, 100).unwrap();
        tampered_book
            .place_buy_order(alice, ItemKind::Reed, 100, 1, 1)
            .unwrap();
        let mut value: serde_json::Value =
            serde_json::from_slice(&tampered_book.save().unwrap()).unwrap();
        value[1]["book"]["accounts"][0]["account"]["coins"] = serde_json::json!(u64::MAX);
        let new_hash = digest(&value[1]).unwrap();
        value[0] = serde_json::json!(new_hash);
        let tampered_bytes = serde_json::to_vec(&value).unwrap();
        assert!(OrderBook::restore(&tampered_bytes).is_err());
    }

    #[test]
    fn fee_for_price_preserves_seller_proceeds_and_handles_u64_max() {
        // Zero price or zero fee_bps always yields zero fee.
        assert_eq!(fee_for_price(0, 0), 0);
        assert_eq!(fee_for_price(0, DEFAULT_MARKET_FEE_BPS), 0);
        assert_eq!(fee_for_price(0, u16::MAX), 0);
        assert_eq!(fee_for_price(1, 0), 0);
        assert_eq!(fee_for_price(u64::MAX, 0), 0);

        assert_eq!(fee_for_price(1, DEFAULT_MARKET_FEE_BPS), 0);
        assert_eq!(fee_for_price(1, 9_999), 0);
        assert_eq!(fee_for_price(1, 10_000), 1);
        for price in 2..=40u64 {
            let fee = fee_for_price(price, DEFAULT_MARKET_FEE_BPS);
            assert_eq!(fee, 1, "price={price} at {DEFAULT_MARKET_FEE_BPS} bps");
            assert!(fee <= price);
        }
        assert_eq!(fee_for_price(41, DEFAULT_MARKET_FEE_BPS), 2);
        assert_eq!(fee_for_price(80, DEFAULT_MARKET_FEE_BPS), 2);
        assert_eq!(fee_for_price(81, DEFAULT_MARKET_FEE_BPS), 3);

        // Extreme u64::MAX overflow safety & `fee <= price` cap.
        let expected_max_250 = (u128::from(u64::MAX) * u128::from(DEFAULT_MARKET_FEE_BPS))
            .div_ceil(MARKET_FEE_BPS_SCALE) as u64;
        assert_eq!(
            fee_for_price(u64::MAX, DEFAULT_MARKET_FEE_BPS),
            expected_max_250
        );
        assert_eq!(
            fee_for_price(u64::MAX, MAX_MARKET_FEE_BPS),
            (1u64 << 63) // ceil((2^64 - 1) * 0.5) == 2^63
        );
        assert_eq!(fee_for_price(u64::MAX, 10_000), u64::MAX);
        // Even if fee_bps exceeds 10_000 (defensive cap), fee never exceeds price.
        assert_eq!(fee_for_price(u64::MAX, u16::MAX), u64::MAX);
        assert_eq!(fee_for_price(1, u16::MAX), 1);
        assert_eq!(fee_for_price(17, u16::MAX), 17);

        // End-to-end OrderBook settlement for small trades (price = 1..=40 at 250 bps)
        // preserves strict double-entry coin conservation: fee_sink + seller_net == buyer_paid.
        let mut book = OrderBook::new(MarketConfig {
            fee_bps: DEFAULT_MARKET_FEE_BPS,
            resident_inventory_cap: None,
        })
        .unwrap();
        let buyer = MarketParticipant::Actor(0);
        let seller = MarketParticipant::Actor(1);
        let total_deposit = 10_000u64;
        book.deposit_coins(buyer, total_deposit).unwrap();
        for i in 1..=40u64 {
            let item = Item::crafted(ItemKind::Pot, Maker::Actor(1), i, 1, 1);
            book.deposit_item(seller, item).unwrap();
        }
        let initial = book.ledger_totals();
        let mut total_paid = 0u64;
        for price in 1..=40u64 {
            book.place_sell_order(seller, ItemKind::Pot, price, &[0], price)
                .unwrap();
            let receipt = book
                .place_buy_order(buyer, ItemKind::Pot, price, 1, price)
                .unwrap();
            assert_eq!(receipt.filled_qty, 1);
            assert_eq!(receipt.fills[0].fee_coins, u64::from(price > 1));
            total_paid += price;
        }
        assert_eq!(book.fee_sink_coins(), 39);
        assert_eq!(book.account(seller).unwrap().coins, total_paid - 39);
        assert_eq!(
            book.account(buyer).unwrap().coins,
            total_deposit - total_paid
        );
        assert_eq!(
            book.fee_sink_coins() + book.account(seller).unwrap().coins,
            total_paid
        );
        let after = book.ledger_totals();
        assert_eq!(after.total_coins, initial.total_coins);
        assert_eq!(after.total_items, initial.total_items);
        assert!(book.valid());
    }

    /// Sellers `Actor(1)` and `Actor(2)` each rest one Ore ask per price given,
    /// and `Actor(0)` holds enough to buy them all.
    fn asks(fee_bps: u16, first: &[u64], second: &[u64]) -> OrderBook {
        let mut book = OrderBook::new(MarketConfig {
            fee_bps,
            resident_inventory_cap: None,
        })
        .unwrap();
        for (slot, prices) in [(1, first), (2, second)] {
            let seller = MarketParticipant::Actor(slot);
            for &price in prices {
                book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
                book.place_sell_order(seller, ItemKind::Ore, price, &[0], 1)
                    .unwrap();
            }
        }
        book.deposit_coins(MarketParticipant::Actor(0), 100_000)
            .unwrap();
        book
    }

    /// Buy `quantity` Ore at up to 2,000 after crediting `Actor(1)`.
    fn settle(mut book: OrderBook, balance: u64, quantity: u32) -> Result<OrderBook, &'static str> {
        let buyer = MarketParticipant::Actor(0);
        book.deposit_coins(MarketParticipant::Actor(1), balance)
            .unwrap();
        let before = (book.digest().unwrap(), book.ledger_totals());
        match book.place_buy_order(buyer, ItemKind::Ore, 2_000, quantity, 2) {
            Ok(receipt) => {
                assert_eq!(receipt.filled_qty, quantity);
                assert_eq!(book.ledger_totals().total_coins, before.1.total_coins);
                assert_eq!(book.check_invariants(), Ok(()));
                Ok(book)
            }
            Err(error) => {
                assert_eq!(book.digest().unwrap(), before.0);
                Err(error)
            }
        }
    }

    #[test]
    fn buy_fills_check_each_sellers_own_proceeds_at_the_coin_limit() {
        let seller = MarketParticipant::Actor(1);
        // The other seller's 1,000 must not count against this seller's 100.
        let book = settle(asks(0, &[100], &[1_000]), u64::MAX - 100, 2).unwrap();
        assert_eq!(book.account(seller).unwrap().coins, u64::MAX);
        assert_eq!(
            settle(asks(0, &[100], &[1_000]), u64::MAX - 99, 2).err(),
            Some("Seller coin balance overflow")
        );
        // Several asks of one seller add up.
        let book = settle(asks(0, &[100, 300], &[200]), u64::MAX - 400, 3).unwrap();
        assert_eq!(book.account(seller).unwrap().coins, u64::MAX);
        assert_eq!(
            settle(asks(0, &[100, 300], &[200]), u64::MAX - 399, 3).err(),
            Some("Seller coin balance overflow")
        );
        // Only asks the quantity reaches are counted: 100 fills, 300 does not.
        let book = settle(asks(0, &[100, 300], &[200]), u64::MAX - 100, 2).unwrap();
        assert_eq!(book.account(seller).unwrap().coins, u64::MAX);
        // The seller is credited net of the 2.5% fee, 975 of 1,000.
        let fee = DEFAULT_MARKET_FEE_BPS;
        let book = settle(asks(fee, &[1_000], &[]), u64::MAX - 975, 1).unwrap();
        assert_eq!(book.account(seller).unwrap().coins, u64::MAX);
        assert_eq!(
            settle(asks(fee, &[1_000], &[]), u64::MAX - 974, 1).err(),
            Some("Seller coin balance overflow")
        );
    }

    #[test]
    fn a_partial_fill_and_the_sellers_own_escrow_count_at_the_coin_limit() {
        let seller = MarketParticipant::Actor(1);
        // Three units rest at 100 and two are bought.
        let lot = || {
            let mut book = asks(0, &[], &[]);
            for _ in 0..3 {
                book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
            }
            book.place_sell_order(seller, ItemKind::Ore, 100, &[0, 1, 2], 1)
                .unwrap();
            book
        };
        assert!(settle(lot(), u64::MAX - 200, 2).is_ok());
        assert!(settle(lot(), u64::MAX - 199, 2).is_err());
        // Coins locked in the seller's own bid still count toward the limit.
        let with_bid = || {
            let mut book = asks(0, &[100], &[]);
            book.deposit_coins(seller, 50).unwrap();
            book.place_buy_order(seller, ItemKind::Reed, 50, 1, 1)
                .unwrap();
            book
        };
        let book = settle(with_bid(), u64::MAX - 150, 1).unwrap();
        let account = book.account(seller).unwrap();
        assert_eq!((account.coins, account.escrowed_coins), (u64::MAX - 50, 50));
        assert!(settle(with_bid(), u64::MAX - 149, 1).is_err());
    }

    #[test]
    fn buyer_and_selling_aggressor_settle_exactly_at_the_coin_limit() {
        let buyer = MarketParticipant::Actor(0);
        let seller = MarketParticipant::Actor(1);
        let mut book = asks(0, &[], &[]);
        book.deposit_coins(buyer, u64::MAX - 100_000).unwrap();
        assert_eq!(book.deposit_coins(buyer, 1), Err("Coin balance overflow"));
        // Escrow everything, then rest. The buyer's total is unchanged.
        book.place_buy_order(buyer, ItemKind::Ore, u64::MAX, 1, 1)
            .unwrap();
        let account = book.account(buyer).unwrap();
        assert_eq!((account.coins, account.escrowed_coins), (0, u64::MAX));
        // A seller with one coin cannot take u64::MAX; with none they can.
        book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
        book.deposit_coins(seller, 1).unwrap();
        let before = book.digest().unwrap();
        assert_eq!(
            book.place_sell_order(seller, ItemKind::Ore, 1, &[0], 2),
            Err("Seller coin balance overflow")
        );
        assert_eq!(book.digest().unwrap(), before);
        book.withdraw_coins(seller, 1).unwrap();
        book.place_sell_order(seller, ItemKind::Ore, 1, &[0], 2)
            .unwrap();
        assert_eq!(book.account(seller).unwrap().coins, u64::MAX);
        assert_eq!(book.account(buyer).unwrap().escrowed_coins, 0);
        assert_eq!(book.check_invariants(), Ok(()));
    }

    /// `count` distinguishable pieces: the tick names each one.
    fn pots(first: u64, count: u64) -> Vec<Item> {
        let region = crate::RegionId {
            seed: 7,
            x: 0,
            z: 0,
        };
        let lot = LotId { region, slot: 0 };
        (first..first + count)
            .map(|tick| Item::crafted(ItemKind::Pot, Maker::Resident(lot), tick, 1, 0))
            .collect()
    }

    #[test]
    fn compaction_matches_descending_removal_for_every_slot_subset() {
        let items = pots(0, 10);
        for mask in 0_u32..1 << items.len() {
            let slots: Vec<usize> = (0..items.len()).filter(|i| mask & (1 << i) != 0).collect();
            let mut expected = items.clone();
            for &slot in slots.iter().rev() {
                expected.remove(slot);
            }
            let mut actual = items.clone();
            compact_items(&mut actual, &slots);
            assert_eq!(actual, expected, "mask {mask:#b}");
        }
    }

    #[test]
    fn fill_notional_conserves_coins_in_both_directions() {
        let buyer = MarketParticipant::Actor(0);
        let seller = MarketParticipant::Actor(1);
        for buy_first in [false, true] {
            for (quantity, price, expected_fee) in [(1, 1, 0), (64, 10, 16)] {
                let mut book = OrderBook::default();
                let gross = u64::from(quantity) * price;
                book.deposit_coins(buyer, gross).unwrap();
                let indices: Vec<_> = (0..quantity as usize).collect();
                for _ in &indices {
                    book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
                }
                let buy = |book: &mut OrderBook| {
                    book.place_buy_order(buyer, ItemKind::Ore, price, quantity, 1)
                        .unwrap()
                };
                let sell = |book: &mut OrderBook| {
                    book.place_sell_order(seller, ItemKind::Ore, price, &indices, 1)
                        .unwrap()
                };
                let receipt = if buy_first {
                    buy(&mut book);
                    sell(&mut book)
                } else {
                    sell(&mut book);
                    buy(&mut book)
                };
                assert_eq!(receipt.filled_qty, quantity);
                assert_eq!(
                    receipt.fills.iter().map(|f| f.fee_coins).sum::<u64>(),
                    expected_fee
                );
                assert_eq!(book.fee_sink_coins(), expected_fee);
                assert_eq!(book.account(seller).unwrap().coins + expected_fee, gross);
                assert_eq!(book.account(buyer).unwrap().coins, 0);
                assert_eq!(book.ledger_totals().total_coins, u128::from(gross));
                book.check_invariants().unwrap();
            }
        }
    }

    #[test]
    fn expiry_refunds_only_remainders_once_and_preserves_priority() {
        let buyer = MarketParticipant::Actor(0);
        let seller = MarketParticipant::Resident(0);
        let mut book = OrderBook::default();
        book.deposit_coins(buyer, 100).unwrap();
        let stock = pots(1, 3);
        for &item in &stock {
            book.deposit_item(seller, item).unwrap();
        }
        let bid = book
            .place_buy_order(buyer, ItemKind::Ore, 10, 3, 4)
            .unwrap();
        book.place_sell_order(seller, ItemKind::Pot, 20, &[0, 1, 2], 4)
            .unwrap();
        book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
        book.place_sell_order(seller, ItemKind::Ore, 10, &[0], 5)
            .unwrap();
        book.place_buy_order(buyer, ItemKind::Pot, 20, 1, 5)
            .unwrap();
        let live = book.place_buy_order(buyer, ItemKind::Ore, 9, 1, 6).unwrap();
        book.place_buy_order(buyer, ItemKind::Ore, 9, 1, 6).unwrap();
        let due = 4 + SHELF_LIFE_TICKS;
        assert_eq!(book.order(bid.order_id).unwrap().expires_at(), due);
        let bytes = book.save().unwrap();
        assert_eq!(book.expire_orders(due - 1), Ok(0));
        assert_eq!(book.save().unwrap(), bytes);
        let mut replay = OrderBook::restore(&bytes).unwrap();
        assert_eq!(book.expire_orders(due), Ok(2));
        assert_eq!(replay.expire_orders(due + 1), Ok(2));
        assert_eq!(book.expire_orders(due), Ok(0));
        assert_eq!(book.save().unwrap(), replay.save().unwrap());
        let account = book.account(buyer).unwrap();
        assert_eq!((account.coins, account.escrowed_coins), (52, 18));
        assert_eq!(book.account(seller).unwrap().items, stock[1..]);
        assert_eq!(book.ledger_totals().total_coins, 100);
        assert_eq!(book.ledger_totals().total_items, 4);
        assert_eq!(book.open_order_count(), 2);
        assert_eq!(book.best_ask(ItemKind::Pot), None);
        book.check_invariants().unwrap();
        book.deposit_item(seller, Item::raw(ItemKind::Ore)).unwrap();
        let sale = book
            .place_sell_order(seller, ItemKind::Ore, 9, &[2], due)
            .unwrap();
        assert_eq!(sale.fills[0].buy_order_id, live.order_id);
    }

    #[test]
    fn expiry_rejects_short_aggregate_escrow_before_any_refund() {
        let mut book = OrderBook::default();
        let buyer = MarketParticipant::Actor(0);
        book.deposit_coins(buyer, 20).unwrap();
        for _ in 0..2 {
            book.place_buy_order(buyer, ItemKind::Ore, 10, 1, 0)
                .unwrap();
        }
        book.accounts.get_mut(&buyer).unwrap().escrowed_coins = 10;
        let before = book.clone();
        assert_eq!(
            book.expire_orders(SHELF_LIFE_TICKS),
            Err("Account escrow mismatch")
        );
        assert_eq!(book, before);
    }

    #[test]
    fn multi_ask_buy_keeps_fill_order_balances_and_clears_filled_asks() {
        let mut book = OrderBook::default();
        let sellers = [MarketParticipant::Actor(1), MarketParticipant::Actor(2)];
        let buyer = MarketParticipant::Actor(0);
        let stock = [pots(10, 3), pots(20, 4)];
        for (&seller, items) in sellers.iter().zip(&stock) {
            for &item in items {
                book.deposit_item(seller, item).unwrap();
            }
        }
        book.deposit_coins(buyer, 1_000).unwrap();
        let first = book
            .place_sell_order(sellers[0], ItemKind::Pot, 41, &[2, 0, 1], 1)
            .unwrap();
        let second = book
            .place_sell_order(sellers[1], ItemKind::Pot, 43, &[0, 1, 2, 3], 2)
            .unwrap();
        let receipt = book
            .place_buy_order(buyer, ItemKind::Pot, 50, 5, 3)
            .unwrap();

        let expected = [
            stock[0][2],
            stock[0][0],
            stock[0][1],
            stock[1][0],
            stock[1][1],
        ];
        assert_eq!(
            receipt.fills.iter().map(|f| f.item).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(book.account(buyer).unwrap().items, expected);
        // Separate matches round up to 4 on 123 and 3 on 86.
        assert!(
            receipt
                .fills
                .iter()
                .map(|f| f.fee_coins)
                .eq([2, 1, 1, 2, 1])
        );
        assert_eq!(book.account(sellers[0]).unwrap().coins, 123 - 4);
        assert_eq!(book.account(sellers[1]).unwrap().coins, 86 - 3);
        assert_eq!(book.fee_sink_coins(), 7);
        let account = book.account(buyer).unwrap();
        assert_eq!((account.coins, account.escrowed_coins), (1_000 - 209, 0));
        assert!(book.order(first.order_id).is_none());
        let rest = book.order(second.order_id).unwrap();
        assert_eq!(rest.remaining_qty, 2);
        assert_eq!(rest.escrowed_items, stock[1][2..]);
        book.check_invariants().unwrap();
    }

    #[test]
    fn multi_bid_sell_compacts_the_seller_and_clears_filled_bids() {
        let mut book = OrderBook::default();
        let seller = MarketParticipant::Actor(0);
        let buyers = [MarketParticipant::Actor(1), MarketParticipant::Actor(2)];
        let stock = pots(0, 7);
        for &item in &stock {
            book.deposit_item(seller, item).unwrap();
        }
        for &buyer in &buyers {
            book.deposit_coins(buyer, 1_000).unwrap();
        }
        let high = book
            .place_buy_order(buyers[0], ItemKind::Pot, 50, 2, 1)
            .unwrap();
        let low = book
            .place_buy_order(buyers[1], ItemKind::Pot, 40, 3, 2)
            .unwrap();
        let receipt = book
            .place_sell_order(seller, ItemKind::Pot, 40, &[5, 1, 3], 3)
            .unwrap();

        let sold = [stock[5], stock[1], stock[3]];
        assert_eq!(
            receipt.fills.iter().map(|f| f.item).collect::<Vec<_>>(),
            sold
        );
        let account = book.account(seller).unwrap();
        assert_eq!(account.items, [stock[0], stock[2], stock[4], stock[6]]);
        assert_eq!(account.coins, 140 - 4);
        assert_eq!(book.fee_sink_coins(), 4);
        assert_eq!(book.account(buyers[0]).unwrap().items, sold[..2]);
        assert_eq!(book.account(buyers[1]).unwrap().items, sold[2..]);
        assert_eq!(book.account(buyers[1]).unwrap().escrowed_coins, 80);
        assert!(book.order(high.order_id).is_none());
        assert_eq!(book.order(low.order_id).unwrap().remaining_qty, 2);
        assert_eq!(book.open_order_count(), 1);
        assert_eq!(book.best_bid(ItemKind::Pot), Some(40));
        assert!(!receipt.resting);
        book.check_invariants().unwrap();
    }
}
