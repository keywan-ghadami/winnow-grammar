//! The room of a parse's sinks outlives the parse: `Spare::kept` hands out
//! what the last parse on the thread put back, so a sink of two or more
//! items allocates once per thread, not once per parse.

use winnow_grammar::Spare;

#[test]
fn a_parse_starts_with_the_room_the_last_one_kept() {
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
    let mut outer = Spare::kept();
    let mut big: Vec<u64> = outer.take();
    big.reserve(1000);
    outer.put(big);
    {
        let mut inner = Spare::kept();
        let mut small: Vec<u64> = inner.take();
        small.reserve(10);
        inner.put(small);
    }
    drop(outer);
    let v: Vec<u64> = Spare::kept().take();
    assert!(v.capacity() >= 1000);
}

#[test]
fn a_room_of_another_size_is_not_handed_out() {
    let mut spare = Spare::kept();
    let mut v: Vec<u64> = spare.take();
    v.reserve(50);
    spare.put(v);
    drop(spare);
    let mut spare = Spare::kept();
    let w: Vec<u8> = spare.take();
    assert_eq!(w.capacity(), 0);
    let v: Vec<u64> = spare.take();
    assert!(v.capacity() >= 50);
}
