use super::{SIDE, SPACING_MM};
use elnath_core::{
    Background, Building, BuildingKind, LotId, Memory, Motivation, Npc, NpcId, Personality,
    PositionMm, RegionId, Settlement,
};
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
use symbios_ground::derive_tile_seed;
use symbios_shape::{Interpreter, Quat, Scope, Vec3, grammar::parse_statement};

const LOT_STRIDE: usize = 5;
const MARGIN: usize = LOT_STRIDE + 2;

pub fn place(id: RegionId, heights: &[i32]) -> Result<Settlement, Box<dyn std::error::Error>> {
    // Prefer level ground under all nine lots. Row-major order breaks ties.
    let range = MARGIN..SIDE - MARGIN;
    let (cx, cz) = range
        .clone()
        .flat_map(|z| range.clone().map(move |x| (x, z)))
        .min_by_key(|&(x, z)| {
            let rows = (z - MARGIN..=z + MARGIN)
                .map(|row| &heights[row * SIDE + x - MARGIN..=row * SIDE + x + MARGIN]);
            let samples = rows.flatten();
            samples.clone().max().unwrap() - samples.min().unwrap()
        })
        .unwrap();
    let position = |x: usize, z: usize| {
        PositionMm([
            (x as u32 * SPACING_MM) as i32,
            heights[z * SIDE + x],
            (z as u32 * SPACING_MM) as i32,
        ])
    };
    let seed = derive_tile_seed(id.seed, id.x, id.z);
    // Leave space between hot forges. A cottage can border either building.
    let mut sockets = SocketCollection::new();
    let home = sockets.create();
    let forge = sockets.create();
    sockets.add_connection(home, vec![home, forge]);
    let mut models = ModelCollection::<Cartesian2D>::new();
    models.create(SocketsCartesian2D::Mono(home));
    models.create(SocketsCartesian2D::Mono(forge));
    let rules = RulesBuilder::new_cartesian_2d(models, sockets).build()?;
    let mut solver = GeneratorBuilder::new()
        .with_rules(rules)
        .with_grid(CartesianGrid::new_cartesian_2d(3, 3, false, false))
        .with_rng(RngMode::Seeded(seed))
        .with_max_retry_count(2)
        .build()?;
    let (_, grid) = solver.generate_grid()?;

    let mut shapes = Interpreter::new();
    shapes.add_statement(parse_statement(
        r#"Lot --> Extrude(rand(3, 7)) I("house")"#,
    )?)?;
    let mut buildings = Vec::new();
    for slot in 0..9u8 {
        let x = slot % 3;
        let z = slot / 3;
        let lot = LotId { region: id, slot };
        let (kind, background, motivation, width) =
            if grid.get_2d(x.into(), z.into()).model_index == 0 {
                (
                    BuildingKind::Cottage,
                    Background::HillFarmer,
                    Motivation::FeedNeighbours,
                    5.,
                )
            } else {
                (
                    BuildingKind::Forge,
                    Background::TravellingSmith,
                    Motivation::TeachAnApprentice,
                    7.,
                )
            };
        shapes.seed = derive_tile_seed(seed, x.into(), z.into());
        let scope = Scope::new(Vec3::ZERO, Quat::IDENTITY, Vec3::new(width, 0., 6.));
        let model = shapes.derive(scope, "Lot")?;
        let size = model.terminals.first().ok_or("Empty building")?.scope.size;
        let personality = [
            Personality::Patient,
            Personality::Curious,
            Personality::Cautious,
            Personality::Sociable,
        ][(shapes.seed % 4) as usize];
        buildings.push(Building {
            id: lot,
            kind,
            size_mm: size.to_array().map(|m| (m * 1000.).round() as u32),
            base: position(
                cx - LOT_STRIDE + usize::from(x) * LOT_STRIDE,
                cz - LOT_STRIDE + usize::from(z) * LOT_STRIDE,
            ),
            resident: Npc {
                id: NpcId::Resident(lot),
                personality,
                background,
                motivation,
                memories: vec![Memory::Settled(lot)],
            },
        });
    }
    Ok(Settlement {
        centre: position(cx, cz),
        buildings,
    })
}
