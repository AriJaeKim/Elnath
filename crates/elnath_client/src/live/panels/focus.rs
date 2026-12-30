//! Classes & Discipline Focus HUD panel (`P` toggle).
//!
//! Displays the player's current class, three active focus slots, and XP to the
//! next dedication level. Permanent (Tier 2+) class transitions require a second
//! explicit `Enter` press after displaying the permanent-loss warning. All
//! actions submit strictly through [`QueuedIntent`].
use super::{PanelData, PanelSession};
use crate::{
    dialogue::{Speech, tr},
    hud,
    live::{
        QueuedIntent,
        input_owner::{InputOwner, PanelId, resolve},
        sample,
    },
};
use bevy::{ecs::change_detection::Tick, prelude::*};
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
        .add_systems(
            PreUpdate,
            input.after(resolve).after(crate::stream).before(sample),
        )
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

fn input(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Res<InputOwner>,
    data: PanelData,
    mut previous: Local<PanelSession>,
    mut panel: ResMut<FocusPanel>,
    mut queued: ResMut<QueuedIntent>,
) {
    let session = data.session();
    if panel.pending_confirm.is_some() && !session.continues(*previous) {
        panel.pending_confirm = None;
    }
    *previous = session;
    let open = owner.owns(PanelId::Focus);
    if panel.open != open {
        panel.open = open;
        panel.pending_confirm = None;
        return;
    }
    if !open {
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
                let slots = data.mastery().map_or([None; MAX_FOCUS_SLOTS], |m| {
                    *m.progression.specialization.focus.slots()
                });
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
    /// What the row texts say now. They are left alone while closed.
    last_state: Option<PanelSnapshot>,
}

/// Whether `line` reads differently in `next` than in `prev`.
fn row_changed(line: &Line, prev: &PanelSnapshot, next: &PanelSnapshot) -> bool {
    let xp_of = |snapshot: &PanelSnapshot, id| {
        MVP_DISCIPLINES
            .iter()
            .position(|&known| known == id)
            .map(|i| snapshot.xp[i])
    };
    match *line {
        Line::Title | Line::Close | Line::FocusHeader | Line::XpHeader => false,
        Line::Class => prev.active_class != next.active_class,
        Line::Target => prev.target_class != next.target_class,
        Line::Notice => prev.pending_confirm.is_some() != next.pending_confirm.is_some(),
        Line::Slot(slot) => {
            prev.slots[slot] != next.slots[slot]
                || next.slots[slot].is_some_and(|id| xp_of(prev, id) != xp_of(next, id))
        }
        Line::Discipline(idx) => prev.xp[idx] != next.xp[idx],
    }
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

fn read_snapshot(panel: &FocusPanel, data: &PanelData) -> PanelSnapshot {
    let target_class = MVP_CLASSES[panel.class_cursor % MVP_CLASSES.len()];
    let (active_class, slots) = data.mastery().map_or((None, [None; MAX_FOCUS_SLOTS]), |m| {
        let spec = &m.progression.specialization;
        (spec.class_progress.active_class(), *spec.focus.slots())
    });
    let disciplines = match &data.online {
        Some(snapshot) => Some(&snapshot.owner.disciplines),
        None => data.journal.as_ref().and_then(|j| j.sim().disciplines(0)),
    };
    let xp = MVP_DISCIPLINES.map(|id| disciplines.map_or(0, |d| d.xp(id)));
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
    data: PanelData,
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

    if !panel.open {
        return;
    }

    let speech_tick = Some(speech.last_changed());
    // A new locale or new rows rewrite everything. Otherwise only moved rows.
    let rewrite = cache.speech_tick != speech_tick || !added.is_empty();
    let snapshot = read_snapshot(&panel, &data);
    let prev = cache.last_state.filter(|_| !rewrite);
    if prev == Some(snapshot) {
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
        if prev.is_some_and(|prev| !row_changed(line, &prev, &snapshot)) {
            continue;
        }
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
    cache.last_state = Some(snapshot);
}

#[cfg(test)]
pub(in crate::live) mod tests {
    use super::*;
    use crate::live::RegionJournal;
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

    pub(in crate::live) fn seeded_bladesmith_atlas() -> Atlas {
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
    fn online_focus_renders_and_cycles_the_owner_slots_and_rearms_after_reconnect() {
        use super::super::tests::{chord, panel_app};
        use crate::live::tests::network_snapshot;
        use KeyCode::*;

        let mut atlas = seeded_bladesmith_atlas();
        atlas
            .step(&[RegionIntent::AdvanceClass {
                class: CLASS_ARTISAN,
                confirm: false,
            }])
            .unwrap();
        atlas
            .step(&[RegionIntent::SetFocus {
                slot: 1,
                discipline: Some(DISCIPLINE_FORAGING),
            }])
            .unwrap();
        let sim = atlas.region([0, 0]).unwrap();
        let mut snapshot = network_snapshot();
        snapshot.owner.mastery = sim.owner_mastery(0).unwrap();
        snapshot.owner.disciplines = sim.disciplines(0).unwrap().clone();
        let mut app = panel_app();
        app.insert_resource(snapshot.clone());
        register(&mut app);
        chord(&mut app, &[Digit1, Enter]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        chord(&mut app, &[KeyP]);
        let text = lines(&mut app);
        assert!(
            text.contains("Class: Artisan (T1)") && text.contains("[2] Foraging"),
            "{text}"
        );
        super::super::tests::assert_steady(&mut app, refresh);
        chord(&mut app, &[Digit1, Digit3]);
        let expected = RegionIntent::SetFocus {
            slot: 0,
            discipline: Some(DISCIPLINE_SMITHING),
        };
        assert_eq!(app.world().resource::<QueuedIntent>().0, Some(expected));
        chord(&mut app, &[Backspace]);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(expected)
        );
        atlas.step(&[expected]).unwrap();
        snapshot.owner.mastery = atlas.region([0, 0]).unwrap().owner_mastery(0).unwrap();
        app.insert_resource(snapshot.clone());
        chord(&mut app, &[Tab]);
        assert!(lines(&mut app).contains("[1] Smithing   Lv 2   +4 XP to Lv 3"));
        chord(&mut app, &[Tab]);
        chord(&mut app, &[Enter]);
        assert_eq!(
            app.world().resource::<FocusPanel>().pending_confirm,
            Some(CLASS_BLADESMITH)
        );
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);

        snapshot.tick = 1;
        snapshot.owner.mastery.progression = default();
        app.insert_resource(snapshot);
        chord(&mut app, &[]);
        assert_eq!(app.world().resource::<FocusPanel>().pending_confirm, None);
        assert!(!lines(&mut app).contains("[1] Smithing"));
        chord(&mut app, &[Enter]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        chord(&mut app, &[Enter]);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::AdvanceClass {
                class: CLASS_BLADESMITH,
                confirm: true
            })
        );
        chord(&mut app, &[Enter]);
        chord(&mut app, &[KeyB, Enter]);
        assert_eq!(app.world().resource::<FocusPanel>().pending_confirm, None);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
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
        let slots = |app: &App| {
            *sim(app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization
                .focus
                .slots()
        };
        assert_eq!(slots(&app)[0], Some(DISCIPLINE_FORAGING));
        for (toggle, active) in [(true, true), (false, true), (true, false)] {
            if toggle {
                press(&mut app, F10);
            } else {
                app.world_mut()
                    .resource_mut::<crate::framing::PhotoCameraRig>()
                    .focal_mm = 90.;
            }
            tap(&mut app, Backspace);
            release(&mut app, F10);
            frame(&mut control, TICK_MS);
            let rig = app.world().resource::<crate::framing::PhotoCameraRig>();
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
        // Photo mode closed the panel, so clearing a slot needs it open again.
        tap(&mut app, Backspace);
        assert_eq!(slots(&app)[0], Some(DISCIPLINE_FORAGING));
        tap(&mut app, KeyP);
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

    #[test]
    fn xp_updates_rewrite_only_the_rows_that_read_differently() {
        use super::super::tests::{chord, panel_app};
        use crate::live::tests::network_snapshot;

        #[derive(Resource, Default)]
        struct Written(Vec<String>);
        fn record(changed: Query<&Line, Changed<Text>>, mut written: ResMut<Written>) {
            written.0.extend(changed.iter().map(|line| match line {
                Line::Slot(i) => format!("slot{i}"),
                Line::Discipline(i) => format!("xp{i}"),
                _ => "other".into(),
            }));
        }
        fn written(app: &mut App) -> Vec<String> {
            app.world_mut().resource_mut::<Written>().0.clear();
            app.update();
            let mut rows = app.world().resource::<Written>().0.clone();
            rows.sort();
            rows
        }

        let registry = RulesRegistry::builtin();
        let mut snapshot = network_snapshot();
        let mut app = panel_app();
        app.insert_resource(snapshot.clone());
        app.init_resource::<Written>().add_systems(Last, record);
        register(&mut app);
        chord(&mut app, &[KeyCode::KeyP]);
        app.update();
        assert!(written(&mut app).is_empty(), "settled");

        snapshot
            .owner
            .disciplines
            .practise(DISCIPLINE_COMBAT, 1, registry)
            .unwrap();
        app.insert_resource(snapshot.clone());
        let combat = MVP_DISCIPLINES
            .iter()
            .position(|&id| id == DISCIPLINE_COMBAT)
            .unwrap();
        assert_eq!(written(&mut app), [format!("xp{combat}")]);

        // Closed: nothing is written. Reopened: only what moved meanwhile.
        chord(&mut app, &[KeyCode::KeyP]);
        snapshot
            .owner
            .disciplines
            .practise(DISCIPLINE_FORAGING, 1, registry)
            .unwrap();
        app.insert_resource(snapshot.clone());
        assert!(written(&mut app).is_empty());
        app.world_mut().resource_mut::<Written>().0.clear();
        chord(&mut app, &[KeyCode::KeyP]);
        app.update();
        let foraging = MVP_DISCIPLINES
            .iter()
            .position(|&id| id == DISCIPLINE_FORAGING)
            .unwrap();
        assert_eq!(
            app.world().resource::<Written>().0,
            [format!("xp{foraging}")]
        );
        let text = lines(&mut app);
        assert!(text.contains(&discipline_label(
            app.world().resource::<Speech>(),
            DISCIPLINE_FORAGING
        )));
    }
}
