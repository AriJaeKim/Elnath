//! Regional bindings are per instance. Only the cage offsets change each frame.
use super::{bind, clock, cloth, contact, corrective, region::Cage};
use crate::{
    RegionJournal,
    atmosphere::EnvironmentWind,
    avatar::{PlayerRig, Wardrobe},
    motion_qa::Run,
    online::Snapshot,
    silk::{self, Silk},
};
use bevy::{
    camera::{primitives::Aabb, visibility::VisibilitySystems},
    mesh::MeshVertexBufferLayoutRef,
    pbr::{ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline},
    prelude::*,
    render::{
        gpu_readback::{Readback, ReadbackComplete},
        render_resource::{AsBindGroup, RenderPipelineDescriptor, SpecializedMeshPipelineError},
        storage::ShaderBuffer,
    },
    shader::ShaderRef,
};
use bevy_vrm1::prelude::{Initialized, VrmSystemSets};
use std::collections::BTreeMap;

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
struct Regional {
    #[storage(5, read_only, visibility(vertex))]
    rows: Handle<ShaderBuffer>,
    #[storage(6, read_only, visibility(vertex))]
    offsets: Handle<ShaderBuffer>,
}
impl MaterialExtension for Regional {
    fn prepass_vertex_shader() -> ShaderRef {
        crate::shaders::SILK.into()
    }
    fn specialize(
        _: &MaterialExtensionPipeline,
        d: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        d.vertex.shader_defs.push("REGIONAL".into());
        Ok(())
    }
}

// Writable vertex storage is only requested by the Vulkan QA pipeline.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
struct Probe {
    #[storage(7, visibility(vertex))]
    output: Handle<ShaderBuffer>,
}
impl MaterialExtension for Probe {
    fn specialize(
        _: &MaterialExtensionPipeline,
        d: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        d.vertex.shader_defs.push("REGIONAL_QA".into());
        Ok(())
    }
}
type Body = ExtendedMaterial<Silk, Regional>;
type Observed = ExtendedMaterial<Body, Probe>;

// Regional anchors, limbs and skin sites, then garment shifts and QA originals.
const RIG_POSES: usize = 9 + 12 + 9;
const MAX_SKIN_POSES: usize = RIG_POSES + 9 + 9;

#[derive(Component)]
pub(crate) struct Skin {
    pub(crate) healthy: bool,
    parts: Vec<Entity>,
    cages: Vec<Cage>,
    clock: clock::Clock,
    offsets: Handle<ShaderBuffer>,
    frozen: Option<[Transform; 9]>,
    probes: Vec<Vec<(Vec4, f32)>>,
    sites: Vec<contact::Site>,
    rig: Option<corrective::Rig>,
    surface: contact::Surface,
    garment: Option<cloth::Cloth>,
    flex: [Vec3; 9],
    // Reused every frame so a warm update never allocates.
    poses_scratch: Vec<Transform>,
    fractions_scratch: Vec<f32>,
}

#[derive(Component)]
pub(super) struct Padding {
    hull_m: f32,
    reach_m: f32,
    applied: Option<(bevy::math::Vec3A, bevy::math::Vec3A)>,
}

// Keep the instance's editable Silk asset alive while the renderer uses an
// extension. Studio and the day/night system continue to edit that one asset.
#[derive(Component)]
pub(crate) struct Source {
    pub silk: Handle<Silk>,
    pub original: Option<(LinearRgba, LinearRgba, LinearRgba)>,
    standard: Option<Handle<StandardMaterial>>,
}

#[cfg(test)]
impl Source {
    pub(crate) fn worn(silk: Handle<Silk>) -> Self {
        Self {
            silk,
            original: None,
            standard: None,
        }
    }
}

type Surfaces<'w, 's> = Query<
    'w,
    's,
    (
        &'static Source,
        Option<&'static MeshMaterial3d<Body>>,
        Option<&'static MeshMaterial3d<Observed>>,
    ),
>;
fn sync(
    surfaces: Surfaces,
    silk: Res<Assets<Silk>>,
    mut bodies: ResMut<Assets<Body>>,
    mut observed: Option<ResMut<Assets<Observed>>>,
) {
    for (source, body, qa) in &surfaces {
        let Some(base) = silk.get(&source.silk) else {
            continue;
        };
        if let Some(h) = body
            && bodies.get(&h.0).is_some_and(|m| m.base != *base)
            && let Some(mut m) = bodies.get_mut(&h.0)
        {
            m.base.clone_from(base);
        }
        if let Some(h) = qa
            && let Some(assets) = observed.as_deref_mut()
            && assets.get(&h.0).is_some_and(|m| m.base.base != *base)
            && let Some(mut m) = assets.get_mut(&h.0)
        {
            m.base.base.clone_from(base);
        }
    }
}

#[derive(Resource, Default, serde::Serialize)]
pub(crate) struct Metrics {
    table_sha256: String,
    manifest_sha256: String,
    mapped: [usize; 9],
    names: [&'static str; 9],
    peak_volume_error: f32,
    contact_sites: usize,
    pair_hits: [u64; 6],
    max_residual_mm: f32,
    over_limit_frames: u32,
    unverified_sweeps: u32,
    flex_mm: [f32; 9],
    cloth: Option<cloth::Stats>,
    controlled_gpu_gap_mm: Option<f32>,
    minimum_body_gpu_gap_mm: Option<f32>,
    max_gpu_mm: [f32; 9],
    positive_mm: [f32; 9],
    negative_mm: [f32; 9],
    gpu_positive_mm: [f32; 9],
    gpu_negative_mm: [f32; 9],
    forward_mm: [[f32; 4]; 9],
    reverse_mm: [[f32; 4]; 9],
    breathing_mm: [[f32; 4]; 2],
    gpu_forward_mm: [f32; 9],
    gpu_reverse_mm: [f32; 9],
    gpu_breathing_mm: [f32; 2],
    sag_mm: [f32; 9],
    calibrated_rest_mm: f32,
    settled_mm: f32,
    settled_speed_mm_s: f32,
    max_gpu_error_mm: f64,
    pub failure: Option<&'static str>,
    traces: BTreeMap<u64, Trace>,
}

#[derive(Default, serde::Serialize)]
struct Trace {
    reset: Option<&'static str>,
    anchors: Vec<[f32; 3]>,
    rotations: Vec<[f32; 4]>,
    velocity: Vec<[f32; 3]>,
    acceleration: Vec<[f32; 3]>,
    volume_error: Vec<f32>,
    cage_mm: Vec<[f32; 3]>,
    contacts: contact::Stats,
    flex_mm: [Vec3; 9],
    patch_mm: [Vec3; 9],
    gpu_gap_mm: Option<f32>,
    gpu_inward_mm: Option<f32>,
    cloth_body_gap_mm: Option<f32>,
    body_gpu_gap_mm: Option<f32>,
    gpu: Option<Vec<[f32; 9]>>,
    #[serde(skip)]
    expected: Vec<[f64; 3]>,
}

pub(super) fn register(app: &mut App) {
    let Some(path) = app
        .world()
        .get_resource::<Wardrobe>()
        .and_then(Wardrobe::player_path)
    else {
        return;
    };
    if !app.world().contains_resource::<Assets<ShaderBuffer>>() {
        return;
    }
    if app.world().contains_resource::<Run>() && path.with_extension("secondary.json").exists() {
        app.add_plugins(MaterialPlugin::<Observed>::default())
            .init_resource::<Metrics>();
    }
    app.add_plugins(MaterialPlugin::<Body>::default())
        .add_observer(|event: On<Remove<Initialized>>, mut commands: Commands| {
            let owner = event.event_target();
            commands.queue(move |world: &mut World| detach(world, owner));
        })
        .add_systems(
            PostUpdate,
            (attach, sync, animate)
                .chain()
                .after(VrmSystemSets::PropagateAfterExpressions)
                .before(VisibilitySystems::VisibilityPropagate),
        )
        .add_systems(
            PostUpdate,
            pad.after(animate)
                .after(VisibilitySystems::CalculateBounds)
                .before(VisibilitySystems::CheckVisibility),
        );
}

type BoundsChanged = Or<(
    Changed<Aabb>,
    Added<Padding>,
    Changed<Padding>,
    Changed<GlobalTransform>,
)>;

fn pad(mut meshes: Query<(&mut Aabb, &mut Padding, Option<&GlobalTransform>), BoundsChanged>) {
    for (mut bounds, mut margin, global) in &mut meshes {
        let extents = &mut bounds.bypass_change_detection().half_extents;
        let original = margin
            .applied
            .filter(|(_, old)| *old == *extents)
            .map_or(*extents, |(base, _)| base);
        // A world sphere maps to an ellipsoid. Its axis projections are the
        // inverse matrix row lengths, including inherited shear.
        let inverse = global
            .copied()
            .unwrap_or_default()
            .affine()
            .matrix3
            .inverse()
            .transpose();
        if !inverse.is_finite() {
            continue;
        }
        let radius = bevy::math::Vec3A::new(
            inverse.x_axis.length(),
            inverse.y_axis.length(),
            inverse.z_axis.length(),
        );
        *extents = original + radius * (margin.reach_m + margin.hull_m);
        margin.bypass_change_detection().applied = Some((original, *extents));
    }
}

/// Takes off the materials that only this module knows. For Render QA's Clay.
pub(crate) fn undress(part: &mut EntityCommands) {
    part.remove::<(MeshMaterial3d<Body>, MeshMaterial3d<Observed>)>();
}

fn detach(world: &mut World, owner: Entity) {
    let Ok(mut rig) = world.get_entity_mut(owner) else {
        return;
    };
    let Some(skin) = rig.take::<Skin>() else {
        return;
    };
    if let Some(mut garment) = skin.garment {
        // Authored garments are the avatar's own entities and stay. Only the
        // generated panels are despawned.
        garment.release(world);
        if let Some(e) = garment.entity {
            world.despawn(e);
        }
    }
    for e in skin.parts {
        let Ok(mut part) = world.get_entity_mut(e) else {
            continue;
        };
        if part.contains::<Readback>() {
            part.despawn();
            continue;
        }
        if let Some(pad) = part.take::<Padding>()
            && let Some((base, padded)) = pad.applied
            && let Some(mut bounds) = part.get_mut::<Aabb>()
            && bounds.half_extents == padded
        {
            bounds.half_extents = base;
        }
        if let Some(source) = part.take::<Source>() {
            part.remove::<(MeshMaterial3d<Body>, MeshMaterial3d<Observed>)>();
            if let Some(handle) = source.standard {
                part.insert(MeshMaterial3d(handle));
            } else {
                part.insert(MeshMaterial3d(source.silk));
            }
        }
    }
}

fn attach(mut commands: Commands, players: Query<Entity, (With<PlayerRig>, Changed<Initialized>)>) {
    for owner in &players {
        commands.queue(move |world: &mut World| {
            detach(world, owner);
            let present = world
                .resource::<Wardrobe>()
                .player_path()
                .is_some_and(|path| path.with_extension("secondary.json").is_file());
            if !present && !world.contains_resource::<Metrics>() {
                return;
            }
            if install(world, owner).is_none() {
                warn!("Regional table rejected or unsupported material");
                if let Some(mut m) = world.get_resource_mut::<Metrics>() {
                    m.failure = Some("regional binding rejected");
                }
            }
        });
    }
}

fn silk_material(world: &World, e: Entity) -> Option<Silk> {
    if let Some(mat) = world.get::<MeshMaterial3d<Silk>>(e) {
        return world.resource::<Assets<Silk>>().get(&mat.0).cloned();
    }
    let mat = world.get::<MeshMaterial3d<StandardMaterial>>(e)?;
    let source = world.resource::<Assets<StandardMaterial>>().get(&mat.0)?;
    if source.alpha_mode != AlphaMode::Opaque
        || source.emissive != LinearRgba::BLACK
        || source.base_color_channel != bevy::mesh::UvChannel::Uv0
        || source.uv_transform != bevy::math::Affine2::IDENTITY
        || source.normal_map_texture.is_some()
        || source.emissive_texture.is_some()
        || source.metallic_roughness_texture.is_some()
        || source.occlusion_texture.is_some()
        || source.unlit
    {
        return None;
    }
    let rim = world.resource::<crate::scenery::RimLight>();
    Some(Silk {
        custom: 1,
        fabric: Vec4::ZERO,
        under: crate::fitting::under(elnath_core::AnimePalette::default().skin, None),
        color: source.base_color.to_linear(),
        shade: LinearRgba::rgb(0.54, 0.48, 0.75),
        paint: source.base_color_texture.clone(),
        rim_key: rim.key,
        rim_fill: rim.fill,
        style: *world.resource::<silk::RenderStyleMode>() as u32,
        ..default()
    })
}

fn install(world: &mut World, owner: Entity) -> Option<()> {
    let path = world.resource::<Wardrobe>().player_path()?;
    let binding = bind::regional(world, owner, path)?;
    install_binding(world, owner, binding)
}

// Cage pressure also changes the four bilinear corner offsets. Masking
// only the radial kernel would still transmit that change to the other
// side. Assign each seam row to one side before building any CPU or GPU
// weights. Equal opposing weights form a neutral boundary. The central
// abdomen and overlapping channels on the same side remain independent.
fn isolate_sides(row: &mut Vec<Vec4>) {
    let mut peak = [0_f32; 2];
    for w in row.iter().filter(|w| w.x < 8.) {
        let side = w.x as usize % 2;
        peak[side] = peak[side].max(w.y);
    }
    if peak[0] > 0. && peak[1] > 0. {
        row.retain(|w| {
            let side = w.x as usize % 2;
            w.x == 8. || peak[side] > peak[1 - side]
        });
    }
}

// A primitive and its ink hull draw the same vertices, so they share one table.
fn surfaces(world: &World, part: Entity) -> Option<Vec<(Entity, Silk)>> {
    let mut surfaces = vec![(part, silk_material(world, part)?)];
    if let Some(children) = world.get::<Children>(part) {
        for child in children.iter() {
            if let Some(mat) = silk_material(world, child).filter(|m| m.kind == silk::HULL) {
                surfaces.push((child, mat));
            }
        }
    }
    Some(surfaces)
}

type Weigh<'a> = dyn Fn(Vec3, Vec4) -> (Vec4, f32) + 'a;

fn table(part: &bind::Part, weigh: &Weigh) -> Vec<Vec4> {
    let mut rows = vec![Vec4::ZERO; part.positions.len() * 3];
    for (i, row) in part.weights.iter().enumerate() {
        let [j, k] = part.neighbors[i];
        let p = part.positions[i];
        let start = rows.len();
        for &w in row {
            let (w, pressure) = weigh(p, w);
            rows.push(w);
            rows.push(Vec4::X * pressure);
        }
        rows[3 * i] = Vec4::new(start as f32, rows.len() as f32, j as f32, k as f32);
        rows[3 * i + 1] = (part.positions[j] - p).extend(0.);
        rows[3 * i + 2] = (part.positions[k] - p).extend(0.);
    }
    rows
}

fn install_binding(world: &mut World, owner: Entity, binding: bind::Binding) -> Option<()> {
    let bind::Binding {
        cloth,
        authored_requested,
        authored,
        mut part,
        mut extras,
        cages,
        table_sha256,
        manifest_sha256,
    } = binding;
    // Resolve every material before touching the world.
    let mut drawn = vec![surfaces(world, part.entity)?];
    for extra in &mut extras {
        drawn.push(surfaces(world, extra.entity)?);
        extra.weights.iter_mut().for_each(isolate_sides);
    }
    let mut mapped = [0; 9];
    let mut best = [(0., 0); 9];
    for (i, row) in part.weights.iter_mut().enumerate() {
        isolate_sides(row);
        for w in row {
            let r = w.x as usize;
            mapped[r] += 1;
            // Among tied mask peaks choose the contact-facing extreme in
            // the translation-only bind pose, independently of triangle order.
            let facing = |p: Vec3| match r {
                0 | 1 => p.z,
                4 | 5 => -p.x.abs(),
                8 => -p.y + 0.01 * p.x,
                _ => -p.z,
            };
            if part.neighbors[i] != [i, i]
                && (w.y > best[r].0
                    || (w.y == best[r].0
                        && facing(part.positions[i]) > facing(part.positions[best[r].1])))
            {
                best[r] = (w.y, i);
            }
        }
    }
    if mapped.contains(&0) || best.iter().any(|&(w, _)| w == 0.) {
        return None;
    }
    // Every part measures pressure from the first part's peaks. Vertices that
    // coincide across parts then get the same displacement.
    let peaks = best.map(|(_, i)| part.positions[i]);
    let weigh = |p: Vec3, w: Vec4| {
        let peak = peaks[w.x as usize];
        (w, contact::kernel(p.distance_squared(peak)))
    };
    let sample = |i: usize| -> Vec<_> {
        let row = part.weights[i].iter();
        row.map(|&w| weigh(part.positions[i], w)).collect()
    };
    let mut tables: Vec<_> = std::iter::once(&part)
        .chain(&extras)
        .map(|part| table(part, &weigh))
        .collect();
    let rig = corrective::Rig::bind(world, owner);
    let mut sites = Vec::new();
    if rig.is_some() {
        for (_, i) in best {
            sites.push(contact::Site::bind(
                world,
                part.entity,
                i,
                part.positions[i],
                sample(i),
            )?);
        }
    } else if cloth && !authored_requested {
        return None;
    }
    let mut probes = Vec::new();
    let qa = world.contains_resource::<Metrics>();
    if qa {
        for (r, (_, i)) in best.into_iter().enumerate() {
            // Bit set per region. Several valid masks may peak at one vertex.
            tables[0][3 * i + 1].w += (1u32 << r) as f32;
            probes.push(sample(i));
        }
        let mut m = world.resource_mut::<Metrics>();
        m.contact_sites = sites.len();
        m.names = bind::NAMES;
        m.mapped = mapped;
        m.table_sha256 = table_sha256;
        m.manifest_sha256 = manifest_sha256;
    }
    let mut buffers = world.resource_mut::<Assets<ShaderBuffer>>();
    // One set of cage offsets drives every part.
    let offsets = buffers.add(ShaderBuffer::from(vec![Vec4::ZERO; 46]));
    let mut parts = Vec::new();
    for (drawn, rows) in drawn.into_iter().zip(tables) {
        let regional = Regional {
            rows: buffers.add(ShaderBuffer::from(rows)),
            offsets: offsets.clone(),
        };
        parts.extend(drawn.into_iter().map(|(e, mat)| (e, mat, regional.clone())));
    }
    let mut installed = Vec::new();
    for (e, base, extension) in parts {
        installed.push(e);
        let standard = world
            .get::<MeshMaterial3d<StandardMaterial>>(e)
            .map(|h| h.0.clone());
        if standard.is_some() {
            world.entity_mut(owner).remove::<crate::fitting::Fitted>();
        }
        let source = Source {
            silk: world
                .get::<MeshMaterial3d<Silk>>(e)
                .map(|h| h.0.clone())
                .unwrap_or_else(|| world.resource_mut::<Assets<Silk>>().add(base.clone())),
            original: standard
                .as_ref()
                .map(|_| (base.color, base.shade, base.highlight)),
            standard,
        };
        let hull_m = if base.kind == silk::HULL { 0.022 } else { 0. };
        let body = Body { base, extension };
        world
            .entity_mut(e)
            .remove::<(MeshMaterial3d<Silk>, MeshMaterial3d<StandardMaterial>)>()
            .insert((
                source,
                Padding {
                    hull_m,
                    reach_m: 0.,
                    applied: None,
                },
            ));
        if qa && e == part.entity {
            let output = world
                .resource_mut::<Assets<ShaderBuffer>>()
                .add(ShaderBuffer::from(vec![0u32; 9 * 10]));
            let handle = world.resource_mut::<Assets<Observed>>().add(Observed {
                base: body,
                extension: Probe {
                    output: output.clone(),
                },
            });
            world.entity_mut(e).insert(MeshMaterial3d(handle));
            let reader = world
                .spawn((ChildOf(owner), Readback::buffer(output)))
                .observe(readback)
                .id();
            installed.push(reader);
        } else {
            let handle = world.resource_mut::<Assets<Body>>().add(body);
            world.entity_mut(e).insert(MeshMaterial3d(handle));
        }
    }
    // Authored garments replace the panels. Without the limb rig they stay
    // skinned, and the skin still binds.
    let garment = if authored_requested {
        rig.as_ref()
            .and_then(|_| cloth::Cloth::bind_authored(world, authored))
    } else {
        cloth.then(|| cloth::Cloth::install(world, owner))
    };
    let pose_capacity = if garment.is_some() {
        MAX_SKIN_POSES
    } else if rig.is_some() {
        RIG_POSES
    } else {
        cages.len()
    };
    world.entity_mut(owner).insert(Skin {
        garment,
        sites,
        rig,
        surface: default(),
        flex: default(),
        parts: installed,
        healthy: false,
        cages,
        clock: default(),
        offsets,
        frozen: None,
        probes,
        poses_scratch: Vec::with_capacity(pose_capacity),
        // Clock emits one spring fraction per two of at most four steps.
        fractions_scratch: Vec::with_capacity(2),
    });
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn animate(
    time: Res<Time>,
    snapshot: Option<Res<Snapshot>>,
    wind: Option<Res<EnvironmentWind>>,
    journal: Option<Res<RegionJournal>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut skins: Query<(Entity, &mut Skin, &super::Response)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut gates: Query<&mut Visibility>,
    mut margins: Query<&mut Padding>,
    globals: Query<&GlobalTransform>,
    morphs: contact::Morphs,
    cameras: Query<(&Camera, &GlobalTransform), With<Camera3d>>,
    mut metrics: Option<ResMut<Metrics>>,
) {
    for (owner, mut skin, response) in &mut skins {
        if let Some(c) = &mut skin.garment {
            // QA always measures the full solver.
            let distance = globals.get(owner).ok().and_then(|root| {
                cameras
                    .iter()
                    .filter(|(camera, _)| camera.is_active)
                    .map(|(_, eye)| eye.translation().distance(root.translation()))
                    .min_by(f32::total_cmp)
            });
            c.set_camera_distance(distance.filter(|_| metrics.is_none()));
        }
        let frame = journal.as_ref().map_or(0, |j| j.sim().tick());
        if let Some(c) = &mut skin.garment {
            c.wind = wind.as_ref().map_or(Vec3::ZERO, |w| w.push());
        }
        let result = skin.update(
            time.elapsed_secs_f64(),
            snapshot.as_ref().map(|s| s.tick),
            &globals,
            &morphs,
            frame,
            response,
            metrics.as_deref_mut(),
            &mut buffers,
        );
        let uploaded = skin.garment.as_ref().is_none_or(|c| {
            let root = result.and_then(|_| globals.get(owner).ok());
            if c.authored() {
                return c.present_authored(&mut meshes, &globals, root.is_some());
            }
            let Some(mut gate) = c.entity.and_then(|e| gates.get_mut(e).ok()) else {
                return false;
            };
            c.present(&mut meshes, root, &mut gate)
        });
        skin.healthy = result.is_some() && uploaded;
        if skin.healthy {
            let reach = skin
                .cages
                .iter()
                .zip(&skin.clock.anchors)
                .map(|(c, a)| c.spec.reach_m(a.pose.scale.y))
                .fold(0_f32, f32::max);
            for &e in &skin.parts {
                if let Ok(mut margin) = margins.get_mut(e)
                    && margin.reach_m != reach
                {
                    margin.reach_m = reach;
                }
            }
        } else {
            skin.clock = default();
            skin.surface = default();
            if let Some(c) = &mut skin.garment {
                c.reset();
            }
            for c in &mut skin.cages {
                c.reset();
            }
            if let Some(mut buffer) = buffers.get_mut(&skin.offsets)
                && let Some(data) = buffer.cast_slice_mut::<Vec4>()
            {
                data.fill(Vec4::ZERO);
            }
            if let Some(m) = metrics.as_deref_mut() {
                m.failure = Some("invalid regional pose");
            }
        }
    }
}

// The two independent trials start from a held anchor. Continue at constant
// velocity after the 100 ms pulse so stopping cannot produce a second impulse.
fn pulse(frame: u64) -> f32 {
    let (start, sign) = if frame < 180 { (150, 1.) } else { (210, -1.) };
    let t = frame.saturating_sub(start) as f32 / 60.;
    sign * if t <= 0.1 {
        3. * t * t
    } else {
        0.03 + 0.6 * (t - 0.1)
    }
}

// Morph motion is independent of the cage solver. Calibration pulses never
// reach cloth. Shifts inside the breathing allowance stay out of the envelope
// at every site, so an idle cycle cannot keep waking the weave or invalidating
// a far fit.
pub(super) fn garment_shifts(
    mut shifts: [Vec3; 9],
    sites: &[contact::Site],
    cages: &[Cage],
    surface: &contact::Surface,
    scale: f32,
    controlled: bool,
) -> [Vec3; 9] {
    if !controlled {
        for (shift, site) in shifts.iter_mut().zip(sites) {
            let margin = super::threadfit::BREATH_MARGIN_M * scale;
            *shift += past_breath(site.delta(cages, surface), margin);
        }
    }
    shifts
}

/// Nothing inside `margin`, all of `delta` past twice that, and a straight ramp
/// between, so a shift that grows past the allowance never jumps. The result
/// falls short of `delta` by at most `margin`.
fn past_breath(delta: Vec3, margin: f32) -> Vec3 {
    let length = delta.length();
    if length <= margin {
        Vec3::ZERO
    } else if length >= 2. * margin {
        delta
    } else {
        delta * (2. * (length - margin) / length)
    }
}

impl Skin {
    /// Solver counters for scene inspection. None without a garment layer.
    pub(crate) fn cloth(&self) -> Option<impl serde::Serialize + use<>> {
        self.garment.as_ref().map(|c| c.stats)
    }

    #[allow(clippy::too_many_arguments)]
    fn update(
        &mut self,
        now: f64,
        packet: Option<u64>,
        globals: &Query<&GlobalTransform>,
        morphs: &contact::Morphs,
        frame: u64,
        response: &super::Response,
        metrics: Option<&mut Metrics>,
        buffers: &mut Assets<ShaderBuffer>,
    ) -> Option<()> {
        let poses = &mut self.poses_scratch;
        poses.clear();
        for c in &self.cages {
            poses.push(clock::basis(*globals.get(c.entity).ok()?)?);
        }
        let mut shifts = [Vec3::ZERO; 9];
        if let Some(rig) = &self.rig {
            rig.sample(globals, poses)?;
            for (site, shift) in self.sites.iter().zip(&mut shifts) {
                let (pose, delta) = site.sample(globals, morphs)?;
                poses.push(pose);
                *shift = delta;
            }
        }
        // [0..9] regional anchors, [9..21] limbs, [21..30] sampled
        // skin. Cloth interpolates morph vectors in pelvis space [30..39].
        // QA also keeps the unmodified anchors [39..48] for pulse tracks.
        let real_pose = self.garment.as_ref().map(|_| {
            std::array::from_fn::<_, 21, _>(|i| clock::Anchor {
                pose: poses[i],
                ..default()
            })
        });
        if self.garment.is_some() {
            let inverse = poses[2].rotation.inverse();
            poses.extend(shifts.map(|v| Transform::from_translation(inverse * v)));
            if metrics.is_some() {
                poses.extend_from_within(0..9);
            }
        }
        // Interpolate secondary contact sites relative to the pelvis. A
        // half-turn in one render frame would otherwise collapse both
        // legs onto the pelvis halfway through the frame.
        if self.rig.is_some() {
            let hips = poses[2];
            for p in &mut poses[9..30] {
                p.translation = hips.rotation.inverse() * (p.translation - hips.translation);
                p.rotation = (hips.rotation.inverse() * p.rotation).normalize();
            }
        }
        let controlled =
            metrics.is_some() && (!(240..1140).contains(&frame) || (780..1020).contains(&frame));
        if controlled {
            let frozen = self
                .frozen
                .get_or_insert_with(|| std::array::from_fn(|i| poses[i]));
            poses[..9].copy_from_slice(frozen);
            if frame < 240 {
                for pose in &mut poses[..9] {
                    pose.translation.y += pulse(frame);
                }
            } else if (780..900).contains(&frame) {
                for pose in &mut poses[..9] {
                    pose.translation += pose.rotation * Vec3::Z * pulse(frame - 660);
                }
            }
        } else {
            self.frozen = None;
        }
        if metrics.is_some() && matches!(frame, 180 | 240 | 780 | 840 | 900 | 1020) {
            self.clock = default();
        }
        let breath = if controlled && (930..990).contains(&frame) {
            0.0024
        } else if controlled {
            0.
        } else {
            response.cage_breath_m()
        };
        let contacts = metrics.is_none() || crate::motion_qa::contacts_enabled();
        let clip = if metrics.is_some() { frame } else { 0 };
        self.surface.stats = default();
        let mut valid = true;
        let (clock, fractions) = (&mut self.clock, &mut self.fractions_scratch);
        let batch = clock.advance_into(now, packet, poses, fractions, |samples| {
            let mut world: [clock::Anchor; MAX_SKIN_POSES] = std::array::from_fn(|_| default());
            let anchors = if self.rig.is_some() {
                let hips = samples.get(41).unwrap_or(&samples[2]).pose;
                for (i, (dest, source)) in world.iter_mut().zip(samples).enumerate() {
                    *dest = *source;
                    if (9..30).contains(&i) {
                        dest.pose.translation =
                            hips.translation + hips.rotation * source.pose.translation;
                        dest.pose.rotation = (hips.rotation * source.pose.rotation).normalize();
                    }
                }
                &world[..samples.len()]
            } else {
                samples
            };
            if !controlled && self.rig.is_some() {
                self.flex = corrective::targets(anchors, response.gait.stance());
            } else {
                self.flex = default();
            }

            for (i, (c, a)) in self.cages.iter_mut().zip(anchors).enumerate() {
                c.solve(a, if i < 2 { breath } else { 0. }, self.flex[i]);
                valid &= !c.invalid;
            }
            if self.rig.is_some() && !controlled {
                let body = contact::Body::new(anchors);
                self.surface
                    .step(&mut self.cages, anchors, &self.sites, body, clip, contacts);
            } else {
                self.surface = default();
            }
            if let Some(c) = &mut self.garment {
                // The QA impulse moves cage anchors only. Keep the garment
                // pinned to the actual pose throughout the calibration clips.
                let real: [_; 21] =
                    std::array::from_fn(|i| anchors[if controlled && i < 9 { 39 + i } else { i }]);
                let morph = std::array::from_fn(|i| {
                    real[2].pose.rotation * anchors[30 + i].pose.translation
                });
                c.shifts = garment_shifts(
                    morph,
                    &self.sites,
                    &self.cages,
                    &self.surface,
                    real[2].pose.scale.y,
                    controlled,
                );
                valid &= c.step(&real);
            }
        })?;
        if !valid {
            return None;
        }
        if batch.reset.is_some() {
            self.surface = default();
            self.flex = default();
            for c in &mut self.cages {
                c.reset();
            }
        }
        let mut buffer = buffers.get_mut(&self.offsets)?;
        let data = buffer.cast_slice_mut::<Vec4>()?;
        data[0].x = frame as f32;
        for (i, c) in self.cages.iter().enumerate() {
            data[37 + i] = self.surface.offsets[i].extend(f32::from(self.surface.active[i]));
            if c.invalid {
                return None;
            }
            for j in 0..4 {
                data[1 + i * 4 + j] = c.u[4 + j].extend(0.);
            }
        }
        if let (Some(c), Some(a)) = (&mut self.garment, real_pose) {
            c.shifts = garment_shifts(
                shifts,
                &self.sites,
                &self.cages,
                &self.surface,
                a[2].pose.scale.y,
                controlled,
            );
            if batch.reset.is_some() {
                c.reseed(&a);
            }
            c.prepare_display(&a, metrics.is_some());
        }
        if let Some(m) = metrics {
            if (121..=1320).contains(&frame) && !m.traces.contains_key(&frame) {
                m.record(frame, self, batch.reset);
            }
            if std::env::var_os("ELNATH_QA_DISCONNECT_SKIN").is_some() {
                data[1..].fill(Vec4::ZERO);
            }
        }
        Some(())
    }
}

impl Metrics {
    pub fn has_cloth(&self) -> bool {
        self.cloth.is_some()
    }
    fn record(&mut self, frame: u64, skin: &Skin, reset: Option<&'static str>) {
        let mut cage_mm = Vec::new();
        let contacts = skin.surface.stats;
        for (n, count) in self.pair_hits.iter_mut().zip(contacts.hits) {
            *n += u64::from(count);
        }
        self.max_residual_mm = self.max_residual_mm.max(contacts.residual_mm);
        self.over_limit_frames += u32::from(contacts.over_limit);
        self.unverified_sweeps += contacts.unverified_sweeps;
        self.cloth = skin.garment.as_ref().map(|c| c.stats);
        for (peak, value) in self.flex_mm.iter_mut().zip(skin.flex) {
            *peak = peak.max(value.length() * 1000.);
        }
        for (i, c) in skin.cages.iter().enumerate() {
            let forward = skin.clock.anchors[i].pose.rotation * Vec3::Z;
            let corners = std::array::from_fn(|j| 1000. * forward.dot(c.u[4 + j]));
            match frame {
                816 => self.forward_mm[i] = corners,
                876 => self.reverse_mm[i] = corners,
                989 if i < 2 => self.breathing_mm[i] = corners,
                _ => {}
            }
            self.peak_volume_error = self.peak_volume_error.max(c.error);
            let offset = c.u[4..].iter().sum::<Vec3>() * 250.;
            if frame == 149 {
                self.sag_mm[i] = c.sag.y * 1000.;
                self.calibrated_rest_mm = self.calibrated_rest_mm.max(offset.length());
            }
            if (151..=156).contains(&frame) {
                self.positive_mm[i] = self.positive_mm[i].min(offset.y);
            }
            if (211..=216).contains(&frame) {
                self.negative_mm[i] = self.negative_mm[i].max(offset.y);
            }
            if frame > 1290 {
                for j in 4..8 {
                    self.settled_mm = self.settled_mm.max(1000. * c.u[j].length());
                    self.settled_speed_mm_s = self.settled_speed_mm_s.max(1000. * c.v[j].length());
                }
            }
            cage_mm.push(offset.to_array());
        }
        let expected = skin
            .probes
            .iter()
            .map(|row| {
                let mut delta = bevy::math::DVec3::ZERO;
                for &(w, k) in row {
                    delta += skin.surface.offsets[w.x as usize].as_dvec3()
                        * f64::from(w.y)
                        * f64::from(k);
                    let c = &skin.cages[w.x as usize];
                    let [u, v] = [f64::from(w.z), f64::from(w.w)];
                    for (j, f) in [(1. - u) * (1. - v), u * (1. - v), (1. - u) * v, u * v]
                        .into_iter()
                        .enumerate()
                    {
                        let blend = if skin.surface.active[w.x as usize] {
                            1. - k.abs()
                        } else {
                            1.
                        };
                        delta += c.u[4 + j].as_dvec3() * (f * f64::from(w.y) * f64::from(blend));
                    }
                }
                delta.to_array()
            })
            .collect();
        self.traces.insert(
            frame,
            Trace {
                reset,
                rotations: skin
                    .clock
                    .anchors
                    .iter()
                    .map(|a| a.pose.rotation.to_array())
                    .collect(),
                velocity: skin
                    .clock
                    .anchors
                    .iter()
                    .map(|a| a.velocity.to_array())
                    .collect(),
                volume_error: skin.cages.iter().map(|c| c.error).collect(),
                anchors: skin
                    .clock
                    .anchors
                    .iter()
                    .map(|a| a.pose.translation.to_array())
                    .collect(),
                acceleration: skin
                    .clock
                    .anchors
                    .iter()
                    .map(|a| a.acceleration.to_array())
                    .collect(),
                cage_mm,
                contacts,
                flex_mm: skin.flex.map(|v| v * 1000.),
                patch_mm: skin.surface.offsets.map(|v| v * 1000.),
                gpu_gap_mm: None,
                gpu_inward_mm: None,
                cloth_body_gap_mm: skin.garment.as_ref().and_then(|c| c.gap_mm),
                body_gpu_gap_mm: None,
                expected,
                gpu: None,
            },
        );
    }

    pub fn check(&self) -> Result<bool, &'static str> {
        if let Some(reason) = self.failure {
            return Err(reason);
        }
        if self.traces.len() != 1200 || self.traces.values().any(|t| t.gpu.is_none()) {
            return Ok(false);
        }
        if self.contact_sites != 9 {
            return Err("missing mapped regional probes or limb bindings");
        }
        if self.flex_mm.iter().any(|&x| !x.is_finite() || x < 0.01) {
            return Err("inactive regional corrective");
        }
        if self
            .cloth
            .is_some_and(|c| c.steps == 0 || c.body_hits == 0 || c.peak_mm.iter().any(|d| *d <= 0.))
        {
            return Err("inactive cloth layer or body contact");
        }
        if self
            .traces
            .values()
            .filter(|t| t.gpu_gap_mm.is_some() && t.gpu_inward_mm.is_some())
            .count()
            != 120
        {
            return Err("missing controlled contact samples");
        }
        if crate::motion_qa::contacts_enabled()
            && self.controlled_gpu_gap_mm.is_none_or(|gap| gap < 0.)
        {
            return Err("controlled GPU probe penetration");
        }
        if crate::motion_qa::contacts_enabled()
            && (self.minimum_body_gpu_gap_mm.is_none_or(|gap| gap < 0.)
                || self.unverified_sweeps > 0)
        {
            return Err("body probe penetration or uncertified swept contact");
        }
        if self.cloth.is_some_and(|c| {
            c.min_cloth_body_gap_mm
                .is_none_or(|g| !g.is_finite() || g < 0.)
                || self
                    .traces
                    .values()
                    .any(|t| t.cloth_body_gap_mm.is_none_or(|g| !g.is_finite() || g < 0.))
        }) {
            return Err("cloth face inside body capsule");
        }
        if self.positive_mm.iter().any(|x| *x > -1.) || self.negative_mm.iter().any(|x| *x < 1.) {
            return Err("regional pulse lag below 1 mm");
        }
        if self.calibrated_rest_mm >= 1. || self.settled_mm >= 1. || self.settled_speed_mm_s >= 5. {
            return Err("regional settling failed");
        }
        if self.max_gpu_mm.iter().any(|x| *x < 0.01) {
            return Err("unmoved GPU probe");
        }
        if self.forward_mm.iter().flatten().any(|&d| d > -1.)
            || self.reverse_mm.iter().flatten().any(|&d| d < 1.)
            || self.breathing_mm.iter().flatten().any(|&d| d < 1.)
        {
            return Err("forward pulse or breathing corner below 1 mm");
        }
        if self.gpu_positive_mm.iter().any(|x| *x >= 0.)
            || self.gpu_negative_mm.iter().any(|x| *x <= 0.)
        {
            return Err("GPU probe did not reverse with the pulse");
        }
        Ok(true)
    }
}

fn readback(event: On<ReadbackComplete>, mut m: ResMut<Metrics>) {
    let words: Vec<u32> = event.to_shader_type();
    if words.len() != 90 {
        m.failure = Some("invalid GPU readback size");
        return;
    }
    let frame = u64::from(words[0]);
    if !m.traces.contains_key(&frame) {
        return;
    }
    let mut gpu = Vec::new();
    for (i, row) in words.as_chunks::<10>().0.iter().enumerate() {
        if u64::from(row[0]) != frame {
            return;
        }
        let mut p: [f32; 9] = std::array::from_fn(|j| f32::from_bits(row[1 + j]));
        let n = Vec3::new(p[3], p[4], p[5]);
        if !n.is_normalized() || p.iter().any(|x| !x.is_finite()) {
            m.failure = Some("invalid GPU probe");
            return;
        }
        // Subtract the two actual GPU positions here. Shader optimizers can
        // otherwise simplify (p + delta) - p to the input delta.
        let point = Vec3::new(p[0], p[1], p[2]);
        let d = point - Vec3::new(p[6], p[7], p[8]);
        let forward = Quat::from_array(m.traces[&frame].rotations[i]) * Vec3::Z;
        let distance = forward.dot(d) * 1000.;
        if i == 0
            && let Some(tool) = m.traces[&frame].contacts.controlled
        {
            // Clearance follows the closest point on the finite tool. Only
            // indentation is projected onto the animated chest axis.
            let gap = tool.gap(point, 0.) * 1000.;
            let trace = m.traces.get_mut(&frame).unwrap();
            trace.gpu_gap_mm = Some(gap);
            trace.gpu_inward_mm = Some(-distance);
            m.controlled_gpu_gap_mm = Some(m.controlled_gpu_gap_mm.map_or(gap, |old| old.min(gap)));
        }
        match frame {
            816 => m.gpu_forward_mm[i] = distance,
            876 => m.gpu_reverse_mm[i] = distance,
            989 if i < 2 => m.gpu_breathing_mm[i] = distance,
            _ => {}
        }
        p[6..].copy_from_slice(&d.to_array());
        let error = d.as_dvec3().distance(m.traces[&frame].expected[i].into()) * 1000.;
        m.max_gpu_error_mm = m.max_gpu_error_mm.max(error);
        m.max_gpu_mm[i] = m.max_gpu_mm[i].max(1000. * d.length());
        if (151..=156).contains(&frame) {
            m.gpu_positive_mm[i] = m.gpu_positive_mm[i].min(1000. * d.y);
        }
        if (211..=216).contains(&frame) {
            m.gpu_negative_mm[i] = m.gpu_negative_mm[i].max(1000. * d.y);
        }
        if error > 0.02 {
            m.failure = Some("GPU skin displacement mismatch");
        }
        gpu.push(p);
    }
    if gpu.len() == 9 {
        if let Some(body) = m.traces[&frame].contacts.body {
            let points = std::array::from_fn(|i| Vec3::new(gpu[i][0], gpu[i][1], gpu[i][2]));
            let gap = body.gap(&points) * 1000.;
            m.traces.get_mut(&frame).unwrap().body_gpu_gap_mm = Some(gap);
            m.minimum_body_gpu_gap_mm =
                Some(m.minimum_body_gpu_gap_mm.map_or(gap, |old| old.min(gap)));
        }
        m.traces.get_mut(&frame).unwrap().gpu = Some(gpu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::morph::MeshMorphWeights;

    use crate::customizer::Studio;
    use bevy::{gltf::GltfMaterialName, mesh::skinning::SkinnedMesh};
    use bevy_vrm1::prelude::{MToonMaterial, OutlineWidthMode, VrmHandle};

    #[test]
    fn breathing_deadband_is_continuous_and_covers_every_site() {
        const MARGIN_M: f32 = super::super::threadfit::BREATH_MARGIN_M;
        let axis = Vec3::new(1., -2., 2.) / 3.;
        let mut last = Vec3::ZERO;
        for i in 0..=600 {
            let delta = axis * (i as f32 * 1e-5);
            let shift = past_breath(delta, MARGIN_M);
            // Twice the input rate at most, and never short by over the margin.
            assert!(shift.distance(last) < 2.1e-5, "{i}: {last} -> {shift}");
            assert!(shift.distance(delta) <= MARGIN_M + 1e-7);
            last = shift;
        }
        assert_eq!(last, axis * (600. * 1e-5));

        let mut sites: [contact::Site; 9] = std::array::from_fn(|_| default());
        for site in &mut sites {
            site.weights.push((Vec4::Y, 1.));
        }
        let cages = [Cage::new(
            super::super::region::tests::sample(),
            Entity::PLACEHOLDER,
        )];
        let mut surface = contact::Surface::default();
        surface.active[0] = true;
        for (offset, expected) in [(0.0019, 0.), (0.003, 0.002), (0.005, 0.005)] {
            surface.offsets[0] = Vec3::Z * offset;
            let shifts = garment_shifts(default(), &sites, &cages, &surface, 1., false);
            for shift in shifts {
                assert!(
                    shift.abs_diff_eq(Vec3::Z * expected, 1e-6),
                    "{offset}: {shift}"
                );
            }
        }
    }

    #[test]
    fn garment_clearance_includes_morph_and_solved_chest_pressure() {
        let mut sites: [contact::Site; 9] = std::array::from_fn(|_| default());
        sites[0].weights.push((Vec4::Y, 1.));
        let mut surface = contact::Surface::default();
        surface.active[0] = true;
        surface.offsets[0] = Vec3::NEG_Z * 0.005;
        let mut shifts = [Vec3::ZERO; 9];
        shifts[0] = Vec3::Z * 0.020;
        let cages = [Cage::new(
            super::super::region::tests::sample(),
            Entity::PLACEHOLDER,
        )];
        let rest = [clock::Anchor::default(); 21];
        let solved = |controlled| garment_shifts(shifts, &sites, &cages, &surface, 1., controlled);
        let posed = super::super::threadfit::envelope(&rest, &solved(false));
        assert!((posed.shapes[10].b - posed.shapes[9].b).abs_diff_eq(Vec3::Z * 0.015, 1e-6));
        assert_eq!(solved(true), shifts);
    }

    fn tool_readback(tool: contact::Shape, point: Vec3) -> (f32, f32) {
        let mut world = World::new();
        world.init_resource::<Metrics>();
        let entity = world.spawn_empty().observe(readback).id();
        world.resource_mut::<Metrics>().traces.insert(
            680,
            Trace {
                rotations: vec![Quat::IDENTITY.to_array(); 9],
                contacts: contact::Stats {
                    controlled: Some(tool),
                    ..default()
                },
                expected: vec![[0., 0., -0.007]; 9],
                ..default()
            },
        );
        let before = point + 0.007 * Vec3::Z;
        let mut data = Vec::new();
        for _ in 0..9 {
            data.extend(680_u32.to_ne_bytes());
            for v in [point, Vec3::Z, before] {
                data.extend(v.to_array().into_iter().flat_map(f32::to_ne_bytes));
            }
        }
        world.trigger(ReadbackComplete { entity, data });
        let metrics = world.resource::<Metrics>();
        assert_eq!(metrics.failure, None);
        let trace = &metrics.traces[&680];
        assert_eq!(metrics.controlled_gpu_gap_mm, trace.gpu_gap_mm);
        (trace.gpu_gap_mm.unwrap(), trace.gpu_inward_mm.unwrap())
    }

    #[test]
    fn off_axis_sphere_clearance_is_independent_of_inward_travel() {
        let tool = contact::Shape::segment(Vec3::ZERO, Vec3::ZERO, 0.045);
        let (gap, inward) = tool_readback(tool, Vec3::new(0.030, 0., -0.040));
        assert!((gap - 5.).abs() < 1e-4);
        assert!((inward - 7.).abs() < 1e-4);
    }

    #[test]
    fn capsule_clearance_clamps_to_both_end_caps() {
        let axis = Vec3::Y * 0.050;
        let tool = contact::Shape::segment(-axis, axis, 0.045);
        for (y, expected) in [(-0.080, 5.), (0., -5.), (0.080, 5.)] {
            let (gap, inward) = tool_readback(tool, Vec3::new(0., y, -0.040));
            assert!((gap - expected).abs() < 1e-4);
            assert!((inward - 7.).abs() < 1e-4);
        }
    }

    #[test]
    fn authored_cloth_draws_the_avatar_mesh_and_hands_it_back() {
        use bevy::camera::visibility::NoFrustumCulling;
        use bevy::ecs::system::SystemState;
        use bevy::mesh::VertexAttributeValues;
        use bevy_vrm1::prelude::*;
        use bind::sidecar_tests::{garment_spec, skin_to, spawn, write};
        use serde_json::json;
        let dir = Scratch::new();
        let (mut app, owner, ..) = scene();
        let (joints, parts) = spawn(app.world_mut(), owner);
        let part = parts[1];
        let world = app.world_mut();
        // Skin both drawn primitives wholly to the chest. The limb rig samples
        // weights on the regional one.
        for e in [parts[0], part] {
            skin_to(world, e, joints);
            let handle = world.get::<Mesh3d>(e).unwrap().0.clone();
            let mut meshes = world.resource_mut::<Assets<Mesh>>();
            let mut mesh = meshes.get_mut(&handle).unwrap();
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
            );
            mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1_f32, 0., 0., 0.]; 3]);
        }
        // The limb rig that the body capsules follow.
        let limbs: [Entity; 12] = std::array::from_fn(|_| {
            world
                .spawn((
                    Transform::default(),
                    GlobalTransform::default(),
                    RestGlobalTransform(GlobalTransform::IDENTITY),
                ))
                .id()
        });
        world.entity_mut(owner).insert((
            RestWorldTransform(GlobalTransform::IDENTITY),
            LeftUpperLegBoneEntity(limbs[0]),
            LeftLowerLegBoneEntity(limbs[1]),
            LeftFootBoneEntity(limbs[2]),
            LeftUpperArmBoneEntity(limbs[3]),
            LeftLowerArmBoneEntity(limbs[4]),
            LeftHandBoneEntity(limbs[5]),
            RightUpperLegBoneEntity(limbs[6]),
            RightLowerLegBoneEntity(limbs[7]),
            RightFootBoneEntity(limbs[8]),
            RightUpperArmBoneEntity(limbs[9]),
            RightLowerArmBoneEntity(limbs[10]),
            RightHandBoneEntity(limbs[11]),
        ));
        let authored = world.get::<Mesh3d>(part).unwrap().0.clone();
        let uvs = vec![[0.1_f32, 0.2], [0.3, 0.4], [0.5, 0.6]];
        world
            .resource_mut::<Assets<Mesh>>()
            .get_mut(&authored)
            .unwrap()
            .insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs.clone());
        world
            .resource_mut::<Assets<Mesh>>()
            .get_mut(&authored)
            .unwrap()
            .insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0., 0., 1.]; 3]);
        app.update();
        let hull = app.world().get::<Children>(part).unwrap()[0];
        let spawned = app.world().entities().count_spawned();
        let install = |app: &mut App, cloth: bool, entry: serde_json::Value| {
            write(&dir.avatar(), 0, |m| {
                m["cloth"] = json!(cloth);
                m["authored_cloth"] = json!([entry]);
            });
            let bound = bind::regional(app.world(), owner, &dir.avatar()).unwrap();
            install_binding(app.world_mut(), owner, bound).unwrap();
        };
        // A rejected entry leaves the skin bound, and no panels stand in for it.
        let mut broken = garment_spec();
        broken["pin"] = json!({"vertices":[9]});
        install(&mut app, true, broken);
        assert!(app.world().get::<Skin>(owner).unwrap().garment.is_none());
        detach(app.world_mut(), owner);

        install(&mut app, false, garment_spec());
        let skin = app.world().get::<Skin>(owner).unwrap();
        let garment = skin.garment.as_ref().unwrap();
        assert!(garment.authored() && garment.entity.is_none());
        let drawn = app.world().get::<Mesh3d>(part).unwrap().0.clone();
        assert_ne!(drawn, authored);
        for e in [part, hull] {
            assert_eq!(app.world().get::<Mesh3d>(e).unwrap().0, drawn);
            assert!(app.world().get::<SkinnedMesh>(e).is_none());
            assert!(app.world().get::<NoFrustumCulling>(e).is_some());
        }
        let material = app
            .world()
            .get::<MeshMaterial3d<Silk>>(part)
            .unwrap()
            .0
            .clone();

        let mut garment = app
            .world_mut()
            .get_mut::<Skin>(owner)
            .unwrap()
            .garment
            .take()
            .unwrap();
        let anchors = [clock::Anchor::default(); 21];
        garment.reseed(&anchors);
        for _ in 0..30 {
            assert!(garment.step(&anchors));
            garment.prepare_display(&anchors, true);
        }
        let world = app.world_mut();
        let mut state = SystemState::<(Query<&GlobalTransform>, ResMut<Assets<Mesh>>)>::new(world);
        let (globals, mut meshes) = state.get_mut(world).unwrap();
        assert!(!garment.present_authored(&mut meshes, &globals, false));
        assert!(garment.present_authored(&mut meshes, &globals, true));
        let rows = |mesh: &Mesh, id| -> Vec<[f32; 3]> {
            mesh.attribute(id)
                .and_then(VertexAttributeValues::as_float3)
                .unwrap()
                .to_vec()
        };
        let shown = meshes.get(&drawn).unwrap();
        assert!(shown.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_none());
        assert!(shown.attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT).is_none());
        let positions = rows(shown, Mesh::ATTRIBUTE_POSITION);
        let rest = bind::sidecar_tests::PARTS[1];
        // A and B are pinned by the top band. The third vertex hangs free.
        for i in 0..2 {
            assert!(Vec3::from(positions[i]).distance(rest[i].into()) < 1e-5);
        }
        assert!(Vec3::from(positions[2]).distance(rest[2].into()) > 0.001);
        assert!(positions.iter().flatten().all(|v| v.is_finite()));
        let normals = rows(shown, Mesh::ATTRIBUTE_NORMAL);
        assert_ne!(normals, vec![[0., 0., 1.]; 3]);
        assert!(normals.iter().all(|&n| Vec3::from(n).is_normalized()));
        assert!(matches!(
            shown.attribute(Mesh::ATTRIBUTE_UV_0),
            Some(VertexAttributeValues::Float32x2(rows)) if *rows == uvs
        ));
        // The loaded mesh, which other instances share, is untouched.
        let loaded = meshes.get(&authored).unwrap();
        assert_eq!(rows(loaded, Mesh::ATTRIBUTE_POSITION), rest.to_vec());
        assert!(loaded.attribute(Mesh::ATTRIBUTE_JOINT_INDEX).is_some());
        state.apply(world);
        assert_eq!(world.get::<MeshMaterial3d<Silk>>(part).unwrap().0, material);
        world.get_mut::<Skin>(owner).unwrap().garment = Some(garment);
        detach(world, owner);
        for e in [part, hull] {
            assert_eq!(world.get::<Mesh3d>(e).unwrap().0, authored);
            assert!(world.get::<SkinnedMesh>(e).is_some());
            assert!(world.get::<NoFrustumCulling>(e).is_none());
        }
        assert_eq!(world.get::<SkinnedMesh>(part).unwrap().joints, joints);
        // Nothing was spawned or despawned along the way, beyond the rig.
        assert_eq!(world.entities().count_spawned(), spawned);
        // Another system redraws the part while it is bound. Its mesh stays,
        // and the skinning and culling still come back.
        install(&mut app, false, garment_spec());
        let other = app
            .world_mut()
            .resource_mut::<Assets<Mesh>>()
            .add(Mesh::from(Cuboid::default()));
        app.world_mut()
            .entity_mut(part)
            .insert(Mesh3d(other.clone()));
        detach(app.world_mut(), owner);
        let world = app.world();
        assert_eq!(world.get::<Mesh3d>(part).unwrap().0, other);
        assert!(world.get::<SkinnedMesh>(part).is_some());
        assert!(world.get::<NoFrustumCulling>(part).is_none());
    }

    fn scene() -> (App, Entity, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<Assets<Body>>()
            .init_resource::<Assets<ShaderBuffer>>()
            .init_resource::<Studio>()
            .init_resource::<Wardrobe>()
            .init_resource::<crate::scenery::RimLight>()
            .init_resource::<silk::RenderStyleMode>()
            .init_resource::<silk::LinearMaps>()
            .insert_resource(crate::Valley {
                id: crate::REGION,
                ground: bevy_symbios_ground::HeightMap::new(2, 2, 1.),
                houses: vec![],
            })
            .add_systems(PostUpdate, silk::dress.before(TransformSystems::Propagate))
            .add_systems(
                PostUpdate,
                (attach, sync, pad)
                    .chain()
                    .after(TransformSystems::Propagate),
            );
        crate::fitting::register(&mut app);
        let world = app.world_mut();
        let actor = world.spawn(crate::Player).id();
        let owner = world
            .spawn((
                ChildOf(actor),
                VrmHandle(default()),
                PlayerRig,
                Initialized,
                silk::CustomAvatar,
                Transform::default(),
            ))
            .id();
        let mut source = MToonMaterial {
            base_color: Color::srgb(0.8, 0.6, 0.4),
            ..default()
        };
        source.outline.mode = OutlineWidthMode::WorldCoordinates;
        source.outline.width_factor = 0.00055;
        let h = world.resource_mut::<Assets<MToonMaterial>>().add(source);
        let part = world
            .spawn((
                ChildOf(owner),
                GltfMaterialName("skin".into()),
                Aabb::default(),
                Mesh3d::default(),
                SkinnedMesh::default(),
                MeshMaterial3d(h),
                MeshMorphWeights::Reference(owner),
            ))
            .id();
        app.update();
        let hull = app.world().get::<Children>(part).unwrap()[0];
        (app, owner, part, hull)
    }

    fn binding(owner: Entity, part: Entity) -> bind::Binding {
        bind::Binding {
            cloth: false,
            authored_requested: false,
            authored: vec![],
            part: bind::Part {
                entity: part,
                positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
                neighbors: vec![[1, 2], [2, 0], [0, 1]],
                weights: vec![
                    (0..9)
                        .step_by(2)
                        .map(|r| Vec4::new(r as f32, 0.1, 0.5, 0.5))
                        .collect(),
                    (1..8)
                        .step_by(2)
                        .map(|r| Vec4::new(r as f32, 0.1, 0.5, 0.5))
                        .collect(),
                    vec![],
                ],
            },
            extras: vec![],
            cages: (0..9)
                .map(|_| Cage::new(super::super::region::tests::sample(), owner))
                .collect(),
            table_sha256: String::new(),
            manifest_sha256: String::new(),
        }
    }

    fn body(world: &World, e: Entity) -> &Body {
        let handle = world.get::<MeshMaterial3d<Body>>(e).unwrap();
        world.resource::<Assets<Body>>().get(&handle.0).unwrap()
    }

    #[test]
    fn installed_skin_and_hull_follow_studio_reset_and_rim() {
        let (mut app, owner, part, hull) = scene();
        install_binding(app.world_mut(), owner, binding(owner, part)).unwrap();
        let initial = body(app.world(), part).base.color;
        app.world_mut()
            .resource_mut::<Studio>()
            .profile
            .palette
            .skin = [44, 111, 222];
        let rim = crate::scenery::RimLight {
            fill: Vec3::X,
            key: Vec3::Z,
        };
        app.insert_resource(rim);
        app.update();
        assert_eq!(
            body(app.world(), part).base.color,
            Color::srgb_u8(44, 111, 222).to_linear()
        );
        for e in [part, hull] {
            let mat = &body(app.world(), e).base;
            assert_eq!((mat.rim_fill, mat.rim_key), (rim.fill, rim.key));
            assert!(
                matches!(app.world().get::<MeshMorphWeights>(e),Some(MeshMorphWeights::Reference(root)) if *root==owner)
            );
        }
        app.world_mut().resource_mut::<Studio>().profile = default();
        app.update();
        assert_eq!(body(app.world(), part).base.color, initial);
        assert_eq!(body(app.world(), hull).base.kind, silk::HULL);
    }

    #[test]
    fn plain_materials_take_the_render_style_and_regions_follow_it() {
        let (mut app, owner, part, hull) = scene();
        silk::controls(&mut app);
        app.init_resource::<ButtonInput<KeyCode>>();
        install_binding(app.world_mut(), owner, binding(owner, part)).unwrap();
        app.insert_resource(silk::RenderStyleMode::Zzz);
        app.update();
        let style = silk::RenderStyleMode::Zzz as u32;
        for e in [part, hull] {
            assert_eq!(body(app.world(), e).base.style, style);
        }
        let world = app.world_mut();
        world.init_resource::<Assets<StandardMaterial>>();
        let plain = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        let plain = world.spawn(MeshMaterial3d(plain)).id();
        assert_eq!(silk_material(world, plain).unwrap().style, style);
    }

    #[test]
    fn reinsert_initialized_with_mismatched_sidecar_restores_the_source() {
        let (mut app, owner, part, hull) = scene();
        let dir = std::env::temp_dir().join(format!(
            "elnath-rebind-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("model.vrm");
        std::fs::write(&path, b"changed avatar").unwrap();
        let sidecar = path.with_extension("secondary.json");
        let manifest = serde_json::json!({"version":1,"avatar_sha256":"wrong","table_sha256":"","vertex_sha256":"","index_sha256":"",
            "node":0,"skin":0,"primitive":0,"material":0,"mesh":0,"vertices":3,"bytes":0,
            "regions":(0..9).map(|_|super::super::region::tests::sample()).collect::<Vec<_>>(),
            "contact_pairs":[],"corrective_deltas":[]});
        std::fs::write(&sidecar, manifest.to_string()).unwrap();
        crate::avatar::register(&mut app, Some(&path), None);
        let ids = [part, hull].map(|e| {
            app.world()
                .get::<MeshMaterial3d<Silk>>(e)
                .unwrap()
                .0
                .clone()
        });
        install_binding(app.world_mut(), owner, binding(owner, part)).unwrap();
        app.update();
        assert!(app.world().get::<Skin>(owner).is_some());
        app.world_mut().entity_mut(owner).insert(Initialized);
        app.update();
        assert!(app.world().get::<Skin>(owner).is_none());
        for (e, h) in [part, hull].into_iter().zip(ids) {
            assert_eq!(app.world().get::<MeshMaterial3d<Silk>>(e).unwrap().0, h);
            assert!(app.world().get::<MeshMaterial3d<Body>>(e).is_none());
            assert!(app.world().get::<Padding>(e).is_none());
        }
        std::fs::remove_file(sidecar).unwrap();
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    // CPU mirror of `displacement` in silk.wesl, limited to one region.
    fn displaced(rows: &[Vec4], cages: &[Vec4], id: usize, region: usize) -> Vec3 {
        let row = rows[id * 3];
        rows[row.x as usize..row.y as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|[w, _]| w.x as usize == region)
            .map(|&[w, support]| {
                let k = 1 + 4 * region;
                let pressure = cages[37 + region];
                let [a, b, c, d] = [0, 1, 2, 3].map(|j| cages[k + j].truncate());
                w.y * support.x * pressure.truncate()
                    + w.y
                        * (1. - support.x.abs() * pressure.w)
                        * a.lerp(b, w.z).lerp(c.lerp(d, w.z), w.w)
            })
            .sum()
    }

    fn buffer<'a>(world: &'a World, handle: &Handle<ShaderBuffer>) -> &'a [Vec4] {
        let buffers = world.resource::<Assets<ShaderBuffer>>();
        buffers.get(handle).unwrap().cast_slice().unwrap()
    }

    #[test]
    fn a_warm_skin_update_never_allocates() {
        check_skin_updates(false);
    }

    #[test]
    fn skin_reuses_bound_buffers_bit_for_bit_across_pauses_and_hitches() {
        check_skin_updates(true);
    }

    fn check_skin_updates(hitches: bool) {
        use bevy::ecs::system::SystemState;
        use bevy::mesh::VertexAttributeValues;
        use bevy_vrm1::prelude::*;
        use bind::sidecar_tests::{skin_to, spawn, write};
        use serde_json::json;
        const WARM: usize = 70;
        // Bevy queues one asset event per write and nothing drains them here.
        // Stay under 128 frames so that queue never grows while measured.
        const MEASURED: usize = 50;
        let dir = Scratch::new();
        write(&dir.avatar(), 0, |m| m["cloth"] = json!(true));
        // Twins differ only in whether the scratch survives between frames.
        let run = |reuse: bool| {
            let (mut app, owner, ..) = scene();
            let (joints, parts) = spawn(app.world_mut(), owner);
            let world = app.world_mut();
            // The limb rig samples weights on the regional part.
            skin_to(world, parts[0], joints);
            let handle = world.get::<Mesh3d>(parts[0]).unwrap().0.clone();
            let mut meshes = world.resource_mut::<Assets<Mesh>>();
            let mut mesh = meshes.get_mut(&handle).unwrap();
            mesh.insert_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
            );
            mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1_f32, 0., 0., 0.]; 3]);
            drop(mesh);
            let limbs: [Entity; 12] = std::array::from_fn(|i| {
                let at = Transform::from_xyz(0.1 * i as f32, 1., 0.);
                world
                    .spawn((
                        at,
                        GlobalTransform::from(at),
                        RestGlobalTransform(GlobalTransform::from(at)),
                    ))
                    .id()
            });
            world.entity_mut(owner).insert((
                super::super::Response::default(),
                RestWorldTransform(GlobalTransform::IDENTITY),
                LeftUpperLegBoneEntity(limbs[0]),
                LeftLowerLegBoneEntity(limbs[1]),
                LeftFootBoneEntity(limbs[2]),
                LeftUpperArmBoneEntity(limbs[3]),
                LeftLowerArmBoneEntity(limbs[4]),
                LeftHandBoneEntity(limbs[5]),
                RightUpperLegBoneEntity(limbs[6]),
                RightLowerLegBoneEntity(limbs[7]),
                RightFootBoneEntity(limbs[8]),
                RightUpperArmBoneEntity(limbs[9]),
                RightLowerArmBoneEntity(limbs[10]),
                RightHandBoneEntity(limbs[11]),
            ));
            app.update();
            let binding = bind::regional(app.world(), owner, &dir.avatar()).unwrap();
            install_binding(app.world_mut(), owner, binding).unwrap();
            let world = app.world_mut();
            let mut skin = world.entity_mut(owner).take::<Skin>().unwrap();
            assert!(skin.rig.is_some() && skin.garment.is_some());
            let scratch = |s: &Skin| {
                (
                    s.poses_scratch.as_ptr(),
                    s.poses_scratch.capacity(),
                    s.fractions_scratch.as_ptr(),
                    s.fractions_scratch.capacity(),
                )
            };
            let bound = scratch(&skin);
            let response = super::super::Response::default();
            let mut state = SystemState::<(
                Query<&GlobalTransform>,
                contact::Morphs,
                ResMut<Assets<ShaderBuffer>>,
            )>::new(world);
            let (mut allocs, mut frames) = (0, Vec::new());
            for i in 1..=WARM + MEASURED {
                // Alternate a four-step catch-up with a repeated timestamp.
                let tick = if hitches { i - i % 2 } else { i };
                let t = tick as f32 / 60.;
                for (j, &joint) in joints.iter().enumerate() {
                    let pose = Transform::from_xyz(0.02 * (9. * t).sin(), 1. + 0.03 * t, 0.)
                        .with_rotation(Quat::from_rotation_y(0.2 * t * (j as f32 + 1.)));
                    world.entity_mut(joint).insert(GlobalTransform::from(pose));
                }
                if !reuse {
                    skin.poses_scratch = Vec::new();
                    skin.fractions_scratch = Vec::new();
                }
                let (globals, morphs, mut buffers) = state.get_mut(world).unwrap();
                let mut updated = None;
                let count = crate::heap::allocs(|| {
                    updated = skin.update(
                        f64::from(tick as u32) / 60.,
                        None,
                        &globals,
                        &morphs,
                        0,
                        &response,
                        None,
                        &mut buffers,
                    );
                });
                updated.unwrap();
                if reuse {
                    assert_eq!(scratch(&skin), bound, "scratch changed at frame {i}");
                }
                if i > WARM {
                    if hitches {
                        assert_eq!(skin.fractions_scratch.len(), if i % 2 == 0 { 2 } else { 0 });
                    }
                    allocs += count;
                    let buffer = buffers.get(&skin.offsets).unwrap();
                    frames.push(
                        buffer
                            .cast_slice::<Vec4>()
                            .unwrap()
                            .iter()
                            .map(|v| v.to_array().map(f32::to_bits))
                            .collect::<Vec<_>>(),
                    );
                }
            }
            (allocs, frames)
        };
        let (fresh_allocs, fresh) = run(false);
        let (allocs, reused) = run(true);
        println!(
            "skin update allocations over {MEASURED} frames (hitches={hitches}): {fresh_allocs} -> {allocs}, {} offset rows/frame",
            reused[0].len()
        );
        assert_eq!(allocs, 0);
        assert!(fresh_allocs >= 2 * MEASURED as u64);
        assert_eq!(reused, fresh);
        assert_ne!(reused.first(), reused.last());
    }

    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new() -> Self {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir =
                std::env::temp_dir().join(format!("elnath-parts-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn avatar(&self) -> std::path::PathBuf {
            self.0.join("model.vrm")
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            for extension in ["vrm", "secondary.json", "secondary.bin"] {
                let _ = std::fs::remove_file(self.avatar().with_extension(extension));
            }
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn legacy_and_multi_part_sidecars_share_one_set_of_cages() {
        use bind::sidecar_tests::{PARTS, spawn, write};
        let dir = Scratch::new();
        // Run a sidecar through the reader, the installer and a second of motion.
        let run = |extras: usize| {
            write(&dir.avatar(), extras, |_| {});
            let (mut app, owner, ..) = scene();
            let (joints, parts) = spawn(app.world_mut(), owner);
            app.world_mut()
                .entity_mut(owner)
                .insert(super::super::Response::default());
            app.init_resource::<Time>().add_systems(Update, animate);
            app.update();
            let binding = bind::regional(app.world(), owner, &dir.avatar()).unwrap();
            assert_eq!(binding.extras.len(), extras);
            install_binding(app.world_mut(), owner, binding).unwrap();
            let mut motion = Vec::new();
            for i in 1..=60 {
                let t = i as f32 / 60.;
                for (j, &joint) in joints.iter().enumerate() {
                    let pose = Transform::from_xyz(0.02 * (9. * t).sin(), 1. + 0.03 * t, 0.)
                        .with_rotation(Quat::from_rotation_y(0.2 * t * (j as f32 + 1.)));
                    app.world_mut()
                        .entity_mut(joint)
                        .insert(GlobalTransform::from(pose));
                }
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_secs_f64(1. / 60.));
                app.update();
                let skin = app.world().get::<Skin>(owner).unwrap();
                assert!(skin.healthy);
                motion.push(buffer(app.world(), &skin.offsets).to_vec());
            }
            (app, owner, parts, motion)
        };
        let (legacy, legacy_owner, legacy_parts, legacy_motion) = run(0);
        let (multi, owner, parts, motion) = run(2);
        // The first part solves exactly as it does without extras.
        assert_eq!(motion, legacy_motion);
        let rows = |app: &App, e| {
            let handle = &body(app.world(), e).extension.rows;
            buffer(app.world(), handle).to_vec()
        };
        assert_eq!(rows(&legacy, legacy_parts[0]), rows(&multi, parts[0]));
        // A part and its hull each.
        let installed = |app: &App, owner| app.world().get::<Skin>(owner).unwrap().parts.len();
        assert_eq!(
            (installed(&legacy, legacy_owner), installed(&multi, owner)),
            (2, 6)
        );
        for part in &legacy_parts[1..] {
            assert!(legacy.world().get::<MeshMaterial3d<Silk>>(*part).is_some());
        }
        let offsets = &multi.world().get::<Skin>(owner).unwrap().offsets;
        for part in parts {
            let hull = multi.world().get::<Children>(part).unwrap()[0];
            for e in [part, hull] {
                assert_eq!(&body(multi.world(), e).extension.offsets, offsets);
                assert!(multi.world().get::<Padding>(e).unwrap().reach_m > 0.);
            }
            assert_eq!(rows(&multi, part), rows(&multi, hull));
        }
        // Add active pressure, which also reads the per-vertex support.
        let mut frames = motion;
        let mut pressed = frames.last().unwrap().clone();
        for (r, patch) in pressed[37..].iter_mut().enumerate() {
            *patch = Vec4::new(0.001 * r as f32, -0.002, 0.003, 1.);
        }
        frames.push(pressed);
        let tables = parts.map(|part| rows(&multi, part));
        for region in 0..9 {
            let source = region % 2 * usize::from(region != 8);
            let mut peak = 0_f32;
            for cages in &frames {
                let expected = displaced(&tables[0], cages, source, region);
                assert!(expected.is_finite());
                peak = peak.max(expected.length());
                for (positions, table) in PARTS.iter().zip(&tables) {
                    let i = positions
                        .iter()
                        .position(|p| *p == PARTS[0][source])
                        .unwrap();
                    assert_eq!(displaced(table, cages, i, region), expected);
                }
            }
            assert!(peak > 1e-5, "region {region} never moved");
        }
        let mut multi = multi;
        detach(multi.world_mut(), owner);
        for part in parts {
            assert!(multi.world().get::<MeshMaterial3d<Silk>>(part).is_some());
            assert!(multi.world().get::<MeshMaterial3d<Body>>(part).is_none());
        }
    }

    #[test]
    fn one_bad_extra_part_rejects_the_whole_sidecar() {
        use bind::sidecar_tests::{spawn, write};
        use serde_json::{Value, json};
        let dir = Scratch::new();
        let (mut app, owner, ..) = scene();
        let (_, parts) = spawn(app.world_mut(), owner);
        app.update();
        let load = |app: &App, extras, edit: &dyn Fn(&mut Value)| {
            write(&dir.avatar(), extras, edit);
            bind::regional(app.world(), owner, &dir.avatar())
        };
        assert!(load(&app, 2, &|_| {}).is_some());
        // An explicit empty list is the same as leaving it out.
        assert!(load(&app, 0, &|m| m["extra_parts"] = json!([])).is_some());
        for (key, value) in [
            ("vertex_sha256", json!("0")),
            ("index_sha256", json!("0")),
            ("node", json!(5)),
            ("node", json!(99)),
            ("mesh", json!(0)),
            ("primitive", json!(0)),
            ("primitive", json!(2)),
            ("skin", json!(1)),
            ("material", json!(0)),
            ("vertices", json!(0)),
            ("vertices", json!(2)),
            ("vertices", json!(usize::MAX)),
            ("regions", json!([])),
        ] {
            let edit = |m: &mut Value| m["extra_parts"][1][key] = value.clone();
            assert!(load(&app, 2, &edit).is_none(), "{key}={value}");
        }
        // A listed primitive needs its rows, and rows need a listed primitive.
        assert!(load(&app, 2, &|m| m["extra_parts"] = json!([])).is_none());
        // An extra that Silk can't draw leaves the skin untouched too.
        let binding = load(&app, 2, &|_| {}).unwrap();
        app.world_mut()
            .entity_mut(parts[2])
            .remove::<MeshMaterial3d<Silk>>();
        assert!(install_binding(app.world_mut(), owner, binding).is_none());
        assert!(app.world().get::<Skin>(owner).is_none());
        for part in &parts[..2] {
            assert!(app.world().get::<MeshMaterial3d<Silk>>(*part).is_some());
        }
    }

    #[test]
    fn non_qa_binding_rejects_isolated_vertices_and_coincident_opposite_peaks() {
        let (mut app, owner, part, _) = scene();
        let mut table = binding(owner, part);
        table.part.neighbors[0] = [0, 0];
        assert!(install_binding(app.world_mut(), owner, table).is_none());
        let mut table = binding(owner, part);
        let right = table.part.weights[1].remove(0);
        table.part.weights[0].push(right);
        assert!(install_binding(app.world_mut(), owner, table).is_none());
        assert!(app.world().get::<Skin>(owner).is_none());
        assert!(app.world().get::<MeshMaterial3d<Silk>>(part).is_some());
    }

    #[test]
    fn overlapping_masks_exclude_opposite_pressure_on_cpu_and_gpu() {
        let (mut app, owner, part, _) = scene();
        let mut table = binding(owner, part);
        // Both vertices are well inside the 60 mm pressure support.
        table.part.positions[1] = Vec3::X * 0.01;
        table.part.weights[0].push(Vec4::new(1., 0.05, 0.5, 0.5));
        table.part.weights[1].push(Vec4::new(0., 0.05, 0.5, 0.5));
        let world = app.world_mut();
        world.init_resource::<Metrics>();
        world.init_resource::<Assets<Observed>>();
        install_binding(world, owner, table).unwrap();
        let skin = world.get::<Skin>(owner).unwrap();
        let h = world.get::<MeshMaterial3d<Observed>>(part).unwrap();
        let mat = world.resource::<Assets<Observed>>().get(&h.0).unwrap();
        let rows = world
            .resource::<Assets<ShaderBuffer>>()
            .get(&mat.base.extension.rows)
            .unwrap()
            .cast_slice::<Vec4>()
            .unwrap();
        for (side, probes) in skin.probes.iter().take(2).enumerate() {
            let i = side * 3;
            let gpu = &rows[rows[i].x as usize..rows[i].y as usize];
            assert_eq!(gpu.len(), 2 * probes.len());
            for (entry, &(w, k)) in gpu.as_chunks::<2>().0.iter().zip(probes) {
                assert_eq!(*entry, [w, Vec4::X * k]);
                assert!(w.x == 8. || w.x as usize % 2 == side);
            }
        }
    }

    #[test]
    fn shared_peak_sets_every_probe_bit() {
        let (mut app, owner, part, _) = scene();
        let world = app.world_mut();
        world.init_resource::<Metrics>();
        world.init_resource::<Assets<Observed>>();
        install_binding(world, owner, binding(owner, part)).unwrap();
        let h = world.get::<MeshMaterial3d<Observed>>(part).unwrap();
        let mat = world.resource::<Assets<Observed>>().get(&h.0).unwrap();
        let rows = world
            .resource::<Assets<ShaderBuffer>>()
            .get(&mat.base.extension.rows)
            .unwrap()
            .cast_slice::<Vec4>()
            .unwrap();
        assert_eq!(rows[1].w as u32, 0x155);
        assert_eq!(rows[4].w as u32, 0xaa);
        assert_eq!(world.get::<Skin>(owner).unwrap().probes.len(), 9);
    }

    #[test]
    fn padding_is_applied_to_existing_static_bounds_and_tracks_scale_once() {
        let (mut app, owner, part, hull) = scene();
        app.world_mut().entity_mut(hull).insert(Aabb::default());
        app.world_mut()
            .entity_mut(owner)
            .insert(super::super::Response::default());
        app.init_resource::<Time>().add_systems(Update, animate);
        app.update();
        let mut table = binding(owner, part);
        let mut spec = serde_json::to_value(&table.cages[3].spec).unwrap();
        spec["travel_mm"][1] = serde_json::json!(50.);
        table.cages[3].spec = serde_json::from_value(spec).unwrap();
        install_binding(app.world_mut(), owner, table).unwrap();
        for (scale, reach) in [(1.2, 0.06), (0.8, 0.04), (0.9, 0.045), (1., 0.05)] {
            app.world_mut()
                .entity_mut(owner)
                .insert(GlobalTransform::from_scale(Vec3::splat(scale)));
            for e in [part, hull] {
                app.world_mut()
                    .entity_mut(e)
                    .insert(GlobalTransform::from_scale(Vec3::splat(scale)));
            }
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f64(1. / 60.));
            app.update();
            app.update();
            for (e, extra) in [(part, 0.), (hull, 0.022)] {
                assert!(
                    (app.world().get::<Aabb>(e).unwrap().half_extents.x * scale - reach - extra)
                        .abs()
                        < 1e-6
                );
            }
        }
        detach(app.world_mut(), owner);
        assert_eq!(app.world().get::<Aabb>(part).unwrap().half_extents.x, 0.);
    }

    #[test]
    fn a_solver_failure_neither_scales_the_chest_nor_skips_a_breath() {
        use bevy_vrm1::prelude::{ChestBoneEntity, RestGlobalTransform, RestTransform};
        let (mut app, owner, part, _) = scene();
        app.init_resource::<Time>().add_systems(Update, animate);
        super::super::register_breathing(&mut app);
        let chest = app
            .world_mut()
            .spawn((
                RestTransform(Transform::default()),
                RestGlobalTransform::default(),
                Transform::default(),
            ))
            .id();
        app.world_mut().entity_mut(owner).insert((
            silk::Aster,
            ChestBoneEntity(chest),
            super::super::Response::default(),
        ));
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(1));
        install_binding(app.world_mut(), owner, binding(owner, part)).unwrap();
        app.update();
        assert!(app.world().get::<Skin>(owner).unwrap().healthy);
        let solved = *app.world().get::<Transform>(chest).unwrap();
        assert_eq!(solved.scale, Vec3::ONE);
        assert_ne!(solved.rotation, Quat::IDENTITY);
        app.world_mut()
            .entity_mut(owner)
            .insert(GlobalTransform::from_scale(Vec3::ZERO));
        // The clock stands still, so the breath must too.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::ZERO);
        app.update();
        assert!(!app.world().get::<Skin>(owner).unwrap().healthy);
        assert_eq!(*app.world().get::<Transform>(chest).unwrap(), solved);
    }

    #[test]
    fn scene_inspection_counts_skins_and_garment_layers() {
        let read = |app: &App| crate::introspect::cloth_block(app.world()).unwrap();
        let (mut app, owner, part, _) = scene();
        assert_eq!(read(&app)["skins"], 0);

        // A new skin is unhealthy until its first solve. Without a garment
        // layer it has no solver counters.
        install_binding(app.world_mut(), owner, binding(owner, part)).unwrap();
        let bare = read(&app);
        assert_eq!(
            (&bare["skins"], &bare["healthy_skins"]),
            (&1.into(), &0.into())
        );
        assert_eq!(bare["garments"], serde_json::json!([]));

        let mut garment = cloth::Cloth::install(app.world_mut(), owner);
        garment.stats.body_hits = 7;
        let mut skin = app.world_mut().get_mut::<Skin>(owner).unwrap();
        skin.garment = Some(garment);
        skin.healthy = true;
        let dressed = read(&app);
        assert_eq!(
            (&dressed["skins"], &dressed["healthy_skins"]),
            (&1.into(), &1.into())
        );
        assert_eq!(dressed["garments"].as_array().unwrap().len(), 1);
        assert_eq!(dressed["garments"][0]["body_hits"], 7);

        detach(app.world_mut(), owner);
        assert_eq!(read(&app)["skins"], 0);
    }

    #[test]
    fn cloth_panels_follow_studio_rim_reset_and_pose_visibility() {
        let (mut app, owner, _, _) = scene();
        let mut garment = cloth::Cloth::install(app.world_mut(), owner);
        let group = garment.entity.unwrap();
        let panels = app
            .world()
            .get::<Children>(group)
            .unwrap()
            .iter()
            .collect::<Vec<_>>();
        assert_eq!(panels.len(), 4);
        let mat = |w: &World, e| {
            let handle = w.get::<MeshMaterial3d<Silk>>(e).unwrap();
            w.resource::<Assets<Silk>>().get(&handle.0).unwrap().clone()
        };
        let default_color = mat(app.world(), panels[0]).color;
        let profile = &mut app.world_mut().resource_mut::<Studio>().profile;
        profile.palette.primary = [32, 44, 55];
        profile.palette.secondary = [91, 82, 73];
        profile.layers.scarf = false;
        app.insert_resource(crate::scenery::RimLight {
            key: Vec3::X,
            fill: Vec3::Z,
        });
        app.update();
        for (i, &e) in panels.iter().enumerate() {
            let material = mat(app.world(), e);
            let expected = if i == 0 || i == 3 {
                Color::srgb_u8(32, 44, 55)
            } else {
                Color::srgb_u8(91, 82, 73)
            };
            assert_eq!(material.color, expected.to_linear());
            assert_eq!((material.rim_key, material.rim_fill), (Vec3::X, Vec3::Z));
            assert_eq!(
                app.world().get::<Visibility>(e) == Some(&Visibility::Hidden),
                i == 1
            );
        }
        let present = |world: &mut World, cloth: &cloth::Cloth, pose: Option<&GlobalTransform>| {
            world.resource_scope(|world, mut meshes: Mut<Assets<Mesh>>| {
                let mut gate = world.get_mut::<Visibility>(group).unwrap();
                cloth.present(&mut meshes, pose, &mut gate)
            })
        };
        let anchors = [clock::Anchor::default(); 21];
        let visible = |app: &App| *app.world().get::<Visibility>(group).unwrap();
        assert_eq!(visible(&app), Visibility::Hidden);
        garment.reseed(&anchors);
        assert!(present(
            app.world_mut(),
            &garment,
            Some(&GlobalTransform::IDENTITY)
        ));
        assert_eq!(visible(&app), Visibility::Inherited);
        assert!(!present(app.world_mut(), &garment, None));
        assert_eq!(visible(&app), Visibility::Hidden);
        garment.reset();
        assert!(!present(
            app.world_mut(),
            &garment,
            Some(&GlobalTransform::IDENTITY)
        ));
        assert_eq!(visible(&app), Visibility::Hidden);
        garment.reseed(&anchors);
        assert!(present(
            app.world_mut(),
            &garment,
            Some(&GlobalTransform::IDENTITY)
        ));
        assert_eq!(visible(&app), Visibility::Inherited);
        assert_eq!(
            app.world().get::<Visibility>(panels[1]),
            Some(&Visibility::Hidden)
        );
        app.world_mut().resource_mut::<Studio>().profile = default();
        app.update();
        assert_eq!(mat(app.world(), panels[0]).color, default_color);
        assert_eq!(
            app.world().get::<Visibility>(panels[1]),
            Some(&Visibility::Inherited)
        );
    }

    #[test]
    fn saved_palette_survives_standard_conversion_and_rebinding() {
        let (mut app, owner, part, _) = scene();
        app.init_resource::<Assets<StandardMaterial>>();
        app.world_mut()
            .resource_mut::<Studio>()
            .profile
            .palette
            .skin = [41, 72, 178];
        app.update();
        let h = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        app.world_mut()
            .entity_mut(part)
            .remove::<MeshMaterial3d<Silk>>()
            .insert(MeshMaterial3d(h));
        for _ in 0..2 {
            install_binding(app.world_mut(), owner, binding(owner, part)).unwrap();
            app.update();
            assert_eq!(
                body(app.world(), part).base.color,
                Color::srgb_u8(41, 72, 178).to_linear()
            );
            detach(app.world_mut(), owner);
        }
    }

    #[test]
    fn unsupported_standard_channels_are_preserved() {
        let mut world = World::new();
        world.init_resource::<Assets<StandardMaterial>>();
        for mat in [
            StandardMaterial {
                emissive: LinearRgba::WHITE,
                ..default()
            },
            StandardMaterial {
                uv_transform: bevy::math::Affine2::from_translation(Vec2::X),
                ..default()
            },
            StandardMaterial {
                base_color_texture: Some(default()),
                base_color_channel: bevy::mesh::UvChannel::Uv1,
                ..default()
            },
        ] {
            let handle = world.resource_mut::<Assets<StandardMaterial>>().add(mat);
            let e = world.spawn(MeshMaterial3d(handle.clone())).id();
            assert!(silk_material(&world, e).is_none());
            assert_eq!(
                world.get::<MeshMaterial3d<StandardMaterial>>(e).unwrap().0,
                handle
            );
        }
    }

    #[test]
    fn transparent_layers_keep_material_and_morph_binding() {
        let mut world = World::new();
        world.init_resource::<Assets<StandardMaterial>>();
        let face = world.spawn_empty().id();
        for mode in [AlphaMode::Blend, AlphaMode::Mask(0.5)] {
            let handle = world
                .resource_mut::<Assets<StandardMaterial>>()
                .add(StandardMaterial {
                    alpha_mode: mode,
                    ..default()
                });
            let e = world
                .spawn((
                    MeshMaterial3d(handle.clone()),
                    MeshMorphWeights::Reference(face),
                ))
                .id();
            assert!(silk_material(&world, e).is_none());
            assert_eq!(
                world.get::<MeshMaterial3d<StandardMaterial>>(e).unwrap().0,
                handle
            );
            assert!(
                matches!(world.get::<MeshMorphWeights>(e),Some(MeshMorphWeights::Reference(f)) if *f==face)
            );
        }
    }
}
