//! One module per HUD panel. A panel adds its own systems here and submits
//! through `live::QueuedIntent`, so none of them edits `live.rs` or `online.rs`.
use super::RegionJournal;
use crate::online::Snapshot;
use bevy::{
    ecs::{change_detection::Tick, system::SystemParam},
    prelude::*,
};
use elnath_core::RegionId;
use elnath_sim::OwnerMastery;
use std::borrow::Cow;

/// A complete network snapshot takes precedence even during a session change.
#[derive(SystemParam)]
struct PanelData<'w> {
    online: Option<Res<'w, Snapshot>>,
    journal: Option<Res<'w, RegionJournal>>,
}

/// Keep confirmations and pointer presses within one continuous owner session.
#[derive(Clone, Copy, Default)]
struct PanelSession {
    owner: Option<(Tick, RegionId, u16)>,
    tick: u64,
}

impl PanelSession {
    fn continues(self, previous: Self) -> bool {
        self.owner == previous.owner && self.tick >= previous.tick
    }
}

impl PanelData<'_> {
    fn session(&self) -> PanelSession {
        self.online
            .as_ref()
            .map_or_else(PanelSession::default, |s| PanelSession {
                owner: Some((s.added(), s.region, s.owner.slot)),
                tick: s.tick,
            })
    }

    fn mastery(&self) -> Option<Cow<'_, OwnerMastery>> {
        match &self.online {
            Some(snapshot) => Some(Cow::Borrowed(&snapshot.owner.mastery)),
            None => self
                .journal
                .as_ref()?
                .sim()
                .owner_mastery(0)
                .map(Cow::Owned),
        }
    }
}

pub(super) mod civics;
mod combat;
pub(super) mod craft;
mod duel;
pub(super) mod focus;
pub(crate) mod forge;
pub(super) mod plots;
mod stall;
mod wilds;

pub(super) fn register(app: &mut App) {
    for panel in [
        focus::register,
        craft::register,
        combat::register,
        wilds::register,
        stall::register,
        plots::register,
        civics::register,
        forge::register,
        duel::register,
    ] {
        panel(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        customizer::Studio,
        dialogue::Speech,
        live::{Controls, QueuedIntent, input_owner},
    };

    #[test]
    fn connected_focus_reaches_the_server_once_with_other_panel_keys_held() {
        use crate::live::tests::{connect, frame, lines, press};
        use KeyCode::*;
        use elnath_core::DISCIPLINE_FORAGING;

        let (mut app, mut server) = connect(focus::tests::seeded_bladesmith_atlas(), "en-US");
        assert!(!app.world().contains_resource::<RegionJournal>());
        press(&mut app, KeyP);
        frame(&mut app, 17);
        server.update();
        let before = app.world().resource::<Snapshot>().owner.seq;
        for key in [Digit1, Digit6, KeyL, KeyJ] {
            press(&mut app, key);
        }
        for _ in 0..60 {
            frame(&mut app, 17);
            server.update();
        }
        let owner = &app.world().resource::<Snapshot>().owner;
        // One SetFocus and its idle separator, with no repeat while held.
        assert_eq!(owner.seq, before + 2);
        assert_eq!(owner.rejected, None);
        assert_eq!(
            owner.mastery.progression.specialization.focus.slots()[0],
            Some(DISCIPLINE_FORAGING)
        );
        assert!(lines(&mut app).contains("[1] Foraging"));
    }

    pub(super) fn panel_app() -> App {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Controls>()
            .init_resource::<Studio>()
            .insert_resource(Speech::new("en-US"))
            .init_resource::<QueuedIntent>();
        input_owner::register(&mut app);
        app
    }

    /// Measure the refresh system alone, after the first render has warmed its cache.
    pub(super) fn assert_steady<M>(app: &mut App, refresh: impl IntoSystem<(), (), M>) {
        let world = app.world_mut();
        assert!(!world.contains_resource::<RegionJournal>());
        let mut system = IntoSystem::into_system(refresh);
        system.initialize(world);
        system.run((), world).unwrap();
        system.run((), world).unwrap();
        let allocations = crate::heap::allocs(|| {
            for _ in 0..60 {
                world.resource_mut::<Snapshot>().tick += 1;
                system.run((), world).unwrap();
            }
        });
        assert_eq!(allocations, 0);
    }

    pub(super) fn chord(app: &mut App, keys: &[KeyCode]) {
        for &key in keys {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
        }
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }
}
