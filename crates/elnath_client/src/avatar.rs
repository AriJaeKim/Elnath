//! Select named local asset roots before Bevy initializes its asset server.
use bevy::{
    animation::RepeatAnimation,
    asset::{AssetPath, io::AssetSourceBuilder},
    mesh::{VertexAttributeValues, skinning::SkinnedMesh},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use std::path::{Path, PathBuf};

const PUBLIC_DIR: &str = "assets/avatars";
/// Residents and other players wear this rig. It is also the player's fallback.
const ASTER: &str = "traveler-layered.vrm";
/// The player's rig when `--avatar` is absent.
const YURA: &str = "yura.vrm";
/// Rigs without their own clip play this idle loop.
const IDLE: &str = "traveler.vrma";

/// Which shading and privacy rules a rig needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Painted fixture. Silk supplies its blink, mouth and body fit.
    Aster,
    /// Shipped VRM with its own materials and morphs.
    Yura,
    /// Private file. Reports redact its node names.
    Local,
}

#[derive(Clone)]
struct Model {
    kind: Kind,
    file: PathBuf,
    path: AssetPath<'static>,
    clip: Option<AssetPath<'static>>,
}

impl Model {
    fn register(app: &mut App, source: &'static str, path: &Path) -> Option<Self> {
        if !path.is_file() {
            eprintln!("Avatar unavailable, using fallback");
            return None;
        }
        let absolute = std::path::absolute(path).ok()?;
        let folder = absolute.parent()?.to_str()?;
        app.register_asset_source(source, AssetSourceBuilder::platform_default(folder, None));
        let file = PathBuf::from(absolute.file_name()?);
        let clip = path
            .with_extension("vrma")
            .is_file()
            .then(|| AssetPath::from(file.with_extension("vrma")).with_source(source));
        Some(Self {
            kind: Kind::Local,
            file: path.to_owned(),
            path: AssetPath::from(file).with_source(source),
            clip,
        })
    }

    /// `folder` must already back the `public` asset source.
    fn shipped(folder: &Path, name: &'static str, kind: Kind) -> Option<Self> {
        // Reports print this path. Keep one separator on every platform.
        let file = PathBuf::from(format!("{}/{name}", folder.to_str()?));
        if !file.is_file() {
            eprintln!("{name} unavailable, using fallback");
            return None;
        }
        Some(Self {
            kind,
            file,
            path: AssetPath::from(name).with_source("public"),
            clip: Some(AssetPath::from(IDLE).with_source("public")),
        })
    }

    /// An explicit path to a shipped rig keeps that rig's own shading rules.
    fn named_by(&self, path: &Path) -> Option<Self> {
        let same = path.canonicalize().ok()? == self.file.canonicalize().ok()?;
        same.then(|| Self {
            file: path.to_owned(),
            ..self.clone()
        })
    }
}

#[derive(Resource, Default)]
pub struct Wardrobe {
    aster: Option<Model>,
    player: Option<Model>,
    overlay: Option<Model>,
}

pub fn register(app: &mut App, custom: Option<&Path>, overlay: Option<&Path>) {
    register_from(app, Path::new(PUBLIC_DIR), custom, overlay);
}

fn register_from(app: &mut App, public: &Path, custom: Option<&Path>, overlay: Option<&Path>) {
    // The importer can split a primitive for first-person visibility. Normalize
    // the final mesh before either the CPU contact sites or the GPU see it.
    app.add_systems(
        PostUpdate,
        normalize_skins.before(TransformSystems::Propagate),
    );
    if let Some(folder) = std::path::absolute(public)
        .ok()
        .as_deref()
        .and_then(Path::to_str)
    {
        app.register_asset_source("public", AssetSourceBuilder::platform_default(folder, None));
    }
    let aster = Model::shipped(public, ASTER, Kind::Aster);
    let yura = Model::shipped(public, YURA, Kind::Yura);
    let requested = custom.and_then(|path| {
        [&aster, &yura]
            .into_iter()
            .flatten()
            .find_map(|model| model.named_by(path))
            .or_else(|| Model::register(app, "local", path))
    });
    let mut player = requested.or(yura).or_else(|| aster.clone());
    if let Some(player) = &mut player
        && player.clip.is_none()
    {
        player.clip = aster.as_ref().and_then(|m| m.clip.clone());
    }
    let mut overlay = overlay.and_then(|p| Model::register(app, "overlay", p));
    if let Some(layer) = &mut overlay {
        layer.clip = player.as_ref().and_then(|m| m.clip.clone());
    }
    app.insert_resource(Wardrobe {
        aster,
        player,
        overlay,
    });
}

#[derive(Component)]
pub struct Waiting;

/// The rig ships with the repository, so reports may name its nodes.
#[derive(Component)]
pub(crate) struct Shipped;

impl Wardrobe {
    /// Only Aster has the close-up portrait check in the smoke run.
    pub fn player_is_aster(&self) -> bool {
        self.player.as_ref().is_some_and(|m| m.kind == Kind::Aster)
    }

    pub fn player_path(&self) -> Option<&Path> {
        self.player.as_ref().map(|model| model.file.as_path())
    }
}

#[derive(bevy::ecs::system::SystemParam)]
pub struct DressingRoom<'w> {
    wardrobe: Res<'w, Wardrobe>,
    assets: Option<Res<'w, AssetServer>>,
}

impl DressingRoom<'_> {
    pub fn dress(
        &self,
        commands: &mut Commands,
        actor: Entity,
        target: Entity,
        slot: Option<usize>,
        fallback: &crate::fallback::Avatars,
    ) {
        let model = if slot.is_none() {
            self.wardrobe.player.as_ref()
        } else {
            self.wardrobe.aster.as_ref()
        };
        let (Some(model), Some(assets)) = (model, self.assets.as_deref()) else {
            fallback.dress(commands, actor, slot);
            return;
        };
        let root = model.spawn(commands, actor, target, assets);
        if slot.is_none() {
            commands.entity(root).insert(PlayerRig);
        }
        if model.kind != Kind::Local {
            commands.entity(root).insert(Shipped);
        }
        if model.kind != Kind::Aster {
            // The importer supplies this rig's expression settings and morph binds.
            commands.entity(root).insert((
                crate::silk::CustomAvatar,
                crate::expression::Performance::new(root),
                ExpressionOverrides::default(),
            ));
        }
        if slot.is_none()
            && let Some(layer) = &self.wardrobe.overlay
        {
            layer.spawn(commands, actor, target, assets);
        }
    }
}

#[derive(Component)]
pub(crate) struct PlayerRig;

impl Model {
    fn spawn(
        &self,
        commands: &mut Commands,
        actor: Entity,
        target: Entity,
        assets: &AssetServer,
    ) -> Entity {
        let mut root = commands.spawn((
            ChildOf(actor),
            VrmHandle(assets.load(self.path.clone())),
            LookAt::Target(target),
            Waiting,
            crate::secondary::Response::default(),
        ));
        root.observe(crate::secondary::bind::inspect);
        if self.kind == Kind::Aster {
            // The painted fixture has no glTF morphs. Supply the empty bind
            // table so VRM resolves its weights for the Silk shader.
            let performance = crate::expression::Performance::new(root.id());
            root.insert((
                crate::silk::Aster,
                performance,
                ExpressionOverrides::default(),
                VrmExpressionWeights::default(),
                EffectiveExpressionWeights::default(),
                ExpressionMorphBinds::default(),
                ExpressionSettings::default(),
            ));
        }
        if let Some(clip) = &self.clip {
            let owner = root.id();
            root.with_children(|p| {
                p.spawn(VrmaHandle(assets.load(clip.clone()))).observe(
                    move |event: On<LoadedVrma>, mut commands: Commands| {
                        commands.trigger(PlayVrma {
                            vrma: event.vrma,
                            repeat: RepeatAnimation::Forever,
                            transition_duration: default(),
                            reset_spring_bones: false,
                        });
                        commands.entity(owner).remove::<Waiting>();
                    },
                );
            });
        } else {
            root.observe(|event: On<Insert<Initialized>>, mut commands: Commands| {
                commands.entity(event.event_target()).remove::<Waiting>();
            });
        }
        root.id()
    }
}

type ChangedSkin = (With<SkinnedMesh>, Or<(Added<SkinnedMesh>, Changed<Mesh3d>)>);

fn normalize_skins(
    parts: Query<(Entity, &Mesh3d), ChangedSkin>,
    parents: Query<&ChildOf>,
    avatars: Query<(), With<VrmHandle>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    for (part, handle) in &parts {
        if parents.iter_ancestors(part).any(|e| avatars.contains(e))
            && let Some(mesh) = meshes.get(&handle.0)
            && let Ok(VertexAttributeValues::Float32x4(rows)) =
                mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
            && rows.iter().any(|row| {
                let mut normalized = *row;
                normalize_weights(&mut normalized);
                normalized != *row
            })
            && let Some(mut mesh) = meshes.get_mut(&handle.0)
            && let Ok(VertexAttributeValues::Float32x4(rows)) =
                mesh.try_attribute_mut(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        {
            for row in rows {
                normalize_weights(row);
            }
        }
    }
}

/// Rounding left in the sum of four divided `f32` weights. Dividing again would
/// only swap one rounding for another. Bevy marks `Mesh3d` as changed after every
/// edit of its mesh, so such a row would rewrite and upload the mesh each frame.
const SUM_ROUNDING: f32 = 4. * f32::EPSILON;

// glTF can have more than four influences. Bevy skins with the first set.
// An unweighted vertex must still follow a bone instead of falling to world zero.
fn normalize_weights(row: &mut [f32; 4]) {
    for w in row.iter_mut() {
        if !w.is_finite() || *w < 0. {
            *w = 0.;
        }
    }
    let sum: f32 = row.iter().sum();
    if !sum.is_finite() || sum <= f32::EPSILON {
        *row = [1., 0., 0., 0.];
    } else if (sum - 1.).abs() > SUM_ROUNDING {
        for w in row {
            *w /= sum;
        }
    }
}

#[cfg(test)]
mod skin_tests {
    use super::*;

    #[test]
    fn skinned_avatar_normalizes_once_without_dirtying_a_shared_mesh() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .add_systems(Update, normalize_skins);
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default());
        mesh.insert_attribute(
            Mesh::ATTRIBUTE_JOINT_WEIGHT,
            vec![[0.25_f32, 0.25, 0., 0.], [0.; 4]],
        );
        let handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        let root = app.world_mut().spawn(VrmHandle(default())).id();
        let spawn = |world: &mut World| {
            world.spawn((
                ChildOf(root),
                Mesh3d(handle.clone()),
                SkinnedMesh {
                    inverse_bindposes: default(),
                    joints: vec![root],
                },
            ));
        };
        spawn(app.world_mut());
        app.update();
        let meshes = app.world().resource_ref::<Assets<Mesh>>();
        let Some(VertexAttributeValues::Float32x4(rows)) = meshes
            .get(&handle)
            .unwrap()
            .attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        else {
            panic!("missing joint weights")
        };
        assert_eq!(rows, &[[0.5, 0.5, 0., 0.], [1., 0., 0., 0.]]);
        let changed = meshes.last_changed();
        spawn(app.world_mut());
        app.update();
        assert_eq!(
            app.world().resource_ref::<Assets<Mesh>>().last_changed(),
            changed
        );
    }

    #[test]
    fn rounding_in_the_sum_does_not_edit_a_mesh_every_frame() {
        let mut app = App::new();
        app.add_plugins((bevy::asset::AssetPlugin::default(), bevy::mesh::MeshPlugin))
            .add_systems(
                PostUpdate,
                normalize_skins.before(bevy::asset::AssetEventSystems),
            );
        // Dividing by the sum once leaves many of these a rounding step from one.
        let rows: Vec<[f32; 4]> = (1..2000_u16)
            .map(|i| [0.37, 0.61, 0.83, 0.97].map(|k| (f32::from(i) * k).fract()))
            .collect();
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default());
        mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, rows);
        let handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        let root = app.world_mut().spawn(VrmHandle(default())).id();
        app.world_mut().spawn((
            ChildOf(root),
            Mesh3d(handle.clone()),
            SkinnedMesh {
                inverse_bindposes: default(),
                joints: vec![root],
            },
        ));
        let read = |app: &App| {
            let meshes = app.world().resource_ref::<Assets<Mesh>>();
            let Some(VertexAttributeValues::Float32x4(rows)) = meshes
                .get(&handle)
                .unwrap()
                .attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
            else {
                panic!("missing joint weights")
            };
            (rows.clone(), meshes.last_changed())
        };
        app.update();
        let (rows, changed) = read(&app);
        for row in &rows {
            assert!(
                (row.iter().sum::<f32>() - 1.).abs() <= SUM_ROUNDING,
                "{row:?}"
            );
        }
        assert!(rows.iter().any(|row| row.iter().sum::<f32>() != 1.));
        for _ in 0..4 {
            app.update();
            assert!(read(&app) == (rows.clone(), changed), "edited again");
        }
    }

    #[test]
    fn rounded_weights_settle_after_one_pass() {
        let mut seed = 7_u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        let rows: Vec<[f32; 4]> = (0..20_000)
            .map(|_| std::array::from_fn(|_| noise()))
            .collect();
        for row in &rows {
            let mut once = *row;
            normalize_weights(&mut once);
            let mut twice = once;
            normalize_weights(&mut twice);
            assert_eq!(once, twice, "{row:?}");
        }

        // Bevy marks every user of a changed mesh, which runs the system again.
        let mut app = App::new();
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ));
        app.init_asset::<Mesh>()
            .add_systems(Update, normalize_skins)
            .add_systems(
                Last,
                bevy::mesh::mark_3d_meshes_as_changed_if_their_assets_changed,
            );
        let mut mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default());
        mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, rows);
        let handle = app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh);
        let root = app.world_mut().spawn(VrmHandle(default())).id();
        app.world_mut().spawn((
            ChildOf(root),
            Mesh3d(handle),
            SkinnedMesh {
                inverse_bindposes: default(),
                joints: vec![root],
            },
        ));
        let mut writes = Vec::new();
        for _ in 0..6 {
            let before = app.world().resource_ref::<Assets<Mesh>>().last_changed();
            app.update();
            let after = app.world().resource_ref::<Assets<Mesh>>().last_changed();
            writes.push(after != before);
        }
        assert_eq!(writes, [true, false, false, false, false, false]);
    }

    #[test]
    fn retained_weights_preserve_ratios_above_and_below_one() {
        for scale in [0.125, 1., 2.] {
            let mut w = [0.5 * scale, 0.25 * scale, 0., 0.25 * scale];
            normalize_weights(&mut w);
            assert_eq!(w, [0.5, 0.25, 0., 0.25]);
        }
    }

    #[test]
    fn empty_and_invalid_weights_follow_the_first_joint() {
        for mut w in [[0.; 4], [1e-12; 4], [f32::NAN, -1., f32::INFINITY, 0.]] {
            normalize_weights(&mut w);
            assert_eq!(w, [1., 0., 0., 0.]);
        }
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    const SHIPPED: &str = "../../assets/avatars";

    fn wardrobe(public: &Path, custom: Option<&Path>) -> Wardrobe {
        let mut app = App::new();
        register_from(&mut app, public, custom, None);
        app.world_mut().remove_resource().unwrap()
    }

    fn player(wardrobe: &Wardrobe) -> (Kind, String, String) {
        let model = wardrobe.player.as_ref().unwrap();
        (
            model.kind,
            model.path.to_string(),
            model.clip.as_ref().unwrap().to_string(),
        )
    }

    #[test]
    fn yura_is_the_default_player_and_aster_still_dresses_everyone_else() {
        let public = Path::new(SHIPPED);
        let default = wardrobe(public, None);
        let yura = (
            Kind::Yura,
            "public://yura.vrm".into(),
            "public://traveler.vrma".into(),
        );
        assert_eq!(player(&default), yura);
        assert_eq!(default.player_path(), Some(&*public.join(YURA)));
        assert!(!default.player_is_aster());
        assert_eq!(default.aster.as_ref().unwrap().kind, Kind::Aster);
        // A missing override never hides the default.
        let absent = wardrobe(public, Some(Path::new("absent.vrm")));
        assert_eq!(player(&absent), yura);
        assert_eq!(absent.player_path(), default.player_path());
    }

    #[test]
    fn an_explicit_path_overrides_yura() {
        let public = Path::new(SHIPPED);
        // Spell the shipped path another way. It is still the shipped file.
        let layered = Path::new("../elnath_client/../../assets/avatars").join(ASTER);
        let aster = wardrobe(public, Some(&layered));
        assert!(aster.player_is_aster());
        assert_eq!(aster.player_path(), Some(&*layered));
        let plain = public.join("traveler.vrm");
        let local = wardrobe(public, Some(&plain));
        assert_eq!(
            player(&local),
            (
                Kind::Local,
                "local://traveler.vrm".into(),
                "local://traveler.vrma".into()
            )
        );
        assert_eq!(local.player_path(), Some(&*plain));
    }

    #[test]
    fn missing_shipped_rigs_fall_back_to_aster_then_primitives() {
        let dir = std::env::temp_dir().join(format!("elnath-wardrobe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = wardrobe(&dir, None);
        std::fs::write(dir.join(ASTER), []).unwrap();
        let aster = wardrobe(&dir, None);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(empty.player.is_none() && empty.aster.is_none());
        assert!(aster.player_is_aster());
    }

    #[test]
    fn shipped_rigs_get_their_own_shading_and_privacy_markers() {
        use bevy::ecs::system::RunSystemOnce;
        for (custom, slot, aster, shipped) in [
            (None, None, false, true),
            (None, Some(0), true, true),
            (Some(ASTER), None, true, true),
            (Some("traveler.vrm"), None, false, false),
        ] {
            let mut app = App::new();
            let custom = custom.map(|name| Path::new(SHIPPED).join(name));
            register_from(&mut app, Path::new(SHIPPED), custom.as_deref(), None);
            app.add_plugins((MinimalPlugins, AssetPlugin::default()))
                .init_asset::<Gltf>()
                .init_asset::<VrmaAsset>();
            let world = app.world_mut();
            let actor = world.spawn_empty().id();
            let primitives =
                crate::fallback::Avatars::new(&mut Assets::default(), &mut Assets::default());
            world
                .run_system_once(move |mut commands: Commands, room: DressingRoom| {
                    room.dress(&mut commands, actor, actor, slot, &primitives);
                })
                .unwrap();
            let rig = world
                .query_filtered::<EntityRef, With<VrmHandle>>()
                .single(world)
                .unwrap();
            assert_eq!(rig.contains::<crate::silk::Aster>(), aster);
            assert_eq!(rig.contains::<crate::silk::CustomAvatar>(), !aster);
            assert_eq!(rig.contains::<Shipped>(), shipped);
            assert_eq!(rig.contains::<PlayerRig>(), slot.is_none());
        }
    }
}
