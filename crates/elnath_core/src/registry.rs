//! Validated runtime rules registry, frozen MVP IDs, bounded character
//! disciplines, and canonical BLAKE3 `rules_digest` computation.
use crate::{BuildingKind, CRAFT_TICKS, ItemKind, MAX_PURITY, MAX_STAMINA, TICKS_PER_SECOND};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::OnceLock;

pub const RULES_REGISTRY_SCHEMA: u32 = 1;
pub const MAX_DISCIPLINES: usize = 64;
pub const MAX_CHARACTER_DISCIPLINES: usize = MAX_DISCIPLINES;
pub const MAX_CLASSES: usize = 128;
pub const MAX_RECIPES: usize = 256;
pub const MAX_SKILL_PRIMITIVES: usize = 256;
pub const MAX_REGISTRY_JSON_BYTES: usize = 256 * 1024;
pub const MAX_SLUG_BYTES: usize = 64;
pub const MAX_DISCIPLINE_LEVEL: u8 = 100;
pub const MAX_CLASS_TIER: u8 = 10;
pub const MAX_CLASS_REQUIREMENTS: usize = 16;
pub const MAX_CLASS_UNLOCKS: usize = 32;
pub const MAX_RECIPE_INPUTS: usize = 8;
pub const MAX_PRIMITIVE_COOLDOWN_TICKS: u16 = 60 * TICKS_PER_SECOND as u16;
pub const CRAFT_STAMP_VERSION: u16 = 1;

const RULES_DIGEST_DOMAIN: &[u8] = b"elnath rules registry v1\0";

/// Canonical 32-byte BLAKE3 digest of a validated [`RulesRegistry`].
pub type RulesDigest = [u8; 32];
pub const ZERO_RULES_DIGEST: RulesDigest = [0; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DisciplineId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ClassId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RecipeId(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SkillPrimitiveId(pub u16);

// Frozen MVP core discipline IDs.
pub const DISCIPLINE_FORAGING: DisciplineId = DisciplineId(1);
pub const DISCIPLINE_SMITHING: DisciplineId = DisciplineId(2);
pub const DISCIPLINE_ALCHEMY: DisciplineId = DisciplineId(3);
pub const DISCIPLINE_COMBAT: DisciplineId = DisciplineId(4);
/// Data-only extension discipline proving non-combat creative playstyles need
/// no enum edits or hard-coded skill array slots.
pub const DISCIPLINE_HAIRSTYLING: DisciplineId = DisciplineId(5);

pub const MVP_DISCIPLINES: [DisciplineId; 5] = [
    DISCIPLINE_FORAGING,
    DISCIPLINE_SMITHING,
    DISCIPLINE_ALCHEMY,
    DISCIPLINE_COMBAT,
    DISCIPLINE_HAIRSTYLING,
];

// Frozen MVP class IDs: 2 starter Tier-1 classes + 1 Tier-2 advancement class.
pub const CLASS_VANGUARD: ClassId = ClassId(1);
pub const CLASS_ARTISAN: ClassId = ClassId(2);
pub const CLASS_BLADESMITH: ClassId = ClassId(3);

pub const MVP_CLASSES: [ClassId; 3] = [CLASS_VANGUARD, CLASS_ARTISAN, CLASS_BLADESMITH];

// Frozen MVP recipe IDs.
pub const RECIPE_POT: RecipeId = RecipeId(1);
pub const RECIPE_BLADE: RecipeId = RecipeId(2);
pub const RECIPE_HERBAL_TONIC: RecipeId = RecipeId(3);
pub const RECIPE_WAYFARER_RATION: RecipeId = RecipeId(4);

pub const MVP_RECIPES: [RecipeId; 4] = [
    RECIPE_POT,
    RECIPE_BLADE,
    RECIPE_HERBAL_TONIC,
    RECIPE_WAYFARER_RATION,
];

// Frozen MVP skill primitive IDs for P1-A..D.
pub const PRIMITIVE_LIGHT_STRIKE: SkillPrimitiveId = SkillPrimitiveId(1);
pub const PRIMITIVE_HEAVY_STRIKE: SkillPrimitiveId = SkillPrimitiveId(2);
pub const PRIMITIVE_GUARD_STANCE: SkillPrimitiveId = SkillPrimitiveId(3);
pub const PRIMITIVE_FORAGE_HARVEST: SkillPrimitiveId = SkillPrimitiveId(4);
pub const PRIMITIVE_FORGE_TEMPER: SkillPrimitiveId = SkillPrimitiveId(5);
pub const PRIMITIVE_ALCHEMIC_DISTILL: SkillPrimitiveId = SkillPrimitiveId(6);
pub const PRIMITIVE_HAIR_STYLE: SkillPrimitiveId = SkillPrimitiveId(7);

pub const MVP_SKILL_PRIMITIVES: [SkillPrimitiveId; 7] = [
    PRIMITIVE_LIGHT_STRIKE,
    PRIMITIVE_HEAVY_STRIKE,
    PRIMITIVE_GUARD_STANCE,
    PRIMITIVE_FORAGE_HARVEST,
    PRIMITIVE_FORGE_TEMPER,
    PRIMITIVE_ALCHEMIC_DISTILL,
    PRIMITIVE_HAIR_STYLE,
];

/// Interactive crafting action step frozen for `RegionIntent::CraftAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum CraftStep {
    Start,
    Work,
    Refine,
    Temper,
    Finish,
    Cancel,
}

/// Versioned craft stamp attached to recipe-stamped crafted items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CraftStamp {
    pub version: u16,
    pub recipe_id: RecipeId,
    pub discipline: DisciplineId,
    pub rules_digest_prefix: [u8; 8],
}

impl CraftStamp {
    pub fn new(recipe_id: RecipeId, discipline: DisciplineId, registry: &RulesRegistry) -> Self {
        Self {
            version: CRAFT_STAMP_VERSION,
            recipe_id,
            discipline,
            rules_digest_prefix: registry.rules_digest_prefix(),
        }
    }

    pub fn valid(&self, kind: ItemKind, registry: &RulesRegistry) -> bool {
        if self.version != CRAFT_STAMP_VERSION {
            return false;
        }
        let Some(recipe) = registry.recipe(self.recipe_id) else {
            return false;
        };
        recipe.output == kind
            && recipe.discipline == self.discipline
            && self.rules_digest_prefix == registry.rules_digest_prefix()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisciplineDef {
    pub id: DisciplineId,
    pub slug: String,
    pub max_level: u8,
    pub level_xp: Vec<u32>,
    pub core: bool,
}

impl DisciplineDef {
    /// Derived level for `xp`, capped at `max_level`.
    pub fn level_for_xp(&self, xp: u32) -> u8 {
        self.level_xp
            .iter()
            .filter(|&&needed| xp >= needed)
            .count()
            .min(usize::from(self.max_level)) as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisciplineRequirement {
    pub discipline: DisciplineId,
    pub min_level: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassDef {
    pub id: ClassId,
    pub slug: String,
    pub tier: u8,
    pub parent_class: Option<ClassId>,
    pub requirements: Vec<DisciplineRequirement>,
    pub unlocked_primitives: Vec<SkillPrimitiveId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SkillPrimitiveKind {
    Combat,
    Gather,
    Craft,
    Utility,
}

impl SkillPrimitiveKind {
    fn tag(self) -> u8 {
        match self {
            Self::Combat => 1,
            Self::Gather => 2,
            Self::Craft => 3,
            Self::Utility => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPrimitiveDef {
    pub id: SkillPrimitiveId,
    pub slug: String,
    pub discipline: DisciplineId,
    pub kind: SkillPrimitiveKind,
    pub stamina_cost: u16,
    pub cooldown_ticks: u16,
    pub requires_out_of_sanctuary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeDef {
    pub id: RecipeId,
    pub slug: String,
    pub output: ItemKind,
    pub station: BuildingKind,
    pub discipline: DisciplineId,
    pub inputs: Vec<ItemKind>,
    pub duration_ticks: u16,
    pub stamina_cost: u16,
    pub base_purity: u8,
}

fn building_tag(kind: BuildingKind) -> u8 {
    match kind {
        BuildingKind::Cottage => 1,
        BuildingKind::Forge => 2,
    }
}

fn item_kind_tag(kind: ItemKind) -> u8 {
    match kind {
        ItemKind::Reed => 1,
        ItemKind::Clay => 2,
        ItemKind::Ore => 3,
        ItemKind::Pot => 4,
        ItemKind::Blade => 5,
        ItemKind::HerbalTonic => 6,
        ItemKind::WayfarerRation => 7,
        ItemKind::TeaLeaf => 8,
    }
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_SLUG_BYTES
        && slug
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
        && !slug.starts_with('_')
        && !slug.ends_with('_')
}

/// Deserialize a bounded map rejecting duplicate keys before allocating beyond `LIMIT`.
fn unique_bounded_map<'de, D, K, V, const LIMIT: usize>(d: D) -> Result<BTreeMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: Ord + Deserialize<'de>,
    V: Deserialize<'de>,
{
    struct UniqueMap<K, V, const LIMIT: usize>(std::marker::PhantomData<(K, V)>);
    impl<'de, K, V, const LIMIT: usize> Visitor<'de> for UniqueMap<K, V, LIMIT>
    where
        K: Ord + Deserialize<'de>,
        V: Deserialize<'de>,
    {
        type Value = BTreeMap<K, V>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a map with at most {LIMIT} unique entries")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<K, V>()? {
                if out.len() >= LIMIT {
                    return Err(de::Error::invalid_length(LIMIT + 1, &self));
                }
                if out.insert(key, value).is_some() {
                    return Err(de::Error::custom("duplicate registry key"));
                }
            }
            Ok(out)
        }
    }
    d.deserialize_map(UniqueMap::<K, V, LIMIT>(std::marker::PhantomData))
}

/// One validated runtime registry of disciplines, classes, recipes, and skill
/// primitives. Order is canonical by `BTreeMap` key and hashed into a fixed
/// BLAKE3 [`RulesDigest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulesRegistry {
    pub schema: u32,
    #[serde(deserialize_with = "unique_bounded_map::<_, _, _, MAX_DISCIPLINES>")]
    pub disciplines: BTreeMap<DisciplineId, DisciplineDef>,
    #[serde(deserialize_with = "unique_bounded_map::<_, _, _, MAX_CLASSES>")]
    pub classes: BTreeMap<ClassId, ClassDef>,
    #[serde(deserialize_with = "unique_bounded_map::<_, _, _, MAX_RECIPES>")]
    pub recipes: BTreeMap<RecipeId, RecipeDef>,
    #[serde(deserialize_with = "unique_bounded_map::<_, _, _, MAX_SKILL_PRIMITIVES>")]
    pub primitives: BTreeMap<SkillPrimitiveId, SkillPrimitiveDef>,
}

static BUILTIN: OnceLock<RulesRegistry> = OnceLock::new();

fn hash_str(hasher: &mut blake3::Hasher, text: &str) {
    hasher.update(&(text.len() as u32).to_le_bytes());
    hasher.update(text.as_bytes());
}

impl RulesRegistry {
    /// Cached built-in MVP rules registry.
    pub fn builtin() -> &'static Self {
        BUILTIN.get_or_init(Self::mvp)
    }

    /// Construct the built-in MVP rules registry with 4 core disciplines,
    /// 1 data-only extension proof (`Hairstyling`), 2 Tier-1 starter classes,
    /// 1 Tier-2 advancement class, 4 recipes, and 7 skill primitives.
    pub fn mvp() -> Self {
        let xp_curve = vec![2, 5, 9, 14, 20];
        let disciplines = BTreeMap::from([
            (
                DISCIPLINE_FORAGING,
                DisciplineDef {
                    id: DISCIPLINE_FORAGING,
                    slug: "foraging".into(),
                    max_level: 5,
                    level_xp: xp_curve.clone(),
                    core: true,
                },
            ),
            (
                DISCIPLINE_SMITHING,
                DisciplineDef {
                    id: DISCIPLINE_SMITHING,
                    slug: "smithing".into(),
                    max_level: 5,
                    level_xp: xp_curve.clone(),
                    core: true,
                },
            ),
            (
                DISCIPLINE_ALCHEMY,
                DisciplineDef {
                    id: DISCIPLINE_ALCHEMY,
                    slug: "alchemy".into(),
                    max_level: 5,
                    level_xp: xp_curve.clone(),
                    core: true,
                },
            ),
            (
                DISCIPLINE_COMBAT,
                DisciplineDef {
                    id: DISCIPLINE_COMBAT,
                    slug: "combat".into(),
                    max_level: 5,
                    level_xp: xp_curve.clone(),
                    core: true,
                },
            ),
            (
                DISCIPLINE_HAIRSTYLING,
                DisciplineDef {
                    id: DISCIPLINE_HAIRSTYLING,
                    slug: "hairstyling".into(),
                    max_level: 5,
                    level_xp: xp_curve,
                    core: false,
                },
            ),
        ]);

        let primitives = BTreeMap::from([
            (
                PRIMITIVE_LIGHT_STRIKE,
                SkillPrimitiveDef {
                    id: PRIMITIVE_LIGHT_STRIKE,
                    slug: "light_strike".into(),
                    discipline: DISCIPLINE_COMBAT,
                    kind: SkillPrimitiveKind::Combat,
                    stamina_cost: 60,
                    cooldown_ticks: 21,
                    requires_out_of_sanctuary: true,
                },
            ),
            (
                PRIMITIVE_HEAVY_STRIKE,
                SkillPrimitiveDef {
                    id: PRIMITIVE_HEAVY_STRIKE,
                    slug: "heavy_strike".into(),
                    discipline: DISCIPLINE_COMBAT,
                    kind: SkillPrimitiveKind::Combat,
                    stamina_cost: 120,
                    cooldown_ticks: 36,
                    requires_out_of_sanctuary: true,
                },
            ),
            (
                PRIMITIVE_GUARD_STANCE,
                SkillPrimitiveDef {
                    id: PRIMITIVE_GUARD_STANCE,
                    slug: "guard_stance".into(),
                    discipline: DISCIPLINE_COMBAT,
                    kind: SkillPrimitiveKind::Combat,
                    stamina_cost: 30,
                    cooldown_ticks: 12,
                    requires_out_of_sanctuary: true,
                },
            ),
            (
                PRIMITIVE_FORAGE_HARVEST,
                SkillPrimitiveDef {
                    id: PRIMITIVE_FORAGE_HARVEST,
                    slug: "forage_harvest".into(),
                    discipline: DISCIPLINE_FORAGING,
                    kind: SkillPrimitiveKind::Gather,
                    stamina_cost: 30,
                    cooldown_ticks: 30,
                    requires_out_of_sanctuary: false,
                },
            ),
            (
                PRIMITIVE_FORGE_TEMPER,
                SkillPrimitiveDef {
                    id: PRIMITIVE_FORGE_TEMPER,
                    slug: "forge_temper".into(),
                    discipline: DISCIPLINE_SMITHING,
                    kind: SkillPrimitiveKind::Craft,
                    stamina_cost: 60,
                    cooldown_ticks: 30,
                    requires_out_of_sanctuary: false,
                },
            ),
            (
                PRIMITIVE_ALCHEMIC_DISTILL,
                SkillPrimitiveDef {
                    id: PRIMITIVE_ALCHEMIC_DISTILL,
                    slug: "alchemic_distill".into(),
                    discipline: DISCIPLINE_ALCHEMY,
                    kind: SkillPrimitiveKind::Craft,
                    stamina_cost: 60,
                    cooldown_ticks: 30,
                    requires_out_of_sanctuary: false,
                },
            ),
            (
                PRIMITIVE_HAIR_STYLE,
                SkillPrimitiveDef {
                    id: PRIMITIVE_HAIR_STYLE,
                    slug: "hair_style".into(),
                    discipline: DISCIPLINE_HAIRSTYLING,
                    kind: SkillPrimitiveKind::Utility,
                    stamina_cost: 30,
                    cooldown_ticks: 60,
                    requires_out_of_sanctuary: false,
                },
            ),
        ]);

        let classes = BTreeMap::from([
            (
                CLASS_VANGUARD,
                ClassDef {
                    id: CLASS_VANGUARD,
                    slug: "vanguard".into(),
                    tier: 1,
                    parent_class: None,
                    requirements: vec![],
                    unlocked_primitives: vec![
                        PRIMITIVE_LIGHT_STRIKE,
                        PRIMITIVE_GUARD_STANCE,
                        PRIMITIVE_FORAGE_HARVEST,
                    ],
                },
            ),
            (
                CLASS_ARTISAN,
                ClassDef {
                    id: CLASS_ARTISAN,
                    slug: "artisan".into(),
                    tier: 1,
                    parent_class: None,
                    requirements: vec![],
                    unlocked_primitives: vec![
                        PRIMITIVE_FORAGE_HARVEST,
                        PRIMITIVE_FORGE_TEMPER,
                        PRIMITIVE_ALCHEMIC_DISTILL,
                        PRIMITIVE_HAIR_STYLE,
                    ],
                },
            ),
            (
                CLASS_BLADESMITH,
                ClassDef {
                    id: CLASS_BLADESMITH,
                    slug: "bladesmith".into(),
                    tier: 2,
                    parent_class: Some(CLASS_ARTISAN),
                    requirements: vec![
                        DisciplineRequirement {
                            discipline: DISCIPLINE_SMITHING,
                            min_level: 2,
                        },
                        DisciplineRequirement {
                            discipline: DISCIPLINE_COMBAT,
                            min_level: 1,
                        },
                    ],
                    unlocked_primitives: vec![PRIMITIVE_HEAVY_STRIKE, PRIMITIVE_FORGE_TEMPER],
                },
            ),
        ]);

        let recipes = BTreeMap::from([
            (
                RECIPE_POT,
                RecipeDef {
                    id: RECIPE_POT,
                    slug: "pot".into(),
                    output: ItemKind::Pot,
                    station: BuildingKind::Cottage,
                    discipline: DISCIPLINE_FORAGING,
                    inputs: vec![ItemKind::Clay, ItemKind::Reed],
                    duration_ticks: CRAFT_TICKS,
                    stamina_cost: 60,
                    base_purity: 30,
                },
            ),
            (
                RECIPE_BLADE,
                RecipeDef {
                    id: RECIPE_BLADE,
                    slug: "blade".into(),
                    output: ItemKind::Blade,
                    station: BuildingKind::Forge,
                    discipline: DISCIPLINE_SMITHING,
                    inputs: vec![ItemKind::Ore, ItemKind::Reed],
                    duration_ticks: CRAFT_TICKS,
                    stamina_cost: 90,
                    base_purity: 35,
                },
            ),
            (
                RECIPE_HERBAL_TONIC,
                RecipeDef {
                    id: RECIPE_HERBAL_TONIC,
                    slug: "herbal_tonic".into(),
                    output: ItemKind::HerbalTonic,
                    station: BuildingKind::Cottage,
                    discipline: DISCIPLINE_ALCHEMY,
                    inputs: vec![ItemKind::Reed, ItemKind::Clay],
                    duration_ticks: CRAFT_TICKS,
                    stamina_cost: 60,
                    base_purity: 40,
                },
            ),
            (
                RECIPE_WAYFARER_RATION,
                RecipeDef {
                    id: RECIPE_WAYFARER_RATION,
                    slug: "wayfarer_ration".into(),
                    output: ItemKind::WayfarerRation,
                    station: BuildingKind::Cottage,
                    discipline: DISCIPLINE_FORAGING,
                    inputs: vec![ItemKind::Reed, ItemKind::Reed],
                    duration_ticks: CRAFT_TICKS,
                    stamina_cost: 30,
                    base_purity: 30,
                },
            ),
        ]);

        Self {
            schema: RULES_REGISTRY_SCHEMA,
            disciplines,
            classes,
            recipes,
            primitives,
        }
    }

    /// Decode and validate a JSON rules registry document (bounded to 256 KiB).
    pub fn from_json(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() > MAX_REGISTRY_JSON_BYTES {
            return Err("Rules registry exceeds size limit");
        }
        let registry: Self =
            serde_json::from_slice(bytes).map_err(|_| "Invalid rules registry JSON")?;
        registry.validate()?;
        Ok(registry)
    }

    pub fn to_json(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|_| "Rules registry encoding failed")
    }

    pub fn discipline(&self, id: DisciplineId) -> Option<&DisciplineDef> {
        self.disciplines.get(&id)
    }

    pub fn class(&self, id: ClassId) -> Option<&ClassDef> {
        self.classes.get(&id)
    }

    pub fn recipe(&self, id: RecipeId) -> Option<&RecipeDef> {
        self.recipes.get(&id)
    }

    pub fn primitive(&self, id: SkillPrimitiveId) -> Option<&SkillPrimitiveDef> {
        self.primitives.get(&id)
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema != RULES_REGISTRY_SCHEMA {
            return Err("Unsupported rules registry schema");
        }
        if self.disciplines.is_empty() || self.disciplines.len() > MAX_DISCIPLINES {
            return Err("Invalid discipline table size");
        }
        if self.classes.is_empty() || self.classes.len() > MAX_CLASSES {
            return Err("Invalid class table size");
        }
        if self.recipes.is_empty() || self.recipes.len() > MAX_RECIPES {
            return Err("Invalid recipe table size");
        }
        if self.primitives.is_empty() || self.primitives.len() > MAX_SKILL_PRIMITIVES {
            return Err("Invalid skill primitive table size");
        }

        let mut slugs = BTreeSet::new();
        for (&key, def) in &self.disciplines {
            if key.0 == 0 || key != def.id || !valid_slug(&def.slug) {
                return Err("Invalid discipline definition");
            }
            if !slugs.insert(def.slug.as_str()) {
                return Err("Duplicate discipline slug");
            }
            if def.max_level == 0
                || def.max_level > MAX_DISCIPLINE_LEVEL
                || def.level_xp.len() != usize::from(def.max_level)
            {
                return Err("Invalid discipline level curve");
            }
            let mut prev = 0u32;
            for &xp in &def.level_xp {
                if xp <= prev {
                    return Err("Discipline XP thresholds must strictly increase");
                }
                prev = xp;
            }
        }

        slugs.clear();
        for (&key, def) in &self.primitives {
            if key.0 == 0 || key != def.id || !valid_slug(&def.slug) {
                return Err("Invalid skill primitive definition");
            }
            if !slugs.insert(def.slug.as_str()) {
                return Err("Duplicate skill primitive slug");
            }
            if !self.disciplines.contains_key(&def.discipline) {
                return Err("Skill primitive references unknown discipline");
            }
            if def.stamina_cost > MAX_STAMINA || def.cooldown_ticks > MAX_PRIMITIVE_COOLDOWN_TICKS {
                return Err("Skill primitive cost or cooldown out of bounds");
            }
        }

        slugs.clear();
        for (&key, def) in &self.recipes {
            if key.0 == 0 || key != def.id || !valid_slug(&def.slug) {
                return Err("Invalid recipe definition");
            }
            if !slugs.insert(def.slug.as_str()) {
                return Err("Duplicate recipe slug");
            }
            if !self.disciplines.contains_key(&def.discipline) {
                return Err("Recipe references unknown discipline");
            }
            if def.output.recipe().is_none()
                || def.inputs.is_empty()
                || def.inputs.len() > MAX_RECIPE_INPUTS
                || def.duration_ticks == 0
                || def.stamina_cost > MAX_STAMINA
                || def.base_purity > MAX_PURITY
            {
                return Err("Invalid recipe fields");
            }
        }

        slugs.clear();
        for (&key, def) in &self.classes {
            if key.0 == 0 || key != def.id || !valid_slug(&def.slug) {
                return Err("Invalid class definition");
            }
            if !slugs.insert(def.slug.as_str()) {
                return Err("Duplicate class slug");
            }
            if !(1..=MAX_CLASS_TIER).contains(&def.tier) {
                return Err("Class tier out of bounds");
            }
            match (def.tier, def.parent_class) {
                (1, None) => {}
                (1, Some(_)) => return Err("Tier-1 class cannot have a parent"),
                (2.., Some(parent_id)) => {
                    let Some(parent) = self.classes.get(&parent_id) else {
                        return Err("Class references unknown parent class");
                    };
                    if parent.tier >= def.tier {
                        return Err("Class parent must belong to a lower tier");
                    }
                }
                (2.., None) => return Err("Higher-tier class requires a parent class"),
                _ => return Err("Class tier out of bounds"),
            }
            if def.requirements.len() > MAX_CLASS_REQUIREMENTS
                || def.unlocked_primitives.len() > MAX_CLASS_UNLOCKS
            {
                return Err("Class requirements or unlocks exceed limit");
            }
            let mut req_disciplines = BTreeSet::new();
            for req in &def.requirements {
                let Some(discipline) = self.disciplines.get(&req.discipline) else {
                    return Err("Class requirement references unknown discipline");
                };
                if req.min_level == 0 || req.min_level > discipline.max_level {
                    return Err("Class requirement level out of bounds");
                }
                if !req_disciplines.insert(req.discipline) {
                    return Err("Duplicate discipline in class requirements");
                }
            }
            let mut unlocks = BTreeSet::new();
            for &primitive_id in &def.unlocked_primitives {
                if !self.primitives.contains_key(&primitive_id) {
                    return Err("Class unlock references unknown skill primitive");
                }
                if !unlocks.insert(primitive_id) {
                    return Err("Duplicate skill primitive in class unlocks");
                }
            }
        }

        Ok(())
    }

    /// Canonical, deterministic BLAKE3 digest over fixed-width little-endian
    /// integers, length-prefixed UTF-8 strings, explicit enum tags, and sorted
    /// IDs. Infallible and allocation-free.
    pub fn rules_digest(&self) -> RulesDigest {
        // Only the immutable singleton can reuse a digest. Even an equal clone
        // has public, mutable fields and may change between calls.
        if BUILTIN.get().is_some_and(|rules| std::ptr::eq(self, rules)) {
            return builtin_rules_digest();
        }
        self.canonical_digest()
    }

    fn canonical_digest(&self) -> RulesDigest {
        #[cfg(test)]
        tests::FULL_HASHES.set(tests::FULL_HASHES.get() + 1);

        let mut hasher = blake3::Hasher::new();
        hasher.update(RULES_DIGEST_DOMAIN);
        hasher.update(&self.schema.to_le_bytes());

        hasher.update(&(self.disciplines.len() as u32).to_le_bytes());
        for def in self.disciplines.values() {
            hasher.update(&def.id.0.to_le_bytes());
            hash_str(&mut hasher, &def.slug);
            hasher.update(&[def.max_level, u8::from(def.core)]);
            hasher.update(&(def.level_xp.len() as u32).to_le_bytes());
            for &xp in &def.level_xp {
                hasher.update(&xp.to_le_bytes());
            }
        }

        hasher.update(&(self.primitives.len() as u32).to_le_bytes());
        for def in self.primitives.values() {
            hasher.update(&def.id.0.to_le_bytes());
            hash_str(&mut hasher, &def.slug);
            hasher.update(&def.discipline.0.to_le_bytes());
            hasher.update(&[def.kind.tag(), u8::from(def.requires_out_of_sanctuary)]);
            hasher.update(&def.stamina_cost.to_le_bytes());
            hasher.update(&def.cooldown_ticks.to_le_bytes());
        }

        hasher.update(&(self.classes.len() as u32).to_le_bytes());
        for def in self.classes.values() {
            hasher.update(&def.id.0.to_le_bytes());
            hash_str(&mut hasher, &def.slug);
            hasher.update(&[def.tier]);
            match def.parent_class {
                None => {
                    hasher.update(&[0]);
                }
                Some(parent) => {
                    hasher.update(&[1]);
                    hasher.update(&parent.0.to_le_bytes());
                }
            }
            hasher.update(&(def.requirements.len() as u32).to_le_bytes());
            for req in &def.requirements {
                hasher.update(&req.discipline.0.to_le_bytes());
                hasher.update(&[req.min_level]);
            }
            hasher.update(&(def.unlocked_primitives.len() as u32).to_le_bytes());
            for &primitive in &def.unlocked_primitives {
                hasher.update(&primitive.0.to_le_bytes());
            }
        }

        hasher.update(&(self.recipes.len() as u32).to_le_bytes());
        for def in self.recipes.values() {
            hasher.update(&def.id.0.to_le_bytes());
            hash_str(&mut hasher, &def.slug);
            hasher.update(&[
                item_kind_tag(def.output),
                building_tag(def.station),
                def.base_purity,
            ]);
            hasher.update(&def.discipline.0.to_le_bytes());
            hasher.update(&def.duration_ticks.to_le_bytes());
            hasher.update(&def.stamina_cost.to_le_bytes());
            hasher.update(&(def.inputs.len() as u32).to_le_bytes());
            for &input in &def.inputs {
                hasher.update(&[item_kind_tag(input)]);
            }
        }

        *hasher.finalize().as_bytes()
    }

    pub fn rules_digest_prefix(&self) -> [u8; 8] {
        rules_digest_prefix(&self.rules_digest())
    }
}

/// Canonical digest of [`RulesRegistry::builtin`], cached after first call.
pub fn builtin_rules_digest() -> RulesDigest {
    static DIGEST: OnceLock<RulesDigest> = OnceLock::new();
    *DIGEST.get_or_init(|| RulesRegistry::builtin().canonical_digest())
}

pub fn is_builtin_rules_digest(digest: &RulesDigest) -> bool {
    *digest == builtin_rules_digest()
}

pub fn rules_digest_prefix(digest: &RulesDigest) -> [u8; 8] {
    [
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ]
}

pub fn rules_digest_hex(digest: &RulesDigest) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

pub fn parse_rules_digest_hex(text: &str) -> Result<RulesDigest, &'static str> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return Err("Invalid rules digest length");
    }
    let mut out = [0u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, &[hi, lo]) in out.iter_mut().zip(pairs) {
        let hi = lower_hex_nibble(hi).ok_or("Invalid rules digest hex")?;
        let lo = lower_hex_nibble(lo).ok_or("Invalid rules digest hex")?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn lower_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Serde adapter for `RulesDigest`: 64-char lowercase hex in JSON, raw 32 bytes in binary.
pub mod rules_digest_serde {
    use super::*;

    pub fn serialize<S: Serializer>(digest: &RulesDigest, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            rules_digest_hex(digest).serialize(s)
        } else {
            digest.serialize(s)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<RulesDigest, D::Error> {
        if d.is_human_readable() {
            let text = String::deserialize(d)?;
            parse_rules_digest_hex(&text).map_err(de::Error::custom)
        } else {
            RulesDigest::deserialize(d)
        }
    }
}

/// Bounded per-character discipline XP map (`BTreeMap<DisciplineId, u32>`),
/// separate from legacy [`crate::Skills`]. Rejects duplicate, unknown, zero-ID,
/// and zero-XP entries and enforces [`MAX_CHARACTER_DISCIPLINES`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Disciplines {
    xp: BTreeMap<DisciplineId, u32>,
}

impl Disciplines {
    pub fn is_empty(&self) -> bool {
        self.xp.is_empty()
    }

    pub fn len(&self) -> usize {
        self.xp.len()
    }

    pub fn entries(&self) -> &BTreeMap<DisciplineId, u32> {
        &self.xp
    }

    pub fn xp(&self, id: DisciplineId) -> u32 {
        self.xp.get(&id).copied().unwrap_or(0)
    }

    pub fn level(&self, id: DisciplineId, registry: &RulesRegistry) -> u8 {
        let Some(def) = registry.discipline(id) else {
            return 0;
        };
        def.level_for_xp(self.xp(id))
    }

    /// Add `amount` XP to `id` validated against `registry`. Rejects unknown
    /// disciplines, zero amounts, and exceeding [`MAX_CHARACTER_DISCIPLINES`].
    pub fn practise(
        &mut self,
        id: DisciplineId,
        amount: u32,
        registry: &RulesRegistry,
    ) -> Result<u32, &'static str> {
        if id.0 == 0 || registry.discipline(id).is_none() {
            return Err("Unknown discipline");
        }
        if amount == 0 {
            return Err("Discipline XP amount must be nonzero");
        }
        if !self.xp.contains_key(&id) && self.xp.len() >= MAX_CHARACTER_DISCIPLINES {
            return Err("Discipline capacity exceeded");
        }
        let entry = self.xp.entry(id).or_insert(0);
        *entry = entry.saturating_add(amount);
        Ok(*entry)
    }

    /// Construct from `(DisciplineId, u32)` entries, rejecting duplicates,
    /// unknown IDs, zero IDs, zero XP, and entries beyond capacity.
    pub fn try_from_entries(
        entries: impl IntoIterator<Item = (DisciplineId, u32)>,
        registry: &RulesRegistry,
    ) -> Result<Self, &'static str> {
        let mut xp = BTreeMap::new();
        for (id, amount) in entries {
            if id.0 == 0 || registry.discipline(id).is_none() {
                return Err("Unknown discipline");
            }
            if amount == 0 {
                return Err("Zero discipline XP entry is invalid");
            }
            if xp.len() >= MAX_CHARACTER_DISCIPLINES {
                return Err("Discipline capacity exceeded");
            }
            if xp.insert(id, amount).is_some() {
                return Err("Duplicate discipline entry");
            }
        }
        Ok(Self { xp })
    }

    /// Validate against the built-in MVP registry.
    pub fn valid(&self) -> bool {
        self.valid_for(RulesRegistry::builtin())
    }

    /// Validate against a specific rules registry.
    pub fn valid_for(&self, registry: &RulesRegistry) -> bool {
        self.xp.len() <= MAX_CHARACTER_DISCIPLINES
            && self
                .xp
                .iter()
                .all(|(&id, &amount)| id.0 != 0 && amount > 0 && registry.discipline(id).is_some())
    }
}

impl Serialize for Disciplines {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.xp.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Disciplines {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct DisciplinesVisitor;
        impl<'de> Visitor<'de> for DisciplinesVisitor {
            type Value = Disciplines;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(
                    f,
                    "a bounded map of up to {MAX_CHARACTER_DISCIPLINES} unique nonzero disciplines"
                )
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut xp = BTreeMap::new();
                while let Some((id, amount)) = map.next_entry::<DisciplineId, u32>()? {
                    if id.0 == 0 {
                        return Err(de::Error::custom("discipline id must be nonzero"));
                    }
                    if amount == 0 {
                        return Err(de::Error::custom("discipline XP must be nonzero"));
                    }
                    if xp.len() >= MAX_CHARACTER_DISCIPLINES {
                        return Err(de::Error::invalid_length(
                            MAX_CHARACTER_DISCIPLINES + 1,
                            &self,
                        ));
                    }
                    if xp.insert(id, amount).is_some() {
                        return Err(de::Error::custom("duplicate discipline entry"));
                    }
                }
                Ok(Disciplines { xp })
            }
        }
        d.deserialize_map(DisciplinesVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill_forge::{ForgeError, TechniqueScroll, signature_bladesmith_crescent};
    use proptest::prelude::*;

    thread_local! {
        pub(super) static FULL_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn concurrent_builtin_digest_matches_canonical() {
        let expected = RulesRegistry::mvp().canonical_digest();
        let start = std::sync::Barrier::new(8);
        let computations = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|i| {
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        let digest = if i % 2 == 0 {
                            builtin_rules_digest()
                        } else {
                            RulesRegistry::builtin().rules_digest()
                        };
                        assert_eq!(digest, expected);
                        FULL_HASHES.get()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .sum::<usize>()
        });
        // Other tests in this process may have already warmed the singleton.
        assert!(computations <= 1);
        eprintln!("Concurrent built-in initializations: {computations}");
    }

    #[test]
    fn warm_scroll_validation_skips_only_builtin_rules_hashes() {
        let builtin = RulesRegistry::builtin();
        let mut custom = builtin.clone();
        let decoded = RulesRegistry::from_json(&builtin.to_json().unwrap()).unwrap();
        let expected = builtin.canonical_digest();
        assert_eq!(
            rules_digest_hex(&expected),
            "7e2e222bddd6641860fcb1d0a06aa71416dde8853ddffdf1837fc8f50d633534"
        );
        assert_eq!(builtin.rules_digest(), expected);
        assert_eq!(
            builtin.rules_digest_prefix(),
            rules_digest_prefix(&expected)
        );
        let scroll = TechniqueScroll::inscribe(
            signature_bladesmith_crescent(),
            crate::Maker::Actor(0),
            1,
            builtin,
        )
        .unwrap();
        let compiled = scroll.validate(builtin).unwrap();
        // Each of 128 four-slot belts checks the binding and recompiles each scroll.
        for (registry, expected_hashes) in [(&custom, 1024), (builtin, 0)] {
            FULL_HASHES.set(0);
            for _ in 0..128 * 4 {
                assert_eq!(scroll.validate(registry), Ok(compiled));
            }
            assert_eq!(FULL_HASHES.get(), expected_hashes);
        }
        FULL_HASHES.set(0);
        assert_eq!(decoded.rules_digest(), expected);
        assert_eq!(FULL_HASHES.get(), 1);

        let recipe = &custom.recipes[&RECIPE_BLADE];
        let stamp = CraftStamp::new(recipe.id, recipe.discipline, builtin);
        assert!(stamp.valid(recipe.output, &custom));
        custom
            .recipes
            .get_mut(&RECIPE_BLADE)
            .unwrap()
            .duration_ticks += 1;
        assert_eq!(custom.validate(), Ok(()));
        assert_ne!(custom.rules_digest(), expected);
        assert_eq!(custom.rules_digest(), custom.canonical_digest());
        assert!(!stamp.valid(custom.recipes[&RECIPE_BLADE].output, &custom));
        assert_eq!(
            scroll.validate(&custom),
            Err(ForgeError::RulesDigestMismatch)
        );
        let mut damaged = scroll;
        damaged.tick_inscribed += 1;
        assert_eq!(
            damaged.validate(builtin),
            Err(ForgeError::ScrollDigestMismatch)
        );
    }

    #[test]
    fn builtin_registry_is_valid_deterministic_and_includes_mvp_entries() {
        let reg = RulesRegistry::builtin();
        assert_eq!(reg.validate(), Ok(()));
        assert_eq!(reg.disciplines.len(), 5);
        for id in MVP_DISCIPLINES {
            assert!(reg.discipline(id).is_some(), "{id:?}");
        }
        assert!(reg.discipline(DISCIPLINE_FORAGING).unwrap().core);
        assert!(reg.discipline(DISCIPLINE_SMITHING).unwrap().core);
        assert!(reg.discipline(DISCIPLINE_ALCHEMY).unwrap().core);
        assert!(reg.discipline(DISCIPLINE_COMBAT).unwrap().core);
        assert!(!reg.discipline(DISCIPLINE_HAIRSTYLING).unwrap().core);

        assert_eq!(reg.classes.len(), 3);
        assert_eq!(reg.class(CLASS_VANGUARD).unwrap().tier, 1);
        assert_eq!(reg.class(CLASS_ARTISAN).unwrap().tier, 1);
        assert_eq!(reg.class(CLASS_BLADESMITH).unwrap().tier, 2);
        assert_eq!(
            reg.class(CLASS_BLADESMITH).unwrap().parent_class,
            Some(CLASS_ARTISAN)
        );
        for id in MVP_RECIPES {
            assert!(reg.recipe(id).is_some(), "{id:?}");
        }
        for id in MVP_SKILL_PRIMITIVES {
            assert!(reg.primitive(id).is_some(), "{id:?}");
        }

        let digest_a = reg.rules_digest();
        let digest_b = RulesRegistry::mvp().rules_digest();
        assert_eq!(digest_a, digest_b);
        assert_eq!(digest_a, builtin_rules_digest());
        assert_ne!(digest_a, ZERO_RULES_DIGEST);

        let hex = rules_digest_hex(&digest_a);
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_rules_digest_hex(&hex), Ok(digest_a));
        assert!(parse_rules_digest_hex(&hex.to_uppercase()).is_err());

        // Round-trip through JSON keeps exact digest and structure.
        let json = reg.to_json().unwrap();
        let decoded = RulesRegistry::from_json(&json).unwrap();
        assert_eq!(decoded, *reg);
        assert_eq!(decoded.rules_digest(), digest_a);
    }

    #[test]
    fn data_only_discipline_extension_changes_digest_and_validates() {
        let mut extended = RulesRegistry::mvp();
        let tailoring = DisciplineId(42);
        extended.disciplines.insert(
            tailoring,
            DisciplineDef {
                id: tailoring,
                slug: "tailoring".into(),
                max_level: 3,
                level_xp: vec![3, 8, 15],
                core: false,
            },
        );
        assert_eq!(extended.validate(), Ok(()));
        assert_ne!(extended.rules_digest(), builtin_rules_digest());
        let json = extended.to_json().unwrap();
        let loaded = RulesRegistry::from_json(&json).unwrap();
        assert_eq!(loaded.rules_digest(), extended.rules_digest());
    }

    #[test]
    fn registry_rejects_broken_references_cycles_and_duplicate_keys() {
        let mut bad_schema = RulesRegistry::mvp();
        bad_schema.schema = 99;
        assert!(bad_schema.validate().is_err());

        let mut bad_curve = RulesRegistry::mvp();
        bad_curve
            .disciplines
            .get_mut(&DISCIPLINE_COMBAT)
            .unwrap()
            .level_xp = vec![5, 5, 9, 14, 20];
        assert!(bad_curve.validate().is_err());

        let mut unknown_disc = RulesRegistry::mvp();
        unknown_disc
            .primitives
            .get_mut(&PRIMITIVE_LIGHT_STRIKE)
            .unwrap()
            .discipline = DisciplineId(999);
        assert!(unknown_disc.validate().is_err());

        let mut bad_tier = RulesRegistry::mvp();
        bad_tier
            .classes
            .get_mut(&CLASS_BLADESMITH)
            .unwrap()
            .parent_class = Some(CLASS_BLADESMITH);
        assert!(bad_tier.validate().is_err());

        let mut dup_slug = RulesRegistry::mvp();
        dup_slug
            .disciplines
            .get_mut(&DISCIPLINE_HAIRSTYLING)
            .unwrap()
            .slug = "combat".into();
        assert!(dup_slug.validate().is_err());

        // Duplicate JSON keys in the discipline table are rejected.
        let dup_json = br#"{"schema":1,"disciplines":{"1":{"id":1,"slug":"a","max_level":1,"level_xp":[1],"core":true},"1":{"id":1,"slug":"b","max_level":1,"level_xp":[1],"core":true}},"classes":{},"recipes":{},"primitives":{}}"#;
        assert!(RulesRegistry::from_json(dup_json).is_err());
    }

    #[test]
    fn disciplines_enforce_uniqueness_nonzero_bounds_and_registry_membership() {
        let reg = RulesRegistry::builtin();
        let mut d = Disciplines::default();
        assert!(d.is_empty() && d.valid());
        assert_eq!(
            d.practise(DisciplineId(0), 1, reg),
            Err("Unknown discipline")
        );
        assert_eq!(
            d.practise(DisciplineId(999), 1, reg),
            Err("Unknown discipline")
        );
        assert_eq!(
            d.practise(DISCIPLINE_HAIRSTYLING, 0, reg),
            Err("Discipline XP amount must be nonzero")
        );
        assert_eq!(d.practise(DISCIPLINE_HAIRSTYLING, 5, reg), Ok(5));
        assert_eq!(d.level(DISCIPLINE_HAIRSTYLING, reg), 2);
        assert!(d.valid());

        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, r#"{"5":5}"#);
        let round: Disciplines = serde_json::from_str(&json).unwrap();
        assert_eq!(round, d);

        // Duplicate, zero-ID, zero-XP, and over-capacity JSON entries are rejected.
        assert!(serde_json::from_str::<Disciplines>(r#"{"1":2,"1":3}"#).is_err());
        assert!(serde_json::from_str::<Disciplines>(r#"{"0":2}"#).is_err());
        assert!(serde_json::from_str::<Disciplines>(r#"{"1":0}"#).is_err());

        // Unknown discipline parses into map only to be rejected by `valid()`.
        let unknown: Disciplines = serde_json::from_str(r#"{"999":4}"#).unwrap();
        assert!(!unknown.valid());

        // Over-capacity map rejected at deserialize time.
        let mut entries = Vec::new();
        for i in 1..=(MAX_CHARACTER_DISCIPLINES + 1) as u16 {
            entries.push(format!(r#""{i}":1"#));
        }
        let oversized = format!("{{{}}}", entries.join(","));
        assert!(serde_json::from_str::<Disciplines>(&oversized).is_err());
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            failure_persistence: None,
            ..ProptestConfig::default()
        })]
        #[test]
        fn proptest_disciplines_roundtrip_and_saturate(
            ops in prop::collection::vec((1u16..=5u16, 1u32..=100_000u32), 0..40)
        ) {
            let reg = RulesRegistry::builtin();
            let mut d = Disciplines::default();
            for (id, amount) in ops {
                let res = d.practise(DisciplineId(id), amount, reg);
                prop_assert!(res.is_ok());
            }
            prop_assert!(d.valid());
            prop_assert!(d.len() <= MAX_CHARACTER_DISCIPLINES);
            let json = serde_json::to_string(&d).unwrap();
            let back: Disciplines = serde_json::from_str(&json).unwrap();
            prop_assert_eq!(back, d);
        }

        #[test]
        fn proptest_rules_digest_hex_roundtrips(bytes in any::<[u8; 32]>()) {
            let hex = rules_digest_hex(&bytes);
            prop_assert_eq!(hex.len(), 64);
            prop_assert_eq!(parse_rules_digest_hex(&hex), Ok(bytes));
        }
    }
}
