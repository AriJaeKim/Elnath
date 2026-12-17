//! Local development server. Manual netcode tokens are public fixtures.
use bevy_app::{AppExit, ScheduleRunnerPlugin, Update};
use bevy_ecs::prelude::*;
use elnath_net::{LOOPBACK_KEY, TICK, ZoneServer, server};
use std::net::SocketAddrV4;
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
struct Options {
    bind: SocketAddrV4,
    seed: Option<u64>,
    players: Option<usize>,
    save: Option<PathBuf>,
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Options> {
    let (mut bind, mut seed, mut players) = (None, None, None);
    let mut save = None;
    while let Some(flag) = args.next() {
        let value = args.next()?;
        match flag.as_str() {
            "--save" if save.is_none() && !value.is_empty() && !value.starts_with("--") => {
                save = Some(value.into())
            }
            "--bind" if bind.is_none() => bind = Some(value.parse().ok()?),
            "--seed" if seed.is_none() => seed = Some(value.parse().ok()?),
            "--max-players" if players.is_none() => players = Some(value.parse().ok()?),
            _ => return None,
        }
    }
    let bind = bind.unwrap_or_else(|| SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 5000));
    (bind.ip().is_loopback() && bind.port() != 0 && (1..=256).contains(&players.unwrap_or(8)))
        .then_some(Options {
            bind,
            seed,
            save,
            players,
        })
}

fn log_metrics(zone: Res<ZoneServer>, mut previous: Local<u64>) {
    let tick = zone.atlas().tick();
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
        eprintln!("Zone stopped at tick {}: {error}", zone.atlas().tick());
        exit.write(AppExit::error());
    }
}

fn main() -> Result<AppExit, Box<dyn std::error::Error>> {
    let Options {
        bind,
        seed,
        players,
        save,
    } = parse(std::env::args().skip(1))
        .ok_or("Usage: elnath_server [--bind 127.0.0.1:5000] [--seed 8] [--max-players 1..256] [--save <path>]")?;
    let atlas = elnath_net::load_atlas(save.as_deref(), seed.unwrap_or(8), players.unwrap_or(8))?;
    if !(1..=256).contains(&atlas.actors())
        || players.is_some_and(|n| n != atlas.actors())
        || seed.is_some_and(|s| s != atlas.seed())
    {
        return Err("Atlas seed or player count incompatible with server options".into());
    }
    println!(
        "Elnath UDP {bind}, seed {}, {} seats, 60 Hz",
        atlas.seed(),
        atlas.actors()
    );
    let mut app = server(atlas, LOOPBACK_KEY, Some(bind.into()));
    if let Some(path) = save {
        app.add_plugins(bevy_app::TerminalCtrlCHandlerPlugin);
        elnath_net::enable_saves::<ZoneServer>(&mut app, path);
    }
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
        assert_eq!(options(""), options("--bind 127.0.0.1:5000"));
        assert_eq!(options("--seed 42 --max-players 1").unwrap().seed, Some(42));
        assert_eq!(
            options("--save world.save").unwrap().save,
            Some("world.save".into())
        );
        for bad in [
            "--save",
            "--save a --save b",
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
