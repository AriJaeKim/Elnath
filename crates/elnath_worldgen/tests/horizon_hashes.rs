//! Keep this test in its own process so only its workers contribute hashes.
use elnath_core::{REGION_HASH_HOOK, RegionId, VerifiedBundle, digest};
use elnath_worldgen::{CLIENT_PREFETCH_WORKERS, Prefetcher, RegionGenerator};
use std::{
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

static HASHES: Mutex<Vec<RegionId>> = Mutex::new(Vec::new());
const CAPACITY: usize = 2 * CLIENT_PREFETCH_WORKERS;

fn fetch(mut queue: Prefetcher, ids: &[RegionId], hashes_per_region: usize) -> Vec<VerifiedBundle> {
    let start = Instant::now();
    let mut pending = ids;
    let mut ready = Vec::new();
    while !pending.is_empty() || queue.in_flight() > 0 {
        let queued = queue.request(pending, CAPACITY);
        pending = &pending[queued..];
        ready.extend(queue.drain());
        assert!(start.elapsed() < Duration::from_secs(60));
        if queue.in_flight() > 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    let elapsed = start.elapsed();
    ready.sort_unstable_by_key(|bundle| bundle.region.id);
    assert!(
        ready
            .iter()
            .map(|bundle| bundle.region.id)
            .eq(ids.iter().copied())
    );
    let mut hashes = std::mem::take(&mut *HASHES.lock().unwrap());
    hashes.sort_unstable();
    let expected: Vec<_> = ids
        .iter()
        .flat_map(|&id| std::iter::repeat_n(id, hashes_per_region))
        .collect();
    assert_eq!(hashes, expected);
    println!(
        "{} regions, {} hashes, {elapsed:?}",
        ids.len(),
        hashes.len()
    );
    ready
}

#[test]
fn horizon_hashes_each_neighbour_once_and_preserves_every_bundle() {
    REGION_HASH_HOOK
        .set(|id| HASHES.lock().unwrap().push(id))
        .unwrap();
    let ids: Vec<_> = (-2..=2)
        .flat_map(|x| (-2..=2).map(move |z| RegionId { seed: 42, x, z }))
        .filter(|id| (id.x, id.z) != (0, 0))
        .collect();
    assert_eq!(ids.len(), 24);
    let generator = RegionGenerator::default();
    let generate = move |id| generator.generate(id).map_err(|error| error.to_string());
    let original = fetch(
        Prefetcher::new(CLIENT_PREFETCH_WORKERS, CAPACITY, generate),
        &ids,
        2,
    );
    let bundles: Vec<_> = original.iter().map(|bundle| &**bundle).collect();
    // Compact JSON of all 24 sorted WorldBundles, including their digests,
    // captured before changing the generator or worker on a3c69989.
    assert_eq!(
        digest(&bundles).unwrap(),
        "83e8fb4b4df5c639e57baf0b18eecc06f94be48532b97366372bdcf24938cdc5"
    );
    let fresh = fetch(
        Prefetcher::for_horizon(CLIENT_PREFETCH_WORKERS, CAPACITY),
        &ids,
        1,
    );
    for (expected, actual) in original.iter().zip(fresh) {
        assert_eq!(expected.blake3, actual.blake3);
        assert_eq!(
            serde_json::to_vec(&**expected).unwrap(),
            serde_json::to_vec(&*actual).unwrap()
        );
    }
}
