//! The registers of all open frames, one behind the other, and the places in them.

use crate::v2::{instruction::REGISTER_BYTES, Place, MAX_STACK_SLOTS};
use alloc::vec::Vec;

/// A place among the registers of all open frames, by its distance in bytes from the first of them. A
/// count of registers is none, and only [`Self::behind`] makes one of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Position(u32);

impl Position {
    /// Where the frame of the entry function starts.
    pub(super) const START: Self = Self(0);

    /// The place behind `registers` registers from here on.
    // no place lies more than a frame behind the window, so neither sum can wrap
    #[inline(always)]
    pub(super) fn behind(self, registers: u16) -> Self {
        Self(self.0 + u32::from(registers) * u32::from(REGISTER_BYTES))
    }

    /// The place `place` of the frame that starts here.
    #[inline(always)]
    pub(super) fn at(self, place: Place) -> Self {
        Self(self.0 + u32::from(place.bytes()))
    }

    #[inline(always)]
    pub(super) fn bytes(self) -> usize {
        self.0 as usize
    }

    fn register(self) -> usize {
        self.bytes() / usize::from(REGISTER_BYTES)
    }
}

/// The registers of a run. They start as those of the entry function, and grow with zeros up to
/// [`MAX_STACK_SLOTS`].
#[derive(Default)]
pub(super) struct Registers {
    words: Vec<u32>,
}

impl Registers {
    /// Those of a new run, all zero, whose entry function has `registers`.
    pub(super) fn start(&mut self, registers: u16) {
        self.words.clear();
        self.words.resize(registers.into(), 0);
    }

    /// Forgets what a run left.
    pub(super) fn clear(&mut self) {
        self.words.clear();
    }

    /// The first register. Growing moves it.
    pub(super) fn as_mut_ptr(&mut self) -> *mut u32 {
        self.words.as_mut_ptr()
    }

    /// The place behind the last register that there is.
    pub(super) fn end(&self) -> Position {
        // at most `MAX_STACK_SLOTS`
        Position::START.behind(self.words.len() as u16)
    }

    /// Makes room for a frame that ends at `end`, or `false` where that is behind the last register
    /// that there can be.
    #[cold]
    #[inline(never)]
    pub(super) fn reach(&mut self, end: Position) -> bool {
        let needed = end.register();
        if needed > MAX_STACK_SLOTS {
            return false;
        }
        let words = (2 * self.words.len()).clamp(needed, MAX_STACK_SLOTS);
        self.words.resize(words, 0);
        true
    }

    /// The `count` registers from `start` on.
    pub(super) fn window(&mut self, start: Position, count: usize) -> &mut [u32] {
        &mut self.words[start.register()..][..count]
    }
}
