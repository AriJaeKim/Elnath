//! Apply a profile once on scene initialization and again on player edits.
//! Never scale an actor, mutate an imported asset, or compound spring multipliers.
use crate::{
    Player, Resident, Valley,
    customizer::Studio,
    silk::{self, Silk},
};
use bevy::{gltf::GltfMaterialName, mesh::morph::MorphWeights, prelude::*};
use bevy_vrm1::prelude::{Initialized, MToonMaterial, SpringJointProps, VrmHandle};
use elnath_core::{
    AnimePalette, CharacterProfile, FaceCosmetics, IrisCosmetics, Proportions, Tint, WagaraWeave,
    WardrobeLayers, WeaveProfile,
};

pub fn register(app: &mut App) {
    app.add_systems(
        PostUpdate,
        fit.after(silk::dress).before(TransformSystems::Propagate),
    );
}

#[derive(Component)]
pub struct Fitted(pub CharacterProfile);
#[derive(Component)]
struct RestSpring(SpringJointProps);

// Both writers consume the same fitted properties. Ownership never replaces
// SpringJointProps, so editing a managed rig still starts from authored values.
fn fit_spring(props: &mut SpringJointProps, rest: SpringJointProps, profile: &CharacterProfile) {
    props.stiffness = rest.stiffness * profile.springs.stiffness;
    props.drag_force = (rest.drag_force * profile.springs.drag).clamp(0., 1.);
}

#[derive(Component)]
pub(crate) struct OriginalPaint(pub Handle<MToonMaterial>);

const ASTER_SKIN: Tint = [255, 214, 183];

fn linear([r, g, b]: Tint) -> LinearRgba {
    Color::srgb_u8(r, g, b).to_linear()
}

fn multiply(a: LinearRgba, b: LinearRgba) -> LinearRgba {
    LinearRgba::rgb(a.red * b.red, a.green * b.green, a.blue * b.blue)
}

/// Skin seen through sheer fabric. `authored` is a custom avatar's own tint
/// from `silk::skin_tint`. An edited palette replaces it, as it does on the
/// skin parts. Skin painted only by its texture has no tint to read, so it
/// takes the same warm correction as the bundled rig.
pub(crate) fn under(skin: Tint, authored: Option<LinearRgba>) -> Vec4 {
    let skin = match authored {
        Some(tint) if skin == AnimePalette::default().skin => tint,
        Some(_) => linear(skin),
        None => multiply(linear(skin), linear(ASTER_SKIN)),
    };
    Vec4::new(skin.red, skin.green, skin.blue, 1.0)
}

pub(crate) fn colors(name: &str, p: AnimePalette) -> Option<(LinearRgba, LinearRgba, LinearRgba)> {
    let (base, shade, accent) = match name {
        "face" | "skin" | "eyelid" => (p.skin, p.skin_shadow, p.skin),
        "hair" => (p.hair, p.hair_shadow, p.hair_highlight),
        "lilac" | "highlight" => (p.hair_highlight, p.hair_shadow, p.hair_highlight),
        "iris" => (p.iris, p.iris, p.catchlight),
        "catchlight" => (p.catchlight, p.catchlight, p.catchlight),
        "teal" | "primary" => (p.primary, [194, 184, 225], p.secondary),
        "rose" | "secondary" => (p.secondary, [194, 184, 225], p.primary),
        _ => return None,
    };
    Some((linear(base), linear(shade), linear(accent)))
}
/// Packed multi-layer iris & heterochromia parameters ready for GPU `Silk`
/// uniform wiring (zero allocations, strictly finite).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A cosmetics uniform packer"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackedIrisParams {
    /// `(left_hue_turns, right_hue_turns, limbal_ring, pupil_scale)`.
    pub primary: Vec4,
    /// `(motif_code, heterochromia_active, 0.0, 0.0)`.
    pub detail: Vec4,
}

/// Deterministic bundle of packed cosmetics and micro-weave shader parameters.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A cosmetics uniform bundle"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PackedCosmetics {
    pub wagara: Vec4,
    pub iris: PackedIrisParams,
    pub face: Vec4,
}

/// Pack *Wagara* & Victorian micro-weave parameters into a finite `Vec4`:
/// `(pattern_id, scale, contrast, active_mask)`.
///
/// `WagaraWeave::Plain` always emits zero contrast and zero active mask so
/// unpatterned garments take the exact neutral shader path.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A wagara weave packer"
    )
)]
pub fn pack_wagara_params(mut weave: WeaveProfile) -> Vec4 {
    weave.clamp();
    let patterned = weave.pattern != WagaraWeave::Plain;
    let contrast = if patterned { weave.contrast } else { 0.0 };
    let active = if patterned && contrast > 0.0 {
        1.0
    } else {
        0.0
    };
    Vec4::new(
        f32::from(weave.pattern.code()),
        weave.scale,
        contrast,
        active,
    )
}

/// Pack multi-layer iris and sagittal heterochromia parameters into two finite
/// `Vec4` registers for downstream `IRIS` material wiring.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A iris cosmetics packer"
    )
)]
pub fn pack_iris_params(mut iris: IrisCosmetics) -> PackedIrisParams {
    iris.clamp();
    let hetero = if iris.is_heterochromia() { 1.0 } else { 0.0 };
    PackedIrisParams {
        primary: Vec4::new(
            iris.left_hue / 360.0,
            iris.right_hue / 360.0,
            iris.limbal_ring,
            iris.pupil_scale,
        ),
        detail: Vec4::new(f32::from(iris.motif.code()), hetero, 0.0, 0.0),
    }
}

/// Pack single-pass UV facial cosmetics into a finite `Vec4`:
/// `(lip_tint, eyeliner, freckles, blush)`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A face cosmetics packer"
    )
)]
pub fn pack_face_cosmetics(mut face: FaceCosmetics) -> Vec4 {
    face.clamp();
    Vec4::new(face.lip_tint, face.eyeliner, face.freckles, face.blush)
}

/// Safe getter for a profile's packed *Wagara* weave parameters.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A profile wagara getter"
    )
)]
pub fn wagara_params(profile: &CharacterProfile) -> Vec4 {
    pack_wagara_params(profile.weave)
}

/// Safe getter for a profile's packed iris parameters.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A profile iris getter"
    )
)]
pub fn iris_params(profile: &CharacterProfile) -> PackedIrisParams {
    pack_iris_params(profile.iris)
}

/// Safe getter for a profile's packed face cosmetics parameters.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A profile face getter"
    )
)]
pub fn face_cosmetics(profile: &CharacterProfile) -> Vec4 {
    pack_face_cosmetics(profile.face)
}

/// Pack every presentation cosmetic channel from a [`CharacterProfile`].
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "no runtime shader caller yet; Wave P3-A profile cosmetics bundle"
    )
)]
pub fn pack_profile_cosmetics(profile: &CharacterProfile) -> PackedCosmetics {
    PackedCosmetics {
        wagara: pack_wagara_params(profile.weave),
        iris: pack_iris_params(profile.iris),
        face: pack_face_cosmetics(profile.face),
    }
}

/// The first layer token wins, even after an exporter or avatar prefix.
/// Studio advertises exactly the same switches that fit applies.
pub(crate) enum Layer {
    Jacket,
    Scarf,
    Headgear,
}

impl Layer {
    pub(crate) fn from_material(name: &str) -> Option<Self> {
        silk::material_tokens(name).find_map(|word| {
            if word.eq_ignore_ascii_case("jacket") || word.eq_ignore_ascii_case("outerwear") {
                Some(Self::Jacket)
            } else if word.eq_ignore_ascii_case("scarf") || word.eq_ignore_ascii_case("accessories")
            {
                Some(Self::Scarf)
            } else if word.eq_ignore_ascii_case("headgear") {
                Some(Self::Headgear)
            } else {
                None
            }
        })
    }

    fn visible(self, layers: WardrobeLayers) -> bool {
        match self {
            Self::Jacket => layers.jacket,
            Self::Scarf => layers.scarf,
            Self::Headgear => layers.headgear,
        }
    }
}

fn morph(name: &str, b: Proportions) -> Option<f32> {
    Some(match name {
        "shoulders" => b.shoulders,
        "hips" => b.hips,
        "waist" => b.waist,
        "chest" => b.chest,
        "limbs" => b.limbs,
        "softness" => b.softness,
        _ => return None,
    })
}

#[derive(bevy::ecs::query::QueryData)]
#[query_data(mutable)]
struct Piece {
    entity: Entity,
    name: Option<&'static GltfMaterialName>,
    visibility: Option<&'static mut Visibility>,
    silk: Option<&'static MeshMaterial3d<Silk>>,
    regional: Option<&'static crate::secondary::render::Source>,
    toon: Option<&'static mut MeshMaterial3d<MToonMaterial>>,
    spring: Option<&'static mut SpringJointProps>,
    rest: Option<&'static RestSpring>,
    original: Option<&'static OriginalPaint>,
    skin_shade: Option<&'static silk::SkinShade>,
    morph: Option<&'static mut MorphWeights>,
}

#[derive(bevy::ecs::system::SystemParam)]
struct Materials<'w> {
    silk: ResMut<'w, Assets<Silk>>,
    toon: ResMut<'w, Assets<MToonMaterial>>,
    meshes: Res<'w, Assets<Mesh>>,
}

type Models<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static ChildOf,
        &'static mut Transform,
        Ref<'static, Initialized>,
        Option<&'static Fitted>,
    ),
    With<VrmHandle>,
>;

#[derive(bevy::ecs::system::SystemParam)]
struct Cast<'w, 's> {
    valley: Res<'w, Valley>,
    actors: Query<'w, 's, (Has<Player>, Option<&'static Resident>)>,
}

fn fit(
    mut commands: Commands,
    studio: Res<Studio>,
    cast: Cast,
    mut models: Models,
    children: Query<&Children>,
    mut pieces: Query<Piece>,
    mut assets: Materials,
) {
    for (root, parent, mut transform, initialized, prior) in &mut models {
        let Ok((player, resident)) = cast.actors.get(parent.parent()) else {
            continue;
        };
        if !initialized.is_changed() && prior.is_some_and(|old| !player || old.0 == studio.profile)
        {
            continue;
        }
        let profile = if player {
            studio.profile.clone()
        } else if let Some(r) = resident {
            let Some(house) = cast.valley.houses.get(r.slot) else {
                continue;
            };
            CharacterProfile::for_home(house.resident.home)
        } else {
            CharacterProfile::default()
        };
        let body = profile.body;
        transform.scale = Vec3::splat(body.height);
        let authored = silk::skin_tint(children.iter_descendants(root).filter_map(|e| {
            let part = pieces.get(e).ok()?;
            let source = part.original.map(|o| &o.0).or(part.toon.map(|h| &h.0));
            let tint = source
                .and_then(|h| assets.toon.get(h))
                .map(|m| m.base_color.to_linear())
                .or_else(|| part.regional?.original.map(|(base, ..)| base))?;
            Some((part.name?.0.as_str(), tint))
        }));
        for entity in children.iter_descendants(root) {
            let Ok(part) = pieces.get_mut(entity) else {
                continue;
            };
            if let Some(mut props) = part.spring {
                let rest = part.rest.map_or(*props, |r| r.0);
                if part.rest.is_none() {
                    commands.entity(part.entity).insert(RestSpring(rest));
                }
                fit_spring(&mut props, rest, &profile);
            }
            if let Some(mut weights) = part.morph
                && let Some(names) = weights
                    .first_mesh()
                    .and_then(|h| assets.meshes.get(h))
                    .and_then(|m| m.try_morph_target_names().ok().flatten())
            {
                for (name, w) in names.iter().zip(weights.weights_mut()) {
                    if let Some(value) = morph(name, body) {
                        *w = value;
                    }
                }
            }
            let name = part.name.map_or("", |n| n.0.as_str());
            let mut paint = silk::paint_name(name);
            // `dress` may resolve a bare eye part to skin, which the name can't say.
            if matches!(paint, "lower" | "crease")
                && part
                    .silk
                    .map(|h| &h.0)
                    .or_else(|| part.regional.map(|r| &r.silk))
                    .and_then(|h| assets.silk.get(h))
                    .is_some_and(|m| matches!(m.kind, silk::FACE | silk::SKIN))
            {
                paint = "face";
            }
            if let (Some(mut visibility), Some(layer)) =
                (part.visibility, Layer::from_material(name))
            {
                *visibility = if layer.visible(profile.layers) {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
            }
            let palette = colors(paint, profile.palette);
            if let Some(handle) = part
                .silk
                .map(|h| &h.0)
                .or_else(|| part.regional.map(|r| &r.silk))
                && let Some(mut mat) = assets.silk.get_mut(handle)
            {
                mat.under = under(profile.palette.skin, authored.filter(|_| mat.custom != 0));
                if mat.custom != 0 {
                    // Imported morphs already fit this rig. Never apply Aster joint offsets.
                    let original = part
                        .original
                        .and_then(|o| assets.toon.get(&o.0))
                        .map(|source| {
                            let fallback = part
                                .skin_shade
                                .map_or_else(|| silk::skin_fallback(None), |s| s.0);
                            silk::custom_colors(source, mat.kind, fallback)
                        })
                        .or_else(|| part.regional.and_then(|r| r.original));
                    if let Some(original) = original {
                        (mat.color, mat.shade, mat.highlight) = palette
                            .filter(|_| palette != colors(paint, AnimePalette::default()))
                            .unwrap_or(original);
                    }
                    continue;
                }
                mat.torso = Vec4::new(body.shoulders, body.hips, body.waist, body.chest);
                mat.limbs = Vec2::new(body.limbs, body.softness);
                if let Some((base, shade, highlight)) = palette {
                    mat.color = if paint == "skin" {
                        multiply(base, linear(ASTER_SKIN))
                    } else {
                        base
                    };
                    mat.shade = shade;
                    mat.highlight = highlight;
                }
            }
            if let (Some(mut handle), Some((base, shade, _))) = (part.toon, palette) {
                // A local asset keeps its authored MToon colors until the
                // corresponding profile channel changes. START restores it.
                let source = part.original.map_or(&handle.0, |o| &o.0).clone();
                if palette == colors(paint, AnimePalette::default()) {
                    handle.0 = source;
                } else if let Some(mut mat) = assets.toon.get(&source).cloned() {
                    if part.original.is_none() {
                        commands.entity(entity).insert(OriginalPaint(source));
                    }
                    mat.base_color = base.with_alpha(mat.base_color.alpha()).into();
                    mat.shade.color = multiply(base, shade);
                    handle.0 = assets.toon.add(mat);
                }
            }
        }
        commands.entity(root).insert(Fitted(profile));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_symbios_ground::HeightMap;

    #[test]
    fn resident_looks_survive_respawn_and_ignore_player_edits() {
        let mut app = App::new();
        let houses = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings;
        let expected: Vec<_> = houses
            .iter()
            .map(|h| CharacterProfile::for_home(h.resident.home))
            .collect();
        assert!(expected.len() > 1);
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<Studio>()
            .insert_resource(Valley {
                id: crate::REGION,
                ground: HeightMap::new(2, 2, 1.),
                houses,
            })
            .add_systems(Update, fit);
        let spawn = |app: &mut App, slot| {
            let actor = app.world_mut().spawn(Resident { slot }).id();
            app.world_mut()
                .spawn((
                    ChildOf(actor),
                    Transform::default(),
                    VrmHandle(default()),
                    Initialized,
                ))
                .id()
        };
        // A late initialization from a larger, departing village must
        // not index a resident that no longer exists in this scene.
        let stale = spawn(&mut app, expected.len());
        let mut roots: Vec<_> = (0..expected.len())
            .map(|slot| spawn(&mut app, slot))
            .collect();
        app.update();
        assert!(app.world().get::<Fitted>(stale).is_none());
        app.world_mut().despawn(stale);
        app.world_mut().despawn(roots[0]);
        roots[0] = spawn(&mut app, 0);
        app.world_mut().resource_mut::<Studio>().profile = CharacterProfile::from_seed(9);
        app.update();
        let mut looks = std::collections::HashSet::new();
        for (id, profile) in roots.into_iter().zip(expected) {
            let actual = &app.world().get::<Fitted>(id).unwrap().0;
            assert_eq!(actual, &profile);
            assert!(looks.insert((
                actual.palette.hair,
                actual.palette.iris,
                actual.palette.primary
            )));
        }
    }

    #[test]
    fn custom_silk_keeps_authored_paint_and_morphs_on_reset() {
        use bevy::mesh::{morph::MeshMorphWeights, skinning::SkinnedMesh};
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<Studio>()
            .init_resource::<crate::scenery::RimLight>()
            .init_resource::<silk::RenderStyleMode>()
            .init_resource::<silk::LinearMaps>()
            .insert_resource(Valley {
                id: crate::REGION,
                ground: HeightMap::new(2, 2, 1.),
                houses: vec![],
            })
            .add_systems(Update, (silk::dress, fit).chain());
        let world = app.world_mut();
        let player = world.spawn(Player).id();
        let root = world
            .spawn((
                ChildOf(player),
                VrmHandle(default()),
                Initialized,
                silk::CustomAvatar,
                Transform::default(),
            ))
            .id();
        let shade = LinearRgba::rgb(0.86, 0.74, 0.77);
        let mut source = MToonMaterial {
            base_color: Color::srgb(0.8, 0.6, 0.4),
            ..default()
        };
        source.shade.color = shade;
        source.outline.mode = bevy_vrm1::prelude::OutlineWidthMode::WorldCoordinates;
        source.outline.width_factor = 0.00055;
        let base = source.base_color.to_linear();
        let handle = world.resource_mut::<Assets<MToonMaterial>>().add(source);
        let part = world
            .spawn((
                ChildOf(root),
                GltfMaterialName("face".into()),
                Mesh3d::default(),
                SkinnedMesh::default(),
                MeshMaterial3d(handle.clone()),
                MeshMorphWeights::Reference(root),
            ))
            .id();
        let head = world
            .spawn((
                ChildOf(root),
                bevy_vrm1::prelude::VrmHeadOnly,
                Mesh3d::default(),
                SkinnedMesh::default(),
                MeshMaterial3d(handle),
            ))
            .id();
        app.update();
        let world = app.world();
        assert_eq!(world.get::<GltfMaterialName>(head).unwrap().0, "face");
        assert!(
            !world
                .entity(part)
                .contains::<MeshMaterial3d<MToonMaterial>>()
        );
        let hull = world.get::<Children>(part).unwrap()[0];
        assert!(
            matches!(world.get::<MeshMorphWeights>(hull), Some(MeshMorphWeights::Reference(e)) if *e == root)
        );
        let material = |world: &World, e| {
            let handle = world.get::<MeshMaterial3d<Silk>>(e).unwrap();
            let m = world.resource::<Assets<Silk>>().get(&handle.0).unwrap();
            (m.kind, m.color, m.shade, m.torso)
        };
        let seen = |world: &World, e| {
            let handle = world.get::<MeshMaterial3d<Silk>>(e).unwrap();
            world
                .resource::<Assets<Silk>>()
                .get(&handle.0)
                .unwrap()
                .under
        };
        let authored_under = Vec4::new(base.red, base.green, base.blue, 1.);
        assert_eq!(seen(world, part), authored_under);
        assert_eq!(material(world, hull).0, silk::HULL);
        let original = (silk::FACE, base, shade, Vec4::ZERO);
        assert_eq!(material(world, part), original);
        assert_eq!(material(world, head), original);
        let profile = &mut app.world_mut().resource_mut::<Studio>().profile;
        profile.palette.skin = [171, 103, 84];
        profile.body.chest = 0.6;
        app.update();
        assert_eq!(material(app.world(), part).1, linear([171, 103, 84]));
        assert_eq!(material(app.world(), part).3, Vec4::ZERO);
        assert_eq!(seen(app.world(), part), under([171, 103, 84], Some(base)));
        app.world_mut().resource_mut::<Studio>().profile = default();
        app.update();
        assert_eq!(material(app.world(), part), original);
        assert_eq!(seen(app.world(), part), authored_under);
        assert_eq!(app.world().get::<Children>(part).unwrap().len(), 1);

        // Yura prefixes each paint with its owner. Every skin part follows one
        // edit, and names without a palette channel keep their authored paint.
        for (name, painted) in [
            ("CS.hand.skin", true),
            ("CS.nail.skin", true),
            ("CS.face", true),
            ("CS.face.001", true),
            ("Seraphina_Face.001", true),
            ("M_Skin_Body_001", true),
            ("M-Skin/Body", true),
            ("Seraphina Hair Back", false),
            ("CS.lock3.hair", false),
            ("VH.Suit.wool", false),
        ] {
            let world = app.world_mut();
            world.entity_mut(part).insert(GltfMaterialName(name.into()));
            world.resource_mut::<Studio>().profile.palette.skin = [171, 103, 84];
            app.update();
            let color = material(app.world(), part).1;
            assert_eq!(color == linear([171, 103, 84]), painted, "{name}");
            app.world_mut().resource_mut::<Studio>().profile = default();
            app.update();
            assert_eq!(material(app.world(), part), original, "{name}");
        }
    }

    #[test]
    fn palette_reset_restores_skin_fallbacks_and_ambiguous_roles() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<Studio>()
            .init_resource::<crate::scenery::RimLight>()
            .init_resource::<silk::RenderStyleMode>()
            .init_resource::<silk::LinearMaps>()
            .insert_resource(Valley {
                id: crate::REGION,
                ground: HeightMap::new(2, 2, 1.),
                houses: vec![],
            })
            .add_systems(Update, (silk::dress, fit).chain());
        let world = app.world_mut();
        let player = world.spawn(Player).id();
        let root = world
            .spawn((
                ChildOf(player),
                VrmHandle(default()),
                Initialized,
                silk::CustomAvatar,
                Transform::default(),
            ))
            .id();
        let authored = LinearRgba::rgb(0.86, 0.60, 0.50);
        let violet = LinearRgba::rgb(0.54, 0.48, 0.75);
        let warm = silk::skin_fallback(Some(authored));
        // The one authored skin shade on the rig supplies the other parts' hue.
        let parts = [
            ("body.skin", authored, authored),
            ("face", LinearRgba::WHITE, warm),
            ("hand.skin", LinearRgba::BLACK, warm),
            ("cloth", LinearRgba::WHITE, violet),
            ("cloth.trim", authored, authored),
            ("CS / Lower", LinearRgba::WHITE, violet),
        ]
        .map(|(name, shade, want)| {
            let mut source = MToonMaterial::default();
            source.shade.color = shade;
            let handle = world.resource_mut::<Assets<MToonMaterial>>().add(source);
            let part = world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName(name.into()),
                    Mesh3d::default(),
                    bevy::mesh::skinning::SkinnedMesh::default(),
                    MeshMaterial3d(handle),
                ))
                .id();
            (part, name, want)
        });
        let shade = |world: &World, part| {
            let handle = world.get::<MeshMaterial3d<Silk>>(part).unwrap();
            let material = world.resource::<Assets<Silk>>().get(&handle.0).unwrap();
            (material.kind, material.shade)
        };
        app.update();
        let dressed = parts.map(|(part, name, want)| {
            let got = shade(app.world(), part);
            assert_eq!(got.1, want, "{name}");
            got
        });
        app.world_mut()
            .resource_mut::<Studio>()
            .profile
            .palette
            .skin_shadow = [90, 50, 40];
        app.update();
        assert_eq!(shade(app.world(), parts[1].0).1, linear([90, 50, 40]));
        app.world_mut().resource_mut::<Studio>().profile = default();
        app.update();
        for ((part, name, _), want) in parts.into_iter().zip(dressed) {
            assert_eq!(shade(app.world(), part), want, "{name}");
        }
    }

    #[test]
    fn studio_skin_edits_and_reset_reach_resolved_eyelids() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<Studio>()
            .init_resource::<crate::scenery::RimLight>()
            .init_resource::<silk::RenderStyleMode>()
            .init_resource::<silk::LinearMaps>()
            .insert_resource(Valley {
                id: crate::REGION,
                ground: HeightMap::new(2, 2, 1.),
                houses: vec![],
            })
            .add_systems(Update, (silk::dress, fit).chain());
        let world = app.world_mut();
        let player = world.spawn(Player).id();
        let root = world
            .spawn((
                ChildOf(player),
                VrmHandle(default()),
                Initialized,
                silk::CustomAvatar,
                Transform::default(),
            ))
            .id();
        let handle = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let parts = ["CS / Lower", "CS_Crease_R", "CS.Eyelid"].map(|name| {
            world
                .spawn((
                    ChildOf(root),
                    GltfMaterialName(name.into()),
                    bevy::gltf::GltfMeshName("Eyelid".into()),
                    Mesh3d::default(),
                    bevy::mesh::skinning::SkinnedMesh::default(),
                    MeshMaterial3d(handle.clone()),
                ))
                .id()
        });
        let paint = |world: &World, part| {
            let handle = world.get::<MeshMaterial3d<Silk>>(part).unwrap();
            let material = world.resource::<Assets<Silk>>().get(&handle.0).unwrap();
            (material.kind, material.color, material.shade)
        };
        app.update();
        let dressed = parts.map(|part| paint(app.world(), part));
        let palette = &mut app.world_mut().resource_mut::<Studio>().profile.palette;
        palette.skin = [171, 103, 84];
        palette.skin_shadow = [90, 50, 40];
        app.update();
        for part in parts {
            let want = (silk::FACE, linear([171, 103, 84]), linear([90, 50, 40]));
            assert_eq!(paint(app.world(), part), want);
        }
        app.world_mut().resource_mut::<Studio>().profile = default();
        app.update();
        assert_eq!(parts.map(|part| paint(app.world(), part)), dressed);
    }

    #[test]
    fn fitting_is_per_instance_and_uses_authored_spring_values() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<MToonMaterial>>()
            .init_resource::<Assets<Silk>>()
            .init_resource::<Studio>()
            .insert_resource(Valley {
                id: crate::REGION,
                ground: HeightMap::new(2, 2, 1.),
                houses: vec![],
            })
            .add_systems(Update, fit);
        let world = app.world_mut();
        let player = world.spawn(Player).id();
        let root = world
            .spawn((
                ChildOf(player),
                Transform::default(),
                VrmHandle(default()),
                Initialized,
            ))
            .id();
        let source = world
            .resource_mut::<Assets<MToonMaterial>>()
            .add(MToonMaterial::default());
        let mesh = world.resource_mut::<Assets<Mesh>>().add(
            Mesh::from(Cuboid::default())
                .with_morph_target_names(vec!["chest".into(), "blink".into()]),
        );
        let part = world
            .spawn((
                ChildOf(root),
                GltfMaterialName("jacket.primary".into()),
                Visibility::Inherited,
                MeshMaterial3d(source.clone()),
                MorphWeights::new(vec![0., 0.7], Some(mesh)).unwrap(),
                SpringJointProps {
                    stiffness: 2.,
                    drag_force: 0.6,
                    ..default()
                },
            ))
            .id();
        let original = world
            .resource::<Assets<MToonMaterial>>()
            .get(&source)
            .unwrap()
            .base_color;
        let p = &mut world.resource_mut::<Studio>().profile;
        p.palette.primary = [47, 90, 210];
        p.body.height = 1.1;
        p.body.chest = 0.5;
        p.layers.jacket = false;
        p.springs.stiffness = 2.;
        p.springs.drag = 2.;
        app.update();
        let world = app.world();
        assert_eq!(
            world.get::<Transform>(root).unwrap().scale,
            Vec3::splat(1.1)
        );
        assert_eq!(world.get::<Visibility>(part), Some(&Visibility::Hidden));
        assert_eq!(
            world.get::<MorphWeights>(part).unwrap().weights(),
            &[0.5, 0.7]
        );
        let props = world.get::<SpringJointProps>(part).unwrap();
        assert_eq!((props.stiffness, props.drag_force), (4., 1.));
        let materials = world.resource::<Assets<MToonMaterial>>();
        assert_eq!(materials.get(&source).unwrap().base_color, original);
        let instance = world.get::<MeshMaterial3d<MToonMaterial>>(part).unwrap();
        let mat = materials.get(&instance.0).unwrap();
        let base = linear([47, 90, 210]);
        assert_eq!(mat.base_color.to_linear(), base);
        assert_eq!(mat.shade.color, multiply(base, linear([194, 184, 225])));
        app.world_mut().resource_mut::<Studio>().profile = default();
        app.update();
        assert_eq!(
            app.world()
                .get::<MeshMaterial3d<MToonMaterial>>(part)
                .unwrap()
                .0,
            source
        );
        let props = app.world().get::<SpringJointProps>(part).unwrap();
        assert_eq!((props.stiffness, props.drag_force), (2., 0.6));
        assert_eq!(
            app.world().get::<Visibility>(part),
            Some(&Visibility::Inherited)
        );

        let world = app.world_mut();
        world
            .entity_mut(part)
            .insert(GltfMaterialName("Seraphina-Jacket/Primary_001".into()));
        let profile = &mut world.resource_mut::<Studio>().profile;
        profile.palette.primary = [47, 90, 210];
        profile.layers.jacket = false;
        app.update();
        let world = app.world();
        assert_eq!(world.get::<Visibility>(part), Some(&Visibility::Hidden));
        let instance = world.get::<MeshMaterial3d<MToonMaterial>>(part).unwrap();
        let materials = world.resource::<Assets<MToonMaterial>>();
        assert_eq!(
            materials.get(&instance.0).unwrap().base_color.to_linear(),
            base
        );
    }

    #[test]
    fn packers_emit_neutral_defaults_and_sanitize_non_finite_inputs() {
        let default_profile = CharacterProfile::default();
        let packed = pack_profile_cosmetics(&default_profile);
        assert_eq!(packed.wagara, Vec4::new(0.0, 1.0, 0.0, 0.0));
        assert_eq!(packed.iris.primary, Vec4::new(0.0, 0.0, 0.0, 1.0));
        assert_eq!(packed.iris.detail, Vec4::ZERO);
        assert_eq!(packed.face, Vec4::ZERO);
        assert_eq!(wagara_params(&default_profile), packed.wagara);
        assert_eq!(iris_params(&default_profile), packed.iris);
        assert_eq!(face_cosmetics(&default_profile), packed.face);

        let poisoned_weave = WeaveProfile {
            pattern: WagaraWeave::Asanoha,
            scale: f32::NAN,
            contrast: f32::INFINITY,
        };
        let wagara = pack_wagara_params(poisoned_weave);
        assert!(wagara.is_finite());
        assert_eq!(wagara, Vec4::new(1.0, 1.0, 0.0, 0.0));

        let poisoned_iris = IrisCosmetics {
            left_hue: f32::NEG_INFINITY,
            right_hue: 999.0,
            limbal_ring: -5.0,
            motif: elnath_core::IrisMotif::Star,
            pupil_scale: f32::NAN,
        };
        let iris = pack_iris_params(poisoned_iris);
        assert!(iris.primary.is_finite() && iris.detail.is_finite());
        assert_eq!(iris.primary, Vec4::new(0.0, 0.5, 0.0, 1.0));
        assert_eq!(iris.detail, Vec4::new(1.0, 1.0, 0.0, 0.0));

        let poisoned_face = FaceCosmetics {
            lip_tint: f32::NAN,
            eyeliner: 4.0,
            freckles: -1.0,
            blush: f32::INFINITY,
        };
        let face = pack_face_cosmetics(poisoned_face);
        assert!(face.is_finite());
        assert_eq!(face, Vec4::new(0.0, 1.0, 0.0, 0.0));
    }

    #[test]
    fn packers_encode_all_wagara_weaves_heterochromia_and_face_channels() {
        for (idx, pattern) in WagaraWeave::ALL.into_iter().enumerate() {
            let weave = WeaveProfile {
                pattern,
                scale: 2.0,
                contrast: 0.65,
            };
            let packed = pack_wagara_params(weave);
            assert_eq!(packed.x, idx as f32);
            assert_eq!(packed.y, 2.0);
            if pattern == WagaraWeave::Plain {
                assert_eq!((packed.z, packed.w), (0.0, 0.0));
            } else {
                assert!((packed.z - 0.65).abs() < 1e-6);
                assert_eq!(packed.w, 1.0);
            }
        }

        let hetero = IrisCosmetics {
            left_hue: -90.0,
            right_hue: 90.0,
            limbal_ring: 0.75,
            motif: elnath_core::IrisMotif::Crescent,
            pupil_scale: 1.2,
        };
        let packed_iris = pack_iris_params(hetero);
        assert_eq!(packed_iris.primary, Vec4::new(-0.25, 0.25, 0.75, 1.2));
        assert_eq!(packed_iris.detail, Vec4::new(3.0, 1.0, 0.0, 0.0));

        let matched = IrisCosmetics {
            left_hue: 45.0,
            right_hue: 45.0,
            limbal_ring: 0.2,
            motif: elnath_core::IrisMotif::Blossom,
            pupil_scale: 0.9,
        };
        assert_eq!(pack_iris_params(matched).detail.y, 0.0);

        let face = FaceCosmetics {
            lip_tint: 0.3,
            eyeliner: 0.6,
            freckles: 0.2,
            blush: 0.8,
        };
        assert_eq!(pack_face_cosmetics(face), Vec4::new(0.3, 0.6, 0.2, 0.8));
    }
}
