//! Floats without v1's `fpu` feature: constants, reinterpretations and moves run as bits, every
//! other operator traps.

use super::{case, Case};
use alloc::{format, vec, vec::Vec};

fn moves() -> Vec<Case> {
    vec![
        case(
            "float constants are their bits, NaN payloads and signs included",
            r#"(module (func (export "main") (param i32) (result i32)
                block block block block local.get 0 br_table 0 1 2 3 end
                  f32.const -0 i32.reinterpret_f32 return end
                  f32.const nan:0x200001 i32.reinterpret_f32 return end
                  f64.const -nan:0x4000000000123 i64.reinterpret_f64
                  i64.const 0x100000001 i64.rem_u i32.wrap_i64 return end
                f64.const 0x1.23456789abcdep3 i64.reinterpret_f64 i32.wrap_i64))"#,
            &[&[0], &[1], &[2], &[3]],
        ),
        case(
            "float locals start at zero and keep what is moved into them",
            r#"(module (memory 1) (func (export "main") (param i32 i32) (result i32)
                (local $x f32) (local $y f64) (local $z f32) (local $w f64)
                i32.const 0 local.get $x i32.reinterpret_f32 i32.store
                i32.const 8 local.get $y i64.reinterpret_f64 i64.store
                local.get 0 f32.reinterpret_i32 local.tee $x
                local.get 1 f32.reinterpret_i32 local.set $x
                local.get $x local.set $z
                i32.reinterpret_f32
                local.get 0 i64.extend_i32_s i64.const 0x700000003 i64.mul f64.reinterpret_i64
                local.tee $y local.set $w
                i32.const 16 local.get $w i64.reinterpret_f64 i64.store
                f64.const 1.5 local.set $w
                i32.const 24 local.get $w i64.reinterpret_f64 i64.store
                local.get $z i32.reinterpret_f32 i32.const 3 i32.mul i32.add
                local.get $y i64.reinterpret_f64 i32.wrap_i64 i32.sub))"#,
            &[&[0, 0], &[0x7fc0_0001, 0x3f80_0000], &[-1, 5]],
        ),
        case(
            "floats through selects, branches and blocks of one and more float types",
            r#"(module
              (type $pair (func (param f32 f64) (result f64 f32)))
              (func (export "main") (param i32 i32) (result i32) (local $x f32) (local $y f64)
                local.get 0 f32.reinterpret_i32 f32.const 2.5 local.get 1 select local.set $x
                f64.const -3 local.get 0 i64.extend_i32_u f64.reinterpret_i64 local.get 1
                select (result f64) local.set $y
                local.get $x local.get $y
                block (type $pair)
                  local.set $y local.set $x
                  local.get $y local.get $x
                  local.get 1 br_if 0
                  drop f32.const 7
                end
                local.set $x local.set $y
                block (result f64)
                  local.get $y local.get 1 br_table 0 0 0
                end
                i64.reinterpret_f64 i32.wrap_i64
                local.get 1 if (result f32) local.get $x else f32.const 0.125 end
                i32.reinterpret_f32 i32.xor
                local.get $x loop (param f32) (result f32)
                  local.set $x local.get 1 i32.eqz local.tee 1 drop local.get $x
                end
                i32.reinterpret_f32 i32.add))"#,
            &[&[0, 0], &[77, 1], &[-5, 2], &[i32::MIN, 0]],
        ),
        case(
            "floats as params and results of functions, called directly and through the table",
            r#"(module
              (type $mix (func (param f64 i32 f32 i64 f64) (result f32 f64)))
              (table 1 funcref) (elem (i32.const 0) $mix)
              (func $mix (type $mix) (local f64)
                local.get 2 local.get 1 if (result f64) local.get 4 else local.get 0 end
                local.set 5 local.get 5)
              (func $code (param i64 i64) (result i64)
                local.get 0 i64.const 3 i64.mul local.get 1 i64.xor)
              (func (export "main") (param i32 i32) (result i32) (local f32 f64)
                f64.const 1.5 local.get 1 local.get 0 f32.reinterpret_i32 i64.const 7
                f64.const -nan:0x4000000000123 call $mix
                local.set 3 local.set 2
                local.get 3 i64.reinterpret_f64
                local.get 3 local.get 0 local.get 2 i64.const -7 f64.const -0 i32.const 0
                call_indirect (type $mix)
                local.set 3 i32.reinterpret_f32 local.set 0
                local.get 3 i64.reinterpret_f64 call $code i32.wrap_i64
                local.get 0 i32.add))"#,
            &[&[0, 0], &[0x7fc0_0001, 1], &[-5, 0]],
        ),
        case(
            "an indirect call tells floats from integers of their width",
            r#"(module
              (table 4 funcref) (elem (i32.const 0) $single $int $double $long)
              (func $single (param f32) (result i32) i32.const 1)
              (func $int (param i32) (result i32) i32.const 2)
              (func $double (param f64) (result i32) i32.const 3)
              (func $long (param i64) (result i32) i32.const 4)
              (func (export "main") (param i32 i32) (result i32)
                block block block block local.get 1 br_table 0 1 2 3 end
                f32.const 1 local.get 0 call_indirect (param f32) (result i32) return end
                i32.const 1 local.get 0 call_indirect (param i32) (result i32) return end
                f64.const 1 local.get 0 call_indirect (param f64) (result i32) return end
                i64.const 1 local.get 0 call_indirect (param i64) (result i32)))"#,
            &[
                &[0, 0],
                &[0, 1],
                &[1, 0],
                &[1, 1],
                &[2, 2],
                &[2, 3],
                &[3, 2],
                &[3, 3],
            ],
        ),
        case(
            "float globals, fixed and mutable, keep their bits",
            r#"(module
              (global $a f32 (f32.const -nan:0x200001)) (global $b f64 (f64.const -2.5))
              (global $c (mut f32) (f32.const -0)) (global $d (mut f64) (f64.const nan:0x4000000000123))
              (global $e (mut i32) (i32.const 9))
              (func (export "main") (param i32) (result i32)
                global.get $c i32.reinterpret_f32 global.get $d i64.reinterpret_f64
                i64.const 32 i64.shr_u i32.wrap_i64 i32.xor
                global.get $a global.set $c
                local.get 0 i64.extend_i32_s f64.reinterpret_i64 global.set $d
                global.get $b i64.reinterpret_f64 i64.const 40 i64.shr_u i32.wrap_i64 i32.add
                global.get $a i32.reinterpret_f32 i32.xor
                global.get $e i32.add))"#,
            &[&[0], &[-7], &[5]],
        ),
        case(
            "a comparison reinterpreted twice still decides a branch",
            r#"(module (func (export "main") (param i32) (result i32)
                block
                  local.get 0 i32.const 3 i32.lt_s f32.reinterpret_i32 i32.reinterpret_f32 br_if 0
                  i32.const 1 return
                end
                i32.const 2))"#,
            &[&[2], &[3]],
        ),
    ]
}

/// Runs `operator` on constants, after a store and before another, when the param is not zero.
fn trap(operator: &str, operands: &str) -> Case {
    let dropped = if operator.contains("store") {
        ""
    } else {
        "drop"
    };
    Case {
        name: format!("{operator} traps"),
        wat: format!(
            r#"(module (memory 1) (func (export "main") (param i32) (result i32)
                local.get 0 if
                  i32.const 0 local.get 0 i32.store
                  {operands} {operator} {dropped}
                  i32.const 4 local.get 0 i32.store
                end
                i32.const 9))"#
        ),
        inputs: vec![vec![0], vec![1]],
    }
}

fn traps() -> Vec<Case> {
    const UNARY: [&str; 7] = ["abs", "neg", "ceil", "floor", "trunc", "nearest", "sqrt"];
    const BINARY: [&str; 13] = [
        "add", "sub", "mul", "div", "min", "max", "copysign", "eq", "ne", "lt", "gt", "le", "ge",
    ];
    let mut cases = Vec::new();
    for (ty, other) in [("f32", "f64"), ("f64", "f32")] {
        let value = format!("{ty}.const 1.5");
        for op in UNARY {
            cases.push(trap(&format!("{ty}.{op}"), &value));
        }
        for op in BINARY {
            cases.push(trap(&format!("{ty}.{op}"), &format!("{value} {value}")));
        }
        // the address is outside the memory: the operator traps before it is looked at
        cases.push(trap(&format!("{ty}.load"), "i32.const -1"));
        cases.push(trap(
            &format!("{ty}.store"),
            &format!("i32.const -1 {value}"),
        ));
        let resize = if ty == "f32" { "demote" } else { "promote" };
        cases.push(trap(
            &format!("{ty}.{resize}_{other}"),
            &format!("{other}.const 1.5"),
        ));
        for int in ["i32", "i64"] {
            for sign in ["s", "u"] {
                cases.push(trap(&format!("{int}.trunc_{ty}_{sign}"), &value));
                cases.push(trap(&format!("{int}.trunc_sat_{ty}_{sign}"), &value));
                cases.push(trap(
                    &format!("{ty}.convert_{int}_{sign}"),
                    &format!("{int}.const 3"),
                ));
            }
        }
    }
    cases.push(case(
        "an operand that traps does so before the float operator that takes it",
        r#"(module (memory 1) (func (export "main") (param i32) (result i32)
            i32.const 5 local.get 0 i32.div_u f32.convert_i32_u
            local.get 0 i32.load f32.reinterpret_i32 f32.add
            i32.reinterpret_f32))"#,
        &[&[0], &[1], &[-1]],
    ));
    cases
}

pub(super) fn cases() -> Vec<Case> {
    let mut cases = moves();
    // with the feature v1 computes them
    if !cfg!(feature = "fpu") {
        cases.extend(traps());
    }
    cases
}
