//! Satoyama tea garden plots (`TendPlot` + midnight catch-up) and lazy
//! derived hydrology siting.
use super::*;
use crate::Weather;
use elnath_core::agronomy::{BPS_MAX, Cultivar, SEASON_CYCLE_DAYS, TeaPlot};
use elnath_worldgen::hydrology::HydrologyBake;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Maximum active terraced tea plots per region.
pub const MAX_REGION_PLOTS: usize = 4;

/// Maximum horizontal distance from a plot site centre to plant, tend, or harvest.
const PLOT_REACH_MM: i64 = 2_500;
/// Minimum clearance from building walls for a terraced tea plot site.
const PLOT_BUILDING_CLEARANCE_MM: i64 = 1_500;
/// Minimum clearance from paved roads and plazas for a terraced tea plot site.
const PLOT_ROAD_MARGIN_MM: i32 = 1_000;
/// Terrace edge half-extent checked against [`Shore::submerged`].
const PLOT_DRY_PAD_MM: i32 = 500;
/// Preferred minimum horizontal spacing between distinct terraced plot sites (6 m).
const PREFERRED_SITE_SPACING_MM: i64 = 6_000;
/// Fallback spacing on compact regions if fewer than [`MAX_REGION_PLOTS`] sites fit at 6 m.
const FALLBACK_SITE_SPACING_MM: i64 = 2_000;
/// Chebyshev radius (in grid samples) used to score nearby stream `flow_acc`.
const NEARBY_FLOW_RADIUS: usize = 2;
/// Maximum rainfall basis-point bonus granted by nearby stream flow accumulation.
const MAX_STREAM_BONUS_BP: u32 = 2_000;
/// Flow-accumulation count at which the stream proximity bonus saturates.
const STREAM_BONUS_SATURATION_CELLS: u32 = 64;

/// Soil moisture boost applied by [`PlotAction::Water`] (`+25%`).
const WATER_BOOST_BP: u16 = 2_500;
/// Soil fertility boost applied by [`PlotAction::Mulch`] (`+15%`).
const MULCH_FERTILITY_BOOST_BP: u16 = 1_500;
/// Overhead *honzu* reed-mat shade cloth density applied by `PlotAction::Shade(true)` (`80%`).
const SHADE_CLOTH_BP: u16 = 8_000;

/// Player gardening action submitted via [`RegionIntent::TendPlot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlotAction {
    Plant(Cultivar),
    Water,
    Mulch,
    Shade(bool),
    Prune,
    Harvest,
}

/// Persistent regional tea garden plots and slot ownership (omitted when empty).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plots {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plots: BTreeMap<u8, TeaPlot>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub owners: BTreeMap<u8, u16>,
}

impl Plots {
    pub fn is_empty(&self) -> bool {
        self.plots.is_empty() && self.owners.is_empty()
    }

    pub fn owner(&self, slot: u8) -> Option<u16> {
        self.owners.get(&slot).copied()
    }

    pub fn get(&self, slot: u8) -> Option<(u16, TeaPlot)> {
        let &plot = self.plots.get(&slot)?;
        let &owner = self.owners.get(&slot)?;
        Some((owner, plot))
    }

    pub fn valid(&self, actors: usize, day: u64) -> bool {
        self.plots.len() <= MAX_REGION_PLOTS
            && self.owners.len() == self.plots.len()
            && self.plots.iter().all(|(&slot, plot)| {
                usize::from(slot) < MAX_REGION_PLOTS
                    && self
                        .owners
                        .get(&slot)
                        .is_some_and(|&owner| usize::from(owner) < actors)
                    && u64::from(plot.last_updated_day()) <= day
            })
    }
}

/// One terraced plot site as sent to a client. Its index in the list is the
/// plot slot, and the terrain under `xz_mm` gives its height.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotSiteView {
    /// Region-local X and Z.
    pub xz_mm: [i32; 2],
    /// Nearby stream flow accumulation, in grid cells.
    pub flow: u32,
}

/// Public plots board summary for Wave 1 `N0` protocol wiring.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotsView {
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_REGION_PLOTS>")]
    pub plots: Vec<(u8, TeaPlot)>,
    #[serde(deserialize_with = "elnath_core::bounded::<_, _, MAX_REGION_PLOTS>")]
    pub owners: Vec<(u8, u16)>,
}

impl PlotsView {
    pub fn owner(&self, slot: u8) -> Option<u16> {
        self.owners
            .iter()
            .find_map(|&(s, owner)| (s == slot).then_some(owner))
    }
}

/// Derived, unsaved terraced tea plot site ranked by nearby stream flow accumulation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PlotSite {
    pub slot: u8,
    pub position: PositionMm,
    pub nearby_flow_acc: u32,
    pub stream_bonus_bp: u16,
}

/// Lazy, unsaved hydrology bake and derived plot sites for one region.
pub(super) struct HydrologyCache {
    pub bake: HydrologyBake,
    pub sites: Vec<PlotSite>,
}

/// Read-only terrain/surface references passed into [`midnight`] so untouched
/// regions without plots never trigger the lazy hydrology bake.
#[derive(Clone, Copy)]
pub(super) struct MidnightHydrology<'a> {
    pub surface: &'a RegionSurface,
    pub shore: &'a Shore,
    pub obstacles: &'a Obstacles,
    pub side: i32,
    pub spacing_mm: i32,
}

fn stream_bonus_bp(nearby_flow_acc: u32) -> u16 {
    let excess = nearby_flow_acc
        .saturating_sub(1)
        .min(STREAM_BONUS_SATURATION_CELLS);
    ((excess * MAX_STREAM_BONUS_BP) / STREAM_BONUS_SATURATION_CELLS) as u16
}

fn daily_rainfall_bp(weather: Weather, stream_bonus_bp: u16) -> u16 {
    let weather_bp: u16 = match weather {
        Weather::Clear => 2_800,
        Weather::Breeze => 3_800,
        Weather::Rain => 7_200,
        Weather::Storm => 9_200,
    };
    weather_bp.saturating_add(stream_bonus_bp).min(BPS_MAX)
}

fn nearby_max_flow_acc(bake: &HydrologyBake, gx: usize, gz: usize) -> u32 {
    let min_x = gx.saturating_sub(NEARBY_FLOW_RADIUS);
    let max_x = (gx + NEARBY_FLOW_RADIUS).min(bake.width.saturating_sub(1));
    let min_z = gz.saturating_sub(NEARBY_FLOW_RADIUS);
    let max_z = (gz + NEARBY_FLOW_RADIUS).min(bake.height.saturating_sub(1));
    let mut best = 1u32;
    for nz in min_z..=max_z {
        let row = nz * bake.width;
        for nx in min_x..=max_x {
            let acc = bake.flow_acc[row + nx];
            if acc > best {
                best = acc;
            }
        }
    }
    best
}

fn dry_terrace(shore: &Shore, pos: [i32; 2], width_mm: i32, check_pad: bool) -> bool {
    if shore.submerged(pos) {
        return false;
    }
    if !check_pad {
        return true;
    }
    let clamp = |v: i32| v.clamp(0, width_mm);
    [
        [clamp(pos[0] - PLOT_DRY_PAD_MM), pos[1]],
        [clamp(pos[0] + PLOT_DRY_PAD_MM), pos[1]],
        [pos[0], clamp(pos[1] - PLOT_DRY_PAD_MM)],
        [pos[0], clamp(pos[1] + PLOT_DRY_PAD_MM)],
    ]
    .into_iter()
    .all(|pt| !shore.submerged(pt))
}

fn far_enough(a: [i32; 2], b: [i32; 2], min_mm: i64) -> bool {
    let dx = i128::from(a[0]) - i128::from(b[0]);
    let dz = i128::from(a[1]) - i128::from(b[1]);
    let r = i128::from(min_mm);
    dx * dx + dz * dz >= r * r
}

fn derive_hydrology_cache(
    surface: &RegionSurface,
    shore: &Shore,
    obstacles: &Obstacles,
    side_i32: i32,
    spacing_mm: i32,
) -> HydrologyCache {
    let side = usize::from(surface.side);
    // Exact equivalent of `HydrologyBake::bake_region` without duplicating
    // unrelated `Region` fields (scatter, biome_weights, buildings) in memory.
    let bake = HydrologyBake::bake(side, side, &surface.heights_mm).unwrap_or_else(|_| {
        HydrologyBake::bake(0, 0, &[]).expect("empty hydrology bake is always valid")
    });
    if side < 3 || spacing_mm <= 0 || bake.cell_count() != side * side {
        return HydrologyCache {
            bake,
            sites: Vec::new(),
        };
    }

    let width_mm = (side_i32 - 1).saturating_mul(spacing_mm);
    let spacing_u32 = spacing_mm as u32;
    let level_limit = spacing_u32 / 4;
    let walkable_limit = spacing_u32 / 2;

    // Candidate tuple: (padded_dry_penalty, steep_penalty, Reverse(nearby_flow), Reverse(local_flow),
    // max_slope_diff, gz, gx, height_mm, pos_xz, nearby_flow)
    type Candidate = (
        bool,
        bool,
        Reverse<u32>,
        Reverse<u32>,
        u32,
        usize,
        usize,
        i32,
        [i32; 2],
        u32,
    );
    let mut candidates: Vec<Candidate> = Vec::new();

    for gz in 1..(side - 1) {
        for gx in 1..(side - 1) {
            let idx = gz * side + gx;
            let pos = [gx as i32 * spacing_mm, gz as i32 * spacing_mm];
            if shore.submerged(pos) {
                continue;
            }
            if !obstacles.open(pos, PLOT_BUILDING_CLEARANCE_MM) {
                continue;
            }
            if surface
                .paved
                .iter()
                .any(|rect| rect.within_margin(pos, PLOT_ROAD_MARGIN_MM))
            {
                continue;
            }
            let h = surface.heights_mm[idx];
            let max_diff = [idx - side, idx - 1, idx + 1, idx + side]
                .into_iter()
                .map(|nb| h.abs_diff(surface.heights_mm[nb]))
                .max()
                .unwrap_or(0);
            if max_diff > walkable_limit {
                continue;
            }
            let padded_dry = dry_terrace(shore, pos, width_mm, true);
            let steep = max_diff > level_limit;
            let nearby_flow = nearby_max_flow_acc(&bake, gx, gz);
            let local_flow = bake.flow_acc[idx];
            candidates.push((
                !padded_dry,
                steep,
                Reverse(nearby_flow),
                Reverse(local_flow),
                max_diff,
                gz,
                gx,
                h,
                pos,
                nearby_flow,
            ));
        }
    }

    candidates.sort_unstable_by_key(|c| (c.0, c.1, c.2, c.3, c.4, c.5, c.6));

    let mut chosen: Vec<([i32; 2], i32, u32)> = Vec::with_capacity(MAX_REGION_PLOTS);
    for min_spacing in [PREFERRED_SITE_SPACING_MM, FALLBACK_SITE_SPACING_MM, 1] {
        for &(_, _, _, _, _, _, _, h, pos, nearby_flow) in &candidates {
            if chosen.len() >= MAX_REGION_PLOTS {
                break;
            }
            if chosen
                .iter()
                .all(|&(other, _, _)| far_enough(pos, other, min_spacing))
            {
                chosen.push((pos, h, nearby_flow));
            }
        }
        if chosen.len() >= MAX_REGION_PLOTS {
            break;
        }
    }

    let sites = chosen
        .into_iter()
        .enumerate()
        .map(|(slot, ([x, z], y, nearby_flow_acc))| PlotSite {
            slot: slot as u8,
            position: PositionMm([x, y, z]),
            nearby_flow_acc,
            stream_bonus_bp: stream_bonus_bp(nearby_flow_acc),
        })
        .collect();

    HydrologyCache { bake, sites }
}

fn cache_for<'a>(
    surface: &'a RegionSurface,
    shore: &Shore,
    obstacles: &Obstacles,
    side: i32,
    spacing_mm: i32,
) -> &'a HydrologyCache {
    surface
        .hydrology
        .get_or_init(|| derive_hydrology_cache(surface, shore, obstacles, side, spacing_mm))
}

impl Simulation {
    /// Lazily derived hydrology bake for this region. Never serialized.
    pub fn hydrology(&self) -> &HydrologyBake {
        &cache_for(
            &self.materials,
            &self.shore,
            &self.terrain.obstacles,
            self.side,
            self.spacing_mm,
        )
        .bake
    }

    /// Returns `true` if the lazy hydrology/plot-site cache has been initialized.
    pub fn hydrology_cached(&self) -> bool {
        self.materials.hydrology.get().is_some()
    }

    /// [`Self::plot_sites`] as a client receives them. Empty at `living_rev == 0`,
    /// where no plot can be planted, and then no hydrology is baked either.
    pub fn plot_site_views(&self) -> Vec<PlotSiteView> {
        if self.living_rev() == 0 {
            return Vec::new();
        }
        self.plot_sites()
            .into_iter()
            .map(|(_, at, flow, _)| PlotSiteView {
                xz_mm: xz(at),
                flow,
            })
            .collect()
    }

    /// Deterministically derived terraced tea plot sites for this region:
    /// `(slot, position_mm, nearby_flow_acc, stream_bonus_bp)`.
    ///
    /// Lazily triggers the unsaved [`HydrologyBake`] on first use.
    pub fn plot_sites(&self) -> Vec<(u8, PositionMm, u32, u16)> {
        cache_for(
            &self.materials,
            &self.shore,
            &self.terrain.obstacles,
            self.side,
            self.spacing_mm,
        )
        .sites
        .iter()
        .map(|site| {
            (
                site.slot,
                site.position,
                site.nearby_flow_acc,
                site.stream_bonus_bp,
            )
        })
        .collect()
    }

    /// Position in region millimetres of derived terraced tea plot `slot`, if present.
    pub fn plot_site_position(&self, slot: u8) -> Option<PositionMm> {
        cache_for(
            &self.materials,
            &self.shore,
            &self.terrain.obstacles,
            self.side,
            self.spacing_mm,
        )
        .sites
        .iter()
        .find(|site| site.slot == slot)
        .map(|site| site.position)
    }

    /// Owner actor slot (`u16`) of planted tea plot `slot`, if planted.
    pub fn plot_owner(&self, slot: u8) -> Option<u16> {
        self.state.living.plots.owner(slot)
    }
}

pub(super) fn check(
    sim: &Simulation,
    actor: usize,
    plot: u8,
    action: PlotAction,
) -> Result<(), &'static str> {
    if usize::from(plot) >= MAX_REGION_PLOTS {
        return Err("Plot index out of range");
    }
    if sim.living_rev() == 0 {
        return Err(NOT_YET_IMPLEMENTED);
    }
    let actor_pos = sim.actor(actor).ok_or("Unknown actor")?;
    let owner_id = u16::try_from(actor).map_err(|_| "Actor cannot own plot")?;
    let site_pos = sim
        .plot_site_position(plot)
        .ok_or("No plot site in this region")?;
    if !within(actor_pos, xz(site_pos), PLOT_REACH_MM) {
        return Err("Move closer to the tea plot");
    }

    let plots = &sim.state.living.plots;
    match action {
        PlotAction::Plant(_) => {
            if plots.plots.contains_key(&plot) {
                return Err("Plot already planted");
            }
            Ok(())
        }
        PlotAction::Water
        | PlotAction::Mulch
        | PlotAction::Shade(_)
        | PlotAction::Prune
        | PlotAction::Harvest => {
            let existing = plots.plots.get(&plot).ok_or("Plot is empty")?;
            let owner = plots
                .owners
                .get(&plot)
                .copied()
                .ok_or("Plot has no owner")?;
            if owner != owner_id {
                return Err("Only the plot owner can tend this plot");
            }
            if matches!(action, PlotAction::Harvest) {
                if !existing.stage().is_harvestable() {
                    return Err("Tea plot is not ready to harvest");
                }
                let pack = sim.inventory(actor).ok_or("Unknown actor")?;
                if pack.is_full() {
                    return Err("Inventory full");
                }
            }
            Ok(())
        }
    }
}

/// Applies a validated [`PlotAction`] to `plots`. Returns `true` if `plots` mutated.
///
/// A harvest puts one graded tea leaf in the pack of `crafter` and trains
/// foraging. It leaves the crop standing if the pack has no room.
pub(super) fn apply(
    plots: &mut Plots,
    crafter: &mut Crafter,
    actor: usize,
    plot: u8,
    action: PlotAction,
    day: u64,
) -> bool {
    let Ok(owner_id) = u16::try_from(actor) else {
        return false;
    };
    let day_u32 = u32::try_from(day).unwrap_or(u32::MAX);
    match action {
        PlotAction::Plant(cultivar) => {
            // Slot order resolves simultaneous claims on the same empty plot.
            if plots.plots.contains_key(&plot) || plots.plots.len() >= MAX_REGION_PLOTS {
                return false;
            }
            plots.plots.insert(plot, TeaPlot::new(cultivar, day_u32));
            plots.owners.insert(plot, owner_id);
            true
        }
        PlotAction::Water => {
            if plots.owners.get(&plot) != Some(&owner_id) {
                return false;
            }
            let Some(tea) = plots.plots.get_mut(&plot) else {
                return false;
            };
            tea.water(WATER_BOOST_BP);
            true
        }
        PlotAction::Mulch => {
            if plots.owners.get(&plot) != Some(&owner_id) {
                return false;
            }
            let Some(tea) = plots.plots.get_mut(&plot) else {
                return false;
            };
            tea.mulch_chagusaba(MULCH_FERTILITY_BOOST_BP);
            true
        }
        PlotAction::Shade(shaded) => {
            if plots.owners.get(&plot) != Some(&owner_id) {
                return false;
            }
            let Some(tea) = plots.plots.get_mut(&plot) else {
                return false;
            };
            tea.set_shade(if shaded { SHADE_CLOTH_BP } else { 0 });
            true
        }
        PlotAction::Prune => {
            if plots.owners.get(&plot) != Some(&owner_id) {
                return false;
            }
            let Some(tea) = plots.plots.get_mut(&plot) else {
                return false;
            };
            tea.prune();
            true
        }
        PlotAction::Harvest => {
            // Something earlier in the tick may have filled the last slot.
            if plots.owners.get(&plot) != Some(&owner_id) || crafter.inventory().is_full() {
                return false;
            }
            let Some(Ok(report)) = plots.plots.get_mut(&plot).map(|tea| tea.harvest(day_u32))
            else {
                return false;
            };
            crafter.harvest_tea(report.purity);
            true
        }
    }
}

/// Midnight plot advancement hook. Returns `true` if `plots` changed.
pub(super) fn midnight(
    plots: &mut Plots,
    clock: &WorldClock,
    hydrology: MidnightHydrology<'_>,
) -> bool {
    if plots.plots.is_empty() {
        return false;
    }
    let cache = cache_for(
        hydrology.surface,
        hydrology.shore,
        hydrology.obstacles,
        hydrology.side,
        hydrology.spacing_mm,
    );
    let season_day = (clock.day.saturating_sub(1) % u64::from(SEASON_CYCLE_DAYS)) as u32;
    let mut changed = false;
    for (&slot, tea) in &mut plots.plots {
        if u64::from(tea.last_updated_day()) >= clock.day {
            continue;
        }
        let bonus = cache
            .sites
            .iter()
            .find(|site| site.slot == slot)
            .map_or(0, |site| site.stream_bonus_bp);
        let rainfall_bp = daily_rainfall_bp(clock.weather, bonus);
        let shade_bp = tea.shade_bp();
        tea.advance_days(1, season_day, rainfall_bp, shade_bp);
        changed = true;
    }
    changed
}

pub(super) fn view_into(plots: &Plots, out: &mut PlotsView) {
    out.plots.clear();
    out.plots.extend(plots.plots.iter().map(|(&k, &v)| (k, v)));
    out.owners.clear();
    out.owners
        .extend(plots.owners.iter().map(|(&k, &v)| (k, v)));
}

#[test]
fn a_plots_view_with_more_plots_or_owners_than_a_region_holds_is_refused() {
    views::assert_list_cap(MAX_REGION_PLOTS, |count| PlotsView {
        plots: vec![(0, TeaPlot::new(Cultivar::Gokou, 0)); count],
        ..Default::default()
    });
    views::assert_list_cap(MAX_REGION_PLOTS, |count| PlotsView {
        owners: vec![(0, 0); count],
        ..Default::default()
    });
}

#[test]
fn site_views_are_the_plot_sites_and_bake_nothing_without_them() {
    let mut listed = 0;
    for seed in 0..8 {
        let region = crate::RegionId { seed, x: 0, z: 0 };
        let bundle = elnath_worldgen::generate(region).unwrap();
        let mut sim = Simulation::new(&bundle, 1).unwrap();
        assert_eq!(sim.living_rev(), 0);
        assert!(sim.plot_site_views().is_empty());
        assert!(!sim.hydrology_cached());

        sim.enable_living();
        let digest = sim.digest().unwrap();
        let views = sim.plot_site_views();
        assert_eq!(sim.digest().unwrap(), digest);
        assert!(views.len() <= MAX_REGION_PLOTS);
        assert_eq!(views.len(), sim.plot_sites().len());
        for (index, (view, (slot, at, flow, _))) in views.iter().zip(sim.plot_sites()).enumerate() {
            assert_eq!(index, usize::from(slot));
            assert_eq!(view.xz_mm, xz(at));
            assert_eq!(view.flow, flow);
        }
        listed += views.len();
    }
    assert!(listed > 0);
}

#[test]
fn harvest_waits_for_craft_cancellation() {
    use elnath_core::RECIPE_POT;
    use elnath_core::agronomy::GrowthStage;
    use elnath_core::craft_session::{Catalyst, StepOption};

    let bundle = elnath_worldgen::generate(crate::RegionId {
        seed: 3,
        x: 0,
        z: 0,
    })
    .unwrap();
    let mut sim = Simulation::new(&bundle, 1).unwrap();
    sim.enable_living();
    sim.state.actors[0].position = sim.plot_site_position(0).unwrap();
    let crop = TeaPlot::from_parts(
        0,
        BPS_MAX,
        0,
        BPS_MAX,
        BPS_MAX,
        Cultivar::Gokou,
        GrowthStage::FlushReady,
        0,
        0,
        0,
    )
    .unwrap();
    sim.state.living.plots.plots.insert(0, crop);
    sim.state.living.plots.owners.insert(0, 0);

    // Arrange the overlap without depending on workshop placement near a plot.
    let crafter = &mut sim.state.crafters[0];
    for kind in [ItemKind::Clay, ItemKind::Reed] {
        crafter.inventory_mut().add(Item::raw(kind)).unwrap();
    }
    mastery::apply(
        0,
        crafter,
        0,
        RECIPE_POT,
        CraftStep::Start,
        StepOption::None,
        Catalyst::None,
    );
    let tend = |action| RegionIntent::TendPlot { plot: 0, action };
    let harvest = tend(PlotAction::Harvest);
    let before = sim.digest().unwrap();
    assert_eq!(sim.check(0, tend(PlotAction::Water)), Ok(()));
    assert_eq!(
        sim.step(&[harvest]),
        Err("Finish or cancel your craft first")
    );
    assert_eq!(sim.digest().unwrap(), before);

    sim.step(&[RegionIntent::CraftAction {
        recipe: RECIPE_POT,
        step: CraftStep::Cancel,
        option: StepOption::None,
        catalyst: Catalyst::None,
    }])
    .unwrap();
    sim.step(&[harvest]).unwrap();
    assert_eq!(
        sim.inventory(0).unwrap().items().last().unwrap().kind,
        ItemKind::TeaLeaf
    );
}
