//! Street furniture for a generated settlement: lamps, banners and planters.
//! Props are scenery. They have no collision and never reach the simulation.
use crate::{
    Valley,
    atmosphere::{EnvironmentWind, lamp_sites},
    facade::{
        CURTAINS, Finish, IRON, Kit, Part, STONES, TRIM, WOOD, batch, cuboid, extrude, fan, lathe,
        two_storeys,
    },
    garden::{paved, posy, verge},
};
use bevy::prelude::*;
use elnath_core::Region;
use std::{
    collections::BTreeSet,
    f32::consts::{FRAC_PI_2, FRAC_PI_4, TAU},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PropKind {
    Lamp,
    Banner,
    /// The pair of planters on either side of one door's steps.
    Planter,
}

/// `at` is the ground under a lamp, or the foot of the wall behind a banner or
/// a door. `yaw` turns +Z to face away from that wall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Prop {
    pub kind: PropKind,
    pub at: Vec3,
    pub yaw: f32,
}

impl Prop {
    pub(crate) fn pose(&self) -> Transform {
        Transform::from_translation(self.at).with_rotation(Quat::from_rotation_y(self.yaw))
    }
}

/// A hanging banner and the pose it takes in still air.
#[derive(Component)]
pub(crate) struct Banner(pub Transform);

impl Banner {
    /// Turns the banner about its bracket arm, which runs along local Z. The
    /// distance from the wall never changes and the hem only rises.
    fn swung(&self, velocity: Vec3, seconds: f32) -> Transform {
        let rest = self.0;
        let across = (rest.rotation.inverse() * velocity).x;
        // Neighbours flutter out of step.
        let phase = TAU * seconds / FLUTTER_S + rest.translation.x + rest.translation.z;
        let strength = (velocity.length() / SWAY_MPS).min(1.);
        let swing = (MAX_SWAY_RAD - FLUTTER_RAD) * (across / SWAY_MPS).tanh()
            + FLUTTER_RAD * strength * phase.sin();
        // Positive X at the hem, below the pivot, is a positive turn about Z.
        let turn = Quat::from_rotation_z(swing);
        let pivot = Vec3::Y * BRACKET_M;
        rest * Transform::from_translation(pivot - turn * pivot).with_rotation(turn)
    }
}

pub(crate) fn sway(
    wind: Res<EnvironmentWind>,
    time: Res<Time>,
    mut banners: Query<(&Banner, &mut Transform)>,
) {
    for (banner, mut pose) in &mut banners {
        *pose = banner.swung(wind.velocity, time.elapsed_secs_wrapped());
    }
}

/// Most house and prop entities in camera range at once. A house shows either
/// its near or its far set, with at most one entity per finish.
const ENTITIES: usize = 120;
/// Point lights are the costly part of a lamp. Later lamps only glow.
const LIGHTS: usize = 8;
/// Spends the budget in this order, so a crowded town still gets every kind.
const CYCLE: [PropKind; 4] = [
    PropKind::Lamp,
    PropKind::Planter,
    PropKind::Lamp,
    PropKind::Banner,
];

/// From the street centreline: past the 1.5 m lane edge, inside the 1.875 m eave.
const LAMP_OFFSET_MM: i32 = 1650;
/// Along the street from each house centre. The short pair fits beside the
/// plaza and the long pair clears the verge trees.
const LAMP_ALONG_MM: [i32; 4] = [-4100, -3400, 3400, 4100];
const LAMP_BASE_M: f32 = 0.12;
const LAMP_GAP_M: f32 = 3.5;
const TREE_GAP_M: f32 = 1.5;
const LANTERN_M: f32 = 2.47;
/// Along a side wall from the house centre, between the window and the quoins.
const BANNER_ALONG_MM: i32 = 1700;
/// Half a lot stride and some slack, so only the adjoining street counts.
const FRONTAGE_MM: i32 = 7000;
const HEM_M: f32 = 2.45;
const BRACKET_M: f32 = 3.72;
/// Swing of a banner about its bracket. The hem moves at most 0.21 m sideways.
const MAX_SWAY_RAD: f32 = 0.16;
/// Air speed across the cloth, in m/s, at which the swing nears its limit.
const SWAY_MPS: f32 = 6.;
const FLUTTER_RAD: f32 = 0.02;
/// Divides the hourly wrap of `Time::elapsed_secs_wrapped`.
const FLUTTER_S: f32 = 1.5;
/// Centre of each planter: beside the 1.55 m steps, in front of the plinth.
const PLANTER_M: Vec2 = Vec2::new(1., 0.62);

impl PropKind {
    pub(crate) const ALL: [Self; 3] = [Self::Lamp, Self::Banner, Self::Planter];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Lamp => "street lamp",
            Self::Banner => "street banner",
            Self::Planter => "street planter",
        }
    }

    /// Finishes in `model`, and so entities per prop.
    fn entities(self) -> usize {
        match self {
            Self::Lamp => 2,
            Self::Banner | Self::Planter => 1,
        }
    }

    /// The shared model in metres, one part per finish.
    pub(crate) fn model(self) -> Vec<Part> {
        let mut kit = Kit::default();
        match self {
            Self::Lamp => lamp(&mut kit),
            Self::Banner => banner(&mut kit),
            Self::Planter => planters(&mut kit),
        }
        batch(kit.0.iter())
    }
}

fn lamp(kit: &mut Kit) {
    use Finish::*;
    kit.shape("post", Iron, |brush| {
        // The foot runs below ground so a slope never opens a gap under it.
        let post = [
            (0., -0.3),
            (LAMP_BASE_M, -0.3),
            (LAMP_BASE_M, 0.12),
            (0.085, 0.2),
            (0.085, 0.5),
            (0.05, 0.58),
            (0.064, 0.64),
            (0.04, 0.71),
            (0.03, 2.08),
            (0.058, 2.13),
            (0.032, 2.19),
            (0.115, 2.28),
            (0.115, 2.32),
            (0., 2.32),
        ];
        lathe(brush, &post, Vec3::ZERO, IRON);
    });
    kit.shape("lamp hood", Iron, |brush| {
        let hood = [
            (0., 2.62),
            (0.185, 2.62),
            (0.185, 2.645),
            (0.075, 2.76),
            (0.075, 2.79),
            (0., 2.79),
        ];
        lathe(brush, &hood, Vec3::ZERO, IRON);
    });
    // Runs along the street, clear of the lane.
    kit.block(
        "ladder rest",
        Iron,
        IRON,
        Vec3::Y * 2.02,
        Vec3::new(0.026, 0.026, 0.36),
    );
    kit.shape("lantern bars", Iron, |brush| {
        for i in 0..6 {
            let (sin, cos) = (TAU * i as f32 / 6.).sin_cos();
            let [foot, head] =
                [(0.108, 2.31), (0.156, 2.63)].map(|(r, y)| Vec3::new(r * sin, y, r * cos));
            let pose = Transform::from_translation((foot + head) / 2.)
                .with_rotation(Quat::from_rotation_arc(Vec3::Y, (head - foot).normalize()));
            let size = Vec3::new(0.018, foot.distance(head), 0.018);
            cuboid(brush, pose, size, IRON);
        }
    });
    let collar = [(0., 0.96), (0.052, 0.96), (0.052, 1.), (0., 1.)];
    let finial = [(0., 2.78), (0.035, 2.78), (0.042, 2.83), (0., 2.9)];
    kit.shape("lamp trim", Iron, |brush| {
        for profile in [&collar, &finial] {
            lathe(brush, profile, Vec3::ZERO, TRIM);
        }
    });
    kit.shape("lamp glass", Glass, |brush| {
        let pane = [(0., 2.315), (0.098, 2.315), (0.146, 2.625), (0., 2.625)];
        // The material holds the paper colour.
        lathe(brush, &pane, Vec3::ZERO, 0xffffff);
    });
}

// A blade sign: the cloth hangs in the plane of the bracket and the wall normal.
// Its wooden arm shares the cloth's material, so the whole prop is one entity.
fn banner(kit: &mut Kit) {
    for (y, z, height, depth, rgb) in [
        (BRACKET_M, 0.29, 0.05, 0.6, WOOD),
        (BRACKET_M - 0.08, 0.02, 0.42, 0.06, WOOD),
        (BRACKET_M, 0.6, 0.08, 0.03, TRIM),
    ] {
        kit.block(
            "banner bracket",
            Finish::Timber,
            rgb,
            Vec3::new(0., y, z),
            Vec3::new(0.05, height, depth),
        );
    }
    let (near, far, top) = (-0.13, -0.53, BRACKET_M - 0.015);
    let middle = (near + far) / 2.;
    // A gold sheet shows as piping around the cloth laid over both its faces.
    for (inset, half, notch, rgb) in [(0., 0.009, 0.2, TRIM), (0.035, 0.013, 0.24, CURTAINS[0])] {
        // From the notch of the swallowtail. The turn below sends -X outward.
        let outline = [
            (middle, HEM_M + notch),
            (near - inset, HEM_M + 2. * inset),
            (near - inset, top - inset),
            (far + inset, top - inset),
            (far + inset, HEM_M + 2. * inset),
        ]
        .map(Vec2::from);
        let pose = Transform::from_rotation(Quat::from_rotation_y(FRAC_PI_2));
        kit.shape("banner cloth", Finish::Timber, |brush| {
            extrude(
                brush,
                &outline,
                &fan(outline.len()),
                [-half, half],
                pose,
                |_| rgb,
            );
        });
    }
    let badge = Transform::from_xyz(0., HEM_M + 0.8, -middle)
        .with_rotation(Quat::from_rotation_x(FRAC_PI_4));
    kit.shape("banner badge", Finish::Timber, |brush| {
        cuboid(brush, badge, Vec3::new(0.034, 0.16, 0.16), TRIM);
    });
}

// Stone and leaves share the plaster sheet, which keeps the pair to one entity.
fn planters(kit: &mut Kit) {
    use Finish::Plaster;
    const URN: [(f32, f32); 10] = [
        (0., 0.06),
        (0.13, 0.06),
        (0.075, 0.16),
        (0.13, 0.25),
        (0.18, 0.44),
        (0.2, 0.46),
        (0.2, 0.52),
        (0.16, 0.52),
        (0.15, 0.48),
        (0., 0.48),
    ];
    for side in [-1., 1.] {
        let foot = Vec3::new(side * PLANTER_M.x, 0., PLANTER_M.y);
        kit.block(
            "planter foot",
            Plaster,
            STONES[0],
            foot - Vec3::Y * 0.02,
            Vec3::new(0.32, 0.2, 0.32),
        );
        kit.shape("planter urn", Plaster, |brush| {
            lathe(brush, &URN, foot, STONES[0]);
        });
        let blooms = posy().translated_by(foot + Vec3::Y * 0.47);
        kit.add("planter blooms", Plaster, blooms);
    }
}

type Spot = [i32; 2];

/// Lamp candidates in whole X/Z millimetres with the yaw of their street.
/// Houses in one row share spots, and the set drops the repeats.
fn lamp_spots(valley: &Valley, region: &Region) -> Vec<(Spot, f32)> {
    let mut spots = BTreeSet::new();
    for road in &region.settlement.roads {
        let [w, d] = road.size_xz_mm;
        let [road_x, _, road_z] = road.centre.0;
        for house in &valley.houses {
            let [x, _, z] = house.base.0;
            for step in LAMP_ALONG_MM {
                for side in [-LAMP_OFFSET_MM, LAMP_OFFSET_MM] {
                    spots.insert(if d > w {
                        ([road_x + side, z + step], false)
                    } else {
                        ([x + step, road_z + side], true)
                    });
                }
            }
        }
    }
    spots
        .into_iter()
        .map(|(at, turned)| (at, if turned { FRAC_PI_2 } else { 0. }))
        .collect()
}

/// Orders spots by distance from the plaza, then by coordinate.
fn nearest_first<T>(hub: Spot, mut spots: Vec<(Spot, T)>) -> impl Iterator<Item = (Spot, T)> {
    spots.sort_by_key(|&(at, _)| {
        let [x, z] = [0, 1].map(|axis| i64::from(at[axis] - hub[axis]));
        (x * x + z * z, at)
    });
    spots.into_iter()
}

fn lamps(valley: &Valley, region: &Region, hub: Spot) -> Vec<Prop> {
    let centre = Vec3::from_array(region.settlement.centre.metres());
    let mut lamps_at: Vec<Vec2> = lamp_sites(valley, centre)
        .iter()
        .map(|(at, _)| at.xz())
        .collect();
    let trees_at: Vec<Vec2> = verge(valley, region)
        .iter()
        .filter(|plant| plant.tree)
        .map(|plant| plant.at.xz())
        .collect();
    let mut lamps = vec![];
    for ([x, z], yaw) in nearest_first(hub, lamp_spots(valley, region)) {
        let xz = Vec2::new(x as f32, z as f32) / 1000.;
        let near = |others: &[Vec2], gap: f32| others.iter().any(|p| p.distance(xz) < gap);
        if paved(region, xz, LAMP_BASE_M)
            || !valley.clear(xz)
            || near(&lamps_at, LAMP_GAP_M)
            || near(&trees_at, TREE_GAP_M)
        {
            continue;
        }
        lamps_at.push(xz);
        lamps.push(Prop {
            kind: PropKind::Lamp,
            at: valley.point(xz),
            yaw,
        });
    }
    lamps
}

/// Side walls of two-storey houses that face a north-south street. Lower
/// walls leave too little room between head height and the cornice.
fn banner_spots(valley: &Valley, region: &Region) -> Vec<(Spot, (f32, i32))> {
    let mut spots = vec![];
    for house in valley.houses.iter().filter(|house| two_storeys(house)) {
        let [x, y, z] = house.base.0;
        for side in [-1, 1] {
            let faces_street = region.settlement.roads.iter().any(|road| {
                let [w, d] = road.size_xz_mm;
                let gap = (road.centre.0[0] - x) * side;
                d > w && (1..FRONTAGE_MM).contains(&gap)
            });
            if faces_street {
                let wall = x + side * house.size_mm[0] as i32 / 2;
                let yaw = side as f32 * FRAC_PI_2;
                spots.push(([wall, z + BANNER_ALONG_MM], (yaw, y)));
            }
        }
    }
    spots
}

/// Furnishes the streets from the plaza outward until the entity budget is
/// spent. The houses must already be in `valley`.
pub(crate) fn dress(valley: &Valley, region: &Region) -> Vec<Prop> {
    let [x, _, z] = region.settlement.centre.0;
    let hub = [x, z];
    let on_wall = |kind, spots| -> Vec<Prop> {
        nearest_first(hub, spots)
            .map(|([x, z], (yaw, y))| Prop {
                kind,
                at: Vec3::new(x as f32, y as f32, z as f32) / 1000.,
                yaw,
            })
            .collect()
    };
    let doors = valley.houses.iter().map(|house| {
        let [x, y, z] = house.base.0;
        ([x, z + house.size_mm[2] as i32 / 2], (0., y))
    });
    let mut queues = [
        (PropKind::Lamp, lamps(valley, region, hub)),
        (
            PropKind::Banner,
            on_wall(PropKind::Banner, banner_spots(valley, region)),
        ),
        (
            PropKind::Planter,
            on_wall(PropKind::Planter, doors.collect()),
        ),
    ]
    .map(|(kind, props)| (kind, props.into_iter()));
    let mut next = |wanted| {
        let (_, queue) = queues.iter_mut().find(|(kind, _)| *kind == wanted)?;
        queue.next()
    };
    let mut budget = ENTITIES.saturating_sub(valley.houses.len() * Finish::ALL.len());
    let mut props = vec![];
    loop {
        let before = props.len();
        for kind in CYCLE {
            if budget >= kind.entities()
                && let Some(prop) = next(kind)
            {
                budget -= kind.entities();
                props.push(prop);
            }
        }
        if props.len() == before {
            return props;
        }
    }
}

/// Light centres for the lamps nearest the plaza.
pub(crate) fn lights(props: &[Prop]) -> impl Iterator<Item = Vec3> {
    props
        .iter()
        .filter(|prop| prop.kind == PropKind::Lamp)
        .take(LIGHTS)
        .map(|prop| prop.at + Vec3::Y * LANTERN_M)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::{
        EAVE_M, Facade,
        tests::{HEAD_ROOM_M, TOLERANCE_M, bundles, vectors, volume},
    };
    use bevy_symbios_ground::HeightMap;
    use elnath_sim::Simulation;

    const PLACE_GAP_M: f32 = 0.6;
    const HALF_DOOR_M: f32 = 0.66;
    const HALF_STEPS_M: f32 = 0.775;
    const LANE_HALF_M: f32 = 1.5;

    fn settled(region: &Region) -> Valley {
        let side = usize::from(region.side);
        let mut ground = HeightMap::new(side, side, region.spacing_mm as f32 / 1000.);
        for (dst, mm) in ground.data_mut().iter_mut().zip(&region.heights_mm) {
            *dst = *mm as f32 / 1000.;
        }
        Valley {
            id: region.id,
            ground,
            houses: region.settlement.buildings.clone(),
        }
    }

    fn points(kind: PropKind) -> Vec<Vec3> {
        kind.model()
            .iter()
            .flat_map(|part| vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION))
            .collect()
    }

    fn range(points: &[Vec3], axis: impl Fn(&Vec3) -> f32) -> [f32; 2] {
        points
            .iter()
            .map(axis)
            .fold([f32::MAX, f32::MIN], |[lo, hi], v| [lo.min(v), hi.max(v)])
    }

    #[test]
    fn street_models_are_closed_and_hold_their_dimensions() {
        for kind in PropKind::ALL {
            let model = kind.model();
            assert_eq!(model.len(), kind.entities(), "{kind:?}");
            for part in &model {
                assert!(volume(&part.mesh).unwrap() > 0., "{kind:?}");
                for normal in vectors(&part.mesh, Mesh::ATTRIBUTE_NORMAL) {
                    assert!(normal.is_normalized(), "{kind:?} {normal}");
                }
            }
            let triangles: usize = model.iter().map(|p| p.mesh.count_vertices() / 3).sum();
            println!("{kind:?}: {triangles} triangles");
            assert!(triangles <= 2000, "{kind:?} {triangles}");
        }

        let lamp = points(PropKind::Lamp);
        assert!((range(&lamp, |p| p.y)[1] - 2.9).abs() < TOLERANCE_M);
        for p in &lamp {
            if p.y <= 0.2 {
                assert!(p.xz().length() <= 0.12 + TOLERANCE_M, "{p}");
            }
            // Between the lane edge below head height and the eave above it.
            assert!(p.x.abs() < 0.225, "{p}");
            assert!(p.y >= HEAD_ROOM_M || p.x.abs() < 0.15, "{p}");
        }

        let banner = points(PropKind::Banner);
        assert!(range(&banner, |p| p.y)[0] >= HEAD_ROOM_M);
        assert!(range(&banner, |p| p.z)[1] <= EAVE_M);

        let planter = points(PropKind::Planter);
        assert!(range(&planter, |p| p.x.abs())[0] >= HALF_STEPS_M.max(HALF_DOOR_M));
        assert!(range(&planter, |p| p.z)[0] > 0.13);
    }

    #[test]
    fn banners_swing_downwind_and_stay_clear() {
        let model = points(PropKind::Banner);
        let hem = Vec3::new(0., HEM_M, 0.33);
        for yaw in [-FRAC_PI_2, 0., 0.7, FRAC_PI_2] {
            let prop = Prop {
                kind: PropKind::Banner,
                at: Vec3::new(12., 3., -7.),
                yaw,
            };
            let rest = prop.pose();
            let to_rest = rest.to_matrix().inverse();
            let banner = Banner(rest);
            assert!(
                banner
                    .swung(Vec3::ZERO, 0.4)
                    .transform_point(hem)
                    .abs_diff_eq(rest.transform_point(hem), 1e-5)
            );
            for angle in 0..16 {
                let air = Quat::from_rotation_y(angle as f32 * TAU / 16.) * Vec3::X;
                for speed in [0.5, 2.6, 6.5, 10., 1e6] {
                    for tick in 0..24 {
                        let pose = banner.swung(air * speed, tick as f32 / 16.);
                        assert!(pose.is_finite());
                        let turn = pose.rotation.angle_between(rest.rotation);
                        assert!(turn <= MAX_SWAY_RAD + 1e-4, "{turn}");
                        for &p in &model {
                            let local = to_rest.transform_point3(pose.transform_point(p));
                            assert!(local.y >= HEAD_ROOM_M, "{local}");
                            assert!((local.z - p.z).abs() < 1e-4, "{local}");
                        }
                    }
                }
            }
            // Averaged over one flutter, the hem moves with the wind.
            for side in [-1., 1.] {
                let air = rest.rotation * Vec3::X * side * 6.5;
                let drift: f32 = (0..24)
                    .map(|i| {
                        let pose = banner.swung(air, i as f32 / 16.);
                        (pose.transform_point(hem) - rest.transform_point(hem)).dot(air)
                    })
                    .sum();
                assert!(drift > 0., "{yaw} {side}");
            }
        }
    }

    #[test]
    fn a_full_swing_misses_the_side_walls() {
        // The cloth, its piping and a full swing either way.
        let cloth = points(PropKind::Banner)
            .into_iter()
            .filter(|p| p.y < BRACKET_M - 0.02 && p.z > 0.1)
            .collect::<Vec<_>>();
        let near = range(&cloth, |p| p.z)[0];
        let reach = (BRACKET_M - HEM_M) * MAX_SWAY_RAD.sin() + 0.02;
        let mut walls = 0;
        for bundle in bundles() {
            let houses = &bundle.region.settlement.buildings;
            for house in houses.iter().filter(|house| two_storeys(house)) {
                walls += 2;
                let half = house.size_mm[0] as f32 / 2000.;
                for part in Facade::build(house).near {
                    let vertices = vectors(&part.mesh, Mesh::ATTRIBUTE_POSITION);
                    for face in vertices.as_chunks::<3>().0 {
                        // Bounds of each triangle, folded onto one side wall.
                        let [low, high] = range(face, |p| p.y);
                        let [back, front] = range(face, |p| p.z - BANNER_ALONG_MM as f32 / 1000.);
                        let out = range(face, |p| p.x.abs() - half)[1];
                        let level = low < BRACKET_M - 0.1 && high > HEM_M;
                        let beside = back < reach && front > -reach;
                        assert!(
                            !(level && beside) || out < near,
                            "{} {face:?} {out}",
                            part.name
                        );
                    }
                }
            }
        }
        assert!(walls > 0);
        println!("{walls} side walls clear a {near:.3} m gap");
    }

    #[test]
    fn street_props_keep_routes_clear() {
        let models = PropKind::ALL.map(points);
        let mut largest = [0; 5];
        let mut full_town = 0;
        for bundle in bundles() {
            let region = &bundle.region;
            let valley = settled(region);
            let props = dress(&valley, region);
            assert_eq!(props, dress(&valley, region));
            if valley.houses.is_empty() {
                assert!(props.is_empty());
                continue;
            }
            let sim = Simulation::new(bundle, 1).unwrap();
            let metres = |[x, z]: [i32; 2]| Vec2::new(x as f32, z as f32) / 1000.;
            let slots = 0..sim.residents().len();
            let doorsteps: Vec<_> = slots
                .clone()
                .map(|slot| metres(sim.doorstep(slot).unwrap()))
                .collect();
            let work: Vec<_> = slots
                .flat_map(|slot| [sim.bench(slot).unwrap(), sim.plot(slot).unwrap()])
                .map(metres)
                .collect();
            assert_eq!(doorsteps.len(), valley.houses.len());

            for prop in &props {
                let seed = region.id.seed;
                let pose = prop.pose();
                let model = &models[PropKind::ALL.iter().position(|k| *k == prop.kind).unwrap()];
                for p in model.iter().map(|&p| pose.transform_point(p)) {
                    let xz = p.xz();
                    // Sample every vertex: each solid is narrower than the gaps.
                    if p.y < prop.at.y + HEAD_ROOM_M {
                        assert!(!paved(region, xz, 0.), "{seed} {prop:?} {p}");
                        for house in &valley.houses {
                            let from = (xz - Vec3::from_array(house.base.metres()).xz()).abs();
                            let half =
                                Vec2::new(house.size_mm[0] as f32, house.size_mm[2] as f32) / 2000.;
                            assert!(from.cmpgt(half).any(), "{seed} {prop:?} {p}");
                        }
                    }
                    let exempt = prop.kind == PropKind::Planter;
                    for place in work.iter().chain(doorsteps.iter().filter(|_| !exempt)) {
                        let gap = place.distance(xz);
                        assert!(gap >= PLACE_GAP_M, "{seed} {prop:?} {gap}");
                    }
                    // Nobody's door width is blocked out to the lane.
                    for house in &valley.houses {
                        let [x, _, z] = house.base.metres();
                        let front = z + house.size_mm[2] as f32 / 2000.;
                        let ahead = (front..front + LANE_HALF_M).contains(&xz.y);
                        assert!(
                            !ahead || (xz.x - x).abs() >= HALF_DOOR_M,
                            "{seed} {prop:?} {p}"
                        );
                    }
                }
            }

            let count = |kind| props.iter().filter(|prop| prop.kind == kind).count();
            let [lamps, banners, planters] = PropKind::ALL.map(count);
            assert!(lamps > 0 && banners > 0 && planters > 0);
            let lit: Vec<_> = lights(&props).collect();
            assert_eq!(lit.len(), lamps.min(LIGHTS));
            let hub = Vec3::from_array(region.settlement.centre.metres()).xz();
            let reach = |p: &Vec3| p.xz().distance(hub);
            assert!(lit.is_sorted_by(|a, b| reach(a) <= reach(b) + TOLERANCE_M));

            let props_used: usize = props.iter().map(|prop| prop.kind.entities()).sum();
            // Every house counts its larger set, and only one set is in range.
            let houses_used: usize = valley
                .houses
                .iter()
                .map(|house| {
                    let Facade { near, far } = Facade::build(house);
                    near.len().max(far.len())
                })
                .sum();
            assert!(houses_used + props_used <= 120);
            let lots = valley.houses.len();
            if lots == 16 {
                full_town += 1;
                assert_eq!([lamps, banners, planters], [8, 4, 4]);
            }
            println!(
                "seed {}: {lots} lots, {lamps} lamps, {banners} banners, {planters} planter pairs, {houses_used} + {props_used} entities",
                region.id.seed
            );
            for (max, value) in largest.iter_mut().zip([
                lamps,
                banners,
                planters,
                props_used,
                houses_used + props_used,
            ]) {
                *max = value.max(*max);
            }
        }
        assert!(full_town > 0);
        println!("largest lamps, banners, planter pairs, props, total: {largest:?}");
    }
}
