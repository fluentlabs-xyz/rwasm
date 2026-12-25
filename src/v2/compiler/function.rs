//! Single-pass translation of one Wasm function into v2 register code.
//!
//! The Wasm operand stack is tracked at compile time. Heights count registers, `L` being those
//! of the params and declared locals: the value at height `h` lives in `r(L + h)`, an i64 in
//! `r(L + h)` and `r(L + h + 1)`. A `local.get` or a constant is not copied anywhere until
//! something needs it in a register, so most of v1's pushes vanish.

mod state;

use super::{
    fuel::{locals_cost, operator_cost, params_cost, ENTRY_COST},
    operator::{classify, BlockTypes, Op},
    register_type,
    stacks::helper,
    Declarations, HelperCalls,
};
use crate::v2::{
    module::Body, BinaryOp, CmpOp, Error, Helpers, Instruction, Reg, Rhs, Target, UnaryOp,
    UnaryOp64, ValueType, WasmType, MAX_REGISTERS,
};
use alloc::vec::Vec;
use wasmparser::{FuncValidator, FunctionBody, WasmModuleResources};

/// A compile-time operand-stack entry.
#[derive(Debug, Copy, Clone)]
struct Entry {
    value: Value,
    ty: ValueType,
    /// The registers of the operand stack below this entry, and so its slot.
    height: usize,
}

/// Where the value of an entry is.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Value {
    /// The current value of a local, read from its register when consumed; an i32 may be the low
    /// word of an i64 local.
    Local(Reg),
    /// A constant, written to a register only when an operation has no immediate form for it.
    Const(u64),
    /// A value held in the register of its own stack slot.
    Temp,
}

/// The one instruction that computed the whole top entry, while that still holds.
#[derive(Debug, Copy, Clone)]
struct Mark {
    /// Its index in the code: the last instruction, or the last but its `Offset` record.
    at: usize,
    kind: MarkKind,
}

#[derive(Debug, Copy, Clone)]
enum MarkKind {
    /// An i32 comparison, which a branch can test itself.
    Compare {
        cmp: CmpOp,
        lhs: Reg,
        rhs: Rhs,
    },
    /// `i32.eqz`, likewise.
    Eqz {
        src: Reg,
    },
    Select,
    Other,
}

#[derive(Debug)]
enum FrameKind {
    Function,
    Block,
    Loop { head: Target },
    If { else_branch: Option<usize> },
    Else,
}

#[derive(Debug)]
struct Frame<'a> {
    kind: FrameKind,
    /// The number of stack entries below the frame's params.
    entries: usize,
    /// The stack height below the frame's params; its params or results live from here up.
    height: usize,
    types: BlockTypes<'a>,
    /// Whether the frame was entered from reachable code; code inside a frame that was not is
    /// validated only.
    entered: bool,
    /// The branches to patch to the frame's end once it is known.
    end_branches: Vec<usize>,
}

pub(super) struct FunctionTranslator<'a> {
    declarations: &'a Declarations,
    signature: u16,
    /// The first register and the type of every param and declared local.
    locals: Vec<(Reg, ValueType)>,
    /// The registers of the params and declared locals: the first one of the operand stack.
    local_words: usize,
    stack: Vec<Entry>,
    max_height: usize,
    helpers: Helpers,
    code: Vec<Instruction>,
    /// The instructions the module's limit leaves this function.
    code_left: usize,
    /// How much of the code the limit does not count: what a careful module has beside the plain
    /// one, and comparisons that a shorter function has joined to their branches. Both can put a
    /// function past the reach of compare-branches in the careful module alone.
    uncounted: usize,
    /// Whether a comparison and the branch on it are one instruction.
    joins: bool,
    frames: Vec<Frame<'a>>,
    mark: Option<Mark>,
    /// The `Fuel` that pays for the code from the last point on where paths part or meet, once an
    /// operator there has cost anything.
    charge: Option<usize>,
    reachable: bool,
}

impl<'a> FunctionTranslator<'a> {
    pub(super) fn new(
        declarations: &'a Declarations,
        signature: u16,
        code_left: usize,
        joins: bool,
    ) -> Self {
        Self {
            declarations,
            signature,
            locals: Vec::new(),
            local_words: 0,
            stack: Vec::new(),
            max_height: 0,
            helpers: Helpers::default(),
            code: Vec::new(),
            code_left,
            uncounted: 0,
            joins,
            frames: Vec::new(),
            mark: None,
            charge: None,
            reachable: true,
        }
    }

    /// The function and how much of the module's limit it takes.
    pub(super) fn translate<R: WasmModuleResources>(
        mut self,
        validator: &mut FuncValidator<R>,
        body: &FunctionBody,
    ) -> Result<(Body, usize), Error> {
        let declarations = self.declarations;
        let signature = &declarations.signatures[self.signature as usize];
        for &ty in signature.params() {
            self.declare_local(ty.in_registers())?;
        }
        let params = self.local_words;
        let mut locals_reader = body.get_locals_reader()?;
        for _ in 0..locals_reader.get_count() {
            let offset = locals_reader.original_position();
            let (count, ty) = locals_reader.read()?;
            validator.define_locals(offset, count, ty)?;
            let ty = register_type(ty)?;
            for _ in 0..count {
                self.declare_local(ty)?;
            }
        }
        self.frames.push(Frame {
            kind: FrameKind::Function,
            entries: 0,
            height: 0,
            types: BlockTypes {
                params: &[],
                results: signature.results(),
            },
            entered: true,
            end_branches: Vec::new(),
        });
        let mut entry_cost = ENTRY_COST;
        if self
            .declarations
            .fuel
            .is_some_and(|fuel| fuel.params_and_locals)
        {
            let params = signature.params();
            entry_cost += params_cost(params) + locals_cost(self.locals.len() - params.len());
        }
        self.pay(entry_cost)?;
        let mut reader = body.get_operators_reader()?;
        while !reader.eof() {
            let offset = reader.original_position();
            let operator = reader.read()?;
            validator.op(offset, &operator)?;
            let cost = operator_cost(&operator);
            let op = classify(operator, self.declarations)?;
            if self.reachable {
                self.pay(cost)?;
            }
            self.operator(op)?;
        }
        reader.finish()?;
        let counted = self.code.len() - self.uncounted;
        let body = Body {
            signature: self.signature,
            // `declare_local` and `push` keep both counts at most `MAX_REGISTERS`
            locals: (self.local_words - params) as u16,
            registers: (self.local_words + self.max_height) as u16,
            // v1's compiler gives it once the whole module is translated
            room: 0,
            helpers: self.helpers,
            code: self.code,
        };
        Ok((body, counted))
    }

    fn declare_local(&mut self, ty: ValueType) -> Result<(), Error> {
        let first = self.local_words;
        self.local_words += ty.words();
        if self.local_words > MAX_REGISTERS {
            return Err(Error::TooManyRegisters {
                registers: self.local_words,
            });
        }
        self.locals.push((first as Reg, ty));
        Ok(())
    }

    fn operator(&mut self, op: Op<'_, 'a>) -> Result<(), Error> {
        if !self.reachable {
            return match op {
                Op::Block(types) | Op::Loop(types) | Op::If(types) => {
                    self.frames.push(Frame {
                        kind: FrameKind::Block,
                        entries: self.stack.len(),
                        height: self.height(),
                        types,
                        entered: false,
                        end_branches: Vec::new(),
                    });
                    Ok(())
                }
                Op::Else => self.visit_else(),
                Op::End => self.visit_end(),
                Op::Const(..)
                | Op::Unary(_)
                | Op::Unary64(_)
                | Op::Binary(..)
                | Op::Wrap
                | Op::LocalGet(_)
                | Op::LocalSet(_)
                | Op::LocalTee(_)
                | Op::GlobalGet(_)
                | Op::GlobalSet(_)
                | Op::Load(..)
                | Op::Store(..)
                | Op::MemorySize
                | Op::MemoryGrow
                | Op::MemoryCopy
                | Op::MemoryFill
                | Op::Drop
                | Op::Select
                | Op::Nop
                | Op::Trap(_)
                | Op::Br(_)
                | Op::BrIf(_)
                | Op::BrTable(_)
                | Op::Call { .. }
                | Op::CallIndirect { .. }
                | Op::CallHost { .. }
                | Op::TailCall { .. }
                | Op::TailCallIndirect { .. }
                | Op::TailCallHost { .. }
                | Op::Return => Ok(()),
            };
        }
        match op {
            Op::Const(ty, bits) => self.push(Value::Const(bits), ty),
            Op::Unary(op) => self.unary(op),
            Op::Unary64(op) => self.unary64(op),
            Op::Binary(ty, op) => self.binary(ty, op),
            Op::Wrap => self.wrap(),
            Op::LocalGet(local) => {
                let (reg, ty) = self.locals[local as usize];
                self.push(Value::Local(reg), ty)
            }
            Op::LocalSet(local) => self.local_set(local, false),
            Op::LocalTee(local) => self.local_set(local, true),
            Op::GlobalGet(global) => self.global_get(global),
            Op::GlobalSet(global) => self.global_set(global),
            Op::Load(op, offset) => self.load(op, offset),
            Op::Store(op, offset) => self.store(op, offset),
            Op::MemorySize => self.memory_size(),
            Op::MemoryGrow => self.memory_grow(),
            Op::MemoryCopy => self.memory_copy(),
            Op::MemoryFill => self.memory_fill(),
            Op::Drop => {
                self.pop();
                Ok(())
            }
            Op::Select => self.select(),
            Op::Nop => Ok(()),
            Op::Trap(code) => {
                self.emit(Instruction::Trap { code })?;
                self.reachable = false;
                Ok(())
            }
            Op::Block(types) => self.visit_block(types),
            Op::Loop(types) => self.visit_loop(types),
            Op::If(types) => self.visit_if(types),
            Op::Else => self.visit_else(),
            Op::End => self.visit_end(),
            Op::Br(depth) => {
                self.branch_to(self.frame_index(depth))?;
                self.reachable = false;
                Ok(())
            }
            Op::BrIf(depth) => self.visit_br_if(depth),
            Op::BrTable(targets) => self.visit_br_table(targets),
            Op::Call { func, signature } => self.call(func, signature),
            Op::CallIndirect { signature } => self.call_indirect(signature),
            Op::CallHost { import, signature } => self.call_host(import, signature),
            Op::TailCall { func, signature } => self.tail_call(func, signature),
            Op::TailCallIndirect { signature } => self.tail_call_indirect(signature),
            Op::TailCallHost { import, signature } => self.tail_call_host(import, signature),
            Op::Return => {
                self.return_sequence(self.frames[0].types.results.len())?;
                self.reachable = false;
                Ok(())
            }
        }
    }

    /// The height of the operand stack: where the next entry goes.
    fn height(&self) -> usize {
        self.stack
            .last()
            .map_or(0, |entry| entry.height + entry.ty.words())
    }

    fn slot(&self, height: usize) -> Reg {
        // `push` keeps `local_words + max_height` at most `MAX_REGISTERS`
        (self.local_words + height) as Reg
    }

    /// The register the next entry pushed will have as its slot.
    fn next_slot(&self) -> Reg {
        self.slot(self.height())
    }

    fn push(&mut self, value: Value, ty: ValueType) -> Result<(), Error> {
        let height = self.height();
        self.stack.push(Entry { value, ty, height });
        self.mark = None;
        self.reserve(height + ty.words())
    }

    /// Makes the frame hold an operand stack of `height`.
    fn reserve(&mut self, height: usize) -> Result<(), Error> {
        self.max_height = self.max_height.max(height);
        let registers = self.local_words + self.max_height;
        if registers > MAX_REGISTERS {
            return Err(Error::TooManyRegisters { registers });
        }
        Ok(())
    }

    /// Pushes the value the instruction at `at` wrote whole into the next slot.
    fn push_result(&mut self, ty: ValueType, at: usize, kind: MarkKind) -> Result<(), Error> {
        self.push(Value::Temp, ty)?;
        self.mark = Some(Mark { at, kind });
        Ok(())
    }

    fn pop(&mut self) -> Entry {
        self.mark = None;
        self.stack
            .pop()
            .expect("the validator checked the operand stack height")
    }

    fn emit(&mut self, instruction: Instruction) -> Result<usize, Error> {
        // Checked before each push: a few bytes of Wasm can carry a thousand values over a branch.
        if self.code.len() >= self.code_left + self.uncounted {
            return Err(Error::ModuleTooLarge);
        }
        self.code.push(instruction);
        self.mark = None;
        Ok(self.code.len() - 1)
    }

    /// Charges `cost` in a metered module. The first cost after a point where paths part or meet
    /// puts a `Fuel` before the code it pays for, the later ones add to it.
    fn pay(&mut self, cost: u32) -> Result<(), Error> {
        if cost == 0 || self.declarations.fuel.is_none() {
            return Ok(());
        }
        let Some(charge) = self.charge else {
            self.charge = Some(self.emit(Instruction::Fuel { cost })?);
            return Ok(());
        };
        if let Instruction::Fuel { cost: total } = &mut self.code[charge] {
            // the module check refuses a sum this could cut
            *total = total.saturating_add(cost);
        }
        Ok(())
    }

    fn emit_move(&mut self, ty: ValueType, dst: Reg, src: Reg) -> Result<usize, Error> {
        self.emit(match ty {
            ValueType::I32 => Instruction::Move { dst, src },
            ValueType::I64 => Instruction::Move64 { dst, src },
        })
    }

    fn emit_const(&mut self, ty: ValueType, dst: Reg, bits: u64) -> Result<(), Error> {
        self.emit(Instruction::Const {
            dst,
            value: bits as u32,
        })?;
        if ty == ValueType::I64 {
            self.emit(Instruction::Const {
                dst: dst + 1,
                value: (bits >> 32) as u32,
            })?;
        }
        Ok(())
    }

    /// The target of the next instruction emitted.
    fn pin(&mut self) -> Target {
        self.mark = None;
        // the module's limit is a `u32`, and at most half of the code is not counted
        self.code.len() as Target
    }

    fn patch(&mut self, branch: usize, target: Target) -> Result<(), Error> {
        let patched = self.code[branch].set_target(target)?;
        debug_assert!(patched, "only branches are patched");
        Ok(())
    }

    /// The first register holding `entry`; a constant is written into its slot first.
    fn operand(&mut self, entry: Entry) -> Result<Reg, Error> {
        match entry.value {
            Value::Local(reg) => Ok(reg),
            Value::Temp => Ok(self.slot(entry.height)),
            Value::Const(bits) => {
                let dst = self.slot(entry.height);
                self.emit_const(entry.ty, dst, bits)?;
                Ok(dst)
            }
        }
    }

    /// Whether moving `entry` into the slot at height `to` emits anything.
    fn needs_place(entry: Entry, to: usize) -> bool {
        entry.value != Value::Temp || entry.height != to
    }

    fn place(&mut self, entry: Entry, to: usize) -> Result<(), Error> {
        if !Self::needs_place(entry, to) {
            return Ok(());
        }
        let dst = self.slot(to);
        match entry.value {
            Value::Const(bits) => self.emit_const(entry.ty, dst, bits),
            Value::Local(src) => self.emit_move(entry.ty, dst, src).map(drop),
            Value::Temp => self
                .emit_move(entry.ty, dst, self.slot(entry.height))
                .map(drop),
        }
    }

    /// The top `count` entries, each with its height once they are moved down to start at
    /// `height`.
    fn carried(&self, height: usize, count: usize) -> impl Iterator<Item = (Entry, usize)> + '_ {
        let entries = &self.stack[self.stack.len() - count..];
        let first = entries.first().map_or(0, |entry| entry.height);
        entries
            .iter()
            .map(move |&entry| (entry, height + entry.height - first))
    }

    /// Moves the top `count` entries into the slots from `height` up, in ascending order: every
    /// carried value sits at or above its destination, so no move overwrites a source still to
    /// be read.
    fn carry(&mut self, height: usize, count: usize) -> Result<(), Error> {
        let moves: Vec<_> = self.carried(height, count).collect();
        for (entry, to) in moves {
            self.place(entry, to)?;
        }
        Ok(())
    }

    fn carry_needs_moves(&self, height: usize, count: usize) -> bool {
        self.carried(height, count)
            .any(|(entry, to)| Self::needs_place(entry, to))
    }

    fn unary(&mut self, op: UnaryOp) -> Result<(), Error> {
        let entry = self.pop();
        let src = self.operand(entry)?;
        let at = self.emit(op.instruction(self.slot(entry.height), src))?;
        let kind = match op {
            UnaryOp::Eqz => MarkKind::Eqz { src },
            UnaryOp::Clz
            | UnaryOp::Ctz
            | UnaryOp::Popcnt
            | UnaryOp::Extend8S
            | UnaryOp::Extend16S => MarkKind::Other,
        };
        self.push_result(ValueType::I32, at, kind)
    }

    fn unary64(&mut self, op: UnaryOp64) -> Result<(), Error> {
        let entry = self.pop();
        let src = self.operand(entry)?;
        let at = self.emit(op.instruction(self.slot(entry.height), src))?;
        self.push_result(op.result(), at, MarkKind::Other)
    }

    /// `i32.wrap_i64`: the low word of an i64 is its first register. What computed the i64 wrote
    /// two words, so it must not be redirected to an i32: the new entry carries no mark.
    fn wrap(&mut self) -> Result<(), Error> {
        let value = match self.pop().value {
            Value::Const(bits) => Value::Const(u64::from(bits as u32)),
            value @ (Value::Local(_) | Value::Temp) => value,
        };
        self.push(value, ValueType::I32)
    }

    fn binary(&mut self, ty: ValueType, op: BinaryOp) -> Result<(), Error> {
        let tested = self.note_helper(ty, op);
        let rhs = self.pop();
        let lhs = self.pop();
        let dst = self.slot(lhs.height);
        let mut right = immediate(op, rhs);
        // `DivSRoom` compares the operands of a division that can overflow
        if tested.is_some() && op == BinaryOp::DivS && right == Some((op, -1)) {
            right = None;
            self.uncounted += rhs.ty.words();
        }
        let (instruction, lhs, rhs) = if let Some((form, imm)) = right {
            let lhs = self.operand(lhs)?;
            (form.instruction_imm(ty, dst, lhs, imm), lhs, Rhs::Imm(imm))
        } else if let Some((form, imm)) = immediate(op, lhs).filter(|_| op.is_commutative()) {
            let rhs = self.operand(rhs)?;
            (form.instruction_imm(ty, dst, rhs, imm), rhs, Rhs::Imm(imm))
        } else {
            let lhs = self.operand(lhs)?;
            let rhs = self.operand(rhs)?;
            (op.instruction(ty, dst, lhs, rhs), lhs, Rhs::Reg(rhs))
        };
        if let Some(Helpers { calls, slots }) = tested {
            self.uncounted += 1;
            self.emit(match (op, rhs) {
                (BinaryOp::DivS, Rhs::Reg(rhs)) => Instruction::DivSRoom { lhs, rhs, slots },
                (_, Rhs::Reg(_) | Rhs::Imm(_)) => Instruction::HelperRoom { calls, slots },
            })?;
        }
        let at = self.emit(instruction)?;
        let kind = match (op.comparison(), ty) {
            (Some(cmp), ValueType::I32) => MarkKind::Compare { cmp, lhs, rhs },
            (Some(_), ValueType::I64) | (None, _) => MarkKind::Other,
        };
        self.push_result(op.result(ty), at, kind)
    }

    /// Records what the helper v1 calls for `op` takes of its stacks, both operands being on ours,
    /// and gives it where the code has to test for it.
    // DANGER: calls or slots below v1's let a program run on where v1 overflows, plain and careful
    // alike, and the zkVM would prove that run.
    fn note_helper(&mut self, ty: ValueType, op: BinaryOp) -> Option<Helpers> {
        let tested = match self.declarations.helper_calls {
            HelperCalls::Untested => false,
            HelperCalls::Tested => true,
            #[cfg(any(test, feature = "v2-testgen"))]
            HelperCalls::Inlined => return None,
        };
        let helper = helper(ty, op)?;
        let slots = self.local_words + self.height() + helper.max_stack_height() as usize;
        let needs = Helpers {
            calls: 1 + u16::from(!helper.dependencies().is_empty()),
            // v1 refuses a frame past a `u16`, whatever is said of it here
            slots: u16::try_from(slots).unwrap_or(u16::MAX),
        };
        self.helpers.calls = self.helpers.calls.max(needs.calls);
        self.helpers.slots = self.helpers.slots.max(needs.slots);
        tested.then_some(needs)
    }

    /// Wasm `select`: the first value is put into the result slot, then `Select` overwrites
    /// it with the second when the condition is zero.
    fn select(&mut self) -> Result<(), Error> {
        let cond = self.pop();
        let second = self.pop();
        let first = self.pop();
        self.place(first, first.height)?;
        let dst = self.slot(first.height);
        let src = self.operand(second)?;
        let cond = self.operand(cond)?;
        let at = self.emit(match first.ty {
            ValueType::I32 => Instruction::Select { dst, src, cond },
            ValueType::I64 => Instruction::Select64 { dst, src, cond },
        })?;
        self.push_result(first.ty, at, MarkKind::Select)
    }

    fn local_set(&mut self, local: u32, tee: bool) -> Result<(), Error> {
        let (local, ty) = self.locals[local as usize];
        let mark = self.mark.take();
        let entry = self.pop();
        if entry.value == Value::Local(local) {
            return if tee {
                self.push(entry.value, ty)
            } else {
                Ok(())
            };
        }
        // a reference to the local lower on the stack must keep the value it had; an i32 one to
        // an i64 local names its low word, so the first registers are equal at either width
        let mut preserved = false;
        for i in 0..self.stack.len() {
            let entry = self.stack[i];
            if entry.value == Value::Local(local) {
                self.place(entry, entry.height)?;
                self.stack[i].value = Value::Temp;
                preserved = true;
            }
        }
        match entry.value {
            Value::Local(src) => {
                self.emit_move(ty, local, src)?;
            }
            Value::Const(bits) => self.emit_const(ty, local, bits)?,
            Value::Temp => {
                // `Select`'s destination already holds its first value, so it cannot write the
                // local directly without selecting between the local's old value and the second
                let rewritten = match mark {
                    Some(Mark {
                        at,
                        kind: MarkKind::Compare { .. } | MarkKind::Eqz { .. } | MarkKind::Other,
                    }) if !preserved => self.code[at].set_result(local),
                    Some(_) | None => false,
                };
                if !rewritten {
                    self.emit_move(ty, local, self.slot(entry.height))?;
                }
            }
        }
        if tee {
            self.push(Value::Local(local), ty)?;
        }
        Ok(())
    }

    /// Writes every `Local` on the stack, and the frame's top `params` entries, into their
    /// slots: inside the frame a slot is then read where a later `local.set` cannot change it,
    /// and every path out of the frame finds its params in registers.
    fn enter_frame(&mut self, params: usize) -> Result<(), Error> {
        let len = self.stack.len();
        for i in 0..len {
            let entry = self.stack[i];
            let is_param = i >= len - params;
            if matches!(entry.value, Value::Local(_)) || is_param {
                self.place(entry, entry.height)?;
                self.stack[i].value = Value::Temp;
            }
        }
        Ok(())
    }

    /// Opens a frame around the top entries, its params, which `enter_frame` has placed.
    fn push_frame(&mut self, kind: FrameKind, types: BlockTypes<'a>) {
        let entries = self.stack.len() - types.params.len();
        let height = self
            .stack
            .get(entries)
            .map_or_else(|| self.height(), |entry| entry.height);
        self.frames.push(Frame {
            kind,
            entries,
            height,
            types,
            entered: true,
            end_branches: Vec::new(),
        });
    }

    fn visit_block(&mut self, types: BlockTypes<'a>) -> Result<(), Error> {
        self.mark = None;
        self.enter_frame(types.params.len())?;
        self.push_frame(FrameKind::Block, types);
        Ok(())
    }

    fn visit_loop(&mut self, types: BlockTypes<'a>) -> Result<(), Error> {
        self.enter_frame(types.params.len())?;
        let head = self.pin();
        self.charge = None;
        self.push_frame(FrameKind::Loop { head }, types);
        Ok(())
    }

    /// Takes the condition off the stack; a comparison or `eqz` that computed it is taken out
    /// of the code, to be emitted as the branch itself.
    fn condition(&mut self) -> (Entry, Option<MarkKind>) {
        let mark = self.mark.take();
        let cond = self.pop();
        let fused = match mark.map(|mark| mark.kind) {
            Some(MarkKind::Compare { .. }) if !self.joins => {
                self.uncounted += 1;
                None
            }
            Some(kind @ (MarkKind::Compare { .. } | MarkKind::Eqz { .. })) => {
                self.code.pop();
                Some(kind)
            }
            Some(MarkKind::Select | MarkKind::Other) | None => None,
        };
        (cond, fused)
    }

    /// A branch, its target still to be set, taken when the condition `cond` (or the fused
    /// comparison that computed it) is zero if `when_zero`, nonzero otherwise. A constant
    /// condition is first written into its slot.
    fn conditional_branch(
        &mut self,
        cond: Entry,
        fused: Option<MarkKind>,
        when_zero: bool,
    ) -> Result<Instruction, Error> {
        Ok(match fused {
            Some(MarkKind::Compare { cmp, lhs, rhs }) => {
                let cmp = if when_zero { cmp.inverse() } else { cmp };
                match rhs {
                    Rhs::Reg(rhs) => cmp.branch(lhs, rhs, 0),
                    Rhs::Imm(rhs) => cmp.branch_imm(lhs, rhs, 0),
                }
            }
            Some(MarkKind::Eqz { src: cond }) if when_zero => {
                Instruction::BrNez { cond, target: 0 }
            }
            Some(MarkKind::Eqz { src: cond }) => Instruction::BrEqz { cond, target: 0 },
            Some(MarkKind::Select | MarkKind::Other) | None => {
                let cond = self.operand(cond)?;
                if when_zero {
                    Instruction::BrEqz { cond, target: 0 }
                } else {
                    Instruction::BrNez { cond, target: 0 }
                }
            }
        })
    }

    fn visit_if(&mut self, types: BlockTypes<'a>) -> Result<(), Error> {
        let (cond, fused) = self.condition();
        // the entry moves write only slots below the condition's, which the fused comparison
        // does not read, so it is emitted after them and the else path finds every slot written
        self.enter_frame(types.params.len())?;
        let branch = self.conditional_branch(cond, fused, true)?;
        let else_branch = self.emit(branch)?;
        self.charge = None;
        self.push_frame(
            FrameKind::If {
                else_branch: Some(else_branch),
            },
            types,
        );
        Ok(())
    }

    fn visit_else(&mut self) -> Result<(), Error> {
        let frame = self.frames.last().expect("the validator matched `else`");
        if !frame.entered {
            return Ok(());
        }
        let entries = frame.entries;
        if self.reachable {
            self.carry(frame.height, frame.types.results.len())?;
            let branch = self.emit(Instruction::Br { target: 0 })?;
            self.frame_mut().end_branches.push(branch);
        }
        let target = self.pin();
        let frame = self.frame_mut();
        let else_branch = match &mut frame.kind {
            FrameKind::If { else_branch } => else_branch.take(),
            FrameKind::Function | FrameKind::Block | FrameKind::Loop { .. } | FrameKind::Else => {
                None
            }
        };
        frame.kind = FrameKind::Else;
        let params = frame.types.params;
        if let Some(branch) = else_branch {
            self.patch(branch, target)?;
        }
        self.stack.truncate(entries);
        self.push_temps(params)?;
        self.charge = None;
        self.reachable = true;
        Ok(())
    }

    fn visit_end(&mut self) -> Result<(), Error> {
        let frame = self.frames.pop().expect("the validator matched `end`");
        if !frame.entered {
            return Ok(());
        }
        // v1 starts a charge behind every inner `end`, a loop's too
        self.charge = None;
        match frame.kind {
            FrameKind::Function => {
                if self.reachable {
                    self.return_sequence(frame.types.results.len())?;
                }
                self.reachable = false;
            }
            FrameKind::Loop { .. } => {
                // nothing branches to a loop's end: its results stay where they are
                if !self.reachable {
                    self.stack.truncate(frame.entries);
                    self.push_temps(frame.types.results)?;
                }
            }
            FrameKind::Block | FrameKind::If { .. } | FrameKind::Else => {
                if self.reachable {
                    self.carry(frame.height, frame.types.results.len())?;
                }
                let target = self.pin();
                for &branch in &frame.end_branches {
                    self.patch(branch, target)?;
                }
                let mut reachable = self.reachable || !frame.end_branches.is_empty();
                if let FrameKind::If {
                    else_branch: Some(branch),
                } = frame.kind
                {
                    // without `else` the false path reaches the end with the params, which
                    // validation makes the results, already in their slots
                    self.patch(branch, target)?;
                    reachable = true;
                }
                self.stack.truncate(frame.entries);
                self.push_temps(frame.types.results)?;
                self.reachable = reachable;
            }
        }
        Ok(())
    }

    fn push_temps(&mut self, types: &[WasmType]) -> Result<(), Error> {
        for &ty in types {
            self.push(Value::Temp, ty.in_registers())?;
        }
        Ok(())
    }

    fn frame_mut(&mut self) -> &mut Frame<'a> {
        self.frames.last_mut().expect("the function frame is open")
    }

    fn frame_index(&self, depth: u32) -> usize {
        self.frames.len() - 1 - depth as usize
    }

    /// Whether a branch to frame `index` must do anything before it jumps.
    fn branch_needs_moves(&self, index: usize) -> bool {
        let frame = &self.frames[index];
        match frame.kind {
            FrameKind::Function => true,
            FrameKind::Loop { .. } => {
                self.carry_needs_moves(frame.height, frame.types.params.len())
            }
            FrameKind::Block | FrameKind::If { .. } | FrameKind::Else => {
                self.carry_needs_moves(frame.height, frame.types.results.len())
            }
        }
    }

    /// Emits `instruction`, a branch, with its target the label of frame `index`.
    fn emit_branch_to_label(
        &mut self,
        index: usize,
        mut instruction: Instruction,
    ) -> Result<(), Error> {
        if let FrameKind::Loop { head } = self.frames[index].kind {
            instruction.set_target(head)?;
            self.emit(instruction)?;
        } else {
            let branch = self.emit(instruction)?;
            self.frames[index].end_branches.push(branch);
        }
        Ok(())
    }

    /// Everything an unconditional branch to frame `index` does: the carried values into the
    /// frame's slots and the jump, or the return sequence for the function's own frame.
    fn branch_to(&mut self, index: usize) -> Result<(), Error> {
        let frame = &self.frames[index];
        let (height, results) = (frame.height, frame.types.results.len());
        match frame.kind {
            FrameKind::Function => return self.return_sequence(results),
            FrameKind::Loop { .. } => self.carry(height, frame.types.params.len())?,
            FrameKind::Block | FrameKind::If { .. } | FrameKind::Else => {
                self.carry(height, results)?
            }
        }
        self.emit_branch_to_label(index, Instruction::Br { target: 0 })
    }

    fn visit_br_if(&mut self, depth: u32) -> Result<(), Error> {
        let index = self.frame_index(depth);
        let (cond, fused) = self.condition();
        if !self.branch_needs_moves(index) {
            let branch = self.conditional_branch(cond, fused, false)?;
            self.emit_branch_to_label(index, branch)?;
            self.charge = None;
            return Ok(());
        }
        let branch = self.conditional_branch(cond, fused, true)?;
        let over = self.emit(branch)?;
        self.branch_to(index)?;
        let target = self.pin();
        self.patch(over, target)?;
        self.charge = None;
        Ok(())
    }

    fn visit_br_table(&mut self, table: wasmparser::BrTable) -> Result<(), Error> {
        let entry = self.pop();
        let index = self.operand(entry)?;
        let mut depths = table.targets().collect::<Result<Vec<u32>, _>>()?;
        depths.push(table.default());
        let len = u16::try_from(depths.len())
            .map_err(|_| Error::Unsupported("a br_table of more than 65535 targets"))?;
        self.emit(Instruction::BrTable { index, len })?;
        // frames reached through a stub after the table, each with the records jumping there
        let mut stubs: Vec<(usize, Vec<usize>)> = Vec::new();
        for depth in depths {
            let frame = self.frame_index(depth);
            if self.branch_needs_moves(frame) {
                let record = self.emit(Instruction::Br { target: 0 })?;
                match stubs.iter_mut().find(|(index, _)| *index == frame) {
                    Some((_, records)) => records.push(record),
                    None => stubs.push((frame, alloc::vec![record])),
                }
            } else {
                self.emit_branch_to_label(frame, Instruction::Br { target: 0 })?;
            }
        }
        for (frame, records) in stubs {
            let target = self.pin();
            for record in records {
                self.patch(record, target)?;
            }
            self.branch_to(frame)?;
        }
        self.reachable = false;
        Ok(())
    }

    /// Puts the function's `count` results into their own slots and returns them; a single
    /// `Local` result is returned from the local's registers.
    fn return_sequence(&mut self, count: usize) -> Result<(), Error> {
        let results = self.stack.split_off(self.stack.len() - count);
        let words: usize = results.iter().map(|entry| entry.ty.words()).sum();
        let base = match results[..] {
            [Entry {
                value: Value::Local(base),
                ..
            }] => base,
            _ => {
                for &entry in &results {
                    self.place(entry, entry.height)?;
                }
                self.next_slot()
            }
        };
        self.stack.extend(results);
        self.emit(Instruction::Return {
            base,
            // validation bounds the results of a function by 1000
            count: words as u16,
        })?;
        Ok(())
    }
}

/// The immediate form of `op` with `operand` as its right side, if it has one: a constant that
/// sign-extends from `i16`, with `sub` by `c` emitted as `add` of `-c`.
fn immediate(op: BinaryOp, operand: Entry) -> Option<(BinaryOp, i16)> {
    let Value::Const(bits) = operand.value else {
        return None;
    };
    let value = match operand.ty {
        ValueType::I32 => i64::from(bits as i32),
        ValueType::I64 => bits as i64,
    };
    let imm = i16::try_from(value).ok()?;
    match op {
        BinaryOp::Sub if imm != i16::MIN => Some((BinaryOp::Add, -imm)),
        op => Some((op, imm)),
    }
}
