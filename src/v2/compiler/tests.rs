use crate::v2::{
    testgen::corpus::{ARITH_LOOP, COLLATZ, FIB},
    Error,
    Instruction::{self, *},
    Module,
};

fn compile(wat: &str) -> Result<Module, Error> {
    Module::compile(&wat::parse_str(wat).unwrap(), "main")
}

fn assert_listing(wat: &str, registers: u16, expected: &[Instruction]) {
    let module = compile(wat).unwrap();
    let function = module.entry_function();
    assert_eq!(function.code(), expected);
    assert_eq!(function.registers(), registers);
}

#[test]
fn fib_compiles_to_the_traced_listing() {
    // r0 = n, r1 = a, r2 = b, r3 = next
    assert_listing(
        FIB,
        6,
        &[
            Const { dst: 2, value: 1 },
            BrEqz { cond: 0, target: 7 },
            I32Add {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            Move { dst: 1, src: 2 },
            Move { dst: 2, src: 3 },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            Br { target: 1 },
            Return { base: 1, count: 1 },
        ],
    );
}

#[test]
fn arith_loop_compiles_to_the_traced_listing() {
    // r0, r1 the params, r2 the local, r3 stack slot 0
    assert_listing(
        ARITH_LOOP,
        5,
        &[
            I32Add {
                dst: 3,
                lhs: 2,
                rhs: 0,
            },
            I32Xor {
                dst: 3,
                lhs: 3,
                rhs: 1,
            },
            I32RotlImm {
                dst: 2,
                lhs: 3,
                rhs: 5,
            },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            BrNez { cond: 0, target: 0 },
            Return { base: 2, count: 1 },
        ],
    );
}

#[test]
fn collatz_compiles_to_the_traced_listing() {
    // r0 = n, r1 = v, r2 = steps, r3 stack slot 0 (the `if`'s result)
    assert_listing(
        COLLATZ,
        5,
        &[
            BrEqz {
                cond: 0,
                target: 14,
            },
            Move { dst: 1, src: 0 },
            BrLeUImm {
                lhs: 1,
                rhs: 1,
                target: 12,
            },
            I32AndImm {
                dst: 3,
                lhs: 1,
                rhs: 1,
            },
            BrEqz { cond: 3, target: 8 },
            I32MulImm {
                dst: 3,
                lhs: 1,
                rhs: 3,
            },
            I32AddImm {
                dst: 3,
                lhs: 3,
                rhs: 1,
            },
            Br { target: 9 },
            I32ShrUImm {
                dst: 3,
                lhs: 1,
                rhs: 1,
            },
            Move { dst: 1, src: 3 },
            I32AddImm {
                dst: 2,
                lhs: 2,
                rhs: 1,
            },
            Br { target: 2 },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            Br { target: 0 },
            Return { base: 2, count: 1 },
        ],
    );
}

fn assert_unsupported(wat: &str, what: &str) {
    match compile(wat) {
        Err(Error::Unsupported(found)) => assert_eq!(found, what),
        other => panic!("expected the module to be rejected for {what}, got {other:?}"),
    }
}

#[test]
fn rejects_each_feature_outside_the_subset() {
    let main = r#"(func (export "main"))"#;
    for (module, what) in [
        (format!(r#"(import "env" "f" (func)) {main}"#), "imports"),
        (format!("(memory 1) {main}"), "memories"),
        (format!(r#"{main} (data "x")"#), "data segments"),
        (format!("(table 1 funcref) {main}"), "tables"),
        (format!("(func $f) (elem func $f) {main}"), "element segments"),
        (format!("(global i32 (i32.const 0)) {main}"), "globals"),
        (format!("(func $s) (start $s) {main}"), "start functions"),
        (format!("(func $f) (func (export \"main\") call $f)"), "calls"),
        (
            r#"(func (export "main") (param i64))"#.into(),
            "types other than i32",
        ),
        (
            r#"(func (export "main") (result f32) f32.const 0)"#.into(),
            "types other than i32",
        ),
        (
            r#"(func (export "main") (local i64))"#.into(),
            "types other than i32",
        ),
        (
            r#"(func (export "main") block (result i64) unreachable end drop)"#.into(),
            "types other than i32",
        ),
        (
            r#"(func (export "main") (param i32) local.get 0 block (param i32) (result i64) unreachable end drop)"#.into(),
            "types other than i32",
        ),
    ] {
        assert_unsupported(&format!("(module {module})"), what);
    }
}

#[test]
fn rejects_an_operator_outside_the_subset_even_in_dead_code() {
    for body in ["i64.const 1 drop", "unreachable i64.const 1 drop"] {
        let result = compile(&format!(r#"(module (func (export "main") {body}))"#));
        match result {
            Err(Error::UnsupportedOperator(op)) => assert_eq!(op, "I64Const { value: 1 }"),
            other => panic!("expected i64.const to be rejected, got {other:?}"),
        }
    }
}

#[test]
fn rejects_a_module_without_the_entry_export() {
    assert!(matches!(
        compile(r#"(module (func (export "other")))"#),
        Err(Error::MissingEntry)
    ));
}

#[test]
fn rejects_invalid_wasm() {
    assert!(matches!(
        compile(r#"(module (func (export "main") (result i32)))"#),
        Err(Error::Wasm(_))
    ));
}

#[test]
fn rejects_a_function_past_the_instruction_bound() {
    // each `local.get 0 local.set 1` is one `Move`
    let body = "local.get 0 local.set 1 ".repeat(1 << 16);
    let result = compile(&format!(
        r#"(module (func (export "main") (param i32) (local i32) {body}))"#
    ));
    assert!(
        matches!(
            result,
            Err(Error::FunctionTooLarge {
                instructions: 65537
            })
        ),
        "{result:?}"
    );
}

#[test]
fn rejects_a_function_past_the_register_bound() {
    // 50,000 locals, the validator's limit, plus an operand stack 15,536 high
    let pushes = "local.get 0 ".repeat(15_536);
    let drops = "drop ".repeat(15_536);
    let result = compile(&format!(
        r#"(module (func (export "main") (local i32) (local {}) {pushes} {drops}))"#,
        "i32 ".repeat(49_999)
    ));
    assert!(
        matches!(result, Err(Error::TooManyRegisters { registers: 65536 })),
        "{result:?}"
    );
}
