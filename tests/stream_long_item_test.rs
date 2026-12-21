//! A long item read in short reads is parsed again a logarithmic number of
//! times, not once per read: a pipe hands over 64 KiB a read, and a step is
//! parsed again from its start after the reads it waited for. Parsed again
//! after each of them, an item of 32 MiB would be parsed 512 times, its
//! time growing with the square of its length.
//!
//! `Reading::read_on` turns that off for a source that sends a long item and
//! then waits for an answer: the item is then handed over before the stream
//! asks for what comes after it.

use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use winnow_grammar::rt::{AsyncRefill, Reading};
use winnow_grammar::{grammar, ParseContext};

static STARTS: AtomicUsize = AtomicUsize::new(0);
/// Lines parsed to their end; an attempt cut short by the end of what was
/// read does not get here.
static ENDS: AtomicUsize = AtomicUsize::new(0);
/// The counters are the grammar's, one for all tests: one parse at a time.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `data`, handed over at most `chunk` bytes a read, as a pipe does.
struct Pipe {
    data: Vec<u8>,
    at: usize,
    chunk: usize,
    reads: usize,
    /// Where the sender stops to wait for an answer: no read crosses it,
    /// and `asked_early` notes a read asked there before `ENDS` reached
    /// `ends`, the lines sent so far.
    pause: Option<(usize, usize)>,
    asked_early: bool,
}

impl AsyncRefill for Pipe {
    async fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        Read::read(self, buf)
    }
}

/// Polls `f` to its end: the pipe is always ready.
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut end = self.data.len();
        if let Some((at, ends)) = self.pause {
            if self.at < at {
                end = at;
            } else if self.at == at && ENDS.load(Ordering::Relaxed) < ends {
                self.asked_early = true;
            }
        }
        let n = buf.len().min(self.chunk).min(end - self.at);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        self.reads += 1;
        Ok(n)
    }
}

grammar! {
    grammar Long {
        #[stream(async)]
        pub LINES -> usize = s:fold(LINE, || 0usize, |a: usize, n: usize| a + n) -> { s }
        LINE -> usize = START w:until("\n") "\n" -> { ENDS.fetch_add(1, Ordering::Relaxed); w.len() }
        START -> () = "L" -> { STARTS.fetch_add(1, Ordering::Relaxed); }
    }
}

fn parse(long: usize, chunk: usize) -> (usize, usize) {
    let (starts, reads, _) = parse_with(long, chunk, Reading::new(1 << 20, 64 << 20), false, false);
    (starts, reads)
}

/// `Lab`, a line of `long` bytes and `Lc`, in reads of at most `chunk`
/// bytes; with `pause`, the sender waits after the long line. The lines
/// begun, the reads, and whether a read was asked past the pause before
/// the long line was parsed. `asynch`: through the async reader.
fn parse_with(
    long: usize,
    chunk: usize,
    reading: Reading,
    pause: bool,
    asynch: bool,
) -> (usize, usize, bool) {
    let mut data = Vec::with_capacity(long + 16);
    data.extend_from_slice(b"Lab\nL");
    data.resize(data.len() + long, b'x');
    data.extend_from_slice(b"\nLc\n");
    let pause = pause.then_some((5 + long + 1, 2));
    let mut pipe = Pipe {
        data,
        at: 0,
        chunk,
        reads: 0,
        pause,
        asked_early: false,
    };
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    STARTS.store(0, Ordering::Relaxed);
    ENDS.store(0, Ordering::Relaxed);
    let mut ctx = ParseContext::<()>::default();
    let n = if asynch {
        block_on(Long::parse_LINES_reader_async(&mut pipe, &mut ctx, reading)).unwrap()
    } else {
        Long::parse_LINES_reader(&mut pipe, &mut ctx, reading).unwrap()
    };
    assert_eq!(n, 2 + long + 1);
    (STARTS.load(Ordering::Relaxed), pipe.reads, pipe.asked_early)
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

/// The async reader reads on as the blocking one does.
#[test]
fn a_long_item_read_in_a_task_is_parsed_again_a_few_times() {
    let (starts, reads, _) = parse_with(
        32 << 20,
        64 << 10,
        Reading::new(1 << 20, 64 << 20),
        false,
        true,
    );
    assert!(starts < 48, "begun {starts} times over {reads} reads");
}

/// A sender that waits for an answer after a long item: reading on, the
/// stream asks for what comes after the item before it has parsed it - over
/// a connection it would wait for good. With `read_on` off it parses the
/// item first, and parses a long step again after every read, as before;
/// in a task as in a thread.
#[test]
fn without_read_on_a_long_item_is_parsed_before_the_stream_asks_for_more() {
    let long = 4 << 20;
    let reading = Reading::new(1 << 20, 64 << 20);
    for asynch in [false, true] {
        let (_, _, early) = parse_with(long, 64 << 10, reading, true, asynch);
        assert!(
            early,
            "async {asynch}: reading on asks past the pause first"
        );
        let off = reading.with_read_on(false);
        let (starts, reads, early) = parse_with(long, 64 << 10, off, true, asynch);
        assert!(
            !early,
            "async {asynch}: the item is parsed before more is asked"
        );
        assert!(
            starts > 48,
            "async {asynch}: begun {starts} times over {reads} reads"
        );
    }
}
