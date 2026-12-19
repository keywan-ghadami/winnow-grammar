//! **What the pool of a held parse shares across threads** (`rt::pool`),
//! from `std` - or, built with `--cfg loom`, from `loom`, whose model
//! checker runs the pool's tests under every interleaving of its threads
//! up to a bound (`rt::pool::loom`, ADR 29 *Checks*). A build without the
//! flag compiles to what it did: the names below are `std`'s.
//!
//! `loom` 0.7 has no `Weak`, which the pool keeps of the buffers it let go
//! (`Pool::out`). Under `loom` [`Arc`] and [`Weak`] are therefore
//! `counted`'s: `std`'s counting, step for step, on `loom`'s atomics, so
//! that the model sees each count, its ordering, and what a last count
//! makes visible to the thread that drops it.

#[cfg(not(loom))]
pub(crate) use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(loom))]
pub(crate) use std::sync::{Arc, Condvar, Mutex, Weak};

#[cfg(loom)]
pub(crate) use counted::{Arc, Weak};
#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicUsize, Ordering};
#[cfg(loom)]
pub(crate) use loom::sync::{Condvar, Mutex};

/// `std::sync::Arc` and `Weak` - the part the pool uses - on `loom`'s
/// atomics, with `std`'s orderings (`alloc/src/sync.rs`): an increment
/// `Relaxed`, a decrement `Release` and, where it was the last, an
/// `Acquire` fence before the value goes; `get_mut` locks the weak count
/// and reads the strong one `Acquire`; `upgrade` increments a strong count
/// that is not 0, `Acquire`. Counts read alone (`strong_count`) are
/// `Relaxed`, so the model may show them stale, as hardware may.
#[cfg(loom)]
mod counted {
    use loom::sync::atomic::{fence, AtomicUsize, Ordering::*};
    use std::mem::ManuallyDrop;
    use std::ptr::NonNull;

    struct Inner<T> {
        strong: AtomicUsize,
        /// One for all the strong counts together, as in `std`; `usize::MAX`
        /// while `get_mut` looks.
        weak: AtomicUsize,
        data: ManuallyDrop<T>,
    }

    pub(crate) struct Arc<T> {
        ptr: NonNull<Inner<T>>,
    }

    pub(crate) struct Weak<T> {
        ptr: NonNull<Inner<T>>,
    }

    // SAFETY: as `std`'s.
    unsafe impl<T: Send + Sync> Send for Arc<T> {}
    // SAFETY: as `std`'s.
    unsafe impl<T: Send + Sync> Sync for Arc<T> {}
    // SAFETY: as `std`'s.
    unsafe impl<T: Send + Sync> Send for Weak<T> {}
    // SAFETY: as `std`'s.
    unsafe impl<T: Send + Sync> Sync for Weak<T> {}

    impl<T> Arc<T> {
        pub(crate) fn new(data: T) -> Self {
            let inner = Box::new(Inner {
                strong: AtomicUsize::new(1),
                weak: AtomicUsize::new(1),
                data: ManuallyDrop::new(data),
            });
            Arc {
                ptr: NonNull::from(Box::leak(inner)),
            }
        }

        fn inner(&self) -> &Inner<T> {
            // SAFETY: alive while a strong count is.
            unsafe { self.ptr.as_ref() }
        }

        pub(crate) fn strong_count(this: &Self) -> usize {
            this.inner().strong.load(Relaxed)
        }

        // Only the pool's tests compare buffers by address.
        #[cfg(test)]
        pub(crate) fn ptr_eq(this: &Self, other: &Self) -> bool {
            this.ptr == other.ptr
        }

        pub(crate) fn downgrade(this: &Self) -> Weak<T> {
            let weak = &this.inner().weak;
            let mut cur = weak.load(Relaxed);
            loop {
                if cur == usize::MAX {
                    loom::thread::yield_now();
                    cur = weak.load(Relaxed);
                    continue;
                }
                match weak.compare_exchange_weak(cur, cur + 1, Acquire, Relaxed) {
                    Ok(_) => return Weak { ptr: this.ptr },
                    Err(old) => cur = old,
                }
            }
        }

        pub(crate) fn get_mut(this: &mut Self) -> Option<&mut T> {
            let inner = this.inner();
            if inner
                .weak
                .compare_exchange(1, usize::MAX, Acquire, Relaxed)
                .is_err()
            {
                return None;
            }
            let unique = inner.strong.load(Acquire) == 1;
            inner.weak.store(1, Release);
            if !unique {
                return None;
            }
            // SAFETY: the only count: no one else reaches the value.
            let data = unsafe { &mut *std::ptr::addr_of_mut!((*this.ptr.as_ptr()).data) };
            Some(&mut **data)
        }
    }

    impl<T> Clone for Arc<T> {
        fn clone(&self) -> Self {
            self.inner().strong.fetch_add(1, Relaxed);
            Arc { ptr: self.ptr }
        }
    }

    impl<T> std::ops::Deref for Arc<T> {
        type Target = T;
        fn deref(&self) -> &T {
            &self.inner().data
        }
    }

    impl<T> Drop for Arc<T> {
        fn drop(&mut self) {
            if self.inner().strong.fetch_sub(1, Release) != 1 {
                return;
            }
            fence(Acquire);
            // SAFETY: the last strong count: no one reaches the value any
            // more; dropped once.
            unsafe { ManuallyDrop::drop(&mut (*self.ptr.as_ptr()).data) };
            drop(Weak { ptr: self.ptr });
        }
    }

    impl<T> Weak<T> {
        fn inner(&self) -> &Inner<T> {
            // SAFETY: the allocation lives while a weak count does.
            unsafe { self.ptr.as_ref() }
        }

        pub(crate) fn strong_count(&self) -> usize {
            self.inner().strong.load(Relaxed)
        }

        pub(crate) fn upgrade(&self) -> Option<Arc<T>> {
            let strong = &self.inner().strong;
            let mut n = strong.load(Relaxed);
            loop {
                if n == 0 {
                    return None;
                }
                match strong.compare_exchange_weak(n, n + 1, Acquire, Relaxed) {
                    Ok(_) => return Some(Arc { ptr: self.ptr }),
                    Err(old) => n = old,
                }
            }
        }
    }

    impl<T> Drop for Weak<T> {
        fn drop(&mut self) {
            if self.inner().weak.fetch_sub(1, Release) == 1 {
                fence(Acquire);
                // SAFETY: the last count of any kind; made by `Box::leak`.
                drop(unsafe { Box::from_raw(self.ptr.as_ptr()) });
            }
        }
    }
}
