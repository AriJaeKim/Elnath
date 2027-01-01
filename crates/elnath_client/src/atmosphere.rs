//! Local effects follow the same presentation clock as the sun, including frozen QA shots.
use crate::{
    Chase, Player, RegionVisual, Valley,
    cone::{self, GaslampCone, GaslampConeUniform},
    detail::Effects,
    facade::{EAVE_M, PORCH_HOOD_BASE_Y_M},
    fade::{Pane, pane},
    room::{self, Glazing, RoomMaterial},
    scenery::{self, Shade},
    silk::RenderStyleMode,
    sound::MAX_FADE_STEP,
    svf_gi::{self, PlazaSvfGi},
    sway::{Hold, Sway},
};
use bevy::{light::NotShadowCaster, prelude::*, render::render_resource::ShaderType};
use elnath_core::{Building, BuildingKind};
use elnath_sim::{TimeOfDay, Weather, WorldClock};
use std::{
    f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU},
    time::Duration,
};

/// The clock on screen. Written only when it changes.
#[derive(Resource, PartialEq)]
pub(crate) struct Sky(pub WorldClock);

pub fn register(app: &mut App) {
    app.init_resource::<Assets<GaslampConeUniform>>()
        .init_resource::<PaneGlow>()
        .add_systems(Last, clear_pool.run_if(resource_removed::<Valley>))
        .add_systems(
            Update,
            (attach_missing_cones, illuminate, sync_room_air, glow)
                .chain()
                .after(read_sky)
                .after(ease),
        )
        .add_systems(Update, (read_sky, ease).chain().before(scenery::lighting))
        .add_systems(
            Update,
            (fade_flecks, animate)
                .after(ease)
                .after(blow)
                .after(crate::follow)
                .after(crate::qa::stage_shot),
        )
        .init_resource::<WindPreset>()
        .add_systems(PreUpdate, cycle_wind.after(bevy::input::InputSystems))
        .add_systems(
            Update,
            (blow, crate::sway::swing)
                .chain()
                .after(read_sky)
                .after(crate::qa::stage_shot)
                // Motion QA compares runs, so it keeps the fixed bias that
                // every reader falls back to without the resource.
                .run_if(not(resource_exists::<crate::motion_qa::Run>)),
        );
}

/// How the hour, the weather and the F8 style reach ground, water and trees
/// farther than 68 m from the camera, and how blue Hybrid shade is at any
/// distance. Presentation only. `Air` in world.wgsl
/// has the same layout.
#[derive(ShaderType, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Air {
    /// Sunlight left on far surfaces in rgb, colour saturation in alpha. The
    /// shader stops the dimming before a surface stands out from the haze.
    light: Vec4,
    /// Distance of full haze in metres, its strength, and how much wider the
    /// steps between painted tones get. The last lane is how far dark surfaces
    /// lean to blue slate, 0 by day and outside the Hybrid style.
    veil: Vec4,
}

/// Full haze on a clear day. Matches FAR_HAZE_M in world.wgsl and FULL_HAZE
/// in mist.wgsl.
const FAR_HAZE_M: f32 = 260.;
const FULL_HAZE: f32 = 0.94;
/// How much closer and stronger full haze gets under a closed sky.
const OVERCAST_HAZE_M: f32 = 150.;
const OVERCAST_HAZE: f32 = 0.05;
/// What a closed sky takes from the light on far surfaces, most of it red.
const OVERCAST_LIGHT: Vec3 = Vec3::new(0.82, 0.92, 1.);
/// The sun that leaves far surfaces as painted.
const NOON_LUX: f32 = 15500.;

impl Air {
    /// A clear midday in the Hybrid style.
    pub(crate) const NEUTRAL: Self = Self {
        light: Vec4::ONE,
        veil: Vec4::new(FAR_HAZE_M, FULL_HAZE, 0., 0.),
    };

    pub(crate) fn at(shade: impl Into<Shade>, style: RenderStyleMode) -> Self {
        let shade = shade.into();
        let cloud = shade.cloud;
        let (_, _, lux) = scenery::palette(shade);
        // The fog tint already darkens the scene. The root keeps far ridges
        // readable at night instead of darkening them twice.
        let light = Vec3::ONE.lerp(OVERCAST_LIGHT, cloud) * (lux / NOON_LUX).sqrt();
        // Saturation, haze distance and tone steps. No style pushes the haze
        // out, because the drawn world ends just inside FAR_HAZE_M.
        let (saturation, reach, soft, slate) = match style {
            RenderStyleMode::Hybrid => (1., 1., 0., scenery::slate_shadow(shade.time)),
            RenderStyleMode::Endfield => (0.86, 0.8, 0.16, 0.),
            RenderStyleMode::Zzz => (1.15, 1., -0.012, 0.),
        };
        Self {
            light: light.clamp(Vec3::ZERO, Vec3::ONE).extend(saturation),
            veil: Vec4::new(
                (FAR_HAZE_M - OVERCAST_HAZE_M * cloud) * reach,
                FULL_HAZE + OVERCAST_HAZE * cloud,
                soft,
                slate,
            ),
        }
    }

    /// Rust copy of `layered_mist` in mist.wgsl with this air's far haze: the
    /// share of haze over a world surface `distance_m` from the camera.
    #[cfg(test)]
    pub(crate) fn veil_at(self, distance_m: f32) -> f32 {
        use haze_curve::*;
        let past_start_m = (distance_m.min(NEAR_HAZE_M) - HAZE_START_M).max(0.);
        let near = FULL_HAZE * (1. - (-HAZE_PER_M2 * past_start_m.powi(2)).exp());
        if distance_m <= NEAR_HAZE_M {
            return near;
        }
        let slope_per_m = 2. * HAZE_PER_M2 * (NEAR_HAZE_M - HAZE_START_M) * (FULL_HAZE - near);
        let left = 1. - ((distance_m - NEAR_HAZE_M) / HAZE_KNEE_M).min(1.);
        let knee = slope_per_m * HAZE_KNEE_M / 3. * (1. - left.powi(3));
        let t = ((distance_m - NEAR_HAZE_M) / (self.veil.x - NEAR_HAZE_M)).clamp(0., 1.);
        (near + knee).lerp(self.veil.y, t * t * (3. - 2. * t))
    }
}

/// The constants of mist.wgsl, for the Rust copy in [`Air::veil_at`].
#[cfg(test)]
pub(crate) mod haze_curve {
    pub(crate) const NEAR_HAZE_M: f32 = 68.;
    pub(crate) const HAZE_START_M: f32 = 6.;
    pub(crate) const HAZE_PER_M2: f32 = 0.00044;
    pub(crate) const HAZE_KNEE_M: f32 = 16.;
}

/// Wind for cloth, springs and swaying scenery. Presentation only: it is rebuilt from
/// the weather every frame and never reaches the simulation, saves or replay.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct EnvironmentWind {
    /// Horizontal air velocity in m/s.
    pub velocity: Vec3,
    /// Wind push plus the constant downward settling of hair, in m/s^2.
    pub acceleration: Vec3,
}

/// Linear drag that turns air speed into acceleration, in 1/s.
const WIND_DRAG_PER_S: f32 = 0.6;
const SETTLE_MPS2: f32 = -1.2;
pub(crate) const MAX_WIND_MPS: f32 = 10.;
/// Every gust and veer cycle divides this, so wrapping the clock is seamless.
const GUST_WRAP_S: f64 = 120.;
const WIND_EASE_S: f32 = 1.5;
/// The ease ends this close to its goal. Otherwise calm air never quite stills.
const WIND_EASED_MPS: f32 = 0.01;

impl Default for EnvironmentWind {
    /// The fixed bias the spring limits were tuned with.
    fn default() -> Self {
        let acceleration = Vec3::new(0.75, SETTLE_MPS2, 0.35);
        Self {
            velocity: acceleration.with_y(0.) / WIND_DRAG_PER_S,
            acceleration,
        }
    }
}

impl EnvironmentWind {
    /// Horizontal push in m/s^2, for solvers that already apply gravity.
    pub(crate) fn push(&self) -> Vec3 {
        self.acceleration.with_y(0.)
    }

    fn sample(level: WindLevel, elapsed_s: f64) -> Self {
        let turn = (elapsed_s.rem_euclid(GUST_WRAP_S) / GUST_WRAP_S) as f32 * TAU;
        let turn = if turn.is_finite() { turn } else { 0. };
        // 13, 5 and 2 second waves. The weights sum to one.
        let gust = 0.5 * (9. * turn).sin()
            + 0.3 * (23. * turn + 1.3).sin()
            + 0.2 * (53. * turn + 4.1).sin();
        let veer = 0.3 * (5. * turn + 2.).sin();
        let speed = (level.mean_mps * (1. + level.gust * gust)).clamp(0., MAX_WIND_MPS);
        let heading = Self::default().velocity.normalize();
        let velocity = Quat::from_rotation_y(veer) * heading * speed;
        Self {
            velocity,
            acceleration: velocity * WIND_DRAG_PER_S + Vec3::Y * SETTLE_MPS2,
        }
    }
}

/// Mean air speed and the fraction of it that gusts add or remove.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WindLevel {
    mean_mps: f32,
    gust: f32,
}

impl WindLevel {
    fn new(mean_mps: f32, gust: f32) -> Self {
        Self { mean_mps, gust }
    }

    fn of(weather: Weather) -> Self {
        match weather {
            Weather::Clear => Self::new(1.2, 0.2),
            Weather::Breeze => Self::new(2.6, 0.3),
            Weather::Rain => Self::new(4.2, 0.35),
            Weather::Storm => Self::new(6.5, 0.4),
        }
    }

    fn toward(self, goal: Self, dt_s: f32) -> Self {
        if (goal.mean_mps - self.mean_mps).abs() < WIND_EASED_MPS {
            return goal;
        }
        let k = 1. - (-dt_s.max(0.) / WIND_EASE_S).exp();
        Self {
            mean_mps: self.mean_mps + (goal.mean_mps - self.mean_mps) * k,
            gust: self.gust + (goal.gust - self.gust) * k,
        }
    }
}

/// F7 previews a wind without changing the weather.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum WindPreset {
    #[default]
    Weather,
    Calm,
    Breeze,
    Gale,
}

impl WindPreset {
    fn next(self) -> Self {
        match self {
            Self::Weather => Self::Calm,
            Self::Calm => Self::Breeze,
            Self::Breeze => Self::Gale,
            Self::Gale => Self::Weather,
        }
    }

    fn level(self, weather: Weather) -> WindLevel {
        match self {
            Self::Weather => WindLevel::of(weather),
            Self::Calm => WindLevel::new(0., 0.),
            Self::Breeze => WindLevel::of(Weather::Breeze),
            Self::Gale => WindLevel::of(Weather::Storm),
        }
    }
}

fn cycle_wind(keys: Res<ButtonInput<KeyCode>>, mut preset: ResMut<WindPreset>) {
    if keys.just_pressed(KeyCode::F7) {
        *preset = preset.next();
        info!("Wind preview: {:?}", *preset);
    }
}

fn blow(
    mut commands: Commands,
    sky: Res<Sky>,
    time: Res<Time>,
    preset: Res<WindPreset>,
    suite: Option<Res<crate::qa::Suite>>,
    mut level: Local<Option<WindLevel>>,
    wind: Option<ResMut<EnvironmentWind>>,
) {
    let goal = preset.level(sky.0.weather);
    // Captures freeze time, so they take each weather's wind at once.
    let now = match *level {
        Some(old) if suite.is_none() => old.toward(goal, time.delta_secs()),
        _ => goal,
    };
    *level = Some(now);
    let next = EnvironmentWind::sample(now, time.elapsed_secs_f64());
    match wind {
        Some(mut wind) => _ = wind.set_if_neq(next),
        None => commands.insert_resource(next),
    }
}

pub(crate) fn read_sky(
    mut commands: Commands,
    suite: Option<Res<crate::qa::Suite>>,
    journal: Option<Res<crate::RegionJournal>>,
    snapshot: Option<Res<crate::online::Snapshot>>,
    sky: Option<ResMut<Sky>>,
) {
    let mut clock = snapshot
        .as_ref()
        .map_or_else(|| journal.unwrap().sim().clock(), |s| s.clock());
    if let Some(suite) = suite {
        (clock.time, clock.weather) = suite.lighting();
    }
    match sky {
        Some(mut sky) => _ = sky.set_if_neq(Sky(clock)),
        None => commands.insert_resource(Sky(clock)),
    }
}

/// How long the light, the rain and wet paving take to reach a new weather.
/// The weather loops in sound.rs need at most 1.79 s, so they finish together.
const WEATHER_EASE: Duration = Duration::from_millis(1800);

/// A weather change on its way across the sky.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Front {
    /// What the weather looked like when the change began, and now.
    from: Shade,
    now: Shade,
    to: Weather,
    passed: Duration,
}

impl Front {
    fn settled(clock: WorldClock) -> Self {
        let goal = clock.into();
        Self {
            from: goal,
            now: goal,
            to: clock.weather,
            passed: WEATHER_EASE,
        }
    }

    /// A weather that turns again before the ease ends starts from what is on
    /// screen. A stalled frame counts as 50 ms, like the sound crossfade.
    fn advance(&mut self, clock: WorldClock, elapsed: Duration) {
        if self.to != clock.weather {
            self.from = self.now;
            self.to = clock.weather;
            self.passed = Duration::ZERO;
        }
        self.passed = (self.passed + elapsed.min(MAX_FADE_STEP)).min(WEATHER_EASE);
        if self.passed == WEATHER_EASE {
            // Exactly the settled values, so nothing drifts or keeps uploading.
            *self = Self::settled(clock);
        } else {
            let t = self.passed.div_duration_f32(WEATHER_EASE);
            self.now = self.from.toward(clock.into(), t * t * (3. - 2. * t));
        }
    }
}

type Captures<'w> = (
    Option<Res<'w, crate::qa::Suite>>,
    Option<Res<'w, crate::motion_qa::Run>>,
    Option<Res<'w, crate::smoke::Capture>>,
);

fn live(captures: &Captures) -> bool {
    matches!(captures, (None, None, None))
}

/// Turns the clock into the light on screen. Only the weather eases. The hour
/// applies at once, and every hidden capture shows its weather at once.
/// `Shade` changes only while something on screen does.
pub(crate) fn ease(
    mut commands: Commands,
    sky: Res<Sky>,
    time: Res<Time>,
    captures: Captures,
    shade: Option<ResMut<Shade>>,
    mut front: Local<Option<Front>>,
) {
    let clock = sky.0;
    let now = match *front {
        Some(mut front) if live(&captures) => {
            front.advance(clock, time.delta());
            front
        }
        _ => Front::settled(clock),
    };
    *front = Some(now);
    let next = now.now;
    match shade {
        Some(mut shade) => _ = shade.set_if_neq(next),
        None => commands.insert_resource(next),
    }
}

const DROPS: usize = 560;
const MOTES: usize = 86;
const EXTENT_M: f32 = 16.;
/// The fall of a drop along Z when no wind resource runs.
const RAIN_DRIFT_Z_MPS: f32 = 0.42;
/// The last pool slots show splash fans in place of streaks.
const SPLASH_FANS: usize = 32;
const SPLASH_SPOKES: usize = 4;
const SPLASH_FIRST: usize = DROPS - SPLASH_FANS * SPLASH_SPOKES;
/// Fans land in a square of this side around the traveler.
const SPLASH_FIELD_M: f32 = 11.;
/// Time between the impacts of one fan, and how long each shows.
const SPLASH_PERIOD_S: f32 = 0.32;
const SPLASH_LIFE_S: f32 = 0.18;
const SPLASH_REACH_M: f32 = 0.16;
const SPLASH_RISE_M: f32 = 0.09;
/// Keeps droplets above the paving laid on the terrain.
const SPLASH_LIFT_M: f32 = 0.04;
const SPLASH_SIZE_M: Vec3 = Vec3::new(0.018, 0.07, 0.018);

/// One droplet of a splash fan.
struct Spray {
    hit: Vec3,
    point: Vec3,
    direction: Vec3,
    fade: f32,
}

/// A value in [0, 1) that depends on the two keys alone.
fn scatter(a: u32, b: u32) -> f32 {
    let mut x = a.wrapping_mul(0x9e37_79b9) ^ b.wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 16)).wrapping_mul(0x7feb_352d);
    x = (x ^ (x >> 15)).wrapping_mul(0x846c_a68b);
    ((x ^ (x >> 16)) >> 8) as f32 / 16777216.
}

/// The droplet of pool slot `slot` at time `t`, or `None` between impacts.
/// Impacts stay where they landed while the traveler walks.
fn spray(slot: usize, t: f32, anchor: Vec3, ground: impl Fn(Vec2) -> f32) -> Option<Spray> {
    let fan = (slot / SPLASH_SPOKES) as u32;
    let spoke = (slot % SPLASH_SPOKES) as f32;
    let beat = t / SPLASH_PERIOD_S + scatter(fan, 0);
    let turn = beat.floor();
    let age = (beat - turn) * SPLASH_PERIOD_S / SPLASH_LIFE_S;
    if !(0. ..1.).contains(&age) {
        return None;
    }
    let key = (turn as u32).wrapping_mul(2);
    let seed = Vec2::new(
        scatter(fan, key.wrapping_add(1)),
        scatter(fan, key.wrapping_add(2)),
    );
    let low = anchor.xz() - Vec2::splat(0.5 * SPLASH_FIELD_M);
    let xz = low + (seed * SPLASH_FIELD_M - low).rem_euclid(Vec2::splat(SPLASH_FIELD_M));
    let hit = Vec3::new(xz.x, ground(xz) + SPLASH_LIFT_M, xz.y);
    let (sin, cos) = (TAU * (spoke + seed.x) / SPLASH_SPOKES as f32).sin_cos();
    let out = Vec3::new(cos, 0., sin) * SPLASH_REACH_M;
    Some(Spray {
        hit,
        point: hit + out * age + Vec3::Y * (SPLASH_RISE_M * 4. * age * (1. - age)),
        direction: (out + Vec3::Y * (SPLASH_RISE_M * 4. * (1. - 2. * age))).normalize(),
        fade: 1. - age,
    })
}
/// Flecks at full strength. `fade_flecks` scales only the alpha.
const RAIN: LinearRgba = LinearRgba::new(0.62, 0.87, 1.3, 0.44);
const GOLD: LinearRgba = LinearRgba::new(2.4, 1.65, 0.46, 0.82);
const ROSE: LinearRgba = LinearRgba::new(1.9, 0.62, 0.59, 0.9);
const FIREFLY: LinearRgba = LinearRgba::new(2.1, 3.8, 0.55, 0.95);
const FIREFLY_SIZE_M: f32 = 0.045;
/// Glow of the lantern organ between flashes, as a share of a full flash.
const FIREFLY_EMBER: f32 = 0.18;

/// Which gold motes become fireflies after dusk. Petals keep falling.
fn lights_up(index: usize) -> bool {
    index < MOTES && index % 3 == 1
}

/// Shares of the day mote and of the firefly in one slot, `night` of the way
/// into dusk. One is gone before the other starts, and rain takes both.
fn firefly_shares(night: f32, rain: f32) -> (f32, f32) {
    let (day, lit) = swap(night);
    let calm = swap(rain).0;
    (day * calm, lit * calm)
}

/// Height above the ground and glow of one firefly, both from the clock alone.
/// Each keeps its own beat: a quick flash, a slower decay, then the ember.
fn firefly(seed: Vec3, t: f32) -> (f32, f32) {
    let hover = 0.35 + 1.25 * seed.y + 0.18 * (t * (0.6 + seed.x) + seed.z * TAU).sin();
    let beat = (t / (1.7 + 1.6 * seed.z) + seed.x).rem_euclid(1.);
    let flash = smooth(0., 0.07, beat) * (1. - smooth(0.12, 0.42, beat));
    (hover, FIREFLY_EMBER + (1. - FIREFLY_EMBER) * flash)
}

fn smooth(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[derive(Component)]
pub(crate) struct Particle {
    seed: Vec3,
    index: usize,
}

#[derive(Component)]
pub(crate) struct Lantern(f32);

/// Marks a [`Lantern`] entity that already owns a child [`GaslampCone`] mesh.
#[derive(Component)]
struct ConeAttached;

fn shelter_gain_at(plaza_svf: &PlazaSvfGi, valley: Option<&Valley>, pos: Vec3) -> f32 {
    let ground_y = valley.map_or(0.0, |v| v.ground.get_height_at(pos.x, pos.z));
    let sample = plaza_svf.sample_world_xyz(pos, ground_y, plaza_svf.eave_height_m());
    svf_gi::lantern_shelter_gain(sample)
}

/// Victorian amber gaslamp tint, reach and extra nocturnal punch at night.
pub(crate) const GASLAMP_COLOR: Color = Color::srgb(1.0, 0.66, 0.30);
const GASLAMP_RANGE_M: f32 = 9.5;
const GASLAMP_RADIUS_M: f32 = 0.24;
const NIGHT_LAMP_GAIN: f32 = 1.25;

/// Half-length clearance (m) so rain streaks do not poke through roof undersides.
const RAIN_OCCLUDE_MARGIN_M: f32 = 0.25;
/// Front porch hood overhang past the doorway wall (m), matching `facade::door`.
pub(crate) const PORCH_HOOD_HALF_W_M: f32 = 0.9;
pub(crate) const PORCH_HOOD_DEPTH_M: f32 = 0.755;
const PORCH_HOOD_TOP_M: f32 = 2.46;
const SHELTER_CELL_M: f32 = 4.;
const SHELTER_MAX_GRID_DIM: u32 = 64;
const SHELTER_PAD_M: f32 = 0.001;
/// The pitched roof breaks at this share of the eave-to-eave width from the
/// ridge, this high between eave and peak. Matches `facade::roof`.
const ROOF_BREAK_U: f32 = 0.31;
const ROOF_BREAK_RISE: f32 = 0.24;
/// A clipped streak stops this far short of the roof, and vanishes when less
/// than the minimum is left.
const STREAK_CLIP_GAP_M: f32 = 0.001;
const STREAK_MIN_M: f32 = 0.02;
/// Texel size and side of the rain exposure mask over one 128 m region.
/// `RAIN_MASK_CELL_M` matches masonry.wesl.
pub(crate) const RAIN_MASK_CELL_M: f32 = 0.0625;
pub(crate) const RAIN_MASK_SIDE: usize = 2048;

/// Precomputed axis-aligned roof and porch shelter volume for one building.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RoofFootprint {
    pub(crate) center_xz: Vec2,
    pub(crate) half_xz: Vec2,
    pub(crate) base_y: f32,
    pub(crate) eave_y: f32,
    pub(crate) peak_y: f32,
    pub(crate) front_wall_z: f32,
}

impl RoofFootprint {
    pub(crate) fn from_building(building: &Building) -> Self {
        let [w, peak, d] = building.size_mm.map(|mm| mm as f32 / 1000.);
        let base = Vec3::from_array(building.base.metres());
        let wall_h: f32 = building
            .layers
            .iter()
            .filter(|layer| !matches!(layer.mesh.as_str(), "thatched_gable" | "tile_roof"))
            .map(|layer| layer.height_mm as f32 / 1000.)
            .sum();
        let eave_h = if wall_h > 0. { wall_h.min(peak) } else { peak };
        Self {
            center_xz: base.xz(),
            half_xz: Vec2::new(w * 0.5 + EAVE_M, d * 0.5 + EAVE_M),
            base_y: base.y,
            eave_y: base.y + eave_h,
            peak_y: base.y + peak,
            front_wall_z: base.z + d * 0.5,
        }
    }

    /// Pad the broad phase only. The hood can extend past the front eave.
    fn shelter_bounds(&self) -> (Vec2, Vec2) {
        let half = self.half_xz.with_x(self.half_xz.x.max(PORCH_HOOD_HALF_W_M));
        let mut high = self.center_xz + half;
        high.y = high.y.max(self.front_wall_z + PORCH_HOOD_DEPTH_M);
        (self.center_xz - half - SHELTER_PAD_M, high + SHELTER_PAD_M)
    }

    /// True when `point` lies beneath this building's pitched roof, eaves or
    /// front porch hood and should not receive falling rain particles.
    pub(crate) fn occludes(&self, point: Vec3) -> bool {
        if point.y > self.peak_y + RAIN_OCCLUDE_MARGIN_M {
            return false;
        }
        let dx = (point.x - self.center_xz.x).abs();
        let dz = (point.z - self.center_xz.y).abs();
        if dx <= self.half_xz.x && dz <= self.half_xz.y {
            // Swept gable profile matching `facade::roof`: ridge at 0, break at 0.31, eave at 0.5.
            let u = (dx / (2. * self.half_xz.x).max(1e-4)).clamp(0., 0.5);
            let frac = if u <= ROOF_BREAK_U {
                1. - (1. - ROOF_BREAK_RISE) * (u / ROOF_BREAK_U)
            } else {
                ROOF_BREAK_RISE * (0.5 - u) / (0.5 - ROOF_BREAK_U)
            };
            let roof_y = self.eave_y + frac * (self.peak_y - self.eave_y);
            if point.y <= roof_y + RAIN_OCCLUDE_MARGIN_M {
                return true;
            }
        }
        // Front doorway porch hood on +Z.
        dx <= PORCH_HOOD_HALF_W_M
            && point.z >= self.front_wall_z
            && point.z <= self.front_wall_z + PORCH_HOOD_DEPTH_M
            && point.y <= self.base_y + PORCH_HOOD_TOP_M + RAIN_OCCLUDE_MARGIN_M
    }

    /// Share of the way from `from` to `to` at which the segment first enters
    /// the volume of [`Self::occludes`], or `None` when it stays clear.
    pub(crate) fn first_hit(&self, from: Vec3, to: Vec3) -> Option<f32> {
        let a = from - Vec3::new(self.center_xz.x, 0., self.center_xz.y);
        let b = to - Vec3::new(self.center_xz.x, 0., self.center_xz.y);
        let half = self.half_xz;
        let rise = self.peak_y - self.eave_y;
        let width = (2. * half.x).max(1e-4);
        // The gable is the union of two convex prisms, one under each pitch:
        // height at the ridge and fall per metre to either side.
        let upper = (1., (1. - ROOF_BREAK_RISE) / ROOF_BREAK_U);
        let lower_fall = ROOF_BREAK_RISE / (0.5 - ROOF_BREAK_U);
        let gable = [upper, (0.5 * lower_fall, lower_fall)].map(|(ridge, fall)| {
            let top = self.eave_y + ridge * rise + RAIN_OCCLUDE_MARGIN_M;
            let fall = fall * rise / width;
            segment_entry([a, b].map(|p| {
                [
                    half.x - p.x,
                    half.x + p.x,
                    half.y - p.z,
                    half.y + p.z,
                    top - fall * p.x - p.y,
                    top + fall * p.x - p.y,
                ]
            }))
        });
        let front = self.front_wall_z - self.center_xz.y;
        let porch = segment_entry([a, b].map(|p| {
            [
                PORCH_HOOD_HALF_W_M - p.x,
                PORCH_HOOD_HALF_W_M + p.x,
                p.z - front,
                front + PORCH_HOOD_DEPTH_M - p.z,
                self.base_y + PORCH_HOOD_TOP_M + RAIN_OCCLUDE_MARGIN_M - p.y,
            ]
        }));
        gable.into_iter().chain([porch]).flatten().reduce(f32::min)
    }
}

/// Where a segment enters a convex volume. `planes` holds the signed distances
/// of both ends to each face, positive inside.
fn segment_entry<const N: usize>(planes: [[f32; N]; 2]) -> Option<f32> {
    let (mut enter, mut leave) = (0_f32, 1_f32);
    for (a, b) in planes[0].into_iter().zip(planes[1]) {
        if a < 0. && b < 0. {
            return None;
        }
        if a < 0. {
            enter = enter.max(a / (a - b));
        } else if b < 0. {
            leave = leave.min(a / (a - b));
        }
    }
    (enter <= leave).then_some(enter)
}

/// Cuts a streak of `length` centred on `point` where it first meets a roof.
/// Returns its new centre and length, or `None` when nothing of it is clear.
fn clip_streak<'a>(
    roofs: impl Iterator<Item = &'a RoofFootprint>,
    point: Vec3,
    direction: Vec3,
    length: f32,
) -> Option<(Vec3, f32)> {
    let from = point - direction * (0.5 * length);
    let to = from + direction * length;
    let Some(hit) = roofs
        .filter_map(|roof| roof.first_hit(from, to))
        .reduce(f32::min)
    else {
        return Some((point, length));
    };
    let clear = length * hit - STREAK_CLIP_GAP_M;
    (clear > STREAK_MIN_M).then(|| (from + direction * (0.5 * clear), clear))
}

/// Where rain lands in one region, row by row along Z. A texel holds 0 under
/// open sky, else the height in centimetres below which a roof, eave or porch
/// keeps it dry. A texel that any sheltered ground touches counts as covered.
pub(crate) fn bake_rain_mask(buildings: &[Building]) -> Vec<u16> {
    let mut mask = vec![0_u16; RAIN_MASK_SIDE * RAIN_MASK_SIDE];
    // All four bilinear taps must be dry inside the footprint. Stamp texel
    // centres within one cell of each edge. The last nonzero contribution
    // then ends at most two cells (0.125 m) beyond that edge.
    let mut stamp = |low: Vec2, high: Vec2, height_m: f32| {
        let first = (low / RAIN_MASK_CELL_M - 1.5)
            .ceil()
            .as_ivec2()
            .max(IVec2::ZERO);
        let last = (high / RAIN_MASK_CELL_M + 0.5)
            .floor()
            .as_ivec2()
            .min(IVec2::splat(RAIN_MASK_SIDE as i32 - 1));
        let cm = (height_m * 100.).round().max(1.) as u16;
        for z in first.y..=last.y {
            for x in first.x..=last.x {
                let texel = &mut mask[z as usize * RAIN_MASK_SIDE + x as usize];
                *texel = (*texel).max(cm);
            }
        }
    };
    for roof in buildings.iter().map(RoofFootprint::from_building) {
        stamp(
            roof.center_xz - roof.half_xz,
            roof.center_xz + roof.half_xz,
            roof.eave_y,
        );
        stamp(
            Vec2::new(roof.center_xz.x - PORCH_HOOD_HALF_W_M, roof.front_wall_z),
            Vec2::new(
                roof.center_xz.x + PORCH_HOOD_HALF_W_M,
                roof.front_wall_z + PORCH_HOOD_DEPTH_M,
            ),
            roof.base_y + PORCH_HOOD_BASE_Y_M,
        );
    }
    mask
}

/// Region-local XZ index. Each cell owns one contiguous run of roof IDs.
/// A point visits just one cell, so it never needs to deduplicate candidates.
#[derive(Resource, Default)]
struct ShelterGrid {
    roofs: Vec<RoofFootprint>,
    low: Vec2,
    high: Vec2,
    inv_cell: Vec2,
    dims: UVec2,
    max_occlude_y: f32,
    offsets: Vec<usize>,
    ids: Vec<usize>,
}

impl ShelterGrid {
    fn bake(roofs: Vec<RoofFootprint>) -> Self {
        if roofs.is_empty() {
            return Self::default();
        }
        let mut low = Vec2::splat(f32::INFINITY);
        let mut high = Vec2::splat(f32::NEG_INFINITY);
        let mut max_occlude_y = f32::NEG_INFINITY;
        for roof in &roofs {
            let (min, max) = roof.shelter_bounds();
            low = low.min(min);
            high = high.max(max);
            max_occlude_y = max_occlude_y.max(roof.peak_y + RAIN_OCCLUDE_MARGIN_M);
        }
        // Widen cells on long axes instead of clipping distant roofs.
        let span = high - low;
        let dims = (span / SHELTER_CELL_M)
            .ceil()
            .as_uvec2()
            .clamp(UVec2::ONE, UVec2::splat(SHELTER_MAX_GRID_DIM));
        let inv_cell = (span / SHELTER_MAX_GRID_DIM as f32)
            .max(Vec2::splat(SHELTER_CELL_M))
            .recip();
        let mut grid = Self {
            roofs,
            low,
            high,
            inv_cell,
            dims,
            max_occlude_y,
            ..default()
        };
        let cell_count = (dims.x * dims.y) as usize;
        let mut offsets = vec![0; cell_count + 1];
        for roof in &grid.roofs {
            for cell in grid.cells(roof) {
                offsets[cell] += 1;
            }
        }
        // Prefix sums are exclusive ends. Fill backwards to turn them into
        // starts in place, retaining input order and the final sentinel.
        for i in 1..offsets.len() {
            offsets[i] += offsets[i - 1];
        }
        let mut ids = vec![0; offsets[cell_count]];
        for (id, roof) in grid.roofs.iter().enumerate().rev() {
            for cell in grid.cells(roof) {
                offsets[cell] -= 1;
                ids[offsets[cell]] = id;
            }
        }
        grid.offsets = offsets;
        grid.ids = ids;
        grid
    }

    fn cell(&self, xz: Vec2) -> UVec2 {
        ((xz - self.low) * self.inv_cell)
            .as_uvec2()
            .min(self.dims - UVec2::ONE)
    }

    fn cells(&self, roof: &RoofFootprint) -> impl Iterator<Item = usize> {
        let (low, high) = roof.shelter_bounds();
        let (a, b) = (self.cell(low), self.cell(high));
        (a.y..=b.y).flat_map(move |z| (a.x..=b.x).map(move |x| (z * self.dims.x + x) as usize))
    }

    fn candidates(&self, point: Vec3) -> impl Iterator<Item = &RoofFootprint> {
        let xz = point.xz();
        let ids = if self.roofs.is_empty()
            || point.y > self.max_occlude_y
            || !xz.cmpge(self.low).all()
            || !xz.cmple(self.high).all()
        {
            &[][..]
        } else {
            let cell = self.cell(xz);
            let i = (cell.y * self.dims.x + cell.x) as usize;
            &self.ids[self.offsets[i]..self.offsets[i + 1]]
        };
        ids.iter().map(|&id| &self.roofs[id])
    }

    /// Roofs in every cell that a short segment passes over. One can repeat.
    fn along(&self, from: Vec3, to: Vec3) -> impl Iterator<Item = &RoofFootprint> {
        let (low, high) = (from.xz().min(to.xz()), from.xz().max(to.xz()));
        let outside = self.roofs.is_empty()
            || from.y.min(to.y) > self.max_occlude_y
            || !high.cmpge(self.low).all()
            || !low.cmple(self.high).all();
        let (a, b) = if outside {
            (UVec2::ONE, UVec2::ZERO)
        } else {
            (self.cell(low), self.cell(high))
        };
        (a.y..=b.y)
            .flat_map(move |z| (a.x..=b.x).map(move |x| (z * self.dims.x + x) as usize))
            .flat_map(|i| &self.ids[self.offsets[i]..self.offsets[i + 1]])
            .map(|&id| &self.roofs[id])
    }

    fn clip(&self, point: Vec3, direction: Vec3, length: f32) -> Option<(Vec3, f32)> {
        let reach = direction * (0.5 * length);
        clip_streak(
            self.along(point - reach, point + reach),
            point,
            direction,
            length,
        )
    }

    fn covers(&self, point: Vec3) -> bool {
        self.candidates(point).any(|roof| roof.occludes(point))
    }
}

/// A shadowless street light that `illuminate` raises to `lumens` at dusk.
pub(crate) fn lantern(lumens: f32) -> impl Bundle {
    (
        Lantern(lumens),
        PointLight {
            color: GASLAMP_COLOR,
            intensity: 0.,
            range: GASLAMP_RANGE_M,
            radius: GASLAMP_RADIUS_M,
            ..default()
        },
    )
}

pub(crate) const STREET_LUMENS: f32 = 4300.;
pub(crate) const FORGE_LUMENS: f32 = 6400.;

/// Post feet and lumens of the plaza and forge lamps. The arm points along +Z.
pub(crate) fn lamp_sites(valley: &Valley, centre: Vec3) -> Vec<(Transform, f32)> {
    let plaza = [-1., 1.].map(|side| {
        let xz = centre.xz() + Vec2::new(3., 2.6) * side;
        // Each arm reaches back toward the plaza.
        let foot = Transform::from_translation(valley.point(xz))
            .with_rotation(Quat::from_rotation_y(-side * FRAC_PI_2));
        (foot, STREET_LUMENS)
    });
    let forges = valley
        .houses
        .iter()
        .filter(|house| house.kind == BuildingKind::Forge)
        .map(|house| {
            let [width, _, depth] = house.size_mm.map(|mm| mm as f32 / 1000.);
            let porch = Vec3::new(width * 0.32, 0., depth * 0.5 + FORGE_POST_M);
            let foot = Vec3::from_array(house.base.metres()) + porch;
            (Transform::from_translation(foot), FORGE_LUMENS)
        });
    plaza.into_iter().chain(forges).collect()
}

/// Forge posts stand this far from the wall, just outside the eave.
const FORGE_POST_M: f32 = 0.75;
/// The hook, from the foot of the post.
const HOOK_M: Vec3 = Vec3::new(0., 3.13, 0.58);
/// Centre of the paper box, and of its light.
pub(crate) const PAPER_M: Vec3 = Vec3::new(0., 2.66, HOOK_M.z);

/// One cube of a lamp, posed from the foot of its post.
struct LampPart {
    pose: Transform,
    paper: bool,
    /// Swings from the hook. The rest is the standing frame.
    hangs: bool,
}

fn lamp_parts() -> [LampPart; 7] {
    let part = |hangs, at, [x, y, z]: [f32; 3]| LampPart {
        pose: Transform::from_translation(at).with_scale(Vec3::new(x, y, z)),
        paper: false,
        hangs,
    };
    let hung = |y: f32, size| part(true, HOOK_M.with_y(y), size);
    let mut brace = part(false, Vec3::new(0., 3., 0.17), [0.045, 0.045, 0.42]);
    brace.pose.rotation = Quat::from_rotation_x(-FRAC_PI_4);
    let mut paper = hung(PAPER_M.y, [0.3, 0.44, 0.3]);
    paper.paper = true;
    [
        part(false, Vec3::Y * 1.58, [0.095, 3.26, 0.095]),
        part(false, Vec3::new(0., 3.17, 0.33), [0.06, 0.06, 0.66]),
        brace,
        hung(3.06, [0.025, 0.16, 0.025]),
        hung(2.93, [0.46, 0.1, 0.46]),
        paper,
        hung(2.41, [0.38, 0.06, 0.38]),
    ]
}

#[derive(Resource, Clone)]
pub(crate) struct Palette {
    rain: Handle<StandardMaterial>,
    gold: Handle<StandardMaterial>,
    rose: Handle<StandardMaterial>,
    firefly: Handle<StandardMaterial>,
    paper: Handle<Pane>,
    room: Option<Handle<RoomMaterial>>,
    cone_mesh: Handle<Mesh>,
    cube: Handle<Mesh>,
    frame: Handle<StandardMaterial>,
}

/// Replacing Valley during a crossing keeps the pool. Removing it ends
/// the scene and releases the session handles and the return-trip cache.
fn clear_pool(mut commands: Commands, particles: Query<Entity, With<Particle>>) {
    for entity in &particles {
        commands.entity(entity).despawn();
    }
    commands.remove_resource::<Palette>();
    commands.remove_resource::<ShelterGrid>();
    commands.remove_resource::<crate::PreviousRegion>();
    commands.remove_resource::<PlazaSvfGi>();
}

/// Flecks are positioned from the player and clock each frame. Their seeds,
/// meshes and pigments belong to the session, independent of any one valley.
fn spawn_pool(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    (materials, panes): (&mut Assets<StandardMaterial>, &mut Assets<Pane>),
) -> Palette {
    let mut pigment = |color: LinearRgba| {
        materials.add(StandardMaterial {
            base_color: color.into(),
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            ..default()
        })
    };
    let cone_mesh = meshes.add(cone::cone_volume_mesh(cone::CONE_RADIUS_M));
    let palette = Palette {
        rain: pigment(RAIN),
        gold: pigment(GOLD),
        rose: pigment(ROSE),
        firefly: pigment(FIREFLY),
        paper: panes.add(pane(StandardMaterial {
            base_color: Color::srgb(0.95, 0.56, 0.21),
            ..default()
        })),
        room: None,
        cone_mesh,
        cube: meshes.add(Cuboid::default()),
        frame: materials.add(Color::srgb(0.23, 0.12, 0.15)),
    };
    // A fixed pool. Weather changes reuse the same meshes, materials and entities.
    let fleck = meshes.add(Sphere::new(0.5).mesh().ico(0).unwrap());
    let mut state = 1743_u32;
    let mut unit = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state >> 8) as f32 / 16777216.
    };
    for index in 0..DROPS {
        commands.spawn((
            NotShadowCaster,
            Particle {
                index,
                seed: Vec3::new(unit(), unit(), unit()),
            },
            Mesh3d(fleck.clone()),
            MeshMaterial3d(palette.gold.clone()),
            Visibility::Hidden,
        ));
    }

    palette
}

/// Share a single copy of the live lamp paper across all near windows.
pub fn spawn(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    (materials, panes, rooms): (
        &mut Assets<StandardMaterial>,
        &mut Assets<Pane>,
        Option<&mut Assets<RoomMaterial>>,
    ),
    mut cones: Option<&mut Assets<GaslampConeUniform>>,
    valley: &Valley,
    centre: Vec3,
    (pool, cached_svf): (Option<&Palette>, Option<&PlazaSvfGi>),
) -> Glazing {
    let mut palette = pool
        .cloned()
        .unwrap_or_else(|| spawn_pool(commands, meshes, (materials, panes)));
    let room = rooms.map(|assets| {
        palette
            .room
            .get_or_insert_with(|| {
                assets.add(room::window(&panes.get(&palette.paper).unwrap().base))
            })
            .clone()
    });
    let roofs = valley
        .houses
        .iter()
        .map(RoofFootprint::from_building)
        .collect::<Vec<_>>();
    let plaza_svf_gi = cached_svf
        .cloned()
        .unwrap_or_else(|| PlazaSvfGi::from_roofs(&roofs));
    commands.insert_resource(ShelterGrid::bake(roofs));
    for (foot, lumens) in lamp_sites(valley, centre) {
        let hook = foot.transform_point(HOOK_M);
        let hung = |rest| Sway {
            hold: Hold::Lantern,
            rest,
            pivot: hook,
        };
        let light = foot * Transform::from_translation(PAPER_M);
        let mut lamp_entity = commands.spawn((RegionVisual, lantern(lumens), light, hung(light)));
        let lamp_id = lamp_entity.id();
        if let Some(cones) = cones.as_deref_mut() {
            lamp_entity.insert(ConeAttached);
            let shelter_gain = shelter_gain_at(&plaza_svf_gi, Some(valley), light.translation);
            let material = cones.add(GaslampConeUniform::instanced(
                cone::cone_intensity_from_lumens(lumens),
                0.0,
            ));
            commands.spawn((
                ChildOf(lamp_id),
                GaslampCone {
                    lamp: lamp_id,
                    shelter_gain,
                },
                NotShadowCaster,
                Mesh3d(palette.cone_mesh.clone()),
                MeshMaterial3d(material),
                Transform::IDENTITY,
                Visibility::Hidden,
            ));
        }
        for LampPart { pose, paper, hangs } in lamp_parts() {
            let pose = foot * pose;
            let mut entity = commands.spawn((
                RegionVisual,
                NotShadowCaster,
                Mesh3d(palette.cube.clone()),
                pose,
            ));
            if paper {
                entity.insert(MeshMaterial3d(palette.paper.clone()));
            } else {
                entity.insert(MeshMaterial3d(palette.frame.clone()));
            }
            if hangs {
                entity.insert(hung(pose));
            }
        }
    }
    let paper = palette.paper.clone();
    commands.insert_resource(plaza_svf_gi);
    commands.insert_resource(palette);
    Glazing { paper, room }
}

fn fade(time: TimeOfDay, previous: Option<f32>, dt: f32) -> f32 {
    let target = f32::from(matches!(time, TimeOfDay::Dusk | TimeOfDay::Night));
    previous.map_or(target, |old| old + (target - old).clamp(-dt / 2., dt / 2.))
}

/// Smoothly eases the extra nocturnal lamp gain (`1.0` -> `NIGHT_LAMP_GAIN`)
/// across the Dusk -> Night boundary over the same 2 s cadence as [`fade`].
fn night_warmth(time: TimeOfDay, previous: Option<f32>, dt: f32) -> f32 {
    let target = if time == TimeOfDay::Night {
        NIGHT_LAMP_GAIN
    } else {
        1.0
    };
    let step = (NIGHT_LAMP_GAIN - 1.0) * dt / 2.;
    previous.map_or(target, |old| old + (target - old).clamp(-step, step))
}

/// Linear emission of the lit window paper, which the wet setts mirror. Zero
/// while the windows are unlit.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PaneGlow(pub Vec3);

pub(crate) fn illuminate(
    (sky, glow_out): (Res<Sky>, Option<ResMut<PaneGlow>>),
    time: Res<Time>,
    suite: Option<Res<crate::qa::Suite>>,
    mut state: Local<Option<(f32, f32)>>,
    mut lights: Query<(Ref<Lantern>, &mut PointLight)>,
    palette: Res<Palette>,
    (mut panes, mut rooms): (ResMut<Assets<Pane>>, Option<ResMut<Assets<RoomMaterial>>>),
) {
    let snap = suite.is_some();
    let level = fade(
        sky.0.time,
        if snap {
            None
        } else {
            state.map(|(level, _)| level)
        },
        time.delta_secs(),
    );
    let warmth = night_warmth(
        sky.0.time,
        if snap {
            None
        } else {
            state.map(|(_, warmth)| warmth)
        },
        time.delta_secs(),
    );
    let next = (level, warmth);
    let refresh = *state != Some(next) || palette.is_changed();
    *state = Some(next);
    let gain = level * warmth;
    for (lamp, mut light) in &mut lights {
        if refresh || lamp.is_added() {
            light.intensity = lamp.0 * gain;
        }
    }
    let emission =
        crate::exposure::paper_emissive_rgba(LinearRgba::rgb(4.6 * gain, 1.55 * gain, 0.22 * gain));
    if let Some(mut glow) = glow_out {
        glow.set_if_neq(PaneGlow(emission.to_vec3()));
    }
    if refresh && let Some(mut paper) = panes.get_mut(&palette.paper) {
        paper.base.emissive = emission;
        if let Some(handle) = &palette.room
            && let Some(mut window) = rooms
                .as_deref_mut()
                .and_then(|assets| assets.get_mut(handle))
        {
            window.base.emissive = paper.base.emissive;
        }
    }
}

// Use the eased shade and style that horizon uses for terrain and masonry.
fn sync_room_air(
    mut last_style: Local<Option<RenderStyleMode>>,
    shade: Res<Shade>,
    style: Option<Res<RenderStyleMode>>,
    palette: Res<Palette>,
    rooms: Option<ResMut<Assets<RoomMaterial>>>,
) {
    let (Some(handle), Some(mut rooms)) = (&palette.room, rooms) else {
        return;
    };
    let style = style.as_deref().copied().unwrap_or_default();
    if !shade.is_changed()
        && *last_style == Some(style)
        && !palette.is_changed()
        && !rooms.is_changed()
    {
        return;
    }
    *last_style = Some(style);
    let air = Air::at(*shade, style);
    if rooms.get(handle).is_some_and(|m| m.extension.air != air)
        && let Some(mut window) = rooms.get_mut(handle)
    {
        window.extension.air = air;
    }
}

type NewLanterns<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Lantern,
        Option<&'static Sway>,
        Option<&'static Transform>,
    ),
    (Added<Lantern>, Without<ConeAttached>),
>;

/// Attaches analytic [`GaslampCone`] meshes to newly spawned lanterns that did not
/// originate in [`spawn`] (e.g. street prop lanterns from `scenery::spawn`).
fn attach_missing_cones(
    mut commands: Commands,
    palette: Option<Res<Palette>>,
    cones: Option<ResMut<Assets<GaslampConeUniform>>>,
    (plaza_svf, valley): (Option<Res<PlazaSvfGi>>, Option<Res<Valley>>),
    lamps: NewLanterns,
) {
    let (Some(palette), Some(mut cones)) = (palette, cones) else {
        return;
    };
    let svf = plaza_svf.as_deref();
    let ground = valley.as_deref();
    for (lamp, lantern, sway, transform) in &lamps {
        let rest_pos = sway
            .map(|s| s.rest.translation)
            .or_else(|| transform.map(|t| t.translation));
        let shelter_gain = match (svf, rest_pos) {
            (Some(gi), Some(pos)) => shelter_gain_at(gi, ground, pos),
            _ => 1.0,
        };
        let material = cones.add(GaslampConeUniform::instanced(
            cone::cone_intensity_from_lumens(lantern.0),
            0.0,
        ));
        commands.entity(lamp).insert(ConeAttached);
        commands.spawn((
            ChildOf(lamp),
            GaslampCone { lamp, shelter_gain },
            NotShadowCaster,
            Mesh3d(palette.cone_mesh.clone()),
            MeshMaterial3d(material),
            Transform::IDENTITY,
            Visibility::Hidden,
        ));
    }
}

// Each frame the first cone in a group owns the upload. Keep the scratch
// capacity across frames and release handles when their lanterns disappear.
#[derive(Default)]
struct ConeGroups(Vec<(GaslampConeUniform, Handle<GaslampConeUniform>)>);

/// Updates analytic Pegoraro–Parker gaslamp cones from live lamp `PointLight.intensity`,
/// weather rain scatter density, and rest-position [`PlazaSvfGi`] shelter gain.
/// Zero heap allocations and zero re-uploads when swaying lamps settle.
fn glow(
    (effects, shade): (Res<Effects>, Res<Shade>),
    lamps: Query<&PointLight, With<Lantern>>,
    mut cones: Query<(
        &GaslampCone,
        &mut MeshMaterial3d<GaslampConeUniform>,
        &mut Visibility,
    )>,
    mut cone_materials: ResMut<Assets<GaslampConeUniform>>,
    mut groups: Local<ConeGroups>,
) {
    let enabled = cone::cones_enabled(*effects);
    groups.0.clear();
    for (cone, mut material, mut visible) in &mut cones {
        let Ok(light) = lamps.get(cone.lamp) else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        let active = enabled && light.intensity > 0.0;
        let intensity = if active {
            cone::cone_intensity_from_lumens(light.intensity) * cone.shelter_gain
        } else {
            0.0
        };
        // Hidden cones park at zero once. Read current rain on reactivation.
        let next = GaslampConeUniform::instanced(intensity, if active { shade.rain } else { 0. });
        visible.set_if_neq(if active {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if let Some((_, shared)) = groups.0.iter().find(|(uniform, _)| *uniform == next) {
            if material.0 != *shared {
                material.0 = shared.clone();
            }
            continue;
        }
        // Previously identical cones can diverge (e.g. dusk after all were
        // hidden). Never overwrite a handle already used by another group.
        if groups.0.iter().any(|(_, used)| *used == material.0) {
            material.0 = cone_materials.add(next);
        } else if cone_materials.get(&material.0) != Some(&next) {
            if let Some(mut mat) = cone_materials.get_mut(&material.0) {
                *mat = next;
            } else {
                material.0 = cone_materials.add(next);
            }
        }
        groups.0.push((next, material.0.clone()));
    }
}

type Flecks<'w, 's> = Query<
    'w,
    's,
    (
        &'static Particle,
        &'static mut Transform,
        &'static mut Visibility,
        &'static mut MeshMaterial3d<StandardMaterial>,
    ),
    (Without<Player>, Without<Chase>),
>;

/// Strength of the motes, and of the streaks that take over their pool slots.
/// Motes are gone before those streaks start, so no fleck jumps between them.
fn swap(rain: f32) -> (f32, f32) {
    ((1. - 2. * rain).max(0.), (2. * rain - 1.).max(0.))
}

/// Fades the shared fleck materials with the weather. Settled weather writes nothing.
fn fade_flecks(
    shade: Res<Shade>,
    palette: Res<Palette>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let (motes, _) = swap(shade.rain);
    for (id, full, strength) in [
        (&palette.rain, RAIN, shade.rain),
        (&palette.gold, GOLD, motes),
        (&palette.rose, ROSE, motes),
        (&palette.firefly, FIREFLY, motes),
    ] {
        let color = Color::from(full.with_alpha(full.alpha * strength));
        if materials.get(id).is_some_and(|m| m.base_color != color)
            && let Some(mut material) = materials.get_mut(id)
        {
            material.base_color = color;
        }
    }
}

fn animate(
    shade: Res<Shade>,
    (time, captures, air): (Res<Time>, Captures, Option<Res<EnvironmentWind>>),
    (palette, shelter, valley): (Res<Palette>, Res<ShelterGrid>, Option<Res<Valley>>),
    player: Single<&Transform, With<Player>>,
    camera: Single<&Transform, With<Chase>>,
    mut particles: Flecks,
    (mut blown_m, mut swept_m, mut dusk): (Local<f32>, Local<Vec2>, Local<Option<f32>>),
) {
    let wind = shade.drift_mps;
    let (motes, late) = swap(shade.rain);
    let t = time.elapsed_secs_wrapped();
    // Speed times elapsed time would throw every fleck when the wind changes,
    // so live play adds up the way. Captures need the same pose on every run.
    *blown_m = if live(&captures) {
        (*blown_m + wind * time.delta_secs()).rem_euclid(EXTENT_M)
    } else {
        wind * t
    };
    // Rain leans with the gusting air. Adding the way up keeps every streak in
    // place when a gust turns.
    let gust = air.map_or(Vec2::new(wind, RAIN_DRIFT_Z_MPS), |air| air.velocity.xz());
    *swept_m = if live(&captures) {
        (*swept_m + gust * time.delta_secs()).rem_euclid(Vec2::splat(EXTENT_M))
    } else {
        gust * t
    };
    // Fireflies come out over the same two seconds as the lamps.
    let night = fade(
        shade.time,
        dusk.filter(|_| live(&captures)),
        time.delta_secs(),
    );
    *dusk = Some(night);
    let anchor = player.translation;
    let splash = shade.rain * f32::from(shade.wet > 0.);
    for (particle, mut pose, mut visible, mut material) in &mut particles {
        let shared = particle.index < MOTES;
        let mote = shared && motes > 0.;
        let strength = if mote {
            1.
        } else if shared {
            late
        } else {
            f32::from(shade.rain > 0.)
        };
        if strength == 0. {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        }
        if particle.index >= SPLASH_FIRST {
            let drop = valley
                .as_deref()
                .filter(|_| splash > 0.)
                .and_then(|valley| {
                    spray(particle.index - SPLASH_FIRST, t, anchor, |xz| {
                        valley.ground.get_height_at(xz.x, xz.y)
                    })
                })
                .filter(|drop| !shelter.covers(drop.hit) && !shelter.covers(drop.point));
            let scale = drop.as_ref().map_or(0., |drop| {
                splash * drop.fade * (drop.point.distance(camera.translation) - 0.85).clamp(0., 1.)
            });
            let cut = drop.filter(|_| scale > 0.01).and_then(|drop| {
                let length = SPLASH_SIZE_M.y * scale;
                let (point, length) = shelter.clip(drop.point, drop.direction, length)?;
                Some((point, length, drop.direction))
            });
            let Some((point, length, direction)) = cut else {
                visible.set_if_neq(Visibility::Hidden);
                continue;
            };
            visible.set_if_neq(Visibility::Inherited);
            if material.0 != palette.rain {
                material.0 = palette.rain.clone();
            }
            pose.set_if_neq(Transform {
                translation: point,
                rotation: Quat::from_rotation_arc(Vec3::NEG_Y, direction),
                scale: (SPLASH_SIZE_M * scale).with_y(length),
            });
            continue;
        }
        let seed = particle.seed;
        let phase = seed.z * 31. + t * (1.2 + seed.y);
        let (drift, rotation, size, tint) = if !mote {
            let velocity = Vec3::new(gust.x, -9. - 4. * seed.x, gust.y);
            (
                Vec3::new(swept_m.x, velocity.y * t, swept_m.y),
                Quat::from_rotation_arc(Vec3::NEG_Y, velocity.normalize()),
                Vec3::new(0.015, 0.28 + seed.z * 0.21, 0.015),
                &palette.rain,
            )
        } else {
            let petal = particle.index % 3 == 0;
            (
                Vec3::new(
                    *blown_m + 0.32 * phase.sin(),
                    -0.28 * t + 0.31 * phase.cos(),
                    phase.sin() * 0.43,
                ),
                Quat::from_euler(EulerRot::XYZ, phase, phase * 1.4, phase * 0.7),
                if petal {
                    Vec3::new(0.048, 0.014, 0.098)
                } else {
                    Vec3::splat(0.027 + 0.013 * phase.cos())
                },
                if petal { &palette.rose } else { &palette.gold },
            )
        };
        let fly = mote && lights_up(particle.index);
        let (day, lit) = if fly {
            firefly_shares(night, shade.rain)
        } else {
            (1., 0.)
        };
        // Wrap in world space so walking doesn't drag the field along with the camera.
        let span = Vec3::new(EXTENT_M, 8., EXTENT_M);
        let low = anchor - Vec3::new(EXTENT_M * 0.5, 1., EXTENT_M * 0.5);
        let mut point = low + (seed * span + drift - low).rem_euclid(span);
        // A firefly drifts with the same air but hovers instead of falling.
        let glow = (lit > 0.).then(|| {
            let (hover, glow) = firefly(seed, t);
            let ground = valley
                .as_deref()
                .map_or(anchor.y, |v| v.ground.get_height_at(point.x, point.z));
            point.y = ground + hover;
            glow
        });
        let edge = (point - anchor).xz().length();
        let scale = strength
            * if glow.is_some() { lit } else { day }
            * (8. - edge).clamp(0., 1.)
            * (point.distance(camera.translation) - 0.85).clamp(0., 1.);
        if scale <= 0.01 {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        }
        let mut drawn = Transform {
            translation: point,
            rotation,
            scale: glow.map_or(size, |glow| Vec3::splat(FIREFLY_SIZE_M * glow)) * scale,
        };
        let tint = if glow.is_some() {
            &palette.firefly
        } else {
            tint
        };
        if !mote {
            let along = rotation * Vec3::NEG_Y;
            let Some((centre, length)) = shelter.clip(point, along, drawn.scale.y) else {
                visible.set_if_neq(Visibility::Hidden);
                continue;
            };
            drawn.translation = centre;
            drawn.scale.y = length;
        }
        visible.set_if_neq(Visibility::Inherited);
        if material.0 != *tint {
            material.0 = tint.clone();
        }
        pose.set_if_neq(drawn);
    }
}

/// How strongly rain streaks, pollen and petals show, as shares of full strength.
#[cfg(test)]
pub(crate) fn fleck_shares(app: &App) -> [f32; 3] {
    let palette = app.world().resource::<Palette>();
    let materials = app.world().resource::<Assets<StandardMaterial>>();
    [
        (&palette.rain, RAIN),
        (&palette.gold, GOLD),
        (&palette.rose, ROSE),
    ]
    .map(|(id, full)| materials.get(id).unwrap().base_color.alpha() / full.alpha)
}

#[cfg(test)]
mod tests {
    use super::haze_curve::*;
    use super::*;
    use crate::masonry::{Masonry, Stuff};
    use bevy::ecs::system::RunSystemOnce;

    const TIMES: [TimeOfDay; 5] = [
        TimeOfDay::Dawn,
        TimeOfDay::Morning,
        TimeOfDay::Midday,
        TimeOfDay::Dusk,
        TimeOfDay::Night,
    ];
    const SKIES: [Weather; 4] = [
        Weather::Clear,
        Weather::Breeze,
        Weather::Rain,
        Weather::Storm,
    ];
    const STYLES: [RenderStyleMode; 3] = [
        RenderStyleMode::Hybrid,
        RenderStyleMode::Endfield,
        RenderStyleMode::Zzz,
    ];
    /// Camera distances in metres across both rings.
    const FAR: [f32; 5] = [100., 128., 170., 210., 256.];
    /// Lit linear colours: meadow, leaf, water, blossom and snow white.
    const PAINTS: [Vec3; 5] = [
        Vec3::new(0.36, 0.55, 0.14),
        Vec3::new(0.08, 0.33, 0.1),
        Vec3::new(0.01, 0.31, 0.66),
        Vec3::new(0.95, 0.45, 0.6),
        Vec3::ONE,
    ];

    fn phase(time: TimeOfDay, weather: Weather) -> WorldClock {
        WorldClock {
            time,
            weather,
            ..WorldClock::at(42, 0)
        }
    }

    fn smoothstep(low: f32, high: f32, x: f32) -> f32 {
        let t = ((x - low) / (high - low)).clamp(0., 1.);
        t * t * (3. - 2. * t)
    }

    fn luminance(rgb: Vec3) -> f32 {
        rgb.dot(Vec3::new(0.2126, 0.7152, 0.0722))
    }

    const HAZE_CHROMA: f32 = 0.5;
    const HAZE_LEVEL: f32 = 0.8;

    /// The fog colour the world takes on, greyer than the characters' own.
    fn slate(fog: Vec3) -> Vec3 {
        Vec3::splat(luminance(fog)).lerp(fog, HAZE_CHROMA)
    }

    const SLATE_SHADE: Vec3 = Vec3::new(0.8, 1., 1.589);
    const SLATE_FULL_Y: f32 = 0.16;
    const SLATE_NONE_Y: f32 = 0.4;
    const FAR_DIP: f32 = 0.4;

    /// Rust copy of `far_floor` in world.wgsl.
    fn far_floor(y: f32, haze_y: f32) -> f32 {
        y.min(haze_y) - FAR_DIP * (haze_y - y).max(0.)
    }

    /// Rust copy of `slate_shadow` in world.wgsl. `day` is the light of the hour.
    fn slate_shadow(color: Vec3, day: Vec3, strength: f32) -> Vec3 {
        if strength <= 0. {
            return color;
        }
        let y = luminance(color) / luminance(day).max(1e-4);
        let shade = 1. - smoothstep(SLATE_FULL_Y, SLATE_NONE_Y, y);
        color * Vec3::ONE.lerp(SLATE_SHADE, strength * shade)
    }

    /// Rust copy of `hour`, `graded` and `haze` in the world shaders.
    fn seen(lit: Vec3, clock: WorldClock, air: Air, distance_m: f32) -> Vec3 {
        let fog = slate(scenery::palette(clock).0);
        let tint = fog / slate(Vec3::new(0.54, 0.79, 1.));
        let day = Vec3::ONE.lerp(tint, 0.85);
        let color = slate_shadow(lit * day, day, air.veil.w);
        let grey = luminance(color);
        let hue = Vec3::splat(grey).lerp(color, air.light.w);
        let dim = hue.max(Vec3::ZERO) * air.light.truncate();
        let haze_y = luminance(fog) * HAZE_LEVEL;
        let lift = (far_floor(grey, haze_y) / luminance(dim).max(1e-4)).max(1.);
        color
            .lerp(dim * lift, smoothstep(68., 128., distance_m))
            .lerp(fog * HAZE_LEVEL, air.veil_at(distance_m))
    }

    #[test]
    fn far_air_constants_match_the_world_shader() {
        let shader = concat!(include_str!("mist.wgsl"), "\n", include_str!("world.wgsl"));
        for line in [
            format!("const NEAR_HAZE_M = {NEAR_HAZE_M:.1};"),
            format!("const HAZE_START_M = {HAZE_START_M:.1};"),
            format!("const HAZE_PER_M2 = {HAZE_PER_M2};"),
            format!("const HAZE_KNEE_M = {HAZE_KNEE_M:.1};"),
            format!(
                "const SLATE_SHADE = vec3<f32>({}, {:.1}, {});",
                SLATE_SHADE.x, SLATE_SHADE.y, SLATE_SHADE.z
            ),
            format!("const SLATE_FULL_Y = {SLATE_FULL_Y};"),
            format!("const SLATE_NONE_Y = {SLATE_NONE_Y};"),
            format!("const FAR_DIP = {FAR_DIP};"),
            // The formulas `veil_at`, `slate_shadow`, `far_floor` and `seen` copy.
            "return min(y, haze_y) - FAR_DIP * max(haze_y - y, 0.0);".to_owned(),
            "let haze_y = dot(slate(fog.base_color.rgb), luma) * HAZE_LEVEL;".to_owned(),
            "let lift = max(far_floor(grey, haze_y) / max(dot(dim, luma), 1e-4), 1.0);".to_owned(),
            "return mix(color, dim * lift, remote(distance_m));".to_owned(),
            "let slope_per_m = 2.0 * HAZE_PER_M2 * (NEAR_HAZE_M - HAZE_START_M) * (FULL_HAZE - near);".to_owned(),
            "let knee = slope_per_m * HAZE_KNEE_M / 3.0 * (1.0 - left * left * left);".to_owned(),
            "return mix(near + knee, far_share, smoothstep(NEAR_HAZE_M, far_m, distance_m));".to_owned(),
            "let veil = layered_mist(distance_m, air.veil.x, air.veil.y);".to_owned(),
            "let color = slate_shadow(lit, air.veil.w);".to_owned(),
            "return color * mix(vec3<f32>(1.0), SLATE_SHADE, strength * shade);".to_owned(),
            "const GRADED_M = 128.0;".to_owned(),
            format!("const FAR_HAZE_M = {FAR_HAZE_M:.1};"),
            format!("const FULL_HAZE = {FULL_HAZE};"),
            format!("const HAZE_CHROMA = {HAZE_CHROMA};"),
            format!("const HAZE_LEVEL = {HAZE_LEVEL};"),
        ] {
            assert!(shader.contains(&line), "{line}");
        }
        assert_eq!(
            Air::at(
                phase(TimeOfDay::Midday, Weather::Clear),
                RenderStyleMode::Hybrid
            ),
            Air::NEUTRAL
        );
    }

    #[test]
    fn far_colors_stay_in_range_and_end_in_the_mist() {
        for time in TIMES {
            for weather in SKIES {
                let clock = phase(time, weather);
                let mist = slate(scenery::palette(clock).0) * HAZE_LEVEL;
                for style in STYLES {
                    let air = Air::at(clock, style);
                    let label = format!("{time:?} {weather:?} {style:?}");
                    for v in air.light.truncate().to_array() {
                        assert!(v > 0. && v <= 1., "{label} {air:?}");
                    }
                    assert!((0. ..=1.2).contains(&air.light.w), "{label}");
                    // Full haze lies past the characters' fog and before the
                    // drawn world can end.
                    assert!(air.veil.x > 100. && air.veil.x <= FAR_HAZE_M);
                    assert!((FULL_HAZE..1.).contains(&air.veil.y), "{label}");
                    // Both painted steps keep a width and never cross.
                    let step = |low: f32, high: f32| (low - air.veil.z, high + air.veil.z);
                    let (shade, lit) = (step(0.08, 0.115), step(0.4, 0.44));
                    assert!(shade.0 < shade.1 && lit.0 < lit.1);
                    assert!(shade.0 < lit.0 && shade.1 < lit.1, "{label}");
                    for paint in PAINTS {
                        for distance_m in FAR {
                            let color = seen(paint, clock, air, distance_m);
                            assert!(color.is_finite(), "{label}");
                            assert!(
                                color.min_element() >= 0. && color.max_element() <= 1.,
                                "{label} {distance_m} m {color}"
                            );
                        }
                        let end = seen(paint, clock, air, FAR_HAZE_M);
                        assert!((end - mist).abs().max_element() < 0.07, "{label} {end}");
                    }
                }
            }
        }
    }

    #[test]
    fn distant_land_is_darkest_at_night() {
        for weather in SKIES {
            for style in STYLES {
                for paint in PAINTS {
                    for distance_m in FAR {
                        let bright = |time| {
                            let clock = phase(time, weather);
                            luminance(seen(paint, clock, Air::at(clock, style), distance_m))
                        };
                        let night = bright(TimeOfDay::Night);
                        for time in &TIMES[..4] {
                            assert!(
                                night < 0.6 * bright(*time),
                                "{time:?} {weather:?} {style:?} {distance_m} m"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_grade_removes_the_glow_the_fog_tint_leaves_at_night() {
        let clock = phase(TimeOfDay::Night, Weather::Clear);
        let air = Air::at(clock, RenderStyleMode::Hybrid);
        // The same blue shade without the far light. The tint covers every
        // distance and lifts blue water by under 1%, which is not the glow.
        let mut plain = air;
        plain.light = Vec4::ONE;
        for paint in PAINTS {
            for distance_m in FAR {
                let ungraded = luminance(seen(paint, clock, plain, distance_m));
                assert!(luminance(seen(paint, clock, air, distance_m)) < ungraded);
            }
        }
    }

    #[test]
    fn worse_weather_thickens_the_haze_and_cools_the_light() {
        for time in TIMES {
            for style in STYLES {
                let airs = SKIES.map(|weather| Air::at(phase(time, weather), style));
                for (better, worse) in airs.iter().zip(&airs[1..]) {
                    for distance_m in FAR {
                        assert!(worse.veil_at(distance_m) > better.veil_at(distance_m));
                    }
                    assert!(worse.veil.x < better.veil.x);
                    let blue = |air: &Air| air.light.z / air.light.x;
                    assert!(blue(worse) > blue(better), "{time:?} {style:?}");
                    let light = |air: &Air| luminance(air.light.truncate());
                    assert!(light(worse) < light(better), "{time:?} {style:?}");
                }
            }
        }
    }

    #[test]
    fn nothing_changes_inside_the_characters_own_fog() {
        for time in TIMES {
            for weather in SKIES {
                let clock = phase(time, weather);
                for style in STYLES {
                    let mut air = Air::at(clock, style);
                    // Blue shade is the one part of Air that reaches this near.
                    // Only the Hybrid style has it, and only after sunset.
                    let blue = style == RenderStyleMode::Hybrid
                        && matches!(time, TimeOfDay::Dusk | TimeOfDay::Night);
                    assert_eq!(air.veil.w > 0., blue, "{time:?} {style:?}");
                    air.veil.w = 0.;
                    for paint in PAINTS {
                        for distance_m in [0., 6., 30., 68.] {
                            assert_eq!(
                                seen(paint, clock, air, distance_m),
                                seen(paint, clock, Air::NEUTRAL, distance_m)
                            );
                        }
                    }
                }
            }
        }
    }

    /// What `tone` in world.wgsl makes of a neutral surface out of the sun.
    const NEUTRAL_SHADE: Vec3 = Vec3::new(0.132, 0.157, 0.206);
    const SAMPLES_M: [f32; 6] = [8., 24., 60., 68., 128., 260.];

    #[test]
    fn unlit_neutral_shade_is_blue_slate_after_sunset() {
        for time in [TimeOfDay::Dusk, TimeOfDay::Night] {
            for weather in SKIES {
                let clock = phase(time, weather);
                let air = Air::at(clock, RenderStyleMode::Hybrid);
                let mut plain = air;
                plain.veil.w = 0.;
                for shade in [NEUTRAL_SHADE, Vec3::splat(0.05), Vec3::splat(0.12)] {
                    let blue = seen(shade, clock, air, 0.);
                    let before = seen(shade, clock, plain, 0.);
                    let label = format!("{time:?} {weather:?} {before} to {blue}");
                    assert!(blue.z > 1.15 * blue.x, "{label}");
                    assert!(blue.z / blue.x > 1.1 * before.z / before.x, "{label}");
                    // It changes the hue and keeps the value.
                    let kept = luminance(blue) / luminance(before);
                    assert!((0.97..1.05).contains(&kept), "{label}: {kept}");
                }
                // Sunlit paint keeps its colour.
                assert_eq!(
                    seen(Vec3::splat(0.45), clock, air, 0.),
                    seen(Vec3::splat(0.45), clock, plain, 0.)
                );
            }
        }
    }

    #[test]
    fn lamp_pools_stay_warm_over_blue_shade() {
        let lamp = GASLAMP_COLOR.to_linear().to_vec3();
        for time in [TimeOfDay::Dusk, TimeOfDay::Night] {
            for weather in SKIES {
                let clock = phase(time, weather);
                let air = Air::at(clock, RenderStyleMode::Hybrid);
                let shade = seen(NEUTRAL_SHADE, clock, air, 0.);
                // A pool as bright as the shade it falls on, and brighter.
                for gain in [1., 2., 4.] {
                    let pool = lamp * (gain * luminance(shade) / luminance(lamp));
                    // Painted surfaces add the pool after the grade.
                    let painted = shade + pool;
                    assert!(painted.x > painted.z, "{time:?} {weather:?} {painted}");
                    // Bevy's part of the light on stone passes through it.
                    let fog = scenery::palette(clock).0;
                    let day = scenery::hour_light(fog);
                    let stone = slate_shadow(NEUTRAL_SHADE * day + pool, day, air.veil.w);
                    assert!(stone.x > stone.z, "{time:?} {weather:?} {stone}");
                }
            }
        }
        // Skin and outfits never pass through the world's grade.
        assert!(!include_str!("silk.wesl").contains("graded("));
    }

    #[test]
    fn midday_near_field_matches_the_ungraded_control() {
        const TOLERANCE: f32 = 0.03;
        for weather in SKIES {
            let clock = phase(TimeOfDay::Midday, weather);
            let air = Air::at(clock, RenderStyleMode::Hybrid);
            let median = |air: Air| {
                let paints = PAINTS.iter().chain([&NEUTRAL_SHADE]);
                let mut all: Vec<f32> = paints
                    .flat_map(|paint| [2., 8., 24.].map(|d| luminance(seen(*paint, clock, air, d))))
                    .collect();
                all.sort_by(f32::total_cmp);
                all[all.len() / 2]
            };
            let (now, control) = (median(air), median(Air::NEUTRAL));
            assert!((now / control - 1.).abs() <= TOLERANCE, "{weather:?}");
        }
    }

    #[test]
    fn haze_thickens_without_a_step_or_a_kink() {
        const STEP_M: f32 = 0.1;
        for time in TIMES {
            for weather in SKIES {
                let clock = phase(time, weather);
                for style in STYLES {
                    let air = Air::at(clock, style);
                    let label = format!("{time:?} {weather:?} {style:?}");
                    let mut last = 0.;
                    for i in 0..3000 {
                        let veil = air.veil_at(i as f32 * STEP_M);
                        assert!(veil >= last - 1e-6 && veil < 1., "{label} {i}");
                        last = veil;
                    }
                    let at = |offset_m: f32| air.veil_at(NEAR_HAZE_M + offset_m);
                    let before = (at(0.) - at(-1.)) / 1.;
                    let after = (at(1.) - at(0.)) / 1.;
                    assert!(
                        (after / before - 1.).abs() < 0.2,
                        "{label} {before} {after}"
                    );
                    for paint in PAINTS.into_iter().chain([NEUTRAL_SHADE]) {
                        let y = |offset_m: f32| {
                            luminance(seen(paint, clock, air, NEAR_HAZE_M + offset_m))
                        };
                        assert!((y(STEP_M) - y(-STEP_M)).abs() < 0.02, "{label}");
                    }
                }
            }
        }
    }

    /// Unlit to fully lit neutral surfaces in steps of 0.05.
    fn neutrals() -> impl Iterator<Item = Vec3> {
        (0..=20).map(|i| Vec3::splat(i as f32 / 20.))
    }

    #[test]
    fn mid_grey_at_clear_dusk_does_not_leave_the_haze_again() {
        let clock = phase(TimeOfDay::Dusk, Weather::Clear);
        let air = Air::at(clock, RenderStyleMode::Hybrid);
        let haze = luminance(slate(scenery::palette(clock).0) * HAZE_LEVEL);
        // This grey nearly matches the haze. Dimming it by the hour alone took
        // the contrast from 0.00166 at 68 m to 0.01255 at 128 m.
        let [near, far] =
            [68., 128.].map(|d| (luminance(seen(Vec3::splat(0.5), clock, air, d)) - haze).abs());
        assert!((near - 0.00166).abs() < 1e-4, "{near}");
        assert!(far <= near, "{near} {far}");
    }

    #[test]
    fn contrast_against_the_haze_falls_with_distance() {
        const ROUNDING: f32 = 1e-6;
        /// Rise allowed between any two points 2 m apart while the grade sets in.
        const LOCAL_RISE: f32 = 5e-4;
        for time in TIMES {
            for weather in SKIES {
                let clock = phase(time, weather);
                let haze = luminance(slate(scenery::palette(clock).0) * HAZE_LEVEL);
                for style in STYLES {
                    let air = Air::at(clock, style);
                    let mut ungraded = air;
                    ungraded.light = Vec4::ONE;
                    for paint in PAINTS.into_iter().chain([NEUTRAL_SHADE]).chain(neutrals()) {
                        let off = |air, d| (luminance(seen(paint, clock, air, d)) - haze).abs();
                        for pair in SAMPLES_M.windows(2) {
                            let label = format!("{time:?} {weather:?} {style:?} {paint} {pair:?}");
                            // The haze alone never raises contrast.
                            let [near, far] = [pair[0], pair[1]].map(|d| off(ungraded, d));
                            assert!(far <= near + 1e-6, "{label} {near} {far}");
                            let [near, far] = [pair[0], pair[1]].map(|d| off(air, d));
                            assert!(far <= near + ROUNDING, "{label} {near} {far}");
                        }
                        for i in 34..130 {
                            let [near, far] = [i, i + 1].map(|i| off(air, i as f32 * 2.));
                            let label = format!("{time:?} {weather:?} {style:?} {paint} {i}");
                            assert!(far <= near + LOCAL_RISE, "{label} {near} {far}");
                        }
                    }
                    // Light and dark surfaces close up on each other as well.
                    let spread = SAMPLES_M.map(|d| {
                        luminance(seen(Vec3::ONE, clock, air, d))
                            - luminance(seen(NEUTRAL_SHADE, clock, air, d))
                    });
                    assert!(spread.windows(2).all(|s| s[1] <= s[0]), "{spread:?}");
                }
            }
        }
    }

    #[test]
    fn every_style_grades_far_land_its_own_way() {
        for time in TIMES {
            for weather in SKIES {
                let clock = phase(time, weather);
                let [hybrid, endfield, zzz] = STYLES.map(|style| Air::at(clock, style));
                // Endfield is soft, pale and close. ZZZ is crisp and vivid.
                assert!(endfield.light.w < hybrid.light.w && hybrid.light.w < zzz.light.w);
                assert!(endfield.veil.z > hybrid.veil.z && hybrid.veil.z > zzz.veil.z);
                assert!(endfield.veil.x < hybrid.veil.x && hybrid.veil.x == zzz.veil.x);
                // The hour and the weather mean the same light in each.
                assert_eq!(endfield.light.truncate(), hybrid.light.truncate());
                assert_eq!(zzz.light.truncate(), hybrid.light.truncate());
                let meadow = [hybrid, endfield, zzz].map(|air| seen(PAINTS[0], clock, air, 128.));
                assert!(meadow[0] != meadow[1] && meadow[1] != meadow[2] && meadow[0] != meadow[2]);
            }
        }
    }

    #[test]
    fn wind_stays_bounded_and_rises_with_the_weather() {
        // 240 s at 20 Hz covers two whole gust cycles.
        let sweep = |level| (0..4800).map(move |i| EnvironmentWind::sample(level, i as f64 / 20.));
        let mut calmer = (0., 0.);
        for weather in [
            Weather::Clear,
            Weather::Breeze,
            Weather::Rain,
            Weather::Storm,
        ] {
            let level = WindLevel::of(weather);
            let (mut sum, mut peak, mut low) = (0., 0_f32, f32::MAX);
            let mut last: Option<Vec3> = None;
            for wind in sweep(level) {
                assert!(wind.velocity.is_finite() && wind.acceleration.is_finite());
                assert_eq!((wind.velocity.y, wind.acceleration.y), (0., SETTLE_MPS2));
                let speed = wind.velocity.length();
                assert!(speed < MAX_WIND_MPS, "{weather:?} {speed}");
                assert!(wind.push().length() < MAX_WIND_MPS * WIND_DRAG_PER_S);
                if let Some(last) = last.replace(wind.velocity) {
                    assert!(last.distance(wind.velocity) < 0.35, "{weather:?} jumped");
                }
                sum += speed;
                peak = peak.max(speed);
                low = low.min(speed);
            }
            let mean = sum / 4800.;
            println!("{weather:?}: {low:.2} to {peak:.2}, mean {mean:.2} m/s");
            assert!(
                mean > calmer.0 * 1.3 && peak > calmer.1 * 1.3,
                "{weather:?}"
            );
            assert!(low > 0. && peak > mean * 1.1, "{weather:?} never gusts");
            calmer = (mean, peak);
        }
        for preset in [WindPreset::Calm, WindPreset::Breeze, WindPreset::Gale] {
            let level = preset.level(Weather::Rain);
            assert!(sweep(level).all(|w| w.velocity.length() < MAX_WIND_MPS));
            assert_eq!(level, preset.level(Weather::Clear));
        }
        let calm = WindPreset::Calm.level(Weather::Storm);
        assert!(sweep(calm).all(|w| w.push() == Vec3::ZERO));
        for t in [f64::NAN, f64::INFINITY, -1e300, 1e300] {
            let wind = EnvironmentWind::sample(WindLevel::of(Weather::Storm), t);
            assert!(wind.velocity.is_finite() && wind.velocity.length() < MAX_WIND_MPS);
        }
        let wind = EnvironmentWind::default();
        assert_eq!(wind.acceleration, Vec3::new(0.75, -1.2, 0.35));
        assert!((wind.velocity * WIND_DRAG_PER_S).abs_diff_eq(wind.push(), 1e-6));
    }

    #[test]
    fn wind_eases_between_weathers_and_f7_cycles_back_to_the_weather() {
        let [clear, storm] = [Weather::Clear, Weather::Storm].map(WindLevel::of);
        let first = clear.toward(storm, 1. / 60.);
        assert!(first.mean_mps - clear.mean_mps < 0.1);
        let settled = (0..600).fold(clear, |level, _| level.toward(storm, 1. / 60.));
        assert_eq!(settled, storm);
        let calm = WindPreset::Calm.level(Weather::Storm);
        let stilled = (0..600).fold(storm, |level, _| level.toward(calm, 1. / 60.));
        assert_eq!(stilled, calm);
        assert_eq!(EnvironmentWind::sample(stilled, 7.).velocity, Vec3::ZERO);

        let mut world = World::new();
        world.init_resource::<WindPreset>();
        let mut seen = vec![];
        for _ in 0..4 {
            let mut keys = ButtonInput::<KeyCode>::default();
            keys.press(KeyCode::F7);
            world.insert_resource(keys);
            world.run_system_once(cycle_wind).unwrap();
            seen.push(*world.resource::<WindPreset>());
        }
        let [calm, breeze] = [WindPreset::Calm, WindPreset::Breeze];
        assert_eq!(seen, [calm, breeze, WindPreset::Gale, WindPreset::Weather]);
    }

    const FRAME: Duration = Duration::from_nanos(16_666_667);

    /// Every number the weather gives the renderer. The first 15 are shares
    /// of full strength, the rest are the HDR rim, the saturation, the haze and
    /// the wind on the flecks.
    fn channels(shade: Shade, style: RenderStyleMode) -> Vec<f32> {
        let (haze, sun, lux) = scenery::palette(shade);
        let rim = scenery::RimLight::at(shade);
        let air = Air::at(shade, style);
        let share = [haze, sun, air.light.truncate()].map(|v| v.to_array());
        let mut all = share.concat();
        all.extend([
            lux / NOON_LUX,
            shade.cloud,
            shade.rain,
            shade.wet,
            air.veil.y,
        ]);
        all.push(air.veil.x / FAR_HAZE_M);
        all.extend(rim.fill.to_array());
        all.extend(rim.key.to_array());
        all.extend([air.light.w, air.veil.z, shade.drift_mps]);
        all
    }

    #[test]
    fn seeded_night_fronts_converge_to_a_fresh_dawn() {
        fn weather(s: Shade) -> [f32; 6] {
            [s.cloud, s.rim.x, s.rim.y, s.rain, s.wet, s.drift_mps]
        }

        let mut pairs = std::collections::BTreeSet::new();
        for seed in 0..64 {
            for day in 0..8 {
                let t = (day + 1) * elnath_sim::DAY_TICKS;
                let night = WorldClock::at(seed, t - 1);
                let dawn = WorldClock::at(seed, t);
                assert_eq!((night.day, night.time), (day, TimeOfDay::Night));
                assert_eq!((dawn.day, dawn.time), (day + 1, TimeOfDay::Dawn));
                let pair = (night.weather, dawn.weather);
                pairs.insert(pair);
                if (seed, day) == (1, 7) {
                    assert_eq!(pair, (Weather::Storm, Weather::Clear));
                }

                let mut continuing = Front::settled(night);
                let mut fresh = Front::settled(dawn);
                let start = weather(Shade::from(night));
                let goal = Shade::from(dawn);
                let end = weather(goal);
                assert!(end.into_iter().all(f32::is_finite));
                continuing.advance(dawn, Duration::ZERO);
                assert_eq!(weather(continuing.now), start);

                // Hold the simulation clock at dawn while presentation time advances.
                for step in 0..=37 {
                    if step > 0 {
                        let elapsed = Duration::from_millis(50);
                        continuing.advance(dawn, elapsed);
                        fresh.advance(dawn, elapsed);
                    }
                    let case = (seed, day, step);
                    assert_eq!(fresh.now.time, TimeOfDay::Dawn, "{case:?}");
                    assert_eq!(fresh.now, goal, "{case:?}");
                    assert_eq!(continuing.now.time, TimeOfDay::Dawn, "{case:?}");
                    for (i, value) in weather(continuing.now).into_iter().enumerate() {
                        let (a, b) = (start[i], end[i]);
                        assert!(
                            value.is_finite()
                                && value >= a.min(b) - 1e-6
                                && value <= a.max(b) + 1e-6,
                            "{case:?} channel {i}: {value} outside {a} to {b}"
                        );
                    }
                    if step == 18 && night.weather != dawn.weather {
                        assert_ne!(weather(continuing.now), start, "{case:?}");
                        assert_ne!(continuing.now, goal, "{case:?}");
                    }
                    if step >= 36 {
                        assert_eq!(continuing.now, fresh.now, "{case:?}");
                    }
                }
            }
        }
        assert_eq!(pairs.len(), SKIES.len() * SKIES.len());
    }

    #[test]
    fn weather_light_moves_one_way_between_every_pair_and_lands_exactly() {
        let ticks = |step: Duration| WEATHER_EASE.as_nanos().div_ceil(step.as_nanos());
        for (time, style) in TIMES.into_iter().flat_map(|t| STYLES.map(|s| (t, s))) {
            for (from, to) in SKIES.into_iter().flat_map(|a| SKIES.map(|b| (a, b))) {
                let [start, goal] = [from, to].map(|weather| Shade::from(phase(time, weather)));
                let ends = [start, goal].map(|shade| channels(shade, style));
                for elapsed in [
                    Duration::ZERO,
                    FRAME,
                    Duration::from_secs(10),
                    Duration::MAX,
                ] {
                    let label = format!("{time:?} {style:?} {from:?} to {to:?}, {elapsed:?}");
                    let mut front = Front::settled(phase(time, from));
                    let mut old = ends[0].clone();
                    let mut arrived = (from == to).then_some(0);
                    for tick in 1..=120 {
                        front.advance(phase(time, to), elapsed);
                        let new = channels(front.now, style);
                        assert!(new.iter().all(|v| v.is_finite()), "{label}");
                        assert!(new[..15].iter().all(|v| (0. ..=1.).contains(v)), "{label}");
                        for (i, (&new, &old)) in new.iter().zip(&old).enumerate() {
                            let (a, b) = (ends[0][i], ends[1][i]);
                            // Rounding can cost a few units in the last place.
                            assert!((new - old) * (b - a).signum() >= -1e-6, "{label} {i}");
                            assert!(new >= a.min(b) - 1e-6 && new <= a.max(b) + 1e-6);
                            // Smoothstep peaks at 1.5 times the mean speed. The root in
                            // the far light bends that by less than a third.
                            let most = 2. * 50. / 1800. * (b - a).abs() + 1e-6;
                            assert!((new - old).abs() <= most, "{label} {i}");
                        }
                        old = new;
                        if front.now == goal {
                            arrived.get_or_insert(tick);
                        }
                    }
                    if elapsed.is_zero() {
                        assert_eq!(front.now, start, "{label}");
                        continue;
                    }
                    // The exact settled values, and the state itself stops too.
                    assert_eq!(front, Front::settled(phase(time, to)), "{label}");
                    assert_eq!(old, ends[1], "{label}");
                    if from != to {
                        let step = elapsed.min(MAX_FADE_STEP);
                        assert_eq!(arrived, Some(ticks(step)), "{label}");
                    }
                }
            }
        }
    }

    #[test]
    fn weather_that_turns_again_continues_from_the_light_on_screen() {
        let mut front = Front::settled(phase(TimeOfDay::Dusk, Weather::Clear));
        let mut turning = 0;
        for i in 0..400 {
            let old = front.now;
            front.advance(phase(TimeOfDay::Dusk, SKIES[i / 20 % 4]), FRAME);
            assert!((front.now.cloud - old.cloud).abs() < 0.02, "{i}");
            assert!((front.now.wet - old.wet).abs() < 0.02, "{i}");
            turning += usize::from(front.now != old);
        }
        assert!(turning > 300);
        for _ in 0..120 {
            front.advance(phase(TimeOfDay::Dusk, Weather::Rain), FRAME);
        }
        assert_eq!(front, Front::settled(phase(TimeOfDay::Dusk, Weather::Rain)));
    }

    fn easing_app() -> App {
        let mut app = App::new();
        let mut time = Time::<()>::default();
        time.advance_by(FRAME);
        app.insert_resource(time)
            .insert_resource(Sky(phase(TimeOfDay::Dawn, Weather::Clear)))
            .add_systems(Update, ease);
        app
    }

    #[test]
    fn settled_light_goes_quiet_and_the_hour_applies_at_once() {
        let mut app = easing_app();
        let mut show = |time, weather| {
            app.insert_resource(Sky(phase(time, weather)));
            app.update();
            let shade = app.world().get_resource_ref::<Shade>().unwrap();
            (*shade, shade.last_changed())
        };
        // The first frame shows its weather without a fade from another one.
        let (first, tick) = show(TimeOfDay::Morning, Weather::Rain);
        assert_eq!(first, phase(TimeOfDay::Morning, Weather::Rain).into());
        for _ in 0..5 {
            assert_eq!(show(TimeOfDay::Morning, Weather::Rain), (first, tick));
        }
        let (turning, _) = show(TimeOfDay::Morning, Weather::Storm);
        assert!(turning.cloud > first.cloud && turning.cloud < first.cloud + 0.01);
        // A new hour in the middle of the change keeps the weather easing.
        let (dusk, _) = show(TimeOfDay::Dusk, Weather::Storm);
        assert_eq!(dusk.time, TimeOfDay::Dusk);
        assert!(dusk.cloud > turning.cloud && dusk.cloud < first.cloud + 0.01);
        for _ in 0..110 {
            show(TimeOfDay::Dusk, Weather::Storm);
        }
        let (last, tick) = show(TimeOfDay::Dusk, Weather::Storm);
        assert_eq!(last, phase(TimeOfDay::Dusk, Weather::Storm).into());
        for _ in 0..5 {
            assert_eq!(show(TimeOfDay::Dusk, Weather::Storm), (last, tick));
        }
    }

    #[test]
    fn every_capture_mode_shows_its_weather_at_once() {
        let mut suite = easing_app();
        suite.insert_resource(crate::qa::Suite::new("unused.vrm".into()));
        let dir = std::env::temp_dir().join(format!("elnath-ease-{}", std::process::id()));
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let run = crate::motion_qa::Run::new(&manifest, &dir, None, default());
        std::fs::remove_dir_all(&dir).unwrap();
        let mut motion = easing_app();
        motion.insert_resource(run.unwrap());
        let mut smoke = easing_app();
        smoke.insert_resource(crate::smoke::Capture::marker());
        for app in [&mut suite, &mut motion, &mut smoke] {
            for (time, weather) in TIMES.into_iter().flat_map(|t| SKIES.map(|w| (t, w))) {
                app.insert_resource(Sky(phase(time, weather)));
                app.update();
                let shade = *app.world().resource::<Shade>();
                assert_eq!(shade, phase(time, weather).into());
            }
        }
    }

    #[test]
    fn hanging_lanterns_clear_their_posts_walls_and_heads() {
        use crate::facade::{EAVE_M, tests::HEAD_ROOM_M};
        let corners = |pose: Transform| {
            (0..8).map(move |i| {
                let sign = |bit: i32| if i & bit == 0 { -0.5 } else { 0.5 };
                pose.transform_point(Vec3::new(sign(1), sign(2), sign(4)))
            })
        };
        let parts = lamp_parts();
        let (hung, frame): (Vec<_>, Vec<_>) = parts.iter().partition(|part| part.hangs);
        assert_eq!((hung.len(), frame.len()), (4, 3));
        for at in frame.iter().flat_map(|part| corners(part.pose)) {
            assert!(at.z + FORGE_POST_M > EAVE_M, "{at}");
        }
        // The post is the widest part of the frame below the arm.
        let post = frame[0].pose.scale.z / 2.;
        let mut gap = f32::MAX;
        for part in hung {
            let sway = Sway {
                hold: Hold::Lantern,
                rest: part.pose,
                pivot: HOOK_M,
            };
            for i in 0..32 {
                let air = Quat::from_rotation_y(i as f32 * TAU / 32.) * Vec3::X;
                for (speed, tick) in [0., 2.6, 6.5, 10., 1e6]
                    .into_iter()
                    .flat_map(|speed| (0..60).map(move |tick| (speed, tick)))
                {
                    for at in corners(sway.pose(air * speed, tick as f32 / 8.)) {
                        assert!(at.y >= HEAD_ROOM_M, "{at}");
                        assert!(at.y <= HOOK_M.y + 0.02, "{at}");
                        gap = gap.min(at.z - post);
                    }
                }
            }
        }
        println!("a full swing stops {gap:.3} m from the post");
        assert!(gap > 0.);
    }

    /// The fleck pool, a paved slab and a traveler, without a renderer.
    fn pool_app() -> App {
        pool_app_with_houses(vec![])
    }

    fn pool_app_with_houses(mut houses: Vec<Building>) -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<Pane>>()
            .init_resource::<Assets<GaslampConeUniform>>()
            .init_resource::<Assets<Masonry>>()
            .add_systems(
                Startup,
                move |mut commands: Commands,
                      mut meshes: ResMut<Assets<Mesh>>,
                      mut materials: ResMut<Assets<StandardMaterial>>,
                      mut panes: ResMut<Assets<Pane>>,
                      mut rooms: Option<ResMut<Assets<RoomMaterial>>>,
                      mut cones: ResMut<Assets<GaslampConeUniform>>| {
                    let valley = Valley {
                        id: crate::REGION,
                        ground: bevy_symbios_ground::HeightMap::new(20, 20, 1.),
                        houses: std::mem::take(&mut houses),
                    };
                    let at = Vec3::splat(8.);
                    spawn(
                        &mut commands,
                        &mut meshes,
                        (&mut materials, &mut panes, rooms.as_deref_mut()),
                        Some(&mut cones),
                        &valley,
                        at,
                        (None, None),
                    );
                    commands.spawn((Player, Transform::from_translation(at)));
                    commands.spawn((
                        Chase {
                            yaw: 0.,
                            distance: 4.,
                        },
                        Transform::default(),
                    ));
                },
            );
        app.world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        app
    }

    /// `pool_app` with the systems that show the weather, in play order.
    fn weather_app() -> App {
        let mut app = pool_app();
        app.add_systems(
            Update,
            (ease, fade_flecks, animate, crate::masonry::soak).chain(),
        );
        app
    }

    /// Shows `weather` at `elapsed_s`, one frame of `delta` after the last.
    fn show(app: &mut App, weather: Weather, elapsed_s: f32, delta: Duration) {
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs_f32(elapsed_s));
        time.advance_by(delta);
        app.insert_resource(time)
            .insert_resource(Sky(phase(TimeOfDay::Dusk, weather)));
        app.update();
    }

    /// Rain streaks, pollen, petals and wet paving, as shares of full strength.
    fn shares(app: &App) -> [f32; 4] {
        let stones = app.world().resource::<Assets<Masonry>>();
        let mut wet = stones.iter().map(|(_, stone)| stone.extension.wet);
        let [rain, gold, rose] = fleck_shares(app);
        [rain, gold, rose, wet.next().unwrap()]
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Fleck {
        index: usize,
        pose: Transform,
        streak: bool,
    }

    /// The flecks on screen in pool order.
    fn drawn(app: &mut App) -> Vec<Fleck> {
        let rain = app.world().resource::<Palette>().rain.clone();
        let world = app.world_mut();
        let mut pool = world.query::<(
            &Particle,
            &Transform,
            &Visibility,
            &MeshMaterial3d<StandardMaterial>,
        )>();
        let mut drawn: Vec<_> = pool
            .iter(world)
            .filter(|(_, _, visible, _)| **visible != Visibility::Hidden)
            .map(|(particle, pose, _, material)| Fleck {
                index: particle.index,
                pose: *pose,
                streak: material.0 == rain,
            })
            .collect();
        drawn.sort_by_key(|fleck| fleck.index);
        drawn
    }

    /// Settled strengths of the streaks, pollen, petals and paving sheen.
    fn full(weather: Weather) -> [f32; 4] {
        match weather {
            Weather::Clear | Weather::Breeze => [0., 1., 1., 0.],
            Weather::Rain => [1., 0., 0., 0.7],
            Weather::Storm => [1., 0., 0., 1.],
        }
    }

    #[test]
    fn rain_motes_and_wet_paving_move_one_way_between_every_pair_and_land_exactly() {
        let mut app = weather_app();
        for (from, to) in SKIES.into_iter().flat_map(|a| SKIES.map(|b| (a, b))) {
            for (elapsed, ticks) in [
                (Duration::ZERO, 5),
                (FRAME, 108),
                (Duration::from_secs(10), 36),
                (Duration::MAX, 36),
            ] {
                let label = format!("{from:?} to {to:?}, {elapsed:?}");
                // A capture shows the first weather at once.
                app.insert_resource(crate::smoke::Capture::marker());
                show(&mut app, from, 0., FRAME);
                app.world_mut().remove_resource::<crate::smoke::Capture>();
                let (start, goal) = (full(from), full(to));
                assert_eq!(shares(&app), start, "{label}");
                let mut old = start;
                for tick in 1..=ticks {
                    show(&mut app, to, 0., elapsed);
                    let new = shares(&app);
                    for i in 0..4 {
                        assert!((0. ..=1.).contains(&new[i]), "{label} {i}");
                        let way = (goal[i] - start[i]).signum();
                        assert!((new[i] - old[i]) * way >= 0., "{label} {i}");
                        // Motes fade twice as fast, in the first half only.
                        let most = 4. * 50. / 1800. * (goal[i] - start[i]).abs();
                        assert!((new[i] - old[i]).abs() <= most, "{label} {i}");
                    }
                    if start != goal && !elapsed.is_zero() {
                        assert_eq!(new == goal, tick == ticks, "{label} {tick}");
                    }
                    for fleck in drawn(&mut app) {
                        assert!(fleck.pose.is_finite(), "{label}");
                        // A pool slot is a mote or a streak, never both.
                        let shared = fleck.index < MOTES;
                        assert_eq!(fleck.streak, !(shared && new[1] > 0.), "{label}");
                        assert!(!fleck.streak || new[0] > 0., "{label}");
                    }
                    old = new;
                }
                let landed = if elapsed.is_zero() { start } else { goal };
                assert_eq!(old, landed, "{label}");
                // Bevy's hourly wrap overflows at this elapsed time, which puts
                // every fleck at the hidden edge of the field.
                let seen = !drawn(&mut app).is_empty();
                assert!(seen || elapsed == Duration::MAX, "{label}");
            }
        }
        for i in 0..=1000 {
            let (motes, late) = swap(i as f32 / 1000.);
            assert!(motes.min(late) == 0. && motes.max(late) <= 1.);
        }
        assert_eq!([swap(0.), swap(1.)], [(1., 0.), (0., 1.)]);
    }

    #[test]
    fn settled_rain_and_paving_stop_uploading() {
        let mut app = weather_app();
        // Whether the fleck and the paving materials were written this frame.
        let mut written = |weather| {
            let ticks = |app: &App| {
                let world = app.world();
                (
                    world
                        .resource_ref::<Assets<StandardMaterial>>()
                        .last_changed(),
                    world.resource_ref::<Assets<Masonry>>().last_changed(),
                )
            };
            let old = ticks(&app);
            show(&mut app, weather, 0., FRAME);
            let new = ticks(&app);
            (new.0 != old.0, new.1 != old.1)
        };
        written(Weather::Clear);
        for weather in [Weather::Rain, Weather::Storm, Weather::Clear] {
            assert!(written(weather).1, "{weather:?}");
            for _ in 0..107 {
                written(weather);
            }
            for _ in 0..5 {
                assert_eq!(written(weather), (false, false), "{weather:?}");
            }
        }
    }

    #[test]
    fn flecks_keep_their_speed_when_the_wind_changes_late_in_a_session() {
        let mut app = weather_app();
        let dt = FRAME.as_secs_f32();
        let mut frame = 0;
        let (mut old, mut compared) = (vec![], 0);
        for weather in [
            Weather::Clear,
            Weather::Breeze,
            Weather::Rain,
            Weather::Storm,
            Weather::Clear,
        ] {
            for _ in 0..120 {
                show(&mut app, weather, 3000. + frame as f32 * dt, FRAME);
                frame += 1;
                let new = drawn(&mut app);
                for fleck in &new {
                    let Some(was) = old.iter().find(|was: &&Fleck| was.index == fleck.index) else {
                        continue;
                    };
                    if was.streak != fleck.streak {
                        continue;
                    }
                    // The field repeats every EXTENT_M. Motes also bob sideways.
                    let moved = fleck.pose.translation.x - was.pose.translation.x;
                    let moved = (moved + EXTENT_M / 2.).rem_euclid(EXTENT_M) - EXTENT_M / 2.;
                    assert!(moved.abs() < (3.6 + 0.32 * 2.2) * dt + 0.01, "{weather:?}");
                    compared += 1;
                }
                old = new;
            }
        }
        assert!(compared > 10_000);
    }

    #[test]
    fn captures_pose_every_fleck_from_the_clock_alone() {
        const AT_S: f32 = 3.;
        let mut played = weather_app();
        for i in 0..200 {
            show(&mut played, SKIES[i / 50], i as f32 / 60., FRAME);
        }
        played.insert_resource(crate::smoke::Capture::marker());
        for (weather, wind) in SKIES.into_iter().zip([0.23, 0.95, 1.55, 3.6]) {
            let mut fresh = weather_app();
            fresh.insert_resource(crate::smoke::Capture::marker());
            for app in [&mut played, &mut fresh] {
                show(app, weather, AT_S, Duration::ZERO);
                assert_eq!(shares(app), full(weather));
            }
            let flecks = drawn(&mut fresh);
            assert_eq!(drawn(&mut played), flecks);
            // The poses that captures had before the weather eased.
            let world = fresh.world_mut();
            let mut pool = world.query::<&Particle>();
            let seeds: Vec<_> = pool.iter(world).map(|p| (p.index, p.seed)).collect();
            for fleck in flecks {
                let (_, seed) = seeds.iter().find(|(i, _)| *i == fleck.index).unwrap();
                let bob = 0.32 * (seed.z * 31. + AT_S * (1.2 + seed.y)).sin();
                let drift = wind * AT_S + if fleck.streak { 0. } else { bob };
                let x = (seed.x * EXTENT_M + drift).rem_euclid(EXTENT_M);
                assert!((fleck.pose.translation.x - x).abs() < 1e-4, "{weather:?}");
            }
        }
    }

    #[test]
    fn crossing_reuses_flecks_and_restores_only_the_matching_grass_and_svf() {
        use crate::{RegionJournal, horizon::Horizon};
        use bevy_grass::GrassField;
        use elnath_sim::Atlas;

        let mut app = crate::live::tests::client();
        let world = app.world_mut();
        let home = world.resource::<Valley>().id;
        let field = world.query::<&GrassField>().single(world).unwrap().clone();
        let svf = world.resource::<PlazaSvfGi>().clone();
        let mut pool = world.query::<(Entity, &Particle, &Mesh3d)>();
        let particles: Vec<_> = pool
            .iter(world)
            .map(|(e, p, mesh)| (e, p.seed, mesh.id()))
            .collect();
        assert_eq!(particles.len(), DROPS);
        let palette = world.resource::<Palette>().clone();
        world.insert_resource(Horizon::default());
        // Same coordinates with different seeds catch cache keys missing the seed.
        let away = home.seed + 1;
        let mut first_away = None;
        for seed in [away, home.seed, away, home.seed] {
            let old: Vec<_> = world
                .query_filtered::<Entity, With<RegionVisual>>()
                .iter(world)
                .collect();
            world.insert_resource(RegionJournal::new(
                Atlas::new(seed, 1, elnath_worldgen::generate).unwrap(),
            ));
            world.run_system_once(crate::stream).unwrap();
            assert!(old.iter().all(|&e| world.get_entity(e).is_err()));
            assert_eq!(pool.iter(world).count(), DROPS);
            for &(e, seed, mesh) in &particles {
                assert_eq!(world.get::<Particle>(e).unwrap().seed, seed);
                assert_eq!(world.get::<Mesh3d>(e).unwrap().id(), mesh);
            }
            let grass = world.query::<&GrassField>().single(world).unwrap();
            let current = world.resource::<Valley>();
            assert_eq!(current.id.seed, seed);
            assert!(world.resource::<Horizon>().tile(current.id).is_some());
            let lighting = world.resource::<PlazaSvfGi>();
            let pool = world.resource::<Palette>();
            assert_eq!(pool.rain, palette.rain);
            assert_eq!(pool.rose, palette.rose);
            assert_eq!(pool.gold, palette.gold);
            let shelter = world.resource::<ShelterGrid>();
            assert_eq!(shelter.roofs.len(), current.houses.len());
            for (roof, house) in shelter.roofs.iter().zip(&current.houses) {
                assert!(
                    shelter
                        .candidates(Vec3::from_array(house.base.metres()))
                        .any(|r| std::ptr::eq(r, roof))
                );
                assert_eq!(
                    roof.center_xz,
                    RoofFootprint::from_building(house).center_xz
                );
            }
            if seed == home.seed {
                assert_eq!(grass, &field);
                assert!(svf.shares_map(lighting));
            } else {
                assert_ne!(grass, &field);
                assert!(!svf.shares_map(lighting));
                let (away_field, away_svf) =
                    first_away.get_or_insert_with(|| (grass.clone(), lighting.clone()));
                assert_eq!(grass, away_field);
                assert!(away_svf.shares_map(lighting));
            }
        }
        world.remove_resource::<Valley>();
        world.run_schedule(Last);
        assert_eq!(pool.iter(world).count(), 0);
        assert!(!world.contains_resource::<Palette>());
        assert!(!world.contains_resource::<ShelterGrid>());
        assert!(!world.contains_resource::<crate::PreviousRegion>());
        assert!(!world.contains_resource::<PlazaSvfGi>());
    }

    #[test]
    fn fireflies_signal_only_after_dusk_in_calm_air() {
        for time in TIMES {
            let night = fade(time, None, 0.);
            for weather in SKIES {
                let (day, lit) = firefly_shares(night, Shade::from(phase(time, weather)).rain);
                let calm = weather < Weather::Rain;
                let dark = matches!(time, TimeOfDay::Dusk | TimeOfDay::Night);
                assert_eq!(lit, f32::from(calm && dark), "{time:?} {weather:?}");
                assert_eq!(day, f32::from(calm && !dark), "{time:?} {weather:?}");
            }
        }
        // Dusk comes on without a step, and a slot is never both.
        let mut night = 0.;
        let (mut day, mut lit) = (1., 0.);
        for _ in 0..150 {
            night = fade(TimeOfDay::Dusk, Some(night), 1. / 60.);
            let next = firefly_shares(night, 0.);
            assert!(next.0 <= day && next.1 >= lit && next.0.min(next.1) == 0.);
            assert!(day - next.0 < 0.03 && next.1 - lit < 0.03);
            (day, lit) = next;
        }
        assert_eq!((day, lit), (0., 1.));
    }

    #[test]
    fn firefly_drift_and_flash_stay_bounded_and_repeat_from_the_clock() {
        for i in 0..MOTES {
            let seed = Vec3::new(i as f32 * 0.618, i as f32 * 0.414, i as f32 * 0.732).fract();
            let (mut low, mut high) = (1_f32, 0_f32);
            let mut last = firefly(seed, 0.);
            for frame in 1..600 {
                let t = frame as f32 / 60.;
                let now = firefly(seed, t);
                assert_eq!(now, firefly(seed, t));
                assert!(
                    now.0.is_finite() && (0.17..=1.78).contains(&now.0),
                    "{now:?}"
                );
                assert!((FIREFLY_EMBER..=1.).contains(&now.1), "{now:?}");
                assert!((now.0 - last.0).abs() < 0.01);
                (low, high) = (low.min(now.1), high.max(now.1));
                last = now;
            }
            assert!(low == FIREFLY_EMBER && high > 0.99, "{low} {high}");
        }
        // The presentation clock wraps at an hour. Far past that stays finite.
        for t in [0., 3599.9, 1e9] {
            let (hover, glow) = firefly(Vec3::ONE, t);
            assert!(hover.is_finite() && glow.is_finite(), "{t}");
        }
    }

    #[test]
    fn dusk_hands_some_gold_motes_to_fireflies_and_midday_takes_them_back() {
        let mut app = weather_app();
        app.insert_resource(crate::smoke::Capture::marker());
        show(&mut app, Weather::Clear, 0., FRAME);
        let palette = app.world().resource::<Palette>().clone();
        for (time, weather, out) in [
            (TimeOfDay::Midday, Weather::Clear, false),
            (TimeOfDay::Dusk, Weather::Clear, true),
            (TimeOfDay::Night, Weather::Breeze, true),
            (TimeOfDay::Night, Weather::Storm, false),
            (TimeOfDay::Midday, Weather::Clear, false),
        ] {
            app.insert_resource(Sky(phase(time, weather)));
            app.update();
            let world = app.world_mut();
            let mut pool = world.query::<(
                &Particle,
                &Transform,
                &Visibility,
                &MeshMaterial3d<StandardMaterial>,
            )>();
            let mut flies = 0;
            for (particle, pose, visible, material) in pool.iter(world) {
                if *visible == Visibility::Hidden || material.0 != palette.firefly {
                    continue;
                }
                assert!(lights_up(particle.index));
                assert!(pose.translation.is_finite() && pose.scale.is_finite());
                assert!(pose.scale.max_element() <= FIREFLY_SIZE_M);
                flies += 1;
            }
            assert_eq!(flies > 0, out, "{time:?} {weather:?} {flies}");
        }
    }

    #[test]
    fn weather_reuses_pool_and_fades_lights() {
        let mut app = pool_app();
        app.update();
        let world = app.world_mut();
        for weather in [
            Weather::Clear,
            Weather::Rain,
            Weather::Storm,
            Weather::Breeze,
        ] {
            let mut clock = WorldClock::at(42, 0);
            clock.weather = weather;
            clock.time = if weather >= Weather::Rain {
                TimeOfDay::Dusk
            } else {
                TimeOfDay::Morning
            };
            world.insert_resource(Sky(clock));
            world.insert_resource(Shade::from(clock));
            world.run_system_once(animate).unwrap();
            world.run_system_once(illuminate).unwrap();
            let mut particles = world.query_filtered::<(&Transform, &Visibility), With<Particle>>();
            assert_eq!(particles.iter(world).count(), DROPS);
            let count = particles
                .iter(world)
                .filter(|(_, v)| **v != Visibility::Hidden)
                .count();
            assert!(count > 0);
            assert_eq!(count > MOTES, weather >= Weather::Rain);
            let mut lights = world.query::<&PointLight>();
            assert_eq!(lights.iter(world).count(), 2);
            assert!(
                lights
                    .iter(world)
                    .all(|l| (l.intensity > 0.) == (weather >= Weather::Rain))
            );
        }
        assert_eq!(fade(TimeOfDay::Dusk, Some(0.), 0.5), 0.25);
        assert_eq!(fade(TimeOfDay::Night, Some(0.75), 0.5), 1.);
        assert_eq!(fade(TimeOfDay::Dawn, Some(1.), 0.5), 0.75);
    }

    #[test]
    fn roof_footprints_occlude_rain_under_cottage_and_forge_roofs() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let valley = Valley::new(&bundle.region);
        assert!(
            valley
                .houses
                .iter()
                .any(|h| h.kind == BuildingKind::Cottage)
        );
        assert!(valley.houses.iter().any(|h| h.kind == BuildingKind::Forge));

        let roofs: Vec<_> = valley
            .houses
            .iter()
            .map(RoofFootprint::from_building)
            .collect();
        for (house, roof) in valley.houses.iter().zip(&roofs) {
            let base = Vec3::from_array(house.base.metres());
            let [w, peak, d] = house.size_mm.map(|mm| mm as f32 / 1000.);
            // Inside the building walls and under the eave overhang must be dry.
            assert!(roof.occludes(base + Vec3::new(0., 1.5, 0.)));
            assert!(roof.occludes(base + Vec3::new(w * 0.5 + EAVE_M * 0.5, 1.5, 0.)));
            // Under the front doorway porch hood must be dry.
            assert!(roof.occludes(base + Vec3::new(0., 1.5, d * 0.5 + PORCH_HOOD_DEPTH_M * 0.5)));
            // Well above the ridge peak and outside the eaves must receive rain.
            assert!(!roof.occludes(base + Vec3::new(0., peak + 1.5, 0.)));
            assert!(!roof.occludes(base + Vec3::new(w * 0.5 + EAVE_M + 1.0, 1.5, 0.)));
        }

        // Run `animate` in a storm centred on a house and confirm no raindrop
        // spawns visible underneath any roof footprint.
        let house = &valley.houses[0];
        let anchor = Vec3::from_array(house.base.metres()) + Vec3::Y * 1.5;
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<Pane>>()
            .init_resource::<Assets<GaslampConeUniform>>()
            .add_systems(Update, animate);
        {
            let world = app.world_mut();
            let mut meshes = world.remove_resource::<Assets<Mesh>>().unwrap();
            let mut materials = world.remove_resource::<Assets<StandardMaterial>>().unwrap();
            let mut panes = world.remove_resource::<Assets<Pane>>().unwrap();
            let mut cones = world
                .remove_resource::<Assets<GaslampConeUniform>>()
                .unwrap();
            spawn(
                &mut world.commands(),
                &mut meshes,
                (&mut materials, &mut panes, None),
                Some(&mut cones),
                &valley,
                anchor,
                (None, None),
            );
            world
                .commands()
                .spawn((Player, Transform::from_translation(anchor)));
            world.commands().spawn((
                Chase {
                    yaw: 0.,
                    distance: 4.,
                },
                Transform::from_translation(anchor + Vec3::new(0., 2., 4.)),
            ));
            world.insert_resource(meshes);
            world.insert_resource(materials);
            world.insert_resource(panes);
            world.insert_resource(cones);
            world.flush();
        }
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_secs(2));
        time.advance_by(FRAME);
        app.insert_resource(time)
            .insert_resource(Shade::from(phase(TimeOfDay::Night, Weather::Storm)));
        app.update();

        let visible_rain = drawn(&mut app);
        assert!(!visible_rain.is_empty());
        assert!(visible_rain.iter().all(|f| f.streak));
        for fleck in &visible_rain {
            assert!(
                !roofs
                    .iter()
                    .any(|roof| roof.occludes(fleck.pose.translation)),
                "rain streak fell inside roof at {}",
                fleck.pose.translation
            );
        }
    }

    fn shelter_village() -> Vec<Building> {
        let region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        let houses = &region.settlement.buildings;
        // Place one house directly below the pool_app traveler at (8, 8, 8).
        (0..24)
            .map(|i| {
                let mut house = houses[i % houses.len()].clone();
                let (x, z) = (i as i32 % 6, i as i32 / 6);
                house.base.0 = [8_000 + (x - 2) * 12_000, 7_000, 8_000 + (z - 1) * 12_000];
                house
            })
            .collect()
    }

    #[test]
    fn shelter_grid_matches_linear_scan_across_100k_samples_and_cuts_roof_tests() {
        let houses = shelter_village();
        let grid = ShelterGrid::bake(houses.iter().map(RoofFootprint::from_building).collect());
        let mut rng = crate::vfx::VfxRng::new(1743);
        let (mut linear, mut indexed) = (0, 0);
        for i in 0..100_000 {
            let batch = i / 20;
            let roof = grid.roofs[batch % grid.roofs.len()];
            let Vec2 { x, y: z } = roof.center_xz;
            let side = if rng.next_f32() < 0.5 { -1. } else { 1. };
            // Exercise both sides and the exact boundary on every house.
            let delta = [-0.0005, 0., 0.0005][(batch / grid.roofs.len()) % 3];
            let y = roof.base_y + 1.;
            let porch = roof.front_wall_z + PORCH_HOOD_DEPTH_M;
            let point = match i % 20 {
                0..=11 => Vec3::new(
                    rng.range_f32(-22., 50.),
                    rng.range_f32(7., 15.),
                    rng.range_f32(-10., 38.),
                ),
                12 => Vec3::new(x + side * (roof.half_xz.x + delta), y, z),
                13 => Vec3::new(x, y, z + side * (roof.half_xz.y + delta)),
                14 => Vec3::new(x, y, porch + delta),
                15 => Vec3::new(x + side * (PORCH_HOOD_HALF_W_M + delta), y, porch),
                16 => Vec3::new(
                    x + side * (0.62 * roof.half_xz.x + delta),
                    roof.eave_y + 0.24 * (roof.peak_y - roof.eave_y) + RAIN_OCCLUDE_MARGIN_M,
                    z,
                ),
                17 => Vec3::new(x, roof.peak_y + RAIN_OCCLUDE_MARGIN_M + delta, z),
                18 => Vec3::new(side * 10_000., y, z),
                _ => {
                    let mut point = Vec3::new(x, y, z);
                    point[batch % 3] =
                        [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][(batch / 3) % 3];
                    point
                }
            };
            let expected = grid
                .roofs
                .iter()
                .inspect(|_| linear += 1)
                .any(|r| r.occludes(point));
            let actual = grid
                .candidates(point)
                .inspect(|_| indexed += 1)
                .any(|r| r.occludes(point));
            assert_eq!(actual, expected, "sample {i}: {point:?}");
        }
        eprintln!("100000 matches, {indexed} indexed vs {linear} linear roof tests");
        assert!(indexed * 4 <= linear);
    }

    #[test]
    fn shelter_grid_animate_zero_alloc_and_exact_visibility_parity_in_24_house_storm() {
        let houses = shelter_village();
        let roofs: Vec<_> = houses.iter().map(RoofFootprint::from_building).collect();
        let mut village = pool_app_with_houses(houses);
        // Identical unsheltered drops give the reference poses, including
        // drops that animate hides before writing their transforms.
        let mut open = pool_app();
        let warm = |app: &mut App| {
            app.insert_resource(Shade::from(phase(TimeOfDay::Night, Weather::Storm)));
            app.update();
            let mut system = IntoSystem::into_system(animate);
            system.initialize(app.world_mut());
            system.run((), app.world_mut()).unwrap();
            system
        };
        let mut indexed = warm(&mut village);
        let mut reference = warm(&mut open);
        for _ in 0..10 {
            for app in [&mut village, &mut open] {
                app.world_mut().resource_mut::<Time>().advance_by(FRAME);
            }
            let allocs = crate::heap::allocs(|| {
                indexed.run((), village.world_mut()).unwrap();
            });
            assert_eq!(allocs, 0);
            reference.run((), open.world_mut()).unwrap();
            let mut expected = drawn(&mut open);
            let exposed = expected.len();
            let mut cut = 0;
            expected.retain_mut(|f| {
                if !f.streak {
                    return true;
                }
                let pose = &mut f.pose;
                let along = pose.rotation * Vec3::NEG_Y;
                let Some((centre, length)) =
                    clip_streak(roofs.iter(), pose.translation, along, pose.scale.y)
                else {
                    return false;
                };
                cut += usize::from(length < pose.scale.y);
                pose.translation = centre;
                pose.scale.y = length;
                true
            });
            assert!(!expected.is_empty() && expected.len() < exposed);
            assert!(cut > 0, "no streak met a roof edge");
            assert_eq!(drawn(&mut village), expected);
        }
    }

    /// A cottage and a forge from the home region, with their footprints.
    fn both_roofs() -> [(Building, RoofFootprint); 2] {
        let region = elnath_worldgen::generate(crate::REGION).unwrap().region;
        [BuildingKind::Cottage, BuildingKind::Forge].map(|kind| {
            let house = region.settlement.buildings.iter().find(|h| h.kind == kind);
            let house = house.unwrap().clone();
            let roof = RoofFootprint::from_building(&house);
            (house, roof)
        })
    }

    #[test]
    fn swept_streaks_end_at_both_roofs_their_eaves_and_porches() {
        for (house, roof) in both_roofs() {
            let grid = ShelterGrid::bake(vec![roof]);
            let base = Vec3::from_array(house.base.metres());
            let half = roof.half_xz;
            let porch = base + Vec3::new(0., 1.5, roof.front_wall_z - base.z + 0.7);
            let eave = base + Vec3::new(half.x - 0.2, 1.5, 0.);
            let ground = base + Vec3::new(0.5, 0.05, 0.);
            let along = Vec3::new(0.5, -9., 0.3).normalize();
            // Buried ends are gone, whatever grid cell they sit in.
            for sheltered in [porch, eave, ground] {
                assert!(roof.occludes(sheltered));
                assert_eq!(grid.clip(sheltered, along, 0.4), None);
                // A long sweep down to the same spot stops on the roof.
                let from = sheltered - along * 14.;
                let hit = roof.first_hit(from, sheltered).unwrap();
                assert!(hit > 0. && hit < 1., "{hit}");
                let (centre, length) = grid.clip(from.lerp(sheltered, 0.5), along, 14.).unwrap();
                for i in 0..=1000 {
                    let p = centre + along * (length * (i as f32 / 1000. - 0.5));
                    assert!(!roof.occludes(p), "crossed the roof at {p}");
                }
                let tip = centre + along * (0.5 * length + 0.01);
                assert!(roof.occludes(tip), "stopped short of the roof at {tip}");
            }
            // Sideways into the porch and under the eave.
            for (from, toward) in [
                (porch + Vec3::X * 2., Vec3::NEG_X),
                (eave + Vec3::X * 1., Vec3::NEG_X),
                (porch + Vec3::Z * 1., Vec3::NEG_Z),
            ] {
                let (centre, length) = grid.clip(from + toward, toward, 2.).unwrap();
                assert!(!roof.occludes(centre + toward * (0.5 * length)));
                assert!(length < 2.);
            }
            let open = base + Vec3::new(half.x + 0.5, 1.5, 0.);
            assert_eq!(grid.clip(open, along, 0.4), Some((open, 0.4)));
        }
    }

    #[test]
    fn segment_entry_agrees_with_the_point_predicate() {
        let roofs = both_roofs().map(|(_, roof)| roof);
        let mut rng = crate::vfx::VfxRng::new(77);
        let mut hits = 0;
        for i in 0..4000 {
            let roof = roofs[i % 2];
            let mut point = || {
                let x = rng.range_f32(-7., 7.);
                let z = rng.range_f32(-7., 7.);
                let y = rng.range_f32(0., 8.);
                Vec3::new(roof.center_xz.x + x, roof.base_y + y, roof.center_xz.y + z)
            };
            let (from, to) = (point(), point());
            let hit = roof.first_hit(from, to);
            hits += usize::from(hit.is_some());
            let clear = hit.unwrap_or(1.) - 1e-4;
            for step in 0..=200 {
                let t = step as f32 / 200.;
                if t < clear {
                    assert!(!roof.occludes(from.lerp(to, t)), "{from} {to} {t}");
                }
            }
            if let Some(t) = hit {
                let entry = from.lerp(to, t);
                assert!(
                    (-2..=2).any(|e| roof.occludes(from.lerp(to, t + e as f32 * 1e-4))),
                    "{entry}"
                );
            }
        }
        assert!(hits > 200, "{hits}");
    }

    #[test]
    fn gusts_lean_the_rain_without_moving_it_sideways_at_once() {
        let mut app = weather_app();
        let dt = FRAME.as_secs_f32();
        let mut old: Vec<Fleck> = vec![];
        for frame in 0..240 {
            // The wind swings right around every half second.
            let turn = if frame / 30 % 2 == 0 { 1. } else { -1. };
            app.insert_resource(EnvironmentWind {
                velocity: Vec3::new(8., 0., 5.) * turn,
                acceleration: Vec3::ZERO,
            });
            show(&mut app, Weather::Storm, 3000. + frame as f32 * dt, FRAME);
            let new = drawn(&mut app);
            for fleck in new.iter().filter(|f| f.streak) {
                let Some(was) = old.iter().find(|was| was.index == fleck.index) else {
                    continue;
                };
                for axis in [0, 2] {
                    let moved = fleck.pose.translation[axis] - was.pose.translation[axis];
                    let moved = (moved + EXTENT_M / 2.).rem_euclid(EXTENT_M) - EXTENT_M / 2.;
                    assert!(moved.abs() <= 8. * dt + 1e-3, "frame {frame}: {moved}");
                }
                let along = fleck.pose.rotation * Vec3::NEG_Y;
                assert!(along.x * turn > 0. && along.z * turn > 0.);
            }
            old = new;
        }
    }

    fn splashes(app: &mut App) -> Vec<Fleck> {
        let mut all = drawn(app);
        all.retain(|f| f.index >= SPLASH_FIRST);
        all
    }

    #[test]
    fn splashes_land_in_the_open_and_stop_with_the_rain() {
        let houses: Vec<_> = both_roofs()
            .into_iter()
            .enumerate()
            .map(|(i, (mut house, _))| {
                // Beside and over the traveler at (8, 8, 8).
                house.base.0 = [8_000 + i as i32 * 9_000, 7_000, 8_000];
                house
            })
            .collect();
        let roofs: Vec<_> = houses.iter().map(RoofFootprint::from_building).collect();
        let mut ground = bevy_symbios_ground::HeightMap::new(20, 20, 1.);
        ground.data_mut().fill(7.);
        let valley = Valley {
            id: crate::REGION,
            ground,
            houses: houses.clone(),
        };
        let mut app = pool_app_with_houses(houses);
        app.insert_resource(valley)
            .add_systems(Update, (ease, animate).chain());
        app.insert_resource(crate::smoke::Capture::marker());
        let (mut landed, mut blocked) = (0, 0);
        for frame in 0..300 {
            let t = 2. + frame as f32 / 60.;
            show(&mut app, Weather::Storm, t, Duration::ZERO);
            for fleck in splashes(&mut app) {
                assert!(fleck.streak);
                let along = fleck.pose.rotation * Vec3::NEG_Y * (0.5 * fleck.pose.scale.y);
                for p in [
                    fleck.pose.translation,
                    fleck.pose.translation - along,
                    fleck.pose.translation + along,
                ] {
                    assert!(
                        !roofs.iter().any(|r| r.occludes(p)),
                        "splash under cover at {p}"
                    );
                }
                landed += 1;
            }
            for slot in 0..DROPS - SPLASH_FIRST {
                let drop = spray(slot, t, Vec3::splat(8.), |_| 7.);
                blocked +=
                    usize::from(drop.is_some_and(|d| roofs.iter().any(|r| r.occludes(d.hit))));
            }
        }
        assert!(landed > 1000, "{landed}");
        assert!(blocked > 100, "{blocked}");
        let mut system = IntoSystem::into_system(animate);
        system.initialize(app.world_mut());
        system.run((), app.world_mut()).unwrap();
        let allocs = crate::heap::allocs(|| {
            system.run((), app.world_mut()).unwrap();
        });
        assert_eq!(allocs, 0, "splash fans allocate");
        // The same clock gives the same fans.
        show(&mut app, Weather::Storm, 2., Duration::ZERO);
        let first = splashes(&mut app);
        show(&mut app, Weather::Storm, 3., Duration::ZERO);
        assert_ne!(splashes(&mut app), first);
        show(&mut app, Weather::Storm, 2., Duration::ZERO);
        assert_eq!(splashes(&mut app), first);
        for frame in 0..60 {
            for weather in [Weather::Clear, Weather::Breeze] {
                show(&mut app, weather, 2. + frame as f32 / 60., Duration::ZERO);
                assert!(splashes(&mut app).is_empty());
            }
        }
        // Lingering wet paving alone raises nothing.
        let mut wet = Shade::from(phase(TimeOfDay::Night, Weather::Clear));
        wet.wet = 1.;
        app.insert_resource(wet);
        app.world_mut().run_system_once(animate).unwrap();
        assert!(splashes(&mut app).is_empty());
    }

    #[test]
    fn filtered_rain_stops_at_eaves_within_125_mm() {
        assert_eq!(RAIN_MASK_SIDE as f32 * RAIN_MASK_CELL_M, 128.);
        for (house, roof) in both_roofs() {
            let mask = bake_rain_mask(&[house]);
            let exposure = |p: Vec2| {
                let at = p / RAIN_MASK_CELL_M - 0.5;
                let cell = at.floor().as_uvec2();
                let f = at - at.floor();
                let i = cell.y as usize * RAIN_MASK_SIDE + cell.x as usize;
                let wet = |j: usize| if mask[j] == 0 { 1_f32 } else { 0. };
                let row = |j| wet(j).lerp(wet(j + 1), f.x);
                row(i).lerp(row(i + RAIN_MASK_SIDE), f.y)
            };
            for dir in [Vec2::X, Vec2::NEG_X, Vec2::NEG_Y, Vec2::Y] {
                let offset = if dir == Vec2::Y {
                    Vec2::X * (roof.half_xz.x - 0.25)
                } else {
                    Vec2::ZERO
                };
                let edge = roof.center_xz + dir * roof.half_xz + offset;
                for mm in 0..=125 {
                    let delta = dir * (mm as f32 * 0.001);
                    assert_eq!(exposure(edge - delta), 0.);
                    assert_eq!(exposure(edge + dir * 0.125 + delta), 1.);
                }
            }
        }
    }

    fn glass_app() -> App {
        let mut app = pool_app();
        app.init_resource::<Assets<RoomMaterial>>()
            .init_resource::<Assets<crate::paint::Paint>>()
            .init_resource::<Assets<crate::impostor::Impostor>>()
            .add_systems(Update, (sync_room_air, crate::horizon::match_sky));
        app
    }

    fn glass_air(app: &App) -> Air {
        let world = app.world();
        let room = world
            .resource::<Assets<RoomMaterial>>()
            .get(world.resource::<Palette>().room.as_ref().unwrap())
            .unwrap();
        assert!(!room.base.fog_enabled);
        room.extension.air
    }

    #[test]
    fn removing_endfield_restores_hybrid_glass_in_steady_weather() {
        let mut app = glass_app();
        let shade = Shade::from(phase(TimeOfDay::Dusk, Weather::Rain));
        app.insert_resource(shade)
            .insert_resource(RenderStyleMode::Endfield)
            .update();
        app.update();
        let endfield = glass_air(&app);
        app.world_mut().remove_resource::<RenderStyleMode>();
        app.update();
        assert_ne!(glass_air(&app), endfield);
        assert_eq!(glass_air(&app), Air::at(shade, RenderStyleMode::Hybrid));
    }

    #[test]
    fn room_uses_world_mist_across_weather_and_style_changes() {
        use crate::scenery::{FACADE_FADE_M, FACADE_LOD_M};
        let mut app = glass_app();
        let stone = app
            .world_mut()
            .resource_mut::<Assets<Masonry>>()
            .add(Stuff::Cobble.material());
        for weather in SKIES {
            for style in STYLES {
                let shade = Shade::from(phase(TimeOfDay::Dusk, weather));
                app.insert_resource(shade).insert_resource(style).update();
                let world = app
                    .world()
                    .resource::<Assets<Masonry>>()
                    .get(&stone)
                    .unwrap()
                    .extension
                    .air;
                let glass = glass_air(&app);
                assert_eq!(world, Air::at(shade, style));
                // Both meshes bind this exact material (see scenery's LOD test).
                let band = (0..=16).map(|i| FACADE_LOD_M + FACADE_FADE_M * i as f32 / 16.);
                for metres in [0., 6., 28., 68., 84., 128., 260.].into_iter().chain(band) {
                    assert_eq!(glass.veil_at(metres), world.veil_at(metres));
                }
            }
        }
        let shader = include_str!("room.wesl");
        assert!(shader.contains("layered_mist(distance_m, room.air.veil.x, room.air.veil.y)"));
        assert!(shader.contains("slate(fog.base_color.rgb) * HAZE_LEVEL"));
        for name in ["HAZE_LEVEL", "HAZE_CHROMA"] {
            let line = include_str!("world.wgsl")
                .lines()
                .find(|l| l.starts_with(&format!("const {name} =")))
                .unwrap();
            assert!(shader.contains(line));
        }
    }

    #[test]
    fn rain_mask_follows_the_roof_predicate() {
        let houses = both_roofs().map(|(house, _)| house);
        let mask = bake_rain_mask(&houses);
        assert_eq!(mask.len(), RAIN_MASK_SIDE * RAIN_MASK_SIDE);
        let roofs = houses.each_ref().map(RoofFootprint::from_building);
        let texel = |xz: Vec2| {
            let cell = (xz / RAIN_MASK_CELL_M).floor().as_uvec2();
            mask[cell.y as usize * RAIN_MASK_SIDE + cell.x as usize]
        };
        let mut rng = crate::vfx::VfxRng::new(9);
        for i in 0..40_000 {
            let roof = roofs[i % 2];
            let xz = roof.center_xz + Vec2::new(rng.range_f32(-6., 6.), rng.range_f32(-6., 6.));
            if xz.min_element() < 0. || xz.max_element() >= 128. {
                continue;
            }
            let at = |xz: Vec2| {
                let p = Vec3::new(xz.x, roof.base_y, xz.y);
                roofs.iter().any(|r| r.occludes(p))
            };
            if at(xz) {
                assert!(texel(xz) > 0, "rain reaches under cover at {xz}");
            } else if texel(xz) > 0 {
                // Only the texels on a drip line are generous.
                let near =
                    (-1..=1).any(|x| (-1..=1).any(|z| at(xz + IVec2::new(x, z).as_vec2() * 0.125)));
                assert!(near, "dry patch in the open at {xz}");
            }
        }
        for (house, roof) in houses.iter().zip(&roofs) {
            let base = Vec3::from_array(house.base.metres());
            assert_eq!(texel(base.xz()), (roof.eave_y * 100.).round() as u16);
            let porch = Vec2::new(base.x, roof.front_wall_z + PORCH_HOOD_DEPTH_M - 0.01);
            assert!(texel(porch) >= ((roof.base_y + PORCH_HOOD_BASE_Y_M) * 100.) as u16);
        }
    }

    #[test]
    fn shelter_grid_handles_empty_overlapping_and_wide_span_fixtures() {
        let empty = ShelterGrid::bake(vec![]);
        assert_eq!(empty.candidates(Vec3::ZERO).count(), 0);
        let low = RoofFootprint {
            center_xz: Vec2::ZERO,
            half_xz: Vec2::splat(3.),
            base_y: 0.,
            eave_y: 2.,
            peak_y: 4.,
            front_wall_z: 3. - EAVE_M,
        };
        let high = RoofFootprint { peak_y: 6., ..low };
        let grid = ShelterGrid::bake(vec![low, high]);
        let between = Vec3::Y * 5.;
        assert_eq!(
            grid.candidates(between)
                .map(|r| r.occludes(between))
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(
            grid.candidates(Vec3::Y * (6. + RAIN_OCCLUDE_MARGIN_M + 0.001))
                .count(),
            0
        );
        for ids in grid.offsets.windows(2) {
            assert!(grid.ids[ids[0]..ids[1]].windows(2).all(|w| w[0] < w[1]));
        }

        let far = RoofFootprint {
            center_xz: Vec2::splat(10_000.),
            front_wall_z: 10_000. + low.front_wall_z,
            ..low
        };
        let wide = ShelterGrid::bake(vec![low, far]);
        assert_eq!(wide.dims, UVec2::splat(SHELTER_MAX_GRID_DIM));
        assert_eq!(wide.offsets.len(), SHELTER_MAX_GRID_DIM.pow(2) as usize + 1);
        for point in [
            Vec3::ZERO,
            Vec3::new(10_000., 1., far.front_wall_z + PORCH_HOOD_DEPTH_M),
        ] {
            assert!(wide.candidates(point).any(|r| r.occludes(point)));
        }
        assert_eq!(wide.candidates(Vec3::new(5_000., 1., 5_000.)).count(), 0);
    }

    #[test]
    fn highest_ridge_clips_first_in_either_order() {
        let low = RoofFootprint {
            center_xz: Vec2::ZERO,
            half_xz: Vec2::splat(3.0),
            base_y: 0.0,
            eave_y: 2.0,
            peak_y: 4.0,
            front_wall_z: 2.5,
        };
        let high = RoofFootprint { peak_y: 6.0, ..low };
        for (roofs, centre_y, expected_length) in [
            (vec![low], 6.1255, 3.749),
            (vec![high], 7.1255, 1.749),
            (vec![low, high], 7.1255, 1.749),
            (vec![high, low], 7.1255, 1.749),
        ] {
            let clipped = ShelterGrid::bake(roofs).clip(Vec3::new(0.0, 4.0, 0.0), Vec3::NEG_Y, 8.0);
            let (centre, length) = clipped.expect("the streak starts above both ridges");
            for (actual, expected) in [
                (centre.x, 0.0),
                (centre.y, centre_y),
                (centre.z, 0.0),
                (length, expected_length),
            ] {
                assert!((actual - expected).abs() <= 2e-6, "{actual} != {expected}");
            }
        }
    }

    #[test]
    fn shared_room_tracks_capped_paper_without_steady_state_writes() {
        let mut app = pool_app();
        app.init_resource::<Assets<RoomMaterial>>()
            .init_resource::<PaneGlow>()
            .insert_resource(crate::qa::Suite::new("unused.vrm".into()))
            .add_systems(Update, illuminate);
        for hour in [TimeOfDay::Dusk, TimeOfDay::Night, TimeOfDay::Midday] {
            app.insert_resource(Sky(phase(hour, Weather::Clear)));
            app.update();
            let world = app.world();
            let palette = world.resource::<Palette>();
            let paper = world
                .resource::<Assets<Pane>>()
                .get(&palette.paper)
                .unwrap();
            let paper = &paper.base;
            let rooms = world.resource_ref::<Assets<RoomMaterial>>();
            assert_eq!(rooms.len(), 1);
            let window = rooms.get(palette.room.as_ref().unwrap()).unwrap();
            assert_eq!(window.base.emissive, paper.emissive);
            let glow = world.resource::<PaneGlow>().0;
            assert_eq!(glow, paper.emissive.to_vec3());
            assert_eq!(glow == Vec3::ZERO, hour == TimeOfDay::Midday);
            assert_eq!(window.base.base_color, paper.base_color);
            assert_eq!(window.base.alpha_mode, AlphaMode::Opaque);
            assert_eq!(room::window(paper).base.emissive, paper.emissive);
            let tick = rooms.last_changed();
            app.update();
            assert_eq!(
                app.world()
                    .resource_ref::<Assets<RoomMaterial>>()
                    .last_changed(),
                tick
            );
        }
    }

    #[test]
    fn gaslamps_emit_warm_amber_pools_with_stronger_night_contrast() {
        let mut app = pool_app();
        app.add_systems(Update, illuminate);
        let run = |app: &mut App, time_of_day: TimeOfDay| -> (f32, Color, f32) {
            app.insert_resource(crate::qa::Suite::new("unused.vrm".into()))
                .insert_resource(Sky(phase(time_of_day, Weather::Rain)));
            app.update();
            let world = app.world_mut();
            let light = world.query::<&PointLight>().iter(world).next().unwrap();
            (light.intensity, light.color, light.range)
        };
        let (day_lux, _, _) = run(&mut app, TimeOfDay::Midday);
        let (dusk_lux, dusk_color, range) = run(&mut app, TimeOfDay::Dusk);
        let (night_lux, _, _) = run(&mut app, TimeOfDay::Night);
        let paper = &app.world().resource::<Palette>().paper;
        let emission = app
            .world()
            .resource::<Assets<Pane>>()
            .get(paper)
            .unwrap()
            .base
            .emissive;
        assert!(emission.red > crate::exposure::PAPER_EMISSIVE_KNEE);
        assert!(emission.red <= crate::exposure::PAPER_EMISSIVE_CAP);
        assert!((emission.green / emission.red - 1.55 / 4.6).abs() < 1e-5);
        assert_eq!(day_lux, 0.);
        assert!(dusk_lux > 0. && night_lux > dusk_lux);
        assert!(range >= GASLAMP_RANGE_M);
        let amber = dusk_color.to_srgba();
        assert!(amber.red > amber.green && amber.green > amber.blue);

        // Live Dusk -> Night transition eases warmth smoothly rather than stepping instantaneously.
        let mut live_app = pool_app();
        live_app.add_systems(Update, illuminate);
        let step_live = |app: &mut App, time_of_day: TimeOfDay, dt_s: f32| -> f32 {
            let mut time = Time::<()>::default();
            time.advance_by(Duration::from_secs_f32(dt_s));
            app.insert_resource(time)
                .insert_resource(Sky(phase(time_of_day, Weather::Rain)));
            app.update();
            let world = app.world_mut();
            world
                .query::<&PointLight>()
                .iter(world)
                .next()
                .unwrap()
                .intensity
        };
        let at_dusk = step_live(&mut live_app, TimeOfDay::Dusk, 0.);
        let mid_night = step_live(&mut live_app, TimeOfDay::Night, 0.5);
        let full_night = step_live(&mut live_app, TimeOfDay::Night, 2.0);
        assert!(
            mid_night > at_dusk && mid_night < full_night,
            "dusk={at_dusk} mid={mid_night} full={full_night}"
        );
        assert!((full_night - at_dusk * NIGHT_LAMP_GAIN).abs() < 1e-2);
    }

    #[test]
    fn settled_hours_light_late_street_lanterns_and_park_hidden_cones() {
        for (hour, lumens) in [(TimeOfDay::Dusk, 4300.), (TimeOfDay::Night, 5375.)] {
            let mut app = pool_app();
            let clock = phase(hour, Weather::Clear);
            app.insert_resource(Sky(clock))
                .insert_resource(Shade::from(clock))
                .insert_resource(Effects::FULL)
                .add_systems(Update, (attach_missing_cones, illuminate, glow).chain());
            app.update();
            app.update();
            let paper_tick = app.world().resource_ref::<Assets<Pane>>().last_changed();
            let late = app.world_mut().spawn(lantern(STREET_LUMENS)).id();
            let twin = app.world_mut().spawn(lantern(STREET_LUMENS)).id();
            let forge = app.world_mut().spawn(lantern(FORGE_LUMENS)).id();
            app.update();
            assert_eq!(
                app.world().get::<PointLight>(late).unwrap().intensity,
                lumens
            );
            assert_eq!(
                app.world().resource_ref::<Assets<Pane>>().last_changed(),
                paper_tick
            );
            let cone = |app: &mut App, lamp| {
                let world = app.world_mut();
                let (_, material, visibility) = world
                    .query::<(
                        &GaslampCone,
                        &MeshMaterial3d<GaslampConeUniform>,
                        &Visibility,
                    )>()
                    .iter(world)
                    .find(|(cone, _, _)| cone.lamp == lamp)
                    .unwrap();
                (material.0.id(), *visibility)
            };
            assert_eq!(cone(&mut app, late), cone(&mut app, twin));
            assert_eq!(cone(&mut app, late).1, Visibility::Inherited);
            assert_ne!(cone(&mut app, late).0, cone(&mut app, forge).0);
            app.insert_resource(Effects::NONE);
            app.update();
            let tick = |app: &App| {
                app.world()
                    .resource_ref::<Assets<GaslampConeUniform>>()
                    .last_changed()
            };
            let hidden_tick = tick(&app);
            for rain in [0.25, 0.75, 1.] {
                app.world_mut().resource_mut::<Shade>().rain = rain;
                app.update();
                assert_eq!(tick(&app), hidden_tick);
                assert_eq!(cone(&mut app, late).1, Visibility::Hidden);
            }
            app.insert_resource(Effects::FULL);
            app.update();
            let (handle, visibility) = cone(&mut app, late);
            assert_eq!(visibility, Visibility::Inherited);
            assert_eq!(handle, cone(&mut app, twin).0);
            assert_ne!(handle, cone(&mut app, forge).0);
            let material = app
                .world()
                .resource::<Assets<GaslampConeUniform>>()
                .get(handle)
                .unwrap();
            assert_eq!(material.scatter_params.z, 1.);
            assert_eq!(
                material.color_intensity.w,
                cone::cone_intensity_from_lumens(lumens)
            );
        }
    }

    #[test]
    fn the_glow_fits_the_lamp_and_weather_drives_its_shaft() {
        let [_, _, _, _, cap, paper, base] = lamp_parts();
        assert!(paper.paper);
        assert_eq!(paper.pose.scale.y / 2., cone::CONE_GLASS_HALF_M);
        // The halo is down to its faint level by the top of the iron cap.
        let cap_top = cap.pose.translation.y + cap.pose.scale.y / 2. - PAPER_M.y;
        assert!(cone::CONE_CAP_FADE_M <= cap_top);
        // The shaft reaches full weight clear of the base plate and inside the volume.
        let base_bottom = PAPER_M.y - base.pose.translation.y + base.pose.scale.y / 2.;
        assert!(cone::CONE_SHAFT_FULL_M > base_bottom);
        const { assert!(cone::CONE_SHAFT_FULL_M < cone::CONE_RADIUS_M) };

        let mut app = pool_app();
        let clock = phase(TimeOfDay::Dusk, Weather::Clear);
        app.insert_resource(Sky(clock))
            .insert_resource(Shade::from(clock))
            .insert_resource(Effects::FULL)
            .add_systems(Update, (attach_missing_cones, illuminate, glow).chain());
        app.update();
        app.world_mut().spawn(lantern(STREET_LUMENS));
        app.update();
        app.update();
        let mut last = 0.;
        for rain in [0., 0.25, 0.5, 0.75, 1.] {
            app.world_mut().resource_mut::<Shade>().rain = rain;
            app.update();
            let world = app.world_mut();
            let handles: Vec<_> = world
                .query_filtered::<&MeshMaterial3d<GaslampConeUniform>, With<GaslampCone>>()
                .iter(world)
                .map(|material| material.0.clone())
                .collect();
            // Two plaza lamps and the one spawned above.
            assert_eq!(handles.len(), 3);
            let materials = world.resource::<Assets<GaslampConeUniform>>();
            let [first, second, third] = [0, 1, 2].map(|i| {
                let rain_in_air = materials.get(&handles[i]).unwrap().scatter_params.z;
                cone::aperture_weight(Vec3::NEG_Y * 0.6, Vec3::NEG_Z, rain_in_air)
            });
            assert_eq!(
                [second, third],
                [first; 2],
                "the same rain falls on every lamp"
            );
            let shaft = first;
            assert!(shaft > last, "rain {rain}: {shaft} {last}");
            last = shaft;
        }
    }

    #[test]
    fn gaslamps_spawn_analytic_cones_and_scale_with_lamp_intensity_and_rain() {
        use crate::detail::{MIST_CLEAR, MIST_RAIN};
        use bevy::light::{FogVolume, VolumetricLight};

        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let centre = Vec3::from_array(bundle.region.settlement.centre.metres());
        let valley = Valley::new(&bundle.region);
        let expected_sites = lamp_sites(&valley, centre);
        assert!(expected_sites.len() >= 3);

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<Pane>>()
            .init_resource::<Assets<GaslampConeUniform>>()
            .insert_resource(Effects::FULL)
            .insert_resource(crate::qa::Suite::new("unused.vrm".into()))
            .add_systems(Update, (attach_missing_cones, illuminate, glow).chain());

        {
            let world = app.world_mut();
            let mut meshes = world.remove_resource::<Assets<Mesh>>().unwrap();
            let mut materials = world.remove_resource::<Assets<StandardMaterial>>().unwrap();
            let mut panes = world.remove_resource::<Assets<Pane>>().unwrap();
            let mut cones = world
                .remove_resource::<Assets<GaslampConeUniform>>()
                .unwrap();
            spawn(
                &mut world.commands(),
                &mut meshes,
                (&mut materials, &mut panes, None),
                Some(&mut cones),
                &valley,
                centre,
                (None, None),
            );
            world.insert_resource(meshes);
            world.insert_resource(materials);
            world.insert_resource(panes);
            world.insert_resource(cones);
            world.insert_resource(valley);
            world.flush();
        }

        // Verify analytic cones spawned at every lamp site and zero FogVolume/VolumetricLight exist.
        {
            let world = app.world_mut();
            assert_eq!(
                world.query::<&FogVolume>().iter(world).count(),
                0,
                "gaslamps must not spawn legacy FogVolume raymarching entities"
            );
            assert_eq!(
                world.query::<&VolumetricLight>().iter(world).count(),
                0,
                "gaslamps must not carry legacy VolumetricLight components"
            );
            let cone_handles: Vec<_> = world
                .query::<(&GaslampCone, &MeshMaterial3d<GaslampConeUniform>)>()
                .iter(world)
                .map(|(c, m)| (c.lamp, m.0.clone()))
                .collect();
            assert_eq!(cone_handles.len(), expected_sites.len());

            let cone_assets = world.resource::<Assets<GaslampConeUniform>>();
            for (lamp_entity, handle) in &cone_handles {
                let lamp = world.get::<Lantern>(*lamp_entity).unwrap();
                let u = cone_assets.get(handle).unwrap();
                assert_eq!(u.center_radius_m.w, cone::CONE_RADIUS_M);
                assert_eq!(u.center_radius_m.truncate(), Vec3::ZERO);
                assert!(
                    u.color_intensity.x > u.color_intensity.y
                        && u.color_intensity.y > u.color_intensity.z
                        && u.color_intensity.z > 0.0,
                    "cone color must be warm Victorian amber, got {:?}",
                    u.color_intensity
                );
                assert!(
                    (u.color_intensity.w - cone::cone_intensity_from_lumens(lamp.0)).abs() < 1e-3,
                    "initial cone intensity must match cone_intensity_from_lumens({})",
                    lamp.0
                );
            }
        }

        let sample_cones = |app: &mut App, time_of_day: TimeOfDay, weather: Weather| {
            let clock = phase(time_of_day, weather);
            app.insert_resource(Sky(clock))
                .insert_resource(Shade::from(clock));
            app.update();
            let world = app.world_mut();
            let rows: Vec<_> = world
                .query::<(
                    &GaslampCone,
                    &MeshMaterial3d<GaslampConeUniform>,
                    &Visibility,
                )>()
                .iter(world)
                .map(|(c, m, v)| (c.lamp, m.0.clone(), *v))
                .collect();
            let assets = world.resource::<Assets<GaslampConeUniform>>();
            let mut out = Vec::with_capacity(rows.len());
            for (lamp, handle, vis) in rows {
                let lumens = world.get::<Lantern>(lamp).unwrap().0;
                let light = world.get::<PointLight>(lamp).unwrap().intensity;
                let u = *assets.get(&handle).unwrap();
                out.push((lumens, light, u, vis));
            }
            out
        };

        // Spawn a standalone street-prop lantern without ConeAttached to verify
        // attach_missing_cones attaches a child GaslampCone on the next Update tick.
        let prop_lamp = app
            .world_mut()
            .spawn((
                RegionVisual,
                lantern(3600.0),
                Transform::from_translation(centre + Vec3::Y * 3.0),
            ))
            .id();

        // Daytime: lamps are off, cones are hidden and zeroed.
        let midday = sample_cones(&mut app, TimeOfDay::Midday, Weather::Clear);
        assert_eq!(
            midday.len(),
            expected_sites.len() + 1,
            "attach_missing_cones must attach a GaslampCone to standalone lanterns"
        );
        {
            let world = app.world_mut();
            assert!(
                world.get::<ConeAttached>(prop_lamp).is_some(),
                "attach_missing_cones must mark standalone lantern with ConeAttached"
            );
            let prop_cones: Vec<(Entity, Option<&ChildOf>, Option<&RegionVisual>)> = world
                .query::<(
                    Entity,
                    &GaslampCone,
                    Option<&ChildOf>,
                    Option<&RegionVisual>,
                )>()
                .iter(world)
                .filter(|(_, cone, _, _)| cone.lamp == prop_lamp)
                .map(|(entity, _, parent, region_visual)| (entity, parent, region_visual))
                .collect();
            assert_eq!(prop_cones.len(), 1);
            assert_eq!(prop_cones[0].1.map(ChildOf::parent), Some(prop_lamp));
            assert!(
                prop_cones[0].2.is_none(),
                "child GaslampCone must not carry RegionVisual"
            );
        }
        assert!(midday.iter().all(|(_, light, u, vis)| {
            *light == 0.0 && u.color_intensity.w == 0.0 && *vis == Visibility::Hidden
        }));

        // Dusk clear: cones active, warm intensity matches lumens * shelter_gain, sigma_s == MIST_CLEAR.
        let dusk_clear = sample_cones(&mut app, TimeOfDay::Dusk, Weather::Clear);
        assert!(dusk_clear.iter().all(|(lumens, light, u, vis)| {
            *vis == Visibility::Inherited
                && (*light - *lumens).abs() < 1e-2
                && u.color_intensity.w >= cone::cone_intensity_from_lumens(*light) - 1e-3
                && (u.scatter_params.x - MIST_CLEAR).abs() < 1e-5
        }));

        // Dusk rain: scattering density rises to MIST_RAIN while keeping lamps lit.
        let dusk_rain = sample_cones(&mut app, TimeOfDay::Dusk, Weather::Rain);
        assert!(dusk_rain.iter().all(|(_, _, u, vis)| {
            *vis == Visibility::Inherited
                && (u.scatter_params.x - MIST_RAIN).abs() < 1e-5
                && u.scatter_params.x > MIST_CLEAR
        }));

        // Night storm: cone intensity increases with NIGHT_LAMP_GAIN over Dusk.
        let night_storm = sample_cones(&mut app, TimeOfDay::Night, Weather::Storm);
        for (dusk, night) in dusk_rain.iter().zip(&night_storm) {
            assert_eq!(night.3, Visibility::Inherited);
            assert!(
                night.2.color_intensity.w > dusk.2.color_intensity.w,
                "night cone intensity ({}) must exceed dusk ({})",
                night.2.color_intensity.w,
                dusk.2.color_intensity.w
            );
            assert!((night.2.scatter_params.x - MIST_RAIN).abs() < 1e-5);
        }

        // Steady-state glow update performs zero heap allocations and zero redundant uploads,
        // even when swaying lanterns move every frame.
        let tick_before = app
            .world()
            .resource_ref::<Assets<GaslampConeUniform>>()
            .last_changed();
        {
            let world = app.world_mut();
            for mut pose in world
                .query_filtered::<&mut Transform, With<Lantern>>()
                .iter_mut(world)
            {
                pose.translation += Vec3::new(0.12, -0.02, 0.08);
            }
            let mut glow_sys = IntoSystem::into_system(glow);
            glow_sys.initialize(world);
            glow_sys.run((), world).unwrap();
            let allocs = crate::heap::allocs(|| {
                glow_sys.run((), world).unwrap();
            });
            assert_eq!(
                allocs, 0,
                "steady-state cone update must perform 0 heap allocations"
            );
        }
        let tick_after = app
            .world()
            .resource_ref::<Assets<GaslampConeUniform>>()
            .last_changed();
        assert_eq!(
            tick_before, tick_after,
            "swaying lamps must not trigger per-frame uniform re-uploads"
        );

        // Effects::NONE disables cones even at Night/Storm.
        app.insert_resource(Effects::NONE);
        let disabled = sample_cones(&mut app, TimeOfDay::Night, Weather::Storm);
        assert!(
            disabled
                .iter()
                .all(|(_, _, u, vis)| { u.color_intensity.w == 0.0 && *vis == Visibility::Hidden })
        );

        // Despawning all RegionVisual entities (region transition) must cleanly
        // despawn both lanterns and their child GaslampCone entities with zero errors.
        {
            let world = app.world_mut();
            let visuals: Vec<Entity> = world
                .query_filtered::<Entity, With<RegionVisual>>()
                .iter(world)
                .collect();
            assert!(!visuals.is_empty());
            for entity in visuals {
                assert!(
                    world.despawn(entity),
                    "RegionVisual entity {entity:?} was already despawned (double-despawn)"
                );
            }
            assert_eq!(
                world.query::<&Lantern>().iter(world).count(),
                0,
                "all lanterns must be despawned on region transition"
            );
            assert_eq!(
                world.query::<&GaslampCone>().iter(world).count(),
                0,
                "all child GaslampCone entities must be recursively despawned with their parent"
            );
        }
    }

    #[test]
    fn plaza_svf_gi_resource_bakes_64kib_and_modulates_eave_shelter() {
        let bundle = elnath_worldgen::generate(crate::REGION).unwrap();
        let centre = Vec3::from_array(bundle.region.settlement.centre.metres());
        let valley = Valley::new(&bundle.region);
        assert!(!valley.houses.is_empty());

        let house = &valley.houses[0];
        let house_base = Vec3::from_array(house.base.metres());
        let [w, _, _] = house.size_mm.map(|mm| mm as f32 / 1000.0);
        let under_eave_pos = house_base + Vec3::new(w * 0.5 + EAVE_M * 0.45, 1.5, 0.0);
        let open_plaza_pos = centre + Vec3::Y * 1.5;

        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<Pane>>()
            .init_resource::<Assets<GaslampConeUniform>>()
            .insert_resource(Effects::FULL)
            .add_systems(Update, attach_missing_cones);

        {
            let world = app.world_mut();
            let mut meshes = world.remove_resource::<Assets<Mesh>>().unwrap();
            let mut materials = world.remove_resource::<Assets<StandardMaterial>>().unwrap();
            let mut panes = world.remove_resource::<Assets<Pane>>().unwrap();
            let mut cones = world
                .remove_resource::<Assets<GaslampConeUniform>>()
                .unwrap();
            spawn(
                &mut world.commands(),
                &mut meshes,
                (&mut materials, &mut panes, None),
                Some(&mut cones),
                &valley,
                centre,
                (None, None),
            );
            world.insert_resource(meshes);
            world.insert_resource(materials);
            world.insert_resource(panes);
            world.insert_resource(cones);
            world.insert_resource(valley);
            world.flush();
        }

        // Verify PlazaSvfGi baked exact 65,536 B from the plaza buildings.
        {
            let gi = app.world().resource::<PlazaSvfGi>();
            assert_eq!(gi.byte_len(), svf_gi::SVF_MAP_BYTES);
            assert_eq!(gi.byte_len(), 65_536);
            assert_eq!(
                gi.building_count(),
                bundle.region.settlement.buildings.len()
            );

            let valley = app.world().resource::<Valley>();
            let eave_h = gi.eave_height_m();
            let plaza_ground = valley
                .ground
                .get_height_at(open_plaza_pos.x, open_plaza_pos.z);
            let eave_ground = valley
                .ground
                .get_height_at(under_eave_pos.x, under_eave_pos.z);

            let open_sample = gi.sample_world_xyz(open_plaza_pos, plaza_ground, eave_h);
            let eave_sample = gi.sample_world_xyz(under_eave_pos, eave_ground, eave_h);
            let above_roof = gi.sample_world_xyz(
                under_eave_pos.with_y(eave_ground + eave_h + 2.0),
                eave_ground,
                eave_h,
            );

            assert!(
                eave_sample.eave_shelter > open_sample.eave_shelter + 0.5,
                "under-eave shelter ({}) must exceed open plaza ({})",
                eave_sample.eave_shelter,
                open_sample.eave_shelter
            );
            assert!(
                open_sample.svf > eave_sample.svf,
                "open plaza SVF ({}) must exceed under-eave SVF ({})",
                open_sample.svf,
                eave_sample.svf
            );
            assert!(
                above_roof.eave_shelter < 1e-4 && (above_roof.svf - 1.0).abs() < 1e-4,
                "sample above eave height must fade to open sky, got {above_roof:?}"
            );
        }

        // Verify attach_missing_cones caches rest-position shelter_gain from PlazaSvfGi:
        // a lamp hung under an eave gets a higher cached shelter_gain than one in the open plaza.
        let open_lamp = app
            .world_mut()
            .spawn((
                RegionVisual,
                lantern(STREET_LUMENS),
                Transform::from_translation(open_plaza_pos),
            ))
            .id();
        let eave_lamp = app
            .world_mut()
            .spawn((
                RegionVisual,
                lantern(STREET_LUMENS),
                Transform::from_translation(open_plaza_pos),
                Sway {
                    hold: Hold::Lantern,
                    rest: Transform::from_translation(under_eave_pos),
                    pivot: under_eave_pos + Vec3::Y * 0.5,
                },
            ))
            .id();
        app.update();

        let mut open_gain = None;
        let mut eave_gain = None;
        let world = app.world_mut();
        for cone in world.query::<&GaslampCone>().iter(world) {
            if cone.lamp == open_lamp {
                open_gain = Some(cone.shelter_gain);
            } else if cone.lamp == eave_lamp {
                eave_gain = Some(cone.shelter_gain);
            }
        }
        let open_gain = open_gain.expect("open plaza lantern should get a GaslampCone");
        let eave_gain = eave_gain.expect("eave lantern should get a GaslampCone");
        assert!(
            eave_gain > open_gain + 0.08,
            "eave lamp cached shelter_gain ({eave_gain}) must exceed open plaza ({open_gain})"
        );
    }

    #[test]
    fn steady_sky_and_wind_are_not_marked_changed() {
        let mut app = App::new();
        let atlas = elnath_sim::Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        app.insert_resource(crate::RegionJournal::new(atlas))
            .insert_resource(WindPreset::Calm)
            .init_resource::<Time>()
            .add_systems(Update, (read_sky, blow).chain());
        app.update();
        let ticks = |app: &App| {
            let world = app.world();
            (
                world.resource_ref::<Sky>().last_changed(),
                world.resource_ref::<EnvironmentWind>().last_changed(),
            )
        };
        let clock = app.world().resource::<Sky>().0;
        let calm = *app.world().resource::<EnvironmentWind>();
        let steady = ticks(&app);
        for _ in 0..4 {
            app.world_mut().resource_mut::<Time>().advance_by(FRAME);
            app.update();
            assert_eq!(ticks(&app), steady);
        }

        // A stale clock is replaced and a new wind lands on the same frame.
        app.world_mut().resource_mut::<Sky>().0 = phase(TimeOfDay::Night, Weather::Storm);
        app.insert_resource(WindPreset::Gale);
        app.world_mut().resource_mut::<Time>().advance_by(FRAME);
        let stale = ticks(&app).0;
        app.update();
        assert_eq!(app.world().resource::<Sky>().0, clock);
        assert_ne!(ticks(&app).0, stale);
        assert_ne!(ticks(&app).1, steady.1);
        assert_ne!(*app.world().resource::<EnvironmentWind>(), calm);
    }
}
