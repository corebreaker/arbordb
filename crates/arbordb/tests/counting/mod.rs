//! What some code costs, told by the bytes that its thread asks the allocator for, which each run asks for alike,
//! rather than by a time, which no two runs take alike.
//!
//! A test file that declares this module has its allocator.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

/// The allocator of the system, which counts the bytes that each thread asks it for.
struct Counting;

thread_local! {
    /// The bytes that this thread has asked for.
    static ASKED: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: each call goes to the allocator of the system as it came, and the count allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ASKED.set(ASKED.get() + layout.size());

        // SAFETY: the caller keeps the promises of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: the caller keeps the promises of `dealloc`, on a block that `alloc` took from the system.
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// How many bytes `run` asks for on this thread.
pub fn asked<T>(run: impl FnOnce() -> T) -> usize {
    let before = ASKED.get();
    drop(run());

    ASKED.get() - before
}
