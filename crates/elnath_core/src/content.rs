//! Versioned offline catalog. Enum IDs share their wire names with the region simulation.
use crate::{
    Background, Biome, BuildingKind, INVENTORY_SLOTS, Item, ItemKind, MAX_QUALITY, Personality,
    Skill, TICKS_PER_SECOND, quality,
};
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::fmt;

const MAX_ROWS: usize = 1024;
const MAX_INPUTS: usize = 16;
const MAX_ID_BYTES: usize = 128;

/// Enforce bounds while decoding, before allocating the entire input. The
/// catalog validator also checks in-memory catalogs built without
/// deserialization.
pub fn bounded<'de, D, T, const LIMIT: usize>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Rows<T, const LIMIT: usize>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const LIMIT: usize> Visitor<'de> for Rows<T, LIMIT> {
        type Value = Vec<T>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "at most {LIMIT} entries")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut rows = Vec::new();
            while let Some(row) = seq.next_element()? {
                if rows.len() == LIMIT {
                    return Err(de::Error::invalid_length(LIMIT + 1, &self));
                }
                rows.push(row);
            }
            Ok(rows)
        }
    }
    d.deserialize_seq(Rows::<T, LIMIT>(std::marker::PhantomData))
}

fn content_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let id = String::deserialize(d)?;
    if id.len() > MAX_ID_BYTES {
        return Err(de::Error::custom("Content ID too long"));
    }
    Ok(id)
}

/// [`Commission`] tolerates extra fields elsewhere. A catalog does not.
fn strict_order<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Commission, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Order {
        kind: ItemKind,
        minimum_quality: u8,
    }
    let Order {
        kind,
        minimum_quality,
    } = Order::deserialize(d)?;
    Ok(Commission {
        kind,
        minimum_quality,
    })
}

pub const CONTENT_IR_VERSION: u32 = 1;
/// Base duration before temporary boosts.
pub const CRAFT_TICKS: u16 = 2 * TICKS_PER_SECOND as u16;
pub const ACTIVITY_SECONDS: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Goal {
    Work,
    Gather,
    Socialize,
    Explore,
    Rest,
}

pub const GOALS: [Goal; 5] = [
    Goal::Work,
    Goal::Gather,
    Goal::Socialize,
    Goal::Explore,
    Goal::Rest,
];

impl Goal {
    /// Work happens at the workplace and rest at home. Everything else is in the open.
    pub fn outdoors(self) -> bool {
        matches!(self, Self::Gather | Self::Socialize | Self::Explore)
    }

    pub fn activity(self) -> &'static str {
        match self {
            Self::Work => "working",
            Self::Gather => "gathering materials",
            Self::Socialize => "out talking with neighbours",
            Self::Explore => "walking the valley",
            Self::Rest => "resting at home",
        }
    }
}

/// One shared order per resident per world day, independent of memory eviction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commission {
    pub kind: ItemKind,
    pub minimum_quality: u8,
}

impl Commission {
    pub fn actor_quality(item: Item) -> Option<u8> {
        item.provenance
            .filter(|stamp| matches!(stamp.maker_id, crate::Maker::Actor(_)))
            .map(|stamp| stamp.quality)
    }

    pub fn accepts(self, item: Item) -> bool {
        self.kind == item.kind
            && Self::actor_quality(item).is_some_and(|quality| quality >= self.minimum_quality)
    }
}

impl Background {
    pub fn trade_goal(self) -> Goal {
        match self {
            Self::RiverPotter => Goal::Gather,
            Self::HillFarmer => Goal::Work,
            Self::TravellingSmith => Goal::Explore,
        }
    }
}

impl Personality {
    /// The goal this trait favours in a resident's authored choice.
    pub fn preferred_goal(self) -> Goal {
        match self {
            Self::Patient => Goal::Work,
            Self::Curious => Goal::Explore,
            Self::Cautious => Goal::Rest,
            Self::Sociable => Goal::Socialize,
        }
    }
}

impl Commission {
    pub fn daily(role: Background, day: u64, shortage: bool) -> Self {
        let (kind, level) = match role {
            Background::TravellingSmith => (ItemKind::Blade, 1),
            Background::RiverPotter => (ItemKind::Pot, 2),
            Background::HillFarmer if shortage || day % 2 == 1 => (ItemKind::HerbalTonic, 0),
            Background::HillFarmer => (ItemKind::WayfarerRation, 0),
        };
        Self {
            kind,
            minimum_quality: quality(level),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentIr {
    pub version: u32,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub items: Vec<ItemKind>,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub gather_from: Vec<Biome>,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub stations: Vec<BuildingKind>,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub skills: Vec<Skill>,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub recipes: Vec<ContentRecipe>,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub residents: Vec<ResidentArchetype>,
    #[serde(deserialize_with = "bounded::<_, _, MAX_ROWS>")]
    pub commissions: Vec<CommissionTemplate>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ingredient {
    pub item: ItemKind,
    pub quantity: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentRecipe {
    #[serde(deserialize_with = "content_id")]
    pub id: String,
    #[serde(deserialize_with = "bounded::<_, _, MAX_INPUTS>")]
    pub inputs: Vec<Ingredient>,
    pub output: Ingredient,
    pub station: BuildingKind,
    pub skill: Skill,
    pub duration_ticks: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResidentArchetype {
    pub role: Background,
    pub trade_goal: Goal,
    pub activity_seconds: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommissionTemplate {
    #[serde(deserialize_with = "content_id")]
    pub id: String,
    pub role: Background,
    #[serde(deserialize_with = "strict_order")]
    pub order: Commission,
}

pub fn builtin_content_ir() -> ContentIr {
    use Background::*;
    use Skill::*;
    let gather_from = vec![Biome::Grass, Biome::Dirt, Biome::Rock, Biome::Snow];
    let mut items = Vec::new();
    for &biome in &gather_from {
        let item = ItemKind::gathered(biome);
        if !items.contains(&item) {
            items.push(item);
        }
    }
    items.extend(ItemKind::RECIPES);
    let recipes = ItemKind::RECIPES
        .into_iter()
        .map(|item| {
            let recipe = item.recipe().expect("RECIPES lists only crafted items");
            let [a, b] = recipe.inputs;
            let one = |item| Ingredient { item, quantity: 1 };
            ContentRecipe {
                id: format!("{item:?}"),
                inputs: if a == b {
                    vec![Ingredient {
                        item: a,
                        quantity: 2,
                    }]
                } else {
                    vec![one(a), one(b)]
                },
                output: one(item),
                station: recipe.station,
                skill: recipe.skill,
                duration_ticks: CRAFT_TICKS,
            }
        })
        .collect();
    let roles = [RiverPotter, TravellingSmith, HillFarmer];
    let residents = roles
        .into_iter()
        .map(|role| ResidentArchetype {
            role,
            trade_goal: role.trade_goal(),
            activity_seconds: ACTIVITY_SECONDS,
        })
        .collect();
    let mut commissions = Vec::new();
    for role in roles {
        for (day, shortage) in [(0, false), (1, false), (0, true), (1, true)] {
            let order = Commission::daily(role, day, shortage);
            let template = CommissionTemplate {
                id: format!("{role:?}-{:?}", order.kind),
                role,
                order,
            };
            if !commissions.contains(&template) {
                commissions.push(template);
            }
        }
    }
    ContentIr {
        version: CONTENT_IR_VERSION,
        items,
        gather_from,
        stations: vec![BuildingKind::Cottage, BuildingKind::Forge],
        skills: vec![Foraging, Smithing, Pottery, Athletics, Alchemy, Cooking],
        recipes,
        residents,
        commissions,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ContentReport {
    /// In deterministic discovery order, starting with gathered materials.
    pub reachable: Vec<ItemKind>,
    pub recipes: usize,
    pub commissions: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContentError {
    UnsupportedVersion(u32),
    LimitExceeded(&'static str),
    UntrimmedId(&'static str),
    EmptyId(&'static str),
    DuplicateId(&'static str, String),
    UnknownItem(ItemKind),
    UnknownStation(BuildingKind),
    UnknownSkill(Skill),
    UnknownResident(Background),
    InvalidRecipe(String),
    InvalidRoutine(Background),
    InvalidCommission(String),
    DeadRecipe(String),
    UnreachableItem(ItemKind),
    UnreachableCommission(String),
}

fn unique<T: Eq + std::hash::Hash + Copy + fmt::Debug>(
    kind: &'static str,
    ids: impl IntoIterator<Item = T>,
    errors: &mut Vec<ContentError>,
) -> HashSet<T> {
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            errors.push(ContentError::DuplicateId(kind, format!("{id:?}")));
        }
    }
    seen
}

fn names<'a>(
    kind: &'static str,
    ids: impl Iterator<Item = &'a str>,
    errors: &mut Vec<ContentError>,
) {
    let mut seen = BTreeSet::new();
    for id in ids {
        if id.trim().is_empty() {
            errors.push(ContentError::EmptyId(kind));
        } else if id != id.trim() {
            errors.push(ContentError::UntrimmedId(kind));
        } else if !seen.insert(id) {
            errors.push(ContentError::DuplicateId(kind, id.to_owned()));
        }
    }
}

/// Prove structural reachability with renewable materials and repeatable recipes.
/// This does not prove that one particular terrain seed contains each station.
pub fn validate_content_ir(ir: &ContentIr) -> Result<ContentReport, Vec<ContentError>> {
    use ContentError::*;
    if ir.version != CONTENT_IR_VERSION {
        return Err(vec![UnsupportedVersion(ir.version)]);
    }
    for (field, len) in [
        ("items", ir.items.len()),
        ("gather_from", ir.gather_from.len()),
        ("stations", ir.stations.len()),
        ("skills", ir.skills.len()),
        ("recipes", ir.recipes.len()),
        ("residents", ir.residents.len()),
        ("commissions", ir.commissions.len()),
    ] {
        if len > MAX_ROWS {
            return Err(vec![LimitExceeded(field)]);
        }
    }
    if ir.recipes.iter().any(|r| r.inputs.len() > MAX_INPUTS) {
        return Err(vec![LimitExceeded("inputs")]);
    }
    if ir.recipes.iter().any(|r| r.id.len() > MAX_ID_BYTES)
        || ir.commissions.iter().any(|c| c.id.len() > MAX_ID_BYTES)
    {
        return Err(vec![LimitExceeded("id")]);
    }

    // Hash sets are for membership only. Report order follows the input.
    let mut errors = Vec::new();
    let items = unique("item", ir.items.iter().copied(), &mut errors);
    unique("biome", ir.gather_from.iter().copied(), &mut errors);
    let stations = unique("station", ir.stations.iter().copied(), &mut errors);
    let skills = unique("skill", ir.skills.iter().copied(), &mut errors);
    let residents = unique("resident", ir.residents.iter().map(|r| r.role), &mut errors);
    names(
        "recipe",
        ir.recipes.iter().map(|r| r.id.as_str()),
        &mut errors,
    );
    names(
        "commission",
        ir.commissions.iter().map(|c| c.id.as_str()),
        &mut errors,
    );
    for resident in &ir.residents {
        if resident.activity_seconds == 0 {
            errors.push(InvalidRoutine(resident.role));
        }
    }
    let mut reachable = Vec::new();
    let mut known = HashSet::new();
    for &biome in &ir.gather_from {
        let item = ItemKind::gathered(biome);
        if !items.contains(&item) {
            errors.push(UnknownItem(item));
        } else if known.insert(item) {
            reachable.push(item);
        }
    }

    let mut outputs = HashSet::new();
    let mut candidates = Vec::new();
    for recipe in &ir.recipes {
        let before = errors.len();
        if !stations.contains(&recipe.station) {
            errors.push(UnknownStation(recipe.station));
        }
        if !skills.contains(&recipe.skill) {
            errors.push(UnknownSkill(recipe.skill));
        }
        let mut inputs = HashSet::new();
        // Each item takes one slot, so nobody could carry a larger recipe.
        let carried: usize = recipe.inputs.iter().map(|i| usize::from(i.quantity)).sum();
        if recipe.duration_ticks == 0
            || recipe.inputs.is_empty()
            || carried > INVENTORY_SLOTS
            || !(1..=INVENTORY_SLOTS).contains(&usize::from(recipe.output.quantity))
            || recipe
                .inputs
                .iter()
                .any(|i| i.quantity == 0 || !inputs.insert(i.item))
        {
            errors.push(InvalidRecipe(recipe.id.clone()));
        }
        for part in recipe.inputs.iter().chain([&recipe.output]) {
            if !items.contains(&part.item) {
                errors.push(UnknownItem(part.item));
            }
        }
        if errors.len() == before {
            outputs.insert(recipe.output.item);
            candidates.push(recipe);
        }
    }

    // A cycle only becomes productive if some other path seeds it. Check
    // recipes independently, including alternate producers of a reachable item.
    let ready = |r: &ContentRecipe, known: &HashSet<ItemKind>| {
        r.inputs.iter().all(|i| known.contains(&i.item))
    };
    loop {
        let before = reachable.len();
        for recipe in &candidates {
            if ready(recipe, &known) && known.insert(recipe.output.item) {
                reachable.push(recipe.output.item);
            }
        }
        if before == reachable.len() {
            break;
        }
    }
    for recipe in candidates {
        if !ready(recipe, &known) {
            errors.push(DeadRecipe(recipe.id.clone()));
        }
    }
    for &item in &ir.items {
        if !known.contains(&item) {
            errors.push(UnreachableItem(item));
        }
    }
    for template in &ir.commissions {
        let order = template.order;
        if !residents.contains(&template.role) {
            errors.push(UnknownResident(template.role));
        }
        if !items.contains(&order.kind) {
            errors.push(UnknownItem(order.kind));
        } else if !known.contains(&order.kind) {
            errors.push(UnreachableCommission(template.id.clone()));
        }
        // Commission::accepts requires a stamped craft.
        if !outputs.contains(&order.kind) || order.minimum_quality > MAX_QUALITY {
            errors.push(InvalidCommission(template.id.clone()));
        }
    }
    if errors.is_empty() {
        Ok(ContentReport {
            reachable,
            recipes: ir.recipes.len(),
            commissions: ir.commissions.len(),
        })
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::{ContentError::*, *};
    use crate::digest;

    #[test]
    fn builtin_catalog_round_trips_with_canonical_digest() {
        let ir = builtin_content_ir();
        let report = validate_content_ir(&ir).unwrap();
        assert_eq!(report.reachable, ir.items);
        assert_eq!((report.recipes, report.commissions), (4, 4));
        for recipe in &ir.recipes {
            let live = recipe.output.item.recipe().unwrap();
            let inputs: Vec<_> = recipe
                .inputs
                .iter()
                .flat_map(|i| std::iter::repeat_n(i.item, usize::from(i.quantity)))
                .collect();
            assert_eq!(inputs, live.inputs);
            assert_eq!((recipe.station, recipe.skill), (live.station, live.skill));
        }
        let wire = serde_json::to_string_pretty(&ir).unwrap();
        const GOLDEN: &str = "825c6333d62c1ff063d68763ea60436fc72e4d82508603c2621fa70b132948c7";
        assert_eq!(digest(&ir).unwrap(), GOLDEN);
        let fixture: ContentIr = serde_json::from_str(include_str!("content_v1.json")).unwrap();
        assert_eq!(fixture, ir);
        let restored: ContentIr = serde_json::from_str(&wire).unwrap();
        assert_eq!(ir, restored);
        assert_eq!(digest(&ir).unwrap(), digest(&restored).unwrap());
    }

    #[test]
    fn v1_fixture_has_no_implicit_migration() {
        let fixture = r#"{"version":1,"items":["Reed"],"gather_from":["Grass"],"stations":[],"skills":[],"recipes":[],"residents":[],"commissions":[]}"#;
        let ir: ContentIr = serde_json::from_str(fixture).unwrap();
        assert_eq!(
            validate_content_ir(&ir).unwrap().reachable,
            [ItemKind::Reed]
        );
        for version in [0, 2, u32::MAX] {
            let wire = fixture.replacen(":1", &format!(":{version}"), 1);
            let ir: ContentIr = serde_json::from_str(&wire).unwrap();
            assert_eq!(
                validate_content_ir(&ir),
                Err(vec![UnsupportedVersion(version)])
            );
        }
        for wire in [
            fixture.replace("version", "legacy"),
            fixture.replace("version", r#"extra":0,"version"#),
        ] {
            assert!(serde_json::from_str::<ContentIr>(&wire).is_err());
        }
    }

    #[test]
    fn dangling_ids_are_rejected_in_stable_order() {
        let mut ir = builtin_content_ir();
        ir.items.retain(|&i| i != ItemKind::Ore);
        ir.stations.retain(|&s| s != BuildingKind::Forge);
        ir.skills.retain(|&s| s != Skill::Smithing);
        ir.residents
            .retain(|r| r.role != Background::TravellingSmith);
        let errors = validate_content_ir(&ir).unwrap_err();
        assert_eq!(validate_content_ir(&ir).unwrap_err(), errors);
        for error in [
            UnknownItem(ItemKind::Ore),
            UnknownStation(BuildingKind::Forge),
            UnknownSkill(Skill::Smithing),
            UnknownResident(Background::TravellingSmith),
        ] {
            assert!(errors.contains(&error));
        }
    }

    #[test]
    fn duplicate_empty_ids_zero_values_and_unstamped_orders_fail() {
        let mut ir = builtin_content_ir();
        ir.recipes.push(ir.recipes[0].clone());
        ir.recipes[0].inputs[0].quantity = 0;
        ir.recipes[1].output.quantity = 0;
        ir.recipes[2].duration_ticks = 0;
        ir.recipes[3].inputs.clear();
        ir.residents[0].activity_seconds = 0;
        ir.commissions[0].id = " ".into();
        ir.commissions[0].order.kind = ItemKind::Reed;
        let errors = validate_content_ir(&ir).unwrap_err();
        assert!(errors.contains(&DuplicateId("recipe", "Pot".into())));
        assert!(errors.contains(&EmptyId("commission")));
        assert!(errors.contains(&InvalidRoutine(Background::RiverPotter)));
        assert!(errors.contains(&InvalidCommission(" ".into())));
        assert_eq!(
            errors
                .iter()
                .filter(|e| matches!(e, InvalidRecipe(_)))
                .count(),
            4
        );
    }

    #[test]
    fn commissions_require_a_producer_in_this_catalog() {
        let mut ir = builtin_content_ir();
        let id = ir.commissions[0].id.clone();
        let target = ir.commissions[0].order.kind;
        ir.recipes.retain(|r| r.output.item != target);
        let errors = validate_content_ir(&ir).unwrap_err();
        assert!(errors.contains(&InvalidCommission(id.clone())));
        assert!(errors.contains(&UnreachableCommission(id)));
    }

    #[test]
    fn recipe_inputs_use_quantity_instead_of_repeated_rows() {
        let mut ir = builtin_content_ir();
        let recipe = &mut ir.recipes[0];
        let id = recipe.id.clone();
        recipe.inputs.push(recipe.inputs[0]);
        assert!(
            validate_content_ir(&ir)
                .unwrap_err()
                .contains(&InvalidRecipe(id))
        );
    }

    #[test]
    fn identifiers_are_never_silently_trimmed() {
        let mut ir = builtin_content_ir();
        ir.recipes[0].id.insert(0, ' ');
        ir.commissions[0].id.push(' ');
        assert_eq!(
            validate_content_ir(&ir),
            Err(vec![UntrimmedId("recipe"), UntrimmedId("commission")])
        );
    }

    #[test]
    fn bounds_apply_during_json_decode_and_in_memory_validation() {
        let check = |ir: ContentIr, field| {
            assert_eq!(validate_content_ir(&ir), Err(vec![LimitExceeded(field)]));
            let wire = serde_json::to_vec(&ir).unwrap();
            assert!(serde_json::from_slice::<ContentIr>(&wire).is_err());
        };
        let mut ir = builtin_content_ir();
        ir.items.resize(MAX_ROWS + 1, ItemKind::Clay);
        check(ir, "items");
        let mut ir = builtin_content_ir();
        let input = ir.recipes[0].inputs[0];
        ir.recipes[0].inputs.resize(MAX_INPUTS + 1, input);
        check(ir, "inputs");
        let mut ir = builtin_content_ir();
        ir.commissions[0].id = "a".repeat(MAX_ID_BYTES + 1);
        check(ir, "id");
    }

    #[test]
    fn commission_wire_still_accepts_unknown_fields() {
        let wire = r#"{"kind":"Blade","minimum_quality":44,"extra":true}"#;
        assert_eq!(
            serde_json::from_str::<Commission>(wire).unwrap(),
            Commission::daily(Background::TravellingSmith, 0, false)
        );
    }

    #[test]
    fn cycle_needs_a_seed_and_dead_alternatives_are_reported() {
        let mut ir = builtin_content_ir();
        let seed = ir.recipes[1].clone();
        ir.recipes[0].inputs[0].item = ItemKind::Blade;
        ir.recipes[1].inputs[0].item = ItemKind::Pot;
        let mut alternative = ir.recipes[2].clone();
        alternative.id = "alternate".into();
        alternative.inputs[0].item = ItemKind::Blade;
        ir.recipes.push(alternative);
        let errors = validate_content_ir(&ir).unwrap_err();
        assert!(errors.contains(&UnreachableItem(ItemKind::Pot)));
        assert!(errors.contains(&UnreachableItem(ItemKind::Blade)));
        assert!(errors.contains(&DeadRecipe("alternate".into())));
        assert!(errors.contains(&UnreachableCommission(ir.commissions[0].id.clone())));
        ir.recipes.push(ContentRecipe {
            id: "seed".into(),
            ..seed
        });
        assert!(validate_content_ir(&ir).is_ok());
    }
}
