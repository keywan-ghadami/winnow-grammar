//! A long item read in short reads is parsed again a logarithmic number of
//! times, not once per read: a pipe hands over 64 KiB a read, and a step is
//! parsed again from its start after the reads it waited for. Parsed again
//! after each of them, an item of 32 MiB would be parsed 512 times, its
//! time growing with the square of its length.

use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use winnow_grammar::rt::Reading;
use winnow_grammar::{grammar, ParseContext};

static STARTS: AtomicUsize = AtomicUsize::new(0);

/// `data`, handed over at most `chunk` bytes a read, as a pipe does.
struct Pipe {
    data: Vec<u8>,
    at: usize,
    chunk: usize,
    reads: usize,
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.chunk).min(self.data.len() - self.at);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        self.reads += 1;
        Ok(n)
    }
}

grammar! {
    grammar Long {
        #[stream]
        pub LINES -> usize = s:fold(LINE, || 0usize, |a: usize, n: usize| a + n) -> { s }
        LINE -> usize = START w:until("\n") "\n" -> { w.len() }
        START -> () = "L" -> { STARTS.fetch_add(1, Ordering::Relaxed); }
    }
}

fn parse(long: usize, chunk: usize) -> (usize, usize) {
    let mut data = Vec::with_capacity(long + 16);
    data.extend_from_slice(b"Lab\nL");
    data.resize(data.len() + long, b'x');
    data.extend_from_slice(b"\nLc\n");
    let mut pipe = Pipe {
        data,
        at: 0,
        chunk,
        reads: 0,
    };
    STARTS.store(0, Ordering::Relaxed);
    let mut ctx = ParseContext::<()>::default();
    let n = Long::parse_LINES_reader(&mut pipe, &mut ctx, Reading::new(1 << 20, 64 << 20)).unwrap();
    assert_eq!(n, 2 + long + 1);
    (STARTS.load(Ordering::Relaxed), pipe.reads)
}

#[test]
fn a_long_item_in_short_reads_is_parsed_again_a_few_times() {
    let long = 32 << 20;
    let (starts, reads) = parse(long, 64 << 10);
    // 16 reads of 64 KiB fill the first block, read one at a time as a
    // short line is; then each parse waits for as much again as it spans.
    assert!(
        starts < 48,
        "an item of 32 MiB in reads of 64 KiB was begun {starts} times over {reads} reads"
    );
    eprintln!("32 MiB in reads of 64 KiB: begun {starts} times over {reads} reads");
    // The same item in one read a block is no worse.
    let (whole, _) = parse(long, usize::MAX);
    assert!(
        starts <= whole + 20,
        "{starts} in short reads, {whole} in long ones"
    );
}
