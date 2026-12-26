//! The value stack as the interpreter's loop holds it between two operations that may move it.
use super::{outside_of_the_stack, ValueStack, ValueStackPtr};
use crate::{TrapCode, UntypedValue};
use core::marker::PhantomData;

/// The window of the value stack and its top. Every access is held against the window that a
/// [`ValueStackPtr`] has, before anything changes, and one outside ends as the
/// interpreter ends for its flag: [`outside_of_the_stack`].
///
/// `base <= top <= end` at every moment, in steps of whole cells.
pub(crate) struct Cells<'s> {
    base: *mut UntypedValue,
    /// The first free cell.
    top: *mut UntypedValue,
    end: *mut UntypedValue,
    stack: PhantomData<&'s mut ValueStack>,
}

impl<'s> Cells<'s> {
    /// The cells of `stack` below and above `sp`, a pointer that was derived from it as it is now.
    #[inline(always)]
    pub(crate) fn new(stack: &'s mut ValueStack, sp: ValueStackPtr) -> Self {
        debug_assert_eq!(stack.entries.as_mut_ptr(), sp.src);
        debug_assert!(!sp.is_out_of_bounds());
        Self {
            base: sp.src,
            top: sp.ptr,
            end: sp.end,
            stack: PhantomData,
        }
    }

    #[inline(always)]
    pub(crate) fn stack_ptr(&self) -> ValueStackPtr {
        ValueStackPtr {
            src: self.base,
            ptr: self.top,
            end: self.end,
            out_of_bounds: false,
        }
    }

    /// The number of cells below the top.
    #[inline(always)]
    pub(crate) fn height(&self) -> usize {
        (self.top as usize - self.base as usize) / size_of::<UntypedValue>()
    }

    /// Asks for `N` free cells above the top.
    #[inline(always)]
    pub(crate) fn room<const N: usize>(&self) -> Result<(), TrapCode> {
        if self.end as usize - (self.top as usize) < N * size_of::<UntypedValue>() {
            return Err(outside_of_the_stack());
        }
        Ok(())
    }

    /// Takes the `N` topmost cells, the deepest first, and puts what `f` makes of them in their place.
    /// Nothing changes where `f` traps.
    #[inline(always)]
    pub(crate) fn replace<const N: usize, const M: usize>(
        &mut self,
        f: impl FnOnce([UntypedValue; N]) -> Result<[UntypedValue; M], TrapCode>,
    ) -> Result<(), TrapCode> {
        const { assert!(M <= N) };
        if (self.top as usize - self.base as usize) < N * size_of::<UntypedValue>() {
            return Err(outside_of_the_stack());
        }
        // SAFETY: the window has `N` cells below the top, and so `M`; a cell is a `u32` in memory.
        unsafe {
            let first = self.top.sub(N);
            first
                .cast::<[UntypedValue; M]>()
                .write(f(first.cast::<[UntypedValue; N]>().read())?);
            self.top = first.add(M);
        }
        Ok(())
    }

    /// Takes the topmost cell.
    #[inline(always)]
    pub(crate) fn pop(&mut self) -> Result<UntypedValue, TrapCode> {
        let mut value = UntypedValue::default();
        self.replace(|[top]| {
            value = top;
            Ok([])
        })?;
        Ok(value)
    }

    /// Puts `values` on the stack, the first one deepest.
    #[inline(always)]
    pub(crate) fn push<const N: usize>(
        &mut self,
        values: [UntypedValue; N],
    ) -> Result<(), TrapCode> {
        self.room::<N>()?;
        // SAFETY: the window has `N` cells above the top.
        unsafe {
            self.top.cast::<[UntypedValue; N]>().write(values);
            self.top = self.top.add(N);
        }
        Ok(())
    }

    /// The local at `depth` as it is found once `value` lies on the stack, with room for both. The top
    /// does not move.
    #[inline(always)]
    pub(crate) fn local_above(
        &mut self,
        value: UntypedValue,
        depth: u32,
    ) -> Result<UntypedValue, TrapCode> {
        self.room::<2>()?;
        // SAFETY: the window has two cells above the top. `raised` lives no longer than this call,
        // and its top is within the window.
        unsafe {
            *self.top = value;
            let raised = Cells {
                top: self.top.add(1),
                ..*self
            };
            raised.local(depth)
        }
    }

    /// Puts `count` zeros on the stack.
    #[inline(always)]
    pub(crate) fn push_zeros(&mut self, count: usize) -> Result<(), TrapCode> {
        let free = (self.end as usize - self.top as usize) / size_of::<UntypedValue>();
        if count > free {
            return Err(outside_of_the_stack());
        }
        // SAFETY: the window has `count` cells above the top.
        unsafe {
            self.top.write_bytes(0, count);
            self.top = self.top.add(count);
        }
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn drop_cells(&mut self, count: usize) -> Result<(), TrapCode> {
        if count > self.height() {
            return Err(outside_of_the_stack());
        }
        // SAFETY: the window has `count` cells below the top.
        self.top = unsafe { self.top.sub(count) };
        Ok(())
    }

    /// The cell `depth` places below the top, 1 for the topmost.
    #[inline(always)]
    fn cell(&self, depth: u32) -> Result<*mut UntypedValue, TrapCode> {
        let height = self.top as usize - self.base as usize;
        let distance = (depth as usize).wrapping_mul(size_of::<UntypedValue>());
        let at = height.wrapping_sub(distance);
        // No distance and one that is too large both leave `at` at `height` or above. The product does
        // not overflow, for `made_ready` lets no depth pass that would do so on 32 bits.
        if at >= height {
            return Err(outside_of_the_stack());
        }
        Ok(self.base.wrapping_byte_add(at))
    }

    #[inline(always)]
    pub(crate) fn local(&self, depth: u32) -> Result<UntypedValue, TrapCode> {
        let cell = self.cell(depth)?;
        // SAFETY: `cell` gives cells of the window alone.
        Ok(unsafe { *cell })
    }

    #[inline(always)]
    pub(crate) fn set_local(&mut self, depth: u32, value: UntypedValue) -> Result<(), TrapCode> {
        let cell = self.cell(depth)?;
        // SAFETY: `cell` gives cells of the window alone.
        unsafe { *cell = value };
        Ok(())
    }
}
