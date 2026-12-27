//! Fixed-capacity, 3-draw *sakuga* VFX particle pool (Wave P3-D / P66).
//!
//! Strictly presentation-only: zero runtime heap allocations during `spawn()`,
//! `step()`, and `build_draw_batches()`, strictly `<= 512` active particles
//! packed into strictly `3` draw buckets (`AdditiveSpark`, `AlphaRibbon`,
//! `DistortionRing`), stepped 12 fps / 24 fps anime hold-frame timing,
//! impact hit-stop freeze frames, velocity-aligned stretch quads, and
//! deterministic LCG seeding with zero `SystemTime`/`Instant`/thread-local RNG.
//!
//! [`register`] feeds the pool from the [`Cue`] messages the sound bank plays.
//! It reads the simulation tick as a seed and writes nothing back. Each bucket
//! is one mesh, rewritten in place while it has particles and hidden otherwise.
//! The zero-allocation claim covers the pool only: Bevy clones a changed mesh
//! into its render world on every frame that [`draw`] writes one.

use crate::{
    Chase, Player, Valley,
    live::RegionJournal,
    online::Snapshot,
    scenery::{Shade, hour_light, palette},
    sound::Cue,
};
use bevy::{
    camera::visibility::NoFrustumCulling,
    light::{NotShadowCaster, NotShadowReceiver},
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
};
use std::f32::consts::TAU;

/// Hard maximum active particle capacity for the sakuga pool.
pub const MAX_SAKUGA_PARTICLES: usize = 512;
/// Strictly three draw buckets matching the 3-draw GPU budget.
pub const BUCKET_COUNT: usize = 3;
/// Classic anime "on twos" hold-frame cadence in frames per second.
pub const SAKUGA_FPS_12: f32 = 12.0;
/// Action anime "on ones" hold-frame cadence in frames per second.
pub const SAKUGA_FPS_24: f32 = 24.0;
/// Minimum safe denominator guarding normalization and division.
pub const MIN_DENOM: f32 = 1e-5;
/// Minimum accepted particle lifetime in seconds.
pub const MIN_LIFETIME_S: f32 = 1e-3;
/// Maximum accepted particle lifetime in seconds.
pub const MAX_LIFETIME_S: f32 = 60.0;
/// Maximum clamped particle speed in metres per second.
pub const MAX_SPEED_MPS: f32 = 200.0;
/// Maximum clamped quad base size in metres.
pub const MAX_SIZE_M: f32 = 32.0;
/// Maximum velocity-stretch length multiplier.
pub const MAX_STRETCH_FACTOR: f32 = 16.0;
/// Maximum linear drag rate in `1/s`.
pub const MAX_DRAG_PER_S: f32 = 64.0;
/// Maximum gravitational acceleration magnitude in `m/s^2`.
pub const MAX_GRAVITY_MPS2: f32 = 64.0;
/// Maximum HDR RGB channel intensity for emissive sparks.
pub const MAX_HDR_CHANNEL: f32 = 16.0;

/// One of the three fixed sakuga draw buckets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SakugaBucket {
    /// Additive emissive sparks, hit flashes, and slash motes.
    AdditiveSpark = 0,
    /// Alpha-blended ink ribbons, dust arcs, and motion smears.
    AlphaRibbon = 1,
    /// Radial shockwave and heat/impact distortion rings.
    DistortionRing = 2,
}

impl SakugaBucket {
    /// Canonical draw order across all 3 buckets.
    pub const ALL: [Self; BUCKET_COUNT] =
        [Self::AdditiveSpark, Self::AlphaRibbon, Self::DistortionRing];

    /// Zero-based bucket index in `0..BUCKET_COUNT`.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Stepped anime hold-frame cadence for sakuga timing quantization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SakugaCadence {
    /// Classic 12 fps stepped holds ("on twos").
    #[default]
    Fps12,
    /// Fast 24 fps stepped holds ("on ones").
    Fps24,
}

impl SakugaCadence {
    /// Returns the stepped frame rate in frames per second.
    pub const fn fps(self) -> f32 {
        match self {
            Self::Fps12 => SAKUGA_FPS_12,
            Self::Fps24 => SAKUGA_FPS_24,
        }
    }
}

/// Deterministic 64-bit linear congruential generator (MMIX constants).
///
/// Uses zero wall clocks (`SystemTime`/`Instant`) and zero thread-local state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfxRng {
    state: u64,
}

impl VfxRng {
    const MULTIPLIER: u64 = 6_364_136_223_846_793_005;
    const INCREMENT: u64 = 1_442_695_040_888_963_407;

    /// Seeds a deterministic generator from `seed`.
    pub const fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// Advances the LCG state and returns the upper 32 bits.
    pub fn next_u32(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(Self::MULTIPLIER)
            .wrapping_add(Self::INCREMENT);
        (self.state >> 32) as u32
    }

    /// Returns a deterministic uniform float in `[0.0, 1.0)`.
    pub fn next_f32(&mut self) -> f32 {
        let mantissa = self.next_u32() >> 8;
        (mantissa as f32) * (1.0 / 16_777_216.0)
    }

    /// Returns a deterministic float in `[min, max]` (falls back cleanly if non-finite).
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        if !min.is_finite() || !max.is_finite() {
            return 0.0;
        }
        let (lo, hi) = if min <= max { (min, max) } else { (max, min) };
        let t = f64::from(self.next_f32());
        let value = (f64::from(lo) + (f64::from(hi) - f64::from(lo)) * t) as f32;
        value.clamp(lo, hi)
    }

    /// Samples a deterministic finite unit direction on the sphere.
    pub fn unit_dir_3d(&mut self) -> Vec3 {
        let z = self.range_f32(-1.0, 1.0);
        let phi = self.next_f32() * TAU;
        let r = (1.0 - z * z).max(0.0).sqrt();
        let dir = Vec3::new(r * phi.cos(), z, r * phi.sin());
        let len_sq = dir.length_squared();
        if len_sq <= MIN_DENOM * MIN_DENOM {
            Vec3::Y
        } else {
            dir / len_sq.sqrt()
        }
    }
}

/// Quantizes `elapsed_s / lifetime_s` onto discrete 12 fps or 24 fps anime hold frames.
///
/// Output is piecewise constant, monotonically non-decreasing, finite, and in `[0.0, 1.0]`.
pub fn stepped_frame_t(elapsed_s: f32, lifetime_s: f32, cadence: SakugaCadence) -> f32 {
    if !elapsed_s.is_finite() || !lifetime_s.is_finite() {
        return 0.0;
    }
    let life = lifetime_s.clamp(MIN_LIFETIME_S, MAX_LIFETIME_S);
    let elapsed = elapsed_s.clamp(0.0, life);
    let fps = cadence.fps();
    let frame_idx = (elapsed * fps).floor();
    let quantized_s = frame_idx / fps;
    (quantized_s / life).clamp(0.0, 1.0)
}

/// Computes stylized stretch-along-velocity quad orientation and dimensions `(axis, width_m, length_m)`.
///
/// Stationary or non-finite velocities safely fall back to `+Y` with `1.0x` aspect ratio.
pub fn stretch_along_velocity(
    velocity: Vec3,
    base_size_m: f32,
    stretch_gain: f32,
) -> (Vec3, f32, f32) {
    let width_m = if base_size_m.is_finite() {
        base_size_m.clamp(MIN_DENOM, MAX_SIZE_M)
    } else {
        MIN_DENOM
    };
    let gain = if stretch_gain.is_finite() {
        stretch_gain.clamp(0.0, MAX_STRETCH_FACTOR)
    } else {
        0.0
    };
    if !velocity.is_finite() {
        return (Vec3::Y, width_m, width_m);
    }
    let speed_sq = velocity.length_squared();
    if !speed_sq.is_finite() || speed_sq <= MIN_DENOM * MIN_DENOM {
        return (Vec3::Y, width_m, width_m);
    }
    let speed = speed_sq.sqrt().min(MAX_SPEED_MPS);
    let axis = velocity / speed_sq.sqrt();
    let stretch = (1.0 + speed * gain).clamp(1.0, MAX_STRETCH_FACTOR);
    (axis, width_m, width_m * stretch)
}

/// Parameters for spawning one sakuga particle into [`SakugaPool`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SakugaSpawn {
    pub bucket: SakugaBucket,
    /// Higher values survive longer when the 512-slot pool recycles under load.
    pub priority: u8,
    pub cadence: SakugaCadence,
    pub position: Vec3,
    pub velocity: Vec3,
    pub gravity_mps2: f32,
    pub drag_per_s: f32,
    pub lifetime_s: f32,
    pub base_size_m: f32,
    pub stretch_gain: f32,
    pub color: Vec4,
}

impl Default for SakugaSpawn {
    fn default() -> Self {
        Self {
            bucket: SakugaBucket::AdditiveSpark,
            priority: 128,
            cadence: SakugaCadence::Fps12,
            position: Vec3::ZERO,
            velocity: Vec3::new(0.0, 2.0, 0.0),
            gravity_mps2: -4.5,
            drag_per_s: 1.5,
            lifetime_s: 0.4,
            base_size_m: 0.12,
            stretch_gain: 0.35,
            color: Vec4::ONE,
        }
    }
}

/// GPU-ready billboard/ribbon quad parameters for one active particle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SakugaQuad {
    pub center: Vec3,
    pub stretch_axis: Vec3,
    pub width_m: f32,
    pub length_m: f32,
    pub stepped_t: f32,
    pub alpha: f32,
    pub color: Vec4,
    pub bucket: u8,
}

/// Contiguous slice metadata for one of the 3 draw buckets in the packed quad buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawBucketSlice {
    pub bucket: SakugaBucket,
    pub start: usize,
    pub len: usize,
}

#[derive(Clone, Copy, Debug)]
struct SakugaSlot {
    active: bool,
    bucket: SakugaBucket,
    priority: u8,
    cadence: SakugaCadence,
    spawn_seq: u64,
    position: Vec3,
    velocity: Vec3,
    gravity_mps2: f32,
    drag_per_s: f32,
    age_s: f32,
    lifetime_s: f32,
    base_size_m: f32,
    stretch_gain: f32,
    color: Vec4,
}

impl Default for SakugaSlot {
    fn default() -> Self {
        Self {
            active: false,
            bucket: SakugaBucket::AdditiveSpark,
            priority: 0,
            cadence: SakugaCadence::Fps12,
            spawn_seq: 0,
            position: Vec3::ZERO,
            velocity: Vec3::ZERO,
            gravity_mps2: 0.0,
            drag_per_s: 0.0,
            age_s: 0.0,
            lifetime_s: MIN_LIFETIME_S,
            base_size_m: MIN_DENOM,
            stretch_gain: 0.0,
            color: Vec4::ZERO,
        }
    }
}

impl SakugaSlot {
    fn to_quad(self) -> SakugaQuad {
        let stepped_t = stepped_frame_t(self.age_s, self.lifetime_s, self.cadence);
        let (stretch_axis, width_m, length_m) =
            stretch_along_velocity(self.velocity, self.base_size_m, self.stretch_gain);
        let fade = (1.0 - stepped_t).clamp(0.0, 1.0);
        let alpha = (self.color.w * fade * fade).clamp(0.0, 1.0);
        SakugaQuad {
            center: self.position,
            stretch_axis,
            width_m,
            length_m,
            stepped_t,
            alpha,
            color: Vec4::new(self.color.x, self.color.y, self.color.z, alpha),
            bucket: self.bucket as u8,
        }
    }
}

/// Fixed-capacity (`<= 512`), 3-draw *sakuga* particle pool with zero runtime
/// heap allocations after construction.
#[derive(Resource)]
pub struct SakugaPool {
    slots: Vec<SakugaSlot>,
    draw_scratch: Vec<SakugaQuad>,
    active_count: usize,
    next_spawn_seq: u64,
    freeze_ticks: u16,
    rng: VfxRng,
    #[cfg(test)]
    slot_visits: usize,
}

impl SakugaPool {
    /// Allocates fixed storage for [`MAX_SAKUGA_PARTICLES`] slots and quad draw scratch once.
    pub fn new(seed: u64) -> Self {
        let mut slots = Vec::with_capacity(MAX_SAKUGA_PARTICLES);
        slots.resize_with(MAX_SAKUGA_PARTICLES, SakugaSlot::default);
        Self {
            slots,
            draw_scratch: Vec::with_capacity(MAX_SAKUGA_PARTICLES),
            active_count: 0,
            next_spawn_seq: 1,
            freeze_ticks: 0,
            rng: VfxRng::new(seed),
            #[cfg(test)]
            slot_visits: 0,
        }
    }

    /// Hard capacity of the pool (`512`).
    #[cfg(test)]
    pub const fn capacity(&self) -> usize {
        MAX_SAKUGA_PARTICLES
    }

    /// Number of currently active particles (`<= 512`).
    #[cfg(test)]
    pub const fn active_count(&self) -> usize {
        self.active_count
    }

    /// Remaining impact hit-stop freeze frames.
    #[cfg(test)]
    pub const fn freeze_ticks(&self) -> u16 {
        self.freeze_ticks
    }

    /// Triggers or extends impact hit-stop freeze frames without stacking unboundedly.
    pub fn trigger_hit_stop(&mut self, ticks: u16) {
        self.freeze_ticks = self.freeze_ticks.max(ticks);
    }

    /// Clears all active particles and hit-stop state with zero heap allocations.
    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.active = false;
        }
        self.draw_scratch.clear();
        self.active_count = 0;
        self.freeze_ticks = 0;
    }

    /// Spawns one validated particle into the fixed 512-slot pool with zero allocations.
    ///
    /// Rejects (`None`) any spawn with non-finite position, velocity, lifetime,
    /// size, drag, gravity, stretch gain, or color, or non-positive lifetime/size.
    /// When full (`512`), deterministically recycles the lowest-priority slot,
    /// breaking ties by oldest `spawn_seq` (then lowest slot index).
    pub fn spawn(&mut self, desc: SakugaSpawn) -> Option<usize> {
        if !desc.position.is_finite()
            || !desc.velocity.is_finite()
            || !desc.color.is_finite()
            || !desc.lifetime_s.is_finite()
            || desc.lifetime_s <= 0.0
            || !desc.base_size_m.is_finite()
            || desc.base_size_m <= 0.0
            || !desc.gravity_mps2.is_finite()
            || !desc.drag_per_s.is_finite()
            || !desc.stretch_gain.is_finite()
        {
            return None;
        }

        let velocity = clamp_vec3_length(desc.velocity, MAX_SPEED_MPS);
        let lifetime_s = desc.lifetime_s.clamp(MIN_LIFETIME_S, MAX_LIFETIME_S);
        let base_size_m = desc.base_size_m.clamp(MIN_DENOM, MAX_SIZE_M);
        let gravity_mps2 = desc.gravity_mps2.clamp(-MAX_GRAVITY_MPS2, MAX_GRAVITY_MPS2);
        let drag_per_s = desc.drag_per_s.clamp(0.0, MAX_DRAG_PER_S);
        let stretch_gain = desc.stretch_gain.clamp(0.0, MAX_STRETCH_FACTOR);
        let color = Vec4::new(
            desc.color.x.clamp(0.0, MAX_HDR_CHANNEL),
            desc.color.y.clamp(0.0, MAX_HDR_CHANNEL),
            desc.color.z.clamp(0.0, MAX_HDR_CHANNEL),
            desc.color.w.clamp(0.0, 1.0),
        );

        let slot_idx = self.select_slot_index();
        let was_active = self.slots[slot_idx].active;
        let spawn_seq = self.next_spawn_seq;
        self.next_spawn_seq = self.next_spawn_seq.wrapping_add(1);

        self.slots[slot_idx] = SakugaSlot {
            active: true,
            bucket: desc.bucket,
            priority: desc.priority,
            cadence: desc.cadence,
            spawn_seq,
            position: desc.position,
            velocity,
            gravity_mps2,
            drag_per_s,
            age_s: 0.0,
            lifetime_s,
            base_size_m,
            stretch_gain,
            color,
        };
        if !was_active {
            self.active_count += 1;
        }
        Some(slot_idx)
    }

    /// Spawns a deterministic burst of `count` particles using the pool's internal [`VfxRng`].
    ///
    /// Returns the number of particles successfully spawned.
    pub fn spawn_burst(
        &mut self,
        origin: Vec3,
        count: usize,
        speed_mps: f32,
        bucket: SakugaBucket,
        priority: u8,
        cadence: SakugaCadence,
    ) -> usize {
        self.burst(
            count,
            speed_mps,
            SakugaSpawn {
                bucket,
                priority,
                cadence,
                position: origin,
                velocity: Vec3::ZERO,
                gravity_mps2: -5.0,
                drag_per_s: 2.2,
                stretch_gain: 0.45,
                color: Vec4::new(1.4, 0.95, 0.45, 1.0),
                ..default()
            },
        )
    }

    /// Spawns `count` particles like `like`, each with its own direction,
    /// speed, lifetime and size. `like.velocity` is added to all of them.
    fn burst(&mut self, count: usize, speed_mps: f32, like: SakugaSpawn) -> usize {
        if !like.position.is_finite() || !speed_mps.is_finite() || speed_mps < 0.0 {
            return 0;
        }
        let capped_speed = speed_mps.min(MAX_SPEED_MPS);
        let mut spawned = 0;
        for _ in 0..count {
            let dir = self.rng.unit_dir_3d();
            let speed = capped_speed * self.rng.range_f32(0.55, 1.0);
            let lifetime_s = self.rng.range_f32(0.22, 0.55);
            let base_size_m = self.rng.range_f32(0.06, 0.18);
            let desc = SakugaSpawn {
                velocity: like.velocity + dir * speed,
                lifetime_s,
                base_size_m,
                ..like
            };
            if self.spawn(desc).is_some() {
                spawned += 1;
            }
        }
        spawned
    }

    /// Advances all active particles by `dt_s` with zero heap allocations.
    ///
    /// While `freeze_ticks > 0`, decrements `freeze_ticks` and holds every
    /// particle's position, velocity, and age on the impact freeze frame.
    pub fn step(&mut self, dt_s: f32) {
        if !dt_s.is_finite() || dt_s <= 0.0 {
            return;
        }
        if self.freeze_ticks > 0 {
            self.freeze_ticks -= 1;
            return;
        }
        if self.active_count == 0 {
            return;
        }
        let dt = dt_s.min(0.25);
        for slot in &mut self.slots {
            #[cfg(test)]
            {
                self.slot_visits += 1;
            }
            if !slot.active {
                continue;
            }
            slot.age_s += dt;
            if slot.age_s >= slot.lifetime_s || !slot.age_s.is_finite() {
                slot.active = false;
                self.active_count = self.active_count.saturating_sub(1);
                continue;
            }
            let drag = (-slot.drag_per_s * dt).exp();
            let mut vel = slot.velocity * drag;
            vel.y += slot.gravity_mps2 * dt;
            slot.velocity = clamp_vec3_length(vel, MAX_SPEED_MPS);
            let next_pos = slot.position + slot.velocity * dt;
            if next_pos.is_finite() {
                slot.position = next_pos;
            } else {
                slot.active = false;
                self.active_count = self.active_count.saturating_sub(1);
            }
        }
    }

    /// Packs all active particles into strictly [`BUCKET_COUNT`] (`3`) contiguous
    /// draw buckets inside the pre-allocated scratch buffer with zero allocations.
    pub fn build_draw_batches(&mut self) -> ([DrawBucketSlice; BUCKET_COUNT], &[SakugaQuad]) {
        self.draw_scratch.clear();
        let mut slices = SakugaBucket::ALL.map(|bucket| DrawBucketSlice {
            bucket,
            start: 0,
            len: 0,
        });
        if self.active_count == 0 {
            return (slices, &self.draw_scratch);
        }

        for bucket in SakugaBucket::ALL {
            let start = self.draw_scratch.len();
            for slot in &self.slots {
                #[cfg(test)]
                {
                    self.slot_visits += 1;
                }
                if slot.active && slot.bucket == bucket {
                    debug_assert!(self.draw_scratch.len() < MAX_SAKUGA_PARTICLES);
                    self.draw_scratch.push(slot.to_quad());
                }
            }
            let len = self.draw_scratch.len() - start;
            slices[bucket.index()] = DrawBucketSlice { bucket, start, len };
        }

        (slices, self.draw_scratch.as_slice())
    }

    /// Counts active particles per draw bucket in canonical [`SakugaBucket::ALL`] order.
    #[cfg(test)]
    pub fn bucket_counts(&self) -> [usize; BUCKET_COUNT] {
        let mut counts = [0; BUCKET_COUNT];
        for slot in &self.slots {
            if slot.active {
                counts[slot.bucket.index()] += 1;
            }
        }
        counts
    }

    fn select_slot_index(&self) -> usize {
        if self.active_count < MAX_SAKUGA_PARTICLES {
            for (idx, slot) in self.slots.iter().enumerate() {
                if !slot.active {
                    return idx;
                }
            }
        }
        // Pool is full: deterministically recycle the lowest-priority slot,
        // breaking ties by largest wrapping age (`current_seq.wrapping_sub(slot.spawn_seq)`),
        // then lowest slot index.
        let current_seq = self.next_spawn_seq;
        let mut victim = 0usize;
        let mut best_key = (
            self.slots[0].priority,
            std::cmp::Reverse(current_seq.wrapping_sub(self.slots[0].spawn_seq)),
            0usize,
        );
        for (idx, slot) in self.slots.iter().enumerate().skip(1) {
            let key = (
                slot.priority,
                std::cmp::Reverse(current_seq.wrapping_sub(slot.spawn_seq)),
                idx,
            );
            if key < best_key {
                best_key = key;
                victim = idx;
            }
        }
        victim
    }
}

#[inline]
fn clamp_vec3_length(v: Vec3, max_len: f32) -> Vec3 {
    if !v.is_finite() {
        return Vec3::ZERO;
    }
    let len_sq = v.length_squared();
    if !len_sq.is_finite() {
        return Vec3::ZERO;
    }
    if len_sq > max_len * max_len {
        let len = len_sq.sqrt().max(MIN_DENOM);
        v * (max_len / len)
    } else {
        v
    }
}

/// Height of the hands above the feet, where blows and sparks land.
const HANDS_M: f32 = 1.1;
/// How far in front of the traveler a blow lands.
const STRIKE_REACH_M: f32 = 0.8;
const LIGHT_HIT_STOP: u16 = 2;
const HEAVY_HIT_STOP: u16 = 4;
/// A ring ends this many times wider than it starts.
const RING_GROWTH: f32 = 4.0;
/// Width of a ring's lit band against its radius.
const RING_BAND: f32 = 0.35;
const RING_SIDES: usize = 24;

/// One mesh on screen per draw bucket.
#[derive(Component)]
struct Sheet(SakugaBucket);

/// Linear colour of kicked-up dust at a clear midday.
const DUST_COLOR: Vec3 = Vec3::new(0.55, 0.5, 0.42);

/// Particles for play and plain captures. Suites that hold time skip this.
pub(crate) fn register(app: &mut App) {
    app.insert_resource(SakugaPool::new(0))
        .add_message::<Cue>()
        .add_systems(Startup, lay_sheets)
        // After the camera, so quads face the view this frame is drawn from.
        .add_systems(Update, (emit, step, draw).chain().after(crate::follow));
}

/// Rings the mesh has room for before it grows. One cue throws at most one,
/// and it is gone in 0.42 s. A full pool of them would need a megabyte.
const RING_SHEET_QUADS: usize = 64;

/// One empty triangle, so the renderer never uploads an empty buffer, with
/// room for the particles [`weave`] will write.
fn blank_sheet(bucket: SakugaBucket) -> Mesh {
    let (vertices, indices) = match bucket {
        SakugaBucket::DistortionRing => (
            RING_SHEET_QUADS * RING_SIDES * 2,
            RING_SHEET_QUADS * RING_SIDES * 6,
        ),
        _ => (MAX_SAKUGA_PARTICLES * 5, MAX_SAKUGA_PARTICLES * 12),
    };
    let mut positions = Vec::with_capacity(vertices);
    positions.resize(3, [0_f32; 3]);
    let mut colors = Vec::with_capacity(vertices);
    colors.resize(3, [0_f32; 4]);
    let mut corners = Vec::with_capacity(indices);
    corners.extend([0_u32, 1, 2]);
    Mesh::new(PrimitiveTopology::TriangleList, default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
        .with_inserted_indices(Indices::U32(corners))
}

fn lay_sheets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    for bucket in SakugaBucket::ALL {
        commands.spawn((
            Sheet(bucket),
            Mesh3d(meshes.add(blank_sheet(bucket))),
            MeshMaterial3d(materials.add(StandardMaterial {
                unlit: true,
                cull_mode: None,
                alpha_mode: match bucket {
                    SakugaBucket::AdditiveSpark => AlphaMode::Add,
                    _ => AlphaMode::Blend,
                },
                ..default()
            })),
            Transform::default(),
            Visibility::Hidden,
            (NoFrustumCulling, NotShadowCaster, NotShadowReceiver),
        ));
    }
}

/// The same actor, tick and cue always throw the same particles.
fn cue_seed(actor: Entity, tick: u64, cue: Cue, nth: u64) -> u64 {
    actor.to_bits().rotate_left(32)
        ^ tick.wrapping_mul(VfxRng::MULTIPLIER)
        ^ ((cue as u64) << 32 | nth)
}

fn emit(
    mut cues: MessageReader<Cue>,
    mut pool: ResMut<SakugaPool>,
    player: Single<(Entity, &Transform), With<Player>>,
    valley: Res<Valley>,
    (journal, snapshot): (Option<Res<RegionJournal>>, Option<Res<Snapshot>>),
    shade: Option<Res<Shade>>,
) {
    // A new region has a new origin, so old particles would land elsewhere.
    if valley.is_changed() {
        pool.clear();
    }
    let tick = snapshot
        .map(|s| s.tick)
        .or_else(|| journal.map(|j| j.sim().tick()))
        .unwrap_or_default();
    let (actor, at) = *player;
    let light = shade.map_or(Vec3::ONE, |shade| hour_light(palette(*shade).0));
    for (nth, &cue) in (0..).zip(cues.read()) {
        pool.rng = VfxRng::new(cue_seed(actor, tick, cue, nth));
        pool.answer(cue, at, light);
    }
}

impl SakugaPool {
    /// What a cue looks like. A cue carries no position, so every effect sits
    /// at the traveler's feet or in front of the traveler's hands. The sheets
    /// are unlit, so dust takes the `light` of the hour here. Sparks and shock
    /// rings give their own.
    fn answer(&mut self, cue: Cue, at: &Transform, light: Vec3) {
        use SakugaBucket::AdditiveSpark;
        use SakugaCadence::Fps24;
        let forward = at.rotation * Vec3::Z;
        let hands = at.translation + Vec3::Y * HANDS_M + forward * STRIKE_REACH_M;
        match cue {
            Cue::Step => self.dust(at.translation, 3, 0.5, light),
            Cue::Jump => self.dust(at.translation, 8, 1.0, light),
            Cue::Dodge => self.dust(at.translation, 12, 1.6, light),
            Cue::Land => {
                self.dust(at.translation, 14, 1.6, light);
                self.ring(at.translation + Vec3::Y * 0.05, Vec3::Y, 0.3);
            }
            Cue::Gather => {
                self.burst(
                    10,
                    0.7,
                    SakugaSpawn {
                        position: at.translation + Vec3::Y * 0.5 + forward * 0.5,
                        velocity: Vec3::Y * 0.9,
                        gravity_mps2: 0.4,
                        color: Vec4::new(0.5, 1.2, 0.55, 0.9),
                        ..default()
                    },
                );
            }
            Cue::Forge => {
                self.spawn_burst(hands, 24, 3.0, AdditiveSpark, 160, Fps24);
            }
            Cue::LightStrike => {
                self.spawn_burst(hands, 16, 4.0, AdditiveSpark, 180, Fps24);
                self.trigger_hit_stop(LIGHT_HIT_STOP);
            }
            Cue::HeavyStrike => {
                self.spawn_burst(hands, 32, 6.0, AdditiveSpark, 200, Fps24);
                self.ring(hands, forward, 0.7);
                self.trigger_hit_stop(HEAVY_HIT_STOP);
            }
            Cue::Guard => {
                self.spawn_burst(hands, 10, 3.0, AdditiveSpark, 180, Fps24);
                self.ring(hands, forward, 0.6);
            }
            Cue::Order | Cue::Wind | Cue::Rain | Cue::TeaSip => {}
        }
    }

    fn dust(&mut self, feet: Vec3, count: usize, speed_mps: f32, light: Vec3) {
        self.burst(
            count,
            speed_mps,
            SakugaSpawn {
                bucket: SakugaBucket::AlphaRibbon,
                priority: 60,
                position: feet + Vec3::Y * 0.12,
                velocity: Vec3::Y * 0.4,
                gravity_mps2: 0.3,
                drag_per_s: 4.0,
                color: (DUST_COLOR * light).extend(0.3),
                ..default()
            },
        );
    }

    /// A shock ring lying across `normal`. The slow drift along it carries the
    /// direction through the pool, which keeps only a velocity.
    fn ring(&mut self, center: Vec3, normal: Vec3, alpha: f32) {
        self.spawn(SakugaSpawn {
            bucket: SakugaBucket::DistortionRing,
            priority: 220,
            position: center,
            velocity: normal * 0.05,
            gravity_mps2: 0.0,
            drag_per_s: 0.0,
            lifetime_s: 0.42,
            base_size_m: 0.25,
            stretch_gain: 0.0,
            color: Vec4::new(0.9, 0.88, 0.8, alpha),
            ..default()
        });
    }
}

fn step(time: Res<Time>, mut pool: ResMut<SakugaPool>) {
    pool.step(time.delta_secs());
}

fn draw(
    mut pool: ResMut<SakugaPool>,
    mut was_active: Local<bool>,
    eye: Single<&Transform, (With<Chase>, Without<Sheet>)>,
    mut sheets: Query<(&Sheet, &Mesh3d, &mut Transform, &mut Visibility)>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    // Draw one empty frame to hide sheets after expiry or a region clear.
    if pool.active_count == 0 && !*was_active {
        return;
    }
    *was_active = pool.active_count != 0;
    let (slices, quads) = pool.build_draw_batches();
    for (sheet, mesh, mut at, mut visibility) in &mut sheets {
        let slice = slices[sheet.0.index()];
        let quads = &quads[slice.start..slice.start + slice.len];
        let Some(first) = quads.first() else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        let Some(mut mesh) = meshes.get_mut(&mesh.0) else {
            continue;
        };
        // Blended meshes sort by their origin, so it goes with the particles.
        at.translation = first.center;
        weave(
            &mut mesh,
            slice.bucket,
            quads,
            first.center,
            eye.translation,
        );
        visibility.set_if_neq(Visibility::Inherited);
    }
}

/// Rewrites one bucket's mesh in the buffers it already has.
fn weave(mesh: &mut Mesh, bucket: SakugaBucket, quads: &[SakugaQuad], origin: Vec3, eye: Vec3) {
    let ring = bucket == SakugaBucket::DistortionRing;
    if let Some(VertexAttributeValues::Float32x3(out)) =
        mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    {
        out.clear();
        for quad in quads {
            let center = quad.center - origin;
            if ring {
                let (u, v) = quad.stretch_axis.any_orthonormal_pair();
                let outer = quad.width_m * (1.0 + (RING_GROWTH - 1.0) * quad.stepped_t);
                for side in 0..RING_SIDES {
                    let (sin, cos) = (side as f32 / RING_SIDES as f32 * TAU).sin_cos();
                    let spoke = (u * cos + v * sin) * outer;
                    out.push((center + spoke * (1.0 - RING_BAND)).to_array());
                    out.push((center + spoke).to_array());
                }
            } else {
                let along = quad.stretch_axis;
                let across = along
                    .cross(eye - quad.center)
                    .try_normalize()
                    .unwrap_or_else(|| along.any_orthonormal_vector());
                let along = along * quad.length_m * 0.5;
                let across = across * quad.width_m * 0.5;
                for corner in [Vec3::ZERO, along, across, -along, -across] {
                    out.push((center + corner).to_array());
                }
            }
        }
    }
    if let Some(VertexAttributeValues::Float32x4(out)) = mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR) {
        out.clear();
        for quad in quads {
            // Lit in the middle or on the outer rim, clear at the other edge.
            let lit = quad.color.to_array();
            let clear = quad.color.truncate().extend(0.0).to_array();
            if ring {
                for _ in 0..RING_SIDES {
                    out.extend([clear, lit]);
                }
            } else {
                out.extend([lit, clear, clear, clear, clear]);
            }
        }
    }
    if let Some(Indices::U32(out)) = mesh.indices_mut() {
        out.clear();
        for nth in 0..quads.len() as u32 {
            if ring {
                let sides = RING_SIDES as u32;
                let base = nth * sides * 2;
                for side in 0..sides {
                    let a = base + side * 2;
                    let b = base + (side + 1) % sides * 2;
                    out.extend([a, a + 1, b, b, a + 1, b + 1]);
                }
            } else {
                let base = nth * 5;
                for corner in 0..4 {
                    out.extend([base, base + 1 + corner, base + 1 + (corner + 1) % 4]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::tests::{assert_replay, client, frame, press, repeatable_client, sim};

    /// A client that has already drawn one frame with its particles wired.
    fn lively() -> App {
        let mut app = repeatable_client();
        app.insert_resource(SakugaPool::new(0))
            .add_message::<Cue>()
            .add_systems(Update, (emit, step, draw).chain().after(crate::follow));
        bevy::ecs::system::RunSystemOnce::run_system_once(app.world_mut(), lay_sheets).unwrap();
        frame(&mut app, 16);
        app
    }

    fn player(app: &mut App) -> Entity {
        let world = app.world_mut();
        let mut query = world.query_filtered::<Entity, With<Player>>();
        query.single(world).unwrap()
    }

    fn sheets(app: &mut App) -> Vec<(SakugaBucket, Visibility, usize, usize)> {
        let world = app.world_mut();
        let mut query = world.query::<(&Sheet, &Mesh3d, &Visibility)>();
        let meshes = world.resource::<Assets<Mesh>>();
        query
            .iter(world)
            .map(|(sheet, mesh, visibility)| {
                let mesh = meshes.get(&mesh.0).unwrap();
                let vertices = mesh.count_vertices();
                assert!(mesh.indices().unwrap().iter().all(|i| i < vertices));
                assert!(
                    mesh.attribute(Mesh::ATTRIBUTE_POSITION)
                        .and_then(|a| a.as_float3())
                        .unwrap()
                        .iter()
                        .flatten()
                        .all(|x| x.is_finite())
                );
                let triangles = mesh.indices().unwrap().len() / 3;
                (sheet.0, *visibility, vertices, triangles)
            })
            .collect()
    }

    #[test]
    fn dust_dims_with_the_hour_and_sparks_do_not() {
        use elnath_sim::{TimeOfDay, Weather, WorldClock};
        let brightest = |time, cue| {
            let mut app = lively();
            app.insert_resource(Shade::from(WorldClock {
                time,
                weather: Weather::Clear,
                ..WorldClock::at(42, 0)
            }));
            let world = app.world_mut();
            world.write_message(cue);
            bevy::ecs::system::RunSystemOnce::run_system_once(&mut *world, emit).unwrap();
            let mut pool = world.resource_mut::<SakugaPool>();
            let quads = pool.build_draw_batches().1;
            assert!(!quads.is_empty());
            quads
                .iter()
                .map(|q| q.color.truncate().max_element())
                .fold(0., f32::max)
        };
        let noon = brightest(TimeOfDay::Midday, Cue::Dodge);
        let night = brightest(TimeOfDay::Night, Cue::Dodge);
        assert!((noon - DUST_COLOR.max_element()).abs() < 1e-3, "{noon}");
        assert!(night > 0. && night < noon * 0.35, "{night} {noon}");
        assert_eq!(
            brightest(TimeOfDay::Midday, Cue::Forge),
            brightest(TimeOfDay::Night, Cue::Forge)
        );
    }

    #[test]
    fn sheets_have_room_for_a_full_pool_and_64_rings() {
        let mut pool = SakugaPool::new(7);
        for bucket in SakugaBucket::ALL {
            pool.clear();
            if bucket == SakugaBucket::DistortionRing {
                for _ in 0..RING_SHEET_QUADS {
                    pool.ring(Vec3::ZERO, Vec3::Y, 0.5);
                }
            } else {
                let fps = SakugaCadence::Fps24;
                pool.spawn_burst(Vec3::ZERO, MAX_SAKUGA_PARTICLES, 3., bucket, 200, fps);
            }
            let count = pool.active_count();
            let quads = pool.build_draw_batches().1;
            assert_eq!(quads.len(), count);
            let mut mesh = blank_sheet(bucket);
            assert_eq!(mesh.count_vertices(), 3);
            let allocs =
                crate::heap::allocs(|| weave(&mut mesh, bucket, quads, Vec3::ZERO, Vec3::Z));
            assert_eq!(allocs, 0, "{bucket:?}");
            let each = if bucket == SakugaBucket::DistortionRing {
                assert_eq!(count, RING_SHEET_QUADS);
                RING_SIDES * 2
            } else {
                assert_eq!(count, MAX_SAKUGA_PARTICLES);
                5
            };
            assert_eq!(mesh.count_vertices(), count * each);
        }
    }

    const EVERY_CUE: [Cue; 13] = [
        Cue::Step,
        Cue::Jump,
        Cue::Land,
        Cue::Gather,
        Cue::Forge,
        Cue::Order,
        Cue::Wind,
        Cue::Rain,
        Cue::Dodge,
        Cue::LightStrike,
        Cue::HeavyStrike,
        Cue::Guard,
        Cue::TeaSip,
    ];

    #[test]
    fn vfx_pool_never_exceeds_512_and_leaves_replay_unchanged() {
        let mut plain = client();
        frame(&mut plain, 16);
        let mut apps = [plain, lively(), lively()];
        // The seed uses the player's entity, so only equal players can be compared.
        let [_, a, b] = &mut apps;
        assert_eq!(player(a), player(b));
        let mut fullest = 0;
        for i in 0..60 {
            for app in &mut apps {
                if i == 2 {
                    press(app, KeyCode::KeyW);
                }
                for _ in 0..4 {
                    for cue in EVERY_CUE {
                        app.world_mut().write_message(cue);
                    }
                }
                frame(app, 16);
            }
            let [plain, a, b] = &mut apps;
            assert_eq!(sim(plain).tick(), sim(a).tick());
            assert_eq!(sim(plain).digest().unwrap(), sim(a).digest().unwrap());

            let mut pool = a.world_mut().resource_mut::<SakugaPool>();
            let active = pool.active_count();
            assert!(active <= MAX_SAKUGA_PARTICLES);
            assert_eq!(pool.bucket_counts().iter().sum::<usize>(), active);
            fullest = fullest.max(active);
            let quads = pool.build_draw_batches().1.to_vec();
            assert!(quads.len() <= MAX_SAKUGA_PARTICLES);
            let mut twin = b.world_mut().resource_mut::<SakugaPool>();
            assert_eq!(quads, twin.build_draw_batches().1, "frame {i}");
        }
        assert_eq!(fullest, MAX_SAKUGA_PARTICLES, "the cap was never tested");
        assert_replay(&apps[1]);
    }

    #[test]
    fn cues_fill_three_sheets_that_hide_once_the_burst_is_over() {
        let mut app = lively();
        assert!(sheets(&mut app).iter().all(|s| s.1 == Visibility::Hidden));
        for cue in [Cue::Order, Cue::Wind, Cue::Rain, Cue::TeaSip] {
            app.world_mut().write_message(cue);
        }
        frame(&mut app, 16);
        assert_eq!(app.world().resource::<SakugaPool>().active_count(), 0);

        app.world_mut().write_message(Cue::Land);
        app.world_mut().write_message(Cue::HeavyStrike);
        frame(&mut app, 16);
        assert_eq!(
            sheets(&mut app),
            [
                (
                    SakugaBucket::AdditiveSpark,
                    Visibility::Inherited,
                    32 * 5,
                    32 * 4
                ),
                (
                    SakugaBucket::AlphaRibbon,
                    Visibility::Inherited,
                    14 * 5,
                    14 * 4
                ),
                (
                    SakugaBucket::DistortionRing,
                    Visibility::Inherited,
                    2 * 48,
                    2 * 48
                ),
            ]
        );
        for _ in 0..60 {
            frame(&mut app, 16);
        }
        assert_eq!(app.world().resource::<SakugaPool>().active_count(), 0);
        assert!(sheets(&mut app).iter().all(|s| s.1 == Visibility::Hidden));
    }

    #[test]
    fn a_new_region_clears_the_old_particles() {
        let mut app = lively();
        app.world_mut().write_message(Cue::Land);
        frame(&mut app, 16);
        assert!(app.world().resource::<SakugaPool>().active_count() > 0);
        app.world_mut().resource_mut::<Valley>().set_changed();
        frame(&mut app, 16);
        assert_eq!(app.world().resource::<SakugaPool>().active_count(), 0);
        assert!(sheets(&mut app).iter().all(|s| s.1 == Visibility::Hidden));
    }

    #[test]
    fn idle_pool_skips_slots_and_resumes_after_hit_stop() {
        let mut pool = SakugaPool::new(17);
        let idle_second = |pool: &mut SakugaPool| {
            let before = pool.slot_visits;
            for _ in 0..60 {
                pool.step(1. / 60.);
                let (slices, quads) = pool.build_draw_batches();
                assert!(quads.is_empty());
                for (slice, bucket) in slices.iter().zip(SakugaBucket::ALL) {
                    assert_eq!((slice.bucket, slice.start, slice.len), (bucket, 0, 0));
                }
            }
            assert_eq!(pool.slot_visits, before);
        };
        idle_second(&mut pool);
        assert_eq!(pool.burst(8, 2., default()), 8);
        pool.step(1. / 60.);
        assert_eq!(pool.build_draw_batches().1.len(), 8);
        assert_eq!(pool.slot_visits, (1 + BUCKET_COUNT) * pool.capacity());
        for _ in 0..3 {
            pool.step(0.25);
        }
        assert_eq!(pool.active_count(), 0);
        idle_second(&mut pool);

        pool.trigger_hit_stop(2);
        pool.step(1. / 60.);
        assert_eq!(pool.freeze_ticks(), 1);
        assert_eq!(pool.burst(pool.capacity(), 2., default()), pool.capacity());
        pool.step(1. / 60.);
        assert_eq!(pool.freeze_ticks(), 0);
        assert!(pool.slots.iter().all(|slot| slot.age_s == 0.));
        pool.step(1. / 60.);
        assert!(pool.slots.iter().all(|slot| slot.age_s > 0.));
        assert_eq!(pool.build_draw_batches().1.len(), MAX_SAKUGA_PARTICLES);
    }

    #[test]
    fn the_seed_separates_actor_tick_and_cue() {
        let [a, b] = [1, 2].map(|i| Entity::from_raw_u32(i).unwrap());
        let seeds = [
            cue_seed(a, 7, Cue::Step, 0),
            cue_seed(b, 7, Cue::Step, 0),
            cue_seed(a, 8, Cue::Step, 0),
            cue_seed(a, 7, Cue::Land, 0),
            cue_seed(a, 7, Cue::Step, 1),
        ];
        for (i, seed) in seeds.iter().enumerate() {
            assert!(!seeds[..i].contains(seed));
        }
        assert_eq!(seeds[0], cue_seed(a, 7, Cue::Step, 0));
    }

    #[test]
    fn vfx_rng_is_deterministic_finite_and_bounded() {
        let mut a = VfxRng::new(0x5EED_CAFE_1234);
        let mut b = VfxRng::new(0x5EED_CAFE_1234);
        for _ in 0..256 {
            assert_eq!(a.next_u32(), b.next_u32());
            let fa = a.next_f32();
            let fb = b.next_f32();
            assert_eq!(fa, fb);
            assert!(fa.is_finite() && (0.0..1.0).contains(&fa));
            let da = a.unit_dir_3d();
            let db = b.unit_dir_3d();
            assert_eq!(da, db);
            assert!(da.is_finite() && (da.length() - 1.0).abs() < 1e-4);
        }
        assert_eq!(a.range_f32(f32::NAN, 1.0), 0.0);
    }

    #[test]
    fn vfx_rng_range_f32_handles_extreme_finite_bounds_without_overflow() {
        let mut rng = VfxRng::new(0xDEAD_BEEF_4242);
        let mut saw_neg = false;
        let mut saw_pos = false;
        for _ in 0..256 {
            let v = rng.range_f32(-f32::MAX, f32::MAX);
            assert!(
                v.is_finite(),
                "range_f32(-f32::MAX, f32::MAX) overflowed: {v}"
            );
            assert!((-f32::MAX..=f32::MAX).contains(&v));
            saw_neg |= v < 0.0;
            saw_pos |= v > 0.0;

            let rev = rng.range_f32(f32::MAX, -f32::MAX);
            assert!(rev.is_finite() && (-f32::MAX..=f32::MAX).contains(&rev));
        }
        assert!(saw_neg && saw_pos, "expected samples on both sides of zero");
        assert_eq!(rng.range_f32(f32::MAX, f32::MAX), f32::MAX);
        assert_eq!(rng.range_f32(-f32::MAX, -f32::MAX), -f32::MAX);
    }

    #[test]
    fn stepped_frame_t_quantizes_12_and_24_fps_hold_frames() {
        // At 12 fps, frame step is 1/12 s (~0.08333 s). Two samples within the
        // same 12 fps hold frame must produce the exact same quantized phase.
        let t0 = stepped_frame_t(0.01, 1.0, SakugaCadence::Fps12);
        let t1 = stepped_frame_t(0.07, 1.0, SakugaCadence::Fps12);
        let t2 = stepped_frame_t(0.09, 1.0, SakugaCadence::Fps12);
        assert_eq!(t0, 0.0);
        assert_eq!(t1, t0);
        assert!((t2 - (1.0 / 12.0)).abs() < 1e-5);

        // At 24 fps, 0.05 s is already frame 1 (1/24 s).
        let f24_a = stepped_frame_t(0.01, 1.0, SakugaCadence::Fps24);
        let f24_b = stepped_frame_t(0.05, 1.0, SakugaCadence::Fps24);
        assert_eq!(f24_a, 0.0);
        assert!((f24_b - (1.0 / 24.0)).abs() < 1e-5);

        // Monotonicity and non-finite guards.
        let mut prev = 0.0_f32;
        for step in 0..=100 {
            let cur = stepped_frame_t(step as f32 * 0.01, 1.0, SakugaCadence::Fps12);
            assert!(cur >= prev && (0.0..=1.0).contains(&cur));
            prev = cur;
        }
        assert_eq!(stepped_frame_t(f32::NAN, 1.0, SakugaCadence::Fps12), 0.0);
        assert_eq!(
            stepped_frame_t(0.2, f32::INFINITY, SakugaCadence::Fps24),
            0.0
        );
    }

    #[test]
    fn stretch_along_velocity_aligns_and_handles_zero_and_nan() {
        let (axis, width, length) = stretch_along_velocity(Vec3::new(3.0, 4.0, 0.0), 0.2, 0.5);
        assert!((axis - Vec3::new(0.6, 0.8, 0.0)).length() < 1e-5);
        assert!((width - 0.2).abs() < 1e-6);
        assert!((length - 0.2 * (1.0 + 5.0 * 0.5)).abs() < 1e-5);

        let (zero_axis, z_w, z_l) = stretch_along_velocity(Vec3::ZERO, 0.2, 0.5);
        assert_eq!(zero_axis, Vec3::Y);
        assert_eq!(z_w, z_l);

        let (nan_axis, n_w, n_l) = stretch_along_velocity(Vec3::NAN, f32::NAN, f32::INFINITY);
        assert_eq!(nan_axis, Vec3::Y);
        assert!(n_w.is_finite() && n_l.is_finite() && n_w > 0.0 && n_l > 0.0);
    }

    #[test]
    fn pool_enforces_512_hard_cap_and_deterministic_priority_oldest_recycling() {
        let mut pool = SakugaPool::new(77);
        assert_eq!(pool.capacity(), MAX_SAKUGA_PARTICLES);
        assert_eq!(BUCKET_COUNT, 3);

        // Fill half with low-priority sparks (priority 10) and half with high-priority ribbons (priority 200).
        for i in 0..MAX_SAKUGA_PARTICLES {
            let low = i < 256;
            let idx = pool.spawn(SakugaSpawn {
                bucket: if low {
                    SakugaBucket::AdditiveSpark
                } else {
                    SakugaBucket::AlphaRibbon
                },
                priority: if low { 10 } else { 200 },
                position: Vec3::new(i as f32, 0.0, 0.0),
                ..Default::default()
            });
            assert_eq!(idx, Some(i));
        }
        assert_eq!(pool.active_count(), MAX_SAKUGA_PARTICLES);

        // Spawning 4 new DistortionRing particles must recycle slots 0, 1, 2, 3
        // (the oldest lowest-priority slots), never touching priority-200 ribbons.
        for k in 0..4 {
            let recycled = pool.spawn(SakugaSpawn {
                bucket: SakugaBucket::DistortionRing,
                priority: 150,
                position: Vec3::new(1000.0 + k as f32, 1.0, 0.0),
                ..Default::default()
            });
            assert_eq!(recycled, Some(k));
        }
        assert_eq!(pool.active_count(), MAX_SAKUGA_PARTICLES);
        assert_eq!(pool.bucket_counts(), [252, 256, 4]);

        let (slices, quads) = pool.build_draw_batches();
        assert_eq!(slices.len(), 3);
        assert_eq!(quads.len(), MAX_SAKUGA_PARTICLES);
        assert_eq!(slices[0].bucket, SakugaBucket::AdditiveSpark);
        assert_eq!(slices[0].len, 252);
        assert_eq!(slices[1].bucket, SakugaBucket::AlphaRibbon);
        assert_eq!(slices[1].len, 256);
        assert_eq!(slices[2].bucket, SakugaBucket::DistortionRing);
        assert_eq!(slices[2].len, 4);

        // Verify every quad inside each slice matches its bucket and is finite.
        for slice in slices {
            for quad in &quads[slice.start..slice.start + slice.len] {
                assert_eq!(quad.bucket, slice.bucket as u8);
                assert!(quad.center.is_finite());
                assert!(quad.stretch_axis.is_finite());
                assert!(quad.width_m.is_finite() && quad.length_m.is_finite());
                assert!(quad.color.is_finite());
            }
        }
    }

    #[test]
    fn hit_stop_freezes_particle_motion_and_age_for_exact_freeze_ticks() {
        let mut pool = SakugaPool::new(42);
        let slot = pool
            .spawn(SakugaSpawn {
                position: Vec3::new(1.0, 2.0, 3.0),
                velocity: Vec3::new(10.0, 0.0, 0.0),
                gravity_mps2: 0.0,
                drag_per_s: 0.0,
                lifetime_s: 0.5,
                ..Default::default()
            })
            .unwrap();
        pool.trigger_hit_stop(3);
        assert_eq!(pool.freeze_ticks(), 3);

        for remaining in (0..3).rev() {
            pool.step(1.0 / 60.0);
            assert_eq!(pool.freeze_ticks(), remaining);
            let (_, quads) = pool.build_draw_batches();
            assert_eq!(quads.len(), 1);
            assert_eq!(quads[0].center, Vec3::new(1.0, 2.0, 3.0));
            assert_eq!(slot, 0);
        }

        // Next tick resumes normal integration.
        pool.step(0.1);
        let (_, quads) = pool.build_draw_batches();
        assert_eq!(quads.len(), 1);
        assert!((quads[0].center.x - 2.0).abs() < 1e-4);
    }

    #[test]
    fn spawn_rejects_non_finite_and_invalid_inputs_without_corrupting_pool() {
        let mut pool = SakugaPool::new(9);
        let bad_cases = [
            SakugaSpawn {
                position: Vec3::NAN,
                ..Default::default()
            },
            SakugaSpawn {
                velocity: Vec3::splat(f32::INFINITY),
                ..Default::default()
            },
            SakugaSpawn {
                lifetime_s: f32::NAN,
                ..Default::default()
            },
            SakugaSpawn {
                lifetime_s: 0.0,
                ..Default::default()
            },
            SakugaSpawn {
                lifetime_s: -1.0,
                ..Default::default()
            },
            SakugaSpawn {
                base_size_m: 0.0,
                ..Default::default()
            },
            SakugaSpawn {
                color: Vec4::new(1.0, f32::NAN, 1.0, 1.0),
                ..Default::default()
            },
            SakugaSpawn {
                gravity_mps2: f32::INFINITY,
                ..Default::default()
            },
            SakugaSpawn {
                drag_per_s: f32::NAN,
                ..Default::default()
            },
            SakugaSpawn {
                stretch_gain: f32::NEG_INFINITY,
                ..Default::default()
            },
        ];
        for bad in bad_cases {
            assert_eq!(pool.spawn(bad), None);
        }
        assert_eq!(pool.active_count(), 0);
        assert_eq!(
            pool.spawn_burst(
                Vec3::NAN,
                16,
                5.0,
                SakugaBucket::AdditiveSpark,
                100,
                SakugaCadence::Fps12
            ),
            0
        );
        // Non-finite or non-positive dt is a safe no-op.
        pool.step(f32::NAN);
        pool.step(f32::INFINITY);
        pool.step(-0.016);
        assert_eq!(pool.active_count(), 0);
    }

    #[test]
    fn zero_heap_allocations_during_spawn_step_and_batch_packing() {
        let mut pool = SakugaPool::new(2026);
        let allocs = crate::heap::allocs(|| {
            // Spawn past capacity (700 > 512) to exercise recycling path too.
            for i in 0..700 {
                let bucket = SakugaBucket::ALL[i % BUCKET_COUNT];
                let _ = pool.spawn(SakugaSpawn {
                    bucket,
                    priority: (i % 4) as u8 * 50,
                    cadence: if i % 2 == 0 {
                        SakugaCadence::Fps12
                    } else {
                        SakugaCadence::Fps24
                    },
                    position: Vec3::new(0.0, 1.0, 0.0),
                    velocity: Vec3::new((i % 7) as f32, 3.0, -2.0),
                    lifetime_s: 0.35,
                    ..Default::default()
                });
            }
            let _ = pool.spawn_burst(
                Vec3::new(1.0, 0.5, -1.0),
                32,
                8.0,
                SakugaBucket::AdditiveSpark,
                220,
                SakugaCadence::Fps24,
            );
            pool.trigger_hit_stop(2);
            for _ in 0..40 {
                pool.step(1.0 / 60.0);
                let (slices, quads) = pool.build_draw_batches();
                assert_eq!(slices.len(), BUCKET_COUNT);
                assert!(quads.len() <= MAX_SAKUGA_PARTICLES);
            }
        });
        assert_eq!(allocs, 0, "sakuga pool allocated on hot path: {allocs}");
    }

    #[test]
    fn pool_step_despawns_expired_particles_and_replays_deterministically() {
        let mut a = SakugaPool::new(1337);
        let mut b = SakugaPool::new(1337);
        assert_eq!(
            a.spawn_burst(
                Vec3::new(2.0, 1.0, -3.0),
                64,
                6.5,
                SakugaBucket::AlphaRibbon,
                128,
                SakugaCadence::Fps12
            ),
            64
        );
        assert_eq!(
            b.spawn_burst(
                Vec3::new(2.0, 1.0, -3.0),
                64,
                6.5,
                SakugaBucket::AlphaRibbon,
                128,
                SakugaCadence::Fps12
            ),
            64
        );
        for _ in 0..10 {
            a.step(1.0 / 60.0);
            b.step(1.0 / 60.0);
        }
        let (sa, qa) = a.build_draw_batches();
        let (sb, qb) = b.build_draw_batches();
        assert_eq!(sa, sb);
        assert_eq!(qa, qb);

        // Advance past max burst lifetime (0.55 s) so all particles expire cleanly.
        for _ in 0..60 {
            a.step(1.0 / 60.0);
        }
        assert_eq!(a.active_count(), 0);
        assert_eq!(a.bucket_counts(), [0, 0, 0]);

        // Clearing an active pool with hit-stop resets all state with zero allocations.
        b.trigger_hit_stop(4);
        assert!(b.active_count() > 0 && b.freeze_ticks() == 4);
        let clear_allocs = crate::heap::allocs(|| b.clear());
        assert_eq!(clear_allocs, 0);
        assert_eq!(b.active_count(), 0);
        assert_eq!(b.freeze_ticks(), 0);
    }

    #[test]
    fn pool_eviction_handles_u64_max_to_zero_sequence_rollover_and_index_ties() {
        let mut pool = SakugaPool::new(31415);
        // Position next_spawn_seq so filling 512 slots wraps cleanly across u64::MAX -> 0:
        // slot 0 gets u64::MAX - 510, ..., slot 510 gets u64::MAX, slot 511 gets 0.
        pool.next_spawn_seq = u64::MAX - (MAX_SAKUGA_PARTICLES as u64 - 2);
        for i in 0..MAX_SAKUGA_PARTICLES {
            let idx = pool.spawn(SakugaSpawn {
                priority: 100,
                position: Vec3::new(i as f32, 0.0, 0.0),
                ..Default::default()
            });
            assert_eq!(idx, Some(i));
        }
        assert_eq!(pool.slots[MAX_SAKUGA_PARTICLES - 2].spawn_seq, u64::MAX);
        assert_eq!(pool.slots[MAX_SAKUGA_PARTICLES - 1].spawn_seq, 0);
        assert_eq!(pool.next_spawn_seq, 1);

        // Eviction must walk slots 0..=510 (including u64::MAX at slot 510) before
        // touching the newer post-rollover sequence 0 at slot 511.
        for expected_victim in 0..MAX_SAKUGA_PARTICLES {
            let victim = pool.spawn(SakugaSpawn {
                priority: 100,
                position: Vec3::new(10_000.0 + expected_victim as f32, 0.0, 0.0),
                ..Default::default()
            });
            assert_eq!(
                victim,
                Some(expected_victim),
                "rollover eviction order violated at step {expected_victim}"
            );
        }

        // Direct rollover case where lower slot index holds newer seq=0 and higher
        // slot index holds older seq=u64::MAX: older u64::MAX must be evicted first.
        for slot in &mut pool.slots {
            slot.priority = 200;
        }
        pool.slots[0].priority = 50;
        pool.slots[0].spawn_seq = 0;
        pool.slots[1].priority = 50;
        pool.slots[1].spawn_seq = u64::MAX;
        pool.next_spawn_seq = 1;

        let first = pool.spawn(SakugaSpawn {
            priority: 200,
            ..Default::default()
        });
        assert_eq!(
            first,
            Some(1),
            "older u64::MAX slot must evict before newer seq 0"
        );

        // Equal priority and equal wrapping age must still tie-break to lowest slot index.
        pool.slots[4].priority = 25;
        pool.slots[4].spawn_seq = 10;
        pool.slots[9].priority = 25;
        pool.slots[9].spawn_seq = 10;
        let tie_victim = pool.spawn(SakugaSpawn {
            priority: 200,
            ..Default::default()
        });
        assert_eq!(tie_victim, Some(4));
    }
}
