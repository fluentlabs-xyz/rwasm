mod codec;
#[cfg(test)]
mod tests;

use crate::v2::{CheckError, Error, Family, FunctionRule, Instruction};
use alloc::vec::Vec;
pub use codec::RWASM_VERSION_V2;

/// The most instructions a function holds: a `u16` target reaches every one of them.
pub const MAX_INSTRUCTIONS: usize = 1 << 16;

/// The most registers a function's frame holds: every register is named by a `u16` operand.
pub const MAX_REGISTERS: usize = u16::MAX as usize;

/// One function of a v2 module: its signature, frame size and code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    params: u16,
    results: u16,
    locals: u16,
    registers: u16,
    code: Vec<Instruction>,
}

impl Function {
    pub(crate) fn new(
        params: u16,
        results: u16,
        locals: u16,
        registers: u16,
        code: Vec<Instruction>,
    ) -> Self {
        Self {
            params,
            results,
            locals,
            registers,
            code,
        }
    }

    /// The number of i32 parameters, held in `r0 .. r(params - 1)` at entry.
    pub fn params(&self) -> u16 {
        self.params
    }

    /// The number of i32 results every `Return` of the function yields.
    pub fn results(&self) -> u16 {
        self.results
    }

    /// The number of declared locals, the registers after the parameters, zero at entry.
    pub fn locals(&self) -> u16 {
        self.locals
    }

    /// The size of the function's frame in registers.
    pub fn registers(&self) -> u16 {
        self.registers
    }

    pub fn code(&self) -> &[Instruction] {
        &self.code
    }

    fn check(&self) -> Result<(), FunctionRule> {
        if self.params as usize + self.locals as usize > self.registers as usize {
            return Err(FunctionRule::FrameTooSmall {
                params: self.params,
                locals: self.locals,
                registers: self.registers,
            });
        }
        let len = self.code.len();
        if len == 0 || len > MAX_INSTRUCTIONS {
            return Err(FunctionRule::CodeLength { len });
        }
        let mut pc = 0;
        while pc < len {
            let instruction = self.code[pc];
            let (registers, count) = instruction.registers();
            if let Some(&reg) = registers[..count].iter().find(|&&r| r >= self.registers) {
                return Err(FunctionRule::RegisterOutOfRange { pc, reg });
            }
            if let Some(target) = instruction.target() {
                if target as usize >= len {
                    return Err(FunctionRule::TargetOutOfRange { pc, target });
                }
            }
            match instruction.family() {
                Family::Return { base, count } => {
                    if base as usize + count as usize > self.registers as usize {
                        return Err(FunctionRule::ReturnOutOfRange { pc });
                    }
                    if count != self.results {
                        return Err(FunctionRule::ReturnCount { pc, count });
                    }
                }
                Family::BrTable { len: 0, .. } => {
                    return Err(FunctionRule::EmptyBranchTable { pc });
                }
                Family::BrTable { len: records, .. } => {
                    let records = pc + 1..pc + 1 + records as usize;
                    let all_br = self.code.get(records.clone()).is_some_and(|records| {
                        records
                            .iter()
                            .all(|record| matches!(record, Instruction::Br { .. }))
                    });
                    if !all_br {
                        return Err(FunctionRule::BranchTableRecords { pc });
                    }
                }
                Family::Const { .. }
                | Family::Move { .. }
                | Family::Unary { .. }
                | Family::Binary { .. }
                | Family::Select { .. }
                | Family::Br { .. }
                | Family::BrEqz { .. }
                | Family::BrNez { .. }
                | Family::BrCmp { .. }
                | Family::Trap { .. } => {}
            }
            pc += 1;
        }
        match self.code[len - 1].family() {
            Family::Br { .. } | Family::Return { .. } | Family::Trap { .. } => Ok(()),
            Family::Const { .. }
            | Family::Move { .. }
            | Family::Unary { .. }
            | Family::Binary { .. }
            | Family::Select { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::BrTable { .. } => Err(FunctionRule::NoTerminator),
        }
    }
}

/// A v2 module that has passed the module check.
///
/// The check is what makes the executor's unchecked register access and fetch sound, so a
/// `Module` can only come out of [`Module::compile`] or [`Module::decode`], both of which run
/// it, and nothing outside this crate can change one. The check: at least one function and the
/// entry among them; per function `params + locals <= registers` and 1 to 65,536 instructions;
/// every register operand below `registers`; every `Return` with `base + count <= registers` and
/// `count` equal to the function's results; every target inside the code; every `BrTable` with
/// `len >= 1` followed by `len` `Br` records; a `Br`, `Return` or `Trap` last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    entry: u32,
    functions: Vec<Function>,
}

impl Module {
    /// Builds a module from its parts if they pass the module check.
    pub(crate) fn from_parts(entry: u32, functions: Vec<Function>) -> Result<Self, CheckError> {
        if functions.is_empty() {
            return Err(CheckError::NoFunctions);
        }
        if entry as usize >= functions.len() {
            return Err(CheckError::EntryOutOfRange {
                entry,
                functions: functions.len(),
            });
        }
        for (function, body) in (0u32..).zip(&functions) {
            body.check()
                .map_err(|rule| CheckError::Function { function, rule })?;
        }
        Ok(Self { entry, functions })
    }

    /// Compiles the subset Wasm module `wasm` with its function exported as `entry`.
    ///
    /// # Errors
    ///
    /// [`Error::Wasm`] for an invalid binary; [`Error::Unsupported`] or
    /// [`Error::UnsupportedOperator`] for anything outside the subset; [`Error::MissingEntry`]
    /// if no function is exported as `entry`; [`Error::FunctionTooLarge`] or
    /// [`Error::TooManyRegisters`] for a function past the instruction or register bound.
    pub fn compile(wasm: &[u8], entry: &str) -> Result<Self, Error> {
        crate::v2::compiler::compile(wasm, entry)
    }

    /// The index of the function [`crate::v2::Executor`] runs.
    pub fn entry(&self) -> u32 {
        self.entry
    }

    pub fn entry_function(&self) -> &Function {
        &self.functions[self.entry as usize]
    }

    pub fn functions(&self) -> &[Function] {
        &self.functions
    }
}
