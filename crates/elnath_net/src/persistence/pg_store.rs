//! `TransactionalStore` on PostgreSQL 18.7, one schema per world. The calls
//! block, so never make them inside an async runtime.
use super::{
    commit_worker::MAX_ATTEMPTS,
    migrate::{LOCK_CLASS, SchemaName, migrate},
    tx_store::{
        Account, AttemptError as Failure, Delivery, Posting, Snapshot, StoreError,
        TransactionalStore,
    },
};
use elnath_core::{Actor, Command, Intent, Memory, Receipt};
use elnath_sim::Repair;
use postgres::{
    Client, Config, GenericClient, IsolationLevel, NoTls, Row, Statement, Transaction,
    config::{Host, SslMode},
    error::SqlState,
    types::{FromSql, ToSql},
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{Mutex, PoisonError},
    thread,
    time::Duration,
};

/// The only source of the connection URL. Arguments are visible to other
/// processes, so no caller can pass a URL.
pub const DATABASE_URL_ENV: &str = "ELNATH_DATABASE_URL";

/// Applies to each resolved address.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for an idle connection to prove that it still works.
const PING_TIMEOUT: Duration = Duration::from_secs(2);
const STATEMENT_TIMEOUT_MS: u32 = 5_000;
/// Below the statement timeout, so a lock wait reports itself as such.
const LOCK_TIMEOUT_MS: u32 = 2_000;
/// Releases the locks of a server that stops in the middle of a commit.
const IDLE_IN_TRANSACTION_TIMEOUT_MS: u32 = 10_000;
/// Multiplied by the number of failed attempts.
const RETRY_PAUSE: Duration = Duration::from_millis(10);

const REPAIR_FUND: &str = "repair_fund";

/// Why a world could not be opened. No variant carries any part of the URL or
/// text from the driver. A password containing an unescaped `@` or `?` ends up
/// in the parsed host or option name, so even those are unsafe to print.
#[derive(Debug)]
pub enum PgOpenError {
    MissingUrl,
    InvalidUrl,
    NotLoopback,
    TlsNotSupported,
    OptionsNotAllowed,
    InvalidSchema,
    /// The SQL applied to this world differs from the file in this build.
    ChecksumMismatch(i32),
    /// The world has a migration that this build does not know.
    UnknownMigration(i32),
    Store(StoreError),
}

impl fmt::Display for PgOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingUrl => write!(f, "{DATABASE_URL_ENV} is not set"),
            Self::InvalidUrl => write!(f, "{DATABASE_URL_ENV} is not a valid PostgreSQL URL"),
            Self::NotLoopback => write!(
                f,
                "{DATABASE_URL_ENV} must name 127.0.0.1, ::1 or localhost. \
                 Connections are unencrypted, so other hosts are refused until TLS is supported"
            ),
            Self::TlsNotSupported => {
                write!(f, "{DATABASE_URL_ENV} requires TLS, which is not supported")
            }
            Self::OptionsNotAllowed => write!(
                f,
                "{DATABASE_URL_ENV} must not set options because the store sets its own timeouts"
            ),
            Self::InvalidSchema => write!(
                f,
                "a world schema needs 1 to 63 characters from a-z, 0-9 and _, \
                 no leading digit and no reserved name"
            ),
            Self::ChecksumMismatch(version) => {
                write!(f, "migration {version} was edited after this world ran it")
            }
            Self::UnknownMigration(version) => {
                write!(f, "migration {version} is unknown or out of order")
            }
            Self::Store(error) => write!(f, "could not open the world schema: {error}"),
        }
    }
}

impl std::error::Error for PgOpenError {}

/// For statements before a COMMIT, or whose outcome does not matter.
pub(super) fn statement_error(error: postgres::Error) -> PgOpenError {
    PgOpenError::Store(Failure::from(error).error)
}

/// For a COMMIT, which may have succeeded even if its reply was lost.
pub(super) fn commit_error(error: postgres::Error) -> PgOpenError {
    PgOpenError::Store(classify(Phase::Commit, error.code()).error)
}

fn is_loopback_name(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(is_loopback_address)
}

fn is_loopback_address(address: IpAddr) -> bool {
    [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()].contains(&address)
}

/// Validate the URL and add the limits and search path of one world.
fn configure(url: Option<OsString>, schema: &SchemaName) -> Result<Config, PgOpenError> {
    let url = url
        .filter(|url| !url.is_empty())
        .ok_or(PgOpenError::MissingUrl)?;
    let mut config: Config = url
        .to_str()
        .and_then(|url| url.parse().ok())
        .ok_or(PgOpenError::InvalidUrl)?;
    // The driver connects to hostaddr instead of host if both are present.
    let named = config.get_hosts().len() + config.get_hostaddrs().len() > 0;
    let hosts_are_local = config
        .get_hosts()
        .iter()
        .all(|host| matches!(host, Host::Tcp(name) if is_loopback_name(name)));
    let addresses_are_local = config
        .get_hostaddrs()
        .iter()
        .all(|&address| is_loopback_address(address));
    if !(named && hosts_are_local && addresses_are_local) {
        return Err(PgOpenError::NotLoopback);
    }
    if !matches!(config.get_ssl_mode(), SslMode::Disable | SslMode::Prefer) {
        return Err(PgOpenError::TlsNotSupported);
    }
    if config.get_options().is_some() {
        return Err(PgOpenError::OptionsNotAllowed);
    }
    // Name the session after its world for pg_stat_activity.
    config
        .connect_timeout(CONNECT_TIMEOUT)
        .application_name(schema.as_str());
    // pg_temp comes last so a temporary table cannot shadow a world table.
    // synchronous_commit keeps acknowledged commits through a server crash even
    // if the server, database or role turns it off.
    config.options(&format!(
        "-c search_path={},pg_temp -c statement_timeout={STATEMENT_TIMEOUT_MS} \
         -c lock_timeout={LOCK_TIMEOUT_MS} \
         -c idle_in_transaction_session_timeout={IDLE_IN_TRANSACTION_TIMEOUT_MS} \
         -c synchronous_commit=on",
        schema.as_str()
    ));
    Ok(config)
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    /// An error proves that this transaction committed nothing.
    Statement,
    /// COMMIT was sent, so a lost reply proves nothing.
    Commit,
}

impl From<postgres::Error> for Failure {
    fn from(error: postgres::Error) -> Self {
        classify(Phase::Statement, error.code())
    }
}

/// No SQLSTATE means that the driver lost the connection. Keep only the code,
/// because the server's message can quote stored values.
fn classify(phase: Phase, code: Option<&SqlState>) -> Failure {
    let code = code.map(SqlState::code);
    let class = code.and_then(|code| code.get(..2));
    let rejected = |code: &str| StoreError::Rejected(code.to_owned());
    match (phase, code, class) {
        // Serialization failure and deadlock. Both rolled back, even if
        // reported by COMMIT.
        (_, Some("40001" | "40P01"), _) => Failure {
            retry: true,
            error: StoreError::Unavailable,
        },
        // Each insert follows a lookup of its key, so another writer has just
        // committed it. The next attempt's lookup returns the right answer.
        (_, Some(code @ "23505"), _) => Failure {
            retry: true,
            error: rejected(code),
        },
        // Broken constraint, or an exception raised by one of our triggers.
        (_, Some(code), Some("23" | "P0")) => rejected(code).into(),
        // Includes shutdowns and cancellations. They can arrive after the
        // commit became durable but before its reply was sent.
        (Phase::Commit, ..) => StoreError::OutcomeUnknown.into(),
        // Connection, resources, operator intervention, system error, then
        // lock, idle and transaction timeouts.
        (_, None, _)
        | (_, _, Some("08" | "53" | "57" | "58"))
        | (_, Some("55P03" | "25P03" | "25P04"), _) => StoreError::Unavailable.into(),
        (_, Some(code), _) => rejected(code).into(),
    }
}

/// Whether the session holds an invalid plan or statement name. The connection
/// is alive, so only a new one can prepare the statement again.
fn is_stale(failure: &Failure) -> bool {
    matches!(
        &failure.error,
        StoreError::Rejected(code) if matches!(code.as_str(), "0A000" | "26000")
    )
}

/// The caller drops a stale session, so the same work can succeed on the next
/// one. Every such failure precedes COMMIT, so nothing was committed.
fn retry_if_stale(failure: Failure) -> Failure {
    if is_stale(&failure) {
        Failure {
            retry: true,
            error: StoreError::Unavailable,
        }
    } else {
        failure
    }
}

#[derive(Clone, Copy)]
enum RetryPolicy {
    Standalone,
    Worker,
}

fn with_retries<T>(
    policy: RetryPolicy,
    mut attempt: impl FnMut() -> Result<T, Failure>,
    mut sleep: impl FnMut(Duration),
) -> Result<T, Failure> {
    // Only the worker may schedule another attempt for a queued delivery.
    if matches!(policy, RetryPolicy::Worker) {
        return attempt();
    }
    for failed in 1..MAX_ATTEMPTS.get() {
        match attempt() {
            Err(failure) if failure.retry => sleep(RETRY_PAUSE * failed),
            result => return result,
        }
    }
    attempt()
}

/// Prepared handles belong to exactly one connection. Only fixed store SQL
/// can enter this cache, never a parameter or a world-specific string.
#[derive(Default)]
struct Statements(BTreeMap<&'static str, Statement>);

impl Statements {
    fn get(
        &mut self,
        client: &mut impl GenericClient,
        sql: &'static str,
    ) -> Result<&Statement, postgres::Error> {
        use std::collections::btree_map::Entry;
        Ok(match self.0.entry(sql) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(client.prepare(sql)?),
        })
    }

    fn execute(
        &mut self,
        client: &mut impl GenericClient,
        sql: &'static str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<u64, postgres::Error> {
        let statement = self.get(client, sql)?;
        client.execute(statement, params)
    }
}

struct Session {
    client: Client,
    statements: Statements,
}

impl Session {
    fn new(client: Client) -> Self {
        Self {
            client,
            statements: Statements::default(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// Run `work` in one SERIALIZABLE transaction. Any error rolls it back.
fn attempt<T>(
    client: &mut Client,
    access: Access,
    work: impl FnOnce(&mut Transaction<'_>) -> Result<T, Failure>,
) -> Result<T, Failure> {
    let mut tx = client
        .build_transaction()
        .isolation_level(IsolationLevel::Serializable)
        .read_only(access == Access::Read)
        .start()?;
    let value = work(&mut tx)?;
    if access == Access::Read {
        tx.commit()?;
        return Ok(value);
    }
    // PostgreSQL stops the statement timeout before COMMIT runs deferred
    // triggers. Run them here, where they are bounded and cannot leave the
    // outcome unknown.
    tx.batch_execute("SET CONSTRAINTS ALL IMMEDIATE")?;
    tx.commit()
        .map_err(|error| classify(Phase::Commit, error.code()))?;
    Ok(value)
}

/// One world schema. A handle has one connection and replaces it after a
/// failure, so callers can retry on the same handle.
pub struct PgStore {
    config: Config,
    schema: SchemaName,
    client: Mutex<Option<Session>>,
}

/// Leave out the configuration because its user, host and database are private.
impl fmt::Debug for PgStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgStore")
            .field("schema", &self.schema.as_str())
            .finish_non_exhaustive()
    }
}

impl PgStore {
    /// Connect to `ELNATH_DATABASE_URL`, create `schema` if it is missing and
    /// apply outstanding migrations.
    pub fn open(schema: &str) -> Result<Self, PgOpenError> {
        Self::open_url(std::env::var_os(DATABASE_URL_ENV), schema)
    }

    fn open_url(url: Option<OsString>, schema: &str) -> Result<Self, PgOpenError> {
        let schema = SchemaName::parse(schema)?;
        let config = configure(url, &schema)?;
        let mut client = config.connect(NoTls).map_err(statement_error)?;
        migrate(&mut client, &schema)?;
        Ok(Self {
            config,
            schema,
            client: Mutex::new(Some(Session::new(client))),
        })
    }

    fn run<T>(
        &self,
        access: Access,
        policy: RetryPolicy,
        work: impl Fn(&mut Transaction<'_>, &mut Statements) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        // The slot stays empty after a panic or failure. Dropping the client
        // closes the session, which rolls back and releases its locks.
        let mut slot = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        let idle = slot
            .take()
            .and_then(|mut session| session.client.is_valid(PING_TIMEOUT).ok().map(|()| session));
        let mut session = match idle {
            Some(session) => session,
            None => Session::new(self.config.connect(NoTls)?),
        };
        let Session { client, statements } = &mut session;
        let key = self.schema.lock_key();
        if access == Access::Write {
            // Writers take turns, so transaction IDs become visible in
            // ascending order and Snapshot::postings only grows at its end.
            // Take the lock before BEGIN. Otherwise the snapshot would predate
            // the previous writer. After a lost COMMIT this also makes the
            // retry wait until the old session has finished.
            statements
                .execute(
                    client,
                    "SELECT pg_advisory_lock($1, $2)",
                    &[&LOCK_CLASS, &key],
                )
                .map_err(|error| retry_if_stale(error.into()))?;
        }
        let result = with_retries(
            policy,
            || attempt(client, access, |tx| work(tx, statements)),
            thread::sleep,
        );
        let released = access == Access::Read
            || statements
                .get(client, "SELECT pg_advisory_unlock($1, $2)")
                .and_then(|sql| client.query_one(sql, &[&LOCK_CLASS, &key]))
                .and_then(|row| row.try_get(0))
                .unwrap_or(false);
        if released && !result.as_ref().is_err_and(is_stale) {
            *slot = Some(session);
        }
        result.map_err(retry_if_stale)
    }
}

fn column<'a, T: FromSql<'a>>(row: &'a Row, index: usize) -> Result<T, StoreError> {
    row.try_get(index).map_err(|_| StoreError::Malformed)
}

/// The driver has no numeric type, so uint64 columns travel as text.
fn uint64(row: &Row, index: usize) -> Result<u64, StoreError> {
    parse_uint64(column(row, index)?)
}

/// numeric keeps the scale it was written with, so a whole number can read
/// back as `1.00`.
fn parse_uint64(text: &str) -> Result<u64, StoreError> {
    let whole = match text.split_once('.') {
        Some((whole, zeros)) if !zeros.is_empty() && zeros.bytes().all(|b| b == b'0') => whole,
        Some(_) => return Err(StoreError::Malformed),
        None => text,
    };
    whole.parse().map_err(|_| StoreError::Malformed)
}

fn tx_id(row: &Row, index: usize) -> Result<u64, StoreError> {
    u64::try_from(column::<i64>(row, index)?).map_err(|_| StoreError::Malformed)
}

fn actor_key(actor: Actor) -> &'static str {
    match actor {
        Actor::A => "A",
        Actor::B => "B",
    }
}

fn parse_actor(key: &str) -> Result<Actor, StoreError> {
    match key {
        "A" => Ok(Actor::A),
        "B" => Ok(Actor::B),
        _ => Err(StoreError::Malformed),
    }
}

fn parse_account(key: &str) -> Result<Account, StoreError> {
    if key == REPAIR_FUND {
        return Ok(Account::RepairFund);
    }
    parse_actor(key).map(Account::Contributor)
}

/// `Deliver` and `DeliverAt(1)` name the same claim but are different payloads.
fn action_key(action: Intent) -> Result<(&'static str, u64), StoreError> {
    match action {
        Intent::Deliver => Ok(("Deliver", 1)),
        Intent::DeliverAt(claim) => Ok(("DeliverAt", claim)),
        _ => Err(StoreError::InvalidDelivery),
    }
}

fn parse_action(key: &str, claim: u64) -> Result<Intent, StoreError> {
    match (key, claim) {
        ("Deliver", 1) => Ok(Intent::Deliver),
        ("DeliverAt", 1..) => Ok(Intent::DeliverAt(claim)),
        _ => Err(StoreError::Malformed),
    }
}

const SELECT_RECEIPT: &str = "SELECT actor_id, operation_id::text, crate_id::text, action, \
     claim::text, maker, tick::text, tx_id FROM operation_receipts";
static LOOKUP_RECEIPT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!("{SELECT_RECEIPT} WHERE actor_id = $1 AND operation_id = $2::text::numeric")
});

fn parse_receipt(row: &Row) -> Result<Delivery, StoreError> {
    let carrier = parse_actor(column(row, 0)?)?;
    Ok(Delivery {
        command: Command {
            actor: carrier,
            id: uint64(row, 1)?,
            action: parse_action(column(row, 3)?, uint64(row, 4)?)?,
        },
        crate_id: uint64(row, 2)?,
        receipt: Receipt {
            carrier,
            maker: column::<Option<&str>>(row, 5)?
                .map(parse_actor)
                .transpose()?,
            tick: uint64(row, 6)?,
        },
    })
}

/// Append one leg and apply it to the cached balance of an actor.
fn post(
    tx: &mut Transaction<'_>,
    statements: &mut Statements,
    group: i64,
    account: &str,
    amount: i64,
    reversal_of: Option<i64>,
) -> Result<(), Failure> {
    statements.execute(
        tx,
        "INSERT INTO ledger_postings (tx_id, account, amount, reversal_of)
         VALUES ($1, $2, $3, $4)",
        &[&group, &account, &amount, &reversal_of],
    )?;
    if account != REPAIR_FUND {
        let updated = statements.execute(
            tx,
            "UPDATE actor_credits SET balance = balance + $2::bigint WHERE actor_id = $1",
            &[&account, &amount],
        )?;
        if updated != 1 {
            return Err(StoreError::Malformed.into());
        }
    }
    Ok(())
}

fn commit_delivery(
    tx: &mut Transaction<'_>,
    statements: &mut Statements,
    delivery: Delivery,
) -> Result<Receipt, Failure> {
    let Delivery {
        command,
        crate_id,
        receipt,
    } = delivery;
    let actor = actor_key(command.actor);
    let operation_id = command.id.to_string();
    let lookup = statements.get(tx, &LOOKUP_RECEIPT)?;
    let prior = tx.query_opt(lookup, &[&actor, &operation_id])?;
    if let Some(row) = prior {
        return if parse_receipt(&row)? == delivery {
            Ok(receipt)
        } else {
            Err(StoreError::PayloadConflict.into())
        };
    }
    delivery.validate()?;
    let crate_key = crate_id.to_string();
    let consumed = statements.get(
        tx,
        "SELECT tx_id FROM consumed_crates WHERE crate_id = $1::text::numeric",
    )?;
    let consumed = tx.query_opt(consumed, &[&crate_key])?;
    if consumed.is_some() {
        return Err(StoreError::CrateAlreadyConsumed.into());
    }

    let insert = statements.get(
        tx,
        "INSERT INTO ledger_transactions DEFAULT VALUES RETURNING tx_id",
    )?;
    let group: i64 = column(&tx.query_one(insert, &[])?, 0)?;
    let (action, claim) = action_key(command.action)?;
    statements.execute(
        tx,
        "INSERT INTO operation_receipts
             (actor_id, operation_id, crate_id, action, claim, maker, tick, tx_id)
         VALUES ($1, $2::text::numeric, $3::text::numeric, $4, $5::text::numeric, $6,
                 $7::text::numeric, $8)",
        &[
            &actor,
            &operation_id,
            &crate_key,
            &action,
            &claim.to_string(),
            &receipt.maker.map(actor_key),
            &receipt.tick.to_string(),
            &group,
        ],
    )?;
    statements.execute(
        tx,
        "INSERT INTO consumed_crates (crate_id, tx_id) VALUES ($1::text::numeric, $2)",
        &[&crate_key, &group],
    )?;
    statements.execute(
        tx,
        "INSERT INTO bridge_state (crate_id, tx_id, installed, is_open)
         VALUES ($1::text::numeric, $2, 2, true)",
        &[&crate_key, &group],
    )?;
    // Update balances in actor order, as reversals do, to avoid deadlocks.
    let mut contributors: Vec<_> = delivery.contributors().collect();
    contributors.sort_unstable();
    for &contributor in &contributors {
        let contributor = actor_key(contributor);
        statements.execute(
            tx,
            "INSERT INTO npc_memories (npc_id, crate_id, tx_id, actor_id)
             VALUES ('Potter', $1::text::numeric, $2, $3)",
            &[&crate_key, &group, &contributor],
        )?;
        post(tx, statements, group, contributor, 1, None)?;
    }
    post(
        tx,
        statements,
        group,
        REPAIR_FUND,
        -(contributors.len() as i64),
        None,
    )?;
    Ok(receipt)
}

fn reverse_delivery(
    tx: &mut Transaction<'_>,
    statements: &mut Statements,
    original: i64,
) -> Result<u64, Failure> {
    // The schema requires this lock from every writer that reverses. Within
    // PgStore the world lock already serializes them.
    tx.execute("SELECT pg_advisory_xact_lock($1)", &[&original])?;
    let prior = tx.query_opt(
        "SELECT tx_id FROM ledger_transactions WHERE reversal_of = $1",
        &[&original],
    )?;
    if let Some(row) = prior {
        return Ok(tx_id(&row, 0)?);
    }
    // Only deliveries have a receipt, so this is empty for a reversal.
    let legs = tx.query(
        "SELECT p.account, p.amount FROM ledger_postings AS p
         JOIN operation_receipts AS r ON r.tx_id = p.tx_id
         WHERE p.tx_id = $1 ORDER BY p.account = 'repair_fund', p.account",
        &[&original],
    )?;
    if legs.is_empty() {
        return Err(StoreError::InvalidReversal.into());
    }
    let row = tx.query_one(
        "INSERT INTO ledger_transactions (reversal_of) VALUES ($1) RETURNING tx_id",
        &[&original],
    )?;
    let group = column(&row, 0)?;
    for leg in &legs {
        let amount: i64 = column(leg, 1)?;
        post(
            tx,
            statements,
            group,
            column(leg, 0)?,
            -amount,
            Some(original),
        )?;
    }
    Ok(tx_id(&row, 0)?)
}

fn read_snapshot(tx: &mut Transaction<'_>) -> Result<Snapshot, Failure> {
    let mut state = Snapshot::default();
    let mut receipts = BTreeMap::new();
    for row in tx.query(SELECT_RECEIPT, &[])? {
        let delivery = parse_receipt(&row)?;
        receipts.insert(tx_id(&row, 7)?, delivery.receipt);
        let key = (delivery.command.actor, delivery.command.id);
        state.operations.insert(key, delivery);
    }
    let receipt = |id: u64| receipts.get(&id).copied().ok_or(StoreError::Malformed);
    for row in tx.query("SELECT crate_id::text, tx_id FROM consumed_crates", &[])? {
        let key = uint64(&row, 0)?;
        state.consumed_crates.insert(key, tx_id(&row, 1)?);
    }
    for row in tx.query("SELECT crate_id::text, tx_id FROM bridge_state", &[])? {
        let repair = Repair::Open(receipt(tx_id(&row, 1)?)?);
        state.bridges.insert(uint64(&row, 0)?, repair);
    }
    // The schema seeds both actors. The snapshot omits the never-credited.
    for row in tx.query(
        "SELECT c.actor_id, c.balance::text FROM actor_credits AS c
         WHERE EXISTS (SELECT 1 FROM ledger_postings AS p WHERE p.account = c.actor_id)",
        &[],
    )? {
        let actor = parse_actor(column(&row, 0)?)?;
        state.actor_credits.insert(actor, uint64(&row, 1)?);
    }
    for row in tx.query(
        "SELECT crate_id::text, actor_id, tx_id FROM npc_memories WHERE npc_id = 'Potter'",
        &[],
    )? {
        let key = (uint64(&row, 0)?, parse_actor(column(&row, 1)?)?);
        let memory = Memory::WitnessedDelivery(receipt(tx_id(&row, 2)?)?);
        state.potter_memories.insert(key, memory);
    }
    // Carrier, other maker, then repair fund. A reversal has no receipt and
    // takes the order of its original.
    for row in tx.query(
        "SELECT p.tx_id, p.account, p.amount, p.reversal_of FROM ledger_postings AS p
         LEFT JOIN operation_receipts AS r ON r.tx_id = coalesce(p.reversal_of, p.tx_id)
         ORDER BY p.tx_id,
             CASE p.account WHEN r.actor_id THEN 0 WHEN 'repair_fund' THEN 2 ELSE 1 END",
        &[],
    )? {
        state.postings.push(Posting {
            tx_id: tx_id(&row, 0)?,
            account: parse_account(column(&row, 1)?)?,
            amount: column(&row, 2)?,
            reversal_of: column::<Option<i64>>(&row, 3)?
                .map(|id| u64::try_from(id).map_err(|_| StoreError::Malformed))
                .transpose()?,
        });
    }
    Ok(state)
}

impl TransactionalStore for PgStore {
    fn commit(&self, delivery: Delivery) -> Result<Receipt, StoreError> {
        self.run(Access::Write, RetryPolicy::Standalone, |tx, statements| {
            commit_delivery(tx, statements, delivery)
        })
        .map_err(|failure| failure.error)
    }

    fn commit_attempt(&self, delivery: Delivery) -> Result<Receipt, Failure> {
        self.run(Access::Write, RetryPolicy::Worker, |tx, statements| {
            commit_delivery(tx, statements, delivery)
        })
    }

    fn reverse(&self, tx_id: u64) -> Result<u64, StoreError> {
        // The column is a bigint, so a larger ID cannot exist.
        let original = i64::try_from(tx_id).map_err(|_| StoreError::InvalidReversal)?;
        self.run(Access::Write, RetryPolicy::Standalone, |tx, statements| {
            reverse_delivery(tx, statements, original)
        })
        .map_err(|failure| failure.error)
    }

    fn snapshot(&self) -> Result<Snapshot, StoreError> {
        self.run(Access::Read, RetryPolicy::Standalone, |tx, _| {
            read_snapshot(tx)
        })
        .map_err(|failure| failure.error)
    }
}

#[cfg(test)]
#[path = "../../tests/common/fake_pg.rs"]
mod fake_pg;

#[cfg(test)]
mod tests {
    use super::super::commit_worker::{CommitRequest, CommitWorker, CommitWorkerConfig};
    use super::*;
    use std::net::TcpListener;

    fn config(url: &str) -> Result<Config, PgOpenError> {
        configure(Some(url.into()), &SchemaName::parse("world").unwrap())
    }

    #[test]
    fn invalidated_statements_discard_the_live_session() {
        let server = fake_pg::FakePg::start();
        let store = PgStore::open_url(Some(server.url().into()), "world").unwrap();
        for (code, keep) in [("23514", true), ("0A000", false), ("26000", false)] {
            let failure = store
                .run(Access::Write, RetryPolicy::Worker, |_, _| {
                    Err::<(), _>(classify(Phase::Statement, Some(&SqlState::from_code(code))))
                })
                .unwrap_err();
            if keep {
                assert!(!failure.retry);
                assert!(matches!(failure.error, StoreError::Rejected(state) if state == code));
            } else {
                assert!(failure.retry, "{code}");
                assert!(matches!(failure.error, StoreError::Unavailable), "{code}");
            }
            assert_eq!(store.client.lock().unwrap().is_some(), keep);
            store.snapshot().unwrap();
        }
    }

    #[test]
    fn the_worker_commits_on_a_new_connection_after_a_statement_is_invalidated() {
        let delivery = Delivery {
            command: Command {
                actor: Actor::A,
                id: 1,
                action: Intent::Deliver,
            },
            crate_id: 1,
            receipt: Receipt {
                carrier: Actor::A,
                maker: Some(Actor::B),
                tick: 8,
            },
        };
        for code in ["0A000", "26000"] {
            // The world lock runs before the transaction, the lookup inside it.
            for statement in ["SELECT pg_advisory_lock(", SELECT_RECEIPT] {
                let server = fake_pg::FakePg::start();
                let store = PgStore::open_url(Some(server.url().into()), "world").unwrap();
                let connections = server.connections();
                server.fail_statement(statement, code);
                let mut worker = CommitWorker::spawn(store, CommitWorkerConfig::default()).unwrap();
                worker.try_submit(CommitRequest { delivery }).unwrap();
                let report = worker.shutdown(Duration::from_secs(10));
                let [outcome] = report.outcomes.as_slice() else {
                    panic!("{report:?}")
                };
                assert_eq!(outcome.attempts, 2, "{code} {statement}");
                assert_eq!(*outcome.result.as_ref().unwrap(), delivery.receipt);
                assert_eq!(server.connections(), connections + 1);
                assert_eq!(server.rows("operation_receipts"), 1);
                assert_eq!(server.rows("ledger_postings"), 3);
            }
        }
    }

    #[test]
    fn prepared_lookups_are_reused_only_on_their_original_connection() {
        let server = fake_pg::FakePg::start();
        assert!(fake_pg::FakePg::answers(&server.url(), server.token()));
        let store = PgStore::open_url(Some(server.url().into()), "world").unwrap();
        let delivery = Delivery {
            command: Command {
                actor: Actor::A,
                id: 1,
                action: Intent::Deliver,
            },
            crate_id: 1,
            receipt: Receipt {
                carrier: Actor::A,
                maker: Some(Actor::B),
                tick: 8,
            },
        };
        let lookup = || {
            let slot = store.client.lock().unwrap();
            slot.as_ref().unwrap().statements.0[LOOKUP_RECEIPT.as_str()].clone()
        };
        assert_eq!(store.commit(delivery).unwrap(), delivery.receipt);
        let first = lookup();
        // Clones of one prepared statement share its column metadata.
        assert!(!first.columns().is_empty());
        assert_eq!(store.commit_attempt(delivery).unwrap(), delivery.receipt);
        assert!(std::ptr::eq(first.columns(), lookup().columns()));
        server.cut_write(1, fake_pg::Cut::AfterCommit);
        assert!(matches!(
            store.commit(delivery),
            Err(StoreError::OutcomeUnknown)
        ));
        assert!(!server.cut_is_pending());
        assert_eq!(store.commit(delivery).unwrap(), delivery.receipt);
        assert!(!std::ptr::eq(first.columns(), lookup().columns()));
        assert_eq!(server.rows("operation_receipts"), 1);
        assert_eq!(server.rows("ledger_postings"), 3);
    }

    #[test]
    fn only_loopback_urls_are_accepted_and_every_wait_is_bounded() {
        for url in [
            "postgres://127.0.0.1/elnath",
            "postgresql://u:p@localhost:5433/elnath",
            "postgres://u@LOCALHOST/elnath?sslmode=disable",
            "postgres://[::1]:5432/elnath",
            "postgres://127.0.0.1:1,[::1]:2/elnath",
            "postgres://localhost/elnath?hostaddr=127.0.0.1",
            "host=127.0.0.1 dbname=elnath",
        ] {
            let config = config(url).unwrap();
            assert_eq!(config.get_connect_timeout(), Some(&CONNECT_TIMEOUT));
            assert_eq!(
                config.get_options(),
                Some(
                    "-c search_path=world,pg_temp -c statement_timeout=5000 \
                     -c lock_timeout=2000 -c idle_in_transaction_session_timeout=10000 \
                     -c synchronous_commit=on"
                )
            );
        }
        for url in [
            "postgres://db.example.com/elnath",
            "postgres://10.0.0.5/elnath",
            "postgres://0.0.0.0/elnath",
            "postgres://127.0.0.2/elnath",
            "postgres://[::]/elnath",
            "postgres://[::ffff:127.0.0.1]/elnath",
            "postgres://localhost.example.com/elnath",
            "postgres://127.0.0.1.example.com/elnath",
            "postgres://127.0.0.1@db.example.com/elnath",
            "postgres://127.0.0.1,db.example.com/elnath",
            "postgres://localhost/elnath?host=db.example.com",
            // hostaddr wins over host in the driver.
            "postgres://localhost/elnath?hostaddr=203.0.113.9",
            "postgres://%2Fvar%2Frun%2Fpostgresql/elnath",
            "postgres:///elnath",
        ] {
            assert!(
                matches!(config(url), Err(PgOpenError::NotLoopback)),
                "{url}"
            );
        }
        assert!(matches!(
            config("postgres://localhost/elnath?sslmode=require"),
            Err(PgOpenError::TlsNotSupported)
        ));
        assert!(matches!(
            config("postgres://localhost/elnath?options=-c%20statement_timeout%3D0"),
            Err(PgOpenError::OptionsNotAllowed)
        ));
        for missing in [None, Some(OsString::new())] {
            assert!(matches!(
                PgStore::open_url(missing, "world"),
                Err(PgOpenError::MissingUrl)
            ));
        }
    }

    #[test]
    fn errors_never_contain_any_part_of_the_url() {
        // Hold a port without accepting PostgreSQL connections on it.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        for url in [
            format!("postgres://hunter:hunter2@127.0.0.1:{port}/hunterdb"),
            "postgres://hunter:hunter2@db.hunter.example/hunterdb".into(),
            "postgres://hunter:hunter2@localhost/hunterdb?sslmode=require".into(),
            "postgres://hunter:hunter2@localhost/hunterdb?options=hunter".into(),
            "postgres://hunter:hunter2@localhost:hunterport/hunterdb".into(),
            // Unescaped delimiters move part of the password elsewhere.
            "postgres://hunter:pass@hunter2@localhost/hunterdb".into(),
            "postgres://hunter:pass?hunter2=1@localhost/hunterdb".into(),
            "postgres://hunter:pass/hunter2@localhost?hunter=1".into(),
            "hunter2".into(),
        ] {
            let error = PgStore::open_url(Some(url.clone().into()), "world").unwrap_err();
            for text in [error.to_string(), format!("{error:?}")] {
                assert!(!text.contains("hunter"), "{text}");
                assert!(!text.contains(&port.to_string()), "{text}");
            }
        }
        let store = PgStore {
            config: config("postgres://hunter:hunter2@localhost/hunterdb").unwrap(),
            schema: SchemaName::parse("world").unwrap(),
            client: Mutex::new(None),
        };
        assert_eq!(format!("{store:?}"), "PgStore { schema: \"world\", .. }");
    }

    #[test]
    fn an_unreachable_server_is_unavailable_and_commits_nothing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let store = PgStore {
            config: config(&format!("postgres://u:p@127.0.0.1:{port}/d")).unwrap(),
            schema: SchemaName::parse("world").unwrap(),
            client: Mutex::new(None),
        };
        assert!(matches!(store.snapshot(), Err(StoreError::Unavailable)));
        assert!(matches!(store.reverse(1), Err(StoreError::Unavailable)));
        // Rejected before connecting.
        assert!(matches!(
            store.reverse(u64::MAX),
            Err(StoreError::InvalidReversal)
        ));
    }

    #[test]
    fn sqlstates_map_to_retry_unavailable_unknown_or_rejected() {
        use Phase::{Commit, Statement};
        let check = |phase, code: Option<&str>| {
            let state = code.map(SqlState::from_code);
            let Failure { retry, error } = classify(phase, state.as_ref());
            (retry, format!("{error:?}"))
        };
        let unavailable = "Unavailable".to_owned();
        let unknown = "OutcomeUnknown".to_owned();
        for phase in [Statement, Commit] {
            for code in ["40001", "40P01"] {
                assert_eq!(check(phase, Some(code)), (true, unavailable.clone()));
            }
            assert_eq!(
                check(phase, Some("23505")),
                (true, "Rejected(\"23505\")".into())
            );
            for code in ["23503", "23514", "P0001"] {
                assert_eq!(
                    check(phase, Some(code)),
                    (false, format!("Rejected({code:?})"))
                );
            }
        }
        // Lost connection, shutdown, full disk, statement, lock, idle and
        // transaction timeouts.
        for code in [
            None,
            Some("08006"),
            Some("08007"),
            Some("53100"),
            Some("57P01"),
            Some("57014"),
            Some("55P03"),
            Some("25P03"),
            Some("25P04"),
        ] {
            assert_eq!(check(Statement, code), (false, unavailable.clone()));
            assert_eq!(check(Commit, code), (false, unknown.clone()));
        }
        for code in ["28P01", "42501", "42P01"] {
            assert_eq!(
                check(Statement, Some(code)),
                (false, format!("Rejected({code:?})"))
            );
            assert_eq!(check(Commit, Some(code)), (false, unknown.clone()));
        }
    }

    #[test]
    fn retries_are_bounded_and_only_follow_retryable_failures() {
        let conflict = || classify(Phase::Statement, Some(&SqlState::T_R_SERIALIZATION_FAILURE));
        let run = |policy, failures: u32, failure: &dyn Fn() -> Failure| {
            let mut calls = 0;
            let mut pauses = Vec::new();
            let result = with_retries(
                policy,
                || {
                    calls += 1;
                    if calls <= failures {
                        Err(failure())
                    } else {
                        Ok(calls)
                    }
                },
                |delay| pauses.push(delay.as_millis()),
            );
            (calls, result.map_err(|failure| failure.error), pauses)
        };
        use RetryPolicy::{Standalone, Worker};
        assert!(matches!(run(Standalone, 0, &conflict), (1, Ok(1), p) if p.is_empty()));
        assert!(matches!(
            run(Standalone, 4, &conflict),
            (5, Ok(5), p) if p == [10, 20, 30, 40]
        ));
        assert!(matches!(
            run(Standalone, u32::MAX, &conflict),
            (5, Err(StoreError::Unavailable), p) if p == [10, 20, 30, 40]
        ));
        assert!(matches!(
            run(Standalone, u32::MAX, &|| classify(Phase::Commit, None)),
            (1, Err(StoreError::OutcomeUnknown), p) if p.is_empty()
        ));
        assert!(matches!(
            run(Worker, u32::MAX, &conflict),
            (1, Err(StoreError::Unavailable), p) if p.is_empty()
        ));
    }

    #[test]
    fn uint64_text_accepts_any_scale_but_only_whole_numbers_in_range() {
        for (text, value) in [
            ("0", 0),
            ("0.0", 0),
            ("1.00", 1),
            ("42.0", 42),
            ("100", 100),
            ("18446744073709551615", u64::MAX),
            ("18446744073709551615.00", u64::MAX),
        ] {
            assert_eq!(parse_uint64(text).unwrap(), value, "{text}");
        }
        for text in [
            "1.5",
            "1.05",
            "1.50",
            "-1",
            "-1.00",
            "18446744073709551616",
            "18446744073709551616.0",
            "",
            ".0",
            "1.",
            "1.0.0",
            "1e2",
            "NaN",
        ] {
            assert!(
                matches!(parse_uint64(text), Err(StoreError::Malformed)),
                "{text}"
            );
        }
    }

    #[test]
    fn stored_keys_round_trip_and_reject_unknown_values() {
        for actor in [Actor::A, Actor::B] {
            assert_eq!(parse_actor(actor_key(actor)).unwrap(), actor);
            assert_eq!(
                parse_account(actor_key(actor)).unwrap(),
                Account::Contributor(actor)
            );
        }
        assert_eq!(parse_account(REPAIR_FUND).unwrap(), Account::RepairFund);
        assert!(matches!(parse_actor("C"), Err(StoreError::Malformed)));
        for action in [
            Intent::Deliver,
            Intent::DeliverAt(1),
            Intent::DeliverAt(u64::MAX),
        ] {
            let (key, claim) = action_key(action).unwrap();
            assert_eq!(parse_action(key, claim).unwrap(), action);
        }
        assert!(matches!(
            action_key(Intent::Join),
            Err(StoreError::InvalidDelivery)
        ));
        for (key, claim) in [("Deliver", 2), ("DeliverAt", 0), ("Join", 1)] {
            assert!(matches!(
                parse_action(key, claim),
                Err(StoreError::Malformed)
            ));
        }
    }
}
