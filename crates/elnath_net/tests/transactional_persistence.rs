use elnath_core::{
    Actor::{self, A, B},
    Command, Effect, Intent, Memory,
};
use elnath_net::{
    CommitStats, LOOPBACK_KEY, LOOPBACK_SEAT_KEY, SeatToken, ZoneView, client, commit_repairs,
    commit_worker::{CommitOutcome, CommitRequest, CommitWorker, CommitWorkerConfig, WorkerEnd},
    credentials, join_udp, load_atlas,
    pg_store::{DATABASE_URL_ENV, PgOpenError, PgStore},
    replay, submit,
    tx_store::{
        Account, Delivery, FileTransactionalStore, Snapshot, StoreError, TransactionalStore,
    },
    unix_now,
};
use elnath_sim::{Game, Repair};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fmt::Debug,
    fs,
    io::{self, BufRead, BufReader, Read},
    path::PathBuf,
    process,
    sync::{Barrier, mpsc},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod common;
use common::{Udp, addr, udp::turn};
#[path = "common/fake_pg.rs"]
mod fake_pg;
use fake_pg::{Cut, FakePg};

/// One isolated world on one backend. The contract below only uses this trait
/// and TransactionalStore. Transaction IDs are ordered and never assumed dense
/// because a rolled-back PostgreSQL transaction leaves an identity gap.
trait StoreHarness: Sized {
    type Store: TransactionalStore + Send;
    type Image: PartialEq + Debug;

    /// Create an empty world. `name` is unique per test in this process.
    fn new(name: &str) -> Self;
    /// Enough for another process to connect to the same world.
    fn locator(&self) -> OsString;
    /// Open an independent handle, as a restarted server would.
    fn connect(locator: &OsStr) -> Self::Store;
    /// The raw durable contents. Equal images prove a call wrote nothing.
    fn image(&self) -> Self::Image;
    /// Compare raw contents with a world that ran only the winning commit.
    /// Skip backends where a rollback leaves harmless traces.
    fn assert_same_contents(&self, _control: &Self) {}

    fn open(&self) -> Self::Store {
        Self::connect(&self.locator())
    }
}

/// Run every contract test against one harness. Invoke at the crate root. The
/// optional bracketed attribute applies to each test.
macro_rules! store_contract {
    ($backend:ident, $harness:ty) => {
        store_contract!($backend, $harness, [cfg(test)]);
    };
    ($backend:ident, $harness:ty, $attribute:tt) => {
        mod $backend {
            use super::*;

            #[test]
            #$attribute
            fn crash_after_commit_before_reply() {
                contract::crash_after_commit_before_reply::<$harness>(concat!(
                    stringify!($backend),
                    "::crash_after_commit_before_reply"
                ));
            }

            store_contract!(@each $harness, $attribute,
                two_actors_race_for_one_crate,
                payload_conflict_precedes_crate_check_and_ids_are_actor_scoped,
                reversal_conserves_credits_and_preserves_history,
                solo_maker_has_one_credit_and_invalid_inputs_leave_no_footprint,
            );
        }
    };
    (@each $harness:ty, $attribute:tt, $($test:ident),+ $(,)?) => {
        $(
            #[test]
            #$attribute
            fn $test() {
                contract::$test::<$harness>();
            }
        )+
    };
}

store_contract!(file_store, FileHarness);
store_contract!(
    postgres_store,
    PgHarness,
    [ignore = "live_postgres_when_configured runs this if ELNATH_DATABASE_URL is set"]
);

struct FileHarness(PathBuf);

impl FileHarness {
    fn bytes(&self) -> Vec<u8> {
        self.image().unwrap()
    }
}

impl StoreHarness for FileHarness {
    type Store = FileTransactionalStore;
    type Image = Option<Vec<u8>>;

    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("elnath-tx-{}-{name}", process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir.join("world"))
    }

    fn locator(&self) -> OsString {
        self.0.clone().into()
    }

    fn connect(locator: &OsStr) -> Self::Store {
        FileTransactionalStore::open(locator).unwrap()
    }

    /// None until the first commit creates the file.
    fn image(&self) -> Self::Image {
        match fs::read(&self.0) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => panic!("{e}"),
        }
    }

    fn assert_same_contents(&self, control: &Self) {
        assert_eq!(self.bytes(), control.bytes());
    }
}

impl Drop for FileHarness {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(self.0.with_extension("lock"));
        let _ = fs::remove_dir(self.0.parent().unwrap());
    }
}

/// A new schema in the database at ELNATH_DATABASE_URL, dropped afterwards.
struct PgHarness(String);

impl PgHarness {
    /// A second session for inspecting and disturbing the world. PgStore has
    /// already checked that the URL is local. Discard the driver's error,
    /// which can name the user.
    fn try_admin() -> Option<postgres::Client> {
        let url = std::env::var(DATABASE_URL_ENV).ok()?;
        postgres::Client::connect(&url, postgres::NoTls).ok()
    }

    fn admin(&self) -> postgres::Client {
        Self::try_admin().expect("the test session could not connect")
    }
}

impl StoreHarness for PgHarness {
    type Store = PgStore;
    type Image = Vec<Vec<String>>;

    fn new(name: &str) -> Self {
        // A crashed run can leave its schema behind and its PID can recur.
        let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let schema = format!(
            "elnath_test_{}_{}_{name}",
            process::id(),
            started.as_micros()
        );
        PgStore::open(&schema).unwrap();
        Self(schema)
    }

    fn locator(&self) -> OsString {
        self.0.clone().into()
    }

    fn connect(locator: &OsStr) -> Self::Store {
        PgStore::open(locator.to_str().unwrap()).unwrap()
    }

    /// Every row of every table. A rollback can leave a gap in the identity
    /// sequence, so that is not part of the contents.
    fn image(&self) -> Self::Image {
        let mut admin = self.admin();
        [
            "schema_migrations",
            "ledger_transactions",
            "operation_receipts",
            "consumed_crates",
            "bridge_state",
            "actor_credits",
            "npc_memories",
            "ledger_postings",
        ]
        .map(|table| {
            let sql = format!("SELECT t::text FROM {}.{table} AS t ORDER BY 1", self.0);
            let rows = admin.query(&sql, &[]).unwrap();
            rows.iter().map(|row| row.get(0)).collect()
        })
        .into()
    }
}

impl Drop for PgHarness {
    fn drop(&mut self) {
        // A panic here during a failing test would abort the whole run.
        if let Some(mut admin) = Self::try_admin() {
            let _ = admin.batch_execute(&format!("DROP SCHEMA {} CASCADE", self.0));
        }
    }
}

/// `#[ignore]` is fixed at compile time, so this always-enabled test starts
/// the ignored ones. Without a database it passes and proves nothing.
#[test]
fn live_postgres_when_configured() {
    if std::env::var_os(DATABASE_URL_ENV).is_none() {
        eprintln!("SKIPPED: {DATABASE_URL_ENV} is not set, so no SQL was run");
        return;
    }
    let run = process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "postgres_store"])
        .env_remove(PHASE)
        .env_remove(FAKE_TOKEN)
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&run.stdout);
    eprintln!("{output}{}", String::from_utf8_lossy(&run.stderr));
    assert!(run.status.success());
    // A renamed module would otherwise match no tests and still succeed.
    assert!(output.contains("test result: ok. 8 passed"));
}

#[test]
#[ignore = "live_postgres_when_configured runs this if ELNATH_DATABASE_URL is set"]
fn postgres_store_reopens_without_changes_and_rejects_an_edited_migration() {
    let world = PgHarness::new("migrate");
    let original = world.image();
    assert_eq!(original[0].len(), 1);
    world.open();
    assert_eq!(world.image(), original);
    let mut admin = world.admin();
    let table = format!("{}.schema_migrations", world.0);
    admin
        .batch_execute(&format!("UPDATE {table} SET checksum = 'edited'"))
        .unwrap();
    assert!(matches!(
        PgStore::open(&world.0),
        Err(PgOpenError::ChecksumMismatch(1))
    ));
    admin
        .batch_execute(&format!("UPDATE {table} SET version = 99"))
        .unwrap();
    assert!(matches!(
        PgStore::open(&world.0),
        Err(PgOpenError::UnknownMigration(99))
    ));
}

#[test]
#[ignore = "live_postgres_when_configured runs this if ELNATH_DATABASE_URL is set"]
fn postgres_store_reconnects_after_its_session_is_terminated() {
    let world = PgHarness::new("reconnect");
    let store = world.open();
    let approved = delivery(B, Some(A));
    store.commit(approved).unwrap();
    let before = store.snapshot().unwrap();
    // The store names its session after the schema.
    let ended = world
        .admin()
        .execute(
            "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
             WHERE application_name = $1",
            &[&world.0],
        )
        .unwrap();
    // The session that created the world may still be closing.
    assert!(ended >= 1);
    assert_eq!(store.snapshot().unwrap(), before);
    assert_eq!(store.commit(approved).unwrap(), approved.receipt);
}

#[test]
#[ignore = "live_postgres_when_configured runs this if ELNATH_DATABASE_URL is set"]
fn postgres_store_times_out_on_a_held_lock_and_recovers() {
    let world = PgHarness::new("timeout");
    let store = world.open();
    let original = world.image();
    let approved = delivery(A, None);
    let mut admin = world.admin();
    let mut blocker = admin.transaction().unwrap();
    blocker
        .batch_execute(&format!("LOCK TABLE {}.ledger_transactions", world.0))
        .unwrap();
    assert!(matches!(
        store.commit(approved),
        Err(StoreError::Unavailable)
    ));
    blocker.rollback().unwrap();
    assert_eq!(world.image(), original);
    assert_eq!(store.commit(approved).unwrap(), approved.receipt);
}

// Get the approved packet from the actual simulation, including the tick,
// maker provenance and claim. Every run uses the same delivery operation ID.
fn delivery(carrier: Actor, maker: Option<Actor>) -> Delivery {
    use Intent::*;
    let mut game = Game::new().unwrap();
    let mut id = 0;
    let mut play = |actor, action| {
        id += 1;
        assert_eq!(
            game.submit(Command { actor, id, action }),
            Ok(Effect::Progress)
        );
    };
    play(carrier, Join);
    if let Some(maker) = maker {
        if maker != carrier {
            play(maker, Join);
        }
        play(maker, Cache);
        play(maker, Craft);
        if maker != carrier {
            play(maker, Offer);
            play(carrier, Take);
        }
        play(carrier, Ford);
        play(carrier, Wait(90));
        play(carrier, Wade);
    } else {
        play(carrier, Ridge);
    }
    play(carrier, Pickup);
    play(carrier, Home);
    let command = Command {
        actor: carrier,
        id: 50,
        action: Deliver,
    };
    let Effect::Repaired(receipt) = game.submit(command).unwrap() else {
        panic!("expected a delivery");
    };
    assert_eq!(receipt.maker, maker);
    Delivery {
        command,
        crate_id: 17,
        receipt,
    }
}

/// What every backend must guarantee.
mod contract {
    use super::*;

    /// Rank the transaction IDs so worlds with different gaps compare equal.
    pub fn dense_ids(mut state: Snapshot) -> Snapshot {
        let ids: BTreeSet<_> = state.postings.iter().map(|leg| leg.tx_id).collect();
        let rank: BTreeMap<_, _> = ids.into_iter().zip(1..).collect();
        for id in state.consumed_crates.values_mut() {
            *id = rank[id];
        }
        for leg in &mut state.postings {
            leg.tx_id = rank[&leg.tx_id];
            leg.reversal_of = leg.reversal_of.map(|id| rank[&id]);
        }
        state
    }

    /// `test` is this test's full name, used to rerun it as the crashing writer.
    pub fn crash_after_commit_before_reply<H: StoreHarness>(test: &str) {
        const CHILD: &str = "ELNATH_TX_CRASH_TEST_LOCATOR";
        let approved = delivery(B, Some(A));
        if let Some(locator) = std::env::var_os(CHILD) {
            let store = H::connect(&locator);
            store.commit(approved).unwrap();
            // Terminate without sending the reply or running destructors.
            process::exit(23);
        }
        let world = H::new("crash");
        let exit = process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--include-ignored"])
            .env(CHILD, world.locator())
            .output()
            .unwrap();
        assert_eq!(exit.status.code(), Some(23), "{exit:?}");
        let original = world.image();
        let store = world.open();
        let before = store.snapshot().unwrap();
        assert_eq!(before.operations.len(), 1);
        assert_eq!(before.consumed_crates.len(), 1);
        assert_eq!(before.bridges[&17], Repair::Open(approved.receipt));
        assert_eq!(before.potter_memories.len(), 2);
        for actor in [A, B] {
            assert_eq!(before.actor_credits[&actor], 1);
            assert_eq!(
                before.potter_memories[&(17, actor)],
                Memory::WitnessedDelivery(approved.receipt)
            );
        }
        assert_eq!(store.commit(approved).unwrap(), approved.receipt);
        assert_eq!(store.snapshot().unwrap(), before);
        // The reopened world still owns the operation ID.
        for reused in [
            Delivery {
                crate_id: 18,
                ..approved
            },
            delivery(B, None),
        ] {
            assert!(matches!(
                store.commit(reused),
                Err(StoreError::PayloadConflict)
            ));
        }
        assert_eq!(store.snapshot().unwrap(), before);
        assert_eq!(world.image(), original);
    }

    pub fn two_actors_race_for_one_crate<H: StoreHarness>() {
        let world = H::new("race");
        let barrier = Barrier::new(2);
        let packets = [delivery(A, None), delivery(B, None)];
        let results = thread::scope(|scope| {
            let handles = packets.map(|packet| {
                let store = world.open();
                let gate = &barrier;
                scope.spawn(move || {
                    gate.wait();
                    store.commit(packet)
                })
            });
            handles.map(|h| h.join().unwrap())
        });
        let winner = match results {
            [Ok(r), Err(StoreError::CrateAlreadyConsumed)] if r == packets[0].receipt => packets[0],
            [Err(StoreError::CrateAlreadyConsumed), Ok(r)] if r == packets[1].receipt => packets[1],
            other => panic!("expected one commit and one rollback: {other:?}"),
        };
        let control = H::new("winner");
        control.open().commit(winner).unwrap();
        world.assert_same_contents(&control);
        assert_eq!(
            dense_ids(world.open().snapshot().unwrap()),
            dense_ids(control.open().snapshot().unwrap())
        );
    }

    pub fn payload_conflict_precedes_crate_check_and_ids_are_actor_scoped<H: StoreHarness>() {
        let world = H::new("conflict");
        let store = world.open();
        let approved = delivery(A, None);
        store.commit(approved).unwrap();
        let original = world.image();
        let mut changed = approved;
        changed.command.action = Intent::DeliverAt(2);
        for conflicting in [
            changed,
            Delivery {
                crate_id: 18,
                ..approved
            },
            delivery(A, Some(A)),
        ] {
            assert!(matches!(
                store.commit(conflicting),
                Err(StoreError::PayloadConflict)
            ));
            assert_eq!(world.image(), original);
        }
        let mut next = delivery(B, None);
        next.crate_id = 18;
        store.commit(next).unwrap();
        assert_eq!(world.open().snapshot().unwrap().operations.len(), 2);
    }

    pub fn reversal_conserves_credits_and_preserves_history<H: StoreHarness>() {
        let world = H::new("ledger");
        let store = world.open();
        let approved = delivery(B, Some(A));
        store.commit(approved).unwrap();
        let before = store.snapshot().unwrap();
        let tx = before.consumed_crates[&17];
        let reversal = store.reverse(tx).unwrap();
        assert_ne!(tx, reversal);
        let after = world.open().snapshot().unwrap();
        assert_eq!(after.bridges, before.bridges);
        assert_eq!(after.consumed_crates, before.consumed_crates);
        assert_eq!(after.operations, before.operations);
        assert_eq!(after.potter_memories, before.potter_memories);
        assert_eq!(after.actor_credits, [(A, 0), (B, 0)].into());
        assert_eq!(after.postings.len(), 6);
        let (old, new) = after.postings.split_at(3);
        assert_eq!(old, before.postings);
        assert_eq!(old.iter().map(|p| p.amount).sum::<i64>(), 0);
        assert_eq!(new.iter().map(|p| p.amount).sum::<i64>(), 0);
        for leg in old {
            assert_eq!(leg.tx_id, tx);
            assert_eq!(leg.reversal_of, None);
            assert_eq!(
                leg.amount,
                if leg.account == Account::RepairFund {
                    -2
                } else {
                    1
                }
            );
            assert!(new.iter().any(|p| p.tx_id == reversal
                && p.reversal_of == Some(tx)
                && p.account == leg.account
                && p.amount == -leg.amount));
        }
        assert_eq!(world.open().reverse(tx).unwrap(), reversal);
        assert_eq!(store.commit(approved).unwrap(), approved.receipt);
        for bad in [0, reversal, u64::MAX] {
            assert!(matches!(
                store.reverse(bad),
                Err(StoreError::InvalidReversal)
            ));
        }
        assert_eq!(store.snapshot().unwrap(), after);
    }

    pub fn solo_maker_has_one_credit_and_invalid_inputs_leave_no_footprint<H: StoreHarness>() {
        let world = H::new("solo");
        let store = world.open();
        let empty = world.image();
        let approved = delivery(A, Some(A));
        let mut bad = approved;
        bad.command.actor = B;
        assert!(matches!(
            store.commit(bad),
            Err(StoreError::InvalidDelivery)
        ));
        assert_eq!(store.snapshot().unwrap(), Snapshot::default());
        assert_eq!(world.image(), empty);
        store.commit(approved).unwrap();
        let state = store.snapshot().unwrap();
        assert_eq!(state.actor_credits, [(A, 1)].into());
        assert_eq!(state.potter_memories.len(), 1);
        assert_eq!(state.postings.len(), 2);
    }
}

#[test]
fn malformed_file_survives_open_and_stale_writer() {
    let file = FileHarness::new("damage");
    let store = file.open();
    let approved = delivery(A, None);
    store.commit(approved).unwrap();
    let mut corrupt = file.bytes();
    // Change only the first hex character of the BLAKE3 digest.
    corrupt[2] = if corrupt[2] == b'0' { b'1' } else { b'0' };
    for bytes in [b"".as_slice(), b"truncated", &corrupt] {
        fs::write(&file.0, bytes).unwrap();
        assert!(matches!(
            FileTransactionalStore::open(&file.0),
            Err(StoreError::Malformed)
        ));
        assert!(matches!(store.commit(approved), Err(StoreError::Malformed)));
        assert_eq!(file.bytes(), bytes);
    }
}

/// The header of a temporary file whose writer exited before finishing it.
const UNCOMMITTED: &[u8] = b"elnath-tx-store uncommitted\n[]";

/// Versions before the name reservation could create such a store.
#[test]
fn opening_a_store_never_deletes_a_sibling_store_with_a_temporary_name() {
    let file = FileHarness::new("legacy-sibling");
    let source = file.0.with_file_name("source");
    let sibling = file.0.with_file_name("world.txtmp-42-0");
    let store = FileTransactionalStore::open(&source).unwrap();
    store.commit(delivery(B, Some(A))).unwrap();
    let valid = fs::read(&source).unwrap();
    // A damaged, empty or unrelated file is not provably ours either.
    for bytes in [&valid[..], &valid[..valid.len() / 2], b"", b"notes"] {
        fs::write(&sibling, bytes).unwrap();
        let world = file.open();
        world.commit(delivery(A, None)).unwrap();
        file.open();
        assert_eq!(fs::read(&sibling).unwrap(), bytes);
    }
    // The surviving bytes are still a working store.
    fs::write(&sibling, &valid).unwrap();
    file.open();
    fs::rename(&sibling, &source).unwrap();
    assert_eq!(store.snapshot().unwrap().operations.len(), 1);
    for path in [source.with_extension("lock"), source] {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn reopen_sweeps_only_orphaned_store_temporaries() {
    let file = FileHarness::new("orphans");
    let store = file.open();
    let approved = delivery(A, None);
    store.commit(approved).unwrap();
    let committed = file.bytes();
    let dir = file.0.parent().unwrap();
    let stale = [dir.join("world.txtmp-42-0"), dir.join("world.txtmp-53-7")];
    let others = [
        dir.join("world.42.0.tmp"),
        dir.join("world.txtmp-backup"),
        dir.join("world.txtmp-42-0.bak"),
        dir.join("world2.txtmp-42-0"),
    ];
    for path in stale.iter().chain(&others) {
        fs::write(path, UNCOMMITTED).unwrap();
    }
    let folder = dir.join("world.txtmp-1-2");
    fs::create_dir(&folder).unwrap();
    assert_eq!(file.open().commit(approved).unwrap(), approved.receipt);
    assert_eq!(file.bytes(), committed);
    for path in stale {
        assert!(!path.exists());
    }
    for path in others {
        assert_eq!(fs::read(&path).unwrap(), UNCOMMITTED);
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(folder).unwrap();
}

#[test]
fn numbered_sibling_stores_never_sweep_each_other() {
    let file = FileHarness::new("siblings");
    let numbered = file.0.with_file_name("world.42");
    let temp = |store: &str| file.0.with_file_name(format!("{store}.txtmp-7-0"));
    let [ours, theirs] = ["world", "world.42"].map(temp);
    // An older world.42 writer used this name, which also fits store `world`.
    let legacy = file.0.with_file_name("world.42.0.tmp");
    for path in [&ours, &theirs, &legacy] {
        fs::write(path, UNCOMMITTED).unwrap();
    }
    file.open();
    assert!(!ours.exists());
    assert!(theirs.exists() && legacy.exists());

    fs::write(&ours, UNCOMMITTED).unwrap();
    FileTransactionalStore::open(&numbered).unwrap();
    assert!(!theirs.exists());
    assert!(ours.exists() && legacy.exists());

    for path in [ours, legacy, file.0.with_file_name("world.42.lock")] {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn reserved_store_names_are_rejected_without_a_footprint() {
    let file = FileHarness::new("reserved");
    for name in ["world.txtmp-1-2", "world.txtmp-", "a.TXTMP-b"] {
        assert!(
            matches!(
                FileTransactionalStore::open(file.0.with_file_name(name)),
                Err(StoreError::Io(e)) if e.kind() == io::ErrorKind::InvalidInput
            ),
            "{name}"
        );
    }
    assert_eq!(fs::read_dir(file.0.parent().unwrap()).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn windows_sharing_violation_preserves_bytes_and_removes_temporary() {
    use std::os::windows::fs::OpenOptionsExt;

    let file = FileHarness::new("sharing");
    let store = file.open();
    store.commit(delivery(A, None)).unwrap();
    let original = file.bytes();
    // FILE_SHARE_READ permits reloading the history, but denies replacement.
    let guard = fs::File::options()
        .read(true)
        .share_mode(1)
        .open(&file.0)
        .unwrap();
    assert!(matches!(store.reverse(1), Err(StoreError::Io(_))));
    assert_eq!(file.bytes(), original);
    assert_eq!(fs::read_dir(file.0.parent().unwrap()).unwrap().count(), 2);
    drop(guard);
    assert_eq!(store.reverse(1).unwrap(), 2);
}

#[test]
fn postgres_schema_has_transaction_keys_and_deferred_conservation() {
    let sql = include_str!("../sql/0001_transactional_persistence.sql");
    assert!(sql.contains("SELECT pg_advisory_xact_lock(original_tx_id)"));
    let ddl = sql
        .lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    // The migration runner owns the transaction. PL/pgSQL blocks open with a
    // bare BEGIN, so only statements count here.
    for control in ["BEGIN;", "COMMIT;", "ROLLBACK;", "START TRANSACTION"] {
        assert!(!ddl.contains(control), "{control}");
    }
    for (table, key) in [
        ("operation_receipts", "PRIMARY KEY (actor_id, operation_id)"),
        ("consumed_crates", "PRIMARY KEY (crate_id)"),
        ("bridge_state", "crate_id uint64 PRIMARY KEY"),
        ("actor_credits", "actor_id text PRIMARY KEY"),
        ("npc_memories", "PRIMARY KEY (npc_id, crate_id, actor_id)"),
        ("ledger_transactions", "reversal_of bigint UNIQUE"),
        ("ledger_postings", "PRIMARY KEY (tx_id, account)"),
    ] {
        let (_, definition) = ddl.split_once(&format!("CREATE TABLE {table} (")).unwrap();
        assert!(
            definition.split_once(';').unwrap().0.contains(key),
            "{table}"
        );
        if table == "operation_receipts" {
            assert!(
                definition
                    .split_once(';')
                    .unwrap()
                    .0
                    .contains("UNIQUE (crate_id)")
            );
        }
        if table != "actor_credits" {
            for (event, level) in [("UPDATE OR DELETE", "ROW"), ("TRUNCATE", "STATEMENT")] {
                assert!(ddl.contains(&format!(
                    "BEFORE {event} ON {table} FOR EACH {level} EXECUTE FUNCTION forbid_ledger_edits()"
                )), "{event} on {table}");
            }
        }
    }
    assert!(ddl.contains("INSERT INTO actor_credits (actor_id, balance) VALUES ('A', 0), ('B', 0) ON CONFLICT DO NOTHING"));
    // UPDATE stays allowed, so match every trigger on this table.
    let guards: Vec<_> = ddl
        .split(';')
        .filter(|s| s.contains(" BEFORE ") && s.contains(" ON actor_credits "))
        .map(|s| s.split_once(" BEFORE ").unwrap().1)
        .collect();
    assert_eq!(
        guards,
        [
            "DELETE ON actor_credits FOR EACH ROW EXECUTE FUNCTION forbid_ledger_edits()",
            "TRUNCATE ON actor_credits FOR EACH STATEMENT EXECUTE FUNCTION forbid_ledger_edits()",
        ]
    );
    assert!(ddl.contains(
        "CREATE INDEX ledger_postings_account ON ledger_postings (account) INCLUDE (amount);"
    ));
    // The deferred witness check looks memories up by these two columns.
    assert!(ddl.contains("CREATE INDEX npc_memories_tx_actor ON npc_memories (tx_id, actor_id);"));
    // Every function must keep the world schema it was created in, with
    // pg_temp last so a temporary table cannot shadow a world table.
    let pin = ddl
        .find(
            "SELECT set_config('search_path', quote_ident(current_schema()) || ', pg_temp', true);",
        )
        .unwrap();
    assert!(pin < ddl.find("CREATE ").unwrap());
    let functions: Vec<_> = ddl.split("CREATE FUNCTION ").skip(1).collect();
    assert_eq!(functions.len(), 3);
    for definition in functions {
        let (name, rest) = definition.split_once("()").unwrap();
        assert!(
            rest.starts_with(
                " RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$"
            ),
            "{name}"
        );
    }
    let function = |name: &str| {
        ddl.split_once(&format!("CREATE FUNCTION {name}()"))
            .unwrap()
            .1
            .split_once("END; $$;")
            .unwrap()
            .0
    };
    let balance = function("check_balance");
    for scoped in [
        "IF TG_TABLE_NAME = 'ledger_postings' THEN touched := NEW.account; ELSE touched := NEW.actor_id; END IF;",
        "(SELECT balance FROM actor_credits WHERE actor_id = touched) IS DISTINCT FROM (SELECT coalesce(sum(amount), 0) FROM ledger_postings WHERE account = touched)",
    ] {
        assert!(balance.contains(scoped), "{scoped}");
    }
    for event in [
        "AFTER INSERT ON ledger_postings",
        "AFTER INSERT OR UPDATE ON actor_credits",
    ] {
        assert!(
            ddl.contains(&format!(
                "{event} DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_balance();"
            )),
            "{event}"
        );
    }
    let check = function("check_posting_group");
    assert!(!check.contains("c.balance"));
    for invariant in [
        "NOT EXISTS (SELECT 1 FROM consumed_crates WHERE tx_id = NEW.tx_id AND crate_id = delivery.crate_id)",
        "NOT EXISTS (SELECT 1 FROM bridge_state WHERE tx_id = NEW.tx_id)",
        "c.actor_id = delivery.actor_id OR c.actor_id IS NOT DISTINCT FROM delivery.maker",
        "<> EXISTS (SELECT 1 FROM npc_memories WHERE tx_id = NEW.tx_id AND actor_id = c.actor_id)",
    ] {
        assert!(check.contains(invariant), "{invariant}");
    }
    assert!(ddl.contains("AFTER INSERT ON npc_memories DEFERRABLE INITIALLY DEFERRED"));
    assert!(ddl.contains("UNIQUE (reversal_of, account)"));
    assert!(ddl.contains("sum(amount) <> 0"));
    assert!(ddl.contains("AFTER INSERT ON ledger_postings DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_posting_group();"));
}

/// Set to the phase that a child process of the tests below should run.
const PHASE: &str = "ELNATH_PG_RECOVERY_PHASE";
/// The token of the fake server that the child must be talking to.
const FAKE_TOKEN: &str = "ELNATH_PG_RECOVERY_FAKE_TOKEN";
const WORLD: &str = "world";
/// A phase makes several commits in a debug build.
const PHASE_LIMIT: Duration = Duration::from_secs(30);
/// Above the store's 5 s connect and statement limits.
const SERVER_LIMIT: Duration = Duration::from_secs(10);
const EXIT_POLL: Duration = Duration::from_millis(10);

/// The phase to run, or None in the parent. Phases write to a fixed schema, so
/// refuse one unless the database is the parent's own fake. A phase and a URL
/// inherited from the shell could otherwise reach a real world.
fn phase() -> Option<String> {
    let phase = std::env::var_os(PHASE)?;
    let isolated = std::env::var(FAKE_TOKEN).is_ok_and(|token| {
        std::env::var(DATABASE_URL_ENV).is_ok_and(|url| FakePg::answers(&url, &token))
    });
    assert!(isolated, "{PHASE} is set without its parent's fake server");
    Some(phase.into_string().unwrap())
}

/// A child process that is killed and reaped however its test ends.
struct Running(process::Child);

impl Running {
    fn spawn(command: &mut process::Command) -> Self {
        let command = command
            .stdin(process::Stdio::null())
            .stdout(process::Stdio::piped())
            .stderr(process::Stdio::piped());
        Self(command.spawn().unwrap())
    }

    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Read to the end on another thread, so a full pipe cannot block the child.
fn drain(mut stream: impl Read + Send + 'static) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stream.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// `Command::output` with a limit. The status is None if the child was killed
/// for exceeding it.
fn output_within(
    command: &mut process::Command,
    limit: Duration,
) -> (Option<process::ExitStatus>, String, String) {
    let deadline = Instant::now() + limit;
    let mut child = Running::spawn(command);
    let stdout = drain(child.0.stdout.take().unwrap());
    let stderr = drain(child.0.stderr.take().unwrap());
    let status = loop {
        let status = child.0.try_wait().unwrap();
        if status.is_some() || Instant::now() >= deadline {
            break status;
        }
        thread::sleep(EXIT_POLL);
    };
    child.stop();
    (status, stdout.join().unwrap(), stderr.join().unwrap())
}

/// The first `count` lines of a child's output, or fewer if it closes its
/// output or the limit passes first. The caller still has to stop the child.
fn lines_within(stream: impl Read + Send + 'static, count: usize, limit: Duration) -> Vec<String> {
    let mut left = count;
    lines_until(stream, limit, |_| {
        left -= 1;
        left == 0
    })
}

/// A child's output up to the first line that is `last`, with the same limits.
fn lines_until(
    stream: impl Read + Send + 'static,
    limit: Duration,
    mut last: impl FnMut(&str) -> bool,
) -> Vec<String> {
    let deadline = Instant::now() + limit;
    let (sender, lines) = mpsc::channel();
    // Ends when the child's output does.
    thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            let _ = sender.send(line);
        }
    });
    let mut seen = Vec::new();
    while let Ok(line) = lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        let end = last(&line);
        seen.push(line);
        if end {
            break;
        }
    }
    seen
}

fn phase_command(test: &str, phase: &str, url: &str) -> process::Command {
    let mut command = process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env(DATABASE_URL_ENV, url)
        .env(PHASE, phase)
        .env_remove(FAKE_TOKEN);
    command
}

/// Run one phase in a new process, as a restarted server would. `PgStore`
/// only reads its URL from the environment, which a test cannot change for
/// itself while others run.
fn run_phase(test: &str, phase: &str, server: &FakePg) {
    let (status, output, error) = output_within(
        phase_command(test, phase, &server.url()).env(FAKE_TOKEN, server.token()),
        PHASE_LIMIT,
    );
    assert!(
        status.is_some_and(|status| status.success()) && output.contains("1 passed"),
        "{phase}: {status:?} {output}{error}"
    );
}

/// Accepts connections and closes them, so no other test can take the port.
fn hang_up_server() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Runs until the test process exits.
    thread::spawn(move || listener.incoming().for_each(drop));
    port
}

#[test]
fn pg_phase_refuses_to_run_without_its_own_fake_server() {
    let server = FakePg::start();
    let other = FakePg::start();
    let not_a_fake = format!(
        "postgres://leakuser:leakpass@127.0.0.1:{}/leakdb",
        hang_up_server()
    );
    let renamed = server.url().replace("leakdb", "elnath");
    let truncated = &server.token()[..server.token().len() - 1];
    let extended = format!("{}0", server.token());
    for (test, phase) in [
        (
            "pg_retry_after_an_unknown_outcome_replays_the_receipt_and_credits_once",
            "restarted",
        ),
        (
            "pg_reopen_after_a_mid_transaction_disconnect_keeps_only_committed_state",
            "interrupted",
        ),
    ] {
        for (url, token) in [
            // Only the phase and the URL were inherited.
            (server.url(), None),
            (server.url(), Some("")),
            (server.url(), Some(other.token())),
            (server.url(), Some(truncated)),
            (server.url(), Some(&extended)),
            (not_a_fake.clone(), Some(server.token())),
            (renamed.clone(), Some(server.token())),
        ] {
            let mut command = phase_command(test, phase, &url);
            if let Some(token) = token {
                command.env(FAKE_TOKEN, token);
            }
            let (status, output, error) = output_within(&mut command, PHASE_LIMIT);
            assert!(
                status.is_some_and(|status| !status.success())
                    && error.contains("is set without its parent's fake server"),
                "{status:?} {output}{error}"
            );
            assert!(!format!("{output}{error}").contains("leak"));
        }
    }
    for server in [server, other] {
        assert!(server.image().is_empty());
    }
}

#[test]
fn a_server_stalled_at_startup_is_stopped_at_the_limit() {
    // Connections queue here, but nothing ever answers them.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let url = format!("postgres://leakuser:leakpass@127.0.0.1:{port}/leakdb");
    let limit = Duration::from_secs(1);
    let started = Instant::now();
    let mut cli = ServerCli::new("stalled", WORLD, Some(&url));
    let (status, output, error) = output_within(&mut cli.command, limit);
    assert!(status.is_none(), "{status:?} {output}{error}");
    let mut zone = Running::spawn(&mut cli.command);
    let lines = lines_within(zone.0.stdout.take().unwrap(), 2, limit);
    assert!(lines.is_empty(), "{lines:?}");
    assert!(zone.0.try_wait().unwrap().is_none());
    zone.stop();
    assert!(!cli.save.exists());
    assert!(started.elapsed() < SERVER_LIMIT);
}

/// The file store is the reference for what these commits must leave behind.
fn expected(name: &str, deliveries: &[Delivery]) -> Snapshot {
    let control = FileHarness::new(name);
    let store = control.open();
    for &delivery in deliveries {
        store.commit(delivery).unwrap();
    }
    contract::dense_ids(store.snapshot().unwrap())
}

fn assert_recorded(store: &PgStore, name: &str, deliveries: &[Delivery]) {
    assert_eq!(
        contract::dense_ids(store.snapshot().unwrap()),
        expected(name, deliveries)
    );
}

fn second_delivery() -> Delivery {
    let mut next = delivery(A, None);
    next.command.id += 1;
    next.crate_id += 1;
    next
}

#[test]
fn pg_retry_after_an_unknown_outcome_replays_the_receipt_and_credits_once() {
    const TEST: &str = "pg_retry_after_an_unknown_outcome_replays_the_receipt_and_credits_once";
    let approved = delivery(B, Some(A));
    if let Some(phase) = phase() {
        let store = PgStore::open(WORLD).unwrap();
        if phase == "lost" {
            // Retry on the same handle, which has to reconnect.
            assert!(matches!(
                store.commit(approved),
                Err(StoreError::OutcomeUnknown)
            ));
        }
        for _ in 0..2 {
            assert_eq!(store.commit(approved).unwrap(), approved.receipt);
        }
        assert_recorded(&store, &format!("unknown-{phase}"), &[approved]);
        return;
    }
    let server = FakePg::start();
    server.cut_write(1, Cut::AfterCommit);
    run_phase(TEST, "lost", &server);
    assert!(!server.cut_is_pending());
    // One maker and one carrier, each credited by one row.
    for (table, rows) in [
        ("schema_migrations", 1),
        ("ledger_transactions", 1),
        ("operation_receipts", 1),
        ("consumed_crates", 1),
        ("actor_credits", 2),
        ("npc_memories", 2),
        ("ledger_postings", 3),
    ] {
        assert_eq!(server.rows(table), rows, "{table}");
    }
    let committed = server.image();
    run_phase(TEST, "restarted", &server);
    assert_eq!(server.image(), committed);
}

#[test]
fn pg_reopen_after_a_mid_transaction_disconnect_keeps_only_committed_state() {
    const TEST: &str = "pg_reopen_after_a_mid_transaction_disconnect_keeps_only_committed_state";
    let first = delivery(B, Some(A));
    let second = second_delivery();
    match phase().as_deref() {
        Some("interrupted") => {
            let store = PgStore::open(WORLD).unwrap();
            assert_eq!(store.commit(first).unwrap(), first.receipt);
            assert!(matches!(store.commit(second), Err(StoreError::Unavailable)));
            // Stop without a retry or running destructors.
            println!("1 passed");
            process::exit(0);
        }
        Some(_) => {
            let store = PgStore::open(WORLD).unwrap();
            assert_recorded(&store, "reopen-before", &[first]);
            for (reused, conflict) in [
                (
                    Delivery {
                        crate_id: 99,
                        ..first
                    },
                    true,
                ),
                (delivery(B, None), true),
                // A new operation cannot take the crate either.
                (delivery(A, None), false),
            ] {
                let error = store.commit(reused).unwrap_err();
                assert!(
                    match error {
                        StoreError::PayloadConflict => conflict,
                        StoreError::CrateAlreadyConsumed => !conflict,
                        _ => false,
                    },
                    "{error:?}"
                );
            }
            assert_recorded(&store, "reopen-refused", &[first]);
            // The interrupted operation left nothing, so its retry commits.
            for _ in 0..2 {
                assert_eq!(store.commit(second).unwrap(), second.receipt);
            }
            assert_recorded(&store, "reopen-after", &[first, second]);
            return;
        }
        None => {}
    }
    let server = FakePg::start();
    server.cut_write(2, Cut::BeforeCommit);
    run_phase(TEST, "interrupted", &server);
    assert!(!server.cut_is_pending());
    assert_eq!(server.rows("operation_receipts"), 1);
    assert_eq!(server.rows("ledger_postings"), 3);
    run_phase(TEST, "restarted", &server);
    assert_eq!(server.rows("schema_migrations"), 1);
    assert_eq!(server.rows("operation_receipts"), 2);
    assert_eq!(server.rows("ledger_postings"), 5);
}

/// Only a failing test waits this long.
const WORKER_LIMIT: Duration = Duration::from_secs(20);

fn worker(store: impl TransactionalStore + Send + 'static) -> CommitWorker {
    CommitWorker::spawn(store, CommitWorkerConfig::default()).unwrap()
}

/// Submit without waiting, as the tick would.
fn submit_all(worker: &mut CommitWorker, deliveries: &[Delivery]) {
    for &delivery in deliveries {
        worker.try_submit(CommitRequest { delivery }).unwrap();
    }
}

/// Poll as the tick would until every accepted request has its outcome.
fn poll_all(worker: &mut CommitWorker) -> Vec<CommitOutcome> {
    let deadline = Instant::now() + WORKER_LIMIT;
    let mut outcomes = Vec::new();
    while worker.pending() > 0 {
        assert!(Instant::now() < deadline, "{outcomes:?}");
        outcomes.extend(worker.drain_results());
        thread::sleep(EXIT_POLL);
    }
    outcomes
}

/// Every delivery succeeded, in order, with its own receipt.
fn assert_committed(outcomes: &[CommitOutcome], deliveries: &[Delivery], attempts: &[u32]) {
    assert_eq!(outcomes.len(), deliveries.len(), "{outcomes:?}");
    for ((outcome, delivery), attempts) in outcomes.iter().zip(deliveries).zip(attempts) {
        assert_eq!(outcome.request.delivery, *delivery);
        assert_eq!(*outcome.result.as_ref().unwrap(), delivery.receipt);
        assert_eq!(outcome.attempts, *attempts, "{outcome:?}");
    }
}

#[test]
fn commit_worker_round_trips_a_file_store_and_reports_refusals() {
    let file = FileHarness::new("worker");
    let packets = [delivery(B, Some(A)), second_delivery()];
    let mut worker = worker(file.open());
    submit_all(&mut worker, &packets);
    assert_committed(&poll_all(&mut worker), &packets, &[1, 1]);
    assert_eq!(
        contract::dense_ids(file.open().snapshot().unwrap()),
        expected("worker-control", &packets)
    );
    let committed = file.bytes();
    // An exact repeat replays its receipt. The others are refused once, and a
    // refusal does not stop the requests after it.
    submit_all(
        &mut worker,
        &[
            Delivery {
                crate_id: 99,
                ..packets[0]
            },
            delivery(A, None),
            packets[0],
        ],
    );
    let outcomes = poll_all(&mut worker);
    assert!(matches!(
        outcomes[0].result,
        Err(StoreError::PayloadConflict)
    ));
    assert!(matches!(
        outcomes[1].result,
        Err(StoreError::CrateAlreadyConsumed)
    ));
    assert!(outcomes.iter().all(|outcome| outcome.attempts == 1));
    assert_committed(&outcomes[2..], &packets[..1], &[1]);
    let report = worker.shutdown(WORKER_LIMIT);
    assert_eq!(report.end, WorkerEnd::Finished);
    assert!(report.outcomes.is_empty());
    assert_eq!(file.bytes(), committed);
}

#[test]
fn commit_worker_shutdown_flushes_pending_commits_before_reopen() {
    let file = FileHarness::new("worker-flush");
    let approved = delivery(A, None);
    let packets: Vec<_> = (0..20)
        .map(|offset| {
            let mut next = approved;
            next.command.id += offset;
            next.crate_id += offset;
            next
        })
        .collect();
    let mut worker = worker(file.open());
    submit_all(&mut worker, &packets);
    let report = worker.shutdown(WORKER_LIMIT);
    assert_eq!(report.end, WorkerEnd::Finished);
    assert_committed(&report.outcomes, &packets, &[1; 20]);
    // Same bytes as committing directly, and no temporary file.
    let control = FileHarness::new("worker-flush-control");
    let direct = control.open();
    for &packet in &packets {
        direct.commit(packet).unwrap();
    }
    file.assert_same_contents(&control);
    assert_eq!(fs::read_dir(file.0.parent().unwrap()).unwrap().count(), 2);
    let reopened = file.open();
    assert_eq!(reopened.snapshot().unwrap(), direct.snapshot().unwrap());
    assert_eq!(reopened.commit(packets[0]).unwrap(), packets[0].receipt);
}

#[test]
fn commit_worker_retries_pg_store_disconnects_into_exactly_one_commit() {
    const TEST: &str = "commit_worker_retries_pg_store_disconnects_into_exactly_one_commit";
    let packets = [delivery(B, Some(A)), second_delivery()];
    if let Some(phase) = phase() {
        let mut worker = worker(PgStore::open(WORLD).unwrap());
        submit_all(&mut worker, &packets);
        if phase == "disconnected" {
            // The worker alone retries the first commit.
            assert_committed(&poll_all(&mut worker), &packets, &[2, 1]);
            assert_eq!(worker.shutdown(WORKER_LIMIT).end, WorkerEnd::Finished);
        } else {
            let report = worker.shutdown(WORKER_LIMIT);
            assert_eq!(report.end, WorkerEnd::Finished);
            assert_committed(&report.outcomes, &packets, &[1, 1]);
        }
        let store = PgStore::open(WORLD).unwrap();
        assert_recorded(&store, &format!("worker-{phase}"), &packets);
        return;
    }
    // AfterCommit surfaces as OutcomeUnknown, BeforeCommit as Unavailable.
    for cut in [Cut::AfterCommit, Cut::BeforeCommit] {
        let server = FakePg::start();
        server.cut_write(1, cut);
        run_phase(TEST, "disconnected", &server);
        assert!(!server.cut_is_pending());
        for (table, rows) in [
            ("ledger_transactions", 2),
            ("operation_receipts", 2),
            ("consumed_crates", 2),
            ("actor_credits", 3),
            ("npc_memories", 3),
            ("ledger_postings", 5),
        ] {
            assert_eq!(server.rows(table), rows, "{table} {cut:?}");
        }
        // A restarted server submits both again and writes nothing.
        let committed = server.image();
        run_phase(TEST, "restarted", &server);
        assert_eq!(server.image(), committed);
    }
}

/// `elnath_server` with a save path that only a serving zone would create.
struct ServerCli {
    command: process::Command,
    port: u16,
    save: PathBuf,
}

impl ServerCli {
    fn new(name: &str, schema: &str, url: Option<&str>) -> Self {
        let save = std::env::temp_dir().join(format!("elnath-pg-{}-{name}", process::id()));
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|socket| socket.local_addr())
            .unwrap()
            .port();
        let mut command = process::Command::new(env!("CARGO_BIN_EXE_elnath_server"));
        command
            .args(["--bind", &format!("127.0.0.1:{port}"), "--max-players", "2"])
            .args(["--pg-schema", schema, "--save"])
            .arg(&save)
            .env_remove(DATABASE_URL_ENV);
        if let Some(url) = url {
            command.env(DATABASE_URL_ENV, url);
        }
        Self {
            command,
            port,
            save,
        }
    }

    /// The server must exit by itself before serving. Returns its error text.
    fn refused(mut self) -> String {
        let (status, output, error) = output_within(&mut self.command, SERVER_LIMIT);
        let saved = fs::remove_file(&self.save).is_ok();
        assert_eq!(
            status.and_then(|status| status.code()),
            Some(1),
            "{status:?} {output}{error}"
        );
        assert!(output.is_empty(), "{output}");
        assert!(!saved);
        error
    }
}

#[test]
fn server_rejects_a_bad_pg_schema_or_database_url_without_leaking_it() {
    let port = hang_up_server();
    let unreachable = format!("postgres://leakuser:leakpass@127.0.0.1:{port}/leakdb");
    let long = "w".repeat(64);
    for schema in [
        "",
        "7leak",
        "Leak",
        "leak-7",
        "leak; DROP SCHEMA leak",
        "pg_leak",
        "information_schema",
        &long,
        // A URL given by mistake must not be repeated either.
        &unreachable,
    ] {
        // The name is checked first, so a missing URL changes nothing.
        for url in [None, Some(unreachable.as_str())] {
            let error = ServerCli::new("schema", schema, url).refused();
            assert!(error.contains("a world schema needs 1 to 63"), "{error}");
            assert!(!error.to_lowercase().contains("leak"), "{error}");
            assert!(!error.contains(&long), "{error}");
        }
    }
    for (url, reason) in [
        (None, "ELNATH_DATABASE_URL is not set"),
        (Some(""), "ELNATH_DATABASE_URL is not set"),
        (Some("leakpass"), "is not a valid PostgreSQL URL"),
        (
            Some("postgres://leakuser:leakpass@leak.example/leakdb"),
            "must name 127.0.0.1",
        ),
        (
            Some("postgres://leakuser:leakpass@localhost/leakdb?sslmode=require"),
            "requires TLS",
        ),
        (Some(&unreachable), "Unavailable"),
    ] {
        let error = ServerCli::new("url", WORLD, url).refused();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("leak"), "{error}");
        assert!(!error.contains(&port.to_string()), "{error}");
    }
}

#[test]
fn server_migrates_an_opted_in_pg_world_once_and_then_serves() {
    let server = FakePg::start();
    for start in ["first", "second"] {
        let mut cli = ServerCli::new(start, WORLD, Some(&server.url()));
        let mut zone = Running::spawn(&mut cli.command);
        let stderr = drain(zone.0.stderr.take().unwrap());
        // Both lines are printed before the loop starts. A refusal ends the
        // stream instead.
        let banner = lines_within(zone.0.stdout.take().unwrap(), 2, SERVER_LIMIT);
        zone.stop();
        let error = stderr.join().unwrap();
        let _ = fs::remove_file(&cli.save);
        let [world, serving] = &banner[..] else {
            panic!("{banner:?} {error}");
        };
        assert!(
            world.starts_with("PostgreSQL world world is ready with 0 recorded repairs."),
            "{world}"
        );
        assert!(serving.starts_with("Elnath UDP 127.0.0.1:"), "{serving}");
        assert!(!format!("{banner:?}{error}").contains("leak"));
        assert_eq!(server.rows("schema_migrations"), 1);
        // Opening alone records nothing.
        assert_eq!(server.rows("ledger_transactions"), 0);
    }
}

/// Both clients repair the road for `road_delivery`. Operation IDs count from 1
/// over both of them, and the last one belongs to the delivery.
const REPAIR: [(Actor, Intent); 12] = {
    use Intent::*;
    [
        (B, Join),
        (A, Join),
        (A, Cache),
        (A, Craft),
        (A, Offer),
        (B, Take),
        (B, Ford),
        (B, Wait(90)),
        (B, Wade),
        (B, Pickup),
        (B, Home),
        (B, Deliver),
    ]
};

/// What a zone has to record after `REPAIR`, worked out without a zone. The
/// zone numbers its only crate 1.
fn road_delivery() -> Delivery {
    Delivery {
        crate_id: 1,
        ..delivery(B, Some(A))
    }
}

/// Client and seat of `actor`, its operation ID and its action.
fn repair_script() -> impl Iterator<Item = (usize, u64, Intent)> {
    let last = road_delivery().command.id;
    (1..).zip(REPAIR).map(move |(id, (actor, action))| {
        let id = if action == Intent::Deliver { last } else { id };
        (usize::from(actor == B), id, action)
    })
}

/// Holds the zone's commit until the test lets it go, either before the inner
/// store sees it or after it is durable.
struct Held {
    store: PgStore,
    durable_first: bool,
    reached: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl TransactionalStore for Held {
    fn commit(&self, delivery: Delivery) -> Result<elnath_core::Receipt, StoreError> {
        let early = self.durable_first.then(|| self.store.commit(delivery));
        self.reached.send(()).unwrap();
        self.release.recv().unwrap();
        early.unwrap_or_else(|| self.store.commit(delivery))
    }
    fn reverse(&self, _: u64) -> Result<u64, StoreError> {
        unreachable!("the zone only commits")
    }
    fn snapshot(&self) -> Result<Snapshot, StoreError> {
        unreachable!("the zone only commits")
    }
}

fn commit_stats(u: &Udp) -> CommitStats {
    u.zone().commit_stats().unwrap()
}

/// Play the whole repair in one zone, then end it as `end` says.
fn zone_before_the_kill(end: &str, save: &std::path::Path) {
    let fresh = || load_atlas(None, 8, 2).unwrap();
    let mut u = Udp::start(fresh(), Some(save.into()));
    let store = PgStore::open(WORLD).unwrap();
    let (reached, held) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let worker = if end == "disconnected" {
        worker(store)
    } else {
        worker(Held {
            store,
            durable_first: end == "killed-after-commit",
            reached,
            release: released,
        })
    };
    commit_repairs(&mut u.server, worker);
    let clients = [u.connect(0), u.connect(1)];
    assert_eq!(commit_stats(&u), CommitStats::default());
    for (who, id, action) in repair_script() {
        u.play(clients[who], id, action).unwrap();
    }
    let road = road_delivery();
    assert_eq!(
        u.zone().atlas().repair(),
        Some((road.command, road.receipt))
    );
    if end == "disconnected" {
        // The worker alone gets over the lost reply.
        u.until("confirmed repair", |u| commit_stats(u).recorded == 1);
        assert_eq!(commit_stats(&u).retries, 0);
    } else {
        // The store is stuck, but the zone keeps its clock and its clients.
        u.until("commit in the store", |_| held.try_recv().is_ok());
        let tick = u.zone().atlas().tick();
        u.until("ticks during the commit", |u| {
            u.zone().atlas().tick() >= tick + 60
        });
        let stats = commit_stats(&u);
        assert_eq!((stats.recorded, stats.waiting), (0, 1));
    }
    u.converge(&[(clients[0], 0), (clients[1], 1)]);
    let replayed = replay(fresh(), u.zone().frames()).unwrap();
    assert_eq!(
        replayed.digest().unwrap(),
        u.zone().atlas().digest().unwrap()
    );
    if end == "shut-down" {
        u.server
            .world_mut()
            .write_message(bevy_app::AppExit::Success);
        let store = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            release.send(()).unwrap();
        });
        // This update saves the atlas, then waits for the store.
        u.server.update();
        store.join().unwrap();
        let stats = commit_stats(&u);
        assert_eq!((stats.recorded, stats.waiting), (1, 0));
        assert_eq!(stats.end, Some(WorkerEnd::Finished));
    }
    // Stop without running destructors, so nothing else is flushed or joined.
    println!("1 passed");
    process::exit(0);
}

fn zone_after_the_kill(end: &str, save: &std::path::Path) {
    let restored = || load_atlas(Some(save), 8, 2).unwrap();
    let road = road_delivery();
    let start = restored();
    assert_eq!(start.repair(), Some((road.command, road.receipt)));
    let bridge = start.bridge();
    assert_eq!(bridge.repair, Repair::Open(road.receipt));
    let revision = start.expedition_revision();
    assert_eq!(revision, REPAIR.len());
    let mut u = Udp::start(restored(), None);
    commit_repairs(&mut u.server, worker(PgStore::open(WORLD).unwrap()));
    // The restored repair is waiting before the first tick.
    assert_eq!(commit_stats(&u).waiting, 1);
    let (b, a) = (u.connect(1), u.connect(0));
    u.until("confirmed repair", |u| commit_stats(u).recorded == 1);
    u.converge(&[(a, 0), (b, 1)]);
    assert_eq!(u.zone().atlas().bridge(), bridge);
    // The returning carrier learns its last operation and repeats it.
    assert_eq!(u.pack(b).last_id, Some(road.command.id));
    u.play(b, road.command.id, Intent::Deliver).unwrap();
    assert_eq!(u.zone().atlas().expedition_revision(), revision);
    // Later deliveries get the same receipt and are not repairs.
    for who in [a, b] {
        let next = u.pack(who).next_id().unwrap();
        u.play(who, next, Intent::Deliver).unwrap();
    }
    assert_eq!(u.zone().atlas().expedition_revision(), revision + 2);
    u.converge(&[(a, 0), (b, 1)]);
    assert_eq!(u.zone().atlas().bridge(), bridge);
    let recorded = CommitStats {
        recorded: 1,
        ..CommitStats::default()
    };
    assert_eq!(commit_stats(&u), recorded);
    let replayed = replay(restored(), u.zone().frames()).unwrap();
    assert_eq!(
        replayed.digest().unwrap(),
        u.zone().atlas().digest().unwrap()
    );
    let store = PgStore::open(WORLD).unwrap();
    assert_recorded(&store, &format!("zone-{end}"), &[road]);
}

/// The rows of one repair with one maker and one carrier.
fn assert_one_repair(server: &FakePg) {
    for (table, rows) in [
        ("schema_migrations", 1),
        ("ledger_transactions", 1),
        ("operation_receipts", 1),
        ("consumed_crates", 1),
        ("actor_credits", 2),
        ("npc_memories", 2),
        ("ledger_postings", 3),
    ] {
        assert_eq!(server.rows(table), rows, "{table}");
    }
}

/// Networked zones run in child processes. The parent owns the database and
/// the save, which outlive them.
#[test]
fn two_clients_keep_one_recorded_repair_when_their_zone_stops_at_any_point() {
    const TEST: &str = "two_clients_keep_one_recorded_repair_when_their_zone_stops_at_any_point";
    if let Some(phase) = phase() {
        let mut words = phase.splitn(3, ' ');
        let mut word = || words.next().unwrap();
        let (step, end, save) = (word(), word(), word());
        return match step {
            "play" => zone_before_the_kill(end, save.as_ref()),
            _ => zone_after_the_kill(end, save.as_ref()),
        };
    }
    thread::scope(|scope| {
        for (end, durable) in [
            ("killed-before-commit", false),
            ("killed-after-commit", true),
            ("disconnected", true),
            ("shut-down", true),
        ] {
            scope.spawn(move || {
                let server = FakePg::start();
                if end == "disconnected" {
                    server.cut_write(1, Cut::AfterCommit);
                }
                let save = FileHarness::new(end);
                let path = save.0.to_str().unwrap();
                run_phase(TEST, &format!("play {end} {path}"), &server);
                assert!(!server.cut_is_pending());
                if durable {
                    assert_one_repair(&server);
                } else {
                    assert_eq!(server.rows("ledger_transactions"), 0);
                }
                let stopped = server.image();
                run_phase(TEST, &format!("restart {end} {path}"), &server);
                assert_one_repair(&server);
                assert_eq!(server.image() == stopped, durable);
            });
        }
    });
}

/// Two clients of a server in another process, in real time.
struct Players([bevy_app::App; 2]);

impl Players {
    fn connect(port: u16) -> Self {
        let mut players = Self([0, 1].map(|slot| {
            let token = SeatToken::issue(
                &LOOPBACK_SEAT_KEY,
                Some(slot),
                41 + u64::from(slot),
                unix_now(),
                3600,
            )
            .unwrap();
            let mut app = client();
            app.finish();
            app.cleanup();
            join_udp(
                &mut app,
                credentials(addr(port), LOOPBACK_KEY, &token).unwrap(),
            )
            .unwrap();
            app
        }));
        players.until("both seats", |views| {
            (0..).zip(views).all(|(slot, view)| {
                view.owner.as_ref().is_some_and(|o| o.slot == slot) && view.stamp.is_some()
            })
        });
        players
    }

    fn until(&mut self, what: &str, done: impl Fn(&[ZoneView; 2]) -> bool) -> [ZoneView; 2] {
        let deadline = Instant::now() + SERVER_LIMIT;
        loop {
            let views = self.0.each_mut().map(|app| {
                app.update();
                ZoneView::read(app)
            });
            if done(&views) {
                return views;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn play(&mut self, who: usize, id: u64, action: Intent) {
        let seq = submit(&mut self.0[who], turn(id, action), 1).unwrap();
        let views = self.until("turn acknowledgement", |views| {
            let state = views[who].owner.as_ref().unwrap();
            state.seq == seq && state.remaining == 0
        });
        let rejected = &views[who].owner.as_ref().unwrap().rejected;
        assert!(
            rejected.as_ref().is_none_or(|r| r.seq != seq),
            "{action:?} {rejected:?}"
        );
    }

    /// Both clients hold the server's state for the same tick, and its road is
    /// open with this delivery.
    fn agree_on(&mut self, road: Delivery) {
        self.until("the same open road on both clients", |[a, b]| {
            a.stamp == b.stamp
                && a.stamp
                    .as_ref()
                    .is_some_and(|stamp| stamp.bridge.repair == Repair::Open(road.receipt))
        });
    }
}

#[test]
fn a_killed_server_binary_restores_two_clients_and_their_one_recorded_repair() {
    let road = road_delivery();
    let server = FakePg::start();
    // The server loses the reply to its first commit as well.
    server.cut_write(1, Cut::AfterCommit);
    let mut cli = ServerCli::new("two-clients", WORLD, Some(&server.url()));

    let mut zone = Running::spawn(&mut cli.command);
    let output = [
        drain(zone.0.stdout.take().unwrap()),
        drain(zone.0.stderr.take().unwrap()),
    ];
    let mut players = Players::connect(cli.port);
    for (who, id, action) in repair_script() {
        players.play(who, id, action);
    }
    players.agree_on(road);
    players.until("durable repair", |_| server.rows("operation_receipts") == 1);
    zone.stop();
    drop(players);
    let output = output.map(|stream| stream.join().unwrap()).concat();
    assert!(!output.contains("leak"), "{output}");
    assert!(!server.cut_is_pending());
    assert_one_repair(&server);
    let killed = server.image();

    let mut zone = Running::spawn(&mut cli.command);
    let stderr = drain(zone.0.stderr.take().unwrap());
    // The restored repair is submitted again and recognized.
    let confirmed = "Repair commits: recorded=1 refused=0 waiting=0 retries=0";
    let banner = lines_until(zone.0.stdout.take().unwrap(), SERVER_LIMIT, |line| {
        line == confirmed
    });
    assert!(
        banner.last().is_some_and(|line| line == confirmed)
            && banner[0].starts_with("PostgreSQL world world is ready with 1 recorded repairs."),
        "{banner:?}"
    );
    let mut players = Players::connect(cli.port);
    players.agree_on(road);
    let [_, b] = players.until("the carrier's pack", |[_, b]| {
        b.owner.as_ref().is_some_and(|o| o.expedition.is_some())
    });
    let pack = b.owner.unwrap().expedition.unwrap();
    assert_eq!(pack.last_id, Some(road.command.id));
    players.play(1, road.command.id, Intent::Deliver);
    players.agree_on(road);
    zone.stop();
    let stderr = stderr.join().unwrap();
    assert!(!format!("{banner:?}{stderr}").contains("leak"));
    assert_eq!(server.image(), killed);
    let saved = load_atlas(Some(&cli.save), 8, 2).unwrap();
    assert_eq!(saved.repair(), Some((road.command, road.receipt)));
    assert_eq!(saved.expedition_revision(), REPAIR.len());
    fs::remove_file(&cli.save).unwrap();
}
