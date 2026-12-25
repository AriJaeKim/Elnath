//! The solo stamina bar. It only reads `Simulation::stamina`. Connected
//! clients receive no stamina, so they show no bar.
use crate::{dialogue::Speech, dialogue::tr, hud, live::RegionJournal};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_core::{DODGE_COST, MAX_STAMINA, Stamina};
use std::fmt::Write as _;

const TRACK_PX: i32 = 341;
/// Warm coral for low stamina; meets WCAG 2.1 non-text AA (>= 3.0:1) against
/// [`TRACK`] and [`hud::INK`] at both full and [`RESTING_ALPHA`] opacity.
const SPENT: Color = Color::srgb_u8(255, 142, 110);
/// Opaque dark slate recess for the stamina bar track.
const TRACK: Color = Color::srgb_u8(44, 48, 64);
/// Opacity while nothing is coming back: full, or waiting out the delay.
const RESTING_ALPHA: f32 = 0.72;
const STAMINA_PLACEHOLDER: &str = "\u{001f}";

#[derive(Component)]
struct Fill;
#[derive(Component)]
enum Line {
    Amount,
    Hint,
}

pub(crate) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    app.add_systems(Startup, spawn).add_systems(Update, refresh);
}

fn spawn(mut commands: Commands) {
    // Directly above the work panel, clear of the clock plate.
    commands
        .spawn(hud::panel(368, 38, 271, Val::Auto, px(32), hud::AQUA))
        .with_children(|p| {
            p.spawn((hud::row("", 14., Color::WHITE, [10, 3], 190), Line::Amount));
            p.spawn((hud::row("", 14., hud::LIME, [206, 3], 145), Line::Hint));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(24),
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
                BackgroundColor(hud::LIME),
            ));
        });
}

/// Lime when full, aqua below that and coral without enough for a dodge.
/// Dim until stamina is climbing.
fn tone(stamina: Stamina) -> Color {
    let color = if stamina.is_idle() {
        hud::LIME
    } else if stamina.current() < DODGE_COST {
        SPENT
    } else {
        hud::AQUA
    };
    let climbing = !stamina.is_idle() && stamina.regen_delay() == 0;
    color.with_alpha(if climbing { 1. } else { RESTING_ALPHA })
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    amount_parts: Option<(String, String)>,
    hint_low: String,
    hint_ready: String,
    last_current: Option<u16>,
    last_low: Option<bool>,
}

fn reserve_at_least(buf: &mut String, min_cap: usize) {
    if buf.capacity() < min_cap {
        buf.reserve(min_cap - buf.len());
    }
}

fn refresh(
    journal: Res<RegionJournal>,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    fill: Single<(&mut Node, &mut BackgroundColor), With<Fill>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text)>,
) {
    let Some(stamina) = journal.sim().stamina(0) else {
        return;
    };
    let current = stamina.current();
    let low = current < DODGE_COST;
    let (mut node, mut color) = fill.into_inner();
    let width = percent(100. * f32::from(current) / f32::from(MAX_STAMINA));
    if node.width != width {
        node.width = width;
    }
    color.set_if_neq(BackgroundColor(tone(stamina)));

    let speech_tick = Some(speech.last_changed());
    let locale_changed = cache.speech_tick != speech_tick;
    if locale_changed {
        let template = tr!(
            speech,
            "stamina",
            current = STAMINA_PLACEHOLDER,
            max = MAX_STAMINA
        );
        cache.amount_parts = template
            .split_once(STAMINA_PLACEHOLDER)
            .map(|(pre, suf)| (pre.to_owned(), suf.to_owned()));
        cache.hint_low = speech.label("stamina-low");
        cache.hint_ready = speech.label("stamina-keys");
        cache.speech_tick = speech_tick;
    }
    let has_added = !added.is_empty();
    let amount_dirty = locale_changed || has_added || cache.last_current != Some(current);
    let hint_dirty = locale_changed || has_added || cache.last_low != Some(low);
    if !amount_dirty && !hint_dirty {
        return;
    }

    for (line, mut text) in &mut lines {
        match line {
            Line::Amount if amount_dirty => {
                if let Some((pre, suf)) = &cache.amount_parts {
                    reserve_at_least(&mut text.0, pre.len() + 5 + suf.len());
                    text.0.clear();
                    let _ = write!(&mut text.0, "{pre}{current}{suf}");
                } else {
                    let value = tr!(speech, "stamina", current = current, max = MAX_STAMINA);
                    if text.0 != value {
                        text.0 = value;
                    }
                }
            }
            Line::Hint if hint_dirty => {
                let min_cap = cache.hint_low.len().max(cache.hint_ready.len());
                reserve_at_least(&mut text.0, min_cap);
                let hint = if low {
                    &cache.hint_low
                } else {
                    &cache.hint_ready
                };
                text.0.clear();
                text.0.push_str(hint);
            }
            _ => {}
        }
    }
    cache.last_current = Some(current);
    cache.last_low = Some(low);
}

#[cfg(test)]
#[path = "stamina_tests.rs"]
mod tests;

#[cfg(test)]
mod wave_q1b_tests {
    use super::*;
    use crate::hud::tests::{
        wcag_composite_linear, wcag_composite_srgb, wcag_contrast_ratio, wcag_contrast_rgb,
    };
    use elnath_sim::{Atlas, DODGE_RECOVERY_TICKS, DODGE_TICKS, RegionIntent};

    #[test]
    fn steady_state_and_updating_stamina_refresh_allocate_zero_heap() {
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

        let journal_after = |dodges: usize, wait_ticks: usize| {
            let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
            let whole = usize::from(DODGE_TICKS + DODGE_RECOVERY_TICKS);
            for _ in 0..dodges {
                atlas.step(&[RegionIntent::Dodge([0, 1000])]).unwrap();
                for _ in 0..whole {
                    atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
                }
            }
            for _ in 0..wait_ticks {
                atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
            }
            RegionJournal::new(atlas)
        };

        let mut world = World::new();
        world.insert_resource(journal_after(0, 0));
        world.insert_resource(Speech::new("en-US"));
        world.insert_resource(Meter::default());

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems((meter_start, refresh, meter_stop).chain());

        // Initial populate + warm steady frame.
        update.run(&mut world);
        update.run(&mut world);

        // Steady-state unchanged frames must perform 0 heap allocations.
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..60 {
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "steady-state stamina::refresh must allocate 0 heap"
        );

        // Transitions across full -> partial -> low -> regenerating -> full:
        // updating both amount and hint text must perform 0 heap allocations.
        let states = [
            journal_after(1, 0),
            journal_after(2, 0),
            journal_after(3, 0),
            journal_after(3, 80),
            journal_after(3, 140),
            journal_after(0, 0),
        ];
        world.resource_mut::<Meter>().allocs = 0;
        for state in states {
            world.insert_resource(state);
            update.run(&mut world);
        }
        assert_eq!(
            world.resource::<Meter>().allocs,
            0,
            "updating stamina::refresh must allocate 0 heap"
        );

        // Switching locale invalidates the cache cleanly.
        world.insert_resource(Speech::new("ja-JP"));
        update.run(&mut world);
        let amount = world
            .query::<(&Line, &Text)>()
            .iter(&world)
            .find(|(line, _)| matches!(line, Line::Amount))
            .unwrap()
            .1
            .0
            .clone();
        assert!(amount.starts_with("SUTAMINA"), "{amount}");
    }

    #[test]
    fn stamina_palette_meets_wcag_aa_contrast() {
        let ink = wcag_composite_srgb(hud::INK, hud::INK);
        let track = wcag_composite_srgb(TRACK, TRACK);

        // Text pairs on INK >= 4.5:1.
        for (name, fg) in [("WHITE", Color::WHITE), ("LIME", hud::LIME)] {
            let ratio = wcag_contrast_ratio(fg, hud::INK);
            assert!(
                ratio >= 4.5,
                "stamina text {name} on INK contrast {ratio:.2}:1 < 4.5:1"
            );
        }

        // Fill bar non-text UI states >= 3.0:1 against TRACK and INK (both sRGB and linear blend).
        for (name, base) in [("LIME", hud::LIME), ("AQUA", hud::AQUA), ("SPENT", SPENT)] {
            for alpha in [1.0, RESTING_ALPHA] {
                let fg = base.with_alpha(alpha);
                let srgb_vs_track = wcag_contrast_rgb(wcag_composite_srgb(fg, TRACK), track);
                let lin_vs_track = wcag_contrast_rgb(wcag_composite_linear(fg, TRACK), track);
                let srgb_vs_ink = wcag_contrast_rgb(wcag_composite_srgb(fg, hud::INK), ink);
                assert!(
                    srgb_vs_track >= 3.0 && lin_vs_track >= 3.0 && srgb_vs_ink >= 3.0,
                    "stamina fill {name}@{alpha} contrast failed AA: srgb/track={srgb_vs_track:.2}, lin/track={lin_vs_track:.2}, srgb/ink={srgb_vs_ink:.2}"
                );
            }
        }
    }
}
