use super::*;
use crate::{
    v2::{
        testgen::{corpus, generate},
        Function,
    },
    CompilationConfig, StrategyDefinition, TrapCode, Value,
};
use alloc::{string::String, vec, vec::Vec};

type Outcome = Result<Vec<i32>, TrapCode>;

fn run_v1(wasm: &[u8], inputs: &[i32], results: usize) -> Outcome {
    let config = CompilationConfig::default()
        .with_entrypoint_name("main".into())
        .with_consume_fuel(false);
    let definition = StrategyDefinition::new_as_rwasm(config, wasm).expect("v1 compiles");
    let mut executor = definition.default_executor().expect("v1 instantiates");
    let params: Vec<Value> = inputs.iter().map(|&x| Value::I32(x)).collect();
    let mut out = vec![Value::I32(0); results];
    executor.execute("main", &params, &mut out)?;
    Ok(out.iter().map(|value| value.i32().unwrap()).collect())
}

fn run_v2(executor: &mut Executor, module: &Module, inputs: &[i32]) -> Outcome {
    let params: Vec<UntypedValue> = inputs.iter().map(|&x| UntypedValue::from(x)).collect();
    let mut out = vec![UntypedValue::default(); module.entry_function().results() as usize];
    match executor.execute(module, &params, &mut out) {
        Ok(()) => Ok(out.iter().map(|value| value.as_i32()).collect()),
        Err(Error::Trap(code)) => Err(code),
        Err(err) => panic!("v2 failed to run: {err}"),
    }
}

/// Runs `wasm` on every input under v1 and v2 and describes each disagreement.
fn differences(wasm: &[u8], inputs: &[Vec<i32>]) -> Vec<String> {
    let module = match Module::compile(wasm, "main") {
        Ok(module) => module,
        Err(err) => return vec![format!("v2 does not compile it: {err}")],
    };
    let results = module.entry_function().results() as usize;
    let mut executor = Executor::new();
    inputs
        .iter()
        .filter_map(|input| {
            let v1 = run_v1(wasm, input, results);
            let v2 = run_v2(&mut executor, &module, input);
            (v1 != v2).then(|| format!("on {input:?}: v1 {v1:?}, v2 {v2:?}"))
        })
        .collect()
}

#[test]
fn the_corpus_runs_as_on_v1() {
    let failures: Vec<String> = corpus::cases()
        .iter()
        .flat_map(|case| {
            let wasm = wat::parse_str(&case.wat).unwrap();
            differences(&wasm, &case.inputs)
                .into_iter()
                .map(move |difference| format!("{}: {difference}", case.name))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Runs generated programs from `RWASM_V2_TESTGEN_SEED` (default 0) on, as many as
/// `RWASM_V2_TESTGEN_CASES` says (default 300), and reports every one v2 does not run as v1.
#[test]
fn generated_programs_run_as_on_v1() {
    let env = |name: &str, default: u64| {
        std::env::var(name)
            .map(|value| value.parse().expect("a number"))
            .unwrap_or(default)
    };
    let first = env("RWASM_V2_TESTGEN_SEED", 0);
    let count = env("RWASM_V2_TESTGEN_CASES", 300);
    let mut failures = Vec::new();
    for seed in first..first + count {
        let program = generate(seed);
        let differences = differences(&program.wasm, &program.inputs);
        if !differences.is_empty() {
            failures.push(format!(
                "seed {seed}: {}\n{}",
                differences.join("; "),
                program.wat
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {count} generated programs differ:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

/// The fixed sample reaches the code shapes the generator exists for, and runs that trap as
/// well as runs that return.
#[test]
fn generated_programs_reach_tables_selects_loops_returns_and_traps() {
    let mut seen = [false; 4];
    let mut traps = 0;
    let mut runs = 0;
    let mut executor = Executor::new();
    for seed in 0..300 {
        let program = generate(seed);
        let module = Module::compile(&program.wasm, "main").unwrap();
        let code = module.entry_function().code();
        for (pc, instruction) in code.iter().enumerate() {
            seen[0] |= matches!(instruction, Instruction::BrTable { .. });
            seen[1] |= matches!(instruction, Instruction::Select { .. });
            seen[2] |= instruction
                .target()
                .is_some_and(|target| target as usize <= pc);
            seen[3] |= matches!(instruction, Instruction::Return { .. }) && pc + 1 < code.len();
        }
        for input in &program.inputs {
            runs += 1;
            traps += run_v2(&mut executor, &module, input).is_err() as usize;
        }
    }
    assert_eq!(seen, [true; 4], "br_table, select, back edge, early return");
    assert!(
        0 < traps && traps < runs / 2,
        "{traps} of {runs} runs trapped"
    );
}

#[test]
fn a_reused_executor_gives_each_run_its_own_result() {
    let fib = Module::compile(&wat::parse_str(corpus::FIB).unwrap(), "main").unwrap();
    let constant = Module::compile(
        &wat::parse_str(r#"(module (func (export "main") (result i32) i32.const 5))"#).unwrap(),
        "main",
    )
    .unwrap();
    // reads r0 before anything writes it
    let unwritten = Module::from_parts(
        0,
        vec![Function::new(
            0,
            1,
            0,
            1,
            vec![Instruction::Return { base: 0, count: 1 }],
        )],
    )
    .unwrap();
    let unwritten = Module::decode(&unwritten.encode()).unwrap();
    let mut executor = Executor::new();
    assert_eq!(run_v2(&mut executor, &fib, &[10]), Ok(vec![55]));
    assert_eq!(run_v2(&mut executor, &constant, &[]), Ok(vec![5]));
    assert_eq!(run_v2(&mut executor, &unwritten, &[]), Ok(vec![0]));
    assert_eq!(run_v2(&mut executor, &fib, &[20]), Ok(vec![6765]));
    assert_eq!(run_v2(&mut executor, &unwritten, &[]), Ok(vec![0]));
    assert_eq!(run_v2(&mut executor, &fib, &[10]), Ok(vec![55]));
}

#[test]
fn a_signature_mismatch_fails_before_running() {
    let fib = Module::compile(&wat::parse_str(corpus::FIB).unwrap(), "main").unwrap();
    let mut executor = Executor::new();
    let mut one = [UntypedValue::default()];
    assert!(matches!(
        executor.execute(&fib, &[], &mut one),
        Err(Error::ParamCount {
            expected: 1,
            given: 0
        })
    ));
    assert!(matches!(
        executor.execute(&fib, &[UntypedValue::from(3)], &mut []),
        Err(Error::ResultCount {
            expected: 1,
            given: 0
        })
    ));
}
