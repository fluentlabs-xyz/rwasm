use crate::types::Opcode;

/// The instruction pointer to the instruction of a function on the call stack.
///
/// rWasm bytecode is a trusted compiler artifact. Wasm validation and code generation establish
/// valid instruction targets, so movement and fetch remain unchecked on the execution path.
/// Do not use this pointer to execute arbitrary hand-built or decoded instruction streams. A proved
/// program does so for modules that `made_ready` has passed: it checks each target once.
#[derive(Debug, Copy, Clone, PartialEq)]
#[repr(transparent)]
pub(crate) struct InstructionPtr {
    /// The pointer to the instruction.
    pub(crate) ptr: *const Opcode,
}

/// It is safe to send an [`rwasm::engine::code_map::InstructionPtr`] to another thread.
///
/// The access to the pointed-to [`Opcode`] is read-only and
/// [`Opcode`] itself is [`Send`].
///
/// However, it is not safe to share an [`rwasm::engine::code_map::InstructionPtr`] between threads
/// due to their [`rwasm::engine::code_map::InstructionPtr::offset`] method which relinks the
/// internal pointer and is not synchronized.
unsafe impl Send for InstructionPtr {}

impl InstructionPtr {
    /// Creates a new [`rwasm::engine::code_map::InstructionPtr`] for `instr`.
    #[inline]
    pub(crate) fn new(ptr: *const Opcode) -> Self {
        Self { ptr }
    }

    /// Offset the [`rwasm::engine::code_map::InstructionPtr`] by the given value.
    ///
    /// # Safety
    ///
    /// The caller is responsible for calling this method only with valid
    /// offset values so that the [`rwasm::engine::code_map::InstructionPtr`] never points out of
    /// valid bounds of the instructions of the same compiled Wasm function.
    #[inline(always)]
    pub(crate) fn offset(&mut self, by: isize) {
        // SAFETY: Within Wasm bytecode execution we are guaranteed by
        //         Wasm validation and `rwasm` codegen to never run out
        //         of valid bounds using this method.
        self.ptr = unsafe { self.ptr.offset(by) };
    }

    #[inline(always)]
    pub(crate) fn add(&mut self, delta: usize) {
        // SAFETY: Within Wasm bytecode execution we are guaranteed by
        //         Wasm validation and `rwasm` codegen to never run out
        //         of valid bounds using this method.
        self.ptr = unsafe { self.ptr.add(delta) };
    }

    /// Returns the currently pointed at [`Opcode`].
    ///
    /// # Safety
    ///
    /// The caller is responsible for calling this method only when it is
    /// guaranteed that the [`rwasm::engine::code_map::InstructionPtr`] is validly pointing inside
    /// the boundaries of its associated compiled Wasm function.
    #[inline(always)]
    pub(crate) fn get(&self) -> Opcode {
        // SAFETY: Within Wasm bytecode execution we are guaranteed by
        //         Wasm validation and `rwasm` codegen to never run out
        //         of valid bounds using this method.
        unsafe { *self.ptr }
    }

    /// The word in which the operation `distance` places on holds its only operand. It is where that
    /// operation has it, whichever operation it is by now.
    ///
    /// # Safety
    ///
    /// That operation lies in the same module and has an operand of 32 bits.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    #[inline(always)]
    pub(crate) unsafe fn operand(&self, distance: usize) -> u32 {
        /// An operation with an operand of 32 bits, as `repr(u16)` lays out such a variant.
        #[repr(C)]
        struct Operation(u16, u32);
        // SAFETY: by the caller, `distance` places on lies an operation of this shape.
        unsafe { (*self.ptr.add(distance).cast::<Operation>()).1 }
    }

    #[cfg(feature = "tracing")]
    pub(crate) fn is_valid(self, max: u64) -> bool {
        self.ptr as u64 <= max
    }
}
