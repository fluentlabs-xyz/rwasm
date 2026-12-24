//! Where v1's two stacks end: the value stack at each of its last slots, and the depth of nested
//! calls, for every kind of call and with each bound the first to fall.

use super::Case;
use crate::v2::testgen::host::module;
use alloc::{format, string::String, vec, vec::Vec};

fn locals(count: usize) -> String {
    " i32".repeat(count)
}

/// Functions that lead to `op`, which reads the locals 0 and 1, `m` and `k`, and leaves an i32, in
/// a frame at the end of v1's value stack: `$coarse(126, m, k)` called at the slot `s` of its
/// frame calls through to a function that starts 8128 + `s` + 3 `m` slots up, with nothing on the
/// stack but two params and a local. Its nested calls are 128 + `m`.
pub fn at_the_end(op: &str) -> String {
    format!(
        r#"(func $fine (param i32 i32) (result i32) (local i32)
             local.get 0
             if (result i32)
               local.get 0 i32.const 1 i32.sub local.get 1 call $fine
             else
               {op}
             end)
           (func $coarse (param i32 i32 i32) (result i32) (local {coarse})
             local.get 0
             if (result i32)
               local.get 0 i32.const 1 i32.sub local.get 1 local.get 2 call $coarse
             else
               local.get 1 local.get 2 call $fine
             end)"#,
        coarse = locals(61),
    )
}

/// The `m` of [`at_the_end`] around its end, the first ones on both sides of it.
pub const NEAR_THE_END: [i32; 12] = [23, 18, 25, 14, 15, 16, 17, 19, 20, 21, 22, 24];

/// `main(m, k)` with `op` as [`at_the_end`] has it: three programs, for every slot.
fn ends(name: &str, helpers: &str, op: &str, ks: &[i32], module: fn(&str) -> String) -> Vec<Case> {
    (0..3)
        .map(|shift| Case {
            name: format!("{name}, {shift} slots further up"),
            wat: module(&format!(
                r#"(memory 1) {helpers} {}
                (func (export "main") (param i32 i32) (result i32) (local {})
                  i32.const 126 local.get 0 local.get 1 call $coarse)"#,
                at_the_end(op),
                locals(1 + shift),
            )),
            inputs: NEAR_THE_END
                .iter()
                .flat_map(|&m| ks.iter().map(move |&k| vec![m, k]))
                .collect(),
        })
        .collect()
}

/// `main(n)`: `n` nested calls of a function that takes `slots` slots each and holds a value of
/// its caller's across the call.
fn recursion(slots: usize, inputs: &[i32]) -> Case {
    Case {
        name: format!("recursion in frames of {slots} slots"),
        wat: format!(
            r#"(module
              (func $down (param i32) (result i32) (local {locals})
                local.get 0 i32.eqz if i32.const 7 return end
                local.get 0 i32.const 1 i32.sub call $down local.get 0 i32.xor)
              (func (export "main") (param i32) (result i32) local.get 0 call $down))"#,
            locals = locals(slots - 1)
        ),
        inputs: inputs.iter().map(|&n| vec![n]).collect(),
    }
}

/// Programs without imports.
pub(super) fn cases() -> Vec<Case> {
    let mut cases = vec![
        // the depth ends the first two, the value stack the others
        recursion(7, &[1024, 1023, 3000, 1022]),
        recursion(8, &[1024, 1022, 1023, 1020]),
        recursion(9, &[912, 910, 1024, 911, 909, 908, 900]),
        recursion(100, &[82, 80, 5000, 81, 79, 78]),
        Case {
            name: "an entry function that calls itself".into(),
            wat: format!(
                r#"(module (func (export "main") (param i32) (result i32) (local {})
                  local.get 0 i32.eqz if i32.const 7 return end
                  local.get 0 i32.const 1 i32.sub call 0 i32.const 1 i32.add))"#,
                locals(1000)
            ),
            inputs: [9, 7, 8, 6].map(|n| vec![n]).into(),
        },
    ];
    // the frame of the entry function, which nothing tests, up to the 8,192 slots v1 compiles
    cases.extend(
        [8178, 8179, 8180, 8181, 8182, 8183, 8184].map(|count| Case {
            name: format!("a call from an entry function of {count} locals"),
            wat: format!(
                r#"(module (func $leaf (param i32) (result i32) (local {})
                    local.get 0 i32.const 1 i32.add)
                  (func (export "main") (param i32) (result i32) (local {})
                    local.get 0 if (result i32) local.get 0 call $leaf else i32.const 5 end))"#,
                locals(20),
                locals(count)
            ),
            inputs: vec![vec![4], vec![0]],
        }),
    );
    cases
}

/// Programs that import the functions of [`host`](crate::v2::testgen::host).
pub(super) fn host_cases() -> Vec<Case> {
    // a length past the most a schedule takes fails behind the test of the stack
    let mut cases = ends(
        "a host call with a linear charge",
        "",
        "i32.const 0 local.get 1 call $host_hash",
        &[32, -1],
        module,
    );
    cases.extend(ends(
        "a host call with a quadratic charge",
        "",
        "i32.const 0 i64.const 5 local.get 1 call $host_write i32.const 0 i32.load",
        &[32, -1],
        module,
    ));
    cases.extend(ends(
        "a host call with a constant charge",
        "",
        "local.get 1 i64.const 5 call $host_note local.get 1",
        &[3],
        module,
    ));
    cases
}
