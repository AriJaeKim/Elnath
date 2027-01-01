//! Read-only wilds ecology/wildlife HUD panel and solo low-poly wildlife
//! placeholders. Mirrors `stamina.rs` structure; presentation-only with zero
//! replay impact and zero steady-state heap allocations in `refresh`.
use crate::{
    RegionVisual,
    dialogue::{Speech, tr},
    hud,
    live::{Motion, RegionJournal},
    online::Snapshot,
};
use bevy::{ecs::change_detection::Tick, prelude::*};
use elnath_core::{ItemKind, RegionId};
use elnath_sim::{
    ActionKind, DAY_TICKS, RegionIntent, Simulation, Task,
    combat::CombatActionState,
    ecology::{
        AbundanceTier, BiomeEcologyParams, BiomeKind, CAPACITY_BP, HarvestPressure, RegionEcology,
    },
    pve::{WildSpecies, WildlifeState},
};
use std::fmt::Write as _;

const TRACK_PX: i32 = 346;
const TRACK_HEIGHT_PX: i32 = 4;
/// Where the sparse, healthy and lush tiers start, in percent of the biome's flora
/// cap. Mirrors `AbundanceTier::from_bp`.
const TIER_STARTS_PCT: [u16; 3] = [20, 50, 80];
const MARK_WIDTH_PX: i32 = 2;
/// Fills the strip between the track and the panel's lower edge.
const MARK_HEIGHT_PX: i32 = 3;
/// Warm coral for scarce flora; matches `stamina.rs` WCAG 2.1 AA palette.
const SCARCE: Color = Color::srgb_u8(255, 142, 110);
/// Opaque dark slate recess for the flora bar track.
const TRACK: Color = Color::srgb_u8(44, 48, 64);
/// Resting alpha matching `stamina.rs` WCAG 2.1 AA bounds.
const RESTING_ALPHA: f32 = 0.72;
/// Flora one gather on reed ground takes, in basis points. Mirrors the simulation's
/// `GATHER_FLORA_PRESSURE_BP`. Display only; the server applies the real cost.
const GATHER_FLORA_HINT_BP: u16 = 250;
/// Longer than any row, so warmed buffers never grow.
const ROW_BYTES: usize = 96;
/// Fluent keys of the forecast row, without and with the loss cue.
const FORECAST_LABELS: [&str; 2] = ["wilds-forecast", "wilds-forecast-loss"];
/// Shown for a count the client does not have.
const UNKNOWN: &str = "--";
const PLACEHOLDER_A: &str = "\u{001f}";
const PLACEHOLDER_B: &str = "\u{001e}";
const PLACEHOLDER_C: &str = "\u{001d}";

#[derive(Component)]
struct Panel;
#[derive(Component)]
struct Fill;
/// Where a flora tier starts, in percent of the biome's cap.
#[derive(Component)]
struct TierMark(u16);
#[derive(Component)]
enum Line {
    Header,
    Ecology,
    /// Tonight's flora if gathering stops now, and after one more gather.
    Forecast,
}

#[derive(Component)]
struct WildlifeActor {
    id: u32,
    tint: u8,
}

#[derive(Component)]
struct WildlifeBodyPart;

pub(crate) fn register(app: &mut App) {
    if crate::qa::staged(app.world()) {
        return;
    }
    if app.world().contains_resource::<crate::online::Snapshot>() {
        app.add_systems(Update, warnings);
    } else {
        app.add_systems(FixedUpdate, warnings.after(crate::live::advance));
    }
    app.add_systems(Startup, spawn)
        .add_systems(Update, (refresh, sync_wildlife_meshes));
}

use elnath_sim::pve::{AcousticCue, MAX_PACK_SIZE, WildlifeStateDelta};

type PackCues = [AcousticCue; MAX_PACK_SIZE];

/// A missing delta on the region board means calm. Never compare two
/// different regions, owners or restored journals.
#[derive(Default)]
struct Warnings {
    session: Option<super::PanelSession>,
    pack: Option<PackCues>,
}

impl Warnings {
    fn observe(
        &mut self,
        session: super::PanelSession,
        pack: PackCues,
        mut emit: impl FnMut(crate::sound::Feedback),
    ) {
        if self.session.is_some_and(|old| session.continues(old))
            && let Some(old) = self.pack
        {
            for (before, now) in old.into_iter().zip(pack) {
                if let Some(cue) = crate::sound::Feedback::wildlife(Some(before), now) {
                    emit(cue);
                }
            }
        }
        self.session = Some(session);
        self.pack = Some(pack);
    }
}

fn warnings(
    data: super::PanelData,
    mut last: Local<Warnings>,
    mut audio: MessageWriter<crate::sound::Feedback>,
) {
    let mut pack = [AcousticCue::Silent; MAX_PACK_SIZE];
    let session = if let Some(snapshot) = &data.online {
        for animal in &snapshot.owner.board.wilds.wildlife {
            if let Some(slot) = pack.get_mut(usize::from(animal.slot)) {
                *slot = WildlifeStateDelta {
                    state: animal.state,
                    ..default()
                }
                .acoustic_cue();
            }
        }
        data.session()
    } else if let Some(journal) = &data.journal {
        let sim = journal.sim();
        for (&id, delta) in &sim.living().wilds.states.active_deltas {
            if let Some(slot) = pack.get_mut(id as usize) {
                *slot = delta.acoustic_cue();
            }
        }
        super::PanelSession {
            owner: Some((journal.added(), journal.region(), 0)),
            tick: sim.tick(),
        }
    } else {
        *last = default();
        return;
    };
    last.observe(session, pack, |cue| {
        audio.write(cue);
    });
}

fn spawn(mut commands: Commands) {
    // Between the clock event badge and Craft at 720 px, hidden at living_rev == 0.
    commands
        .spawn((
            Panel,
            // Another unnamed panel has the same shape, and `introspect` would order
            // the two by spawn order, which varies between runs.
            Name::new("Wilds panel"),
            hud::panel(368, 58, 452, Val::Auto, px(32), hud::AQUA),
            Visibility::Hidden,
        ))
        .with_children(|p| {
            p.spawn((hud::row("", 14., Color::WHITE, [10, 1], 346), Line::Header));
            p.spawn((hud::row("", 13., hud::LIME, [10, 18], 346), Line::Ecology));
            p.spawn((
                hud::row("", 13., Color::WHITE, [10, 34], 346),
                Line::Forecast,
            ));
            p.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(10),
                    top: px(51),
                    width: px(TRACK_PX),
                    height: px(TRACK_HEIGHT_PX),
                    ..default()
                },
                BackgroundColor(TRACK),
            ))
            .with_children(|track| {
                track.spawn((
                    Fill,
                    Node {
                        height: percent(100),
                        ..default()
                    },
                    BackgroundColor(hud::LIME),
                ));
                // Below the track, so no mark covers the fill and every mark keeps
                // the panel's contrast. `refresh` places them for the biome.
                for pct in TIER_STARTS_PCT {
                    track.spawn((
                        TierMark(pct),
                        Node {
                            position_type: PositionType::Absolute,
                            top: percent(100),
                            width: px(MARK_WIDTH_PX),
                            height: px(MARK_HEIGHT_PX),
                            margin: UiRect::left(px(-MARK_WIDTH_PX / 2)),
                            ..default()
                        },
                        BackgroundColor(Color::WHITE),
                    ));
                }
            });
        });
}

/// Where a tier starts on the track, which spans `0..=CAPACITY_BP` in every biome.
/// Both this and the fill round to whole pixels, so the tier label decides near a mark.
fn tier_start(biome: BiomeKind, pct: u16) -> Val {
    let cap = f32::from(BiomeEcologyParams::for_biome(biome).flora_cap_bp);
    percent(cap * f32::from(pct) / f32::from(CAPACITY_BP))
}

fn bar_tone(tier: AbundanceTier, active: u8) -> Color {
    let base = match tier {
        AbundanceTier::Lush | AbundanceTier::Healthy => hud::LIME,
        AbundanceTier::Sparse => hud::AQUA,
        AbundanceTier::Scarce => SCARCE,
    };
    base.with_alpha(if active > 0 { 1.0 } else { RESTING_ALPHA })
}

/// Everything tonight's stocks depend on.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ForecastKey {
    region: RegionId,
    biome: BiomeKind,
    rev: u8,
    day: u64,
    /// `None` while the region is undisturbed.
    stock: Option<RegionEcology>,
    pressure: HarvestPressure,
    gathers_flora: bool,
}

/// Whether the player could complete one more gather before midnight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NextGather {
    Ready,
    Late,
    Blocked,
}

impl NextGather {
    fn solo(sim: &Simulation) -> Self {
        let full = sim.task_ticks(0, Task::Gather).unwrap_or(u16::MAX);
        Self::of(full, sim.task(0), sim.tick(), || {
            sim.check(0, RegionIntent::Gather).is_err()
        })
    }

    /// The refusals of `Simulation::check`, from replicated state. Only the
    /// public action says that the player is dodging or flinching.
    fn connected(snapshot: &Snapshot) -> Self {
        let owner = &snapshot.owner;
        Self::of(owner.work_ticks[0], owner.task, snapshot.tick, || {
            owner.inventory.is_full()
                || owner.mastery.mastery.is_active()
                || matches!(snapshot.action.kind, ActionKind::Dodge | ActionKind::Flinch)
                || matches!(
                    owner.mastery.fighter.action,
                    CombatActionState::Staggered { .. } | CombatActionState::GuardBroken { .. }
                )
        })
    }

    fn of(full: u16, task: Option<(Task, u16)>, tick: u64, refused: impl FnOnce() -> bool) -> Self {
        let left = match task {
            // Even finished work completes on a tick of its own.
            Some((Task::Gather, done)) => full.saturating_sub(done).max(1),
            _ => full,
        };
        // Work on the midnight tick itself still counts for tonight.
        if u64::from(left) > DAY_TICKS - tick % DAY_TICKS {
            Self::Late
        } else if refused() {
            Self::Blocked
        } else {
            Self::Ready
        }
    }
}

/// Whether one more gather costs the region its healthy flora tonight.
fn loses_healthy_flora(next: NextGather, stop: AbundanceTier, one_more: AbundanceTier) -> bool {
    next == NextGather::Ready && stop >= AbundanceTier::Healthy && one_more < AbundanceTier::Healthy
}

/// What the panel reads from either kind of session.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Reading {
    inputs: ForecastKey,
    next: NextGather,
    /// `None` in connected play, which lists only the animals that are not calm.
    total: Option<u8>,
    active: u8,
}

impl Reading {
    /// `None` without living rules.
    fn solo(journal: &RegionJournal) -> Option<Self> {
        let sim = journal.sim();
        if sim.living_rev() == 0 {
            return None;
        }
        let pack = sim.wilds_pack();
        let active = (0..pack.len())
            .filter_map(|i| pack.member(i))
            .filter(|member| member.delta.state != WildlifeState::Calm)
            .count();
        Some(Self {
            inputs: ForecastKey {
                region: journal.region(),
                biome: sim.wilds_biome(),
                rev: sim.living_rev(),
                day: sim.clock().day,
                stock: sim.wilds_ecology(),
                pressure: sim.living().wilds.pressure_today,
                gathers_flora: sim.wilds_gather_affects_flora(),
            },
            next: NextGather::solo(sim),
            total: Some(pack.len() as u8),
            active: active as u8,
        })
    }

    /// `None` without living rules.
    fn connected(snapshot: &Snapshot) -> Option<Self> {
        let Snapshot { region, owner, .. } = snapshot;
        let board = &owner.board;
        if board.living_rev == 0 {
            return None;
        }
        let active = board
            .wilds
            .wildlife
            .iter()
            .filter(|animal| animal.state != WildlifeState::Calm)
            .count();
        Some(Self {
            inputs: ForecastKey {
                region: *region,
                biome: elnath_worldgen::classify_biome(region.seed, region.x, region.z),
                rev: board.living_rev,
                day: snapshot.clock().day,
                stock: board.wilds.ecology,
                pressure: board.wilds.pressure,
                gathers_flora: owner.material == ItemKind::Reed,
            },
            next: NextGather::connected(snapshot),
            total: None,
            active: active.min(usize::from(u8::MAX)) as u8,
        })
    }
}

/// `Simulation::wilds_tonight` for a client, which has `now` and the replicated
/// inputs but no simulation.
fn connected_tonight(inputs: &ForecastKey, now: RegionEcology) -> [RegionEcology; 2] {
    let mut one_more = inputs.pressure;
    if inputs.gathers_flora {
        one_more.add_flora_bp(GATHER_FLORA_HINT_BP);
    }
    [inputs.pressure, one_more].map(|pressure| {
        let mut ecology = now;
        ecology.advance_days(1, inputs.biome, pressure);
        ecology
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct WildsKey {
    reading: Reading,
    flora_bp: u16,
    flora: AbundanceTier,
    prey: AbundanceTier,
    predator: AbundanceTier,
}

#[derive(Default)]
struct RefreshCache {
    speech_tick: Option<Tick>,
    title: String,
    biomes: [String; 4],
    tiers: [String; 4],
    count_parts: Option<(String, String, String)>,
    ecology_parts: Option<(String, String, String, String)>,
    /// By loss cue, in the order of [`FORECAST_LABELS`].
    forecast_parts: [Option<(String, String, String)>; 2],
    late: String,
    blocked: String,
    /// The row being written, compared before `Text` is touched.
    scratch: String,
    last_key: Option<WildsKey>,
    /// The last forecast. The clock and the player's bag do not affect it.
    forecast: Option<(ForecastKey, [RegionEcology; 2])>,
    /// Undisturbed stocks of the last biome shown. They depend on the biome
    /// alone, so the day they were settled for is irrelevant here.
    undisturbed: Option<(BiomeKind, RegionEcology)>,
}

impl RefreshCache {
    fn reload(&mut self, speech: &Speech, tick: Tick) {
        self.title = speech.label("wilds-panel-title");
        self.biomes = [
            speech.label("wilds-biome-meadow"),
            speech.label("wilds-biome-highland"),
            speech.label("wilds-biome-riverside"),
            speech.label("wilds-biome-coastal"),
        ];
        self.tiers = [
            speech.label("wilds-tier-scarce"),
            speech.label("wilds-tier-sparse"),
            speech.label("wilds-tier-healthy"),
            speech.label("wilds-tier-lush"),
        ];
        let count_tpl = tr!(
            speech,
            "wilds-count",
            count = PLACEHOLDER_A,
            active = PLACEHOLDER_B
        );
        self.count_parts = split2(&count_tpl, PLACEHOLDER_A, PLACEHOLDER_B);
        let eco_tpl = tr!(
            speech,
            "wilds-ecology",
            flora = PLACEHOLDER_A,
            prey = PLACEHOLDER_B,
            predator = PLACEHOLDER_C
        );
        self.ecology_parts = split3(&eco_tpl, PLACEHOLDER_A, PLACEHOLDER_B, PLACEHOLDER_C);
        self.forecast_parts = FORECAST_LABELS.map(|label| {
            let tpl = tr!(speech, label, stop = PLACEHOLDER_A, more = PLACEHOLDER_B);
            split2(&tpl, PLACEHOLDER_A, PLACEHOLDER_B)
        });
        self.late = speech.label("wilds-forecast-late");
        self.blocked = speech.label("wilds-forecast-blocked");
        self.speech_tick = Some(tick);
    }

    /// Forget what was shown, so a returning panel is written afresh.
    fn forget(&mut self) {
        self.last_key = None;
        self.forecast = None;
    }

    fn tonight(
        &mut self,
        inputs: ForecastKey,
        work_out: impl FnOnce() -> Option<[RegionEcology; 2]>,
    ) -> Option<[RegionEcology; 2]> {
        if let Some((cached, tonight)) = self.forecast
            && cached == inputs
        {
            return Some(tonight);
        }
        let tonight = work_out()?;
        self.forecast = Some((inputs, tonight));
        Some(tonight)
    }

    fn undisturbed(&mut self, biome: BiomeKind) -> RegionEcology {
        match self.undisturbed {
            Some((cached, ecology)) if cached == biome => ecology,
            _ => {
                let ecology = RegionEcology::at_carrying_capacity(biome, 0);
                self.undisturbed = Some((biome, ecology));
                ecology
            }
        }
    }

    fn biome_label(&self, biome: BiomeKind) -> &str {
        match biome {
            BiomeKind::MeadowValley => &self.biomes[0],
            BiomeKind::HighlandPine => &self.biomes[1],
            BiomeKind::RiversideStone => &self.biomes[2],
            BiomeKind::CoastalMist => &self.biomes[3],
        }
    }

    fn tier_label(&self, tier: AbundanceTier) -> &str {
        match tier {
            AbundanceTier::Scarce => &self.tiers[0],
            AbundanceTier::Sparse => &self.tiers[1],
            AbundanceTier::Healthy => &self.tiers[2],
            AbundanceTier::Lush => &self.tiers[3],
        }
    }
}

fn split2(s: &str, a: &str, b: &str) -> Option<(String, String, String)> {
    let (p0, rest) = s.split_once(a)?;
    let (p1, p2) = rest.split_once(b)?;
    Some((p0.to_owned(), p1.to_owned(), p2.to_owned()))
}

fn split3(s: &str, a: &str, b: &str, c: &str) -> Option<(String, String, String, String)> {
    let (p0, rest) = s.split_once(a)?;
    let (p1, rest) = rest.split_once(b)?;
    let (p2, p3) = rest.split_once(c)?;
    Some((p0.to_owned(), p1.to_owned(), p2.to_owned(), p3.to_owned()))
}

fn reserve_at_least(buf: &mut String, min_cap: usize) {
    if buf.capacity() < min_cap {
        buf.reserve(min_cap - buf.len());
    }
}

#[allow(clippy::too_many_arguments)]
fn refresh(
    data: super::PanelData,
    studio: Option<Res<crate::customizer::Studio>>,
    speech: Res<Speech>,
    mut cache: Local<RefreshCache>,
    mut panel: Single<&mut Visibility, With<Panel>>,
    fill: Single<(&mut Node, &mut BackgroundColor), With<Fill>>,
    mut marks: Query<(&TierMark, &mut Node), Without<Fill>>,
    added: Query<(), Added<Line>>,
    mut lines: Query<(&Line, &mut Text, &mut TextColor)>,
) {
    let hidden = studio.as_deref().is_some_and(|s| s.open);
    let reading = match (&data.online, &data.journal) {
        (Some(snapshot), _) => Reading::connected(snapshot),
        (None, Some(journal)) => Reading::solo(journal),
        (None, None) => None,
    };
    let Some(reading) = reading else {
        cache.forget();
        panel.set_if_neq(Visibility::Hidden);
        return;
    };
    panel.set_if_neq(if hidden {
        Visibility::Hidden
    } else {
        Visibility::Inherited
    });

    let Reading {
        inputs,
        next,
        total,
        active,
    } = reading;
    let biome = inputs.biome;
    let ecology = inputs.stock.unwrap_or_else(|| cache.undisturbed(biome));
    let bio = ecology.bioindicators(biome);
    let key = WildsKey {
        reading,
        flora_bp: ecology.flora_bp,
        flora: bio.flora,
        prey: bio.prey,
        predator: bio.predator,
    };

    let (mut node, mut color) = fill.into_inner();
    let width = percent(100. * f32::from(key.flora_bp) / f32::from(CAPACITY_BP));
    if node.width != width {
        node.width = width;
    }
    color.set_if_neq(BackgroundColor(bar_tone(key.flora, active)));
    for (mark, mut node) in &mut marks {
        let left = tier_start(biome, mark.0);
        if node.left != left {
            node.left = left;
        }
    }

    let speech_tick = Some(speech.last_changed());
    let locale_changed = cache.speech_tick != speech_tick;
    if locale_changed {
        cache.reload(&speech, speech.last_changed());
    }
    let has_added = !added.is_empty();
    if !locale_changed && !has_added && cache.last_key == Some(key) {
        return;
    }
    let tonight = cache.tonight(inputs, || match (&data.online, &data.journal) {
        (Some(_), _) => Some(connected_tonight(&inputs, ecology)),
        (None, journal) => journal.as_ref()?.sim().wilds_tonight(),
    });
    let Some(tonight) = tonight else {
        return;
    };
    let [stop, one_more] = tonight.map(|ecology| ecology.bioindicators(biome).flora);
    let loss = loses_healthy_flora(next, stop, one_more);

    let mut row = std::mem::take(&mut cache.scratch);
    reserve_at_least(&mut row, ROW_BYTES);
    for (line, mut text, mut tone) in &mut lines {
        row.clear();
        match line {
            Line::Header => {
                let _ = write!(row, "{} / {} / ", cache.title, cache.biome_label(biome));
                if let Some((p0, p1, p2)) = &cache.count_parts {
                    row.push_str(p0);
                    let _ = match total {
                        Some(total) => write!(row, "{total}"),
                        None => row.write_str(UNKNOWN),
                    };
                    let _ = write!(row, "{p1}{active}{p2}");
                } else {
                    row.push_str(&tr!(
                        speech,
                        "wilds-count",
                        count = total.map_or_else(|| UNKNOWN.into(), |n| n.to_string()),
                        active = active
                    ));
                }
            }
            Line::Ecology => {
                let flora_s = cache.tier_label(key.flora);
                let prey_s = cache.tier_label(key.prey);
                let pred_s = cache.tier_label(key.predator);
                if let Some((p0, p1, p2, p3)) = &cache.ecology_parts {
                    let _ = write!(row, "{p0}{flora_s}{p1}{prey_s}{p2}{pred_s}{p3}");
                } else {
                    row.push_str(&tr!(
                        speech,
                        "wilds-ecology",
                        flora = flora_s,
                        prey = prey_s,
                        predator = pred_s
                    ));
                }
            }
            Line::Forecast => {
                let stop_s = cache.tier_label(stop);
                let more_s = match next {
                    NextGather::Ready => cache.tier_label(one_more),
                    NextGather::Late => &cache.late,
                    NextGather::Blocked => &cache.blocked,
                };
                if let Some((p0, p1, p2)) = &cache.forecast_parts[usize::from(loss)] {
                    let _ = write!(row, "{p0}{stop_s}{p1}{more_s}{p2}");
                } else {
                    row.push_str(&tr!(
                        speech,
                        FORECAST_LABELS[usize::from(loss)],
                        stop = stop_s,
                        more = more_s
                    ));
                }
                tone.set_if_neq(TextColor(if loss { SCARCE } else { Color::WHITE }));
            }
        }
        if text.0 != row {
            reserve_at_least(&mut text.0, ROW_BYTES);
            text.0.clear();
            text.0.push_str(&row);
        }
    }
    cache.scratch = row;
    cache.last_key = Some(key);
}

struct WildlifeMeshCache {
    quadruped_body: Handle<Mesh>,
    quadruped_head: Handle<Mesh>,
    small_body: Handle<Mesh>,
    small_head: Handle<Mesh>,
    bird_body: Handle<Mesh>,
    bird_head: Handle<Mesh>,
    materials: [Handle<StandardMaterial>; 3],
}

impl WildlifeMeshCache {
    fn new(meshes: &mut Assets<Mesh>, materials: &mut Assets<StandardMaterial>) -> Self {
        let mut matte = |color: Color| {
            materials.add(StandardMaterial {
                base_color: color,
                perceptual_roughness: 0.88,
                metallic: 0.0,
                ..default()
            })
        };
        Self {
            quadruped_body: meshes.add(Capsule3d::new(0.24, 0.56)),
            quadruped_head: meshes.add(Cuboid::new(0.22, 0.20, 0.28)),
            small_body: meshes.add(Capsule3d::new(0.14, 0.24)),
            small_head: meshes.add(Cuboid::new(0.14, 0.14, 0.18)),
            bird_body: meshes.add(Capsule3d::new(0.16, 0.42)),
            bird_head: meshes.add(Cuboid::new(0.12, 0.14, 0.24)),
            materials: [
                // Calm: natural matte clay stone/ochre.
                matte(Color::srgb_u8(178, 152, 122)),
                // Alert / Warning: warm amber highlight.
                matte(Color::srgb_u8(232, 184, 92)),
                // Flee / Charge / Recover: vivid coral accent.
                matte(Color::srgb_u8(224, 114, 92)),
            ],
        }
    }

    fn parts(&self, species: WildSpecies) -> (Handle<Mesh>, Handle<Mesh>, Transform, Transform) {
        match species {
            WildSpecies::Hare => (
                self.small_body.clone(),
                self.small_head.clone(),
                Transform::from_xyz(0.0, 0.24, 0.0)
                    .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
                Transform::from_xyz(0.0, 0.34, 0.22),
            ),
            WildSpecies::Heron => (
                self.bird_body.clone(),
                self.bird_head.clone(),
                Transform::from_xyz(0.0, 0.52, 0.0),
                Transform::from_xyz(0.0, 0.88, 0.14),
            ),
            WildSpecies::Deer | WildSpecies::Boar | WildSpecies::Stag | WildSpecies::Wolf => (
                self.quadruped_body.clone(),
                self.quadruped_head.clone(),
                Transform::from_xyz(0.0, 0.52, 0.0)
                    .with_rotation(Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
                Transform::from_xyz(0.0, 0.72, 0.44),
            ),
        }
    }
}

const fn state_tint(state: WildlifeState) -> u8 {
    match state {
        WildlifeState::Calm => 0,
        WildlifeState::Alert | WildlifeState::Warning => 1,
        WildlifeState::Flee | WildlifeState::Charge | WildlifeState::Recover => 2,
    }
}

#[derive(Default)]
struct MeshSyncState {
    region: Option<RegionId>,
    last_tick: Option<u64>,
    last_rev: u8,
}

/// Presentation-only low-poly wildlife placeholders for solo sessions.
/// Never mutates simulation state or submits intents.
#[allow(clippy::too_many_arguments)]
fn sync_wildlife_meshes(
    mut commands: Commands,
    journal: Option<Res<RegionJournal>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<StandardMaterial>>>,
    mut assets: Local<Option<WildlifeMeshCache>>,
    mut sync: Local<MeshSyncState>,
    mut existing: Query<(Entity, &mut WildlifeActor, &mut Transform, &Children)>,
    mut parts: Query<&mut MeshMaterial3d<StandardMaterial>, With<WildlifeBodyPart>>,
) {
    let (Some(journal), Some(mut meshes), Some(mut materials)) = (journal, meshes, materials)
    else {
        for (entity, ..) in &existing {
            commands.entity(entity).despawn();
        }
        sync.region = None;
        sync.last_tick = None;
        sync.last_rev = 0;
        return;
    };

    let sim = journal.sim();
    let rev = sim.living_rev();
    let region = journal.region();
    let tick = sim.tick();

    if rev == 0 {
        if sync.last_rev != 0 || !existing.is_empty() {
            for (entity, ..) in &existing {
                commands.entity(entity).despawn();
            }
            sync.region = Some(region);
            sync.last_tick = Some(tick);
            sync.last_rev = 0;
        }
        return;
    }

    let region_changed = sync.region != Some(region) || sync.last_rev != rev;
    if !region_changed && sync.last_tick == Some(tick) && !existing.is_empty() {
        return;
    }

    let cache = assets.get_or_insert_with(|| WildlifeMeshCache::new(&mut meshes, &mut materials));
    let creatures = sim.wilds_creatures();

    // An in-place reload despawns every `RegionVisual` without changing region.
    if region_changed || (existing.is_empty() && !creatures.is_empty()) {
        for (entity, ..) in &existing {
            commands.entity(entity).despawn();
        }
        for creature in &creatures {
            let tint = state_tint(creature.member.delta.state);
            let mat = cache.materials[usize::from(tint)].clone();
            let (body_mesh, head_mesh, body_tf, head_tf) = cache.parts(creature.species);
            let feet = Motion::feet(creature.position);
            commands
                .spawn((
                    RegionVisual,
                    WildlifeActor {
                        id: creature.id,
                        tint,
                    },
                    Name::new(format!("Wildlife {} ({:?})", creature.id, creature.species)),
                    Transform::from_translation(feet),
                    Visibility::default(),
                ))
                .with_children(|parent| {
                    parent.spawn((
                        WildlifeBodyPart,
                        Mesh3d(body_mesh),
                        MeshMaterial3d(mat.clone()),
                        body_tf,
                    ));
                    parent.spawn((
                        WildlifeBodyPart,
                        Mesh3d(head_mesh),
                        MeshMaterial3d(mat),
                        head_tf,
                    ));
                });
        }
        sync.region = Some(region);
        sync.last_tick = Some(tick);
        sync.last_rev = rev;
        return;
    }

    // Update existing placeholders in place without respawning.
    for (_, mut actor, mut transform, children) in &mut existing {
        let Some(creature) = creatures.iter().find(|c| c.id == actor.id) else {
            continue;
        };
        let next_pos = Motion::feet(creature.position);
        let travel = next_pos - transform.translation;
        if travel.xz().length_squared() > 1e-6 {
            transform.rotation = Quat::from_rotation_y(travel.x.atan2(travel.z));
        }
        transform.translation = next_pos;

        let tint = state_tint(creature.member.delta.state);
        if actor.tint != tint {
            actor.tint = tint;
            let mat = cache.materials[usize::from(tint)].clone();
            for child in children.iter() {
                if let Ok(mut mesh_mat) = parts.get_mut(child) {
                    mesh_mat.0 = mat.clone();
                }
            }
        }
    }
    sync.last_tick = Some(tick);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::tests::{
        wcag_composite_linear, wcag_composite_srgb, wcag_contrast_ratio, wcag_contrast_rgb,
    };
    use bevy::{ecs::system::RunSystemOnce, ui::UiGlobalTransform};
    use elnath_sim::{Atlas, TICKS_PER_SECOND};

    #[test]
    fn warnings_follow_individual_slots_and_reset_on_rewind() {
        use crate::sound::Feedback::*;
        let mut last = Warnings::default();
        let mut pack = [AcousticCue::Silent; MAX_PACK_SIZE];
        let mut heard = Vec::new();
        let mut observe = |tick, pack| {
            last.observe(
                super::super::PanelSession { tick, ..default() },
                pack,
                |cue| heard.push(cue),
            )
        };
        pack[1] = AcousticCue::WarningGrowl;
        observe(1, pack);
        observe(2, pack);
        pack[0] = AcousticCue::AlertRustle;
        pack[1] = AcousticCue::ChargeSnap;
        observe(3, pack);
        pack[0] = AcousticCue::WarningGrowl;
        observe(4, pack);
        pack[1] = AcousticCue::AlarmCall;
        observe(0, pack);
        assert_eq!(heard, [AlertRustle, ChargeSnap, WarningGrowl]);
    }

    #[test]
    fn connected_board_emits_one_warning_per_calm_to_warning_edge() {
        use crate::{live::tests::network_snapshot, online::Snapshot, sound::Feedback};
        let mut app = App::new();
        let mut snapshot = network_snapshot();
        snapshot.owner.board.wilds.wildlife.clear();
        app.insert_resource(snapshot)
            .add_message::<Feedback>()
            .add_systems(Update, warnings);
        app.update();
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<Snapshot>()
                .owner
                .board
                .wilds
                .wildlife
                .push(elnath_sim::WildlifeView {
                    slot: 2,
                    state: WildlifeState::Warning,
                    target_actor: Some(0),
                    threat_level: 1,
                    alarm_active: false,
                });
            app.update();
            app.update();
            assert_eq!(
                app.world_mut()
                    .resource_mut::<Messages<Feedback>>()
                    .drain()
                    .collect::<Vec<_>>(),
                [Feedback::WarningGrowl]
            );
            app.world_mut()
                .resource_mut::<Snapshot>()
                .owner
                .board
                .wilds
                .wildlife
                .clear();
            app.update();
        }
    }

    /// Build a solo `Atlas` whose home region has living systems enabled.
    fn living_atlas() -> Atlas {
        living_atlas_from(crate::REGION.seed)
    }

    fn living_atlas_from(seed: u64) -> Atlas {
        let mut atlas = Atlas::new(seed, 1, elnath_worldgen::generate).unwrap();
        for _ in 0..TICKS_PER_SECOND {
            atlas.step(&[RegionIntent::Move([0; 3])]).unwrap();
        }
        atlas.enable_living();
        atlas
    }

    #[test]
    fn wildlife_craft_and_combat_fit_together_on_a_crowded_hud() {
        use super::super::{combat, craft};

        for (tag, connected) in [
            ("en-US", false),
            ("ja-JP", false),
            ("en-US", true),
            ("ja-JP", true),
        ] {
            let mut app = hud::tests::layout(Speech::new(tag));
            hud::tests::crowd(&mut app);
            let world = app.world_mut();
            // Keep the clearing readout visible while rendering an active forge.
            // Refresh each once so sanctuary rules cannot hide a layout collision.
            let combat = combat::tests::spawn_at_clearing(world);
            let craft = craft::tests::spawn_at_forge(world);
            world.run_system_once(spawn).unwrap();
            if connected {
                let mut snapshot = crate::live::tests::network_snapshot();
                snapshot.owner.board.living_rev = 1;
                world.insert_resource(snapshot);
            }
            world.run_system_once(refresh).unwrap();
            let wilds = world
                .query_filtered::<Entity, With<Panel>>()
                .single(world)
                .unwrap();
            hud::tests::placed(&mut app);

            let world = app.world_mut();
            let mut boxes = world.query::<(
                Entity,
                &ComputedNode,
                &UiGlobalTransform,
                &InheritedVisibility,
                Option<&ChildOf>,
                Option<&hud::Field>,
            )>();
            for panel in [wilds, craft, combat] {
                let (_, node, at, shown, ..) = boxes.get(world, panel).unwrap();
                let area = Rect::from_center_size(at.translation, node.size);
                assert!(shown.get() && !area.is_empty(), "{tag} {panel} {area:?}");
                for (other, node, at, visible, parent, field) in boxes.iter(world) {
                    // The clock event and resident memories extend past their parents.
                    if other == panel
                        || !visible.get()
                        || (parent.is_some()
                            && !matches!(field, Some(hud::Field::Event | hud::Field::Memories)))
                    {
                        continue;
                    }
                    let rect = Rect::from_center_size(at.translation, node.size);
                    assert!(
                        area.intersect(rect).is_empty(),
                        "{tag} {area:?} overlaps {rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rev_0_hides_panel_and_spawns_no_wildlife_meshes() {
        let atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
        let digest_before = atlas.digest().unwrap();
        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.add_systems((refresh, sync_wildlife_meshes));
        update.run(&mut world);

        let vis = *world
            .query_filtered::<&Visibility, With<Panel>>()
            .single(&world)
            .unwrap();
        assert_eq!(vis, Visibility::Hidden);
        assert_eq!(world.query::<&WildlifeActor>().iter(&world).count(), 0);
        assert_eq!(
            world.resource::<RegionJournal>().as_ref().digest().unwrap(),
            digest_before
        );
    }

    #[test]
    fn rev_1_shows_localized_summary_and_low_poly_placeholders() {
        let atlas = living_atlas();
        let expected_count = atlas.region([0, 0]).unwrap().wilds_creatures().len();
        assert!(expected_count > 0, "expected wildlife in living region");
        let digest_before = atlas.digest().unwrap();

        let mut world = World::new();
        world.insert_resource(RegionJournal::new(atlas));
        world.insert_resource(Speech::new("en-US"));
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();

        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);

        let mut update = Schedule::default();
        update.add_systems((refresh, sync_wildlife_meshes));
        update.run(&mut world);

        let vis = *world
            .query_filtered::<&Visibility, With<Panel>>()
            .single(&world)
            .unwrap();
        assert_eq!(vis, Visibility::Inherited);
        assert_eq!(
            world.query::<&WildlifeActor>().iter(&world).count(),
            expected_count
        );

        let mut en_lines = Vec::new();
        for (_, text) in world.query::<(&Line, &Text)>().iter(&world) {
            assert!(!text.0.is_empty());
            assert!(
                !text.0.contains('{') && !text.0.contains('}'),
                "unresolved Fluent key or variable: {}",
                text.0
            );
            en_lines.push(text.0.clone());
        }
        assert!(en_lines.iter().any(|s| s.starts_with("REGION / ")));
        assert!(en_lines.iter().any(|s| s.contains("FLORA")));

        // Switch locale to ja-JP and verify localized Romaji parity.
        world.insert_resource(Speech::new("ja-JP"));
        update.run(&mut world);
        let mut ja_lines = Vec::new();
        for (_, text) in world.query::<(&Line, &Text)>().iter(&world) {
            assert!(
                !text.0.contains('{') && !text.0.contains('}'),
                "unresolved ja-JP Fluent key: {}",
                text.0
            );
            ja_lines.push(text.0.clone());
        }
        assert!(ja_lines.iter().any(|s| s.starts_with("CHIIKI / ")));
        assert!(ja_lines.iter().any(|s| s.contains("SHOKUSEI")));

        // Presentation-only: zero replay digest impact.
        assert_eq!(
            world.resource::<RegionJournal>().as_ref().digest().unwrap(),
            digest_before
        );
    }

    #[test]
    fn placeholders_return_after_an_in_place_reload() {
        let mut world = World::new();
        world.insert_resource(RegionJournal::new(living_atlas()));
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        let mut update = Schedule::default();
        update.add_systems(sync_wildlife_meshes);
        update.run(&mut world);
        let mut visuals = world.query_filtered::<Entity, With<RegionVisual>>();
        let before: Vec<_> = visuals.iter(&world).collect();
        assert!(!before.is_empty());

        // A reload drops the region's visuals while region, rev and tick stay put.
        for &entity in &before {
            world.despawn(entity);
        }
        update.run(&mut world);
        let after: Vec<_> = visuals.iter(&world).collect();
        assert_eq!(after.len(), before.len());

        // Nothing respawns once they are back.
        update.run(&mut world);
        assert_eq!(visuals.iter(&world).collect::<Vec<_>>(), after);
    }

    #[test]
    fn cached_undisturbed_ecology_matches_the_simulation() {
        let atlas = living_atlas();
        let sim = atlas.region([0, 0]).unwrap();
        assert_eq!(sim.wilds_ecology(), None);
        let expected = sim.wilds_effective_ecology().unwrap();
        let biome = sim.wilds_biome();
        let mut cache = RefreshCache::default();
        for _ in 0..2 {
            let cached = cache.undisturbed(biome);
            assert_eq!(cached.flora_bp, expected.flora_bp);
            assert_eq!(cached.bioindicators(biome), expected.bioindicators(biome));
        }
        // Another biome replaces the entry instead of reusing it.
        for other in [BiomeKind::HighlandPine, BiomeKind::CoastalMist] {
            assert_eq!(
                cache.undisturbed(other),
                RegionEcology::at_carrying_capacity(other, 0)
            );
        }
    }

    #[test]
    fn steady_state_wilds_refresh_allocates_zero_heap() {
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        for tag in ["en-US", "ja-JP"] {
            let (mut world, mut update) = panel_world(with_gathers(&base, safe), tag);
            update.run(&mut world);
            let clear = |world: &mut World| {
                world.resource_mut::<Meter>().allocs = 0;
                world.resource_mut::<TextWrites>().0 = 0;
            };
            clear(&mut world);
            for _ in 0..60 {
                update.run(&mut world);
            }
            assert_eq!(world.resource::<Meter>().allocs, 0, "{tag} idle heap calls");
            assert_eq!(
                world.resource::<TextWrites>().0,
                0,
                "{tag} idle text writes"
            );

            // A changed forecast reuses the warmed buffers.
            for gathers in [safe + 1, safe, safe - 1, safe] {
                let atlas = with_gathers(&base, gathers);
                // A newly loaded simulation works out its spawns once, on first use.
                atlas.region([0, 0]).unwrap().wilds_pack();
                world.insert_resource(RegionJournal::new(atlas));
                clear(&mut world);
                update.run(&mut world);
                assert_eq!(world.resource::<Meter>().allocs, 0, "{tag} {gathers}");
                assert_eq!(world.resource::<TextWrites>().0, 1, "{tag} {gathers}");
            }
        }
    }

    #[test]
    fn wilds_palette_meets_wcag_aa_contrast() {
        let ink = wcag_composite_srgb(hud::INK, hud::INK);
        let track = wcag_composite_srgb(TRACK, TRACK);

        for (name, fg) in [
            ("WHITE", Color::WHITE),
            ("LIME", hud::LIME),
            ("SCARCE", SCARCE),
        ] {
            let ratio = wcag_contrast_ratio(fg, hud::INK);
            assert!(
                ratio >= 4.5,
                "wilds text {name} on INK contrast {ratio:.2}:1 < 4.5:1"
            );
        }

        for (name, base) in [("LIME", hud::LIME), ("AQUA", hud::AQUA), ("SCARCE", SCARCE)] {
            for alpha in [1.0, RESTING_ALPHA] {
                let fg = base.with_alpha(alpha);
                let srgb_vs_track = wcag_contrast_rgb(wcag_composite_srgb(fg, TRACK), track);
                let lin_vs_track = wcag_contrast_rgb(wcag_composite_linear(fg, TRACK), track);
                let srgb_vs_ink = wcag_contrast_rgb(wcag_composite_srgb(fg, hud::INK), ink);
                assert!(
                    srgb_vs_track >= 3.0 && lin_vs_track >= 3.0 && srgb_vs_ink >= 3.0,
                    "wilds fill {name}@{alpha} contrast failed AA: srgb/track={srgb_vs_track:.2}, lin/track={lin_vs_track:.2}, srgb/ink={srgb_vs_ink:.2}"
                );
            }
        }
    }

    /// Reopen `atlas` with single pieces of its saved state replaced, through a sealed save.
    fn edited(atlas: &Atlas, edits: &[(String, String)]) -> Atlas {
        let save = String::from_utf8(atlas.save().unwrap()).unwrap();
        // A save is `["<hash>",<state>]`.
        let mut state = save[2 + atlas.digest().unwrap().len() + 2..save.len() - 1].to_owned();
        for (from, to) in edits {
            assert_eq!(state.matches(from.as_str()).count(), 1, "{from}");
            state = state.replace(from, to);
        }
        let state = serde_json::value::RawValue::from_string(state).unwrap();
        let sealed = elnath_sim::seal(&state, 0).unwrap().1;
        Atlas::restore(elnath_worldgen::generate, &sealed).unwrap()
    }

    /// A living atlas that spawns on reeds, with nothing gathered yet.
    fn reed_atlas() -> Atlas {
        (0..32)
            .map(living_atlas_from)
            .find(|atlas| atlas.region([0, 0]).unwrap().wilds_gather_affects_flora())
            .expect("reed spawn")
    }

    /// A living atlas after one completed gather.
    fn gathered_atlas() -> Atlas {
        let mut atlas = reed_atlas();
        let ticks = atlas.region([0, 0]).unwrap();
        let ticks = ticks.task_ticks(0, Task::Gather).unwrap();
        for _ in 0..ticks {
            atlas.step(&[RegionIntent::Gather]).unwrap();
        }
        atlas
    }

    fn with_gathers(atlas: &Atlas, gathers: u16) -> Atlas {
        let json = |flora: u16| format!("\"pressure_today\":{{\"flora_bp\":{flora},");
        edited(atlas, &[(json(250), json(gathers * 250))])
    }

    fn at_tick(atlas: &Atlas, tick: u64) -> Atlas {
        // The atlas and its only region each store the tick.
        let at = |field: &str| {
            (
                format!("\"tick\":{},\"{field}\"", atlas.tick()),
                format!("\"tick\":{tick},\"{field}\""),
            )
        };
        edited(atlas, &[at("actors"), at("residents")])
    }

    /// The gathers after which one more costs the undisturbed region its healthy flora.
    fn last_safe_gathers(biome: BiomeKind) -> u16 {
        let flora = |gathers: u16| {
            let mut ecology = RegionEcology::at_carrying_capacity(biome, 0);
            let mut pressure = HarvestPressure::default();
            pressure.add_flora_bp(gathers * 250);
            ecology.advance_days(1, biome, pressure);
            ecology.bioindicators(biome).flora
        };
        (0..40)
            .find(|&n| flora(n) >= AbundanceTier::Healthy && flora(n + 1) < AbundanceTier::Healthy)
            .unwrap()
    }

    #[derive(Resource, Default)]
    struct TextWrites(usize);
    #[derive(Resource, Default)]
    struct Meter {
        before: u64,
        allocs: u64,
    }

    /// The panel alone, counting heap calls inside `refresh` and the texts it writes.
    fn panel_world(atlas: Atlas, tag: &str) -> (World, Schedule) {
        session_world(RegionJournal::new(atlas), tag)
    }

    /// `panel_world` for a solo `RegionJournal` or a connected `Snapshot`.
    fn session_world(session: impl Resource, tag: &str) -> (World, Schedule) {
        let mut world = World::new();
        world.insert_resource(session);
        world.insert_resource(Speech::new(tag));
        world.init_resource::<Meter>();
        world.init_resource::<TextWrites>();
        let mut startup = Schedule::default();
        startup.add_systems(spawn);
        startup.run(&mut world);
        let mut update = Schedule::default();
        update.set_executor(bevy::ecs::schedule::SingleThreadedExecutor::new());
        update.add_systems(
            (
                |mut meter: ResMut<Meter>| meter.before = crate::heap::count(),
                refresh,
                |mut meter: ResMut<Meter>| meter.allocs += crate::heap::count() - meter.before,
                |rows: Query<(), Changed<Text>>, mut writes: ResMut<TextWrites>| {
                    writes.0 += rows.iter().count();
                },
            )
                .chain(),
        );
        update.run(&mut world);
        (world, update)
    }

    fn forecast(world: &mut World) -> (String, Color) {
        let mut rows = world.query::<(&Line, &Text, &TextColor)>();
        rows.iter(world)
            .find(|(line, ..)| matches!(line, Line::Forecast))
            .map(|(_, text, tone)| (text.0.clone(), tone.0))
            .unwrap()
    }

    #[test]
    fn forecast_warns_only_while_one_more_gather_costs_healthy_flora() {
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        for (tag, rows) in [
            (
                "en-US",
                [
                    "FLORA TONIGHT / STOP HEALTHY / +1 HEALTHY",
                    "! FLORA TONIGHT / STOP HEALTHY / +1 SPARSE",
                    "FLORA TONIGHT / STOP SPARSE / +1 SPARSE",
                ],
            ),
            (
                "ja-JP",
                [
                    "KONYA SHOKUSEI / YAME KENKOU / +1 KENKOU",
                    "! KONYA SHOKUSEI / YAME KENKOU / +1 MABARA",
                    "KONYA SHOKUSEI / YAME MABARA / +1 MABARA",
                ],
            ),
        ] {
            let (mut world, mut update) = panel_world(with_gathers(&base, safe - 1), tag);
            for (step, row) in rows.into_iter().enumerate() {
                // Only today's pressure differs: the stocks and tiers shown above
                // the forecast stay as they were.
                let atlas = with_gathers(&base, safe - 1 + step as u16);
                let digest = atlas.digest().unwrap();
                world.insert_resource(RegionJournal::new(atlas));
                world.resource_mut::<TextWrites>().0 = 0;
                update.run(&mut world);
                let tone = if step == 1 { SCARCE } else { Color::WHITE };
                assert_eq!(forecast(&mut world), (row.to_owned(), tone), "{tag}");
                assert_eq!(world.resource::<TextWrites>().0, usize::from(step > 0));
                let journal = world.resource::<RegionJournal>();
                assert_eq!(journal.as_ref().digest().unwrap(), digest);
            }
        }
    }

    #[test]
    fn forecast_says_when_one_more_gather_is_too_late_or_refused() {
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        let base = with_gathers(&base, safe);
        let ticks = base.region([0, 0]).unwrap();
        let ticks = u64::from(ticks.task_ticks(0, Task::Gather).unwrap());

        let in_time = at_tick(&base, DAY_TICKS - ticks);
        let late = at_tick(&base, DAY_TICKS - ticks + 1);
        let (mut world, mut update) = panel_world(in_time, "en-US");
        assert_eq!(
            forecast(&mut world),
            (
                "! FLORA TONIGHT / STOP HEALTHY / +1 SPARSE".to_owned(),
                SCARCE
            )
        );
        world.insert_resource(RegionJournal::new(late));
        for (tag, row) in [
            ("en-US", "FLORA TONIGHT / STOP HEALTHY / +1 TOO LATE"),
            ("ja-JP", "KONYA SHOKUSEI / YAME KENKOU / +1 JIKANGIRE"),
        ] {
            world.insert_resource(Speech::new(tag));
            update.run(&mut world);
            assert_eq!(forecast(&mut world), (row.to_owned(), Color::WHITE));
        }

        // Work already under way needs only its remaining ticks.
        let mut working = at_tick(&base, DAY_TICKS - ticks);
        for _ in 0..10 {
            working.step(&[RegionIntent::Gather]).unwrap();
        }
        let next = |atlas: &Atlas| NextGather::solo(atlas.region([0, 0]).unwrap());
        assert_eq!(next(&working), NextGather::Ready);
        // Letting go drops the progress, and a fresh start no longer fits.
        working.step(&[RegionIntent::Move([0; 3])]).unwrap();
        assert_eq!(next(&working), NextGather::Late);

        // A full bag refuses the gather.
        let mut full = base;
        while full
            .region([0, 0])
            .unwrap()
            .check(0, RegionIntent::Gather)
            .is_ok()
        {
            full.step(&[RegionIntent::Gather]).unwrap();
        }
        assert_eq!(next(&full), NextGather::Blocked);
        world.insert_resource(RegionJournal::new(full));
        for (tag, end) in [("en-US", " / +1 BLOCKED"), ("ja-JP", " / +1 IMA FUKA")] {
            world.insert_resource(Speech::new(tag));
            update.run(&mut world);
            let (row, tone) = forecast(&mut world);
            assert!(row.ends_with(end) && !row.starts_with('!'), "{row}");
            assert_eq!(tone, Color::WHITE);
        }
    }

    #[test]
    fn forecast_is_recomputed_for_every_input_and_nothing_else() {
        let atlas = with_gathers(&gathered_atlas(), 4);
        let sim = atlas.region([0, 0]).unwrap();
        let stock = sim.wilds_effective_ecology().unwrap();
        let key = ForecastKey {
            region: crate::REGION,
            biome: sim.wilds_biome(),
            rev: sim.living_rev(),
            day: sim.clock().day,
            stock: Some(stock),
            pressure: sim.living().wilds.pressure_today,
            gathers_flora: sim.wilds_gather_affects_flora(),
        };
        let real = sim.wilds_tonight().unwrap();
        let stale = [RegionEcology {
            flora_bp: 1,
            ..stock
        }; 2];
        let mut cache = RefreshCache {
            forecast: Some((key, stale)),
            ..default()
        };
        assert_eq!(
            cache.tonight(key, || sim.wilds_tonight()),
            Some(stale),
            "reused"
        );

        let mut region = key;
        region.region.x += 1;
        let other_biome = if key.biome == BiomeKind::HighlandPine {
            BiomeKind::CoastalMist
        } else {
            BiomeKind::HighlandPine
        };
        let pressure = |edit: fn(&mut HarvestPressure)| {
            let mut changed = key;
            edit(&mut changed.pressure);
            changed
        };
        let stocks = |edit: fn(&mut RegionEcology)| {
            let mut changed = stock;
            edit(&mut changed);
            ForecastKey {
                stock: Some(changed),
                ..key
            }
        };
        for changed in [
            region,
            ForecastKey {
                biome: other_biome,
                ..key
            },
            ForecastKey {
                gathers_flora: !key.gathers_flora,
                ..key
            },
            ForecastKey { rev: 2, ..key },
            ForecastKey {
                day: key.day + 1,
                ..key
            },
            ForecastKey { stock: None, ..key },
            stocks(|e| e.flora_bp -= 1),
            stocks(|e| e.prey_bp -= 1),
            stocks(|e| e.predator_bp -= 1),
            stocks(|e| e.soil_bp -= 1),
            stocks(|e| e.last_updated_day += 1),
            pressure(|p| p.flora_bp += 1),
            pressure(|p| p.prey_bp += 1),
            pressure(|p| p.predator_bp += 1),
        ] {
            cache.forecast = Some((key, stale));
            assert_eq!(cache.tonight(changed, || sim.wilds_tonight()), Some(real));
            assert!(cache.forecast == Some((changed, real)));
        }
    }

    /// What a client seated on a server running `atlas` receives.
    fn seated(atlas: &Atlas) -> Snapshot {
        let copy = Atlas::restore(elnath_worldgen::generate, &atlas.save().unwrap()).unwrap();
        crate::live::tests::seat(copy).2
    }

    fn rows(world: &mut World) -> [String; 3] {
        let mut out: [String; 3] = default();
        for (line, text) in world.query::<(&Line, &Text)>().iter(world) {
            out[match line {
                Line::Header => 0,
                Line::Ecology => 1,
                Line::Forecast => 2,
            }]
            .clone_from(&text.0);
        }
        out
    }

    fn fill_width(world: &mut World) -> f32 {
        let node = world
            .query_filtered::<&Node, With<Fill>>()
            .single(world)
            .unwrap();
        let Val::Percent(width) = node.width else {
            panic!("{:?}", node.width);
        };
        width
    }

    #[test]
    fn connected_forecast_matches_solo_from_no_pressure_to_heavy() {
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        // The server sends the pressure its own region holds.
        let received = seated(&with_gathers(&base, safe));
        assert_eq!(received.owner.board.wilds.pressure.flora_bp, safe * 250);
        assert_eq!(received.owner.material, ItemKind::Reed);

        for tag in ["en-US", "ja-JP"] {
            let (mut online, mut update) = session_world(received.clone(), tag);
            for gathers in [0, safe, safe + 1, 39] {
                // A save leaves out a pressure of zero, so it cannot be edited in.
                let solo = match gathers {
                    0 => reed_atlas(),
                    _ => with_gathers(&base, gathers),
                };
                online.resource_mut::<Snapshot>().owner.board.wilds.pressure = HarvestPressure {
                    flora_bp: gathers * 250,
                    ..default()
                };
                update.run(&mut online);
                let (mut solo, _) = panel_world(solo, tag);
                let shown = forecast(&mut online);
                assert_eq!(shown, forecast(&mut solo), "{tag} {gathers}");
                assert_eq!(shown.1 == SCARCE, gathers == safe, "{tag} {gathers}");
                let [header, ecology, _] = rows(&mut online);
                assert_eq!(ecology, rows(&mut solo)[1]);
                assert!(header.contains("/ -- "), "{header}");
                assert_eq!(fill_width(&mut online), fill_width(&mut solo));
            }
        }
    }

    #[test]
    fn the_connected_desktop_shows_the_forecast_and_the_plot_sites() {
        use crate::live::tests::{connect, frame, lines, press};
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        let (mut app, _server) = connect(with_gathers(&base, safe), "en-US");
        press(&mut app, KeyCode::KeyY);
        frame(&mut app, 17);
        frame(&mut app, 17);
        let text = lines(&mut app);
        assert!(
            text.contains("! FLORA TONIGHT / STOP HEALTHY / +1 SPARSE"),
            "{text}"
        );
        assert!(text.contains("#1  (") && text.contains("FLOW "), "{text}");
    }

    #[test]
    fn connected_tonight_equals_the_simulation_in_every_biome() {
        for base in biome_atlases() {
            for atlas in [with_flora(&base, 6_400), base] {
                let journal = RegionJournal::new(atlas);
                let sim = journal.sim();
                let inputs = Reading::solo(&journal).unwrap().inputs;
                let now = sim.wilds_effective_ecology().unwrap();
                assert_eq!(
                    Some(connected_tonight(&inputs, now)),
                    sim.wilds_tonight(),
                    "{:?}",
                    inputs.biome
                );
            }
        }
        // On reed ground the cost of one more gather matches too.
        let journal = RegionJournal::new(gathered_atlas());
        let inputs = Reading::solo(&journal).unwrap().inputs;
        assert!(inputs.gathers_flora);
        let now = journal.sim().wilds_effective_ecology().unwrap();
        let [stop, one_more] = connected_tonight(&inputs, now);
        assert_ne!(stop, one_more);
        assert_eq!(Some([stop, one_more]), journal.sim().wilds_tonight());
    }

    #[test]
    fn connected_forecast_says_when_a_gather_is_late_or_visibly_refused() {
        use elnath_core::{Item, craft_session::SessionStatus};
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        let ready = seated(&with_gathers(&base, safe));
        let next = NextGather::connected;
        assert_eq!(next(&ready), NextGather::Ready);

        let full = ready.owner.work_ticks[0];
        let mut edge = ready.clone();
        edge.tick = DAY_TICKS - u64::from(full);
        assert_eq!(next(&edge), NextGather::Ready);
        edge.tick += 1;
        assert_eq!(next(&edge), NextGather::Late);
        let (mut world, _) = session_world(edge.clone(), "en-US");
        assert!(forecast(&mut world).0.ends_with("+1 TOO LATE"));
        // Only the remaining work has to fit.
        edge.owner.task = Some((Task::Gather, 1));
        assert_eq!(next(&edge), NextGather::Ready);

        let refused = |edit: &dyn Fn(&mut elnath_net::OwnerState)| {
            let mut snapshot = ready.clone();
            edit(&mut snapshot.owner);
            assert_eq!(next(&snapshot), NextGather::Blocked);
            let (mut world, _) = session_world(snapshot, "en-US");
            let (row, tone) = forecast(&mut world);
            assert!(row.ends_with("+1 BLOCKED"), "{row}");
            assert_eq!(tone, Color::WHITE);
        };
        refused(&|owner| {
            while !owner.inventory.is_full() {
                let item = Item::raw_with_purity(ItemKind::Reed, 50);
                owner.inventory.add(item).unwrap();
            }
        });
        refused(&|owner| {
            let mastery = &mut owner.mastery.mastery;
            mastery.status = Some(SessionStatus::Active);
            mastery.active_recipe = Some(elnath_core::RECIPE_POT);
        });
        refused(&|owner| {
            owner.mastery.fighter.action = CombatActionState::Staggered { remaining_ticks: 5 };
        });
    }

    #[test]
    fn connected_gather_is_blocked_only_while_dodging_or_flinching() {
        use elnath_sim::StrikeWeight::{Heavy, Light};
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        let ready = seated(&with_gathers(&base, safe));
        assert_eq!(ready.action.kind, ActionKind::Neutral);
        let (mut world, mut update) = session_world(ready, "en-US");
        for (kind, expected) in [
            (ActionKind::Neutral, NextGather::Ready),
            (ActionKind::Dodge, NextGather::Blocked),
            (ActionKind::Neutral, NextGather::Ready),
            (ActionKind::Flinch, NextGather::Blocked),
            // The simulation accepts a gather in all of these.
            (ActionKind::Startup(Light), NextGather::Ready),
            (ActionKind::Active(Heavy), NextGather::Ready),
            (ActionKind::Recovery, NextGather::Ready),
            (ActionKind::Guard, NextGather::Ready),
        ] {
            let mut snapshot = world.resource_mut::<Snapshot>();
            snapshot.action.kind = kind;
            assert_eq!(NextGather::connected(&snapshot), expected, "{kind:?}");
            update.run(&mut world);
            let (row, _) = forecast(&mut world);
            let blocked = expected == NextGather::Blocked;
            assert_eq!(row.ends_with("+1 BLOCKED"), blocked, "{kind:?}: {row}");
        }
    }

    #[test]
    fn connected_refresh_allocates_nothing_and_stays_finite() {
        for tag in ["en-US", "ja-JP"] {
            let mut snapshot = crate::live::tests::network_snapshot();
            snapshot.owner.material = ItemKind::Reed;
            let (mut world, mut update) = session_world(snapshot, tag);
            let shown = |world: &mut World| {
                *world
                    .query_filtered::<&Visibility, With<Panel>>()
                    .single(world)
                    .unwrap()
            };
            // No living rules means nothing to forecast.
            assert_eq!(shown(&mut world), Visibility::Hidden);
            world.resource_mut::<Snapshot>().owner.board.living_rev = 1;
            update.run(&mut world);
            assert_eq!(shown(&mut world), Visibility::Inherited);

            world.resource_mut::<Meter>().allocs = 0;
            world.resource_mut::<TextWrites>().0 = 0;
            for _ in 0..60 {
                world.resource_mut::<Snapshot>().tick += 1;
                update.run(&mut world);
            }
            assert_eq!(world.resource::<Meter>().allocs, 0, "{tag}");
            assert_eq!(world.resource::<TextWrites>().0, 0, "{tag}");

            for (x, stock_bp, pressure_bp) in [
                (0, 0, 0),
                (0, CAPACITY_BP, CAPACITY_BP),
                (1, 0, CAPACITY_BP),
                (2, CAPACITY_BP, 0),
            ] {
                let mut snapshot = world.resource_mut::<Snapshot>();
                snapshot.region.x = x;
                let wilds = &mut snapshot.owner.board.wilds;
                wilds.ecology = Some(RegionEcology {
                    flora_bp: stock_bp,
                    prey_bp: stock_bp,
                    predator_bp: stock_bp,
                    soil_bp: stock_bp,
                    last_updated_day: 0,
                });
                wilds.pressure = HarvestPressure {
                    flora_bp: pressure_bp,
                    prey_bp: pressure_bp,
                    predator_bp: pressure_bp,
                };
                update.run(&mut world);
                let width = fill_width(&mut world);
                assert!((0. ..=100.).contains(&width), "{width}");
                assert_eq!(world.resource::<Meter>().allocs, 0, "{tag} {x}");
            }
        }
    }

    #[test]
    fn no_session_hides_the_panel_and_leaves_no_stale_cue() {
        let base = gathered_atlas();
        let safe = last_safe_gathers(base.region([0, 0]).unwrap().wilds_biome());
        let (mut world, mut update) = panel_world(with_gathers(&base, safe), "en-US");
        assert_eq!(forecast(&mut world).1, SCARCE);
        let shown = |world: &mut World| {
            *world
                .query_filtered::<&Visibility, With<Panel>>()
                .single(world)
                .unwrap()
        };
        assert_eq!(shown(&mut world), Visibility::Inherited);

        // Neither a `RegionJournal` nor a `Snapshot`.
        world.remove_resource::<RegionJournal>();
        world.resource_mut::<TextWrites>().0 = 0;
        world.resource_mut::<Meter>().allocs = 0;
        for _ in 0..10 {
            update.run(&mut world);
        }
        assert_eq!(shown(&mut world), Visibility::Hidden);
        assert_eq!(world.resource::<TextWrites>().0, 0);
        assert_eq!(world.resource::<Meter>().allocs, 0);

        world.insert_resource(RegionJournal::new(base));
        update.run(&mut world);
        assert_eq!(shown(&mut world), Visibility::Inherited);
        let (row, tone) = forecast(&mut world);
        assert!(!row.starts_with('!'), "{row}");
        assert_eq!(tone, Color::WHITE);
    }

    #[test]
    fn widest_rows_fit_inside_the_panel_without_touching() {
        for tag in ["en-US", "ja-JP"] {
            let speech = Speech::new(tag);
            let widest = |keys: &[&str]| {
                let labels = keys.iter().map(|key| speech.label(key));
                labels.max_by_key(String::len).unwrap()
            };
            let tiers = [
                "wilds-tier-scarce",
                "wilds-tier-sparse",
                "wilds-tier-healthy",
                "wilds-tier-lush",
            ];
            let tier = widest(&tiers);
            let plain = widest(
                &[
                    &tiers[..],
                    &["wilds-forecast-late", "wilds-forecast-blocked"],
                ]
                .concat(),
            );
            let rows = [
                tr!(
                    speech,
                    "wilds-forecast",
                    stop = tier.as_str(),
                    more = plain.as_str()
                ),
                tr!(
                    speech,
                    "wilds-forecast-loss",
                    stop = tier.as_str(),
                    more = tier.as_str()
                ),
            ];
            for row in rows {
                let mut app = hud::tests::layout(Speech::new(tag));
                let world = app.world_mut();
                world.insert_resource(RegionJournal::new(living_atlas()));
                world.run_system_once(spawn).unwrap();
                world.run_system_once(refresh).unwrap();
                let panel = world
                    .query_filtered::<Entity, With<Panel>>()
                    .single(world)
                    .unwrap();
                for (line, mut text) in world.query::<(&Line, &mut Text)>().iter_mut(world) {
                    if matches!(line, Line::Forecast) {
                        text.0.clone_from(&row);
                    }
                }
                let mut texts = hud::tests::placed(&mut app);
                texts.retain(|(parent, ..)| *parent == panel);
                texts.sort_by(|a, b| a.1.min.y.total_cmp(&b.1.min.y));
                assert_eq!(texts.len(), 3, "{tag}");
                assert_eq!(texts[2].3, row, "{tag} forecast was cut short");

                let world = app.world_mut();
                let mut boxes = world.query::<(&ComputedNode, &UiGlobalTransform)>();
                let (node, at) = boxes.get(world, panel).unwrap();
                let area = Rect::from_center_size(at.translation, node.size);
                assert_eq!(node.size, vec2(368., 58.), "{tag}");
                let fill = world
                    .query_filtered::<&ChildOf, With<Fill>>()
                    .single(world)
                    .unwrap()
                    .parent();
                let (node, at) = boxes.get(world, fill).unwrap();
                let bar = Rect::from_center_size(at.translation, node.size);
                let mut rects: Vec<Rect> = texts.iter().map(|text| text.1).collect();
                rects.push(bar);
                for pair in rects.windows(2) {
                    assert!(pair[0].max.y <= pair[1].min.y, "{tag} {pair:?}");
                }
                for rect in rects {
                    assert_eq!(area.union(rect), area, "{tag} {rect:?} leaves {area:?}");
                }
            }
        }
    }

    /// One living region per biome, in the order of [`BiomeKind::ALL`].
    fn biome_atlases() -> [Atlas; 4] {
        BiomeKind::ALL.map(|biome| {
            let seed = (0..)
                .find(|&seed| elnath_worldgen::classify_biome(seed, 0, 0) == biome)
                .unwrap();
            let atlas = living_atlas_from(seed);
            assert_eq!(atlas.region([0, 0]).unwrap().wilds_biome(), biome);
            atlas
        })
    }

    fn with_flora(atlas: &Atlas, flora_bp: u16) -> Atlas {
        let biome = atlas.region([0, 0]).unwrap().wilds_biome();
        let stock = RegionEcology {
            flora_bp,
            ..RegionEcology::at_carrying_capacity(biome, 0)
        };
        // `living` is the last field of a region, left out while unpopulated.
        let end = "]],\"living_rev\":1";
        let living = format!(
            ",\"living\":{{\"rev\":1,\"wilds\":{{\"ecology\":{}}}}}",
            serde_json::to_string(&stock).unwrap()
        );
        let atlas = edited(atlas, &[(format!("}}{end}"), format!("{living}}}{end}"))]);
        let sim = atlas.region([0, 0]).unwrap();
        assert_eq!(sim.wilds_ecology(), Some(stock));
        // Work out the spawns now, so a metered refresh does not.
        sim.wilds_pack();
        atlas
    }

    /// The panel on a 1280x720 HUD, refreshed by the same system every frame.
    fn scale_app(atlas: Atlas) -> App {
        let mut app = hud::tests::layout(Speech::new("en-US"));
        app.insert_resource(RegionJournal::new(atlas));
        app.world_mut().run_system_once(spawn).unwrap();
        app.add_systems(Update, refresh);
        app
    }

    fn panel_shown(app: &mut App) -> bool {
        let world = app.world_mut();
        world
            .query_filtered::<&InheritedVisibility, With<Panel>>()
            .single(world)
            .unwrap()
            .get()
    }

    fn row_of(app: &mut App, wanted: fn(&Line) -> bool) -> String {
        let world = app.world_mut();
        let mut rows = world.query::<(&Line, &Text)>();
        let row = rows.iter(world).find(|(line, _)| wanted(line)).unwrap();
        row.1.0.clone()
    }

    /// The lowest stock of the sparse, healthy and lush tiers, read off the simulation.
    fn boundaries(biome: BiomeKind) -> [u16; 3] {
        let cap = BiomeEcologyParams::for_biome(biome).flora_cap_bp;
        [
            AbundanceTier::Sparse,
            AbundanceTier::Healthy,
            AbundanceTier::Lush,
        ]
        .map(|tier| {
            (0..=CAPACITY_BP)
                .find(|&bp| AbundanceTier::from_bp(bp, cap) == tier)
                .unwrap()
        })
    }

    /// Check the laid-out fill and marks for `biome` at `flora_bp`.
    fn assert_scale(app: &mut App, biome: BiomeKind, flora_bp: u16) {
        let case = format!("{biome:?} {flora_bp}");
        let world = app.world_mut();
        let rect = |(node, at): (&ComputedNode, &UiGlobalTransform)| {
            Rect::from_center_size(at.translation, node.size)
        };
        let mut panel = world.query_filtered::<(&ComputedNode, &UiGlobalTransform), With<Panel>>();
        let panel = rect(panel.single(world).unwrap());
        let mut fill =
            world.query_filtered::<(&ComputedNode, &UiGlobalTransform, &ChildOf), With<Fill>>();
        let (node, at, parent) = fill.single(world).unwrap();
        let (fill, parent) = (rect((node, at)), parent.parent());
        let mut boxes = world.query::<(&ComputedNode, &UiGlobalTransform)>();
        let track = rect(boxes.get(world, parent).unwrap());
        assert_eq!(track.width(), TRACK_PX as f32, "{case}");
        let at_stock = |bp: u16| track.min.x + track.width() * f32::from(bp) / 10_000.;
        assert!((fill.max.x - at_stock(flora_bp)).abs() <= 0.5, "{case}");

        let mut marks = world.query::<(&TierMark, &ComputedNode, &UiGlobalTransform, &ChildOf)>();
        let mut marks: Vec<_> = marks
            .iter(world)
            .map(|(mark, node, at, mark_parent)| {
                assert_eq!(mark_parent.parent(), parent);
                (mark.0, rect((node, at)))
            })
            .collect();
        marks.sort_by_key(|mark| mark.0);
        assert_eq!(marks.len(), 3, "{case}");
        for ((pct, mark), boundary) in marks.into_iter().zip(boundaries(biome)) {
            let off = (mark.center().x - at_stock(boundary)).abs();
            assert!(off <= 0.5, "{case} {pct}% mark is {off} px off");
            assert_eq!(mark.size(), vec2(2., 3.), "{case}");
            assert_eq!(mark.min.y, track.max.y, "{case} mark covers the track");
            assert!(mark.intersect(fill).is_empty(), "{case}");
            assert_eq!(panel.union(mark), panel, "{case} mark leaves the panel");
        }
        let screen = Rect::new(0., 0., 1280., 720.);
        assert_eq!(screen.union(panel), screen, "{case}");
    }

    const LOCALE_TIERS: [(&str, &str, [&str; 4]); 2] = [
        ("en-US", "FLORA", ["SCARCE", "SPARSE", "HEALTHY", "LUSH"]),
        (
            "ja-JP",
            "SHOKUSEI",
            ["KISHOU", "MABARA", "KENKOU", "YUTAKA"],
        ),
    ];

    #[test]
    fn pasture_scale_marks_every_tier_boundary() {
        let bases = biome_atlases();
        let mut app = scale_app(with_flora(&bases[0], 1));
        let mut cases = 0;
        for (base, biome) in bases.iter().zip(BiomeKind::ALL) {
            for (below, boundary) in boundaries(biome).into_iter().enumerate() {
                for (stock, tier) in [
                    (boundary - 1, below),
                    (boundary, below + 1),
                    (boundary + 1, below + 1),
                ] {
                    let atlas = with_flora(base, stock);
                    let digest = atlas.digest().unwrap();
                    app.insert_resource(RegionJournal::new(atlas));
                    for (tag, flora, tiers) in LOCALE_TIERS {
                        app.insert_resource(Speech::new(tag));
                        hud::tests::placed(&mut app);
                        assert!(panel_shown(&mut app));
                        assert_scale(&mut app, biome, stock);
                        let row = row_of(&mut app, |line| matches!(line, Line::Ecology));
                        let label = format!("{flora} {} / ", tiers[tier]);
                        assert!(row.starts_with(&label), "{tag} {biome:?} {stock}: {row}");
                        cases += 1;
                    }
                    let journal = app.world().resource::<RegionJournal>();
                    assert_eq!(journal.as_ref().digest().unwrap(), digest);
                }
            }
        }
        assert_eq!(cases, 72);
    }

    #[test]
    fn pasture_scale_follows_the_biome_at_an_unchanged_stock() {
        const STOCK_BP: u16 = 6_400;
        let bases = biome_atlases();
        let tiers = [2, 3, 3, 2];
        let mut app = scale_app(with_flora(&bases[3], STOCK_BP));
        for (tag, flora, labels) in LOCALE_TIERS {
            app.insert_resource(Speech::new(tag));
            for ((base, biome), tier) in bases.iter().zip(BiomeKind::ALL).zip(tiers) {
                app.insert_resource(RegionJournal::new(with_flora(base, STOCK_BP)));
                let texts = hud::tests::placed(&mut app);
                assert_scale(&mut app, biome, STOCK_BP);
                let row = row_of(&mut app, |line| matches!(line, Line::Ecology));
                let label = format!("{flora} {} / ", labels[tier]);
                assert!(row.starts_with(&label), "{tag} {biome:?}: {row}");
                // The regional title and the count after it are shown whole.
                let title = row_of(&mut app, |line| matches!(line, Line::Header));
                let (region, count) = if tag == "en-US" {
                    ("REGION / ", " ACTIVE)")
                } else {
                    ("CHIIKI / ", " KATSUDOU)")
                };
                assert!(
                    title.starts_with(region) && title.ends_with(count),
                    "{title}"
                );
                assert!(texts.iter().any(|text| text.3 == title), "{title}");
            }
        }

        // A warm refresh moves the marks without touching the heap.
        let (mut world, mut update) = panel_world(with_flora(&bases[3], STOCK_BP), "en-US");
        let lefts = |world: &mut World| {
            let mut marks = world.query::<(&TierMark, &Node)>();
            marks.iter(world).map(|(_, n)| n.left).collect::<Vec<_>>()
        };
        for base in &bases {
            let before = lefts(&mut world);
            world.insert_resource(RegionJournal::new(with_flora(base, STOCK_BP)));
            world.resource_mut::<Meter>().allocs = 0;
            update.run(&mut world);
            assert_eq!(world.resource::<Meter>().allocs, 0);
            assert_ne!(lefts(&mut world), before);
        }
    }

    #[test]
    fn pasture_scale_is_current_when_a_hidden_panel_returns() {
        let [meadow, highland, riverside, _] = biome_atlases().map(|base| with_flora(&base, 6_400));
        let mut app = scale_app(meadow);
        hud::tests::placed(&mut app);
        assert!(panel_shown(&mut app));

        // The customizer hides the panel, and the region changes behind it.
        app.world_mut()
            .resource_mut::<crate::customizer::Studio>()
            .open = true;
        app.insert_resource(RegionJournal::new(highland));
        hud::tests::placed(&mut app);
        assert!(!panel_shown(&mut app));
        app.world_mut()
            .resource_mut::<crate::customizer::Studio>()
            .open = false;
        hud::tests::placed(&mut app);
        assert!(panel_shown(&mut app));
        assert_scale(&mut app, BiomeKind::HighlandPine, 6_400);

        // No session at all.
        app.world_mut().remove_resource::<RegionJournal>();
        hud::tests::placed(&mut app);
        assert!(!panel_shown(&mut app));
        app.insert_resource(RegionJournal::new(riverside));
        hud::tests::placed(&mut app);
        assert!(panel_shown(&mut app));
        assert_scale(&mut app, BiomeKind::RiversideStone, 6_400);
    }
}
