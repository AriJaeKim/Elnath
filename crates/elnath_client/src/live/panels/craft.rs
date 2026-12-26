//! Mastery crafting HUD panel. Reads progress, `quality_preview`,
//! `purity_preview`, and current window directly from `MasteryView` without
//! recalculating crafting math in the UI, and submits `CraftAction` steps
//! through `live::QueuedIntent`.
use super::{PanelData, PanelSession};
use crate::{
    Valley,
    dialogue::{Speech, tr},
    hud,
    live::{Controls, QueuedIntent, input_owner::InputOwner, workshop},
};
use bevy::{
    ecs::change_detection::Tick,
    picking::{
        events::{PointerCancel, PointerClick, PointerPress, PointerRelease},
        hover::Hovered,
        pointer::{PointerButton, PointerId},
    },
    prelude::*,
    ui::Pressed,
    ui_widgets,
};
use elnath_core::{
    CraftStep, ItemKind, RecipeId, RulesRegistry,
    craft_session::{Catalyst, StepOption},
};
use elnath_sim::{MasteryView, RegionIntent};
use std::fmt::Write as _;

const PANEL_WIDTH_PX: i32 = 368;
const PANEL_HEIGHT_PX: i32 = 132;
const PANEL_BOTTOM_PX: i32 = 317;
const PANEL_LEFT_PX: i32 = 32;
const TRACK_PX: i32 = 341;
const STATION_HINT_MM: i64 = 1_500;

/// Warm coral for thermal warning windows; matches `stamina::SPENT` (WCAG 2.1 AA).
const WARN: Color = Color::srgb_u8(255, 142, 110);
/// Opaque dark slate recess for the progress track; matches `stamina::TRACK`.
const TRACK: Color = Color::srgb_u8(44, 48, 64);
/// Step button fill states meeting WCAG 2.1 AA contrast with white / ink labels.
const BUTTON_BG: Color = Color::srgb_u8(36, 40, 56);
const BUTTON_HOVER_BG: Color = Color::srgb_u8(54, 60, 82);
const BUTTON_PRESSED_BG: Color = hud::AQUA;

const PLACEHOLDER_A: &str = "\u{001d}";
const PLACEHOLDER_B: &str = "\u{001e}";
const PLACEHOLDER_C: &str = "\u{001f}";

const ACTIVE_STEPS: [CraftStep; 5] = [
    CraftStep::Work,
    CraftStep::Refine,
    CraftStep::Temper,
    CraftStep::Finish,
    CraftStep::Cancel,
];

const WINDOW_KEYS: [&str; 16] = [
    "craft-window-idle",
    "craft-window-heat",
    "craft-window-austenite",
    "craft-window-quench",
    "craft-window-temper",
    "craft-window-overheat",
    "craft-window-shape",
    "craft-window-fire",
    "craft-window-cone10",
    "craft-window-extract",
    "craft-window-seal",
    "craft-window-sealed",
    "craft-window-scorch",
    "craft-window-boil",
    "craft-window-maillard",
    "craft-window-steep",
];

#[derive(Component)]
struct CraftPanel;

#[derive(Component)]
struct Fill;

#[derive(Component)]
enum Line {
    Title,
    Window,
    Progress,
    Preview,
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
#[require(StepPress)]
struct StepButton(CraftStep);

/// A click belongs to the button, pointer, gameplay session and recipe that began it.
#[derive(Component, Default)]
struct StepPress(Option<Press>);

struct Press {
    pointer: PointerId,
    generation: u64,
    session: PanelSession,
    recipe: RecipeId,
}

impl StepPress {
    fn take(&mut self, pointer: PointerId) -> Option<Press> {
        self.0.take_if(|press| press.pointer == pointer)
    }
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
struct ButtonLabel(CraftStep);

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.add_observer(on_step_press)
        .add_observer(on_step_click)
        .add_observer(on_step_release)
        .add_observer(on_step_cancel)
        .add_systems(Startup, spawn)
        .add_systems(Update, (track_presses, handle_buttons, refresh).chain());
}

fn spawn(mut commands: Commands) {
    // Directly above the stamina bar, clear of the clock plate and practice board.
    commands
        .spawn((
            CraftPanel,
            hud::panel(
                PANEL_WIDTH_PX,
                PANEL_HEIGHT_PX,
                PANEL_BOTTOM_PX,
                Val::Auto,
                px(PANEL_LEFT_PX),
                hud::AQUA,
            ),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            p.spawn((hud::row("", 14., hud::LIME, [10, 6], 185), Line::Title));
            p.spawn((hud::row("", 13., hud::AQUA, [200, 7], 151), Line::Window));
            p.spawn((
                hud::row("", 14., Color::WHITE, [10, 26], 341),
                Line::Progress,
            ));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(48),
                    width: px(TRACK_PX),
                    height: px(7),
                    ..default()
                },
                BackgroundColor(TRACK),
            ))
            .with_child((
                Fill,
                Node {
                    height: percent(100),
                    ..default()
                },
                BackgroundColor(hud::AQUA),
            ));
            p.spawn((hud::row("", 14., hud::AQUA, [10, 61], 341), Line::Preview));

            // Idle-only Start button when near a workshop with living_rev >= 1.
            p.spawn((
                StepButton(CraftStep::Start),
                ui_widgets::Button,
                Hovered::default(),
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(88),
                    width: px(140),
                    height: px(30),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: UiRect::all(px(1)),
                    ..default()
                },
                BackgroundColor(BUTTON_BG),
                BorderColor::all(hud::AQUA),
                Visibility::Hidden,
            ))
            .with_child((
                ButtonLabel(CraftStep::Start),
                Text::new(""),
                TextFont::from_font_size(13.),
                TextColor(Color::WHITE),
                TextLayout::no_wrap(),
            ));

            // Five active-session step buttons: Work, Refine, Temper, Finish, Cancel.
            for (idx, step) in ACTIVE_STEPS.into_iter().enumerate() {
                let left = 10 + (idx as i32) * 69;
                p.spawn((
                    StepButton(step),
                    ui_widgets::Button,
                    Hovered::default(),
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left),
                        top: px(88),
                        width: px(64),
                        height: px(30),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border: UiRect::all(px(1)),
                        ..default()
                    },
                    BackgroundColor(BUTTON_BG),
                    BorderColor::all(hud::AQUA),
                    Visibility::Hidden,
                ))
                .with_child((
                    ButtonLabel(step),
                    Text::new(""),
                    TextFont::from_font_size(13.),
                    TextColor(Color::WHITE),
                    TextLayout::no_wrap(),
                ));
            }
        });
}

fn recipe_for_output(kind: ItemKind) -> Option<RecipeId> {
    RulesRegistry::builtin()
        .recipes
        .values()
        .find(|recipe| recipe.output == kind)
        .map(|recipe| recipe.id)
}

fn recipe_index(recipe: RecipeId) -> usize {
    match RulesRegistry::builtin().recipe(recipe).map(|r| r.output) {
        Some(ItemKind::Pot) => 0,
        Some(ItemKind::Blade) => 1,
        Some(ItemKind::HerbalTonic) => 2,
        Some(ItemKind::WayfarerRation) => 3,
        _ => 0,
    }
}

fn nearby_recipe(
    data: &PanelData,
    valley: Option<&Valley>,
    controls: Option<&Controls>,
) -> Option<RecipeId> {
    let valley = valley?;
    let at = match &data.online {
        Some(snapshot) if snapshot.region == valley.id && snapshot.owner.board.living_rev != 0 => {
            snapshot.me
        }
        Some(_) => return None,
        None => {
            let sim = data.journal.as_ref()?.sim();
            if sim.living_rev() == 0 {
                return None;
            }
            sim.actor(0)?
        }
    };
    let (kind, distance_mm) = workshop(valley, at, controls.map_or(0, |c| c.selection))?;
    (distance_mm <= STATION_HINT_MM)
        .then(|| recipe_for_output(kind))
        .flatten()
}

fn tone(view: MasteryView) -> Color {
    if view.is_warning_window() {
        WARN
    } else if view.is_sweet_window() {
        hud::LIME
    } else {
        hud::AQUA
    }
}

/// The recipe and catalyst `step` would act on now, or `None` if it does not apply.
fn step_target(
    step: CraftStep,
    data: &PanelData,
    valley: Option<&Valley>,
    controls: Option<&Controls>,
) -> Option<(RecipeId, Catalyst)> {
    let view = data
        .mastery()
        .map(|owner| owner.mastery)
        .unwrap_or_default();
    match (step, view.is_active()) {
        (CraftStep::Start, false) => {
            nearby_recipe(data, valley, controls).map(|recipe| (recipe, Catalyst::None))
        }
        (CraftStep::Start, true) | (_, false) => None,
        (_, true) => view.active_recipe.map(|recipe| (recipe, view.catalyst)),
    }
}

fn on_step_press(
    press: On<PointerPress>,
    data: PanelData,
    owner: Res<InputOwner>,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    mut buttons: Query<(&StepButton, &mut StepPress)>,
) {
    if press.button == PointerButton::Primary
        && let Ok((button, mut held)) = buttons.get_mut(press.entity)
    {
        let target = step_target(button.0, &data, valley.as_deref(), controls.as_deref());
        held.0 = owner
            .gameplay_generation()
            .zip(target)
            .map(|(generation, (recipe, _))| Press {
                pointer: press.pointer.id,
                generation,
                session: data.session(),
                recipe,
            });
    }
}

/// Follow the session and the recipe on every frame a button is held. A tick that
/// rewinds and catches up before the click would otherwise look continuous, and so
/// would a recipe cycled away and back.
fn track_presses(
    data: PanelData,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    mut buttons: Query<(&StepButton, &mut StepPress)>,
) {
    let now = data.session();
    for (button, mut held) in &mut buttons {
        // Reading through `Mut` alone does not mark the button as changed.
        let Some(press) = &held.0 else {
            continue;
        };
        let keeps = now.continues(press.session)
            && step_target(button.0, &data, valley.as_deref(), controls.as_deref())
                .is_some_and(|(recipe, _)| recipe == press.recipe);
        if !keeps {
            held.0 = None;
        } else if let Some(press) = &mut held.0 {
            press.session = now;
        }
    }
}

fn on_step_release(release: On<PointerRelease>, mut presses: Query<&mut StepPress>) {
    if release.button == PointerButton::Primary
        && let Ok(mut held) = presses.get_mut(release.entity)
    {
        held.take(release.pointer.id);
    }
}

fn on_step_cancel(cancel: On<PointerCancel>, mut presses: Query<&mut StepPress>) {
    if let Ok(mut held) = presses.get_mut(cancel.entity) {
        held.take(cancel.pointer.id);
    }
}

fn on_step_click(
    click: On<PointerClick>,
    owner: Res<InputOwner>,
    mut buttons: Query<(&StepButton, &mut StepPress)>,
    data: PanelData,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    mut queued: Option<ResMut<QueuedIntent>>,
) {
    if click.button != PointerButton::Primary {
        return;
    }
    let (Ok((button, mut held)), Some(queued)) =
        (buttons.get_mut(click.entity), queued.as_deref_mut())
    else {
        return;
    };
    // Bevy sends Click before Release. Consume the matching press only once.
    let Some(press) = held.take(click.pointer.id) else {
        return;
    };
    if queued.0.is_some()
        || owner.gameplay_generation() != Some(press.generation)
        || !data.session().continues(press.session)
    {
        return;
    }
    if let Some((recipe, catalyst)) =
        step_target(button.0, &data, valley.as_deref(), controls.as_deref())
            .filter(|(recipe, _)| *recipe == press.recipe)
    {
        queued.0 = Some(RegionIntent::CraftAction {
            recipe,
            step: button.0,
            option: StepOption::None,
            catalyst,
        });
    }
}

#[allow(clippy::type_complexity)]
fn handle_buttons(
    mut styled: Query<(&Hovered, Has<Pressed>, &mut BackgroundColor, &Children), With<StepButton>>,
    mut labels: Query<&mut TextColor, With<ButtonLabel>>,
) {
    for (hovered, is_pressed, mut bg, children) in &mut styled {
        let color = if is_pressed {
            BUTTON_PRESSED_BG
        } else if hovered.get() {
            BUTTON_HOVER_BG
        } else {
            BUTTON_BG
        };
        bg.set_if_neq(BackgroundColor(color));
        let label_color = if is_pressed { hud::INK } else { Color::WHITE };
        for child in children.iter() {
            if let Ok(mut text_color) = labels.get_mut(child) {
                text_color.set_if_neq(TextColor(label_color));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RenderKey {
    visible: bool,
    active: bool,
    recipe: Option<RecipeId>,
    progress_pct: u8,
    temp_c: i32,
    quality_preview: Option<u8>,
    purity_preview: Option<u8>,
    window: u8,
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    title: String,
    preview_none: String,
    progress_parts: Option<(String, String, String, String)>,
    idle_recipe_parts: Option<(String, String)>,
    preview_parts: Option<(String, String, String)>,
    recipes: [String; 4],
    windows: [String; 16],
    buttons: [String; 6],
    last_key: Option<RenderKey>,
}

impl RefreshCache {
    fn reload(&mut self, speech: &Speech, tick: Tick) {
        self.title = speech.label("craft-panel-title");
        self.preview_none = speech.label("craft-preview-none");

        let prog = tr!(
            speech,
            "craft-progress",
            recipe = PLACEHOLDER_A,
            percent = PLACEHOLDER_B,
            temp = PLACEHOLDER_C
        );
        self.progress_parts = prog.split_once(PLACEHOLDER_A).and_then(|(p0, rest)| {
            rest.split_once(PLACEHOLDER_B).and_then(|(p1, rest)| {
                rest.split_once(PLACEHOLDER_C)
                    .map(|(p2, p3)| (p0.to_owned(), p1.to_owned(), p2.to_owned(), p3.to_owned()))
            })
        });

        let idle = tr!(speech, "craft-idle-recipe", recipe = PLACEHOLDER_A);
        self.idle_recipe_parts = idle
            .split_once(PLACEHOLDER_A)
            .map(|(pre, suf)| (pre.to_owned(), suf.to_owned()));

        let prev = tr!(
            speech,
            "craft-preview",
            quality = PLACEHOLDER_A,
            purity = PLACEHOLDER_B
        );
        self.preview_parts = prev.split_once(PLACEHOLDER_A).and_then(|(p0, rest)| {
            rest.split_once(PLACEHOLDER_B)
                .map(|(p1, p2)| (p0.to_owned(), p1.to_owned(), p2.to_owned()))
        });

        self.recipes = [
            speech.item(ItemKind::Pot),
            speech.item(ItemKind::Blade),
            speech.item(ItemKind::HerbalTonic),
            speech.item(ItemKind::WayfarerRation),
        ];
        for (slot, key) in self.windows.iter_mut().zip(WINDOW_KEYS) {
            *slot = speech.label(key);
        }
        self.buttons = [
            speech.label("craft-btn-start"),
            speech.label("craft-btn-work"),
            speech.label("craft-btn-refine"),
            speech.label("craft-btn-temper"),
            speech.label("craft-btn-finish"),
            speech.label("craft-btn-cancel"),
        ];
        self.speech_tick = Some(tick);
    }

    fn button_label(&self, step: CraftStep) -> &str {
        match step {
            CraftStep::Start => &self.buttons[0],
            CraftStep::Work => &self.buttons[1],
            CraftStep::Refine => &self.buttons[2],
            CraftStep::Temper => &self.buttons[3],
            CraftStep::Finish => &self.buttons[4],
            CraftStep::Cancel => &self.buttons[5],
        }
    }

    fn window_label(&self, window: u8) -> &str {
        self.windows
            .get(usize::from(window))
            .map_or(&self.windows[0], String::as_str)
    }

    fn max_recipe_len(&self) -> usize {
        self.recipes.iter().map(String::len).max().unwrap_or(0)
    }

    fn max_window_len(&self) -> usize {
        self.windows.iter().map(String::len).max().unwrap_or(0)
    }
}

fn reserve_at_least(buf: &mut String, min_cap: usize) {
    if buf.capacity() < min_cap {
        buf.reserve(min_cap - buf.len());
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn refresh(
    data: PanelData,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut panel: Single<&mut Visibility, (With<CraftPanel>, Without<StepButton>)>,
    fill: Single<(&mut Node, &mut BackgroundColor), With<Fill>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text), Without<ButtonLabel>>,
    mut buttons: Query<(&StepButton, &mut Visibility), Without<CraftPanel>>,
    mut button_labels: Query<(&ButtonLabel, &mut Text), Without<Line>>,
) {
    let view = data
        .mastery()
        .map(|owner| owner.mastery)
        .unwrap_or_default();
    let active = view.is_active();
    let idle_recipe = (!active)
        .then(|| nearby_recipe(&data, valley.as_deref(), controls.as_deref()))
        .flatten();
    let visible = active || idle_recipe.is_some();
    let shown_recipe = if active {
        view.active_recipe
    } else {
        idle_recipe
    };
    let progress_pct = if active { view.progress_percent() } else { 0 };
    let temp_c = view.temp_dc / 10;

    let speech_tick = Some(speech.last_changed());
    let locale_changed = cache.speech_tick != speech_tick;
    if locale_changed {
        cache.reload(&speech, speech.last_changed());
    }

    let key = RenderKey {
        visible,
        active,
        recipe: shown_recipe,
        progress_pct,
        temp_c,
        quality_preview: view.quality_preview,
        purity_preview: view.purity_preview,
        window: view.window,
    };
    let has_added = !added.is_empty();
    if !locale_changed && !has_added && cache.last_key == Some(key) {
        return;
    }

    panel.set_if_neq(if visible {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    });

    for (button, mut vis) in &mut buttons {
        let show = visible
            && match button.0 {
                CraftStep::Start => !active,
                _ => active,
            };
        vis.set_if_neq(if show {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }

    if locale_changed || has_added {
        for (label, mut text) in &mut button_labels {
            let value = cache.button_label(label.0);
            reserve_at_least(&mut text.0, value.len());
            text.0.clear();
            text.0.push_str(value);
        }
    }

    let (mut node, mut color) = fill.into_inner();
    let width = percent(f32::from(progress_pct));
    if node.width != width {
        node.width = width;
    }
    color.set_if_neq(BackgroundColor(tone(view)));

    for (line, mut text) in &mut lines {
        match line {
            Line::Title => {
                if locale_changed || has_added {
                    reserve_at_least(&mut text.0, cache.title.len());
                    text.0.clear();
                    text.0.push_str(&cache.title);
                }
            }
            Line::Window => {
                let win = cache.window_label(view.window);
                reserve_at_least(&mut text.0, cache.max_window_len());
                text.0.clear();
                text.0.push_str(win);
            }
            Line::Progress => {
                let recipe_name = shown_recipe
                    .map(|id| cache.recipes[recipe_index(id)].as_str())
                    .unwrap_or("");
                if active {
                    if let Some((p0, p1, p2, p3)) = &cache.progress_parts {
                        let cap = p0.len()
                            + cache.max_recipe_len()
                            + p1.len()
                            + 3
                            + p2.len()
                            + 6
                            + p3.len();
                        reserve_at_least(&mut text.0, cap);
                        text.0.clear();
                        let _ = write!(
                            &mut text.0,
                            "{p0}{recipe_name}{p1}{progress_pct}{p2}{temp_c}{p3}"
                        );
                    }
                } else if let Some((pre, suf)) = &cache.idle_recipe_parts {
                    let cap = pre.len() + cache.max_recipe_len() + suf.len();
                    reserve_at_least(&mut text.0, cap);
                    text.0.clear();
                    let _ = write!(&mut text.0, "{pre}{recipe_name}{suf}");
                }
            }
            Line::Preview => {
                let preview_cap = cache
                    .preview_parts
                    .as_ref()
                    .map_or(0, |(p0, p1, p2)| p0.len() + 3 + p1.len() + 3 + p2.len())
                    .max(cache.preview_none.len());
                reserve_at_least(&mut text.0, preview_cap);
                text.0.clear();
                if let (Some(q), Some(p), Some((p0, p1, p2))) = (
                    view.quality_preview,
                    view.purity_preview,
                    &cache.preview_parts,
                ) {
                    let _ = write!(&mut text.0, "{p0}{q}{p1}{p}{p2}");
                } else {
                    text.0.push_str(&cache.preview_none);
                }
            }
        }
    }
    cache.last_key = Some(key);
}

#[cfg(test)]
pub(in crate::live) mod tests {
    use super::*;
    use crate::hud::tests::{
        wcag_composite_linear, wcag_composite_srgb, wcag_contrast_ratio, wcag_contrast_rgb,
    };
    use crate::live::RegionJournal;
    use bevy::ecs::system::RunSystemOnce;
    use elnath_core::{BuildingKind, RECIPE_BLADE, RegionId};
    use elnath_sim::{Atlas, TICKS_PER_SECOND, Task};

    fn walk_to(atlas: &mut Atlas, target: [i32; 2]) {
        for _ in 0..(20 * TICKS_PER_SECOND) {
            let at = atlas
                .region(atlas.whereabouts(0).unwrap().0)
                .unwrap()
                .actor(0)
                .unwrap();
            let dx = i64::from(target[0] - at.0[0]);
            let dz = i64::from(target[1] - at.0[2]);
            let dist = (dx * dx + dz * dz).isqrt();
            if dist <= 120 {
                return;
            }
            let denom = dist + 1;
            let step = i64::from(elnath_sim::MM_PER_TICK).min(dist);
            let mx = (dx * step / denom) as i16;
            let mz = (dz * step / denom) as i16;
            atlas.step(&[RegionIntent::Move([mx, 0, mz])]).unwrap();
        }
    }

    /// Opt `atlas` and its loaded regions into `living_rev = 1`.
    fn enable_region_living(mut atlas: Atlas) -> Atlas {
        atlas.enable_living();
        atlas
    }

    /// Build a solo `Atlas` with `living_rev = 1`, ore + reed in pack, and actor 0
    /// standing within reach of a Forge (using the deterministic village test region).
    pub(in crate::live) fn forge_journal(active: bool) -> (RegionJournal, Valley) {
        let seed = crate::REGION.seed;
        let bundle = elnath_worldgen::generate(RegionId { seed, x: 0, z: 0 }).unwrap();
        let valley = Valley::new(&bundle.region);
        let forge_slot = bundle
            .region
            .settlement
            .buildings
            .iter()
            .position(|b| b.kind == BuildingKind::Forge)
            .expect("seed region has a forge");

        let mut atlas = Atlas::new(seed, 1, elnath_worldgen::generate).unwrap();

        // Gather 4 raw materials at spawn/stall and barter into 1 Ore + 1 Reed.
        let gather_ticks = atlas
            .region([0, 0])
            .unwrap()
            .task_ticks(0, Task::Gather)
            .unwrap();
        for _ in 0..(4 * gather_ticks) {
            atlas.step(&[RegionIntent::Gather]).unwrap();
        }
        let barter_ticks = elnath_sim::BARTER_TICKS;
        for wanted in [ItemKind::Ore, ItemKind::Reed] {
            let swap = RegionIntent::Barter {
                payment: [0, 1],
                wanted,
            };
            for _ in 0..barter_ticks {
                atlas.step(&[swap]).unwrap();
            }
        }
        let forge_bench = atlas
            .region([0, 0])
            .unwrap()
            .bench(forge_slot)
            .expect("forge bench");
        walk_to(&mut atlas, forge_bench);
        let mut atlas = enable_region_living(atlas);

        if active {
            atlas
                .step(&[RegionIntent::CraftAction {
                    recipe: RECIPE_BLADE,
                    step: CraftStep::Start,
                    option: StepOption::None,
                    catalyst: Catalyst::None,
                }])
                .unwrap();
            for _ in 0..3 {
                atlas
                    .step(&[RegionIntent::CraftAction {
                        recipe: RECIPE_BLADE,
                        step: CraftStep::Work,
                        option: StepOption::None,
                        catalyst: Catalyst::None,
                    }])
                    .unwrap();
            }
        }
        (RegionJournal::new(atlas), valley)
    }

    use bevy::{
        camera::RenderTarget,
        picking::{backend::HitData, events::Pointer, pointer::Location},
        ui_widgets::ButtonPlugin,
    };
    use std::time::Duration;

    fn pointer() -> Pointer {
        let target = RenderTarget::Image(Handle::<Image>::default().into())
            .normalize(None)
            .unwrap();
        Pointer::new(
            PointerId::Mouse,
            Location {
                target,
                position: Vec2::ZERO,
            },
        )
    }

    fn hit() -> HitData {
        HitData::new(Entity::PLACEHOLDER, 0.0, None, None)
    }

    #[test]
    fn online_craft_uses_replicated_previews_station_and_single_gameplay_clicks() {
        use super::super::tests::{chord, panel_app};
        use crate::{
            live::tests::{lines, network_snapshot},
            online::Snapshot,
        };

        let (journal, valley) = forge_journal(true);
        let mut snapshot = network_snapshot();
        snapshot.region = valley.id;
        snapshot.owner.region = Some(valley.id);
        snapshot.me = journal.sim().actor(0).unwrap();
        snapshot.owner.board = journal.sim().region_board();
        snapshot.owner.mastery = journal.sim().owner_mastery(0).unwrap();
        snapshot.owner.mastery.mastery.catalyst = Catalyst::FluxSalt;
        let view = snapshot.owner.mastery.mastery;
        let mut app = panel_app();
        app.add_plugins(ButtonPlugin)
            .insert_resource(valley)
            .insert_resource(snapshot.clone());
        register(&mut app);
        app.update();
        let text = lines(&mut app);
        assert!(
            text.contains(&format!(
                "{}%   {} C",
                view.progress_percent(),
                view.temp_dc / 10
            )),
            "{text}"
        );
        assert!(text.contains(&format!(
            "Quality {}   Purity {}",
            view.quality_preview.unwrap(),
            view.purity_preview.unwrap()
        )));
        assert!(text.contains(&app.world().resource::<Speech>().label(view.window_key())));
        super::super::tests::assert_steady(&mut app, refresh);
        let button = |app: &mut App, step| {
            let world = app.world_mut();
            world
                .query::<(Entity, &StepButton)>()
                .iter(world)
                .find(|(_, b)| b.0 == step)
                .unwrap()
                .0
        };
        let press = |app: &mut App, entity| {
            app.world_mut().trigger(PointerPress {
                entity,
                pointer: pointer(),
                button: PointerButton::Primary,
                hit: hit(),
                count: 1,
            })
        };
        let click = |app: &mut App, entity| {
            app.world_mut().trigger(PointerClick {
                entity,
                pointer: pointer(),
                button: PointerButton::Primary,
                hit: hit(),
                duration: Duration::from_millis(50),
                count: 1,
            })
        };
        let work = button(&mut app, CraftStep::Work);
        let start = button(&mut app, CraftStep::Start);
        press(&mut app, work);
        chord(&mut app, &[KeyCode::KeyP]);
        chord(&mut app, &[KeyCode::KeyP]);
        click(&mut app, work);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        press(&mut app, work);
        click(&mut app, work);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::CraftAction {
                recipe: RECIPE_BLADE,
                step: CraftStep::Work,
                option: StepOption::None,
                catalyst: Catalyst::FluxSalt
            })
        );
        click(&mut app, work);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);

        press(&mut app, work);
        snapshot.tick = 1;
        app.insert_resource(snapshot.clone());
        click(&mut app, work);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);

        // A held press follows the clock. It survives steady ticks, but not a
        // rewind that catches up before the click, even to above its own tick.
        for (ticks, submits) in [
            (&[50, 100, 101][..], true),
            (&[50, 1, 51], false),
            (&[50, 100, 60, 101], false),
        ] {
            for (index, &tick) in ticks.iter().enumerate() {
                snapshot.tick = tick;
                *app.world_mut().resource_mut::<Snapshot>() = snapshot.clone();
                app.update();
                if index == 0 {
                    press(&mut app, work);
                }
            }
            click(&mut app, work);
            let queued = app.world_mut().resource_mut::<QueuedIntent>().0.take();
            assert_eq!(queued.is_some(), submits, "{ticks:?}");
        }

        snapshot.owner.mastery.mastery = default();
        app.insert_resource(snapshot.clone());
        app.update();
        assert_eq!(
            app.world().get::<Visibility>(work),
            Some(&Visibility::Hidden)
        );
        assert_eq!(
            app.world().get::<Visibility>(start),
            Some(&Visibility::Inherited)
        );
        assert!(lines(&mut app).contains("Quality --   Purity --"));
        press(&mut app, start);
        click(&mut app, start);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::CraftAction {
                recipe: RECIPE_BLADE,
                step: CraftStep::Start,
                option: StepOption::None,
                catalyst: Catalyst::None
            })
        );
        snapshot.region.x += 1;
        app.insert_resource(snapshot);
        app.update();
        assert_eq!(
            app.world().get::<Visibility>(start),
            Some(&Visibility::Hidden)
        );
        press(&mut app, start);
        click(&mut app, start);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
    }

    /// Cottages offer several recipes, so R can change the one a held press began with.
    #[test]
    fn a_held_start_press_submits_only_the_recipe_it_began_with() {
        use super::super::tests::panel_app;
        use crate::live::tests::network_snapshot;
        use elnath_core::{RECIPE_HERBAL_TONIC, RECIPE_POT};

        let (_, valley) = forge_journal(false);
        let mut snapshot = network_snapshot();
        snapshot.region = valley.id;
        snapshot.owner.region = Some(valley.id);
        snapshot.owner.board.living_rev = 1;
        snapshot.me = valley
            .houses
            .iter()
            .find(|house| house.kind == BuildingKind::Cottage)
            .expect("seed region has a cottage")
            .base;
        let mut app = panel_app();
        app.add_plugins(ButtonPlugin)
            .insert_resource(valley)
            .insert_resource(snapshot);
        register(&mut app);
        app.update();
        let world = app.world_mut();
        let start = world
            .query::<(Entity, &StepButton)>()
            .iter(world)
            .find(|(_, button)| button.0 == CraftStep::Start)
            .unwrap()
            .0;
        for (held, submits) in [
            (&[0][..], Some(RECIPE_POT)),
            (&[1], Some(RECIPE_HERBAL_TONIC)),
            (&[0, 1], None),
            (&[0, 1, 0], None),
        ] {
            for (frame, &selection) in held.iter().enumerate() {
                app.world_mut().resource_mut::<Controls>().selection = selection;
                app.update();
                if frame == 0 {
                    app.world_mut().trigger(PointerPress {
                        entity: start,
                        pointer: pointer(),
                        button: PointerButton::Primary,
                        hit: hit(),
                        count: 1,
                    });
                }
            }
            app.world_mut().trigger(PointerClick {
                entity: start,
                pointer: pointer(),
                button: PointerButton::Primary,
                hit: hit(),
                duration: Duration::from_millis(50),
                count: 1,
            });
            let queued = app.world_mut().resource_mut::<QueuedIntent>().0.take();
            let expected = submits.map(|recipe| RegionIntent::CraftAction {
                recipe,
                step: CraftStep::Start,
                option: StepOption::None,
                catalyst: Catalyst::None,
            });
            assert_eq!(queued, expected, "selections {held:?}");
        }
    }

    #[test]
    fn craft_panel_reads_view_previews_and_submits_craft_actions_via_queued_intent() {
        let (journal, valley) = forge_journal(true);
        let view = journal.sim().owner_mastery(0).unwrap().mastery;
        assert!(view.is_active());
        let expected_q = view.quality_preview.unwrap();
        let expected_p = view.purity_preview.unwrap();
        let expected_pct = view.progress_percent();

        for (locale, expected_preview_prefix) in [("en-US", "Quality "), ("ja-JP", "Hinshitsu ")] {
            let mut app = App::new();
            let (journal, valley) = forge_journal(true);
            app.add_plugins(ButtonPlugin)
                .init_resource::<InputOwner>()
                .insert_resource(journal)
                .insert_resource(valley)
                .insert_resource(Controls::default())
                .insert_resource(QueuedIntent::default())
                .insert_resource(Speech::new(locale));
            register(&mut app);
            app.update();

            // Panel is visible and progress/preview/window read directly from MasteryView.
            let vis = *app
                .world_mut()
                .query_filtered::<&Visibility, With<CraftPanel>>()
                .single(app.world())
                .unwrap();
            assert_eq!(vis, Visibility::Inherited, "{locale}");

            let fill_width = app
                .world_mut()
                .query_filtered::<&Node, With<Fill>>()
                .single(app.world())
                .unwrap()
                .width;
            assert_eq!(fill_width, percent(f32::from(expected_pct)), "{locale}");

            let mut progress_text = String::new();
            let mut preview_text = String::new();
            let mut window_text = String::new();
            for (line, text) in app.world_mut().query::<(&Line, &Text)>().iter(app.world()) {
                match line {
                    Line::Progress => progress_text = text.0.clone(),
                    Line::Preview => preview_text = text.0.clone(),
                    Line::Window => window_text = text.0.clone(),
                    Line::Title => {}
                }
            }
            assert!(
                progress_text.contains(&format!("{expected_pct}%")),
                "{locale}: {progress_text}"
            );
            assert!(
                preview_text.starts_with(expected_preview_prefix)
                    && preview_text.contains(&expected_q.to_string())
                    && preview_text.contains(&expected_p.to_string()),
                "{locale}: {preview_text}"
            );
            let expected_window = app.world().resource::<Speech>().label(view.window_key());
            assert_eq!(window_text, expected_window, "{locale}");

            // Every step button carries ui_widgets::Button so ButtonPlugin inserts Pressed on
            // PointerPress, styles fill + hud::INK label, and ONLY primary PointerClick submits.
            for step in ACTIVE_STEPS {
                app.world_mut().resource_mut::<QueuedIntent>().0 = None;
                let entity = app
                    .world_mut()
                    .query::<(Entity, &StepButton)>()
                    .iter(app.world())
                    .find(|(_, btn)| btn.0 == step)
                    .unwrap()
                    .0;
                assert!(
                    app.world().get::<ui_widgets::Button>(entity).is_some(),
                    "{locale} {step:?} must carry ui_widgets::Button"
                );
                let label_entity = app
                    .world_mut()
                    .query::<(Entity, &ButtonLabel)>()
                    .iter(app.world())
                    .find(|(_, lbl)| lbl.0 == step)
                    .unwrap()
                    .0;

                // PointerPress inserts Pressed via ButtonPlugin -> pressed styling only, no submit.
                app.world_mut().trigger(PointerPress {
                    entity,
                    pointer: pointer(),
                    button: PointerButton::Primary,
                    hit: hit(),
                    count: 1,
                });
                app.update();
                assert!(
                    app.world().get::<Pressed>(entity).is_some(),
                    "{locale} {step:?} ButtonPlugin must insert Pressed on PointerPress"
                );
                assert_eq!(
                    app.world().resource::<QueuedIntent>().0,
                    None,
                    "{locale} {step:?} press alone must not submit CraftAction"
                );
                assert_eq!(
                    app.world().get::<BackgroundColor>(entity).unwrap().0,
                    BUTTON_PRESSED_BG,
                    "{locale} {step:?} pressed bg"
                );
                assert_eq!(
                    app.world().get::<TextColor>(label_entity).unwrap().0,
                    hud::INK,
                    "{locale} {step:?} pressed label color"
                );

                // Secondary click is ignored.
                app.world_mut().trigger(PointerClick {
                    entity,
                    pointer: pointer(),
                    button: PointerButton::Secondary,
                    hit: hit(),
                    duration: Duration::from_millis(50),
                    count: 1,
                });
                app.update();
                assert_eq!(
                    app.world().resource::<QueuedIntent>().0,
                    None,
                    "{locale} {step:?} secondary click must be ignored"
                );

                // Primary PointerClick queues the matching CraftAction exactly once.
                app.world_mut().trigger(PointerClick {
                    entity,
                    pointer: pointer(),
                    button: PointerButton::Primary,
                    hit: hit(),
                    duration: Duration::from_millis(50),
                    count: 1,
                });
                app.update();
                assert_eq!(
                    app.world().resource::<QueuedIntent>().0,
                    Some(RegionIntent::CraftAction {
                        recipe: RECIPE_BLADE,
                        step,
                        option: StepOption::None,
                        catalyst: Catalyst::None,
                    }),
                    "{locale} {step:?}"
                );

                // PointerRelease removes Pressed via ButtonPlugin -> restores resting styling.
                app.world_mut().resource_mut::<QueuedIntent>().0 = None;
                app.world_mut().trigger(PointerRelease {
                    entity,
                    pointer: pointer(),
                    button: PointerButton::Primary,
                    hit: hit(),
                });
                app.update();
                assert!(
                    app.world().get::<Pressed>(entity).is_none(),
                    "{locale} {step:?} ButtonPlugin must remove Pressed on PointerRelease"
                );
                assert_eq!(
                    app.world().resource::<QueuedIntent>().0,
                    None,
                    "{locale} {step:?} release must not submit CraftAction"
                );
                assert_eq!(
                    app.world().get::<BackgroundColor>(entity).unwrap().0,
                    BUTTON_BG,
                    "{locale} {step:?} released bg"
                );
                assert_eq!(
                    app.world().get::<TextColor>(label_entity).unwrap().0,
                    Color::WHITE,
                    "{locale} {step:?} released label color"
                );
            }
        }

        // Idle near forge with living_rev >= 1 shows Start button and queues CraftStep::Start on click.
        let (idle_journal, _) = forge_journal(false);
        let mut app = App::new();
        app.add_plugins(ButtonPlugin)
            .init_resource::<InputOwner>()
            .insert_resource(idle_journal)
            .insert_resource(valley)
            .insert_resource(Controls::default())
            .insert_resource(QueuedIntent::default())
            .insert_resource(Speech::new("en-US"));
        register(&mut app);
        app.update();

        let start_entity = app
            .world_mut()
            .query::<(Entity, &StepButton)>()
            .iter(app.world())
            .find(|(_, btn)| btn.0 == CraftStep::Start)
            .unwrap()
            .0;
        assert!(
            app.world()
                .get::<ui_widgets::Button>(start_entity)
                .is_some()
        );
        assert_eq!(
            *app.world().get::<Visibility>(start_entity).unwrap(),
            Visibility::Inherited
        );
        app.world_mut().trigger(PointerPress {
            entity: start_entity,
            pointer: pointer(),
            button: PointerButton::Primary,
            hit: hit(),
            count: 1,
        });
        app.update();
        assert!(app.world().get::<Pressed>(start_entity).is_some());
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);

        app.world_mut().trigger(PointerClick {
            entity: start_entity,
            pointer: pointer(),
            button: PointerButton::Primary,
            hit: hit(),
            duration: Duration::from_millis(50),
            count: 1,
        });
        app.update();
        assert_eq!(
            app.world().resource::<QueuedIntent>().0,
            Some(RegionIntent::CraftAction {
                recipe: RECIPE_BLADE,
                step: CraftStep::Start,
                option: StepOption::None,
                catalyst: Catalyst::None,
            })
        );
    }

    #[test]
    fn steady_state_and_updating_craft_refresh_allocate_zero_heap() {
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

        let (journal_idle, valley) = forge_journal(false);
        let (journal_active, _) = forge_journal(true);

        let mut world = World::new();
        world.insert_resource(journal_active);
        world.insert_resource(valley);
        world.insert_resource(Controls::default());
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());

        // Warm populate.
        update.run(&mut world);
        update.run(&mut world);

        // Steady-state unchanged frames allocate 0 heap.
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "steady-state craft::refresh must allocate 0 heap"
        );

        // Transitioning active -> idle -> active allocates 0 heap.
        let (journal_active_2, _) = forge_journal(true);
        world.resource_mut::<Meter>().allocs = 0;
        world.insert_resource(journal_idle);
        update.run(&mut world);
        world.insert_resource(journal_active_2);
        update.run(&mut world);
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "updating craft::refresh must allocate 0 heap"
        );
    }

    #[test]
    fn craft_palette_meets_wcag_aa_contrast() {
        let ink = wcag_composite_srgb(hud::INK, hud::INK);
        let track = wcag_composite_srgb(TRACK, TRACK);

        for (name, fg, bg) in [
            ("WHITE on INK", Color::WHITE, hud::INK),
            ("LIME on INK", hud::LIME, hud::INK),
            ("AQUA on INK", hud::AQUA, hud::INK),
            ("WHITE on BUTTON_BG", Color::WHITE, BUTTON_BG),
            ("WHITE on BUTTON_HOVER_BG", Color::WHITE, BUTTON_HOVER_BG),
            ("INK on BUTTON_PRESSED_BG", hud::INK, BUTTON_PRESSED_BG),
        ] {
            let ratio = wcag_contrast_ratio(fg, bg);
            assert!(ratio >= 4.5, "{name} contrast {ratio:.2}:1 < 4.5:1");
        }

        for (name, base) in [("LIME", hud::LIME), ("AQUA", hud::AQUA), ("WARN", WARN)] {
            let srgb_vs_track = wcag_contrast_rgb(wcag_composite_srgb(base, TRACK), track);
            let lin_vs_track = wcag_contrast_rgb(wcag_composite_linear(base, TRACK), track);
            let srgb_vs_ink = wcag_contrast_rgb(wcag_composite_srgb(base, hud::INK), ink);
            assert!(
                srgb_vs_track >= 3.0 && lin_vs_track >= 3.0 && srgb_vs_ink >= 3.0,
                "craft fill {name} contrast failed AA: srgb/track={srgb_vs_track:.2}, lin/track={lin_vs_track:.2}, srgb/ink={srgb_vs_ink:.2}"
            );
        }
    }

    pub(in crate::live::panels) fn spawn_at_forge(world: &mut World) -> Entity {
        let (journal, valley) = forge_journal(true);
        world.insert_resource(journal);
        world.insert_resource(valley);
        world.insert_resource(Controls::default());
        world.run_system_once(spawn).unwrap();
        world.run_system_once(refresh).unwrap();
        world
            .query_filtered::<Entity, With<CraftPanel>>()
            .single(world)
            .unwrap()
    }

    #[test]
    fn craft_panel_stays_clear_of_existing_hud_plates() {
        use bevy::ui::UiGlobalTransform;
        for tag in ["en-US", "ja-JP"] {
            let mut app = crate::hud::tests::layout(Speech::new(tag));
            let plate = spawn_at_forge(app.world_mut());
            let texts = crate::hud::tests::placed(&mut app);
            let world = app.world_mut();

            let own: Vec<_> = texts.iter().filter(|text| text.0 == plate).collect();
            assert_eq!(own.len(), 4, "{tag}");
            for (_, area, edge, text) in &own {
                assert!(area.width() > 1. && area.max.x <= *edge, "{tag} {text}");
            }

            let rect = |world: &World, entity| {
                let size = world.get::<ComputedNode>(entity).unwrap().size;
                let at = world.get::<UiGlobalTransform>(entity).unwrap().translation;
                Rect::from_center_size(at, size)
            };
            let mine = rect(world, plate);
            let others: Vec<_> = world
                .query_filtered::<Entity, (With<Node>, Without<ChildOf>, Without<GlobalZIndex>)>()
                .iter(world)
                .filter(|&other| other != plate)
                .collect();
            assert!(others.len() > 3);
            for other in others {
                let other = rect(world, other);
                assert!(mine.intersect(other).is_empty(), "{tag} {mine:?} {other:?}");
            }
        }
    }

    #[test]
    fn staged_qa_suites_run_without_the_craft_panel() {
        let mut app = App::new();
        app.insert_resource(crate::qa::Suite::new("traveler.vrm".into()));
        register(&mut app);
        app.update();
        let mut panels = app.world_mut().query::<&CraftPanel>();
        assert_eq!(panels.iter(app.world()).count(), 0);
    }
}
