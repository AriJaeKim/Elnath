//! Fixed-capacity 128-slot ring buffer for footprints, wet cobble carry-over,
//! dodge skid-marks, and lazy weather-driven erasure.
//!
//! Strictly presentation-only: zero runtime heap allocations and zero replay
//! impact. Foundation module (tests only); runtime locomotion/dodge wiring is
//! deferred to a follow-up wiring slice.
#![cfg_attr(not(test), allow(dead_code))]

use bevy::prelude::{Resource, Vec3};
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
    Snow,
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
    #[inline]
    pub(crate) const fn active_count(&self) -> usize {
        self.active_count
    }

    /// Remaining wet-cobble carry-over steps (`0..=WET_CARRYOVER_STEPS`).
    #[inline]
    pub(crate) const fn wet_carryover_remaining(&self) -> u8 {
        self.wet_carryover_steps
    }

    /// Total valid marks ever recorded into this pool.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;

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
