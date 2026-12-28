//! The linear memory as the interpreter's loop holds it between two operations that may change it.
use super::Marks;
use crate::{TrapCode, UntypedValue};
use core::{hint::black_box, ptr::NonNull};

const PAGE_SIZE: u32 = 65536;

/// The memory's base, length and marks, for the loads and stores of the loop. It borrows the
/// memory, so nothing else can reach it while the view is in use, and none of the three can change.
pub(crate) struct View<'m> {
    /// The first byte of the memory, aligned as a word is.
    base: NonNull<u8>,
    /// The accessible bytes: whole pages, at most 2^31 bytes.
    len: u32,
    marks: Marks<'m>,
}

impl<'m> View<'m> {
    /// # Safety
    ///
    /// For as long as `marks` borrows them, `len` bytes at `base`, which lies on a word, are those
    /// of a memory whose marks these are, and nothing else reaches them.
    #[inline(always)]
    pub(super) unsafe fn new(base: NonNull<u8>, len: usize, marks: Marks<'m>) -> Self {
        Self {
            base,
            // a memory that is larger than its limit allows would only seem smaller
            len: len as u32,
            marks,
        }
    }

    #[inline(always)]
    pub(crate) fn pages(&self) -> u32 {
        self.len / PAGE_SIZE
    }

    /// Where the `SIZE` bytes at `address + offset` begin, all of which the memory has.
    #[inline(always)]
    fn at<const SIZE: u32>(&self, address: UntypedValue, offset: u32) -> Result<usize, TrapCode> {
        let at = address.to_bits().wrapping_add(offset);
        if at < offset || at >= self.len || self.len - at < SIZE {
            return Err(out_of_bounds());
        }
        Ok(at as usize)
    }

    /// An i64 at an address that is a multiple of four is two accesses of the machine, any other
    /// one is one for each byte.
    #[inline(always)]
    pub(crate) fn load64(&self, address: UntypedValue, offset: u32) -> Result<u64, TrapCode> {
        let at = self.at::<8>(address, offset)?;
        // SAFETY: the memory has the eight bytes, and `base` is aligned as a word is, so a multiple
        // of four is aligned for one.
        unsafe {
            let place = self.base.add(at);
            if !at.is_multiple_of(size_of::<u32>()) {
                return Ok(load_unaligned(place));
            }
            let words = place.cast::<u32>();
            let (low, high) = (words.read(), words.add(1).read());
            Ok(u64::from(high) << 32 | u64::from(low))
        }
    }

    #[inline(always)]
    pub(crate) fn store64(
        &mut self,
        address: UntypedValue,
        offset: u32,
        value: u64,
    ) -> Result<(), TrapCode> {
        let at = self.at::<8>(address, offset)?;
        // SAFETY: as for the load; the view is the only way to the memory.
        unsafe {
            self.marks.mark::<8>(at);
            let place = self.base.add(at);
            if at.is_multiple_of(size_of::<u32>()) {
                let words = place.cast::<u32>();
                words.write(value as u32);
                words.add(1).write((value >> 32) as u32);
            } else {
                place.cast::<u64>().write_unaligned(value);
            }
        }
        Ok(())
    }
}

/// The trap of an access that the memory does not have. The optimizer does not get to see which it
/// is: it would put the constant into its register ahead of the test, for every access.
#[cold]
#[inline(never)]
fn out_of_bounds() -> TrapCode {
    black_box(TrapCode::MemoryOutOfBounds)
}

/// # Safety
///
/// `place` points at eight bytes to read.
#[inline(never)]
unsafe fn load_unaligned(place: NonNull<u8>) -> u64 {
    // SAFETY: the caller vouches for the eight bytes.
    unsafe { place.cast::<u64>().read_unaligned() }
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
                    let number = (value.to_bits() as $number).to_le();
                    // SAFETY: as for the load; the view is the only way to the memory.
                    unsafe {
                        self.marks.mark::<SIZE>(at);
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
