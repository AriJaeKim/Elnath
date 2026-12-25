//! Pure-logic gamepad helpers: scaled radial deadzone, stick-drift hysteresis,
//! controller glyph family identification, and the 8-slot LT/RT Cross-Hotbar-Lite.
//!
//! Presentation and input-mapping only: touches no simulation state, journal,
//! or save files, and allocates nothing on the heap.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime caller yet; presentation-only gamepad XHB-Lite and deadzone helpers"
    )
)]

/// Default inner radial deadzone (normalized stick units, `0.0..=1.0`).
pub const DEFAULT_INNER_DEADZONE: f32 = 0.15;
/// Default outer radial deadzone cap (normalized stick units, `0.0..=1.0`).
pub const DEFAULT_OUTER_DEADZONE: f32 = 0.95;
/// Analog trigger press threshold (`0.0..=1.0`) for latching an XHB bank.
pub const TRIGGER_PRESS_THRESHOLD: f32 = 0.50;
/// Analog trigger release threshold (`0.0..=1.0`) providing chatter hysteresis.
pub const TRIGGER_RELEASE_THRESHOLD: f32 = 0.30;
/// Minimum normalized stick deflection required to count as intentional input.
pub const STICK_ACTIVITY_THRESHOLD: f32 = 0.35;
/// Consecutive frames of intentional stick deflection required before switching.
pub const STICK_ACTIVITY_FRAMES: u8 = 2;

/// Input prompt glyph family shown on HUD hints and action slots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GlyphFamily {
    #[default]
    KeyboardMouse,
    Xbox,
    PlayStation,
    Switch,
    GenericGamepad,
}

impl GlyphFamily {
    /// Returns `true` for any controller family (everything except keyboard/mouse).
    pub const fn is_gamepad(self) -> bool {
        !matches!(self, Self::KeyboardMouse)
    }

    /// Classifies a reported controller name into a [`GlyphFamily`] using
    /// allocation-free ASCII case-insensitive substring matching.
    pub fn detect_from_gamepad_name(name: &str) -> Self {
        if contains_ascii_ci(name, "dualsense")
            || contains_ascii_ci(name, "dualshock")
            || contains_ascii_ci(name, "playstation")
            || contains_ascii_ci(name, "sony")
            || contains_ascii_ci(name, "ps5")
            || contains_ascii_ci(name, "ps4")
        {
            Self::PlayStation
        } else if contains_ascii_ci(name, "nintendo")
            || contains_ascii_ci(name, "switch")
            || contains_ascii_ci(name, "joy-con")
            || contains_ascii_ci(name, "joycon")
            || contains_ascii_ci(name, "pro controller")
        {
            Self::Switch
        } else if contains_ascii_ci(name, "xbox")
            || contains_ascii_ci(name, "xinput")
            || contains_ascii_ci(name, "microsoft")
        {
            Self::Xbox
        } else {
            Self::GenericGamepad
        }
    }
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|window| window.eq_ignore_ascii_case(n))
}

/// Applies a scaled radial deadzone to a raw `(x, y)` analog stick reading.
///
/// - Any non-finite input (`NaN`, `±Inf`) or invalid deadzone (`outer <= inner`)
///   returns `(0.0, 0.0)`.
/// - Magnitudes `<= inner_deadzone` return `(0.0, 0.0)`.
/// - Magnitudes in `(inner_deadzone, outer_deadzone)` ramp smoothly and
///   monotonically from `0.0` to `1.0` along the original direction, eliminating
///   snap jumps at the deadzone edge.
/// - Magnitudes `>= outer_deadzone` clamp to the unit circle (`hypot <= 1.0`),
///   preventing diagonal clipping or >1.0 diagonal speed on square-gate sticks.
pub fn scaled_radial_deadzone(
    x: f32,
    y: f32,
    inner_deadzone: f32,
    outer_deadzone: f32,
) -> (f32, f32) {
    if !x.is_finite()
        || !y.is_finite()
        || !inner_deadzone.is_finite()
        || !outer_deadzone.is_finite()
    {
        return (0.0, 0.0);
    }
    let inner = f64::from(inner_deadzone.clamp(0.0, 1.0));
    let outer = f64::from(outer_deadzone.clamp(0.0, 1.0));
    if outer <= inner {
        return (0.0, 0.0);
    }
    let xd = f64::from(x);
    let yd = f64::from(y);
    let mag = xd.hypot(yd);
    if !mag.is_finite() || mag <= inner || mag == 0.0 {
        return (0.0, 0.0);
    }
    let scaled = ((mag - inner) / (outer - inner)).clamp(0.0, 1.0);
    let scale = scaled / mag;
    let ox = (xd * scale) as f32;
    let oy = (yd * scale) as f32;
    if ox.is_finite() && oy.is_finite() {
        (ox, oy)
    } else {
        (0.0, 0.0)
    }
}

/// Deterministic consecutive-frame hysteresis filter that suppresses idle
/// analog stick drift and single-frame noise spikes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickActivityHysteresis {
    threshold: f32,
    required_frames: u8,
    consecutive_frames: u8,
}

impl Default for StickActivityHysteresis {
    fn default() -> Self {
        Self::new(STICK_ACTIVITY_THRESHOLD, STICK_ACTIVITY_FRAMES)
    }
}

impl StickActivityHysteresis {
    pub const fn new(threshold: f32, required_frames: u8) -> Self {
        let clamped_threshold = if threshold > 0.0 && threshold <= 1.0 {
            threshold
        } else {
            STICK_ACTIVITY_THRESHOLD
        };
        let min_frames = if required_frames == 0 {
            1
        } else {
            required_frames
        };
        Self {
            threshold: clamped_threshold,
            required_frames: min_frames,
            consecutive_frames: 0,
        }
    }

    /// Feeds one frame's `(x, y)` stick reading. Returns `true` only once the
    /// radial deflection has remained `>= threshold` for `>= required_frames`
    /// consecutive frames. Non-finite inputs reset the counter safely.
    pub fn update(&mut self, x: f32, y: f32) -> bool {
        if !x.is_finite() || !y.is_finite() {
            self.consecutive_frames = 0;
            return false;
        }
        let mag = f64::from(x).hypot(f64::from(y));
        if mag.is_finite() && mag >= f64::from(self.threshold) {
            self.consecutive_frames = self.consecutive_frames.saturating_add(1);
        } else {
            self.consecutive_frames = 0;
        }
        self.consecutive_frames >= self.required_frames
    }

    pub const fn reset(&mut self) {
        self.consecutive_frames = 0;
    }

    pub const fn consecutive_frames(&self) -> u8 {
        self.consecutive_frames
    }

    pub const fn threshold(&self) -> f32 {
        self.threshold
    }

    pub const fn required_frames(&self) -> u8 {
        self.required_frames
    }
}

/// Hysteretic latch for an analog LT/RT trigger (`0.0..=1.0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TriggerLatch {
    held: bool,
}

impl TriggerLatch {
    pub fn update(&mut self, value: f32) -> bool {
        if !value.is_finite() {
            self.held = false;
            return false;
        }
        if self.held {
            if value <= TRIGGER_RELEASE_THRESHOLD {
                self.held = false;
            }
        } else if value >= TRIGGER_PRESS_THRESHOLD {
            self.held = true;
        }
        self.held
    }

    pub const fn is_held(&self) -> bool {
        self.held
    }
}

/// Which shoulder trigger chord bank is active in [`CrossHotbarLite`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotbarBank {
    /// Left trigger (`LT` / `L2` / `ZL`) + 4 face/dpad slots.
    Left,
    /// Right trigger (`RT` / `R2` / `ZR`) + 4 face/dpad slots.
    Right,
}

/// One of the 4 cardinal face/dpad directions in a [`CrossHotbarLite`] bank.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HotbarDirection {
    North,
    East,
    South,
    West,
}

impl HotbarDirection {
    pub const ALL: [Self; 4] = [Self::North, Self::East, Self::South, Self::West];

    pub const fn offset(self) -> usize {
        match self {
            Self::North => 0,
            Self::East => 1,
            Self::South => 2,
            Self::West => 3,
        }
    }
}

/// Exact address of one slot in the 8-slot [`CrossHotbarLite`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HotbarSlot {
    pub bank: HotbarBank,
    pub direction: HotbarDirection,
}

impl HotbarSlot {
    pub const COUNT: usize = 8;

    pub const fn new(bank: HotbarBank, direction: HotbarDirection) -> Self {
        Self { bank, direction }
    }

    pub const fn index(self) -> usize {
        let base = match self.bank {
            HotbarBank::Left => 0,
            HotbarBank::Right => 4,
        };
        base + self.direction.offset()
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        let bank = if index < 4 {
            HotbarBank::Left
        } else if index < 8 {
            HotbarBank::Right
        } else {
            return None;
        };
        let direction = match index % 4 {
            0 => HotbarDirection::North,
            1 => HotbarDirection::East,
            2 => HotbarDirection::South,
            _ => HotbarDirection::West,
        };
        Some(Self { bank, direction })
    }
}

/// Logical client actions bindable to the 8-slot [`CrossHotbarLite`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HotbarAction {
    Gather,
    GreetOrHelp,
    Craft,
    CycleRecipe,
    Gift,
    UseConsumable,
    Dodge,
    LightStrike,
    HeavyStrike,
    ToggleShield,
    TeaBreak,
    Customize,
    ToggleHelp,
}

/// Pure-logic 8-slot chorded action palette (`LT` + 4 slots, `RT` + 4 slots).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossHotbarLite {
    slots: [HotbarAction; HotbarSlot::COUNT],
    lt: TriggerLatch,
    rt: TriggerLatch,
    active_bank: Option<HotbarBank>,
}

impl Default for CrossHotbarLite {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl CrossHotbarLite {
    /// Default 8-slot Cross-Hotbar-Lite layout shared with prompt glyph lookup.
    pub const DEFAULT: Self = Self::new([
        // LT bank (0..4): village & crafting loop
        HotbarAction::Gather,
        HotbarAction::GreetOrHelp,
        HotbarAction::Craft,
        HotbarAction::CycleRecipe,
        // RT bank (4..8): gifts, consumables, dodge & strike
        HotbarAction::Gift,
        HotbarAction::UseConsumable,
        HotbarAction::Dodge,
        HotbarAction::LightStrike,
    ]);

    pub const fn new(slots: [HotbarAction; HotbarSlot::COUNT]) -> Self {
        Self {
            slots,
            lt: TriggerLatch { held: false },
            rt: TriggerLatch { held: false },
            active_bank: None,
        }
    }

    /// Updates analog `LT` and `RT` trigger values (`0.0..=1.0`) with
    /// press/release hysteresis and returns the currently active bank.
    ///
    /// When both triggers are held simultaneously, the already-active bank is
    /// retained (or [`HotbarBank::Left`] if both crossed threshold on the same
    /// frame), preventing chord flicker.
    pub fn update_triggers(&mut self, lt_value: f32, rt_value: f32) -> Option<HotbarBank> {
        let lt_held = self.lt.update(lt_value);
        let rt_held = self.rt.update(rt_value);
        self.active_bank = match (lt_held, rt_held) {
            (true, false) => Some(HotbarBank::Left),
            (false, true) => Some(HotbarBank::Right),
            (true, true) => Some(self.active_bank.unwrap_or(HotbarBank::Left)),
            (false, false) => None,
        };
        self.active_bank
    }

    pub const fn active_bank(&self) -> Option<HotbarBank> {
        self.active_bank
    }

    pub const fn lt_held(&self) -> bool {
        self.lt.is_held()
    }

    pub const fn rt_held(&self) -> bool {
        self.rt.is_held()
    }

    /// Dispatches a face/dpad slot press against the currently held trigger bank.
    /// Returns `None` when neither `LT` nor `RT` is held.
    pub const fn dispatch(&self, direction: HotbarDirection) -> Option<(HotbarSlot, HotbarAction)> {
        let Some(bank) = self.active_bank else {
            return None;
        };
        let slot = HotbarSlot::new(bank, direction);
        Some((slot, self.slots[slot.index()]))
    }

    pub const fn action_at(&self, slot: HotbarSlot) -> HotbarAction {
        self.slots[slot.index()]
    }

    /// Returns the first [`HotbarSlot`] currently bound to `action`, if any.
    pub const fn slot_for_action(&self, action: HotbarAction) -> Option<HotbarSlot> {
        let mut idx = 0;
        while idx < HotbarSlot::COUNT {
            if self.slots[idx] as u8 == action as u8 {
                return HotbarSlot::from_index(idx);
            }
            idx += 1;
        }
        None
    }

    pub fn bind(&mut self, slot: HotbarSlot, action: HotbarAction) {
        self.slots[slot.index()] = action;
    }

    pub const fn bank_actions(&self, bank: HotbarBank) -> [(HotbarDirection, HotbarAction); 4] {
        let base = match bank {
            HotbarBank::Left => 0,
            HotbarBank::Right => 4,
        };
        [
            (HotbarDirection::North, self.slots[base]),
            (HotbarDirection::East, self.slots[base + 1]),
            (HotbarDirection::South, self.slots[base + 2]),
            (HotbarDirection::West, self.slots[base + 3]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_radial_deadzone_is_continuous_monotonic_and_unit_bounded() {
        let inner = DEFAULT_INNER_DEADZONE;
        let outer = DEFAULT_OUTER_DEADZONE;

        // Inside or exactly at inner deadzone yields exact zero.
        assert_eq!(scaled_radial_deadzone(0.0, 0.0, inner, outer), (0.0, 0.0));
        assert_eq!(scaled_radial_deadzone(0.10, 0.10, inner, outer), (0.0, 0.0));
        assert_eq!(scaled_radial_deadzone(inner, 0.0, inner, outer), (0.0, 0.0));

        // Continuity right past inner deadzone (no snap jump).
        let (jx, jy) = scaled_radial_deadzone(inner + 0.001, 0.0, inner, outer);
        assert!(jx > 0.0 && jx < 0.01, "snap jump detected: {jx}");
        assert_eq!(jy, 0.0);

        // Strict radial monotonicity across (inner, outer) at 30 deg angle.
        let angle = std::f32::consts::FRAC_PI_6;
        let mut prev_mag = 0.0_f32;
        for step in 1..=20 {
            let r = inner + (outer - inner) * (step as f32 / 20.0);
            let (ox, oy) = scaled_radial_deadzone(r * angle.cos(), r * angle.sin(), inner, outer);
            let mag = ox.hypot(oy);
            assert!(
                mag > prev_mag,
                "non-monotonic at step {step}: {mag} <= {prev_mag}"
            );
            assert!(mag <= 1.00001, "exceeded unit circle: {mag}");
            let out_angle = oy.atan2(ox);
            assert!(
                (out_angle - angle).abs() < 1e-4,
                "angle drift: {out_angle} vs {angle}"
            );
            prev_mag = mag;
        }
        assert!((prev_mag - 1.0).abs() < 1e-5);

        // Square-gate diagonal (1.0, 1.0) clamps cleanly to unit circle with 45 deg preserved.
        let (dx, dy) = scaled_radial_deadzone(1.0, 1.0, inner, outer);
        let dmag = dx.hypot(dy);
        assert!((dmag - 1.0).abs() < 1e-5, "diagonal clipping: {dmag}");
        assert!((dx - dy).abs() < 1e-5);
    }

    #[test]
    fn scaled_radial_deadzone_handles_nan_inf_and_degenerate_bounds() {
        for (x, y, inner, outer) in [
            (f32::NAN, 0.5, 0.15, 0.95),
            (0.5, f32::NAN, 0.15, 0.95),
            (f32::INFINITY, 0.0, 0.15, 0.95),
            (0.0, f32::NEG_INFINITY, 0.15, 0.95),
            (0.5, 0.5, f32::NAN, 0.95),
            (0.5, 0.5, 0.15, f32::INFINITY),
            (0.5, 0.5, 0.50, 0.50),
            (0.5, 0.5, 0.80, 0.20),
        ] {
            assert_eq!(scaled_radial_deadzone(x, y, inner, outer), (0.0, 0.0));
        }
        // Extreme finite inputs never overflow to NaN/Inf.
        let (ox, oy) = scaled_radial_deadzone(f32::MAX, f32::MAX, 0.15, 0.95);
        assert!(ox.is_finite() && oy.is_finite());
        assert!((ox.hypot(oy) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn stick_activity_hysteresis_rejects_drift_and_single_frame_spikes() {
        let mut hyst = StickActivityHysteresis::default();
        assert_eq!(hyst.threshold(), STICK_ACTIVITY_THRESHOLD);
        assert_eq!(hyst.required_frames(), STICK_ACTIVITY_FRAMES);

        // 500 frames of analog drift below 0.35 never trigger.
        for i in 0..500 {
            let drift = 0.24 * ((i as f32) * 0.1).sin();
            assert!(!hyst.update(drift, 0.24));
        }
        assert_eq!(hyst.consecutive_frames(), 0);

        // Single-frame spike >= 0.35 followed by idle resets cleanly.
        assert!(!hyst.update(0.60, 0.0));
        assert_eq!(hyst.consecutive_frames(), 1);
        assert!(!hyst.update(0.10, 0.0));
        assert_eq!(hyst.consecutive_frames(), 0);

        // NaN resets any pending streak.
        assert!(!hyst.update(0.60, 0.0));
        assert!(!hyst.update(f32::NAN, 0.0));
        assert_eq!(hyst.consecutive_frames(), 0);

        // 2 consecutive frames >= 0.35 (including diagonal 0.25, 0.25 -> ~0.3536) trigger.
        assert!(!hyst.update(0.25, 0.25));
        assert!(hyst.update(0.25, 0.25));
        assert_eq!(hyst.consecutive_frames(), 2);
    }

    #[test]
    fn cross_hotbar_lite_dispatches_all_eight_slots_with_trigger_hysteresis() {
        let mut xhb = CrossHotbarLite::default();
        assert_eq!(xhb.active_bank(), None);
        for dir in HotbarDirection::ALL {
            assert_eq!(xhb.dispatch(dir), None);
        }

        // Below press threshold stays inactive.
        assert_eq!(xhb.update_triggers(0.49, 0.0), None);
        // Crossing press threshold activates Left bank and dispatches all 4 slots.
        assert_eq!(xhb.update_triggers(0.50, 0.0), Some(HotbarBank::Left));
        let expected_left = [
            (HotbarDirection::North, HotbarAction::Gather),
            (HotbarDirection::East, HotbarAction::GreetOrHelp),
            (HotbarDirection::South, HotbarAction::Craft),
            (HotbarDirection::West, HotbarAction::CycleRecipe),
        ];
        assert_eq!(xhb.bank_actions(HotbarBank::Left), expected_left);
        for (dir, action) in expected_left {
            let (slot, dispatched) = xhb.dispatch(dir).unwrap();
            assert_eq!(slot, HotbarSlot::new(HotbarBank::Left, dir));
            assert_eq!(dispatched, action);
        }

        // Trigger hysteresis keeps Left active while above release threshold (0.30).
        assert_eq!(xhb.update_triggers(0.35, 0.0), Some(HotbarBank::Left));
        // Holding both triggers preserves the already-active Left bank (no flicker).
        assert_eq!(xhb.update_triggers(0.80, 0.90), Some(HotbarBank::Left));
        // Releasing Left while Right stays held transitions cleanly to Right bank.
        assert_eq!(xhb.update_triggers(0.20, 0.90), Some(HotbarBank::Right));
        let expected_right = [
            (HotbarDirection::North, HotbarAction::Gift),
            (HotbarDirection::East, HotbarAction::UseConsumable),
            (HotbarDirection::South, HotbarAction::Dodge),
            (HotbarDirection::West, HotbarAction::LightStrike),
        ];
        assert_eq!(xhb.bank_actions(HotbarBank::Right), expected_right);
        for (dir, action) in expected_right {
            let (slot, dispatched) = xhb.dispatch(dir).unwrap();
            assert_eq!(slot, HotbarSlot::new(HotbarBank::Right, dir));
            assert_eq!(dispatched, action);
        }

        // Non-finite trigger releases cleanly.
        assert_eq!(xhb.update_triggers(f32::NAN, f32::NAN), None);
        assert!(!xhb.lt_held() && !xhb.rt_held());

        // Rebinding and index round-trips cover all 8 slots and action variants.
        let rebinds = [
            (
                HotbarSlot::new(HotbarBank::Right, HotbarDirection::North),
                HotbarAction::TeaBreak,
            ),
            (
                HotbarSlot::new(HotbarBank::Right, HotbarDirection::East),
                HotbarAction::HeavyStrike,
            ),
            (
                HotbarSlot::new(HotbarBank::Right, HotbarDirection::South),
                HotbarAction::ToggleShield,
            ),
            (
                HotbarSlot::new(HotbarBank::Right, HotbarDirection::West),
                HotbarAction::Customize,
            ),
            (
                HotbarSlot::new(HotbarBank::Left, HotbarDirection::West),
                HotbarAction::ToggleHelp,
            ),
        ];
        for (slot, action) in rebinds {
            xhb.bind(slot, action);
            assert_eq!(xhb.action_at(slot), action);
            assert_eq!(xhb.slot_for_action(action), Some(slot));
        }
        // Overwritten actions are no longer reported on the hotbar.
        assert_eq!(xhb.slot_for_action(HotbarAction::Dodge), None);
        assert_eq!(
            CrossHotbarLite::DEFAULT.slot_for_action(HotbarAction::GreetOrHelp),
            Some(HotbarSlot::new(HotbarBank::Left, HotbarDirection::East))
        );
        assert_eq!(
            CrossHotbarLite::DEFAULT.slot_for_action(HotbarAction::Dodge),
            Some(HotbarSlot::new(HotbarBank::Right, HotbarDirection::South))
        );
        for idx in 0..HotbarSlot::COUNT {
            let slot = HotbarSlot::from_index(idx).unwrap();
            assert_eq!(slot.index(), idx);
        }
        assert_eq!(HotbarSlot::from_index(HotbarSlot::COUNT), None);
    }

    #[test]
    fn glyph_family_detection_classifies_common_controllers() {
        assert!(!GlyphFamily::KeyboardMouse.is_gamepad());
        assert!(GlyphFamily::Xbox.is_gamepad());
        assert_eq!(
            GlyphFamily::detect_from_gamepad_name("Sony DualSense Wireless Controller"),
            GlyphFamily::PlayStation
        );
        assert_eq!(
            GlyphFamily::detect_from_gamepad_name("Nintendo Switch Pro Controller"),
            GlyphFamily::Switch
        );
        assert_eq!(
            GlyphFamily::detect_from_gamepad_name("Xbox Series X Controller"),
            GlyphFamily::Xbox
        );
        assert_eq!(
            GlyphFamily::detect_from_gamepad_name("8BitDo Ultimate USB"),
            GlyphFamily::GenericGamepad
        );
    }
}
