use crate::{
    types::{TrapCode, UntypedValue},
    ExternRef, FuncRef, I64ValueSplit, Value, F32, F64, N_DEFAULT_STACK_SIZE, N_MAX_STACK_SIZE,
    N_STACK_TRAMPOLINE_HEADROOM,
};
use alloc::vec::Vec;
use core::fmt::Debug;
use wasmparser::ValType;

#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
mod cells;

#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
pub(crate) use cells::Cells;

#[cfg(test)]
std::thread_local! {
    /// Set by an access outside of the value stack.
    pub(crate) static OUTSIDE: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// How an access outside of the value stack ends, which only code with a wrong `StackCheck` makes.
///
/// A trap, and in a proved program the end of the program. How far the buffer reaches behind the
/// checked height is not the same in every interpreter, so another one may find the cell and go on,
/// and the trap would be a result that the chain does not have.
#[cold]
#[inline(never)]
pub(crate) fn outside_of_the_stack() -> TrapCode {
    #[cfg(target_os = "zkvm")]
    panic!("an access outside of the value stack: the compiler counted its height wrongly");
    #[cfg(test)]
    OUTSIDE.set(true);
    #[cfg(not(target_os = "zkvm"))]
    TrapCode::StackOverflow
}

/// The value stack used to execute Wasm bytecode.
///
/// # Note
///
/// The [`ValueStack`] implementation heavily relies on the prior
/// validation of the executed Wasm bytecode for correct execution.
///
/// # Storage
///
/// The cells live in a heap allocation of their own, never inline in this struct. The interpreter
/// works through a [`ValueStackPtr`], a raw pointer into the cells, while it keeps calling
/// `&mut self` methods such as [`ValueStack::sync_stack_ptr`] on the stack that handed the pointer
/// out. Under Stacked Borrows every one of those calls retags the whole struct, which invalidates
/// every raw pointer into it: with the cells stored inline (the stack used to be a `SmallVec`) each
/// such call was undefined behavior, and Miri rejected the interpreter's `return` and `call` paths.
/// A separate allocation is untouched by borrows of the struct, so a [`ValueStackPtr`] stays valid
/// until [`ValueStack::reserve`] reallocates the cells; see the validity rules on [`ValueStackPtr`].
#[derive(Clone)]
pub struct ValueStack {
    /// All currently live stack entries.
    entries: Vec<UntypedValue>,
    /// Index of the first free place in the stack.
    stack_ptr: usize,
    /// The maximum value stack height.
    ///
    /// # Note
    ///
    /// Extending the value stack beyond this limit during execution
    /// will cause a stack overflow trap.
    maximum_len: usize,
    /// The maximum stack height
    max_stack_height: usize,
    /// Sticky flag raised once an operation tried to address a cell outside the value stack.
    ///
    /// # Note
    ///
    /// The flag travels with the [`ValueStackPtr`] handed out by [`ValueStack::stack_ptr`] and
    /// comes back through [`ValueStack::sync_stack_ptr`], so the interpreter observes it no
    /// matter how often it re-derives its stack pointer.
    out_of_bounds: bool,
}

impl Debug for ValueStack {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ValueStack")
            .field("stack_ptr", &self.stack_ptr)
            .field("entries", &&self.entries[..self.stack_ptr])
            .finish()
    }
}

impl PartialEq for ValueStack {
    fn eq(&self, other: &Self) -> bool {
        self.stack_ptr == other.stack_ptr
            && self.entries[..self.stack_ptr] == other.entries[..other.stack_ptr]
    }
}

impl Eq for ValueStack {}

impl Extend<UntypedValue> for ValueStack {
    fn extend<I>(&mut self, iter: I)
    where
        I: IntoIterator<Item = UntypedValue>,
    {
        for item in iter {
            self.push(item)
        }
    }
}

impl Default for ValueStack {
    fn default() -> Self {
        // the frames the compiler accepts fit `N_MAX_STACK_SIZE`; the headroom is for the one
        // frame the compiler injects behind a Wasm instruction (an import trampoline or an i64
        // snippet) entered at that peak, see the constant
        Self::new(
            N_DEFAULT_STACK_SIZE,
            N_MAX_STACK_SIZE + N_STACK_TRAMPOLINE_HEADROOM,
        )
    }
}

impl ValueStack {
    /// Creates an empty [`ValueStack`] that does not allocate heap memor.
    ///
    /// # Note
    ///
    /// This is required for resumable functions to replace their
    /// proper stack with an inexpensive fake one.
    pub fn empty() -> Self {
        Self {
            entries: Vec::new(),
            stack_ptr: 0,
            maximum_len: 0,
            max_stack_height: 0,
            out_of_bounds: false,
        }
    }

    /// Returns `true` if some operation tried to address a cell outside the value stack.
    ///
    /// # Note
    ///
    /// The offending access was suppressed, so this only reports that the executed bytecode is
    /// invalid and that execution has to be aborted with [`TrapCode::StackOverflow`].
    pub fn is_out_of_bounds(&self) -> bool {
        self.out_of_bounds
    }

    pub fn max_stack_height(&self) -> usize {
        self.max_stack_height
    }

    /// The most entries that the stack may hold.
    #[cfg(feature = "proved-interpreter")]
    pub(crate) fn maximum_len(&self) -> usize {
        self.maximum_len
    }

    /// Returns the current [`ValueStackPtr`] of `self`.
    ///
    /// The returned [`ValueStackPtr`] points to the top most value on the [`ValueStack`].
    #[inline]
    pub fn stack_ptr(&mut self) -> ValueStackPtr {
        self.base_ptr().into_add(self.stack_ptr)
    }

    /// Calculates the length of the stack from a given stack pointer.
    pub fn stack_len(&mut self, sp: ValueStackPtr) -> usize {
        sp.offset_from(self.base_ptr()) as usize
    }

    /// Checks if the stack has overflowed based on the provided stack pointer.
    pub fn has_stack_overflowed(&mut self, sp: ValueStackPtr) -> bool {
        self.stack_len(sp) > self.maximum_len
    }

    /// Returns a slice of `UntypedValue` starting from the base pointer up to the given
    /// `ValueStackPtr` (exclusive).
    pub fn as_slice(&mut self) -> &mut [UntypedValue] {
        &mut self.entries[0..self.stack_ptr]
    }

    /// Dumps a portion of the value stack into a `Vec<UntypedValue>`.
    pub fn dump_stack(&mut self) -> Vec<UntypedValue> {
        debug_assert!(
            self.stack_ptr <= self.capacity(),
            "stack_ptr={}, capacity={}",
            self.stack_ptr,
            self.capacity()
        );
        let len = self.stack_ptr.min(self.capacity());
        self.entries[..len].to_vec()
    }

    /// Returns the base [`ValueStackPtr`] of `self`.
    ///
    /// The returned [`ValueStackPtr`] points to the first value on the [`ValueStack`].
    #[inline]
    fn base_ptr(&mut self) -> ValueStackPtr {
        let capacity = self.entries.len();
        // `Vec::as_mut_ptr` hands out the allocation's own pointer without going through a `&mut`
        // slice, so every pointer derived here carries the same tag and none of them is
        // invalidated by a later `&mut` borrow of the cells or of `self`.
        let mut base = ValueStackPtr::new(self.entries.as_mut_ptr(), capacity);
        if self.out_of_bounds {
            base.mark_out_of_bounds();
        }
        base
    }

    /// Synchronizes [`ValueStack`] with the new [`ValueStackPtr`].
    #[inline]
    pub fn sync_stack_ptr(&mut self, new_sp: ValueStackPtr) {
        let offset = new_sp.offset_from(self.base_ptr());
        debug_assert!(offset >= 0, "stack underflow: {}", offset);
        self.out_of_bounds |= new_sp.is_out_of_bounds();
        self.stack_ptr = offset.max(0) as usize;
        #[cfg(debug_assertions)]
        if self.stack_ptr > self.max_stack_height {
            self.max_stack_height = self.stack_ptr;
        }
    }

    #[cfg(debug_assertions)]
    pub(crate) fn check_max_stack_height(&mut self, sp: ValueStackPtr) {
        let offset = sp.offset_from(self.base_ptr());
        debug_assert!(offset >= 0, "stack underflow: {}", offset);
        if offset as usize > self.max_stack_height {
            self.max_stack_height = offset as usize;
        }
    }

    /// Returns `true` if the [`ValueStack`] is empty.
    pub fn is_empty(&self) -> bool {
        self.stack_ptr == 0
    }

    /// Creates a new empty [`ValueStack`].
    ///
    /// # Panics
    ///
    /// - If the `initial_len` is zero.
    /// - If the `initial_len` is greater than `maximum_len`.
    pub fn new(initial_len: usize, maximum_len: usize) -> Self {
        assert!(
            initial_len > 0,
            "cannot initialize the value stack with zero length",
        );
        assert!(
            initial_len <= maximum_len,
            "the initial value stack length is greater than the maximum value stack length",
        );
        let entries = alloc::vec![UntypedValue::default(); initial_len];
        Self {
            entries,
            stack_ptr: 0,
            maximum_len,
            max_stack_height: 0,
            out_of_bounds: false,
        }
    }

    /// Drops the last `depth` values on the [`ValueStack`].
    #[inline]
    pub fn drop(&mut self, depth: usize) {
        match self.stack_ptr.checked_sub(depth) {
            Some(stack_ptr) => self.stack_ptr = stack_ptr,
            None => {
                self.stack_ptr = 0;
                self.out_of_bounds = true;
            }
        }
    }

    /// Pushes the [`UntypedValue`] to the end of the [`ValueStack`].
    ///
    /// # Note
    ///
    /// - This operation heavily relies on the prior validation of the executed WebAssembly bytecode
    ///   for correctness.
    /// - Especially the stack-depth analysis during compilation with a manual stack extension
    ///   before function call prevents this procedure from panicking.
    #[inline]
    pub fn push(&mut self, entry: UntypedValue) {
        let Some(cell) = self.entries.get_mut(self.stack_ptr) else {
            self.out_of_bounds = true;
            return;
        };
        *cell = entry;
        self.stack_ptr += 1;
        #[cfg(test)]
        if self.stack_ptr > self.max_stack_height {
            self.max_stack_height = self.stack_ptr;
        }
    }

    #[inline]
    pub fn pop(&mut self) -> UntypedValue {
        let entry = self
            .stack_ptr
            .checked_sub(1)
            .and_then(|index| self.entries.get(index).copied());
        match entry {
            Some(entry) => {
                self.stack_ptr -= 1;
                entry
            }
            None => {
                self.out_of_bounds = true;
                UntypedValue::default()
            }
        }
    }

    /// Returns the capacity of the [`ValueStack`].
    pub(crate) fn capacity(&self) -> usize {
        self.entries.len()
    }

    /// The height up to which a `StackCheck` neither fails nor makes the buffer longer.
    #[cfg(feature = "proved-interpreter")]
    #[inline(always)]
    pub(crate) fn unchecked_len(&self) -> usize {
        self.capacity().min(self.maximum_len)
    }

    /// Returns the current length of the [`ValueStack`].
    pub(crate) fn len(&self) -> usize {
        self.stack_ptr
    }

    /// Reserves enough space for `additional` entries in the [`ValueStack`].
    ///
    /// # Note
    ///
    /// This allows efficiently operating on the [`ValueStack`] through
    /// [`ValueStackPtr`], which requires external resource management.
    ///
    /// Before executing a function, the interpreter calls this function
    /// to guarantee that enough space on the [`ValueStack`] exists for
    /// the correct execution to occur.
    /// For this to be working, we need a stack-depth analysis during Wasm
    /// compilation so that we are aware of all stack-depths for every
    /// function.
    pub fn reserve(&mut self, additional: usize) -> Result<(), TrapCode> {
        let new_len = self
            .len()
            .checked_add(additional)
            .filter(|&new_len| new_len <= self.maximum_len)
            .ok_or(TrapCode::StackOverflow)?;
        if new_len > self.capacity() {
            // Note: By extending the new length, we effectively double
            // the current value stack length and add the additional flat amount
            // on top. This avoids too many frequent reallocations.
            self.entries
                .extend(core::iter::repeat_n(UntypedValue::default(), new_len));
        }
        Ok(())
    }

    /// Extends the value stack by the `additional` number of zeros.
    ///
    /// # Errors
    ///
    /// If the value stack cannot fit `additional` stack values.
    pub fn extend_zeros(&mut self, additional: usize) {
        let cells = self
            .entries
            .get_mut(self.stack_ptr..)
            .and_then(|slice| slice.get_mut(..additional))
            .unwrap_or_else(|| panic!("did not reserve enough value stack space"));
        cells.fill(UntypedValue::default());
        self.stack_ptr += additional;
        #[cfg(test)]
        if self.stack_ptr > self.max_stack_height {
            self.max_stack_height = self.stack_ptr;
        }
    }

    /// Drains the remaining value stack.
    ///
    /// # Note
    ///
    /// This API is mostly used when writing results back to the
    /// caller after function execution has finished.
    #[inline]
    pub fn drain(&mut self) -> &[UntypedValue] {
        let len = self.stack_ptr;
        self.stack_ptr = 0;
        &self.entries[0..len]
    }

    /// Returns an exclusive slice to the last `depth` entries in the value stack.
    #[inline]
    pub fn peek_as_slice_mut(&mut self, depth: usize) -> &mut [UntypedValue] {
        let Some(start) = self.stack_ptr.checked_sub(depth) else {
            self.out_of_bounds = true;
            return &mut [];
        };
        let end = self.stack_ptr;
        &mut self.entries[start..end]
    }

    /// Clears the [`ValueStack`] entirely.
    ///
    /// # Note
    ///
    /// This is required since sometimes execution can halt in the middle of
    /// function execution which leaves the [`ValueStack`] in an unspecified
    /// state.
    /// Therefore, the [`ValueStack`] is required to be reset before
    /// function execution happens.
    pub fn reset(&mut self) {
        self.stack_ptr = 0;
        self.max_stack_height = 0;
        self.out_of_bounds = false;
    }
}

/// A pointer on the [`ValueStack`].
///
/// Allows for efficient mutable access to the values of the [`ValueStack`].
///
/// # Note
///
/// Every operation is bounds-checked against the `[src, end)` window of the underlying
/// [`ValueStack`] in **all** build profiles. Bytecode reaching outside that window neither reads
/// nor writes memory: the pointer is parked on the stack base and [`ValueStackPtr::
/// is_out_of_bounds`] starts reporting `true`, which the interpreter turns into a
/// [`TrapCode::StackOverflow`] before the next instruction runs.
///
/// # Validity
///
/// A [`ValueStackPtr`] addresses the cells the [`ValueStack`] owned when it was derived. It stays
/// valid across every `&mut` method of that stack, [`ValueStack::sync_stack_ptr`] and direct pushes
/// and pops included, with one exception: [`ValueStack::reserve`] may reallocate the cells, so the
/// interpreter derives a fresh pointer with [`ValueStack::stack_ptr`] right after each call to it.
/// Using a pointer after the stack was reserved past its capacity, or dropped, is a use after free.
///
/// [`ValueStack`]: super::ValueStack
#[derive(Debug, Copy, Clone)]
pub struct ValueStackPtr {
    src: *mut UntypedValue,
    ptr: *mut UntypedValue,
    end: *mut UntypedValue,
    out_of_bounds: bool,
}

unsafe impl Send for ValueStackPtr {}

impl ValueStackPtr {
    /// Creates a [`ValueStackPtr`] addressing the `capacity` cells starting at `ptr`.
    pub fn new(ptr: *mut UntypedValue, capacity: usize) -> ValueStackPtr {
        Self {
            src: ptr,
            ptr,
            end: ptr.wrapping_add(capacity),
            out_of_bounds: false,
        }
    }

    /// Returns `true` if some operation tried to address a cell outside the value stack.
    #[inline]
    pub fn is_out_of_bounds(self) -> bool {
        self.out_of_bounds
    }

    /// Records an out-of-bounds access and parks the pointer on the stack base.
    ///
    /// # Note
    ///
    /// Parking keeps every follow-up operation harmless until the interpreter observes the flag
    /// and traps.
    #[cold]
    #[inline]
    pub(crate) fn mark_out_of_bounds(&mut self) {
        self.out_of_bounds = true;
        self.ptr = self.src;
    }

    /// Returns the number of cells between the stack base and the current pointer.
    #[inline]
    fn len(self) -> usize {
        (self.ptr as usize - self.src as usize) / size_of::<UntypedValue>()
    }

    /// Returns the number of cells between the current pointer and the end of the stack.
    #[inline]
    fn spare(self) -> usize {
        (self.end as usize - self.ptr as usize) / size_of::<UntypedValue>()
    }

    /// Returns the cell `depth` entries below the current pointer if it is addressable.
    #[inline]
    fn cell_back(&mut self, depth: usize) -> Option<*mut UntypedValue> {
        if depth == 0 || depth > self.len() {
            self.mark_out_of_bounds();
            return None;
        }
        Some(self.ptr.wrapping_sub(depth))
    }

    /// Calculates the distance between two [`ValueStackPtr] in units of [`UntypedValue`].
    #[inline]
    pub fn offset_from(self, other: Self) -> isize {
        let distance = self.ptr as isize - other.ptr as isize;
        distance / size_of::<UntypedValue>() as isize
    }

    /// Returns the [`UntypedValue`] at the current stack pointer.
    #[must_use]
    #[inline]
    fn get(&mut self) -> UntypedValue {
        if self.ptr >= self.end {
            self.mark_out_of_bounds();
            return UntypedValue::default();
        }
        // SAFETY: the check above proves that `ptr` addresses a live cell of the value stack.
        unsafe { *self.ptr }
    }

    /// Writes `value` to the cell pointed at by [`ValueStackPtr`].
    #[inline]
    fn set(&mut self, value: UntypedValue) {
        if self.ptr >= self.end {
            self.mark_out_of_bounds();
            return;
        }
        // SAFETY: the check above proves that `ptr` addresses a live cell of the value stack.
        unsafe { *self.ptr = value };
    }

    /// Returns a [`ValueStackPtr`] with a pointer value increased by `delta`.
    ///
    /// # Note
    ///
    /// The amount of `delta` is in the number of bytes per [`UntypedValue`].
    #[must_use]
    #[inline]
    pub fn into_add(mut self, delta: usize) -> Self {
        self.inc_by(delta);
        self
    }

    /// Returns a [`ValueStackPtr`] with a pointer value decreased by `delta`.
    ///
    /// # Note
    ///
    /// The amount of `delta` is in the number of bytes per [`UntypedValue`].
    #[must_use]
    #[inline]
    pub fn into_sub(mut self, delta: usize) -> Self {
        self.dec_by(delta);
        self
    }

    /// Returns the last [`UntypedValue`] on the [`ValueStack`].
    ///
    /// # Note
    ///
    /// This has the same effect as [`ValueStackPtr::nth_back`]`(1)`.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    #[must_use]
    pub fn last(&mut self) -> UntypedValue {
        self.nth_back(1)
    }

    /// Peeks the entry at the given depth from the last entry.
    ///
    /// # Note
    ///
    /// Given a `depth` of 1 has the same effect as [`ValueStackPtr::last`].
    ///
    /// A `depth` of 0, or a depth reaching below the stack base, marks the pointer as out of
    /// bounds and yields a default value instead of reading memory.
    #[inline]
    #[must_use]
    pub fn nth_back(&mut self, depth: usize) -> UntypedValue {
        match self.cell_back(depth) {
            // SAFETY: `cell_back` only yields pointers to live cells of the value stack.
            Some(cell) => unsafe { *cell },
            None => UntypedValue::default(),
        }
    }

    /// Writes `value` to the n-th [`UntypedValue`] from the back.
    ///
    /// # Note
    ///
    /// Given a `depth` of 1 has the same effect as mutating [`ValueStackPtr::last`].
    ///
    /// A `depth` of 0, or a depth reaching below the stack base, marks the pointer as out of
    /// bounds and discards the write.
    #[inline]
    pub fn set_nth_back(&mut self, depth: usize, value: UntypedValue) {
        // SAFETY: `cell_back` only yields pointers to live cells of the value stack.
        if let Some(cell) = self.cell_back(depth) {
            unsafe { *cell = value }
        }
    }

    /// Bumps the [`ValueStackPtr`] of `self` by `delta`.
    #[inline]
    fn inc_by(&mut self, delta: usize) {
        if delta > self.spare() {
            self.mark_out_of_bounds();
            return;
        }
        self.ptr = self.ptr.wrapping_add(delta);
    }

    /// Decreases the [`ValueStackPtr`] of `self` by `delta`.
    #[inline]
    fn dec_by(&mut self, delta: usize) {
        if delta > self.len() {
            self.mark_out_of_bounds();
            return;
        }
        self.ptr = self.ptr.wrapping_sub(delta);
    }

    /// convert stack pointer to the address number
    #[cfg(feature = "tracing")]
    pub fn to_relative_address(&self) -> u32 {
        let offset = (self.ptr as usize)
            .checked_sub(self.src as usize)
            .unwrap_or_else(|| unreachable!("stack pointer is below stack base"));
        let offset = offset / size_of::<UntypedValue>();
        let offset = (offset as u32)
            .checked_mul(crate::mem_index::UNIT)
            .unwrap_or_else(|| unreachable!("stack pointer offset exceeds u32"));
        crate::mem_index::SP_START
            .checked_sub(offset)
            .unwrap_or_else(|| unreachable!("stack pointer exceeds trace stack range"))
    }

    /// Pushes the `T` to the end of the [`ValueStack`].
    ///
    /// # Note
    ///
    /// - This operation heavily relies on the prior validation of the executed WebAssembly bytecode
    ///   for correctness.
    /// - Especially the stack-depth analysis during compilation with a manual stack extension
    ///   before function call prevents this procedure from panicking.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    pub fn push_as<T>(&mut self, value: T)
    where
        T: Into<UntypedValue>,
    {
        self.push(value.into())
    }

    /// Pushes the [`UntypedValue`] to the end of the [`ValueStack`].
    ///
    /// # Note
    ///
    /// - This operation heavily relies on the prior validation of the executed WebAssembly bytecode
    ///   for correctness.
    /// - Especially the stack-depth analysis during compilation with a manual stack extension
    ///   before function call prevents this procedure from panicking.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    pub fn push(&mut self, value: UntypedValue) {
        self.set(value);
        self.inc_by(1);
    }

    /// Drops the last [`UntypedValue`] from the [`ValueStack`].
    ///
    /// # Note
    ///
    /// This operation heavily relies on the prior validation of
    /// the executed WebAssembly bytecode for correctness.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    #[allow(clippy::should_implement_trait)]
    pub fn drop(&mut self) {
        self.dec_by(1);
    }

    #[inline]
    pub fn drop_n(&mut self, n: usize) {
        self.dec_by(n);
    }

    /// Pops the last [`UntypedValue`] from the [`ValueStack`] as `T`.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    pub fn pop_as<T>(&mut self) -> T
    where
        T: From<UntypedValue>,
    {
        T::from(self.pop())
    }

    /// Pops the last [`UntypedValue`] from the [`ValueStack`].
    ///
    /// # Note
    ///
    /// This operation heavily relies on the prior validation of
    /// the executed WebAssembly bytecode for correctness.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    pub fn pop(&mut self) -> UntypedValue {
        self.dec_by(1);
        self.get()
    }

    /// Pops the last pair of [`UntypedValue`] from the [`ValueStack`].
    ///
    /// # Note
    ///
    /// This operation heavily relies on the prior validation of
    /// the executed WebAssembly bytecode for correctness.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    pub fn pop2(&mut self) -> (UntypedValue, UntypedValue) {
        let rhs = self.pop();
        let lhs = self.pop();
        (lhs, rhs)
    }

    /// Pops the last triple of [`UntypedValue`] from the [`ValueStack`].
    ///
    /// # Note
    ///
    /// This operation heavily relies on the prior validation of
    /// the executed WebAssembly bytecode for correctness.
    ///
    /// [`ValueStack`]: super::ValueStack
    #[inline]
    pub fn pop3(&mut self) -> (UntypedValue, UntypedValue, UntypedValue) {
        let (snd, trd) = self.pop2();
        let fst = self.pop();
        (fst, snd, trd)
    }

    /// Evaluates the given closure `f` for the top most stack value.
    #[inline]
    pub fn eval_top<F>(&mut self, f: F)
    where
        F: FnOnce(UntypedValue) -> UntypedValue,
    {
        let last = self.nth_back(1);
        self.set_nth_back(1, f(last))
    }

    /// Evaluates the given closure `f` for the 2 top most stack values.
    #[inline]
    pub fn eval_top2<F>(&mut self, f: F)
    where
        F: FnOnce(UntypedValue, UntypedValue) -> UntypedValue,
    {
        let rhs = self.pop();
        let lhs = self.nth_back(1);
        self.set_nth_back(1, f(lhs, rhs));
    }

    /// Evaluates the given closure `f` for the 3 top most stack values.
    #[inline]
    pub fn eval_top3<F>(&mut self, f: F)
    where
        F: FnOnce(UntypedValue, UntypedValue, UntypedValue) -> UntypedValue,
    {
        let (e2, e3) = self.pop2();
        let e1 = self.nth_back(1);
        self.set_nth_back(1, f(e1, e2, e3));
    }

    /// Evaluates the given fallible closure `f` for the top most stack value.
    ///
    /// # Errors
    ///
    /// If the closure execution fails.
    #[inline]
    pub fn try_eval_top<F>(&mut self, f: F) -> Result<(), TrapCode>
    where
        F: FnOnce(UntypedValue) -> Result<UntypedValue, TrapCode>,
    {
        let last = self.nth_back(1);
        self.set_nth_back(1, f(last)?);
        Ok(())
    }

    /// Evaluates the given fallible closure `f` for the 2 top most stack values.
    ///
    /// # Errors
    ///
    /// If the closure execution fails.
    #[inline]
    pub fn try_eval_top2<F>(&mut self, f: F) -> Result<(), TrapCode>
    where
        F: FnOnce(UntypedValue, UntypedValue) -> Result<UntypedValue, TrapCode>,
    {
        let rhs = self.pop();
        let lhs = self.nth_back(1);
        self.set_nth_back(1, f(lhs, rhs)?);
        Ok(())
    }

    pub fn push_f32(&mut self, value: F32) {
        self.push(value.into());
    }

    pub fn pop_f32(&mut self) -> F32 {
        self.pop().as_f32()
    }

    pub fn push_f64(&mut self, value: F64) {
        let bits = value.to_bits();
        let lo = bits as i32;
        self.push(lo.into());
        let hi = (bits >> 32) as i32;
        self.push(hi.into());
    }

    pub fn pop_f64(&mut self) -> F64 {
        let (lo, hi) = self.pop2();
        F64::from_bits(((hi.as_u64()) << 32) | (lo.as_u64()))
    }

    pub fn push_value(&mut self, value: &Value) {
        match value {
            Value::I32(value) => self.push_i32(*value),
            Value::I64(value) => self.push_i64(*value),
            Value::F32(value) => self.push_f32(*value),
            Value::F64(value) => self.push_f64(*value),
            Value::FuncRef(value) => self.push_i32(value.0 as i32),
            Value::ExternRef(value) => self.push_i32(value.0 as i32),
        }
    }

    pub fn push_i32(&mut self, value: i32) {
        self.push(value.into());
    }

    pub fn pop_value(&mut self, value_type: ValType) -> Value {
        match value_type {
            ValType::I32 => Value::I32(self.pop_i32()),
            ValType::I64 => Value::I64(self.pop_i64()),
            ValType::F32 => Value::F32(self.pop_f32()),
            ValType::F64 => Value::F64(self.pop_f64()),
            ValType::V128 => unreachable!("can't invoke syscall with v128"),
            ValType::FUNCREF => Value::FuncRef(FuncRef::new(self.pop_i32() as u32)),
            ValType::EXTERNREF => Value::ExternRef(ExternRef::new(self.pop_i32() as u32)),
            ValType::Ref(_) => unreachable!("can't invoke syscall with a typed reference"),
        }
    }

    pub fn pop_i32(&mut self) -> i32 {
        self.pop().as_i32()
    }

    pub fn push_i64(&mut self, value: i64) {
        let (lo, hi) = value.split_into_i32_tuple();
        self.push(lo.into());
        self.push(hi.into());
    }

    pub fn pop_i64(&mut self) -> i64 {
        let (lo, hi) = self.pop2();
        (hi.as_i64() << 32) | lo.as_i64()
    }

    /// Pushes a 128-bit value as two `i64` words, the low word first, so the high word ends up
    /// on top: the layout of a wide-arithmetic (lo, hi) result.
    pub fn push_i128(&mut self, value: i128) {
        self.push_i64(value as i64);
        self.push_i64((value >> 64) as i64);
    }

    /// Pops a 128-bit value pushed as two `i64` words, the high word on top.
    pub fn pop_i128(&mut self) -> i128 {
        let hi = self.pop_i64();
        let lo = self.pop_i64();
        ((hi as i128) << 64) | (lo as u64 as i128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmparser::RefType;

    /// Syscall signatures carry `i32`, `i64`, floats, `funcref` and `externref`; the runtime
    /// models no other reference type, so popping one is a host-side programming error.
    #[test]
    #[should_panic(expected = "typed reference")]
    fn pop_value_of_unsupported_reference_type_panics() {
        let mut stack = ValueStack::default();
        let mut sp = stack.stack_ptr();
        sp.push(UntypedValue::from(0u32));
        let _ = sp.pop_value(ValType::Ref(RefType::FUNC));
    }

    fn val(x: u32) -> UntypedValue {
        UntypedValue::from(x)
    }

    /// The interpreter keeps a [`ValueStackPtr`] across `&mut self` calls on the stack it was
    /// derived from: `visit_return` and `visit_call` sync the pointer back and keep popping through
    /// it, and the debug loop re-measures the height after every instruction. Under Stacked
    /// Borrows every such call retags the whole `ValueStack`, so the cells must not live inside the
    /// struct. This is the exact sequence Miri reported on `devel`, and it is what pins the stack
    /// to heap storage: run it with `cargo miri test --lib value_stack`.
    #[test]
    fn stack_ptr_survives_mutable_borrows_of_the_stack() {
        let mut stack = ValueStack::default();
        let mut sp = stack.stack_ptr();
        sp.push(val(1));
        sp.push(val(2));

        // every accounting entry point the executor calls while `sp` is live
        stack.sync_stack_ptr(sp);
        assert_eq!(stack.stack_len(sp), 2);
        assert!(!stack.has_stack_overflowed(sp));
        stack.reserve(1).unwrap(); // fits the capacity, so the cells stay where they are
        #[cfg(debug_assertions)]
        stack.check_max_stack_height(sp);

        // direct accesses through the stack and through a `&mut` slice of its cells
        stack.push(val(3));
        stack.peek_as_slice_mut(1)[0] = val(30);
        assert_eq!(stack.pop(), val(30));
        assert_eq!(stack.dump_stack(), alloc::vec![val(1), val(2)]);

        // the pointer handed out before all of that is still usable
        sp.push(val(4));
        assert_eq!(sp.nth_back(1), val(4));
        assert_eq!(sp.nth_back(3), val(1));
        stack.sync_stack_ptr(sp);
        assert_eq!(sp.pop(), val(4));
        assert_eq!(sp.pop(), val(2));
        assert_eq!(sp.pop(), val(1));
        assert!(!sp.is_out_of_bounds());
        stack.sync_stack_ptr(sp);
        assert!(stack.is_empty());
    }

    /// `reserve` is the one call that may move the cells; the executor derives a fresh pointer
    /// right after it and the fresh pointer must see everything written through the old one.
    #[test]
    fn stack_ptr_re_derived_after_a_growing_reserve_sees_the_values() {
        let mut stack = ValueStack::new(2, 64);
        let mut sp = stack.stack_ptr();
        sp.push(val(1));
        sp.push(val(2));
        stack.sync_stack_ptr(sp);
        assert_eq!(stack.capacity(), 2);

        stack.reserve(32).unwrap();
        assert!(stack.capacity() >= 34);

        let mut sp = stack.stack_ptr();
        assert_eq!(stack.stack_len(sp), 2);
        sp.push(val(3));
        assert_eq!(sp.pop(), val(3));
        assert_eq!(sp.pop(), val(2));
        assert_eq!(sp.pop(), val(1));
        assert!(!sp.is_out_of_bounds());
    }
}
