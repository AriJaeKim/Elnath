//! Worker threads and the erosion cache: neither may change a region, and no
//! caller may ever wait for a worker.
use elnath_core::{RegionId, VerifiedBundle, WorldBundle};
use elnath_worldgen::{
    CLIENT_PREFETCH_WORKERS, Prefetcher, RegionGenerator, SERVER_PREFETCH_WORKERS, generate,
};
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const SEEDS: [u64; 3] = [7, 42, 99];
const PATIENCE: Duration = Duration::from_secs(60);

fn id(seed: u64, x: i32, z: i32) -> RegionId {
    RegionId { seed, x, z }
}

fn ids(bundles: &[VerifiedBundle]) -> Vec<RegionId> {
    bundles.iter().map(|bundle| bundle.region.id).collect()
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "workers never finished");
        thread::sleep(Duration::from_millis(1));
    }
}

fn drain_all(prefetcher: &mut Prefetcher) -> Vec<VerifiedBundle> {
    let mut ready = Vec::new();
    wait_until(|| {
        ready.extend(prefetcher.drain());
        prefetcher.in_flight() == 0
    });
    ready
}

/// Holds every worker that calls `pass` until it is opened.
#[derive(Default)]
struct Gate(Mutex<bool>, Condvar);

impl Gate {
    fn pass(&self) {
        let open = self.0.lock().unwrap();
        drop(self.1.wait_while(open, |open| !*open).unwrap());
    }
    fn open(&self) {
        *self.0.lock().unwrap() = true;
        self.1.notify_all();
    }
}

#[test]
fn requests_stop_at_the_free_slots_and_results_come_back_in_id_order() {
    let gate = Arc::new(Gate::default());
    let (held, started) = (Arc::clone(&gate), Arc::new(AtomicUsize::new(0)));
    let counter = Arc::clone(&started);
    let mut prefetcher = Prefetcher::new(CLIENT_PREFETCH_WORKERS, 4, move |id| {
        counter.fetch_add(1, Ordering::SeqCst);
        held.pass();
        generate(id)
    });
    let wanted: Vec<_> = (0..6).rev().map(|x| id(7, x, 0)).collect();
    // Both workers are stuck, so any wait here would never return.
    assert_eq!(prefetcher.request(&wanted, 0), 0);
    assert_eq!(prefetcher.request(&wanted, 3), 3);
    assert_eq!(prefetcher.request(&wanted, 3), 0);
    assert_eq!(prefetcher.request(&wanted, usize::MAX), 1);
    assert_eq!(prefetcher.request(&wanted, usize::MAX), 0);
    assert_eq!(prefetcher.in_flight(), 4);
    assert!(prefetcher.drain().is_empty());
    wait_until(|| started.load(Ordering::SeqCst) == CLIENT_PREFETCH_WORKERS);

    gate.open();
    wait_until(|| started.load(Ordering::SeqCst) == 4);
    let mut ready = Vec::new();
    wait_until(|| {
        let drained = prefetcher.drain();
        assert!(ids(&drained).is_sorted());
        ready.extend(drained);
        prefetcher.in_flight() == 0
    });
    let mut made = ids(&ready);
    made.sort();
    assert_eq!(made, [2, 3, 4, 5].map(|x| id(7, x, 0)));
    for bundle in &ready {
        assert_eq!(**bundle, generate(bundle.region.id).unwrap());
    }
    // A drained region can be asked for again, as after an eviction.
    assert_eq!(prefetcher.request(&wanted, 4), 4);
    assert_eq!(drain_all(&mut prefetcher).len(), 4);
}

#[test]
fn a_worker_survives_panics_errors_and_wrong_regions() {
    let mut prefetcher = Prefetcher::new(SERVER_PREFETCH_WORKERS, 8, |id: RegionId| {
        let mut bundle = generate(id).map_err(|error| error.to_string())?;
        match id.x {
            0 => panic!("injected worker panic"),
            1 => return Err("injected failure".into()),
            2 => bundle.region.id.x = 9,
            3 => bundle.region.heights_mm[0] += 1,
            _ => {}
        }
        Ok::<_, String>(bundle)
    });
    let wanted: Vec<_> = (0..5).map(|x| id(42, x, 0)).collect();
    assert_eq!(prefetcher.request(&wanted, 8), 5);
    // The last one is served by the same thread that panicked on the first.
    assert_eq!(ids(&drain_all(&mut prefetcher)), [wanted[4]]);
    // A failure frees its slot and is not repeated every tick.
    assert_eq!(prefetcher.request(&wanted[..4], 8), 0);
    assert_eq!(prefetcher.request(&wanted, 8), 1);
    assert_eq!(ids(&drain_all(&mut prefetcher)), [wanted[4]]);
}

#[test]
fn dropping_the_queue_waits_for_nobody_and_abandons_the_rest() {
    let gate = Arc::new(Gate::default());
    let (held, started) = (Arc::clone(&gate), Arc::new(AtomicUsize::new(0)));
    let counter = Arc::clone(&started);
    let mut prefetcher = Prefetcher::new(1, 4, move |id| {
        counter.fetch_add(1, Ordering::SeqCst);
        held.pass();
        generate(id)
    });
    let wanted: Vec<_> = (0..4).map(|x| id(7, x, 0)).collect();
    assert_eq!(prefetcher.request(&wanted, 4), 4);
    wait_until(|| started.load(Ordering::SeqCst) == 1);
    // The worker is stuck, so a drop that joined it would never return.
    drop(prefetcher);
    gate.open();
    // The worker's closure is freed when its thread ends.
    wait_until(|| Arc::strong_count(&started) == 1);
    assert_eq!(started.load(Ordering::SeqCst), 1);
}

#[test]
fn without_workers_nothing_is_ever_in_flight() {
    let mut prefetcher = Prefetcher::new(0, 8, generate);
    assert_eq!(prefetcher.request(&[id(7, 0, 0)], 8), 0);
    assert_eq!(prefetcher.in_flight(), 0);
    assert!(prefetcher.drain().is_empty());
}

#[test]
fn cached_erosion_gives_the_same_bundles_in_any_order_and_across_threads() {
    let mut around = Vec::new();
    for seed in SEEDS {
        for z in -1..=1 {
            around.extend((-1..=1).map(|x| id(seed, x, z)));
        }
        // The corner past the last region has its own key, though its seed wraps.
        around.extend([i32::MIN, i32::MAX].map(|edge| id(seed, edge, edge)));
    }
    let expected: Vec<WorldBundle> = around.iter().map(|&id| generate(id).unwrap()).collect();

    // Ample, too small to hold one region's corners, and none at all.
    for corners in [64, 3, 0] {
        let regions = RegionGenerator::new(corners);
        for bundle in expected.iter().chain(expected.iter().rev()) {
            let cached = regions.generate(bundle.region.id).unwrap();
            assert_eq!(cached.blake3, bundle.blake3);
            assert_eq!(cached, *bundle);
        }
    }

    let regions = RegionGenerator::default();
    let mut prefetcher = Prefetcher::new(4, around.len(), move |id| regions.generate(id));
    assert_eq!(prefetcher.request(&around, usize::MAX), around.len());
    let mut threaded = drain_all(&mut prefetcher);
    threaded.sort_by_key(|bundle| bundle.region.id);
    let mut expected = expected;
    expected.sort_by_key(|bundle| bundle.region.id);
    assert!(threaded.iter().map(|bundle| &**bundle).eq(&expected));
}
