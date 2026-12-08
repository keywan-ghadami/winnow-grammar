//! The room of a parse's sinks outlives the parse: `Spare::kept` hands out
//! what the last parse on the thread put back, so a sink of two or more
//! items allocates once per thread, not once per parse. The first parse on a
//! thread keeps nothing, so a program that parses once registers no
//! destructor for the keep.

use winnow_grammar::Spare;

/// A parse whose sink grew to `n` items of `u64`, ended.
fn parse(n: usize) {
    let mut spare = Spare::kept();
    let mut v: Vec<u64> = spare.take();
    v.reserve(n);
    spare.put(v);
}

#[test]
fn the_first_parse_on_a_thread_keeps_nothing() {
    parse(100);
    let v: Vec<u64> = Spare::kept().take();
    assert_eq!(v.capacity(), 0);
}

#[test]
fn a_parse_starts_with_the_room_the_last_one_kept() {
    parse(1);
    {
        let mut spare = Spare::kept();
        let mut v: Vec<u64> = spare.take();
        v.extend(0..100);
        let ptr = v.as_ptr();
        spare.put(v);
        drop(spare);
        let mut next = Spare::kept();
        let v: Vec<u64> = next.take();
        assert_eq!(v.as_ptr(), ptr);
        assert!(v.capacity() >= 100);
        assert!(v.is_empty());
        next.put(v);
    }
    // A thread of its own starts with no room.
    std::thread::spawn(|| {
        let v: Vec<u64> = Spare::kept().take();
        assert_eq!(v.capacity(), 0);
    })
    .join()
    .unwrap();
}

#[test]
fn a_parse_inside_another_leaves_the_larger_room() {
    parse(1);
    let mut outer = Spare::kept();
    let mut big: Vec<u64> = outer.take();
    big.reserve(1000);
    outer.put(big);
    parse(10);
    drop(outer);
    let v: Vec<u64> = Spare::kept().take();
    assert!(v.capacity() >= 1000);
}

#[test]
fn a_room_of_another_size_is_not_handed_out() {
    parse(1);
    parse(50);
    let mut spare = Spare::kept();
    let w: Vec<u8> = spare.take();
    assert_eq!(w.capacity(), 0);
    let v: Vec<u64> = spare.take();
    assert!(v.capacity() >= 50);
}

#[test]
fn a_room_larger_than_the_limit_is_not_kept() {
    parse(1);
    parse(10);
    let n = Spare::KEEP_MAX / std::mem::size_of::<u64>() + 1;
    parse(n);
    // The large room was freed, and so was the one it replaced.
    let v: Vec<u64> = Spare::kept().take();
    assert_eq!(v.capacity(), 0);
    // A room at the limit is kept.
    parse(Spare::KEEP_MAX / std::mem::size_of::<u64>());
    let v: Vec<u64> = Spare::kept().take();
    assert!(v.capacity() * std::mem::size_of::<u64>() <= Spare::KEEP_MAX);
    assert!(v.capacity() > 0);
}
