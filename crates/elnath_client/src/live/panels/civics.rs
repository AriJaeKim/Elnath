//! Civics HUD panel: Kawaraban broadsheet headlines, regional noticeboard cards,
//! and Kishōtenketsu story arc clues/resolution.
//!
//! Strictly read-only against simulation state; every player action submits
//! through [`QueuedIntent`] with zero client-side simulation mutation.
use super::PanelData;
use crate::{
    dialogue::{Speech, tr},
    hud,
    live::{
        QueuedIntent, RegionJournal,
        input_owner::{InputOwner, PanelId, resolve},
        sample,
    },
    smoke::Capture,
};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_core::{
    ItemKind,
    chronicle::{HeadlineEntry, MAX_HEADLINES_PER_ISSUE},
    notice::{NoticeCard, NoticeKind},
};
use elnath_sim::{
    CivicsView, RegionIntent,
    arc::{ArcOutcome, ClueId, ResolutionPath},
};
use fluent_bundle::FluentArgs;
use std::borrow::Cow;

/// Visible noticeboard card slots rendered inside the Civics overlay panel.
const MAX_VISIBLE_NOTICES: usize = 4;

const PANEL_WIDTH_PX: i32 = 436;
const PANEL_HEIGHT_PX: i32 = 428;
const PANEL_ROW_WIDTH_PX: i32 = 408;

/// Peaceful non-combat story arc resolution paths cycled with `Tab`.
const PEACEFUL_PATHS: [ResolutionPath; 5] = [
    ResolutionPath::SharedTea,
    ResolutionPath::Dialogue,
    ResolutionPath::Craft,
    ResolutionPath::Observation,
    ResolutionPath::CivicAid,
];

/// Structured noticeboard card templates cycled with `Tab`.
const NOTICE_PRESETS: [(NoticeKind, ItemKind, u8, u8); 3] = [
    (NoticeKind::TeaGathering, ItemKind::WayfarerRation, 0, 0),
    (NoticeKind::Commission, ItemKind::Pot, 1, 30),
    (NoticeKind::ArcClueLead, ItemKind::Reed, 0, 0),
];

/// Presentation-only toggle and cursor state for the Civics panel.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CivicsPanel {
    pub open: bool,
    pub path_index: usize,
    pub notice_index: usize,
}

impl CivicsPanel {
    pub(crate) fn selected_path(&self) -> ResolutionPath {
        PEACEFUL_PATHS[self.path_index % PEACEFUL_PATHS.len()]
    }

    pub(crate) fn selected_notice(&self) -> (NoticeKind, ItemKind, u8, u8) {
        NOTICE_PRESETS[self.notice_index % NOTICE_PRESETS.len()]
    }

    pub(crate) fn cycle_selection(&mut self) {
        self.path_index = (self.path_index + 1) % PEACEFUL_PATHS.len();
        self.notice_index = (self.notice_index + 1) % NOTICE_PRESETS.len();
    }
}

#[derive(Component)]
struct CivicsPanelRoot;

#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum CivicsLine {
    Title,
    Keys,
    BroadsheetHeader,
    BroadsheetIssue,
    Headline(usize),
    NoticeHeader,
    Notice(usize),
    ArcHeader,
    ArcStatus,
    ActionInvestigate,
    ActionResolve,
    ActionPost,
}

#[derive(Default)]
struct RenderCache {
    speech_tick: Option<Tick>,
    last_view: Option<CivicsView>,
    last_clue: Option<ClueId>,
    last_path: Option<ResolutionPath>,
    last_notice: Option<(NoticeKind, ItemKind, u8, u8)>,
}

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) || app.world().contains_resource::<Capture>() {
        return;
    }
    app.init_resource::<CivicsPanel>()
        .add_systems(PreUpdate, handle_input.after(resolve).before(sample))
        .add_systems(
            Update,
            // Flush root removal before Photo enumerates the HUD after edit.
            sync_panel.before(crate::customizer::edit).before(hud::fit),
        );
}

/// Choose the next undiscovered clue for the region's active arc, or `ClueId(1)`
/// when the region arc has not yet materialized.
pub(crate) fn next_clue_id(journal: Option<&RegionJournal>) -> ClueId {
    if let Some(arc) = journal.and_then(|j| j.sim().living().civics.arc.active()) {
        for (idx, clue) in arc.clues.iter().enumerate() {
            if (arc.discovered_mask & (1u16 << idx)) == 0 {
                let prereq_met = clue.prerequisite.is_none_or(|pid| {
                    arc.clues
                        .iter()
                        .position(|c| c.id == pid)
                        .is_some_and(|p_idx| (arc.discovered_mask & (1u16 << p_idx)) != 0)
                });
                if prereq_met {
                    return clue.id;
                }
            }
        }
        if let Some(first) = arc.clues.first() {
            return first.id;
        }
    }
    ClueId(1)
}

/// Format a zero-free-text Kawaraban headline entry through Fluent localization.
pub(crate) fn format_headline(speech: &Speech, entry: &HeadlineEntry) -> String {
    let mut args = FluentArgs::new();
    args.set("subject", entry.subject);
    args.set("secondary", entry.secondary);
    args.set("value", entry.value);
    args.set("salience", entry.salience);
    speech.format(entry.fluent_key(), &args)
}

/// Format a zero-free-text noticeboard card through Fluent localization.
pub(crate) fn format_notice_card(speech: &Speech, card: &NoticeCard) -> String {
    let kind = speech.label(card.fluent_key());
    if card.kind.uses_quantity() {
        tr!(
            speech,
            "civics-notice-line",
            id = card.id.to_string(),
            kind = kind,
            item = speech.item(card.item),
            qty = u32::from(card.quantity),
            quality = u32::from(card.min_quality),
            coins = card.price_coins.to_string()
        )
    } else {
        tr!(
            speech,
            "civics-notice-civic-line",
            id = card.id.to_string(),
            kind = kind,
            expiry = card.expiry_day.to_string()
        )
    }
}

fn handle_input(
    keys: Res<ButtonInput<KeyCode>>,
    owner: Res<InputOwner>,
    data: PanelData,
    mut panel: ResMut<CivicsPanel>,
    mut queued: ResMut<QueuedIntent>,
) {
    let open = owner.owns(PanelId::Civics);
    if panel.open != open {
        panel.open = open;
        return;
    }
    if !open {
        return;
    }
    if keys.just_pressed(KeyCode::Tab) {
        panel.cycle_selection();
    }
    if queued.0.is_some() {
        return;
    }
    if data.online.is_none() && keys.just_pressed(KeyCode::KeyV) {
        let clue = next_clue_id(data.journal.as_deref());
        queued.0 = Some(RegionIntent::InvestigateClue { clue });
    } else if keys.just_pressed(KeyCode::KeyO) {
        let path = panel.selected_path();
        queued.0 = Some(RegionIntent::ResolveArc { path });
    } else if keys.just_pressed(KeyCode::KeyL) {
        let (kind, wanted, quantity, min_quality) = panel.selected_notice();
        queued.0 = Some(RegionIntent::PostNotice {
            kind,
            wanted,
            quantity,
            min_quality,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_panel(
    panel: Res<CivicsPanel>,
    speech: Res<Speech>,
    data: PanelData,
    root: Option<Single<Entity, With<CivicsPanelRoot>>>,
    mut lines: Query<(&CivicsLine, &mut Text)>,
    mut cache: Local<RenderCache>,
    mut commands: Commands,
) {
    if !panel.open {
        if let Some(entity) = root {
            commands.entity(*entity).despawn();
            *cache = RenderCache::default();
        }
        return;
    }

    // Protocol 12 carries the discovery mask, but no clue IDs or prerequisites.
    let (view, next_clue) = match &data.online {
        Some(snapshot) => (Cow::Borrowed(&snapshot.owner.board.civics), None),
        None => (
            Cow::Owned(
                data.journal
                    .as_ref()
                    .map(|j| j.sim().region_board().civics)
                    .unwrap_or_default(),
            ),
            Some(next_clue_id(data.journal.as_deref())),
        ),
    };
    let path = panel.selected_path();
    let notice = panel.selected_notice();

    let speech_tick = Some(speech.last_changed());
    if root.is_none() {
        spawn_panel(&mut commands, &speech, &view, next_clue, path, notice);
    } else {
        if cache.speech_tick == speech_tick
            && cache.last_view.as_ref() == Some(view.as_ref())
            && cache.last_clue == next_clue
            && cache.last_path == Some(path)
            && cache.last_notice == Some(notice)
        {
            return;
        }
        for (line, mut text) in &mut lines {
            let updated = render_line(*line, &speech, &view, next_clue, path, notice);
            if text.0 != updated {
                text.0 = updated;
            }
        }
    }
    cache.speech_tick = speech_tick;
    cache.last_view = Some(view.into_owned());
    cache.last_clue = next_clue;
    cache.last_path = Some(path);
    cache.last_notice = Some(notice);
}

fn render_line(
    line: CivicsLine,
    speech: &Speech,
    view: &CivicsView,
    next_clue: Option<ClueId>,
    path: ResolutionPath,
    notice: (NoticeKind, ItemKind, u8, u8),
) -> String {
    match line {
        CivicsLine::Title => speech.label("civics-panel-title"),
        CivicsLine::Keys if next_clue.is_none() => speech.label("civics-panel-keys-online"),
        CivicsLine::Keys => speech.label("civics-panel-keys"),
        CivicsLine::BroadsheetHeader => speech.label("civics-section-broadsheet"),
        CivicsLine::BroadsheetIssue => match view.latest_broadsheet {
            Some(issue) => tr!(
                speech,
                "civics-broadsheet-issue",
                edition = speech.label(issue.edition.fluent_key()),
                issue = issue.issue,
                day = issue.day.to_string()
            ),
            None => speech.label("civics-broadsheet-empty"),
        },
        CivicsLine::Headline(idx) => view
            .latest_broadsheet
            .and_then(|issue| issue.headlines.as_slice().get(idx).copied())
            .map(|entry| format_headline(speech, &entry))
            .unwrap_or_default(),
        CivicsLine::NoticeHeader => speech.label("civics-panel-header"),
        CivicsLine::Notice(idx) => {
            if let Some(card) = view.notices.get(idx) {
                format_notice_card(speech, card)
            } else if idx == 0 && view.notices.is_empty() {
                speech.label("civics-notices-empty")
            } else {
                String::new()
            }
        }
        CivicsLine::ArcHeader => speech.label("civics-section-arc"),
        CivicsLine::ArcStatus => match (view.arc_phase, view.arc_outcome) {
            (Some(phase), Some(ArcOutcome::Resolved(resolved_path))) => tr!(
                speech,
                "civics-arc-resolved",
                phase = speech.label(phase.fluent_key()),
                outcome = speech.label(resolved_path.fluent_key())
            ),
            (Some(phase), Some(ArcOutcome::GentlyConcluded)) => tr!(
                speech,
                "civics-arc-resolved",
                phase = speech.label(phase.fluent_key()),
                outcome = speech.label("civics-arc-gentle")
            ),
            (Some(phase), _) => tr!(
                speech,
                "civics-arc-status",
                phase = speech.label(phase.fluent_key()),
                clues = view.arc_discovered_clues.count_ones()
            ),
            (None, _) if next_clue.is_none() => speech.label("civics-arc-idle-online"),
            (None, _) => speech.label("civics-arc-idle"),
        },
        CivicsLine::ActionInvestigate => match next_clue {
            Some(clue) => tr!(
                speech,
                "civics-action-investigate",
                clue = u32::from(clue.0)
            ),
            None => speech.label("civics-action-investigate-online"),
        },
        CivicsLine::ActionResolve => tr!(
            speech,
            "civics-action-resolve",
            path = speech.label(path.fluent_key())
        ),
        CivicsLine::ActionPost => tr!(
            speech,
            "civics-action-post",
            kind = speech.label(notice.0.fluent_key()),
            item = speech.item(notice.1)
        ),
    }
}

fn spawn_panel(
    commands: &mut Commands,
    speech: &Speech,
    view: &CivicsView,
    next_clue: Option<ClueId>,
    path: ResolutionPath,
    notice: (NoticeKind, ItemKind, u8, u8),
) {
    let rows: &[(CivicsLine, f32, Color, i32)] = &[
        (CivicsLine::Title, 16., hud::LIME, 10),
        (CivicsLine::Keys, 13., hud::AQUA, 32),
        (CivicsLine::BroadsheetHeader, 14., hud::LIME, 58),
        (CivicsLine::BroadsheetIssue, 13., Color::WHITE, 78),
        (CivicsLine::Headline(0), 13., Color::WHITE, 98),
        (CivicsLine::Headline(1), 13., Color::WHITE, 118),
        (CivicsLine::Headline(2), 13., Color::WHITE, 138),
        (CivicsLine::NoticeHeader, 14., hud::LIME, 166),
        (CivicsLine::Notice(0), 13., Color::WHITE, 186),
        (CivicsLine::Notice(1), 13., Color::WHITE, 206),
        (CivicsLine::Notice(2), 13., Color::WHITE, 226),
        (CivicsLine::Notice(3), 13., Color::WHITE, 246),
        (CivicsLine::ArcHeader, 14., hud::LIME, 274),
        (CivicsLine::ArcStatus, 13., Color::WHITE, 294),
        (CivicsLine::ActionInvestigate, 13., hud::AQUA, 328),
        (CivicsLine::ActionResolve, 13., hud::AQUA, 352),
        (CivicsLine::ActionPost, 13., hud::AQUA, 376),
    ];
    let _ = (MAX_HEADLINES_PER_ISSUE, MAX_VISIBLE_NOTICES);

    commands
        .spawn((
            CivicsPanelRoot,
            hud::panel(
                PANEL_WIDTH_PX,
                PANEL_HEIGHT_PX,
                110,
                Val::Auto,
                px(412),
                hud::AQUA,
            ),
        ))
        .with_children(|parent| {
            for &(line, size, color, y) in rows {
                let text = render_line(line, speech, view, next_clue, path, notice);
                parent.spawn((
                    hud::row(text, size, color, [14, y], PANEL_ROW_WIDTH_PX),
                    line,
                ));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::customizer::Studio;
    use elnath_core::RegionId;
    use elnath_core::chronicle::{BroadsheetTemplate, EditionKind, OriginBiome};
    use elnath_sim::arc::ArcPhase;

    fn test_app() -> App {
        let mut app = super::super::tests::panel_app();
        register(&mut app);
        app
    }

    fn tap(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    }

    #[test]
    fn civics_panel_submits_intents_only_through_queued_intent_when_open() {
        let mut app = test_app();

        // While closed, V/O/L do not queue anything.
        tap(&mut app, KeyCode::KeyV);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert!(
            app.world_mut()
                .query_filtered::<Entity, With<CivicsPanelRoot>>()
                .iter(app.world())
                .next()
                .is_none()
        );

        // Open with B -> spawns panel root.
        tap(&mut app, KeyCode::KeyB);
        assert!(app.world().resource::<CivicsPanel>().open);
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<CivicsPanelRoot>>()
                .iter(app.world())
                .count(),
            1
        );

        // Press V -> queues InvestigateClue.
        tap(&mut app, KeyCode::KeyV);
        assert_eq!(
            app.world().resource::<QueuedIntent>().0,
            Some(RegionIntent::InvestigateClue { clue: ClueId(1) })
        );
        app.world_mut().resource_mut::<QueuedIntent>().0 = None;

        // Press O -> queues ResolveArc with peaceful SharedTea path.
        tap(&mut app, KeyCode::KeyO);
        assert_eq!(
            app.world().resource::<QueuedIntent>().0,
            Some(RegionIntent::ResolveArc {
                path: ResolutionPath::SharedTea,
            })
        );
        app.world_mut().resource_mut::<QueuedIntent>().0 = None;

        // Press Tab -> cycles selection, then L queues PostNotice.
        tap(&mut app, KeyCode::Tab);
        tap(&mut app, KeyCode::KeyL);
        assert_eq!(
            app.world().resource::<QueuedIntent>().0,
            Some(RegionIntent::PostNotice {
                kind: NoticeKind::Commission,
                wanted: ItemKind::Pot,
                quantity: 1,
                min_quality: 30,
            })
        );
        app.world_mut().resource_mut::<QueuedIntent>().0 = None;

        // P belongs to other panels and must not post.
        tap(&mut app, KeyCode::KeyP);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);

        assert!(!app.world().resource::<CivicsPanel>().open);
        // Switch back to Civics, then B closes and despawns the panel root.
        tap(&mut app, KeyCode::KeyB);
        assert!(app.world().resource::<CivicsPanel>().open);
        tap(&mut app, KeyCode::KeyB);
        assert!(!app.world().resource::<CivicsPanel>().open);
        assert_eq!(
            app.world_mut()
                .query_filtered::<Entity, With<CivicsPanelRoot>>()
                .iter(app.world())
                .count(),
            0
        );
    }

    #[test]
    fn civics_panel_renders_every_kawaraban_template_and_civics_key_in_both_locales() {
        for tag in ["en-US", "ja-JP"] {
            let speech = Speech::new(tag);

            assert!(speech.label("civics-panel-keys").contains("   L "));
            let mut args = FluentArgs::new();
            args.set("kind", "k");
            args.set("item", "i");
            assert!(
                speech
                    .format("civics-action-post", &args)
                    .starts_with("[L] ")
            );

            for edition in [EditionKind::Daily, EditionKind::Gogai] {
                let text = speech.label(edition.fluent_key());
                assert!(
                    !text.contains('{') && !text.contains('}'),
                    "{tag} missing/broken edition key {}: {text}",
                    edition.fluent_key()
                );
            }

            for template in BroadsheetTemplate::ALL {
                let entry = HeadlineEntry {
                    template,
                    subject: 3,
                    secondary: 2,
                    value: 90,
                    salience: 750,
                };
                let line = format_headline(&speech, &entry);
                assert!(
                    !line.is_empty() && !line.contains('{') && !line.contains('}'),
                    "{tag} missing/broken headline key {}: {line}",
                    template.fluent_key()
                );
            }

            for biome in OriginBiome::ALL {
                let text = speech.label(biome.fluent_key());
                assert!(
                    !text.contains('{') && !text.contains('}'),
                    "{tag} missing/broken biome key {}: {text}",
                    biome.fluent_key()
                );
            }

            for kind in NoticeKind::ALL {
                let card = NoticeCard {
                    id: 7,
                    kind,
                    author: elnath_core::notice::NoticeAuthor::Player(0),
                    item: ItemKind::Pot,
                    quantity: if kind.uses_quantity() { 2 } else { 0 },
                    min_quality: 40,
                    price_coins: if kind.forbids_price() { 0 } else { 180 },
                    region_id: RegionId {
                        seed: 3,
                        x: 0,
                        z: 0,
                    },
                    origin_biome: matches!(kind, NoticeKind::MeibutsuWanted)
                        .then_some(OriginBiome::RiversideStone),
                    posted_day: 1,
                    expiry_day: 4,
                };
                let text = format_notice_card(&speech, &card);
                assert!(
                    !text.is_empty() && !text.contains('{') && !text.contains('}'),
                    "{tag} missing/broken notice key {}: {text}",
                    kind.fluent_key()
                );
            }

            for phase in [ArcPhase::Ki, ArcPhase::Sho, ArcPhase::Ten, ArcPhase::Ketsu] {
                let text = speech.label(phase.fluent_key());
                assert!(
                    !text.contains('{') && !text.contains('}'),
                    "{tag} missing/broken phase key {}: {text}",
                    phase.fluent_key()
                );
            }

            for path in PEACEFUL_PATHS {
                let text = speech.label(path.fluent_key());
                assert!(
                    !text.contains('{') && !text.contains('}'),
                    "{tag} missing/broken resolution key {}: {text}",
                    path.fluent_key()
                );
            }
        }
    }

    fn populated_view() -> CivicsView {
        use elnath_core::chronicle::{BroadsheetIssue, HeadlineList};
        use elnath_core::notice::NoticeAuthor;

        let issue = BroadsheetIssue {
            issue: 2,
            day: 3,
            region: [0, 0],
            edition: EditionKind::Daily,
            headlines: HeadlineList::from_slice(&[HeadlineEntry {
                template: BroadsheetTemplate::ArcResolved,
                subject: 1,
                secondary: 8,
                value: 3,
                salience: 850,
            }])
            .unwrap(),
        };
        let card = NoticeCard {
            id: 4,
            kind: NoticeKind::Commission,
            author: NoticeAuthor::Player(0),
            item: ItemKind::Pot,
            quantity: 1,
            min_quality: 40,
            price_coins: 90,
            region_id: RegionId {
                seed: 3,
                x: 0,
                z: 0,
            },
            origin_biome: None,
            posted_day: 2,
            expiry_day: 5,
        };
        CivicsView {
            notices: vec![card],
            latest_broadsheet: Some(issue),
            arc_phase: Some(ArcPhase::Ten),
            arc_outcome: Some(ArcOutcome::InProgress),
            arc_discovered_clues: 0b0111,
        }
    }

    #[test]
    fn online_civics_refreshes_the_board_and_never_guesses_a_clue() {
        use super::super::tests::chord;
        use crate::live::tests::{lines, network_snapshot};
        use KeyCode::*;

        let mut app = test_app();
        let mut snapshot = network_snapshot();
        snapshot.owner.board.civics = populated_view();
        app.insert_resource(snapshot.clone());
        chord(&mut app, &[KeyO, KeyL]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        tap(&mut app, KeyB);
        let text = lines(&mut app);
        for expected in [
            "DAILY GAZETTE #2",
            "Day 3",
            "Story arc #1",
            "#4 Commission",
            "90c",
            "Ten (Twist)",
            "Clues 3",
            "Next clue unavailable online",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        super::super::tests::assert_steady(&mut app, sync_panel);
        assert!(!text.contains("V CLUE") && !text.contains("Investigate clue #"));
        tap(&mut app, KeyV);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        chord(&mut app, &[KeyO, KeyL]);
        tap(&mut app, KeyL);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::ResolveArc {
                path: ResolutionPath::SharedTea
            })
        );
        let view = &mut snapshot.owner.board.civics;
        view.notices.clear();
        view.latest_broadsheet = None;
        view.arc_phase = Some(ArcPhase::Ketsu);
        view.arc_outcome = Some(ArcOutcome::Resolved(ResolutionPath::Dialogue));
        app.insert_resource(snapshot.clone());
        tap(&mut app, KeyL);
        assert!(matches!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::PostNotice {
                kind: NoticeKind::TeaGathering,
                ..
            })
        ));
        let text = lines(&mut app);
        assert!(text.contains("Ketsu (Resolution)  /  Dialogue"), "{text}");
        assert!(
            text.contains("No notices posted")
                && !text.contains("Story arc #1")
                && !text.contains("90c")
        );
        snapshot.owner.board.civics = default();
        app.insert_resource(snapshot);
        tap(&mut app, KeyV);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert!(!lines(&mut app).contains("Press V"));

        let speech = Speech::new("ja-JP");
        let line = |line| {
            let view = CivicsView::default();
            let path = ResolutionPath::SharedTea;
            render_line(line, &speech, &view, None, path, NOTICE_PRESETS[0])
        };
        for (row, key) in [
            (CivicsLine::Keys, "civics-panel-keys-online"),
            (CivicsLine::ArcStatus, "civics-arc-idle-online"),
            (
                CivicsLine::ActionInvestigate,
                "civics-action-investigate-online",
            ),
        ] {
            assert_eq!(line(row), speech.label(key));
            assert_ne!(line(row), Speech::new("en-US").label(key));
        }
    }

    #[test]
    fn civics_panel_renders_populated_view_and_closes_when_studio_opens() {
        let speech = Speech::new("en-US");
        let view = populated_view();
        let issue_line = render_line(
            CivicsLine::BroadsheetIssue,
            &speech,
            &view,
            Some(ClueId(4)),
            ResolutionPath::SharedTea,
            NOTICE_PRESETS[0],
        );
        assert!(issue_line.contains("#2") && issue_line.contains("Day 3"));
        let headline_line = render_line(
            CivicsLine::Headline(0),
            &speech,
            &view,
            Some(ClueId(4)),
            ResolutionPath::SharedTea,
            NOTICE_PRESETS[0],
        );
        assert!(headline_line.contains("Story arc #1") && headline_line.contains("3 clues"));
        let notice_line = render_line(
            CivicsLine::Notice(0),
            &speech,
            &view,
            Some(ClueId(4)),
            ResolutionPath::SharedTea,
            NOTICE_PRESETS[0],
        );
        assert!(notice_line.contains("#4") && notice_line.contains("90c"));
        let arc_line = render_line(
            CivicsLine::ArcStatus,
            &speech,
            &view,
            Some(ClueId(4)),
            ResolutionPath::SharedTea,
            NOTICE_PRESETS[0],
        );
        assert!(arc_line.contains("Ten") && arc_line.contains("Clues 3"));

        // Opening Studio closes the Civics panel and suppresses V/O/L.
        let mut app = test_app();
        tap(&mut app, KeyCode::KeyB);
        assert!(app.world().resource::<CivicsPanel>().open);
        app.world_mut().resource_mut::<Studio>().open = true;
        tap(&mut app, KeyCode::KeyV);
        assert!(!app.world().resource::<CivicsPanel>().open);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
    }
}
