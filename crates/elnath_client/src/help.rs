//! Controls card on F1. It exists only while open and never touches other
//! input, the journal or a save.
use crate::{
    customizer::{self, Studio},
    dialogue::Speech,
    hud::{self, AQUA, LIME},
    online::Snapshot,
};
use bevy::prelude::*;

/// Hidden captures get no card, so F1 cannot change a picture.
pub fn register(app: &mut App, capture: bool) {
    if !capture {
        // K has settled before F1 is read. New rows are fitted before layout.
        app.add_systems(Update, toggle.after(customizer::edit).before(hud::fit));
    }
}

struct Group {
    title: &'static str,
    solo_only: bool,
    /// Key caps, which are not translated, and the message beside each.
    rows: &'static [(&'static str, &'static str)],
}

const GROUPS: [Group; 4] = [
    Group {
        title: "help-movement",
        solo_only: false,
        rows: &[
            ("WASD", "help-walk"),
            ("SPACE", "help-jump"),
            ("LEFT/RIGHT", "help-orbit"),
            ("UP/DOWN", "help-zoom"),
        ],
    },
    Group {
        title: "help-village",
        solo_only: false,
        rows: &[
            ("E", "help-greet"),
            ("F", "help-gather"),
            ("C", "help-craft"),
            ("R", "help-recipe"),
            ("G", "help-gift"),
            ("U", "help-use"),
        ],
    },
    Group {
        title: "help-practice",
        solo_only: true,
        rows: &[
            ("SHIFT", "help-dodge"),
            ("J / N", "help-strikes"),
            ("H", "help-shield"),
            ("T", "help-tea"),
        ],
    },
    Group {
        title: "help-visuals",
        solo_only: false,
        rows: &[
            ("F6", "help-face"),
            ("F7", "help-wind"),
            ("F8", "help-style"),
            ("F9", "help-detail"),
            ("K", "help-customize"),
            ("M", "help-sound"),
            // No key changes the language. It is a launch option.
            ("--locale", "help-locale"),
        ],
    },
];

#[derive(Component)]
pub(crate) struct Card;

fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    studio: Res<Studio>,
    speech: Res<Speech>,
    online: Option<Res<Snapshot>>,
    card: Option<Single<Entity, With<Card>>>,
    mut commands: Commands,
) {
    let pressed = keys.just_pressed(KeyCode::F1);
    if let Some(card) = card {
        if pressed || studio.open {
            commands.entity(*card).despawn();
        }
    } else if pressed && !studio.open {
        spawn(&mut commands, &speech, online.is_some());
    }
}

/// Fills the column between the left and right HUD plates, above the toast
/// and the practice readout.
pub(crate) fn spawn(commands: &mut Commands, speech: &Speech, connected: bool) {
    const WIDTH: i32 = 490;
    const ROW: i32 = 17;
    const HEADING: i32 = 25;
    let groups = || {
        GROUPS
            .iter()
            .filter(|group| !(connected && group.solo_only))
    };
    let height = 44
        + groups()
            .map(|group| HEADING + ROW * group.rows.len() as i32)
            .sum::<i32>();
    commands
        .spawn((
            Card,
            hud::panel(WIDTH, height, 700 - height, Val::Auto, px(412), AQUA),
            GlobalZIndex(40),
        ))
        .with_children(|p| {
            let title = speech.label(if connected {
                "help-connected"
            } else {
                "help-solo"
            });
            p.spawn(hud::row(title, 17., LIME, [16, 9], 330));
            let close = speech.label("help-close");
            p.spawn(hud::row(close, 14., AQUA, [362, 11], 110));
            let mut y = 34;
            for group in groups() {
                let title = speech.label(group.title);
                p.spawn(hud::row(title, 14., LIME, [16, y + 5], 456));
                y += HEADING;
                for &(key, action) in group.rows {
                    p.spawn(hud::row(key, 14., AQUA, [16, y], 92));
                    let action = speech.label(action);
                    p.spawn(hud::row(action, 14., Color::WHITE, [116, y], 356));
                    y += ROW;
                }
            }
        });
}

#[cfg(test)]
#[path = "help_tests.rs"]
mod tests;
