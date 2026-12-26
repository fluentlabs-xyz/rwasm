//! The loop in registers against the other one, which runs the module as it is stored.
use super::*;
use crate::{
    always_failing_syscall_handler,
    compiler::fuse,
    made_ready,
    v2::testgen::{self, corpus, host},
    vm::{memory::drain_zero_buffers, value_stack::OUTSIDE},
    CallStack, CompilationConfig, ExecutionEngine, ImportLinker, ImportName,
    Opcode::*,
    RwasmModule, RwasmModuleInner, RwasmStore, StoreTr, StrategyDefinition, SyscallFuelParams,
    SyscallHandler, Value, ValueStack, N_MAX_ALLOWED_MEMORY_PAGES,
};
use alloc::{collections::BTreeMap, format, string::String, sync::Arc, vec, vec::Vec};
use core::cell::{Cell, RefCell};
use programs::{Program, Stack, GLOBALS, HOST};
use rand::{rngs::StdRng, Rng, SeedableRng};
use std::panic::catch_unwind;
use wasmparser::ValType;

mod heap;
mod programs;

std::thread_local! {
    /// Set where an execution has to run the loop that is not in registers.
    pub(super) static OTHER_LOOP: Cell<bool> = const { Cell::new(false) };
    /// Where set, that loop counts each operation that it runs, by its name.
    static RUN: RefCell<Option<BTreeMap<String, u64>>> = const { RefCell::new(None) };
}

pub(super) fn run_the_other_loop<T>(executor: &mut RwasmExecutor<'_, T>) -> Result<(), TrapCode> {
    if RUN.with_borrow(Option::is_none) {
        return executor.run_the_loop();
    }
    loop {
        let operation = executor.ip.get();
        RUN.with_borrow_mut(|run| {
            *run.as_mut()
                .unwrap()
                .entry(format!("{operation:#}"))
                .or_default() += 1
        });
        if executor.step(operation)? {
            return Ok(());
        }
    }
}

/// All that an execution leaves.
#[derive(PartialEq, Debug)]
struct Left {
    /// The end of each run up to a pause or the last end, with the fuel used until then.
    ends: Vec<(Result<(), TrapCode>, u64)>,
    results: Vec<Value>,
    memory: Vec<u8>,
    globals: Vec<(bool, u32)>,
}

impl Left {
    fn end(&self) -> Result<(), TrapCode> {
        self.ends.last().expect("a run ends").0
    }
}

/// Runs `run` on `store` and again after each pause.
fn run<T>(
    mut store: RwasmStore<T>,
    globals: &[u32],
    mut results: Vec<Value>,
    run: impl FnOnce(&mut RwasmStore<T>, &mut [Value]) -> Result<(), TrapCode>,
) -> (Left, T)
where
    T: Default,
{
    let mut ends = vec![];
    let mut end = run(&mut store, &mut results);
    loop {
        ends.push((end, store.fuel_consumed()));
        if end != Err(TrapCode::InterruptionCalled) {
            break;
        }
        let answer = [Value::I32(ends.len() as i32 * 1000)];
        end = ExecutionEngine::new().resume(&mut store, &answer, &mut results);
    }
    let global = |index: &u32| {
        (
            store.has_global_word(*index),
            store.global_word_bits(*index),
        )
    };
    let left = Left {
        ends,
        results,
        memory: store.memory_snapshot(),
        globals: globals.iter().map(global).collect(),
    };
    (left, core::mem::take(store.data_mut()))
}

/// Calls `f` with the loop that is not in registers, whose memories never take a kept buffer.
fn with_the_other_loop<R>(f: impl FnOnce() -> R) -> R {
    OTHER_LOOP.set(true);
    let result = f();
    OTHER_LOOP.set(false);
    result
}

/// A host that writes to memory, uses fuel, pauses, and halts after a while.
fn host_function(
    caller: &mut crate::TypedCaller<'_, u32>,
    _: u32,
    params: &[Value],
    results: &mut [Value],
) -> Result<(), TrapCode> {
    let &[Value::I32(param)] = params else {
        panic!("{params:?}");
    };
    *caller.data_mut() += 1;
    if *caller.data() > 40 {
        return Err(TrapCode::ExecutionHalted);
    }
    // outside the memory at times, which is no trap here
    let _ = caller.memory_write((param as u32 % 70000) as usize, &[param as u8; 9]);
    caller.try_consume_fuel(param as u64 % 5)?;
    if param % 3 == 0 {
        return Err(TrapCode::InterruptionCalled);
    }
    results[0] = Value::I32(param.wrapping_mul(77));
    Ok(())
}

/// An operation to begin at, with what lies on the stack there.
struct Start {
    at: usize,
    cells: Vec<Value>,
}

fn left_by(module: &RwasmModule, fuel: Option<u64>) -> Left {
    left_from(module, fuel, None)
}

/// What the module leaves, run from its entry, or from `start` with a page of memory.
fn left_from(module: &RwasmModule, fuel: Option<u64>, start: Option<&Start>) -> Left {
    let mut linker = ImportLinker::default();
    let name = ImportName::new("host", "function");
    let types = &[ValType::I32];
    linker.insert_function(name, HOST, SyscallFuelParams::default(), types, types);
    let handler: SyscallHandler<u32> = host_function;
    let mut store = RwasmStore::new(Arc::new(linker), 0, handler, fuel, Some(4));
    if OTHER_LOOP.get() {
        store = store.with_lasting_memory();
    }
    run(store, &GLOBALS, vec![], |store, results| {
        let engine = ExecutionEngine::new();
        let Some(start) = start else {
            return engine.execute(store, module, &[], results);
        };
        let grow = [I32Const(1u32.into()), MemoryGrow, Drop, Return];
        let mut module_to_grow = RwasmModuleInner::default();
        module_to_grow.code_section.instr = grow.to_vec();
        engine.execute(store, &module_to_grow.into(), &[], results)?;
        let mut module = RwasmModuleInner::clone(module);
        module.source_pc = start.at as u32;
        engine.execute(store, &module.into(), &start.cells, results)
    })
    .0
}

/// `PROGRAMS=<count>` and `FROM=<number>` choose other programs than the usual ones.
fn numbers(usual: u64) -> core::ops::Range<u64> {
    let given = |name| std::env::var(name).ok().map(|it| it.parse().unwrap());
    let from = given("FROM").unwrap_or(0);
    from..from + given("PROGRAMS").unwrap_or(usual)
}

/// Runs random programs in both loops. Gives how often each end was reached.
fn compare(stack: Stack, programs: u64) -> BTreeMap<String, u64> {
    let mut ends = BTreeMap::new();
    for number in numbers(programs) {
        let (Program { stored, ready, .. }, mut random) = Program::numbered(number, stack);
        let fuel = [30, 300, 20_000][random.random_range(0..3)] + random.random_range(0..50);
        let mut check = |fuel| {
            OUTSIDE.set(false);
            let left = catch_unwind(|| left_by(&ready, fuel));
            let Ok(mut left) = left else {
                // a number that is no function came into the table
                assert_eq!(stack, Stack::Arbitrary);
                assert!(catch_unwind(|| with_the_other_loop(|| left_by(&stored, fuel))).is_err());
                OTHER_LOOP.set(false);
                drain_zero_buffers();
                *ends.entry("no end".into()).or_default() += 1;
                return Err(TrapCode::OutOfFuel);
            };
            let is_outside = OUTSIDE.replace(false);
            assert!(stack == Stack::Arbitrary || !is_outside);
            // Outside of the stack a proved program ends, so nothing has to be the same as in a node:
            // a helper can trap before it looks for its last operand, and the operation for it does not.
            let measure = if is_outside { &ready } else { &stored };
            let mut expected = with_the_other_loop(|| left_by(measure, fuel));
            assert_eq!(
                OUTSIDE.get(),
                is_outside,
                "program {number} leaves its stack in one loop"
            );
            let end = expected.end();
            let pauses = if expected.ends.len() > 1 {
                " after a pause"
            } else {
                ""
            };
            *ends.entry(format!("{end:?}{pauses}")).or_default() += 1;
            if is_outside {
                // The other loop writes before it asks, and takes fuel that a stale cell says.
                for left in [&mut expected, &mut left] {
                    left.ends.last_mut().unwrap().1 = 0;
                    left.memory.clear();
                    left.globals.clear();
                }
            }
            let is_same = left == expected;
            let is_clean = drain_zero_buffers();
            let is_whole = heap::is_whole();
            assert!(
                is_same && is_clean && is_whole,
                "program {number} on {stack:?} stack with {fuel:?} fuel: {:?} for {:?}, \
                 memory is the same: {}, globals {:x?} for {:x?}, kept buffers are clean: \
                 {is_clean}, nothing is written beside an allocation: {is_whole}\n\
                 repeat with FROM={number} PROGRAMS=1",
                left.ends,
                expected.ends,
                left.memory == expected.memory,
                left.globals,
                expected.globals,
            );
            end
        };
        let end = check(Some(fuel));
        if end != Err(TrapCode::OutOfFuel) && number % 4 == 0 {
            // it ends by itself, so it needs no limit
            assert_eq!(check(None), end);
        }
    }
    ends
}

/// The compiler's use of the stack: everything that an execution leaves is the same, at a trap too.
#[test]
fn both_loops_leave_the_same_on_compiled_code() {
    let ends = compare(Stack::Compiled, 20_000);
    println!("{ends:?}");
    for end in [
        "Ok(())",
        "Ok(()) after a pause",
        "Err(OutOfFuel)",
        "Err(MemoryOutOfBounds)",
        "Err(TableOutOfBounds)",
        "Err(IndirectCallToNull)",
        "Err(BadSignature)",
        "Err(StackOverflow)",
        "Err(IntegerDivisionByZero)",
        "Err(IntegerOverflow)",
    ] {
        assert!(ends.contains_key(end), "no program ended with {end}");
    }
}

/// Any use of the stack, any jump and any call inside the code: the loop leaves neither, and
/// does what a node does with the stored module, or a proved program ends.
#[test]
fn both_loops_leave_the_same_on_any_stack() {
    let ends = compare(Stack::Arbitrary, 20_000);
    println!("{ends:?}");
    assert!(ends["Err(StackOverflow)"] > ends["Ok(())"] / 4);
    assert!(ends["no end"] < 1_000);
}

/// The random programs reach each operation that the loop does itself.
#[test]
fn the_random_programs_run_each_operation() {
    RUN.set(Some(BTreeMap::new()));
    for number in 0..3_000 {
        let (program, _) = Program::numbered(number, Stack::Compiled);
        with_the_other_loop(|| left_by(&program.ready, Some(2_000)));
    }
    let run = RUN.take().unwrap();
    println!("{run:?}");
    let missing: Vec<_> = own_operations()
        .into_iter()
        .filter(|name| run.get(name).is_none_or(|count| *count < 20))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

/// Starts programs at each operation of each fused run, as a jump into the run does: the loop does
/// from there what the other one does on the compiler's module.
#[test]
fn a_run_can_be_entered_at_each_of_its_operations() {
    let mut entered = BTreeMap::new();
    let runs = fuse::tests::runs();
    let length = |fused: &Opcode| {
        let is_of_kind = |run: &&(Opcode, Vec<Opcode>)| run.0.code() == fused.code();
        runs.iter().find(is_of_kind).map(|run| run.1.len())
    };
    for number in numbers(150) {
        let (program, mut random) = Program::numbered(number, Stack::Compiled);
        for (at, fused) in program.ready.code_section.iter().enumerate() {
            let Some(length) = length(fused) else {
                continue;
            };
            for distance in 0..length {
                let Some(Some(height)) = program.heights.get(at + distance) else {
                    continue;
                };
                let cells: Vec<_> = (0..*height)
                    .map(|_| Value::I32(programs::word(&mut random) as i32))
                    .collect();
                let start = Start {
                    at: at + distance,
                    cells,
                };
                let expected =
                    with_the_other_loop(|| left_from(&program.stored, Some(2_000), Some(&start)));
                let left = left_from(&program.ready, Some(2_000), Some(&start));
                assert!(
                    left == expected && drain_zero_buffers() && heap::is_whole(),
                    "{fused:?} of program {number} entered at {distance}: {:?} for {:?}, \
                     memory is the same: {}\nrepeat with FROM={number} PROGRAMS=1",
                    left.ends,
                    expected.ends,
                    left.memory == expected.memory,
                );
                *entered.entry((fused.code(), distance)).or_insert(0) += 1;
            }
        }
    }
    println!("{entered:?}");
    for (fused, run) in &runs {
        for distance in 0..run.len() {
            let times = entered.get(&(fused.code(), distance)).unwrap_or(&0);
            assert!(
                *times > 10,
                "{fused:?} was entered {times} times at {distance}"
            );
        }
    }
}

/// The names of the operations that have an arm in the loop.
fn own_operations() -> Vec<String> {
    let source = include_str!("../registers.rs");
    let arms = source.split_once("match ip.get() {").unwrap().1;
    let arms = arms.split_once("other =>").unwrap().0;
    let names = arms.lines().filter_map(|line| {
        let arm = line.trim_start().strip_prefix("Opcode::")?;
        Some(arm.split(['(', ' ']).next().unwrap().into())
    });
    let names: Vec<_> = names.collect();
    assert!(names.len() > 80, "{names:?}");
    names
}

/// A module of the compiler, stored and ready, with its entry.
struct Compiled {
    stored: RwasmModule,
    ready: RwasmModule,
    results: Vec<Value>,
}

impl Compiled {
    fn new(wasm: &[u8], config: CompilationConfig) -> Self {
        let config = config
            .with_entrypoint_name("main".into())
            .with_import_linker(Arc::new(host::import_linker()));
        let stored = RwasmModule::compile(config.clone(), wasm).unwrap().0;
        let ready = made_ready(stored.clone()).unwrap();
        let definition = StrategyDefinition::new_as_rwasm(config, wasm).unwrap();
        #[allow(irrefutable_let_patterns)]
        let StrategyDefinition::Rwasm {
            entrypoint_type: Some(entry),
            ..
        } = definition
        else {
            panic!("an entry with a type");
        };
        let results = entry.results().iter().map(|ty| Value::default(*ty));
        Self {
            stored,
            ready,
            results: results.collect(),
        }
    }

    fn from_wat(wat: &str) -> Self {
        Self::new(&wat::parse_str(wat).unwrap(), CompilationConfig::default())
    }

    fn left_by(
        &self,
        module: &RwasmModule,
        params: &[Value],
        fuel: Option<u64>,
    ) -> (Left, host::Host) {
        let linker = Arc::new(host::import_linker());
        let handler: SyscallHandler<host::Host> =
            |caller, id, params, results| host::handler(caller, id, params, results);
        let pages = Some(N_MAX_ALLOWED_MEMORY_PAGES.min(200));
        let mut store = RwasmStore::new(linker.clone(), Default::default(), handler, fuel, pages);
        if OTHER_LOOP.get() {
            store = store.with_lasting_memory();
        }
        let globals: Vec<_> = (0..8).collect();
        run(store, &globals, self.results.clone(), |store, results| {
            linker
                .instantiate(store, ExecutionEngine::new(), module.clone())?
                .execute(store, params, results)
        })
    }

    /// Runs both modules, each in its loop, and gives what both leave.
    fn check(&self, name: &str, params: &[Value], fuel: Option<u64>) -> Left {
        let (expected, expected_host) =
            with_the_other_loop(|| self.left_by(&self.stored, params, fuel));
        let (left, host) = self.left_by(&self.ready, params, fuel);
        let place = format!("{name} of {params:?} with {fuel:?} fuel");
        assert_eq!(left.ends, expected.ends, "{place}");
        assert_eq!(left.results, expected.results, "{place}");
        assert_eq!(left.globals, expected.globals, "{place}");
        assert!(left.memory == expected.memory, "memory of {place}");
        assert_eq!(host.calls, expected_host.calls, "{place}");
        assert!(drain_zero_buffers(), "kept buffers after {place}");
        assert!(heap::is_whole(), "write beside an allocation in {place}");
        left
    }
}

/// The programs and the corpus that test rWasm v2: Wasm with a host, floats left out.
#[test]
fn both_loops_leave_the_same_on_compiled_wasm() {
    let mut programs = vec![];
    for case in corpus::cases().into_iter().chain(corpus::host_cases()) {
        programs.push((case.name, wat::parse_str(&case.wat).unwrap(), case.inputs));
    }
    for seed in numbers(1_000) {
        let program = testgen::generate_with_host(seed);
        programs.push((format!("seed {seed}"), program.wasm, program.inputs));
    }
    for (name, wasm, inputs) in programs {
        let program = Compiled::new(&wasm, CompilationConfig::default());
        for input in inputs {
            let params: Vec<_> = input.into_iter().map(Value::I32).collect();
            let used = program.check(&name, &params, Some(1_000_000)).ends[0].1;
            // where the fuel ends at one of its last charges
            program.check(&name, &params, Some(used.saturating_sub(1)));
            program.check(&name, &params, Some(used / 2));
        }
    }
}

/// 64-bit operators around the depth from which their helpers find no room for a call. Under it an
/// operand that traps comes before the overflow of the stack, or behind it.
#[test]
fn direct_operators_end_as_their_helpers_near_the_deepest_call() {
    let operands = [(i64::MIN, -1), (5, 0), (-5, 7)];
    let mut traps = vec![];
    for operator in [
        "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u", "add", "sub",
        "mul", "div_s", "div_u", "rem_s", "rem_u", "shl", "shr_s", "shr_u", "rotl", "rotr",
    ] {
        for (a, b) in operands {
            let is_comparison = matches!(&operator[..2], "eq" | "ne" | "lt" | "gt" | "le" | "ge");
            let widened = if is_comparison {
                "i64.extend_i32_u"
            } else {
                ""
            };
            let program = Compiled::from_wat(&format!(
                r#"(module
                    (func $f (param i32) (result i64)
                        (if (result i64) (i32.eqz (local.get 0))
                            (then (i64.{operator} (i64.const {a}) (i64.const {b})) {widened})
                            (else (call $f (i32.sub (local.get 0) (i32.const 1))))))
                    (func (export "main") (param i32) (result i64) (call $f (local.get 0))))"#
            ));
            for depth in 1010..1030 {
                let left = program.check(operator, &[Value::I32(depth)], None);
                traps.push((left.end().err(), depth));
            }
        }
    }
    // the last depth with an answer of the operator itself, whichever it is
    let last = |trap| traps.iter().filter(|it| it.0 == trap).map(|it| it.1).max();
    assert_eq!(last(Some(TrapCode::IntegerOverflow)), last(None));
    assert!(last(None) < last(Some(TrapCode::StackOverflow)));
}

/// The same where the value stack is almost full: the operator stands behind so many locals more or
/// less than a caller's large frame leaves room for.
#[test]
fn direct_operators_end_as_their_helpers_near_the_fullest_stack() {
    const BELOW: usize = 50;
    for operator in ["lt_s", "add", "mul", "div_s", "rem_u", "rotl"] {
        let mut ends = vec![];
        for locals in (0..2 * (BELOW + SLOTS)).step_by(2) {
            let program = Compiled::from_wat(&format!(
                r#"(module
                    (func $f {} (drop (i64.{operator} (i64.const -91) (i64.const 7))))
                    (func (export "main") {} (call $f)))"#,
                "(local i32)".repeat(locals),
                "(local i32)".repeat(N_MAX_STACK_SIZE - BELOW),
            ));
            ends.push(program.check(operator, &[], None).end());
        }
        assert_eq!(ends[0], Ok(()), "{operator}");
        let last = ends.last().unwrap();
        assert_eq!(*last, Err(TrapCode::StackOverflow), "{operator}");
    }
}

/// Each run, and each of its fused operations, on a window of the value stack with any few cells
/// below the top and any few free: the end is that of the parts in their order, at the first of
/// them that finds no cell, no memory or no fuel.
#[test]
fn a_run_ends_as_its_parts_on_the_smallest_stacks() {
    let mut ends = BTreeMap::new();
    for number in numbers(300) {
        let mut random = StdRng::seed_from_u64(number);
        for (fused, mut code) in fuse::tests::runs() {
            for operation in &mut code {
                match operation {
                    LocalGet(depth) | LocalSet(depth) | LocalTee(depth) => {
                        *depth = random.random_range(1..6)
                    }
                    I32Const(value) | I64Const32S(value) => {
                        *value = programs::word(&mut random).into()
                    }
                    I32Load(offset) | I32Load8U(offset) | I32Store(offset) => {
                        *offset = programs::word(&mut random)
                    }
                    ConsumeFuel(fuel) => *fuel = random.random_range(0..30),
                    BrIfNez(offset) => *offset = random.random_range(1..9).into(),
                    _ => {}
                }
            }
            // where a branch arrives shows in the fuel; nothing here needs a free cell
            code.extend([ConsumeFuel(1); 12]);
            code.push(Return);
            let mut ready = code.clone();
            fuse::fuse(&mut ready);
            assert_eq!(ready[0].code(), fused.code());
            let cells: Vec<_> = (0..6).map(|_| programs::word(&mut random)).collect();
            for height in 0..=6 {
                for free in 0..=4 {
                    let on_window = |code: &[Opcode]| on_window(code, &cells[..height], free);
                    let expected = with_the_other_loop(|| on_window(&code));
                    let left = on_window(&ready);
                    assert_eq!(
                        left, expected,
                        "{fused:?} on {height} cells with {free} free, seed {number}: {code:?}\n\
                         repeat with FROM={number} PROGRAMS=1"
                    );
                    assert!(drain_zero_buffers() && heap::is_whole());
                    *ends
                        .entry((fused.code(), format!("{:?}", left.0)))
                        .or_insert(0) += 1;
                }
            }
        }
    }
    for (fused, _) in fuse::tests::runs() {
        for end in ["Ok(())", "Err(StackOverflow)"] {
            assert!(ends[&(fused.code(), end.into())] > 100, "{fused:?} {end}");
        }
    }
}

/// The end of `code` on a stack that has `cells` and so many free ones and never gets more, the fuel
/// used, the bytes of memory that changed but for a stack that overflows, and, where it ends well, the stack.
type OnWindow = (Result<(), TrapCode>, u64, Vec<(usize, u8)>, Vec<u32>);

fn on_window(code: &[Opcode], cells: &[u32], free: usize) -> OnWindow {
    let mut module = RwasmModuleInner::default();
    module.code_section.instr = code.to_vec();
    let module = RwasmModule::from(module);
    let mut store = RwasmStore::new(
        Arc::new(ImportLinker::default()),
        (),
        always_failing_syscall_handler,
        Some(20),
        None,
    );
    store.global_memory.grow(1u16.into()).unwrap();
    store.global_memory.write(0, &[0x5a; 65536]).unwrap();
    let size = (cells.len() + free).max(1);
    let mut value_stack = ValueStack::new(size, size);
    for cell in cells {
        value_stack.push((*cell).into());
    }
    let mut call_stack = CallStack::default();
    let sp = value_stack.stack_ptr();
    let ip = InstructionPtr::new(module.code_section.as_ptr());
    let mut executor = RwasmExecutor::new(
        &module,
        &mut value_stack,
        sp,
        &mut call_stack,
        ip,
        &mut store,
    );
    let end = executor.run_the_chosen_loop();
    let memory = store.memory_snapshot();
    let changed = memory.into_iter().enumerate();
    // on an empty stack the other loop stores what a stale cell says, and only then traps
    let changed = changed.filter(|(_, byte)| *byte != 0x5a && end != Err(TrapCode::StackOverflow));
    let mut stack = vec![];
    if end.is_ok() {
        stack.extend(value_stack.as_slice().iter().map(|cell| cell.to_bits()));
    }
    (end, store.fuel_consumed(), changed.collect(), stack)
}

/// Code for which the compiler once gave a `StackCheck` too small, or an operator more cells than
/// there were. It runs, and with no cell asked for it ends in a trap and touches nothing else.
#[test]
fn a_wrong_stack_check_is_a_trap() {
    let recursion = |tail: &str| {
        format!(
            r#"(module
                (type $t (func (param i32) (result i32)))
                (table 1 funcref)
                (elem (i32.const 0) $a)
                (func $a (type $t)
                    (if (result i32) (i32.eqz (local.get 0))
                        (then (i32.const 7))
                        (else (call $b (i32.sub (local.get 0) (i32.const 1))))))
                (func $b (type $t) {tail})
                (func (export "main") (param i32) (result i32) (call $a (local.get 0))))"#
        )
    };
    let indirect = "(return_call_indirect (type $t) (local.get 0) (i32.const 0))";
    // the comparison leaves one cell of four, and the locals behind it are found by their depth
    let comparison = "(local i64 i64)
        (local.set 1 (i64.extend_i32_s (local.get 0)))
        (local.set 2 (i64.div_s (i64.const 91) (i64.const 7)))
        (call $a (i32.sub (local.get 0) (i64.lt_u (local.get 2) (i64.const 1))))";
    let frame = |locals: usize| {
        let locals = "(local i32)".repeat(locals);
        format!(
            r#"(module (func (export "main") (param i32) (result i64) {locals}
                (i64.div_s (i64.const 91) (i64.const 7))))"#
        )
    };
    let inlined = CompilationConfig::default().with_code_snippets(false);
    let usual = CompilationConfig::default();
    for (name, wat, config, depths) in [
        ("return_call_indirect", recursion(indirect), &usual, 26..60),
        (
            "inlined comparison",
            recursion(comparison),
            &inlined,
            26..60,
        ),
        ("comparison", recursion(comparison), &usual, 26..60),
        ("fullest frame", frame(8192 - 5), &usual, 0..1),
        ("full frame", frame(8192 - 9), &usual, 0..1),
    ] {
        let mut program = Compiled::new(&wat::parse_str(wat).unwrap(), config.clone());
        for depth in depths.clone() {
            let left = program.check(name, &[Value::I32(depth)], None);
            assert_eq!(left.end(), Ok(()), "{name} at {depth}");
        }
        let mut inner = RwasmModuleInner::clone(&program.ready);
        for operation in inner.code_section.instr.iter_mut() {
            if let Opcode::StackCheck(count) = operation {
                *count = 0;
            }
        }
        program.ready = inner.into();
        // the same operations in both loops: a helper would end earlier than what stands for it
        program.stored = program.ready.clone();
        let depth = depths.end - 1;
        let left = program.check(name, &[Value::I32(depth)], None);
        assert_eq!(
            left.end(),
            Err(TrapCode::StackOverflow),
            "{name} at {depth}"
        );
    }
}
