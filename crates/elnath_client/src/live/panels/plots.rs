//! Satoyama tea garden plots panel (`[Y]`).
//!
//! Displays derived regional plot sites, ownership, cultivar, growth stage /
//! maturity, moisture, mulch/fertility, and shade cloth state. Every action
//! submits [`RegionIntent::TendPlot`] through [`QueuedIntent`].
use super::PanelData;
use crate::{
    customizer::{self, Studio},
    dialogue::{Speech, tr},
    hud::{self, AQUA, DIM_SELECT_BG, DIM_SELECT_FG, LIME, MUTED},
    live::{
        QueuedIntent,
        input_owner::{InputOwner, PanelId, resolve},
        sample,
    },
    smoke::Capture,
};
use bevy::prelude::*;
use elnath_core::{
    Inventory, ItemKind, PositionMm,
    agronomy::{Cultivar, GrowthStage, KABUSE_SHADE_MIN_BP, TeaPlot},
};
use elnath_sim::{MAX_REGION_PLOTS, PlotAction, RegionIntent};

/// Horizontal reach hint matching `elnath_sim::simulation::plots::PLOT_REACH_MM`.
/// Display only; `Simulation::check` remains the sole authority.
const PLOT_REACH_HINT_MM: i64 = 2_500;

/// Client-only view/selection state for the tea plots HUD panel.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlotsPanelState {
    pub(crate) open: bool,
    pub(crate) selected_slot: u8,
    pub(crate) selected_cultivar: usize,
}

impl PlotsPanelState {
    pub(crate) fn cultivar(&self) -> Cultivar {
        Cultivar::ALL[self.selected_cultivar % Cultivar::ALL.len()]
    }

    pub(crate) fn select_slot(&mut self, slot: u8) {
        if usize::from(slot) < MAX_REGION_PLOTS {
            self.selected_slot = slot;
        }
    }

    pub(crate) fn cycle_cultivar(&mut self) {
        self.selected_cultivar = (self.selected_cultivar + 1) % Cultivar::ALL.len();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SlotDisplay {
    slot: u8,
    site: Option<(PositionMm, u32)>,
    distance_m: Option<u32>,
    in_reach: bool,
    planted: Option<(Option<u16>, TeaPlot)>,
}

#[derive(Component, Clone, PartialEq, Eq)]
struct PlotsPanelRoot {
    selected_slot: u8,
    cultivar: Cultivar,
    slots: [SlotDisplay; MAX_REGION_PLOTS],
    online: bool,
    /// Tea leaves in the player's pack.
    leaves: usize,
}

pub(super) fn register(app: &mut App) {
    app.init_resource::<PlotsPanelState>()
        .add_systems(
            PreUpdate,
            handle_input
                .after(resolve)
                .after(crate::stream)
                .before(sample),
        )
        // Flush root removal before Photo enumerates the HUD after edit.
        .add_systems(Update, sync_panel.before(customizer::edit).before(hud::fit));
}

fn cultivar_key(cultivar: Cultivar) -> &'static str {
    match cultivar {
        Cultivar::Yabukita => "plots-cultivar-yabukita",
        Cultivar::Samidori => "plots-cultivar-samidori",
        Cultivar::Gokou => "plots-cultivar-gokou",
        Cultivar::Asatsuyu => "plots-cultivar-asatsuyu",
    }
}

fn stage_key(stage: GrowthStage) -> &'static str {
    match stage {
        GrowthStage::Seedling => "plots-stage-seedling",
        GrowthStage::Vegetative => "plots-stage-vegetative",
        GrowthStage::Budding => "plots-stage-budding",
        GrowthStage::FlushReady => "plots-stage-flush-ready",
        GrowthStage::Dormant => "plots-stage-dormant",
        GrowthStage::Overgrown => "plots-stage-overgrown",
    }
}

fn xz_distance_mm(a: PositionMm, b: PositionMm) -> i64 {
    let dx = i128::from(a.0[0]) - i128::from(b.0[0]);
    let dz = i128::from(a.0[2]) - i128::from(b.0[2]);
    (dx * dx + dz * dz).isqrt() as i64
}

fn handle_input(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Res<InputOwner>,
    data: PanelData,
    mut state: ResMut<PlotsPanelState>,
    mut queued: ResMut<QueuedIntent>,
) {
    let open = owner.owns(PanelId::Plots);
    if state.open != open {
        state.open = open;
        return;
    }
    if !open {
        return;
    }
    for (key, slot) in [
        (KeyCode::Digit1, 0u8),
        (KeyCode::Digit2, 1u8),
        (KeyCode::Digit3, 2u8),
        (KeyCode::Digit4, 3u8),
    ] {
        if keys.just_pressed(key) {
            state.select_slot(slot);
        }
    }

    if keys.just_pressed(KeyCode::KeyQ) {
        state.cycle_cultivar();
    }

    if queued.0.is_some() {
        return;
    }

    let slot = state.selected_slot;
    let action = if keys.just_pressed(KeyCode::Digit5) {
        Some(PlotAction::Plant(state.cultivar()))
    } else if keys.just_pressed(KeyCode::Digit6) {
        Some(PlotAction::Water)
    } else if keys.just_pressed(KeyCode::Digit7) {
        Some(PlotAction::Mulch)
    } else if keys.just_pressed(KeyCode::Digit8) {
        let tea = match &data.online {
            Some(snapshot) => snapshot
                .owner
                .board
                .plots
                .plots
                .iter()
                .find_map(|(id, tea)| (*id == slot).then_some(tea)),
            None => data
                .journal
                .as_ref()
                .and_then(|j| j.sim().living().plots.plots.get(&slot)),
        };
        if data.online.is_some() && tea.is_none() {
            return;
        }
        let currently_shaded = tea.is_some_and(|tea| tea.shade_bp() >= KABUSE_SHADE_MIN_BP);
        Some(PlotAction::Shade(!currently_shaded))
    } else if keys.just_pressed(KeyCode::Digit9) {
        Some(PlotAction::Prune)
    } else if keys.just_pressed(KeyCode::Digit0) {
        Some(PlotAction::Harvest)
    } else {
        None
    };

    if let Some(action) = action {
        queued.0 = Some(RegionIntent::TendPlot { plot: slot, action });
    }
}

fn snapshot_slots(data: &PanelData) -> [SlotDisplay; MAX_REGION_PLOTS] {
    let mut out = std::array::from_fn(|i| SlotDisplay {
        slot: i as u8,
        site: None,
        distance_m: None,
        in_reach: false,
        planted: None,
    });
    if let Some(snapshot) = &data.online {
        let plots = &snapshot.owner.board.plots;
        for &(slot, tea) in &plots.plots {
            if let Some(entry) = out.get_mut(usize::from(slot)) {
                entry.planted = Some((plots.owner(slot), tea));
            }
        }
        return out;
    }
    let Some(journal) = &data.journal else {
        return out;
    };
    let sim = journal.sim();
    let actor = sim.actor(0);
    let plots = &sim.living().plots;
    for (slot, pos, flow_acc, _) in sim.plot_sites() {
        let idx = usize::from(slot);
        if idx >= MAX_REGION_PLOTS {
            continue;
        }
        let (distance_m, in_reach) = match actor {
            Some(at) => {
                let d_mm = xz_distance_mm(at, pos);
                (
                    Some((d_mm.max(0) / 1_000) as u32),
                    d_mm <= PLOT_REACH_HINT_MM,
                )
            }
            None => (None, false),
        };
        out[idx] = SlotDisplay {
            slot,
            site: Some((pos, flow_acc)),
            distance_m,
            in_reach,
            planted: plots.get(slot).map(|(owner, tea)| (Some(owner), tea)),
        };
    }
    out
}

/// Tea leaves in the player's pack.
fn held_leaves(data: &PanelData) -> usize {
    let pack: Option<&Inventory> = match (&data.online, &data.journal) {
        (Some(snapshot), _) => Some(&snapshot.owner.inventory),
        (None, Some(journal)) => journal.sim().inventory(0),
        (None, None) => None,
    };
    pack.map_or(0, |pack| {
        let tea = |item: &&elnath_core::Item| item.kind == ItemKind::TeaLeaf;
        pack.items().iter().filter(tea).count()
    })
}

fn sync_panel(
    state: Res<PlotsPanelState>,
    studio: Res<Studio>,
    capture: Option<Res<Capture>>,
    speech: Res<Speech>,
    data: PanelData,
    existing: Option<Single<(Entity, &PlotsPanelRoot)>>,
    mut commands: Commands,
) {
    let visible = state.open && !studio.open && capture.is_none();
    if !visible {
        if let Some(panel) = existing {
            commands.entity(panel.0).despawn();
        }
        return;
    }

    let next = PlotsPanelRoot {
        selected_slot: state.selected_slot,
        cultivar: state.cultivar(),
        slots: snapshot_slots(&data),
        online: data.online.is_some(),
        leaves: held_leaves(&data),
    };

    if let Some(panel) = existing {
        if *panel.1 == next && !speech.is_changed() {
            return;
        }
        commands.entity(panel.0).despawn();
    }

    spawn_panel(&mut commands, &speech, next);
}

fn spawn_panel(commands: &mut Commands, speech: &Speech, root: PlotsPanelRoot) {
    const WIDTH: i32 = 520;
    const HEIGHT: i32 = 296;
    let selected_slot = root.selected_slot;
    let cultivar = root.cultivar;
    let slots = root.slots;
    let online = root.online;
    let count = format!("{:02}", root.leaves);
    let item = speech.item(ItemKind::TeaLeaf);
    // The grade the selected crop would give if picked now.
    let crop = slots.iter().find(|entry| entry.slot == selected_slot);
    let grade = crop
        .and_then(|entry| entry.planted)
        .and_then(|(_, tea)| tea.preview_harvest().ok());
    let leaves = match grade {
        Some(crop) => tr!(
            speech,
            "plots-leaves-grade",
            item = item,
            count = count,
            purity = u32::from(crop.purity)
        ),
        None => tr!(speech, "plots-leaves", item = item, count = count),
    };

    commands
        .spawn((
            root,
            hud::panel(WIDTH, HEIGHT, 360, Val::Auto, px(412), AQUA),
            GlobalZIndex(45),
        ))
        .with_children(|p| {
            p.spawn(hud::row(
                speech.label("plots-panel-title"),
                17.,
                LIME,
                [16, 10],
                260,
            ));
            p.spawn(hud::row(
                speech.label("plots-panel-close"),
                14.,
                AQUA,
                [384, 12],
                120,
            ));
            p.spawn(hud::row(
                speech.label("plots-panel-header"),
                14.,
                AQUA,
                [16, 33],
                220,
            ));
            let cultivar_line = tr!(
                speech,
                "plots-cultivar-selected",
                cultivar = speech.label(cultivar_key(cultivar))
            );
            p.spawn(hud::row(cultivar_line, 14., LIME, [242, 33], 262));

            let mut y = 58;
            for entry in slots {
                let selected = entry.slot == selected_slot;
                let slot_num = u32::from(entry.slot) + 1;
                if selected {
                    p.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(10),
                            top: px(y - 2),
                            width: px(WIDTH - 24),
                            height: px(42),
                            ..default()
                        },
                        BackgroundColor(DIM_SELECT_BG),
                    ));
                }
                let primary_color = if selected {
                    DIM_SELECT_FG
                } else {
                    Color::WHITE
                };
                let secondary_color = if selected { LIME } else { MUTED };

                // Protocol 13 sends planted slots and owners, but no site list,
                // coordinates, terrain flow or reach. An absent slot may not exist.
                let reach = if entry.in_reach {
                    speech.label("plots-reach-near")
                } else if let Some(dist) = entry.distance_m {
                    tr!(speech, "plots-reach-far", dist = dist)
                } else {
                    "--".into()
                };
                if let Some((owner, tea)) = entry.planted {
                    let head = tr!(
                        speech,
                        "plots-slot-planted",
                        slot = slot_num,
                        owner = owner.map_or_else(|| "--".into(), |id| id.to_string()),
                        cultivar = speech.label(cultivar_key(tea.cultivar())),
                        stage = speech.label(stage_key(tea.stage())),
                        maturity = u32::from(tea.flush_readiness_bp() / 100),
                        reach = reach
                    );
                    let shade_state = speech.label(if tea.shade_bp() >= KABUSE_SHADE_MIN_BP {
                        "plots-shade-on"
                    } else {
                        "plots-shade-off"
                    });
                    let metrics = tr!(
                        speech,
                        "plots-slot-metrics",
                        moisture = u32::from(tea.moisture_bp() / 100),
                        mulch = u32::from(tea.fertility_bp() / 100),
                        shade = u32::from(tea.shade_bp() / 100),
                        shade_state = shade_state,
                        flow = entry
                            .site
                            .map_or_else(|| "--".into(), |(_, flow)| flow.to_string())
                    );
                    p.spawn(hud::row(head, 14., primary_color, [16, y], WIDTH - 32));
                    p.spawn(hud::row(
                        metrics,
                        13.,
                        secondary_color,
                        [16, y + 19],
                        WIDTH - 32,
                    ));
                } else {
                    let line = match entry.site {
                        Some((pos, flow)) => tr!(
                            speech,
                            "plots-slot-empty",
                            slot = slot_num,
                            x = pos.0[0] / 1_000,
                            z = pos.0[2] / 1_000,
                            flow = flow,
                            reach = reach
                        ),
                        None if online => format!("#{slot_num}  --"),
                        None => tr!(speech, "plots-site-none", slot = slot_num),
                    };
                    let color = if entry.site.is_some() {
                        primary_color
                    } else {
                        secondary_color
                    };
                    p.spawn(hud::row(line, 14., color, [16, y + 8], WIDTH - 32));
                }
                y += 46;
            }

            p.spawn(hud::row(
                speech.label("plots-actions-select"),
                13.,
                AQUA,
                [16, HEIGHT - 44],
                286,
            ));
            p.spawn(hud::row(leaves, 13., LIME, [308, HEIGHT - 44], WIDTH - 324));
            p.spawn(hud::row(
                speech.label("plots-actions-tend"),
                13.,
                AQUA,
                [16, HEIGHT - 24],
                WIDTH - 32,
            ));
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::RegionJournal;
    use crate::live::tests::{client, client_in, frame};
    use elnath_core::agronomy::Cultivar;

    fn tap(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        frame(app, 0);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    fn panel_texts(app: &mut App) -> Vec<String> {
        let mut out = Vec::new();
        let mut roots = app
            .world_mut()
            .query_filtered::<&Children, With<PlotsPanelRoot>>();
        let child_ids: Vec<Entity> = roots
            .iter(app.world())
            .flat_map(|children| children.iter())
            .collect();
        for entity in child_ids {
            if let Some(text) = app.world().get::<Text>(entity) {
                out.push(text.0.clone());
            }
        }
        out
    }

    #[test]
    fn online_plots_refresh_sparse_slots_and_toggle_replicated_shade_once() {
        use super::super::tests::{chord, panel_app};
        use crate::live::tests::network_snapshot;
        use KeyCode::*;

        let mut app = panel_app();
        let mut snapshot = network_snapshot();
        let mut tea = TeaPlot::new(Cultivar::Gokou, 0);
        tea.water(2_000);
        tea.mulch_chagusaba(1_500);
        tea.set_shade(8_000);
        snapshot.owner.board.plots.plots = vec![(2, tea)];
        snapshot.owner.board.plots.owners = vec![(2, 17)];
        for kind in [ItemKind::TeaLeaf, ItemKind::Reed, ItemKind::TeaLeaf] {
            let item = elnath_core::Item::raw_with_purity(kind, 70);
            snapshot.owner.inventory.add(item).unwrap();
        }
        app.insert_resource(snapshot.clone());
        register(&mut app);
        chord(&mut app, &[Digit8]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        chord(&mut app, &[KeyY]);
        let text = panel_texts(&mut app).join("\n");
        for expected in [
            "#3  OWN #17  Gokou  Seedling",
            "SHADE 80% (ON)",
            "FLOW --",
            "#1  --",
            "Tea leaf 02",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        assert!(text.contains(&format!(
            "H2O {}%  MULCH {}%",
            tea.moisture_bp() / 100,
            tea.fertility_bp() / 100
        )));
        assert!(!text.contains("NO SITE") && !text.contains("IN REACH") && !text.contains("0m"));
        assert!(!text.contains("PICK"), "a seedling has no grade: {text}");
        super::super::tests::assert_steady(&mut app, sync_panel);
        chord(&mut app, &[Digit3, Digit8, Digit9]);
        chord(&mut app, &[Digit6]);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::TendPlot {
                plot: 2,
                action: PlotAction::Shade(false)
            })
        );

        snapshot.owner.board.plots.plots[0].1.set_shade(0);
        snapshot.owner.board.plots.owners.clear();
        app.insert_resource(snapshot.clone());
        chord(&mut app, &[Digit8]);
        let text = panel_texts(&mut app).join("\n");
        assert!(
            text.contains("OWN #--") && text.contains("SHADE 0% (OFF)"),
            "{text}"
        );
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::TendPlot {
                plot: 2,
                action: PlotAction::Shade(true)
            })
        );

        // A ripe crop names the grade that picking it now would give, and the
        // count follows the replicated pack.
        let mut ripe = TeaPlot::new(Cultivar::Gokou, 0);
        while ripe.stage() != GrowthStage::FlushReady {
            assert!(ripe.stage() != GrowthStage::Overgrown);
            ripe.water(2_000);
            ripe.advance_days(1, 4, 7_000, 0);
        }
        let purity = ripe.preview_harvest().unwrap().purity;
        snapshot.owner.board.plots.plots[0].1 = ripe;
        let leaf = elnath_core::Item::raw_with_purity(ItemKind::TeaLeaf, purity);
        snapshot.owner.inventory.add(leaf).unwrap();
        app.insert_resource(snapshot.clone());
        app.update();
        let text = panel_texts(&mut app).join("\n");
        let graded = format!("Tea leaf 03  PICK {purity}%");
        assert!(text.contains(&graded), "{text}");
        super::super::tests::assert_steady(&mut app, sync_panel);

        snapshot.owner.board.plots = default();
        app.insert_resource(snapshot);
        app.update();
        assert!(!panel_texts(&mut app).join("\n").contains("Gokou"));
        chord(&mut app, &[Digit8]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        chord(&mut app, &[KeyB, Digit6]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
    }

    #[test]
    fn plots_panel_toggles_renders_sites_and_localizes_cleanly() {
        for locale in ["en-US", "ja-JP"] {
            let mut app = client_in(locale);
            assert!(
                app.world_mut()
                    .query::<&PlotsPanelRoot>()
                    .iter(app.world())
                    .next()
                    .is_none(),
                "panel must stay closed on startup ({locale})"
            );

            tap(&mut app, KeyCode::KeyY);
            assert!(app.world().resource::<PlotsPanelState>().open);
            let lines = panel_texts(&mut app);
            assert!(
                !lines.is_empty(),
                "opening panel should spawn localized HUD rows ({locale})"
            );
            for line in &lines {
                assert!(
                    !line.contains('{') && !line.contains('}'),
                    "unformatted Fluent key/placeholder in {locale}: {line}"
                );
            }
            assert!(
                lines.iter().any(|l| l.contains("#1")),
                "derived plot slot #1 should be rendered ({locale}): {lines:?}"
            );

            // Closing removes the panel cleanly.
            tap(&mut app, KeyCode::KeyY);
            assert!(!app.world().resource::<PlotsPanelState>().open);
            assert!(
                app.world_mut()
                    .query::<&PlotsPanelRoot>()
                    .iter(app.world())
                    .next()
                    .is_none()
            );
        }
    }

    #[test]
    fn plots_panel_submits_tend_plot_via_queued_intent_without_direct_sim_mutation() {
        let mut app = client();
        let before_digest = app
            .world()
            .resource::<RegionJournal>()
            .sim()
            .digest()
            .unwrap();

        // While closed, Digit5 must not queue any TendPlot intent.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Digit5);
        frame(&mut app, 0);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(KeyCode::Digit5);

        // Open panel, select slot 1 (Digit2), cycle cultivar to Samidori (KeyQ),
        // then press Digit5 (Plant) — intent is queued for journal submission.
        tap(&mut app, KeyCode::KeyY);
        tap(&mut app, KeyCode::Digit2);
        tap(&mut app, KeyCode::KeyQ);
        assert_eq!(app.world().resource::<PlotsPanelState>().selected_slot, 1);
        assert_eq!(
            app.world().resource::<PlotsPanelState>().cultivar(),
            Cultivar::Samidori
        );

        // Advance one render frame (0 ms -> no FixedUpdate tick) after pressing Digit5:
        // `handle_input` queues `TendPlot`, `sample` moves it into `Controls`, and
        // the Simulation itself is NOT mutated by the panel.
        tap(&mut app, KeyCode::Digit5);
        assert_eq!(
            app.world()
                .resource::<RegionJournal>()
                .sim()
                .digest()
                .unwrap(),
            before_digest,
            "panel must never mutate Simulation directly"
        );

        // Advance a fixed tick (17 ms) so `live::advance` submits through the journal.
        // Default region has living_rev == 0, so the authoritative sim rejects TendPlot
        // cleanly and records an idle tick (plots stay empty).
        frame(&mut app, 17);
        assert!(
            app.world()
                .resource::<RegionJournal>()
                .sim()
                .living()
                .plots
                .is_empty()
        );

        // Verify direct queueing for Water / Mulch / Shade / Prune / Harvest keys
        // by inspecting `QueuedIntent` via a single-system check or verifying state transitions.
        for (key, expected) in [
            (KeyCode::Digit6, PlotAction::Water),
            (KeyCode::Digit7, PlotAction::Mulch),
            (KeyCode::Digit8, PlotAction::Shade(true)),
            (KeyCode::Digit9, PlotAction::Prune),
            (KeyCode::Digit0, PlotAction::Harvest),
        ] {
            // Confirm each action key queues the exact expected TendPlot intent.
            let mut mini = App::new();
            mini.init_resource::<ButtonInput<KeyCode>>()
                .init_resource::<Studio>()
                .init_resource::<crate::live::Controls>()
                .insert_resource(PlotsPanelState {
                    open: false,
                    selected_slot: 2,
                    selected_cultivar: 0,
                })
                .init_resource::<QueuedIntent>()
                .add_systems(Update, handle_input);
            crate::live::input_owner::register(&mut mini);
            tap(&mut mini, KeyCode::KeyY);
            mini.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
            mini.update();
            assert_eq!(
                mini.world().resource::<QueuedIntent>().0,
                Some(RegionIntent::TendPlot {
                    plot: 2,
                    action: expected,
                })
            );
        }
    }

    #[test]
    fn plots_panel_renders_planted_owner_cultivar_stage_and_metrics_in_both_locales() {
        for locale in ["en-US", "ja-JP"] {
            let mut app = App::new();
            let speech = Speech::new(locale);
            let mut shaded = TeaPlot::new(Cultivar::Gokou, 0);
            shaded.water(2_000);
            shaded.mulch_chagusaba(1_500);
            shaded.set_shade(8_000);
            let mut sun = TeaPlot::new(Cultivar::Yabukita, 0);
            sun.advance_days(16, 4, 7_000, 0);

            let slots = [
                SlotDisplay {
                    slot: 0,
                    site: Some((PositionMm([12_000, 7_500, 18_000]), 24)),
                    distance_m: Some(1),
                    in_reach: true,
                    planted: Some((Some(0), shaded)),
                },
                SlotDisplay {
                    slot: 1,
                    site: Some((PositionMm([22_000, 7_500, 28_000]), 9)),
                    distance_m: Some(14),
                    in_reach: false,
                    planted: Some((Some(1), sun)),
                },
                SlotDisplay {
                    slot: 2,
                    site: Some((PositionMm([30_000, 7_500, 32_000]), 4)),
                    distance_m: Some(25),
                    in_reach: false,
                    planted: None,
                },
                SlotDisplay {
                    slot: 3,
                    site: None,
                    distance_m: None,
                    in_reach: false,
                    planted: None,
                },
            ];
            let root = PlotsPanelRoot {
                selected_slot: 0,
                cultivar: Cultivar::Asatsuyu,
                slots,
                online: false,
                leaves: 3,
            };
            let mut commands = app.world_mut().commands();
            spawn_panel(&mut commands, &speech, root);
            app.world_mut().flush();

            let lines = panel_texts(&mut app);
            assert!(lines.len() >= 10, "expected full panel layout ({locale})");
            for line in &lines {
                assert!(
                    !line.contains('{') && !line.contains('}'),
                    "unformatted Fluent key/placeholder in {locale}: {line}"
                );
            }
            let joined = lines.join("\n");
            assert!(joined.contains("#0"), "owner #0 missing ({locale})");
            assert!(joined.contains("#1"), "owner #1 missing ({locale})");
            assert!(joined.contains("Gokou"), "cultivar missing ({locale})");
            assert!(joined.contains("80%"), "shade metric missing ({locale})");
            let leaves = format!("{} 03", speech.item(ItemKind::TeaLeaf));
            assert!(joined.contains(&leaves), "leaf count missing ({locale})");
            assert!(
                joined.contains("75%"),
                "moisture/mulch metric missing ({locale})"
            );
        }
    }

    #[test]
    fn plots_panel_closes_when_studio_opens() {
        let mut app = client();
        tap(&mut app, KeyCode::KeyY);
        assert!(app.world().resource::<PlotsPanelState>().open);
        tap(&mut app, KeyCode::KeyK);
        frame(&mut app, 0);
        assert!(!app.world().resource::<PlotsPanelState>().open);
        assert!(
            app.world_mut()
                .query::<&PlotsPanelRoot>()
                .iter(app.world())
                .next()
                .is_none()
        );
    }
}
