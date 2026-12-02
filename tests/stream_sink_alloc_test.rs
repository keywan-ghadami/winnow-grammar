//! What an `_each` step emits is held in a sink per attempt (ADR 28), whose
//! room for a second value and more is reused from one attempt to the next:
//! a step that emits two values allocates once per parse, not once per
//! attempt.
//!
//! A counting allocator counts the allocations of a parse whose every item
//! emits two values; the count must not grow with the number of items.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Cursor;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicUsize, Ordering};
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, Diagnose, ParseContext};

struct Counting;

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

grammar! {
    grammar Pairs {
        // Every item emits its key and its value before the item itself.
        #[stream(each)]
        pub doc -> usize = n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) -> { n }
        entry -> &'a str = k:raw_ident "=" v:raw_ident ";" -> {
            _state.emit(k);
            _state.emit(v);
            k
        }
    }
}

fn input(n: usize) -> String {
    (0..n).map(|i| format!("k{i}=v{i};")).collect()
}

/// The allocations of one `_reader_each` over `n` entries, the values
/// `each` saw, and the allocations of `parse_doc_reader` over the same.
fn allocations(n: usize, mode: Diagnose) -> (usize, usize, usize) {
    let text = input(n);
    let mut seen = 0usize;
    let ctx = || ParseContext::<()> {
        diagnose: mode,
        ..Default::default()
    };
    let reading = Reading::new(64, 4096);
    let before = ALLOCS.load(Ordering::Relaxed);
    let r = Pairs::parse_doc_reader_each(
        Cursor::new(text.as_bytes()),
        &mut ctx(),
        reading,
        |_: &&str| {
            seen += 1;
            ControlFlow::<()>::Continue(())
        },
    );
    let each = ALLOCS.load(Ordering::Relaxed) - before;
    assert_eq!(r.unwrap(), ControlFlow::Continue(n));
    let before = ALLOCS.load(Ordering::Relaxed);
    let r = Pairs::parse_doc_reader(Cursor::new(text.as_bytes()), &mut ctx(), reading);
    let plain = ALLOCS.load(Ordering::Relaxed) - before;
    assert_eq!(r.unwrap(), n);
    (each, seen, plain)
}

#[test]
fn a_step_that_emits_two_values_allocates_once_per_parse() {
    for mode in [Diagnose::Off, Diagnose::Replay, Diagnose::Eager] {
        for n in [100, 10_000] {
            let (each, seen, plain) = allocations(n, mode);
            assert_eq!(seen, 3 * n, "{mode:?}");
            // What the reader allocates without `each`, and the sink's room
            // for the second value, once.
            assert!(
                each <= plain + 1,
                "{mode:?}, {n} items: {each} allocations, {plain} without `each`"
            );
        }
    }
}
