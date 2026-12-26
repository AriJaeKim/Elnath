//! Classes & Discipline Focus HUD panel (`P` toggle).
//!
//! Displays the player's current class, three active focus slots, and XP to the
//! next dedication level. Permanent (Tier 2+) class transitions require a second
//! explicit `Enter` press after displaying the permanent-loss warning. All
//! actions submit strictly through [`QueuedIntent`].
use crate::{
    customizer::Studio,
    dialogue::{Speech, tr},
    framing::PhotoCameraRig,
    hud,
    live::{QueuedIntent, RegionJournal, sample},
};
use bevy::{ecs::change_detection::Tick, input::InputSystems, prelude::*};
use elnath_core::{
    CLASS_ARTISAN, CLASS_BLADESMITH, CLASS_VANGUARD, ClassId, DISCIPLINE_ALCHEMY,
    DISCIPLINE_COMBAT, DISCIPLINE_FORAGING, DISCIPLINE_HAIRSTYLING, DISCIPLINE_SMITHING,
    DisciplineId, Disciplines, MVP_CLASSES, MVP_DISCIPLINES, RulesRegistry,
    specialization::{MAX_FOCUS_SLOTS, discipline_dedication_level, xp_to_next_dedication_level},
};
use elnath_sim::RegionIntent;

/// Warm coral for permanent-transition confirmation warnings; meets WCAG 2.1 AA
/// (>= 4.5:1) against [`hud::INK`].
const WARN: Color = Color::srgb_u8(255, 142, 110);

const PANEL_WIDTH: i32 = 456;
const PANEL_HEIGHT: i32 = 304;
const PANEL_BOTTOM: i32 = 240;
const PANEL_LEFT: i32 = 412;

#[derive(Resource, Default)]
pub(crate) struct FocusPanel {
    pub(crate) open: bool,
    pub(crate) class_cursor: usize,
    pub(crate) slot_cursor: usize,
    pub(crate) pending_confirm: Option<ClassId>,
}

#[derive(Component)]
struct Plate;

#[derive(Component)]
enum Line {
    Title,
    Close,
    Class,
    Target,
    Notice,
    FocusHeader,
    Slot(usize),
    XpHeader,
    Discipline(usize),
}

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.init_resource::<FocusPanel>()
        .add_systems(Startup, spawn)
        .add_systems(PreUpdate, input.after(InputSystems).before(sample))
        .add_systems(Update, refresh.before(hud::fit));
}

fn spawn(mut commands: Commands) {
    commands
        .spawn((
            hud::panel(
                PANEL_WIDTH,
                PANEL_HEIGHT,
                PANEL_BOTTOM,
                Val::Auto,
                px(PANEL_LEFT),
                hud::AQUA,
            ),
            Plate,
            GlobalZIndex(45),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            p.spawn((hud::row("", 16., hud::LIME, [14, 10], 320), Line::Title));
            p.spawn((hud::row("", 14., hud::AQUA, [344, 12], 96), Line::Close));
            p.spawn((hud::row("", 14., Color::WHITE, [14, 36], 426), Line::Class));
            p.spawn((hud::row("", 14., hud::AQUA, [14, 58], 426), Line::Target));
            p.spawn((hud::row("", 14., Color::WHITE, [14, 80], 426), Line::Notice));
            p.spawn((
                hud::row("", 14., hud::LIME, [14, 108], 426),
                Line::FocusHeader,
            ));
            for slot in 0..MAX_FOCUS_SLOTS {
                p.spawn((
                    hud::row("", 14., Color::WHITE, [14, 130 + slot as i32 * 22], 426),
                    Line::Slot(slot),
                ));
            }
            p.spawn((hud::row("", 14., hud::LIME, [14, 204], 426), Line::XpHeader));
            for (idx, pos, width, color) in [
                (0, [14, 226], 206, Color::WHITE),
                (1, [232, 226], 208, Color::WHITE),
                (2, [14, 248], 206, Color::WHITE),
                (3, [232, 248], 208, Color::WHITE),
                (4, [14, 270], 426, hud::AQUA),
            ] {
                p.spawn((hud::row("", 13.5, color, pos, width), Line::Discipline(idx)));
            }
        });
}

/// Next legal discipline for `slot`, skipping disciplines already active in
/// other focus slots and cycling cleanly back to `None`.
fn next_focus_discipline(
    slots: [Option<DisciplineId>; MAX_FOCUS_SLOTS],
    slot: usize,
) -> Option<DisciplineId> {
    let mut cycle: [Option<DisciplineId>; MVP_DISCIPLINES.len() + 1] =
        [None; MVP_DISCIPLINES.len() + 1];
    for (i, &id) in MVP_DISCIPLINES.iter().enumerate() {
        cycle[i] = Some(id);
    }
    let current = slots.get(slot).copied().flatten();
    let start = cycle
        .iter()
        .position(|&candidate| candidate == current)
        .map_or(0, |idx| idx + 1);
    for offset in 0..cycle.len() {
        let candidate = cycle[(start + offset) % cycle.len()];
        let duplicate = candidate.is_some_and(|id| {
            slots
                .iter()
                .enumerate()
                .any(|(idx, &other)| idx != slot && other == Some(id))
        });
        if !duplicate {
            return candidate;
        }
    }
    None
}

fn current_focus_slots(journal: Option<&RegionJournal>) -> [Option<DisciplineId>; MAX_FOCUS_SLOTS] {
    journal
        .and_then(|j| j.sim().owner_mastery(0))
        .map_or([None; MAX_FOCUS_SLOTS], |m| {
            *m.progression.specialization.focus.slots()
        })
}

fn input(
    keys: Res<ButtonInput<KeyCode>>,
    studio: Res<Studio>,
    photo: Option<Res<PhotoCameraRig>>,
    journal: Option<Res<RegionJournal>>,
    mut panel: ResMut<FocusPanel>,
    mut queued: ResMut<QueuedIntent>,
) {
    if studio.open || keys.just_pressed(KeyCode::KeyK) {
        if panel.open || panel.pending_confirm.is_some() {
            panel.open = false;
            panel.pending_confirm = None;
        }
        return;
    }
    // Photo mode toggles in Update, after this PreUpdate input pass. Reserve
    // the transition frame too, and leave the loadout open for the return.
    if photo.is_some_and(|rig| rig.active || keys.just_pressed(KeyCode::F10)) {
        return;
    }
    if keys.just_pressed(KeyCode::KeyP) {
        panel.open = !panel.open;
        panel.pending_confirm = None;
        return;
    }
    if !panel.open {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        panel.open = false;
        panel.pending_confirm = None;
        return;
    }
    if keys.just_pressed(KeyCode::Tab) {
        panel.class_cursor = (panel.class_cursor + 1) % MVP_CLASSES.len();
        panel.pending_confirm = None;
        return;
    }
    if keys.just_pressed(KeyCode::Enter) {
        let target = MVP_CLASSES[panel.class_cursor % MVP_CLASSES.len()];
        let permanent = RulesRegistry::builtin()
            .class(target)
            .is_some_and(|def| def.tier >= 2);
        if permanent {
            if panel.pending_confirm == Some(target) {
                if queued.0.is_none() {
                    queued.0 = Some(RegionIntent::AdvanceClass {
                        class: target,
                        confirm: true,
                    });
                    panel.pending_confirm = None;
                }
            } else {
                // First press arms the permanent-loss warning without submitting.
                panel.pending_confirm = Some(target);
            }
        } else {
            panel.pending_confirm = None;
            if queued.0.is_none() {
                queued.0 = Some(RegionIntent::AdvanceClass {
                    class: target,
                    confirm: false,
                });
            }
        }
        return;
    }
    for (slot, key) in [
        (0usize, KeyCode::Digit1),
        (1usize, KeyCode::Digit2),
        (2usize, KeyCode::Digit3),
    ] {
        if keys.just_pressed(key) {
            panel.slot_cursor = slot;
            panel.pending_confirm = None;
            if queued.0.is_none() {
                let slots = current_focus_slots(journal.as_deref());
                let discipline = next_focus_discipline(slots, slot);
                queued.0 = Some(RegionIntent::SetFocus {
                    slot: slot as u8,
                    discipline,
                });
            }
            return;
        }
    }
    if keys.just_pressed(KeyCode::Backspace) {
        panel.pending_confirm = None;
        if queued.0.is_none() {
            queued.0 = Some(RegionIntent::SetFocus {
                slot: panel.slot_cursor as u8,
                discipline: None,
            });
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PanelSnapshot {
    active_class: Option<ClassId>,
    target_class: ClassId,
    pending_confirm: Option<ClassId>,
    slots: [Option<DisciplineId>; MAX_FOCUS_SLOTS],
    xp: [u32; MVP_DISCIPLINES.len()],
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    last_open: Option<bool>,
    last_state: Option<PanelSnapshot>,
}

fn class_label(speech: &Speech, id: ClassId) -> String {
    let key = match id {
        CLASS_VANGUARD => "focus-class-vanguard",
        CLASS_ARTISAN => "focus-class-artisan",
        CLASS_BLADESMITH => "focus-class-bladesmith",
        _ => "focus-class-none",
    };
    let name = speech.label(key);
    let tier = RulesRegistry::builtin().class(id).map_or(0, |def| def.tier);
    tr!(speech, "focus-class-tier", name = name, tier = tier)
}

fn discipline_label(speech: &Speech, id: DisciplineId) -> String {
    speech.label(match id {
        DISCIPLINE_FORAGING => "focus-discipline-foraging",
        DISCIPLINE_SMITHING => "focus-discipline-smithing",
        DISCIPLINE_ALCHEMY => "focus-discipline-alchemy",
        DISCIPLINE_COMBAT => "focus-discipline-combat",
        DISCIPLINE_HAIRSTYLING => "focus-discipline-hairstyling",
        _ => "focus-class-none",
    })
}

fn xp_progress_label(speech: &Speech, xp: u32, level: u8, compact: bool) -> String {
    match xp_to_next_dedication_level(xp) {
        Some(needed) if compact => tr!(speech, "focus-xp-short", xp = needed),
        Some(needed) => tr!(
            speech,
            "focus-xp-next",
            xp = needed,
            level = level.saturating_add(1)
        ),
        None => speech.label("focus-xp-max"),
    }
}

fn read_snapshot(panel: &FocusPanel, journal: Option<&RegionJournal>) -> PanelSnapshot {
    let target_class = MVP_CLASSES[panel.class_cursor % MVP_CLASSES.len()];
    let (active_class, slots, xp) = match journal {
        Some(journal) => {
            let sim = journal.sim();
            let (active_class, slots) =
                sim.owner_mastery(0)
                    .map_or((None, [None; MAX_FOCUS_SLOTS]), |m| {
                        let spec = &m.progression.specialization;
                        (spec.class_progress.active_class(), *spec.focus.slots())
                    });
            let disciplines = sim.disciplines(0);
            let mut xp = [0u32; MVP_DISCIPLINES.len()];
            for (i, &id) in MVP_DISCIPLINES.iter().enumerate() {
                xp[i] = disciplines.map_or(0, |d| d.xp(id));
            }
            (active_class, slots, xp)
        }
        None => (None, [None; MAX_FOCUS_SLOTS], [0u32; MVP_DISCIPLINES.len()]),
    };
    PanelSnapshot {
        active_class,
        target_class,
        pending_confirm: panel.pending_confirm,
        slots,
        xp,
    }
}

fn refresh(
    panel: Res<FocusPanel>,
    journal: Option<Res<RegionJournal>>,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut plate: Single<&mut Visibility, With<Plate>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text, &mut TextColor)>,
) {
    let want_vis = if panel.open {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    plate.set_if_neq(want_vis);

    let speech_tick = Some(speech.last_changed());
    let locale_changed = cache.speech_tick != speech_tick;
    let has_added = !added.is_empty();

    if !panel.open {
        if !locale_changed && !has_added && cache.last_open == Some(false) {
            return;
        }
        cache.last_open = Some(false);
        return;
    }

    let snapshot = read_snapshot(&panel, journal.as_deref());
    if !locale_changed
        && !has_added
        && cache.last_open == Some(true)
        && cache.last_state == Some(snapshot)
    {
        return;
    }

    let registry = RulesRegistry::builtin();
    let mut disciplines = Disciplines::default();
    for (i, &id) in MVP_DISCIPLINES.iter().enumerate() {
        if snapshot.xp[i] > 0 {
            let _ = disciplines.practise(id, snapshot.xp[i], registry);
        }
    }

    let current_class_text = match snapshot.active_class {
        Some(id) => tr!(
            speech,
            "focus-class-current",
            class = class_label(&speech, id)
        ),
        None => tr!(
            speech,
            "focus-class-current",
            class = speech.label("focus-class-none")
        ),
    };
    let target_permanent = registry
        .class(snapshot.target_class)
        .is_some_and(|def| def.tier >= 2);
    let target_key = if target_permanent {
        "focus-class-target-permanent"
    } else {
        "focus-class-target"
    };
    let target_text = tr!(
        speech,
        target_key,
        class = class_label(&speech, snapshot.target_class)
    );
    let warning_active = snapshot.pending_confirm.is_some();
    let notice_text = if warning_active {
        speech.label("focus-confirm-warning")
    } else {
        speech.label("focus-keys-hint")
    };
    let notice_color = if warning_active { WARN } else { Color::WHITE };

    for (line, mut text, mut color) in &mut lines {
        let next_value = match *line {
            Line::Title => speech.label("focus-panel-title"),
            Line::Close => speech.label("focus-panel-close"),
            Line::Class => current_class_text.clone(),
            Line::Target => target_text.clone(),
            Line::Notice => {
                color.set_if_neq(TextColor(notice_color));
                notice_text.clone()
            }
            Line::FocusHeader => speech.label("focus-panel-header"),
            Line::Slot(slot) => match snapshot.slots[slot] {
                Some(id) => {
                    let xp = disciplines.xp(id);
                    let level = discipline_dedication_level(&disciplines, id, registry);
                    tr!(
                        speech,
                        "focus-slot-filled",
                        slot = slot + 1,
                        name = discipline_label(&speech, id),
                        level = level,
                        xp = xp_progress_label(&speech, xp, level, false)
                    )
                }
                None => tr!(speech, "focus-slot-empty", slot = slot + 1),
            },
            Line::XpHeader => speech.label("focus-xp-header"),
            Line::Discipline(idx) => {
                let id = MVP_DISCIPLINES[idx];
                let xp = snapshot.xp[idx];
                let level = discipline_dedication_level(&disciplines, id, registry);
                let compact = idx < 4;
                tr!(
                    speech,
                    "focus-discipline-row",
                    name = discipline_label(&speech, id),
                    level = level,
                    xp = xp_progress_label(&speech, xp, level, compact)
                )
            }
        };
        if text.0 != next_value {
            text.0 = next_value;
        }
    }

    cache.speech_tick = speech_tick;
    cache.last_open = Some(true);
    cache.last_state = Some(snapshot);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::tests::{client_in, frame, lines, press, sim};
    use elnath_sim::{Atlas, Crafter, seal};

    const TICK_MS: u64 = 17;

    fn release(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    fn tap(app: &mut App, key: KeyCode) {
        press(app, key);
        frame(app, TICK_MS);
        release(app, key);
    }

    fn living_client(locale: &str) -> App {
        let mut app = client_in(locale);
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        app.insert_resource(RegionJournal::new(atlas));
        frame(&mut app, 0);
        app
    }

    fn seeded_bladesmith_atlas() -> Atlas {
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        let saved = atlas.save().unwrap();
        let raw_str = std::str::from_utf8(&saved).unwrap();
        let payload = &raw_str[68..raw_str.len() - 1];

        let reg = RulesRegistry::builtin();
        let mut disciplines = Disciplines::default();
        disciplines.practise(DISCIPLINE_SMITHING, 5, reg).unwrap();
        disciplines.practise(DISCIPLINE_COMBAT, 2, reg).unwrap();
        let mut val = serde_json::to_value(Crafter::default()).unwrap();
        val["disciplines"] = serde_json::to_value(&disciplines).unwrap();
        let seeded: Crafter = serde_json::from_value(val).unwrap();

        let orig = serde_json::to_string(&Crafter::default()).unwrap();
        let populated = serde_json::to_string(&seeded).unwrap();
        assert!(payload.contains(&orig));
        let replaced = payload.replacen(&orig, &populated, 1);
        let raw = serde_json::value::RawValue::from_string(replaced).unwrap();
        let resealed = seal(&raw, 0).unwrap().1;
        Atlas::restore(elnath_worldgen::generate, &resealed).unwrap()
    }

    fn panel_visible(app: &mut App) -> bool {
        let world = app.world_mut();
        *world
            .query_filtered::<&Visibility, With<Plate>>()
            .single(world)
            .unwrap()
            != Visibility::Hidden
    }

    #[test]
    fn photo_reset_never_records_a_focus_change_even_on_the_toggle_frame() {
        use KeyCode::*;
        let equipped = || {
            let mut app = living_client("en-US");
            crate::framing::register(&mut app);
            tap(&mut app, KeyP);
            tap(&mut app, Digit1);
            app
        };
        let mut control = equipped();
        let mut app = equipped();
        let slots = |app: &App| current_focus_slots(Some(app.world().resource::<RegionJournal>()));
        assert_eq!(slots(&app)[0], Some(DISCIPLINE_FORAGING));
        for (toggle, active) in [(true, true), (false, true), (true, false)] {
            if toggle {
                press(&mut app, F10);
            } else {
                app.world_mut().resource_mut::<PhotoCameraRig>().focal_mm = 90.;
            }
            tap(&mut app, Backspace);
            release(&mut app, F10);
            frame(&mut control, TICK_MS);
            let rig = app.world().resource::<PhotoCameraRig>();
            assert_eq!(rig.active, active);
            assert_eq!(rig.focal_mm, crate::framing::PHOTO_DEFAULT_FOCAL_MM);
            assert_eq!(slots(&app), slots(&control));
            assert_eq!(sim(&app).tick(), sim(&control).tick());
            assert_eq!(sim(&app).digest().unwrap(), sim(&control).digest().unwrap());
            assert_eq!(
                app.world().resource::<RegionJournal>().changes,
                control.world().resource::<RegionJournal>().changes
            );
        }
        tap(&mut app, Backspace);
        assert_eq!(slots(&app)[0], None);
    }

    #[test]
    fn focus_panel_submits_through_the_journal() {
        let mut app = living_client("en-US");
        app.insert_resource(RegionJournal::new(seeded_bladesmith_atlas()));
        frame(&mut app, TICK_MS);

        // Panel starts hidden.
        assert!(!panel_visible(&mut app));

        // Toggle open with P; shows current class (None), 3 empty slots, and XP to next level.
        tap(&mut app, KeyCode::KeyP);
        assert!(panel_visible(&mut app));
        let text = lines(&mut app);
        assert!(text.contains("FOCUS LOADOUT"), "{text}");
        assert!(text.contains("Class: None"), "{text}");
        assert!(text.contains("[1] ---"), "{text}");
        assert!(text.contains("[2] ---"), "{text}");
        assert!(text.contains("[3] ---"), "{text}");
        assert!(text.contains("Smithing Lv 2"), "{text}");
        assert!(text.contains("Combat Lv 1"), "{text}");

        // Pressing Enter submits Tier-1 Vanguard through QueuedIntent -> RegionJournal.
        tap(&mut app, KeyCode::Enter);
        assert!(app.world().resource::<QueuedIntent>().0.is_none());
        assert_eq!(
            sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .class_progress
                .active_class(),
            Some(CLASS_VANGUARD)
        );
        assert!(lines(&mut app).contains("Class: Vanguard (T1)"));

        // Pressing Digit1 and Digit2 equips focus slots 0 and 1 through QueuedIntent.
        tap(&mut app, KeyCode::Digit1);
        tap(&mut app, KeyCode::Digit2);
        assert_eq!(
            *sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .focus
                .slots(),
            [Some(DISCIPLINE_FORAGING), Some(DISCIPLINE_SMITHING), None]
        );
        let text = lines(&mut app);
        assert!(
            text.contains("[1] Foraging   Lv 0   +2 XP to Lv 1"),
            "{text}"
        );
        assert!(
            text.contains("[2] Smithing   Lv 2   +4 XP to Lv 3"),
            "{text}"
        );

        // Backspace clears the last-selected slot (slot 1).
        tap(&mut app, KeyCode::Backspace);
        assert_eq!(
            *sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .focus
                .slots(),
            [Some(DISCIPLINE_FORAGING), None, None]
        );

        // Switch to Tier-1 Artisan (Tab -> Artisan, Enter).
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::Enter);
        assert_eq!(
            sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .class_progress
                .active_class(),
            Some(CLASS_ARTISAN)
        );

        // Advance cursor to Tier-2 Bladesmith (permanent).
        tap(&mut app, KeyCode::Tab);
        assert!(lines(&mut app).contains("Next: Bladesmith (T2) [Permanent]"));

        // First Enter press shows permanent-loss warning and MUST NOT submit confirm: true.
        tap(&mut app, KeyCode::Enter);
        assert_eq!(
            app.world().resource::<FocusPanel>().pending_confirm,
            Some(CLASS_BLADESMITH)
        );
        assert!(app.world().resource::<QueuedIntent>().0.is_none());
        assert_eq!(
            sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .class_progress
                .active_class(),
            Some(CLASS_ARTISAN)
        );
        assert!(lines(&mut app).contains("PERMANENT: Locks T1 switch. Press ENTER again."));

        // Second explicit Enter press submits AdvanceClass { confirm: true } and commits Bladesmith.
        tap(&mut app, KeyCode::Enter);
        assert_eq!(app.world().resource::<FocusPanel>().pending_confirm, None);
        assert_eq!(
            sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .class_progress
                .active_class(),
            Some(CLASS_BLADESMITH)
        );
        assert!(lines(&mut app).contains("Class: Bladesmith (T2)"));

        // Opening the customizer closes the focus panel cleanly.
        tap(&mut app, KeyCode::KeyK);
        assert!(!panel_visible(&mut app));
    }

    #[test]
    fn focus_panel_renders_ja_jp_and_skips_staged_qa() {
        let mut app = living_client("ja-JP");
        tap(&mut app, KeyCode::KeyP);
        assert!(panel_visible(&mut app));
        let text = lines(&mut app);
        assert!(text.contains("SHUUCHUU WAKU"), "{text}");
        assert!(text.contains("YUUKOU NA GINOU"), "{text}");
        assert!(text.contains("Kurasu: Nashi"), "{text}");

        // QA suites run without spawning the focus panel.
        let mut qa = App::new();
        qa.insert_resource(crate::qa::Suite::new("traveler.vrm".into()));
        register(&mut qa);
        qa.update();
        let mut plates = qa.world_mut().query::<&Plate>();
        assert_eq!(plates.iter(qa.world()).count(), 0);
    }

    #[test]
    fn steady_state_focus_refresh_allocates_zero_heap() {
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

        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();

        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(FocusPanel {
            open: true,
            ..Default::default()
        });
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());

        update.run(&mut world);
        update.run(&mut world);

        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "steady-state focus::refresh must allocate 0 heap"
        );
    }
}
