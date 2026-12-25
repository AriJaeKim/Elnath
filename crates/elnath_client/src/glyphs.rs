//! Drift-immune active input-device switcher and ASCII-safe glyph prompt labels.
//!
//! Presentation only: switches displayed control prompts between keyboard/mouse
//! and controller families only on explicit button presses or sustained stick
//! deflection (`>= 0.35` for `>= 2` consecutive frames), preventing prompt
//! flicker from idle analog drift.

pub use crate::input::GlyphFamily;
use crate::input::{
    CrossHotbarLite, HotbarAction, HotbarBank, HotbarDirection, HotbarSlot, STICK_ACTIVITY_FRAMES,
    STICK_ACTIVITY_THRESHOLD, StickActivityHysteresis,
};
use bevy::prelude::Resource;

/// Minimum intentional mouse movement (pixels per frame) required for sustained
/// mouse-only switching from gamepad back to keyboard/mouse.
pub const MOUSE_ACTIVITY_THRESHOLD_PX: f32 = 8.0;
/// Consecutive frames of intentional mouse movement required before switching.
pub const MOUSE_ACTIVITY_FRAMES: u8 = 2;
/// Pure-ASCII placeholder shown when a hotbar-backed control is unbound on a gamepad.
pub const UNBOUND_GLYPH: &str = "--";

/// Canonical logical controls whose prompt glyph adapts to the active device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PromptControl {
    Move,
    Jump,
    Interact,
    Gather,
    Craft,
    CycleRecipe,
    Gift,
    UseItem,
    Dodge,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no prompt names a raw button yet")
    )]
    LeftTrigger,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no prompt names a raw button yet")
    )]
    RightTrigger,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no prompt names a raw button yet")
    )]
    North,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no prompt names a raw button yet")
    )]
    East,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no prompt names a raw button yet")
    )]
    South,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no prompt names a raw button yet")
    )]
    West,
    Help,
    Customize,
}

impl PromptControl {
    /// Returns the [`HotbarAction`] bound to this control on [`CrossHotbarLite`],
    /// or `None` for standalone controls (movement, jump, raw buttons, menus).
    pub const fn hotbar_action(self) -> Option<HotbarAction> {
        match self {
            Self::Interact => Some(HotbarAction::GreetOrHelp),
            Self::Gather => Some(HotbarAction::Gather),
            Self::Craft => Some(HotbarAction::Craft),
            Self::CycleRecipe => Some(HotbarAction::CycleRecipe),
            Self::Gift => Some(HotbarAction::Gift),
            Self::UseItem => Some(HotbarAction::UseConsumable),
            Self::Dodge => Some(HotbarAction::Dodge),
            Self::Move
            | Self::Jump
            | Self::LeftTrigger
            | Self::RightTrigger
            | Self::North
            | Self::East
            | Self::South
            | Self::West
            | Self::Help
            | Self::Customize => None,
        }
    }
}

const fn kbm_action_label(action: HotbarAction) -> &'static str {
    use HotbarAction::*;
    match action {
        Gather => "F",
        GreetOrHelp => "E",
        Craft => "C",
        CycleRecipe => "R",
        Gift => "G",
        UseConsumable => "U",
        Dodge => "SHIFT",
        LightStrike => "J",
        HeavyStrike => "N",
        ToggleShield => "H",
        TeaBreak => "T",
        Customize => "K",
        ToggleHelp => "F1",
    }
}

/// Pure-ASCII, allocation-free chord label for one [`CrossHotbarLite`] slot on
/// a gamepad family (e.g. `"LT+B"`, `"L2+Circle"`, `"ZL+A"`, `"L2+East"`).
///
/// Returns `None` for [`GlyphFamily::KeyboardMouse`], which binds direct keys
/// per action rather than trigger chords.
pub const fn glyph_label_for_binding(
    family: GlyphFamily,
    slot: HotbarSlot,
) -> Option<&'static str> {
    use GlyphFamily::*;
    use HotbarBank::*;
    use HotbarDirection::*;
    match (family, slot.bank, slot.direction) {
        (KeyboardMouse, _, _) => None,

        (Xbox, Left, North) => Some("LT+Y"),
        (Xbox, Left, East) => Some("LT+B"),
        (Xbox, Left, South) => Some("LT+A"),
        (Xbox, Left, West) => Some("LT+X"),
        (Xbox, Right, North) => Some("RT+Y"),
        (Xbox, Right, East) => Some("RT+B"),
        (Xbox, Right, South) => Some("RT+A"),
        (Xbox, Right, West) => Some("RT+X"),

        (PlayStation, Left, North) => Some("L2+Triangle"),
        (PlayStation, Left, East) => Some("L2+Circle"),
        (PlayStation, Left, South) => Some("L2+Cross"),
        (PlayStation, Left, West) => Some("L2+Square"),
        (PlayStation, Right, North) => Some("R2+Triangle"),
        (PlayStation, Right, East) => Some("R2+Circle"),
        (PlayStation, Right, South) => Some("R2+Cross"),
        (PlayStation, Right, West) => Some("R2+Square"),

        (Switch, Left, North) => Some("ZL+X"),
        (Switch, Left, East) => Some("ZL+A"),
        (Switch, Left, South) => Some("ZL+B"),
        (Switch, Left, West) => Some("ZL+Y"),
        (Switch, Right, North) => Some("ZR+X"),
        (Switch, Right, East) => Some("ZR+A"),
        (Switch, Right, South) => Some("ZR+B"),
        (Switch, Right, West) => Some("ZR+Y"),

        (GenericGamepad, Left, North) => Some("L2+North"),
        (GenericGamepad, Left, East) => Some("L2+East"),
        (GenericGamepad, Left, South) => Some("L2+South"),
        (GenericGamepad, Left, West) => Some("L2+West"),
        (GenericGamepad, Right, North) => Some("R2+North"),
        (GenericGamepad, Right, East) => Some("R2+East"),
        (GenericGamepad, Right, South) => Some("R2+South"),
        (GenericGamepad, Right, West) => Some("R2+West"),
    }
}

/// Pure-ASCII, allocation-free glyph label for a [`HotbarAction`] derived from
/// `hotbar`'s active bindings on gamepads or direct key bindings on keyboard/mouse.
pub const fn glyph_label_for_action(
    family: GlyphFamily,
    hotbar: &CrossHotbarLite,
    action: HotbarAction,
) -> Option<&'static str> {
    if !family.is_gamepad() {
        return Some(kbm_action_label(action));
    }
    match hotbar.slot_for_action(action) {
        Some(slot) => glyph_label_for_binding(family, slot),
        None => None,
    }
}

/// Pure-ASCII, allocation-free glyph prompt string for a `(GlyphFamily, PromptControl)`,
/// deriving chorded palette labels directly from `hotbar`'s active bindings.
pub const fn glyph_label_with_hotbar(
    family: GlyphFamily,
    control: PromptControl,
    hotbar: &CrossHotbarLite,
) -> &'static str {
    if let Some(action) = control.hotbar_action() {
        return match glyph_label_for_action(family, hotbar, action) {
            Some(label) => label,
            None => UNBOUND_GLYPH,
        };
    }
    use GlyphFamily::*;
    use PromptControl::*;
    match (family, control) {
        (KeyboardMouse, Move) => "WASD",
        (KeyboardMouse, Jump) => "SPACE",
        (KeyboardMouse, LeftTrigger) => "LT",
        (KeyboardMouse, RightTrigger) => "RT",
        (KeyboardMouse, North) => "W",
        (KeyboardMouse, East) => "D",
        (KeyboardMouse, South) => "S",
        (KeyboardMouse, West) => "A",
        (KeyboardMouse, Help) => "F1",
        (KeyboardMouse, Customize) => "K",

        (Xbox, Move) => "LS",
        (Xbox, Jump) => "A",
        (Xbox, LeftTrigger) => "LT",
        (Xbox, RightTrigger) => "RT",
        (Xbox, North) => "Y",
        (Xbox, East) => "B",
        (Xbox, South) => "A",
        (Xbox, West) => "X",
        (Xbox, Help) => "VIEW",
        (Xbox, Customize) => "MENU",

        (PlayStation, Move) => "L3",
        (PlayStation, Jump) => "Cross",
        (PlayStation, LeftTrigger) => "L2",
        (PlayStation, RightTrigger) => "R2",
        (PlayStation, North) => "Triangle",
        (PlayStation, East) => "Circle",
        (PlayStation, South) => "Cross",
        (PlayStation, West) => "Square",
        (PlayStation, Help) => "Create",
        (PlayStation, Customize) => "Options",

        (Switch, Move) => "LS",
        (Switch, Jump) => "B",
        (Switch, LeftTrigger) => "ZL",
        (Switch, RightTrigger) => "ZR",
        (Switch, North) => "X",
        (Switch, East) => "A",
        (Switch, South) => "B",
        (Switch, West) => "Y",
        (Switch, Help) => "-",
        (Switch, Customize) => "+",

        (GenericGamepad, Move) => "LS",
        (GenericGamepad, Jump) => "South",
        (GenericGamepad, LeftTrigger) => "L2",
        (GenericGamepad, RightTrigger) => "R2",
        (GenericGamepad, North) => "North",
        (GenericGamepad, East) => "East",
        (GenericGamepad, South) => "South",
        (GenericGamepad, West) => "West",
        (GenericGamepad, Help) => "Select",
        (GenericGamepad, Customize) => "Start",

        // Hotbar-backed controls return early via `control.hotbar_action()`.
        (_, Interact | Gather | Craft | CycleRecipe | Gift | UseItem | Dodge) => UNBOUND_GLYPH,
    }
}

/// Pure-ASCII, allocation-free glyph prompt string for a `(GlyphFamily, PromptControl)`
/// aligned with [`CrossHotbarLite::DEFAULT`].
pub const fn glyph_label(family: GlyphFamily, control: PromptControl) -> &'static str {
    glyph_label_with_hotbar(family, control, &CrossHotbarLite::DEFAULT)
}

/// One frame's presentation-only device activity snapshot fed into [`ActiveGlyphFamily`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputActivity {
    /// Any explicit keyboard key or mouse button press this frame.
    pub keyboard_or_mouse_button: bool,
    /// Raw mouse pointer motion delta in pixels this frame.
    pub mouse_delta_px: (f32, f32),
    /// Reporting controller family (if any gamepad is connected).
    pub gamepad_family: Option<GlyphFamily>,
    /// Any explicit digital gamepad button or trigger press this frame.
    pub gamepad_button_pressed: bool,
    /// Raw left stick `(x, y)` axes (`-1.0..=1.0`).
    pub left_stick: (f32, f32),
    /// Raw right stick `(x, y)` axes (`-1.0..=1.0`).
    pub right_stick: (f32, f32),
}

/// Drift-immune active input-device tracker.
///
/// Switches to a gamepad family only on an explicit gamepad button press or
/// sustained stick deflection `>= 0.35` for `>= 2` consecutive frames, and
/// switches back to keyboard/mouse only on an explicit key/button press or
/// sustained intentional mouse movement. Idle analog drift never causes prompt
/// flicker.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct ActiveGlyphFamily {
    active: GlyphFamily,
    pending_gamepad: Option<GlyphFamily>,
    left_stick: StickActivityHysteresis,
    right_stick: StickActivityHysteresis,
    mouse_frames: u8,
}

impl Default for ActiveGlyphFamily {
    fn default() -> Self {
        Self::new()
    }
}

impl ActiveGlyphFamily {
    pub const fn new() -> Self {
        Self {
            active: GlyphFamily::KeyboardMouse,
            pending_gamepad: None,
            left_stick: StickActivityHysteresis::new(
                STICK_ACTIVITY_THRESHOLD,
                STICK_ACTIVITY_FRAMES,
            ),
            right_stick: StickActivityHysteresis::new(
                STICK_ACTIVITY_THRESHOLD,
                STICK_ACTIVITY_FRAMES,
            ),
            mouse_frames: 0,
        }
    }

    pub const fn active(&self) -> GlyphFamily {
        self.active
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "prompts pass the live hotbar"))]
    pub const fn label(&self, control: PromptControl) -> &'static str {
        glyph_label(self.active, control)
    }

    pub const fn label_with_hotbar(
        &self,
        control: PromptControl,
        hotbar: &CrossHotbarLite,
    ) -> &'static str {
        glyph_label_with_hotbar(self.active, control, hotbar)
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no panel lists hotbar slots yet")
    )]
    pub const fn binding_label(&self, slot: HotbarSlot) -> Option<&'static str> {
        glyph_label_for_binding(self.active, slot)
    }

    pub const fn action_label(
        &self,
        hotbar: &CrossHotbarLite,
        action: HotbarAction,
    ) -> Option<&'static str> {
        glyph_label_for_action(self.active, hotbar, action)
    }

    /// Processes one frame of [`InputActivity`] and returns the active [`GlyphFamily`].
    pub fn update(&mut self, activity: InputActivity) -> GlyphFamily {
        // Track intentional mouse movement with 2-frame hysteresis so desk
        // vibration cannot pull prompts off an active gamepad.
        let (mx, my) = activity.mouse_delta_px;
        let mouse_moved = mx.is_finite()
            && my.is_finite()
            && f64::from(mx).hypot(f64::from(my)) >= f64::from(MOUSE_ACTIVITY_THRESHOLD_PX);
        if mouse_moved {
            self.mouse_frames = self.mouse_frames.saturating_add(1);
        } else {
            self.mouse_frames = 0;
        }
        let kbm_intent =
            activity.keyboard_or_mouse_button || self.mouse_frames >= MOUSE_ACTIVITY_FRAMES;

        let reporting_pad = activity.gamepad_family.filter(|fam| fam.is_gamepad());
        let gamepad_intent = if let Some(fam) = reporting_pad {
            // Reset stick streaks if a different controller family began reporting.
            if self.pending_gamepad != Some(fam) {
                self.pending_gamepad = Some(fam);
                self.left_stick.reset();
                self.right_stick.reset();
            }
            let left_active = self
                .left_stick
                .update(activity.left_stick.0, activity.left_stick.1);
            let right_active = self
                .right_stick
                .update(activity.right_stick.0, activity.right_stick.1);
            activity.gamepad_button_pressed || left_active || right_active
        } else {
            self.pending_gamepad = None;
            self.left_stick.reset();
            self.right_stick.reset();
            false
        };

        match (kbm_intent, gamepad_intent, reporting_pad) {
            (true, false, _) => {
                self.active = GlyphFamily::KeyboardMouse;
                self.left_stick.reset();
                self.right_stick.reset();
            }
            (false, true, Some(fam)) => {
                self.active = fam;
                self.mouse_frames = 0;
            }
            // Simultaneous activity or idle drift preserves the current family.
            _ => {}
        }

        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_analog_drift_and_one_frame_spikes_never_flicker_prompts() {
        let mut switcher = ActiveGlyphFamily::new();
        assert_eq!(switcher.active(), GlyphFamily::KeyboardMouse);
        assert_eq!(switcher.label(PromptControl::Move), "WASD");

        // 1,000 frames of continuous analog drift (< 0.35) never switch from KBM.
        for i in 0..1_000 {
            let drift = 0.34 * ((i as f32) * 0.07).sin();
            let fam = switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::Xbox),
                left_stick: (drift, 0.0),
                right_stick: (0.0, -drift),
                ..Default::default()
            });
            assert_eq!(fam, GlyphFamily::KeyboardMouse);
        }

        // Single-frame stick spike >= 0.35 followed by drift stays on KBM.
        assert_eq!(
            switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::Xbox),
                left_stick: (0.85, 0.0),
                ..Default::default()
            }),
            GlyphFamily::KeyboardMouse
        );
        assert_eq!(
            switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::Xbox),
                left_stick: (0.20, 0.0),
                ..Default::default()
            }),
            GlyphFamily::KeyboardMouse
        );
    }

    #[test]
    fn sustained_stick_deflection_or_button_press_switches_cleanly() {
        let mut switcher = ActiveGlyphFamily::new();

        // 2 consecutive frames at >= 0.35 switch cleanly to PlayStation.
        let sustained = InputActivity {
            gamepad_family: Some(GlyphFamily::PlayStation),
            right_stick: (0.35, 0.0),
            ..Default::default()
        };
        assert_eq!(switcher.update(sustained), GlyphFamily::KeyboardMouse);
        assert_eq!(switcher.update(sustained), GlyphFamily::PlayStation);
        assert_eq!(switcher.label(PromptControl::Jump), "Cross");
        assert_eq!(switcher.label(PromptControl::LeftTrigger), "L2");

        // Tiny mouse jitter (2 px) never flickers prompts away from PlayStation.
        for _ in 0..50 {
            assert_eq!(
                switcher.update(InputActivity {
                    mouse_delta_px: (2.0, -1.0),
                    gamepad_family: Some(GlyphFamily::PlayStation),
                    ..Default::default()
                }),
                GlyphFamily::PlayStation
            );
        }

        // Explicit keyboard press switches back immediately on 1 frame.
        assert_eq!(
            switcher.update(InputActivity {
                keyboard_or_mouse_button: true,
                gamepad_family: Some(GlyphFamily::PlayStation),
                left_stick: (0.20, 0.15),
                ..Default::default()
            }),
            GlyphFamily::KeyboardMouse
        );

        // Explicit gamepad button press switches immediately on 1 frame.
        assert_eq!(
            switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::Switch),
                gamepad_button_pressed: true,
                ..Default::default()
            }),
            GlyphFamily::Switch
        );
        assert_eq!(switcher.label(PromptControl::LeftTrigger), "ZL");
        assert_eq!(switcher.label(PromptControl::RightTrigger), "ZR");
    }

    #[test]
    fn cross_controller_streaks_simultaneous_input_and_nan_stay_stable() {
        let mut switcher = ActiveGlyphFamily::new();

        // 1 frame Xbox + 1 frame PlayStation cannot sum into a 2-frame switch.
        assert_eq!(
            switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::Xbox),
                left_stick: (0.60, 0.0),
                ..Default::default()
            }),
            GlyphFamily::KeyboardMouse
        );
        assert_eq!(
            switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::PlayStation),
                left_stick: (0.60, 0.0),
                ..Default::default()
            }),
            GlyphFamily::KeyboardMouse
        );
        // Second consecutive PlayStation frame completes the switch.
        assert_eq!(
            switcher.update(InputActivity {
                gamepad_family: Some(GlyphFamily::PlayStation),
                left_stick: (0.60, 0.0),
                ..Default::default()
            }),
            GlyphFamily::PlayStation
        );

        // Simultaneous KBM + gamepad input keeps current family (no flicker).
        assert_eq!(
            switcher.update(InputActivity {
                keyboard_or_mouse_button: true,
                gamepad_family: Some(GlyphFamily::PlayStation),
                gamepad_button_pressed: true,
                ..Default::default()
            }),
            GlyphFamily::PlayStation
        );

        // Non-finite axes/deltas never panic or flip state.
        assert_eq!(
            switcher.update(InputActivity {
                mouse_delta_px: (f32::NAN, f32::INFINITY),
                gamepad_family: Some(GlyphFamily::PlayStation),
                left_stick: (f32::NAN, 0.0),
                right_stick: (f32::NEG_INFINITY, 0.0),
                ..Default::default()
            }),
            GlyphFamily::PlayStation
        );
    }

    #[test]
    fn all_glyph_labels_are_non_empty_ascii() {
        let families = [
            GlyphFamily::KeyboardMouse,
            GlyphFamily::Xbox,
            GlyphFamily::PlayStation,
            GlyphFamily::Switch,
            GlyphFamily::GenericGamepad,
        ];
        let controls = [
            PromptControl::Move,
            PromptControl::Jump,
            PromptControl::Interact,
            PromptControl::Gather,
            PromptControl::Craft,
            PromptControl::CycleRecipe,
            PromptControl::Gift,
            PromptControl::UseItem,
            PromptControl::Dodge,
            PromptControl::LeftTrigger,
            PromptControl::RightTrigger,
            PromptControl::North,
            PromptControl::East,
            PromptControl::South,
            PromptControl::West,
            PromptControl::Help,
            PromptControl::Customize,
        ];
        for family in families {
            for control in controls {
                let label = glyph_label(family, control);
                assert!(
                    !label.is_empty() && label.is_ascii(),
                    "{family:?} {control:?}"
                );
            }
        }
    }

    #[test]
    fn hotbar_glyphs_match_cross_hotbar_lite_dispatch_across_all_families() {
        let gamepad_families = [
            GlyphFamily::Xbox,
            GlyphFamily::PlayStation,
            GlyphFamily::Switch,
            GlyphFamily::GenericGamepad,
        ];
        let mut xhb = CrossHotbarLite::default();

        // Every chord slot's label matches "<trigger>+<face>" across all 4 gamepad families
        // and returns None on KeyboardMouse.
        for idx in 0..HotbarSlot::COUNT {
            let slot = HotbarSlot::from_index(idx).unwrap();
            assert_eq!(
                glyph_label_for_binding(GlyphFamily::KeyboardMouse, slot),
                None
            );
            let trigger_ctrl = match slot.bank {
                HotbarBank::Left => PromptControl::LeftTrigger,
                HotbarBank::Right => PromptControl::RightTrigger,
            };
            let dir_ctrl = match slot.direction {
                HotbarDirection::North => PromptControl::North,
                HotbarDirection::East => PromptControl::East,
                HotbarDirection::South => PromptControl::South,
                HotbarDirection::West => PromptControl::West,
            };
            for family in gamepad_families {
                let expected = format!(
                    "{}+{}",
                    glyph_label(family, trigger_ctrl),
                    glyph_label(family, dir_ctrl)
                );
                assert_eq!(
                    glyph_label_for_binding(family, slot),
                    Some(expected.as_str()),
                    "{family:?} {slot:?}"
                );
            }
        }

        // Verify live CrossHotbarLite::dispatch() agrees with glyph_label() for every
        // chorded PromptControl across all 5 families.
        let chorded_controls = [
            (PromptControl::Gather, HotbarAction::Gather, "F"),
            (PromptControl::Interact, HotbarAction::GreetOrHelp, "E"),
            (PromptControl::Craft, HotbarAction::Craft, "C"),
            (PromptControl::CycleRecipe, HotbarAction::CycleRecipe, "R"),
            (PromptControl::Gift, HotbarAction::Gift, "G"),
            (PromptControl::UseItem, HotbarAction::UseConsumable, "U"),
            (PromptControl::Dodge, HotbarAction::Dodge, "SHIFT"),
        ];

        for (control, expected_action, expected_kbm) in chorded_controls {
            assert_eq!(control.hotbar_action(), Some(expected_action));
            assert_eq!(
                glyph_label(GlyphFamily::KeyboardMouse, control),
                expected_kbm
            );
            assert_eq!(
                glyph_label_for_action(GlyphFamily::KeyboardMouse, &xhb, expected_action),
                Some(expected_kbm)
            );

            let slot = xhb.slot_for_action(expected_action).unwrap();
            let (lt, rt) = match slot.bank {
                HotbarBank::Left => (1.0, 0.0),
                HotbarBank::Right => (0.0, 1.0),
            };
            assert_eq!(xhb.update_triggers(lt, rt), Some(slot.bank));
            assert_eq!(xhb.dispatch(slot.direction), Some((slot, expected_action)));

            for family in gamepad_families {
                let expected_chord = glyph_label_for_binding(family, slot).unwrap();
                assert_eq!(
                    glyph_label(family, control),
                    expected_chord,
                    "{family:?} {control:?} drifted from {slot:?}"
                );
                assert_eq!(
                    glyph_label_for_action(family, &xhb, expected_action),
                    Some(expected_chord)
                );
            }
        }

        // Explicit spot checks for the previously mismatched Interact & Dodge chords.
        assert_eq!(
            glyph_label(GlyphFamily::Xbox, PromptControl::Interact),
            "LT+B"
        );
        assert_eq!(glyph_label(GlyphFamily::Xbox, PromptControl::Dodge), "RT+A");
        assert_eq!(
            glyph_label(GlyphFamily::PlayStation, PromptControl::Interact),
            "L2+Circle"
        );
        assert_eq!(
            glyph_label(GlyphFamily::PlayStation, PromptControl::Dodge),
            "R2+Cross"
        );
        assert_eq!(
            glyph_label(GlyphFamily::Switch, PromptControl::Interact),
            "ZL+A"
        );
        assert_eq!(
            glyph_label(GlyphFamily::Switch, PromptControl::Dodge),
            "ZR+B"
        );
        assert_eq!(
            glyph_label(GlyphFamily::GenericGamepad, PromptControl::Interact),
            "L2+East"
        );
        assert_eq!(
            glyph_label(GlyphFamily::GenericGamepad, PromptControl::Dodge),
            "R2+South"
        );

        // Standalone controls are explicitly separate from CrossHotbarLite slots.
        for standalone in [
            PromptControl::Move,
            PromptControl::Jump,
            PromptControl::LeftTrigger,
            PromptControl::RightTrigger,
            PromptControl::North,
            PromptControl::East,
            PromptControl::South,
            PromptControl::West,
            PromptControl::Help,
            PromptControl::Customize,
        ] {
            assert_eq!(standalone.hotbar_action(), None);
        }

        // Rebinding a CrossHotbarLite slot updates gamepad labels dynamically while
        // keeping keyboard/mouse keys intact and surfacing UNBOUND_GLYPH if overwritten.
        let target_slot = HotbarSlot::new(HotbarBank::Left, HotbarDirection::West);
        xhb.bind(target_slot, HotbarAction::Dodge);
        let mut switcher = ActiveGlyphFamily::new();
        assert_eq!(
            switcher.label_with_hotbar(PromptControl::Dodge, &xhb),
            "SHIFT"
        );
        assert_eq!(switcher.binding_label(target_slot), None);
        switcher.update(InputActivity {
            gamepad_family: Some(GlyphFamily::Xbox),
            gamepad_button_pressed: true,
            ..Default::default()
        });
        assert_eq!(
            switcher.label_with_hotbar(PromptControl::Dodge, &xhb),
            "LT+X"
        );
        assert_eq!(
            switcher.label_with_hotbar(PromptControl::CycleRecipe, &xhb),
            UNBOUND_GLYPH
        );
        assert_eq!(switcher.binding_label(target_slot), Some("LT+X"));
        assert_eq!(switcher.action_label(&xhb, HotbarAction::CycleRecipe), None);
        assert_eq!(
            glyph_label_with_hotbar(GlyphFamily::PlayStation, PromptControl::Dodge, &xhb),
            "L2+Square"
        );
        assert_eq!(
            glyph_label_with_hotbar(GlyphFamily::Switch, PromptControl::Dodge, &xhb),
            "ZL+Y"
        );
        assert_eq!(
            glyph_label_with_hotbar(GlyphFamily::GenericGamepad, PromptControl::Dodge, &xhb),
            "L2+West"
        );
    }
}
