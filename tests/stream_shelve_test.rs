//! `_state.shelve(text)` (ADR 30): an action keeps text it made beside the
//! input its step reads and views it with the window's lifetime, so an item
//! it emits or returns views that text as it views the input - no copy.
//!
//! What is promised, and checked here under every `Diagnose` mode, read a
//! byte at a time as well as in blocks:
//!
//! * `parse_<rule>_reader_each`, `parse_<rule>_slice_each`,
//!   `parse_<rule>_str_each` and `parse_<rule>_reader_each_held` show
//!   `each` the same items and emitted values, which view decoded text,
//!   several of them the same text;
//! * a held parse's item kept with `hold.keep` - on this thread, or sent to
//!   another - still reads as it did in its turn after the parse has gone
//!   on into other buffers and ended: the text lives as long as the count
//!   on the buffer it was shelved beside;
//! * buffers whose items and texts are dropped come back to the pool: a
//!   parse of many buffers with one to lend goes through;
//! * every other entry, and an action between two steps, gets the text
//!   back (`Err`) and parses as before.

use std::io::Read;
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::time::Duration;
use winnow_grammar::rt::{Kept, Reading, Sent};
use winnow_grammar::winnow::stream::LocatingSlice;
use winnow_grammar::winnow::Parser;
use winnow_grammar::{grammar, Diagnose, ParseContext, ParseError, ParseInput};

/// `%XX` decoded; anything else as it is.
pub fn decode(v: &str) -> String {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(x) = u8::from_str_radix(&v[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).expect("the tests encode UTF-8")
}

grammar! {
    grammar Tags {
        use super::decode;

        // A header, entries `key=value;` with a value percent-encoded, and
        // an end. The header's decoded text is emitted, viewing the shelf;
        // each entry emits the words of its decoded value, each a view of
        // the one text, and is itself that text. The rule's own action
        // runs between steps, where nothing is shelved: it emits `end`.
        #[stream(each)]
        pub doc -> usize =
            "%" _h:header n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) "."
            -> {
                if _state.shelve(String::from("end")).is_err() {
                    _state.emit("end");
                }
                n
            }
        header -> &'a str = v:until(";") ";" -> {
            match _state.shelve(decode(v)) {
                Ok(text) => {
                    _state.emit(text);
                    text
                }
                Err(_) => v,
            }
        }
        pub entry -> &'a str = k:raw_ident "=" v:until(";") ";" -> {
            match _state.shelve(decode(v)) {
                Ok(text) => {
                    for w in text.split(' ') {
                        _state.emit(w);
                    }
                    text
                }
                // Not an `_each` parse: nothing would see a view.
                Err(_) => k,
            }
        }
    }
}

grammar! {
    grammar Plain {
        // No stream: `_state` is the context itself, which keeps nothing.
        pub entry -> (&'a str, bool) = k:raw_ident ";" -> {
            (k, _state.shelve(k.to_uppercase()).is_err())
        }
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

/// `n` entries over lines of a few each, and what `each` sees of them.
fn entries(n: usize) -> (String, Vec<String>) {
    let mut s = String::from("% the%20head%3B;\n");
    let mut seen = vec!["the head;".to_string()];
    for i in 0..n {
        let (raw, text) = match i % 3 {
            0 => (format!("w{i}%20x{i}%2Bq"), format!("w{i} x{i}+q")),
            1 => (format!("plain{i}"), format!("plain{i}")),
            _ => (format!("%41%20b{i}%20c"), format!("A b{i} c")),
        };
        s.push_str(&format!("k{i}={raw};"));
        s.push(if i % 4 == 3 { '\n' } else { ' ' });
        seen.extend(text.split(' ').map(str::to_string));
        seen.push(text);
    }
    s.push('.');
    seen.push("end".to_string());
    (s, seen)
}

type Answer = Result<ControlFlow<(), usize>, ParseError>;

fn reader_each(
    input: &str,
    step: usize,
    mode: Diagnose,
    reading: Reading,
) -> (Answer, Vec<String>) {
    let mut seen = Vec::new();
    let r = Tags::parse_doc_reader_each(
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

/// Every buffer the parse reads may be kept: as many as it takes.
const ROOMY: Reading = Reading::new(16, 4096).with_buffers(1 << 16);

#[test]
fn reader_each_items_view_the_text_their_actions_made() {
    for n in [0, 1, 40] {
        let (input, want) = entries(n);
        for mode in MODES {
            for step in STEPS {
                let (r, seen) = reader_each(&input, step, mode, Reading::new(16, 4096));
                assert_eq!(r.unwrap(), ControlFlow::Continue(n), "{mode:?} step {step}");
                assert_eq!(seen, want, "{mode:?} step {step}");
            }
        }
    }
}

#[test]
fn in_memory_each_items_view_the_text_their_actions_made() {
    for n in [0, 1, 40] {
        let (input, want) = entries(n);
        for mode in MODES {
            let mut seen = Vec::new();
            let r = Tags::parse_doc_str_each(&input, &mut ctx(mode), |w: &&str| {
                seen.push(w.to_string());
                ControlFlow::<()>::Continue(())
            });
            assert_eq!(r.unwrap(), ControlFlow::Continue(n), "{mode:?}");
            assert_eq!(seen, want, "{mode:?}");
            let mut seen = Vec::new();
            let r = Tags::parse_doc_slice_each(input.as_bytes(), &mut ctx(mode), |w: &&str| {
                seen.push(w.to_string());
                ControlFlow::<()>::Continue(())
            });
            assert_eq!(r.unwrap(), ControlFlow::Continue(n), "{mode:?}");
            assert_eq!(seen, want, "{mode:?}");
        }
    }
}

/// An error after some entries: the in-memory parse diagnoses it in a
/// second pass, whose items `each` has seen; the reader shows them once.
#[test]
fn a_failing_parse_shows_each_text_once() {
    let (good, want) = entries(20);
    let bad = good.replace("k10=plain10;", "k10 plain10;");
    assert_ne!(bad, good);
    // The header and the entries before the broken one.
    let upto = want
        .iter()
        .position(|w| w == "w9 x9+q")
        .expect("entry 9 is there")
        + 1;
    for mode in MODES {
        let mut seen = Vec::new();
        let r = Tags::parse_doc_str_each(&bad, &mut ctx(mode), |w: &&str| {
            seen.push(w.to_string());
            ControlFlow::<()>::Continue(())
        });
        let e = r.unwrap_err();
        assert!(seen.starts_with(&want[..upto]), "{mode:?}: {seen:?}");
        for step in STEPS {
            let (r, got) = reader_each(&bad, step, mode, Reading::new(16, 4096));
            let r = r.unwrap_err();
            assert_eq!(r.offset, e.offset, "{mode:?} step {step}");
            assert_eq!(got, seen, "{mode:?} step {step}");
        }
    }
}

#[test]
fn held_items_kept_past_the_parse_view_their_text() {
    for n in [0, 1, 40] {
        let (input, want) = entries(n);
        for mode in MODES {
            for step in STEPS {
                let mut kept: Vec<Kept<Tags::doc_item>> = Vec::new();
                let mut seen = Vec::new();
                let r = Tags::parse_doc_reader_each_held(
                    Trickle(input.as_bytes(), step),
                    &mut ctx(mode),
                    ROOMY,
                    |w: &&str, hold| {
                        seen.push(w.to_string());
                        kept.push(hold.keep(*w));
                        ControlFlow::<()>::Continue(())
                    },
                );
                assert_eq!(r.unwrap(), ControlFlow::Continue(n), "{mode:?} step {step}");
                assert_eq!(seen, want, "{mode:?} step {step}");
                let late: Vec<String> = kept.iter().map(|k| k.get().to_string()).collect();
                assert_eq!(
                    late, want,
                    "{mode:?} step {step}: kept items read as they did"
                );
            }
        }
    }
}

/// One buffer to lend, and each kept item dropped once the next is kept:
/// the parse reads many buffers, so every one that items and texts held
/// came back to the pool.
#[test]
fn held_buffers_come_back_once_their_items_go() {
    let (input, want) = entries(300);
    for mode in MODES {
        let mut last: Option<Kept<Tags::doc_item>> = None;
        let mut seen = Vec::new();
        let r = Tags::parse_doc_reader_each_held(
            Trickle(input.as_bytes(), 1 << 20),
            &mut ctx(mode),
            Reading::new(32, 4096).with_buffers(1),
            |w: &&str, hold| {
                let k = hold.keep(*w);
                if let Some(prev) = last.replace(k) {
                    seen.push(prev.get().to_string());
                }
                ControlFlow::<()>::Continue(())
            },
        );
        assert_eq!(r.unwrap(), ControlFlow::Continue(300), "{mode:?}");
        seen.extend(last.take().map(|k| k.get().to_string()));
        assert_eq!(seen, want, "{mode:?}");
    }
}

/// What a thread that holds up to `hold` sent items at a time reads of
/// them, in order. Idle, it drops what it holds: the parse may be waiting
/// for it.
fn consume(rx: &mpsc::Receiver<Sent<Tags::doc_item>>, hold: usize) -> Vec<String> {
    let mut held = std::collections::VecDeque::new();
    let mut seen = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(k) => held.push_back(k),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                seen.extend(held.drain(..).map(|k| k.get().to_string()));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if held.len() > hold {
            let k = held.pop_front().expect("one is held");
            seen.push(k.get().to_string());
        }
    }
    seen.extend(held.drain(..).map(|k| k.get().to_string()));
    seen
}

/// Every item and emitted value sent to a thread that holds a few: the
/// parse waits for the buffers - and the texts beside them - to come back,
/// and the thread reads each as it was.
#[test]
fn sent_items_view_their_text_on_another_thread() {
    let (input, want) = entries(300);
    for mode in MODES {
        for buffers in [1, 2] {
            let (tx, rx) = mpsc::channel::<Sent<Tags::doc_item>>();
            let consumer = std::thread::spawn(move || consume(&rx, 3));
            let r = Tags::parse_doc_reader_each_held(
                Trickle(input.as_bytes(), 1 << 20),
                &mut ctx(mode),
                Reading::new(64, 4096).with_buffers(buffers),
                |w: &&str, h| {
                    tx.send(h.keep(*w).send()).expect("the consumer runs");
                    ControlFlow::<()>::Continue(())
                },
            );
            drop(tx);
            assert_eq!(r.unwrap(), ControlFlow::Continue(300), "{mode:?}");
            assert_eq!(consumer.join().unwrap(), want, "{mode:?} buffers {buffers}");
        }
    }
}

/// The entries that are not `_each` keep nothing: the text comes back, and
/// the grammar parses as it would without `shelve`.
#[test]
fn other_entries_get_the_text_back() {
    let (input, _) = entries(40);
    for mode in MODES {
        for step in STEPS {
            let r = Tags::parse_doc_reader(
                Trickle(input.as_bytes(), step),
                &mut ctx(mode),
                Reading::new(16, 4096),
            );
            assert_eq!(r.unwrap(), 40, "{mode:?} step {step}");
        }
        assert_eq!(Tags::parse_doc_str(&input, &mut ctx(mode)).unwrap(), 40);
    }
    // In memory, the item may outlive the parse: `shelve` gave the text
    // back, and the item is the key.
    let mut i = ParseInput {
        input: LocatingSlice::new("k1=a%20b;"),
        state: ctx(Diagnose::Off),
    };
    assert_eq!(Tags::parse_entry().parse_next(&mut i).unwrap(), "k1");
}

/// A grammar without a stream: the context itself gives the text back.
#[test]
fn a_grammar_without_a_stream_gets_the_text_back() {
    let mut i = ParseInput {
        input: LocatingSlice::new("abc;"),
        state: ctx(Diagnose::Off),
    };
    assert_eq!(
        Plain::parse_entry().parse_next(&mut i).unwrap(),
        ("abc", true)
    );
}
