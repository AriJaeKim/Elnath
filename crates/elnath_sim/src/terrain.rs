use crate::{
    PositionMm, Region, TICKS_PER_SECOND,
    glide::{self, Glide},
    hitbox::{CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM},
    obstacle::{Footprint, Obstacles},
};
use bevy_rapier3d::rapier::{
    control::{CharacterLength, KinematicCharacterController},
    parry::{bounding_volume::BoundingVolume, query::ShapeCastOptions, utils::Array2},
    prelude::*,
};
use serde::{
    Deserialize, Deserializer, Serialize, Serializer, de::Error as _, ser::SerializeStruct,
};

const DT: f32 = 1.0 / TICKS_PER_SECOND as f32;
/// The movement capsule is the hitbox capsule.
const RADIUS_M: f32 = CAPSULE_RADIUS_MM as f32 / 1000.0;
const HALF_SEGMENT_M: f32 = CAPSULE_HALF_SEGMENT_MM as f32 / 1000.0;
const SKIN_M: f32 = 0.01;
/// A sweep that falls this far short of its request on one axis was blocked
/// on that axis. A tenth of a millimetre, well below the quantum.
const BLOCKED_M: f32 = 0.000_1;
/// Quantized centres keep at least this much clearance beyond the skin.
const QUANTUM_MARGIN_MM: f32 = 0.5;
/// A body whose capsule, this much thinner, overlaps a wall is inside it.
const CORE_INSET_M: f32 = 0.02;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Body {
    pub position: PositionMm,
    vertical_qmm: i32,
    grounded: bool,
    /// Ticks in which a body that walked off its support may still jump.
    coyote_ticks: u8,
}

/// Ticks after walking off an edge in which a jump still counts: a tenth of a
/// second.
pub const COYOTE_TICKS: u8 = 6;

/// JSON keeps the fields it always had and adds `coyote_ticks` only while it
/// runs. Positional codecs carry one footing byte in place of the old boolean:
/// 0 airborne, 1 grounded, and 1 more than the coyote ticks while they run.
impl Serialize for Body {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let named = s.is_human_readable();
        let coyote = named && self.coyote_ticks > 0;
        let mut out = s.serialize_struct("Body", 3 + usize::from(coyote))?;
        out.serialize_field("position", &self.position)?;
        out.serialize_field("vertical_qmm", &self.vertical_qmm)?;
        if named {
            out.serialize_field("grounded", &self.grounded)?;
        } else {
            let footing = match self.coyote_ticks {
                0 => u8::from(self.grounded),
                ticks => ticks + 1,
            };
            out.serialize_field("grounded", &footing)?;
        }
        if coyote {
            out.serialize_field("coyote_ticks", &self.coyote_ticks)?;
        }
        out.end()
    }
}

impl<'de> Deserialize<'de> for Body {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename = "Body")]
        struct Named {
            position: PositionMm,
            vertical_qmm: i32,
            grounded: bool,
            #[serde(default)]
            coyote_ticks: u8,
        }
        #[derive(Deserialize)]
        #[serde(rename = "Body")]
        struct Positional {
            position: PositionMm,
            vertical_qmm: i32,
            grounded: u8,
        }
        let body = if d.is_human_readable() {
            let named = Named::deserialize(d)?;
            Self {
                position: named.position,
                vertical_qmm: named.vertical_qmm,
                grounded: named.grounded,
                coyote_ticks: named.coyote_ticks,
            }
        } else {
            let positional = Positional::deserialize(d)?;
            Self {
                position: positional.position,
                vertical_qmm: positional.vertical_qmm,
                grounded: positional.grounded == 1,
                coyote_ticks: positional.grounded.saturating_sub(1),
            }
        };
        if body.footing_valid() {
            Ok(body)
        } else {
            Err(D::Error::custom("body footing out of range"))
        }
    }
}

impl Body {
    /// Coyote ticks run only for a body that left its support without jumping.
    fn footing_valid(&self) -> bool {
        self.coyote_ticks == 0
            || (self.coyote_ticks <= COYOTE_TICKS && !self.grounded && self.vertical_qmm <= 0)
    }

    pub(crate) fn grounded(&self) -> bool {
        self.grounded
    }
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
    ground: ColliderHandle,
    controller: KinematicCharacterController,
    capsule: SharedShape,
    /// The capsule less `CORE_INSET_M`. A sweep may never end with it inside a wall.
    core: SharedShape,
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
            && body.footing_valid()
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
        // Source dimensions and samples are integers. Bound them before
        // subtracting, indexing or converting to finite Rapier coordinates.
        if side < 2
            || region.spacing_mm == 0
            || side.checked_mul(side) != Some(region.heights_mm.len())
        {
            return Err("Unsupported terrain dimensions");
        }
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
        let ground = world.insert_collider(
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
            ground,
            width_mm,
            obstacles: Obstacles(footprints),
            top_m,
            bottom_m,
            capsule: SharedShape::capsule_y(HALF_SEGMENT_M, RADIUS_M),
            core: SharedShape::capsule_y(HALF_SEGMENT_M, RADIUS_M - CORE_INSET_M),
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
            coyote_ticks: 0,
        })
    }

    /// Whether the straight segment between two points crosses no terrain,
    /// region wall or building. Points inside a solid are never in sight.
    /// Read-only: the static scene is the one every walker sweeps against.
    pub fn sight_line_clear(&self, from: PositionMm, to: PositionMm) -> bool {
        let [from, to] = [from, to].map(|at| Vector::from_array(at.metres()));
        !self.ray_blocked(from, to, QueryFilter::default())
    }

    /// Whether the segment between two points touches a solid that `filter` keeps.
    /// Both ends are tested as points, so the answer is the same either way round.
    fn ray_blocked(&self, from: Vector, to: Vector, filter: QueryFilter) -> bool {
        let span = to - from;
        let length = span.length();
        if !length.is_finite() {
            return true;
        }
        let inside = |at| self.world.intersect_point(at, filter).next().is_some();
        if inside(from) || inside(to) {
            return true;
        }
        if length <= f32::EPSILON {
            return false;
        }
        let ray = Ray::new(from, span / length);
        self.world.cast_ray(&ray, length, true, filter).is_some()
    }

    /// The controller's move from `start`, over the colliders it can reach.
    fn glide(&self, start: Vector, wanted: Vector) -> Option<Glide<'_>> {
        let queries = self.world.query_pipeline();
        let near = (self.capsule)
            .compute_aabb(&Pose::from_translation(start))
            .loosened(glide::reach(wanted));
        let open = (queries.intersect_aabb_conservative(near))
            .all(|(collider, _)| collider == self.ground);
        Some(Glide {
            controller: &self.controller,
            queries,
            capsule: self.capsule.as_capsule()?,
            ground: self.world.colliders.get(self.ground)?,
            open,
        })
    }

    /// Whether a sweep crossed no wall and does not end inside one.
    fn clear_of_walls(&self, start: Vector, translation: Vector) -> bool {
        let walls =
            |_: ColliderHandle, collider: &Collider| collider.shape().as_heightfield().is_none();
        let filter = QueryFilter::default().predicate(&walls);
        let end = start + translation;
        !self.ray_blocked(start, end, filter)
            && (self.world)
                .intersect_shape(Pose::from_translation(end), &*self.core, filter)
                .next()
                .is_none()
    }

    /// One controller sweep from `start`. A degenerate sweep must never turn
    /// into a teleport, since casting a NaN to an integer gives zero, so a
    /// non-finite result counts as fully blocked. Neither may it carry the
    /// capsule centre across a building or region wall: with the capsule
    /// exactly on the plane of a wall's end face, the shape cast can miss the
    /// face it already touches. A ray along the centre's path has no such
    /// case, so a sweep whose path crosses a wall is refused. `None` is a
    /// refusal: it moves nothing and says nothing about support. Otherwise
    /// returns the translation and whether it ends grounded.
    fn sweep(&self, start: Vector, wanted: Vector) -> Option<(Vector, bool)> {
        let glide = self.glide(start, wanted)?;
        let (translation, grounded) = glide.move_shape(DT, start, wanted);
        if !translation.is_finite() {
            return None;
        }
        let far_from_walls = glide.open && translation.length() <= glide::reach(wanted);
        debug_assert!(!far_from_walls || self.clear_of_walls(start, translation));
        (far_from_walls || self.clear_of_walls(start, translation))
            .then_some((translation, grounded))
    }

    /// A body's own movement for one tick. Call it once per tick: this is
    /// what counts [`Body::coyote_ticks`] down.
    pub fn walk(&self, body: &mut Body, delta: [i16; 3]) {
        self.step(body, delta, 1);
    }

    /// One piece of a pushback, on top of the tick's [`Self::walk`]. However
    /// many pieces a tick has, they use up no coyote ticks. Being pushed off
    /// an edge starts the count like walking off it.
    pub(crate) fn push(&self, body: &mut Body, [dx, dz]: [i16; 2]) {
        self.step(body, [dx, 0, dz], 0);
    }

    /// `ticks` is how many coyote ticks an airborne body uses up.
    fn step(&self, body: &mut Body, [dx, dy, dz]: [i16; 3], ticks: u8) {
        if body.grounded && [dx, dy, dz] == [0; 3] {
            return;
        }
        // Positive Y initiates a jump only from support, or just after walking
        // off it. Other airborne input cannot fly.
        let had_support = body.grounded;
        let jumps = dy > 0 && (had_support || body.coyote_ticks > 0);
        let vertical_qmm = if jumps {
            QMM_PER_MM * i32::from(dy)
        } else {
            (body.vertical_qmm - GRAVITY_QMM_PER_TICK_SQ + DIVE_QMM_PER_MM * i32::from(dy.min(0)))
                .max(-TERMINAL_QMM_PER_TICK)
        };
        let vertical = vertical_qmm as f32 / QMM_PER_MM as f32;
        let start = Vector::from_array(body.position.metres());
        let wanted = Vector::new(dx as f32, vertical, dz as f32) / 1000.0;
        let swept = self.sweep(start, wanted);
        // A refused body keeps the support it already had, so a falling one
        // is never put to sleep in mid-air.
        let (mut translation, mut grounded) = swept.unwrap_or((Vector::ZERO, body.grounded));
        // Rapier 0.36.1 can drop the rest of a grounded slide: after a wall
        // hit, the flat ground's tangent decomposition leaves a float-sized
        // downward residue that `handle_slopes` reads as slipping, and the
        // remaining horizontal motion is discarded. Sweep what is left once
        // more, horizontally, from where the first sweep stopped. The total
        // never exceeds the requested horizontal length.
        let flat = |v: Vector| Vector::new(v.x, 0.0, v.z);
        let left = flat(wanted - translation);
        if body.grounded
            && grounded
            && left.length() > BLOCKED_M
            && let Some((more, still)) = self.sweep(start + translation, left)
            && flat(translation + more).length() <= flat(wanted).length() + BLOCKED_M
        {
            translation += more;
            grounded = still;
        }
        // Rapier predicts support up to 5 cm away. Don't put a falling body
        // to sleep while its downward motion is still completely unobstructed.
        let supported = (translation.y * 1000.0 - vertical).abs() > 0.5;
        body.grounded = grounded && vertical_qmm <= 0 && supported;
        body.vertical_qmm = if body.grounded { 0 } else { vertical_qmm };
        body.coyote_ticks = if body.grounded || jumps {
            0
        } else if had_support {
            COYOTE_TICKS
        } else {
            body.coyote_ticks.saturating_sub(ticks)
        };
        let end = start + translation;
        // Quantize out of the controller's skin. A centre rounded into it
        // makes the next sweep report contact at distance zero, and the
        // controller spends its iterations there without moving. Height
        // rounds up, and X and Z round away from whatever cut the requested
        // motion short, each with half a millimetre to spare so a body left
        // exactly on the skin never rounds back onto it.
        let blocked = wanted - translation;
        let away = |m: f32, blocked: f32| match blocked {
            b if b > BLOCKED_M => (m * 1000.0 - QUANTUM_MARGIN_MM).floor(),
            b if b < -BLOCKED_M => (m * 1000.0 + QUANTUM_MARGIN_MM).ceil(),
            _ => (m * 1000.0).round(),
        };
        body.position = PositionMm([
            away(end.x, blocked.x) as i32,
            // Rounding up a refused sweep would lift the body every tick.
            swept.map_or(body.position.0[1], |_| {
                (end.y * 1000.0 + QUANTUM_MARGIN_MM).ceil() as i32
            }),
            away(end.z, blocked.z) as i32,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glide::same;
    use crate::{
        Background, Building, BuildingKind, LotId, Memory, Motivation, Npc, NpcId, Personality,
        RegionId, Settlement,
    };
    use elnath_core::Resident as Profile;

    /// A body centre closer than this to a wall, below the roof, is inside it.
    const EMBEDDED_MM: i64 = 290;
    /// Thin wall, 200 mm thick: X 7_900 to 8_100, Z 13_000 to 19_000.
    const THIN: ([i32; 2], [u32; 2]) = ([8_000, 16_000], [200, 6_000]);
    /// Two touching boxes with a concave corner at X 22_000, Z 12_000 that
    /// opens toward +X and +Z.
    const BLOCK: ([i32; 2], [u32; 2]) = ([20_000, 12_000], [4_000, 4_000]);
    const STEP: ([i32; 2], [u32; 2]) = ([23_000, 11_000], [2_000, 2_000]);
    const CORNER: [i32; 2] = [22_000, 12_000];

    /// 32 m square. `ridge_mm` raises the middle column of samples at X 16 m.
    fn region(ridge_mm: i32, lots: &[([i32; 2], [u32; 2])]) -> Region {
        let id = RegionId {
            seed: 1,
            x: 0,
            z: 0,
        };
        let buildings = lots.iter().enumerate().map(|(slot, &([x, z], [w, d]))| {
            let lot = LotId {
                region: id,
                slot: slot as u8,
            };
            Building {
                id: lot,
                base: PositionMm([x, 0, z]),
                kind: BuildingKind::Cottage,
                size_mm: [w, 3_000, d],
                layers: Vec::new(),
                resident: Profile {
                    npc: Npc {
                        id: NpcId::Resident(lot),
                        personality: Personality::Patient,
                        background: Background::HillFarmer,
                        motivation: Motivation::FeedNeighbours,
                        memories: vec![Memory::Settled(lot)],
                    },
                    name: format!("Lot {slot}"),
                    secondary_trait: Personality::Curious,
                    history: String::new(),
                    daily_drive: String::new(),
                    home: lot,
                    workplace: lot,
                },
            }
        });
        Region {
            schema: 2,
            generator: 2,
            id,
            side: 5,
            spacing_mm: 8_000,
            water_mm: vec![None; 25],
            heights_mm: (0..25)
                .map(|i| if i % 5 == 2 { ridge_mm } else { 0 })
                .collect(),
            biome_weights: vec![[255, 0, 0, 0]; 25],
            scatter: Vec::new(),
            settlement: Settlement {
                centre: PositionMm([4_000, 0, 4_000]),
                plaza: None,
                roads: Vec::new(),
                buildings: buildings.collect(),
            },
        }
    }

    fn walls(terrain: &Terrain, body: Body) -> i64 {
        let [x, _, z] = body.position.0;
        let gaps = terrain.obstacles.0.iter().map(|f| f.distance([x, z]));
        gaps.min().unwrap_or(i64::MAX)
    }

    /// One sweep, checked like a restored body: inside the region, outside
    /// every wall, resting on or above the ground.
    fn sweep(terrain: &Terrain, body: &mut Body, delta: [i16; 3], context: &str) {
        terrain.walk(body, delta);
        assert!(terrain.valid(*body), "{context}: invalid {body:?}");
        assert!(walls(terrain, *body) >= EMBEDDED_MM, "{context}: {body:?}");
    }

    fn scaled([x, z]: [i32; 2], speed: i32) -> [i16; 3] {
        // Normalize in micrometres so the step length is within a millimetre of `speed`.
        let length = ((i64::from(x).pow(2) + i64::from(z).pow(2)) * 1_000_000).isqrt();
        let along = |v: i32| (i64::from(v) * i64::from(speed) * 1_000 / length.max(1)) as i16;
        [along(x), 0, along(z)]
    }

    #[test]
    fn invalid_grids_are_rejected_before_rapier() {
        for side in [0, 1, u16::MAX] {
            let mut grid = region(0, &[]);
            grid.side = side;
            assert!(Terrain::new(&grid).is_err());
        }
        for spacing in [0, 1, u32::MAX] {
            let mut grid = region(0, &[]);
            grid.spacing_mm = spacing;
            assert!(Terrain::new(&grid).is_err());
        }
        let mut grid = region(0, &[]);
        grid.heights_mm.push(0);
        assert!(Terrain::new(&grid).is_err());
        grid.heights_mm.clear();
        assert!(Terrain::new(&grid).is_err());
        assert!(Terrain::new(&region(i32::MIN, &[])).is_err());
    }

    #[test]
    fn sweeps_never_tunnel_through_a_thin_wall_far_above_the_speed_cap() {
        let terrain = Terrain::new(&region(0, &[THIN])).unwrap();
        let face = THIN.0[0] - THIN.1[0] as i32 / 2;
        // Up to 40 times the 75 mm accepted per tick, square on and oblique.
        for speed in [75, 300, 1_200, 3_000] {
            for direction in [[1, 0], [2, 1], [3, -1], [1, 1]] {
                let mut body = terrain.spawn(PositionMm([5_000, 0, 16_000])).unwrap();
                for tick in 0..240 {
                    let context = format!("speed {speed} {direction:?} tick {tick}");
                    sweep(&terrain, &mut body, scaled(direction, speed), &context);
                    let [x, _, z] = body.position.0;
                    // Still on the near side while the wall spans this Z.
                    if (13_000..=19_000).contains(&z) {
                        assert!(x <= face - EMBEDDED_MM as i32, "{context}: {body:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn oblique_charges_into_a_concave_corner_never_wedge_or_embed() {
        let terrain = Terrain::new(&region(0, &[BLOCK, STEP])).unwrap();
        let start = PositionMm([25_500, 0, 15_500]);
        for speed in [53, 75, 300, 1_200] {
            for direction in [[-1, -1], [-2, -1], [-1, -2], [-4, -1], [-1, -4], [-5, -3]] {
                let mut body = terrain.spawn(start).unwrap();
                for tick in 0..180 {
                    // Hop every 40 ticks: landing on a corner must not trap the body.
                    let mut delta = scaled(direction, speed);
                    if tick % 40 == 39 {
                        delta[1] = 75;
                    }
                    let context = format!("speed {speed} {direction:?} tick {tick}");
                    sweep(&terrain, &mut body, delta, &context);
                }
                if direction == [-1, -1] {
                    let [x, _, z] = body.position.0;
                    let reach = |v: i32, corner: i32| (corner + 290..=corner + 340).contains(&v);
                    assert!(
                        reach(x, CORNER[0]) && reach(z, CORNER[1]),
                        "speed {speed}: {body:?}"
                    );
                }
                // Walking straight back out covers nearly the full distance.
                let pressed = body.position.0;
                let back = scaled([-direction[0], -direction[1]], 75);
                for tick in 0..60 {
                    let context = format!("retreat {speed} {direction:?} tick {tick}");
                    sweep(&terrain, &mut body, back, &context);
                }
                let [x, _, z] = body.position.0;
                let moved =
                    (i64::from(x - pressed[0]).pow(2) + i64::from(z - pressed[2]).pow(2)).isqrt();
                assert!(
                    moved >= 60 * 70,
                    "wedged after {speed} {direction:?}: {moved}"
                );
            }
        }
    }

    #[test]
    fn oblique_walks_slide_along_walls_with_their_tangential_speed() {
        let terrain = Terrain::new(&region(0, &[BLOCK])).unwrap();
        let face = BLOCK.0[0] + BLOCK.1[0] as i32 / 2;
        // Into the +X face, 30°, 45° and 60° off the wall normal.
        for (normal, tangent) in [(65_i16, 37_i16), (53, 53), (37, 65)] {
            let mut body = terrain.spawn(PositionMm([face + 400, 0, 10_500])).unwrap();
            for _ in 0..10 {
                terrain.walk(&mut body, [-normal, 0, tangent]);
            }
            let before = body.position.0;
            for tick in 0..30 {
                let context = format!("slide {normal}/{tangent} tick {tick}");
                let z0 = body.position.0[2];
                sweep(&terrain, &mut body, [-normal, 0, tangent], &context);
                // No tick stalls against the wall.
                let step = body.position.0[2] - z0;
                assert!(step >= i32::from(tangent) - 1, "{context}: {step} mm");
            }
            let [x, _, z] = body.position.0;
            assert!((face + 290..=face + 340).contains(&x), "{body:?}");
            let progress = i64::from(z - before[2]);
            let wanted = 30 * i64::from(tangent);
            assert!(
                progress * 100 >= wanted * 99,
                "{normal}/{tangent}: {progress} of {wanted}"
            );
        }
    }

    /// Walk off the 3 m roof of `BLOCK` in +X until the support is gone.
    fn off_the_roof(terrain: &Terrain) -> Body {
        let mut body = Body {
            position: PositionMm([21_500, 3_000 + 850 + 20, 12_000]),
            vertical_qmm: 0,
            grounded: false,
            coyote_ticks: 0,
        };
        while !body.grounded {
            terrain.walk(&mut body, [0; 3]);
            // Falling from a spawn is not walking off an edge.
            assert_eq!(body.coyote_ticks, 0);
        }
        for _ in 0..60 {
            terrain.walk(&mut body, [40, 0, 0]);
            if !body.grounded {
                return body;
            }
            assert_eq!(body.coyote_ticks, 0);
        }
        panic!("never left the roof: {body:?}");
    }

    #[test]
    fn a_jump_counts_for_six_ticks_after_walking_off_an_edge() {
        let terrain = Terrain::new(&region(0, &[BLOCK])).unwrap();
        let edge = off_the_roof(&terrain);
        assert_eq!(edge.coyote_ticks, COYOTE_TICKS);
        for late in 0..=COYOTE_TICKS {
            let mut body = edge;
            for passed in 0..late {
                assert_eq!(body.coyote_ticks, COYOTE_TICKS - passed);
                assert!(terrain.valid(body), "{body:?}");
                terrain.walk(&mut body, [0; 3]);
            }
            let falling = body.vertical_qmm;
            terrain.walk(&mut body, [0, 60, 0]);
            let jumped = late < COYOTE_TICKS;
            assert_eq!(body.vertical_qmm > 0, jumped, "{late} ticks late");
            assert!(jumped || body.vertical_qmm < falling);
            // Either way the chance is used up, so there is no second jump.
            assert_eq!(body.coyote_ticks, 0);
            let rising = body.vertical_qmm;
            terrain.walk(&mut body, [0, 60, 0]);
            assert!(body.vertical_qmm < rising);
        }
    }

    #[test]
    fn pushes_use_no_coyote_ticks_and_start_the_count_at_an_edge() {
        let terrain = Terrain::new(&region(0, &[BLOCK])).unwrap();
        let mut body = off_the_roof(&terrain);
        for _ in 0..4 {
            terrain.push(&mut body, [0, 500]);
            assert!(!body.grounded);
            assert_eq!(body.coyote_ticks, COYOTE_TICKS);
            assert!(terrain.valid(body), "{body:?}");
        }
        terrain.walk(&mut body, [0; 3]);
        assert_eq!(body.coyote_ticks, COYOTE_TICKS - 1);
        // A push never brings back a chance that has run out.
        body.coyote_ticks = 0;
        terrain.push(&mut body, [0, -500]);
        assert_eq!(body.coyote_ticks, 0);
        while !body.grounded {
            terrain.push(&mut body, [0; 2]);
        }
        assert_eq!((body.coyote_ticks, body.vertical_qmm), (0, 0));
    }

    #[test]
    fn a_jump_and_a_landing_leave_no_coyote_ticks() {
        let terrain = Terrain::new(&region(0, &[BLOCK])).unwrap();
        let mut body = terrain.spawn(PositionMm([4_000, 0, 4_000])).unwrap();
        terrain.walk(&mut body, [0, 60, 0]);
        assert!(!body.grounded && body.vertical_qmm > 0);
        while !body.grounded {
            assert_eq!(body.coyote_ticks, 0);
            terrain.walk(&mut body, [0; 3]);
        }
        assert_eq!((body.coyote_ticks, body.vertical_qmm), (0, 0));
    }

    #[test]
    fn footing_round_trips_and_impossible_footing_is_refused() {
        let at = PositionMm([4_000, 850, 4_000]);
        let body = |vertical_qmm, grounded, coyote_ticks| Body {
            position: at,
            vertical_qmm,
            grounded,
            coyote_ticks,
        };
        for good in [
            body(0, true, 0),
            body(-9, false, 0),
            body(-9, false, 1),
            body(-9, false, COYOTE_TICKS),
        ] {
            let json = serde_json::to_string(&good).unwrap();
            assert_eq!(json.contains("coyote"), good.coyote_ticks > 0);
            assert_eq!(serde_json::from_str::<Body>(&json).unwrap(), good);
        }
        // Saves from before the field.
        let old = r#"{"position":[4000,850,4000],"vertical_qmm":-9,"grounded":false}"#;
        assert_eq!(
            serde_json::from_str::<Body>(old).unwrap(),
            body(-9, false, 0)
        );
        for bad in [
            body(-9, false, COYOTE_TICKS + 1),
            body(0, true, 1),
            body(9, false, 1),
        ] {
            let json = serde_json::to_string(&bad).unwrap();
            assert!(serde_json::from_str::<Body>(&json).is_err(), "{json}");
        }
    }

    #[test]
    fn a_refused_sweep_does_not_ground_a_falling_body() {
        let terrain = Terrain::new(&region(0, &[BLOCK])).unwrap();
        // Centre inside the block, so every sweep is refused, and close enough
        // to the floor that the controller still reports ground contact.
        let floor = terrain.spawn(PositionMm([4_000, 0, 4_000])).unwrap();
        let start = PositionMm([BLOCK.0[0], floor.position.0[1] + 20, BLOCK.0[1]]);
        let mut body = Body {
            position: start,
            vertical_qmm: -400,
            grounded: false,
            coyote_ticks: 0,
        };
        let from = Vector::from_array(start.metres());
        assert!(terrain.sweep(from, Vector::new(0.0, -0.1, 0.0)).is_none());
        for tick in 0..3 {
            terrain.walk(&mut body, [0; 3]);
            assert!(!body.grounded, "tick {tick}: {body:?}");
            assert_eq!(body.position.0[1], start.0[1], "tick {tick}");
        }
        assert_eq!(body.vertical_qmm, -400 - 3 * GRAVITY_QMM_PER_TICK_SQ);
    }

    #[test]
    fn short_sight_segments_are_symmetric_and_never_miss_a_wall_face() {
        let terrain = Terrain::new(&region(0, &[BLOCK])).unwrap();
        let at = |x, z| PositionMm([x, 850, z]);
        // BLOCK spans X 18_000 to 22_000, Z 10_000 to 14_000. All under 10 mm.
        for (a, b, clear) in [
            // Through the +X face.
            ((22_005, 12_000), (21_997, 12_000), false),
            // Clipping a corner with both ends outside.
            ((21_996, 14_002), (22_002, 13_996), false),
            // Stopping short of the face.
            ((22_010, 12_000), (22_002, 12_000), true),
        ] {
            let (a, b) = (at(a.0, a.1), at(b.0, b.1));
            assert_eq!(terrain.sight_line_clear(a, b), clear, "{a:?} {b:?}");
            assert_eq!(terrain.sight_line_clear(b, a), clear, "{b:?} {a:?}");
        }
    }

    #[test]
    fn sight_lines_stop_at_buildings_and_hill_crests() {
        let flat = Terrain::new(&region(0, &[BLOCK, THIN])).unwrap();
        let eye = |x, z| flat.spawn(PositionMm([x, 0, z])).unwrap().position;
        // Across the block, and across the thin wall.
        assert!(!flat.sight_line_clear(eye(16_000, 12_000), eye(24_000, 12_000)));
        assert!(!flat.sight_line_clear(eye(6_000, 16_000), eye(10_000, 16_000)));
        // Along the block's south face, diagonally past it, and over its roof.
        assert!(flat.sight_line_clear(eye(16_000, 14_500), eye(24_000, 14_500)));
        assert!(flat.sight_line_clear(eye(16_000, 16_000), eye(23_000, 14_600)));
        let above = |x, z| PositionMm([x, 3_400, z]);
        assert!(flat.sight_line_clear(above(16_000, 12_000), above(24_000, 12_000)));
        // Grazing the corner is blocked, missing it by a few centimetres is not.
        assert!(!flat.sight_line_clear(eye(16_000, 13_990), eye(24_000, 14_010)));
        assert!(flat.sight_line_clear(eye(16_000, 14_040), eye(24_000, 14_040)));
        // A point inside a wall sees nothing, not even itself.
        let inside = PositionMm([20_000, 850, 12_000]);
        assert!(!flat.sight_line_clear(inside, inside));
        assert!(!flat.sight_line_clear(inside, eye(24_000, 12_000)));
        assert!(flat.sight_line_clear(eye(4_000, 4_000), eye(4_000, 4_000)));
        // Symmetric, and the result never depends on the call order.
        for (a, b) in [
            ((16_000, 12_000), (24_000, 12_000)),
            ((16_000, 16_000), (23_000, 14_600)),
        ] {
            let (a, b) = (eye(a.0, a.1), eye(b.0, b.1));
            assert_eq!(flat.sight_line_clear(a, b), flat.sight_line_clear(b, a));
        }

        let hill = Terrain::new(&region(3_000, &[])).unwrap();
        let eye = |x, z| hill.spawn(PositionMm([x, 0, z])).unwrap().position;
        assert!(!hill.sight_line_clear(eye(8_000, 4_000), eye(24_000, 4_000)));
        // The same pair seen from the crest, and two walkers on one flank.
        assert!(hill.sight_line_clear(eye(16_000, 4_000), eye(24_000, 4_000)));
        assert!(hill.sight_line_clear(eye(9_000, 4_000), eye(9_000, 28_000)));
        let high = |x| PositionMm([x, 5_000, 4_000]);
        assert!(hill.sight_line_clear(high(8_000), high(24_000)));
    }

    /// Takes `walks` walks of 20 ticks on each region, a third of them beside a
    /// house and some of them jumps, and asks Rapier for every sweep too.
    fn sweeps_match_rapier(seeds: impl IntoIterator<Item = u64>, walks: usize) {
        for seed in seeds {
            let id = RegionId { seed, x: 0, z: 0 };
            let region = elnath_worldgen::generate(id).unwrap().region;
            let terrain = Terrain::new(&region).unwrap();
            let (width, houses) = (terrain.width_mm, &terrain.obstacles.0);
            let mut state = seed ^ 0x1234;
            let mut roll = |sides: i32| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 33) % sides as u64) as i32
            };
            let (mut taken, mut open, mut walled) = (0, 0, 0);
            while taken < walks {
                let at = if !houses.is_empty() && roll(3) == 0 {
                    let house = houses[roll(houses.len() as i32) as usize];
                    let [x, z] = [0, 1].map(|axis| {
                        let reach = house.half[axis] + 800;
                        house.centre[axis] + roll(2 * reach) - reach
                    });
                    PositionMm([x, 0, z])
                } else {
                    PositionMm([330 + roll(width - 660), 0, 330 + roll(width - 660)])
                };
                let Some(mut body) = (terrain.spawn(at).ok()).filter(|&body| terrain.valid(body))
                else {
                    continue;
                };
                taken += 1;
                let speed = [25, 37, 38, 75][roll(4) as usize];
                let [x, _, z] = scaled([roll(2_001) - 1_000, roll(2_001) - 1_000], speed);
                let jump = if roll(8) == 0 { 40 } else { 0 };
                for tick in 0..20 {
                    let start = Vector::from_array(body.position.metres());
                    let fall = if jump > 0 { 40.0 } else { -2.75 };
                    let wanted = Vector::new(f32::from(x), fall, f32::from(z)) / 1000.0;
                    let glide = terrain.glide(start, wanted).unwrap();
                    let (moved, grounded) = glide.rapier(DT, start, wanted);
                    let clear = moved.is_finite() && terrain.clear_of_walls(start, moved);
                    let rapier = clear.then_some((moved, grounded));
                    let swept = terrain.sweep(start, wanted);
                    let equal = match (swept, rapier) {
                        (Some(swept), Some(rapier)) => same(swept, rapier),
                        (swept, rapier) => swept.is_none() && rapier.is_none(),
                    };
                    assert!(
                        equal,
                        "seed {seed}, {start:?} {wanted:?}: {swept:?}, {rapier:?}"
                    );
                    open += usize::from(glide.open);
                    walled += usize::from(!glide.open);
                    terrain.walk(&mut body, [x, if tick == 0 { jump } else { 0 }, z]);
                }
            }
            // Both ways through the sweep were taken.
            assert!(open > walks && walled > walks, "{open} {walled}");
        }
    }

    #[test]
    fn sweeps_match_rapier_bit_for_bit() {
        sweeps_match_rapier([8, 42], 60);
    }

    #[test]
    #[ignore = "a million sweeps compared with Rapier; use --release"]
    fn a_million_sweeps_match_rapier_bit_for_bit() {
        sweeps_match_rapier(0..50, 1_000);
    }
}
