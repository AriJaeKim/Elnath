//! Fixed-capacity 128-slot ring buffer for footprints, wet cobble carry-over,
//! dodge skid-marks, and lazy weather-driven erasure.
//!
//! Presentation only. The player, camera and trail quads persist across borders.
//! A new Valley clears the ring and hides its quads without despawning them.

use crate::{Player, Valley, atmosphere::Sky, scenery::Paving, sound::Cue};
use bevy::{
    light::NotShadowCaster,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};
use elnath_sim::Weather;

/// Fixed ring capacity for active ground trail marks (stack/inline array).
pub(crate) const MAX_TRAIL_SLOTS: usize = 128;

/// Number of wet footprints carried onto dry cobble/plaster after leaving wet cobble
/// (within the 4–6 step wet carry-over design band).
pub(crate) const WET_CARRYOVER_STEPS: u8 = 5;

/// Full fade-to-zero lifetime in seconds during clear weather.
pub(crate) const ERASURE_CLEAR_S: f32 = 30.0;
/// Full fade-to-zero lifetime in seconds during a breeze.
pub(crate) const ERASURE_BREEZE_S: f32 = 26.0;
/// Full fade-to-zero lifetime in seconds during rain.
pub(crate) const ERASURE_RAIN_S: f32 = 20.0;
/// Full fade-to-zero lifetime in seconds during a storm.
pub(crate) const ERASURE_STORM_S: f32 = 8.0;

/// Alpha floor at or below which a mark is lazily cleared from its slot.
const ERASURE_ALPHA_EPS: f32 = 1e-4;

/// Additional wet sheen alpha at the first carry-over step onto a dry surface.
const WET_CARRYOVER_ALPHA_BOOST: f32 = 0.60;
/// Additional wet sheen alpha for a dodge skid with wet soles on a dry surface.
const WET_SKID_ALPHA_BOOST: f32 = 0.15;

/// Ground material under a foot-plant or dodge skid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrailSurface {
    DryCobble,
    WetCobble,
    Mud,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no snow or plaster surface tags yet")
    )]
    Snow,
    #[cfg_attr(not(test), expect(dead_code, reason = "no plaster surface tag yet"))]
    Plaster,
}

/// Visual decal category stored in [`TrailPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrailKind {
    FootprintLeft,
    FootprintRight,
    DodgeSkid,
}

/// Single ground decal entry stored inline inside [`TrailPool`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TrailMark {
    pub sequence: u64,
    pub position: Vec3,
    pub heading_rad: f32,
    pub kind: TrailKind,
    pub surface: TrailSurface,
    pub initial_alpha: f32,
    pub alpha: f32,
    pub age_s: f32,
    pub wet_carryover: bool,
}

/// Weather-coupled erasure lifetime in seconds (`storm < rain < breeze < clear`).
#[inline]
pub(crate) const fn erasure_lifetime_s(weather: Weather) -> f32 {
    match weather {
        Weather::Clear => ERASURE_CLEAR_S,
        Weather::Breeze => ERASURE_BREEZE_S,
        Weather::Rain => ERASURE_RAIN_S,
        Weather::Storm => ERASURE_STORM_S,
    }
}

#[inline]
const fn base_step_alpha(surface: TrailSurface) -> f32 {
    match surface {
        TrailSurface::DryCobble => 0.10,
        TrailSurface::WetCobble => 0.85,
        TrailSurface::Mud => 0.90,
        TrailSurface::Snow => 0.88,
        TrailSurface::Plaster => 0.12,
    }
}

#[inline]
const fn base_skid_alpha(surface: TrailSurface) -> f32 {
    match surface {
        TrailSurface::DryCobble => 0.65,
        TrailSurface::WetCobble => 0.88,
        TrailSurface::Mud => 0.95,
        TrailSurface::Snow => 0.92,
        TrailSurface::Plaster => 0.55,
    }
}

#[inline]
const fn is_dry_hard_surface(surface: TrailSurface) -> bool {
    matches!(surface, TrailSurface::DryCobble | TrailSurface::Plaster)
}

/// Pre-allocated fixed-capacity 128-slot ring buffer for footprints and dodge skids.
#[derive(Resource, Clone, Debug)]
pub(crate) struct TrailPool {
    slots: [Option<TrailMark>; MAX_TRAIL_SLOTS],
    next_write: usize,
    active_count: usize,
    sequence: u64,
    wet_carryover_steps: u8,
}

impl Default for TrailPool {
    fn default() -> Self {
        Self::new()
    }
}

impl TrailPool {
    /// Construct an empty inline 128-slot pool with zero heap allocation.
    #[inline]
    pub(crate) const fn new() -> Self {
        Self {
            slots: [None; MAX_TRAIL_SLOTS],
            next_write: 0,
            active_count: 0,
            sequence: 0,
            wet_carryover_steps: 0,
        }
    }

    /// Number of currently live marks in the pool (`0..=MAX_TRAIL_SLOTS`).
    #[cfg(test)]
    #[inline]
    pub(crate) const fn active_count(&self) -> usize {
        self.active_count
    }

    /// Remaining wet-cobble carry-over steps (`0..=WET_CARRYOVER_STEPS`).
    #[cfg(test)]
    #[inline]
    pub(crate) const fn wet_carryover_remaining(&self) -> u8 {
        self.wet_carryover_steps
    }

    /// Total valid marks ever recorded into this pool.
    #[cfg(test)]
    #[inline]
    pub(crate) const fn total_recorded(&self) -> u64 {
        self.sequence
    }

    /// Direct read-only view of the fixed 128-slot backing array.
    #[inline]
    pub(crate) const fn slots(&self) -> &[Option<TrailMark>; MAX_TRAIL_SLOTS] {
        &self.slots
    }

    /// Zero-allocation iterator over live marks in deterministic oldest-to-newest FIFO order.
    #[cfg(test)]
    pub(crate) fn iter_fifo(&self) -> impl Iterator<Item = &TrailMark> {
        let (head, tail) = self.slots.split_at(self.next_write);
        tail.iter().chain(head.iter()).filter_map(Option::as_ref)
    }

    /// Clear all marks and carry-over state (e.g., on region border crossing).
    pub(crate) fn clear(&mut self) {
        self.slots.fill(None);
        self.next_write = 0;
        self.active_count = 0;
        self.wet_carryover_steps = 0;
    }

    /// Record a surface-coupled footprint (`FootprintLeft` / `FootprintRight`) or
    /// delegate if `TrailKind::DodgeSkid` is supplied.
    ///
    /// Rejects any non-finite position or heading without mutating pool state.
    pub(crate) fn record_step(
        &mut self,
        position: Vec3,
        heading_rad: f32,
        kind: TrailKind,
        surface: TrailSurface,
    ) -> Option<TrailMark> {
        if kind == TrailKind::DodgeSkid {
            return self.record_dodge_skid(position, heading_rad, surface);
        }
        if !position.is_finite() || !heading_rad.is_finite() {
            return None;
        }

        let (initial_alpha, wet_carryover) = match surface {
            TrailSurface::WetCobble => {
                self.wet_carryover_steps = WET_CARRYOVER_STEPS;
                (base_step_alpha(surface), false)
            }
            TrailSurface::Mud | TrailSurface::Snow => {
                self.wet_carryover_steps = 0;
                (base_step_alpha(surface), false)
            }
            TrailSurface::DryCobble | TrailSurface::Plaster => {
                if self.wet_carryover_steps > 0 {
                    let fraction =
                        f32::from(self.wet_carryover_steps) / f32::from(WET_CARRYOVER_STEPS);
                    self.wet_carryover_steps -= 1;
                    let alpha = (base_step_alpha(surface) + WET_CARRYOVER_ALPHA_BOOST * fraction)
                        .clamp(0.0, 1.0);
                    (alpha, true)
                } else {
                    (base_step_alpha(surface), false)
                }
            }
        };

        Some(self.push_mark(
            position,
            heading_rad,
            kind,
            surface,
            initial_alpha,
            wet_carryover,
        ))
    }

    /// Record a dodge skid-mark at `(position, heading_rad)` on `surface`.
    ///
    /// Rejects any non-finite position or heading without mutating pool state.
    pub(crate) fn record_dodge_skid(
        &mut self,
        position: Vec3,
        heading_rad: f32,
        surface: TrailSurface,
    ) -> Option<TrailMark> {
        if !position.is_finite() || !heading_rad.is_finite() {
            return None;
        }

        let (initial_alpha, wet_carryover) = if surface == TrailSurface::WetCobble {
            self.wet_carryover_steps = WET_CARRYOVER_STEPS;
            (base_skid_alpha(surface), false)
        } else if is_dry_hard_surface(surface) && self.wet_carryover_steps > 0 {
            let fraction = f32::from(self.wet_carryover_steps) / f32::from(WET_CARRYOVER_STEPS);
            self.wet_carryover_steps -= 1;
            let alpha =
                (base_skid_alpha(surface) + WET_SKID_ALPHA_BOOST * fraction).clamp(0.0, 1.0);
            (alpha, true)
        } else {
            if !is_dry_hard_surface(surface) {
                self.wet_carryover_steps = 0;
            }
            (base_skid_alpha(surface), false)
        };

        Some(self.push_mark(
            position,
            heading_rad,
            TrailKind::DodgeSkid,
            surface,
            initial_alpha,
            wet_carryover,
        ))
    }

    /// Lazily advance weather-driven fade and clear expired marks in place.
    ///
    /// Returns the number of marks erased during this call. Performs zero heap
    /// allocations and returns immediately when the pool is empty or `dt_s` is
    /// non-positive or non-finite.
    pub(crate) fn advance_weather_erasure(&mut self, weather: Weather, dt_s: f32) -> usize {
        if self.active_count == 0 || !dt_s.is_finite() || dt_s <= 0.0 {
            return 0;
        }

        let lifetime_s = erasure_lifetime_s(weather);
        let decay_fraction = (dt_s / lifetime_s).clamp(0.0, 1.0);
        let mut erased = 0_usize;

        for slot in &mut self.slots {
            let Some(mark) = slot.as_mut() else {
                continue;
            };
            mark.age_s = if (mark.age_s + dt_s).is_finite() {
                mark.age_s + dt_s
            } else {
                f32::MAX
            };
            mark.alpha = (mark.alpha - mark.initial_alpha * decay_fraction).max(0.0);
            if mark.alpha <= ERASURE_ALPHA_EPS {
                *slot = None;
                self.active_count = self.active_count.saturating_sub(1);
                erased += 1;
            }
        }
        erased
    }

    #[inline]
    fn push_mark(
        &mut self,
        position: Vec3,
        heading_rad: f32,
        kind: TrailKind,
        surface: TrailSurface,
        initial_alpha: f32,
        wet_carryover: bool,
    ) -> TrailMark {
        let sequence = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        let mark = TrailMark {
            sequence,
            position,
            heading_rad,
            kind,
            surface,
            initial_alpha,
            alpha: initial_alpha,
            age_s: 0.0,
            wet_carryover,
        };

        let idx = self.next_write;
        if self.slots[idx].is_none() {
            self.active_count += 1;
        }
        self.slots[idx] = Some(mark);
        self.next_write = (idx + 1) % MAX_TRAIL_SLOTS;
        mark
    }
}

pub(crate) fn register(app: &mut App) {
    app.init_resource::<TrailPool>()
        .add_message::<Cue>()
        .add_systems(
            Startup,
            prepare.run_if(not(resource_exists::<crate::smoke::Capture>)),
        )
        .add_systems(
            Update,
            (record, draw)
                .chain()
                .after(crate::atmosphere::read_sky)
                .after(crate::follow)
                .run_if(not(resource_exists::<crate::smoke::Capture>)),
        );
}

const FOOT_OFFSET_M: f32 = 0.095;
const GROUND_LIFT_M: f32 = 0.006;

fn record(
    mut cues: MessageReader<Cue>,
    (time, sky): (Res<Time>, Res<Sky>),
    valley: Res<Valley>,
    paving: Res<Paving>,
    player: Single<&Transform, With<Player>>,
    mut pool: ResMut<TrailPool>,
    mut right: Local<bool>,
) {
    if valley.is_changed() {
        pool.clear();
        *right = false;
        // Step is written in PostUpdate, so unread cues can still refer to
        // the old region. Clear only this reader, never audio or VFX.
        if !valley.is_added() {
            cues.clear();
        }
    }
    let weather = sky.0.weather;
    pool.advance_weather_erasure(weather, time.delta_secs());
    for cue in cues.read() {
        let (kind, offset) = match cue {
            Cue::Step => {
                // The traveler faces local +Z, so local +X is the left side.
                let step = if *right {
                    (TrailKind::FootprintRight, -FOOT_OFFSET_M)
                } else {
                    (TrailKind::FootprintLeft, FOOT_OFFSET_M)
                };
                *right = !*right;
                step
            }
            Cue::Dodge => (TrailKind::DodgeSkid, 0.0),
            _ => continue,
        };
        let forward = player.rotation * Vec3::Z;
        let heading = forward.x.atan2(forward.z);
        let xz = (player.translation + player.rotation * Vec3::X * offset).xz();
        if !xz.is_finite() || !heading.is_finite() {
            continue;
        }
        let mut at = valley.point(xz);
        let slab = paving.height(xz, f32::NEG_INFINITY);
        let wet = matches!(weather, Weather::Rain | Weather::Storm);
        let surface = match (wet, slab >= at.y) {
            (true, true) => TrailSurface::WetCobble,
            (true, false) => TrailSurface::Mud,
            (false, _) => TrailSurface::DryCobble,
        };
        at.y = at.y.max(slab) + GROUND_LIFT_M;
        // record_step delegates DodgeSkid without advancing the foot alternation.
        pool.record_step(at, heading, kind, surface);
    }
}

#[derive(Component)]
struct Slot {
    index: usize,
    shown: Option<u64>,
}

// Immutable opacity levels avoid uploading a new material for every aging mark.
const LEVELS: usize = 32;
type Ramp = [Handle<StandardMaterial>; LEVELS];

#[derive(Resource)]
struct Inks {
    step: Ramp,
    skid: Ramp,
}

// Soft heel and forefoot, or two tapering streaks. Plane UV +V follows +Z.
fn mask(skid: bool) -> Image {
    const WIDTH: u32 = 32;
    const HEIGHT: u32 = 64;
    let mut pixels = [255_u8; (WIDTH * HEIGHT * 4) as usize];
    let (rgba, _) = pixels.as_chunks_mut::<4>();
    for (i, pixel) in rgba.iter_mut().enumerate() {
        let x = (i as u32 % WIDTH) as f32 + 0.5;
        let y = (i as u32 / WIDTH) as f32 + 0.5;
        let u = 2.0 * x / WIDTH as f32 - 1.0;
        let v = y / HEIGHT as f32;
        let alpha = if skid {
            let edge = (u.abs() - 0.48) / 0.39;
            (1.0 - edge * edge).max(0.0) * (4.0 * v * (1.0 - v)).sqrt()
        } else {
            let heel = Vec2::new(u / 0.65, (v - 0.21) / 0.18);
            let toe = Vec2::new(u / 0.91, (v - 0.69) / 0.29);
            (1.0 - heel.length_squared().min(toe.length_squared())) * 3.0
        };
        pixel[3] = (255.0 * alpha.clamp(0.0, 1.0)) as u8;
    }
    Image::new(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        pixels.to_vec(),
        TextureFormat::Rgba8Unorm,
        default(),
    )
}

fn prepare(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let quad = meshes.add(Plane3d::default().mesh().size(1.0, 1.0));
    let mut ramp = |skid| {
        let texture = images.add(mask(skid));
        std::array::from_fn(|i| {
            materials.add(StandardMaterial {
                base_color: Color::srgba(0.08, 0.10, 0.13, 0.65 * (i + 1) as f32 / LEVELS as f32),
                base_color_texture: Some(texture.clone()),
                alpha_mode: AlphaMode::Blend,
                unlit: true,
                ..default()
            })
        })
    };
    let inks = Inks {
        step: ramp(false),
        skid: ramp(true),
    };
    for index in 0..MAX_TRAIL_SLOTS {
        commands.spawn((
            Slot { index, shown: None },
            Mesh3d(quad.clone()),
            MeshMaterial3d(inks.step[0].clone()),
            NotShadowCaster,
            Visibility::Hidden,
        ));
    }
    commands.insert_resource(inks);
}

/// Half the span of the paving slope sample, about half a footprint width.
const SLOPE_SPAN_M: f32 = 0.04;
/// A street crown stays far below this grade. A curb or slab end is a step.
const STEEPEST_PAVING_GRADE: f32 = 0.2;

/// The way up from a mark: the terrain normal, or the crown of the paving.
fn surface_normal(valley: &Valley, paving: &Paving, at: Vec3) -> Vec3 {
    if at.y <= valley.ground.get_height_at(at.x, at.z) + GROUND_LIFT_M {
        return Vec3::from_array(valley.ground.get_normal_at(at.x, at.z));
    }
    let grade = |axis: Vec2| {
        let top = |offset: Vec2| paving.height(at.xz() + offset, f32::NEG_INFINITY);
        let grade = (top(axis) - top(-axis)) / (2.0 * SLOPE_SPAN_M);
        // Off the slab the height is infinite, and the mark stays level.
        if grade.abs() <= STEEPEST_PAVING_GRADE {
            grade
        } else {
            0.0
        }
    };
    Vec3::new(
        -grade(Vec2::X * SLOPE_SPAN_M),
        1.0,
        -grade(Vec2::Y * SLOPE_SPAN_M),
    )
    .normalize()
}

fn draw(
    pool: Res<TrailPool>,
    inks: Res<Inks>,
    (valley, paving): (Res<Valley>, Res<Paving>),
    mut quads: Query<(
        &mut Slot,
        &mut Transform,
        &mut MeshMaterial3d<StandardMaterial>,
        &mut Visibility,
    )>,
) {
    for (mut slot, mut pose, mut material, mut visibility) in &mut quads {
        let Some(mark) = pool.slots()[slot.index] else {
            if slot.shown.is_some() {
                slot.shown = None;
                *visibility = Visibility::Hidden;
            }
            continue;
        };
        let skid = mark.kind == TrailKind::DodgeSkid;
        if slot.shown != Some(mark.sequence) {
            slot.shown = Some(mark.sequence);
            *visibility = Visibility::Visible;
            pose.translation = mark.position;
            // Sample slope only when a slot is written.
            let normal = surface_normal(&valley, &paving, mark.position);
            pose.rotation =
                Quat::from_rotation_arc(Vec3::Y, normal) * Quat::from_rotation_y(mark.heading_rad);
            pose.scale = if skid {
                Vec3::new(0.30, 1.0, 0.85)
            } else {
                Vec3::new(0.12, 1.0, 0.26)
            };
        }
        let level = (mark.alpha * LEVELS as f32).ceil() as usize;
        let ramp = if skid { &inks.skid } else { &inks.step };
        let ink = &ramp[level.clamp(1, LEVELS) - 1];
        if material.0 != *ink {
            material.0 = ink.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

    #[test]
    fn trails_system_records_steps_and_skids_erases_in_rain_and_caps_at_128() {
        let (mut app, _, _) = scene();
        for cue in [Cue::Step, Cue::Jump, Cue::Step, Cue::Dodge] {
            app.world_mut().write_message(cue);
        }
        app.update();
        let pool = app.world().resource::<TrailPool>();
        assert_eq!(pool.active_count(), 3);
        let [left, right, skid] = [0, 1, 2].map(|i| pool.slots()[i].unwrap());
        assert_eq!(left.kind, TrailKind::FootprintLeft);
        assert_eq!(right.kind, TrailKind::FootprintRight);
        // Facing +Z, the left foot is on +X.
        assert!(left.position.x > right.position.x);
        assert_eq!(skid.kind, TrailKind::DodgeSkid);
        assert_eq!(skid.surface, TrailSurface::WetCobble);
        assert_eq!(skid.position.y, 0.1 + GROUND_LIFT_M);
        assert_eq!(visible(&mut app), 3);

        for _ in 0..MAX_TRAIL_SLOTS {
            app.world_mut().write_message(Cue::Step);
        }
        app.update();
        let pool = app.world().resource::<TrailPool>();
        assert_eq!(pool.total_recorded(), 131);
        assert_eq!(pool.active_count(), 128);
        assert_eq!(pool.iter_fifo().next().unwrap().sequence, 3);
        assert_eq!(visible(&mut app), 128);
        let time = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_secs_f32(ERASURE_RAIN_S / 2.0));
        };
        time(&mut app);
        app.update();
        let step = app
            .world()
            .resource::<TrailPool>()
            .iter_fifo()
            .next()
            .unwrap();
        assert!((step.alpha - step.initial_alpha * 0.5).abs() < 1e-5);
        time(&mut app);
        app.update();
        assert_eq!(app.world().resource::<TrailPool>().active_count(), 0);
        assert_eq!(visible(&mut app), 0);
    }

    #[test]
    fn recording_and_drawing_a_full_pool_allocate_nothing_after_startup() {
        let (mut app, _, _) = scene();
        let world = app.world_mut();
        let mut record_system = IntoSystem::into_system(record);
        let mut draw_system = IntoSystem::into_system(draw);
        record_system.initialize(world);
        draw_system.initialize(world);
        for _ in 0..MAX_TRAIL_SLOTS {
            world.write_message(Cue::Step);
        }
        record_system.run((), world).unwrap();
        draw_system.run((), world).unwrap();
        assert_eq!(
            world.resource::<TrailPool>().active_count(),
            MAX_TRAIL_SLOTS
        );
        world
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_secs(1));
        world.write_message(Cue::Dodge);
        let allocs = crate::heap::allocs(|| {
            record_system.run((), world).unwrap();
            draw_system.run((), world).unwrap();
        });
        assert_eq!(allocs, 0);
        let pool = world.resource::<TrailPool>();
        assert_eq!(pool.slots()[0].unwrap().kind, TrailKind::DodgeSkid);
        assert!(pool.slots()[1].unwrap().age_s > 0.0);
    }

    #[test]
    fn marks_tilt_with_a_crowned_street_and_stay_level_on_flat_slabs_and_edges() {
        let (mut app, _, _) = scene();
        let size = Vec2::new(4.0, 20.0);
        let mut paving = Paving::default();
        paving.crowned_slab(Vec3::new(8.0, 0.1, 8.0), size, vec![]);
        paving.slab(Vec3::new(20.0, 0.1, 8.0), Vec2::splat(4.0));
        let world = app.world_mut();
        let valley = world.resource::<Valley>();
        let normal = |x: f32| {
            let top = paving.height(Vec2::new(x, 8.0), f32::NEG_INFINITY);
            surface_normal(valley, &paving, Vec3::new(x, top + GROUND_LIFT_M, 8.0))
        };
        assert!(normal(8.0).distance(Vec3::Y) < 1e-4);
        for side in [-1.0, 1.0] {
            // y = camber * (1 - (x / half)^2) falls away from the centreline.
            let slope = 2.0 * crate::street::CROWN_CAMBER_M * 1.0 / (2.0 * 2.0);
            let up = normal(8.0 + side);
            assert!((up.x / up.y - side * slope).abs() < 1e-3, "{side} {up}");
            assert!(up.z.abs() < 1e-3);
            // A slab end is a drop, not a slope.
            assert_eq!(normal(20.0 + side * 1.99), Vec3::Y);
        }
        assert_eq!(normal(20.0), Vec3::Y);

        // The written quad lies on the camber.
        let expected = normal(8.0 + FOOT_OFFSET_M);
        world.insert_resource(paving);
        world.write_message(Cue::Step);
        app.update();
        let world = app.world_mut();
        let (_, pose) = world
            .query::<(&Slot, &Transform)>()
            .iter(world)
            .find(|(slot, _)| slot.shown.is_some())
            .unwrap();
        assert!((pose.rotation * Vec3::Y).distance(expected) < 1e-5);
        assert!(expected.x > 0.0);
    }

    fn scene() -> (App, Entity, Entity) {
        let (mut app, player, camera) = crate::exposure::test_scene();
        let mut paving = Paving::default();
        paving.slab(Vec3::new(8.0, 0.1, 8.0), Vec2::splat(4.0));
        app.insert_resource(paving)
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<StandardMaterial>>();
        register(&mut app);
        app.world_mut().resource_mut::<Sky>().0.weather = Weather::Rain;
        app.update();
        (app, player, camera)
    }

    fn visible(app: &mut App) -> usize {
        let world = app.world_mut();
        let mut slots = world.query_filtered::<&Visibility, (
            With<Slot>,
            With<Mesh3d>,
            With<MeshMaterial3d<StandardMaterial>>,
        )>();
        assert_eq!(slots.iter(world).count(), MAX_TRAIL_SLOTS);
        slots
            .iter(world)
            .filter(|v| **v == Visibility::Visible)
            .count()
    }

    #[test]
    fn trails_and_exposure_clear_cleanly_on_region_reset() {
        let (mut app, _, camera) = scene();
        app.world_mut().write_message(Cue::Step);
        app.update();
        assert_eq!(visible(&mut app), 1);
        assert_eq!(
            app.world()
                .resource::<TrailPool>()
                .wet_carryover_remaining(),
            WET_CARRYOVER_STEPS
        );
        let world = app.world_mut();
        world.write_message(Cue::Step);
        world.resource_mut::<Valley>().id.x += 1;
        world.resource_mut::<Sky>().0.time = elnath_sim::TimeOfDay::Night;
        app.update();
        assert_eq!(visible(&mut app), 0);
        let pool = app.world().resource::<TrailPool>();
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.wet_carryover_remaining(), 0);
        assert_eq!(
            app.world()
                .get::<bevy::camera::Exposure>(camera)
                .unwrap()
                .ev100,
            crate::exposure::MIN_EV100
        );
        app.world_mut().write_message(Cue::Step);
        app.update();
        assert_eq!(visible(&mut app), 1);
        assert_eq!(
            app.world().resource::<TrailPool>().slots()[0].unwrap().kind,
            TrailKind::FootprintLeft
        );
    }

    #[test]
    fn ring_wraps_deterministically_in_fifo_order_at_128_slots() {
        assert_eq!(MAX_TRAIL_SLOTS, 128);
        let mut pool = TrailPool::new();
        let total_steps = 150_usize;
        for i in 0..total_steps {
            let kind = if i % 2 == 0 {
                TrailKind::FootprintLeft
            } else {
                TrailKind::FootprintRight
            };
            let recorded =
                pool.record_step(Vec3::new(i as f32, 0.0, 0.0), 0.25, kind, TrailSurface::Mud);
            assert!(recorded.is_some());
        }

        assert_eq!(pool.active_count(), MAX_TRAIL_SLOTS);
        assert_eq!(pool.total_recorded(), total_steps as u64);
        assert_eq!(pool.slots().len(), MAX_TRAIL_SLOTS);
        assert!(pool.slots().iter().all(Option::is_some));

        let expected_first = (total_steps - MAX_TRAIL_SLOTS) as u64;
        let mut count = 0_usize;
        for (offset, mark) in pool.iter_fifo().enumerate() {
            let expected_seq = expected_first + offset as u64;
            assert_eq!(mark.sequence, expected_seq);
            assert!((mark.position.x - expected_seq as f32).abs() < 1e-5);
            count += 1;
        }
        assert_eq!(count, MAX_TRAIL_SLOTS);
    }

    #[test]
    fn wet_cobble_carries_over_for_five_steps_with_clean_alpha_decay() {
        assert_eq!(WET_CARRYOVER_STEPS, 5);
        let mut pool = TrailPool::new();

        // Step 0 on wet cobble charges 5 carry-over steps.
        let wet = pool
            .record_step(
                Vec3::ZERO,
                0.0,
                TrailKind::FootprintLeft,
                TrailSurface::WetCobble,
            )
            .unwrap();
        assert!(!wet.wet_carryover);
        assert_eq!(pool.wet_carryover_remaining(), 5);

        // Next 5 steps onto dry cobble carry over wetness with strictly decreasing alpha.
        let mut prev_alpha = wet.alpha;
        for step in 1..=5_u8 {
            let kind = if step % 2 == 1 {
                TrailKind::FootprintRight
            } else {
                TrailKind::FootprintLeft
            };
            let mark = pool
                .record_step(
                    Vec3::new(step as f32 * 0.6, 0.0, 0.0),
                    0.0,
                    kind,
                    TrailSurface::DryCobble,
                )
                .unwrap();
            assert!(
                mark.wet_carryover,
                "step {step} onto dry cobble should carry wet print"
            );
            assert!(
                mark.alpha < prev_alpha,
                "carry-over alpha must strictly decay: step {step} {} >= {prev_alpha}",
                mark.alpha
            );
            assert!(mark.alpha > base_step_alpha(TrailSurface::DryCobble));
            assert_eq!(pool.wet_carryover_remaining(), 5 - step);
            prev_alpha = mark.alpha;
        }

        // Step 6 onto dry cobble is back to baseline dry print with no wet carry-over.
        let dry = pool
            .record_step(
                Vec3::new(3.6, 0.0, 0.0),
                0.0,
                TrailKind::FootprintLeft,
                TrailSurface::DryCobble,
            )
            .unwrap();
        assert!(!dry.wet_carryover);
        assert_eq!(pool.wet_carryover_remaining(), 0);
        assert!((dry.alpha - base_step_alpha(TrailSurface::DryCobble)).abs() < 1e-6);
        assert!(dry.alpha < prev_alpha);

        // Stepping back onto wet cobble recharges carry-over onto plaster as well.
        pool.record_step(
            Vec3::new(4.2, 0.0, 0.0),
            0.0,
            TrailKind::FootprintRight,
            TrailSurface::WetCobble,
        )
        .unwrap();
        assert_eq!(pool.wet_carryover_remaining(), 5);
        let plaster = pool
            .record_step(
                Vec3::new(4.8, 0.0, 0.0),
                0.0,
                TrailKind::FootprintLeft,
                TrailSurface::Plaster,
            )
            .unwrap();
        assert!(plaster.wet_carryover);
        assert!(plaster.alpha > base_step_alpha(TrailSurface::Plaster));
        assert_eq!(pool.wet_carryover_remaining(), 4);
    }

    #[test]
    fn weather_erasure_orders_storm_faster_than_rain_faster_than_clear() {
        const {
            assert!(ERASURE_STORM_S < ERASURE_RAIN_S);
            assert!(ERASURE_RAIN_S < ERASURE_CLEAR_S);
        }
        assert_eq!(erasure_lifetime_s(Weather::Storm), 8.0);
        assert_eq!(erasure_lifetime_s(Weather::Rain), 20.0);
        assert_eq!(erasure_lifetime_s(Weather::Clear), 30.0);

        let make_pool = || {
            let mut p = TrailPool::new();
            p.record_step(
                Vec3::ZERO,
                0.0,
                TrailKind::FootprintLeft,
                TrailSurface::Snow,
            )
            .unwrap();
            p
        };

        let mut storm = make_pool();
        let mut rain = make_pool();
        let mut clear = make_pool();

        // After 4 s: all survive, and storm alpha < rain alpha < clear alpha.
        assert_eq!(storm.advance_weather_erasure(Weather::Storm, 4.0), 0);
        assert_eq!(rain.advance_weather_erasure(Weather::Rain, 4.0), 0);
        assert_eq!(clear.advance_weather_erasure(Weather::Clear, 4.0), 0);

        let a_storm = storm.iter_fifo().next().unwrap().alpha;
        let a_rain = rain.iter_fifo().next().unwrap().alpha;
        let a_clear = clear.iter_fifo().next().unwrap().alpha;
        assert!(a_storm < a_rain && a_rain < a_clear);

        // After another 4 s (8 s total): storm erased, rain & clear remain.
        assert_eq!(storm.advance_weather_erasure(Weather::Storm, 4.0), 1);
        assert_eq!(storm.active_count(), 0);
        assert_eq!(rain.advance_weather_erasure(Weather::Rain, 4.0), 0);
        assert_eq!(clear.advance_weather_erasure(Weather::Clear, 4.0), 0);

        // After another 12 s (20 s total): rain erased, clear remains.
        assert_eq!(rain.advance_weather_erasure(Weather::Rain, 12.0), 1);
        assert_eq!(rain.active_count(), 0);
        assert_eq!(clear.advance_weather_erasure(Weather::Clear, 12.0), 0);
        assert_eq!(clear.active_count(), 1);

        // After another 10 s (30 s total): clear erased.
        assert_eq!(clear.advance_weather_erasure(Weather::Clear, 10.0), 1);
        assert_eq!(clear.active_count(), 0);
    }

    #[test]
    fn mixed_weather_spends_one_footprint_budget() {
        let mut pool = TrailPool::new();
        let mark = pool
            .record_step(
                Vec3::ZERO,
                0.0,
                TrailKind::FootprintLeft,
                TrailSurface::WetCobble,
            )
            .unwrap();
        assert!((mark.initial_alpha - 0.85).abs() <= 1e-6);
        assert!((mark.alpha - 0.85).abs() <= 1e-6);
        assert!(mark.age_s.abs() <= 1e-6);

        // Each weather's share of its own lifetime spends the same quarter of the mark.
        struct Phase {
            weather: Weather,
            dt_s: f32,
            removed: usize,
            active: usize,
            expected: &'static [(f32, f32)],
        }
        let phases = [
            Phase {
                weather: Weather::Rain,
                dt_s: 5.0,
                removed: 0,
                active: 1,
                expected: &[(5.0, 0.6375)],
            },
            Phase {
                weather: Weather::Breeze,
                dt_s: 6.5,
                removed: 0,
                active: 1,
                expected: &[(11.5, 0.425)],
            },
            Phase {
                weather: Weather::Storm,
                dt_s: 2.0,
                removed: 0,
                active: 1,
                expected: &[(13.5, 0.2125)],
            },
            Phase {
                weather: Weather::Clear,
                dt_s: 7.5,
                removed: 1,
                active: 0,
                expected: &[],
            },
        ];
        for Phase {
            weather,
            dt_s,
            removed,
            active,
            expected,
        } in phases
        {
            assert_eq!(
                (
                    pool.advance_weather_erasure(weather, dt_s),
                    pool.active_count()
                ),
                (removed, active),
                "{weather:?}"
            );
            let marks: Vec<_> = pool.iter_fifo().map(|m| (m.age_s, m.alpha)).collect();
            assert_eq!(marks.len(), expected.len(), "{weather:?}");
            for ((age_s, alpha), &(want_age_s, want_alpha)) in marks.into_iter().zip(expected) {
                assert!(
                    (age_s - want_age_s).abs() <= 1e-6,
                    "{weather:?} age {age_s}"
                );
                assert!(
                    (alpha - want_alpha).abs() <= 1e-6,
                    "{weather:?} alpha {alpha}"
                );
            }
        }
    }

    #[test]
    fn dodge_skid_marks_record_across_surfaces_and_share_ring() {
        let mut pool = TrailPool::new();
        let surfaces = [
            TrailSurface::DryCobble,
            TrailSurface::WetCobble,
            TrailSurface::Mud,
            TrailSurface::Snow,
            TrailSurface::Plaster,
        ];
        for (idx, surface) in surfaces.into_iter().enumerate() {
            let skid = pool
                .record_dodge_skid(Vec3::new(idx as f32, 0.0, 1.0), 0.75, surface)
                .unwrap();
            assert_eq!(skid.kind, TrailKind::DodgeSkid);
            assert_eq!(skid.surface, surface);
            assert!(skid.alpha >= 0.55 && skid.alpha <= 1.0);
        }
        assert_eq!(pool.active_count(), surfaces.len());

        // Passing DodgeSkid via record_step routes identically.
        let via_step = pool
            .record_step(
                Vec3::new(9.0, 0.0, 1.0),
                -0.5,
                TrailKind::DodgeSkid,
                TrailSurface::DryCobble,
            )
            .unwrap();
        assert_eq!(via_step.kind, TrailKind::DodgeSkid);
        assert!(via_step.alpha > base_step_alpha(TrailSurface::DryCobble));
        assert_eq!(pool.active_count(), surfaces.len() + 1);
    }

    #[test]
    fn non_finite_positions_headings_and_dt_are_rejected_without_mutation() {
        let mut pool = TrailPool::new();
        pool.record_step(
            Vec3::ZERO,
            0.0,
            TrailKind::FootprintLeft,
            TrailSurface::WetCobble,
        )
        .unwrap();
        let expected_active = pool.active_count();
        let expected_seq = pool.total_recorded();
        let expected_wet = pool.wet_carryover_remaining();

        let bad_inputs = [
            (Vec3::new(f32::NAN, 0.0, 0.0), 0.0),
            (Vec3::new(0.0, f32::INFINITY, 0.0), 0.0),
            (Vec3::new(0.0, 0.0, f32::NEG_INFINITY), 0.0),
            (Vec3::ZERO, f32::NAN),
            (Vec3::ZERO, f32::INFINITY),
            (Vec3::ZERO, f32::NEG_INFINITY),
        ];

        for (pos, heading) in bad_inputs {
            assert!(
                pool.record_step(
                    pos,
                    heading,
                    TrailKind::FootprintRight,
                    TrailSurface::DryCobble
                )
                .is_none()
            );
            assert!(
                pool.record_dodge_skid(pos, heading, TrailSurface::Mud)
                    .is_none()
            );
        }

        assert_eq!(pool.active_count(), expected_active);
        assert_eq!(pool.total_recorded(), expected_seq);
        assert_eq!(pool.wet_carryover_remaining(), expected_wet);

        let before_alpha = pool.iter_fifo().next().unwrap().alpha;
        for bad_dt in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(pool.advance_weather_erasure(Weather::Storm, bad_dt), 0);
        }
        assert_eq!(pool.iter_fifo().next().unwrap().alpha, before_alpha);
    }

    #[test]
    fn trail_pool_hot_paths_allocate_zero_heap() {
        let mut pool = TrailPool::new();
        let surfaces = [
            TrailSurface::WetCobble,
            TrailSurface::DryCobble,
            TrailSurface::DryCobble,
            TrailSurface::Plaster,
            TrailSurface::Mud,
            TrailSurface::Snow,
        ];
        let weathers = [
            Weather::Clear,
            Weather::Breeze,
            Weather::Rain,
            Weather::Storm,
        ];

        let allocs = crate::heap::allocs(|| {
            for i in 0..320_usize {
                let surface = surfaces[i % surfaces.len()];
                let pos = Vec3::new(i as f32 * 0.5, 0.0, (i % 7) as f32);
                let heading = (i as f32) * 0.1;
                if i % 5 == 0 {
                    black_box(pool.record_dodge_skid(pos, heading, surface));
                } else {
                    let kind = if i % 2 == 0 {
                        TrailKind::FootprintLeft
                    } else {
                        TrailKind::FootprintRight
                    };
                    black_box(pool.record_step(pos, heading, kind, surface));
                }
                let erased = pool.advance_weather_erasure(weathers[i % weathers.len()], 0.25);
                let count = pool.iter_fifo().count();
                black_box((erased, count));
            }
            pool.clear();
        });
        assert_eq!(allocs, 0, "trail pool hot paths must allocate 0 heap bytes");
    }
}
