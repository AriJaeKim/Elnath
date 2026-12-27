//! Gamepad input: scaled radial deadzone, stick-drift hysteresis, controller
//! glyph family identification, the 8-slot LT/RT Cross-Hotbar-Lite and the
//! system that turns controller buttons into the keys the client already reads.
//!
//! Presentation and input mapping only: no simulation state, journal or save is
//! touched here, and nothing is allocated on the heap.

use crate::glyphs::{ActiveGlyphFamily, InputActivity};
use bevy::{
    ecs::system::SystemParam,
    input::{
        InputSystems, gamepad::gamepad_event_processing_system, keyboard::keyboard_input_system,
        mouse::AccumulatedMouseMotion,
    },
    prelude::*,
};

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

const SONY_VENDOR_ID: u16 = 0x054C;
const NINTENDO_VENDOR_ID: u16 = 0x057E;
const MICROSOFT_VENDOR_ID: u16 = 0x045E;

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

    /// Prefers the USB vendor, since a driver may report a generic name.
    pub fn detect(vendor_id: Option<u16>, name: &str) -> Self {
        match vendor_id {
            Some(SONY_VENDOR_ID) => Self::PlayStation,
            Some(NINTENDO_VENDOR_ID) => Self::Switch,
            Some(MICROSOFT_VENDOR_ID) => Self::Xbox,
            _ => Self::detect_from_gamepad_name(name),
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

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
    pub const fn consecutive_frames(&self) -> u8 {
        self.consecutive_frames
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
    pub const fn threshold(&self) -> f32 {
        self.threshold
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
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
    #[cfg_attr(not(test), expect(dead_code, reason = "no rebinding panel yet"))]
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

impl HotbarAction {
    /// The key that already triggers this action.
    pub const fn key(self) -> KeyCode {
        match self {
            Self::Gather => KeyCode::KeyF,
            Self::GreetOrHelp => KeyCode::KeyE,
            Self::Craft => KeyCode::KeyC,
            Self::CycleRecipe => KeyCode::KeyR,
            Self::Gift => KeyCode::KeyG,
            Self::UseConsumable => KeyCode::KeyU,
            Self::Dodge => KeyCode::ShiftLeft,
            Self::LightStrike => KeyCode::KeyJ,
            Self::HeavyStrike => KeyCode::KeyN,
            Self::ToggleShield => KeyCode::KeyH,
            Self::TeaBreak => KeyCode::KeyT,
            Self::Customize => KeyCode::KeyK,
            Self::ToggleHelp => KeyCode::F1,
        }
    }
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

    /// Lets go of both triggers. Another controller has to pull its own past
    /// the press threshold.
    pub const fn reset_triggers(&mut self) {
        self.lt = TriggerLatch { held: false };
        self.rt = TriggerLatch { held: false };
        self.active_bank = None;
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

    #[cfg_attr(not(test), expect(dead_code, reason = "no rebinding panel yet"))]
    pub const fn active_bank(&self) -> Option<HotbarBank> {
        self.active_bank
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
    pub const fn lt_held(&self) -> bool {
        self.lt.is_held()
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "read by tests"))]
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

    #[cfg_attr(not(test), expect(dead_code, reason = "no rebinding panel yet"))]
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

    #[cfg_attr(not(test), expect(dead_code, reason = "no rebinding panel yet"))]
    pub fn bind(&mut self, slot: HotbarSlot, action: HotbarAction) {
        self.slots[slot.index()] = action;
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "no rebinding panel yet"))]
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

/// The session's hotbar bindings and trigger state.
#[derive(Resource, Default)]
pub(crate) struct HotbarResource(pub CrossHotbarLite);

/// A controller button, its hotbar direction while a trigger is held, and the
/// key it means otherwise.
type PadButton = (GamepadButton, Option<HotbarDirection>, Option<KeyCode>);

const PAD_BUTTONS: [PadButton; 10] = {
    use GamepadButton as Button;
    use HotbarDirection::*;
    [
        (Button::North, Some(North), None),
        (Button::East, Some(East), None),
        (Button::South, Some(South), Some(KeyCode::Space)),
        (Button::West, Some(West), None),
        (Button::DPadUp, Some(North), None),
        (Button::DPadRight, Some(East), None),
        (Button::DPadDown, Some(South), None),
        (Button::DPadLeft, Some(West), None),
        (Button::Select, None, Some(HotbarAction::ToggleHelp.key())),
        (Button::Start, None, Some(HotbarAction::Customize.key())),
    ]
};

/// A key held down by a controller button.
#[derive(Clone, Copy)]
struct Hold {
    key: KeyCode,
    /// A finger holds the same key on the keyboard.
    typed: bool,
}

/// Menu edges are independent of the keyboard overlay. Reorder the right
/// column to rebind. A face button must not be shared by two menu actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuAction {
    Toggle,
    Cancel,
    Confirm,
    Up,
    Down,
    Left,
    Right,
    Previous,
    Next,
}

const MENU_BINDINGS: [(MenuAction, GamepadButton); 9] = {
    use GamepadButton as B;
    use MenuAction::*;
    [
        (Toggle, B::West),
        (Cancel, B::East),
        (Confirm, B::South),
        (Up, B::DPadUp),
        (Down, B::DPadDown),
        (Left, B::DPadLeft),
        (Right, B::DPadRight),
        (Previous, B::LeftTrigger),
        (Next, B::RightTrigger),
    ]
};

impl MenuAction {
    pub(crate) fn glyph(self, family: GlyphFamily) -> &'static str {
        use crate::glyphs::glyph_label_for_binding;
        use GamepadButton::*;
        let button = MENU_BINDINGS.iter().find(|(a, _)| *a == self).unwrap().1;
        // Share the face labels with hotbar prompts, omitting the chord prefix.
        let face = |direction| {
            glyph_label_for_binding(family, HotbarSlot::new(HotbarBank::Left, direction))
                .and_then(|s| s.split_once('+'))
                .map_or("--", |(_, label)| label)
        };
        match button {
            South => face(HotbarDirection::South),
            East => face(HotbarDirection::East),
            West => face(HotbarDirection::West),
            North => face(HotbarDirection::North),
            LeftTrigger => match family {
                GlyphFamily::Xbox => "LB",
                GlyphFamily::Switch => "L",
                _ => "L1",
            },
            RightTrigger => match family {
                GlyphFamily::Xbox => "RB",
                GlyphFamily::Switch => "R",
                _ => "R1",
            },
            _ => "D-pad",
        }
    }
}

/// The controller in use and the keys its buttons hold down.
#[derive(Resource, Default)]
pub(crate) struct PadState {
    active: Option<Entity>,
    menu: u16,
    pub(crate) lost: bool,
    stick: Vec2,
    held: [Option<Hold>; PAD_BUTTONS.len()],
}

impl PadState {
    pub(crate) fn menu_pressed(&self, action: MenuAction) -> bool {
        self.menu & (1 << action as u8) != 0
    }

    fn read_menu(&mut self, pad: &Gamepad) {
        for (action, button) in MENU_BINDINGS {
            if pad.just_pressed(button) {
                self.menu |= 1 << action as u8;
            }
        }
    }

    /// Left stick past the deadzone, up positive, no longer than 1.
    pub fn stick(&self) -> Vec2 {
        self.stick
    }

    fn hold_on(&self, key: KeyCode) -> Option<Hold> {
        self.held.into_iter().flatten().find(|hold| hold.key == key)
    }

    /// `keys` holds the keyboard alone. Notes which held keys are typed too,
    /// then adds the controller's. A key either device held through the frame
    /// shows no edge.
    fn overlay(&mut self, keys: &mut ButtonInput<KeyCode>) {
        for hold in self.held.iter_mut().flatten() {
            hold.typed = keys.pressed(hold.key);
        }
        for hold in self.held.into_iter().flatten() {
            keys.press(hold.key);
            keys.clear_just_pressed(hold.key);
            keys.clear_just_released(hold.key);
        }
    }

    fn press(&mut self, button: usize, key: KeyCode, keys: &mut ButtonInput<KeyCode>) {
        // Without a hold on it, a pressed key can only be typed.
        let typed = self
            .hold_on(key)
            .map_or_else(|| keys.pressed(key), |hold| hold.typed);
        keys.press(key);
        self.held[button] = Some(Hold { key, typed });
    }

    /// The key goes up once no finger and no other button holds it.
    fn release(&mut self, button: usize, keys: &mut ButtonInput<KeyCode>) {
        if let Some(hold) = self.held[button].take()
            && !hold.typed
            && self.hold_on(hold.key).is_none()
        {
            keys.release(hold.key);
        }
    }
}

/// Takes the controller's keys back out before the keyboard is read, so Bevy
/// tracks what the fingers hold as if no controller were there.
fn lift_pad(state: Res<PadState>, mut keys: ResMut<ButtonInput<KeyCode>>) {
    for hold in state.held.into_iter().flatten().filter(|hold| !hold.typed) {
        keys.reset(hold.key);
    }
}

/// Runs inside `InputSystems`, so every reader of the keyboard sees the
/// controller in the same frame. Scripted captures ignore controllers.
pub(crate) fn register(app: &mut App) {
    app.init_resource::<HotbarResource>()
        .init_resource::<ActiveGlyphFamily>()
        .init_resource::<PadState>()
        .add_systems(
            PreUpdate,
            lift_pad
                .in_set(InputSystems)
                .before(keyboard_input_system)
                .before(read_pad)
                .run_if(not(resource_exists::<crate::smoke::Capture>)),
        )
        .add_systems(
            PreUpdate,
            read_pad
                .in_set(InputSystems)
                .after(keyboard_input_system)
                .after(bevy::input::mouse::mouse_button_input_system)
                .after(bevy::input::mouse::accumulate_mouse_motion_system)
                .after(gamepad_event_processing_system)
                .run_if(not(resource_exists::<crate::smoke::Capture>)),
        );
}

#[derive(SystemParam)]
pub(crate) struct DesktopInput<'w, 's> {
    owner: Option<Res<'w, crate::live::input_owner::InputOwner>>,
    primary: Query<'w, 's, &'static Window, With<bevy::window::PrimaryWindow>>,
    buttons: Option<Res<'w, ButtonInput<MouseButton>>>,
    motion: Option<Res<'w, AccumulatedMouseMotion>>,
}

fn in_use(pad: &Gamepad) -> bool {
    let moved = |stick: Vec2| stick.is_finite() && stick.length() >= STICK_ACTIVITY_THRESHOLD;
    pad.get_just_pressed().next().is_some() || moved(pad.left_stick()) || moved(pad.right_stick())
}

/// Some drivers report a trigger only as a button.
fn trigger(pad: &Gamepad, button: GamepadButton) -> f32 {
    pad.get(button)
        .unwrap_or_else(|| f32::from(pad.pressed(button)))
}

/// Presses the key each controller button stands for. From there both devices
/// share one path: the same guards, the same intents and the same journal.
pub(crate) fn read_pad(
    pads: Query<(Entity, &Gamepad, Option<&Name>)>,
    studio: Res<crate::customizer::Studio>,
    desktop: DesktopInput,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut hotbar: ResMut<HotbarResource>,
    mut glyphs: ResMut<ActiveGlyphFamily>,
    mut state: ResMut<PadState>,
) {
    // Drivers keep reporting in the background. Treat focus loss like unplugging
    // so shared keys, stick and trigger latches all follow the same release path.
    // Headless apps have no primary window.
    state.menu = 0;
    let blurred = desktop.primary.iter().any(|window| !window.focused);
    let pad = if blurred {
        None
    } else {
        let current = state.active.and_then(|id| pads.get(id).ok());
        current
            .filter(|(_, pad, _)| in_use(pad))
            .or_else(|| pads.iter().find(|(_, pad, _)| in_use(pad)))
            .or(current)
            .or_else(|| pads.iter().next())
    };
    let id = pad.map(|(id, ..)| id);
    // Before the controller's keys go back in, so it cannot pass for a
    // keyboard.
    let typed = keys.get_just_pressed().next().is_some();
    state.lost = blurred || (state.active.is_some() && id != state.active);
    state.overlay(&mut keys);
    if id != state.active {
        hotbar.0.reset_triggers();
        for button in 0..PAD_BUTTONS.len() {
            state.release(button, &mut keys);
        }
        state.active = id;
    }

    let clicked = desktop
        .buttons
        .is_some_and(|buttons| buttons.get_just_pressed().next().is_some());
    let mut activity = InputActivity {
        keyboard_or_mouse_button: clicked || typed,
        mouse_delta_px: desktop
            .motion
            .map_or((0., 0.), |motion| motion.delta.into()),
        ..default()
    };
    if let Some((_, pad, name)) = pad {
        let name = name.map_or("", Name::as_str);
        activity.gamepad_family = Some(GlyphFamily::detect(pad.vendor_id(), name));
        activity.gamepad_button_pressed = pad.get_just_pressed().next().is_some();
        activity.left_stick = pad.left_stick().into();
        activity.right_stick = pad.right_stick().into();
    }
    glyphs.update(activity);

    let Some((_, pad, _)) = pad else {
        state.stick = Vec2::ZERO;
        hotbar.0.update_triggers(0., 0.);
        return;
    };
    let (x, y) = activity.left_stick;
    state.stick =
        scaled_radial_deadzone(x, y, DEFAULT_INNER_DEADZONE, DEFAULT_OUTER_DEADZONE).into();
    // Triggers first, so a chord works when both arrive in one frame.
    let bank = hotbar.0.update_triggers(
        trigger(pad, GamepadButton::LeftTrigger2),
        trigger(pad, GamepadButton::RightTrigger2),
    );
    if bank.is_none() && !state.lost {
        state.read_menu(pad);
    }
    let menu = desktop.owner.as_ref().is_some_and(|o| o.civics())
        || state.menu_pressed(MenuAction::Toggle)
        || keys.just_pressed(KeyCode::KeyB);
    for (i, (button, direction, bare)) in PAD_BUTTONS.into_iter().enumerate() {
        let pressed = pad.just_pressed(button);
        // A hold ends with its button, not with the trigger.
        if pressed || !pad.pressed(button) {
            state.release(i, &mut keys);
        }
        if !pressed {
            continue;
        }
        // Start and Select remain global. Never synthesize a jump or a
        // hotbar chord for a menu edge, including its opening/closing frame.
        if direction.is_some() && menu {
            continue;
        }
        let bound = direction.and_then(|direction| hotbar.0.dispatch(direction));
        let Some(key) = bound.map(|(_, action)| action.key()).or(bare) else {
            continue;
        };
        // The open editor steps its rows with U and J.
        if studio.open && matches!(key, KeyCode::KeyU | KeyCode::KeyJ) {
            continue;
        }
        state.press(i, key, &mut keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civics_bindings_have_unique_actions_and_buttons() {
        for (i, (action, button)) in MENU_BINDINGS.iter().enumerate() {
            assert!(
                !MENU_BINDINGS[..i]
                    .iter()
                    .any(|(a, b)| a == action || b == button)
            );
            assert!(!matches!(
                button,
                GamepadButton::Start
                    | GamepadButton::Select
                    | GamepadButton::LeftTrigger2
                    | GamepadButton::RightTrigger2
            ));
        }
        for (family, confirm, back) in [
            (GlyphFamily::Xbox, "A", "B"),
            (GlyphFamily::Switch, "B", "A"),
            (GlyphFamily::PlayStation, "Cross", "Circle"),
            (GlyphFamily::GenericGamepad, "South", "East"),
        ] {
            assert_eq!(MenuAction::Confirm.glyph(family), confirm);
            assert_eq!(MenuAction::Cancel.glyph(family), back);
        }
    }

    #[test]
    fn civics_warmed_pad_normalization_is_allocation_free() {
        let (mut app, id) = desk();
        for key in [
            GamepadButton::West,
            GamepadButton::DPadRight,
            GamepadButton::RightTrigger,
        ] {
            turn(&mut app, id, key, 1.);
        }
        app.update();
        let world = app.world_mut();
        let mut read = IntoSystem::into_system(read_pad);
        read.initialize(world);
        read.run((), world).unwrap();
        let allocations = crate::heap::allocs(|| {
            for _ in 0..1200 {
                read.run((), world).unwrap();
                let pad = world.resource::<PadState>();
                for action in [MenuAction::Toggle, MenuAction::Right, MenuAction::Next] {
                    assert!(pad.menu_pressed(action));
                }
            }
        });
        assert_eq!(allocations, 0);
    }

    /// The device path a player uses: raw driver events through Bevy's own
    /// input systems, which clear the key edges every frame.
    #[test]
    fn raw_controller_events_reach_the_keyboard_through_the_input_plugin() {
        use bevy::input::{
            InputPlugin,
            gamepad::{
                GamepadConnection, GamepadConnectionEvent, RawGamepadButtonChangedEvent,
                RawGamepadEvent,
            },
        };
        let mut app = App::new();
        app.add_plugins(InputPlugin)
            .init_resource::<crate::customizer::Studio>();
        register(&mut app);
        let id = app.world_mut().spawn_empty().id();
        // The vendor decides when the driver reports no useful name.
        app.world_mut().write_message(GamepadConnectionEvent {
            gamepad: id,
            connection: GamepadConnection::Connected {
                name: "Controller".into(),
                vendor_id: Some(SONY_VENDOR_ID),
                product_id: None,
            },
        });
        app.update();
        let mut step = |button, value| {
            app.world_mut().write_message(RawGamepadEvent::Button(
                RawGamepadButtonChangedEvent::new(id, button, value),
            ));
            app.update();
            let keys = app.world().resource::<ButtonInput<KeyCode>>();
            let state = |key| (keys.pressed(key), keys.just_pressed(key));
            let family = app.world().resource::<ActiveGlyphFamily>().active();
            (state(KeyCode::Space), state(KeyCode::KeyC), family)
        };
        let (idle, edge, held) = ((false, false), (true, true), (true, false));
        use GamepadButton::{LeftTrigger2, South};
        use GlyphFamily::PlayStation;
        assert_eq!(step(South, 1.), (edge, idle, PlayStation));
        assert_eq!(step(South, 1.), (held, idle, PlayStation));
        assert_eq!(step(South, 0.), (idle, idle, PlayStation));
        assert_eq!(step(LeftTrigger2, 1.), (idle, idle, PlayStation));
        assert_eq!(step(South, 1.), (idle, edge, PlayStation));
        assert_eq!(step(LeftTrigger2, 0.), (idle, held, PlayStation));
        assert_eq!(step(South, 0.), (idle, idle, PlayStation));
    }

    use bevy::input::{
        ButtonState, InputPlugin,
        gamepad::{RawGamepadButtonChangedEvent, RawGamepadEvent},
        keyboard::{Key, KeyboardFocusLost, KeyboardInput},
    };

    /// Both devices through Bevy's own input systems.
    fn desk() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(InputPlugin)
            .init_resource::<crate::customizer::Studio>();
        register(&mut app);
        let id = app.world_mut().spawn(Gamepad::default()).id();
        app.update();
        (app, id)
    }

    fn turn(app: &mut App, pad: Entity, button: GamepadButton, value: f32) {
        app.world_mut()
            .write_message(RawGamepadEvent::Button(RawGamepadButtonChangedEvent::new(
                pad, button, value,
            )));
    }

    fn finger(app: &mut App, state: ButtonState) {
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::KeyF,
            logical_key: Key::Character("f".into()),
            state,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
    }

    /// F after one frame: pressed, just pressed, just released.
    fn gather_key(app: &mut App) -> [bool; 3] {
        app.update();
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        let key = KeyCode::KeyF;
        [
            keys.pressed(key),
            keys.just_pressed(key),
            keys.just_released(key),
        ]
    }

    const IDLE: [bool; 3] = [false; 3];
    const DOWN: [bool; 3] = [true, true, false];
    const HELD: [bool; 3] = [true, false, false];
    const UP: [bool; 3] = [false, false, true];

    fn window_with_active_pad(focused: bool) -> (App, Entity, Entity) {
        use bevy::input::gamepad::RawGamepadAxisChangedEvent;
        let (mut app, pad) = desk();
        let window = app
            .world_mut()
            .spawn((
                bevy::window::PrimaryWindow,
                Window {
                    focused,
                    ..default()
                },
            ))
            .id();
        app.world_mut()
            .write_message(RawGamepadEvent::Axis(RawGamepadAxisChangedEvent::new(
                pad,
                GamepadAxis::LeftStickX,
                1.,
            )));
        turn(&mut app, pad, GamepadButton::LeftTrigger2, 1.);
        turn(&mut app, pad, GamepadButton::North, 1.);
        (app, pad, window)
    }

    #[test]
    fn unfocused_primary_window_ignores_stick_hotbar_and_menu_buttons() {
        let (mut app, pad, window) = window_with_active_pad(false);
        turn(&mut app, pad, GamepadButton::Start, 1.);
        for _ in 0..2 {
            assert_eq!(gather_key(&mut app), IDLE);
            let world = app.world();
            let keys = world.resource::<ButtonInput<KeyCode>>();
            assert_eq!(keys.get_pressed().next(), None);
            assert_eq!(world.resource::<PadState>().stick(), Vec2::ZERO);
            assert_eq!(world.resource::<HotbarResource>().0.active_bank(), None);
            assert!(!world.resource::<ActiveGlyphFamily>().active().is_gamepad());
        }
        app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
        // Resume live axes, but never replay button edges from the background.
        assert_eq!(gather_key(&mut app), IDLE);
        assert_eq!(app.world().resource::<PadState>().stick(), Vec2::X);
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        assert_eq!(keys.get_pressed().next(), None);
        turn(&mut app, pad, GamepadButton::North, 0.);
        app.update();
        turn(&mut app, pad, GamepadButton::North, 1.);
        assert_eq!(gather_key(&mut app), DOWN);
    }

    #[test]
    fn losing_window_focus_releases_held_pad_keys_and_movement_once() {
        let (mut app, pad, window) = window_with_active_pad(true);
        turn(&mut app, pad, GamepadButton::DPadUp, 1.);
        assert_eq!(gather_key(&mut app), DOWN);
        assert_eq!(app.world().resource::<PadState>().stick(), Vec2::X);
        app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
        app.world_mut().write_message(KeyboardFocusLost);
        assert_eq!(gather_key(&mut app), UP);
        assert_eq!(app.world().resource::<PadState>().stick(), Vec2::ZERO);
        assert_eq!(
            app.world().resource::<HotbarResource>().0.active_bank(),
            None
        );
        assert_eq!(gather_key(&mut app), IDLE);
    }

    #[test]
    fn a_key_stays_down_until_both_devices_let_go() {
        use GamepadButton::{LeftTrigger2, North};
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Device {
            Keyboard,
            Pad,
        }
        use Device::*;
        let set = |app: &mut App, pad, device, down: bool| match (device, down) {
            (Pad, _) => turn(app, pad, North, f32::from(down)),
            (Keyboard, true) => finger(app, ButtonState::Pressed),
            (Keyboard, false) => finger(app, ButtonState::Released),
        };
        for pressed in [[Keyboard, Pad], [Pad, Keyboard]] {
            for released in [[Keyboard, Pad], [Pad, Keyboard]] {
                let case = format!("{pressed:?} then {released:?}");
                let (mut app, pad) = desk();
                turn(&mut app, pad, LeftTrigger2, 1.);
                assert_eq!(gather_key(&mut app), IDLE, "{case}");
                // Twice: nothing is left over from the first round.
                for _ in 0..2 {
                    set(&mut app, pad, pressed[0], true);
                    assert_eq!(gather_key(&mut app), DOWN, "{case}");
                    assert_eq!(gather_key(&mut app), HELD, "{case}");
                    set(&mut app, pad, pressed[1], true);
                    assert_eq!(gather_key(&mut app), HELD, "{case}");
                    assert_eq!(gather_key(&mut app), HELD, "{case}");
                    set(&mut app, pad, released[0], false);
                    assert_eq!(gather_key(&mut app), HELD, "{case}");
                    assert_eq!(gather_key(&mut app), HELD, "{case}");
                    set(&mut app, pad, released[1], false);
                    assert_eq!(gather_key(&mut app), UP, "{case}");
                    assert_eq!(gather_key(&mut app), IDLE, "{case}");
                }
            }
        }
    }

    #[test]
    fn unplugging_or_losing_focus_drops_only_that_devices_hold() {
        use GamepadButton::{DPadUp, LeftTrigger2, North};
        for keyboard_first in [true, false] {
            let (mut app, pad) = desk();
            turn(&mut app, pad, LeftTrigger2, 1.);
            app.update();
            for keyboard in [keyboard_first, !keyboard_first] {
                if keyboard {
                    finger(&mut app, ButtonState::Pressed);
                } else {
                    turn(&mut app, pad, North, 1.);
                }
                app.update();
            }
            app.world_mut().entity_mut(pad).remove::<Gamepad>();
            assert_eq!(gather_key(&mut app), HELD);
            assert_eq!(gather_key(&mut app), HELD);
            finger(&mut app, ButtonState::Released);
            assert_eq!(gather_key(&mut app), UP);
        }

        // The window forgets the finger. The controller still holds on.
        let (mut app, pad) = desk();
        turn(&mut app, pad, LeftTrigger2, 1.);
        turn(&mut app, pad, North, 1.);
        finger(&mut app, ButtonState::Pressed);
        assert_eq!(gather_key(&mut app), DOWN);
        app.world_mut().write_message(KeyboardFocusLost);
        assert_eq!(gather_key(&mut app), HELD);
        // Two buttons on one key: the last one up releases it.
        turn(&mut app, pad, DPadUp, 1.);
        assert_eq!(gather_key(&mut app), HELD);
        turn(&mut app, pad, North, 0.);
        assert_eq!(gather_key(&mut app), HELD);
        turn(&mut app, pad, DPadUp, 0.);
        assert_eq!(gather_key(&mut app), UP);
    }

    #[test]
    fn a_replacement_controller_starts_with_its_own_triggers() {
        use GamepadButton::{LeftTrigger2, North, RightTrigger2};
        for trigger in [LeftTrigger2, RightTrigger2] {
            let (mut app, first) = desk();
            let second = app.world_mut().spawn(Gamepad::default()).id();
            let bank = |app: &App| app.world().resource::<HotbarResource>().0.active_bank();
            turn(&mut app, first, North, 1.);
            turn(&mut app, first, trigger, 1.);
            app.update();
            assert_eq!(app.world().resource::<PadState>().active, Some(first));
            assert!(bank(&app).is_some());
            // 0.4 keeps a held trigger held, but never pulls one.
            turn(&mut app, first, trigger, 0.4);
            app.update();
            assert!(bank(&app).is_some());
            turn(&mut app, second, trigger, 0.4);
            turn(&mut app, second, North, 1.);
            app.update();
            assert_eq!(app.world().resource::<PadState>().active, Some(second));
            assert_eq!(bank(&app), None);
            let keys = app.world().resource::<ButtonInput<KeyCode>>();
            assert_eq!(keys.get_pressed().next(), None);
            // Its own pull past the threshold still works.
            turn(&mut app, second, trigger, 0.6);
            app.update();
            assert!(bank(&app).is_some());
        }
    }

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
