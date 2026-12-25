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
/// Default gameplay chase vertical FOV in degrees (matches `main::setup`).
const CHASE_FOV_DEG: f32 = 55.;
/// Optical portrait vertical FOV targets for K-studio views, in degrees.
/// Full/Back ~35 mm (38 deg), Bust ~54 mm (25 deg), Face ~80 mm (17 deg).
const FULL_FOV_DEG: f32 = 38.;
const BUST_FOV_DEG: f32 = 25.;
const FACE_FOV_DEG: f32 = 17.;
const BACK_FOV_DEG: f32 = 38.;
/// Lateral offset of the left and right occlusion whisker feelers, in metres.
const BOOM_WHISKER_OFFSET_M: f32 = 0.28;
/// Clearance kept in front of an occluding wall, in metres.
const BOOM_WALL_MARGIN_M: f32 = 0.2;
/// Slow critically-damped occlusion pull-out time constant, in seconds.
/// Inward occlusion clamps immediately to `raw_reach` so the camera never
/// enters a newly encountered wall.
const BOOM_PULL_OUT_TAU_S: f32 = 0.35;
const BOOM_SETTLE_M: f32 = 1e-4;
const BOOM_SETTLE_MPS: f32 = 1e-3;

/// Distance-compensated reach `r' = r_0 * tan(FOV_0 / 2) / tan(FOV_1 / 2)`
/// preserving framed subject height at a narrower portrait lens.
fn compensated_reach(base_reach_m: f32, base_fov_deg: f32, target_fov_deg: f32) -> f32 {
    let base_tan = (base_fov_deg.to_radians() * 0.5).tan();
    let target_tan = (target_fov_deg.to_radians() * 0.5).tan();
    if !base_reach_m.is_finite()
        || !base_tan.is_finite()
        || !target_tan.is_finite()
        || target_tan <= 1e-6
    {
        return base_reach_m.max(NEAREST_M);
    }
    base_reach_m * (base_tan / target_tan)
}

/// Tight-wall fallback FOV: widens from `wanted_fov_rad` up to `CHASE_FOV_DEG`
/// when `boom()` clamps the camera closer than `wanted_reach_m`, keeping the
/// portrait framed without cropping or fisheye distortion.
fn tight_wall_fov_rad(wanted_fov_rad: f32, wanted_reach_m: f32, clamped_reach_m: f32) -> f32 {
    let max_fov = CHASE_FOV_DEG.to_radians();
    if !wanted_fov_rad.is_finite() || !wanted_reach_m.is_finite() || !clamped_reach_m.is_finite() {
        return max_fov;
    }
    let base = wanted_fov_rad.clamp(1_f32.to_radians(), max_fov);
    if clamped_reach_m >= wanted_reach_m || clamped_reach_m <= 1e-4 || wanted_reach_m <= 1e-4 {
        return base;
    }
    let half_tan = (base * 0.5).tan() * (wanted_reach_m / clamped_reach_m);
    (2. * half_tan.atan()).clamp(base, max_fov)
}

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

    /// Optical vertical FOV target for this K-studio shot, in degrees.
    pub(crate) fn fov_deg(self) -> f32 {
        match self {
            Self::Full => FULL_FOV_DEG,
            Self::Bust => BUST_FOV_DEG,
            Self::Face => FACE_FOV_DEG,
            Self::Back => BACK_FOV_DEG,
        }
    }

    fn fov_rad(self) -> f32 {
        self.fov_deg().to_radians()
    }

    /// Yaw is measured from the way the traveler faces.
    fn shot(self) -> Shot {
        let [yaw, base_reach, eye, look, side] = match self {
            Self::Full => [0.5, 2.45, 1.2, 0.93, 0.],
            Self::Bust => [0.3, 1.2, 1.42, 1.34, 0.],
            Self::Face => [0.2, 0.7, 1.57, 1.55, 0.04],
            Self::Back => [PI, 2.35, 1.32, 0.95, 0.],
        };
        let reach = compensated_reach(base_reach, CHASE_FOV_DEG, self.fov_deg());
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

    fn place_at_reach(self, feet: Vec3, valley: &Valley, reach: f32) -> Transform {
        let rotation = Quat::from_rotation_y(self.yaw);
        let back = rotation * Vec3::Z;
        let mut eye = feet + back * reach + Vec3::Y * self.eye;
        eye.y = eye.y.max(valley.point(eye.xz()).y + GROUND_CLEARANCE_M);
        let look = feet + Vec3::Y * self.look + rotation * Vec3::X * self.side;
        Transform::from_translation(eye).looking_at(look, Vec3::Y)
    }

    #[cfg(test)]
    fn place(self, feet: Vec3, valley: &Valley) -> Transform {
        let back = Quat::from_rotation_y(self.yaw) * Vec3::Z;
        let reach = boom(valley, feet, back, self.reach, NEAREST_M);
        self.place_at_reach(feet, valley, reach)
    }

    fn place_with_lens(
        self,
        feet: Vec3,
        valley: &Valley,
        wanted_fov_rad: f32,
        spring: &mut BoomSpring,
        dt_s: f32,
    ) -> (Transform, f32) {
        let back = Quat::from_rotation_y(self.yaw) * Vec3::Z;
        let raw_reach = boom(valley, feet, back, self.reach, NEAREST_M);
        let raw_ratio = if self.reach > 1e-4 {
            (raw_reach / self.reach).clamp(0., 1.)
        } else {
            1.
        };
        let smoothed_ratio = spring.step(raw_ratio, dt_s).min(raw_ratio);
        let reach = (self.reach * smoothed_ratio).clamp(NEAREST_M.min(raw_reach), raw_reach);
        let eff_fov = tight_wall_fov_rad(wanted_fov_rad, self.reach, reach);
        (self.place_at_reach(feet, valley, reach), eff_fov)
    }
}

/// Asymmetric occlusion boom damper: inward occlusion clamps immediately to the
/// unobstructed reach (synchronizing spring state with zero outward velocity so
/// the camera never enters a wall), while outward recovery glides smoothly with
/// critically-damped `BOOM_PULL_OUT_TAU_S` to prevent jarring pop.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct BoomSpring {
    current: Option<f32>,
    velocity: f32,
}

impl BoomSpring {
    pub(crate) fn step(&mut self, target: f32, dt_s: f32) -> f32 {
        if !target.is_finite() {
            return self.current.unwrap_or(1.);
        }
        let Some(cur) = self.current else {
            self.current = Some(target);
            self.velocity = 0.;
            return target;
        };
        if target <= cur {
            // Immediate inward clamp on occlusion (even when dt == 0) so the
            // camera never renders inside a newly encountered wall.
            self.current = Some(target);
            self.velocity = 0.;
            return target;
        }
        let dt = dt_s.clamp(0., 1.);
        if dt <= 0. {
            return cur;
        }
        let omega = 1. / BOOM_PULL_OUT_TAU_S;
        let offset = cur - target;
        let slope = (self.velocity + omega * offset) * dt;
        let decay = (-omega * dt).exp();
        let left = (offset + slope) * decay;
        self.velocity = (self.velocity - omega * slope) * decay;
        let next = if left.abs() < BOOM_SETTLE_M && self.velocity.abs() < BOOM_SETTLE_MPS {
            self.velocity = 0.;
            target
        } else {
            (target + left).min(target)
        };
        self.current = Some(next);
        next
    }

    fn reset(&mut self) {
        self.current = None;
        self.velocity = 0.;
    }
}

/// Shorten the boom before a 3-ray whisker fan (center + ±0.28 m lateral
/// feelers) passes through a wall.
pub(crate) fn boom(valley: &Valley, from: Vec3, back: Vec3, wanted: f32, nearest: f32) -> f32 {
    let nearest = nearest.max(0.);
    if !wanted.is_finite() || wanted <= nearest {
        return nearest;
    }
    let origin = from.xz();
    let Some(dir) = back.xz().try_normalize() else {
        return wanted;
    };
    let right = Vec2::new(-dir.y, dir.x);
    let ramp_m = nearest.max(0.25);
    let mut limit = wanted;
    for lateral in [0., -BOOM_WHISKER_OFFSET_M, BOOM_WHISKER_OFFSET_M] {
        if let Some(hit_d) = (1..=32).map(|i| wanted * i as f32 / 32.).find(|&d| {
            let spread = lateral * (d / ramp_m).clamp(0., 1.);
            !valley.clear(origin + dir * d + right * spread)
        }) {
            limit = limit.min((hit_d - BOOM_WALL_MARGIN_M).max(nearest));
        }
    }
    limit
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
    from_fov_rad: f32,
    turn: f32,
    progress: f32,
    /// The pose on screen. Empty while the gameplay camera has control.
    shown: Option<Shot>,
    /// The vertical FOV on screen in radians. Empty while gameplay has control.
    shown_fov_rad: Option<f32>,
    /// Asymmetric occlusion hysteresis spring for K-studio camera compression.
    boom_spring: BoomSpring,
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
            from_fov_rad: CHASE_FOV_DEG.to_radians(),
            turn: 0.,
            progress: 1.,
            shown: None,
            shown_fov_rad: None,
            boom_spring: BoomSpring::default(),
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
                self.boom_spring.reset();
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
        let target_fov_rad = if open {
            self.view.fov_rad()
        } else {
            CHASE_FOV_DEG.to_radians()
        };
        if std::mem::take(&mut self.recut) {
            self.from = self.shown.unwrap_or(game);
            self.from_fov_rad = self.shown_fov_rad.unwrap_or(CHASE_FOV_DEG.to_radians());
            self.turn = 0.;
            self.progress = 0.;
        }
        self.progress = (self.progress + dt / EASE_S).min(1.);
        if self.progress < 1. {
            // Continue the same way round when the target moves mid-ease.
            self.turn += wrap(target.yaw - self.from.yaw - self.turn);
            let t = self.progress;
            let eased = t * t * (3. - 2. * t);
            self.shown = Some(self.from.blend(target, self.turn, eased));
            self.shown_fov_rad = Some(self.from_fov_rad.lerp(target_fov_rad, eased));
        } else {
            self.shown = open.then_some(target);
            self.shown_fov_rad = open.then_some(target_fov_rad);
            if !open {
                self.boom_spring.reset();
            }
        }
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
    lens: Query<'w, 's, &'static mut Projection, With<Chase>>,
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

    fn set_fov(&mut self, fov_rad: f32) {
        if let Ok(mut projection) = self.lens.single_mut()
            && let Projection::Perspective(lens) = &mut *projection
        {
            lens.fov = fov_rad;
        }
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
        let dt = self.time.delta_secs().clamp(0., LONGEST_STEP_S);
        let shot =
            self.framing
                .advance(self.studio.open, facing.x.atan2(facing.z), scale, game, dt);
        match shot {
            Some(shot) => {
                let wanted_fov = self
                    .framing
                    .shown_fov_rad
                    .unwrap_or(CHASE_FOV_DEG.to_radians());
                let (transform, eff_fov) = shot.place_with_lens(
                    player.translation,
                    valley,
                    wanted_fov,
                    &mut self.framing.boom_spring,
                    dt,
                );
                self.set_fov(eff_fov);
                Some(transform)
            }
            None => {
                self.set_fov(CHASE_FOV_DEG.to_radians());
                None
            }
        }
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

    fn camera_fov_deg(app: &mut App) -> f32 {
        let world = app.world_mut();
        let projection = world
            .query_filtered::<&Projection, With<Chase>>()
            .single(world)
            .unwrap();
        match projection {
            Projection::Perspective(lens) => lens.fov.to_degrees(),
            _ => panic!("expected perspective camera"),
        }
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
            assert!(
                (camera_fov_deg(&mut app) - view.fov_deg()).abs() < 1e-3,
                "{view:?}: {}",
                camera_fov_deg(&mut app)
            );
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
        assert!(reach[2] < reach[1] - 0.3 && reach[1] < reach[0] - 0.8);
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
        assert!((camera_fov_deg(&mut app) - CHASE_FOV_DEG).abs() < 1e-4);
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
        let full = View::Full.shot().reach;
        let reach = |app: &App| app.world().resource::<Framing>().shown.unwrap().reach;
        assert!((reach(&app) - full * 0.9).abs() < 1e-4);
        // A broken rig falls back or clamps. It never yields a wild camera.
        for (y, limits) in [
            (f32::NAN, [full, full]),
            (900., [full * 1.6, full * 1.8]),
            (0., [full * 0.45, full * 0.55]),
        ] {
            app.world_mut().entity_mut(head).insert(rest(y));
            frame(&mut app, FRAME_MS);
            assert!((limits[0]..=limits[1]).contains(&reach(&app)), "{y}");
            assert!(camera(&mut app).is_finite());
        }
        app.world_mut().entity_mut(rig).despawn();
        frame(&mut app, FRAME_MS);
        assert_eq!(reach(&app), full);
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

    #[test]
    fn optical_portrait_fov_targets_distance_compensation_and_tight_wall_fallback() {
        assert_eq!(View::Full.fov_deg(), 38.);
        assert_eq!(View::Back.fov_deg(), 38.);
        assert_eq!(View::Bust.fov_deg(), 25.);
        assert_eq!(View::Face.fov_deg(), 17.);

        // Distance-compensated reach preserves framed subject height:
        // r' * tan(FOV_1 / 2) == r_0 * tan(55 deg / 2).
        let base_tan = (CHASE_FOV_DEG.to_radians() * 0.5).tan();
        for (view, base_r) in [
            (View::Full, 2.45),
            (View::Bust, 1.2),
            (View::Face, 0.7),
            (View::Back, 2.35),
        ] {
            let shot = view.shot();
            let framed = shot.reach * (view.fov_rad() * 0.5).tan();
            let expected = base_r * base_tan;
            assert!(
                (framed - expected).abs() < 1e-4,
                "{view:?}: {framed} vs {expected}"
            );
            assert!(
                shot.reach > base_r,
                "{view:?} must pull back for narrower portrait FOV"
            );
        }

        // Tight-wall fallback widens FOV cleanly when boom() clamps, capped at CHASE_FOV_DEG.
        let face = View::Face.shot();
        let face_fov = View::Face.fov_rad();
        assert_eq!(
            tight_wall_fov_rad(face_fov, face.reach, face.reach),
            face_fov
        );
        let mid_clamped = face.reach * 0.5;
        let mid_fov = tight_wall_fov_rad(face_fov, face.reach, mid_clamped);
        assert!(mid_fov > face_fov && mid_fov < CHASE_FOV_DEG.to_radians());
        assert!(
            ((mid_clamped * (mid_fov * 0.5).tan()) - (face.reach * (face_fov * 0.5).tan())).abs()
                < 1e-4
        );
        // At the original 55-deg distance (0.7 m) or closer, FOV caps at CHASE_FOV_DEG.
        let tight_fov = tight_wall_fov_rad(face_fov, face.reach, 0.7);
        assert!((tight_fov.to_degrees() - CHASE_FOV_DEG).abs() < 1e-3);
        let extreme_fov = tight_wall_fov_rad(face_fov, face.reach, NEAREST_M);
        assert!((extreme_fov.to_degrees() - CHASE_FOV_DEG).abs() < 1e-4);

        // Default chase camera remains 55 deg untouched when K is closed.
        let mut app = client();
        assert!((camera_fov_deg(&mut app) - CHASE_FOV_DEG).abs() < 1e-4);
    }

    #[test]
    fn boom_three_ray_whiskers_detect_lateral_wall_corners() {
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .into_iter()
            .next()
            .unwrap();
        wall.base = elnath_sim::PositionMm([1_000, 0, 2_000]);
        wall.size_mm = [1_000, 3_000, 1_000];
        let valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![wall],
        };
        // Wall forbidden X span in Valley::clear is [1.0 - 0.95, 1.0 + 0.95] = [0.05, 1.95],
        // Z span is [2.0 - 0.95, 2.0 + 0.95] = [1.05, 2.95].
        // Shooting along +Z from x = -0.10 leaves the center ray clear (x = -0.10 < 0.05),
        // while the +0.28 m lateral whisker reaches x = +0.18 > 0.05 and detects the corner.
        let origin = Vec3::new(-0.10, 0., 0.);
        let back = Vec3::Z;
        let wanted = 3.2;
        assert!((1..=32).all(|i| valley.clear(Vec2::new(origin.x, wanted * i as f32 / 32.))));
        let clamped = boom(&valley, origin, back, wanted, NEAREST_M);
        assert!(
            clamped < 1.3,
            "lateral whisker must detect corner: {clamped}"
        );

        // Farther laterally (> 0.28 m clearance from the wall margin), all 3 whiskers pass.
        let wide_origin = Vec3::new(-0.35, 0., 0.);
        assert_eq!(boom(&valley, wide_origin, back, wanted, NEAREST_M), wanted);
    }

    #[test]
    fn boom_spring_clamps_inward_immediately_and_recovers_outward_without_overshoot() {
        let mut spring = BoomSpring::default();
        assert_eq!(spring.step(1., 0.016), 1.);

        // Inward occlusion clamps immediately to target with zero outward velocity.
        let mut pull_in = spring;
        assert_eq!(pull_in.step(0.3, 1. / 60.), 0.3);
        assert_eq!(pull_in.velocity, 0.);

        // Slow critically-damped outward recovery: barely moves in 0.045 s (< 5%),
        // then smoothly converges over ~tau_out without ever overshooting target.
        let early_out = pull_in.step(1., 0.045);
        let early_out_fraction = (early_out - 0.3) / (1. - 0.3);
        assert!(
            early_out_fraction < 0.05,
            "pull-out must resist popping: {early_out_fraction}"
        );

        // Step at 60 Hz for 3 seconds: monotonic, zero overshoot, exact settle at 1.0.
        let mut prev = early_out;
        for _ in 0..180 {
            let now = pull_in.step(1., 1. / 60.);
            assert!(now >= prev - 1e-6 && now <= 1., "{prev} -> {now}");
            prev = now;
        }
        assert!(prev > 0.99, "pull-out should settle near 1.0: {prev}");
    }

    #[test]
    fn sudden_wall_occlusion_never_renders_inside_wall_across_dt_spikes() {
        let mut wall = elnath_worldgen::generate(crate::REGION)
            .unwrap()
            .region
            .settlement
            .buildings
            .into_iter()
            .next()
            .unwrap();
        // Wall centered at Z = 2.05 m, half-depth 0.5 m + clear margin 0.45 m =>
        // blocked starting at Z = 1.10 m => boom() clamps 3.2 m to ~0.9 m.
        wall.base = elnath_sim::PositionMm([0, 0, 2_050]);
        wall.size_mm = [2_000, 3_000, 1_000];
        let clear_valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![],
        };
        let blocked_valley = Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(3, 3, 1.),
            houses: vec![wall],
        };
        let shot = Shot {
            yaw: 0.,
            reach: 3.2,
            eye: 1.4,
            look: 1.3,
            side: 0.,
        };
        let feet = Vec3::ZERO;
        let expected_clamped = boom(&blocked_valley, feet, Vec3::Z, shot.reach, NEAREST_M);
        assert!(
            expected_clamped < 1.0,
            "fixture must clamp ~3.2 m -> ~0.9 m: {expected_clamped}"
        );

        for dt in [0.0, 1. / 60., 0.25, 1.0] {
            let mut spring = BoomSpring::default();
            // Start fully unobstructed at 3.2 m.
            let (open_tf, open_fov) = shot.place_with_lens(
                feet,
                &clear_valley,
                View::Bust.fov_rad(),
                &mut spring,
                1. / 60.,
            );
            assert!((open_tf.translation.xz().length() - 3.2).abs() < 1e-4);
            assert!((open_fov - View::Bust.fov_rad()).abs() < 1e-5);

            // Suddenly encounter wall at dt: rendered reach must clamp immediately to <= raw_reach.
            let (blocked_tf, blocked_fov) =
                shot.place_with_lens(feet, &blocked_valley, View::Bust.fov_rad(), &mut spring, dt);
            let rendered_reach = blocked_tf.translation.xz().length();
            assert!(
                rendered_reach <= expected_clamped + 1e-5,
                "dt={dt}: rendered {rendered_reach} m exceeds unobstructed {expected_clamped} m"
            );
            assert!(
                (rendered_reach - expected_clamped).abs() < 1e-4,
                "dt={dt}: rendered {rendered_reach} m vs expected {expected_clamped} m"
            );
            assert!(
                blocked_fov > open_fov,
                "dt={dt}: tight-wall fallback must widen FOV immediately on clamp"
            );
            // Spring state must be synchronized to the clamped ratio with zero velocity.
            assert_eq!(spring.velocity, 0., "dt={dt}");
            assert!(
                (spring.current.unwrap() - expected_clamped / shot.reach).abs() < 1e-5,
                "dt={dt}"
            );

            // Clearing the wall recovers smoothly outward (zero movement on dt == 0,
            // strictly monotonic and bounded <= shot.reach for positive dt).
            let (recover_tf, _) =
                shot.place_with_lens(feet, &clear_valley, View::Bust.fov_rad(), &mut spring, dt);
            let recovered_reach = recover_tf.translation.xz().length();
            if dt == 0.0 {
                assert!((recovered_reach - expected_clamped).abs() < 1e-4);
            } else {
                assert!(
                    recovered_reach > expected_clamped && recovered_reach <= shot.reach + 1e-5,
                    "dt={dt}: recovered {recovered_reach} m"
                );
            }
        }
    }
}
