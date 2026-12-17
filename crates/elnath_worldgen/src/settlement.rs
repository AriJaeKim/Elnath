use super::{
    SIDE, SPACING_MM, WATER_MM, position,
    terrain::{HALO, HEIGHT_RANGE_MM, height_mm},
};
use elnath_core::{Building, BuildingKind, BuildingLayer, LotId, Paving, RegionId, Settlement};
use ghx_proc_gen::{
    generator::{
        RngMode,
        builder::GeneratorBuilder,
        model::ModelCollection,
        rules::RulesBuilder,
        socket::{SocketCollection, SocketsCartesian2D},
    },
    ghx_grid::cartesian::{coordinates::Cartesian2D, grid::CartesianGrid},
};
use symbios_ground::{HeightMap, derive_tile_seed};
use symbios_shape::{Interpreter, Quat, Scope, Vec3, grammar::parse_statement};

const LOT_STRIDE: usize = 6;
const APRON: usize = 5;
const MAX_RELIEF_MM: i32 = 4000;
const MIN_DRY_MM: i32 = WATER_MM + 500;

#[derive(Clone, Copy)]
pub struct Site {
    x: usize,
    z: usize,
    y_mm: i32,
    lots: usize,
    radius: usize,
}

impl Site {
    fn distance(self, x: usize, z: usize) -> usize {
        self.x.abs_diff(x).max(self.z.abs_diff(z))
    }

    pub fn contains(self, x: usize, z: usize) -> bool {
        self.distance(x, z) <= self.radius + APRON
    }

    fn find(map: &HeightMap, lots: usize) -> Option<Self> {
        // Half a lot pitch on either side of each street, plus the outer
        // buildings' half-width. Never change a seam or its normal samples.
        let radius = (lots - 1) * LOT_STRIDE / 2 + 2;
        let margin = radius + APRON + 1;
        let mut best = None;
        let mut relief = MAX_RELIEF_MM + 1;
        for z in margin..SIDE - margin {
            'centre: for x in margin..SIDE - margin {
                let mut low = i32::MAX;
                let mut high = i32::MIN;
                for row in z - radius..=z + radius {
                    for col in x - radius..=x + radius {
                        let h = height_mm(map, col, row);
                        low = low.min(h);
                        high = high.max(h);
                        if low < MIN_DRY_MM || high - low >= relief {
                            continue 'centre;
                        }
                    }
                }
                relief = high - low;
                best = Some(Self {
                    x,
                    z,
                    y_mm: low + relief / 2,
                    lots,
                    radius,
                });
            }
        }
        best
    }
}

pub fn grade(map: &mut HeightMap, seed: u64) -> Option<Site> {
    // Try a town or village first. Downsize on rough coasts, leaving wholly
    // unsuitable regions wild instead of reclaiming water or cutting cliffs.
    let largest = if seed.is_multiple_of(3) { 4 } else { 3 };
    let site = (2..=largest).rev().find_map(|lots| Site::find(map, lots))?;
    let extent = site.radius + APRON;
    for z in site.z - extent..=site.z + extent {
        for x in site.x - extent..=site.x + extent {
            let t = site.distance(x, z).saturating_sub(site.radius) as f32 / APRON as f32;
            let weight = t * t * (3. - 2. * t);
            let ground = map.get(x + HALO, z + HALO);
            map.set(
                x + HALO,
                z + HALO,
                ground * weight + site.y_mm as f32 / HEIGHT_RANGE_MM * (1. - weight),
            );
        }
    }
    Some(site)
}

fn layout(n: usize, seed: u64) -> Result<Vec<BuildingKind>, Box<dyn std::error::Error>> {
    let mut sockets = SocketCollection::new();
    let home = sockets.create();
    let forge = sockets.create();
    sockets.add_connection(home, [home, forge]);
    let mut models = ModelCollection::<Cartesian2D>::new();
    models.create(SocketsCartesian2D::Mono(home));
    models.create(SocketsCartesian2D::Mono(forge));
    let rules = RulesBuilder::new_cartesian_2d(models, sockets).build()?;
    // Pin one smithy. Its neighbours must be homes, so both uses are present.
    let mut solver = GeneratorBuilder::new()
        .with_rules(rules)
        .with_grid(CartesianGrid::new_cartesian_2d(
            n as u32, n as u32, false, false,
        ))
        .with_initial_nodes_raw(vec![((seed % (n * n) as u64) as usize, 1)])
        .with_rng(RngMode::Seeded(seed))
        .with_max_retry_count(2)
        .build()?;
    let (_, grid) = solver.generate_grid()?;
    Ok((0..n * n)
        .map(|i| {
            if grid.get_2d((i % n) as u32, (i / n) as u32).model_index == 0 {
                BuildingKind::Cottage
            } else {
                BuildingKind::Forge
            }
        })
        .collect())
}

fn grammar() -> Result<Interpreter, Box<dyn std::error::Error>> {
    let mut shapes = Interpreter::new();
    for statement in [
        "Cottage --> Extrude(rand(4, 6)) Split(Y) { ~1: Dwelling | 1.2: Thatch }",
        "Forge --> Extrude(rand(6, 7)) Split(Y) { 3: Workshop | ~1: Dwelling | 1: Tile }",
        r#"Workshop --> I("smithy")"#,
        r#"Dwelling --> I("timber_home")"#,
        r#"Thatch --> I("thatched_gable")"#,
        r#"Tile --> I("tile_roof")"#,
    ] {
        shapes.add_statement(parse_statement(statement)?)?;
    }
    Ok(shapes)
}

pub fn place(
    id: RegionId,
    seed: u64,
    site: Option<Site>,
    map: &HeightMap,
) -> Result<Settlement, Box<dyn std::error::Error>> {
    let Some(site) = site else {
        let mid = SIDE / 2;
        return Ok(Settlement {
            centre: position(mid, height_mm(map, mid, mid), mid),
            roads: vec![],
            plaza: None,
            buildings: vec![],
        });
    };
    let n = site.lots;
    let kinds = layout(n, seed)?;
    let mut shapes = grammar()?;
    let mut buildings = Vec::new();
    let x0 = site.x - site.radius + 2;
    let z0 = site.z - site.radius + 2;
    let at = |x, z| position(x, site.y_mm, z);
    for (i, &kind) in kinds.iter().enumerate() {
        let x = i % n;
        let z = i / n;
        let lot = LotId {
            region: id,
            slot: i as u8,
        };
        let (rule, width) = match kind {
            BuildingKind::Cottage => ("Cottage", 5.),
            BuildingKind::Forge => ("Forge", 7.),
        };
        shapes.seed = derive_tile_seed(seed, x as i32, z as i32);
        let scope = Scope::new(Vec3::ZERO, Quat::IDENTITY, Vec3::new(width, 0., 6.));
        let mut model = shapes.derive(scope, rule)?;
        model
            .terminals
            .sort_by(|a, b| a.scope.position.y.total_cmp(&b.scope.position.y));
        let layers: Vec<_> = model
            .terminals
            .into_iter()
            .map(|part| BuildingLayer {
                mesh: part.mesh_id,
                height_mm: (part.scope.size.y * 1000.).round() as u32,
            })
            .collect();
        if layers.is_empty() {
            return Err("empty building grammar".into());
        }
        buildings.push(Building {
            id: lot,
            kind,
            size_mm: [
                (width * 1000.) as u32,
                layers.iter().map(|l| l.height_mm).sum(),
                6000,
            ],
            layers,
            base: at(x0 + x * LOT_STRIDE, z0 + z * LOT_STRIDE),
            resident: super::residents::seed_resident(seed, lot, &kinds),
        });
    }
    // Connect every row and column. Widen the busiest intersection into a
    // plaza, preferring the first in row-major order on equal workshop counts.
    let mut roads = vec![];
    let length = 2 * site.radius as u32 * SPACING_MM;
    let street = |i| i * LOT_STRIDE + LOT_STRIDE / 2;
    let mut centre = at(site.x, site.z);
    let mut best = 0;
    for i in 0..n - 1 {
        roads.push(Paving {
            centre: at(x0 + street(i), site.z),
            size_xz_mm: [3000, length],
        });
        roads.push(Paving {
            centre: at(site.x, z0 + street(i)),
            size_xz_mm: [length, 3000],
        });
        for j in 0..n - 1 {
            let k = i * n + j;
            let count = [k, k + 1, k + n, k + n + 1]
                .into_iter()
                .filter(|&s| kinds[s] == BuildingKind::Forge)
                .count();
            if count > best {
                centre = at(x0 + street(j), z0 + street(i));
                best = count;
            }
        }
    }
    Ok(Settlement {
        centre,
        roads,
        plaza: Some(Paving {
            centre,
            size_xz_mm: [4800; 2],
        }),
        buildings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_flooded_and_steep_sites_before_grading() {
        let side = SIDE + 2 * HALO;
        let mut map = HeightMap::new(side, side, 0.1);
        assert!(grade(&mut map, 0).is_none());
        for z in 0..side {
            for x in 0..side {
                map.set(x, z, if x % 2 == 0 { 0.5 } else { 0.8 });
            }
        }
        assert!(grade(&mut map, 0).is_none());
    }
}
