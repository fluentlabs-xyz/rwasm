//! The interpreter's loop with its state in registers.
//!
//! A second way to run what [`RwasmExecutor::run_the_loop`] runs, for a program whose execution is
//! proved. That loop reads and writes the executor and its store at each operation. This one holds in
//! local variables what the common operations need: the instruction pointer, the window of the value
//! stack, the memory, the first global and the fuel. It does itself only the operations that touch
//! nothing else. For any other it writes its state back, lets [`RwasmExecutor::step`] do the
//! operation, and reads all of its state again; so an operation that is not named here is right too.
//! The runs that `compiler::fuse` made one operation are done here alone; for `step` such an operation
//! is the first one of its run.
//!
//! For any code that `made_ready` passes both loops end alike: the result or trap, the fuel, the memory
//! and the globals. The tests hold one against the other. An access outside of the value stack is such
//! a trap here, and in a proved program its end.
//!
//! As the other loop does, this one relies on the targets of branches and calls and on the code to end:
//! `made_ready` checks that. [`Cells`] checks each access to the value stack.
use super::direct_i64::{self, CALLS, SLOTS};
use crate::{
    vm::value_stack::Cells, InstructionPtr, Opcode, RwasmExecutor, TrapCode, UntypedValue,
    N_MAX_RECURSION_DEPTH, N_MAX_STACK_SIZE,
};

/// Why the loop hands over its state.
enum Pause {
    /// The operation at the instruction pointer is one for `step`.
    Step(Opcode),
    /// The execution is over.
    End(Result<(), TrapCode>),
}

impl<T> RwasmExecutor<'_, T> {
    /// Runs the loop in registers. A build that records or prints each operation runs the other, which
    /// does so.
    #[inline(always)]
    pub(super) fn run_the_chosen_loop(&mut self) -> Result<(), TrapCode> {
        #[cfg(test)]
        if tests::OTHER_LOOP.get() {
            return tests::run_the_other_loop(self);
        }
        if cfg!(any(feature = "tracing", feature = "debug-print")) {
            return self.run_the_loop();
        }
        self.run_in_registers()
    }

    fn run_in_registers(&mut self) -> Result<(), TrapCode> {
        // the code is entered at its first operation without a check of the entry
        if self.module.code_section.is_empty() {
            return Err(TrapCode::UnreachableCodeReached);
        }
        let code = InstructionPtr::new(self.module.code_section.as_ptr());
        loop {
            let mut ip = self.ip;
            // the most cells that a `StackCheck` may ask for without a new window
            let reserved = self.value_stack.unchecked_len();
            let mut cells = Cells::new(self.value_stack, self.sp);
            let mut memory = self.store.global_memory.view();
            // Global 0, the stack pointer of most modules, once it was looked for and is there. A
            // `step` may create a global, which moves them all.
            let mut global: Option<&mut UntypedValue> = None;
            let limit = self.store.fuel_limit.unwrap_or(u64::MAX);
            let mut left = limit.saturating_sub(self.store.consumed_fuel);

            let pause = loop {
                /// The value of a result; its trap ends the execution.
                macro_rules! get {
                    ($result:expr) => {
                        match $result {
                            Ok(value) => value,
                            Err(trap) => break Pause::End(Err(trap)),
                        }
                    };
                }
                macro_rules! unary {
                    ($operator:ident) => {{
                        get!(cells.replace(|[a]| Ok([a.$operator()])));
                        ip.add(1)
                    }};
                }
                macro_rules! binary {
                    ($operator:ident) => {{
                        get!(cells.replace(|[a, b]| Ok([a.$operator(b)])));
                        ip.add(1)
                    }};
                }
                macro_rules! division {
                    ($operator:ident) => {{
                        get!(cells.replace(|[a, b]| Ok([a.$operator(b)?])));
                        ip.add(1)
                    }};
                }
                macro_rules! load {
                    ($size:ident, $offset:expr, $extend:expr) => {{
                        get!(cells.replace(|[address]| {
                            let number = memory.$size(address, $offset)?;
                            Ok([UntypedValue::from_bits($extend(number))])
                        }));
                        ip.add(1)
                    }};
                }
                macro_rules! store {
                    ($size:ident, $offset:expr) => {{
                        get!(cells.replace(|[address, value]| {
                            memory.$size(address, $offset, value)?;
                            Ok([])
                        }));
                        ip.add(1)
                    }};
                }
                /// Two words made of two others as one operation.
                macro_rules! wide {
                    (|$a:ident, $b:ident| $value:expr) => {{
                        get!(cells.replace(|[$a, $b]| Ok(split($value))));
                        ip.add(1)
                    }};
                }
                /// The same on two pairs of words.
                macro_rules! limbs {
                    ($operator:ident) => {{
                        get!(cells.replace(|[a, b, c, d]| Ok([a.$operator(c), b.$operator(d)])));
                        ip.add(1)
                    }};
                }
                /// A 64-bit operator that cannot trap. Near a bound its helper runs, for only the
                /// helper ends where the chain does, and leaves the window that the chain has.
                macro_rules! direct {
                    ($operator:ident, $result:expr) => {{
                        if self.call_stack.len() + CALLS > N_MAX_RECURSION_DEPTH
                            || cells.height() + SLOTS > reserved
                        {
                            break Pause::Step(ip.get());
                        }
                        get!(cells.replace(|[a, b, c, d]| {
                            Ok($result(direct_i64::$operator(joined(a, b), joined(c, d))))
                        }));
                        ip.add(1)
                    }};
                }
                macro_rules! consume {
                    ($fuel:expr) => {
                        match left.checked_sub(u64::from($fuel)) {
                            Some(rest) => left = rest,
                            // no limit; the count of the fuel stays at its highest
                            None if limit == u64::MAX => left = 0,
                            None => break Pause::End(Err(TrapCode::OutOfFuel)),
                        }
                    };
                }

                /// The operand of an operation further on in a fused run.
                macro_rules! operand {
                    ($distance:literal) => {
                        // SAFETY: `compiler::fuse` puts a fused operation only where the operations
                        // of its run follow, and this one of them has an operand of 32 bits. If it
                        // was fused itself since, it has the same one.
                        unsafe { ip.operand($distance) }
                    };
                }

                /// A comparison and the branch behind it that is taken where it holds.
                macro_rules! compare_and_branch {
                    (|$a:ident, $b:ident| $holds:expr) => {{
                        let mut holds = false;
                        get!(cells.replace(|[$a, $b]| {
                            let ($a, $b) = ($a.to_bits(), $b.to_bits());
                            holds = $holds;
                            Ok([])
                        }));
                        if holds {
                            let offset = operand!(1) as i32;
                            ip.add(1);
                            ip.offset(offset as isize)
                        } else {
                            ip.add(2)
                        }
                    }};
                }

                match ip.get() {
                    Opcode::LocalGet(depth) => {
                        let value = get!(cells.local(depth));
                        get!(cells.push([value]));
                        ip.add(1)
                    }
                    Opcode::LocalSet(depth) => {
                        let value = get!(cells.pop());
                        get!(cells.set_local(depth, value));
                        ip.add(1)
                    }
                    Opcode::LocalTee(depth) => {
                        let value = get!(cells.local(1));
                        get!(cells.set_local(depth, value));
                        ip.add(1)
                    }
                    Opcode::Drop => {
                        get!(cells.pop());
                        ip.add(1)
                    }
                    Opcode::Select => {
                        get!(cells.replace(|[a, b, condition]| {
                            Ok([if condition.to_bits() != 0 { a } else { b }])
                        }));
                        ip.add(1)
                    }
                    Opcode::I32Const(value) => {
                        get!(cells.push([value]));
                        ip.add(1)
                    }
                    Opcode::RefFunc(func) => {
                        get!(cells.push([func.into()]));
                        ip.add(1)
                    }
                    Opcode::I64Const32S(low) => {
                        get!(cells.push(sign_extended(low)));
                        ip.add(1)
                    }
                    Opcode::I64Const32U(low) => {
                        get!(cells.push([low, 0u32.into()]));
                        ip.add(1)
                    }
                    Opcode::BulkConst(count) if count as usize <= N_MAX_STACK_SIZE => {
                        get!(cells.push_zeros(count as usize));
                        ip.add(1)
                    }
                    Opcode::BulkDrop(count) => {
                        get!(cells.drop_cells(count as usize));
                        ip.add(1)
                    }
                    Opcode::GlobalGet(0) => {
                        if global.is_none() {
                            global = self.store.global_variables.get_mut(&0);
                        }
                        // one that was never set reads as zero
                        get!(cells.push([global.as_deref().copied().unwrap_or_default()]));
                        ip.add(1)
                    }
                    Opcode::GlobalSet(0) => {
                        if global.is_none() {
                            global = self.store.global_variables.get_mut(&0);
                        }
                        let Some(global) = &mut global else {
                            break Pause::Step(ip.get());
                        };
                        **global = get!(cells.pop());
                        ip.add(1)
                    }

                    Opcode::Br(offset) => ip.offset(offset.to_i32() as isize),
                    Opcode::BrIfEqz(offset) => {
                        if get!(cells.pop()).to_bits() == 0 {
                            ip.offset(offset.to_i32() as isize)
                        } else {
                            ip.add(1)
                        }
                    }
                    Opcode::BrIfNez(offset) => {
                        if get!(cells.pop()).to_bits() != 0 {
                            ip.offset(offset.to_i32() as isize)
                        } else {
                            ip.add(1)
                        }
                    }
                    Opcode::BrTable(targets) if targets != 0 => {
                        let index = get!(cells.pop()).to_bits().min(targets - 1);
                        ip.add(2 * index as usize + 1)
                    }
                    Opcode::CallInternal(func) => {
                        if self.call_stack.len() >= N_MAX_RECURSION_DEPTH {
                            break Pause::End(Err(TrapCode::StackOverflow));
                        }
                        ip.add(1);
                        self.call_stack.push(ip);
                        ip = code;
                        ip.add(func as usize)
                    }
                    Opcode::ReturnCallInternal(func) => {
                        ip = code;
                        ip.add(func as usize)
                    }
                    Opcode::Return => match self.call_stack.pop() {
                        Some(caller) => ip = caller,
                        None => break Pause::End(Ok(())),
                    },
                    Opcode::StackCheck(count)
                        if (count as usize) <= reserved.saturating_sub(cells.height()) =>
                    {
                        ip.add(1)
                    }
                    Opcode::SignatureCheck(expected) => match self.store.last_signature.take() {
                        Some(actual) if actual != expected => {
                            break Pause::End(Err(TrapCode::BadSignature))
                        }
                        _ => ip.add(1),
                    },
                    Opcode::ConsumeFuel(fuel) => {
                        consume!(fuel);
                        ip.add(1)
                    }
                    // on an empty stack `step` takes the fuel that a stale cell says
                    Opcode::ConsumeFuelStack if cells.height() != 0 => {
                        let fuel = get!(cells.pop());
                        consume!(fuel.to_bits());
                        ip.add(1)
                    }

                    Opcode::I32Load(offset) => load!(load, offset, |word| word),
                    Opcode::I32Load8S(offset) => load!(load8, offset, |byte| byte as i8 as u32),
                    Opcode::I32Load8U(offset) => load!(load8, offset, u32::from),
                    Opcode::I32Load16S(offset) => load!(load16, offset, |half| half as i16 as u32),
                    Opcode::I32Load16U(offset) => load!(load16, offset, u32::from),
                    Opcode::I32Store(offset) => store!(store, offset),
                    Opcode::I32Store8(offset) => store!(store8, offset),
                    Opcode::I32Store16(offset) => store!(store16, offset),
                    Opcode::MemorySize => {
                        get!(cells.push([memory.pages().into()]));
                        ip.add(1)
                    }

                    Opcode::I32Eqz => unary!(i32_eqz),
                    Opcode::I32Clz => unary!(i32_clz),
                    Opcode::I32Ctz => unary!(i32_ctz),
                    Opcode::I32Popcnt => unary!(i32_popcnt),
                    Opcode::I32WrapI64 => unary!(i32_wrap_i64),
                    Opcode::I32Extend8S => unary!(i32_extend8_s),
                    Opcode::I32Extend16S => unary!(i32_extend16_s),
                    Opcode::I32Eq => binary!(i32_eq),
                    Opcode::I32Ne => binary!(i32_ne),
                    Opcode::I32LtS => binary!(i32_lt_s),
                    Opcode::I32LtU => binary!(i32_lt_u),
                    Opcode::I32GtS => binary!(i32_gt_s),
                    Opcode::I32GtU => binary!(i32_gt_u),
                    Opcode::I32LeS => binary!(i32_le_s),
                    Opcode::I32LeU => binary!(i32_le_u),
                    Opcode::I32GeS => binary!(i32_ge_s),
                    Opcode::I32GeU => binary!(i32_ge_u),
                    Opcode::I32Add => binary!(i32_add),
                    Opcode::I32Sub => binary!(i32_sub),
                    Opcode::I32Mul => binary!(i32_mul),
                    Opcode::I32DivS => division!(i32_div_s),
                    Opcode::I32DivU => division!(i32_div_u),
                    Opcode::I32RemS => division!(i32_rem_s),
                    Opcode::I32RemU => division!(i32_rem_u),
                    Opcode::I32And => binary!(i32_and),
                    Opcode::I32Or => binary!(i32_or),
                    Opcode::I32Xor => binary!(i32_xor),
                    Opcode::I32Shl => binary!(i32_shl),
                    Opcode::I32ShrS => binary!(i32_shr_s),
                    Opcode::I32ShrU => binary!(i32_shr_u),
                    Opcode::I32Rotl => binary!(i32_rotl),
                    Opcode::I32Rotr => binary!(i32_rotr),
                    Opcode::I32Mul64 => wide!(|a, b| a.as_u64().wrapping_mul(b.as_u64())),
                    Opcode::I32Add64 => wide!(|a, b| a.as_u64().wrapping_add(b.as_u64())),
                    Opcode::I32Sub64 => wide!(|a, b| a.as_u64().wrapping_sub(b.as_u64())),
                    Opcode::I32And64 => limbs!(i32_and),
                    Opcode::I32Or64 => limbs!(i32_or),
                    Opcode::I32Xor64 => limbs!(i32_xor),

                    Opcode::DirectI64Eq(_) => direct!(eq, flag),
                    Opcode::DirectI64Ne(_) => direct!(ne, flag),
                    Opcode::DirectI64LtS(_) => direct!(lt_s, flag),
                    Opcode::DirectI64LtU(_) => direct!(lt_u, flag),
                    Opcode::DirectI64GtS(_) => direct!(gt_s, flag),
                    Opcode::DirectI64GtU(_) => direct!(gt_u, flag),
                    Opcode::DirectI64LeS(_) => direct!(le_s, flag),
                    Opcode::DirectI64LeU(_) => direct!(le_u, flag),
                    Opcode::DirectI64GeS(_) => direct!(ge_s, flag),
                    Opcode::DirectI64GeU(_) => direct!(ge_u, flag),
                    Opcode::DirectI64Add(_) => direct!(add, split),
                    Opcode::DirectI64Sub(_) => direct!(sub, split),
                    Opcode::DirectI64Mul(_) => direct!(mul, split),
                    Opcode::DirectI64Shl(_) => direct!(shl, split),
                    Opcode::DirectI64ShrS(_) => direct!(shr_s, split),
                    Opcode::DirectI64ShrU(_) => direct!(shr_u, split),
                    Opcode::DirectI64RotL(_) => direct!(rot_l, split),
                    Opcode::DirectI64RotR(_) => direct!(rot_r, split),

                    // The fused runs. Each asks for the room that its parts ask for, in their
                    // order, and leaves what they leave below the top of the stack.

                    // the sum is what `I32Add` makes of the two that were pushed
                    Opcode::FusedGetConstAdd(depth) => {
                        let value = get!(cells.local(depth));
                        get!(cells.room::<2>());
                        get!(cells.push([value.i32_add(operand!(1).into())]));
                        ip.add(3)
                    }
                    // the set takes the sum off again, so its depth counts from the top as it was
                    Opcode::FusedGetConstAddSet(depth) => {
                        let value = get!(cells.local(depth));
                        get!(cells.room::<2>());
                        let sum = value.i32_add(operand!(1).into());
                        get!(cells.set_local(operand!(3), sum));
                        ip.add(4)
                    }
                    // the tee counts from the sum, which stays
                    Opcode::FusedGetConstAddTee(depth) => {
                        let value = get!(cells.local(depth));
                        get!(cells.room::<2>());
                        let sum = value.i32_add(operand!(1).into());
                        get!(cells.push([sum]));
                        get!(cells.set_local(operand!(3), sum));
                        ip.add(4)
                    }
                    // the word takes the place of the sum, its address
                    Opcode::FusedGetConstAddLoad(depth) => {
                        let value = get!(cells.local(depth));
                        get!(cells.room::<2>());
                        let address = value.i32_add(operand!(1).into());
                        let word = get!(memory.load(address, operand!(3)));
                        get!(cells.push([word.into()]));
                        ip.add(4)
                    }
                    // the word takes the place of the local's value, its address
                    Opcode::FusedGetLoad(depth) => {
                        let address = get!(cells.local(depth));
                        get!(cells.room::<1>());
                        let word = get!(memory.load(address, operand!(1)));
                        get!(cells.push([word.into()]));
                        ip.add(2)
                    }
                    // as above with a byte, which zeros extend
                    Opcode::FusedGetLoad8(depth) => {
                        let address = get!(cells.local(depth));
                        get!(cells.room::<1>());
                        let byte = get!(memory.load8(address, operand!(1)));
                        get!(cells.push([byte.into()]));
                        ip.add(2)
                    }
                    // the set takes the word off again, so its depth counts from the top as it was
                    Opcode::FusedGetLoadSet(depth) => {
                        let address = get!(cells.local(depth));
                        get!(cells.room::<1>());
                        let word = get!(memory.load(address, operand!(1)));
                        get!(cells.set_local(operand!(2), word.into()));
                        ip.add(3)
                    }
                    // the second local counts from the word, and may be the word; only it needs a
                    // second free cell, so a load that traps comes first
                    Opcode::FusedGetLoadGet(depth) => {
                        let address = get!(cells.local(depth));
                        get!(cells.room::<1>());
                        let word = get!(memory.load(address, operand!(1))).into();
                        let second = get!(cells.local_above(word, operand!(2)));
                        get!(cells.push([word, second]));
                        ip.add(3)
                    }
                    // the second local counts from the first one's value, and may be it
                    Opcode::FusedGetGet(depth) => {
                        let first = get!(cells.local(depth));
                        let second = get!(cells.local_above(first, operand!(1)));
                        get!(cells.push([first, second]));
                        ip.add(2)
                    }
                    // as above, and the store takes both: the first is the address
                    Opcode::FusedGetGetStore(depth) => {
                        let address = get!(cells.local(depth));
                        let value = get!(cells.local_above(address, operand!(1)));
                        get!(memory.store(address, operand!(2), value));
                        ip.add(3)
                    }
                    // as above, and the sum takes the place of both
                    Opcode::FusedGetGetAdd(depth) => {
                        let first = get!(cells.local(depth));
                        let second = get!(cells.local_above(first, operand!(1)));
                        get!(cells.push([first.i32_add(second)]));
                        ip.add(3)
                    }
                    // the constant's two cells lie above the local's value
                    Opcode::FusedGetConst64(depth) => {
                        let value = get!(cells.local(depth));
                        let [low, high] = sign_extended(operand!(1).into());
                        get!(cells.push([value, low, high]));
                        ip.add(2)
                    }
                    // the constant needs a free cell, and the sum takes the place of the value below
                    Opcode::FusedConstAdd(constant) => {
                        get!(cells.room::<1>());
                        get!(cells.replace(|[value]| Ok([value.i32_add(constant)])));
                        ip.add(2)
                    }
                    // the sum leaves the stack, and the depth counts from what is left
                    Opcode::FusedConstAddSet(constant) => {
                        get!(cells.room::<1>());
                        let sum = get!(cells.pop()).i32_add(constant);
                        get!(cells.set_local(operand!(2), sum));
                        ip.add(3)
                    }
                    // the sum stays, and the depth counts from it
                    Opcode::FusedConstAddTee(constant) => {
                        get!(cells.room::<1>());
                        let sum = get!(cells.local(1)).i32_add(constant);
                        get!(cells.set_local(1, sum));
                        get!(cells.set_local(operand!(2), sum));
                        ip.add(3)
                    }
                    // as the sum
                    Opcode::FusedConstAnd(constant) => {
                        get!(cells.room::<1>());
                        get!(cells.replace(|[value]| Ok([value.i32_and(constant)])));
                        ip.add(2)
                    }
                    // the two parts one after the other: the local read may be the one just set
                    Opcode::FusedSetGet(depth) => {
                        let value = get!(cells.pop());
                        get!(cells.set_local(depth, value));
                        let next = get!(cells.local(operand!(1)));
                        get!(cells.push([next]));
                        ip.add(2)
                    }
                    // the two parts one after the other
                    Opcode::FusedTeeGet(depth) => {
                        let value = get!(cells.local(1));
                        get!(cells.set_local(depth, value));
                        let next = get!(cells.local(operand!(1)));
                        get!(cells.push([next]));
                        ip.add(2)
                    }
                    // the fuel is that of the way ahead: a branch that is taken does not pay it
                    Opcode::FusedBrIfNezFuel(offset) => {
                        if get!(cells.pop()).to_bits() != 0 {
                            ip.offset(offset.to_i32() as isize)
                        } else {
                            consume!(operand!(1));
                            ip.add(2)
                        }
                    }
                    // the comparison leaves a number other than zero where it holds; the offset counts
                    // from the branch
                    Opcode::FusedNeBrIfNez => compare_and_branch!(|a, b| a != b),
                    // as above, on the bits as an unsigned number
                    Opcode::FusedLtUBrIfNez => compare_and_branch!(|a, b| a < b),
                    // the store takes the two cells below the one that is dropped
                    Opcode::FusedDropStore => {
                        get!(cells.replace(|[address, value, _]| {
                            memory.store(address, operand!(1), value)?;
                            Ok([])
                        }));
                        ip.add(2)
                    }

                    other => break Pause::Step(other),
                }
            };

            self.ip = ip;
            self.sp = cells.stack_ptr();
            self.store.consumed_fuel = limit - left;
            match pause {
                Pause::Step(operation) => {
                    if self.step(operation)? {
                        return Ok(());
                    }
                }
                Pause::End(result) => {
                    self.value_stack.sync_stack_ptr(self.sp);
                    return result;
                }
            }
        }
    }
}

/// The 64-bit number in two cells, the low one first.
#[inline(always)]
fn joined(low: UntypedValue, high: UntypedValue) -> u64 {
    low.as_u64() | high.as_u64() << 32
}

#[inline(always)]
fn split(value: u64) -> [UntypedValue; 2] {
    [(value as u32).into(), ((value >> 32) as u32).into()]
}

#[inline(always)]
fn flag(value: bool) -> [UntypedValue; 1] {
    [value.into()]
}

#[inline(always)]
fn sign_extended(low: UntypedValue) -> [UntypedValue; 2] {
    split(low.as_i32() as i64 as u64)
}

#[cfg(test)]
mod tests;
