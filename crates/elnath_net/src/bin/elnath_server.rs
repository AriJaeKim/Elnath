//! Local UDP zone and offline issuer. Omitted key flags default to public fixtures.
use bevy_app::{AppExit, ScheduleRunnerPlugin, Update};
use bevy_ecs::prelude::*;
use elnath_net::{
    DEFAULT_TOKEN_TTL_SECS, Key, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, LoginIssuer,
    NETCODE_TOKEN_EXPIRE_SECS, SeatKey, SeatToken, TICK, ZoneServer,
    commit_worker::{CommitWorker, CommitWorkerConfig},
    load_netcode_key_file, load_seat_key_file,
    pg_store::PgStore,
    server, unix_now,
};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage: elnath_server [--bind 127.0.0.1:5000] [--seed 8] [--max-players 1..256] [--save <path>] [--pg-schema <name>] [--netcode-key-file <path>] [--seat-key-file <path> [--previous-seat-key-file <path>]] [--revoke-client <id>:<not-before-unix-secs>]\n       elnath_server --issue <seat|open> --client-id <u64> [--ttl-secs <n>] [--seat-key-file <path>]\n       elnath_server --issue-connect --addr <127.0.0.1:port> --client-id <u64> [--seat <n>] [--ttl <secs>] [--connect-ttl <1..300>] [--netcode-key-file <path>] [--seat-key-file <path>]";

/// Print one seat or connect token and exit instead of serving.
#[derive(Debug, PartialEq)]
struct Issue {
    seat: Option<u16>,
    client_id: u64,
    ttl_secs: u64,
    connect: Option<(SocketAddrV4, i32)>,
}

#[derive(Debug, PartialEq)]
struct Options {
    bind: SocketAddrV4,
    seed: Option<u64>,
    players: Option<usize>,
    save: Option<PathBuf>,
    /// Checked by `open_pg_world`, whose error explains the rule. The database
    /// URL comes only from the environment.
    pg_schema: Option<String>,
    seat_key: Option<PathBuf>,
    previous_seat_key: Option<PathBuf>,
    revoke_client: Option<(u64, u64)>,
    netcode_key: Option<PathBuf>,
    issue: Option<Issue>,
}

fn path(value: String) -> Option<PathBuf> {
    (!value.is_empty() && !value.starts_with("--")).then(|| value.into())
}

fn parse(mut args: impl Iterator<Item = String>) -> Option<Options> {
    let (mut bind, mut seed, mut players) = (None, None, None);
    let (mut save, mut pg_schema, mut seat_key) = (None, None, None);
    let (mut previous_seat_key, mut revoke_client) = (None, None);
    let (mut issue, mut client_id, mut ttl) = (None, None, None);
    let (mut netcode_key, mut seat, mut addr, mut connect_ttl) = (None, None, None, None);
    let mut issue_connect = false;
    while let Some(flag) = args.next() {
        if flag == "--issue-connect" && !issue_connect {
            issue_connect = true;
            continue;
        }
        let value = args.next()?;
        match flag.as_str() {
            "--netcode-key-file" if netcode_key.is_none() => netcode_key = Some(path(value)?),
            "--seat" if seat.is_none() => {
                seat = Some(value.parse::<u16>().ok().filter(|&s| s < 256)?)
            }
            "--addr" | "--server-addr" if addr.is_none() => {
                addr = Some(
                    value
                        .parse::<SocketAddrV4>()
                        .ok()
                        .filter(|a| a.ip().is_loopback() && a.port() != 0)?,
                );
            }
            "--connect-ttl" if connect_ttl.is_none() => connect_ttl = Some(value.parse().ok()?),
            "--save" if save.is_none() => save = Some(path(value)?),
            "--pg-schema" if pg_schema.is_none() => pg_schema = Some(value),
            "--seat-key-file" if seat_key.is_none() => seat_key = Some(path(value)?),
            "--previous-seat-key-file" if previous_seat_key.is_none() => {
                previous_seat_key = Some(path(value)?)
            }
            "--revoke-client" if revoke_client.is_none() => {
                let (id, cutoff) = value.split_once(':')?;
                revoke_client = Some((id.parse().ok()?, cutoff.parse().ok()?));
            }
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
            "--ttl-secs" | "--ttl" if ttl.is_none() => {
                ttl = Some(value.parse().ok().filter(|&t| t > 0)?)
            }
            _ => return None,
        }
    }
    // Never implicitly trust the public fixture alongside a previous private key.
    if previous_seat_key.is_some() && seat_key.is_none() {
        return None;
    }
    let connect = if issue_connect {
        if issue.is_some() {
            return None;
        }
        issue = Some(seat);
        Some((addr?, connect_ttl.unwrap_or(NETCODE_TOKEN_EXPIRE_SECS)))
    } else {
        if seat.is_some()
            || addr.is_some()
            || connect_ttl.is_some()
            || (issue.is_some() && netcode_key.is_some())
        {
            return None;
        }
        None
    };
    let issue = if let Some(seat) = issue {
        // Issuing serves nothing, so serving options would be ignored.
        if bind.is_some()
            || seed.is_some()
            || players.is_some()
            || save.is_some()
            || pg_schema.is_some()
            || previous_seat_key.is_some()
            || revoke_client.is_some()
        {
            return None;
        }
        Some(Issue {
            seat,
            client_id: client_id?,
            ttl_secs: ttl.unwrap_or(DEFAULT_TOKEN_TTL_SECS),
            connect,
        })
    } else {
        if client_id.is_some() || ttl.is_some() {
            return None;
        }
        None
    };
    let bind = bind.unwrap_or_else(|| SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 5000));
    (bind.ip().is_loopback() && bind.port() != 0 && (1..=256).contains(&players.unwrap_or(8)))
        .then_some(Options {
            bind,
            seed,
            save,
            pg_schema,
            players,
            seat_key,
            previous_seat_key,
            revoke_client,
            netcode_key,
            issue,
        })
}

fn read_seat_key(path: Option<&Path>) -> Result<SeatKey, String> {
    let Some(path) = path else {
        return Ok(LOOPBACK_SEAT_KEY);
    };
    let key =
        load_seat_key_file(path).map_err(|e| format!("Seat key file {}: {e}", path.display()))?;
    if key == LOOPBACK_SEAT_KEY {
        return Err(format!(
            "Seat key {} is the public loopback fixture",
            path.display()
        ));
    }
    Ok(key)
}

/// Name the key source without printing the key.
fn key_source(public: bool) -> &'static str {
    if public { "public-loopback" } else { "private" }
}

fn read_netcode_key(path: Option<&Path>) -> Result<Key, String> {
    path.map_or(Ok(LOOPBACK_KEY), load_netcode_key_file)
}

fn admission_summary(options: &Options, has_previous: bool) -> String {
    let source = if options.seat_key.is_some() {
        "private key file"
    } else {
        "public loopback key"
    };
    format!(
        "seat tokens: {source}, previous_keys={}, client_cutoffs={}",
        usize::from(has_previous),
        usize::from(options.revoke_client.is_some())
    )
}

fn serving_app(
    atlas: elnath_sim::Atlas,
    primary: SeatKey,
    options: &Options,
) -> Result<bevy_app::App, Box<dyn std::error::Error>> {
    let initial = match options.previous_seat_key.as_deref() {
        Some(path) => read_seat_key(Some(path))?,
        None => primary,
    };
    let has_previous = initial != primary;
    let key = read_netcode_key(options.netcode_key.as_deref())?;
    let mut app = server(atlas, key, initial, Some(options.bind.into()));
    // Configure admission before the first update can process any links.
    if has_previous {
        app.world_mut()
            .resource_mut::<ZoneServer>()
            .rotate_seat_key(primary, true);
    }
    if let Some((id, cutoff)) = options.revoke_client {
        app.world_mut()
            .resource_mut::<ZoneServer>()
            .revoke_client(id, cutoff)?;
    }
    let atlas = app.world().resource::<ZoneServer>().atlas();
    println!(
        "Elnath UDP {}, seed {}, {} seats, 60 Hz, netcode: {}, {}",
        options.bind,
        atlas.seed(),
        atlas.actors(),
        if options.netcode_key.is_some() {
            "private key file"
        } else {
            "public loopback key"
        },
        admission_summary(options, has_previous)
    );
    Ok(app)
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

/// Returns the store for the commit worker and how many repairs it holds.
fn open_pg_world(schema: &str) -> Result<(PgStore, usize), String> {
    let (store, recorded) = elnath_net::open_pg_world(schema).map_err(|error| error.to_string())?;
    let repairs = recorded.bridges.len();
    println!(
        "PostgreSQL world {schema} is ready with {repairs} recorded repairs. \
         This server commits its repair there. Only --save keeps the zone"
    );
    Ok((store, repairs))
}

fn issue_metadata(token: &SeatToken) -> String {
    format!(
        "issued_at={} expires_at={}",
        token.issued_at, token.expires_at
    )
}

fn main() -> Result<AppExit, Box<dyn std::error::Error>> {
    let options = parse(std::env::args().skip(1)).ok_or(USAGE)?;
    let seats = read_seat_key(options.seat_key.as_deref())?;
    let (seed, players) = (options.seed, options.players);
    if let Some(Issue {
        seat,
        client_id,
        ttl_secs,
        connect,
    }) = options.issue
    {
        let issued_at = unix_now();
        if let Some((addr, connect_ttl)) = connect {
            let key = read_netcode_key(options.netcode_key.as_deref())?;
            let issued = LoginIssuer::new(key, seats).issue_connect_token(
                addr.into(),
                seat,
                client_id,
                issued_at,
                ttl_secs,
                connect_ttl,
            )?;
            eprintln!(
                "{} netcode={} seat={}",
                issue_metadata(&issued.seat_token),
                key_source(key == LOOPBACK_KEY),
                key_source(seats == LOOPBACK_SEAT_KEY)
            );
            println!("{}", issued.connect_token_hex);
        } else {
            let token = SeatToken::issue(&seats, seat, client_id, issued_at, ttl_secs)?;
            println!("{}", token.to_hex());
            eprintln!("{}", issue_metadata(&token));
        }
        return Ok(AppExit::Success);
    }
    let pg_world = options
        .pg_schema
        .as_deref()
        .map(open_pg_world)
        .transpose()?;
    let (new_seed, new_players) = (seed.unwrap_or(8), players.unwrap_or(8));
    let (atlas, save) = match &options.save {
        Some(path) => {
            let (atlas, save) = elnath_net::load_zone(path, new_seed, new_players)?;
            (atlas, Some(save))
        }
        None => (elnath_net::load_atlas(None, new_seed, new_players)?, None),
    };
    if !(1..=256).contains(&atlas.actors())
        || players.is_some_and(|n| n != atlas.actors())
        || seed.is_some_and(|s| s != atlas.seed())
    {
        return Err("Atlas seed or player count incompatible with server options".into());
    }
    let road_is_open = atlas.repair().is_some();
    let mut app = serving_app(atlas, seats, &options)?;
    if save.is_some() || pg_world.is_some() {
        app.add_plugins(bevy_app::TerminalCtrlCHandlerPlugin);
    }
    if let Some(save) = save {
        elnath_net::enable_zone_saves(&mut app, save);
    }
    if let Some((store, repairs)) = pg_world {
        if repairs > 0 && !road_is_open {
            eprintln!(
                "The PostgreSQL world holds a repair that this zone does not have. \
                 It will refuse a different one. Check --save and --pg-schema"
            );
        }
        let worker = CommitWorker::spawn(store, CommitWorkerConfig::default())?;
        elnath_net::commit_repairs(&mut app, worker);
    }
    Ok(app
        .add_plugins(ScheduleRunnerPlugin::run_loop(TICK))
        .add_systems(Update, (stop_on_fault, log_metrics, log_refusals))
        .run())
}

#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod common;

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
        // PostgreSQL is opt-in and does not replace the zone checkpoint.
        assert_eq!(options("--save w").unwrap().pg_schema, None);
        let both = options("--pg-schema world_7 --save w").unwrap();
        assert_eq!(both.pg_schema.as_deref(), Some("world_7"));
        assert_eq!(both.save, Some("w".into()));
        assert_eq!(
            options("--seat-key-file seats.key").unwrap().seat_key,
            Some("seats.key".into())
        );
        for bad in [
            "--save",
            "--save a --save b",
            "--pg-schema",
            "--pg-schema a --pg-schema b",
            "--database-url postgres://127.0.0.1/d",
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
    fn issue_metadata_reports_only_unix_timestamps() {
        let token = SeatToken::issue(&LOOPBACK_SEAT_KEY, Some(0), 42, 1_800_000_000, 60).unwrap();
        assert_eq!(
            issue_metadata(&token),
            "issued_at=1800000000 expires_at=1800000060"
        );
    }

    #[test]
    fn issue_mode_needs_a_client_and_excludes_serving_options() {
        let issue = |s: &str| options(s).and_then(|o| o.issue);
        assert_eq!(
            issue("--issue 3 --client-id 42"),
            Some(Issue {
                seat: Some(3),
                client_id: 42,
                connect: None,
                ttl_secs: DEFAULT_TOKEN_TTL_SECS
            })
        );
        assert_eq!(
            issue("--issue open --client-id 7 --ttl-secs 60 --seat-key-file k"),
            Some(Issue {
                seat: None,
                client_id: 7,
                connect: None,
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
            "--issue 0 --client-id 1 --pg-schema w",
            "--issue 0 --client-id 1 --bind 127.0.0.1:5000",
            "--client-id 1",
            "--ttl-secs 60",
        ] {
            assert!(options(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn admission_options_are_serve_only_and_require_explicit_keys_and_cutoffs() {
        let parsed =
            options("--seat-key-file current --previous-seat-key-file old --revoke-client 42:123")
                .unwrap();
        assert_eq!(parsed.previous_seat_key, Some("old".into()));
        assert_eq!(parsed.revoke_client, Some((42, 123)));
        for bad in [
            "--previous-seat-key-file old",
            "--seat-key-file current --previous-seat-key-file old --previous-seat-key-file older",
            "--issue 0 --client-id 1 --seat-key-file current --previous-seat-key-file old",
            "--issue 0 --client-id 1 --revoke-client 1:123",
            "--revoke-client 1",
            "--revoke-client 1:-1",
            "--revoke-client 1:2 --revoke-client 2:3",
        ] {
            assert!(options(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn startup_summary_counts_only_distinct_previous_keys_and_configured_cutoffs() {
        let args =
            options("--seat-key-file current --previous-seat-key-file old --revoke-client 42:123")
                .unwrap();
        assert_eq!(
            admission_summary(&args, true),
            "seat tokens: private key file, previous_keys=1, client_cutoffs=1"
        );
        assert_eq!(
            admission_summary(&args, false),
            "seat tokens: private key file, previous_keys=0, client_cutoffs=1"
        );
        assert_eq!(
            admission_summary(&options("").unwrap(), false),
            "seat tokens: public loopback key, previous_keys=0, client_cutoffs=0"
        );
    }

    #[test]
    fn serving_options_apply_before_the_first_udp_handshake() {
        use common::udp::{Udp, free_port};
        use elnath_net::{PeerId, Refusal};

        let port = free_port();
        let now = unix_now();
        let path = std::env::temp_dir().join(format!("elnath-previous-{}.key", std::process::id()));
        let args = parse(
            [
                "--bind".into(),
                format!("127.0.0.1:{port}"),
                "--seat-key-file".into(),
                "current".into(),
                "--previous-seat-key-file".into(),
                path.to_str().unwrap().into(),
                "--revoke-client".into(),
                format!("42:{now}"),
            ]
            .into_iter(),
        )
        .unwrap();
        let primary = [7; 32];
        std::fs::write(&path, fixture_hex()).unwrap();
        let error = serving_app(common::hamlet(2), primary, &args)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("public loopback fixture"));
        assert!(error.contains(path.to_str().unwrap()));
        assert!(!error.contains(&fixture_hex()));
        std::fs::write(&path, "ab".repeat(32)).unwrap();
        let app = serving_app(common::hamlet(2), primary, &args);
        std::fs::remove_file(path).unwrap();
        let mut udp = Udp::from_app(app.unwrap(), port, LOOPBACK_KEY);
        let token = |key, seat, id| {
            SeatToken::issue(&key, Some(seat), id, now - 1, 3600)
                .unwrap()
                .to_hex()
        };
        udp.join(&token([0xab; 32], 0, 42));
        udp.until("client cutoff", |net| net.zone().refused() == 1);
        assert_eq!(
            udp.zone().refusals().last(),
            Some(&(PeerId::Netcode(42), Refusal::Revoked))
        );
        for (key, seat, id) in [([0xab; 32], 0, 43), (primary, 1, 44)] {
            let who = udp.join(&token(key, seat, id));
            udp.until("seat", |net| net.seated(who).is_some());
            assert_eq!(
                udp.zone().slot(PeerId::Netcode(id)),
                Some(usize::from(seat))
            );
        }
    }

    fn fixture_hex() -> String {
        LOOPBACK_SEAT_KEY
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[test]
    fn connect_issuance_requires_an_address_and_client_and_excludes_serving() {
        let args = "--issue-connect --server-addr 127.0.0.1:5000 --client-id 42";
        let issue = options(args).unwrap().issue.unwrap();
        assert_eq!(issue.seat, None);
        assert_eq!(
            issue.connect,
            Some(("127.0.0.1:5000".parse().unwrap(), NETCODE_TOKEN_EXPIRE_SECS))
        );
        assert_eq!(
            options("--netcode-key-file k").unwrap().netcode_key,
            Some("k".into())
        );
        for bad in [
            "--issue-connect --client-id 7",
            "--issue-connect --addr 127.0.0.1:5000",
            "--issue-connect --addr 0.0.0.0:5000 --client-id 7",
            "--issue-connect --addr 127.0.0.1:0 --client-id 7",
            "--netcode-key-file a --netcode-key-file b",
            "--netcode-key-file",
            "--seat 1",
            "--connect-ttl 2",
        ] {
            assert!(options(bad).is_none(), "{bad}");
        }
        for flag in [
            "--issue-connect",
            "--issue open",
            "--bind 127.0.0.1:5000",
            "--save w",
            "--seat 256",
            "--addr 127.0.0.1:5001",
            "--ttl 0",
            "--seat-key-file k --previous-seat-key-file o",
            "--revoke-client 1:123",
        ] {
            assert!(options(&format!("{args} {flag}")).is_none(), "{flag}");
        }
    }

    #[test]
    fn seat_key_files_hold_64_hex_digits() {
        let dir = std::env::temp_dir();
        let good = dir.join(format!("elnath-seat-key-{}.txt", std::process::id()));
        std::fs::write(&good, format!("{}\n", "ab".repeat(32))).unwrap();
        assert_eq!(read_seat_key(Some(&good)).unwrap(), [0xab; 32]);
        for (contents, reason) in [
            ("invalid-file-content".to_owned(), "64 hex digits"),
            (fixture_hex(), "public loopback fixture"),
        ] {
            std::fs::write(&good, &contents).unwrap();
            let error = read_seat_key(Some(&good)).unwrap_err().to_string();
            assert!(error.contains(good.to_str().unwrap()));
            assert!(error.contains(reason));
            assert!(!error.contains(&contents));
        }
        // Valid hex followed by padding must fail on size, not be trimmed.
        std::fs::write(&good, format!("{}{}", "ab".repeat(32), " ".repeat(4096))).unwrap();
        assert!(
            read_seat_key(Some(&good))
                .unwrap_err()
                .contains("too large")
        );
        std::fs::remove_file(&good).unwrap();
        assert!(read_seat_key(Some(&good)).is_err());
        assert_eq!(read_seat_key(None).unwrap(), LOOPBACK_SEAT_KEY);
    }
}
