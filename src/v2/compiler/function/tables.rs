//! The operators on tables and on the segments that code copies from.

use super::{FunctionTranslator, MarkKind};
use crate::v2::{compiler::operator::BulkOp, Error, Instruction, Reg, ValueType};

impl FunctionTranslator<'_> {
    pub(super) fn bulk(&mut self, op: BulkOp) -> Result<(), Error> {
        match op {
            BulkOp::TableGet(table) => {
                let entry = self.pop();
                let index = self.operand(entry)?;
                let dst = self.slot(entry.height);
                let at = self.emit(Instruction::TableGet { dst, index, table })?;
                self.push_result(ValueType::I32, at, MarkKind::Other)
            }
            BulkOp::TableSet(table) => {
                let value = self.pop();
                let index = self.pop();
                let index = self.operand(index)?;
                let value = self.operand(value)?;
                let set = Instruction::TableSet {
                    index,
                    value,
                    table,
                };
                self.emit(set).map(drop)
            }
            BulkOp::TableSize(table) => {
                let dst = self.next_slot();
                let at = self.emit(Instruction::TableSize { dst, table })?;
                self.push_result(ValueType::I32, at, MarkKind::Other)
            }
            BulkOp::TableGrow(table) => {
                let delta = self.pop();
                let value = self.pop();
                let dst = self.slot(value.height);
                let value = self.operand(value)?;
                let delta = self.operand(delta)?;
                let at = self.emit(Instruction::TableGrow { dst, value, delta })?;
                self.emit(Instruction::Objects { table, source: 0 })?;
                self.push_result(ValueType::I32, at, MarkKind::Other)
            }
            BulkOp::TableFill(table) => {
                let [dst, value, len] = self.three()?;
                self.emit(Instruction::TableFill { dst, value, len })?;
                self.emit(Instruction::Objects { table, source: 0 })
                    .map(drop)
            }
            BulkOp::TableCopy { to, from } => {
                let [dst, src, len] = self.three()?;
                self.emit(Instruction::TableCopy { dst, src, len })?;
                let objects = Instruction::Objects {
                    table: to,
                    source: from.into(),
                };
                self.emit(objects).map(drop)
            }
            BulkOp::TableInit { table, segment } => {
                let [dst, src, len] = self.three()?;
                self.emit(Instruction::TableInit { dst, src, len })?;
                let objects = Instruction::Objects {
                    table,
                    source: segment,
                };
                self.emit(objects).map(drop)
            }
            BulkOp::MemoryInit(segment) => {
                let [dst, src, len] = self.three()?;
                self.emit(Instruction::MemoryInit { dst, src, len })?;
                let objects = Instruction::Objects {
                    table: 0,
                    source: segment,
                };
                self.emit(objects).map(drop)
            }
            BulkOp::ElemDrop(segment) => self.emit(Instruction::ElemDrop { segment }).map(drop),
            BulkOp::DataDrop(segment) => self.emit(Instruction::DataDrop { segment }).map(drop),
        }
    }

    /// The registers of the three i32 or references on top, the lowest first.
    pub(super) fn three(&mut self) -> Result<[Reg; 3], Error> {
        let mut entries = [self.pop(), self.pop(), self.pop()];
        entries.reverse();
        let mut registers = [0; 3];
        for (register, entry) in registers.iter_mut().zip(entries) {
            *register = self.operand(entry)?;
        }
        Ok(registers)
    }
}
