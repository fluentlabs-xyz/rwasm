//! Where the stack ends: at each of the last registers of all frames together, and at the depth of
//! nested calls, for every kind of call and with each bound the first to fall.

use super::{tail, Case};
use crate::v2::testgen::host::module;
use alloc::{format, string::String, vec, vec::Vec};

pub(super) fn locals(count: usize) -> String {
    " i32".repeat(count)
}

/// Functions that lead to `op`, which reads the locals 0 and 1, `m` and `k`, and leaves an i32, in
/// a frame near the last register: `$coarse(126, m, k)` called at the register `s` of its frame
/// calls through to a function that starts 8128 + `s` + 3 `m` registers up, with nothing on the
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

/// `main(m, k)` with `op` as [`at_the_end`] has it: three programs, for every register.
pub(super) fn ends(
    name: &str,
    helpers: &str,
    op: &str,
    ks: &[i32],
    module: fn(&str) -> String,
) -> Vec<Case> {
    (0..3)
        .map(|shift| Case {
            name: format!("{name}, {shift} registers further up"),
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

/// `main(n, k)` with `op`, which reads the locals 0 and 1, zero and `k`, and leaves an i32, in a
/// function under `n` nested calls of itself: `n` + 1 calls deep.
pub(super) fn deep(name: &str, helpers: &str, op: &str, ks: &[i32]) -> Case {
    Case {
        name: format!("{name}, at the last depth"),
        wat: format!(
            r#"(module {helpers}
              (func $down (param i32 i32) (result i32)
                local.get 0
                if (result i32)
                  local.get 0 i32.const 1 i32.sub local.get 1 call $down
                else
                  {op}
                end)
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 call $down))"#
        ),
        inputs: [1023, 1022, 1021, 1024]
            .iter()
            .flat_map(|&n| ks.iter().map(move |&k| vec![n, k]))
            .collect(),
    }
}

/// `main(n)`: `n` nested calls of a function that takes `slots` registers each and holds a value of
/// its caller's across the call.
fn recursion(slots: usize, inputs: &[i32]) -> Case {
    Case {
        name: format!("recursion in frames of {slots} registers"),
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
        // the depth ends the first two, the registers the others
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
    // the frame of the entry function, which nothing tests, near the most that there is room for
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
    let leaf = format!(
        r#"(func $leaf (param i32) (result i32) (local {}) local.get 0 i32.const 1 i32.add)
           (func $wrong (result i32) i32.const 1)
           (table 3 funcref) (elem (i32.const 0) $leaf $wrong)"#,
        locals(10)
    );
    for (name, op, ks) in [
        ("a call", "local.get 1 call $leaf", &[5][..]),
        (
            "an indirect call, of another type, of null and out of bounds",
            "local.get 1 local.get 1 call_indirect (param i32) (result i32)",
            &[0, 1, 2, 3],
        ),
    ] {
        cases.push(deep(name, &leaf, op, ks));
        cases.extend(ends(name, &leaf, op, ks, |body| format!("(module {body})")));
    }
    cases
}

/// Every i64 operator where one of the limits is near: none of them takes registers or calls.
pub fn helper_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for op in [
        "add", "sub", "mul", "div_u", "rem_u", "rem_s", "shl", "shr_s", "shr_u", "rotl", "rotr",
        "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u",
    ] {
        let ks: &[i32] = match op {
            "div_u" | "rem_u" => &[7, 0],
            // the least number, whose remainder by -1 is 0
            "rem_s" => &[-1, 0, 7],
            _ => &[7],
        };
        let narrow = match op {
            "eq" | "ne" | "lt_s" | "lt_u" | "gt_s" | "gt_u" | "le_s" | "le_u" | "ge_s" | "ge_u" => {
                ""
            }
            _ => "i32.wrap_i64",
        };
        let body = format!(
            "i64.const {} local.get 1 i64.extend_i32_s i64.{op} {narrow}",
            i64::MIN
        );
        cases.push((format!("i64.{op}"), body, ks));
    }
    let by_param = format!(
        "i64.const {} local.get 1 i64.extend_i32_s i64.div_s i32.wrap_i64",
        i64::MIN
    );
    cases.push(("i64.div_s".into(), by_param, &[-1, 0, 7]));
    let by_constant = |divisor: i32| {
        format!(
            "i64.const {} i64.const {divisor} i64.div_s i32.wrap_i64",
            i64::MIN
        )
    };
    for divisor in [-1, 7] {
        let name = format!("i64.div_s by the constant {divisor}");
        cases.push((name, by_constant(divisor), &[1]));
    }
    // the last operator of a region that also pays, in a loop, and whose result a branch reads
    let looped = "(local.set 2 (i32.const 3)) loop
          local.get 2 i32.const 1 i32.sub local.tee 2 br_if 0
          i64.const 5 local.get 1 i64.extend_i32_s i64.lt_u br_if 0
        end local.get 1";
    let mut cases: Vec<Case> = cases
        .into_iter()
        .flat_map(|(name, op, ks)| {
            let mut cases = ends(&name, "", &op, ks, |body| format!("(module {body})"));
            cases.push(deep(&name, "", &op, ks));
            cases
        })
        .collect();
    cases.extend(ends("i64.lt_u in a loop", "", looped, &[4], |body| {
        format!("(module {body})")
    }));
    cases.extend(tail::helper_cases());
    cases
}

/// Functions of more instructions than a compare-branch reaches across, but for the first.
pub fn long_cases() -> Vec<Case> {
    let chain = |step: &str, count: usize| step.repeat(count);
    let additions = chain("i64.const 3 i64.add ", 40_000);
    let steps = chain("local.get 1 i32.const 3 i32.add local.set 1 ", 70_000);
    let far = |body: &str| {
        // over the body forward, and back to its start once
        format!(
            "(local.set 2 (i32.const 0))
             block local.get 1 i32.const 100 i32.gt_s br_if 0
               loop
                 {body}
                 local.get 2 i32.const 1 i32.add local.tee 2 i32.const 2 i32.lt_u br_if 0
               end
             end"
        )
    };
    let additions = far(&format!(
        "local.get 1 i64.extend_i32_s {additions} i32.wrap_i64 local.set 1"
    ));
    let down = |body: &str| {
        format!(
            r#"(module
              (func $down (param i32 i32) (result i32) (local i32)
                local.get 0
                if (result i32)
                  local.get 0 i32.const 1 i32.sub local.get 1 call $down
                else
                  {body} local.get 1
                end)
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 call $down))"#
        )
    };
    vec![
        Case {
            name: "40,000 additions of i64s".into(),
            wat: down(&additions),
            inputs: vec![vec![1023, 1], vec![1022, 1], vec![1023, 101]],
        },
        Case {
            name: "70,000 steps".into(),
            wat: down(&far(&steps)),
            inputs: vec![vec![3, 1], vec![3, 101]],
        },
        Case {
            name: "a br_table of 70,000 targets".into(),
            wat: format!(
                r#"(module (func (export "main") (param i32) (result i32)
                  block block block local.get 0 br_table {}1 2 end
                  i32.const 5 return end i32.const 6 return end i32.const 7))"#,
                "0 ".repeat(69_999)
            ),
            inputs: [0, 65_536, 69_998, 69_999, 70_000, -1]
                .map(|index| vec![index])
                .into(),
        },
    ]
}

/// Programs that import the functions of [`host`](crate::v2::testgen::host).
pub(super) fn host_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let functions = r#"(table 1 funcref) (elem (i32.const 0) $host_split)
      (func $last (result i32) return_call $host_tick)"#;
    for (name, op) in [
        ("a host call", "call $host_tick"),
        (
            "a host call through a table",
            "i64.const 3 i32.const 0 call_indirect (param i64) (result i32 i64)
             i32.wrap_i64 i32.add",
        ),
        (
            "a host call that is the last thing of a function",
            "call $last",
        ),
    ] {
        let mut case = deep(name, functions, op, &[0]);
        case.wat = module(
            case.wat
                .strip_prefix("(module")
                .unwrap()
                .strip_suffix(')')
                .unwrap(),
        );
        cases.push(case);
        cases.extend(ends(name, functions, op, &[0], module));
    }
    // a length past the most a schedule takes fails behind the calls that led there
    cases.extend(ends(
        "a host call with a linear charge",
        "",
        "i32.const 0 local.get 1 call $host_hash",
        &[32, -1],
        module,
    ));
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
