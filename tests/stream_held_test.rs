//! `parse_<rule>_reader_each_held` (ADR 29): `each` gets every item with a
//! `Hold` on the buffer it views, and `hold.keep(item)` is a `Kept` that
//! outlives the turn - on this thread or another - with nothing copied.
//!
//! What is promised, and checked here under every `Diagnose` mode, read a
//! byte at a time as well as in blocks:
//!
//! * the held parse sees the items and emitted values `_reader_each` sees,
//!   in the same order, and ends with the same value or the same error;
//! * a kept item still reads as it did in its turn after the parse has gone
//!   on, read into other buffers and ended;
//! * kept items go to another thread, and where they hold all the buffers
//!   the pool may give them, the parse waits for one to be dropped - its
//!   answer does not depend on when that is.

use std::io::Read;
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::time::Duration;
use winnow_grammar::rt::{Kept, Reading, Sent};
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError};

grammar! {
    grammar Words {
        // A header, then entries of a key and an optional value; a value
        // with a `!` is emitted before its entry, and the end is emitted
        // by the rule's own action.
        #[stream(each)]
        pub doc -> usize =
            "%" _h:raw_ident n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) "."
            -> { n }
        entry -> &'a str = k:raw_ident v:value ";" -> {
            if v.starts_with('!') {
                _state.emit(v);
            }
            k
        }
        value -> &'a str = "=" v:word -> { v } | "" -> { "" }
        word -> &'a str = b:"!"? w:raw_ident -> { if b.is_some() { "!" } else { w } }
    }
}

grammar! {
    grammar Ended {
        // Owned items, and a value emitted after the last step.
        #[stream(each)]
        pub doc -> usize =
            n:fold(entry, || 0usize, |n: usize, _e: String| n + 1)
            -> { _state.emit(format!("end {n}")); n }
        entry -> String = v:i64 ";" -> { v.to_string() }
    }
}

/// At most `step` bytes a read.
struct Trickle<'d>(&'d [u8], usize);

impl Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.1.min(buf.len()).min(self.0.len());
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

const MODES: [Diagnose; 4] = [
    Diagnose::Off,
    Diagnose::Replay,
    Diagnose::ReplayInPlace,
    Diagnose::Eager,
];
const STEPS: [usize; 4] = [1, 3, 7, 1 << 20];

fn ctx(diagnose: Diagnose) -> ParseContext<()> {
    ParseContext {
        diagnose,
        ..Default::default()
    }
}

/// `n` entries over lines of a few each; every fifth value has a `!`.
fn entries(n: usize) -> String {
    let mut s = String::from("% head\n");
    for i in 0..n {
        match i % 5 {
            0 => s.push_str(&format!("k{i} = !x{i};")),
            1 => s.push_str(&format!("k{i};")),
            _ => s.push_str(&format!("k{i} = v{i};")),
        }
        s.push(if i % 4 == 3 { '\n' } else { ' ' });
    }
    s.push('.');
    s
}

type Answer = Result<ControlFlow<(), usize>, ParseError>;

fn plain(input: &str, step: usize, mode: Diagnose, reading: Reading) -> (Answer, Vec<String>) {
    let mut seen = Vec::new();
    let r = Words::parse_doc_reader_each(
        Trickle(input.as_bytes(), step),
        &mut ctx(mode),
        reading,
        |w: &&str| {
            seen.push(w.to_string());
            ControlFlow::Continue(())
        },
    );
    (r, seen)
}

/// The held parse, keeping every item until the parse has ended, then
/// reading them.
fn held(input: &str, step: usize, mode: Diagnose, reading: Reading) -> (Answer, Vec<String>) {
    let mut kept: Vec<Kept<Words::doc_item>> = Vec::new();
    let mut seen = Vec::new();
    let r = Words::parse_doc_reader_each_held(
        Trickle(input.as_bytes(), step),
        &mut ctx(mode),
        reading,
        |w: &&str, hold| {
            seen.push(w.to_string());
            kept.push(hold.keep(*w));
            ControlFlow::Continue(())
        },
    );
    let late: Vec<String> = kept.iter().map(|k| k.get().to_string()).collect();
    assert_eq!(late, seen, "a kept item reads as it did in its turn");
    (r, seen)
}

fn same(a: &Answer, b: &Answer) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => a == b,
        (Err(a), Err(b)) => a.offset == b.offset && a.to_string() == b.to_string(),
        _ => false,
    }
}

/// Every buffer the parse reads may be kept: as many as it takes.
const ROOMY: Reading = Reading::new(16, 4096).with_buffers(1 << 16);

#[test]
fn the_held_parse_sees_what_the_plain_one_sees() {
    for input in [entries(0), entries(1), entries(40)] {
        for mode in MODES {
            for step in STEPS {
                let (want, want_seen) = plain(&input, step, mode, ROOMY);
                let (got, got_seen) = held(&input, step, mode, ROOMY);
                assert!(
                    same(&got, &want),
                    "{mode:?} step {step}: {got:?}, plain {want:?}"
                );
                assert_eq!(got_seen, want_seen, "{mode:?} step {step}");
            }
        }
    }
}

#[test]
fn the_held_parse_fails_where_the_plain_one_fails() {
    let good = entries(30);
    let bad = [
        good.replace("k17 = v17;", "k17 = v17"),
        good.replace("k21;", "k21 ="),
        good.replace(".", ""),
        good.replace("% head", "head"),
        format!("{good} trailing"),
    ];
    for input in &bad {
        for mode in MODES {
            for step in STEPS {
                let (want, want_seen) = plain(input, step, mode, ROOMY);
                assert!(want.is_err(), "{input:?}");
                let (got, got_seen) = held(input, step, mode, ROOMY);
                assert!(
                    same(&got, &want),
                    "{input:?} {mode:?} step {step}:\n{got:?}\nplain {want:?}"
                );
                assert_eq!(got_seen, want_seen, "{mode:?} step {step}");
            }
        }
    }
}

#[test]
fn a_break_ends_the_held_parse_as_it_ends_the_plain_one() {
    let input = entries(40);
    for mode in MODES {
        let mut seen = Vec::new();
        let r = Words::parse_doc_reader_each_held(
            Trickle(input.as_bytes(), 5),
            &mut ctx(mode),
            ROOMY,
            |w: &&str, _| {
                seen.push(w.to_string());
                if *w == "k20" {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        assert_eq!(r.unwrap(), ControlFlow::Break(()), "{mode:?}");
        assert_eq!(seen.last().map(String::as_str), Some("k20"), "{mode:?}");
    }
}

#[test]
fn a_value_emitted_after_the_last_step_is_kept_too() {
    let input = "1; 2; 3;";
    for mode in MODES {
        for step in STEPS {
            let mut kept: Vec<Kept<Ended::doc_item>> = Vec::new();
            let r = Ended::parse_doc_reader_each_held(
                Trickle(input.as_bytes(), step),
                &mut ctx(mode),
                ROOMY,
                |v: &String, hold| {
                    kept.push(hold.keep(v.clone()));
                    ControlFlow::<()>::Continue(())
                },
            );
            assert_eq!(r.unwrap(), ControlFlow::Continue(3));
            let got: Vec<&str> = kept.iter().map(|k| k.get().as_str()).collect();
            assert_eq!(got, ["1", "2", "3", "end 3"], "{mode:?} step {step}");
        }
    }
}

/// The held parse with every item sent to a thread that keeps up to `hold`
/// of them at a time; what that thread saw, in order.
fn threaded(input: &str, mode: Diagnose, reading: Reading, hold: usize) -> (Answer, Vec<String>) {
    let (tx, rx) = mpsc::channel::<Sent<Words::doc_item>>();
    let consumer = std::thread::spawn(move || {
        let mut held = std::collections::VecDeque::new();
        let mut seen = Vec::new();
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(k) => {
                    held.push_back(k);
                    if held.len() > hold {
                        let k = held.pop_front().expect("one is held");
                        seen.push(k.get().to_string());
                    }
                }
                // The parse may be waiting for what this thread holds.
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    seen.extend(held.drain(..).map(|k| k.get().to_string()));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        seen.extend(held.drain(..).map(|k| k.get().to_string()));
        seen
    });
    let r = Words::parse_doc_reader_each_held(
        Trickle(input.as_bytes(), 1 << 20),
        &mut ctx(mode),
        reading,
        |w: &&str, h| {
            tx.send(h.keep(*w).send()).expect("the consumer runs");
            ControlFlow::Continue(())
        },
    );
    drop(tx);
    (r, consumer.join().expect("the consumer does not panic"))
}

#[test]
fn a_consumer_thread_holding_items_makes_the_parse_wait_not_fail() {
    let input = entries(600);
    for mode in MODES {
        let (want, want_seen) = plain(&input, 1 << 20, mode, Reading::new(64, 4096));
        // One buffer the stream is done with, for a thread that holds a
        // few items or a hundred: the parse waits as long as it must, and
        // its answer is the same.
        for hold in [0, 3, 100] {
            for buffers in [1, 2] {
                let reading = Reading::new(64, 4096).with_buffers(buffers);
                let (got, got_seen) = threaded(&input, mode, reading, hold);
                assert!(
                    same(&got, &want),
                    "{mode:?} hold {hold} buffers {buffers}: {got:?}"
                );
                assert_eq!(
                    got_seen, want_seen,
                    "{mode:?} hold {hold} buffers {buffers}"
                );
            }
        }
    }
}
