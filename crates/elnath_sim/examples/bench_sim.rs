//! cargo run --release -p elnath_sim --example bench_sim -- --actors 32 --npcs 64 --ticks 300
use elnath_sim::*;
use std::{env, time::Instant};

fn population(count: usize) -> WorldBundle {
    let id = RegionId {
        seed: 42,
        x: 0,
        z: 0,
    };
    let centre = PositionMm([32_000, 0, 32_000]);
    let buildings = (0..count)
        .map(|i| {
            // Include visitors from other lots when the population exceeds 256.
            let lot = LotId {
                region: RegionId {
                    x: (i / 256) as i32,
                    ..id
                },
                slot: i as u8,
            };
            let base = PositionMm([
                8_000 + (i % 25) as i32 * 2_000,
                0,
                8_000 + (i / 25 % 25) as i32 * 2_000,
            ]);
            Building {
                id: lot,
                base,
                kind: BuildingKind::Cottage,
                size_mm: [1_000; 3],
                layers: Vec::new(),
                resident: elnath_core::Resident {
                    npc: Npc {
                        id: NpcId::Resident(lot),
                        personality: [
                            Personality::Patient,
                            Personality::Sociable,
                            Personality::Curious,
                            Personality::Cautious,
                        ][i % 4],
                        background: [
                            Background::HillFarmer,
                            Background::RiverPotter,
                            Background::TravellingSmith,
                        ][i % 3],
                        motivation: [
                            Motivation::TeachAnApprentice,
                            Motivation::FeedNeighbours,
                            Motivation::KeepCrossingSafe,
                        ][i / 3 % 3],
                        memories: vec![Memory::Settled(lot)],
                    },
                    name: format!("Resident {i}"),
                    secondary_trait: Personality::Patient,
                    history: "Valley resident".to_string(),
                    daily_drive: "Keep the settlement thriving".to_string(),
                    home: lot,
                    workplace: lot,
                },
            }
        })
        .collect();
    WorldBundle::new(Region {
        schema: 2,
        generator: 2,
        id,
        side: 33,
        spacing_mm: 2_000,
        water_mm: vec![None; 33 * 33],
        heights_mm: (0..33 * 33)
            .map(|i| ((i % 33) - 16_i32).abs() * 100)
            .collect(),
        biome_weights: vec![[255, 0, 0, 0]; 33 * 33],
        scatter: Vec::new(),
        settlement: Settlement {
            centre,
            plaza: None,
            roads: Vec::new(),
            buildings,
        },
    })
    .unwrap()
}

fn main() -> Result<(), &'static str> {
    let (mut actors, mut npcs, mut ticks) = (16, 32, 120);
    let mut args = env::args().skip(1);
    while let Some(key) = args.next() {
        let value = args
            .next()
            .ok_or("Missing count")?
            .parse::<usize>()
            .map_err(|_| "Expected unsigned count")?;
        match key.as_str() {
            "--actors" => actors = value,
            "--npcs" => npcs = value,
            "--ticks" => ticks = value,
            _ => return Err("Expected --actors, --npcs or --ticks"),
        }
    }
    if !(1..=10_000_000).contains(&ticks) || actors > 1_000_000 || npcs > 1_000_000 {
        return Err("Expected 1..=10000000 ticks and at most 1000000 of each population");
    }
    let mut sim = Simulation::new(&population(npcs), actors)?;
    let mut inputs = vec![RegionIntent::Move([0; 3]); actors];
    let mut latency = Vec::with_capacity(ticks);
    let start = Instant::now();
    for t in 0..ticks {
        let before = Instant::now();
        for (i, input) in inputs.iter_mut().enumerate() {
            let delta = [[120, 0, 0], [0, 0, 120], [-120, 0, 0], [0, 0, -120]][(i + t / 90) % 4];
            *input = RegionIntent::Move(delta);
        }
        sim.step(&inputs)?;
        latency.push(before.elapsed().as_nanos());
    }
    let seconds = start.elapsed().as_secs_f64();
    latency.sort_unstable();
    let us = |p: usize| latency[(ticks * p).div_ceil(100) - 1] as f64 / 1000.0;
    println!(
        "actors={actors} npcs={npcs} ticks={ticks} hz={TICKS_PER_SECOND} wall_s={seconds:.6} ticks_per_sec={:.2} p50_us={:.2} p95_us={:.2} p99_us={:.2} digest={}",
        ticks as f64 / seconds,
        us(50),
        us(95),
        us(99),
        sim.digest().unwrap()
    );
    Ok(())
}
