//! Camera views for the open customizer. Presentation only: nothing here
//! reaches `Chase`, the controls or the journal, and a capture turns it off.
use crate::customizer::Studio;
use crate::dialogue::Speech;
use crate::hud::{INK, LIME, row};
use crate::{Chase, Valley, avatar::PlayerRig, smoke::Capture};
use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_vrm1::prelude::{HeadBoneEntity, RestGlobalTransform, RestWorldTransform};
use std::f32::consts::{PI, TAU};

const EASE_S: f32 = 0.32;
/// A stalled frame advances the ease by no more than this.
const LONGEST_STEP_S: f32 = 0.05;
/// Head-bone height the views are written for. Other rigs scale from it.
const HEAD_M: f32 = 1.41;
const LOWEST_HEAD_M: f32 = 0.7;
const HIGHEST_HEAD_M: f32 = 2.4;
/// How fast the view follows the traveler round. A turn is 95% done after 0.34 s.
const FOLLOW_PER_S: f32 = 14.;
/// Closer and slower than this, the followed heading lands on the real one.
const FACING_RAD: f32 = 0.001;
const FACING_RAD_PER_S: f32 = 0.01;
const CLOSEST_ZOOM: f32 = 0.7;
const WIDEST_ZOOM: f32 = 1.4;
const NEAREST_M: f32 = 0.35;
const GROUND_CLEARANCE_M: f32 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum View {
    #[default]
    Full,
    Bust,
    Face,
    Back,
}

impl View {
    pub(crate) const ALL: [(Self, KeyCode, &'static str); 4] = [
        (Self::Full, KeyCode::Digit1, "studio-view-full"),
        (Self::Bust, KeyCode::Digit2, "studio-view-bust"),
        (Self::Face, KeyCode::Digit3, "studio-view-face"),
        (Self::Back, KeyCode::Digit4, "studio-view-back"),
    ];

    /// Yaw is measured from the way the traveler faces.
    fn shot(self) -> Shot {
        let [yaw, reach, eye, look, side] = match self {
            Self::Full => [0.5, 2.45, 1.2, 0.93, 0.],
            Self::Bust => [0.3, 1.2, 1.42, 1.34, 0.],
            Self::Face => [0.2, 0.7, 1.57, 1.55, 0.04],
            Self::Back => [PI, 2.35, 1.32, 0.95, 0.],
        };
        Shot {
            yaw,
            reach,
            eye,
            look,
            side,
        }
    }
}

/// A camera pose around the traveler's feet. Easing these numbers instead of
/// the eye position swings the camera around the traveler, never through them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Shot {
    pub yaw: f32,
    /// Level distance from the traveler to the eye.
    pub reach: f32,
    pub eye: f32,
    pub look: f32,
    /// How far right of the traveler the camera aims.
    pub side: f32,
}

impl Shot {
    fn blend(self, to: Self, turn: f32, t: f32) -> Self {
        Self {
            yaw: self.yaw + turn * t,
            reach: self.reach.lerp(to.reach, t),
            eye: self.eye.lerp(to.eye, t),
            look: self.look.lerp(to.look, t),
            side: self.side.lerp(to.side, t),
        }
    }

    fn place(self, feet: Vec3, valley: &Valley) -> Transform {
        let rotation = Quat::from_rotation_y(self.yaw);
        let back = rotation * Vec3::Z;
        let reach = boom(valley, feet, back, self.reach, NEAREST_M);
        let mut eye = feet + back * reach + Vec3::Y * self.eye;
        eye.y = eye.y.max(valley.point(eye.xz()).y + GROUND_CLEARANCE_M);
        let look = feet + Vec3::Y * self.look + rotation * Vec3::X * self.side;
        Transform::from_translation(eye).looking_at(look, Vec3::Y)
    }
}

/// Shorten the boom before it passes through a wall.
pub(crate) fn boom(valley: &Valley, from: Vec3, back: Vec3, wanted: f32, nearest: f32) -> f32 {
    (1..=32)
        .map(|i| wanted * i as f32 / 32.)
        .find(|d| !valley.clear((from + back * *d).xz()))
        .map_or(wanted, |d| (d - 0.2).max(nearest))
}

/// The signed shortest way round.
fn wrap(angle: f32) -> f32 {
    (angle + PI).rem_euclid(TAU) - PI
}

#[derive(Resource)]
pub(crate) struct Framing {
    view: View,
    orbit: f32,
    zoom: f32,
    /// The traveler's heading, smoothed. In connected play it is worked out
    /// from millimetre steps, so it shakes on a straight walk.
    heading: f32,
    /// How fast `heading` is turning, in radians per second.
    spin: f32,
    open: bool,
    /// Set when the next frame must ease away from the pose on screen.
    recut: bool,
    from: Shot,
    turn: f32,
    progress: f32,
    /// The pose on screen. Empty while the gameplay camera has control.
    shown: Option<Shot>,
}

impl Default for Framing {
    fn default() -> Self {
        Self {
            view: View::Full,
            orbit: 0.,
            zoom: 1.,
            heading: 0.,
            spin: 0.,
            open: false,
            recut: false,
            from: Shot::default(),
            turn: 0.,
            progress: 1.,
            shown: None,
        }
    }
}

impl Framing {
    pub(crate) fn choose(&mut self, view: View) {
        self.view = view;
        self.orbit = 0.;
        self.zoom = 1.;
        self.recut = true;
    }

    #[cfg(test)]
    pub(crate) fn view(&self) -> View {
        self.view
    }

    /// Arrow keys, while the editor is open.
    pub(crate) fn nudge(&mut self, orbit: f32, zoom: f32) {
        self.orbit = wrap(self.orbit + orbit);
        self.zoom = (self.zoom + zoom).clamp(CLOSEST_ZOOM, WIDEST_ZOOM);
    }

    /// Critically damped, so it neither overshoots nor depends on frame rate.
    fn face(&mut self, heading: f32, dt: f32) {
        let error = wrap(self.heading - heading);
        let pull = (self.spin + FOLLOW_PER_S * error) * dt;
        let decay = (-FOLLOW_PER_S * dt).exp();
        let left = (error + pull) * decay;
        self.spin = (self.spin - FOLLOW_PER_S * pull) * decay;
        self.heading = if left.abs() < FACING_RAD && self.spin.abs() < FACING_RAD_PER_S {
            self.spin = 0.;
            heading
        } else {
            wrap(heading + left)
        };
    }

    /// The pose for this frame, or `None` once the gameplay camera is back.
    fn advance(
        &mut self,
        open: bool,
        heading: f32,
        scale: f32,
        game: Shot,
        dt: f32,
    ) -> Option<Shot> {
        let dt = dt.clamp(0., LONGEST_STEP_S);
        if open != self.open {
            self.open = open;
            if open {
                self.choose(View::Full);
                self.heading = heading;
                self.spin = 0.;
            }
            self.recut = true;
        }
        // Turning only moves the target. Restarting the ease here would let a
        // shaking heading hold a change of view at its first frame.
        if open {
            self.face(heading, dt);
        }
        let target = if open {
            let shot = self.view.shot();
            Shot {
                yaw: self.heading + shot.yaw + self.orbit,
                reach: shot.reach * self.zoom * scale,
                eye: shot.eye * scale,
                look: shot.look * scale,
                side: shot.side * scale,
            }
        } else {
            game
        };
        if std::mem::take(&mut self.recut) {
            self.from = self.shown.unwrap_or(game);
            self.turn = 0.;
            self.progress = 0.;
        }
        self.progress = (self.progress + dt / EASE_S).min(1.);
        self.shown = if self.progress < 1. {
            // Continue the same way round when the target moves mid-ease.
            self.turn += wrap(target.yaw - self.from.yaw - self.turn);
            let t = self.progress;
            Some(self.from.blend(target, self.turn, t * t * (3. - 2. * t)))
        } else {
            open.then_some(target)
        };
        self.shown
    }
}

type RigParts = (
    &'static Transform,
    &'static RestWorldTransform,
    &'static HeadBoneEntity,
);

#[derive(SystemParam)]
pub(crate) struct Director<'w, 's> {
    time: Res<'w, Time>,
    studio: Res<'w, Studio>,
    framing: ResMut<'w, Framing>,
    capture: Option<Res<'w, Capture>>,
    // `Chase` keeps this apart from the camera transform `follow` writes.
    rigs: Query<'w, 's, RigParts, (With<PlayerRig>, Without<Chase>)>,
    bones: Query<'w, 's, &'static RestGlobalTransform>,
}

impl Director<'_, '_> {
    /// Height against the rig the views are written for. The rest pose keeps
    /// breathing and head turns out of the camera.
    fn scale(&self) -> f32 {
        let head = self.rigs.iter().next().and_then(|(rig, root, head)| {
            let rest = self.bones.get(head.0).ok()?.0.reparented_to(&root.0);
            Some(rest.translation.y * rig.scale.y).filter(|y| y.is_finite())
        });
        head.map_or(1., |y| y.clamp(LOWEST_HEAD_M, HIGHEST_HEAD_M) / HEAD_M)
    }

    /// The customizer's camera, or `None` to keep the gameplay one.
    pub(crate) fn frame(
        &mut self,
        player: &Transform,
        game: Shot,
        valley: &Valley,
    ) -> Option<Transform> {
        let idle = !self.studio.open && !self.framing.open && self.framing.shown.is_none();
        if idle || self.capture.is_some() {
            return None;
        }
        let facing = player.rotation * Vec3::Z;
        let scale = self.scale();
        self.framing
            .advance(
                self.studio.open,
                facing.x.atan2(facing.z),
                scale,
                game,
                self.time.delta_secs(),
            )
            .map(|shot| shot.place(player.translation, valley))
    }
}

#[derive(Component)]
pub(crate) struct ViewButton(pub View);

pub(crate) fn buttons(parent: &mut ChildSpawnerCommands, speech: &Speech, top: i32) {
    for (i, (view, _, key)) in (0..).zip(View::ALL) {
        parent
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(16 + i * 84),
                    top: px(top),
                    width: px(77),
                    height: px(30),
                    ..default()
                },
                BackgroundColor(INK),
                ViewButton(view),
            ))
            .observe(click)
            .with_children(|button| {
                let label = format!("{} {}", i + 1, speech.label(key));
                button.spawn(row(label, 14., Color::WHITE, [6, 6], 66));
            });
    }
}

fn click(
    click: On<PointerClick>,
    buttons: Query<&ViewButton>,
    studio: Res<Studio>,
    mut framing: ResMut<Framing>,
) {
    if studio.open
        && click.button == PointerButton::Primary
        && let Ok(button) = buttons.get(click.entity)
    {
        framing.choose(button.0);
    }
}

/// Number keys pick a view and the strip marks it. Both rest while closed.
pub(crate) fn choose(
    keys: Res<ButtonInput<KeyCode>>,
    studio: Res<Studio>,
    mut framing: ResMut<Framing>,
    mut buttons: Query<(&ViewButton, &mut BackgroundColor, &Children)>,
    mut labels: Query<&mut TextColor>,
) {
    if !studio.open {
        return;
    }
    if let Some((view, ..)) = View::ALL.into_iter().find(|v| keys.just_pressed(v.1)) {
        framing.choose(view);
    }
    for (button, mut plate, children) in &mut buttons {
        let [back, ink] = if button.0 == framing.view {
            [LIME, INK]
        } else {
            [Color::srgb_u8(36, 39, 55), Color::WHITE]
        };
        plate.set_if_neq(BackgroundColor(back));
        for &child in children {
            if let Ok(mut color) = labels.get_mut(child) {
                color.set_if_neq(TextColor(ink));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Player;
    use crate::live::tests::{client, frame, press, sim};
    use KeyCode::*;

    const FRAME_MS: u64 = 16;

    fn tap(app: &mut App, key: KeyCode) {
        press(app, key);
        frame(app, FRAME_MS);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .release(key);
    }

    fn settle(app: &mut App) {
        for _ in 0..30 {
            frame(app, FRAME_MS);
        }
        assert_eq!(app.world().resource::<Framing>().progress, 1.);
    }

    fn camera(app: &mut App) -> Transform {
        let world = app.world_mut();
        *world
            .query_filtered::<&Transform, With<Chase>>()
            .single(world)
            .unwrap()
    }

    fn chase(app: &mut App) -> [f32; 2] {
        let world = app.world_mut();
        let chase = world.query::<&Chase>().single(world).unwrap();
        [chase.yaw, chase.distance]
    }

    fn player(app: &mut App) -> Transform {
        let world = app.world_mut();
        *world
            .query_filtered::<&Transform, With<Player>>()
            .single(world)
            .unwrap()
    }

    /// The eye as the traveler sees it: right, up and forward of the feet.
    fn seen(app: &mut App) -> Vec3 {
        let player = player(app);
        player.rotation.inverse() * (camera(app).translation - player.translation)
    }

    #[test]
    fn the_editor_opens_on_the_full_view_and_every_view_settles_on_its_own_pose() {
        let mut app = client();
        tap(&mut app, KeyK);
        settle(&mut app);
        assert_eq!(app.world().resource::<Framing>().view, View::Full);
        let mut poses = vec![seen(&mut app)];
        for (view, key, _) in View::ALL {
            tap(&mut app, key);
            settle(&mut app);
            let shot = view.shot();
            let feet = player(&mut app);
            let facing = feet.rotation * Vec3::Z;
            let target = Shot {
                yaw: facing.x.atan2(facing.z) + shot.yaw,
                ..shot
            };
            // Exact, not close: nothing may creep once the ease has ended.
            assert_eq!(app.world().resource::<Framing>().shown, Some(target));
            let world = app.world();
            let pose = target.place(feet.translation, world.resource::<Valley>());
            assert_eq!(camera(&mut app), pose, "{view:?}");
            poses.push(seen(&mut app));
        }
        let opened = poses.remove(0);
        assert_eq!(opened, poses[0]);
        let [full, bust, face, back] = poses[..] else {
            unreachable!()
        };
        // Three views stand in front of the traveler and one behind.
        assert!(full.z > 1. && bust.z > 0.5 && face.z > 0.5 && back.z < -1.);
        // The full view is a three-quarter one, and the rear view is square on.
        assert!(full.x > 1. && back.x.abs() < 0.01, "{full} {back}");
        let reach = [full, bust, face, back].map(|p| p.xz().length());
        assert!(reach[2] < reach[1] - 0.3 && reach[1] < reach[0] - 1.);
        for (i, a) in poses.iter().enumerate() {
            for b in &poses[i + 1..] {
                assert!((a.xz().length() - b.xz().length()).abs() > 0.05);
                assert!((a.y - b.y).abs() > 0.05, "{a} {b}");
                assert!(a.distance(*b) > 0.4, "{a} {b}");
            }
        }
    }

    #[test]
    fn every_change_of_view_eases_in_bounded_finite_steps() {
        let shots = [View::Full, View::Bust, View::Face, View::Back];
        let game = Shot {
            yaw: 0.39,
            reach: 4.,
            eye: 1.7,
            look: 1.25,
            side: 0.84,
        };
        let place = |s: Shot| Quat::from_rotation_y(s.yaw) * Vec3::Z * s.reach + Vec3::Y * s.eye;
        for a in shots {
            for b in shots {
                for heading in [0., 1.4, 3.1, -3.1] {
                    let mut f = Framing::default();
                    f.advance(true, heading, 1., game, 1.);
                    f.choose(a);
                    while f.progress < 1. || f.recut {
                        f.advance(true, heading, 1., game, 0.016);
                    }
                    f.choose(b);
                    let mut last = f.shown.unwrap();
                    let nearest = a.shot().reach.min(b.shot().reach);
                    let mut frames = 0;
                    while f.progress < 1. || f.recut {
                        let shot = f.advance(true, heading, 1., game, 0.016).unwrap();
                        assert!(place(shot).is_finite());
                        // Round the traveler, never through them.
                        assert!(shot.reach >= nearest - 1e-4, "{a:?} {b:?} {shot:?}");
                        let step = place(shot).distance(place(last));
                        assert!(step < 0.75, "{a:?} {b:?} jumped {step}");
                        last = shot;
                        frames += 1;
                    }
                    assert_eq!(frames, 20);
                    assert_eq!(last.yaw, heading + b.shot().yaw);
                }
            }
        }
        // Zero-length and stalled frames neither divide by zero nor skip ahead.
        let mut f = Framing::default();
        assert_eq!(f.advance(true, 0., 1., game, 0.), Some(game));
        let stalled = f.advance(true, 0., 1., game, 9.).unwrap();
        assert!(f.progress < 0.16 && stalled.reach > 3.8, "{stalled:?}");
        // Choosing again mid-ease starts from the pose on screen.
        f.choose(View::Back);
        let turned = f.advance(true, 0., 1., game, 0.).unwrap();
        assert!((turned.reach - stalled.reach).abs() < 1e-5);
        assert!((turned.yaw - stalled.yaw).abs() < 1e-5);
    }

    #[test]
    fn closing_the_editor_restores_the_gameplay_camera_exactly() {
        let mut app = client();
        let mut baseline = client();
        let before = chase(&mut app);
        tap(&mut app, KeyK);
        frame(&mut baseline, FRAME_MS);
        for key in [Digit3, Digit4] {
            tap(&mut app, key);
            frame(&mut baseline, FRAME_MS);
        }
        // Orbit and zoom the view. The gameplay camera must not notice.
        let settled = seen(&mut app);
        for key in [ArrowLeft, ArrowDown] {
            press(&mut app, key);
            for _ in 0..20 {
                frame(&mut app, FRAME_MS);
                frame(&mut baseline, FRAME_MS);
            }
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key);
        }
        assert!(seen(&mut app).distance(settled) > 0.3);
        assert_eq!(chase(&mut app), before);
        tap(&mut app, KeyK);
        frame(&mut baseline, FRAME_MS);
        assert_ne!(camera(&mut app), camera(&mut baseline));
        for _ in 0..30 {
            frame(&mut app, FRAME_MS);
            frame(&mut baseline, FRAME_MS);
        }
        assert_eq!(camera(&mut app), camera(&mut baseline));
        assert_eq!(app.world().resource::<Framing>().shown, None);
        assert_eq!(chase(&mut app), before);
        assert_eq!(
            sim(&app).digest().unwrap(),
            sim(&baseline).digest().unwrap()
        );
        // Reopening forgets the last view and its orbit.
        tap(&mut app, KeyK);
        settle(&mut app);
        let framing = app.world().resource::<Framing>();
        assert_eq!(
            (framing.view, framing.orbit, framing.zoom),
            (View::Full, 0., 1.)
        );
    }

    #[test]
    fn the_closed_editor_and_a_running_capture_leave_the_camera_alone() {
        for capture in [false, true] {
            let mut app = client();
            let mut baseline = client();
            if capture {
                app.insert_resource(Capture::marker());
                tap(&mut app, KeyK);
                frame(&mut baseline, FRAME_MS);
                assert!(app.world().resource::<Studio>().open);
            }
            for key in [Digit1, Digit2, Digit3, Digit4, ArrowLeft, ArrowDown] {
                tap(&mut app, key);
                // The baseline shares the gameplay arrows but no number keys.
                if matches!(key, ArrowLeft | ArrowDown) {
                    tap(&mut baseline, key);
                } else {
                    frame(&mut baseline, FRAME_MS);
                }
                assert_eq!(camera(&mut app), camera(&mut baseline), "{key:?}");
            }
            assert_eq!(chase(&mut app), chase(&mut baseline));
            assert_eq!(app.world().resource::<Framing>().shown, None);
        }
    }

    #[test]
    fn views_never_reach_the_journal_while_walking() {
        let walk = |views: bool| {
            let mut app = client();
            if views {
                tap(&mut app, KeyK);
            } else {
                frame(&mut app, FRAME_MS);
            }
            press(&mut app, KeyW);
            for i in 0..90 {
                if views && i % 9 == 0 {
                    press(&mut app, View::ALL[i / 9 % 4].1);
                    press(&mut app, ArrowRight);
                }
                frame(&mut app, FRAME_MS);
                assert!(camera(&mut app).is_finite());
                if i % 9 == 4 {
                    for (_, key, _) in View::ALL {
                        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
                        keys.release(key);
                        keys.release(ArrowRight);
                    }
                }
            }
            (sim(&app).digest().unwrap(), player(&mut app))
        };
        assert_eq!(walk(true), walk(false));
    }

    #[test]
    fn a_turning_traveler_swings_the_view_round_smoothly() {
        let game = Shot::default();
        let mut f = Framing::default();
        for _ in 0..30 {
            f.advance(true, 0., 1., game, 0.016);
        }
        let before = f.shown.unwrap();
        let first = f.advance(true, 2., 1., game, 0.016).unwrap();
        assert!((first.yaw - before.yaw).abs() < 0.1);
        let mut last = first.yaw;
        for _ in 0..60 {
            let yaw = f.advance(true, 2., 1., game, 0.016).unwrap().yaw;
            assert!(yaw >= last - 1e-5 && yaw < last + 0.2, "{last} {yaw}");
            last = yaw;
        }
        assert_eq!(last, 2. + View::Full.shot().yaw);
        // Turning round past the seam takes the short way.
        for _ in 0..60 {
            let yaw = f.advance(true, -2.2, 1., game, 0.016).unwrap().yaw;
            let step = wrap(yaw - last);
            assert!((-1e-5..0.2).contains(&step), "{step}");
            last = yaw;
        }
        assert_eq!(last, -2.2 + View::Full.shot().yaw);
    }

    /// Opens on the full view, then changes to the face view mid-walk.
    fn change_view_while_walking(fps: f32, truth: f32, mut heading: impl FnMut() -> f32) {
        let game = Shot::default();
        let dt = fps.recip();
        let mut f = Framing::default();
        for _ in 0..fps as i32 {
            f.advance(true, heading(), 1., game, dt);
        }
        f.choose(View::Face);
        let mut last = f.shown.unwrap();
        // One spare frame for rounding in the sum of the steps.
        for _ in 0..(EASE_S * fps).ceil() as i32 + 1 {
            let shot = f.advance(true, heading(), 1., game, dt).unwrap();
            assert!(shot.reach <= last.reach + 1e-5, "{fps} fps stalled");
            assert!(wrap(shot.yaw - last.yaw).abs() < 0.05, "{fps} fps jumped");
            last = shot;
        }
        assert_eq!(f.progress, 1., "{fps} fps never settled");
        let face = View::Face.shot();
        // Settled and still walking, the picture holds steady.
        for _ in 0..fps as i32 {
            let shot = f.advance(true, heading(), 1., game, dt).unwrap();
            assert_eq!(f.progress, 1.);
            assert_eq!(
                Shot {
                    yaw: face.yaw,
                    ..shot
                },
                face
            );
            let off = wrap(shot.yaw - truth - face.yaw).abs();
            assert!(off < 0.01, "{fps} fps, {off} rad off");
            assert!(wrap(shot.yaw - last.yaw).abs() < 0.003, "{fps} fps shakes");
            last = shot;
        }
        // Standing still, it lands on the exact heading.
        for _ in 0..fps as i32 {
            f.advance(true, truth, 1., game, dt);
        }
        assert_eq!(f.shown.unwrap().yaw, truth + face.yaw);
    }

    #[test]
    fn a_shaking_heading_never_stalls_a_change_of_view() {
        for fps in [120., 144., 240.] {
            for truth in [0., 1.4, PI - 0.01] {
                let mut side = 0.03;
                change_view_while_walking(fps, truth, || {
                    side = -side;
                    wrap(truth + side)
                });
                // The heading connected play gets from whole-millimetre steps.
                let way = Vec2::new(truth.sin(), truth.cos());
                let (mut walked, mut at) = (0., Vec2::ZERO);
                change_view_while_walking(fps, truth, || {
                    walked += 3000. / fps;
                    let next = (way * walked).round();
                    let step = next - at;
                    at = next;
                    step.x.atan2(step.y)
                });
            }
        }
    }

    #[test]
    fn views_scale_with_the_height_of_the_rig() {
        let mut app = client();
        let world = app.world_mut();
        let actor = world
            .query_filtered::<Entity, With<Player>>()
            .single(world)
            .unwrap();
        let rest = |y| RestGlobalTransform(GlobalTransform::from_xyz(0., y, 0.));
        let head = world.spawn(rest(HEAD_M)).id();
        let rig = world
            .spawn((
                ChildOf(actor),
                PlayerRig,
                Transform::from_scale(Vec3::splat(0.9)),
                RestWorldTransform::default(),
                HeadBoneEntity(head),
            ))
            .id();
        tap(&mut app, KeyK);
        settle(&mut app);
        let reach = |app: &App| app.world().resource::<Framing>().shown.unwrap().reach;
        assert!((reach(&app) - 2.45 * 0.9).abs() < 1e-4);
        // A broken rig falls back or clamps. It never yields a wild camera.
        for (y, limits) in [(f32::NAN, [2.45, 2.45]), (900., [4., 5.]), (0., [1., 1.5])] {
            app.world_mut().entity_mut(head).insert(rest(y));
            frame(&mut app, FRAME_MS);
            assert!((limits[0]..=limits[1]).contains(&reach(&app)), "{y}");
            assert!(camera(&mut app).is_finite());
        }
        app.world_mut().entity_mut(rig).despawn();
        frame(&mut app, FRAME_MS);
        assert_eq!(reach(&app), 2.45);
    }

    #[test]
    fn no_view_stands_inside_a_house_or_under_the_ground() {
        let app = client();
        let valley = app.world().resource::<Valley>();
        let mut shortened = 0;
        for house in &valley.houses {
            let base = Vec3::from_array(house.base.metres()).xz();
            let half = Vec3::from_array(house.size_mm.map(|mm| mm as f32 / 2000.)).xz();
            for side in 0..4 {
                let out = Vec2::from_angle(side as f32 * PI / 2.).round();
                let at = base + out * (half + Vec2::splat(0.5));
                if !valley.clear(at) {
                    continue;
                }
                let feet = valley.point(at);
                for (view, ..) in View::ALL {
                    for turn in 0..16 {
                        let mut shot = view.shot();
                        shot.yaw = turn as f32 * TAU / 16.;
                        let eye = shot.place(feet, valley);
                        assert!(eye.is_finite());
                        let eye = eye.translation;
                        assert!((eye.xz() - base).abs().cmpgt(half).any(), "{view:?} {eye}");
                        assert!(eye.y > valley.point(eye.xz()).y + 0.2);
                        shortened += usize::from(eye.xz().distance(at) < shot.reach - 0.1);
                    }
                }
            }
        }
        assert!(shortened > 50, "{shortened}");
    }

    #[test]
    fn both_locales_name_every_view() {
        let [en, ja] = ["en-US", "ja-JP"].map(|tag| {
            let speech = Speech::new(tag);
            View::ALL.map(|(_, _, key)| speech.label(key))
        });
        assert_eq!(en, ["FULL", "BUST", "FACE", "BACK"]);
        for (en, ja) in en.iter().zip(&ja) {
            assert!(en != ja && !ja.contains("studio-"), "{en} {ja}");
            assert!(en.len().max(ja.len()) <= 8);
        }
    }
}
