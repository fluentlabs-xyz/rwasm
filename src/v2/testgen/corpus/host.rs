//! Host calls: every function of the test host, the caller's values around a call, the depth
//! bound, errors, and the shift of function indices the imports cause.

use super::Case;
use crate::v2::testgen::host::module;
use alloc::{borrow::ToOwned, vec, vec::Vec};

fn case(name: &str, body: &str, inputs: &[&[i32]]) -> Case {
    Case {
        name: name.to_owned(),
        wat: module(body),
        inputs: inputs.iter().map(|input| input.to_vec()).collect(),
    }
}

pub(super) fn cases() -> Vec<Case> {
    let mut cases = vec![
        case(
            "a host call between values of the stack, its params a constant, a temp and a local",
            r#"(func (export "main") (param i32 i32) (result i32) (local i64 i64)
                 local.get 1 i64.extend_i32_s local.set 2
                 local.get 0 local.get 1 i32.mul
                 local.get 2
                 i64.const 0x1234567890abcdef
                 local.get 0 i32.const 7 i32.add
                 local.get 2
                 call $host_mix
                 i64.sub local.tee 3 i32.wrap_i64
                 local.get 3 i64.const 32 i64.shr_u i32.wrap_i64
                 i32.xor i32.add local.get 0 i32.sub)"#,
            &[&[0, 0], &[5, -9], &[i32::MIN, i32::MAX]],
        ),
        case(
            "floats to the host and back, NaN payloads and signs included",
            r#"(func (export "main") (param i32 i32) (result i32) (local f64)
                 local.get 0 f32.reinterpret_i32 local.get 1 f64.const -nan:0x4000000000123
                 call $host_blend local.tee 2 i64.reinterpret_f64 i32.wrap_i64
                 f32.const nan:0x200001 local.get 0 local.get 2 call $host_blend
                 i64.reinterpret_f64 i64.const 32 i64.shr_u i32.wrap_i64 i32.xor)"#,
            &[&[0, 0], &[0x7fc0_0001, 5], &[-1, i32::MIN]],
        ),
        case(
            "host results set into locals, the next locals read after",
            r#"(func (export "main") (param i32 i32 i32) (result i32) (local i64 i32)
                 i32.const 77 local.set 4
                 call $host_tick local.set 0
                 local.get 1 i64.extend_i32_u i64.const 0x300000005 i64.mul call $host_split
                 local.set 3 local.set 1
                 local.get 0 local.get 1 i32.const 3 i32.mul i32.add
                 local.get 2 i32.const 5 i32.mul i32.add
                 local.get 3 i32.wrap_i64 i32.xor local.get 4 i32.add)"#,
            &[&[1, 2, 3], &[0, -1, 9]],
        ),
        case(
            "a host call without params or results, and of an import a loop repeats",
            r#"(func (export "main") (param i32) (result i32) (local i64)
                 loop
                   local.get 0 local.get 1 call $host_note
                   local.get 1 i64.const -3 i64.add local.set 1
                   local.get 0 i32.const 1 i32.sub local.tee 0 br_if 0
                 end
                 call $host_tick)"#,
            &[&[1], &[5], &[2]],
        ),
        case(
            "the host reads and writes the guest's memory up to its end, a grown one too",
            r#"(memory 1 3) (data (i32.const 0) "0123456789abcdef")
               (func (export "main") (param i32 i32) (result i32) (local i32)
                 i32.const 0 i32.const 16 call $host_hash local.set 2
                 local.get 0 i64.const 0x1122334455667788 local.get 1 call $host_write
                 local.get 0 local.get 1 call $host_hash
                 local.get 2 i32.sub
                 i32.const 1 memory.grow drop)"#,
            &[
                &[4, 9],
                &[131072 - 8, 8],
                &[196608 - 7, 8],
                &[196608, 0],
                &[196609, 0],
                &[0, -1],
                &[-4, 8],
            ],
        ),
        case(
            "host calls at the depth bound and past it",
            r#"(func $down (param i32) (result i32)
                 local.get 0 i32.eqz if (result i32)
                   i32.const 3 i64.const 4 call $host_note call $host_tick
                 else
                   local.get 0 i32.const 1 i32.sub call $down i32.const 1 i32.add
                 end)
               (func (export "main") (param i32) (result i32) local.get 0 call $down)"#,
            // `$down` itself is the first active call
            &[&[0], &[1021], &[1022], &[1023], &[1024], &[3]],
        ),
        case(
            "at the depth bound a host entry of another type ends a call_indirect for its type",
            r#"(table 3 funcref) (elem (i32.const 0) $host_tick $host_fail)
               (func $down (param i32 i32) (result i32)
                 local.get 0 i32.eqz
                 if local.get 1 call_indirect (result i32) return end
                 local.get 0 i32.const 1 i32.sub local.get 1 call $down)
               (func (export "main") (param i32 i32) (result i32)
                 local.get 0 local.get 1 call $down)"#,
            &[&[1022, 0], &[1022, 1], &[1023, 0], &[1023, 1], &[1023, 2]],
        ),
        case(
            "own functions behind the imports, called directly and through the table",
            r#"(type $t (func (param i32) (result i32))) (table 4 funcref)
               (elem (i32.const 1) $double $ticked)
               (elem (i32.const 3) funcref (ref.func $double))
               (func $double (type $t) local.get 0 i32.const 2 i32.mul)
               (func $ticked (type $t) local.get 0 call $double call $host_tick i32.add)
               (func (export "main") (param i32) (result i32)
                 local.get 0 call $ticked
                 i32.const 100 local.get 0 call_indirect (type $t) i32.add)"#,
            &[&[1], &[2], &[3], &[0], &[4]],
        ),
        case(
            "one host function imported twice, and host calls in dead code",
            r#"(import "host" "tick" (func $again (result i32)))
               (func (export "main") (param i32) (result i32)
                 local.get 0 if (result i32)
                   i32.const 5 i32.const 300 call $host_fail drop return
                   call $host_tick i64.const 1 call $host_note
                 else
                   call $host_tick i32.const 10 i32.mul call $again i32.add
                 end)"#,
            &[&[1], &[0]],
        ),
    ];
    // every code the host can end a run with, and three that are none
    let mut inputs: Vec<_> = (0..=13).map(|code| vec![code]).collect();
    inputs.extend([vec![255], vec![-1], vec![20]]);
    cases.push(Case {
        inputs,
        ..case(
            "a host error after writes to memory and a global",
            r#"(memory 1) (global $g (mut i32) (i32.const 0))
               (func $f (param i32) (result i32)
                 local.get 0 call $host_fail
                 global.get $g i32.const 100 i32.add global.set $g)
               (func (export "main") (param i32) (result i32)
                 global.get $g i32.const 1 i32.add global.set $g
                 i32.const 8 local.get 0 i32.store8
                 local.get 0 call $f
                 i32.const 9 local.get 0 i32.store8
                 global.get $g i32.add)"#,
            &[],
        )
    });
    cases
}
