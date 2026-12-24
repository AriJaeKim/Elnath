//! The solo stamina bar. It only reads `Simulation::stamina`. Connected
//! clients receive no stamina, so they show no bar.
use crate::{dialogue::Speech, dialogue::tr, hud, live::RegionJournal};
use bevy::prelude::*;
use elnath_core::{DODGE_COST, MAX_STAMINA, Stamina};

const TRACK_PX: i32 = 341;
const SPENT: Color = Color::srgb_u8(255, 122, 92);
/// Opacity while nothing is coming back: full, or waiting out the delay.
const RESTING_ALPHA: f32 = 0.55;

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
                BackgroundColor(Color::WHITE.with_alpha(0.16)),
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

fn refresh(
    journal: Res<RegionJournal>,
    speech: Res<Speech>,
    fill: Single<(&mut Node, &mut BackgroundColor), With<Fill>>,
    mut lines: Query<(&Line, &mut Text)>,
) {
    let Some(stamina) = journal.sim().stamina(0) else {
        return;
    };
    let (mut node, mut color) = fill.into_inner();
    let width = percent(100. * f32::from(stamina.current()) / f32::from(MAX_STAMINA));
    if node.width != width {
        node.width = width;
    }
    color.set_if_neq(BackgroundColor(tone(stamina)));
    for (line, mut text) in &mut lines {
        let value = match line {
            Line::Amount => tr!(
                speech,
                "stamina",
                current = stamina.current(),
                max = MAX_STAMINA
            ),
            Line::Hint if stamina.current() < DODGE_COST => speech.label("stamina-low"),
            Line::Hint => speech.label("stamina-keys"),
        };
        if text.0 != value {
            text.0 = value;
        }
    }
}

#[cfg(test)]
#[path = "stamina_tests.rs"]
mod tests;
