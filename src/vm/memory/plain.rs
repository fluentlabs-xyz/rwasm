//! The buffer of a memory where none is kept.
#[cfg(target_endian = "little")]
use crate::v2::Memory;
#[cfg(all(feature = "memory-pool", unix))]
use crate::MemorySlot;
#[cfg(target_endian = "little")]
use alloc::sync::Arc;
use alloc::{collections::TryReserveError, vec, vec::Vec};
#[cfg(not(all(feature = "memory-pool", unix)))]
use core::marker::PhantomData;

/// The bytes of a memory, exactly as many as it has. They stand in words, so that the first one
/// lies where a word may.
#[derive(Default)]
pub(super) struct Buffer {
    words: Vec<u32>,
}

/// What a store of the interpreter's loop marks: the pages of a pooled slot, if the memory has one.
#[cfg(target_endian = "little")]
pub(super) struct Marks<'m> {
    #[cfg(all(feature = "memory-pool", unix))]
    pub(super) slot: Option<&'m mut MemorySlot>,
    #[cfg(not(all(feature = "memory-pool", unix)))]
    pub(super) memory: PhantomData<&'m mut Buffer>,
}

#[cfg(target_endian = "little")]
impl Marks<'_> {
    /// Marks a store of `SIZE` bytes at `at`.
    ///
    /// # Safety
    ///
    /// The memory has these bytes.
    #[inline(always)]
    pub(super) unsafe fn mark<const SIZE: usize>(&mut self, at: usize) {
        #[cfg(all(feature = "memory-pool", unix))]
        if let Some(slot) = &mut self.slot {
            slot.mark_dirty(at, SIZE);
        }
        #[cfg(not(all(feature = "memory-pool", unix)))]
        let _ = at;
    }
}

impl Buffer {
    /// A new buffer for a memory that starts with `len` bytes.
    pub(super) fn zeroed(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(size_of::<u32>())],
        }
    }

    /// The first byte of the buffer, aligned as a word is.
    pub(super) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.words.as_mut_ptr().cast()
    }

    /// Makes room for a memory of `len` bytes, no fewer than it has.
    ///
    /// # Errors
    ///
    /// Where the heap has no room; the buffer is then what it was.
    pub(super) fn try_grow(
        &mut self,
        len: usize,
        _takes_kept: bool,
    ) -> Result<(), TryReserveError> {
        let words = len.div_ceil(size_of::<u32>());
        let more = words.saturating_sub(self.words.len());
        self.words.try_reserve_exact(more)?;
        self.words.resize(words, 0);
        Ok(())
    }

    /// No buffer waits with the first contents of a memory.
    #[cfg(target_endian = "little")]
    pub(super) fn take_waiting(&mut self, _first: &Arc<Memory>) -> bool {
        false
    }

    /// Nothing asks for them, since the buffer ends with its memory.
    #[cfg(target_endian = "little")]
    pub(super) fn set_first(&mut self, _first: &Arc<Memory>) {}

    /// Nothing is marked, since the buffer ends with its memory.
    #[inline(always)]
    pub(super) fn mark(&mut self, _offset: usize, _len: usize) {}
}
