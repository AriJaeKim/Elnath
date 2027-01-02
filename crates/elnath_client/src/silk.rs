//! Only the bundled rig guarantees rigid joints, longitudinal UVs and the RG sweep map.
use bevy::{
    camera::visibility::DynamicSkinnedMeshBounds,
    gltf::{GltfMaterialName, GltfMeshName},
    light::NotShadowCaster,
    mesh::{
        MeshVertexAttribute, MeshVertexBufferLayoutRef, VertexAttributeValues,
        morph::MeshMorphWeights, skinning::SkinnedMesh,
    },
    pbr::{MaterialPipeline, MaterialPipelineKey, MeshPipelineKey},
    prelude::*,
    render::{
        render_resource::{
            AsBindGroup, Face, RenderPipelineDescriptor, SpecializedMeshPipelineError, VertexFormat,
        },
        storage::ShaderBuffer,
    },
    shader::ShaderRef,
};
use bevy_vrm1::prelude::{
    EffectiveExpressionWeights, MToonMaterial, OutlineWidthMode, VrmSystemSets,
};
use elnath_core::AnimePalette;

use crate::{
    avatar::{ShippedId, SrgbFaceShift},
    secondary::soft_tissue,
    shaders::{self, SILK},
};

pub fn register(app: &mut App) {
    shaders::insert(app, &SILK);
    // A material without soft tissue points here. Nothing reads or writes it, but
    // a missing buffer would keep that material from ever being drawn.
    if let Some(mut buffers) = app.world_mut().get_resource_mut::<Assets<ShaderBuffer>>()
        && let Err(err) = buffers.insert(AssetId::default(), soft_tissue::still())
    {
        error!("failed to insert default soft-tissue buffer: {err}");
    }
    app.init_resource::<LinearMaps>()
        .add_plugins(MaterialPlugin::<Silk>::default())
        // SpawnScene runs after Update. Replace the imported material before
        // first extraction, as the VRM outline pass caches entity IDs.
        .add_systems(PostUpdate, dress.before(TransformSystems::Propagate))
        .add_systems(
            PostUpdate,
            (
                forget_linear_maps.before(dress),
                resolve_pending_sweeps
                    .after(dress)
                    .run_if(any_with_component::<PendingLinearSweep>),
            ),
        )
        .add_systems(
            PostUpdate,
            paint_expression
                .after(VrmSystemSets::Expressions)
                .after(dress),
        )
        .add_systems(
            PostUpdate,
            soak.after(dress)
                .run_if(resource_exists::<crate::scenery::Shade>),
        );
}

/// Character shading for this client only. It never reaches a save or a journal.
/// Discriminants match the style constants in silk.wesl.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u32)]
pub enum RenderStyleMode {
    /// Semi-PBR skin and fabric with cel-shaded hair.
    #[default]
    Hybrid = 0,
    /// Semi-PBR on every surface except painted eyes and facial details.
    Endfield = 1,
    /// Stepped cel shading with ink outlines.
    Zzz = 2,
}

impl RenderStyleMode {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "hybrid" => Some(Self::Hybrid),
            "endfield" => Some(Self::Endfield),
            "zzz" => Some(Self::Zzz),
            _ => None,
        }
    }

    /// The command line value, also used in QA reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Endfield => "endfield",
            Self::Zzz => "zzz",
        }
    }

    pub(crate) fn label(self, speech: &crate::dialogue::Speech) -> String {
        speech.label(match self {
            Self::Hybrid => "style-hybrid",
            Self::Endfield => "style-endfield",
            Self::Zzz => "style-zzz",
        })
    }

    fn next(self) -> Self {
        match self {
            Self::Hybrid => Self::Endfield,
            Self::Endfield => Self::Zzz,
            Self::Zzz => Self::Hybrid,
        }
    }

    pub fn outlines(self) -> bool {
        self == Self::Zzz
    }

    // Inherit when shown, so a hull still follows its wardrobe layer.
    fn hull_visibility(self) -> Visibility {
        if self.outlines() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        }
    }
}

/// An outline mesh. It stays spawned in every style and is hidden outside ZZZ.
#[derive(Component)]
pub struct InkHull;

#[derive(Component)]
pub(crate) struct StyleLabel;

/// Keep a mode chosen on the command line. F8 cycles it in solo and online play.
pub fn controls(app: &mut App) {
    app.init_resource::<crate::dialogue::Speech>()
        .init_resource::<RenderStyleMode>()
        .add_systems(PreUpdate, cycle.after(bevy::input::InputSystems))
        .add_systems(
            Update,
            restyle.run_if(resource_exists_and_changed::<RenderStyleMode>),
        );
}

fn cycle(
    speech: Res<crate::dialogue::Speech>,
    keys: Res<ButtonInput<KeyCode>>,
    mut mode: ResMut<RenderStyleMode>,
    mut labels: Query<&mut Text, With<StyleLabel>>,
) {
    if keys.just_pressed(KeyCode::F8) {
        *mode = mode.next();
    }
    if mode.is_changed() || speech.is_changed() {
        for mut label in &mut labels {
            label.0 = mode.label(&speech);
        }
    }
}

// Rigs and cloth that arrive later take the current mode when they are built.
fn restyle(
    mode: Res<RenderStyleMode>,
    materials: Option<ResMut<Assets<Silk>>>,
    mut hulls: Query<&mut Visibility, With<InkHull>>,
) {
    if let Some(mut materials) = materials {
        for (_, material) in materials.iter_mut() {
            material.style = *mode as u32;
        }
    }
    for mut visibility in &mut hulls {
        *visibility = mode.hull_visibility();
    }
}

/// Rain on hair, leather and metal. Parts dressed this frame are caught too, and
/// nothing is uploaded again while the weather holds.
fn soak(shade: Res<crate::scenery::Shade>, mut materials: ResMut<Assets<Silk>>) {
    // A newly dressed avatar also needs the current rain on a settled frame.
    if !shade.is_changed() && !materials.is_changed() {
        return;
    }
    let stale: Vec<_> = materials
        .iter()
        .filter(|(_, m)| matches!(m.kind, HAIR | LEATHER | METAL | JEWEL) && m.wet != shade.wet)
        .map(|(id, _)| id)
        .collect();
    for id in stale {
        if let Some(mut material) = materials.get_mut(id) {
            material.wet = shade.wet;
        }
    }
}

#[derive(Component)]
pub struct Aster;

/// Yura and local player overrides. Overlays keep their own MToon material pass.
#[derive(Component)]
pub struct CustomAvatar;

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone, Default, PartialEq)]
#[bind_group_data(bool)]
pub struct Silk {
    #[uniform(0)]
    pub color: LinearRgba,
    #[uniform(0)]
    pub shade: LinearRgba,
    #[uniform(0)]
    pub highlight: LinearRgba,
    #[uniform(0)]
    pub rim_fill: Vec3,
    /// Opt-in derivative-smoothed surface crease strength (`0.0` = disabled).
    /// Sits in the 4-byte std140 tail padding after `rim_fill` (offset 60).
    #[uniform(0)]
    pub crease_strength: f32,
    #[uniform(0)]
    pub rim_key: Vec3,
    /// Normal-gradient fold threshold for surface crease lines (offset 76).
    /// Sits in the 4-byte std140 tail padding after `rim_key`.
    #[uniform(0)]
    pub crease_threshold: f32,
    #[uniform(0)]
    pub torso: Vec4,
    #[uniform(0)]
    pub limbs: Vec2,
    #[uniform(0)]
    pub kind: u32,
    #[uniform(0)]
    pub custom: u32, // 0 = Aster, 1 = imported, CUSTOM_YURA = imported with bundled Yura UVs
    /// Bit flags for the optional `sweep` texture (`SWEEP_PRESENT`,
    /// `SWEEP_FACE_AUX_BA`). Packed in the existing 4-byte slot so `Silk`
    /// stays strictly `192 B`.
    #[uniform(0)]
    pub has_sweep: u32,
    #[uniform(0)]
    pub outline_width_m: f32,
    #[uniform(0)]
    pub style: u32,
    /// `Shade::wet` on hair, leather and metal, zero elsewhere.
    #[uniform(0)]
    pub wet: f32,
    #[uniform(0)]
    pub vowels: Vec4,
    #[uniform(0)]
    pub expression: Vec4,
    /// (denier, roughness, anisotropy, weave cycles per UV). Cloth and lace have
    /// no anisotropy and keep their sheen strength there.
    #[uniform(0)]
    pub fabric: Vec4,
    /// Linear skin RGB seen through tights and lace.
    #[uniform(0)]
    pub under: Vec4,
    #[texture(1)]
    #[sampler(2)]
    pub paint: Option<Handle<Image>>,
    #[texture(3)]
    #[sampler(4)]
    pub sweep: Option<Handle<Image>>,
    /// The avatar's soft-tissue offsets, one per region. All of its parts share
    /// one buffer, so a tick writes it once and rebuilds no bind group.
    #[storage(8, read_only, visibility(vertex))]
    pub soft: Handle<ShaderBuffer>,
}

// Keep in sync with silk.wesl.
pub const FACE: u32 = 1;
pub const HAIR: u32 = 2;
pub const IRIS: u32 = 3;
pub const HULL: u32 = 4;
const JEWEL: u32 = 5;
const LASH: u32 = 6;
const SCLERA: u32 = 7;
const LEATHER: u32 = 8;
pub(crate) const SKIN: u32 = 9;
pub(crate) const CLOTH: u32 = 10;
const TIGHTS: u32 = 11;
const SATIN: u32 = 12;
const LACE: u32 = 13;
const METAL: u32 = 14;
/// Shades like the default kind but takes its sun shadow with the head.
const DETAIL: u32 = 15;
// Keep these values in sync with silk.wesl. All imported rigs have nonzero custom.
const CUSTOM_YURA: u32 = 2;
// Bit flags packed into Silk.has_sweep.
const SWEEP_PRESENT: u32 = 1;
const SWEEP_FACE_AUX_BA: u32 = 1 << 1;

fn sweep_flags(has_sweep: bool, authored_face_aux_ba: bool) -> u32 {
    if !has_sweep {
        0
    } else if authored_face_aux_ba {
        SWEEP_PRESENT | SWEEP_FACE_AUX_BA
    } else {
        SWEEP_PRESENT
    }
}

/// Returns `true` only when `handle` resolves to an 8-bit RGBA texture with an
/// authored non-opaque alpha mask (matching `yura_face_sdf.png`). Generic or
/// external RGB-only face maps decode with opaque alpha (`255`) everywhere and
/// return `false`.
fn is_authored_yura_face_aux_map(images: &Assets<Image>, handle: &Handle<Image>) -> bool {
    use bevy::render::render_resource::TextureFormat;
    let Some(image) = images.get(handle) else {
        return false;
    };
    if !matches!(
        image.texture_descriptor.format,
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm
    ) {
        return false;
    }
    let Some(data) = image.data.as_deref() else {
        return false;
    };
    let (pixels, remainder) = data.as_chunks::<4>();
    !pixels.is_empty() && remainder.is_empty() && pixels.iter().any(|px| px[3] < 255)
}

/// Deduplicated outward smooth normal baked once onto shared meshes (`hullOf` pattern)
/// so inverted-hull silhouettes extrude cleanly across UV seams and hard edges while
/// keeping authored shading normals intact and sharing LOD / soft-tissue mesh handles.
pub(crate) const ATTRIBUTE_HULL_NORMAL: MeshVertexAttribute = MeshVertexAttribute::new(
    "Silk_Hull_Normal",
    0x511c_4875_6c6c_0001,
    VertexFormat::Float32x3,
);
const HULL_NORMAL_LOCATION: u32 = 11;
/// Spatial weld tolerance for coincident seam vertices (0.1 mm).
const HULL_DEDUP_QUANT_M: f32 = 1e-4;
pub(crate) const HULL_NORMAL_EPS_SQ: f32 = 1e-12;
/// Cosine threshold above which two normals in the same position bucket count as identical.
const HULL_DUPLICATE_COS: f32 = 0.9999;

/// Derivative-smoothed (`fwidth`) surface fold/crease line settings per material.
///
/// Excluded (`strength == 0.0`) on faces, hair, eyes, lashes, details, bare skin,
/// sheer tights, hulls, and default/unknown surfaces so portraits and hair stay crisp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CreaseParams {
    pub strength: f32,
    pub threshold: f32,
}

const CREASE_DEFAULT_THRESHOLD: f32 = 0.30;
const CREASE_MIN_THRESHOLD: f32 = 0.10;
const CREASE_MAX_THRESHOLD: f32 = 0.85;

impl CreaseParams {
    pub(crate) const OFF: Self = Self {
        strength: 0.0,
        threshold: 0.0,
    };

    pub(crate) fn sanitized(self) -> Self {
        if !self.strength.is_finite() || self.strength <= 0.0 {
            return Self::OFF;
        }
        let threshold = if self.threshold.is_finite() && self.threshold > 0.0 {
            self.threshold
                .clamp(CREASE_MIN_THRESHOLD, CREASE_MAX_THRESHOLD)
        } else {
            CREASE_DEFAULT_THRESHOLD
        };
        Self {
            strength: self.strength.clamp(0.0, 1.0),
            threshold,
        }
    }
}

pub(crate) fn crease(kind: u32) -> CreaseParams {
    match kind {
        CLOTH => CreaseParams {
            strength: 0.42,
            threshold: 0.30,
        },
        SATIN => CreaseParams {
            strength: 0.34,
            threshold: 0.32,
        },
        LACE => CreaseParams {
            strength: 0.24,
            threshold: 0.36,
        },
        LEATHER => CreaseParams {
            strength: 0.48,
            threshold: 0.28,
        },
        METAL | JEWEL => CreaseParams {
            strength: 0.44,
            threshold: 0.26,
        },
        _ => CreaseParams::OFF,
    }
}

fn safe_unit_normal(raw: [f32; 3]) -> Option<Vec3> {
    let v = Vec3::from_array(raw);
    if !v.is_finite() {
        return None;
    }
    let len_sq = v.length_squared();
    (len_sq > HULL_NORMAL_EPS_SQ).then(|| v / len_sq.sqrt())
}

fn quantize_position(raw: [f32; 3]) -> Option<[i64; 3]> {
    let p = Vec3::from_array(raw);
    if !p.is_finite() {
        return None;
    }
    let scaled = p / HULL_DEDUP_QUANT_M;
    if !scaled.is_finite() || scaled.abs().max_element() > 1e15 {
        return None;
    }
    Some([
        scaled.x.round() as i64,
        scaled.y.round() as i64,
        scaled.z.round() as i64,
    ])
}

/// Computes deduplicated outward smooth normals for inverted-hull extrusion (`hullOf` pattern).
///
/// Coincident vertices across UV seams and hard shading edges share one averaged outward
/// normal so extruded silhouettes never crack. Duplicate normals on the same flat face are
/// collapsed once per bucket so split UVs do not bias corner miters, and opposing zero-thickness
/// sheets retain each side's own outward normal without cancelling to zero or NaN.
pub(crate) fn deduplicated_hull_normals(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
) -> Vec<[f32; 3]> {
    let count = positions.len().min(normals.len());
    let mut out = vec![[0.0, 1.0, 0.0]; count];
    if count == 0 {
        return out;
    }
    let mut keyed: Vec<([i64; 3], usize)> = Vec::with_capacity(count);
    for idx in 0..count {
        if let Some(key) = quantize_position(positions[idx]) {
            keyed.push((key, idx));
        } else {
            out[idx] = safe_unit_normal(normals[idx]).unwrap_or(Vec3::Y).to_array();
        }
    }
    keyed.sort_by_key(|&(key, idx)| (key, idx));

    // Every distinct direction is remembered, however many meet at one point, so
    // a split copy of a late one cannot be counted twice.
    let mut unique: Vec<Vec3> = Vec::new();
    let mut start = 0;
    while start < keyed.len() {
        let key = keyed[start].0;
        let mut end = start + 1;
        while end < keyed.len() && keyed[end].0 == key {
            end += 1;
        }
        unique.clear();
        let mut sum = Vec3::ZERO;
        for &(_, idx) in &keyed[start..end] {
            let Some(vn) = safe_unit_normal(normals[idx]) else {
                continue;
            };
            let seen = unique.iter().any(|u| u.dot(vn) > HULL_DUPLICATE_COS);
            if !seen {
                sum += vn;
                unique.push(vn);
            }
        }
        let smooth = (sum.length_squared() > HULL_NORMAL_EPS_SQ).then(|| sum.normalize());
        for &(_, idx) in &keyed[start..end] {
            let own = safe_unit_normal(normals[idx]);
            let chosen = match (smooth, own) {
                (Some(s), Some(o)) if s.dot(o) >= 0.0 => s,
                (Some(s), None) => s,
                (_, Some(o)) => o,
                (None, None) => Vec3::Y,
            };
            out[idx] = chosen.to_array();
        }
        start = end;
    }
    out
}

fn needs_hull_normal_bake(mesh: &Mesh) -> bool {
    if !matches!(
        mesh.try_contains_attribute(ATTRIBUTE_HULL_NORMAL),
        Ok(false)
    ) {
        return false;
    }
    let Ok(VertexAttributeValues::Float32x3(positions)) =
        mesh.try_attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return false;
    };
    let Ok(VertexAttributeValues::Float32x3(normals)) = mesh.try_attribute(Mesh::ATTRIBUTE_NORMAL)
    else {
        return false;
    };
    !positions.is_empty() && positions.len() == normals.len()
}

/// Bakes `ATTRIBUTE_HULL_NORMAL` once onto a mesh. Returns `true` when newly inserted.
///
/// Uses fallible CPU attribute access so meshes already extracted to the render world
/// or missing position/normal attributes return `false` without panicking, allowing the
/// shader to fall back cleanly to the vertex normal.
pub(crate) fn bake_hull_normals(mesh: &mut Mesh) -> bool {
    if !matches!(
        mesh.try_contains_attribute(ATTRIBUTE_HULL_NORMAL),
        Ok(false)
    ) {
        return false;
    }
    let Ok(VertexAttributeValues::Float32x3(positions)) =
        mesh.try_attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        return false;
    };
    let Ok(VertexAttributeValues::Float32x3(normals)) = mesh.try_attribute(Mesh::ATTRIBUTE_NORMAL)
    else {
        return false;
    };
    if positions.is_empty() || positions.len() != normals.len() {
        return false;
    }
    let hull_normals = deduplicated_hull_normals(positions, normals);
    mesh.try_insert_attribute(
        ATTRIBUTE_HULL_NORMAL,
        VertexAttributeValues::Float32x3(hull_normals),
    )
    .is_ok()
}

/// VRM exporters use several separators. Blender appends numeric copy indices.
pub(crate) fn material_tokens(name: &str) -> impl DoubleEndedIterator<Item = &str> {
    name.split(['.', '_', '-', ' ', '/', '|'])
        .filter(|word| !word.is_empty() && !word.bytes().all(|b| b.is_ascii_digit()))
}

/// Owner labels often join words (`CS_LowerLash_L`). Yield each camelCase
/// part, preceded by the whole token so joined names (`BaseLayer`) still match.
fn label_tokens(label: &str) -> impl Iterator<Item = &str> {
    fn boundary(word: &str) -> Option<usize> {
        let bytes = word.as_bytes();
        (1..bytes.len()).find(|&i| {
            bytes[i].is_ascii_uppercase()
                && (bytes[i - 1].is_ascii_lowercase()
                    || bytes[i - 1].is_ascii_uppercase()
                        && bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
        })
    }
    material_tokens(label).flat_map(|word| {
        let mut rest = word;
        let parts = std::iter::from_fn(move || {
            let (part, tail) = rest.split_at(boundary(rest).unwrap_or(rest.len()));
            rest = tail;
            (!part.is_empty()).then_some(part)
        });
        boundary(word).map(|_| word).into_iter().chain(parts)
    })
}

/// Clothing words. They never cover the scalp and count as garment evidence.
const CLOTHING: &[&str] = &[
    "coat", "skirt", "shirt", "blouse", "dress", "pants", "shorts", "garment", "suit", "sleeve",
    "sleeves", "cape", "vest", "apron", "collar", "glove", "gloves", "sock", "socks",
];

/// Trim, layer and body words that also mark an owner as not being an eye.
const TRIM: &[&str] = &[
    "body",
    "outfit",
    "clothes",
    "clothing",
    "boot",
    "boots",
    "ribbon",
    "bow",
    "pique",
    "baselayer",
    "basetrim",
    "headgear",
    "outerwear",
    "accessories",
];

/// Hair and headgear cover the scalp. Clothing borrowing a hair paint and
/// alpha-tested layers with unknown holes must not mask a bald patch in QA.
pub(crate) fn scalp_role(name: &str, kind: Option<u32>) -> crate::motion_qa::scalp::Role {
    use crate::{fitting::Layer, motion_qa::scalp::Role};
    match kind {
        Some(FACE) => return Role::Head,
        Some(SKIN) if material_tokens(name).any(|word| word.eq_ignore_ascii_case("concha")) => {
            return Role::Other;
        }
        Some(SKIN) => return Role::Skin,
        None | Some(IRIS | LASH | SCLERA | DETAIL | HULL | TIGHTS) => return Role::Other,
        _ => {}
    }
    let mut tokens = material_tokens(name);
    let headgear = match Layer::from_material(name) {
        Some(Layer::Jacket | Layer::Scarf) => return Role::Other,
        Some(Layer::Headgear) => {
            // A bare label has no covering part. Check later layer names too.
            tokens.find(|word| word.eq_ignore_ascii_case("headgear"));
            let mut parts = tokens.peekable();
            if parts.peek().is_none()
                || parts.any(|part| {
                    matches!(
                        Layer::from_material(part),
                        Some(Layer::Jacket | Layer::Scarf)
                    )
                })
            {
                return Role::Other;
            }
            true
        }
        None => {
            let hair_part = tokens
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("hair"))
                && tokens.next().is_some();
            if kind != Some(HAIR) && !hair_part {
                return Role::Other;
            }
            false
        }
    };
    let clothing = material_tokens(name).any(|word| {
        // Aster uses boot as a leather paint on headgear.
        (["boot", "boots"]
            .iter()
            .any(|item| word.eq_ignore_ascii_case(item))
            && !(headgear && kind == Some(LEATHER)))
            || CLOTHING.iter().any(|item| word.eq_ignore_ascii_case(item))
            || paint_token(word).is_some_and(|paint| paint.kind == TIGHTS)
            || word
                .get(.."padlock".len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("padlock"))
    });
    if clothing { Role::Other } else { Role::Cover }
}

pub(crate) fn fabric(name: &str, kind: u32) -> Vec4 {
    let has = |word: &str| material_tokens(name).any(|token| token.eq_ignore_ascii_case(word));
    match kind {
        TIGHTS => Vec4::new(30., 0.35, 0.6, 220.),
        SATIN => Vec4::new(0., 0.25, 0.9, 180.),
        LACE => Vec4::new(0., 0.8, 0.35, 28.),
        METAL => Vec4::new(0., 0.27, 0.7, 140.),
        // A scuffed outsole never takes the polish of the upper.
        LEATHER if has("sole") => Vec4::new(0., 0.62, 0., 90.),
        LEATHER => Vec4::new(0., 0.35, 0., 90.),
        CLOTH if has("velvet") => Vec4::new(0., 0.85, 1., 0.),
        CLOTH if has("wool") => Vec4::new(0., 0.9, 0.85, 0.),
        CLOTH => Vec4::new(0., 0.75, 0.35, 160.),
        _ => Vec4::ZERO,
    }
}

impl From<&Silk> for bool {
    fn from(silk: &Silk) -> bool {
        silk.kind == HULL
    }
}

impl Material for Silk {
    fn vertex_shader() -> ShaderRef {
        SILK.into()
    }
    fn fragment_shader() -> ShaderRef {
        SILK.into()
    }
    // Blink and body sizing move vertices, so depth and shadows need them too.
    fn prepass_vertex_shader() -> ShaderRef {
        SILK.into()
    }
    fn prepass_fragment_shader() -> ShaderRef {
        SILK.into()
    }
    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if key.bind_group_data {
            descriptor.primitive.cull_mode = Some(Face::Front);
        } else if !layout.0.contains(Mesh::ATTRIBUTE_JOINT_INDEX) {
            // The procedural cloth panels are open, two-sided sheets.
            descriptor.primitive.cull_mode = None;
        } else if !key
            .mesh_key
            .contains(MeshPipelineKey::UNCLIPPED_DEPTH_ORTHO)
        {
            // Bevy's prepass draws both sides by default and its color pass only
            // the front. A back face kept in depth would punch a hole in the
            // color behind it. The sun's shadow map keeps both sides, so open
            // cuffs and collars still cast.
            descriptor.primitive.cull_mode = Some(Face::Back);
        }
        if let Some(weights) = soft_tissue::vertex_attributes(layout)? {
            descriptor.vertex.buffers[0].attributes.extend(weights);
            descriptor.vertex.shader_defs.push("SOFT_TISSUE".into());
        }
        if key.bind_group_data && layout.0.contains(ATTRIBUTE_HULL_NORMAL) {
            let hull_layout = layout
                .0
                .get_layout(&[ATTRIBUTE_HULL_NORMAL.at_shader_location(HULL_NORMAL_LOCATION)])?;
            descriptor.vertex.buffers[0]
                .attributes
                .extend(hull_layout.attributes);
            descriptor.vertex.shader_defs.push("HULL_NORMALS".into());
        }
        Ok(())
    }
}

#[derive(bevy::ecs::query::QueryData)]
pub(crate) struct Part {
    entity: Entity,
    name: Option<&'static GltfMaterialName>,
    mesh_name: Option<&'static GltfMeshName>,
    primitive_name: Option<&'static Name>,
    head_copy: Has<bevy_vrm1::prelude::VrmHeadOnly>,
    morph: Option<&'static MeshMorphWeights>,
    mesh: &'static Mesh3d,
    skin: &'static SkinnedMesh,
    material: &'static MeshMaterial3d<MToonMaterial>,
}

/// A named part beside a head copy. Dressing swaps its MToon material for
/// `OriginalPaint`, so either one identifies the shared source.
#[derive(bevy::ecs::query::QueryData)]
pub(crate) struct Sibling {
    name: &'static GltfMaterialName,
    mesh_name: Option<&'static GltfMeshName>,
    primitive_name: Option<&'static Name>,
    toon: Option<&'static MeshMaterial3d<MToonMaterial>>,
    original: Option<&'static crate::fitting::OriginalPaint>,
    silk: Option<&'static MeshMaterial3d<Silk>>,
    /// Regional soft tissue takes the part's `Silk` component and keeps its asset here.
    regional: Option<&'static crate::secondary::render::Source>,
    skin_shade: Option<&'static SkinShade>,
}

impl SiblingItem<'_, '_> {
    fn shares(&self, source: &Handle<MToonMaterial>) -> bool {
        self.original.is_some_and(|o| o.0 == *source) || self.toon.is_some_and(|m| m.0 == *source)
    }

    /// The live paint, which palette edits write to.
    fn paint(&self) -> Option<&Handle<Silk>> {
        self.silk
            .map(|silk| &silk.0)
            .or_else(|| self.regional.map(|regional| &regional.silk))
    }
}

/// The name of the part a first-person copy came from. `bevy_vrm1` appends its
/// own label to the copy, and the "Head" in it says nothing about the surface.
fn copied_name(name: &str) -> &str {
    name.strip_suffix("VrmHeadOnly")
        .map_or(name, |source| source.strip_suffix('/').unwrap_or(source))
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Fabrics<'w, 's> {
    sources: Res<'w, Assets<MToonMaterial>>,
    materials: ResMut<'w, Assets<Silk>>,
    images: ResMut<'w, Assets<Image>>,
    meshes: Option<ResMut<'w, Assets<Mesh>>>,
    yura: Local<'s, YuraMaps>,
    linear: ResMut<'w, LinearMaps>,
    owners: Query<'w, 's, &'static Name>,
    children: Query<'w, 's, &'static Children>,
    siblings: Query<'w, 's, Sibling>,
}

/// Strong handles survive separate scene spawns and split eye primitives.
#[derive(Default)]
struct YuraMaps {
    face: Option<Handle<Image>>,
    iris: Option<Handle<Image>>,
}

impl YuraMaps {
    fn get(&mut self, images: &mut Assets<Image>, kind: u32) -> Option<Handle<Image>> {
        // The generator encodes face RGB as sRGB (alpha stays linear) and HDMF as data.
        let (slot, bytes, srgb) = match kind {
            FACE => (
                &mut self.face,
                include_bytes!("../../../assets/textures/yura/yura_face_sdf.png").as_slice(),
                true,
            ),
            IRIS => (
                &mut self.iris,
                include_bytes!("../../../assets/textures/yura/yura_iris_hdmf.png").as_slice(),
                false,
            ),
            _ => return None,
        };
        Some(
            slot.get_or_insert_with(|| images.add(crate::paint::sheet(bytes, srgb)))
                .clone(),
        )
    }
}

/// Linear copies of imported sRGB data maps, keyed by source image and shared by
/// every avatar. An entry lasts as long as its source image.
#[derive(Resource, Default)]
pub(crate) struct LinearMaps(std::collections::HashMap<AssetId<Image>, Handle<Image>>);

impl LinearMaps {
    // glTF doesn't classify MToon extension textures as data. Reinterpret the
    // original bytes before filtering, leaving shared color textures untouched.
    // Returns None until the source image has loaded.
    fn linear_data_map(
        &mut self,
        images: &mut Assets<Image>,
        source: &Handle<Image>,
    ) -> Option<Handle<Image>> {
        if let Some(linear) = self.0.get(&source.id()) {
            return Some(linear.clone());
        }
        let image = images.get(source)?;
        let format = image.texture_descriptor.format;
        // Not cached: a strong handle to the source here would never let it unload.
        if !format.is_srgb() {
            return Some(source.clone());
        }
        let mut linear = image.clone();
        linear.texture_descriptor.format = format.remove_srgb_suffix();
        let linear = images.add(linear);
        self.0.insert(source.id(), linear.clone());
        Some(linear)
    }
}

/// A dressed part whose data map was still decoding. It shades as unmapped until
/// `resolve_pending_sweeps` fills in the map.
#[derive(Component)]
struct PendingLinearSweep {
    source: Handle<Image>,
    kind: u32,
}

/// Drops the linear copy of an image that has unloaded.
fn forget_linear_maps(
    mut events: MessageReader<AssetEvent<Image>>,
    mut linear: ResMut<LinearMaps>,
) {
    for event in events.read() {
        if let AssetEvent::Removed { id } = event {
            linear.0.remove(id);
        }
    }
}

fn resolve_pending_sweeps(
    mut commands: Commands,
    pending: Query<(Entity, &PendingLinearSweep, &MeshMaterial3d<Silk>)>,
    server: Option<Res<AssetServer>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<Silk>>,
    mut linear: ResMut<LinearMaps>,
) {
    for (entity, wait, silk) in &pending {
        if let Some(sweep) = linear.linear_data_map(&mut images, &wait.source) {
            if let Some(mut material) = materials.get_mut(&silk.0)
                && material.kind == wait.kind
            {
                // Only external faces and custom irises wait, so no aux channels.
                material.has_sweep = sweep_flags(true, false);
                material.sweep = Some(sweep);
            }
        } else if let Some(bevy::asset::LoadState::Failed(err)) = server
            .as_ref()
            .and_then(|server| server.get_load_state(wait.source.id()))
        {
            warn!("A face or iris map failed to load, so the part stays unmapped: {err}");
        } else {
            continue;
        }
        commands.entity(entity).remove::<PendingLinearSweep>();
    }
}

/// One vocabulary for the shader, fitting and Studio. Return the canonical
/// spelling so palette lookup stays case-insensitive without per-token strings.
#[derive(Clone, Copy)]
struct Paint {
    name: &'static str,
    kind: u32,
    outline: bool,
}

fn paint_token(word: &str) -> Option<Paint> {
    const GROUPS: &[(&[&str], u32, bool)] = &[
        (&["face", "porcelain"], FACE, true),
        (&["skin", "bodyskin", "concha"], SKIN, true),
        (&["hair", "lilac"], HAIR, true),
        (&["iris", "tide", "steel"], IRIS, false),
        (&["lash", "brow"], LASH, false),
        (&["ivory", "sclera"], SCLERA, false),
        (&["teeth", "lip", "catchlight"], DETAIL, false),
        (&["highlight"], DETAIL, true),
        (&["gold", "jade", "jewel"], JEWEL, false),
        (&["sole"], JEWEL, true),
        (&["ink"], LEATHER, false),
        (&["boot", "leather"], LEATHER, true),
        (&["tights", "hosiery"], TIGHTS, true),
        (&["satin", "silk"], SATIN, true),
        (&["lace"], LACE, true),
        (&["metal", "silver"], METAL, true),
        (
            &["wool", "cotton", "velvet", "carbon", "cloth", "fabric"],
            CLOTH,
            true,
        ),
        (
            &["garment", "jacket", "shirt", "blouse", "shorts"],
            CLOTH,
            true,
        ),
        (
            &["pants", "skirt", "dress", "scarf", "primary", "secondary"],
            CLOTH,
            true,
        ),
        (&["ice", "rose"], 0, false),
        (&["teal", "cream"], 0, true),
    ];
    GROUPS.iter().find_map(|&(names, kind, outline)| {
        let &name = names.iter().find(|name| {
            word.eq_ignore_ascii_case(name)
                // Some exporters join the fabric to a color or style (SheerTights).
                || (kind == TIGHTS && word.as_bytes().windows(name.len())
                    .any(|part| part.eq_ignore_ascii_case(name.as_bytes())))
        })?;
        Some(Paint {
            name,
            kind,
            outline,
        })
    })
}

/// Garment part names that carry no paint. Consulted only when `paint_token`
/// recognizes nothing in the name, so they never outrank anatomy or a fabric.
fn part_paint(name: &str) -> Option<Paint> {
    // Anatomy outranks the trim on it (`Eyelid.Ribbon`), in either order.
    if material_tokens(name).any(|word| word.eq_ignore_ascii_case("eyelid")) {
        return Some(Paint {
            name: "eyelid",
            kind: FACE,
            outline: true,
        });
    }
    const PARTS: &[(&str, u32, bool)] = &[
        ("boots", LEATHER, true),
        ("pewter", METAL, true),
        ("pearl", JEWEL, false),
        ("ribbon", SATIN, true),
        ("bow", SATIN, true),
        ("pique", CLOTH, true),
        ("baselayer", CLOTH, true),
        ("basetrim", CLOTH, true),
    ];
    // Rigs also use these words for eyelids and lashes (`eye_crease`,
    // `lower_eyelash`), so accept only the bare `CS / Lower` form as cloth.
    const BARE: &[&str] = &["lower", "crease"];
    let part = material_tokens(name).rev().find_map(|word| {
        PARTS
            .iter()
            .find(|(part, ..)| word.eq_ignore_ascii_case(part))
    });
    if let Some(&(name, kind, outline)) = part {
        return Some(Paint {
            name,
            kind,
            outline,
        });
    }
    let mut words = material_tokens(name).skip_while(|word| word.eq_ignore_ascii_case("cs"));
    let word = words.next()?;
    let &name = BARE.iter().find(|part| word.eq_ignore_ascii_case(part))?;
    // A side suffix (`CS / Lower_L`) says nothing about the surface.
    let sides = ["l", "r", "left", "right"];
    words
        .all(|word| sides.iter().any(|side| word.eq_ignore_ascii_case(side)))
        .then_some(Paint {
            name,
            kind: CLOTH,
            outline: true,
        })
}

/// Owner tokens override misleading paints (notably CS.Teeth.ivory).
/// Otherwise the last recognized token wins, ignoring side and part suffixes.
fn named_surface(name: &str) -> Option<Paint> {
    let mut last = None;
    let mut hosiery = None;
    let mut sole = false;
    let mut jewel = None;
    for paint in material_tokens(name).filter_map(paint_token) {
        match paint.name {
            "teeth" => return Some(paint),
            "tights" | "hosiery" => hosiery = Some(paint),
            "sole" => sole = true,
            "jewel" | "gold" => jewel = Some(paint),
            _ => {}
        }
        last = Some(paint);
    }
    if hosiery.is_some() {
        return hosiery;
    }
    if sole {
        // Aster's bare sole and jacket.sole are legacy gem paints.
        let mut words = material_tokens(name).rev();
        let legacy = words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("sole"))
            && words
                .next()
                .is_none_or(|word| word.eq_ignore_ascii_case("jacket") && words.next().is_none());
        if !legacy {
            return jewel.or_else(|| paint_token("leather"));
        }
    }
    last.or_else(|| part_paint(name))
}

pub(crate) fn paint_name(name: &str) -> &str {
    named_surface(name).map_or("", |paint| paint.name)
}

/// Aster uses generic outlined paint for its scarf and jacket colors.
pub(crate) fn surface(name: &str) -> (u32, bool) {
    match named_surface(name) {
        Some(paint) if !matches!(paint.name, "rose" | "carbon") => (paint.kind, paint.outline),
        _ => (0, true),
    }
}

fn custom_surface(name: &str) -> (u32, bool) {
    named_surface(name).map_or((0, true), |paint| (paint.kind, paint.outline))
}

/// A bare `CS / Lower` or `CS / Crease` part whose labels could not say whether
/// it is eye or garment. It keeps the cloth paint until someone inspects it.
#[derive(Component)]
pub(crate) struct AmbiguousPaint;

/// The skin fallback shade resolved at dress time, so a palette reset restores it.
#[derive(Component, Clone, Copy)]
pub(crate) struct SkinShade(pub LinearRgba);

/// `lower` and `crease` name no surface by themselves, so the mesh, primitive and
/// owning node labels decide. `None` means they say nothing or disagree.
fn owned_surface<'a>(part: &str, labels: impl IntoIterator<Item = &'a str>) -> Option<(u32, bool)> {
    let [mut lash, mut line, mut eyelid, mut eye, mut garment] = [false; 5];
    for label in labels {
        let mut previous = "";
        for word in label_tokens(label) {
            let is = |words: &[&str]| words.iter().any(|w| word.eq_ignore_ascii_case(w));
            lash |= is(&["lash", "lashes", "eyelash", "eyelashes", "brow"]);
            // A lid crease is a painted line, unlike the eyelid skin around it.
            line |= is(&["waterline", "lidcrease"])
                || (previous.eq_ignore_ascii_case("lid") && is(&["crease"]));
            eyelid |= is(&["eyelid", "eyelids"]);
            eye |= is(&["eye", "eyes", "head", "face"]);
            garment |= is(CLOTHING)
                || is(TRIM)
                || paint_token(word).is_some_and(|paint| {
                    matches!(paint.kind, CLOTH | SATIN | LACE | LEATHER | TIGHTS)
                });
            previous = word;
        }
    }
    match (lash || line || eyelid || eye, garment) {
        (false, true) => Some((CLOTH, true)),
        (true, false) if lash => Some((LASH, false)),
        (true, false) if line => Some((DETAIL, false)),
        (true, false) if eyelid => Some((FACE, true)),
        // On an eye, `lower` is the lower lash line and `crease` a painted line.
        (true, false) if part == "lower" => Some((LASH, false)),
        (true, false) => Some((DETAIL, false)),
        _ => None,
    }
}

fn custom_outline(source: &MToonMaterial) -> bool {
    source.outline.mode == OutlineWidthMode::WorldCoordinates
        && source.outline.width_factor.is_finite()
        && source.outline.width_factor > 0.0
}

/// Stands in for an unset (white or black) shade on everything but skin.
const UNSET_SHADE: LinearRgba = LinearRgba::rgb(0.54, 0.48, 0.75);

fn unset_shade(shade: LinearRgba) -> bool {
    shade == LinearRgba::WHITE || shade == LinearRgba::BLACK
}

/// A warm or neutral skin shade exactly as bright as `UNSET_SHADE`. The hue
/// follows the rig's authored skin shade, bounded to red >= green >= blue.
pub(crate) fn skin_fallback(authored: Option<LinearRgba>) -> LinearRgba {
    let (green, blue) = authored.map_or((0.82, 0.76), |c| {
        let red = c.red.max(f32::EPSILON);
        let green = (c.green / red).clamp(0.75, 1.0);
        (green, (c.blue / red).clamp(0.65, green))
    });
    let hue = LinearRgba::rgb(1.0, green, blue);
    let scale = UNSET_SHADE.luminance() / hue.luminance();
    LinearRgba::rgb(scale, scale * green, scale * blue)
}

/// First authored shade on a rig's skin parts, or on its face when no skin part
/// has one.
fn skin_shade<'a>(paints: impl IntoIterator<Item = (&'a str, LinearRgba)>) -> Option<LinearRgba> {
    let mut face = None;
    for (name, shade) in paints {
        if unset_shade(shade) || !Vec3::new(shade.red, shade.green, shade.blue).is_finite() {
            continue;
        }
        match custom_surface(name).0 {
            SKIN => return Some(shade),
            FACE => face = face.or(Some(shade)),
            _ => {}
        }
    }
    face
}

/// `skin` is the rig's `skin_fallback`, used only for unset shades on skin.
pub(crate) fn custom_colors(
    source: &MToonMaterial,
    kind: u32,
    skin: LinearRgba,
) -> (LinearRgba, LinearRgba, LinearRgba) {
    let shade = source.shade.color;
    let shade = match kind {
        _ if !unset_shade(shade) => shade,
        FACE | SKIN => skin,
        _ => UNSET_SHADE,
    };
    let highlight = match kind {
        HAIR => LinearRgba::rgb(0.17, 0.13, 0.21),
        IRIS => LinearRgba::WHITE,
        _ => LinearRgba::BLACK,
    };
    (source.base_color.to_linear(), shade, highlight)
}

/// First authored skin tint on a custom avatar, or the face's when no skin part
/// has one. A near-white factor means the texture holds the color.
pub(crate) fn skin_tint<'a>(
    paints: impl IntoIterator<Item = (&'a str, LinearRgba)>,
) -> Option<LinearRgba> {
    const UNPAINTED: f32 = 0.9;
    let mut face = None;
    for (name, tint) in paints {
        let rgb = Vec3::new(tint.red, tint.green, tint.blue);
        if !rgb.is_finite() || rgb.min_element() >= UNPAINTED {
            continue;
        }
        let rgb = rgb.clamp(Vec3::ZERO, Vec3::ONE);
        let tint = LinearRgba::rgb(rgb.x, rgb.y, rgb.z);
        match custom_surface(name).0 {
            SKIN => return Some(tint),
            FACE => face = face.or(Some(tint)),
            _ => {}
        }
    }
    face
}

type Outfits<'w, 's> = Query<
    'w,
    's,
    (
        Has<CustomAvatar>,
        Option<&'static ShippedId>,
        Has<SrgbFaceShift>,
    ),
    Or<(With<Aster>, With<CustomAvatar>)>,
>;

pub(crate) fn dress(
    mut commands: Commands,
    parents: Query<&ChildOf>,
    roots: Outfits,
    parts: Query<Part, Added<MeshMaterial3d<MToonMaterial>>>,
    fabrics: Fabrics,
    rim: Res<crate::scenery::RimLight>,
    mode: Res<RenderStyleMode>,
) {
    let Fabrics {
        sources,
        mut materials,
        mut images,
        mut meshes,
        mut yura,
        mut linear,
        owners,
        children,
        siblings,
    } = fabrics;
    let mut skins = std::collections::HashMap::new();
    let mut shades = std::collections::HashMap::new();
    // Update existing outfits only while the hour or weather changes. Streamed
    // rigs inherit the current pair on creation, even in a steady sky.
    if rim.is_changed() {
        for (_, material) in materials.iter_mut() {
            material.rim_fill = rim.fill;
            material.rim_key = rim.key;
        }
    }
    for part in &parts {
        let Some((root, (custom, shipped, srgb_face))) = parents
            .iter_ancestors(part.entity)
            .find_map(|e| Some((e, roots.get(e).ok()?)))
        else {
            continue;
        };
        let Some(source) = sources.get(&part.material.0) else {
            continue;
        };
        // Silk is opaque. Preserve alpha cutouts and blended layers in MToon.
        if custom && source.alpha_mode != AlphaMode::Opaque {
            continue;
        }
        // bevy_vrm1 splits mixed head/body primitives for first-person views.
        // The head sibling shares its MToon handle but loses GltfMaterialName.
        // The body half may have been dressed in an earlier frame.
        let mut name = part.name;
        let mut mesh_name = part.mesh_name;
        let mut primitive_name = part.primitive_name;
        let mut worn = None;
        let mut worn_shade = None;
        if custom
            && part.head_copy
            && name.is_none()
            && let Ok(parent) = parents.get(part.entity).map(ChildOf::parent)
            && let Some(sibling) = children
                .get(parent)
                .into_iter()
                .flatten()
                .filter_map(|&child| siblings.get(child).ok())
                .find(|sibling| sibling.shares(&part.material.0))
        {
            name = Some(sibling.name);
            commands.entity(part.entity).insert(sibling.name.clone());
            if mesh_name.is_none()
                && let Some(inherited) = sibling.mesh_name
            {
                mesh_name = Some(inherited);
                commands.entity(part.entity).insert(inherited.clone());
            }
            primitive_name = sibling.primitive_name.or(primitive_name);
            worn_shade = sibling.skin_shade.map(|shade| shade.0);
            // `fit` may have recolored the body half already and will not run again.
            worn = sibling
                .paint()
                .and_then(|paint| materials.get(paint))
                .map(|silk| (silk.color, silk.shade, silk.highlight, silk.under));
        }
        let primitive_name = primitive_name.map(Name::as_str).map(|name| {
            if part.head_copy {
                copied_name(name)
            } else {
                name
            }
        });
        let name = name.map_or("", |n| n.0.as_str());
        let (mut kind, mut outline) = if custom {
            custom_surface(name)
        } else {
            surface(name)
        };
        let bare = paint_name(name);
        if custom && matches!(bare, "lower" | "crease") {
            let owner = parents
                .get(part.entity)
                .ok()
                .filter(|parent| parent.parent() != root)
                .and_then(|parent| owners.get(parent.parent()).ok());
            let labels = [
                mesh_name.map(|n| n.0.as_str()),
                primitive_name,
                owner.map(Name::as_str),
            ];
            if let Some(owned) = owned_surface(bare, labels.into_iter().flatten()) {
                (kind, outline) = owned;
            } else {
                warn!(
                    "Material {name:?} could be an eye or a garment part, so it stays cloth for inspection"
                );
                commands.entity(part.entity).insert(AmbiguousPaint);
            }
        }
        // `ice` and `rose` ask for the default shading and carry no outline.
        if custom && kind == 0 && outline {
            warn!("Material {name:?} names no known surface, so it gets the default shading");
        }
        let (color, shade, highlight) = if custom {
            let fallback = worn_shade.unwrap_or_else(|| {
                *shades.entry(root).or_insert_with(|| {
                    skin_fallback(skin_shade(parts.iter().filter_map(|p| {
                        let shade = sources.get(&p.material.0)?.shade.color;
                        parents
                            .iter_ancestors(p.entity)
                            .any(|e| e == root)
                            .then_some((p.name?.0.as_str(), shade))
                    })))
                })
            });
            commands.entity(part.entity).insert((
                crate::fitting::OriginalPaint(part.material.0.clone()),
                SkinShade(fallback),
            ));
            custom_colors(source, kind, fallback)
        } else {
            (source.base_color.to_linear(), default(), default())
        };
        // Shipping a rig grants no assumptions about its UVs or packed maps.
        let is_yura = custom && shipped == Some(&crate::avatar::YURA.id);
        let custom_mode = if is_yura { CUSTOM_YURA } else { custom.into() };
        let sweep = if is_yura && source.shading_shift_texture.is_none() {
            yura.get(&mut images, kind)
        } else if custom && (kind == IRIS || (kind == FACE && !srgb_face)) {
            // Our own generators encode face maps as sRGB, so those already
            // sample as linear fields. External face maps are raw data.
            source.shading_shift_texture.as_ref().and_then(|handle| {
                let map = linear.linear_data_map(&mut images, handle);
                if map.is_none() {
                    commands.entity(part.entity).insert(PendingLinearSweep {
                        source: handle.clone(),
                        kind,
                    });
                }
                map
            })
        } else {
            source.shading_shift_texture.clone()
        };
        // The scene spawns its parts together. `fit` repeats this once the rig
        // is initialized and after palette edits.
        let skin = custom.then(|| {
            *skins.entry(root).or_insert_with(|| {
                skin_tint(parts.iter().filter_map(|p| {
                    let tint = sources.get(&p.material.0)?.base_color.to_linear();
                    parents
                        .iter_ancestors(p.entity)
                        .any(|e| e == root)
                        .then_some((p.name?.0.as_str(), tint))
                }))
            })
        });
        let under = crate::fitting::under(AnimePalette::default().skin, skin.flatten());
        let (color, shade, highlight, under) = worn.unwrap_or((color, shade, highlight, under));
        let crease_params = crease(kind).sanitized();
        let authored_face_aux_ba = is_yura
            && kind == FACE
            && sweep
                .as_ref()
                .is_some_and(|handle| is_authored_yura_face_aux_map(&images, handle));
        let has_sweep = sweep_flags(sweep.is_some(), authored_face_aux_ba);
        let silk = materials.add(Silk {
            color,
            shade,
            highlight,
            custom: custom_mode,
            kind,
            style: *mode as u32,
            rim_fill: rim.fill,
            crease_strength: crease_params.strength,
            rim_key: rim.key,
            crease_threshold: crease_params.threshold,
            vowels: Vec4::ZERO,
            expression: Vec4::ZERO,
            fabric: fabric(name, kind),
            under,
            paint: source.base_color_texture.clone(),
            has_sweep,
            sweep,
            ..default()
        });
        // Removing MToon also opts this part out of its world-space outline pass.
        commands
            .entity(part.entity)
            .remove::<MeshMaterial3d<MToonMaterial>>()
            .insert(MeshMaterial3d(silk));
        if matches!(kind, IRIS | SCLERA) || (!custom && matches!(kind, FACE | LASH)) {
            let side = mesh_name
                .and_then(|mesh| EyeSide::from_name(&mesh.0))
                .or_else(|| primitive_name.and_then(EyeSide::from_name))
                .or_else(|| EyeSide::from_name(name));
            commands.entity(part.entity).insert(Portrait { root, side });
        }
        if outline && (!custom || custom_outline(source)) {
            if let Some(meshes) = meshes.as_deref_mut()
                && meshes.get(&part.mesh.0).is_some_and(needs_hull_normal_bake)
                && let Some(mut mesh) = meshes.get_mut(&part.mesh.0)
            {
                bake_hull_normals(&mut mesh);
            }
            let tint = source.base_color.to_linear();
            let outline_width_m = if source.outline.width_factor.is_finite() {
                source.outline.width_factor.max(0.0)
            } else {
                0.0
            };
            let ink = materials.add(Silk {
                kind: HULL,
                style: *mode as u32,
                custom: custom_mode,
                outline_width_m,
                color: if kind == FACE {
                    LinearRgba::rgb(0.14, 0.031, 0.05)
                } else {
                    LinearRgba::rgb(
                        0.019 + 0.095 * tint.red,
                        0.008 + 0.045 * tint.green,
                        0.036 + 0.095 * tint.blue,
                    )
                },
                ..default()
            });
            let mut hull = commands.spawn((
                InkHull,
                mode.hull_visibility(),
                ChildOf(part.entity),
                part.mesh.clone(),
                part.skin.clone(),
                MeshMaterial3d(ink),
                DynamicSkinnedMeshBounds,
                NotShadowCaster,
            ));
            if let Some(weights) = part.morph {
                hull.insert(weights.clone());
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EyeSide {
    Left,
    Right,
    /// The name carries both side tokens, so one mesh covers both eyes.
    Both,
}

impl EyeSide {
    // Both Yura irises use CS.iris. The mesh carries the side, e.g. CS_Iris_L.CS.iris.
    // A name with both sides, e.g. Eyes_L_R, covers both eyes and follows their average.
    // Only a name with no side at all returns None and lets the next name decide.
    fn from_name(name: &str) -> Option<Self> {
        let has = |short: &str, long: &str| {
            material_tokens(name)
                .any(|token| token.eq_ignore_ascii_case(short) || token.eq_ignore_ascii_case(long))
        };
        match (has("L", "Left"), has("R", "Right")) {
            (true, false) => Some(Self::Left),
            (false, true) => Some(Self::Right),
            (true, true) => Some(Self::Both),
            (false, false) => None,
        }
    }
}

#[derive(Component)]
struct Portrait {
    root: Entity,
    side: Option<EyeSide>,
}

fn paint_expression(
    parts: Query<(&Portrait, &MeshMaterial3d<Silk>)>,
    roots: Query<&EffectiveExpressionWeights>,
    mut materials: ResMut<Assets<Silk>>,
) {
    for (portrait, handle) in &parts {
        // A rig that drops its weights, or omits a channel, reads as neutral
        // instead of holding the last pose.
        let weights = roots.get(portrait.root).ok();
        let get = |name: &str| {
            weights
                .and_then(|weights| weights.0.get(name))
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or_default()
                .clamp(0., 1.)
        };
        let Some(part) = materials.get(&handle.0) else {
            continue;
        };
        let (vowels, expression) = if part.kind == FACE {
            (
                Vec4::new(get("aa"), get("ih"), get("ou"), get("ee")),
                Vec4::new(get("oh"), 0., get("happy"), get("relaxed")),
            )
        } else {
            // Each eye closes by the stronger of the shared blink and its own.
            let eye = |side: &str| get("blink").max(get(side));
            let blink = match portrait.side {
                Some(EyeSide::Left) => eye("blinkLeft"),
                Some(EyeSide::Right) => eye("blinkRight"),
                // A single mesh spanning both eyes has only one uniform.
                Some(EyeSide::Both) | None => 0.5 * (eye("blinkLeft") + eye("blinkRight")),
            };
            (
                Vec4::ZERO,
                Vec4::new(0., blink, get("happy"), get("relaxed")),
            )
        };
        if (part.vowels != vowels || part.expression != expression)
            && let Some(mut part) = materials.get_mut(&handle.0)
        {
            part.vowels = vowels;
            part.expression = expression;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workbench_trim_yields_to_paint_in_either_order() {
        for (input, paint, kind, outline) in [
            ("Fork.Ribbon.SILVER.003", "silver", 14, true),
            ("Fork.SILVER.Ribbon.003", "silver", 14, true),
            ("Fork.Pearl_Silk.003", "silk", 12, true),
            ("Fork.Silk_Pearl.003", "silk", 12, true),
            ("Fork.Pearl-Ribbon.003", "ribbon", 12, true),
            ("Fork.Ribbon-Pearl.003", "pearl", 5, false),
            ("Fork.Silk/Silver.003", "silver", 14, true),
            ("Fork.Silver/Silk.003", "silk", 12, true),
        ] {
            assert_eq!(paint_name(input), paint, "{input}");
            assert_eq!(custom_surface(input), (kind, outline), "{input}");
        }
    }

    #[test]
    fn clear_midday_sun_leaves_the_painted_colors_unchanged() {
        let declared = include_str!("silk.wesl")
            .lines()
            .find_map(|line| line.strip_prefix("const MIDDAY_SUN: vec3<f32> = vec3<f32>("))
            .and_then(|line| line.strip_suffix(");"))
            .unwrap();
        let shader: Vec<f32> = declared.split(", ").map(|v| v.parse().unwrap()).collect();
        // `scenery::lighting` sends the palette on as linear RGB, and Bevy
        // multiplies it by the lux.
        use elnath_sim::{TimeOfDay, Weather, WorldClock};
        let (_, sun, lux) = crate::scenery::palette(WorldClock {
            time: TimeOfDay::Midday,
            weather: Weather::Clear,
            ..WorldClock::at(42, 0)
        });
        let light = Color::linear_rgb(sun.x, sun.y, sun.z).to_linear().to_vec3() * lux;
        assert!(light.abs_diff_eq(Vec3::from_slice(&shader), 0.5), "{light}");
    }

    fn dressing_app() -> App {
        let mut app = App::new();
        app.init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<LinearMaps>()
            .init_resource::<crate::scenery::RimLight>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_systems(
                PostUpdate,
                (
                    dress,
                    resolve_pending_sweeps.run_if(any_with_component::<PendingLinearSweep>),
                )
                    .chain(),
            );
        controls(&mut app);
        app
    }

    fn spawn_rig(app: &mut App) -> [Entity; 2] {
        let world = app.world_mut();
        let root = world.spawn(Aster).id();
        // Irises never carry a hull. Skin always does on the bundled rig.
        ["skin", "iris"].map(|name| {
            let handle = world
                .resource_mut::<Assets<MToonMaterial>>()
                .add(MToonMaterial::default());
            world
                .spawn((
                    ChildOf(root),
                    Visibility::Inherited,
                    GltfMaterialName(name.into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        })
    }

    fn assert_style(app: &mut App, mode: RenderStyleMode, rigs: usize) {
        let world = app.world_mut();
        assert_eq!(*world.resource::<RenderStyleMode>(), mode);
        let materials = world.resource::<Assets<Silk>>();
        assert_eq!(materials.len(), 3 * rigs);
        assert!(materials.iter().all(|(_, m)| m.style == mode as u32));
        let expected = if mode == RenderStyleMode::Zzz {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        let mut hulls = world.query_filtered::<&Visibility, With<InkHull>>();
        assert_eq!(hulls.iter(world).count(), rigs);
        assert!(hulls.iter(world).all(|v| *v == expected), "{mode:?}");
        // The painted surface stays visible in every mode.
        let mut surfaces =
            world.query_filtered::<&Visibility, (With<MeshMaterial3d<Silk>>, Without<InkHull>)>();
        assert_eq!(surfaces.iter(world).count(), 2 * rigs);
        assert!(surfaces.iter(world).all(|v| *v == Visibility::Inherited));
    }

    #[test]
    fn style_names_parse_strictly_and_default_to_hybrid() {
        use RenderStyleMode::*;
        assert_eq!(RenderStyleMode::default(), Hybrid);
        for (name, mode, outlines) in [
            ("hybrid", Hybrid, false),
            ("endfield", Endfield, false),
            ("zzz", Zzz, true),
        ] {
            assert_eq!(RenderStyleMode::parse(name), Some(mode));
            assert_eq!(mode.name(), name);
            assert_eq!(mode.outlines(), outlines);
        }
        for name in ["", "ZZZ", "Hybrid", "endfield ", "cel", "0"] {
            assert_eq!(RenderStyleMode::parse(name), None, "{name:?}");
        }
    }

    #[test]
    fn style_constants_match_the_shader() {
        use RenderStyleMode::*;
        let shader = include_str!("silk.wesl");
        for (name, mode) in [("HYBRID", Hybrid), ("ENDFIELD", Endfield), ("ZZZ", Zzz)] {
            let line = format!("const {name}: u32 = {}u;", mode as u32);
            assert!(shader.contains(&line), "{line}");
        }
    }

    #[test]
    fn style_hotkey_cycles_uniforms_and_hulls_on_old_and_new_rigs() {
        use RenderStyleMode::*;
        let mut app = dressing_app();
        let label = app.world_mut().spawn((StyleLabel, Text::default())).id();
        spawn_rig(&mut app);
        app.update();
        assert_style(&mut app, Hybrid, 1);
        for (rigs, mode, text) in [
            (2, Endfield, "F8 Style Endfield"),
            (3, Zzz, "F8 Style ZZZ"),
            (4, Hybrid, "F8 Style Hybrid"),
        ] {
            // One rig streams in on the frame of the switch.
            spawn_rig(&mut app);
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.press(KeyCode::F8);
            app.update();
            assert_style(&mut app, mode, rigs);
            assert_eq!(app.world().get::<Text>(label).unwrap().0, text);
            // Holding the key must not keep cycling.
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear();
            app.update();
            assert_style(&mut app, mode, rigs);
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.reset_all();
        }
    }

    #[test]
    fn style_from_the_command_line_survives_registration() {
        for mode in [
            RenderStyleMode::Hybrid,
            RenderStyleMode::Endfield,
            RenderStyleMode::Zzz,
        ] {
            let mut app = App::new();
            app.insert_resource(mode);
            controls(&mut app);
            assert_eq!(*app.world().resource::<RenderStyleMode>(), mode);
        }
    }

    #[test]
    fn style_block_precedes_sun_shadow() {
        let shader = include_str!("silk.wesl");
        let (before, after) = shader.split_once("let head = ").unwrap();
        assert_eq!(before.matches("let semi_pbr = ").count(), 1);
        assert_eq!(before.matches("if semi_pbr {").count(), 1);
        // Nothing may replace the key or accent once the sun shadow is applied.
        let (_, after) = after.split_once("key *= sunlight;").unwrap();
        assert!(after.contains("accent *= mix(0.35, 1.0, sunlight);"));
        for write in ["key = ", "accent = ", "accent += "] {
            assert!(!after.contains(write), "{write}");
        }
        assert!(after.contains("scatter *= sunlight;"));
        // The rim follows the surface and the style, and is clamped last.
        let (_, rim) = after
            .split_once("var glow = rim * edge * surface_rim.x * RIM_GAIN[style] * room;")
            .unwrap();
        assert!(rim.contains("glow *= min(1.0, RIM_LIMIT / max("));
        assert!(rim.contains("mix(lit + glow, fog.base_color.rgb, mist(distance_m))"));
    }

    fn numbers(list: &str) -> Vec<f32> {
        list.split(',').map(|n| n.trim().parse().unwrap()).collect()
    }

    /// A `vec3` constant from the shader. Per-style ones run Hybrid, Endfield, ZZZ.
    fn shader_vec3(name: &str) -> Vec3 {
        let head = format!("const {name}: vec3<f32> = vec3<f32>(");
        let (_, rest) = include_str!("silk.wesl").split_once(&head).expect(name);
        Vec3::from_slice(&numbers(rest.split_once(')').unwrap().0))
    }

    fn source_f32(shader: &str, name: &str) -> f32 {
        let head = format!("const {name}: f32 = ");
        let (_, rest) = shader.split_once(&head).expect(name);
        rest.split_once(';').unwrap().0.parse().unwrap()
    }

    fn shader_f32(name: &str) -> f32 {
        source_f32(include_str!("silk.wesl"), name)
    }

    /// Rows of `rim_response`: surface names, then gain, start, falloff, tint.
    fn rim_rows() -> Vec<(Vec<&'static str>, [f32; 4])> {
        let shader = include_str!("silk.wesl");
        let (_, rest) = shader.split_once("fn rim_response(").unwrap();
        rest.lines()
            .take_while(|line| *line != "}")
            .filter_map(|line| line.trim().split_once(": { return vec4<f32>("))
            .map(|(names, row)| {
                let names = names.trim_start_matches("case ").split(", ").collect();
                let row = numbers(row.split_once(')').unwrap().0);
                (names, row.try_into().unwrap())
            })
            .collect()
    }

    fn rim_row(kind: &str) -> [f32; 4] {
        let rows = rim_rows();
        let row = rows.iter().find(|(names, _)| names.contains(&kind));
        row.expect(kind).1
    }

    #[test]
    fn style_tuning_is_bounded_and_distinct_in_every_mode() {
        for (name, low, high) in [
            ("RING_GAIN", 0.3, 2.0),
            ("RING_WIDTH", 0.02, 0.15),
            ("RING_BLUR", 0.002, 0.10),
            // Below 1 the half vector cannot cancel when the sun is behind.
            ("RING_FOLLOW", 0.1, 0.95),
            ("SCATTER_GAIN", 0.4, 1.6),
            ("SCATTER_WIDTH", 0.05, 0.40),
            ("RIM_GAIN", 0.3, 1.0),
            ("RIM_SPREAD", 0.4, 1.5),
            ("EDGE_SHADE", 0.0, 0.5),
        ] {
            let v = shader_vec3(name);
            assert!(v.is_finite(), "{name}");
            assert!(
                v.min_element() >= low && v.max_element() <= high,
                "{name} {v}"
            );
            for (a, b) in [(v.x, v.y), (v.y, v.z), (v.x, v.z)] {
                assert!((a - b).abs() / a.max(b) > 0.05, "{name} {v}");
            }
        }
        // Endfield is the softest mode and ZZZ the crispest.
        for name in ["RING_WIDTH", "RING_BLUR", "SCATTER_WIDTH", "RIM_SPREAD"] {
            let v = shader_vec3(name);
            assert!(v.y > v.x && v.x > v.z, "{name} {v}");
        }
        let spare = shader_vec3("RING_WIDTH") - shader_vec3("RING_BLUR");
        assert!(spare.min_element() > 0.);
    }

    /// CPU copy of `ring_offset` without the strand noise.
    fn ring_offset(n: Vec3, h: Vec3, tilt: f32) -> f32 {
        (Vec3::Y - n * n.y + n * tilt).normalize().dot(h)
    }

    #[test]
    fn angel_ring_stays_on_the_crown_for_every_style_and_sun() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("let t = ring_offset(n, up, h, uv, RING_TILT);"));
        assert!(shader.contains("ring_offset(n, up, h, uv + vec2<f32>(0.037, 0.0), SHEEN_TILT)"));
        let (ring, sheen) = (shader_f32("RING_TILT"), shader_f32("SHEEN_TILT"));
        // Noise below the smaller tilt keeps the strand nonzero at the pole.
        assert!(ring.abs().min(sheen.abs()) > 0.05 + 0.022);
        assert!(shader.contains("n * (tilt + 0.05 * lock + 0.022 * fray)"));
        assert!(shader.contains("saturate(0.5 + 0.5 * dot(eye, sun))"));
        let eye = Vec3::Z;
        for follow in shader_vec3("RING_FOLLOW").to_array() {
            for (yaw, pitch) in (0..12).flat_map(|y| (0..9).map(move |p| (y, p))) {
                let (yaw, pitch) = (yaw as f32 * 30., pitch as f32 * 10.);
                let sun = Quat::from_rotation_y(yaw.to_radians())
                    * Quat::from_rotation_x(-pitch.to_radians())
                    * Vec3::Z;
                let weight = follow * (0.5 + 0.5 * eye.dot(sun)).clamp(0., 1.);
                let sum = eye + weight * sun;
                assert!(sum.length() > 0.5, "{follow} {yaw} {pitch}");
                let h = sum.normalize();
                // Walk up the front of the head until the ring crosses.
                let crest = |tilt: f32| {
                    let at = |degrees: i32| {
                        let (y, z) = (degrees as f32).to_radians().sin_cos();
                        ring_offset(Vec3::new(0., y, z), h, tilt)
                    };
                    let crossings: Vec<i32> = (-60..85)
                        .filter(|&d| at(d) > 0. && at(d + 1) <= 0.)
                        .collect();
                    assert_eq!(crossings.len(), 1, "{follow} {yaw} {pitch}");
                    crossings[0]
                };
                assert!((5..60).contains(&crest(ring)), "{}", crest(ring));
                // The tinted sheen stays apart from the ring, below it.
                let gap = crest(ring) - crest(sheen);
                assert!((15..=30).contains(&gap), "{follow} {yaw} {pitch} {gap}");
            }
        }
        for n in [Vec3::Y, Vec3::NEG_Y] {
            for tilt in [ring - 0.072, sheen + 0.072] {
                assert!(ring_offset(n, eye, tilt).is_finite());
            }
        }
        // Crisp over soft: the sheen's half width against the ring's.
        assert!(
            shader.contains(
                "let inner = ring_coverage(0.0, 0.36, through, hybrid_footprint(through));"
            )
        );
        assert!(shader_vec3("RING_WIDTH").max_element() * 4. < 0.36);
        // White-gold: red over green over blue, still nearly white.
        let tint = shader_vec3("RING_TINT");
        assert!(tint.x > tint.y && tint.y > tint.z && tint.z > 0.6);
        // Cast shade leaves a tenth of the sunlit highlight.
        let (_, limit) = shader
            .split_once("const HAIR_LIMIT: vec2<f32> = vec2<f32>(")
            .unwrap();
        let limit = numbers(limit.split_once(')').unwrap().0);
        assert!(limit[0] > 0. && limit[0] <= 0.1 * limit[1] && limit[1] <= 1.2);
        assert!(shader.contains("mix(HAIR_LIMIT.x, HAIR_LIMIT.y, sunlight)"));
    }

    #[test]
    fn skin_scatter_warms_only_the_terminator_without_washing_out() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("let d = saturate(abs(diffuse - 0.08) / (2.0 * width));"));
        assert!(shader.contains("return (1.0 - d * d) * (1.0 - d * d);"));
        let luma = shader_vec3("LUMA");
        assert!((luma.element_sum() - 1.).abs() < 1e-4);
        let (add, tint) = (shader_vec3("SCATTER_ADD"), shader_vec3("SCATTER_TINT"));
        // Warm means red over green over blue, near constant luminance.
        assert!(add.x > add.y && add.y > add.z && add.z >= 0.);
        assert!(tint.x > 1. && tint.x > tint.y && tint.y > tint.z);
        assert!((tint.dot(luma) - 1.).abs() < 0.03);
        for style in 0..3 {
            let width = shader_vec3("SCATTER_WIDTH")[style];
            let gain = shader_vec3("SCATTER_GAIN")[style];
            let band = |diffuse: f32| {
                let d = ((diffuse - 0.08).abs() / (2. * width)).clamp(0., 1.);
                (1. - d * d).powi(2)
            };
            assert_eq!(band(0.08), 1.);
            for step in -100..=100 {
                let diffuse = step as f32 / 100.;
                assert!((0. ..=1.).contains(&band(diffuse)));
                if !(-0.6..0.7).contains(&diffuse) {
                    assert_eq!(band(diffuse), 0., "{style} {diffuse}");
                }
            }
            assert!((gain * add).dot(luma) < 0.1, "{style}");
        }
    }

    /// Mirror of the per-lamp weight in `lantern_scattered`: wrap, then scatter band.
    fn lamp_weight(facing: f32) -> (f32, f32) {
        let source = include_str!("lantern.wgsl");
        let center = source_f32(source, "LAMP_SCATTER_CENTER_COS");
        let reach = source_f32(source, "LAMP_SCATTER_REACH_COS");
        let d = ((facing - center).abs() / reach).clamp(0., 1.);
        ((0.38 + 0.62 * facing).max(0.), (1. - d * d).powi(2))
    }

    #[test]
    fn lamp_scatter_warms_skin_at_the_terminator_and_stays_bounded() {
        let add = shader_vec3("SCATTER_ADD");
        let luma = shader_vec3("LUMA");
        for style in 0..3 {
            let scatter = add * shader_vec3("SCATTER_GAIN")[style];
            let mut last = Vec3::ZERO;
            for step in -1000..=1000 {
                let facing = step as f32 / 1000.;
                let (wrap, band) = lamp_weight(facing);
                let weight = Vec3::splat(wrap) + scatter * band;
                assert!(weight.is_finite() && (0. ..=1.).contains(&band));
                // Never brighter than a surface that faces the lamp squarely.
                assert!(weight.max_element() <= 1. + 1e-6, "{style} {facing}");
                // Turning toward a lamp never darkens skin, so no ring can form.
                assert!(weight.cmpge(last - 1e-6).all(), "{style} {facing}");
                if wrap == 0. {
                    assert_eq!(weight, Vec3::ZERO, "{style} {facing}");
                }
                if facing >= 0.5 {
                    assert!(band < 1e-6, "{style} {facing}");
                }
                last = weight;
            }
            // Visibly warm where the light grazes, without washing it out.
            let (wrap, band) = lamp_weight(-0.05);
            assert_eq!(band, 1.);
            let warm = Vec3::splat(wrap) + scatter * band;
            assert!(warm.x > 1.2 * warm.z && warm.x > warm.y && warm.y > warm.z);
            assert!(warm.dot(luma) < 1.3 * wrap, "{style}");
        }
    }

    #[test]
    fn silk_wesl_parses_with_shared_shader_modules() {
        // Bevy returns an empty import list if the WESL translation unit fails to parse.
        let shader = shaders::embedded(&SILK);
        assert!(!shader.imports.is_empty());
    }

    #[test]
    fn sheen_fades_continuously_at_both_poles() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("let coherence = smoothstep(0.0, 0.08, projected);"));
        assert!(shader.contains("return coherence * band * schlick"));
        for pole in [Vec3::Y, Vec3::NEG_Y] {
            for tilt in [0., -0.12, 0.12] {
                for axis in [Vec3::X, Vec3::Z] {
                    for step in -100..=100 {
                        let n = (pole + axis * (step as f32 * 1e-6)).normalize();
                        let tangent = Vec3::Y - n * n.y;
                        let projected = tangent.length();
                        let strand = tangent / projected.max(1e-5) + n * tilt;
                        let th = strand.dot(Vec3::ONE.normalize()) / strand.length().max(1e-5);
                        let t = (projected / 0.08).clamp(0., 1.);
                        let band = t * t * (3. - 2. * t) * (1. - th * th).max(0.).sqrt();
                        assert!(th.is_finite() && (0.0..=5e-6).contains(&band));
                    }
                }
            }
        }
    }

    #[test]
    fn lamps_reject_dark_and_out_of_range_before_normalization() {
        let silk = include_str!("silk.wesl");
        let gleam = include_str!("gleam.wgsl");
        // World links lantern with gleam, while the avatar links it with silk.
        for source in [silk, gleam] {
            assert!(source.contains("return d2 * lamp_color_inv_sq.w < 1.0 && any(lamp_color_inv_sq.rgb != vec3<f32>(0.0));"));
        }
        for source in [
            include_str!("lantern.wgsl"),
            silk.split_once("fn lamp_specular(").unwrap().1,
        ] {
            let before_light = source.split_once("inverseSqrt").unwrap().0;
            let guard = before_light
                .split_once("if !lamp_in_range(d2, lamp.color_inverse_square_range)")
                .unwrap()
                .1;
            assert!(
                guard
                    .split_once("let falloff")
                    .unwrap()
                    .0
                    .contains("continue;")
            );
        }
        let active = |d2: f32, rgb: Vec3| d2 * 0.25 < 1. && rgb != Vec3::ZERO;
        assert!(active(4_f32.next_down(), Vec3::X));
        assert!(!active(4., Vec3::X));
        assert!(!active(5., Vec3::Y));
        assert!(!active(0., Vec3::ZERO));
    }

    #[test]
    fn lamp_scatter_shares_the_lantern_walk_and_only_reaches_skin() {
        let lantern = include_str!("lantern.wgsl").replace("\r\n", "\n");
        // One walk for everyone. World callers keep the signature and scatter nothing.
        assert_eq!(lantern.matches("for (").count(), 1);
        assert!(lantern.contains(
            "@if(!PREPASS_PIPELINE)\nfn lantern(pixel: vec2<f32>, point: vec3<f32>, normal: vec3<f32>) -> vec3<f32> {\n    return lantern_scattered(pixel, point, normal, vec3<f32>(0.0));"
        ));
        assert!(lantern.contains("@if(!PREPASS_PIPELINE)\nfn lantern_scattered("));
        for line in [
            "let d = saturate(abs(facing - LAMP_SCATTER_CENTER_COS) / LAMP_SCATTER_REACH_COS);",
            "return (1.0 - d * d) * (1.0 - d * d);",
            "let wrap = max(0.0, 0.38 + 0.62 * facing);",
            "* (wrap + scatter * lamp_scatter_band(facing));",
        ] {
            assert_eq!(lantern.matches(line).count(), 1, "{line}");
        }
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        assert!(shader.contains(
            "var lamp_scatter = vec3<f32>(0.0);\n    if silk.kind == FACE || silk.kind == SKIN {\n        lamp_scatter = SCATTER_ADD * SCATTER_GAIN[style] * ao_tint;\n    }\n"
        ));
        assert_eq!(shader.matches("lamp_scatter =").count(), 2);
    }

    #[test]
    fn rim_separates_surfaces_and_stays_finite_in_every_hour_and_weather() {
        use elnath_sim::{TimeOfDay::*, Weather::*, WorldClock};
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("const RIM_LIMIT: f32 = 0.70;"));
        let rows = rim_rows();
        assert_eq!(rows.len(), 11);
        for (names, [gain, start, falloff, tint]) in &rows {
            for name in names.iter().filter(|name| **name != "default") {
                assert!(shader.contains(&format!("const {name}: u32 = ")), "{name}");
            }
            assert!((0. ..=1.).contains(gain) && (0. ..=1.).contains(tint));
            assert!(*start > 0.5 && *falloff > 0.1 && start + falloff < 1.);
        }
        let surfaces = ["HAIR", "SKIN", "CLOTH", "LEATHER", "METAL", "FACE", "IRIS"];
        for (i, a) in surfaces.iter().enumerate() {
            for b in &surfaces[i + 1..] {
                assert_ne!(rim_row(a), rim_row(b), "{a} {b}");
            }
        }
        // Painted features stay well below every body surface.
        for painted in ["FACE", "IRIS", "SCLERA", "LASH", "DETAIL"] {
            for body in ["HAIR", "SKIN", "CLOTH", "LACE", "METAL", "default"] {
                assert!(
                    rim_row(painted)[0] * 3. < rim_row(body)[0],
                    "{painted} {body}"
                );
            }
        }
        for time in [Dawn, Morning, Midday, Dusk, Night] {
            for weather in [Clear, Breeze, Rain, Storm] {
                let rim = crate::scenery::RimLight::at(WorldClock {
                    day: 0,
                    second_of_day: 0,
                    time,
                    weather,
                });
                for (light, style) in [rim.fill, rim.key]
                    .into_iter()
                    .flat_map(|light| shader_vec3("RIM_GAIN").to_array().map(|s| (light, s)))
                {
                    // Before the clamp, on a black surface.
                    let glow = light * style;
                    assert!(glow.is_finite() && glow.min_element() >= 0.);
                    let hair = (glow * rim_row("HAIR")[0]).max_element();
                    assert!(hair < 2.1, "{time:?} {weather:?} {hair}");
                    let face = (glow * rim_row("FACE")[0]).max_element();
                    assert!(face < 0.4, "{time:?} {weather:?} {face}");
                }
            }
        }
    }

    #[test]
    fn semi_pbr_excludes_eyes_lashes_and_details() {
        let shader = include_str!("silk.wesl");
        let (_, rest) = shader.split_once("let semi_pbr = ").unwrap();
        let rule = rest.split_once(';').unwrap().0;
        let terms: Vec<_> = rule.split("&&").map(str::trim).collect();
        assert_eq!(
            terms,
            [
                "silk.style != ZZZ",
                "silk.kind != IRIS",
                "silk.kind != SCLERA",
                "silk.kind != LASH",
                "silk.kind != DETAIL",
                "(silk.kind != HAIR || silk.style == ENDFIELD)",
            ]
        );
    }

    #[test]
    fn silk_uniform_size_is_unchanged_by_style_and_wetness() {
        use bevy::render::render_resource::ShaderType;
        let shader = include_str!("silk.wesl");
        let (_, rest) = shader.split_once("struct Silk {").unwrap();
        let fields: Vec<(&str, &str)> = rest
            .split_once('}')
            .unwrap()
            .0
            .lines()
            .filter_map(|line| line.trim().split_once(','))
            .map(|(field, _)| field.split_once(": ").unwrap())
            .collect();
        // Uniform layout rules for the types this struct uses.
        let layout = |skip: &str| {
            let mut at = 0_u64;
            let mut offsets = std::collections::HashMap::new();
            for (name, kind) in fields.iter().filter(|(name, _)| *name != skip) {
                let (align, size) = match *kind {
                    "u32" | "f32" => (4, 4),
                    "vec2<f32>" => (8, 8),
                    "vec3<f32>" => (16, 12),
                    "vec4<f32>" => (16, 16),
                    other => panic!("{other}"),
                };
                at = at.next_multiple_of(align);
                offsets.insert(*name, at);
                at += size;
            }
            (at.next_multiple_of(16), offsets)
        };
        let (size, offsets) = layout("");
        assert_eq!(size, 192);
        // Both sit in padding, so no other field moves without them.
        for (field, at) in [("style", 120), ("wet", 124)] {
            assert_eq!(offsets[field], at);
        }
        let (before, mut kept) = layout("wet");
        assert_eq!(before, 192);
        kept.insert("wet", 124);
        assert_eq!(offsets, kept);
        // The struct Bevy derives for the buffer upload agrees with the shader.
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            size
        );
    }

    fn spawn_yura_portrait(
        world: &mut World,
    ) -> (Entity, std::collections::HashMap<String, [Entity; 2]>) {
        use bevy::gltf::gltf::{Gltf, material::AlphaMode};

        let vrm = Gltf::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/avatars/yura.vrm"),
        )
        .unwrap();
        let root = world
            .spawn((
                CustomAvatar,
                crate::avatar::YURA.id,
                EffectiveExpressionWeights::default(),
            ))
            .id();
        let external = world.spawn(CustomAvatar).id();
        let mut parts = std::collections::HashMap::new();
        // Exercise dress with the opaque MToon primitives as named in the real GLB.
        for mesh in vrm.meshes() {
            for primitive in mesh.primitives() {
                let material = primitive.material();
                let Some(name @ ("CS.face" | "CS.iris" | "CS.sclera" | "CS.Teeth.ivory")) =
                    material.name()
                else {
                    continue;
                };
                assert_eq!(material.alpha_mode(), AlphaMode::Opaque);
                let mtoon = material.extension_value("VRMC_materials_mtoon").unwrap();
                assert!(mtoon.get("shadingShiftTexture").is_none());
                let handle = world
                    .resource_mut::<Assets<MToonMaterial>>()
                    .add(MToonMaterial::default());
                let mesh_name = mesh.name().unwrap();
                let pair = [root, external].map(|parent| {
                    world
                        .spawn((
                            ChildOf(parent),
                            GltfMaterialName(name.into()),
                            GltfMeshName(mesh_name.into()),
                            Mesh3d::default(),
                            SkinnedMesh::default(),
                            MeshMaterial3d(handle.clone()),
                        ))
                        .id()
                });
                assert!(parts.insert(mesh_name.to_owned(), pair).is_none());
            }
        }
        assert_eq!(parts.len(), 8); // Face, two irises, four sclera/socket meshes and teeth.
        (root, parts)
    }

    fn dressed(app: &App, entity: Entity) -> &Silk {
        let handle = app.world().get::<MeshMaterial3d<Silk>>(entity).unwrap();
        app.world()
            .resource::<Assets<Silk>>()
            .get(&handle.0)
            .unwrap()
    }

    #[test]
    fn shipped_yura_binds_shared_maps_only_to_the_bundled_rig() {
        use bevy::render::render_resource::TextureFormat;
        let mut app = dressing_app();
        let (root, parts) = spawn_yura_portrait(app.world_mut());
        app.update();
        let images = app.world().resource::<Assets<Image>>();
        assert_eq!(images.len(), 2);
        for &[_, other] in parts.values() {
            let local = dressed(&app, other);
            assert_eq!(local.has_sweep, 0);
            assert!(local.sweep.is_none());
        }
        let face = dressed(&app, parts["CS_Master_Female_Welded_Skin.CS.face"][0]);
        assert_eq!((face.kind, face.has_sweep), (FACE, 3));
        let face_map = face.sweep.clone().unwrap();
        assert_eq!(
            images.get(&face_map).unwrap().texture_descriptor.format,
            TextureFormat::Rgba8UnormSrgb
        );
        let irises = ["CS_Iris_L.CS.iris", "CS_Iris_R.CS.iris"].map(|name| parts[name][0]);
        let maps = irises.map(|eye| {
            let iris = dressed(&app, eye);
            assert_eq!((iris.kind, iris.has_sweep), (IRIS, 1));
            iris.sweep.clone().unwrap()
        });
        assert_eq!(maps[0], maps[1]);
        assert_eq!(
            images.get(&maps[0]).unwrap().texture_descriptor.format,
            TextureFormat::Rgba8Unorm
        );

        // A later spawn (including a head-only copy with just a primitive name)
        // must not decode or allocate either sheet again.
        let world = app.world_mut();
        let source = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let [later_face, later_iris] = [("CS.face", "Face"), ("CS.iris", "Iris.Left/VrmHeadOnly")]
            .map(|(paint, name)| {
                world
                    .spawn((
                        ChildOf(root),
                        GltfMaterialName(paint.into()),
                        Name::new(name),
                        Mesh3d::default(),
                        SkinnedMesh::default(),
                        MeshMaterial3d(source.clone()),
                    ))
                    .id()
            });
        app.update();
        assert_eq!(app.world().resource::<Assets<Image>>().len(), 2);
        assert_eq!(dressed(&app, later_face).sweep.as_ref(), Some(&face_map));
        assert_eq!(dressed(&app, later_iris).sweep.as_ref(), Some(&maps[0]));
        assert!(matches!(
            app.world().get::<Portrait>(later_iris).unwrap().side,
            Some(EyeSide::Left)
        ));
    }

    #[test]
    fn a_name_with_both_sides_keeps_the_average_of_both_eyes() {
        for (name, side) in [
            ("CS_Iris_L.CS.iris", Some(EyeSide::Left)),
            ("CS_Iris_R.CS.iris", Some(EyeSide::Right)),
            ("eye left", Some(EyeSide::Left)),
            ("Eyes_L_R", Some(EyeSide::Both)),
            ("Eyes_R_L", Some(EyeSide::Both)),
            ("Right-Left/iris", Some(EyeSide::Both)),
            ("Lash_Rim", None),
        ] {
            assert_eq!(EyeSide::from_name(name), side, "{name}");
        }
    }

    #[test]
    fn a_combined_mesh_name_outranks_a_one_sided_primitive_name() {
        let mut app = dressing_app();
        app.add_systems(PostUpdate, paint_expression.after(dress));
        let (root, _) = spawn_yura_portrait(app.world_mut());
        let world = app.world_mut();
        let source = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        // A mesh name with no side still lets the primitive decide.
        let cases = [
            ("Eyes_L_R", EyeSide::Both, 0.5),
            ("Eyes", EyeSide::Left, 1.),
        ];
        let eyes = cases.map(|(mesh, ..)| {
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName("CS.iris".into()),
                    GltfMeshName(mesh.into()),
                    Name::new("Iris.Left"),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(source.clone()),
                ))
                .id()
        });
        app.update();
        let mut weights = app
            .world_mut()
            .get_mut::<EffectiveExpressionWeights>(root)
            .unwrap();
        weights.0.clear();
        weights.0.insert("blinkLeft".into(), 1.);
        app.update();
        for (eye, (mesh, side, blink)) in eyes.into_iter().zip(cases) {
            let portrait = app.world().get::<Portrait>(eye).unwrap();
            assert_eq!(portrait.side, Some(side), "{mesh}");
            assert_eq!(dressed(&app, eye).expression.y, blink, "{mesh}");
        }
    }

    #[test]
    fn shipped_yura_winks_without_shading_teeth_or_the_open_eye() {
        let mut app = dressing_app();
        app.add_systems(PostUpdate, paint_expression.after(dress));
        let (root, parts) = spawn_yura_portrait(app.world_mut());
        app.update();
        let irises = ["CS_Iris_L.CS.iris", "CS_Iris_R.CS.iris"].map(|name| parts[name][0]);
        let teeth = parts["CS_UpperTeeth.CS.Teeth.ivory"][0];
        let neutral = dressed(&app, teeth).clone();
        assert_eq!((neutral.kind, neutral.expression), (DETAIL, Vec4::ZERO));
        assert!(app.world().get::<Portrait>(teeth).is_none());
        let sclera = ["CS_Sclera_L.CS.sclera", "CS_Sclera_R.CS.sclera"].map(|name| parts[name][0]);
        let sockets =
            ["CS_EyeSocket_L.CS.sclera", "CS_EyeSocket_R.CS.sclera"].map(|name| parts[name][0]);
        for (key, expected) in [
            ("blinkLeft", [1., 0.]),
            ("blinkRight", [0., 1.]),
            ("blink", [1., 1.]),
        ] {
            let mut weights = app
                .world_mut()
                .get_mut::<EffectiveExpressionWeights>(root)
                .unwrap();
            weights.0.clear();
            weights.0.insert(key.into(), 1.);
            app.update();
            assert_eq!(dressed(&app, teeth), &neutral, "{key}");
            for eyes in [irises, sclera, sockets] {
                for (eye, closed) in eyes.into_iter().zip(expected) {
                    let blink = dressed(&app, eye).expression.y;
                    assert_eq!(blink, closed, "{key}");
                    let (base, glint) = eval_iris(blink, 0.5);
                    if closed == 0. {
                        assert_eq!((base, glint), (1., 1.));
                    } else {
                        assert!(base < 1. && glint == 0.);
                    }
                }
            }
        }
    }

    #[test]
    fn custom_irises_share_linear_hdmf_without_changing_paint_or_aster() {
        use bevy::render::render_resource::TextureFormat;
        let mut app = dressing_app();
        let world = app.world_mut();
        let mut images = world.resource_mut::<Assets<Image>>();
        let paint = images.add(Image::default());
        let mut packed = Image::default();
        packed.texture_descriptor.format = TextureFormat::Rgba8UnormSrgb;
        packed.data = Some(vec![42, 128, 230, 255]);
        let map = images.add(packed);
        let custom = world.spawn(CustomAvatar).id();
        let aster = world.spawn(Aster).id();
        let [left, right, plain, bundled] = [
            (custom, "Eye.IRIS.001", Some(map.clone())),
            (custom, "iris", Some(map.clone())),
            (custom, "iris", None),
            (aster, "iris", Some(map.clone())),
        ]
        .map(|(root, name, sweep)| {
            let handle = world
                .resource_mut::<Assets<MToonMaterial>>()
                .add(MToonMaterial {
                    base_color_texture: Some(paint.clone()),
                    shading_shift_texture: sweep,
                    ..default()
                });
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName(name.into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        });
        app.update();
        let world = app.world();
        let silk = |entity| {
            let handle = world.get::<MeshMaterial3d<Silk>>(entity).unwrap();
            let part = world.resource::<Assets<Silk>>().get(&handle.0).unwrap();
            assert_eq!(part.kind, IRIS);
            assert_eq!(part.paint.as_ref(), Some(&paint));
            part
        };
        assert_eq!((silk(left).custom, silk(left).has_sweep), (1, 1));
        assert_eq!(silk(left).sweep, silk(right).sweep);
        let images = world.resource::<Assets<Image>>();
        let data = images.get(silk(left).sweep.as_ref().unwrap()).unwrap();
        let original = images.get(&map).unwrap();
        assert_eq!(data.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        assert_eq!(data.data, original.data);
        assert!(original.texture_descriptor.format.is_srgb());
        assert_eq!((silk(plain).custom, silk(plain).has_sweep), (1, 0));
        assert!(silk(plain).sweep.is_none());
        assert_eq!(silk(bundled).custom, 0);
        assert_eq!(silk(bundled).sweep.as_ref(), Some(&map));
        assert!(world.get::<Portrait>(bundled).is_some());
    }

    #[test]
    fn linear_data_map_reuses_data_images_and_skips_missing_maps() {
        let mut images = Assets::<Image>::default();
        let mut maps = LinearMaps::default();
        let mut image = Image::default();
        image.texture_descriptor.format = bevy::render::render_resource::TextureFormat::Rgba8Unorm;
        let handle = images.add(image);
        assert_eq!(
            maps.linear_data_map(&mut images, &handle),
            Some(handle.clone())
        );
        assert_eq!(maps.linear_data_map(&mut images, &Handle::default()), None);
        // Neither case may pin its source.
        assert!(maps.0.is_empty());
    }

    fn srgb_map() -> Image {
        let mut map = Image::default();
        map.texture_descriptor.format =
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb;
        map.data = Some(vec![42, 128, 230, 255]);
        map
    }

    fn spawn_mapped(app: &mut App, root: Entity, name: &str, map: &Handle<Image>) -> Entity {
        let world = app.world_mut();
        let handle = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial {
                shading_shift_texture: Some(map.clone()),
                ..default()
            });
        world
            .spawn((
                ChildOf(root),
                GltfMaterialName(name.into()),
                Mesh3d::default(),
                SkinnedMesh::default(),
                MeshMaterial3d(handle),
            ))
            .id()
    }

    fn assert_linear_copy(app: &App, part: Entity, source: &Handle<Image>) -> Handle<Image> {
        use bevy::render::render_resource::TextureFormat;
        let silk = dressed(app, part);
        assert_eq!(silk.has_sweep, SWEEP_PRESENT);
        let sweep = silk.sweep.clone().unwrap();
        assert_ne!(&sweep, source);
        let images = app.world().resource::<Assets<Image>>();
        let (copy, original) = (images.get(&sweep).unwrap(), images.get(source).unwrap());
        assert_eq!(copy.texture_descriptor.format, TextureFormat::Rgba8Unorm);
        assert_eq!(
            original.texture_descriptor.format,
            TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(copy.data, original.data);
        assert_eq!(original.data, srgb_map().data);
        sweep
    }

    #[test]
    fn external_face_maps_load_linear_and_shipped_ones_keep_their_srgb_encoding() {
        let mut app = dressing_app();
        let map = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(srgb_map());
        let external = app.world_mut().spawn(CustomAvatar).id();
        let face = spawn_mapped(&mut app, external, "CS.face", &map);
        // `generate_textures.py` and `generate_yura_face_maps.py` encode as sRGB.
        let shipped: Vec<_> = crate::avatar::SHIPPED_AVATARS
            .iter()
            .map(|avatar| {
                let root = app.world_mut().spawn((CustomAvatar, avatar.id)).id();
                spawn_mapped(&mut app, root, "face", &map)
            })
            .collect();
        app.update();
        assert_eq!(dressed(&app, face).kind, FACE);
        assert_linear_copy(&app, face, &map);
        for face in shipped {
            assert_eq!(dressed(&app, face).sweep.as_ref(), Some(&map));
        }
    }

    #[test]
    fn the_bare_traveler_file_keeps_its_srgb_face_map_and_a_copy_does_not() {
        use crate::avatar::{DressingRoom, Shipped, register_from};
        use bevy::ecs::system::RunSystemOnce;
        use bevy_vrm1::prelude::{VrmHandle, VrmaAsset};
        use std::path::Path;

        let public = Path::new("../../assets/avatars");
        let bare = public.join("traveler.vrm");
        let dir = std::env::temp_dir().join(format!("elnath-face-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("traveler.vrm");
        std::fs::copy(&bare, &copy).unwrap();
        for (file, keeps_srgb) in [(&bare, true), (&copy, false)] {
            let mut app = dressing_app();
            register_from(&mut app, public, Some(file), None);
            app.add_plugins((
                bevy::app::TaskPoolPlugin::default(),
                bevy::asset::AssetPlugin::default(),
            ))
            .init_asset::<bevy::gltf::Gltf>()
            .init_asset::<VrmaAsset>()
            .init_asset::<Mesh>();
            let world = app.world_mut();
            let actor = world.spawn_empty().id();
            let primitives =
                crate::fallback::Avatars::new(&mut Assets::default(), &mut Assets::default());
            world
                .run_system_once(move |mut commands: Commands, room: DressingRoom| {
                    room.dress(&mut commands, actor, actor, None, &primitives);
                })
                .unwrap();
            let root = world
                .query_filtered::<Entity, With<VrmHandle>>()
                .single(world)
                .unwrap();
            // Either way the rig stays local, so reports keep its nodes private.
            assert!(world.get::<ShippedId>(root).is_none());
            assert!(world.get::<Shipped>(root).is_none());
            let map = world.resource_mut::<Assets<Image>>().add(srgb_map());
            let face = spawn_mapped(&mut app, root, "face", &map);
            let iris = spawn_mapped(&mut app, root, "iris", &map);
            app.update();
            assert_eq!(dressed(&app, face).kind, FACE);
            if keeps_srgb {
                assert_eq!(dressed(&app, face).has_sweep, SWEEP_PRESENT);
                assert_eq!(dressed(&app, face).sweep.as_ref(), Some(&map));
            } else {
                assert_linear_copy(&app, face, &map);
            }
            // Only the face is exempt.
            assert_linear_copy(&app, iris, &map);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn maps_still_decoding_at_dress_time_are_filled_in_once_loaded() {
        for (name, kind) in [("iris", IRIS), ("face", FACE)] {
            let mut app = dressing_app();
            let map = app.world().resource::<Assets<Image>>().reserve_handle();
            let root = app.world_mut().spawn(CustomAvatar).id();
            let part = spawn_mapped(&mut app, root, name, &map);
            for _ in 0..2 {
                app.update();
                let wait = app.world().get::<PendingLinearSweep>(part).unwrap();
                assert_eq!((&wait.source, wait.kind), (&map, kind));
                assert_eq!(dressed(&app, part).kind, kind);
                assert_eq!(dressed(&app, part).has_sweep, 0);
                assert!(dressed(&app, part).sweep.is_none());
            }
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .insert(&map, srgb_map())
                .unwrap();
            app.update();
            assert!(app.world().get::<PendingLinearSweep>(part).is_none());
            assert_linear_copy(&app, part, &map);
        }
    }

    #[test]
    fn avatars_sharing_a_map_share_one_linear_copy_across_frames() {
        let mut app = dressing_app();
        let map = app.world().resource::<Assets<Image>>().reserve_handle();
        let spawn = |app: &mut App, name: &str| {
            let root = app.world_mut().spawn(CustomAvatar).id();
            spawn_mapped(app, root, name, &map)
        };
        // Two parts wait for the decode. Two more arrive on later frames.
        let mut parts = vec![spawn(&mut app, "iris"), spawn(&mut app, "face")];
        app.update();
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .insert(&map, srgb_map())
            .unwrap();
        app.update();
        for name in ["iris", "face"] {
            parts.push(spawn(&mut app, name));
            app.update();
        }
        let copies: Vec<_> = parts
            .iter()
            .map(|part| assert_linear_copy(&app, *part, &map).id())
            .collect();
        assert!(copies.iter().all(|id| *id == copies[0]));
        // The source and its one copy.
        assert_eq!(app.world().resource::<Assets<Image>>().len(), 2);
    }

    #[test]
    fn unloading_a_source_map_evicts_its_linear_copy() {
        let mut app = App::new();
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Image>()
        .init_resource::<LinearMaps>()
        .add_systems(PostUpdate, forget_linear_maps);
        let [gone, kept] = [(); 2].map(|()| {
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .add(srgb_map())
        });
        app.world_mut()
            .resource_scope(|world, mut maps: Mut<LinearMaps>| {
                let mut images = world.resource_mut::<Assets<Image>>();
                for source in [&gone, &kept] {
                    maps.linear_data_map(&mut images, source).unwrap();
                }
            });
        app.update();
        assert_eq!(app.world().resource::<LinearMaps>().0.len(), 2);
        // The cache holds no handle to the source, so dropping it unloads both.
        let id = gone.id();
        drop(gone);
        for _ in 0..3 {
            app.update();
        }
        let maps = &app.world().resource::<LinearMaps>().0;
        assert!(!maps.contains_key(&id));
        assert!(maps.contains_key(&kept.id()));
        assert_eq!(app.world().resource::<Assets<Image>>().len(), 2);
    }

    #[test]
    fn a_map_that_fails_to_load_stops_waiting_and_stays_unmapped() {
        let mut app = dressing_app();
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ))
        .init_asset::<Image>();
        let map = app
            .world()
            .resource::<AssetServer>()
            .load::<Image>("no-such-folder/no-such-map.png");
        let root = app.world_mut().spawn(CustomAvatar).id();
        let part = spawn_mapped(&mut app, root, "iris", &map);
        app.update();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().get::<PendingLinearSweep>(part).is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "still waiting on a failed load"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.update();
        }
        assert!(
            app.world()
                .resource::<AssetServer>()
                .load_state(&map)
                .is_failed()
        );
        assert_eq!(dressed(&app, part).has_sweep, 0);
        assert!(dressed(&app, part).sweep.is_none());
    }

    #[test]
    fn custom_faces_forward_optional_sweep_and_material_width_to_silk() {
        let mut app = dressing_app();
        let mut map = Image::default();
        map.texture_descriptor.format = bevy::render::render_resource::TextureFormat::Rgba8Unorm;
        let map = app.world_mut().resource_mut::<Assets<Image>>().add(map);
        let cases = [(Some(map), 0.00035), (None, 0.0008)];
        let parts = cases.clone().map(|(texture, width)| {
            let world = app.world_mut();
            let root = world.spawn(CustomAvatar).id();
            let mut source = MToonMaterial {
                shading_shift_texture: texture,
                ..default()
            };
            source.outline.mode = OutlineWidthMode::WorldCoordinates;
            source.outline.width_factor = width;
            let handle = world.resource_mut::<Assets<MToonMaterial>>().add(source);
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName("face".into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        });
        app.update();
        let world = app.world();
        let silk = |e| {
            let handle = world.get::<MeshMaterial3d<Silk>>(e).unwrap();
            world.resource::<Assets<Silk>>().get(&handle.0).unwrap()
        };
        for (part, (texture, width)) in parts.into_iter().zip(cases) {
            assert_eq!(silk(part).kind, FACE);
            assert_eq!(silk(part).has_sweep, u32::from(texture.is_some()));
            assert_eq!(silk(part).sweep, texture);
            let hull = world.get::<Children>(part).unwrap()[0];
            assert_eq!(silk(hull).kind, HULL);
            assert_eq!(silk(hull).outline_width_m, width);
        }
    }

    #[test]
    fn exported_materials_resolve_surface_outline_fabric_and_scalp() {
        use crate::motion_qa::scalp::Role;
        let cotton = Vec4::new(0., 0.75, 0.35, 160.);
        let sole = Vec4::new(0., 0.62, 0., 90.);
        let tights = Vec4::new(30., 0.35, 0.6, 220.);
        for (name, expected, outline, weave) in [
            ("Seraphina_Face", FACE, true, Vec4::ZERO),
            ("Seraphina_Face.001", FACE, true, Vec4::ZERO),
            ("M_Skin_Body", SKIN, true, Vec4::ZERO),
            ("Mat_Iris_L", IRIS, false, Vec4::ZERO),
            ("Eyes-Sclera Right_001", SCLERA, false, Vec4::ZERO),
            ("M/Lash Lower", LASH, false, Vec4::ZERO),
            ("Mat Brow-R", LASH, false, Vec4::ZERO),
            ("Seraphina_Hair_Back", HAIR, true, Vec4::ZERO),
            ("Dress_Silk", SATIN, true, Vec4::new(0., 0.25, 0.9, 180.)),
            ("M-Blouse_001", CLOTH, true, cotton),
            ("Silhouette/Skirt", CLOTH, true, cotton),
            ("M Jacket Wool", CLOTH, true, Vec4::new(0., 0.9, 0.85, 0.)),
            ("Dress-Velvet", CLOTH, true, Vec4::new(0., 0.85, 1., 0.)),
            ("Boot_Sole", LEATHER, true, sole),
            ("Sole-Boot_001", LEATHER, true, sole),
            ("Sole_Gold", JEWEL, false, Vec4::ZERO),
            ("Jewel-Sole", JEWEL, false, Vec4::ZERO),
            ("Teeth_Upper", DETAIL, false, Vec4::ZERO),
            ("Tights/Teeth Ivory", DETAIL, false, Vec4::ZERO),
            ("SheerTights/Teeth", DETAIL, false, Vec4::ZERO),
            ("M_Hosiery-Skin", TIGHTS, true, tights),
            ("SheerTights", TIGHTS, true, tights),
            ("BlackHosiery_01", TIGHTS, true, tights),
            ("Chair_Faceless", 0, true, Vec4::ZERO),
        ] {
            assert_eq!(custom_surface(name), (expected, outline), "{name}");
            assert_eq!(fabric(name, expected), weave, "{name}");
        }
        assert_eq!(scalp_role("Seraphina_Hair_Back", Some(HAIR)), Role::Cover);
        for (name, expected) in [
            ("Seraphina_Face.001", "face"),
            ("M_Skin_Body_001", "skin"),
            ("Mat_Iris_L", "iris"),
            ("Seraphina_Hair_Back", "hair"),
            ("Seraphina-Jacket/Primary_001", "primary"),
        ] {
            assert_eq!(paint_name(name), expected);
        }
        assert_eq!(scalp_role("Fringe", Some(HAIR)), Role::Cover);
        assert_eq!(scalp_role("Hair_Back", Some(TIGHTS)), Role::Other);
        assert_eq!(scalp_role("SheerTights.hair", Some(HAIR)), Role::Other);
        assert_eq!(scalp_role("Hair_BlackHosiery", Some(HAIR)), Role::Other);
        assert_eq!(scalp_role("Fringe", None), Role::Other);
        assert_eq!(scalp_role("M_Concha_001", Some(SKIN)), Role::Other);
    }

    #[test]
    fn external_garment_names_resolve_without_outranking_anatomy() {
        use crate::motion_qa::scalp::Role;
        let leather = Vec4::new(0., 0.35, 0., 90.);
        let metal = Vec4::new(0., 0.27, 0.7, 140.);
        let satin = Vec4::new(0., 0.25, 0.9, 180.);
        let cloth = Vec4::new(0., 0.75, 0.35, 160.);
        let garments = [
            ("Textile.Boots", LEATHER, true, leather),
            ("CS / Pewter", METAL, true, metal),
            ("CS / Pearl", JEWEL, false, Vec4::ZERO),
            ("B01 | Pearl accents", JEWEL, false, Vec4::ZERO),
            ("Textile.Ribbon", SATIN, true, satin),
            ("CS / Bow", SATIN, true, satin),
            ("CS / Pique", CLOTH, true, cloth),
            ("CS / Lower", CLOTH, true, cloth),
            ("CS / Crease", CLOTH, true, cloth),
            ("CS / BaseLayer", CLOTH, true, cloth),
            ("CS / BaseTrim", CLOTH, true, cloth),
        ];
        for (name, kind, outline, weave) in garments {
            for name in [name.to_owned(), format!("{name}.001"), name.to_uppercase()] {
                assert_eq!(custom_surface(&name), (kind, outline), "{name}");
                assert_eq!(fabric(&name, kind), weave, "{name}");
                assert_eq!(scalp_role(&name, Some(kind)), Role::Other, "{name}");
            }
        }
        assert_eq!(custom_surface("B01|Pearl"), (JEWEL, false));
        for name in ["CS / Lower_L", "CS_Crease_R", "cs_lower_left.001"] {
            assert_eq!(custom_surface(name), (CLOTH, true), "{name}");
        }

        // Boots stay clothing under a hair prefix, but may paint headgear like `boot`.
        for (name, role) in [
            ("Hair.Boot.leather", Role::Other),
            ("Hair.Boots.leather", Role::Other),
            ("headgear.boot", Role::Cover),
            ("headgear.boots", Role::Cover),
        ] {
            assert_eq!(scalp_role(name, Some(LEATHER)), role, "{name}");
        }

        for (name, kind) in [
            ("lower_lash", LASH),
            ("Lash Lower", LASH),
            ("brow_crease", LASH),
            ("eyelid_crease", FACE),
            ("Lower_Eyelid", FACE),
            ("face_crease", FACE),
            ("crease_skin", SKIN),
            ("iris_lower", IRIS),
            ("sclera_lower", SCLERA),
            ("lower_teeth", DETAIL),
            ("lower_lip", DETAIL),
            ("hair_lower", HAIR),
            ("Hair Ribbon", HAIR),
            ("tights_lower", TIGHTS),
            ("hosiery_crease", TIGHTS),
            ("leather_crease", LEATHER),
            ("metal_lower", METAL),
            ("jewel_lower", JEWEL),
            ("satin_crease", SATIN),
            ("lace_lower", LACE),
            // Unknown eye and body parts keep the default instead of a weave.
            ("eye_crease_p2", 0),
            ("lower_eyelash", 0),
            ("Lower_Body", 0),
            ("CS / Lower / Crease", 0),
            ("Elbow", 0),
            ("CS", 0),
        ] {
            assert_eq!(custom_surface(name).0, kind, "{name}");
        }
        for name in ["Eyelid.Ribbon", "Eyelid.Pearl", "Ribbon.Eyelid"] {
            assert_eq!(custom_surface(name), (FACE, true), "{name}");
            assert_eq!(surface(name), (FACE, true), "{name}");
            assert_eq!(paint_name(name), "eyelid", "{name}");
        }

        let allocations = crate::heap::allocs(|| {
            for (name, ..) in garments {
                let name = std::hint::black_box(name);
                let (kind, _) = custom_surface(name);
                std::hint::black_box((
                    surface(name),
                    paint_name(name),
                    fabric(name, kind),
                    scalp_role(name, Some(kind)),
                ));
            }
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn bare_lower_and_crease_follow_their_owning_labels() {
        let mut app = dressing_app();
        let world = app.world_mut();
        let mut source = MToonMaterial::default();
        source.outline.mode = OutlineWidthMode::WorldCoordinates;
        source.outline.width_factor = 0.001;
        let opaque = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(source.clone());
        source.alpha_mode = AlphaMode::Blend;
        let blend = world.resource_mut::<Assets<MToonMaterial>>().add(source);
        let root = world.spawn(CustomAvatar).id();
        let mut spawn = |material: &str, mesh: &str, node: &str, handle: &Handle<MToonMaterial>| {
            let node = world
                .spawn((ChildOf(root), Name::new(node.to_owned())))
                .id();
            world
                .spawn((
                    ChildOf(node),
                    GltfMaterialName(material.into()),
                    GltfMeshName(mesh.into()),
                    Name::new(format!("{mesh}.{material}")),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle.clone()),
                ))
                .id()
        };
        let mut cases = Vec::new();
        for (lower, crease) in [
            ("CS / Lower", "CS / Crease"),
            ("cs_lower.001", "cs_crease.001"),
        ] {
            for (material, on_eye) in [(lower, LASH), (crease, DETAIL)] {
                for (mesh, node, kind, unresolved) in [
                    ("Eye_L", "Node", on_eye, false),
                    ("Mesh", "Head", on_eye, false),
                    ("Skirt", "Node", CLOTH, false),
                    ("Mesh", "Body", CLOTH, false),
                    ("Mesh", "Node", CLOTH, true),
                    ("Eye_Patch_Cloth", "Node", CLOTH, true),
                    ("Lash_L", "Node", LASH, false),
                    ("Waterline", "Node", DETAIL, false),
                    ("Eyelid", "Node", FACE, false),
                    ("CS_LowerLash_L", "Node", LASH, false),
                    ("CS_UpperLash_R", "Node", LASH, false),
                    ("CS_LidCrease_L", "Node", DETAIL, false),
                    ("Mesh", "CS_LidCrease_R", DETAIL, false),
                    ("Coat", "Node", CLOTH, false),
                    ("Coat", "Head", CLOTH, true),
                    ("Head_Bow", "Node", CLOTH, true),
                    ("HeadBow", "Node", CLOTH, true),
                    ("Head_Ribbon", "Node", CLOTH, true),
                    ("Mesh", "HeadBow", CLOTH, true),
                    // The mesh and the owning node disagree.
                    ("Eye_L", "Body", CLOTH, true),
                ] {
                    let part = spawn(material, mesh, node, &opaque);
                    cases.push((part, material, mesh, kind, unresolved));
                }
            }
        }
        for (material, kind) in [
            ("CS.lower.lash", LASH),
            ("CS.crease.lip", DETAIL),
            ("CS.Eyelid", FACE),
        ] {
            let part = spawn(material, "Mesh", "Node", &opaque);
            cases.push((part, material, "Mesh", kind, false));
        }
        for (material, mesh, kind, unresolved) in [
            ("CS / Lower_L", "Eye_L", LASH, false),
            ("CS_Crease_R", "Eye_R", DETAIL, false),
            ("CS / Lower_Left", "Coat", CLOTH, false),
            ("CS_Crease_R", "Mesh", CLOTH, true),
        ] {
            let part = spawn(material, mesh, "Node", &opaque);
            cases.push((part, material, mesh, kind, unresolved));
        }
        let glass = spawn("CS / Lower", "Eye_L", "Node", &blend);
        // A first-person head copy has no labels and takes its sibling's.
        let named = spawn("CS / Lower", "Eye_L", "Node", &opaque);
        let world = app.world_mut();
        let node = world.get::<ChildOf>(named).unwrap().parent();
        let copy = world
            .spawn((
                ChildOf(node),
                bevy_vrm1::prelude::VrmHeadOnly,
                Mesh3d::default(),
                SkinnedMesh::default(),
                MeshMaterial3d(opaque.clone()),
            ))
            .id();
        cases.push((copy, "CS / Lower", "head copy", LASH, false));
        app.update();
        assert!(app.world().get::<MeshMaterial3d<Silk>>(glass).is_none());
        assert!(
            app.world()
                .get::<MeshMaterial3d<MToonMaterial>>(glass)
                .is_some()
        );
        for (part, material, mesh, kind, unresolved) in cases {
            let case = format!("{material} on {mesh}");
            assert_eq!(dressed(&app, part).kind, kind, "{case}");
            let flagged = app.world().get::<AmbiguousPaint>(part).is_some();
            assert_eq!(flagged, unresolved, "{case}");
            let hulls = app.world().get::<Children>(part).map_or(0, |c| c.len());
            let outlined = !matches!(kind, LASH | DETAIL);
            assert_eq!(hulls, usize::from(outlined), "{case}");
        }
    }

    fn spawn_part(
        world: &mut World,
        parent: Entity,
        source: &Handle<MToonMaterial>,
        labels: impl Bundle,
    ) -> Entity {
        world
            .spawn((
                ChildOf(parent),
                Mesh3d::default(),
                SkinnedMesh::default(),
                MeshMaterial3d(source.clone()),
                labels,
            ))
            .id()
    }

    #[test]
    fn head_copies_match_their_body_half_in_the_same_or_a_later_frame() {
        use bevy_vrm1::prelude::VrmHeadOnly;
        let edited = LinearRgba::rgb(0.3, 0.2, 0.1);
        for late in [false, true] {
            let mut app = dressing_app();
            let world = app.world_mut();
            let root = world.spawn(CustomAvatar).id();
            let mut mtoon = |shade| {
                let mut source = MToonMaterial::default();
                source.shade.color = shade;
                world.resource_mut::<Assets<MToonMaterial>>().add(source)
            };
            // The face has no shade of its own, so it borrows this skin's.
            let authored = mtoon(LinearRgba::rgb(0.86, 0.60, 0.50));
            let cases = [
                ("CS.face", "Head", "Node", FACE, None),
                ("CS.iris", "CS_Iris_L", "Node", IRIS, Some(EyeSide::Left)),
                ("CS.iris", "Eyes", "Iris.Right", IRIS, Some(EyeSide::Right)),
                ("CS / Lower", "Eye_L", "Node", LASH, None),
                // Only the primitive name tells this one from a garment.
                ("CS / Lower", "Mesh", "Eye_L", LASH, None),
            ]
            .map(|case| (case, mtoon(LinearRgba::WHITE)));
            spawn_part(world, root, &authored, GltfMaterialName("CS.skin".into()));
            let bodies = cases.clone().map(|((paint, mesh, node, ..), source)| {
                let labels = (
                    GltfMaterialName(paint.into()),
                    GltfMeshName(mesh.into()),
                    Name::new(node),
                );
                spawn_part(world, root, &source, labels)
            });
            if late {
                app.update();
                for body in bodies {
                    let world = app.world_mut();
                    assert!(world.get::<MeshMaterial3d<MToonMaterial>>(body).is_none());
                    // A palette edit that landed before the copy arrived.
                    let silk = world.get::<MeshMaterial3d<Silk>>(body).unwrap().0.clone();
                    let mut silks = world.resource_mut::<Assets<Silk>>();
                    silks.get_mut(&silk).unwrap().color = edited;
                }
            }
            let world = app.world_mut();
            let copies = cases
                .clone()
                .map(|(_, source)| spawn_part(world, root, &source, VrmHeadOnly));
            app.update();
            for (((case, _), body), copy) in cases.iter().zip(bodies).zip(copies) {
                let (paint, mesh, _, kind, side) = *case;
                let context = format!("{case:?}, late: {late}");
                assert_eq!(dressed(&app, copy).kind, kind, "{context}");
                assert_eq!(dressed(&app, copy), dressed(&app, body), "{context}");
                assert_eq!(dressed(&app, copy).color == edited, late, "{context}");
                let world = app.world();
                assert_eq!(world.get::<GltfMaterialName>(copy).unwrap().0, paint);
                assert_eq!(world.get::<GltfMeshName>(copy).unwrap().0, mesh);
                assert!(world.get::<AmbiguousPaint>(copy).is_none(), "{context}");
                let shade = |e| world.get::<SkinShade>(e).unwrap().0;
                assert_eq!(shade(copy), shade(body), "{context}");
                assert_ne!(shade(copy), skin_fallback(None), "{context}");
                if kind == IRIS {
                    let portrait = world.get::<Portrait>(copy).unwrap();
                    assert_eq!(portrait.side, side, "{context}");
                }
            }
        }
    }

    #[test]
    fn the_loader_suffix_on_a_head_copy_is_not_eye_evidence() {
        use bevy_vrm1::prelude::VrmHeadOnly;
        for (name, source) in [
            ("Coat/VrmHeadOnly", "Coat"),
            ("Iris.Left/VrmHeadOnly", "Iris.Left"),
            ("VrmHeadOnly", ""),
            ("Head", "Head"),
        ] {
            assert_eq!(copied_name(name), source);
        }
        // Body primitive, the name on its copy, the surface, and whether the
        // labels leave it ambiguous.
        let cases = [
            (Some("Coat"), "Coat/VrmHeadOnly", CLOTH, false),
            (Some("Node"), "Node/VrmHeadOnly", CLOTH, true),
            (None, "VrmHeadOnly", CLOTH, true),
            (None, "Coat/VrmHeadOnly", CLOTH, false),
            (Some("Eye_L"), "Eye_L/VrmHeadOnly", LASH, false),
            (Some("Head"), "Head/VrmHeadOnly", LASH, false),
        ];
        for late in [false, true] {
            for (node, label, kind, ambiguous) in cases {
                // `named` copies carry their own labels and never ask a sibling.
                for named in [false, true] {
                    let context = format!("{label}, late: {late}, named: {named}");
                    let mut app = dressing_app();
                    let world = app.world_mut();
                    let root = world.spawn(CustomAvatar).id();
                    let source = world
                        .resource_mut::<Assets<MToonMaterial>>()
                        .add(MToonMaterial::default());
                    let paint = || {
                        (
                            GltfMaterialName("CS / Lower".into()),
                            GltfMeshName("Mesh".into()),
                        )
                    };
                    let body = spawn_part(world, root, &source, paint());
                    if let Some(node) = node {
                        world.entity_mut(body).insert(Name::new(node));
                    }
                    if late {
                        app.update();
                    }
                    let world = app.world_mut();
                    let copy = spawn_part(world, root, &source, (VrmHeadOnly, Name::new(label)));
                    if named {
                        world.entity_mut(copy).insert(paint());
                    }
                    app.update();
                    assert_eq!(dressed(&app, copy).kind, kind, "{context}");
                    let flagged = |e| app.world().get::<AmbiguousPaint>(e).is_some();
                    assert_eq!(flagged(copy), ambiguous, "{context}");
                    // The body half has no name to read in the fourth case.
                    if !named && node.is_some() {
                        assert_eq!(dressed(&app, copy), dressed(&app, body), "{context}");
                        assert_eq!(flagged(copy), flagged(body), "{context}");
                    }
                }
            }
        }
    }

    #[test]
    fn late_head_copies_take_edited_paint_from_a_regional_body_half() {
        use crate::secondary::render::Source;
        use bevy_vrm1::prelude::VrmHeadOnly;
        let mut app = dressing_app();
        let world = app.world_mut();
        let root = world.spawn(CustomAvatar).id();
        let source = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let body = spawn_part(world, root, &source, GltfMaterialName("CS.skin".into()));
        app.update();

        // What `render::attach` does to the part, then a palette edit.
        let world = app.world_mut();
        let silk = world.get::<MeshMaterial3d<Silk>>(body).unwrap().0.clone();
        world
            .entity_mut(body)
            .remove::<MeshMaterial3d<Silk>>()
            .insert(Source::worn(silk.clone()));
        let edited = [0.1, 0.2, 0.3].map(|v| LinearRgba::rgb(v, v * 0.5, v * 0.25));
        let under = Vec4::new(0.4, 0.3, 0.2, 0.5);
        {
            let mut silks = world.resource_mut::<Assets<Silk>>();
            let mut paint = silks.get_mut(&silk).unwrap();
            [paint.color, paint.shade, paint.highlight] = edited;
            paint.under = under;
        }
        let copy = spawn_part(world, root, &source, VrmHeadOnly);
        app.update();
        let paint = dressed(&app, copy);
        assert_eq!([paint.color, paint.shade, paint.highlight], edited);
        assert_eq!(paint.under, under);
        let handle = &app.world().get::<MeshMaterial3d<Silk>>(copy).unwrap().0;
        assert_ne!(*handle, silk, "the copy owns its material");
    }

    #[test]
    fn late_head_copies_ignore_other_parents_and_despawned_avatars() {
        use bevy_vrm1::prelude::VrmHeadOnly;
        let mut app = dressing_app();
        let world = app.world_mut();
        let source = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let holders = |source: &Handle<MToonMaterial>| match source {
            Handle::Strong(handle) => std::sync::Arc::strong_count(handle),
            Handle::Uuid(..) => panic!("assets hand out strong handles"),
        };
        let held = holders(&source);
        let roots = [(); 3].map(|()| world.spawn(CustomAvatar).id());
        let bodies = [("CS.face", FACE), ("CS.iris", IRIS)];
        for ((paint, _), root) in bodies.into_iter().zip(roots) {
            spawn_part(world, root, &source, GltfMaterialName(paint.into()));
        }
        // A sibling with another source never lends its name.
        let other = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        spawn_part(world, roots[2], &other, GltfMaterialName("CS.hair".into()));
        app.update();

        let world = app.world_mut();
        let copies = roots.map(|root| spawn_part(world, root, &source, VrmHeadOnly));
        app.update();
        for ((paint, kind), copy) in bodies.into_iter().zip(copies) {
            assert_eq!(dressed(&app, copy).kind, kind);
            assert_eq!(app.world().get::<GltfMaterialName>(copy).unwrap().0, paint);
        }
        assert_eq!(dressed(&app, copies[2]).kind, 0);
        assert!(app.world().get::<GltfMaterialName>(copies[2]).is_none());

        // Nothing outlives the avatars: no handle is kept and no name comes back.
        let world = app.world_mut();
        for root in roots {
            world.despawn(root);
        }
        assert_eq!(holders(&source), held);
        let root = world.spawn(CustomAvatar).id();
        let copy = spawn_part(world, root, &source, VrmHeadOnly);
        app.update();
        assert_eq!(dressed(&app, copy).kind, 0);
        assert!(app.world().get::<GltfMaterialName>(copy).is_none());
    }

    #[test]
    fn unset_skin_shades_fall_back_warm_at_the_same_brightness() {
        let authored = LinearRgba::rgb(0.86, 0.60, 0.50);
        let baseline = UNSET_SHADE.luminance();
        // Cool, extreme and black-channel hues are all bounded to warm or neutral.
        for hint in [
            None,
            Some(authored),
            Some(LinearRgba::rgb(0.2, 0.3, 0.9)),
            Some(LinearRgba::rgb(0.0, 1.0, 1.0)),
            Some(LinearRgba::rgb(1.0, 0.0, 0.0)),
        ] {
            let skin = skin_fallback(hint);
            assert!(
                skin.red >= skin.green && skin.green >= skin.blue,
                "{skin:?}"
            );
            assert!(skin.red <= 1.0 && skin.alpha == 1.0, "{skin:?}");
            assert!((skin.luminance() / baseline - 1.0).abs() < 0.02, "{skin:?}");
            let mut source = MToonMaterial::default();
            for kind in [FACE, SKIN, CLOTH] {
                for unset in [LinearRgba::WHITE, LinearRgba::BLACK] {
                    source.shade.color = unset;
                    let want = if kind == CLOTH { UNSET_SHADE } else { skin };
                    assert_eq!(custom_colors(&source, kind, skin).1, want);
                }
                source.shade.color = authored.with_alpha(0.4);
                assert_eq!(
                    custom_colors(&source, kind, skin).1,
                    authored.with_alpha(0.4)
                );
            }
        }
        let other = LinearRgba::rgb(0.7, 0.6, 0.5);
        let paints = [
            ("cloth", other),
            ("face", other),
            ("skin", LinearRgba::WHITE),
            ("body.skin", authored),
        ];
        assert_eq!(skin_shade(paints), Some(authored));
        assert_eq!(skin_shade(paints[..3].iter().copied()), Some(other));
        assert_eq!(skin_shade(paints[..1].iter().copied()), None);
    }

    #[test]
    fn yura_tip_tint_and_maps_are_exclusive_to_the_bundled_identity() {
        let mut app = dressing_app();
        let world = app.world_mut();
        let source = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let roots = [
            world.spawn((CustomAvatar, crate::avatar::YURA.id)).id(),
            world.spawn((CustomAvatar, ShippedId("future"))).id(),
            world.spawn(CustomAvatar).id(),
            world.spawn(Aster).id(),
        ];
        let parts = roots.map(|root| {
            ["hair", "face", "Mat_Iris_R.001"].map(|name| {
                world
                    .spawn((
                        ChildOf(root),
                        GltfMaterialName(name.into()),
                        GltfMeshName("Eyes".into()),
                        Name::new("Primitive"),
                        Mesh3d::default(),
                        SkinnedMesh::default(),
                        MeshMaterial3d(source.clone()),
                    ))
                    .id()
            })
        });
        app.update();
        for ([hair, face, iris], mode) in parts.into_iter().zip([CUSTOM_YURA, 1, 1, 0]) {
            assert_eq!(dressed(&app, hair).custom, mode);
            assert_eq!(dressed(&app, hair).kind, HAIR);
            for entity in [face, iris] {
                assert_eq!(dressed(&app, entity).sweep.is_some(), mode == CUSTOM_YURA);
            }
            assert_eq!(
                app.world().get::<Portrait>(iris).unwrap().side,
                Some(EyeSide::Right)
            );
        }
        let shader = include_str!("silk.wesl");
        assert!(shader.contains(&format!("const CUSTOM_YURA: u32 = {CUSTOM_YURA}u;")));
        let tint = "vec3<f32>(1.9, 1.14, 1.65)";
        assert_eq!(shader.matches(tint).count(), 1);
        let (_, gated) = shader
            .split_once("if silk.custom == CUSTOM_YURA {")
            .unwrap();
        assert!(gated.split_once('}').unwrap().0.contains(tint));
    }

    #[test]
    fn traveler_materials_keep_original_surface_outline_and_fabric() {
        use bevy::gltf::gltf::Gltf;
        for (file, count) in [("traveler-layered.vrm", 26), ("traveler.vrm", 15)] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/avatars")
                .join(file);
            let vrm = Gltf::open(path).unwrap();
            assert_eq!(vrm.materials().count(), count);
            for material in vrm.materials() {
                let name = material.name().unwrap();
                let paint = name.rsplit('.').next().unwrap();
                let expected = match paint {
                    "skin" => (SKIN, true),
                    "face" => (FACE, true),
                    "hair" | "lilac" => (HAIR, true),
                    "iris" => (IRIS, false),
                    "ivory" => (SCLERA, false),
                    "lash" => (LASH, false),
                    "boot" => (LEATHER, true),
                    "ink" => (LEATHER, false),
                    "gold" | "jade" => (JEWEL, false),
                    "sole" => (JEWEL, true),
                    "cream" | "teal" | "rose" => (0, true),
                    _ => panic!("unaccounted traveler paint {name}"),
                };
                assert_eq!(surface(name), expected, "{name}");
                assert_eq!(paint_name(name), paint, "{name}");
                let weave = if expected.0 == LEATHER {
                    Vec4::new(0., 0.35, 0., 90.)
                } else {
                    Vec4::ZERO
                };
                assert_eq!(fabric(name, expected.0), weave, "{name}");
                // The plain traveler also loads through the local VRM path.
                let local = if paint == "rose" {
                    (0, false)
                } else {
                    expected
                };
                assert_eq!(custom_surface(name), local, "{name}");
            }
        }
    }

    #[test]
    fn custom_materials_match_aliases_and_blender_suffixes() {
        for (names, kind, outline) in [
            ("Face PORCELAIN", FACE, true),
            ("skin.001 BodySkin concha", SKIN, true),
            ("Hair lilac", HAIR, true),
            ("Iris Tide Steel", IRIS, false),
            ("Lash.001 Brow", LASH, false),
            ("ivory eye.ivory SCLERA", SCLERA, false),
            (
                "CS.Teeth.ivory teeth.ivory.001 Mouth.TEETH.enamel",
                DETAIL,
                false,
            ),
            ("ink", LEATHER, false),
            ("Boot Leather", LEATHER, true),
            ("Gold Jade.001", JEWEL, false),
            ("Sole", JEWEL, true),
            ("Carbon jacket.primary.002 cloth Shirt shorts", CLOTH, true),
            ("lip.001 catchlight", DETAIL, false),
            ("highlight", DETAIL, true),
            ("Rose ice.002", 0, false),
            ("unknown", 0, true),
        ] {
            for name in names.split_whitespace() {
                assert_eq!(custom_surface(name), (kind, outline), "{name}");
            }
        }
        assert_eq!(custom_surface(""), (0, true));
    }

    #[test]
    fn head_shares_one_soft_sun_shadow_and_keeps_a_floor() {
        let shader = include_str!("silk.wesl");
        let value = |name: &str| -> u32 {
            let (_, rest) = shader.split_once(&format!("const {name}: u32 = ")).unwrap();
            let literal = rest.split_once(';').unwrap().0;
            literal.strip_suffix('u').unwrap().parse().unwrap()
        };
        // Read the shader's own list so this can't drift from what it samples.
        let (_, rest) = shader.split_once("let head = ").unwrap();
        let (list, rest) = rest.split_once(';').unwrap();
        let head: Vec<u32> = list
            .split("||")
            .map(|term| value(term.trim().strip_prefix("silk.kind == ").unwrap()))
            .collect();
        for name in [
            "catchlight",
            "Catchlight.001",
            "lip",
            "highlight",
            "face",
            "iris",
            "sclera",
            "lash",
            "brow",
            "hair",
        ] {
            assert!(head.contains(&custom_surface(name).0), "{name}");
        }
        for name in [
            "skin", "tights", "cloth", "satin", "lace", "metal", "leather", "gold", "rose",
            "unknown",
        ] {
            assert!(!head.contains(&custom_surface(name).0), "{name}");
        }
        assert!(!head.contains(&HULL));
        assert_eq!(value("DETAIL"), DETAIL);
        // Both lookups land in one value, and only then does the floor apply.
        let (lookup, rest) = rest.split_once("if head && silk.kind != HAIR {").unwrap();
        assert!(
            lookup.contains("sunlight = head_sunlight(in.point, sun, in.clip.xy, distance_m);")
        );
        assert!(lookup.contains("sunlight = fetch_directional_shadow(0u, caster, n, view_z"));
        assert!(rest.contains("sunlight = mix(FACE_SHADE_FLOOR, 1.0, sunlight);"));
        assert!(shader.contains("const FACE_SHADE_FLOOR: f32 = 0.35;"));
    }

    #[test]
    fn every_pass_shares_one_vertex_fit_and_the_prepass_drops_hulls() {
        // Git may check the shader out with CRLF line endings.
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        let body = |name: &str| {
            let (_, rest) = shader.split_once(name).unwrap();
            rest.split_once("\n}\n").unwrap().0
        };
        let depth = body("fn depth(");
        for pass in [depth, body("fn surface(")] {
            for line in [
                "let rest = fit(v.position, joint);",
                "var p = (pose * vec4<f32>(rest, 1.0)).xyz;",
                "p += delta;",
                "if weight != 0.0 {",
                "= position_world_to_clip(p);",
            ] {
                assert_eq!(pass.matches(line).count(), 1, "{line}");
            }
            assert!(!pass.contains("silk.torso") && !pass.contains("silk.expression"));
        }
        let (hull, _) = depth.split_once("return out;").unwrap();
        assert!(hull.contains("if silk.kind == HULL {"));
        assert!(hull.contains("out.position = vec4<f32>(2.0, 2.0, 2.0, 1.0);"));
        assert_eq!(shader.matches("@invariant @builtin(position)").count(), 2);
    }

    /// Every material in `assets/avatars/yura.vrm`, by its name in the file.
    const YURA: [(&str, u32); 41] = [
        ("CS.skin", SKIN),
        ("VH.Tights.tights", TIGHTS),
        ("CS.face", FACE),
        ("CS.hand.skin", SKIN),
        ("CS.Mouth.lip", DETAIL),
        ("CS.nail.skin", SKIN),
        ("VH.Blouse.cotton", CLOTH),
        ("VH.Pearl.gold", JEWEL),
        ("VH.Lace.lace", LACE),
        ("VH.ThreadCotton.cotton", CLOTH),
        ("VH.Socks.wool", CLOTH),
        ("CS.brow", LASH),
        ("CS.catchlight", DETAIL),
        ("CS.sclera", SCLERA),
        ("CS.lock3.hair", HAIR),
        ("CS.lock4.hair", HAIR),
        ("CS.lock2.hair", HAIR),
        ("CS.lock1.hair", HAIR),
        ("CS.lock5.hair", HAIR),
        ("CS.lock0.hair", HAIR),
        ("CS.HeadBow.cotton", CLOTH),
        ("CS.Pique.cotton", CLOTH),
        ("VH.Silver.metal", METAL),
        ("CS.iris", IRIS),
        ("CS.crease.lip", DETAIL),
        ("CS.lower.lash", LASH),
        ("CS.Tongue.lip", DETAIL),
        ("CS.lash", LASH),
        ("CS.Teeth.ivory", DETAIL),
        ("VH.Apron.cotton", CLOTH),
        ("VH.BootLeather.leather", LEATHER),
        ("VH.BootStrap.leather", LEATHER),
        ("VH.Sole.leather", LEATHER),
        ("VH.ThreadLeather.cotton", CLOTH),
        ("VH.ThreadWool.cotton", CLOTH),
        ("VH.ThreadWelt.cotton", CLOTH),
        ("VH.Suit.wool", CLOTH),
        ("VH.JacketTrim.wool", CLOTH),
        ("VH.Leather.leather", LEATHER),
        ("VH.Piping.cotton", CLOTH),
        ("VH.Silk.satin", SATIN),
    ];

    #[test]
    fn every_yura_material_has_its_own_named_surface() {
        let names: std::collections::HashSet<_> = YURA.iter().map(|&(name, _)| name).collect();
        assert_eq!(names.len(), 41);
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/avatars/yura.vrm");
        let vrm = bevy::gltf::gltf::Gltf::open(path).unwrap();
        assert_eq!(vrm.materials().count(), names.len());
        assert_eq!(
            vrm.materials()
                .map(|m| m.name().unwrap())
                .collect::<std::collections::HashSet<_>>(),
            names
        );
        for (name, kind) in YURA {
            assert_ne!(kind, 0, "{name}");
            let outline = !matches!(kind, IRIS | SCLERA | LASH | DETAIL | JEWEL);
            assert_eq!(custom_surface(name), (kind, outline), "{name}");
            let expected = match kind {
                TIGHTS => Vec4::new(30., 0.35, 0.6, 220.),
                SATIN => Vec4::new(0., 0.25, 0.9, 180.),
                LACE => Vec4::new(0., 0.8, 0.35, 28.),
                METAL => Vec4::new(0., 0.27, 0.7, 140.),
                LEATHER if name == "VH.Sole.leather" => Vec4::new(0., 0.62, 0., 90.),
                LEATHER => Vec4::new(0., 0.35, 0., 90.),
                CLOTH if name.ends_with(".wool") => Vec4::new(0., 0.9, 0.85, 0.),
                CLOTH => Vec4::new(0., 0.75, 0.35, 160.),
                _ => Vec4::ZERO,
            };
            assert_eq!(fabric(name, kind), expected, "{name}");
            // Blender numbers a duplicated material.
            assert_eq!(custom_surface(&format!("{name}.001")).0, kind, "{name}");
            let fabric = fabric(name, kind);
            assert!(fabric.is_finite());
            let woven = matches!(kind, CLOTH | LACE | SATIN | TIGHTS | LEATHER | METAL);
            assert_eq!(fabric.y > 0., woven, "{name}");
        }
        // Wool and cotton share a kind. Their parameters tell them apart.
        let response = |name: &str| {
            let kind = custom_surface(name).0;
            (kind, fabric(name, kind))
        };
        let cloth = [
            "VH.Suit.wool",
            "VH.Blouse.cotton",
            "VH.Lace.lace",
            "VH.Silk.satin",
            "VH.Tights.tights",
            "VH.BootLeather.leather",
            "VH.Sole.leather",
            "VH.Silver.metal",
            "VH.Pearl.gold",
            "CS.skin",
            "CS.face",
            "CS.lock0.hair",
        ];
        for (i, a) in cloth.iter().enumerate() {
            for b in &cloth[i + 1..] {
                assert_ne!(response(a), response(b), "{a} {b}");
            }
        }
        for thread in ["VH.ThreadWool.cotton", "VH.ThreadLeather.cotton"] {
            assert_eq!(response(thread), response("VH.Blouse.cotton"));
        }
    }

    #[test]
    fn hair_ring_leaves_long_strands_to_the_sheen() {
        let shader = include_str!("silk.wesl");
        for line in [
            "return uv.y * length(dpdy(point) * a.x - dpdx(point) * b.x) / area;",
            "1.0 - smoothstep(0.12, 0.28, root_m), sheet && silk.custom != 0u);",
            "mix(0.12, 1.0, smoothstep(-0.02, 0.20, dot(n, up)) * rooted);",
            "let shine = crown * (",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        // A 0.6 m lock with v from root to tip, seen turned and foreshortened.
        let point = |uv: Vec2| Vec3::new(0.04 * uv.x, -0.6 * uv.y, 0.01 * uv.x);
        for turn in [0.0_f32, 0.7, 1.6, 3.1] {
            for squash in [1., 0.2] {
                let (sin, cos) = turn.sin_cos();
                let a = Vec2::new(cos, sin) * 0.01;
                let b = Vec2::new(-sin, cos) * 0.01 * squash;
                for v in [0., 0.25, 1.] {
                    let area = (a.x * b.y - a.y * b.x).abs().max(1e-12);
                    let root = v * (point(b) * a.x - point(a) * b.x).length() / area;
                    assert!((root - 0.6 * v).abs() < 1e-3, "{turn} {squash} {v} {root}");
                }
            }
        }
    }

    fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
        let t = ((x - a) / (b - a)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    fn shader_vec2(name: &str) -> Vec2 {
        let head = format!("const {name}: vec2<f32> = vec2<f32>(");
        let (_, rest) = include_str!("silk.wesl").split_once(&head).expect(name);
        Vec2::from_slice(&numbers(rest.split_once(')').unwrap().0))
    }

    /// CPU copy of `strand_tangent`.
    fn strand_tangent(dx: Vec3, dy: Vec3, du: Vec2, dv: Vec2, n: Vec3, bone: Vec3) -> Vec3 {
        let det = du.x * dv.y - du.y * dv.x;
        if !det.is_finite() || det.abs() < shader_f32("STRAND_AREA") {
            return bone;
        }
        let edge = (dy * du.x - dx * du.y) / det;
        let climb = edge - n * n.dot(edge);
        let size = climb.abs().max_element();
        if !climb.is_finite() || size <= 1e-20 {
            return bone;
        }
        let along = (climb / size).normalize();
        let agree = along.dot(bone);
        let (align, steep) = (shader_vec2("STRAND_ALIGN"), shader_vec2("STRAND_SLOPE"));
        let sine = shader_vec2("STRAND_SINE");
        let slope = du.abs().max_element().min(dv.abs().max_element());
        let trust = smoothstep(align.x, align.y, agree.abs())
            * smoothstep(steep.x, steep.y, slope)
            * smoothstep(sine.x, sine.y, det.abs() / du.length() / dv.length());
        bone.lerp(if agree < 0. { -along } else { along }, trust)
    }

    /// CPU copy of `strand_specular` without the lock noise, on a flat pixel.
    fn strand_specular(n: Vec3, up: Vec3, h: Vec3, tone: Vec3, base: Vec3, painted: f32) -> Vec3 {
        let tangent = up - n * n.dot(up);
        let near = (tangent + n * 0.12).normalize_or(n).dot(h);
        let far = (tangent - n * 0.08).normalize_or(n).dot(h);
        let surface = (1. - near * near).max(0.).powf(70.);
        let inner = (1. - far * far).max(0.).powf(14.);
        (0.55 * tone * surface + 0.16 * base * inner) * (0.35 + 0.65 * painted)
    }

    #[derive(Clone, Copy, Debug)]
    struct HairLight {
        eye: Vec3,
        sun: Vec3,
        tone: Vec3,
        base: Vec3,
        painted: f32,
        rooted: f32,
        wet: f32,
    }

    struct RingTuning {
        gain: Vec3,
        width: Vec3,
        blur: Vec3,
        follow: Vec3,
        tint: Vec3,
        ring_tilt: f32,
        sheen_tilt: f32,
    }

    /// Ring constants, parsed from the shader once because the energy grid reads
    /// them millions of times.
    fn ring_tuning() -> &'static RingTuning {
        static TUNING: std::sync::OnceLock<RingTuning> = std::sync::OnceLock::new();
        TUNING.get_or_init(|| RingTuning {
            gain: shader_vec3("RING_GAIN"),
            width: shader_vec3("RING_WIDTH"),
            blur: shader_vec3("RING_BLUR"),
            follow: shader_vec3("RING_FOLLOW"),
            tint: shader_vec3("RING_TINT"),
            ring_tilt: shader_f32("RING_TILT"),
            sheen_tilt: shader_f32("SHEEN_TILT"),
        })
    }

    /// CPU copy of `hair_ring` on painted hair without the lock noise. `keep` and
    /// `share` are arguments so the same code gives the look before the trade.
    fn hair_ring(style: usize, n: Vec3, strand: Vec3, l: HairLight, keep: f32, share: f32) -> Vec3 {
        let k = ring_tuning();
        let follow = k.follow[style] * (0.5 + 0.5 * l.eye.dot(l.sun)).clamp(0., 1.);
        let h = (l.eye + follow * l.sun).normalize_or(l.eye);
        let t = ring_offset(n, h, k.ring_tilt);
        let width = k.width[style];
        let blur = k.blur[style] * (1. - 0.3 * l.wet);
        let core = ring_coverage(width - blur, width + blur, t, 0.);
        let halo = 1. - smoothstep(width, 0.20 + width, t.abs());
        let through = ring_offset(n, h, k.sheen_tilt);
        let inner = 1. - smoothstep(0., 0.36, through.abs());
        let locks = 0.45 + 0.55 * smoothstep(0.01, 0.30, l.painted);
        let crest = smoothstep(0.10, 0.72, l.painted);
        let seen = smoothstep(0.10, 0.50, n.dot(l.eye)) * smoothstep(0., 0.35, n.dot(h));
        let lit = 0.70 + 0.30 * smoothstep(-0.35, 0.45, n.dot(l.sun));
        let glint = l.tone.lerp(l.tone.max_element() * k.tint, 0.7);
        let crown = 0.12 + 0.88 * smoothstep(-0.02, 0.20, n.y) * l.rooted;
        let band = 1.70 * glint * core + l.tone * (0.20 * halo + crest * (0.40 + 0.35 * core));
        let shine = crown * (keep * band) + 0.30 * (1. - crown * (1. - keep)) * l.base * inner;
        let wet = 1. + 0.25 * l.wet;
        let ring = k.gain[style] * wet * shine * locks * seen * lit;
        let strands = share * strand_specular(n, strand, h, l.tone, l.base, l.painted);
        let given = k.gain[style] * (1. - keep) * (band + 0.30 * l.base * inner) * locks;
        ring + wet * crown * seen * lit * strands.min(given)
    }

    /// Screen derivatives of u and v on a sheet that moves `across` per u and
    /// `along` per v, both in the plane of `n`.
    fn uv_slopes(dx: Vec3, dy: Vec3, n: Vec3, across: Vec3, along: Vec3) -> (Vec2, Vec2) {
        let area = across.cross(along).dot(n);
        let u = |d: Vec3| d.cross(along).dot(n) / area;
        let v = |d: Vec3| across.cross(d).dot(n) / area;
        (Vec2::new(u(dx), u(dy)), Vec2::new(v(dx), v(dy)))
    }

    /// Strand across the surface at `n`, leaning `lean` radians off the bone axis.
    fn leaning_strand(n: Vec3, lean: f32) -> Vec3 {
        let bone = Vec3::Y - n * n.y;
        let Some(rise) = bone.try_normalize() else {
            return bone;
        };
        let (sin, cos) = lean.sin_cos();
        let along = rise * cos + rise.cross(n) * sin;
        // A 0.5 mm pixel on a sheet 0.2 m wide whose v spans 0.6 m, root to tip.
        let (dx, dy) = (rise.cross(n) * 5e-4, rise * 5e-4);
        let (du, dv) = uv_slopes(dx, dy, n, along.cross(n) * 0.2, along * -0.6);
        strand_tangent(dx, dy, du, dv, n, bone)
    }

    /// Highlight that `custom_colors` gives every custom hair, in linear light.
    const HAIR_TONE: Vec3 = Vec3::new(0.17, 0.13, 0.21);

    #[test]
    fn hybrid_strand_mirrors_match_the_shader() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for line in [
            "let det = du.x * dv.y - du.y * dv.x;",
            "if bitcast<u32>(abs(det)) >= 0x7f800000u || abs(det) < STRAND_AREA {",
            "let edge = (dy * du.x - dx * du.y) / det;",
            "let climb = edge - n * dot(n, edge);",
            "if any(bitcast<vec3<u32>>(abs(climb)) >= vec3<u32>(0x7f800000u)) || size <= 1e-20 {",
            "let along = normalize(climb / size);",
            "let trust = smoothstep(STRAND_ALIGN.x, STRAND_ALIGN.y, abs(agree))",
            "let steep = min(max(abs(du.x), abs(du.y)), max(abs(dv.x), abs(dv.y)));",
            "* smoothstep(STRAND_SLOPE.x, STRAND_SLOPE.y, steep)",
            "* smoothstep(STRAND_SINE.x, STRAND_SINE.y, abs(det) / length(du) / length(dv));",
            "return mix(bone, select(along, -along, agree < 0.0), trust);",
            "let axis = safe_normalize(up, vec3<f32>(0.0, 1.0, 0.0));",
            "let a = dpdx(uv);\n    let b = dpdy(uv);\n    let du = vec2<f32>(a.x, b.x);",
            "let dv = vec2<f32>(a.y, b.y);",
            "strand_tangent(dpdx(point), dpdy(point), du, dv, n, axis - n * dot(n, axis));",
            "let near = dot(safe_normalize(tangent + n * (0.12 + 0.05 * grain), n), h);",
            "let far = dot(safe_normalize(tangent + n * (0.05 * grain - 0.08), n), h);",
            "let lobe = calm(70.0, lobe_spread(spread, near, 2.0));",
            "let wide = calm(14.0, select(0.0, lobe_spread(spread, far, 2.0), silk.style == HYBRID));",
            "let inner = wide.y * pow(max(1.0 - far * far, 0.0), max(wide.x, 1e-4));",
            "let mask = 0.35 + 0.65 * painted;",
            "return (0.55 * silk.highlight.rgb * surface + 0.16 * base * inner) * mask;",
            "let band = 1.70 * glint * core + tone * (0.20 * halo + crest * (0.40 + 0.35 * core));",
            "crown * (keep * band) + 0.30 * (1.0 - crown * (1.0 - keep)) * base * inner;",
            "let ring = RING_GAIN[style] * (1.0 + 0.25 * silk.wet) * shine * locks * seen * lit;",
            "let strands = HYBRID_STRAND_SHARE * strand_specular(n, strand, h, uv, base, spread, painted);",
            "let given = RING_GAIN[style] * (1.0 - keep) * (band + 0.30 * base * inner) * locks;",
            "return ring + (1.0 + 0.25 * silk.wet) * crown * seen * lit * min(strands, given);",
        ] {
            assert_eq!(shader.matches(line).count(), 1, "{line}");
        }
        // The other styles return before the strands and skip the derivatives.
        assert!(shader.contains("if style != HYBRID {\n        return ring;\n    }"));
        assert!(
            shader
                .contains("if silk.style == HYBRID {\n            strand = strand_axis(in.point,")
        );
        assert_eq!(shader.matches(" strand_axis(").count(), 2);
        // Endfield adds its own full lobes along the bone axis, as before.
        assert_eq!(shader.matches(" strand_specular(").count(), 3);
        assert!(shader.contains(
            "key = wide;\n            accent += strand_specular(n, in.up, halfway, uv, base, spread, hair_sweep);"
        ));
        use bevy::render::render_resource::ShaderType;
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            192
        );
    }

    #[test]
    fn hybrid_strand_tangent_survives_singular_and_mirrored_uvs() {
        let (dx, dy) = (Vec3::X * 5e-4, Vec3::Y * 5e-4);
        for n in [Vec3::Z, Vec3::new(0.3, 0.5, 0.8).normalize(), Vec3::Y] {
            let bone = Vec3::Y - n * n.y;
            let (u, v) = (Vec2::new(0.01, 0.), Vec2::new(0.003, -0.01));
            let huge = Vec2::splat(f32::MAX);
            for (dx, dy, du, dv) in [
                // Constant u under a diagonal v, exact and with float noise in u.
                (dx, dy, Vec2::ZERO, Vec2::splat(0.01)),
                (dx, dy, Vec2::new(6e-8, -6e-8), Vec2::splat(0.01)),
                // Constant v, and u and v that climb the same way or nearly so.
                (dx, dy, u, Vec2::ZERO),
                (dx, dy, u, Vec2::new(6e-8, -6e-8)),
                (dx, dy, v, v * -2.),
                (dx, dy, v, v + Vec2::new(5e-5, 0.)),
                (Vec3::ZERO, Vec3::ZERO, u, v),
                (dx, dy, u, Vec2::new(0.01, f32::NAN)),
                (dx, dy, Vec2::new(f32::NAN, 0.01), v),
                (dx, dy, u, Vec2::new(0.01, f32::INFINITY)),
                (dx * f32::NAN, dy, v, u),
                (dx * f32::MAX, dy * f32::MAX, huge, huge),
            ] {
                assert_eq!(
                    strand_tangent(dx, dy, du, dv, n, bone),
                    bone,
                    "{n} {du} {dv}"
                );
            }
            for exponent in -12..=6 {
                let scale = 10_f32.powi(exponent);
                let (du, dv) = (Vec2::new(1., 0.2) * scale, Vec2::new(0.3, -1.) * scale);
                let strand = strand_tangent(dx, dy, du, dv, n, bone);
                assert!(strand.is_finite() && strand.length() < 1.0001, "{strand}");
                assert!(strand.dot(n).abs() < 1e-5, "{strand}");
                // A sheet with u or v flipped, or a mirrored pixel basis, agrees.
                let flip = Vec2::new(-1., 1.);
                for other in [
                    strand_tangent(dx, dy, -du, dv, n, bone),
                    strand_tangent(dx, dy, du, -dv, n, bone),
                    strand_tangent(-dx, dy, du * flip, dv * flip, n, bone),
                    strand_tangent(dy, dx, du.yx(), dv.yx(), n, bone),
                ] {
                    assert!(strand.abs_diff_eq(other, 1e-6), "{strand} {other}");
                }
                for h in [Vec3::Z, Vec3::Y, n, -n] {
                    let lobes = strand_specular(n, strand, h, HAIR_TONE, Vec3::ONE, 1.);
                    assert!(lobes.is_finite() && lobes.min_element() >= 0., "{lobes}");
                }
            }
        }
        // A leaning lock keeps its lean on the flat front of the head.
        let strand = leaning_strand(Vec3::Z, 0.5);
        assert!((strand.angle_between(Vec3::Y) - 0.5).abs() < 1e-3);
        // Turning v through a full circle never flips the strand in one step.
        let at = |degrees: i32| {
            let dv = Vec2::from_angle((degrees as f32).to_radians()) * 1e-3;
            strand_tangent(dx, dy, dv.perp(), dv, Vec3::Z, Vec3::Y)
        };
        for degrees in 0..360 {
            let step = at(degrees).distance(at(degrees + 1));
            assert!(step < 0.12, "{degrees} {step}");
        }
    }

    #[test]
    fn hybrid_strand_tangent_follows_the_strand_through_skewed_uvs() {
        for n in [Vec3::Z, Vec3::new(0.3, 0.5, 0.8).normalize()] {
            let bone = Vec3::Y - n * n.y;
            let rise = bone.normalize();
            let side = rise.cross(n);
            // Pixels that are neither square to the strand nor flat on the surface.
            let dx = (side * 0.9 + rise * 0.2) * 5e-4;
            let dy = (rise * 1.1 - side * 0.3) * 5e-4;
            for lean in [-0.6_f32, 0., 0.6] {
                let along = rise * lean.cos() + side * lean.sin();
                for skew in [-1.0_f32, -0.5, 0., 0.5, 1.] {
                    // Moving along u also slides down the strand, so the gradient
                    // of v leans by `skew` radians while dP/dv does not.
                    let across = (along.cross(n) * skew.cos() + along * skew.sin()) * 0.2;
                    let (du, dv) = uv_slopes(dx, dy, n, across, along * -0.6);
                    let strand = strand_tangent(dx, dy, du, dv, n, bone);
                    assert!(strand.abs_diff_eq(along, 1e-4), "{lean} {skew} {strand}");
                    // Shading normals differ from the face; the strand stays tangent.
                    let bent = (n + side * 0.2).normalize();
                    let up = Vec3::Y - bent * bent.y;
                    let strand = strand_tangent(dx, dy, du, dv, bent, up);
                    let flat = (along - bent * bent.dot(along)).normalize();
                    assert!(strand.abs_diff_eq(flat, 1e-4), "{lean} {skew} {strand}");
                }
            }
        }
    }

    #[test]
    fn hybrid_strand_crest_and_shoulder_follow_the_orbit_without_reversing() {
        let sun = Vec3::new(0., 0.5, 0.866);
        let follow = shader_vec3("RING_FOLLOW").x;
        // Elevations of the peak and half width along the front of the head, in
        // quarter degrees. Black hair isolates the crest and a black tone the shoulder.
        let lobe = |yaw: f32, lean: f32, tone: Vec3, base: Vec3| {
            let eye = Quat::from_rotation_y(yaw.to_radians()) * Vec3::Z;
            let h = (eye + follow * (0.5 + 0.5 * eye.dot(sun)) * sun).normalize();
            let profile: Vec<f32> = (-340..=340)
                .map(|quarter| {
                    let (y, z) = (quarter as f32 * 0.25).to_radians().sin_cos();
                    let n = Vec3::new(0., y, z);
                    strand_specular(n, leaning_strand(n, lean), h, tone, base, 1.).x
                })
                .collect();
            let peak = (0..profile.len())
                .max_by(|&a, &b| profile[a].total_cmp(&profile[b]))
                .unwrap();
            // One crest that only falls away from its peak.
            let half = 0.5 * profile[peak];
            let reach = |mut i: usize, step: isize| {
                while let Some(&next) = profile.get(i.wrapping_add_signed(step)) {
                    if next < half {
                        break;
                    }
                    assert!(next <= profile[i] + 1e-6, "{yaw} {lean} {i}");
                    i = i.wrapping_add_signed(step);
                }
                i
            };
            (peak, reach(peak, 1) - reach(peak, -1))
        };
        for (tone, base) in [(Vec3::ONE, Vec3::ZERO), (Vec3::ZERO, Vec3::ONE)] {
            for lean in [-0.45, 0.45] {
                let path: Vec<usize> = (-60..=60)
                    .map(|yaw| lobe(yaw as f32, lean, tone, base).0)
                    .collect();
                let rising = path[120] > path[0];
                for (i, pair) in path.windows(2).enumerate() {
                    let (a, b) = if rising {
                        (pair[0], pair[1])
                    } else {
                        (pair[1], pair[0])
                    };
                    assert!(a <= b, "{lean} yaw {} {pair:?}", i as i32 - 60);
                    assert!(b - a < 12, "{lean} yaw {} {pair:?}", i as i32 - 60);
                }
                let stops = [0, 30, 60, 90, 120].map(|i| path[i]);
                assert!(
                    stops
                        .windows(2)
                        .all(|p| (p[0] < p[1]) == rising && p[0] != p[1]),
                    "{lean} {stops:?}"
                );
            }
        }
        for yaw in [-60., -30., 0., 30., 60.] {
            let (_, crest) = lobe(yaw, 0.45, Vec3::ONE, Vec3::ZERO);
            let (_, shoulder) = lobe(yaw, 0.45, Vec3::ZERO, Vec3::ONE);
            assert!(shoulder * 2 > crest * 3, "{yaw} {crest} {shoulder}");
        }
    }

    #[test]
    fn hybrid_strands_add_no_more_highlight_than_the_ring_gave_up() {
        let (keep, share) = (shader_vec3("RING_KEEP"), shader_f32("HYBRID_STRAND_SHARE"));
        assert!(keep.x < 1. && share > 0. && share < 0.5);
        // At exactly 1 both factors drop out, so these styles keep their bits.
        assert_eq!((keep.y, keep.z), (1., 1.));
        let limit = shader_vec2("HAIR_LIMIT");
        assert_eq!(limit, Vec2::new(0.10, 1.10));
        const POINTS: usize = 300;
        let sphere: Vec<Vec3> = (0..POINTS)
            .map(|i| {
                let y = 1. - (2 * i + 1) as f32 / POINTS as f32;
                let (sin, cos) = (i as f32 * 2.399_963).sin_cos();
                let r = (1. - y * y).sqrt();
                Vec3::new(cos * r, y, sin * r)
            })
            .collect();
        let rise = |degrees: f32| Quat::from_rotation_x(-degrees.to_radians()) * Vec3::Z;
        // Largest energy and peak over the ring alone, unpainted then painted.
        let mut worst = [[0_f32; 2]; 2];
        let mut reviewed = None;
        for lean in [-0.6, 0., 0.6] {
            let strands: Vec<Vec3> = sphere.iter().map(|n| leaning_strand(*n, lean)).collect();
            for case in 0..5 * 5 * 3 * 4 * 2 * 2 {
                let mut rest = case;
                let mut pick = |count: usize| {
                    let i = rest % count;
                    rest /= count;
                    i
                };
                let camera = [-20_f32, 0., 20., 45., 70.][pick(5)];
                let turn = pick(5);
                let yaw = [0_f32, 30., 60., 120., 180.][turn];
                let pitch = [10_f32, 50., 80.][pick(3)];
                let shade = [0., 0.03, 0.3, 1.][pick(4)];
                let (painted, rooted, wet) = (pick(2), pick(2), turn % 2);
                let light = HairLight {
                    eye: rise(camera),
                    sun: Quat::from_rotation_y(yaw.to_radians()) * rise(pitch),
                    tone: HAIR_TONE,
                    base: Vec3::splat(shade),
                    painted: painted as f32,
                    rooted: rooted as f32,
                    wet: wet as f32,
                };
                let (mut before, mut after, mut kept) = (Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
                let (mut before_peak, mut after_peak) = (Vec3::ZERO, Vec3::ZERO);
                for (&n, &strand) in sphere.iter().zip(&strands) {
                    // No highlight shows below this facing.
                    let area = n.dot(light.eye);
                    if area <= 0.10 {
                        continue;
                    }
                    let old = hair_ring(0, n, strand, light, 1., 0.);
                    let new = hair_ring(0, n, strand, light, keep.x, share);
                    assert!(new.is_finite() && new.min_element() >= 0.);
                    // The cap holds at every pixel, so it holds for any sum of them.
                    assert!(new.cmple(old * 1.00001 + 1e-7).all(), "{light:?} {n}");
                    before += old * area;
                    after += new * area;
                    kept += hair_ring(0, n, strand, light, keep.x, 0.) * area;
                    before_peak = before_peak.max(old);
                    after_peak = after_peak.max(new);
                    // Even a highlight far past the cap lands on it, sun or shade.
                    for sunlight in [0., 1.] {
                        let cap = limit.x + (limit.y - limit.x) * sunlight;
                        let hot = 40. * new;
                        let capped = hot * (cap / hot.max_element().max(0.001)).min(1.);
                        assert!(capped.max_element() <= cap * 1.00001);
                    }
                }
                // Black hair can lose its ring entirely, which leaves no ratio.
                if before.min_element() < 1e-4 {
                    assert!(after.max_element() < 1.1e-4, "{light:?} {after}");
                    continue;
                }
                let energy = (after / before).max_element();
                let peak = (after_peak / before_peak).max_element();
                worst[painted] = [worst[painted][0].max(energy), worst[painted][1].max(peak)];
                if (camera, yaw, pitch, shade, lean) == (45., 0., 50., 0.03, 0.6)
                    && (painted, rooted) == (0, 1)
                {
                    // The strands still show where they once added 1.92x and 2.52x.
                    assert!(after.cmpgt(kept * 1.02).all(), "{after} {kept}");
                    reviewed = Some([energy, peak]);
                }
            }
        }
        let reviewed = reviewed.expect("the reviewed case is in the grid");
        println!("hybrid hair [energy, peak] of the ring alone: unpainted and painted {worst:.4?}");
        println!("45 degree camera, 50 degree sun, dark unpainted hair: {reviewed:.4?}");
        assert!(worst.iter().flatten().all(|r| *r <= 1.00001), "{worst:?}");
    }

    /// CPU copy of `charlie`.
    fn charlie(nh: f32, nv: f32, nl: f32, alpha: f32) -> f32 {
        let power = 1. / alpha.max(0.05);
        let lobe = (2. + power) * (1. - nh * nh).max(0.).powf(0.5 * power) / std::f32::consts::TAU;
        lobe / (4. * (nl + nv - nl * nv).max(0.10))
    }

    #[test]
    fn charlie_sheen_rises_toward_grazing_and_stays_bounded() {
        let shader = include_str!("silk.wesl");
        for line in [
            "let power = 1.0 / max(alpha, 0.05);",
            "(2.0 + power) * pow(max(1.0 - nh * nh, 0.0), 0.5 * power) / TAU",
            "return lobe / (4.0 * max(nl + nv - nl * nv, 0.10));",
            "return (0.9 * lobe * nl + 0.16 * pow(max(1.0 - nv, 0.0), 3.0)) * (0.14 + 0.60 * base);",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        for name in ["wool", "velvet", "cotton"] {
            let row = fabric(name, CLOTH);
            let alpha = row.y * row.y;
            // The sun behind the camera: N.H, N.V and N.L are one angle.
            let mut last = -1.;
            for step in (0..=100).rev() {
                let nv = step as f32 / 100.;
                let nl = (nv + 0.3) / 1.3;
                let fuzz = 0.9 * charlie(nv, nv, nl, alpha) * nl + 0.16 * (1. - nv).powi(3);
                assert!(fuzz.is_finite() && fuzz > last, "{name} {nv} {fuzz}");
                last = fuzz;
            }
            // A rim on white cloth, not a glow. It clears the facing side easily.
            assert!((0.1..0.6).contains(&(last * row.z)), "{name} {last}");
            for (nh, nv, nl) in [(0., 0., 0.), (1., 0., 0.), (0., 0., 1.), (1., 1., 1.)] {
                let lobe = charlie(nh, nv, nl, alpha);
                assert!((0. ..=2.).contains(&lobe), "{name} {lobe}");
            }
            // Falling N.H alone brightens the lobe.
            for step in 0..100 {
                let at = |s: i32| charlie(s as f32 / 100., 0.5, 0.5, alpha);
                assert!(at(step) >= at(step + 1));
            }
        }
    }

    #[test]
    fn pile_sheen_selects_only_whole_wool_and_velvet_tokens_in_semi_pbr() {
        use RenderStyleMode::{Endfield, Hybrid, Zzz};
        let shader = include_str!("silk.wesl");
        let eps = shader_f32("PILE_EPSILON");
        let active = |style, kind, row: Vec4| {
            let matches =
                |r: f32, strength: f32| (row.y - r).abs() < eps && (row.z - strength).abs() < eps;
            style != Zzz
                && kind == CLOTH
                && row.w == 0.
                && (matches(0.9, 0.85) || matches(0.85, 1.))
        };
        for style in [Hybrid, Endfield, Zzz] {
            for (name, kind) in YURA {
                let wool = matches!(
                    name,
                    "VH.Socks.wool" | "VH.Suit.wool" | "VH.JacketTrim.wool"
                );
                assert_eq!(
                    active(style, kind, fabric(name, kind)),
                    wool && style != Zzz,
                    "{name}"
                );
            }
            // Cloth::install passes bare "wool" for both the scarf and jacket.
            for name in ["wool", "Jacket.Wool.001", "Trim.Velvet", "scarf-WOOL"] {
                let (kind, _) = custom_surface(name);
                assert_eq!(
                    active(style, kind, fabric(name, kind)),
                    style != Zzz,
                    "{name}"
                );
            }
            for name in ["ThreadWool.cotton", "velvety.cloth", "woolly", "cotton"] {
                assert!(!active(style, CLOTH, fabric(name, CLOTH)), "{name}");
            }
            let wool = fabric("wool", CLOTH);
            for kind in [LACE, SATIN, TIGHTS, METAL, HAIR, FACE, SKIN] {
                assert!(!active(style, kind, wool));
            }
            assert!(!active(style, CLOTH, wool.with_w(0.001)));
            assert!(!active(style, CLOTH, wool.with_y(0.85)));
            assert!(!active(style, CLOTH, wool.with_z(1.)));
        }
        // The existing style and layout tests check semi_pbr and the 192-byte upload.
        assert!(shader.contains("let pile = semi_pbr && pile_fabric();"));
        assert!(
            shader
                .contains("abs(silk.fabric.yz - vec2<f32>(0.90, 0.85)) < vec2<f32>(PILE_EPSILON)")
        );
        assert!(
            shader.contains("abs(silk.fabric.yz - vec2<f32>(0.85, 1.0)) < vec2<f32>(PILE_EPSILON)")
        );
        assert!(shader.contains("silk.kind == CLOTH && silk.fabric.w == 0.0 && (wool || velvet)"));
        assert!(shader.contains("accent = specular + surface.fuzz * fuzz("));
        assert_eq!(
            shader
                .matches("lantern_scattered(in.clip.xy, in.point, n, lamp_scatter)")
                .count(),
            1
        );
        let bindings: Vec<u32> = shader
            .split("@binding(")
            .skip(1)
            .map(|s| s.split_once(')').unwrap().0.parse().unwrap())
            .collect();
        assert_eq!(bindings, (0..=8).collect::<Vec<_>>());
    }

    // Read the shader's fit once per test. No second coefficient table to drift.
    fn pile_coefficients() -> [[Vec3; 4]; 3] {
        std::array::from_fn(|j| std::array::from_fn(|i| shader_vec3(&format!("LTC_C{j}{i}"))))
    }

    fn sheen_ltc(c: &[[Vec3; 4]; 3], x: f32, roughness: f32) -> Vec3 {
        let u = 3.2 * x / (x + 0.6) - 1.;
        let v = (roughness.clamp(0.6, 0.9) - 0.75) / 0.15;
        let [row0, row1, row2] = c.map(|[a, b, c, d]| ((d * u + c) * u + b) * u + a);
        let h = (row2 * v + row1) * v + row0;
        let g = (1. - x).max(0.).sqrt().min(31_f32.sqrt() * (1. - x));
        Vec3::new(
            h.x.clamp(0.3, 0.85),
            h.y.clamp(-0.2, 0.) * g,
            h.z.clamp(0., 1.),
        )
    }

    fn sheen_density(ltc: Vec3, x: f32, z: f32, vl: f32) -> f32 {
        let [a, b, e] = ltc.to_array();
        let radius = (1. - z * z).max(0.).sqrt();
        let p = if x < 1. {
            ((vl - x * z) / (1. - x * x).max(1e-8).sqrt()).clamp(-radius, radius)
        } else {
            0.
        };
        let s = (a * a * (1. - z * z) + (1. + b * b) * z * z + 2. * a * b * z * p).max(0.04);
        let ratio = a / s;
        e * ratio * ratio * (2. / std::f32::consts::TAU)
    }

    #[test]
    fn pile_sheen_is_finite_at_grazing_and_normal_incidence() {
        let c = pile_coefficients();
        let cosines = [0., 1e-8, 0.5, 1. - f32::EPSILON, 1.];
        for r in [0.6, 0.75, 0.8, 0.9] {
            for x in cosines {
                let viewer = sheen_ltc(&c, x, r);
                assert!(viewer.is_finite() && (0. ..=1.).contains(&viewer.z));
                if x == 1. {
                    assert_eq!(viewer.y, 0.);
                }
                for z in cosines {
                    for vl in [-1., 0., 1.] {
                        let g = sheen_density(viewer, x, z, vl);
                        assert!(g.is_finite() && g > 0., "{r} {x} {z} {vl}");
                        if z == 0. {
                            assert_eq!(g * z, 0.);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reciprocal_pile_sheen_is_passive_over_a_white_diffuse_base() {
        use std::f32::consts::TAU;
        const POLAR: usize = 64;
        const AZIMUTH: usize = 128;
        let shader = include_str!("silk.wesl");
        let layer = shader
            .split_once("    if pile {")
            .unwrap()
            .1
            .split_once("\n    }")
            .unwrap()
            .0;
        for term in [
            "min(sheen_density(viewer, x, z, vl), sheen_density(light, z, x, vl))",
            "1.0 - strength * max(viewer.z, light.z)",
            "1.0 - strength * viewer.z",
            "mix(shade * fill, sunny * direct, key)",
            "lamp_color *= fill;",
            "let pile_sun = sunny * wash * ao_tint;",
            "specular * direct + pile_sun * ((0.5 * TAU) * strength * sheen * z * sunlight);",
        ] {
            assert!(layer.contains(term), "{term}");
        }
        let c = pile_coefficients();
        for name in ["wool", "velvet"] {
            let row = fabric(name, CLOTH);
            let mut peak = 0_f64;
            for view in 0..=32 {
                let x = view as f32 / 32.;
                let viewer = sheen_ltc(&c, x, row.y);
                let fill = 1. - row.z * viewer.z;
                let mut integral = 0_f64;
                // Uniform midpoints in N.L and azimuth, so d(omega) = dz d(phi).
                for i in 0..POLAR {
                    let z = (i as f32 + 0.5) / POLAR as f32;
                    let light = sheen_ltc(&c, z, row.y);
                    let direct = 1. - row.z * viewer.z.max(light.z);
                    assert!((0. ..=fill).contains(&direct) && fill <= 1.);
                    let radius = ((1. - x * x) * (1. - z * z)).sqrt();
                    for j in 0..AZIMUTH {
                        let phi = TAU * (j as f32 + 0.5) / AZIMUTH as f32;
                        let vl = x * z + radius * phi.cos();
                        let gv = sheen_density(viewer, x, z, vl);
                        let gl = sheen_density(light, z, x, vl);
                        // Unit sun, wash, AO and visibility. Use the shader's
                        // diffuse scale for both lobes before normalizing the furnace.
                        let pile = (0.5 * TAU) * row.z * gv.min(gl) * z;
                        integral += f64::from(direct * z + pile);
                    }
                }
                // d(omega) / pi = 2 / sample_count for a white Lambertian.
                integral *= 2. / (POLAR * AZIMUTH) as f64;
                assert!(
                    integral > 0. && integral <= 1.000001,
                    "{name} {x} {integral}"
                );
                peak = peak.max(integral);
            }
            println!("{name} peak hemispherical reflectance {peak:.9}");
        }
    }

    /// CPU copies of Bevy's GGX terms with a Fresnel of 1, times N.L.
    fn ggx(n: Vec3, eye: Vec3, light: Vec3, alpha: f32) -> f32 {
        let sum = eye + light;
        let h = sum / sum.length().max(1e-4);
        let (nl, nv) = (n.dot(light).clamp(0., 1.), n.dot(eye).max(0.05));
        let nh = n.dot(h).clamp(0., 1.);
        let a = nh * alpha;
        let k = alpha / (1. - nh * nh + a * a);
        let a2 = alpha * alpha;
        let l = nl.max(0.001);
        let smith = l * ((nv - a2 * nv) * nv + a2).sqrt() + nv * ((l - a2 * l) * l + a2).sqrt();
        k * k / std::f32::consts::PI * (0.5 / smith) * nl
    }

    /// CPU copy of `widened`, with Bevy's floor on perceptual roughness.
    fn widened(perceptual: f32, spread: f32) -> f32 {
        let alpha = perceptual.clamp(0.089, 1.).powi(2);
        (alpha * alpha + spread).clamp(0., 1.).sqrt()
    }

    #[test]
    fn dual_lobe_sun_is_only_used_on_semi_pbr_faces_and_skin() {
        let shader = include_str!("silk.wesl");
        // The existing semi_pbr test pins the full exclusion list, including ZZZ.
        let (_, style) = shader.split_once("if semi_pbr {").unwrap();
        let block = style.split_once("\n    }").unwrap().0;
        assert_eq!(shader.matches("sun_specular(").count(), 2); // definition and sole call
        assert!(block.contains("let alpha = widened(surface.roughness, spread);"));
        assert!(block.contains("sun_specular(n, eye, sun, f0, alpha, spread)"));

        let guard = "if silk.kind == FACE || silk.kind == SKIN {";
        let function = |name| {
            shader
                .split_once(name)
                .unwrap()
                .1
                .split_once("\n}")
                .unwrap()
                .0
        };
        let response = function("fn response()");
        let sun = function("fn sun_specular(");
        let (single, skin) = sun.split_once(guard).unwrap();
        assert!(single.contains("var reflection = ggx(n, eye, sun, f0, alpha);"));
        let (skin, shared) = skin.split_once('}').unwrap();
        assert!(skin.contains("widened(SKIN_GLOSS_ROUGHNESS, spread)"));
        assert!(skin.contains("mix(reflection, ggx(n, eye, sun, f0, gloss), SKIN_GLOSS_WEIGHT)"));
        assert!(shared.contains("let lobe = 3.927 * reflection;"));
        let (_, skin) = response.split_once(guard).unwrap();
        assert!(
            skin.trim_start()
                .starts_with("r = Response(SKIN_SHEEN_ROUGHNESS, 0.0, 0.0);")
        );
        for kind in [FACE, SKIN] {
            assert_eq!(fabric("skin", kind).y, 0.0);
        }
    }

    #[test]
    fn skin_sun_preserves_integrated_energy_over_32_angles() {
        use std::f32::consts::{FRAC_PI_2, TAU};
        let broad = shader_f32("SKIN_SHEEN_ROUGHNESS");
        let narrow = shader_f32("SKIN_GLOSS_ROUGHNESS");
        let weight = shader_f32("SKIN_GLOSS_WEIGHT");
        assert!(narrow < 0.52 && 0.52 < broad && weight > 0. && weight < 0.5);
        let limit = shader_f32("SUN_SPECULAR_LIMIT") * (0.25 + 0.75 * 0.04);
        for spread in [0., 0.02, shader_f32("SPREAD_LIMIT")] {
            let [old, sheen, gloss] = [0.52, broad, narrow].map(|r| widened(r, spread));
            // x = former single lobe, y = blended lobes. Include the dielectric
            // Schlick term and apply the sun shoulder once to each response.
            let sample = |eye: Vec3, light: Vec3| {
                let lobe = |alpha| ggx(Vec3::Z, eye, light, alpha);
                let pair = Vec2::new(
                    lobe(old),
                    (1. - weight) * lobe(sheen) + weight * lobe(gloss),
                );
                let sum = eye + light;
                let vh = eye.dot(sum / sum.length().max(1e-4)).clamp(0., 1.);
                let sun = 3.927 * pair * (0.04 + 0.96 * (1. - vh).powi(5));
                let result = limit * sun / (Vec2::splat(limit) + sun);
                assert!(
                    result.is_finite()
                        && result.min_element() >= 0.
                        && result.max_element() <= limit
                );
                (pair, result)
            };
            for eye in [Vec3::Z, Vec3::X] {
                for light in [Vec3::NEG_X, Vec3::X, Vec3::NEG_Z] {
                    assert_eq!(sample(eye, light).1, Vec2::ZERO);
                }
            }
            let peak = sample(Vec3::Z, Vec3::Z).1;
            assert!(peak.y <= peak.x * 1.05);

            // Equal solid angle cells: 32 light elevations x 64 azimuths
            // at each view from head-on to grazing. GGX already includes N.L.
            let mut total = Vec2::ZERO;
            let mut worst = [0_f32; 2];
            for view in 0..32 {
                let (x, z) = (FRAC_PI_2 * view as f32 / 31.).sin_cos();
                let eye = Vec3::new(x, 0., z.max(0.));
                let mut furnace = Vec2::ZERO;
                let mut energy = Vec2::ZERO;
                for row in 0..32 {
                    let z = (row as f32 + 0.5) / 32.;
                    let radius = (1. - z * z).sqrt();
                    for column in 0..64 {
                        let (sin, cos) = (TAU * (column as f32 + 0.5) / 64.).sin_cos();
                        let (raw, lit) = sample(eye, Vec3::new(radius * cos, radius * sin, z));
                        furnace += raw;
                        energy += lit;
                    }
                }
                let area = TAU / (32. * 64.);
                for (max_delta, pair) in worst.iter_mut().zip([furnace * area, energy * area]) {
                    assert!(pair.min_element() > 0. && pair.max_element() <= 1.);
                    let delta = (pair.y / pair.x - 1.).abs();
                    assert!(delta <= 0.05, "spread {spread}, view {view}: {pair}");
                    *max_delta = max_delta.max(delta);
                }
                total += energy * area;
            }
            eprintln!(
                "spread {spread}: mean single/dual {}, worst furnace/sun deltas {worst:?}",
                total / 32.
            );
        }
    }

    #[test]
    fn leather_and_metal_highlights_never_reflect_more_light_than_arrives() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("r = Response(0.30, 1.0, 0.0);"));
        assert!(shader.contains("* (1.0 - 0.25 * silk.wet);"));
        for (limit, name) in [
            (
                "SUN_SPECULAR_LIMIT * (0.25 + 0.75 * max(f0, vec3<f32>(0.0)))",
                "SUN_SPECULAR_LIMIT",
            ),
            (
                "LAMP_SPECULAR_LIMIT / max(peak, 0.001)",
                "LAMP_SPECULAR_LIMIT",
            ),
        ] {
            assert_eq!(shader.matches(limit).count(), 1);
            assert!((0.5..=1.5).contains(&shader_f32(name)));
        }
        assert!(shader.contains("return limit * lobe / max(limit + held, vec3<f32>(1e-5));"));
        let dry = [
            fabric("leather", LEATHER).y,
            fabric("sole.leather", LEATHER).y,
            fabric("metal", METAL).y,
            0.26,
        ];
        for roughness in dry.into_iter().flat_map(|r| [r, 0.75 * r]) {
            for spread in [0., 0.02, shader_f32("SPREAD_LIMIT")] {
                let alpha = widened(roughness, spread);
                for degrees in [0., 30., 60., 80_f32] {
                    let (x, z) = degrees.to_radians().sin_cos();
                    let eye = Vec3::new(x, 0., z);
                    // White furnace: unit light from the whole hemisphere.
                    let (rows, columns) = (400, 200);
                    let mut sum = 0.;
                    for row in 0..rows {
                        let z = (row as f32 + 0.5) / rows as f32;
                        let r = (1. - z * z).sqrt();
                        for column in 0..columns {
                            let turn =
                                (column as f32 + 0.5) / columns as f32 * std::f32::consts::TAU;
                            let light = Vec3::new(r * turn.cos(), r * turn.sin(), z);
                            sum += ggx(Vec3::Z, eye, light, alpha);
                        }
                    }
                    let energy = sum * std::f32::consts::TAU / (rows * columns) as f32;
                    assert!(
                        (0.3..1.02).contains(&energy),
                        "{roughness} {spread} {degrees} {energy}"
                    );
                }
            }
        }
        // Polished leather is crisper than its sole, and water sharpens both.
        let peak = |r: f32| ggx(Vec3::Z, Vec3::Z, Vec3::Z, widened(r, 0.));
        assert!(peak(dry[0]) > 3. * peak(dry[1]));
        assert!(peak(0.75 * dry[0]) > peak(dry[0]));
    }

    /// CPU mirror of the signed box integral in `ring_coverage`.
    fn ring_coverage(a: f32, b: f32, offset: f32, footprint: f32) -> f32 {
        fn integral(t: f32) -> f32 {
            let u = t.clamp(0., 1.);
            u * u * u * (1. - 0.5 * u) + (t - 1.).max(0.)
        }
        if ![a, b, offset, footprint].into_iter().all(f32::is_finite) {
            return 0.;
        }
        let x = offset.abs();
        let span = b - a;
        let radius = 0.5 * footprint;
        if span <= 0. {
            if radius <= 0. {
                return f32::from(x < a);
            }
            return ((2. * a).min((a - x) + radius) / footprint).clamp(0., 1.);
        }
        if footprint <= 0.005 * span {
            let t = ((x - a) / span).clamp(0., 1.);
            return 1. - t * t * (3. - 2. * t);
        }
        if x + radius <= a {
            return 1.;
        }
        if radius >= x + b {
            return ((a + b) / footprint).clamp(0., 1.);
        }
        let d = b - x;
        let area = integral((d + radius) / span)
            - integral((d - radius) / span)
            - integral((radius - x - a) / span);
        (area * (span / footprint)).clamp(0., 1.)
    }

    fn ring_edges() -> impl Iterator<Item = (f32, f32)> {
        let widths = shader_vec3("RING_WIDTH");
        let blurs = shader_vec3("RING_BLUR");
        (0..3).flat_map(move |style| {
            [0., 1.].map(move |wet| {
                let blur = blurs[style] * (1. - 0.3 * wet);
                (widths[style] - blur, widths[style] + blur)
            })
        })
    }

    #[test]
    fn angel_ring_matches_512_midpoint_samples() {
        fn numerical(a: f64, b: f64, x: f64, width: f64) -> f64 {
            let point = |s: f64| {
                let t = ((s.abs() - a) / (b - a)).clamp(0., 1.);
                1. - t * t * (3. - 2. * t)
            };
            if width == 0. {
                return point(x);
            }
            // Skip known zero tails so even a huge pixel resolves the band.
            // Normalize by the full pixel, including both empty tails.
            let lo = (x - width / 2.).max(-b);
            let hi = (x + width / 2.).min(b);
            if hi <= lo {
                return 0.;
            }
            let step = (hi - lo) / 512.;
            (0..512)
                .map(|i| point(lo + (i as f64 + 0.5) * step))
                .sum::<f64>()
                * step
                / width
        }

        let mut cases = 0;
        let mut max_error = 0_f64;
        for (a, b) in ring_edges() {
            let span = b - a;
            for width in [
                0.,
                1e-8,
                0.005 * span,
                0.006 * span,
                0.1 * span,
                span,
                b,
                2. * b,
                4. * b,
                1.,
                1e6,
            ] {
                for i in -64..=64 {
                    let x = b * i as f32 / 32.;
                    let actual = ring_coverage(a, b, x, width);
                    let expected = numerical(a.into(), b.into(), x.into(), width.into());
                    let error = (actual as f64 - expected).abs();
                    assert!(error <= 1e-4, "{a} {b} {x} {width}: {actual} vs {expected}");
                    max_error = max_error.max(error);
                    cases += 1;
                }
            }
        }
        assert!(cases >= 2_000);
        println!("{cases} ring boxes, max absolute error {max_error:.9}");
    }

    #[test]
    fn angel_ring_preserves_energy_and_converges_to_the_authored_crest() {
        for (a, b) in ring_edges() {
            let mut peak = 1.;
            for width in [0., 1e-8, b - a, b, 2. * b, 4. * b, 1.] {
                let at = |x| ring_coverage(a, b, x, width);
                assert!(at(0.) <= peak);
                peak = at(0.);
                let step = (b + 0.5 * width) / 1024.;
                let mut previous = peak;
                let mut energy = 0.;
                for i in 0..1024 {
                    let x = (i as f32 + 0.5) * step;
                    let value = at(x);
                    assert!((0. ..=1.).contains(&value) && value <= previous + 1e-6);
                    assert_eq!(value, at(-x));
                    previous = value;
                    energy += 2. * step * value;
                }
                assert!((energy - (a + b)).abs() < 1e-5, "{a} {b} {width} {energy}");
            }
            for i in 0..=128 {
                let x = a + (b - a) * i as f32 / 128.;
                let t = ((x - a) / (b - a)).clamp(0., 1.);
                let point = 1. - t * t * (3. - 2. * t);
                for width in [0., f32::MIN_POSITIVE, 1e-10, 1e-7] {
                    assert_eq!(ring_coverage(a, b, x, width), point);
                }
            }
            assert_eq!(ring_coverage(a, b, 0., f32::MAX), (a + b) / f32::MAX);
            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(ring_coverage(a, b, 0., bad), 0.);
                assert_eq!(ring_coverage(a, b, bad, b), 0.);
            }
        }
        assert_eq!(ring_coverage(0.1, 0.1, 0., 0.), 1.);
        assert_eq!(ring_coverage(0.1, 0.1, 0.1, 0.), 0.);
        assert_eq!(ring_coverage(0.1, 0.1, 0.1, 0.1), 0.5);
        assert_eq!(ring_coverage(0.1, 0.1, 0.1, 1e-10), 0.5);
        assert_eq!(ring_coverage(0.1, 0.1, 0., 0.4), 0.5);
    }

    #[test]
    fn angel_ring_reduces_variance_during_subpixel_motion() {
        for (a, b) in ring_edges() {
            let pixel = 3. * b;
            let variance = |width| {
                // Move the crest across one distant pixel in 256 equal steps.
                let samples = std::array::from_fn::<_, 256, _>(|i| {
                    let x = ((i as f32 + 0.5) / 256. - 0.5) * pixel;
                    ring_coverage(a, b, x, width)
                });
                let mean = samples.iter().sum::<f32>() / 256.;
                samples.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 256.
            };
            let point = variance(0.);
            let filtered = variance(pixel);
            assert!(point > 0. && filtered <= 0.7 * point, "{point} {filtered}");
            println!(
                "ring {a}..{b}: variance reduction {:.3}%",
                100. * (1. - filtered / point)
            );
        }
    }

    /// CPU copy of `box_ramp`.
    fn box_ramp(a: f32, b: f32, x: f32, footprint: f32) -> f32 {
        fn integral(t: f32) -> f32 {
            let u = t.clamp(0., 1.);
            u * u * u * (1. - 0.5 * u) + (t - 1.).max(0.)
        }
        let span = b - a;
        if footprint <= 0.005 * span {
            return smoothstep(a, b, x);
        }
        let (t, radius) = ((x - a) / span, 0.5 * footprint / span);
        ((integral(t + radius) - integral(t - radius)) / (2. * radius)).clamp(0., 1.)
    }

    /// The Hybrid ramps that `box_ramp` filters: every rim, the crease contour
    /// at both threshold limits and the sky in polished leather and metal.
    fn lit_edges() -> Vec<(f32, f32)> {
        let spread = shader_vec3("RIM_SPREAD").x;
        let mut edges: Vec<_> = rim_rows()
            .iter()
            .map(|(_, [_, start, falloff, _])| (*start, start + falloff * spread))
            .collect();
        let aa = shader_f32("CREASE_AA_MIN");
        for threshold in [CREASE_MIN_THRESHOLD, CREASE_MAX_THRESHOLD] {
            let edge = (0.65 * threshold).clamp(0.08, 0.35);
            edges.push((edge - aa, edge + aa));
        }
        for roughness in [0.195, 0.38, 1.0] {
            let soft = 0.15 + 0.6 * roughness;
            edges.push((-soft, soft));
        }
        edges
    }

    #[test]
    fn edge_filter_mirrors_match_the_shader_and_only_run_in_hybrid() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for line in [
            "return select(0.0, min(fwidth(t), FOOTPRINT_LIMIT), silk.style == HYBRID);",
            "if footprint <= 0.005 * span {\n        return smoothstep(edge0, edge1, x);",
            "let radius = 0.5 * footprint / span;",
            "(ring_integral(t + radius) - ring_integral(t - radius)) / (2.0 * radius)",
            "return max(spread, min(gain * BOX_VARIANCE * footprint * footprint, SPREAD_LIMIT));",
            // With no footprint each of these is the point sample it was.
            "let halo = ring_coverage(width, 0.20 + width, t, hybrid_footprint(t));",
            "let inner = ring_coverage(0.0, 0.36, through, hybrid_footprint(through));",
            "box_ramp(-soft, soft, mirror - 0.15, hybrid_footprint(mirror))",
            "box_ramp(contour_edge - aa, contour_edge + aa, nv, hybrid_footprint(nv))",
            "grazing, hybrid_footprint(grazing));",
            "calm(14.0, select(0.0, lobe_spread(spread, far, 2.0), silk.style == HYBRID))",
            // Endfield and ZZZ keep their own blur of the rim and contour.
            "let aa = select(min(0.16, 0.5 * fwidth(grazing)), 0.0, style == HYBRID);",
            "select(clamp(0.75 * fwidth(nv), CREASE_AA_MIN, CREASE_AA_MAX), CREASE_AA_MIN, style == HYBRID)",
        ] {
            assert_eq!(shader.matches(line).count(), 1, "{line}");
        }
        for (a, b) in lit_edges() {
            for i in 0..=100 {
                let x = i as f32 / 50. - 1.;
                assert_eq!(box_ramp(a, b, x, 0.), smoothstep(a, b, x));
            }
        }
        for (exponent, x) in [(14_f32, 0.3_f32), (70., 0.9), (320., 0.99)] {
            let [narrowed, peak] = calm(exponent, 0.);
            assert_eq!([narrowed, peak], [exponent, 1.]);
            assert_eq!(peak * x.powf(narrowed), x.powf(exponent));
        }
        // Eyes are painted, so the pixel filter never touches them.
        for painted in ["fn corneal_highlights(", "fn portrait(", "fn recessed_uv("] {
            let body = shader.split_once(painted).unwrap().1;
            let body = body.split_once("\n}\n").unwrap().0;
            assert!(!body.contains("box_ramp") && !body.contains("hybrid_footprint"));
        }
        use bevy::render::render_resource::ShaderType;
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            192
        );
    }

    #[test]
    fn edge_filter_matches_numerical_averages_and_moves_no_light() {
        let limit = shader_f32("FOOTPRINT_LIMIT");
        const SAMPLES: usize = 512;
        for (a, b) in lit_edges() {
            for footprint in [1e-6, 0.004, 0.02, 0.1, 0.33, limit] {
                for i in 0..=60 {
                    let x = i as f32 / 20. - 1.5;
                    let value = box_ramp(a, b, x, footprint);
                    assert!(value.is_finite() && (0. ..=1.).contains(&value));
                    let numerical = (0..SAMPLES)
                        .map(|s| {
                            let at = (s as f32 + 0.5) / SAMPLES as f32 - 0.5;
                            f64::from(smoothstep(a, b, x + at * footprint))
                        })
                        .sum::<f64>()
                        / SAMPLES as f64;
                    let error = (f64::from(value) - numerical).abs();
                    assert!(error < 2e-3, "{a}..{b} {x} {footprint}: {error}");
                }
            }
            // Light over a stretch that holds the whole edge and its widest blur.
            let total = |footprint| {
                (0..4000)
                    .map(|i| f64::from(box_ramp(a, b, (i as f32 + 0.5) / 1000. - 2., footprint)))
                    .sum::<f64>()
            };
            let ratio = total(limit) / total(0.);
            assert!((ratio - 1.).abs() < 2e-3, "{a}..{b} {ratio}");
        }
    }

    #[test]
    fn hybrid_rim_changes_less_as_a_thin_edge_crosses_a_pixel() {
        for (_, [_, start, falloff, _]) in rim_rows() {
            let (a, b) = (start, start + falloff * shader_vec3("RIM_SPREAD").x);
            // One pixel covers most of the turn, as on a distant lock of hair.
            let pixel = 0.8_f32;
            let variance = |sample: &dyn Fn(f32) -> f32| {
                let samples = std::array::from_fn::<_, 256, _>(|i| {
                    sample(0.5 * (a + b) + ((i as f32 + 0.5) / 256. - 0.5) * pixel)
                });
                let mean = samples.iter().sum::<f32>() / 256.;
                samples.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 256.
            };
            // The capped blur that Endfield and ZZZ keep.
            let aa = (0.5 * pixel).min(0.16);
            let before = variance(&|x| smoothstep(a - aa, b + aa, x));
            let after = variance(&|x| box_ramp(a, b, x, pixel));
            println!("rim {a}..{b}: variance {before:.4} to {after:.4}");
            assert!(after < 0.9 * before, "{a}..{b} {before} {after}");
        }
    }

    /// CPU copy of `calm`: the new exponent and its peak.
    fn calm(exponent: f32, spread: f32) -> [f32; 2] {
        let widen = 1. / (1. + exponent * spread.max(0.)).max(1e-5);
        [exponent * widen, widen.sqrt()]
    }

    /// CPU copy of `lobe_spread` in Hybrid.
    fn lobe_spread(spread: f32, slope: f32, gain: f32) -> f32 {
        let footprint = slope.min(shader_f32("FOOTPRINT_LIMIT"));
        let own = gain * shader_f32("BOX_VARIANCE") * footprint * footprint;
        spread.max(own.min(shader_f32("SPREAD_LIMIT")))
    }

    #[test]
    fn strand_lobes_widen_by_their_footprint_and_keep_their_light() {
        assert!((shader_f32("BOX_VARIANCE") - 1. / 12.).abs() < 1e-7);
        // Exponent of 1 - t * t, and the exponent and gain the shader uses for it:
        // both hair lobes, then sheer tights to polished metal.
        for (power, exponent, gain) in [
            (70., 70., 2.),
            (14., 14., 2.),
            (10., 20., 1.),
            (80., 160., 1.),
        ] {
            let lobe = |t: f32, [narrowed, peak]: [f32; 2]| {
                peak * (1. - t * t).max(0.).powf(narrowed * power / exponent)
            };
            let sharp = calm(exponent, 0.);
            const STEPS: usize = 4000;
            let light = |shape: [f32; 2]| {
                (0..STEPS)
                    .map(|i| f64::from(lobe((i as f32 + 0.5) / STEPS as f32 * 2. - 1., shape)))
                    .sum::<f64>()
            };
            let mut last = [exponent, 1.];
            for slope in [0., 0.01, 0.05, 0.15, 0.4, 1., 4., f32::INFINITY] {
                let shape = calm(exponent, lobe_spread(0., slope, gain));
                assert!(shape.iter().all(|v| v.is_finite() && *v > 0.));
                assert!(shape[0] <= last[0] && shape[1] <= last[1]);
                last = shape;
                let kept = light(shape) / light(sharp);
                println!("lobe {exponent} slope {slope}: light kept {kept:.4}");
                assert!((0.80..=1.001).contains(&kept), "{exponent} {slope} {kept}");
            }
            // For pixels up to the lobe's own width, it is close to the true average.
            let sigma = (0.5 / power).sqrt();
            let shape = calm(exponent, lobe_spread(0., 2. * sigma, gain));
            for i in 0..=40 {
                let x = i as f32 / 40. * 4. * sigma;
                let average = (0..512)
                    .map(|s| {
                        let at = (s as f32 + 0.5) / 512. - 0.5;
                        lobe(x + at * 2. * sigma, sharp)
                    })
                    .sum::<f32>()
                    / 512.;
                let error = (lobe(x, shape) - average).abs();
                assert!(error < 0.03, "{exponent} {x} {error}");
            }
            // The normal's own spread is not counted twice.
            let limit = shader_f32("SPREAD_LIMIT");
            assert_eq!(lobe_spread(limit, 0.1, gain), limit);
        }
    }

    #[test]
    fn grazing_specular_stays_bounded_under_steep_normal_derivatives() {
        let limit = shader_f32("SPREAD_LIMIT");
        let shoulder = shader_f32("SUN_SPECULAR_LIMIT");
        for perceptual in [0., 0.195, 0.26, 0.38, 0.74, 1.] {
            for degrees in [0., 45., 70., 80., 85., 89., 89.9, 90_f32] {
                let (x, z) = degrees.to_radians().sin_cos();
                let eye = Vec3::new(x, 0., z);
                let light = Vec3::new(-x, 0., z);
                let mut last_alpha = 0.;
                let mut last_peak = f32::INFINITY;
                for slope in [0., 1e-3, 0.05, 0.3, 1., 2., f32::INFINITY] {
                    let alpha = widened(perceptual, (slope * slope).min(limit));
                    assert!(alpha >= last_alpha && alpha <= 1.);
                    last_alpha = alpha;
                    // Reflection straight along the mirror direction, then the
                    // shader's shoulder for a white surface.
                    let lobe = 3.927 * ggx(Vec3::Z, eye, light, alpha);
                    assert!(lobe.is_finite() && lobe >= 0.);
                    let shown = shoulder * lobe / (shoulder + lobe).max(1e-5);
                    assert!(shown <= shoulder, "{perceptual} {degrees} {slope} {shown}");
                    // Short of the last degrees, widening only lowers the peak.
                    if degrees <= 70. {
                        assert!(shown <= last_peak + 1e-5, "{perceptual} {degrees} {slope}");
                        last_peak = shown;
                    }
                }
                // Even a mirror keeps this much blur once the normal turns sharply.
                assert!(last_alpha * last_alpha >= limit);
            }
        }
    }

    /// CPU copy of `detail_fade` at one cycle per UV, from the screen gradients of
    /// u and v. Returns the footprint and the fade.
    fn detail_fade(du: Vec2, dv: Vec2) -> [f32; 2] {
        let across = Vec2::new(du.x, dv.x).abs();
        let down = Vec2::new(du.y, dv.y).abs();
        let threads = across + down;
        let diagonal = (across.x + across.y).max(down.x + down.y);
        let footprint = threads.x.max(threads.y).max(diagonal);
        [footprint, 1. - smoothstep(0.25, 0.5, footprint)]
    }

    /// The fade sees the diagonals of a weave, which skewed UVs can make finer
    /// than its threads.
    #[test]
    fn weave_diagonals_fade_before_they_alias_when_turned_or_skewed() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        let (_, body) = shader
            .split_once("fn detail_footprint(uv: vec2<f32>, cycles: f32) -> f32 {\n")
            .unwrap();
        let body: Vec<_> = body.split_once("\n}\n").unwrap().0.lines().collect();
        assert_eq!(
            body.iter().map(|line| line.trim()).collect::<Vec<_>>(),
            [
                "let across = abs(dpdx(uv));",
                "let down = abs(dpdy(uv));",
                "let threads = across + down;",
                "let diagonal = max(across.x + across.y, down.x + down.y);",
                "return max(max(threads.x, threads.y), diagonal) * cycles;",
            ]
        );
        assert!(
            shader.contains("return 1.0 - smoothstep(0.25, 0.5, detail_footprint(uv, cycles));")
        );
        assert!(shader.contains("return sin(p.x) * sin(p.y) * detail_fade(uv, cycles);"));

        let threads = |du: Vec2, dv: Vec2| (du.x.abs() + du.y.abs()).max(dv.x.abs() + dv.y.abs());
        // Fastest repeat along either screen axis, in cycles per pixel.
        let fastest = |du: Vec2, dv: Vec2| {
            [du, dv, du + dv, du - dv]
                .map(|g| g.abs().max_element())
                .into_iter()
                .fold(0., f32::max)
        };
        // u and v nearly parallel: the threads look resolved, but u + v is not.
        for dv in [Vec2::new(0.28, 0.02), Vec2::new(-0.28, 0.02)] {
            let du = Vec2::new(0.28, 0.);
            assert!((threads(du, dv) - 0.30).abs() < 1e-6);
            assert!((fastest(du, dv) - 0.56).abs() < 1e-6);
            for (du, dv) in [(du, dv), (dv, du), (du.yx(), dv.yx())] {
                let [footprint, fade] = detail_fade(du, dv);
                assert!((footprint - 0.56).abs() < 1e-6);
                assert_eq!(fade, 0.);
            }
        }
        let turn = |degrees: i32| Vec2::from_angle((degrees as f32).to_radians());
        let mut skewed = 0;
        for degrees in (0..360).step_by(5) {
            // Square UVs fade exactly as they did by their threads alone.
            for (a, b) in [(0.3, 0.3), (0.45, 0.2), (0.1, 0.4)] {
                let (du, dv) = (a * turn(degrees), b * turn(degrees + 90));
                assert!((detail_fade(du, dv)[0] - threads(du, dv)).abs() < 1e-6);
            }
            for lean in (0..360).step_by(5) {
                for (a, b) in [(0.1, 0.1), (0.28, 0.28), (0.4, 0.15), (0.2, 0.45), (1., 1.)] {
                    let (du, dv) = (a * turn(degrees), b * turn(lean));
                    let [footprint, fade] = detail_fade(du, dv);
                    let rate = fastest(du, dv);
                    assert!(footprint >= rate - 1e-6, "{du} {dv}");
                    // Nothing is left at two pixels per cycle.
                    if rate >= 0.5 {
                        assert!(fade < 1e-6, "{du} {dv} {fade}");
                        skewed += usize::from(threads(du, dv) < 0.5);
                    }
                }
            }
        }
        assert!(skewed > 0, "no case needed the diagonal term");
    }

    #[test]
    fn specular_widening_is_finite_and_only_softens() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("return min(0.5 * (dot(dx, dx) + dot(dy, dy)), SPREAD_LIMIT);"));
        assert!(shader.contains("return sqrt(saturate(alpha * alpha + spread));"));
        assert!(shader.contains("let widen = 1.0 / max(1.0 + safe_exp * max(spread, 0.0), 1e-5);"));
        assert!(shader.contains("return vec2<f32>(safe_exp * widen, sqrt(max(widen, 0.0)));"));
        assert!(shader.contains("let blur = RING_BLUR[style] * (1.0 - 0.3 * silk.wet);"));
        assert!(
            shader.contains("let core = ring_coverage(width - blur, width + blur, t, fwidth(t));")
        );
        assert!(shader.contains("u * u * u * (1.0 - 0.5 * u) + max(t - 1.0, 0.0)"));
        assert!(shader.contains("- ring_integral((radius - x - edge0) / span);"));
        // Hair, leather, metal and lace all take it.
        for user in [
            "strand_specular(n, in.up, halfway, uv, base, spread, hair_sweep)",
            "let alpha = widened(surface.roughness, spread);",
            "anisotropic_sheen(n, in.up, eye, halfway, 0.0, spread)",
        ] {
            assert!(shader.contains(user), "{user}");
        }
        let limit = shader_f32("SPREAD_LIMIT");
        // Unit normals differ by at most 2 per axis. Overflow must clamp too.
        let spreads = [0., 1e-12, 1e-4, 0.01, 1., 2., 1e20, f32::INFINITY]
            .map(|d: f32| (0.5 * (d * d + d * d)).min(limit));
        for perceptual in [0., 0.089, 0.26, 0.38, 0.8, 1.] {
            let mut last = 0.;
            for spread in spreads {
                let alpha = widened(perceptual, spread);
                assert!(alpha > 0. && alpha <= 1. && alpha >= last);
                last = alpha;
                for light in [Vec3::Z, Vec3::X, Vec3::NEG_Z] {
                    let lobe = ggx(Vec3::Z, Vec3::Z, light, alpha);
                    assert!(lobe.is_finite() && lobe >= 0., "{perceptual} {spread}");
                }
            }
        }
        for exponent in [8., 70., 320.] {
            let mut last = f32::INFINITY;
            for spread in spreads {
                let widen = 1. / (1. + exponent * spread);
                assert!(widen > 0. && widen <= 1. && exponent * widen <= last);
                last = exponent * widen;
            }
        }
    }

    /// CPU copies of `custom_face_ramp` and `custom_face_light`.
    fn face_key(light: Vec3, normal: Vec3) -> (f32, f32) {
        let step = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let plane = 0.72 * light.z + 0.28 * light.y;
        let relief = (normal.dot(light) - plane).clamp(-0.45, 0.45);
        let ramp = step(-0.38, 0.36, plane + 0.26 * relief);
        let jaw = step(0.32, 0.84, -normal.y) * (light.y + 0.32).clamp(0., 1.);
        let underside = step(0.12, 0.48, -normal.y) * light.y.clamp(0., 1.);
        let key = 0.42 + 0.58 * ramp;
        (ramp, key * (1. - 0.30 * jaw - 0.12 * underside))
    }

    #[test]
    fn face_light_turns_smoothly_through_a_full_circle() {
        let shader = include_str!("silk.wesl");
        for line in [
            "let plane = 0.72 * light.z + 0.28 * light.y;",
            "clamp(dot(normal, light) - plane, -0.45, 0.45)",
            "return smoothstep(-0.38, 0.36, plane + 0.26 * relief);",
            "return mix(0.42, 1.0, key) * (1.0 - 0.30 * jaw - 0.12 * underside);",
            "shade *= mix(SHADE_DEEP, SHADE_WARM, saturate(warmth));",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        let turned = |yaw: f32, pitch: f32| {
            Quat::from_rotation_y(yaw.to_radians())
                * Quat::from_rotation_x(-pitch.to_radians())
                * Vec3::Z
        };
        for pitch in [0., 20., 45., 70.] {
            for normal_yaw in (-60..=60).step_by(10) {
                for normal_pitch in (-40..=60).step_by(10) {
                    let (yaw, tilt) = (normal_yaw as f32, normal_pitch as f32);
                    let normal = turned(yaw, tilt);
                    let key = |sun: i32| face_key(turned(sun as f32, pitch), normal);
                    for sun in (0..360).step_by(15) {
                        let (ramp, now) = key(sun);
                        assert!((0. ..=1.).contains(&ramp) && (0.2..=1.).contains(&now));
                        // One step of the light never flips a cheek.
                        let turn = (key(sun + 15).1 - now).abs();
                        assert!(turn < 0.30, "{pitch} {yaw} {tilt} {sun} {turn}");
                        // A facet 10 degrees off its neighbor stays inside the ramp.
                        for (dy, dp) in [(10., 0.), (0., 10.)] {
                            let light = turned(sun as f32, pitch);
                            let next = face_key(light, turned(yaw + dy, tilt + dp)).1;
                            let facet = (next - now).abs();
                            assert!(facet < 0.15, "{pitch} {yaw} {tilt} {sun} {facet}");
                        }
                    }
                    assert_eq!(key(0).1, key(360).1);
                }
            }
        }
        // Rose by the terminator, slate in the deep, at nearly equal luminance.
        let (deep, warm) = (shader_vec3("SHADE_DEEP"), shader_vec3("SHADE_WARM"));
        assert!(deep.x < deep.y && deep.y < deep.z);
        assert!(warm.x > warm.y && warm.y >= warm.z);
        let luma = shader_vec3("LUMA");
        assert!((deep.dot(luma) - warm.dot(luma)).abs() < 0.03);
    }

    /// CPU copy of `mapless_face_relief` applied to `face_key`.
    fn mapless_face_key(light: Vec3, normal: Vec3) -> f32 {
        let (ramp, key) = face_key(light, normal);
        let turned = 1. - smoothstep(-0.30, 0.60, normal.dot(light));
        let underside = smoothstep(0.12, 0.48, -normal.y);
        key * (1. - 0.22 * ramp * turned * (1. - underside))
    }

    #[test]
    fn mapless_custom_faces_keep_a_soft_terminator() {
        // A Windows checkout may hand the shader over with CRLF endings.
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for line in [
            "let turned = 1.0 - smoothstep(-0.30, 0.60, dot(normal, light));",
            "return 1.0 - 0.22 * ramp * turned * (1.0 - underside);",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        // Mapped faces (Yura and the travelers) and Aster never reach the cut.
        assert_eq!(shader.matches("mapless_face_relief(").count(), 2);
        let (_, mapless) = shader
            .split_once("    } else if silk.kind == FACE {\n")
            .unwrap();
        let (mapless, _) = mapless.split_once("    } else if").unwrap();
        let (_, gated) = mapless.split_once("if silk.custom != 0u {").unwrap();
        assert!(gated.contains("key *= mapless_face_relief(local * sun, local * n, ramp);"));

        let turned = |yaw: f32, pitch: f32| {
            Quat::from_rotation_y(yaw.to_radians())
                * Quat::from_rotation_x(-pitch.to_radians())
                * Vec3::Z
        };
        // The head-plane ramp alone lights both cheeks equally at three-quarter sun.
        let (sun, near, far) = (turned(45., 30.), turned(50., 0.), turned(-50., 0.));
        assert!(face_key(sun, near).1 - face_key(sun, far).1 < 0.01);
        let split = mapless_face_key(sun, near) - mapless_face_key(sun, far);
        assert!((0.15..0.22).contains(&split), "{split}");
        // Frontal sun still lights both cheeks evenly.
        let front = turned(0., 30.);
        assert!((mapless_face_key(front, near) - mapless_face_key(front, far)).abs() < 1e-3);

        // The same smoothness limits as the shared face light.
        for pitch in [0., 20., 45., 70.] {
            for yaw in (-60..=60).step_by(10) {
                for tilt in (-40..=60).step_by(10) {
                    let (yaw, tilt) = (yaw as f32, tilt as f32);
                    let normal = turned(yaw, tilt);
                    for sun in (0..360).step_by(15) {
                        let light = turned(sun as f32, pitch);
                        let now = mapless_face_key(light, normal);
                        assert!((0.2..=face_key(light, normal).1).contains(&now));
                        let next = mapless_face_key(turned((sun + 15) as f32, pitch), normal);
                        assert!((next - now).abs() < 0.30, "{pitch} {yaw} {tilt} {sun}");
                        for (dy, dp) in [(10., 0.), (0., 10.)] {
                            let facet = mapless_face_key(light, turned(yaw + dy, tilt + dp));
                            assert!((facet - now).abs() < 0.15, "{pitch} {yaw} {tilt} {sun}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn soak_skips_unchanged_assets_but_catches_new_hair_in_steady_rain() {
        use elnath_sim::{Weather, WorldClock};
        let mut app = App::new();
        app.init_resource::<Assets<Silk>>()
            .insert_resource(crate::scenery::Shade::from(WorldClock {
                weather: Weather::Rain,
                ..WorldClock::at(42, 0)
            }))
            .add_systems(PostUpdate, soak);
        app.update();
        let hair = app.world_mut().resource_mut::<Assets<Silk>>().add(Silk {
            kind: HAIR,
            ..default()
        });
        app.update();
        app.update();
        let mut assets = app.world_mut().resource_mut::<Assets<Silk>>();
        assert_eq!(assets.get(&hair).unwrap().wet, 0.7);
        // An untracked sentinel detects even a redundant scan on the idle frame.
        assets.bypass_change_detection().get_mut(&hair).unwrap().wet = 0.;
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<Silk>>()
                .get(&hair)
                .unwrap()
                .wet,
            0.
        );
    }

    #[test]
    fn rain_soaks_hair_leather_and_metal_but_never_the_face() {
        use elnath_sim::{TimeOfDay, Weather, WorldClock};
        let at = |weather| {
            crate::scenery::Shade::from(WorldClock {
                time: TimeOfDay::Dusk,
                weather,
                ..WorldClock::at(42, 0)
            })
        };
        let mut app = App::new();
        app.init_resource::<Assets<Silk>>()
            .insert_resource(at(Weather::Clear))
            .add_systems(PostUpdate, soak);
        let handles: Vec<_> = (0..=DETAIL)
            .map(|kind| {
                let mut materials = app.world_mut().resource_mut::<Assets<Silk>>();
                materials.add(Silk { kind, ..default() })
            })
            .collect();
        for (weather, wet) in [
            (Weather::Clear, 0.),
            (Weather::Rain, 0.7),
            (Weather::Storm, 1.),
            (Weather::Breeze, 0.),
        ] {
            app.insert_resource(at(weather));
            app.update();
            let materials = app.world().resource::<Assets<Silk>>();
            for (kind, handle) in handles.iter().enumerate() {
                let soaks = [HAIR, LEATHER, METAL, JEWEL].contains(&(kind as u32));
                let expected = if soaks { wet } else { 0. };
                assert_eq!(materials.get(handle).unwrap().wet, expected, "{kind}");
            }
        }
    }

    /// CPU mirror of the tights coverage in silk.wesl.
    fn tights_opacity(denier: f32, facing: f32) -> f32 {
        let a = 1.0 - (-denier / 40.0).exp();
        1.0 - (1.0 - a).powf(1.0 / facing.max(0.2))
    }

    #[test]
    fn tights_opacity_is_bounded_and_rises_at_grazing_angles_and_with_denier() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("1.0 - exp(-max(silk.fabric.x, 0.0) / 40.0)"));
        assert!(shader.contains("1.0 - pow(max(1.0 - a, 0.0), 1.0 / max(dot(n, eye), 0.2))"));
        for denier in [0., 10., 30., 80., 400.] {
            let mut last = 0.;
            // N·V falls from facing to back-facing.
            for step in (-20..=100).rev() {
                let opacity = tights_opacity(denier, step as f32 / 100.);
                assert!((0.0..=1.0).contains(&opacity));
                assert!(opacity >= last);
                last = opacity;
            }
        }
        for facing in [0.1, 0.5, 1.] {
            assert!(tights_opacity(15., facing) < tights_opacity(40., facing));
            assert!(tights_opacity(40., facing) < tights_opacity(80., facing));
        }
    }

    #[test]
    fn fabric_names_pick_kind_outline_and_parameters() {
        for (name, kind) in [
            ("tights", TIGHTS),
            ("Sheer_TIGHTS.001", TIGHTS),
            ("Hosiery.black", TIGHTS),
            ("jacket.satin", SATIN),
            ("lace", LACE),
            ("metal", METAL),
            ("wool", CLOTH),
            ("cotton", CLOTH),
        ] {
            assert_eq!(surface(name), (kind, true), "{name}");
            assert_eq!(custom_surface(name), (kind, true), "{name}");
        }
        assert_eq!(custom_surface("Satin.002"), (SATIN, true));
        assert_eq!(custom_surface("necklace"), (0, true));
        assert_eq!(fabric("jacket.Wool.001", CLOTH).y, 0.9);
        assert_eq!(fabric("cotton", CLOTH).y, 0.75);
        assert!(fabric("cotton", CLOTH).w > 0.);
        // Pile stands off the cloth, so it carries more sheen than a flat weave.
        let sheen = |name| fabric(name, CLOTH).z;
        assert!(sheen("velvet") > sheen("wool") && sheen("wool") > 2. * sheen("cotton"));
        assert_eq!(custom_surface("Trim.velvet"), (CLOTH, true));
        assert_eq!(custom_surface("Clasp.silver.001"), (METAL, true));
        for kind in [0, FACE, HAIR, IRIS, HULL, SKIN, JEWEL] {
            assert_eq!(fabric("x", kind), Vec4::ZERO);
        }
    }

    #[test]
    fn dressing_sets_fabric_only_on_opaque_fabric_parts() {
        let mut app = dressing_app();
        let world = app.world_mut();
        let root = world.spawn(CustomAvatar).id();
        let [tights, sheer, face, hair, iris] = [
            ("tights", AlphaMode::Opaque),
            ("tights", AlphaMode::Blend),
            ("face", AlphaMode::Opaque),
            ("hair", AlphaMode::Opaque),
            ("iris", AlphaMode::Opaque),
        ]
        .map(|(name, alpha_mode)| {
            let handle = world
                .resource_mut::<Assets<MToonMaterial>>()
                .add(MToonMaterial {
                    alpha_mode,
                    ..default()
                });
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName(name.into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        });
        app.update();
        let world = app.world();
        let silk = |e| {
            let handle = world.get::<MeshMaterial3d<Silk>>(e).unwrap();
            world.resource::<Assets<Silk>>().get(&handle.0).unwrap()
        };
        assert_eq!(silk(tights).kind, TIGHTS);
        assert_eq!(silk(tights).fabric, fabric("tights", TIGHTS));
        assert_eq!(
            silk(tights).under,
            crate::fitting::under(AnimePalette::default().skin, None)
        );
        assert!(world.get::<MeshMaterial3d<Silk>>(sheer).is_none());
        assert!(world.get::<MeshMaterial3d<MToonMaterial>>(sheer).is_some());
        for part in [face, hair, iris] {
            assert_eq!(silk(part).fabric, Vec4::ZERO);
            assert_eq!((silk(part).vowels, silk(part).expression), default());
        }
    }

    #[test]
    fn custom_tights_take_a_warm_undertone_from_authored_skin_then_face() {
        let undertone = |paints: &[(&str, Color)]| {
            let mut app = dressing_app();
            let world = app.world_mut();
            let root = world.spawn(CustomAvatar).id();
            // Another avatar's skin must not leak into this one.
            let other = world.spawn(CustomAvatar).id();
            let mut tights = None;
            for (owner, name, base_color) in [(other, "skin", Color::srgb(0.1, 0.2, 0.9))]
                .into_iter()
                .chain([(root, "Sheer_Tights.001", Color::srgb(0.05, 0.05, 0.06))])
                .chain(paints.iter().map(|&(name, color)| (root, name, color)))
            {
                let handle = world
                    .resource_mut::<Assets<MToonMaterial>>()
                    .add(MToonMaterial {
                        base_color,
                        ..default()
                    });
                let part = world.spawn((
                    ChildOf(owner),
                    GltfMaterialName(name.into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ));
                if custom_surface(name).0 == TIGHTS {
                    tights = Some(part.id());
                }
            }
            app.update();
            let world = app.world();
            let handle = world.get::<MeshMaterial3d<Silk>>(tights.unwrap()).unwrap();
            let silk = world.resource::<Assets<Silk>>().get(&handle.0).unwrap();
            assert_eq!(silk.kind, TIGHTS);
            let under = silk.under;
            assert!(under.is_finite());
            assert!(under.cmpge(Vec4::ZERO).all() && under.cmple(Vec4::ONE).all());
            assert!(under.x > under.y && under.y > under.z, "not warm: {under}");
            assert_ne!(under.truncate(), Vec3::ONE);
            under
        };
        let expect = |color: Color| {
            let c = color.to_linear();
            Vec4::new(c.red, c.green, c.blue, 1.)
        };
        let skin = Color::srgb(0.85, 0.62, 0.5);
        let face = Color::srgb(0.95, 0.8, 0.72);
        let fallback = crate::fitting::under(AnimePalette::default().skin, None);
        // Skin wins in either spawn order. A textured white skin defers to the face.
        assert_eq!(
            undertone(&[("Face", face), ("BodySkin.002", skin)]),
            expect(skin)
        );
        assert_eq!(undertone(&[("skin", skin), ("face", face)]), expect(skin));
        assert_eq!(
            undertone(&[("skin", Color::WHITE), ("face", face)]),
            expect(face)
        );
        for paints in [
            &[][..],
            &[("skin", Color::WHITE), ("face", Color::WHITE)],
            &[("hair", skin)],
            &[("skin", Color::linear_rgb(f32::NAN, 0.5, 0.4))],
        ] {
            assert_eq!(undertone(paints), fallback);
        }
        assert_eq!(
            undertone(&[("skin", Color::linear_rgb(1.4, 0.7, 0.5))]),
            Vec4::new(1., 0.7, 0.5, 1.)
        );
    }

    #[test]
    fn custom_hulls_require_enabled_positive_width() {
        let mut source = MToonMaterial::default();
        source.outline.width_factor = 0.00055;
        assert!(!custom_outline(&source));
        source.outline.mode = OutlineWidthMode::WorldCoordinates;
        assert!(custom_outline(&source));
        for width in [0., -0.01, f32::NAN, f32::INFINITY] {
            source.outline.width_factor = width;
            assert!(!custom_outline(&source));
        }
        assert_eq!(surface("rose"), (0, true));
        assert_eq!(surface("carbon"), (0, true));
    }

    #[test]
    fn cheek_maps_favor_opposite_lights_and_split_under_the_fringe() {
        let map = image::load_from_memory(include_bytes!("../../../assets/textures/shift.png"))
            .unwrap()
            .to_rgb8();
        let [r, g, _] = map[(190, 296)].0;
        assert!(r > g);
        let [r, g, _] = map[(322, 296)].0;
        assert!(g > r);
        assert_ne!(map[(199, 231)][0], map[(313, 231)][1]);
        // At the nose the two sweeps must share a lit bridge and let
        // the tip fall into shadow under either grazing light.
        for channel in 0..2 {
            assert!(map[(256, 302)][channel] > 188); // 0.5 in linear light
            assert!(map[(256, 367)][channel] < 188);
        }
    }

    /// Rows of `occlusion_response`: surface names, then `(ssao, contact)`.
    fn occlusion_rows() -> Vec<(Vec<&'static str>, [f32; 2])> {
        let shader = include_str!("silk.wesl");
        let (_, rest) = shader.split_once("fn occlusion_response(").unwrap();
        rest.lines()
            .take_while(|line| *line != "}")
            .filter_map(|line| line.trim().split_once(": { return vec2<f32>("))
            .map(|(names, row)| {
                let names = names.trim_start_matches("case ").split(", ").collect();
                let row = numbers(row.split_once(')').unwrap().0);
                (names, row.try_into().unwrap())
            })
            .collect()
    }

    fn occlusion_row(kind: &str) -> [f32; 2] {
        let rows = occlusion_rows();
        let row = rows.iter().find(|(names, _)| names.contains(&kind));
        row.expect(kind).1
    }

    #[test]
    fn ssao_and_contact_shadow_bindings_are_guarded_and_fall_back_to_one() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        // Imports must exclude the prepass pipeline and match Bevy 0.20.1 flags.
        for import in [
            "@if(!PREPASS_PIPELINE && SCREEN_SPACE_AMBIENT_OCCLUSION)\nimport bevy_pbr::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;",
            "@if(!PREPASS_PIPELINE && CONTACT_SHADOWS && DEPTH_PREPASS)\nimport bevy_pbr::{ssr::raymarch, render::mesh_view_bindings::{contact_shadows_settings, depth_prepass_texture}, render::view_transformations::position_world_to_ndc};",
        ] {
            assert_eq!(shader.matches(import).count(), 1, "{import}");
        }
        let body = |name: &str| {
            let (_, rest) = shader.split_once(name).unwrap();
            rest.split_once("\n}\n").unwrap().0
        };
        let ao_fn = body("@if(!PREPASS_PIPELINE)\nfn ambient_occlusion(");
        assert!(ao_fn.contains("var open = 1.0;"));
        assert!(ao_fn.contains("@if(SCREEN_SPACE_AMBIENT_OCCLUSION) {"));
        assert!(ao_fn.contains("textureLoad(screen_space_ambient_occlusion_texture, cell, 0i).r"));
        assert!(ao_fn.contains("return open;"));

        let contact_fn = body("@if(!PREPASS_PIPELINE)\nfn touching(");
        assert!(contact_fn.contains("@if(CONTACT_SHADOWS && DEPTH_PREPASS) {"));
        assert!(contact_fn.contains("raymarch::depth_ray_march_march(&march)"));
        assert!(contact_fn.ends_with("return 1.0;"));

        // Fragment gates both queries so skipped surfaces pay zero lookups.
        assert!(shader.contains("if contact_weight > 0.0 && sunlight > 0.0 && dot(n, sun) > 0.0"));
        assert!(shader.contains("&& distance_m < CONTACT_SHADOW_FAR_M"));
        assert!(shader.contains("if ao_weight > 0.0 {"));
        assert!(shader.contains("let open = ambient_occlusion(in.clip.xy);"));
    }

    #[test]
    fn character_occlusion_protects_faces_and_grounds_creases_across_styles() {
        let shader = include_str!("silk.wesl");
        let rows = occlusion_rows();
        assert_eq!(rows.len(), 11);
        for (names, [ao, contact]) in &rows {
            for name in names.iter().filter(|name| **name != "default") {
                assert!(shader.contains(&format!("const {name}: u32 = ")), "{name}");
            }
            assert!((0.0..=1.0).contains(ao), "{names:?} {ao}");
            assert!((0.0..=1.0).contains(contact), "{names:?} {contact}");
        }

        // Per-style gains: Endfield richest, Hybrid balanced, ZZZ cleanest.
        for name in ["AO_GAIN", "CONTACT_GAIN"] {
            let v = shader_vec3(name);
            assert!(v.is_finite() && v.min_element() >= 0.3 && v.max_element() <= 1.0);
            assert!(v.y > v.x && v.x > v.z, "{name} {v}");
            for (a, b) in [(v.x, v.y), (v.y, v.z), (v.x, v.z)] {
                assert!((a - b).abs() / a.max(b) >= 0.09, "{name} {v}");
            }
        }

        // Painted eyes, lashes and details remain untouched.
        for painted in ["IRIS", "SCLERA", "LASH", "DETAIL"] {
            assert_eq!(occlusion_row(painted), [0.0, 0.0], "{painted}");
        }

        // Anime face protection: no contact-shadow nose/chin artifacts, warm peach
        // bias near unit luminance, and >= 80% minimum channel brightness even at full AO.
        let [face_ao, face_contact] = occlusion_row("FACE");
        assert_eq!(face_contact, 0.0);
        assert!(face_ao > 0.0 && face_ao <= 0.16, "{face_ao}");
        let bias = shader_vec3("SKIN_AO_BIAS");
        assert!(bias.x < bias.y && bias.y < bias.z, "{bias}");
        let luma = shader_vec3("LUMA");
        assert!((bias.dot(luma) - 1.0).abs() < 0.03, "{bias}");
        for gain in shader_vec3("AO_GAIN").to_array() {
            let tint = (Vec3::ONE - face_ao * gain * bias).clamp(Vec3::ZERO, Vec3::ONE);
            assert!(tint.min_element() >= 0.80, "{gain} {tint}");
            assert!(tint.x > tint.y && tint.y > tint.z, "{gain} {tint}");
        }

        // Body skin stays lighter than cloth, leather, hair and metal crevices.
        let [skin_ao, skin_contact] = occlusion_row("SKIN");
        assert!(skin_ao > face_ao && skin_ao <= 0.35);
        assert!(skin_contact > 0.0 && skin_contact <= 0.40);
        for crease in ["CLOTH", "LACE", "LEATHER", "HAIR", "METAL", "JEWEL"] {
            let [ao, contact] = occlusion_row(crease);
            assert!(ao >= 0.50 && ao > skin_ao, "{crease} {ao}");
            assert!(
                contact >= 0.55 && contact > skin_contact,
                "{crease} {contact}"
            );
        }
    }

    #[test]
    fn sweep_and_portrait_samples_skip_when_unused() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        let body = |name: &str| {
            let (_, rest) = shader.split_once(name).unwrap();
            rest.split_once("\n}\n").unwrap().0
        };

        // Hair and face each read one texel. Iris depth, mid, end and lobe UVs differ.
        for func in ["fn hair_ring(", "fn strand_specular("] {
            assert!(!body(func).contains("textureSample(sweep,"), "{func}");
        }
        assert!(shader.contains("if silk.has_sweep != 0u {\n            hair_sweep = textureSample(sweep, field_sampler, uv).r;"));
        assert!(shader.contains("root_distance_m(in.point, uv), hair_sweep)"));
        assert_eq!(shader.matches("textureSample(sweep,").count(), 6);
        // The iris reads depth at the surface, two steps along the protected ray, then the lobe.
        for sample in [
            "let hdmf = textureSample(sweep, field_sampler, in.uv);",
            "let mid = saturate(uv + 0.5 * protected_ray);",
            "let middle = 0.5 - textureSample(sweep, field_sampler, mid).g;",
            "let end_uv = saturate(uv + protected_ray);",
            "let last = -textureSample(sweep, field_sampler, end_uv).g;",
            "let lobe = textureSample(sweep, field_sampler, uv).r;",
        ] {
            assert_eq!(shader.matches(sample).count(), 1, "{sample}");
        }
        assert_eq!(shader.matches(" face_light(").count(), 2); // def + gated call
        assert_eq!(shader.matches(" recessed_uv(").count(), 2); // def + gated call
        assert!(shader.contains(
            "if silk.kind == FACE && silk.has_sweep != 0u {\n        let face_map = textureSample(sweep, field_sampler, uv);"
        ));
        assert!(shader.contains("else if silk.kind == IRIS && silk.has_sweep != 0u {"));

        // `portrait` must exit early when neutral/idle and skip texture read outside the mouth box.
        let portrait = body("fn portrait(");
        let (before_blend, after_blend) = portrait
            .split_once("if stroke_blend <= 0.0 {\n        return base;\n    }")
            .unwrap();
        assert!(!before_blend.contains("fwidth("));
        assert!(!before_blend.contains("textureSample"));
        let (before_region, after_region) = after_blend
            .split_once("if region <= 0.0 {\n        return base;\n    }")
            .unwrap();
        assert!(before_region.contains("fwidth(radius)"));
        assert!(!before_region.contains("textureSample"));
        assert!(after_region.contains("textureSampleGrad(paint, brush,"));
    }

    #[test]
    fn head_sunlight_gates_multi_tap_pcf_by_distance_past_near_cascade() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        let near = shader_f32("HEAD_PCF_NEAR_M");
        let far = shader_f32("HEAD_PCF_FAR_M");
        assert!(
            near > crate::scenery::NEAR_SHADOW_M && far > near,
            "{near} {far}"
        );
        let contact_near = shader_f32("CONTACT_SHADOW_NEAR_M");
        let contact_far = shader_f32("CONTACT_SHADOW_FAR_M");
        assert!(contact_near >= far && contact_far > contact_near);

        let (_, rest) = shader.split_once("fn head_sunlight(").unwrap();
        let body = rest.split_once("\n}\n").unwrap().0;
        let (fast, slow) = body
            .split_once("if distance_m >= HEAD_PCF_FAR_M {\n        return center;\n    }")
            .unwrap();
        assert_eq!(fast.matches("fetch_directional_shadow(").count(), 1);
        assert!(slow.contains("for (var i = 0u; i < 6u; i++)"));
        assert_eq!(slow.matches("fetch_directional_shadow(").count(), 1);
        assert!(slow.contains("smoothstep(HEAD_PCF_NEAR_M, HEAD_PCF_FAR_M, distance_m)"));

        // Blend curve keeps full 7-tap PCF through portraits and the 7 m cascade seam,
        // and fades monotonically to 0 at HEAD_PCF_FAR_M.
        let blend = |d: f32| {
            let t = ((d - near) / (far - near)).clamp(0.0, 1.0);
            1.0 - t * t * (3.0 - 2.0 * t)
        };
        assert_eq!(blend(0.68), 1.0);
        assert_eq!(blend(crate::scenery::NEAR_SHADOW_M), 1.0);
        assert_eq!(blend(near), 1.0);
        assert_eq!(blend(far), 0.0);
        assert_eq!(blend(far + 20.0), 0.0);
        let mut prev = 1.0;
        for step in 0..=20 {
            let d = near + (far - near) * (step as f32 / 20.0);
            let b = blend(d);
            assert!(b <= prev && (0.0..=1.0).contains(&b));
            prev = b;
        }
    }

    #[test]
    fn crease_line_defaults_exclude_faces_hair_eyes_and_skin() {
        // Opt-in default: manually constructed Silk materials carry zero crease ink.
        let default_silk = Silk::default();
        assert_eq!(default_silk.crease_strength, 0.0);
        assert_eq!(default_silk.crease_threshold, 0.0);

        for excluded in [
            0, FACE, HAIR, IRIS, LASH, SCLERA, DETAIL, SKIN, TIGHTS, HULL,
        ] {
            assert_eq!(crease(excluded), CreaseParams::OFF, "kind {excluded}");
        }
        for enabled in [CLOTH, SATIN, LACE, LEATHER, METAL, JEWEL] {
            let c = crease(enabled).sanitized();
            assert!(
                (0.1..=0.6).contains(&c.strength),
                "kind {enabled} strength {}",
                c.strength
            );
            assert!(
                (CREASE_MIN_THRESHOLD..=CREASE_MAX_THRESHOLD).contains(&c.threshold),
                "kind {enabled} threshold {}",
                c.threshold
            );
        }

        // Sanitization rejects non-finite or non-positive strength and clamps threshold.
        for bad in [0.0, -0.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                CreaseParams {
                    strength: bad,
                    threshold: 0.3,
                }
                .sanitized(),
                CreaseParams::OFF
            );
        }
        assert_eq!(
            CreaseParams {
                strength: 2.5,
                threshold: 0.01,
            }
            .sanitized(),
            CreaseParams {
                strength: 1.0,
                threshold: CREASE_MIN_THRESHOLD,
            }
        );
        assert_eq!(
            CreaseParams {
                strength: 0.5,
                threshold: f32::NAN,
            }
            .sanitized(),
            CreaseParams {
                strength: 0.5,
                threshold: CREASE_DEFAULT_THRESHOLD,
            }
        );

        // Dressing applies crease params only to enabled opaque surfaces, never face/hair/hulls.
        let mut app = dressing_app();
        let world = app.world_mut();
        let root = world.spawn(CustomAvatar).id();
        let spawn = |world: &mut World, name: &str, alpha_mode: AlphaMode| {
            let mut source = MToonMaterial {
                alpha_mode,
                ..default()
            };
            source.outline.mode = OutlineWidthMode::WorldCoordinates;
            source.outline.width_factor = 0.00055;
            let handle = world.resource_mut::<Assets<MToonMaterial>>().add(source);
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName(name.into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        };
        let face = spawn(world, "CS.face", AlphaMode::Opaque);
        let hair = spawn(world, "CS.lock0.hair", AlphaMode::Opaque);
        let trans_hair = spawn(world, "CS.lock1.hair", AlphaMode::Blend);
        let lash = spawn(world, "CS.lash", AlphaMode::Opaque);
        let skin = spawn(world, "CS.skin", AlphaMode::Opaque);
        let tights = spawn(world, "VH.Tights.tights", AlphaMode::Opaque);
        let wool = spawn(world, "VH.Suit.wool", AlphaMode::Opaque);
        let leather = spawn(world, "VH.BootLeather.leather", AlphaMode::Opaque);
        let metal = spawn(world, "VH.Silver.metal", AlphaMode::Opaque);
        app.update();

        let world = app.world();
        let silk_of = |e: Entity| {
            let handle = world.get::<MeshMaterial3d<Silk>>(e).unwrap();
            world.resource::<Assets<Silk>>().get(&handle.0).unwrap()
        };
        for clean in [face, hair, lash, skin, tights] {
            assert_eq!(silk_of(clean).crease_strength, 0.0);
        }
        // Transparent hair stays in MToon, never converted to opaque Silk.
        assert!(world.get::<MeshMaterial3d<Silk>>(trans_hair).is_none());
        for lined in [wool, leather, metal] {
            let mat = silk_of(lined);
            assert!(mat.crease_strength > 0.0 && mat.crease_threshold > 0.0);
            let hull = world.get::<Children>(lined).unwrap()[0];
            assert_eq!(silk_of(hull).kind, HULL);
            assert_eq!(silk_of(hull).crease_strength, 0.0);
        }
    }

    #[test]
    fn surface_crease_shader_is_uniform_guarded_bounded_and_distance_faded() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        let (_, rest) = shader.split_once("fn surface_crease(").unwrap();
        let body = rest.split_once("\n}\n").unwrap().0;
        let (before_guard, after_guard) = body
            .split_once("if silk.crease_strength <= 0.0 {\n        return 0.0;\n    }")
            .unwrap();
        assert!(!before_guard.contains("fwidth("));
        assert!(after_guard.contains("fwidth(n)"));
        assert!(after_guard.contains("fwidth(nv)"));

        let style_gain = shader_vec3("CREASE_STYLE_GAIN");
        // ZZZ is crisper than Hybrid, which is crisper than Endfield.
        assert!(style_gain.z > style_gain.x && style_gain.x > style_gain.y);
        assert!(style_gain.min_element() > 0.2 && style_gain.max_element() <= 1.0);
        let near = shader_f32("CREASE_NEAR_M");
        let far = shader_f32("CREASE_FAR_M");
        let aa_min = shader_f32("CREASE_AA_MIN");
        let aa_max = shader_f32("CREASE_AA_MAX");
        let fold_band = shader_f32("CREASE_FOLD_BAND");
        let max_darken = shader_f32("CREASE_MAX_DARKEN");
        assert!(near > 0.0 && far > near);
        assert!(aa_min > 0.0 && aa_max > aa_min);
        assert!(fold_band > 0.0 && max_darken > 0.0 && max_darken <= 0.6);

        let smoothstep = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let eval = |strength: f32,
                    threshold: f32,
                    nv: f32,
                    fw_nv: f32,
                    fold_rate: f32,
                    distance_m: f32,
                    style: usize| {
            if strength <= 0.0 {
                return 0.0;
            }
            let threshold = threshold.clamp(CREASE_MIN_THRESHOLD, CREASE_MAX_THRESHOLD);
            let fold = smoothstep(threshold, threshold + fold_band, fold_rate);
            let contour_edge = (0.65 * threshold).clamp(0.08, 0.35);
            let aa = (0.75 * fw_nv).clamp(aa_min, aa_max);
            let contour = (1.0 - smoothstep(contour_edge - aa, contour_edge + aa, nv))
                * smoothstep(0.06, 0.22, fold_rate);
            let raw = fold.max(0.85 * contour);
            let dist_fade = 1.0 - smoothstep(near, far, distance_m);
            (raw * strength.clamp(0.0, 1.0) * style_gain[style] * dist_fade).clamp(0.0, max_darken)
        };

        // Disabled materials and flat surfaces produce zero darkening.
        assert_eq!(eval(0.0, 0.30, 0.05, 0.05, 0.8, 2.0, 2), 0.0);
        assert_eq!(eval(0.5, 0.30, 0.8, 0.01, 0.0, 2.0, 2), 0.0);
        // Past far distance, crease lines fade completely to zero.
        assert_eq!(eval(1.0, 0.25, 0.0, 0.05, 1.0, far, 2), 0.0);
        assert_eq!(eval(1.0, 0.25, 0.0, 0.05, 1.0, far + 10.0, 2), 0.0);
        // Sharp folds darken cleanly across styles and stay bounded by CREASE_MAX_DARKEN.
        let endfield = eval(0.42, 0.30, 0.7, 0.02, 0.65, 2.0, 1);
        let hybrid = eval(0.42, 0.30, 0.7, 0.02, 0.65, 2.0, 0);
        let zzz = eval(0.42, 0.30, 0.7, 0.02, 0.65, 2.0, 2);
        assert!(0.0 < endfield && endfield < hybrid && hybrid < zzz && zzz <= max_darken);
        // Monotonic distance fade between near and far.
        let mut prev = 1.0_f32;
        for step in 0..=20 {
            let d = near + (far - near) * (step as f32 / 20.0);
            let v = eval(0.5, 0.30, 0.1, 0.04, 0.6, d, 2);
            assert!(v.is_finite() && v <= prev + 1e-6 && v <= max_darken);
            prev = v;
        }
    }

    #[test]
    fn deduplicated_hull_normals_weld_seams_resist_skew_and_stay_unit_outward() {
        // 1. Cube corner: 3 coincident vertices on orthogonal faces get identical miter normal.
        let pos = [[1.0, 2.0, 3.0], [1.00001, 2.0, 3.0], [1.0, 1.99999, 3.0]];
        let nrm = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let welded = deduplicated_hull_normals(&pos, &nrm);
        let expected = Vec3::ONE.normalize();
        for n in &welded {
            let v = Vec3::from_array(*n);
            assert!(v.abs_diff_eq(expected, 1e-5), "{v} != {expected}");
        }
        assert_eq!(welded[0], welded[1]);
        assert_eq!(welded[1], welded[2]);

        // 2. UV-split flat face: two +Z vertices and one +X vertex at the same edge must
        // collapse the duplicate +Z normal so the corner miter stays balanced at 45 degrees.
        let seam_pos = [[0.5, 0.0, 0.0]; 3];
        let seam_nrm = [[0.0, 0.0, 1.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        let seam = deduplicated_hull_normals(&seam_pos, &seam_nrm);
        let bisect = Vec3::new(1.0, 0.0, 1.0).normalize();
        for n in &seam {
            assert!(Vec3::from_array(*n).abs_diff_eq(bisect, 1e-5), "{n:?}");
        }

        // 3. Zero-thickness double-sided sheet: opposing normals (+Z, -Z) never cancel to 0/NaN.
        let sheet_pos = [[0.0, 1.0, 0.0]; 2];
        let sheet_nrm = [[0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
        let sheet = deduplicated_hull_normals(&sheet_pos, &sheet_nrm);
        assert!(Vec3::from_array(sheet[0]).abs_diff_eq(Vec3::Z, 1e-5));
        assert!(Vec3::from_array(sheet[1]).abs_diff_eq(Vec3::NEG_Z, 1e-5));

        // 4. Degenerate & non-finite inputs always yield finite unit normals.
        let bad_pos = [
            [f32::NAN, 0.0, 0.0],
            [f32::INFINITY, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let bad_nrm = [
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 2.0],
            [f32::NAN, 1.0, 0.0],
            [0.0, 0.0, 0.0],
        ];
        let safe = deduplicated_hull_normals(&bad_pos, &bad_nrm);
        assert_eq!(safe.len(), 4);
        for n in safe {
            let v = Vec3::from_array(n);
            assert!(v.is_finite() && (v.length() - 1.0).abs() < 1e-5, "{v}");
        }

        // 5. Mesh baking is idempotent and `dress` bakes shared meshes only for outlined parts.
        let mut app = dressing_app();
        app.init_resource::<Assets<Mesh>>();
        let make_mesh = |world: &mut World| {
            let mut mesh = Mesh::new(
                bevy::mesh::PrimitiveTopology::TriangleList,
                bevy::asset::RenderAssetUsages::default(),
            );
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos.to_vec());
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, nrm.to_vec());
            world.resource_mut::<Assets<Mesh>>().add(mesh)
        };
        let world = app.world_mut();
        let root = world.spawn(Aster).id();
        let skin_mesh = make_mesh(world);
        let iris_mesh = make_mesh(world);
        let skin_mat = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let iris_mat = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let skin_entity = world
            .spawn((
                ChildOf(root),
                GltfMaterialName("skin".into()),
                Mesh3d(skin_mesh.clone()),
                SkinnedMesh::default(),
                MeshMaterial3d(skin_mat),
            ))
            .id();
        world.spawn((
            ChildOf(root),
            GltfMaterialName("iris".into()),
            Mesh3d(iris_mesh.clone()),
            SkinnedMesh::default(),
            MeshMaterial3d(iris_mat),
        ));
        app.update();

        let world = app.world();
        // Hull shares the exact same mesh handle so mesh_lod and soft_tissue stay coupled.
        let hull = world.get::<Children>(skin_entity).unwrap()[0];
        assert_eq!(world.get::<Mesh3d>(hull).unwrap().0, skin_mesh);
        let meshes = world.resource::<Assets<Mesh>>();
        let baked = meshes.get(&skin_mesh).unwrap();
        assert!(baked.contains_attribute(ATTRIBUTE_HULL_NORMAL));
        // Iris carries no hull, so its mesh is untouched.
        assert!(
            !meshes
                .get(&iris_mesh)
                .unwrap()
                .contains_attribute(ATTRIBUTE_HULL_NORMAL)
        );
        // Re-baking is a no-op.
        let mut cloned = baked.clone();
        assert!(!bake_hull_normals(&mut cloned));
    }

    #[test]
    fn high_valence_hull_normals_have_no_directional_bias() {
        // 24 directions on a cone about +Z. Those past the sixteenth are also
        // split, as at a UV seam, and must still count once.
        let cone: Vec<[f32; 3]> = (0..24)
            .map(|i| {
                let turn = i as f32 * std::f32::consts::TAU / 24.;
                Vec3::new(turn.cos(), turn.sin(), 1.).normalize().to_array()
            })
            .collect();
        let mut normals = cone.clone();
        normals.extend_from_slice(&cone[16..]);
        normals.extend_from_slice(&cone[16..]);
        let positions = vec![[0.1, 0.2, 0.3]; normals.len()];
        for _ in 0..2 {
            for n in deduplicated_hull_normals(&positions, &normals) {
                assert!(Vec3::from_array(n).abs_diff_eq(Vec3::Z, 1e-5), "{n:?}");
            }
            normals.reverse();
        }
    }

    #[test]
    fn brushed_metal_lobe_is_never_negative_at_grazing_or_opposing_angles() {
        let limit = shader_f32("METAL_ANISO_LIMIT");
        assert!((limit - (2.4 + 0.05)).abs() < 1e-6);
        // `anisotropic_sheen` with a full-height lobe, which bounds the real one.
        let gloss = |n: Vec3, eye: Vec3, sun: Vec3, sharp: f32| {
            let half = (eye + sun).try_normalize().unwrap_or(n);
            let strand = (Vec3::Y - n * n.y) / (Vec3::Y - n * n.y).length().max(1e-5);
            let th = strand.dot(half) / strand.length().max(1e-5);
            let band = (1. - th * th).max(0.).sqrt().powf(sharp);
            let schlick = 0.25 + 0.75 * (1. - eye.dot(half).clamp(0., 1.)).max(0.).powi(5);
            band * schlick * smoothstep(0., 0.3, n.dot(half))
        };
        let angles: Vec<Vec3> = (0..24)
            .flat_map(|i| {
                let turn = Quat::from_rotation_x(i as f32 * std::f32::consts::TAU / 24.);
                [turn * Vec3::Z, turn * Vec3::new(1., 0., 0.001).normalize()]
            })
            .collect();
        let mut darkest = f32::MAX;
        for &eye in &angles {
            for &sun in angles.iter().chain([&-eye]) {
                for sharp in [8., 64.] {
                    let lobe = 2.4 * gloss(Vec3::Z, eye, sun, sharp);
                    for brushed in [-1., -0.5, 0., 1.] {
                        let out = (lobe + 0.05 * brushed).clamp(0., limit);
                        assert!(out.is_finite() && (0. ..=limit).contains(&out));
                        darkest = darkest.min(lobe + 0.05 * brushed);
                    }
                }
            }
        }
        // The sweep reaches the case the clamp exists for.
        assert!(darkest < 0., "{darkest}");
    }

    #[test]
    fn iris_caustic_stays_bounded_from_night_to_intense_light() {
        let limit = shader_f32("CAUSTIC_LIMIT");
        assert!((limit - (0.38 + 0.54)).abs() < 1e-6);
        let shader = include_str!("silk.wesl");
        for line in [
            "let lit = saturate(light);",
            "let caustic = clamp(0.38 * core + 0.54 * lit * pool, 0.0, CAUSTIC_LIMIT);",
            "return (0.75 + 1.15 * lit) * reflection + caustic;",
        ] {
            assert!(shader.contains(line), "{line}");
        }
        let caustic = |light: f32, core: f32, pool: f32| {
            (0.38 * core + 0.54 * light.clamp(0., 1.) * pool).clamp(0., limit)
        };
        let lights = [-1e9, -1., 0., 0.05, 0.5, 1., 40., 1e9, f32::INFINITY];
        let mut previous = 0.;
        for light in lights {
            for (core, pool) in [(0., 0.), (1., 0.), (0., 1.), (1., 1.)] {
                let out = caustic(light, core, pool);
                assert!(out.is_finite() && (0. ..=limit).contains(&out), "{light}");
            }
            let glow = caustic(light, 1., 1.);
            assert!(glow >= previous, "{light}");
            previous = glow;
        }
        // The soft crescent survives shade and reaches its full strength by day.
        assert!((caustic(0., 1., 1.) - 0.38).abs() < 1e-6);
        assert!((caustic(1., 1., 1.) - limit).abs() < 1e-6);
    }

    #[test]
    fn hull_push_width_stays_within_one_to_three_pixels_and_world_cap() {
        let shader = include_str!("silk.wesl");
        let px_min = shader_f32("HULL_PX_MIN");
        let px_near = shader_f32("HULL_PX_NEAR");
        let px_far = shader_f32("HULL_PX_FAR");
        let px_max = shader_f32("HULL_PX_MAX");
        let near_m = shader_f32("HULL_NEAR_M");
        let far_m = shader_f32("HULL_FAR_M");
        let max_w = shader_f32("HULL_MAX_WIDTH_M");

        assert_eq!(px_min, 1.0);
        assert_eq!(px_max, 3.0);
        assert!(px_min <= px_far && px_far < px_near && px_near <= px_max);
        assert!(near_m > 0.0 && far_m > near_m);
        assert_eq!(max_w, 0.022);
        assert!(shader.contains("@if(HULL_NORMALS)"));
        assert!(shader.contains("@location(11) normal: vec3<f32>"));

        let smoothstep = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let eval_width = |clip_w: f32,
                          viewport_h: f32,
                          proj_y: f32,
                          custom: bool,
                          outline_width_m: f32,
                          alpha: f32| {
            let depth = clip_w.max(0.0);
            let t = smoothstep(near_m, far_m, depth);
            let pixels = (px_near + (px_far - px_near) * t).clamp(px_min, px_max);
            let denom = (viewport_h * proj_y.abs()).max(1e-4);
            let mut width = (2.0 * pixels * depth / denom).min(max_w);
            if custom {
                let outline_m = outline_width_m.max(0.0);
                width *= (outline_m / 0.00055).clamp(0.0, 1.0) * alpha.clamp(0.0, 1.0);
            }
            (pixels, width.clamp(0.0, max_w))
        };

        // Across 1080p viewports and all depths, pixel thickness stays in [1, 3] px
        // and world extrusion stays finite in [0, HULL_MAX_WIDTH_M].
        let viewport_h = 1080.0_f32;
        let proj_y = 1.732_050_8_f32; // ~60 deg vertical FOV
        for clip_w in [-5.0, 0.0, 0.25, 0.65, 2.0, 5.0, 9.0, 30.0, 500.0] {
            let (px, bundled) = eval_width(clip_w, viewport_h, proj_y, false, 0.0, 1.0);
            assert!((1.0..=3.0).contains(&px), "{clip_w} {px}");
            assert!(bundled.is_finite() && (0.0..=max_w).contains(&bundled));
            if clip_w <= 0.0 {
                assert_eq!(bundled, 0.0);
            } else {
                assert!(bundled > 0.0);
                let screen_px = bundled * viewport_h * proj_y / (2.0 * clip_w);
                assert!(screen_px <= 3.0 + 1e-4, "{clip_w} {screen_px}");
            }
            // Custom masked stroke respects alpha and rejects negative width.
            let (_, masked_half) = eval_width(clip_w, viewport_h, proj_y, true, 0.00055, 0.5);
            assert!((masked_half - 0.5 * bundled).abs() < 1e-6);
            let (_, zero_neg) = eval_width(clip_w, viewport_h, proj_y, true, -0.01, 1.0);
            assert_eq!(zero_neg, 0.0);
        }
        // Degenerate viewport or projection never yields NaN/Inf.
        for (vh, py) in [(0.0, proj_y), (viewport_h, 0.0), (0.0, 0.0)] {
            let (_, w) = eval_width(2.0, vh, py, false, 0.0, 1.0);
            assert!(w.is_finite() && (0.0..=max_w).contains(&w));
        }
    }

    #[test]
    fn hull_normal_bake_handles_extracted_and_missing_attribute_meshes_without_panicking() {
        use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology};

        // 1. Extracted mesh: CPU attributes moved to RenderWorld must never panic.
        let mut extracted = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::RENDER_WORLD,
        );
        extracted.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]; 3]);
        extracted.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 3]);
        extracted.take_gpu_data().unwrap();
        assert!(
            extracted
                .try_contains_attribute(ATTRIBUTE_HULL_NORMAL)
                .is_err()
        );
        assert!(!needs_hull_normal_bake(&extracted));
        assert!(!bake_hull_normals(&mut extracted));

        // 2. Missing-attribute, empty, and mismatched meshes return false cleanly.
        let mut empty = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        let mut positions_only = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        positions_only.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]; 3]);
        let mut normals_only = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        normals_only.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 3]);
        let mut mismatched = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        mismatched.insert_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0, 0.0, 0.0]; 3]);
        mismatched.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 2]);

        for mesh in [
            &mut empty,
            &mut positions_only,
            &mut normals_only,
            &mut mismatched,
        ] {
            assert!(!needs_hull_normal_bake(mesh));
            assert!(!bake_hull_normals(mesh));
            assert!(matches!(
                mesh.try_contains_attribute(ATTRIBUTE_HULL_NORMAL),
                Ok(false)
            ));
        }

        // 3. `dress` handles both extracted and missing-attribute meshes cleanly and still
        // spawns the InkHull so the shader falls back to the vertex normal.
        let mut app = dressing_app();
        app.init_resource::<Assets<Mesh>>();
        let world = app.world_mut();
        let root = world.spawn(Aster).id();
        let extracted_handle = world.resource_mut::<Assets<Mesh>>().add(extracted);
        let missing_handle = world.resource_mut::<Assets<Mesh>>().add(positions_only);
        let spawn_skin = |world: &mut World, mesh: Handle<Mesh>| {
            let mat = world
                .resource_mut::<Assets<MToonMaterial>>()
                .add(MToonMaterial::default());
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName("skin".into()),
                    Mesh3d(mesh),
                    SkinnedMesh::default(),
                    MeshMaterial3d(mat),
                ))
                .id()
        };
        let extracted_entity = spawn_skin(world, extracted_handle.clone());
        let missing_entity = spawn_skin(world, missing_handle.clone());
        app.update();

        let world = app.world();
        for entity in [extracted_entity, missing_entity] {
            assert!(world.get::<MeshMaterial3d<Silk>>(entity).is_some());
            let hull = world.get::<Children>(entity).unwrap()[0];
            assert!(world.get::<InkHull>(hull).is_some());
        }
        let meshes = world.resource::<Assets<Mesh>>();
        assert!(
            meshes
                .get(&extracted_handle)
                .unwrap()
                .try_contains_attribute(ATTRIBUTE_HULL_NORMAL)
                .is_err()
        );
        assert!(matches!(
            meshes
                .get(&missing_handle)
                .unwrap()
                .try_contains_attribute(ATTRIBUTE_HULL_NORMAL),
            Ok(false)
        ));
    }

    #[test]
    fn hull_push_direction_preserves_morphed_and_deformed_normals() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        let (_, surface_rest) = shader.split_once("fn surface(").unwrap();
        let surface_body = surface_rest.split_once("\n}\n").unwrap().0;
        let (before_morph, after_morph) = surface_body.split_once("@if(MORPH_TARGETS)").unwrap();
        assert!(before_morph.contains("let rest_local_normal = v.normal;"));
        assert!(after_morph.contains("push_n = hull_push_direction(rest_n, n, posed_hull);"));
        assert!(shader.contains("fn hull_push_direction("));

        let smoothstep = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let eval = |rest_n: Vec3, deformed_n: Vec3, posed_hull: Vec3| -> Vec3 {
            let rest_len = rest_n.length();
            let def_len = deformed_n.length();
            if def_len <= 1e-6 {
                return Vec3::Y;
            }
            let n = deformed_n / def_len;
            let hull_len = posed_hull.length();
            if rest_len <= 1e-6 || hull_len <= 1e-6 {
                return n;
            }
            let a = rest_n / rest_len;
            let hull_n = posed_hull / hull_len;
            let agreement = smoothstep(0.0, shader_f32("HULL_MITER_FADE"), hull_n.dot(a));
            let c = a.dot(n).clamp(-1.0, 1.0);
            let keep = smoothstep(0.0, 0.5, c) * agreement;
            if keep <= 0.0 {
                return n;
            }
            let v = a.cross(n);
            let rotated = hull_n * c + v.cross(hull_n) + v * (v.dot(hull_n) / (1.0 + c));
            let blended = n.lerp(rotated, keep);
            let out_len = blended.length();
            if out_len > 1e-6 && blended.dot(n) > 0.0 {
                blended / out_len
            } else {
                n
            }
        };

        // 1. Undeformed cube corner keeps the exact welded miter normal.
        let corner_hull = Vec3::ONE.normalize();
        let undeformed = eval(Vec3::X, Vec3::X, corner_hull);
        assert!(undeformed.abs_diff_eq(corner_hull, 1e-5));

        // 2. Smooth vertex (hull == rest) tracks any morphed/deformed normal with zero lag.
        for deg in [15.0_f32, 45.0, 75.0, 120.0, 180.0] {
            let deformed = Quat::from_rotation_x(deg.to_radians()) * Vec3::Z;
            let out = eval(Vec3::Z, deformed, Vec3::Z);
            assert!(out.is_finite() && (out.length() - 1.0).abs() < 1e-5);
            assert!(
                out.abs_diff_eq(deformed, 1e-5),
                "deg={deg}: out={out} deformed={deformed}"
            );
        }

        // 3. Coherent 30 deg morph/regional rotation across a hard edge transports both seam
        // sides identically and preserves outward orientation relative to the deformed surface.
        let rot = Quat::from_rotation_y(30.0_f32.to_radians());
        let miter = Vec3::new(1.0, 0.0, 1.0).normalize();
        let side_a = eval(Vec3::X, rot * Vec3::X, miter);
        let side_b = eval(Vec3::Z, rot * Vec3::Z, miter);
        let expected_miter = rot * miter;
        assert!(side_a.abs_diff_eq(expected_miter, 1e-5));
        assert!(side_b.abs_diff_eq(expected_miter, 1e-5));
        assert!(side_a.dot(rot * Vec3::X) > 0.7);
        assert!(side_b.dot(rot * Vec3::Z) > 0.7);

        // 4. Severe deformation (>60 deg) blends smoothly back to `deformed_n`, and >=90 deg
        // drops the rest miter entirely without NaN or inversion.
        for deg in [65.0_f32, 80.0, 90.0, 135.0, 180.0] {
            let deformed = Quat::from_rotation_y(deg.to_radians()) * Vec3::X;
            let out = eval(Vec3::X, deformed, miter);
            assert!(out.is_finite() && (out.length() - 1.0).abs() < 1e-5);
            assert!(
                out.dot(deformed) > 0.7,
                "deg={deg} dot={}",
                out.dot(deformed)
            );
            if deg >= 90.0 {
                assert!(out.abs_diff_eq(deformed, 1e-5), "deg={deg}");
            }
        }

        // 5. Inverted or degenerate baked hull normals fall back cleanly to `deformed_n`.
        assert!(eval(Vec3::Z, Vec3::X, Vec3::NEG_Z).abs_diff_eq(Vec3::X, 1e-5));
        assert!(eval(Vec3::ZERO, Vec3::X, miter).abs_diff_eq(Vec3::X, 1e-5));
        assert!(eval(Vec3::Z, Vec3::X, Vec3::ZERO).abs_diff_eq(Vec3::X, 1e-5));
        assert_eq!(eval(Vec3::Z, Vec3::ZERO, miter), Vec3::Y);

        // 6. A baked miter swinging through a right angle to its normal never steps.
        assert!(shader.contains("let keep = smoothstep(0.0, 0.5, c) * agreement;"));
        let deformed = Quat::from_rotation_y(20.0_f32.to_radians()) * Vec3::X;
        let mut previous = None;
        for step in 0..=400 {
            let angle = (70.0 + step as f32 * 0.1).to_radians();
            let out = eval(Vec3::X, deformed, Quat::from_rotation_y(angle) * Vec3::X);
            assert!(out.is_finite() && (out.length() - 1.0).abs() < 1e-5);
            if let Some(last) = previous {
                assert!(out.distance(last) < 0.02, "step {step}: {last} -> {out}");
            }
            previous = Some(out);
        }
    }

    #[test]
    fn metal_semi_pbr_preserves_anisotropy_and_keeps_silk_192_bytes() {
        use bevy::render::render_resource::ShaderType;
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            192
        );
        let shader = include_str!("silk.wesl");
        for snippet in [
            "var metal_aniso = vec3<f32>(0.0);",
            "metal_aniso = base * clamp(2.4 * gloss + 0.05 * brushed, 0.0, METAL_ANISO_LIMIT);",
            "} else if silk.kind == METAL {",
            "let aniso = saturate(silk.fabric.z);",
            "accent = mix(specular, specular * 0.45 + metal_aniso * wide * 0.75, aniso);",
            "select(surface.metallic, 0.65 * surface.metallic, silk.kind == METAL)",
        ] {
            assert!(shader.contains(snippet), "silk.wesl missing: {snippet}");
        }
        // CPU mirror: verify METAL anisotropy (0.7) materially adds brushed lobe over pure GGX
        // while isotropic metal (aniso = 0.0) reduces cleanly to pure GGX.
        let silver = fabric("VH.Silver.metal", METAL);
        assert!((silver.z - 0.7).abs() < 1e-6);
        let spec = Vec3::new(0.40, 0.42, 0.46);
        let aniso_lobe = Vec3::new(1.10, 1.15, 1.24);
        let wide = 0.85_f32;
        let eval = |aniso: f32| spec.lerp(spec * 0.45 + aniso_lobe * wide * 0.75, aniso);
        assert!(eval(0.0).abs_diff_eq(spec, 1e-6));
        let brushed = eval(silver.z);
        assert!(
            brushed.is_finite() && brushed.cmpgt(spec).all(),
            "{brushed}"
        );
    }

    fn eval_iris(blink: f32, uv_y: f32) -> (f32, f32) {
        let smoothstep = |lo: f32, hi: f32, x: f32| {
            let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let lid_drop = 0.58 * blink;
        let lid_shadow = 0.81 + 0.19 * smoothstep(0.08 + lid_drop, 0.43 + lid_drop, uv_y);
        let lid_close = 1.0 - 0.72 * smoothstep(0.55, 0.98, blink);
        (lid_shadow * lid_close, lid_catch(blink, uv_y))
    }

    /// Mirror of `lid_catch`.
    fn lid_catch(blink: f32, v: f32) -> f32 {
        let drop = 0.58 * blink;
        (1. - smoothstep(0.20, 0.88, blink)) * smoothstep(drop - 0.12, drop, v)
    }

    /// Mirror of `corneal_refraction`: bent tangent and the cosine inside the eye.
    fn corneal_refraction(view_uv: Vec2, facing: f32, ior: f32) -> (Vec2, f32) {
        let incidence = facing.clamp(0., 1.);
        let sine_squared = (1. - incidence * incidence) / (ior * ior);
        (view_uv / ior, (1. - sine_squared).max(0.).sqrt())
    }

    /// Mirror of `recessed_uv` over a height field instead of the packed map.
    fn recessed_uv(uv: Vec2, view_uv: Vec2, facing: f32, height: impl Fn(Vec2) -> f32) -> Vec2 {
        let saturate = |p: Vec2| p.clamp(Vec2::ZERO, Vec2::ONE);
        let boost = 1. + 0.6 * ((facing * facing + 0.25).sqrt().recip() - 1.);
        let ray = -view_uv * 0.16 * boost;
        let bounded = ray / (1. + ray.length_squared() / 0.25).sqrt();
        let depth = 1. - height(uv);
        let ray = bounded * smoothstep(0., 0.20, depth);
        let middle = 0.5 - height(saturate(uv + 0.5 * ray));
        let last = -height(saturate(uv + ray));
        let second = middle > 0.;
        let (before, after) = if second {
            (middle, last)
        } else {
            (depth, middle)
        };
        let hit = if second { 0.5 } else { 0. } + 0.5 * before / (before - after).max(1e-6);
        saturate(uv + hit * ray)
    }

    /// A recessed bowl with a white rim, as in `generate_yura_face_maps.py`.
    fn iris_bowl(uv: Vec2) -> f32 {
        let rho = smoothstep(0.150, 0.455, uv.distance(Vec2::splat(0.5)));
        0.12 + 0.88 * rho
    }

    #[test]
    fn corneal_refraction_mirrors_the_shader_and_only_reaches_mapped_eyes() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for line in [
            "let incidence = saturate(facing);",
            "let sine_squared = (1.0 - incidence * incidence) / (CORNEA_IOR * CORNEA_IOR);",
            "return vec3<f32>(view_uv / CORNEA_IOR, sqrt(max(1.0 - sine_squared, 0.0)));",
            "let boost = mix(1.0, inverseSqrt(facing * facing + 0.25), 0.6);",
            "let depth_scale = 0.16;",
            "let bounded = ray * inverseSqrt(1.0 + dot(ray, ray) / (max_offset * max_offset));",
            "let hit = select(0.0, 0.5, second) + 0.5 * fraction;",
            "return saturate(uv + hit * protected_ray);",
            "return smoothstep(PUPIL_RADIUS_UV, PUPIL_RADIUS_UV + PUPIL_FADE_UV, length(iris_uv - 0.5));",
        ] {
            assert_eq!(shader.matches(line).count(), 1, "{line}");
        }
        // Refraction, depth and mask all live in the mapped branch. The glint reads
        // the surface UV and the mask reads the refracted one.
        let (before, rest) = shader
            .split_once("} else if silk.kind == IRIS && silk.has_sweep != 0u {\n        let frame")
            .unwrap();
        let mapped = rest.split_once("\n    }\n").unwrap().0;
        for line in [
            "let entry = corneal_refraction(frame * eye, dot(n, eye));\n        uv = recessed_uv(in.uv, entry.xy, entry.z, hdmf.g);",
            "let clear = off_pupil(uv);",
            "* smoothstep(0.15, 1.0, light) * clear;",
            "cornea = (0.30 * hdmf.b + corneal_highlights(in.uv, motion, light)) * clear;",
        ] {
            assert_eq!(mapped.matches(line).count(), 1, "{line}");
        }
        assert_eq!(shader.matches("corneal_refraction(").count(), 2); // def + gated call
        assert_eq!(shader.matches("off_pupil(").count(), 2);
        // Aster keeps the painted parallax. Unmapped custom eyes keep their one glint.
        assert!(before.ends_with(
            "if silk.custom == 0u && silk.kind == IRIS {\n        let depth = max(0.0, 1.0 - 4.0 * dot(uv - 0.5, uv - 0.5));\n        uv += depth * vec2<f32>(gaze.x, -gaze.y) * 0.075 / max(gaze.z, 0.5);\n    "
        ));
        assert!(shader.contains(
            "} else if silk.kind == IRIS {\n            let center = vec2<f32>(0.36, 0.32) + vec2<f32>(0.12, -0.08) * gaze.xy;"
        ));
    }

    #[test]
    fn corneal_refraction_is_finite_in_bounds_and_never_reverses() {
        let ior = shader_f32("CORNEA_IOR");
        assert_eq!(ior, 1.376);
        let slowest = (1. - 1. / (ior * ior)).sqrt();
        assert!(slowest > 0.68);
        for degrees in 0..=100 {
            // Past 90 degrees an interpolated normal can turn from the viewer.
            let (sine, facing) = (degrees as f32).to_radians().sin_cos();
            for turn in 0..16 {
                let toward = Vec2::from_angle(turn as f32 * std::f32::consts::TAU / 16.);
                let view_uv = toward * sine;
                let (bent, inside) = corneal_refraction(view_uv, facing, ior);
                assert!(bent.is_finite() && (slowest - 1e-6..=1.).contains(&inside));
                assert!(bent.dot(view_uv) >= 0.);
                if facing >= 0. {
                    // Snell, and the bent direction stays a unit vector.
                    assert!((bent.length() * ior - sine).abs() < 1e-5);
                    assert!((bent.length_squared() + inside * inside - 1.).abs() < 1e-5);
                }
                for x in 0..=10 {
                    for y in 0..=10 {
                        let uv = Vec2::new(x as f32, y as f32) / 10.;
                        let seen = recessed_uv(uv, bent, inside, iris_bowl);
                        assert!(seen.is_finite(), "{uv} {degrees}");
                        assert!(seen.cmpge(Vec2::ZERO).all() && seen.cmple(Vec2::ONE).all());
                        // The iris only slides away from the viewer, in every quadrant
                        // and so for either mirrored eye.
                        let shift = seen - uv;
                        assert!(shift.dot(view_uv) <= 1e-6, "{uv} {degrees}");
                        let straight = recessed_uv(uv, view_uv, facing.max(0.), iris_bowl);
                        if uv == Vec2::splat(0.5) {
                            assert!(shift.length() <= straight.distance(uv) + 1e-6);
                        }
                        if iris_bowl(uv) == 1. {
                            assert_eq!(seen, uv, "the limbus stays put");
                        }
                    }
                }
            }
        }
        // An index of one is the unbent ray. Collapsed UVs give a zero ray.
        let (same, inside) = corneal_refraction(Vec2::new(0.6, 0.), 0.8, 1.);
        assert_eq!(same, Vec2::new(0.6, 0.));
        assert!((inside - 0.8).abs() < 1e-6);
        let (still, inside) = corneal_refraction(Vec2::ZERO, 0., ior);
        let uv = Vec2::new(0.3, 0.6);
        assert_eq!(recessed_uv(uv, still, inside, iris_bowl), uv);
    }

    #[test]
    fn corneal_glint_opposes_the_caustic_and_clears_pupil_and_blink() {
        let shader = include_str!("silk.wesl");
        // Both read the surface UV and take the same drift with opposite signs.
        let top = "(uv - vec2<f32>(0.36, 0.32) - motion) * vec2<f32>(0.9, 1.1)";
        let lower = "(uv - vec2<f32>(0.60, 0.73) + 0.65 * motion) * vec2<f32>(0.65, 1.2)";
        assert!(shader.contains(top) && shader.contains(lower));
        assert!(shader.contains("let motion = drift * min(1.0, 0.05 / max(length(drift), 1e-6));"));
        for turn in 0..16 {
            let motion = 0.05 * Vec2::from_angle(turn as f32 * std::f32::consts::TAU / 16.);
            let glint = Vec2::new(0.36, 0.32) + motion;
            let caustic = Vec2::new(0.60, 0.73) - 0.65 * motion;
            assert!((glint - Vec2::new(0.36, 0.32)).dot(caustic - Vec2::new(0.60, 0.73)) < 0.);
            for center in [glint, caustic] {
                assert!(center.cmpge(Vec2::ZERO).all() && center.cmple(Vec2::ONE).all());
            }
        }

        let (radius, fade) = (shader_f32("PUPIL_RADIUS_UV"), shader_f32("PUPIL_FADE_UV"));
        assert!(fade > 0.);
        let off_pupil = |uv: Vec2| smoothstep(radius, radius + fade, uv.distance(Vec2::splat(0.5)));
        for step in 0..=100 {
            let r = step as f32 / 100. * 0.5;
            let clear = off_pupil(Vec2::new(0.5 + r, 0.5));
            assert!((0. ..=1.).contains(&clear));
            if r < radius {
                assert_eq!(clear, 0., "{r}");
            }
            if r > radius + fade {
                assert_eq!(clear, 1., "{r}");
            }
        }
        // The open eye still shows its glint, seen straight on.
        assert_eq!(off_pupil(Vec2::new(0.36, 0.32)), 1.);

        // Mapped and unmapped eyes both end in `glint_vis`, zero from 0.88 up.
        assert!(shader.contains(
            "accent = (iris_light * (0.12 + base) + silk.highlight.rgb * cornea) * glint_vis;"
        ));
        assert!(shader.contains("spot)) * glint_vis;"));
        for step in 0..=100 {
            let blink = step as f32 / 100.;
            let (_, glint) = eval_iris(blink, 0.5);
            assert!((0. ..=1.).contains(&glint));
            if blink >= 0.88 {
                assert_eq!(glint, 0., "{blink}");
            }
        }
    }

    #[test]
    fn custom_face_map_ba_channels_and_custom_iris_blink_contract() {
        use bevy::render::render_resource::{ShaderType, TextureFormat};
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            192
        );
        let shader = include_str!("silk.wesl");
        for snippet in [
            "const SWEEP_PRESENT: u32 = 1u;",
            "const SWEEP_FACE_AUX_BA: u32 = 2u;",
            "} else if (silk.has_sweep & SWEEP_FACE_AUX_BA) != 0u {",
            "let face_aux = face_map.ba;",
            "const FACE_BLUSH_TINT: vec3<f32> = ",
            "const FACE_BLUSH_STRENGTH: f32 = ",
            "const FACE_BLUSH_SCATTER: f32 = ",
            "const FACE_MAP_AO_WEIGHT: f32 = ",
            "let lid_drop = 0.58 * blink;",
            "let lid_close = 1.0 - 0.72 * smoothstep(0.55, 0.98, blink);",
            "let glint_vis = lid_catch(blink, in.uv.y);",
        ] {
            assert!(shader.contains(snippet), "silk.wesl missing: {snippet}");
        }

        // 1. Face-map B/A CPU mirror gated on SWEEP_FACE_AUX_BA:
        // external RGB map (0.5, 0.5, 1.0, 1.0) applies zero blush when flag is off,
        // while authored Yura RGBA maps apply cheek blush (B > 0) and warm peach AO (A < 1).
        let blush_tint = shader_vec3("FACE_BLUSH_TINT");
        let blush_strength = shader_f32("FACE_BLUSH_STRENGTH");
        let blush_scatter = shader_f32("FACE_BLUSH_SCATTER");
        let ao_weight = shader_f32("FACE_MAP_AO_WEIGHT");
        let skin_ao_bias = shader_vec3("SKIN_AO_BIAS");
        assert!(blush_tint.x > blush_tint.y && blush_tint.y >= blush_tint.z);

        let eval_face_aux = |has_sweep: u32, rgba: Vec4, key_in: f32| {
            if (has_sweep & SWEEP_FACE_AUX_BA) == 0 {
                return (Vec3::ONE, 0.0_f32, key_in, Vec3::ONE);
            }
            let blush = rgba.z.clamp(0.0, 1.0);
            let base_mul = Vec3::ONE.lerp(blush_tint, blush * blush_strength);
            let scatter_add = blush * blush_scatter * key_in;
            let occ = (1.0 - rgba.w.clamp(0.0, 1.0)) * ao_weight;
            let key_out = key_in * (1.0 - 0.55 * occ);
            let shade_mul = (Vec3::ONE - occ * skin_ao_bias).clamp(Vec3::ZERO, Vec3::ONE);
            (base_mul, scatter_add, key_out, shade_mul)
        };

        // Regression: external RGB face map (0.5, 0.5, 1.0, 1.0) with authored-map flag off
        // must apply zero blush and zero auxiliary occlusion even when B == 1.0.
        let external_rgb_texel = Vec4::new(0.5, 0.5, 1.0, 1.0);
        let (ext_base, ext_scat, ext_key, ext_shade) =
            eval_face_aux(SWEEP_PRESENT, external_rgb_texel, 0.85);
        assert_eq!(ext_base, Vec3::ONE);
        assert_eq!(ext_scat, 0.0);
        assert_eq!(ext_key, 0.85);
        assert_eq!(ext_shade, Vec3::ONE);

        // Authored flag on with neutral pixel (B=0, A=1) also stays neutral.
        let authored_flags = SWEEP_PRESENT | SWEEP_FACE_AUX_BA;
        let (base_neutral, scat_neutral, key_neutral, shade_neutral) =
            eval_face_aux(authored_flags, Vec4::new(0.5, 0.5, 0.0, 1.0), 0.8);
        assert_eq!(base_neutral, Vec3::ONE);
        assert_eq!(scat_neutral, 0.0);
        assert_eq!(key_neutral, 0.8);
        assert_eq!(shade_neutral, Vec3::ONE);

        // Yura cheek apple (B ~ 0.85, A ~ 0.98): rose warmth + scatter lift.
        let (base_cheek, scat_cheek, _, _) =
            eval_face_aux(authored_flags, Vec4::new(0.5, 0.5, 0.85, 0.98), 0.9);
        assert!(base_cheek.x > base_cheek.y && base_cheek.x > base_cheek.z);
        assert!(scat_cheek > 0.1);

        // Yura brow/chin (B ~ 0.0, A ~ 0.65): warm peach occlusion, never muddy gray.
        let (_, _, key_chin, shade_chin) =
            eval_face_aux(authored_flags, Vec4::new(0.5, 0.5, 0.0, 0.65), 0.9);
        assert!(key_chin < 0.9 && key_chin > 0.8);
        assert!(shade_chin.x > shade_chin.y && shade_chin.y > shade_chin.z);
        assert!(shade_chin.min_element() >= 0.85);

        // 1b. ECS flag gating: SWEEP_FACE_AUX_BA is set ONLY for shipped Yura RGBA face maps
        // (with non-opaque alpha), never for external RGB/RGBA maps or opaque RGB maps on Yura.
        {
            let mut flag_app = dressing_app();
            let world = flag_app.world_mut();
            let mut rgb_opaque = Image::default();
            rgb_opaque.texture_descriptor.format = TextureFormat::Rgba8UnormSrgb;
            rgb_opaque.data = Some(vec![128, 128, 255, 255]); // (0.5, 0.5, 1.0, 1.0)
            let rgb_handle = world.resource_mut::<Assets<Image>>().add(rgb_opaque);

            let mut authored_rgba = Image::default();
            authored_rgba.texture_descriptor.format = TextureFormat::Rgba8UnormSrgb;
            authored_rgba.data = Some(vec![128, 128, 217, 166]); // non-opaque authored alpha
            let rgba_handle = world.resource_mut::<Assets<Image>>().add(authored_rgba);

            let ext_root = world.spawn(CustomAvatar).id();
            let yura_root = world.spawn((CustomAvatar, crate::avatar::YURA.id)).id();
            let spawn_face = |world: &mut World, root: Entity, tex: Option<Handle<Image>>| {
                let handle = world
                    .resource_mut::<Assets<MToonMaterial>>()
                    .add(MToonMaterial {
                        shading_shift_texture: tex,
                        ..default()
                    });
                world
                    .spawn((
                        ChildOf(root),
                        GltfMaterialName("CS.face".into()),
                        Mesh3d::default(),
                        SkinnedMesh::default(),
                        MeshMaterial3d(handle),
                    ))
                    .id()
            };
            let other_root = world.spawn((CustomAvatar, ShippedId("future"))).id();
            let other_rgba = spawn_face(world, other_root, Some(rgba_handle.clone()));
            let ext_rgb = spawn_face(world, ext_root, Some(rgb_handle.clone()));
            let ext_rgba = spawn_face(world, ext_root, Some(rgba_handle.clone()));
            let yura_rgb = spawn_face(world, yura_root, Some(rgb_handle));
            let yura_rgba = spawn_face(world, yura_root, Some(rgba_handle));
            let yura_none = spawn_face(world, yura_root, None);
            flag_app.update();

            let sweep_flag_of = |entity: Entity| {
                let handle = flag_app
                    .world()
                    .get::<MeshMaterial3d<Silk>>(entity)
                    .unwrap();
                flag_app
                    .world()
                    .resource::<Assets<Silk>>()
                    .get(&handle.0)
                    .unwrap()
                    .has_sweep
            };
            assert_eq!(sweep_flag_of(other_rgba), SWEEP_PRESENT);
            assert_eq!(sweep_flag_of(ext_rgb), SWEEP_PRESENT);
            assert_eq!(sweep_flag_of(ext_rgba), SWEEP_PRESENT);
            assert_eq!(sweep_flag_of(yura_rgb), SWEEP_PRESENT);
            assert_eq!(sweep_flag_of(yura_rgba), SWEEP_PRESENT | SWEEP_FACE_AUX_BA);
            assert_eq!(sweep_flag_of(yura_none), SWEEP_PRESENT | SWEEP_FACE_AUX_BA);
            // Verify external RGB map (0.5, 0.5, 1.0, 1.0) gets zero blush using its dressed flag.
            let (b_mul, s_add, k_out, sh_mul) =
                eval_face_aux(sweep_flag_of(ext_rgb), external_rgb_texel, 0.9);
            assert_eq!(
                (b_mul, s_add, k_out, sh_mul),
                (Vec3::ONE, 0.0, 0.9, Vec3::ONE)
            );
        }

        // 2. Custom iris blink occlusion curve: full glint at open, zero glint at closed.
        let (open_base, open_glint) = eval_iris(0.0, 0.5);
        let (half_base, half_glint) = eval_iris(0.5, 0.5);
        let (closed_base, closed_glint) = eval_iris(1.0, 0.5);
        assert_eq!(open_base, 1.0);
        assert_eq!(open_glint, 1.0);
        assert!(half_base < open_base && closed_base < half_base);
        assert!(half_glint < open_glint && closed_glint == 0.0);

        // 3. ECS wiring: CustomAvatar iris & sclera receive Portrait and track blink/blinkLeft/Right.
        let mut app = dressing_app();
        app.add_systems(PostUpdate, paint_expression.after(dress));
        let world = app.world_mut();
        let root = world
            .spawn((CustomAvatar, EffectiveExpressionWeights::default()))
            .id();
        let [face, iris, sclera, wool] =
            ["CS.face", "CS.iris", "CS.sclera", "VH.Suit.wool"].map(|name| {
                let handle = world
                    .resource_mut::<Assets<MToonMaterial>>()
                    .add(MToonMaterial::default());
                world
                    .spawn((
                        ChildOf(root),
                        GltfMaterialName(name.into()),
                        Mesh3d::default(),
                        SkinnedMesh::default(),
                        MeshMaterial3d(handle),
                    ))
                    .id()
            });
        app.update();
        assert!(app.world().get::<Portrait>(iris).is_some());
        assert!(app.world().get::<Portrait>(sclera).is_some());
        assert!(app.world().get::<Portrait>(face).is_none());
        assert!(app.world().get::<Portrait>(wool).is_none());

        // Symmetric blink forwards directly.
        {
            let mut weights = app
                .world_mut()
                .get_mut::<EffectiveExpressionWeights>(root)
                .unwrap();
            weights.0.insert("blink".into(), 0.75);
            weights.0.insert("happy".into(), 0.4);
        }
        app.update();
        let read_expr = |app: &App, entity: Entity| {
            let handle = app.world().get::<MeshMaterial3d<Silk>>(entity).unwrap();
            app.world()
                .resource::<Assets<Silk>>()
                .get(&handle.0)
                .unwrap()
                .expression
        };
        assert_eq!(read_expr(&app, iris), Vec4::new(0.0, 0.75, 0.4, 0.0));
        assert_eq!(read_expr(&app, sclera), Vec4::new(0.0, 0.75, 0.4, 0.0));

        // Asymmetric blinkLeft/blinkRight + NaN sanitization.
        {
            let mut weights = app
                .world_mut()
                .get_mut::<EffectiveExpressionWeights>(root)
                .unwrap();
            weights.0.insert("blink".into(), f32::NAN);
            weights.0.insert("blinkLeft".into(), 1.0);
            weights.0.insert("blinkRight".into(), 0.6);
            weights.0.insert("happy".into(), 2.5);
            weights.0.insert("relaxed".into(), -0.5);
        }
        app.update();
        assert_eq!(read_expr(&app, iris), Vec4::new(0.0, 0.8, 1.0, 0.0));
    }

    #[test]
    fn gleam_clamp_preserves_amber_hue_under_high_intensity() {
        let gleam = include_str!("gleam.wgsl");
        let masonry = include_str!("masonry.wesl");
        for snippet in [
            "const GLEAM_LIMIT = 7.5;",
            "const GLEAM_KNEE = 4.5;",
            "fn clamp_gleam(c: vec3<f32>) -> vec3<f32>",
            "let compressed = GLEAM_KNEE + headroom * (excess / (headroom + excess));",
            "return (clean / max(peak, 1e-5)) * compressed;",
            "light.gleam = clamp_gleam(light.gleam);",
        ] {
            assert!(gleam.contains(snippet), "gleam.wgsl missing: {snippet}");
        }
        assert!(!gleam.contains("headroom * excess /"));
        assert!(!gleam.contains("min(light.gleam, vec3<f32>(GLEAM_LIMIT))"));
        assert!(masonry.contains("lamps.gleam = clamp_gleam(lamps.gleam);"));
        assert!(!masonry.contains("min(lamps.gleam, vec3<f32>(GLEAM_LIMIT))"));
        // Rollup N wet-cobble gleam invariants remain intact.
        assert!(masonry.contains("let lamp_rough = max(rough * rough, 0.012);"));
        assert!(
            masonry.contains("let wet_sheen = max(puddle, 0.70 * film * level * masonry.pooling);")
        );

        const LIMIT: f32 = 7.5;
        const KNEE: f32 = 4.5;
        let clamp_gleam = |c: Vec3| -> Vec3 {
            let clean = c.max(Vec3::ZERO);
            let peak = clean.max_element();
            if peak <= KNEE {
                return clean;
            }
            let headroom = (LIMIT - KNEE).max(1e-5);
            let excess = peak - KNEE;
            let compressed = KNEE + headroom * (excess / (headroom + excess));
            (clean / peak.max(1e-5)) * compressed
        };

        // Zero and negative inputs stay finite and non-negative.
        assert_eq!(clamp_gleam(Vec3::ZERO), Vec3::ZERO);
        assert_eq!(
            clamp_gleam(Vec3::new(-1.0, 0.5, -2.0)),
            Vec3::new(0.0, 0.5, 0.0)
        );

        // Extreme finite peaks near f32::MAX must never overflow `headroom * excess`
        // to inf/NaN and must stay finite, non-negative, hue-preserving, and <= GLEAM_LIMIT.
        for peak in [1.2e38_f32, 2.0e38_f32, f32::MAX * 0.5, f32::MAX] {
            let amber_extreme = Vec3::new(peak, peak * 0.7, peak * 0.4);
            let out = clamp_gleam(amber_extreme);
            assert!(
                out.is_finite() && out.min_element() >= 0.0,
                "overflow at peak {peak:e}: {out}"
            );
            assert!(
                out.max_element() <= LIMIT,
                "exceeded GLEAM_LIMIT at peak {peak:e}: {out}"
            );
            assert!(
                (out.x / out.y - (1.0 / 0.7)).abs() < 1e-5,
                "hue shift R/G at peak {peak:e}: {out}"
            );
            assert!(
                (out.y / out.z - (0.7 / 0.4)).abs() < 1e-5,
                "hue shift G/B at peak {peak:e}: {out}"
            );
            let white_extreme = clamp_gleam(Vec3::splat(peak));
            assert!(
                white_extreme.is_finite() && white_extreme.max_element() <= LIMIT,
                "white overflow at peak {peak:e}: {white_extreme}"
            );
        }

        // Warm amber gaslight keeps exact R:G:B hue ratios across extreme intensities,
        // never clipping into lemon-yellow (R == G > B).
        for amber in [Vec3::new(1.0, 0.7, 0.4), Vec3::new(1.14, 0.76, 0.42)] {
            let expected_rg = amber.x / amber.y;
            let expected_gb = amber.y / amber.z;
            let mut prev_peak = 0.0_f32;
            for scale in [0.5_f32, 2.0, 4.0, 8.0, 20.0, 100.0, 1000.0] {
                let raw = amber * scale;
                let out = clamp_gleam(raw);
                assert!(out.is_finite() && out.min_element() >= 0.0);
                let peak = out.max_element();
                assert!(peak < LIMIT && peak >= prev_peak, "{scale} {out}");
                prev_peak = peak;
                if raw.max_element() <= KNEE {
                    assert!(out.abs_diff_eq(raw, 1e-6));
                }
                assert!(
                    (out.x / out.y - expected_rg).abs() < 1e-5,
                    "hue shift R/G at scale {scale}: {out}"
                );
                assert!(
                    (out.y / out.z - expected_gb).abs() < 1e-5,
                    "hue shift G/B at scale {scale}: {out}"
                );
                // Old channel-wise clamp forced R == G == 7.5 at scale >= 12.
                assert!(out.x > out.y * 1.3, "amber collapsed toward yellow: {out}");
            }
        }
    }

    #[test]
    fn material_identity_keeps_192_bytes_and_every_binding() {
        use bevy::render::render_resource::ShaderType;
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            192
        );
        let slots: Vec<u32> = include_str!("silk.wesl")
            .split("@group(constants::MATERIAL_BIND_GROUP) @binding(")
            .skip(1)
            .map(|rest| rest.split_once(')').unwrap().0.parse().unwrap())
            .collect();
        assert_eq!(slots, (0..=8).collect::<Vec<_>>());
    }

    /// The value that `silk.wesl` returns for `kind` from a `switch` in `name`.
    fn switch_value(name: &str, kind: &str) -> f32 {
        let (_, rest) = include_str!("silk.wesl")
            .split_once(&format!("fn {name}(kind: u32) -> f32 {{"))
            .expect(name);
        let mut fallback = None;
        for line in rest.lines().map(str::trim).take_while(|line| *line != "}") {
            let value = || {
                let (_, value) = line.split_once("return ").unwrap();
                value.split_once(';').unwrap().0.parse().unwrap()
            };
            if let Some((kinds, _)) = line.strip_prefix("case ").and_then(|l| l.split_once(':')) {
                if kinds.split(',').any(|item| item.trim() == kind) {
                    return value();
                }
            } else if line.starts_with("default:") {
                fallback = Some(value());
            }
        }
        fallback.expect(name)
    }

    /// Brightness of a lit fabric in Hybrid, as its normal leans `lean` radians
    /// from the eye toward a sun `turn` radians away. A curved surface of any
    /// radius sweeps the same normals, so widths compare at matched curvature.
    struct Sample {
        kind: &'static str,
        fabric: Vec4,
        f0: f32,
        wet: f32,
        /// Pixel footprint, as squared alpha.
        spread: f32,
        /// How much of the relief the pixel can no longer draw.
        lost: f32,
    }

    impl Sample {
        fn at(&self, coefficients: &[[Vec3; 4]; 3], lean: f32, turn: f32) -> f32 {
            let eye = Vec3::Z;
            let sun = Vec3::new(turn.sin(), 0., turn.cos());
            let n = Vec3::new(lean.sin(), 0., lean.cos());
            let rough = self.fabric.y * (1. - 0.25 * self.wet);
            let relief = switch_value("relief_variance", self.kind) * self.lost;
            let spread = (self.spread + relief).min(shader_f32("SPREAD_LIMIT"));
            let alpha = widened(rough, spread);
            let schlick = (1. - (0.5 * turn).cos()).powi(5);
            let lobe = 3.927 * ggx(n, eye, sun, alpha) * (self.f0 + (1. - self.f0) * schlick);
            let limit = shader_f32("SUN_SPECULAR_LIMIT") * (0.25 + 0.75 * self.f0);
            let hold = switch_value("highlight_hold", self.kind);
            let crest = 0.3125 * self.f0 / (alpha * alpha).max(1e-5);
            let held = lobe + (lobe.max(crest) - lobe) * hold;
            let sunlit = limit * lobe / (limit + held).max(1e-5);
            assert!(sunlit.is_finite() && (0. ..=limit).contains(&sunlit));
            let (x, z) = (n.dot(eye).clamp(0., 1.), n.dot(sun).clamp(0., 1.));
            if self.kind == "METAL" {
                // Across the brush strokes, where the band is narrow.
                let slope = (lean - 0.5 * turn).sin();
                let [power, peak] = calm(
                    (8. + 56. * self.fabric.z) / rough.max(0.2),
                    lobe_spread(spread, slope.abs(), 1.),
                );
                let band = peak * (1. - slope * slope).max(0.).sqrt().powf(power);
                let gloss = band * (0.25 + 0.75 * schlick);
                let wide = smoothstep(-0.32, 0.64, n.dot(sun));
                let brushed = 2.4 * self.f0 * gloss * wide * 0.75;
                return sunlit + (sunlit * 0.45 + brushed - sunlit) * self.fabric.z;
            }
            if self.fabric.w == 0. && self.kind == "CLOTH" {
                let viewer = sheen_ltc(coefficients, x, rough);
                let light = sheen_ltc(coefficients, z, rough);
                let vl = eye.dot(sun);
                let sheen = sheen_density(viewer, x, z, vl).min(sheen_density(light, z, x, vl));
                let strength = self.fabric.z;
                return sunlit * (1. - strength * viewer.z.max(light.z))
                    + 1.2 * std::f32::consts::PI * strength * sheen * z;
            }
            sunlit
        }

        /// Full width at half maximum, in degrees of surface normal, and the peak.
        fn width(&self, coefficients: &[[Vec3; 4]; 3], turn: f32) -> [f32; 2] {
            const STEPS: usize = 1800;
            let lit: Vec<f32> = (1..STEPS)
                .map(|i| {
                    let lean = std::f32::consts::PI * (i as f32 / STEPS as f32 - 0.5);
                    self.at(coefficients, lean, turn)
                })
                .collect();
            let peak = lit.iter().copied().fold(0., f32::max);
            let wide = lit.iter().filter(|v| **v >= 0.5 * peak).count();
            [wide as f32 * 180. / STEPS as f32, peak]
        }
    }

    /// Squared alpha a pixel adds, and the share of relief it hides, on a limb
    /// seen from close up, from 4 m and from 8 m.
    const VIEWS: [(&str, f32, f32); 3] = [
        ("close", 0.0004, 0.),
        ("4 m", 0.0062, 0.1),
        ("8 m", 0.025, 1.),
    ];

    #[test]
    fn velvet_leather_and_metal_highlights_keep_their_order_with_distance() {
        let shader = include_str!("silk.wesl");
        for snippet in [
            "let crest = 0.3125 * f0 / max(alpha * alpha, 1e-5);",
            "held = mix(lobe, max(lobe, crest), hold);",
            "let hold = highlight_hold(silk.kind);",
            "r = Response(0.26, 0.85, 0.0);",
            "silk.fabric.y > 0.0) * (1.0 - 0.25 * silk.wet);",
            // The brushed band narrows in the rain with the round highlight.
            "let rough = silk.fabric.y * (1.0 - 0.25 * silk.wet);",
            "calm(mix(8.0, 64.0, silk.fabric.z) / max(rough, 0.2), lobe_spread(spread, th, 1.0));",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        // Skin, faces and cloth keep the plain shoulder.
        for kind in ["SKIN", "FACE", "HAIR", "CLOTH", "LACE"] {
            assert_eq!(switch_value("highlight_hold", kind), 0., "{kind}");
        }
        let c = pile_coefficients();
        for (view, spread, lost) in VIEWS {
            for degrees in [0., 40., 80., 110_f32] {
                let turn = degrees.to_radians();
                let width = |kind, fabric: Vec4, f0, wet| {
                    let sample = Sample {
                        kind,
                        fabric,
                        f0,
                        wet,
                        spread,
                        lost,
                    };
                    sample.width(&c, turn)[0]
                };
                let velvet = width("CLOTH", fabric("velvet", CLOTH), 0.04, 0.);
                // Water never reaches velvet, but it sharpens the other two.
                for wet in [0., 0.7, 1.] {
                    let leather = width("LEATHER", fabric("leather", LEATHER), 0.04, wet);
                    let metal = width("METAL", fabric("metal", METAL), 0.8, wet);
                    let jewel = width("JEWEL", Vec4::new(0., 0.26, 0., 0.), 0.7, wet);
                    let row =
                        format!("{view} {degrees} wet {wet}: {velvet} {leather} {metal} {jewel}");
                    assert!(velvet > 1.5 * leather, "{row}");
                    assert!(leather > 1.08 * metal, "{row}");
                    assert!(leather > 1.08 * jewel, "{row}");
                }
            }
        }
    }

    #[test]
    fn dyed_cloth_stays_diffuse_at_every_distance() {
        let c = pile_coefficients();
        for (view, spread, lost) in VIEWS {
            let sample = Sample {
                kind: "CLOTH",
                fabric: fabric("cotton", CLOTH),
                f0: 0.04,
                wet: 0.,
                spread,
                lost,
            };
            let [width, peak] = sample.width(&c, 40_f32.to_radians());
            // White paint in the sun is 1.25, so this never reads as plastic.
            assert!(peak < 0.06 && width > 30., "{view} {width} {peak}");
        }
    }

    #[test]
    fn relief_moves_into_roughness_only_as_its_detail_fades() {
        let shader = include_str!("silk.wesl");
        for snippet in [
            "return relief_variance(silk.kind) * (1.0 - relief_fade(uv, silk.fabric.w));",
            "let spread = min(normal_spread(n) + unresolved_relief(grain_uv(in.uv)), SPREAD_LIMIT);",
            "if silk.fabric.w <= 0.0 {",
            // Leather draws its grain on the UVs its relief fades by.
            "return uv + 0.004 * sin(uv.yx * 71.0);",
            "grain = weave(grain_uv(uv));",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        for kind in [
            "SKIN", "FACE", "HAIR", "IRIS", "SCLERA", "LASH", "DETAIL", "JEWEL",
        ] {
            assert_eq!(switch_value("relief_variance", kind), 0., "{kind}");
        }
        // Pile has no thread count, so its sheen is left alone.
        for name in ["velvet", "wool"] {
            assert_eq!(fabric(name, CLOTH).w, 0.);
        }
        let limit = shader_f32("SPREAD_LIMIT");
        for (kind, row) in [
            ("CLOTH", fabric("cotton", CLOTH)),
            ("LACE", fabric("lace", LACE)),
            ("TIGHTS", fabric("tights", TIGHTS)),
            ("SATIN", fabric("satin", SATIN)),
            ("LEATHER", fabric("leather", LEATHER)),
            ("METAL", fabric("metal", METAL)),
        ] {
            let relief = switch_value("relief_variance", kind);
            assert!(relief > 0. && relief < 0.25 * limit, "{kind}");
            let mut last = 0.;
            for step in 0..=200 {
                let du = Vec2::X * (step as f32 * 0.005);
                let dv = Vec2::Y * (step as f32 * 0.005);
                let [footprint, fade] = detail_fade(du, dv);
                let alpha = widened(row.y, (relief * (1. - fade)).min(limit));
                assert!(alpha.is_finite() && alpha >= last, "{kind} {footprint}");
                if footprint <= 0.25 {
                    assert_eq!(alpha, widened(row.y, 0.), "{kind} {footprint}");
                }
                last = alpha;
            }
            assert!(last > widened(row.y, 0.), "{kind}");
        }
    }

    /// CPU copy of `eyelets` at `p` cells, for a pixel `footprint` cells wide.
    fn eyelet(p: Vec2, footprint: f32) -> f32 {
        let r = shader_f32("EYELET_RADIUS");
        let x = p.x + 0.5 * p.y.floor().rem_euclid(2.);
        let radius = Vec2::new(x - x.floor() - 0.5, p.y - p.y.floor() - 0.5).length();
        let aa = (0.55 * footprint).clamp(0.01, 0.2);
        let rim = (r * r - 0.2 * aa * aa).max(0.).sqrt();
        let hole = 1. - smoothstep(rim - aa, rim + aa, radius);
        let fade = 1. - smoothstep(0.25, 0.5, footprint);
        let open = shader_f32("EYELET_OPEN");
        open + (hole - open) * fade
    }

    #[test]
    fn lace_settles_to_its_mean_coverage_without_opening_new_holes() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "let aa = clamp(0.55 * detail_footprint(uv, cycles), 0.01, 0.2);",
            "let rim = sqrt(max(EYELET_RADIUS * EYELET_RADIUS - 0.2 * aa * aa, 0.0));",
            "let hole = 1.0 - smoothstep(rim - aa, rim + aa, radius);",
            "return mix(EYELET_OPEN, hole, detail_fade(uv, cycles));",
            // An eyelet shows the opaque layer below. It never cuts the mesh.
            "color = mix(color, under, opening);",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        let (_, body) = shader.split_once("fn eyelets(").unwrap();
        assert!(!body.split_once("\n}\n").unwrap().0.contains("discard"));

        let open = shader_f32("EYELET_OPEN");
        let r = shader_f32("EYELET_RADIUS");
        assert!((open - std::f32::consts::PI * r * r).abs() < 1e-5);
        const SIDE: usize = 200;
        let mut last = f32::INFINITY;
        for footprint in [
            0.,
            0.01,
            0.05,
            0.1,
            0.2,
            0.25,
            0.3,
            0.35,
            0.4,
            0.45,
            0.5,
            1.,
            8.,
            1e6,
            f32::MAX,
        ] {
            let (mut sum, mut square) = (0_f64, 0_f64);
            // Two rows hold the whole stagger.
            for row in 0..2 * SIDE {
                for column in 0..SIDE {
                    let p = Vec2::new(column as f32 + 0.5, row as f32 + 0.5) / SIDE as f32;
                    let hole = eyelet(p, footprint);
                    assert!((0. ..=1.).contains(&hole), "{footprint} {p} {hole}");
                    sum += f64::from(hole);
                    square += f64::from(hole) * f64::from(hole);
                }
            }
            let count = (2 * SIDE * SIDE) as f64;
            let mean = (sum / count) as f32;
            // The budget is 0.05. The compensated rim leaves only sampling error.
            assert!((mean - open).abs() < 0.005, "{footprint} {mean}");
            let contrast = (square / count) as f32 - mean * mean;
            assert!(contrast <= last + 1e-4, "{footprint} {contrast} {last}");
            if footprint >= 0.5 {
                assert!(contrast.abs() < 1e-6, "{footprint} {contrast}");
            }
            last = contrast;
        }
    }

    #[test]
    fn animated_lips_erase_only_the_painted_smile() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "let drop = p.y - (1.0 - 5.0 * smile * smile);",
            "let erase = (1.0 - smoothstep(16.5, 19.0, abs(p.x)))",
            "* smoothstep(-4.5, -3.0, drop) * (1.0 - smoothstep(5.0, 6.5, drop));",
            "let painted = mix(base, skin, erase);",
            "let mouth = mix(lip, painted, smoothstep(1.0-aa, 1.0+aa, radius));",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        let erase = |p: Vec2| {
            let smile = p.x / 14.;
            let drop = p.y - (1. - 5. * smile * smile);
            (1. - smoothstep(16.5, 19., p.x.abs()))
                * smoothstep(-4.5, -3., drop)
                * (1. - smoothstep(5., 6.5, drop))
        };
        // The skin comes from the centre of the very column judged clean below.
        const DONOR: usize = 220;
        for snippet in [
            "const SKIN_DONOR_U: f32 = 220.5 / 512.0;",
            "textureSampleGrad(paint, brush, vec2<f32>(SKIN_DONOR_U, uv.y), duv_x, duv_y)",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        // Judge the mask against the portrait that ships.
        let image = Image::from_buffer(
            include_bytes!("../../../assets/textures/face.png"),
            bevy::image::ImageType::Extension("png"),
            bevy::image::CompressedImageFormats::NONE,
            true,
            bevy::image::ImageSampler::default(),
            bevy::asset::RenderAssetUsages::default(),
        )
        .unwrap();
        let data = image.data.as_ref().unwrap();
        let texel =
            |x: usize, y: usize| -> [u8; 3] { data[4 * (512 * y + x)..][..3].try_into().unwrap() };
        let (mut stroke, mut kept) = (0, 0);
        for y in 421 - 18..421 + 18 {
            // The clean column `portrait` fills the stroke from.
            let clean = texel(DONOR, y);
            for x in 256 - 25..256 + 25 {
                let p = Vec2::new(x as f32 + 0.5 - 256., y as f32 + 0.5 - 421.);
                let off = (0..3)
                    .map(|c| texel(x, y)[c].abs_diff(clean[c]))
                    .max()
                    .unwrap();
                if off > 24 {
                    assert_eq!(erase(p), 1., "painted mouth survives at {p}");
                    stroke += 1;
                }
                kept += usize::from(erase(p) == 0.);
            }
        }
        assert!(stroke > 80, "{stroke}");
        // Most of the box that used to be repainted keeps its own paint.
        assert!(kept > 50 * 36 / 2, "{kept}");
    }

    #[test]
    fn speaking_smiles_keep_their_corners_inside_the_paint_box() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "let reach = max(20.0, width + 1.0);",
            "let region = (1.0 - smoothstep(reach, reach + 5.0, abs(p.x))) * (1.0 - smoothstep(13.0, 18.0, abs(p.y)));",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        let mut widest = 0.0_f32;
        // `vowels` is aa, ih, ou, ee. Oh is separate, and only narrows the mouth.
        for vowel in [Vec4::ZERO, Vec4::X, Vec4::Y, Vec4::Z, Vec4::W] {
            for oh in [0., 0.5, 1.] {
                for step in 0..=20 {
                    let mood = step as f32 / 20.;
                    let width =
                        (14. + vowel.dot(Vec4::new(1., 2., -7., 4.)) - oh * 5. + mood * 6.).max(1.);
                    widest = widest.max(width);
                    let reach = (width + 1.).max(20.);
                    let corner = Vec2::new(width, -(3.6 + 8. * mood));
                    for p in [corner, corner * Vec2::new(-1., 1.)] {
                        let region = (1. - smoothstep(reach, reach + 5., p.x.abs()))
                            * (1. - smoothstep(13., 18., p.y.abs()));
                        assert_eq!(region, 1., "{vowel} {oh} {mood} {p}");
                    }
                    // A mouth within the old box keeps the old box.
                    assert!(width > 19. || reach == 20.);
                }
            }
        }
        // The old fixed box began to fade at 20, inside the widest mouth.
        assert!(widest > 20., "{widest}");
    }

    #[test]
    fn distant_tongue_highlight_fades_without_a_step() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "let bed = y - 0.75 * x*x;\n    let grain = fwidth(bed);",
            "smoothstep(0.16 - 0.5 * grain, 0.42 + 0.5 * grain, bed) * smoothstep(2.0, 6.0, height)",
            "* (1.0 - smoothstep(0.4, 1.0, grain));",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        let tongue = |bed: f32, grain: f32| {
            smoothstep(0.16 - 0.5 * grain, 0.42 + 0.5 * grain, bed)
                * (1. - smoothstep(0.4, 1.0, grain))
        };
        for step in 0..=100 {
            let bed = step as f32 / 100.;
            // Up close the highlight is the painted ramp itself.
            assert_eq!(tongue(bed, 0.), smoothstep(0.16, 0.42, bed), "{bed}");
            let mut last = tongue(bed, 0.);
            for far in 1..=200 {
                let now = tongue(bed, far as f32 / 100.);
                assert!(
                    (0. ..=1.).contains(&now) && (now - last).abs() < 0.08,
                    "{bed} {far}"
                );
                last = now;
            }
            assert_eq!(last, 0., "{bed}");
        }
    }

    #[test]
    fn bright_colored_lamps_keep_their_hue_at_the_specular_limit() {
        let shader = include_str!("silk.wesl");
        for snippet in [
            "let peak = max(glow.r, max(glow.g, glow.b));",
            "return glow * min(1.0, LAMP_SPECULAR_LIMIT / max(peak, 0.001));",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        assert!(!shader.contains("min(glow, vec3<f32>(LAMP_SPECULAR_LIMIT))"));
        let limit = shader_f32("LAMP_SPECULAR_LIMIT");
        let held = |glow: Vec3| glow * (limit / glow.max_element().max(0.001)).min(1.);
        assert_eq!(held(Vec3::ZERO), Vec3::ZERO);
        let dim = Vec3::new(0.5, 0.3, 0.1);
        assert_eq!(held(dim), dim);
        for hue in [Vec3::new(1., 0.6, 0.2), Vec3::new(0.3, 0.5, 1.)] {
            for scale in [2., 10., 1000.] {
                let out = held(hue * scale);
                assert!((out.max_element() - limit).abs() < 1e-4, "{out}");
                assert!(
                    out.abs_diff_eq(hue * (limit / hue.max_element()), 1e-4),
                    "{out}"
                );
            }
        }
    }

    #[test]
    fn lace_reflects_from_its_threads_and_not_its_eyelets() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "var opening = 0.0;\n    if silk.kind == LACE {\n        opening = eyelets(uv);",
            "specular *= 1.0 - opening;",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        // Coverage applies before the highlight joins the lit color.
        let cover = shader.find("specular *= 1.0 - opening;").unwrap();
        assert!(cover < shader.find("* lamp_color + specular + glint;").unwrap());
        // Mid eyelet shows none of it, a thread all of it, and far away the
        // net settles to its thread share.
        assert_eq!(1. - eyelet(Vec2::splat(0.5), 0.), 0.);
        assert_eq!(1. - eyelet(Vec2::ZERO, 0.), 1.);
        let open = shader_f32("EYELET_OPEN");
        assert!((1. - eyelet(Vec2::splat(0.5), 8.) - (1. - open)).abs() < 1e-6);
    }

    #[test]
    fn satin_floats_filter_along_their_own_axis() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "let footprint = (abs(dpdx(u)) + abs(dpdy(u))) * cycles;",
            "if silk.kind == SATIN {\n        return float_fade(uv.x, cycles);",
            "let thread = 0.03 * sin(uv.x * cycles * TAU) * float_fade(uv.x, cycles);",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        // `du` holds the screen x and y derivatives of U alone.
        let float_fade = |du: Vec2| 1. - smoothstep(0.25, 0.5, du.x.abs() + du.y.abs());
        // A grazing view packs V. The floats along U are still resolved.
        let (du, dv) = (Vec2::new(0.1, 0.), Vec2::new(0., 3.));
        assert_eq!(float_fade(du), 1.);
        assert_eq!(detail_fade(du, dv)[1], 0.);
        // Turned any way, nothing is left at two pixels per float.
        for degrees in (0..360).step_by(5) {
            for step in 1..=100 {
                let du = step as f32 * 0.02 * Vec2::from_angle((degrees as f32).to_radians());
                if du.abs().max_element() >= 0.5 {
                    assert!(float_fade(du) < 1e-6, "{du}");
                }
            }
        }
    }

    #[test]
    fn eyelids_cover_catchlights_smoothly_from_the_top() {
        let shader = include_str!("silk.wesl").replace("\r\n", "\n");
        for snippet in [
            "let lid_drop = 0.58 * blink;\n    return (1.0 - smoothstep(0.20, 0.88, blink)) * smoothstep(lid_drop - 0.12, lid_drop, v);",
            "let glint_vis = lid_catch(blink, in.uv.y);",
            // Aster's painted catchlight follows the same closure as its lids.
            "* lid_catch(blink, in.uv.y);",
        ] {
            assert_eq!(shader.matches(snippet).count(), 1, "{snippet}");
        }
        assert_eq!(
            shader
                .matches("dot(silk.expression.zw, vec2<f32>(0.26, 0.18))")
                .count(),
            2
        );
        let catch = lid_catch;
        for row in 0..=50 {
            let v = row as f32 / 50.;
            assert_eq!(catch(0., v), 1., "{v}");
            let mut last = 1.;
            for step in 0..=1000 {
                let next = catch(step as f32 / 1000., v);
                assert!(next <= last && last - next < 0.02, "{v} {step}");
                last = next;
            }
            assert_eq!(last, 0.);
        }
        // Half closed, the top of the eye is covered before the bottom.
        assert_eq!(catch(0.5, 0.1), 0.);
        assert!(catch(0.5, 0.32) > catch(0.5, 0.2));
    }

    #[test]
    fn blinks_average_each_eye_and_recover_from_missing_channels() {
        let mut app = dressing_app();
        app.add_systems(PostUpdate, paint_expression.after(dress));
        let world = app.world_mut();
        let root = world
            .spawn((CustomAvatar, EffectiveExpressionWeights::default()))
            .id();
        let eyes = ["eye left", "eye right", "Eyes_L_R"].map(|mesh| {
            let handle = world
                .resource_mut::<Assets<MToonMaterial>>()
                .add(MToonMaterial::default());
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName("CS.iris".into()),
                    GltfMeshName(mesh.into()),
                    Mesh3d::default(),
                    SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id()
        });
        app.update();
        type Row<'a> = (&'a [(&'a str, f32)], [f32; 3]);
        let rows: [Row; 6] = [
            (&[("blink", 0.5), ("blinkLeft", 1.)], [1., 0.5, 0.75]),
            (&[("blinkLeft", 3.)], [1., 0., 0.5]),
            (&[("blink", 0.6)], [0.6, 0.6, 0.6]),
            (&[("blinkRight", 1.)], [0., 1., 0.5]),
            // Every optional channel gone: the eyes open again.
            (&[], [0., 0., 0.]),
            (&[("blink", 1.)], [1., 1., 1.]),
        ];
        let read = |app: &App| eyes.map(|eye| dressed(app, eye).expression.y);
        for (channels, closed) in rows {
            let mut weights = app
                .world_mut()
                .get_mut::<EffectiveExpressionWeights>(root)
                .unwrap();
            weights.0.clear();
            for (name, value) in channels {
                weights.0.insert((*name).into(), *value);
            }
            app.update();
            assert_eq!(read(&app), closed, "{channels:?}");
        }
        app.world_mut()
            .entity_mut(root)
            .remove::<EffectiveExpressionWeights>();
        app.update();
        assert_eq!(read(&app), [0.; 3]);
    }

    #[test]
    fn repainting_keeps_fabric_and_blended_layers_stay_on_mtoon() {
        let mut app = dressing_app();
        let world = app.world_mut();
        let root = world.spawn(CustomAvatar).id();
        let names = [
            ("lace", LACE),
            ("leather", LEATHER),
            ("metal", METAL),
            ("velvet", CLOTH),
        ];
        let mut parts = Vec::new();
        for (name, kind) in names {
            for color in [
                LinearRgba::rgb(0.8, 0.1, 0.1),
                LinearRgba::rgb(0.1, 0.2, 0.7),
            ] {
                for alpha_mode in [AlphaMode::Opaque, AlphaMode::Mask(0.5), AlphaMode::Blend] {
                    let handle = world
                        .resource_mut::<Assets<MToonMaterial>>()
                        .add(MToonMaterial {
                            base_color: color.into(),
                            alpha_mode,
                            ..default()
                        });
                    let part = world
                        .spawn((
                            ChildOf(root),
                            GltfMaterialName(name.into()),
                            Mesh3d::default(),
                            SkinnedMesh::default(),
                            MeshMaterial3d(handle),
                        ))
                        .id();
                    parts.push((part, name, kind, color, alpha_mode));
                }
            }
        }
        app.update();
        let world = app.world();
        for (part, name, kind, color, alpha_mode) in parts {
            let silk = world.get::<MeshMaterial3d<Silk>>(part);
            let mtoon = world.get::<MeshMaterial3d<MToonMaterial>>(part);
            if alpha_mode != AlphaMode::Opaque {
                assert!(silk.is_none() && mtoon.is_some(), "{name} {alpha_mode:?}");
                continue;
            }
            assert!(mtoon.is_none(), "{name}");
            let silk = world
                .resource::<Assets<Silk>>()
                .get(&silk.unwrap().0)
                .unwrap();
            assert_eq!((silk.kind, silk.color), (kind, color), "{name}");
            assert_eq!(silk.fabric, fabric(name, kind), "{name}");
        }
    }
}
