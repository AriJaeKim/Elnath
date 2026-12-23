//! Breadth-first explorer for two clients talking to one authority. It owns the
//! network and the crashes. An [`Authority`] runs production code for every
//! frame, so nothing here predicts a game rule. Two server rules are copied,
//! because their types are private. [`Search::live`] mirrors how a `Seat` drops a
//! `Submit` whose `seq` is not newer than the last one it accepted.
//! [`Action::ServerRestart`] mirrors how `<save>.seats` returns the numbers that
//! belong to the atlas in `<save>`, whichever atlas a crash leaves there.
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    hash::Hash,
};

pub const MAX_OPS: usize = 5;
const ACTORS: usize = 2;

/// How the authority recognises a repeated message.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Identity {
    /// `(actor, operation_id)` with a stored reply. It survives a restart.
    Operation,
    /// The seat's submission number (`Submit::seq`), which outlives a link. The
    /// client compares its own pack before it submits again under a new number.
    Seat,
    /// As `Seat`, but the client repeats its latest submission under the old
    /// number without looking, like `elnath_net::resend`. After a server restart
    /// it does so even if it had its reply. It remembers only that one, so each
    /// actor may have one operation.
    SeatResend,
    /// As `Seat`, but the client submits again under a new number without looking.
    SeatBlind,
}

#[derive(Clone)]
pub struct Op {
    pub actor: usize,
    pub label: &'static str,
}

/// What each operation is known to have done. [`Identity::Operation`] keeps its
/// first reply, refusals included. A seat keeps what the owner's pack shows, so a
/// refused submission stays `None`.
pub type Outcomes = [Option<String>; MAX_OPS];

pub struct Frame<N> {
    pub node: N,
    /// One per operation in the frame, in the same order.
    pub replies: Vec<String>,
    pub outcomes: Outcomes,
}

pub trait Authority {
    /// Everything that survives a crash. Each frame starts by loading it.
    type Node: Clone + Eq + Hash;
    fn identity(&self) -> Identity;
    fn ops(&self) -> &[Op];
    fn start(&self) -> Self::Node;
    /// Handle one frame holding at most one operation per actor, in slot order.
    fn frame(
        &self,
        node: &Self::Node,
        done: &Outcomes,
        ops: &[usize],
    ) -> Result<Frame<Self::Node>, String>;
    /// Whether two operations may share one tick.
    fn shares_ticks(&self) -> bool {
        false
    }
    /// Ownership and conservation. Runs once on every distinct node.
    fn audit(&self, node: &Self::Node, done: &Outcomes) -> Result<(), String>;
    /// Name the ending, so a caller can assert that every winner was reached.
    /// `Err` if something is missing that only a finished run must have.
    fn ending(&self, node: &Self::Node, done: &Outcomes) -> Result<String, String>;
    /// The seat numbers a restarted server begins with, from those `saved` with
    /// its atlas and the `newest` before it stopped. Only a fault overrides this.
    fn restored_seats(&self, saved: [u8; ACTORS], _newest: [u8; ACTORS]) -> [u8; ACTORS] {
        saved
    }
}

#[derive(Clone, Copy)]
pub struct Budget {
    pub crashes: u8,
    pub duplicates: u8,
    /// Restarts of the whole server from its save. Seat identities only: a turn
    /// with an operation ID is saved before its reply, so `crashes` covers it.
    pub restarts: u8,
    /// Saves between frames. A server also saves once as it starts.
    pub checkpoints: u8,
    /// The server saves as it stops. Otherwise it is killed, and a restart goes
    /// back to the last checkpoint.
    pub saves_on_exit: bool,
    /// Exceeding either limit fails. A truncated search proves nothing.
    pub states: usize,
    pub depth: usize,
    /// Leave states at this depth unexpanded. Only for proving that a
    /// counterexample has no shorter one.
    pub cut: Option<usize>,
}

#[derive(Debug)]
pub struct Report {
    pub states: usize,
    pub transitions: usize,
    /// Distinct durable authority states.
    pub nodes: usize,
    /// Frames run through production code. The rest reused a result.
    pub frames: usize,
    pub depth: usize,
    /// Distinct action sequences from the start to a finished state, summed over
    /// every ending.
    pub interleavings: u128,
    pub endings: BTreeSet<String>,
    /// Restart transitions whose save held the effect of an operation, and those
    /// that undid one. A restart can do both.
    pub kept: usize,
    pub rolled_back: usize,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Deliver(usize),
    Together(usize, usize),
    Duplicate(usize),
    Reply(usize),
    /// The authority restarts. Every request and reply in flight is lost.
    Crash,
    /// One client's link drops with everything on it. The authority keeps running.
    Disconnect(usize),
    /// The server saves its atlas and seat numbers. A crash between those two
    /// files leaves the previous save in force, as if this had not happened.
    Checkpoint,
    /// The server process ends with both links, then starts from its save.
    ServerRestart,
    /// One client gets its seat back from a restarted server and reads its number.
    Reconnect(usize),
    /// The client has no reply and nothing in flight. On a link this needs a
    /// disconnect first.
    Retry(usize),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Message {
    copies: u8,
    seq: u8,
    reply: bool,
    settled: bool,
    /// The seat ignored every copy as stale and sent no reply. Only a disconnect
    /// lets the client send again.
    dropped: bool,
}

impl Message {
    /// Nothing in flight, and the client has its reply or will never get one.
    fn finished(&self) -> bool {
        self.copies == 0 && !self.reply && (self.settled || self.dropped)
    }

    /// The link is gone, with every copy and reply on it.
    fn cut(&mut self, identity: Identity) {
        self.copies = 0;
        self.reply = false;
        // A resend needs the old number. Others get a new one.
        if identity != Identity::SeatResend {
            self.seq = 0;
        }
        self.dropped = false;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct State {
    node: u32,
    messages: [Message; MAX_OPS],
    /// Newest submission number each seat accepted, and the next to send.
    seen: [u8; ACTORS],
    next: [u8; ACTORS],
    /// No link since a server restart.
    offline: [bool; ACTORS],
    /// The node and seat numbers of the last checkpoint. Zero once no restart is
    /// left to read them, so that states which differ only here count as one.
    saved: (u32, [u8; ACTORS]),
    crashes: u8,
    duplicates: u8,
    restarts: u8,
    checkpoints: u8,
}

/// The state and action that first reached a state. The start has none.
type Edge = Option<(usize, Action)>;

struct Search<'a, A: Authority> {
    authority: &'a A,
    nodes: Vec<(A::Node, Outcomes)>,
    index: HashMap<(A::Node, Outcomes), u32>,
    /// Node reached by running these operations in one frame.
    memo: HashMap<(u32, Vec<usize>), u32>,
    saves_on_exit: bool,
    kept: usize,
    rolled_back: usize,
}

impl<A: Authority> Search<'_, A> {
    fn intern(&mut self, node: A::Node, done: Outcomes) -> Result<u32, String> {
        let key = (node, done);
        if let Some(&id) = self.index.get(&key) {
            return Ok(id);
        }
        self.authority.audit(&key.0, &key.1)?;
        let id = self.nodes.len() as u32;
        self.nodes.push(key.clone());
        self.index.insert(key, id);
        Ok(id)
    }

    /// Production is deterministic, so one run per node and frame is enough.
    fn frame(&mut self, node: u32, ops: &[usize]) -> Result<u32, String> {
        let key = (node, ops.to_vec());
        if let Some(hit) = self.memo.get(&key) {
            return Ok(*hit);
        }
        let (before, done) = self.nodes[node as usize].clone();
        let after = self.authority.frame(&before, &done, ops)?;
        let durable = self.authority.identity() == Identity::Operation;
        for (&op, reply) in ops.iter().zip(&after.replies) {
            match &done[op] {
                Some(first) if durable && first != reply => {
                    return Err(format!("retry changed the receipt: {first} then {reply}"));
                }
                Some(_) if !durable && after.outcomes[op] != done[op] => {
                    return Err("one submission applied twice".into());
                }
                _ => {}
            }
        }
        // Audit first. It names what a changed state broke.
        let next = self.intern(after.node, after.outcomes)?;
        if durable && ops.iter().all(|&op| done[op].is_some()) && next != node {
            return Err("a duplicate changed the durable state".into());
        }
        self.memo.insert(key, next);
        Ok(next)
    }

    fn actions(&self, state: &State) -> Vec<Action> {
        let ops = self.authority.ops();
        let durable = self.authority.identity() == Identity::Operation;
        let mut actions = Vec::new();
        for (op, m) in state.messages[..ops.len()].iter().enumerate() {
            if m.copies > 0 {
                actions.push(Action::Deliver(op));
            }
            if self.authority.shares_ticks() && ops[op].actor == 0 && self.live(state, op) {
                for (other, _) in ops.iter().enumerate().filter(|(_, o)| o.actor == 1) {
                    if self.live(state, other) {
                        actions.push(Action::Together(op, other));
                    }
                }
            }
            if m.copies == 1 && state.duplicates > 0 {
                actions.push(Action::Duplicate(op));
            }
            if m.reply {
                actions.push(Action::Reply(op));
            }
            if m.copies == 0 && !m.reply && !m.finished() && !state.offline[ops[op].actor] {
                actions.push(Action::Retry(op));
            }
        }
        if state.crashes > 0 {
            // A link with a dropped message can still go down, which frees it.
            let in_flight = |actor: Option<usize>| {
                (ops.iter().zip(&state.messages)).any(|(op, m)| {
                    actor.is_none_or(|a| a == op.actor) && (m.copies > 0 || m.reply || m.dropped)
                })
            };
            if durable {
                if in_flight(None) {
                    actions.push(Action::Crash);
                }
            } else {
                actions.extend(
                    (0..ACTORS)
                        .filter(|&a| in_flight(Some(a)))
                        .map(Action::Disconnect),
                );
            }
        }
        let away = (0..ACTORS).filter(|&a| state.offline[a]);
        actions.extend(away.map(Action::Reconnect));
        if state.checkpoints > 0 && state.saved != (state.node, state.seen) {
            actions.push(Action::Checkpoint);
        }
        if state.restarts > 0 {
            actions.push(Action::ServerRestart);
        }
        actions
    }

    /// In flight, and newer than every submission this seat already accepted.
    fn live(&self, state: &State, op: usize) -> bool {
        let m = state.messages[op];
        m.copies > 0
            && (self.authority.identity() == Identity::Operation
                || m.seq > state.seen[self.authority.ops()[op].actor])
    }

    fn step(&mut self, mut state: State, action: Action) -> Result<State, String> {
        let ops = self.authority.ops();
        let identity = self.authority.identity();
        match action {
            Action::Deliver(op) => {
                let live = self.live(&state, op);
                let m = &mut state.messages[op];
                m.copies -= 1;
                if live {
                    self.deliver(&mut state, &[op])?;
                } else {
                    // A stale repeat of an accepted message still has its reply.
                    m.dropped = m.copies == 0 && !m.reply && !m.settled;
                }
            }
            Action::Together(a, b) => {
                state.messages[a].copies -= 1;
                state.messages[b].copies -= 1;
                self.deliver(&mut state, &[a, b])?;
            }
            Action::Duplicate(op) => {
                state.messages[op].copies += 1;
                state.duplicates -= 1;
            }
            Action::Reply(op) => {
                state.messages[op].reply = false;
                state.messages[op].settled = true;
            }
            Action::Crash | Action::Disconnect(_) => {
                state.crashes -= 1;
                for (actor, m) in ops.iter().map(|op| op.actor).zip(&mut state.messages) {
                    if !matches!(action, Action::Disconnect(gone) if gone != actor) {
                        m.cut(identity);
                    }
                }
                if let Action::Disconnect(actor) = action {
                    // The seat keeps its number, and the new link counts on from it.
                    state.next[actor] = state.seen[actor] + 1;
                }
            }
            Action::Checkpoint => {
                state.checkpoints -= 1;
                state.saved = (state.node, state.seen);
            }
            Action::ServerRestart => {
                state.restarts -= 1;
                let (before, newest) = (state.node, state.seen);
                if !self.saves_on_exit {
                    (state.node, state.seen) = state.saved;
                }
                state.seen = self.authority.restored_seats(state.seen, newest);
                let [was, is] = [before, state.node].map(|node| &self.nodes[node as usize].1);
                self.kept += usize::from(is.iter().any(Option::is_some));
                let undone = |(was, is): (&Option<_>, &Option<_>)| was.is_some() && is.is_none();
                self.rolled_back += usize::from(was.iter().zip(is).any(undone));
                for m in &mut state.messages[..ops.len()] {
                    m.cut(identity);
                    // The save may be older than the reply.
                    m.settled = false;
                }
                state.offline = [true; ACTORS];
                state.next = [0; ACTORS];
                if state.restarts > 0 {
                    state.saved = (state.node, state.seen);
                } else {
                    (state.saved, state.checkpoints) = Default::default();
                }
            }
            Action::Reconnect(actor) => {
                state.offline[actor] = false;
                state.next[actor] = state.seen[actor] + 1;
            }
            Action::Retry(op) => {
                let took_effect = self.nodes[state.node as usize].1[op].is_some();
                if identity == Identity::Seat && took_effect {
                    // `Authority::frame` derives this from the owner's own pack.
                    state.messages[op].settled = true;
                    return Ok(state);
                }
                state.messages[op].copies = 1;
                if matches!(identity, Identity::Seat | Identity::SeatBlind) {
                    let next = &mut state.next[ops[op].actor];
                    state.messages[op].seq = *next;
                    *next += 1;
                }
            }
        }
        Ok(state)
    }

    fn deliver(&mut self, state: &mut State, ops: &[usize]) -> Result<(), String> {
        state.node = self.frame(state.node, ops)?;
        for &op in ops {
            let m = &mut state.messages[op];
            // A late duplicate of a settled operation has nobody waiting for it.
            m.reply |= !m.settled;
            if self.authority.identity() != Identity::Operation {
                state.seen[self.authority.ops()[op].actor] = m.seq;
            }
        }
        Ok(())
    }

    fn trace(&self, parents: &[Edge], mut at: usize, last: Option<Action>) -> String {
        let mut path: Vec<_> = last.map(|a| self.describe(a)).into_iter().collect();
        while let Some((parent, action)) = parents[at] {
            path.push(self.describe(action));
            at = parent;
        }
        path.reverse();
        format!("[{}]", path.join(", "))
    }

    fn describe(&self, action: Action) -> String {
        let op = |i: usize| {
            let op = &self.authority.ops()[i];
            format!("{}.{}", ["A", "B"][op.actor], op.label)
        };
        match action {
            Action::Deliver(i) => format!("Deliver({})", op(i)),
            Action::Together(a, b) => format!("Together({}, {})", op(a), op(b)),
            Action::Duplicate(i) => format!("Duplicate({})", op(i)),
            Action::Reply(i) => format!("Reply({})", op(i)),
            Action::Retry(i) => format!("Retry({})", op(i)),
            Action::Crash => "Crash".into(),
            Action::Disconnect(a) => format!("Disconnect({})", ["A", "B"][a]),
            Action::Checkpoint => "Checkpoint".into(),
            Action::ServerRestart => "ServerRestart".into(),
            Action::Reconnect(a) => format!("Reconnect({})", ["A", "B"][a]),
        }
    }
}

/// Visit every reachable state. `Err` holds the first violation in breadth-first
/// order, which has the fewest actions. Actions are tried in a fixed order, so
/// ties resolve the same way on every run.
pub fn explore<A: Authority>(authority: &A, budget: Budget) -> Result<Report, String> {
    let ops = authority.ops();
    assert!(ops.len() <= MAX_OPS && ops.iter().all(|op| op.actor < ACTORS));
    if authority.identity() == Identity::SeatResend {
        let sent = |actor| ops.iter().filter(|op| op.actor == actor).count();
        assert!((0..ACTORS).all(|actor| sent(actor) <= 1));
    }
    assert!(budget.restarts == 0 || authority.identity() != Identity::Operation);
    // Nothing reads a checkpoint without a later restart that needs it.
    assert!(budget.checkpoints == 0 || budget.restarts > 0 && !budget.saves_on_exit);
    let mut search = Search {
        authority,
        nodes: Vec::new(),
        index: HashMap::new(),
        memo: HashMap::new(),
        saves_on_exit: budget.saves_on_exit,
        kept: 0,
        rolled_back: 0,
    };
    // Every request starts in flight. Delivery order covers send order.
    let mut start = State {
        node: search.intern(authority.start(), Outcomes::default())?,
        messages: Default::default(),
        seen: [0; ACTORS],
        next: [1; ACTORS],
        offline: [false; ACTORS],
        saved: (0, [0; ACTORS]),
        crashes: budget.crashes,
        duplicates: budget.duplicates,
        restarts: budget.restarts,
        checkpoints: budget.checkpoints,
    };
    for (op, m) in ops.iter().zip(&mut start.messages) {
        m.copies = 1;
        if authority.identity() != Identity::Operation {
            m.seq = start.next[op.actor];
            start.next[op.actor] += 1;
        }
    }
    // Per state: its parent edge, depth and successors.
    let mut states = vec![start];
    let mut parents: Vec<Edge> = vec![None];
    let mut depths = vec![0];
    let mut edges: Vec<Vec<usize>> = vec![Vec::new()];
    let mut seen = HashMap::from([(start, 0)]);
    let mut queue = VecDeque::from([0]);
    let (mut ended, mut endings) = (BTreeSet::new(), BTreeSet::new());
    let mut finished = BTreeSet::new();
    let mut transitions = 0;
    while let Some(at) = queue.pop_front() {
        if budget.cut == Some(depths[at]) {
            continue;
        }
        let actions = search.actions(&states[at]);
        // A dropped message may stay dropped, even while a disconnect is possible.
        if states[at].messages[..ops.len()]
            .iter()
            .all(Message::finished)
        {
            finished.insert(at);
            let (node, done) = &search.nodes[states[at].node as usize];
            if ended.insert(states[at].node) {
                match authority.ending(node, done) {
                    Ok(ending) => endings.insert(ending),
                    Err(reason) => {
                        let trace = search.trace(&parents, at, None);
                        return Err(format!("{trace}: {reason}"));
                    }
                };
            }
        } else if actions.is_empty() {
            let trace = search.trace(&parents, at, None);
            return Err(format!("{trace}: stuck without a reply"));
        }
        for action in actions {
            transitions += 1;
            let next = match search.step(states[at], action) {
                Ok(next) => next,
                Err(reason) => {
                    let trace = search.trace(&parents, at, Some(action));
                    return Err(format!("{trace}: {reason}"));
                }
            };
            let to = *seen.entry(next).or_insert(states.len());
            if to == states.len() {
                let depth = depths[at] + 1;
                if to >= budget.states || depth > budget.depth {
                    return Err(format!("budget exhausted: {to} states, depth {depth}"));
                }
                states.push(next);
                parents.push(Some((at, action)));
                depths.push(depth);
                edges.push(Vec::new());
                queue.push_back(to);
            }
            edges[at].push(to);
        }
    }
    Ok(Report {
        states: states.len(),
        transitions,
        nodes: search.nodes.len(),
        frames: search.memo.len(),
        depth: *depths.iter().max().unwrap(),
        interleavings: count_paths(&edges, &finished)?,
        endings,
        kept: search.kept,
        rolled_back: search.rolled_back,
    })
}

/// Total paths from state 0 to all finished states, in topological order. This is
/// one sum over every ending, not a count per ending. Every action spends a
/// message, a reply or a budget, so a cycle is a model bug.
fn count_paths(edges: &[Vec<usize>], finished: &BTreeSet<usize>) -> Result<u128, String> {
    let mut incoming = vec![0_usize; edges.len()];
    for &to in edges.iter().flatten() {
        incoming[to] += 1;
    }
    let mut paths = vec![0_u128; edges.len()];
    paths[0] = 1;
    let (mut ready, mut visited, mut total) = (vec![0], 0, 0_u128);
    while let Some(at) = ready.pop() {
        visited += 1;
        if finished.contains(&at) {
            total = total.checked_add(paths[at]).ok_or("path count overflow")?;
        }
        for &to in &edges[at] {
            paths[to] = paths[to]
                .checked_add(paths[at])
                .ok_or("path count overflow")?;
            incoming[to] -= 1;
            if incoming[to] == 0 {
                ready.push(to);
            }
        }
    }
    if visited != edges.len() {
        return Err("the model has a cycle".into());
    }
    Ok(total)
}
