//! Pins the store bytes and the heap cost of writing them.
use super::*;
use elnath_core::digest;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Heap {
    allocs: u64,
    reallocs: u64,
    /// Sum of all requested sizes, counting the full new size of a realloc.
    requested: u64,
    live: i64,
    peak: i64,
}

impl Heap {
    fn resize(&mut self, old: usize, new: usize) {
        self.requested += new as u64;
        self.live += new as i64 - old as i64;
        self.peak = self.peak.max(self.live);
    }
}

thread_local! {
    // Const and without Drop, so the allocator can use it at any time.
    // Per thread, so parallel tests do not count each other.
    static HEAP: Cell<Heap> = const { Cell::new(Heap {
        allocs: 0,
        reallocs: 0,
        requested: 0,
        live: 0,
        peak: 0,
    }) };
}

fn count(change: impl FnOnce(&mut Heap)) {
    let mut heap = HEAP.get();
    change(&mut heap);
    HEAP.set(heap);
}

/// Forwards to the system allocator. Linked into this unit test binary only.
struct Counting;

// SAFETY: every call goes to `System` with unchanged arguments. Counting
// touches only a `Cell` of integers and never allocates or unwinds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(|h| {
            h.allocs += 1;
            h.resize(0, layout.size());
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(|h| h.resize(layout.size(), 0));
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(|h| {
            h.reallocs += 1;
            h.resize(layout.size(), new_size);
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Heap traffic of one call. `peak` includes the returned value.
fn heap<T>(run: impl FnOnce() -> T) -> (T, Heap) {
    HEAP.set(Heap::default());
    let value = run();
    (value, HEAP.get())
}

/// Share the unit test binary's thread-local allocator with the AOI tests.
pub(crate) fn count_allocations(run: impl FnOnce()) -> u64 {
    let (_, heap) = heap(run);
    heap.allocs + heap.reallocs
}

/// One accepted change per tick. Every tenth reverses the delivery before
/// it. The rest vary the carrier, the maker and the claim.
fn history(ticks: u64) -> History {
    let mut history = History::default();
    for tick in 1..=ticks {
        let change = if tick % 10 == 0 {
            Change::Reverse(tick - 1)
        } else {
            let [carrier, other] = if tick % 2 == 0 {
                [Actor::B, Actor::A]
            } else {
                [Actor::A, Actor::B]
            };
            Change::Deliver(Delivery {
                command: Command {
                    actor: carrier,
                    id: tick,
                    action: if tick % 4 == 0 {
                        Intent::DeliverAt(tick)
                    } else {
                        Intent::Deliver
                    },
                },
                crate_id: tick,
                receipt: Receipt {
                    carrier,
                    maker: [None, Some(carrier), Some(other)][(tick % 3) as usize],
                    tick,
                },
            })
        };
        assert_eq!(history.append(change).unwrap(), tick);
    }
    history
}

/// The original encoder, which serialized the payload twice.
fn two_pass(history: &History) -> Vec<u8> {
    let data = (SCHEMA, &history.changes, &history.state.postings);
    serde_json::to_vec(&(digest(&data).unwrap(), data)).unwrap()
}

// Written by the original encoder.
const EMPTY: &str =
    r#"["fc88ea1b45ca4a3faf888a889d26f2b9b4b66fb5e03c4a1ff9b94bac2b0a5e5e",[1,[],[]]]"#;
const ONE: &str = r#"["38030eb293afb13cf8fd974d95c074cae489ee3761253ac196c4054571ac225b",[1,[{"Deliver":{"command":{"actor":"A","id":1,"action":"Deliver"},"crate_id":1,"receipt":{"carrier":"A","maker":"A","tick":1}}}],[{"tx_id":1,"account":{"Contributor":"A"},"amount":1,"reversal_of":null},{"tx_id":1,"account":"RepairFund","amount":-1,"reversal_of":null}]]]"#;
/// Changes, encoded bytes and BLAKE3 of the whole file, hash prefix included.
const PINNED: [(u64, usize, &str); 3] = [
    (
        10,
        2813,
        "f7a4181c4ec375af49c4baa134bbb6f0364643320ce1c01ef0c760bf9adb82c1",
    ),
    (
        600,
        171649,
        "d34acef234104c227eae41989446cff5a02cd61e2908eadaadabd9bf1f53a469",
    ),
    (
        3600,
        1047025,
        "a13fd977c56dc7205639aec0323ede404688143fe4b828cd2816f8bc294abcbe",
    ),
];

#[test]
fn encoded_bytes_match_the_original_format() {
    let text = |history: &History| String::from_utf8(history.encode().unwrap()).unwrap();
    assert_eq!(text(&history(0)), EMPTY);
    assert_eq!(text(&history(1)), ONE);
    for (changes, len, hash) in PINNED {
        let history = history(changes);
        let bytes = history.encode().unwrap();
        assert_eq!(bytes, two_pass(&history), "{changes}");
        assert_eq!(
            (bytes.len(), blake3::hash(&bytes).to_hex().as_str()),
            (len, hash)
        );
        let decoded = History::decode(&bytes).unwrap();
        assert_eq!(decoded.state, history.state);
        assert_eq!(decoded.reversals, history.reversals);
        assert_eq!(decoded.encode().unwrap(), bytes);
    }
}

#[test]
fn any_change_to_the_stored_bytes_is_rejected() {
    let reject = |bytes: &[u8]| {
        assert!(
            matches!(History::decode(bytes), Err(StoreError::Malformed)),
            "{}",
            String::from_utf8_lossy(bytes)
        );
    };
    let bytes = ONE.as_bytes();
    History::decode(bytes).unwrap();
    for i in 0..bytes.len() {
        // Covers other digits, other letters and hash letters in upper case.
        for flip in [0x01, 0x20] {
            let mut bad = bytes.to_vec();
            bad[i] ^= flip;
            reject(&bad);
        }
        reject(&bytes[..i]);
    }
    // Equal JSON, so the hash of the compact payload still matches.
    let value: serde_json::Value = serde_json::from_str(ONE).unwrap();
    reject(&serde_json::to_vec_pretty(&value).unwrap());
    for spaced in [
        format!(" {ONE}"),
        format!("{ONE}\n"),
        ONE.replacen("\",[", "\", [", 1),
        ONE.replacen(":1,", ": 1,", 1),
    ] {
        assert_ne!(spaced, ONE);
        reject(spaced.as_bytes());
    }
    // A valid hash of another payload.
    reject(format!("{}{}", &EMPTY[..67], &ONE[67..]).as_bytes());
}

#[test]
fn encoding_fills_one_buffer_once() {
    for (changes, len, _) in PINNED {
        let history = history(changes);
        let (bytes, heap) = heap(|| history.encode().unwrap());
        assert_eq!(bytes.len(), len);
        // A second pass needs its own buffer or a second round of growth.
        assert_eq!(heap.allocs, 1, "{changes}: {heap:?}");
        assert!(heap.requested <= 4 * len as u64, "{changes}: {heap:?}");
        assert!(heap.peak <= 2 * len as i64, "{changes}: {heap:?}");
    }
}

fn row<T>(name: &str, changes: u64, len: usize, mut run: impl FnMut() -> T) {
    const SAMPLES: usize = 400;
    let (_, heap) = heap(&mut run);
    let mut us: Vec<f64> = (0..SAMPLES)
        .map(|_| {
            let start = Instant::now();
            let value = black_box(run());
            let elapsed = start.elapsed();
            drop(value);
            elapsed.as_secs_f64() * 1e6
        })
        .collect();
    us.sort_by(f64::total_cmp);
    println!(
        "| {changes} | {name} | {len} | {:.1} / {:.1} / {:.1} | {} + {} | {} | {} |",
        us[SAMPLES / 2 - 1],
        us[SAMPLES * 95 / 100 - 1],
        us[SAMPLES - 1],
        heap.allocs,
        heap.reallocs,
        heap.requested,
        heap.peak,
    );
}

/// cargo test --release --locked -p elnath_net --lib profile_history -- --ignored --nocapture
#[test]
#[ignore = "release timing profile"]
fn profile_history() {
    println!(
        "| Changes | Operation | Bytes | p50 / p95 / max (µs) | Allocs + reallocs | Requested bytes | Peak bytes |"
    );
    for (changes, ..) in PINNED {
        let history = history(changes);
        let bytes = history.encode().unwrap();
        row("two-pass encode", changes, bytes.len(), || {
            two_pass(black_box(&history))
        });
        row("encode", changes, bytes.len(), || {
            black_box(&history).encode().unwrap()
        });
        row("decode", changes, bytes.len(), || {
            History::decode(black_box(&bytes)).unwrap()
        });
    }
}
