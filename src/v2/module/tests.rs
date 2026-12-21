use super::*;
use crate::{
    v2::{
        instruction::for_each_instruction_family,
        testgen::corpus,
        CheckError, DecodeError,
        Instruction::{self, *},
    },
    RwasmModule, TrapCode,
};
use alloc::vec;

fn compile(wat: &str) -> Module {
    Module::compile(&wat::parse_str(wat).unwrap(), "main").unwrap()
}

fn small() -> Module {
    compile(
        r#"(module (func (export "main") (param i32) (result i32)
            local.get 0 i32.const 1 i32.add))"#,
    )
}

#[test]
fn every_corpus_module_round_trips() {
    for case in corpus::cases() {
        let module = compile(&case.wat);
        assert_eq!(
            Module::decode(&module.encode()).unwrap(),
            module,
            "{}",
            case.name
        );
    }
}

#[test]
fn a_small_module_encodes_to_the_documented_bytes() {
    let expected: &[u8] = &[
        0xef, 0x52, 0x02, // magic, version 2
        0, 0, 0, 0, // entry
        1, 0, 0, 0, // one function
        1, 0, 1, 0, 0, 0, 3, 0, // params, results, locals, registers
        2, 0, 0, 0, // two instructions
        0x40, 0, 1, 0, 0, 0, 1, 0, // I32AddImm r1, r0, 1
        0x84, 0, 1, 0, 1, 0, 0, 0, // Return r1, 1
    ];
    assert_eq!(small().encode(), expected);
}

fn decode_error(bytes: &[u8]) -> DecodeError {
    match Module::decode(bytes) {
        Err(Error::Decode(err)) => err,
        other => panic!("expected a decode error, got {other:?}"),
    }
}

/// The bytes of [`small`] with the `field`-th `u16` of its `record`-th record replaced.
fn patched(record: usize, field: usize, value: u16) -> Vec<u8> {
    let mut bytes = small().encode();
    let at = 23 + 8 * record + 2 * field;
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    bytes
}

#[test]
fn decoding_rejects_malformed_bytes() {
    let bytes = small().encode();
    let mut magic = bytes.clone();
    magic[1] = 0x53;
    assert_eq!(decode_error(&magic), DecodeError::MagicMismatch);
    for version in [0x01, 0x03] {
        let mut other = bytes.clone();
        other[2] = version;
        assert_eq!(
            decode_error(&other),
            DecodeError::UnsupportedVersion(version)
        );
    }
    assert_eq!(
        decode_error(&bytes[..bytes.len() - 1]),
        DecodeError::UnexpectedEnd
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(decode_error(&trailing), DecodeError::TrailingBytes);
    assert_eq!(
        decode_error(&patched(0, 0, 0x0fff)),
        DecodeError::UnknownOpcode(0x0fff)
    );
    // `Return` uses two fields
    assert_eq!(
        decode_error(&patched(1, 3, 1)),
        DecodeError::NonzeroUnusedField { opcode: 0x84 }
    );
    let mut trap = patched(1, 0, 0x85);
    trap[23 + 8 + 2..23 + 16].fill(0);
    trap[23 + 8 + 2] = 0x42;
    assert_eq!(decode_error(&trap), DecodeError::UnknownTrapCode(0x42));
}

#[test]
fn decoding_runs_the_module_check() {
    // `I32AddImm`'s destination r9 in a three-register frame
    let result = Module::decode(&patched(0, 1, 9));
    assert!(
        matches!(
            result,
            Err(Error::Check(CheckError::Function {
                function: 0,
                rule: FunctionRule::RegisterOutOfRange { pc: 0, reg: 9 },
            }))
        ),
        "{result:?}"
    );
}

#[test]
fn v1_refuses_a_v2_binary() {
    let result = RwasmModule::new_checked(&small().encode());
    assert!(
        matches!(
            result,
            Err(bincode::error::DecodeError::Other(
                "rwasm: not supported version"
            ))
        ),
        "{result:?}"
    );
}

fn function(params: u16, results: u16, registers: u16, code: Vec<Instruction>) -> Function {
    Function::new(params, results, 0, registers, code)
}

fn check(functions: Vec<Function>) -> Result<(), CheckError> {
    Module::from_parts(0, functions).map(|_| ())
}

fn rule(function: Function) -> FunctionRule {
    match check(vec![function]) {
        Err(CheckError::Function { function: 0, rule }) => rule,
        other => panic!("expected the function to fail the check, got {other:?}"),
    }
}

const RETURN_NOTHING: Instruction = Return { base: 0, count: 0 };

#[test]
fn the_check_rejects_a_module_without_functions_or_entry() {
    assert_eq!(check(vec![]), Err(CheckError::NoFunctions));
    assert_eq!(
        Module::from_parts(1, vec![function(0, 0, 0, vec![RETURN_NOTHING])]),
        Err(CheckError::EntryOutOfRange {
            entry: 1,
            functions: 1
        })
    );
}

#[test]
fn the_check_rejects_a_frame_smaller_than_params_and_locals() {
    assert_eq!(
        rule(Function::new(4, 0, 2, 5, vec![RETURN_NOTHING])),
        FunctionRule::FrameTooSmall {
            params: 4,
            locals: 2,
            registers: 5
        }
    );
}

#[test]
fn the_check_rejects_empty_and_oversized_code() {
    assert_eq!(
        rule(function(0, 0, 0, vec![])),
        FunctionRule::CodeLength { len: 0 }
    );
    let mut code = vec![Br { target: 0 }; MAX_INSTRUCTIONS];
    code.push(RETURN_NOTHING);
    assert_eq!(
        rule(function(0, 0, 0, code)),
        FunctionRule::CodeLength { len: 65537 }
    );
}

macro_rules! register_operands {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        binary { $($b_code:literal $bi_code:literal $b_var:ident $bi_var:ident $b_op:ident $b_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
    ) => {
        vec![
            |r| Const { dst: r, value: 0 },
            |r| Move { dst: r, src: 0 },
            |r| Move { dst: 0, src: r },
            |r| Select { dst: r, src: 0, cond: 0 },
            |r| Select { dst: 0, src: r, cond: 0 },
            |r| Select { dst: 0, src: 0, cond: r },
            |r| BrEqz { cond: r, target: 0 },
            |r| BrNez { cond: r, target: 0 },
            |r| BrTable { index: r, len: 1 },
            $(
                |r| $u_var { dst: r, src: 0 },
                |r| $u_var { dst: 0, src: r },
            )*
            $(
                |r| $b_var { dst: r, lhs: 0, rhs: 0 },
                |r| $b_var { dst: 0, lhs: r, rhs: 0 },
                |r| $b_var { dst: 0, lhs: 0, rhs: r },
                |r| $bi_var { dst: r, lhs: 0, rhs: 0 },
                |r| $bi_var { dst: 0, lhs: r, rhs: 0 },
            )*
            $(
                |r| $c_var { lhs: r, rhs: 0, target: 0 },
                |r| $c_var { lhs: 0, rhs: r, target: 0 },
                |r| $ci_var { lhs: r, rhs: 0, target: 0 },
            )*
        ]
    };
}

#[test]
fn the_check_bounds_every_register_operand_of_every_instruction() {
    let operands: Vec<fn(u16) -> Instruction> = for_each_instruction_family!(register_operands);
    for operand in operands {
        let code = |reg| vec![operand(reg), Br { target: 2 }, RETURN_NOTHING];
        assert_eq!(
            check(vec![function(0, 0, 4, code(3))]),
            Ok(()),
            "{:?}",
            operand(3)
        );
        assert_eq!(
            rule(function(0, 0, 4, code(4))),
            FunctionRule::RegisterOutOfRange { pc: 0, reg: 4 },
            "{:?}",
            operand(4)
        );
    }
}

#[test]
fn the_check_rejects_a_return_past_the_frame_or_of_the_wrong_count() {
    assert_eq!(
        rule(function(0, 2, 4, vec![Return { base: 3, count: 2 }])),
        FunctionRule::ReturnOutOfRange { pc: 0 }
    );
    assert_eq!(
        rule(function(0, 1, 4, vec![Return { base: 0, count: 2 }])),
        FunctionRule::ReturnCount { pc: 0, count: 2 }
    );
}

#[test]
fn the_check_accepts_a_zero_result_return_at_the_frame_end() {
    assert_eq!(
        check(vec![function(0, 0, 3, vec![Return { base: 3, count: 0 }])]),
        Ok(())
    );
}

#[test]
fn the_check_rejects_a_target_outside_the_code() {
    assert_eq!(
        rule(function(
            0,
            0,
            1,
            vec![BrNez { cond: 0, target: 2 }, RETURN_NOTHING]
        )),
        FunctionRule::TargetOutOfRange { pc: 0, target: 2 }
    );
}

#[test]
fn the_check_rejects_a_malformed_branch_table() {
    assert_eq!(
        rule(function(
            0,
            0,
            1,
            vec![BrTable { index: 0, len: 0 }, RETURN_NOTHING]
        )),
        FunctionRule::EmptyBranchTable { pc: 0 }
    );
    assert_eq!(
        rule(function(
            0,
            0,
            1,
            vec![
                BrTable { index: 0, len: 2 },
                Br { target: 3 },
                RETURN_NOTHING,
                RETURN_NOTHING
            ]
        )),
        FunctionRule::BranchTableRecords { pc: 0 }
    );
    assert_eq!(
        rule(function(
            0,
            0,
            1,
            vec![BrTable { index: 0, len: 2 }, Br { target: 0 }]
        )),
        FunctionRule::BranchTableRecords { pc: 0 }
    );
}

#[test]
fn the_check_rejects_code_that_does_not_end_in_a_terminator() {
    assert_eq!(
        rule(function(
            0,
            0,
            1,
            vec![RETURN_NOTHING, Const { dst: 0, value: 1 }]
        )),
        FunctionRule::NoTerminator
    );
    assert_eq!(
        check(vec![function(
            0,
            0,
            0,
            vec![Trap {
                code: TrapCode::UnreachableCodeReached
            }]
        )]),
        Ok(())
    );
}
