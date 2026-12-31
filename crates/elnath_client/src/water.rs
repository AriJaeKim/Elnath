//! Prepass-excluded water optics, dual-layer Voronoi shore caustics, and
//! wrap-diffuse snow subsurface scattering (Wave P3-D / P53).
//!
//! The shader does the optics. The same formulas in Rust are the reference its
//! tests check, so they are compiled for tests only.
//!
//! The plaza pool wears [`WaterOptics`]. [`soak`] keeps its rain and night
//! lanes on the [`Shade`] every other surface reads. The tint of the hour and
//! the haze come from the camera's fog, as they do on terrain and masonry.
//!
//! Strictly presentation-only: reads no simulation authority, writes no
//! `Journal` intents, and performs zero heap allocations during optical
//! evaluation. Every formula mirrors `water.wesl` so deterministic CPU unit
//! tests verify optical and NaN/Inf invariants without requiring a GPU.

#[cfg(test)]
use crate::scenery::{hour, hour_light, slate};
use crate::{masonry, scenery::Shade};
use bevy::{
    asset::uuid_handle,
    ecs::system::SystemParamItem,
    prelude::*,
    render::{
        render_resource::{
            AsBindGroup, AsBindGroupError, BindGroupBuilder, BindGroupLayout, BindGroupLayoutEntry,
            ShaderType,
        },
        renderer::RenderDevice,
    },
    shader::ShaderRef,
};
use elnath_sim::TimeOfDay;
#[cfg(test)]
use std::f32::consts::TAU;

/// Handle for the embedded `water.wesl` fragment shader.
pub const SHADER: Handle<Shader> = uuid_handle!("4f2c9a6e-8b14-4d3b-9c52-1a7e6f0d8b31");

/// Minimum safe denominator guarding divisions and vector normalization.
pub const MIN_DENOM: f32 = 1e-5;
/// Standard air-to-water normal-incidence Schlick Fresnel reflectance (`n ≈ 1.333`).
pub const DEFAULT_FRESNEL_F0: f32 = 0.02;
/// Time wrap period in seconds keeping trigonometric phases bounded for extreme times.
#[cfg(test)]
pub const TIME_WRAP_PERIOD_S: f32 = 4096.0;
/// Maximum finite coordinate/time magnitude accepted before period wrapping.
#[cfg(test)]
pub const MAX_WRAP_INPUT: f32 = 1.0e9;
/// Maximum finite water depth evaluated in metres.
pub const MAX_DEPTH_M: f32 = 1000.0;
/// Maximum finite Beer-Lambert extinction coefficient in `1/m`.
pub const MAX_EXTINCTION_INV_M: f32 = 20.0;
/// Maximum linear RGB channel intensity for water and snow SSS tints.
pub const MAX_TINT_CHANNEL: f32 = 4.0;
/// Maximum ripple height amplitude in metres.
pub const MAX_RIPPLE_AMP_M: f32 = 0.5;
/// Maximum ripple spatial frequency in `rad/m`.
pub const MAX_RIPPLE_FREQ_RAD_M: f32 = 64.0;
/// Maximum ripple angular speed magnitude in `rad/s`.
pub const MAX_RIPPLE_SPEED_RAD_S: f32 = 64.0;
/// Maximum caustic gain multiplier.
pub const MAX_CAUSTIC_SCALE: f32 = 4.0;
/// Default shallow-shore foam band width in metres.
pub const DEFAULT_FOAM_BAND_M: f32 = 0.35;
/// Default Beer-Lambert extinction `(R, G, B)` in `1/m` (red absorbs fastest).
pub const DEFAULT_EXTINCTION_INV_M: Vec3 = Vec3::new(0.42, 0.14, 0.06);
/// Default linear RGB snow subsurface scattering tint.
pub const DEFAULT_SNOW_SSS: Vec3 = Vec3::new(0.55, 0.72, 0.92);
/// Default caustic depth fade distance in metres.
pub const DEFAULT_CAUSTIC_FADE_DEPTH_M: f32 = 3.5;

// Exact Pythagorean unit wave directions matching `water.wesl`.
#[cfg(test)]
const RIPPLE_DIR_1: Vec2 = Vec2::new(0.8, 0.6);
#[cfg(test)]
const RIPPLE_DIR_2: Vec2 = Vec2::new(-0.28, 0.96);
#[cfg(test)]
const RIPPLE_OCTAVE_2_WEIGHT: f32 = 0.55;
#[cfg(test)]
const RIPPLE_OCTAVE_2_FREQ: f32 = 1.73;
#[cfg(test)]
const RIPPLE_OCTAVE_2_SPEED: f32 = -1.37;
#[cfg(test)]
const RIPPLE_RAIN_BOOST: f32 = 0.35;

#[cfg(test)]
const RING_CELLS_A: f32 = 3.0;
#[cfg(test)]
const RING_CELLS_B: f32 = 5.0;
#[cfg(test)]
const RING_GROWTH: f32 = 0.24;
#[cfg(test)]
const RING_WAVE: f32 = 40.0;
#[cfg(test)]
const RING_TIGHTNESS: f32 = 600.0;
#[cfg(test)]
const RING_SLOPE: f32 = 0.3;
#[cfg(test)]
const RING_AA_START: f32 = 0.03;
#[cfg(test)]
const RING_AA_END: f32 = 0.08;

#[cfg(test)]
const CAUSTIC_SCALE_A: f32 = 0.85;
#[cfg(test)]
const CAUSTIC_SCALE_B: f32 = 1.31;
#[cfg(test)]
const CAUSTIC_SPEED_A: Vec2 = Vec2::new(0.14, 0.09);
#[cfg(test)]
const CAUSTIC_SPEED_B: Vec2 = Vec2::new(-0.11, 0.16);
#[cfg(test)]
const CAUSTIC_EDGE_WIDTH: f32 = 0.32;
#[cfg(test)]
const CAUSTIC_SHARPNESS: f32 = 2.6;
#[cfg(test)]
const CAUSTIC_RAIN_ATTEN: f32 = 0.70;
#[cfg(test)]
const CAUSTIC_NIGHT_ATTEN: f32 = 0.85;

#[cfg(test)]
const FOAM_COLOR: Vec3 = Vec3::new(0.82, 0.88, 0.92);
#[cfg(test)]
const SKY_ZENITH_COLOR: Vec3 = Vec3::new(0.24, 0.38, 0.56);
#[cfg(test)]
const SKY_HORIZON_COLOR: Vec3 = Vec3::new(0.62, 0.72, 0.82);
#[cfg(test)]
const HAZE_LEVEL: f32 = 0.8;

#[cfg(test)]
const GLITTER_SIGMA_ALONG: f32 = 0.11;
#[cfg(test)]
const GLITTER_SIGMA_CROSS: f32 = 0.045;
#[cfg(test)]
const GLITTER_PEAK: f32 = 1.5;
#[cfg(test)]
const GLITTER_FRESNEL_GAIN: f32 = 40.0;
#[cfg(test)]
const GLITTER_RAIN_ATTEN: f32 = 0.85;
#[cfg(test)]
const GLITTER_MAX_VARIANCE: f32 = 0.25;
#[cfg(test)]
const GLITTER_HORIZON_FADE: f32 = 0.08;
#[cfg(test)]
const GLITTER_REFERENCE_LUX: f32 = 15500.0;

/// Inserts the embedded `water.wesl` shader into `shaders` under [`SHADER`].
pub fn insert_shader(shaders: &mut Assets<Shader>) -> bool {
    shaders
        .insert(
            SHADER.id(),
            Shader::from_wesl(
                concat!(include_str!("water.wesl"), "\n", include_str!("mist.wgsl")),
                "elnath_water.wesl",
            ),
        )
        .is_ok()
}

/// Registers the embedded `water.wesl` shader, `MaterialPlugin<WaterOptics>` and
/// the weather. The plugin needs a renderer; tests call [`controls`] alone.
pub fn register(app: &mut App) {
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let _ = insert_shader(&mut shaders);
    }
    app.add_plugins(MaterialPlugin::<WaterOptics>::default());
    controls(app);
}

/// Keeps every [`WaterOptics`] on the weather and hour the atmosphere shows.
pub(crate) fn controls(app: &mut App) {
    app.add_systems(Update, soak.after(crate::atmosphere::ease));
}

/// Gives an entity its own water. Without a material store, as in tests that
/// have no renderer, the entity is left bare.
pub(crate) fn pour(optics: WaterOptics) -> impl EntityCommand {
    move |mut entity: EntityWorldMut| {
        let material = entity.world_scope(|world| {
            let mut waters = world.get_resource_mut::<Assets<WaterOptics>>()?;
            Some(waters.add(optics))
        });
        if let Some(material) = material {
            entity.insert(MeshMaterial3d(material));
        }
    }
}

/// Also catches water streamed in after the weather last changed. Only stale
/// materials are touched, so settled water is not uploaded again.
fn soak(
    shade: Res<Shade>,
    mut waters: ResMut<Assets<WaterOptics>>,
    mut stale: Local<Vec<AssetId<WaterOptics>>>,
) {
    if !shade.is_changed() && !waters.is_changed() {
        return;
    }
    stale.extend(
        waters
            .iter()
            .filter(|(_, water)| **water != water.under(&shade))
            .map(|(id, _)| id),
    );
    for id in stale.drain(..) {
        if let Some(mut water) = waters.get_mut(id) {
            *water = water.under(&shade);
        }
    }
}

/// Prepass-excluded water optics uniform and Bevy [`Material`].
///
/// Packed strictly into six 16-byte WGSL `vec4<f32>` lanes (`96` bytes total,
/// `16`-byte aligned) with zero implicit padding so `#[repr(C, align(16))]`,
/// `ShaderType`, and `water.wesl` share an identical byte layout.
///
/// Uniform fields are private so external callers construct instances only
/// through [`Default`] or [`WaterOptics::builder`] (which enforces
/// [`WaterOptics::sanitized`]), keeping GPU uniform uploads finite and
/// domain-bounded for `water.wesl`.
#[repr(C, align(16))]
#[derive(Asset, TypePath, ShaderType, Debug, Clone, Copy, PartialEq)]
pub struct WaterOptics {
    /// RGB Beer-Lambert extinction coefficients (`1/m`); W = shallow-shore foam band width (`m`).
    extinction_and_foam: Vec4,
    /// RGB shallow linear tint; W = Schlick Fresnel `F0` (default `0.02`).
    shallow_tint_and_f0: Vec4,
    /// RGB deep linear tint; W = caustic intensity scale.
    deep_tint_and_caustics: Vec4,
    /// X = ripple amplitude (`m`), Y = frequency (`rad/m`), Z = speed (`rad/s`), W = rain wetness `[0, 1]`.
    ripple_and_rain: Vec4,
    /// X = night factor `[0, 1]`, Y = caustic depth fade (`m`), Z = snow SSS wrap `[0, 1]`, W = snow coverage `[0, 1]`.
    climate_and_snow: Vec4,
    /// RGB snow subsurface scattering tint (linear); W = minimum water alpha `[0, 1]`.
    snow_sss_and_alpha: Vec4,
}

// Bind the existing masonry image separately so the material remains a
// copyable six-lane uniform. Bevy handles sampler validation and image retry.
#[derive(AsBindGroup)]
pub struct WaterBindings {
    #[uniform(0)]
    optics: WaterOptics,
    #[texture(1)]
    #[sampler(2)]
    floor: Handle<Image>,
}

impl AsBindGroup for WaterOptics {
    type Data = ();
    type Param = <WaterBindings as AsBindGroup>::Param;

    fn label() -> &'static str {
        WaterBindings::label()
    }

    fn bind_group_data(&self) {}

    fn bind_group_layout_entries(device: &RenderDevice, force: bool) -> Vec<BindGroupLayoutEntry> {
        WaterBindings::bind_group_layout_entries(device, force)
    }

    fn build_bind_group(
        &self,
        layout: &BindGroupLayout,
        device: &RenderDevice,
        param: &mut SystemParamItem<'_, '_, Self::Param>,
        force: bool,
        output: &mut BindGroupBuilder,
    ) -> Result<(), AsBindGroupError> {
        WaterBindings {
            optics: *self,
            floor: masonry::slate_albedo(),
        }
        .build_bind_group(layout, device, param, force, output)
    }
}

/// Validated builder for [`WaterOptics`] uniforms.
///
/// Stages raw lane overrides and enforces [`WaterOptics::sanitized`] on
/// [`Self::build`] so non-finite or out-of-range uniform values cannot reach
/// GPU uniform buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterOpticsBuilder {
    raw: WaterOptics,
}

impl WaterOpticsBuilder {
    /// Sets RGB Beer-Lambert extinction (`1/m`) and shallow-shore foam band (`m`).
    pub fn extinction_and_foam(mut self, value: Vec4) -> Self {
        self.raw.extinction_and_foam = value;
        self
    }

    /// Sets RGB shallow linear tint and Schlick Fresnel `F0`.
    #[cfg(test)]
    pub fn shallow_tint_and_f0(mut self, value: Vec4) -> Self {
        self.raw.shallow_tint_and_f0 = value;
        self
    }

    /// Sets RGB deep linear tint and caustic intensity scale.
    #[cfg(test)]
    pub fn deep_tint_and_caustics(mut self, value: Vec4) -> Self {
        self.raw.deep_tint_and_caustics = value;
        self
    }

    /// Sets ripple amplitude (`m`), frequency (`rad/m`), speed (`rad/s`), and rain wetness `[0, 1]`.
    pub fn ripple_and_rain(mut self, value: Vec4) -> Self {
        self.raw.ripple_and_rain = value;
        self
    }

    /// Sets night factor `[0, 1]`, caustic depth fade (`m`), snow SSS wrap `[0, 1]`, and snow coverage `[0, 1]`.
    pub fn climate_and_snow(mut self, value: Vec4) -> Self {
        self.raw.climate_and_snow = value;
        self
    }

    /// Sets linear RGB snow SSS tint and minimum water alpha `[0, 1]`.
    pub fn snow_sss_and_alpha(mut self, value: Vec4) -> Self {
        self.raw.snow_sss_and_alpha = value;
        self
    }

    /// Consumes the builder and returns a finite, domain-clamped [`WaterOptics`].
    pub fn build(self) -> WaterOptics {
        self.raw.sanitized()
    }
}

impl Default for WaterOptics {
    fn default() -> Self {
        Self {
            extinction_and_foam: DEFAULT_EXTINCTION_INV_M.extend(DEFAULT_FOAM_BAND_M),
            shallow_tint_and_f0: Vec4::new(0.16, 0.34, 0.36, DEFAULT_FRESNEL_F0),
            deep_tint_and_caustics: Vec4::new(0.02, 0.06, 0.11, 0.55),
            ripple_and_rain: Vec4::new(0.045, 2.4, 1.6, 0.0),
            climate_and_snow: Vec4::new(0.0, DEFAULT_CAUSTIC_FADE_DEPTH_M, 0.45, 0.0),
            snow_sss_and_alpha: DEFAULT_SNOW_SSS.extend(0.18),
        }
    }
}

impl WaterOptics {
    /// Returns a validated [`WaterOpticsBuilder`] initialized with defaults.
    pub fn builder() -> WaterOpticsBuilder {
        WaterOpticsBuilder::default()
    }

    /// The same water in the weather and at the hour on screen. Rain follows the
    /// wetness that rings painted water and soaks the paving. Neither the
    /// weather nor the clock has a snow state yet, so coverage is always 0.
    pub(crate) fn under(&self, shade: &Shade) -> Self {
        let night = f32::from(shade.time == TimeOfDay::Night);
        let mut ripple = self.ripple_and_rain;
        ripple.w = shade.wet;
        let mut climate = self.climate_and_snow;
        climate.x = night;
        climate.w = 0.;
        WaterOpticsBuilder { raw: *self }
            .ripple_and_rain(ripple)
            .climate_and_snow(climate)
            .build()
    }

    /// Water meshes are excluded from the depth/normal prepass so underlying
    /// opaque geometry remains intact for depth-based absorption and foam.
    pub const fn prepass_enabled() -> bool {
        false
    }

    /// Read-only accessor for RGB Beer-Lambert extinction (`1/m`) and foam band (`m`).
    #[cfg(test)]
    pub const fn extinction_and_foam(&self) -> Vec4 {
        self.extinction_and_foam
    }

    /// Read-only accessor for RGB shallow tint and Schlick Fresnel `F0`.
    #[cfg(test)]
    pub const fn shallow_tint_and_f0(&self) -> Vec4 {
        self.shallow_tint_and_f0
    }

    /// Read-only accessor for RGB deep tint and caustic intensity scale.
    #[cfg(test)]
    pub const fn deep_tint_and_caustics(&self) -> Vec4 {
        self.deep_tint_and_caustics
    }

    /// Read-only accessor for ripple amplitude, frequency, speed, and rain wetness.
    #[cfg(test)]
    pub const fn ripple_and_rain(&self) -> Vec4 {
        self.ripple_and_rain
    }

    /// Read-only accessor for night factor, caustic depth fade, snow SSS wrap, and coverage.
    #[cfg(test)]
    pub const fn climate_and_snow(&self) -> Vec4 {
        self.climate_and_snow
    }

    /// Read-only accessor for snow SSS tint and minimum water alpha.
    #[cfg(test)]
    pub const fn snow_sss_and_alpha(&self) -> Vec4 {
        self.snow_sss_and_alpha
    }

    /// Returns `true` iff every scalar lane in the uniform struct is finite.
    #[cfg(test)]
    pub fn is_finite(&self) -> bool {
        self.extinction_and_foam.is_finite()
            && self.shallow_tint_and_f0.is_finite()
            && self.deep_tint_and_caustics.is_finite()
            && self.ripple_and_rain.is_finite()
            && self.climate_and_snow.is_finite()
            && self.snow_sss_and_alpha.is_finite()
    }

    /// Returns a sanitized copy with every non-finite lane replaced by its
    /// default and every optical parameter clamped to its valid physical domain.
    pub fn sanitized(&self) -> Self {
        let def = Self::default();
        Self {
            extinction_and_foam: Vec4::new(
                sanitize_clamp(
                    self.extinction_and_foam.x,
                    def.extinction_and_foam.x,
                    0.0,
                    MAX_EXTINCTION_INV_M,
                ),
                sanitize_clamp(
                    self.extinction_and_foam.y,
                    def.extinction_and_foam.y,
                    0.0,
                    MAX_EXTINCTION_INV_M,
                ),
                sanitize_clamp(
                    self.extinction_and_foam.z,
                    def.extinction_and_foam.z,
                    0.0,
                    MAX_EXTINCTION_INV_M,
                ),
                sanitize_clamp(
                    self.extinction_and_foam.w,
                    def.extinction_and_foam.w,
                    0.0,
                    MAX_DEPTH_M,
                ),
            ),
            shallow_tint_and_f0: Vec4::new(
                sanitize_clamp(
                    self.shallow_tint_and_f0.x,
                    def.shallow_tint_and_f0.x,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.shallow_tint_and_f0.y,
                    def.shallow_tint_and_f0.y,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.shallow_tint_and_f0.z,
                    def.shallow_tint_and_f0.z,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.shallow_tint_and_f0.w,
                    def.shallow_tint_and_f0.w,
                    0.0,
                    1.0,
                ),
            ),
            deep_tint_and_caustics: Vec4::new(
                sanitize_clamp(
                    self.deep_tint_and_caustics.x,
                    def.deep_tint_and_caustics.x,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.deep_tint_and_caustics.y,
                    def.deep_tint_and_caustics.y,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.deep_tint_and_caustics.z,
                    def.deep_tint_and_caustics.z,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.deep_tint_and_caustics.w,
                    def.deep_tint_and_caustics.w,
                    0.0,
                    MAX_CAUSTIC_SCALE,
                ),
            ),
            ripple_and_rain: Vec4::new(
                sanitize_clamp(
                    self.ripple_and_rain.x,
                    def.ripple_and_rain.x,
                    0.0,
                    MAX_RIPPLE_AMP_M,
                ),
                sanitize_clamp(
                    self.ripple_and_rain.y,
                    def.ripple_and_rain.y,
                    0.0,
                    MAX_RIPPLE_FREQ_RAD_M,
                ),
                sanitize_clamp(
                    self.ripple_and_rain.z,
                    def.ripple_and_rain.z,
                    -MAX_RIPPLE_SPEED_RAD_S,
                    MAX_RIPPLE_SPEED_RAD_S,
                ),
                sanitize_clamp(self.ripple_and_rain.w, def.ripple_and_rain.w, 0.0, 1.0),
            ),
            climate_and_snow: Vec4::new(
                sanitize_clamp(self.climate_and_snow.x, def.climate_and_snow.x, 0.0, 1.0),
                sanitize_clamp(
                    self.climate_and_snow.y,
                    def.climate_and_snow.y,
                    MIN_DENOM,
                    MAX_DEPTH_M,
                ),
                sanitize_clamp(self.climate_and_snow.z, def.climate_and_snow.z, 0.0, 1.0),
                sanitize_clamp(self.climate_and_snow.w, def.climate_and_snow.w, 0.0, 1.0),
            ),
            snow_sss_and_alpha: Vec4::new(
                sanitize_clamp(
                    self.snow_sss_and_alpha.x,
                    def.snow_sss_and_alpha.x,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.snow_sss_and_alpha.y,
                    def.snow_sss_and_alpha.y,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.snow_sss_and_alpha.z,
                    def.snow_sss_and_alpha.z,
                    0.0,
                    MAX_TINT_CHANNEL,
                ),
                sanitize_clamp(
                    self.snow_sss_and_alpha.w,
                    def.snow_sss_and_alpha.w,
                    0.0,
                    1.0,
                ),
            ),
        }
    }

    /// Alias for [`Self::sanitized`] returning a finite, domain-clamped copy.
    #[cfg(test)]
    pub fn validated(&self) -> Self {
        self.sanitized()
    }

    /// CPU reference evaluator matching `water.wesl` fragment shading, less the
    /// sun and moon glitter, which [`sun_glitter`] and [`glitter_light`] mirror.
    #[cfg(test)]
    pub fn evaluate_surface(&self, sample: WaterSurfaceSample) -> WaterOpticsOutput {
        self.evaluate_with_floor(sample, Vec2::ZERO, |_| masonry::SLATE_MEAN.into())
    }

    #[cfg(test)]
    fn evaluate_with_floor(
        &self,
        sample: WaterSurfaceSample,
        local_xz: Vec2,
        albedo: impl FnOnce(Vec2) -> Vec3,
    ) -> WaterOpticsOutput {
        let u = self.sanitized();
        let view_dir = safe_normalize(sample.view_dir, Vec3::Y);
        let sun_dir = safe_normalize(sample.sun_dir, Vec3::Y);
        let depth_m = sanitize_clamp(sample.depth_m, 0.0, 0.0, MAX_DEPTH_M);
        let rain = u.ripple_and_rain.w;
        let night = u.climate_and_snow.x;

        // The reference has no screen, so its pixel is infinitely small.
        let normal = tilted_normal(
            analytic_ripple_normal(
                sample.world_xz,
                sample.time_s,
                u.ripple_and_rain.x,
                u.ripple_and_rain.y,
                u.ripple_and_rain.z,
                rain,
            ),
            rain_ring_slope(sample.world_xz, sample.time_s, rain, 0.0),
        );
        let transmittance = beer_lambert_transmittance(depth_m, u.extinction_and_foam.truncate());
        let foam = shore_foam_mask(depth_m, u.extinction_and_foam.w);
        let cos_theta = normal.dot(view_dir).clamp(0.0, 1.0);
        let fresnel = schlick_fresnel(cos_theta, u.shallow_tint_and_f0.w);
        let caustics = shore_caustics(
            sample.world_xz,
            sample.time_s,
            depth_m,
            u.climate_and_snow.y,
            u.deep_tint_and_caustics.w,
            rain,
            night,
        );

        let floor_uv =
            (local_xz + floor_shift_m(normal, view_dir, depth_m)) / masonry::SLATE_TILE_M;
        let detail = (albedo(floor_uv) / Vec3::from(masonry::SLATE_MEAN))
            .clamp(Vec3::splat(0.25), Vec3::splat(2.));
        let gain = Vec3::ONE.lerp(detail, 0.55 * smoothstep(0.08, 0.16, depth_m));
        let shallow_rgb = u.shallow_tint_and_f0.truncate();
        let transmitted = shallow_rgb * gain;
        let deep_rgb = u.deep_tint_and_caustics.truncate();
        let body = Vec3::new(
            lerp(deep_rgb.x, transmitted.x, transmittance.x),
            lerp(deep_rgb.y, transmitted.y, transmittance.y),
            lerp(deep_rgb.z, transmitted.z, transmittance.z),
        );
        let lit_body = body + shallow_rgb * caustics;
        let refl_dir = (-view_dir).reflect(normal);
        let sky_t = refl_dir.y.clamp(0.0, 1.0);
        let day = hour_light(sample.fog);
        let sky_refl = SKY_HORIZON_COLOR.lerp(SKY_ZENITH_COLOR, sky_t) * hour(sample.fog);
        let mut rgb = (lit_body * day).lerp(sky_refl, fresnel);
        rgb = rgb.lerp(FOAM_COLOR * day, foam * 0.75);

        let snow_sss = snow_sss_tint(
            normal,
            sun_dir,
            view_dir,
            u.climate_and_snow.z,
            u.snow_sss_and_alpha.truncate(),
            u.climate_and_snow.w,
        );
        rgb += snow_sss * day;
        rgb = rgb.lerp(slate(sample.fog) * HAZE_LEVEL, mist(sample.distance_m));

        let avg_t = (transmittance.x + transmittance.y + transmittance.z) * (1.0 / 3.0);
        let optical_alpha = (1.0 - avg_t + fresnel * 0.65 + foam * 0.75).clamp(0.0, 1.0);
        let alpha = optical_alpha.max(u.snow_sss_and_alpha.w).clamp(0.0, 1.0);

        WaterOpticsOutput {
            normal,
            transmittance,
            fresnel,
            foam,
            caustics,
            snow_sss,
            color: rgb.max(Vec3::ZERO).extend(alpha),
        }
    }
}

impl Material for WaterOptics {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn enable_prepass() -> bool {
        Self::prepass_enabled()
    }

    fn enable_shadows() -> bool {
        false
    }
}

/// Input sample for the CPU water optics reference evaluator.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg(test)]
pub struct WaterSurfaceSample {
    pub world_xz: Vec2,
    pub depth_m: f32,
    pub time_s: f32,
    pub view_dir: Vec3,
    pub sun_dir: Vec3,
    /// Linear fog colour of the camera, from `scenery::palette`.
    pub fog: Vec3,
    /// Distance from the camera in metres.
    pub distance_m: f32,
}

/// Optical outputs computed by [`WaterOptics::evaluate_surface`].
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg(test)]
pub struct WaterOpticsOutput {
    pub normal: Vec3,
    pub transmittance: Vec3,
    pub fresnel: f32,
    pub foam: f32,
    pub caustics: f32,
    pub snow_sss: Vec3,
    pub color: Vec4,
}

#[inline]
fn sanitize_clamp(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback.clamp(min, max)
    }
}

#[inline]
#[cfg(test)]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
#[cfg(test)]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = (edge1 - edge0).max(MIN_DENOM);
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
#[cfg(test)]
fn wrap_period(value: f32, period: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    let p = if period.is_finite() {
        period.clamp(MIN_DENOM, MAX_WRAP_INPUT)
    } else {
        TIME_WRAP_PERIOD_S
    };
    let v = value.clamp(-MAX_WRAP_INPUT, MAX_WRAP_INPUT);
    (v - (v / p).floor() * p).clamp(0.0, p)
}

#[inline]
#[cfg(test)]
fn wrap_world_xz(world_xz: Vec2) -> Vec2 {
    Vec2::new(
        wrap_period(world_xz.x, TIME_WRAP_PERIOD_S),
        wrap_period(world_xz.y, TIME_WRAP_PERIOD_S),
    )
}

/// Mirrors `mist` in `mist.wgsl`.
#[cfg(test)]
fn mist(distance_m: f32) -> f32 {
    let near = sanitize_clamp(distance_m, 0.0, 0.0, 68.0);
    0.94 * (1.0 - (-0.00044 * (near - 6.0).max(0.0).powi(2)).exp())
}

/// Normalizes `v`, scaling by `max_abs` before squaring so large finite inputs
/// never overflow `length_squared()`, and returning `fallback` for near-zero or
/// non-finite inputs.
#[cfg(test)]
pub fn safe_normalize(v: Vec3, fallback: Vec3) -> Vec3 {
    if !v.is_finite() {
        return fallback;
    }
    let max_abs = v.abs().max_element();
    if !max_abs.is_finite() || max_abs <= MIN_DENOM {
        return fallback;
    }
    let scaled = v / max_abs;
    let len_sq = scaled.length_squared();
    if !len_sq.is_finite() || len_sq <= MIN_DENOM * MIN_DENOM {
        return fallback;
    }
    scaled / len_sq.max(MIN_DENOM * MIN_DENOM).sqrt()
}

/// Beer-Lambert optical transmittance `exp(-depth_m * extinction_rgb)` with
/// clamped finite depth (`>= 0.0`) and non-negative extinction.
#[cfg(test)]
pub fn beer_lambert_transmittance(depth_m: f32, extinction_rgb: Vec3) -> Vec3 {
    let d = sanitize_clamp(depth_m, 0.0, 0.0, MAX_DEPTH_M);
    let ext = Vec3::new(
        sanitize_clamp(
            extinction_rgb.x,
            DEFAULT_EXTINCTION_INV_M.x,
            0.0,
            MAX_EXTINCTION_INV_M,
        ),
        sanitize_clamp(
            extinction_rgb.y,
            DEFAULT_EXTINCTION_INV_M.y,
            0.0,
            MAX_EXTINCTION_INV_M,
        ),
        sanitize_clamp(
            extinction_rgb.z,
            DEFAULT_EXTINCTION_INV_M.z,
            0.0,
            MAX_EXTINCTION_INV_M,
        ),
    );
    Vec3::new((-d * ext.x).exp(), (-d * ext.y).exp(), (-d * ext.z).exp())
}

/// Shallow-shore foam mask active when `0.0 <= depth_m < foam_band_m`.
#[cfg(test)]
pub fn shore_foam_mask(depth_m: f32, foam_band_m: f32) -> f32 {
    if !foam_band_m.is_finite() || foam_band_m <= MIN_DENOM {
        return 0.0;
    }
    let band = foam_band_m.clamp(MIN_DENOM, MAX_DEPTH_M);
    let d = sanitize_clamp(depth_m, 0.0, 0.0, MAX_DEPTH_M);
    if d >= band {
        return 0.0;
    }
    let t = (d / band).clamp(0.0, 1.0);
    1.0 - (t * t * (3.0 - 2.0 * t))
}

/// Schlick Fresnel reflectance (`F0 + (1 - F0) * (1 - cos_theta)^5`).
#[cfg(test)]
pub fn schlick_fresnel(cos_theta: f32, f0: f32) -> f32 {
    let c = sanitize_clamp(cos_theta, 0.0, 0.0, 1.0);
    let base = sanitize_clamp(f0, DEFAULT_FRESNEL_F0, 0.0, 1.0);
    let m = 1.0 - c;
    let m2 = m * m;
    let m5 = m2 * m2 * m;
    base + (1.0 - base) * m5
}

/// Gerstner-free 2-octave animated analytic normal ripples.
///
/// Always returns a finite, upward-facing unit normal even for zero-length
/// inputs, zero amplitude/frequency, or extreme/non-finite timestamps.
#[cfg(test)]
pub fn analytic_ripple_normal(
    world_xz: Vec2,
    time_s: f32,
    amplitude: f32,
    freq_rad_m: f32,
    speed_rad_s: f32,
    rain: f32,
) -> Vec3 {
    let xz = wrap_world_xz(world_xz);
    let amp = sanitize_clamp(amplitude, 0.0, 0.0, MAX_RIPPLE_AMP_M)
        * (1.0 + RIPPLE_RAIN_BOOST * sanitize_clamp(rain, 0.0, 0.0, 1.0));
    let k1 = sanitize_clamp(freq_rad_m, 0.0, 0.0, MAX_RIPPLE_FREQ_RAD_M);
    let k2 = k1 * RIPPLE_OCTAVE_2_FREQ;
    let speed = sanitize_clamp(
        speed_rad_s,
        0.0,
        -MAX_RIPPLE_SPEED_RAD_S,
        MAX_RIPPLE_SPEED_RAD_S,
    );
    let t = wrap_period(time_s, TIME_WRAP_PERIOD_S);

    let p1 = wrap_period(xz.dot(RIPPLE_DIR_1) * k1 + t * speed, TAU);
    let p2 = wrap_period(
        xz.dot(RIPPLE_DIR_2) * k2 + t * speed * RIPPLE_OCTAVE_2_SPEED,
        TAU,
    );
    let c1 = p1.cos() * k1;
    let c2 = p2.cos() * k2 * RIPPLE_OCTAVE_2_WEIGHT;
    let dh_dx = amp * (RIPPLE_DIR_1.x * c1 + RIPPLE_DIR_2.x * c2);
    let dh_dz = amp * (RIPPLE_DIR_1.y * c1 + RIPPLE_DIR_2.y * c2);
    safe_normalize(Vec3::new(-dh_dx, 1.0, -dh_dz), Vec3::Y)
}

#[inline]
#[cfg(test)]
fn voronoi_hash2(cell: Vec2) -> Vec2 {
    let qx = cell.dot(Vec2::new(127.1, 311.7));
    let qy = cell.dot(Vec2::new(269.5, 183.3));
    Vec2::new(
        (qx.sin() * 43_758.547).fract_gl(),
        (qy.sin() * 43_758.547).fract_gl(),
    )
}

#[inline]
#[cfg(test)]
fn voronoi_edge(p: Vec2) -> f32 {
    let base = p.floor();
    let f = Vec2::new(p.x - base.x, p.y - base.y);
    let mut d1 = 8.0_f32;
    let mut d2 = 8.0_f32;
    for oy in -1..=1 {
        for ox in -1..=1 {
            let neighbor = Vec2::new(ox as f32, oy as f32);
            let jitter = Vec2::splat(0.15) + voronoi_hash2(base + neighbor) * 0.70;
            let diff = neighbor + jitter - f;
            let dist = diff.length_squared().max(MIN_DENOM * MIN_DENOM).sqrt();
            if dist < d1 {
                d2 = d1;
                d1 = dist;
            } else if dist < d2 {
                d2 = dist;
            }
        }
    }
    let edge = (d2 - d1).clamp(0.0, 1.0);
    1.0 - smoothstep(0.0, CAUSTIC_EDGE_WIDTH, edge)
}

/// Height gradient of expanding raindrop rings; zero when dry.
#[cfg(test)]
fn rain_ring_slope(world_xz: Vec2, time_s: f32, rain: f32, footprint_m: f32) -> Vec2 {
    let wet = sanitize_clamp(rain, 0.0, 0.0, 1.0);
    let mut slope = Vec2::ZERO;
    if wet <= 0.0 {
        return slope;
    }
    let xz = wrap_world_xz(world_xz);
    let t = wrap_period(time_s, TIME_WRAP_PERIOD_S);
    for (layer, cells) in [(0.0_f32, RING_CELLS_A), (1.0, RING_CELLS_B)] {
        let near = 1.0 - smoothstep(RING_AA_START, RING_AA_END, footprint_m * cells);
        if near <= 0.0 {
            continue;
        }
        let q = xz * cells + Vec2::splat(0.5 * layer);
        let cell = q.floor();
        // Hash the cell's index within the world wrap, so both sides agree.
        let span = cells * TIME_WRAP_PERIOD_S;
        let id = Vec2::new(wrap_period(cell.x, span), wrap_period(cell.y, span));
        let seed = voronoi_hash2(id + Vec2::splat(19.0 * layer));
        let beat = t * (0.9 + 0.5 * seed.x) + seed.y * 7.0;
        let turn = beat.floor();
        let age = beat - turn;
        let drop = Vec2::splat(0.3)
            + 0.4 * voronoi_hash2(id + Vec2::new(wrap_period(turn, 61.0), 37.0 * layer + 5.0));
        let offset = q - cell - drop;
        let reach = offset.length();
        let front = reach - RING_GROWTH * age;
        let envelope = smoothstep(0.0, 0.08, age) * (1.0 - age) * (1.0 - age);
        let window = smoothstep(0.0, 0.04, reach) * (1.0 - smoothstep(0.24, 0.3, reach));
        let wave = (front * RING_WAVE).sin() * (-RING_TIGHTNESS * front * front).exp();
        slope += offset / reach.max(MIN_DENOM) * (wave * envelope * window * near);
    }
    slope * (RING_SLOPE * wet)
}

/// Adds a height gradient to a surface normal. A flat gradient changes nothing.
#[cfg(test)]
fn tilted_normal(n: Vec3, slope: Vec2) -> Vec3 {
    if slope == Vec2::ZERO {
        return n;
    }
    let base = n.xz() / n.y.max(0.05);
    safe_normalize(Vec3::new(base.x - slope.x, 1.0, base.y - slope.y), n)
}

/// Stylized dual-layer Voronoi/interference shore caustics projected by world
/// XZ and time, smoothly faded by depth, rain wetness, and night factor.
#[cfg(test)]
pub fn shore_caustics(
    world_xz: Vec2,
    time_s: f32,
    depth_m: f32,
    fade_depth_m: f32,
    caustic_scale: f32,
    rain: f32,
    night: f32,
) -> f32 {
    let t = wrap_period(time_s, TIME_WRAP_PERIOD_S);
    let wrapped_xz = wrap_world_xz(world_xz);
    let layer_a = voronoi_edge(wrapped_xz * CAUSTIC_SCALE_A + CAUSTIC_SPEED_A * t);
    let layer_b = voronoi_edge(wrapped_xz * CAUSTIC_SCALE_B + CAUSTIC_SPEED_B * t);
    let raw = (0.5 * (layer_a + layer_b) + 0.65 * layer_a * layer_b).clamp(0.0, 1.0);
    let filament = raw.clamp(0.0, 1.0).powf(CAUSTIC_SHARPNESS);

    let d = sanitize_clamp(depth_m, 0.0, 0.0, MAX_DEPTH_M);
    let fade_range = sanitize_clamp(
        fade_depth_m,
        DEFAULT_CAUSTIC_FADE_DEPTH_M,
        MIN_DENOM,
        MAX_DEPTH_M,
    );
    let depth_t = (d / fade_range).clamp(0.0, 1.0);
    let depth_fade = 1.0 - (depth_t * depth_t * (3.0 - 2.0 * depth_t));

    let rain_fade = 1.0 - CAUSTIC_RAIN_ATTEN * sanitize_clamp(rain, 0.0, 0.0, 1.0);
    let night_fade = 1.0 - CAUSTIC_NIGHT_ATTEN * sanitize_clamp(night, 0.0, 0.0, 1.0);
    let scale = sanitize_clamp(caustic_scale, 0.0, 0.0, MAX_CAUSTIC_SCALE);
    scale * filament * depth_fade * rain_fade * night_fade
}

/// Wrap-diffuse subsurface scattering tint for snowy banks and frozen shore rime.
#[cfg(test)]
pub fn snow_sss_tint(
    normal: Vec3,
    light_dir: Vec3,
    view_dir: Vec3,
    wrap: f32,
    sss_rgb: Vec3,
    coverage: f32,
) -> Vec3 {
    let n = safe_normalize(normal, Vec3::Y);
    let l = safe_normalize(light_dir, Vec3::Y);
    let v = safe_normalize(view_dir, Vec3::Y);
    let w = sanitize_clamp(wrap, 0.0, 0.0, 1.0);
    let ndotl = n.dot(l);
    let wrap_diffuse = ((ndotl + w) / (1.0 + w).max(MIN_DENOM)).clamp(0.0, 1.0);
    let terminator = 1.0 - ndotl.clamp(0.0, 1.0);
    let back_dot = (v.dot(-l) * 0.5 + 0.5).clamp(0.0, 1.0);
    let back_scatter = back_dot * back_dot * back_dot * terminator;
    let scatter_weight = wrap_diffuse * 0.5 + wrap_diffuse * terminator + 0.35 * back_scatter;
    let tint = Vec3::new(
        sanitize_clamp(sss_rgb.x, 0.0, 0.0, MAX_TINT_CHANNEL),
        sanitize_clamp(sss_rgb.y, 0.0, 0.0, MAX_TINT_CHANNEL),
        sanitize_clamp(sss_rgb.z, 0.0, 0.0, MAX_TINT_CHANNEL),
    );
    tint * scatter_weight * sanitize_clamp(coverage, 0.0, 0.0, 1.0)
}

#[cfg(test)]
fn sun_glitter(n: Vec3, v: Vec3, l: Vec3, f0: f32, footprint: f32) -> f32 {
    let h = safe_normalize(v + l, Vec3::Y);
    let delta = h.xz() / h.y.max(0.05) - n.xz() / n.y.max(0.05);
    let along = safe_normalize(Vec3::new(l.x, 0.0, l.z), Vec3::X).xz();
    let a = delta.dot(along);
    let c = delta.y * along.x - delta.x * along.y;
    let sigma_a = lerp(
        GLITTER_SIGMA_CROSS,
        GLITTER_SIGMA_ALONG,
        l.xz().length().min(1.0),
    );
    let extra = footprint.clamp(0.0, GLITTER_MAX_VARIANCE);
    let var_a = sigma_a * sigma_a + extra;
    let var_c = GLITTER_SIGMA_CROSS * GLITTER_SIGMA_CROSS + extra;
    let lobe = (-0.5 * (a * a / var_a + c * c / var_c)).exp()
        * (sigma_a * GLITTER_SIGMA_CROSS / (var_a * var_c).max(MIN_DENOM * MIN_DENOM).sqrt());
    let fresnel = (GLITTER_FRESNEL_GAIN * schlick_fresnel(v.dot(h), f0)).min(1.0);
    let horizon = smoothstep(0.0, GLITTER_HORIZON_FADE, l.y) * smoothstep(0.0, 0.02, v.y);
    (lobe * fresnel * horizon).clamp(0.0, 1.0)
}

#[cfg(test)]
fn glitter_light(sun_rgb: Vec3, rain: f32, shadow: f32) -> Vec3 {
    let lux = sun_rgb.max_element();
    if lux <= MIN_DENOM {
        return Vec3::ZERO;
    }
    let hue = (sun_rgb / lux).clamp(Vec3::ZERO, Vec3::ONE);
    let energy = (lux / GLITTER_REFERENCE_LUX).clamp(0.0, 1.0)
        * (1.0 - GLITTER_RAIN_ATTEN * rain.clamp(0.0, 1.0))
        * shadow.clamp(0.0, 1.0);
    hue * (GLITTER_PEAK * energy)
}

#[cfg(test)]
fn floor_shift_m(normal: Vec3, view: Vec3, depth_m: f32) -> Vec2 {
    let slope = |n| {
        let ray = (-view).refract(n, 0.75);
        ray.xz() / (-ray.y).max(0.1)
    };
    let shift = depth_m * (slope(normal) - slope(Vec3::Y));
    shift * (0.06_f32.min(0.5 * depth_m) / shift.length().max(MIN_DENOM)).min(1.)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    fn sky(time: TimeOfDay, weather: elnath_sim::Weather) -> Shade {
        elnath_sim::WorldClock {
            time,
            weather,
            ..elnath_sim::WorldClock::at(42, 0)
        }
        .into()
    }

    fn lanes(app: &mut App) -> Vec<[f32; 3]> {
        let waters = app.world().resource::<Assets<WaterOptics>>();
        waters
            .iter()
            .map(|(_, w)| {
                [
                    w.ripple_and_rain.w,
                    w.climate_and_snow.x,
                    w.climate_and_snow.w,
                ]
            })
            .collect()
    }

    #[test]
    fn weather_and_hour_reach_every_water_once() {
        use elnath_sim::Weather::*;
        #[derive(Resource, Default)]
        struct Writes(usize);
        let mut app = App::new();
        app.add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<WaterOptics>()
            .init_resource::<Writes>()
            .insert_resource(sky(TimeOfDay::Midday, Clear))
            .add_systems(
                Last,
                |mut events: MessageReader<AssetEvent<WaterOptics>>, mut writes: ResMut<Writes>| {
                    writes.0 += events
                        .read()
                        .filter(|e| matches!(e, AssetEvent::Modified { .. }))
                        .count();
                },
            );
        controls(&mut app);
        for _ in 0..2 {
            app.world_mut()
                .commands()
                .spawn_empty()
                .queue(pour(WaterOptics::default()));
        }
        app.update();
        assert_eq!(lanes(&mut app), [[0.; 3]; 2]);

        for (time, weather) in [
            (TimeOfDay::Midday, Rain),
            (TimeOfDay::Night, Storm),
            (TimeOfDay::Night, Clear),
        ] {
            let shade = sky(time, weather);
            let night = f32::from(time == TimeOfDay::Night);
            let want = [shade.wet, night, 0.];
            app.insert_resource(shade);
            for _ in 0..3 {
                app.update();
            }
            assert_eq!(lanes(&mut app), [want; 2]);
        }

        // Settled water is left alone, even when the shade is written again.
        let settled = app.world().resource::<Writes>().0;
        for _ in 0..5 {
            app.world_mut().resource_mut::<Shade>().set_changed();
            app.update();
        }
        assert_eq!(app.world().resource::<Writes>().0, settled);

        // Water streamed in later catches up without a change of weather.
        app.insert_resource(sky(TimeOfDay::Night, Rain));
        app.update();
        app.world_mut()
            .commands()
            .spawn_empty()
            .queue(pour(WaterOptics::default()));
        app.update();
        app.update();
        assert!(lanes(&mut app).iter().all(|l| l[0] > 0. && l[1] == 1.));
    }

    #[test]
    fn the_plaza_pool_wears_water_optics() {
        let mut app = crate::live::tests::client();
        let pools = |app: &mut App| {
            let world = app.world_mut();
            world
                .query_filtered::<&MeshMaterial3d<WaterOptics>, With<crate::RegionVisual>>()
                .iter(world)
                .count()
        };
        // No material store, as here, leaves the disk bare and must not panic.
        assert_eq!(pools(&mut app), 0);
        app.init_resource::<Assets<WaterOptics>>();
        app.world_mut().remove_resource::<crate::Valley>();
        bevy::ecs::system::RunSystemOnce::run_system_once(app.world_mut(), crate::stream).unwrap();
        assert_eq!(pools(&mut app), 1);
        let world = app.world_mut();
        let (mesh, handle) = world
            .query::<(&Mesh3d, &MeshMaterial3d<WaterOptics>)>()
            .single(world)
            .unwrap();
        let mesh = world.resource::<Assets<Mesh>>().get(&mesh.0).unwrap();
        let optics = world
            .resource::<Assets<WaterOptics>>()
            .get(&handle.0)
            .unwrap();
        assert_eq!(optics.extinction_and_foam.w, 0.08);
        use masonry::tests::floats;
        for (p, uv) in floats::<3>(mesh, Mesh::ATTRIBUTE_POSITION)
            .iter()
            .zip(floats::<2>(mesh, Mesh::ATTRIBUTE_UV_0))
        {
            // Cladding projects onto normalized triangle axes in f32.
            assert!(Vec2::from(uv).abs_diff_eq(Vec2::new(p[0], p[2]), 1e-6));
        }
        assert_eq!(
            masonry::Stuff::Slate.material().base.base_color_texture,
            Some(masonry::slate_albedo())
        );
    }

    #[test]
    fn slate_refraction_is_relative_to_flat_water_and_stays_inside_the_rim() {
        let normal = analytic_ripple_normal(Vec2::ZERO, 0., 0.012, 5., 1.2, 0.);
        let flat = analytic_ripple_normal(Vec2::ZERO, 0., 0., 5., 1.2, 1.);
        let shift = floor_shift_m(normal, Vec3::Y, 0.83);
        assert!(shift.length() > 0.001);
        assert!(floor_shift_m(normal, Vec3::Y, 0.415).abs_diff_eq(shift * 0.5, 1e-6));
        for view in [Vec3::Y, Vec3::X, Vec3::new(0., 1e-6, -1.).normalize()] {
            for depth in [0., 0.01, 0.08, 0.83, MAX_DEPTH_M] {
                assert_eq!(floor_shift_m(flat, view, depth), Vec2::ZERO);
                for n in [normal, Vec3::X, -Vec3::Z] {
                    let delta = floor_shift_m(n, view, depth);
                    assert!(delta.is_finite());
                    assert!(delta.length() <= 0.06_f32.min(depth * 0.5) + 1e-6);
                }
            }
        }

        let water = WaterOptics::builder()
            .extinction_and_foam(Vec4::new(2.6, 1.7, 1.2, 0.08))
            .ripple_and_rain(Vec4::new(0.012, 5., 1.2, 0.))
            .build();
        let sample = WaterSurfaceSample {
            world_xz: Vec2::ZERO,
            depth_m: 0.83,
            time_s: 0.,
            view_dir: Vec3::Y,
            sun_dir: Vec3::Y,
            fog: crate::scenery::NOON_FOG,
            distance_m: 3.,
        };
        let mean = Vec3::from(masonry::SLATE_MEAN);
        let ramp = |uv: Vec2| mean * (1. + 10. * uv.x);
        let bent = water.evaluate_with_floor(sample, Vec2::ZERO, ramp);
        let fixed = water.evaluate_surface(sample);
        assert_ne!(bent.color.truncate(), fixed.color.truncate());
        assert_eq!(bent.color.w, fixed.color.w);
        for depth_m in [0., 0.04, 0.08] {
            let shore = WaterSurfaceSample { depth_m, ..sample };
            let dark = water.evaluate_with_floor(shore, Vec2::ZERO, |_| Vec3::ZERO);
            assert_eq!(dark.color, water.evaluate_surface(shore).color);
            assert_eq!(dark.foam > 0., depth_m < 0.08);
        }
        let night = sky(TimeOfDay::Night, elnath_sim::Weather::Clear);
        let night_sample = WaterSurfaceSample {
            fog: crate::scenery::palette(night).0,
            ..sample
        };
        let dim = water
            .under(&night)
            .evaluate_with_floor(night_sample, Vec2::ZERO, ramp);
        assert!(luminance(dim.color.truncate()) < 0.35 * luminance(bent.color.truncate()));
    }

    #[test]
    fn water_optics_wgsl_size_alignment_and_offsets_match_16_byte_layout() {
        assert_eq!(size_of::<WaterOptics>(), 96);
        assert_eq!(align_of::<WaterOptics>(), 16);
        assert_eq!(size_of::<WaterOptics>() % 16, 0);
        assert_eq!(WaterOptics::min_size().get(), 96);
        assert_eq!(offset_of!(WaterOptics, extinction_and_foam), 0);
        assert_eq!(offset_of!(WaterOptics, shallow_tint_and_f0), 16);
        assert_eq!(offset_of!(WaterOptics, deep_tint_and_caustics), 32);
        assert_eq!(offset_of!(WaterOptics, ripple_and_rain), 48);
        assert_eq!(offset_of!(WaterOptics, climate_and_snow), 64);
        assert_eq!(offset_of!(WaterOptics, snow_sss_and_alpha), 80);
    }

    #[test]
    fn water_optics_is_prepass_excluded_and_alpha_blended() {
        let water = WaterOptics::default();
        assert!(!WaterOptics::prepass_enabled());
        assert!(!<WaterOptics as Material>::enable_prepass());
        assert!(!<WaterOptics as Material>::enable_shadows());
        assert_eq!(water.alpha_mode(), AlphaMode::Blend);
    }

    #[test]
    fn beer_lambert_transmittance_is_monotone_and_clamps_negative_or_nan_depth() {
        let ext = DEFAULT_EXTINCTION_INV_M;
        let t0 = beer_lambert_transmittance(0.0, ext);
        let t1 = beer_lambert_transmittance(1.0, ext);
        let t4 = beer_lambert_transmittance(4.0, ext);
        assert!((t0 - Vec3::ONE).length() < 1e-6);
        assert!(t1.x < t0.x && t1.y < t0.y && t1.z < t0.z);
        assert!(t4.x < t1.x && t4.y < t1.y && t4.z < t1.z);
        // Red absorbs faster than green, which absorbs faster than blue.
        assert!(t1.x < t1.y && t1.y < t1.z);

        // Negative, NaN, and Inf depths clamp safely without NaN/Inf.
        assert_eq!(beer_lambert_transmittance(-5.0, ext), Vec3::ONE);
        assert_eq!(beer_lambert_transmittance(f32::NAN, ext), Vec3::ONE);
        let t_inf = beer_lambert_transmittance(f32::INFINITY, ext);
        assert!(t_inf.is_finite() && t_inf.min_element() >= 0.0);
    }

    #[test]
    fn shore_foam_mask_is_active_only_inside_foam_band() {
        let band = DEFAULT_FOAM_BAND_M;
        assert!((shore_foam_mask(0.0, band) - 1.0).abs() < 1e-6);
        let mid = shore_foam_mask(band * 0.5, band);
        assert!(mid > 0.45 && mid < 0.55);
        assert_eq!(shore_foam_mask(band, band), 0.0);
        assert_eq!(shore_foam_mask(band + 1.0, band), 0.0);
        assert_eq!(shore_foam_mask(0.1, 0.0), 0.0);
        assert_eq!(shore_foam_mask(f32::NAN, band), 1.0);
    }

    #[test]
    fn schlick_fresnel_matches_water_f0_at_normal_and_one_at_grazing() {
        assert!((schlick_fresnel(1.0, DEFAULT_FRESNEL_F0) - DEFAULT_FRESNEL_F0).abs() < 1e-6);
        assert!((schlick_fresnel(0.0, DEFAULT_FRESNEL_F0) - 1.0).abs() < 1e-6);
        let mid = schlick_fresnel(0.5, DEFAULT_FRESNEL_F0);
        assert!(mid > DEFAULT_FRESNEL_F0 && mid < 1.0);
        // Out-of-range and NaN cosines remain finite and bounded in [F0, 1].
        let nan_f = schlick_fresnel(f32::NAN, DEFAULT_FRESNEL_F0);
        assert!(nan_f.is_finite() && (DEFAULT_FRESNEL_F0..=1.0).contains(&nan_f));
    }

    #[test]
    fn analytic_ripple_normal_stays_unit_upward_and_finite_on_extreme_inputs() {
        let cases = [
            (Vec2::ZERO, 0.0, 0.0, 0.0, 0.0, 0.0),
            (Vec2::new(12.5, -8.25), 3.7, 0.05, 2.4, 1.6, 0.8),
            (Vec2::new(1e7, -1e7), 1e9, 0.25, 4.0, 2.0, 1.0),
            (Vec2::new(-1e6, 1e6), -1e9, 0.25, 4.0, -2.0, 0.5),
            (
                Vec2::NAN,
                f32::NAN,
                f32::INFINITY,
                f32::NAN,
                f32::INFINITY,
                f32::NAN,
            ),
        ];
        for (xz, t, amp, freq, speed, rain) in cases {
            let n = analytic_ripple_normal(xz, t, amp, freq, speed, rain);
            assert!(n.is_finite(), "non-finite ripple normal: {n:?}");
            assert!((n.length() - 1.0).abs() < 1e-4, "non-unit normal: {n:?}");
            assert!(n.y > 0.0, "ripple normal inverted: {n:?}");
        }
        // Zero amplitude yields exact +Y normal.
        assert_eq!(
            analytic_ripple_normal(Vec2::new(3.0, 4.0), 1.5, 0.0, 2.4, 1.6, 0.0),
            Vec3::Y
        );
    }

    // The dome and the lake share world.wgsl's hash, including for negative cells.
    fn world_hash(p: Vec2) -> f32 {
        let mut q = (Vec3::new(p.x, p.y, p.x) * Vec3::new(0.1031, 0.1030, 0.0973)).fract_gl();
        q += Vec3::splat(q.dot(Vec3::new(q.y, q.z, q.x) + 33.33));
        ((q.x + q.y) * q.z).fract()
    }

    fn wash(p: Vec2) -> f32 {
        let i = p.floor();
        let f = p - i;
        let t = f * f * (3.0 - 2.0 * f);
        lerp(
            lerp(world_hash(i), world_hash(i + Vec2::X), t.x),
            lerp(world_hash(i + Vec2::Y), world_hash(i + Vec2::ONE), t.x),
            t.y,
        )
    }

    #[test]
    fn world_ridge_cutoffs_preserve_skyline_and_cloud_weights() {
        let src = include_str!("world.wgsl");
        let ceilings = [0.403_f32, 0.321, 0.239];
        let [a, b, c] = ceilings;
        assert!(src.contains(&format!("let ridge_ceiling = vec3<f32>({a}, {b}, {c});")));
        let (_, guard) = src.split_once("if y >= ridge_ceiling[i] {").unwrap();
        assert!(guard.trim_start().starts_with("break;"));
        assert!(src.contains("let base = wash(q);"));
        assert!(src.contains("let slope = wash(q + vec2<f32>(0.14,0.0)) - base;"));
        assert_eq!(src.matches("wash(q)").count(), 1);

        let height = |i: usize, base: f32, mid: f32, fine: f32| {
            0.124 + 0.21 * base + 0.05 * mid + 0.016 * fine - 0.082 * i as f32
        };
        // Bound even a peak that the sampled azimuths never hit.
        for (i, ceiling) in ceilings.into_iter().enumerate() {
            assert!(height(i, 1.0, 1.0, 1.0) + 0.002 < ceiling);
        }
        for azimuth in 0..1024 {
            let d = Vec2::from_angle(TAU * azimuth as f32 / 1024.0);
            let ridges = [0, 1, 2].map(|i| {
                let layer = i as f32;
                let q = d * (5.0 + 3.0 * layer) + 17.0 * layer;
                let base = wash(q);
                let side = wash(q + Vec2::new(0.14, 0.0));
                assert_eq!(side - base, side - wash(q));
                height(i, base, wash(q * 4.0), wash(q * 14.0))
            });
            for (ridge, ceiling) in ridges.into_iter().zip(ceilings) {
                for boundary in [ridge, ridge + 0.001, ridge + 0.002, ceiling] {
                    for y in [boundary.next_down(), boundary, boundary.next_up()] {
                        // A break must preserve every subsequent blend as well.
                        let weight = |h: f32| 1.0 - smoothstep(h, h + 0.002, y);
                        let mut guarded = [0.0; 3];
                        for i in 0..3 {
                            if y >= ceilings[i] {
                                break;
                            }
                            guarded[i] = weight(ridges[i]);
                        }
                        assert_eq!(guarded, ridges.map(weight), "azimuth {azimuth}, y={y}");
                    }
                }
            }
        }
    }

    fn lake_rings(p: Vec2, time: f32) -> Vec2 {
        let mut slope = Vec2::ZERO;
        for layer in [0.0_f32, 1.0] {
            let q = p * (3.4 + 1.7 * layer) + 11.3 * layer;
            let cell = q.floor();
            let seed = world_hash(cell + 3.7 * layer);
            let wrapped = time - (time / 3600.0).floor() * 3600.0;
            let beat = wrapped * (0.9 + 0.5 * seed) + seed * 7.0;
            let turn = beat.floor();
            let age = beat - turn;
            let drop = Vec2::splat(0.3)
                + 0.4 * Vec2::new(world_hash(cell + turn), world_hash(cell.yx() - turn));
            let offset = q - cell - drop;
            let reach = offset.length();
            let front = reach - 0.3 * age;
            let envelope = smoothstep(0.0, 0.08, age) * (1.0 - age) * (1.0 - age);
            let window = smoothstep(0.0, 0.04, reach) * (1.0 - smoothstep(0.24, 0.30, reach));
            let ring = (front * 60.0).sin() * (-900.0 * front * front).exp() * envelope * window;
            slope += offset / reach.max(0.01) * ring;
        }
        slope
    }

    #[test]
    fn forward_lake_rings_preserve_normals_and_reflections_through_the_fade() {
        use elnath_sim::Weather;
        let src = include_str!("forward.wesl");
        let (before, guard) = src
            .split_once("if paint.wet > 0.0 && distance_m < ring_end_m {")
            .unwrap();
        let (guard, after) = guard.split_once('}').unwrap();
        assert!(before.contains("let ring_end_m = 16.0;"));
        assert!(before.contains("var tilt = pool.tilt;"));
        assert!(guard.contains("tilt += rings(p.xz, globals.time) * (0.2 * near * paint.wet);"));
        assert!(guard.contains("smoothstep(7.0, ring_end_m, distance_m)"));
        assert!(after.contains("let ray = reflect(-v, ripple);"));
        // `lake_rings` mirrors these lines of the shared `rings`.
        let gleam = include_str!("gleam.wgsl");
        for line in [
            "const RING_WRAP_S = 3600.0;",
            "return time - floor(time / RING_WRAP_S) * RING_WRAP_S;",
            "let beat = wrap_time(time) * (0.9 + 0.5 * seed) + seed * 7.0;",
            "let window = smoothstep(0.0, 0.04, reach) * (1.0 - smoothstep(0.24, 0.30, reach));",
            "let ring = sin(front * 60.0) * exp(-900.0 * front * front) * envelope * window;",
        ] {
            assert!(gleam.contains(line), "{line}");
        }

        let pool = Vec2::new(0.021, -0.034);
        let view = Vec3::new(0.4, 0.3, -0.8).normalize();
        let optics = |tilt: Vec2| {
            let n = Vec3::new(tilt.x, 1.0, tilt.y).normalize();
            (n, (-view).reflect(n))
        };
        // A visible wavefront so skipping a near wet sample would fail.
        let p = Vec2::splat(0.1);
        let rings = lake_rings(p, 0.2);
        assert!(rings.length() > 0.001);
        for weather in [Weather::Clear, Weather::Rain, Weather::Storm] {
            let wet = sky(TimeOfDay::Morning, weather).wet;
            for d in [1.0_f32, 7.0, 11.5, 15.99, 16.0, 64.0] {
                for distance in [d.next_down(), d, d.next_up()] {
                    let near = 1.0 - smoothstep(7.0, 16.0, distance);
                    let reference = pool + rings * (0.2 * near * wet);
                    let mut tilt = pool;
                    if wet > 0.0 && distance < 16.0 {
                        tilt += lake_rings(p, 0.2) * (0.2 * near * wet);
                    }
                    assert_eq!(tilt, reference);
                    assert_eq!(optics(tilt), optics(reference));
                    if wet > 0.0 && distance <= 11.5 {
                        assert_ne!(optics(tilt), optics(pool));
                    }
                }
            }
        }
    }

    #[test]
    fn squared_voronoi_matches_linear_reference_in_10000_cells() {
        let src = include_str!("water.wesl");
        let (_, body) = src.split_once("fn voronoi_edge(").unwrap();
        let (body, _) = body.split_once("\n}").unwrap();
        assert!(body.contains("let dist_sq = dot(diff, diff);"));
        assert_eq!(body.matches("sqrt(").count(), 2);
        for dist in ["d1_sq", "d2_sq"] {
            assert!(body.contains(&format!("sqrt(max({dist}, MIN_DENOM * MIN_DENOM))")));
        }
        assert!(body.contains("clamp(d2 - d1, 0.0, 1.0)"));

        for y in -50..50 {
            for x in -50..50 {
                let cell = Vec2::new(x as f32, y as f32);
                // Include the exact feature point and cell seams as well as interiors.
                let p = match (x + y) % 10 {
                    0 => cell + (Vec2::splat(0.15) + voronoi_hash2(cell) * 0.70),
                    1 => cell,
                    _ => cell + voronoi_hash2(cell + 17.0),
                };
                let base = p.floor();
                let f = p - base;
                let mut first = 64.0_f32;
                let mut second = 64.0_f32;
                for oy in -1..=1 {
                    for ox in -1..=1 {
                        let offset = Vec2::new(ox as f32, oy as f32);
                        let jitter = Vec2::splat(0.15) + voronoi_hash2(base + offset) * 0.70;
                        let sq = (offset + jitter - f).length_squared();
                        if sq < first {
                            second = first;
                            first = sq;
                        } else if sq < second {
                            second = sq;
                        }
                    }
                }
                let linear = |sq: f32| sq.max(MIN_DENOM * MIN_DENOM).sqrt();
                let edge = (linear(second) - linear(first)).clamp(0.0, 1.0);
                let actual = 1.0 - smoothstep(0.0, CAUSTIC_EDGE_WIDTH, edge);
                assert_eq!(actual.to_bits(), voronoi_edge(p).to_bits(), "p={p:?}");
            }
        }
    }

    #[test]
    fn shore_caustics_fade_smoothly_with_depth_rain_and_night() {
        // Find a bright filament sample point in shallow water.
        let mut best_pos = Vec2::ZERO;
        let mut best_val = 0.0_f32;
        for ix in 0..24 {
            for iz in 0..24 {
                let p = Vec2::new(ix as f32 * 0.13, iz as f32 * 0.13);
                let c = shore_caustics(p, 1.25, 0.2, 3.5, 1.0, 0.0, 0.0);
                if c > best_val {
                    best_val = c;
                    best_pos = p;
                }
            }
        }
        assert!(
            best_val > 0.05,
            "expected visible Voronoi caustic filament, got {best_val}"
        );

        let deeper = shore_caustics(best_pos, 1.25, 2.0, 3.5, 1.0, 0.0, 0.0);
        let abyss = shore_caustics(best_pos, 1.25, 4.0, 3.5, 1.0, 0.0, 0.0);
        let rainy = shore_caustics(best_pos, 1.25, 0.2, 3.5, 1.0, 1.0, 0.0);
        let night = shore_caustics(best_pos, 1.25, 0.2, 3.5, 1.0, 0.0, 1.0);

        assert!(deeper < best_val && deeper > 0.0);
        assert_eq!(abyss, 0.0);
        assert!(rainy < best_val && rainy > 0.0);
        assert!(night < best_val && night > 0.0);

        // Extreme and NaN inputs never produce NaN/Inf.
        let extreme = shore_caustics(
            Vec2::new(f32::INFINITY, f32::NAN),
            f32::INFINITY,
            f32::NAN,
            0.0,
            f32::INFINITY,
            f32::NAN,
            f32::NAN,
        );
        assert!(extreme.is_finite() && extreme >= 0.0);
    }

    #[test]
    fn snow_sss_tint_tracks_coverage_terminator_and_rejects_degenerate_vectors() {
        let tint = Vec3::new(0.55, 0.72, 0.92);
        let none = snow_sss_tint(Vec3::Y, Vec3::Y, Vec3::Z, 0.45, tint, 0.0);
        assert_eq!(none, Vec3::ZERO);

        let grazing = snow_sss_tint(
            Vec3::Y,
            Vec3::new(0.98, 0.15, 0.0),
            Vec3::new(-0.9, 0.3, 0.0),
            0.5,
            tint,
            1.0,
        );
        assert!(grazing.is_finite() && grazing.z > grazing.x && grazing.x > 0.0);

        // Zero-length and NaN vectors must never yield NaN/Inf.
        let degen = snow_sss_tint(Vec3::ZERO, Vec3::ZERO, Vec3::NAN, f32::NAN, tint, 1.0);
        assert!(degen.is_finite() && degen.min_element() >= 0.0);
    }

    #[test]
    fn water_optics_validation_and_surface_evaluation_stay_finite_and_zero_alloc() {
        let corrupt = WaterOptics {
            extinction_and_foam: Vec4::splat(f32::NAN),
            shallow_tint_and_f0: Vec4::splat(f32::INFINITY),
            deep_tint_and_caustics: Vec4::splat(f32::NEG_INFINITY),
            ripple_and_rain: Vec4::new(f32::NAN, -1.0, f32::INFINITY, 2.5),
            climate_and_snow: Vec4::new(-1.0, 0.0, f32::NAN, 1.5),
            snow_sss_and_alpha: Vec4::new(f32::NAN, -2.0, 9.0, f32::INFINITY),
        };
        assert!(!corrupt.is_finite());
        let clean = corrupt.validated();
        assert_eq!(clean, corrupt.sanitized());
        assert!(clean.is_finite());

        // Validated builder sanitizes untrusted/corrupt uniform inputs before GPU upload.
        let built = WaterOptics::builder()
            .extinction_and_foam(Vec4::new(f32::NAN, -5.0, 999.0, 5000.0))
            .shallow_tint_and_f0(Vec4::new(-1.0, 10.0, f32::INFINITY, 2.0))
            .deep_tint_and_caustics(Vec4::new(f32::NEG_INFINITY, 0.2, 8.0, 99.0))
            .ripple_and_rain(Vec4::new(5.0, 500.0, -500.0, 3.0))
            .climate_and_snow(Vec4::new(2.0, -1.0, f32::NAN, -0.5))
            .snow_sss_and_alpha(Vec4::new(9.0, -2.0, f32::NAN, 4.0))
            .build();
        assert!(built.is_finite());
        assert_eq!(built.extinction_and_foam().y, 0.0);
        assert_eq!(built.extinction_and_foam().z, MAX_EXTINCTION_INV_M);
        assert_eq!(built.extinction_and_foam().w, MAX_DEPTH_M);
        assert_eq!(built.shallow_tint_and_f0().x, 0.0);
        assert_eq!(built.shallow_tint_and_f0().y, MAX_TINT_CHANNEL);
        assert_eq!(built.shallow_tint_and_f0().w, 1.0);
        assert_eq!(built.deep_tint_and_caustics().z, MAX_TINT_CHANNEL);
        assert_eq!(built.deep_tint_and_caustics().w, MAX_CAUSTIC_SCALE);
        assert_eq!(built.ripple_and_rain().x, MAX_RIPPLE_AMP_M);
        assert_eq!(built.ripple_and_rain().y, MAX_RIPPLE_FREQ_RAD_M);
        assert_eq!(built.ripple_and_rain().z, -MAX_RIPPLE_SPEED_RAD_S);
        assert_eq!(built.ripple_and_rain().w, 1.0);
        assert_eq!(built.climate_and_snow().x, 1.0);
        assert_eq!(built.climate_and_snow().y, MIN_DENOM);
        assert_eq!(built.climate_and_snow().w, 0.0);
        assert_eq!(built.snow_sss_and_alpha().x, MAX_TINT_CHANNEL);
        assert_eq!(built.snow_sss_and_alpha().y, 0.0);
        assert_eq!(built.snow_sss_and_alpha().w, 1.0);

        let sample = WaterSurfaceSample {
            world_xz: Vec2::new(4.2, -7.8),
            depth_m: 0.25,
            time_s: 12.5,
            view_dir: Vec3::new(0.4, 0.5, -0.7),
            sun_dir: Vec3::new(0.3, 0.8, 0.5),
            fog: crate::scenery::NOON_FOG,
            distance_m: 12.,
        };
        let mut out = clean.evaluate_surface(sample);
        let allocs = crate::heap::allocs(|| {
            for i in 0..128 {
                out = clean.evaluate_surface(WaterSurfaceSample {
                    time_s: i as f32 * 0.05,
                    ..sample
                });
            }
        });
        assert_eq!(allocs, 0);
        assert!(out.color.is_finite());
        assert!(out.normal.is_finite());
        assert!((0.0..=1.0).contains(&out.color.w));
    }

    fn luminance(rgb: Vec3) -> f32 {
        rgb.dot(Vec3::new(0.2126, 0.7152, 0.0722))
    }

    /// Colour of `water` seen from above in the light of `shade`.
    fn seen(water: WaterOptics, shade: Shade, depth_m: f32, distance_m: f32) -> Vec4 {
        water
            .under(&shade)
            .evaluate_surface(WaterSurfaceSample {
                world_xz: Vec2::new(0.4, -0.9),
                depth_m,
                time_s: 3.,
                view_dir: Vec3::new(0.3, 0.8, 0.5),
                sun_dir: Vec3::Y,
                fog: crate::scenery::palette(shade).0,
                distance_m,
            })
            .color
    }

    #[test]
    fn foam_and_water_dim_after_dark_without_losing_opacity() {
        use elnath_sim::Weather::*;
        let water = WaterOptics::default();
        for weather in [Clear, Breeze, Rain, Storm] {
            for (depth_m, share) in [(0., 0.35), (0.83, 0.35)] {
                let at = |time| seen(water, sky(time, weather), depth_m, 0.);
                let (noon, dusk, night) = (
                    at(TimeOfDay::Midday),
                    at(TimeOfDay::Dusk),
                    at(TimeOfDay::Night),
                );
                let light = |c: Vec4| luminance(c.truncate());
                assert!(light(night) < light(noon) * share, "{weather:?} {depth_m}");
                assert!(light(night) < light(dusk) && light(dusk) < light(noon));
                assert_eq!(night.w, noon.w);
            }
        }
        // Foam as it was mixed before took its full daylight colour.
        let foam = seen(water, sky(TimeOfDay::Night, Clear), 0., 0.);
        assert!(luminance(foam.truncate()) < luminance(FOAM_COLOR) * 0.75 * 0.4);
    }

    #[test]
    fn water_takes_the_hue_of_the_hour_and_the_weather() {
        use elnath_sim::Weather::*;
        let at =
            |time, weather| seen(WaterOptics::default(), sky(time, weather), 0.83, 0.).truncate();
        let noon = at(TimeOfDay::Midday, Clear);
        let warmth = |c: Vec3| c.x / c.z;
        assert!(warmth(at(TimeOfDay::Dusk, Clear)) > warmth(noon) * 1.2);
        assert!(at(TimeOfDay::Midday, Storm).distance(noon) > 0.005);
        // A clear midday is the reference, so it leaves colours alone.
        assert!(hour(crate::scenery::NOON_FOG).abs_diff_eq(Vec3::ONE, 1e-6));
    }

    #[test]
    fn water_fades_into_the_haze_with_distance() {
        for time in [TimeOfDay::Midday, TimeOfDay::Night] {
            let shade = sky(time, elnath_sim::Weather::Clear);
            let haze = slate(crate::scenery::palette(shade).0) * HAZE_LEVEL;
            let off = |distance_m| {
                seen(WaterOptics::default(), shade, 0.83, distance_m)
                    .truncate()
                    .distance(haze)
            };
            assert_eq!(off(0.), off(6.));
            assert!(off(20.) < off(6.) && off(68.) < off(20.));
            assert!(off(68.) < off(0.) * 0.25);
        }
    }

    #[test]
    fn hour_and_haze_match_the_world_shader() {
        let world = include_str!("world.wgsl");
        let water = include_str!("water.wesl");
        let room = include_str!("room.wesl");
        let body = |src: &'static str, name: &str| {
            let from = src.find(&format!("fn {name}(")).expect("function");
            let to = src[from..].find("\n}").expect("closing brace");
            &src[from..from + to]
        };
        for name in ["slate", "hour"] {
            assert_eq!(body(water, name), body(world, name));
            assert_eq!(body(room, name), body(world, name));
        }
        assert!(body(room, "through_glass").contains("* hour()"));
        for name in ["NOON_FOG", "HAZE_CHROMA", "HAZE_LEVEL"] {
            let line = world
                .lines()
                .find(|line| line.starts_with(&format!("const {name} = ")))
                .expect("constant");
            assert!(water.lines().any(|l| l == line), "{line}");
            if name != "HAZE_LEVEL" {
                assert!(room.lines().any(|l| l == line), "{line}");
            }
        }
        assert!(world.contains(&format!("const HAZE_LEVEL = {HAZE_LEVEL};")));
        assert!(water.contains(&format!(
            "const HOUR_SHARE: f32 = {};",
            crate::scenery::HOUR_SHARE
        )));
        let mist_src = include_str!("mist.wgsl");
        assert!(mist_src.contains("const FULL_HAZE = 0.94;"));
        assert!(mist_src.contains("const NEAR_HAZE_M = 68.0;"));
    }

    #[test]
    fn safe_normalize_and_wrap_period_handle_extreme_finite_inputs_without_overflow() {
        let extreme_vecs = [
            Vec3::new(1.0e25, 0.0, 0.0),
            Vec3::splat(1.0e25),
            Vec3::new(f32::MAX, 0.0, 0.0),
            Vec3::splat(f32::MAX),
            Vec3::new(-1.0e30, 2.0e30, -3.0e30),
        ];
        for v in extreme_vecs {
            let n = safe_normalize(v, Vec3::Y);
            assert!(n.is_finite(), "non-finite normalized extreme vector: {n:?}");
            assert!(
                (n.length() - 1.0).abs() < 1e-5,
                "extreme vector lost unit length: {n:?}"
            );
            // Must preserve direction rather than collapsing to fallback on large finite input.
            if v.x != 0.0 {
                assert!(
                    n.x.signum() == v.x.signum() && n.x.abs() > 0.1,
                    "unexpected fallback for extreme finite vector {v:?} -> {n:?}"
                );
            }
        }
        assert_eq!(safe_normalize(Vec3::ZERO, Vec3::Y), Vec3::Y);
        assert_eq!(safe_normalize(Vec3::splat(1.0e-7), Vec3::Y), Vec3::Y);
        assert_eq!(safe_normalize(Vec3::NAN, Vec3::Y), Vec3::Y);
        assert_eq!(safe_normalize(Vec3::splat(f32::INFINITY), Vec3::Y), Vec3::Y);

        for val in [
            -f32::MAX,
            -1.0e20,
            -1.0e9,
            -4096.0,
            -1.0,
            0.0,
            1.0,
            1.0e9,
            1.0e20,
            f32::MAX,
        ] {
            let w = wrap_period(val, TIME_WRAP_PERIOD_S);
            assert!(
                w.is_finite() && (0.0..=TIME_WRAP_PERIOD_S).contains(&w),
                "wrap_period({val}) out of bounds: {w}"
            );
        }
    }

    #[test]
    fn cpu_vs_wgsl_ripple_normal_parity_on_negative_and_large_coordinates() {
        // Exact mirror of `water.wesl` `wrap_period`, `safe_normalize`, and `analytic_ripple_normal`.
        fn wgsl_wrap_period(value: f32, period: f32) -> f32 {
            let p = period.clamp(MIN_DENOM, MAX_WRAP_INPUT);
            let v = value.clamp(-MAX_WRAP_INPUT, MAX_WRAP_INPUT);
            (v - (v / p).floor() * p).clamp(0.0, p)
        }
        fn wgsl_safe_normalize(v: Vec3, fallback: Vec3) -> Vec3 {
            let abs_v = v.abs();
            let max_abs = abs_v.x.max(abs_v.y).max(abs_v.z);
            if max_abs <= MIN_DENOM {
                return fallback;
            }
            let scaled = v / max_abs;
            let len_sq = scaled.dot(scaled);
            if len_sq <= MIN_DENOM * MIN_DENOM {
                return fallback;
            }
            scaled / len_sq.max(MIN_DENOM * MIN_DENOM).sqrt()
        }
        fn wgsl_analytic_ripple_normal(
            world_xz: Vec2,
            time_s: f32,
            amplitude: f32,
            freq_rad_m: f32,
            speed_rad_s: f32,
            rain: f32,
        ) -> Vec3 {
            let xz = Vec2::new(
                wgsl_wrap_period(world_xz.x, TIME_WRAP_PERIOD_S),
                wgsl_wrap_period(world_xz.y, TIME_WRAP_PERIOD_S),
            );
            let amp = amplitude.clamp(0.0, MAX_RIPPLE_AMP_M)
                * (1.0 + RIPPLE_RAIN_BOOST * rain.clamp(0.0, 1.0));
            let k1 = freq_rad_m.clamp(0.0, MAX_RIPPLE_FREQ_RAD_M);
            let k2 = k1 * RIPPLE_OCTAVE_2_FREQ;
            let speed = speed_rad_s.clamp(-MAX_RIPPLE_SPEED_RAD_S, MAX_RIPPLE_SPEED_RAD_S);
            let t = wgsl_wrap_period(time_s, TIME_WRAP_PERIOD_S);
            let p1 = wgsl_wrap_period(xz.dot(RIPPLE_DIR_1) * k1 + t * speed, TAU);
            let p2 = wgsl_wrap_period(
                xz.dot(RIPPLE_DIR_2) * k2 + t * speed * RIPPLE_OCTAVE_2_SPEED,
                TAU,
            );
            let c1 = p1.cos() * k1;
            let c2 = p2.cos() * k2 * RIPPLE_OCTAVE_2_WEIGHT;
            let dh_dx = amp * (RIPPLE_DIR_1.x * c1 + RIPPLE_DIR_2.x * c2);
            let dh_dz = amp * (RIPPLE_DIR_1.y * c1 + RIPPLE_DIR_2.y * c2);
            wgsl_safe_normalize(Vec3::new(-dh_dx, 1.0, -dh_dz), Vec3::Y)
        }

        let def = WaterOptics::default();
        let def_amp = def.ripple_and_rain().x;
        let def_freq = def.ripple_and_rain().y;
        let def_speed = def.ripple_and_rain().z;

        // Regression cases: negative coords (including (-1, 0) at t=0), period boundaries,
        // large finite coords, and out-of-range frequency/speed clamps.
        let cases = [
            (Vec2::new(-1.0, 0.0), 0.0, def_amp, def_freq, def_speed, 0.0),
            (
                Vec2::new(4095.0, 0.0),
                0.0,
                def_amp,
                def_freq,
                def_speed,
                0.0,
            ),
            (
                Vec2::new(-123.45, -678.9),
                -42.5,
                def_amp,
                def_freq,
                def_speed,
                0.6,
            ),
            (Vec2::new(1.0e5, -2.5e5), 12_345.6, 0.18, 6.0, -3.5, 0.9),
            (Vec2::new(-1.0e7, 1.0e7), 1.0e8, 0.25, 120.0, -250.0, 1.0),
            (Vec2::new(1.0e12, -1.0e12), -1.0e12, 0.35, -10.0, 500.0, 0.4),
        ];

        for (xz, t, amp, freq, speed, rain) in cases {
            let cpu = analytic_ripple_normal(xz, t, amp, freq, speed, rain);
            let wgsl = wgsl_analytic_ripple_normal(xz, t, amp, freq, speed, rain);
            assert!(
                (cpu - wgsl).length() < 1e-6,
                "CPU vs WGSL ripple normal mismatch at xz={xz:?}, t={t}: cpu={cpu:?}, wgsl={wgsl:?}"
            );
        }

        // Exact period equivalence at (-1, 0) vs (4095, 0) vs (-4097, 4096).
        let n_neg =
            analytic_ripple_normal(Vec2::new(-1.0, 0.0), 0.0, def_amp, def_freq, def_speed, 0.0);
        let n_pos = analytic_ripple_normal(
            Vec2::new(4095.0, 0.0),
            0.0,
            def_amp,
            def_freq,
            def_speed,
            0.0,
        );
        let n_shift = analytic_ripple_normal(
            Vec2::new(-1.0 - TIME_WRAP_PERIOD_S, TIME_WRAP_PERIOD_S),
            TIME_WRAP_PERIOD_S,
            def_amp,
            def_freq,
            def_speed,
            0.0,
        );
        assert!((n_neg - n_pos).length() < 1e-6);
        assert!((n_neg - n_shift).length() < 1e-6);
    }

    fn toward(elevation_deg: f32, azimuth_deg: f32) -> Vec3 {
        let (up, around) = (elevation_deg.to_radians(), azimuth_deg.to_radians());
        Vec3::new(up.cos() * around.cos(), up.sin(), up.cos() * around.sin())
    }

    #[test]
    fn glitter_is_bounded_and_finite_at_grazing_and_degenerate_angles() {
        let normals = [
            Vec3::Y,
            analytic_ripple_normal(Vec2::new(1.3, -0.4), 2., 0.5, 64., 1., 1.),
            Vec3::X,
            Vec3::ZERO,
        ];
        let angles = [-90., -5., 0., 0.001, 1., 10., 45., 89.999, 90.];
        for n in normals {
            for view_up in angles {
                for sun_up in angles {
                    for around in [0., 90., 180.] {
                        for footprint in [0., 0.01, f32::MAX] {
                            let v = toward(view_up, 0.);
                            let l = toward(sun_up, around);
                            let g = sun_glitter(n, v, l, DEFAULT_FRESNEL_F0, footprint);
                            assert!((0.0..=1.0).contains(&g), "{n} {v} {l}: {g}");
                            if view_up <= 0. || sun_up <= 0. {
                                assert_eq!(g, 0.);
                            }
                        }
                    }
                }
            }
        }
        // Opposed directions have no half vector.
        assert_eq!(sun_glitter(Vec3::Y, Vec3::X, -Vec3::X, 1., 0.), 0.);
        for sun in [Vec3::ZERO, Vec3::splat(f32::MAX), Vec3::new(1., 0., 0.)] {
            let light = glitter_light(sun, -1., 2.);
            assert!(light.min_element() >= 0. && light.max_element() <= GLITTER_PEAK);
        }
    }

    #[test]
    fn glitter_path_follows_the_mirror_and_stretches_toward_the_light() {
        let sun = toward(30., 180.);
        let lit = |v| sun_glitter(Vec3::Y, v, sun, DEFAULT_FRESNEL_F0, 0.);
        let mirror = lit(toward(30., 0.));
        assert!(mirror > 0.5, "{mirror}");
        assert!(lit(toward(36., 0.)) < mirror && lit(toward(24., 0.)) <= mirror);
        // Equal slope errors: along the light's azimuth survives, across fades.
        let h = |dx: f32, dz: f32| {
            let n = Vec3::new(dx, 1., dz).normalize();
            sun_glitter(n, toward(30., 0.), sun, DEFAULT_FRESNEL_F0, 0.)
        };
        assert!(h(0.08, 0.) > 3. * h(0., 0.08));
        assert!((h(0., 0.08) - h(0., -0.08)).abs() < 1e-5);
        // A wider pixel footprint dims the peak and spreads the lobe.
        let wide = |v| sun_glitter(Vec3::Y, v, sun, DEFAULT_FRESNEL_F0, 0.05);
        assert!(wide(toward(30., 0.)) < mirror);
        assert!(wide(toward(70., 0.)) > lit(toward(70., 0.)));
    }

    #[test]
    fn glitter_fades_under_rain_overcast_night_and_shadow() {
        use elnath_sim::Weather::*;
        let light = |time, weather| {
            let shade = sky(time, weather);
            let (_, sun, lux) = crate::scenery::palette(shade);
            glitter_light(sun * lux, shade.wet, 1.)
        };
        let noon = light(TimeOfDay::Midday, Clear);
        assert!((noon.max_element() - GLITTER_PEAK).abs() < 1e-5);
        let luma = |time, weather| luminance(light(time, weather));
        assert!(luma(TimeOfDay::Midday, Breeze) < luminance(noon));
        assert!(luma(TimeOfDay::Midday, Rain) < 0.35 * luminance(noon));
        assert!(luma(TimeOfDay::Midday, Storm) < 0.1 * luminance(noon));
        let moon = light(TimeOfDay::Night, Clear);
        assert!(moon.z > moon.x && luminance(moon) < 0.25 * luminance(noon));
        assert_eq!(glitter_light(Vec3::splat(15500.), 0., 0.), Vec3::ZERO);
    }

    #[test]
    fn glitter_shader_matches_the_cpu_mirror_and_adds_no_uniforms() {
        let src = include_str!("water.wesl").replace('\r', "");
        for (name, value) in [
            ("SIGMA_ALONG", GLITTER_SIGMA_ALONG),
            ("SIGMA_CROSS", GLITTER_SIGMA_CROSS),
            ("PEAK", GLITTER_PEAK),
            ("FRESNEL_GAIN", GLITTER_FRESNEL_GAIN),
            ("RAIN_ATTEN", GLITTER_RAIN_ATTEN),
            ("MAX_VARIANCE", GLITTER_MAX_VARIANCE),
            ("HORIZON_FADE", GLITTER_HORIZON_FADE),
            ("REFERENCE_LUX", GLITTER_REFERENCE_LUX),
        ] {
            let line = format!("const GLITTER_{name}: f32 = {value:?};");
            assert!(src.lines().any(|l| l == line), "{line}");
        }
        for needle in [
            "let delta = h.xz / max(h.y, 0.05) - n.xz / max(n.y, 0.05);",
            "let c = delta.y * along.x - delta.x * along.y;",
            "let fresnel = min(GLITTER_FRESNEL_GAIN * schlick_fresnel(dot(v, h), f0), 1.0);",
            "smoothstep(0.0, GLITTER_HORIZON_FADE, l.y) * smoothstep(0.0, 0.02, v.y)",
            "shadow = fetch_directional_shadow(0u, in.world_position,",
            "glitter_light(lights.directional_lights[0].color.rgb, rain, shadow)",
        ] {
            assert!(src.contains(needle), "water.wesl missing `{needle}`");
        }
        let from = src.find("struct WaterOptics {").expect("struct");
        let body = &src[from..from + src[from..].find("\n}").expect("brace")];
        let fields: Vec<&str> = body
            .lines()
            .filter_map(|l| l.trim().strip_suffix(": vec4<f32>,"))
            .collect();
        assert_eq!(
            fields,
            [
                "extinction_and_foam",
                "shallow_tint_and_f0",
                "deep_tint_and_caustics",
                "ripple_and_rain",
                "climate_and_snow",
                "snow_sss_and_alpha",
            ]
        );
        assert_eq!(src.matches("@binding(").count(), 3);
        assert_eq!(WaterOptics::min_size().get(), 96);
    }

    // Points and times that cover many cells, both signs and the world wrap.
    fn ring_samples() -> impl Iterator<Item = (Vec2, f32)> {
        (-60..60).flat_map(|x| {
            (-60..60).map(move |z| {
                let p = Vec2::new(x as f32 * 0.037, z as f32 * 0.041);
                (p, (x * 7 + z) as f32 * 0.013 + 20.0)
            })
        })
    }

    #[test]
    fn dry_water_has_no_raindrop_rings() {
        let ripple = analytic_ripple_normal(Vec2::new(1.3, -0.4), 2., 0.045, 2.4, 1.6, 0.);
        for (p, t) in ring_samples() {
            for rain in [0., -1., f32::NAN] {
                let slope = rain_ring_slope(p, t, rain, 0.);
                assert_eq!(slope, Vec2::ZERO);
                assert_eq!(tilted_normal(ripple, slope), ripple);
            }
        }
    }

    #[test]
    fn raindrop_rings_stay_bounded_finite_and_scale_with_rain() {
        let mut peak = 0.0_f32;
        for (p, t) in ring_samples() {
            let storm = rain_ring_slope(p, t, 1., 0.);
            assert!(storm.is_finite() && storm.length() <= 2. * RING_SLOPE);
            assert!((rain_ring_slope(p, t, 0.5, 0.) - 0.5 * storm).length() < 1e-6);
            assert_eq!(rain_ring_slope(p, t, 9., 0.), storm);
            let n = tilted_normal(Vec3::Y, storm);
            assert!((n.length() - 1.).abs() < 1e-5 && n.y > 0.8, "{n}");
            // Distant water loses the rings before they can alias.
            assert_eq!(rain_ring_slope(p, t, 1., 0.03), Vec2::ZERO);
            peak = peak.max(storm.length());
        }
        assert!(peak > 0.08, "rings are not visible: {peak}");
        for (p, t) in [
            (Vec2::splat(f32::MAX), f32::MAX),
            (Vec2::new(f32::NAN, f32::INFINITY), f32::NAN),
            (Vec2::splat(-1.0e12), -1.0e12),
        ] {
            let slope = rain_ring_slope(p, t, 1., 0.);
            assert!(slope.is_finite() && slope.length() <= 2. * RING_SLOPE);
        }
    }

    #[test]
    fn raindrop_rings_are_continuous_across_cells_and_the_world_wrap() {
        for x in [0.0_f32, 1. / 3., 0.4, 1.0, 72.0] {
            for i in 0..200 {
                let (z, t) = (i as f32 * 0.017, i as f32 * 0.11);
                let at = |x| rain_ring_slope(Vec2::new(x, z), t, 1., 0.);
                let jump = (at(x - 5e-5) - at(x + 5e-5)).length();
                assert!(jump < 0.01, "x={x} z={z} jump={jump}");
            }
        }
    }

    #[test]
    fn the_shader_uses_the_tested_rings_without_new_uniforms() {
        let src = include_str!("water.wesl").replace('\r', "");
        for (name, value) in [
            ("CELLS_A", RING_CELLS_A),
            ("CELLS_B", RING_CELLS_B),
            ("GROWTH", RING_GROWTH),
            ("WAVE", RING_WAVE),
            ("TIGHTNESS", RING_TIGHTNESS),
            ("SLOPE", RING_SLOPE),
            ("AA_START", RING_AA_START),
            ("AA_END", RING_AA_END),
        ] {
            let line = format!("const RING_{name}: f32 = {value:?};");
            assert!(src.lines().any(|l| l == line), "{line}");
        }
        for needle in [
            "let pixel_m = fwidth(world_pos.xz);",
            "rain_ring_slope(world_pos.xz, globals.time, rain, max(pixel_m.x, pixel_m.y)),",
            "if wet <= 0.0 {",
        ] {
            assert!(src.contains(needle), "water.wesl missing `{needle}`");
        }
        assert_eq!(src.matches("@binding(").count(), 3);
        assert_eq!(WaterOptics::min_size().get(), 96);
    }

    #[test]
    fn water_wesl_contains_required_uniform_and_optical_functions() {
        let src = include_str!("water.wesl");
        assert!(src.contains(&format!("const SLATE_TILE_M = {};", masonry::SLATE_TILE_M)));
        let [r, g, b] = masonry::SLATE_MEAN;
        assert!(src.contains(&format!("const SLATE_MEAN = vec3<f32>({r}, {g}, {b});")));
        for needle in [
            "struct WaterOptics",
            "beer_lambert_transmittance",
            "shore_foam_mask",
            "schlick_fresnel",
            "analytic_ripple_normal",
            "let floor_uv = (in.uv + floor_shift_m(ripple_n, view_dir, depth_m)) / SLATE_TILE_M;",
            "textureSampleBias(floor_albedo, floor_sampler, floor_uv, view.mip_bias)",
            "const MAX_FLOOR_SHIFT_M = 0.06;",
            "min(MAX_FLOOR_SHIFT_M, 0.5 * depth_m)",
            "mix(deep_rgb, shallow_rgb * floor_gain, transmittance)",
            "shore_caustics",
            "snow_sss_tint",
            "MIN_DENOM",
            "MAX_WRAP_INPUT",
            "MAX_RIPPLE_FREQ_RAD_M",
            "MAX_RIPPLE_SPEED_RAD_S",
            "FOAM_COLOR * day",
            "lit_body * day",
            "* sky_light;",
            "mist(distance_m)",
            "let max_abs = max(max(abs_v.x, abs_v.y), abs_v.z);",
            "let xz = wrap_world_xz(world_xz);",
            "let k1 = clamp(freq_rad_m, 0.0, MAX_RIPPLE_FREQ_RAD_M);",
            "let speed = clamp(speed_rad_s, -MAX_RIPPLE_SPEED_RAD_S, MAX_RIPPLE_SPEED_RAD_S);",
        ] {
            assert!(src.contains(needle), "water.wesl missing `{needle}`");
        }
        assert!(
            !src.contains("PREPASS_PIPELINE"),
            "prepass-excluded water shader should not compile prepass paths"
        );
        let mut shaders = Assets::<Shader>::default();
        assert!(insert_shader(&mut shaders));
        assert!(shaders.get(SHADER.id()).is_some());
    }
}
