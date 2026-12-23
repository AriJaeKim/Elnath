use RegionIntent::Move;
use elnath_sim::*;

pub const COTTAGE: [i32; 2] = [12_000, 12_000];
pub const FORGE: [i32; 2] = [22_000, 12_000];
pub const COTTAGE_HALF: [i32; 2] = [2_500, 3_000];
pub const FORGE_HALF: [i32; 2] = [3_000, 3_000];

pub fn village(id: RegionId) -> Result<WorldBundle, serde_json::Error> {
    let lot = |slot| LotId { region: id, slot };
    let resident = |slot: u8, name: &str, personality, background| elnath_core::Resident {
        npc: Npc {
            id: NpcId::Resident(lot(slot)),
            personality,
            background,
            motivation: Motivation::TeachAnApprentice,
            memories: vec![Memory::Settled(lot(slot))],
        },
        name: name.to_string(),
        secondary_trait: Personality::Curious,
        history: format!("{name} came over the pass."),
        daily_drive: format!("{name} keeps the kiln warm."),
        home: lot(slot),
        workplace: lot(slot),
    };
    let building = |slot: u8, kind, [x, z]: [i32; 2], [hx, hz]: [i32; 2], resident| Building {
        id: lot(slot),
        base: PositionMm([x, 0, z]),
        kind,
        size_mm: [2 * hx as u32, 3_000, 2 * hz as u32],
        layers: Vec::new(),
        resident,
    };
    let (grass, dirt, rock) = ([255, 0, 0, 0], [0, 255, 0, 0], [0, 0, 255, 0]);
    let row = [grass, dirt, grass, rock, rock];
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 5,
        spacing_mm: 8_000,
        water_mm: vec![None; 25],
        heights_mm: vec![0; 25],
        biome_weights: (0..5).flat_map(|_| row).collect(),
        scatter: Vec::new(),
        settlement: Settlement {
            // Under the cottage roof: players start at the nearest open ground.
            centre: PositionMm([COTTAGE[0], 0, COTTAGE[1]]),
            plaza: None,
            roads: Vec::new(),
            buildings: vec![
                building(
                    0,
                    BuildingKind::Cottage,
                    COTTAGE,
                    COTTAGE_HALF,
                    resident(0, "Ren", Personality::Patient, Background::RiverPotter),
                ),
                building(
                    1,
                    BuildingKind::Forge,
                    FORGE,
                    FORGE_HALF,
                    resident(1, "Mio", Personality::Sociable, Background::TravellingSmith),
                ),
            ],
        },
    })
}

/// One full-speed step of actor 0 toward a point. `None` once within 40 mm.
pub fn toward(sim: &Simulation, [x, z]: [i32; 2]) -> Option<RegionIntent> {
    let [px, _, pz] = sim.actor(0).unwrap().0;
    let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
    // Rounded up, so the step never exceeds one tick of movement.
    let distance = (dx * dx + dz * dz).isqrt() + 1;
    (distance > 40).then(|| {
        let stride = distance.min(i64::from(MM_PER_TICK));
        Move([
            (dx * stride / distance) as i16,
            0,
            (dz * stride / distance) as i16,
        ])
    })
}
