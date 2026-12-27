//! The solo camera shakes a little when a practice strike lands. Presentation
//! only: `follow` places the camera again every frame, so nothing builds up, and
//! the simulation never sees it.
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
        .add_systems(Update, shake.after(crate::follow));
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

    fn stage() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_message::<Cue>()
            // `follow` places the camera from scratch every frame.
            .add_systems(
                Update,
                (
                    |mut camera: Single<&mut Transform, With<Chase>>| **camera = REST,
                    shake,
                )
                    .chain(),
            );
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
    fn other_cues_do_not_shake() {
        assert_eq!(trauma(Cue::Step), 0.);
    }
}
