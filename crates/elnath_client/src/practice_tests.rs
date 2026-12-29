use super::*;
use crate::live::tests::{assert_replay, client, frame, lines, press, sim};
use bevy::ecs::message::Messages;
use elnath_sim::{
    HEAVY_FLINCH_TICKS, HEAVY_HITSTOP_TICKS, HitReaction, LIGHT_FLINCH_TICKS, LIGHT_HITSTOP_TICKS,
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
        moving: false,
        dodge_ticks: None,
        tea: false,
    };
    (bout, attacker)
}

/// The swing that starts next.
fn queued(bout: &Bout) -> Option<StrikeWeight> {
    let press = bout
        .presses
        .latest(bout.clock, BUFFER_TICKS, action_bits::STRIKES)?;
    StrikeWeight::from_action_bit(press)
}

/// Ticks until the attacker can strike again, with each cue and its tick.
fn play(bout: &mut Bout, attacker: &Attacker, input: Input) -> Vec<(usize, Cue)> {
    let mut cues = vec![];
    cues.extend(bout.tick(input, attacker).map(|cue| (0, cue)));
    for tick in 1.. {
        if bout.action.phase() == ActionPhase::Neutral {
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
        assert_eq!(bout.action.phase(), ActionPhase::Neutral);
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
fn input_owner_drops_buffered_strike_but_finishes_current_recovery() {
    use KeyCode::*;
    for toggle in [KeyK, F10] {
        let mut app = client();
        crate::framing::register(&mut app);
        press(&mut app, KeyJ);
        for _ in 0..=STARTUP_TICKS + ACTIVE_TICKS {
            frame(&mut app, TICK_MS);
        }
        assert_eq!(bout(&app).action.phase(), ActionPhase::Recovering);
        press(&mut app, KeyN);
        frame(&mut app, TICK_MS);
        assert_eq!(queued(bout(&app)), Some(StrikeWeight::Heavy));
        let recovering = bout(&app).action.state();

        press(&mut app, toggle);
        frame(&mut app, 0);
        assert_eq!(bout(&app).action.state(), recovering);
        assert_eq!(queued(bout(&app)), None);
        for _ in 0..=STRIKE_RECOVERY_TICKS {
            frame(&mut app, TICK_MS);
            assert!(matches!(
                bout(&app).action.state(),
                ActionState::Strike {
                    kind: StrikeWeight::Light,
                    ..
                } | ActionState::Idle
            ));
        }
        assert_eq!(bout(&app).action.state(), ActionState::Idle);
    }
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

type Contact = (usize, Cue);
const CONTACTS: [Contact; 4] = [
    (1, Cue::LightStrike),
    (2, Cue::HeavyStrike),
    (3, Cue::Guard),
    (4, Cue::Guard),
];

#[test]
fn only_position_distinguishes_the_two_guard_notices() {
    // Count perfect matchings by consuming one compatible right vertex per row.
    fn count(right: &mut [Contact], by_position: bool) -> usize {
        let Some(&(position, kind)) = CONTACTS.get(CONTACTS.len() - right.len()) else {
            return 1;
        };
        let mut total = 0;
        for i in 0..right.len() {
            if right[i].1 == kind && (!by_position || right[i].0 == position) {
                right.swap(0, i);
                total += count(&mut right[1..], by_position);
                right.swap(0, i);
            }
        }
        total
    }
    let mut notices = CONTACTS;
    assert_eq!(count(&mut notices, false), 2);
    assert_eq!(count(&mut notices, true), 1);
    notices[2] = notices[3];
    assert_eq!(notices.map(|c| c.1), CONTACTS.map(|c| c.1));
    assert_eq!(count(&mut notices, false), 2);
    assert_eq!(count(&mut notices, true), 0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    Omit,
    Double,
    LatePair,
}

#[derive(Resource, Default)]
struct Delivery {
    fault: Option<(usize, Fault)>,
    saved: Messages<Cue>,
    originals: Vec<Contact>,
    positions: Vec<(usize, usize)>,
    heard: Vec<Contact>,
}

impl Delivery {
    fn send(&mut self, messages: &mut Messages<Cue>, (position, cue): Contact) {
        self.positions.push((messages.write(cue).id, position));
    }
}

// Isolate this fixed tick's writes so old messages keep their IDs and a second
// fixed tick in the same frame cannot intercept an already forwarded contact.
fn isolate(mut messages: ResMut<Messages<Cue>>, mut delivery: ResMut<Delivery>) {
    std::mem::swap(&mut *messages, &mut delivery.saved);
}

fn intercept(mut messages: ResMut<Messages<Cue>>, mut delivery: ResMut<Delivery>) {
    let delivery = &mut *delivery;
    std::mem::swap(&mut *messages, &mut delivery.saved);
    let mut batch = std::mem::take(&mut delivery.saved);
    for cue in batch.drain() {
        if !matches!(cue, Cue::LightStrike | Cue::HeavyStrike | Cue::Guard) {
            messages.write(cue);
            continue;
        }
        let position = delivery.originals.len() + 1;
        let contact = (position, cue);
        delivery.originals.push(contact);
        match delivery.fault {
            Some((target, mode)) if position == target => {
                if mode == Fault::Double {
                    delivery.send(&mut messages, contact);
                    delivery.send(&mut messages, contact);
                }
            }
            _ => delivery.send(&mut messages, contact),
        }
    }
    delivery.saved = batch;
}

fn listen(mut messages: MessageReader<Cue>, mut delivery: ResMut<Delivery>) {
    for (&cue, id) in messages.read_with_id() {
        if matches!(cue, Cue::LightStrike | Cue::HeavyStrike | Cue::Guard) {
            let position = if delivery.fault.is_some() {
                delivery.positions.iter().find(|p| p.0 == id.id).unwrap().1
            } else {
                delivery.heard.len() + 1
            };
            delivery.heard.push((position, cue));
        }
    }
}

fn contact_run(fault: Option<(usize, Fault)>) -> App {
    use KeyCode::*;
    let mut app = client();
    app.insert_resource(Delivery { fault, ..default() })
        .add_systems(Last, listen);
    if fault.is_some() {
        app.add_systems(FixedUpdate, (isolate.before(fight), intercept.after(fight)));
    }
    approach(&mut [&mut app]);
    let mut expected = Vec::new();
    for (index, (key, hp, result)) in [
        (KeyJ, 50, "1 Hit   -10"),
        (KeyN, 35, "2 Hit   -15"),
        (KeyJ, 33, "3 Guarded   -2"),
        (KeyN, 30, "4 Guarded   -3"),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 2 {
            press(&mut app, KeyH);
            frame(&mut app, TICK_MS);
            release(&mut app, KeyH);
        }
        press(&mut app, key);
        let mut resolved = false;
        for _ in 0..60 {
            let before = bout(&app).dummy.health();
            frame(&mut app, TICK_MS);
            if bout(&app).dummy.health() != before {
                assert!(!resolved);
                resolved = true;
                assert_eq!(bout(&app).dummy.health(), hp);
                let world = app.world_mut();
                let (_, text) = world
                    .query::<(&Row, &Text)>()
                    .iter(world)
                    .find(|(row, _)| row.0 == CURRENT_ROW)
                    .unwrap();
                assert_eq!(text.0, result, "{fault:?}");
                let contact = CONTACTS[index];
                if fault.is_none_or(|(target, _)| target != contact.0) {
                    expected.push(contact);
                } else if fault == Some((contact.0, Fault::Double)) {
                    expected.extend([contact; 2]);
                }
            }
            assert_eq!(
                app.world().resource::<Delivery>().heard,
                expected,
                "{fault:?}"
            );
        }
        release(&mut app, key);
        assert!(resolved, "{fault:?} {key:?}");
    }
    if fault.is_some() {
        assert_eq!(app.world().resource::<Delivery>().originals, CONTACTS);
    }
    if let Some((target, Fault::LatePair)) = fault {
        app.world_mut()
            .resource_scope(|world, mut delivery: Mut<Delivery>| {
                let delayed = delivery.originals[target - 1];
                let mut messages = world.resource_mut::<Messages<Cue>>();
                delivery.send(&mut messages, delayed);
                delivery.send(&mut messages, delayed);
            });
        expected.extend([CONTACTS[target - 1]; 2]);
    }
    frame(&mut app, TICK_MS);
    assert_eq!(
        app.world().resource::<Delivery>().heard,
        expected,
        "{fault:?}"
    );
    assert_eq!(bout(&app).dummy.health(), 30);
    assert_replay(&app);
    app
}

#[test]
fn practice_results_and_replay_survive_each_contact_delivery_fault() {
    let clean = contact_run(None);
    let digest = sim(&clean).digest().unwrap();
    for (target, _) in CONTACTS {
        for (mode, count) in [(Fault::Omit, 3), (Fault::Double, 5), (Fault::LatePair, 5)] {
            let app = contact_run(Some((target, mode)));
            assert_eq!(app.world().resource::<Delivery>().heard.len(), count);
            assert_eq!(sim(&app).tick(), sim(&clean).tick());
            assert_eq!(sim(&app).digest().unwrap(), digest);
        }
    }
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
    assert_eq!(bout(&app).action.phase(), ActionPhase::Neutral);
    assert!(!bout(&app).guard && bout(&app).last.is_none());
}

/// The attacker's rules as they were before `ActionFsm`: ready, swinging, or
/// recovering from a held arm.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Before {
    #[default]
    Ready,
    Swing(StrikeWeight, u8),
    Recover(HitReaction, Blow),
}

/// Drives both rule sets with the same random input and compares every tick.
#[test]
fn the_state_machine_keeps_every_tick_of_the_old_rules() {
    let (mut landed, mut missed, mut cancelled) = (0, 0, 0);
    for seed in 1..=24_u32 {
        let mut random = seed;
        let mut roll = |sides: u32| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            (random >> 7) % sides
        };
        let (mut bout, mut attacker) = ring(1500);
        let mut before = Before::Ready;
        let mut queued = None;
        for _ in 0..5000 {
            attacker.at.0[2] = if roll(4) == 0 { 9000 } else { 1500 };
            attacker.moving = roll(2) == 0;
            attacker.tea = roll(5) == 0;
            attacker.dodge_ticks = match attacker.dodge_ticks {
                None if roll(25) == 0 => Some(1),
                Some(tick) if tick + 1 < DODGE_TOTAL_TICKS => Some(tick + 1),
                _ => None,
            };
            let working = roll(30) == 0;
            attacker.busy = attacker.dodge_ticks.is_some() || working;
            let strike = match roll(12) {
                0 => Some(StrikeWeight::Light),
                1 => Some(StrikeWeight::Heavy),
                _ => None,
            };
            let guard = roll(60) == 0;

            queued = strike.or(queued).filter(|_| !attacker.busy);
            match &mut before {
                Before::Ready => {}
                Before::Swing(_, tick) => *tick += 1,
                Before::Recover(reaction, _) => {
                    reaction.advance();
                    if *reaction == HitReaction::default() {
                        before = Before::Ready;
                    }
                }
            }
            if before == Before::Ready
                && let Some(weight) = queued.take()
            {
                before = Before::Swing(weight, 0);
            }
            let cue = bout.tick(Input { strike, guard }, &attacker);
            // The arm on this tick, before any contact changes the state.
            if let Before::Swing(weight, tick) = before {
                let done = cue.is_some() || tick + 1 == STARTUP_TICKS + ACTIVE_TICKS;
                assert!(cue.is_none() || tick >= STARTUP_TICKS);
                let arm = bout.blow();
                let raised = match weight {
                    StrikeWeight::Light => 2.2,
                    StrikeWeight::Heavy => 2.7,
                };
                match tick {
                    0 => assert_eq!(arm, Blow::default()),
                    8 => assert_eq!((arm.weight, arm.lift), (1., raised)),
                    12 => assert_eq!((arm.weight, arm.lift), (1., CONTACT_RAD)),
                    17 => assert_eq!((arm.weight, arm.lift), (1., FOLLOW_RAD)),
                    _ => {}
                }
                if done {
                    let outcome = bout.last.unwrap();
                    assert_eq!(cue.is_some(), outcome != StrikeOutcome::Missed);
                    landed += usize::from(cue.is_some());
                    missed += usize::from(cue.is_none());
                    before = Before::Recover(HitReaction::recovery(outcome), arm);
                }
            } else {
                assert_eq!(cue, None);
                let old = match before {
                    Before::Recover(reaction, from) => {
                        let left =
                            f32::from(reaction.motion_ticks()) / f32::from(STRIKE_RECOVERY_TICKS);
                        Blow {
                            weight: from.weight * smooth(left),
                            lift: from.lift * smooth(left),
                        }
                    }
                    _ => Blow::default(),
                };
                assert_eq!(bout.blow(), old);
                cancelled += usize::from(
                    before != Before::Ready && bout.action.phase() == ActionPhase::Evading,
                );
            }
            // The dummy's machine never drifts from its own counters.
            let reaction = bout.dummy.reaction();
            assert_eq!(bout.dummy_action.flinch_ticks(), reaction.motion_ticks());
            let frozen = bout.dummy_action.phase() == ActionPhase::Frozen;
            assert_eq!(frozen, reaction.hitstop_ticks() > 0);
        }
    }
    assert!(
        landed > 500 && missed > 100 && cancelled > 100,
        "{landed} {missed} {cancelled}"
    );
}

#[test]
fn a_dodge_cancels_only_the_recovery_and_the_arm_still_falls() {
    let (mut bout, mut attacker) = ring(1500);
    bout.tick(heavy(), &attacker);
    let mut heard = 0;
    let mut last = CONTACT_RAD;
    for tick in 1..DODGE_TOTAL_TICKS {
        attacker.dodge_ticks = Some(tick);
        attacker.busy = true;
        heard += usize::from(bout.tick(Input::default(), &attacker).is_some());
        // Contact on tick 6, then six ticks of hitstop.
        let evading = tick >= STARTUP_TICKS + HEAVY_HITSTOP_TICKS;
        assert_eq!(
            bout.action.phase() == ActionPhase::Evading,
            evading,
            "{tick}"
        );
        if evading {
            let lift = bout.blow().lift;
            assert!((0. ..0.2).contains(&(last - lift)), "{tick}: {last} {lift}");
            last = lift;
        }
    }
    assert_eq!(heard, 1);
}

#[test]
fn the_live_machine_follows_the_region_dodge_the_walk_and_the_tea_break() {
    let mut app = client();
    frame(&mut app, TICK_MS);
    let state = |app: &App| bout(app).action.state();
    press(&mut app, KeyCode::KeyT);
    frame(&mut app, TICK_MS);
    frame(&mut app, TICK_MS);
    assert_eq!(state(&app), ActionState::TeaBreak);
    release(&mut app, KeyCode::KeyT);

    press(&mut app, KeyCode::ShiftLeft);
    let mut evaded = 0;
    for _ in 0..DODGE_TOTAL_TICKS + 4 {
        frame(&mut app, TICK_MS);
        let dodge = sim(&app).dodge(0);
        let ticks = dodge.map(|dodge| DODGE_TOTAL_TICKS - dodge.remaining_ticks());
        let seen = match state(&app) {
            ActionState::Dodge { tick, duration } => {
                assert_eq!(duration, DODGE_TOTAL_TICKS);
                Some(tick)
            }
            _ => None,
        };
        assert_eq!(seen, ticks);
        // Both call the same ticks invulnerable.
        let mut struck = bout(&app).action;
        let safe = !struck.apply(ActionEvent::Struck {
            hitstop_ticks: 1,
            flinch_ticks: 1,
        });
        assert_eq!(
            safe,
            dodge.is_some_and(|dodge| dodge.invulnerable_ticks() > 0)
        );
        evaded += usize::from(safe);
    }
    assert!(evaded > 3);
    release(&mut app, KeyCode::ShiftLeft);

    press(&mut app, KeyCode::KeyS);
    for _ in 0..10 {
        frame(&mut app, TICK_MS);
    }
    assert_eq!(state(&app), ActionState::Locomotion);
    release(&mut app, KeyCode::KeyS);
    for _ in 0..60 {
        frame(&mut app, TICK_MS);
    }
    assert_eq!(state(&app), ActionState::Idle);
    assert_replay(&app);
}
