//! A loopback server that speaks enough of the PostgreSQL protocol to run the
//! real `PgStore` and cut its connection at a chosen point. It matches the
//! store's statements by prefix, keeps the rows they insert and applies them at
//! COMMIT. It evaluates no SQL, constraint, trigger or lock, so it is evidence
//! about the client's recovery only and never about the schema.
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    process,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const BOOL: u32 = 16;
const NAME: u32 = 19;
const INT8: u32 = 20;
const INT4: u32 = 23;
const TEXT: u32 = 25;
const VOID: u32 = 2278;

/// Sent in place of a protocol version to ask a fake for its token. PostgreSQL
/// refuses an unknown version before authentication, so asking changes nothing.
const IDENTIFY: [u8; 4] = *b"FAKE";
const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(5);
/// Bytes read past the expected token, to notice a longer answer.
const IDENTIFY_SLACK: u64 = 64;

/// Values stay in the binary format the driver sent, so they can be echoed.
type Row = Vec<Option<Vec<u8>>>;
type Tables = BTreeMap<String, Vec<Row>>;

/// Where to drop the connection, instead of replying.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cut {
    /// Every statement ran, COMMIT was never received. The rows are lost.
    BeforeCommit,
    /// The rows are durable, but the client never hears about it.
    AfterCommit,
}

#[derive(Default)]
struct State {
    durable: Tables,
    /// Identity values are not returned by a rollback.
    last_tx_id: i64,
    writes: u32,
    cut: Option<(u32, Cut)>,
    /// Statement prefix and SQLSTATE of one failure to come.
    failure: Option<(String, String)>,
    connections: usize,
}

pub struct FakePg {
    port: u16,
    token: String,
    state: Arc<Mutex<State>>,
}

fn locked(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FakePg {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        let started = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let token = format!("fake-{}-{port}-{}", process::id(), started.as_nanos());
        let identity = token.clone();
        // Runs until the test process exits.
        thread::spawn(move || {
            for stream in listener.incoming() {
                let state = shared.clone();
                let token = identity.clone();
                thread::spawn(move || Session::new(stream.unwrap(), state).serve(&token));
            }
        });
        Self { port, token, state }
    }

    /// The marker words let a test search output for leaked credentials.
    pub fn url(&self) -> String {
        Self::url_at(self.port)
    }

    fn url_at(port: u16) -> String {
        format!("postgres://leakuser:leakpass@127.0.0.1:{port}/leakdb")
    }

    /// Unique to this server and never written anywhere but to its children.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Whether `url` leads to the running fake that owns `token`. Only the
    /// server's own answer counts, because a variable can be inherited.
    pub fn answers(url: &str, token: &str) -> bool {
        let port = url
            .rsplit_once('/')
            .and_then(|(address, _)| address.rsplit_once(':'))
            .and_then(|(_, port)| port.parse().ok());
        let Some(port) = port.filter(|&port| url == Self::url_at(port)) else {
            return false;
        };
        let ask = || {
            let mut stream =
                TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), IDENTIFY_TIMEOUT)?;
            stream.set_read_timeout(Some(IDENTIFY_TIMEOUT))?;
            stream.write_all(&8u32.to_be_bytes())?;
            stream.write_all(&IDENTIFY)?;
            // Read to the end, so a prefix of the real token is not a match.
            let mut answer = Vec::new();
            let limit = token.len() as u64 + IDENTIFY_SLACK;
            stream.take(limit).read_to_end(&mut answer)?;
            std::io::Result::Ok(answer)
        };
        !token.is_empty() && ask().is_ok_and(|answer| answer == token.as_bytes())
    }

    /// Cut the `nth` store write from now, counting from 1. Migrations do not
    /// count.
    pub fn cut_write(&self, nth: u32, cut: Cut) {
        let mut state = locked(&self.state);
        state.cut = Some((state.writes + nth, cut));
    }

    pub fn cut_is_pending(&self) -> bool {
        locked(&self.state).cut.is_some()
    }

    /// Answer the next execution of a statement that starts with `prefix` with
    /// this SQLSTATE, and keep the connection open.
    #[allow(dead_code)] // Only the store's unit tests need it.
    pub fn fail_statement(&self, prefix: &str, code: &str) {
        locked(&self.state).failure = Some((prefix.to_owned(), code.to_owned()));
    }

    /// Database connections accepted so far.
    #[allow(dead_code)] // Only the store's unit tests need it.
    pub fn connections(&self) -> usize {
        locked(&self.state).connections
    }

    /// Every durable row.
    pub fn image(&self) -> Tables {
        locked(&self.state).durable.clone()
    }

    pub fn rows(&self, table: &str) -> usize {
        self.image().get(table).map_or(0, Vec::len)
    }
}

struct Session {
    stream: TcpStream,
    state: Arc<Mutex<State>>,
    statements: BTreeMap<String, String>,
    bound: (String, Row),
    staged: Tables,
    in_transaction: bool,
    /// Set at the store's last statement before COMMIT.
    cut: Option<Cut>,
}

/// Take a NUL-terminated string off the front.
fn text(body: &mut &[u8]) -> String {
    let end = body.iter().position(|&b| b == 0).unwrap();
    let value = String::from_utf8(body[..end].to_vec()).unwrap();
    *body = &body[end + 1..];
    value
}

fn int16(body: &mut &[u8]) -> usize {
    let (head, rest) = body.split_at(2);
    *body = rest;
    u16::from_be_bytes(head.try_into().unwrap()).into()
}

fn int8(value: &Option<Vec<u8>>) -> i64 {
    i64::from_be_bytes(value.as_deref().unwrap().try_into().unwrap())
}

fn table_of(sql: &str) -> &str {
    let name = sql.strip_prefix("INSERT INTO ").unwrap();
    let name = name.split([' ', '\n']).next().unwrap();
    name.rsplit('.').next().unwrap()
}

/// Parameter and column types.
fn describe(sql: &str) -> (&'static [u32], &'static [u32]) {
    const SHAPES: &[(&str, &[u32], &[u32])] = &[
        (
            "SELECT pg_advisory_xact_lock($1, $2)",
            &[INT4, INT4],
            &[VOID],
        ),
        ("SELECT pg_advisory_lock(", &[INT4, INT4], &[VOID]),
        ("SELECT pg_advisory_unlock(", &[INT4, INT4], &[BOOL]),
        ("SELECT EXISTS (SELECT 1 FROM pg_catalog", &[NAME], &[BOOL]),
        ("SELECT to_regclass(", &[TEXT], &[BOOL]),
        ("SELECT version, checksum FROM", &[], &[INT4, TEXT]),
        ("SELECT tx_id FROM consumed_crates", &[TEXT], &[INT8]),
        ("SELECT crate_id::text, tx_id FROM", &[], &[TEXT, INT8]),
        ("SELECT c.actor_id, c.balance::text", &[], &[TEXT, TEXT]),
        (
            "SELECT crate_id::text, actor_id, tx_id",
            &[],
            &[TEXT, TEXT, INT8],
        ),
        ("SELECT p.tx_id, p.account", &[], &[INT8, TEXT, INT8, INT8]),
        ("UPDATE actor_credits SET", &[TEXT, INT8], &[]),
    ];
    const RECEIPT: &[u32] = &[TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, TEXT, INT8];
    if sql.starts_with("SELECT actor_id, operation_id::text") {
        let filtered = sql.contains("WHERE actor_id = $1");
        return (if filtered { &[TEXT, TEXT] } else { &[] }, RECEIPT);
    }
    if sql.starts_with("INSERT INTO ") {
        return match table_of(sql) {
            "schema_migrations" => (&[INT4, TEXT], &[]),
            "ledger_transactions" => (&[], &[INT8]),
            "operation_receipts" => (RECEIPT, &[]),
            "consumed_crates" | "bridge_state" => (&[TEXT, INT8], &[]),
            "npc_memories" => (&[TEXT, INT8, TEXT], &[]),
            "ledger_postings" => (&[INT8, TEXT, INT8, INT8], &[]),
            other => panic!("unexpected table {other}"),
        };
    }
    SHAPES
        .iter()
        .find(|(prefix, ..)| sql.starts_with(prefix))
        .map(|&(_, parameters, columns)| (parameters, columns))
        .unwrap_or_else(|| panic!("unexpected statement {sql}"))
}

impl Session {
    fn new(stream: TcpStream, state: Arc<Mutex<State>>) -> Self {
        Self {
            stream,
            state,
            statements: BTreeMap::new(),
            bound: Default::default(),
            staged: Tables::new(),
            in_transaction: false,
            cut: None,
        }
    }

    /// Every length field includes its own four bytes.
    fn body(&mut self) -> Option<Vec<u8>> {
        let mut length = [0; 4];
        self.stream.read_exact(&mut length).ok()?;
        let mut body = vec![0; u32::from_be_bytes(length) as usize - length.len()];
        self.stream.read_exact(&mut body).ok()?;
        Some(body)
    }

    /// A client that has gone away is noticed by the next read.
    fn send(&mut self, tag: u8, body: &[u8]) {
        let mut message = vec![tag];
        message.extend((body.len() as u32 + 4).to_be_bytes());
        message.extend(body);
        let _ = self.stream.write_all(&message);
    }

    fn ready(&mut self) {
        self.send(b'Z', if self.in_transaction { b"T" } else { b"I" });
    }

    /// Returning drops the connection and any uncommitted rows.
    fn serve(mut self, token: &str) {
        let Some(startup) = self.body() else { return };
        if startup == IDENTIFY {
            let _ = self.stream.write_all(token.as_bytes());
            return;
        }
        locked(&self.state).connections += 1;
        self.send(b'R', &[0; 4]);
        self.ready();
        loop {
            let mut tag = [0];
            if self.stream.read_exact(&mut tag).is_err() {
                return;
            }
            let Some(body) = self.body() else { return };
            let mut body = body.as_slice();
            match tag[0] {
                b'Q' => {
                    let sql = text(&mut body);
                    if !self.simple(&sql) {
                        return;
                    }
                }
                b'P' => {
                    let name = text(&mut body);
                    self.statements.insert(name, text(&mut body));
                    self.send(b'1', &[]);
                }
                b'D' => {
                    assert_eq!(body[0], b'S');
                    body = &body[1..];
                    let (parameters, columns) = describe(&self.statements[&text(&mut body)]);
                    self.describe(parameters, columns);
                }
                b'B' => {
                    text(&mut body);
                    let sql = self.statements[&text(&mut body)].clone();
                    for _ in 0..int16(&mut body) {
                        assert_eq!(int16(&mut body), 1, "expected binary parameters");
                    }
                    let row = (0..int16(&mut body)).map(|_| {
                        let (length, rest) = body.split_at(4);
                        let length = i32::from_be_bytes(length.try_into().unwrap());
                        // -1 is NULL.
                        let (value, rest) = rest.split_at(length.max(0) as usize);
                        body = rest;
                        (length >= 0).then(|| value.to_vec())
                    });
                    self.bound = (sql, row.collect());
                    self.send(b'2', &[]);
                }
                b'E' => self.execute(),
                b'S' => self.ready(),
                b'C' => self.send(b'3', &[]),
                b'X' => return,
                other => panic!("unexpected message {:?}", char::from(other)),
            }
        }
    }

    fn describe(&mut self, parameters: &[u32], columns: &[u32]) {
        let mut body = (parameters.len() as u16).to_be_bytes().to_vec();
        body.extend(parameters.iter().flat_map(|oid| oid.to_be_bytes()));
        self.send(b't', &body);
        if columns.is_empty() {
            return self.send(b'n', &[]);
        }
        let mut body = (columns.len() as u16).to_be_bytes().to_vec();
        for oid in columns {
            // Name, table, column, type, type size, modifier, format.
            body.extend(b"c\0\0\0\0\0\0\0");
            body.extend(oid.to_be_bytes());
            body.extend([0xff; 6]);
            body.extend([0, 0]);
        }
        self.send(b'T', &body);
    }

    /// Transaction control and DDL. Returns false to cut the connection.
    fn simple(&mut self, sql: &str) -> bool {
        if sql.is_empty() {
            self.send(b'I', &[]);
        } else {
            if sql.starts_with("START TRANSACTION") || sql.starts_with("BEGIN") {
                self.in_transaction = true;
            } else if sql == "SET CONSTRAINTS ALL IMMEDIATE" {
                let mut state = locked(&self.state);
                state.writes += 1;
                let current = state.writes;
                self.cut = state
                    .cut
                    .take_if(|(nth, _)| *nth == current)
                    .map(|(_, cut)| cut);
                if self.cut == Some(Cut::BeforeCommit) {
                    return false;
                }
            } else if sql == "COMMIT" || sql == "ROLLBACK" {
                self.in_transaction = false;
                let staged = std::mem::take(&mut self.staged);
                if sql == "COMMIT" {
                    let mut state = locked(&self.state);
                    for (table, rows) in staged {
                        state.durable.entry(table).or_default().extend(rows);
                    }
                    if self.cut == Some(Cut::AfterCommit) {
                        return false;
                    }
                }
            }
            self.send(b'C', b"OK\0");
        }
        self.ready();
        true
    }

    fn stage(&mut self, table: &str, row: Row) {
        self.staged.entry(table.to_owned()).or_default().push(row);
    }

    /// Committed rows, then this transaction's own.
    fn read(&self, table: &str) -> Vec<Row> {
        let state = locked(&self.state);
        [&state.durable, &self.staged]
            .into_iter()
            .filter_map(|tables| tables.get(table))
            .flatten()
            .cloned()
            .collect()
    }

    fn execute(&mut self) {
        let (sql, values) = std::mem::take(&mut self.bound);
        let failure = locked(&self.state)
            .failure
            .take_if(|(prefix, _)| sql.starts_with(prefix.as_str()));
        if let Some((_, code)) = failure {
            // The driver sends Sync right after Execute, so nothing is skipped.
            return self.send(b'E', format!("SERROR\0C{code}\0Minjected\0\0").as_bytes());
        }
        let rows = self.run(&sql, values);
        let count = rows.len();
        for row in rows {
            let mut body = (row.len() as u16).to_be_bytes().to_vec();
            for value in row {
                match value {
                    Some(value) => {
                        body.extend((value.len() as i32).to_be_bytes());
                        body.extend(value);
                    }
                    None => body.extend((-1_i32).to_be_bytes()),
                }
            }
            self.send(b'D', &body);
        }
        // The driver reads the affected row count from the last word.
        let tag = match sql.split(' ').next().unwrap() {
            "SELECT" => format!("SELECT {count}\0"),
            "UPDATE" => "UPDATE 1\0".to_owned(),
            _ => "INSERT 0 1\0".to_owned(),
        };
        self.send(b'C', tag.as_bytes());
    }

    fn run(&mut self, sql: &str, values: Row) -> Vec<Row> {
        let flag = |value: bool| vec![vec![Some(vec![u8::from(value)])]];
        if sql.starts_with("INSERT INTO ledger_transactions") {
            let id = {
                let mut state = locked(&self.state);
                state.last_tx_id += 1;
                state.last_tx_id
            };
            let row = vec![Some(id.to_be_bytes().to_vec())];
            self.stage("ledger_transactions", row.clone());
            return vec![row];
        }
        if sql.starts_with("INSERT INTO ") {
            self.stage(table_of(sql), values);
            return vec![];
        }
        if sql.starts_with("UPDATE actor_credits") {
            // One row per change, so a repeated credit stays visible.
            self.stage("actor_credits", values);
            return vec![];
        }
        if sql.starts_with("SELECT pg_advisory_unlock") {
            return flag(true);
        }
        if sql.starts_with("SELECT pg_advisory_") {
            return vec![vec![Some(vec![])]];
        }
        if sql.starts_with("SELECT EXISTS") || sql.starts_with("SELECT to_regclass") {
            return flag(!self.read("schema_migrations").is_empty());
        }
        if sql.starts_with("SELECT version, checksum") {
            return self.read("schema_migrations");
        }
        if sql.starts_with("SELECT actor_id, operation_id") {
            let mut rows = self.read("operation_receipts");
            rows.retain(|row| row.starts_with(&values));
            return rows;
        }
        if sql.starts_with("SELECT tx_id FROM consumed_crates") {
            let mut rows = self.read("consumed_crates");
            rows.retain(|row| row.starts_with(&values));
            return rows.into_iter().map(|row| row[1..].to_vec()).collect();
        }
        if let Some(table) = sql.strip_prefix("SELECT crate_id::text, tx_id FROM ") {
            return self.read(table);
        }
        if sql.starts_with("SELECT c.actor_id, c.balance") {
            let mut balances = BTreeMap::new();
            for row in self.read("actor_credits") {
                *balances.entry(row[0].clone()).or_insert(0) += int8(&row[1]);
            }
            return balances
                .into_iter()
                .map(|(actor, sum)| vec![actor, Some(sum.to_string().into_bytes())])
                .collect();
        }
        if sql.starts_with("SELECT crate_id::text, actor_id, tx_id") {
            let rows = self.read("npc_memories").into_iter();
            return rows
                .map(|row| [0, 2, 1].map(|i| row[i].clone()).into())
                .collect();
        }
        assert!(sql.starts_with("SELECT p.tx_id, p.account"), "{sql}");
        let carriers: BTreeMap<_, _> = self
            .read("operation_receipts")
            .into_iter()
            .map(|row| (int8(&row[7]), row[0].clone()))
            .collect();
        let mut rows = self.read("ledger_postings");
        rows.sort_by_key(|row| {
            let place = if row[1] == carriers[&int8(&row[0])] {
                0
            } else if row[1].as_deref() == Some(b"repair_fund") {
                2
            } else {
                1
            };
            (int8(&row[0]), place)
        });
        rows
    }
}
