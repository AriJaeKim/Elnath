//! Read-only scene pages and a bounded event log for automated QA.
//!
//! `elnath_sim::inspect` pages simulation entities and receipts. This is the
//! client side: the presented ECS hierarchy, avatar, cloth and weather state.
//! Readers take `&World`, so a snapshot cannot change the journal or replay.
use crate::{RegionJournal, atmosphere, avatar, online, secondary, silk};
use bevy::{
    app::OnAppExitSystems,
    ecs::message::MessageCursor,
    log::{
        BoxedLayer, Level,
        tracing::{self, field},
        tracing_subscriber::{Layer, layer::Context},
    },
    prelude::*,
};
use bevy_vrm1::prelude::{Initialized, SpringRoot, VrmHandle};
use elnath_core::{PositionMm, RegionId};
use elnath_sim::{
    Task, WorldClock,
    inspect::{MAX_PAGE_LIMIT, page},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::File,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const SCHEMA_VERSION: u32 = 1;
const MAX_DEPTH: usize = 32;
const EVENT_CAPACITY: usize = 256;
const NAME_CHARS: usize = 64;
const MESSAGE_CHARS: usize = 160;
const MAX_REPORT_BYTES: usize = 256 * 1024;
const PATH: &str = "<path>";
const SECRET: &str = "<redacted>";

type Error = Box<dyn std::error::Error>;

/// One window over the depth-first node order. Construction clamps the budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Query {
    max_depth: usize,
    page_size: usize,
    cursor: usize,
}

impl Default for Query {
    fn default() -> Self {
        Self::new(MAX_DEPTH, MAX_PAGE_LIMIT, 0)
    }
}

impl Query {
    fn new(max_depth: usize, page_size: usize, cursor: usize) -> Self {
        Self {
            max_depth: max_depth.min(MAX_DEPTH),
            page_size: page_size.clamp(1, MAX_PAGE_LIMIT),
            cursor,
        }
    }

    /// `DEPTH:SIZE:CURSOR`
    pub fn parse(text: &str) -> Option<Self> {
        let [depth, size, cursor] = fields(text)?;
        Some(Self::new(
            depth.parse().ok()?,
            size.parse().ok()?,
            cursor.parse().ok()?,
        ))
    }
}

fn fields(text: &str) -> Option<[&str; 3]> {
    text.split(':').collect::<Vec<_>>().try_into().ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    Simulation,
    Capture,
    Avatar,
    Audio,
    Render,
    Asset,
    App,
}

impl Category {
    fn of(target: &str) -> Self {
        let mut parts = target.split("::");
        match (parts.next().unwrap_or_default(), parts.next()) {
            ("elnath_core" | "elnath_sim" | "elnath_net" | "elnath_worldgen", _)
            | ("elnath_client", Some("live" | "online")) => Self::Simulation,
            ("elnath_client", Some("smoke" | "qa" | "motion_qa" | "holdout" | "introspect")) => {
                Self::Capture
            }
            (
                "elnath_client",
                Some(
                    "avatar" | "customizer" | "expression" | "fitting" | "framing" | "locomotion"
                    | "secondary" | "viseme",
                ),
            )
            | ("bevy_vrm1", _) => Self::Avatar,
            ("elnath_client", Some("sound" | "voice")) | ("bevy_audio", _) => Self::Audio,
            (
                "elnath_client",
                Some("atmosphere" | "facade" | "garden" | "paint" | "scenery" | "silk" | "street"),
            )
            | ("bevy_render" | "bevy_pbr" | "bevy_core_pipeline" | "bevy_grass" | "naga", _) => {
                Self::Render
            }
            ("bevy_asset" | "bevy_gltf" | "bevy_image", _) => Self::Asset,
            (name, _) if name.starts_with("wgpu") => Self::Render,
            _ => Self::App,
        }
    }
}

/// Ordered so a filter can set a floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Severity {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Filter {
    /// `None` accepts every category.
    category: Option<Category>,
    min_severity: Severity,
    cursor: usize,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            category: None,
            min_severity: Severity::Debug,
            cursor: 0,
        }
    }
}

impl Filter {
    /// `CATEGORY:SEVERITY:CURSOR`, where the category may be `all`.
    pub fn parse(text: &str) -> Option<Self> {
        fn name<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
            serde_json::from_value(text.into()).ok()
        }
        let [category, severity, cursor] = fields(text)?;
        Some(Self {
            category: match category {
                "all" => None,
                other => Some(name(other)?),
            },
            min_severity: name(severity)?,
            cursor: cursor.parse().ok()?,
        })
    }

    fn accepts(&self, event: &Event) -> bool {
        event.severity >= self.min_severity && self.category.is_none_or(|c| c == event.category)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Event {
    seq: u64,
    /// The simulation tick at the start of the frame that logged this.
    tick: u64,
    severity: Severity,
    category: Category,
    source: String,
    message: String,
}

#[derive(Clone)]
struct Ring {
    rows: VecDeque<Event>,
    capacity: usize,
    next: u64,
    tick: u64,
}

/// Shared with the tracing layer. Messages are redacted before they are stored.
#[derive(Resource, Clone)]
struct EventLog(Arc<Mutex<Ring>>);

#[derive(Debug, Serialize)]
struct EventPage {
    filter: Filter,
    capacity: usize,
    /// Evicted before this snapshot, across every category.
    dropped: u64,
    total: usize,
    next_cursor: Option<usize>,
    /// Newest first, so a failure is on the first page.
    items: Vec<Event>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new(EVENT_CAPACITY)
    }
}

impl EventLog {
    fn new(capacity: usize) -> Self {
        let capacity = capacity.clamp(1, EVENT_CAPACITY);
        Self(Arc::new(Mutex::new(Ring {
            rows: VecDeque::with_capacity(capacity),
            capacity,
            next: 0,
            tick: 0,
        })))
    }

    fn ring(&self) -> MutexGuard<'_, Ring> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, severity: Severity, target: &str, message: &str) {
        let source = redact(target, NAME_CHARS);
        let message = redact(message, MESSAGE_CHARS);
        let mut ring = self.ring();
        if ring.rows.len() == ring.capacity {
            ring.rows.pop_front();
        }
        let event = Event {
            seq: ring.next,
            tick: ring.tick,
            severity,
            category: Category::of(target),
            source,
            message,
        };
        ring.next += 1;
        ring.rows.push_back(event);
    }
}

impl Ring {
    fn read(&self, filter: Filter, limit: usize) -> EventPage {
        let rows = self.rows.iter().rev().filter(|e| filter.accepts(e));
        let (total, next_cursor, items) = page(rows, filter.cursor, limit);
        EventPage {
            filter,
            capacity: self.capacity,
            dropped: self.next - self.rows.len() as u64,
            total,
            next_cursor,
            items: items.into_iter().cloned().collect(),
        }
    }
}

struct Recorder(EventLog);

/// `LogPlugin::custom_layer`. Absent unless an inspection was requested.
pub(crate) fn recorder(app: &mut App) -> Option<BoxedLayer> {
    let log = app.world().get_resource::<EventLog>()?.clone();
    Some(Box::new(Recorder(log)))
}

#[derive(Default)]
struct Message {
    text: String,
    target: Option<String>,
}

impl field::Visit for Message {
    fn record_debug(&mut self, field: &field::Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;
        let _ = match field.name() {
            "message" => write!(self.text, "{value:?} "),
            // The log crate adds its caller's source path.
            name if name.starts_with("log.") => Ok(()),
            name => write!(self.text, "{name}={value:?} "),
        };
    }

    fn record_str(&mut self, field: &field::Field, value: &str) {
        match field.name() {
            "log.target" => self.target = Some(value.into()),
            "message" => self.record_debug(field, &format_args!("{value}")),
            _ => self.record_debug(field, &value),
        }
    }
}

impl<S: tracing::Subscriber> Layer<S> for Recorder {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        let meta = event.metadata();
        let severity = match *meta.level() {
            Level::ERROR => Severity::Error,
            Level::WARN => Severity::Warn,
            Level::INFO => Severity::Info,
            Level::DEBUG => Severity::Debug,
            Level::TRACE => return,
        };
        let mut message = Message::default();
        event.record(&mut message);
        let target = message.target.as_deref().unwrap_or(meta.target());
        self.0.push(severity, target, message.text.trim_end());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Next {
    Plain,
    /// The name of a credential or host was read. A separator may follow.
    Named,
    /// The next word is a credential or host.
    Hide,
}

/// Drop paths, credentials and addresses, then cap the length. A path can hold
/// spaces, so an unquoted one takes the rest of the message with it.
fn redact(text: &str, max_chars: usize) -> String {
    let clean = text.replace(char::is_control, " ");
    let mut out = String::with_capacity(clean.len());
    let mut rest = clean.as_str();
    let mut next = Next::Plain;
    while let Some(first) = rest.chars().next() {
        if matches!(first, '"' | '`')
            && let Some(end) = rest[1..].find(first)
        {
            let inner = &rest[1..=end];
            out.push(first);
            if next == Next::Hide {
                next = Next::Plain;
                out.push_str(SECRET);
            } else if inner.split(' ').any(is_path) {
                next = Next::Plain;
                out.push_str(PATH);
            } else {
                next = if is_marker(inner) || is_host_name(inner) {
                    Next::Named
                } else {
                    Next::Plain
                };
                out.push_str(&redact(inner, usize::MAX));
            }
            out.push(first);
            rest = &rest[end + 2..];
            continue;
        }
        let skip = first.len_utf8();
        let end = rest[skip..]
            .find(['"', '`'])
            .map_or(rest.len(), |at| at + skip);
        for word in rest[..end].split_inclusive(' ') {
            let bare = word.trim_end();
            if bare.is_empty() {
                out.push_str(word);
                continue;
            }
            if is_path(bare) {
                out.push_str(PATH);
                return out.chars().take(max_chars).collect();
            }
            let host = host_value(bare);
            // A separator after a name, as in `"host":studio` or "host =studio".
            let joined = next == Next::Named
                && bare.starts_with([':', '='])
                && !bare.trim_matches([':', '=']).is_empty();
            if next == Next::Hide
                || joined
                || host.is_some_and(|value| !value.is_empty())
                || is_secret(bare)
            {
                // "Authorization: Bearer x" hides both following words, and
                // `host=Some("x")` or `host=x,token="y"` the quoted value. An
                // address such as "::" can end in a separator of its own.
                let value = bare.rsplit([':', '=']).next().unwrap_or_default();
                let open = bare.ends_with([':', '=', '(', '[', '{']) && !has_ip_or_uuid(bare);
                next = if is_marker(value) || open {
                    Next::Hide
                } else {
                    Next::Plain
                };
                out.push_str(SECRET);
                out.push_str(&word[bare.len()..]);
                continue;
            }
            next = if is_marker(bare) {
                if bare.ends_with([':', '=']) || bare.eq_ignore_ascii_case("bearer") {
                    Next::Hide
                } else {
                    Next::Named
                }
            } else if host.is_some() {
                Next::Hide
            } else if is_host_name(bare) {
                Next::Named
            } else if next == Next::Named && bare.trim_matches([':', '=']).is_empty() {
                Next::Hide
            } else {
                Next::Plain
            };
            out.push_str(word);
        }
        rest = &rest[end..];
    }
    out.chars().take(max_chars).collect()
}

fn is_path(word: &str) -> bool {
    const FILES: [&str; 14] = [
        "bin", "blend", "fbx", "glb", "gltf", "hex", "json", "ogg", "pcm", "png", "save", "vrm",
        "vrma", "wav",
    ];
    let word = word.trim_matches(|c: char| !c.is_alphanumeric() && !"/\\.~".contains(c));
    let extension = word
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    if word.contains('\\') || extension.is_some_and(|e| FILES.contains(&e.as_str())) {
        return true;
    }
    // Keep ratios such as 2/3 and units such as m/s.
    let alphabetic = |s: &str| s.contains(char::is_alphabetic);
    word.contains('/')
        && alphabetic(word)
        && (word.contains(":/")
            || word.starts_with(['/', '.', '~'])
            || word
                .split('/')
                .any(|part| alphabetic(part) && part.chars().count() > 2))
}

fn is_marker(word: &str) -> bool {
    let word = word.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "bearer",
        "authorization",
        "apikey",
        "api_key",
        "api-key",
    ]
    .iter()
    .any(|marker| word.contains(marker))
}

fn is_secret(word: &str) -> bool {
    word.contains('@')
        || has_hostname(word)
        || word
            .split_once(['=', ':'])
            .is_some_and(|(name, value)| is_marker(name) && !value.is_empty())
        || has_ip_or_uuid(word)
        || word.split(|c: char| !c.is_ascii_alphanumeric()).any(|run| {
            (run.len() >= 16 && run.bytes().all(|b| b.is_ascii_hexdigit()))
                || (run.len() >= 24 && run.contains(|c: char| c.is_ascii_digit()))
        })
}

/// Whether `text` ends in the name of a field that holds a host, such as
/// "host", "HOSTNAME", "peer_host" or "serverHost", but not "localhost".
fn is_host_name(text: &str) -> bool {
    let name = text
        .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'))
        .next()
        .unwrap_or_default();
    let lower = name.to_ascii_lowercase();
    ["hostname", "host_name", "host-name", "host"]
        .iter()
        .find_map(|suffix| lower.strip_suffix(suffix))
        .is_some_and(|prefix| {
            let (before, field) = name.split_at(prefix.len());
            before.is_empty()
                || before.ends_with(['_', '-', '.'])
                || (before.ends_with(|c: char| c.is_ascii_lowercase()) && field.starts_with('H'))
        })
}

/// What follows "host=" or "host:" in this word. Any value is private: a host
/// can have any name. "::" separates a Rust path instead.
fn host_value(word: &str) -> Option<&str> {
    word.match_indices([':', '=']).find_map(|(at, _)| {
        let value = &word[at + 1..];
        (is_host_name(&word[..at]) && !value.starts_with(':')).then_some(value)
    })
}

// Cover generated Windows names, personal PC names and local DNS labels
// anywhere. `host_value` hides explicit fields whatever the name looks like.
fn has_hostname(word: &str) -> bool {
    if !word.contains(['-', '.']) {
        return false;
    }
    word.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '.')
        .any(|token| {
            let token = token.trim_end_matches('.').to_ascii_lowercase();
            let host = token.split('.').next().unwrap_or_default();
            host.ends_with("-pc")
                || ["desktop-", "laptop-", "win-"]
                    .iter()
                    .any(|prefix| host.starts_with(prefix))
                || token.ends_with(".local")
                || token.ends_with(".lan")
        })
}

fn has_ip_or_uuid(word: &str) -> bool {
    is_ip_or_uuid(word)
        || word
            .split_once('=')
            .is_some_and(|(_, value)| is_ip_or_uuid(value))
        || word
            .split_once(':')
            .is_some_and(|(_, value)| is_ip_or_uuid(value))
}

fn trim_token(raw: &str) -> &str {
    raw.trim_matches(|c: char| {
        matches!(
            c,
            '(' | ')' | '{' | '}' | '<' | '>' | ',' | ';' | '.' | '!' | '?' | '\''
        )
    })
}

fn is_ip_or_uuid(raw: &str) -> bool {
    let trimmed = trim_token(raw);
    if trimmed.is_empty() {
        return false;
    }
    if is_ipv6_token(trimmed) {
        return true;
    }
    let unbracketed = trimmed.trim_matches(['[', ']']);
    is_ipv4_token(unbracketed) || is_uuid(unbracketed)
}

fn is_ipv4_token(token: &str) -> bool {
    let addr = match token.rsplit_once(':') {
        Some((lhs, port)) if !port.is_empty() && port.parse::<u16>().is_ok() => lhs,
        _ => token,
    };
    addr.parse::<std::net::Ipv4Addr>().is_ok()
}

fn is_ipv6_token(token: &str) -> bool {
    let (body, bracketed) = if let Some(rest) = token.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        let valid_after = after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|port| !port.is_empty() && port.parse::<u16>().is_ok());
        if !valid_after {
            return false;
        }
        (addr, true)
    } else {
        (token, false)
    };
    let addr = match body.split_once('%') {
        Some((lhs, zone)) if !zone.is_empty() => lhs,
        Some(_) => return false,
        None => body,
    };
    if addr.parse::<std::net::Ipv6Addr>().is_err() {
        return false;
    }
    if bracketed || addr == "::" || addr.starts_with("::") || addr.ends_with("::") {
        return true;
    }
    // Avoid false positives on two-segment all-alpha Rust paths like `a::b` or `cafe::beef`.
    let has_digit = addr.bytes().any(|b| b.is_ascii_digit());
    let single_colons: usize = addr.split("::").map(|part| part.matches(':').count()).sum();
    has_digit || single_colons > 0
}

fn is_uuid(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
        return false;
    }
    bytes
        .iter()
        .enumerate()
        .all(|(i, byte)| matches!(i, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

/// Ids are depth-first ordinals over the whole scene, so a node keeps its id
/// at any depth or page size. `scene_hash` tells a reader whether two pages
/// came from the same scene.
#[derive(Clone, Debug, Serialize)]
struct SceneNode {
    id: usize,
    parent: Option<usize>,
    depth: usize,
    name: Option<String>,
    /// Part of a local avatar or overlay. Authored names stay out.
    private: bool,
    components: Vec<&'static str>,
    component_count: usize,
    position_mm: Option<[i32; 3]>,
    descendants: usize,
    /// `max_depth` hides this node's descendants.
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct NodePage {
    query: Query,
    total: usize,
    next_cursor: Option<usize>,
    items: Vec<SceneNode>,
}

impl NodePage {
    fn read(nodes: &[SceneNode], query: Query) -> Self {
        let rows = nodes.iter().filter(|n| n.depth <= query.max_depth);
        let (total, next_cursor, items) = page(rows, query.cursor, query.page_size);
        Self {
            query,
            total,
            next_cursor,
            items: items
                .into_iter()
                .map(|node| SceneNode {
                    truncated: node.depth == query.max_depth && node.descendants > 0,
                    ..node.clone()
                })
                .collect(),
        }
    }
}

fn millimetres(at: Vec3) -> Option<[i32; 3]> {
    at.is_finite()
        .then(|| at.to_array().map(|m| (m * 1000.).round() as i32))
}

// An explicit list keeps component values, asset handles and UI text out of
// the report. `component_count` still shows when an entity carries more.
fn components(e: EntityRef) -> Vec<&'static str> {
    [
        ("animation_player", e.contains::<AnimationPlayer>()),
        ("bundled_avatar", e.contains::<avatar::Shipped>()),
        ("camera", e.contains::<Camera>()),
        (
            "custom_avatar",
            e.contains::<silk::CustomAvatar>() && !e.contains::<avatar::Shipped>(),
        ),
        ("grass", e.contains::<bevy_grass::GrassField>()),
        ("ink_hull", e.contains::<silk::InkHull>()),
        ("lantern", e.contains::<atmosphere::Lantern>()),
        ("mesh", e.contains::<Mesh3d>()),
        ("particle", e.contains::<atmosphere::Particle>()),
        ("player", e.contains::<crate::Player>()),
        ("region_visual", e.contains::<crate::RegionVisual>()),
        ("resident", e.contains::<crate::Resident>()),
        ("secondary_skin", e.contains::<secondary::render::Skin>()),
        ("silk", e.contains::<MeshMaterial3d<silk::Silk>>()),
        ("spring_root", e.contains::<SpringRoot>()),
        ("text", e.contains::<Text>()),
        ("ui", e.contains::<Node>()),
        ("vrm", e.contains::<VrmHandle>()),
        ("waiting", e.contains::<avatar::Waiting>()),
    ]
    .into_iter()
    .filter_map(|(name, present)| present.then_some(name))
    .collect()
}

fn describe(e: EntityRef, parent: Option<&SceneNode>, id: usize) -> SceneNode {
    let private = parent.is_some_and(|p| p.private)
        || e.contains::<VrmHandle>() && !e.contains::<avatar::Shipped>();
    SceneNode {
        id,
        parent: parent.map(|p| p.id),
        depth: parent.map_or(0, |p| p.depth + 1),
        name: e
            .get::<Name>()
            .filter(|_| !private)
            .map(|name| redact(name, NAME_CHARS)),
        private,
        components: components(e),
        component_count: e.archetype().component_count(),
        position_mm: e
            .get::<GlobalTransform>()
            .and_then(|at| millimetres(at.translation())),
        descendants: 0,
        truncated: false,
    }
}

/// Every transform or UI tree, depth first. Roots have no authored order, so
/// they sort by content. Children keep their hierarchy order.
fn scene(world: &World) -> Vec<SceneNode> {
    let mut roots: Vec<_> = world
        .iter_entities()
        .filter(|e| {
            !e.contains::<ChildOf>()
                && (e.contains::<Transform>() || e.contains::<Node>() || e.contains::<Children>())
        })
        .collect();
    roots.sort_by_cached_key(|e| {
        let node = describe(*e, None, 0);
        (
            node.name,
            node.components,
            node.position_mm,
            node.component_count,
            e.get::<Children>().map_or(0, |c| c.len()),
            e.id().to_bits(),
        )
    });
    let mut stack: Vec<_> = roots.into_iter().rev().map(|e| (e, None)).collect();
    let mut nodes: Vec<SceneNode> = Vec::new();
    while let Some((entity, parent)) = stack.pop() {
        let id = nodes.len();
        nodes.push(describe(entity, parent.map(|p: usize| &nodes[p]), id));
        if let Some(children) = entity.get::<Children>() {
            stack.extend(
                children
                    .iter()
                    .rev()
                    .filter_map(|child| Some((world.get_entity(child).ok()?, Some(id)))),
            );
        }
    }
    for id in (0..nodes.len()).rev() {
        if let Some(parent) = nodes[id].parent {
            nodes[parent].descendants += nodes[id].descendants + 1;
        }
    }
    nodes
}

/// Authoritative values only. No render or wall time reaches this block.
#[derive(Serialize)]
struct Simulation {
    mode: &'static str,
    region: RegionId,
    tick: u64,
    clock: WorldClock,
    player_position: PositionMm,
    inventory_count: usize,
    task: Option<(Task, u16)>,
    /// Solo only. The same digest as `qa_report.json`.
    replay_digest: Option<String>,
    atlas_digest: Option<String>,
}

impl Simulation {
    fn read(world: &World) -> Result<Self, Error> {
        if let Some(journal) = world.get_resource::<RegionJournal>() {
            let sim = journal.sim();
            return Ok(Self {
                mode: "solo",
                region: journal.region(),
                tick: sim.tick(),
                clock: sim.clock(),
                player_position: sim.actor(0).ok_or("Missing actor")?,
                inventory_count: sim.inventory(0).map_or(0, |i| i.items().len()),
                task: sim.task(0),
                replay_digest: Some(sim.digest()?),
                atlas_digest: Some(journal.as_ref().digest()?),
            });
        }
        let s = world
            .get_resource::<online::Snapshot>()
            .ok_or("No solo journal or server snapshot")?;
        Ok(Self {
            mode: "online",
            region: s.region,
            tick: s.tick,
            clock: s.clock(),
            player_position: s.me,
            inventory_count: s.owner.inventory.items().len(),
            task: s.owner.task,
            replay_digest: None,
            atlas_digest: None,
        })
    }
}

#[derive(Default, Serialize)]
struct Avatar {
    /// `bundled`, `custom` or `fallback`. A local file is never named.
    source: &'static str,
    initialized: bool,
    height_scale: Option<f32>,
    position_mm: Option<[i32; 3]>,
    render_style: Option<&'static str>,
    /// Rigs in the whole scene still loading.
    waiting_rigs: usize,
}

#[derive(Default, Serialize)]
struct Cloth {
    secondary: Option<secondary::Mode>,
    skins: usize,
    healthy_skins: usize,
    /// Solver counters for each garment layer.
    garments: Vec<serde_json::Value>,
}

#[derive(Serialize)]
struct Weather {
    /// The sky on screen. A QA light stage can differ from the world clock.
    presented: Option<WorldClock>,
    wind_preset: Option<atmosphere::WindPreset>,
    wind_mm_s: Option<[i32; 3]>,
}

#[derive(Serialize)]
struct Presentation {
    avatar: Avatar,
    cloth: Cloth,
    weather: Weather,
}

impl Presentation {
    fn read(world: &World) -> Result<Self, Error> {
        let mut avatar = Avatar {
            source: "fallback",
            render_style: world
                .get_resource::<silk::RenderStyleMode>()
                .map(|style| style.name()),
            ..default()
        };
        let mut cloth = Cloth {
            secondary: world.get_resource::<secondary::Mode>().copied(),
            ..default()
        };
        for e in world.iter_entities() {
            avatar.waiting_rigs += usize::from(e.contains::<avatar::Waiting>());
            if e.contains::<crate::Player>() {
                avatar.position_mm = e
                    .get::<Transform>()
                    .and_then(|t| millimetres(t.translation));
            }
            if e.contains::<avatar::PlayerRig>() {
                avatar.source = if e.contains::<avatar::Shipped>() {
                    "bundled"
                } else {
                    "custom"
                };
                avatar.initialized = e.contains::<Initialized>();
                avatar.height_scale = e
                    .get::<crate::fitting::Fitted>()
                    .map(|fit| fit.0.body.height);
            }
            if let Some(skin) = e.get::<secondary::render::Skin>() {
                cloth.skins += 1;
                cloth.healthy_skins += usize::from(skin.healthy);
                if let Some(stats) = skin.cloth()
                    && cloth.garments.len() < MAX_PAGE_LIMIT
                {
                    cloth.garments.push(serde_json::to_value(stats)?);
                }
            }
        }
        Ok(Self {
            avatar,
            cloth,
            weather: Weather {
                presented: world.get_resource::<atmosphere::Sky>().map(|sky| sky.0),
                wind_preset: world.get_resource::<atmosphere::WindPreset>().copied(),
                wind_mm_s: world
                    .get_resource::<atmosphere::EnvironmentWind>()
                    .and_then(|wind| millimetres(wind.velocity)),
            },
        })
    }
}

/// The cloth block, for fixtures that own a skin.
#[cfg(test)]
pub(crate) fn cloth_block(world: &World) -> Result<serde_json::Value, Error> {
    Ok(serde_json::to_value(Presentation::read(world)?.cloth)?)
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    /// Capture exit status (`success` or `error`), or `live` while playing.
    outcome: &'static str,
    /// BLAKE3 of `simulation`. Equal inputs give an equal hash on every run.
    state_hash: String,
    /// BLAKE3 of `presentation` and every node, whatever page was requested.
    scene_hash: String,
    simulation: Simulation,
    presentation: Presentation,
    component_totals: BTreeMap<&'static str, usize>,
    nodes: NodePage,
    events: EventPage,
}

/// Only the two windows in `report` advance. Neither the ECS nor the tracing
/// ring is consulted again, even when the simulation advances between reads.
struct Snapshot {
    report: Report,
    nodes: Vec<SceneNode>,
    events: Ring,
}

impl Snapshot {
    fn read(
        world: &World,
        query: Query,
        filter: Filter,
        outcome: &'static str,
    ) -> Result<Self, Error> {
        let simulation = Simulation::read(world)?;
        let presentation = Presentation::read(world)?;
        let nodes = scene(world);
        let mut component_totals = BTreeMap::new();
        for name in nodes.iter().flat_map(|n| &n.components) {
            *component_totals.entry(*name).or_default() += 1;
        }
        let events = world.resource::<EventLog>().ring().clone();
        let report = Report {
            schema_version: SCHEMA_VERSION,
            outcome,
            state_hash: elnath_core::digest(&simulation)?,
            scene_hash: elnath_core::digest(&(&presentation, &nodes))?,
            simulation,
            presentation,
            component_totals,
            nodes: NodePage::read(&nodes, query),
            events: events.read(filter, query.page_size),
        };
        Ok(Self {
            report,
            nodes,
            events,
        })
    }

    fn has_more(&self) -> bool {
        self.report.nodes.next_cursor.is_some() || self.report.events.next_cursor.is_some()
    }

    fn advance(&mut self) {
        let Report { nodes, events, .. } = &mut self.report;
        if let Some(cursor) = nodes.next_cursor {
            nodes.query.cursor = cursor;
            *nodes = NodePage::read(&self.nodes, nodes.query);
        } else {
            nodes.query.cursor = nodes.total;
            nodes.items.clear();
        }
        if let Some(cursor) = events.next_cursor {
            events.filter.cursor = cursor;
            *events = self.events.read(events.filter, nodes.query.page_size);
        } else {
            events.filter.cursor = events.total;
            events.items.clear();
        }
    }
}

impl Report {
    fn write(&self, path: &Path) -> Result<(), Error> {
        let json = serde_json::to_vec_pretty(self)?;
        if json.len() > MAX_REPORT_BYTES {
            return Err("Inspection exceeds its size limit".into());
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = File::create_new(path)?;
        file.write_all(&json)?;
        file.sync_all()?;
        Ok(())
    }
}

#[derive(Resource)]
struct Request {
    path: PathBuf,
    query: Query,
    filter: Filter,
}

/// Refuse an existing file before the renderer starts. Exclusive creation in
/// `Report::write` covers a file that arrives later.
pub(crate) fn check_output(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

/// Call before `LogPlugin` so its layer finds the event log.
pub(crate) fn register(app: &mut App, path: PathBuf, query: Query, filter: Filter) {
    app.init_resource::<EventLog>()
        .insert_resource(Request {
            path,
            query,
            filter,
        })
        .add_systems(First, stamp)
        .add_systems(
            Last,
            export
                .in_set(OnAppExitSystems)
                .run_if(resource_exists::<Request>),
        );
}

fn stamp(
    log: Res<EventLog>,
    journal: Option<Res<RegionJournal>>,
    snapshot: Option<Res<online::Snapshot>>,
) {
    if let Some(tick) = journal.map(|j| j.sim().tick()).or(snapshot.map(|s| s.tick)) {
        log.ring().tick = tick;
    }
}

#[derive(Resource)]
struct Live {
    listener: TcpListener,
    query: Query,
    filter: Filter,
}

/// Only a port is configurable. Dropping the app closes the listener and any
/// in-flight connection. File capture and live inspection share one log.
pub(crate) fn register_live(
    app: &mut App,
    port: Option<u16>,
    query: Query,
    filter: Filter,
) -> io::Result<()> {
    let Some(port) = port else { return Ok(()) };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    println!("Live Argus listening on {}", listener.local_addr()?);
    if !app.world().contains_resource::<EventLog>() {
        app.init_resource::<EventLog>().add_systems(First, stamp);
    }
    app.insert_resource(Live {
        listener,
        query,
        filter,
    })
    .add_systems(Last, serve_live);
    Ok(())
}

const NEXT: &[u8; 5] = b"NEXT\n";
/// For one whole `NEXT`, counted from the connection or the previous page.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// For reading one whole page.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
/// For all pages of one snapshot.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(120);

#[derive(Serialize)]
struct LivePage<'a> {
    snapshot_id: u64,
    page_index: usize,
    next_page: Option<usize>,
    #[serde(flatten)]
    report: &'a Report,
}

impl LivePage<'_> {
    fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut line = serde_json::to_vec(self)?;
        line.push(b'\n');
        if line.len() > MAX_REPORT_BYTES {
            return Err("Inspection exceeds its size limit".into());
        }
        Ok(line)
    }
}

/// One reader, one frozen snapshot and at most one pending response. Never
/// wait for socket I/O on the game thread. Progress does not extend a deadline,
/// so a reader that trickles bytes cannot keep the only slot.
struct Reader {
    stream: TcpStream,
    accepted: Instant,
    /// When it began to wait for a command or to send a response.
    phase: Instant,
    received: usize,
    snapshot: Option<Snapshot>,
    page_index: usize,
    response: Vec<u8>,
    sent: usize,
}

impl Reader {
    fn accept(listener: &TcpListener, now: Instant) -> io::Result<Self> {
        let (stream, _) = listener.accept()?;
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            accepted: now,
            phase: now,
            received: 0,
            snapshot: None,
            page_index: 0,
            response: Vec::new(),
            sent: 0,
        })
    }

    fn expired(&self, now: Instant) -> bool {
        let limit = if self.response.is_empty() {
            COMMAND_TIMEOUT
        } else {
            RESPONSE_TIMEOUT
        };
        now.duration_since(self.phase) >= limit
            || now.duration_since(self.accepted) >= CONNECTION_LIFETIME
    }

    fn poll(&mut self, world: &World, live: &Live, id: u64, now: Instant) -> Result<bool, Error> {
        if self.expired(now) {
            return Ok(false);
        }
        if self.response.is_empty() {
            let mut buf = [0; NEXT.len()];
            let expected = &NEXT[self.received..];
            let count = match self.stream.read(&mut buf[..expected.len()]) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                result => result?,
            };
            if count == 0 || buf[..count] != expected[..count] {
                return Ok(false);
            }
            self.received += count;
            if self.received < NEXT.len() {
                return Ok(true);
            }
            self.received = 0;
            let snapshot = match &mut self.snapshot {
                Some(snapshot) => {
                    snapshot.advance();
                    snapshot
                }
                None => {
                    self.snapshot
                        .insert(Snapshot::read(world, live.query, live.filter, "live")?)
                }
            };
            self.response = LivePage {
                snapshot_id: id,
                page_index: self.page_index,
                next_page: snapshot.has_more().then_some(self.page_index + 1),
                report: &snapshot.report,
            }
            .encode()?;
            self.sent = 0;
            self.phase = now;
        }
        match self.stream.write(&self.response[self.sent..]) {
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
            Ok(0) => return Ok(false),
            result => self.sent += result?,
        }
        if self.sent < self.response.len() {
            return Ok(true);
        }
        self.response.clear();
        self.phase = now;
        self.page_index += 1;
        Ok(self.snapshot.as_ref().is_some_and(Snapshot::has_more))
    }
}

fn serve_live(world: &World, mut reader: Local<Option<Reader>>, mut id: Local<u64>) {
    serve(world, &mut reader, &mut id, Instant::now());
}

fn serve(world: &World, reader: &mut Option<Reader>, id: &mut u64, now: Instant) {
    let live = world.resource::<Live>();
    if reader.is_none() {
        let Ok(new) = Reader::accept(&live.listener, now) else {
            return;
        };
        *reader = Some(new);
        *id += 1;
    }
    // Malformed requests, unavailable state and encoding failures close this
    // connection without echoing input, sending partial JSON or exiting play.
    if let Some(active) = reader.as_mut()
        && !active.poll(world, live, *id, now).unwrap_or(false)
    {
        *reader = None;
    }
}

// Every capture mode ends by requesting an exit, including on failure. Waiting
// for that request keeps this out of the capture systems and their reports.
fn export(world: &mut World) {
    let Some(messages) = world.get_resource::<Messages<AppExit>>() else {
        return;
    };
    let mut cursor = MessageCursor::default();
    let mut exits = cursor.read(messages).peekable();
    if exits.peek().is_none() {
        return;
    }
    let outcome = if exits.any(AppExit::is_error) {
        "error"
    } else {
        "success"
    };
    let Some(request) = world.remove_resource::<Request>() else {
        return;
    };
    match Snapshot::read(world, request.query, request.filter, outcome)
        .and_then(|snapshot| snapshot.report.write(&request.path))
    {
        Ok(()) => println!("Inspected {}", request.path.display()),
        Err(err) => {
            eprintln!("Inspection failed at {}: {err}", request.path.display());
            world.write_message(AppExit::error());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::tests::{assert_replay, client, frame, hold};

    // Two rigs with the same shape. The second is a local file.
    fn tree() -> World {
        let mut world = World::new();
        for (name, bundled) in [("Traveler", true), ("Guest", false)] {
            let root = world.spawn((Name::new(name), Transform::default())).id();
            let rig = world
                .spawn((ChildOf(root), Name::new("Rig"), VrmHandle(default())))
                .id();
            if bundled {
                world.entity_mut(rig).insert(avatar::Shipped);
            }
            let mut parent = rig;
            for bone in 0..40 {
                parent = world
                    .spawn((ChildOf(parent), Name::new(format!("bone {bone}"))))
                    .id();
            }
        }
        for x in 0..63 {
            world.spawn(Transform::from_xyz(x as f32, 0., 0.));
        }
        world.spawn(Name::new("not part of the scene"));
        world
    }

    #[test]
    fn pages_cover_every_node_once_in_parent_first_order() {
        let nodes = scene(&tree());
        assert_eq!(nodes.len(), 2 * 42 + 63);
        for (max_depth, expected) in [(MAX_DEPTH, 2 * 33 + 63), (1, 2 * 2 + 63), (0, 65)] {
            for page_size in [1, 7, 64, MAX_PAGE_LIMIT] {
                let mut ids = Vec::new();
                let mut cursor = Some(0);
                while let Some(at) = cursor {
                    let page = NodePage::read(&nodes, Query::new(max_depth, page_size, at));
                    assert_eq!(page.total, expected);
                    assert!(!page.items.is_empty() && page.items.len() <= page_size);
                    ids.extend(page.items.iter().map(|n| n.id));
                    cursor = page.next_cursor;
                }
                let all: Vec<_> = nodes
                    .iter()
                    .filter(|n| n.depth <= max_depth)
                    .map(|n| n.id)
                    .collect();
                assert_eq!(ids, all, "depth {max_depth}, page {page_size}");
            }
        }
        assert!(nodes.iter().all(|n| n.parent.is_none_or(|p| p < n.id)));
        let past = NodePage::read(&nodes, Query::new(MAX_DEPTH, 10, usize::MAX));
        assert!(past.items.is_empty() && past.next_cursor.is_none());
    }

    #[test]
    fn depth_and_page_budgets_clamp_and_mark_hidden_descendants() {
        let all = Query::new(usize::MAX, usize::MAX, 3);
        assert_eq!(all, Query::new(MAX_DEPTH, MAX_PAGE_LIMIT, 3));
        assert_eq!(Query::new(0, 0, 0).page_size, 1);
        assert_eq!(Query::parse("4:25:50"), Some(Query::new(4, 25, 50)));
        for bad in ["", "4", "4:25", "4:25:50:1", "-1:2:3", "a:b:c"] {
            assert_eq!(Query::parse(bad), None, "{bad}");
        }
        let nodes = scene(&tree());
        assert_eq!(nodes.iter().map(|n| n.depth).max(), Some(41));
        for depth in [0, 1, MAX_DEPTH, usize::MAX] {
            let limit = depth.min(MAX_DEPTH);
            let page = NodePage::read(&nodes, Query::new(depth, MAX_PAGE_LIMIT, 0));
            for node in &page.items {
                assert!(node.depth <= limit);
                assert_eq!(node.truncated, node.depth == limit && node.descendants > 0);
            }
            assert!(page.items.iter().any(|n| n.truncated));
        }
    }

    #[test]
    fn local_avatar_names_never_reach_a_node() {
        let nodes = scene(&tree());
        let named = |name: &str| {
            nodes
                .iter()
                .filter(|n| n.name.as_deref() == Some(name))
                .count()
        };
        assert_eq!((named("Guest"), named("Rig"), named("bone 39")), (1, 1, 1));
        let private: Vec<_> = nodes.iter().filter(|n| n.private).collect();
        assert_eq!(private.len(), 41);
        assert!(private.iter().all(|n| n.name.is_none()));
    }

    #[test]
    fn event_ring_evicts_the_oldest_and_filters_before_paging() {
        let log = EventLog::new(4);
        for (severity, target) in [
            (Severity::Error, "elnath_client::silk"),
            (Severity::Info, "elnath_client::live"),
            (Severity::Warn, "wgpu_core::device"),
            (Severity::Info, "bevy_render::renderer"),
            (Severity::Error, "elnath_client::smoke"),
            (Severity::Error, "naga::front"),
        ] {
            log.push(severity, target, target);
        }
        let seqs = |page: &EventPage| page.items.iter().map(|e| e.seq).collect::<Vec<_>>();
        let all = log.ring().read(Filter::default(), MAX_PAGE_LIMIT);
        assert_eq!((all.capacity, all.dropped, all.total), (4, 2, 4));
        assert_eq!(seqs(&all), [5, 4, 3, 2]);
        let filter = |text| Filter::parse(text).unwrap();
        let render = log.ring().read(filter("render:debug:0"), 2);
        assert_eq!((render.total, render.next_cursor), (3, Some(2)));
        assert_eq!(seqs(&render), [5, 3]);
        let rest = log.ring().read(filter("render:debug:2"), 2);
        assert_eq!((seqs(&rest), rest.next_cursor), (vec![2], None));
        assert_eq!(seqs(&log.ring().read(filter("render:warn:0"), 9)), [5, 2]);
        assert_eq!(seqs(&log.ring().read(filter("all:error:0"), 9)), [5, 4]);
        assert_eq!(log.ring().read(filter("audio:debug:0"), 9).total, 0);
        for bad in [
            "render",
            "all:loud:0",
            "sky:info:0",
            "all:info:x",
            "all:info",
        ] {
            assert_eq!(Filter::parse(bad), None, "{bad}");
        }
        let full = EventLog::new(usize::MAX);
        for _ in 0..EVENT_CAPACITY + 10 {
            full.push(Severity::Info, "app", "x");
        }
        assert_eq!(full.ring().rows.len(), EVENT_CAPACITY);
        assert_eq!(full.ring().read(Filter::default(), 1).dropped, 10);
    }

    #[test]
    fn redaction_hides_paths_and_credentials_but_keeps_measurements() {
        let hex = "0123456789abcdef".repeat(4);
        for (text, expected) in [
            (r"Verified C:\Users\Some One\my hero.vrm", "Verified <path>"),
            ("Loaded C:/Users/x/a.png fine", "Loaded <path>"),
            ("Read /home/x y/z", "Read <path>"),
            (r#"Open "C:\Some One\a" failed"#, r#"Open "<path>" failed"#),
            ("Asset local://hero", "Asset <path>"),
            (r"Share \\host\dir", "Share <path>"),
            ("Missing hero.VRM: gone", "Missing <path>"),
            ("Opened avatars/hero", "Opened <path>"),
            ("(path=~/x)", "<path>"),
            ("token: abc next", "token: <redacted> next"),
            ("token = abc next", "token = <redacted> next"),
            ("seat token=abc next", "seat <redacted> next"),
            (r#"{"token":"abc"}"#, r#"{"token":"<redacted>"}"#),
            (
                "Authorization: Bearer abc",
                "Authorization: <redacted> <redacted>",
            ),
            ("Authorization:Bearer abc", "<redacted> <redacted>"),
            ("mail a@example.com", "mail <redacted>"),
            (
                "Player VRMs 2/3 at 0.4 m/s, face / hair",
                "Player VRMs 2/3 at 0.4 m/s, face / hair",
            ),
            (
                "elnath_client::secondary::render",
                "elnath_client::secondary::render",
            ),
            ("静 \"夜\" é\n", "静 \"夜\" é "),
            ("lone \" quote", "lone \" quote"),
            ("", ""),
        ] {
            assert_eq!(redact(text, MESSAGE_CHARS), expected, "{text}");
        }
        assert_eq!(redact(&format!("id {hex}."), 99), "id <redacted>");
        assert_eq!(redact(&"é".repeat(500), MESSAGE_CHARS).chars().count(), 160);
        // A cap applied first would have left part of the credential.
        let late = format!("{} {hex}", "x".repeat(150));
        assert!(!redact(&late, MESSAGE_CHARS).contains("0123"));
    }

    #[test]
    fn redaction_hides_ipv4_ipv6_and_uuids_without_false_positives() {
        for (text, expected) in [
            // IPv4 addresses (bare, with port, key=value, key:value, punctuated)
            ("Connected 192.168.1.42 ok", "Connected <redacted> ok"),
            ("peer 10.0.0.1 joined", "peer <redacted> joined"),
            ("socket 127.0.0.1:7777 ready", "socket <redacted> ready"),
            ("peer=192.168.1.42:4000 ok", "<redacted> ok"),
            ("remote:10.0.0.1 done", "<redacted> done"),
            ("from (192.168.1.42), next", "from <redacted> next"),
            (r#"addr "192.168.1.42" ok"#, r#"addr "<redacted>" ok"#),
            // IPv6 addresses (compressed, link-local, full, bracketed+port, zone ID, IPv4-mapped)
            ("peer 2001:db8::1 ok", "peer <redacted> ok"),
            (
                "link fe80::1ff:fe23:4567:890a ready",
                "link <redacted> ready",
            ),
            ("loopback ::1 ready", "loopback <redacted> ready"),
            ("unspecified :: ready", "unspecified <redacted> ready"),
            ("short ::ABCD ready", "short <redacted> ready"),
            ("prefix FEAB:: ready", "prefix <redacted> ready"),
            ("peer=:: next", "<redacted> next"),
            ("ip:::ABCD next", "<redacted> next"),
            ("bind:FEAB:: next", "<redacted> next"),
            ("sock [2001:db8::1]:7777 ok", "sock <redacted> ok"),
            ("sock [::]:4000 ok", "sock <redacted> ok"),
            ("iface fe80::1%eth0 ok", "iface <redacted> ok"),
            (
                "full 2001:0db8:85a3:0000:0000:8a2e:0370:7334 ok",
                "full <redacted> ok",
            ),
            ("mapped ::ffff:192.0.2.128 ok", "mapped <redacted> ok"),
            ("addr=2001:db8::1 ok", "<redacted> ok"),
            ("ip:fe80::1ff:fe23:4567:890a ok", "<redacted> ok"),
            // UUIDs (canonical 8-4-4-4-12 hex, lower/upper, key=value, punctuated)
            (
                "id 550e8400-e29b-41d4-a716-446655440000 ok",
                "id <redacted> ok",
            ),
            (
                "id 550E8400-E29B-41D4-A716-446655440000 ok",
                "id <redacted> ok",
            ),
            (
                "session=550e8400-e29b-41d4-a716-446655440000 ok",
                "<redacted> ok",
            ),
            ("req:(550e8400-e29b-41d4-a716-446655440000).", "<redacted>"),
            // Non-secret strings must NOT be falsely redacted
            ("version 0.2.1 ready", "version 0.2.1 ready"),
            ("release v1.20.4 ok", "release v1.20.4 ok"),
            ("clock 08:00 sunrise", "clock 08:00 sunrise"),
            ("time 08:00:00 utc", "time 08:00:00 utc"),
            ("iso 2026-12-25T08:00:00Z ok", "iso 2026-12-25T08:00:00Z ok"),
            ("region-0-0 npc-42 actor_0", "region-0-0 npc-42 actor_0"),
            (
                "quest-1234-5678 item-pot-001",
                "quest-1234-5678 item-pot-001",
            ),
            (
                "invalid 999.1.2.3 and 1.2.3.4.5",
                "invalid 999.1.2.3 and 1.2.3.4.5",
            ),
            (
                "non-uuid 550e8400-e29b-41d4-a716-44665544000g ok",
                "non-uuid 550e8400-e29b-41d4-a716-44665544000g ok",
            ),
            (
                "paths std::io foo::bar a::b cafe::beef ok",
                "paths std::io foo::bar a::b cafe::beef ok",
            ),
            (
                "elnath_client::secondary::render",
                "elnath_client::secondary::render",
            ),
        ] {
            assert_eq!(redact(text, MESSAGE_CHARS), expected, "{text}");
        }
    }

    #[test]
    fn redaction_hides_every_explicit_host_field_whatever_the_name() {
        for (text, expected) in [
            ("Joined host=studio ok", "Joined <redacted> ok"),
            ("Joined hostname=kitchen", "Joined <redacted>"),
            ("host:studio:4000 ok", "<redacted> ok"),
            ("Host: studio ok", "Host: <redacted> ok"),
            ("HOSTNAME = studio ok", "HOSTNAME = <redacted> ok"),
            ("no such host: studio.", "no such host: <redacted>"),
            ("host=:: port=1", "<redacted> port=1"),
            ("host =studio ok", "host <redacted> ok"),
            ("(host=studio, port=4000)", "<redacted> port=4000)"),
            ("Peer{host=studio} ok", "<redacted> ok"),
            (
                "peer_host=a remoteHost=b host_name=c",
                "<redacted> <redacted> <redacted>",
            ),
            (r#"host="living room" ok"#, r#"host="<redacted>" ok"#),
            (r#"host: "studio" ok"#, r#"host: "<redacted>" ok"#),
            (r#"host=Some("studio") ok"#, r#"<redacted>"<redacted>") ok"#),
            (r#"host=a,token="b" ok"#, r#"<redacted>"<redacted>" ok"#),
            (r#"{"host":"studio"}"#, r#"{"host":"<redacted>"}"#),
            (r#"{"hostname": "studio"}"#, r#"{"hostname": "<redacted>"}"#),
            (r#"{"host":studio}"#, r#"{"host"<redacted>"#),
            (r#"sent "host=studio" ok"#, r#"sent "<redacted>" ok"#),
            // No host is named here.
            ("host ready in 4 ms", "host ready in 4 ms"),
            ("cpal::host::wasapi ok", "cpal::host::wasapi ok"),
            ("localhost:4000 ready", "localhost:4000 ready"),
            ("ghost=3 hosts=2", "ghost=3 hosts=2"),
        ] {
            assert_eq!(redact(text, MESSAGE_CHARS), expected, "{text}");
        }
    }

    #[test]
    fn the_tracing_layer_records_redacted_events() {
        use bevy::log::tracing_subscriber::{prelude::*, registry};
        let mut app = App::new();
        assert!(recorder(&mut app).is_none());
        let log = EventLog::default();
        app.insert_resource(log.clone());
        let subscriber = registry().with(recorder(&mut app).unwrap());
        tracing::subscriber::with_default(subscriber, || {
            log.ring().tick = 7;
            error!(rigs = 2, file = r"C:\Users\x\hero.vrm", "Missing");
            info!("Style {:?}", silk::RenderStyleMode::Zzz);
            tracing::trace!("dropped");
        });
        let page = log.ring().read(Filter::default(), MAX_PAGE_LIMIT);
        let [style, missing] = &page.items[..] else {
            panic!("{page:?}")
        };
        assert_eq!(style.message, "Style Zzz");
        assert_eq!((missing.severity, missing.tick), (Severity::Error, 7));
        assert_eq!(missing.category, Category::Capture);
        for expected in ["Missing", "rigs=2", "file=\"<path>\""] {
            assert!(missing.message.contains(expected), "{}", missing.message);
        }
        assert!(!missing.message.contains("Users"));
    }

    fn report(app: &App, query: Query) -> Report {
        Snapshot::read(app.world(), query, Filter::default(), "success")
            .unwrap()
            .report
    }

    fn played(inspected: bool) -> App {
        let mut app = client();
        app.init_resource::<EventLog>();
        for _ in 0..3 {
            hold(&mut app, KeyCode::KeyF, 1);
            hold(&mut app, KeyCode::KeyW, 1);
            if inspected {
                report(&app, Query::default());
            }
        }
        app
    }

    #[test]
    fn identical_runs_share_hashes_and_inspection_leaves_replay_unchanged() {
        let (observed, plain) = (played(true), played(false));
        let digest = |app: &App| {
            let journal = app.world().resource::<RegionJournal>();
            (journal.sim().tick(), journal.as_ref().digest().unwrap())
        };
        assert_eq!(digest(&observed), digest(&plain));
        assert_replay(&observed);
        let full = report(&observed, Query::default());
        let other = report(&plain, Query::new(0, 1, 5));
        assert!(full.simulation.tick > 0);
        assert_eq!(digest(&observed), digest(&plain));
        // The hashes ignore the requested window.
        assert_eq!(full.state_hash, other.state_hash);
        assert_eq!(full.scene_hash, other.scene_hash);
        assert_eq!(
            full.simulation.atlas_digest.as_deref(),
            Some(digest(&plain).1.as_str())
        );
        assert_eq!(full.component_totals["player"], 1);
        assert!(full.component_totals["resident"] > 0);
        assert_eq!(full.presentation.avatar.source, "fallback");
        assert!(full.presentation.weather.presented.is_some());

        let mut moved = plain;
        hold(&mut moved, KeyCode::KeyW, 1);
        let moved = report(&moved, Query::default());
        assert_ne!(full.state_hash, moved.state_hash);
        assert_ne!(full.scene_hash, moved.scene_hash);
    }

    #[test]
    fn live_is_opt_in_and_only_a_port_can_be_configured() {
        let parse =
            |args: &[&str]| crate::Options::parse(args.iter().map(std::ffi::OsString::from));
        let mut app = App::new();
        let off = parse(&[]).unwrap();
        assert!(off.inspect_live.is_none());
        register_live(
            &mut app,
            off.inspect_live,
            Query::default(),
            Filter::default(),
        )
        .unwrap();
        assert!(!app.world().contains_resource::<Live>());
        assert!(recorder(&mut app).is_none());
        for invalid in [
            "--inspect-live",
            "--inspect-live 65536",
            "--inspect-live 192.0.2.1:1234",
            "--inspect-live 1 --inspect-live 2",
        ] {
            assert!(parse(&invalid.split_whitespace().collect::<Vec<_>>()).is_none());
        }
        let on = parse(&[
            "--inspect-live",
            "0",
            "--inspect-page",
            "4:7:0",
            "--inspect-events",
            "render:warn:0",
        ])
        .unwrap();
        register_live(
            &mut app,
            on.inspect_live,
            on.inspect_page.unwrap(),
            on.inspect_events.unwrap(),
        )
        .unwrap();
        let live = app.world().resource::<Live>();
        let addr = live.listener.local_addr().unwrap();
        assert_eq!(addr.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(addr.port(), 0);
        assert_eq!(live.query, Query::new(4, 7, 0));
        assert_eq!(live.filter, Filter::parse("render:warn:0").unwrap());
        assert!(recorder(&mut app).is_some());
    }

    // Drive Last on this thread, including partial reads/writes, without a
    // renderer, sleeps or assumptions about TCP packet boundaries.
    fn next_page(app: &mut App, stream: &mut TcpStream) -> serde_json::Value {
        stream.write_all(NEXT).unwrap();
        read_page(app, stream)
    }

    fn read_page(app: &mut App, stream: &mut TcpStream) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut line = Vec::new();
        let mut buf = [0; 4096];
        while !line.ends_with(b"\n") {
            assert!(Instant::now() < deadline, "no complete response");
            frame(app, 0);
            match stream.read(&mut buf) {
                Ok(0) => panic!("unexpected EOF"),
                Ok(n) => line.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => panic!("{e}"),
            }
            assert!(line.len() <= MAX_REPORT_BYTES);
        }
        serde_json::from_slice(&line).unwrap()
    }

    #[test]
    fn loopback_pages_freeze_nodes_logs_and_replay_until_reconnect() {
        let mut app = client();
        register_live(&mut app, Some(0), Query::new(32, 10, 0), Filter::default()).unwrap();
        let addr = app
            .world()
            .resource::<Live>()
            .listener
            .local_addr()
            .unwrap();
        let connect = || {
            let stream = TcpStream::connect(addr).unwrap();
            stream.set_nonblocking(true).unwrap();
            stream
        };
        let host = ["DESKTOP", "ABC1234"].join("-");
        let log = app.world().resource::<EventLog>().clone();
        for i in 0..23 {
            app.world_mut()
                .spawn((Transform::default(), Name::new(format!("{host} {i}"))));
            log.push(Severity::Warn, &host, "asset /private/some file.vrm");
        }
        let digest = |app: &App| {
            app.world()
                .resource::<RegionJournal>()
                .sim()
                .digest()
                .unwrap()
        };
        let before = digest(&app);
        let mut stream = connect();
        // A fragmented request cannot take a snapshot before the full command.
        stream.write_all(b"NE").unwrap();
        frame(&mut app, 0);
        log.push(Severity::Info, "qa.local", "last before read");
        stream.write_all(b"XT\n").unwrap();
        let mut ids = Vec::new();
        let mut seqs = Vec::new();
        let baseline = read_page(&mut app, &mut stream);
        assert_eq!(baseline["simulation"]["replay_digest"], before);
        assert_eq!(digest(&app), before);
        assert_eq!(
            baseline["events"]["items"][0]["message"],
            "last before read"
        );
        assert_eq!(baseline["events"]["items"][1]["message"], "asset <path>");
        assert_eq!(baseline["events"]["items"][1]["source"], SECRET);
        hold(&mut app, KeyCode::KeyW, 1);
        app.world_mut()
            .spawn((Transform::default(), Name::new("late node")));
        for _ in 0..EVENT_CAPACITY {
            log.push(Severity::Error, "app", "late event");
        }
        assert_ne!(digest(&app), before);
        let mut index = 0;
        let mut page = baseline.clone();
        loop {
            let text = page.to_string();
            for private in [&host[..], "/private/", "file.vrm", "qa.local", "late event"] {
                assert!(!text.contains(private), "{private}");
            }
            assert_eq!(page["page_index"], index);
            for field in [
                "snapshot_id",
                "state_hash",
                "scene_hash",
                "simulation",
                "presentation",
                "component_totals",
            ] {
                assert_eq!(page[field], baseline[field]);
            }
            for node in page["nodes"]["items"].as_array().unwrap() {
                assert_ne!(node["name"], "late node");
                ids.push(node["id"].as_u64().unwrap());
            }
            for event in page["events"]["items"].as_array().unwrap() {
                seqs.push(event["seq"].as_u64().unwrap());
            }
            index += 1;
            if page["next_page"].is_null() {
                assert!(page["nodes"]["next_cursor"].is_null());
                assert!(page["events"]["next_cursor"].is_null());
                break;
            }
            assert_eq!(page["next_page"], index);
            page = next_page(&mut app, &mut stream);
        }
        assert!(index >= 3);
        assert_eq!(
            ids,
            (0..baseline["nodes"]["total"].as_u64().unwrap()).collect::<Vec<_>>()
        );
        assert_eq!(seqs, (0u64..24).rev().collect::<Vec<_>>());
        let refreshed = next_page(&mut app, &mut connect());
        assert_ne!(refreshed["snapshot_id"], baseline["snapshot_id"]);
        assert_ne!(refreshed["scene_hash"], baseline["scene_hash"]);
        assert_eq!(refreshed["simulation"]["replay_digest"], digest(&app));
        assert_eq!(refreshed["events"]["items"][0]["message"], "late event");
        assert_replay(&app);
    }

    #[test]
    fn live_rejects_other_commands_and_pages_filtered_events_past_the_scene() {
        let mut app = client();
        let filter = Filter::parse("render:warn:1").unwrap();
        register_live(&mut app, Some(0), Query::new(0, 2, usize::MAX), filter).unwrap();
        let live = app.world().resource::<Live>();
        let addr = live.listener.local_addr().unwrap();
        let log = app.world().resource::<EventLog>();
        for _ in 0..5 {
            log.push(Severity::Warn, "bevy_render", "visible");
            log.push(Severity::Info, "bevy_render", "below threshold");
            log.push(Severity::Error, "app", "other category");
        }
        let mut bad = TcpStream::connect(addr).unwrap();
        bad.write_all(b"STEP\n").unwrap();
        let mut stream = TcpStream::connect(addr).unwrap();
        stream.set_nonblocking(true).unwrap();
        // Matching sequence numbers are 12, 9, 6, 3, 0. Cursor 1 skips 12.
        for expected in [[9, 6], [3, 0]] {
            let page = next_page(&mut app, &mut stream);
            assert!(page["nodes"]["items"].as_array().unwrap().is_empty());
            assert_eq!(page["events"]["total"], 5);
            assert_eq!(page["events"]["items"][0]["seq"], expected[0]);
            assert_eq!(page["events"]["items"][1]["seq"], expected[1]);
            assert_eq!(page["next_page"].is_null(), expected[1] == 0);
        }
        bad.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        match bad.read(&mut [0]) {
            Ok(0) => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
            result => panic!("unexpected response to STEP: {result:?}"),
        }
        assert_replay(&app);
    }

    #[test]
    fn a_trickling_reader_loses_the_only_slot_at_each_deadline() {
        let mut app = client();
        register_live(&mut app, Some(0), Query::new(0, 1, 0), Filter::default()).unwrap();
        for _ in 0..20 {
            app.world_mut().spawn(Transform::default());
        }
        let world = app.world();
        let addr = world.resource::<Live>().listener.local_addr().unwrap();
        let connect = |bytes: &[u8]| {
            let mut stream = TcpStream::connect(addr).unwrap();
            stream.set_nonblocking(true).unwrap();
            stream.write_all(bytes).unwrap();
            stream
        };
        let (mut reader, mut id) = (None, 0);
        let start = Instant::now();
        // Serve at one instant of a made-up clock until `done`. Only TCP
        // delivery takes real time.
        let until = |reader: &mut Option<Reader>,
                     id: &mut u64,
                     at: Duration,
                     done: &mut dyn FnMut(&Option<Reader>) -> bool| {
            let limit = Instant::now() + Duration::from_secs(10);
            while !done(reader) {
                assert!(Instant::now() < limit, "no progress at {at:?}");
                serve(world, reader, id, start + at);
            }
        };
        let received = |count| {
            move |reader: &Option<Reader>| reader.as_ref().is_some_and(|r| r.received == count)
        };
        fn page(mut stream: &TcpStream) -> impl FnMut(&Option<Reader>) -> bool + '_ {
            let mut line = Vec::new();
            move |_: &Option<Reader>| {
                let mut buf = [0; 4096];
                if let Ok(count) = stream.read(&mut buf) {
                    line.extend_from_slice(&buf[..count]);
                }
                line.ends_with(b"\n")
            }
        }
        let ms = Duration::from_millis(1);

        // Bytes keep coming, but the command is never whole.
        let mut slow = connect(b"N");
        until(&mut reader, &mut id, Duration::ZERO, &mut received(1));
        let waiting = connect(NEXT);
        slow.write_all(b"E").unwrap();
        until(&mut reader, &mut id, COMMAND_TIMEOUT - ms, &mut received(2));
        slow.write_all(b"X").unwrap();
        serve(world, &mut reader, &mut id, start + COMMAND_TIMEOUT);
        assert!(reader.is_none());

        // The next client gets the slot, and every page restarts the wait for a
        // command. The connection still ends on time with pages left to read.
        let accepted = COMMAND_TIMEOUT;
        until(&mut reader, &mut id, accepted, &mut page(&waiting));
        assert_eq!(id, 2);
        let step = COMMAND_TIMEOUT - Duration::from_secs(1);
        let mut age = step;
        while age < CONNECTION_LIFETIME {
            (&waiting).write_all(NEXT).unwrap();
            until(&mut reader, &mut id, accepted + age, &mut page(&waiting));
            assert!(
                reader
                    .as_ref()
                    .unwrap()
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .has_more()
            );
            age += step;
        }
        let end = start + accepted + CONNECTION_LIFETIME;
        assert!(!reader.as_ref().unwrap().expired(end - ms));
        serve(world, &mut reader, &mut id, end);
        assert!(reader.is_none());

        // A response has its own deadline, however much of it was sent.
        let _slow = connect(b"");
        until(&mut reader, &mut id, Duration::ZERO, &mut |r| r.is_some());
        let active = reader.as_mut().unwrap();
        (active.response, active.sent) = (vec![0; 9], 8);
        assert!(!active.expired(start + RESPONSE_TIMEOUT - ms));
        serve(world, &mut reader, &mut id, start + RESPONSE_TIMEOUT);
        assert!(reader.is_none());
    }

    #[test]
    fn live_cap_includes_metadata_and_line_terminator() {
        let mut report = report(&played(false), Query::default());
        let encode = |report: &Report| {
            LivePage {
                snapshot_id: 1,
                page_index: 0,
                next_page: None,
                report,
            }
            .encode()
        };
        let spare = MAX_REPORT_BYTES - encode(&report).unwrap().len();
        report.scene_hash.push_str(&"a".repeat(spare));
        assert_eq!(encode(&report).unwrap().len(), 256 * 1024);
        report.scene_hash.push('a');
        assert!(encode(&report).is_err());
    }

    #[test]
    fn exit_writes_one_bounded_report_and_a_collision_fails_the_run() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("elnath-inspect-{}-{nonce}", std::process::id()));
        let path = dir.join("scene.json");
        check_output(&path).unwrap();
        for collision in [false, true] {
            let mut app = client();
            register(&mut app, path.clone(), Query::default(), Filter::default());
            app.add_message::<AppExit>();
            app.world().resource::<EventLog>().push(
                Severity::Warn,
                "elnath_client::smoke",
                r"Kept C:\x\y.png",
            );
            frame(&mut app, 17);
            assert_eq!(path.exists(), collision);
            let tick = app.world().resource::<RegionJournal>().sim().tick();
            app.world_mut().write_message(AppExit::Success);
            frame(&mut app, 0);
            assert_eq!(app.should_exit().unwrap().is_error(), collision);
            assert_replay(&app);
            let sim = app.world().resource::<RegionJournal>().sim();
            assert_eq!(sim.tick(), tick);
            let json = std::fs::read(&path).unwrap();
            assert!(json.len() < MAX_REPORT_BYTES);
            let value: serde_json::Value = serde_json::from_slice(&json).unwrap();
            assert_eq!(value["schema_version"], SCHEMA_VERSION);
            assert_eq!(value["outcome"], "success");
            assert_eq!(value["events"]["items"][0]["message"], "Kept <path>");
            assert!(!value["nodes"]["items"].as_array().unwrap().is_empty());
            assert_eq!(value["simulation"]["replay_digest"], sim.digest().unwrap());
        }
        assert_eq!(
            check_output(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
