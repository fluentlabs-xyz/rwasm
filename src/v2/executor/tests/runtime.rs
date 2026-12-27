//! A module that charges for itself and is entered again and again: its code pays nothing, a host
//! call takes the fuel, and what it keeps between calls is its memory and its globals.

use super::*;

/// Adds its first param to a global and to a word of memory, burns the i64 that its two others
/// make, and ends by the parity of the sum so far: its value, or a trap.
const RUNTIME: &str = r#"(module
  (import "host" "burn" (func $burn (param i64)))
  (memory 1)
  (global $sum (mut i32) (i32.const 5))
  (func (export "main") (param $add i32) (param $low i32) (param $high i32) (result i32)
    (local $new i32)
    (global.set $sum (i32.add (global.get $sum) (local.get $add)))
    (i32.store (i32.const 65532) (i32.add (i32.load (i32.const 65532)) (local.get $add)))
    (call $burn (i64.or
      (i64.extend_i32_u (local.get $low))
      (i64.shl (i64.extend_i32_u (local.get $high)) (i64.const 32))))
    (if (i32.and (global.get $sum) (i32.const 1)) (then unreachable))
    (i32.add (global.get $sum) (local.get $new))))"#;

fn runtime() -> Instance<Host> {
    hosted(&compile_wat(RUNTIME))
}

/// Enters `instance` with a fuel limit of its own and a new host.
fn enter(instance: &mut Instance<Host>, input: &[i32], limit: u64) -> Result<Vec<i32>, TrapCode> {
    *instance.data_mut() = Host::default();
    Instance::reset_fuel(instance, limit);
    let end = run_v2(instance, input);
    assert_eq!(instance.data().calls.len(), 1);
    end
}

#[test]
fn a_later_call_keeps_memory_and_globals_and_has_its_own_fuel_and_host() {
    let mut instance = runtime();
    let ends = [
        ([1, 10, 0], 100),
        ([1, 0, 0], 7),
        ([1, 7, 0], 7),
        ([2, 8, 0], 7),
        ([2, 3, 0], 50),
    ]
    .map(|(input, limit)| {
        let end = enter(&mut instance, &input, limit);
        let word = u32::from_le_bytes(instance.memory()[65532..].try_into().unwrap());
        let (consumed, left) = (instance.fuel_consumed(), instance.fuel_remaining());
        (end, word, instance.globals()[0], consumed, left)
    });
    let trap = TrapCode::UnreachableCodeReached;
    assert_eq!(
        ends,
        [
            (Ok(vec![6]), 1, 6, 10, Some(90)),
            (Err(trap), 2, 7, 0, Some(7)),
            (Ok(vec![8]), 3, 8, 7, Some(0)),
            // the charge above what is left takes nothing, and what ran before it stays
            (Err(TrapCode::OutOfFuel), 5, 10, 0, Some(7)),
            (Ok(vec![12]), 7, 12, 3, Some(47)),
        ]
    );
}

#[test]
fn a_host_charge_takes_any_amount_up_to_what_is_left() {
    let mut instance = runtime();
    let amounts = [
        0,
        1,
        (1 << 31) - 1,
        1 << 31,
        (1 << 32) - 1,
        1 << 32,
        (1 << 32) + 1,
        (1 << 63) - 1,
        1 << 63,
        (1 << 63) + 1,
        u64::MAX - 1,
        u64::MAX,
    ];
    let mut entries = Vec::new();
    for amount in amounts {
        let input = [2, amount as i32, (amount >> 32) as i32];
        let limits = [
            amount.checked_sub(1),
            Some(amount),
            amount.checked_add(1),
            Some(0),
            Some(u64::MAX - 1),
        ];
        entries.extend(limits.into_iter().flatten().map(|limit| (input, limit)));
    }
    // an even addend keeps the sum odd, so make it even first
    entries.insert(0, ([1, 0, 0], 0));
    for (input, limit) in &entries {
        let end = enter(&mut instance, input, *limit);
        let amount = u64::from(input[1] as u32) | u64::from(input[2] as u32) << 32;
        // a limit of the largest number never runs out, which none of these is
        let taken = amount <= *limit;
        assert_eq!(end.is_ok(), taken, "{input:?} under {limit}");
        let consumed = if taken { amount } else { 0 };
        assert_eq!(
            instance.fuel_consumed(),
            consumed,
            "{input:?} under {limit}"
        );
    }
}

/// At a limit of the largest number a charge above what is left takes the rest.
#[test]
fn a_limit_of_the_largest_number_never_runs_out() {
    let module = compile_wat(
        r#"(module (import "host" "burn" (func $burn (param i64)))
          (func (export "main") (param i32) (result i32)
            i64.const -10 call $burn i64.const 100 call $burn local.get 0))"#,
    );
    let run = |limit| {
        let mut instance = hosted(&module);
        Instance::reset_fuel(&mut instance, limit);
        let end = run_v2(&mut instance, &[5]);
        (end, instance.fuel_remaining(), instance.fuel_consumed())
    };
    assert_eq!(run(u64::MAX), (Ok(vec![5]), Some(0), u64::MAX));
    let out_of_fuel = Err(TrapCode::OutOfFuel);
    assert_eq!(run(u64::MAX - 1), (out_of_fuel, Some(8), u64::MAX - 9));
}

/// Two gibibytes, of which nothing but the last byte of each size is touched.
#[test]
fn growth_ends_at_the_page_limit() {
    let limit = crate::N_MAX_ALLOWED_MEMORY_PAGES;
    let wasm = wat::parse_str(
        r#"(module (memory 1)
          (func (export "main") (param $delta i32) (result i32) (local $old i32)
            (local.set $old (memory.grow (local.get $delta)))
            (i32.store8
              (i32.sub (i32.mul (memory.size) (i32.const 65536)) (i32.const 1)) (i32.const 7))
            (local.get $old)))"#,
    )
    .unwrap();
    let linker = ImportLinker::default();
    let compiled = Module::compile(&wasm, "main", limit, 99, &linker, None, Source::LeftOut);
    let mut instance = Instance::new(compiled.unwrap().module);
    let deltas = [
        limit as i32,
        1022,
        1,
        limit as i32 - 1024,
        1,
        0,
        -1,
        i32::MIN,
    ];
    let expected = [-1, 1, 1023, 1024, -1, limit as i32, -1, -1];

    let grown = deltas.map(|delta| run_v2(&mut instance, &[delta]).unwrap()[0]);
    assert_eq!(grown, expected);
    assert_eq!(instance.memory().len(), limit as usize * 65_536);
}
