//! Only the bundled rig guarantees rigid joints, longitudinal UVs and the RG sweep map.
use bevy::{
    asset::uuid_handle,
    camera::visibility::DynamicSkinnedMeshBounds,
    gltf::GltfMaterialName,
    light::NotShadowCaster,
    mesh::{MeshVertexBufferLayoutRef, morph::MeshMorphWeights, skinning::SkinnedMesh},
    pbr::{MaterialPipeline, MaterialPipelineKey, MeshPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, Face, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use bevy_vrm1::prelude::{
    EffectiveExpressionWeights, MToonMaterial, OutlineWidthMode, VrmSystemSets,
};
use elnath_core::AnimePalette;

pub(crate) const SHADER: Handle<Shader> = uuid_handle!("c163f53e-e73f-4e2a-b689-dc4d15419253");

pub fn register(app: &mut App) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(
            SHADER.id(),
            Shader::from_wesl(
                concat!(
                    include_str!("silk.wesl"),
                    "\n",
                    include_str!("mist.wgsl"),
                    "\n@if(!PREPASS_PIPELINE)\n",
                    include_str!("lantern.wgsl")
                ),
                "elnath_silk.wesl",
            ),
        )
        .unwrap();
    app.add_plugins(MaterialPlugin::<Silk>::default())
        // SpawnScene runs after Update. Replace the imported material before
        // first extraction, as the VRM outline pass caches entity IDs.
        .add_systems(PostUpdate, dress.before(TransformSystems::Propagate))
        .add_systems(
            PostUpdate,
            paint_expression
                .after(VrmSystemSets::Expressions)
                .after(dress),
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

#[derive(Component)]
pub struct Aster;

/// Player override only. Overlays keep their own MToon material pass.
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
    #[uniform(0)]
    pub rim_key: Vec3,
    #[uniform(0)]
    pub torso: Vec4,
    #[uniform(0)]
    pub limbs: Vec2,
    #[uniform(0)]
    pub kind: u32,
    #[uniform(0)]
    pub custom: u32,
    #[uniform(0)]
    pub has_sweep: u32,
    #[uniform(0)]
    pub outline_width_m: f32,
    #[uniform(0)]
    pub style: u32,
    #[uniform(0)]
    pub vowels: Vec4,
    #[uniform(0)]
    pub expression: Vec4,
    /// (denier, roughness, anisotropy, weave cycles per UV)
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
const SKIN: u32 = 9;
pub(crate) const CLOTH: u32 = 10;
const TIGHTS: u32 = 11;
const SATIN: u32 = 12;
const LACE: u32 = 13;
const METAL: u32 = 14;
/// Shades like the default kind but takes its sun shadow with the head.
const DETAIL: u32 = 15;

/// Which parts motion QA reads as the head and as hair or headgear.
/// `name` is the glTF material name. Only the bare hair paints, numbered locks
/// such as `CS.lock3.hair` and the `hair.` and `headgear.` layers cover the
/// scalp. A hair paint on clothing does not.
pub(crate) fn scalp_role(name: &str, kind: Option<u32>) -> crate::motion_qa::scalp::Role {
    use crate::motion_qa::scalp::Role;
    let name = name.to_ascii_lowercase();
    let lock = name
        .strip_suffix(".hair")
        .and_then(|rest| rest.rsplit('.').next()?.strip_prefix("lock"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let covers = lock
        || matches!(name.as_str(), "hair" | "lilac")
        || name.starts_with("hair.")
        || name.starts_with("headgear.");
    match kind {
        Some(FACE) => Role::Head,
        // Alpha-tested custom layers stay MToon. Their holes are unknown here.
        None | Some(SKIN | IRIS | LASH | SCLERA | DETAIL | HULL) => Role::Other,
        Some(_) if covers => Role::Cover,
        // Clothing, boots and unknown paints must not hide a bald patch.
        Some(_) => Role::Other,
    }
}

pub(crate) fn fabric(name: &str, kind: u32) -> Vec4 {
    let wool = name
        .split('.')
        .any(|token| token.eq_ignore_ascii_case("wool"));
    match kind {
        TIGHTS => Vec4::new(30., 0.35, 0.6, 220.),
        SATIN => Vec4::new(0., 0.25, 0.9, 0.),
        LACE => Vec4::new(0., 0.8, 0., 28.),
        METAL => Vec4::new(0., 0.3, 0.7, 140.),
        LEATHER => Vec4::new(0., 0.55, 0., 90.),
        CLOTH if wool => Vec4::new(0., 0.9, 0., 0.),
        CLOTH => Vec4::new(0., 0.75, 0., 160.),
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
        SHADER.into()
    }
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
    // Blink and body sizing move vertices, so depth and shadows need them too.
    fn prepass_vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn prepass_fragment_shader() -> ShaderRef {
        SHADER.into()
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
        Ok(())
    }
}

#[derive(bevy::ecs::query::QueryData)]
pub(crate) struct Part {
    entity: Entity,
    name: Option<&'static GltfMaterialName>,
    head_copy: Has<bevy_vrm1::prelude::VrmHeadOnly>,
    morph: Option<&'static MeshMorphWeights>,
    mesh: &'static Mesh3d,
    skin: &'static SkinnedMesh,
    material: &'static MeshMaterial3d<MToonMaterial>,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Fabrics<'w> {
    sources: Res<'w, Assets<MToonMaterial>>,
    materials: ResMut<'w, Assets<Silk>>,
    images: ResMut<'w, Assets<Image>>,
}

// glTF doesn't classify MToon extension textures as data. Reinterpret the
// original bytes before filtering, leaving shared color textures untouched.
fn linear_hdmf(images: &mut Assets<Image>, handle: &Handle<Image>) -> Option<Handle<Image>> {
    let image = images.get(handle)?;
    let format = image.texture_descriptor.format;
    if !format.is_srgb() {
        return Some(handle.clone());
    }
    let mut linear = image.clone();
    linear.texture_descriptor.format = format.remove_srgb_suffix();
    Some(images.add(linear))
}

fn hosiery(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("tights") || name.contains("hosiery")
}

pub(crate) fn surface(name: &str) -> (u32, bool) {
    if hosiery(name) {
        return (TIGHTS, true);
    }
    let name = name.rsplit('.').next().unwrap_or(name);
    let kind = match name {
        "face" | "porcelain" => FACE,
        "skin" | "bodyskin" | "concha" => SKIN,
        "hair" | "lilac" => HAIR,
        "iris" | "tide" | "steel" => IRIS,
        "gold" | "jade" | "sole" => JEWEL,
        "lash" | "brow" => LASH,
        "ivory" | "sclera" => SCLERA,
        "ink" | "boot" | "leather" => LEATHER,
        "wool" | "cotton" => CLOTH,
        "satin" => SATIN,
        "lace" => LACE,
        "metal" => METAL,
        _ => 0,
    };
    let outline = !matches!(kind, IRIS | LASH | SCLERA) && !matches!(name, "gold" | "jade" | "ink");
    (kind, outline)
}

/// The last word of a dotted material name. Blender appends numeric suffixes to
/// duplicated materials, so skip those.
pub(crate) fn paint_name(name: &str) -> &str {
    name.rsplit('.')
        .find(|s| !s.is_empty() && !s.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or("")
}

fn custom_surface(name: &str) -> (u32, bool) {
    if hosiery(name) {
        return (TIGHTS, true);
    }
    let paint = paint_name(name).to_ascii_lowercase();
    match paint.as_str() {
        "lip" | "catchlight" => (DETAIL, false),
        // Palette controls treat this paint as a hair highlight.
        "highlight" => (DETAIL, true),
        "ice" | "rose" => (0, false),
        "carbon" | "cloth" | "fabric" | "garment" | "jacket" | "shirt" | "shorts" | "pants"
        | "skirt" | "dress" | "scarf" | "primary" | "secondary" => (CLOTH, true),
        _ => surface(&paint),
    }
}

fn custom_outline(source: &MToonMaterial) -> bool {
    source.outline.mode == OutlineWidthMode::WorldCoordinates
        && source.outline.width_factor.is_finite()
        && source.outline.width_factor > 0.0
}

pub(crate) fn custom_colors(
    source: &MToonMaterial,
    kind: u32,
) -> (LinearRgba, LinearRgba, LinearRgba) {
    let shade = source.shade.color;
    let shade = if shade == LinearRgba::WHITE || shade == LinearRgba::BLACK {
        LinearRgba::rgb(0.54, 0.48, 0.75)
    } else {
        shade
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

type Outfits<'w, 's> = Query<'w, 's, Has<CustomAvatar>, Or<(With<Aster>, With<CustomAvatar>)>>;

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
    } = fabrics;
    // Split primitives and both eyes can share one imported sheet.
    let mut eye_maps = std::collections::HashMap::new();
    let mut skins = std::collections::HashMap::new();
    // Update existing outfits only while the hour or weather changes. Streamed
    // rigs inherit the current pair on creation, even in a steady sky.
    if rim.is_changed() {
        for (_, material) in materials.iter_mut() {
            material.rim_fill = rim.fill;
            material.rim_key = rim.key;
        }
    }
    for part in &parts {
        let Some((root, custom)) = parents
            .iter_ancestors(part.entity)
            .find_map(|e| roots.get(e).ok().map(|custom| (e, custom)))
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
        let mut name = part.name;
        if custom && part.head_copy && name.is_none() {
            let parent = parents.get(part.entity).unwrap().parent();
            name = parts.iter().find_map(|sibling| {
                (sibling.material.0 == part.material.0
                    && parents
                        .get(sibling.entity)
                        .is_ok_and(|p| p.parent() == parent))
                .then_some(sibling.name)
                .flatten()
            });
            if let Some(name) = name {
                commands.entity(part.entity).insert(name.clone());
            }
        }
        let name = name.map_or("", |n| n.0.as_str());
        let (kind, outline) = if custom {
            custom_surface(name)
        } else {
            surface(name)
        };
        let (color, shade, highlight) = if custom {
            commands
                .entity(part.entity)
                .insert(crate::fitting::OriginalPaint(part.material.0.clone()));
            custom_colors(source, kind)
        } else {
            (source.base_color.to_linear(), default(), default())
        };
        let sweep = if custom && kind == IRIS {
            source.shading_shift_texture.as_ref().and_then(|handle| {
                eye_maps
                    .entry(handle.id())
                    .or_insert_with(|| linear_hdmf(&mut images, handle))
                    .clone()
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
        let silk = materials.add(Silk {
            color,
            shade,
            highlight,
            custom: custom.into(),
            kind,
            style: *mode as u32,
            rim_fill: rim.fill,
            rim_key: rim.key,
            vowels: Vec4::ZERO,
            expression: Vec4::ZERO,
            fabric: fabric(name, kind),
            under: crate::fitting::under(AnimePalette::default().skin, skin.flatten()),
            paint: source.base_color_texture.clone(),
            has_sweep: sweep.is_some().into(),
            sweep,
            ..default()
        });
        // Removing MToon also opts this part out of its world-space outline pass.
        commands
            .entity(part.entity)
            .remove::<MeshMaterial3d<MToonMaterial>>()
            .insert(MeshMaterial3d(silk));
        if !custom && matches!(kind, FACE | IRIS | LASH | SCLERA) {
            commands.entity(part.entity).insert(Portrait(root));
        }
        if outline && (!custom || custom_outline(source)) {
            let tint = source.base_color.to_linear();
            let ink = materials.add(Silk {
                kind: HULL,
                style: *mode as u32,
                custom: custom.into(),
                outline_width_m: source.outline.width_factor,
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

#[derive(Component)]
struct Portrait(Entity);

fn paint_expression(
    parts: Query<(&Portrait, &MeshMaterial3d<Silk>)>,
    roots: Query<&EffectiveExpressionWeights>,
    mut materials: ResMut<Assets<Silk>>,
) {
    for (portrait, handle) in &parts {
        let Ok(weights) = roots.get(portrait.0) else {
            continue;
        };
        let get = |name: &str| weights.0.get(name).copied().unwrap_or_default();
        let Some(part) = materials.get(&handle.0) else {
            continue;
        };
        let (vowels, expression) = if part.kind == FACE {
            (
                Vec4::new(get("aa"), get("ih"), get("ou"), get("ee")),
                Vec4::new(get("oh"), 0., get("happy"), get("relaxed")),
            )
        } else {
            (
                Vec4::ZERO,
                Vec4::new(0., get("blink"), get("happy"), get("relaxed")),
            )
        };
        if part.vowels != vowels || part.expression != expression {
            let mut part = materials.get_mut(&handle.0).unwrap();
            part.vowels = vowels;
            part.expression = expression;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            .init_resource::<crate::scenery::RimLight>()
            .init_resource::<ButtonInput<KeyCode>>()
            .add_systems(PostUpdate, dress);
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
        assert!(shader.contains("let t = ring_offset(n, up, h, uv, 0.25);"));
        assert!(shader.contains("ring_offset(n, up, h, uv, 0.08)"));
        // Noise below the smaller tilt keeps the strand nonzero at the pole.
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
                let at = |degrees: i32| {
                    let (y, z) = (degrees as f32).to_radians().sin_cos();
                    ring_offset(Vec3::new(0., y, z), h, 0.25)
                };
                let crossings: Vec<i32> = (-60..85)
                    .filter(|&d| at(d) > 0. && at(d + 1) <= 0.)
                    .collect();
                assert_eq!(crossings.len(), 1, "{follow} {yaw} {pitch}");
                assert!((5..60).contains(&crossings[0]), "{crossings:?}");
            }
        }
        for n in [Vec3::Y, Vec3::NEG_Y] {
            assert!(ring_offset(n, eye, 0.08 - 0.072).is_finite());
        }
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
    fn silk_uniform_size_is_unchanged_by_style() {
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
        let (before, mut kept) = layout("style");
        assert_eq!((size, before), (192, 192));
        // `style` sits in padding, so no other field moves.
        assert_eq!(kept.insert("style", 120), None);
        assert_eq!(offsets, kept);
        // The struct Bevy derives for the buffer upload agrees with the shader.
        assert_eq!(
            _SilkAsBindGroupUniformStructBindGroup0::min_size().get(),
            size
        );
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
    fn linear_hdmf_reuses_data_images_and_skips_missing_maps() {
        let mut images = Assets::<Image>::default();
        let mut image = Image::default();
        image.texture_descriptor.format = bevy::render::render_resource::TextureFormat::Rgba8Unorm;
        let handle = images.add(image);
        assert_eq!(linear_hdmf(&mut images, &handle), Some(handle));
        assert_eq!(linear_hdmf(&mut images, &Handle::default()), None);
    }

    #[test]
    fn custom_faces_forward_optional_sweep_and_material_width_to_silk() {
        let mut app = dressing_app();
        let cases = [(Some(Handle::<Image>::default()), 0.00035), (None, 0.0008)];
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
    fn custom_materials_match_aliases_and_blender_suffixes() {
        for (names, kind, outline) in [
            ("Face PORCELAIN", FACE, true),
            ("skin.001 BodySkin concha", SKIN, true),
            ("Hair lilac", HAIR, true),
            ("Iris Tide Steel", IRIS, false),
            ("Lash.001 Brow", LASH, false),
            ("ivory SCLERA", SCLERA, false),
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
        assert!(lookup.contains("sunlight = head_sunlight(in.point, sun, in.clip.xy);"));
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

    /// CPU mirror of the tights coverage in silk.wesl.
    fn tights_opacity(denier: f32, facing: f32) -> f32 {
        let a = 1.0 - (-denier / 40.0).exp();
        1.0 - (1.0 - a).powf(1.0 / facing.max(0.2))
    }

    #[test]
    fn tights_opacity_is_bounded_and_rises_at_grazing_angles_and_with_denier() {
        let shader = include_str!("silk.wesl");
        assert!(shader.contains("1.0 - exp(-silk.fabric.x / 40.0)"));
        assert!(shader.contains("1.0 - pow(1.0 - a, 1.0 / max(dot(n, eye), 0.2))"));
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
                if hosiery(name) {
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
}
