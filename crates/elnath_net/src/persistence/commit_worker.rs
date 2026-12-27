//! Runs blocking `TransactionalStore` commits on their own OS thread, so the
//! 60 Hz tick only touches bounded queues. Every accepted request gets exactly
//! one outcome, in submission order, even if the worker dies.
use super::tx_store::{Delivery, StoreError, TransactionalStore};
use elnath_core::{Actor, Receipt};
use std::{
    collections::VecDeque,
    fmt, io,
    num::{NonZeroU32, NonZeroUsize},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle, Thread},
    time::{Duration, Instant},
};

/// Repairs waiting for the store, and separately outcomes waiting for the tick.
const DEFAULT_QUEUE: NonZeroUsize = NonZeroUsize::new(64).unwrap();
pub(super) const MAX_ATTEMPTS: NonZeroU32 = NonZeroU32::new(5).unwrap();
const MAX_BACKOFF: Duration = Duration::from_secs(1);
/// Multiplied by the number of failed attempts.
const DEFAULT_RETRY_PAUSE: Duration = Duration::from_millis(100);
/// One year. Caps the shutdown timeout so that its deadline cannot overflow.
const MAX_SHUTDOWN: Duration = Duration::from_secs(365 * 24 * 60 * 60);

#[derive(Clone, Copy, Debug)]
pub struct CommitWorkerConfig {
    /// Capacity of the request queue and of the completion queue. If the caller
    /// stops draining, the completion queue fills, then the request queue, and
    /// then `try_submit` returns `Full`. No outcome is dropped.
    pub queue: NonZeroUsize,
    /// Attempts for one request, including the first. Capped at five.
    pub max_attempts: NonZeroU32,
    /// Multiplied by the number of failed attempts, up to one second total.
    pub retry_pause: Duration,
}

impl Default for CommitWorkerConfig {
    fn default() -> Self {
        Self {
            queue: DEFAULT_QUEUE,
            max_attempts: MAX_ATTEMPTS,
            retry_pause: DEFAULT_RETRY_PAUSE,
        }
    }
}

/// One approved repair. Each attempt sends the identical delivery, so the store
/// recognizes a repeat by its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitRequest {
    pub delivery: Delivery,
}

impl CommitRequest {
    /// The store's idempotency key, `(actor_id, operation_id)`.
    pub fn key(&self) -> (Actor, u64) {
        (self.delivery.command.actor, self.delivery.command.id)
    }
}

#[derive(Debug)]
pub struct CommitOutcome {
    pub request: CommitRequest,
    /// Calls to `commit_attempt`, or 0 if the worker never reported back.
    pub attempts: u32,
    /// `OutcomeUnknown` if any attempt may have committed and none settled it.
    /// Submit the identical request again to learn the result.
    pub result: Result<Receipt, StoreError>,
}

/// The request was not accepted, so it has no outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitError {
    /// The queue is full. Drain the results and try again on a later tick.
    Full,
    /// The worker thread is gone. `drain_results` reports what it left open.
    Stopped,
}

impl fmt::Display for SubmitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full => "the commit queue is full",
            Self::Stopped => "the commit worker has stopped",
        })
    }
}

impl std::error::Error for SubmitError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerEnd {
    /// Every accepted request ran, the store is closed and the thread has ended.
    Finished,
    /// The thread was not seen to end in time and is now detached. A call that
    /// is already inside the store may still commit, but no other call starts.
    TimedOut,
    /// The store panicked.
    Panicked,
}

#[must_use = "the outcomes may include failed commits"]
#[derive(Debug)]
pub struct ShutdownReport {
    /// One for each request that `drain_results` had not returned.
    pub outcomes: Vec<CommitOutcome>,
    pub end: WorkerEnd,
}

/// Tells the worker to make no more calls to `commit`, at the latest on drop.
struct Cancel {
    cancelled: Arc<AtomicBool>,
    worker: Thread,
}

impl Cancel {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        // Ends a retry pause.
        self.worker.unpark();
    }
}

impl Drop for Cancel {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The tick thread's side. Only `spawn` and `shutdown` can block. Dropping this
/// without `shutdown` discards the requests that the worker has not started and
/// stops further retries.
pub struct CommitWorker {
    /// Fields drop in this order, so the worker is cancelled before its
    /// channels disconnect.
    cancel: Cancel,
    requests: SyncSender<CommitRequest>,
    /// `Receiver` is not `Sync`, which a Bevy resource has to be. Only
    /// `get_mut` is used, so this never locks.
    completions: Mutex<Receiver<CommitOutcome>>,
    /// Accepted requests without an outcome, oldest first.
    pending: VecDeque<CommitRequest>,
    /// Count of requests confirmed durable by the store (`Ok(Receipt)`).
    confirmed: u64,
    /// Count of requests that ended in a store error or `OutcomeUnknown`.
    failed: u64,
    thread: JoinHandle<()>,
}

impl CommitWorker {
    /// Open the store first, because opening it also blocks.
    pub fn spawn(
        store: impl TransactionalStore + Send + 'static,
        config: CommitWorkerConfig,
    ) -> io::Result<Self> {
        let (requests, accepted) = sync_channel(config.queue.get());
        let (finished, completions) = sync_channel(config.queue.get());
        let cancelled = Arc::new(AtomicBool::new(false));
        let seen = cancelled.clone();
        let thread = thread::Builder::new()
            .name("elnath-commit".into())
            .spawn(move || run(finished, accepted, store, config, &seen))?;
        Ok(Self {
            cancel: Cancel {
                cancelled,
                worker: thread.thread().clone(),
            },
            requests,
            completions: Mutex::new(completions),
            pending: VecDeque::new(),
            confirmed: 0,
            failed: 0,
            thread,
        })
    }

    /// Never waits for the store.
    pub fn try_submit(&mut self, request: CommitRequest) -> Result<(), SubmitError> {
        self.requests
            .try_send(request)
            .map_err(|error| match error {
                TrySendError::Full(_) => SubmitError::Full,
                TrySendError::Disconnected(_) => SubmitError::Stopped,
            })?;
        self.pending.push_back(request);
        Ok(())
    }

    /// Accepted requests whose outcome has not been returned yet.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// True once every accepted request has settled and been drained (`0` pending).
    pub fn is_flushed(&self) -> bool {
        self.pending.is_empty()
    }

    /// Non-blocking check for whether the background worker thread has already exited.
    pub fn is_stopped(&self) -> bool {
        self.thread.is_finished()
    }

    /// Number of accepted requests confirmed durable (`Ok(Receipt)`) so far.
    pub fn confirmed(&self) -> u64 {
        self.confirmed
    }

    /// Number of accepted requests that returned a store error or `OutcomeUnknown` so far.
    pub fn failed(&self) -> u64 {
        self.failed
    }

    /// True if any drained commit outcome ended in a store error or worker fault.
    pub fn has_failures(&self) -> bool {
        self.failed > 0
    }

    /// Non-blocking flush poll for graceful shard drain: drains all ready
    /// outcomes in submission order and returns `(outcomes, remaining_pending)`.
    pub fn poll_flush(&mut self) -> (Vec<CommitOutcome>, usize) {
        let outcomes = self.drain_results();
        let remaining = self.pending.len();
        (outcomes, remaining)
    }

    /// The outcomes that are ready, in submission order. Never waits for the
    /// store. If the worker has died, this also reports each request it left
    /// open as `OutcomeUnknown`.
    pub fn drain_results(&mut self) -> Vec<CommitOutcome> {
        let completions = receiver(&mut self.completions);
        let mut outcomes = Vec::new();
        loop {
            match completions.try_recv() {
                Ok(outcome) => {
                    self.pending.pop_front();
                    if outcome.result.is_ok() {
                        self.confirmed = self.confirmed.saturating_add(1);
                    } else {
                        self.failed = self.failed.saturating_add(1);
                    }
                    outcomes.push(outcome);
                }
                Err(TryRecvError::Empty) => return outcomes,
                Err(TryRecvError::Disconnected) => {
                    let lost = self.pending.len() as u64;
                    self.failed = self.failed.saturating_add(lost);
                    outcomes.extend(self.pending.drain(..).map(unknown));
                    return outcomes;
                }
            }
        }
    }

    /// Commit everything accepted so far, close the store and return the
    /// remaining outcomes. Waits at most about `timeout`. Requests still open
    /// by then are reported as `OutcomeUnknown`, because the worker may be
    /// inside COMMIT, and the worker makes no more calls to `commit`. This
    /// blocks, so call it after the last tick.
    pub fn shutdown(self, timeout: Duration) -> ShutdownReport {
        let Self {
            cancel,
            requests,
            mut completions,
            mut pending,
            thread,
            ..
        } = self;
        let deadline = Instant::now() + timeout.min(MAX_SHUTDOWN);
        // Ends the worker's loop once the queue is empty.
        drop(requests);
        let completions = receiver(&mut completions);
        let mut outcomes = Vec::new();
        let end = loop {
            match completions.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(outcome) => {
                    pending.pop_front();
                    outcomes.push(outcome);
                }
                Err(RecvTimeoutError::Timeout) => {
                    cancel.cancel();
                    break WorkerEnd::TimedOut;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    break join_by(thread, deadline);
                }
            }
        };
        outcomes.extend(pending.into_iter().map(unknown));
        ShutdownReport { outcomes, end }
    }
}

/// The store is already closed here, but thread-local destructors still run and
/// can block. `is_finished` does not cover them, so a helper thread joins.
fn join_by(thread: JoinHandle<()>, deadline: Instant) -> WorkerEnd {
    let (ended, end) = sync_channel(1);
    let helper = thread::Builder::new()
        .name("elnath-commit-join".into())
        .spawn(move || {
            let _ = ended.send(match thread.join() {
                Ok(()) => WorkerEnd::Finished,
                Err(_) => WorkerEnd::Panicked,
            });
        });
    match helper {
        // Measured only now, because starting the helper also takes time.
        Ok(_) => end
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(WorkerEnd::TimedOut),
        // Without a helper the end cannot be confirmed by the deadline.
        Err(_) => WorkerEnd::TimedOut,
    }
}

fn receiver(completions: &mut Mutex<Receiver<CommitOutcome>>) -> &mut Receiver<CommitOutcome> {
    completions
        .get_mut()
        .unwrap_or_else(PoisonError::into_inner)
}

fn unknown(request: CommitRequest) -> CommitOutcome {
    CommitOutcome {
        request,
        attempts: 0,
        result: Err(StoreError::OutcomeUnknown),
    }
}

/// Parameters drop in reverse order, also during a panic. `completions` comes
/// first so that it disconnects only after the store has closed, which lets
/// `shutdown` bound that wait too.
fn run(
    completions: SyncSender<CommitOutcome>,
    requests: Receiver<CommitRequest>,
    store: impl TransactionalStore,
    config: CommitWorkerConfig,
    cancelled: &AtomicBool,
) {
    for request in &requests {
        // The owner has given up on every request that is still open.
        if cancelled.load(Ordering::Acquire) {
            return;
        }
        let outcome = commit(&store, request, config, |length| pause(length, cancelled));
        if completions.send(outcome).is_err() {
            return;
        }
    }
}

/// Wait before a retry. Returns false, without waiting any longer, once the
/// worker is cancelled.
fn pause(length: Duration, cancelled: &AtomicBool) -> bool {
    let started = Instant::now();
    loop {
        if cancelled.load(Ordering::Acquire) {
            return false;
        }
        let left = length.saturating_sub(started.elapsed());
        if left.is_zero() {
            return true;
        }
        // Can return early, so check both conditions again.
        thread::park_timeout(left);
    }
}

fn commit(
    store: &impl TransactionalStore,
    request: CommitRequest,
    config: CommitWorkerConfig,
    mut wait: impl FnMut(Duration) -> bool,
) -> CommitOutcome {
    let limit = config.max_attempts.min(MAX_ATTEMPTS).get();
    let mut remaining = MAX_BACKOFF;
    let mut attempts = 0;
    let mut maybe_committed = false;
    let result = loop {
        attempts += 1;
        let failure = match store.commit_attempt(request.delivery) {
            Ok(receipt) => break Ok(receipt),
            Err(failure) => failure,
        };
        let error = failure.error;
        maybe_committed |= matches!(error, StoreError::OutcomeUnknown);
        let transient = matches!(error, StoreError::OutcomeUnknown | StoreError::Unavailable);
        if (failure.retry || transient) && attempts < limit {
            let delay = config.retry_pause.saturating_mul(attempts).min(remaining);
            remaining -= delay;
            if wait(delay) {
                continue;
            }
        }
        // `Unavailable` and most other errors only describe the last attempt.
        // Reporting them would wrongly say that nothing was committed.
        break Err(if maybe_committed && !settles(&error) {
            StoreError::OutcomeUnknown
        } else if failure.retry {
            // The zone resubmits unavailable repairs but retires rejections.
            // A conflict on the last attempt still needs a fresh lookup.
            StoreError::Unavailable
        } else {
            error
        });
    };
    CommitOutcome {
        request,
        attempts,
        result,
    }
}

/// Whether the store looked up the operation before returning this error, so
/// that it also decides what became of the earlier attempts.
fn settles(error: &StoreError) -> bool {
    matches!(
        error,
        StoreError::PayloadConflict
            | StoreError::CrateAlreadyConsumed
            | StoreError::InvalidDelivery
            | StoreError::CommittedButNotSynced(_)
    )
}

#[cfg(test)]
mod tests {
    use super::super::tx_store::Snapshot;
    use super::*;
    use elnath_core::{Command, Intent};
    use std::sync::{
        atomic::AtomicU32,
        mpsc::{self, Sender},
    };

    /// Only a failing test waits this long.
    const LIMIT: Duration = Duration::from_secs(10);
    const POLL: Duration = Duration::from_millis(1);

    /// A store whose commits are whatever the test says.
    struct Mock<F>(F);

    impl<F: Fn(Delivery) -> Result<Receipt, StoreError>> TransactionalStore for Mock<F> {
        fn commit(&self, delivery: Delivery) -> Result<Receipt, StoreError> {
            (self.0)(delivery)
        }
        fn reverse(&self, _: u64) -> Result<u64, StoreError> {
            unreachable!("the worker only commits")
        }
        fn snapshot(&self) -> Result<Snapshot, StoreError> {
            unreachable!("the worker only commits")
        }
    }

    fn config(queue: usize, max_attempts: u32) -> CommitWorkerConfig {
        CommitWorkerConfig {
            queue: NonZeroUsize::new(queue).unwrap(),
            max_attempts: NonZeroU32::new(max_attempts).unwrap(),
            retry_pause: Duration::ZERO,
        }
    }

    fn request(id: u64) -> CommitRequest {
        CommitRequest {
            delivery: Delivery {
                command: Command {
                    actor: Actor::A,
                    id,
                    action: Intent::Deliver,
                },
                crate_id: id,
                receipt: Receipt {
                    carrier: Actor::A,
                    maker: None,
                    tick: 100 + id,
                },
            },
        }
    }

    fn drain(worker: &mut CommitWorker, count: usize) -> Vec<CommitOutcome> {
        let started = Instant::now();
        let mut outcomes = Vec::new();
        while outcomes.len() < count {
            assert!(started.elapsed() < LIMIT, "{outcomes:?}");
            outcomes.extend(worker.drain_results());
            thread::sleep(POLL);
        }
        outcomes
    }

    fn ids(outcomes: &[CommitOutcome]) -> Vec<u64> {
        outcomes.iter().map(|o| o.request.key().1).collect()
    }

    fn all_unknown(outcomes: &[CommitOutcome]) -> bool {
        outcomes
            .iter()
            .all(|o| o.attempts == 0 && matches!(o.result, Err(StoreError::OutcomeUnknown)))
    }

    /// A store that announces each commit, then blocks until it is released.
    fn gated(
        then: impl Fn(Delivery) -> Result<Receipt, StoreError> + Send + 'static,
    ) -> (
        impl TransactionalStore + Send + 'static,
        Receiver<u64>,
        Sender<()>,
    ) {
        let (entered, commits) = mpsc::channel();
        let (release, gate) = mpsc::channel::<()>();
        let store = Mock(move |delivery: Delivery| {
            entered.send(delivery.command.id).unwrap();
            gate.recv_timeout(LIMIT).expect("the gate was not released");
            then(delivery)
        });
        (store, commits, release)
    }

    #[test]
    fn a_full_queue_refuses_at_once_while_the_store_is_blocked() {
        let (store, commits, release) = gated(|delivery| Ok(delivery.receipt));
        let mut worker = CommitWorker::spawn(store, config(2, 1)).unwrap();
        worker.try_submit(request(1)).unwrap();
        assert_eq!(commits.recv_timeout(LIMIT).unwrap(), 1);
        // The store returns only after the release below, so a call that waited
        // for it would trip the gate's limit.
        for id in [2, 3] {
            worker.try_submit(request(id)).unwrap();
        }
        for _ in 0..100 {
            assert_eq!(worker.try_submit(request(4)), Err(SubmitError::Full));
            assert!(worker.drain_results().is_empty());
        }
        assert_eq!(worker.pending(), 3);
        for _ in 0..4 {
            release.send(()).unwrap();
        }
        let outcomes = drain(&mut worker, 3);
        assert_eq!(ids(&outcomes), [1, 2, 3]);
        for outcome in outcomes {
            assert_eq!(outcome.attempts, 1);
            assert_eq!(outcome.result.unwrap(), outcome.request.delivery.receipt);
        }
        // The refused request left nothing behind and is accepted now.
        assert_eq!(worker.pending(), 0);
        worker.try_submit(request(4)).unwrap();
        let report = worker.shutdown(LIMIT);
        assert_eq!(ids(&report.outcomes), [4]);
        assert_eq!(report.end, WorkerEnd::Finished);
        assert_eq!(commits.iter().collect::<Vec<_>>(), [2, 3, 4]);
    }

    #[test]
    fn undrained_outcomes_cause_backpressure_and_are_never_dropped() {
        let (entered, commits) = mpsc::channel();
        let store = Mock(move |delivery: Delivery| {
            entered.send(()).unwrap();
            Ok(delivery.receipt)
        });
        let mut worker = CommitWorker::spawn(store, config(1, 1)).unwrap();
        // The first outcome fills the queue and the second blocks the worker.
        for id in [1, 2] {
            worker.try_submit(request(id)).unwrap();
            commits.recv_timeout(LIMIT).unwrap();
        }
        worker.try_submit(request(3)).unwrap();
        assert_eq!(worker.try_submit(request(4)), Err(SubmitError::Full));
        assert_eq!(ids(&drain(&mut worker, 3)), [1, 2, 3]);
        assert_eq!(worker.shutdown(LIMIT).end, WorkerEnd::Finished);
    }

    /// Run one request against a store that returns `script`, then succeeds.
    fn attempt(script: Vec<StoreError>, max_attempts: u32) -> (u32, CommitOutcome) {
        let calls = Arc::new(AtomicU32::new(0));
        let counted = calls.clone();
        let script = Mutex::new(VecDeque::from(script));
        let store = Mock(move |delivery: Delivery| {
            assert_eq!(delivery, request(7).delivery);
            counted.fetch_add(1, Ordering::Relaxed);
            match script.lock().unwrap().pop_front() {
                Some(error) => Err(error),
                None => Ok(delivery.receipt),
            }
        });
        let mut worker = CommitWorker::spawn(store, config(1, max_attempts)).unwrap();
        worker.try_submit(request(7)).unwrap();
        let mut report = worker.shutdown(LIMIT);
        assert_eq!(report.end, WorkerEnd::Finished);
        assert_eq!(report.outcomes.len(), 1);
        let outcome = report.outcomes.remove(0);
        assert_eq!(calls.load(Ordering::Relaxed), outcome.attempts);
        (outcome.attempts, outcome)
    }

    #[test]
    fn a_request_has_one_attempt_and_backoff_budget_even_for_store_conflicts() {
        use super::super::tx_store::AttemptError;
        use std::cell::Cell;

        struct Conflicts(Cell<u32>);
        impl TransactionalStore for Conflicts {
            fn commit(&self, _: Delivery) -> Result<Receipt, StoreError> {
                panic!("a queued commit must not start the standalone retry loop")
            }
            fn commit_attempt(&self, delivery: Delivery) -> Result<Receipt, AttemptError> {
                assert_eq!(delivery, request(7).delivery);
                self.0.set(self.0.get() + 1);
                Err(AttemptError {
                    retry: true,
                    error: StoreError::Rejected("23505".into()),
                })
            }
            fn reverse(&self, _: u64) -> Result<u64, StoreError> {
                unreachable!()
            }
            fn snapshot(&self) -> Result<Snapshot, StoreError> {
                unreachable!()
            }
        }

        for config in [
            CommitWorkerConfig::default(),
            CommitWorkerConfig {
                max_attempts: NonZeroU32::MAX,
                retry_pause: Duration::MAX,
                ..CommitWorkerConfig::default()
            },
        ] {
            let store = Conflicts(Cell::new(0));
            let mut pauses = Vec::new();
            let outcome = commit(&store, request(7), config, |delay| {
                pauses.push(delay);
                true
            });
            assert_eq!((store.0.get(), outcome.attempts), (5, 5));
            assert!(matches!(outcome.result, Err(StoreError::Unavailable)));
            assert_eq!(pauses.len(), 4);
            assert_eq!(pauses.iter().sum::<Duration>(), Duration::from_secs(1));
            if config.retry_pause == DEFAULT_RETRY_PAUSE {
                assert_eq!(pauses, [100, 200, 300, 400].map(Duration::from_millis));
            }
        }
    }

    #[test]
    fn only_transient_errors_are_retried_and_attempts_are_bounded() {
        use StoreError::{CrateAlreadyConsumed, OutcomeUnknown, Rejected, StoreFull, Unavailable};
        let (attempts, outcome) = attempt(vec![Unavailable, OutcomeUnknown], 3);
        assert_eq!(attempts, 3);
        assert_eq!(outcome.result.unwrap(), request(7).delivery.receipt);
        let (attempts, outcome) = attempt(vec![Unavailable, Unavailable, Unavailable], 2);
        assert_eq!(attempts, 2);
        assert!(matches!(outcome.result, Err(Unavailable)));
        for permanent in [StoreFull, CrateAlreadyConsumed, Rejected("23514".into())] {
            let expected = format!("{permanent:?}");
            let (attempts, outcome) = attempt(vec![permanent], 5);
            assert_eq!(attempts, 1);
            assert_eq!(format!("{:?}", outcome.result.unwrap_err()), expected);
        }
    }

    #[test]
    fn an_unknown_attempt_stays_unknown_until_the_store_settles_it() {
        use StoreError::{
            CrateAlreadyConsumed, Malformed, OutcomeUnknown, PayloadConflict, Rejected, Unavailable,
        };
        for last in [
            OutcomeUnknown,
            Unavailable,
            Malformed,
            Rejected("28P01".into()),
        ] {
            let (attempts, outcome) = attempt(vec![OutcomeUnknown, last], 2);
            assert_eq!(attempts, 2);
            assert!(matches!(outcome.result, Err(OutcomeUnknown)), "{outcome:?}");
        }
        for last in [PayloadConflict, CrateAlreadyConsumed] {
            let expected = format!("{last:?}");
            let (_, outcome) = attempt(vec![OutcomeUnknown, last], 5);
            assert_eq!(format!("{:?}", outcome.result.unwrap_err()), expected);
        }
    }

    #[test]
    fn a_panicking_store_is_reported_without_panicking_the_caller() {
        for drain_first in [true, false] {
            let (store, commits, release) = gated(|delivery| match delivery.command.id {
                1 => Ok(delivery.receipt),
                _ => panic!("expected by this test"),
            });
            let mut worker = CommitWorker::spawn(store, config(4, 5)).unwrap();
            for id in [1, 2, 3] {
                worker.try_submit(request(id)).unwrap();
            }
            for _ in 0..2 {
                release.send(()).unwrap();
            }
            // Ends when the panic has dropped the store.
            assert_eq!(commits.iter().collect::<Vec<_>>(), [1, 2]);
            let outcomes = if drain_first {
                let outcomes = drain(&mut worker, 3);
                assert_eq!(worker.try_submit(request(4)), Err(SubmitError::Stopped));
                assert_eq!(worker.pending(), 0);
                assert!(worker.drain_results().is_empty());
                let report = worker.shutdown(LIMIT);
                assert_eq!(report.end, WorkerEnd::Panicked);
                assert!(report.outcomes.is_empty());
                outcomes
            } else {
                let report = worker.shutdown(LIMIT);
                assert_eq!(report.end, WorkerEnd::Panicked);
                report.outcomes
            };
            assert_eq!(ids(&outcomes), [1, 2, 3]);
            assert!(outcomes[0].result.is_ok());
            assert!(all_unknown(&outcomes[1..]));
        }
    }

    #[test]
    fn shutdown_gives_up_at_its_timeout_and_the_worker_starts_nothing_more() {
        let (store, commits, release) = gated(|delivery| Ok(delivery.receipt));
        let mut worker = CommitWorker::spawn(store, config(4, 1)).unwrap();
        for id in [1, 2, 3] {
            worker.try_submit(request(id)).unwrap();
        }
        assert_eq!(commits.recv_timeout(LIMIT).unwrap(), 1);
        let started = Instant::now();
        let report = worker.shutdown(Duration::from_millis(50));
        assert!(started.elapsed() < LIMIT / 2);
        assert_eq!(report.end, WorkerEnd::TimedOut);
        assert_eq!(ids(&report.outcomes), [1, 2, 3]);
        assert!(all_unknown(&report.outcomes));
        for _ in 0..3 {
            let _ = release.send(());
        }
        // Ends when the worker drops the store.
        assert_eq!(commits.iter().count(), 0);
    }

    #[test]
    fn a_cancelled_worker_commits_nothing_from_its_queue() {
        let (requests, accepted) = sync_channel(2);
        let (finished, completions) = sync_channel(2);
        for id in [1, 2] {
            requests.send(request(id)).unwrap();
        }
        drop(requests);
        let store = Mock(|_| panic!("a cancelled worker called the store"));
        // Both channels still work, so only the flag can stop it.
        run(
            finished,
            accepted,
            store,
            config(2, 5),
            &AtomicBool::new(true),
        );
        assert_eq!(completions.iter().count(), 0);
    }

    #[test]
    fn cancelling_ends_a_retry_pause_without_another_commit() {
        for dropped in [true, false] {
            let (store, commits, release) = gated(|_| Err(StoreError::Unavailable));
            let slow = CommitWorkerConfig {
                retry_pause: LIMIT,
                ..config(4, 5)
            };
            let mut worker = CommitWorker::spawn(store, slow).unwrap();
            for id in [1, 2] {
                worker.try_submit(request(id)).unwrap();
            }
            assert_eq!(commits.recv_timeout(LIMIT).unwrap(), 1);
            release.send(()).unwrap();
            // Lets the worker reach the pause. If it has not, this still passes.
            thread::sleep(Duration::from_millis(50));
            if dropped {
                drop(worker);
            } else {
                let report = worker.shutdown(Duration::from_millis(10));
                assert_eq!(report.end, WorkerEnd::TimedOut);
                assert_eq!(ids(&report.outcomes), [1, 2]);
                assert!(all_unknown(&report.outcomes));
            }
            // The store is dropped long before the pause would have ended.
            assert_eq!(
                commits.recv_timeout(LIMIT / 2),
                Err(RecvTimeoutError::Disconnected)
            );
        }
    }

    #[test]
    fn shutdown_does_not_wait_for_a_blocked_thread_local_destructor() {
        struct Blocks {
            entered: Arc<AtomicBool>,
            release: Arc<AtomicBool>,
        }
        impl Drop for Blocks {
            fn drop(&mut self) {
                self.entered.store(true, Ordering::Release);
                wait_for(&self.release);
            }
        }
        // Polls, because channels may need thread-locals that are gone by then.
        fn wait_for(flag: &AtomicBool) -> bool {
            let started = Instant::now();
            while !flag.load(Ordering::Acquire) && started.elapsed() < LIMIT {
                thread::sleep(POLL);
            }
            flag.load(Ordering::Acquire)
        }
        thread_local! {
            static BLOCKS: std::cell::RefCell<Option<Blocks>> =
                const { std::cell::RefCell::new(None) };
        }
        let entered = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (on_entry, until) = (entered.clone(), release.clone());
        let store = Mock(move |delivery: Delivery| {
            BLOCKS.set(Some(Blocks {
                entered: on_entry.clone(),
                release: until.clone(),
            }));
            Ok(delivery.receipt)
        });
        let mut worker = CommitWorker::spawn(store, config(1, 1)).unwrap();
        worker.try_submit(request(1)).unwrap();
        assert!(drain(&mut worker, 1)[0].result.is_ok());
        let started = Instant::now();
        let report = worker.shutdown(Duration::from_millis(200));
        let waited = started.elapsed();
        let blocked = wait_for(&entered);
        release.store(true, Ordering::Release);
        assert!(blocked);
        assert!(waited < LIMIT / 2, "{waited:?}");
        assert_eq!(report.end, WorkerEnd::TimedOut);
        assert!(report.outcomes.is_empty());
    }

    #[test]
    fn the_longest_timeout_does_not_overflow_the_deadline() {
        let store = Mock(|delivery: Delivery| Ok(delivery.receipt));
        let worker = CommitWorker::spawn(store, config(1, 1)).unwrap();
        assert_eq!(worker.shutdown(Duration::MAX).end, WorkerEnd::Finished);
    }

    #[test]
    fn the_handle_can_be_a_bevy_resource() {
        fn resource<T: Send + Sync + 'static>() {}
        resource::<CommitWorker>();
    }

    #[test]
    fn poll_flush_and_is_flushed_track_commit_drain_barrier_without_losing_items() {
        let (store, commits, release) = gated(|delivery| Ok(delivery.receipt));
        let mut worker = CommitWorker::spawn(store, config(4, 1)).unwrap();
        assert!(worker.is_flushed());
        assert!(!worker.is_stopped());

        for id in [10, 11, 12] {
            worker.try_submit(request(id)).unwrap();
        }
        assert_eq!(commits.recv_timeout(LIMIT).unwrap(), 10);
        assert!(!worker.is_flushed());
        let (early, remaining) = worker.poll_flush();
        assert!(early.is_empty());
        assert_eq!(remaining, 3);

        for _ in 0..3 {
            release.send(()).unwrap();
        }
        let started = Instant::now();
        let mut flushed_outcomes = Vec::new();
        while !worker.is_flushed() {
            assert!(started.elapsed() < LIMIT);
            let (ready, _) = worker.poll_flush();
            flushed_outcomes.extend(ready);
            thread::sleep(POLL);
        }
        assert!(worker.is_flushed());
        assert_eq!(worker.confirmed(), 3);
        assert_eq!(worker.failed(), 0);
        assert!(!worker.has_failures());
        assert_eq!(ids(&flushed_outcomes), [10, 11, 12]);
        assert!(flushed_outcomes.iter().all(|o| o.result.is_ok()));
        assert_eq!(worker.shutdown(LIMIT).end, WorkerEnd::Finished);
    }

    #[test]
    fn has_failures_tracks_permanent_refusals_and_worker_panics() {
        let store = Mock(|delivery: Delivery| match delivery.command.id {
            1 => Ok(delivery.receipt),
            _ => Err(StoreError::Rejected("constraint".into())),
        });
        let mut worker = CommitWorker::spawn(store, config(4, 1)).unwrap();
        worker.try_submit(request(1)).unwrap();
        worker.try_submit(request(2)).unwrap();
        let outcomes = drain(&mut worker, 2);
        assert!(outcomes[0].result.is_ok());
        assert!(matches!(outcomes[1].result, Err(StoreError::Rejected(_))));
        assert!(worker.is_flushed());
        assert_eq!(worker.confirmed(), 1);
        assert_eq!(worker.failed(), 1);
        assert!(worker.has_failures());
        assert_eq!(worker.shutdown(LIMIT).end, WorkerEnd::Finished);
    }
}
