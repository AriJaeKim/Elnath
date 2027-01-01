//! Every Elnath shader: its fixed handle, its label and the files joined to make it.
//!
//! The files are compiled in. Default builds and every capture draw that text.
//! A build with `shader-watch` also reads the files from this folder while a
//! window is open, and replaces a shader under the same handle when one is saved.
use bevy::{asset::uuid_handle, prelude::*};

pub(crate) const MASONRY: Handle<Shader> = uuid_handle!("0b0c61d4-6a0c-4b43-9d6c-2f6a4f1f7c31");
pub(crate) const SILK: Handle<Shader> = uuid_handle!("c163f53e-e73f-4e2a-b689-dc4d15419253");
pub(crate) const FORWARD: Handle<Shader> = uuid_handle!("e42ce018-d111-4fb7-8358-6b35bb31997f");
pub(crate) const MASK: Handle<Shader> = uuid_handle!("613bb3ac-4003-43a5-88ea-70ac0c279e66");
/// Draws depth and normals for any extension of [`StandardMaterial`].
pub(crate) const FADE_PREPASS: Handle<Shader> =
    uuid_handle!("5d0c3f0e-3a51-4c0b-9b0e-6f3d2c8a7e14");
pub(crate) const PANE: Handle<Shader> = uuid_handle!("c8b7f7a2-51f4-4b7c-8d55-0e6b1a9d4f23");
pub(crate) const ROOM: Handle<Shader> = uuid_handle!("5e371a20-6df2-4fa7-820e-d780da288ba9");
pub(crate) const IMPOSTOR: Handle<Shader> = uuid_handle!("9a51d1b0-3f0e-4c58-9d0b-6a0c5be0d6f4");
pub(crate) const CONE: Handle<Shader> = uuid_handle!("6e2e2d48-7b5d-4a93-9b8f-2e57c04d81c2");
pub(crate) const WATER: Handle<Shader> = uuid_handle!("4f2c9a6e-8b14-4d3b-9c52-1a7e6f0d8b31");

/// One file, by its name in this folder.
struct Part {
    #[cfg(any(test, feature = "shader-watch"))]
    file: &'static str,
    text: &'static str,
}

/// One shader, linked from its parts in order.
struct Linked {
    handle: Handle<Shader>,
    label: &'static str,
    parts: &'static [Part],
}

macro_rules! parts {
    ($($file:literal),+) => {
        &[$(Part {
            #[cfg(any(test, feature = "shader-watch"))]
            file: $file,
            text: include_str!($file),
        }),+]
    };
}

static TABLE: [Linked; 10] = [
    Linked {
        handle: MASONRY,
        label: "elnath_masonry.wesl",
        parts: parts![
            "masonry.wesl",
            "gleam.wgsl",
            "mist.wgsl",
            "fade.wgsl",
            "world.wgsl"
        ],
    },
    Linked {
        handle: SILK,
        label: "elnath_silk.wesl",
        parts: parts!["silk.wesl", "mist.wgsl", "lantern.wgsl"],
    },
    Linked {
        handle: FORWARD,
        label: "elnath_world.wesl",
        parts: parts![
            "forward.wesl",
            "lantern.wgsl",
            "gleam.wgsl",
            "mist.wgsl",
            "fade.wgsl",
            "world.wgsl"
        ],
    },
    Linked {
        handle: MASK,
        label: "elnath_mask.wesl",
        parts: parts!["mask.wesl", "fade.wgsl"],
    },
    Linked {
        handle: FADE_PREPASS,
        label: "elnath_fade_prepass.wesl",
        parts: parts!["fade_prepass.wesl", "fade.wgsl"],
    },
    Linked {
        handle: PANE,
        label: "elnath_pane.wesl",
        parts: parts!["pane.wesl", "fade.wgsl"],
    },
    Linked {
        handle: ROOM,
        label: "elnath_room.wesl",
        parts: parts!["room.wesl", "fade.wgsl", "mist.wgsl"],
    },
    Linked {
        handle: IMPOSTOR,
        label: "elnath_impostor.wesl",
        parts: parts!["impostor.wesl", "mist.wgsl", "fade.wgsl", "world.wgsl"],
    },
    Linked {
        handle: CONE,
        label: "elnath_cone.wesl",
        parts: parts!["cone.wesl"],
    },
    Linked {
        handle: WATER,
        label: "elnath_water.wesl",
        parts: parts!["water.wesl", "mist.wgsl"],
    },
];

impl Linked {
    fn build<'a>(&'a self, text: impl Fn(&'a Part) -> &'a str) -> Shader {
        // Bevy 0.20 links its view, light and shadow modules through WESL.
        let source = self.parts.iter().map(text).collect::<Vec<_>>().join("\n");
        Shader::from_wesl(source, self.label)
    }
}

/// The compiled-in shader for one of the handles above.
pub(crate) fn embedded(handle: &Handle<Shader>) -> Shader {
    TABLE
        .iter()
        .find(|linked| linked.handle == *handle)
        .expect("every shader handle has a table row")
        .build(|part| part.text)
}

/// Stores the compiled-in shader under its handle.
pub(crate) fn insert(app: &mut App, handle: &Handle<Shader>) {
    app.world_mut()
        .resource_mut::<Assets<Shader>>()
        .insert(handle.id(), embedded(handle))
        .expect("a fixed handle has no generation to go stale");
}

/// Follows shader edits on disk in a `shader-watch` build. A capture never
/// does, so its pictures match the binary. Call this before `DefaultPlugins`,
/// which closes the list of asset sources.
pub(crate) fn watch(app: &mut App, capture: bool) {
    #[cfg(feature = "shader-watch")]
    if !capture {
        app.add_plugins(disk::Watch(
            concat!(env!("CARGO_MANIFEST_DIR"), "/src").into(),
        ));
    }
    #[cfg(not(feature = "shader-watch"))]
    let _ = (app, capture);
}

/// The newest text of every file that no longer matches the binary.
#[cfg(any(test, feature = "shader-watch"))]
#[derive(Resource, Default)]
struct Edits(std::collections::HashMap<&'static str, String>);

/// Labels of the shaders one batch of edits touched.
#[cfg(any(test, feature = "shader-watch"))]
#[derive(Debug, Default, PartialEq)]
struct Outcome {
    replaced: Vec<&'static str>,
    /// Did not parse. The last good shader is still in place.
    kept: Vec<&'static str>,
}

#[cfg(any(test, feature = "shader-watch"))]
impl Edits {
    fn text<'a>(&'a self, part: &'a Part) -> &'a str {
        self.0.get(part.file).map_or(part.text, String::as_str)
    }

    /// Takes the saved text of some files and replaces the shaders that use them.
    fn apply(&mut self, saved: &[(&'static str, &str)], shaders: &mut Assets<Shader>) -> Outcome {
        let mut changed = Vec::new();
        for part in TABLE.iter().flat_map(|linked| linked.parts) {
            for (_, text) in saved.iter().filter(|(file, _)| *file == part.file) {
                if self.text(part) != *text {
                    // A rejected text stays here too, so a fix in another file links
                    // against what is on disk.
                    self.0.insert(part.file, (*text).to_owned());
                    changed.push(part.file);
                }
            }
        }
        let mut outcome = Outcome::default();
        for linked in &TABLE {
            if !linked.parts.iter().any(|part| changed.contains(&part.file)) {
                continue;
            }
            let shader = linked.build(|part| self.text(part));
            // Bevy returns no imports for WESL that does not parse, and every
            // shader in the table has some.
            if shader.imports.is_empty() {
                outcome.kept.push(linked.label);
                continue;
            }
            // The same handle makes Bevy requeue every pipeline that uses it.
            shaders
                .insert(linked.handle.id(), shader)
                .expect("a fixed handle has no generation to go stale");
            outcome.replaced.push(linked.label);
        }
        outcome
    }
}

#[cfg(feature = "shader-watch")]
mod disk {
    use super::{Edits, TABLE};
    use bevy::{
        asset::{
            AssetLoader, AssetPath, LoadContext,
            io::{AssetSourceBuilder, Reader},
        },
        prelude::*,
    };
    use std::{collections::BTreeMap, path::Path};

    const SOURCE: &str = "elnath_shaders";

    /// The text of one shader file. Bevy's own loader would compile each file as
    /// a whole shader, and most of them are fragments.
    #[derive(Asset, TypePath)]
    pub(super) struct ShaderPart(String);

    #[derive(Default, TypePath)]
    struct ShaderPartLoader;

    impl AssetLoader for ShaderPartLoader {
        type Asset = ShaderPart;
        type Settings = ();
        type Error = std::io::Error;

        // No `extensions`: Bevy's shader loader keeps `.wgsl` and `.wesl`, and
        // these files are found by asset type.
        async fn load(
            &self,
            reader: &mut dyn Reader,
            (): &(),
            _: &mut LoadContext<'_>,
        ) -> Result<ShaderPart, std::io::Error> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            String::from_utf8(bytes)
                .map(ShaderPart)
                .map_err(std::io::Error::other)
        }
    }

    /// Keeps every file loaded, because Bevy reloads only assets in use.
    #[derive(Resource)]
    pub(super) struct Files(pub(super) BTreeMap<&'static str, Handle<ShaderPart>>);

    /// Watches the shader folder at this path.
    pub(super) struct Watch(pub(super) String);

    impl Plugin for Watch {
        fn build(&self, app: &mut App) {
            app.register_asset_source(SOURCE, AssetSourceBuilder::platform_default(&self.0, None));
        }

        // The asset server exists once every plugin is built.
        fn finish(&self, app: &mut App) {
            app.init_asset::<ShaderPart>()
                .init_asset_loader::<ShaderPartLoader>();
            let server = app.world().resource::<AssetServer>();
            let files = TABLE
                .iter()
                .flat_map(|linked| linked.parts)
                .map(|part| {
                    let path = AssetPath::from_path(Path::new(part.file)).with_source(SOURCE);
                    (part.file, server.load(path))
                })
                .collect();
            info!("Watching shaders in {}", self.0);
            app.insert_resource(Files(files))
                .init_resource::<Edits>()
                .add_systems(Update, reload);
        }
    }

    fn reload(
        mut events: MessageReader<AssetEvent<ShaderPart>>,
        files: Res<Files>,
        parts: Res<Assets<ShaderPart>>,
        mut edits: ResMut<Edits>,
        mut shaders: ResMut<Assets<Shader>>,
    ) {
        let saved: Vec<_> = events
            .read()
            .filter_map(|event| {
                let (AssetEvent::Added { id } | AssetEvent::Modified { id }) = event else {
                    return None;
                };
                let (file, _) = files.0.iter().find(|(_, handle)| handle.id() == *id)?;
                Some((*file, parts.get(*id)?.0.as_str()))
            })
            .collect();
        if saved.is_empty() {
            return;
        }
        let outcome = edits.apply(&saved, &mut shaders);
        if !outcome.replaced.is_empty() {
            info!("Reloaded {}", outcome.replaced.join(", "));
        }
        if !outcome.kept.is_empty() {
            warn!(
                "Shader syntax error, still drawing the last good {}",
                outcome.kept.join(", ")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        path::Path,
    };

    const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src");

    fn files() -> BTreeMap<&'static str, &'static str> {
        TABLE
            .iter()
            .flat_map(|linked| linked.parts)
            .map(|part| (part.file, part.text))
            .collect()
    }

    fn dependents(file: &str) -> Vec<&'static str> {
        TABLE
            .iter()
            .filter(|linked| linked.parts.iter().any(|part| part.file == file))
            .map(|linked| linked.label)
            .collect()
    }

    fn stored() -> Assets<Shader> {
        let mut shaders = Assets::default();
        for linked in &TABLE {
            shaders
                .insert(linked.handle.id(), embedded(&linked.handle))
                .unwrap();
        }
        shaders
    }

    /// Label and source of every stored shader, in table order.
    fn sources(shaders: &Assets<Shader>) -> Vec<(String, String)> {
        TABLE
            .iter()
            .map(|linked| {
                let shader = shaders.get(linked.handle.id()).unwrap();
                (shader.path.clone(), shader.source.as_str().to_owned())
            })
            .collect()
    }

    #[test]
    fn table_covers_every_shader_file_once() {
        let on_disk: BTreeSet<String> = fs::read_dir(DIR)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".wesl") || name.ends_with(".wgsl"))
            .collect();
        let in_table: BTreeSet<String> = files().into_keys().map(str::to_owned).collect();
        assert_eq!(in_table, on_disk);
        assert_eq!(on_disk.len(), 15);

        let handles: BTreeSet<_> = TABLE.iter().map(|linked| linked.handle.id()).collect();
        let labels: BTreeSet<_> = TABLE.iter().map(|linked| linked.label).collect();
        assert_eq!((handles.len(), labels.len()), (TABLE.len(), TABLE.len()));
        for linked in &TABLE {
            // Otherwise a reload could not tell a good edit from a broken one.
            assert!(
                !embedded(&linked.handle).imports.is_empty(),
                "{} does not parse",
                linked.label
            );
        }
    }

    #[test]
    fn files_on_disk_join_to_the_embedded_source() {
        for linked in &TABLE {
            let parts: Vec<_> = linked
                .parts
                .iter()
                .map(|part| fs::read_to_string(Path::new(DIR).join(part.file)).unwrap())
                .collect();
            let shader = embedded(&linked.handle);
            assert_eq!(shader.source.as_str(), parts.join("\n"), "{}", linked.label);
            assert_eq!(shader.path, linked.label);
        }
    }

    #[test]
    fn shared_files_map_to_exactly_their_shaders() {
        let expected: [(&str, &[&str]); 5] = [
            (
                "fade.wgsl",
                &[
                    "masonry",
                    "world",
                    "mask",
                    "fade_prepass",
                    "pane",
                    "room",
                    "impostor",
                ],
            ),
            (
                "mist.wgsl",
                &["masonry", "silk", "world", "room", "impostor", "water"],
            ),
            ("world.wgsl", &["masonry", "world", "impostor"]),
            ("gleam.wgsl", &["masonry", "world"]),
            ("lantern.wgsl", &["silk", "world"]),
        ];
        for (file, names) in expected {
            let labels: Vec<_> = names
                .iter()
                .map(|name| format!("elnath_{name}.wesl"))
                .collect();
            assert_eq!(dependents(file), labels, "{file}");
        }
        for file in files().into_keys().filter(|file| file.ends_with(".wesl")) {
            assert_eq!(dependents(file).len(), 1, "{file}");
        }
    }

    #[test]
    fn an_edit_replaces_only_its_dependents_in_place() {
        for (file, text) in files() {
            let mut shaders = stored();
            let before = sources(&shaders);
            let edited = format!("{text}\n// edited\n");
            let mut edits = Edits::default();

            assert_eq!(
                edits.apply(&[(file, text)], &mut shaders),
                Outcome::default(),
                "unchanged {file}"
            );
            let outcome = edits.apply(&[(file, &edited)], &mut shaders);
            assert_eq!(outcome.replaced, dependents(file), "{file}");
            assert!(outcome.kept.is_empty(), "{file}");
            assert_eq!(shaders.len(), TABLE.len(), "{file} added a shader");
            for ((label, old), (new_label, new)) in before.iter().zip(sources(&shaders)) {
                assert_eq!(*label, new_label);
                if dependents(file).contains(&label.as_str()) {
                    assert_eq!(new, old.replace(text, &edited), "{file} in {label}");
                } else {
                    assert_eq!(new, *old, "{file} changed {label}");
                }
            }
            assert_eq!(
                edits.apply(&[(file, &edited)], &mut shaders),
                Outcome::default(),
                "saved twice {file}"
            );
        }
    }

    #[test]
    fn a_syntax_error_keeps_the_last_good_shader_until_it_is_fixed() {
        let mut shaders = stored();
        let mut edits = Edits::default();
        let mist = files()["mist.wgsl"];
        let silk = files()["silk.wesl"];
        let good = format!("{mist}\n// good\n");
        edits.apply(&[("mist.wgsl", &good)], &mut shaders);
        let last_good = sources(&shaders);

        let broken = format!("{mist}\nfn broken( {{\n");
        let outcome = edits.apply(&[("mist.wgsl", &broken)], &mut shaders);
        assert_eq!(outcome.kept, dependents("mist.wgsl"));
        assert!(outcome.replaced.is_empty());
        assert_eq!(sources(&shaders), last_good);

        // A good edit beside the broken file waits for it.
        let silk = format!("{silk}\n// silk edit\n");
        let outcome = edits.apply(&[("silk.wesl", &silk)], &mut shaders);
        assert_eq!(outcome.kept, ["elnath_silk.wesl"]);
        assert_eq!(sources(&shaders), last_good);

        let fixed = format!("{mist}\n// fixed\n");
        let outcome = edits.apply(&[("mist.wgsl", &fixed)], &mut shaders);
        assert_eq!(outcome.replaced, dependents("mist.wgsl"));
        assert!(outcome.kept.is_empty());
        for (label, source) in sources(&shaders) {
            let uses_mist = dependents("mist.wgsl").contains(&label.as_str());
            assert_eq!(source.contains("// fixed"), uses_mist, "{label}");
            assert_eq!(
                source.contains("// silk edit"),
                label == "elnath_silk.wesl",
                "{label}"
            );
        }
    }

    #[test]
    fn default_builds_and_captures_register_no_live_source() {
        for (capture, live) in [(true, false), (false, cfg!(feature = "shader-watch"))] {
            let mut app = App::new();
            watch(&mut app, capture);
            app.add_plugins((MinimalPlugins, AssetPlugin::default()))
                .init_asset::<Shader>();
            app.finish();
            let source = app
                .world()
                .resource::<AssetServer>()
                .get_source("elnath_shaders")
                .is_ok();
            assert_eq!(source, live, "capture: {capture}");
            assert_eq!(app.world().contains_resource::<Edits>(), live);
        }
    }

    #[cfg(feature = "shader-watch")]
    mod disk {
        use super::*;
        use crate::shaders::disk::{Files, Watch};
        use bevy::asset::LoadState;
        use std::{
            path::PathBuf,
            time::{Duration, Instant},
        };

        const PATIENCE: Duration = Duration::from_secs(30);

        /// A scratch copy of the shader folder, removed on drop.
        struct Scratch(PathBuf);

        impl Scratch {
            fn new() -> Self {
                let dir =
                    std::env::temp_dir().join(format!("elnath-shaders-{}", std::process::id()));
                fs::create_dir_all(&dir).unwrap();
                for (file, text) in files() {
                    fs::write(dir.join(file), text).unwrap();
                }
                Self(dir)
            }

            fn app(&self) -> App {
                let mut app = App::new();
                app.add_plugins((
                    Watch(self.0.to_str().unwrap().into()),
                    MinimalPlugins,
                    AssetPlugin::default(),
                ))
                .init_asset::<Shader>();
                for linked in &TABLE {
                    insert(&mut app, &linked.handle);
                }
                app.finish();
                app.cleanup();
                wait(&mut app, "every file to load", |world| {
                    let server = world.resource::<AssetServer>();
                    let files = &world.resource::<Files>().0;
                    assert_eq!(files.len(), 15);
                    files.values().all(|handle| {
                        let state = server.load_state(handle);
                        assert!(!matches!(state, LoadState::Failed(_)), "{state:?}");
                        state.is_loaded()
                    })
                });
                app
            }
        }

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        fn wait(app: &mut App, what: &str, done: impl Fn(&World) -> bool) {
            let start = Instant::now();
            while !done(app.world()) {
                assert!(start.elapsed() < PATIENCE, "gave up waiting for {what}");
                std::thread::sleep(Duration::from_millis(5));
                app.update();
            }
        }

        fn using(world: &World, text: &str) -> Vec<String> {
            sources(world.resource::<Assets<Shader>>())
                .into_iter()
                .filter(|(_, source)| source.contains(text))
                .map(|(label, _)| label)
                .collect()
        }

        #[test]
        fn saved_files_reach_the_stored_shaders() {
            let scratch = Scratch::new();
            let mut app = scratch.app();
            let fade = files()["fade.wgsl"];
            let path = scratch.0.join("fade.wgsl");

            fs::write(&path, format!("{fade}// in place\n")).unwrap();
            wait(&mut app, "a plain save", |world| {
                using(world, "// in place") == dependents("fade.wgsl")
            });

            // Many editors write a new file and rename it over the old one.
            let temp = scratch.0.join("fade.wgsl.tmp");
            fs::write(&temp, format!("{fade}// renamed\n")).unwrap();
            fs::rename(&temp, &path).unwrap();
            wait(&mut app, "a save by rename", |world| {
                using(world, "// renamed") == dependents("fade.wgsl")
            });
        }
    }
}
