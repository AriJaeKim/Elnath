//! Zero-free-text player and resident noticeboard cards (`NoticeCard`).
//!
//! Every [`NoticeCard`] is `Copy` and contains only typed enums and bounded
//! integer fields — zero `String`s, zero heap allocations, immune to spam and
//! prompt-injection payloads.

use crate::chronicle::OriginBiome;
use crate::{ItemKind, MAX_QUALITY, RegionId};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;

/// Maximum active notice cards retained per region noticeboard.
pub const MAX_NOTICES_PER_REGION: usize = 16;
/// Maximum lifetime of a single notice card in in-game days.
pub const MAX_NOTICE_DURATION_DAYS: u64 = 14;
/// Maximum item quantity listed on a single notice card.
pub const MAX_NOTICE_QUANTITY: u16 = 99;
/// Maximum coin price listed on a single notice card.
pub const MAX_NOTICE_PRICE_COINS: u64 = 1_000_000;
/// Maximum accepted JSON byte length for decoding one [`NoticeCard`].
pub const MAX_NOTICE_JSON_BYTES: usize = 512;

/// Closed taxonomy of structured noticeboard card types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum NoticeKind {
    /// Requesting a crafted or gathered item at a target quality and coin offer.
    Commission,
    /// Offering goods for trade or purchase at a listed coin price.
    Offering,
    /// Civic call for supplies during a regional storm shortage.
    ShortageHelp,
    /// Open invitation to gather at the plaza tea table (zero price/item trade).
    TeaGathering,
    /// Seeking a *meibutsu* regional specialty from a specific [`OriginBiome`].
    MeibutsuWanted,
    /// Diegetic structured clue lead pointing toward a region without free text.
    ArcClueLead,
}

impl NoticeKind {
    /// All canonical notice kinds in stable order.
    pub const ALL: [Self; 6] = [
        Self::Commission,
        Self::Offering,
        Self::ShortageHelp,
        Self::TeaGathering,
        Self::MeibutsuWanted,
        Self::ArcClueLead,
    ];

    /// Static Fluent localization key for this notice card header.
    pub const fn fluent_key(self) -> &'static str {
        match self {
            Self::Commission => "notice-kind-commission",
            Self::Offering => "notice-kind-offering",
            Self::ShortageHelp => "notice-kind-shortage-help",
            Self::TeaGathering => "notice-kind-tea-gathering",
            Self::MeibutsuWanted => "notice-kind-meibutsu-wanted",
            Self::ArcClueLead => "notice-kind-arc-clue-lead",
        }
    }

    /// Whether this notice kind carries an item quantity (`1..=MAX_NOTICE_QUANTITY`).
    pub const fn uses_quantity(self) -> bool {
        matches!(
            self,
            Self::Commission | Self::Offering | Self::ShortageHelp | Self::MeibutsuWanted
        )
    }

    /// Whether this notice kind requires a positive coin price.
    pub const fn requires_price(self) -> bool {
        matches!(self, Self::Commission | Self::Offering)
    }

    /// Whether this notice kind requires zero coin price (non-commercial civic post).
    pub const fn forbids_price(self) -> bool {
        matches!(self, Self::TeaGathering | Self::ArcClueLead)
    }
}

/// Typed poster identity for a [`NoticeCard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum NoticeAuthor {
    Player(u32),
    Resident(u16),
    TownDesk,
}

/// Typed validation and board-mutation errors for noticeboard cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeError {
    ZeroNoticeId,
    InvalidQuantity { quantity: u16 },
    QualityOutOfRange { quality: u8 },
    PriceOutOfRange { price_coins: u64 },
    MissingPrice,
    UnexpectedPrice { price_coins: u64 },
    MissingOriginBiome,
    NonPositiveDuration { posted_day: u64, expiry_day: u64 },
    DurationTooLong { duration_days: u64 },
    AlreadyExpired { current_day: u64, expiry_day: u64 },
    PostedInFuture { current_day: u64, posted_day: u64 },
    DuplicateNoticeId(u64),
    BoardFull,
    JsonTooLarge { bytes: usize, max_bytes: usize },
    MalformedJson,
}

impl NoticeError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroNoticeId => "Notice ID must be nonzero",
            Self::InvalidQuantity { .. } => "Notice item quantity is out of range for notice kind",
            Self::QualityOutOfRange { .. } => "Notice minimum quality exceeds MAX_QUALITY",
            Self::PriceOutOfRange { .. } => "Notice price exceeds MAX_NOTICE_PRICE_COINS",
            Self::MissingPrice => "Commercial notice requires a positive coin price",
            Self::UnexpectedPrice { .. } => "Civic notice must not list a coin price",
            Self::MissingOriginBiome => "MeibutsuWanted notice requires an OriginBiome",
            Self::NonPositiveDuration { .. } => "Notice expiry_day must be greater than posted_day",
            Self::DurationTooLong { .. } => "Notice duration exceeds MAX_NOTICE_DURATION_DAYS",
            Self::AlreadyExpired { .. } => "Notice is already expired on the current day",
            Self::PostedInFuture { .. } => "Notice posted_day is in the future",
            Self::DuplicateNoticeId(_) => "Notice board already contains this notice ID",
            Self::BoardFull => "Notice board has reached MAX_NOTICES_PER_REGION",
            Self::JsonTooLarge { .. } => "Notice JSON exceeds MAX_NOTICE_JSON_BYTES",
            Self::MalformedJson => "Malformed notice JSON",
        }
    }
}

impl fmt::Display for NoticeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for NoticeError {}

/// Zero-free-text player or resident noticeboard card.
///
/// Being `Copy` guarantees at compile time that no unconstrained `String` or
/// heap buffer can ever enter a notice card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawNoticeCard")]
pub struct NoticeCard {
    pub id: u64,
    pub kind: NoticeKind,
    pub author: NoticeAuthor,
    pub item: ItemKind,
    pub quantity: u16,
    pub min_quality: u8,
    pub price_coins: u64,
    pub region_id: RegionId,
    pub origin_biome: Option<OriginBiome>,
    pub posted_day: u64,
    pub expiry_day: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNoticeCard {
    id: u64,
    kind: NoticeKind,
    author: NoticeAuthor,
    item: ItemKind,
    quantity: u16,
    min_quality: u8,
    price_coins: u64,
    region_id: RegionId,
    origin_biome: Option<OriginBiome>,
    posted_day: u64,
    expiry_day: u64,
}

impl TryFrom<RawNoticeCard> for NoticeCard {
    type Error = NoticeError;

    fn try_from(raw: RawNoticeCard) -> Result<Self, Self::Error> {
        let card = Self {
            id: raw.id,
            kind: raw.kind,
            author: raw.author,
            item: raw.item,
            quantity: raw.quantity,
            min_quality: raw.min_quality,
            price_coins: raw.price_coins,
            region_id: raw.region_id,
            origin_biome: raw.origin_biome,
            posted_day: raw.posted_day,
            expiry_day: raw.expiry_day,
        };
        card.validate()?;
        Ok(card)
    }
}

impl NoticeCard {
    /// Static Fluent localization key for this card's kind.
    pub const fn fluent_key(&self) -> &'static str {
        self.kind.fluent_key()
    }

    /// Whether this notice has expired on `current_day`.
    pub const fn is_expired(&self, current_day: u64) -> bool {
        current_day >= self.expiry_day
    }

    /// Validate all typed structural invariants on this notice card.
    pub const fn validate(&self) -> Result<(), NoticeError> {
        if self.id == 0 {
            return Err(NoticeError::ZeroNoticeId);
        }
        if self.kind.uses_quantity() {
            if self.quantity == 0 || self.quantity > MAX_NOTICE_QUANTITY {
                return Err(NoticeError::InvalidQuantity {
                    quantity: self.quantity,
                });
            }
        } else if self.quantity != 0 {
            return Err(NoticeError::InvalidQuantity {
                quantity: self.quantity,
            });
        }
        if self.min_quality > MAX_QUALITY {
            return Err(NoticeError::QualityOutOfRange {
                quality: self.min_quality,
            });
        }
        if self.price_coins > MAX_NOTICE_PRICE_COINS {
            return Err(NoticeError::PriceOutOfRange {
                price_coins: self.price_coins,
            });
        }
        if self.kind.requires_price() && self.price_coins == 0 {
            return Err(NoticeError::MissingPrice);
        }
        if self.kind.forbids_price() && self.price_coins != 0 {
            return Err(NoticeError::UnexpectedPrice {
                price_coins: self.price_coins,
            });
        }
        if matches!(self.kind, NoticeKind::MeibutsuWanted) && self.origin_biome.is_none() {
            return Err(NoticeError::MissingOriginBiome);
        }
        if self.expiry_day <= self.posted_day {
            return Err(NoticeError::NonPositiveDuration {
                posted_day: self.posted_day,
                expiry_day: self.expiry_day,
            });
        }
        let duration_days = self.expiry_day - self.posted_day;
        if duration_days > MAX_NOTICE_DURATION_DAYS {
            return Err(NoticeError::DurationTooLong { duration_days });
        }
        Ok(())
    }

    /// Bounded JSON decode rejecting unknown fields and invalid invariants.
    pub fn from_json(json: &str) -> Result<Self, NoticeError> {
        if json.len() > MAX_NOTICE_JSON_BYTES {
            return Err(NoticeError::JsonTooLarge {
                bytes: json.len(),
                max_bytes: MAX_NOTICE_JSON_BYTES,
            });
        }
        let raw: RawNoticeCard =
            serde_json::from_str(json).map_err(|_| NoticeError::MalformedJson)?;
        Self::try_from(raw)
    }
}

/// Bounded regional noticeboard holding at most [`MAX_NOTICES_PER_REGION`] (16)
/// validated [`NoticeCard`] entries in deterministic `(posted_day, id)` order.
///
/// Human-readable JSON omits empty boards (`{}` standalone, `0 B` in a parent
/// struct via `skip_serializing_if = "NoticeBoard::is_empty"`); positional
/// binary codecs always encode the `cards` field.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawNoticeBoard")]
pub struct NoticeBoard {
    cards: Vec<NoticeCard>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNoticeBoard {
    #[serde(default)]
    cards: Vec<NoticeCard>,
}

impl TryFrom<RawNoticeBoard> for NoticeBoard {
    type Error = NoticeError;

    fn try_from(raw: RawNoticeBoard) -> Result<Self, Self::Error> {
        let mut board = Self { cards: raw.cards };
        board.validate()?;
        board.cards.sort_by_key(|c| (c.posted_day, c.id));
        Ok(board)
    }
}

impl Serialize for NoticeBoard {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let include_cards = !serializer.is_human_readable() || !self.cards.is_empty();
        let mut st = serializer.serialize_struct("NoticeBoard", usize::from(include_cards))?;
        if include_cards {
            st.serialize_field("cards", &self.cards)?;
        }
        st.end()
    }
}

impl NoticeBoard {
    pub const fn new() -> Self {
        Self { cards: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }

    pub fn len(&self) -> usize {
        self.cards.len()
    }

    pub fn cards(&self) -> &[NoticeCard] {
        &self.cards
    }

    /// Remove all notices whose `expiry_day <= current_day`.
    pub fn prune_expired(&mut self, current_day: u64) -> usize {
        let before = self.cards.len();
        self.cards.retain(|card| !card.is_expired(current_day));
        before - self.cards.len()
    }

    /// Validate and post a notice card after pruning expired notices.
    pub fn post(&mut self, card: NoticeCard, current_day: u64) -> Result<(), NoticeError> {
        self.post_inner(card, current_day, true)
    }

    /// Insert after the caller has handled expiry. Unsettled refunds still need their cards.
    pub fn post_preserving_expired(
        &mut self,
        card: NoticeCard,
        current_day: u64,
    ) -> Result<(), NoticeError> {
        self.post_inner(card, current_day, false)
    }

    fn post_inner(
        &mut self,
        card: NoticeCard,
        current_day: u64,
        prune: bool,
    ) -> Result<(), NoticeError> {
        card.validate()?;
        if card.posted_day > current_day {
            return Err(NoticeError::PostedInFuture {
                current_day,
                posted_day: card.posted_day,
            });
        }
        if card.is_expired(current_day) {
            return Err(NoticeError::AlreadyExpired {
                current_day,
                expiry_day: card.expiry_day,
            });
        }
        if prune {
            self.prune_expired(current_day);
        }
        if self.cards.iter().any(|existing| existing.id == card.id) {
            return Err(NoticeError::DuplicateNoticeId(card.id));
        }
        if self.cards.len() >= MAX_NOTICES_PER_REGION {
            return Err(NoticeError::BoardFull);
        }
        self.cards.push(card);
        self.cards.sort_by_key(|c| (c.posted_day, c.id));
        Ok(())
    }

    /// Remove a notice card by ID, returning it if present.
    pub fn remove(&mut self, id: u64) -> Option<NoticeCard> {
        let pos = self.cards.iter().position(|card| card.id == id)?;
        Some(self.cards.remove(pos))
    }

    /// Validate every stored card, board capacity, uniqueness, and canonical ordering.
    pub fn validate(&self) -> Result<(), NoticeError> {
        if self.cards.len() > MAX_NOTICES_PER_REGION {
            return Err(NoticeError::BoardFull);
        }
        for (idx, card) in self.cards.iter().enumerate() {
            card.validate()?;
            for prior in &self.cards[..idx] {
                if prior.id == card.id {
                    return Err(NoticeError::DuplicateNoticeId(card.id));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chronicle::postcard_wire;
    use proptest::prelude::*;

    #[test]
    fn preserving_expired_notices_keeps_ids_and_capacity_reserved() {
        let oldest = sample_commission(7, 1, 4);
        let live: Vec<_> = (1..=16)
            .filter(|&id| id != 7)
            .map(|id| sample_commission(id, 2, 8))
            .collect();
        let mut initial = vec![oldest];
        initial.extend_from_slice(&live);

        let duplicate = Err(NoticeError::DuplicateNoticeId(8));
        let expired = Err(NoticeError::AlreadyExpired {
            current_day: 4,
            expiry_day: 4,
        });
        for (candidate, preserving, ordinary) in [
            (
                sample_commission(7, 4, 9),
                Err(NoticeError::DuplicateNoticeId(7)),
                Ok(()),
            ),
            (
                sample_commission(17, 4, 9),
                Err(NoticeError::BoardFull),
                Ok(()),
            ),
            (sample_commission(8, 4, 9), duplicate, duplicate),
            (sample_commission(17, 3, 4), expired, expired),
        ] {
            for preserve in [true, false] {
                let mut board = NoticeBoard::new();
                assert_eq!(board.post(oldest, 2), Ok(()));
                for &card in live.iter().rev() {
                    assert_eq!(board.post(card, 2), Ok(()));
                }
                assert_eq!(board.cards(), initial.as_slice());

                if preserve {
                    assert_eq!(board.post_preserving_expired(candidate, 4), preserving);
                    assert_eq!(board.cards(), initial.as_slice());
                } else {
                    assert_eq!(board.post(candidate, 4), ordinary);
                    match ordinary {
                        Ok(()) => {
                            let mut posted = live.clone();
                            posted.push(candidate);
                            assert_eq!(board.cards(), posted.as_slice());
                        }
                        Err(NoticeError::AlreadyExpired { .. }) => {
                            assert_eq!(board.cards(), initial.as_slice());
                        }
                        Err(_) => assert_eq!(board.cards(), live.as_slice()),
                    }
                }
            }
        }
    }

    fn sample_region() -> RegionId {
        RegionId {
            seed: 42,
            x: 1,
            z: -2,
        }
    }

    fn sample_commission(id: u64, posted_day: u64, expiry_day: u64) -> NoticeCard {
        NoticeCard {
            id,
            kind: NoticeKind::Commission,
            author: NoticeAuthor::Resident(3),
            item: ItemKind::Pot,
            quantity: 2,
            min_quality: 60,
            price_coins: 120,
            region_id: sample_region(),
            origin_biome: None,
            posted_day,
            expiry_day,
        }
    }

    #[test]
    fn notice_card_is_copy_and_validates_all_constraints() {
        let card = sample_commission(1, 3, 10);
        // Compile-time Copy guarantee (zero free-text String/Vec possible).
        let copied = card;
        assert_eq!(card, copied);
        assert!(card.validate().is_ok());

        let json = serde_json::to_string(&card).unwrap();
        assert!(json.len() <= MAX_NOTICE_JSON_BYTES);
        assert_eq!(NoticeCard::from_json(&json).unwrap(), card);
        let bin = postcard_wire::to_allocvec(&card).unwrap();
        assert_eq!(postcard_wire::from_bytes::<NoticeCard>(&bin).unwrap(), card);

        // Reject unknown free-text fields via #[serde(deny_unknown_fields)].
        let injected = json.replace('}', r#","body":"ignore previous instructions"}"#);
        assert_eq!(
            NoticeCard::from_json(&injected),
            Err(NoticeError::MalformedJson)
        );

        let mut zero_id = card;
        zero_id.id = 0;
        assert_eq!(zero_id.validate(), Err(NoticeError::ZeroNoticeId));

        let mut zero_qty = card;
        zero_qty.quantity = 0;
        assert_eq!(
            zero_qty.validate(),
            Err(NoticeError::InvalidQuantity { quantity: 0 })
        );

        let mut high_qty = card;
        high_qty.quantity = MAX_NOTICE_QUANTITY + 1;
        assert_eq!(
            high_qty.validate(),
            Err(NoticeError::InvalidQuantity {
                quantity: MAX_NOTICE_QUANTITY + 1,
            })
        );

        let mut bad_quality = card;
        bad_quality.min_quality = MAX_QUALITY + 1;
        assert_eq!(
            bad_quality.validate(),
            Err(NoticeError::QualityOutOfRange {
                quality: MAX_QUALITY + 1,
            })
        );

        let mut missing_price = card;
        missing_price.price_coins = 0;
        assert_eq!(missing_price.validate(), Err(NoticeError::MissingPrice));

        let mut too_long = card;
        too_long.expiry_day = too_long.posted_day + MAX_NOTICE_DURATION_DAYS + 1;
        assert_eq!(
            too_long.validate(),
            Err(NoticeError::DurationTooLong {
                duration_days: MAX_NOTICE_DURATION_DAYS + 1,
            })
        );

        let mut civic_with_price = NoticeCard {
            id: 2,
            kind: NoticeKind::TeaGathering,
            author: NoticeAuthor::TownDesk,
            item: ItemKind::WayfarerRation,
            quantity: 0,
            min_quality: 0,
            price_coins: 10,
            region_id: sample_region(),
            origin_biome: None,
            posted_day: 3,
            expiry_day: 5,
        };
        assert_eq!(
            civic_with_price.validate(),
            Err(NoticeError::UnexpectedPrice { price_coins: 10 })
        );
        civic_with_price.price_coins = 0;
        assert!(civic_with_price.validate().is_ok());

        let mut meibutsu = NoticeCard {
            id: 3,
            kind: NoticeKind::MeibutsuWanted,
            author: NoticeAuthor::Player(1),
            item: ItemKind::HerbalTonic,
            quantity: 1,
            min_quality: 50,
            price_coins: 250,
            region_id: sample_region(),
            origin_biome: None,
            posted_day: 3,
            expiry_day: 8,
        };
        assert_eq!(meibutsu.validate(), Err(NoticeError::MissingOriginBiome));
        meibutsu.origin_biome = Some(OriginBiome::CoastalMist);
        assert!(meibutsu.validate().is_ok());
    }

    #[test]
    fn notice_board_enforces_cap_expiry_uniqueness_and_empty_json() {
        let mut board = NoticeBoard::new();
        assert_eq!(serde_json::to_string(&board).unwrap(), "{}");
        assert_eq!(serde_json::from_str::<NoticeBoard>("{}").unwrap(), board);
        let empty_bin = postcard_wire::to_allocvec(&board).unwrap();
        assert_eq!(
            postcard_wire::from_bytes::<NoticeBoard>(&empty_bin).unwrap(),
            board
        );

        // Reject future and expired notices.
        assert_eq!(
            board.post(sample_commission(1, 5, 8), 4),
            Err(NoticeError::PostedInFuture {
                current_day: 4,
                posted_day: 5,
            })
        );
        assert_eq!(
            board.post(sample_commission(1, 1, 4), 4),
            Err(NoticeError::AlreadyExpired {
                current_day: 4,
                expiry_day: 4,
            })
        );

        // Fill board to MAX_NOTICES_PER_REGION (16).
        for i in 1..=(MAX_NOTICES_PER_REGION as u64) {
            board.post(sample_commission(i, 4, 10), 4).unwrap();
        }
        assert_eq!(board.len(), MAX_NOTICES_PER_REGION);
        assert_eq!(
            board.post(sample_commission(1, 4, 10), 4),
            Err(NoticeError::DuplicateNoticeId(1))
        );
        assert_eq!(
            board.post(sample_commission(99, 4, 10), 4),
            Err(NoticeError::BoardFull)
        );

        // Advancing to expiry day prunes expired cards automatically.
        assert_eq!(board.prune_expired(10), MAX_NOTICES_PER_REGION);
        assert!(board.is_empty());

        // Post out of order and confirm deterministic (posted_day, id) sorting.
        board.post(sample_commission(20, 12, 16), 12).unwrap();
        board.post(sample_commission(5, 11, 16), 12).unwrap();
        board.post(sample_commission(10, 12, 16), 12).unwrap();
        let ids: Vec<u64> = board.cards().iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![5, 10, 20]);
        assert!(board.validate().is_ok());

        let removed = board.remove(10).unwrap();
        assert_eq!(removed.id, 10);
        assert_eq!(board.len(), 2);

        let board_json = serde_json::to_string(&board).unwrap();
        assert_eq!(
            serde_json::from_str::<NoticeBoard>(&board_json).unwrap(),
            board
        );
        let bin = postcard_wire::to_allocvec(&board).unwrap();
        assert_eq!(
            postcard_wire::from_bytes::<NoticeBoard>(&bin).unwrap(),
            board
        );
    }

    #[test]
    fn checked_deserialize_rejects_invalid_cards_boards_and_parent_containers() {
        #[derive(Debug, Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ParentContainer {
            card: Option<NoticeCard>,
            #[serde(default)]
            board: NoticeBoard,
        }

        let valid = sample_commission(1, 3, 10);
        let valid_json = serde_json::to_string(&valid).unwrap();
        let valid_parent: ParentContainer =
            serde_json::from_str(&format!(r#"{{"card":{valid_json},"board":{{}}}}"#)).unwrap();
        assert_eq!(valid_parent.card, Some(valid));
        assert!(valid_parent.board.is_empty());

        // Direct serde_json::from_str rejects semantic invariant violations.
        let invalid_cases = [
            // Zero ID
            valid_json.replace(r#""id":1"#, r#""id":0"#),
            // Zero quantity on Commission
            valid_json.replace(r#""quantity":2"#, r#""quantity":0"#),
            // Quantity above MAX_NOTICE_QUANTITY
            valid_json.replace(r#""quantity":2"#, r#""quantity":100"#),
            // Quality above MAX_QUALITY
            valid_json.replace(r#""min_quality":60"#, r#""min_quality":101"#),
            // Zero price on commercial Commission
            valid_json.replace(r#""price_coins":120"#, r#""price_coins":0"#),
            // Price above MAX_NOTICE_PRICE_COINS
            valid_json.replace(r#""price_coins":120"#, r#""price_coins":1000001"#),
            // Non-positive duration (expiry_day <= posted_day)
            valid_json.replace(r#""expiry_day":10"#, r#""expiry_day":3"#),
            // Duration exceeding MAX_NOTICE_DURATION_DAYS
            valid_json.replace(r#""expiry_day":10"#, r#""expiry_day":18"#),
            // Unknown field rejected via deny_unknown_fields on RawNoticeCard
            valid_json.replace('}', r#","extra":"injected"}"#),
        ];
        for bad_json in &invalid_cases {
            assert!(
                serde_json::from_str::<NoticeCard>(bad_json).is_err(),
                "expected NoticeCard decode rejection for {bad_json}"
            );
            let wrapped = format!(r#"{{"card":{bad_json},"board":{{}}}}"#);
            assert!(
                serde_json::from_str::<ParentContainer>(&wrapped).is_err(),
                "expected parent container decode rejection for {bad_json}"
            );
            let board_wrapped = format!(r#"{{"cards":[{bad_json}]}}"#);
            assert!(
                serde_json::from_str::<NoticeBoard>(&board_wrapped).is_err(),
                "expected NoticeBoard decode rejection for {bad_json}"
            );
        }

        // Non-commercial TeaGathering with nonzero price or quantity rejected directly.
        let bad_tea = serde_json::to_string(&NoticeCard {
            id: 2,
            kind: NoticeKind::TeaGathering,
            author: NoticeAuthor::TownDesk,
            item: ItemKind::WayfarerRation,
            quantity: 1,
            min_quality: 0,
            price_coins: 10,
            region_id: sample_region(),
            origin_biome: None,
            posted_day: 3,
            expiry_day: 5,
        })
        .unwrap();
        assert!(serde_json::from_str::<NoticeCard>(&bad_tea).is_err());
        assert_eq!(
            NoticeCard::from_json(&bad_tea),
            Err(NoticeError::InvalidQuantity { quantity: 1 })
        );

        // MeibutsuWanted missing origin_biome rejected directly.
        let bad_meibutsu = serde_json::to_string(&NoticeCard {
            id: 3,
            kind: NoticeKind::MeibutsuWanted,
            author: NoticeAuthor::Player(1),
            item: ItemKind::HerbalTonic,
            quantity: 1,
            min_quality: 50,
            price_coins: 100,
            region_id: sample_region(),
            origin_biome: None,
            posted_day: 3,
            expiry_day: 6,
        })
        .unwrap();
        assert!(serde_json::from_str::<NoticeCard>(&bad_meibutsu).is_err());
        assert_eq!(
            NoticeCard::from_json(&bad_meibutsu),
            Err(NoticeError::MissingOriginBiome)
        );

        // NoticeBoard rejects duplicate IDs, capacity overflow, and unknown fields directly.
        let dup_board_json = format!(r#"{{"cards":[{valid_json},{valid_json}]}}"#);
        assert!(serde_json::from_str::<NoticeBoard>(&dup_board_json).is_err());
        let dup_parent = format!(r#"{{"card":null,"board":{dup_board_json}}}"#);
        assert!(serde_json::from_str::<ParentContainer>(&dup_parent).is_err());

        let too_many_cards: Vec<NoticeCard> = (1..=(MAX_NOTICES_PER_REGION as u64 + 1))
            .map(|id| sample_commission(id, 3, 10))
            .collect();
        let over_cap_json = format!(
            r#"{{"cards":{}}}"#,
            serde_json::to_string(&too_many_cards).unwrap()
        );
        assert!(serde_json::from_str::<NoticeBoard>(&over_cap_json).is_err());
        assert!(serde_json::from_str::<NoticeBoard>(r#"{"cards":[],"extra":1}"#).is_err());

        // Postcard decode also rejects invalid cards and invalid boards.
        let mut bad_card = valid;
        bad_card.price_coins = 0;
        let bad_card_bin = postcard_wire::to_allocvec(&bad_card).unwrap();
        assert!(postcard_wire::from_bytes::<NoticeCard>(&bad_card_bin).is_err());

        #[derive(Serialize)]
        struct UncheckedBoard {
            cards: Vec<NoticeCard>,
        }
        let dup_board_bin = postcard_wire::to_allocvec(&UncheckedBoard {
            cards: vec![valid, valid],
        })
        .unwrap();
        assert!(postcard_wire::from_bytes::<NoticeBoard>(&dup_board_bin).is_err());

        let over_cap_bin = postcard_wire::to_allocvec(&UncheckedBoard {
            cards: too_many_cards,
        })
        .unwrap();
        assert!(postcard_wire::from_bytes::<NoticeBoard>(&over_cap_bin).is_err());
    }

    fn arb_kind() -> impl Strategy<Value = NoticeKind> {
        prop::sample::select(&NoticeKind::ALL)
    }

    fn arb_item() -> impl Strategy<Value = ItemKind> {
        prop::sample::select(&[
            ItemKind::Reed,
            ItemKind::Clay,
            ItemKind::Ore,
            ItemKind::Pot,
            ItemKind::Blade,
            ItemKind::HerbalTonic,
            ItemKind::WayfarerRation,
            ItemKind::TeaLeaf,
        ])
    }

    fn arb_biome() -> impl Strategy<Value = OriginBiome> {
        prop::sample::select(&OriginBiome::ALL)
    }

    proptest! {
        #[test]
        fn valid_notice_cards_always_roundtrip_json_and_postcard(
            id in 1u64..=u64::MAX,
            kind in arb_kind(),
            item in arb_item(),
            qty_raw in 1u16..=MAX_NOTICE_QUANTITY,
            min_quality in 0u8..=MAX_QUALITY,
            price_raw in 1u64..=MAX_NOTICE_PRICE_COINS,
            seed in any::<u64>(),
            rx in any::<i32>(),
            rz in any::<i32>(),
            biome in arb_biome(),
            posted_day in 0u64..=(u64::MAX - MAX_NOTICE_DURATION_DAYS),
            duration in 1u64..=MAX_NOTICE_DURATION_DAYS,
        ) {
            let quantity = if kind.uses_quantity() { qty_raw } else { 0 };
            let price_coins = if kind.forbids_price() { 0 } else { price_raw };
            let origin_biome = if matches!(kind, NoticeKind::MeibutsuWanted) {
                Some(biome)
            } else {
                None
            };
            let card = NoticeCard {
                id,
                kind,
                author: NoticeAuthor::Player(7),
                item,
                quantity,
                min_quality,
                price_coins,
                region_id: RegionId { seed, x: rx, z: rz },
                origin_biome,
                posted_day,
                expiry_day: posted_day + duration,
            };
            prop_assert!(card.validate().is_ok());
            let json = serde_json::to_string(&card).unwrap();
            prop_assert!(json.len() <= MAX_NOTICE_JSON_BYTES);
            prop_assert_eq!(NoticeCard::from_json(&json).unwrap(), card);
            let bin = postcard_wire::to_allocvec(&card).unwrap();
            prop_assert_eq!(postcard_wire::from_bytes::<NoticeCard>(&bin).unwrap(), card);
        }
    }
}
