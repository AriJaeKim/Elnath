//! Controls card on F1: play controls, then photo mode and sound, then closed.
//! It exists only while open and never touches other input, the journal or a
//! save.
use crate::{
    customizer::{self, Studio},
    dialogue::Speech,
    glyphs::{ActiveGlyphFamily, GlyphFamily, PromptControl, glyph_label_for_action},
    hud::{self, AQUA, LIME},
    input::{CrossHotbarLite, HotbarAction, HotbarResource},
    online::Snapshot,
    scaffold::{OnboardingScaffold, ScaffoldPrompt},
};
use bevy::{ecs::system::SystemParam, prelude::*};
use std::borrow::Cow;

/// Printed on `--help` / `-h` and on argument errors. Never echoes raw args.
pub(crate) const CLI_USAGE: &str = "\
Usage: elnath_client [play options] [appearance options] [capture options]
       elnath_client --help | --version";

/// Printed after `CLI_USAGE` by `--help`. Names inputs, never their values.
pub(crate) fn cli_help() -> String {
    format!(
        "{CLI_USAGE}\n\n\
Desktop client for Elnath. Each option may be given once.

Play:
  --locale <lang>                  HUD and dialogue locale (en-US, ja-JP)
  --save <path>                    Solo world save file
  --connect <127.0.0.1:port>       Join a local multiplayer zone
  --token <hex>                    Seat token for --connect
  --connect-token-file <path>      Loopback connect token file (standalone)

Appearance & audio:
  --avatar <file.vrm>              Player VRM override (default: {default_avatar})
  --profile <file.json>            v1 character profile JSON (max 64 KiB)
  --overlay <external.vrm>         Local overlay VRM outside Git checkouts
  --voice-pcm <file.pcm>           Local mono PCM voice playback
  --voice-cues <file.json>         Viseme cues for --voice-pcm
  --secondary <stock|xpbd>         Secondary motion solver [default: stock]
  --render-style <hybrid|endfield|zzz>
                                   Character shading style [default: hybrid]
  --detail <full|low>              Screen-space shading detail [default: full]
  --photo <file.png>               Where F12 saves a photo-mode picture

Capture (hidden window):
  --smoke <output_dir>             Run smoke capture
  --qa-suite <output_dir>          Run visual QA suite (solo, Vulkan)
  --qa-holdout <output_dir>        Run holdout QA sweep (solo, Vulkan)
  --render-qa <output_dir>         Run render QA suite (solo, Vulkan)
  --render-qa-part <timing|fit|look|shade>
                                   Run one part of --render-qa
  --motion-qa <output_dir>         Run motion QA suite (solo, Vulkan)
  --expect-inventory <CHAINS:COLLIDERS:GROUPS>
                                   Expected spring inventory for --motion-qa

Inspection:
  --inspect-json <file.json>       Export scene inspection alongside a capture
  --inspect-live <port>            Read-only TCP on 127.0.0.1 (off by default)
                                   Port 0 prints an assigned port. Send NEXT
                                   followed by LF per JSON line until next_page
                                   is null. Reconnect for a new snapshot.
                                   One reader at a time. 30 s per command,
                                   10 s per response, 120 s per connection.
  --inspect-page <DEPTH:SIZE:CURSOR>
                                   Node depth, page size and starting cursor
  --inspect-events <CATEGORY:SEVERITY:CURSOR>
                                   Event filter and starting cursor

Other:
  -h, --help                       Print this help and exit
  -V, --version                    Print the version and network protocol and exit",
        default_avatar = crate::avatar::YURA.file
    )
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
        app.add_systems(
            Update,
            toggle
                .after(customizer::edit)
                .after(crate::framing::pose)
                .before(crate::framing::clear_view)
                .before(hud::guidance)
                .before(hud::fit),
        );
    }
}

/// What to press. Caps are not translated.
#[derive(Clone, Copy)]
enum Cap {
    /// The same on every device: only the keyboard has it.
    Key(&'static str),
    Control(PromptControl),
    Action(HotbarAction),
    Pair(HotbarAction, HotbarAction),
}

impl Cap {
    fn text(self, glyphs: &ActiveGlyphFamily, hotbar: &CrossHotbarLite) -> Cow<'static, str> {
        // An action with no controller slot still has its key.
        let action = |action| {
            glyphs
                .action_label(hotbar, action)
                .or_else(|| glyph_label_for_action(GlyphFamily::KeyboardMouse, hotbar, action))
                .unwrap_or_default()
        };
        match self {
            Self::Key(key) => key.into(),
            Self::Control(control) => glyphs.label_with_hotbar(control, hotbar).into(),
            Self::Action(one) => action(one).into(),
            Self::Pair(one, other) => format!("{} / {}", action(one), action(other)).into(),
        }
    }
}

/// The kind of play whose card lists a group.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Always,
    Solo,
    Connected,
}

struct Group {
    title: &'static str,
    shown: Shown,
    /// Each cap and the message beside it.
    rows: &'static [(Cap, &'static str)],
}

const GROUPS: [Group; 5] = [
    Group {
        title: "help-movement",
        shown: Shown::Always,
        rows: &[
            (Cap::Control(PromptControl::Move), "help-walk"),
            (Cap::Control(PromptControl::Jump), "help-jump"),
            (Cap::Control(PromptControl::Dodge), "help-dodge"),
            (Cap::Key("LEFT/RIGHT"), "help-orbit"),
            (Cap::Key("UP/DOWN"), "help-zoom"),
        ],
    },
    Group {
        title: "help-village",
        shown: Shown::Always,
        rows: &[
            (Cap::Control(PromptControl::Interact), "help-greet"),
            (Cap::Control(PromptControl::Gather), "help-gather"),
            (Cap::Control(PromptControl::Craft), "help-craft"),
            (Cap::Control(PromptControl::CycleRecipe), "help-recipe"),
            (Cap::Control(PromptControl::Gift), "help-gift"),
            (Cap::Control(PromptControl::UseItem), "help-use"),
        ],
    },
    Group {
        title: "help-practice",
        shown: Shown::Solo,
        rows: &[
            (
                Cap::Pair(HotbarAction::LightStrike, HotbarAction::HeavyStrike),
                "help-strikes",
            ),
            (Cap::Action(HotbarAction::ToggleShield), "help-shield"),
            (Cap::Action(HotbarAction::TeaBreak), "help-tea"),
        ],
    },
    Group {
        title: "help-combat",
        shown: Shown::Connected,
        rows: &[
            (
                Cap::Pair(HotbarAction::LightStrike, HotbarAction::HeavyStrike),
                "help-strikes",
            ),
            (Cap::Action(HotbarAction::ToggleShield), "help-guard"),
        ],
    },
    Group {
        title: "help-visuals",
        shown: Shown::Always,
        rows: &[
            (Cap::Key("F6"), "help-face"),
            (Cap::Key("F7"), "help-wind"),
            (Cap::Key("F8"), "help-style"),
            (Cap::Key("F9"), "help-detail"),
            (Cap::Control(PromptControl::Customize), "help-customize"),
            (Cap::Key("M"), "help-sound"),
            // No key changes the language. It is a launch option.
            (Cap::Key("--locale"), "help-locale"),
        ],
    },
];

/// The F11 row names its own state, so it has one message for each.
const MOTION_OFF: &str = "help-motion-off";
const MOTION_ON: &str = "help-motion-on";

/// The second page. `framing::pose`, `framing::toggle_motion`,
/// `photo_export::shoot` and `sound::toggle` read these keys.
const MORE: [Group; 2] = [
    Group {
        title: "help-photo",
        shown: Shown::Always,
        rows: &[
            (Cap::Key("F10 / ESC"), "help-photo-mode"),
            (Cap::Key("A D / , ."), "help-photo-orbit"),
            (Cap::Key("W/S PgUp/Dn"), "help-photo-tilt"),
            (Cap::Key("HOME/END"), "help-photo-reach"),
            (Cap::Key("- ="), "help-photo-lens"),
            (Cap::Key("[ ]"), "help-photo-roll"),
            (Cap::Key("BACKSPACE"), "help-photo-reset"),
            (Cap::Key("F12"), "help-photo-save"),
            (Cap::Key("F11"), MOTION_OFF),
        ],
    },
    Group {
        title: "help-mix",
        shown: Shown::Always,
        rows: &[
            (Cap::Key("M"), "help-sound"),
            (Cap::Key("F2 / F3"), "help-bus-world"),
            (Cap::Key("F4 / F5"), "help-bus-work"),
            (Cap::Key("DEL"), "help-bus-lower"),
            (Cap::Key("INS"), "help-bus-raise"),
            (Cap::Key("DEL+INS"), "help-bus-reset"),
        ],
    },
];

/// The page, device, motion state and onboarding prompt the open card shows.
#[derive(Component, Clone, Copy, PartialEq)]
pub(crate) struct Card {
    /// The second page, with photo mode and sound.
    more: bool,
    photo: bool,
    reduce_motion: bool,
    family: GlyphFamily,
    prompt: Option<ScaffoldPrompt>,
}

#[derive(SystemParam)]
struct Prompts<'w> {
    glyphs: Res<'w, ActiveGlyphFamily>,
    hotbar: Res<'w, HotbarResource>,
    scaffold: Res<'w, OnboardingScaffold>,
    rig: Option<Res<'w, crate::framing::PhotoCameraRig>>,
}

fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    studio: Res<Studio>,
    speech: Res<Speech>,
    online: Option<Res<Snapshot>>,
    prompts: Prompts,
    card: Option<Single<(Entity, &Card)>>,
    mut commands: Commands,
) {
    let pressed = keys.just_pressed(KeyCode::F1);
    let rig = prompts.rig.as_deref();
    let photo = rig.is_some_and(|rig| rig.active);
    let mut current = Card {
        photo,
        more: photo,
        reduce_motion: rig.is_some_and(|rig| rig.reduce_motion),
        family: prompts.glyphs.active(),
        prompt: if photo {
            None
        } else {
            prompts.scaffold.active_prompt()
        },
    };
    let open = if let Some(card) = card {
        let (id, shown) = *card;
        current.more |= shown.more || pressed;
        let closing = (pressed && shown.more) || studio.open || (shown.photo && !photo);
        if !closing && *shown == current {
            return;
        }
        commands.entity(id).despawn();
        !closing
    } else {
        pressed && !studio.open
    };
    if open {
        let (glyphs, hotbar) = (&prompts.glyphs, &prompts.hotbar.0);
        spawn_for(
            &mut commands,
            &speech,
            online.is_some(),
            glyphs,
            hotbar,
            current,
        );
    }
}

/// One page of the keyboard card without a prompt, for the HUD layout check.
#[cfg(test)]
pub(crate) fn spawn(commands: &mut Commands, speech: &Speech, connected: bool, more: bool) {
    let glyphs = ActiveGlyphFamily::new();
    let card = Card {
        more,
        photo: false,
        reduce_motion: false,
        family: glyphs.active(),
        prompt: None,
    };
    spawn_for(
        commands,
        speech,
        connected,
        &glyphs,
        &CrossHotbarLite::DEFAULT,
        card,
    );
}

/// Fills the column between the left and right HUD plates, above the toast
/// and the practice readout.
fn spawn_for(
    commands: &mut Commands,
    speech: &Speech,
    connected: bool,
    glyphs: &ActiveGlyphFamily,
    hotbar: &CrossHotbarLite,
    card: Card,
) {
    const WIDTH: i32 = 490;
    const ROW: i32 = 17;
    const HEADING: i32 = 22;
    let page: &[Group] = if card.more { &MORE } else { &GROUPS };
    let hidden = if connected {
        Shown::Solo
    } else {
        Shown::Connected
    };
    let groups = || page.iter().filter(|group| group.shown != hidden);
    let height = 44
        + groups()
            .map(|group| HEADING + ROW * group.rows.len() as i32)
            .sum::<i32>()
        + if card.prompt.is_some() { ROW } else { 0 };
    let mut root = commands.spawn((
        card,
        hud::panel(WIDTH, height, 700 - height, Val::Auto, px(412), AQUA),
        GlobalZIndex(40),
    ));
    if card.photo {
        root.insert(crate::framing::PhotoOverlay);
    }
    root.with_children(|p| {
        let title = speech.label(if card.more {
            "help-more"
        } else if connected {
            "help-connected"
        } else {
            "help-solo"
        });
        p.spawn(hud::row(title, 17., LIME, [16, 9], 330));
        // The message names the key. A controller has its own button.
        let key = glyphs.label_with_hotbar(PromptControl::Help, hotbar);
        let close = if card.more { "help-close" } else { "help-next" };
        let close = speech.label(close).replace("F1", key);
        p.spawn(hud::row(close, 14., AQUA, [362, 11], 110));
        let mut y = 34;
        for group in groups() {
            let title = speech.label(group.title);
            p.spawn(hud::row(title, 14., LIME, [16, y + 5], 456));
            y += HEADING;
            for &(cap, action) in group.rows {
                let cap = cap.text(glyphs, hotbar);
                p.spawn(hud::row(cap, 14., AQUA, [16, y], 92));
                let action = speech.label(if card.reduce_motion && action == MOTION_OFF {
                    MOTION_ON
                } else {
                    action
                });
                p.spawn(hud::row(action, 14., Color::WHITE, [116, y], 356));
                y += ROW;
            }
        }
        if let Some(prompt) = card.prompt {
            p.spawn(hud::row(prompt.format(speech), 14., LIME, [16, y + 3], 456));
        }
    });
}

#[cfg(test)]
#[path = "help_tests.rs"]
mod tests;
