//! Tail calls: direct, through the table and of the host, from and into frames of every shape.

use super::{
    case,
    stacks::{deep, ends, locals},
    Case,
};
use crate::v2::testgen::host::module;
use alloc::{format, vec, vec::Vec};

/// Programs without imports.
pub(super) fn cases() -> Vec<Case> {
    let mut cases = vec![
        case(
            "a tail call of itself, more often than calls nest",
            r#"(module
              (func $sum (param i32 i32) (result i32)
                local.get 0 i32.eqz if local.get 1 return end
                local.get 0 i32.const 1 i32.sub local.get 1 local.get 0 i32.add return_call $sum)
              (func (export "main") (param i32) (result i32)
                local.get 0 i32.const 7 return_call $sum))"#,
            &[&[3], &[1500], &[0]],
        ),
        case(
            "an entry function that tail calls itself, whose locals start at zero each time",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32 i64)
                local.get 0 i32.eqz if local.get 1 local.get 2 i32.add return end
                local.get 2 i32.const 5 i32.add local.set 2
                local.get 3 i64.const 9 i64.add local.set 3
                local.get 0 i32.const 1 i32.sub
                local.get 1 local.get 2 i32.add local.get 3 i32.wrap_i64 i32.add
                return_call 0))"#,
            &[&[4, 1], &[0, 9], &[1, -3]],
        ),
        case(
            "params that change places, widen and shrink the frame, below values left behind",
            r#"(module
              (func $wide (param i64 i32 i64 i32 i32 i64) (result i64 i32) (local i64 i32)
                local.get 1 if
                  local.get 5 local.get 1 i32.const 1 i32.sub local.get 0 local.get 4 local.get 3
                  local.get 2 return_call $wide
                end
                i32.const 99
                local.get 4 local.get 0 local.get 2 i64.const 3 i64.mul i64.sub local.get 5 i64.xor
                return_call $narrow)
              (func $narrow (param i32 i64) (result i64 i32)
                local.get 1 local.get 0 i32.const 2 i32.mul)
              (func (export "main") (param i32 i32) (result i32)
                i64.const 0x100000002 local.get 0 local.get 1 i64.extend_i32_s i32.const 11
                local.get 1 i64.const -5 call $wide
                i64.extend_i32_s i64.add i64.const 0x100000001 i64.rem_u i32.wrap_i64))"#,
            &[&[0, 5], &[1, -5], &[2, 77], &[7, i32::MIN]],
        ),
        case(
            "tail calls inside blocks, one of two arms, before code that cannot run",
            r#"(module
              (func $even (param i32) (result i32)
                block (result i32)
                  local.get 0 i32.eqz if (result i32) i32.const 1 else
                    i32.const 5 local.get 0 i32.const 1 i32.sub return_call $odd
                  end
                  br 0
                end)
              (func $odd (param i32) (result i32)
                local.get 0 i32.eqz if i32.const 0 return end
                loop
                  local.get 0 i32.const 1 i32.sub return_call $even
                  br 0
                end
                unreachable)
              (func (export "main") (param i32) (result i32)
                local.get 0 call $even i32.const 2 i32.mul local.get 0 call $odd i32.add))"#,
            &[&[0], &[1], &[6], &[9]],
        ),
        case(
            "tail calls without params or results from a function without registers",
            r#"(module (global $g (mut i32) (i32.const 3))
              (func $add global.get $g i32.const 1 i32.add global.set $g)
              (func $again return_call $add)
              (func (export "main") (result i32) call $again call $again global.get $g))"#,
            &[&[], &[]],
        ),
        case(
            "tail calls through the table, the index a local, a constant and computed",
            r#"(module (type $t (func (param i32 i32) (result i32)))
              (table 5 funcref) (elem (i32.const 0) $add $sub $again $other)
              (func $add (type $t) local.get 0 local.get 1 i32.add)
              (func $sub (type $t) local.get 0 local.get 1 i32.sub)
              (func $again (type $t) local.get 1 local.get 0 i32.const 0
                return_call_indirect (type $t))
              (func $other (param i32) (result i32) local.get 0)
              (func $by_local (param i32 i32) (result i32)
                local.get 1 local.get 0 local.get 0 return_call_indirect (type $t))
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 call $by_local
                i32.const 100 local.get 0 i32.const 3 i32.xor i32.const 3 i32.and
                return_call_indirect (type $t)))"#,
            &[
                &[0, 9],
                &[1, 9],
                &[2, 9],
                &[3, 1],
                &[4, 1],
                &[5, 1],
                &[-1, 1],
            ],
        ),
        case(
            "a helper of an i64 operator in the callee",
            r#"(module
              (func $mul (param i64 i64) (result i64) local.get 0 local.get 1 i64.mul)
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 return_call $narrow)
              (func $narrow (param i32 i32) (result i32)
                local.get 0 i64.extend_i32_s local.get 1 i64.extend_i32_u call $mul i32.wrap_i64))"#,
            &[&[3, -4]],
        ),
    ];
    let callees = format!(
        r#"(func $large (param i32) (result i32) (local {})
             local.get 0 i32.const 1 i32.add)
           (func $calls (param i32) (result i32) local.get 0 call $large)
           (func $wrong (result i32) i32.const 1)
           (table 3 funcref) (elem (i32.const 0) $large $wrong)"#,
        locals(10)
    );
    for (name, op, ks) in [
        (
            "a tail call into a larger frame",
            "local.get 1 return_call $large",
            &[5][..],
        ),
        (
            "a tail call of a function that calls",
            "local.get 1 return_call $calls",
            &[5],
        ),
        (
            "an indirect tail call, of another type, of null and out of bounds",
            "local.get 1 local.get 1 return_call_indirect (param i32) (result i32)",
            &[0, 1, 2, 3],
        ),
    ] {
        cases.push(deep(name, &callees, op, ks));
        cases.extend(ends(name, &callees, op, ks, |body| {
            format!("(module {body})")
        }));
    }
    cases
}

/// A tail call of a function whose operator v1 runs as a call of a helper.
pub(super) fn helper_cases() -> Vec<Case> {
    let name = "a tail call of a function that divides";
    let divides = "(func $divides (param i32) (result i32)
        i64.const 100 local.get 0 i64.extend_i32_s i64.div_s i32.wrap_i64)";
    let (op, ks) = ("local.get 1 return_call $divides", &[5, 0, -1]);
    let mut cases = ends(name, divides, op, ks, |body| format!("(module {body})"));
    cases.push(deep(name, divides, op, ks));
    cases
}

/// Programs that import the functions of [`host`](crate::v2::testgen::host).
pub(super) fn host_cases() -> Vec<Case> {
    let hosted = |name: &str, body: &str, inputs| case(name, &module(body), inputs);
    let mut cases = vec![
        hosted(
            "tail calls of the host with more params than the frame has registers, and with fewer",
            r#"(func $mix (param i32) (result i64)
                 i64.const 5 local.get 0 i64.const 0x700000003 return_call $host_mix)
               (func $split (param i64 i64 i64 i32) (result i32 i64)
                 i32.const 4 local.get 2 local.get 0 i64.add return_call $host_split)
               (func $wider (result i64) return_call $host_fuel)
               (func (export "main") (param i32) (result i32)
                 call $wider drop
                 local.get 0 call $mix i64.const 1 local.get 0 i64.extend_i32_s i32.const 8
                 call $split i32.wrap_i64 i32.add)"#,
            &[&[0], &[-9]],
        ),
        hosted(
            "a tail call of the host that fails, halts or gives its result to the entry's caller",
            r#"(func (export "main") (param i32) (result i32) local.get 0 return_call $host_fail)"#,
            &[&[300], &[0x0b], &[0xff]],
        ),
        hosted(
            "tail calls of the host that read, write and pay for a length",
            r#"(memory 1)
               (func $write (param i32 i32) local.get 0 i64.const 0x0102030405060708 local.get 1
                 return_call $host_write)
               (func $hash (param i32 i32) (result i32) (local i64)
                 local.get 1 drop local.get 0 local.get 1 return_call $host_hash)
               (func (export "main") (param i32 i32) (result i32)
                 local.get 0 local.get 1 call $write
                 i32.const 0 local.get 1 return_call $hash)"#,
            &[&[8, 40], &[65530, 6], &[65530, 7], &[0, -1]],
        ),
    ];
    for (name, op, ks) in [
        (
            "a tail call of the host with a linear charge",
            "i32.const 0 local.get 1 return_call $host_hash",
            &[32, -1][..],
        ),
        (
            "a tail call of the host without one",
            "return_call $host_tick",
            &[0],
        ),
    ] {
        cases.extend(ends(name, "", op, ks, module));
    }
    cases
}
