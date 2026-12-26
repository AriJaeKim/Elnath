//! One module per HUD panel. A panel adds its own systems here and submits
//! through `live::QueuedIntent`, so none of them edits `live.rs` or `online.rs`.
use bevy::prelude::App;

pub(super) mod civics;
mod combat;
pub(super) mod craft;
mod duel;
pub(super) mod focus;
pub(crate) mod forge;
pub(super) mod plots;
mod wilds;

pub(super) fn register(app: &mut App) {
    for panel in [
        focus::register,
        craft::register,
        combat::register,
        wilds::register,
        plots::register,
        civics::register,
        forge::register,
        duel::register,
    ] {
        panel(app);
    }
}
