use super::{
    RegionJournal, Valley,
    live::{
        Controls, GiftStatus, GiftView, REACH_SQ_MM, Request, interaction, newest_dose,
        recipe_choice, still_needed, workshop,
    },
};
#[cfg(test)]
use crate::REGION;
use crate::dialogue::{Speech, display_cols, tr, wrap_jlreq};
use bevy::{
    ecs::system::SystemParam,
    prelude::*,
    ui::{ComputedNode, UiGlobalTransform},
};
use elnath_core::{
    Background, Building, BuildingKind, Commission, INVENTORY_SLOTS, Item, ItemKind, LotId, Maker,
    Memory, Motivation, Personality, QualityTier, RegionId, Skill, TICKS_PER_SECOND,
};
#[cfg(test)]
use elnath_sim::WorldClock;
use elnath_sim::{
    DAY_SECONDS, Event, Goal, LocalEvent, RegionIntent, Routine, Task, TimeOfDay, Weather,
};
use std::collections::BTreeMap;

fn maker_label(s: &Speech, maker: Maker) -> String {
    match maker {
        Maker::Actor(slot) => format!("#{slot}"),
        Maker::Resident(lot) => tr!(
            s,
            "resident-maker",
            x = lot.region.x.to_string(),
            z = lot.region.z.to_string(),
            slot = u32::from(lot.slot)
        ),
    }
}

#[derive(Resource, Default)]
pub struct Feedback {
    message: String,
    until_tick: u64,
    generation: u64,
    /// Region the current message was said in and the resident slot saying it.
    speaker: Option<(RegionId, usize)>,
}

impl Feedback {
    pub fn show(&mut self, tick: u64, message: impl Into<String>) {
        self.message = message.into();
        self.until_tick = tick.saturating_add(3 * u64::from(TICKS_PER_SECOND));
        self.generation = self.generation.wrapping_add(1);
        self.speaker = None;
    }

    pub fn speech(&mut self, tick: u64, region: RegionId, slot: usize, speaker: &str, line: &str) {
        self.show(tick, format!("{speaker}   /   {line}"));
        self.speaker = Some((region, slot));
        let speech_ticks = (crate::viseme::duration(line) * TICKS_PER_SECOND as f32).ceil() as u64;
        self.until_tick = self.until_tick.max(tick.saturating_add(speech_ticks));
    }

    pub fn product(&mut self, tick: u64, item: &Item, speech: &Speech) {
        let message = match item.provenance {
            None => tr!(speech, "gathered", item = speech.item(item.kind)),
            Some(stamp) => tr!(
                speech,
                "crafted",
                item = speech.item(item.kind),
                quality = stamp.quality,
                maker = maker_label(speech, stamp.maker_id),
                level = stamp.skill_level,
                tick = stamp.tick_crafted.to_string(),
                tier = speech.label(match stamp.tier() {
                    QualityTier::Standard => "standard",
                    QualityTier::Masterwork => "masterwork",
                    QualityTier::Legendary => "legendary",
                }),
                streak = stamp.streak
            ),
        };
        self.show(tick, message);
    }
}

#[derive(Component)]
pub enum Field {
    Region,
    Position,
    Clock,
    Event,
    Profile,
    Name,
    Story,
    Bond,
    Memories,
    Prompt,
    Pack,
    Materials,
    Product(ItemKind),
    Level(Skill),
    Gather,
    Craft,
    Gift,
    Use,
    Boost,
    Order,
    Toast,
}

pub(crate) const LIME: Color = Color::srgb_u8(215, 255, 57);
pub(crate) const AQUA: Color = Color::srgb_u8(97, 246, 222);
pub(crate) const INK: Color = Color::srgb_u8(16, 18, 31);
pub(crate) const DIM_INK: Color = Color::srgb_u8(22, 24, 36);
/// Muted text on [`DIM_INK`]: WCAG 2.1 AA >= 4.5:1 (5.43:1).
pub(crate) const MUTED: Color = Color::srgb_u8(136, 142, 166);
/// Selected inactive row fill: WCAG 2.1 non-text AA >= 3.0:1 vs [`DIM_INK`] (3.10:1) and [`INK`] (3.27:1).
pub(crate) const DIM_SELECT_BG: Color = Color::srgb_u8(96, 102, 124);
/// Selected inactive row text on [`DIM_SELECT_BG`]: WCAG 2.1 AA >= 4.5:1 (5.31:1).
pub(crate) const DIM_SELECT_FG: Color = Color::srgb_u8(244, 247, 255);
// Mirrors the workshop reach for prompts only. Simulation::step validates C.
const STATION_HINT_MM: i64 = 1_500;
/// Widened clock plate (px), flush with the 308 px region plate above it and
/// clear of the F1 help card at x = 412 px.
const CLOCK_PLATE_WIDTH_PX: i32 = 308;
const CLOCK_ROW_LEFT_PX: i32 = 60;
/// Fits every time-of-day x weather label in en-US and ja-JP at 13.0 px
/// (widest: 25 ASCII chars = 195.0 px) while staying clear of the right accent.
const CLOCK_ROW_WIDTH_PX: i32 = 216;
const CLOCK_SLICE_LEFT_PX: f32 = 64.;
const CLOCK_SLICE_RIGHT_PX: f32 = 29.;

const TOAST_LEFT_PX: f32 = 494.;
const TOAST_MAX_WIDTH_PX: f32 = 442.;
const TOAST_PAD_PX: Vec2 = Vec2::new(14., 9.);
const TOAST_FONT_PX: f32 = 15.;
const RESIDENT_PLATE: &[u8] = include_bytes!("../../../assets/textures/resident.png");
const MEMORIES_LEFT_PX: f32 = 2.;
const MEMORIES_ACCENT_PX: f32 = 5.;
const MEMORIES_PAD_PX: Vec2 = Vec2::new(12., 8.);
const MEMORIES_FONT_PX: f32 = 14.;

/// Width field of a PNG header, so a child can size itself from its plate.
const fn png_width(png: &[u8]) -> u32 {
    u32::from_be_bytes([png[16], png[17], png[18], png[19]])
}

fn plate_with(
    images: &mut Assets<Image>,
    png: &[u8],
    left: Val,
    right: Val,
    top: Val,
    bottom: Val,
    sliced: Option<(i32, BorderRect)>,
) -> impl Bundle {
    let image = Image::from_dynamic(image::load_from_memory(png).unwrap(), true, default());
    let width = sliced.map_or_else(|| px(image.width()), |(width_px, _)| px(width_px));
    let height = px(image.height());
    let mut node = ImageNode::new(images.add(image));
    if let Some((_, border)) = sliced {
        node.image_mode = NodeImageMode::Sliced(TextureSlicer {
            border,
            ..default()
        });
    }
    (
        Node {
            position_type: PositionType::Absolute,
            left,
            right,
            top,
            bottom,
            width,
            height,
            ..default()
        },
        node,
    )
}

fn plate(
    images: &mut Assets<Image>,
    png: &[u8],
    left: Val,
    right: Val,
    top: Val,
    bottom: Val,
) -> impl Bundle {
    plate_with(images, png, left, right, top, bottom, None)
}

pub(crate) fn line(
    text: impl Into<String>,
    size: f32,
    color: Color,
    x: i32,
    y: i32,
) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            left: px(x),
            top: px(y),
            right: px(12),
            ..default()
        },
        Text::new(text),
        TextFont::from_font_size(size),
        TextColor(color),
    )
}

/// Holds one row of a panel to a single line. Rows have fixed tops, so a
/// wrapped translation would print over the row below it.
#[derive(Component)]
pub(crate) struct Fit {
    size: f32,
    width: f32,
}

impl Fit {
    const SMALLEST: f32 = 13.;

    fn char_em(ch: char) -> f32 {
        if ch.is_ascii() { 0.6 } else { 1. }
    }

    fn ems(text: &str) -> f32 {
        text.chars().map(Self::char_em).sum()
    }

    /// The largest half-pixel size that fits, so few glyph atlases are built.
    fn font_size(&self, text: &str) -> f32 {
        // Fira Mono advances 0.6 em. Fallback glyphs can take a whole em.
        let ems = Self::ems(text);
        let target = self.size.max(Self::SMALLEST);
        if ems * target <= self.width {
            return target;
        }
        (self.width / ems * 2.).floor().max(2. * Self::SMALLEST) / 2.
    }

    /// Truncates `text` with an ASCII ellipsis in place if it still exceeds
    /// `self.width` at [`Self::SMALLEST`], reusing the existing buffer.
    fn ellipsize_in_place(&self, text: &mut String) -> bool {
        let max_ems = self.width / Self::SMALLEST;
        if Self::ems(text) <= max_ems {
            return false;
        }
        const ELLIPSIS: &str = "...";
        let budget = (max_ems - Self::ems(ELLIPSIS)).max(0.);
        let mut used = 0.;
        let mut cut = 0;
        for (idx, ch) in text.char_indices() {
            let w = Self::char_em(ch);
            if used + w > budget {
                break;
            }
            used += w;
            cut = idx + ch.len_utf8();
        }
        text.truncate(cut);
        let trimmed = text.trim_end().len();
        text.truncate(trimmed);
        text.push_str(ELLIPSIS);
        true
    }
}

pub fn fit(mut rows: Query<(&mut Text, &Fit, &mut TextFont), Changed<Text>>) {
    for (mut text, row, mut font) in &mut rows {
        let size = bevy::text::FontSize::Px(row.font_size(&text.0));
        if font.font_size != size {
            font.font_size = size;
        }
        if Fit::ems(&text.0) * Fit::SMALLEST > row.width {
            row.ellipsize_in_place(&mut text.0);
        }
    }
}

/// A block of running text that breaks by JLREQ *kinsoku* rules in Japanese.
/// Other locales keep Bevy's own wrapping.
#[derive(Component)]
pub struct Kinsoku {
    size: f32,
    /// Widest the text can be inside its box.
    width: f32,
    /// Window width the text cannot use, for a box that shrinks with the window.
    margin: Option<f32>,
    /// Columns the shown text was broken at. `None` leaves breaks to Bevy.
    cols: Option<usize>,
}

impl Kinsoku {
    /// Japanese needs room for one full-width character.
    const FEWEST_COLS: usize = 2;

    const fn new(size: f32, width: f32, margin: Option<f32>) -> Self {
        Self {
            size,
            width,
            margin,
            cols: None,
        }
    }

    /// Columns that fit. A column is one Latin advance, 0.6 em, so the two of a
    /// full-width character leave its 1 em some slack. `None` outside Japanese,
    /// and before the window has a size.
    fn columns(&self, s: &Speech, target: &ComputedUiRenderTargetInfo) -> Option<usize> {
        let window = target.logical_size().x;
        if !s.is_japanese() || window <= 0. {
            return None;
        }
        let width = self
            .margin
            .map_or(self.width, |margin| self.width.min(window - margin));
        // The cast floors, and takes a negative width to zero.
        let cols = (width / (Fit::char_em('0') * self.size)) as usize;
        (cols >= Self::FEWEST_COLS).then_some(cols)
    }

    /// Break `text` for the current locale and window, and tell Bevy whether it
    /// still has lines to break.
    fn lay(
        &mut self,
        text: String,
        s: &Speech,
        target: &ComputedUiRenderTargetInfo,
        layout: &mut Mut<TextLayout>,
    ) -> String {
        self.cols = self.columns(s, target);
        let (text, linebreak) = match self.cols {
            Some(cols) => (wrap_jlreq(&text, cols).join("\n"), LineBreak::NoWrap),
            None => (text, LineBreak::WordOrCharacter),
        };
        if layout.linebreak != linebreak {
            layout.linebreak = linebreak;
        }
        text
    }
}

pub(crate) fn row(
    text: impl Into<String>,
    size: f32,
    color: Color,
    [x, y]: [i32; 2],
    width: i32,
) -> impl Bundle {
    let size = size.max(Fit::SMALLEST);
    (
        Node {
            position_type: PositionType::Absolute,
            left: px(x),
            top: px(y),
            width: px(width),
            ..default()
        },
        Text::new(text),
        TextFont::from_font_size(size),
        TextColor(color),
        TextLayout::no_wrap(),
        Fit {
            size,
            width: width as f32,
        },
    )
}

pub(crate) fn panel(
    width: i32,
    height: i32,
    bottom: i32,
    right: Val,
    left: Val,
    accent: Color,
) -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            width: px(width),
            height: px(height),
            right,
            left,
            bottom: px(bottom),
            border: UiRect::left(px(5)),
            border_radius: BorderRadius::new(px(0), px(14), px(0), px(0)),
            ..default()
        },
        BackgroundColor(INK),
        BorderColor::all(accent),
    )
}

#[derive(Component)]
pub(crate) struct Guidance;

impl Guidance {
    const WIDTH_PX: f32 = 454.;
    const PHOTO_WIDTH_PX: f32 = 640.;
}

#[derive(SystemParam)]
pub(crate) struct GuidanceVisibility<'w, 's> {
    owner: Res<'w, crate::live::input_owner::InputOwner>,
    studio: Res<'w, crate::customizer::Studio>,
    rig: Option<Res<'w, crate::framing::PhotoCameraRig>>,
    cards: Query<'w, 's, (), With<crate::help::Card>>,
}

pub(crate) fn guidance(
    visibility: GuidanceVisibility,
    scaffold: Res<crate::scaffold::OnboardingScaffold>,
    speech: Res<Speech>,
    mut last: Local<Option<(Option<bool>, Option<crate::scaffold::ScaffoldPrompt>)>>,
    mut label: Single<(&mut Text, &mut Node, &mut Fit), With<Guidance>>,
) {
    let GuidanceVisibility {
        owner,
        studio,
        rig,
        cards,
    } = visibility;
    // In photo mode, whether reduced motion is on. The strip names it.
    let motion = rig.and_then(|rig| rig.active.then_some(rig.reduce_motion));
    let photo = motion.is_some();
    let prompt = if !owner.gameplay() || photo || studio.open || !cards.is_empty() {
        None
    } else {
        scaffold.active_prompt()
    };
    if *last == Some((motion, prompt)) && !speech.is_changed() {
        return;
    }
    *last = Some((motion, prompt));
    let (text, node, fit) = &mut *label;
    // The F1 card starts at the top. Keep the exit hint below it.
    node.top = if photo { Val::Auto } else { px(20) };
    node.bottom = if photo { px(20) } else { Val::Auto };
    // Photo mode hides the plates to the right, so its strip may run wider.
    fit.width = if photo {
        Guidance::PHOTO_WIDTH_PX
    } else {
        Guidance::WIDTH_PX
    };
    text.0 = if let Some(reduced) = motion {
        let motion = speech.label(crate::framing::motion_message(reduced));
        tr!(speech, "photo-controls", motion = motion)
    } else {
        prompt.map_or_else(String::new, |p| p.format(&speech))
    };
    node.display = if text.0.is_empty() {
        Display::None
    } else {
        Display::Flex
    };
}

pub fn spawn(speech: Res<Speech>, mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    commands.spawn((
        Guidance,
        crate::framing::PhotoOverlay,
        Node {
            position_type: PositionType::Absolute,
            left: px(412),
            top: px(20),
            padding: UiRect::axes(px(10), px(4)),
            display: Display::None,
            ..default()
        },
        Text::default(),
        TextFont::from_font_size(14.),
        TextLayout::no_wrap(),
        Fit {
            size: 14.,
            width: Guidance::WIDTH_PX,
        },
        TextColor(LIME),
        BackgroundColor(INK),
        Pickable::IGNORE,
    ));
    commands
        .spawn(panel(308, 203, 20, px(22), Val::Auto, LIME))
        .with_children(|p| {
            p.spawn((row("", 16., LIME, [13, 8], 278), Field::Pack));
            p.spawn((row("", 15., Color::WHITE, [13, 32], 278), Field::Materials));
            for (kind, x, y) in [
                (ItemKind::Pot, 13, 55),
                (ItemKind::Blade, 151, 55),
                (ItemKind::HerbalTonic, 13, 75),
                (ItemKind::WayfarerRation, 151, 75),
            ] {
                p.spawn((row("", 14., AQUA, [x, y], 132), Field::Product(kind)));
            }
            p.spawn(row(speech.label("skills"), 14., LIME, [13, 104], 278));
            for (skill, x, y) in [
                (Skill::Foraging, 13, 108),
                (Skill::Smithing, 151, 108),
                (Skill::Pottery, 13, 130),
                (Skill::Athletics, 151, 130),
                (Skill::Alchemy, 13, 152),
                (Skill::Cooking, 151, 152),
            ] {
                p.spawn((
                    row("", 15., Color::WHITE, [x, y + 20], 132),
                    Field::Level(skill),
                ));
            }
        });
    commands
        .spawn(panel(368, 150, 113, Val::Auto, px(32), AQUA))
        .with_children(|p| {
            for (key, field, y) in [
                ("F", Field::Gather, 8),
                ("C", Field::Craft, 31),
                ("G", Field::Gift, 54),
                ("U", Field::Use, 77),
                ("+", Field::Boost, 100),
            ] {
                p.spawn(line(key, 15., LIME, 10, y));
                p.spawn((row("", 14., Color::WHITE, [32, y], 319), field));
            }
            p.spawn(row(speech.label("recipes"), 14., AQUA, [10, 123], 341));
        });
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(TOAST_LEFT_PX),
            bottom: px(TOAST_BOTTOM_PX),
            max_width: px(TOAST_MAX_WIDTH_PX),
            padding: UiRect::axes(px(TOAST_PAD_PX.x), px(TOAST_PAD_PX.y)),
            ..default()
        },
        BackgroundColor(LIME),
        TextColor(INK),
        TextFont::from_font_size(TOAST_FONT_PX),
        // Unrecognized diagnostics can hold a word longer than the badge.
        TextLayout::linebreak(LineBreak::WordOrCharacter),
        Text::default(),
        Field::Toast,
        Kinsoku::new(
            TOAST_FONT_PX,
            TOAST_MAX_WIDTH_PX - 2. * TOAST_PAD_PX.x,
            Some(TOAST_LEFT_PX + 2. * TOAST_PAD_PX.x),
        ),
    ));
    commands
        .spawn(plate(
            &mut images,
            include_bytes!("../../../assets/textures/region.png"),
            px(22),
            Val::Auto,
            px(20),
            Val::Auto,
        ))
        .with_children(|p| {
            p.spawn((row("", 14., AQUA, [18, 55], 278), Field::Region));
            p.spawn((row("", 13., Color::WHITE, [18, 78], 278), Field::Position));
        });
    commands
        .spawn(plate_with(
            &mut images,
            include_bytes!("../../../assets/textures/clock.png"),
            px(22),
            Val::Auto,
            px(135),
            Val::Auto,
            Some((
                CLOCK_PLATE_WIDTH_PX,
                BorderRect {
                    min_inset: Vec2::new(CLOCK_SLICE_LEFT_PX, 0.),
                    max_inset: Vec2::new(CLOCK_SLICE_RIGHT_PX, 0.),
                },
            )),
        ))
        .with_children(|p| {
            p.spawn((
                row(
                    "",
                    13.,
                    Color::WHITE,
                    [CLOCK_ROW_LEFT_PX, 11],
                    CLOCK_ROW_WIDTH_PX,
                ),
                Field::Clock,
            ));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    top: px(41),
                    padding: UiRect::axes(px(12), px(6)),
                    border: UiRect::left(px(6)),
                    ..default()
                },
                BorderColor::all(INK),
                BackgroundColor(LIME),
                TextColor(INK),
                TextFont::from_font_size(15.),
                TextLayout::no_wrap(),
                Text::default(),
                Field::Event,
            ));
        });
    commands
        .spawn(plate(
            &mut images,
            RESIDENT_PLATE,
            Val::Auto,
            px(22),
            px(20),
            Val::Auto,
        ))
        .with_children(|p| {
            p.spawn(row(speech.label("nearby"), 17., INK, [52, 5], 159));
            p.spawn((row("", 14., LIME, [217, 12], 119), Field::Prompt));
            p.spawn((row("", 18., LIME, [19, 35], 317), Field::Name));
            p.spawn((row("", 14., AQUA, [19, 74], 317), Field::Profile));
            p.spawn((row("", 13., LIME, [19, 94], 317), Field::Bond));
            p.spawn((line("", 13., Color::WHITE, 19, 116), Field::Story));
            p.spawn((row("", 14., LIME, [19, 178], 317), Field::Order));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    top: px(206),
                    left: px(MEMORIES_LEFT_PX),
                    right: px(0),
                    padding: UiRect::axes(px(MEMORIES_PAD_PX.x), px(MEMORIES_PAD_PX.y)),
                    border: UiRect::left(px(MEMORIES_ACCENT_PX)),
                    ..default()
                },
                BorderColor::all(AQUA),
                BackgroundColor(INK),
                TextColor(Color::WHITE),
                TextFont::from_font_size(MEMORIES_FONT_PX),
                TextLayout::linebreak(LineBreak::WordOrCharacter),
                Text::default(),
                Field::Memories,
                Kinsoku::new(
                    MEMORIES_FONT_PX,
                    png_width(RESIDENT_PLATE) as f32
                        - MEMORIES_LEFT_PX
                        - MEMORIES_ACCENT_PX
                        - 2. * MEMORIES_PAD_PX.x,
                    None,
                ),
            ));
        });
    commands
        .spawn(plate(
            &mut images,
            include_bytes!("../../../assets/textures/controls.png"),
            px(20),
            Val::Auto,
            Val::Auto,
            px(20),
        ))
        .with_children(|p| {
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(12),
                    top: px(-28),
                    padding: UiRect::axes(px(12), px(3)),
                    ..default()
                },
                BackgroundColor(INK),
                crate::sound::AudioLabel,
                Text::default(),
                TextFont::from_font_size(15.),
                TextColor(AQUA),
                TextLayout::no_wrap(),
                // Ends before the toast at 494 px, padding included.
                Fit {
                    size: 15.,
                    width: 430.,
                },
            ));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(12),
                    top: px(-56),
                    padding: UiRect::axes(px(12), px(3)),
                    ..default()
                },
                BackgroundColor(INK),
                crate::silk::StyleLabel,
                Text::default(),
                TextFont::from_font_size(15.),
                TextColor(AQUA),
                TextLayout::no_wrap(),
                // Ends before the motion label at 220 px, padding included.
                Fit {
                    size: 15.,
                    width: 180.,
                },
            ));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(220),
                    top: px(-56),
                    padding: UiRect::axes(px(12), px(3)),
                    ..default()
                },
                BackgroundColor(INK),
                crate::framing::MotionLabel,
                Text::new(speech.label(crate::framing::motion_message(false))),
                TextFont::from_font_size(15.),
                TextColor(AQUA),
                TextLayout::no_wrap(),
                Fit {
                    size: 15.,
                    width: 222.,
                },
            ));
            for (key, action, x, label, width) in [
                ("WASD", "walk", 39, 99, 70),
                ("< >", "orbit", 175, 221, 84),
                ("UP/DOWN", "zoom", 310, 393, 55),
            ] {
                p.spawn(line(key, 15., INK, x, 13));
                p.spawn(row(
                    speech.label(action),
                    15.,
                    Color::WHITE,
                    [label, 13],
                    width,
                ));
            }
        });
}

fn time_key(time: TimeOfDay) -> &'static str {
    match time {
        TimeOfDay::Dawn => "dawn",
        TimeOfDay::Morning => "morning",
        TimeOfDay::Midday => "midday",
        TimeOfDay::Dusk => "dusk",
        TimeOfDay::Night => "night",
    }
}

fn weather_key(weather: Weather) -> &'static str {
    match weather {
        Weather::Clear => "clear",
        Weather::Breeze => "breeze",
        Weather::Rain => "rain",
        Weather::Storm => "storm",
    }
}

/// The clock row formatted directly. The live row fills a template instead.
#[cfg(test)]
fn clock_label(s: &Speech, clock: WorldClock) -> String {
    let minutes = u64::from(clock.second_of_day) * 1440 / DAY_SECONDS;
    tr!(
        s,
        "clock",
        hour = format!("{:02}", minutes / 60),
        minute = format!("{:02}", minutes % 60),
        time = s.label(time_key(clock.time)),
        weather = s.label(weather_key(clock.weather))
    )
}

fn event_label(s: &Speech, event: Option<LocalEvent>, shortage: u16) -> String {
    match event {
        Some(LocalEvent::SupplyShortage) => tr!(s, "shortage", count = shortage),
        Some(LocalEvent::DuskGathering) => s.label("gathering"),
        None => String::new(),
    }
}

fn standing(s: &Speech, routine: &Routine, day: u64) -> String {
    let Some(person) = routine.people.get(&0) else {
        return s.label("unmet");
    };
    let status = if !person.met() {
        "newcomer"
    } else if day < person.boundaries.space_until {
        "space"
    } else {
        "open"
    };
    tr!(
        s,
        "standing",
        trust = person.effective_trust(day),
        rep = format!("{:+}", person.reputation),
        status = s.label(status)
    )
}

fn bond_key(routine: &Routine, day: u64) -> Option<BondKey> {
    routine.people.get(&0).map(|person| BondKey {
        met: person.met(),
        trust: person.effective_trust(day),
        reputation: person.reputation,
        space: day < person.boundaries.space_until,
    })
}

fn resident_name(residents: &[elnath_sim::Resident], slot: usize) -> &str {
    residents.get(slot).map_or("?", |r| r.profile.name.as_str())
}

fn describe(s: &Speech, residents: &[elnath_sim::Resident], event: Event) -> String {
    let player = |slot: usize| {
        if slot == 0 {
            s.label("you")
        } else {
            tr!(s, "player", slot = slot.to_string())
        }
    };
    match event {
        Event::MetPlayer(by) => tr!(s, "met", who = player(by)),
        Event::HelpedByPlayer(by) => tr!(s, "helped", who = player(by)),
        Event::Befriended(slot) => tr!(s, "befriended", name = resident_name(residents, slot)),
        Event::ShelteredFromStorm => s.label("sheltered"),
        Event::GatheredAtPlaza => s.label("joined"),
        Event::FilledCommission { from, item } => {
            let stamp = item.provenance;
            tr!(
                s,
                "delivered",
                who = player(from),
                item = s.item(item.kind),
                quality = stamp.map_or_else(|| "--".into(), |v| v.quality.to_string()),
                maker = stamp.map_or_else(|| "--".into(), |v| maker_label(s, v.maker_id))
            )
        }
        Event::SoldAtMarket { buyer, item, .. } => {
            tr!(s, "sold", item = s.item(item.kind), who = player(buyer))
        }
        Event::ReceivedGift { from, item } => {
            tr!(s, "received", item = s.item(item.kind), who = player(from))
        }
        Event::RelievedShortage => s.label("restocked"),
        Event::RelievedByPlayer(by) => tr!(s, "supplied", who = player(by)),
        Event::AskedForSpace(of) => tr!(s, "asked", who = player(of)),
    }
}

fn memories(s: &Speech, routine: &Routine, residents: &[elnath_sim::Resident]) -> String {
    // Episodes have no tick. Show the latest of each kind without guessing their order.
    let mut lines = Vec::new();
    if let Some(person) = routine.people.get(&0) {
        lines.push(tr!(
            s,
            "history",
            greetings = person.greetings,
            favours = person.favours,
            gifts = person.gifts
        ));
    }
    if let Some(episode) = routine.episodes.last() {
        lines.push(tr!(
            s,
            "firsthand",
            event = describe(s, residents, episode.event)
        ));
    }
    if let Some(news) = routine.confidences(0).last() {
        lines.push(tr!(
            s,
            "heard",
            name = resident_name(residents, news.teller)
        ));
        lines.push(tr!(
            s,
            "witnessed",
            name = resident_name(residents, news.witness),
            event = describe(s, residents, news.episode.event)
        ));
    }
    lines.join("\n")
}

fn bridge_label(s: &Speech, board: elnath_sim::BridgeState) -> String {
    use elnath_sim::Repair;
    match board.repair {
        Repair::Open(receipt) => {
            let seal = board.distinct_maker().map_or_else(String::new, |maker| {
                let seal = tr!(s, "bridge-seal", player = (maker as usize + 1).to_string());
                format!(" + {seal}")
            });
            tr!(
                s,
                "bridge-open",
                fittings = board.fittings(),
                carrier = (receipt.carrier as usize + 1).to_string(),
                seal = seal
            )
        }
        Repair::Carrying { carrier, .. } => {
            tr!(
                s,
                "bridge-carrying",
                carrier = (carrier as usize + 1).to_string()
            )
        }
        Repair::Seeking => s.label("bridge-seeking"),
    }
}

fn skill_label(s: &Speech, skill: Skill, level: u8) -> String {
    let key = match skill {
        Skill::Foraging => "foraging",
        Skill::Smithing => "smithing",
        Skill::Pottery => "pottery",
        Skill::Athletics => "athletics",
        Skill::Alchemy => "alchemy",
        Skill::Cooking => "cooking",
    };
    tr!(
        s,
        "level",
        skill = format!("{:<10}", s.label(key)),
        level = format!("{level:02}")
    )
}

fn trait_label(s: &Speech, personality: Personality) -> String {
    s.label(match personality {
        Personality::Patient => "patient",
        Personality::Curious => "curious",
        Personality::Cautious => "cautious",
        Personality::Sociable => "sociable",
    })
}

fn progress(s: &Speech, task: Task, material: ItemKind, ticks: u16, total: u16) -> String {
    let (key, kind) = match task {
        Task::Gather => ("progress-gather", material),
        Task::Craft(kind) => ("progress-craft", kind),
        Task::Barter { wanted, .. } => ("progress-barter", wanted),
    };
    let percent = (100 * u32::from(ticks) / u32::from(total.max(1))).min(100);
    tr!(s, key, item = s.item(kind), percent = percent)
}

/// A number exactly as a row shows it, held inline. A walk dirties a row only
/// when a shown digit moves, and reading one costs no heap.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Shown {
    bytes: [u8; 16],
    len: usize,
}

impl Shown {
    fn new(value: std::fmt::Arguments) -> Self {
        let mut shown = Self {
            bytes: [0; 16],
            len: 0,
        };
        // Sixteen bytes hold any millimetre position or distance in metres.
        let written = std::fmt::write(&mut shown, value);
        debug_assert!(written.is_ok(), "{value}");
        shown
    }

    fn tenths(value: f32) -> Self {
        Self::new(format_args!("{value:.1}"))
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl std::fmt::Write for Shown {
    fn write_str(&mut self, part: &str) -> std::fmt::Result {
        let end = self.len + part.len();
        let room = self.bytes.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        room.copy_from_slice(part.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Stand-ins for the values of a template. Private-use characters, which no
/// shipped line or generated name holds.
const HOLES: [&str; 3] = ["\u{e000}", "\u{e001}", "\u{e002}"];

/// Write `template` into `out` with each hole replaced by its value.
fn fill(out: &mut String, template: &str, values: [&str; 3]) {
    out.clear();
    for ch in template.chars() {
        match ch {
            '\u{e000}' => out.push_str(values[0]),
            '\u{e001}' => out.push_str(values[1]),
            '\u{e002}' => out.push_str(values[2]),
            ch => out.push(ch),
        }
    }
}

fn job_key(background: Background) -> &'static str {
    match background {
        Background::HillFarmer => "farmer",
        Background::TravellingSmith => "smith",
        Background::RiverPotter => "potter",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ClockKey {
    minute: u16,
    time: TimeOfDay,
    weather: Weather,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EventKey {
    Online {
        slot: u16,
        others: usize,
        bridge: elnath_sim::BridgeState,
    },
    Solo {
        event: Option<LocalEvent>,
        shortage: u16,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CraftKey {
    None,
    Near(ItemKind),
    Far(ItemKind, Shown),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct UseKey {
    studio_open: bool,
    dose: Option<ItemKind>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastKey {
    Progress {
        task: Task,
        material: ItemKind,
        percent: u8,
    },
    Message(u64),
    Empty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BondKey {
    met: bool,
    trust: u32,
    reputation: i32,
    space: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MemoriesKey {
    region: elnath_core::RegionId,
    history: Option<(u32, u32, u32)>,
    firsthand: Option<Event>,
    heard: Option<(usize, usize, Event)>,
}

fn product_slot(kind: ItemKind) -> Option<usize> {
    match kind {
        ItemKind::Pot => Some(0),
        ItemKind::Blade => Some(1),
        ItemKind::HerbalTonic => Some(2),
        ItemKind::WayfarerRation => Some(3),
        _ => None,
    }
}

fn skill_slot(skill: Skill) -> usize {
    match skill {
        Skill::Foraging => 0,
        Skill::Smithing => 1,
        Skill::Pottery => 2,
        Skill::Athletics => 3,
        Skill::Alchemy => 4,
        Skill::Cooking => 5,
    }
}

/// What the order row says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OrderKey {
    NoTarget,
    Unknown,
    Closed,
    Open(Commission),
    /// A shortage can still swap this order for another recipe. Holds the reed
    /// and clay missing from what covers both.
    Choice(Commission, [usize; 2]),
}

impl OrderKey {
    fn new(offer: &GiftView, held: [usize; 2]) -> Self {
        let Some(target) = offer.target else {
            return Self::NoTarget;
        };
        match (target.request, recipe_choice(target.role, offer.day)) {
            (Request::Unknown, _) => Self::Unknown,
            (Request::Closed, _) => Self::Closed,
            (Request::Open(order), None) => Self::Open(order),
            (Request::Open(order), Some(keep)) => Self::Choice(order, still_needed(keep, held)),
        }
    }
}

fn short_item(s: &Speech, kind: ItemKind) -> String {
    match kind {
        ItemKind::HerbalTonic => s.label("short-tonic"),
        ItemKind::WayfarerRation => s.label("short-ration"),
        _ => s.item(kind),
    }
}

/// Every text of the order and gift rows in one language, so that a new order
/// or gift only copies one into its row, and templates for the rows that change
/// on a walk or with the clock.
struct RowLabels {
    position: String,
    names: [(Background, String); 3],
    nobody: String,
    /// The craft row at its station, and the template for it from further off.
    crafts: Vec<(ItemKind, String, String)>,
    no_craft: String,
    clocks: Vec<((TimeOfDay, Weather), String)>,
    orders: Vec<(OrderKey, String)>,
    gifts: Vec<((ItemKind, GiftStatus), String)>,
    no_gift: String,
    /// Bytes that hold any of them.
    room: usize,
}

impl RowLabels {
    const MIN_ROOM: usize = 48;

    fn new(s: &Speech) -> Self {
        let mut orders = vec![
            (OrderKey::NoTarget, String::new()),
            (OrderKey::Unknown, s.label("order-unknown")),
            (OrderKey::Closed, s.label("order-done")),
        ];
        let roles = [
            Background::HillFarmer,
            Background::TravellingSmith,
            Background::RiverPotter,
        ];
        // Orders repeat every second day.
        for (role, day, shortage) in roles
            .into_iter()
            .flat_map(|role| [0, 1].map(|day| (role, day)))
            .flat_map(|(role, day)| [false, true].map(|shortage| (role, day, shortage)))
        {
            let order = Commission::daily(role, day, shortage);
            let Some(keep) = recipe_choice(role, day) else {
                let key = OrderKey::Open(order);
                if orders.iter().all(|(known, _)| *known != key) {
                    let label = tr!(
                        s,
                        "order",
                        item = s.item(order.kind),
                        quality = order.minimum_quality
                    );
                    orders.push((key, label));
                }
                continue;
            };
            for reed in 0..=keep[0] {
                for clay in 0..=keep[1] {
                    let label = tr!(
                        s,
                        "order-choice",
                        item = short_item(s, order.kind),
                        quality = order.minimum_quality,
                        reed = keep[0],
                        clay = keep[1],
                        more_reed = reed,
                        more_clay = clay
                    );
                    orders.push((OrderKey::Choice(order, [reed, clay]), label));
                }
            }
        }
        let mut gifts = vec![];
        for kind in ItemKind::RECIPES {
            gifts.push((
                (kind, GiftStatus::NoTarget),
                tr!(s, "give", item = s.item(kind)),
            ));
            for (status, key) in [
                (GiftStatus::Unknown, "gift-unknown"),
                (GiftStatus::Closed, "gift-filled"),
                (GiftStatus::Mismatch, "gift-mismatch"),
                (GiftStatus::Fits, "gift-fits"),
            ] {
                gifts.push(((kind, status), tr!(s, key, item = short_item(s, kind))));
            }
        }
        let no_gift = s.label("give-newest");
        let [x, y, z] = HOLES;
        let position = tr!(s, "position", x = x, y = y, z = z);
        let names = roles.map(|role| {
            let job = s.label(job_key(role));
            (role, tr!(s, "name", name = x, job = job, distance = y))
        });
        let nobody = s.label("nobody");
        let crafts: Vec<_> = ItemKind::RECIPES
            .into_iter()
            .filter_map(|kind| {
                let recipe = kind.recipe()?;
                let [a, b] = recipe.inputs;
                let station = s.label(match recipe.station {
                    BuildingKind::Cottage => "cottage",
                    BuildingKind::Forge => "forge",
                });
                let near = tr!(
                    s,
                    "craft",
                    item = s.item(kind),
                    a = s.item(a),
                    b = s.item(b)
                );
                let far = tr!(
                    s,
                    "craft-far",
                    item = s.item(kind),
                    station = station,
                    distance = x
                );
                Some((kind, near, far))
            })
            .collect();
        let no_craft = s.label("reason-find");
        let mut clocks = vec![];
        for time in [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ] {
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                let label = tr!(
                    s,
                    "clock",
                    hour = x,
                    minute = y,
                    time = s.label(time_key(time)),
                    weather = s.label(weather_key(weather))
                );
                clocks.push(((time, weather), label));
            }
        }
        let longest = (orders.iter().map(|(_, label)| label.len()))
            .chain(gifts.iter().map(|(_, label)| label.len()))
            .chain(crafts.iter().flat_map(|(_, a, b)| [a.len(), b.len()]))
            .chain(clocks.iter().map(|(_, label)| label.len()))
            .chain(names.iter().map(|(_, label)| label.len()))
            .chain([position.len(), nobody.len(), no_craft.len()])
            .chain([no_gift.len(), Self::MIN_ROOM])
            .max();
        Self {
            position,
            names,
            nobody,
            crafts,
            no_craft,
            clocks,
            orders,
            gifts,
            no_gift,
            // Headroom for the values a template takes, names included.
            room: longest.unwrap_or(Self::MIN_ROOM) + Self::MIN_ROOM,
        }
    }

    fn order(&self, key: OrderKey) -> &str {
        let known = self.orders.iter().find(|(known, _)| *known == key);
        known.map_or("", |(_, label)| label)
    }

    fn gift(&self, offer: &GiftView) -> &str {
        let key = offer.gift.map(|(_, item)| (item.kind, offer.status()));
        let known = self.gifts.iter().find(|(known, _)| Some(*known) == key);
        known.map_or(&self.no_gift, |(_, label)| label)
    }

    fn position(&self, out: &mut String, at: &[Shown; 3]) {
        fill(out, &self.position, at.each_ref().map(Shown::as_str));
    }

    fn name(&self, out: &mut String, background: Background, name: &str, metres: Shown) {
        let known = self.names.iter().find(|(known, _)| *known == background);
        let template = known.map_or("", |(_, template)| template);
        fill(out, template, [name, metres.as_str(), ""]);
    }

    fn craft(&self, out: &mut String, key: CraftKey) {
        let row = |kind| self.crafts.iter().find(|(known, ..)| *known == kind);
        let (template, metres) = match &key {
            CraftKey::Near(kind) => (row(*kind).map_or("", |(_, near, _)| near), ""),
            CraftKey::Far(kind, metres) => {
                (row(*kind).map_or("", |(.., far)| far), metres.as_str())
            }
            CraftKey::None => (self.no_craft.as_str(), ""),
        };
        fill(out, template, [metres, "", ""]);
    }

    fn clock(&self, out: &mut String, key: ClockKey) {
        let at = (key.time, key.weather);
        let known = self.clocks.iter().find(|(known, _)| *known == at);
        let template = known.map_or("", |(_, template)| template);
        let hour = Shown::new(format_args!("{:02}", key.minute / 60));
        let minute = Shown::new(format_args!("{:02}", key.minute % 60));
        fill(out, template, [hour.as_str(), minute.as_str(), ""]);
    }

    /// Write `label` unless the row already shows it. Reuses the row's memory.
    fn put(&self, text: &mut Mut<Text>, label: &str) {
        if text.0 != label {
            let row = &mut text.0;
            row.clear();
            row.reserve(self.room);
            row.push_str(label);
        }
    }
}

/// Head centre above an actor's feet, and half the face's width and height.
const FACE_HEIGHT_M: f32 = 1.55;
const FACE_HALF_M: Vec2 = Vec2::new(0.17, 0.22);
const CAPTION_GAP_PX: f32 = 8.;
const CAPTION_HYSTERESIS_PX: f32 = 12.;
/// Another face this close to as near the caption as the speaker's is a tie.
const CAPTION_TIE_PX: f32 = 4.;
/// Bevy's default line height over the toast font.
const TOAST_LINE_PX: f32 = 1.2 * TOAST_FONT_PX;
const TOAST_BOTTOM_PX: f32 = 24.;

/// Space between two rectangles. Zero when they touch.
fn rect_gap(a: Rect, b: Rect) -> f32 {
    (a.min - b.max).max(b.min - a.max).max(Vec2::ZERO).length()
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.min.x < b.max.x && b.min.x < a.max.x && a.min.y < b.max.y && b.min.y < a.max.y
}

/// The caption rectangle for a speaker's `face`: the first legal side of below,
/// left, then right. All arguments share one screen space. `previous` stays while
/// it is legal and within 12 px of that side's displacement. `None` keeps the
/// toast unless `previous` still qualifies.
fn place_caption(
    face: Rect,
    others: &[Rect],
    protected: &[Rect],
    viewport: Vec2,
    size: Vec2,
    gap: f32,
    previous: Option<Rect>,
) -> Option<Rect> {
    let legal = |r: Rect| {
        let mine = rect_gap(r, face);
        r.min.cmpge(Vec2::ZERO).all()
            && r.max.cmple(viewport).all()
            && !overlaps(r, face)
            && !protected.iter().any(|&area| overlaps(r, area))
            && others
                .iter()
                .all(|&other| !overlaps(r, other) && rect_gap(r, other) > mine + CAPTION_TIE_PX)
    };
    let displacement = |r: Rect| r.center().distance(face.center());
    let centre = face.center();
    let best = [
        Vec2::new(centre.x - size.x / 2., face.max.y + gap),
        Vec2::new(face.min.x - gap - size.x, centre.y - size.y / 2.),
        Vec2::new(face.max.x + gap, centre.y - size.y / 2.),
    ]
    .into_iter()
    .map(|min| Rect::from_corners(min.round(), min.round() + size))
    .find(|&candidate| legal(candidate));
    let kept = previous.filter(|&p| {
        p.size().abs_diff_eq(size, 0.5)
            && legal(p)
            && best.is_none_or(|b| displacement(p) <= displacement(b) + CAPTION_HYSTERESIS_PX)
    });
    // A previous rectangle only stays beside a face it still sits next to.
    kept.filter(|&p| rect_gap(p, face) <= gap + CAPTION_HYSTERESIS_PX)
        .or(best)
}

/// Whether a building stands between the camera and `to`.
fn walled(houses: &[Building], from: Vec3, to: Vec3) -> bool {
    let along = to - from;
    houses.iter().any(|house| {
        let base = Vec3::from_array(house.base.metres());
        let [x, y, z] = house.size_mm.map(|mm| mm as f32 / 1000.);
        let low = base - Vec3::new(x / 2., 0., z / 2.);
        let high = base + Vec3::new(x / 2., y, z / 2.);
        let inverse = along.recip();
        let (a, b) = ((low - from) * inverse, (high - from) * inverse);
        let enter = a.min(b).max_element().max(0.);
        let leave = a.max(b).min_element().min(1.);
        enter < leave
    })
}

/// A face on screen, in physical pixels. `None` behind the camera.
fn face_rect(camera: &Camera, view: &GlobalTransform, head: Vec3) -> Option<Rect> {
    let scale = camera.target_scaling_factor()?;
    let at = |point| {
        camera
            .world_to_viewport(view, point)
            .ok()
            .map(|p| p * scale)
    };
    let centre = at(head)?;
    let half = Vec2::new(
        at(head + view.right() * FACE_HALF_M.x)?.distance(centre),
        at(head + view.up() * FACE_HALF_M.y)?.distance(centre),
    );
    Some(Rect::from_center_half_size(centre, half))
}

/// Everyone with a face the caption must not cover.
type Actors<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        Option<&'static InheritedVisibility>,
        Option<&'static crate::Resident>,
    ),
    Or<(
        With<crate::Resident>,
        With<crate::Player>,
        With<elnath_net::Who>,
    )>,
>;

/// Painted HUD nodes the caption must not cover.
type Areas<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static ComputedNode,
        &'static UiGlobalTransform,
        Option<&'static InheritedVisibility>,
        Option<&'static BackgroundColor>,
        Has<ImageNode>,
        Has<Text>,
    ),
>;

/// What the speaker-anchored caption reads from the drawn world and HUD.
#[derive(SystemParam)]
pub struct Stage<'w, 's> {
    camera: Query<'w, 's, (&'static Camera, &'static GlobalTransform), With<crate::Chase>>,
    actors: Actors<'w, 's>,
    areas: Areas<'w, 's>,
    photo: Option<Res<'w, crate::framing::PhotoCameraRig>>,
}

/// Anchor state. Buffers are reused, so a steady caption allocates nothing.
#[derive(Default)]
struct Caption {
    /// The message generation, and whether its speaker's region was left.
    scope: Option<(u64, bool)>,
    /// Message generation and wrap columns that `size` was measured for.
    measured: Option<(u64, usize)>,
    size: Vec2,
    anchor: Option<Rect>,
    faces: Vec<Rect>,
    protected: Vec<Rect>,
}

impl Caption {
    /// The toast's size in UI pixels for `message` broken at `cols`.
    fn measure(&mut self, generation: u64, message: &str, cols: usize) -> Vec2 {
        if self.measured != Some((generation, cols)) {
            let lines = wrap_jlreq(message, cols);
            let widest = lines
                .iter()
                .map(|line| line.chars().map(display_cols).sum::<usize>())
                .max()
                .unwrap_or(0);
            // One spare pixel so rounding never adds a wrap.
            self.size = Vec2::new(
                widest as f32 * Fit::char_em('0') * TOAST_FONT_PX + 2. * TOAST_PAD_PX.x + 1.,
                lines.len() as f32 * TOAST_LINE_PX + 2. * TOAST_PAD_PX.y,
            );
            self.measured = Some((generation, cols));
        }
        self.size
    }

    /// The anchored rectangle in physical pixels for a resident's reply, or
    /// `None` for the fixed toast. `size` and `gap` are physical too.
    fn solve(
        &mut self,
        stage: &Stage,
        houses: &[Building],
        toast: Entity,
        slot: usize,
        size: Vec2,
        gap: f32,
    ) -> Option<Rect> {
        if stage.photo.as_ref().is_some_and(|p| p.reduce_motion) {
            return None;
        }
        let (camera, view) = stage.camera.single().ok()?;
        let viewport = camera.physical_viewport_size()?.as_vec2();
        let drawn = |v: Option<&InheritedVisibility>| v.is_none_or(|v| v.get());
        let head = |at: &GlobalTransform| at.translation() + Vec3::Y * FACE_HEIGHT_M;
        let speaker = stage
            .actors
            .iter()
            .find(|(_, shown, r)| drawn(*shown) && r.is_some_and(|r| r.slot == slot))
            .map(|(at, ..)| head(at))?;
        let face = face_rect(camera, view, speaker)?;
        if face.min.cmplt(Vec2::ZERO).any()
            || face.max.cmpgt(viewport).any()
            || walled(houses, view.translation(), speaker)
        {
            return None;
        }
        let depth = view.translation().distance_squared(speaker);
        self.faces.clear();
        for (at, shown, resident) in &stage.actors {
            if !drawn(shown) || resident.is_some_and(|r| r.slot == slot) {
                continue;
            }
            let other = head(at);
            let Some(rect) = face_rect(camera, view, other) else {
                continue;
            };
            if overlaps(rect, face) && view.translation().distance_squared(other) <= depth {
                return None;
            }
            self.faces.push(rect);
        }
        self.protected.clear();
        for (entity, node, at, shown, background, image, text) in &stage.areas {
            let painted = image || text || background.is_some_and(|b| b.0.alpha() > 0.);
            if entity != toast && painted && drawn(shown) && node.size.min_element() > 0. {
                self.protected
                    .push(Rect::from_center_size(at.translation, node.size));
            }
        }
        place_caption(
            face,
            &self.faces,
            &self.protected,
            viewport,
            size,
            gap,
            self.anchor,
        )
    }
}

/// Moves the toast to `anchor` in UI pixels, or back to its labeled corner.
fn pin_toast(node: &mut Mut<Node>, anchor: Option<Rect>) {
    let (left, top, bottom, width) = match anchor {
        Some(r) => (px(r.min.x), px(r.min.y), Val::Auto, px(r.width())),
        None => (px(TOAST_LEFT_PX), Val::Auto, px(TOAST_BOTTOM_PX), Val::Auto),
    };
    if (node.left, node.top, node.bottom, node.width) != (left, top, bottom, width) {
        (node.left, node.top, node.bottom, node.width) = (left, top, bottom, width);
    }
}

/// Public residents by the workplace lot they share. The key keeps the region,
/// so one slot in two regions is two workshops. An unknown lot joins no group.
fn workshops<'a>(
    profiles: impl IntoIterator<Item = (&'a str, Option<LotId>)>,
) -> BTreeMap<(RegionId, u8), Vec<&'a str>> {
    let mut shops = BTreeMap::<_, Vec<_>>::new();
    for (name, lot) in profiles {
        if let Some(lot) = lot {
            shops.entry((lot.region, lot.slot)).or_default().push(name);
        }
    }
    shops
}

/// Names the workers beneath the building they share. Empty for one worker.
/// It says where people work, never where anyone is now.
fn workshop_label(s: &Speech, building: BuildingKind, lot: LotId, names: &[&str]) -> String {
    if names.len() < 2 {
        return String::new();
    }
    let kind = s.label(match building {
        BuildingKind::Cottage => "cottage",
        BuildingKind::Forge => "forge",
    });
    format!(
        "{}\n{}\n{}",
        tr!(s, "shared-workshop", count = names.len()),
        tr!(
            s,
            "workshop-building",
            building = kind,
            lot = u16::from(lot.slot) + 1
        ),
        names.join(", ")
    )
}

/// The inspected resident's shared workshop among this valley's public profiles.
fn shared_workshop(s: &Speech, houses: &[Building], inspected: LotId) -> String {
    // Only a lot that has a building here is a known workplace.
    let known = |lot: LotId| houses.iter().find(|house| house.id == lot);
    let Some(building) = known(inspected) else {
        return String::new();
    };
    let shops = workshops(houses.iter().map(|house| {
        let lot = house.resident.workplace;
        (house.resident.name.as_str(), known(lot).map(|_| lot))
    }));
    shops
        .get(&(inspected.region, inspected.slot))
        .map_or_else(String::new, |names| {
            workshop_label(s, building.kind, inspected, names)
        })
}

/// Zero-allocation snapshot of every HUD input, numbers at the precision shown.
/// Only fields whose key moved write their `Text` component.
#[derive(Clone, Copy, PartialEq, Eq)]
struct HudState {
    region: elnath_core::RegionId,
    position: [Shown; 3],
    clock: ClockKey,
    event: EventKey,
    pack_count: usize,
    /// Reed, clay, ore and tea leaf.
    materials: [usize; 4],
    products: [(usize, Option<u8>); 4],
    skills: [u8; 6],
    gather: ItemKind,
    craft: CraftKey,
    order: OrderKey,
    use_key: UseKey,
    boosts: elnath_sim::Boosts,
    gift: GiftView,
    toast: ToastKey,
    prompt: Option<bool>,
    bond: Option<Option<BondKey>>,
    memories: Option<MemoriesKey>,
    profile: Option<(elnath_core::RegionId, elnath_core::NpcId, Option<Goal>)>,
    name: Option<(elnath_core::RegionId, elnath_core::NpcId, Shown)>,
    story: Option<(elnath_core::RegionId, elnath_core::NpcId, Option<Memory>)>,
}

impl HudState {
    fn field_dirty(&self, prev: &Self, field: &Field, feedback_dirty: bool) -> bool {
        match field {
            Field::Region => self.region != prev.region,
            Field::Position => self.position != prev.position,
            Field::Clock => self.clock != prev.clock,
            Field::Event => self.event != prev.event,
            Field::Pack => self.pack_count != prev.pack_count,
            Field::Materials => self.materials != prev.materials,
            Field::Product(kind) => {
                product_slot(*kind).is_none_or(|slot| self.products[slot] != prev.products[slot])
            }
            Field::Level(skill) => {
                let slot = skill_slot(*skill);
                self.skills[slot] != prev.skills[slot]
            }
            Field::Gather => self.gather != prev.gather,
            Field::Craft => self.craft != prev.craft,
            Field::Order => self.order != prev.order,
            Field::Use => self.use_key != prev.use_key,
            Field::Boost => self.boosts != prev.boosts,
            Field::Gift => self.gift != prev.gift,
            Field::Toast => self.toast != prev.toast || feedback_dirty,
            Field::Prompt => self.prompt != prev.prompt,
            Field::Bond => self.bond != prev.bond,
            Field::Memories => self.memories != prev.memories || self.profile != prev.profile,
            Field::Profile => self.profile != prev.profile,
            Field::Name => self.name != prev.name,
            Field::Story => self.story != prev.story,
        }
    }
}

#[derive(Default)]
pub struct HudCache {
    state: Option<HudState>,
    labels: Option<RowLabels>,
    /// Whether the gift row exists.
    gift_row: bool,
    caption: Caption,
    /// Where a filled template is built before it is compared with its row.
    scratch: String,
}

type HudWrap = (
    &'static mut Kinsoku,
    &'static ComputedUiRenderTargetInfo,
    &'static mut TextLayout,
);
type HudFieldQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Ref<'static, Field>,
        &'static mut Text,
        &'static mut Node,
        Option<HudWrap>,
    ),
>;
type HudFieldSet<'w, 's> = (Query<'w, 's, (), Added<Field>>, HudFieldQuery<'w, 's>);

/// The material counts, in the order of `HudState::materials`.
fn materials_label(s: &Speech, counts: [usize; 4]) -> String {
    let [reed, clay, ore, tea] = counts.map(|n| format!("{n:02}"));
    // Four counts only fit the row closed up, so tea joins once held.
    if counts[3] == 0 {
        tr!(s, "materials", reed = reed, clay = clay, ore = ore)
    } else {
        tr!(
            s,
            "materials-tea",
            reed = reed,
            clay = clay,
            ore = ore,
            tea = tea
        )
    }
}

pub fn refresh(
    journal: Option<Res<RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    valley: Res<Valley>,
    (feedback, s): (Res<Feedback>, Res<Speech>),
    (mut controls, studio, mut cache): (
        ResMut<Controls>,
        Option<Res<crate::customizer::Studio>>,
        Local<HudCache>,
    ),
    (added, mut fields): HudFieldSet,
    stage: Stage,
) {
    let (player, pack, skills, material, task, tick, clock, event_key) =
        if let Some(view) = &snapshot {
            let owner = &view.owner;
            let task = owner.task.map(|(t, elapsed)| {
                let total = match t {
                    Task::Gather => owner.work_ticks[0],
                    Task::Craft(_) => owner.work_ticks[1],
                    Task::Barter { .. } => elnath_sim::BARTER_TICKS,
                };
                (t, elapsed, total)
            });
            let others = view
                .poses
                .keys()
                .filter(|w| matches!(w, elnath_net::Who::Actor(slot) if *slot != owner.slot))
                .count();
            (
                view.me,
                &owner.inventory,
                &owner.skills,
                owner.material,
                task,
                view.tick,
                view.clock(),
                EventKey::Online {
                    slot: owner.slot,
                    others,
                    bridge: view.bridge,
                },
            )
        } else {
            let sim = journal.as_ref().unwrap().sim();
            let at = sim.actor(0).unwrap();
            let task = sim
                .task(0)
                .map(|(t, elapsed)| (t, elapsed, sim.task_ticks(0, t).unwrap()));
            (
                at,
                sim.inventory(0).unwrap(),
                sim.skills(0).unwrap(),
                sim.material(at),
                task,
                sim.tick(),
                sim.clock(),
                EventKey::Solo {
                    event: sim.local_event(),
                    shortage: sim.shortage(),
                },
            )
        };
    let local = journal.as_ref().and_then(|j| j.nearest());
    let online_nearest = if local.is_none() {
        snapshot.as_ref().and_then(|v| v.nearest(&valley))
    } else {
        None
    };
    let nearest = local
        .map(|(r, d)| (&r.profile, d, interaction(r)))
        .or_else(|| {
            let (slot, d, action) = online_nearest?;
            Some((&valley.houses[slot].resident, d, action))
        });
    let boosts = match &snapshot {
        Some(v) => v.owner.boosts,
        None => journal.as_ref().unwrap().sim().boosts(0).unwrap(),
    };
    let items = pack.items();
    let mut materials = [0_usize; 4];
    let mut products = [(0_usize, None); 4];
    for item in items {
        match item.kind {
            ItemKind::Reed => materials[0] += 1,
            ItemKind::Clay => materials[1] += 1,
            ItemKind::Ore => materials[2] += 1,
            ItemKind::TeaLeaf => materials[3] += 1,
            kind => {
                if let Some(slot) = product_slot(kind) {
                    products[slot].0 += 1;
                    products[slot].1 = item.provenance.map(|stamp| stamp.quality);
                }
            }
        }
    }
    let skill_levels = [
        skills.level(Skill::Foraging),
        skills.level(Skill::Smithing),
        skills.level(Skill::Pottery),
        skills.level(Skill::Athletics),
        skills.level(Skill::Alchemy),
        skills.level(Skill::Cooking),
    ];
    let craft = match workshop(&valley, player, controls.selection) {
        Some((kind, distance_mm)) if distance_mm <= STATION_HINT_MM => CraftKey::Near(kind),
        Some((kind, distance_mm)) => CraftKey::Far(kind, Shown::tenths(distance_mm as f32 / 1000.)),
        None => CraftKey::None,
    };
    let offer = match &snapshot {
        Some(view) => view.offer(&valley, online_nearest, controls.view_usable()),
        None => journal.as_ref().unwrap().offer(local.map(|(r, _)| r)),
    };
    let newest_dose_kind = newest_dose(pack).map(|slot| items[slot].kind);
    let studio_open = studio.as_ref().is_some_and(|st| st.open);
    let toast = if let Some((t, ticks, total)) = task {
        let percent = (100 * u32::from(ticks) / u32::from(total.max(1))).min(100) as u8;
        ToastKey::Progress {
            task: t,
            material,
            percent,
        }
    } else if tick < feedback.until_tick {
        ToastKey::Message(feedback.generation)
    } else {
        ToastKey::Empty
    };
    let state = HudState {
        region: valley.id,
        position: player.metres().map(Shown::tenths),
        clock: ClockKey {
            minute: (u64::from(clock.second_of_day) * 1440 / DAY_SECONDS) as u16,
            time: clock.time,
            weather: clock.weather,
        },
        event: event_key,
        pack_count: items.len(),
        materials,
        products,
        skills: skill_levels,
        gather: material,
        craft,
        order: OrderKey::new(&offer, [materials[0], materials[1]]),
        use_key: UseKey {
            studio_open,
            dose: newest_dose_kind,
        },
        boosts,
        gift: offer,
        toast,
        prompt: match nearest {
            Some((_, d, action)) if d <= REACH_SQ_MM => {
                Some(matches!(action, RegionIntent::Greet(_)))
            }
            _ => None,
        },
        bond: local.map(|(r, _)| bond_key(&r.routine, clock.day)),
        memories: local.map(|(r, _)| MemoriesKey {
            region: valley.id,
            history: r
                .routine
                .people
                .get(&0)
                .map(|p| (p.greetings, p.favours, p.gifts)),
            firsthand: r.routine.episodes.last().map(|ep| ep.event),
            heard: r
                .routine
                .confidences(0)
                .last()
                .map(|news| (news.teller, news.witness, news.episode.event)),
        }),
        profile: nearest.map(|(npc, _, _)| (valley.id, npc.id, local.map(|(r, _)| r.routine.goal))),
        name: nearest.map(|(npc, d, _)| {
            let metres = Shown::tenths((d as f32).sqrt() / 1000.);
            (valley.id, npc.id, metres)
        }),
        story: nearest.map(|(npc, _, _)| (valley.id, npc.id, npc.memories.last().copied())),
    };

    let cache = &mut *cache;
    // A reply follows its speaker every frame, so this runs before the early
    // return. Work progress and expired messages keep the fixed toast.
    let generation = feedback.generation;
    let away = feedback
        .speaker
        .is_some_and(|(region, _)| region != valley.id);
    let departed = match cache.caption.scope {
        // Returning to the region never restores the anchor.
        Some((g, departed)) if g == generation => departed || away,
        _ => {
            cache.caption.anchor = None;
            away
        }
    };
    cache.caption.scope = Some((generation, departed));
    let speaker = feedback
        .speaker
        .filter(|_| !departed && matches!(state.toast, ToastKey::Message(_)))
        .map(|(_, slot)| slot);
    for (entity, field, _, mut node, wrap) in &mut fields {
        if !matches!(*field, Field::Toast) {
            continue;
        }
        let pinned = speaker.zip(wrap).and_then(|(slot, (kinsoku, target, _))| {
            let scale = target.scale_factor();
            let cols = kinsoku.columns(&s, target).unwrap_or(
                ((TOAST_MAX_WIDTH_PX - 2. * TOAST_PAD_PX.x) / (Fit::char_em('0') * TOAST_FONT_PX))
                    as usize,
            );
            let size = cache.caption.measure(generation, &feedback.message, cols);
            cache
                .caption
                .solve(
                    &stage,
                    &valley.houses,
                    entity,
                    slot,
                    size * scale,
                    CAPTION_GAP_PX * scale,
                )
                .map(|rect| (rect, scale))
        });
        cache.caption.anchor = pinned.map(|(rect, _)| rect);
        pin_toast(
            &mut node,
            pinned.map(|(r, scale)| Rect::from_corners(r.min / scale, r.max / scale)),
        );
    }
    if s.is_changed() {
        cache.labels = None;
    }
    let labels = cache.labels.get_or_insert_with(|| RowLabels::new(&s));
    let force_all = s.is_changed() || valley.is_changed();
    let feedback_dirty = feedback.is_changed() && matches!(state.toast, ToastKey::Message(_));
    // A resize or a new UI scale moves the Japanese line breaks.
    let resized = fields
        .iter()
        .any(|(.., wrap)| wrap.is_some_and(|(k, target, _)| k.cols != k.columns(&s, target)));
    if !force_all
        && !feedback_dirty
        && !resized
        && cache.state.as_ref() == Some(&state)
        && added.is_empty()
    {
        // The row already says this. Only the note of it may have been dropped.
        let shown = (cache.gift_row && !studio_open).then_some(offer);
        controls.bypass_change_detection().show_gift(shown);
        return;
    }
    let prev = cache.state.replace(state);
    let scratch = &mut cache.scratch;
    scratch.reserve(labels.room.saturating_sub(scratch.len()));
    cache.gift_row = false;
    for (_, field, mut text, mut node, wrap) in &mut fields {
        cache.gift_row |= matches!(&*field, Field::Gift);
        let dirty = force_all
            || field.is_added()
            || (resized && wrap.is_some())
            || prev
                .as_ref()
                .is_none_or(|prior| state.field_dirty(prior, &field, feedback_dirty));
        if !dirty {
            continue;
        }
        // These rows change in the middle of play. Copy or fill, never format.
        match &*field {
            Field::Order => {
                labels.put(&mut text, labels.order(state.order));
                continue;
            }
            Field::Gift => {
                labels.put(&mut text, labels.gift(&state.gift));
                continue;
            }
            Field::Position => {
                labels.position(scratch, &state.position);
                labels.put(&mut text, scratch);
                continue;
            }
            Field::Name => {
                match nearest.zip(state.name) {
                    Some(((npc, ..), (.., metres))) => {
                        labels.name(scratch, npc.background, &npc.name, metres);
                        labels.put(&mut text, scratch);
                    }
                    None => labels.put(&mut text, &labels.nobody),
                }
                continue;
            }
            Field::Craft => {
                labels.craft(scratch, state.craft);
                labels.put(&mut text, scratch);
                continue;
            }
            Field::Clock => {
                labels.clock(scratch, state.clock);
                labels.put(&mut text, scratch);
                continue;
            }
            _ => {}
        }
        let value = match (&*field, nearest) {
            (
                Field::Order
                | Field::Gift
                | Field::Position
                | Field::Name
                | Field::Craft
                | Field::Clock,
                _,
            ) => continue,
            (Field::Pack, _) => tr!(
                s,
                "pack",
                count = format!("{:02}", state.pack_count),
                slots = INVENTORY_SLOTS.to_string()
            ),
            (Field::Materials, _) => materials_label(&s, state.materials),
            (Field::Product(kind), _) => {
                let (count, latest) = product_slot(*kind).map_or_else(
                    || {
                        let count = items.iter().filter(|item| item.kind == *kind).count();
                        let latest = items
                            .iter()
                            .rev()
                            .find(|item| item.kind == *kind)
                            .and_then(|item| item.provenance)
                            .map(|stamp| stamp.quality);
                        (count, latest)
                    },
                    |slot| state.products[slot],
                );
                let quality = latest.map_or_else(|| "--".into(), |q| q.to_string());
                tr!(
                    s,
                    "product",
                    item = short_item(&s, *kind),
                    count = format!("{:02}", count),
                    quality = quality
                )
            }
            (Field::Level(skill), _) => skill_label(&s, *skill, state.skills[skill_slot(*skill)]),
            (Field::Gather, _) => tr!(s, "gather", item = s.item(material)),
            (Field::Use, _) if state.use_key.studio_open => s.label("previous-row"),
            (Field::Use, _) => match state.use_key.dose {
                Some(kind) => tr!(s, "use", item = s.item(kind)),
                None => s.label("use-newest"),
            },
            (Field::Boost, _) => tr!(s, "boost", gathers = boosts.gathers, crafts = boosts.crafts),
            (Field::Toast, _) => {
                if let Some((task, ticks, total)) = task {
                    progress(&s, task, material, ticks, total)
                } else if tick < feedback.until_tick {
                    feedback.message.clone()
                } else {
                    String::new()
                }
            }
            (Field::Event, _) => match state.event {
                EventKey::Online {
                    slot,
                    others,
                    bridge,
                } => format!(
                    "{}\n{}",
                    tr!(
                        s,
                        "online",
                        player = u32::from(slot) + 1,
                        count = others.to_string()
                    ),
                    bridge_label(&s, bridge)
                ),
                EventKey::Solo { event, shortage } => event_label(&s, event, shortage),
            },
            (Field::Prompt, Some((_, d, action))) if d <= REACH_SQ_MM => s.label(match action {
                RegionIntent::Greet(_) => "prompt-greet",
                _ => "prompt-help",
            }),
            (Field::Prompt, _) => String::new(),
            (Field::Bond, _) => {
                local.map_or_else(String::new, |(r, _)| standing(&s, &r.routine, clock.day))
            }
            (Field::Memories, _) => {
                let mut block = nearest.map_or_else(String::new, |(npc, _, _)| {
                    shared_workshop(&s, &valley.houses, npc.workplace)
                });
                let remembered = local.map_or_else(String::new, |(r, _)| {
                    memories(&s, &r.routine, journal.as_ref().unwrap().sim().residents())
                });
                if !block.is_empty() && !remembered.is_empty() {
                    block.push('\n');
                }
                block.push_str(&remembered);
                block
            }
            (Field::Profile, Some((npc, _, _))) => {
                let goal = local.map(|(r, _)| {
                    s.label(match r.routine.goal {
                        Goal::Work => "work",
                        Goal::Gather => "collect",
                        Goal::Socialize => "socialize",
                        Goal::Explore => "explore",
                        Goal::Rest => "rest",
                    })
                });
                tr!(
                    s,
                    if goal.is_some() {
                        "activity"
                    } else {
                        "profile"
                    },
                    goal = goal.unwrap_or_default(),
                    primary = trait_label(&s, npc.personality),
                    secondary = trait_label(&s, npc.secondary_trait)
                )
            }
            (Field::Profile, None) => String::new(),
            (Field::Region, _) => tr!(
                s,
                "region",
                x = valley.id.x.to_string(),
                z = valley.id.z.to_string(),
                seed = valley.id.seed.to_string()
            ),
            (Field::Story, Some((npc, _, _))) => {
                let goal = s.label(match npc.motivation {
                    Motivation::FeedNeighbours => "feed",
                    Motivation::TeachAnApprentice => "teach",
                    Motivation::RestoreCrossing => "restore",
                    Motivation::KeepCrossingSafe => "protect",
                });
                let memory = match npc.memories.last() {
                    Some(Memory::Settled(lot)) => tr!(s, "settled", lot = u16::from(lot.slot) + 1),
                    Some(Memory::WitnessedDelivery(receipt)) => {
                        tr!(s, "saw-delivery", tick = receipt.tick.to_string())
                    }
                    None => s.label("no-memory"),
                };
                format!("{goal}\n{}\n{memory}", s.literal(&npc.daily_drive))
            }
            (Field::Story, None) => s.label("approach"),
        };
        if matches!(&*field, Field::Toast | Field::Event | Field::Memories) {
            let display = if value.is_empty() {
                Display::None
            } else {
                Display::Flex
            };
            if node.display != display {
                node.display = display;
            }
        }
        let value = match wrap {
            Some((mut kinsoku, target, mut layout)) => kinsoku.lay(value, &s, target, &mut layout),
            None => value,
        };
        if text.0 != value {
            text.0 = value;
        }
    }
    let shown = (cache.gift_row && !studio_open).then_some(offer);
    controls.bypass_change_detection().show_gift(shown);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use elnath_sim::{Episode, HeardFrom, Simulation};

    #[test]
    fn market_labels_keep_one_slot_marker_and_name_the_buyer() {
        let maker = Maker::Resident(elnath_core::LotId {
            region: REGION,
            slot: 2,
        });
        assert_eq!(maker_label(&Speech::default(), Maker::Actor(0)), "#0");
        assert_eq!(
            maker_label(&Speech::default(), maker),
            format!("resident ({}, {}) #2", REGION.x, REGION.z)
        );
        let mut routine = Routine::default();
        let clock = WorldClock::at_second(REGION.seed, 0);
        routine.episodes.push(Episode {
            day: clock.day,
            time: clock.time,
            weather: clock.weather,
            event: Event::SoldAtMarket {
                buyer: 0,
                item: Item::crafted(ItemKind::Pot, maker, 60, 0, 1),
                payment: ItemKind::Reed,
            },
        });
        assert!(memories(&Speech::default(), &routine, &[]).contains("Sold a Pot to you"));
    }

    #[test]
    fn material_counts_name_tea_only_once_some_is_held() {
        for (tag, tea) in [("en-US", "Tea 02"), ("ja-JP", "Cha 02")] {
            let s = Speech::new(tag);
            let without = materials_label(&s, [1, 0, 16, 0]);
            let with = materials_label(&s, [1, 0, 16, 2]);
            for label in [&without, &with] {
                for (kind, count) in [
                    (ItemKind::Reed, "01"),
                    (ItemKind::Clay, "00"),
                    (ItemKind::Ore, "16"),
                ] {
                    let expected = format!("{} {count}", s.item(kind));
                    assert!(label.contains(&expected), "{label}");
                }
            }
            assert!(with.ends_with(tea), "{with}");
            assert!(!without.contains(&tea[..3]), "{without}");
        }
    }

    #[test]
    fn both_huds_format_all_events_skills_standing_and_progress() {
        let item = Item {
            kind: ItemKind::Pot,
            provenance: None,
            purity: 0,
            craft_stamp: None,
        };
        for tag in ["en-US", "ja-JP"] {
            let s = Speech::new(tag);
            for event in [
                Event::MetPlayer(0),
                Event::HelpedByPlayer(1),
                Event::Befriended(usize::MAX),
                Event::ShelteredFromStorm,
                Event::GatheredAtPlaza,
                Event::ReceivedGift { from: 1, item },
                Event::FilledCommission { from: 0, item },
                Event::RelievedShortage,
                Event::RelievedByPlayer(0),
                Event::AskedForSpace(1),
                Event::SoldAtMarket {
                    buyer: 0,
                    item,
                    payment: ItemKind::Reed,
                },
            ] {
                assert!(!describe(&s, &[], event).is_empty());
            }
            for skill in [
                Skill::Foraging,
                Skill::Smithing,
                Skill::Pottery,
                Skill::Athletics,
                Skill::Alchemy,
                Skill::Cooking,
            ] {
                assert!(skill_label(&s, skill, 5).ends_with("05"));
            }
            for time in [
                TimeOfDay::Dawn,
                TimeOfDay::Morning,
                TimeOfDay::Midday,
                TimeOfDay::Dusk,
                TimeOfDay::Night,
            ] {
                for weather in [
                    Weather::Clear,
                    Weather::Breeze,
                    Weather::Rain,
                    Weather::Storm,
                ] {
                    let clock = WorldClock {
                        time,
                        weather,
                        ..WorldClock::at(0, 0)
                    };
                    assert!(clock_label(&s, clock).starts_with("00:00"));
                }
            }
            for event in [LocalEvent::SupplyShortage, LocalEvent::DuskGathering] {
                assert!(!event_label(&s, Some(event), 1).is_empty());
            }
            let mut routine = Routine::default();
            assert_eq!(standing(&s, &routine, 0), s.label("unmet"));
            let person = routine.people.entry(0).or_default();
            person.boundaries.space_until = 1;
            assert!(standing(&s, &routine, 0).ends_with(&s.label("newcomer")));
            routine.people.entry(0).or_default().greetings = 1;
            assert!(standing(&s, &routine, 0).contains(&s.label("space")));
            assert!(standing(&s, &routine, 1).contains(&s.label("open")));
            assert!(progress(&s, Task::Gather, ItemKind::Reed, u16::MAX, 0).ends_with("100%"));
            let barter = Task::Barter {
                payment: [0, 1],
                wanted: ItemKind::Pot,
            };
            assert!(progress(&s, barter, ItemKind::Clay, 2, 8).contains(&s.item(ItemKind::Pot)));
            for kind in ItemKind::RECIPES {
                assert!(progress(&s, Task::Craft(kind), ItemKind::Clay, 2, 8).ends_with("25%"));
            }
            let mut feedback = Feedback::default();
            feedback.product(u64::MAX, &item, &s);
            assert!(feedback.message.contains(&s.item(item.kind)));
            for (level, streak) in [(0, 0), (3, 3), (5, 5)] {
                let stamp = elnath_core::CraftedProvenance {
                    maker_id: Maker::Actor(usize::MAX),
                    tick_crafted: u64::MAX,
                    quality: 100,
                    skill_level: level,
                    streak,
                };
                let craft = Item {
                    provenance: Some(stamp),
                    ..item
                };
                feedback.product(0, &craft, &s);
                assert!(feedback.message.contains(&u64::MAX.to_string()));
                assert!(
                    describe(
                        &s,
                        &[],
                        Event::FilledCommission {
                            from: 0,
                            item: craft
                        }
                    )
                    .contains("Q100")
                );
            }
        }
    }

    #[test]
    fn badge_tracks_shortage_gathering_and_quiet() {
        assert_eq!(
            event_label(&Speech::default(), Some(LocalEvent::SupplyShortage), 17),
            "!  SUPPLY SHORTAGE   //   17 needed"
        );
        assert_eq!(
            event_label(&Speech::default(), Some(LocalEvent::DuskGathering), 0),
            "DUSK GATHERING   //   Plaza"
        );
        assert!(event_label(&Speech::default(), None, 0).is_empty());
    }

    #[test]
    fn only_latest_shared_news_names_both_teller_and_witness() {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let sim = Simulation::new(&bundle, 1).unwrap();
        let residents = sim.residents();
        let mut routine = Routine::default();
        let clock = sim.clock();
        let episode = Episode {
            day: clock.day,
            time: clock.time,
            weather: clock.weather,
            event: Event::ShelteredFromStorm,
        };
        let news = HeardFrom {
            teller: 1,
            witness: 2,
            heard: 60,
            hops: 2,
            episode,
        };
        routine.heard.push(news);
        routine.heard.push(HeardFrom {
            heard: 120,
            episode: Episode {
                event: Event::RelievedShortage,
                ..episode
            },
            ..news
        });
        routine.people.entry(1).or_default().boundaries.confides = true;
        assert!(memories(&Speech::default(), &routine, residents).is_empty());
        let player = routine.people.entry(0).or_default();
        player.trust = elnath_sim::CONFIDE_TRUST;
        player.boundaries.confides = true;
        routine.episodes.push(Episode {
            event: Event::MetPlayer(0),
            ..episode
        });
        let text = memories(&Speech::default(), &routine, residents);
        assert!(text.contains("Firsthand   /   Met you"));
        assert!(text.contains(&format!("Heard from {}", residents[1].profile.name)));
        assert!(text.contains(&format!(
            "{}   /   Brought in supplies",
            residents[2].profile.name
        )));
        assert!(!text.contains("storm"));
    }

    #[test]
    fn space_ends_on_the_first_allowed_day() {
        let mut routine = Routine::default();
        let person = routine.people.entry(0).or_default();
        person.reputation = 1;
        assert_eq!(
            standing(&Speech::default(), &routine, 3),
            "Trust 0 / Reputation +1 / Unmet"
        );
        let person = routine.people.get_mut(&0).unwrap();
        person.greetings = 1;
        person.boundaries.space_until = 4;
        assert!(standing(&Speech::default(), &routine, 3).contains("Needs space"));
        assert!(standing(&Speech::default(), &routine, 4).contains("Open to talk"));
    }

    #[test]
    fn standing_and_bond_key_reflect_lazy_trust_decay() {
        let mut routine = Routine::default();
        let person = routine.people.entry(0).or_default();
        person.greetings = 1;
        person.trust = 6;
        person.last_seen = 0;

        let s = Speech::default();
        assert_eq!(
            standing(&s, &routine, 0),
            "Trust 6 / Reputation +0 / Open to talk"
        );
        assert_eq!(
            standing(&s, &routine, 2),
            "Trust 4 / Reputation +0 / Open to talk"
        );
        assert_eq!(
            standing(&s, &routine, 10),
            "Trust 2 / Reputation +0 / Open to talk"
        );

        let day0 = bond_key(&routine, 0).unwrap();
        let day2 = bond_key(&routine, 2).unwrap();
        let day10 = bond_key(&routine, 10).unwrap();
        assert_eq!(day0.trust, 6);
        assert_eq!(day2.trust, 4);
        assert_eq!(day10.trust, 2);
        assert!(day0 != day2);
        assert!(day2 != day10);
    }

    #[test]
    fn clock_uses_region_weather_and_wraps_at_midnight() {
        let clock = WorldClock::at_second(REGION.seed, DAY_SECONDS);
        assert_eq!(
            clock_label(&Speech::default(), clock),
            format!("00:00  Dawn / {:?}", clock.weather)
        );
    }

    /// Bevy's real UI and text layout at the desktop window size, with no
    /// window or renderer.
    pub(crate) fn layout(speech: Speech) -> App {
        use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            AssetPlugin::default(),
            bevy::time::TimePlugin,
            bevy::input::InputPlugin,
            bevy::a11y::AccessibilityPlugin,
            TransformPlugin,
            WindowPlugin {
                primary_window: None,
                exit_condition: bevy::window::ExitCondition::DontExit,
                ..default()
            },
            bevy::text::TextPlugin,
            bevy::picking::DefaultPickingPlugins,
            bevy::camera::visibility::VisibilityPlugin,
            bevy::ui::UiPlugin,
        ))
        .init_asset::<Image>()
        .init_asset::<TextureAtlasLayout>()
        .init_asset::<Mesh>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_resource::<crate::sound::Mix>()
        .init_resource::<crate::customizer::Studio>()
        .init_resource::<crate::framing::Framing>()
        .insert_resource(speech)
        .add_systems(Startup, (spawn, crate::customizer::spawn))
        .add_systems(
            Update,
            (
                fit,
                (crate::customizer::edit, crate::framing::choose).chain(),
            ),
        );
        app.world_mut().spawn((
            Camera2d,
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(1280, 720),
                        scale_factor: 1.,
                    }),
                    ..default()
                },
                ..default()
            },
        ));
        app.finish();
        app.cleanup();
        app.update();
        app
    }

    /// The longest text the generated world can put in this field.
    fn widest(s: &Speech, field: &Field) -> String {
        let traits = [
            Personality::Patient,
            Personality::Curious,
            Personality::Cautious,
            Personality::Sociable,
        ];
        let options: Vec<String> = match field {
            Field::Pack => vec![tr!(s, "pack", count = "16", slots = "16")],
            Field::Materials => vec![
                tr!(s, "materials", reed = "16", clay = "16", ore = "16"),
                tr!(
                    s,
                    "materials-tea",
                    reed = "16",
                    clay = "16",
                    ore = "16",
                    tea = "16"
                ),
            ],
            Field::Product(kind) => {
                let item = match kind {
                    ItemKind::HerbalTonic => s.label("short-tonic"),
                    ItemKind::WayfarerRation => s.label("short-ration"),
                    _ => s.item(*kind),
                };
                vec![tr!(
                    s,
                    "product",
                    item = item,
                    count = "16",
                    quality = "100"
                )]
            }
            Field::Level(skill) => vec![skill_label(s, *skill, 5)],
            Field::Gather => [ItemKind::Reed, ItemKind::Clay, ItemKind::Ore]
                .map(|kind| tr!(s, "gather", item = s.item(kind)))
                .into(),
            Field::Craft => ItemKind::RECIPES
                .into_iter()
                .flat_map(|kind| {
                    let recipe = kind.recipe().unwrap();
                    let [a, b] = recipe.inputs.map(|kind| s.item(kind));
                    let station = s.label(match recipe.station {
                        BuildingKind::Cottage => "cottage",
                        BuildingKind::Forge => "forge",
                    });
                    let item = s.item(kind);
                    [
                        tr!(s, "craft", item = item.clone(), a = a, b = b),
                        tr!(
                            s,
                            "craft-far",
                            item = item,
                            station = station,
                            distance = "63.9"
                        ),
                    ]
                })
                .chain([s.label("reason-find")])
                .collect(),
            Field::Gift => {
                let labels = RowLabels::new(s);
                (labels.gifts.into_iter().map(|(_, label)| label))
                    .chain([labels.no_gift])
                    .collect()
            }
            Field::Use => [ItemKind::HerbalTonic, ItemKind::WayfarerRation]
                .map(|kind| tr!(s, "use", item = s.item(kind)))
                .into_iter()
                .chain([s.label("use-newest"), s.label("previous-row")])
                .collect(),
            Field::Boost => vec![tr!(s, "boost", gathers = 3, crafts = 3)],
            Field::Order => (RowLabels::new(s).orders.into_iter())
                .map(|(_, label)| label)
                .collect(),
            Field::Region => vec![tr!(
                s,
                "region",
                x = "-128",
                z = "-128",
                seed = u64::MAX.to_string()
            )],
            Field::Position => vec![tr!(s, "position", x = "63.9", y = "-12.9", z = "63.9")],
            Field::Clock => {
                let mut all = vec![];
                for time in [
                    TimeOfDay::Dawn,
                    TimeOfDay::Morning,
                    TimeOfDay::Midday,
                    TimeOfDay::Dusk,
                    TimeOfDay::Night,
                ] {
                    for weather in [
                        Weather::Clear,
                        Weather::Breeze,
                        Weather::Rain,
                        Weather::Storm,
                    ] {
                        all.push(clock_label(
                            s,
                            WorldClock {
                                time,
                                weather,
                                ..WorldClock::at(0, 0)
                            },
                        ));
                    }
                }
                all
            }
            Field::Event => vec![
                event_label(s, Some(LocalEvent::SupplyShortage), 17),
                event_label(s, Some(LocalEvent::DuskGathering), 0),
            ],
            Field::Prompt => ["prompt-greet", "prompt-help"]
                .map(|key| s.label(key))
                .into(),
            Field::Name => ["farmer", "smith", "potter"]
                .iter()
                .map(|job| {
                    tr!(
                        s,
                        "name",
                        name = "Kaede Kawase",
                        job = s.label(job),
                        distance = "7.9"
                    )
                })
                .collect(),
            Field::Profile => {
                let mut all = vec![];
                for goal in ["work", "collect", "socialize", "explore", "rest"] {
                    for a in traits {
                        for b in traits.into_iter().filter(|&b| b != a) {
                            all.push(tr!(
                                s,
                                "activity",
                                goal = s.label(goal),
                                primary = trait_label(s, a),
                                secondary = trait_label(s, b)
                            ));
                        }
                    }
                }
                all
            }
            Field::Bond => {
                let mut routine = Routine::default();
                let unmet = standing(s, &routine, 0);
                let person = routine.people.entry(0).or_default();
                person.trust = 100;
                person.reputation = -20;
                person.greetings = 1;
                person.boundaries.space_until = 1;
                vec![unmet, standing(s, &routine, 0), standing(s, &routine, 1)]
            }
            Field::Story => {
                let longest =
                    |lines: Vec<String>| lines.into_iter().max_by_key(String::len).unwrap();
                let goal = longest(
                    ["feed", "teach", "restore", "protect"]
                        .map(|k| s.label(k))
                        .into(),
                );
                let drive = longest(
                    [
                        "rim", "tools", "edge", "bell", "kiln", "crucible", "grain", "beans",
                        "fruit",
                    ]
                    .map(|k| s.label(&format!("drive-{k}")))
                    .into(),
                );
                let memory = longest(vec![
                    tr!(s, "settled", lot = 16),
                    tr!(s, "saw-delivery", tick = "99999999"),
                    s.label("no-memory"),
                ]);
                vec![format!("{goal}\n{drive}\n{memory}")]
            }
            Field::Memories | Field::Toast => vec![s.label("approach")],
        };
        options
            .into_iter()
            .max_by_key(|text| text.chars().count())
            .unwrap()
    }

    /// Every text under a plate or panel: parent, rectangle and content.
    pub(crate) fn placed(app: &mut App) -> Vec<(Entity, Rect, f32, String)> {
        for _ in 0..3 {
            app.update();
        }
        let world = app.world_mut();
        let mut texts = world.query::<(
            &ChildOf,
            &Text,
            &ComputedNode,
            &bevy::ui::UiGlobalTransform,
            &bevy::text::TextLayoutInfo,
        )>();
        texts
            .iter(world)
            .filter(|(_, text, ..)| !text.0.is_empty())
            .map(|(parent, text, node, at, glyphs)| {
                let inner = node.content_box();
                let min = at.translation + inner.min;
                let plate = world.get::<ComputedNode>(parent.parent()).unwrap();
                let centre = world
                    .get::<bevy::ui::UiGlobalTransform>(parent.parent())
                    .unwrap()
                    .translation;
                (
                    parent.parent(),
                    Rect::from_corners(min, min + glyphs.size),
                    centre.x + plate.size.x / 2.,
                    text.0.clone(),
                )
            })
            .collect()
    }

    /// Fill every HUD field with its longest text.
    pub(crate) fn crowd(app: &mut App) {
        let audio = {
            let s = app.world().resource::<Speech>();
            [s.label("audio-on"), s.label("audio-off")]
                .into_iter()
                .max_by_key(String::len)
                .unwrap()
        };
        let style = {
            use crate::silk::RenderStyleMode::*;
            let s = app.world().resource::<Speech>();
            [Hybrid, Endfield, Zzz]
                .map(|mode| mode.label(s))
                .into_iter()
                .max_by_key(String::len)
                .unwrap()
        };
        let motion = {
            let s = app.world().resource::<Speech>();
            [false, true]
                .map(|on| s.label(crate::framing::motion_message(on)))
                .into_iter()
                .max_by_key(String::len)
                .unwrap()
        };
        app.world_mut().resource_scope(|world, s: Mut<Speech>| {
            for (field, mut text) in world.query::<(&Field, &mut Text)>().iter_mut(world) {
                text.0 = widest(&s, field);
            }
            for mut text in world
                .query_filtered::<&mut Text, With<crate::sound::AudioLabel>>()
                .iter_mut(world)
            {
                text.0.clone_from(&audio);
            }
            for mut text in world
                .query_filtered::<&mut Text, With<crate::silk::StyleLabel>>()
                .iter_mut(world)
            {
                text.0.clone_from(&style);
            }
            for mut text in world
                .query_filtered::<&mut Text, With<crate::framing::MotionLabel>>()
                .iter_mut(world)
            {
                text.0.clone_from(&motion);
            }
        });
    }

    #[test]
    fn the_open_help_card_stays_clear_of_a_crowded_hud() {
        use crate::help::Card;
        for (tag, connected, more) in ["en-US", "ja-JP"]
            .into_iter()
            .flat_map(|tag| [(tag, false), (tag, true)])
            .flat_map(|(tag, connected)| [(tag, connected, false), (tag, connected, true)])
        {
            let mut app = layout(Speech::new(tag));
            crowd(&mut app);
            app.world_mut().resource_scope(|world, s: Mut<Speech>| {
                crate::help::spawn(&mut world.commands(), &s, connected, more);
                world.flush();
            });
            let texts = placed(&mut app);
            let world = app.world_mut();
            let card = world
                .query_filtered::<Entity, With<Card>>()
                .single(world)
                .unwrap();
            let boxes: Vec<_> = world
                .query::<(
                    Entity,
                    Option<&ChildOf>,
                    &ComputedNode,
                    &bevy::ui::UiGlobalTransform,
                    &InheritedVisibility,
                )>()
                .iter(world)
                .map(|(id, parent, node, at, shown)| {
                    let own = id == card || parent.is_some_and(|parent| parent.parent() == card);
                    let area = Rect::from_center_size(at.translation, node.size);
                    (id, own, area, shown.get())
                })
                .collect();
            let area = boxes.iter().find(|part| part.0 == card).unwrap().2;
            assert_eq!(area.min.y, 20.);
            // The practice readout starts at BOARD_TOP_720_PX and the toast below it.
            assert!(
                area.max.y < crate::practice::BOARD_TOP_720_PX,
                "{tag} {area:?}"
            );
            for (id, own, other, shown) in &boxes {
                let shared = area.intersect(*other);
                assert!(
                    *own || !shown || shared.is_empty(),
                    "{tag} {id} {other:?} is under {area:?}"
                );
            }
            let rows: Vec<_> = texts.iter().filter(|text| text.0 == card).collect();
            let expected = match (more, connected) {
                (true, _) => 34,
                (false, true) => 41,
                (false, false) => 48,
            };
            assert_eq!(rows.len(), expected);
            for (i, (_, row, edge, text)) in rows.iter().enumerate() {
                assert!(row.max.x < *edge && row.max.y < area.max.y, "{tag} {text}");
                for (_, beside, _, neighbour) in &rows[i + 1..] {
                    let shared = row.intersect(*beside);
                    assert!(
                        shared.width() <= 1. || shared.height() <= 1.,
                        "{tag} {text:?} covers {neighbour:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_photo_strip_and_motion_label_fit_at_full_size() {
        for tag in ["en-US", "ja-JP"] {
            let speech = Speech::new(tag);
            for reduced in [false, true] {
                let motion = speech.label(crate::framing::motion_message(reduced));
                let label = Fit {
                    size: 15.,
                    width: 222.,
                };
                assert_eq!(label.font_size(&motion), 15., "{tag} {motion}");
                let strip = tr!(speech, "photo-controls", motion = motion);
                let fit = Fit {
                    size: 14.,
                    width: Guidance::PHOTO_WIDTH_PX,
                };
                assert_eq!(fit.font_size(&strip), 14., "{tag} {strip}");
            }
        }
        // The strip starts at 412 px with 10 px of padding on each side.
        const { assert!(412. + 20. + Guidance::PHOTO_WIDTH_PX < 1280.) };
    }

    #[test]
    fn longest_labels_stay_clear_of_their_neighbours() {
        let mut faults = vec![];
        for tag in ["en-US", "ja-JP"] {
            let mut app = layout(Speech::new(tag));
            app.world_mut()
                .resource_mut::<crate::customizer::Studio>()
                .open = true;
            crowd(&mut app);
            let texts = placed(&mut app);
            assert!(texts.len() > 40, "{tag} laid out {}", texts.len());
            for (i, (plate, area, edge, text)) in texts.iter().enumerate() {
                assert!(area.width() > 1. && area.height() > 1., "{tag} {text}");
                // The event badge is wider than its clock plate by design.
                if area.max.x > *edge && !text.contains("//") {
                    faults.push(format!("{tag} {text:?} leaves its plate"));
                }
                for (other, beside, _, neighbour) in &texts[i + 1..] {
                    let shared = area.intersect(*beside);
                    if other == plate && shared.width() > 1. && shared.height() > 1. {
                        faults.push(format!("{tag} {text:?} covers {neighbour:?}"));
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{}", faults.join("\n"));
    }

    #[test]
    fn a_real_pointer_clicks_every_view_button_in_the_customizer() {
        use crate::framing::{FramingButton, View, ViewButton};
        use bevy::camera::{NormalizedRenderTarget, RenderTarget};
        use bevy::input::{
            ButtonState,
            keyboard::{Key, KeyboardInput},
        };
        use bevy::picking::pointer::{Location, PointerAction, PointerId, PointerInput};
        let mut app = layout(Speech::new("ja-JP"));
        // There is no window, so the pointer and the camera share an image.
        let target = RenderTarget::Image(Handle::<Image>::default().into());
        let world = app.world_mut();
        let camera = world
            .query_filtered::<Entity, With<Camera>>()
            .single(world)
            .unwrap();
        world
            .entity_mut(camera)
            .insert((target.clone(), bevy::ui::IsDefaultUiCamera));
        let target: NormalizedRenderTarget = target.normalize(None).unwrap();
        let click = |app: &mut App, view: Option<View>, button: PointerButton| {
            app.update();
            let world = app.world_mut();
            let at = world
                .query_filtered::<(Option<&ViewButton>, &bevy::ui::UiGlobalTransform), With<FramingButton>>()
                .iter(world)
                .find(|(button, _)| button.map(|b| b.0) == view)
                .unwrap()
                .1
                .translation;
            for action in [
                PointerAction::Move { delta: Vec2::ONE },
                PointerAction::Press(button),
                PointerAction::Release(button),
            ] {
                let location = Location {
                    target: target.clone(),
                    position: at,
                };
                app.world_mut().write_message(PointerInput::new(
                    PointerId::Mouse,
                    location,
                    action,
                ));
                app.update();
            }
            app.world().resource::<crate::framing::Framing>().view()
        };
        let toggle = |app: &mut App| {
            for state in [ButtonState::Pressed, ButtonState::Released] {
                app.world_mut().write_message(KeyboardInput {
                    key_code: KeyCode::KeyK,
                    logical_key: Key::Character("k".into()),
                    state,
                    text: None,
                    repeat: false,
                    window: Entity::PLACEHOLDER,
                });
            }
            app.update();
        };
        // The hidden panel takes no clicks.
        assert_eq!(
            click(&mut app, Some(View::Back), PointerButton::Primary),
            View::Full
        );
        toggle(&mut app);
        for view in [View::Back, View::Face, View::Bust, View::Full] {
            assert_eq!(click(&mut app, Some(view), PointerButton::Primary), view);
            app.update();
            let world = app.world_mut();
            for (button, plate) in world.query::<(&ViewButton, &BackgroundColor)>().iter(world) {
                assert_eq!(plate.0 == LIME, button.0 == view, "{view:?}");
            }
        }
        assert_eq!(
            click(&mut app, Some(View::Back), PointerButton::Secondary),
            View::Full
        );
        // The 120mm button toggles the lens while keeping Face selected.
        for active in [true, false] {
            assert_eq!(click(&mut app, None, PointerButton::Primary), View::Face);
            app.update();
            let world = app.world_mut();
            let plate = world
                .query_filtered::<&BackgroundColor, (With<FramingButton>, Without<ViewButton>)>()
                .single(world)
                .unwrap();
            assert_eq!(plate.0 == LIME, active);
        }
    }

    #[test]
    fn rows_shrink_by_character_and_keep_a_floor() {
        let row = Fit {
            size: 15.,
            width: 278.,
        };
        assert_eq!(row.font_size(""), 15.);
        assert_eq!(row.font_size("Reed 16   Clay 16   Ore 16"), 15.);
        assert_eq!(row.font_size("Ashi 16   Nendo 16   Kouseki 16"), 14.5);
        // Eighteen characters, but 54 bytes.
        assert_eq!(row.font_size(&"\u{8449}".repeat(18)), 15.);
        assert_eq!(row.font_size(&"\u{8449}".repeat(20)), 13.5);
        assert_eq!(row.font_size(&"x".repeat(10_000)), Fit::SMALLEST);
    }

    #[test]
    fn multibyte_and_unbroken_toasts_wrap_inside_the_badge() {
        let mut app = layout(Speech::new("ja-JP"));
        for message in [
            "素材が足りません。葦と粘土を集めてから、もう一度小屋の前で作ってください。".repeat(3),
            "ざいりょうがたりない".repeat(12),
            "x".repeat(200),
            "é🔨".repeat(60),
        ] {
            let mut feedback = Feedback::default();
            feedback.show(0, message.as_str());
            let world = app.world_mut();
            for (field, mut text) in world.query::<(&Field, &mut Text)>().iter_mut(world) {
                if matches!(field, Field::Toast) {
                    text.0.clone_from(&feedback.message);
                }
            }
            for _ in 0..3 {
                app.update();
            }
            let world = app.world_mut();
            let (_, text, node, glyphs) = world
                .query::<(&Field, &Text, &ComputedNode, &bevy::text::TextLayoutInfo)>()
                .iter(world)
                .find(|(field, ..)| matches!(field, Field::Toast))
                .unwrap();
            assert_eq!(text.0, message);
            assert!(node.size.x <= 442.5, "{} px badge", node.size.x);
            assert!(
                glyphs.size.x <= node.content_box().width() + 1.,
                "{message}: {} px of text",
                glyphs.size.x
            );
            assert!(glyphs.size.y > 30., "{message} stayed on one line");
        }
    }

    /// [`layout`] with the live [`refresh`] running over a solo world.
    fn live_layout(locale: &str, journal: RegionJournal) -> App {
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let mut app = layout(Speech::new(locale));
        app.insert_resource(Valley::new(&bundle.region))
            .insert_resource(journal)
            .init_resource::<Feedback>()
            .init_resource::<Controls>()
            .add_systems(Update, refresh.before(fit));
        app.update();
        app
    }

    fn solo() -> RegionJournal {
        RegionJournal::new(
            elnath_sim::Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap(),
        )
    }

    /// The shown text, its line breaking, its size and the room it has.
    fn block(app: &mut App, toast: bool) -> (String, LineBreak, Vec2, Vec2) {
        for _ in 0..3 {
            app.update();
        }
        let world = app.world_mut();
        world
            .query::<(
                &Field,
                &Text,
                &TextLayout,
                &bevy::text::TextLayoutInfo,
                &ComputedNode,
            )>()
            .iter(world)
            .find(|(field, ..)| match field {
                Field::Toast => toast,
                Field::Memories => !toast,
                _ => false,
            })
            .map(|(_, text, layout, glyphs, node)| {
                let room = node.content_box().size();
                (text.0.clone(), layout.linebreak, glyphs.size, room)
            })
            .unwrap()
    }

    fn resize(app: &mut App, width: u32) {
        let world = app.world_mut();
        let mut cameras = world.query::<&mut Camera>();
        let mut camera = cameras.single_mut(world).unwrap();
        let target = camera.computed.target_info.as_mut().unwrap();
        target.physical_size.x = width;
    }

    #[test]
    fn ja_toast_never_starts_a_line_with_closing_punctuation() {
        use crate::dialogue::{is_line_end_prohibited, is_line_start_prohibited, line_cols};
        let mut app = live_layout("ja-JP", solo());
        // One phrase per offset puts each mark at every column in turn.
        for pad in 0..24 {
            for phrase in [
                "素材が足りません。葦と粘土を「小屋」の前で集めてください！",
                "ちょっと待って、ラーメンは（まだ）です…。",
                "Hinshitsu 58 ijou no ken o tanomeru? Arigatou!",
            ] {
                let message = format!("{}{}", "あ".repeat(pad), phrase.repeat(3));
                app.world_mut()
                    .resource_mut::<Feedback>()
                    .show(0, &*message);
                app.update();
                let world = app.world_mut();
                let (_, text, layout) = world
                    .query::<(&Field, &Text, &TextLayout)>()
                    .iter(world)
                    .find(|(field, ..)| matches!(field, Field::Toast))
                    .unwrap();
                assert_eq!(layout.linebreak, LineBreak::NoWrap);
                let lines: Vec<_> = text.0.lines().collect();
                assert!(lines.len() > 1, "{text:?}");
                for line in &lines {
                    assert!(line_cols(line) <= 46, "{line}");
                    assert!(!line.starts_with(is_line_start_prohibited), "{line}");
                    assert!(!line.ends_with(is_line_end_prohibited), "{line}");
                }
                // Breaks replace spaces and drop nothing else.
                let bare = |text: &str| text.split_whitespace().collect::<String>();
                assert_eq!(bare(&text.0), bare(&message));
            }
        }
        // Real glyphs stay in the badge, and in a window narrower than it.
        for (scale, width) in [(1., 1280), (1., 760), (1.5, 1280), (2., 1280)] {
            app.world_mut().resource_mut::<UiScale>().0 = scale;
            resize(&mut app, width);
            for message in [
                "素材が足りません。もう一度、小屋の前で作ってください。".repeat(3),
                "Hinshitsu 58 ijou no ken o tanomeru? ".repeat(4),
                "x".repeat(200),
                "é🔨".repeat(60),
            ] {
                app.world_mut()
                    .resource_mut::<Feedback>()
                    .show(0, &*message);
                let (text, linebreak, size, room) = block(&mut app, true);
                assert_eq!(linebreak, LineBreak::NoWrap);
                assert!(text.contains('\n'), "{text}");
                assert!(size.x <= room.x + 1., "x{scale} {width}: {size} in {room}");
                let edge = (TOAST_LEFT_PX + TOAST_PAD_PX.x) * scale + size.x;
                assert!(edge <= width as f32, "x{scale} {width}: {edge} px");
            }
        }
    }

    #[test]
    fn english_toast_text_is_unchanged() {
        let mut app = live_layout("en-US", solo());
        for message in [
            "Thanks! Could you bring me some clay of quality 58 or better? ".repeat(3),
            "素材が足りません。葦と粘土を集めてください。".repeat(3),
            "x".repeat(200),
            "Two\nlines".into(),
        ] {
            app.world_mut()
                .resource_mut::<Feedback>()
                .show(0, &*message);
            let (text, linebreak, size, room) = block(&mut app, true);
            assert_eq!(text, message);
            assert_eq!(linebreak, LineBreak::WordOrCharacter);
            assert!(size.x <= room.x + 1. && size.y > 30., "{size} in {room}");
        }
        // The rule follows the locale both ways while the toast is up.
        let message = "Ryoute de motsu shina wa kaban ni hairanai node chuui.";
        app.world_mut().resource_mut::<Feedback>().show(0, message);
        for (locale, linebreak) in [
            ("en-US", LineBreak::WordOrCharacter),
            ("ja-JP", LineBreak::NoWrap),
            ("en-US", LineBreak::WordOrCharacter),
        ] {
            app.insert_resource(Speech::new(locale));
            let shown = block(&mut app, true);
            assert_eq!(shown.1, linebreak, "{locale}");
            assert_eq!(shown.0 == message, locale == "en-US", "{locale}");
        }
    }

    #[test]
    fn wrapped_memories_fit_their_panel_at_every_ui_scale() {
        use crate::live::{REACH_SQ_MM, tests as live};
        // Meet the plaza visitor, then show that world in a real layout.
        let mut played = live::client_in("ja-JP");
        for _ in 0..120 {
            let journal = played.world().resource::<RegionJournal>();
            if journal.nearest().is_some_and(|(_, d)| d <= REACH_SQ_MM) {
                break;
            }
            live::frame(&mut played, 250);
        }
        live::press(&mut played, KeyCode::KeyE);
        live::frame(&mut played, 100);
        let journal = played
            .world_mut()
            .remove_resource::<RegionJournal>()
            .unwrap();
        let mut app = live_layout("ja-JP", journal);
        let speech = Speech::new("ja-JP");
        // The longest event each line of the panel can name.
        let longest = {
            let sim = app.world().resource::<RegionJournal>().sim();
            let clock = sim.clock();
            let stamp = elnath_core::CraftedProvenance {
                maker_id: Maker::Actor(0),
                quality: 100,
                skill_level: 10,
                tick_crafted: 99_999_999,
                streak: 1,
            };
            let episode = Episode {
                day: clock.day,
                time: clock.time,
                weather: clock.weather,
                event: Event::FilledCommission {
                    from: 0,
                    item: Item {
                        kind: ItemKind::WayfarerRation,
                        provenance: Some(stamp),
                        purity: 100,
                        craft_stamp: None,
                    },
                },
            };
            let mut routine = Routine::default();
            let person = routine.people.entry(0).or_default();
            person.trust = elnath_sim::CONFIDE_TRUST;
            person.boundaries.confides = true;
            routine.episodes.push(episode);
            routine.heard.push(HeardFrom {
                teller: 1,
                witness: 2,
                heard: 60,
                hops: 2,
                episode,
            });
            memories(&speech, &routine, sim.residents())
        };
        for scale in [0.5, 0.75, 1., 1.25, 1.5, 1.75, 2., 3.] {
            app.world_mut().resource_mut::<UiScale>().0 = scale;
            // What the live world shows. A new locale makes refresh write it all.
            app.insert_resource(Speech::new("ja-JP"));
            let (text, linebreak, size, room) = block(&mut app, false);
            assert!(text.contains("Aisatsu 1"), "{text}");
            assert_eq!(linebreak, LineBreak::NoWrap);
            assert!(size.x <= room.x + 1., "x{scale}: {size} in {room}");
            // Then the longest text, laid out by the same component. The world's
            // own inputs stay put, so the live refresh leaves it alone.
            for memory in [longest.clone(), "「思い出」です。".repeat(12)] {
                let world = app.world_mut();
                for (field, mut text, mut kinsoku, target, mut layout) in world
                    .query::<(
                        &Field,
                        &mut Text,
                        &mut Kinsoku,
                        &ComputedUiRenderTargetInfo,
                        &mut TextLayout,
                    )>()
                    .iter_mut(world)
                {
                    if matches!(field, Field::Memories) {
                        text.0 = kinsoku.lay(memory.clone(), &speech, target, &mut layout);
                    }
                }
                let (text, linebreak, size, room) = block(&mut app, false);
                assert_eq!(linebreak, LineBreak::NoWrap);
                assert!(text.lines().count() > memory.lines().count(), "{text}");
                assert!(size.x <= room.x + 1., "x{scale}: {size} in {room}");
                let plate = png_width(RESIDENT_PLATE) as f32 * scale;
                assert!(room.x < plate, "x{scale}: {room} in a {plate} px plate");
            }
        }
    }

    #[test]
    fn shared_workshop_matrix_counts_lots_and_never_claims_presence() {
        let region = elnath_worldgen::generate(REGION).unwrap().region;
        let houses = &region.settlement.buildings;
        let (first, second, third) = (houses[0].id, houses[1].id, houses[2].id);
        let elsewhere = LotId {
            region: RegionId {
                x: first.region.x + 1,
                ..first.region
            },
            ..first
        };
        let mut cases = 0;
        for work in ["shared", "local", "foreign"] {
            let same_lot = work == "shared";
            for same_name in [true, false] {
                for lives_at_work in [true, false] {
                    for swapped in [false, true] {
                        for locale in ["en-US", "ja-JP"] {
                            let s = Speech::new(locale);
                            let mut town = houses[..3].to_vec();
                            let other = match work {
                                "shared" => first,
                                "local" => second,
                                _ => elsewhere,
                            };
                            let mut workers = [
                                ("Aoi Kawa".to_owned(), first),
                                (
                                    if same_name { "Aoi Kawa" } else { "Ren Oka" }.to_owned(),
                                    other,
                                ),
                            ];
                            if swapped {
                                workers.swap(0, 1);
                            }
                            for (house, (name, work)) in town.iter_mut().zip(&workers) {
                                house.resident.name.clone_from(name);
                                house.resident.workplace = *work;
                                house.resident.home = if lives_at_work { *work } else { second };
                            }
                            // The third neighbour works at an unknown lot.
                            town[2].resident.workplace = LotId { slot: 250, ..third };

                            let shops = workshops(
                                workers
                                    .iter()
                                    .map(|(name, lot)| (name.as_str(), Some(*lot))),
                            );
                            assert_eq!(shops.len(), if same_lot { 1 } else { 2 });
                            let kind = match (town[0].kind, locale) {
                                (BuildingKind::Cottage, "en-US") => "Cottage",
                                (BuildingKind::Forge, "en-US") => "Forge",
                                (BuildingKind::Cottage, _) => "Koya",
                                (BuildingKind::Forge, _) => "Kajiya",
                            };
                            let lot = u16::from(first.slot) + 1;
                            let names = format!("{}, {}", workers[0].0, workers[1].0);
                            let want = match (same_lot, locale) {
                                (false, _) => String::new(),
                                (true, "en-US") => format!(
                                    "Two workers / one workshop\n{kind} on lot {lot}\n{names}"
                                ),
                                (true, _) => format!(
                                    "Hataraku hito futari / koubou hitotsu\n{lot} banchi no {kind}\n{names}"
                                ),
                            };
                            assert_eq!(shared_workshop(&s, &town, first), want);
                            if work == "local" {
                                // A real neighbouring lot with one worker of its own.
                                assert!(town.iter().any(|house| house.id == second));
                                assert_eq!(shops[&(second.region, second.slot)].len(), 1);
                                assert_eq!(shared_workshop(&s, &town, second), "");
                            }
                            cases += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(cases, 48);
    }

    #[test]
    fn workshops_keep_regions_apart_and_skip_unknown_lots() {
        let here = LotId {
            region: REGION,
            slot: 3,
        };
        let there = LotId {
            region: RegionId {
                z: REGION.z + 1,
                ..REGION
            },
            slot: 3,
        };
        let shops = workshops([("a", Some(here)), ("b", Some(there)), ("c", None)]);
        assert_eq!(shops.len(), 2);
        assert!(shops.values().all(|names| names.len() == 1));
    }

    #[test]
    fn caption_sides_hysteresis_and_ties() {
        let face = Rect::new(480., 340., 520., 380.);
        let view = Vec2::new(1000., 720.);
        let size = Vec2::new(200., 40.);
        let place = |others: &[Rect], protected: &[Rect], previous| {
            place_caption(face, others, protected, view, size, 8., previous)
        };
        let below = place(&[], &[], None).unwrap();
        assert_eq!(below, Rect::new(400., 388., 600., 428.));
        let under = Rect::new(380., 390., 620., 500.);
        let left = place(&[], &[under], None).unwrap();
        assert_eq!(left, Rect::new(272., 340., 472., 380.));
        let right = place(&[], &[under, Rect::new(0., 300., 470., 400.)], None).unwrap();
        assert_eq!(right, Rect::new(528., 340., 728., 380.));
        // A far better side replaces a previous one. Within 12 px it stays.
        assert_eq!(place(&[], &[], Some(left)), Some(below));
        // Priority beats a smaller rounded displacement: right is 0.5 px nearer.
        let shifted = Rect::new(480.25, 340., 520.25, 380.);
        assert_eq!(
            place_caption(shifted, &[], &[under], view, size, 8., None),
            Some(left)
        );
        let nudged = Rect::from_corners(below.min + Vec2::X * 9., below.max + Vec2::X * 9.);
        assert_eq!(place(&[], &[], Some(nudged)), Some(nudged));
        let drifted = Rect::from_corners(below.min + Vec2::X * 90., below.max + Vec2::X * 90.);
        assert_eq!(place(&[], &[], Some(drifted)), Some(below));
        // A second face as near as the speaker's makes each side ambiguous.
        let twins = [
            Rect::new(480., 436., 520., 476.),
            Rect::new(224., 340., 264., 380.),
            Rect::new(736., 340., 776., 380.),
        ];
        assert_eq!(place(&twins, &[], None), None);
        assert_eq!(place(&[], &[Rect::new(0., 0., 1000., 720.)], None), None);
    }

    #[test]
    fn a_building_between_camera_and_speaker_is_occlusion() {
        let region = elnath_worldgen::generate(REGION).unwrap().region;
        let house = &region.settlement.buildings[..1];
        let middle = Vec3::from_array(house[0].base.metres()) + Vec3::Y;
        let across = Vec3::X * 40.;
        assert!(walled(house, middle - across, middle + across));
        let above = Vec3::Y * 100.;
        assert!(!walled(
            house,
            middle - across + above,
            middle + across + above
        ));
    }

    #[test]
    fn caption_anchor_matrix_stays_on_the_speaker_and_off_protected_areas() {
        use bevy::camera::{CameraProjection, ComputedCameraValues, RenderTargetInfo};
        const FLOOR_M: f32 = 200.;
        let eye_level = FLOOR_M + FACE_HEIGHT_M;
        let mut sequences = 0;
        for speaker in [0_usize, 1] {
            for approach in [-0.4_f32, 0.4] {
                for locale in ["en-US", "ja-JP"] {
                    for width in [960_u32, 1280, 1920] {
                        for sight in ["visible", "occluded", "offscreen"] {
                            let case = format!("{speaker} {approach} {locale} {width} {sight}");
                            let mut app = layout(Speech::new(locale));
                            let bundle = elnath_worldgen::generate(REGION).unwrap();
                            let atlas =
                                elnath_sim::Atlas::new(REGION.seed, 1, elnath_worldgen::generate)
                                    .unwrap();
                            app.insert_resource(Valley::new(&bundle.region))
                                .insert_resource(RegionJournal::new(atlas))
                                .init_resource::<Feedback>()
                                .init_resource::<Controls>()
                                .add_systems(Update, refresh.before(fit));
                            resize(&mut app, width);
                            let world = app.world_mut();
                            let ui = world
                                .query_filtered::<Entity, With<Camera2d>>()
                                .single(world)
                                .unwrap();
                            world.entity_mut(ui).insert(IsDefaultUiCamera);
                            let lens = PerspectiveProjection {
                                fov: 55_f32.to_radians(),
                                aspect_ratio: width as f32 / 720.,
                                ..default()
                            };
                            let camera = world
                                .spawn((
                                    Camera {
                                        computed: ComputedCameraValues {
                                            clip_from_view: lens.get_clip_from_view(),
                                            target_info: Some(RenderTargetInfo {
                                                physical_size: UVec2::new(width, 720),
                                                scale_factor: 1.,
                                            }),
                                            ..default()
                                        },
                                        order: -1,
                                        ..default()
                                    },
                                    Transform::default(),
                                    crate::Chase {
                                        yaw: 0.,
                                        distance: 0.,
                                    },
                                ))
                                .id();
                            let talker = Vec3::new(
                                if sight == "offscreen" { 60. } else { 0. },
                                FLOOR_M,
                                -6.,
                            );
                            let talker_id = world
                                .spawn((
                                    crate::Resident { slot: speaker },
                                    Transform::from_translation(talker),
                                    Visibility::default(),
                                ))
                                .id();
                            // The witness stands nearer the camera than the speaker.
                            let witness_id = world
                                .spawn((
                                    crate::Resident { slot: 1 - speaker },
                                    Transform::from_xyz(1., FLOOR_M, -4.),
                                    Visibility::default(),
                                ))
                                .id();
                            let line = world
                                .resource::<Speech>()
                                .resolve(elnath_core::Dialogue::Greeting(Personality::Patient));
                            world
                                .resource_mut::<Feedback>()
                                .speech(0, REGION, speaker, "Aoi Kawa", &line);
                            let frame = |app: &mut App, z: f32| {
                                let eye = Vec3::new(approach, eye_level, z);
                                let world = app.world_mut();
                                world.get_mut::<Transform>(camera).unwrap().translation = eye;
                                if sight == "occluded" {
                                    let between = eye.lerp(talker + Vec3::Y * FACE_HEIGHT_M, 0.6);
                                    world.get_mut::<Transform>(witness_id).unwrap().translation =
                                        between - Vec3::Y * FACE_HEIGHT_M;
                                }
                                for _ in 0..3 {
                                    app.update();
                                }
                            };
                            for z in [1.0_f32, 0.7, 0.4, 0.] {
                                frame(&mut app, z);
                                let toast = toast_entity(app.world_mut());
                                let node = app.world().get::<Node>(toast).unwrap();
                                if sight != "visible" {
                                    assert_fixed_toast(node, &case);
                                    continue;
                                }
                                assert_eq!(node.bottom, Val::Auto, "{case} z{z}: not anchored");
                                let shown = painted_rect(app.world(), toast);
                                let world = app.world_mut();
                                let areas: Vec<Rect> = world
                                    .query_filtered::<(
                                        Entity,
                                        Option<&InheritedVisibility>,
                                        Option<&BackgroundColor>,
                                        Has<ImageNode>,
                                        Has<Text>,
                                    ), With<ComputedNode>>()
                                    .iter(world)
                                    .filter(|(e, shown, bg, image, text)| {
                                        *e != toast
                                            && shown.is_none_or(|v| v.get())
                                            && (*image
                                                || *text
                                                || bg.is_some_and(|b| b.0.alpha() > 0.))
                                    })
                                    .map(|(e, ..)| painted_rect(world, e))
                                    .filter(|r| r.size().min_element() > 0.)
                                    .collect();
                                assert!(!areas.is_empty());
                                for area in areas {
                                    assert!(!overlaps(shown, area), "{case}: {shown:?} {area:?}");
                                }
                                let lens = world.get::<Camera>(camera).unwrap();
                                let view = world.get::<GlobalTransform>(camera).unwrap();
                                let [face, other] = [talker_id, witness_id].map(|id| {
                                    let at = world.get::<GlobalTransform>(id).unwrap();
                                    let head = at.translation() + Vec3::Y * FACE_HEIGHT_M;
                                    face_rect(lens, view, head).unwrap()
                                });
                                assert!(!overlaps(shown, face) && !overlaps(shown, other));
                                assert!(shown.min.cmpge(Vec2::ZERO).all(), "{case}");
                                assert!(shown.max.x <= width as f32 && shown.max.y <= 720.);
                                let mine = rect_gap(shown, face);
                                assert!(mine <= 21., "{case}: {mine} from the speaker");
                                assert!(mine < rect_gap(shown, other), "{case}: wrong anchor");
                            }

                            // F11 pins the caption through the player's own system.
                            app.init_resource::<crate::framing::PhotoCameraRig>();
                            app.init_resource::<crate::live::input_owner::InputOwner>();
                            let mut keys = ButtonInput::default();
                            keys.press(KeyCode::F11);
                            app.insert_resource(keys);
                            app.world_mut()
                                .run_system_cached(crate::framing::toggle_motion)
                                .unwrap();
                            let rig = app.world().resource::<crate::framing::PhotoCameraRig>();
                            assert!(rig.reduce_motion, "{case}");
                            app.insert_resource(ButtonInput::<KeyCode>::default());
                            for z in [1.0_f32, 0.] {
                                frame(&mut app, z);
                                let toast = toast_entity(app.world_mut());
                                assert_fixed_toast(app.world().get(toast).unwrap(), &case);
                            }
                            app.world_mut()
                                .remove_resource::<crate::framing::PhotoCameraRig>();

                            // Work progress outranks a live reply.
                            let mut atlas =
                                elnath_sim::Atlas::new(REGION.seed, 1, elnath_worldgen::generate)
                                    .unwrap();
                            atlas.step(&[RegionIntent::Gather]).unwrap();
                            app.insert_resource(RegionJournal::new(atlas));
                            assert!(
                                app.world()
                                    .resource::<RegionJournal>()
                                    .sim()
                                    .task(0)
                                    .is_some()
                            );
                            frame(&mut app, 0.);
                            let toast = toast_entity(app.world_mut());
                            assert_fixed_toast(app.world().get(toast).unwrap(), &case);
                            let text = &app.world().get::<Text>(toast).unwrap().0;
                            assert!(text.contains('%'), "{case}: {text}");
                            sequences += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(sequences, 72);
    }

    /// A HUD at 1280x720 with a chase camera looking down -Z from face height.
    fn caption_stage() -> App {
        use bevy::camera::{CameraProjection, ComputedCameraValues, RenderTargetInfo};
        let mut app = layout(Speech::new("en-US"));
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let atlas = elnath_sim::Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        app.insert_resource(Valley::new(&bundle.region))
            .insert_resource(RegionJournal::new(atlas))
            .init_resource::<Feedback>()
            .init_resource::<Controls>()
            .add_message::<crate::expression::Reply>()
            .add_systems(Update, refresh.before(fit));
        resize(&mut app, 1280);
        let world = app.world_mut();
        let ui = world
            .query_filtered::<Entity, With<Camera2d>>()
            .single(world)
            .unwrap();
        world.entity_mut(ui).insert(IsDefaultUiCamera);
        let lens = PerspectiveProjection {
            aspect_ratio: 1280. / 720.,
            ..default()
        };
        world.spawn((
            Camera {
                computed: ComputedCameraValues {
                    clip_from_view: lens.get_clip_from_view(),
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(1280, 720),
                        scale_factor: 1.,
                    }),
                    ..default()
                },
                order: -1,
                ..default()
            },
            Transform::from_xyz(0., 200. + FACE_HEIGHT_M, 0.),
            crate::Chase {
                yaw: 0.,
                distance: 0.,
            },
        ));
        app
    }

    fn stand(app: &mut App, slot: usize, x: f32) -> Entity {
        app.world_mut()
            .spawn((
                crate::Resident { slot },
                Transform::from_xyz(x, 200., -6.),
                Visibility::default(),
            ))
            .id()
    }

    /// Says a reply through the game's own caller, which captures the region.
    fn reply(app: &mut App, slot: usize) {
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut()
            .run_system_once(move |mut conversation: crate::dialogue::Conversation| {
                conversation.present_reply(0, slot, "Aoi", elnath_core::Dialogue::Thanks);
            })
            .unwrap();
    }

    fn drawn_toast(app: &mut App) -> Node {
        for _ in 0..3 {
            app.update();
        }
        let toast = toast_entity(app.world_mut());
        app.world().get::<Node>(toast).unwrap().clone()
    }

    #[test]
    fn caption_picks_the_speaker_in_either_spawn_order() {
        for slot in [0_usize, 1] {
            let lefts = [false, true].map(|reversed| {
                let mut app = caption_stage();
                let mut people = [(0, -1.), (1, 1.)];
                if reversed {
                    people.reverse();
                }
                for (who, x) in people {
                    stand(&mut app, who, x);
                }
                reply(&mut app, slot);
                let node = drawn_toast(&mut app);
                assert_eq!(node.bottom, Val::Auto, "{slot} {reversed}");
                let (Val::Px(left), Val::Px(width)) = (node.left, node.width) else {
                    panic!("{slot} {reversed}: not anchored");
                };
                assert_eq!(left + width / 2. < 640., slot == 0, "{slot} {reversed}");
                (node.left, node.top)
            });
            assert_eq!(lefts[0], lefts[1], "{slot}");
        }
    }

    #[test]
    fn caption_returns_to_the_toast_without_its_speaker() {
        let mut app = caption_stage();
        stand(&mut app, 1, 1.);
        reply(&mut app, 0);
        assert_fixed_toast(&drawn_toast(&mut app), "never spawned");
        let speaker = stand(&mut app, 0, -1.);
        assert_eq!(drawn_toast(&mut app).bottom, Val::Auto);
        app.world_mut().despawn(speaker);
        assert_fixed_toast(&drawn_toast(&mut app), "despawned");
    }

    #[test]
    fn a_region_crossing_drops_the_anchor_for_good() {
        // Whether the HUD drew the reply in its own region before the crossing.
        for drawn_first in [true, false] {
            let mut app = caption_stage();
            stand(&mut app, 0, 0.);
            reply(&mut app, 0);
            if drawn_first {
                assert_eq!(drawn_toast(&mut app).bottom, Val::Auto);
            }
            app.world_mut().resource_mut::<Valley>().id.x += 1;
            assert_fixed_toast(&drawn_toast(&mut app), "in B");
            app.world_mut().resource_mut::<Valley>().id.x -= 1;
            assert_fixed_toast(&drawn_toast(&mut app), "back in A");
            reply(&mut app, 0);
            assert_eq!(drawn_toast(&mut app).bottom, Val::Auto, "{drawn_first}");
        }
    }

    fn toast_entity(world: &mut World) -> Entity {
        world
            .query::<(Entity, &Field)>()
            .iter(world)
            .find(|(_, field)| matches!(field, Field::Toast))
            .unwrap()
            .0
    }

    fn painted_rect(world: &World, entity: Entity) -> Rect {
        let node = world.get::<ComputedNode>(entity).unwrap();
        let at = world.get::<UiGlobalTransform>(entity).unwrap();
        Rect::from_center_size(at.translation, node.size)
    }

    fn assert_fixed_toast(node: &Node, case: &str) {
        assert_eq!(
            (node.left, node.top, node.bottom, node.width),
            (px(TOAST_LEFT_PX), Val::Auto, px(TOAST_BOTTOM_PX), Val::Auto),
            "{case}"
        );
    }

    #[test]
    fn a_reply_names_its_speaker_until_another_message_replaces_it() {
        let mut feedback = Feedback::default();
        feedback.speech(0, REGION, 3, "Aoi", "Hello");
        assert_eq!(feedback.speaker, Some((REGION, 3)));
        feedback.show(1, "No room");
        assert_eq!(feedback.speaker, None);
    }

    #[test]
    fn readback_replaces_the_long_call_deadline() {
        let mut f = Feedback::default();
        for (tick, slot, name, line, seconds, until_tick, generation) in [
            (100, 1, "Aoi", "open after the second bell", 2.070, 280, 1),
            (
                110,
                1,
                "Aoi",
                "open after the second bell open after the second bell",
                4.195,
                362,
                2,
            ),
            (120, 3, "Ren", "open at the bell", 1.280, 300, 3),
        ] {
            f.speech(tick, REGION, slot, name, line);
            let duration = crate::viseme::duration(line);
            assert!((duration - seconds).abs() < 1e-5, "{line}: {duration}");
            assert_eq!(f.until_tick, until_tick, "{line}");
            assert_eq!(f.generation, generation, "{line}");
            assert_eq!(f.speaker, Some((REGION, slot)), "{line}");
            assert_eq!(f.message, format!("{name}   /   {line}"));
        }
    }

    #[test]
    fn steady_state_hud_refresh_does_zero_allocations_and_zero_redundant_rewrites() {
        #[derive(Resource, Default)]
        struct Meter {
            before: u64,
            allocs: u64,
        }
        fn meter_start(mut meter: ResMut<Meter>) {
            meter.before = crate::heap::count();
        }
        fn meter_stop(mut meter: ResMut<Meter>) {
            meter.allocs += crate::heap::count() - meter.before;
        }

        let mut world = World::new();
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let atlas = elnath_sim::Atlas::new(REGION.seed, 1, elnath_worldgen::generate).unwrap();
        world.insert_resource(Valley::new(&bundle.region));
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(Feedback::default());
        world.insert_resource(Controls::default());
        world.insert_resource(crate::customizer::Studio::default());
        world.insert_resource(Assets::<Image>::default());
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, fit, meter_stop).chain());

        // First refresh populates every field.
        update.run(&mut world);
        let init_allocs = world.resource::<Meter>().allocs;
        assert!(init_allocs > 0, "initial HUD population must format text");
        let changed_after_init = |world: &mut World| {
            let mut q = world.query::<(&Field, Ref<Text>)>();
            q.iter(world)
                .map(|(_, t)| t.last_changed())
                .collect::<Vec<_>>()
        };
        let initial_ticks = changed_after_init(&mut world);
        assert!(initial_ticks.len() >= 20);

        // Warm one steady frame so Bevy's system state is settled.
        update.run(&mut world);
        assert_eq!(changed_after_init(&mut world), initial_ticks);

        // Steady-state ticks must perform zero heap allocations and zero Text writes.
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        let steady_allocs = world.resource::<Meter>().allocs;
        assert_eq!(
            steady_allocs, 0,
            "steady-state HUD refresh allocated {steady_allocs} times across 60 frames (init was {init_allocs})"
        );
        assert_eq!(changed_after_init(&mut world), initial_ticks);

        // Changing a single HUD input updates only the affected field.
        world.resource_mut::<Feedback>().show(0, "Quiet bell");
        update.run(&mut world);
        let after_toast = changed_after_init(&mut world);
        let rewrites = initial_ticks
            .iter()
            .zip(&after_toast)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(rewrites, 1, "only Field::Toast should rewrite");

        // Subsequent steady frames with the active toast also allocate zero times.
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..30 {
            update.run(&mut world);
        }
        assert_eq!(world.resource::<Meter>().allocs, 0);

        // Switching locale invalidates the cache and refreshes localized fields.
        world.insert_resource(Speech::new("ja-JP"));
        update.run(&mut world);
        let pack_text = world
            .query::<(&Field, &Text)>()
            .iter(&world)
            .find(|(f, _)| matches!(f, Field::Pack))
            .unwrap()
            .1
            .0
            .clone();
        assert!(pack_text.starts_with("KABAN"), "{pack_text}");

        // A reply anchored to its speaker is followed without allocating.
        use bevy::camera::{CameraProjection, ComputedCameraValues, RenderTargetInfo};
        let lens = PerspectiveProjection {
            aspect_ratio: 1280. / 720.,
            ..default()
        };
        world.spawn((
            Camera {
                computed: ComputedCameraValues {
                    clip_from_view: lens.get_clip_from_view(),
                    target_info: Some(RenderTargetInfo {
                        physical_size: UVec2::new(1280, 720),
                        scale_factor: 1.,
                    }),
                    ..default()
                },
                ..default()
            },
            GlobalTransform::from_xyz(0., 200. + FACE_HEIGHT_M, 0.),
            crate::Chase {
                yaw: 0.,
                distance: 0.,
            },
        ));
        world.spawn((
            crate::Resident { slot: 0 },
            GlobalTransform::from_xyz(0., 200., -6.),
        ));
        world
            .resource_mut::<Feedback>()
            .speech(0, REGION, 0, "Aoi", "Hello");
        update.run(&mut world);
        update.run(&mut world);
        let toast = toast_entity(&mut world);
        assert_eq!(world.get::<Node>(toast).unwrap().bottom, Val::Auto);
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..30 {
            update.run(&mut world);
        }
        assert_eq!(world.resource::<Meter>().allocs, 0);
    }

    #[test]
    fn filled_templates_match_direct_formatting_byte_for_byte() {
        const METRES: [f32; 12] = [
            0., -0.04, -0.05, 0.05, 0.149, 0.15, 7.95, -12.95, 9.999, 63.949, 2147483.6, -2147483.6,
        ];
        for tag in ["en-US", "ja-JP"] {
            let s = Speech::new(tag);
            let labels = RowLabels::new(&s);
            let mut out = String::new();
            for (i, &value) in METRES.iter().enumerate() {
                let at = [value, METRES[(i + 1) % 12], METRES[(i + 2) % 12]];
                labels.position(&mut out, &at.map(Shown::tenths));
                let [x, y, z] = at.map(|v| format!("{v:.1}"));
                assert_eq!(out, tr!(s, "position", x = x, y = y, z = z), "{tag}");
                for (background, job) in [
                    (Background::HillFarmer, "farmer"),
                    (Background::TravellingSmith, "smith"),
                    (Background::RiverPotter, "potter"),
                ] {
                    labels.name(&mut out, background, "Aoi Kawa", Shown::tenths(value));
                    let direct = tr!(
                        s,
                        "name",
                        name = "Aoi Kawa",
                        job = s.label(job),
                        distance = format!("{value:.1}")
                    );
                    assert_eq!(out, direct, "{tag}");
                }
                for kind in ItemKind::RECIPES {
                    let recipe = kind.recipe().unwrap();
                    let station = match recipe.station {
                        BuildingKind::Cottage => "cottage",
                        BuildingKind::Forge => "forge",
                    };
                    labels.craft(&mut out, CraftKey::Far(kind, Shown::tenths(value)));
                    let direct = tr!(
                        s,
                        "craft-far",
                        item = s.item(kind),
                        station = s.label(station),
                        distance = format!("{value:.1}")
                    );
                    assert_eq!(out, direct, "{tag}");
                    let [a, b] = recipe.inputs.map(|input| s.item(input));
                    labels.craft(&mut out, CraftKey::Near(kind));
                    let direct = tr!(s, "craft", item = s.item(kind), a = a, b = b);
                    assert_eq!(out, direct, "{tag}");
                }
            }
            labels.craft(&mut out, CraftKey::None);
            assert_eq!(out, s.label("reason-find"));
            assert_eq!(labels.nobody, s.label("nobody"));
            for &((time, weather), _) in &labels.clocks {
                for second in [0, 1, 11, 101, DAY_SECONDS as u32 - 1] {
                    let minute = (u64::from(second) * 1440 / DAY_SECONDS) as u16;
                    let key = ClockKey {
                        minute,
                        time,
                        weather,
                    };
                    labels.clock(&mut out, key);
                    let clock = WorldClock {
                        second_of_day: second,
                        time,
                        weather,
                        ..WorldClock::at(0, 0)
                    };
                    assert_eq!(out, clock_label(&s, clock), "{tag} {second}");
                }
            }
            assert_eq!(labels.clocks.len(), 20);
        }
    }

    #[test]
    fn walking_rewrites_rows_only_on_shown_changes_without_allocating() {
        const FRAMES: usize = 45;
        // The journal cannot be stepped from here, so each frame gets its own,
        // one walked tick further than the last.
        let bundle = elnath_worldgen::generate(REGION).unwrap();
        let walked = |ticks: usize| {
            let source = bundle.clone();
            let mut atlas = elnath_sim::Atlas::new(REGION.seed, 1, move |id| {
                if id == REGION {
                    Ok(source.clone())
                } else {
                    elnath_worldgen::generate(id)
                }
            })
            .unwrap();
            for _ in 0..ticks {
                atlas.step(&[RegionIntent::Move([12, 0, 9])]).unwrap();
            }
            RegionJournal::new(atlas)
        };
        for locale in ["en-US", "ja-JP"] {
            let mut world = World::new();
            world.insert_resource(Valley::new(&bundle.region));
            world.insert_resource(walked(0));
            world.insert_resource(Speech::new(locale));
            world.insert_resource(Feedback::default());
            world.insert_resource(Controls::default());
            world.insert_resource(Assets::<Image>::default());
            let mut startup = Schedule::default();
            startup.add_systems(spawn);
            startup.run(&mut world);
            let mut update = Schedule::default();
            update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
            update.add_systems((refresh, fit).chain());
            let mut rows = world.query::<(&Field, Ref<Text>)>();
            let mut shown = |world: &World| {
                let walking = |field: &Field| {
                    matches!(
                        field,
                        Field::Position | Field::Name | Field::Craft | Field::Clock
                    )
                };
                let mut out: Vec<_> = rows
                    .iter(world)
                    .map(|(field, text)| (walking(field), text.last_changed(), text.0.as_ptr()))
                    .collect();
                out.sort_by_key(|&(walking, ..)| walking);
                out
            };
            update.run(&mut world);
            // The first change after a full write settles every system.
            world.insert_resource(walked(1));
            update.run(&mut world);
            let (mut moved, mut still) = (0, 0);
            for ticks in 2..FRAMES {
                let next = walked(ticks);
                let before = shown(&world);
                *world.resource_mut::<RegionJournal>() = next;
                let allocs = crate::heap::allocs(|| update.run(&mut world));
                let after = shown(&world);
                let changed: Vec<_> = before
                    .iter()
                    .zip(&after)
                    .filter(|(a, b)| a.1 != b.1)
                    .collect();
                if changed.iter().any(|(a, _)| !a.0) {
                    continue; // Someone else came near, or came into reach.
                }
                assert_eq!(allocs, 0, "{locale} tick {ticks}");
                for (a, b) in &changed {
                    assert_eq!(a.2, b.2, "{locale} tick {ticks}: row buffer moved");
                }
                if changed.is_empty() {
                    still += 1;
                } else {
                    moved += 1;
                }
            }
            assert!(moved > 8, "{locale}: {moved} walked rewrites");
            assert!(still > 0, "{locale}: every millimetre rewrote a row");
        }
    }

    fn srgb_to_linear(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    fn linear_to_srgb(c: f32) -> f32 {
        if c <= 0.0031308 {
            12.92 * c
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    }

    pub(crate) fn wcag_composite_srgb(fg: Color, bg: Color) -> [f32; 3] {
        let f = fg.to_srgba();
        let b = bg.to_srgba();
        let a = f.alpha;
        [
            f.red * a + b.red * (1. - a),
            f.green * a + b.green * (1. - a),
            f.blue * a + b.blue * (1. - a),
        ]
    }

    pub(crate) fn wcag_composite_linear(fg: Color, bg: Color) -> [f32; 3] {
        let f = fg.to_srgba();
        let b = bg.to_srgba();
        let a = f.alpha;
        let mix = |fc: f32, bc: f32| {
            linear_to_srgb(srgb_to_linear(fc) * a + srgb_to_linear(bc) * (1. - a))
        };
        [
            mix(f.red, b.red),
            mix(f.green, b.green),
            mix(f.blue, b.blue),
        ]
    }

    pub(crate) fn wcag_contrast_rgb(a: [f32; 3], b: [f32; 3]) -> f32 {
        let lum = |rgb: [f32; 3]| {
            0.2126 * srgb_to_linear(rgb[0])
                + 0.7152 * srgb_to_linear(rgb[1])
                + 0.0722 * srgb_to_linear(rgb[2])
        };
        let (la, lb) = (lum(a), lum(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    pub(crate) fn wcag_contrast_ratio(a: Color, b: Color) -> f32 {
        wcag_contrast_rgb(wcag_composite_srgb(a, a), wcag_composite_srgb(b, b))
    }

    #[test]
    fn clock_row_fits_every_time_and_weather_in_all_locales_without_truncation() {
        for tag in ["en-US", "ja-JP"] {
            let speech = Speech::new(tag);
            let mut app = layout(Speech::new(tag));
            for time in [
                TimeOfDay::Dawn,
                TimeOfDay::Morning,
                TimeOfDay::Midday,
                TimeOfDay::Dusk,
                TimeOfDay::Night,
            ] {
                for weather in [
                    Weather::Clear,
                    Weather::Breeze,
                    Weather::Rain,
                    Weather::Storm,
                ] {
                    let clock = WorldClock {
                        second_of_day: (DAY_SECONDS / 3) as u32,
                        time,
                        weather,
                        ..WorldClock::at(0, 0)
                    };
                    let expected = clock_label(&speech, clock);
                    {
                        let world = app.world_mut();
                        for (field, mut text) in
                            world.query::<(&Field, &mut Text)>().iter_mut(world)
                        {
                            if matches!(field, Field::Clock) {
                                text.0.clone_from(&expected);
                            }
                        }
                    }
                    for _ in 0..3 {
                        app.update();
                    }
                    let world = app.world_mut();
                    let (_, text, fit_row, font, node, glyphs) = world
                        .query::<(
                            &Field,
                            &Text,
                            &Fit,
                            &TextFont,
                            &ComputedNode,
                            &bevy::text::TextLayoutInfo,
                        )>()
                        .iter(world)
                        .find(|(field, ..)| matches!(field, Field::Clock))
                        .unwrap();
                    assert_eq!(text.0, expected, "{tag} {time:?}/{weather:?} was modified");
                    assert!(
                        !text.0.ends_with("..."),
                        "{tag} {time:?}/{weather:?} truncated to {:?}",
                        text.0
                    );
                    assert_eq!(font.font_size, bevy::text::FontSize::Px(Fit::SMALLEST));
                    assert!(
                        Fit::ems(&text.0) * Fit::SMALLEST <= fit_row.width,
                        "{tag} {time:?}/{weather:?} ({:?}) exceeds Fit width {:.1} px",
                        text.0,
                        fit_row.width
                    );
                    assert!(
                        glyphs.size.x <= fit_row.width
                            && glyphs.size.x <= node.content_box().width() + 0.5,
                        "{tag} {time:?}/{weather:?} ({:?}) rendered {:.1} px > row {:.1} px",
                        text.0,
                        glyphs.size.x,
                        fit_row.width
                    );
                }
            }
        }
    }

    #[test]
    fn hud_palette_and_minimum_font_size_meet_wcag_aa() {
        const {
            assert!(Fit::SMALLEST >= 13.0);
        }
        let tiny = Fit {
            size: 12.0,
            width: 40.0,
        };
        assert!(tiny.font_size(&"x".repeat(200)) >= 13.0);
        // Text color pairs >= 4.5:1.
        for (name, fg, bg) in [
            ("WHITE on INK", Color::WHITE, INK),
            ("LIME on INK", LIME, INK),
            ("AQUA on INK", AQUA, INK),
            ("INK on LIME", INK, LIME),
            ("MUTED on DIM_INK", MUTED, DIM_INK),
            (
                "DIM_SELECT_FG on DIM_SELECT_BG",
                DIM_SELECT_FG,
                DIM_SELECT_BG,
            ),
        ] {
            let ratio = wcag_contrast_ratio(fg, bg);
            assert!(ratio >= 4.5, "{name} contrast {ratio:.2}:1 < 4.5:1");
        }
        // Non-text UI accents and selection fills >= 3.0:1.
        for (name, a, b) in [
            ("DIM_SELECT_BG vs DIM_INK", DIM_SELECT_BG, DIM_INK),
            ("DIM_SELECT_BG vs INK", DIM_SELECT_BG, INK),
            ("LIME border vs INK", LIME, INK),
            ("AQUA border vs INK", AQUA, INK),
        ] {
            let ratio = wcag_contrast_ratio(a, b);
            assert!(ratio >= 3.0, "{name} contrast {ratio:.2}:1 < 3.0:1");
        }
    }
}
