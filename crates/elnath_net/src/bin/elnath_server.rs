//! Local development server. Netcode tokens use the public loopback key. Seat
//! tokens use the public loopback seat key unless `--seat-key-file` names one.
use bevy_app::{AppExit, ScheduleRunnerPlugin, Update};
use bevy_ecs::prelude::*;
use elnath_net::{
    DEFAULT_TOKEN_TTL_SECS, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, SeatKey, SeatToken, TICK, ZoneServer,
    parse_seat_key, server, unix_now,
};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage: elnath_server [--bind 127.0.0.1:5000] [--seed 8] [--max-players 1..256] [--save <path>] [--revoke <client-id>:<through-unix-seconds>]... [--seat-key-file <path>]\n       elnath_server --issue <seat|open> --client-id <u64> [--ttl-secs <n>] [--seat-key-file <path>]";

/// Print one signed seat token and exit instead of serving.
#[derive(Debug, PartialEq)]
struct Issue {
    seat: Option<u16>,
    client_id: u64,
    ttl_secs: u64,
}

#[derive(Debug, PartialEq)]
struct Options {
    bind: SocketAddrV4,
    seed: Option<u64>,
    players: Option<usize>,
    save: Option<PathBuf>,
    seat_key: Option<PathBuf>,
    issue: Option<Issue>,
    revocations: Vec<(u64, u64)>,
}

fn path(value: String) -> Option<PathBuf> {
    (!value.is_empty() && !value.starts_with("--")).then(|| value.into())
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Options> {
    let (mut bind, mut seed, mut players) = (None, None, None);
    let (mut save, mut seat_key) = (None, None);
    let (mut issue, mut client_id, mut ttl) = (None, None, None);
    let mut revocations = Vec::new();
    while let Some(flag) = args.next() {
        let value = args.next()?;
        match flag.as_str() {
            "--revoke" => {
                let (id, through) = value.split_once(':')?;
                if ![id, through]
                    .into_iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                {
                    return None;
                }
                revocations.push((id.parse().ok()?, through.parse().ok()?));
            }
            "--save" if save.is_none() => save = Some(path(value)?),
            "--seat-key-file" if seat_key.is_none() => seat_key = Some(path(value)?),
            "--bind" if bind.is_none() => bind = Some(value.parse().ok()?),
            "--seed" if seed.is_none() => seed = Some(value.parse().ok()?),
            "--max-players" if players.is_none() => players = Some(value.parse().ok()?),
            "--issue" if issue.is_none() => {
                issue = Some(match value.as_str() {
                    "open" => None,
                    seat => Some(seat.parse::<u16>().ok().filter(|&s| s < 256)?),
                })
            }
            "--client-id" if client_id.is_none() => client_id = Some(value.parse().ok()?),
            "--ttl-secs" if ttl.is_none() => ttl = Some(value.parse().ok().filter(|&t| t > 0)?),
            _ => return None,
        }
    }
    let issue = match issue {
        Some(seat) => {
            // Issuing serves nothing, so serving options would be ignored.
            if bind.is_some()
                || seed.is_some()
                || players.is_some()
                || save.is_some()
                || !revocations.is_empty()
            {
                return None;
            }
            Some(Issue {
                seat,
                client_id: client_id?,
                ttl_secs: ttl.unwrap_or(DEFAULT_TOKEN_TTL_SECS),
            })
        }
        None if client_id.is_some() || ttl.is_some() => return None,
        None => None,
    };
    let bind = bind.unwrap_or_else(|| SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 5000));
    (bind.ip().is_loopback() && bind.port() != 0 && (1..=256).contains(&players.unwrap_or(8)))
        .then_some(Options {
            bind,
            seed,
            save,
            players,
            seat_key,
            issue,
            revocations,
        })
}

fn read_seat_key(path: Option<&Path>) -> Result<SeatKey, Box<dyn std::error::Error>> {
    let Some(path) = path else {
        return Ok(LOOPBACK_SEAT_KEY);
    };
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Could not read seat key {}: {e}", path.display()))?;
    Ok(parse_seat_key(&text)?)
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

fn log_refusals(zone: Res<ZoneServer>, mut logged: Local<u64>) {
    let new = zone.refused() - *logged;
    if new == 0 {
        return;
    }
    let skip = zone.refusals().len().saturating_sub(new as usize);
    for (peer, refusal) in zone.refusals().skip(skip) {
        println!("Refused seat to {peer:?}: {refusal}");
    }
    *logged = zone.refused();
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
        seat_key,
        issue,
        revocations,
    } = parse(std::env::args().skip(1)).ok_or(USAGE)?;
    let seats = read_seat_key(seat_key.as_deref())?;
    if let Some(Issue {
        seat,
        client_id,
        ttl_secs,
    }) = issue
    {
        let token = SeatToken::issue(&seats, seat, client_id, unix_now(), ttl_secs)?;
        println!("{}", token.to_hex());
        return Ok(AppExit::Success);
    }
    let atlas = elnath_net::load_atlas(save.as_deref(), seed.unwrap_or(8), players.unwrap_or(8))?;
    if !(1..=256).contains(&atlas.actors())
        || players.is_some_and(|n| n != atlas.actors())
        || seed.is_some_and(|s| s != atlas.seed())
    {
        return Err("Atlas seed or player count incompatible with server options".into());
    }
    println!(
        "Elnath UDP {bind}, seed {}, {} seats, 60 Hz, seat tokens: {}",
        atlas.seed(),
        atlas.actors(),
        if seat_key.is_some() {
            "private key file"
        } else {
            "public loopback key"
        }
    );
    let mut app = server(atlas, LOOPBACK_KEY, seats, Some(bind.into()));
    for (id, through) in revocations {
        ZoneServer::revoke_through(app.world_mut(), id, through);
    }
    if let Some(path) = save {
        app.add_plugins(bevy_app::TerminalCtrlCHandlerPlugin);
        elnath_net::enable_saves::<ZoneServer>(&mut app, path);
    }
    Ok(app
        .add_plugins(ScheduleRunnerPlugin::run_loop(TICK))
        .add_systems(Update, (stop_on_fault, log_metrics, log_refusals))
        .run())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(s: &str) -> Option<Options> {
        parse(s.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn local_only_and_bounded() {
        assert_eq!(options(""), options("--bind 127.0.0.1:5000"));
        assert_eq!(options("--seed 42 --max-players 1").unwrap().seed, Some(42));
        assert_eq!(
            options("--save world.save").unwrap().save,
            Some("world.save".into())
        );
        assert_eq!(
            options("--seat-key-file seats.key").unwrap().seat_key,
            Some("seats.key".into())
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
            "--seat-key-file",
            "--seat-key-file a --seat-key-file b",
        ] {
            assert!(options(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn revoke_is_repeatable_and_only_for_serving() {
        assert_eq!(
            options("--revoke 42:0 --save world --revoke 9:100")
                .unwrap()
                .revocations,
            [(42, 0), (9, 100)]
        );
        for bad in [
            "--revoke",
            "--revoke 1",
            "--revoke :1",
            "--revoke 1:",
            "--revoke +1:2",
            "--revoke 1:+2",
            "--revoke +1:+2",
            "--revoke 1:２",
            "--revoke 1:-1",
            "--revoke 1:2:3",
            "--revoke 1:18446744073709551616",
            "--revoke 1:2 --issue 0 --client-id 1",
        ] {
            assert!(options(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn issue_mode_needs_a_client_and_excludes_serving_options() {
        let issue = |s: &str| options(s).and_then(|o| o.issue);
        assert_eq!(
            issue("--issue 3 --client-id 42"),
            Some(Issue {
                seat: Some(3),
                client_id: 42,
                ttl_secs: DEFAULT_TOKEN_TTL_SECS
            })
        );
        assert_eq!(
            issue("--issue open --client-id 7 --ttl-secs 60 --seat-key-file k"),
            Some(Issue {
                seat: None,
                client_id: 7,
                ttl_secs: 60
            })
        );
        for bad in [
            "--issue 3",
            "--issue 256 --client-id 1",
            "--issue any --client-id 1",
            "--issue 0 --client-id x",
            "--issue 0 --client-id 1 --ttl-secs 0",
            "--issue 0 --client-id 1 --save w",
            "--issue 0 --client-id 1 --bind 127.0.0.1:5000",
            "--client-id 1",
            "--ttl-secs 60",
        ] {
            assert!(options(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn seat_key_files_hold_64_hex_digits() {
        let dir = std::env::temp_dir();
        let good = dir.join(format!("elnath-seat-key-{}.txt", std::process::id()));
        std::fs::write(&good, format!("{}\n", "ab".repeat(32))).unwrap();
        assert_eq!(read_seat_key(Some(&good)).unwrap(), [0xab; 32]);
        std::fs::write(&good, "ab").unwrap();
        assert!(read_seat_key(Some(&good)).is_err());
        std::fs::remove_file(&good).unwrap();
        assert!(read_seat_key(Some(&good)).is_err());
        assert_eq!(read_seat_key(None).unwrap(), LOOPBACK_SEAT_KEY);
    }
}
