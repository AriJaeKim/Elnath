//! Practice strikes and region hits shake the camera in solo and connected play. Presentation
//! only: `follow` places the camera again every frame, so nothing builds up, and
//! the simulation never sees it.
//!
//! `follow` and every other system that places the camera, or aims something at
//! it, runs in `Update`. The shake comes after all of them, in `PostUpdate`, so
//! whatever runs after `follow` works from the steady camera. Until `follow` runs,
//! the camera still holds the last drawn turn, so a system that reads its transform
//! must be ordered after `follow`. The shake comes before transform propagation, so
//! the frame that is drawn is the turned one.
use crate::{Chase, customizer::Studio, framing::PhotoCameraRig, smoke::Capture, sound::Cue};
use bevy::prelude::*;
use elnath_sim::camera_shake::CameraShake;

/// Trauma each contact adds. Other cues add none.
fn trauma(cue: Cue) -> f32 {
    match cue {
        Cue::LightStrike => 0.35,
        Cue::HeavyStrike => 0.6,
        Cue::Guard => 0.25,
        _ => 0.,
    }
}

pub(crate) fn register(app: &mut App) {
    app.add_message::<Cue>()
        .add_systems(PostUpdate, shake.before(TransformSystems::Propagate));
}

fn shake(
    time: Res<Time>,
    mut cues: MessageReader<Cue>,
    mut state: Local<CameraShake>,
    photo: Option<Res<PhotoCameraRig>>,
    studio: Option<Res<Studio>>,
    capture: Option<Res<Capture>>,
    mut camera: Single<&mut Transform, With<Chase>>,
) {
    let still = photo.is_some_and(|rig| rig.active || rig.reduce_motion)
        || studio.is_some_and(|studio| studio.open)
        || capture.is_some();
    if still {
        cues.clear();
        *state = CameraShake::default();
        return;
    }
    state.advance(time.delta_secs());
    for cue in cues.read() {
        state.add_trauma(trauma(*cue));
    }
    // A camera at rest is not touched, so it does not count as changed.
    if state.trauma() > 0. {
        let [yaw, pitch, roll] = state.turn();
        camera.rotation *= Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elnath_sim::camera_shake::MAX_TURN_RAD;
    use std::time::Duration;

    const REST: Transform = Transform::from_xyz(1., 2., 3.);

    /// Stands in for `follow`.
    fn place(mut camera: Single<&mut Transform, With<Chase>>) {
        **camera = REST;
    }

    fn stage() -> App {
        let mut app = App::new();
        // `follow` places the camera from scratch every frame.
        app.add_plugins(TransformPlugin)
            .init_resource::<Time>()
            .add_systems(Update, place);
        register(&mut app);
        app.world_mut().spawn((
            Chase {
                yaw: 0.,
                distance: 7.,
            },
            REST,
        ));
        app
    }

    fn frame(app: &mut App) -> Transform {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(16));
        app.update();
        let world = app.world_mut();
        *world
            .query_filtered::<&Transform, With<Chase>>()
            .single(world)
            .unwrap()
    }

    #[test]
    fn a_contact_turns_the_camera_within_limits_and_it_settles_exactly() {
        for cue in [Cue::LightStrike, Cue::HeavyStrike, Cue::Guard] {
            let mut app = stage();
            assert_eq!(frame(&mut app), REST);
            app.world_mut().write_message(cue);
            let mut moved = 0;
            for _ in 0..60 {
                let camera = frame(&mut app);
                assert_eq!(
                    (camera.translation, camera.scale),
                    (REST.translation, Vec3::ONE)
                );
                let turn = camera.rotation.angle_between(REST.rotation);
                assert!(turn < MAX_TURN_RAD.iter().sum::<f32>(), "{turn}");
                moved += u32::from(camera != REST);
            }
            assert!(moved > 5, "{cue:?} moved {moved} frames");
            assert_eq!(frame(&mut app), REST);
        }
    }

    #[test]
    fn every_update_system_sees_the_steady_camera_and_the_drawn_one_is_turned() {
        #[derive(Resource, Default)]
        struct Seen(Vec<Transform>);
        let mut app = stage();
        // Ordered as the real readers are: after the placement, and with nothing
        // said about the shake.
        app.init_resource::<Seen>().add_systems(
            Update,
            (|camera: Single<&Transform, With<Chase>>, mut seen: ResMut<Seen>| {
                seen.0.push(**camera);
            })
            .after(place),
        );
        frame(&mut app);
        app.world_mut().write_message(Cue::HeavyStrike);
        let mut turned = 0;
        for _ in 0..10 {
            app.world_mut().resource_mut::<Seen>().0.clear();
            let camera = frame(&mut app);
            let world = app.world_mut();
            assert_eq!(world.resource::<Seen>().0, [REST]);
            let drawn = *world
                .query_filtered::<&GlobalTransform, With<Chase>>()
                .single(world)
                .unwrap();
            // Propagated in the same frame, not one late.
            assert_eq!(drawn, GlobalTransform::from(camera));
            turned += u32::from(camera != REST);
        }
        assert!(turned > 5, "{turned}");
    }

    #[test]
    fn photo_reduced_motion_studio_and_captures_hold_still() {
        for case in 0..4 {
            let mut app = stage();
            match case {
                0 | 1 => {
                    app.init_resource::<PhotoCameraRig>();
                    let mut rig = app.world_mut().resource_mut::<PhotoCameraRig>();
                    rig.active = case == 0;
                    rig.reduce_motion = case == 1;
                }
                2 => {
                    app.init_resource::<Studio>();
                    app.world_mut().resource_mut::<Studio>().open = true;
                }
                _ => {
                    app.insert_resource(Capture::marker());
                }
            }
            app.world_mut().write_message(Cue::HeavyStrike);
            for _ in 0..5 {
                assert_eq!(frame(&mut app), REST, "case {case}");
            }
            // A contact from before is not saved up for later.
            app.world_mut().remove_resource::<PhotoCameraRig>();
            app.world_mut().remove_resource::<Studio>();
            app.world_mut().remove_resource::<Capture>();
            assert_eq!(frame(&mut app), REST, "case {case}");
        }
    }

    #[test]
    fn reduced_motion_cancels_active_recoil_and_accepts_the_next_contact() {
        let mut control = stage();
        control.world_mut().write_message(Cue::LightStrike);
        let light = frame(&mut control);
        assert_ne!(light.rotation, REST.rotation);

        let contacts = [Cue::LightStrike, Cue::HeavyStrike, Cue::Guard, Cue::Guard];
        for target in 0..contacts.len() {
            for copies in [0, 2] {
                for hold in [1, 5] {
                    let case = (target, copies, hold);
                    let mut app = stage();
                    app.init_resource::<PhotoCameraRig>();
                    app.world_mut().write_message(Cue::HeavyStrike);
                    assert_ne!(frame(&mut app).rotation, REST.rotation, "prime {case:?}");

                    let mut rig = app.world_mut().resource_mut::<PhotoCameraRig>();
                    rig.reduce_motion = true;
                    for tick in 1..=hold {
                        // Keep the altered batch in message history across release.
                        if tick == hold {
                            for (index, cue) in contacts.into_iter().enumerate() {
                                let count = if index == target { copies } else { 1 };
                                for _ in 0..count {
                                    app.world_mut().write_message(cue);
                                }
                            }
                        }
                        assert_eq!(frame(&mut app), REST, "held {tick} {case:?}");
                    }

                    let mut rig = app.world_mut().resource_mut::<PhotoCameraRig>();
                    rig.reduce_motion = false;
                    assert_eq!(frame(&mut app), REST, "release {case:?}");
                    app.world_mut().write_message(Cue::LightStrike);
                    assert_eq!(frame(&mut app), light, "fresh contact {case:?}");
                }
            }
        }
    }

    #[test]
    fn other_cues_do_not_shake() {
        assert_eq!(trauma(Cue::Step), 0.);
    }
}
