//! Local development server. Manual netcode tokens are public fixtures.
use bevy_app::{AppExit, ScheduleRunnerPlugin, Update};
use bevy_ecs::prelude::*;
use elnath_core::RegionId;
use elnath_net::{LOOPBACK_KEY, TICK, ZoneServer, server};
use elnath_sim::Simulation;
use std::net::SocketAddrV4;

#[derive(Debug, PartialEq)]
struct Options {
    bind: SocketAddrV4,
    seed: u64,
    players: usize,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Options> {
    let (mut bind, mut seed, mut players) = (None, None, None);
    while let Some(flag) = args.next() {
        let value = args.next()?;
        match flag.as_str() {
            "--bind" if bind.is_none() => bind = Some(value.parse().ok()?),
            "--seed" if seed.is_none() => seed = Some(value.parse().ok()?),
            "--max-players" if players.is_none() => players = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    let bind = bind.unwrap_or_else(|| SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 5000));
    let players = players.unwrap_or(8);
    (bind.ip().is_loopback() && bind.port() != 0 && (1..=256).contains(&players)).then_some(
        Options {
            bind,
            seed: seed.unwrap_or(8),
            players,
        },
    )
}

fn log_metrics(zone: Res<ZoneServer>, mut previous: Local<u64>) {
    let tick = zone.sim().tick();
    if tick.saturating_sub(*previous) >= 5 * u64::from(elnath_core::TICKS_PER_SECOND) {
        *previous = tick;
        let m = zone.metrics();
        println!(
            "tick={tick} clients={} tick_us p50={} p95={} max={} tx_B/s={} rx_B/s={}",
            m.connected_clients,
            m.p50_us,
            m.p95_us,
            m.max_us,
            m.sent_bytes_per_second,
            m.received_bytes_per_second
        );
    }
}

fn stop_on_fault(zone: Res<ZoneServer>, mut exit: MessageWriter<AppExit>) {
    if let Some(error) = zone.fault() {
        eprintln!("Zone stopped at tick {}: {error}", zone.sim().tick());
        exit.write(AppExit::error());
    }
}

fn main() -> Result<AppExit, Box<dyn std::error::Error>> {
    let Options {
        bind,
        seed,
        players,
    } = parse(std::env::args().skip(1))
        .ok_or("Usage: elnath_server [--bind 127.0.0.1:5000] [--seed 8] [--max-players 1..256]")?;
    let region = RegionId { seed, x: 0, z: 0 };
    let bundle = elnath_worldgen::generate(region)?;
    let mut app = server(
        Simulation::new(&bundle, players)?,
        LOOPBACK_KEY,
        Some(bind.into()),
    );
    app.world_mut()
        .resource_mut::<ZoneServer>()
        .set_region(region);
    println!("Elnath UDP {bind}, seed {seed}, {players} seats, 60 Hz");
    Ok(app
        .add_plugins(ScheduleRunnerPlugin::run_loop(TICK))
        .add_systems(Update, (stop_on_fault, log_metrics))
        .run())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_only_and_bounded() {
        let options = |s: &str| parse(s.split_whitespace().map(str::to_owned));
        assert_eq!(
            options(""),
            options("--bind 127.0.0.1:5000 --seed 8 --max-players 8")
        );
        assert_eq!(options("--seed 42 --max-players 1").unwrap().seed, 42);
        for bad in [
            "--seed",
            "--bind 0.0.0.0:5000",
            "--bind 127.0.0.1:0",
            "--max-players 0",
            "--max-players 257",
            "--seed 0 --seed 3",
        ] {
            assert!(options(bad).is_none());
        }
    }
}
