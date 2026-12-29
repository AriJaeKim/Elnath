//! Civics HUD panel: Kawaraban broadsheet headlines, regional noticeboard cards,
//! and Kishōtenketsu story arc clues/resolution.
//!
//! Strictly read-only against simulation state; every player action submits
//! through [`QueuedIntent`] with zero client-side simulation mutation.
use super::PanelData;
use crate::{
    dialogue::{Speech, tr},
    glyphs::{ActiveGlyphFamily, GlyphFamily},
    hud,
    input::{MenuAction, PadState},
    live::{
        Controls, QueuedIntent, RegionJournal,
        input_owner::{InputOwner, resolve},
        sample,
    },
    online::Snapshot,
    smoke::Capture,
};
use bevy::ecs::system::SystemParam;
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_core::{
    ItemKind, RegionId,
    chronicle::{BroadsheetIssue, BroadsheetTemplate, EditionKind, HeadlineEntry},
    notice::{MAX_NOTICES_PER_REGION, NoticeAuthor, NoticeCard, NoticeKind},
};
use elnath_sim::{
    RegionIntent,
    arc::{ArcOutcome, ArcPhase, ClueId, ResolutionPath},
};
use fluent_bundle::FluentArgs;
use std::{
    collections::HashMap,
    fmt::{Display, Write},
};

/// Visible noticeboard card slots rendered inside the Civics overlay panel.
const MAX_VISIBLE_NOTICES: usize = 4;

const PANEL_WIDTH_PX: i32 = 436;
const PANEL_HEIGHT_PX: i32 = 428;
const PANEL_ROW_WIDTH_PX: i32 = 408;
// The 13 px HUD font advances 0.6 em per ASCII character.
const ROW_CHARS: usize = 52;
const NOTCH: &str = "> ";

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Focus {
    Notices,
    Investigate,
    Resolve,
    #[default]
    Post,
}

#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CivicsPanel {
    pub open: bool,
    pub path_index: usize,
    pub notice_index: usize,
    focus: Focus,
    selected: Option<(RegionId, u64)>,
    page: usize,
    detail: bool,
    lost: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edge {
    Focus(isize),
    Page(isize),
    Change(isize),
    Submit(Focus),
    Confirm,
    Idle,
}

fn edge(keys: &ButtonInput<KeyCode>, pad: Option<&PadState>, solo: bool) -> Edge {
    use KeyCode::*;
    use MenuAction as M;
    let pressed =
        |key, action| keys.just_pressed(key) || pad.is_some_and(|p| p.menu_pressed(action));
    for (back, forward, action) in [
        (
            pressed(ArrowUp, M::Up),
            pressed(ArrowDown, M::Down),
            Edge::Focus as fn(isize) -> Edge,
        ),
        (
            pressed(PageUp, M::Previous),
            pressed(PageDown, M::Next),
            Edge::Page,
        ),
        (
            pressed(ArrowLeft, M::Left),
            pressed(ArrowRight, M::Right) || keys.just_pressed(Tab),
            Edge::Change,
        ),
    ] {
        if back || forward {
            return if back == forward {
                Edge::Idle
            } else {
                action(if back { -1 } else { 1 })
            };
        }
    }
    if solo && keys.just_pressed(KeyV) {
        Edge::Submit(Focus::Investigate)
    } else if keys.just_pressed(KeyO) {
        Edge::Submit(Focus::Resolve)
    } else if keys.just_pressed(KeyL) {
        Edge::Submit(Focus::Post)
    } else if pressed(Enter, M::Confirm) {
        Edge::Confirm
    } else {
        Edge::Idle
    }
}

fn wrap(i: usize, step: isize, len: usize) -> usize {
    (i as isize + step).rem_euclid(len as isize) as usize
}

impl CivicsPanel {
    fn select(&mut self, board: &Board, i: usize) {
        let card = board.cards[i].unwrap();
        self.selected = Some((card.region_id, card.id));
        self.page = i / MAX_VISIBLE_NOTICES;
        self.lost = false;
    }

    fn position(&self, board: &Board) -> Option<usize> {
        let key = self.selected?;
        board.cards[..board.len]
            .iter()
            .position(|card| card.is_some_and(|c| (c.region_id, c.id) == key))
    }

    fn reconcile(&mut self, board: &Board) {
        if let Some(i) = self.position(board) {
            self.page = i / MAX_VISIBLE_NOTICES;
        } else if self.selected.is_some() || board.invalid {
            self.selected = None;
            self.detail = false;
            self.lost = true;
        } else if !self.lost && board.len > 0 {
            self.select(board, 0);
        }
        self.page = self
            .page
            .min(board.len.saturating_sub(1) / MAX_VISIBLE_NOTICES);
    }

    fn apply(&mut self, edge: Edge, board: &Board) -> Option<RegionIntent> {
        use Focus::*;
        let action = match edge {
            Edge::Focus(step) => {
                let rows = [Notices, Investigate, Resolve, Post];
                let mut i = rows.iter().position(|&r| r == self.focus).unwrap();
                loop {
                    i = wrap(i, step, rows.len());
                    if rows[i] != Investigate || board.clue.is_some() {
                        break;
                    }
                }
                self.focus = rows[i];
                self.detail = false;
                return None;
            }
            Edge::Change(step) if self.focus == Resolve => {
                self.path_index = wrap(self.path_index, step, PEACEFUL_PATHS.len());
                return None;
            }
            Edge::Change(step) if self.focus == Post => {
                self.notice_index = wrap(self.notice_index, step, NOTICE_PRESETS.len());
                return None;
            }
            Edge::Page(step) | Edge::Change(step) if self.focus == Notices && board.len > 0 => {
                let i = match self.position(board) {
                    None => self.page * MAX_VISIBLE_NOTICES,
                    Some(i) if matches!(edge, Edge::Page(_)) => {
                        let pages = board.len.div_ceil(MAX_VISIBLE_NOTICES);
                        let page = wrap(self.page, step, pages);
                        (page * MAX_VISIBLE_NOTICES + i % MAX_VISIBLE_NOTICES).min(board.len - 1)
                    }
                    Some(i) => wrap(i, step, board.len),
                };
                self.select(board, i);
                return None;
            }
            Edge::Confirm => self.focus,
            Edge::Submit(row) => row,
            _ => return None,
        };
        if !board.connected {
            return None;
        }
        match action {
            Notices => {
                if self.selected.is_some() {
                    self.detail = !self.detail;
                }
                None
            }
            Investigate => Some(RegionIntent::InvestigateClue { clue: board.clue? }),
            Resolve => Some(RegionIntent::ResolveArc {
                path: PEACEFUL_PATHS[self.path_index],
            }),
            Post => {
                let (kind, wanted, quantity, min_quality) = NOTICE_PRESETS[self.notice_index];
                Some(RegionIntent::PostNotice {
                    kind,
                    wanted,
                    quantity,
                    min_quality,
                })
            }
        }
    }
}

/// A bounded value key. No cloned Vec, even on a populated solo board.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Board {
    cards: [Option<NoticeCard>; MAX_NOTICES_PER_REGION],
    len: usize,
    invalid: bool,
    connected: bool,
    issue: Option<BroadsheetIssue>,
    phase: Option<ArcPhase>,
    outcome: Option<ArcOutcome>,
    discoveries: u16,
    clue: Option<ClueId>,
}

impl Board {
    fn read_cards(&mut self, cards: &[NoticeCard], region: RegionId, day: u64) {
        self.invalid = cards.len() > self.cards.len()
            || cards.iter().enumerate().any(|(i, c)| {
                c.region_id != region
                    || c.validate().is_err()
                    || cards[..i].iter().any(|prev| prev.id == c.id)
            });
        if !self.invalid {
            for card in cards.iter().filter(|c| !c.is_expired(day)) {
                self.cards[self.len] = Some(*card);
                self.len += 1;
            }
        }
    }

    fn read(data: &PanelData, online: bool) -> Self {
        let mut board = Board::default();
        if let Some(s) = &data.online {
            let v = &s.owner.board.civics;
            board.connected = s.owner.region == Some(s.region);
            board.issue = v.latest_broadsheet;
            board.phase = v.arc_phase;
            board.outcome = v.arc_outcome;
            board.discoveries = v.arc_discovered_clues;
            if board.connected {
                board.read_cards(&v.notices, s.region, s.clock().day);
            } else {
                board.invalid = true;
            }
        } else if !online && let Some(j) = &data.journal {
            let state = &j.sim().living().civics;
            board.connected = true;
            board.clue = Some(next_clue_id(Some(j)));
            board.issue = state.broadsheets.latest().copied();
            if let Some(arc) = state.arc.active() {
                board.phase = Some(arc.phase);
                board.outcome = Some(arc.outcome);
                board.discoveries = arc.discovered_mask;
            }
            board.read_cards(state.notices.cards(), j.region(), j.sim().clock().day);
        }
        board
    }
}

/// Resource insertion is a load. Normal ticks mutate the same resource in place.
#[derive(Resource, Default)]
struct Session {
    online: bool,
    load: u64,
    previous: Option<Source>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    load: u64,
    region: RegionId,
    remote: Option<(elnath_net::WorldInstanceId, u16)>,
    tick: u64,
}

#[derive(SystemParam)]
struct Context<'w> {
    data: PanelData<'w>,
    session: ResMut<'w, Session>,
    controls: ResMut<'w, Controls>,
    queued: ResMut<'w, QueuedIntent>,
}

impl Context<'_> {
    fn refresh(&mut self, panel: &mut CivicsPanel) -> (Board, bool) {
        let load = self.session.load;
        let source = if let Some(s) = &self.data.online {
            Some(Source {
                load,
                region: s.region,
                remote: Some((s.owner.world_id, s.owner.slot)),
                tick: s.tick,
            })
        } else if !self.session.online {
            self.data.journal.as_ref().map(|j| Source {
                load,
                region: j.region(),
                remote: None,
                tick: j.sim().tick(),
            })
        } else {
            None
        };
        let changed = match (self.session.previous, source) {
            (Some(old), Some(new)) => {
                new.tick < old.tick
                    || new.load != old.load
                    || new.region != old.region
                    || new.remote != old.remote
            }
            (a, b) => a != b,
        };
        self.session.previous = source;
        if changed {
            *panel = CivicsPanel {
                open: panel.open,
                ..default()
            };
            if panel.open {
                self.controls.queued = None;
                self.queued.0 = None;
            }
        }
        let board = if panel.open {
            Board::read(&self.data, self.session.online)
        } else {
            Board::default()
        };
        if panel.open {
            panel.reconcile(&board);
        }
        (board, changed)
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
    Hint,
}

pub(super) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) || app.world().contains_resource::<Capture>() {
        return;
    }
    let online = app.world().contains_resource::<Snapshot>();
    app.init_resource::<CivicsPanel>()
        .init_resource::<ArrowMask>()
        .insert_resource(Session {
            online,
            ..default()
        })
        .add_observer(|_: On<Insert<Snapshot>>, mut session: ResMut<Session>| {
            session.load = session.load.wrapping_add(1);
            session.online = true;
        })
        .add_observer(
            |_: On<Insert<RegionJournal>>,
             snapshot: Option<Res<Snapshot>>,
             mut session: ResMut<Session>| {
                if snapshot.is_none() {
                    session.load = session.load.wrapping_add(1);
                    session.online = false;
                }
            },
        )
        .add_systems(
            PreUpdate,
            handle_input
                .after(resolve)
                .after(crate::stream)
                .before(sample),
        )
        .add_systems(PreUpdate, restore_arrows.after(sample).after(handle_input))
        .add_systems(
            Update,
            sync_panel.before(crate::customizer::edit).before(hud::fit),
        );
}

// The chase camera samples held arrows before it checks gameplay ownership.
// Mask only those holds during sample, restoring them for the keyboard driver
// so repeats stay held and a real release ends suppression after closing.
const ARROWS: [KeyCode; 4] = [
    KeyCode::ArrowUp,
    KeyCode::ArrowDown,
    KeyCode::ArrowLeft,
    KeyCode::ArrowRight,
];

#[derive(Resource, Default)]
struct ArrowMask([bool; 4]);

fn restore_arrows(mask: Res<ArrowMask>, mut keys: ResMut<ButtonInput<KeyCode>>) {
    for (key, masked) in ARROWS.into_iter().zip(mask.0) {
        if masked {
            keys.press(key);
            keys.clear_just_pressed(key);
        }
    }
}

fn handle_input(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    owner: Res<InputOwner>,
    pad: Option<Res<PadState>>,
    mut mask: ResMut<ArrowMask>,
    mut ctx: Context,
    mut panel: ResMut<CivicsPanel>,
) {
    let open = owner.civics();
    let transition = panel.open != open;
    if transition {
        *panel = CivicsPanel {
            open,
            path_index: panel.path_index,
            notice_index: panel.notice_index,
            ..default()
        };
    }
    let (board, reset) = ctx.refresh(&mut panel);
    if open && !transition && !reset {
        let input = edge(&keys, pad.as_deref(), board.clue.is_some());
        if let Some(intent) = panel.apply(input, &board)
            && ctx.controls.queued.is_none()
            && ctx.queued.0.is_none()
        {
            ctx.queued.0 = Some(intent);
        }
    }
    for (key, masked) in ARROWS.into_iter().zip(&mut mask.0) {
        *masked = (open || transition || *masked) && keys.pressed(key);
        if *masked {
            keys.reset(key);
        }
    }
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
#[cfg(test)]
fn format_headline(speech: &Speech, entry: &HeadlineEntry) -> String {
    let mut args = FluentArgs::new();
    args.set("subject", entry.subject);
    args.set("secondary", entry.secondary);
    args.set("value", entry.value);
    args.set("salience", entry.salience);
    speech.format(entry.fluent_key(), &args)
}

/// Format a zero-free-text noticeboard card through Fluent localization.
#[cfg(test)]
fn format_notice_card(speech: &Speech, card: &NoticeCard) -> String {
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

// Resolve simple Fluent messages once per locale. The field order in the
// translation can differ from the argument order (e.g. the Japanese date).
struct Pattern {
    text: String,
    fields: Vec<(usize, usize)>,
}

impl Pattern {
    fn new(speech: &Speech, key: &str, names: &[&str]) -> Self {
        const MARKERS: [&str; 6] = [
            "\u{e000}", "\u{e001}", "\u{e002}", "\u{e003}", "\u{e004}", "\u{e005}",
        ];
        let mut args = FluentArgs::new();
        for (name, marker) in names.iter().zip(MARKERS) {
            args.set(*name, marker);
        }
        let text = speech.format(key, &args);
        let fields = text
            .char_indices()
            .filter_map(|(start, ch)| {
                let i = (ch as usize).checked_sub(0xe000)?;
                (i < names.len()).then_some((start, i))
            })
            .collect();
        Self { text, fields }
    }

    fn append(&self, out: &mut String, args: &[&dyn Display]) {
        let mut tail = 0;
        for &(start, index) in &self.fields {
            out.push_str(&self.text[tail..start]);
            write!(out, "{}", args[index]).unwrap();
            tail = start + '\u{e000}'.len_utf8();
        }
        out.push_str(&self.text[tail..]);
    }
}

struct Labels {
    literals: HashMap<&'static str, String>,
    patterns: HashMap<&'static str, Pattern>,
    items: [(ItemKind, String); 8],
    paths: [String; 5],
    presets: [String; 3],
}

impl Labels {
    fn new(s: &Speech) -> Self {
        use ItemKind::*;
        let mut literals = HashMap::new();
        for key in [
            "civics-panel-title",
            "civics-panel-header",
            "civics-panel-keys",
            "civics-panel-keys-online",
            "civics-hint",
            "civics-page",
            "civics-pad-hint",
            "civics-lost",
            "civics-unavailable",
            "civics-offline",
            "civics-detail",
            "civics-detail-player",
            "civics-detail-desk",
            "civics-section-broadsheet",
            "civics-broadsheet-empty",
            "civics-notices-empty",
            "civics-section-arc",
            "civics-arc-gentle",
            "civics-arc-idle",
            "civics-arc-idle-online",
            "civics-action-investigate-online",
        ]
        .into_iter()
        .chain(NoticeKind::ALL.map(NoticeKind::fluent_key))
        .chain(PEACEFUL_PATHS.map(ResolutionPath::fluent_key))
        .chain(
            [ArcPhase::Ki, ArcPhase::Sho, ArcPhase::Ten, ArcPhase::Ketsu].map(ArcPhase::fluent_key),
        )
        .chain([EditionKind::Daily, EditionKind::Gogai].map(EditionKind::fluent_key))
        {
            literals.insert(key, s.label(key));
        }
        let mut patterns = HashMap::new();
        let fields: &[(&str, &[&str])] = &[
            ("civics-pad", &["ok", "back"]),
            ("civics-pad-page", &["prev", "next", "ok"]),
            ("civics-range", &["first", "last", "total"]),
            ("civics-expiry", &["day"]),
            ("civics-reward-each", &["unit", "total"]),
            ("civics-reward-total", &["total"]),
            ("civics-broadsheet-issue", &["edition", "issue", "day"]),
            (
                "civics-notice-line",
                &["id", "kind", "item", "qty", "quality", "coins"],
            ),
            ("civics-notice-civic-line", &["id", "kind", "expiry"]),
            ("civics-arc-resolved", &["phase", "outcome"]),
            ("civics-arc-status", &["phase", "clues"]),
            ("civics-action-investigate", &["clue"]),
        ];
        for &(key, names) in fields {
            patterns.insert(key, Pattern::new(s, key, names));
        }
        for template in BroadsheetTemplate::ALL {
            let key = template.fluent_key();
            patterns.insert(
                key,
                Pattern::new(s, key, &["subject", "secondary", "value", "salience"]),
            );
        }
        let items = [
            Reed,
            Clay,
            Ore,
            Pot,
            Blade,
            HerbalTonic,
            WayfarerRation,
            TeaLeaf,
        ]
        .map(|k| (k, s.item(k)));
        let paths =
            PEACEFUL_PATHS.map(|p| tr!(s, "civics-action-resolve", path = s.label(p.fluent_key())));
        let presets = NOTICE_PRESETS.map(|(kind, item, qty, q)| {
            let mut post = tr!(
                s,
                "civics-action-post",
                kind = s.label(kind.fluent_key()),
                item = s.item(item)
            );
            if kind.uses_quantity() {
                write!(post, " x{qty} Q{q}+").unwrap();
            }
            post
        });
        Self {
            literals,
            patterns,
            items,
            paths,
            presets,
        }
    }

    fn item(&self, kind: ItemKind) -> &str {
        &self.items.iter().find(|(k, _)| *k == kind).unwrap().1
    }

    fn summary(&self, out: &mut String, c: &NoticeCard) {
        let kind = &self.literals[c.fluent_key()];
        let start = out.len();
        if c.kind.uses_quantity() {
            self.patterns["civics-notice-line"].append(
                out,
                &[
                    &c.id,
                    kind,
                    &self.item(c.item),
                    &c.quantity,
                    &c.min_quality,
                    &c.price_coins,
                ],
            );
        } else {
            self.patterns["civics-notice-civic-line"].append(out, &[&c.id, kind, &c.expiry_day]);
        }
        if out.len() - start > ROW_CHARS - NOTCH.len() {
            out.truncate(start);
            write!(out, "#{} {kind}", c.id).unwrap();
        }
    }

    fn headline(&self, out: &mut String, e: HeadlineEntry) {
        self.patterns[e.fluent_key()]
            .append(out, &[&e.subject, &e.secondary, &e.value, &e.salience]);
    }
}

/// Exact posted coins per item on a player's multi-item commission.
fn unit_price_coins(c: &NoticeCard) -> Option<u64> {
    let quantity = u64::from(c.quantity);
    (c.kind == NoticeKind::Commission
        && matches!(c.author, NoticeAuthor::Player(_))
        && quantity > 1
        && c.price_coins > 0
        && c.price_coins.is_multiple_of(quantity))
    .then(|| c.price_coins / quantity)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DisplayState {
    panel: CivicsPanel,
    board: Board,
    family: GlyphFamily,
    load: u64,
}

impl DisplayState {
    fn render(&self, line: CivicsLine, labels: &Labels, out: &mut String) {
        use CivicsLine::*;
        use MenuAction as M;
        let p = &self.panel;
        let b = &self.board;
        let text = &labels.literals;
        let format = &labels.patterns;
        let pad = self.family.is_gamepad();
        let glyph = |a: MenuAction| a.glyph(self.family);
        let first = p.page * MAX_VISIBLE_NOTICES;
        let selected = p.position(b);
        let detail = selected.filter(|_| p.detail).and_then(|i| b.cards[i]);
        out.clear();
        let focus = match line {
            NoticeHeader if selected.is_none() => Some(Focus::Notices),
            Notice(row) if selected == Some(first + row) => Some(Focus::Notices),
            ActionInvestigate => Some(Focus::Investigate),
            ActionResolve => Some(Focus::Resolve),
            ActionPost => Some(Focus::Post),
            _ => None,
        };
        if focus == Some(p.focus) {
            out.push_str(NOTCH);
        }
        let prefix_len = out.len();
        match line {
            Title => out.push_str(&text["civics-panel-title"]),
            Keys if pad => {
                format["civics-pad"].append(out, &[&glyph(M::Confirm), &glyph(M::Cancel)])
            }
            Keys if b.clue.is_some() => out.push_str(&text["civics-panel-keys"]),
            Keys => out.push_str(&text["civics-panel-keys-online"]),
            Hint if !b.connected => out.push_str(&text["civics-offline"]),
            Hint if p.focus == Focus::Notices && pad => format["civics-pad-page"].append(
                out,
                &[&glyph(M::Previous), &glyph(M::Next), &glyph(M::Confirm)],
            ),
            Hint if p.focus == Focus::Notices => out.push_str(&text["civics-page"]),
            Hint if pad => out.push_str(&text["civics-pad-hint"]),
            Hint => out.push_str(&text["civics-hint"]),
            BroadsheetHeader if let Some(c) = detail => {
                let key = match c.author {
                    NoticeAuthor::Player(_) => "civics-detail-player",
                    NoticeAuthor::TownDesk => "civics-detail-desk",
                    NoticeAuthor::Resident(_) => "civics-detail",
                };
                out.push_str(&text[key]);
            }
            BroadsheetIssue if let Some(c) = detail => {
                write!(out, "#{} {}", c.id, text[c.fluent_key()]).unwrap();
            }
            Headline(i) if let Some(c) = detail => match i {
                0 if c.kind.uses_quantity() => write!(
                    out,
                    "{} x{} Q{}+",
                    labels.item(c.item),
                    c.quantity,
                    c.min_quality
                )
                .unwrap(),
                1 if c.kind == NoticeKind::Commission => match unit_price_coins(&c) {
                    Some(unit) => {
                        format["civics-reward-each"].append(out, &[&unit, &c.price_coins])
                    }
                    None => format["civics-reward-total"].append(out, &[&c.price_coins]),
                },
                1 if !c.kind.forbids_price() => write!(out, "{}c", c.price_coins).unwrap(),
                2 => format["civics-expiry"].append(out, &[&c.expiry_day]),
                _ => {}
            },
            BroadsheetHeader => out.push_str(&text["civics-section-broadsheet"]),
            BroadsheetIssue => {
                if let Some(issue) = b.issue {
                    format["civics-broadsheet-issue"].append(
                        out,
                        &[&text[issue.edition.fluent_key()], &issue.issue, &issue.day],
                    );
                    if out.len() > ROW_CHARS {
                        out.clear();
                        write!(out, "#{}  /  {}", issue.issue, issue.day).unwrap();
                    }
                } else {
                    out.push_str(&text["civics-broadsheet-empty"]);
                }
            }
            Headline(i) => {
                if let Some(e) = b
                    .issue
                    .and_then(|issue| issue.headlines.as_slice().get(i).copied())
                {
                    labels.headline(out, e);
                }
            }
            NoticeHeader if b.invalid => out.push_str(&text["civics-unavailable"]),
            NoticeHeader => {
                if p.lost {
                    out.push_str(&text["civics-lost"]);
                } else {
                    out.push_str(&text["civics-panel-header"]);
                }
                if b.len > 0 {
                    out.push_str("  ");
                    format["civics-range"].append(
                        out,
                        &[
                            &(first + 1),
                            &(first + MAX_VISIBLE_NOTICES).min(b.len),
                            &b.len,
                        ],
                    );
                }
            }
            Notice(i) => {
                if let Some(c) = b.cards[first + i] {
                    labels.summary(out, &c);
                } else if i == 0 && b.len == 0 && !b.invalid {
                    out.push_str(&text["civics-notices-empty"]);
                }
            }
            ArcHeader => out.push_str(&text["civics-section-arc"]),
            ArcStatus => {
                if let Some(phase) = b.phase {
                    let phase = &text[phase.fluent_key()];
                    let outcome = match b.outcome {
                        Some(ArcOutcome::Resolved(path)) => Some(&text[path.fluent_key()]),
                        Some(ArcOutcome::GentlyConcluded) => Some(&text["civics-arc-gentle"]),
                        _ => None,
                    };
                    if let Some(o) = outcome {
                        format["civics-arc-resolved"].append(out, &[phase, o]);
                    } else {
                        format["civics-arc-status"]
                            .append(out, &[phase, &b.discoveries.count_ones()]);
                    }
                } else if b.clue.is_none() {
                    out.push_str(&text["civics-arc-idle-online"]);
                } else {
                    out.push_str(&text["civics-arc-idle"]);
                }
            }
            ActionInvestigate => {
                if let Some(clue) = b.clue {
                    format["civics-action-investigate"].append(out, &[&clue.0]);
                } else if b.connected {
                    out.push_str(&text["civics-action-investigate-online"]);
                }
            }
            ActionResolve => out.push_str(&labels.paths[p.path_index]),
            ActionPost => out.push_str(&labels.presets[p.notice_index]),
        }
        // Keep the keyboard shortcuts on keyboard. On a pad the button
        // glyph in the heading applies to the notched action alone.
        if pad
            && matches!(line, ActionInvestigate | ActionResolve | ActionPost)
            && let Some((_, label)) = out[prefix_len..].split_once("] ")
        {
            let end = out.len() - label.len();
            out.replace_range(prefix_len..end, "");
        }
        debug_assert!(out.len() <= ROW_BYTES);
    }
}

const ROW_BYTES: usize = 256;

#[derive(Default)]
struct RenderCache {
    speech_tick: Option<Tick>,
    labels: Option<Labels>,
    last: Option<DisplayState>,
    scratch: String,
}

#[allow(clippy::too_many_arguments)]
fn sync_panel(
    mut panel: ResMut<CivicsPanel>,
    speech: Res<Speech>,
    glyphs: Option<Res<ActiveGlyphFamily>>,
    mut ctx: Context,
    root: Option<Single<Entity, With<CivicsPanelRoot>>>,
    mut lines: Query<(&CivicsLine, &mut Text)>,
    mut cache: Local<RenderCache>,
    mut commands: Commands,
) {
    if !panel.open {
        if let Some(entity) = root {
            commands.entity(*entity).despawn();
        }
        return;
    }
    let (board, reset) = ctx.refresh(&mut panel);
    let state = DisplayState {
        panel: *panel,
        board,
        family: glyphs.map_or_else(default, |g| g.active()),
        load: ctx.session.load,
    };
    let cache = &mut *cache;
    if cache.speech_tick != Some(speech.last_changed()) {
        cache.labels = Some(Labels::new(&speech));
        cache.speech_tick = Some(speech.last_changed());
        cache.scratch = String::with_capacity(ROW_BYTES);
    } else if !reset && root.is_some() && cache.last.as_ref() == Some(&state) {
        return;
    }
    let labels = cache.labels.as_ref().unwrap();
    if root.is_none() {
        spawn_panel(&mut commands, &state, labels);
    } else {
        for (line, mut text) in &mut lines {
            state.render(*line, labels, &mut cache.scratch);
            if text.0 != cache.scratch {
                text.0.clone_from(&cache.scratch);
            }
        }
    }
    cache.last = Some(state);
}

fn spawn_panel(commands: &mut Commands, state: &DisplayState, labels: &Labels) {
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
        (CivicsLine::Hint, 13., Color::WHITE, 401),
    ];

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
                let mut text = String::with_capacity(ROW_BYTES);
                state.render(line, labels, &mut text);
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
    use elnath_sim::{Atlas, CivicsView};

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

        app.insert_resource(RegionJournal::new(
            Atlas::new(8, 1, elnath_worldgen::generate).unwrap(),
        ));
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

            let labels = Labels::new(&speech);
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
                let mut cached = String::with_capacity(ROW_BYTES);
                labels.summary(&mut cached, &card);
                if text.len() <= 50 {
                    assert_eq!(cached, text);
                }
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
                seed: 8,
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
        assert!(!text.contains("V Clue") && !text.contains("Investigate clue #"));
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
        // assert_steady advanced the live clock. A normal board update keeps
        // the same session and a monotone tick.
        snapshot.tick = app.world().resource::<Snapshot>().tick + 1;
        *app.world_mut().resource_mut::<Snapshot>() = snapshot.clone();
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
        app.insert_resource(Speech::new("ja-JP"));
        app.update();
        let rendered = lines(&mut app);
        for key in [
            "civics-panel-keys-online",
            "civics-arc-idle-online",
            "civics-action-investigate-online",
        ] {
            assert!(rendered.contains(&speech.label(key)));
            assert_ne!(speech.label(key), Speech::new("en-US").label(key));
        }
    }

    #[test]
    fn civics_panel_renders_populated_view_and_closes_when_studio_opens() {
        use crate::live::tests::{lines, network_snapshot};
        let mut snapshot = network_snapshot();
        snapshot.owner.board.civics = populated_view();
        let mut app = test_app();
        app.insert_resource(snapshot);
        tap(&mut app, KeyCode::KeyB);
        let text = lines(&mut app);
        for needle in [
            "#2",
            "Day 3",
            "Story arc #1",
            "3 clues",
            "#4",
            "90c",
            "Ten",
            "Clues 3",
        ] {
            assert!(text.contains(needle), "{text}");
        }
        assert!(app.world().resource::<CivicsPanel>().open);
        app.world_mut().resource_mut::<Studio>().open = true;
        tap(&mut app, KeyCode::KeyV);
        assert!(!app.world().resource::<CivicsPanel>().open);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
    }
    fn board_with(n: usize, solo: bool) -> Board {
        let card = populated_view().notices[0];
        let cards: Vec<_> = (0..n)
            .map(|i| NoticeCard {
                id: u64::MAX - i as u64,
                ..card
            })
            .collect();
        let mut b = Board {
            connected: true,
            clue: solo.then_some(ClueId(2)),
            ..default()
        };
        b.read_cards(&cards, card.region_id, 3);
        b
    }

    #[test]
    fn civics_all_ordered_selector_pairs_within_four_and_exact_actions() {
        use std::collections::VecDeque;
        let mut checks = 0;
        for solo in [true, false] {
            let b = board_with(16, solo);
            for (r, path) in PEACEFUL_PATHS.into_iter().enumerate() {
                for (p, (kind, wanted, quantity, min_quality)) in
                    NOTICE_PRESETS.into_iter().enumerate()
                {
                    let mut start = CivicsPanel {
                        open: true,
                        path_index: r,
                        notice_index: p,
                        ..default()
                    };
                    start.reconcile(&b);
                    let mut q = VecDeque::from([(start, 0)]);
                    let mut seen = Vec::new();
                    let mut pairs = [[usize::MAX; 3]; 5];
                    while let Some((panel, d)) = q.pop_front() {
                        let key = (panel.focus, panel.path_index, panel.notice_index);
                        if seen.contains(&key) {
                            continue;
                        }
                        seen.push(key);
                        let cost = &mut pairs[panel.path_index][panel.notice_index];
                        *cost = (*cost).min(d);
                        for delta in [-1, 1] {
                            for edge in [Edge::Focus(delta), Edge::Change(delta)] {
                                let mut next = panel;
                                assert_eq!(next.apply(edge, &b), None);
                                q.push_back((next, d + 1));
                            }
                        }
                    }
                    assert_eq!(seen.len(), if solo { 60 } else { 45 });
                    assert_eq!(pairs.into_iter().flatten().max(), Some(4));
                    for delta in [-1, 1] {
                        for focus in [Focus::Resolve, Focus::Post] {
                            let mut panel = CivicsPanel { focus, ..start };
                            assert_eq!(panel.apply(Edge::Change(delta), &b), None);
                            let expected = if focus == Focus::Post {
                                (r, wrap(p, delta, 3))
                            } else {
                                (wrap(r, delta, 5), p)
                            };
                            assert_eq!((panel.path_index, panel.notice_index), expected);
                            checks += 1;
                        }
                    }
                    for (focus, expected) in [
                        (
                            Focus::Post,
                            Some(RegionIntent::PostNotice {
                                kind,
                                wanted,
                                quantity,
                                min_quality,
                            }),
                        ),
                        (Focus::Resolve, Some(RegionIntent::ResolveArc { path })),
                        (
                            Focus::Investigate,
                            b.clue.map(|clue| RegionIntent::InvestigateClue { clue }),
                        ),
                        (Focus::Notices, None),
                    ] {
                        let mut panel = CivicsPanel { focus, ..start };
                        assert_eq!(panel.apply(Edge::Confirm, &b), expected);
                        assert_eq!(panel.apply(Edge::Idle, &b), None);
                        assert_eq!(panel.detail, focus == Focus::Notices);
                    }
                }
            }
        }
        assert_eq!(checks, 120);
    }

    #[test]
    fn civics_every_ordered_card_pair_in_three_including_partial_pages() {
        use std::collections::VecDeque;
        let mut distances = [0; 4];
        for n in 1..=16 {
            let b = board_with(n, false);
            for i in 0..n {
                let mut start = CivicsPanel {
                    focus: Focus::Notices,
                    ..default()
                };
                start.select(&b, i);
                let mut seen = [false; 16];
                let mut q = VecDeque::from([(start, 0)]);
                while let Some((panel, d)) = q.pop_front() {
                    let j = panel.position(&b).unwrap();
                    if seen[j] {
                        continue;
                    }
                    seen[j] = true;
                    assert!(d <= 3, "{n} cards from {i} to {j}");
                    distances[d] += 1;
                    assert_eq!(panel.page, j / 4);
                    for edge in [
                        Edge::Change(-1),
                        Edge::Change(1),
                        Edge::Page(-1),
                        Edge::Page(1),
                    ] {
                        let mut next = panel;
                        assert_eq!(next.apply(edge, &b), None);
                        q.push_back((next, d + 1));
                    }
                }
                assert!(seen[..n].iter().all(|&v| v));
            }
        }
        assert_eq!(distances, [136, 485, 675, 200]);
    }

    #[test]
    fn civics_pages_render_each_id_once_and_details_fit_both_locales() {
        use CivicsLine::*;
        for locale in ["ja-JP", "en-US"] {
            let speech = Speech::new(locale);
            let labels = Labels::new(&speech);
            let mut out = String::with_capacity(ROW_BYTES);
            for solo in [true, false] {
                for n in 0usize..=16 {
                    let mut board = board_with(n, solo);
                    for c in board.cards.iter_mut().flatten() {
                        c.quantity = 99;
                        c.price_coins = 1_000_000;
                        c.expiry_day = u64::MAX;
                        c.posted_day = u64::MAX - 1;
                        c.validate().unwrap();
                    }
                    let mut state = DisplayState {
                        panel: CivicsPanel {
                            focus: Focus::Notices,
                            ..default()
                        },
                        board,
                        family: default(),
                        load: 0,
                    };
                    state.panel.reconcile(&board);
                    for page in 0..n.div_ceil(4).max(1) {
                        assert_eq!(state.panel.page, page);
                        for row in 0..4 {
                            state.render(Notice(row), &labels, &mut out);
                            let index = 4 * page + row;
                            if index < n {
                                assert!(out.contains(&format!("#{} ", u64::MAX - index as u64)));
                                assert!(
                                    out.contains(
                                        &speech.label(NoticeKind::Commission.fluent_key())
                                    )
                                );
                            } else if index == 0 {
                                assert_eq!(out, speech.label("civics-notices-empty"));
                            } else {
                                assert!(out.is_empty());
                            }
                            assert!(out.len() <= 52);
                        }
                        state.render(NoticeHeader, &labels, &mut out);
                        if n == 16 && page == 3 && !speech.is_japanese() {
                            assert!(out.contains("13-16 of 16"));
                        }
                        assert_eq!(state.panel.apply(Edge::Confirm, &board), None);
                        assert_eq!(state.panel.detail, n > 0);
                        if n > 0 {
                            for (line, needle) in [
                                (Headline(0), "x99 Q40+"),
                                (Headline(1), "1000000c"),
                                (Headline(2), "18446744073709551615"),
                            ] {
                                state.render(line, &labels, &mut out);
                                assert!(out.len() <= 52 && out.contains(needle), "{out}");
                            }
                            state.panel.apply(Edge::Confirm, &board);
                        }
                        state.panel.apply(Edge::Page(1), &board);
                    }
                    assert_eq!(state.panel.page, 0);
                    for family in [
                        GlyphFamily::KeyboardMouse,
                        GlyphFamily::PlayStation,
                        GlyphFamily::Xbox,
                        GlyphFamily::Switch,
                        GlyphFamily::GenericGamepad,
                    ] {
                        state.family = family;
                        for focus in [Focus::Post, Focus::Resolve, Focus::Notices] {
                            state.panel.focus = focus;
                            for line in [Keys, Hint, ActionInvestigate, ActionResolve, ActionPost] {
                                state.render(line, &labels, &mut out);
                                assert!(out.is_ascii() && out.len() <= 52, "{out}");
                            }
                        }
                    }
                }
            }
            for label in labels.paths.iter().chain(&labels.presets) {
                assert!(label.len() <= 50, "{label}");
            }
            for template in BroadsheetTemplate::ALL {
                for value in [0, u32::MAX] {
                    let e = HeadlineEntry {
                        template,
                        subject: value,
                        secondary: value,
                        value,
                        salience: u16::MAX,
                    };
                    out.clear();
                    labels.headline(&mut out, e);
                    assert_eq!(out, format_headline(&speech, &e));
                    assert!(out.len() <= 52, "{out}");
                }
            }
        }
    }

    #[test]
    fn civics_locale_keys_match() {
        fn keys(source: &str) -> std::collections::BTreeSet<&str> {
            source
                .lines()
                .filter(|line| line.starts_with(|c: char| c.is_ascii_alphabetic()))
                .filter_map(|line| line.split_once('=').map(|(key, _)| key.trim()))
                .collect()
        }
        assert_eq!(
            keys(include_str!(
                "../../../../../assets/locales/panels/civics.en-US.ftl"
            )),
            keys(include_str!(
                "../../../../../assets/locales/panels/civics.ja-JP.ftl"
            ))
        );
    }

    #[test]
    fn civics_detail_names_only_the_poster_class_on_first_and_last_pages() {
        use CivicsLine::*;
        for (locale, player, desk, kind, reward, expiry) in [
            (
                "en-US",
                "NOTICE DETAILS  /  Posted by a player",
                "NOTICE DETAILS  /  Posted by the town desk",
                "Commission",
                "90c total",
                "Until Day 5",
            ),
            (
                "ja-JP",
                "KEIJI NO SHOUSAI  /  Pureiyaa no toukou",
                "KEIJI NO SHOUSAI  /  Machi no madoguchi no toukou",
                "Irai",
                "Goukei 90c",
                "5 Nichime made",
            ),
        ] {
            let labels = Labels::new(&Speech::new(locale));
            for (author, header) in [
                (NoticeAuthor::Player(12345), player),
                (NoticeAuthor::TownDesk, desk),
            ] {
                for i in [0, MAX_NOTICES_PER_REGION - 1] {
                    let mut board = board_with(MAX_NOTICES_PER_REGION, true);
                    let card = board.cards[i].as_mut().unwrap();
                    card.author = author;
                    let issue = format!("#{} {kind}", card.id);
                    let mut panel = CivicsPanel {
                        focus: Focus::Notices,
                        ..default()
                    };
                    panel.select(&board, i);
                    panel.apply(Edge::Confirm, &board);
                    let state = DisplayState {
                        panel,
                        board,
                        family: default(),
                        load: 0,
                    };
                    let mut out = String::with_capacity(ROW_BYTES);
                    for (line, expected) in [
                        (BroadsheetHeader, header),
                        (BroadsheetIssue, issue.as_str()),
                        (Headline(1), reward),
                        (Headline(2), expiry),
                    ] {
                        state.render(line, &labels, &mut out);
                        assert_eq!(out, expected);
                        assert!(out.is_ascii() && out.len() <= ROW_CHARS, "{out}");
                    }
                }
            }
        }
    }

    #[test]
    fn weigh_price_names_the_exact_unit_and_total_in_both_locales_and_modes() {
        use CivicsLine::*;
        let base = populated_view().notices[0];
        let priced = |quantity, price_coins| NoticeCard {
            quantity,
            price_coins,
            ..base
        };
        let town = NoticeCard {
            author: NoticeAuthor::TownDesk,
            ..priced(3, 240)
        };
        let tea = NoticeCard {
            kind: NoticeKind::TeaGathering,
            ..priced(0, 0)
        };
        // Card, item row, en-US reward row, ja-JP reward row.
        let inputs = [
            (priced(1, 90), "x1 Q40+", "90c total", "Goukei 90c"),
            (
                priced(3, 240),
                "x3 Q40+",
                "80c each  /  240c total",
                "1 ko 80c  /  Goukei 240c",
            ),
            (
                priced(99, 999_999),
                "x99 Q40+",
                "10101c each  /  999999c total",
                "1 ko 10101c  /  Goukei 999999c",
            ),
            (priced(3, 100), "x3 Q40+", "100c total", "Goukei 100c"),
            (town, "x3 Q40+", "240c total", "Goukei 240c"),
            (tea, "", "", ""),
        ];
        let mut cases = 0;
        for locale in ["en-US", "ja-JP"] {
            let speech = Speech::new(locale);
            let labels = Labels::new(&speech);
            for solo in [true, false] {
                for (card, item, en, ja) in inputs {
                    card.validate().unwrap();
                    let mut board = board_with(0, solo);
                    board.read_cards(&[card], card.region_id, 3);
                    let mut panel = CivicsPanel {
                        focus: Focus::Notices,
                        ..default()
                    };
                    panel.reconcile(&board);
                    assert_eq!(panel.apply(Edge::Confirm, &board), None);
                    assert!(panel.detail);
                    let state = DisplayState {
                        panel,
                        board,
                        family: default(),
                        load: 0,
                    };
                    let rows = [0, 1, 2].map(|i| {
                        let mut out = String::with_capacity(ROW_BYTES);
                        state.render(Headline(i), &labels, &mut out);
                        assert!(out.is_ascii() && out.len() <= ROW_CHARS, "{out}");
                        out
                    });
                    if item.is_empty() {
                        assert_eq!(rows[0], "");
                    } else {
                        assert_eq!(rows[0], format!("{} {item}", speech.item(card.item)));
                    }
                    assert_eq!(rows[1], if speech.is_japanese() { ja } else { en });
                    assert_eq!(rows[2], tr!(speech, "civics-expiry", day = card.expiry_day));
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 24);
    }

    #[test]
    fn weigh_price_guards_unit_copy_against_invalid_and_other_cards() {
        let card = NoticeCard {
            quantity: 3,
            price_coins: 240,
            ..populated_view().notices[0]
        };
        assert_eq!(unit_price_coins(&card), Some(80));
        for (quantity, price_coins) in [(0, 240), (0, 0), (1, 240), (3, 0), (3, 241)] {
            let card = NoticeCard {
                quantity,
                price_coins,
                ..card
            };
            assert_eq!(unit_price_coins(&card), None, "{card:?}");
        }
        for kind in NoticeKind::ALL {
            let expected = (kind == NoticeKind::Commission).then_some(80);
            assert_eq!(unit_price_coins(&NoticeCard { kind, ..card }), expected);
        }
    }

    #[test]
    fn civics_selection_follows_identity_and_disarms_on_loss_or_corruption() {
        let mut p = CivicsPanel {
            focus: Focus::Notices,
            ..default()
        };
        let mut b = board_with(16, false);
        p.select(&b, 15);
        p.apply(Edge::Confirm, &b);
        b.cards.swap(15, 1);
        p.reconcile(&b);
        assert_eq!((p.position(&b), p.page, p.detail), (Some(1), 0, true));
        b.cards.swap(1, 15);
        p.reconcile(&b);
        assert_eq!(p.page, 3);
        for n in [15, 4, 0, 1] {
            b = board_with(n, false);
            p.reconcile(&b);
            assert!(p.lost && p.selected.is_none() && !p.detail);
            assert_eq!(p.page, n.saturating_sub(1) / 4);
            assert_eq!(p.apply(Edge::Confirm, &b), None);
            assert!(!p.detail);
        }
        p.apply(Edge::Change(-1), &b);
        assert_eq!(p.position(&b), Some(0));
        let c = b.cards[0].unwrap();
        for cards in [
            vec![c, c],
            vec![c; 17],
            vec![NoticeCard { id: 0, ..c }],
            vec![NoticeCard {
                region_id: RegionId {
                    seed: 9,
                    ..c.region_id
                },
                ..c
            }],
        ] {
            let mut invalid = Board::default();
            invalid.read_cards(&cards, c.region_id, 3);
            assert!(invalid.invalid && invalid.len == 0);
            p.reconcile(&invalid);
            p.apply(Edge::Page(1), &invalid);
            assert!(p.lost && p.selected.is_none());
        }
        let mut empty = Board::default();
        empty.read_cards(&[c], c.region_id, c.expiry_day);
        assert_eq!(empty.len, 0);
        let mut fresh = CivicsPanel::default();
        fresh.reconcile(&empty);
        fresh.reconcile(&b);
        assert_eq!(fresh.position(&b), Some(0));
        fresh.reconcile(&empty);
        assert!(fresh.lost);
    }

    fn solo_atlas() -> Atlas {
        let mut atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        atlas.enable_living();
        atlas
    }

    fn tea() -> RegionIntent {
        RegionIntent::PostNotice {
            kind: NoticeKind::TeaGathering,
            wanted: ItemKind::WayfarerRation,
            quantity: 0,
            min_quality: 0,
        }
    }

    #[test]
    fn civics_warmed_input_and_refresh_allocate_nothing_on_full_boards() {
        use KeyCode::*;
        for online in [true, false] {
            let mut app = test_app();
            if online {
                let mut snapshot = crate::live::tests::network_snapshot();
                let b = board_with(16, false);
                snapshot.owner.board.civics = populated_view();
                // Three units at 90c or 91c warm both reward rows in the details.
                snapshot.owner.board.civics.notices = b
                    .cards
                    .into_iter()
                    .flatten()
                    .map(|c| NoticeCard { quantity: 3, ..c })
                    .collect();
                app.insert_resource(snapshot);
            } else {
                let mut atlas = solo_atlas();
                atlas
                    .step(&[RegionIntent::InvestigateClue { clue: ClueId(1) }])
                    .unwrap();
                for _ in 0..16 {
                    atlas.step(&[tea()]).unwrap();
                }
                app.insert_resource(RegionJournal::new(atlas));
            }
            tap(&mut app, KeyB);
            let world = app.world_mut();
            let mut data = bevy::ecs::system::SystemState::<PanelData>::new(world);
            let view = Board::read(&data.get(world).unwrap(), online);
            assert_eq!(view.len, 16);
            if !online {
                let journal = world.resource::<RegionJournal>();
                let expected = journal.sim().region_board().civics;
                assert_eq!(
                    view.cards.into_iter().flatten().collect::<Vec<_>>(),
                    expected.notices
                );
                assert_eq!(view.issue, expected.latest_broadsheet);
                assert_eq!(view.phase, expected.arc_phase);
                assert_eq!(view.outcome, expected.arc_outcome);
                assert_eq!(view.discoveries, expected.arc_discovered_clues);
                assert_eq!(view.clue, Some(ClueId(2)));
            }
            let mut input = IntoSystem::into_system(handle_input);
            let mut restore = IntoSystem::into_system(restore_arrows);
            let mut refresh = IntoSystem::into_system(sync_panel);
            input.initialize(world);
            restore.initialize(world);
            refresh.initialize(world);
            let cycle = [
                ArrowRight, ArrowUp, ArrowRight, ArrowDown, ArrowDown, Enter, PageDown, PageDown,
                PageDown, ArrowLeft, Enter, ArrowUp,
            ];
            let mut step = |i: usize, rotate: bool| {
                if online {
                    let mut s = world.resource_mut::<Snapshot>();
                    s.tick += 1;
                    if rotate {
                        s.owner.board.civics.notices[8].price_coins = 90 + (i % 2) as u64;
                    }
                }
                if rotate {
                    world
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .press(cycle[i % cycle.len()]);
                }
                input.run((), world).unwrap();
                restore.run((), world).unwrap();
                refresh.run((), world).unwrap();
                world.resource_mut::<ButtonInput<KeyCode>>().reset_all();
            };
            for i in 0..24 {
                step(i, true);
            }
            for rotate in [false, true] {
                let allocations = crate::heap::allocs(|| {
                    for i in 0..1200 {
                        step(i, rotate);
                    }
                });
                assert_eq!(allocations, 0, "online={online} rotating={rotate}");
            }
        }
    }

    #[test]
    fn civics_no_session_rewind_reattach_and_both_busy_slots() {
        use super::super::tests::chord;
        use KeyCode::*;
        let mut app = test_app();
        tap(&mut app, KeyB);
        for key in [KeyO, KeyL, KeyV, Enter] {
            tap(&mut app, key);
            assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        }
        app.insert_resource(RegionJournal::new(solo_atlas()));
        tap(&mut app, Enter);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        chord(&mut app, &[ArrowLeft, ArrowRight, Enter]);
        chord(&mut app, &[ArrowUp, ArrowRight, KeyO]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert_eq!(app.world().resource::<CivicsPanel>().focus, Focus::Resolve);
        tap(&mut app, ArrowUp);
        tap(&mut app, Enter);
        assert_eq!(
            app.world().resource::<QueuedIntent>().0,
            Some(RegionIntent::InvestigateClue { clue: ClueId(1) })
        );
        tap(&mut app, KeyL);
        assert_eq!(
            app.world_mut().resource_mut::<QueuedIntent>().0.take(),
            Some(RegionIntent::InvestigateClue { clue: ClueId(1) })
        );
        app.world_mut().resource_mut::<Controls>().queued = Some(tea());
        tap(&mut app, KeyO);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert_eq!(app.world().resource::<Controls>().queued, Some(tea()));
        let mut snap = crate::live::tests::network_snapshot();
        snap.owner.board.civics = populated_view();
        app.insert_resource(snap.clone());
        tap(&mut app, Enter);
        assert_eq!(app.world().resource::<Controls>().queued, None);
        for i in 0..6 {
            tap(&mut app, Tab);
            tap(&mut app, ArrowDown);
            tap(&mut app, Enter);
            assert!(app.world().resource::<CivicsPanel>().detail);
            app.world_mut().resource_mut::<Controls>().queued = Some(tea());
            app.world_mut().resource_mut::<QueuedIntent>().0 = Some(tea());
            match i {
                0 => app.world_mut().resource_mut::<Snapshot>().tick -= 1,
                1 => app.world_mut().resource_mut::<Snapshot>().owner.slot += 1,
                2 => {
                    app.world_mut().resource_mut::<Snapshot>().owner.world_id =
                        elnath_net::WorldInstanceId::from_bytes([1; 16])
                }
                3 => {
                    let mut s = app.world_mut().resource_mut::<Snapshot>();
                    s.region.x += 1;
                    s.owner.region = Some(s.region);
                    s.owner.board.civics.notices[0].region_id = s.region;
                }
                4 => {
                    let s = app.world().resource::<Snapshot>().clone();
                    app.insert_resource(s);
                }
                _ => {
                    app.world_mut().remove_resource::<Snapshot>();
                }
            }
            tap(&mut app, KeyL);
            let p = app.world().resource::<CivicsPanel>();
            assert!(!p.detail && p.notice_index == 0 && p.focus == Focus::Post);
            assert_eq!(app.world().resource::<Controls>().queued, None);
            assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        }
        tap(&mut app, KeyV);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        app.insert_resource(snap);
        tap(&mut app, Enter);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        tap(&mut app, Enter);
        assert_eq!(app.world().resource::<QueuedIntent>().0, Some(tea()));
        chord(&mut app, &[Escape, Enter, KeyO]);
        assert_eq!(app.world().resource::<QueuedIntent>().0, None);
        assert!(!app.world().resource::<CivicsPanel>().open);
    }

    #[test]
    fn civics_raw_pad_edges_hold_chord_cancel_and_loss() {
        use GamepadButton::*;
        use bevy::input::{
            InputPlugin,
            gamepad::{RawGamepadButtonChangedEvent, RawGamepadEvent},
        };
        let mut app = test_app();
        app.add_plugins(InputPlugin);
        crate::input::register(&mut app);
        let mut s = crate::live::tests::network_snapshot();
        s.owner.board.civics.notices = board_with(16, false).cards.into_iter().flatten().collect();
        app.insert_resource(s);
        let window = app
            .world_mut()
            .spawn((Window::default(), bevy::window::PrimaryWindow))
            .id();
        let id = app.world_mut().spawn(Gamepad::default()).id();
        let other = app.world_mut().spawn(Gamepad::default()).id();
        app.update();
        let send = |app: &mut App, id, button, value| {
            app.world_mut().write_message(RawGamepadEvent::Button(
                RawGamepadButtonChangedEvent::new(id, button, value),
            ));
        };
        let step = |app: &mut App, buttons: &[GamepadButton], value| {
            for &button in buttons {
                send(app, id, button, value);
            }
            app.update();
            assert!(
                !app.world()
                    .resource::<ButtonInput<KeyCode>>()
                    .any_pressed([KeyCode::Space, KeyCode::KeyC])
            );
        };
        let take = |app: &mut App| app.world_mut().resource_mut::<QueuedIntent>().0.take();
        step(&mut app, &[West, South], 1.);
        assert!(app.world().resource::<CivicsPanel>().open);
        assert_eq!(take(&mut app), None);
        app.update();
        assert_eq!(take(&mut app), None);
        step(&mut app, &[West, South], 0.);
        step(&mut app, &[LeftTrigger2, South], 1.);
        assert_eq!(take(&mut app), None);
        step(&mut app, &[LeftTrigger2, South], 0.);
        send(&mut app, other, South, 1.);
        step(&mut app, &[South], 1.);
        assert_eq!(take(&mut app), Some(tea()));
        app.update();
        assert_eq!(take(&mut app), None);
        step(&mut app, &[South], 0.);
        step(&mut app, &[DPadDown], 1.);
        step(&mut app, &[RightTrigger], 1.);
        assert_eq!(app.world().resource::<CivicsPanel>().page, 1);
        step(&mut app, &[South], 1.);
        assert!(app.world().resource::<CivicsPanel>().detail);
        assert_eq!(take(&mut app), None);
        step(&mut app, &[South], 0.);
        step(&mut app, &[East, South], 1.);
        assert!(!app.world().resource::<CivicsPanel>().open);
        assert_eq!(take(&mut app), None);
        step(&mut app, &[East, South], 0.);
        step(&mut app, &[West], 1.);
        step(&mut app, &[South], 1.);
        assert_eq!(app.world().resource::<QueuedIntent>().0, Some(tea()));
        app.world_mut().resource_mut::<Controls>().queued = Some(tea());
        app.world_mut().entity_mut(id).remove::<Gamepad>();
        app.update();
        assert_eq!(take(&mut app), None);
        assert_eq!(app.world().resource::<Controls>().queued, None);
        assert!(!app.world().resource::<CivicsPanel>().open);
        app.update();
        assert_eq!(take(&mut app), None);
        // The replacement needs a new press, and blur cancels both queues.
        send(&mut app, other, South, 0.);
        send(&mut app, other, West, 1.);
        app.update();
        assert!(app.world().resource::<CivicsPanel>().open);
        app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
        send(&mut app, other, South, 1.);
        app.update();
        assert!(!app.world().resource::<CivicsPanel>().open);
        app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
        app.update();
        assert_eq!(take(&mut app), None);
        assert!(
            !app.world()
                .resource::<ButtonInput<KeyCode>>()
                .pressed(KeyCode::Space)
        );
    }

    #[test]
    fn civics_camera_cancel_and_solo_replay_match_semantic_input() {
        use crate::live::tests::{client, frame, press};
        use KeyCode::*;
        let mut app = client();
        app.insert_resource(RegionJournal::new(solo_atlas()));
        let camera = |app: &mut App| {
            let world = app.world_mut();
            let chase = world.query::<&crate::Chase>().single(world).unwrap();
            (chase.yaw, chase.distance)
        };
        let initial = camera(&mut app);
        for key in [KeyX, KeyP, KeyY, KeyB, Enter] {
            press(&mut app, key);
        }
        frame(&mut app, 0);
        assert!(app.world().resource::<CivicsPanel>().open);
        assert_eq!(app.world().resource::<Controls>().queued, None);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        press(&mut app, Enter);
        frame(&mut app, 0);
        assert_eq!(app.world().resource::<Controls>().queued, Some(tea()));
        for key in [Escape, ArrowRight, ArrowUp, Space, KeyC] {
            press(&mut app, key);
        }
        frame(&mut app, 50);
        frame(&mut app, 50);
        assert_eq!(camera(&mut app), initial);
        let idle = RegionIntent::Move([0; 3]);
        let mut baseline = RegionJournal::new(solo_atlas());
        for _ in 0..app.world().resource::<RegionJournal>().sim().tick() {
            baseline.submit(idle).unwrap();
        }
        assert_eq!(
            app.world().resource::<RegionJournal>().changes,
            baseline.changes
        );
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
        frame(&mut app, 0);
        press(&mut app, KeyB);
        frame(&mut app, 0);
        press(&mut app, Enter);
        frame(&mut app, 100);
        frame(&mut app, 100);
        baseline.submit(tea()).unwrap();
        let journal = app.world().resource::<RegionJournal>();
        while baseline.sim().tick() < journal.sim().tick() {
            baseline.submit(idle).unwrap();
        }
        assert_eq!(journal.changes, baseline.changes);
        assert_eq!(
            journal.atlas.digest().unwrap(),
            baseline.atlas.digest().unwrap()
        );
        assert_eq!(
            journal.atlas.save().unwrap(),
            baseline.atlas.save().unwrap()
        );
    }

    #[test]
    fn civics_lightyear_only_confirm_posts_once_per_edge_including_rejection() {
        use crate::live::tests::{connect, frame, press};
        use KeyCode::*;
        let (mut app, mut server) = connect(solo_atlas(), "en-US");
        let mut drive = |app: &mut App, key: KeyCode, frames| {
            press(app, key);
            let mut rejected = false;
            for _ in 0..frames {
                frame(app, 17);
                server.update();
                rejected |= app.world().resource::<Snapshot>().owner.rejected.is_some();
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
            rejected
        };
        drive(&mut app, KeyB, 5);
        let before = app.world().resource::<Snapshot>().owner.seq;
        for key in [ArrowDown, PageDown, Enter, ArrowUp, KeyV, Escape, KeyB] {
            drive(&mut app, key, 2);
        }
        assert_eq!(app.world().resource::<Snapshot>().owner.seq, before);
        for count in 1..=2 {
            assert!(!drive(&mut app, Enter, 60));
            let owner = &app.world().resource::<Snapshot>().owner;
            assert_eq!(owner.seq, before + 2 * count);
            assert_eq!(owner.board.civics.notices.len(), count as usize);
        }
        drive(&mut app, ArrowUp, 1);
        assert!(drive(&mut app, Enter, 60));
        let owner = &app.world().resource::<Snapshot>().owner;
        assert_eq!(owner.seq, before + 6);
        assert_eq!(owner.board.civics.notices.len(), 2);
    }
}
