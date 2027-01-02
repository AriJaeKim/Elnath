//! Select named local asset roots before Bevy initializes its asset server.
use bevy::{
    animation::RepeatAnimation,
    asset::{AssetPath, io::AssetSourceBuilder},
    mesh::{VertexAttributeValues, skinning::SkinnedMesh},
    platform::collections::HashSet,
    prelude::*,
};
use bevy_vrm1::prelude::*;
use elnath_net::Who;
use std::path::{Path, PathBuf};

const PUBLIC_DIR: &str = "assets/avatars";
/// Stable identity, independent of the file path and the rig's shading model.
/// Only a canonical match against the registry may give a rig this component.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[require(Shipped, SrgbFaceShift)]
pub(crate) struct ShippedId(pub(crate) &'static str);

#[derive(Clone, Copy)]
pub(crate) struct ShippedAvatar {
    pub id: ShippedId,
    pub file: &'static str,
}

pub(crate) const YURA: ShippedAvatar = ShippedAvatar {
    id: ShippedId("yura"),
    file: "yura.vrm",
};
/// Residents, other players and the fallback player use the painted fixture.
const TRAVELER: ShippedAvatar = ShippedAvatar {
    id: ShippedId("traveler"),
    file: "traveler-layered.vrm",
};
pub(crate) const SHIPPED_AVATARS: &[ShippedAvatar] = &[YURA, TRAVELER];

/// The bare rig shares Traveler's painted face but has no registry entry, so it
/// loads as a local avatar without a `ShippedId`.
const BARE_TRAVELER: &str = "traveler.vrm";

/// The face shift map was generated as sRGB, so sampling it as sRGB already
/// yields the linear field. This describes the texture only. It says nothing
/// about whether the rig is shipped or its nodes may be named.
#[derive(Component, Clone, Copy, Debug, Default)]
pub(crate) struct SrgbFaceShift;

/// Rigs without their own clip play this idle loop.
const IDLE: &str = "traveler.vrma";

#[derive(Clone)]
struct Model {
    shipped: Option<ShippedId>,
    /// Set for a rig outside the registry that needs `SrgbFaceShift`.
    srgb_face_shift: bool,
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
            shipped: None,
            srgb_face_shift: false,
            file: path.to_owned(),
            path: AssetPath::from(file).with_source(source),
            clip,
        })
    }

    /// `folder` must already back the `public` asset source.
    fn shipped(folder: &Path, avatar: ShippedAvatar) -> Option<Self> {
        let name = avatar.file;
        // Reports print this path. Keep one separator on every platform.
        let file = PathBuf::from(format!("{}/{name}", folder.to_str()?));
        if !file.is_file() {
            eprintln!("{name} unavailable, using fallback");
            return None;
        }
        Some(Self {
            shipped: Some(avatar.id),
            // `ShippedId` brings the marker with it.
            srgb_face_shift: false,
            file,
            path: AssetPath::from(name).with_source("public"),
            clip: Some(AssetPath::from(IDLE).with_source("public")),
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

pub(crate) fn register_from(
    app: &mut App,
    public: &Path,
    custom: Option<&Path>,
    overlay: Option<&Path>,
) {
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
    let shipped: Vec<_> = SHIPPED_AVATARS
        .iter()
        .filter_map(|&avatar| Model::shipped(public, avatar))
        .collect();
    let lookup = |id| {
        shipped
            .iter()
            .find(|model| model.shipped == Some(id))
            .cloned()
    };
    let aster = lookup(TRAVELER.id);
    let requested = custom.and_then(|path| {
        // Preserve the requested spelling for QA, but resolve identity by file.
        let canonical = path.canonicalize().ok();
        if let Some(canonical) = &canonical
            && let Some(model) = shipped.iter().find(|model| {
                model
                    .file
                    .canonicalize()
                    .is_ok_and(|file| file == *canonical)
            })
        {
            return Some(Model {
                file: path.to_owned(),
                ..model.clone()
            });
        }
        let mut model = Model::register(app, "local", path)?;
        model.srgb_face_shift =
            canonical.is_some() && canonical == public.join(BARE_TRAVELER).canonicalize().ok();
        Some(model)
    });
    let mut player = requested
        .or_else(|| lookup(YURA.id))
        .or_else(|| aster.clone());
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
#[derive(Component, Default)]
pub(crate) struct Shipped;

/// Immutable presentation seed shared by the chest and the face's initial RNG.
/// Zero is reserved for preview rigs without an actor.
#[derive(Component, Clone, Copy, Default)]
pub(crate) struct Timing(u32);

impl Timing {
    fn for_actor(actor: EntityRef, owner: Option<u16>) -> Self {
        // Player slots are the simulation's ActorId. Resident slots are a
        // separate namespace, unrelated to the home/style passed to dress.
        let player = |slot: u16| 2 * u32::from(slot) + 1;
        let resident = |slot: u32| 2 * slot + 2;
        let key = match actor.get::<Who>() {
            Some(Who::Actor(slot)) => player(*slot),
            Some(Who::Resident(slot)) => resident(u32::from(*slot)),
            _ if actor.contains::<crate::Player>() => player(owner.unwrap_or(0)),
            _ => match actor.get::<crate::Resident>() {
                Some(r) => resident(r.slot as u32),
                None => return Self::default(),
            },
        };
        Self(key.wrapping_mul(0x9e37_79b9))
    }

    pub(crate) fn phase_rad(self) -> f32 {
        self.0 as f32 * (std::f32::consts::TAU / (u32::MAX as f32))
    }
}

impl Wardrobe {
    /// Only Aster has the close-up portrait check in the smoke run.
    pub fn player_is_aster(&self) -> bool {
        self.player
            .as_ref()
            .is_some_and(|m| m.shipped == Some(TRAVELER.id))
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
        // The actor itself may still be queued by setup or sync_avatars.
        commands.entity(root).queue(move |mut rig: EntityWorldMut| {
            let world = rig.world();
            let owner = world
                .get_resource::<crate::online::Snapshot>()
                .map(|s| s.owner.slot);
            let timing = Timing::for_actor(world.entity(actor), owner);
            rig.insert((
                timing,
                crate::expression::Performance::seeded(timing.0),
                crate::expression::override_slots(),
            ));
        });
        if slot.is_none() {
            commands.entity(root).insert(PlayerRig);
        }
        if let Some(id) = model.shipped {
            commands.entity(root).insert(id);
        }
        if model.srgb_face_shift {
            commands.entity(root).insert(SrgbFaceShift);
        }
        if model.shipped != Some(TRAVELER.id) {
            // The importer supplies this rig's expression settings and morph binds.
            commands.entity(root).insert(crate::silk::CustomAvatar);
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
        if self.shipped == Some(TRAVELER.id) {
            // The painted fixture has no glTF morphs. Supply the empty bind
            // table so VRM resolves its weights for the Silk shader.
            root.insert((
                crate::silk::Aster,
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

#[cfg(test)]
#[derive(Resource, Default)]
struct WeightChecks(usize);

fn normalize_skins(
    parts: Query<(Entity, &Mesh3d), ChangedSkin>,
    parents: Query<&ChildOf>,
    avatars: Query<(), With<VrmHandle>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut checked: Local<HashSet<AssetId<Mesh>>>,
    #[cfg(test)] mut checks: Option<ResMut<WeightChecks>>,
) {
    // Each imported primitive owns one weight buffer, independent of the
    // skeleton instance. Reuse storage, but recheck edits under the same ID.
    checked.clear();
    for (part, handle) in &parts {
        if parents.iter_ancestors(part).any(|e| avatars.contains(e))
            && checked.insert(handle.0.id())
            && let Some(mesh) = meshes.get(&handle.0)
            && let Ok(VertexAttributeValues::Float32x4(rows)) =
                mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
            && rows.iter().any(|row| {
                #[cfg(test)]
                if let Some(checks) = &mut checks {
                    checks.0 += 1;
                }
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
    fn shared_rigs_check_each_primitive_once_and_repair_later_corruption() {
        let mut app = App::new();
        app.add_plugins(bevy::app::TaskPoolPlugin::default())
            .init_resource::<Assets<Mesh>>()
            .init_resource::<WeightChecks>()
            .add_message::<AssetEvent<Mesh>>()
            .add_systems(
                Update,
                (
                    bevy::mesh::mark_3d_meshes_as_changed_if_their_assets_changed,
                    normalize_skins,
                )
                    .chain(),
            );
        let parts = [42_464, 4].map(|count| {
            let mesh = Mesh::new(bevy::mesh::PrimitiveTopology::TriangleList, default())
                .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[0.25_f32; 4]; count]);
            app.world_mut().resource_mut::<Assets<Mesh>>().add(mesh)
        });
        for _ in 0..16 {
            let root = app.world_mut().spawn(VrmHandle(default())).id();
            for handle in &parts {
                app.world_mut().spawn((
                    ChildOf(root),
                    Mesh3d(handle.clone()),
                    SkinnedMesh {
                        inverse_bindposes: default(),
                        joints: vec![root],
                    },
                ));
            }
        }
        let before = app.world().resource_ref::<Assets<Mesh>>().last_changed();
        app.update();
        assert_eq!(app.world().resource::<WeightChecks>().0, 42_468);
        assert_eq!(
            app.world().resource_ref::<Assets<Mesh>>().last_changed(),
            before
        );

        // Report an edit under the same asset ID to all 16 users.
        let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
        meshes.get_mut(&parts[1]).unwrap().insert_attribute(
            Mesh::ATTRIBUTE_JOINT_WEIGHT,
            vec![
                [f32::NAN, -1., f32::INFINITY, 0.],
                [0.; 4],
                [f32::MAX; 4],
                [0., 2., -1., 2.],
            ],
        );
        app.world_mut()
            .write_message(AssetEvent::Modified { id: parts[1].id() });
        app.update();
        assert_eq!(app.world().resource::<WeightChecks>().0, 42_469);
        let meshes = app.world().resource::<Assets<Mesh>>();
        let Some(VertexAttributeValues::Float32x4(rows)) = meshes
            .get(&parts[1])
            .unwrap()
            .attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT)
        else {
            panic!("missing joint weights")
        };
        assert_eq!(rows[..3], [[1., 0., 0., 0.]; 3]);
        assert_eq!(rows[3], [0., 0.5, 0., 0.5]);
    }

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
const SHIPPED: &str = "../../assets/avatars";

#[cfg(test)]
pub(crate) fn register_test_aster(app: &mut App) {
    let public = Path::new(SHIPPED);
    register_from(app, public, Some(&public.join(TRAVELER.file)), None);
    app.add_plugins((bevy::app::TaskPoolPlugin::default(), AssetPlugin::default()))
        .init_asset::<Gltf>()
        .init_asset::<VrmaAsset>();
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    #[test]
    fn local_and_replicated_slots_agree_and_previews_have_a_fixed_fallback() {
        let mut world = World::new();
        let actor = world.spawn_empty().id();
        let seed = |world: &World| Timing::for_actor(world.entity(actor), None).0;
        assert_eq!(seed(&world), 0);
        world.entity_mut(actor).insert(crate::Player);
        let solo = seed(&world);
        assert_ne!(solo, 0);
        let owner = 7;
        let online = Timing::for_actor(world.entity(actor), Some(owner)).0;
        assert_ne!(online, solo);
        world
            .entity_mut(actor)
            .remove::<crate::Player>()
            .insert(Who::Actor(owner));
        assert_eq!(seed(&world), online);
        world.entity_mut(actor).insert(Who::Actor(0));
        assert_eq!(seed(&world), solo);
        world.entity_mut(actor).insert(Who::Resident(owner));
        let resident = seed(&world);
        assert_ne!(resident, online);
        world
            .entity_mut(actor)
            .remove::<Who>()
            .insert(crate::Resident { slot: owner.into() });
        assert_eq!(seed(&world), resident);
    }

    #[test]
    fn breathing_and_blinks_survive_entity_shifts_rig_reload_and_reconnect() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        register_from(&mut app, Path::new(SHIPPED), None, None);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Gltf>()
            .init_asset::<Mesh>()
            .init_asset::<VrmaAsset>();
        crate::secondary::register_breathing(&mut app);
        crate::expression::register(&mut app);
        let world = app.world_mut();
        let chest = world
            .spawn((
                RestTransform(Transform::IDENTITY),
                RestGlobalTransform::default(),
                Transform::IDENTITY,
            ))
            .id();
        let mut trace =
            |existing: Option<Entity>, who: Who, style: Option<usize>, padding: usize| {
                let primitives =
                    crate::fallback::Avatars::new(&mut Assets::default(), &mut Assets::default());
                let actor = world
                    .run_system_once(move |mut commands: Commands, room: DressingRoom| {
                        for _ in 0..padding {
                            commands.spawn_empty();
                        }
                        let actor = existing.unwrap_or_else(|| commands.spawn(who).id());
                        room.dress(&mut commands, actor, actor, style, &primitives);
                        actor
                    })
                    .unwrap();
                let rig = world
                    .query_filtered::<Entity, With<VrmHandle>>()
                    .single(world)
                    .unwrap();
                world.entity_mut(rig).insert(ChestBoneEntity(chest));
                world.insert_resource(Time::<()>::default());
                let mut breaths = Vec::new();
                let mut blinks = Vec::new();
                for _ in 0..720 {
                    world
                        .resource_mut::<Time>()
                        .advance_by(std::time::Duration::from_secs_f64(1. / 60.));
                    world.run_schedule(Update);
                    world.run_schedule(PostUpdate);
                    let chest = world.get::<Transform>(chest).unwrap();
                    assert_eq!(chest.scale, Vec3::ONE);
                    breaths.push(chest.rotation.to_array().map(f32::to_bits));
                    let weights = &world.get::<ExpressionOverrides>(rig).unwrap().0;
                    blinks.push(weights.get("blink").copied().unwrap_or_default().to_bits());
                }
                world.despawn(rig);
                if existing.is_some() {
                    world.despawn(actor);
                }
                (actor, rig.index(), breaths, blinks)
            };
        let who = Who::Actor(7);
        let (actor, first, breaths, blinks) = trace(None, who, Some(0), 0);
        assert!(breaths.windows(2).any(|w| w[0] != w[1]));
        assert!(blinks.contains(&1_f32.to_bits()));
        for (existing, padding) in [(Some(actor), 3), (None, 9)] {
            let (_, next, reloaded, replayed) = trace(existing, who, Some(2), padding);
            assert_ne!(first, next);
            assert_eq!(breaths, reloaded);
            assert_eq!(blinks, replayed);
        }
        let (_, _, other_breaths, other_blinks) = trace(None, Who::Actor(8), Some(0), 0);
        assert_ne!(breaths, other_breaths);
        assert_ne!(blinks, other_blinks);
        // Custom rigs release idle overrides to let authored tracks play.
        let custom = trace(None, who, None, 1).3;
        assert_eq!(custom, trace(None, who, None, 4).3);
        for (aster, custom) in blinks.into_iter().zip(custom) {
            assert_eq!(
                custom,
                if f32::from_bits(aster) < 0.001 {
                    0
                } else {
                    aster
                }
            );
        }
    }

    fn wardrobe(public: &Path, custom: Option<&Path>) -> Wardrobe {
        let mut app = App::new();
        register_from(&mut app, public, custom, None);
        app.world_mut().remove_resource().unwrap()
    }

    fn player(wardrobe: &Wardrobe) -> (Option<ShippedId>, String, String) {
        let model = wardrobe.player.as_ref().unwrap();
        (
            model.shipped,
            model.path.to_string(),
            model.clip.as_ref().unwrap().to_string(),
        )
    }

    #[test]
    fn registry_paths_resolve_to_unique_shipped_ids_only_in_the_public_folder() {
        let public = Path::new(SHIPPED);
        let mut ids = std::collections::HashSet::new();
        for avatar in SHIPPED_AVATARS {
            assert!(ids.insert(avatar.id));
            let path = public.join(avatar.file);
            let selected = wardrobe(public, Some(&path));
            assert_eq!(player(&selected).0, Some(avatar.id));
            assert_eq!(selected.player_path(), Some(path.as_path()));
        }
        let dir = std::env::temp_dir().join(format!("elnath-local-avatar-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let local = dir.join(YURA.file);
        std::fs::write(&local, []).unwrap();
        let selected = wardrobe(public, Some(&local));
        std::fs::remove_file(&local).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(player(&selected).0, None);
    }

    #[test]
    fn yura_is_the_default_player_and_aster_still_dresses_everyone_else() {
        let public = Path::new(SHIPPED);
        let default = wardrobe(public, None);
        let yura = (
            Some(YURA.id),
            "public://yura.vrm".into(),
            "public://traveler.vrma".into(),
        );
        assert_eq!(player(&default), yura);
        assert_eq!(default.player_path(), Some(&*public.join(YURA.file)));
        assert!(!default.player_is_aster());
        assert_eq!(default.aster.as_ref().unwrap().shipped, Some(TRAVELER.id));
        // A missing override never hides the default.
        let absent = wardrobe(public, Some(Path::new("absent.vrm")));
        assert_eq!(player(&absent), yura);
        assert_eq!(absent.player_path(), default.player_path());
    }

    #[test]
    fn an_explicit_path_overrides_yura() {
        let public = Path::new(SHIPPED);
        // Spell the shipped path another way. It is still the shipped file.
        let layered = Path::new("../elnath_client/../../assets/avatars").join(TRAVELER.file);
        let aster = wardrobe(public, Some(&layered));
        assert!(aster.player_is_aster());
        assert_eq!(aster.player_path(), Some(&*layered));
        let plain = public.join("traveler.vrm");
        let local = wardrobe(public, Some(&plain));
        assert_eq!(
            player(&local),
            (
                None,
                "local://traveler.vrm".into(),
                "local://traveler.vrma".into()
            )
        );
        assert_eq!(local.player_path(), Some(&*plain));
    }

    #[test]
    fn only_the_public_bare_traveler_is_marked_outside_the_registry() {
        let public = Path::new(SHIPPED);
        let marked = |custom: &Path| {
            let model = wardrobe(public, Some(custom)).player.unwrap();
            assert_eq!(model.shipped, None);
            model.srgb_face_shift
        };
        assert!(marked(&public.join(BARE_TRAVELER)));
        let respelled = Path::new("../elnath_client/../../assets/avatars").join(BARE_TRAVELER);
        assert!(marked(&respelled));
        // A file with the same name elsewhere is an external avatar.
        let dir = std::env::temp_dir().join(format!("elnath-bare-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join(BARE_TRAVELER);
        std::fs::write(&copy, []).unwrap();
        let copied = marked(&copy);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!copied);
    }

    #[test]
    fn missing_shipped_rigs_fall_back_to_aster_then_primitives() {
        let dir = std::env::temp_dir().join(format!("elnath-wardrobe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = wardrobe(&dir, None);
        std::fs::write(dir.join(TRAVELER.file), []).unwrap();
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
            (Some(TRAVELER.file), None, true, true),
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
            let expected = if aster { TRAVELER.id } else { YURA.id };
            assert_eq!(rig.get::<ShippedId>().copied(), shipped.then_some(expected));
            // The bare rig keeps its face encoding without becoming shipped.
            assert!(rig.contains::<SrgbFaceShift>());
            assert_eq!(rig.contains::<PlayerRig>(), slot.is_none());
        }
    }
}
