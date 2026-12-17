//! Select named local asset roots before Bevy initializes its asset server.
use bevy::{
    animation::RepeatAnimation,
    asset::{AssetPath, io::AssetSourceBuilder},
    prelude::*,
};
use bevy_vrm1::prelude::*;
use std::path::{Path, PathBuf};

#[derive(Clone)]
struct Model {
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
            path: AssetPath::from(file).with_source(source),
            clip,
        })
    }
}

#[derive(Resource, Default)]
pub struct Wardrobe {
    public: Option<Model>,
    traveler: Option<Model>,
}

pub fn register(app: &mut App, custom: Option<&Path>) {
    let public = Model::register(app, "public", Path::new("assets/avatars/traveler.vrm"));
    let mut traveler = custom.and_then(|path| Model::register(app, "local", path));
    if let Some(local) = &mut traveler {
        if local.clip.is_none() {
            local.clip = public.as_ref().and_then(|m| m.clip.clone());
        }
    }
    app.insert_resource(Wardrobe { public, traveler });
}

#[derive(Component)]
pub struct Waiting;

impl Wardrobe {
    pub fn dress(
        &self,
        commands: &mut Commands,
        actor: Entity,
        target: Entity,
        slot: Option<usize>,
        assets: Option<&AssetServer>,
        fallback: &crate::fallback::Avatars,
    ) {
        let model = if slot.is_none() {
            self.traveler.as_ref().or(self.public.as_ref())
        } else {
            self.public.as_ref()
        };
        let (Some(model), Some(assets)) = (model, assets) else {
            fallback.dress(commands, actor, slot);
            return;
        };
        let mut root = commands.spawn((
            ChildOf(actor),
            VrmHandle(assets.load(model.path.clone())),
            LookAt::Target(target),
            Waiting,
        ));
        if let Some(clip) = &model.clip {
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
    }
}

// Only recolor the public fixture on generated residents. The player's private
// materials and the cached source assets are never mutated.
pub fn resident_colors(
    parents: Query<&ChildOf>,
    residents: Query<&crate::Resident>,
    journal: Res<crate::RegionJournal>,
    mut parts: Query<
        (
            Entity,
            &bevy::gltf::GltfMaterialName,
            &mut MeshMaterial3d<MToonMaterial>,
        ),
        Added<bevy::gltf::GltfMaterialName>,
    >,
    mut materials: ResMut<Assets<MToonMaterial>>,
) {
    for (entity, name, mut handle) in &mut parts {
        let Some(resident) = parents
            .iter_ancestors(entity)
            .find_map(|e| residents.get(e).ok())
        else {
            continue;
        };
        let palette = match name.0.as_str() {
            "teal" => [0xb33f58u32, 0x405cba, 0x9d4ca0, 0x487548],
            "hair" => [0x542846, 0x903639, 0x303558, 0x8b542d],
            "lilac" => [0x904967, 0xd16848, 0x646996, 0xdd9452],
            _ => continue,
        };
        let Some(mut material) = materials.get(&handle.0).cloned() else {
            continue;
        };
        let [_, r, g, b] = palette
            [usize::from(journal.sim.residents()[resident.slot].profile.home.slot) % 4]
            .to_be_bytes();
        material.base_color = Color::srgb_u8(r, g, b);
        let color = material.base_color.to_linear();
        material.shade.color =
            LinearRgba::rgb(color.red * 0.52, color.green * 0.42, color.blue * 0.65);
        handle.0 = materials.add(material);
    }
}
