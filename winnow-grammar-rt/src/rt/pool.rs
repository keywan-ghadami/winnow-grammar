//! The buffers of a held parse (`parse_<rule>_reader_each_held`): items that
//! `each` keeps, with a hold on the buffer they view, and the pool those
//! buffers come from (ADR 29).
//!
//! **Nothing is copied for an item that is kept.** An item views the buffer
//! it was parsed from; keeping it ([`Hold::keep`]) takes one count on that
//! buffer and nothing else. The stream does not write into what a kept item
//! views: it reads on into the free end of the same buffer, and only when
//! that is full does it go on in another, copying into it what lies from the
//! start of the step it has not finished - the token the full buffer cut,
//! and nothing before it. What a diagnosis or an error's excerpt still needs
//! of the earlier buffer is read there, while the stream keeps it.
//!
//! **A pool that is all held waits, or fails where waiting is for good.**
//! The items kept may hold at most
//! [`Reading::buffers`](super::Reading::buffers) buffers the stream has done
//! reading; when the stream needs another then, it waits until one comes
//! back - from another thread, where a [`Sent`] item is dropped. A [`Kept`]
//! stays on the parsing thread, which cannot drop it while it waits: when
//! every buffer that could come back is held by one, the read fails with an
//! error that says so, and the parse with it.
//!
//! **Text an action makes lives beside the buffer** (ADR 30): an action of a
//! step puts it on the step's [`Shelf`] (`_state.shelve(text)`), in the
//! buffer's [`Texts`], and gets back a view with the window's lifetime. A
//! kept item that views it keeps it with the count it takes on the buffer;
//! it is freed when the buffer is, or reused in place.

use super::reader::{count_lines, room_for, Buffer, Lines, Reading};
use super::sync::{Arc, AtomicUsize, Condvar, Mutex, Ordering, Weak};
use std::cell::UnsafeCell;
use std::io::Read;
use std::marker::PhantomData;
use std::mem::ManuallyDrop;
use std::ptr::NonNull;
use std::sync::PoisonError;

/// **The type of a held parse's items, as a family over the lifetime of
/// the input they view** - what lets a kept item outlive the turn it was
/// parsed in. The generated `parse_<rule>_reader_each_held` comes with one
/// for its rule (`<rule>_item` in the grammar's module); `Of<'a>` is the
/// rule's item type.
///
/// `shorten` is the identity, written out so that the compiler checks the
/// item type is covariant in `'a`: a [`Kept`] stores its item as
/// `Of<'static>` and hands it out as `Of<'s>` for the borrow `'s` of the
/// `Kept`, which only a covariant type allows.
pub trait HeldItem: 'static {
    /// The item type, viewing input of lifetime `'a`.
    type Of<'a>;
    /// `item`, viewed as borrowing for `'s` only.
    fn shorten<'s>(item: &'s Self::Of<'static>) -> &'s Self::Of<'s>;
}

/// **A hold on the buffer of the turn**, handed to the `each` of a held
/// parse beside every item: [`Hold::keep`] turns the item, or anything of
/// its type that views the same input, into a [`Kept`] that outlives the
/// turn, and [`Kept::send`] into a [`Sent`] that crosses threads. The hold
/// itself is a borrow for the turn and takes no count; only `keep` does.
/// It stays on the parsing thread (neither `Send` nor `Sync`).
///
/// Items kept on the parsing thread hold buffers the stream cannot get
/// back while it waits: past [`Reading::buffers`](super::Reading::buffers)
/// of them the parse fails, with an error that says so. The bound,
/// exactly: the kept items may view at most `buffers` buffers besides the
/// one being read into, which a caller stays under by keeping only items
/// that began within `(buffers - 1) * block / 2` bytes before the item just
/// shown. Items sent to another thread may hold as many; the parse waits
/// for one of them to be dropped then.
pub struct Hold<'w, F: ?Sized> {
    /// `None` for values that view no buffer (`'w` is `'static` then).
    buf: Option<&'w Arc<Shared>>,
    /// Invariant in `'w`: a hold for one turn is never one for another.
    /// On the parsing thread only, where [`Shared::local`] is counted.
    _w: PhantomData<HoldMarker<'w, F>>,
}

/// What a [`Hold`] is variant in and where it lives.
type HoldMarker<'w, F> = (Invariant<'w>, fn() -> F, Local);

/// Neither `Send` nor `Sync`: what is counted in [`Shared::local`] stays on
/// the parsing thread.
type Local = *const ();

/// A type invariant in `'w`.
type Invariant<'w> = fn(&'w ()) -> &'w ();

impl<F: ?Sized> Clone for Hold<'_, F> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F: ?Sized> Copy for Hold<'_, F> {}

impl<'w, F: ?Sized> Hold<'w, F> {
    /// The hold of a step's items, from the shelf the stream gave the step.
    #[doc(hidden)]
    pub fn new(shelf: Shelf<'w>) -> Self {
        Hold {
            buf: Some(shelf.buf),
            _w: PhantomData,
        }
    }
}

impl<F: ?Sized> Hold<'static, F> {
    /// The hold of values that view no buffer: what an action between two
    /// steps emits, which lives as long as it likes.
    #[doc(hidden)]
    pub const fn owned() -> Self {
        Hold {
            buf: None,
            _w: PhantomData,
        }
    }
}

impl<'w, F: HeldItem + ?Sized> Hold<'w, F> {
    /// `item`, with a count on the buffer it views: kept as long as the
    /// [`Kept`] lives, or the [`Sent`] it becomes. Nothing is copied; the
    /// stream reads on into another buffer, or into the free end of this
    /// one, and never into what `item` views.
    pub fn keep(&self, item: F::Of<'w>) -> Kept<F> {
        let item = ManuallyDrop::new(item);
        // SAFETY: the same type but for the lifetime, so the same layout;
        // `item` is not used again (`ManuallyDrop`). What it views with `'w`
        // is the buffer `self.buf` holds: the stream hands out a `Hold<'w>`
        // only beside items it parsed from that buffer, with `'w` its view
        // of it, and `'w` is invariant, so no other value of this type is
        // `Of<'w>` but one built from them or with `'static` data. The
        // `Kept` keeps the buffer, which the stream does not write into or
        // free while it is counted; it hands the item out only as `Of<'s>`
        // for its own borrow (`HeldItem::shorten`).
        let item = unsafe { std::ptr::read((&*item as *const F::Of<'w>).cast::<F::Of<'static>>()) };
        if let Some(buf) = self.buf {
            buf.count_local(1);
        }
        Kept {
            item: ManuallyDrop::new(item),
            buf: self.buf.cloned(),
            _local: PhantomData,
        }
    }
}

impl<F: ?Sized> std::fmt::Debug for Hold<'_, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold")
            .field("counted", &self.buf.is_some())
            .finish()
    }
}

/// **An item of a held parse that outlives its turn**: the item and one
/// count on the buffer it views ([`Hold::keep`]), on the parsing thread
/// (neither `Send` nor `Sync`). Dropping the last count on a buffer gives
/// the buffer back to its pool.
///
/// While the stream waits for a buffer, the parsing thread cannot drop a
/// `Kept`: where every buffer that could come back is held by one, the
/// parse fails rather than wait for good. To hand an item to another
/// thread, [`Kept::send`] it.
pub struct Kept<F: HeldItem + ?Sized> {
    /// Dropped before `buf`, whose bytes it views.
    item: ManuallyDrop<F::Of<'static>>,
    /// Counted in [`Shared::local`] too.
    buf: Option<Arc<Shared>>,
    _local: PhantomData<Local>,
}

impl<F: HeldItem + ?Sized> Kept<F> {
    /// The item, viewing its buffer for as long as it is borrowed.
    pub fn get(&self) -> &F::Of<'_> {
        if let Some(buf) = &self.buf {
            buf.viewed();
        }
        F::shorten(&self.item)
    }

    /// The item and its count, to go to another thread: `Send` where the
    /// item type is. What goes is the item and the count, no copy of what
    /// it views; while it lives elsewhere, the stream waits for its buffer
    /// rather than fail.
    pub fn send(self) -> Sent<F> {
        let this = ManuallyDrop::new(self);
        if let Some(buf) = &this.buf {
            buf.count_local(-1);
        }
        // SAFETY: both fields are moved out once, and `this` is not dropped
        // (`ManuallyDrop`), so neither is dropped twice.
        let (item, buf) = unsafe { (std::ptr::read(&this.item), std::ptr::read(&this.buf)) };
        Sent { item, buf }
    }
}

impl<F: HeldItem + ?Sized> Drop for Kept<F> {
    fn drop(&mut self) {
        // SAFETY: dropped once, here; `buf`, dropped after, keeps what it
        // views until then.
        unsafe { ManuallyDrop::drop(&mut self.item) }
        if let Some(buf) = &self.buf {
            buf.count_local(-1);
        }
    }
}

/// **A kept item on its way to, or in, another thread** ([`Kept::send`]):
/// the item and one count on the buffer it views, `Send` and `Sync` where
/// the item type is. Dropping the last count on a buffer gives the buffer
/// back to its pool, and the stream waiting for one goes on.
pub struct Sent<F: HeldItem + ?Sized> {
    /// Dropped before `buf`, whose bytes it views.
    item: ManuallyDrop<F::Of<'static>>,
    /// Held for its count on the buffer the item views.
    buf: Option<Arc<Shared>>,
}

impl<F: HeldItem + ?Sized> Sent<F> {
    /// The item, viewing its buffer for as long as it is borrowed.
    pub fn get(&self) -> &F::Of<'_> {
        if let Some(buf) = &self.buf {
            buf.viewed();
        }
        F::shorten(&self.item)
    }
}

impl<F: HeldItem + ?Sized> Drop for Sent<F> {
    fn drop(&mut self) {
        // SAFETY: dropped once, here; `buf`, dropped after, keeps what it
        // views until then.
        unsafe { ManuallyDrop::drop(&mut self.item) }
    }
}

impl<F: HeldItem + ?Sized> std::fmt::Debug for Sent<F>
where
    for<'s> F::Of<'s>: std::fmt::Debug,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Sent").field(self.get()).finish()
    }
}

impl<F: HeldItem + ?Sized> std::fmt::Debug for Kept<F>
where
    for<'s> F::Of<'s>: std::fmt::Debug,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Kept").field(self.get()).finish()
    }
}

/// **The buffer a held parse's step reads, for the [`Hold`] of its
/// items**: handed to the step beside its window, with the window's
/// lifetime, which it is invariant in. Only the pool makes one, so a `Hold`
/// made from it is a hold on what the window views
/// (`rt::Buffer::Shelf`; the one buffer of every other entry hands out
/// `()`).
///
/// An action's text goes on it too (`_state.shelve(text)`, ADR 30), into
/// the buffer's [`Texts`]. It stays on the parsing thread (neither `Send`
/// nor `Sync`): only that thread puts text there.
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct Shelf<'w> {
    buf: &'w Arc<Shared>,
    _w: PhantomData<(Invariant<'w>, Local)>,
}

impl<'w> Shelf<'w> {
    fn of(buf: &'w Arc<Shared>) -> Self {
        Shelf {
            buf,
            _w: PhantomData,
        }
    }
}

impl<'w> crate::Shelves<'w> for Shelf<'w> {
    /// Beside the buffer the step reads: freed with it, so a [`Kept`] item
    /// that views it keeps it with the one count it takes on the buffer.
    #[inline]
    fn shelve(&mut self, text: String) -> Result<&'w str, String> {
        let buf: &'w Shared = self.buf;
        Ok(buf.texts.put(text))
    }
}

/// **Text the actions of a step made, beside the input the step reads**
/// (ADR 30): put there by `_state.shelve(text)` and viewed for as long as
/// the store is borrowed - the window's lifetime, where the stream lends it
/// with the window. Append-only: a text put is never moved or written, so
/// the views of earlier puts stay valid while later ones arrive; all of it
/// goes at once, where the store is held alone ([`Texts::clear`]) or
/// dropped. In a held parse it is a field of each pool buffer; for every
/// other `_each` entry the stream's one store ([`super::Shelved`]).
///
/// Neither `Sync` nor, through `&Texts`, `Send`: one thread puts.
#[doc(hidden)]
#[derive(Default)]
pub struct Texts {
    held: UnsafeCell<Vec<String>>,
    /// Under `loom`, the puts, the clearing and the drop as accesses the
    /// model checks, on whatever thread they happen.
    #[cfg(loom)]
    access: ::loom::cell::UnsafeCell<()>,
}

impl Texts {
    /// `text`, kept here until the store is cleared or dropped; a view of it
    /// for as long as `self` is borrowed.
    #[inline]
    pub fn put(&self, text: String) -> &str {
        if text.is_empty() {
            return "";
        }
        #[cfg(loom)]
        let _put = self.access.get_mut();
        // SAFETY: `held` is reached through `&self` only here, and no
        // reference into the `Vec` itself outlives this call: what is handed
        // out views the heap bytes of a `String`, which do not move when the
        // `Vec` moves its elements, and are not written or freed until
        // `clear` or `drop` - both of which take `self` alone, so no view
        // borrowed from `&self` is alive then. No other thread reaches it:
        // `Texts` is not `Sync`, and the pool's buffers, which are, put text
        // only from the parsing thread (`Shelf` stays there).
        unsafe {
            let held = &mut *self.held.get();
            held.push(text);
            let s: &str = held.last().map_or("", String::as_str);
            let s: *const str = s;
            &*s
        }
    }

    /// Frees all that was put.
    #[inline]
    pub(crate) fn clear(&mut self) {
        #[cfg(loom)]
        self.access.with_mut(|_| ());
        let held = self.held.get_mut();
        if !held.is_empty() {
            held.clear();
        }
    }

    /// How many texts are kept.
    #[cfg(test)]
    pub(crate) fn len(&mut self) -> usize {
        self.held.get_mut().len()
    }
}

/// Under `loom` the texts' going is an access the model checks: on
/// whatever thread drops the last count on a buffer, after every put.
#[cfg(loom)]
impl Drop for Texts {
    fn drop(&mut self) {
        self.access.with_mut(|_| ());
    }
}

impl std::fmt::Debug for Texts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Texts").finish_non_exhaustive()
    }
}

impl<'w> crate::Shelves<'w> for &'w Texts {
    #[inline]
    fn shelve(&mut self, text: String) -> Result<&'w str, String> {
        let texts: &'w Texts = self;
        Ok(texts.put(text))
    }
}

/// Where a pool's buffers go when no one holds them, and where the stream
/// waits for one.
struct Home {
    /// Each with its capacity, the size it was made at, and its length the
    /// bytes of it that were ever written: zeroed or read into.
    free: Mutex<Vec<Vec<u8>>>,
    ready: Condvar,
}

impl Home {
    /// The home of a pool of up to `buffers` buffers. Its list has room, made
    /// with the pool, for as many as a pool holds by default
    /// ([`Reading::default`]), so that giving one back during the parse does
    /// not allocate; a pool allowed more grows it only when it has more.
    fn new(buffers: usize) -> Self {
        Home {
            free: Mutex::new(Vec::with_capacity(buffers.min(Reading::default().buffers))),
            ready: Condvar::new(),
        }
    }

    fn give(&self, buf: Vec<u8>) {
        self.free
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(buf);
        self.ready.notify_all();
    }
}

/// **One buffer of a pool**, counted by the `Arc` it is in: the stream's,
/// and one per [`Kept`] or [`Sent`] item that views it. Its bytes are
/// written only past what the stream has read into it, which no item
/// views, or while no one else counts it. When the last count goes, it
/// goes back to its pool.
pub(crate) struct Shared {
    ptr: NonNull<u8>,
    cap: usize,
    /// `[..init]` is initialised: read into, or zeroed for a read. Moved on
    /// by the stream only, past what it has read ([`Shared::zero_to`]).
    init: AtomicUsize,
    home: Arc<Home>,
    /// The [`Kept`] items that view it: on the parsing thread, so it does
    /// not come back while that thread waits. Written there only - by
    /// [`Hold::keep`] and a `Kept`, neither of which leaves it - so a load
    /// and a store suffice.
    local: AtomicUsize,
    /// What the actions of the steps that read it shelved (ADR 30): freed
    /// with the last count, or where the stream reuses it in place.
    texts: Texts,
    /// Under `loom`, what items read of the bytes and where they are written
    /// over or go, as accesses the model checks ([`Shared::viewed`]).
    #[cfg(loom)]
    seen: ::loom::cell::UnsafeCell<()>,
}

// SAFETY: `Shared` owns its allocation like a `Vec<u8>`. The stream
// writes into it only past what has been read, which no other thread
// views (`Pool::read_from`), or with `Arc::get_mut`, when no other thread
// holds it; every other access reads bytes no one writes any more. Its
// `texts` are put only from the parsing thread (`Shelf` is neither `Send`
// nor `Sync`) and cleared only by whoever holds it alone (`Arc::get_mut`,
// `drop`); another thread reads only the bytes of a text, never written
// after it was put.
unsafe impl Send for Shared {}
// SAFETY: as for `Send`.
unsafe impl Sync for Shared {}

impl Shared {
    fn new(buf: Vec<u8>, home: Arc<Home>) -> Self {
        let mut buf = ManuallyDrop::new(buf);
        let (cap, init) = (buf.capacity(), buf.len());
        let ptr = NonNull::new(buf.as_mut_ptr()).expect("a Vec is not null");
        Shared {
            ptr,
            cap,
            init: AtomicUsize::new(init),
            home,
            local: AtomicUsize::new(0),
            texts: Texts::default(),
            #[cfg(loom)]
            seen: ::loom::cell::UnsafeCell::new(()),
        }
    }

    /// An item reads the bytes it views. Nothing but under `loom`, whose
    /// model checks that this happens before they are written over or go
    /// ([`Shared::overwritten`]), on whatever thread.
    #[inline(always)]
    fn viewed(&self) {
        #[cfg(loom)]
        self.seen.with(|_| ());
    }

    /// What has been read into the buffer is written over, or the buffer
    /// goes: only where no one else counts it. Nothing but under `loom`.
    #[inline(always)]
    fn overwritten(&self) {
        #[cfg(loom)]
        self.seen.with_mut(|_| ());
    }

    /// `by` more, or fewer, [`Kept`] items view it. On the parsing thread
    /// only ([`Shared::local`]).
    fn count_local(&self, by: isize) {
        let n = self.local.load(Ordering::Relaxed);
        self.local
            .store(n.wrapping_add_signed(by), Ordering::Relaxed);
    }

    /// How much of it is initialised.
    #[inline]
    fn init(&self) -> usize {
        self.init.load(Ordering::Relaxed)
    }

    /// `[..len]`, of what has been read into it: initialised, since a read
    /// is handed only room that is ([`Pool::zeroed`]).
    fn bytes(&self, len: usize) -> &[u8] {
        assert!(len <= self.cap);
        debug_assert!(len <= self.init());
        // SAFETY: within the allocation, and initialised: `len` is no more
        // than has been read; no one writes into what has been read.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), len) }
    }

    /// Initialises `[..end]`: zeroes what of it is not yet.
    ///
    /// # Safety
    ///
    /// The stream's only, and no one may view `[from..end]`: past what it has
    /// read into the buffer, which is all that steps and kept items view.
    unsafe fn zero_to(&self, end: usize) {
        let init = self.init();
        if end > init {
            assert!(end <= self.cap);
            // SAFETY: within the allocation; the caller rules out any other
            // view, and any other writer.
            unsafe { std::ptr::write_bytes(self.ptr.as_ptr().add(init), 0, end - init) };
            self.init.store(end, Ordering::Relaxed);
        }
    }

    /// `[from..from + len]` to write into: past what has been read, and
    /// initialised ([`Shared::zero_to`]).
    ///
    /// # Safety
    ///
    /// No one may view these bytes while the slice lives: they lie past what
    /// the stream has read into the buffer, which is all that steps and kept
    /// items view. They are initialised: the caller zeroed them
    /// ([`Pool::zeroed`]).
    #[allow(clippy::mut_from_ref)]
    unsafe fn room(&self, from: usize, len: usize) -> &mut [u8] {
        assert!(from + len <= self.cap);
        debug_assert!(from + len <= self.init());
        // SAFETY: within the allocation; the caller rules out any other
        // view, and has initialised it.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr().add(from), len) }
    }

    /// The allocation, taken out; `self` keeps none.
    fn take(&mut self) -> Vec<u8> {
        let cap = std::mem::replace(&mut self.cap, 0);
        let init = self.init.swap(0, Ordering::Relaxed);
        let ptr = std::mem::replace(&mut self.ptr, NonNull::dangling());
        // SAFETY: made from a `Vec<u8>` of capacity `cap` whose first `init`
        // bytes are initialised, taken back once: `self` holds an empty
        // allocation from here on.
        unsafe { Vec::from_raw_parts(ptr.as_ptr(), init, cap) }
    }

    /// Its allocation replaced by `buf`. Only where no one else counts it
    /// (`Arc::get_mut`); the old one is freed, not given back.
    fn replace(&mut self, buf: Vec<u8>) {
        drop(self.take());
        let mut buf = ManuallyDrop::new(buf);
        self.cap = buf.capacity();
        self.init.store(buf.len(), Ordering::Relaxed);
        self.ptr = NonNull::new(buf.as_mut_ptr()).expect("a Vec is not null");
    }
}

/// Room for `cap` bytes that begins with `rest`: written once. The room
/// after it is zeroed only as reads are handed it ([`Pool::zeroed`]) -
/// unless `read`, what the stream has read, is so much already that the
/// room a read is given is the whole buffer ([`room_for`]): then it is
/// zeroed here, at once, and no read has to ask for it.
fn fresh(rest: &[u8], cap: usize, read: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(cap);
    v.extend_from_slice(rest);
    if read.saturating_mul(super::reader::ROOM_GROWTH) >= cap {
        v.resize(cap, 0);
    }
    v
}

impl Drop for Shared {
    fn drop(&mut self) {
        if self.cap > 0 {
            self.overwritten();
            let buf = self.take();
            self.home.give(buf);
        }
    }
}

/// A buffer the stream reads, or has read, with where it lies.
struct Seg {
    buf: Arc<Shared>,
    /// The position of its first byte.
    start: usize,
    /// How much has been read into it.
    filled: usize,
    /// Where a step could see up to when the stream left it.
    visible: usize,
}

impl Seg {
    fn bytes(&self) -> &[u8] {
        self.buf.bytes(self.filled)
    }

    fn end(&self) -> usize {
        self.start + self.filled
    }
}

/// **The buffers of a held parse** (`rt::stream::Stream`'s `B` for
/// `parse_<rule>_reader_each_held`): the one read into, those read before
/// that the stream still needs, and a pool to take the next from. See the
/// module documentation.
#[doc(hidden)]
pub struct Pool {
    cur: Seg,
    /// Buffers read before, still needed, oldest first. Each is needed from
    /// its start up to the next one's start; the bytes after that are in
    /// the next one too, copied there when the stream went on.
    behind: Vec<Seg>,
    home: Arc<Home>,
    /// Buffers the stream has let go while items held them: the ones that
    /// may come back. Those back already, or freed, no longer upgrade.
    out: Vec<Weak<Shared>>,
    /// Buffers made, wherever they are now.
    allocated: usize,
    /// [`Reading::buffers`].
    buffers: usize,
    /// The stream's offset of position 0.
    dropped: usize,
    /// `\n` before it.
    lines: usize,
    /// The stream's offset where the line position 0 is on begins.
    line_start: usize,
    /// The last read returned less than it was asked.
    short: bool,
    /// How far [`Pool::droppable`] has looked for a `\n`, and the last one
    /// it found before that, as in `Buf`: a long line costs one pass.
    scanned: usize,
    newline: Option<usize>,
    /// The errors say byte offsets ([`ParseContext::positions`]
    /// `Offsets`): no line is counted.
    ///
    /// [`ParseContext::positions`]: crate::ParseContext::positions
    skip_lines: bool,
}

impl Pool {
    fn held(&self) -> bool {
        Arc::strong_count(&self.cur.buf) > 1
    }

    /// The segments, oldest first, each with where the part it alone is
    /// needed for ends.
    fn parts(&self) -> impl DoubleEndedIterator<Item = (&Seg, usize)> + '_ {
        let n = self.behind.len();
        (0..=n).map(move |i| {
            if i < n {
                let end = self.behind.get(i + 1).map_or(self.cur.start, |s| s.start);
                (&self.behind[i], end)
            } else {
                (&self.cur, self.cur.end())
            }
        })
    }

    /// The segment the bytes at `start` are read from: the latest that
    /// holds them.
    fn seg_of(&self, start: usize) -> &Seg {
        if start >= self.cur.start {
            return &self.cur;
        }
        self.parts()
            .find(|(_, end)| start < *end)
            .map(|(s, _)| s)
            .expect("a position before the buffer read into is in one kept")
    }

    /// Counts the lines of `gone`, the bytes from position `at` on, which
    /// are dropped.
    fn count_dropped(&mut self, gone: (usize, Option<usize>), at: usize) {
        self.lines += gone.0;
        if let Some(i) = gone.1 {
            self.line_start = self.dropped + at + i + 1;
        }
    }

    /// The buffers behind whose part lies before `keep` go, their lines
    /// counted.
    fn drop_behind(&mut self, keep: usize) {
        let gone = self
            .parts()
            .take(self.behind.len())
            .take_while(|(_, end)| *end <= keep)
            .count();
        for i in 0..gone {
            let end = self.parts().nth(i).map_or(0, |(_, end)| end);
            let seg = &self.behind[i];
            let part = &seg.bytes()[..end - seg.start];
            let lines = if self.skip_lines {
                0
            } else {
                count_lines(part)
            };
            let counted = (lines, memchr::memrchr(b'\n', part));
            let at = seg.start;
            self.count_dropped(counted, at);
        }
        for seg in self.behind.drain(..gone) {
            Self::let_go(&mut self.out, seg.buf);
        }
    }

    /// The stream is done with `buf`: where items still hold it, it is
    /// among those that may come back.
    fn let_go(out: &mut Vec<Weak<Shared>>, buf: Arc<Shared>) {
        if Arc::strong_count(&buf) > 1 {
            out.retain(|b| b.strong_count() > 0);
            out.push(Arc::downgrade(&buf));
        }
    }

    /// No buffer can come back while the parsing thread waits: each one the
    /// pool made besides the stream's is held by a [`Kept`] there (ADR 29
    /// §4). Counted, not looked for: a buffer whose last item another thread
    /// just dropped no longer upgrades, yet is on its way home.
    fn stuck(&mut self) -> bool {
        self.out.retain(|b| b.strong_count() > 0);
        // Only this thread makes a buffer local, so this count holds while
        // it waits; an upgraded buffer may still go home meanwhile.
        let kept = self
            .out
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|b| b.local.load(Ordering::Relaxed) > 0)
            .count();
        self.allocated - 1 - self.behind.len() == kept
    }

    /// Room for a read of `n` bytes in the buffer read into: what room is
    /// left - if it is enough for half the read, or the end may be next -
    /// or else the buffer the stream goes on in ([`Pool::go_on`]).
    fn make_room(
        &mut self,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<()> {
        let room = self.cur.buf.cap - self.cur.filled;
        if room >= n || (room > 0 && (self.short || room * 2 >= n)) {
            return Ok(());
        }
        self.go_on(n, keep, pos, visible)
    }

    /// How much of a read of up to `n` bytes the buffer read into has room
    /// for, the room zeroed where it is not yet initialised: as much as is,
    /// or else what [`room_for`] gives, so that a short input zeroes a few
    /// KiB, not the buffer's capacity. Inline, since each read asks and
    /// almost every one finds its room zeroed ([`Pool::zero_more`] zeroes).
    #[inline(always)]
    fn zeroed(&mut self, n: usize) -> usize {
        let filled = self.cur.filled;
        let m = n.min(self.cur.buf.cap - filled);
        if filled + m <= self.cur.buf.init() {
            return m;
        }
        self.zero_more(m)
    }

    /// [`Pool::zeroed`] where the room of a read of `m` bytes is not all
    /// initialised. It zeroes what [`room_for`] gives for the whole buffer,
    /// not for this read alone, so that the reads that follow in the same
    /// buffer find their room zeroed.
    #[cold]
    #[inline(never)]
    fn zero_more(&mut self, m: usize) -> usize {
        let filled = self.cur.filled;
        let init = self.cur.buf.init() - filled;
        let read = self.dropped + self.cur.start + filled;
        let zero = room_for(self.cur.buf.cap - filled, filled, read).max(init);
        // SAFETY: past what has been read, which is all anyone views; only
        // the stream reads into the buffer.
        unsafe { self.cur.buf.zero_to(filled + zero) };
        m.min(zero)
    }

    /// Goes on with what lies from `pos` on - the start of the step not
    /// finished - at the start of a buffer: copied there once, and nothing
    /// before it. Where the buffer read into is needed no more before `pos`
    /// and no item holds it, that is the same buffer, or a larger one in its
    /// place; else one from the pool, and the buffer left stays with the
    /// stream while it needs what lies before `pos` (`keep`), and with the
    /// items that hold it. Fails where none can be had ([`Pool::take_buffer`]).
    fn go_on(&mut self, n: usize, keep: usize, pos: usize, visible: usize) -> std::io::Result<()> {
        let from = pos - self.cur.start;
        let rest = self.cur.filled - from;
        let need = rest + n;
        let old_cap = self.cur.buf.cap;
        // Room for two reads, so that the read after a full one leaves room
        // for a step's probe ([`Buffer::reserve`]) and needs no change.
        let cap = if need <= old_cap {
            old_cap
        } else {
            need.max(old_cap * 2).max(2 * n)
        };
        #[cfg(test)]
        super::reader::copied::add(rest);
        let keep_old = keep < pos;
        self.drop_behind(keep);
        if !keep_old {
            // Nothing before `pos` is needed: it goes, counted as it goes.
            let part = &self.cur.bytes()[..from];
            let lines = if self.skip_lines {
                0
            } else {
                count_lines(part)
            };
            let counted = (lines, memchr::memrchr(b'\n', part));
            let at = self.cur.start;
            self.count_dropped(counted, at);
        }
        if !keep_old && !self.held() {
            let filled = self.cur.filled;
            let buf = Arc::get_mut(&mut self.cur.buf).expect("a buffer no item holds");
            // No item holds it, and no step views it: what was shelved for
            // the steps that read it before goes (ADR 30).
            buf.texts.clear();
            buf.overwritten();
            if cap == old_cap {
                // SAFETY: no one else holds the buffer; both ranges lie
                // within what has been read.
                unsafe { std::ptr::copy(buf.ptr.as_ptr().add(from), buf.ptr.as_ptr(), rest) };
            } else {
                if old_cap == 0 {
                    self.allocated += 1;
                }
                let next = fresh(&buf.bytes(filled)[from..], cap, self.dropped + pos);
                buf.replace(next);
            }
            self.cur.start = pos;
            self.cur.filled = rest;
            return Ok(());
        }
        let behind = self.behind.len() + usize::from(keep_old);
        let got = self.take_buffer(behind)?;
        let from_old = &self.cur.bytes()[from..];
        let next = if got.capacity() >= cap {
            // What of it was zeroed or read into before stays initialised.
            let mut got = got;
            if got.len() >= rest {
                got[..rest].copy_from_slice(from_old);
            } else {
                got.clear();
                got.extend_from_slice(from_old);
            }
            got
        } else {
            fresh(from_old, cap, self.dropped + pos)
        };
        let next = Seg {
            buf: Arc::new(Shared::new(next, Arc::clone(&self.home))),
            start: pos,
            filled: rest,
            visible: 0,
        };
        let old = std::mem::replace(&mut self.cur, next);
        if keep_old {
            self.behind.push(Seg { visible, ..old });
        } else {
            Self::let_go(&mut self.out, old.buf);
        }
        Ok(())
    }

    /// A buffer of the pool no one holds: one given back, or a new one (empty,
    /// to be made at its size) while the items hold no more than `buffers`
    /// that the stream has done with - or else the wait for one to come
    /// back, from another thread. Where none can ([`Pool::stuck`]), an
    /// error instead of the wait. `behind` is how many the stream keeps
    /// besides the one it goes on in.
    fn take_buffer(&mut self, behind: usize) -> std::io::Result<Vec<u8>> {
        loop {
            let free = self.home.free.lock();
            let mut free = free.unwrap_or_else(PoisonError::into_inner);
            if let Some(buf) = free.pop() {
                return Ok(buf);
            }
            // Made: the one read into, those the stream keeps behind, and
            // those only the items hold - the rest, once the stream goes on.
            if self.allocated - behind <= self.buffers {
                self.allocated += 1;
                return Ok(Vec::new());
            }
            drop(free);
            // Only this thread makes a buffer stuck (`Hold::keep`); one that
            // can come back goes on being one until it does.
            if self.stuck() {
                return Err(std::io::Error::other(format!(
                    "no buffer to read into: the items kept on the parsing thread hold \
                     all {} that the pool lends (`Reading::buffers`); keep fewer, send \
                     them to another thread (`Kept::send`), or lend more",
                    self.buffers
                )));
            }
            let free = self.home.free.lock();
            let free = free.unwrap_or_else(PoisonError::into_inner);
            if free.is_empty() {
                drop(self.home.ready.wait(free));
            }
        }
    }
}

impl Buffer for Pool {
    type Hole = ();

    fn with(reading: &Reading, positions: crate::Positions) -> Self {
        let buffers = reading.buffers.max(1);
        let home = Arc::new(Home::new(buffers));
        Pool {
            cur: Seg {
                buf: Arc::new(Shared::new(Vec::new(), Arc::clone(&home))),
                start: 0,
                filled: 0,
                visible: 0,
            },
            behind: Vec::new(),
            home,
            out: Vec::new(),
            allocated: 0,
            buffers,
            dropped: 0,
            lines: 0,
            line_start: 0,
            short: false,
            scanned: 0,
            newline: None,
            skip_lines: !positions.counts_lines(),
        }
    }

    fn end(&self) -> usize {
        self.cur.end()
    }

    fn window(&self, start: usize, end: usize) -> (&[u8], bool) {
        let seg = self.seg_of(start);
        if std::ptr::eq(seg, &self.cur) {
            (&seg.bytes()[start - seg.start..end - seg.start], true)
        } else {
            (
                &seg.bytes()[start - seg.start..seg.visible - seg.start],
                false,
            )
        }
    }

    type Shelf<'w> = Shelf<'w>;

    fn shelf(&self, start: usize) -> Shelf<'_> {
        Shelf::of(&self.seg_of(start).buf)
    }

    fn droppable(&mut self, k: usize, limit: usize) -> usize {
        // Only bytes still kept count: a `\n` found in what went since is
        // no longer there to begin the line.
        let first = self.behind.first().map_or(self.cur.start, |s| s.start);
        let found = if k >= self.scanned {
            let from = self.scanned.max(first);
            let at = self.behind.partition_point(|s| s.start <= from);
            let n = self.behind.len();
            for i in at.saturating_sub(1)..=n {
                let (seg, end) = if i < n {
                    let end = self.behind.get(i + 1).map_or(self.cur.start, |s| s.start);
                    (&self.behind[i], end)
                } else {
                    (&self.cur, self.cur.end())
                };
                let (lo, hi) = (from.max(seg.start), end.min(k));
                if lo < hi {
                    if let Some(i) =
                        memchr::memrchr(b'\n', &seg.bytes()[lo - seg.start..hi - seg.start])
                    {
                        self.newline = Some(lo + i);
                    }
                }
            }
            self.scanned = k;
            self.newline
        } else {
            match self.newline {
                Some(i) if i < k => Some(i),
                _ => self.parts().rev().find_map(|(seg, end)| {
                    let hi = end.min(k);
                    (hi > seg.start)
                        .then(|| memchr::memrchr(b'\n', &seg.bytes()[..hi - seg.start]))
                        .flatten()
                        .map(|i| seg.start + i)
                }),
            }
        };
        let newline = found.filter(|&i| i >= first);
        match newline {
            Some(i) if k - (i + 1) <= limit => i + 1,
            Some(_) => k,
            None if self.line_start == self.dropped && k <= limit => 0,
            None => k,
        }
    }

    fn reclaim(&mut self, keep: usize, _: usize, _: impl FnOnce() -> bool) -> usize {
        self.drop_behind(keep);
        // What lies before the oldest buffer kept is gone; the buffer read
        // into is never moved within here (`Pool::go_on` does that, for
        // what the stream needs of it only).
        let shift = self.behind.first().map_or(self.cur.start, |s| s.start);
        if shift > 0 {
            self.dropped += shift;
            self.scanned = self.scanned.saturating_sub(shift);
            self.newline = self.newline.and_then(|i| i.checked_sub(shift));
            for seg in &mut self.behind {
                seg.start -= shift;
                seg.visible -= shift;
            }
            self.cur.start -= shift;
        }
        shift
    }

    // Inline: a read is a few lines past `make_room`, and the stream
    // calls it once per read.
    #[inline]
    fn read_from(
        &mut self,
        reader: &mut impl Read,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<usize> {
        let n = n.max(1);
        self.make_room(n, keep, pos, visible)?;
        let m = self.zeroed(n);
        let filled = self.cur.filled;
        // SAFETY: past what has been read, which is all anyone views.
        let room = unsafe { self.cur.buf.room(filled, m) };
        let got = reader.read(room)?;
        // A reader that claims more than its room would have the stream
        // view bytes never read into, past what is initialised.
        assert!(got <= m, "a read of {m} bytes returned {got}");
        self.short = got < m;
        self.cur.filled += got;
        Ok(got)
    }

    fn room(
        &mut self,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<&mut [u8]> {
        let n = n.max(1);
        self.make_room(n, keep, pos, visible)?;
        let m = self.zeroed(n);
        let filled = self.cur.filled;
        // SAFETY: past what has been read, which is all anyone views; the
        // room borrows the pool, so nothing reads into it but the caller.
        Ok(unsafe { self.cur.buf.room(filled, m) })
    }

    fn reserve(
        &mut self,
        n: usize,
        keep: usize,
        pos: usize,
        visible: usize,
    ) -> std::io::Result<()> {
        if self.cur.filled == self.cur.buf.cap {
            self.make_room(n.max(1), keep, pos, visible)?;
        }
        Ok(())
    }

    fn split_window(&mut self, start: usize, end: usize) -> (&[u8], &mut [u8], Shelf<'_>) {
        let m = self.zeroed(usize::MAX);
        let seg = &self.cur;
        let read = &seg.bytes()[start - seg.start..end - seg.start];
        // SAFETY: past what has been read, which is all anyone views - the
        // window `read` among them.
        let room = unsafe { seg.buf.room(seg.filled, m) };
        (read, room, Shelf::of(&seg.buf))
    }

    fn extend_read(&mut self, got: usize, asked: usize) {
        self.short = got < asked;
        assert!(
            self.cur.filled + got <= self.cur.buf.init(),
            "read past the room"
        );
        self.cur.filled += got;
    }

    fn excerpt(&self, offset: usize) -> Option<crate::error::Excerpt> {
        // An error's way out: the kept bytes are put together once.
        self.lines_of(&self.kept()).excerpt(offset)
    }

    fn place(&self, start: usize) -> super::Place {
        super::Place::at(self.lines_of(&self.kept()), start, None)
    }
}

impl Pool {
    /// The kept bytes, in one piece.
    fn kept(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (seg, end) in self.parts() {
            bytes.extend_from_slice(&seg.bytes()[..end - seg.start]);
        }
        bytes
    }

    fn lines_of<'b>(&self, bytes: &'b [u8]) -> Lines<'b> {
        Lines {
            bytes,
            dropped: self.dropped,
            lines: self.lines,
            line_start: self.line_start,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::reader::copied;
    use super::*;
    use crate::{grammar, Diagnose, ParseContext};
    use std::io::Cursor;
    use std::ops::ControlFlow;
    use std::sync::atomic::AtomicBool;

    grammar! {
        grammar Held {
            #[stream(each)]
            pub doc -> usize = n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) -> { n }
            entry -> &'a str = k:raw_ident ";" -> { k }
        }
    }

    grammar! {
        grammar Shelving {
            // Each entry shelves its key doubled and emits both halves,
            // two views of one text, before the item: the whole of it.
            #[stream(each)]
            pub doc -> usize = n:fold(entry, || 0usize, |n: usize, _e: &str| n + 1) -> { n }
            entry -> &'a str = k:raw_ident ";" -> {
                match _state.shelve(format!("{k}{k}")) {
                    Ok(t) => {
                        _state.emit(&t[..k.len()]);
                        _state.emit(&t[k.len()..]);
                        t
                    }
                    Err(_) => k,
                }
            }
        }
    }

    const MODES: [Diagnose; 4] = [
        Diagnose::Off,
        Diagnose::Replay,
        Diagnose::ReplayInPlace,
        Diagnose::Eager,
    ];

    /// `n` entries of 7 bytes or less, a line of ten each - or no line at
    /// all.
    /// Entries for the tests that measure copies: fewer under Miri, which
    /// checks the same paths a hundred times slower.
    const ENTRIES: usize = if cfg!(miri) { 400 } else { 20_000 };

    fn entries(n: usize, lines: bool) -> String {
        let mut s = String::new();
        for i in 0..n {
            s.push_str(&format!("w{} ;", i % 1000));
            s.push(if lines && i % 10 == 9 { '\n' } else { ' ' });
        }
        s
    }

    /// The longest step: an entry with the space before and after it, what
    /// a buffer change may copy at most.
    const STEP: usize = 8;

    /// A held parse of `input` in blocks of `block`, keeping the first item
    /// for good, or every item, or none; the bytes copied and the buffer
    /// changes that copied them.
    fn copies(input: &str, mode: Diagnose, block: usize, keep: Keep) -> (usize, usize) {
        let mut first = None;
        let mut all = Vec::new();
        let reading = Reading::new(block, 1 << 24).with_buffers(1 << 20);
        copied::take();
        let r = Held::parse_doc_reader_each_held(
            Cursor::new(input.as_bytes()),
            &mut ParseContext::<()> {
                diagnose: mode,
                ..Default::default()
            },
            reading,
            |w: &&str, hold| {
                match keep {
                    Keep::None => {}
                    Keep::First => {
                        first.get_or_insert_with(|| hold.keep(*w));
                    }
                    Keep::All => all.push(hold.keep(*w)),
                }
                ControlFlow::<()>::Continue(())
            },
        );
        let got = copied::take();
        assert!(matches!(r, Ok(ControlFlow::Continue(_))), "{r:?}");
        if let Some(k) = first {
            assert_eq!(*k.get(), "w0");
        }
        got
    }

    #[derive(Clone, Copy, Debug)]
    enum Keep {
        None,
        First,
        All,
    }

    /// Each buffer change copies the step the full buffer cut and nothing
    /// before it - not the previous item, not what a diagnosis may replay,
    /// not the start of the line - so input without a newline costs what
    /// input with lines does, and a view held for good costs nothing.
    #[test]
    fn a_buffer_change_copies_the_cut_step_only() {
        for lines in [true, false] {
            let input = entries(ENTRIES, lines);
            for mode in MODES {
                for keep in [Keep::None, Keep::First, Keep::All] {
                    let block = 256;
                    let (bytes, changes) = copies(&input, mode, block, keep);
                    let what = format!("lines {lines} {mode:?} keep {keep:?}");
                    assert!(changes > 0, "{what}");
                    assert!(
                        bytes <= changes * STEP,
                        "{what}: {bytes} bytes in {changes} changes"
                    );
                    // About one change a block: linear in the input.
                    assert!(
                        changes <= 2 * input.len() / block + 2,
                        "{what}: {changes} changes for {} bytes",
                        input.len()
                    );
                }
            }
        }
    }

    /// Kept items read as they did in their turn after the parse went on
    /// and ended, here and on another thread (small, for Miri).
    #[test]
    fn kept_items_outlive_their_turn_and_cross_threads() {
        let input = entries(60, true);
        let want: Vec<String> = (0..60).map(|i| format!("w{i}")).collect();
        for mode in [Diagnose::Off, Diagnose::Replay] {
            let ctx = || ParseContext::<()> {
                diagnose: mode,
                ..Default::default()
            };
            let mut kept = Vec::new();
            let r = Held::parse_doc_reader_each_held(
                Cursor::new(input.as_bytes()),
                &mut ctx(),
                Reading::new(16, 4096).with_buffers(64),
                |w: &&str, hold| {
                    kept.push(hold.keep(*w));
                    ControlFlow::<()>::Continue(())
                },
            );
            assert_eq!(r.unwrap(), ControlFlow::Continue(60));
            let got: Vec<String> = kept.iter().map(|k| k.get().to_string()).collect();
            assert_eq!(got, want);
            drop(kept);

            let (tx, rx) = std::sync::mpsc::channel::<Sent<Held::doc_item>>();
            let other = std::thread::spawn(move || {
                rx.iter().map(|k| k.get().to_string()).collect::<Vec<_>>()
            });
            let r = Held::parse_doc_reader_each_held(
                Cursor::new(input.as_bytes()),
                &mut ctx(),
                Reading::new(16, 4096).with_buffers(1),
                |w: &&str, hold| {
                    tx.send(hold.keep(*w).send()).unwrap();
                    ControlFlow::<()>::Continue(())
                },
            );
            drop(tx);
            assert_eq!(r.unwrap(), ControlFlow::Continue(60));
            assert_eq!(other.join().unwrap(), want);
        }
    }

    /// `_reader_each`'s one buffer keeps no more of a line than
    /// [`LINE_KEPT`](super::super::reader::LINE_KEPT) for an excerpt: on
    /// input without a newline it moves only the step a block cut, as on
    /// input with lines, and holds no more than a few blocks.
    #[test]
    fn the_one_buffer_moves_the_cut_step_only_without_newlines_too() {
        for lines in [true, false] {
            let input = entries(ENTRIES, lines);
            for mode in MODES {
                copied::take();
                let r = Held::parse_doc_reader_each(
                    Cursor::new(input.as_bytes()),
                    &mut ParseContext::<()> {
                        diagnose: mode,
                        ..Default::default()
                    },
                    Reading::new(256, 1 << 24),
                    |_: &&str| ControlFlow::<()>::Continue(()),
                );
                let (bytes, _) = copied::take();
                assert!(
                    matches!(r, Ok(ControlFlow::Continue(n)) if n == ENTRIES),
                    "{r:?}"
                );
                // A step cut per block of 256, a line of up to 70 bytes kept
                // with it, and the buffer's growth to two blocks or so.
                let limit = input.len() / 256 * (STEP + 70) + 4096;
                assert!(
                    bytes <= limit,
                    "lines {lines} {mode:?}: {bytes} bytes moved for {}",
                    input.len()
                );
            }
        }
    }

    /// An error on a line longer than what a stream keeps of it: the
    /// excerpt starts at the oldest byte still kept, says so, and counts
    /// its column in bytes from the line's start.
    #[test]
    fn an_excerpt_of_a_long_line_is_truncated_and_says_so() {
        let mut input = entries(ENTRIES, false);
        input.push('!');
        for reading in [Reading::new(256, 1 << 24), Reading::new(1 << 20, 1 << 24)] {
            let e = Held::parse_doc_reader(
                Cursor::new(input.as_bytes()),
                &mut ParseContext::<()>::default(),
                reading,
            )
            .unwrap_err();
            let x = e.excerpt.clone().expect("an excerpt");
            assert_eq!(e.offset, input.len() - 1);
            assert_eq!((x.line, x.column), (1, input.len()));
            assert!(input.ends_with(&x.text), "{:?}", x.text);
            assert_eq!(x.truncated, x.text.len() < input.len(), "{reading:?}");
            // Read in small blocks, the line's start is long gone.
            assert_eq!(x.truncated, reading.block == 256, "{reading:?}");
            if x.truncated {
                assert!(e.render_excerpt().contains("| …"), "{}", e.render_excerpt());
            }
        }
    }

    /// A held parse on a context whose errors say offsets counts no line, and its
    /// error says the same byte offset and column the counting parse says,
    /// without the line number, however many buffers went before it.
    #[test]
    fn a_held_parse_that_counts_no_lines_names_the_offset() {
        let mut input = entries(ENTRIES, true);
        input.push('!');
        let run = |positions: crate::Positions| {
            Held::parse_doc_reader_each_held(
                Cursor::new(input.as_bytes()),
                &mut ParseContext::<()>::default().with_positions(positions),
                Reading::new(16, 4096).with_buffers(2),
                |_: &&str, _| ControlFlow::<()>::Continue(()),
            )
            .unwrap_err()
        };
        let (counted, offsets) = (run(crate::Positions::Lines), run(crate::Positions::Offsets));
        let (c, o) = (
            counted.excerpt.clone().unwrap(),
            offsets.excerpt.clone().unwrap(),
        );
        assert_eq!(counted.offset, offsets.offset);
        assert_eq!(c.line, ENTRIES / 10 + 1);
        assert_eq!((c.column, &c.text), (o.column, &o.text));
        assert_eq!(o.line, 0);
        let shown = offsets.render_excerpt_offsets();
        assert_eq!(offsets.render_excerpt(), shown);
        assert!(
            shown.contains(&format!("at byte {}, column {}", input.len() - 1, c.column)),
            "{shown}"
        );
        assert!(!shown.contains("at line"), "{shown}");
        assert!(shown.contains("     | "), "{shown}");
    }

    /// A held parse of `input` (entries of 8 bytes) that keeps the item
    /// just shown and those that began at most `(buffers - 1) * block / 2`
    /// bytes before it.
    fn keep_within(
        input: &str,
        block: usize,
        buffers: usize,
        mode: Diagnose,
    ) -> Result<ControlFlow<(), usize>, String> {
        let most = (buffers - 1) * block / 2 / 8 + 1;
        let mut kept = std::collections::VecDeque::new();
        Held::parse_doc_reader_each_held(
            Cursor::new(input.as_bytes()),
            &mut ParseContext::<()> {
                diagnose: mode,
                ..Default::default()
            },
            Reading::new(block, 1 << 20).with_buffers(buffers),
            |w: &&str, hold| {
                kept.push_back(hold.keep(*w));
                if kept.len() > most {
                    kept.pop_front();
                }
                ControlFlow::<()>::Continue(())
            },
        )
        .map_err(|e| e.to_string())
    }

    /// On the parsing thread itself, items kept that began within
    /// `(buffers - 1) * block / 2` bytes before the item just shown never
    /// make the parse fail (the bound `Hold` documents).
    #[test]
    fn items_kept_within_the_bound_never_fail() {
        // Entries of 8 bytes each: `w123 ; `.
        let n = if cfg!(miri) { 200 } else { 5000 };
        let input: String = (0..n).map(|i| format!("w{:03} ; ", i % 1000)).collect();
        for (block, buffers) in [(64, 1), (64, 2), (64, 3), (256, 2), (37, 4)] {
            for mode in MODES {
                assert_eq!(
                    keep_within(&input, block, buffers, mode),
                    Ok(ControlFlow::Continue(n)),
                    "{block} {buffers} {mode:?}"
                );
            }
        }
    }

    /// Items kept on the parsing thread past the bound hold every buffer
    /// the pool lends: the parse fails and says why, where waiting for one
    /// to come back would be for good.
    #[test]
    fn items_kept_past_the_bound_fail_rather_than_wait() {
        let input = entries(200, true);
        for mode in MODES {
            let mut kept = Vec::new();
            let e = Held::parse_doc_reader_each_held(
                Cursor::new(input.as_bytes()),
                &mut ParseContext::<()> {
                    diagnose: mode,
                    ..Default::default()
                },
                Reading::new(16, 4096).with_buffers(2),
                |w: &&str, hold| {
                    kept.push(hold.keep(*w));
                    ControlFlow::<()>::Continue(())
                },
            )
            .unwrap_err();
            let msg = e.to_string();
            assert!(msg.contains("no buffer to read into"), "{mode:?}: {msg}");
            assert!(msg.contains("Kept::send"), "{mode:?}: {msg}");
            assert!(!kept.is_empty());
        }
    }

    /// Kept items on the parsing thread and sent ones on another: the
    /// stream waits for a sent one to be dropped and goes on, though kept
    /// ones hold buffers too.
    #[test]
    fn a_stream_waits_for_sent_items_beside_kept_ones() {
        let input = entries(120, true);
        let (tx, rx) = std::sync::mpsc::sync_channel::<Sent<Held::doc_item>>(4);
        let other = std::thread::spawn(move || rx.iter().count());
        let mut kept = Vec::new();
        let mut i = 0;
        let r = Held::parse_doc_reader_each_held(
            Cursor::new(input.as_bytes()),
            &mut ParseContext::<()>::default(),
            Reading::new(16, 4096).with_buffers(2),
            |w: &&str, hold| {
                // The first item kept for good, the rest sent.
                let k = hold.keep(*w);
                if i == 0 {
                    kept.push(k);
                } else {
                    tx.send(k.send()).unwrap();
                }
                i += 1;
                ControlFlow::<()>::Continue(())
            },
        );
        drop(tx);
        assert_eq!(r.unwrap(), ControlFlow::Continue(120));
        assert_eq!(other.join().unwrap(), 119);
        assert_eq!(*kept[0].get(), "w0");
    }

    /// Texts put one after another stay where they were put while the
    /// store grows: every view of an earlier one reads as it did.
    #[test]
    fn texts_stay_where_they_were_put() {
        let texts = Texts::default();
        let views: Vec<&str> = (0..100).map(|i| texts.put(format!("t{i}"))).collect();
        for (i, v) in views.iter().enumerate() {
            assert_eq!(*v, format!("t{i}"));
        }
        assert_eq!(texts.put(String::new()), "");
        let mut texts = texts;
        assert_eq!(texts.len(), 100);
        texts.clear();
        assert_eq!(texts.len(), 0);
    }

    /// What a step shelved beside a buffer lives as long as the buffer:
    /// past the stream's going on while an item counts the buffer, freed
    /// with the buffer as it goes home, and freed when the buffer is reused
    /// in place.
    #[test]
    fn shelved_text_lives_as_long_as_its_buffer() {
        use crate::Shelves;
        let bytes = [b'x'; 64];
        let mut data = Cursor::new(&bytes[..]);
        let mut pool = Pool::with(
            &Reading::new(8, 64).with_buffers(1),
            crate::Positions::Lines,
        );
        read(&mut pool, &mut data, 0, 0);
        read(&mut pool, &mut data, 8, 8);
        // Shelved, and viewed by an item that counts the buffer.
        let mut shelf = pool.shelf(0);
        let text = shelf.shelve(String::from("kept text")).unwrap();
        let text: *const str = text;
        let held = Arc::clone(&pool.cur.buf);
        // The stream goes on in another buffer; the text is where it was.
        read(&mut pool, &mut data, 16, 16);
        assert!(!Arc::ptr_eq(&held, &pool.cur.buf));
        // SAFETY: `held` counts the buffer the text was shelved beside.
        assert_eq!(unsafe { &*text }, "kept text");
        drop(held);
        // The buffer went home with its texts.
        assert_eq!(pool.home.free.lock().unwrap().len(), 1);
        // No one holds the buffer read into: reused in place, and what was
        // shelved beside it goes.
        let mut shelf = pool.shelf(16);
        shelf.shelve(String::from("gone")).unwrap();
        read(&mut pool, &mut data, 24, 24);
        read(&mut pool, &mut data, 32, 32);
        let buf = Arc::get_mut(&mut pool.cur.buf).expect("no one holds it");
        assert_eq!(buf.texts.held.get_mut().len(), 0);
    }

    /// A held parse whose items view shelved text: kept and sent items
    /// read as they did after the parse went on and ended, and with one
    /// buffer to lend, a parse of many goes through - every buffer and
    /// its texts came back (small, for Miri).
    #[test]
    fn kept_and_sent_items_view_shelved_text() {
        let input = entries(60, true);
        let want: Vec<String> = (0..60)
            .flat_map(|i| {
                let k = format!("w{i}");
                [k.clone(), k.clone(), format!("{k}{k}")]
            })
            .collect();
        for mode in [Diagnose::Off, Diagnose::Replay] {
            let mut kept = Vec::new();
            let r = Shelving::parse_doc_reader_each_held(
                Cursor::new(input.as_bytes()),
                &mut ParseContext::<()> {
                    diagnose: mode,
                    ..Default::default()
                },
                Reading::new(16, 4096).with_buffers(64),
                |w: &&str, hold| {
                    kept.push(hold.keep(*w));
                    ControlFlow::<()>::Continue(())
                },
            );
            assert_eq!(r.unwrap(), ControlFlow::Continue(60));
            let got: Vec<String> = kept.iter().map(|k| k.get().to_string()).collect();
            assert_eq!(got, want);
            drop(kept);

            let (tx, rx) = std::sync::mpsc::channel::<Sent<Shelving::doc_item>>();
            let other = std::thread::spawn(move || {
                rx.iter().map(|k| k.get().to_string()).collect::<Vec<_>>()
            });
            let r = Shelving::parse_doc_reader_each_held(
                Cursor::new(input.as_bytes()),
                &mut ParseContext::<()> {
                    diagnose: mode,
                    ..Default::default()
                },
                Reading::new(16, 4096).with_buffers(1),
                |w: &&str, hold| {
                    tx.send(hold.keep(*w).send()).unwrap();
                    ControlFlow::<()>::Continue(())
                },
            );
            drop(tx);
            assert_eq!(r.unwrap(), ControlFlow::Continue(60));
            assert_eq!(other.join().unwrap(), want);

            let mut seen = Vec::new();
            let r = Shelving::parse_doc_reader_each(
                Cursor::new(input.as_bytes()),
                &mut ParseContext::<()> {
                    diagnose: mode,
                    ..Default::default()
                },
                Reading::new(16, 4096),
                |w: &&str| {
                    seen.push(w.to_string());
                    ControlFlow::<()>::Continue(())
                },
            );
            assert_eq!(r.unwrap(), ControlFlow::Continue(60));
            assert_eq!(seen, want);
        }
    }

    fn read(pool: &mut Pool, data: &mut Cursor<&[u8]>, at: usize, keep: usize) -> usize {
        pool.read_from(data, 8, keep, at, at).unwrap()
    }

    /// The pool gives the items one buffer the stream has done with; with
    /// that one held, the next buffer change waits until it is dropped -
    /// and then reads into that very buffer again.
    #[test]
    fn a_pool_all_held_waits_for_a_buffer_to_come_back() {
        let bytes = [b'x'; 64];
        let mut data = Cursor::new(&bytes[..]);
        let mut pool = Pool::with(
            &Reading::new(8, 64).with_buffers(1),
            crate::Positions::Lines,
        );
        // Reads of 8 bytes, into buffers of 16.
        assert_eq!(read(&mut pool, &mut data, 0, 0), 8);
        assert_eq!(read(&mut pool, &mut data, 8, 8), 8);
        let first = Arc::clone(&pool.cur.buf);
        let first_ptr = first.ptr;
        // An item holds the first buffer: the stream goes on in a second.
        assert_eq!(read(&mut pool, &mut data, 16, 16), 8);
        assert_ne!(pool.cur.buf.ptr, first_ptr);
        assert_eq!(read(&mut pool, &mut data, 24, 24), 8);
        let second = Arc::clone(&pool.cur.buf);
        let dropped = Arc::new(AtomicBool::new(false));
        let other = {
            let dropped = Arc::clone(&dropped);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(50));
                dropped.store(true, Ordering::SeqCst);
                drop(first);
            })
        };
        // The items hold one buffer the stream is done with, and would hold
        // two: the change waits for the first.
        assert_eq!(read(&mut pool, &mut data, 32, 32), 8);
        assert!(dropped.load(Ordering::SeqCst), "the change did not wait");
        assert_eq!(pool.cur.buf.ptr, first_ptr, "the buffer given back");
        assert_eq!(pool.allocated, 2);
        other.join().unwrap();
        drop(second);
    }

    /// What the stream itself keeps of a buffer it left - for a replay, the
    /// previous item, the line - does not count against the items' buffers:
    /// it never waits for itself.
    #[test]
    fn what_the_stream_keeps_does_not_count_against_the_items() {
        let bytes = [b'x'; 64];
        let mut data = Cursor::new(&bytes[..]);
        let mut pool = Pool::with(
            &Reading::new(8, 64).with_buffers(1),
            crate::Positions::Lines,
        );
        read(&mut pool, &mut data, 0, 0);
        read(&mut pool, &mut data, 8, 0);
        let held = Arc::clone(&pool.cur.buf);
        // The items hold the first buffer, the stream needs it from 0.
        read(&mut pool, &mut data, 16, 0);
        read(&mut pool, &mut data, 24, 0);
        // And the second from 0 still: a third buffer, without waiting.
        let held2 = Arc::clone(&pool.cur.buf);
        read(&mut pool, &mut data, 32, 0);
        assert_eq!(pool.behind.len(), 2);
        assert_eq!(pool.allocated, 3);
        assert_eq!(&pool.window(0, 4).0[..4], b"xxxx");
        // Once the stream needs none of them, they are the items' alone.
        pool.reclaim(32, 8, || true);
        assert!(pool.behind.is_empty());
        drop((held, held2));
    }

    /// No item holds the buffer: a change moves the cut step to its start,
    /// in place, and the pool makes no other buffer.
    #[test]
    fn a_buffer_no_one_holds_is_reused_in_place() {
        let bytes = [b'x'; 64];
        let mut data = Cursor::new(&bytes[..]);
        let mut pool = Pool::with(
            &Reading::new(8, 64).with_buffers(1),
            crate::Positions::Lines,
        );
        read(&mut pool, &mut data, 0, 0);
        read(&mut pool, &mut data, 8, 8);
        let ptr = pool.cur.buf.ptr;
        copied::take();
        read(&mut pool, &mut data, 13, 13);
        assert_eq!(copied::take(), (3, 1));
        assert_eq!(pool.cur.buf.ptr, ptr);
        assert_eq!(pool.allocated, 1);
    }
}

/// **The pool's threads under `loom`** (ADR 29 *Checks*): every
/// interleaving, up to `LOOM_MAX_PREEMPTIONS`, of a parsing thread that
/// goes on - into the buffer it read, in place, or another one, or waiting
/// for one to come back - and threads that read a sent item's bytes and
/// shelved text and drop it. Built with `--cfg loom` only:
/// `RUSTFLAGS="--cfg loom" cargo test --release --lib rt::pool::loom`.
#[cfg(all(test, loom))]
mod loom {
    use super::*;
    use crate::Shelves;
    use ::loom::thread;
    use std::io::Cursor;

    /// An item as a step keeps it: bytes of its window and a text its
    /// action shelved beside them.
    struct Item;

    impl HeldItem for Item {
        type Of<'a> = (&'a [u8], &'a str);
        fn shorten<'s>(item: &'s Self::Of<'static>) -> &'s Self::Of<'s> {
            item
        }
    }

    /// The input: byte `i` is `i`, so a view says where it lies.
    const INPUT: [u8; 64] = {
        let mut b = [0; 64];
        let mut i = 0;
        while i < 64 {
            b[i] = i as u8;
            i += 1;
        }
        b
    };

    /// Reads of 8 bytes into buffers of 16; `buffers` lent to the items.
    fn pool(buffers: usize) -> Pool {
        Pool::with(
            &Reading::new(8, 64).with_buffers(buffers),
            crate::Positions::Lines,
        )
    }

    fn read(pool: &mut Pool, data: &mut Cursor<&[u8]>, at: usize) {
        assert_eq!(pool.read_from(data, 8, at, at, at).unwrap(), 8);
    }

    /// Bytes `start..end` kept with `text` shelved beside them, as a step's
    /// `each` keeps its item.
    fn keep(pool: &Pool, start: usize, end: usize, text: &str) -> Kept<Item> {
        let mut shelf = pool.shelf(start);
        let text = shelf.shelve(text.to_string()).unwrap();
        let (bytes, _) = pool.window(start, end);
        Hold::<Item>::new(shelf).keep((&bytes[..end - start], text))
    }

    fn check(item: &(&[u8], &str), start: u8, text: &str) {
        let want: Vec<u8> = (start..start + item.0.len() as u8).collect();
        assert_eq!(item.0, &want[..]);
        assert_eq!(item.1, text);
    }

    /// Every buffer made is the stream's or home, once: none lost, none
    /// given back twice.
    fn all_home_once(pool: &Pool) {
        let free = pool.home.free.lock().unwrap();
        assert_eq!(
            free.len() + 1,
            pool.allocated,
            "the stream's one, the rest home"
        );
        let mut ptrs: Vec<*const u8> = free.iter().map(|b| b.as_ptr()).collect();
        ptrs.push(pool.cur.buf.ptr.as_ptr());
        ptrs.sort();
        ptrs.dedup();
        assert_eq!(ptrs.len(), pool.allocated, "a buffer home twice");
    }

    /// An item kept with a shelved text and sent to another thread, which
    /// reads both and drops them, while a later step shelves beside the
    /// same buffer and the stream goes on: in the same
    /// buffer, in place, where the item is gone - its texts cleared - else
    /// in another; then, with the buffer it went on in held on this thread,
    /// once more: in a new buffer, or the first one when it comes back,
    /// waited for.
    #[test]
    fn a_sent_item_goes_while_the_stream_goes_on_or_waits() {
        ::loom::model(|| {
            let mut data = Cursor::new(&INPUT[..]);
            let mut pool = pool(1);
            read(&mut pool, &mut data, 0);
            read(&mut pool, &mut data, 8);
            let sent = keep(&pool, 2, 6, "sent").send();
            let other = thread::spawn(move || {
                check(sent.get(), 2, "sent");
                drop(sent);
            });
            // A later step of the same buffer shelves too: the other thread,
            // if its drop is the buffer's last count, frees this text.
            let mut shelf = pool.shelf(8);
            assert_eq!(shelf.shelve(String::from("later")).unwrap(), "later");
            read(&mut pool, &mut data, 16);
            read(&mut pool, &mut data, 24);
            let kept = keep(&pool, 16, 24, "kept");
            read(&mut pool, &mut data, 32);
            check(kept.get(), 16, "kept");
            other.join().unwrap();
            drop(kept);
            assert_eq!(pool.allocated, 2);
            all_home_once(&pool);
        });
    }

    /// Two items of one buffer sent to two threads, dropped in either
    /// order, while the stream goes on: the buffer is reused in place where
    /// both are gone, else comes home with the last of them - once.
    #[test]
    fn two_items_of_one_buffer_on_two_threads() {
        ::loom::model(|| {
            let mut data = Cursor::new(&INPUT[..]);
            let mut pool = pool(1);
            read(&mut pool, &mut data, 0);
            read(&mut pool, &mut data, 8);
            let first = pool.cur.buf.ptr.as_ptr().cast_const();
            let threads: Vec<_> = [(0, "a"), (8, "b")]
                .into_iter()
                .map(|(at, text)| {
                    let sent = keep(&pool, at, at + 4, text).send();
                    thread::spawn(move || {
                        check(sent.get(), at as u8, text);
                        drop(sent);
                    })
                })
                .collect();
            read(&mut pool, &mut data, 16);
            read(&mut pool, &mut data, 24);
            for t in threads {
                t.join().unwrap();
            }
            all_home_once(&pool);
            if pool.allocated == 2 {
                assert_eq!(pool.home.free.lock().unwrap()[0].as_ptr(), first);
            }
        });
    }

    /// An item kept for good on the parsing thread beside one sent: the
    /// stream, all its buffers lent, waits for the sent one's buffer - it
    /// can come back, though the kept one's cannot - and never fails
    /// for it.
    #[test]
    fn the_stream_waits_for_a_sent_item_beside_a_kept_one() {
        ::loom::model(|| {
            let mut data = Cursor::new(&INPUT[..]);
            let mut pool = pool(2);
            read(&mut pool, &mut data, 0);
            read(&mut pool, &mut data, 8);
            let kept = keep(&pool, 0, 8, "kept");
            read(&mut pool, &mut data, 16);
            read(&mut pool, &mut data, 24);
            let sent = keep(&pool, 16, 24, "sent").send();
            let other = thread::spawn(move || {
                check(sent.get(), 16, "sent");
                drop(sent);
            });
            read(&mut pool, &mut data, 32);
            read(&mut pool, &mut data, 40);
            let last = keep(&pool, 32, 40, "last");
            read(&mut pool, &mut data, 48);
            check(kept.get(), 0, "kept");
            check(last.get(), 32, "last");
            other.join().unwrap();
            drop((kept, last));
            assert_eq!(pool.allocated, 3);
            all_home_once(&pool);
        });
    }
}
