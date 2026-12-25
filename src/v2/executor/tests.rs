mod accesses;
mod fuel;
mod runtime;
mod tables;

use super::*;
use crate::{
    v2::{
        module::{Body, Parts, Signature},
        testgen::{
            compile_inlined, corpus, generate, generate_with_host,
            host::{self, Host},
        },
        FuelConfig, Function, Helpers, WasmType,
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

/// How the two versions treat the helpers that v1 calls for i64 operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Helping {
    /// v1 calls them, and v2 ends where one might not fit.
    Plain,
    /// v1 calls them, and v2 tests for each.
    Careful,
    /// v1 has them in its functions.
    Inlined,
}

const HELPING: [Helping; 3] = [Helping::Plain, Helping::Careful, Helping::Inlined];

/// What a [`Pair`] found.
#[derive(Default)]
struct Found {
    differences: Vec<String>,
    /// The fuel v1 consumed.
    consumed: u64,
    /// Whether v2 ended without an outcome.
    needs_care: bool,
}

/// A program compiled for v1 and for v2 with the same charges.
struct Pair {
    wasm: Vec<u8>,
    page_limit: u32,
    helping: Helping,
    v1: StrategyDefinition,
    v2: Module,
}

impl Pair {
    fn compile(
        wasm: &[u8],
        page_limit: u32,
        fuel: Option<FuelConfig>,
        helping: Helping,
    ) -> Result<Self, Error> {
        let further = fuel.unwrap_or_default();
        let config = CompilationConfig::default()
            .with_entrypoint_name("main".into())
            .with_consume_fuel(fuel.is_some())
            .with_consume_fuel_for_bulk_ops(further.bulk_operations)
            .with_consume_fuel_for_params_and_locals(further.params_and_locals)
            .with_builtins_consume_fuel(further.host_schedules)
            .with_max_allowed_memory_pages(page_limit)
            .with_code_snippets(helping != Helping::Inlined)
            .with_import_linker(Arc::new(host::import_linker()));
        let limit = N_DEFAULT_MAX_CODE_LEN;
        let linker = host::import_linker();
        let v2 = |care| Module::compile(wasm, "main", page_limit, limit, &linker, fuel, care);
        Ok(Self {
            wasm: wasm.to_vec(),
            page_limit,
            helping,
            v1: StrategyDefinition::new_as_rwasm(config, wasm).expect("v1 compiles"),
            v2: match helping {
                Helping::Plain => v2(Care::Plain),
                Helping::Careful => v2(Care::Careful),
                Helping::Inlined => compile_inlined(wasm, "main", page_limit, limit, &linker, fuel),
            }?,
        })
    }

    fn instantiate_v1(&self, fuel_limit: Option<u64>) -> Result<StrategyExecutor<Host>, TrapCode> {
        self.v1.create_executor(
            Arc::new(host::import_linker()),
            Host::default(),
            |caller, id, params, results| host::handler(caller, id, params, results),
            fuel_limit,
            Some(self.page_limit),
        )
    }

    /// Runs the program on every input in turn, on one instance of v1 and one of v2 that keep
    /// their memory, globals, fuel and log of host calls between runs, and describes each
    /// disagreement. A plain module's run without an outcome is the last.
    fn run(&self, inputs: &[Vec<i32>], fuel_limit: Option<u64>) -> Found {
        let handler: HostHandler<Host> =
            |caller, id, params, results| host::handler(caller, id, params, results);
        let v2 = Instance::with_fuel_limit(&self.v2, Host::default(), handler, fuel_limit);
        let (mut v1, mut v2) = match (self.instantiate_v1(fuel_limit), v2) {
            (Ok(v1), Ok(v2)) => (v1, v2),
            (Err(v1), Err(Error::Instantiation { code, .. })) if v1 == code => {
                return Found::default()
            }
            (v1, v2) => {
                let (v1, v2) = (v1.err(), v2.err());
                return Found {
                    differences: vec![format!("instantiation: v1 {v1:?}, v2 {v2:?}")],
                    ..Found::default()
                };
            }
        };
        let results = result_words(&self.v2);
        let mut differences = Vec::new();
        for input in inputs {
            let (expected, memory) = run_v1(&mut v1, input, results);
            let result = match try_run_v2(&mut v2, input) {
                Err(Error::NeedsCare { calls, slots }) if self.helping == Helping::Plain => {
                    if calls <= N_MAX_RECURSION_DEPTH && slots <= MAX_STACK_SLOTS {
                        differences.push(format!("on {input:?}: v2 needs no care"));
                    }
                    return Found {
                        differences,
                        consumed: fuel_consumed_v1(&v1),
                        needs_care: true,
                    };
                }
                Err(Error::Trap(code)) => Err(code),
                Ok(results) => Ok(results),
                Err(err) => panic!("v2 failed to run: {err}"),
            };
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
            let expected = mutable_globals_v1(&v1, &self.wasm);
            let globals = mutable_globals_v2(&v2, &self.wasm);
            if globals != expected {
                differences.push(format!(
                    "on {input:?}: v1 left the globals {expected:?}, v2 {globals:?}"
                ));
            }
            let expected = (fuel_consumed_v1(&v1), v1.remaining_fuel());
            let fuel = (v2.fuel_consumed(), v2.fuel_remaining());
            if fuel != expected {
                differences.push(format!(
                    "on {input:?} under {fuel_limit:?}: v1 consumed and left {expected:?}, v2 {fuel:?}"
                ));
            }
            let (expected, calls) = (&v1.data().calls, &v2.data().calls);
            if calls != expected {
                differences.push(format!(
                    "on {input:?}: the host saw {expected:?} from v1, {calls:?} from v2"
                ));
            }
        }
        Found {
            differences,
            consumed: fuel_consumed_v1(&v1),
            needs_care: false,
        }
    }
}

/// The registers that the entry's results take.
fn result_words(module: &Module) -> usize {
    let entry = module.entry_function();
    entry.map_or(0, |entry| usize::from(entry.results()))
}

fn fuel_consumed_v1(executor: &StrategyExecutor<Host>) -> u64 {
    let StrategyExecutor::Rwasm { store, .. } = executor else {
        unreachable!("the tests run v1 on the rWasm VM");
    };
    store.fuel_consumed()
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
    try_run_v2(instance, inputs).map_err(|err| match err {
        Error::Trap(code) => code,
        err => panic!("v2 failed to run: {err}"),
    })
}

fn try_run_v2<T>(instance: &mut Instance<'_, T>, inputs: &[i32]) -> Result<Vec<i32>, Error> {
    let params: Vec<UntypedValue> = inputs.iter().map(|&x| UntypedValue::from(x)).collect();
    let results = result_words(instance.module);
    let mut out = vec![UntypedValue::default(); results];
    instance.execute(&params, &mut out)?;
    Ok(out.iter().map(|value| value.as_i32()).collect())
}

/// The index and the type of each mutable global.
fn mutable_globals(wasm: &[u8]) -> Vec<(u32, wasmparser::ValType)> {
    let mut globals = Vec::new();
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::GlobalSection(section) = payload.unwrap() {
            let types = section.into_iter().map(|global| global.unwrap().ty);
            let types = (0..).zip(types).filter(|(_, ty)| ty.mutable);
            globals.extend(types.map(|(i, ty)| (i, ty.content_type)));
        }
    }
    globals
}

/// What a program can tell of a reference: v1's is a place in its code, v2's a number.
fn as_seen(reference: u32) -> u32 {
    u32::from(reference != 0)
}

/// The words of the module's mutable globals in v1's store, in the order of v2's cells: v1 keeps
/// the high word of an i64 global `i` in word `2 * i` and its low word after it.
fn mutable_globals_v1(executor: &StrategyExecutor<Host>, wasm: &[u8]) -> Vec<u32> {
    let StrategyExecutor::Rwasm { store, .. } = executor else {
        unreachable!("the tests run v1 on the rWasm VM");
    };
    let mut words = Vec::new();
    for (i, ty) in mutable_globals(wasm) {
        let word = i * 2;
        match ty {
            wasmparser::ValType::I64 | wasmparser::ValType::F64 => {
                words.extend([word + 1, word].map(|word| store.global_word_bits(word)))
            }
            wasmparser::ValType::Ref(_) => words.push(as_seen(store.global_word_bits(word))),
            _ => words.push(store.global_word_bits(word)),
        }
    }
    words
}

/// The cells of v2, to compare with [`mutable_globals_v1`].
fn mutable_globals_v2<T>(instance: &Instance<'_, T>, wasm: &[u8]) -> Vec<u32> {
    let mut words = instance.globals().to_vec();
    let mut cell = 0;
    for (_, ty) in mutable_globals(wasm) {
        match ty {
            wasmparser::ValType::I64 | wasmparser::ValType::F64 => cell += 1,
            wasmparser::ValType::Ref(_) => words[cell] = as_seen(words[cell]),
            _ => {}
        }
        cell += 1;
    }
    words
}

/// What [`Pair::run`] finds for `wasm` without fuel, however the helpers are treated.
fn differences(wasm: &[u8], inputs: &[Vec<i32>], page_limit: u32) -> Vec<String> {
    let mut differences = Vec::new();
    for helping in HELPING {
        let found = match Pair::compile(wasm, page_limit, None, helping) {
            Ok(pair) => pair.run(inputs, None).differences,
            Err(err) => vec![format!("v2 does not compile it: {err}")],
        };
        differences.extend(
            found
                .into_iter()
                .map(|difference| format!("{helping:?}: {difference}")),
        );
    }
    differences
}

/// Runs each input alone, plain first and careful where that has no outcome, as a host does.
/// Returns what differs from v1 and how many runs needed the careful module.
fn retried(case: &corpus::Case, fuel: Option<FuelConfig>) -> (Vec<String>, usize) {
    let wasm = wat::parse_str(&case.wat).unwrap();
    let [plain, careful] = [Helping::Plain, Helping::Careful]
        .map(|helping| Pair::compile(&wasm, N_DEFAULT_MAX_MEMORY_PAGES, fuel, helping).unwrap());
    let (mut differences, mut again) = (Vec::new(), 0);
    for input in &case.inputs {
        let inputs = [input.clone()];
        let ran = careful.run(&inputs, None);
        differences.extend(ran.differences);
        let mut limits = vec![None];
        if fuel.is_some() {
            // the last charge that is paid and the first that is not
            limits.extend([ran.consumed, ran.consumed.saturating_sub(1)].map(Some));
        }
        for limit in limits {
            differences.extend(careful.run(&inputs, limit).differences);
            let first = plain.run(&inputs, limit);
            differences.extend(first.differences);
            again += usize::from(first.needs_care);
        }
    }
    let name = |difference| format!("{}: {difference}", case.name);
    (differences.into_iter().map(name).collect(), again)
}

/// Each helper at the last slots of the value stack and at the last depth: the careful module ends
/// every run as v1, and the plain one those it ends.
#[test]
fn the_helpers_of_i64_operators_overflow_as_on_v1() {
    let mut failures = Vec::new();
    // per operator, how many runs needed the careful module for the depth and for the slots
    let mut ends = BTreeMap::<String, [usize; 2]>::new();
    for case in corpus::helper_cases() {
        for fuel in [None, Some(FuelConfig::default())] {
            let (differences, again) = retried(&case, fuel);
            failures.extend(differences);
            let (operator, place) = case.name.split_once(", ").unwrap();
            let stack = usize::from(place != "at the last depth");
            ends.entry(operator.into()).or_default()[stack] += again;
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    ends.remove("i64.lt_u in a loop");
    assert!(ends.values().all(|[depth, _]| *depth > 0), "{ends:?}");
    // the frame reserves as much itself as the comparisons take
    let covered = |operator: &str| ["eq", "ne", "lt", "gt", "le", "ge"].contains(&&operator[4..6]);
    for (operator, [_, slots]) in &ends {
        assert_eq!(*slots == 0, covered(operator), "{ends:?}");
    }
}

#[test]
fn a_million_tail_calls_grow_neither_stack() {
    let wasm = wat::parse_str(
        r#"(module
          (table 1 funcref) (elem (i32.const 0) $step)
          (func $step (param i64 i32) (result i32)
            local.get 0 i64.eqz if local.get 1 return end
            local.get 0 i64.const 1 i64.sub local.get 1 i32.const 3 i32.add i32.const 0
            return_call_indirect (param i64 i32) (result i32))
          (func (export "main") (param i32) (result i32)
            local.get 0 i64.extend_i32_s i32.const 0 return_call $step))"#,
    )
    .unwrap();
    for care in [Care::Plain, Care::Careful] {
        let module = Module::compile(
            &wasm,
            "main",
            1,
            N_DEFAULT_MAX_CODE_LEN,
            &ImportLinker::default(),
            None,
            care,
        )
        .unwrap();
        let mut instance = Instance::new(&module);
        assert_eq!(run_v2(&mut instance, &[1_000_000]), Ok(vec![3_000_000]));
    }
}

/// Where the 16-bit target of a compare-branch does not reach, in the plain module or in the
/// careful one alone.
#[test]
fn functions_of_any_length_run_as_on_v1() {
    let failures: Vec<String> = corpus::long_cases()
        .iter()
        .flat_map(|case| retried(case, None).0)
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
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

/// The first seed and the number of seeds the generated programs run for.
fn seeds() -> (u64, u64) {
    let env = |name: &str, default: u64| {
        std::env::var(name)
            .map(|value| value.parse().expect("a number"))
            .unwrap_or(default)
    };
    (
        env("RWASM_V2_TESTGEN_SEED", 0),
        env("RWASM_V2_TESTGEN_CASES", 300),
    )
}

/// Runs generated programs from `RWASM_V2_TESTGEN_SEED` (default 0) on, for as many seeds as
/// `RWASM_V2_TESTGEN_CASES` says (default 300) one without and one with a host, and reports every
/// one v2 does not run as v1.
#[test]
fn generated_programs_run_as_on_v1() {
    let (first, count) = seeds();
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
        Care::Plain,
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
        entries: vec![Some(0)],
        signatures: vec![Signature::new(vec![WasmType::I32], vec![WasmType::I32])],
        functions: vec![Body {
            signature: 0,
            locals: 0,
            registers: 3,
            room: 1,
            helpers: Helpers::default(),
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
            Care::Plain,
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
        Care::Plain,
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
