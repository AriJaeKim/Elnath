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
    selected: usize,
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

fn offer(sim: &Simulation, selected: usize) -> Option<RegionIntent> {
    let listing = ListingId::of(*sim.market().get(selected)?)?;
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
        stall.selected = (stall.selected + 1) % sim.market().len();
    } else if keys.just_pressed(KeyCode::BracketRight)
        && queued.0.is_none()
        && controls.queued.is_none()
        && let Some(intent) = stall.shown
        && Some(intent) == offer(sim, stall.selected)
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
    if !owner.gameplay() || !nearby(sim) || sim.market().is_empty() {
        visibility.set_if_neq(Visibility::Hidden);
        stall.shown = None;
        return;
    }
    visibility.set_if_neq(Visibility::Inherited);
    let count = sim.market().len();
    if stall.selected >= count {
        stall.selected = 0;
    }
    stall.shown = offer(sim, stall.selected);
    let kind = sim.market()[stall.selected].kind;
    let key = (stall.selected, count, kind, stall.shown);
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
            stall.selected + 1
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::tests::{client_from, frame, press, sim};

    #[test]
    fn buy_press_spends_once_and_journals_the_displayed_listing() {
        let mut atlas =
            elnath_sim::Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let home = |atlas: &elnath_sim::Atlas| atlas.region([0, 0]).unwrap().market().len();
        while home(&atlas) == 0 && atlas.tick() < elnath_sim::DAY_TICKS {
            atlas.step(&[]).unwrap();
        }
        assert!(home(&atlas) > 0);
        assert_eq!(offer(atlas.region([0, 0]).unwrap(), 0), None);
        while atlas
            .region([0, 0])
            .unwrap()
            .inventory(0)
            .unwrap()
            .items()
            .len()
            < BUY_COST
        {
            atlas.step(&[RegionIntent::Gather]).unwrap();
        }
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
