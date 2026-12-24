//! The character controller's move, bit for bit, without the work whose
//! result is never read.
//!
//! [`Glide::move_shape`] follows `KinematicCharacterController::move_shape` of
//! Rapier 0.36.1 (Apache-2.0, see `NOTICE`) for a scene of fixed colliders and
//! no autostep. It keeps every float operation that reaches the result in the
//! same order. Four things differ:
//!
//! - Ground contact is only computed where it decides something, and a foot
//!   that plainly rests on a triangle is supported without a contact query.
//! - A shape cast skips terrain triangles that the whole swept capsule stays
//!   more than [`APART_M`] away from. Those casts miss.
//! - A move with no wall near it asks the terrain directly, not the scene.
//! - Collision events are not reported, because nothing listens.
//!
//! Debug builds repeat every skipped cast and compare every move with Rapier.
use bevy_rapier3d::rapier::{
    control::{CharacterLength, KinematicCharacterController},
    parry::{
        bounding_volume::BoundingVolume,
        query::{
            ClosestPoints, Contact, DefaultQueryDispatcher, NonlinearRigidMotion,
            PersistentQueryDispatcher, PointQuery, QueryDispatcher, ShapeCastHit, ShapeCastOptions,
            ShapeDistance, ShapeIntersection, Unsupported,
            details::{cast_shapes_heightfield_shape, cast_shapes_support_map_support_map},
        },
    },
    prelude::*,
};

/// Rapier's casts stop at a relative tolerance and report hits a little beyond
/// their reach. In 22 million casts the farthest was 2.04 mm beyond, so this
/// leaves about a tenfold margin. `hits_beyond_reach_stay_within_the_margin`
/// measures it again.
const APART_M: f32 = 2.0e-2;
/// Shorter motions are not swept.
const STILL_M: f32 = 1.0e-5;
/// The controller gives up on a slide after this many hits.
const MAX_HITS: usize = 20;
/// Support this much nearer than the limit needs no second opinion.
const FIRM_M: f32 = 0.02;
/// A foot this far from every edge of a triangle is inside it.
const INSIDE_M: f32 = 1.0e-3;
/// A normal this far towards up is no overhang by any rounding.
const CLEARLY_UP: f32 = 1.0e-2;

/// The middle of the capsule's lower cap.
fn foot(capsule: &Capsule, at: &Pose) -> Vector {
    at * capsule.segment.a
}

/// The triangle of `ground` nearest to `foot` among the two straight below it.
fn underfoot(ground: &HeightField, foot: Vector) -> Option<Triangle> {
    let (i, j) = ground.cell_at_point(foot)?;
    let (left, right) = ground.triangles_at(i, j);
    let gap = |triangle: &Triangle| {
        let near = triangle.project_local_point(foot, false).point;
        (foot - near).length_squared()
    };
    match (left, right) {
        (Some(left), Some(right)) if gap(&right) < gap(&left) => Some(right),
        (Some(left), _) => Some(left),
        (None, right) => right,
    }
}

/// Whether an axis of the terrain separates `triangle` from the box that the
/// capsule sweeps until `until`, by more than `gap`.
fn misses_box(
    triangle: &Triangle,
    capsule: &Capsule,
    from: &Pose,
    along: Vector,
    until: f32,
    gap: f32,
) -> bool {
    let ends = [capsule.segment.a, capsule.segment.b].map(|end| from * end);
    let (low, high) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
    let path = along * until;
    let room = Vector::splat(capsule.radius + gap);
    let low = low + path.min(Vector::ZERO) - room;
    let high = high + path.max(Vector::ZERO) + room;
    let Triangle { a, b, c } = *triangle;
    a.min(b).min(c).cmpgt(high).any() || a.max(b).max(c).cmplt(low).any()
}

/// A distance that the capsule and `triangle` keep at least until `until`. The
/// direction from the triangle to the foot is the normal of the two planes
/// that prove it, so the result is exact for ground below the foot.
pub(crate) fn clearance(
    triangle: &Triangle,
    capsule: &Capsule,
    from: &Pose,
    along: Vector,
    until: f32,
) -> f32 {
    let [low, high] = [capsule.segment.a, capsule.segment.b].map(|end| from * end);
    let near = triangle.project_local_point(low, false).point;
    let normal = (low - near).normalize_or_zero();
    let beyond = |corner: Vector| normal.dot(corner - near);
    let surface = beyond(triangle.a)
        .max(beyond(triangle.b))
        .max(beyond(triangle.c));
    let body = beyond(low).min(beyond(high)) + (until * normal.dot(along)).min(0.0);
    body - surface - capsule.radius
}

/// Rapier's cast at one triangle, without its dynamic dispatch.
pub(crate) fn cast_at(
    triangle: &Triangle,
    capsule: &Capsule,
    from: &Pose,
    along: Vector,
    options: ShapeCastOptions,
) -> Option<ShapeCastHit> {
    cast_shapes_support_map_support_map(from, along, triangle, capsule, options)
}

/// Rapier's default queries, less the casts at terrain that cannot be hit first.
struct WithinReach;

/// The queries of one cast at the terrain.
struct Terrain {
    /// The triangle underfoot and what the cast at it gave.
    foot: Option<(Triangle, Option<ShapeCastHit>)>,
}

impl Terrain {
    fn new(
        ground: &HeightField,
        capsule: &Capsule,
        from: &Pose,
        along: Vector,
        options: ShapeCastOptions,
    ) -> Self {
        let foot = foot(capsule, from);
        // A cast from above the whole terrain starts looking further along.
        let within = foot.y - capsule.radius < ground.local_aabb().maxs.y;
        let foot = within.then(|| underfoot(ground, foot)).flatten();
        Self {
            foot: foot
                .map(|triangle| (triangle, cast_at(&triangle, capsule, from, along, options))),
        }
    }
}

/// Every query but the shape cast goes to Rapier's default dispatcher.
macro_rules! default_queries {
    () => {
        fn intersection_test(
            &self,
            pos12: &Pose,
            g1: &dyn Shape,
            g2: &dyn Shape,
        ) -> Result<ShapeIntersection, Unsupported> {
            DefaultQueryDispatcher.intersection_test(pos12, g1, g2)
        }

        fn distance(
            &self,
            pos12: &Pose,
            g1: &dyn Shape,
            g2: &dyn Shape,
        ) -> Result<ShapeDistance, Unsupported> {
            DefaultQueryDispatcher.distance(pos12, g1, g2)
        }

        fn contact(
            &self,
            pos12: &Pose,
            g1: &dyn Shape,
            g2: &dyn Shape,
            prediction: f32,
        ) -> Result<Option<Contact>, Unsupported> {
            DefaultQueryDispatcher.contact(pos12, g1, g2, prediction)
        }

        fn closest_points(
            &self,
            pos12: &Pose,
            g1: &dyn Shape,
            g2: &dyn Shape,
            max_dist: f32,
        ) -> Result<ClosestPoints, Unsupported> {
            DefaultQueryDispatcher.closest_points(pos12, g1, g2, max_dist)
        }

        fn cast_shapes_nonlinear(
            &self,
            motion1: &NonlinearRigidMotion,
            g1: &dyn Shape,
            motion2: &NonlinearRigidMotion,
            g2: &dyn Shape,
            start_time: f32,
            end_time: f32,
            stop_at_penetration: bool,
        ) -> Result<Option<ShapeCastHit>, Unsupported> {
            DefaultQueryDispatcher.cast_shapes_nonlinear(
                motion1,
                g1,
                motion2,
                g2,
                start_time,
                end_time,
                stop_at_penetration,
            )
        }
    };
}

impl QueryDispatcher for WithinReach {
    fn cast_shapes(
        &self,
        pos12: &Pose,
        vel12: Vector,
        g1: &dyn Shape,
        g2: &dyn Shape,
        options: ShapeCastOptions,
    ) -> Result<Option<ShapeCastHit>, Unsupported> {
        if let (Some(ground), Some(capsule)) = (g1.as_heightfield(), g2.as_capsule()) {
            let terrain = Terrain::new(ground, capsule, pos12, vel12, options);
            return cast_shapes_heightfield_shape(&terrain, pos12, vel12, ground, g2, options);
        }
        DefaultQueryDispatcher.cast_shapes(pos12, vel12, g1, g2, options)
    }

    default_queries!();
}

impl QueryDispatcher for Terrain {
    fn cast_shapes(
        &self,
        pos12: &Pose,
        vel12: Vector,
        g1: &dyn Shape,
        g2: &dyn Shape,
        options: ShapeCastOptions,
    ) -> Result<Option<ShapeCastHit>, Unsupported> {
        let (Some(triangle), Some(capsule)) = (g1.as_triangle(), g2.as_capsule()) else {
            return DefaultQueryDispatcher.cast_shapes(pos12, vel12, g1, g2, options);
        };
        let mut until = options.max_time_of_impact;
        if let Some((under, hit)) = &self.foot {
            if under == triangle {
                return Ok(*hit);
            }
            // Only the earliest hit counts, and this one is already known.
            until = hit.map_or(until, |hit| hit.time_of_impact);
        }
        let gap = options.target_distance + APART_M;
        if misses_box(triangle, capsule, pos12, vel12, until, gap)
            || clearance(triangle, capsule, pos12, vel12, until) > gap
        {
            return Ok(None);
        }
        Ok(cast_at(triangle, capsule, pos12, vel12, options))
    }

    default_queries!();
}

/// A straight move of the walking capsule through a fixed scene.
pub(crate) struct Glide<'a> {
    pub controller: &'a KinematicCharacterController,
    pub queries: QueryPipeline<'a>,
    pub capsule: &'a Capsule,
    /// The terrain, which is also among the colliders of `queries`.
    pub ground: &'a Collider,
    /// Whether `queries` holds nothing but the terrain within [`reach`].
    pub open: bool,
}

/// How far from its start a move of `wanted` can matter to a collider: the
/// motion itself, the nudges off each surface, the snap to the ground and the
/// contact prediction, with room to spare.
pub(crate) fn reach(wanted: Vector) -> f32 {
    wanted.length() + 0.25
}

/// Whether two moves have the same bits.
pub(crate) fn same(a: (Vector, bool), b: (Vector, bool)) -> bool {
    a.0.to_array().map(f32::to_bits) == b.0.to_array().map(f32::to_bits) && a.1 == b.1
}

/// `translation` split along a hit surface, as Rapier's `decompose_hit`.
struct Split {
    normal: Vector,
    across: Vector,
    slope: Vector,
}

fn split(up: Vector, translation: Vector, surface: Vector) -> Split {
    let toward = translation.dot(surface);
    let (normal, sunk) = if toward < 0.0 {
        (Vector::ZERO, toward * surface)
    } else {
        (toward * surface, Vector::ZERO)
    };
    let tangent = translation - normal - sunk;
    let level = surface.cross(up).try_normalize().unwrap_or_default();
    let across = tangent.dot(level) * level;
    Split {
        normal,
        across,
        slope: tangent - across,
    }
}

impl Glide<'_> {
    fn offset(&self, height: f32) -> f32 {
        match self.controller.offset {
            CharacterLength::Relative(part) => height * part,
            CharacterLength::Absolute(metres) => metres,
        }
    }

    /// The translation Rapier's controller returns, and whether it ends grounded.
    pub fn move_shape(&self, dt: f32, start: Vector, wanted: Vector) -> (Vector, bool) {
        let Some(moved) = self.glide(start, wanted) else {
            return self.rapier(dt, start, wanted);
        };
        debug_assert!(
            same(moved, self.rapier(dt, start, wanted)),
            "{start:?} {wanted:?}: {moved:?}"
        );
        moved
    }

    pub(crate) fn rapier(&self, dt: f32, start: Vector, wanted: Vector) -> (Vector, bool) {
        let start = Pose::from_translation(start);
        let moved =
            self.controller
                .move_shape(dt, &self.queries, self.capsule, &start, wanted, |_| {});
        (moved.translation, moved.grounded)
    }

    /// `None` for a motion too short to sweep, which Rapier depenetrates.
    pub(crate) fn glide(&self, start: Vector, wanted: Vector) -> Option<(Vector, bool)> {
        let controller = self.controller;
        let up = controller.up;
        let height = self.capsule.compute_local_aabb().extents().dot(up.abs());
        let offset = self.offset(height);
        let prediction = offset + 0.05;
        let casts = QueryPipeline {
            dispatcher: &WithinReach,
            ..self.queries
        };
        let cast = |from: Vector, along: Vector, length: f32| {
            let options = ShapeCastOptions {
                target_distance: offset,
                stop_at_penetration: false,
                max_time_of_impact: length,
                compute_impact_geometry_on_penetration: true,
            };
            let from = Pose::from_translation(from) * Pose::from_translation(start);
            if self.open && self.meets_ground(&from) {
                // The scene query would look at the terrain and nothing else.
                let ground = self.ground.position();
                return WithinReach
                    .cast_shapes(
                        &ground.inv_mul(&from),
                        ground.rotation.inverse() * along,
                        self.ground.shape(),
                        self.capsule,
                        options,
                    )
                    .ok()?
                    // The scene query keeps only hits nearer than the cast's end.
                    .filter(|hit| hit.time_of_impact < length)
                    .map(|hit| hit.transform1_by(ground));
            }
            casts
                .cast_shape(&from, along, self.capsule, options)
                .map(|(_, hit)| hit)
        };
        let supported = |at: Vector| {
            let at = Pose::from_translation(at) * Pose::from_translation(start);
            self.supported(&at, prediction)
        };
        let heading = |left: Vector| {
            let length = left.length();
            (length > STILL_M).then(|| (left / length, length))
        };
        heading(wanted)?;

        let mut moved = Vector::ZERO;
        let mut left = wanted;
        // Where the controller last looked for ground.
        let mut looked = Vector::ZERO;
        for _ in 0..MAX_HITS {
            let Some((along, length)) = heading(left) else {
                break;
            };
            let Some(hit) = cast(moved, along, length) else {
                moved += left;
                looked = moved;
                break;
            };
            let allowed = along * hit.time_of_impact;
            moved += allowed;
            left -= allowed;
            left = self.slide(&hit, wanted, left);
            looked = moved;
            // Rapier adds the zero motion of the fixed ground here, which
            // turns a negative zero into a positive one.
            let at = Pose::from_translation(moved) * Pose::from_translation(start);
            let near = self.capsule.compute_aabb(&at).loosened(prediction);
            if self.meets_ground(&at)
                || (self.queries.intersect_aabb_conservative(near))
                    .next()
                    .is_some()
            {
                left += Vector::ZERO;
            }
            if !controller.slide {
                break;
            }
        }
        if let Some(snap) = controller.snap_to_ground
            && moved.dot(up) <= 0.0
            && supported(Vector::ZERO)
        {
            let snap = match snap {
                CharacterLength::Relative(part) => height * part,
                CharacterLength::Absolute(metres) => metres,
            };
            if let Some(hit) = cast(moved, -up, snap) {
                moved -= up * hit.time_of_impact;
                return Some((moved, true));
            }
        }
        Some((moved, supported(looked)))
    }

    /// Whether the capsule's box is well inside the terrain's, so that every
    /// query with the controller's offset or more finds the two overlapping.
    fn meets_ground(&self, at: &Pose) -> bool {
        let ground = self.ground.shape().compute_local_aabb();
        let at = self.ground.position().inv_mul(at);
        let (low, high) = (at * self.capsule.segment.a, at * self.capsule.segment.b);
        (ground.mins.x..ground.maxs.x).contains(&low.x)
            && (ground.mins.z..ground.maxs.z).contains(&low.z)
            && low.y - self.capsule.radius < ground.maxs.y
            && high.y + self.capsule.radius > ground.mins.y
    }

    /// What is left of `left` after a hit, as Rapier's `handle_slopes`.
    fn slide(&self, hit: &ShapeCastHit, wanted: Vector, left: Vector) -> Vector {
        let controller = self.controller;
        let up = controller.up;
        let surface = hit.normal1;
        let rise = up * up.dot(wanted);
        let intent = split(up, wanted - rise, surface);
        let part = split(up, left, surface);
        let angle = up.angle_between(surface);
        let wall = angle >= controller.max_slope_climb_angle && up.dot(surface) >= 0.0;
        let level = angle <= controller.min_slope_slide_angle;
        let climbs = up.dot(part.slope) > 0.0 && up.dot(rise) <= 0.0;
        let slips = up.dot(part.slope) < 0.0 && up.dot(intent.slope) >= 0.0;
        let kept = if wall && climbs || level && slips {
            part.across + part.normal
        } else {
            part.normal + part.across + part.slope
        };
        kept + surface * controller.normal_nudge_factor
    }

    /// Whether any contact within `prediction` holds the capsule up.
    fn supported(&self, at: &Pose, prediction: f32) -> bool {
        let rests = self.rests(at, prediction);
        debug_assert!(!rests || self.touches_ground(at, prediction));
        rests || self.touches_ground(at, prediction)
    }

    /// Whether the lower cap plainly rests on the inside of a terrain triangle.
    /// Rapier's contact there is the foot's own distance along the triangle's
    /// normal, so a yes is its yes too. A no decides nothing.
    fn rests(&self, at: &Pose, prediction: f32) -> bool {
        let Some(ground) = self.ground.shape().as_heightfield() else {
            return false;
        };
        let foot = foot(self.capsule, &self.ground.position().inv_mul(at));
        let furthest = self.capsule.radius + prediction - FIRM_M;
        let mut over = foot;
        // On a slope the nearest triangle may be the next one uphill.
        for _ in 0..2 {
            let Some(triangle) = underfoot(ground, over) else {
                return false;
            };
            let Some(normal) = triangle.normal() else {
                return false;
            };
            let height = normal.dot(foot - triangle.a);
            if normal.dot(self.controller.up) < CLEARLY_UP
                || !(0.5 * self.capsule.radius..furthest).contains(&height)
            {
                return false;
            }
            over = foot - normal * height;
            let inside = |(from, to): (Vector, Vector)| {
                let edge = to - from;
                normal.dot(edge.cross(over - from)) > INSIDE_M * edge.length()
            };
            let Triangle { a, b, c } = triangle;
            if [(a, b), (b, c), (c, a)].into_iter().all(inside) {
                return true;
            }
        }
        false
    }

    /// The controller's own test over every collider near the capsule.
    fn touches_ground(&self, at: &Pose, prediction: f32) -> bool {
        let near = self.capsule.compute_aabb(at).loosened(prediction);
        let mut contacts: Vec<ContactManifold> = Vec::new();
        self.queries
            .intersect_aabb_conservative(near)
            .any(|(_, collider)| {
                contacts.clear();
                let _ = DefaultQueryDispatcher.contact_manifolds(
                    &at.inv_mul(collider.position()),
                    self.capsule,
                    collider.shape(),
                    prediction,
                    &mut contacts,
                    &mut None,
                );
                contacts.iter().any(|contact| {
                    let normal = -(at.rotation * contact.local_n1);
                    normal.dot(self.controller.up) >= 1.0e-3
                        && contact.points.iter().any(|point| point.dist <= prediction)
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hitbox::{CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM};
    use bevy_rapier3d::rapier::parry::utils::Array2;

    const SKIN_M: f32 = 0.01;

    fn walker() -> Capsule {
        let [half, radius] =
            [CAPSULE_HALF_SEGMENT_MM, CAPSULE_RADIUS_MM].map(|mm| mm as f32 / 1000.0);
        Capsule::new_y(half, radius)
    }

    fn options(length: f32) -> ShapeCastOptions {
        ShapeCastOptions {
            target_distance: SKIN_M,
            stop_at_penetration: false,
            max_time_of_impact: length,
            compute_impact_geometry_on_penetration: true,
        }
    }

    /// Rapier's scene query drops a hit at exactly the cast's length, so the
    /// direct cast at the terrain must drop it too.
    #[test]
    fn a_hit_at_the_very_end_of_a_cast_is_no_hit() {
        // A valley that rises a metre every four metres on both sides of X 0.
        let heights = Array2::from_fn(9, 9, |_, x| (x as f32 - 4.0).abs());
        let mut world = PhysicsWorld::default();
        let ground = world.insert_collider(
            ColliderBuilder::heightfield(heights, Vector::new(32.0, 1.0, 32.0)),
            None,
        );
        world.step();
        let controller = KinematicCharacterController {
            offset: CharacterLength::Absolute(SKIN_M),
            snap_to_ground: Some(CharacterLength::Absolute(0.12)),
            ..Default::default()
        };
        let capsule = walker();
        let glide = Glide {
            controller: &controller,
            queries: world.query_pipeline(),
            capsule: &capsule,
            ground: &world.colliders[ground],
            open: true,
        };
        let down = -controller.up;
        let mut ties = 0;
        for step in 0..100 {
            let x = 4.5 + 0.05 * step as f32;
            let start = Vector::new(x, 0.25 * x + 1.3, 1.0);
            let from = Pose::from_translation(start);
            assert!(glide.meets_ground(&from));
            let cast = |length| {
                WithinReach
                    .cast_shapes(&from, down, glide.ground.shape(), &capsule, options(length))
                    .unwrap()
                    .map(|hit| hit.time_of_impact)
            };
            let length = cast(2.0).expect("the slope is below");
            let wanted = down * length;
            // Only a cast that still reports its own length is a tie.
            if cast(length) != Some(length) || wanted.length() != length {
                continue;
            }
            ties += 1;
            let rapier = glide.rapier(1.0 / 60.0, start, wanted);
            assert_eq!(rapier.0, wanted, "Rapier takes the whole step");
            let moved = glide.glide(start, wanted).unwrap();
            assert!(same(moved, rapier), "{start:?}: {moved:?}, {rapier:?}");
        }
        assert!(ties > 0, "no cast ended exactly at its hit");
    }

    /// Measures what [`APART_M`] allows for: the distance beyond the skin that
    /// provably remains between capsule and triangle where a cast reports a hit.
    #[test]
    #[ignore = "22 million casts at generated terrain; use --release --nocapture"]
    fn hits_beyond_reach_stay_within_the_margin() {
        const CASTS: usize = 22_000_000;
        const SEEDS: u64 = 50;
        let capsule = walker();
        let tall = capsule.segment.b.y + capsule.radius;
        let (mut casts, mut hits, mut furthest) = (0, 0, f32::MIN);
        for seed in 0..SEEDS {
            let id = crate::RegionId { seed, x: 0, z: 0 };
            let region = elnath_worldgen::generate(id).unwrap().region;
            let side = usize::from(region.side);
            let width = (side - 1) as f32 * region.spacing_mm as f32 / 1000.0;
            let heights = Array2::from_fn(side, side, |z, x| {
                region.heights_mm[z * side + x] as f32 / 1000.0
            });
            let ground = HeightField::new(heights, Vector::new(width, 1.0, width));
            let mut state = seed ^ 0x1234;
            // Even over `low..high`.
            let mut roll = |low: f32, high: f32| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                low + (high - low) * ((state >> 40) as f32 / (1_u64 << 24) as f32)
            };
            while casts < CASTS * (seed as usize + 1) / SEEDS as usize {
                let edge = 0.49 * width;
                let mut at = Vector::new(roll(-edge, edge), 0.0, roll(-edge, edge));
                let Some((i, j)) = ground.cell_at_point(at) else {
                    continue;
                };
                let Some(under) = underfoot(&ground, at) else {
                    continue;
                };
                at.y = under.a.y.max(under.b.y).max(under.c.y) + tall + roll(-0.5, 0.4);
                let from = Pose::from_translation(at);
                let along = Vector::new(roll(-1.0, 1.0), roll(-1.0, 1.0), roll(-1.0, 1.0));
                let Some(along) = along.try_normalize() else {
                    continue;
                };
                // A falling body moves at most 0.3 m in a tick.
                let length = roll(STILL_M, 0.35);
                let (rows, columns) = ground.num_cells_ij();
                for i in i.saturating_sub(1)..(i + 2).min(rows) {
                    for j in j.saturating_sub(1)..(j + 2).min(columns) {
                        let (left, right) = ground.triangles_at(i, j);
                        for triangle in [left, right].into_iter().flatten() {
                            casts += 1;
                            let hit = cast_at(&triangle, &capsule, &from, along, options(length));
                            let Some(until) = hit.map(|hit| hit.time_of_impact) else {
                                continue;
                            };
                            hits += 1;
                            let apart = clearance(&triangle, &capsule, &from, along, until);
                            furthest = furthest.max(apart - SKIN_M);
                            let gap = SKIN_M + APART_M;
                            assert!(
                                apart <= gap
                                    && !misses_box(&triangle, &capsule, &from, along, until, gap),
                                "seed {seed}, {at:?} {along:?} {until}: {apart}"
                            );
                        }
                    }
                }
            }
        }
        println!(
            "{casts} casts, {hits} hits, furthest {} mm",
            furthest * 1000.0
        );
        assert!(hits > 0);
    }
}
