//! The linear memory as the interpreter's loop holds it between two operations that may change it.
use super::{kept::MARKED, GlobalMemory};
use crate::{TrapCode, UntypedValue};
use core::marker::PhantomData;

const PAGE_SIZE: u32 = 65536;

/// The memory's base, length and marks, for loads and stores of single words. Nothing else can
/// reach the memory while the view lives, so none of the three can change.
pub(crate) struct View<'m> {
    /// The first byte of the memory, aligned as a word is.
    base: *mut u8,
    /// The accessible bytes: whole pages, at most 2^31 bytes.
    len: u32,
    /// A mark for each [`MARKED`] bytes of the buffer, which has `len` bytes or more.
    marks: *mut u8,
    memory: PhantomData<&'m mut GlobalMemory>,
}

impl GlobalMemory {
    #[inline(always)]
    pub(crate) fn view(&mut self) -> View<'_> {
        View {
            base: self.base.as_ptr(),
            len: self.len as u32,
            marks: self.buffer.marks(),
            memory: PhantomData,
        }
    }
}

impl View<'_> {
    #[inline(always)]
    pub(crate) fn pages(&self) -> u32 {
        self.len / PAGE_SIZE
    }

    /// Where the `SIZE` bytes at `address + offset` begin, all of which the memory has.
    #[inline(always)]
    fn at<const SIZE: u32>(&self, address: UntypedValue, offset: u32) -> Result<usize, TrapCode> {
        let at = address.to_bits().wrapping_add(offset);
        if at < offset || at >= self.len || self.len - at < SIZE {
            return Err(TrapCode::MemoryOutOfBounds);
        }
        Ok(at as usize)
    }

    /// Marks a store of `SIZE` bytes at `at`, which the memory has.
    #[inline(always)]
    fn mark<const SIZE: usize>(&mut self, at: usize) {
        // SAFETY: the marks cover the whole buffer, and it holds the bytes of the store.
        unsafe {
            *self.marks.add(at / MARKED) = 1;
            if !at.is_multiple_of(SIZE) {
                *self.marks.add((at + SIZE - 1) / MARKED) = 1;
            }
        }
    }
}

/// A load and a store of each size. An address that is a multiple of the size is one access of the
/// machine, any other is one for each byte.
macro_rules! accesses {
    ($($load:ident, $store:ident: $number:ty;)*) => {
        impl View<'_> {
            $(
                #[inline(always)]
                pub(crate) fn $load(
                    &self,
                    address: UntypedValue,
                    offset: u32,
                ) -> Result<$number, TrapCode> {
                    const SIZE: usize = size_of::<$number>();
                    let at = self.at::<{ SIZE as u32 }>(address, offset)?;
                    // SAFETY: the memory has the bytes, and all bytes are a number. `base` is
                    // aligned as a word is, so an address divisible by `SIZE` is aligned.
                    let number = unsafe {
                        let place = self.base.add(at).cast::<$number>();
                        if at.is_multiple_of(SIZE) { place.read() } else { place.read_unaligned() }
                    };
                    Ok(<$number>::from_le(number))
                }

                #[inline(always)]
                pub(crate) fn $store(
                    &mut self,
                    address: UntypedValue,
                    offset: u32,
                    value: UntypedValue,
                ) -> Result<(), TrapCode> {
                    const SIZE: usize = size_of::<$number>();
                    let at = self.at::<{ SIZE as u32 }>(address, offset)?;
                    self.mark::<SIZE>(at);
                    let number = (value.to_bits() as $number).to_le();
                    // SAFETY: as for the load; the view is the only way to the memory.
                    unsafe {
                        let place = self.base.add(at).cast::<$number>();
                        if at.is_multiple_of(SIZE) { place.write(number) } else { place.write_unaligned(number) }
                    }
                    Ok(())
                }
            )*
        }
    };
}

accesses! {
    load, store: u32;
    load16, store16: u16;
    load8, store8: u8;
}
