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

fn runtime() -> Pair {
    Pair::compile(&wat::parse_str(RUNTIME).unwrap(), 1, None, Helping::Plain).unwrap()
}

/// What one call leaves: its end, the memory, the globals, the fuel consumed and left and the
/// calls the host saw.
type Left = (
    Outcome,
    Vec<u32>,
    u64,
    Option<u64>,
    Vec<(crate::SysFuncIdx, Vec<Value>)>,
);

/// Enters one instance of v1 and one of v2 for each call, with its own fuel limit and a new host.
fn calls(pair: &Pair, calls: &[([i32; 3], u64)]) -> Vec<(Left, Left)> {
    let mut v1 = pair.instantiate_v1(Some(0)).unwrap();
    let mut v2 = instantiate_v2(&pair.v2);
    calls
        .iter()
        .map(|(input, limit)| {
            *v1.data_mut() = Host::default();
            v1.reset_fuel(*limit);
            let end = run_v1(&mut v1, input, 1);
            let expected = (
                end,
                mutable_globals_v1(&v1, &pair.wasm),
                fuel_consumed_v1(&v1),
                v1.remaining_fuel(),
                v1.data().calls.clone(),
            );
            *v2.data_mut() = Host::default();
            v2.reset_fuel(*limit);
            let result = run_v2(&mut v2, input);
            let found = (
                (result, v2.memory().to_vec()),
                v2.globals().to_vec(),
                v2.fuel_consumed(),
                v2.fuel_remaining(),
                v2.data().calls.clone(),
            );
            (expected, found)
        })
        .collect()
}

#[test]
fn a_later_call_keeps_memory_and_globals_and_has_its_own_fuel_and_host() {
    let pair = runtime();
    let left = calls(
        &pair,
        &[
            ([1, 10, 0], 100),
            ([1, 0, 0], 7),
            ([1, 7, 0], 7),
            ([2, 8, 0], 7),
            ([2, 3, 0], 50),
        ],
    );
    for (call, (expected, found)) in left.iter().enumerate() {
        assert_eq!(found, expected, "call {call}");
    }
    let ends: Vec<_> = left
        .iter()
        .map(
            |(_, ((result, memory), globals, consumed, remaining, host))| {
                assert_eq!(host.len(), 1);
                let word = u32::from_le_bytes(memory[65532..].try_into().unwrap());
                (result.clone(), word, globals[0], *consumed, *remaining)
            },
        )
        .collect();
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
fn a_host_charge_takes_any_amount_up_to_what_is_left_as_on_v1() {
    let pair = runtime();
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
    for ((expected, found), (input, limit)) in calls(&pair, &entries).iter().zip(&entries).skip(1) {
        assert_eq!(found, expected, "{input:?} under {limit}");
        let amount = u64::from(input[1] as u32) | u64::from(input[2] as u32) << 32;
        let taken = amount <= *limit || *limit == u64::MAX;
        assert_eq!(found.0 .0.is_ok(), taken, "{input:?} under {limit}");
        let consumed = if taken { amount } else { 0 };
        assert_eq!(found.2, consumed, "{input:?} under {limit}");
    }
}

/// Two gibibytes on each VM, one after the other. The memories stay untouched, but for the last
/// byte of each.
#[test]
fn growth_ends_at_the_page_limit_as_on_v1() {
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
    let pair = Pair::compile(&wasm, limit, None, Helping::Plain).unwrap();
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

    let mut v1 = pair.instantiate_v1(None).unwrap();
    let on_v1 = deltas.map(|delta| {
        let mut out = [Value::I32(0)];
        v1.execute("main", &[Value::I32(delta)], &mut out).unwrap();
        out[0].i32().unwrap()
    });
    drop(v1);
    assert_eq!(on_v1, expected);

    let mut v2 = instantiate_v2(&pair.v2);
    let on_v2 = deltas.map(|delta| run_v2(&mut v2, &[delta]).unwrap()[0]);
    assert_eq!(on_v2, expected);
    assert_eq!(v2.memory().len(), limit as usize * 65_536);
}
