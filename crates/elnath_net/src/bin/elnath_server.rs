//! Local UDP zone and offline issuer. Omitted key flags default to public fixtures.
use bevy_app::{AppExit, ScheduleRunnerPlugin, Update};
use bevy_ecs::prelude::*;
use elnath_net::{
    DEFAULT_TOKEN_TTL_SECS, DrainPhase, GracefulShutdownSignal, Key, LOOPBACK_KEY,
    LOOPBACK_SEAT_KEY, LoginIssuer, LoginService, MAX_REVOCATION_ENTRIES,
    NETCODE_TOKEN_EXPIRE_SECS, PROTOCOL_ID, Refusal, RevocationList, SeatKey, SeatKeyRing,
    SeatToken, TICK, WorldFence, WorldInstanceId, ZoneSave, ZoneServer,
    commit_worker::{CommitWorker, CommitWorkerConfig},
    enable_graceful_shutdown, enable_revocation_reload, load_caller_key_file,
    load_netcode_key_file, load_revocations, load_seat_key_file,
    pg_store::PgStore,
    serve_login, server, unix_now, update_revocations,
};
use elnath_worldgen::{RegionGenerator, SERVER_PREFETCH_WORKERS};
use std::net::{SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
Usage: elnath_server [serve options]
       elnath_server --import-solo --save <path>
       elnath_server --restore-backup --save <path>
       elnath_server --revoke-only --revocations <path> [revocation and seat key options]
       elnath_server --issue <seat|open> --client-id <u64> [--ttl-secs <n>] [--seat-key-file <path>]
       elnath_server --issue-connect --addr <127.0.0.1:port> --client-id <u64> [issue options]
       elnath_server --serve-login <127.0.0.1:port> --addr <127.0.0.1:port> --caller-key-file <path>
                     --netcode-key-file <path> --seat-key-file <path> [--connect-ttl <n>]
       elnath_server --help | --version";

/// Printed after `USAGE` by `--help`. Names inputs, never their values.
const OPTIONS: &str = "\
Runs a local multiplayer zone, or issues and revokes its tokens and exits.
Each option may be given once.

Serve:
  --bind <127.0.0.1:port>          IPv4 loopback address [default: 127.0.0.1:5000]
  --seed <u64>                     World seed; must match an existing save [default: 8]
  --max-players <1..256>           Seats; must match an existing save [default: 8]
  --save <path>                    Restore the zone from this file and checkpoint to it
  --pg-schema <name>               Record repairs in this PostgreSQL schema

Offline:
  --import-solo                    Prepare a solo --save for serving and exit.
                                   Stop all writers first. Keep any existing seat file.
  --restore-backup                 Accept a --save and seat file restored from a backup
                                   and exit. The save becomes a new world at generation 1,
                                   so tokens fenced to the old one are refused.
                                   Stop all writers first.

World fence (serve with --save, --issue-connect, --serve-login):
  --world-id <32 hex digits>       Refuse any other world. A server checks its save at
                                   startup; an issued token makes the zone check
  --min-generation <n>             Refuse a world with fewer commits than this, such as
                                   an old backup. A save whose <save>.mark is missing
                                   needs it once; never back that file up

Keys (files of 64 hex digits; without them the public development keys are used):
  --netcode-key-file <path>        Private handshake key (serve, --issue-connect,
                                   --serve-login)
  --seat-key-file <path>           Private seat token key (except --import-solo,
                                   --restore-backup)
  --previous-seat-key-file <path>  Also accept tokens from this key; needs --seat-key-file
                                   (serve, --revoke-only)

Revoke (serve, --revoke-only):
  --revocations <path>             Revocation file; --revoke-* flags are written to it
  --revoke-client <id>:<not-before-unix-secs>
                                   Refuse this client's tokens issued before the time
                                   and close a connection that used one
  --revoke-token <hex>             Refuse this exact seat token and close its connection
  --revoke-only                    Update the file and exit; needs --revocations and a
                                   --revoke-client or --revoke-token

Issue:
  --issue <0..255|open>            Print a seat token and exit
  --issue-connect                  Print a connect token and exit
  --client-id <u64>                Client the token is for (required)
  --ttl-secs, --ttl <n>            Seat token lifetime in seconds [default: 86400]
  --addr, --server-addr <127.0.0.1:port>
                                   Server to connect to (required by --issue-connect
                                   and --serve-login)
  --seat <0..255>                  Seat for --issue-connect [default: open]
  --connect-ttl <1..300>           Connect token lifetime in seconds [default: 30]

Login service (a separate process; all three key files are required):
  --serve-login <127.0.0.1:port>   Issue connect tokens over plain HTTP on loopback
  --caller-key-file <path>         Private key the calling backend must present

Other:
  -h, --help                       Print this help and exit
  -V, --version                    Print the version and network protocol and exit

Environment:
  ELNATH_DATABASE_URL              PostgreSQL URL, required by --pg-schema. Must name a
                                   loopback host. It may hold a password and is never printed.";

/// Print one seat or connect token and exit instead of serving.
#[derive(Debug, PartialEq)]
struct Issue {
    seat: Option<u16>,
    client_id: u64,
    ttl_secs: u64,
    connect: Option<(SocketAddrV4, i32)>,
}

/// Serve connect tokens for the zone at `zone` instead of the zone itself.
#[derive(Debug, PartialEq)]
struct Login {
    listen: SocketAddrV4,
    zone: SocketAddrV4,
    caller_key: PathBuf,
    connect_ttl: i32,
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
    revoke_token: Option<SeatToken>,
    /// Durable policy, loaded before serving and polled while serving.
    revocations: Option<PathBuf>,
    /// Record the revocations in the file and exit instead of serving.
    revoke_only: bool,
    netcode_key: Option<PathBuf>,
    issue: Option<Issue>,
    login: Option<Login>,
    /// What the save must hold, or what issued connect tokens demand.
    fence: WorldFence,
}

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    ImportSolo(PathBuf),
    RestoreBackup(PathBuf),
    Run(Box<Options>),
}

/// An IPv4 loopback address with a port.
fn loopback(value: &str) -> Option<SocketAddrV4> {
    let addr = value.parse::<SocketAddrV4>().ok()?;
    (addr.ip().is_loopback() && addr.port() != 0).then_some(addr)
}

fn path(value: String) -> Option<PathBuf> {
    (!value.is_empty() && !value.starts_with("--")).then(|| value.into())
}

/// None for invalid arguments. Help and version win over anything after them.
fn parse(mut args: impl Iterator<Item = String>) -> Option<Command> {
    let (mut bind, mut seed, mut players) = (None, None, None);
    let (mut save, mut pg_schema, mut seat_key) = (None, None, None);
    let (mut previous_seat_key, mut revoke_client) = (None, None);
    let (mut issue, mut client_id, mut ttl) = (None, None, None);
    let (mut netcode_key, mut seat, mut addr, mut connect_ttl) = (None, None, None, None);
    let (mut revoke_token, mut revocations) = (None, None);
    let (mut serve_login, mut caller_key) = (None, None);
    let (mut issue_connect, mut revoke_only) = (false, false);
    let (mut import_solo, mut restore_backup) = (false, false);
    let (mut world_id, mut min_generation) = (None, None);
    let mut flags = 0;
    while let Some(flag) = args.next() {
        flags += 1;
        match flag.as_str() {
            "--help" | "-h" => return Some(Command::Help),
            "--version" | "-V" => return Some(Command::Version),
            "--import-solo" if !import_solo => {
                import_solo = true;
                continue;
            }
            "--restore-backup" if !restore_backup => {
                restore_backup = true;
                continue;
            }
            _ => {}
        }
        if flag == "--revoke-only" && !revoke_only {
            revoke_only = true;
            continue;
        }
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
                addr = Some(loopback(&value)?);
            }
            "--serve-login" if serve_login.is_none() => serve_login = Some(loopback(&value)?),
            "--caller-key-file" if caller_key.is_none() => caller_key = Some(path(value)?),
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
            "--revoke-token" if revoke_token.is_none() => {
                revoke_token = Some(SeatToken::from_hex(&value).ok()?)
            }
            "--revocations" if revocations.is_none() => revocations = Some(path(value)?),
            "--bind" if bind.is_none() => bind = Some(value.parse().ok()?),
            "--seed" if seed.is_none() => seed = Some(value.parse().ok()?),
            "--max-players" if players.is_none() => players = Some(value.parse().ok()?),
            "--issue" if issue.is_none() => {
                issue = Some(match value.as_str() {
                    "open" => None,
                    seat => Some(seat.parse::<u16>().ok().filter(|&s| s < 256)?),
                })
            }
            "--world-id" if world_id.is_none() => {
                world_id = Some(value.parse::<WorldInstanceId>().ok()?)
            }
            "--min-generation" if min_generation.is_none() => {
                min_generation = Some(value.parse::<u64>().ok().filter(|&g| g > 0)?)
            }
            "--client-id" if client_id.is_none() => client_id = Some(value.parse().ok()?),
            "--ttl-secs" | "--ttl" if ttl.is_none() => {
                ttl = Some(value.parse().ok().filter(|&t| t > 0)?)
            }
            _ => return None,
        }
    }
    if import_solo || restore_backup {
        // Only --save may accompany an offline command, in either order.
        let save = save.filter(|_| flags == 2)?;
        return Some(if import_solo {
            Command::ImportSolo(save)
        } else {
            Command::RestoreBackup(save)
        });
    }
    // Never implicitly trust the public fixture alongside a previous private key.
    if previous_seat_key.is_some() && seat_key.is_none() {
        return None;
    }
    let login = match (serve_login, caller_key) {
        (None, None) => None,
        // Every key must be named. A public fixture here would issue tokens to
        // anyone who can reach the port.
        (Some(listen), Some(caller_key))
            if netcode_key.is_some()
                && seat_key.is_some()
                && !issue_connect
                && !revoke_only
                && issue.is_none()
                && seat.is_none()
                && previous_seat_key.is_none()
                && revoke_client.is_none()
                && revoke_token.is_none()
                && revocations.is_none()
                && bind.is_none()
                && seed.is_none()
                && players.is_none()
                && save.is_none()
                && pg_schema.is_none() =>
        {
            Some(Login {
                listen,
                zone: addr.take()?,
                caller_key,
                connect_ttl: connect_ttl.take().unwrap_or(NETCODE_TOKEN_EXPIRE_SECS),
            })
        }
        _ => return None,
    };
    // Elsewhere nothing would check the fence. A world without a save is new.
    let fenced = world_id.is_some() || min_generation.is_some();
    if fenced && !issue_connect && login.is_none() && save.is_none() {
        return None;
    }
    let fence = WorldFence {
        world_id: world_id.unwrap_or_default(),
        min_generation: min_generation.unwrap_or_default(),
    };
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
            || revoke_token.is_some()
            || revocations.is_some()
            || revoke_only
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
    if revoke_only
        && (revocations.is_none()
            || (revoke_client.is_none() && revoke_token.is_none())
            || bind.is_some()
            || seed.is_some()
            || players.is_some()
            || save.is_some()
            || pg_schema.is_some()
            || netcode_key.is_some())
    {
        return None;
    }
    let bind = bind.unwrap_or_else(|| SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, 5000));
    (bind.ip().is_loopback() && bind.port() != 0 && (1..=256).contains(&players.unwrap_or(8))).then(
        || {
            Command::Run(Box::new(Options {
                bind,
                seed,
                save,
                pg_schema,
                players,
                seat_key,
                previous_seat_key,
                revoke_client,
                revoke_token,
                revocations,
                revoke_only,
                netcode_key,
                issue,
                login,
                fence,
            }))
        },
    )
}

fn version() -> String {
    format!(
        "{} {}\nPROTOCOL_ID 0x{PROTOCOL_ID:016X}",
        env!("CARGO_PKG_NAME"),
        env!("CARGO_PKG_VERSION")
    )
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

/// The previous key if one is configured and differs from the primary.
fn read_previous_key(primary: SeatKey, options: &Options) -> Result<Option<SeatKey>, String> {
    let path = options.previous_seat_key.as_deref();
    let previous = path.map(|path| read_seat_key(Some(path))).transpose()?;
    Ok(previous.filter(|key| *key != primary))
}

/// Load the durable policy and add this command line's revocations to it. With
/// a file, they are on disk before this returns.
fn revocation_policy(
    options: &Options,
    primary: SeatKey,
    previous: Option<SeatKey>,
) -> Result<RevocationList, String> {
    let now = unix_now();
    if let Some(token) = &options.revoke_token {
        let mut keys = SeatKeyRing::new(previous.unwrap_or(primary));
        keys.rotate(primary, true);
        // A mistyped token has another digest and would revoke nothing.
        if keys.verify(token, token.client_id, now) == Err(Refusal::Forged) {
            return Err(format!("--revoke-token: {}", Refusal::Forged));
        }
    }
    let edit = |list: &mut RevocationList| -> Result<(), &'static str> {
        if list.len() == MAX_REVOCATION_ENTRIES {
            list.prune_expired(now);
        }
        if let Some(token) = &options.revoke_token {
            list.revoke_exact(token)?;
        }
        if let Some((id, cutoff)) = options.revoke_client {
            list.set_client_cutoff(id, cutoff)?;
        }
        Ok(())
    };
    let edits = options.revoke_token.is_some() || options.revoke_client.is_some();
    match options.revocations.as_deref() {
        Some(path) if edits => update_revocations(path, edit),
        Some(path) => load_revocations(path),
        None => {
            let mut list = RevocationList::default();
            edit(&mut list)?;
            Ok(list)
        }
    }
}

/// The app to run and the line that announces it.
fn serving_app(
    atlas: elnath_sim::Atlas,
    primary: SeatKey,
    options: &Options,
) -> Result<(bevy_app::App, String), Box<dyn std::error::Error>> {
    let previous = read_previous_key(primary, options)?;
    let has_previous = previous.is_some();
    let key = read_netcode_key(options.netcode_key.as_deref())?;
    let policy = revocation_policy(options, primary, previous)?;
    let initial = previous.unwrap_or(primary);
    let mut app = server(atlas, key, initial, Some(options.bind.into()));
    // Configure admission before the first update can process any links.
    if has_previous {
        app.world_mut()
            .resource_mut::<ZoneServer>()
            .rotate_seat_key(primary, true);
    }
    let mut zone = app.world_mut().resource_mut::<ZoneServer>();
    zone.merge_revocations(&policy)?;
    // Nothing here replays the zone.
    zone.stop_recording();
    if let Some(path) = &options.revocations {
        enable_revocation_reload(&mut app, path.clone());
    }
    // Wire operational 60-second graceful shard drain on shutdown signal.
    let _ = enable_graceful_shutdown(&mut app);
    // The same regions as the atlas's own `generate`, with eroded corners reused.
    let generator = RegionGenerator::default();
    let generate = move |id| generator.generate(id).map_err(|error| error.to_string());
    elnath_net::prefetch_regions(&mut app, SERVER_PREFETCH_WORKERS, generate);
    let atlas = app.world().resource::<ZoneServer>().atlas();
    let banner = format!(
        "Elnath UDP {}, seed {}, {} seats, 60 Hz, netcode: {}, {}, revocations={}",
        options.bind,
        atlas.seed(),
        atlas.actors(),
        if options.netcode_key.is_some() {
            "private key file"
        } else {
            "public loopback key"
        },
        admission_summary(options, has_previous),
        policy.len()
    );
    Ok((app, banner))
}

/// Start a drain on the first Ctrl+C and exit on the second. A server that
/// cannot register this could only be killed without a drain, so it must not run.
fn install_ctrl_c_drain_handler(signal: GracefulShutdownSignal) -> Result<(), String> {
    let second = std::sync::atomic::AtomicBool::new(false);
    bevy_app::ctrlc::try_set_handler(move || {
        if second.swap(true, std::sync::atomic::Ordering::SeqCst) {
            eprintln!("Received second Ctrl+C; exiting immediately");
            std::process::exit(130);
        }
        eprintln!("Received Ctrl+C; initiating 60-second graceful shard drain");
        signal.request();
    })
    .map_err(|error| format!("Could not register the Ctrl+C drain handler: {error}"))
}

fn log_drain_phase(zone: Res<ZoneServer>, mut last: Local<Option<DrainPhase>>) {
    let phase = zone.drain_phase();
    if *last == Some(phase) {
        return;
    }
    if phase != DrainPhase::Active {
        println!(
            "Shard drain phase={phase:?} tick={} elapsed_ticks={} outcome={:?}",
            zone.atlas().tick(),
            zone.drain().elapsed_ticks(),
            zone.drain_outcome()
        );
    }
    *last = Some(phase);
}

fn log_metrics(mut zone: ResMut<ZoneServer>, mut previous: Local<u64>) {
    let tick = zone.atlas().tick();
    if tick.saturating_sub(*previous) >= 5 * u64::from(elnath_core::TICKS_PER_SECOND) {
        *previous = tick;
        let peaks = zone.take_traffic_peaks();
        let m = zone.metrics();
        let digest_tick = m
            .digest_tick
            .map_or_else(|| "unknown".to_owned(), |t| t.to_string());
        println!(
            "tick={tick} digest_tick={digest_tick} clients={} revoked={} tick_us p50={} p95={} max={} tx_B/s={} rx_B/s={} peak_tx_B/s={} peak_rx_B/s={} peak_tx_B/frame={} peak_rx_B/frame={}",
            m.connected_clients,
            m.revoked_connections,
            m.p50_us,
            m.p95_us,
            m.max_us,
            m.sent_bytes_per_second,
            m.received_bytes_per_second,
            peaks.sent_bytes_per_second,
            peaks.received_bytes_per_second,
            peaks.sent_bytes_per_frame,
            peaks.received_bytes_per_frame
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

fn log_closures(zone: Res<ZoneServer>, mut logged: Local<u64>) {
    let new = zone.closed() - *logged;
    if new == 0 {
        return;
    }
    let skip = zone.closures().len().saturating_sub(new as usize);
    for closure in zone.closures().skip(skip) {
        println!(
            "Closed revoked seat={} peer={:?} tick={}",
            closure.slot, closure.peer, closure.tick
        );
    }
    *logged = zone.closed();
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

fn run_login(login: &Login, seat_key: SeatKey, options: &Options) -> Result<(), String> {
    let key = read_netcode_key(options.netcode_key.as_deref())?;
    let caller = load_caller_key_file(&login.caller_key)?;
    let issuer = LoginIssuer::new(key, seat_key).with_fence(options.fence);
    let mut service = LoginService::new(issuer, caller, login.zone, login.connect_ttl)?;
    let failed = |error| format!("Login service on {}: {error}", login.listen);
    let listener = TcpListener::bind(login.listen).map_err(failed)?;
    println!("Elnath login {} for zone {}", login.listen, login.zone);
    serve_login(&listener, &mut service).map_err(failed)
}

fn main() -> Result<AppExit, Box<dyn std::error::Error>> {
    // `std::env::args` would panic on a non-UTF-8 argument and print it.
    let args: Option<Vec<_>> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().ok())
        .collect();
    let options = match args.and_then(|args| parse(args.into_iter())) {
        Some(Command::Help) => {
            println!("{USAGE}\n\n{OPTIONS}");
            return Ok(AppExit::Success);
        }
        Some(Command::Version) => {
            println!("{}", version());
            return Ok(AppExit::Success);
        }
        Some(Command::ImportSolo(path)) => {
            println!("Imported {}", ZoneSave::import_solo(&path)?);
            return Ok(AppExit::Success);
        }
        Some(Command::RestoreBackup(path)) => {
            println!("Restored as {}", ZoneSave::restore_backup(&path)?);
            return Ok(AppExit::Success);
        }
        Some(Command::Run(options)) => *options,
        None => {
            // An argument may be a token or a URL, so none is repeated here.
            eprintln!(
                "error: unknown, repeated, missing or conflicting arguments\n\n{USAGE}\n\n\
                 See elnath_server --help"
            );
            return Ok(AppExit::error());
        }
    };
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
            let issued = LoginIssuer::new(key, seats)
                .with_fence(options.fence)
                .issue_connect_token(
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
    if let Some(login) = &options.login {
        run_login(login, seats, &options)?;
        return Ok(AppExit::Success);
    }
    if options.revoke_only {
        let previous = read_previous_key(seats, &options)?;
        let policy = revocation_policy(&options, seats, previous)?;
        println!("Revocations file holds {} entries", policy.len());
        return Ok(AppExit::Success);
    }
    let (new_seed, new_players) = (seed.unwrap_or(8), players.unwrap_or(8));
    let (atlas, save) = match &options.save {
        Some(path) => {
            let (atlas, save) =
                elnath_net::load_zone_with_fence(path, new_seed, new_players, options.fence)?;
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
    let (mut app, banner) = serving_app(atlas, seats, &options)?;
    // Opening the database migrates it, so the save, its fence, the options and
    // every key file are checked first. It blocks, and the zone is not ticking.
    let pg_world = options
        .pg_schema
        .as_deref()
        .map(open_pg_world)
        .transpose()?;
    println!("{banner}");
    let signal = app
        .world()
        .get_resource::<GracefulShutdownSignal>()
        .cloned()
        .ok_or("Graceful shutdown is not enabled")?;
    install_ctrl_c_drain_handler(signal)?;
    if let Some(save) = save {
        println!("Serving {}", save.revision());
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
        .add_systems(
            Update,
            (
                stop_on_fault,
                log_metrics,
                log_refusals,
                log_closures,
                log_drain_phase,
            ),
        )
        .run())
}

#[cfg(test)]
#[path = "../../tests/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;

    fn command(s: &str) -> Option<Command> {
        parse(s.split_whitespace().map(str::to_owned))
    }

    fn options(s: &str) -> Option<Options> {
        match command(s)? {
            Command::Run(options) => Some(*options),
            other => panic!("{s}: {other:?}"),
        }
    }

    #[test]
    fn help_and_version_are_commands_and_unknown_flags_are_not() {
        for help in [
            "--help",
            "-h",
            "--seed 3 -h",
            "--help --version",
            "-h --bad",
        ] {
            assert_eq!(command(help), Some(Command::Help), "{help}");
        }
        for version in ["--version", "-V", "--revoke-only -V", "-V --help"] {
            assert_eq!(command(version), Some(Command::Version), "{version}");
        }
        for bad in [
            "--unknown-flag",
            "--unknown-flag 1",
            "--unknown-flag --help",
            "--save --help",
            "--seed x --help",
            "help",
            "-v",
            "-H",
        ] {
            assert_eq!(command(bad), None, "{bad}");
        }
    }

    #[test]
    fn solo_import_requires_only_a_save_path() {
        for args in ["--import-solo --save w", "--save w --import-solo"] {
            assert_eq!(command(args), Some(Command::ImportSolo("w".into())));
        }
        for args in [
            "--import-solo",
            "--import-solo --save",
            "--import-solo --save w --import-solo",
            "--save w --import-solo --save x",
            "--bind 127.0.0.1:5000 --import-solo --save w",
            "--import-solo --save w --issue-connect",
            "--import-solo --save w --revoke-only",
            "--import-solo --save w --pg-schema world",
        ] {
            assert_eq!(command(args), None, "{args}");
        }
    }

    #[test]
    fn backup_restore_requires_only_a_save_path() {
        for args in ["--restore-backup --save w", "--save w --restore-backup"] {
            assert_eq!(command(args), Some(Command::RestoreBackup("w".into())));
        }
        for args in [
            "--restore-backup",
            "--restore-backup --save",
            "--restore-backup --save w --restore-backup",
            "--restore-backup --import-solo --save w",
            "--restore-backup --import-solo",
            "--restore-backup --save w --seed 8",
            "--restore-backup --save w --min-generation 2",
            "--restore-backup --save w --revoke-only",
        ] {
            assert_eq!(command(args), None, "{args}");
        }
    }

    #[test]
    fn a_world_fence_applies_to_saves_and_connect_tokens_only() {
        const ID: &str = "0123456789abcdef0123456789abcdef";
        let fence = WorldFence {
            world_id: ID.parse().unwrap(),
            min_generation: 7,
        };
        let flags = format!("--world-id {ID} --min-generation 7");
        let login = "--serve-login 127.0.0.1:5001 --addr 127.0.0.1:5000 --caller-key-file c \
                     --netcode-key-file n --seat-key-file s";
        let connect = "--issue-connect --addr 127.0.0.1:5000 --client-id 1";
        for mode in ["--save w", connect, login] {
            assert_eq!(options(&format!("{mode} {flags}")).unwrap().fence, fence);
            assert_eq!(options(mode).unwrap().fence, WorldFence::default());
        }
        assert_eq!(
            options("--save w --min-generation 7").unwrap().fence,
            WorldFence {
                min_generation: 7,
                ..Default::default()
            }
        );
        for mode in [
            "",
            "--issue 1 --client-id 1",
            "--revoke-only --revocations r --revoke-client 1:2",
            "--import-solo --save w",
        ] {
            assert_eq!(command(&format!("{mode} {flags}")), None, "{mode}");
        }
        for bad in [
            "--world-id",
            "--world-id 01",
            "--world-id 00000000000000000000000000000000",
            "--world-id 0123456789ABCDEF0123456789ABCDEF",
            "--min-generation 0",
            "--min-generation -1",
            "--min-generation x",
            "--min-generation 1 --min-generation 2",
        ] {
            assert_eq!(command(&format!("--save w {bad}")), None, "{bad}");
        }
        assert_eq!(command(&format!("--save w {flags} --world-id {ID}")), None);
    }

    #[test]
    fn help_states_the_real_defaults() {
        for default in [
            format!("[default: {DEFAULT_TOKEN_TTL_SECS}]"),
            format!("[default: {NETCODE_TOKEN_EXPIRE_SECS}]"),
            format!("[default: {}]", options("").unwrap().bind),
            elnath_net::pg_store::DATABASE_URL_ENV.to_owned(),
        ] {
            assert!(OPTIONS.contains(&default), "{default}");
        }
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
    fn revocation_options_need_a_file_for_offline_edits_and_a_well_formed_token() {
        let token = SeatToken::issue(&[7; 32], Some(1), 42, 100, 60).unwrap();
        let hex = token.to_hex();
        let serve = options(&format!("--revocations r --revoke-token {hex} --save w")).unwrap();
        assert_eq!(serve.revocations, Some("r".into()));
        assert_eq!(serve.revoke_token, Some(token));
        assert!(!serve.revoke_only);
        let edit = "--revoke-only --revocations r --revoke-client 1:2";
        assert!(options(edit).unwrap().revoke_only);
        for bad in [
            "--revocations".into(),
            "--revocations a --revocations b".into(),
            "--revoke-token".into(),
            format!("--revoke-token {}", &hex[2..]),
            format!("--revoke-token {hex} --revoke-token {hex}"),
            "--revoke-only".into(),
            "--revoke-only --revocations r".into(),
            "--revoke-only --revoke-client 1:2".into(),
            format!("{edit} --revoke-only"),
            format!("{edit} --save w"),
            format!("{edit} --bind 127.0.0.1:5000"),
            format!("{edit} --netcode-key-file k"),
            format!("{edit} --issue 0 --client-id 1"),
            "--issue 0 --client-id 1 --revocations r".into(),
            format!("--issue 0 --client-id 1 --revoke-token {hex}"),
        ] {
            assert!(options(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn offline_revocation_checks_the_signature_and_reclaims_expired_entries() {
        let path = std::env::temp_dir().join(format!("elnath-policy-{}.txt", std::process::id()));
        let primary = [7; 32];
        let now = unix_now();
        let args = |key: &SeatKey| {
            let mut args = options("--revocations r").unwrap();
            args.revocations = Some(path.clone());
            args.revoke_token = Some(SeatToken::issue(key, Some(0), 42, now, 60).unwrap());
            args
        };
        // A token no configured key signed is a typo, not a revocation.
        let error = revocation_policy(&args(&[8; 32]), primary, None).err();
        assert!(error.unwrap().contains("signature does not match"));
        assert!(!path.exists());
        let previous = Some([8; 32]);
        let list = revocation_policy(&args(&[8; 32]), primary, previous).unwrap();
        assert_eq!(list.len(), 1);
        update_revocations(&path, |list| {
            for id in 1..MAX_REVOCATION_ENTRIES as u64 - 1 {
                list.set_client_cutoff(id, now)?;
            }
            list.revoke_exact(&SeatToken::issue(&primary, None, 9, 1, 1).unwrap())
        })
        .unwrap();
        // Full, but one exact entry has expired.
        let list = revocation_policy(&args(&primary), primary, None).unwrap();
        assert_eq!(list.len(), MAX_REVOCATION_ENTRIES);
        let mut full = args(&primary);
        full.revoke_client = Some((u64::MAX, now));
        let error = revocation_policy(&full, primary, None).err();
        assert!(error.unwrap().contains("full"));
        assert!(load_revocations(&path).unwrap() == list);
        std::fs::remove_file(&path).unwrap();
        let mut lock = path.into_os_string();
        lock.push(".lock");
        std::fs::remove_file(lock).unwrap();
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
        let Some(Command::Run(args)) = parse(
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
        ) else {
            panic!("valid serving options were refused");
        };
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
        let app = serving_app(common::hamlet(2), primary, &args).map(|(app, _)| app);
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
        // Every neighbour of a hamlet is near. These are real regions beside a
        // fixture, which only a crossing could notice.
        let start = std::time::Instant::now();
        while udp.zone().atlas().prefetched().next().is_none() {
            assert!(start.elapsed().as_secs() < 120, "no region was prefetched");
            udp.server.update();
            std::thread::sleep(TICK);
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
    fn login_service_needs_loopback_and_every_private_key() {
        let keys = "--netcode-key-file n --seat-key-file s --caller-key-file c";
        let base = format!("--serve-login 127.0.0.1:8080 --addr 127.0.0.1:5000 {keys}");
        let login = options(&base).unwrap().login.unwrap();
        assert_eq!(login.listen, "127.0.0.1:8080".parse().unwrap());
        assert_eq!(login.zone, "127.0.0.1:5000".parse().unwrap());
        assert_eq!(login.connect_ttl, NETCODE_TOKEN_EXPIRE_SECS);
        for missing in [
            "--addr 127.0.0.1:5000",
            "--netcode-key-file n",
            "--seat-key-file s",
            "--caller-key-file c",
            "--serve-login 127.0.0.1:8080",
        ] {
            assert!(options(&base.replace(missing, "")).is_none(), "{missing}");
        }
        for extra in [
            "--bind 127.0.0.1:5001",
            "--save w",
            "--seed 1",
            "--max-players 2",
            "--pg-schema p",
            "--issue 0",
            "--issue-connect",
            "--client-id 1",
            "--ttl 60",
            "--seat 1",
            "--previous-seat-key-file o",
            "--revocations r",
            "--revoke-client 1:2",
            "--revoke-only",
        ] {
            assert!(options(&format!("{base} {extra}")).is_none(), "{extra}");
        }
        for listen in ["0.0.0.0:8080", "127.0.0.1:0", "192.0.2.1:80"] {
            let bad = base.replace("127.0.0.1:8080", listen);
            assert!(options(&bad).is_none(), "{listen}");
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

    #[test]
    fn ctrl_c_handler_registration_failure_is_returned() {
        // A process can register one handler, so the second attempt must fail.
        install_ctrl_c_drain_handler(GracefulShutdownSignal::default()).unwrap();
        let error = install_ctrl_c_drain_handler(GracefulShutdownSignal::default()).unwrap_err();
        assert!(
            error.starts_with("Could not register the Ctrl+C drain handler: "),
            "{error}"
        );
    }

    #[test]
    fn serving_app_graceful_shutdown_signal_drives_full_drain_to_exit() {
        use bevy_time::TimeUpdateStrategy;
        use elnath_net::{DrainConfig, DrainOutcome};

        let args = options("--bind 127.0.0.1:5000").unwrap();
        let (mut app, _) = serving_app(common::hamlet(2), LOOPBACK_SEAT_KEY, &args).unwrap();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(TICK));
        app.add_systems(Update, log_drain_phase);
        app.finish();
        app.cleanup();

        assert_eq!(
            app.world().resource::<ZoneServer>().drain_phase(),
            DrainPhase::Active
        );
        // Request the signal directly. No OS Ctrl+C event is raised here, and
        // `install_ctrl_c_drain_handler` is not called.
        app.world().resource::<GracefulShutdownSignal>().request();
        app.update();
        assert_eq!(
            app.world().resource::<ZoneServer>().drain_phase(),
            DrainPhase::StopNewLogins
        );
        // Run to completion with default 60 s budget (no connected clients, 0 pending commits):
        // 300 StopNewLogins + 300 FreezeOrderBook + 1 FlushCommitWorker + 1 DisconnectClean = 602 ticks.
        let mut ticks = 0u32;
        while app.should_exit().is_none() && ticks < 700 {
            app.update();
            ticks += 1;
        }
        let zone = app.world().resource::<ZoneServer>();
        assert_eq!(zone.drain_phase(), DrainPhase::Drained);
        assert_eq!(zone.drain_outcome(), DrainOutcome::Drained);
        assert_eq!(zone.drain().config(), DrainConfig::default());
        assert!(zone.is_drained());
        assert_eq!(app.should_exit(), Some(AppExit::Success));
    }
}
