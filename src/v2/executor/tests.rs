use super::*;
use crate::{
    v2::{
        module::{Body, Parts, Signature},
        testgen::{
            corpus, generate, generate_with_host,
            host::{self, Host},
        },
        Function, ValueType,
    },
    CompilationConfig, ImportLinker, StoreTr, StrategyDefinition, StrategyExecutor, Value,
    N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES, N_MAX_ALLOWED_MEMORY_PAGES,
};
use alloc::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet},
    string::String,
    sync::Arc,
};

/// The results of `main`, or its trap, and the memory it left.
type Outcome = (Result<Vec<i32>, TrapCode>, Vec<u8>);

fn instantiate_v1(wasm: &[u8], page_limit: u32) -> StrategyExecutor<Host> {
    let import_linker = Arc::new(host::import_linker());
    let config = CompilationConfig::default()
        .with_entrypoint_name("main".into())
        .with_consume_fuel(false)
        .with_max_allowed_memory_pages(page_limit)
        .with_import_linker(import_linker.clone());
    StrategyDefinition::new_as_rwasm(config, wasm)
        .expect("v1 compiles")
        .create_executor(
            import_linker,
            Host::default(),
            |caller, id, params, results| host::handler(caller, id, params, results),
            None,
            Some(page_limit),
        )
        .expect("v1 instantiates")
}

fn instantiate_v2(module: &Module) -> Instance<'_, Host> {
    Instance::with_host(module, Host::default(), |caller, id, params, results| {
        host::handler(caller, id, params, results)
    })
}

fn run_v1(executor: &mut StrategyExecutor<Host>, inputs: &[i32], results: usize) -> Outcome {
    let params: Vec<Value> = inputs.iter().map(|&x| Value::I32(x)).collect();
    let mut out = vec![Value::I32(0); results];
    executor.data_mut().halted = false;
    let mut outcome = executor.execute("main", &params, &mut out);
    if executor.data().halted {
        // v1 reports a halt as success with zero results
        assert_eq!(outcome, Ok(()));
        outcome = Err(TrapCode::ExecutionHalted);
    }
    let results = out.iter().map(|value| value.i32().unwrap()).collect();
    (
        outcome.map(|()| results),
        executor.snapshot_memory().unwrap(),
    )
}

fn run_v2<T>(instance: &mut Instance<'_, T>, inputs: &[i32]) -> Result<Vec<i32>, TrapCode> {
    let params: Vec<UntypedValue> = inputs.iter().map(|&x| UntypedValue::from(x)).collect();
    let results = instance.module.entry_function().results() as usize;
    let mut out = vec![UntypedValue::default(); results];
    match instance.execute(&params, &mut out) {
        Ok(()) => Ok(out.iter().map(|value| value.as_i32()).collect()),
        Err(Error::Trap(code)) => Err(code),
        Err(err) => panic!("v2 failed to run: {err}"),
    }
}

/// The words of the module's mutable globals in v1's store, in the order of v2's cells: v1 keeps
/// the high word of an i64 global `i` in word `2 * i` and its low word after it.
fn mutable_globals_v1(executor: &StrategyExecutor<Host>, wasm: &[u8]) -> Vec<u32> {
    let StrategyExecutor::Rwasm { store, .. } = executor else {
        unreachable!("the tests run v1 on the rWasm VM");
    };
    let mut words = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        let wasmparser::Payload::GlobalSection(section) = payload.unwrap() else {
            continue;
        };
        for (i, global) in section.into_iter().enumerate() {
            let ty = global.unwrap().ty;
            let word = i as u32 * 2;
            match ty.content_type {
                _ if !ty.mutable => {}
                wasmparser::ValType::I64 => {
                    words.extend([word + 1, word].map(|word| store.global_word_bits(word)))
                }
                _ => words.push(store.global_word_bits(word)),
            }
        }
    }
    words
}

/// Runs `wasm` on every input in turn, on one instance of v1 and one of v2 that keep their
/// memory, globals and log of host calls between runs, and describes each disagreement.
fn differences(wasm: &[u8], inputs: &[Vec<i32>], page_limit: u32) -> Vec<String> {
    let module = match Module::compile(
        wasm,
        "main",
        page_limit,
        N_DEFAULT_MAX_CODE_LEN,
        &host::import_linker(),
        None,
    ) {
        Ok(module) => module,
        Err(err) => return vec![format!("v2 does not compile it: {err}")],
    };
    let results = module.entry_function().results() as usize;
    let mut v1 = instantiate_v1(wasm, page_limit);
    let mut v2 = instantiate_v2(&module);
    let mut differences = Vec::new();
    for input in inputs {
        let (expected, memory) = run_v1(&mut v1, input, results);
        let result = run_v2(&mut v2, input);
        if result != expected {
            differences.push(format!("on {input:?}: v1 {expected:?}, v2 {result:?}"));
        }
        if v2.memory() != memory {
            let at = memory.iter().zip(v2.memory()).position(|(a, b)| a != b);
            differences.push(format!(
                "on {input:?}: memories of {} and {} bytes differ at {at:?}",
                memory.len(),
                v2.memory().len()
            ));
        }
        let globals = mutable_globals_v1(&v1, wasm);
        if v2.globals() != globals {
            differences.push(format!(
                "on {input:?}: v1 left the globals {globals:?}, v2 {:?}",
                v2.globals()
            ));
        }
        let (expected, calls) = (&v1.data().calls, &v2.data().calls);
        if calls != expected {
            differences.push(format!(
                "on {input:?}: the host saw {expected:?} from v1, {calls:?} from v2"
            ));
        }
    }
    differences
}

#[test]
fn the_corpus_runs_as_on_v1() {
    let failures: Vec<String> = [corpus::cases(), corpus::host_cases()]
        .iter()
        .flatten()
        .flat_map(|case| {
            let wasm = wat::parse_str(&case.wat).unwrap();
            differences(&wasm, &case.inputs, N_DEFAULT_MAX_MEMORY_PAGES)
                .into_iter()
                .map(move |difference| format!("{}: {difference}", case.name))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Runs generated programs from `RWASM_V2_TESTGEN_SEED` (default 0) on, for as many seeds as
/// `RWASM_V2_TESTGEN_CASES` says (default 300) one without and one with a host, and reports every
/// one v2 does not run as v1.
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
    for program in
        (first..first + count).flat_map(|seed| [generate(seed), generate_with_host(seed)])
    {
        let seed = program.seed;
        let differences = differences(&program.wasm, &program.inputs, N_DEFAULT_MAX_MEMORY_PAGES);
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
        "{} of {} generated programs differ:\n{}",
        failures.len(),
        2 * count,
        failures.join("\n\n")
    );
}

/// The fixed sample reaches every instruction family, back edges and early returns, and holds
/// runs that return as well as runs that end in each trap, except the two rare ones: the overflow
/// of a division and of the call depth.
#[test]
fn generated_programs_reach_every_instruction_family_and_trap() {
    let mut families = BTreeSet::new();
    let mut shapes = BTreeSet::new();
    let mut traps = BTreeMap::new();
    let mut runs = 0;
    for seed in 0..300 {
        let program = generate(seed);
        let module = compile(&program.wasm);
        for code in module.functions().iter().map(Function::code) {
            for (pc, instruction) in code.iter().enumerate() {
                let family = format!("{:?}", instruction.family());
                families.insert(family.split(' ').next().unwrap().to_owned());
                if instruction.target().is_some_and(|to| to as usize <= pc) {
                    shapes.insert("back edge");
                }
                if matches!(instruction, Instruction::Return { .. }) && pc + 1 < code.len() {
                    shapes.insert("early return");
                }
            }
        }
        let mut instance = Instance::new(&module);
        for input in &program.inputs {
            runs += 1;
            if let Err(code) = run_v2(&mut instance, input) {
                *traps.entry(code as u8).or_insert(0) += 1;
            }
        }
    }
    let expected =
        "Binary Binary64 Br BrCmp BrEqz BrNez BrTable Call CallIndirect Const GlobalGet \
        GlobalSet Load MemoryCopy MemoryFill MemoryGrow MemorySize Move Move64 Offset Return Select Select64 \
        Store Trap Unary Unary64";
    assert_eq!(
        families.into_iter().collect::<Vec<_>>(),
        expected.split(' ').collect::<Vec<_>>()
    );
    assert_eq!(shapes.len(), 2, "{shapes:?}");
    assert_eq!(
        traps.keys().copied().collect::<Vec<_>>(),
        [
            TrapCode::UnreachableCodeReached,
            TrapCode::MemoryOutOfBounds,
            TrapCode::TableOutOfBounds,
            TrapCode::IndirectCallToNull,
            TrapCode::IntegerDivisionByZero,
            TrapCode::BadSignature,
        ]
        .map(|code| code as u8)
    );
    let trapped: i32 = traps.values().sum();
    assert!(trapped < runs / 2, "{trapped} of {runs} runs trapped");
}

/// The fixed sample calls every function of the host, in more runs that return than ones that
/// end in an error, and ends some with the host's.
#[test]
fn generated_programs_call_every_host_function() {
    let mut called = BTreeSet::new();
    let mut traps = BTreeSet::new();
    let mut trapped = 0;
    let mut runs = 0;
    for seed in 0..300 {
        let program = generate_with_host(seed);
        let module = compile(&program.wasm);
        let mut instance = instantiate_v2(&module);
        for input in &program.inputs {
            runs += 1;
            if let Err(code) = run_v2(&mut instance, input) {
                trapped += 1;
                traps.insert(code);
            }
        }
        called.extend(instance.data().calls.iter().map(|(id, _)| *id));
    }
    assert_eq!(
        called.into_iter().collect::<Vec<_>>(),
        host::FUNCTIONS.map(|function| function.id)
    );
    // no instruction of a generated program ends a run with these
    let of_the_host = [
        TrapCode::OutOfFuel,
        TrapCode::IllegalOpcode,
        TrapCode::ExecutionHalted,
    ];
    assert!(traps.is_superset(&of_the_host.into()), "{traps:?}");
    assert!(trapped < runs / 2, "{trapped} of {runs} runs trapped");
}

fn compile(wasm: &[u8]) -> Module {
    Module::compile(
        wasm,
        "main",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &host::import_linker(),
        None,
    )
    .unwrap()
}

fn compile_wat(wat: &str) -> Module {
    compile(&wat::parse_str(wat).unwrap())
}

#[test]
fn every_run_starts_with_a_zeroed_entry_frame() {
    // returns r1 before anything writes it, and leaves its param there
    let module = Module::from_parts(Parts {
        signatures: vec![Signature::new(vec![ValueType::I32], vec![ValueType::I32])],
        functions: vec![Body {
            signature: 0,
            locals: 0,
            registers: 3,
            code: vec![
                Instruction::Move { dst: 2, src: 1 },
                Instruction::Move { dst: 1, src: 0 },
                Instruction::Return { base: 2, count: 1 },
            ],
        }],
        ..Parts::default()
    })
    .unwrap();
    let mut instance = Instance::new(&module);
    assert_eq!(run_v2(&mut instance, &[7]), Ok(vec![0]));
    assert_eq!(run_v2(&mut instance, &[8]), Ok(vec![0]));
}

#[test]
fn a_signature_mismatch_fails_before_running() {
    let fib = compile_wat(corpus::FIB);
    let mut instance = Instance::new(&fib);
    let mut one = [UntypedValue::default()];
    assert!(matches!(
        instance.execute(&[], &mut one),
        Err(Error::ParamCount {
            expected: 1,
            given: 0
        })
    ));
    assert!(matches!(
        instance.execute(&[UntypedValue::from(3)], &mut []),
        Err(Error::ResultCount {
            expected: 1,
            given: 0
        })
    ));
}

/// The bound is the smaller of the declared maximum and the compiler's limit; `memory.grow` by
/// one page at a time finds it.
#[test]
fn memory_grows_to_the_compilers_limit_as_on_v1() {
    for (memory, page_limit, pages) in [("1", 3, 3), ("1 8", 3, 3), ("1 2", 3, 2), ("3", 3, 3)] {
        let wasm = wat::parse_str(format!(
            r#"(module (memory {memory}) (func (export "main") (param i32) (result i32)
                local.get 0 memory.grow drop memory.size))"#
        ))
        .unwrap();
        let inputs = [vec![1], vec![3], vec![1], vec![1], vec![-1], vec![0]];
        assert_eq!(
            differences(&wasm, &inputs, page_limit),
            Vec::<String>::new(),
            "(memory {memory}) under {page_limit}"
        );
        let module = Module::compile(
            &wasm,
            "main",
            page_limit,
            N_DEFAULT_MAX_CODE_LEN,
            &ImportLinker::default(),
            None,
        )
        .unwrap();
        let mut instance = Instance::new(&module);
        let grown = inputs.map(|input| run_v2(&mut instance, &input));
        assert_eq!(grown.last(), Some(&Ok(vec![pages])));
    }
}

#[test]
fn no_limit_lets_a_memory_pass_v1s_cap() {
    let wasm = wat::parse_str(
        r#"(module (memory 0) (func (export "main") (param i32) (result i32)
            local.get 0 memory.grow))"#,
    )
    .unwrap();
    let above = N_MAX_ALLOWED_MEMORY_PAGES + 1;
    let inputs = [vec![above as i32], vec![1]];
    assert_eq!(differences(&wasm, &inputs, above), Vec::<String>::new());
    let module = Module::compile(
        &wasm,
        "main",
        above,
        N_DEFAULT_MAX_CODE_LEN,
        &ImportLinker::default(),
        None,
    )
    .unwrap();
    assert_eq!(module.memory().page_limit, N_MAX_ALLOWED_MEMORY_PAGES);
}

#[test]
fn a_counted_run_counts_executed_instructions_and_function_entries() {
    let module = compile_wat(
        r#"(module (memory 2) (table 2 funcref) (elem (i32.const 0) $load $trap)
          (func $load (param i32) (result i32) local.get 0 i32.load offset=65536)
          (func $trap (param i32) (result i32) unreachable)
          (func (export "main") (param i32 i32) (result i32)
            loop
              local.get 1 call $load drop
              local.get 0 i32.const 1 i32.sub local.tee 0 br_if 0
            end
            block block local.get 1 br_table 0 1 end end
            local.get 1 local.get 1 call_indirect (param i32) (result i32)))"#,
    );
    let run = |params: [i32; 2]| {
        let mut out = [UntypedValue::default()];
        let (result, counts) =
            Instance::new(&module).execute_counted(&params.map(UntypedValue::from), &mut out);
        (result.map_err(|err| format!("{err}")), counts)
    };
    // `$load`: the long load, its `Offset`, `Return`; `main` per iteration: `Move`, `Call`,
    // `I32AddImm`, `BrNez`; after the loop `BrTable`, one of its `Br`s, `Move`, `CallIndirect`,
    // `Return`
    assert_eq!(
        run([3, 0]),
        (
            Ok(()),
            Counts {
                executed: vec![vec![4, 0, 4], vec![0], vec![3, 3, 3, 3, 1, 1, 0, 1, 1, 1]],
                entries: vec![4, 0, 1]
            }
        )
    );
    assert_eq!(
        run([1, 1]),
        (
            Err("unreachable code reached".into()),
            Counts {
                executed: vec![vec![1, 0, 1], vec![1], vec![1, 1, 1, 1, 1, 0, 1, 1, 1, 0]],
                entries: vec![1, 1, 1]
            }
        )
    );
}

#[test]
fn a_host_call_counts_as_one_instruction_whether_it_fails_or_not() {
    let module = compile_wat(
        r#"(module (import "host" "fail" (func $fail (param i32) (result i32)))
          (func (export "main") (param i32) (result i32) local.get 0 call $fail))"#,
    );
    let run = |code: i32| {
        let mut instance = instantiate_v2(&module);
        let mut out = [UntypedValue::default()];
        let (result, counts) = instance.execute_counted(&[code.into()], &mut out);
        (result.map_err(|err| format!("{err}")), counts)
    };
    // `Move`, `CallHost`, `Return`
    let counts = |executed: [u64; 3]| Counts {
        executed: vec![executed.to_vec()],
        entries: vec![1],
    };
    assert_eq!(run(300), (Ok(()), counts([1, 1, 1])));
    assert_eq!(
        run(TrapCode::ExecutionHalted as i32),
        (Err("execution halted".into()), counts([1, 1, 0]))
    );
}

/// One past the bound the host is not called at all: v1 traps on the call of the import's own
/// function.
#[test]
fn the_host_is_not_called_past_the_depth_bound() {
    let module = compile_wat(
        r#"(module (import "host" "tick" (func $tick (result i32)))
          (func $down (param i32) (result i32)
            local.get 0 i32.eqz if call $tick return end
            local.get 0 i32.const 1 i32.sub call $down)
          (func (export "main") (param i32) (result i32) local.get 0 call $down))"#,
    );
    let run = |depth| {
        let mut instance = instantiate_v2(&module);
        (run_v2(&mut instance, &[depth]), instance.data().calls.len())
    };
    let bound = N_MAX_RECURSION_DEPTH as i32;
    // `$down` is active `depth + 1` times when it reaches the host
    assert_eq!(run(bound - 2), (Ok(vec![1]), 1));
    assert_eq!(run(bound - 1), (Err(TrapCode::StackOverflow), 0));
}

#[test]
fn a_host_result_of_another_type_ends_the_run() {
    let module = compile_wat(
        r#"(module (import "host" "split" (func $split (param i64) (result i32 i64)))
          (func (export "main") (result i32) i64.const 7 call $split drop))"#,
    );
    let run =
        |handler: HostHandler<()>| run_v2(&mut Instance::with_host(&module, (), handler), &[]);
    assert_eq!(run(|_, _, _, _| Ok(())), Ok(vec![0]));
    let mistyped = run(|_, _, _, results| {
        results[1] = Value::I32(1);
        Ok(())
    });
    assert_eq!(mistyped, Err(TrapCode::BadSignature));
}

#[test]
fn a_host_call_without_a_host_traps() {
    let module = compile_wat(
        r#"(module (import "host" "tick" (func $tick (result i32)))
          (func (export "main") (param i32) (result i32)
            local.get 0 if call $tick return end i32.const 5))"#,
    );
    let mut instance = Instance::new(&module);
    assert_eq!(run_v2(&mut instance, &[0]), Ok(vec![5]));
    assert_eq!(
        run_v2(&mut instance, &[1]),
        Err(TrapCode::UnknownExternalFunction)
    );
}
