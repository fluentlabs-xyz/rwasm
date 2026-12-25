//! Fuel: v2 consumes what v1 consumes, and ends as v1 does at every limit.

use super::*;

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

/// Runs `input` without a limit and then under each limit where v1 stops at another charge, from
/// the last to the first, and one below it: a run that stops has consumed what the charges before
/// the failed one took, which is the next limit. A run with more than `most` charges skips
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
    Pair::compile(wasm, page_limit, Some(PROFILES[0]), Helping::Plain).unwrap()
}

fn walk_all(wasm: &[u8], inputs: &[Vec<i32>], most: u64) -> Vec<String> {
    let mut differences = Vec::new();
    // how the helpers are treated changes no charge: one profile is enough for the other two ways
    let careful = PROFILES.map(|profile| (profile, Helping::Careful));
    let others = [Helping::Plain, Helping::Inlined].map(|helping| (PROFILES[0], helping));
    for (profile, helping) in careful.into_iter().chain(others) {
        match Pair::compile(wasm, N_DEFAULT_MAX_MEMORY_PAGES, Some(profile), helping) {
            Ok(pair) => differences.extend(
                inputs
                    .iter()
                    .flat_map(|input| walk(&pair, input, most))
                    .map(|difference| format!("{profile:?}, {helping:?}: {difference}")),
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

/// As [`generated_programs_run_as_on_v1`], with the same variables, at the limits of [`walk`] and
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

/// At `u64::MAX` v1's store saturates: a charge above what is left takes the rest.
#[test]
fn a_limit_of_the_largest_number_never_runs_out() {
    let wasm = wat::parse_str(
        r#"(module (import "host" "burn" (func $burn (param i64)))
          (func (export "main") (param i32) (result i32)
            i64.const -10 call $burn i64.const 100 call $burn local.get 0))"#,
    )
    .unwrap();
    let pair = metered(&wasm, 1);
    let input = [vec![5]];
    for limit in [None, Some(u64::MAX), Some(u64::MAX - 1)] {
        assert_eq!(pair.run(&input, limit).differences, Vec::<String>::new());
    }
    let mut instance = Instance::with_fuel_limit(
        &pair.v2,
        Host::default(),
        |caller, id, params, results| host::handler(caller, id, params, results),
        Some(u64::MAX),
    )
    .unwrap();
    assert_eq!(run_v2(&mut instance, &[5]), Ok(vec![5]));
    assert_eq!(instance.fuel_remaining(), Some(0));
    assert_eq!(instance.fuel_consumed(), u64::MAX);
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
            // the tests of a careful module cost nothing
            let pair = Pair::compile(&wasm, 1, Some(profile), Helping::Careful).unwrap();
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
