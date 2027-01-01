//! A run that waits for its host and goes on.

use super::*;
use crate::{SysFuncIdx, ValType};

/// The host's data, and the call that it has not answered yet.
#[derive(Default)]
pub(super) struct Waiting {
    host: Host,
    call: Option<(SysFuncIdx, Vec<Value>)>,
}

/// An instance as the functions of [`host`] see it.
struct Paused<'a>(&'a mut Instance<Waiting>);

impl StoreTr<Host> for Paused<'_> {
    fn memory_read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), TrapCode> {
        self.0.memory_read(offset, buffer)
    }

    fn memory_read_into_vec(&mut self, offset: usize, length: usize) -> Result<Vec<u8>, TrapCode> {
        self.0.memory_read_into_vec(offset, length)
    }

    fn memory_write(&mut self, offset: usize, buffer: &[u8]) -> Result<(), TrapCode> {
        self.0.memory_write(offset, buffer)
    }

    fn data_mut(&mut self) -> &mut Host {
        &mut Instance::data_mut(self.0).host
    }

    fn data(&self) -> &Host {
        &Instance::data(self.0).host
    }

    fn try_consume_fuel(&mut self, delta: u64) -> Result<(), TrapCode> {
        self.0.try_consume_fuel(delta)
    }

    fn remaining_fuel(&self) -> Option<u64> {
        self.0.remaining_fuel()
    }

    fn reset_fuel(&mut self, new_fuel_limit: u64) {
        StoreTr::reset_fuel(self.0, new_fuel_limit);
    }
}

pub(super) fn postpone(
    caller: &mut HostCaller<'_, Waiting>,
    id: SysFuncIdx,
    params: &[Value],
    _: &mut [Value],
) -> Result<(), TrapCode> {
    caller.data_mut().call = Some((id, params.to_vec()));
    Err(TrapCode::InterruptionCalled)
}

fn words(value: &Value) -> Vec<UntypedValue> {
    let (bits, is_wide) = match value {
        Value::I32(value) => (*value as u32 as u64, false),
        Value::I64(value) => (*value as u64, true),
        Value::F32(value) => (value.to_bits().into(), false),
        Value::F64(value) => (value.to_bits(), true),
        _ => unreachable!("the host has functions of numbers alone"),
    };
    let words = [bits as u32, (bits >> 32) as u32].map(UntypedValue::from_bits);
    words[..1 + usize::from(is_wide)].to_vec()
}

/// What the host does on the call that `instance` waits with.
fn answer(instance: &mut Instance<Waiting>) -> Result<Vec<UntypedValue>, TrapCode> {
    let (id, params) = instance.data_mut().call.take().expect("the run waits");
    let mut functions = host::FUNCTIONS.iter();
    let function = functions.find(|function| function.id == id).unwrap();
    let mut results: Vec<Value> = function
        .results
        .iter()
        .map(|ty| match ty {
            ValType::I32 => Value::I32(0),
            ValType::I64 => Value::I64(0),
            ValType::F32 => Value::F32(0.0.into()),
            _ => Value::F64(0.0.into()),
        })
        .collect();
    host::handler(&mut Paused(instance), id, &params, &mut results)?;
    Ok(results.iter().flat_map(words).collect())
}

/// What a run leaves.
#[derive(Debug, PartialEq)]
pub(super) struct Left {
    end: Result<Vec<i32>, TrapCode>,
    memory: Vec<u8>,
    globals: Vec<u32>,
    fuel: (u64, Option<u64>),
    calls: Vec<(SysFuncIdx, Vec<Value>)>,
}

impl Left {
    /// The fuel that is left of the limit.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(super) fn remaining(&self) -> u64 {
        self.fuel.1.expect("a limit")
    }

    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(super) fn is_end(&self) -> bool {
        self.end.is_ok()
    }
}

pub(super) fn left<T>(
    instance: &Instance<T>,
    end: Result<Vec<i32>, TrapCode>,
    host: &Host,
) -> Left {
    Left {
        end,
        memory: instance.memory().to_vec(),
        globals: instance.globals().to_vec(),
        fuel: (instance.fuel_consumed(), instance.fuel_remaining()),
        calls: host.calls.clone(),
    }
}

/// Where the pauses of a program stood.
#[derive(Default)]
struct Reached {
    pauses: usize,
    /// Those with nothing below them, of a call that was the last thing the entry function did.
    alone: usize,
    deepest: usize,
    /// How many registers the last frame that waited ended in front of.
    slots_left: Option<usize>,
}

impl Reached {
    fn observe(&mut self, instance: &Instance<Waiting>) {
        self.pauses += 1;
        self.alone += usize::from(instance.calls.is_empty());
        self.deepest = self.deepest.max(instance.calls.len());
        if let Some(caller) = instance.calls.last() {
            let function = &instance.module().functions()[caller.function as usize];
            let end = caller.frame.behind(function.registers()).bytes() / 4;
            let left = crate::v2::MAX_STACK_SLOTS - end;
            self.slots_left = Some(self.slots_left.map_or(left, |least| least.min(left)));
        }
    }
}

/// Runs `input` with a host that answers no call before it has seen the run wait, from stored bytes
/// that are gone by then.
fn run_with_pauses(
    module: &Module,
    input: &[i32],
    limit: Option<u64>,
    reached: &mut Reached,
) -> Option<Left> {
    let mut stored = Some(module.encode());
    let decoded = Module::decode(stored.as_ref().unwrap()).unwrap();
    let mut instance =
        Instance::with_fuel_limit(decoded, Waiting::default(), postpone, limit).ok()?;
    let mut out = vec![UntypedValue::default(); result_words(module)];
    let mut outcome = instance.execute(0, &untyped(input), &mut out);
    let end = loop {
        match outcome {
            Ok(Outcome::Ended) => break Ok(typed(&out)),
            Ok(Outcome::Paused) => {
                assert!(instance.is_paused());
                reached.observe(&instance);
                if let Some(mut stored) = stored.take() {
                    stored.fill(0xff);
                }
                match answer(&mut instance) {
                    Ok(returned) => outcome = instance.resume(&returned, &mut out),
                    // the host ends the run, which never goes on
                    Err(trap) => break Err(trap),
                }
            }
            Err(Error::Trap(trap)) => break Err(trap),
            Err(error) => panic!("{error}"),
        }
    };
    Some(left(&instance, end, &instance.data().host))
}

fn run_at_once(module: &Module, input: &[i32], limit: Option<u64>) -> Option<Left> {
    let handler: HostHandler<Host> =
        |caller, id, params, results| host::handler(caller, id, params, results);
    let mut instance =
        Instance::with_fuel_limit(module.clone(), Host::default(), handler, limit).ok()?;
    let end = run_v2(&mut instance, input);
    Some(left(&instance, end, instance.data()))
}

pub(super) const EVERY_CHARGE: FuelConfig = FuelConfig {
    bulk_operations: true,
    params_and_locals: true,
    host_schedules: true,
};

/// Each program with all its fuel, and with a part of what it takes, which may not do for its
/// memory.
#[test]
fn a_run_that_waits_at_every_host_call_ends_as_one_that_does_not() {
    let mut reached = Reached::default();
    let mut failures = Vec::new();
    let mut traps = BTreeSet::new();
    let mut compare = |name: &str, wasm: &[u8], inputs: &[Vec<i32>]| {
        let module = compile_with(wasm, Some(EVERY_CHARGE));
        for input in inputs {
            let whole = run_at_once(&module, input, None).unwrap();
            let limits = [None, Some(whole.fuel.0), Some(whole.fuel.0 * 2 / 3)];
            for limit in limits {
                let expected = run_at_once(&module, input, limit);
                let pauses = reached.pauses;
                let found = run_with_pauses(&module, input, limit, &mut reached);
                if reached.pauses > pauses {
                    traps.extend(found.iter().filter_map(|left| left.end.as_ref().err()));
                }
                if found != expected {
                    failures.push(format!("{name} on {input:?} under {limit:?}"));
                }
            }
        }
    };
    for case in corpus::host_cases() {
        compare(
            &case.name,
            &wat::parse_str(&case.wat).unwrap(),
            &case.inputs,
        );
    }
    for seed in 0..100 {
        let program = generate_with_host(seed);
        compare(&format!("seed {seed}"), &program.wasm, &program.inputs);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // the cases have what a pause can meet
    assert!(reached.pauses > 1000, "{} pauses", reached.pauses);
    assert!(reached.alone > 0);
    assert_eq!(reached.deepest, N_MAX_RECURSION_DEPTH);
    assert_eq!(reached.slots_left, Some(0));
    let behind = [
        TrapCode::OutOfFuel,
        TrapCode::StackOverflow,
        TrapCode::UnreachableCodeReached,
        TrapCode::ExecutionHalted,
    ];
    assert!(traps.is_superset(&behind.into()), "{traps:?}");
}

/// `main(x)` = `split(x)` summed, plus what the memory has at 8, which starts as 5.
const SPLIT: &str = r#"(module (import "host" "split" (func $split (param i64) (result i32 i64)))
  (memory 1) (data (i32.const 8) "\05")
  (func (export "main") (param i32) (result i32)
    local.get 0 i64.extend_i32_s call $split i32.wrap_i64 i32.add
    i32.const 8 i32.load i32.add))"#;

/// Every event that the state of an instance does not allow, and that it changes nothing.
#[test]
fn an_event_that_does_not_fit_the_state_changes_nothing() {
    let mut instance = Instance::with_host(compile_wat(SPLIT), Waiting::default(), postpone);
    let mut one = [UntypedValue::default()];
    let three = untyped(&[10, 20, 0]);
    assert!(matches!(
        instance.resume(&three, &mut one),
        Err(Error::NotPaused)
    ));
    let entered = instance.execute(0, &untyped(&[7]), &mut one);
    assert_eq!(entered.unwrap(), Outcome::Paused);

    let again = instance.execute(0, &untyped(&[7]), &mut one);
    assert!(matches!(again, Err(Error::Paused)));
    let (again, counts) = instance.execute_counted(0, &untyped(&[7]), &mut one);
    assert!(matches!(again, Err(Error::Paused)));
    assert_eq!(counts.instructions(), 0);
    for wrong in [&three[..2], &untyped(&[1, 2, 3, 4]), &[]] {
        let given = wrong.len();
        assert!(matches!(
            instance.resume(wrong, &mut one),
            Err(Error::HostResultCount { expected: 3, given: found }) if found == given
        ));
    }
    for wrong in [&mut [][..], &mut [UntypedValue::default(); 2]] {
        assert!(matches!(
            instance.resume(&three, wrong),
            Err(Error::ResultCount { expected: 1, .. })
        ));
    }
    assert!(instance.is_paused());

    // meanwhile the host works on the instance
    instance.memory_write(8, &[6]).unwrap();
    let mut byte = [0];
    instance.memory_read(8, &mut byte).unwrap();
    assert_eq!(byte, [6]);
    assert!(instance.memory_write(65536, &[1]).is_err());

    assert_eq!(instance.resume(&three, &mut one).unwrap(), Outcome::Ended);
    assert_eq!(typed(&one), [36]);
    assert!(!instance.is_paused());
    assert!(matches!(
        instance.resume(&three, &mut one),
        Err(Error::NotPaused)
    ));
}

/// A run that ends in a trap behind a pause leaves nothing that the next one could meet.
#[test]
fn an_instance_is_ready_after_a_trap_behind_a_pause() {
    let module = compile_wat(
        // a caller of the trapped run that is still open counts once more
        r#"(module (import "host" "tick" (func $tick (result i32)))
          (global $ended (mut i32) (i32.const 0))
          (func $inner (param i32) (result i32) call $tick local.get 0 i32.div_u)
          (func (export "main") (param i32) (result i32)
            local.get 0 call $inner
            (global.set $ended (i32.add (global.get $ended) (i32.const 1)))
            global.get $ended i32.add))"#,
    );
    let mut instance = Instance::with_host(module, Waiting::default(), postpone);
    let mut one = [UntypedValue::default()];
    for (divisor, end) in [
        (0, Err(TrapCode::IntegerDivisionByZero)),
        (4, Ok(Outcome::Ended)),
    ] {
        let entered = instance.execute(0, &untyped(&[divisor]), &mut one);
        assert_eq!(entered.unwrap(), Outcome::Paused);
        let resumed = instance.resume(&untyped(&[40]), &mut one);
        assert_eq!(
            resumed.map_err(|error| format!("{error}")),
            end.map_err(|trap| format!("{trap}"))
        );
        assert!(!instance.is_paused());
    }
    assert_eq!(typed(&one), [11]);
}
