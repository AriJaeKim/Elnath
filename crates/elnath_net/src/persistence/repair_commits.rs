//! Hands the zone's repair to a `CommitWorker` and keeps it until the store has
//! answered. The tick only calls `note` and `poll`, which never wait.
//!
//! The atlas checkpoint comes first and stays the authority for the zone. A
//! repair that never reached the store is submitted again from the restored
//! atlas, and the store recognizes a repeat by its operation ID.
use super::{
    commit_worker::{CommitOutcome, CommitRequest, CommitWorker, SubmitError, WorkerEnd},
    tx_store::{Delivery, StoreError},
};
use elnath_core::TICKS_PER_SECOND;
use elnath_sim::Atlas;
use std::{collections::VecDeque, fmt, time::Duration};

/// The flooded road's only crate. One schema holds one world, and each world
/// has one road.
const ROAD_CRATE: u64 = 1;
/// Pause after the worker has used up its own attempts.
const RETRY_TICKS: u32 = 5 * TICKS_PER_SECOND;

/// Counts and fixed words only, so it is safe to print.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitStats {
    /// Repairs the store confirmed, including ones it already had.
    pub recorded: u64,
    /// Repairs the store refused for good. They are not submitted again until
    /// the next start.
    pub refused: u64,
    /// Repairs without a final answer yet.
    pub waiting: usize,
    /// Rounds of attempts that ended without a final answer.
    pub retries: u64,
    /// Why the last round failed. Cleared by a confirmation.
    pub error: Option<&'static str>,
    /// Set by shutdown, or once the worker thread is found dead.
    pub end: Option<WorkerEnd>,
}

impl fmt::Display for CommitStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Repair commits: recorded={} refused={} waiting={} retries={}",
            self.recorded, self.refused, self.waiting, self.retries
        )?;
        if let Some(error) = self.error {
            write!(f, " error={error}")?;
        }
        if let Some(end) = self.end {
            write!(f, " worker={end:?}")?;
        }
        Ok(())
    }
}

/// The delivery that opened the road, or None while it is closed.
fn delivery(atlas: &Atlas) -> Option<Delivery> {
    let (command, receipt) = atlas.repair()?;
    Some(Delivery {
        command,
        crate_id: ROAD_CRATE,
        receipt,
    })
}

pub(crate) struct RepairCommits {
    /// None after shutdown or once the worker thread has died.
    worker: Option<CommitWorker>,
    noted: Option<Delivery>,
    /// Not accepted by the worker yet, oldest first.
    queue: VecDeque<CommitRequest>,
    /// Calls to `poll` left before the queue is submitted again.
    pause: u32,
    stats: CommitStats,
}

impl RepairCommits {
    pub fn new(worker: CommitWorker) -> Self {
        Self {
            worker: Some(worker),
            noted: None,
            queue: VecDeque::new(),
            pause: 0,
            stats: CommitStats::default(),
        }
    }

    pub fn stats(&self) -> CommitStats {
        let accepted = self.worker.as_ref().map_or(0, CommitWorker::pending);
        CommitStats {
            waiting: self.queue.len() + accepted,
            ..self.stats
        }
    }

    /// Queue the atlas's repair once. Call it only when that atlas is durable,
    /// so that the store never holds a repair the zone could lose.
    pub fn note(&mut self, atlas: &Atlas) {
        self.queue_once(delivery(atlas));
    }

    fn queue_once(&mut self, delivery: Option<Delivery>) {
        if let Some(delivery) = delivery
            && self.noted != Some(delivery)
        {
            self.noted = Some(delivery);
            self.queue.push_back(CommitRequest { delivery });
        }
    }

    /// Collect finished commits and submit waiting ones, once per tick.
    pub fn poll(&mut self) {
        let Some(worker) = &mut self.worker else {
            return;
        };
        for outcome in worker.drain_results() {
            self.settle(outcome);
        }
        if self.pause > 0 {
            self.pause -= 1;
        } else {
            self.submit();
        }
    }

    fn submit(&mut self) {
        let Some(worker) = &mut self.worker else {
            return;
        };
        while let Some(&request) = self.queue.front() {
            match worker.try_submit(request) {
                Ok(()) => {
                    self.queue.pop_front();
                }
                Err(SubmitError::Full) => return,
                // Only a panic in the store ends the thread early. Its store is
                // gone, so the repairs wait for the next start.
                Err(SubmitError::Stopped) => {
                    let left = worker.drain_results();
                    self.worker = None;
                    self.stats.end = Some(WorkerEnd::Panicked);
                    for outcome in left {
                        self.settle(outcome);
                    }
                    return;
                }
            }
        }
    }

    fn settle(&mut self, outcome: CommitOutcome) {
        let (error, permanent) = match outcome.result {
            Ok(_) => {
                self.stats.recorded += 1;
                self.stats.error = None;
                return;
            }
            // Repeating the identical delivery is always safe, and each of
            // these can end in a confirmation.
            Err(StoreError::Unavailable) => ("unavailable", false),
            Err(StoreError::OutcomeUnknown) => ("outcome-unknown", false),
            Err(StoreError::CommittedButNotSynced(_)) => ("not-synced", false),
            // An I/O error can contain a path.
            Err(StoreError::Io(_)) => ("io", false),
            Err(StoreError::Rejected(_)) => ("rejected", true),
            Err(StoreError::Malformed) => ("malformed-store", true),
            Err(StoreError::StoreFull) => ("store-full", true),
            Err(StoreError::InvalidDelivery) => ("invalid-delivery", true),
            Err(StoreError::PayloadConflict) => ("payload-conflict", true),
            Err(StoreError::CrateAlreadyConsumed) => ("crate-already-consumed", true),
            Err(StoreError::InvalidReversal) => ("invalid-reversal", true),
        };
        self.stats.error = Some(error);
        if permanent {
            self.stats.refused += 1;
        } else {
            self.stats.retries += 1;
            self.queue.push_back(outcome.request);
            self.pause = RETRY_TICKS;
        }
    }

    /// Submit what is waiting and stop the worker. Blocks for about `timeout`
    /// at most, so call it after the last tick. Does nothing the second time.
    pub fn shutdown(&mut self, timeout: Duration) {
        self.submit();
        let Some(worker) = self.worker.take() else {
            return;
        };
        let report = worker.shutdown(timeout);
        self.stats.end = Some(report.end);
        for outcome in report.outcomes {
            self.settle(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        commit_worker::CommitWorkerConfig,
        tx_store::{AttemptError, Snapshot, TransactionalStore},
    };
    use super::*;
    use elnath_core::{Actor, Command, Intent, Receipt};
    use std::{
        num::{NonZeroU32, NonZeroUsize},
        sync::mpsc::{Receiver, Sender, channel},
        thread,
        time::Instant,
    };

    /// Only a failing test waits this long.
    const LIMIT: Duration = Duration::from_secs(10);

    type Reply = Result<Receipt, AttemptError>;

    /// Reports each commit, then answers with whatever the test sends. Closing
    /// the answers makes it panic.
    struct Scripted {
        calls: Sender<Delivery>,
        replies: std::sync::Mutex<Receiver<Reply>>,
    }

    impl TransactionalStore for Scripted {
        fn commit(&self, _: Delivery) -> Result<Receipt, StoreError> {
            unreachable!("the worker only calls commit_attempt")
        }
        fn commit_attempt(&self, delivery: Delivery) -> Reply {
            self.calls.send(delivery).unwrap();
            self.replies.lock().unwrap().recv().expect("no reply left")
        }
        fn reverse(&self, _: u64) -> Result<u64, StoreError> {
            unreachable!("the zone only commits")
        }
        fn snapshot(&self) -> Result<Snapshot, StoreError> {
            unreachable!("the zone only commits")
        }
    }

    fn scripted(max_attempts: u32) -> (RepairCommits, Receiver<Delivery>, Sender<Reply>) {
        let (calls, called) = channel();
        let (reply, replies) = channel();
        let store = Scripted {
            calls,
            replies: replies.into(),
        };
        let config = CommitWorkerConfig {
            queue: NonZeroUsize::MIN,
            max_attempts: NonZeroU32::new(max_attempts).unwrap(),
            retry_pause: Duration::ZERO,
        };
        let worker = CommitWorker::spawn(store, config).unwrap();
        (RepairCommits::new(worker), called, reply)
    }

    fn delivery(id: u64) -> Delivery {
        Delivery {
            command: Command {
                actor: Actor::B,
                id,
                action: Intent::Deliver,
            },
            crate_id: id,
            receipt: Receipt {
                carrier: Actor::B,
                maker: Some(Actor::A),
                tick: id,
            },
        }
    }

    fn poll_until(commits: &mut RepairCommits, done: impl Fn(CommitStats) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !done(commits.stats()) {
            assert!(Instant::now() < deadline, "{:?}", commits.stats());
            commits.poll();
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_full_worker_keeps_repairs_waiting_in_order() {
        let (mut commits, called, reply) = scripted(1);
        // One in the store, one in the worker's queue and two still here.
        for id in 1..=4 {
            commits.queue_once(Some(delivery(id)));
            // A repeat of the same repair is not another one.
            commits.queue_once(Some(delivery(id)));
            commits.poll();
            if id == 1 {
                assert_eq!(called.recv_timeout(LIMIT), Ok(delivery(1)));
            }
        }
        assert_eq!(commits.queue.len(), 2);
        assert_eq!(commits.stats().waiting, 4);
        for id in 1..=4 {
            reply.send(Ok(delivery(id).receipt)).unwrap();
        }
        poll_until(&mut commits, |stats| stats.recorded == 4);
        assert_eq!(
            called.try_iter().collect::<Vec<_>>(),
            [delivery(2), delivery(3), delivery(4)]
        );
        assert_eq!(commits.stats().waiting, 0);
    }

    #[test]
    fn an_unsettled_repair_is_submitted_again_after_a_pause_until_confirmed() {
        let (mut commits, called, reply) = scripted(1);
        commits.queue_once(Some(delivery(1)));
        let secret = || std::io::Error::other("leak");
        let unsettled = [
            (StoreError::Unavailable, "unavailable"),
            (StoreError::OutcomeUnknown, "outcome-unknown"),
            (StoreError::Io(secret()), "io"),
            (StoreError::CommittedButNotSynced(secret()), "not-synced"),
        ];
        for (round, (error, label)) in (1..).zip(unsettled) {
            reply.send(Err(error.into())).unwrap();
            poll_until(&mut commits, |stats| stats.retries == round);
            let stats = commits.stats();
            assert_eq!((stats.waiting, stats.error), (1, Some(label)));
            assert!(!stats.to_string().contains("leak"), "{stats}");
            // The poll that saw the failure already used one of these.
            for _ in 1..RETRY_TICKS {
                commits.poll();
                assert_eq!(commits.queue.len(), 1);
            }
            commits.poll();
            assert_eq!(commits.queue.len(), 0);
        }
        reply.send(Ok(delivery(1).receipt)).unwrap();
        poll_until(&mut commits, |stats| stats.recorded == 1);
        let stats = commits.stats();
        assert_eq!((stats.waiting, stats.refused, stats.error), (0, 0, None));
        assert!(called.try_iter().all(|sent| sent == delivery(1)));
    }

    #[test]
    fn a_unique_conflict_on_the_last_attempt_keeps_the_repair_pending() {
        let (mut commits, called, reply) = scripted(5);
        let repair = delivery(1);
        commits.queue_once(Some(repair));
        for _ in 0..4 {
            reply.send(Err(StoreError::Unavailable.into())).unwrap();
        }
        reply
            .send(Err(AttemptError {
                retry: true,
                error: StoreError::Rejected("23505".into()),
            }))
            .unwrap();
        poll_until(&mut commits, |stats| stats.error.is_some());
        let stats = commits.stats();
        assert_eq!((stats.waiting, stats.retries, stats.refused), (1, 1, 0));
        assert_eq!(stats.error, Some("unavailable"));
        assert_eq!(called.try_iter().collect::<Vec<_>>(), [repair; 5]);

        reply.send(Ok(repair.receipt)).unwrap();
        for _ in 0..RETRY_TICKS {
            commits.poll();
        }
        poll_until(&mut commits, |stats| stats.recorded == 1);
        assert_eq!(called.try_iter().collect::<Vec<_>>(), [repair]);
        assert_eq!(commits.stats().waiting, 0);
    }

    #[test]
    fn a_refused_repair_is_counted_once_and_not_submitted_again() {
        let (mut commits, called, reply) = scripted(1);
        commits.queue_once(Some(delivery(1)));
        reply
            .send(Err(StoreError::Rejected("leak".into()).into()))
            .unwrap();
        poll_until(&mut commits, |stats| stats.refused == 1);
        for _ in 0..2 * RETRY_TICKS {
            commits.poll();
        }
        assert_eq!(called.try_iter().count(), 1);
        assert_eq!(
            commits.stats().to_string(),
            "Repair commits: recorded=0 refused=1 waiting=0 retries=0 error=rejected"
        );
    }

    #[test]
    fn shutdown_commits_a_repair_that_was_never_polled() {
        let (mut commits, called, reply) = scripted(1);
        commits.queue_once(Some(delivery(1)));
        reply.send(Ok(delivery(1).receipt)).unwrap();
        for _ in 0..2 {
            commits.shutdown(LIMIT);
            let stats = commits.stats();
            assert_eq!((stats.recorded, stats.waiting), (1, 0));
            assert_eq!(stats.end, Some(WorkerEnd::Finished));
        }
        assert_eq!(called.try_iter().count(), 1);
    }

    #[test]
    fn a_store_that_never_answers_or_panics_leaves_the_repair_waiting() {
        let (mut commits, _called, _reply) = scripted(1);
        commits.queue_once(Some(delivery(1)));
        commits.shutdown(Duration::from_millis(20));
        let stats = commits.stats();
        assert_eq!((stats.recorded, stats.waiting), (0, 1));
        assert_eq!(stats.end, Some(WorkerEnd::TimedOut));

        let (mut commits, _called, reply) = scripted(1);
        commits.queue_once(Some(delivery(1)));
        drop(reply);
        // Only a new submission notices the dead thread, and that waits out the
        // retry pause. Polling through the pause without sleeping keeps a busy
        // machine from using up the limit.
        let deadline = Instant::now() + LIMIT;
        while commits.stats().end.is_none() {
            assert!(Instant::now() < deadline, "{:?}", commits.stats());
            for _ in 0..RETRY_TICKS {
                commits.poll();
            }
            thread::sleep(Duration::from_millis(1));
        }
        for _ in 0..2 {
            let stats = commits.stats();
            assert_eq!((stats.recorded, stats.waiting), (0, 1));
            assert_eq!(stats.end, Some(WorkerEnd::Panicked));
            commits.poll();
            commits.shutdown(LIMIT);
        }
    }
}
