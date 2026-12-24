//! Select named local asset roots before Bevy initializes its asset server.
use bevy::{
    animation::RepeatAnimation,
    asset::{AssetPath, io::AssetSourceBuilder},
    mesh::{VertexAttributeValues, skinning::SkinnedMesh},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use std::path::{Path, PathBuf};

#[derive(Clone)]
struct Model {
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
            file: path.to_owned(),
            path: AssetPath::from(file).with_source(source),
            clip,
        })
    }
}

#[derive(Resource, Default)]
pub struct Wardrobe {
    public: Option<Model>,
    traveler: Option<Model>,
    overlay: Option<Model>,
}

pub fn register(app: &mut App, custom: Option<&Path>, overlay: Option<&Path>) {
    // The importer can split a primitive for first-person visibility. Normalize
    // the final mesh before either the CPU contact sites or the GPU see it.
    app.add_systems(
        PostUpdate,
        normalize_skins.before(TransformSystems::Propagate),
    );
    let public = Model::register(
        app,
        "public",
        Path::new("assets/avatars/traveler-layered.vrm"),
    )
    .map(|mut model| {
        model.clip = Some(AssetPath::from("traveler.vrma").with_source("public"));
        model
    });
    let mut traveler = custom.and_then(|path| Model::register(app, "local", path));
    if let Some(local) = &mut traveler
        && local.clip.is_none()
    {
        local.clip = public.as_ref().and_then(|m| m.clip.clone());
    }
    let mut overlay = overlay.and_then(|p| Model::register(app, "overlay", p));
    if let Some(layer) = &mut overlay {
        layer.clip = traveler
            .as_ref()
            .or(public.as_ref())
            .and_then(|m| m.clip.clone());
    }
    app.insert_resource(Wardrobe {
        public,
        traveler,
        overlay,
    });
}

#[derive(Component)]
pub struct Waiting;

impl Wardrobe {
    pub fn uses_bundled_player(&self) -> bool {
        self.traveler.is_none() && self.public.is_some()
    }

    pub fn player_path(&self) -> Option<&Path> {
        self.traveler
            .as_ref()
            .or(self.public.as_ref())
            .map(|model| model.file.as_path())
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
            self.wardrobe
                .traveler
                .as_ref()
                .or(self.wardrobe.public.as_ref())
        } else {
            self.wardrobe.public.as_ref()
        };
        let (Some(model), Some(assets)) = (model, self.assets.as_deref()) else {
            fallback.dress(commands, actor, slot);
            return;
        };
        let bundled = slot.is_some() || self.wardrobe.traveler.is_none();
        let root = model.spawn(commands, actor, target, assets, bundled);
        if slot.is_none() {
            commands.entity(root).insert(PlayerRig);
        }
        if !bundled {
            // The importer supplies the custom rig's expression settings and morph binds.
            commands.entity(root).insert((
                crate::silk::CustomAvatar,
                crate::expression::Performance::new(root),
                ExpressionOverrides::default(),
            ));
        }
        if slot.is_none()
            && let Some(layer) = &self.wardrobe.overlay
        {
            layer.spawn(commands, actor, target, assets, false);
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
        bundled: bool,
    ) -> Entity {
        let mut root = commands.spawn((
            ChildOf(actor),
            VrmHandle(assets.load(self.path.clone())),
            LookAt::Target(target),
            Waiting,
            crate::secondary::Response::default(),
        ));
        root.observe(crate::secondary::bind::inspect);
        if bundled {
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

/// Rounding leaves a normalized row this close to a sum of one. Dividing it again
/// may never settle, and each try would send the whole mesh to the GPU.
const WEIGHT_SUM_SLACK: f32 = 4. * f32::EPSILON;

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
    } else if (sum - 1.).abs() > WEIGHT_SUM_SLACK {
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
