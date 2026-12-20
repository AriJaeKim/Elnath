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
    cages: Vec<Cage>,
    clock: clock::Clock,
    offsets: Handle<ShaderBuffer>,
    frozen: Option<Vec<Transform>>,
    probes: Vec<Vec<Vec4>>,
}

#[derive(Component)]
struct Padding(f32);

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
    if !path.with_extension("secondary.json").exists() {
        return;
    }
    if app.world().contains_resource::<Run>() {
        app.add_plugins(MaterialPlugin::<Observed>::default())
            .init_resource::<Metrics>();
    }
    app.add_plugins(MaterialPlugin::<Body>::default())
        .add_systems(
            PostUpdate,
            (attach, animate)
                .chain()
                .after(VrmSystemSets::PropagateAfterExpressions),
        )
        .add_systems(
            PostUpdate,
            pad.after(VisibilitySystems::CalculateBounds)
                .before(VisibilitySystems::CheckVisibility),
        );
}

fn pad(mut meshes: Query<(&mut Aabb, &Padding), Changed<Aabb>>) {
    for (mut bounds, margin) in &mut meshes {
        bounds.bypass_change_detection().half_extents += bevy::math::Vec3A::splat(margin.0);
    }
}

fn attach(mut commands: Commands, players: Query<Entity, (With<PlayerRig>, Added<Initialized>)>) {
    for owner in &players {
        commands.queue(move |world: &mut World| {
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
            if w.y > best[r].0 {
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
        for (r, (_, i)) in best.into_iter().enumerate() {
            if rows[3 * i + 1].w != 0. || binding.neighbors[i] == [i, i] {
                return None;
            }
            rows[3 * i + 1].w = (r + 1) as f32;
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
    for (e, base) in parts {
        let body = Body {
            base,
            extension: regional.clone(),
        };
        world
            .entity_mut(e)
            .remove::<(MeshMaterial3d<Silk>, MeshMaterial3d<StandardMaterial>)>()
            .insert(Padding(0.055));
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
            world
                .entity_mut(e)
                .insert((MeshMaterial3d(handle), Readback::buffer(output)))
                .observe(readback);
        } else {
            let handle = world.resource_mut::<Assets<Body>>().add(body);
            world.entity_mut(e).insert(MeshMaterial3d(handle));
        }
    }
    world.entity_mut(owner).insert(Skin {
        cages: binding.cages,
        clock: default(),
        offsets,
        frozen: None,
        probes,
    });
    Some(())
}

fn animate(
    time: Res<Time>,
    snapshot: Option<Res<Snapshot>>,
    journal: Option<Res<RegionJournal>>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
    mut skins: Query<(&mut Skin, &super::Response)>,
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
        if result.is_none() {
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
        let controlled = metrics.is_some() && !(240..1140).contains(&frame);
        if controlled {
            poses.clone_from(self.frozen.get_or_insert_with(|| poses.clone()));
            if frame < 240 {
                for pose in &mut poses {
                    pose.translation.y += pulse(frame);
                }
            }
        } else {
            self.frozen = None;
        }
        if metrics.is_some() && matches!(frame, 180 | 240) {
            self.clock = default();
        }
        let breath = if controlled {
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
