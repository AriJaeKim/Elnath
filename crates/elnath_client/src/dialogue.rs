//! Embedded, client-only speech. The same line goes to the HUD and the addressed rig.
use crate::{expression::Reply, hud::Feedback};
use bevy::{ecs::system::SystemParam, log::warn_once, prelude::*};
use elnath_core::{Dialogue, ItemKind, Personality};
use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use std::collections::HashMap;
use unic_langid::LanguageIdentifier;

const LOCALES: [(&str, &str); 2] = [
    ("en-US", include_str!("../../../assets/locales/en-US.ftl")),
    ("ja-JP", include_str!("../../../assets/locales/ja-JP.ftl")),
];

#[derive(Resource)]
pub struct Speech {
    /// The chosen locale, then English for anything it lacks.
    bundles: Vec<FluentBundle<FluentResource>>,
    literals: HashMap<&'static str, &'static str>,
}

macro_rules! tr {
    ($speech:expr, $key:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let key = $key;
        let mut args = fluent_bundle::FluentArgs::new();
        $(args.set(stringify!($name), $value);)+
        $speech.format(key, &args)
    }};
}
pub(crate) use tr;

impl Default for Speech {
    fn default() -> Self {
        Self::new("en-US")
    }
}

/// Load what parses. A damaged entry costs its own line, never the session.
fn load(tag: &str, source: &str) -> (FluentBundle<FluentResource>, Vec<String>) {
    let mut faults = vec![];
    let locale = tag.parse::<LanguageIdentifier>().unwrap_or_else(|error| {
        faults.push(format!("{tag}: {error}"));
        default()
    });
    let mut bundle = FluentBundle::new_concurrent(vec![locale]);
    // Both locales are LTR. Invisible isolation marks would delay mouth cues.
    bundle.set_use_isolating(false);
    let resource = FluentResource::try_new(source.to_owned()).unwrap_or_else(|(rest, errors)| {
        faults.extend(errors.iter().map(|error| format!("{tag}: {error}")));
        rest
    });
    if let Err(errors) = bundle.add_resource(resource) {
        faults.extend(errors.iter().map(|error| format!("{tag}: {error}")));
    }
    (bundle, faults)
}

impl Speech {
    pub fn new(request: &str) -> Self {
        let requested = request.parse::<LanguageIdentifier>().ok();
        let (tag, source) = LOCALES
            .iter()
            .copied()
            .find(|(tag, _)| requested.as_ref().is_some_and(|id| id == tag))
            .unwrap_or(LOCALES[0]);
        let mut sources = vec![(tag, source)];
        if tag != LOCALES[0].0 {
            sources.push(LOCALES[0]);
        }
        Self::from_sources(&sources)
    }

    fn from_sources(sources: &[(&str, &str)]) -> Self {
        let bundles = sources
            .iter()
            .map(|(tag, source)| {
                let (bundle, faults) = load(tag, source);
                for fault in faults {
                    error!("Damaged dialogue: {fault}");
                }
                bundle
            })
            .collect();
        // Existing diagnostics and generated drives are English in the
        // simulation. Index their single-line literals only for display.
        let literals = LOCALES[0]
            .1
            .lines()
            .filter_map(|line| {
                let (id, value) = line.split_once(" = ")?;
                (id.starts_with("reason-") || id.starts_with("drive-")).then_some((value, id))
            })
            .collect();
        Self { bundles, literals }
    }

    pub fn literal(&self, source: &str) -> String {
        self.literals
            .get(source)
            .map_or_else(|| source.to_owned(), |key| self.label(key))
    }

    pub fn label(&self, key: &str) -> String {
        self.format(key, &FluentArgs::new())
    }

    pub fn item(&self, kind: ItemKind) -> String {
        self.label(match kind {
            ItemKind::Reed => "item-reed",
            ItemKind::Clay => "item-clay",
            ItemKind::Ore => "item-ore",
            ItemKind::Blade => "item-blade",
            ItemKind::Pot => "item-pot",
            ItemKind::HerbalTonic => "item-tonic",
            ItemKind::WayfarerRation => "item-ration",
        })
    }

    /// Presentation never stops play. English covers a message the locale lacks
    /// or cannot complete. Missing everywhere, a message shows as `{key}` and a
    /// variable as Fluent's own `{$name}`. No shipped line has a brace.
    pub fn format(&self, key: &str, args: &FluentArgs) -> String {
        let (line, faults) = self.render(key, args);
        if !faults.is_empty() {
            warn_once!("Dialogue {key}: {}", faults.join(", "));
        }
        line
    }

    /// The first complete line, or else the first partial one, with every fault
    /// met on the way.
    fn render(&self, key: &str, args: &FluentArgs) -> (String, Vec<String>) {
        let mut faults = vec![];
        let mut partial = None;
        for bundle in &self.bundles {
            let tag = &bundle.locales[0];
            let Some(pattern) = bundle.get_message(key).and_then(|m| m.value()) else {
                faults.push(format!("missing in {tag}"));
                continue;
            };
            let mut errors = vec![];
            let line = bundle.format_pattern(pattern, Some(args), &mut errors);
            if errors.is_empty() {
                return (line.into_owned(), faults);
            }
            faults.extend(errors.iter().map(|error| format!("{tag}: {error}")));
            partial.get_or_insert_with(|| line.into_owned());
        }
        (partial.unwrap_or_else(|| format!("{{{key}}}")), faults)
    }

    pub fn resolve(&self, dialogue: Dialogue) -> String {
        use Dialogue::*;
        let mut args = FluentArgs::new();
        let key = match dialogue {
            Greeting(Personality::Patient) => "greet-patient",
            Greeting(Personality::Curious) => "greet-curious",
            Greeting(Personality::Cautious) => "greet-cautious",
            Greeting(Personality::Sociable) => "greet-sociable",
            Guarded => "greet-guarded",
            Trusted => "greet-trusted",
            Offer {
                kind,
                minimum_quality,
            } => {
                let item = match kind {
                    ItemKind::Blade => "blade",
                    ItemKind::Pot => "pot",
                    ItemKind::HerbalTonic => "tonic",
                    ItemKind::WayfarerRation => "ration",
                    ItemKind::Reed => "reed",
                    ItemKind::Clay => "clay",
                    ItemKind::Ore => "ore",
                };
                args.set("item", self.format(item, &args));
                args.set("quality", minimum_quality);
                "offer"
            }
            Help { favours } => {
                args.set("count", favours);
                "help"
            }
            Thanks => "thanks",
            Gift {
                quality,
                skill_level,
            } => {
                args.set("quality", quality);
                args.set("level", skill_level);
                "gift"
            }
            OrderFilled { quality } => {
                args.set("quality", quality);
                "order-filled"
            }
            NewsCraft {
                witness,
                maker,
                quality,
            } => {
                args.set("witness", witness);
                args.set("maker", maker.to_string());
                args.set("quality", quality);
                "news-craft"
            }
            NewsHelp { witness }
            | NewsStorm { witness }
            | NewsSupplies { witness }
            | NewsSpace { witness } => {
                args.set("witness", witness);
                match dialogue {
                    NewsHelp { .. } => "news-help",
                    NewsStorm { .. } => "news-storm",
                    NewsSupplies { .. } => "news-supplies",
                    _ => "news-space",
                }
            }
        };
        self.format(key, &args)
    }
}

#[derive(SystemParam)]
pub struct Conversation<'w> {
    pub feedback: ResMut<'w, Feedback>,
    pub speech: Res<'w, Speech>,
    replies: MessageWriter<'w, Reply>,
}

impl Conversation<'_> {
    pub fn rejection(&mut self, tick: u64, reason: &str) {
        self.feedback.show(tick, self.speech.literal(reason));
    }

    pub fn present_reply(&mut self, tick: u64, slot: usize, speaker: &str, dialogue: Dialogue) {
        let line = self.speech.resolve(dialogue);
        self.feedback.speech(tick, speaker, &line);
        self.replies.write(Reply {
            slot,
            line,
            happy: matches!(
                dialogue,
                Dialogue::Gift { .. } | Dialogue::OrderFilled { .. } | Dialogue::Thanks
            ),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Dialogue::*;

    #[test]
    fn bundles_match_and_every_message_renders() {
        use std::collections::BTreeSet;
        let keys = |source: &'static str| {
            source
                .lines()
                .filter(|line| line.starts_with(char::is_alphabetic))
                .map(|line| line.split_once('=').unwrap().0.trim())
                .collect::<BTreeSet<_>>()
        };
        let english = keys(LOCALES[0].1);
        let mut args = FluentArgs::new();
        // Supply the English variables, including those in referenced patterns.
        for tail in LOCALES[0].1.split('$').skip(1) {
            let name = tail
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .next()
                .unwrap();
            args.set(name, 2);
        }
        for (tag, source) in LOCALES {
            assert!(source.is_ascii());
            // Includes duplicate keys, which the set above would hide.
            assert_eq!(load(tag, source).1, Vec::<String>::new());
            assert_eq!(keys(source), english);
            let speech = Speech::new(tag);
            for id in &english {
                let (value, faults) = speech.render(id, &args);
                assert!(faults.is_empty(), "{tag} {id}: {faults:?}");
                assert!(!value.trim().is_empty() && value.is_ascii(), "{tag} {id}");
                assert!(!value.contains('{'), "{tag} {id}: {value}");
            }
            for (&literal, &id) in &speech.literals {
                assert_eq!(speech.literal(literal), speech.label(id));
                assert_eq!(speech.literal(literal) == literal, tag == "en-US");
            }
            assert_eq!(speech.literal("Custom drive"), "Custom drive");
        }
        for tag in ["bad!", "fr-FR", "ja", ""] {
            assert_eq!(Speech::new(tag).label("nearby"), "NEARBY");
        }
    }

    #[test]
    fn every_key_formats_in_every_locale() {
        let witness = "Ren";
        for (tag, _) in LOCALES {
            let speech = Speech::new(tag);
            assert_eq!(speech.bundles[0].locales[0].to_string(), tag);
            for line in [
                Greeting(Personality::Patient),
                Greeting(Personality::Curious),
                Greeting(Personality::Cautious),
                Greeting(Personality::Sociable),
                Guarded,
                Trusted,
                Thanks,
                Gift {
                    quality: 44,
                    skill_level: 3,
                },
                OrderFilled { quality: 58 },
                NewsCraft {
                    witness,
                    maker: 7,
                    quality: 44,
                },
                NewsHelp { witness },
                NewsStorm { witness },
                NewsSupplies { witness },
                NewsSpace { witness },
            ] {
                let text = speech.resolve(line);
                assert!(!text.is_empty() && crate::viseme::duration(&text) > 0.);
                assert!(!text.contains('{'), "{tag} {text}");
            }
            for kind in [
                ItemKind::Reed,
                ItemKind::Clay,
                ItemKind::Ore,
                ItemKind::Blade,
                ItemKind::Pot,
                ItemKind::HerbalTonic,
                ItemKind::WayfarerRation,
            ] {
                assert!(!speech.item(kind).is_empty());
                assert!(
                    speech
                        .resolve(Offer {
                            kind,
                            minimum_quality: 58
                        })
                        .contains("58")
                );
            }
            for favours in [0, 1, 2, u32::MAX] {
                assert!(!speech.resolve(Help { favours }).is_empty());
            }
        }
        let en = Speech::default();
        assert_eq!(en.resolve(Help { favours: 0 }), "Good to see you.");
        assert_eq!(en.resolve(Help { favours: 1 }), "I owe you a favour!");
        assert_eq!(
            en.resolve(Help { favours: 2 }),
            "That's 2 favours I owe you!"
        );
    }

    #[test]
    fn missing_or_damaged_dialogue_degrades_without_a_panic() {
        for (tag, _) in LOCALES {
            let speech = Speech::new(tag);
            assert_eq!(speech.label("no-such-key"), "{no-such-key}");
            assert_eq!(speech.label(""), "{}");
            assert_eq!(speech.label("\u{8449}\u{1f528}"), "{\u{8449}\u{1f528}}");
            // No variables at all, then a value of the wrong type for the plural.
            assert!(speech.label("offer").contains("{$item}"));
            assert!(speech.label("gifted-order").contains("{$name}"));
            let mut args = FluentArgs::new();
            args.set("count", "\u{4e8c}");
            assert!(speech.format("help", &args).contains('\u{4e8c}'));
            // Names, diagnostics and mouth cues are free of byte offsets.
            let witness = "\u{845b}\u{98fe}\u{5317}\u{658e}\u{1f468}\u{200d}\u{1f373} e\u{301}";
            let line = speech.resolve(NewsHelp { witness });
            assert!(line.contains(witness), "{line}");
            assert!(crate::viseme::duration(&line) > 0.);
            for tenth in 0..200 {
                crate::viseme::syllable(&line, tenth as f32 / 10.);
            }
            for reason in [
                "",
                "\u{7d20}\u{6750}\u{4e0d}\u{8db3} = \u{1f528}",
                "reason-full",
            ] {
                assert_eq!(speech.literal(reason), reason);
            }
        }
        // The rest of a damaged bundle still loads.
        let (bundle, faults) = load("not a tag", "a = \u{3042}\n= broken\na = twice\nb = ok\n");
        assert_eq!(faults.len(), 3, "{faults:?}");
        let speech = Speech {
            bundles: vec![bundle],
            literals: default(),
        };
        assert_eq!(speech.label("a"), "\u{3042}");
        assert_eq!(speech.label("b"), "ok");
    }

    #[test]
    fn a_gap_in_one_locale_reads_in_english() {
        let partial = "thanks = \u{3042}\u{308a}\u{304c}\u{3068}\u{3046}\n\
                       pack = { nowhere } { $count }\nhelp = { $count ->\n";
        let speech = Speech::from_sources(&[("ja-JP", partial), LOCALES[0]]);
        let args = FluentArgs::new();
        // Native script loads as it is and needs no fallback.
        assert_eq!(
            speech.render("thanks", &args),
            ("\u{3042}\u{308a}\u{304c}\u{3068}\u{3046}".into(), vec![])
        );
        // Absent, then present with a dangling reference.
        assert_eq!(
            speech.render("nearby", &args),
            ("NEARBY".into(), vec!["missing in ja-JP".into()])
        );
        let mut pack = FluentArgs::new();
        pack.set("count", 3);
        pack.set("slots", 16);
        let (line, faults) = speech.render("pack", &pack);
        assert_eq!(line, "PACK   3 / 16   ///");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(speech.resolve(Help { favours: 1 }), "I owe you a favour!");
        assert_eq!(speech.literal("Inventory full"), "Inventory full");
        // Neither language can complete these, so the chosen locale's text stays.
        assert_eq!(speech.label("pack"), "{nowhere} {$count}");
        let (line, faults) = speech.render("no-such-key", &args);
        assert_eq!(line, "{no-such-key}");
        assert_eq!(faults, ["missing in ja-JP", "missing in en-US"]);
        // English never consults another locale.
        assert_eq!(Speech::new("en-US").bundles.len(), 1);
    }

    #[test]
    fn translations_take_the_same_variables() {
        use std::collections::{BTreeMap, BTreeSet};
        let variables = |source: &'static str| {
            let mut found = BTreeMap::<_, BTreeSet<_>>::new();
            let mut id = "";
            for line in source.lines().filter(|line| !line.starts_with('#')) {
                if line.starts_with(char::is_alphabetic) {
                    id = line.split_once('=').unwrap().0.trim();
                }
                for tail in line.split('$').skip(1) {
                    let end = tail.find(|ch: char| !ch.is_ascii_alphanumeric());
                    found.entry(id).or_default().insert(&tail[..end.unwrap()]);
                }
            }
            found
        };
        let english = variables(LOCALES[0].1);
        assert!(english["help"].contains("count") && english["pack"].len() == 2);
        assert_eq!(english, variables(LOCALES[1].1));
    }

    #[test]
    fn border_and_dodge_refusals_match_the_simulation_and_are_translated() {
        let atlas = concat!(
            include_str!("../../elnath_sim/src/atlas.rs"),
            include_str!("../../elnath_sim/src/simulation/check.rs"),
            include_str!("../../elnath_sim/src/simulation/state.rs"),
            include_str!("../../elnath_core/src/stamina.rs"),
        );
        let japanese = Speech::new("ja-JP");
        for reason in [
            "Actor outside the world",
            "Region not loaded",
            "Region generation failed",
            "Neighbouring regions differ in size",
            "Region source returned another region",
            "Simulation clock exhausted",
            "Out of sight",
            "Not enough stamina",
            "Still dodging",
            "Dodge needs footing",
        ] {
            assert!(atlas.contains(&format!("\"{reason}\"")), "{reason}");
            assert_eq!(Speech::default().literal(reason), reason);
            assert_ne!(japanese.literal(reason), reason);
        }
    }

    #[test]
    fn locale_flag_normalizes_and_falls_back_to_english() {
        for (input, expected) in [
            ("ja-jp", "Arigatou!"),
            ("en-US", "Thank you!"),
            ("bad!", "Thank you!"),
            ("fr-FR", "Thank you!"),
        ] {
            let options =
                crate::Options::parse(["--locale", input].into_iter().map(Into::into)).unwrap();
            assert_eq!(
                Speech::new(&options.locale.unwrap()).resolve(Thanks),
                expected
            );
        }
    }
}
