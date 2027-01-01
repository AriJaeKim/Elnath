//! Mastery crafting HUD. Show the current workshop score and its stamped item
//! quality, without predicting future heat ticks. Options are local until a
//! matching step submits through QueuedIntent.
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
    CraftStep, ItemKind, RECIPE_BLADE, RECIPE_HERBAL_TONIC, RECIPE_POT, RECIPE_WAYFARER_RATION,
    RecipeId, RulesRegistry,
    craft_session::{KilnAtmosphere, QuenchMedium, StepOption, quantized_skill_level},
    quality,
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
enum StepButton {
    Step(CraftStep),
    Cycle,
}

// Each choice names the step that consumes it. Unrelated steps retain their
// ordinary solver behavior. Targets use the simulation's tenths of a degree.
const CHOICES: &[(RecipeId, CraftStep, StepOption, &str)] = &[
    (
        RECIPE_BLADE,
        CraftStep::Work,
        StepOption::TargetTempDc(8_400),
        "craft-work-forge",
    ),
    (
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::Quench(QuenchMedium::Water),
        "craft-quench-water",
    ),
    (
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::Quench(QuenchMedium::EmulsionOil),
        "craft-quench-oil",
    ),
    (
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::Quench(QuenchMedium::Air),
        "craft-quench-air",
    ),
    (
        RECIPE_BLADE,
        CraftStep::Temper,
        StepOption::TargetTempDc(2_550),
        "craft-temper-purple",
    ),
    (
        RECIPE_POT,
        CraftStep::Work,
        StepOption::TargetTempDc(12_400),
        "craft-work-kiln",
    ),
    (
        RECIPE_POT,
        CraftStep::Refine,
        StepOption::KilnAtmosphere(KilnAtmosphere::Oxidizing),
        "craft-kiln-oxidizing",
    ),
    (
        RECIPE_POT,
        CraftStep::Refine,
        StepOption::KilnAtmosphere(KilnAtmosphere::Neutral),
        "craft-kiln-neutral",
    ),
    (
        RECIPE_POT,
        CraftStep::Refine,
        StepOption::KilnAtmosphere(KilnAtmosphere::Reducing),
        "craft-kiln-reducing",
    ),
    (
        RECIPE_HERBAL_TONIC,
        CraftStep::Work,
        StepOption::TargetTempDc(850),
        "craft-work-extract",
    ),
    (
        RECIPE_WAYFARER_RATION,
        CraftStep::Temper,
        StepOption::TargetTempDc(780),
        "craft-temper-tea",
    ),
];

fn available(i: usize, view: MasteryView) -> bool {
    let (recipe, step, option, _) = CHOICES[i];
    view.active_recipe == Some(recipe) && view.phase_allows(step, option)
}

#[derive(Resource, Default)]
struct Selection {
    recipe: Option<RecipeId>,
    session: PanelSession,
    elapsed: u32,
    choice: Option<usize>,
}

impl Selection {
    fn follows(&self, session: PanelSession, view: MasteryView) -> bool {
        view.is_active()
            && self.recipe == view.active_recipe
            && session.continues(self.session)
            && view.elapsed_ticks >= self.elapsed
            && self.choice.is_none_or(|i| available(i, view))
    }

    fn cycle(&mut self, view: MasteryView) {
        let start = self.choice.map_or(0, |i| i + 1);
        self.choice = (start..CHOICES.len()).find(|&i| available(i, view));
    }

    fn option(&self, step: CraftStep) -> StepOption {
        match self.choice.map(|i| CHOICES[i]) {
            Some((_, target, option, _)) if target == step => option,
            _ => StepOption::None,
        }
    }
}

/// A click belongs to the button, pointer, gameplay session and recipe that began it.
#[derive(Component, Default)]
struct StepPress(Option<Press>);

struct Press {
    pointer: PointerId,
    generation: u64,
    session: PanelSession,
    recipe: RecipeId,
    choice: Option<usize>,
}

impl StepPress {
    fn take(&mut self, pointer: PointerId) -> Option<Press> {
        self.0.take_if(|press| press.pointer == pointer)
    }
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
struct ButtonLabel(StepButton);

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.add_observer(on_step_press)
        .add_observer(on_step_click)
        .add_observer(on_step_release)
        .add_observer(on_step_cancel)
        .add_systems(Startup, spawn)
        .add_systems(
            PreUpdate,
            keyboard
                .after(crate::live::input_owner::resolve)
                .before(crate::live::sample),
        )
        .add_systems(Update, (track_presses, handle_buttons, refresh).chain());
}

fn spawn(mut commands: Commands) {
    commands.init_resource::<Selection>();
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
                hud::row("", 14., Color::WHITE, [10, 23], 341),
                Line::Progress,
            ));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(41),
                    width: px(TRACK_PX),
                    height: px(4),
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
            p.spawn((hud::row("", 14., hud::AQUA, [10, 46], 341), Line::Preview));

            // Allow room for the longer Japanese Temper label.
            let steps = ACTIVE_STEPS
                .into_iter()
                .zip([(10, 59), (73, 59), (136, 90), (230, 58), (292, 59)])
                .map(|(step, (left, width))| (StepButton::Step(step), left, 89, width, 36));
            let controls = [
                (StepButton::Step(CraftStep::Start), 10, 88, 140, 30),
                (StepButton::Cycle, 10, 65, TRACK_PX, 22),
            ];
            for (button, left, top, width, height) in controls.into_iter().chain(steps) {
                p.spawn((
                    button,
                    ui_widgets::Button,
                    Hovered::default(),
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(left),
                        top: px(top),
                        width: px(width),
                        height: px(height),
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
                    ButtonLabel(button),
                    Text::new(""),
                    TextFont::from_font_size(13.),
                    TextColor(Color::WHITE),
                    TextLayout::no_wrap().with_justify(Justify::Center),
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

/// Reject stale actions between snapshot delivery and the next panel refresh.
fn step_target(
    button: StepButton,
    selection: &Selection,
    data: &PanelData,
    valley: Option<&Valley>,
    controls: Option<&Controls>,
) -> Option<(RecipeId, MasteryView)> {
    let view = data
        .mastery()
        .map(|owner| owner.mastery)
        .unwrap_or_default();
    match (button, view.is_active()) {
        (StepButton::Step(CraftStep::Start), false) => {
            nearby_recipe(data, valley, controls).map(|recipe| (recipe, MasteryView::default()))
        }
        (StepButton::Step(CraftStep::Start), true) | (_, false) => None,
        (_, true) if selection.follows(data.session(), view) => {
            view.active_recipe.map(|recipe| (recipe, view))
        }
        _ => None,
    }
}

fn on_step_press(
    press: On<PointerPress>,
    selection: Res<Selection>,
    data: PanelData,
    owner: Res<InputOwner>,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    mut buttons: Query<(&StepButton, &mut StepPress)>,
) {
    if press.button == PointerButton::Primary
        && let Ok((button, mut held)) = buttons.get_mut(press.entity)
    {
        let target = step_target(
            *button,
            &selection,
            &data,
            valley.as_deref(),
            controls.as_deref(),
        );
        held.0 = owner
            .gameplay_generation()
            .zip(target)
            .map(|(generation, (recipe, _))| Press {
                pointer: press.pointer.id,
                generation,
                session: data.session(),
                recipe,
                choice: selection.choice,
            });
    }
}

/// Follow the session and the recipe on every frame a button is held. A tick that
/// rewinds and catches up before the click would otherwise look continuous, and so
/// would a recipe cycled away and back.
fn track_presses(
    selection: Res<Selection>,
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
            && press.choice == selection.choice
            && step_target(
                *button,
                &selection,
                &data,
                valley.as_deref(),
                controls.as_deref(),
            )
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

#[allow(clippy::too_many_arguments)]
fn on_step_click(
    click: On<PointerClick>,
    mut selection: ResMut<Selection>,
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
        || press.choice != selection.choice
        || owner.gameplay_generation() != Some(press.generation)
        || !data.session().continues(press.session)
    {
        return;
    }
    if let Some((recipe, view)) = step_target(
        *button,
        &selection,
        &data,
        valley.as_deref(),
        controls.as_deref(),
    )
    .filter(|(recipe, _)| *recipe == press.recipe)
    {
        activate_button(*button, recipe, view, &mut selection, queued);
    }
}

fn activate_button(
    button: StepButton,
    recipe: RecipeId,
    view: MasteryView,
    selection: &mut Selection,
    queued: &mut QueuedIntent,
) {
    match button {
        StepButton::Cycle => selection.cycle(view),
        StepButton::Step(step) => {
            queued.0 = Some(RegionIntent::CraftAction {
                recipe,
                step,
                option: selection.option(step),
                catalyst: view.catalyst,
            });
        }
    }
}

fn keyboard(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    owner: Res<InputOwner>,
    data: PanelData,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    mut selection: ResMut<Selection>,
    mut queued: ResMut<QueuedIntent>,
) {
    use KeyCode::*;
    let Some(keys) = keys else { return };
    if !owner.gameplay()
        || queued.0.is_some()
        || controls.as_ref().is_some_and(|c| c.queued.is_some())
    {
        return;
    }
    let button = if keys.just_pressed(Digit1) {
        StepButton::Step(CraftStep::Start)
    } else if keys.just_pressed(Digit7) {
        StepButton::Cycle
    } else if let Some(i) = [Digit2, Digit3, Digit4, Digit5, Digit6]
        .iter()
        .position(|key| keys.just_pressed(*key))
    {
        StepButton::Step(ACTIVE_STEPS[i])
    } else {
        return;
    };
    if let Some((recipe, view)) = step_target(
        button,
        &selection,
        &data,
        valley.as_deref(),
        controls.as_deref(),
    ) {
        activate_button(button, recipe, view, &mut selection, &mut queued);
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
    choice: Option<usize>,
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
    preview_parts: Option<(String, String, String, String)>,
    choices: [String; CHOICES.len()],
    default_choice: String,
    recipes: [String; 4],
    windows: [String; 16],
    buttons: [String; 6],
    last_key: Option<RenderKey>,
    /// Each line is formatted here first, then compared with what is shown.
    scratch: String,
}

fn three_fields(template: &str) -> Option<(String, String, String, String)> {
    let (start, rest) = template.split_once(PLACEHOLDER_A)?;
    let (middle, rest) = rest.split_once(PLACEHOLDER_B)?;
    let (last, end) = rest.split_once(PLACEHOLDER_C)?;
    Some((
        start.to_owned(),
        middle.to_owned(),
        last.to_owned(),
        end.to_owned(),
    ))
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
        self.progress_parts = three_fields(&prog);

        let idle = tr!(speech, "craft-idle-recipe", recipe = PLACEHOLDER_A);
        self.idle_recipe_parts = idle
            .split_once(PLACEHOLDER_A)
            .map(|(pre, suf)| (pre.to_owned(), suf.to_owned()));

        let prev = tr!(
            speech,
            "craft-preview",
            score = PLACEHOLDER_A,
            quality = PLACEHOLDER_B,
            purity = PLACEHOLDER_C
        );
        self.preview_parts = three_fields(&prev);
        self.default_choice = format!("7 {}", speech.label("craft-choice-default"));
        for (label, &(_, _, _, key)) in self.choices.iter_mut().zip(CHOICES) {
            *label = format!("7 {}", speech.label(key));
        }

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
        for (i, label) in self.buttons.iter_mut().enumerate() {
            // Stack the shortcut above each active step so the Japanese
            // labels still fit at the HUD's minimum type size.
            let separator = if i == 0 { " " } else { "\n" };
            *label = format!("{}{separator}{label}", i + 1);
        }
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

/// Sets `text` to `value`, and marks it changed only when it differs.
fn write_text(text: &mut Mut<Text>, value: &str, cap: usize) {
    reserve_at_least(&mut text.bypass_change_detection().0, cap);
    if text.0 != value {
        text.0.clear();
        text.0.push_str(value);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn refresh(
    data: PanelData,
    valley: Option<Res<Valley>>,
    controls: Option<Res<Controls>>,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut selection: ResMut<Selection>,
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
    let session = data.session();
    if !selection.follows(session, view) {
        selection.choice = None;
    }
    selection.recipe = view.active_recipe;
    selection.session = session;
    selection.elapsed = view.elapsed_ticks;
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
        choice: selection.choice,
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
            && match *button {
                StepButton::Step(CraftStep::Start) => !active,
                StepButton::Cycle => active && CHOICES.iter().any(|c| Some(c.0) == shown_recipe),
                StepButton::Step(_) => active,
            };
        vis.set_if_neq(if show {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }

    for (label, mut text) in &mut button_labels {
        let value = match label.0 {
            StepButton::Cycle => {
                if locale_changed || has_added {
                    let max_len = cache.choices.iter().map(String::len).max().unwrap_or(0);
                    reserve_at_least(
                        &mut text.bypass_change_detection().0,
                        max_len.max(cache.default_choice.len()),
                    );
                }
                selection
                    .choice
                    .map_or(&cache.default_choice, |i| &cache.choices[i])
                    .as_str()
            }
            StepButton::Step(step) if locale_changed || has_added => cache.button_label(step),
            _ => continue,
        };
        write_text(&mut text, value, value.len());
    }

    let (mut node, mut color) = fill.into_inner();
    let width = percent(f32::from(progress_pct));
    if node.width != width {
        node.width = width;
    }
    color.set_if_neq(BackgroundColor(tone(view)));

    let mut scratch = std::mem::take(&mut cache.scratch);
    for (line, mut text) in &mut lines {
        match line {
            Line::Title => {
                if locale_changed || has_added {
                    write_text(&mut text, &cache.title, cache.title.len());
                }
            }
            Line::Window => {
                let win = cache.window_label(view.window);
                write_text(&mut text, win, cache.max_window_len());
            }
            Line::Progress => {
                let recipe_name = shown_recipe
                    .map(|id| cache.recipes[recipe_index(id)].as_str())
                    .unwrap_or("");
                scratch.clear();
                if active {
                    if let Some((p0, p1, p2, p3)) = &cache.progress_parts {
                        let cap = p0.len()
                            + cache.max_recipe_len()
                            + p1.len()
                            + 3
                            + p2.len()
                            + 6
                            + p3.len();
                        reserve_at_least(&mut scratch, cap);
                        let _ = write!(
                            &mut scratch,
                            "{p0}{recipe_name}{p1}{progress_pct}{p2}{temp_c}{p3}"
                        );
                        write_text(&mut text, &scratch, cap);
                    }
                } else if let Some((pre, suf)) = &cache.idle_recipe_parts {
                    let cap = pre.len() + cache.max_recipe_len() + suf.len();
                    reserve_at_least(&mut scratch, cap);
                    let _ = write!(&mut scratch, "{pre}{recipe_name}{suf}");
                    write_text(&mut text, &scratch, cap);
                }
            }
            Line::Preview => {
                let preview_cap = cache
                    .preview_parts
                    .as_ref()
                    .map_or(0, |(p0, p1, p2, p3)| {
                        p0.len() + p1.len() + p2.len() + p3.len() + 9
                    })
                    .max(cache.preview_none.len());
                scratch.clear();
                reserve_at_least(&mut scratch, preview_cap);
                if let (Some(score), Some(p), Some((p0, p1, p2, p3))) = (
                    view.quality_preview,
                    view.purity_preview,
                    &cache.preview_parts,
                ) {
                    let item = quality(quantized_skill_level(score));
                    let _ = write!(&mut scratch, "{p0}{score}{p1}{item}{p2}{p}{p3}");
                } else {
                    scratch.push_str(&cache.preview_none);
                }
                write_text(&mut text, &scratch, preview_cap);
            }
        }
    }
    cache.scratch = scratch;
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
    use elnath_core::{
        BuildingKind, Maker, RegionId,
        craft_session::{
            Catalyst, CraftSession, CraftSessionConfig, DisciplineProcess, InputPurities,
            SessionStatus,
        },
    };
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

    fn button(app: &mut App, target: StepButton) -> Entity {
        let world = app.world_mut();
        world
            .query::<(Entity, &StepButton)>()
            .iter(world)
            .find(|(_, b)| **b == target)
            .unwrap()
            .0
    }

    fn press(app: &mut App, entity: Entity) {
        app.world_mut().trigger(PointerPress {
            entity,
            pointer: pointer(),
            button: PointerButton::Primary,
            hit: hit(),
            count: 1,
        });
    }

    fn click(app: &mut App, entity: Entity) {
        app.world_mut().trigger(PointerClick {
            entity,
            pointer: pointer(),
            button: PointerButton::Primary,
            hit: hit(),
            duration: Duration::from_millis(50),
            count: 1,
        });
    }

    fn activate(app: &mut App, target: StepButton) -> Option<RegionIntent> {
        let entity = button(app, target);
        assert_eq!(
            app.world().get::<Visibility>(entity),
            Some(&Visibility::Inherited)
        );
        press(app, entity);
        click(app, entity);
        app.world_mut().resource_mut::<QueuedIntent>().0.take()
    }

    #[test]
    fn keyboard_craft_uses_the_same_choices_and_actions_as_clicks() {
        use KeyCode::*;
        let mut app = super::super::tests::panel_app();
        let (idle, valley) = forge_journal(false);
        app.add_plugins(ButtonPlugin)
            .insert_resource(idle)
            .insert_resource(valley);
        register(&mut app);
        app.update();
        let key = |app: &mut App, code| {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(code);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
            app.world_mut().resource_mut::<QueuedIntent>().0.take()
        };
        assert_eq!(key(&mut app, Digit2), None);
        let start = key(&mut app, Digit1);
        assert!(matches!(
            start,
            Some(RegionIntent::CraftAction {
                step: CraftStep::Start,
                ..
            })
        ));
        assert_eq!(
            start,
            activate(&mut app, StepButton::Step(CraftStep::Start))
        );
        let (active, _) = forge_journal(true);
        app.insert_resource(active);
        app.update();
        assert_eq!(key(&mut app, Digit1), None);
        assert_eq!(key(&mut app, Digit7), None);
        assert!(app.world().resource::<Selection>().choice.is_some());
        for (code, step) in [Digit2, Digit3, Digit4, Digit5, Digit6]
            .into_iter()
            .zip(ACTIVE_STEPS)
        {
            let intent = key(&mut app, code);
            assert!(
                matches!(intent, Some(RegionIntent::CraftAction { step: actual, .. }) if actual == step)
            );
            assert_eq!(intent, activate(&mut app, StepButton::Step(step)));
        }
        key(&mut app, KeyX);
        assert_eq!(key(&mut app, Digit2), None);
    }

    #[test]
    fn craft_choices_queue_only_matching_steps_and_reset_across_sessions() {
        use super::super::tests::panel_app;
        use crate::live::tests::{lines, network_snapshot};
        use CraftStep::{Finish, Refine, Temper, Work};
        use StepButton::{Cycle, Step};
        use StepOption::{Quench, TargetTempDc};

        let mut app = panel_app();
        let mut snapshot = network_snapshot();
        snapshot.owner.mastery.mastery = MasteryView {
            active_recipe: Some(RECIPE_BLADE),
            status: Some(SessionStatus::Active),
            temp_dc: 8_400,
            elapsed_ticks: 50,
            ..default()
        };
        app.add_plugins(ButtonPlugin)
            .insert_resource(snapshot.clone());
        register(&mut app);
        app.update();

        let submit = |app: &mut App, recipe, step, option| {
            assert_eq!(
                activate(app, Step(step)),
                Some(RegionIntent::CraftAction {
                    recipe,
                    step,
                    option,
                    catalyst: Catalyst::None,
                })
            );
        };
        let choose = |app: &mut App, label: &str| {
            assert_eq!(activate(app, Cycle), None);
            app.update();
            assert!(lines(app).contains(label), "{label}");
        };
        let held = button(&mut app, Step(Work));
        press(&mut app, held);
        choose(&mut app, "840 C");
        click(&mut app, held);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        submit(&mut app, RECIPE_BLADE, Work, TargetTempDc(8_400));
        submit(&mut app, RECIPE_BLADE, Temper, StepOption::None);
        for (label, medium) in [
            ("water", QuenchMedium::Water),
            ("oil", QuenchMedium::EmulsionOil),
            ("Air", QuenchMedium::Air),
        ] {
            choose(&mut app, label);
            submit(&mut app, RECIPE_BLADE, Temper, Quench(medium));
        }
        choose(&mut app, "Default");
        submit(&mut app, RECIPE_BLADE, Temper, StepOption::None);
        choose(&mut app, "840 C");
        snapshot.owner.mastery.mastery = MasteryView::from(&craft_session(RECIPE_POT));
        snapshot.owner.mastery.mastery.elapsed_ticks = 50;
        app.insert_resource(snapshot.clone());
        app.update();
        submit(&mut app, RECIPE_POT, Work, StepOption::None);
        for (label, atmosphere) in [
            ("Oxidizing", KilnAtmosphere::Oxidizing),
            ("Neutral", KilnAtmosphere::Neutral),
            ("Reducing", KilnAtmosphere::Reducing),
        ] {
            choose(&mut app, label);
            submit(
                &mut app,
                RECIPE_POT,
                Refine,
                StepOption::KilnAtmosphere(atmosphere),
            );
            submit(&mut app, RECIPE_POT, Finish, StepOption::None);
        }
        snapshot.owner.mastery.mastery.elapsed_ticks = 0;
        app.insert_resource(snapshot);
        app.update();
        submit(&mut app, RECIPE_POT, Refine, StepOption::None);
        for (recipe, step, target, label) in [
            (RECIPE_HERBAL_TONIC, Work, 850, "85 C"),
            (RECIPE_WAYFARER_RATION, Temper, 780, "78 C"),
        ] {
            let mut snapshot = network_snapshot();
            snapshot.owner.mastery.mastery.active_recipe = Some(recipe);
            snapshot.owner.mastery.mastery.status = Some(SessionStatus::Active);
            app.insert_resource(snapshot);
            app.update();
            choose(&mut app, label);
            submit(&mut app, recipe, step, TargetTempDc(target));
        }
    }

    #[test]
    fn craft_press_pointer_isolation() {
        use super::super::tests::panel_app;
        use crate::live::tests::network_snapshot;

        #[derive(Clone, Copy, Debug)]
        enum Event {
            Cancel,
            Release,
            Click,
        }

        fn pointer_with_id(id: PointerId) -> Pointer {
            let mut pointer = pointer();
            pointer.id = id;
            pointer
        }

        fn click_from(app: &mut App, entity: Entity, id: PointerId) {
            app.world_mut().trigger(PointerClick {
                entity,
                pointer: pointer_with_id(id),
                button: PointerButton::Primary,
                hit: hit(),
                duration: Duration::from_millis(50),
                count: 1,
            });
        }

        // Count the queued intents, checking each one is the pressed step.
        fn drain(app: &mut App, case: &str) -> u8 {
            let Some(intent) = app.world_mut().resource_mut::<QueuedIntent>().0.take() else {
                return 0;
            };
            assert_eq!(
                intent,
                RegionIntent::CraftAction {
                    recipe: RECIPE_BLADE,
                    step: CraftStep::Temper,
                    option: StepOption::None,
                    catalyst: Catalyst::None,
                },
                "{case}"
            );
            1
        }

        let touch = PointerId::Touch(1);
        for (owner, foreign) in [(PointerId::Mouse, touch), (touch, PointerId::Mouse)] {
            for sender in [owner, foreign] {
                for event in [Event::Cancel, Event::Release, Event::Click] {
                    let case = format!("owner {owner:?}, sender {sender:?}, {event:?}");
                    let mut app = panel_app();
                    let mut snapshot = network_snapshot();
                    snapshot.owner.mastery.mastery = MasteryView {
                        active_recipe: Some(RECIPE_BLADE),
                        status: Some(SessionStatus::Active),
                        temp_dc: 8_400,
                        elapsed_ticks: 50,
                        ..default()
                    };
                    app.add_plugins(ButtonPlugin).insert_resource(snapshot);
                    register(&mut app);
                    app.update();

                    let entity = button(&mut app, StepButton::Step(CraftStep::Temper));
                    assert_eq!(
                        app.world().get::<Visibility>(entity),
                        Some(&Visibility::Inherited),
                        "{case}"
                    );
                    app.world_mut().trigger(PointerPress {
                        entity,
                        pointer: pointer_with_id(owner),
                        button: PointerButton::Primary,
                        hit: hit(),
                        count: 1,
                    });
                    match event {
                        Event::Cancel => app.world_mut().trigger(PointerCancel {
                            entity,
                            pointer: pointer_with_id(sender),
                            hit: hit(),
                        }),
                        Event::Release => app.world_mut().trigger(PointerRelease {
                            entity,
                            pointer: pointer_with_id(sender),
                            button: PointerButton::Primary,
                            hit: hit(),
                        }),
                        Event::Click => click_from(&mut app, entity, sender),
                    }
                    let injected = drain(&mut app, &case);
                    click_from(&mut app, entity, owner);
                    let first = drain(&mut app, &case);
                    click_from(&mut app, entity, owner);
                    let second = drain(&mut app, &case);

                    let expected = match (sender == owner, event) {
                        (true, Event::Cancel | Event::Release) => (0, 0, 0),
                        (true, Event::Click) => (1, 0, 0),
                        (false, _) => (0, 1, 0),
                    };
                    assert_eq!((injected, first, second), expected, "{case}");
                }
            }
        }
    }

    fn craft_session(recipe_id: RecipeId) -> CraftSession {
        CraftSession::start(
            CraftSessionConfig {
                recipe_id,
                maker_id: Maker::Actor(0),
                started_tick: 0,
                dedication_level: 0,
                input_purities: InputPurities::new(&[50, 50]).unwrap(),
                streak: 0,
                catalyst: Catalyst::None,
            },
            RulesRegistry::builtin(),
        )
        .unwrap()
    }

    #[test]
    fn craft_choices_execute_the_advertised_solver_phase() {
        use super::super::tests::panel_app;
        use crate::live::tests::{lines, network_snapshot};
        use CraftStep::{Temper, Work};
        use StepButton::{Cycle, Step};

        let rules = RulesRegistry::builtin();
        let mut app = panel_app();
        app.add_plugins(ButtonPlugin);
        register(&mut app);
        let show = |app: &mut App, session: &CraftSession| {
            let mut snapshot = network_snapshot();
            snapshot.owner.mastery.mastery = MasteryView::from(session);
            app.insert_resource(snapshot);
            app.update();
        };
        let choose = |app: &mut App, label: &str| {
            assert_eq!(activate(app, Cycle), None);
            app.update();
            assert!(lines(app).contains(label), "{label}");
        };
        let apply = |app: &mut App, session: &mut CraftSession, step, expected| {
            let Some(RegionIntent::CraftAction {
                recipe,
                option,
                step: queued,
                ..
            }) = activate(app, Step(step))
            else {
                panic!("missing craft step")
            };
            assert_eq!(
                (recipe, queued, option),
                (session.recipe_id, step, expected)
            );
            session.apply_step(queued, option, rules).unwrap();
        };

        let mut blade = craft_session(RECIPE_BLADE);
        show(&mut app, &blade);
        choose(&mut app, "840 C");
        choose(&mut app, "Default"); // Cold, but not hardened.
        for _ in 0..5 {
            blade.apply_step(Work, StepOption::None, rules).unwrap();
        }
        blade.tick(25);
        let mut boundary = MasteryView::from(&blade);
        boundary.temp_dc = 6_500;
        assert!(boundary.phase_allows(Temper, StepOption::Quench(QuenchMedium::Water)));
        assert!(!boundary.phase_allows(Temper, StepOption::TargetTempDc(2_550)));
        show(&mut app, &blade);
        choose(&mut app, "840 C");
        choose(&mut app, "Quench in water");
        apply(
            &mut app,
            &mut blade,
            Temper,
            StepOption::Quench(QuenchMedium::Water),
        );
        let DisciplineProcess::Smithing(hot) = blade.process else {
            unreachable!()
        };
        assert!(hot.quenching);
        assert_eq!(hot.quench_medium, Some(QuenchMedium::Water));

        // A snapshot can arrive after the press and before the next refresh.
        let held = button(&mut app, Step(Temper));
        press(&mut app, held);
        blade.tick(20);
        assert!(blade.temp_dc < 6_500);
        let mut snapshot = network_snapshot();
        snapshot.owner.mastery.mastery = MasteryView::from(&blade);
        app.insert_resource(snapshot);
        click(&mut app, held);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        app.update();
        assert!(lines(&mut app).contains("Default"));
        choose(&mut app, "840 C");
        choose(&mut app, "Default"); // Still quenching without martensite.

        blade.tick(100);
        assert_eq!(blade.temp_dc, 839);
        let DisciplineProcess::Smithing(cooled) = blade.process else {
            unreachable!()
        };
        assert!(!cooled.quenching && cooled.martensite_bp > 0);

        // Select once and refresh the owner view after every targeted pulse.
        show(&mut app, &blade);
        choose(&mut app, "840 C");
        choose(&mut app, "Reheat to 255 C");
        for (expected_dc, sweet) in [(1_439, false), (2_039, true), (2_550, true)] {
            apply(
                &mut app,
                &mut blade,
                Temper,
                StepOption::TargetTempDc(2_550),
            );
            assert_eq!(blade.temp_dc, expected_dc);
            show(&mut app, &blade);
            assert!(lines(&mut app).contains("Reheat to 255 C"));
            assert_eq!(MasteryView::from(&blade).is_sweet_window(), sweet);
        }

        let mut pot = craft_session(RECIPE_POT);
        show(&mut app, &pot);
        choose(&mut app, "Oxidizing kiln"); // Skip firing while Work shapes clay.
        let ambient = pot.temp_dc;
        for _ in 0..4 {
            apply(&mut app, &mut pot, Work, StepOption::None);
        }
        assert_eq!(pot.temp_dc, ambient);
        show(&mut app, &pot);
        choose(&mut app, "Neutral kiln");
        choose(&mut app, "Reducing kiln");
        choose(&mut app, "Default");
        choose(&mut app, "Fire to 1240 C");
        for _ in 0..6 {
            apply(&mut app, &mut pot, Work, StepOption::TargetTempDc(12_400));
            show(&mut app, &pot);
        }
        let DisciplineProcess::Pottery(fired) = pot.process else {
            unreachable!()
        };
        assert!(fired.firing);
        assert_eq!(pot.temp_dc, 12_400);
    }

    #[test]
    fn craft_score_and_quality_match_the_finished_item() {
        use super::super::tests::panel_app;
        use crate::live::tests::{lines, network_snapshot};

        let rules = RulesRegistry::builtin();
        let mut session = craft_session(RECIPE_POT);
        for _ in 0..4 {
            session
                .apply_step(CraftStep::Work, StepOption::None, rules)
                .unwrap();
        }
        session
            .apply_step(
                CraftStep::Refine,
                StepOption::KilnAtmosphere(KilnAtmosphere::Oxidizing),
                rules,
            )
            .unwrap();
        for _ in 0..5 {
            session
                .apply_step(CraftStep::Work, StepOption::None, rules)
                .unwrap();
        }
        session.tick(140);
        let (score, purity) = session.previews(rules).unwrap();
        let mut snapshot = network_snapshot();
        snapshot.owner.mastery.mastery = MasteryView {
            active_recipe: Some(RECIPE_POT),
            status: Some(SessionStatus::Active),
            quality_preview: Some(score),
            purity_preview: Some(purity),
            ..default()
        };
        let mut app = panel_app();
        app.insert_resource(snapshot);
        register(&mut app);
        app.update();
        let outcome = session.finish(rules).unwrap();
        let stored = outcome.item.provenance.unwrap().quality;
        assert_eq!((outcome.quality, stored), (77, 72));
        assert!(lines(&mut app).contains(&format!(
            "Score {}   Quality {stored}   Purity {}",
            outcome.quality, outcome.item.purity
        )));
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
            "Score {}   Quality {}   Purity {}",
            view.quality_preview.unwrap(),
            quality(quantized_skill_level(view.quality_preview.unwrap())),
            view.purity_preview.unwrap()
        )));
        assert!(text.contains(&app.world().resource::<Speech>().label(view.window_key())));
        super::super::tests::assert_steady(&mut app, refresh);
        let work = button(&mut app, StepButton::Step(CraftStep::Work));
        let start = button(&mut app, StepButton::Step(CraftStep::Start));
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
        let start = button(&mut app, StepButton::Step(CraftStep::Start));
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

        for (locale, expected_preview_prefix) in [("en-US", "Score "), ("ja-JP", "Tensu ")] {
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
                let entity = button(&mut app, StepButton::Step(step));
                assert!(
                    app.world().get::<ui_widgets::Button>(entity).is_some(),
                    "{locale} {step:?} must carry ui_widgets::Button"
                );
                let label_entity = app
                    .world_mut()
                    .query::<(Entity, &ButtonLabel)>()
                    .iter(app.world())
                    .find(|(_, lbl)| lbl.0 == StepButton::Step(step))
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

        let start_entity = button(&mut app, StepButton::Step(CraftStep::Start));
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

        let view = world
            .resource::<RegionJournal>()
            .sim()
            .owner_mastery(0)
            .unwrap()
            .mastery;
        for _ in 0..60 {
            world.resource_mut::<Selection>().cycle(view);
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "cycling options after warm-up"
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

    #[test]
    fn a_new_render_key_with_the_same_words_writes_no_text() {
        #[derive(Resource, Default)]
        struct Written(usize);
        fn record(changed: Query<(), Changed<Text>>, mut written: ResMut<Written>) {
            written.0 += changed.iter().count();
        }

        let (journal, valley) = forge_journal(true);
        let mut world = World::new();
        world.insert_resource(journal);
        world.insert_resource(valley);
        world.insert_resource(Controls::default());
        world.insert_resource(Speech::new("en-US"));
        world.init_resource::<Written>();
        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);
        let mut update = Schedule::default();
        update.add_systems((refresh, record).chain());
        update.run(&mut world);
        update.run(&mut world);

        let shown = |world: &mut World| -> Vec<String> {
            world
                .query::<&Text>()
                .iter(world)
                .map(|text| text.0.clone())
                .collect()
        };
        let before = shown(&mut world);
        assert!(before.iter().any(|text| !text.is_empty()));
        world.resource_mut::<Written>().0 = 0;
        // Cycling moves only the option button, never the three rows.
        let view = world
            .resource::<RegionJournal>()
            .sim()
            .owner_mastery(0)
            .unwrap()
            .mastery;
        world.resource_mut::<Selection>().cycle(view);
        let cycled = world.resource::<Selection>().choice.is_some();
        update.run(&mut world);
        let changed = shown(&mut world)
            .iter()
            .zip(&before)
            .filter(|(now, old)| now != old)
            .count();
        assert_eq!(changed, usize::from(cycled));
        assert_eq!(world.resource::<Written>().0, changed);
    }
}
