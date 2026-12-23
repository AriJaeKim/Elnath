//! Crossing a region border where the far side lies under water or inside a
//! building. Real seams come from the generator. Only the start is moved, so
//! that an actor sets out right beside the stretch of border under test.
#[path = "support/village.rs"]
#[allow(dead_code, reason = "no test here walks toward a point")]
mod village;

use RegionIntent::Move;
use elnath_sim::*;
use elnath_worldgen::generate;
use village::village;

const STRIDE: i16 = MM_PER_TICK as i16;
const SEEDS: [u64; 7] = [0, 5, 6, 8, 42, 99, 1337];
/// East, west, south and north, as steps between regions.
const DIRECTIONS: [RegionCoord; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];
/// How far from the border an actor starts.
const START_MM: i32 = 1_500;
/// A position is the centre of a capsule, this far above flat ground and
/// slightly further above a slope. Rounding moves it by a millimetre.
const STANDING_MM: i32 = 860;
/// Arrivals that are moved keep this far from every wall.
const CLEARANCE_MM: i64 = 450;

#[derive(Clone, Copy, Debug)]
struct Seam {
    seed: u64,
    to: RegionCoord,
    /// The terrain sample along the border where the actor crosses.
    sample: usize,
}

fn generated(seed: u64, [x, z]: RegionCoord) -> Region {
    generate(RegionId { seed, x, z }).unwrap().region
}

fn width(region: &Region) -> i32 {
    (i32::from(region.side) - 1) * region.spacing_mm as i32
}

/// The middle of the longest stretch of border in `to` that is all wet or all
/// dry, away from the corners. Both regions agree on every sample of it.
fn stretch(home: &Region, to: RegionCoord, wet: bool) -> Option<usize> {
    let side = usize::from(home.side);
    let matches = |k: usize| {
        let at = match to {
            [1, 0] => k * side + side - 1,
            [-1, 0] => k * side,
            [0, 1] => (side - 1) * side + k,
            _ => k,
        };
        home.water_mm[at].is_some() == wet
    };
    let (mut best, mut run) = (0..0, 0);
    for k in 2..side - 2 {
        run = if matches(k) { run + 1 } else { 0 };
        if run > best.len() {
            best = k + 1 - run..k + 1;
        }
    }
    (best.len() >= 3).then(|| (best.start + best.end) / 2)
}

fn seams(wet: bool) -> Vec<Seam> {
    let mut found = Vec::new();
    for seed in SEEDS {
        let home = generated(seed, [0, 0]);
        for to in DIRECTIONS {
            found.extend(stretch(&home, to, wet).map(|sample| Seam { seed, to, sample }));
        }
    }
    found
}

impl Seam {
    /// The generated world with the start beside this seam, on a sample without
    /// water. `drained` empties the far region of water and changes nothing
    /// else in it.
    fn source(
        self,
        drained: bool,
    ) -> impl Fn(RegionId) -> Result<WorldBundle, serde_json::Error> + Send + Sync + 'static {
        move |id| {
            let mut region = generate(id).unwrap().region;
            if [id.x, id.z] == [0, 0] {
                let along = self.sample as i32 * region.spacing_mm as i32;
                let far = width(&region) - START_MM;
                let [x, z] = match self.to {
                    [1, 0] => [far, along],
                    [-1, 0] => [START_MM, along],
                    [0, 1] => [along, far],
                    _ => [along, START_MM],
                };
                region.settlement.centre = PositionMm([x, 0, z]);
                // A flooded centre would spawn the actor on dry ground instead,
                // away from this seam. Only the sample under it is drained.
                let spacing = region.spacing_mm as i32;
                let [column, row] = [x, z].map(|mm| ((mm + spacing / 2) / spacing) as usize);
                region.water_mm[row * usize::from(region.side) + column] = None;
            } else if drained {
                region.water_mm.fill(None);
            }
            WorldBundle::new(region)
        }
    }

    fn atlas(self, drained: bool) -> Atlas {
        Atlas::new(self.seed, 1, self.source(drained)).unwrap()
    }

    fn step(self) -> RegionIntent {
        Move([self.to[0] as i16 * STRIDE, 0, self.to[1] as i16 * STRIDE])
    }

    /// Walk over the border. Returns the last position before it and the arrival.
    fn cross(self, atlas: &mut Atlas) -> ([i32; 3], [i32; 3]) {
        for _ in 0..240 {
            let before = atlas.whereabouts(0).unwrap().1.0;
            if let Some(crossing) = atlas.step(&[self.step()]).unwrap().pop() {
                assert_eq!((crossing.to, crossing.outcome), (self.to, Ok(())));
                let (region, arrived) = atlas.whereabouts(0).unwrap();
                assert_eq!(region, self.to);
                return (before, arrived.0);
            }
        }
        panic!("{self:?} not reached from {:?}", atlas.whereabouts(0));
    }

    /// The landing point without any correction, in local X and Z, given the
    /// position along the border.
    fn landing(self, along: i32, width: i32) -> [i32; 2] {
        match self.to {
            [1, 0] => [BORDER_REACH_MM, along],
            [-1, 0] => [width - BORDER_REACH_MM, along],
            [0, 1] => [along, BORDER_REACH_MM],
            _ => [along, width - BORDER_REACH_MM],
        }
    }

    fn along(self, [x, _, z]: [i32; 3]) -> i32 {
        if self.to[0] == 0 { x } else { z }
    }
}

/// Distance from a point to the nearest building footprint.
fn wall_distance(region: &Region, [x, z]: [i32; 2]) -> i64 {
    let gap = |at: i32, middle: i32, size: u32| {
        (i64::from(at - middle).abs() - i64::from(size) / 2).max(0)
    };
    let buildings = region.settlement.buildings.iter();
    buildings
        .map(|b| {
            let dx = gap(x, b.base.0[0], b.size_mm[0]);
            let dz = gap(z, b.base.0[2], b.size_mm[2]);
            (dx * dx + dz * dz).isqrt()
        })
        .min()
        .unwrap_or(i64::MAX)
}

/// Ground height from the plane through the three samples around a point. The
/// physics splits each cell between its +X and +Z corners.
fn ground_mm(region: &Region, at: [i32; 2]) -> f64 {
    let side = usize::from(region.side);
    let [u, v] = at.map(|v| f64::from(v) / f64::from(region.spacing_mm));
    let [i, j] = [u, v].map(|v| (v as usize).min(side - 2));
    let [u, v] = [u - i as f64, v - j as f64];
    let height = |i: usize, j: usize| f64::from(region.heights_mm[j * side + i]);
    let (x, z) = (height(i + 1, j), height(i, j + 1));
    if u + v <= 1.0 {
        height(i, j) * (1.0 - u - v) + x * u + z * v
    } else {
        height(i + 1, j + 1) * (u + v - 1.0) + x * (1.0 - v) + z * (1.0 - u)
    }
}

fn distance_sq(a: [i32; 2], b: [i32; 2]) -> i64 {
    let [dx, dz] = [0, 1].map(|k| i64::from(a[k] - b[k]));
    dx * dx + dz * dz
}

/// Save, restore and keep both worlds going. Every digest and byte must agree.
fn assert_restores(
    atlas: &mut Atlas,
    source: impl Fn(RegionId) -> Result<WorldBundle, serde_json::Error> + Send + Sync + 'static,
    input: RegionIntent,
) {
    let bytes = atlas.save().unwrap();
    let mut restored = Atlas::restore(source, &bytes).unwrap();
    assert_eq!(restored.save().unwrap(), bytes);
    restored.unload_dormant();
    for _ in 0..TICKS_PER_SECOND {
        for run in [&mut *atlas, &mut restored] {
            run.step(&[input]).unwrap();
        }
        assert_eq!(restored.digest().unwrap(), atlas.digest().unwrap());
    }
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());
    assert_eq!(restored.save().unwrap(), atlas.save().unwrap());
}

#[test]
fn real_flooded_seams_put_the_actor_on_the_nearest_dry_ground() {
    let seams = seams(true);
    for to in DIRECTIONS {
        assert!(
            seams.iter().any(|s| s.to == to),
            "no wet seam toward {to:?}"
        );
    }
    for seam in &seams {
        let far = generated(seam.seed, seam.to);
        let level = far.water_mm.iter().flatten().copied().max().unwrap();
        // Without the water the same walk ends on the bed of the lake.
        let (_, bed) = seam.cross(&mut seam.atlas(true));
        let landing = [bed[0], bed[2]];
        let depth = f64::from(level) - ground_mm(&far, landing);
        assert!(depth > 0.0, "{seam:?} is dry at {bed:?}");
        assert_eq!(landing, seam.landing(seam.along(bed), width(&far)));

        let mut atlas = seam.atlas(false);
        let (_, [x, y, z]) = seam.cross(&mut atlas);
        let at = [x, z];
        let ground = ground_mm(&far, at);
        let moved = distance_sq(at, landing).isqrt();
        println!("{seam:?}: {depth:.0} mm deep at {landing:?}, moved {moved} mm to {at:?}");
        assert!(
            ground >= f64::from(level),
            "{seam:?} is under water at {at:?}"
        );
        // The physics agrees, and has them on the ground and not on a roof.
        let above = f64::from(y - STANDING_MM) - ground;
        assert!((-2.0..500.0).contains(&above), "{seam:?} floats {above} mm");
        let inside = BORDER_REACH_MM..=width(&far) - BORDER_REACH_MM;
        assert!(at.iter().all(|v| inside.contains(v)), "{seam:?} at {at:?}");
        assert!(
            wall_distance(&far, at) >= CLEARANCE_MM,
            "{seam:?} at {at:?}"
        );
        // No dry terrain sample with room to stand is any closer.
        let side = usize::from(far.side);
        for (k, _) in far.water_mm.iter().enumerate().filter(|(_, w)| w.is_none()) {
            let sample = [k % side, k / side].map(|i| i as i32 * far.spacing_mm as i32);
            let open = sample.iter().all(|v| inside.contains(v))
                && wall_distance(&far, sample) >= CLEARANCE_MM;
            assert!(
                !open || distance_sq(sample, landing) >= distance_sq(at, landing),
                "{seam:?}: {sample:?} is closer than {at:?}"
            );
        }
    }
    assert!(seams.len() >= 12, "only {} wet seams", seams.len());
}

#[test]
fn real_dry_seams_keep_the_exact_landing_point() {
    let seams = seams(false);
    assert!(seams.len() >= 20, "only {} dry seams", seams.len());
    for seam in seams {
        let (before, control) = seam.cross(&mut seam.atlas(true));
        let mut atlas = seam.atlas(false);
        let (same, arrived) = seam.cross(&mut atlas);
        assert_eq!((same, arrived), (before, control), "{seam:?}");
        let landing = seam.landing(seam.along(arrived), width(&generated(seam.seed, seam.to)));
        assert_eq!([arrived[0], arrived[2]], landing, "{seam:?}");
        let drift = seam.along(arrived) - seam.along(before);
        assert!(drift.abs() <= i32::from(STRIDE), "{seam:?} moved {drift}");
    }
}

#[test]
fn flooded_crossings_survive_saves_and_replay_to_the_same_digest() {
    for seam in seams(true)
        .into_iter()
        .filter(|s| [8, 99].contains(&s.seed))
    {
        // Restored before the crossing, both worlds cross in step.
        let mut atlas = seam.atlas(false);
        assert_restores(&mut atlas, seam.source(false), seam.step());
        if atlas.whereabouts(0).unwrap().0 == [0, 0] {
            seam.cross(&mut atlas);
        }
        assert_eq!(atlas.whereabouts(0).unwrap().0, seam.to);
        // And restored after it, on the shore.
        assert_restores(&mut atlas, seam.source(false), Move([0; 3]));

        let name = format!("elnath-flooded-{}-{seam:?}.json", std::process::id());
        let name = name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '.', "-");
        let file = std::env::temp_dir().join(name);
        let mut session = SessionJournal::new_atlas(seam.seed, 1, seam.source(false)).unwrap();
        let crossed = (0..240).any(|_| !session.step(&[seam.step()]).unwrap().is_empty());
        assert!(crossed, "{seam:?}");
        for _ in 0..TICKS_PER_SECOND {
            session.step(&[Move([0; 3])]).unwrap();
        }
        session.save(&file).unwrap();
        let replay = SessionJournal::load_verified(&file, seam.source(false));
        std::fs::remove_file(&file).unwrap();
        let replay = replay.unwrap();
        assert_eq!(replay.digest().unwrap(), session.digest().unwrap());
        assert_eq!(
            replay.atlas().unwrap().save().unwrap(),
            session.atlas().unwrap().save().unwrap()
        );
    }
}

/// Cross east between two flat 32 m villages at Z 12 m. `edit` shapes the far one.
fn cross_into(edit: impl Fn(&mut Region) + Send + Sync + 'static) -> [i32; 2] {
    let mut atlas = Atlas::new(42, 1, move |id| {
        let mut region = village(id)?.region;
        if id.x == 0 {
            region.settlement.centre = PositionMm([30_500, 0, 12_000]);
        } else {
            edit(&mut region);
        }
        WorldBundle::new(region)
    })
    .unwrap();
    let east = Seam {
        seed: 42,
        to: [1, 0],
        sample: 0,
    };
    let (_, [x, y, z]) = east.cross(&mut atlas);
    assert_eq!(atlas.digest().unwrap(), atlas.digest_uncached().unwrap());
    // On the ground at height zero. A roof is 3 m up.
    assert!((y - STANDING_MM).abs() <= 1, "standing at {y}");
    [x, z]
}

/// Flood the terrain columns before `columns`, 8 m apart, a millimetre deep.
fn flood(region: &mut Region, columns: usize) {
    let side = usize::from(region.side);
    for (k, water) in region.water_mm.iter_mut().enumerate() {
        *water = (k % side < columns).then_some(1);
    }
}

#[test]
fn a_landing_inside_a_building_moves_beside_it_and_not_onto_the_roof() {
    assert_eq!(cross_into(|_| ()), [400, 12_000]);
    // The cottage spans X 100 to 5100 and Z 9000 to 15000. Both ends are
    // equally far, and the lower Z wins.
    let arrived = cross_into(|region| {
        region.settlement.buildings[0].base = PositionMm([2_600, 0, 12_000]);
    });
    assert_eq!(arrived, [400, 8_500]);
}

#[test]
fn a_wholly_flooded_edge_leads_to_the_nearest_dry_cell_inland() {
    // Water fills every cell with a wet corner, so dry ground starts at 16 m,
    // beyond the cottage.
    let arrived = cross_into(|region| flood(region, 2));
    assert_eq!(arrived, [16_000, 12_000]);
}

#[test]
fn a_region_without_dry_ground_can_still_be_crossed() {
    assert_eq!(cross_into(|region| flood(region, 5)), [400, 12_000]);
}
