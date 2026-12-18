//! Embedded, client-only speech. The same line goes to the HUD and the addressed rig.
use crate::{expression::Reply, hud::Feedback};
use bevy::{ecs::system::SystemParam, prelude::*};
use elnath_core::{Dialogue, ItemKind, Personality};
use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use unic_langid::LanguageIdentifier;

const LOCALES: [(&str, &str); 2] = [
    ("en-US", include_str!("../../../assets/locales/en-US.ftl")),
    ("ja-JP", include_str!("../../../assets/locales/ja-JP.ftl")),
];

#[derive(Resource)]
pub struct Speech(FluentBundle<FluentResource>);

impl Default for Speech {
    fn default() -> Self {
        Self::new("en-US")
    }
}

impl Speech {
    pub fn new(request: &str) -> Self {
        let requested = request.parse::<LanguageIdentifier>().ok();
        let (tag, source) = LOCALES
            .iter()
            .copied()
            .find(|(tag, _)| requested.as_ref().is_some_and(|id| id == tag))
            .unwrap_or(LOCALES[0]);
        let mut bundle = FluentBundle::new_concurrent(vec![tag.parse().unwrap()]);
        // Both locales are LTR. Invisible isolation marks would delay mouth cues.
        bundle.set_use_isolating(false);
        let resource =
            FluentResource::try_new(source.to_owned()).expect("invalid dialogue resource");
        bundle
            .add_resource(resource)
            .expect("duplicate dialogue key");
        Self(bundle)
    }

    fn format(&self, key: &str, args: &FluentArgs) -> String {
        let pattern = self
            .0
            .get_message(key)
            .and_then(|m| m.value())
            .unwrap_or_else(|| panic!("missing dialogue: {key}"));
        let mut errors = vec![];
        let line = self.0.format_pattern(pattern, Some(args), &mut errors);
        assert!(errors.is_empty(), "{key}: {errors:?}");
        line.into_owned()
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
    speech: Res<'w, Speech>,
    replies: MessageWriter<'w, Reply>,
}

impl Conversation<'_> {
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
    fn every_key_formats_in_every_locale() {
        let witness = "Ren";
        for (tag, _) in LOCALES {
            let speech = Speech::new(tag);
            assert_eq!(speech.0.locales[0].to_string(), tag);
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
