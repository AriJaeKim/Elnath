//! Resolve keyboard and pointer ownership once, before picking and fixed ticks.
//! Studio and Photo actually toggle later in Update. Both the outgoing and
//! incoming mode reserve their transition frame, including the closing edge.
use super::{Controls, QueuedIntent};
use crate::input::{MenuAction, PadState};
use crate::{customizer::Studio, framing::PhotoCameraRig, smoke::Capture};
use bevy::{input::InputSystems, picking::PickingSystems, prelude::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PanelId {
    Focus,
    Plots,
    Civics,
    Forge,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Owner {
    Studio,
    Photo,
    InteractivePanel(PanelId),
    #[default]
    Gameplay,
}

#[derive(Resource, Default)]
pub(crate) struct InputOwner {
    current: Owner,
    generation: u64,
    leaving_panel: bool,
}

impl InputOwner {
    pub(crate) fn civics(&self) -> bool {
        self.owns(PanelId::Civics)
    }

    pub(crate) fn gameplay(&self) -> bool {
        self.current == Owner::Gameplay && !self.leaving_panel
    }

    pub(crate) fn photo(&self) -> bool {
        self.current == Owner::Photo
    }

    pub(super) fn gameplay_generation(&self) -> Option<u64> {
        self.gameplay().then_some(self.generation)
    }

    pub(super) fn owns(&self, panel: PanelId) -> bool {
        self.current == Owner::InteractivePanel(panel)
    }

    fn next(
        &self,
        keys: &ButtonInput<KeyCode>,
        studio: bool,
        photo: bool,
        captured: bool,
        pad: Option<&PadState>,
    ) -> Owner {
        use KeyCode::*;
        // Profile captures open Studio with K while the script holds F.
        if captured {
            return Owner::Gameplay;
        }
        if studio || (keys.just_pressed(KeyK) && !keys.just_pressed(Escape)) {
            return Owner::Studio;
        }
        if photo || (keys.just_pressed(F10) && !keys.just_pressed(Escape)) {
            return Owner::Photo;
        }
        if (self.owns(PanelId::Plots) && keys.just_pressed(Escape))
            || (self.civics()
                && (keys.just_pressed(Escape)
                    || pad.is_some_and(|p| p.lost || p.menu_pressed(MenuAction::Cancel))))
        {
            return Owner::Gameplay;
        }
        // Simultaneous toggles have a fixed priority, independent of ECS order.
        for (key, panel) in [
            (KeyB, PanelId::Civics),
            (KeyY, PanelId::Plots),
            (KeyP, PanelId::Focus),
            (KeyX, PanelId::Forge),
        ] {
            if keys.just_pressed(key)
                || (panel == PanelId::Civics
                    && pad.is_some_and(|p| p.menu_pressed(MenuAction::Toggle)))
            {
                return if self.owns(panel) {
                    Owner::Gameplay
                } else {
                    Owner::InteractivePanel(panel)
                };
            }
        }
        match self.current {
            Owner::InteractivePanel(PanelId::Focus | PanelId::Forge)
                if keys.just_pressed(Escape) =>
            {
                Owner::Gameplay
            }
            Owner::InteractivePanel(_) => self.current,
            _ => Owner::Gameplay,
        }
    }
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<InputOwner>().add_systems(
        PreUpdate,
        resolve.after(InputSystems).before(PickingSystems::Hover),
    );
}

pub(crate) fn resolve(
    (keys, pad): (Res<ButtonInput<KeyCode>>, Option<Res<PadState>>),
    studio: Res<Studio>,
    photo: Option<Res<PhotoCameraRig>>,
    capture: Option<Res<Capture>>,
    mut owner: ResMut<InputOwner>,
    mut queued: ResMut<QueuedIntent>,
    mut controls: ResMut<Controls>,
) {
    let next = owner.next(
        &keys,
        studio.open,
        photo.is_some_and(|rig| rig.active),
        capture.is_some(),
        pad.as_deref(),
    );
    owner.leaving_panel = next == Owner::Gameplay
        && match owner.current {
            Owner::InteractivePanel(PanelId::Civics | PanelId::Plots) => true,
            Owner::InteractivePanel(PanelId::Forge | PanelId::Focus) => {
                keys.just_pressed(KeyCode::Escape)
            }
            _ => false,
        };
    if next != owner.current {
        owner.current = next;
        owner.generation = owner.generation.wrapping_add(1);
        // A short render frame may have buffered an action in either slot
        // without running a fixed tick. Never submit it for the next owner.
        queued.0 = None;
        controls.queued = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::{
        RegionJournal,
        panels::{
            civics::CivicsPanel,
            craft::tests::forge_journal,
            focus::{FocusPanel, tests::seeded_bladesmith_atlas},
            forge::ForgePanel,
            plots::PlotsPanelState,
        },
        tests::{client, frame, press, sim},
    };
    use KeyCode::*;
    use bevy::{
        camera::RenderTarget,
        picking::{
            backend::HitData,
            events::{Pointer, PointerCancel, PointerClick, PointerPress, PointerRelease},
            pointer::{Location, PointerButton, PointerId},
        },
        ui_widgets::Button,
    };
    use elnath_core::CLASS_BLADESMITH;
    use elnath_sim::RegionIntent;

    #[test]
    fn escape_preempts_panel_chords_from_civics_and_plots() {
        const G: Owner = Owner::Gameplay;
        const C: Owner = Owner::InteractivePanel(PanelId::Civics);
        const Y: Owner = Owner::InteractivePanel(PanelId::Plots);
        const P: Owner = Owner::InteractivePanel(PanelId::Focus);
        const X: Owner = Owner::InteractivePanel(PanelId::Forge);

        for mask in 0..16 {
            // Columns follow the starting owners G, C, Y, P, X.
            let (plain, escaped) = match mask {
                0 => ([G, C, Y, P, X], [G, G, G, G, G]),
                1 => ([X, X, X, X, G], [X, G, G, X, G]),
                2..=3 => ([P, P, P, G, P], [P, G, G, G, P]),
                4..=7 => ([Y, Y, G, Y, Y], [Y, G, G, Y, Y]),
                _ => ([C, G, C, C, C], [C, G, G, C, C]),
            };
            for with_escape in [false, true] {
                let expected = if with_escape { escaped } else { plain };
                for (current, want) in [G, C, Y, P, X].into_iter().zip(expected) {
                    for reversed in [false, true] {
                        let owner = InputOwner {
                            current,
                            ..InputOwner::default()
                        };
                        let mut keys = ButtonInput::<KeyCode>::default();
                        let mut presses = [
                            (mask & 8 != 0, KeyB),
                            (mask & 4 != 0, KeyY),
                            (mask & 2 != 0, KeyP),
                            (mask & 1 != 0, KeyX),
                            (with_escape, Escape),
                        ];
                        if reversed {
                            presses.reverse();
                        }
                        for (active, key) in presses {
                            if active {
                                keys.press(key);
                            }
                        }
                        assert_eq!(
                            owner.next(&keys, false, false, false, None),
                            want,
                            "{mask:04b} {current:?} with_escape={with_escape} reversed={reversed}"
                        );
                    }
                }
            }
        }
    }

    fn photo_client() -> App {
        let mut app = client();
        crate::framing::register(&mut app);
        app
    }

    fn reduced(app: &App) -> bool {
        app.world().resource::<PhotoCameraRig>().reduce_motion
    }

    #[test]
    fn f11_changes_reduced_motion_only_while_play_or_photo_owns_the_keys() {
        for (open, panel) in [
            (KeyB, PanelId::Civics),
            (KeyY, PanelId::Plots),
            (KeyP, PanelId::Focus),
            (KeyX, PanelId::Forge),
        ] {
            let mut app = photo_client();
            chord(&mut app, &[F11]);
            assert!(reduced(&app));
            // The opening frame, the open panel and its Escape frame ignore F11.
            chord(&mut app, &[open, F11]);
            assert!(app.world().resource::<InputOwner>().owns(panel));
            chord(&mut app, &[F11]);
            chord(&mut app, &[Escape, F11]);
            assert!(reduced(&app), "{panel:?}");
            chord(&mut app, &[F11]);
            assert!(!reduced(&app), "{panel:?}");
            assert_empty(&app);
        }

        let mut app = photo_client();
        // The customizer ignores it from the frame K opens it to the one that closes it.
        chord(&mut app, &[KeyK, F11]);
        assert!(app.world().resource::<Studio>().open);
        chord(&mut app, &[F11]);
        chord(&mut app, &[KeyK, F11]);
        assert!(!app.world().resource::<Studio>().open && !reduced(&app));
        // Photo mode takes it, and leaving Photo keeps the choice.
        chord(&mut app, &[F10]);
        assert!(app.world().resource::<PhotoCameraRig>().active);
        chord(&mut app, &[F11]);
        assert!(reduced(&app));
        chord(&mut app, &[F10]);
        assert!(!app.world().resource::<PhotoCameraRig>().active && reduced(&app));
        // Holding the key is one press.
        press(&mut app, F11);
        for _ in 0..3 {
            frame(&mut app, 0);
            assert!(!reduced(&app));
        }
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        // A capture owns play, and still ignores the key.
        app.insert_resource(Capture::marker());
        chord(&mut app, &[F11]);
        assert!(app.world().resource::<InputOwner>().gameplay() && !reduced(&app));
        assert_empty(&app);
    }

    #[test]
    fn f11_waits_when_f12_takes_a_photo_on_the_same_frame() {
        let mut app = photo_client();
        chord(&mut app, &[F10]);
        app.world_mut()
            .resource_mut::<PhotoCameraRig>()
            .set_roll_deg(20.);
        for before in [false, true] {
            let framing = *app.world().resource::<PhotoCameraRig>();
            for keys in [[F11, F12], [F12, F11]] {
                chord(&mut app, &keys);
                let rig = app.world().resource::<PhotoCameraRig>();
                assert!(rig.active);
                assert_eq!(rig.reduce_motion, before, "{keys:?}");
                assert_eq!(rig.effective_roll_deg(), framing.effective_roll_deg());
            }
            // F11 alone still works on the next press.
            chord(&mut app, &[F11]);
            assert_eq!(reduced(&app), !before);
        }
        assert_empty(&app);
    }

    // No fixed tick: inspect both queue slots before even rejected submissions
    // could be consumed by the simulation.
    fn chord(app: &mut App, keys: &[KeyCode]) {
        for &key in keys {
            press(app, key);
        }
        frame(app, 0);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }

    fn assert_empty(app: &App) {
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert_eq!(app.world().resource::<Controls>().queued, None);
    }

    fn arm_bladesmith(app: &mut App) {
        for key in [KeyP, Tab, Tab, Enter] {
            chord(app, &[key]);
        }
        assert_eq!(
            app.world().resource::<FocusPanel>().pending_confirm,
            Some(CLASS_BLADESMITH)
        );
        assert_empty(app);
    }

    #[test]
    fn escape_releases_plots_studio_and_photo_without_forwarding_the_closing_edge() {
        for key in [KeyY, KeyK, F10] {
            let mut app = photo_client();
            chord(&mut app, &[key]);
            assert!(!app.world().resource::<InputOwner>().gameplay());
            chord(&mut app, &[Escape, KeyE, Digit1]);
            assert!(!app.world().resource::<PlotsPanelState>().open);
            assert!(!app.world().resource::<Studio>().open);
            assert!(!app.world().resource::<PhotoCameraRig>().active);
            assert!(!app.world().resource::<Controls>().interact);
            assert_empty(&app);
            chord(&mut app, &[KeyE]);
            assert!(app.world().resource::<InputOwner>().gameplay());
            assert!(app.world().resource::<Controls>().interact);
        }
    }

    #[test]
    fn photo_cancels_permanent_advancement_and_rejects_hidden_enter() {
        let mut app = photo_client();
        app.insert_resource(RegionJournal::new(seeded_bladesmith_atlas()));
        let before = sim(&app)
            .owner_mastery(0)
            .unwrap()
            .progression
            .specialization;
        arm_bladesmith(&mut app);
        chord(&mut app, &[F10]);
        assert!(app.world().resource::<PhotoCameraRig>().active);
        let panel = app.world().resource::<FocusPanel>();
        assert!(!panel.open);
        assert_eq!(panel.pending_confirm, None);
        chord(&mut app, &[Enter]);
        assert_empty(&app);
        frame(&mut app, 34);
        assert_eq!(
            sim(&app)
                .owner_mastery(0)
                .unwrap()
                .progression
                .specialization,
            before
        );
        assert!(
            app.world()
                .resource::<RegionJournal>()
                .changes
                .iter()
                .all(|(_, intent)| !matches!(intent, RegionIntent::AdvanceClass { .. }))
        );
        // Reopening requires a new warning, even on the same class.
        for key in [F10, KeyP, Enter] {
            chord(&mut app, &[key]);
        }
        assert_eq!(
            app.world().resource::<FocusPanel>().pending_confirm,
            Some(CLASS_BLADESMITH)
        );
        assert_empty(&app);
    }

    #[test]
    fn studio_and_panel_switches_disarm_focus_and_drop_buffered_submissions() {
        for key in [KeyK, KeyY, KeyB] {
            let mut app = client();
            arm_bladesmith(&mut app);
            chord(&mut app, &[key, Enter]);
            let focus = app.world().resource::<FocusPanel>();
            assert!(!focus.open);
            assert_eq!(focus.pending_confirm, None);
            assert_empty(&app);
        }
        let mut app = photo_client();
        arm_bladesmith(&mut app);
        chord(&mut app, &[Enter]);
        assert!(matches!(
            app.world().resource::<Controls>().queued,
            Some(RegionIntent::AdvanceClass { confirm: true, .. })
        ));
        chord(&mut app, &[Digit1]);
        assert!(app.world().resource::<QueuedIntent>().0.is_some());
        chord(&mut app, &[F10]);
        assert_empty(&app);
    }

    #[test]
    fn photo_blocks_plot_and_notice_actions_until_after_exit() {
        for (toggle, action) in [(KeyY, Digit5), (KeyB, KeyL)] {
            let mut app = photo_client();
            chord(&mut app, &[toggle]);
            assert!(!app.world().resource::<InputOwner>().gameplay());
            chord(&mut app, &[F10]);
            chord(&mut app, &[action]);
            assert_empty(&app);
            for key in [
                KeyP, KeyB, KeyY, Digit1, Digit2, Digit3, Digit4, KeyQ, Digit5, Digit6, Digit7,
                Digit8, Digit9, Digit0, KeyV, KeyO, KeyL, Tab, Enter, Backspace,
            ] {
                chord(&mut app, &[key]);
                assert_empty(&app);
            }
            chord(&mut app, &[F10, toggle, action]);
            assert!(!app.world().resource::<PhotoCameraRig>().active);
            assert!(!app.world().resource::<FocusPanel>().open);
            assert_eq!(
                *app.world().resource::<PlotsPanelState>(),
                PlotsPanelState::default()
            );
            assert_eq!(
                *app.world().resource::<CivicsPanel>(),
                CivicsPanel::default()
            );
            assert_empty(&app);
            frame(&mut app, 17);
            assert!(app.world().resource::<RegionJournal>().changes.iter().all(
                |(_, intent)| !matches!(
                    intent,
                    RegionIntent::TendPlot { .. } | RegionIntent::PostNotice { .. }
                )
            ));
            chord(&mut app, &[toggle]);
            chord(&mut app, &[action]);
            assert!(app.world().resource::<Controls>().queued.is_some());
        }
    }

    #[test]
    fn shared_keys_move_only_the_exclusive_panel() {
        let mut app = client();
        app.world_mut()
            .resource_mut::<PlotsPanelState>()
            .selected_slot = 2;
        app.world_mut().resource_mut::<FocusPanel>().slot_cursor = 1;
        chord(&mut app, &[KeyP, KeyY]);
        chord(&mut app, &[Digit1]);
        let plots = app.world().resource::<PlotsPanelState>();
        assert!(plots.open);
        assert_eq!(plots.selected_slot, 0);
        let focus = app.world().resource::<FocusPanel>();
        assert!(!focus.open);
        assert_eq!(focus.slot_cursor, 1);
        assert_empty(&app);
        chord(&mut app, &[KeyP, KeyB]);
        chord(&mut app, &[Tab]);
        let civics = app.world().resource::<CivicsPanel>();
        assert!(civics.open);
        assert_eq!((civics.path_index, civics.notice_index), (0, 1));
        assert!(!app.world().resource::<PlotsPanelState>().open);
        let focus = app.world().resource::<FocusPanel>();
        assert!(!focus.open);
        assert_eq!(focus.class_cursor, 0);
        assert_eq!(app.world().resource::<InputOwner>().generation, 2);
        assert_empty(&app);
    }

    #[test]
    fn forge_opens_alone_and_keeps_its_keys_out_of_studio_and_photo() {
        let mut app = photo_client();
        let open = |app: &App| app.world().resource::<ForgePanel>().open;
        // Each panel key hands the screen over in both directions.
        for (key, panel) in [
            (KeyP, PanelId::Focus),
            (KeyY, PanelId::Plots),
            (KeyB, PanelId::Civics),
        ] {
            chord(&mut app, &[KeyX]);
            assert!(open(&app) && !app.world().resource::<InputOwner>().gameplay());
            chord(&mut app, &[key]);
            assert!(!open(&app) && app.world().resource::<InputOwner>().owns(panel));
            // The forge keys belong to nobody while another panel is up.
            for forge_key in [Backslash, Slash] {
                chord(&mut app, &[forge_key]);
                assert_empty(&app);
            }
            chord(&mut app, &[KeyX]);
            assert!(open(&app));
            assert!(!app.world().resource::<FocusPanel>().open);
            assert!(!app.world().resource::<PlotsPanelState>().open);
            assert!(!app.world().resource::<CivicsPanel>().open);
            chord(&mut app, &[Escape]);
            assert!(!open(&app) && !app.world().resource::<InputOwner>().gameplay());
        }
        for mode in [KeyK, F10] {
            chord(&mut app, &[KeyX]);
            chord(&mut app, &[Slash]);
            assert!(app.world().resource::<Controls>().queued.is_some());
            // Entering drops the buffered recipe and closes the panel.
            chord(&mut app, &[mode, Slash]);
            assert!(!open(&app));
            assert_empty(&app);
            for key in [KeyX, Backslash, Slash] {
                chord(&mut app, &[key]);
                assert!(!open(&app));
                assert_empty(&app);
            }
            // The leaving edge is still reserved.
            chord(&mut app, &[mode, KeyX, Backslash]);
            assert!(!open(&app));
            assert_empty(&app);
            chord(&mut app, &[]);
            assert!(app.world().resource::<InputOwner>().gameplay());
            chord(&mut app, &[Backslash]);
            assert!(matches!(
                app.world().resource::<Controls>().queued,
                Some(RegionIntent::UseTechnique { .. })
            ));
            frame(&mut app, 17);
        }
    }

    #[test]
    fn profile_capture_opens_studio_while_held_gather_completes() {
        let mut app = client();
        crate::smoke::profile_input(&mut app);
        // The script presses K and holds F on its first frame.
        for _ in 0..2 {
            frame(&mut app, 250);
            assert!(app.world().resource::<Studio>().open);
            assert_eq!(app.world().resource::<Controls>().work, Some(KeyF));
        }
        assert!(sim(&app).task(0).is_some());
        for _ in 2..12 {
            frame(&mut app, 250);
        }
        assert!(app.world().resource::<Studio>().open);
        let sim = sim(&app);
        assert_eq!(sim.inventory(0).unwrap().items().len(), 2);
        assert_eq!(
            sim.skills(0).unwrap().level(elnath_core::Skill::Foraging),
            1
        );
    }

    #[test]
    fn studio_preempts_photo_and_generation_tracks_only_owner_changes() {
        let mut app = photo_client();
        for (keys, expected, generation) in [
            (&[F10, KeyP][..], Owner::Photo, 1),
            (&[KeyK, KeyB], Owner::Studio, 2),
            (&[F10], Owner::Studio, 2),
            (&[KeyK, KeyY], Owner::Studio, 2),
            (&[], Owner::Gameplay, 3),
            (&[KeyP], Owner::InteractivePanel(PanelId::Focus), 4),
            (&[Escape], Owner::Gameplay, 5),
        ] {
            chord(&mut app, keys);
            let owner = app.world().resource::<InputOwner>();
            assert_eq!((owner.current, owner.generation), (expected, generation));
        }
    }

    fn idle_forge(app: &mut App) -> Entity {
        let (journal, valley) = forge_journal(false);
        app.insert_resource(journal).insert_resource(valley);
        frame(app, 0);
        // An idle forge exposes exactly one button (Start).
        app.world_mut()
            .query_filtered::<(Entity, &Visibility), With<Button>>()
            .iter(app.world())
            .find(|(_, v)| **v == Visibility::Inherited)
            .unwrap()
            .0
    }

    fn primary_press(entity: Entity) -> PointerPress {
        PointerPress {
            entity,
            pointer: Pointer::new(
                PointerId::Mouse,
                Location {
                    target: RenderTarget::Image(Handle::<Image>::default().into())
                        .normalize(None)
                        .unwrap(),
                    position: Vec2::ZERO,
                },
            ),
            button: PointerButton::Primary,
            hit: HitData::new(Entity::PLACEHOLDER, 0., None, None),
            count: 1,
        }
    }

    fn primary_click(entity: Entity) -> PointerClick {
        let down = primary_press(entity);
        PointerClick {
            entity,
            pointer: down.pointer,
            button: down.button,
            hit: down.hit,
            duration: std::time::Duration::from_millis(50),
            count: 1,
        }
    }

    #[test]
    fn escape_from_forge_or_focus_reserves_the_craft_start_key() {
        for key in [KeyX, KeyP] {
            let mut app = client();
            idle_forge(&mut app);
            chord(&mut app, &[key]);
            chord(&mut app, &[Escape, Digit1]);
            let owner = app.world().resource::<InputOwner>();
            assert_eq!(owner.current, Owner::Gameplay);
            assert!(!owner.gameplay());
            assert_empty(&app);

            chord(&mut app, &[Digit1]);
            assert!(matches!(
                app.world().resource::<Controls>().queued,
                Some(RegionIntent::CraftAction {
                    step: elnath_core::CraftStep::Start,
                    ..
                })
            ));
        }
    }

    #[test]
    fn craft_requires_an_uninterrupted_gameplay_press() {
        let mut app = client();
        let start = idle_forge(&mut app);
        for during_focus in [true, false] {
            if during_focus {
                chord(&mut app, &[KeyP]);
            }
            app.world_mut().trigger(primary_press(start));
            if !during_focus {
                chord(&mut app, &[KeyP]);
            }
            assert!(app.world().resource::<FocusPanel>().open);
            chord(&mut app, &[Escape]);
            chord(&mut app, &[]);
            assert!(app.world().resource::<InputOwner>().gameplay());
            // Bevy delivers Click before Release on pointer up.
            app.world_mut().trigger(primary_click(start));
            assert_empty(&app);
            let down = primary_press(start);
            app.world_mut().trigger(PointerRelease {
                entity: start,
                pointer: down.pointer,
                button: down.button,
                hit: down.hit,
            });
        }
        // A release without a click (or a cancellation) disarms a valid press.
        let down = primary_press(start);
        app.world_mut().trigger(down.clone());
        app.world_mut().trigger(PointerRelease {
            entity: start,
            pointer: down.pointer.clone(),
            button: down.button,
            hit: down.hit.clone(),
        });
        app.world_mut().trigger(primary_click(start));
        assert_empty(&app);
        app.world_mut().trigger(down.clone());
        app.world_mut().trigger(PointerCancel {
            entity: start,
            pointer: down.pointer,
            hit: down.hit,
        });
        app.world_mut().trigger(primary_click(start));
        assert_empty(&app);
        frame(&mut app, 34);
        assert!(!sim(&app).owner_mastery(0).unwrap().mastery.is_active());
    }

    #[test]
    fn studio_and_photo_block_gameplay_and_craft_clicks_on_entry_active_and_exit() {
        for toggle in [KeyK, F10] {
            let mut app = photo_client();
            let start = idle_forge(&mut app);
            app.add_systems(
                PreUpdate,
                (move |keys: Res<ButtonInput<KeyCode>>, mut commands: Commands| {
                    if keys.just_pressed(KeyR) {
                        commands.trigger(primary_press(start));
                        commands.trigger(primary_click(start));
                    }
                })
                .in_set(PickingSystems::Hover)
                .before(crate::live::sample),
            );

            // Also cancel gameplay edges sampled just before the mode switch.
            chord(&mut app, &[KeyE, KeyG, KeyU, Space, ShiftLeft, KeyF]);
            assert!(app.world().resource::<Controls>().jump);
            for (edge, active) in [(true, true), (false, true), (true, false)] {
                if edge {
                    press(&mut app, toggle);
                }
                chord(
                    &mut app,
                    &[
                        KeyE, KeyG, KeyU, Space, ShiftRight, KeyR, KeyF, KeyC, KeyJ, KeyN, KeyH,
                    ],
                );
                let controls = app.world().resource::<Controls>();
                assert!(
                    !controls.jump
                        && !controls.interact
                        && !controls.gift
                        && !controls.use_item
                        && !controls.dodge
                );
                assert_eq!(controls.work, None);
                assert_eq!(controls.selection, 0);
                assert_empty(&app);
                assert_eq!(
                    app.world().resource::<Studio>().open
                        || app.world().resource::<PhotoCameraRig>().active,
                    active
                );
                if active {
                    chord(&mut app, &[KeyT]);
                    assert_eq!(*app.world().resource::<crate::tea::TeaBreak>(), default());
                }
            }
            frame(&mut app, 34);
            assert_empty(&app);
            assert!(
                app.world()
                    .resource::<RegionJournal>()
                    .changes
                    .iter()
                    .all(|(_, intent)| *intent == RegionIntent::Move([0; 3]))
            );
            // Prove the same observer and keyboard edge work again in gameplay.
            chord(&mut app, &[KeyR]);
            let controls = app.world().resource::<Controls>();
            assert_eq!(controls.selection, 1);
            assert!(matches!(
                controls.queued,
                Some(RegionIntent::CraftAction { .. })
            ));
        }
    }

    #[test]
    fn routing_allocates_nothing() {
        let owner = InputOwner::default();
        let mut keys = ButtonInput::default();
        keys.press(KeyY);
        let allocations = crate::heap::allocs(|| {
            for _ in 0..1000 {
                std::hint::black_box(owner.next(&keys, false, false, false, None));
            }
        });
        assert_eq!(allocations, 0);
    }
}
