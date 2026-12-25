//! Single-prompt progressive onboarding scaffold (`P107`).
//!
//! Surfaces at most ONE contextual affordance prompt at a time and advances
//! automatically as the player naturally acts (`Move -> Interact ->
//! GatherOrCraft -> Socialize -> Complete`) without modal popups or tutorial
//! walls. Strictly presentation-only: touches no simulation, journal, or save.

use crate::{
    dialogue::Speech,
    glyphs::{GlyphFamily, PromptControl, glyph_label},
};
use bevy::prelude::Resource;

/// Monotonic progressive onboarding tiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ScaffoldTier {
    #[default]
    Move,
    Interact,
    GatherOrCraft,
    Socialize,
    Complete,
}

impl ScaffoldTier {
    pub const fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Move => Self::Interact,
            Self::Interact => Self::GatherOrCraft,
            Self::GatherOrCraft => Self::Socialize,
            Self::Socialize | Self::Complete => Self::Complete,
        }
    }
}

/// Client-observed player actions that naturally advance the onboarding tiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayerAction {
    Moved,
    Interacted,
    Gathered,
    Crafted,
    Socialized,
}

/// Single contextual affordance prompt surfaced to the HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScaffoldPrompt {
    pub tier: ScaffoldTier,
    pub control: PromptControl,
    pub glyph: &'static str,
    pub locale_key: &'static str,
    pub fallback_text: &'static str,
}

impl ScaffoldPrompt {
    /// Formats `"[<glyph>] <localized label>"` for the active locale without
    /// mutating simulation or HUD layout state.
    pub fn format(&self, speech: &Speech) -> String {
        let label = speech.label(self.locale_key);
        if label.starts_with('{') && label.ends_with('}') {
            format!("[{}] {}", self.glyph, self.fallback_text)
        } else {
            format!("[{}] {}", self.glyph, label)
        }
    }
}

const BIT_MOVED: u8 = 1 << 0;
const BIT_INTERACTED: u8 = 1 << 1;
const BIT_GATHERED_OR_CRAFTED: u8 = 1 << 2;
const BIT_SOCIALIZED: u8 = 1 << 3;
const ALL_BITS: u8 = BIT_MOVED | BIT_INTERACTED | BIT_GATHERED_OR_CRAFTED | BIT_SOCIALIZED;

/// Deterministic presentation-only onboarding state machine.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnboardingScaffold {
    tier: ScaffoldTier,
    completed_mask: u8,
    glyph_family: GlyphFamily,
    suppressed: bool,
}

impl Default for OnboardingScaffold {
    fn default() -> Self {
        Self::new()
    }
}

impl OnboardingScaffold {
    pub const fn new() -> Self {
        Self {
            tier: ScaffoldTier::Move,
            completed_mask: 0,
            glyph_family: GlyphFamily::KeyboardMouse,
            suppressed: false,
        }
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
    pub const fn tier(&self) -> ScaffoldTier {
        self.tier
    }

    pub const fn is_complete(&self) -> bool {
        self.tier.is_complete()
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
    pub const fn glyph_family(&self) -> GlyphFamily {
        self.glyph_family
    }

    pub fn set_glyph_family(&mut self, family: GlyphFamily) {
        self.glyph_family = family;
    }

    /// Temporarily hides the affordance prompt (for example during hidden
    /// captures or while the customizer is open) without losing progress.
    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
    pub const fn is_suppressed(&self) -> bool {
        self.suppressed
    }

    /// Permanently dismisses onboarding prompts for this session.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no setting turns the prompts off yet")
    )]
    pub fn dismiss(&mut self) {
        self.completed_mask = ALL_BITS;
        self.tier = ScaffoldTier::Complete;
    }

    /// Records a player action and advances [`ScaffoldTier`] monotonically
    /// whenever the active tier (and any already-completed follow-up tiers) are
    /// satisfied. Returns `true` if the visible tier changed.
    pub fn record_action(&mut self, action: PlayerAction) -> bool {
        let bit = match action {
            PlayerAction::Moved => BIT_MOVED,
            PlayerAction::Interacted => BIT_INTERACTED,
            PlayerAction::Gathered | PlayerAction::Crafted => BIT_GATHERED_OR_CRAFTED,
            PlayerAction::Socialized => BIT_SOCIALIZED,
        };
        self.completed_mask |= bit;
        let before = self.tier;
        while self.is_current_tier_satisfied() {
            self.tier = self.tier.next();
        }
        self.tier != before
    }

    const fn is_current_tier_satisfied(&self) -> bool {
        match self.tier {
            ScaffoldTier::Move => (self.completed_mask & BIT_MOVED) != 0,
            ScaffoldTier::Interact => (self.completed_mask & BIT_INTERACTED) != 0,
            ScaffoldTier::GatherOrCraft => (self.completed_mask & BIT_GATHERED_OR_CRAFTED) != 0,
            ScaffoldTier::Socialize => (self.completed_mask & BIT_SOCIALIZED) != 0,
            ScaffoldTier::Complete => false,
        }
    }

    /// Returns the single active contextual affordance prompt for the scaffold's
    /// tracked [`GlyphFamily`], or `None` once complete or suppressed.
    pub const fn active_prompt(&self) -> Option<ScaffoldPrompt> {
        self.active_prompt_for(self.glyph_family)
    }

    /// Like [`Self::active_prompt`], rendered for an explicit [`GlyphFamily`].
    pub const fn active_prompt_for(&self, family: GlyphFamily) -> Option<ScaffoldPrompt> {
        if self.suppressed {
            return None;
        }
        match self.tier {
            ScaffoldTier::Move => Some(ScaffoldPrompt {
                tier: ScaffoldTier::Move,
                control: PromptControl::Move,
                glyph: glyph_label(family, PromptControl::Move),
                locale_key: "scaffold-move",
                fallback_text: "Move around the plaza",
            }),
            ScaffoldTier::Interact => Some(ScaffoldPrompt {
                tier: ScaffoldTier::Interact,
                control: PromptControl::Interact,
                glyph: glyph_label(family, PromptControl::Interact),
                locale_key: "scaffold-interact",
                fallback_text: "Greet a nearby resident",
            }),
            ScaffoldTier::GatherOrCraft => Some(ScaffoldPrompt {
                tier: ScaffoldTier::GatherOrCraft,
                control: PromptControl::Gather,
                glyph: glyph_label(family, PromptControl::Gather),
                locale_key: "scaffold-gather-craft",
                fallback_text: "Gather materials or craft at a workshop",
            }),
            ScaffoldTier::Socialize => Some(ScaffoldPrompt {
                tier: ScaffoldTier::Socialize,
                control: PromptControl::Gift,
                glyph: glyph_label(family, PromptControl::Gift),
                locale_key: "scaffold-socialize",
                fallback_text: "Gift a craft or lend a resident a hand",
            }),
            ScaffoldTier::Complete => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_prompt_progresses_linearly_through_all_tiers_to_complete() {
        let mut scaffold = OnboardingScaffold::new();
        assert_eq!(scaffold.tier(), ScaffoldTier::Move);
        let p0 = scaffold.active_prompt().unwrap();
        assert_eq!(p0.tier, ScaffoldTier::Move);
        assert_eq!(p0.glyph, "WASD");
        assert_eq!(p0.locale_key, "scaffold-move");

        assert!(scaffold.record_action(PlayerAction::Moved));
        assert_eq!(scaffold.tier(), ScaffoldTier::Interact);
        let p1 = scaffold.active_prompt().unwrap();
        assert_eq!(p1.tier, ScaffoldTier::Interact);
        assert_eq!(p1.glyph, "E");
        assert_eq!(p1.locale_key, "scaffold-interact");

        // Repeating a completed action is a no-op and never regresses.
        assert!(!scaffold.record_action(PlayerAction::Moved));
        assert_eq!(scaffold.tier(), ScaffoldTier::Interact);

        assert!(scaffold.record_action(PlayerAction::Interacted));
        assert_eq!(scaffold.tier(), ScaffoldTier::GatherOrCraft);
        let p2 = scaffold.active_prompt().unwrap();
        assert_eq!(p2.tier, ScaffoldTier::GatherOrCraft);
        assert_eq!(p2.glyph, "F");

        assert!(scaffold.record_action(PlayerAction::Gathered));
        assert_eq!(scaffold.tier(), ScaffoldTier::Socialize);
        let p3 = scaffold.active_prompt().unwrap();
        assert_eq!(p3.tier, ScaffoldTier::Socialize);
        assert_eq!(p3.glyph, "G");

        assert!(scaffold.record_action(PlayerAction::Socialized));
        assert_eq!(scaffold.tier(), ScaffoldTier::Complete);
        assert!(scaffold.is_complete());
        assert_eq!(scaffold.active_prompt(), None);

        // Further actions keep Complete and never resurface a prompt.
        assert!(!scaffold.record_action(PlayerAction::Crafted));
        assert_eq!(scaffold.active_prompt(), None);
    }

    #[test]
    fn crafting_satisfies_gather_or_craft_and_out_of_order_skips_completed_tiers() {
        let mut scaffold = OnboardingScaffold::new();
        // Performing a later action early remembers completion without jumping
        // past the current Move prompt.
        assert!(!scaffold.record_action(PlayerAction::Crafted));
        assert_eq!(scaffold.tier(), ScaffoldTier::Move);

        assert!(scaffold.record_action(PlayerAction::Moved));
        assert_eq!(scaffold.tier(), ScaffoldTier::Interact);

        // Once Interact completes, GatherOrCraft is already satisfied by Crafted.
        assert!(scaffold.record_action(PlayerAction::Interacted));
        assert_eq!(scaffold.tier(), ScaffoldTier::Socialize);

        assert!(scaffold.record_action(PlayerAction::Socialized));
        assert!(scaffold.is_complete());
        assert_eq!(scaffold.active_prompt(), None);
    }

    #[test]
    fn prompts_adapt_glyphs_respect_suppression_and_format_in_both_locales() {
        let mut scaffold = OnboardingScaffold::new();
        scaffold.set_glyph_family(GlyphFamily::PlayStation);
        assert_eq!(scaffold.glyph_family(), GlyphFamily::PlayStation);
        assert_eq!(scaffold.active_prompt().unwrap().glyph, "L3");
        assert_eq!(
            scaffold
                .active_prompt_for(GlyphFamily::Switch)
                .unwrap()
                .glyph,
            "LS"
        );

        // Suppression hides the prompt temporarily without losing tier state.
        scaffold.set_suppressed(true);
        assert!(scaffold.is_suppressed());
        assert_eq!(scaffold.active_prompt(), None);
        scaffold.set_suppressed(false);
        assert_eq!(scaffold.active_prompt().unwrap().tier, ScaffoldTier::Move);

        // Every tier formats cleanly in both shipped locales with no missing keys.
        for locale in ["en-US", "ja-JP"] {
            let speech = Speech::new(locale);
            let mut s = OnboardingScaffold::new();
            for action in [
                PlayerAction::Moved,
                PlayerAction::Interacted,
                PlayerAction::Gathered,
                PlayerAction::Socialized,
            ] {
                let prompt = s.active_prompt().unwrap();
                let formatted = prompt.format(&speech);
                assert!(!formatted.is_empty(), "{locale} {:?}", prompt.tier);
                assert!(!formatted.contains('{'), "{locale} {formatted}");
                assert!(formatted.starts_with('['), "{locale} {formatted}");
                s.record_action(action);
            }
            assert_eq!(s.active_prompt(), None);
        }

        // Dismiss completes immediately without modals.
        scaffold.dismiss();
        assert!(scaffold.is_complete());
        assert_eq!(scaffold.active_prompt(), None);
    }
}
