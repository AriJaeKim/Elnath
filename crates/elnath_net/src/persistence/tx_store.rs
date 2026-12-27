//! Durable results for a single world's flooded-road repairs. Only the
//! authority supplies deliveries. This is neither a command handler nor a
//! replacement for the simulation journal or the Atlas checkpoint.
use elnath_core::{Actor, Command, Intent, Memory, Receipt};
use elnath_sim::Repair;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

const SCHEMA: u8 = 1;
const MAX_STORE_BYTES: u64 = 16 * 1024 * 1024;
/// Reserved in store names, so a temporary name maps to exactly one store.
/// A file from before the reservation can still have such a name, so the
/// name alone never proves that the file is disposable.
const TEMP_MARK: &str = ".txtmp-";
/// Starts every incomplete temporary file. A store starts with `["`, so no
/// store, committed or damaged after its first byte, matches this header.
const UNCOMMITTED: &[u8] = b"elnath-tx-store uncommitted\n";

/// Write everything except the start of the store, which stays marked as
/// uncommitted. Only the sealed file needs to be durable: replace syncs it
/// before rename. A crash earlier can leave an unrecognizable temporary,
/// which the conservative sweep keeps, never a partial destination.
fn stage(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(UNCOMMITTED)?;
    file.write_all(&bytes[UNCOMMITTED.len()..])
}

/// Replace the marker with the real start. A crash between this and the
/// rename leaves a file that looks like a store, so the sweep keeps it.
fn seal(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.rewind()?;
    file.write_all(&bytes[..UNCOMMITTED.len()])
}

/// An unreadable or short file is not provably ours, so it is not marked.
fn is_uncommitted(path: &Path) -> bool {
    let mut start = [0; UNCOMMITTED.len()];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut start))
        .is_ok_and(|()| start == UNCOMMITTED)
}

/// `<name>.txtmp-<pid>-<counter>`. Also accepts a full path as the base.
fn temp_name(base: &OsStr, pid: u32, counter: u64) -> OsString {
    let mut name = base.to_owned();
    name.push(format!("{TEMP_MARK}{pid}-{counter}"));
    name
}

/// Accept only the exact output of temp_name for this store.
fn is_temp_of(store: &OsStr, candidate: &OsStr) -> bool {
    candidate
        .as_encoded_bytes()
        .strip_prefix(store.as_encoded_bytes())
        .and_then(|tail| std::str::from_utf8(tail).ok())
        .and_then(|tail| tail.strip_prefix(TEMP_MARK)?.split_once('-'))
        .and_then(|(pid, counter)| Some((pid.parse().ok()?, counter.parse().ok()?)))
        .is_some_and(|(pid, counter)| temp_name(store, pid, counter) == candidate)
}

/// Compare without case because Windows and macOS file names usually do.
fn is_reserved(store: &OsStr) -> bool {
    store
        .as_encoded_bytes()
        .windows(TEMP_MARK.len())
        .any(|part| part.eq_ignore_ascii_case(TEMP_MARK.as_bytes()))
}

/// An accepted Game::submit result plus the stable crate identity. Releasing
/// and reclaiming a crate changes the claim in the command, never crate_id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub command: Command,
    pub crate_id: u64,
    pub receipt: Receipt,
}

impl Delivery {
    pub(super) fn validate(&self) -> Result<(), StoreError> {
        if matches!(
            self.command.action,
            Intent::Deliver | Intent::DeliverAt(1..)
        ) && self.command.actor == self.receipt.carrier
        {
            Ok(())
        } else {
            Err(StoreError::InvalidDelivery)
        }
    }

    /// The carrier, then the maker if that is another actor. Each earns one
    /// credit and one Potter memory.
    pub(super) fn contributors(&self) -> impl Iterator<Item = Actor> + use<> {
        let Receipt { carrier, maker, .. } = self.receipt;
        std::iter::once(carrier).chain(maker.filter(move |&a| a != carrier))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Account {
    RepairFund,
    Contributor(Actor),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Posting {
    pub tx_id: u64,
    pub account: Account,
    pub amount: i64,
    pub reversal_of: Option<u64>,
}

/// All projections refer to the same commit. One crate identifies one repair.
/// A bridge absent from this index has no committed opening.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub operations: BTreeMap<(Actor, u64), Delivery>,
    pub consumed_crates: BTreeMap<u64, u64>,
    pub bridges: BTreeMap<u64, Repair>,
    pub actor_credits: BTreeMap<Actor, u64>,
    pub potter_memories: BTreeMap<(u64, Actor), Memory>,
    /// Ascending `tx_id`. Within a group the legs are the carrier, then the
    /// maker if that is another actor, then `RepairFund`. A reversal repeats
    /// the order of its original. Every backend must return this order, and
    /// later commits only append to it.
    pub postings: Vec<Posting>,
}

#[derive(Debug)]
pub enum StoreError {
    /// This call did not replace the file.
    Io(io::Error),
    /// The backend was unreachable, timed out or stayed contended, and this
    /// call committed nothing. The file store never returns it.
    Unavailable,
    /// The backend stopped answering during COMMIT, so the change may or may
    /// not be durable. Retry with the identical input to learn the result.
    /// Never compensate. The file store never returns it.
    OutcomeUnknown,
    /// The backend refused with this SQLSTATE and committed nothing. Retrying
    /// will not help. The file store never returns it.
    Rejected(String),
    /// The new history is visible, but its directory sync failed. Look up
    /// the operation before retrying. Never compensate as if it rolled back.
    CommittedButNotSynced(io::Error),
    Malformed,
    StoreFull,
    InvalidDelivery,
    PayloadConflict,
    CrateAlreadyConsumed,
    InvalidReversal,
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<super::ReplaceError> for StoreError {
    fn from(error: super::ReplaceError) -> Self {
        match error {
            super::ReplaceError::BeforeCommit(e) => Self::Io(e),
            super::ReplaceError::CommittedButNotSynced(e) => Self::CommittedButNotSynced(e),
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for StoreError {}

/// A conflict can warrant a fresh transaction even when the final error
/// (for example a unique constraint violation) would be a refusal.
#[derive(Debug)]
pub struct AttemptError {
    pub retry: bool,
    pub error: StoreError,
}

impl From<StoreError> for AttemptError {
    fn from(error: StoreError) -> Self {
        Self {
            retry: false,
            error,
        }
    }
}

/// See sql/0001_transactional_persistence.sql. Each call observes a single
/// revision. On uncertain I/O outcomes retry with the identical input.
pub trait TransactionalStore {
    /// Compare the whole approved delivery before testing crate ownership.
    fn commit(&self, delivery: Delivery) -> Result<Receipt, StoreError>;
    /// One attempt under the commit worker's retry budget. Stores that retry
    /// internally must override this to avoid nesting two retry loops.
    fn commit_attempt(&self, delivery: Delivery) -> Result<Receipt, AttemptError> {
        self.commit(delivery).map_err(Into::into)
    }
    /// Reverse credits only. The original tx_id is the idempotency key.
    /// Returns the new posting group's ID, including on repeated calls.
    fn reverse(&self, tx_id: u64) -> Result<u64, StoreError>;
    fn snapshot(&self) -> Result<Snapshot, StoreError>;
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Change {
    Deliver(Delivery),
    Reverse(u64),
}

/// The ordered changes and their exact legs are durable. Derive all indexes
/// from them on open and reject histories that cannot produce those legs.
#[derive(Default)]
struct History {
    changes: Vec<Change>,
    reversals: BTreeMap<u64, u64>,
    state: Snapshot,
}

impl History {
    // Only called on a private, disposable copy under the file lock.
    fn append(&mut self, change: Change) -> Result<u64, StoreError> {
        let tx_id = self.changes.len() as u64 + 1;
        let (delivery, reversal_of) = match change {
            Change::Deliver(delivery) => {
                let Delivery {
                    command,
                    crate_id,
                    receipt,
                } = delivery;
                delivery.validate()?;
                if self
                    .state
                    .operations
                    .insert((command.actor, command.id), delivery)
                    .is_some()
                {
                    return Err(StoreError::PayloadConflict);
                }
                if self.state.consumed_crates.insert(crate_id, tx_id).is_some() {
                    return Err(StoreError::CrateAlreadyConsumed);
                }
                self.state.bridges.insert(crate_id, Repair::Open(receipt));
                (delivery, None)
            }
            Change::Reverse(original) => {
                let index = usize::try_from(original)
                    .ok()
                    .and_then(|i| i.checked_sub(1));
                let Some(&Change::Deliver(delivery)) = index.and_then(|i| self.changes.get(i))
                else {
                    return Err(StoreError::InvalidReversal);
                };
                if self.reversals.insert(original, tx_id).is_some() {
                    return Err(StoreError::InvalidReversal);
                }
                (delivery, Some(original))
            }
        };
        let mut fund = 0;
        for actor in delivery.contributors() {
            let balance = self.state.actor_credits.entry(actor).or_default();
            let amount = if reversal_of.is_some() {
                *balance = balance.checked_sub(1).ok_or(StoreError::InvalidReversal)?;
                -1
            } else {
                self.state.potter_memories.insert(
                    (delivery.crate_id, actor),
                    Memory::WitnessedDelivery(delivery.receipt),
                );
                *balance = balance.checked_add(1).ok_or(StoreError::StoreFull)?;
                1
            };
            self.state.postings.push(Posting {
                tx_id,
                account: Account::Contributor(actor),
                amount,
                reversal_of,
            });
            fund -= amount;
        }
        self.state.postings.push(Posting {
            tx_id,
            account: Account::RepairFund,
            amount: fund,
            reversal_of,
        });
        self.changes.push(change);
        Ok(tx_id)
    }

    /// `[<schema>,[<changes>]`, the first part of the payload.
    fn write_changes(&self, mut out: impl Write) -> io::Result<()> {
        write!(out, "[{SCHEMA},")?;
        Ok(serde_json::to_writer(out, &self.changes)?)
    }

    /// `,[<postings>]]`, the rest of the payload.
    fn write_postings(&self, mut out: impl Write) -> io::Result<()> {
        out.write_all(b",")?;
        serde_json::to_writer(&mut out, &self.state.postings)?;
        out.write_all(b"]")
    }

    /// `["<BLAKE3 hex>",<payload>]`. Serialize the payload once, straight into
    /// the file buffer, then hash it there and fill in the reserved digest.
    fn encode(&self) -> io::Result<Vec<u8>> {
        // Enough for typical IDs. Longer ones only make the buffer grow.
        let about = 128 + 200 * self.changes.len() + 88 * self.state.postings.len();
        let mut bytes = Vec::with_capacity(about);
        bytes.extend_from_slice(b"[\"");
        bytes.resize(HASH.end, b'0');
        bytes.extend_from_slice(b"\",");
        self.write_changes(&mut bytes)?;
        self.write_postings(&mut bytes)?;
        bytes.push(b']');
        seal_payload(&mut bytes);
        Ok(bytes)
    }

    /// Accept only the exact bytes `encode` writes.
    #[cfg(test)]
    fn decode(bytes: &[u8]) -> Result<Self, StoreError> {
        Self::decode_changes(bytes).map(|(history, _)| history)
    }

    /// Also returns where the list of changes ends: the offset of its bracket.
    fn decode_changes(bytes: &[u8]) -> Result<(Self, usize), StoreError> {
        // The comparison below covers what is skipped here.
        let (_, (schema, changes, _)): (IgnoredAny, (u8, Vec<Change>, IgnoredAny)) =
            serde_json::from_slice(bytes).map_err(|_| StoreError::Malformed)?;
        if schema != SCHEMA {
            return Err(StoreError::Malformed);
        }
        let mut history = Self::default();
        history.changes.reserve_exact(changes.len());
        for change in changes {
            history.append(change).map_err(|_| StoreError::Malformed)?;
        }
        // Require the canonical encoding including the BLAKE3 digest. This
        // also detects missing legs, extra fields and duplicate operations.
        let end = history.matches(bytes).ok_or(StoreError::Malformed)?;
        Ok((history, end))
    }

    /// Whether `bytes` is this history's encoding, without building a second
    /// one. Returns the offset of the bracket that ends the changes.
    fn matches(&self, bytes: &[u8]) -> Option<usize> {
        let payload = bytes.get(PAYLOAD..)?.strip_suffix(b"]")?;
        let mut expected = Expected(payload);
        self.write_changes(&mut expected).ok()?;
        let end = bytes.len() - 1 - expected.0.len() - 1;
        self.write_postings(&mut expected).ok()?;
        let sealed = expected.0.is_empty()
            && bytes.starts_with(b"[\"")
            && bytes[HASH] == *blake3::hash(payload).to_hex().as_bytes()
            && bytes[HASH.end..PAYLOAD] == *b"\",";
        sealed.then_some(end)
    }
}

/// Where the digest's hex and the payload sit in a store file.
const HASH: std::ops::Range<usize> = 2..2 + 2 * blake3::OUT_LEN;
const PAYLOAD: usize = HASH.end + 2;

/// Hash the payload of a complete file image into its reserved digest.
fn seal_payload(bytes: &mut [u8]) {
    let end = bytes.len() - 1;
    let hash = blake3::hash(&bytes[PAYLOAD..end]).to_hex();
    bytes[HASH].copy_from_slice(hash.as_bytes());
}

/// Accepts only a write of the bytes it still holds.
struct Expected<'a>(&'a [u8]);

impl Write for Expected<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(bytes)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A history and the exact file that encodes it.
struct Image {
    history: History,
    bytes: Vec<u8>,
    /// Offset of the bracket that ends the list of changes.
    changes_end: usize,
}

impl Image {
    fn empty() -> io::Result<Self> {
        let history = History::default();
        let bytes = history.encode()?;
        let changes_end = PAYLOAD + "[1,[".len();
        Ok(Self {
            history,
            bytes,
            changes_end,
        })
    }

    fn decode(bytes: Vec<u8>) -> Result<Self, StoreError> {
        let (history, changes_end) = History::decode_changes(&bytes)?;
        Ok(Self {
            history,
            bytes,
            changes_end,
        })
    }

    /// Append to the history and splice the same change into its encoding, as
    /// if it had been encoded again. After an error neither half is usable.
    fn append(&mut self, change: Change) -> Result<u64, StoreError> {
        /// Ends the postings, the payload and the file.
        const TAIL: &[u8] = b"]]]";
        let old = self.history.state.postings.len();
        let id = self.history.append(change)?;
        self.bytes.truncate(self.bytes.len() - TAIL.len());
        for (i, posting) in self.history.state.postings.iter().enumerate().skip(old) {
            if i > 0 {
                self.bytes.push(b',');
            }
            serde_json::to_writer(&mut self.bytes, posting).map_err(io::Error::from)?;
        }
        self.bytes.extend_from_slice(TAIL);
        let mut text = Vec::with_capacity(256);
        if id > 1 {
            text.push(b',');
        }
        serde_json::to_writer(&mut text, &change).map_err(io::Error::from)?;
        let at = self.changes_end;
        self.changes_end += text.len();
        self.bytes.splice(at..at, text);
        seal_payload(&mut self.bytes);
        Ok(id)
    }
}

/// Local bounded fixture. All writers must use the same path and leave the
/// sibling .lock file in place. Locking the replaced inode would lose races.
pub struct FileTransactionalStore {
    path: PathBuf,
    max_bytes: u64,
    /// The file as this handle last read or wrote it, already decoded. Used only
    /// while the file still holds exactly these bytes, so another writer or any
    /// damage is noticed as before. Taken out during a call and put back when the
    /// call leaves it valid.
    last: Mutex<Option<Image>>,
}

impl FileTransactionalStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let store = Self {
            path: std::path::absolute(path)?,
            max_bytes: MAX_STORE_BYTES,
            last: Mutex::new(None),
        };
        // Check before read_locked creates the sibling lock file.
        let invalid = |reason| io::Error::new(io::ErrorKind::InvalidInput, reason);
        let Some(name) = store.path.file_name() else {
            return Err(invalid("missing store file name").into());
        };
        if is_reserved(name) {
            return Err(invalid("store file name contains the reserved .txtmp-").into());
        }
        let (_lock, image) = store.read_locked()?;
        store.keep(image);
        store.sweep_orphans(name)?;
        Ok(store)
    }

    // Under the sibling lock no other writer can be preparing this store.
    // Never follow a link. Require both our name and the uncommitted marker.
    // Anything else, such as a store created before the name was reserved,
    // stays in place even if it is damaged. Leave the older
    // <name>.<pid>.<counter>.tmp files alone. Store `world` cannot tell its
    // own from those of a store named `world.42`.
    fn sweep_orphans(&self, name: &OsStr) -> io::Result<()> {
        for entry in fs::read_dir(self.path.with_file_name(""))? {
            let entry = entry?;
            if is_temp_of(name, &entry.file_name())
                && entry.file_type()?.is_file()
                && is_uncommitted(&entry.path())
            {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn read_locked(&self) -> Result<(File, Image), StoreError> {
        let mut name = self.path.as_os_str().to_owned();
        name.push(".lock");
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(name)?;
        lock.lock()?;
        let last = self.last().take();
        let mut bytes = Vec::new();
        match File::open(&self.path) {
            Ok(file) => {
                // Room for the whole file and for the read that finds its end.
                let len = file.metadata()?.len().min(self.max_bytes);
                bytes.reserve_exact(len as usize + 1);
                file.take(self.max_bytes + 1).read_to_end(&mut bytes)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((lock, Image::empty()?)),
            Err(e) => return Err(e.into()),
        };
        if bytes.len() as u64 > self.max_bytes {
            return Err(StoreError::Malformed);
        }
        let image = match last {
            Some(last) if last.bytes == bytes => last,
            _ => Image::decode(bytes)?,
        };
        Ok((lock, image))
    }

    /// Only locked for a moment, and always while holding the file lock.
    fn last(&self) -> std::sync::MutexGuard<'_, Option<Image>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn keep(&self, image: Image) {
        *self.last() = Some(image);
    }

    /// Keeps the new image only once the file holds it.
    fn persist(&self, mut image: Image, change: Change) -> Result<u64, StoreError> {
        let id = image.append(change)?;
        if image.bytes.len() as u64 > self.max_bytes {
            return Err(StoreError::StoreFull);
        }
        super::replace(&self.path, temp_name, |file| {
            stage(file, &image.bytes)?;
            seal(file, &image.bytes)
        })?;
        self.keep(image);
        Ok(id)
    }
}

impl TransactionalStore for FileTransactionalStore {
    fn commit(&self, delivery: Delivery) -> Result<Receipt, StoreError> {
        let (_lock, image) = self.read_locked()?;
        let key = (delivery.command.actor, delivery.command.id);
        if let Some(&prior) = image.history.state.operations.get(&key) {
            self.keep(image);
            return if prior == delivery {
                Ok(prior.receipt)
            } else {
                Err(StoreError::PayloadConflict)
            };
        }
        self.persist(image, Change::Deliver(delivery))?;
        Ok(delivery.receipt)
    }

    fn reverse(&self, tx_id: u64) -> Result<u64, StoreError> {
        let (_lock, image) = self.read_locked()?;
        if let Some(&id) = image.history.reversals.get(&tx_id) {
            self.keep(image);
            return Ok(id);
        }
        self.persist(image, Change::Reverse(tx_id))
    }

    fn snapshot(&self) -> Result<Snapshot, StoreError> {
        let (_lock, image) = self.read_locked()?;
        let state = image.history.state.clone();
        self.keep(image);
        Ok(state)
    }
}

#[cfg(test)]
pub(crate) use tests::encoding::count_allocations;

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) mod encoding;

    fn delivery() -> Delivery {
        Delivery {
            command: Command {
                actor: Actor::A,
                id: 1,
                action: Intent::Deliver,
            },
            crate_id: 1,
            receipt: Receipt {
                carrier: Actor::A,
                maker: None,
                tick: 100,
            },
        }
    }

    #[test]
    fn temporary_names_round_trip_and_have_one_owner() {
        let [world, numbered] = ["world", "world.42"].map(OsStr::new);
        for (pid, counter) in [(0, 0), (42, 7), (u32::MAX, u64::MAX)] {
            for (owner, other) in [(world, numbered), (numbered, world)] {
                let temp = temp_name(owner, pid, counter);
                assert!(is_temp_of(owner, &temp));
                assert!(!is_temp_of(other, &temp));
                assert!(is_reserved(&temp));
            }
        }
        for foreign in [
            "world",
            "world.42.0.tmp",
            "world.42.tmp",
            "world.txtmp-",
            "world.txtmp-1",
            "world.txtmp-1-",
            "world.txtmp--1",
            "world.txtmp-01-2",
            "world.txtmp-+1-2",
            "world.txtmp-1-2-3",
            "world.txtmp-1-2.lock",
            "world.txtmp-4294967296-0",
            "World.txtmp-1-2",
        ] {
            assert!(!is_temp_of(world, OsStr::new(foreign)), "{foreign}");
        }
        assert!(is_reserved(OsStr::new("world.TxTmp-backup")));
        assert!(!is_reserved(numbered));
        assert!(!is_reserved(OsStr::new("world.txtmp")));
    }

    #[test]
    fn only_a_staged_temporary_is_marked_uncommitted() {
        let mut history = History::default();
        let empty = history.encode().unwrap();
        history.append(Change::Deliver(delivery())).unwrap();
        for bytes in [empty, history.encode().unwrap()] {
            let path = std::env::temp_dir().join(format!("elnath-staged-{}", std::process::id()));
            let mut file = File::create_new(&path).unwrap();
            assert!(!is_uncommitted(&path));
            stage(&mut file, &bytes).unwrap();
            assert!(is_uncommitted(&path));
            let staged = fs::read(&path).unwrap();
            assert!(matches!(
                History::decode(&staged),
                Err(StoreError::Malformed)
            ));
            seal(&mut file, &bytes).unwrap();
            assert!(!is_uncommitted(&path));
            assert_eq!(fs::read(&path).unwrap(), bytes);
            drop(file);
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn neither_staging_nor_sealing_publishes_a_partial_schema_one_history() {
        assert_eq!(SCHEMA, 1);
        let dir = std::env::temp_dir().join(format!("elnath-interrupt-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("world");
        let store = FileTransactionalStore::open(&path).unwrap();
        store.commit(delivery()).unwrap();
        let before = fs::read(&path).unwrap();
        let mut next = History::decode(&before).unwrap();
        next.append(Change::Reverse(1)).unwrap();
        let bytes = next.encode().unwrap();
        for sealed in [false, true] {
            let result = super::super::replace(&path, temp_name, |file| {
                stage(file, &bytes)?;
                if sealed {
                    seal(file, &bytes)?;
                }
                Err(io::Error::other("interrupted before sync"))
            });
            assert!(matches!(
                result,
                Err(super::super::ReplaceError::BeforeCommit(_))
            ));
            assert_eq!(fs::read(&path).unwrap(), before);
            let reopened = FileTransactionalStore::open(&path).unwrap();
            assert_eq!(
                reopened.snapshot().unwrap(),
                History::decode(&before).unwrap().state
            );
        }
        store.reverse(1).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(
            FileTransactionalStore::open(&path)
                .unwrap()
                .snapshot()
                .unwrap(),
            next.state
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn store_full_preserves_the_last_commit() {
        let dir = std::env::temp_dir().join(format!("elnath-full-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("world");
        let mut store = FileTransactionalStore::open(&path).unwrap();
        let first = delivery();
        store.commit(first).unwrap();
        let bytes = fs::read(&path).unwrap();
        // Exercise the exact boundary without allocating a 16 MiB fixture.
        store.max_bytes = bytes.len() as u64;
        let mut second = first;
        second.command.id += 1;
        second.crate_id += 1;
        assert!(matches!(store.commit(second), Err(StoreError::StoreFull)));
        assert!(matches!(store.reverse(1), Err(StoreError::StoreFull)));
        assert_eq!(store.commit(first).unwrap(), first.receipt);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_file(path.with_extension("lock")).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn resealed_unbalanced_or_duplicate_history_is_invalid() {
        let change = Change::Deliver(delivery());
        let mut history = History::default();
        history.append(change).unwrap();
        history.state.postings[0].amount += 1;
        assert!(matches!(
            History::decode(&history.encode().unwrap()),
            Err(StoreError::Malformed)
        ));
        history.state.postings[0].amount -= 1;
        history.changes.push(change);
        assert!(matches!(
            History::decode(&history.encode().unwrap()),
            Err(StoreError::Malformed)
        ));
    }

    /// `n` deliveries with every kind of contributor, claim and size of ID.
    fn numbered(n: u64) -> Delivery {
        let [carrier, other] = match n % 2 {
            0 => [Actor::A, Actor::B],
            _ => [Actor::B, Actor::A],
        };
        Delivery {
            command: Command {
                actor: carrier,
                id: if n == 7 { u64::MAX } else { n },
                action: match n % 4 {
                    0 => Intent::Deliver,
                    _ => Intent::DeliverAt(n),
                },
            },
            crate_id: n << 20,
            receipt: Receipt {
                carrier,
                maker: [None, Some(carrier), Some(other)][(n % 3) as usize],
                tick: n * 60,
            },
        }
    }

    #[test]
    fn a_spliced_image_is_what_encoding_or_decoding_again_would_give() {
        let mut image = Image::empty().unwrap();
        let same = |image: &Image| {
            assert_eq!(image.bytes, image.history.encode().unwrap());
            let again = Image::decode(image.bytes.clone()).unwrap();
            assert_eq!(again.changes_end, image.changes_end);
            assert_eq!(again.history.state, image.history.state);
            assert_eq!(again.history.reversals, image.history.reversals);
        };
        same(&image);
        for n in 1..=40 {
            image.append(Change::Deliver(numbered(n))).unwrap();
            same(&image);
            if n % 5 == 0 {
                let deliver = image.history.changes.len() as u64;
                image.append(Change::Reverse(deliver)).unwrap();
                same(&image);
            }
        }
    }

    #[test]
    fn a_kept_image_never_hides_a_refusal_damage_or_another_writer() {
        let dir = std::env::temp_dir().join(format!("elnath-kept-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("world");
        let [store, other] = [(); 2].map(|()| FileTransactionalStore::open(&path).unwrap());
        store.commit(numbered(1)).unwrap();
        // Refused changes touch the taken history, so it must not come back.
        let mut twice = numbered(2);
        twice.crate_id = numbered(1).crate_id;
        let mut conflict = numbered(1);
        conflict.receipt.tick += 1;
        for _ in 0..2 {
            assert!(matches!(
                store.commit(twice),
                Err(StoreError::CrateAlreadyConsumed)
            ));
            assert!(matches!(
                store.commit(conflict),
                Err(StoreError::PayloadConflict)
            ));
            assert!(matches!(store.reverse(9), Err(StoreError::InvalidReversal)));
        }
        assert_eq!(store.snapshot().unwrap().operations.len(), 1);
        other.commit(numbered(2)).unwrap();
        assert_eq!(store.reverse(2).unwrap(), 3);
        assert_eq!(store.snapshot().unwrap(), other.snapshot().unwrap());
        // Damage of the same length, after this handle has kept the file.
        let good = fs::read(&path).unwrap();
        let mut bad = good.clone();
        bad[100] ^= 1;
        fs::write(&path, &bad).unwrap();
        assert!(matches!(store.snapshot(), Err(StoreError::Malformed)));
        assert!(matches!(
            store.commit(numbered(3)),
            Err(StoreError::Malformed)
        ));
        assert_eq!(fs::read(&path).unwrap(), bad);
        fs::write(&path, &good).unwrap();
        assert_eq!(store.snapshot().unwrap(), other.snapshot().unwrap());
        // A removed file is an empty store again, whatever was kept.
        fs::remove_file(&path).unwrap();
        assert_eq!(store.snapshot().unwrap(), Snapshot::default());
        fs::remove_dir_all(dir).unwrap();
    }
}
