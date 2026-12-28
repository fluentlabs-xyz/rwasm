//! The table of the check, and every field of every instruction.

use super::*;
use crate::v2::{
    instruction::for_each_instruction,
    module::table::{Entry, Field, Rule, ENTRIES},
    testgen::stage,
};

/// What a sample has in a field of this type: the next register four further on, or a small number.
macro_rules! sample {
    (R window $reg:ident) => {
        sample!(R place $reg)
    };
    (R $kind:ident $reg:ident) => {{
        $reg += 4;
        $reg
    }};
    (TrapCode $kind:ident $reg:ident) => {
        TrapCode::IntegerOverflow
    };
    // both halves are more than zero
    (u32 $kind:ident $reg:ident) => {
        0x1_0001
    };
    (Target $kind:ident $reg:ident) => {
        0x1_0001
    };
    ($small:ident $kind:ident $reg:ident) => {
        1
    };
}

macro_rules! samples {
    ($( $code:literal $var:ident { $($field:ident: $ty:ident $kind:ident),* } $rule:ident; )*) => {
        vec![$({
            #[allow(unused_mut, unused_variables, unused_assignments)]
            let mut reg = 0;
            ($code as u16, $var { $($field: sample!($ty $kind reg)),* })
        }),*]
    };
}

/// Every instruction with its opcode, no register twice and no field zero.
fn samples() -> Vec<(u16, Instruction)> {
    for_each_instruction!(samples)
}

/// The function starts with `code`, in a module where that names the first of everything.
pub(super) fn with(code: Vec<Instruction>) -> Parts {
    let mut parts = stage(code);
    parts.functions[0].registers = 24;
    parts
}

/// Every instruction with what belongs behind it, as a module of [`with`] can have it and jumping
/// to its own start.
pub(super) fn every_instruction() -> Vec<Vec<Instruction>> {
    let samples = samples().into_iter();
    let harmless = samples.filter_map(|(_, sample)| {
        Some(match sample {
            Offset { .. } | Objects { .. } => return None,
            Call { base, .. } => vec![Call { func: 0, base }],
            CallHost { base, .. } => vec![CallHost { import: 0, base }],
            CallIndirect { base, index, .. } => vec![CallIndirect {
                sig: 0,
                base,
                index,
            }],
            CallTable { base, index, .. } => {
                let call = CallTable {
                    sig: 0,
                    base,
                    index,
                };
                vec![
                    call,
                    Objects {
                        table: 0,
                        source: 0,
                    },
                ]
            }
            ReturnCall { base, .. } => vec![ReturnCall { func: 0, base }],
            ReturnCallIndirect { base, index, .. } => vec![ReturnCallIndirect {
                sig: 0,
                base,
                index,
            }],
            ReturnCallTable { base, index, .. } => {
                let call = ReturnCallTable {
                    sig: 0,
                    base,
                    index,
                };
                vec![
                    call,
                    Objects {
                        table: 0,
                        source: 0,
                    },
                ]
            }
            // the module has no import that gives as little as the function
            ReturnCallHost { .. } => return None,
            Return { base, .. } => vec![Return { base, count: 0 }],
            Br { .. } => vec![Br { target: 0 }],
            BrEqz { cond, .. } => vec![BrEqz { cond, target: 0 }],
            BrNez { cond, .. } => vec![BrNez { cond, target: 0 }],
            BrTable { index, .. } => vec![BrTable { index, len: 1 }, Br { target: 0 }],
            GlobalGet { dst, .. } => vec![GlobalGet { dst, cell: 0 }],
            GlobalSet { src, .. } => vec![GlobalSet { src, cell: 0 }],
            ElemDrop { .. } => vec![ElemDrop { segment: 0 }],
            DataDrop { .. } => vec![DataDrop { segment: 0 }],
            Fuel { .. } => vec![Fuel { cost: 1 }],
            // a compare-branch jumps to 1, which is a record behind none of these
            other if other.is_long() => vec![other, Offset { value: 1 }],
            other if other.has_objects() => {
                let source = 0;
                vec![other, Objects { table: 0, source }]
            }
            other => vec![other],
        })
    });
    let mut all: Vec<_> = harmless
        .map(|mut code| {
            code.push(RETURN_NOTHING);
            code
        })
        .collect();
    // one that tests can jump to
    all.insert(0, vec![Br { target: 1 }, RETURN_NOTHING]);
    all
}

/// The registers that a list of values covers, each named once.
fn covered(values: impl Iterator<Item = (Reg, usize)>) -> Vec<Reg> {
    let mut all: Vec<_> = values
        .flat_map(|(reg, words)| reg..reg + words as Reg)
        .collect();
    all.sort_unstable();
    all
}

/// The table says of each field what the instruction's own list of operands says, and of each
/// window that it starts there.
#[test]
fn the_table_of_the_check_equals_the_operands() {
    let samples = samples();
    assert_eq!(samples.len(), 215);
    let mut known = [false; 1 << 16];
    for (opcode, instruction) in samples {
        known[usize::from(opcode)] = true;
        let entry = Entry::of(opcode.into());
        let [first, second] = instruction.placed().unwrap().record();
        assert_eq!(first as u16, opcode);
        let fields = [first >> 16, second, second >> 16].map(|field| field as u16);
        assert_ne!(entry.rule, Rule::Unknown);
        let places = entry.fields.iter().zip(fields).zip(entry.reach);
        let values = places.clone().filter_map(|((field, place), reach)| {
            let Field::Place(size) = *field else {
                assert_eq!(reach, 0, "{instruction:?}");
                return None;
            };
            assert_eq!(reach, size as u8, "{instruction:?}");
            Some((place / 4, size as usize / 4))
        });
        let operands = instruction.operands();
        let operands = operands.map(|(reg, ty, _)| (reg, ty.words()));
        assert_eq!(covered(values), covered(operands), "{instruction:?}");

        let windows = places.filter(|((field, _), _)| **field == Field::Window);
        let windows: Vec<_> = windows.map(|((_, place), _)| place / 4).collect();
        let base = match instruction.family() {
            Family::Call { base, .. }
            | Family::CallHost { base, .. }
            | Family::CallIndirect { base, .. }
            | Family::CallTable { base, .. }
            | Family::ReturnCall { base, .. }
            | Family::ReturnCallHost { base, .. }
            | Family::ReturnCallIndirect { base, .. }
            | Family::ReturnCallTable { base, .. }
            | Family::Return { base, .. } => vec![base],
            _ => vec![],
        };
        assert_eq!(windows, base, "{instruction:?}");
        for (field, value) in entry.fields.iter().zip(fields) {
            assert_eq!(*field == Field::Unused, value == 0, "{instruction:?}");
        }
        let [a, b, c] = entry.fields.map(|field| match field {
            Field::Unused => 0xffff,
            Field::Number => 0,
            Field::Place(_) | Field::Window => 3,
        });
        assert_eq!(entry.zeros, [a << 16, b | c << 16], "{instruction:?}");
    }
    for (opcode, known) in known.into_iter().enumerate() {
        let rule = Entry::of(opcode as u32).rule;
        assert_eq!(rule != Rule::Unknown, known, "{opcode:#x}");
    }
    assert_eq!(ENTRIES.len(), 0x14e);
}

/// Every place lies on a register and every field without a use is zero, in each instruction and
/// also in the windows of calls and returns. A form with numbers of registers has no such places, so
/// a comparison with one says nothing of them.
#[test]
fn the_check_takes_no_place_between_two_registers_and_no_unused_field() {
    let host = ReturnCallHost { import: 0, base: 4 };
    for code in every_instruction().into_iter().chain([vec![host]]) {
        let mut parts = with(code);
        if parts.functions[0].code[0] == host {
            // a function that gives what the host does
            parts.signatures[0] = parts.signatures[1].clone();
            parts.functions[0].registers = 24;
        }
        let words = parts.words().unwrap();
        let bytes = parts.encode_words(&words);
        let named = &parts.functions[0].code;
        assert!(Module::decode(&bytes).is_ok(), "{named:?}");
        let entry = Entry::of(words[0]);
        for (field, what) in entry.fields.iter().enumerate() {
            let (word, shift) = [(0, 16), (1, 0), (1, 16)][field];
            let changed = |bits: u32| {
                let mut words = words.clone();
                words[word] ^= bits << shift;
                let place = (words[word] >> shift) as u16;
                match Module::decode(&parts.encode_words(&words)) {
                    Err(Error::Check(CheckError::Function { function: 0, rule })) => (place, rule),
                    other => panic!("{named:?}: {other:?}"),
                }
            };
            match what {
                Field::Number => {}
                Field::Unused => {
                    for bit in 0..16 {
                        let (_, rule) = changed(1 << bit);
                        assert_eq!(rule, FunctionRule::UnusedField { pc: 0 }, "{named:?}");
                    }
                }
                Field::Place(_) | Field::Window => {
                    for between in 1..4 {
                        let (distance, rule) = changed(between);
                        let expected = FunctionRule::UnalignedRegister { pc: 0, distance };
                        assert_eq!(rule, expected, "{named:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_check_knows_the_opcodes_and_the_trap_codes_that_there_are() {
    let known: Vec<u16> = samples().into_iter().map(|(opcode, _)| opcode).collect();
    let parts = with(vec![Trap {
        code: TrapCode::UnreachableCodeReached,
    }]);
    let first = |word: u32| {
        let bytes = parts.encode_words(&[word, 0, 0x80, 0]);
        match Module::decode(&bytes) {
            Ok(_) => None,
            Err(Error::Check(CheckError::Function { function: 0, rule })) => Some(rule),
            Err(other) => panic!("{other:?}"),
        }
    };
    for opcode in 0..=u16::MAX {
        let unknown = Some(FunctionRule::UnknownOpcode { pc: 0, opcode });
        assert_eq!(first(opcode.into()) == unknown, !known.contains(&opcode));
    }
    for code in 0..=u16::MAX {
        let rule = first(0x85 | u32::from(code) << 16);
        let is_known = code <= 0x0c || code == 0xff;
        let expected = (!is_known).then_some(FunctionRule::UnknownTrapCode { pc: 0, code });
        assert_eq!(rule, expected);
    }
}
