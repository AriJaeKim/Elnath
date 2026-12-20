use elnath_core::{
    Actor::{self, A, B},
    Command, Effect, Intent, Memory,
};
use elnath_net::tx_store::{
    Account, Delivery, FileTransactionalStore, Snapshot, StoreError, TransactionalStore,
};
use elnath_sim::{Game, Repair};
use std::{fs, path::PathBuf, process, sync::Barrier, thread};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("elnath-tx-{}-{name}", process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir.join("world"))
    }

    fn open(&self) -> FileTransactionalStore {
        FileTransactionalStore::open(&self.0).unwrap()
    }

    fn bytes(&self) -> Vec<u8> {
        fs::read(&self.0).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(self.0.with_extension("lock"));
        let _ = fs::remove_dir(self.0.parent().unwrap());
    }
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

#[test]
fn crash_after_commit_before_reply() {
    const CHILD: &str = "ELNATH_TX_CRASH_TEST_PATH";
    let approved = delivery(B, Some(A));
    if let Some(path) = std::env::var_os(CHILD) {
        let store = FileTransactionalStore::open(path).unwrap();
        store.commit(approved).unwrap();
        // Terminate without sending the reply or running destructors.
        process::exit(23);
    }
    let file = Fixture::new("crash");
    let exit = process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_after_commit_before_reply"])
        .env(CHILD, &file.0)
        .output()
        .unwrap();
    assert_eq!(exit.status.code(), Some(23), "{exit:?}");
    let original = file.bytes();
    let store = file.open();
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
    assert_eq!(file.bytes(), original);
}

#[test]
fn two_actors_race_for_one_crate() {
    let file = Fixture::new("race");
    let barrier = Barrier::new(2);
    let packets = [delivery(A, None), delivery(B, None)];
    let results = thread::scope(|scope| {
        let handles = packets.map(|packet| {
            let store = file.open();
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
    let control = Fixture::new("winner");
    control.open().commit(winner).unwrap();
    assert_eq!(file.bytes(), control.bytes());
    assert_eq!(
        file.open().snapshot().unwrap(),
        control.open().snapshot().unwrap()
    );
}

#[test]
fn payload_conflict_precedes_crate_check_and_ids_are_actor_scoped() {
    let file = Fixture::new("conflict");
    let store = file.open();
    let approved = delivery(A, None);
    store.commit(approved).unwrap();
    let original = file.bytes();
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
        assert_eq!(file.bytes(), original);
    }
    let mut next = delivery(B, None);
    next.crate_id = 18;
    store.commit(next).unwrap();
    assert_eq!(file.open().snapshot().unwrap().operations.len(), 2);
}

#[test]
fn reversal_conserves_credits_and_preserves_history() {
    let file = Fixture::new("ledger");
    let store = file.open();
    let approved = delivery(B, Some(A));
    store.commit(approved).unwrap();
    let before = store.snapshot().unwrap();
    let tx = before.consumed_crates[&17];
    let reversal = store.reverse(tx).unwrap();
    assert_ne!(tx, reversal);
    let after = file.open().snapshot().unwrap();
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
    assert_eq!(file.open().reverse(tx).unwrap(), reversal);
    assert_eq!(store.commit(approved).unwrap(), approved.receipt);
    for bad in [0, reversal, u64::MAX] {
        assert!(matches!(
            store.reverse(bad),
            Err(StoreError::InvalidReversal)
        ));
    }
    assert_eq!(store.snapshot().unwrap(), after);
}

#[test]
fn solo_maker_has_one_credit_and_invalid_inputs_leave_no_footprint() {
    let file = Fixture::new("solo");
    let store = file.open();
    let approved = delivery(A, Some(A));
    let mut bad = approved;
    bad.command.actor = B;
    assert!(matches!(
        store.commit(bad),
        Err(StoreError::InvalidDelivery)
    ));
    assert_eq!(store.snapshot().unwrap(), Snapshot::default());
    assert!(!file.0.exists());
    store.commit(approved).unwrap();
    let state = store.snapshot().unwrap();
    assert_eq!(state.actor_credits, [(A, 1)].into());
    assert_eq!(state.potter_memories.len(), 1);
    assert_eq!(state.postings.len(), 2);
}

#[test]
fn malformed_file_survives_open_and_stale_writer() {
    let file = Fixture::new("damage");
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

#[test]
fn reopen_sweeps_only_orphaned_store_temporaries() {
    let file = Fixture::new("orphans");
    let store = file.open();
    let approved = delivery(A, None);
    store.commit(approved).unwrap();
    let committed = file.bytes();
    let dir = file.0.parent().unwrap();
    let stale = [dir.join("world.42.0.tmp"), dir.join("world.53.tmp")];
    let others = [
        dir.join("world.backup.tmp"),
        dir.join("world.other.42.0.tmp"),
        dir.join("world2.42.0.tmp"),
    ];
    for path in stale.iter().chain(&others) {
        fs::write(path, b"incomplete").unwrap();
    }
    let folder = dir.join("world.1.2.tmp");
    fs::create_dir(&folder).unwrap();
    assert_eq!(file.open().commit(approved).unwrap(), approved.receipt);
    assert_eq!(file.bytes(), committed);
    for path in stale {
        assert!(!path.exists());
    }
    for path in others {
        assert_eq!(fs::read(&path).unwrap(), b"incomplete");
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(folder).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_sharing_violation_preserves_bytes_and_removes_temporary() {
    use std::os::windows::fs::OpenOptionsExt;

    let file = Fixture::new("sharing");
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
    let check = ddl
        .split_once("CREATE FUNCTION check_posting_group()")
        .unwrap()
        .1
        .split_once("END; $$;")
        .unwrap()
        .0;
    for invariant in [
        "NOT EXISTS (SELECT 1 FROM consumed_crates WHERE tx_id = NEW.tx_id AND crate_id = delivery.crate_id)",
        "NOT EXISTS (SELECT 1 FROM bridge_state WHERE tx_id = NEW.tx_id)",
        "c.actor_id = delivery.actor_id OR c.actor_id IS NOT DISTINCT FROM delivery.maker",
        "<> EXISTS (SELECT 1 FROM npc_memories WHERE tx_id = NEW.tx_id AND actor_id = c.actor_id)",
        "c.balance <> coalesce( (SELECT sum(amount) FROM ledger_postings WHERE account = c.actor_id), 0)",
    ] {
        assert!(check.contains(invariant), "{invariant}");
    }
    assert!(ddl.contains("AFTER UPDATE ON actor_credits DEFERRABLE INITIALLY DEFERRED"));
    assert!(ddl.contains("AFTER INSERT ON npc_memories DEFERRABLE INITIALLY DEFERRED"));
    assert!(ddl.contains("UNIQUE (reversal_of, account)"));
    assert!(ddl.contains("sum(amount) <> 0"));
    assert!(ddl.contains("AFTER INSERT ON ledger_postings DEFERRABLE INITIALLY DEFERRED"));
}
