//! Items, their maker history and the skills that practice improves.
use crate::{Biome, BuildingKind};
use serde::{Deserialize, Serialize};

/// Items one actor can carry. Each item takes one slot.
pub const INVENTORY_SLOTS: usize = 16;
pub const MAX_SKILL_LEVEL: u8 = 5;
/// Total practice needed to reach each level, from level one.
const LEVEL_XP: [u32; MAX_SKILL_LEVEL as usize] = [2, 5, 9, 14, 20];
/// Ground covered on foot for one point of athletics practice.
pub const ATHLETICS_MM_PER_XP: u32 = 25_000;
pub const MAX_QUALITY: u8 = 100;
const BASE_QUALITY: u8 = 30;
const QUALITY_PER_LEVEL: u8 = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Skill {
    Foraging,
    Smithing,
    Pottery,
    Athletics,
}

/// Practice counts per [`Skill`]. Levels are derived, never stored.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skills {
    xp: [u32; 4],
    /// Ground covered since the last point of athletics practice.
    stride_mm: u32,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemKind {
    Reed,
    Clay,
    Ore,
    Pot,
    Blade,
}

/// Where an item is made, the skill it trains and the materials it consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipe {
    pub station: BuildingKind,
    pub skill: Skill,
    pub inputs: [ItemKind; 2],
}

impl ItemKind {
    /// None for raw materials.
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
            Self::Reed | Self::Clay | Self::Ore => None,
        }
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

/// Who made an item, when and how well. `maker_id` is the maker's actor slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftedProvenance {
    pub maker_id: usize,
    pub tick_crafted: u64,
    pub quality: u8,
    pub skill_level: u8,
}

/// Raw materials carry no provenance. Crafted items always do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub kind: ItemKind,
    pub provenance: Option<CraftedProvenance>,
}

impl Item {
    pub fn raw(kind: ItemKind) -> Self {
        Self {
            kind,
            provenance: None,
        }
    }

    /// Whether this item could exist at `tick` in a world with `makers` actors.
    pub fn valid(&self, makers: usize, tick: u64) -> bool {
        match self.provenance {
            None => self.kind.recipe().is_none(),
            Some(made) => {
                self.kind.recipe().is_some()
                    && made.maker_id < makers
                    && made.tick_crafted <= tick
                    && made.skill_level <= MAX_SKILL_LEVEL
                    && made.quality == quality(made.skill_level)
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
        let recipe = kind.recipe().ok_or("Not a craftable item")?;
        let [a, b] = self.inputs(recipe.inputs).ok_or("Missing materials")?;
        self.items.remove(a.max(b));
        self.items.remove(a.min(b));
        let skill_level = skill_level.min(MAX_SKILL_LEVEL);
        let item = Item {
            kind,
            provenance: Some(CraftedProvenance {
                maker_id,
                tick_crafted,
                quality: quality(skill_level),
                skill_level,
            }),
        };
        self.items.push(item);
        Ok(item)
    }

    pub fn valid(&self, makers: usize, tick: u64) -> bool {
        self.items.len() <= INVENTORY_SLOTS && self.items.iter().all(|i| i.valid(makers, tick))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                maker_id: 3,
                tick_crafted: 90,
                quality: 58,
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
    fn items_have_a_stable_wire_form() {
        let mut bag = Inventory::default();
        bag.add(Item::raw(ItemKind::Clay)).unwrap();
        bag.add(Item::raw(ItemKind::Reed)).unwrap();
        bag.craft(ItemKind::Pot, 1, 7, 0).unwrap();
        let wire = r#"{"items":[{"kind":"Pot","provenance":{"maker_id":1,"tick_crafted":7,"quality":30,"skill_level":0}}]}"#;
        assert_eq!(serde_json::to_string(&bag).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Inventory>(wire).unwrap(), bag);
    }
}
