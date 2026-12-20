//! Regional bindings are per instance. Only the cage offsets change each frame.
use super::{bind, clock, region::Cage};
use crate::{
    RegionJournal,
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
        silk::SHADER.into()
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

#[derive(Component)]
pub(crate) struct Skin {
    pub(super) healthy: bool,
    parts: Vec<Entity>,
    cages: Vec<Cage>,
    clock: clock::Clock,
    offsets: Handle<ShaderBuffer>,
    frozen: Option<Vec<Transform>>,
    probes: Vec<Vec<Vec4>>,
}

#[derive(Component)]
struct Padding {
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
    mapped: [usize; 9],
    names: [&'static str; 9],
    peak_volume_error: f32,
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

#[derive(serde::Serialize)]
struct Trace {
    reset: Option<&'static str>,
    anchors: Vec<[f32; 3]>,
    rotations: Vec<[f32; 4]>,
    velocity: Vec<[f32; 3]>,
    acceleration: Vec<[f32; 3]>,
    volume_error: Vec<f32>,
    cage_mm: Vec<[f32; 3]>,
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
                .after(VrmSystemSets::PropagateAfterExpressions),
        )
        .add_systems(
            PostUpdate,
            pad.after(animate)
                .after(VisibilitySystems::CalculateBounds)
                .before(VisibilitySystems::CheckVisibility),
        );
}

type BoundsChanged = Or<(Changed<Aabb>, Added<Padding>, Changed<Padding>)>;

fn pad(mut meshes: Query<(&mut Aabb, &mut Padding), BoundsChanged>) {
    for (mut bounds, mut margin) in &mut meshes {
        let extents = &mut bounds.bypass_change_detection().half_extents;
        let original = margin
            .applied
            .filter(|(_, old)| *old == *extents)
            .map_or(*extents, |(base, _)| base);
        *extents = original + bevy::math::Vec3A::splat(margin.reach_m + margin.hull_m);
        margin.bypass_change_detection().applied = Some((original, *extents));
    }
}

fn detach(world: &mut World, owner: Entity) {
    let Ok(mut rig) = world.get_entity_mut(owner) else {
        return;
    };
    let Some(skin) = rig.take::<Skin>() else {
        return;
    };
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
        color: source.base_color.to_linear(),
        shade: LinearRgba::rgb(0.54, 0.48, 0.75),
        paint: source.base_color_texture.clone(),
        rim_key: rim.key,
        rim_fill: rim.fill,
        ..default()
    })
}

fn install(world: &mut World, owner: Entity) -> Option<()> {
    let path = world.resource::<Wardrobe>().player_path()?;
    let binding = bind::regional(world, owner, path)?;
    install_binding(world, owner, binding)
}

fn install_binding(world: &mut World, owner: Entity, binding: bind::Binding) -> Option<()> {
    let part = binding.part;
    let mut parts = vec![(part, silk_material(world, part)?)];
    if let Some(children) = world.get::<Children>(part) {
        for child in children.iter() {
            if let Some(mat) = silk_material(world, child).filter(|m| m.kind == silk::HULL) {
                parts.push((child, mat));
            }
        }
    }
    let mut mapped = [0; 9];
    let mut best = [(0., 0); 9];
    let mut rows = vec![Vec4::ZERO; binding.positions.len() * 3];
    for (i, row) in binding.weights.iter().enumerate() {
        let [j, k] = binding.neighbors[i];
        let p = binding.positions[i];
        let start = rows.len();
        rows.extend_from_slice(row);
        rows[3 * i] = Vec4::new(start as f32, rows.len() as f32, j as f32, k as f32);
        rows[3 * i + 1] = (binding.positions[j] - p).extend(0.);
        rows[3 * i + 2] = (binding.positions[k] - p).extend(0.);
        for w in row {
            let r = w.x as usize;
            mapped[r] += 1;
            if w.y > best[r].0 && [j, k] != [i, i] {
                best[r] = (w.y, i);
            }
        }
    }
    if mapped.contains(&0) {
        return None;
    }
    let mut probes = Vec::new();
    let qa = world.contains_resource::<Metrics>();
    if qa {
        for (r, (weight, i)) in best.into_iter().enumerate() {
            if weight == 0. {
                return None;
            }
            // Bit set per region. Several valid masks may peak at one vertex.
            rows[3 * i + 1].w += (1u32 << r) as f32;
            probes.push(binding.weights[i].clone());
        }
        let mut m = world.resource_mut::<Metrics>();
        m.names = bind::NAMES;
        m.mapped = mapped;
        m.table_sha256 = binding.table_sha256;
    }
    let mut buffers = world.resource_mut::<Assets<ShaderBuffer>>();
    let rows = buffers.add(ShaderBuffer::from(rows));
    let offsets = buffers.add(ShaderBuffer::from(vec![Vec4::ZERO; 37]));
    let regional = Regional {
        rows,
        offsets: offsets.clone(),
    };
    let mut installed = Vec::new();
    for (e, base) in parts {
        installed.push(e);
        let standard = world
            .get::<MeshMaterial3d<StandardMaterial>>(e)
            .map(|h| h.0.clone());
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
        let body = Body {
            base,
            extension: regional.clone(),
        };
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
        if qa && e == part {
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
    world.entity_mut(owner).insert(Skin {
        parts: installed,
        healthy: false,
        cages: binding.cages,
        clock: default(),
        offsets,
        frozen: None,
        probes,
    });
    Some(())
}

#[allow(clippy::too_many_arguments)]
fn animate(
    time: Res<Time>,
    snapshot: Option<Res<Snapshot>>,
    journal: Option<Res<RegionJournal>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut skins: Query<(&mut Skin, &super::Response)>,
    mut margins: Query<&mut Padding>,
    globals: Query<&GlobalTransform>,
    mut metrics: Option<ResMut<Metrics>>,
) {
    for (mut skin, response) in &mut skins {
        let frame = journal.as_ref().map_or(0, |j| j.sim().tick());
        let result = skin.update(
            time.elapsed_secs_f64(),
            snapshot.as_ref().map(|s| s.tick),
            &globals,
            frame,
            response,
            metrics.as_deref_mut(),
            &mut buffers,
        );
        skin.healthy = result.is_some();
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

impl Skin {
    #[allow(clippy::too_many_arguments)]
    fn update(
        &mut self,
        now: f64,
        packet: Option<u64>,
        globals: &Query<&GlobalTransform>,
        frame: u64,
        response: &super::Response,
        metrics: Option<&mut Metrics>,
        buffers: &mut Assets<ShaderBuffer>,
    ) -> Option<()> {
        let mut poses = self
            .cages
            .iter()
            .map(|c| clock::basis(*globals.get(c.entity).ok()?))
            .collect::<Option<Vec<_>>>()?;
        let controlled =
            metrics.is_some() && (!(240..1140).contains(&frame) || (780..1020).contains(&frame));
        if controlled {
            poses.clone_from(self.frozen.get_or_insert_with(|| poses.clone()));
            if frame < 240 {
                for pose in &mut poses {
                    pose.translation.y += pulse(frame);
                }
            } else if (780..900).contains(&frame) {
                for pose in &mut poses {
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
            (response.chest_scale(now as f32 * 1.65).z - 1.) * 0.12
        };
        let batch = self.clock.advance_with(now, packet, poses, |anchors| {
            for (i, (c, a)) in self.cages.iter_mut().zip(anchors).enumerate() {
                c.step(a, if i < 2 { breath } else { 0. });
            }
        })?;
        if batch.reset.is_some() {
            for c in &mut self.cages {
                c.reset();
            }
        }
        let mut buffer = buffers.get_mut(&self.offsets)?;
        let data = buffer.cast_slice_mut::<Vec4>()?;
        data[0].x = frame as f32;
        for (i, c) in self.cages.iter().enumerate() {
            if c.invalid {
                return None;
            }
            for j in 0..4 {
                data[1 + i * 4 + j] = c.u[4 + j].extend(0.);
            }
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
    fn record(&mut self, frame: u64, skin: &Skin, reset: Option<&'static str>) {
        let mut cage_mm = Vec::new();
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
                for w in row {
                    let c = &skin.cages[w.x as usize];
                    let [u, v] = [f64::from(w.z), f64::from(w.w)];
                    for (j, f) in [(1. - u) * (1. - v), u * (1. - v), (1. - u) * v, u * v]
                        .into_iter()
                        .enumerate()
                    {
                        delta += c.u[4 + j].as_dvec3() * (f * f64::from(w.y));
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
        let d = Vec3::new(p[0], p[1], p[2]) - Vec3::new(p[6], p[7], p[8]);
        let forward = Quat::from_array(m.traces[&frame].rotations[i]) * Vec3::Z;
        let distance = forward.dot(d) * 1000.;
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
            part,
            cages: (0..9)
                .map(|_| Cage::new(super::super::region::tests::sample(), owner))
                .collect(),
            positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y],
            neighbors: vec![[1, 2], [2, 0], [0, 1]],
            weights: vec![
                (0..9).map(|r| Vec4::new(r as f32, 0.1, 0.5, 0.5)).collect(),
                vec![],
                vec![],
            ],
            table_sha256: String::new(),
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
        assert_eq!(rows[1].w as u32, 0x1ff);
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
        for (scale, reach) in [(1.2, 0.06), (1., 0.05)] {
            app.world_mut()
                .entity_mut(owner)
                .insert(GlobalTransform::from_scale(Vec3::splat(scale)));
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f64(1. / 60.));
            app.update();
            app.update();
            for (e, extra) in [(part, 0.), (hull, 0.022)] {
                assert!(
                    (app.world().get::<Aabb>(e).unwrap().half_extents.x - reach - extra).abs()
                        < 1e-6
                );
            }
        }
        detach(app.world_mut(), owner);
        assert_eq!(app.world().get::<Aabb>(part).unwrap().half_extents.x, 0.);
    }

    #[test]
    fn unhealthy_solver_returns_breathing_to_the_legacy_chest() {
        use bevy_vrm1::prelude::{ChestBoneEntity, RestTransform};
        let (mut app, owner, part, _) = scene();
        app.init_resource::<Time>()
            .add_systems(Update, (animate, super::super::breathe).chain());
        let chest = app
            .world_mut()
            .spawn((RestTransform(Transform::default()), Transform::default()))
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
        assert_eq!(
            app.world().get::<Transform>(chest).unwrap().scale,
            Vec3::ONE
        );
        app.world_mut()
            .entity_mut(owner)
            .insert(GlobalTransform::from_scale(Vec3::ZERO));
        app.update();
        assert!(!app.world().get::<Skin>(owner).unwrap().healthy);
        assert_ne!(
            app.world().get::<Transform>(chest).unwrap().scale,
            Vec3::ONE
        );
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
