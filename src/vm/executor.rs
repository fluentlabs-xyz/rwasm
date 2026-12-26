mod alu;
mod control_flow;
#[cfg(feature = "proved-interpreter")]
mod direct_i64;
#[cfg(feature = "fpu")]
mod fpu;
mod memory;
#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
mod registers;
mod stack;
mod system;
mod table;

use crate::{
    types::{AddressOffset, TableIdx, UntypedValue},
    vm::value_stack::outside_of_the_stack,
    CallStack, InstructionPtr, Opcode, RwasmCaller, RwasmModule, RwasmStore, SysFuncIdx, TrapCode,
    TypedCaller, Value, ValueStack, ValueStackPtr,
};
use smallvec::SmallVec;

/// The `RwasmExecutor` struct is a foundational component for executing WebAssembly modules
/// in the `rwasm` runtime environment. It acts as the primary execution object, coordinating
/// the state and execution flow of a WebAssembly module.
pub struct RwasmExecutor<'a, T: 'static> {
    pub(crate) module: &'a RwasmModule,
    pub(crate) value_stack: &'a mut ValueStack,
    pub(crate) sp: ValueStackPtr,
    pub(crate) call_stack: &'a mut CallStack,
    pub(crate) ip: InstructionPtr,
    pub(crate) store: &'a mut RwasmStore<T>,
}

impl<'a, T> RwasmExecutor<'a, T> {
    /// Creates an executor positioned at the module's initialization prologue.
    pub fn entrypoint(
        module: &'a RwasmModule,
        value_stack: &'a mut ValueStack,
        call_stack: &'a mut CallStack,
        store: &'a mut RwasmStore<T>,
    ) -> Self {
        let sp = value_stack.stack_ptr();
        let ip = InstructionPtr::new(module.code_section.as_ptr());
        Self::new(module, value_stack, sp, call_stack, ip, store)
    }

    /// Reconstructs an executor from fresh or parked stacks and an instruction position.
    pub(crate) fn new(
        module: &'a RwasmModule,
        value_stack: &'a mut ValueStack,
        sp: ValueStackPtr,
        call_stack: &'a mut CallStack,
        ip: InstructionPtr,
        store: &'a mut RwasmStore<T>,
    ) -> Self {
        Self {
            module,
            value_stack,
            sp,
            call_stack,
            ip,
            store,
        }
    }

    /// Returns the current instruction's offset in this module's code section.
    pub fn program_counter(&self) -> u32 {
        let ip = self.ip.ptr as usize;
        let base = self.module.code_section.as_ptr() as usize;
        if ip < base {
            unreachable!(
                "program counter negative: ip={:?}, base={:?}",
                self.ip,
                self.module.code_section.as_ptr()
            );
        }
        let diff = ip - base;
        debug_assert_eq!(diff % size_of::<Opcode>(), 0);
        let pc = diff / size_of::<Opcode>();
        debug_assert!(pc <= self.module.code_section.len());
        pc.try_into()
            .unwrap_or_else(|_| unreachable!("program counter exceeds u32: {pc}"))
    }

    /// Executes a call, treating an execution halt as success with zeroed results.
    pub fn run(&mut self, params: &[Value], result: &mut [Value]) -> Result<(), TrapCode> {
        match self.run_raw(params, result) {
            Err(TrapCode::ExecutionHalted) => {
                for value in result {
                    *value = Value::default(value.ty());
                }
                Ok(())
            }
            outcome => outcome,
        }
    }

    /// Executes without converting halts to success. A halt cleans up the terminated execution
    /// and propagates `ExecutionHalted`, so initialization can reject an incomplete start function.
    pub(crate) fn run_raw(
        &mut self,
        params: &[Value],
        result: &mut [Value],
    ) -> Result<(), TrapCode> {
        // Make sure we have enough capacity on the stack
        self.value_stack.sync_stack_ptr(self.sp);
        let mut params_len = 0;
        for param in params {
            params_len += match param {
                Value::I64(_) | Value::F64(_) => 2,
                _ => 1,
            };
        }
        self.value_stack.reserve(params_len)?;
        self.sp = self.value_stack.stack_ptr();

        // Copy input params
        for x in params {
            self.sp.push_value(x);
        }

        // Run the loop
        #[cfg(not(all(feature = "proved-interpreter", not(feature = "memory-pool"))))]
        let status = self.run_the_loop();
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        let status = self.run_the_chosen_loop();

        // Trap halts the execution, we need to clear the stack
        match status {
            // An interruption happened, reset SP and forward the trap
            Err(TrapCode::InterruptionCalled) => {
                self.value_stack.sync_stack_ptr(self.sp);
                return Err(TrapCode::InterruptionCalled);
            }
            // A halted execution can happen by terminating an app in a random place that
            // causes the state to be dirty (we should clear it)
            Err(trap_code) => {
                self.value_stack.reset();
                self.call_stack.reset();
                // The last signature also might stick in a dirty state
                self.store.last_signature = None;
                return Err(trap_code);
            }
            _ => {}
        }

        // The host supplies the output buffer. Validate its slot count before reading values:
        // a short buffer used to leave values behind and panic only in debug builds, while a
        // long buffer attempted to pop beyond the stack.
        let result_slots: usize = result
            .iter()
            .map(|value| match value {
                Value::I64(_) | Value::F64(_) => 2,
                _ => 1,
            })
            .sum();
        if self.value_stack.stack_len(self.sp) != result_slots {
            self.value_stack.reset();
            self.call_stack.reset();
            self.store.last_signature = None;
            return Err(TrapCode::IllegalOpcode);
        }

        // Copy output values in case of successful execution
        for x in result.iter_mut().rev() {
            *x = self.sp.pop_value(x.ty());
        }
        if self.sp.is_out_of_bounds() {
            self.value_stack.reset();
            self.call_stack.reset();
            self.store.last_signature = None;
            return Err(outside_of_the_stack());
        }
        self.value_stack.sync_stack_ptr(self.sp);
        // Execution is over, make sure the stack is clear (it's guaranteed by wasm validation)
        debug_assert_eq!(
            self.value_stack.stack_len(self.sp),
            0,
            "after execution the value stack must be empty"
        );
        Ok(())
    }

    /// Executes while checking the stack window after each step and cleaning up terminal traps.
    pub fn run_with_stack_check(&mut self) -> Result<(), TrapCode> {
        if self.module.code_section.is_empty() {
            return Err(TrapCode::UnreachableCodeReached);
        }
        // Run the loop
        let status = loop {
            let instr = self.ip.get();
            #[cfg(feature = "debug-print")]
            self.debug_print(&instr);
            // a trap leaves the loop through `status`, never through `?`: the cleanup below has to
            // run for it
            let return_reached = match self.step(instr) {
                Ok(return_reached) => return_reached,
                Err(trap_code) => break Err(trap_code),
            };
            if return_reached {
                break Ok(());
            }
            #[cfg(debug_assertions)]
            self.value_stack.check_max_stack_height(self.sp);
        };
        // Trap halts the execution, we need to clear the stack
        if let Some(trap_code) = status.err() {
            // Clear stack only for non-interrupted calls
            if trap_code != TrapCode::InterruptionCalled {
                self.value_stack.reset();
                self.call_stack.reset();
                self.store.last_signature = None;
            }
            // Forward the error
            return Err(trap_code);
        }
        // Sync SP before ending the execution
        self.value_stack.sync_stack_ptr(self.sp);
        // We must reset the call stack in case of traps inside nested calls
        self.call_stack.reset();
        self.store.last_signature = None;
        Ok(())
    }

    fn run_the_loop(&mut self) -> Result<(), TrapCode> {
        // Initialization starts at instruction zero without going through `execute`'s source_pc
        // guard. Check once before entering the loop; instruction fetch remains unchecked.
        if self.module.code_section.is_empty() {
            return Err(TrapCode::UnreachableCodeReached);
        }
        loop {
            let instr = self.ip.get();
            #[cfg(feature = "debug-print")]
            self.debug_print(&instr);

            let return_reached = self.step(instr)?;
            if return_reached {
                break Ok(());
            }

            // #[cfg(feature = "tracing")]
            // {
            //     self.trace_instr_pre(&instr);
            //     let mut wrapper = |instr: Opcode| -> Result<(), TrapCode> {
            //         exec_opcode!(self, instr, return Ok(true));
            //         Ok(false)
            //     };
            //     let res = wrapper(instr);
            //     self.trace_instr_post(&instr, res.err());
            //     if res? {
            //         break Ok(());
            //     }
            // }
        }
    }

    /// Executes a single `instr` and reports whether the outermost `Return` was reached.
    ///
    /// # Errors
    ///
    /// With what [`outside_of_the_stack`] gives if `instr` addressed a cell outside the value stack. The
    /// offending access itself was already suppressed by [`ValueStackPtr`], this only stops the
    /// execution from carrying on with a corrupted stack.
    ///
    /// An out-of-bounds access outranks whatever `instr` reported on its own: that trap is an
    /// artifact of the values the suppressed access substituted. The check therefore runs before
    /// the instruction's own error is propagated — otherwise every exit that carries an error out
    /// of [`RwasmExecutor::run`] would drop the flag, and [`TrapCode::ExecutionHalted`] returned by
    /// a host function would even turn the run into a success.
    #[inline(always)]
    pub(crate) fn step(&mut self, instr: Opcode) -> Result<bool, TrapCode> {
        // the operation that begins a run does its own part, the next step that of the one behind it
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        let instr = instr.unfused();
        let result = self.execute(instr);
        if self.sp.is_out_of_bounds() {
            return Err(outside_of_the_stack());
        }
        result
    }

    #[inline(always)]
    fn execute(&mut self, instr: Opcode) -> Result<bool, TrapCode> {
        use Opcode::*;
        match instr {
            Unreachable => self.visit_unreachable()?,
            Trap(imm) => self.visit_trap_code(imm)?,
            LocalGet(imm) => self.visit_local_get(imm),
            LocalSet(imm) => self.visit_local_set(imm),
            LocalTee(imm) => self.visit_local_tee(imm),
            Br(imm) => self.visit_br(imm),
            BrIfEqz(imm) => self.visit_br_if(imm),
            BrIfNez(imm) => self.visit_br_if_nez(imm),
            BrTable(imm) => self.visit_br_table(imm)?,
            ConsumeFuel(imm) => self.visit_consume_fuel(imm)?,
            ConsumeFuelStack => self.visit_consume_fuel_stack()?,
            Return => return Ok(self.visit_return()),
            ReturnCallInternal(imm) => self.visit_return_call_internal(imm),
            ReturnCall(imm) => self.visit_return_call(imm)?,
            ReturnCallIndirect(imm) => self.visit_return_call_indirect(imm)?,
            CallInternal(imm) => self.visit_call_internal(imm)?,
            Call(imm) => self.visit_call(imm)?,
            CallIndirect(imm) => self.visit_call_indirect(imm)?,
            SignatureCheck(imm) => self.visit_signature_check(imm)?,
            StackCheck(imm) => self.visit_stack_check(imm)?,
            Drop => self.visit_drop(),
            Select => self.visit_select(),
            GlobalGet(imm) => self.visit_global_get(imm),
            GlobalSet(imm) => self.visit_global_set(imm),
            RefFunc(imm) => self.visit_ref_func(imm),
            I32Const(imm) => self.visit_i32_const(imm),
            I64Const32S(imm) => self.visit_i64_const32_s(imm),
            I64Const32U(imm) => self.visit_i64_const32_u(imm),

            I32Eqz => self.visit_i32_eqz(),
            I32Eq => self.visit_i32_eq(),
            I32Ne => self.visit_i32_ne(),
            I32LtS => self.visit_i32_lt_s(),
            I32LtU => self.visit_i32_lt_u(),
            I32GtS => self.visit_i32_gt_s(),
            I32GtU => self.visit_i32_gt_u(),
            I32LeS => self.visit_i32_le_s(),
            I32LeU => self.visit_i32_le_u(),
            I32GeS => self.visit_i32_ge_s(),
            I32GeU => self.visit_i32_ge_u(),
            I32Clz => self.visit_i32_clz(),
            I32Ctz => self.visit_i32_ctz(),
            I32Popcnt => self.visit_i32_popcnt(),
            I32Add => self.visit_i32_add(),
            I32Sub => self.visit_i32_sub(),
            I32Mul => self.visit_i32_mul(),
            I32DivS => self.visit_i32_div_s()?,
            I32DivU => self.visit_i32_div_u()?,
            I32RemS => self.visit_i32_rem_s()?,
            I32RemU => self.visit_i32_rem_u()?,
            I32And => self.visit_i32_and(),
            I32Or => self.visit_i32_or(),
            I32Xor => self.visit_i32_xor(),
            I32Shl => self.visit_i32_shl(),
            I32ShrS => self.visit_i32_shr_s(),
            I32ShrU => self.visit_i32_shr_u(),
            I32Rotl => self.visit_i32_rotl(),
            I32Rotr => self.visit_i32_rotr(),
            I32WrapI64 => self.visit_i32_wrap_i64(),
            I32Extend8S => self.visit_i32_extend8_s(),
            I32Extend16S => self.visit_i32_extend16_s(),
            I32Mul64 => self.visit_i32_mul64(),
            I32Add64 => self.visit_i32_add64(),
            I32And64 => self.visit_i32_and64(),
            I32Or64 => self.visit_i32_or64(),
            I32Xor64 => self.visit_i32_xor64(),
            I32Sub64 => self.visit_i32_sub64(),
            I64Add128 => self.visit_i64_add128(),
            I64Sub128 => self.visit_i64_sub128(),
            I64MulWideS => self.visit_i64_mul_wide_s(),
            I64MulWideU => self.visit_i64_mul_wide_u(),
            #[cfg(feature = "proved-interpreter")]
            DirectI64Eq(helper) => self.visit_direct_i64_eq(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64Ne(helper) => self.visit_direct_i64_ne(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64LtS(helper) => self.visit_direct_i64_lt_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64LtU(helper) => self.visit_direct_i64_lt_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64GtS(helper) => self.visit_direct_i64_gt_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64GtU(helper) => self.visit_direct_i64_gt_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64LeS(helper) => self.visit_direct_i64_le_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64LeU(helper) => self.visit_direct_i64_le_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64GeS(helper) => self.visit_direct_i64_ge_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64GeU(helper) => self.visit_direct_i64_ge_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64Add(helper) => self.visit_direct_i64_add(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64Sub(helper) => self.visit_direct_i64_sub(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64Mul(helper) => self.visit_direct_i64_mul(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64DivS(helper) => self.visit_direct_i64_div_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64DivU(helper) => self.visit_direct_i64_div_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64RemS(helper) => self.visit_direct_i64_rem_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64RemU(helper) => self.visit_direct_i64_rem_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64Shl(helper) => self.visit_direct_i64_shl(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64ShrS(helper) => self.visit_direct_i64_shr_s(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64ShrU(helper) => self.visit_direct_i64_shr_u(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64RotL(helper) => self.visit_direct_i64_rot_l(helper)?,
            #[cfg(feature = "proved-interpreter")]
            DirectI64RotR(helper) => self.visit_direct_i64_rot_r(helper)?,
            #[cfg(feature = "proved-interpreter")]
            EndOfCode => panic!("the code runs past its end"),
            BulkConst(imm) => self.visit_bulk_const(imm),
            BulkDrop(imm) => self.visit_bulk_drop(imm),

            MemorySize => self.visit_memory_size(),
            MemoryGrow => self.visit_memory_grow()?,
            MemoryFill => self.visit_memory_fill()?,
            MemoryCopy => self.visit_memory_copy()?,
            MemoryInit(imm) => self.visit_memory_init(imm)?,
            DataDrop(imm) => self.visit_data_drop(imm)?,
            I32Load(imm) => self.visit_i32_load(imm)?,
            I32Load8S(imm) => self.visit_i32_load_i8_s(imm)?,
            I32Load8U(imm) => self.visit_i32_load_i8_u(imm)?,
            I32Load16S(imm) => self.visit_i32_load_i16_s(imm)?,
            I32Load16U(imm) => self.visit_i32_load_i16_u(imm)?,
            I32Store(imm) => self.visit_i32_store(imm)?,
            I32Store8(imm) => self.visit_i32_store_8(imm)?,
            I32Store16(imm) => self.visit_i32_store_16(imm)?,

            TableSize(imm) => self.visit_table_size(imm),
            TableGrow(imm) => self.visit_table_grow(imm)?,
            TableFill(imm) => self.visit_table_fill(imm)?,
            TableGet(imm) => self.visit_table_get(imm)?,
            TableSet(imm) => self.visit_table_set(imm)?,
            TableCopy(dst_imm, src_imm) => self.visit_table_copy(dst_imm, src_imm)?,
            TableInit(imm) => self.visit_table_init(imm)?,
            ElemDrop(imm) => self.visit_element_drop(imm)?,

            // Floating point is not officially supported: the `fpu` feature is only for the e2e
            // testing suite and the fuzzer, and a default build traps on every float opcode. Note
            // that the compiler applies the same split (see `impl_fpu_opcode!` in
            // `src/isa/mod.rs`), so a default build never even emits these opcodes.
            #[cfg(feature = "fpu")]
            opcode => self.exec_fpu_opcode(opcode)?,
            #[cfg(not(feature = "fpu"))]
            _ => return Err(TrapCode::IllegalOpcode),
        }
        Ok(false)
    }

    // #[cfg(feature = "tracing")]
    // pub fn step(&mut self) -> Result<(), TrapCode> {
    //     if !self
    //         .ip
    //         .is_valid((self.module.code_section.instr.last().unwrap()) as *const Opcode as u64)
    //     {
    //         return Err(TrapCode::UnreachableCodeReached);
    //     };
    //     let instr = self.ip.get();
    //     self.trace_instr_pre(&instr);
    //     let mut wrapper = |instr: Opcode| -> Result<(), TrapCode> {
    //         exec_opcode!(self, instr, return Ok(true));
    //         Ok(false)
    //     };
    //     let res = wrapper(instr);
    //     self.trace_instr_post(&instr, res.err());
    //     res
    // }
    //
    // #[cfg(feature = "tracing")]
    // fn trace_instr_pre(&mut self, instr: &Opcode) {
    //     self.store.tracer.state.next_cycle();
    //     let pc = self.program_counter();
    //     let memory_size: u32 = self.store.global_memory.current_pages().into();
    //     let consumed_fuel = self.store.fuel_consumed();
    //     self.store.tracer.pre_opcode_state(pc, self.sp, *instr);
    // }
    //
    // #[cfg(feature = "tracing")]
    // fn trace_instr_post(&mut self, instr: &Opcode, trap_code: Option<TrapCode>) {
    //     // TODO(wangyao): "track trap codes"
    //     let sp = self.sp.to_relative_address();
    //     let pc = self.program_counter();
    //     let stack = self.value_stack.dump_stack();
    //     self.store.tracer.post_opcode_state(pc, sp, stack);
    // }

    #[cfg(feature = "debug-print")]
    fn debug_print(&mut self, instr: &Opcode) {
        // W/o stack syncing we can't dump stack properly
        self.value_stack.sync_stack_ptr(self.sp);
        print!(
            "{:04}:\t {} \tstack_len={}, stack_cap={}, ",
            self.program_counter(),
            instr,
            self.value_stack.len(),
            self.value_stack.capacity(),
        );
        use std::io::Write;
        std::io::stdout().flush().unwrap();
        println!(
            "stack={:?}",
            self.value_stack
                .dump_stack()
                .iter()
                .rev()
                .take(10)
                .map(|v| v.as_usize())
                .collect::<Vec<_>>(),
        );
    }

    /// Resolves the table index carried by the payload word of a table opcode.
    ///
    /// # Errors
    ///
    /// With [`TrapCode::UnreachableCodeReached`] if the payload word is not a `TableGet`.
    /// The compiler guarantees that the payload word exists, just as it guarantees valid branch
    /// targets. This shape check does not validate truncated or arbitrary instruction streams.
    pub(crate) fn fetch_table_index(&self, offset: usize) -> Result<TableIdx, TrapCode> {
        let mut addr: InstructionPtr = self.ip;
        addr.add(offset);
        match addr.get() {
            Opcode::TableGet(table_idx) => Ok(table_idx),
            _ => Err(TrapCode::UnreachableCodeReached),
        }
    }

    #[inline(always)]
    pub(crate) fn execute_load_extend(
        &mut self,
        offset: AddressOffset,
        load_extend: fn(
            memory: &[u8],
            address: UntypedValue,
            offset: u32,
        ) -> Result<UntypedValue, TrapCode>,
    ) -> Result<(), TrapCode> {
        self.sp.try_eval_top(|address| {
            let memory = self.store.global_memory.data();
            let value = load_extend(memory, address, offset)?;
            Ok(value)
        })?;
        self.ip.add(1);
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn execute_store_wrap(
        &mut self,
        offset: AddressOffset,
        store_wrap: fn(
            memory: &mut [u8],
            address: UntypedValue,
            offset: u32,
            value: UntypedValue,
        ) -> Result<(), TrapCode>,
        len: u32,
    ) -> Result<(), TrapCode> {
        let (address, value) = self.sp.pop2();
        // the memory hands out exactly the bytes this store writes and marks them; the store
        // itself then addresses the window from zero
        let window =
            self.store
                .global_memory
                .store_window(u32::from(address), offset, len as usize)?;
        store_wrap(window, UntypedValue::default(), 0, value)?;
        #[cfg(feature = "tracing")]
        self.store
            .tracer
            .memory_change(offset + u32::from(address), len, window);
        self.ip.add(1);
        Ok(())
    }

    /// Invokes a syscall by its index.
    ///
    /// An index the import linker can't resolve traps with
    /// [`TrapCode::UnknownExternalFunction`]: the number of stack params and results is taken from
    /// the linker, so an unresolved index leaves no way to know how many values to pop, and any
    /// guess would desynchronize the value stack. The trap aborts the run, which resets both
    /// stacks, so the caller must supply an import linker that resolves every syscall the module
    /// can reach — restricting the reachable set is the linker's responsibility, and
    /// [`crate::always_failing_syscall_handler`] is the way to reject a syscall that is declared
    /// but must not be executed. Panicking here used to abort a node instead of failing the
    /// execution, and the Wasmtime backend reports the same trap code.
    pub(crate) fn invoke_syscall(&mut self, sys_func_idx: SysFuncIdx) -> Result<(), TrapCode> {
        let Some((params, result)) = self
            .store
            .import_linker
            .resolve_by_func_idx(sys_func_idx)
            .map(|v| (v.params, v.result))
        else {
            return Err(TrapCode::UnknownExternalFunction);
        };
        let mut buffer = SmallVec::<[Value; 16]>::default();
        buffer.resize(params.len() + result.len(), Value::I32(0));
        for (i, x) in params.iter().enumerate().rev() {
            buffer[i] = self.sp.pop_value(*x);
        }
        // A parameter popped from outside the value stack is a fabricated zero. The host must not
        // observe it: its side effects would happen before `step` gets to see the flag.
        if self.sp.is_out_of_bounds() {
            return Err(outside_of_the_stack());
        }
        // Results replace the popped parameters. Reserve their slot widths before invoking the
        // host, so a valid full stack is not rejected and wide results have enough capacity.
        let result_slots = result
            .iter()
            .map(|ty| match ty {
                wasmparser::ValType::I64 | wasmparser::ValType::F64 => 2,
                _ => 1,
            })
            .sum();
        self.value_stack.sync_stack_ptr(self.sp);
        self.value_stack.reserve(result_slots)?;
        self.sp = self.value_stack.stack_ptr();
        for (i, x) in result.iter().enumerate() {
            buffer[params.len() + i] = Value::default(*x);
        }
        let result_types = result;
        let (params, result) = buffer.split_at_mut(params.len());
        let syscall_handler = self.store.syscall_handler;
        let mut caller = TypedCaller::Rwasm(RwasmCaller::new(self.store));
        match syscall_handler(&mut caller, sys_func_idx, params, result) {
            Ok(_) => {
                // Validate the whole result before pushing any slots. A mistyped wide result
                // changes the operand layout even if it fits in the allocated stack window.
                if result
                    .iter()
                    .zip(result_types)
                    .any(|(value, ty)| value.ty() != *ty)
                {
                    return Err(TrapCode::BadSignature);
                }
                // if execution succeeded, then copy output params back to the stack
                for x in result {
                    self.sp.push_value(x)
                }
                // just continue the execution, don't terminate the loop
                Ok(())
            }
            Err(TrapCode::ExecutionHalted) => {
                // A halt aborts the whole Wasm call; its result values are not returned.
                Err(TrapCode::ExecutionHalted)
            }
            Err(TrapCode::InterruptionCalled) => {
                // terminate an execution
                Err(TrapCode::InterruptionCalled)
            }
            Err(err) => Err(err),
        }
    }
}
