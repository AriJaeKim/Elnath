//! Counting allocator for the unit test binary. A binary can hold only one
//! global allocator, so every test that measures heap use shares this one.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    // Const and without Drop, so the allocator can use it at any time.
    // Per thread, so parallel tests do not count each other.
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// Forwards to the system allocator.
struct Counting;

// SAFETY: every call goes to `System` with unchanged arguments. Counting
// touches only a `Cell` and never allocates or unwinds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.set(ALLOCS.get() + 1);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.set(ALLOCS.get() + 1);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// Allocations and reallocations this thread has made so far.
pub(crate) fn count() -> u64 {
    ALLOCS.get()
}

/// Allocations and reallocations this thread made during `run`.
pub(crate) fn allocs(run: impl FnOnce()) -> u64 {
    let before = count();
    run();
    count() - before
}

#[test]
fn the_counter_sees_this_thread_only() {
    use std::hint::black_box;
    assert_eq!(allocs(|| drop(black_box(Box::new(1_u64)))), 1);
    assert_eq!(allocs(|| drop(black_box(1_u64))), 0);
    let mut grown = Vec::<u64>::with_capacity(1);
    assert_eq!(allocs(|| black_box(&mut grown).reserve_exact(64)), 1);
    let boxes = || (0..1000_u64).for_each(|i| drop(black_box(Box::new(i))));
    let other = std::thread::spawn(move || allocs(boxes));
    let mut seen = 0;
    let mine = allocs(|| seen = other.join().unwrap());
    assert_eq!(seen, 1000);
    assert!(mine < 100, "another thread's work was counted here: {mine}");
}
