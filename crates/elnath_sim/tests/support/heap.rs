//! Counts heap requests per thread. Including this module installs the counter
//! as the test program's global allocator.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static COUNTED: Cell<Option<Allocated>> = const { Cell::new(None) };
}

/// Heap requests made by the measured thread. A reallocation counts in full.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allocated {
    pub calls: usize,
    pub bytes: usize,
}

struct Counting;

fn count(bytes: usize) {
    COUNTED.with(|counted| {
        if let Some(Allocated { calls, bytes: sum }) = counted.get() {
            counted.set(Some(Allocated {
                calls: calls + 1,
                bytes: sum + bytes,
            }));
        }
    });
}

// SAFETY: every call is forwarded unchanged to the system allocator. The
// counter is a constant-initialized cell without a destructor, so it neither
// allocates nor becomes unavailable while a thread exits.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The result of `work` and what this thread requested while it ran.
pub fn allocated<T>(work: impl FnOnce() -> T) -> (T, Allocated) {
    COUNTED.set(Some(Allocated::default()));
    let result = work();
    (result, COUNTED.take().unwrap())
}
