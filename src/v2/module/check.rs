//! The rules for the code of a function, which the executor's unchecked access to registers, code
//! and what the module lists rests on, and the code that has passed them.

use super::{
    table::{Entry, Rule},
    Function, Import, Signature, MAX_CHARGE, MAX_STACK_SLOTS,
};
use crate::{
    v2::{
        instruction::{Record, REGISTER_BYTES},
        CheckError, FunctionRule, Instruction, Metering,
    },
    TrapCode,
};
use alloc::vec::Vec;
use num_traits::FromPrimitive;

/// The code of a module's functions, one behind the other, two words an instruction.
///
/// It has passed the check, so each record is an instruction, and nothing can change it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Code {
    words: Vec<u32>,
}

impl Code {
    /// The code in `words`, of `functions` that follow each other in it, if it passes the check in
    /// `context`.
    pub(super) fn checked(
        words: Vec<u32>,
        functions: &[Function],
        context: &Context,
    ) -> Result<Self, CheckError> {
        let mut rest = words.as_chunks().0;
        for (function, head) in (0u32..).zip(functions) {
            let code;
            (code, rest) = rest
                .split_at_checked(head.len as usize)
                .expect("the decoder takes as many words as the functions have");
            context
                .check(head, code)
                .map_err(|rule| CheckError::Function { function, rule })?;
        }
        assert!(rest.is_empty(), "the check has seen every record");
        Ok(Self { words })
    }

    /// That of a module without functions.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(super) fn none() -> Self {
        Self { words: Vec::new() }
    }

    pub(super) fn words(&self) -> &[u32] {
        &self.words
    }

    pub(super) fn instructions(&self) -> &[Instruction] {
        let records: &[Record] = self.words.as_chunks().0;
        // SAFETY: `Instruction` has the size and the alignment of a record, and the assertions of
        // its layout say which fields it reads from where. The check has found in every record the
        // opcode of a variant and, for a trap, a code that exists; every other field is an integer.
        // The words are private to this type, which only gives them out to read.
        unsafe { core::slice::from_raw_parts(records.as_ptr().cast(), records.len()) }
    }
}

/// What the code of a function may name in its module.
pub(super) struct Context<'a> {
    pub(super) metering: Metering,
    pub(super) signatures: &'a [Signature],
    pub(super) imports: &'a [Import],
    /// All of the module.
    pub(super) functions: &'a [Function],
    pub(super) globals: usize,
    pub(super) tables: usize,
    pub(super) element_segments: usize,
    pub(super) data_segments: usize,
}

/// One instruction under the check, and the function that it stands in: for an error and for the
/// rarer rules. The common ones do without, since whatever asks for it has it written to memory.
struct At<'a> {
    pc: usize,
    entry: &'static Entry,
    fields: [u32; 3],
    /// The last two fields as one number.
    number: u32,
    code: &'a [Record],
    function: &'a Function,
    /// The bytes of the function's frame.
    frame: u32,
}

/// The three fields of a record.
#[inline(always)]
fn fields([first, second]: Record) -> [u32; 3] {
    [first >> 16, second & 0xffff, second >> 16]
}

/// The values of the first `places` fields lie in a frame of so many bytes.
#[inline(always)]
fn in_frame(entry: &Entry, fields: [u32; 3], places: usize, frame: u32) -> bool {
    // neither sum can wrap: a field has 16 bits
    let far =
        |field: usize| field < places && fields[field] + u32::from(entry.reach[field]) > frame;
    !(far(0) || far(1) || far(2))
}

/// As many registers as `words`, from this place on, lie in a frame of so many bytes.
fn holds(frame: u32, place: u32, words: usize) -> bool {
    let frame = (frame / u32::from(REGISTER_BYTES)) as usize;
    let start = (place / u32::from(REGISTER_BYTES)) as usize;
    words <= frame && start <= frame - words
}

/// An instruction of the function's `code` stands at `target`; `pc` is where the jump there does.
#[inline(always)]
fn check_target(code: &[Record], target: u32, pc: impl Fn() -> usize) -> Result<(), FunctionRule> {
    match code.get(target as usize) {
        None => Err(FunctionRule::TargetOutOfRange { pc: pc(), target }),
        Some(&[first, _]) if Entry::of(first).rule.is_record() => {
            Err(FunctionRule::TargetIsRecord { pc: pc(), target })
        }
        Some(_) => Ok(()),
    }
}

impl At<'_> {
    #[cold]
    fn outside(&self) -> FunctionRule {
        FunctionRule::RegisterOutOfRange {
            pc: self.pc,
            // the caller has found one
            reg: self
                .entry
                .outside(self.fields, self.frame)
                .unwrap_or_default(),
        }
    }

    /// The values of the first `places` fields lie in the frame.
    fn registers(&self, places: usize) -> Result<(), FunctionRule> {
        if !in_frame(self.entry, self.fields, places, self.frame) {
            return Err(self.outside());
        }
        Ok(())
    }

    /// The registers from the place in `field` on, as many as `words`, lie in the frame.
    fn holds(&self, field: usize, words: usize) -> bool {
        holds(self.frame, self.fields[field], words)
    }

    /// The register whose place is in `field` lies in the frame.
    fn index(&self, field: usize) -> Result<(), FunctionRule> {
        if self.fields[field] + u32::from(self.entry.reach[field]) > self.frame {
            return Err(self.outside());
        }
        Ok(())
    }

    /// The table and the source that the `Objects` record behind the instruction names.
    fn objects(&self) -> Result<(u32, u32), FunctionRule> {
        match self.code.get(self.pc + 1) {
            Some(&[first, source]) if Entry::of(first).rule == Rule::Objects => {
                Ok((first >> 16, source))
            }
            Some(_) | None => Err(FunctionRule::MissingObjects { pc: self.pc }),
        }
    }

    /// The table of an `Objects` record that has no source.
    fn table_alone(&self) -> Result<u32, FunctionRule> {
        match self.objects()? {
            (table, 0) => Ok(table),
            (_, _) => Err(FunctionRule::StrayObjects { pc: self.pc + 1 }),
        }
    }
}

impl Context<'_> {
    fn check(&self, function: &Function, code: &[Record]) -> Result<(), FunctionRule> {
        let &Function {
            params,
            locals,
            registers,
            ..
        } = function;
        if usize::from(registers) > MAX_STACK_SLOTS {
            return Err(FunctionRule::FrameTooLarge { registers });
        }
        if u32::from(params) + u32::from(locals) > u32::from(registers) {
            return Err(FunctionRule::FrameTooSmall {
                params,
                locals,
                registers,
            });
        }
        let frame = u32::from(registers) * u32::from(REGISTER_BYTES);
        let mut last = None;
        let mut rest = code;
        while let [record, behind @ ..] = rest {
            let [first, second] = *record;
            let entry = Entry::of(first);
            let fields = fields(*record);
            // nearly no instruction needs its place
            let pc = || code.len() - rest.len();
            let at = || At {
                pc: pc(),
                entry,
                fields,
                number: second,
                code,
                function,
                frame,
            };
            if first & entry.zeros[0] | second & entry.zeros[1] != 0 {
                return Err(unused_or_unaligned(&at()));
            }
            let check_registers = |places| {
                if !in_frame(entry, fields, places, frame) {
                    return Err(at().outside());
                }
                Ok(())
            };
            // whether the next record belongs to the instruction and is none of its own
            let mut own = false;
            match entry.rule {
                Rule::One => check_registers(1)?,
                Rule::Two => check_registers(2)?,
                Rule::Three => check_registers(3)?,
                Rule::Jump => check_target(code, second, pc)?,
                Rule::JumpIf => {
                    check_registers(1)?;
                    check_target(code, second, pc)?;
                }
                Rule::Compare => {
                    check_registers(2)?;
                    check_target(code, fields[2], pc)?;
                }
                Rule::CompareImm => {
                    check_registers(1)?;
                    check_target(code, fields[2], pc)?;
                }
                Rule::Long => {
                    check_registers(2)?;
                    let offset = behind.first().map(|&[first, _]| first);
                    if offset.is_none_or(|first| Entry::of(first).rule != Rule::Offset) {
                        return Err(FunctionRule::MissingOffset { pc: pc() });
                    }
                    own = true;
                }
                Rule::Global => {
                    check_registers(1)?;
                    if second as usize >= self.globals {
                        return Err(FunctionRule::GlobalOutOfRange {
                            pc: pc(),
                            cell: second,
                        });
                    }
                }
                Rule::Fuel => {
                    if !self.metering.is_on() || second > MAX_CHARGE {
                        return Err(FunctionRule::FuelCharge { pc: pc() });
                    }
                }
                Rule::Return => {
                    let count = fields[1] as u16;
                    if !holds(frame, fields[0], usize::from(count)) {
                        return Err(FunctionRule::ReturnOutOfRange { pc: pc() });
                    }
                    if count != function.results {
                        return Err(FunctionRule::ReturnCount { pc: pc(), count });
                    }
                }
                Rule::Unknown
                | Rule::Offset
                | Rule::Objects
                | Rule::BranchTable
                | Rule::Trap
                | Rule::Call
                | Rule::CallHost
                | Rule::CallIndirect
                | Rule::CallTable
                | Rule::ReturnCall
                | Rule::ReturnCallHost
                | Rule::ReturnCallIndirect
                | Rule::ReturnCallTable
                | Rule::TableEntry
                | Rule::TableSize
                | Rule::OnTable
                | Rule::TableCopy
                | Rule::TableInit
                | Rule::MemoryInit
                | Rule::ElemDrop
                | Rule::DataDrop => own = self.check_named(&at())?,
            }
            last = Some(entry.rule);
            rest = behind;
            if own {
                let (record, behind) = rest.split_first().expect("the rule has looked at it");
                check_own(*record, code.len() - rest.len())?;
                rest = behind;
            }
        }
        match last {
            None => Err(FunctionRule::NoCode),
            Some(rule) if rule.ends() => Ok(()),
            Some(_) => Err(FunctionRule::NoTerminator),
        }
    }

    /// Checks an instruction that names something of the module, or one of the rarer others, and
    /// returns whether the record behind it is its own.
    fn check_named(&self, at: &At) -> Result<bool, FunctionRule> {
        let (pc, number) = (at.pc, at.number);
        let [a, b, c] = at.fields;
        match at.entry.rule {
            Rule::Unknown => {
                // the lower half of the first word
                let opcode = at.code[pc][0] as u16;
                return Err(FunctionRule::UnknownOpcode { pc, opcode });
            }
            // each stands behind the instruction that it belongs to, which has passed over it
            Rule::Offset => return Err(FunctionRule::StrayOffset { pc }),
            Rule::Objects => return Err(FunctionRule::StrayObjects { pc }),
            Rule::BranchTable => {
                at.registers(1)?;
                if number == 0 {
                    return Err(FunctionRule::EmptyBranchTable { pc });
                }
                let behind = &at.code[pc + 1..];
                // they have their turn as jumps
                let jumps = behind.get(..number as usize).is_some_and(|entries| {
                    let mut rules = entries.iter().map(|&[first, _]| Entry::of(first).rule);
                    rules.all(|rule| rule == Rule::Jump)
                });
                if !jumps {
                    return Err(FunctionRule::BranchTableRecords { pc });
                }
            }
            Rule::Trap => {
                if TrapCode::from_u32(a).is_none() {
                    let code = a as u16;
                    return Err(FunctionRule::UnknownTrapCode { pc, code });
                }
            }
            Rule::Call => self.check_call(at, self.function(pc, number)?, 0)?,
            Rule::CallHost => self.check_call(at, self.import(pc, number)?, 0)?,
            Rule::CallIndirect => {
                at.index(2)?;
                self.check_table(pc, 0)?;
                self.check_call(at, a, 1)?;
            }
            Rule::CallTable => {
                at.index(2)?;
                self.check_table(pc + 1, at.table_alone()?)?;
                self.check_call(at, a, 1)?;
                return Ok(true);
            }
            Rule::ReturnCall => self.check_tail_call(at, self.function(pc, number)?, 0)?,
            Rule::ReturnCallHost => {
                let signature = self.import(pc, number)?;
                self.check_tail_call(at, signature, 0)?;
                self.check_window_at_start(at, signature)?;
            }
            Rule::ReturnCallIndirect => {
                at.index(2)?;
                self.check_table(pc, 0)?;
                self.check_tail_call(at, a, 1)?;
                self.check_window_at_start(at, a)?;
            }
            Rule::ReturnCallTable => {
                at.index(2)?;
                self.check_table(pc + 1, at.table_alone()?)?;
                self.check_tail_call(at, a, 1)?;
                self.check_window_at_start(at, a)?;
                return Ok(true);
            }
            Rule::TableEntry => {
                at.registers(2)?;
                self.check_table(pc, c)?;
            }
            Rule::TableSize => {
                at.registers(1)?;
                self.check_table(pc, b)?;
            }
            Rule::OnTable => {
                at.registers(3)?;
                self.check_table(pc + 1, at.table_alone()?)?;
                return Ok(true);
            }
            Rule::TableCopy => {
                at.registers(3)?;
                let (table, source) = at.objects()?;
                self.check_table(pc + 1, table)?;
                self.check_table(pc + 1, source)?;
                return Ok(true);
            }
            Rule::TableInit => {
                at.registers(3)?;
                let (table, segment) = at.objects()?;
                self.check_table(pc + 1, table)?;
                check_segment(pc + 1, segment, self.element_segments)?;
                return Ok(true);
            }
            Rule::MemoryInit => {
                at.registers(3)?;
                let (table, segment) = at.objects()?;
                if table != 0 {
                    return Err(FunctionRule::StrayObjects { pc: pc + 1 });
                }
                check_segment(pc + 1, segment, self.data_segments)?;
                return Ok(true);
            }
            Rule::ElemDrop => check_segment(pc, number, self.element_segments)?,
            Rule::DataDrop => check_segment(pc, number, self.data_segments)?,
            Rule::One
            | Rule::Two
            | Rule::Three
            | Rule::Long
            | Rule::Jump
            | Rule::JumpIf
            | Rule::Compare
            | Rule::CompareImm
            | Rule::Fuel
            | Rule::Global
            | Rule::Return => unreachable!("`check` has the rules of these"),
        }
        Ok(false)
    }

    /// The signature of the module's own function `func`.
    fn function(&self, pc: usize, func: u32) -> Result<u32, FunctionRule> {
        match self.functions.get(func as usize) {
            Some(function) => Ok(function.signature.into()),
            None => Err(FunctionRule::CalleeOutOfRange { pc, func }),
        }
    }

    /// The signature of the import `import`.
    fn import(&self, pc: usize, import: u32) -> Result<u32, FunctionRule> {
        match self.imports.get(import as usize) {
            Some(import) => Ok(import.signature.into()),
            None => Err(FunctionRule::ImportOutOfRange { pc, import }),
        }
    }

    fn signature(&self, pc: usize, signature: u32) -> Result<&Signature, FunctionRule> {
        // it stands in a field of 16 bits, there or in the head of a function or an import
        self.signatures
            .get(signature as usize)
            .ok_or(FunctionRule::CallSignatureOutOfRange {
                pc,
                signature: signature as u16,
            })
    }

    fn check_table(&self, pc: usize, table: u32) -> Result<(), FunctionRule> {
        if table as usize >= self.tables {
            return Err(FunctionRule::TableOutOfRange { pc, table });
        }
        Ok(())
    }

    /// The callee finds its params, and the caller its results, from the place in `window` on
    /// inside the caller's frame.
    fn check_call(&self, at: &At, signature: u32, window: usize) -> Result<(), FunctionRule> {
        let types = self.signature(at.pc, signature)?;
        if !at.holds(window, types.window_words()) {
            return Err(FunctionRule::CallOutOfRange { pc: at.pc });
        }
        Ok(())
    }

    /// The callee of a tail call finds its params from the place in `window` on, and gives the
    /// function's caller as many results as the function would.
    fn check_tail_call(&self, at: &At, signature: u32, window: usize) -> Result<(), FunctionRule> {
        let pc = at.pc;
        let types = self.signature(pc, signature)?;
        if !at.holds(window, types.param_words()) {
            return Err(FunctionRule::CallOutOfRange { pc });
        }
        // the module check bounds the words of a signature
        let count = types.result_words() as u16;
        if count != at.function.results {
            return Err(FunctionRule::ReturnCount { pc, count });
        }
        Ok(())
    }

    /// The host as the callee of a tail call has its params and results at the start of the frame.
    /// A callee out of a table can be of the host.
    fn check_window_at_start(&self, at: &At, signature: u32) -> Result<(), FunctionRule> {
        let types = self.signature(at.pc, signature)?;
        if types.window_words() > usize::from(at.function.registers) {
            return Err(FunctionRule::CallOutOfRange { pc: at.pc });
        }
        Ok(())
    }
}

/// Which of its zeros the instruction does not have.
#[cold]
fn unused_or_unaligned(at: &At) -> FunctionRule {
    let pc = at.pc;
    match at.entry.unaligned(at.fields) {
        Some(distance) => FunctionRule::UnalignedRegister { pc, distance },
        None => FunctionRule::UnusedField { pc },
    }
}

/// The unused fields of a record at `pc` that belongs to the instruction before it are zero.
fn check_own([first, second]: Record, pc: usize) -> Result<(), FunctionRule> {
    let [first_zeros, second_zeros] = Entry::of(first).zeros;
    if first & first_zeros | second & second_zeros != 0 {
        return Err(FunctionRule::UnusedField { pc });
    }
    Ok(())
}

fn check_segment(pc: usize, segment: u32, segments: usize) -> Result<(), FunctionRule> {
    if segment as usize >= segments {
        return Err(FunctionRule::SegmentOutOfRange { pc, segment });
    }
    Ok(())
}
