//! Controls card on F1. It exists only while open and never touches other
//! input, the journal or a save.
use crate::{
    customizer::{self, Studio},
    dialogue::Speech,
    hud::{self, AQUA, LIME},
    online::Snapshot,
};
use bevy::prelude::*;

/// Printed on `--help` / `-h` and on argument errors. Never echoes raw args.
pub(crate) const CLI_USAGE: &str = "\
Usage: elnath_client [play options] [appearance options] [capture options]
       elnath_client --help | --version";

/// Printed after `CLI_USAGE` by `--help`. Names inputs, never their values.
pub(crate) const CLI_OPTIONS: &str = "\
Desktop client for Elnath. Each option may be given once.

Play:
  --locale <lang>                  HUD and dialogue locale (en-US, ja-JP)
  --save <path>                    Solo world save file
  --connect <127.0.0.1:port>       Join a local multiplayer zone
  --token <hex>                    Seat token for --connect
  --connect-token-file <path>      Loopback connect token file (standalone)

Appearance & audio:
  --avatar <file.vrm>              Player VRM override (default: yura.vrm)
  --profile <file.json>            v1 character profile JSON (max 64 KiB)
  --overlay <external.vrm>         Local overlay VRM outside Git checkouts
  --voice-pcm <file.pcm>           Local mono PCM voice playback
  --voice-cues <file.json>         Viseme cues for --voice-pcm
  --secondary <stock|xpbd>         Secondary motion solver [default: stock]
  --render-style <hybrid|endfield|zzz>
                                   Character shading style [default: hybrid]
  --detail <full|low>              Screen-space shading detail [default: full]

Capture & inspection (hidden window):
  --smoke <output_dir>             Run smoke capture
  --qa-suite <output_dir>          Run visual QA suite (solo, Vulkan)
  --qa-holdout <output_dir>        Run holdout QA sweep (solo, Vulkan)
  --render-qa <output_dir>         Run render QA suite (solo, Vulkan)
  --render-qa-part <timing|fit|look|shade>
                                   Run one part of --render-qa
  --motion-qa <output_dir>         Run motion QA suite (solo, Vulkan)
  --expect-inventory <CHAINS:COLLIDERS:GROUPS>
                                   Expected spring inventory for --motion-qa
  --inspect-json <file.json>       Export scene inspection alongside a capture
  --inspect-page <DEPTH:SIZE:CURSOR>
                                   Node page for --inspect-json
  --inspect-events <CATEGORY:SEVERITY:CURSOR>
                                   Event filter for --inspect-json

Other:
  -h, --help                       Print this help and exit
  -V, --version                    Print the version and network protocol and exit";

pub(crate) fn cli_help() -> String {
    format!("{CLI_USAGE}\n\n{CLI_OPTIONS}")
}

pub(crate) fn cli_version() -> String {
    format!(
        "{} {}\nPROTOCOL_ID 0x{:016X}",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION"),
        elnath_net::PROTOCOL_ID,
    )
}

pub(crate) fn cli_error() -> String {
    format!("error: unknown, missing or conflicting arguments\n\n{CLI_USAGE}")
}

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
