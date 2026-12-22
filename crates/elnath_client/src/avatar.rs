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
