//! Offline content pack: the core catalog plus each personality's authored fallback.
//! Nothing here is loaded at runtime or saved in State.
use crate::{ContentError, ContentIr, ContentReport, Goal, Personality};
use crate::{builtin_content_ir, validate_content_ir};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const CONTENT_PACK_VERSION: u32 = 1;
const PERSONALITIES: [Personality; 4] = [
    Personality::Patient,
    Personality::Curious,
    Personality::Cautious,
    Personality::Sociable,
];
const MAX_MESSAGE_ID_BYTES: usize = 64;

/// The authored leaning and greeting of one personality.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NpcFallback {
    pub personality: Personality,
    /// The goal this trait favours when a resident makes the authored choice.
    pub goal: Goal,
    /// Fluent message ID. The client owns the text.
    pub greeting: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContentPack {
    pub version: u32,
    pub catalog: ContentIr,
    /// One row per personality. With the length fixed, a personality can
    /// only be missing if another is duplicated.
    pub fallbacks: [NpcFallback; PERSONALITIES.len()],
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContentPackError {
    UnsupportedVersion(u32),
    Catalog(ContentError),
    DuplicateFallback(Personality),
    InvalidGreeting(Personality),
    DuplicateGreeting(String),
}

fn message_id(id: &str) -> bool {
    id.len() <= MAX_MESSAGE_ID_BYTES
        && id.starts_with(|c: char| c.is_ascii_alphabetic())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

impl ContentPack {
    pub fn built_in() -> Self {
        Self {
            version: CONTENT_PACK_VERSION,
            catalog: builtin_content_ir(),
            fallbacks: PERSONALITIES.map(|personality| NpcFallback {
                personality,
                goal: personality.preferred_goal(),
                greeting: match personality {
                    Personality::Patient => "greet-patient",
                    Personality::Curious => "greet-curious",
                    Personality::Cautious => "greet-cautious",
                    Personality::Sociable => "greet-sociable",
                }
                .into(),
            }),
        }
    }

    /// Check the fallback rows, then the catalog's references, bounds and
    /// reachability with [`validate_content_ir`]. Errors follow input order.
    pub fn validate(&self) -> Result<ContentReport, Vec<ContentPackError>> {
        use ContentPackError::*;
        if self.version != CONTENT_PACK_VERSION {
            return Err(vec![UnsupportedVersion(self.version)]);
        }
        let mut errors = Vec::new();
        let mut greetings = BTreeSet::new();
        for (i, row) in self.fallbacks.iter().enumerate() {
            if self.fallbacks[..i]
                .iter()
                .any(|earlier| earlier.personality == row.personality)
            {
                errors.push(DuplicateFallback(row.personality));
            }
            if !message_id(&row.greeting) {
                errors.push(InvalidGreeting(row.personality));
            } else if !greetings.insert(&row.greeting) {
                errors.push(DuplicateGreeting(row.greeting.clone()));
            }
        }
        match validate_content_ir(&self.catalog) {
            Ok(report) if errors.is_empty() => return Ok(report),
            Ok(_) => {}
            Err(catalog) => errors.extend(catalog.into_iter().map(Catalog)),
        }
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::{ContentPackError::*, *};
    use crate::ContentError::{
        DeadRecipe, DuplicateId, InvalidCommission, InvalidRecipe, UnknownItem,
        UnreachableCommission, UnreachableItem,
    };
    use crate::{INVENTORY_SLOTS, ItemKind, digest};
    use serde_json::{Value, json};

    fn built_in_json() -> Value {
        serde_json::to_value(ContentPack::built_in()).unwrap()
    }

    fn decode(wire: Value) -> Result<ContentPack, serde_json::Error> {
        serde_json::from_slice(&serde_json::to_vec(&wire).unwrap())
    }

    fn catalog_errors(pack: &ContentPack) -> Vec<ContentError> {
        pack.validate()
            .unwrap_err()
            .into_iter()
            .map(|error| match error {
                Catalog(error) => error,
                other => panic!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn built_in_pack_validates_and_round_trips() {
        let pack = ContentPack::built_in();
        let report = pack.validate().unwrap();
        assert_eq!(report.reachable, pack.catalog.items);
        assert_eq!((report.recipes, report.commissions), (4, 4));
        let restored = decode(built_in_json()).unwrap();
        assert_eq!(restored, pack);
        assert_eq!(digest(&restored).unwrap(), digest(&pack).unwrap());
    }

    #[test]
    fn built_in_greetings_exist_in_every_shipped_locale() {
        for source in [
            include_str!("../../../assets/locales/en-US.ftl"),
            include_str!("../../../assets/locales/ja-JP.ftl"),
        ] {
            for row in ContentPack::built_in().fallbacks {
                let entry = format!("{} = ", row.greeting);
                assert!(source.lines().any(|line| line.starts_with(&entry)));
            }
        }
    }

    #[test]
    fn unknown_fields_are_rejected_at_every_level() {
        for parent in [
            "",
            "/catalog",
            "/catalog/recipes/0",
            "/catalog/recipes/0/inputs/0",
            "/catalog/recipes/0/output",
            "/catalog/residents/0",
            "/catalog/commissions/0",
            "/catalog/commissions/0/order",
            "/fallbacks/0",
        ] {
            let mut wire = built_in_json();
            wire.pointer_mut(parent).unwrap()["extra"] = json!(0);
            let error = decode(wire).unwrap_err().to_string();
            assert!(error.contains("unknown field"), "{parent}: {error}");
        }
    }

    #[test]
    fn unsupported_pack_and_catalog_versions_are_rejected() {
        for version in [0, 2, u32::MAX] {
            let mut pack = ContentPack::built_in();
            pack.version = version;
            assert_eq!(pack.validate(), Err(vec![UnsupportedVersion(version)]));
            let mut pack = ContentPack::built_in();
            pack.catalog.version = version;
            assert_eq!(
                catalog_errors(&pack),
                [ContentError::UnsupportedVersion(version)]
            );
        }
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let mut pack = ContentPack::built_in();
        let catalog = &mut pack.catalog;
        catalog.recipes.push(catalog.recipes[0].clone());
        catalog.commissions.push(catalog.commissions[0].clone());
        assert_eq!(
            catalog_errors(&pack),
            [
                DuplicateId("recipe", "Pot".into()),
                DuplicateId("commission", "RiverPotter-Pot".into())
            ]
        );
        let mut pack = ContentPack::built_in();
        pack.fallbacks[1] = pack.fallbacks[0].clone();
        assert_eq!(
            pack.validate(),
            Err(vec![
                DuplicateFallback(Personality::Patient),
                DuplicateGreeting("greet-patient".into())
            ])
        );
    }

    #[test]
    fn every_personality_needs_a_usable_greeting() {
        let mut short = built_in_json();
        short["fallbacks"].as_array_mut().unwrap().pop();
        assert!(decode(short).is_err());
        let long = "g".repeat(MAX_MESSAGE_ID_BYTES + 1);
        for id in ["", " greet", "greet patient", "1st", "{greet}", &long] {
            let mut pack = ContentPack::built_in();
            pack.fallbacks[2].greeting = id.into();
            assert_eq!(
                pack.validate(),
                Err(vec![InvalidGreeting(Personality::Cautious)])
            );
        }
    }

    #[test]
    fn circular_recipes_without_a_seed_are_rejected() {
        let mut pack = ContentPack::built_in();
        // A pot needs a blade and a blade needs a pot.
        pack.catalog.recipes[0].inputs[0].item = ItemKind::Blade;
        pack.catalog.recipes[1].inputs[0].item = ItemKind::Pot;
        assert_eq!(
            catalog_errors(&pack),
            [
                DeadRecipe("Pot".into()),
                DeadRecipe("Blade".into()),
                UnreachableItem(ItemKind::Pot),
                UnreachableItem(ItemKind::Blade),
                UnreachableCommission("RiverPotter-Pot".into()),
                UnreachableCommission("TravellingSmith-Blade".into()),
            ]
        );
    }

    #[test]
    fn dangling_and_unreachable_commission_targets_are_rejected() {
        // Listed, but nothing makes it.
        let mut pack = ContentPack::built_in();
        let blade = ItemKind::Blade;
        pack.catalog.recipes.retain(|r| r.output.item != blade);
        assert_eq!(
            catalog_errors(&pack),
            [
                UnreachableItem(blade),
                UnreachableCommission("TravellingSmith-Blade".into()),
                InvalidCommission("TravellingSmith-Blade".into()),
            ]
        );
        // Not listed at all.
        pack.catalog.items.retain(|&i| i != blade);
        assert_eq!(
            catalog_errors(&pack),
            [
                UnknownItem(blade),
                InvalidCommission("TravellingSmith-Blade".into()),
            ]
        );
        // Not an item this build knows.
        let mut wire = built_in_json();
        wire["catalog"]["commissions"][0]["order"]["kind"] = json!("Crown");
        assert!(decode(wire).is_err());
    }

    #[test]
    fn durations_and_quantities_are_bounded() {
        let slots = INVENTORY_SLOTS as u16;
        for (field, value) in [
            ("duration_ticks", 0),
            ("inputs/0/quantity", 0),
            // The other ingredient needs a slot too.
            ("inputs/0/quantity", slots),
            ("inputs/0/quantity", u16::MAX),
            ("output/quantity", 0),
            ("output/quantity", slots + 1),
        ] {
            let mut wire = built_in_json();
            let path = format!("/catalog/recipes/0/{field}");
            *wire.pointer_mut(&path).unwrap() = json!(value);
            assert_eq!(
                catalog_errors(&decode(wire).unwrap())[0],
                InvalidRecipe("Pot".into()),
                "{field} = {value}"
            );
        }
        for value in [json!(65_536), json!(-1), json!(1.5)] {
            let mut wire = built_in_json();
            wire["catalog"]["recipes"][0]["duration_ticks"] = value;
            assert!(decode(wire).is_err());
        }
        let mut pack = ContentPack::built_in();
        pack.catalog.recipes[0].inputs[0].quantity = slots - 1;
        pack.catalog.recipes[0].output.quantity = slots;
        assert!(pack.validate().is_ok());
    }
}
