//! i64 operators and the translation rules of two-register values.

use super::{case, Case};
use crate::v2::testgen::{ARITHMETIC, BINARY, UNARY};
use alloc::{format, string::String, vec, vec::Vec};

const EDGES: [i64; 7] = [0, 1, -1, i64::MIN, i64::MAX, 1 << 32, (1 << 32) - 1];

const SHIFT_COUNTS: [i64; 6] = [31, 32, 33, 63, 64, 65];

/// The bits each sign extension looks at.
const NARROW_SIGNS: [i64; 6] = [0x7f, 0x80, 0x7fff, 0x8000, 0x7fff_ffff, 0x8000_0000];

/// Constants with an immediate form, at its bounds and past them.
const CONSTANTS: [i64; 7] = [0, -1, 33, 64, -32768, 32768, 1 << 32];

fn words(values: &[i64]) -> Vec<i32> {
    values
        .iter()
        .flat_map(|&x| [x as i32, (x >> 32) as i32])
        .collect()
}

/// A program whose `main` takes the words of the i64 locals `$a` and `$b`, computes `body`, which
/// leaves one i64, stores it and returns a mix of its halves.
fn wide(body: &str) -> String {
    format!(
        r#"(module (memory 1)
          (func (export "main") (param i32 i32 i32 i32) (result i32) (local $a i64) (local $b i64)
            (local $r i64)
            (local.set $a (i64.or (i64.extend_i32_u (local.get 0))
                                  (i64.shl (i64.extend_i32_u (local.get 1)) (i64.const 32))))
            (local.set $b (i64.or (i64.extend_i32_u (local.get 2))
                                  (i64.shl (i64.extend_i32_u (local.get 3)) (i64.const 32))))
            {body}
            local.set $r
            (i64.store (i32.const 8) (local.get $r))
            (i32.xor (i32.mul (i32.wrap_i64 (local.get $r)) (i32.const 0x01000193))
                     (i32.wrap_i64 (i64.shr_u (local.get $r) (i64.const 32))))))"#
    )
}

fn operators() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut add = |name: String, body: String, inputs: Vec<Vec<i32>>| {
        cases.push(Case {
            name,
            wat: wide(&body),
            inputs,
        })
    };
    let singles: Vec<_> = EDGES.iter().map(|&a| words(&[a, 0])).collect();
    for op in UNARY.iter().chain(&["extend32_s"]) {
        let widen = if *op == "eqz" { "i64.extend_i32_u" } else { "" };
        add(
            format!("i64.{op}"),
            format!("local.get $a i64.{op} {widen}"),
            EDGES
                .iter()
                .chain(&NARROW_SIGNS)
                .map(|&a| words(&[a, 0]))
                .collect(),
        );
    }
    for op in ["i64.extend_i32_s", "i64.extend_i32_u"] {
        add(
            op.into(),
            format!("local.get $a i32.wrap_i64 {op}"),
            singles.clone(),
        );
    }
    for (index, op) in BINARY.iter().enumerate() {
        let widen = if index >= ARITHMETIC {
            "i64.extend_i32_u"
        } else {
            ""
        };
        let is_shift = op.starts_with("sh") || op.starts_with("rot");
        let counts: &[i64] = if is_shift { &SHIFT_COUNTS } else { &[] };
        add(
            format!("i64.{op}"),
            format!("local.get $a local.get $b i64.{op} {widen}"),
            EDGES
                .iter()
                .flat_map(|&a| EDGES.iter().chain(counts).map(move |&b| words(&[a, b])))
                .collect(),
        );
        for c in CONSTANTS {
            add(
                format!("i64.{op} by {c}"),
                format!("local.get $a i64.const {c} i64.{op} {widen}"),
                singles.clone(),
            );
            add(
                format!("{c} i64.{op}"),
                format!("i64.const {c} local.get $a i64.{op} {widen}"),
                singles.clone(),
            );
        }
    }
    cases
}

/// Rotations whose result, value and count share registers in each way that a module has: the result
/// replaces the value, the count or neither, the count is the value itself, and each of the two is
/// a local or on the stack.
fn rotations() -> Vec<Case> {
    let inputs: Vec<Vec<i32>> = [
        (0x0123_4567_89ab_cdef, 1),
        (0x0123_4567_89ab_cdef, 32),
        (-0x7edc_ba98_7654_3210, 33),
        (0x0123_4567_89ab_cdef, 63),
        (i64::MIN, 64),
        (1, -1),
    ]
    .iter()
    .map(|&(a, b)| words(&[a, b]))
    .collect();
    let values = ["local.get $a", "local.get $a i64.const 1 i64.xor"];
    let counts = [
        "local.get $b",
        "local.get $a",
        "local.get $b i64.const 31 i64.add",
        "i64.const 1",
        "i64.const 32",
        "i64.const 45",
    ];
    let mut cases = Vec::new();
    for op in ["rotl", "rotr"] {
        for (place, put) in [
            ("over its value", "local.set $a local.get $a"),
            ("over its count", "local.set $b local.get $b"),
            ("on the stack", ""),
        ] {
            let steps: String = values
                .iter()
                .flat_map(|value| counts.iter().map(move |count| (value, count)))
                .map(|(value, count)| {
                    format!(
                        "{value} {count} i64.{op} {put}
                         local.get $r i64.xor i64.const 0x100000001b3 i64.mul local.set $r\n"
                    )
                })
                .collect();
            cases.push(Case {
                name: format!("i64.{op} {place}"),
                wat: wide(&format!("{steps} local.get $r")),
                inputs: inputs.clone(),
            });
        }
    }
    cases
}

fn translation() -> Vec<Case> {
    let inputs: Vec<Vec<i32>> = [(5, 7), (-1, 1 << 40), (1 << 33, 3), (i64::MIN, -2), (0, 0)]
        .iter()
        .map(|&(a, b)| words(&[a, b]))
        .collect();
    let inputs: Vec<&[i32]> = inputs.iter().map(Vec::as_slice).collect();
    vec![
        case(
            "i64 select with a local, a constant and a temp first value, then set or tee",
            &wide(
                r#"local.get $b i64.const 7 local.get 0 select local.set $a
                i64.const -3 local.get $b local.get 1 select local.tee $r
                local.get $a local.get $b i64.add local.get $r local.get 2 select (result i64)
                local.set $b
                local.get $a i64.xor local.get $b i64.add"#,
            ),
            &inputs,
        ),
        case(
            "set and tee of an i64 local referenced lower on the stack, whole and wrapped",
            &wide(
                r#"local.get $a
                local.get $a i32.wrap_i64
                local.get $b local.set $a
                i64.extend_i32_s
                local.get $a i64.sub
                i64.mul
                local.get $a
                local.get $a i64.const 3 i64.add local.tee $a
                i64.sub i64.add local.get $a i64.add"#,
            ),
            &inputs,
        ),
        case(
            "a wrapped sum set into an i32 local, the next local read after",
            &wide(
                r#"local.get $a local.get $b i64.add i32.wrap_i64 local.set 0
                local.get $a local.get $b i64.mul i32.wrap_i64 local.tee 2
                local.get 1 i32.add local.get 3 i32.xor local.get 0 i32.sub i64.extend_i32_s
                i64.const 0x123456789a i32.wrap_i64 local.set 1
                local.get 1 local.get 2 i32.add i64.extend_i32_u i64.xor"#,
            ),
            &inputs,
        ),
        case(
            "i64 comparisons and eqz deciding br_if and if, and set into a local",
            &wide(
                r#"block (result i64)
                  local.get $a
                  local.get $a local.get $b i64.lt_s br_if 0
                  local.get $b i64.add
                  local.get $b i64.const 3 i64.eq br_if 0
                  local.get $a i64.eqz if (result i64) i64.const 99 else local.get $b end
                  i64.sub
                end
                local.get $a local.get $b i64.ge_u local.tee 0 local.get 1 i32.add
                i64.extend_i32_u i64.add"#,
            ),
            &inputs,
        ),
        case(
            "an i64 moved down by one word through br, br_if and br_table",
            &wide(
                r#"block (result i64)
                  local.get 0 i32.const 1 i32.add
                  local.get $a local.get $b i64.add
                  br 0
                end
                block (result i64)
                  local.get 0 i32.const 1 i32.add
                  local.get $a local.get $b i64.xor
                  local.get 1 br_if 0
                  local.set $r drop local.get $r i64.const 1 i64.add
                end
                i64.add
                block (result i64)
                  block (result i64)
                    local.get 0 i32.const 1 i32.add
                    local.get $a local.get $b i64.sub
                    local.get 0 br_table 0 1
                  end
                  i64.const 1000 i64.mul
                end
                i64.add"#,
            ),
            &inputs,
        ),
        case(
            "blocks, if and loops with params and results of both widths",
            &wide(
                r#"i32.const 3 local.set 3
                local.get 0 local.get $a i64.const 77
                block (param i32 i64 i64) (result i64 i32)
                  i64.add local.set $r i32.const 1 i32.add local.get $r
                  local.get 1
                  if (param i32 i64) (result i64 i32)
                    drop i64.extend_i32_s local.get 2
                  else
                    local.set $r i64.extend_i32_s local.get $r i64.sub i32.const -5
                  end
                end
                loop (param i64 i32) (result i64 i32)
                  i32.const 5 i32.mul local.set 2
                  local.get $b i64.add local.tee $b
                  local.get 2 i32.const 1 i32.add
                  local.get 3 i32.const 1 i32.sub local.tee 3 br_if 0
                end
                i64.extend_i32_u i64.add"#,
            ),
            &inputs,
        ),
        case(
            "br and return carrying an i64 constant, local and temp to the function frame",
            r#"(module
              (func $pick (param i32 i64) (result i64)
                block
                  local.get 0 i32.const 1 i32.eq if i64.const 0x1_0000_0002 br 2 end
                  local.get 0 i32.const 2 i32.eq if local.get 1 br 2 end
                  local.get 0 i32.const 3 i32.eq if i32.const 9 local.get 1 i64.const 3 i64.mul return end
                  local.get 1 local.get 0 i32.const 4 i32.eq br_if 1 drop
                end
                i64.const -1)
              (func (export "main") (param i32 i32) (result i32) (local i64)
                (call $pick (local.get 0) (i64.shl (i64.extend_i32_s (local.get 1)) (i64.const 20)))
                local.tee 2 i32.wrap_i64
                (i32.wrap_i64 (i64.shr_u (local.get 2) (i64.const 32)))
                i32.const 31 i32.mul i32.add))"#,
            &[&[0, 9], &[1, 9], &[2, -9], &[3, 1 << 14], &[4, 1 << 13]],
        ),
    ]
}

pub(super) fn cases() -> Vec<Case> {
    let mut cases = operators();
    cases.extend(translation());
    cases.extend(rotations());
    cases
}
