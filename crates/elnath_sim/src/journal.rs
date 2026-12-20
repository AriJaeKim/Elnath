use crate::{Actor, Command, Game, Intent, Outcome};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

pub(crate) const MAX_COMMANDS: u64 = 2048;
const MAX_BYTES: u64 = 512 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    command: Command,
    digest: String,
}

/// A single-writer local playtest. A write failure ends the session before
/// the UI acknowledges the turn. Recovery verifies each complete command.
pub struct Journal {
    game: Game,
    file: File,
    digest: String,
    next: u64,
    failed: bool,
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

impl Game {
    pub(crate) fn turn_digest(
        &self,
        previous: &str,
        command: Command,
        reply: Outcome,
    ) -> serde_json::Result<String> {
        elnath_core::digest(&(previous, command, reply, self.valley()))
    }
}

impl Journal {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let (mut file, created) = match options.create_new(true).open(path) {
            Ok(file) => (file, true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                (options.create_new(false).open(path)?, false)
            }
            Err(e) => return Err(e),
        };
        file.try_lock()?;
        let mut log = String::new();
        (&mut file).take(MAX_BYTES + 1).read_to_string(&mut log)?;
        if log.len() as u64 > MAX_BYTES || (!log.is_empty() && !log.ends_with('\n')) {
            return Err(invalid("Oversized or incomplete expedition journal"));
        }
        let game = Game::new().map_err(invalid)?;
        let digest = elnath_core::digest(game.map())?;
        let header = format!("elnath/1 {digest}");
        if created {
            writeln!(file, "{header}")?;
            file.sync_all()?;
        }
        let mut lines = log.lines();
        if !created && lines.next() != Some(header.as_str()) {
            return Err(invalid("Incompatible save or valley revision"));
        }
        let mut journal = Self {
            game,
            file,
            digest,
            next: 1,
            failed: false,
        };
        for line in lines {
            let row: Entry = serde_json::from_str(line)?;
            if row.command.id != journal.next || journal.next > MAX_COMMANDS {
                return Err(invalid("Out-of-order or oversized expedition"));
            }
            let _reply = journal.evaluate(row.command)?;
            if row.digest != journal.digest {
                return Err(invalid("Replay digest mismatch"));
            }
        }
        Ok(journal)
    }
    fn evaluate(&mut self, command: Command) -> io::Result<Outcome> {
        let reply = self.game.submit(command);
        self.digest = self.game.turn_digest(&self.digest, command, reply)?;
        self.next += 1;
        Ok(reply)
    }
    pub fn game(&self) -> &Game {
        &self.game
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn play(&mut self, actor: Actor, action: Intent) -> io::Result<Outcome> {
        if self.failed || self.next > MAX_COMMANDS {
            return Err(invalid("Journal unavailable or full"));
        }
        self.failed = true;
        let command = Command {
            actor,
            id: self.next,
            action,
        };
        let reply = self.evaluate(command)?;
        let row = Entry {
            command,
            digest: self.digest.clone(),
        };
        let mut bytes = serde_json::to_vec(&row)?;
        bytes.push(b'\n');
        if self.file.metadata()?.len() + bytes.len() as u64 > MAX_BYTES {
            return Err(invalid("Journal full"));
        }
        self.file.write_all(&bytes)?;
        self.file.sync_all()?;
        self.failed = false;
        Ok(reply)
    }
}
