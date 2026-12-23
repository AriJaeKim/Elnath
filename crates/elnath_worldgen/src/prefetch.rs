//! Generates and verifies regions on worker threads, ahead of the crossing
//! that needs them. Results only ever fill a cache, so neither their timing nor
//! a failure can change a world. Dropping a region here costs time alone.
use elnath_core::{RegionId, VerifiedBundle, WorldBundle};
use std::{
    collections::{BTreeSet, VecDeque},
    fmt::Display,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel},
    },
    thread,
};

pub const SERVER_PREFETCH_WORKERS: usize = 1;
pub const CLIENT_PREFETCH_WORKERS: usize = 2;
/// Failed regions remembered. The one that failed first is forgotten beyond this.
const MAX_FAILED: usize = 64;

type Finished = (RegionId, Option<VerifiedBundle>);

/// A bounded queue of regions to generate. No method waits for a worker.
///
/// Once per tick, with an `elnath_sim::Atlas`:
///
/// ```text
/// atlas.stage_ready(prefetcher.drain(), horizon_mm);
/// let plan = atlas.prefetch_plan(horizon_mm);
/// prefetcher.request(&plan.wanted, plan.free);
/// ```
pub struct Prefetcher {
    /// `None` when there is no worker to ask.
    requests: Option<SyncSender<RegionId>>,
    finished: Receiver<Finished>,
    capacity: usize,
    in_flight: BTreeSet<RegionId>,
    /// The last [`MAX_FAILED`] regions that failed, oldest first. They are not
    /// asked for again, since the generator is a pure function of the ID. A
    /// forgotten one costs a repeated attempt and nothing else.
    failed: VecDeque<RegionId>,
}

impl Prefetcher {
    /// Start `workers` threads that call `generate`, with at most `capacity`
    /// regions requested and not yet drained. With 0 workers every request is
    /// ignored. A thread that does not start is logged and done without.
    pub fn new<E: Display>(
        workers: usize,
        capacity: usize,
        generate: impl Fn(RegionId) -> Result<WorldBundle, E> + Send + Sync + 'static,
    ) -> Self {
        // Both channels hold everything in flight, so neither side ever blocks
        // on a full one.
        let (requests, queue) = sync_channel(capacity);
        let (done, finished) = sync_channel(capacity);
        let queue = Arc::new(Mutex::new(queue));
        let generate = Arc::new(generate);
        let mut running = 0;
        for worker in 0..workers {
            let (queue, done) = (Arc::clone(&queue), done.clone());
            let generate = Arc::clone(&generate);
            let thread = thread::Builder::new().name(format!("prefetch-{worker}"));
            match thread.spawn(move || work(&queue, &done, &*generate)) {
                Ok(_) => running += 1,
                Err(error) => eprintln!("prefetch worker {worker} did not start: {error}"),
            }
        }
        Self {
            requests: (running > 0).then_some(requests),
            finished,
            capacity,
            in_flight: BTreeSet::new(),
            failed: VecDeque::new(),
        }
    }

    /// Queue regions in the given order until `free` are in flight, counting
    /// earlier requests. Skips those in flight and the last ones that failed.
    /// Returns how many were queued.
    pub fn request(&mut self, wanted: &[RegionId], free: usize) -> usize {
        let Some(requests) = &self.requests else {
            return 0;
        };
        let limit = free.min(self.capacity);
        let mut queued = 0;
        for &id in wanted {
            if self.in_flight.len() >= limit {
                break;
            }
            if self.in_flight.contains(&id) || self.failed.contains(&id) {
                continue;
            }
            match requests.try_send(id) {
                Ok(()) => {
                    self.in_flight.insert(id);
                    queued += 1;
                }
                Err(TrySendError::Full(_)) => break,
                Err(TrySendError::Disconnected(_)) => {
                    self.stop();
                    break;
                }
            }
        }
        queued
    }

    /// Every region finished since the last call, in [`RegionId`] order.
    pub fn drain(&mut self) -> Vec<VerifiedBundle> {
        let mut ready = Vec::new();
        loop {
            match self.finished.try_recv() {
                Ok((id, bundle)) => {
                    self.in_flight.remove(&id);
                    match bundle {
                        Some(bundle) => ready.push(bundle),
                        None => self.remember_failure(id),
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.stop();
                    break;
                }
            }
        }
        ready.sort_unstable_by_key(|bundle| bundle.region.id);
        ready
    }

    /// Regions requested and not yet drained.
    pub fn in_flight(&self) -> usize {
        self.in_flight.len()
    }

    /// `id` is not in `failed` yet, since `request` skips those that are.
    fn remember_failure(&mut self, id: RegionId) {
        if self.failed.len() == MAX_FAILED {
            self.failed.pop_front();
        }
        self.failed.push_back(id);
    }

    /// No worker is left, so nothing in flight will finish.
    fn stop(&mut self) {
        if self.requests.take().is_some() {
            eprintln!("prefetch workers stopped, regions are generated on demand");
        }
        self.in_flight.clear();
    }
}

/// Runs until the [`Prefetcher`] is dropped. A drop does not wait. A worker
/// finishes the region it is on and then finds nobody to send it to.
fn work<E: Display>(
    queue: &Mutex<Receiver<RegionId>>,
    done: &SyncSender<Finished>,
    generate: &(impl Fn(RegionId) -> Result<WorldBundle, E> + ?Sized),
) {
    loop {
        // One idle worker waits in `recv` and the others wait for the lock.
        let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(id) = next else { return };
        // The closure owns nothing that outlives a panic half-changed.
        let made = catch_unwind(AssertUnwindSafe(|| make(id, generate)));
        let bundle = made
            .unwrap_or_else(|_| Err("the worker panicked".into()))
            .inspect_err(|reason| eprintln!("prefetch of {id:?} failed: {reason}"))
            .ok();
        if done.send((id, bundle)).is_err() {
            return;
        }
    }
}

fn make<E: Display>(
    id: RegionId,
    generate: &(impl Fn(RegionId) -> Result<WorldBundle, E> + ?Sized),
) -> Result<VerifiedBundle, String> {
    let bundle = generate(id).map_err(|error| error.to_string())?;
    if bundle.region.id != id {
        return Err("the generator returned another region".into());
    }
    VerifiedBundle::new(bundle).ok_or_else(|| "the region failed verification".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const PATIENCE: Duration = Duration::from_secs(60);

    fn id(x: usize) -> RegionId {
        let x = i32::try_from(x).unwrap();
        RegionId { seed: 7, x, z: 0 }
    }

    /// Request one region and wait for it to fail. False if it was skipped.
    fn fail(prefetcher: &mut Prefetcher, id: RegionId) -> bool {
        let queued = prefetcher.request(&[id], 1) == 1;
        let start = Instant::now();
        while prefetcher.in_flight() > 0 {
            assert!(prefetcher.drain().is_empty());
            assert!(start.elapsed() < PATIENCE, "the worker never finished");
            thread::sleep(Duration::from_millis(1));
        }
        queued
    }

    #[test]
    fn failed_regions_are_bounded_and_the_oldest_is_forgotten_first() {
        let mut prefetcher = Prefetcher::new(1, 1, |_| Err::<WorldBundle, _>("injected failure"));
        for x in 0..MAX_FAILED * 3 {
            assert!(fail(&mut prefetcher, id(x)));
            assert_eq!(prefetcher.failed.len(), MAX_FAILED.min(x + 1));
        }
        let kept = MAX_FAILED * 2..MAX_FAILED * 3;
        assert!(prefetcher.failed.iter().copied().eq(kept.clone().map(id)));
        for x in kept {
            assert!(!fail(&mut prefetcher, id(x)));
        }
        // A forgotten region is tried again and pushes out the oldest one left.
        assert!(fail(&mut prefetcher, id(0)));
        assert_eq!(prefetcher.failed.len(), MAX_FAILED);
        assert_eq!(prefetcher.failed.front(), Some(&id(MAX_FAILED * 2 + 1)));
        assert_eq!(prefetcher.failed.back(), Some(&id(0)));
    }
}
