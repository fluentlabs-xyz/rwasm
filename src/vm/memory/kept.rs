//! The buffers of memories that have ended, kept for those to come.
//!
//! Clearing a whole buffer for each instance is a large part of what a short call costs a proof. So a
//! buffer has a mark for each piece of [`MARKED`] bytes, which every write sets, and where its memory
//! ends only the marked pieces are cleared.
//!
//! In every buffer, lent or idle, the bytes behind the memory's length are zero, and the marks cover
//! the whole buffer: the interpreter's loop sets them without a check.
use alloc::{collections::TryReserveError, sync::Arc, vec::Vec};
use core::{
    cell::RefCell,
    mem::take,
    sync::atomic::{AtomicUsize, Ordering},
};

/// The bytes that one mark stands for.
pub(super) const MARKED: usize = 4096;
/// The marks in one word: a mark is written as a byte and read by the word.
const IN_WORD: usize = size_of::<u32>();
/// The most bytes that a thread's kept buffers hold together, those that are lent included. A larger
/// buffer is never kept. Lent ones count, or small memories could wait in one large buffer each.
const MOST_KEPT: usize = 4 << 20;
/// A memory that passes `LARGE / 2` has a buffer of `LARGE` at once. Growing by copies, it would need
/// the room of two buffers of nearly that size.
const LARGE: usize = 64 << 20;

/// What a memory's bytes stand in.
#[derive(Default)]
pub(super) struct Buffer {
    bytes: Vec<u8>,
    /// For each piece of `bytes` whether it may hold anything but zeros.
    marks: Vec<u32>,
    /// Set where `bytes` count among the kept ones of a thread.
    share: Option<Share>,
}

/// The part of one buffer in a thread's count of kept bytes; it leaves the count when dropped, on any
/// thread.
struct Share {
    count: Arc<AtomicUsize>,
    bytes: usize,
}

impl Share {
    fn new(count: &Arc<AtomicUsize>, bytes: usize) -> Self {
        count.fetch_add(bytes, Ordering::Relaxed);
        Self {
            count: count.clone(),
            bytes,
        }
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.count.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

/// The buffers of one thread that no memory has now, each with its share, the one unused for longest
/// first.
#[derive(Default)]
struct Kept {
    idle: Vec<Buffer>,
    count: Arc<AtomicUsize>,
}

std::thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
}

/// Runs `f` on the kept buffers. None where the thread is ending and has them no more.
fn with_kept<R>(f: impl FnOnce(&mut Kept) -> R) -> Option<R> {
    KEPT.try_with(|kept| f(&mut kept.borrow_mut())).ok()
}

impl Buffer {
    /// A new buffer for a memory that starts with `len` bytes.
    pub(super) fn zeroed(len: usize) -> Self {
        let mut buffer = Self::default();
        buffer
            .try_grow(len, false)
            .unwrap_or_else(|error| panic!("no room for a memory of {len} bytes: {error}"));
        buffer
    }

    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.bytes.as_mut_ptr()
    }

    /// Makes room for a memory of `len` bytes. Where it has none yet, it may be a kept buffer if
    /// `takes_kept`.
    ///
    /// # Errors
    ///
    /// Where the heap has no room; the buffer is then what it was.
    pub(super) fn try_grow(&mut self, len: usize, takes_kept: bool) -> Result<(), TryReserveError> {
        if self.bytes.is_empty() && takes_kept {
            if let Some(lent) = with_kept(|kept| kept.lend(len)).flatten() {
                *self = lent;
            }
        }
        let Some(mut more) = len.checked_sub(self.bytes.len()).filter(|more| *more != 0) else {
            return Ok(());
        };
        if len > LARGE / 2 {
            more = more.max(LARGE - self.bytes.len().min(LARGE));
        }
        let len = self.bytes.len() + more;
        if len > MOST_KEPT {
            // one page that is kept can split the room for a large block
            with_kept(|kept| kept.idle.clear());
        }
        self.bytes.try_reserve_exact(more)?;
        self.bytes.resize(len, 0);
        self.marks.resize(len.div_ceil(MARKED * IN_WORD), 0);
        self.share = None;
        Ok(())
    }

    /// Marks a write to `[offset, offset + len)`.
    #[inline(always)]
    pub(super) fn mark(&mut self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        for piece in offset / MARKED..=(offset + len - 1) / MARKED {
            let mut mark = [0; IN_WORD];
            mark[piece % IN_WORD] = 1;
            self.marks[piece / IN_WORD] |= u32::from_ne_bytes(mark);
        }
    }

    /// Clears what is marked.
    fn clear(&mut self) {
        let words = self.bytes.chunks_mut(MARKED * IN_WORD);
        for (marks, pieces) in self.marks.iter_mut().zip(words) {
            if *marks == 0 {
                continue;
            }
            for (mark, piece) in take(marks)
                .to_ne_bytes()
                .iter()
                .zip(pieces.chunks_mut(MARKED))
            {
                if *mark != 0 {
                    piece.fill(0);
                }
            }
        }
    }

    /// Ends the memory: the buffer is kept, or goes back to the heap.
    pub(super) fn end(mut self) {
        if !self.bytes.is_empty() {
            with_kept(|kept| {
                if kept.admits(&mut self) {
                    self.clear();
                    kept.idle.push(self);
                }
            });
        }
    }
}

impl Kept {
    /// The smallest idle buffer that holds `len` bytes.
    fn lend(&mut self, len: usize) -> Option<Buffer> {
        let sizes = self
            .idle
            .iter()
            .map(|buffer| buffer.bytes.len())
            .enumerate();
        let (at, _) = sizes
            .filter(|(_, size)| *size >= len)
            .min_by_key(|it| it.1)?;
        Some(self.idle.remove(at))
    }

    /// Whether `ended` may be kept. If it has no share yet it gets one, and those unused for longest
    /// go back to the heap for it.
    fn admits(&mut self, ended: &mut Buffer) -> bool {
        if matches!(&ended.share, Some(share) if Arc::ptr_eq(&share.count, &self.count)) {
            return true;
        }
        // a share in the count of another thread, which gets its bytes back
        ended.share = None;
        let size = ended.bytes.len();
        let idle: usize = self.idle.iter().map(|buffer| buffer.bytes.len()).sum();
        if self.count.load(Ordering::Relaxed) - idle + size > MOST_KEPT {
            return false;
        }
        while self.count.load(Ordering::Relaxed) + size > MOST_KEPT {
            self.idle.remove(0);
        }
        ended.share = Some(Share::new(&self.count, size));
        true
    }
}

impl Drop for super::GlobalMemory {
    fn drop(&mut self) {
        take(&mut self.buffer).end();
    }
}

#[cfg(test)]
mod tests;
