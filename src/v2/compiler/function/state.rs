//! The operators that reach beyond the function's own frame: globals, linear memory and calls.

use super::{FunctionTranslator, Mark, MarkKind, Value};
use crate::v2::{compiler::Global, Error, Instruction, LoadOp, Reg, StoreOp, ValueType};

impl FunctionTranslator<'_> {
    pub(super) fn global_get(&mut self, global: Global) -> Result<(), Error> {
        let (cell, ty) = match global {
            Global::Constant { value, ty } => {
                let bits = match ty {
                    ValueType::I32 => u64::from(value as u32),
                    ValueType::I64 => value,
                };
                return self.push(Value::Const(bits), ty);
            }
            Global::Cells { cell, ty } => (cell, ty),
        };
        let dst = self.next_slot();
        // the slot of an i64 must be inside the frame before its second word is named
        self.push(Value::Temp, ty)?;
        let at = self.emit(Instruction::GlobalGet { dst, cell })?;
        match ty {
            ValueType::I32 => {
                self.mark = Some(Mark {
                    at,
                    kind: MarkKind::Other,
                });
            }
            // no one instruction writes both words, so none can be redirected
            ValueType::I64 => {
                self.emit(Instruction::GlobalGet {
                    dst: dst + 1,
                    cell: cell + 1,
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn global_set(&mut self, global: Global) -> Result<(), Error> {
        let Global::Cells { cell, ty } = global else {
            unreachable!("the validator lets only a mutable global be set");
        };
        let entry = self.pop();
        let src = self.operand(entry)?;
        self.emit(Instruction::GlobalSet { src, cell })?;
        if ty == ValueType::I64 {
            self.emit(Instruction::GlobalSet {
                src: src + 1,
                cell: cell + 1,
            })?;
        }
        Ok(())
    }

    pub(super) fn load(&mut self, op: LoadOp, offset: u32) -> Result<(), Error> {
        let address = self.pop();
        let base = self.operand(address)?;
        let dst = self.slot(address.height);
        let at = match u16::try_from(offset) {
            Ok(offset) => self.emit(op.instruction(dst, base, offset))?,
            Err(_) => {
                let at = self.emit(op.instruction_long(dst, base))?;
                self.emit(Instruction::Offset { value: offset })?;
                at
            }
        };
        self.push_result(op.result(), at, MarkKind::Other)
    }

    pub(super) fn store(&mut self, op: StoreOp, offset: u32) -> Result<(), Error> {
        let value = self.pop();
        let address = self.pop();
        let base = self.operand(address)?;
        let src = self.operand(value)?;
        match u16::try_from(offset) {
            Ok(offset) => self.emit(op.instruction(src, base, offset))?,
            Err(_) => {
                self.emit(op.instruction_long(src, base))?;
                self.emit(Instruction::Offset { value: offset })?
            }
        };
        Ok(())
    }

    pub(super) fn memory_size(&mut self) -> Result<(), Error> {
        let dst = self.next_slot();
        let at = self.emit(Instruction::MemorySize { dst })?;
        self.push_result(ValueType::I32, at, MarkKind::Other)
    }

    pub(super) fn memory_grow(&mut self) -> Result<(), Error> {
        let pages = self.pop();
        let delta = self.operand(pages)?;
        let dst = self.slot(pages.height);
        let at = self.emit(Instruction::MemoryGrow { dst, delta })?;
        self.push_result(ValueType::I32, at, MarkKind::Other)
    }

    pub(super) fn memory_copy(&mut self) -> Result<(), Error> {
        let [dst, src, len] = self.three()?;
        self.emit(Instruction::MemoryCopy { dst, src, len })?;
        Ok(())
    }

    pub(super) fn memory_fill(&mut self) -> Result<(), Error> {
        let [dst, value, len] = self.three()?;
        self.emit(Instruction::MemoryFill { dst, value, len })?;
        Ok(())
    }

    pub(super) fn call(&mut self, func: u32, signature: u16) -> Result<(), Error> {
        let base = self.place_args(signature)?;
        self.emit(Instruction::Call { func, base })?;
        self.push_results(signature)
    }

    pub(super) fn call_host(&mut self, import: u32, signature: u16) -> Result<(), Error> {
        let base = self.place_args(signature)?;
        self.emit(Instruction::CallHost { import, base })?;
        self.push_results(signature)
    }

    pub(super) fn call_indirect(&mut self, signature: u16, table: u16) -> Result<(), Error> {
        let entry = self.pop();
        let index = self.operand(entry)?;
        let base = self.place_args(signature)?;
        let sig = signature;
        if table == 0 {
            self.emit(Instruction::CallIndirect { sig, base, index })?;
        } else {
            self.emit(Instruction::CallTable { sig, base, index })?;
            self.emit(Instruction::Objects { table, source: 0 })?;
        }
        self.push_results(signature)
    }

    pub(super) fn tail_call(&mut self, func: u32, signature: u16) -> Result<(), Error> {
        let base = self.place_args(signature)?;
        self.emit(Instruction::ReturnCall { func, base })?;
        self.reachable = false;
        Ok(())
    }

    pub(super) fn tail_call_indirect(&mut self, signature: u16, table: u16) -> Result<(), Error> {
        let entry = self.pop();
        let index = self.operand(entry)?;
        let base = self.place_args(signature)?;
        let sig = signature;
        if table == 0 {
            self.emit(Instruction::ReturnCallIndirect { sig, base, index })?;
        } else {
            self.emit(Instruction::ReturnCallTable { sig, base, index })?;
            self.emit(Instruction::Objects { table, source: 0 })?;
        }
        self.leave_to_the_host(signature)
    }

    pub(super) fn tail_call_host(&mut self, import: u32, signature: u16) -> Result<(), Error> {
        let base = self.place_args(signature)?;
        self.emit(Instruction::ReturnCallHost { import, base })?;
        self.leave_to_the_host(signature)
    }

    /// Ends the path behind a tail call that can be of the host, whose params and results are at the
    /// start of the frame.
    fn leave_to_the_host(&mut self, signature: u16) -> Result<(), Error> {
        let window = self.declarations.signatures[signature as usize].window_words();
        self.reserve(window.saturating_sub(self.local_words))?;
        self.reachable = false;
        Ok(())
    }

    /// Puts the args of a call into their own slots, where the callee's frame starts with them,
    /// and pops them; returns the first one's register.
    ///
    /// Entries below stay as they are: the callee's frame starts above their slots and above the
    /// caller's locals.
    fn place_args(&mut self, signature: u16) -> Result<Reg, Error> {
        let count = self.declarations.signatures[signature as usize]
            .params()
            .len();
        let args = self.stack.split_off(self.stack.len() - count);
        for entry in args {
            self.place(entry, entry.height)?;
        }
        Ok(self.next_slot())
    }

    fn push_results(&mut self, signature: u16) -> Result<(), Error> {
        let declarations = self.declarations;
        self.push_temps(declarations.signatures[signature as usize].results())
    }
}
