//! The rules for the code of a function, which the executor's unchecked access to registers, code
//! and what the module lists rests on.

use super::{Body, Care, Function, Helpers, Import, Signature, MAX_CHARGE, MAX_STACK_SLOTS};
use crate::v2::{Family, FunctionRule, Instruction, Metering};
use alloc::vec::Vec;

/// What the code of a function may name in its module.
pub(super) struct Context<'a> {
    pub(super) metering: Metering,
    pub(super) care: Care,
    pub(super) signatures: &'a [Signature],
    pub(super) imports: &'a [Import],
    /// The signature of each function.
    pub(super) functions: Vec<u16>,
    pub(super) globals: usize,
    pub(super) tables: usize,
    pub(super) element_segments: usize,
    pub(super) data_segments: usize,
}

impl Context<'_> {
    pub(super) fn check(&self, body: Body) -> Result<Function, FunctionRule> {
        let Body {
            signature,
            locals,
            registers,
            room,
            helpers,
            code,
        } = body;
        let types = self
            .signatures
            .get(signature as usize)
            .ok_or(FunctionRule::SignatureOutOfRange { signature })?;
        // every signature's words are at most `MAX_REGISTERS`
        let function = Function {
            signature,
            params: types.param_words() as u16,
            results: types.result_words() as u16,
            locals,
            registers,
            room,
            helpers,
            code,
        };
        let room = room.max(helpers.slots);
        if usize::from(room) > MAX_STACK_SLOTS {
            return Err(FunctionRule::Room { room });
        }
        if function.params as usize + locals as usize > registers as usize {
            return Err(FunctionRule::FrameTooSmall {
                params: function.params,
                locals,
                registers,
            });
        }
        let len = function.code.len();
        if len == 0 {
            return Err(FunctionRule::NoCode);
        }
        for pc in 0..len {
            self.check_instruction(&function, pc)?;
        }
        let last = match function.code[len - 1] {
            Instruction::Objects { .. } => len - 2,
            _ => len - 1,
        };
        match function.code[last].family() {
            Family::Br { .. }
            | Family::ReturnCall { .. }
            | Family::ReturnCallIndirect { .. }
            | Family::ReturnCallTable { .. }
            | Family::ReturnCallHost { .. }
            | Family::Return { .. }
            | Family::Trap { .. } => Ok(function),
            Family::Const { .. }
            | Family::Move { .. }
            | Family::Move64 { .. }
            | Family::Unary { .. }
            | Family::Unary64 { .. }
            | Family::Binary { .. }
            | Family::Binary64 { .. }
            | Family::Select { .. }
            | Family::Select64 { .. }
            | Family::Load { .. }
            | Family::Store { .. }
            | Family::Offset { .. }
            | Family::MemorySize { .. }
            | Family::MemoryGrow { .. }
            | Family::MemoryCopy { .. }
            | Family::MemoryFill { .. }
            | Family::MemoryInit { .. }
            | Family::TableGet { .. }
            | Family::TableSet { .. }
            | Family::TableSize { .. }
            | Family::TableGrow { .. }
            | Family::TableFill { .. }
            | Family::TableCopy { .. }
            | Family::TableInit { .. }
            | Family::ElemDrop { .. }
            | Family::DataDrop { .. }
            | Family::Objects { .. }
            | Family::Wide { .. }
            | Family::GlobalGet { .. }
            | Family::GlobalSet { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::BrTable { .. }
            | Family::Call { .. }
            | Family::CallIndirect { .. }
            | Family::CallTable { .. }
            | Family::CallHost { .. }
            | Family::HelperRoom { .. }
            | Family::DivSRoom { .. }
            | Family::Fuel { .. } => Err(FunctionRule::NoTerminator),
        }
    }

    fn check_instruction(&self, function: &Function, pc: usize) -> Result<(), FunctionRule> {
        let Function {
            results,
            registers,
            helpers,
            code,
            ..
        } = function;
        let instruction = code[pc];
        let in_frame = |base: u16, words: usize| base as usize + words <= *registers as usize;
        for (reg, ty, _) in instruction.operands() {
            if !in_frame(reg, ty.words()) {
                return Err(FunctionRule::RegisterOutOfRange { pc, reg });
            }
        }
        if let Some(target) = instruction.target() {
            match code.get(target as usize) {
                None => return Err(FunctionRule::TargetOutOfRange { pc, target }),
                Some(Instruction::Offset { .. } | Instruction::Objects { .. }) => {
                    return Err(FunctionRule::TargetIsRecord { pc, target });
                }
                Some(_) => {}
            }
        }
        let objects_follow = matches!(code.get(pc + 1), Some(Instruction::Objects { .. }));
        if instruction.has_objects() && !objects_follow {
            return Err(FunctionRule::MissingObjects { pc });
        }
        match instruction.family() {
            Family::Return { base, count } => {
                if !in_frame(base, count as usize) {
                    return Err(FunctionRule::ReturnOutOfRange { pc });
                }
                if count != *results {
                    return Err(FunctionRule::ReturnCount { pc, count });
                }
            }
            Family::BrTable { len: 0, .. } => return Err(FunctionRule::EmptyBranchTable { pc }),
            Family::BrTable { len: records, .. } => {
                let records = code.get(pc + 1..pc + 1 + records as usize);
                let is_br = |record: &Instruction| matches!(record, Instruction::Br { .. });
                if !records.is_some_and(|records| records.iter().all(is_br)) {
                    return Err(FunctionRule::BranchTableRecords { pc });
                }
            }
            Family::Call { func, base } => {
                let signature = self
                    .functions
                    .get(func as usize)
                    .ok_or(FunctionRule::CalleeOutOfRange { pc, func })?;
                self.check_call(pc, *signature, base, in_frame)?;
            }
            Family::CallIndirect { sig, base, .. } => {
                self.check_table(pc, 0)?;
                self.check_call(pc, sig, base, in_frame)?;
            }
            Family::CallTable { sig, base, .. } => self.check_call(pc, sig, base, in_frame)?,
            Family::CallHost { import, base } => {
                let &Import { signature, .. } = self
                    .imports
                    .get(import as usize)
                    .ok_or(FunctionRule::ImportOutOfRange { pc, import })?;
                self.check_call(pc, signature, base, in_frame)?;
            }
            Family::ReturnCall { func, base } => {
                let signature = self
                    .functions
                    .get(func as usize)
                    .ok_or(FunctionRule::CalleeOutOfRange { pc, func })?;
                self.check_tail_call(pc, *signature, base, *results, in_frame)?;
            }
            Family::ReturnCallIndirect { sig, base, .. } => {
                self.check_table(pc, 0)?;
                self.check_tail_call(pc, sig, base, *results, in_frame)?;
                // as below, where the entry is an import
                self.check_call(pc, sig, 0, in_frame)?;
            }
            Family::ReturnCallTable { sig, base, .. } => {
                self.check_tail_call(pc, sig, base, *results, in_frame)?;
                self.check_call(pc, sig, 0, in_frame)?;
            }
            Family::ReturnCallHost { import, base } => {
                let &Import { signature, .. } = self
                    .imports
                    .get(import as usize)
                    .ok_or(FunctionRule::ImportOutOfRange { pc, import })?;
                self.check_tail_call(pc, signature, base, *results, in_frame)?;
                // the host's window is the start of the frame
                self.check_call(pc, signature, 0, in_frame)?;
            }
            Family::GlobalGet { cell, .. } | Family::GlobalSet { cell, .. } => {
                if cell as usize >= self.globals {
                    return Err(FunctionRule::GlobalOutOfRange { pc, cell });
                }
            }
            Family::TableGet { table, .. }
            | Family::TableSet { table, .. }
            | Family::TableSize { table, .. } => self.check_table(pc, table.into())?,
            Family::ElemDrop { segment } => check_segment(pc, segment, self.element_segments)?,
            Family::DataDrop { segment } => check_segment(pc, segment, self.data_segments)?,
            Family::Load { .. } | Family::Store { .. } => {
                let offset_follows = matches!(code.get(pc + 1), Some(Instruction::Offset { .. }));
                if instruction.is_long() && !offset_follows {
                    return Err(FunctionRule::MissingOffset { pc });
                }
            }
            Family::HelperRoom { calls, slots } => {
                self.check_helper(pc, *helpers, Helpers { calls, slots })?;
            }
            Family::DivSRoom { slots, .. } => {
                self.check_helper(pc, *helpers, Helpers { calls: 2, slots })?;
            }
            Family::Fuel { cost } => {
                if !self.metering.is_on() || cost > MAX_CHARGE {
                    return Err(FunctionRule::FuelCharge { pc });
                }
            }
            Family::Offset { .. } => {
                if pc == 0 || !code[pc - 1].is_long() {
                    return Err(FunctionRule::StrayOffset { pc });
                }
            }
            Family::Objects { table, source } => {
                let user = pc.checked_sub(1).map(|user| code[user]);
                let Some(user) = user.filter(Instruction::has_objects) else {
                    return Err(FunctionRule::StrayObjects { pc });
                };
                self.check_objects(pc, user, table, source)?;
            }
            Family::Const { .. }
            | Family::Move { .. }
            | Family::Move64 { .. }
            | Family::Unary { .. }
            | Family::Unary64 { .. }
            | Family::Binary { .. }
            | Family::Binary64 { .. }
            | Family::Select { .. }
            | Family::Select64 { .. }
            | Family::MemorySize { .. }
            | Family::MemoryGrow { .. }
            | Family::MemoryCopy { .. }
            | Family::MemoryFill { .. }
            | Family::MemoryInit { .. }
            | Family::TableGrow { .. }
            | Family::TableFill { .. }
            | Family::TableCopy { .. }
            | Family::TableInit { .. }
            | Family::Wide { .. }
            | Family::Br { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::Trap { .. } => {}
        }
        Ok(())
    }

    fn check_table(&self, pc: usize, table: u32) -> Result<(), FunctionRule> {
        if table as usize >= self.tables {
            return Err(FunctionRule::TableOutOfRange { pc, table });
        }
        Ok(())
    }

    /// The record at `pc` names what `user`, the instruction before it, works on, and zero for what
    /// that has none of.
    fn check_objects(
        &self,
        pc: usize,
        user: Instruction,
        table: u16,
        source: u32,
    ) -> Result<(), FunctionRule> {
        match user {
            Instruction::MemoryInit { .. } => {
                if table != 0 {
                    return Err(FunctionRule::StrayObjects { pc });
                }
                check_segment(pc, source, self.data_segments)
            }
            Instruction::TableInit { .. } => {
                self.check_table(pc, table.into())?;
                check_segment(pc, source, self.element_segments)
            }
            Instruction::TableCopy { .. } => {
                self.check_table(pc, table.into())?;
                self.check_table(pc, source)
            }
            _ if source == 0 => self.check_table(pc, table.into()),
            _ => Err(FunctionRule::StrayObjects { pc }),
        }
    }

    /// A module tests for a helper only if it is careful, and the function's `helpers`, which say
    /// how far from the ends of the stacks no test is needed, cover the one tested for.
    fn check_helper(&self, pc: usize, helpers: Helpers, one: Helpers) -> Result<(), FunctionRule> {
        let covered = one.calls <= helpers.calls && one.slots <= helpers.slots;
        if self.care != Care::Careful || !covered {
            return Err(FunctionRule::Helper { pc });
        }
        Ok(())
    }

    /// The callee finds its params, and the caller its results, from `base` on inside the
    /// caller's frame.
    fn check_call(
        &self,
        pc: usize,
        signature: u16,
        base: u16,
        in_frame: impl Fn(u16, usize) -> bool,
    ) -> Result<(), FunctionRule> {
        let types = self
            .signatures
            .get(signature as usize)
            .ok_or(FunctionRule::CallSignatureOutOfRange { pc, signature })?;
        if !in_frame(base, types.window_words()) {
            return Err(FunctionRule::CallOutOfRange { pc });
        }
        Ok(())
    }

    /// The callee of a tail call finds its params from `base` on, and gives the function's caller
    /// as many `results` as the function would.
    fn check_tail_call(
        &self,
        pc: usize,
        signature: u16,
        base: u16,
        results: u16,
        in_frame: impl Fn(u16, usize) -> bool,
    ) -> Result<(), FunctionRule> {
        let types = self
            .signatures
            .get(signature as usize)
            .ok_or(FunctionRule::CallSignatureOutOfRange { pc, signature })?;
        if !in_frame(base, types.param_words()) {
            return Err(FunctionRule::CallOutOfRange { pc });
        }
        let count = types.result_words() as u16;
        if count != results {
            return Err(FunctionRule::ReturnCount { pc, count });
        }
        Ok(())
    }
}

fn check_segment(pc: usize, segment: u32, segments: usize) -> Result<(), FunctionRule> {
    if segment as usize >= segments {
        return Err(FunctionRule::SegmentOutOfRange { pc, segment });
    }
    Ok(())
}
