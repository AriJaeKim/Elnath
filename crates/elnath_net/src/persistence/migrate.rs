//! Applies the numbered SQL files to one world schema. Never edit a file that
//! has shipped. Add the next number instead, or every existing world refuses
//! to open with a checksum mismatch.
use super::pg_store::{PgOpenError, commit_error, statement_error};
use postgres::{Client, IsolationLevel, Transaction};

/// First key of the two-integer advisory locks, "ELNA" in ASCII. The second
/// key is the schema. The reversal lock uses the separate one-integer space.
pub(super) const LOCK_CLASS: i32 = 0x454C_4E41;

struct Migration {
    version: i32,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: include_str!("../../sql/0001_transactional_persistence.sql"),
}];

/// Ignore CRLF so that a Windows checkout matches a Linux one.
fn checksum(sql: &str) -> String {
    blake3::hash(sql.replace("\r\n", "\n").as_bytes())
        .to_hex()
        .to_string()
}

/// One world. The accepted characters need no escaping in SQL, in quotes, or
/// in the connection's startup options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SchemaName(String);

impl SchemaName {
    /// PostgreSQL silently truncates longer identifiers, which could make two
    /// worlds share a schema.
    const MAX_BYTES: usize = 63;

    pub(super) fn parse(name: &str) -> Result<Self, PgOpenError> {
        let valid = name.len() <= Self::MAX_BYTES
            && name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !name.starts_with("pg_")
            && name != "information_schema";
        valid
            .then(|| Self(name.to_owned()))
            .ok_or(PgOpenError::InvalidSchema)
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }

    fn quoted(&self) -> String {
        format!("\"{}\"", self.0)
    }

    fn qualify(&self, table: &str) -> String {
        format!("{}.{table}", self.quoted())
    }

    /// Two worlds with the same key only wait for each other.
    pub(super) fn lock_key(&self) -> i32 {
        let [a, b, c, d, ..] = *blake3::hash(self.0.as_bytes()).as_bytes();
        i32::from_le_bytes([a, b, c, d])
    }
}

/// The applied versions must be the exact start of our list.
fn pending<'a>(
    known: &'a [Migration],
    applied: &[(i32, String)],
) -> Result<&'a [Migration], PgOpenError> {
    for (index, (version, stored)) in applied.iter().enumerate() {
        match known.get(index) {
            Some(migration) if migration.version == *version => {
                if checksum(migration.sql) != *stored {
                    return Err(PgOpenError::ChecksumMismatch(*version));
                }
            }
            _ => return Err(PgOpenError::UnknownMigration(*version)),
        }
    }
    Ok(&known[applied.len()..])
}

/// If the reply is lost, opening again finds either every change or none.
fn commit(tx: Transaction<'_>) -> Result<(), PgOpenError> {
    tx.commit().map_err(commit_error)
}

/// Everything happens in one transaction, so a failure leaves no partial
/// tables. Only `OutcomeUnknown` can mean that all of it was applied. Existence checks precede each CREATE because even
/// IF NOT EXISTS needs the CREATE privilege, which a serving role can lack.
pub(super) fn migrate(client: &mut Client, schema: &SchemaName) -> Result<(), PgOpenError> {
    // READ COMMITTED lets the queries see what the previous lock holder did.
    let mut tx = client
        .build_transaction()
        .isolation_level(IsolationLevel::ReadCommitted)
        .start()
        .map_err(statement_error)?;
    tx.execute(
        "SELECT pg_advisory_xact_lock($1, $2)",
        &[&LOCK_CLASS, &schema.lock_key()],
    )
    .map_err(statement_error)?;

    let exists: bool = tx
        .query_one(
            "SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname = $1)",
            &[&schema.as_str()],
        )
        .and_then(|row| row.try_get(0))
        .map_err(statement_error)?;
    if !exists {
        tx.batch_execute(&format!("CREATE SCHEMA {}", schema.quoted()))
            .map_err(statement_error)?;
    }

    let table = schema.qualify("schema_migrations");
    let exists: bool = tx
        .query_one("SELECT to_regclass($1) IS NOT NULL", &[&table])
        .and_then(|row| row.try_get(0))
        .map_err(statement_error)?;
    if !exists {
        tx.batch_execute(&format!(
            "CREATE TABLE {table} (
                version integer PRIMARY KEY,
                checksum text NOT NULL,
                applied_at timestamptz NOT NULL DEFAULT now()
            )"
        ))
        .map_err(statement_error)?;
    }

    let applied = tx
        .query(
            &format!("SELECT version, checksum FROM {table} ORDER BY version"),
            &[],
        )
        .and_then(|rows| {
            rows.iter()
                .map(|row| Ok((row.try_get(0)?, row.try_get(1)?)))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(statement_error)?;
    for migration in pending(MIGRATIONS, &applied)? {
        // Each file narrows search_path itself, so reset it every time.
        tx.batch_execute(&format!(
            "SET LOCAL search_path TO {}, pg_temp",
            schema.quoted()
        ))
        .and_then(|()| tx.batch_execute(migration.sql))
        .map_err(statement_error)?;
        tx.execute(
            &format!("INSERT INTO {table} (version, checksum) VALUES ($1, $2)"),
            &[&migration.version, &checksum(migration.sql)],
        )
        .map_err(statement_error)?;
    }
    commit(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persistence::tx_store::StoreError;
    use postgres::{Config, NoTls};
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        thread,
        time::Duration,
    };

    const KNOWN: &[Migration] = &[
        Migration {
            version: 1,
            sql: "SELECT 1;\n",
        },
        Migration {
            version: 2,
            sql: "SELECT 2;\n",
        },
    ];

    fn applied(sql: &[(i32, &str)]) -> Vec<(i32, String)> {
        sql.iter().map(|&(v, sql)| (v, checksum(sql))).collect()
    }

    #[test]
    fn only_the_unapplied_tail_runs() {
        for done in 0..=KNOWN.len() {
            let history: Vec<_> = KNOWN[..done].iter().map(|m| (m.version, m.sql)).collect();
            let rest = pending(KNOWN, &applied(&history)).ok().unwrap();
            let versions: Vec<_> = rest.iter().map(|m| m.version).collect();
            assert_eq!(versions, [1, 2][done..]);
        }
        let order: Vec<_> = MIGRATIONS.iter().map(|m| m.version).collect();
        assert_eq!(order, (1..=MIGRATIONS.len() as i32).collect::<Vec<_>>());
    }

    #[test]
    fn edited_missing_and_newer_migrations_are_rejected() {
        let check = |history: &[(i32, &str)]| pending(KNOWN, &applied(history)).err().unwrap();
        assert!(matches!(
            check(&[(1, "SELECT 9;\n")]),
            PgOpenError::ChecksumMismatch(1)
        ));
        assert!(matches!(
            check(&[(1, KNOWN[0].sql), (2, "")]),
            PgOpenError::ChecksumMismatch(2)
        ));
        // Version 1 was skipped, or a newer build added version 3.
        assert!(matches!(
            check(&[(2, KNOWN[1].sql)]),
            PgOpenError::UnknownMigration(2)
        ));
        assert!(matches!(
            check(&[(1, KNOWN[0].sql), (2, KNOWN[1].sql), (3, "")]),
            PgOpenError::UnknownMigration(3)
        ));
    }

    #[test]
    fn checksum_ignores_checkout_line_endings_only() {
        assert_eq!(checksum("a\r\nb\r\n"), checksum("a\nb\n"));
        assert_ne!(checksum("a\nb\n"), checksum("a\nb"));
        assert_ne!(checksum("a\nb\n"), checksum("a \nb\n"));
    }

    /// Read one message body. Every length field includes its own four bytes.
    fn read_body(stream: &mut TcpStream) -> Vec<u8> {
        let mut length = [0; 4];
        stream.read_exact(&mut length).unwrap();
        let mut body = vec![0; u32::from_be_bytes(length) as usize - length.len()];
        stream.read_exact(&mut body).unwrap();
        body
    }

    #[test]
    fn a_lost_commit_reply_leaves_the_migration_outcome_unknown() {
        const TIMEOUT: Duration = Duration::from_secs(5);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Accept the session and its BEGIN, then hang up on COMMIT.
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            read_body(&mut stream);
            // AuthenticationOk, then ReadyForQuery outside a transaction.
            stream
                .write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I")
                .unwrap();
            loop {
                let mut tag = [0];
                stream.read_exact(&mut tag).unwrap();
                assert_eq!(tag, *b"Q");
                if read_body(&mut stream).starts_with(b"COMMIT") {
                    return;
                }
                // CommandComplete, then ReadyForQuery inside a transaction.
                stream.write_all(b"C\0\0\0\x0aBEGIN\0Z\0\0\0\x05T").unwrap();
            }
        });
        let mut client = Config::new()
            .host("127.0.0.1")
            .port(port)
            .user("u")
            .ssl_mode(postgres::config::SslMode::Disable)
            .connect_timeout(TIMEOUT)
            .connect(NoTls)
            .unwrap();
        let result = commit(client.transaction().unwrap());
        server.join().unwrap();
        assert!(
            matches!(result, Err(PgOpenError::Store(StoreError::OutcomeUnknown))),
            "{result:?}"
        );
    }

    #[test]
    fn schema_names_are_quoted_and_cannot_carry_sql() {
        let world = SchemaName::parse("world_7").unwrap();
        assert_eq!(
            world.qualify("schema_migrations"),
            "\"world_7\".schema_migrations"
        );
        assert_ne!(
            world.lock_key(),
            SchemaName::parse("world_8").unwrap().lock_key()
        );
        assert!(SchemaName::parse(&"w".repeat(63)).is_ok());
        for bad in [
            "",
            "7world",
            "World",
            "wörld",
            "world-7",
            "a b",
            "a,b",
            "a.b",
            "a\"; DROP SCHEMA b; --",
            "pg_temp",
            "pg_catalog",
            "information_schema",
            &"w".repeat(64),
        ] {
            assert!(
                matches!(SchemaName::parse(bad), Err(PgOpenError::InvalidSchema)),
                "{bad}"
            );
        }
    }
}
