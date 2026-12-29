//! Items, their maker history and the skills that practice improves.
use crate::{Biome, BuildingKind, CraftStamp, LotId, RulesRegistry};
use serde::{Deserialize, Serialize};

/// Items one actor can carry. Each item takes one slot.
pub const INVENTORY_SLOTS: usize = 16;
pub const MAX_SKILL_LEVEL: u8 = 5;
/// Total practice needed to reach each level, from level one.
const LEVEL_XP: [u32; MAX_SKILL_LEVEL as usize] = [2, 5, 9, 14, 20];
/// Ground covered on foot for one point of athletics practice.
pub const ATHLETICS_MM_PER_XP: u32 = 25_000;
pub const MAX_QUALITY: u8 = 100;
pub const MAX_PURITY: u8 = 100;
const BASE_QUALITY: u8 = 30;
const QUALITY_PER_LEVEL: u8 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Skill {
    Foraging,
    Smithing,
    Pottery,
    Athletics,
    Alchemy,
    Cooking,
}

/// Practice counts per [`Skill`]. Levels are derived, never stored.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skills {
    // Retain the four-value JSON representation (and digest) until a new
    // discipline earns XP. The zone protocol always sends all six values.
    #[serde(with = "practice")]
    xp: [u32; 6],
    /// Ground covered since the last point of athletics practice.
    stride_mm: u32,
}

mod practice {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub fn serialize<S: Serializer>(xp: &[u32; 6], s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() && xp[4..] == [0, 0] {
            xp[..4].serialize(s)
        } else {
            xp.serialize(s)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u32; 6], D::Error> {
        if !d.is_human_readable() {
            return Deserialize::deserialize(d);
        }
        match *Vec::<u32>::deserialize(d)?.as_slice() {
            [a, b, c, d] => Ok([a, b, c, d, 0, 0]),
            [a, b, c, d, e, f] => Ok([a, b, c, d, e, f]),
            _ => Err(D::Error::custom("Expected four or six skill values")),
        }
    }
}

impl Skills {
    pub fn xp(&self, skill: Skill) -> u32 {
        self.xp[skill as usize]
    }

    pub fn level(&self, skill: Skill) -> u8 {
        let xp = self.xp(skill);
        LEVEL_XP.iter().filter(|&&needed| xp >= needed).count() as u8
    }

    /// One finished action in this skill.
    pub fn practise(&mut self, skill: Skill) {
        let xp = &mut self.xp[skill as usize];
        *xp = xp.saturating_add(1);
    }

    /// Ground actually covered on foot this tick.
    pub fn travel(&mut self, mm: u32) {
        let total = self.stride_mm + mm.min(ATHLETICS_MM_PER_XP);
        if total >= ATHLETICS_MM_PER_XP {
            self.practise(Skill::Athletics);
        }
        self.stride_mm = total % ATHLETICS_MM_PER_XP;
    }

    pub fn valid(&self) -> bool {
        self.stride_mm < ATHLETICS_MM_PER_XP
    }
}

/// Quality of an item crafted at this skill level.
pub fn quality(skill_level: u8) -> u8 {
    BASE_QUALITY + QUALITY_PER_LEVEL * skill_level.min(MAX_SKILL_LEVEL)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ItemKind {
    Reed,
    Clay,
    Ore,
    Pot,
    Blade,
    HerbalTonic,
    WayfarerRation,
    /// Leaf picked from a tended tea plot. Appended, so older kinds keep their
    /// postcard discriminants. The ground never yields it and no recipe makes
    /// or consumes it.
    TeaLeaf,
}

/// Where an item is made, the skill it trains and the materials it consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipe {
    pub station: BuildingKind,
    pub skill: Skill,
    pub inputs: [ItemKind; 2],
}

impl ItemKind {
    pub const RECIPES: [Self; 4] = [
        Self::Pot,
        Self::Blade,
        Self::HerbalTonic,
        Self::WayfarerRation,
    ];

    pub fn consumable(self) -> bool {
        matches!(self, Self::HerbalTonic | Self::WayfarerRation)
    }

    /// None for raw materials, tea leaf included.
    pub fn recipe(self) -> Option<Recipe> {
        match self {
            Self::Pot => Some(Recipe {
                station: BuildingKind::Cottage,
                skill: Skill::Pottery,
                inputs: [Self::Clay, Self::Reed],
            }),
            Self::Blade => Some(Recipe {
                station: BuildingKind::Forge,
                skill: Skill::Smithing,
                inputs: [Self::Ore, Self::Reed],
            }),
            Self::HerbalTonic => Some(Recipe {
                station: BuildingKind::Cottage,
                skill: Skill::Alchemy,
                inputs: [Self::Reed, Self::Clay],
            }),
            Self::WayfarerRation => Some(Recipe {
                station: BuildingKind::Cottage,
                skill: Skill::Cooking,
                inputs: [Self::Reed, Self::Reed],
            }),
            Self::Reed | Self::Clay | Self::Ore | Self::TeaLeaf => None,
        }
    }

    /// Whether this raw material lies on open ground. The stall hands these out
    /// by kind alone. Tea leaf carries the grade of the plot that grew it.
    pub fn gatherable(self) -> bool {
        matches!(self, Self::Reed | Self::Clay | Self::Ore)
    }

    /// The raw material found on this ground.
    pub fn gathered(biome: Biome) -> Self {
        match biome {
            Biome::Grass => Self::Reed,
            Biome::Dirt => Self::Clay,
            Biome::Rock | Biome::Snow => Self::Ore,
        }
    }
}

pub const MAX_STREAK: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityTier {
    Standard,
    Masterwork,
    Legendary,
}

/// Player slots and resident lots are separate namespaces. The lot includes
/// the world seed and both coordinates, even after the item crosses a border.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Maker {
    Actor(usize),
    Resident(LotId),
}

impl PartialEq<usize> for Maker {
    fn eq(&self, actor: &usize) -> bool {
        *self == Self::Actor(*actor)
    }
}

impl std::fmt::Display for Maker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Actor(slot) => write!(f, "{slot}"),
            Self::Resident(lot) => write!(
                f,
                "resident ({}, {}) #{}",
                lot.region.x, lot.region.z, lot.slot
            ),
        }
    }
}

// Preserve numeric player ids in old JSON and binary owner snapshots.
// Binary tuples have no length prefix. Only the reserved non-player id
// introduces a second value (the resident lot).
impl Serialize for Maker {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Actor(slot) if !s.is_human_readable() && u64::try_from(*slot) == Ok(u64::MAX) => {
                Err(serde::ser::Error::custom(
                    "actor id reserved for resident provenance",
                ))
            }
            Self::Actor(slot) => slot.serialize(s),
            Self::Resident(lot) if s.is_human_readable() => lot.serialize(s),
            Self::Resident(lot) => (u64::MAX, lot).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Maker {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, SeqAccess, Visitor};
        if d.is_human_readable() {
            #[derive(Deserialize)]
            #[serde(untagged)]
            enum Id {
                Actor(usize),
                Resident(LotId),
            }
            return Ok(match Id::deserialize(d)? {
                Id::Actor(slot) => Self::Actor(slot),
                Id::Resident(lot) => Self::Resident(lot),
            });
        }
        struct Binary;
        impl<'de> Visitor<'de> for Binary {
            type Value = Maker;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an actor slot or a tagged resident lot")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Maker, A::Error> {
                let id: u64 = seq
                    .next_element()?
                    .ok_or_else(|| A::Error::invalid_length(0, &self))?;
                if id == u64::MAX {
                    Ok(Maker::Resident(
                        seq.next_element()?
                            .ok_or_else(|| A::Error::invalid_length(1, &self))?,
                    ))
                } else {
                    usize::try_from(id)
                        .map(Maker::Actor)
                        .map_err(A::Error::custom)
                }
            }
        }
        d.deserialize_tuple(2, Binary)
    }
}

/// Who made an item, when and how well.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftedProvenance {
    pub maker_id: Maker,
    pub tick_crafted: u64,
    pub quality: u8,
    pub skill_level: u8,
    /// Consecutive completions for actors, lifetime output for residents. Zero on old stamps.
    #[serde(default)]
    pub streak: u8,
}

impl CraftedProvenance {
    pub fn tier(self) -> QualityTier {
        match (self.skill_level, self.streak) {
            (MAX_SKILL_LEVEL, MAX_STREAK) => QualityTier::Legendary,
            (3.., 3..) => QualityTier::Masterwork,
            _ => QualityTier::Standard,
        }
    }
}

// Omit legacy zero streaks only in JSON. Binary messages have fixed fields.
impl Serialize for CraftedProvenance {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let include = !s.is_human_readable() || self.streak != 0;
        let mut stamp = s.serialize_struct("CraftedProvenance", 4 + usize::from(include))?;
        stamp.serialize_field("maker_id", &self.maker_id)?;
        stamp.serialize_field("tick_crafted", &self.tick_crafted)?;
        stamp.serialize_field("quality", &self.quality)?;
        stamp.serialize_field("skill_level", &self.skill_level)?;
        if include {
            stamp.serialize_field("streak", &self.streak)?;
        }
        stamp.end()
    }
}

/// Raw materials carry no provenance. Crafted items always do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub kind: ItemKind,
    pub provenance: Option<CraftedProvenance>,
    /// Material or crafted purity in `0..=100`. Omitted in JSON when zero;
    /// always encoded in binary messages.
    #[serde(default)]
    pub purity: u8,
    /// Optional versioned craft stamp validated against the active rules
    /// registry. Raw items never carry a craft stamp. Omitted in JSON when
    /// `None`; always encoded in binary messages.
    #[serde(default)]
    pub craft_stamp: Option<CraftStamp>,
}

// Omit default purity and absent craft stamps only in human-readable JSON.
// Positional binary messages (postcard) always serialize every field in order.
impl Serialize for Item {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let include_purity = !s.is_human_readable() || self.purity != 0;
        let include_stamp = !s.is_human_readable() || self.craft_stamp.is_some();
        let fields = 2 + usize::from(include_purity) + usize::from(include_stamp);
        let mut item = s.serialize_struct("Item", fields)?;
        item.serialize_field("kind", &self.kind)?;
        item.serialize_field("provenance", &self.provenance)?;
        if include_purity {
            item.serialize_field("purity", &self.purity)?;
        }
        if include_stamp {
            item.serialize_field("craft_stamp", &self.craft_stamp)?;
        }
        item.end()
    }
}

impl Item {
    /// Stamp a completed recipe with the pre-practice skill level.
    pub fn crafted(
        kind: ItemKind,
        maker_id: Maker,
        tick_crafted: u64,
        skill_level: u8,
        streak: u8,
    ) -> Self {
        let skill_level = skill_level.min(MAX_SKILL_LEVEL);
        Self {
            kind,
            provenance: Some(CraftedProvenance {
                maker_id,
                tick_crafted,
                quality: quality(skill_level),
                skill_level,
                streak: streak.min(MAX_STREAK),
            }),
            purity: 0,
            craft_stamp: None,
        }
    }

    /// Stamp a completed recipe with explicit purity and a versioned [`CraftStamp`].
    pub fn crafted_stamped(
        kind: ItemKind,
        maker_id: Maker,
        tick_crafted: u64,
        skill_level: u8,
        streak: u8,
        purity: u8,
        craft_stamp: CraftStamp,
    ) -> Self {
        let mut item = Self::crafted(kind, maker_id, tick_crafted, skill_level, streak);
        item.purity = purity.min(MAX_PURITY);
        item.craft_stamp = Some(craft_stamp);
        item
    }

    pub fn raw(kind: ItemKind) -> Self {
        Self {
            kind,
            provenance: None,
            purity: 0,
            craft_stamp: None,
        }
    }

    /// Raw material with explicit purity in `0..=100`. Keeps `provenance: None`
    /// so existing raw-item checks remain intact.
    pub fn raw_with_purity(kind: ItemKind, purity: u8) -> Self {
        Self {
            kind,
            provenance: None,
            purity: purity.min(MAX_PURITY),
            craft_stamp: None,
        }
    }

    /// Whether this item could exist at `tick` in a world with `makers` actors
    /// under the built-in rules registry.
    pub fn valid(&self, makers: usize, tick: u64) -> bool {
        self.valid_with_rules(makers, tick, RulesRegistry::builtin())
    }

    /// Whether this item could exist at `tick` under `registry`.
    pub fn valid_with_rules(&self, makers: usize, tick: u64, registry: &RulesRegistry) -> bool {
        if self.purity > MAX_PURITY {
            return false;
        }
        match self.provenance {
            None => self.kind.recipe().is_none() && self.craft_stamp.is_none(),
            Some(made) => {
                self.kind.recipe().is_some()
                    && match made.maker_id {
                        Maker::Actor(slot) => slot < makers,
                        Maker::Resident(_) => {
                            made.tick_crafted > 0
                                && made
                                    .tick_crafted
                                    .is_multiple_of(u64::from(crate::TICKS_PER_SECOND))
                                && made.streak > 0
                                && matches!(self.kind, ItemKind::Pot | ItemKind::Blade)
                        }
                    }
                    && made.tick_crafted <= tick
                    && made.skill_level <= MAX_SKILL_LEVEL
                    && made.streak <= MAX_STREAK
                    && made.quality == quality(made.skill_level)
                    && self
                        .craft_stamp
                        .is_none_or(|stamp| stamp.valid(self.kind, registry))
            }
        }
    }
}

/// Slots are ordered oldest first. Taking an item closes the gap.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    items: Vec<Item>,
}

impl Inventory {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn is_full(&self) -> bool {
        self.items.len() >= INVENTORY_SLOTS
    }

    pub fn add(&mut self, item: Item) -> Result<(), &'static str> {
        if self.is_full() {
            return Err("Inventory full");
        }
        self.items.push(item);
        Ok(())
    }

    pub fn take(&mut self, slot: usize) -> Option<Item> {
        (slot < self.items.len()).then(|| self.items.remove(slot))
    }

    /// The oldest slot holding each input. Two equal inputs need two slots.
    fn inputs(&self, [first, second]: [ItemKind; 2]) -> Option<[usize; 2]> {
        let a = self.items.iter().position(|item| item.kind == first)?;
        let b = (0..self.items.len()).find(|&i| i != a && self.items[i].kind == second)?;
        Some([a, b])
    }

    pub fn can_craft(&self, kind: ItemKind) -> bool {
        kind.recipe()
            .is_some_and(|recipe| self.inputs(recipe.inputs).is_some())
    }

    /// Consume the recipe's materials and add the stamped item.
    pub fn craft(
        &mut self,
        kind: ItemKind,
        maker_id: usize,
        tick_crafted: u64,
        skill_level: u8,
    ) -> Result<Item, &'static str> {
        self.craft_in_streak(kind, maker_id, tick_crafted, skill_level, 0)
    }

    pub fn craft_in_streak(
        &mut self,
        kind: ItemKind,
        maker_id: usize,
        tick_crafted: u64,
        skill_level: u8,
        streak: u8,
    ) -> Result<Item, &'static str> {
        let recipe = kind.recipe().ok_or("Not a craftable item")?;
        let [a, b] = self.inputs(recipe.inputs).ok_or("Missing materials")?;
        self.items.remove(a.max(b));
        self.items.remove(a.min(b));
        let item = Item::crafted(
            kind,
            Maker::Actor(maker_id),
            tick_crafted,
            skill_level,
            streak,
        );
        self.items.push(item);
        Ok(item)
    }

    pub fn valid(&self, makers: usize, tick: u64) -> bool {
        self.valid_with_rules(makers, tick, RulesRegistry::builtin())
    }

    pub fn valid_with_rules(&self, makers: usize, tick: u64, registry: &RulesRegistry) -> bool {
        self.items.len() <= INVENTORY_SLOTS
            && self
                .items
                .iter()
                .all(|i| i.valid_with_rules(makers, tick, registry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resident_stamps_require_whole_seconds_positive_streak_and_stall_wares() {
        use ItemKind::{Blade, HerbalTonic, Pot, WayfarerRation};

        let resident = Maker::Resident(LotId {
            region: crate::RegionId {
                seed: 42,
                x: 0,
                z: 0,
            },
            slot: 1,
        });
        let ticks = [0, 59, 60, 61, 119, 120, 180];
        for maker in [Maker::Actor(0), resident] {
            for kind in [Pot, Blade, HerbalTonic, WayfarerRation] {
                for streak in [0, 1] {
                    let expected = match (maker, kind, streak) {
                        (Maker::Actor(_), _, _) => [true, true, true, true, true, true, false],
                        (Maker::Resident(_), Pot | Blade, 1) => {
                            [false, false, true, false, false, true, false]
                        }
                        _ => [false; 7],
                    };
                    for (tick, valid) in ticks.into_iter().zip(expected) {
                        let item = Item::crafted(kind, maker, tick, 2, streak);
                        assert_eq!(
                            item.valid(1, 120),
                            valid,
                            "{maker:?} {kind:?} streak={streak} tick={tick}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn tea_leaf_is_an_appended_raw_kind_that_the_ground_never_yields() {
        use ItemKind::*;
        let kinds = [
            Reed,
            Clay,
            Ore,
            Pot,
            Blade,
            HerbalTonic,
            WayfarerRation,
            TeaLeaf,
        ];
        for (tag, kind) in (0u8..).zip(kinds) {
            assert_eq!(
                crate::chronicle::postcard_wire::to_allocvec(&kind).unwrap(),
                [tag],
                "{kind:?}"
            );
        }
        assert_eq!(serde_json::to_string(&TeaLeaf).unwrap(), "\"TeaLeaf\"");
        assert!(TeaLeaf.recipe().is_none() && !TeaLeaf.consumable());
        assert!(!ItemKind::RECIPES.contains(&TeaLeaf));
        for biome in [Biome::Grass, Biome::Dirt, Biome::Rock, Biome::Snow] {
            assert!(ItemKind::gathered(biome).gatherable());
        }
        assert_eq!(
            kinds.into_iter().filter(|kind| kind.gatherable()).count(),
            3
        );
    }

    #[test]
    fn practice_raises_levels_and_quality_to_a_cap() {
        let mut skills = Skills::default();
        let mut levels = Vec::new();
        for _ in 0..25 {
            skills.practise(Skill::Smithing);
            levels.push(skills.level(Skill::Smithing));
        }
        assert_eq!(levels[..2], [0, 1]);
        assert_eq!(levels[4], 2);
        assert_eq!(levels[19..], [MAX_SKILL_LEVEL; 6]);
        assert!(levels.is_sorted());
        assert_eq!(skills.level(Skill::Pottery), 0);
        assert_eq!((quality(0), quality(1), quality(5)), (30, 44, MAX_QUALITY));
        assert_eq!(quality(u8::MAX), MAX_QUALITY);
    }

    #[test]
    fn athletics_counts_ground_covered() {
        let mut skills = Skills::default();
        for _ in 0..ATHLETICS_MM_PER_XP / 75 {
            skills.travel(75);
        }
        assert_eq!(skills.xp(Skill::Athletics), 0);
        skills.travel(75);
        assert_eq!(skills.xp(Skill::Athletics), 1);
        assert!(skills.valid());
        skills.travel(u32::MAX);
        assert_eq!(skills.xp(Skill::Athletics), 2);
        assert!(skills.valid());
    }

    #[test]
    fn crafting_consumes_materials_and_stamps_the_maker() {
        let mut bag = Inventory::default();
        assert_eq!(
            bag.craft(ItemKind::Reed, 0, 0, 0),
            Err("Not a craftable item")
        );
        bag.add(Item::raw(ItemKind::Reed)).unwrap();
        bag.add(Item::raw(ItemKind::Ore)).unwrap();
        assert!(!bag.can_craft(ItemKind::Pot));
        assert_eq!(bag.craft(ItemKind::Pot, 0, 0, 0), Err("Missing materials"));
        assert_eq!(bag.items().len(), 2);
        let blade = bag.craft(ItemKind::Blade, 3, 90, 2).unwrap();
        assert_eq!(bag.items(), [blade]);
        assert_eq!(
            blade.provenance,
            Some(CraftedProvenance {
                maker_id: Maker::Actor(3),
                tick_crafted: 90,
                quality: 58,
                streak: 0,
                skill_level: 2
            })
        );
        assert!(blade.valid(4, 90));
        // Unknown makers, items from the future and unearned quality are forgeries.
        assert!(!blade.valid(3, 90));
        assert!(!blade.valid(4, 89));
        let mut forged = blade;
        forged.provenance.as_mut().unwrap().quality = MAX_QUALITY;
        assert!(!forged.valid(4, 90));
        assert!(!Item::raw(ItemKind::Blade).valid(4, 90));
        assert_eq!(bag.take(1), None);
        assert_eq!(bag.take(0), Some(blade));
    }

    #[test]
    fn a_full_inventory_refuses_more() {
        let mut bag = Inventory::default();
        for _ in 0..INVENTORY_SLOTS {
            bag.add(Item::raw(ItemKind::Clay)).unwrap();
        }
        assert!(bag.is_full() && bag.valid(0, 0));
        assert_eq!(bag.add(Item::raw(ItemKind::Clay)), Err("Inventory full"));
    }

    #[test]
    fn full_pack_crafts_once_without_duplicating_or_losing_other_slots() {
        let mut bag = Inventory::default();
        bag.add(Item::raw(ItemKind::Reed)).unwrap();
        for _ in 1..INVENTORY_SLOTS {
            bag.add(Item::raw(ItemKind::Ore)).unwrap();
        }
        let full = bag.clone();
        for _ in 0..256 {
            assert_eq!(bag.add(Item::raw(ItemKind::Reed)), Err("Inventory full"));
            assert_eq!(bag.take(usize::MAX), None);
        }
        assert_eq!(bag, full);
        let blade = bag.craft(ItemKind::Blade, 0, 1, u8::MAX).unwrap();
        assert_eq!(bag.items().last(), Some(&blade));
        assert_eq!(bag.items().len(), INVENTORY_SLOTS - 1);
        assert!(bag.valid(1, 1));
        let after = bag.clone();
        assert_eq!(
            bag.craft(ItemKind::Blade, 0, 1, 0),
            Err("Missing materials")
        );
        assert_eq!(bag, after);
    }

    #[test]
    fn taking_one_blade_preserves_ordered_provenance() {
        let cases = [
            (0, (0, 30), [(1, 60), (0, 90)]),
            (1, (1, 60), [(0, 30), (0, 90)]),
            (2, (0, 90), [(0, 30), (1, 60)]),
        ];
        for (slot, removed, surviving) in cases {
            let mut bag = Inventory::default();
            for (m, t) in [(0, 30), (1, 60), (0, 90)] {
                bag.add(Item::crafted(ItemKind::Blade, Maker::Actor(m), t, 2, 0))
                    .unwrap();
            }
            let taken = bag.take(slot).unwrap();
            let row = |item: &Item| {
                let made = item.provenance.unwrap();
                (item.kind, made.maker_id, made.tick_crafted)
            };
            let expected = |(m, t)| (ItemKind::Blade, Maker::Actor(m), t);
            assert_eq!(row(&taken), expected(removed), "slot {slot}");
            assert_eq!(
                bag.items().iter().map(row).collect::<Vec<_>>(),
                surviving.map(expected),
                "slot {slot}"
            );
        }
    }

    #[test]
    fn legacy_skills_keep_their_checkpoint_bytes_until_new_practice() {
        let old = r#"{"xp":[1,2,3,4],"stride_mm":12}"#;
        let mut skills: Skills = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&skills).unwrap(), old);
        assert_eq!(skills.xp(Skill::Athletics), 4);
        assert_eq!(skills.xp(Skill::Cooking), 0);
        skills.practise(Skill::Alchemy);
        let bytes = serde_json::to_vec(&skills).unwrap();
        assert_eq!(serde_json::from_slice::<Skills>(&bytes).unwrap(), skills);
    }

    #[test]
    fn items_have_a_stable_wire_form() {
        let mut bag = Inventory::default();
        bag.add(Item::raw(ItemKind::Clay)).unwrap();
        bag.add(Item::raw(ItemKind::Reed)).unwrap();
        bag.craft(ItemKind::Pot, 1, 7, 0).unwrap();
        let wire = r#"{"items":[{"kind":"Pot","provenance":{"maker_id":1,"tick_crafted":7,"quality":30,"skill_level":0}}]}"#;
        assert_eq!(serde_json::to_string(&bag).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Inventory>(wire).unwrap(), bag);
    }

    #[test]
    fn item_purity_and_versioned_craft_stamp_validate_and_preserve_raw_provenance() {
        let reg = RulesRegistry::builtin();
        let leaf = Item::raw_with_purity(ItemKind::TeaLeaf, 85);
        assert!(leaf.valid(0, 0));
        assert_eq!(
            serde_json::from_str::<Item>(&serde_json::to_string(&leaf).unwrap()).unwrap(),
            leaf
        );
        let raw_pure = Item::raw_with_purity(ItemKind::Ore, 85);
        assert_eq!(raw_pure.provenance, None);
        assert_eq!(raw_pure.purity, 85);
        assert_eq!(raw_pure.craft_stamp, None);
        assert!(raw_pure.valid(1, 0));
        let raw_json = serde_json::to_string(&raw_pure).unwrap();
        assert_eq!(raw_json, r#"{"kind":"Ore","provenance":null,"purity":85}"#);
        assert_eq!(serde_json::from_str::<Item>(&raw_json).unwrap(), raw_pure);

        // Purity > 100 is rejected.
        let mut bad_purity = raw_pure;
        bad_purity.purity = MAX_PURITY + 1;
        assert!(!bad_purity.valid(1, 0));

        // Raw item with a craft stamp is rejected.
        let blade_stamp = CraftStamp::new(crate::RECIPE_BLADE, crate::DISCIPLINE_SMITHING, reg);
        let mut forged_raw = raw_pure;
        forged_raw.craft_stamp = Some(blade_stamp);
        assert!(!forged_raw.valid(1, 0));

        // Stamped crafted item validates cleanly and round-trips JSON.
        let stamped =
            Item::crafted_stamped(ItemKind::Blade, Maker::Actor(0), 120, 2, 1, 72, blade_stamp);
        assert!(stamped.valid(1, 120));
        let stamped_json = serde_json::to_string(&stamped).unwrap();
        assert!(stamped_json.contains(r#""purity":72"#));
        assert!(stamped_json.contains(r#""craft_stamp":"#));
        assert_eq!(
            serde_json::from_str::<Item>(&stamped_json).unwrap(),
            stamped
        );

        // Wrong version, mismatched recipe output, wrong discipline, or wrong digest prefix fail.
        let mut bad_ver = stamped;
        bad_ver.craft_stamp.as_mut().unwrap().version = 2;
        assert!(!bad_ver.valid(1, 120));

        let mut wrong_recipe = stamped;
        wrong_recipe.craft_stamp.as_mut().unwrap().recipe_id = crate::RECIPE_POT;
        assert!(!wrong_recipe.valid(1, 120));

        let mut wrong_disc = stamped;
        wrong_disc.craft_stamp.as_mut().unwrap().discipline = crate::DISCIPLINE_ALCHEMY;
        assert!(!wrong_disc.valid(1, 120));

        let mut wrong_digest = stamped;
        wrong_digest
            .craft_stamp
            .as_mut()
            .unwrap()
            .rules_digest_prefix[0] ^= 0xff;
        assert!(!wrong_digest.valid(1, 120));
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            failure_persistence: None,
            ..proptest::prelude::ProptestConfig::default()
        })]
        #[test]
        fn proptest_raw_item_purity_stays_bounded_and_roundtrips(purity in 0u8..=255u8) {
            let item = Item::raw_with_purity(ItemKind::Clay, purity);
            proptest::prop_assert!(item.purity <= MAX_PURITY);
            proptest::prop_assert_eq!(item.provenance, None);
            proptest::prop_assert_eq!(item.craft_stamp, None);
            proptest::prop_assert!(item.valid(1, 0));
            let json = serde_json::to_string(&item).unwrap();
            if item.purity == 0 {
                proptest::prop_assert!(!json.contains("purity"));
            } else {
                proptest::prop_assert!(json.contains("purity"));
            }
            let decoded: Item = serde_json::from_str(&json).unwrap();
            proptest::prop_assert_eq!(decoded, item);
        }
    }
}
