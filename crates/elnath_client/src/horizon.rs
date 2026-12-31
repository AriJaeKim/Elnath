//! The two rings of regions around the active one, drawn but never simulated.
//! Everything here is a function of the active region's ID. In solo play the
//! finished neighbours also fill the prefetch cache of the world, which spares
//! a crossing the generation and changes no journal, save or replay.
use crate::{
    RegionJournal, Valley,
    atmosphere::{self, Air},
    fade::crossfade,
    garden,
    impostor::{self, Impostor},
    masonry::Masonry,
    paint::Paint,
    scenery::{self, Shade},
    silk::RenderStyleMode,
};
use bevy::{
    camera::visibility::{NoAutoAabb, VisibilityRange},
    light::NotShadowCaster,
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};
use bevy_symbios_ground::{HeightMap, HeightMapMeshBuilder};
use elnath_core::{Region, RegionId, VerifiedBundle};
use elnath_worldgen::{
    CLIENT_PREFETCH_WORKERS, DistantRegionLod, LOD_CELLS, LOD_SIDE, LOD_SPACING_MM, LOD_STRIDE,
    Prefetcher,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, PoisonError},
};

/// Regions drawn on each side of the active one. The inner ring has the full
/// ground, the outer one its 16 m summary.
const RINGS: i32 = 2;
/// The drawn rings and the active region, which is a neighbour after a crossing.
const MAX_TILES: usize = ((2 * RINGS + 1) * (2 * RINGS + 1)) as usize;
/// Short, so that a crossing soon asks for the new neighbours.
const MAX_IN_FLIGHT: usize = 2 * CLIENT_PREFETCH_WORKERS;
const LOD_SPACING_M: f32 = LOD_SPACING_MM as f32 / 1000.;
const REGION_M: f32 = LOD_CELLS as f32 * LOD_SPACING_M;
/// Camera distance where a real tree has fully turned into its card.
const REAL_TREE_M: f32 = 40.;
/// A tree turns into its card over the last metres before [`REAL_TREE_M`].
/// Matches impostor.wesl.
pub(crate) const TREE_FADE_M: f32 = 4.;
/// How far outside the active region trees can come within [`REAL_TREE_M`]. The
/// camera trails the traveler by up to 12 m or so.
const REAL_TREE_MARGIN_M: f32 = 52.;
/// How far skirts reach below the deepest gap they cover.
const SKIRT_MARGIN_M: f32 = 0.5;

/// Owned by the horizon, independently of the active region's interior.
#[derive(Component)]
pub(crate) struct HorizonVisual(RegionId);

/// Only the ground carries this component. Its water, cards and real trees
/// use tile-local coordinates and leave with it through ChildOf.
#[derive(Component)]
struct DrawnTile {
    offset: IVec2,
    water: Option<Entity>,
    cards: Option<Entity>,
    trees: BTreeMap<usize, [Entity; 2]>,
}

struct Surface {
    ground: Handle<Mesh>,
    water: Option<Handle<Mesh>>,
}

struct CachedTile {
    bundle: VerifiedBundle,
    lod: DistantRegionLod,
    sites: Vec<garden::TreeSite>,
    full: Option<Surface>,
    coarse: Option<Surface>,
}

impl CachedTile {
    fn new(bundle: VerifiedBundle) -> Self {
        // from_bundle hashes its input. Pay once on admission, including for
        // inner tiles that will eventually move out to the coarse ring.
        let lod = DistantRegionLod::from_bundle(&bundle).expect("verified regions have a summary");
        Self {
            sites: garden::tree_sites(&bundle.region),
            bundle,
            lod,
            full: None,
            coarse: None,
        }
    }

    fn surface(&mut self, meshes: &mut Assets<Mesh>, full: bool) -> &Surface {
        let region = &self.bundle.region;
        if full {
            self.full.get_or_insert_with(|| Surface {
                ground: meshes.add(scenery::terrain_mesh(region)),
                water: garden::water(region).map(|mesh| meshes.add(mesh)),
            })
        } else {
            self.coarse.get_or_insert_with(|| Surface {
                ground: meshes.add(distant_mesh(&self.lod, chord_gap(region) + SKIRT_MARGIN_M)),
                water: self
                    .lod
                    .water_mm
                    .map(|mm| meshes.add(garden::lake(REGION_M, mm as f32 / 1000.))),
            })
        }
    }
}

#[derive(Resource)]
pub(crate) struct Horizon {
    /// Its receiver is not `Sync`. Only [`refresh`] uses it, and never waits.
    prefetch: Mutex<Prefetcher>,
    tiles: BTreeMap<RegionId, CachedTile>,
    enabled: bool,
    #[cfg(test)]
    summaries: usize,
    settled: bool,
    last_centre: Option<RegionId>,
    /// Calls of [`Horizon::tile`] that found nothing.
    #[cfg(test)]
    pub(crate) misses: std::sync::atomic::AtomicUsize,
}

impl Default for Horizon {
    fn default() -> Self {
        Self::with_workers(CLIENT_PREFETCH_WORKERS)
    }
}

impl Horizon {
    /// With 0 workers nothing is ever generated ahead or drawn.
    pub(crate) fn with_workers(workers: usize) -> Self {
        Self {
            prefetch: Mutex::new(Prefetcher::for_horizon(workers, MAX_IN_FLIGHT)),
            tiles: BTreeMap::new(),
            enabled: workers > 0,
            #[cfg(test)]
            summaries: 0,
            settled: false,
            last_centre: None,
            #[cfg(test)]
            misses: default(),
        }
    }

    /// A finished region, shared and not copied. `None` leaves the caller to
    /// generate it.
    pub(crate) fn tile(&self, id: RegionId) -> Option<VerifiedBundle> {
        let tile = self.tiles.get(&id).map(|tile| tile.bundle.clone());
        #[cfg(test)]
        if tile.is_none() {
            let order = std::sync::atomic::Ordering::Relaxed;
            self.misses.fetch_add(1, order);
        }
        tile
    }

    /// A cold stream has already generated the centre. Hand it to the
    /// horizon so it will not request the same world from a worker.
    pub(crate) fn remember(&mut self, generated: elnath_core::WorldBundle) {
        if self.enabled {
            let id = generated.region.id;
            // A second fixed tick can return to the old centre before
            // refresh. Reconcile even then if this miss evicted its tiles.
            self.settled = false;
            self.tiles.retain(|other, _| in_window(id, *other));
            self.admit(VerifiedBundle::new(generated).expect("generated region is valid"));
        }
    }

    fn admit(&mut self, bundle: VerifiedBundle) {
        if let std::collections::btree_map::Entry::Vacant(slot) = self.tiles.entry(bundle.region.id)
        {
            slot.insert(CachedTile::new(bundle));
            #[cfg(test)]
            {
                self.summaries += 1;
            }
        }
    }

    /// Nothing is left to wait for: every neighbour is drawn or cannot be made.
    pub(crate) fn settled(&self) -> bool {
        self.settled
    }
}

/// Meshes and materials that every tile shares.
#[derive(Resource)]
struct Palette {
    ground: Handle<Paint>,
    water: Handle<Paint>,
    bark: Handle<Paint>,
    leaves: Handle<Paint>,
    cards: Handle<Impostor>,
    /// Trunk and crown of the blossom and the fir.
    trees: [[Handle<Mesh>; 2]; 2],
}

pub(crate) struct HorizonPlugin;

impl Plugin for HorizonPlugin {
    fn build(&self, app: &mut App) {
        impostor::register(app);
        install(app);
    }
}

/// Everything but the card shader, which needs a renderer.
pub(crate) fn install(app: &mut App) {
    app.init_resource::<Horizon>()
        .add_systems(Startup, prepare)
        .add_systems(Update, (refresh, stage_neighbours).chain())
        .add_systems(Update, match_sky.after(refresh).after(atmosphere::ease));
}

fn prepare(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut paints: ResMut<Assets<Paint>>,
    mut impostors: ResMut<Assets<Impostor>>,
    mut images: ResMut<Assets<Image>>,
) {
    commands.insert_resource(Palette {
        ground: paints.add(Paint::MEADOW),
        water: paints.add(Paint::WATER),
        bark: paints.add(Paint::TIMBER),
        leaves: paints.add(Paint::LEAVES),
        cards: impostors.add(Impostor::bake(&mut images)),
        trees: [false, true].map(|evergreen| {
            let (trunk, crown) = garden::tree(evergreen).still();
            [meshes.add(trunk), meshes.add(crown)]
        }),
    });
}

/// Neighbours of `centre` and their offsets in regions, nearest first. Leaves
/// out those past the edge of the coordinate range.
fn neighbours(centre: RegionId) -> Vec<(RegionId, IVec2)> {
    let mut offsets: Vec<_> = (-RINGS..=RINGS)
        .flat_map(|z| (-RINGS..=RINGS).map(move |x| IVec2::new(x, z)))
        .filter(|offset| *offset != IVec2::ZERO)
        .collect();
    offsets.sort_by_key(|offset| offset.length_squared());
    offsets
        .into_iter()
        .filter_map(|offset| {
            let id = RegionId {
                seed: centre.seed,
                x: centre.x.checked_add(offset.x)?,
                z: centre.z.checked_add(offset.y)?,
            };
            Some((id, offset))
        })
        .collect()
}

fn in_window(centre: RegionId, id: RegionId) -> bool {
    centre.seed == id.seed
        && centre.x.abs_diff(id.x) <= RINGS as u32
        && centre.z.abs_diff(id.z) <= RINGS as u32
}

/// Collect finished regions and reconcile the drawn ring once per frame,
/// even if several fixed ticks crossed borders before this Update.
fn refresh(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut horizon: ResMut<Horizon>,
    palette: Res<Palette>,
    valley: Option<Res<Valley>>,
    mut visuals: Query<(Entity, &HorizonVisual, &mut DrawnTile)>,
) {
    let Some(valley) = valley else {
        for (entity, _, _) in &mut visuals {
            commands.entity(entity).despawn();
        }
        if horizon.last_centre.is_some() || !horizon.tiles.is_empty() {
            horizon.last_centre = None;
            horizon.tiles.clear();
            horizon.settled = false;
        }
        return;
    };
    let centre = valley.id;
    let missing_drawn = visuals.is_empty() && horizon.tiles.keys().any(|id| *id != centre);
    if horizon.settled && horizon.last_centre == Some(centre) && !missing_drawn {
        return;
    }
    // `stage_neighbours` reads the change tick, so a frame that only waits on
    // the workers must leave it alone.
    let mut resource = horizon;
    let horizon = resource.bypass_change_detection();
    let neighbours = neighbours(centre);
    let held = horizon.tiles.len();
    horizon.tiles.retain(|id, _| in_window(centre, *id));
    let kept = horizon.tiles.len();
    let ready = horizon
        .prefetch
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner)
        .drain();
    for bundle in ready {
        if in_window(centre, bundle.region.id) {
            horizon.admit(bundle);
        }
    }
    debug_assert!(horizon.tiles.len() <= MAX_TILES);
    let missing: Vec<_> = neighbours
        .iter()
        .map(|(id, _)| *id)
        .chain([centre])
        .filter(|id| !horizon.tiles.contains_key(id))
        .collect();
    let prefetch = horizon
        .prefetch
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner);
    prefetch.request(&missing, MAX_IN_FLIGHT);
    horizon.settled = prefetch.in_flight() == 0;

    let mut drawn = BTreeSet::new();
    for (entity, visual, mut tile) in &mut visuals {
        let id = visual.0;
        let Some(cached) = horizon.tiles.get_mut(&id).filter(|_| id != centre) else {
            commands.entity(entity).despawn();
            continue;
        };
        drawn.insert(id);
        let offset = IVec2::new(id.x - centre.x, id.z - centre.z);
        if tile.offset != offset {
            tile.place(&mut commands, &mut meshes, &palette, cached, entity, offset);
        }
    }
    for (id, offset) in neighbours {
        if !drawn.contains(&id)
            && let Some(tile) = horizon.tiles.get_mut(&id)
        {
            draw(&mut commands, &mut meshes, &palette, tile, offset);
        }
    }
    let moved = horizon.last_centre.replace(centre) != Some(centre);
    if moved || held != kept || horizon.tiles.len() != kept {
        resource.set_changed();
    }
}

/// Hands finished neighbours to the solo world before the player reaches a
/// border. Runs after [`refresh`], so a region is staged in the frame it
/// arrives. Connected play has no journal, and its server owns the world.
fn stage_neighbours(horizon: Res<Horizon>, journal: Option<ResMut<RegionJournal>>) {
    let Some(mut journal) = journal else {
        return;
    };
    if !horizon.is_changed() && !journal.is_changed() {
        return;
    }
    let ready: Vec<_> = journal
        .missing_neighbours()
        .iter()
        .filter_map(|id| horizon.tiles.get(id).map(|tile| tile.bundle.clone()))
        .collect();
    if !ready.is_empty() {
        journal.stage(ready);
    }
}

/// Scratch space [`match_sky`] keeps between frames, so a weather transition
/// doesn't allocate.
#[derive(Default)]
pub(crate) struct Stale {
    paints: Vec<AssetId<Paint>>,
    impostors: Vec<AssetId<Impostor>>,
    masonry: Vec<AssetId<Masonry>>,
}

/// Gives every world material the current [`Air`]. The active region takes it
/// too, so its far side and the rings meet without a seam. Only stale materials
/// are touched, so the GPU gets uploads when the hour, weather or style changes
/// and never a new mesh or pipeline.
pub(crate) fn match_sky(
    shade: Option<Res<Shade>>,
    style: Option<Res<RenderStyleMode>>,
    mut paints: ResMut<Assets<Paint>>,
    mut impostors: ResMut<Assets<Impostor>>,
    masonry: Option<ResMut<Assets<Masonry>>>,
    mut last: Local<Option<((Shade, RenderStyleMode), Air)>>,
    mut stale: Local<Stale>,
) {
    let Some(shade) = shade else { return };
    let sky = (*shade, style.as_deref().copied().unwrap_or_default());
    // The same hour, weather and style give the same air.
    let air = match *last {
        Some((seen, air)) if seen == sky => air,
        _ => Air::at(sky.0, sky.1),
    };
    let air_changed = last.is_none_or(|(_, seen)| seen != air);
    let paints_changed = paints.is_changed();
    let impostors_changed = impostors.is_changed();
    let masonry_changed = masonry.as_ref().is_some_and(|m| m.is_changed());
    if !air_changed && !paints_changed && !impostors_changed && !masonry_changed {
        return;
    }
    *last = Some((sky, air));
    if air_changed || paints_changed {
        stale.paints.clear();
        stale.paints.extend(
            paints
                .iter()
                .filter(|(_, paint)| paint.air != air)
                .map(|(id, _)| id),
        );
        for id in stale.paints.drain(..) {
            if let Some(mut paint) = paints.get_mut(id) {
                paint.air = air;
            }
        }
    }
    if air_changed || impostors_changed {
        stale.impostors.clear();
        stale.impostors.extend(
            impostors
                .iter()
                .filter(|(_, cards)| cards.air != air)
                .map(|(id, _)| id),
        );
        for id in stale.impostors.drain(..) {
            if let Some(mut cards) = impostors.get_mut(id) {
                cards.air = air;
            }
        }
    }
    if let Some(mut masonry) = masonry
        && (air_changed || masonry_changed)
    {
        crate::masonry::refresh(
            &mut masonry,
            &mut stale.masonry,
            |weathered| weathered.air != air,
            |weathered| weathered.air = air,
        );
    }
}

fn draw(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    palette: &Palette,
    cached: &mut CachedTile,
    offset: IVec2,
) {
    let ground = commands
        .spawn((
            HorizonVisual(cached.bundle.region.id),
            NotShadowCaster,
            MeshMaterial3d(palette.ground.clone()),
        ))
        .id();
    let mut tile = DrawnTile {
        offset: IVec2::ZERO,
        water: None,
        cards: None,
        trees: default(),
    };
    tile.place(commands, meshes, palette, cached, ground, offset);
    commands.entity(ground).insert(tile);
}

impl DrawnTile {
    fn place(
        &mut self,
        commands: &mut Commands,
        meshes: &mut Assets<Mesh>,
        palette: &Palette,
        cached: &mut CachedTile,
        ground: Entity,
        offset: IVec2,
    ) {
        let id = cached.bundle.region.id;
        let child = || (HorizonVisual(id), ChildOf(ground));
        let shift = Vec3::new(offset.x as f32, 0., offset.y as f32) * REGION_M;
        commands
            .entity(ground)
            .insert(Transform::from_translation(shift));
        let ring = offset.abs().max_element();
        let previous = self.offset.abs().max_element();
        self.offset = offset;
        let full = ring == 1;
        if previous != ring {
            let surface = cached.surface(meshes, full);
            commands
                .entity(ground)
                .insert(Mesh3d(surface.ground.clone()))
                .remove::<bevy::camera::primitives::Aabb>();
            if let Some(water) = &surface.water {
                let entity = *self.water.get_or_insert_with(|| {
                    commands
                        .spawn((
                            child(),
                            NotShadowCaster,
                            MeshMaterial3d(palette.water.clone()),
                        ))
                        .id()
                });
                commands
                    .entity(entity)
                    .insert(Mesh3d(water.clone()))
                    .remove::<bevy::camera::primitives::Aabb>();
            } else if let Some(entity) = self.water.take() {
                commands.entity(entity).despawn();
            }
        } else if !full {
            // No real tree is in reach of the outer ring.
            return;
        }

        // The new camera-side edge can change which cards need real trees
        // even within the full ring. Keep both parts for every common site.
        let mut trees = Vec::with_capacity(cached.sites.len());
        for (index, mut site) in cached.sites.iter().copied().enumerate() {
            if !full {
                site.at.y = coarse_height(&cached.lod, site.at.xz());
            }
            let near = full && outside((site.at + shift).xz()) <= REAL_TREE_MARGIN_M;
            trees.push((site, if near { REAL_TREE_M } else { 0. }));
            if near {
                self.trees.entry(index).or_insert_with(|| {
                    let [trunk, crown] = &palette.trees[usize::from(site.evergreen)];
                    [(trunk, &palette.bark), (crown, &palette.leaves)].map(|(mesh, paint)| {
                        commands
                            .spawn((
                                child(),
                                Mesh3d(mesh.clone()),
                                MeshMaterial3d(paint.clone()),
                                tree_range(),
                                site.pose(),
                            ))
                            .id()
                    })
                });
            } else if let Some(parts) = self.trees.remove(&index) {
                for entity in parts {
                    commands.entity(entity).despawn();
                }
            }
        }
        if let Some((cards, bounds)) = impostor::cards(&trees) {
            let entity = *self.cards.get_or_insert_with(|| {
                commands
                    .spawn((
                        child(),
                        NotShadowCaster,
                        NoAutoAabb,
                        MeshMaterial3d(palette.cards.clone()),
                    ))
                    .id()
            });
            commands
                .entity(entity)
                .insert((Mesh3d(meshes.add(cards)), bounds));
        }
    }
}

fn tree_range() -> VisibilityRange {
    let [real, _card] = crossfade(REAL_TREE_M - TREE_FADE_M, REAL_TREE_M);
    real
}

/// Metres from `xz` to the active region, zero inside it.
fn outside(xz: Vec2) -> f32 {
    (-xz).max(xz - REGION_M).max(Vec2::ZERO).length()
}

/// The largest height difference between the region's real border and the 16 m
/// chords that replace it, in metres.
fn chord_gap(region: &Region) -> f32 {
    let side = usize::from(region.side);
    let last = side - 1;
    let height = |x: usize, z: usize| region.heights_mm[z * side + x] as f32 / 1000.;
    let mut gap = 0_f32;
    for i in 0..last {
        let start = i / LOD_STRIDE * LOD_STRIDE;
        let t = (i - start) as f32 / LOD_STRIDE as f32;
        for at in [
            |i, _| (i, 0),
            |i, last| (i, last),
            |i, _| (0, i),
            |i, last| (last, i),
        ] as [fn(usize, usize) -> (usize, usize); 4]
        {
            let sample = |i| {
                let (x, z) = at(i, last);
                height(x, z)
            };
            let chord = sample(start) + (sample(start + LOD_STRIDE) - sample(start)) * t;
            gap = gap.max((chord - sample(i)).abs());
        }
    }
    gap
}

/// Height of [`distant_mesh`] at `xz`, on the same triangles.
fn coarse_height(lod: &DistantRegionLod, xz: Vec2) -> f32 {
    let cell = (xz / LOD_SPACING_M)
        .floor()
        .clamp(Vec2::ZERO, Vec2::splat((LOD_CELLS - 1) as f32));
    let f = xz / LOD_SPACING_M - cell;
    let cell = cell.as_usizevec2();
    let height = |x: usize, z: usize| lod.heights_mm[cell.y + z][cell.x + x] as f32 / 1000.;
    let (left, right) = (height(0, 1), height(1, 0));
    if f.x + f.y <= 1. {
        let top = height(0, 0);
        top + (right - top) * f.x + (left - top) * f.y
    } else {
        let bottom = height(1, 1);
        bottom + (left - bottom) * (1. - f.x) + (right - bottom) * (1. - f.y)
    }
}

/// The summary's ground with a skirt hanging `drop_m` from each side. The skirt
/// covers holes where the coarse border lies above the neighbour's real one.
fn distant_mesh(lod: &DistantRegionLod, drop_m: f32) -> Mesh {
    let mut ground = HeightMap::new(LOD_SIDE, LOD_SIDE, LOD_SPACING_M);
    for (dst, mm) in ground
        .data_mut()
        .iter_mut()
        .zip(lod.heights_mm.as_flattened())
    {
        *dst = *mm as f32 / 1000.;
    }
    let top = HeightMapMeshBuilder::new().build(&ground);
    let vectors = |attribute| {
        top.attribute(attribute)
            .and_then(VertexAttributeValues::as_float3)
            .expect("height map meshes carry positions and normals")
            .to_vec()
    };
    let mut positions = vectors(Mesh::ATTRIBUTE_POSITION);
    let mut normals = vectors(Mesh::ATTRIBUTE_NORMAL);
    let mut colors: Vec<_> = (0..LOD_SIDE * LOD_SIDE)
        .map(|i| {
            // Blend the cells that meet here.
            let around = |v: usize| v.saturating_sub(1)..=v.min(LOD_CELLS - 1);
            let mut sum = Vec3::ZERO;
            let mut cells = 0.;
            for z in around(i / LOD_SIDE) {
                for x in around(i % LOD_SIDE) {
                    sum += scenery::ground_rgb(lod.biomes[z][x]);
                    cells += 1.;
                }
            }
            (sum / cells).extend(1.).to_array()
        })
        .collect();
    let mut indices: Vec<u32> = top
        .indices()
        .expect("height map meshes are indexed")
        .iter()
        .map(|i| i as u32)
        .collect();
    let last = LOD_SIDE - 1;
    for (start, step) in [
        (0, 1),
        (last * LOD_SIDE, 1),
        (0, LOD_SIDE),
        (last, LOD_SIDE),
    ] {
        let foot = positions.len() as u32;
        for i in 0..LOD_SIDE {
            let rim = start + i * step;
            let [x, y, z] = positions[rim];
            positions.push([x, y - drop_m, z]);
            normals.push(normals[rim]);
            colors.push(colors[rim]);
        }
        for i in 0..LOD_CELLS {
            let [a, b] = [i, i + 1].map(|i| (start + i * step) as u32);
            let [c, d] = [i, i + 1].map(|i| foot + i as u32);
            // Ground paint shows both faces, so winding does not matter.
            indices.extend([a, c, b, b, c, d]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
        .with_inserted_indices(Indices::U32(indices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RegionVisual, garden::TreeSite};
    use std::time::{Duration, Instant};

    const SEEDS: [u64; 3] = [7, 42, 99];
    const SIDES: [IVec2; 4] = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y];

    fn bundle(seed: u64, at: IVec2) -> VerifiedBundle {
        let id = RegionId {
            seed,
            x: at.x,
            z: at.y,
        };
        VerifiedBundle::new(elnath_worldgen::generate(id).unwrap()).unwrap()
    }

    fn positions(mesh: &Mesh) -> &[[f32; 3]] {
        mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(VertexAttributeValues::as_float3)
            .unwrap()
    }

    fn triangles(mesh: &Mesh) -> usize {
        mesh.indices().unwrap().len() / 3
    }

    /// The horizon alone, without a renderer or a simulation.
    fn app(seed: u64) -> App {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Paint>>()
            .init_resource::<Assets<Impostor>>()
            .init_resource::<Assets<Image>>();
        install(&mut app);
        app.insert_resource(Valley::new(&bundle(seed, IVec2::ZERO).region));
        app
    }

    fn settle(app: &mut App) {
        let started = Instant::now();
        loop {
            app.update();
            if app.world().resource::<Horizon>().settled() {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(300));
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn ring_one_borders_match_the_active_region() {
        for seed in SEEDS {
            let active = scenery::terrain_mesh(&bundle(seed, IVec2::ZERO).region);
            for side in SIDES {
                let near = scenery::terrain_mesh(&bundle(seed, side).region);
                // Vertices on the shared line, in the active region's metres.
                let line = side.max(IVec2::ZERO).as_vec2() * REGION_M;
                let border = |mesh: &Mesh, shift: IVec2| {
                    let shift = shift.as_vec2() * REGION_M;
                    let mut points: Vec<_> = positions(mesh)
                        .iter()
                        .map(|[x, y, z]| [x + shift.x, *y, z + shift.y])
                        .filter(|[x, _, z]| {
                            if side.x != 0 {
                                *x == line.x
                            } else {
                                *z == line.y
                            }
                        })
                        .map(|point| point.map(f32::to_bits))
                        .collect();
                    points.sort_unstable();
                    points
                };
                let edge = border(&active, IVec2::ZERO);
                assert_eq!(edge.len(), 65);
                assert_eq!(edge, border(&near, side), "seed {seed} side {side}");
            }
        }
    }

    #[test]
    fn ring_two_skirts_cover_every_chord_gap() {
        let mut deepest = 0_f32;
        for seed in SEEDS {
            for at in [IVec2::new(2, 0), IVec2::new(-1, 2), IVec2::new(-2, -2)] {
                let bundle = bundle(seed, at);
                let region = &bundle.region;
                let lod = DistantRegionLod::from_bundle(&bundle).unwrap();
                let gap = chord_gap(region);
                deepest = deepest.max(gap);
                let mesh = distant_mesh(&lod, gap + SKIRT_MARGIN_M);
                assert_eq!(triangles(&mesh), 192);
                let points = positions(&mesh);
                assert_eq!(points.len(), LOD_SIDE * LOD_SIDE + 4 * LOD_SIDE);
                let mut sides = BTreeSet::new();
                for skirt in points[LOD_SIDE * LOD_SIDE..].chunks(LOD_SIDE) {
                    let [first, last] = [skirt[0], skirt[LOD_SIDE - 1]].map(Vec3::from);
                    sides.insert([first.x, first.z, last.x, last.z].map(|v| v as u32));
                    for pair in skirt.windows(2) {
                        let [from, to] = [pair[0], pair[1]].map(Vec3::from);
                        for step in 0..=LOD_STRIDE {
                            let foot = from.lerp(to, step as f32 / LOD_STRIDE as f32);
                            let sample = (foot.xz() / 2.).round().as_usizevec2();
                            let i = sample.y * usize::from(region.side) + sample.x;
                            let ground = region.heights_mm[i] as f32 / 1000.;
                            let rim = coarse_height(&lod, foot.xz());
                            assert!(foot.y <= ground - SKIRT_MARGIN_M + 1e-3);
                            assert!(foot.y < rim && (rim - ground).abs() <= gap + 1e-3);
                        }
                    }
                }
                let far = REGION_M as u32;
                let all = [
                    [0, 0, far, 0],
                    [0, far, far, far],
                    [0, 0, 0, far],
                    [far, 0, far, far],
                ];
                assert_eq!(sides, BTreeSet::from(all));
            }
        }
        // Without a gap the checks above would prove nothing.
        assert!(deepest > 0.1, "{deepest}");
    }

    #[test]
    fn distant_trees_stand_on_the_drawn_triangles() {
        let bundle = bundle(42, IVec2::new(2, 1));
        let lod = DistantRegionLod::from_bundle(&bundle).unwrap();
        let mesh = distant_mesh(&lod, 1.);
        let points = positions(&mesh);
        let indices: Vec<_> = mesh.indices().unwrap().iter().collect();
        for triangle in indices[..LOD_CELLS * LOD_CELLS * 6].chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(points[triangle[i]]));
            for inside in [
                (a + b + c) / 3.,
                a * 0.8 + b * 0.1 + c * 0.1,
                a * 0.1 + b * 0.1 + c * 0.8,
            ] {
                assert!((coarse_height(&lod, inside.xz()) - inside.y).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn horizon_trees_equal_planted_trees() {
        let order = |(at, _): &(Transform, usize)| at.translation.to_array().map(f32::to_bits);
        for seed in SEEDS {
            let bundle = bundle(seed, IVec2::X);
            let region = &bundle.region;
            let mut world = World::new();
            world.init_resource::<Assets<Mesh>>();
            world.init_resource::<Assets<Paint>>();

            // What the player sees once the region is active.
            let mut meshes = world.remove_resource::<Assets<Mesh>>().unwrap();
            let mut paints = world.remove_resource::<Assets<Paint>>().unwrap();
            let valley = Valley::new(region);
            garden::plant(
                &mut world.commands(),
                &mut meshes,
                &mut paints,
                &valley,
                region,
            );
            world.flush();
            let crowns = [false, true].map(|kind| garden::tree(kind).still().1);
            let mut planted: Vec<_> = world
                .query::<(&Mesh3d, &Transform)>()
                .iter(&world)
                .filter_map(|(mesh, at)| {
                    let shape = positions(meshes.get(&mesh.0).unwrap());
                    let kind = crowns.iter().position(|crown| positions(crown) == shape)?;
                    Some((*at, kind))
                })
                .collect();
            planted.sort_by_key(order);
            assert!(planted.len() > 20, "seed {seed} plants {}", planted.len());

            // The same region seen from its western neighbour.
            let mut world = World::new();
            let palette = Palette {
                ground: paints.add(Paint::MEADOW),
                water: paints.add(Paint::WATER),
                bark: paints.add(Paint::TIMBER),
                leaves: paints.add(Paint::LEAVES),
                cards: default(),
                trees: default(),
            };
            draw(
                &mut world.commands(),
                &mut meshes,
                &palette,
                &mut CachedTile::new(bundle.clone()),
                IVec2::X,
            );
            world.flush();
            let cards = world
                .query_filtered::<&Mesh3d, With<MeshMaterial3d<Impostor>>>()
                .single(&world)
                .unwrap();
            let cards = meshes.get(&cards.0).unwrap();
            let (
                Some(VertexAttributeValues::Float32x2(poses)),
                Some(VertexAttributeValues::Float32x4(kinds)),
            ) = (
                cards.attribute(Mesh::ATTRIBUTE_UV_1),
                cards.attribute(Mesh::ATTRIBUTE_COLOR),
            )
            else {
                panic!("cards carry a pose and a kind");
            };
            let mut carded: Vec<_> = (0..cards.count_vertices())
                .step_by(impostor::CARD_VERTICES)
                .map(|i| {
                    let site = TreeSite {
                        at: positions(cards)[i].into(),
                        scale: poses[i][0],
                        yaw: poses[i][1],
                        evergreen: kinds[i][0] == 1.,
                    };
                    (site.pose(), kinds[i][0] as usize)
                })
                .collect();
            carded.sort_by_key(order);
            assert_eq!(planted, carded, "seed {seed}");

            // Real trees stand in for exactly the cards that collapse.
            let swapped = kinds.iter().filter(|kind| kind[1] == REAL_TREE_M).count()
                / impostor::CARD_VERTICES;
            assert!(swapped > 0 && swapped < planted.len());
            let real: Vec<_> = world
                .query::<(&Transform, &VisibilityRange)>()
                .iter(&world)
                .collect();
            assert_eq!(real.len(), 2 * swapped);
            for (at, range) in real {
                assert!(*range == tree_range());
                let home = at.translation;
                assert!(home.x <= REAL_TREE_MARGIN_M + 1e-3);
                assert!(
                    planted
                        .iter()
                        .any(|(at, _)| at.translation.distance(home) < 1e-4)
                );
            }
        }
    }

    #[test]
    fn neighbours_come_nearest_first_and_stop_at_the_coordinate_edge() {
        let centre = RegionId {
            seed: 7,
            x: -3,
            z: 5,
        };
        let near = neighbours(centre);
        assert_eq!(near.len(), MAX_TILES - 1);
        assert!(near.is_sorted_by_key(|(_, at)| at.length_squared()));
        assert!(near[..8].iter().all(|(_, at)| at.abs().max_element() == 1));
        assert!(near.iter().all(|(id, at)| {
            id.seed == 7 && [id.x - centre.x, id.z - centre.z] == at.to_array()
        }));
        let corner = RegionId {
            seed: 7,
            x: i32::MAX,
            z: i32::MIN,
        };
        let near = neighbours(corner);
        assert_eq!(near.len(), 8);
        assert!(near.iter().all(|(_, at)| at.x <= 0 && at.y >= 0));
    }

    /// Checks a settled horizon and returns its entity count.
    fn audit(app: &mut App) -> usize {
        let world = app.world_mut();
        assert_eq!(world.resource::<Horizon>().tiles.len(), MAX_TILES);
        let ground = world.resource::<Palette>().ground.clone();
        let mut entities: BTreeMap<RegionId, usize> = BTreeMap::new();
        let (mut full, mut coarse) = ([0; 2], [0; 2]);
        let mut real = 0;
        let mut query = world.query::<(
            &HorizonVisual,
            &Mesh3d,
            Option<&MeshMaterial3d<Paint>>,
            Has<NotShadowCaster>,
            Has<VisibilityRange>,
            Has<RegionVisual>,
        )>();
        let meshes = world.resource::<Assets<Mesh>>();
        for (tile, mesh, paint, unshadowed, tree, visual) in query.iter(world) {
            *entities.entry(tile.0).or_default() += 1;
            real += usize::from(tree);
            assert!(!visual && unshadowed != tree);
            if paint.is_some_and(|paint| paint.0 == ground) {
                let triangles = triangles(meshes.get(&mesh.0).unwrap());
                let ring = if triangles == 192 {
                    &mut coarse
                } else {
                    &mut full
                };
                ring[0] += 1;
                ring[1] += triangles;
            }
        }
        assert_eq!(entities.len(), MAX_TILES - 1);
        assert_eq!(full, [8, 65_536]);
        assert_eq!(coarse, [16, 3_072]);
        let total: usize = entities.values().sum();
        println!("{total} entities, {real} of them parts of real trees");
        // Ground, water and cards for each tile, besides the real trees.
        assert!(total - real <= 3 * (MAX_TILES - 1));
        total
    }

    #[test]
    fn rings_and_cards_follow_the_sky_and_style_without_new_assets() {
        use elnath_sim::{TimeOfDay, Weather, WorldClock};
        let mut app = app(42);
        settle(&mut app);
        let entities = audit(&mut app);
        // The far side of the active region uses materials of its own.
        let local = app
            .world_mut()
            .resource_mut::<Assets<Paint>>()
            .add(Paint::MEADOW);
        let handles = |app: &mut App| {
            let world = app.world_mut();
            let mut query = world.query_filtered::<(
                &Mesh3d,
                Option<&MeshMaterial3d<Paint>>,
                Option<&MeshMaterial3d<Impostor>>,
            ), With<HorizonVisual>>();
            let ids = |(mesh, paint, cards): (
                &Mesh3d,
                Option<&MeshMaterial3d<Paint>>,
                Option<&MeshMaterial3d<Impostor>>,
            )| (mesh.id(), paint.map(|p| p.id()), cards.map(|c| c.id()));
            let drawn: Vec<_> = query.iter(world).map(ids).collect();
            let counts = [
                world.resource::<Assets<Mesh>>().len(),
                world.resource::<Assets<Paint>>().len(),
                world.resource::<Assets<Impostor>>().len(),
                world.resource::<Assets<Image>>().len(),
            ];
            (drawn, counts)
        };
        let before = handles(&mut app);
        assert_eq!(before.0.len(), entities);
        let written = |app: &App| {
            let world = app.world();
            let paints = world.get_resource_ref::<Assets<Paint>>().unwrap();
            let cards = world.get_resource_ref::<Assets<Impostor>>().unwrap();
            [paints.last_changed(), cards.last_changed()]
        };
        for time in [
            TimeOfDay::Dawn,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ] {
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                for style in [
                    RenderStyleMode::Hybrid,
                    RenderStyleMode::Endfield,
                    RenderStyleMode::Zzz,
                ] {
                    let clock = WorldClock {
                        time,
                        weather,
                        ..WorldClock::at(42, 0)
                    };
                    app.insert_resource(Shade::from(clock))
                        .insert_resource(style);
                    app.update();
                    let air = Air::at(clock, style);
                    let world = app.world();
                    let paints = world.resource::<Assets<Paint>>();
                    // Ground, water, bark and leaves, besides the local meadow.
                    assert_eq!(paints.len(), 5);
                    assert!(paints.iter().all(|(_, paint)| paint.air == air));
                    assert_eq!(paints.get(&local).unwrap().air, air);
                    let cards = &world.resource::<Palette>().cards;
                    let cards = world.resource::<Assets<Impostor>>().get(cards).unwrap();
                    assert_eq!(cards.air, air);
                    // A steady sky uploads nothing.
                    let last = written(&app);
                    app.update();
                    assert_eq!(written(&app), last);
                }
            }
        }
        assert_eq!(handles(&mut app), before);
    }

    #[test]
    fn the_drawn_world_ends_in_the_haze_at_the_foot_of_the_skyline() {
        use elnath_sim::{TimeOfDay, Weather, WorldClock};
        const HAZE_LEVEL: f32 = 0.8;
        /// Largest luminance step between the last ground and the skyline.
        const SKYLINE_STEP: f32 = 0.09;
        const NEAR_ROCK: Vec3 = Vec3::new(0.27, 0.33, 0.40);
        const FAR_ROCK: Vec3 = Vec3::new(0.13, 0.19, 0.22);
        let luminance = |c: Vec3| c.dot(Vec3::new(0.2126, 0.7152, 0.0722));
        let world = include_str!("world.wgsl");
        // The dome multiplies `foot` by `hour`, so it shows the haze colour.
        assert!(world.contains("let foot = slate(NOON_FOG) * HAZE_LEVEL;"));
        assert!(world.contains("mix(foot,rock,smoothstep(-0.07,0.21,y))"));
        assert!(
            world.contains(
                "mix(vec3<f32>(0.27,0.33,0.40),vec3<f32>(0.13,0.19,0.22), layer * 0.45);"
            )
        );
        assert!(world.contains("rock += 0.05 * smoothstep(0.0,0.04,slope);"));
        // At eye level the ridges already show some rock over their foot. Snow
        // starts higher, and the first ridge always covers the open sky.
        let t = 0.07_f32 / 0.28;
        let rock_share = t * t * (3. - 2. * t);
        assert!((rock_share - 0.15625).abs() < 1e-6);
        // All three ridges, on their shaded and their lit slopes.
        let rocks = [0., 1., 2.].into_iter().flat_map(|layer| {
            [0., 0.05].map(|lit| NEAR_ROCK.lerp(FAR_ROCK, layer * 0.45) + Vec3::splat(lit))
        });
        let rocks: Vec<Vec3> = rocks.collect();
        let mut widest = 0_f32;
        // From a plaza, the ground ends past the second ring.
        let edge_m = RINGS as f32 * REGION_M;
        for time in [
            TimeOfDay::Dawn,
            TimeOfDay::Morning,
            TimeOfDay::Midday,
            TimeOfDay::Dusk,
            TimeOfDay::Night,
        ] {
            for weather in [
                Weather::Clear,
                Weather::Breeze,
                Weather::Rain,
                Weather::Storm,
            ] {
                let clock = WorldClock {
                    time,
                    weather,
                    ..WorldClock::at(42, 0)
                };
                let fog = scenery::palette(clock).0;
                let foot = scenery::slate(scenery::NOON_FOG) * HAZE_LEVEL * scenery::hour(fog);
                let haze = scenery::slate(fog) * HAZE_LEVEL;
                assert!(foot.abs_diff_eq(haze, 1e-6), "{time:?} {weather:?}");
                for style in [
                    RenderStyleMode::Hybrid,
                    RenderStyleMode::Endfield,
                    RenderStyleMode::Zzz,
                ] {
                    let air = Air::at(clock, style);
                    let veil = air.veil_at(edge_m);
                    // The far grade only darkens, so every ground lies between
                    // black and white in the ungraded light of the hour.
                    for ground in [Vec3::ZERO, scenery::hour_light(fog)] {
                        let end = luminance(ground.lerp(haze, veil));
                        for rock in &rocks {
                            let skyline = foot.lerp(*rock * scenery::hour(fog), rock_share);
                            let step = (end - luminance(skyline)).abs();
                            let label = format!("{time:?} {weather:?} {style:?} {ground} {rock}");
                            assert!(step < SKYLINE_STEP, "{label} {step}");
                            widest = widest.max(step);
                        }
                    }
                    assert!(veil > air.veil_at(crate::atmosphere::haze_curve::NEAR_HAZE_M));
                }
            }
        }
        // White ground against dark rock at a clear midday sets the bound.
        assert!((widest - 0.0877).abs() < 5e-4, "{widest}");
    }

    #[test]
    fn horizon_stays_within_budget() {
        let mut app = app(42);
        settle(&mut app);
        let total = audit(&mut app);
        app.update();
        assert_eq!(audit(&mut app), total);

        // Cross east. Only the interior has been removed by stream.
        let world = app.world_mut();
        world.insert_resource(Valley::new(&bundle(42, IVec2::X).region));
        let started = Instant::now();
        app.update();
        println!("crossing frame {:?}", started.elapsed());
        let world = app.world_mut();
        let drawn: BTreeSet<_> = world
            .query::<&HorizonVisual>()
            .iter(world)
            .map(|visual| visual.0)
            .collect();
        // Four of the old five columns stay, less the region now active.
        assert!(drawn.len() >= 19, "{}", drawn.len());
        assert!(drawn.contains(&RegionId {
            seed: 42,
            x: 0,
            z: 0
        }));
        settle(&mut app);
        audit(&mut app);
    }

    #[test]
    fn refresh_returns_early_when_settled_and_re_runs_on_crossing() {
        let mut app = app(42);
        settle(&mut app);
        let centre = app.world().resource::<Valley>().id;
        assert_eq!(app.world().resource::<Horizon>().last_centre, Some(centre));

        // Steady-state frames return early before touching Horizon mutably.
        let tick = app
            .world()
            .get_resource_ref::<Horizon>()
            .unwrap()
            .last_changed();
        for _ in 0..5 {
            app.update();
            assert_eq!(
                app.world()
                    .get_resource_ref::<Horizon>()
                    .unwrap()
                    .last_changed(),
                tick
            );
        }

        // Crossing into a neighbour invalidates `last_centre` and refreshes.
        let next_bundle = bundle(42, IVec2::X);
        let next_id = next_bundle.region.id;
        let world = app.world_mut();
        world.insert_resource(Valley::new(&next_bundle.region));
        app.update();
        assert_ne!(
            app.world()
                .get_resource_ref::<Horizon>()
                .unwrap()
                .last_changed(),
            tick
        );
        assert_eq!(app.world().resource::<Horizon>().last_centre, Some(next_id));
    }

    #[test]
    fn neighbour_impostor_cards_use_explicit_aabb_for_frustum_culling() {
        use bevy::camera::{
            primitives::Aabb,
            visibility::{NoFrustumCulling, calculate_bounds},
        };

        let mut app = app(42);
        app.add_systems(PostUpdate, calculate_bounds);
        settle(&mut app);
        let world = app.world_mut();
        let mut cards = world.query_filtered::<(
            Option<&Aabb>,
            Has<NoAutoAabb>,
            Has<NoFrustumCulling>,
            &Mesh3d,
        ), With<MeshMaterial3d<Impostor>>>();
        let meshes = world.resource::<Assets<Mesh>>();
        let mut count = 0;
        for (aabb, no_auto_aabb, no_cull, mesh_handle) in cards.iter(world) {
            count += 1;
            assert!(
                no_auto_aabb,
                "impostor tile must carry NoAutoAabb so calculate_bounds keeps crown bounds"
            );
            assert!(!no_cull, "impostor tile must be frustum-culled");
            let aabb = aabb.expect("impostor tile must carry an explicit Aabb");
            assert!(aabb.half_extents.min_element() > 0.);
            let mesh = meshes.get(&mesh_handle.0).unwrap();
            let feet_max_y = positions(mesh)
                .iter()
                .map(|p| p[1])
                .fold(f32::NEG_INFINITY, f32::max);
            // Crown expansion extends well above the flat feet-only mesh vertices;
            // calculate_bounds would have collapsed max.y down to feet_max_y.
            assert!(
                aabb.max().y > feet_max_y + 1.0,
                "card Aabb max.y {} was overwritten toward feet-only {}",
                aabb.max().y,
                feet_max_y
            );
            for &point in positions(mesh) {
                let p = Vec3::from(point);
                let lo = Vec3::from(aabb.min());
                let hi = Vec3::from(aabb.max());
                assert!(
                    p.x >= lo.x && p.x <= hi.x && p.z >= lo.z && p.z <= hi.z,
                    "tree foot {p} escaped card Aabb [{lo}..{hi}]"
                );
            }
        }
        assert_eq!(count, MAX_TILES - 1);
    }

    #[test]
    fn same_frame_double_crossing_preserves_the_entire_ring() {
        let mut app = app(42);
        settle(&mut app);
        let original = drawn_tiles(&mut app);
        // Two fixed ticks before the next Update.
        for at in [IVec2::X, IVec2::ZERO] {
            app.insert_resource(Valley::new(&bundle(42, at).region));
        }
        app.update();
        assert_eq!(drawn_tiles(&mut app), original);
    }

    #[derive(Debug, PartialEq)]
    struct Snapshot {
        ground: Entity,
        water: Option<Entity>,
        cards: Option<Entity>,
        mesh: AssetId<Mesh>,
        trees: BTreeMap<usize, [Entity; 2]>,
    }

    fn drawn_tiles(app: &mut App) -> BTreeMap<RegionId, Snapshot> {
        let world = app.world_mut();
        let centre = world.resource::<Valley>().id;
        let mut query = world.query::<(Entity, &HorizonVisual, &DrawnTile, &Mesh3d, &Transform)>();
        let mut snapshots = BTreeMap::new();
        let meshes = world.resource::<Assets<Mesh>>();
        for (ground, mark, tile, mesh, transform) in query.iter(world) {
            let id = mark.0;
            assert!(id != centre && in_window(centre, id));
            let offset = IVec2::new(id.x - centre.x, id.z - centre.z);
            let shift = Vec3::new(offset.x as f32, 0., offset.y as f32) * REGION_M;
            assert_eq!(transform.translation, shift);
            let full = offset.abs().max_element() == 1;
            assert_eq!(
                triangles(meshes.get(&mesh.0).unwrap()),
                if full { 8192 } else { 192 }
            );
            let cached = &world.resource::<Horizon>().tiles[&id];
            let cards = world.get::<Mesh3d>(tile.cards.unwrap()).unwrap();
            let cards = meshes.get(&cards.0).unwrap();
            let Some(VertexAttributeValues::Float32x4(kinds)) =
                cards.attribute(Mesh::ATTRIBUTE_COLOR)
            else {
                panic!("missing tree card attributes");
            };
            for (i, site) in cached.sites.iter().enumerate() {
                let near = outside((site.at + shift).xz()) <= REAL_TREE_MARGIN_M;
                assert_eq!(tile.trees.contains_key(&i), near);
                let first_vertex = impostor::CARD_VERTICES * i;
                assert_eq!(kinds[first_vertex][1], if near { REAL_TREE_M } else { 0. });
                let y = if full {
                    site.at.y
                } else {
                    coarse_height(&cached.lod, site.at.xz())
                };
                assert_eq!(positions(cards)[first_vertex][1], y);
            }
            assert!(
                snapshots
                    .insert(
                        id,
                        Snapshot {
                            ground,
                            water: tile.water,
                            cards: tile.cards,
                            mesh: mesh.id(),
                            trees: tile.trees.clone(),
                        }
                    )
                    .is_none()
            );
        }
        snapshots
    }

    #[test]
    fn settled_cardinal_crossing_retains_overlap_and_only_summarizes_new_tiles() {
        let mut app = app(42);
        settle(&mut app);
        let mut before = drawn_tiles(&mut app);
        assert_eq!(before.len(), 24);
        for at in [IVec2::X, IVec2::ZERO] {
            let summaries = app.world().resource::<Horizon>().summaries;
            let world = app.world_mut();
            let prior = world.resource::<Valley>().id;
            let old: Vec<_> = world
                .query::<(Entity, &HorizonVisual)>()
                .iter(world)
                .map(|(e, mark)| (e, mark.0))
                .collect();
            let next = RegionId {
                seed: 42,
                x: at.x,
                z: at.y,
            };
            let ready = world.resource::<Horizon>().tile(next).unwrap();
            world.insert_resource(Valley::new(&ready.region));
            app.update();
            assert_eq!(app.world().resource::<Horizon>().summaries, summaries);
            assert_eq!(drawn_tiles(&mut app).len(), 19);
            settle(&mut app);
            audit(&mut app);
            assert_eq!(app.world().resource::<Horizon>().summaries, summaries + 5);
            let after = drawn_tiles(&mut app);
            let mut retained = 0;
            for (id, prev) in &before {
                if let Some(now) = after.get(id) {
                    retained += 1;
                    assert_eq!(
                        (prev.ground, prev.water, prev.cards),
                        (now.ground, now.water, now.cards)
                    );
                    for (i, parts) in &prev.trees {
                        if let Some(current) = now.trees.get(i) {
                            assert_eq!(current, parts);
                        } else {
                            assert!(parts.iter().all(|&e| app.world().get_entity(e).is_err()));
                        }
                    }
                    let full = |c: RegionId| c.x.abs_diff(id.x).max(c.z.abs_diff(id.z)) == 1;
                    assert_eq!(prev.mesh == now.mesh, full(prior) == full(next));
                }
            }
            assert_eq!(retained, 18);
            assert_eq!(after.len() - retained, 6);
            for (e, id) in old {
                if !after.contains_key(&id) {
                    assert!(app.world().get_entity(e).is_err());
                }
            }
            before = after;
        }
        app.world_mut().remove_resource::<Valley>();
        app.update();
        let world = app.world_mut();
        assert!(world.query::<&HorizonVisual>().iter(world).next().is_none());
        assert!(world.resource::<Horizon>().tiles.is_empty());
    }

    #[test]
    fn match_sky_skips_steady_state_frames_and_catches_new_materials() {
        use crate::masonry::Stuff;
        use elnath_sim::{TimeOfDay, Weather, WorldClock};

        let mut app = app(42);
        app.init_resource::<Assets<Masonry>>();
        let clock = WorldClock {
            time: TimeOfDay::Dusk,
            weather: Weather::Rain,
            ..WorldClock::at(42, 0)
        };
        app.insert_resource(Shade::from(clock))
            .insert_resource(RenderStyleMode::Hybrid);
        app.update();
        let expected = Air::at(clock, RenderStyleMode::Hybrid);

        // Steady frames do not mutate any material asset table.
        let ticks = |app: &App| {
            let world = app.world();
            (
                world.resource_ref::<Assets<Paint>>().last_changed(),
                world.resource_ref::<Assets<Impostor>>().last_changed(),
                world.resource_ref::<Assets<Masonry>>().last_changed(),
            )
        };
        let steady = ticks(&app);
        for _ in 0..4 {
            app.update();
            assert_eq!(ticks(&app), steady);
        }

        // Newly added masonry catches up on the next frame even under a steady sky.
        let stone = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<Masonry>>()
                .get(&stone)
                .unwrap()
                .extension
                .air,
            expected
        );
    }

    #[test]
    fn waiting_on_workers_leaves_the_horizon_unchanged() {
        let mut app = app(42);
        let seen = |app: &App| {
            let horizon = app.world().get_resource_ref::<Horizon>().unwrap();
            let tiles: Vec<_> = horizon.tiles.keys().copied().collect();
            (horizon.last_changed(), (tiles, horizon.last_centre))
        };
        app.update();
        let mut before = seen(&app);
        let mut quiet = 0;
        let started = Instant::now();
        while !app.world().resource::<Horizon>().settled() {
            assert!(started.elapsed().as_secs() < 120, "horizon never settled");
            app.update();
            let after = seen(&app);
            assert_eq!(after.0 != before.0, after.1 != before.1);
            quiet += usize::from(after.0 == before.0);
            before = after;
        }
        assert!(quiet > 0, "no frame waited on the workers");
    }

    #[test]
    fn match_sky_reuses_the_air_until_its_inputs_change() {
        use elnath_sim::{TimeOfDay, Weather, WorldClock};

        let mut app = app(42);
        let clock = WorldClock {
            time: TimeOfDay::Dusk,
            weather: Weather::Rain,
            ..WorldClock::at(42, 0)
        };
        app.insert_resource(Shade::from(clock))
            .insert_resource(RenderStyleMode::Zzz);
        app.update();
        let painted = |app: &App, style| {
            let air = Air::at(clock, style);
            let paints = app.world().resource::<Assets<Paint>>();
            assert!(paints.iter().all(|(_, paint)| paint.air == air));
        };
        painted(&app, RenderStyleMode::Zzz);

        // Rewriting the same inputs uploads nothing.
        let tick = |app: &App| {
            let world = app.world();
            world.resource_ref::<Assets<Paint>>().last_changed()
        };
        let steady = tick(&app);
        app.insert_resource(Shade::from(clock))
            .insert_resource(RenderStyleMode::Zzz);
        app.update();
        assert_eq!(tick(&app), steady);

        // A missing style means Hybrid, so dropping it is a change.
        app.world_mut().remove_resource::<RenderStyleMode>();
        app.update();
        painted(&app, RenderStyleMode::Hybrid);
        assert_ne!(tick(&app), steady);
    }
}
