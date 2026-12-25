//! Revocations must outlive the server process, so this drives the real
//! `elnath_server` binary over loopback UDP. Keep all Lightyear apps on one
//! test thread. The other test only uses the CLI.
mod common;

use bevy_app::App;
use common::{addr, manual, udp::free_port};
use elnath_net::*;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const SEAT_HEX: &str = "5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c5c";
const NETCODE_HEX: &str = "6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d6d";
/// Only a failed test waits this long.
const DEADLINE: Duration = Duration::from_secs(60);

struct Files(PathBuf);

impl Files {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("elnath-{name}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("seat.key"), SEAT_HEX).unwrap();
        std::fs::write(dir.join("netcode.key"), NETCODE_HEX).unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The server binary with the private seat key.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_elnath_server"));
        command
            .current_dir(&self.0)
            .args(["--seat-key-file", "seat.key"])
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        Process::spawn(&mut self.command(args)).output(&mut [])
    }

    fn issue(&self, seat: u16, id: u64) -> SeatToken {
        let (seat, id) = (seat.to_string(), id.to_string());
        let out = self.run(&["--issue", &seat, "--client-id", &id]);
        assert!(out.status.success());
        SeatToken::from_hex(std::str::from_utf8(&out.stdout).unwrap().trim_end()).unwrap()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Every child this file starts. Killed and reaped when dropped, so a failed
/// or stuck test leaves no process behind.
struct Process(Child);

impl Process {
    fn spawn(command: &mut Command) -> Self {
        let command = command.stdin(Stdio::null());
        let command = command.stdout(Stdio::piped()).stderr(Stdio::piped());
        Self(command.spawn().unwrap())
    }

    /// Pump the clients until the child exits, or kill it at `limit`.
    fn wait(&mut self, limit: Duration, clients: &mut [&mut App]) -> Option<ExitStatus> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return Some(status);
            }
            if start.elapsed() >= limit {
                self.0.kill().unwrap();
                self.0.wait().unwrap();
                return None;
            }
            pump(clients);
        }
    }

    /// `Command::output` with a deadline. Threads drain the pipes so a full one
    /// cannot block the child.
    fn output(mut self, clients: &mut [&mut App]) -> Output {
        fn drain(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                pipe.read_to_end(&mut bytes).unwrap();
                bytes
            })
        }
        let stdout = drain(self.0.stdout.take().unwrap());
        let stderr = drain(self.0.stderr.take().unwrap());
        let status = self.wait(DEADLINE, clients);
        let (stdout, stderr) = (stdout.join().unwrap(), stderr.join().unwrap());
        Output {
            status: status.expect("the child outlived its deadline"),
            stdout,
            stderr,
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A running server and what it has printed.
struct Server {
    process: Process,
    lines: Receiver<String>,
    log: String,
    port: u16,
}

impl Server {
    fn start(files: &Files, extra: &[&str]) -> Self {
        let port = free_port();
        let bind = addr(port).to_string();
        let mut process = Process::spawn(
            files
                .command(&["--netcode-key-file", "netcode.key", "--bind", &bind])
                .args(["--max-players", "4", "--save", "world.save"])
                .args(["--revocations", "revoked.txt"])
                .args(extra),
        );
        let (sender, lines) = channel();
        let out: Box<dyn Read + Send> = Box::new(process.0.stdout.take().unwrap());
        let err: Box<dyn Read + Send> = Box::new(process.0.stderr.take().unwrap());
        for pipe in [out, err] {
            let sender = sender.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    let _ = sender.send(line);
                }
            });
        }
        let mut server = Self {
            process,
            lines,
            log: String::new(),
            port,
        };
        server.wait_for("Elnath UDP", &mut []);
        server
    }

    /// Pump the clients near real time until the server prints `text`.
    fn wait_for(&mut self, text: &str, clients: &mut [&mut App]) -> String {
        let start = Instant::now();
        loop {
            while let Ok(line) = self.lines.try_recv() {
                self.log += &line;
                self.log.push('\n');
                if line.contains(text) {
                    return line;
                }
            }
            assert_eq!(self.process.0.try_wait().unwrap(), None, "{}", self.log);
            assert!(start.elapsed() < DEADLINE, "no `{text}` in:\n{}", self.log);
            pump(clients);
        }
    }

    fn join(&self, token: &SeatToken) -> App {
        let mut app = manual(client());
        join_udp(
            &mut app,
            credentials(addr(self.port), [0x6d; 32], token).unwrap(),
        )
        .unwrap();
        app
    }

    fn seated(&self, token: &SeatToken, others: &mut [&mut App]) -> App {
        let mut app = self.join(token);
        let start = Instant::now();
        while ZoneView::read(&mut app).me().is_none() {
            assert!(start.elapsed() < DEADLINE, "client {}", token.client_id);
            pump(others);
            app.update();
        }
        let owner = ZoneView::read(&mut app).owner.unwrap();
        assert_eq!(Some(owner.slot), token.seat);
        app
    }

    fn refused(&mut self, token: &SeatToken, others: &mut [&mut App]) {
        let mut app = self.join(token);
        let line = format!(
            "Refused seat to {:?}: {}",
            PeerId::Netcode(token.client_id),
            Refusal::Revoked
        );
        let mut clients: Vec<_> = others.iter_mut().map(|app| &mut **app).collect();
        clients.push(&mut app);
        self.wait_for(&line, &mut clients);
        for _ in 0..10 {
            pump(&mut clients);
        }
        assert!(ZoneView::read(clients.last_mut().unwrap()).owner.is_none());
        // Release the client id, or netcode ignores its next attempt.
        leave(clients.last_mut().unwrap());
        for _ in 0..30 {
            pump(&mut clients);
        }
    }
}

fn pump(clients: &mut [&mut App]) {
    for client in clients {
        client.update();
    }
    std::thread::sleep(TICK);
}

fn text(out: &Output) -> String {
    String::from_utf8([&out.stdout[..], &out.stderr[..]].concat()).unwrap()
}

#[test]
fn revoked_seats_stay_refused_after_a_restart_and_valid_ones_return() {
    let files = Files::new("revocation-restart");
    let file = files.path("revoked.txt");
    let [exact, cutoff, valid, live] =
        [(0, 41), (1, 42), (2, 43), (3, 44)].map(|(seat, id)| files.issue(seat, id));
    let before = format!("42:{}", cutoff.issued_at + 1);
    let hex = exact.to_hex();
    let mut server = Server::start(
        &files,
        &["--revoke-token", &hex, "--revoke-client", &before],
    );
    assert!(server.log.contains("client_cutoffs=1, revocations=2"));
    assert_eq!(load_revocations(&file).unwrap().len(), 2);

    let mut seat = server.seated(&valid, &mut []);
    server.refused(&exact, &mut [&mut seat]);
    server.refused(&cutoff, &mut [&mut seat]);

    // Another process revokes a seated player. The running zone picks it up,
    // closes the open link, and refuses the next one. The other link stays.
    let mut held = server.seated(&live, &mut [&mut seat]);
    let live_hex = live.to_hex();
    let edit = [
        "--revoke-only",
        "--revocations",
        "revoked.txt",
        "--revoke-token",
        &live_hex,
    ];
    // Keep the links alive while it runs.
    let out = Process::spawn(&mut files.command(&edit)).output(&mut [&mut seat, &mut held]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(text(&out), "Revocations file holds 3 entries\n");
    server.wait_for("Reloaded revocations: 1 ", &mut [&mut seat, &mut held]);
    server.wait_for(
        "Closed revoked seat=3 peer=Netcode(44) tick=",
        &mut [&mut seat, &mut held],
    );
    // Netcode reserves the client id until its own three-second timeout.
    let tick = ZoneView::read(&mut seat).stamp.unwrap().tick;
    for _ in 0..240 {
        pump(&mut [&mut seat, &mut held]);
    }
    let view = ZoneView::read(&mut seat);
    assert!(view.me().is_some() && view.stamp.unwrap().tick > tick + 60);
    server.refused(&live, &mut [&mut seat]);

    // A damaged file never weakens the running policy.
    let good = std::fs::read(&file).unwrap();
    std::fs::write(&file, format!("{SEAT_HEX}\n")).unwrap();
    server.wait_for("Keeping the current policy", &mut [&mut seat]);
    server.refused(&exact, &mut [&mut seat]);
    std::fs::write(&file, &good).unwrap();
    let mut logs = std::mem::take(&mut server.log);
    drop((server, seat, held));

    // Nothing on this command line names a revoked client or token.
    let mut server = Server::start(&files, &[]);
    assert!(server.log.contains("client_cutoffs=0, revocations=3"));
    let mut seat = server.seated(&valid, &mut []);
    for token in [&exact, &cutoff, &live] {
        server.refused(token, &mut [&mut seat]);
    }
    // The cutoff only covers older tokens. A new one reopens the same seat.
    let fresh = SeatToken::issue(&[0x5c; 32], Some(1), 42, cutoff.issued_at + 1, 600).unwrap();
    drop(server.seated(&fresh, &mut [&mut seat]));

    logs += &server.log;
    logs += std::str::from_utf8(&good).unwrap();
    for secret in [SEAT_HEX, NETCODE_HEX]
        .into_iter()
        .map(str::to_owned)
        .chain([&exact, &cutoff, &valid, &live].map(SeatToken::to_hex))
    {
        assert!(!logs.contains(&secret), "a credential was printed or saved");
    }
}

#[test]
fn a_missing_or_damaged_file_refuses_startup_without_quoting_it() {
    let files = Files::new("revocation-cli");
    let bind = addr(free_port()).to_string();
    let serve = ["--bind", &bind, "--revocations", "revoked.txt"];
    let edit = |extra: &[&str]| {
        let mut args = vec!["--revoke-only", "--revocations", "revoked.txt"];
        args.extend(extra);
        files.run(&args)
    };
    let out = files.run(&serve);
    assert!(!out.status.success() && text(&out).contains("does not exist"));
    assert!(!files.path("revoked.txt").exists());

    // A token this seat key never signed must not look revoked.
    let foreign = SeatToken::issue(&[8; 32], Some(0), 1, unix_now(), 60).unwrap();
    let out = edit(&["--revoke-token", &foreign.to_hex()]);
    assert!(!out.status.success() && !text(&out).contains(&foreign.to_hex()));
    assert!(!files.path("revoked.txt").exists());

    assert!(edit(&["--revoke-client", "7:100"]).status.success());
    let good = std::fs::read_to_string(files.path("revoked.txt")).unwrap();
    assert_eq!(good, "elnath-revocations v1\nclient 7 100\n");
    let token = files.issue(0, 1).to_hex();
    for bad in [
        String::new(),
        SEAT_HEX.into(),
        format!("{good}{token}\n"),
        format!("{good}token {token} 1\n"),
        good.trim_end().into(),
    ] {
        std::fs::write(files.path("revoked.txt"), &bad).unwrap();
        for out in [files.run(&serve), edit(&["--revoke-client", "8:100"])] {
            let text = text(&out);
            assert!(
                !out.status.success() && text.contains("revoked.txt"),
                "{text}"
            );
            assert!(!text.contains(&token) && !text.contains(SEAT_HEX));
        }
        assert_eq!(read(&files.path("revoked.txt")), bad);
    }
}

/// A serving zone never exits by itself, so only the limit can end this one.
#[test]
fn a_child_that_outlives_its_limit_is_killed_and_reaped() {
    let files = Files::new("revocation-deadline");
    let bind = addr(free_port()).to_string();
    let mut process = Process::spawn(&mut files.command(&["--bind", &bind]));
    assert_eq!(process.wait(TICK * 30, &mut []), None);
    assert!(process.0.try_wait().unwrap().is_some());
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}
