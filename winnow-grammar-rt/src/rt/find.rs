//! The search behind a scan for two or three single bytes (ADR 24 §12b).
//!
//! `until(";" | "\n")` looks for either byte. winnow's tuple `find_slice`
//! calls `memchr2`, which on x86-64 checks for AVX2 and builds its searcher
//! anew on every call - for a field of a dozen bytes, a large part of the
//! scan. The generated code keeps one of these in a `static` per scan site
//! instead: memchr's AVX2 searcher is built on first use and kept, and a
//! machine without AVX2 (or a target other than x86-64) gets `memchr2` /
//! `memchr3` as before. memchr's portable searcher and a plain byte loop were
//! measured as well, and both cost more than either.
//!
//! On x86-64 the first 16 bytes are searched inline first, with SSE2, which
//! every x86-64 has: a field of a dozen bytes ends there, and the AVX2
//! searcher is a call that LLVM cannot inline (its code is compiled for a
//! CPU feature the caller is not), behind a check of the `OnceLock`, with a
//! `vzeroupper` on its way out. The bytes compared against are kept sixteen
//! times over in the `static`, so the compare loads them rather than
//! building them. Nikaia's 1BRC (`until(";" | frame_end)` over the station
//! names): 212.4 -> 202.9 instructions a row at 16 codegen units, 215.9 ->
//! 200.0 at one.
//!
//! Where the head finds nothing, the far search compares the next 16 bytes
//! with SSE2 as well before it calls the AVX2 searcher, and starts that one
//! after the bytes already read: a field of 16 to 31 bytes - a long station
//! name - ends without the call. `examples/find_profile.rs` measures a field
//! that ends in each of the three.

#[cfg(target_arch = "x86_64")]
use memchr::arch::x86_64::avx2::memchr::{Three, Two};
#[cfg(target_arch = "x86_64")]
use std::sync::OnceLock;

/// A set of bytes to search a haystack for: the first position that holds
/// any of them.
pub trait FindBytes: Sync {
    /// The first position in `hay` whose byte is in the set.
    fn find(&self, hay: &[u8]) -> Option<usize>;
}

/// Two bytes, for a `static` the generated code builds with [`FindBytes2::new`].
#[derive(Debug)]
pub struct FindBytes2 {
    a: u8,
    b: u8,
    /// `a` and `b`, each sixteen times, for [`head`].
    #[cfg(target_arch = "x86_64")]
    splat: [[u8; 16]; 2],
    #[cfg(target_arch = "x86_64")]
    avx2: OnceLock<Option<Two>>,
}

impl FindBytes2 {
    /// The searcher for `a` and `b`; the AVX2 one is made on first use.
    pub const fn new(a: u8, b: u8) -> Self {
        FindBytes2 {
            a,
            b,
            #[cfg(target_arch = "x86_64")]
            splat: [[a; 16], [b; 16]],
            #[cfg(target_arch = "x86_64")]
            avx2: OnceLock::new(),
        }
    }

    /// [`FindBytes::find`] where [`head`] did not decide: out of line, so
    /// that the scan around the inline head stays small. Elsewhere there is
    /// no head, and this is the whole search: inline, as `memchr2` was before
    /// (a call more here cost the 1BRC on aarch64 2 % of its instructions).
    #[cfg_attr(target_arch = "x86_64", inline(never))]
    #[cfg_attr(not(target_arch = "x86_64"), inline)]
    fn find_far(&self, hay: &[u8]) -> Option<usize> {
        #[cfg(target_arch = "x86_64")]
        let skip = match past_head(&self.splat, hay) {
            Ok(found) => return Some(found),
            Err(skip) => skip,
        };
        #[cfg(not(target_arch = "x86_64"))]
        let skip = 0;
        let rest = &hay[skip..];
        #[cfg(target_arch = "x86_64")]
        if let Some(two) = self.avx2.get_or_init(|| Two::new(self.a, self.b)) {
            return two.find(rest).map(|at| skip + at);
        }
        memchr::memchr2(self.a, self.b, rest).map(|at| skip + at)
    }
}

impl FindBytes for FindBytes2 {
    #[inline]
    fn find(&self, hay: &[u8]) -> Option<usize> {
        #[cfg(target_arch = "x86_64")]
        if let Some(found) = head(&self.splat, hay) {
            return Some(found);
        }
        self.find_far(hay)
    }
}

/// Three bytes, as [`FindBytes2`].
#[derive(Debug)]
pub struct FindBytes3 {
    a: u8,
    b: u8,
    c: u8,
    /// `a`, `b` and `c`, each sixteen times, for [`head`].
    #[cfg(target_arch = "x86_64")]
    splat: [[u8; 16]; 3],
    #[cfg(target_arch = "x86_64")]
    avx2: OnceLock<Option<Three>>,
}

impl FindBytes3 {
    /// The searcher for `a`, `b` and `c`; the AVX2 one is made on first use.
    pub const fn new(a: u8, b: u8, c: u8) -> Self {
        FindBytes3 {
            a,
            b,
            c,
            #[cfg(target_arch = "x86_64")]
            splat: [[a; 16], [b; 16], [c; 16]],
            #[cfg(target_arch = "x86_64")]
            avx2: OnceLock::new(),
        }
    }

    /// As [`FindBytes2::find_far`].
    #[cfg_attr(target_arch = "x86_64", inline(never))]
    #[cfg_attr(not(target_arch = "x86_64"), inline)]
    fn find_far(&self, hay: &[u8]) -> Option<usize> {
        #[cfg(target_arch = "x86_64")]
        let skip = match past_head(&self.splat, hay) {
            Ok(found) => return Some(found),
            Err(skip) => skip,
        };
        #[cfg(not(target_arch = "x86_64"))]
        let skip = 0;
        let rest = &hay[skip..];
        #[cfg(target_arch = "x86_64")]
        if let Some(three) = self.avx2.get_or_init(|| Three::new(self.a, self.b, self.c)) {
            return three.find(rest).map(|at| skip + at);
        }
        memchr::memchr3(self.a, self.b, self.c, rest).map(|at| skip + at)
    }
}

impl FindBytes for FindBytes3 {
    #[inline]
    fn find(&self, hay: &[u8]) -> Option<usize> {
        #[cfg(target_arch = "x86_64")]
        if let Some(found) = head(&self.splat, hay) {
            return Some(found);
        }
        self.find_far(hay)
    }
}

/// The first position among `hay`'s first 16 bytes that holds one of the
/// bytes `splat` repeats, searched inline with SSE2. `None` when none of
/// them does, and when `hay` is shorter than 16 bytes: the caller searches
/// the whole of `hay` then.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn head<const N: usize>(splat: &[[u8; 16]; N], hay: &[u8]) -> Option<usize> {
    let mask = hits(splat, hay.first_chunk()?);
    if mask == 0 {
        None
    } else {
        Some(mask.trailing_zeros() as usize)
    }
}

/// Where the search goes on after [`head`] found nothing: `Ok` with the
/// position when the next 16 bytes hold one of the bytes (a field of 16 to 31
/// bytes, a long name or word, ends here, without the AVX2 searcher's
/// `OnceLock`, call and `vzeroupper`), else `Err` with how many bytes at the
/// front are known to hold none, so the far search does not read them again.
/// Out of line with the far search, so a field that ends in its first 16
/// bytes pays nothing for it.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn past_head<const N: usize>(splat: &[[u8; 16]; N], hay: &[u8]) -> Result<usize, usize> {
    // Shorter than 16: `head` did not look.
    let Some(rest) = hay.get(16..) else {
        return Err(0);
    };
    let Some(next) = rest.first_chunk() else {
        return Err(16);
    };
    let mask = hits(splat, next);
    if mask == 0 {
        Err(32)
    } else {
        Ok(16 + mask.trailing_zeros() as usize)
    }
}

/// The bits of the bytes of `chunk` that are one of the bytes `splat`
/// repeats, bit `i` for byte `i`.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn hits<const N: usize>(splat: &[[u8; 16]; N], chunk: &[u8; 16]) -> u32 {
    use std::arch::x86_64::{
        __m128i, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_or_si128,
        _mm_setzero_si128,
    };
    // SAFETY: SSE2 is part of every x86-64 target. `chunk` and each row of
    // `splat` are 16 readable bytes, which `loadu` reads unaligned.
    unsafe {
        let v = _mm_loadu_si128(chunk.as_ptr().cast::<__m128i>());
        let mut hit = _mm_setzero_si128();
        for bytes in splat {
            let b = _mm_loadu_si128(bytes.as_ptr().cast::<__m128i>());
            hit = _mm_or_si128(hit, _mm_cmpeq_epi8(v, b));
        }
        _mm_movemask_epi8(hit) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Haystacks of every length up to past two AVX2 vectors, with the
    /// needles at the start, at the end, in between, and nowhere.
    fn haystacks() -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for len in 0..80usize {
            let base: Vec<u8> = (0..len).map(|i| b'a' + (i % 23) as u8).collect();
            out.push(base.clone());
            for at in [0, len / 2, len.saturating_sub(1)]
                .into_iter()
                .filter(|&at| at < len)
            {
                for needle in [b';', b'\n', b'\r', 0xc3] {
                    let mut h = base.clone();
                    h[at] = needle;
                    out.push(h.clone());
                    if at + 3 < len {
                        h[at + 3] = b'\n';
                        out.push(h);
                    }
                }
            }
        }
        out
    }

    #[test]
    fn two_finds_what_memchr2_finds() {
        static FIND: FindBytes2 = FindBytes2::new(b';', b'\n');
        for h in haystacks() {
            assert_eq!(FIND.find(&h), memchr::memchr2(b';', b'\n', &h), "{h:?}");
        }
    }

    #[test]
    fn three_finds_what_memchr3_finds() {
        static FIND: FindBytes3 = FindBytes3::new(b';', b'\n', b'\r');
        for h in haystacks() {
            assert_eq!(
                FIND.find(&h),
                memchr::memchr3(b';', b'\n', b'\r', &h),
                "{h:?}"
            );
        }
    }
}
