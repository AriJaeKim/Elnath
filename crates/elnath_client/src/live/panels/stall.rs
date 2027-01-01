//! Solo stall. The network board has no resident stock or listing identifiers.
use crate::{
    dialogue::Speech,
    hud,
    live::{Controls, QueuedIntent, REACH_SQ_MM, RegionJournal, distance_sq, input_owner, sample},
};
use bevy::prelude::*;
use elnath_sim::{BUY_COST, ListingId, RegionIntent, Simulation};

#[derive(Component, Default)]
struct Stall {
    selected: Option<ListingId>,
    expired: bool,
    shown: Option<RegionIntent>,
    label_key: Option<(usize, usize, elnath_core::ItemKind, Option<RegionIntent>)>,
}

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) || !app.world().contains_resource::<RegionJournal>() {
        return;
    }
    app.add_systems(Startup, |mut commands: Commands| {
        commands
            .spawn((
                Name::new("Village stall panel"),
                Stall::default(),
                hud::panel(362, 36, 322, px(8), Val::Auto, hud::LIME),
                Visibility::Hidden,
            ))
            .with_child(hud::row("", 14., Color::WHITE, [8, 7], 346));
    })
    .add_systems(PreUpdate, input.after(input_owner::resolve).before(sample))
    .add_systems(Update, refresh);
}

fn position(sim: &Simulation, selected: ListingId) -> Option<usize> {
    sim.market()
        .iter()
        .position(|item| ListingId::of(*item) == Some(selected))
}

fn offer(sim: &Simulation, listing: ListingId) -> Option<RegionIntent> {
    position(sim, listing)?;
    let mut raw = sim
        .inventory(0)?
        .items()
        .iter()
        .enumerate()
        .filter_map(|(slot, item)| item.provenance.is_none().then_some(slot));
    let mut payment = [0; BUY_COST];
    for slot in &mut payment {
        *slot = raw.next()?;
    }
    Some(RegionIntent::Buy { listing, payment })
}

fn nearby(sim: &Simulation) -> bool {
    sim.actor(0)
        .is_some_and(|at| distance_sq(at, sim.stall()) <= REACH_SQ_MM)
}

fn input(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Res<input_owner::InputOwner>,
    journal: Res<RegionJournal>,
    controls: Res<Controls>,
    mut queued: ResMut<QueuedIntent>,
    mut stall: Single<&mut Stall>,
) {
    let sim = journal.sim();
    if !owner.gameplay() || !nearby(sim) || sim.market().is_empty() {
        return;
    }
    if keys.just_pressed(KeyCode::BracketLeft) {
        let next = stall
            .selected
            .and_then(|id| position(sim, id))
            .map_or(0, |index| (index + 1) % sim.market().len());
        stall.selected = ListingId::of(sim.market()[next]);
        stall.expired = false;
    } else if keys.just_pressed(KeyCode::BracketRight)
        && queued.0.is_none()
        && controls.queued.is_none()
        && let Some(intent) = stall.shown
        && let Some(id) = stall.selected
        && Some(intent) == offer(sim, id)
    {
        queued.0 = Some(intent);
    }
}

fn refresh(
    journal: Res<RegionJournal>,
    speech: Res<Speech>,
    owner: Res<input_owner::InputOwner>,
    panel: Single<(&mut Stall, &mut Visibility, &Children)>,
    mut labels: Query<&mut Text>,
) {
    let sim = journal.sim();
    let (mut stall, mut visibility, children) = panel.into_inner();
    let current = stall.selected.and_then(|id| position(sim, id));
    if stall.selected.is_some() && current.is_none() {
        stall.selected = None;
        stall.expired = true;
        stall.label_key = None;
    }
    if !owner.gameplay() || !nearby(sim) || sim.market().is_empty() {
        visibility.set_if_neq(Visibility::Hidden);
        stall.shown = None;
        return;
    }
    visibility.set_if_neq(Visibility::Inherited);
    let count = sim.market().len();
    if stall.expired {
        stall.shown = None;
        const EXPIRED: &str = "Listing gone. [ Select another";
        if let Ok(mut label) = labels.get_mut(children[0])
            && label.0 != EXPIRED
        {
            label.0.clear();
            label.0.push_str(EXPIRED);
        }
        return;
    }
    let index = current.unwrap_or(0);
    let piece = sim.market()[index];
    stall.selected = ListingId::of(piece);
    stall.shown = stall.selected.and_then(|id| offer(sim, id));
    let kind = piece.kind;
    let key = (index, count, kind, stall.shown);
    if stall.label_key == Some(key) && !speech.is_changed() {
        return;
    }
    stall.label_key = Some(key);
    let name = speech.item(kind);
    let action = match stall.shown {
        Some(RegionIntent::Buy {
            payment: [a, b, c], ..
        }) => format!("] Buy (slots {}, {}, {})", a + 1, b + 1, c + 1),
        _ => format!("Need {BUY_COST} raw materials"),
    };
    if let Ok(mut label) = labels.get_mut(children[0]) {
        label.set_if_neq(Text::new(format!(
            "[ Next  {}/{count} {name}   {action}",
            index + 1
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::tests::{client_from, frame, press, sim};

    fn stocked(raw: usize) -> elnath_sim::Atlas {
        let mut atlas =
            elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let home = |atlas: &elnath_sim::Atlas| atlas.region([0, 0]).unwrap().market().len();
        while home(&atlas) < 2 && atlas.tick() < elnath_sim::DAY_TICKS {
            atlas.step(&[]).unwrap();
        }
        assert!(home(&atlas) >= 2);
        let region = atlas.region([0, 0]).unwrap();
        assert_eq!(
            offer(region, ListingId::of(region.market()[0]).unwrap()),
            None
        );
        while atlas
            .region([0, 0])
            .unwrap()
            .inventory(0)
            .unwrap()
            .items()
            .len()
            < raw
        {
            atlas.step(&[RegionIntent::Gather]).unwrap();
        }
        atlas
    }

    fn panel(app: &mut App) -> &Stall {
        app.world_mut()
            .query::<&Stall>()
            .single(app.world())
            .unwrap()
    }

    #[test]
    fn cycling_tracks_ids_and_turnover_requires_reselection() {
        let mut app = client_from(stocked(2 * BUY_COST));
        let ids: Vec<_> = sim(&app)
            .market()
            .iter()
            .copied()
            .map(|item| ListingId::of(item).unwrap())
            .collect();
        for &id in ids.iter().cycle().skip(1).take(ids.len()) {
            press(&mut app, KeyCode::BracketLeft);
            frame(&mut app, 0);
            assert_eq!(panel(&mut app).selected, Some(id));
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(KeyCode::BracketLeft);
        }
        // Sell the first piece under two panels with different selections.
        let mut second = client_from(stocked(2 * BUY_COST));
        press(&mut second, KeyCode::BracketLeft);
        frame(&mut second, 0);
        assert_eq!(panel(&mut second).selected, Some(ids[1]));
        for client in [&mut app, &mut second] {
            let mut journal = client.world_mut().resource_mut::<RegionJournal>();
            let sale = offer(journal.sim(), ids[0]).unwrap();
            journal.submit(sale).unwrap();
            assert!(offer(journal.sim(), ids[1]).is_some());
        }
        frame(&mut second, 0);
        assert_eq!(panel(&mut second).selected, Some(ids[1]));
        let expected = offer(sim(&second), ids[1]);
        assert_eq!(panel(&mut second).shown, expected);
        frame(&mut app, 0);
        assert_eq!(panel(&mut app).selected, None);
        assert_eq!(panel(&mut app).shown, None);
        press(&mut app, KeyCode::BracketRight);
        frame(&mut app, 50);
        assert_eq!(panel(&mut app).shown, None);
        assert!(app.world().resource::<RegionJournal>().changes.iter().all(
            |(_, intent)| !matches!(intent, RegionIntent::Buy { listing, .. } if *listing != ids[0])
        ));
        press(&mut app, KeyCode::BracketLeft);
        frame(&mut app, 0);
        assert_eq!(panel(&mut app).selected, Some(ids[1]));
        assert!(panel(&mut app).shown.is_some());
    }

    #[test]
    fn empty_stock_and_panel_input_never_buy() {
        let mut empty = client_from(
            elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap(),
        );
        assert!(sim(&empty).market().is_empty());
        press(&mut empty, KeyCode::BracketLeft);
        frame(&mut empty, 0);
        assert_eq!(panel(&mut empty).shown, None);
        let mut app = client_from(stocked(BUY_COST));
        let first = panel(&mut app).selected;
        press(&mut app, KeyCode::KeyB);
        press(&mut app, KeyCode::BracketRight);
        frame(&mut app, 50);
        assert!(!app.world().resource::<input_owner::InputOwner>().gameplay());
        press(&mut app, KeyCode::BracketLeft);
        frame(&mut app, 50);
        assert_eq!(panel(&mut app).selected, first);
        assert_eq!(panel(&mut app).shown, None);
        assert!(
            app.world()
                .resource::<RegionJournal>()
                .changes
                .iter()
                .all(|(_, intent)| !matches!(intent, RegionIntent::Buy { .. }))
        );
    }

    #[test]
    fn connected_client_has_no_stall() {
        let (mut app, _server) = crate::live::tests::connect(stocked(BUY_COST), "en-US");
        assert!(!app.world().contains_resource::<RegionJournal>());
        assert_eq!(
            app.world_mut().query::<&Stall>().iter(app.world()).count(),
            0
        );
    }

    #[test]
    fn buy_press_spends_once_and_journals_the_displayed_listing() {
        let atlas = stocked(BUY_COST);
        let replay =
            elnath_sim::Atlas::restore(elnath_worldgen::generate, &atlas.save().unwrap()).unwrap();
        let mut app = client_from(atlas);
        let piece = sim(&app).market()[0];
        let wanted = RegionIntent::Buy {
            listing: ListingId::of(piece).unwrap(),
            payment: [0, 1, 2],
        };
        press(&mut app, KeyCode::BracketRight);
        frame(&mut app, 50);
        assert_eq!(sim(&app).inventory(0).unwrap().items(), &[piece]);
        assert!(!sim(&app).market().contains(&piece));
        crate::live::tests::assert_replay_from(&app, replay);
        let journal = app.world().resource::<RegionJournal>();
        assert_eq!(
            journal
                .changes
                .iter()
                .filter(|(_, intent)| *intent == wanted)
                .count(),
            1
        );
    }
}
