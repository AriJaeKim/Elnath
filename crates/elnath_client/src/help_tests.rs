use super::*;
use crate::live::tests::{assert_replay, client, client_in, connect, frame, press, sim};
use elnath_sim::Atlas;
use std::collections::BTreeSet;

fn tap(app: &mut App, key: KeyCode) {
    press(app, key);
    frame(app, 17);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(key);
}

/// The text on the open card, or nothing while it is closed.
fn card(app: &mut App) -> Option<Vec<String>> {
    let world = app.world_mut();
    let rows = world
        .query_filtered::<&Children, With<Card>>()
        .single(world)
        .ok()?
        .to_vec();
    Some(
        rows.into_iter()
            .map(|row| world.get::<Text>(row).unwrap().0.clone())
            .collect(),
    )
}

fn solo(locale: &str) -> App {
    let mut app = client_in(locale);
    register(&mut app, false);
    app
}

fn connected(locale: &str) -> App {
    let atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
    let mut app = connect(atlas, locale).0;
    register(&mut app, false);
    app
}

#[test]
fn photo_controls_and_help_remain_visible_until_escape_and_hide_for_shutter() {
    use crate::{
        framing::{PhotoCameraRig, PhotoOverlay},
        hud::Guidance,
    };
    use KeyCode::*;
    for locale in ["en-US", "ja-JP"] {
        let mut app = solo(locale);
        crate::framing::register(&mut app);
        tap(&mut app, F10);
        let hint = app
            .world_mut()
            .query_filtered::<&Text, With<Guidance>>()
            .single(app.world())
            .unwrap();
        for key in ["WASD", "F1", "Esc", "F10"] {
            assert!(hint.0.contains(key), "{}", hint.0);
        }
        tap(&mut app, F1);
        assert!(
            card(&mut app)
                .unwrap()
                .contains(&Speech::new(locale).label("help-photo"))
        );
        let overlays = |app: &mut App, expected| {
            let world = app.world_mut();
            let mut query = world.query_filtered::<(&Visibility, Option<&UiTargetCamera>, &Node), With<PhotoOverlay>>();
            assert_eq!(query.iter(world).count(), 2);
            for (vis, target, node) in query.iter(world) {
                assert_eq!(*vis, expected);
                assert!(target.is_none());
                assert_ne!(node.display, Display::None);
            }
        };
        overlays(&mut app, Visibility::Inherited);
        tap(&mut app, F1);
        assert!(card(&mut app).is_none());
        tap(&mut app, F1);
        tap(&mut app, F12);
        overlays(&mut app, Visibility::Hidden);
        let before = sim(&app).actor(0);
        for key in [KeyW, KeyA, KeyS, KeyD] {
            let prev = *app.world().resource::<PhotoCameraRig>();
            tap(&mut app, key);
            let next = app.world().resource::<PhotoCameraRig>();
            match key {
                KeyW => assert!(next.pitch > prev.pitch),
                KeyS => assert!(next.pitch < prev.pitch),
                KeyA => assert!(next.yaw < prev.yaw),
                _ => assert!(next.yaw > prev.yaw),
            }
        }
        assert_eq!(before, sim(&app).actor(0));
        overlays(&mut app, Visibility::Inherited);
        tap(&mut app, Escape);
        assert!(card(&mut app).is_none());
        assert!(!app.world().resource::<PhotoCameraRig>().active);
        assert_replay(&app);
    }
}

#[test]
fn onboarding_is_visible_without_help_and_tracks_progress_and_dismissal() {
    use crate::{hud::Guidance, scaffold::PlayerAction};
    let mut app = solo("en-US");
    let shown = |app: &mut App| {
        let world = app.world_mut();
        let (node, text) = world
            .query_filtered::<(&Node, &Text), With<Guidance>>()
            .single(world)
            .unwrap();
        (node.display != Display::None).then(|| text.0.clone())
    };
    assert!(card(&mut app).is_none());
    assert!(shown(&mut app).unwrap().contains("[WASD]"));
    app.world_mut()
        .resource_mut::<OnboardingScaffold>()
        .record_action(PlayerAction::Moved);
    frame(&mut app, 17);
    assert!(shown(&mut app).unwrap().contains("[E]"));
    for key in [KeyCode::KeyB, KeyCode::KeyY, KeyCode::KeyX, KeyCode::KeyP] {
        tap(&mut app, key);
        assert_eq!(shown(&mut app), None);
        tap(&mut app, KeyCode::Escape);
        assert_eq!(shown(&mut app), None);
        frame(&mut app, 17);
        assert!(shown(&mut app).unwrap().contains("[E]"));
    }
    tap(&mut app, KeyCode::KeyK);
    assert_eq!(shown(&mut app), None);
    tap(&mut app, KeyCode::Escape);
    frame(&mut app, 17);
    assert!(shown(&mut app).unwrap().contains("[E]"));
    app.world_mut()
        .resource_mut::<OnboardingScaffold>()
        .dismiss();
    frame(&mut app, 17);
    assert_eq!(shown(&mut app), None);
}

#[test]
fn f1_opens_and_closes_a_card_that_is_absent_until_then() {
    let mut app = solo("en-US");
    let entities = |app: &mut App| {
        let world = app.world_mut();
        world.query::<&Node>().iter(world).count()
    };
    let before = entities(&mut app);
    for _ in 0..5 {
        frame(&mut app, 17);
        assert_eq!(card(&mut app), None);
    }
    for _ in 0..2 {
        tap(&mut app, KeyCode::F1);
        assert_eq!(card(&mut app).unwrap()[0], "CONTROLS  //  SOLO");
        tap(&mut app, KeyCode::F1);
        assert_eq!(card(&mut app).unwrap()[0], "CONTROLS  //  PHOTO AND SOUND");
        // It stays open without the key, and holding F1 does not flicker.
        frame(&mut app, 250);
        press(&mut app, KeyCode::F1);
        frame(&mut app, 17);
        assert_eq!(card(&mut app), None);
        frame(&mut app, 17);
        assert_eq!(card(&mut app), None);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        assert_eq!(entities(&mut app), before);
    }
}

#[test]
fn the_customizer_closes_the_card_and_keeps_it_closed() {
    use KeyCode::{F1, KeyK};
    let mut app = solo("en-US");
    let both = |app: &mut App| {
        press(app, F1);
        tap(app, KeyK);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(F1);
        app.world().resource::<Studio>().open
    };
    tap(&mut app, F1);
    assert!(card(&mut app).is_some());
    // The panels never share a frame.
    tap(&mut app, KeyK);
    assert!(app.world().resource::<Studio>().open);
    assert_eq!(card(&mut app), None);
    tap(&mut app, F1);
    assert_eq!(card(&mut app), None);
    // Closing the customizer does not bring the card back.
    tap(&mut app, KeyK);
    assert_eq!(card(&mut app), None);
    // Pressed together, K decides first.
    assert!(both(&mut app));
    assert_eq!(card(&mut app), None);
    assert!(!both(&mut app));
    assert!(card(&mut app).is_some());
}

#[test]
fn each_kind_of_play_lists_only_its_own_practice_or_combat_keys() {
    for locale in ["en-US", "ja-JP"] {
        let speech = Speech::new(locale);
        let mut shown = [solo(locale), connected(locale)].map(|mut app| {
            tap(&mut app, KeyCode::F1);
            card(&mut app).unwrap()
        });
        let titles = shown.each_mut().map(|rows| rows.remove(0));
        assert_eq!(titles[0], speech.label("help-solo"));
        assert_eq!(titles[1], speech.label("help-connected"));
        let [solo, connected] = shown;
        let missing = |from: &[String], other: &[String]| -> Vec<String> {
            let absent = from.iter().filter(|row| !other.contains(row));
            absent.cloned().collect()
        };
        assert_eq!(
            missing(&solo, &connected),
            [
                speech.label("help-practice"),
                speech.label("help-shield"),
                "T".into(),
                speech.label("help-tea"),
            ]
        );
        assert_eq!(
            missing(&connected, &solo),
            [speech.label("help-combat"), speech.label("help-guard")]
        );
        for key in [
            "WASD", "SHIFT", "E", "J / N", "H", "F6", "F7", "F8", "F9", "K", "M", "--locale",
        ] {
            assert!(connected.iter().any(|row| row == key), "{locale} {key}");
        }
    }
}

#[test]
fn the_card_follows_the_controller_and_the_onboarding_prompt() {
    use crate::live::tests::hold;
    for locale in ["en-US", "ja-JP"] {
        let speech = Speech::new(locale);
        let mut app = solo(locale);
        let id = app
            .world_mut()
            .spawn((Gamepad::default(), Name::new("Xbox Wireless Controller")))
            .id();
        let select = |app: &mut App| {
            for down in [true, false] {
                let mut pad = app.world_mut().get_mut::<Gamepad>(id).unwrap();
                if down {
                    pad.digital_mut().press(GamepadButton::Select);
                } else {
                    pad.digital_mut().release(GamepadButton::Select);
                }
                frame(app, 17);
                app.world_mut()
                    .get_mut::<Gamepad>(id)
                    .unwrap()
                    .digital_mut()
                    .clear();
            }
        };
        tap(&mut app, KeyCode::F1);
        let rows = card(&mut app).unwrap();
        let walk = format!("[WASD] {}", speech.label("scaffold-move"));
        assert_eq!(rows.last(), Some(&walk));
        select(&mut app);
        assert_eq!(card(&mut app).unwrap()[1], {
            speech.label("help-close").replace("F1", "VIEW")
        });
        select(&mut app);
        assert_eq!(card(&mut app), None);
        select(&mut app);
        let rows = card(&mut app).unwrap();
        let walk = format!("[LS] {}", speech.label("scaffold-move"));
        assert_eq!(rows.last(), Some(&walk));
        assert_eq!(rows[1], speech.label("help-next").replace("F1", "VIEW"));
        // Heavy strikes, the shield and tea have no slot, so their keys stay.
        for cap in ["LS", "LT+Y", "RT+Y", "MENU", "RT+X / N", "H", "T", "F6"] {
            assert!(rows.iter().any(|row| row == cap), "{cap}");
        }
        // The open card is redrawn when the device or the prompt changes.
        hold(&mut app, KeyCode::KeyD, 1);
        let rows = card(&mut app).unwrap();
        let greet = format!("[E] {}", speech.label("scaffold-interact"));
        assert_eq!(rows.last(), Some(&greet));
        assert!(rows.iter().any(|row| row == "WASD"));
        // Card and prompt together end above the practice readout.
        let world = app.world_mut();
        let node = world
            .query_filtered::<&Node, With<Card>>()
            .single(world)
            .unwrap();
        let Val::Px(height) = node.height else {
            panic!("{:?}", node.height)
        };
        assert!(20. + height < crate::practice::BOARD_TOP_720_PX, "{height}");
    }
}

#[test]
fn every_line_on_the_card_is_translated_and_fits_at_full_size() {
    let used: BTreeSet<&str> = GROUPS
        .iter()
        .chain(&MORE)
        .flat_map(|group| group.rows.iter().map(|row| row.1).chain([group.title]))
        .chain([
            "help-solo",
            "help-connected",
            "help-more",
            "help-next",
            "help-close",
            MOTION_ON,
        ])
        .collect();
    let [english, romaji] = [
        include_str!("../../../assets/locales/en-US.ftl"),
        include_str!("../../../assets/locales/ja-JP.ftl"),
    ]
    .map(|source| {
        source
            .lines()
            .filter_map(|line| line.split_once(" = "))
            .filter(|(id, _)| id.starts_with("help-"))
            .collect::<std::collections::BTreeMap<_, _>>()
    });
    for messages in [&english, &romaji] {
        assert_eq!(messages.keys().copied().collect::<BTreeSet<_>>(), used);
    }
    for id in &used {
        assert_ne!(english[id], romaji[id], "{id}");
    }
    for row in GROUPS.iter().chain(&MORE).flat_map(|group| group.rows) {
        // 356 px at 8.4 px per character. Longer text would shrink.
        for text in [english[row.1], romaji[row.1]] {
            assert!(text.len() <= 42, "{text}");
        }
    }
}

#[test]
fn the_second_page_names_the_photo_and_sound_keys_in_both_locales() {
    for locale in ["en-US", "ja-JP"] {
        let speech = Speech::new(locale);
        for mut app in [solo(locale), connected(locale)] {
            tap(&mut app, KeyCode::F1);
            let first = card(&mut app).unwrap();
            assert_eq!(first[1], speech.label("help-next"));
            tap(&mut app, KeyCode::F1);
            let rows = card(&mut app).unwrap();
            assert_eq!(rows[0], speech.label("help-more"));
            assert_eq!(rows[1], speech.label("help-close"));
            // Every cap sits beside its own message.
            let shown: Vec<_> = MORE
                .iter()
                .flat_map(|group| group.rows)
                .map(|&(cap, id)| {
                    let Cap::Key(cap) = cap else {
                        panic!("{id} has a controller cap")
                    };
                    let at = rows.iter().position(|row| row == cap).expect(cap);
                    assert_eq!(rows[at + 1], speech.label(id), "{locale} {cap}");
                    assert_ne!(rows[at + 1], id, "{locale} has no text for {id}");
                    cap
                })
                .collect();
            assert_eq!(
                shown,
                [
                    "F10 / ESC",
                    "A D / , .",
                    "W/S PgUp/Dn",
                    "HOME/END",
                    "- =",
                    "[ ]",
                    "BACKSPACE",
                    "F12",
                    "F11",
                    "M",
                    "F2 / F3",
                    "F4 / F5",
                    "DEL",
                    "INS",
                    "DEL+INS",
                ]
            );
            tap(&mut app, KeyCode::F1);
            assert_eq!(card(&mut app), None);
        }
    }
}

#[test]
fn only_capture_modes_leave_out_the_card() {
    let opens = |args: &[&str]| {
        let args = args.iter().map(std::ffi::OsString::from);
        let options = crate::Options::parse(args).unwrap();
        let mut app = client();
        register(&mut app, options.output.is_some());
        tap(&mut app, KeyCode::F1);
        card(&mut app).is_some()
    };
    for mode in ["--smoke", "--qa-suite", "--qa-holdout", "--motion-qa"] {
        assert!(!opens(&[mode, "out"]), "{mode}");
    }
    assert!(opens(&[]));
    assert!(opens(&["--locale", "ja-JP"]));
}

#[test]
fn toggling_the_card_during_play_leaves_the_journal_and_save_unchanged() {
    use KeyCode::*;
    let mut app = solo("en-US");
    let mut plain = client();
    let mut opened = 0;
    for (i, key) in [KeyF, KeyW, Space, KeyA, KeyF, KeyE, KeyS, KeyR]
        .into_iter()
        .enumerate()
    {
        for app in [&mut app, &mut plain] {
            press(app, key);
        }
        for step in 0..30 {
            // Toggles land on a different frame of each action.
            if step == i * 3 {
                press(&mut app, F1);
            }
            for app in [&mut app, &mut plain] {
                frame(app, 17);
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(F1);
            opened += usize::from(card(&mut app).is_some());
        }
        for app in [&mut app, &mut plain] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        }
    }
    assert!((60..180).contains(&opened), "{opened}");
    assert!(sim(&app).tick() > 200);
    assert_eq!(sim(&app).tick(), sim(&plain).tick());
    assert_eq!(sim(&app).digest().unwrap(), sim(&plain).digest().unwrap());
    let [ours, theirs] = [&app, &plain].map(|app| {
        let journal = app.world().resource::<crate::RegionJournal>();
        AsRef::<Atlas>::as_ref(journal).save().unwrap()
    });
    assert_eq!(ours, theirs);
    assert_replay(&app);
    assert_replay(&plain);
}

#[test]
fn f11_shows_its_state_on_the_hud_the_photo_strip_and_the_open_card() {
    use crate::{
        framing::{MotionLabel, PhotoCameraRig, motion_message},
        hud::Guidance,
    };
    use KeyCode::*;
    fn one<T: Component>(app: &mut App) -> String {
        let world = app.world_mut();
        world
            .query_filtered::<&Text, With<T>>()
            .single(world)
            .unwrap()
            .0
            .clone()
    }
    for locale in ["en-US", "ja-JP"] {
        let speech = Speech::new(locale);
        for mut app in [solo(locale), connected(locale)] {
            crate::framing::register(&mut app);
            frame(&mut app, 17);
            let hud = |on| speech.label(motion_message(on));
            let row = |on| speech.label(if on { MOTION_ON } else { MOTION_OFF });
            assert_ne!(hud(true), hud(false));
            assert!(hud(true).starts_with("F11 ") && hud(true).ends_with(" ON"));
            assert!(hud(false).ends_with(" OFF"));
            assert_eq!(one::<MotionLabel>(&mut app), hud(false));
            // In play, with the card open on its second page.
            tap(&mut app, F1);
            tap(&mut app, F1);
            for on in [true, false, true] {
                tap(&mut app, F11);
                assert_eq!(app.world().resource::<PhotoCameraRig>().reduce_motion, on);
                assert_eq!(one::<MotionLabel>(&mut app), hud(on));
                let rows = card(&mut app).unwrap();
                let at = rows.iter().position(|row| row == "F11").unwrap();
                assert_eq!(rows[at + 1], row(on), "{locale}");
                assert!(!rows.contains(&row(!on)));
            }
            tap(&mut app, F1);
            // Photo mode opens with the choice made in play, and can change it.
            tap(&mut app, F10);
            for on in [true, false, true] {
                let strip = one::<Guidance>(&mut app);
                assert!(strip.contains(&hud(on)), "{locale} {on}: {strip}");
                assert!(!strip.contains(&hud(!on)), "{locale} {on}: {strip}");
                tap(&mut app, F11);
            }
            // Backspace starts the camera over and leaves the choice alone.
            tap(&mut app, F11);
            tap(&mut app, Backspace);
            tap(&mut app, Escape);
            let rig = app.world().resource::<PhotoCameraRig>();
            assert!(!rig.active && rig.reduce_motion);
            assert_eq!(one::<MotionLabel>(&mut app), hud(true));
            assert!(!one::<Guidance>(&mut app).contains("F11"));
        }
    }
}

#[test]
fn toggling_reduced_motion_during_play_leaves_the_journal_and_save_unchanged() {
    use crate::framing::PhotoCameraRig;
    use KeyCode::*;
    let [mut app, mut plain] = [solo("en-US"), solo("en-US")];
    for app in [&mut app, &mut plain] {
        crate::framing::register(app);
        crate::shake::register(app);
    }
    let mut reduced = 0;
    for (i, key) in [KeyF, KeyW, Space, KeyA, KeyF, KeyE, KeyS, KeyR]
        .into_iter()
        .enumerate()
    {
        for app in [&mut app, &mut plain] {
            press(app, key);
        }
        for step in 0..30 {
            if step == i * 3 {
                press(&mut app, F11);
            }
            for app in [&mut app, &mut plain] {
                frame(app, 17);
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(F11);
            reduced += usize::from(app.world().resource::<PhotoCameraRig>().reduce_motion);
        }
        for app in [&mut app, &mut plain] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        }
    }
    assert!((60..180).contains(&reduced), "{reduced}");
    assert!(!plain.world().resource::<PhotoCameraRig>().reduce_motion);
    assert!(sim(&app).tick() > 200);
    assert_eq!(sim(&app).tick(), sim(&plain).tick());
    assert_eq!(sim(&app).digest().unwrap(), sim(&plain).digest().unwrap());
    let [ours, theirs] = [&app, &plain].map(|app| {
        let journal = app.world().resource::<crate::RegionJournal>();
        AsRef::<Atlas>::as_ref(journal).save().unwrap()
    });
    assert_eq!(ours, theirs);
    assert_replay(&app);
    assert_replay(&plain);
}

#[test]
fn cli_help_and_version_flags_resolve_cleanly_without_echoing_invalid_args() {
    use crate::{CliAction, Options};
    let parse = |args: &[&str]| Options::parse_cli(args.iter().map(std::ffi::OsString::from));

    for flag in ["--help", "-h"] {
        assert!(matches!(parse(&[flag]), Some(CliAction::Help)), "{flag}");
        assert!(
            matches!(parse(&["--locale", "en-US", flag]), Some(CliAction::Help)),
            "{flag} after valid flag"
        );
        assert!(
            matches!(parse(&[flag, "--ignored-tail"]), Some(CliAction::Help)),
            "{flag} wins over trailing args"
        );
        assert!(Options::parse([flag].into_iter().map(Into::into)).is_none());
    }

    for flag in ["--version", "-V"] {
        assert!(matches!(parse(&[flag]), Some(CliAction::Version)), "{flag}");
        assert!(
            matches!(parse(&["--detail", "low", flag]), Some(CliAction::Version)),
            "{flag} after valid flag"
        );
        assert!(Options::parse([flag].into_iter().map(Into::into)).is_none());
    }

    assert!(matches!(parse(&[]), Some(CliAction::Run(_))));

    for bad in [
        &["--unknown"][..],
        &["--unknown", "secret-token-value"],
        &["--locale"],
        &["--locale", "--help"],
        &["--unknown", "--help"],
        &["--save", "a", "--connect", "127.0.0.1:5000"],
    ] {
        assert!(parse(bad).is_none(), "{bad:?}");
    }

    let help_text = cli_help();
    for flag in [
        "--locale",
        "--save",
        "--connect",
        "--token",
        "--connect-token-file",
        "--avatar",
        "--profile",
        "--overlay",
        "--voice-pcm",
        "--voice-cues",
        "--secondary",
        "--render-style",
        "--detail",
        "--smoke",
        "--qa-suite",
        "--qa-holdout",
        "--render-qa",
        "--render-qa-part",
        "--motion-qa",
        "--expect-inventory",
        "--inspect-json",
        "--inspect-live",
        "--inspect-page",
        "--inspect-events",
        "-h, --help",
        "-V, --version",
    ] {
        assert!(help_text.contains(flag), "missing {flag} in cli_help");
    }

    let version_text = cli_version();
    assert!(version_text.contains(env!("CARGO_PKG_NAME")));
    assert!(version_text.contains(env!("CARGO_PKG_VERSION")));
    assert!(version_text.contains(&format!("PROTOCOL_ID 0x{:016X}", elnath_net::PROTOCOL_ID)));

    let err_text = cli_error();
    assert!(err_text.contains("Usage: elnath_client"));
    assert!(!err_text.contains("secret-token-value"));
}
