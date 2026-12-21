//! Single-pass translation of one Wasm function into v2 register code.
//!
//! The Wasm operand stack is tracked at compile time: the value at height `h` lives in
//! register `r(L + h)`, `L` being params plus declared locals. A `local.get` or `i32.const` is
//! not copied anywhere until something needs it in a register, so most of v1's pushes vanish.

use super::{ensure_i32, unsupported_operator};
use crate::{
    v2::{
        BinaryOp, CmpOp, Error, Function, Instruction, Reg, Target, UnaryOp, MAX_INSTRUCTIONS,
        MAX_REGISTERS,
    },
    TrapCode,
};
use alloc::vec::Vec;
use wasmparser::{
    BlockType, FuncType, FuncValidator, FunctionBody, Operator, ValType, WasmModuleResources,
};

/// A compile-time operand-stack entry.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Entry {
    /// The current value of a local, read from its register when consumed.
    Local(Reg),
    /// A constant, written to a register only when an operation has no immediate form for it.
    Const(u32),
    /// A value held in the register of its own stack slot.
    Temp,
}

#[derive(Debug, Copy, Clone)]
enum Rhs {
    Reg(Reg),
    Imm(i16),
}

/// What the last emitted instruction computed into the top entry, while that still holds.
#[derive(Debug, Copy, Clone)]
enum Mark {
    Compare { cmp: CmpOp, lhs: Reg, rhs: Rhs },
    Eqz { src: Reg },
    Select,
    Other,
}

#[derive(Debug, Copy, Clone)]
struct Arity {
    params: usize,
    results: usize,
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
struct Frame {
    kind: FrameKind,
    /// The stack height below the frame's params; its params or results live from here up.
    height: usize,
    arity: Arity,
    /// Whether the frame was entered from reachable code; code inside a frame that was not is
    /// validated only.
    entered: bool,
    /// The branches to patch to the frame's end once it is known.
    end_branches: Vec<usize>,
}

/// The subset's operators, with block types resolved; everything else is rejected before
/// reachability is looked at, so dead code cannot smuggle an unsupported operator through.
enum Op<'a> {
    Const(u32),
    Unary(UnaryOp),
    Binary(BinaryOp),
    LocalGet(Reg),
    LocalSet(Reg),
    LocalTee(Reg),
    Drop,
    Select,
    Nop,
    Unreachable,
    Block(Arity),
    Loop(Arity),
    If(Arity),
    Else,
    End,
    Br(u32),
    BrIf(u32),
    BrTable(wasmparser::BrTable<'a>),
    Return,
}

pub(super) struct FunctionTranslator {
    params: u16,
    results: u16,
    /// Params plus declared locals: the first register of the operand stack.
    locals: usize,
    stack: Vec<Entry>,
    max_height: usize,
    code: Vec<Instruction>,
    frames: Vec<Frame>,
    mark: Option<Mark>,
    reachable: bool,
}

impl FunctionTranslator {
    pub(super) fn new(func_type: FuncType) -> Self {
        // the validator caps a function type at 1000 params and 1000 results
        let params = func_type.params().len() as u16;
        let results = func_type.results().len() as u16;
        Self {
            params,
            results,
            locals: params as usize,
            stack: Vec::new(),
            max_height: 0,
            code: Vec::new(),
            frames: Vec::new(),
            mark: None,
            reachable: true,
        }
    }

    pub(super) fn translate<R: WasmModuleResources>(
        mut self,
        validator: &mut FuncValidator<R>,
        body: &FunctionBody,
    ) -> Result<Function, Error> {
        let mut locals_reader = body.get_locals_reader()?;
        for _ in 0..locals_reader.get_count() {
            let offset = locals_reader.original_position();
            let (count, ty) = locals_reader.read()?;
            validator.define_locals(offset, count, ty)?;
            ensure_i32(&[ty])?;
            self.locals += count as usize;
        }
        if self.locals > MAX_REGISTERS {
            return Err(Error::TooManyRegisters {
                registers: self.locals,
            });
        }
        self.frames.push(Frame {
            kind: FrameKind::Function,
            height: 0,
            arity: Arity {
                params: 0,
                results: self.results as usize,
            },
            entered: true,
            end_branches: Vec::new(),
        });
        let mut reader = body.get_operators_reader()?;
        while !reader.eof() {
            let offset = reader.original_position();
            let operator = reader.read()?;
            validator.op(offset, &operator)?;
            let op = classify(operator, validator.resources())?;
            self.operator(op)?;
        }
        reader.finish()?;
        let registers = self.locals + self.max_height;
        Ok(Function::new(
            self.params,
            self.results,
            (self.locals - self.params as usize) as u16,
            // `push` keeps every slot register, and so their count, at most `MAX_REGISTERS`
            registers as u16,
            self.code,
        ))
    }

    fn operator(&mut self, op: Op) -> Result<(), Error> {
        if !self.reachable {
            return match op {
                Op::Block(arity) | Op::Loop(arity) | Op::If(arity) => {
                    self.frames.push(Frame {
                        kind: FrameKind::Block,
                        height: self.stack.len(),
                        arity,
                        entered: false,
                        end_branches: Vec::new(),
                    });
                    Ok(())
                }
                Op::Else => self.visit_else(),
                Op::End => self.visit_end(),
                Op::Const(_)
                | Op::Unary(_)
                | Op::Binary(_)
                | Op::LocalGet(_)
                | Op::LocalSet(_)
                | Op::LocalTee(_)
                | Op::Drop
                | Op::Select
                | Op::Nop
                | Op::Unreachable
                | Op::Br(_)
                | Op::BrIf(_)
                | Op::BrTable(_)
                | Op::Return => Ok(()),
            };
        }
        match op {
            Op::Const(value) => self.push(Entry::Const(value)),
            Op::Unary(op) => self.unary(op),
            Op::Binary(op) => self.binary(op),
            Op::LocalGet(local) => self.push(Entry::Local(local)),
            Op::LocalSet(local) => self.local_set(local, false),
            Op::LocalTee(local) => self.local_set(local, true),
            Op::Drop => {
                self.pop();
                Ok(())
            }
            Op::Select => self.select(),
            Op::Nop => Ok(()),
            Op::Unreachable => {
                self.emit(Instruction::Trap {
                    code: TrapCode::UnreachableCodeReached,
                })?;
                self.reachable = false;
                Ok(())
            }
            Op::Block(arity) => self.visit_block(arity),
            Op::Loop(arity) => self.visit_loop(arity),
            Op::If(arity) => self.visit_if(arity),
            Op::Else => self.visit_else(),
            Op::End => self.visit_end(),
            Op::Br(depth) => {
                self.branch_to(self.frame_index(depth))?;
                self.reachable = false;
                Ok(())
            }
            Op::BrIf(depth) => self.visit_br_if(depth),
            Op::BrTable(targets) => self.visit_br_table(targets),
            Op::Return => {
                self.return_sequence()?;
                self.reachable = false;
                Ok(())
            }
        }
    }

    fn slot(&self, height: usize) -> Reg {
        // `push` keeps `locals + max_height` at most `MAX_REGISTERS`
        (self.locals + height) as Reg
    }

    fn push(&mut self, entry: Entry) -> Result<(), Error> {
        self.stack.push(entry);
        self.mark = None;
        if self.stack.len() > self.max_height {
            self.max_height = self.stack.len();
            if self.locals + self.max_height > MAX_REGISTERS {
                return Err(Error::TooManyRegisters {
                    registers: self.locals + self.max_height,
                });
            }
        }
        Ok(())
    }

    fn push_result(&mut self, mark: Mark) -> Result<(), Error> {
        self.push(Entry::Temp)?;
        self.mark = Some(mark);
        Ok(())
    }

    fn pop(&mut self) -> Entry {
        self.mark = None;
        self.stack
            .pop()
            .expect("the validator checked the operand stack height")
    }

    fn emit(&mut self, instruction: Instruction) -> Result<usize, Error> {
        if self.code.len() >= MAX_INSTRUCTIONS {
            return Err(Error::FunctionTooLarge {
                instructions: self.code.len() + 1,
            });
        }
        self.code.push(instruction);
        self.mark = None;
        Ok(self.code.len() - 1)
    }

    /// The target of the next instruction emitted.
    fn pin(&mut self) -> Result<Target, Error> {
        self.mark = None;
        Target::try_from(self.code.len()).map_err(|_| Error::FunctionTooLarge {
            instructions: self.code.len() + 1,
        })
    }

    fn patch(&mut self, branch: usize, target: Target) {
        let patched = self.code[branch].set_target(target);
        debug_assert!(patched, "only branches are patched");
    }

    /// The register holding `entry` at stack height `height`; a constant is written into the
    /// register of its slot first.
    fn operand(&mut self, entry: Entry, height: usize) -> Result<Reg, Error> {
        match entry {
            Entry::Local(local) => Ok(local),
            Entry::Temp => Ok(self.slot(height)),
            Entry::Const(value) => {
                let dst = self.slot(height);
                self.emit(Instruction::Const { dst, value })?;
                Ok(dst)
            }
        }
    }

    /// Whether moving `entry` from height `from` into the slot at height `to` emits anything.
    fn needs_place(entry: Entry, from: usize, to: usize) -> bool {
        entry != Entry::Temp || from != to
    }

    fn place(&mut self, entry: Entry, from: usize, to: usize) -> Result<(), Error> {
        let dst = self.slot(to);
        match entry {
            Entry::Local(src) => self.emit(Instruction::Move { dst, src })?,
            Entry::Const(value) => self.emit(Instruction::Const { dst, value })?,
            Entry::Temp if from != to => self.emit(Instruction::Move {
                dst,
                src: self.slot(from),
            })?,
            Entry::Temp => return Ok(()),
        };
        Ok(())
    }

    /// Moves the top `count` entries into the slots from `height` up, in ascending order: every
    /// carried value sits at or above its destination, so no move overwrites a source still to
    /// be read.
    fn carry(&mut self, height: usize, count: usize) -> Result<(), Error> {
        let len = self.stack.len();
        for j in 0..count {
            let from = len - count + j;
            self.place(self.stack[from], from, height + j)?;
        }
        Ok(())
    }

    fn carry_needs_moves(&self, height: usize, count: usize) -> bool {
        let len = self.stack.len();
        (0..count).any(|j| {
            let from = len - count + j;
            Self::needs_place(self.stack[from], from, height + j)
        })
    }

    fn unary(&mut self, op: UnaryOp) -> Result<(), Error> {
        let entry = self.pop();
        let height = self.stack.len();
        let src = self.operand(entry, height)?;
        self.emit(op.instruction(self.slot(height), src))?;
        self.push_result(match op {
            UnaryOp::Eqz => Mark::Eqz { src },
            UnaryOp::Clz
            | UnaryOp::Ctz
            | UnaryOp::Popcnt
            | UnaryOp::Extend8S
            | UnaryOp::Extend16S => Mark::Other,
        })
    }

    fn binary(&mut self, op: BinaryOp) -> Result<(), Error> {
        let rhs = self.pop();
        let lhs = self.pop();
        let height = self.stack.len();
        let dst = self.slot(height);
        let (instruction, mark_lhs, mark_rhs) = if let Some((form, imm)) = immediate(op, rhs) {
            let lhs = self.operand(lhs, height)?;
            (form.instruction_imm(dst, lhs, imm), lhs, Rhs::Imm(imm))
        } else if let Some((form, imm)) = immediate(op, lhs).filter(|_| op.is_commutative()) {
            let rhs = self.operand(rhs, height + 1)?;
            (form.instruction_imm(dst, rhs, imm), rhs, Rhs::Imm(imm))
        } else {
            let lhs = self.operand(lhs, height)?;
            let rhs = self.operand(rhs, height + 1)?;
            (op.instruction(dst, lhs, rhs), lhs, Rhs::Reg(rhs))
        };
        self.emit(instruction)?;
        self.push_result(match op.comparison() {
            Some(cmp) => Mark::Compare {
                cmp,
                lhs: mark_lhs,
                rhs: mark_rhs,
            },
            None => Mark::Other,
        })
    }

    /// Wasm `select`: the first value is put into the result slot, then `Select` overwrites
    /// it with the second when the condition is zero.
    fn select(&mut self) -> Result<(), Error> {
        let cond = self.pop();
        let second = self.pop();
        let first = self.pop();
        let height = self.stack.len();
        let dst = self.slot(height);
        match first {
            Entry::Local(src) => {
                self.emit(Instruction::Move { dst, src })?;
            }
            Entry::Const(value) => {
                self.emit(Instruction::Const { dst, value })?;
            }
            Entry::Temp => {}
        }
        let src = self.operand(second, height + 1)?;
        let cond = self.operand(cond, height + 2)?;
        self.emit(Instruction::Select { dst, src, cond })?;
        self.push_result(Mark::Select)
    }

    fn local_set(&mut self, local: Reg, tee: bool) -> Result<(), Error> {
        let mark = self.mark.take();
        let value = self.pop();
        if value == Entry::Local(local) {
            return if tee { self.push(value) } else { Ok(()) };
        }
        let height = self.stack.len();
        // a reference to the local lower on the stack must keep the value it had
        let mut preserved = false;
        for i in 0..height {
            if self.stack[i] == Entry::Local(local) {
                self.emit(Instruction::Move {
                    dst: self.slot(i),
                    src: local,
                })?;
                self.stack[i] = Entry::Temp;
                preserved = true;
            }
        }
        match value {
            Entry::Local(src) => {
                self.emit(Instruction::Move { dst: local, src })?;
            }
            Entry::Const(value) => {
                self.emit(Instruction::Const { dst: local, value })?;
            }
            Entry::Temp => {
                // `Select`'s destination already holds its first value, so it cannot write the
                // local directly without selecting between the local's old value and the second
                let rewrite =
                    !preserved && matches!(mark, Some(mark) if !matches!(mark, Mark::Select));
                let rewritten = rewrite
                    && self
                        .code
                        .last_mut()
                        .is_some_and(|last| last.set_result(local));
                if !rewritten {
                    self.emit(Instruction::Move {
                        dst: local,
                        src: self.slot(height),
                    })?;
                }
            }
        }
        if tee {
            self.push(Entry::Local(local))?;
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
            if matches!(entry, Entry::Local(_)) || (is_param && entry != Entry::Temp) {
                self.place(entry, i, i)?;
                self.stack[i] = Entry::Temp;
            }
        }
        Ok(())
    }

    fn visit_block(&mut self, arity: Arity) -> Result<(), Error> {
        self.mark = None;
        self.enter_frame(arity.params)?;
        self.frames.push(Frame {
            kind: FrameKind::Block,
            height: self.stack.len() - arity.params,
            arity,
            entered: true,
            end_branches: Vec::new(),
        });
        Ok(())
    }

    fn visit_loop(&mut self, arity: Arity) -> Result<(), Error> {
        self.enter_frame(arity.params)?;
        let head = self.pin()?;
        self.frames.push(Frame {
            kind: FrameKind::Loop { head },
            height: self.stack.len() - arity.params,
            arity,
            entered: true,
            end_branches: Vec::new(),
        });
        Ok(())
    }

    /// Takes the condition off the stack; a comparison or `eqz` that computed it is taken out
    /// of the code, to be emitted as the branch itself.
    fn condition(&mut self) -> (Entry, Option<Mark>) {
        let mark = self.mark.take();
        let cond = self.pop();
        let fused = match mark {
            Some(mark @ (Mark::Compare { .. } | Mark::Eqz { .. })) => {
                self.code.pop();
                Some(mark)
            }
            Some(Mark::Select | Mark::Other) | None => None,
        };
        (cond, fused)
    }

    /// A branch, its target still to be set, taken when the condition `cond` (or the fused
    /// comparison that computed it) is zero if `when_zero`, nonzero otherwise. A constant
    /// condition is first written into its slot.
    fn conditional_branch(
        &mut self,
        cond: Entry,
        fused: Option<Mark>,
        when_zero: bool,
    ) -> Result<Instruction, Error> {
        Ok(match fused {
            Some(Mark::Compare { cmp, lhs, rhs }) => {
                let cmp = if when_zero { cmp.inverse() } else { cmp };
                match rhs {
                    Rhs::Reg(rhs) => cmp.branch(lhs, rhs, 0),
                    Rhs::Imm(rhs) => cmp.branch_imm(lhs, rhs, 0),
                }
            }
            Some(Mark::Eqz { src: cond }) if when_zero => Instruction::BrNez { cond, target: 0 },
            Some(Mark::Eqz { src: cond }) => Instruction::BrEqz { cond, target: 0 },
            Some(Mark::Select | Mark::Other) | None => {
                let cond = self.operand(cond, self.stack.len())?;
                if when_zero {
                    Instruction::BrEqz { cond, target: 0 }
                } else {
                    Instruction::BrNez { cond, target: 0 }
                }
            }
        })
    }

    fn visit_if(&mut self, arity: Arity) -> Result<(), Error> {
        let (cond, fused) = self.condition();
        // the entry moves write only slots below the condition's, which the fused comparison
        // does not read, so it is emitted after them and the else path finds every slot written
        self.enter_frame(arity.params)?;
        let branch = self.conditional_branch(cond, fused, true)?;
        let else_branch = self.emit(branch)?;
        self.frames.push(Frame {
            kind: FrameKind::If {
                else_branch: Some(else_branch),
            },
            height: self.stack.len() - arity.params,
            arity,
            entered: true,
            end_branches: Vec::new(),
        });
        Ok(())
    }

    fn visit_else(&mut self) -> Result<(), Error> {
        let frame = self.frames.last().expect("the validator matched `else`");
        if !frame.entered {
            return Ok(());
        }
        let (height, arity) = (frame.height, frame.arity);
        if self.reachable {
            self.carry(height, arity.results)?;
            let branch = self.emit(Instruction::Br { target: 0 })?;
            self.frame_mut().end_branches.push(branch);
        }
        let target = self.pin()?;
        let frame = self.frame_mut();
        let else_branch = match &mut frame.kind {
            FrameKind::If { else_branch } => else_branch.take(),
            FrameKind::Function | FrameKind::Block | FrameKind::Loop { .. } | FrameKind::Else => {
                None
            }
        };
        frame.kind = FrameKind::Else;
        if let Some(branch) = else_branch {
            self.patch(branch, target);
        }
        self.stack.truncate(height);
        self.push_temps(arity.params)?;
        self.reachable = true;
        Ok(())
    }

    fn visit_end(&mut self) -> Result<(), Error> {
        let frame = self.frames.pop().expect("the validator matched `end`");
        if !frame.entered {
            return Ok(());
        }
        match frame.kind {
            FrameKind::Function => {
                if self.reachable {
                    self.return_sequence()?;
                }
                self.reachable = false;
            }
            FrameKind::Loop { .. } => {
                // nothing branches to a loop's end: its results stay where they are
                if !self.reachable {
                    self.stack.truncate(frame.height);
                    self.push_temps(frame.arity.results)?;
                }
            }
            FrameKind::Block | FrameKind::If { .. } | FrameKind::Else => {
                if self.reachable {
                    self.carry(frame.height, frame.arity.results)?;
                }
                let target = self.pin()?;
                for &branch in &frame.end_branches {
                    self.patch(branch, target);
                }
                let mut reachable = self.reachable || !frame.end_branches.is_empty();
                if let FrameKind::If {
                    else_branch: Some(branch),
                } = frame.kind
                {
                    // without `else` the false path reaches the end with the params, which
                    // validation makes the results, already in their slots
                    self.patch(branch, target);
                    reachable = true;
                }
                self.stack.truncate(frame.height);
                self.push_temps(frame.arity.results)?;
                self.reachable = reachable;
            }
        }
        Ok(())
    }

    fn push_temps(&mut self, count: usize) -> Result<(), Error> {
        for _ in 0..count {
            self.push(Entry::Temp)?;
        }
        Ok(())
    }

    fn frame_mut(&mut self) -> &mut Frame {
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
            FrameKind::Loop { .. } => self.carry_needs_moves(frame.height, frame.arity.params),
            FrameKind::Block | FrameKind::If { .. } | FrameKind::Else => {
                self.carry_needs_moves(frame.height, frame.arity.results)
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
            instruction.set_target(head);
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
        let (height, arity) = (frame.height, frame.arity);
        match frame.kind {
            FrameKind::Function => return self.return_sequence(),
            FrameKind::Loop { .. } => self.carry(height, arity.params)?,
            FrameKind::Block | FrameKind::If { .. } | FrameKind::Else => {
                self.carry(height, arity.results)?
            }
        }
        self.emit_branch_to_label(index, Instruction::Br { target: 0 })
    }

    fn visit_br_if(&mut self, depth: u32) -> Result<(), Error> {
        let index = self.frame_index(depth);
        let (cond, fused) = self.condition();
        if !self.branch_needs_moves(index) {
            let branch = self.conditional_branch(cond, fused, false)?;
            return self.emit_branch_to_label(index, branch);
        }
        let branch = self.conditional_branch(cond, fused, true)?;
        let over = self.emit(branch)?;
        self.branch_to(index)?;
        let target = self.pin()?;
        self.patch(over, target);
        Ok(())
    }

    fn visit_br_table(&mut self, table: wasmparser::BrTable) -> Result<(), Error> {
        let entry = self.pop();
        let index = self.operand(entry, self.stack.len())?;
        let mut depths = table.targets().collect::<Result<Vec<u32>, _>>()?;
        depths.push(table.default());
        let len = u16::try_from(depths.len()).map_err(|_| Error::FunctionTooLarge {
            instructions: self.code.len() + depths.len(),
        })?;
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
            let target = self.pin()?;
            for record in records {
                self.patch(record, target);
            }
            self.branch_to(frame)?;
        }
        self.reachable = false;
        Ok(())
    }

    /// Puts the function's results into their own slots and returns them; a single `Local`
    /// result is returned from the local's register.
    fn return_sequence(&mut self) -> Result<(), Error> {
        let count = self.results as usize;
        let len = self.stack.len();
        if count == 1 {
            if let Entry::Local(base) = self.stack[len - 1] {
                self.emit(Instruction::Return { base, count: 1 })?;
                return Ok(());
            }
        }
        for from in len - count..len {
            self.place(self.stack[from], from, from)?;
        }
        self.emit(Instruction::Return {
            base: self.slot(len - count),
            count: self.results,
        })?;
        Ok(())
    }
}

/// The immediate form of `op` with `operand` as its right side, if it has one: a constant that
/// fits `i16`, with `sub` by `c` emitted as `add` of `-c`.
fn immediate(op: BinaryOp, operand: Entry) -> Option<(BinaryOp, i16)> {
    let Entry::Const(value) = operand else {
        return None;
    };
    let imm = i16::try_from(value as i32).ok()?;
    match op {
        BinaryOp::Sub if imm != i16::MIN => Some((BinaryOp::Add, -imm)),
        op => Some((op, imm)),
    }
}

fn block_arity<R: WasmModuleResources>(
    block_type: BlockType,
    resources: &R,
) -> Result<Arity, Error> {
    match block_type {
        BlockType::Empty => Ok(Arity {
            params: 0,
            results: 0,
        }),
        BlockType::Type(ValType::I32) => Ok(Arity {
            params: 0,
            results: 1,
        }),
        BlockType::Type(_) => Err(Error::Unsupported("types other than i32")),
        BlockType::FuncType(index) => {
            let func_type = resources
                .sub_type_at(index)
                .expect("the validator checked the block type index")
                .unwrap_func();
            ensure_i32(func_type.params())?;
            ensure_i32(func_type.results())?;
            Ok(Arity {
                params: func_type.params().len(),
                results: func_type.results().len(),
            })
        }
    }
}

fn classify<'a, R: WasmModuleResources>(
    operator: Operator<'a>,
    resources: &R,
) -> Result<Op<'a>, Error> {
    use Operator as O;
    // the validator checked every local index against the frame, which is at most
    // `MAX_REGISTERS` wide
    let local = |index: u32| index as Reg;
    Ok(match operator {
        O::Nop => Op::Nop,
        O::Unreachable => Op::Unreachable,
        O::Block { blockty } => Op::Block(block_arity(blockty, resources)?),
        O::Loop { blockty } => Op::Loop(block_arity(blockty, resources)?),
        O::If { blockty } => Op::If(block_arity(blockty, resources)?),
        O::Else => Op::Else,
        O::End => Op::End,
        O::Br { relative_depth } => Op::Br(relative_depth),
        O::BrIf { relative_depth } => Op::BrIf(relative_depth),
        O::BrTable { targets } => Op::BrTable(targets),
        O::Return => Op::Return,
        O::Drop => Op::Drop,
        O::Select => Op::Select,
        O::TypedSelect { ty } => {
            ensure_i32(&[ty])?;
            Op::Select
        }
        O::LocalGet { local_index } => Op::LocalGet(local(local_index)),
        O::LocalSet { local_index } => Op::LocalSet(local(local_index)),
        O::LocalTee { local_index } => Op::LocalTee(local(local_index)),
        O::I32Const { value } => Op::Const(value as u32),
        O::I32Eqz => Op::Unary(UnaryOp::Eqz),
        O::I32Clz => Op::Unary(UnaryOp::Clz),
        O::I32Ctz => Op::Unary(UnaryOp::Ctz),
        O::I32Popcnt => Op::Unary(UnaryOp::Popcnt),
        O::I32Extend8S => Op::Unary(UnaryOp::Extend8S),
        O::I32Extend16S => Op::Unary(UnaryOp::Extend16S),
        O::I32Add => Op::Binary(BinaryOp::Add),
        O::I32Sub => Op::Binary(BinaryOp::Sub),
        O::I32Mul => Op::Binary(BinaryOp::Mul),
        O::I32DivS => Op::Binary(BinaryOp::DivS),
        O::I32DivU => Op::Binary(BinaryOp::DivU),
        O::I32RemS => Op::Binary(BinaryOp::RemS),
        O::I32RemU => Op::Binary(BinaryOp::RemU),
        O::I32And => Op::Binary(BinaryOp::And),
        O::I32Or => Op::Binary(BinaryOp::Or),
        O::I32Xor => Op::Binary(BinaryOp::Xor),
        O::I32Shl => Op::Binary(BinaryOp::Shl),
        O::I32ShrS => Op::Binary(BinaryOp::ShrS),
        O::I32ShrU => Op::Binary(BinaryOp::ShrU),
        O::I32Rotl => Op::Binary(BinaryOp::Rotl),
        O::I32Rotr => Op::Binary(BinaryOp::Rotr),
        O::I32Eq => Op::Binary(BinaryOp::Eq),
        O::I32Ne => Op::Binary(BinaryOp::Ne),
        O::I32LtS => Op::Binary(BinaryOp::LtS),
        O::I32LtU => Op::Binary(BinaryOp::LtU),
        O::I32GtS => Op::Binary(BinaryOp::GtS),
        O::I32GtU => Op::Binary(BinaryOp::GtU),
        O::I32LeS => Op::Binary(BinaryOp::LeS),
        O::I32LeU => Op::Binary(BinaryOp::LeU),
        O::I32GeS => Op::Binary(BinaryOp::GeS),
        O::I32GeU => Op::Binary(BinaryOp::GeU),
        O::Call { .. }
        | O::CallIndirect { .. }
        | O::ReturnCall { .. }
        | O::ReturnCallIndirect { .. } => return Err(Error::Unsupported("calls")),
        operator => return Err(unsupported_operator(&operator)),
    })
}
