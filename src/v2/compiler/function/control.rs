//! Structured control flow: the frames of blocks and the branches to their ends and heads.

use super::{Entry, Frame, FrameKind, FunctionTranslator, MarkKind, Value};
use crate::v2::{compiler::operator::BlockTypes, Error, Instruction, Rhs, WasmType};
use alloc::vec::Vec;

impl<'a> FunctionTranslator<'a> {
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

    pub(super) fn visit_block(&mut self, types: BlockTypes<'a>) -> Result<(), Error> {
        self.mark = None;
        self.enter_frame(types.params.len())?;
        self.push_frame(FrameKind::Block, types);
        Ok(())
    }

    pub(super) fn visit_loop(&mut self, types: BlockTypes<'a>) -> Result<(), Error> {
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

    pub(super) fn visit_if(&mut self, types: BlockTypes<'a>) -> Result<(), Error> {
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

    pub(super) fn visit_else(&mut self) -> Result<(), Error> {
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

    pub(super) fn visit_end(&mut self) -> Result<(), Error> {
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

    pub(super) fn push_temps(&mut self, types: &[WasmType]) -> Result<(), Error> {
        for &ty in types {
            self.push(Value::Temp, ty.in_registers())?;
        }
        Ok(())
    }

    fn frame_mut(&mut self) -> &mut Frame<'a> {
        self.frames.last_mut().expect("the function frame is open")
    }

    pub(super) fn frame_index(&self, depth: u32) -> usize {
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
    pub(super) fn branch_to(&mut self, index: usize) -> Result<(), Error> {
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

    pub(super) fn visit_br_if(&mut self, depth: u32) -> Result<(), Error> {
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

    pub(super) fn visit_br_table(&mut self, table: wasmparser::BrTable) -> Result<(), Error> {
        let entry = self.pop();
        let index = self.operand(entry)?;
        let mut depths = table.targets().collect::<Result<Vec<u32>, _>>()?;
        depths.push(table.default());
        // validation bounds the targets of one by far less than a `u32`
        let len = depths.len() as u32;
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
    pub(super) fn return_sequence(&mut self, count: usize) -> Result<(), Error> {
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
