//! Solo Shift dodges through the live client, and the bar that shows their cost.
use super::*;
use crate::Motion;
use crate::live::tests::{assert_replay, client, client_in, frame, lines, press, sim};
use crate::sound::Cue;
use bevy::ecs::{message::Messages, system::RunSystemOnce};
use elnath_core::{PositionMm, STAMINA_REGEN_DELAY_TICKS, STAMINA_REGEN_PER_TICK};
use elnath_sim::{Atlas, DODGE_DISTANCE_MM, DODGE_RECOVERY_TICKS, DODGE_TICKS, RegionIntent};

// Just over one 60 Hz tick, so every frame advances the simulation.
const TICK_MS: u64 = 17;
const WHOLE_DODGE_TICKS: u32 = (DODGE_TICKS + DODGE_RECOVERY_TICKS) as u32;

fn release(app: &mut App, key: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(key);
}

/// Press and let go within one frame.
fn tap(app: &mut App, key: KeyCode) {
    press(app, key);
    frame(app, TICK_MS);
    release(app, key);
}

fn wait(app: &mut App, frames: u32) {
    for _ in 0..frames {
        frame(app, TICK_MS);
    }
}

fn whooshes(app: &mut App) -> usize {
    app.world_mut()
        .resource_mut::<Messages<Cue>>()
        .drain()
        .filter(|cue| *cue == Cue::Dodge)
        .count()
}

fn current(app: &App) -> u16 {
    sim(app).stamina(0).unwrap().current()
}

fn at(app: &App) -> Vec2 {
    let PositionMm([x, _, z]) = sim(app).actor(0).unwrap();
    Vec2::new(x as f32, z as f32)
}

fn heading(app: &App) -> Vec2 {
    let [x, z] = sim(app).dodge(0).unwrap().direction();
    Vec2::new(f32::from(x), f32::from(z)).normalize()
}

fn bar(app: &mut App) -> (Val, Color) {
    let world = app.world_mut();
    let (node, color) = world
        .query_filtered::<(&Node, &BackgroundColor), With<Fill>>()
        .single(world)
        .unwrap();
    (node.width, color.0)
}

#[test]
fn either_shift_dodges_along_the_walk_or_the_facing() {
    let mut app = client();
    wait(&mut app, 2);

    // Walking: along the walk, not wherever the body last turned.
    press(&mut app, KeyCode::KeyD);
    let from = at(&app);
    wait(&mut app, 20);
    let walk = (at(&app) - from).normalize();
    tap(&mut app, KeyCode::ShiftLeft);
    assert!(heading(&app).dot(walk) > 0.999);
    // One frame is one tick or two, and none of the delay has passed.
    assert_eq!(current(&app), MAX_STAMINA - DODGE_COST);
    release(&mut app, KeyCode::KeyD);
    wait(&mut app, WHOLE_DODGE_TICKS + 5);
    assert!(sim(&app).dodge(0).is_none());

    // Standing: straight ahead, for the whole distance.
    let facing = {
        let world = app.world_mut();
        let motion = world
            .query_filtered::<&Motion, With<crate::Player>>()
            .single(world)
            .unwrap();
        (motion.facing.unwrap() * Vec3::Z).xz()
    };
    assert!(facing.dot(walk) > 0.999);
    let from = at(&app);
    tap(&mut app, KeyCode::ShiftRight);
    assert!(heading(&app).dot(facing) > 0.999);
    wait(&mut app, WHOLE_DODGE_TICKS);
    let moved = at(&app) - from;
    assert!(moved.normalize().dot(facing) > 0.999);
    assert!((moved.length() - DODGE_DISTANCE_MM as f32).abs() < 20.);
    assert_replay(&app);
}

#[test]
fn a_dodge_before_the_first_step_still_has_a_direction() {
    let mut app = client();
    tap(&mut app, KeyCode::ShiftLeft);
    assert!(sim(&app).dodge(0).is_some());
    assert_replay(&app);
}

#[test]
fn shift_spam_is_heard_once_a_dodge_and_stops_when_tired() {
    let mut app = client();
    wait(&mut app, 2);
    whooshes(&mut app);
    press(&mut app, KeyCode::KeyD);
    let (mut paid, mut heard, mut said) = (0, 0, vec![]);
    let mut beside_wall = false;
    let first = sim(&app).tick();
    while sim(&app).tick() < first + 200 {
        let (tick, was, had) = (sim(&app).tick(), at(&app), current(&app));
        tap(&mut app, KeyCode::ShiftLeft);
        // A refusal costs neither the tick nor the step.
        assert!(sim(&app).tick() > tick);
        assert!(at(&app).distance(was) > 1., "stopped at {tick}");
        // The third dodge ends inside a house's clearance, where walking goes on.
        let ready = sim(&app)
            .dodge(0)
            .is_none_or(|dodge| dodge.motion_ticks() == 0);
        beside_wall |= ready
            && !app
                .world()
                .resource::<crate::Valley>()
                .clear(at(&app) / 1000.);
        heard += whooshes(&mut app);
        // Only a dodge spends, so this counts them without the cue's own test.
        paid += usize::from(current(&app) < had);
        let shown = lines(&mut app);
        for reason in ["Still dodging", "Not enough stamina"] {
            if shown.contains(reason) && !said.contains(&reason) {
                said.push(reason);
            }
        }
    }
    assert_eq!(said, ["Still dodging", "Not enough stamina"]);
    // Three from a full bar, then a fourth once 180 has come back.
    assert_eq!((paid, heard), (4, 4));
    assert!(beside_wall);
    release(&mut app, KeyCode::KeyD);
    assert_replay(&app);
}

#[test]
fn three_dodges_empty_the_bar_and_it_climbs_back() {
    for (locale, full, ready, tired) in [
        (
            "en-US",
            "STAMINA   600/600",
            "SHIFT Dodge",
            "Catch your breath",
        ),
        (
            "ja-JP",
            "SUTAMINA   600/600",
            "SHIFT Kaihi",
            "Iki o totonoeyou",
        ),
    ] {
        let mut app = client_in(locale);
        wait(&mut app, 2);
        whooshes(&mut app);
        assert!(lines(&mut app).contains(full));
        assert!(lines(&mut app).contains(ready));
        assert_eq!(
            bar(&mut app),
            (percent(100), hud::LIME.with_alpha(RESTING_ALPHA))
        );
        // Messages last two frames, so count the cues of every frame.
        let mut heard = 0;
        for left in [420, 240, 60] {
            tap(&mut app, KeyCode::ShiftLeft);
            heard += whooshes(&mut app);
            assert_eq!(current(&app), left);
            assert_eq!(bar(&mut app).0, percent(f32::from(left) / 6.));
            assert!(lines(&mut app).contains(&format!("{left}/600")));
            for _ in 0..WHOLE_DODGE_TICKS {
                frame(&mut app, TICK_MS);
                heard += whooshes(&mut app);
            }
        }
        assert_eq!(heard, 3);
        assert!(lines(&mut app).contains(tired));
        assert_eq!(bar(&mut app).1, SPENT.with_alpha(RESTING_ALPHA));

        // A fourth is refused aloud, in the player's language, and is silent.
        tap(&mut app, KeyCode::ShiftLeft);
        assert!(sim(&app).dodge(0).is_none());
        assert_eq!(current(&app), 60);
        assert_eq!(whooshes(&mut app), 0);
        let refusal = app.world().resource::<Speech>().label("reason-stamina");
        assert!(lines(&mut app).contains(&refusal));

        for _ in 0..STAMINA_REGEN_DELAY_TICKS {
            if sim(&app).stamina(0).unwrap().regen_delay() > 0 {
                frame(&mut app, TICK_MS);
            }
        }
        assert_eq!(bar(&mut app).1, SPENT);
        wait(&mut app, u32::from(DODGE_COST / STAMINA_REGEN_PER_TICK));
        assert_eq!(bar(&mut app).1, hud::AQUA);
        assert!(lines(&mut app).contains(ready));
        wait(&mut app, u32::from(MAX_STAMINA / STAMINA_REGEN_PER_TICK));
        assert!(lines(&mut app).contains(full));
        assert_replay(&app);
    }
}

#[test]
fn a_dodge_in_the_air_is_refused() {
    let mut app = client();
    wait(&mut app, 2);
    tap(&mut app, KeyCode::Space);
    wait(&mut app, 3);
    tap(&mut app, KeyCode::ShiftLeft);
    assert!(sim(&app).dodge(0).is_none());
    assert_eq!(current(&app), MAX_STAMINA);
    assert!(lines(&mut app).contains("Dodge needs footing"));
    assert_replay(&app);
}

#[test]
fn the_open_customizer_keeps_shift() {
    let mut app = client();
    wait(&mut app, 2);
    whooshes(&mut app);
    // The frame that opens it, while open, and after it closes.
    press(&mut app, KeyCode::ShiftLeft);
    tap(&mut app, KeyCode::KeyK);
    release(&mut app, KeyCode::ShiftLeft);
    tap(&mut app, KeyCode::ShiftLeft);
    tap(&mut app, KeyCode::ShiftRight);
    assert!(app.world().resource::<crate::customizer::Studio>().open);
    tap(&mut app, KeyCode::KeyK);
    wait(&mut app, 5);
    assert!(sim(&app).dodge(0).is_none());
    assert_eq!(current(&app), MAX_STAMINA);
    assert_eq!(whooshes(&mut app), 0);
    // Shift works again.
    tap(&mut app, KeyCode::ShiftLeft);
    assert!(sim(&app).dodge(0).is_some());
    assert_replay(&app);
}

#[test]
fn the_bar_stays_on_its_plate_and_clear_of_the_others() {
    use bevy::ui::UiGlobalTransform;
    for tag in ["en-US", "ja-JP"] {
        let mut app = crate::hud::tests::layout(Speech::new(tag));
        let atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        app.insert_resource(RegionJournal::new(atlas));
        app.world_mut().run_system_once(spawn).unwrap();
        // Full, then spent: each hint and each length of the count.
        for dodges in [0, 3] {
            let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
            for _ in 0..dodges {
                atlas.step(&[RegionIntent::Dodge([0, 1000])]).unwrap();
                for _ in 0..WHOLE_DODGE_TICKS {
                    atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
                }
            }
            app.insert_resource(RegionJournal::new(atlas));
            app.world_mut().run_system_once(refresh).unwrap();
            let texts = crate::hud::tests::placed(&mut app);
            let world = app.world_mut();
            let plate = world
                .query_filtered::<&ChildOf, With<Line>>()
                .iter(world)
                .next()
                .unwrap()
                .parent();
            let own: Vec<_> = texts.iter().filter(|text| text.0 == plate).collect();
            assert_eq!(own.len(), 2);
            for (_, area, edge, text) in &own {
                assert!(area.width() > 1. && area.max.x <= *edge, "{tag} {text}");
            }
            assert!(own[0].1.intersect(own[1].1).is_empty(), "{tag} {own:?}");

            let rect = |world: &World, entity| {
                let size = world.get::<ComputedNode>(entity).unwrap().size;
                let at = world.get::<UiGlobalTransform>(entity).unwrap().translation;
                Rect::from_center_size(at, size)
            };
            let mine = rect(world, plate);
            // The customizer covers the plates below it by design.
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
}

#[test]
fn staged_qa_suites_run_without_the_bar() {
    let mut app = App::new();
    app.insert_resource(crate::qa::Suite::new("traveler.vrm".into()));
    register(&mut app);
    app.update();
    let mut fills = app.world_mut().query::<&Fill>();
    assert_eq!(fills.iter(app.world()).count(), 0);
    // The same query finds the bar in play.
    let mut app = client();
    let mut fills = app.world_mut().query::<&Fill>();
    assert_eq!(fills.iter(app.world()).count(), 1);
}
