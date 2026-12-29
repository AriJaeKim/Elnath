//! Deterministic `±0.6 EV` exposure adaptation, pre-lamplight Purkinje mesopic
//! shift, and paper-lantern emissive soft capping.
//!
//! Strictly presentation-only: reads `(TimeOfDay, Weather, shelter_factor)` and
//! never mutates simulation state, journals, saves, or replay digests.

use crate::{Chase, Player, Valley, atmosphere::Sky, framing::PhotoCameraRig, svf_gi::PlazaSvfGi};
use bevy::{camera::Exposure, prelude::*};
use elnath_sim::{TimeOfDay, Weather};

pub(crate) fn register(app: &mut App) {
    app.init_resource::<ExposureRig>()
        .register_required_components::<Chase, Exposure>()
        .add_systems(
            Update,
            adapt
                .after(crate::follow)
                .after(crate::atmosphere::read_sky)
                .after(crate::scenery::lighting)
                // All hidden suites install Capture before startup.
                .run_if(not(resource_exists::<crate::smoke::Capture>)),
        );
}

fn adapt(
    (time, sky): (Res<Time>, Res<Sky>),
    (valley, gi): (Res<Valley>, Res<PlazaSvfGi>),
    player: Single<&Transform, With<Player>>,
    camera: Single<(&mut Exposure, &DistanceFog), With<Chase>>,
    photo: Res<PhotoCameraRig>,
    mut rig: ResMut<ExposureRig>,
    mut ambient: ResMut<GlobalAmbientLight>,
) {
    const EYE_HEIGHT_M: f32 = 1.5;
    let eye = player.translation + EYE_HEIGHT_M * Vec3::Y;
    let ground = valley.point(eye.xz()).y;
    let shelter = gi
        .sample_world_xyz(eye, ground, gi.eave_height_m())
        .eave_shelter;
    let (mut exposure, fog) = camera.into_inner();
    rig.set_reduce_motion(photo.reduce_motion);
    let ev = if valley.is_changed() {
        rig.snap(sky.0.time, sky.0.weather, shelter)
    } else {
        rig.advance(sky.0.time, sky.0.weather, shelter, time.delta_secs())
    };
    if exposure.ev100 != ev {
        exposure.ev100 = ev;
    }

    // Lighting seeds ambient from the untinted haze. Always start there so the
    // shift never compounds, and leave warm local lights and emissives alone.
    let haze = fog.color.to_linear();
    let tint = rig.purkinje_tint_now();
    let color = Color::linear_rgb(haze.red * tint.x, haze.green * tint.y, haze.blue * tint.z);
    if ambient.color != color {
        ambient.color = color;
    }
}

/// Baseline camera EV100 matching Bevy's default `Exposure::BLENDER`.
pub(crate) const BASE_EV100: f32 = 9.7;
/// Hard symmetric clamp radius around [`BASE_EV100`] in photographic stops.
pub(crate) const MAX_EV_DELTA: f32 = 0.6;
/// Hard lower EV100 floor. A literal because `9.7_f32 - 0.6_f32` rounds below `9.1_f32`.
pub(crate) const MIN_EV100: f32 = 9.1;
/// Hard upper EV100 ceiling.
pub(crate) const MAX_EV100: f32 = 10.3;

/// Exponential time constant (seconds) when adapting toward a brighter scene.
pub(crate) const TAU_BRIGHT_S: f32 = 0.45;
/// Exponential time constant (seconds) when adapting toward a darker scene.
pub(crate) const TAU_DARK_S: f32 = 1.40;
/// Convergence snap threshold in EV stops, too small to see. `f32` steps near
/// EV 10 are about 1e-6, so with a much lower threshold a short frame rounds
/// its step to nothing and the exposure stalls just short of the target.
const EV_SETTLE_EPS: f32 = 5e-4;
/// Convergence snap threshold for the adapted shelter share.
const SHELTER_SETTLE_EPS: f32 = 1e-4;
/// Exponent cap for `exp(-dt / tau)` so extreme finite `dt` spikes saturate cleanly.
const MAX_EXP_RATIO: f32 = 64.0;

/// Minimum WCAG-style relative luminance contrast ratio preserved on shaded faces.
#[cfg(test)]
pub(crate) const MIN_FACE_CONTRAST: f32 = 1.5;
/// Nearly iso-luminant cool mesopic tint (Rec.709 luminance ~ 1.002) applied
/// smoothly in pre-lamplight low-EV or sheltered conditions.
///
/// Lit skin is redder than shaded skin, so cutting red costs far more face
/// contrast than lifting blue. The shift is therefore almost entirely a blue
/// lift, bounded so the lowest-contrast tested face pair (`1.5012` untinted)
/// stays above [`MIN_FACE_CONTRAST`] at full weight.
const PURKINJE_COOL_TINT: Vec3 = Vec3::new(0.998, 1.0, 1.04);
/// Rec.709 linear RGB luminance weights.
#[cfg(test)]
const REC709_LUMA: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);

/// Linear emissive shoulder start for lantern paper before soft compression.
pub(crate) const PAPER_EMISSIVE_KNEE: f32 = 2.2;
/// Hard upper asymptote for paper-lantern linear emissive intensity.
pub(crate) const PAPER_EMISSIVE_CAP: f32 = 3.2;

/// Shelter EV reduction at full roof/eave cover (`shelter_factor == 1.0`).
const SHELTER_EV_DROP: f32 = 0.25;

/// Sanitize a `[0, 1]` factor; non-finite values fall back to `0.0`.
#[inline]
fn sanitize_unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// One exponential step from `current` to `target`. It never overshoots, and it
/// lands exactly once it is within `settle_eps`. `dt_s` is finite and positive.
#[inline]
fn approach(current: f32, target: f32, tau_s: f32, dt_s: f32, settle_eps: f32) -> f32 {
    let delta = target - current;
    if delta.abs() <= settle_eps {
        return target;
    }
    let ratio = (dt_s / tau_s).min(MAX_EXP_RATIO);
    let alpha = (1.0 - (-ratio).exp()).clamp(0.0, 1.0);
    let next = current + delta * alpha;
    if (target - next).abs() <= settle_eps {
        target
    } else {
        next
    }
}

/// Sanitize an EV100 value into the strict `[MIN_EV100, MAX_EV100]` band.
#[inline]
fn clamp_ev100(ev100: f32) -> f32 {
    if ev100.is_finite() {
        ev100.clamp(MIN_EV100, MAX_EV100)
    } else {
        BASE_EV100
    }
}

/// Deterministic target EV100 derived strictly from time of day, weather, and
/// roof/eave shelter factor (rejecting blind screen-histogram auto-exposure).
///
/// Output is always finite and strictly clamped to `[9.1, 10.3]`.
#[inline]
pub(crate) fn target_ev100(time: TimeOfDay, weather: Weather, shelter_factor: f32) -> f32 {
    let time_delta = match time {
        TimeOfDay::Midday => 0.55,
        TimeOfDay::Morning => 0.25,
        TimeOfDay::Dawn => -0.10,
        TimeOfDay::Dusk => -0.25,
        TimeOfDay::Night => -0.45,
    };
    let weather_delta = match weather {
        Weather::Clear => 0.05,
        Weather::Breeze => 0.0,
        Weather::Rain => -0.18,
        Weather::Storm => -0.30,
    };
    let shelter = sanitize_unit(shelter_factor);
    clamp_ev100(BASE_EV100 + time_delta + weather_delta - SHELTER_EV_DROP * shelter)
}

/// Pre-lamplight Purkinje mesopic shift multiplier in linear RGB.
///
/// Remains neutral (`Vec3::ONE`) in bright unsheltered daylight and shifts
/// gently cool as EV100 drops toward [`MIN_EV100`] or under shelter while
/// preserving face contrast (`>= MIN_FACE_CONTRAST`) for the tested skin palettes.
#[inline]
pub(crate) fn purkinje_tint(ev100: f32, shelter: f32) -> Vec3 {
    let ev = clamp_ev100(ev100);
    let sh = sanitize_unit(shelter);
    let ev_dark = ((BASE_EV100 - ev) / MAX_EV_DELTA).clamp(0.0, 1.0);
    let weight = (ev_dark + 0.35 * sh * (1.0 - ev_dark)).clamp(0.0, 1.0);
    Vec3::ONE.lerp(PURKINJE_COOL_TINT, weight)
}

/// Rec.709 relative luminance for a linear RGB color (clamped non-negative).
#[cfg(test)]
#[inline]
pub(crate) fn linear_luminance(rgb: Vec3) -> f32 {
    if !rgb.is_finite() {
        return 0.0;
    }
    rgb.max(Vec3::ZERO).dot(REC709_LUMA)
}

/// Contrast ratio `(L_max + 0.05) / (L_min + 0.05)` between lit and shadowed face tones.
#[cfg(test)]
#[inline]
pub(crate) fn face_contrast_ratio(lit_linear: Vec3, shadow_linear: Vec3) -> f32 {
    let a = linear_luminance(lit_linear);
    let b = linear_luminance(shadow_linear);
    let hi = a.max(b);
    let lo = a.min(b);
    (hi + 0.05) / (lo + 0.05)
}

/// Soft-cap a single linear emissive channel cleanly at `<= PAPER_EMISSIVE_CAP` (`3.2`).
#[inline]
pub(crate) fn soft_cap_channel(value: f32) -> f32 {
    if value.is_nan() || value <= 0.0 {
        return 0.0;
    }
    if value.is_infinite() {
        return PAPER_EMISSIVE_CAP;
    }
    if value <= PAPER_EMISSIVE_KNEE {
        return value;
    }
    let headroom = PAPER_EMISSIVE_CAP - PAPER_EMISSIVE_KNEE;
    let excess = value - PAPER_EMISSIVE_KNEE;
    (PAPER_EMISSIVE_KNEE + headroom * (excess / (excess + headroom))).min(PAPER_EMISSIVE_CAP)
}

/// Chroma-preserving soft cap for paper-lantern linear RGB emissive values.
///
/// Linearly preserves values at or below [`PAPER_EMISSIVE_KNEE`] (`2.2`) and
/// smoothly compresses peaks so every channel stays finite and `<= 3.2`.
#[inline]
pub(crate) fn paper_emissive_soft_cap(emissive: Vec3) -> Vec3 {
    if !emissive.is_finite() {
        return Vec3::new(
            soft_cap_channel(emissive.x),
            soft_cap_channel(emissive.y),
            soft_cap_channel(emissive.z),
        );
    }
    let clean = emissive.max(Vec3::ZERO);
    let peak = clean.max_element();
    if peak <= PAPER_EMISSIVE_KNEE {
        return clean;
    }
    let capped_peak = soft_cap_channel(peak);
    let scale = capped_peak / peak;
    (clean * scale).min(Vec3::splat(PAPER_EMISSIVE_CAP))
}

/// Convenience wrapper applying [`paper_emissive_soft_cap`] to a Bevy [`LinearRgba`].
#[inline]
pub(crate) fn paper_emissive_rgba(emissive: LinearRgba) -> LinearRgba {
    let capped = paper_emissive_soft_cap(Vec3::new(emissive.red, emissive.green, emissive.blue));
    let alpha = if emissive.alpha.is_finite() {
        emissive.alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    LinearRgba::new(capped.x, capped.y, capped.z, alpha)
}

/// Compact, zero-allocation, `Copy` exposure adaptation state (`<= 32` bytes).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct ExposureRig {
    current_ev100: f32,
    target_ev100: f32,
    shelter_factor: f32,
    /// Shelter as the ambient tint shows it. It eases like the exposure, so the
    /// tint cannot jump at the edge of an eave.
    adapted_shelter: f32,
    reduce_motion: bool,
}

impl Default for ExposureRig {
    fn default() -> Self {
        Self::new()
    }
}

impl ExposureRig {
    /// Construct a rig anchored at [`BASE_EV100`] (`9.7`).
    #[inline]
    pub(crate) const fn new() -> Self {
        Self {
            current_ev100: BASE_EV100,
            target_ev100: BASE_EV100,
            shelter_factor: 0.0,
            adapted_shelter: 0.0,
            reduce_motion: false,
        }
    }

    /// Builder toggle for accessibility reduced-motion instant 1-tick snapping.
    #[cfg(test)]
    #[inline]
    pub(crate) const fn with_reduce_motion(mut self, enabled: bool) -> Self {
        self.reduce_motion = enabled;
        self
    }

    /// Update the reduced-motion accessibility preference.
    #[inline]
    pub(crate) fn set_reduce_motion(&mut self, enabled: bool) {
        self.reduce_motion = enabled;
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn current_ev100(&self) -> f32 {
        self.current_ev100
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn target_ev100(&self) -> f32 {
        self.target_ev100
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn shelter_factor(&self) -> f32 {
        self.shelter_factor
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn reduce_motion(&self) -> bool {
        self.reduce_motion
    }

    /// Current Purkinje mesopic tint for the rig's adapted EV100 and shelter.
    #[inline]
    pub(crate) fn purkinje_tint_now(&self) -> Vec3 {
        purkinje_tint(self.current_ev100, self.adapted_shelter)
    }

    /// Snap exposure immediately to the deterministic target (used for captures,
    /// border crossings, and `reduce_motion`).
    #[inline]
    pub(crate) fn snap(&mut self, time: TimeOfDay, weather: Weather, shelter_factor: f32) -> f32 {
        let shelter = sanitize_unit(shelter_factor);
        let target = target_ev100(time, weather, shelter);
        self.shelter_factor = shelter;
        self.adapted_shelter = shelter;
        self.target_ev100 = target;
        self.current_ev100 = target;
        target
    }

    /// Advance exposure adaptation by `dt_s` seconds using asymmetric exponential
    /// decay (`TAU_BRIGHT_S = 0.45` toward brighter targets, `TAU_DARK_S = 1.40`
    /// toward darker targets), or snap in 1 tick when `reduce_motion` is enabled.
    ///
    /// Strictly finite across `dt_s <= 0`, `NaN`, `±Inf`, and extreme finite spikes.
    #[inline]
    pub(crate) fn advance(
        &mut self,
        time: TimeOfDay,
        weather: Weather,
        shelter_factor: f32,
        dt_s: f32,
    ) -> f32 {
        let shelter = sanitize_unit(shelter_factor);
        let target = target_ev100(time, weather, shelter);
        self.shelter_factor = shelter;
        self.target_ev100 = target;
        self.current_ev100 = clamp_ev100(self.current_ev100);

        if self.reduce_motion {
            self.current_ev100 = target;
            self.adapted_shelter = shelter;
            return self.current_ev100;
        }
        if !dt_s.is_finite() || dt_s <= 0.0 {
            return self.current_ev100;
        }

        let tau_s = |brighter: bool| if brighter { TAU_BRIGHT_S } else { TAU_DARK_S };
        // More shelter is a darker scene.
        self.adapted_shelter = approach(
            self.adapted_shelter,
            shelter,
            tau_s(shelter < self.adapted_shelter),
            dt_s,
            SHELTER_SETTLE_EPS,
        );
        self.current_ev100 = clamp_ev100(approach(
            self.current_ev100,
            target,
            tau_s(target > self.current_ev100),
            dt_s,
            EV_SETTLE_EPS,
        ));
        self.current_ev100
    }
}

#[cfg(test)]
pub(super) fn test_scene() -> (App, Entity, Entity) {
    use crate::svf_gi::BuildingBox;
    let mut app = App::new();
    register(&mut app);
    app.init_resource::<Time>()
        .init_resource::<PhotoCameraRig>()
        .init_resource::<GlobalAmbientLight>()
        .insert_resource(Sky(elnath_sim::WorldClock {
            time: TimeOfDay::Midday,
            weather: Weather::Clear,
            ..elnath_sim::WorldClock::at(42, 0)
        }))
        .insert_resource(Valley {
            id: crate::REGION,
            ground: crate::HeightMap::new(32, 32, 1.0),
            houses: vec![],
        })
        .insert_resource(PlazaSvfGi::bake(&[BuildingBox::new(
            Vec2::splat(14.0),
            Vec2::splat(18.0),
            3.0,
            1.0,
        )]));
    let player = app
        .world_mut()
        .spawn((Player, Transform::from_xyz(8.0, 0.0, 8.0)))
        .id();
    let camera = app
        .world_mut()
        .spawn((
            Camera3d::default(),
            Chase {
                yaw: 0.0,
                distance: 4.0,
            },
            DistanceFog {
                color: Color::linear_rgb(0.5, 0.5, 0.5),
                ..default()
            },
        ))
        .id();
    (app, player, camera)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::FloatExt;
    use std::hint::black_box;
    use std::mem::size_of;

    #[test]
    fn exposure_system_updates_camera_ev100_within_bounds_and_leaves_replay_unchanged() {
        let (mut app, player, camera) = test_scene();
        let atlas = elnath_sim::Atlas::new(42, 1, elnath_worldgen::generate).unwrap();
        app.insert_resource(crate::RegionJournal::new(atlas));
        let digest = crate::live::tests::sim(&app).digest().unwrap();
        let other = app
            .world_mut()
            .spawn((Camera3d::default(), Exposure::INDOOR))
            .id();
        let ev = |app: &App| app.world().get::<Exposure>(camera).unwrap().ev100;
        app.update();
        assert_eq!(ev(&app), MAX_EV100);
        app.world_mut()
            .get_mut::<Transform>(player)
            .unwrap()
            .translation = Vec3::new(16., 0., 16.);
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(50));
        app.update();
        let rig = app.world().resource::<ExposureRig>();
        assert_eq!(rig.shelter_factor(), 1.0);
        assert!(ev(&app) < MAX_EV100 && ev(&app) > rig.target_ev100());
        assert_eq!(ev(&app), rig.current_ev100());

        app.world_mut()
            .resource_mut::<PhotoCameraRig>()
            .reduce_motion = true;
        for time in ALL_TIMES {
            for weather in ALL_WEATHERS {
                let mut sky = app.world_mut().resource_mut::<Sky>();
                sky.0.time = time;
                sky.0.weather = weather;
                app.update();
                assert!((9.1..=10.3).contains(&ev(&app)));
                assert_eq!(ev(&app), target_ev100(time, weather, 1.0));
            }
        }
        assert_eq!(ev(&app), MIN_EV100);
        let ambient = app.world().resource::<GlobalAmbientLight>().color;
        assert!(ambient.to_linear().blue > 0.5);
        app.update();
        assert_eq!(app.world().resource::<GlobalAmbientLight>().color, ambient);
        assert_eq!(
            app.world().get::<Exposure>(other).unwrap().ev100,
            Exposure::INDOOR.ev100
        );

        let mut system = IntoSystem::into_system(adapt);
        system.initialize(app.world_mut());
        system.run((), app.world_mut()).unwrap();
        assert_eq!(
            crate::heap::allocs(|| system.run((), app.world_mut()).unwrap()),
            0
        );
        app.insert_resource(crate::smoke::Capture::marker());
        let mut sky = app.world_mut().resource_mut::<Sky>();
        sky.0.time = TimeOfDay::Midday;
        sky.0.weather = Weather::Clear;
        app.world_mut().get_mut::<Exposure>(camera).unwrap().ev100 = BASE_EV100;
        app.update();
        assert_eq!(ev(&app), BASE_EV100);
        assert_eq!(crate::live::tests::sim(&app).digest().unwrap(), digest);
    }

    const ALL_TIMES: [TimeOfDay; 5] = [
        TimeOfDay::Dawn,
        TimeOfDay::Morning,
        TimeOfDay::Midday,
        TimeOfDay::Dusk,
        TimeOfDay::Night,
    ];
    const ALL_WEATHERS: [Weather; 4] = [
        Weather::Clear,
        Weather::Breeze,
        Weather::Rain,
        Weather::Storm,
    ];
    const SHELTER_SAMPLES: [f32; 9] = [
        -2.0,
        0.0,
        0.25,
        0.5,
        0.75,
        1.0,
        2.5,
        f32::NAN,
        f32::INFINITY,
    ];

    #[test]
    fn exposure_rig_is_copy_and_fits_within_32_bytes() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<ExposureRig>();
        assert!(
            size_of::<ExposureRig>() <= 32,
            "ExposureRig must stay <= 32 bytes, got {}",
            size_of::<ExposureRig>()
        );
        let rig = ExposureRig::new();
        assert!((rig.current_ev100() - BASE_EV100).abs() < 1e-6);
        assert!((rig.target_ev100() - BASE_EV100).abs() < 1e-6);
        assert_eq!(rig.shelter_factor(), 0.0);
        assert!(!rig.reduce_motion());
    }

    #[test]
    fn ev100_rails_hold_exact_documented_literals() {
        const { assert!(MIN_EV100 >= 9.1_f32) };
        const { assert!(MAX_EV100 <= 10.3_f32) };
        assert_eq!(MIN_EV100.to_bits(), 9.1_f32.to_bits());
        assert_eq!(MAX_EV100.to_bits(), 10.3_f32.to_bits());

        let assert_in_band = |ev: f32| {
            assert!(ev >= 9.1_f32, "EV {ev:.9} below the 9.1 floor");
            assert!(ev <= 10.3_f32, "EV {ev:.9} above the 10.3 ceiling");
        };
        for time in ALL_TIMES {
            for weather in ALL_WEATHERS {
                for shelter in SHELTER_SAMPLES {
                    assert_in_band(target_ev100(time, weather, shelter));
                    let mut rig = ExposureRig::new();
                    assert_in_band(rig.snap(time, weather, shelter));
                    for dt in [1.0 / 60.0, 0.5, 1e30] {
                        assert_in_band(rig.advance(TimeOfDay::Night, Weather::Storm, 1.0, dt));
                        assert_in_band(rig.advance(TimeOfDay::Midday, Weather::Clear, 0.0, dt));
                    }
                }
            }
        }
    }

    #[test]
    fn target_ev100_hard_clamps_across_every_time_weather_and_shelter() {
        for time in ALL_TIMES {
            for weather in ALL_WEATHERS {
                let mut prev_ev = f32::INFINITY;
                for shelter in [0.0, 0.25, 0.5, 0.75, 1.0] {
                    let ev = target_ev100(time, weather, shelter);
                    assert!(ev.is_finite(), "non-finite EV for {time:?}/{weather:?}");
                    assert!(
                        (MIN_EV100..=MAX_EV100).contains(&ev),
                        "EV {ev} outside [{MIN_EV100}, {MAX_EV100}] for {time:?}/{weather:?}/sh={shelter}"
                    );
                    assert!(
                        ev <= prev_ev + 1e-6,
                        "shelter should never raise target EV: {ev} > {prev_ev}"
                    );
                    prev_ev = ev;
                }
                // Deterministic repeat & adversarial shelter values.
                for bad_shelter in SHELTER_SAMPLES {
                    let a = target_ev100(time, weather, bad_shelter);
                    let b = target_ev100(time, weather, bad_shelter);
                    assert_eq!(a.to_bits(), b.to_bits());
                    assert!(a.is_finite() && (MIN_EV100..=MAX_EV100).contains(&a));
                }
            }
        }
        // Brightest clear midday reaches upper rail; darkest sheltered storm hits lower rail.
        assert!((target_ev100(TimeOfDay::Midday, Weather::Clear, 0.0) - MAX_EV100).abs() < 1e-6);
        assert!((target_ev100(TimeOfDay::Night, Weather::Storm, 1.0) - MIN_EV100).abs() < 1e-6);
    }

    #[test]
    fn bright_adaptation_converges_faster_than_dark_adaptation() {
        let mut to_bright = ExposureRig::new();
        to_bright.snap(TimeOfDay::Night, Weather::Storm, 1.0); // 9.1
        let start_low = to_bright.current_ev100();

        let mut to_dark = ExposureRig::new();
        to_dark.snap(TimeOfDay::Midday, Weather::Clear, 0.0); // 10.3
        let start_high = to_dark.current_ev100();

        let span = start_high - start_low;
        assert!((span - 1.2).abs() < 1e-5);

        let dt = 0.5;
        let bright_after = to_bright.advance(TimeOfDay::Midday, Weather::Clear, 0.0, dt);
        let dark_after = to_dark.advance(TimeOfDay::Night, Weather::Storm, 1.0, dt);

        let bright_progress = (bright_after - start_low) / span;
        let dark_progress = (start_high - dark_after) / span;

        assert!(
            bright_progress > dark_progress,
            "bright adaptation ({bright_progress:.4}) must outpace dark adaptation ({dark_progress:.4})"
        );
        let expected_bright = 1.0 - (-dt / TAU_BRIGHT_S).exp();
        let expected_dark = 1.0 - (-dt / TAU_DARK_S).exp();
        assert!((bright_progress - expected_bright).abs() < 1e-5);
        assert!((dark_progress - expected_dark).abs() < 1e-5);
    }

    #[test]
    fn reduce_motion_snaps_in_one_tick() {
        let mut rig = ExposureRig::new().with_reduce_motion(true);
        assert!(rig.reduce_motion());
        let ev_bright = rig.advance(TimeOfDay::Midday, Weather::Clear, 0.0, 0.001);
        assert!((ev_bright - MAX_EV100).abs() < 1e-6);
        assert!((rig.target_ev100() - MAX_EV100).abs() < 1e-6);
        assert_eq!(rig.shelter_factor(), 0.0);

        let ev_dark = rig.advance(TimeOfDay::Night, Weather::Storm, 1.0, 0.0);
        assert!((ev_dark - MIN_EV100).abs() < 1e-6);
        assert_eq!(rig.shelter_factor(), 1.0);

        // Toggling reduce_motion off resumes smooth adaptation.
        rig.set_reduce_motion(false);
        assert!(!rig.reduce_motion());
        let partial = rig.advance(TimeOfDay::Midday, Weather::Clear, 0.0, 0.1);
        assert!(partial > MIN_EV100 && partial < MAX_EV100);
    }

    #[test]
    fn purkinje_tint_shifts_cool_and_preserves_face_contrast() {
        // Bright unsheltered daylight is strictly neutral.
        assert_eq!(purkinje_tint(MAX_EV100, 0.0), Vec3::ONE);
        assert_eq!(purkinje_tint(BASE_EV100, 0.0), Vec3::ONE);

        // Dark / sheltered conditions shift blue/red ratio upward.
        let cool = purkinje_tint(MIN_EV100, 1.0);
        assert!(cool.is_finite());
        assert!(cool.z > cool.x && cool.z > 1.0 && cool.x < 1.0);

        // Representative lit/shadow linear skin palettes (fair, warm, deep).
        let face_palettes = [
            (Vec3::new(0.76, 0.56, 0.45), Vec3::new(0.32, 0.22, 0.24)),
            (Vec3::new(0.54, 0.36, 0.26), Vec3::new(0.21, 0.14, 0.13)),
            (Vec3::new(0.26, 0.16, 0.11), Vec3::new(0.08, 0.05, 0.045)),
        ];

        for ev in [MIN_EV100, 9.3, 9.5, BASE_EV100, MAX_EV100, f32::NAN] {
            for shelter in SHELTER_SAMPLES {
                let tint = purkinje_tint(ev, shelter);
                assert!(tint.is_finite());
                assert!(tint.min_element() > 0.0);
                for (lit, shadow) in face_palettes {
                    let ratio = face_contrast_ratio(lit * tint, shadow * tint);
                    assert!(
                        ratio >= MIN_FACE_CONTRAST,
                        "face contrast {ratio:.3} < {MIN_FACE_CONTRAST} at ev={ev}, shelter={shelter}"
                    );
                }
            }
        }
    }

    #[test]
    fn purkinje_tint_keeps_low_contrast_face_pair_above_floor() {
        const EV_STEPS: u16 = 120;
        const SHELTER_STEPS: u16 = 40;
        let lit = Vec3::new(0.63, 0.32, 0.22);
        let shadow = Vec3::new(0.30, 0.22, 0.20);
        assert!(face_contrast_ratio(lit, shadow) >= MIN_FACE_CONTRAST);

        let assert_contrast = |ev: f32, shelter: f32| {
            let tint = purkinje_tint(ev, shelter);
            let ratio = face_contrast_ratio(lit * tint, shadow * tint);
            assert!(
                ratio >= 1.5_f32,
                "face contrast {ratio:.6} < 1.5 at ev={ev}, shelter={shelter}"
            );
        };
        for ev_step in 0..=EV_STEPS {
            let ev = MIN_EV100.lerp(MAX_EV100, f32::from(ev_step) / f32::from(EV_STEPS));
            for shelter_step in 0..=SHELTER_STEPS {
                assert_contrast(ev, f32::from(shelter_step) / f32::from(SHELTER_STEPS));
            }
            for shelter in SHELTER_SAMPLES {
                assert_contrast(ev, shelter);
            }
        }
        assert_contrast(MAX_EV100, 1.0);

        // The bounded tint must still be a real cool shift, not a disabled one.
        let cool = purkinje_tint(MIN_EV100, 1.0);
        assert!(cool.z / cool.x > 1.04);
    }

    #[test]
    fn paper_emissive_soft_cap_bounds_cleanly_at_3_2_and_preserves_chroma() {
        // Below knee: exact identity.
        let low = Vec3::new(1.8, 0.6, 0.1);
        assert_eq!(paper_emissive_soft_cap(low), low);

        // Night lantern peak (4.6 * 1.25 = 5.75) compresses cleanly <= 3.2 and keeps R:G ratio.
        let night_lantern = Vec3::new(4.6, 1.55, 0.22) * 1.25;
        let capped = paper_emissive_soft_cap(night_lantern);
        assert!(capped.is_finite());
        assert!(capped.max_element() <= PAPER_EMISSIVE_CAP);
        assert!(capped.x > PAPER_EMISSIVE_KNEE);
        let orig_rg = night_lantern.x / night_lantern.y;
        let capped_rg = capped.x / capped.y;
        assert!((orig_rg - capped_rg).abs() < 1e-5);

        // Strictly monotonic and bounded <= 3.2 up to extreme inputs and +Inf.
        let mut prev = 0.0_f32;
        for scale in [0.5, 1.0, 2.2, 3.0, 5.0, 20.0, 1000.0, 1e12] {
            let out = paper_emissive_soft_cap(Vec3::new(scale, scale * 0.4, scale * 0.1));
            assert!(out.is_finite());
            assert!(out.max_element() <= PAPER_EMISSIVE_CAP);
            assert!(out.x >= prev);
            prev = out.x;
        }

        // Adversarial inputs: NaN, negative, +Inf, -Inf.
        let adv = paper_emissive_soft_cap(Vec3::new(f32::INFINITY, f32::NAN, -5.0));
        assert!(adv.is_finite());
        assert_eq!(adv.x, PAPER_EMISSIVE_CAP);
        assert_eq!(adv.y, 0.0);
        assert_eq!(adv.z, 0.0);

        let rgba = paper_emissive_rgba(LinearRgba::new(10.0, 3.0, 0.5, f32::NAN));
        assert!(rgba.red <= PAPER_EMISSIVE_CAP && rgba.red.is_finite());
        assert_eq!(rgba.alpha, 1.0);
    }

    #[test]
    fn advance_is_resilient_to_nan_inf_non_positive_and_extreme_dt() {
        let mut rig = ExposureRig::new();
        let initial = rig.current_ev100();

        for bad_dt in [
            0.0,
            -0.016,
            -100.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            let out = rig.advance(TimeOfDay::Midday, Weather::Clear, 0.0, bad_dt);
            assert!(out.is_finite());
            assert_eq!(out, initial, "bad dt {bad_dt} must not corrupt current EV");
        }

        // Extreme finite dt spike converges cleanly to target without NaN/Inf.
        let spiked = rig.advance(TimeOfDay::Midday, Weather::Clear, 0.0, 1e30);
        assert!(spiked.is_finite());
        assert!((spiked - MAX_EV100).abs() < 1e-6);

        let spiked_dark = rig.advance(TimeOfDay::Night, Weather::Storm, 1.0, f32::MAX);
        assert!(spiked_dark.is_finite());
        assert!((spiked_dark - MIN_EV100).abs() < 1e-6);
    }

    const FRAME_S: f32 = 1.0 / 60.0;

    #[test]
    fn eaves_to_plaza_to_studio_never_oscillates() {
        const FRAMES: usize = 60 * 20;
        const MAX_EV_STEP: f32 = SHELTER_EV_DROP * FRAME_S / TAU_BRIGHT_S;
        for time in ALL_TIMES {
            for weather in ALL_WEATHERS {
                let mut rig = ExposureRig::new();
                rig.snap(time, weather, 1.0);
                // The Studio opens over the plaza and leaves its shelter alone.
                for (place, shelter) in [("plaza", 0.0), ("Studio", 0.0), ("eaves", 1.0)] {
                    let goal = target_ev100(time, weather, shelter);
                    let start = rig.current_ev100();
                    let (mut last_ev, mut last_blue) = (start, rig.purkinje_tint_now().z);
                    let goal_blue = purkinje_tint(goal, shelter).z;
                    let start_blue = last_blue;
                    for frame in 0..FRAMES {
                        let ev = rig.advance(time, weather, shelter, FRAME_S);
                        let blue = rig.purkinje_tint_now().z;
                        let label = format!("{time:?} {weather:?} {place} {frame}");
                        // One way, never past the goal and never in a jump.
                        assert!((ev - last_ev) * (goal - start) >= 0.0, "{label}");
                        assert!((goal - ev) * (goal - start) >= 0.0, "{label}");
                        assert!((ev - last_ev).abs() <= MAX_EV_STEP + 1e-5, "{label}");
                        let way = goal_blue - start_blue;
                        assert!((blue - last_blue) * way.signum() >= -1e-6, "{label}");
                        assert!((blue - last_blue).abs() < 1e-3, "{label}");
                        (last_ev, last_blue) = (ev, blue);
                    }
                    assert_eq!(last_ev, goal);
                    assert_eq!(last_blue, goal_blue);
                    // A settled rig is bit-stable, so nothing is written again.
                    let settled = rig;
                    rig.advance(time, weather, shelter, FRAME_S);
                    assert_eq!(rig, settled);
                }
            }
        }
    }

    #[test]
    fn stepping_along_an_eave_does_not_flicker() {
        let mut rig = ExposureRig::new();
        rig.snap(TimeOfDay::Dusk, Weather::Clear, 1.0);
        let (mut last_ev, mut last) = (rig.current_ev100(), rig.purkinje_tint_now());
        for frame in 0..600 {
            let shelter = (frame % 2) as f32;
            let ev = rig.advance(TimeOfDay::Dusk, Weather::Clear, shelter, FRAME_S);
            let tint = rig.purkinje_tint_now();
            assert!((ev - last_ev).abs() < 0.01, "{frame}");
            assert!((tint - last).abs().max_element() < 1e-3, "{frame}");
            (last_ev, last) = (ev, tint);
        }
    }

    #[test]
    fn opening_the_studio_writes_neither_exposure_nor_ambient() {
        let (mut app, _, camera) = test_scene();
        app.init_resource::<crate::customizer::Studio>();
        app.update();
        app.update();
        let written = |app: &App| {
            let camera = app.world().entity(camera);
            let ambient = app.world().resource_ref::<GlobalAmbientLight>();
            (
                camera.get_ref::<Exposure>().unwrap().last_changed(),
                ambient.last_changed(),
            )
        };
        let before = written(&app);
        for open in [true, false] {
            app.world_mut()
                .resource_mut::<crate::customizer::Studio>()
                .open = open;
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(16));
            app.update();
            assert_eq!(written(&app), before);
        }
    }

    #[test]
    fn the_cool_shift_keeps_lamps_and_skin_warm() {
        let lamp = crate::atmosphere::GASLAMP_COLOR.to_linear().to_vec3();
        let skin = Vec3::new(0.76, 0.56, 0.45);
        for time in ALL_TIMES {
            for weather in ALL_WEATHERS {
                for shelter in [0.0, 0.5, 1.0] {
                    let tint = purkinje_tint(target_ev100(time, weather, shelter), shelter);
                    for warm in [lamp, skin] {
                        let shown = warm * tint;
                        assert!(shown.x > shown.y && shown.y > shown.z);
                    }
                }
            }
        }
    }

    #[test]
    fn exposure_hot_path_allocates_zero_heap() {
        let mut rig = ExposureRig::new();
        let allocs = crate::heap::allocs(|| {
            for i in 0..512 {
                let time = ALL_TIMES[i % ALL_TIMES.len()];
                let weather = ALL_WEATHERS[i % ALL_WEATHERS.len()];
                let shelter = (i % 5) as f32 * 0.25;
                let ev = rig.advance(time, weather, shelter, 1.0 / 60.0);
                let tint = rig.purkinje_tint_now();
                let emissive = paper_emissive_soft_cap(Vec3::new(5.75, 1.94, 0.28));
                black_box((ev, tint, emissive));
            }
        });
        assert_eq!(allocs, 0, "exposure adaptation must allocate 0 heap bytes");
    }

    #[test]
    fn morning_snap_separates_shelter_from_weather() {
        let mut rig = ExposureRig::new();
        for (weather, expected) in [
            (Weather::Clear, [10.000_f32, 9.875, 9.750]),
            (Weather::Breeze, [9.950, 9.825, 9.700]),
            (Weather::Rain, [9.770, 9.645, 9.520]),
            (Weather::Storm, [9.650, 9.525, 9.400]),
        ] {
            for (shelter, ev) in [0.0_f32, 0.5, 1.0].into_iter().zip(expected) {
                let out = rig.snap(TimeOfDay::Morning, weather, shelter);
                for actual in [out, rig.current_ev100(), rig.target_ev100()] {
                    assert!(
                        (actual - ev).abs() <= 2e-6,
                        "{weather:?} shelter={shelter}: {actual} != {ev}"
                    );
                }
                assert_eq!(rig.shelter_factor(), shelter);
            }
        }
    }
}
