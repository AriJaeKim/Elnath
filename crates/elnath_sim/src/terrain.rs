use crate::{
    PositionMm, Region, TICKS_PER_SECOND,
    obstacle::{Footprint, Obstacles},
};
use bevy_rapier3d::rapier::{
    control::{CharacterLength, KinematicCharacterController},
    parry::{query::ShapeCastOptions, utils::Array2},
    prelude::*,
};
use serde::{Deserialize, Serialize};

const DT: f32 = 1.0 / TICKS_PER_SECOND as f32;
const RADIUS_M: f32 = 0.3;
const SKIN_M: f32 = 0.01;
/// Vertical speed is stored in quarter millimetres per tick, so gravity is
/// an exact integer at 60 Hz and falls match the earlier 30 Hz tick in seconds.
const QMM_PER_MM: i32 = 4;
/// 2.75 mm per tick squared, or 9.9 m/s².
const GRAVITY_QMM_PER_TICK_SQ: i32 = 11;
/// 300 mm per tick, or 18 m/s.
const TERMINAL_QMM_PER_TICK: i32 = 1_200;
/// Downward input adds this much speed per millimetre requested. Half a
/// millimetre per tick squared keeps a dive as strong per second as at 30 Hz.
const DIVE_QMM_PER_MM: i32 = 2;
/// A checkpointed body that claims support must rest this close to the surface
/// below it. The controller snaps to ground within 120 mm.
const SUPPORT_TOLERANCE_MM: i32 = 150;
/// Building colliders reach this far below their base, so no gap opens on a slope.
const FOUNDATION_MM: u32 = 1_000;
/// Terrain samples and building dimensions stay within a kilometre.
const MAX_EXTENT_MM: u32 = 1_000_000;

/// `limit_mm` is the caller's movement allowance for one of its own ticks.
pub(crate) fn validate_move(delta: [i16; 3], limit_mm: u32) -> Result<(), &'static str> {
    let [x, y, z] = delta.map(i64::from);
    if x * x + y * y + z * z > i64::from(limit_mm).pow(2) {
        Err("Movement exceeds one tick")
    } else {
        Ok(())
    }
}

/// Capsule centres are quantized after every sweep. No physics cache enters a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub position: PositionMm,
    vertical_qmm: i32,
    grounded: bool,
}

/// Static collision queries for presentation of one local body. No world clock,
/// other actors, tasks or journal.
pub struct MovementTerrain(Terrain);

impl MovementTerrain {
    pub fn new(region: &Region) -> Result<Self, &'static str> {
        Terrain::new(region).map(Self)
    }

    pub fn predict(&self, mut body: Body, delta: [i16; 3]) -> Body {
        let movement = if validate_move(delta, crate::MM_PER_TICK).is_ok() {
            delta
        } else {
            [0; 3]
        };
        self.0.walk(&mut body, movement);
        body
    }
}

pub(crate) struct Terrain {
    world: PhysicsWorld,
    controller: KinematicCharacterController,
    capsule: SharedShape,
    pub width_mm: i32,
    pub obstacles: Obstacles,
    top_m: f32,
    bottom_m: f32,
}

impl Terrain {
    pub fn valid(&self, body: Body) -> bool {
        let [x, y, z] = body.position.0;
        let inside = 300..=self.width_mm - 300;
        inside.contains(&x)
            && inside.contains(&z)
            && (self.bottom_m..=self.top_m).contains(&(y as f32 / 1000.0))
            && body.vertical_qmm.unsigned_abs() <= TERMINAL_QMM_PER_TICK as u32
            && !self.obstacles.embeds(body.position)
            && (!body.grounded || body.vertical_qmm == 0)
            && self.valid_height(body)
    }

    /// Whether `at` lies on the terrain in X and Z. Check this before doing
    /// offset arithmetic on a position that came from a bundle.
    pub fn contains(&self, at: PositionMm) -> bool {
        let [x, _, z] = at.0;
        let inside = 0..=self.width_mm;
        inside.contains(&x) && inside.contains(&z)
    }

    /// Only airborne bodies may be above the support band. Neither kind
    /// may be below it. Call with X and Z already inside the walls.
    fn valid_height(&self, body: Body) -> bool {
        // The sweep needs the same clearance from the walls as a spawn.
        let margin = (1000.0 * (RADIUS_M + 2.0 * SKIN_M)).ceil() as i32;
        let [x, y, z] = body.position.0;
        let [x, z] = [x, z].map(|v| v.clamp(margin, self.width_mm - margin));
        self.surface_mm(PositionMm([x, y, z]))
            .is_some_and(|surface| {
                let height = i64::from(y) - i64::from(surface);
                let tolerance = i64::from(SUPPORT_TOLERANCE_MM);
                height >= -tolerance && (!body.grounded || height <= tolerance)
            })
    }

    /// Height of a resting capsule centre on the highest surface at `at`.
    /// A roof counts only under the capsule, so a wall beside it never does.
    fn surface_mm(&self, at: PositionMm) -> Option<i32> {
        let [x, _, z] = at.metres();
        let under = |_: ColliderHandle, collider: &Collider| match collider.user_data {
            0 => true,
            building => self
                .obstacles
                .overhangs(building as usize - 1, [at.0[0], at.0[2]]),
        };
        let (_, hit) = self.world.cast_shape(
            &Pose::from_translation(Vector::new(x, self.top_m, z)),
            -Vector::Y,
            &*self.capsule,
            ShapeCastOptions {
                max_time_of_impact: self.top_m - self.bottom_m,
                target_distance: SKIN_M,
                ..Default::default()
            },
            QueryFilter::default().predicate(&under),
        )?;
        Some(((self.top_m - hit.time_of_impact) * 1000.0).ceil() as i32)
    }

    pub fn new(region: &Region) -> Result<Self, &'static str> {
        let side = usize::from(region.side);
        let width = u64::from(region.side - 1) * u64::from(region.spacing_mm);
        if !(2_000..=1_000_000).contains(&width)
            || region
                .heights_mm
                .iter()
                .any(|h| h.unsigned_abs() > MAX_EXTENT_MM)
        {
            return Err("Unsupported terrain dimensions");
        }
        let mut footprints = Vec::new();
        for building in &region.settlement.buildings {
            let [x, y, z] = building.base.0;
            if [x, z].iter().any(|v| !(0..=width as i32).contains(v))
                || y.unsigned_abs() > MAX_EXTENT_MM
            {
                return Err("Lot outside terrain");
            }
            let [w, h, d] = building.size_mm;
            if [w, h, d].iter().any(|v| !(1..=MAX_EXTENT_MM).contains(v)) {
                return Err("Unsupported building dimensions");
            }
            footprints.push(Footprint {
                centre: [x, z],
                half: [(w / 2) as i32, (d / 2) as i32],
                roof_mm: y + h as i32,
                kind: building.kind,
            });
        }
        let width_mm = width as i32;
        let half = width_mm as f32 / 2000.0;
        let peak_m = *region.heights_mm.iter().max().unwrap() as f32 / 1000.0;
        // Surface sweeps start above every roof.
        let roofs = footprints.iter().map(|f| f.roof_mm as f32 / 1000.0 + 2.0);
        let top_m = roofs.fold(peak_m + 10.0, f32::max);
        let bottom_m = *region.heights_mm.iter().min().unwrap() as f32 / 1000.0 - 1.0;
        let mut world = PhysicsWorld::default();
        world.integration_parameters.dt = DT;
        // Rapier rows run along Z. Region samples have X varying fastest.
        let heights = Array2::from_fn(side, side, |z, x| {
            region.heights_mm[z * side + x] as f32 / 1000.0
        });
        world.insert_collider(
            ColliderBuilder::heightfield(heights, Vector::new(2.0 * half, 1.0, 2.0 * half))
                .translation(Vector::new(half, 0.0, half)),
            None,
        );
        let mid = (top_m + bottom_m) / 2.0;
        let height = (top_m - bottom_m) / 2.0;
        for edge in [-1.0, half * 2.0 + 1.0] {
            world.insert_collider(
                ColliderBuilder::cuboid(1.0, height, half)
                    .translation(Vector::new(edge, mid, half)),
                None,
            );
            world.insert_collider(
                ColliderBuilder::cuboid(half, height, 1.0)
                    .translation(Vector::new(half, mid, edge)),
                None,
            );
        }
        // One solid box per building, tagged with its place in the bundle.
        for (index, (building, footprint)) in region
            .settlement
            .buildings
            .iter()
            .zip(&footprints)
            .enumerate()
        {
            let [hx, hz] = footprint.half.map(|mm| mm as f32 / 1000.0);
            let half_y = (building.size_mm[1] + FOUNDATION_MM) as f32 / 2000.0;
            let [x, _, z] = building.base.metres();
            world.insert_collider(
                ColliderBuilder::cuboid(hx, half_y, hz)
                    .translation(Vector::new(
                        x,
                        footprint.roof_mm as f32 / 1000.0 - half_y,
                        z,
                    ))
                    .user_data(index as u128 + 1),
                None,
            );
        }
        // Build the static broad phase once. Every walker queries the same scene.
        world.step();
        Ok(Self {
            world,
            width_mm,
            obstacles: Obstacles(footprints),
            top_m,
            bottom_m,
            capsule: SharedShape::capsule_y(0.55, RADIUS_M),
            controller: KinematicCharacterController {
                offset: CharacterLength::Absolute(SKIN_M),
                snap_to_ground: Some(CharacterLength::Absolute(0.12)),
                ..Default::default()
            },
        })
    }

    pub fn spawn(&self, at: PositionMm) -> Result<Body, &'static str> {
        let [x, _, z] = at.metres();
        let margin = RADIUS_M + 2.0 * SKIN_M;
        let inside = margin..=(self.width_mm as f32 / 1000.0 - margin);
        if !inside.contains(&x) || !inside.contains(&z) {
            return Err("Spawn outside terrain");
        }
        let y = self.surface_mm(at).ok_or("No walkable surface at spawn")?;
        Ok(Body {
            position: PositionMm([at.0[0], y, at.0[2]]),
            vertical_qmm: 0,
            grounded: true,
        })
    }

    pub fn walk(&self, body: &mut Body, [dx, dy, dz]: [i16; 3]) {
        if body.grounded && [dx, dy, dz] == [0; 3] {
            return;
        }
        // Positive Y initiates a jump only from support. Airborne input cannot fly.
        let vertical_qmm = if body.grounded && dy > 0 {
            QMM_PER_MM * i32::from(dy)
        } else {
            (body.vertical_qmm - GRAVITY_QMM_PER_TICK_SQ + DIVE_QMM_PER_MM * i32::from(dy.min(0)))
                .max(-TERMINAL_QMM_PER_TICK)
        };
        let vertical = vertical_qmm as f32 / QMM_PER_MM as f32;
        let start = Vector::from_array(body.position.metres());
        let motion = self.controller.move_shape(
            DT,
            &self.world.query_pipeline(),
            &*self.capsule,
            &Pose::from_translation(start),
            Vector::new(dx as f32, vertical, dz as f32) / 1000.0,
            |_| {},
        );
        // Rapier predicts support up to 5 cm away. Don't put a falling body
        // to sleep while its downward motion is still completely unobstructed.
        let supported = (motion.translation.y * 1000.0 - vertical).abs() > 0.5;
        body.grounded = motion.grounded && vertical_qmm <= 0 && supported;
        body.vertical_qmm = if body.grounded { 0 } else { vertical_qmm };
        let end = start + motion.translation;
        // Round height up. A centre rounded down sits inside the controller's
        // skin, and the next sweep from there returns no motion at all.
        let [x, y, z] = end.to_array().map(|m| m * 1000.0);
        body.position = PositionMm([x.round() as i32, y.ceil() as i32, z.round() as i32]);
    }
}
