//! Fuel: version 2 consumes what version 1 consumes, and ends as it does at every limit.

use super::programs::seeds;
use rwasm::{
    v2::{
        testgen::{corpus, generate, generate_with_host},
        FuelConfig,
    },
    N_DEFAULT_MAX_MEMORY_PAGES,
};
use v1_reference::pair::{Found, Pair};

/// The flags of v1 a contract is deployed with, those of the zkVM's plain profile, and those that
/// charge what v1's Wasmtime strategy does.
const PROFILES: [FuelConfig; 3] = [
    FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    },
    FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: false,
    },
    FuelConfig {
        bulk_operations: false,
        params_and_locals: false,
        host_schedules: false,
    },
];

/// Runs `input` without a limit and then under each limit where version 1 stops at another charge,
/// from the last to the first, and one below it: a run that stops has consumed what the charges
/// before the failed one took, which is the next limit. A run with more than `most` charges skips
/// evenly.
fn walk(pair: &Pair, input: &[i32], most: u64) -> Vec<String> {
    let inputs = [input.to_vec()];
    let ran = pair.run(&inputs, None);
    let (mut differences, total) = (ran.differences, ran.consumed);
    let stride = total / most;
    let mut limit = total;
    loop {
        differences.extend(pair.run(&inputs, Some(limit)).differences);
        if limit == 0 || differences.len() > 3 {
            return differences;
        }
        let found = pair.run(&inputs, Some(limit - 1));
        differences.extend(found.differences);
        limit = found.consumed.min(limit.saturating_sub(stride.max(1)));
    }
}

fn metered(wasm: &[u8], page_limit: u32) -> Pair {
    Pair::compile(wasm, page_limit, Some(PROFILES[0])).unwrap()
}

fn walk_all(wasm: &[u8], inputs: &[Vec<i32>], most: u64) -> Vec<String> {
    let mut differences = Vec::new();
    for profile in PROFILES {
        match Pair::compile(wasm, N_DEFAULT_MAX_MEMORY_PAGES, Some(profile)) {
            Ok(pair) => differences.extend(
                inputs
                    .iter()
                    .flat_map(|input| walk(&pair, input, most))
                    .map(|difference| format!("{profile:?}: {difference}")),
            ),
            Err(err) => differences.push(format!("v2 does not compile it: {err}")),
        }
    }
    differences
}

#[test]
fn the_corpus_ends_as_on_v1_at_every_fuel_limit() {
    let failures: Vec<String> = [corpus::cases(), corpus::host_cases()]
        .iter()
        .flatten()
        .flat_map(|case| {
            let wasm = wat::parse_str(&case.wat).unwrap();
            walk_all(&wasm, &case.inputs, 24)
                .into_iter()
                .map(move |difference| format!("{}: {difference}", case.name))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// As `generated_programs_run_as_on_v1`, with the same variables, at the limits of [`walk`] and
/// at fixed ones, which a program that reads its fuel takes other paths under.
#[test]
fn generated_programs_end_as_on_v1_at_every_fuel_limit() {
    let (first, count) = seeds();
    let mut failures = Vec::new();
    for program in
        (first..first + count).flat_map(|seed| [generate(seed), generate_with_host(seed)])
    {
        let mut differences = walk_all(&program.wasm, &program.inputs[..2], 12);
        let pair = metered(&program.wasm, N_DEFAULT_MAX_MEMORY_PAGES);
        for limit in [1024, 1100, 1300, 5000] {
            // the runs share one limit, so a later one starts with what the first left
            differences.extend(pair.run(&program.inputs, Some(limit)).differences);
        }
        if !differences.is_empty() {
            failures.push(format!(
                "seed {}: {}\n{}",
                program.seed,
                differences.join("; "),
                program.wat
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} generated programs differ:\n{}",
        failures.len(),
        2 * count,
        failures.join("\n\n")
    );
}

#[test]
fn consumption_passes_32_bits_as_on_v1() {
    let wasm = wat::parse_str(corpus::EXPENSIVE_GROWS).unwrap();
    let pair = metered(&wasm, N_DEFAULT_MAX_MEMORY_PAGES);
    let total = |rounds| pair.run(&[vec![rounds]], None).consumed;
    // the rounds that cross 2^31 and 2^32, and those that stop just below
    assert!(total(32) < 1 << 31 && 1 << 31 < total(33));
    assert!(total(64) < 1 << 32 && 1 << 32 < total(65));
    let mut limits = vec![u64::MAX - 1, u64::MAX];
    for power in [1 << 31, 1 << 32] {
        limits.extend([power - 1, power, power + 1]);
    }
    for rounds in [32, 33, 64, 65] {
        for &limit in &limits {
            assert_eq!(
                pair.run(&[vec![rounds]], Some(limit)).differences,
                Vec::<String>::new(),
                "{rounds} rounds"
            );
        }
        for limit in [total(rounds) - 1, total(rounds)] {
            assert_eq!(
                pair.run(&[vec![rounds]], Some(limit)).differences,
                Vec::<String>::new(),
                "{rounds} rounds"
            );
        }
    }
}

/// At `u64::MAX` the store of version 1 saturates: a charge above what is left takes the rest.
#[test]
fn a_limit_of_the_largest_number_never_runs_out() {
    let wasm = wat::parse_str(
        r#"(module (import "host" "burn" (func $burn (param i64)))
          (func (export "main") (param i32) (result i32)
            i64.const -10 call $burn i64.const 100 call $burn local.get 0))"#,
    )
    .unwrap();
    let pair = metered(&wasm, 1);
    for limit in [None, Some(u64::MAX), Some(u64::MAX - 1)] {
        let found = pair.run(&[vec![5]], limit);
        assert_eq!(found.differences, Vec::<String>::new());
    }
}

/// A module that charges for itself: its code pays nothing, a host call takes the fuel, and what it
/// keeps between calls is its memory and its globals. `main(add, low, high)` burns the i64 of the
/// last two and ends by the parity of the sum so far.
#[test]
fn a_host_charge_takes_any_amount_up_to_what_is_left() {
    let wasm = wat::parse_str(
        r#"(module (import "host" "burn" (func $burn (param i64))) (memory 1)
          (global $sum (mut i32) (i32.const 5))
          (func (export "main") (param $add i32) (param $low i32) (param $high i32) (result i32)
            (global.set $sum (i32.add (global.get $sum) (local.get $add)))
            (i32.store (i32.const 65532) (global.get $sum))
            (call $burn (i64.or
              (i64.extend_i32_u (local.get $low))
              (i64.shl (i64.extend_i32_u (local.get $high)) (i64.const 32))))
            (if (i32.and (global.get $sum) (i32.const 1)) (then unreachable))
            (global.get $sum)))"#,
    )
    .unwrap();
    let pair = Pair::compile(&wasm, 1, None).unwrap();
    let mut calls = vec![(vec![1, 0, 0], 0), (vec![1, 3, 0], 7), (vec![1, 7, 0], 7)];
    for power in [0u64, 31, 32, 63] {
        for amount in [
            (1u64 << power) - 1,
            1 << power,
            (1 << power) + 1,
            power.wrapping_neg(),
        ] {
            let input = vec![2, amount as i32, (amount >> 32) as i32];
            let around = [
                amount.saturating_sub(1),
                amount,
                amount.saturating_add(1),
                0,
                u64::MAX,
            ];
            calls.extend(around.map(|limit| (input.clone(), limit)));
        }
    }
    assert_eq!(pair.calls(&calls), Vec::<String>::new());
}

/// First the fuel for the initial memory runs out, then the segment that does not fit traps.
#[test]
fn a_segment_that_does_not_fit_ends_the_instantiation_as_on_v1() {
    let mut traps = 0;
    for case in corpus::that_do_not_instantiate() {
        let wasm = wat::parse_str(&case.wat).unwrap();
        for fuel in [None, Some(PROFILES[0]), Some(PROFILES[2])] {
            let pair = Pair::compile(&wasm, N_DEFAULT_MAX_MEMORY_PAGES, fuel).unwrap();
            for limit in [None, Some(0), Some(1), Some(100), Some(1 << 20)] {
                let [v1, v2] = pair.instantiation(limit);
                assert_eq!(v1, v2, "{} under {limit:?}", case.name);
                traps += usize::from(v1.is_some());
            }
        }
    }
    assert!(traps > 0);
}

/// Every operator of the subset in a function of its own, after the operands it takes.
#[test]
fn every_operator_costs_what_it_does_on_v1() {
    let (i32s, i64s) = ("local.get 0 local.get 0", "local.get 1 local.get 1");
    let mut bodies: Vec<String> = [
        "nop",
        "unreachable",
        "local.get 0 drop",
        "local.get 0 local.set 0",
        "local.get 0 local.tee 0 drop",
        "local.get 1 drop",
        "local.get 1 local.set 1",
        "local.get 1 local.tee 1 drop",
        "global.get 0 drop",
        "local.get 0 global.set 0",
        "global.get 1 drop",
        "local.get 1 global.set 1",
        "i32.const 3 drop",
        "i64.const 3 drop",
        "f32.const 3 drop",
        "f64.const 3 drop",
        "local.get 0 local.get 0 local.get 0 select drop",
        "local.get 1 local.get 1 local.get 0 select drop",
        "local.get 0 local.get 0 local.get 0 select (result i32) drop",
        "block end",
        "loop end",
        "local.get 0 if end",
        "local.get 0 if else end",
        "block br 0 end",
        "block local.get 0 br_if 0 end",
        "block local.get 0 br_table 0 0 end",
        "local.get 0 return",
        "call $callee",
        "i32.const 0 call_indirect $fixed (type $callee)",
        "call $host_fuel drop",
        "memory.size drop",
        "i32.const 0 memory.grow drop",
        "local.get 0 local.get 0 local.get 0 memory.copy",
        "local.get 0 local.get 0 local.get 0 memory.fill",
        "local.get 1 i32.wrap_i64 drop",
        "local.get 0 i64.extend_i32_s drop",
        "local.get 0 i64.extend_i32_u drop",
        "local.get 1 i64.extend32_s drop",
        "local.get 0 f32.reinterpret_i32 i32.reinterpret_f32 drop",
        "local.get 1 f64.reinterpret_i64 i64.reinterpret_f64 drop",
        "f64.const 1 f32.demote_f64 drop",
        "f32.const 1 f64.promote_f32 drop",
        "local.get 0 local.get 0 local.get 0 memory.init $data",
        "data.drop $data",
        "ref.null func drop",
        "ref.func $callee drop",
        "ref.func $callee ref.is_null drop",
        "ref.null func ref.null func local.get 0 select (result funcref) drop",
        "i32.const 0 table.get $t drop",
        "i32.const 0 ref.func $callee table.set $t",
        "table.size $t drop",
        "table.size $fixed drop",
        "ref.null func local.get 0 table.grow $t drop",
        "i32.const 0 ref.null func local.get 0 table.fill $t",
        "i32.const 0 i32.const 0 local.get 0 table.copy $t $fixed",
        "i32.const 0 i32.const 0 local.get 0 table.init $t $elements",
        "elem.drop $elements",
        "i32.const 0 call_indirect $t (type $callee)",
        "local.get 1 local.get 1 i64.mul_wide_s drop drop",
        "local.get 1 local.get 1 i64.mul_wide_u drop drop",
        "local.get 1 local.get 1 local.get 1 local.get 1 i64.add128 drop drop",
        "local.get 1 local.get 1 local.get 1 local.get 1 i64.sub128 drop drop",
    ]
    .map(Into::into)
    .into();
    for (ty, operands) in [("i32", i32s), ("i64", i64s)] {
        let operand = &operands[..11];
        for op in ["eqz", "clz", "ctz", "popcnt", "extend8_s", "extend16_s"] {
            bodies.push(format!("{operand} {ty}.{op} drop"));
        }
        for op in [
            "add", "sub", "mul", "div_s", "div_u", "rem_s", "rem_u", "and", "or", "xor", "shl",
            "shr_s", "shr_u", "rotl", "rotr", "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s",
            "le_u", "ge_s", "ge_u",
        ] {
            bodies.push(format!("{operands} {ty}.{op} drop"));
        }
        for float in ["f32", "f64"] {
            for op in ["trunc", "trunc_sat"] {
                for sign in ["s", "u"] {
                    bodies.push(format!("{float}.const 1 {ty}.{op}_{float}_{sign} drop"));
                }
            }
            for sign in ["s", "u"] {
                bodies.push(format!("{operand} {float}.convert_{ty}_{sign} drop"));
            }
        }
    }
    for ty in ["f32", "f64"] {
        for op in ["abs", "neg", "ceil", "floor", "trunc", "nearest", "sqrt"] {
            bodies.push(format!("{ty}.const 1 {ty}.{op} drop"));
        }
        for op in [
            "add", "sub", "mul", "div", "min", "max", "copysign", "eq", "ne", "lt", "gt", "le",
            "ge",
        ] {
            bodies.push(format!("{ty}.const 1 {ty}.const 2 {ty}.{op} drop"));
        }
    }
    for load in [
        "i32.load",
        "i32.load8_s",
        "i32.load8_u",
        "i32.load16_s",
        "i32.load16_u",
        "i64.load",
        "i64.load8_s",
        "i64.load8_u",
        "i64.load16_s",
        "i64.load16_u",
        "i64.load32_s",
        "i64.load32_u",
        "f32.load",
        "f64.load",
    ] {
        bodies.push(format!("local.get 0 {load} drop"));
    }
    for (store, value) in [
        ("i32.store", "local.get 0"),
        ("i32.store8", "local.get 0"),
        ("i32.store16", "local.get 0"),
        ("i64.store", "local.get 1"),
        ("i64.store8", "local.get 1"),
        ("i64.store16", "local.get 1"),
        ("i64.store32", "local.get 1"),
        ("f32.store", "f32.const 1"),
        ("f64.store", "f64.const 1"),
    ] {
        bodies.push(format!("local.get 0 {value} {store}"));
    }
    let mut failures = Vec::new();
    for body in &bodies {
        let wat = format!(
            r#"(module (import "host" "fuel" (func $host_fuel (result i64)))
              (type $callee (func)) (memory 1) (data $data "ab")
              (table $fixed funcref (elem $callee)) (table $t funcref (elem $callee))
              (elem $elements func $callee)
              (global (mut i32) (i32.const 1)) (global (mut i64) (i64.const 1))
              (func $callee (type $callee))
              (func (export "main") (param i32) (result i32) (local i64)
                i64.const 7 local.set 1 {body} i32.const 5))"#
        );
        let wasm = wat::parse_str(&wat).unwrap();
        for profile in PROFILES {
            let pair = Pair::compile(&wasm, 1, Some(profile)).unwrap();
            let Found {
                differences,
                consumed,
                ..
            } = pair.run(&[vec![1]], None);
            assert!(consumed > 0, "{body}");
            failures.extend(
                differences
                    .into_iter()
                    .map(|difference| format!("{body}: {difference}")),
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
