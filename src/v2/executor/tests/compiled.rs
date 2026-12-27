//! An instance against the code that Wasmtime compiles of the same Wasm. That holds the limits of
//! the open calls with counters of its own, so a run at one of them ends alike only where both have
//! the rule right.

use super::*;
use crate::{
    wasmtime::{compile_wasmtime_module, WasmtimeExecutor, WasmtimeModule},
    CompilationConfig, TypedCaller,
};
use core::cell::Cell;

/// More than any of the programs takes.
const PLENTY: u64 = 1 << 40;

/// What the compiled code charges for: the operators and the calls of the host.
const FUEL: FuelConfig = FuelConfig {
    bulk_operations: false,
    params_and_locals: false,
    host_schedules: true,
};

/// A program for both.
struct Both {
    module: Arc<Module>,
    compiled: WasmtimeModule,
    /// Whether it has a memory, which both see then.
    has_memory: bool,
    /// The runs that ended by the other of two traps.
    other_order: Cell<usize>,
}

/// What a run left.
#[derive(Debug, PartialEq)]
struct Left {
    end: Result<Vec<i32>, TrapCode>,
    fuel: Option<u64>,
    calls: Vec<(u32, Vec<Value>)>,
    memory: Option<Vec<u8>>,
}

impl Both {
    fn new(wat: &str) -> Self {
        let has_memory = wat.contains("(memory ");
        let mut wat = wat.trim_end().to_owned();
        if has_memory && !wat.contains(r#"(export "memory")"#) {
            // the compiled code shows the memory that is exported alone
            assert_eq!(wat.pop(), Some(')'));
            wat.push_str(r#" (export "memory" (memory 0)))"#);
        }
        let wasm = wat::parse_str(&wat).unwrap();
        let linker = host::import_linker();
        let (pages, code) = (N_DEFAULT_MAX_MEMORY_PAGES, N_DEFAULT_MAX_CODE_LEN);
        let source = Source::LeftOut;
        let module = Module::compile(&wasm, "main", pages, code, &linker, Some(FUEL), source);
        let config = CompilationConfig::default_strategy_compatible()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(true)
            .with_import_linker(linker.into());
        Self {
            module: module.unwrap().module.into(),
            compiled: compile_wasmtime_module(config, &wasm).unwrap(),
            has_memory,
            other_order: Cell::new(0),
        }
    }

    /// Runs `input` on a new instance of each under `limit`: what the instance left, and the other
    /// where it is not the same.
    fn run(&self, input: &[i32], limit: u64) -> (Left, Option<Left>) {
        let instance = Instance::with_fuel_limit(
            self.module.clone(),
            Host::default(),
            |caller, id, params, results| host::handler(caller, id, params, results),
            Some(limit),
        );
        let failed = |end| Left {
            end: Err(end),
            fuel: None,
            calls: Vec::new(),
            memory: None,
        };
        let left = match instance {
            Ok(mut instance) => Left {
                end: run_v2(&mut instance, input),
                fuel: instance.fuel_remaining(),
                memory: self.has_memory.then(|| instance.memory().to_vec()),
                calls: core::mem::take(&mut instance.data_mut().calls),
            },
            Err(Error::Instantiation { code, .. }) => failed(code),
            Err(error) => panic!("{error}"),
        };
        let compiled = WasmtimeExecutor::new(
            self.compiled.clone(),
            host::import_linker().into(),
            Host::default(),
            |caller: &mut TypedCaller<'_, Host>, id, params: &[Value], results: &mut [Value]| {
                host::handler(caller, id, params, results)
            },
            Some(limit),
            None,
        );
        let mut expected = match compiled {
            Ok(mut compiled) => {
                let params: Vec<_> = input.iter().map(|&word| Value::I32(word)).collect();
                let mut out = vec![Value::I32(0); result_words(&self.module)];
                let mut end = compiled.execute("main", &params, &mut out);
                if compiled.data().halted {
                    // reported as success with zero results
                    assert_eq!(end, Ok(()));
                    end = Err(TrapCode::ExecutionHalted);
                }
                Left {
                    end: end.map(|()| out.iter().map(|word| word.i32().unwrap()).collect()),
                    fuel: compiled.remaining_fuel(),
                    memory: self.has_memory.then(|| compiled.snapshot_memory().unwrap()),
                    calls: core::mem::take(&mut compiled.data_mut().calls),
                }
            }
            Err(code) => failed(code),
        };
        // the one difference in the order of traps: with 1,024 calls open, compiled code looks at
        // the type of an entry of a table before it counts the call. No run goes on in either
        let is_order = (&left.end, &expected.end)
            == (&Err(TrapCode::StackOverflow), &Err(TrapCode::BadSignature));
        if is_order {
            self.other_order.set(self.other_order.get() + 1);
            expected.end = Err(TrapCode::StackOverflow);
        }
        let differs = left != expected;
        (left, differs.then_some(expected))
    }

    /// Runs `input` with plenty of fuel, with all that it takes, with one less and so on, up to
    /// `steps` charges back from the end, and adds what differs. Says how the first run ended.
    fn walk(
        &self,
        name: &str,
        input: &[i32],
        steps: usize,
        differences: &mut Vec<String>,
    ) -> Result<Vec<i32>, TrapCode> {
        let mut run = |limit| {
            let (left, expected) = self.run(input, limit);
            if let Some(expected) = expected {
                let brief = |left: &Left| {
                    format!(
                        "{:?}, fuel {:?}, calls {:?}",
                        left.end, left.fuel, left.calls
                    )
                };
                differences.push(format!(
                    "{name} on {input:?} with {limit}: {}; compiled: {}; memories equal: {}",
                    brief(&left),
                    brief(&expected),
                    left.memory == expected.memory
                ));
            }
            left
        };
        let first = run(PLENTY);
        // a program that sets its own limit may have more left
        let taken =
            |limit: u64, left: &Left| left.fuel.map_or(0, |fuel| limit.saturating_sub(fuel));
        let mut limit = taken(PLENTY, &first);
        run(limit);
        for _ in 0..steps {
            if limit == 0 {
                break;
            }
            // what the charges before the one that failed took
            let left = run(limit - 1);
            limit = taken(limit - 1, &left).min(limit - 1);
        }
        first.end
    }
}

fn hold(cases: &[corpus::Case], steps: usize) -> BTreeSet<String> {
    let mut differences = Vec::new();
    let mut ends = BTreeSet::new();
    for case in cases {
        let both = Both::new(&case.wat);
        for input in &case.inputs {
            let end = both.walk(&case.name, input, steps, &mut differences);
            let is_about_types =
                case.name.contains("signature") || case.name.contains("of another type");
            assert!(
                is_about_types || both.other_order.get() == 0,
                "{}",
                case.name
            );
            ends.extend(end.err().map(|code| format!("{code:?}")));
        }
    }
    let shown = differences.len().min(20);
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences[..shown].join("\n")
    );
    ends
}

/// The programs about the end of the stack, with calls of the host there, are among them.
#[test]
fn the_corpus_ends_as_compiled_code_does() {
    let ends = hold(&[corpus::cases(), corpus::host_cases()].concat(), 2);
    assert!(ends.contains("StackOverflow"), "{ends:?}");
}

#[test]
fn an_i64_operator_at_the_limits_ends_as_compiled_code_does() {
    let ends = hold(&corpus::helper_cases(), 1);
    assert!(ends.contains("StackOverflow"), "{ends:?}");
}

#[test]
fn modules_that_do_not_instantiate_fail_as_compiled_ones() {
    hold(&corpus::that_do_not_instantiate(), 0);
}

#[test]
fn generated_programs_end_as_compiled_code_does() {
    let mut differences = Vec::new();
    for seed in 0..150 {
        for program in [generate(seed), generate_with_host(seed)] {
            let both = Both::new(&program.wat);
            for input in &program.inputs[..2] {
                let _ = both.walk(&format!("seed {seed}"), input, 3, &mut differences);
            }
            assert_eq!(both.other_order.get(), 0, "seed {seed}");
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}
