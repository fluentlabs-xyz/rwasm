//! Tables that code changes, references, and the segments that code copies from.

use super::{
    case,
    stacks::{deep, ends, locals},
    Case,
};
use crate::v2::testgen::host::module;
use alloc::{format, string::String, vec, vec::Vec};

/// Tables of functions that give their own number, and `$digest`, a number of what each entry of
/// the two tables is: an entry is called, and nothing is where it is null.
const DIGEST: &str = r#"
  (type $number (func (result i32)))
  (table $t 8 12 funcref) (table $u 3 funcref) (table $any 2 externref)
  (elem (table $t) (i32.const 1) func $f1 $f2 $f3)
  (elem $passive func $f4 $f1 $f3 $f2)
  (elem $nulls funcref (ref.func $f2) (ref.null func) (ref.func $f4))
  (elem declare func $f1)
  (func $f1 (type $number) i32.const 1) (func $f2 (type $number) i32.const 2)
  (func $f3 (type $number) i32.const 3) (func $f4 (type $number) i32.const 4)
  (func $t_at (param i32) (result i32)
    local.get 0 table.get $t ref.is_null if (result i32) i32.const 0 else
      local.get 0 call_indirect $t (type $number) end)
  (func $u_at (param i32) (result i32)
    local.get 0 table.get $u ref.is_null if (result i32) i32.const 0 else
      local.get 0 call_indirect $u (type $number) end)
  (func $digest (result i32) (local $i i32) (local $sum i32)
    block loop
      local.get $i table.size $t i32.ge_u br_if 1
      local.get $sum i32.const 7 i32.mul local.get $i call $t_at i32.add local.set $sum
      local.get $i i32.const 1 i32.add local.set $i br 0
    end end
    i32.const 0 local.set $i
    block loop
      local.get $i table.size $u i32.ge_u br_if 1
      local.get $sum i32.const 5 i32.mul local.get $i call $u_at i32.add local.set $sum
      local.get $i i32.const 1 i32.add local.set $i br 0
    end end
    local.get $sum)"#;

/// `main` runs `body` on its three params and then tells the tables by [`DIGEST`]. A trap ends a
/// run before that, so the next run on the instance shows what it left.
fn digested(name: &str, body: &str, inputs: &[&[i32]]) -> Case {
    case(
        name,
        &format!(
            r#"(module {DIGEST}
              (func (export "main") (param i32 i32 i32) (result i32) {body} call $digest))"#
        ),
        inputs,
    )
}

/// Copies of `len` entries within eight, to and from: inside, up to the end and past it, with
/// nothing to copy at the end and behind it, and with sums that wrap.
const RANGES: &[&[i32]] = &[
    &[0, 1, 3],
    &[2, 0, 6],
    &[0, 2, 6],
    &[5, 5, 1],
    &[2, 0, 7],
    &[0, 2, 7],
    &[8, 8, 0],
    &[9, 0, 0],
    &[0, 9, 0],
    &[1, 0, -1],
    &[0, -1, 1],
    &[-1, 0, 1],
];

fn table_operators() -> Vec<Case> {
    vec![
        digested(
            "table.set and table.get at each end of a table",
            "local.get 0 local.get 1 table.get $t table.set $u
             local.get 1 local.get 2 table.get $t table.set $t",
            &[
                &[0, 1, 2],
                &[2, 7, 3],
                &[3, 1, 1],
                &[0, 8, 1],
                &[1, 0, 8],
                &[-1, 1, 1],
                &[1, -1, 1],
                &[1, 4, -1],
                &[1, 4, 4],
            ],
        ),
        digested(
            "table.grow up to the declared maximum and past it",
            "local.get 1 table.get $t local.get 0 table.grow $t
             i32.const 100 i32.mul table.size $t i32.add global.set $grown",
            &[
                &[0, 1, 0],
                &[3, 2, 0],
                &[2, 1, 0],
                &[-1, 1, 0],
                &[1, 3, 0],
                &[1, 1, 0],
                &[0, 0, 0],
            ],
        ),
        case(
            "table.grow of a table without a maximum, and of an empty one",
            r#"(module (table $t 8 funcref) (table $none 0 0 funcref) (table $any 0 externref)
              (func $f (result i32) i32.const 5)
              (elem declare func $f)
              (func (export "main") (param i32) (result i32)
                ref.func $f local.get 0 table.grow $t
                i32.const 2000 i32.mul table.size $t i32.add
                ref.null func local.get 0 table.grow $none i32.add
                ref.null extern local.get 0 table.grow $any i32.const 3 i32.mul i32.add
                table.size $any i32.xor
                table.size $t i32.const 1 i32.sub call_indirect $t (result i32) i32.add))"#,
            &[&[1015], &[2], &[1], &[1], &[-1], &[0]],
        ),
        digested(
            "table.fill",
            "local.get 0 local.get 1 table.get $t local.get 2 table.fill $t",
            &[
                &[4, 1, 3],
                &[5, 2, 3],
                &[6, 1, 3],
                &[8, 1, 0],
                &[9, 1, 0],
                &[1, 1, -1],
                &[-1, 1, 1],
                &[0, 0, 8],
            ],
        ),
        digested(
            "table.copy within a table, up and down over itself",
            "local.get 0 local.get 1 local.get 2 table.copy $t $t",
            RANGES,
        ),
        digested(
            "table.copy between two tables",
            "local.get 0 local.get 1 local.get 2 table.copy $u $t
             local.get 1 local.get 0 local.get 2 table.copy $t $u",
            &[
                &[0, 1, 3],
                &[1, 6, 2],
                &[1, 5, 3],
                &[1, 7, 2],
                &[3, 8, 0],
                &[4, 8, 0],
                &[2, 0, 1],
            ],
        ),
        digested(
            "table.init from a passive segment",
            "local.get 0 local.get 1 local.get 2 table.init $t $passive
             local.get 0 local.get 1 i32.const 1 i32.and local.get 2 i32.const 3 i32.and
               table.init $t $nulls",
            &[
                &[4, 0, 4],
                &[0, 3, 1],
                &[5, 1, 3],
                &[6, 1, 3],
                &[0, 2, 3],
                &[0, 4, 0],
                &[0, 5, 0],
                &[8, 0, 0],
                &[9, 0, 0],
                &[0, 1, -1],
            ],
        ),
        digested(
            "elem.drop, and table.init of what was dropped or never there",
            "local.get 0 if elem.drop $passive end
             i32.const 5 local.get 1 local.get 2 table.init $t $passive
             i32.const 2 local.get 1 local.get 2 table.init $t 0
             i32.const 0 local.get 1 local.get 2 table.init $t 3",
            &[
                &[0, 1, 0],
                &[0, 0, 2],
                &[1, 0, 0],
                &[0, 3, 0],
                &[0, 0, 0],
                &[0, 0, 1],
                &[0, 5, 0],
                &[1, 0, 2],
            ],
        ),
    ]
    .into_iter()
    .map(|mut case| {
        let global = "(module (global $grown (mut i32) (i32.const 0))";
        case.wat = case.wat.replacen("(module", global, 1);
        case
    })
    .collect()
}

fn references() -> Vec<Case> {
    vec![
        case(
            "references in locals, globals, params, results and blocks",
            r#"(module
              (type $f (func (param i32) (result i32)))
              (global $last (mut funcref) (ref.null func))
              (global $first funcref (ref.func $double))
              (table $t 2 funcref) (elem declare func $negate)
              (func $double (type $f) local.get 0 i32.const 2 i32.mul)
              (func $negate (type $f) i32.const 0 local.get 0 i32.sub)
              (func $pick (param funcref i64 funcref i32) (result funcref i32)
                local.get 2 local.get 0 local.get 3 select (result funcref)
                local.get 0 ref.is_null)
              (func $or (param funcref funcref) (result funcref)
                block (result funcref)
                  local.get 0
                  local.get 0 ref.is_null i32.eqz br_if 0
                  drop local.get 1
                end)
              (func (export "main") (param i32 i32) (result i32) (local $r funcref) (local i32)
                local.get $r i64.const -1 ref.func $negate local.get 0 call $pick
                local.set 3 local.set $r
                i32.const 0 local.get $r global.get $last call $or global.get $first call $or
                  table.set $t
                i32.const 0 table.get $t global.set $last
                local.get 1 i32.const 0 call_indirect $t (type $f)
                local.get 3 i32.add
                global.get $last ref.is_null i32.const 9 i32.mul i32.add))"#,
            &[&[0, 5], &[1, 5], &[0, 5], &[0, 7]],
        ),
        case(
            "references to nothing of the host",
            r#"(module (table $t 1 externref) (global $g (mut externref) (ref.null extern))
              (func $same (param externref i32) (result externref) local.get 0)
              (func (export "main") (param i32) (result i32) (local externref)
                local.get 0 local.get 1 i32.const 3 call $same table.set $t
                local.get 0 table.get $t global.set $g
                global.get $g ref.is_null i32.const 4 i32.add))"#,
            &[&[0], &[1], &[-1]],
        ),
        case(
            "a reference as the operand that a branch carries out of a br_table",
            r#"(module (table $t 1 funcref) (elem declare func $f $g)
              (func $f (result i32) i32.const 3) (func $g (result i32) i32.const 4)
              (func (export "main") (param i32) (result i32)
                i32.const 0
                block (result funcref)
                  block (result funcref)
                    ref.func $f ref.null func local.get 0 select (result funcref)
                    local.get 0 br_table 0 1 0
                  end
                  drop ref.func $g
                end
                table.set $t
                i32.const 0 call_indirect $t (result i32)))"#,
            &[&[0], &[1], &[2]],
        ),
    ]
}

/// The end of every indirect call: through a table that code changes, or the second of two.
fn indirect_calls() -> Vec<Case> {
    let mut cases = vec![
        case(
            "calls through a table that was set, copied to and grown",
            r#"(module (type $t (func (param i32 i64) (result i64 i32)))
              (table $fixed 2 funcref) (table $t 2 6 funcref)
              (elem (table $fixed) (i32.const 0) func $swap $other)
              (elem declare func $twice)
              (func $swap (type $t) local.get 1 local.get 0)
              (func $twice (type $t) local.get 1 local.get 1 i64.add local.get 0 i32.const 1 i32.shl)
              (func $other (param i32) (result i32) local.get 0)
              (func (export "main") (param i32 i32) (result i32)
                ref.func $twice i32.const 1 table.grow $t drop
                i32.const 0 i32.const 0 i32.const 2 table.copy $t $fixed
                local.get 1 i64.const 0x300000004 local.get 0 call_indirect $t (type $t)
                local.set 1 i64.const 32 i64.shr_u i32.wrap_i64 local.get 1 i32.add
                local.get 1 i64.const 5 local.get 0 call_indirect $fixed (type $t)
                drop drop))"#,
            &[&[0, 5], &[2, 5], &[1, 5], &[4, 5], &[6, 5], &[-1, 5]],
        ),
        case(
            "tail calls through a table that code changes",
            r#"(module (type $t (func (param i32 i32) (result i32)))
              (table $t 4 funcref) (elem (i32.const 1) $down $other)
              (func $down (type $t)
                local.get 1 i32.eqz if local.get 0 return end
                local.get 0 i32.const 3 i32.add local.get 1 i32.const 1 i32.sub
                i32.const 1 return_call_indirect $t (type $t))
              (func $other (param i32) (result i32) local.get 0)
              (func (export "main") (param i32 i32) (result i32)
                i32.const 3 i32.const 1 table.get $t table.set $t
                local.get 1 i32.const 9 local.get 0 return_call_indirect $t (type $t)))"#,
            &[&[1, 5], &[3, 6], &[0, 5], &[2, 5], &[4, 5], &[-1, 5]],
        ),
    ];
    let callees = format!(
        r#"(func $large (param i32) (result i32) (local {})
             local.get 0 i32.const 1 i32.add)
           (func $wrong (result i32) i32.const 1)
           (table 3 funcref) (elem (i32.const 0) $large $wrong)
           (func $changes i32.const 2 i32.const 2 table.get 0 table.set 0)"#,
        locals(10)
    );
    for (name, op) in [
        (
            "a call through a changing table, of another type, of null and out of bounds",
            "local.get 1 local.get 1 call_indirect (param i32) (result i32)",
        ),
        (
            "a tail call through a changing table, of another type, of null and out of bounds",
            "local.get 1 local.get 1 return_call_indirect (param i32) (result i32)",
        ),
    ] {
        let ks = &[0, 1, 2, 3];
        cases.push(deep(name, &callees, op, ks));
        cases.extend(ends(name, &callees, op, ks, |body| {
            format!("(module {body})")
        }));
    }
    cases
}

fn data_segments() -> Vec<Case> {
    let program = |name: &str, body: &str, inputs: &[&[i32]]| {
        let wat = format!(
            r#"(module (memory 1 1)
              (data $passive "\01\02\03\04\05\06\07\08\09\0a\0b\0c\0d\0e\0f\10\11\12\13\14\15\16\17\18\19\1a\1b\1c\1d\1e\1f\20\21\22\23\24\25\26\27\28\29\2a\2b\2c\2d\2e\2f\30\31\32\33\34\35\36\37\38\39\3a\3b\3c\3d\3e\3f\40\41\42\43")
              (data $active (i32.const 100) "xyz")
              (data $empty "")
              (func (export "main") (param i32 i32 i32) (result i32)
                {body}
                i32.const 200 i32.load))"#
        );
        case(name, &wat, inputs)
    };
    vec![
        program(
            "memory.init of every alignment and up to both ends",
            "local.get 0 local.get 1 local.get 2 memory.init $passive",
            &[
                &[200, 0, 67],
                &[200, 1, 66],
                &[201, 2, 5],
                &[203, 3, 64],
                &[199, 0, 65],
                &[202, 5, 1],
                &[198, 7, 9],
                &[65536 - 67, 0, 67],
                &[65536 - 66, 0, 67],
                &[65535, 66, 1],
                &[65536, 0, 0],
                &[65537, 0, 0],
                &[0, 67, 0],
                &[0, 68, 0],
                &[0, 1, 67],
                &[0, 1, -1],
                &[-1, 0, 1],
                &[0, -1, 1],
            ],
        ),
        program(
            "data.drop, and memory.init of what was dropped or is empty",
            "local.get 0 if data.drop $passive data.drop $active end
             i32.const 200 local.get 1 local.get 2 memory.init $passive
             i32.const 200 local.get 1 local.get 2 memory.init $empty",
            &[
                &[0, 1, 5],
                &[0, 0, 0],
                &[1, 0, 0],
                &[0, 0, 0],
                &[0, 0, 5],
                &[0, 67, 0],
                &[0, 68, 0],
            ],
        ),
        program(
            "memory.init of an active segment",
            "i32.const 200 local.get 1 local.get 2 memory.init $active",
            &[&[0, 0, 0], &[0, 0, 3], &[0, 3, 0], &[0, 1, 3], &[0, 4, 0]],
        ),
        program(
            "memory.init of constant ranges",
            "i32.const 200 i32.const 4 i32.const 9 memory.init $passive
             local.get 0 i32.const 60 i32.const 7 memory.init $passive",
            &[&[300, 0, 0], &[65530, 0, 0], &[65529, 0, 0]],
        ),
    ]
}

/// The end of a program whose instantiation traps, with a segment that does not fit before what
/// would be another trap.
pub fn that_do_not_instantiate() -> Vec<Case> {
    let main = r#"(func $f (export "main") (result i32) i32.const 5)"#;
    [
        (
            "a data segment past the end",
            "(memory 2) (data (i32.const 131071) \"ab\")",
        ),
        (
            "an empty data segment past the end",
            "(memory 1) (data (i32.const 65537) \"\")",
        ),
        (
            "a data segment at the last address",
            "(memory 1) (data (i32.const -1) \"ab\")",
        ),
        (
            "an element segment past the end",
            "(table 2 funcref) (elem (i32.const 1) $f $f)",
        ),
        (
            "an empty element segment past the end",
            "(table 2 funcref) (elem (i32.const 3))",
        ),
        (
            "segments of both kinds past the end",
            "(memory 1) (data (i32.const 65536) \"a\") (table 0 funcref) (elem (i32.const 0) $f)",
        ),
    ]
    .iter()
    .map(|(name, segments)| case(name, &format!("(module {segments} {main})"), &[&[]]))
    .collect()
}

pub(super) fn cases() -> Vec<Case> {
    let mut cases = table_operators();
    cases.extend(references());
    cases.extend(indirect_calls());
    cases.extend(data_segments());
    cases
}

/// Programs that import the functions of [`host`](crate::v2::testgen::host).
pub(super) fn host_cases() -> Vec<Case> {
    let hosted = |name: &str, body: &str, inputs| case(name, &module(body), inputs);
    let mixed = "(type $hash (func (param i32 i32) (result i32)))
        (type $mix (func (param i64 i32 i64) (result i64)))
        (memory 1)
        (func $own (type $hash) local.get 0 local.get 1 i32.sub)";
    let by = |tail: &str| {
        format!(
            r#"{mixed} (table 5 funcref) (elem (i32.const 0) $host_hash $host_mix $own $host_tick)
               (func $call (param i32 i32) (result i32)
                 i32.const 8 local.get 1 local.get 0 {tail}call_indirect (type $hash))
               (func (export "main") (param i32 i32) (result i32)
                 local.get 0 local.get 1 call $call
                 i64.const 5 local.get 1 i64.const 7 local.get 0 i32.const 1 i32.or
                   call_indirect (type $mix) i32.wrap_i64 i32.add)"#
        )
    };
    let inputs: &[&[i32]] = &[
        &[0, 40],
        &[2, 40],
        &[1, 40],
        &[3, 40],
        &[4, 40],
        &[5, 40],
        &[0, 65536],
    ];
    let changing = " (func $change i32.const 4 i32.const 4 table.get 0 table.set 0)";
    let mut cases = vec![
        hosted("calls of the host through a table", &by(""), inputs),
        hosted(
            "tail calls of the host through a table",
            &by("return_"),
            inputs,
        ),
        hosted(
            "calls of the host through a changing table",
            &(by("") + changing),
            inputs,
        ),
        hosted(
            "tail calls of the host through a changing table",
            &(by("return_") + changing),
            inputs,
        ),
        hosted(
            "references to functions of the host",
            r#"(table $t 1 funcref) (elem declare func $host_tick $host_note)
               (elem $passive func $host_fail)
               (func $one (result i32) i32.const 1)
               (func (export "main") (param i32) (result i32)
                 i32.const 0
                 ref.func $host_tick ref.func $host_note local.get 0 select (result funcref)
                 table.set $t
                 i32.const 0 call_indirect $t (result i32)
                 i32.const 0 i32.const 0 i32.const 1 table.init $t $passive
                 i32.const 300 i32.const 0 call_indirect $t (param i32) (result i32) i32.add)"#,
            &[&[1], &[0], &[1]],
        ),
        hosted(
            "a function of the host as the entry",
            r#"(memory 1) (export "main" (func $host_hash))"#,
            &[&[8, 40], &[65500, 36], &[65500, 37], &[0, -1]],
        ),
        hosted(
            "a function of the host that ends the run as the entry",
            r#"(export "main" (func $host_fail))"#,
            &[&[300], &[0x0b], &[0xff]],
        ),
    ];
    for (name, tail) in [
        ("a call of the host through a table", ""),
        ("a tail call of the host through a table", "return_"),
    ] {
        let op = format!(
            "i32.const 0 local.get 1 i32.const 0 {tail}call_indirect (param i32 i32) (result i32)"
        );
        let table = "(table 1 funcref) (elem (i32.const 0) $host_hash)";
        cases.extend(ends(name, table, &op, &[32, -1], module));
    }
    cases
}

/// Arithmetic on 128 bits, whose four words each carry into the next.
pub(super) fn wide_arithmetic() -> Vec<Case> {
    let halves = |edge: i64| [edge as i32, (edge >> 32) as i32];
    let number = |low: usize| {
        let [low, high] =
            [low, low + 1].map(|word| format!("(i64.extend_i32_u (local.get {word}))"));
        format!("(i64.or {low} (i64.shl {high} (i64.const 32)))")
    };
    let program = |name: &str, body: &str, inputs: &[Vec<i32>]| {
        let set: String = (0..4)
            .map(|half| format!("(local.set {} {})", half + 8, number(2 * half)))
            .collect();
        let digest = "local.set 9 local.set 8
            (i64.store (i32.const 8) (local.get 8)) (i64.store (i32.const 16) (local.get 9))
            (i32.wrap_i64 (i64.xor (i64.xor (local.get 8) (i64.shr_u (local.get 8) (i64.const 29)))
              (i64.rotl (i64.mul (local.get 9) (i64.const 0x9e3779b1)) (i64.const 23))))";
        Case {
            name: name.into(),
            wat: format!(
                r#"(module (memory 1)
                  (func (export "main") (param i32 i32 i32 i32 i32 i32 i32 i32) (result i32)
                    (local i64 i64 i64 i64 i64)
                    {set} {body} {digest}))"#
            ),
            inputs: inputs.to_vec(),
        }
    };
    let edges = [
        0,
        1,
        -1,
        i64::MIN,
        i64::MAX,
        1 << 32,
        (1 << 32) - 1,
        0x1234_5678_9abc_def0,
    ];
    let products: Vec<Vec<i32>> = edges
        .iter()
        .flat_map(|&a| edges.iter().map(move |&b| (a, b)))
        .map(|(a, b)| [halves(a), [0, 0], halves(b), [0, 0]].concat())
        .collect();
    // a carry out of each word alone and through all of them, and none
    let numbers: [[i64; 2]; 7] = [
        [0, 0],
        [1, 0],
        [-1, -1],
        [-1, 0],
        [0xffff_ffff, 1],
        [1 << 32, i64::MIN],
        [0x8000_0000_7fff_ffff_u64 as i64, 0x7fff_ffff_ffff_ffff],
    ];
    let sums: Vec<Vec<i32>> = numbers
        .iter()
        .flat_map(|&a| numbers.iter().map(move |&b| (a, b)))
        .map(|(a, b)| [halves(a[0]), halves(a[1]), halves(b[0]), halves(b[1])].concat())
        .collect();
    let some = &sums[5..12];
    let mut cases = Vec::new();
    for op in ["i64.mul_wide_s", "i64.mul_wide_u"] {
        cases.push(program(
            op,
            &format!("local.get 8 local.get 10 {op}"),
            &products,
        ));
        let over = format!(
            "local.get 8 local.get 8 {op} local.set 10 local.set 8
             local.get 8 local.get 10 {op} local.set 8 local.get 8"
        );
        cases.push(program(
            &format!("{op} over its operands"),
            &over,
            &products[40..48],
        ));
    }
    for op in ["i64.add128", "i64.sub128"] {
        let both = "local.get 8 local.get 9 local.get 10 local.get 11";
        cases.push(program(op, &format!("{both} {op}"), &sums));
        let over = format!(
            "{both} {op} local.set 9 local.set 8
             local.get 10 local.get 11 local.get 8 local.get 9 {op} local.set 11 local.set 10
             {both} {op}"
        );
        cases.push(program(&format!("{op} over its operands"), &over, some));
        let mixed = format!(
            "local.get 9 local.get 8 i64.const -1 local.get 11 {op}
             local.set 12 local.get 12 local.get 10 i64.const 3 {op}"
        );
        cases.push(program(
            &format!("{op} of halves that lie apart"),
            &mixed,
            some,
        ));
        let shared = format!(
            "local.get 8 local.get 9 local.get 9 local.get 10 {op}
             local.get 8 local.get 9 {op}"
        );
        cases.push(program(
            &format!("{op} of numbers that overlap"),
            &shared,
            some,
        ));
    }
    cases
}
