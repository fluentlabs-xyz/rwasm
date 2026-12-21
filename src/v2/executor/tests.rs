use super::*;
use crate::{
    always_failing_syscall_handler,
    v2::{
        module::{Body, Parts, Signature},
        testgen::{corpus, generate},
        Function, ValueType,
    },
    CompilationConfig, ImportLinker, StrategyDefinition, StrategyExecutor, Value,
    N_DEFAULT_MAX_MEMORY_PAGES, N_MAX_ALLOWED_MEMORY_PAGES,
};
use alloc::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet},
    string::String,
    sync::Arc,
};

/// The results of `main`, or its trap, and the memory it left.
type Outcome = (Result<Vec<i32>, TrapCode>, Vec<u8>);

fn instantiate_v1(wasm: &[u8], page_limit: u32) -> StrategyExecutor<()> {
    let config = CompilationConfig::default()
        .with_entrypoint_name("main".into())
        .with_consume_fuel(false)
        .with_max_allowed_memory_pages(page_limit);
    StrategyDefinition::new_as_rwasm(config, wasm)
        .expect("v1 compiles")
        .create_executor(
            Arc::new(ImportLinker::default()),
            (),
            always_failing_syscall_handler,
            None,
            Some(page_limit),
        )
        .expect("v1 instantiates")
}

fn run_v1(executor: &mut StrategyExecutor<()>, inputs: &[i32], results: usize) -> Outcome {
    let params: Vec<Value> = inputs.iter().map(|&x| Value::I32(x)).collect();
    let mut out = vec![Value::I32(0); results];
    let outcome = executor.execute("main", &params, &mut out);
    let results = out.iter().map(|value| value.i32().unwrap()).collect();
    (
        outcome.map(|()| results),
        executor.snapshot_memory().unwrap(),
    )
}

fn run_v2(instance: &mut Instance, inputs: &[i32]) -> Result<Vec<i32>, TrapCode> {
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
fn mutable_globals_v1(executor: &StrategyExecutor<()>, wasm: &[u8]) -> Vec<u32> {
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
/// memory and globals between runs, and describes each disagreement.
fn differences(wasm: &[u8], inputs: &[Vec<i32>], page_limit: u32) -> Vec<String> {
    let module = match Module::compile(wasm, "main", page_limit) {
        Ok(module) => module,
        Err(err) => return vec![format!("v2 does not compile it: {err}")],
    };
    let results = module.entry_function().results() as usize;
    let mut v1 = instantiate_v1(wasm, page_limit);
    let mut v2 = Instance::new(&module);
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
    }
    differences
}

#[test]
fn the_corpus_runs_as_on_v1() {
    let failures: Vec<String> = corpus::cases()
        .iter()
        .flat_map(|case| {
            let wasm = wat::parse_str(&case.wat).unwrap();
            differences(&wasm, &case.inputs, N_DEFAULT_MAX_MEMORY_PAGES)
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
        "{} of {count} generated programs differ:\n{}",
        failures.len(),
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
        GlobalSet Load MemoryCopy MemoryGrow MemorySize Move Move64 Offset Return Select Select64 \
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

fn compile(wasm: &[u8]) -> Module {
    Module::compile(wasm, "main", N_DEFAULT_MAX_MEMORY_PAGES).unwrap()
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
        let module = Module::compile(&wasm, "main", page_limit).unwrap();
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
    let module = Module::compile(&wasm, "main", above).unwrap();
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
