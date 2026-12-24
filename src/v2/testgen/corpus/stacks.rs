//! Where v1's two stacks end: the value stack at each of its last slots, and the depth of nested
//! calls, for every kind of call and with each bound the first to fall.

use super::Case;
use crate::v2::testgen::host::module;
use alloc::{format, string::String, vec, vec::Vec};

fn locals(count: usize) -> String {
    " i32".repeat(count)
}

/// `main(m, k)` with `op`, which reads the locals 0 and 1, `m` and `k`, and leaves an i32, in a
/// function that is entered 8192 + `shift` - 61 + 3 `m` slots up the value stack, with nothing on
/// its own but two params and a local. Three shifts put the function at every slot.
pub(super) fn at_the_end(name: &str, helpers: &str, op: &str, ks: &[i32]) -> Vec<Case> {
    (0..3)
        .map(|shift| Case {
            name: format!("{name}, {shift} slots further up"),
            wat: module(&format!(
                r#"(memory 1) {helpers}
                (func $fine (param i32 i32) (result i32) (local i32)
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
                  end)
                (func (export "main") (param i32 i32) (result i32) (local {main})
                  i32.const 126 local.get 0 local.get 1 call $coarse)"#,
                coarse = locals(61),
                main = locals(1 + shift),
            )),
            inputs: [0, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25]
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
        // the last call that fits is number 1,024 for the first two and 80 for the last
        recursion(7, &[1022, 1023, 1024, 3000]),
        recursion(8, &[1020, 1022, 1023, 1024]),
        recursion(9, &[900, 908, 909, 910, 911, 912, 1024]),
        recursion(100, &[78, 79, 80, 81, 82, 83, 5000]),
        Case {
            name: "an entry function that calls itself".into(),
            wat: format!(
                r#"(module (func (export "main") (param i32) (result i32) (local {})
                  local.get 0 i32.eqz if i32.const 7 return end
                  local.get 0 i32.const 1 i32.sub call 0 i32.const 1 i32.add))"#,
                locals(1000)
            ),
            inputs: [6, 7, 8, 9].map(|n| vec![n]).into(),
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
            inputs: vec![vec![0], vec![4]],
        }),
    );
    cases
}

/// Programs that import the functions of [`host`](crate::v2::testgen::host).
pub(super) fn host_cases() -> Vec<Case> {
    let leaf = format!(
        r#"(func $leaf (param i32) (result i32) (local {}) local.get 0 i32.const 1 i32.add)
           (func $wrong (result i32) i32.const 1)
           (table 3 funcref) (elem (i32.const 0) $leaf $wrong)"#,
        locals(10)
    );
    let mut cases = at_the_end("a call", &leaf, "local.get 1 call $leaf", &[5]);
    cases.extend(at_the_end(
        "an indirect call, of another type, of null and out of bounds",
        &leaf,
        "local.get 1 local.get 1 call_indirect (param i32) (result i32)",
        &[0, 1, 2, 3],
    ));
    // a length past the most a schedule takes fails behind the test of the stack
    cases.extend(at_the_end(
        "a host call with a linear charge",
        "",
        "i32.const 0 local.get 1 call $host_hash",
        &[32, -1],
    ));
    cases.extend(at_the_end(
        "a host call with a quadratic charge",
        "",
        "i32.const 0 i64.const 5 local.get 1 call $host_write i32.const 0 i32.load",
        &[32, -1],
    ));
    cases.extend(at_the_end(
        "a host call with a constant charge",
        "",
        "local.get 1 i64.const 5 call $host_note local.get 1",
        &[3],
    ));
    cases
}
