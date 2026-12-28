//! The buffers of memories that have ended, kept for those to come.
//!
//! Clearing a whole buffer for each instance, and copying a module's data into it, is a large part of
//! what a short call costs a proof. So a buffer has a mark for each piece of [`MARKED`] bytes, which
//! every write sets, and knows its first contents: those of the memory that it was lent to last. For
//! the next instance with the same first contents only the marked pieces are put back to them. For
//! any other memory the pieces that the first contents fill are cleared as well.
//!
//! In every buffer, lent or idle, a piece without a mark holds what the first contents say, and zeros
//! where the buffer has none. The marks cover the whole buffer: the interpreter's loop sets them
//! without a check. An idle buffer still holds what was written last; [`Buffer::restore`] stands
//! between it and every memory that takes it, so behind the length of a memory there are zeros.
use crate::v2::{DataSegment, Memory};
use alloc::{collections::TryReserveError, sync::Arc, vec::Vec};
use core::{
    cell::RefCell,
    marker::PhantomData,
    mem::take,
    sync::atomic::{AtomicUsize, Ordering},
};

/// The bytes that one mark stands for.
const MARKED: usize = 4096;
/// The bytes of a word. A mark is written as a byte, and they are read by the word.
const WORD: usize = size_of::<u32>();
/// The most bytes that a thread's kept buffers hold together, those that are lent included. A larger
/// buffer is never kept. Lent ones count, or small memories could wait in one large buffer each. The
/// first contents of an idle buffer do not: they are the module's, which whoever runs it is to keep.
const MOST_KEPT: usize = 4 << 20;
/// A memory that passes `LARGE / 2` has a buffer of `LARGE` at once. Growing by copies, it would need
/// the room of two buffers of nearly that size.
const LARGE: usize = 64 << 20;

/// What a memory's bytes stand in.
#[derive(Default)]
pub(super) struct Buffer {
    /// Words, so that the first byte lies where a word may.
    words: Vec<u32>,
    /// For each piece of the buffer whether it may hold anything but its first contents.
    marks: Vec<u32>,
    /// What stands where nothing is marked; zeros where there is none.
    first: Option<First>,
    /// Set where the buffer counts among the kept ones of a thread.
    share: Option<Share>,
}

/// The first contents of a buffer: the data of a module's memory, and zeros around them.
struct First {
    /// Whoever has the same `Arc` has the same data: nothing changes them, and while the buffer holds
    /// them no others can lie at their address.
    memory: Arc<Memory>,
    /// How many bytes its segments have together.
    bytes: usize,
}

/// The marks of a buffer for the stores of an interpreter's loop. Nothing else can reach them
/// meanwhile.
pub(super) struct Marks<'m> {
    /// The first of them, a byte each; they cover the whole buffer.
    first: *mut u8,
    buffer: PhantomData<&'m mut Buffer>,
}

impl Marks<'_> {
    /// Marks a store of `SIZE` bytes at `at`.
    ///
    /// # Safety
    ///
    /// The buffer has these bytes.
    #[inline(always)]
    pub(super) unsafe fn mark<const SIZE: usize>(&mut self, at: usize) {
        // SAFETY: the marks cover the whole buffer, and the caller vouches that it holds the bytes.
        unsafe {
            *self.first.add(at / MARKED) = 1;
            if !at.is_multiple_of(SIZE) {
                *self.first.add((at + SIZE - 1) / MARKED) = 1;
            }
        }
    }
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

/// The bytes of these words.
fn bytes_of(words: &mut [u32]) -> &mut [u8] {
    let len = size_of_val(words);
    // SAFETY: a word is as many bytes that are all numbers, and `words` is borrowed for as long.
    unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), len) }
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

    /// The first byte of the buffer, aligned as a word is.
    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.words.as_mut_ptr().cast()
    }

    /// The first mark, a byte; there is one for each [`MARKED`] bytes of the buffer.
    fn first_mark(&mut self) -> *mut u8 {
        self.marks.as_mut_ptr().cast()
    }

    #[inline(always)]
    pub(super) fn marks(&mut self) -> Marks<'_> {
        Marks {
            first: self.first_mark(),
            buffer: PhantomData,
        }
    }

    /// Its size in bytes.
    fn size(&self) -> usize {
        self.words.len() * WORD
    }

    /// Makes room for a memory of `len` bytes. Where it has none yet, it may be a kept buffer if
    /// `takes_kept`.
    ///
    /// # Errors
    ///
    /// Where the heap has no room; the buffer is then what it was.
    pub(super) fn try_grow(&mut self, len: usize, takes_kept: bool) -> Result<(), TryReserveError> {
        if self.words.is_empty() && takes_kept {
            if let Some(mut lent) = with_kept(|kept| kept.lend(len)).flatten() {
                lent.forget_first();
                lent.restore();
                *self = lent;
            }
        }
        if len <= self.size() {
            return Ok(());
        }
        let len = if len > LARGE / 2 { len.max(LARGE) } else { len };
        if len > MOST_KEPT {
            // one page that is kept can split the room for a large block
            with_kept(|kept| kept.idle.clear());
        }
        let words = len.div_ceil(WORD);
        self.words.try_reserve_exact(words - self.words.len())?;
        self.words.resize(words, 0);
        self.marks.resize(len.div_ceil(MARKED * WORD), 0);
        self.share = None;
        Ok(())
    }

    /// Marks a write to `[offset, offset + len)`.
    #[inline(always)]
    pub(super) fn mark(&mut self, offset: usize, len: usize) {
        if len == 0 {
            return;
        }
        let (first, last) = (offset / MARKED, (offset + len - 1) / MARKED);
        let marks = bytes_of(&mut self.marks);
        if first == last {
            marks[first] = 1;
        } else {
            marks[first..=last].fill(1);
        }
    }

    /// Takes, for a memory that has no buffer yet, one that holds these first contents, if any does.
    pub(super) fn take_waiting(&mut self, first: &Arc<Memory>) -> bool {
        let Some(mut lent) = with_kept(|kept| kept.lend_with(first)).flatten() else {
            return false;
        };
        lent.restore();
        *self = lent;
        true
    }

    /// Says that the buffer holds these first contents and nothing else: whatever is marked was
    /// marked when they were written.
    pub(super) fn set_first(&mut self, first: &Arc<Memory>) {
        let bytes = first.data.iter().map(|segment| segment.bytes.len()).sum();
        if bytes != 0 {
            let memory = first.clone();
            self.first = Some(First { memory, bytes });
            self.marks.fill(0);
        }
    }

    /// Leaves zeros as the first contents, and marks what is anything else.
    fn forget_first(&mut self) {
        if let Some(first) = self.first.take() {
            for DataSegment { offset, bytes } in &first.memory.data {
                self.mark(*offset as usize, bytes.len());
            }
        }
    }

    /// Puts the marked pieces back to the first contents, and marks nothing.
    fn restore(&mut self) {
        // the words of marks from the first that is not zero to the last
        let mut marked = self.marks.len()..self.marks.len();
        let words = self.words.chunks_mut(MARKED);
        for (at, (marks, pieces)) in self.marks.iter().zip(words).enumerate() {
            if *marks == 0 {
                continue;
            }
            marked = marked.start.min(at)..at + 1;
            for (mark, piece) in marks
                .to_ne_bytes()
                .iter()
                .zip(pieces.chunks_mut(MARKED / WORD))
            {
                if *mark != 0 {
                    piece.fill(0);
                }
            }
        }
        if let Some(first) = &self.first {
            let (buffer, marks) = (bytes_of(&mut self.words), bytes_of(&mut self.marks));
            // in their order, since a later segment covers an earlier one
            for DataSegment { offset, bytes } in &first.memory.data {
                let (start, end) = (*offset as usize, *offset as usize + bytes.len());
                let mut at = start;
                while at < end {
                    let mut behind = (at / MARKED + 1) * MARKED;
                    if marks[at / MARKED] != 0 {
                        // marked pieces that follow one another are one copy
                        while behind < end && marks[behind / MARKED] != 0 {
                            behind += MARKED;
                        }
                        let these = at..behind.min(end);
                        let source = these.start - start..these.end - start;
                        buffer[these].copy_from_slice(&bytes[source]);
                    }
                    at = behind;
                }
            }
        }
        self.marks[marked].fill(0);
    }

    /// Ends the memory: the buffer is kept, or goes back to the heap.
    pub(super) fn end(mut self) {
        if !self.words.is_empty() {
            with_kept(|kept| {
                if kept.admits(&mut self) {
                    kept.idle.push(self);
                }
            });
        }
    }
}

impl Kept {
    /// The idle buffer that holds `len` bytes and that others miss least: a small one, with few first
    /// contents that would have to be cleared now and copied again later.
    fn lend(&mut self, len: usize) -> Option<Buffer> {
        let fitting = self.idle.iter().enumerate();
        let (at, _) = fitting
            .filter(|(_, buffer)| buffer.size() >= len)
            .min_by_key(|(_, buffer)| {
                buffer.size() + buffer.first.as_ref().map_or(0, |first| first.bytes)
            })?;
        Some(self.idle.remove(at))
    }

    /// The idle buffer used last of those with these first contents.
    fn lend_with(&mut self, memory: &Arc<Memory>) -> Option<Buffer> {
        let holds = |buffer: &Buffer| {
            let first = buffer.first.as_ref();
            first.is_some_and(|first| Arc::ptr_eq(&first.memory, memory))
        };
        let at = self.idle.iter().rposition(holds)?;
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
        let size = ended.size();
        let idle: usize = self.idle.iter().map(|buffer| buffer.size()).sum();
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

/// Whether the idle buffers of this thread are all zeros once what is marked, their first contents
/// included, is cleared. They go back to the heap.
#[cfg(test)]
pub(crate) fn drain_zero_buffers() -> bool {
    let idle = with_kept(|kept| take(&mut kept.idle)).unwrap_or_default();
    idle.into_iter().all(|mut buffer| {
        buffer.forget_first();
        buffer.restore();
        buffer.words.iter().all(|word| *word == 0)
    })
}

#[cfg(test)]
mod tests;
