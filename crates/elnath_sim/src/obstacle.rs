//! Building footprints in integer millimetres on the X/Z plane. Residents
//! steer around them, and nothing spawns or stands inside one.
use crate::{BuildingKind, PositionMm};

/// Standing places and detour corners keep this far from a wall. A capsule
/// touches a wall with its centre 310 mm away.
pub(crate) const CLEARANCE_MM: i32 = 450;
/// A straight walk passing closer to a wall than this goes around instead.
const BLOCK_MM: i32 = 380;
/// A walker this close to a detour corner has turned it.
const AT_CORNER_MM: i64 = 40;
/// A body centre closer to a wall than this, below the roof, is inside it.
pub(crate) const EMBEDDED_MM: i64 = 290;
/// A body centre within this distance of a footprint may rest on its roof.
const OVERHANG_MM: i64 = 280;
/// A route goes around at most this many buildings before the next tick.
const MAX_DETOURS: usize = 4;

type Point = [i32; 2];

fn distance(a: Point, b: Point) -> i64 {
    let (dx, dz) = (i64::from(a[0] - b[0]), i64::from(a[1] - b[1]));
    (dx * dx + dz * dz).isqrt()
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Footprint {
    pub centre: Point,
    pub half: Point,
    pub roof_mm: i32,
    pub kind: BuildingKind,
}

impl Footprint {
    fn bounds(&self, grow: i32) -> (Point, Point) {
        let [x, z] = self.centre;
        let [hx, hz] = self.half.map(|half| half + grow);
        ([x - hx, z - hz], [x + hx, z + hz])
    }

    /// Horizontal distance from the walls, zero inside them.
    pub fn distance(&self, at: Point) -> i64 {
        let (lo, hi) = self.bounds(0);
        let nearest = [0, 1].map(|k| at[k].clamp(lo[k], hi[k]));
        distance(at, nearest)
    }

    /// The nearest point `CLEARANCE_MM` from the walls for a point closer
    /// than `grow`. Equal distances prefer +Z, the door side, then -Z, +X and -X.
    fn eject(&self, at: Point, grow: i32) -> Option<Point> {
        let (lo, hi) = self.bounds(grow);
        if (0..2).any(|k| at[k] <= lo[k] || at[k] >= hi[k]) {
            return None;
        }
        let (lo, hi) = self.bounds(CLEARANCE_MM);
        let [x, z] = at;
        let exits = [[x, hi[1]], [x, lo[1]], [hi[0], z], [lo[0], z]];
        exits.into_iter().min_by_key(|&exit| distance(at, exit))
    }

    /// Whether a straight walk from `a` to `b` passes within `BLOCK_MM` of the walls.
    fn blocks(&self, a: Point, b: Point) -> bool {
        let (lo, hi) = self.bounds(BLOCK_MM);
        if (0..2).any(|k| a[k].max(b[k]) <= lo[k] || a[k].min(b[k]) >= hi[k]) {
            return false;
        }
        // All four corners on one side of the line leave the walk clear.
        let (dx, dz) = (i64::from(b[0] - a[0]), i64::from(b[1] - a[1]));
        let side = |[x, z]: Point| dx * i64::from(z - a[1]) - dz * i64::from(x - a[0]);
        let sides = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]].map(side);
        !(sides.iter().all(|&s| s >= 0) || sides.iter().all(|&s| s <= 0))
    }

    /// The first corner of the shortest way around from `from` to `to`.
    fn detour(&self, from: Point, to: Point) -> Option<Point> {
        let (lo, hi) = self.bounds(CLEARANCE_MM);
        let corners = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
        // Each corner's sight of `to` answers for itself and both neighbours.
        let sees = corners.map(|corner| !self.blocks(corner, to));
        let onward = |i: usize| {
            if sees[i] {
                return Some(distance(corners[i], to));
            }
            [(i + 1) % 4, (i + 3) % 4]
                .into_iter()
                .filter(|&j| sees[j])
                .map(|j| distance(corners[i], corners[j]) + distance(corners[j], to))
                .min()
        };
        (0..4)
            .filter(|&i| distance(from, corners[i]) > AT_CORNER_MM)
            .filter(|&i| !self.blocks(from, corners[i]))
            .filter_map(|i| Some((distance(from, corners[i]) + onward(i)?, i)))
            .min()
            .map(|(_, i)| corners[i])
    }
}

/// Settlement buildings in bundle order.
#[derive(Debug, Default)]
pub(crate) struct Obstacles(pub Vec<Footprint>);

impl Obstacles {
    /// Move a standing place out of every building it falls in.
    pub fn clear_of(&self, mut at: Point) -> Point {
        for _ in 0..MAX_DETOURS {
            let Some(out) = self.0.iter().find_map(|f| f.eject(at, CLEARANCE_MM)) else {
                break;
            };
            at = out;
        }
        at
    }

    /// Whether a straight walk from `a` to `b` keeps clear of every building.
    pub fn clear(&self, a: Point, b: Point) -> bool {
        !self.0.iter().any(|f| f.blocks(a, b))
    }

    /// Where a walker pressed against a wall steps clear before turning along it.
    pub fn step_clear(&self, from: Point) -> Option<Point> {
        self.0.iter().find_map(|f| f.eject(from, BLOCK_MM))
    }

    /// Where to walk next on the way from `from` to `to`, by corners alone.
    pub fn waypoint(&self, from: Point, to: Point) -> Point {
        if let Some(out) = self.step_clear(from) {
            return out;
        }
        let mut target = to;
        for _ in 0..MAX_DETOURS {
            let blocker = self
                .0
                .iter()
                .filter(|f| f.blocks(from, target))
                .min_by_key(|f| f.distance(from));
            match blocker.and_then(|f| f.detour(from, target)) {
                Some(corner) => target = corner,
                None => break,
            }
        }
        target
    }

    /// Whether a body centre is inside a wall.
    pub fn embeds(&self, at: PositionMm) -> bool {
        let [x, y, z] = at.0;
        self.0
            .iter()
            .any(|f| y < f.roof_mm && f.distance([x, z]) < EMBEDDED_MM)
    }

    /// Whether the ground at `at` is at least `gap_mm` from every wall.
    pub fn open(&self, at: Point, gap_mm: i64) -> bool {
        self.0.iter().all(|f| f.distance(at) >= gap_mm)
    }

    /// Whether a body centre at `at` could rest on building `index`.
    pub fn overhangs(&self, index: usize, at: Point) -> bool {
        self.0[index].distance(at) < OVERHANG_MM
    }

    /// Whether a building of this kind is within `reach_mm` of `at`.
    pub fn near(&self, kind: BuildingKind, at: PositionMm, reach_mm: i64) -> bool {
        let [x, _, z] = at.0;
        self.0
            .iter()
            .any(|f| f.kind == kind && f.distance([x, z]) <= reach_mm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn house(centre: Point, half: Point) -> Footprint {
        Footprint {
            centre,
            half,
            roof_mm: 3_000,
            kind: BuildingKind::Cottage,
        }
    }

    /// Walk `stride` millimetres per step and return the closest approach to any wall.
    fn walk(obstacles: &Obstacles, mut at: Point, to: Point, stride: i64) -> (Point, i64, usize) {
        let mut closest = i64::MAX;
        for step in 0..10_000 {
            if distance(at, to) <= 500 {
                return (at, closest, step);
            }
            let next = obstacles.waypoint(at, to);
            let (dx, dz) = (i64::from(next[0] - at[0]), i64::from(next[1] - at[1]));
            let length = distance(at, next).max(1);
            at = [
                at[0] + (dx * stride / length) as i32,
                at[1] + (dz * stride / length) as i32,
            ];
            for f in &obstacles.0 {
                closest = closest.min(f.distance(at));
            }
        }
        panic!("never arrived, stopped at {at:?}");
    }

    #[test]
    fn a_walk_straight_at_a_house_goes_around_it() {
        let obstacles = Obstacles(vec![house([10_000, 10_000], [2_500, 3_000])]);
        // Door to back plot, side to side and corner to corner.
        for (from, to) in [
            ([10_000, 13_450], [10_000, 5_000]),
            ([5_000, 10_000], [15_000, 10_000]),
            ([7_050, 6_550], [12_950, 13_450]),
            ([10_000, 20_000], [10_000, 13_450]),
        ] {
            for stride in [37, 38] {
                let (end, closest, steps) = walk(&obstacles, from, to, stride);
                assert!(distance(end, to) <= 500);
                assert!(closest >= 350, "{from:?} to {to:?} came within {closest}");
                // Never more than the way around three sides.
                assert!(steps < 700, "{from:?} to {to:?} took {steps} steps");
            }
        }
        // An open walk is not diverted.
        assert_eq!(obstacles.waypoint([0, 0], [20_000, 0]), [20_000, 0]);
    }

    #[test]
    fn a_route_threads_a_row_of_houses() {
        let row = (0..3).map(|i| house([10_000 + 9_000 * i, 10_000], [2_500, 3_000]));
        let obstacles = Obstacles(row.collect());
        let (_, closest, _) = walk(&obstacles, [1_000, 12_000], [36_000, 8_000], 38);
        assert!(closest >= 350, "came within {closest}");
        let (_, closest, _) = walk(&obstacles, [19_000, 20_000], [19_000, 1_000], 38);
        assert!(closest >= 350, "came within {closest}");
    }

    #[test]
    fn detours_match_testing_each_sight_line_as_it_is_needed() {
        fn reference(f: &Footprint, from: Point, to: Point) -> Option<Point> {
            let (lo, hi) = f.bounds(CLEARANCE_MM);
            let corners = [lo, [hi[0], lo[1]], hi, [lo[0], hi[1]]];
            let onward = |i: usize| {
                if !f.blocks(corners[i], to) {
                    return Some(distance(corners[i], to));
                }
                [(i + 1) % 4, (i + 3) % 4]
                    .into_iter()
                    .filter(|&j| !f.blocks(corners[j], to))
                    .map(|j| distance(corners[i], corners[j]) + distance(corners[j], to))
                    .min()
            };
            (0..4)
                .filter(|&i| distance(from, corners[i]) > AT_CORNER_MM)
                .filter(|&i| !f.blocks(from, corners[i]))
                .filter_map(|i| Some((distance(from, corners[i]) + onward(i)?, i)))
                .min()
                .map(|(_, i)| corners[i])
        }

        let f = house([10_000, 10_000], [2_500, 3_000]);
        // Around, along and inside the walls, both clearances and the corners.
        let lines = [
            0, 6_550, 7_000, 7_050, 7_500, 9_000, 10_000, 12_500, 12_950, 13_000, 13_450, 20_000,
        ];
        let points: Vec<Point> = lines
            .iter()
            .flat_map(|&x| lines.iter().map(move |&z| [x, z]))
            .collect();
        let mut turned = 0;
        for &from in &points {
            for &to in &points {
                let corner = f.detour(from, to);
                assert_eq!(corner, reference(&f, from, to), "{from:?} to {to:?}");
                turned += usize::from(corner.is_some());
            }
        }
        assert!(turned > 0);
    }

    #[test]
    fn standing_places_leave_buildings_by_the_nearest_side() {
        let obstacles = Obstacles(vec![house([10_000, 10_000], [2_500, 3_000])]);
        // The side walls are nearer the centre. +X wins the tie with -X.
        assert_eq!(obstacles.clear_of([10_000, 10_000]), [12_950, 10_000]);
        // All four walls of a square house are as near. The door side wins.
        let square = Obstacles(vec![house([10_000, 10_000], [3_000, 3_000])]);
        assert_eq!(square.clear_of([10_000, 10_000]), [10_000, 13_450]);
        assert_eq!(obstacles.clear_of([12_000, 10_000]), [12_950, 10_000]);
        assert_eq!(obstacles.clear_of([10_000, 6_800]), [10_000, 6_550]);
        assert_eq!(obstacles.clear_of([10_000, 13_450]), [10_000, 13_450]);
        // A walker pressed against the wall steps clear first.
        assert_eq!(
            obstacles.waypoint([12_810, 10_000], [0, 0]),
            [12_950, 10_000]
        );
    }

    #[test]
    fn bodies_inside_walls_are_embedded_and_roofs_are_not() {
        let obstacles = Obstacles(vec![house([10_000, 10_000], [2_500, 3_000])]);
        let at = |x, y, z| obstacles.embeds(PositionMm([x, y, z]));
        assert!(at(10_000, 850, 10_000));
        assert!(at(12_700, 850, 10_000));
        assert!(!at(12_810, 850, 10_000));
        // A capsule rounds a corner closer in X and Z than it stands to a wall.
        assert!(!at(12_720, 850, 13_220));
        assert!(!at(10_000, 3_850, 10_000));
        assert!(obstacles.overhangs(0, [12_700, 10_000]));
        assert!(!obstacles.overhangs(0, [12_810, 10_000]));
        assert!(obstacles.near(
            BuildingKind::Cottage,
            PositionMm([14_000, 0, 10_000]),
            1_500
        ));
        assert!(!obstacles.near(BuildingKind::Forge, PositionMm([14_000, 0, 10_000]), 1_500));
        assert!(!obstacles.near(
            BuildingKind::Cottage,
            PositionMm([14_001, 0, 10_000]),
            1_500
        ));
    }
}
