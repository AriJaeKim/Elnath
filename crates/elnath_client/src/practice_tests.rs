use super::*;
use crate::live::tests::{assert_replay, client, frame, lines, press, sim};
use bevy::ecs::message::Messages;
use elnath_sim::{
    HEAVY_FLINCH_TICKS, HEAVY_HITSTOP_TICKS, LIGHT_FLINCH_TICKS, LIGHT_HITSTOP_TICKS,
    STRIKE_RECOVERY_TICKS,
};

const TICK_MS: u64 = 17;

fn light() -> Input {
    Input {
        strike: Some(StrikeWeight::Light),
        guard: false,
    }
}
fn heavy() -> Input {
    Input {
        strike: Some(StrikeWeight::Heavy),
        guard: false,
    }
}
fn guard() -> Input {
    Input {
        strike: None,
        guard: true,
    }
}

/// A dummy at the origin looking at +Z, and an attacker facing it.
fn ring(distance_mm: i32) -> (Bout, Attacker) {
    let bout = Bout::new(crate::REGION, Vec3::ZERO, Vec3::Z);
    let attacker = Attacker {
        at: PositionMm([0, bout.centre.0[1], distance_mm]),
        facing: Vec3::NEG_Z,
        sight: true,
        busy: false,
    };
    (bout, attacker)
}

/// Ticks until the attacker can strike again, with each cue and its tick.
fn play(bout: &mut Bout, attacker: &Attacker, input: Input) -> Vec<(usize, Cue)> {
    let mut cues = vec![];
    cues.extend(bout.tick(input, attacker).map(|cue| (0, cue)));
    for tick in 1.. {
        if bout.phase == Phase::Ready {
            break;
        }
        assert!(tick < 100);
        let cue = bout.tick(Input::default(), attacker);
        cues.extend(cue.map(|cue| (tick, cue)));
    }
    cues
}

#[test]
fn each_strike_lands_once_on_its_first_active_tick_with_its_own_cue() {
    let contact = usize::from(STARTUP_TICKS);
    for (guarded, input, cue, health) in [
        (false, light(), Cue::LightStrike, 50),
        (false, heavy(), Cue::HeavyStrike, 45),
        (true, light(), Cue::Guard, 58),
        (true, heavy(), Cue::Guard, 57),
    ] {
        let (mut bout, attacker) = ring(1500);
        if guarded {
            assert_eq!(bout.tick(guard(), &attacker), None);
        }
        assert_eq!(play(&mut bout, &attacker, input), [(contact, cue)]);
        assert_eq!(bout.dummy.health(), health);
        assert_eq!(
            matches!(bout.last, Some(StrikeOutcome::Blocked { .. })),
            guarded
        );
    }
}

#[test]
fn the_dummy_guards_its_front_only() {
    let (mut bout, mut attacker) = ring(-1500);
    attacker.facing = Vec3::Z;
    bout.tick(guard(), &attacker);
    let cues = play(&mut bout, &attacker, light());
    assert_eq!(cues[0].1, Cue::LightStrike);
    assert!(bout.push.z > 0.99, "it leans away from the attacker");
    // A second press drops the guard.
    bout.tick(guard(), &attacker);
    assert!(!bout.guard);
}

#[test]
fn a_strike_out_of_range_turned_away_or_out_of_sight_misses_silently() {
    let speech = Speech::default();
    for (distance, facing, sight) in [
        (2900, Vec3::NEG_Z, true),
        (1500, Vec3::Z, true),
        (1500, Vec3::NEG_Z, false),
    ] {
        let (mut bout, mut attacker) = ring(distance);
        attacker = Attacker {
            facing,
            sight,
            ..attacker
        };
        assert!(play(&mut bout, &attacker, heavy()).is_empty());
        assert_eq!(bout.dummy.health(), DUMMY_HEALTH);
        assert_eq!(bout.last, Some(StrikeOutcome::Missed));
        assert_eq!(bout.readout(&speech).unwrap()[1], "Missed");
        assert_eq!(bout.lean(), 0.);
    }
}

#[test]
fn hitstop_holds_the_arm_and_the_dummy_before_both_move() {
    for (input, hitstop, flinch) in [
        (light(), LIGHT_HITSTOP_TICKS, LIGHT_FLINCH_TICKS),
        (heavy(), HEAVY_HITSTOP_TICKS, HEAVY_FLINCH_TICKS),
    ] {
        let (mut bout, attacker) = ring(1500);
        let mut cue = bout.tick(input, &attacker);
        while cue.is_none() {
            cue = bout.tick(Input::default(), &attacker);
        }
        let (arm, lean) = (bout.blow(), bout.lean());
        assert_eq!((arm.weight, arm.lift), (1., CONTACT_RAD));
        assert_eq!(lean, LEAN_RAD_PER_TICK * f32::from(flinch));
        for _ in 0..hitstop {
            bout.tick(Input::default(), &attacker);
            assert_eq!((bout.blow(), bout.lean()), (arm, lean));
        }
        // Then the arm only falls, and the dummy rocks forward past upright.
        let mut last = arm.lift;
        let mut forward = 0_f32;
        for _ in 0..flinch.max(STRIKE_RECOVERY_TICKS) {
            bout.tick(Input::default(), &attacker);
            assert!(bout.blow().lift < last || last == 0.);
            assert!(bout.lean().abs() < lean);
            last = bout.blow().lift;
            forward = forward.min(bout.lean());
        }
        assert!(forward < 0.);
        assert_eq!((bout.blow(), bout.lean()), (Blow::default(), 0.));
        assert_eq!(bout.phase, Phase::Ready);
    }
}

#[test]
fn one_press_queues_during_a_strike_and_work_drops_it() {
    let (mut bout, mut attacker) = ring(1500);
    bout.tick(light(), &attacker);
    bout.tick(light(), &attacker);
    bout.tick(heavy(), &attacker);
    // The last press waits. The light strike lands first.
    let cues = play(&mut bout, &attacker, Input::default());
    let heard: Vec<_> = cues.iter().map(|cue| cue.1).collect();
    assert_eq!(heard, [Cue::LightStrike, Cue::HeavyStrike]);
    attacker.busy = true;
    assert!(play(&mut bout, &attacker, light()).is_empty());
    attacker.busy = false;
    assert!(play(&mut bout, &attacker, Input::default()).is_empty());
}

#[test]
fn a_beaten_dummy_falls_ignores_strikes_and_stands_up_restored() {
    let (mut bout, attacker) = ring(1500);
    for _ in 0..4 {
        play(&mut bout, &attacker, heavy());
    }
    assert_eq!(bout.dummy.health(), 0);
    let speech = Speech::default();
    assert!(bout.readout(&speech).unwrap()[1].starts_with("Down"));
    assert!(play(&mut bout, &attacker, light()).is_empty());
    assert_eq!(bout.dummy.health(), 0);
    let mut deepest = 0_f32;
    // A guard raised while it lies down is kept.
    bout.tick(guard(), &attacker);
    for _ in 0..DOWN_TICKS {
        deepest = deepest.max(bout.lean());
        bout.tick(Input::default(), &attacker);
    }
    assert!(deepest > FALL_RAD * 0.99);
    assert_eq!((bout.dummy.health(), bout.lean()), (DUMMY_HEALTH, 0.));
    assert_eq!(play(&mut bout, &attacker, light())[0].1, Cue::Guard);
}

#[test]
fn the_readout_reports_the_last_strike_then_hides() {
    let (mut bout, mut attacker) = ring(1500);
    let speech = Speech::default();
    assert!(bout.readout(&speech).is_none());
    play(&mut bout, &attacker, heavy());
    let text = bout.readout(&speech).unwrap();
    assert!(text[0].ends_with("HP 45/60") && text[1] == "Hit   -15");
    bout.tick(guard(), &attacker);
    play(&mut bout, &attacker, light());
    assert_eq!(bout.readout(&speech).unwrap()[1], "Guarded   -2");
    // `PracticeDummy` cannot dodge, so only this state can report it.
    bout.last = Some(StrikeOutcome::Evaded);
    assert_eq!(bout.readout(&speech).unwrap()[1], "Evaded");
    attacker.at.0[2] = 9000;
    for _ in bout.idle_ticks..READOUT_TICKS {
        assert!(bout.readout(&speech).is_some());
        bout.tick(Input::default(), &attacker);
    }
    assert!(bout.readout(&speech).is_none());
}

fn bout(app: &App) -> &Bout {
    app.world().resource::<Bout>()
}

fn release(app: &mut App, key: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(key);
}

fn cues(app: &mut App) -> Vec<Cue> {
    app.world_mut()
        .resource_mut::<Messages<Cue>>()
        .drain()
        .filter(|cue| matches!(cue, Cue::LightStrike | Cue::HeavyStrike | Cue::Guard))
        .collect()
}

/// Walks to the dummy with the movement keys. Every session gets the same keys.
fn approach(sessions: &mut [&mut App]) {
    let back = Vec2::new(BEHIND_RAD.sin(), BEHIND_RAD.cos());
    let headings = [
        (KeyCode::KeyS, back),
        (KeyCode::KeyW, -back),
        (KeyCode::KeyD, Vec2::new(back.y, -back.x)),
        (KeyCode::KeyA, Vec2::new(-back.y, back.x)),
    ];
    for _ in 0..600 {
        let app = &*sessions[0];
        let at = |p: PositionMm| Vec3::from_array(p.metres()).xz();
        let way = at(bout(app).centre) - at(sim(app).actor(0).unwrap());
        for app in &mut *sessions {
            headings.iter().for_each(|&(key, _)| release(app, key));
        }
        if way.length() < 1.8 {
            sessions.iter_mut().for_each(|app| frame(app, TICK_MS));
            return;
        }
        let (key, _) = headings
            .into_iter()
            .max_by(|a, b| a.1.dot(way).total_cmp(&b.1.dot(way)))
            .unwrap();
        for app in &mut *sessions {
            press(app, key);
            frame(app, TICK_MS);
        }
    }
    panic!("the dummy is out of reach");
}

#[test]
fn the_dummy_stands_clear_and_behind_every_capture_camera() {
    let mut app = client();
    frame(&mut app, TICK_MS);
    let centre = bout(&app).centre;
    let world = app.world_mut();
    let names: Vec<_> = world
        .query_filtered::<&Name, With<RegionVisual>>()
        .iter(world)
        .filter(|name| name.starts_with("Practice dummy"))
        .cloned()
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let at = Vec3::from_array(centre.metres());
    let foot = crate::live::Motion::feet(centre);
    let player = crate::live::Motion::feet(sim(&app).actor(0).unwrap());
    let valley = app.world().resource::<Valley>();
    assert!(valley.clear(at.xz()));
    assert!((valley.point(at.xz()).y - foot.y).abs() < 0.002);
    assert!(sim(&app).has_line_of_sight(sim(&app).actor(0).unwrap(), centre));
    assert!(player.distance(foot) > NEAREST_M - 0.1);

    // The follow camera at spawn, then the avatar and portrait close-ups.
    let world = app.world_mut();
    let camera = *world
        .query_filtered::<&Transform, With<crate::Chase>>()
        .single(world)
        .unwrap();
    let turn = Quat::from_rotation_y(0.34);
    let focus = player + Vec3::Z * 2.7 + Vec3::Y * 0.86;
    let avatar = Transform::from_translation(focus + turn * Vec3::new(0., 0.12, 2.34))
        .looking_at(focus, Vec3::Y);
    let focus = player + Vec3::Y * 1.53;
    let portrait = Transform::from_translation(focus + turn * Vec3::new(0.1, 0.02, 0.54))
        .looking_at(focus, Vec3::Y);
    for camera in [camera, avatar, portrait] {
        // Behind the camera plane by more than the dummy's widest radius.
        let depth = camera.forward().dot(foot + Vec3::Y - camera.translation);
        assert!(depth < -0.7, "{depth}");
    }
}

#[test]
fn staged_qa_suites_run_without_a_dummy() {
    let mut app = App::new();
    app.insert_resource(crate::qa::Suite::new("traveler.vrm".into()));
    register(&mut app);
    assert!(!app.world().contains_resource::<Input>());
}

#[test]
fn keys_strike_and_guard_in_the_live_client_and_leave_replay_unchanged() {
    let mut app = client();
    let mut plain = client();
    assert!(!lines(&mut app).contains("PRACTICE DUMMY"));
    approach(&mut [&mut app, &mut plain]);
    assert!(lines(&mut app).contains("N Heavy"));
    cues(&mut app);
    for (key, heard, text) in [
        (KeyCode::KeyJ, &[Cue::LightStrike][..], "Hit   -10"),
        (KeyCode::KeyN, &[Cue::HeavyStrike], "Hit   -15"),
        (KeyCode::KeyH, &[], "H Dummy guard off"),
        (KeyCode::KeyJ, &[Cue::Guard], "Guarded   -2"),
        (KeyCode::KeyN, &[Cue::Guard], "Guarded   -3"),
    ] {
        press(&mut app, key);
        let mut sounds = vec![];
        for _ in 0..60 {
            frame(&mut app, TICK_MS);
            frame(&mut plain, TICK_MS);
            sounds.extend(cues(&mut app));
        }
        release(&mut app, key);
        assert_eq!(sounds, heard, "{key:?}");
        let shown = lines(&mut app);
        assert!(shown.contains(text), "{key:?}: {shown}");
    }
    assert_eq!(bout(&app).dummy.health(), 30);
    assert_eq!(bout(&plain).dummy.health(), DUMMY_HEALTH);
    assert_eq!(sim(&app).tick(), sim(&plain).tick());
    assert_eq!(sim(&app).digest().unwrap(), sim(&plain).digest().unwrap());
    assert_replay(&app);
}

#[test]
fn a_landed_strike_moves_the_arm_and_the_dummy_mesh() {
    let mut app = client();
    crate::secondary::register(&mut app);
    let world = app.world_mut();
    let player = world
        .query_filtered::<Entity, With<Player>>()
        .single(world)
        .unwrap();
    let [_, _, arm, _] = crate::locomotion::test_rig(world, player);
    approach(&mut [&mut app]);
    for _ in 0..90 {
        frame(&mut app, TICK_MS);
    }
    let pose = |app: &mut App| {
        let world = app.world_mut();
        let arm = world.get::<Transform>(arm).unwrap().rotation;
        let body = world
            .query_filtered::<&Transform, With<Figure>>()
            .single(world)
            .unwrap()
            .rotation;
        (arm, body)
    };
    let rest = pose(&mut app);
    press(&mut app, KeyCode::KeyN);
    let mut steps = 0;
    while bout(&app).last.is_none() {
        frame(&mut app, TICK_MS);
        steps += 1;
        assert!(steps < 60);
    }
    let hit = pose(&mut app);
    assert!(hit.0.angle_between(rest.0) > 0.5);
    assert!(hit.1.angle_between(rest.1) > 0.2);
    // Both hold still for most of the hitstop. Frames run just over a tick.
    for _ in 0..HEAVY_HITSTOP_TICKS - 1 {
        frame(&mut app, TICK_MS);
        let held = pose(&mut app);
        assert!(held.1.angle_between(hit.1) < 1e-3);
    }
    for _ in 0..90 {
        frame(&mut app, TICK_MS);
    }
    let after = pose(&mut app);
    assert!(after.0.angle_between(rest.0) < 0.05);
    assert!(after.1.angle_between(rest.1) < 1e-3);
}

#[test]
fn the_open_customizer_keeps_its_keys() {
    let mut app = client();
    press(&mut app, KeyCode::KeyK);
    frame(&mut app, TICK_MS);
    for key in [KeyCode::KeyJ, KeyCode::KeyN, KeyCode::KeyH] {
        press(&mut app, key);
        frame(&mut app, TICK_MS);
    }
    assert_eq!(bout(&app).phase, Phase::Ready);
    assert!(!bout(&app).guard && bout(&app).last.is_none());
}
