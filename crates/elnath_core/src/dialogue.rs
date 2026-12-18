//! A transient view of an interaction. Never serialized into a command or save.
use crate::{ItemKind, Personality};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialogue<'a> {
    Greeting(Personality),
    Guarded,
    Trusted,
    Offer {
        kind: ItemKind,
        minimum_quality: u8,
    },
    Help {
        favours: u32,
    },
    Thanks,
    Gift {
        quality: u8,
        skill_level: u8,
    },
    OrderFilled {
        quality: u8,
    },
    NewsCraft {
        witness: &'a str,
        maker: usize,
        quality: u8,
    },
    NewsHelp {
        witness: &'a str,
    },
    NewsStorm {
        witness: &'a str,
    },
    NewsSupplies {
        witness: &'a str,
    },
    NewsSpace {
        witness: &'a str,
    },
}
