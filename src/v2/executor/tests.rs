mod accesses;
#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
mod apart;
#[cfg(feature = "wasmtime")]
mod compiled;
mod first_memory;
mod pause;
#[cfg(all(feature = "memory-pool", unix))]
mod pool;
mod runtime;
mod stack;
mod tables;

use super::*;
use crate::{
    v2::{
        module::{Body, Parts, Signature},
        testgen::{
            assemble, corpus, generate, generate_with_host,
            host::{self, Host},
            Assembly,
        },
        FuelConfig, Reg, Source, WasmType,
    },
    ImportLinker, StoreTr, Value, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES,
    N_MAX_ALLOWED_MEMORY_PAGES, N_MAX_RECURSION_DEPTH,
};
use alloc::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet},
};

/// An instruction as the tests write it, with registers by number.
type Instruction = crate::v2::Instruction<Reg>;

/// Every way in which a run writes, each to a page of its own: `main(way)`.
const WRITES: [&str; 9] = [
    "(i32.store8 (i32.const 5000) (i32.const 7))",
    "(i32.store16 (i32.const 9000) (i32.const 7))",
    "(i32.store (i32.const 13000) (i32.const 7))",
    "(i64.store (i32.const 17000) (i64.const 7))",
    // over the end of a page of the host, whose first bytes are then the last ones written
    "(i64.store (i32.const 20476) (i64.const 0x700000000))",
    "(memory.fill (i32.const 25000) (i32.const 7) (i32.const 9))",
    "(memory.copy (i32.const 29000) (i32.const 8) (i32.const 3))",
    "(memory.init $data (i32.const 33000) (i32.const 0) (i32.const 3))",
    // behind a growth
    "(drop (memory.grow (i32.const 1))) (i32.store (i32.const 65544) (i32.const 7))",
];

/// The registers that the results of the module's first entry take.
fn result_words(module: &Module) -> usize {
    let entry = module.entries()[0];
    entry.map_or(0, |entry| {
        usize::from(module.functions()[entry as usize].results())
    })
}

fn hosted(module: &Module) -> Instance<Host> {
    Instance::with_host(
        module.clone(),
        Host::default(),
        |caller, id, params, results| host::handler(caller, id, params, results),
    )
}

fn untyped(words: &[i32]) -> Vec<UntypedValue> {
    words.iter().map(|&word| word.into()).collect()
}

fn typed(words: &[UntypedValue]) -> Vec<i32> {
    words.iter().map(|word| i32::from(*word)).collect()
}

/// Runs the first entry, which must end.
fn run_v2<T>(instance: &mut Instance<T>, inputs: &[i32]) -> Result<Vec<i32>, TrapCode> {
    let mut out = vec![UntypedValue::default(); result_words(instance.module())];
    match instance.execute(0, &untyped(inputs), &mut out) {
        Ok(Outcome::Ended) => Ok(typed(&out)),
        Err(Error::Trap(code)) => Err(code),
        other => panic!("{other:?}"),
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
    let mut instance = Instance::new(compile(&wasm));
    assert_eq!(run_v2(&mut instance, &[1_000_000]), Ok(vec![3_000_000]));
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
        for code in module
            .functions()
            .iter()
            .map(|function| module.code(function))
        {
            for (pc, instruction) in code.iter().enumerate() {
                let family = format!("{:?}", instruction.family());
                families.insert(family.split(' ').next().unwrap().to_owned());
                if instruction.target().is_some_and(|to| to as usize <= pc) {
                    shapes.insert("back edge");
                }
                if matches!(instruction, crate::v2::Instruction::Return { .. })
                    && pc + 1 < code.len()
                {
                    shapes.insert("early return");
                }
            }
        }
        let mut instance = Instance::new(module.clone());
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
        let mut instance = hosted(&module);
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
    compile_with(wasm, None)
}

fn compile_with(wasm: &[u8], fuel: Option<FuelConfig>) -> Module {
    Module::compile(
        wasm,
        "main",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &host::import_linker(),
        fuel,
        Source::LeftOut,
    )
    .unwrap()
    .module
}

fn compile_wat(wat: &str) -> Module {
    compile(&wat::parse_str(wat).unwrap())
}

#[test]
fn every_run_starts_with_a_zeroed_entry_frame() {
    // returns r1 before anything writes it, and leaves its param there
    let module = assemble(vec![Assembly {
        params: 1,
        locals: 0,
        results: 1,
        registers: 3,
        code: vec![
            Instruction::Move { dst: 2, src: 1 },
            Instruction::Move { dst: 1, src: 0 },
            Instruction::Return { base: 2, count: 1 },
        ],
    }])
    .unwrap();
    let mut instance = Instance::new(module);
    assert_eq!(run_v2(&mut instance, &[7]), Ok(vec![0]));
    assert_eq!(run_v2(&mut instance, &[8]), Ok(vec![0]));
}

#[test]
fn a_signature_mismatch_fails_before_running() {
    let fib = compile_wat(corpus::FIB);
    let mut instance = Instance::new(fib);
    let mut one = [UntypedValue::default()];
    assert!(matches!(
        instance.execute(0, &[], &mut one),
        Err(Error::ParamCount {
            expected: 1,
            given: 0
        })
    ));
    assert!(matches!(
        instance.execute(0, &[UntypedValue::from(3)], &mut []),
        Err(Error::ResultCount {
            expected: 1,
            given: 0
        })
    ));
}

/// The bound is the smaller of the declared maximum and the compiler's limit; `memory.grow` by
/// one page at a time finds it.
#[test]
fn memory_grows_to_the_compilers_limit() {
    let compile = |memory: &str, limit| {
        let wat = format!(
            r#"(module (memory {memory}) (func (export "main") (param i32) (result i32)
                local.get 0 memory.grow drop memory.size))"#
        );
        let linker = ImportLinker::default();
        let wasm = wat::parse_str(wat).unwrap();
        let compiled = Module::compile(&wasm, "main", limit, 99, &linker, None, Source::LeftOut);
        compiled.unwrap().module
    };
    for (memory, page_limit, pages) in [("1", 3, 3), ("1 8", 3, 3), ("1 2", 3, 2), ("3", 3, 3)] {
        let mut instance = Instance::new(compile(memory, page_limit));
        let grown = [1, 3, 1, 1, -1, 0].map(|pages| run_v2(&mut instance, &[pages]));
        assert_eq!(
            grown[5],
            Ok(vec![pages]),
            "(memory {memory}) under {page_limit}"
        );
    }
    let above = N_MAX_ALLOWED_MEMORY_PAGES + 1;
    let limit = compile("0", above).memory().page_limit;
    assert_eq!(limit, N_MAX_ALLOWED_MEMORY_PAGES);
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
        let (result, counts) = Instance::new(module.clone()).execute_counted(
            0,
            &params.map(UntypedValue::from),
            &mut out,
        );
        (result.map_err(|err| format!("{err}")), counts)
    };
    // `$load`: the long load, its `Offset`, `Return`; `main` per iteration: `Move`, `Call`,
    // `I32AddImm`, `BrNez`; after the loop `BrTable`, one of its `Br`s, `Move`, `CallIndirect`,
    // `Return`
    assert_eq!(
        run([3, 0]),
        (
            Ok(Outcome::Ended),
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
        let mut instance = hosted(&module);
        let mut out = [UntypedValue::default()];
        let (result, counts) = instance.execute_counted(0, &[code.into()], &mut out);
        (result.map_err(|err| format!("{err}")), counts)
    };
    // `Move`, `CallHost`, `Return`
    let counts = |executed: [u64; 3]| Counts {
        executed: vec![executed.to_vec()],
        entries: vec![1],
    };
    assert_eq!(run(300), (Ok(Outcome::Ended), counts([1, 1, 1])));
    assert_eq!(
        run(TrapCode::ExecutionHalted as i32),
        (Err("execution halted".into()), counts([1, 1, 0]))
    );
}

/// One past the bound the host is not called at all: its call takes a level like any other.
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
        let mut instance = hosted(&module);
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
    let run = |handler: HostHandler<()>| {
        run_v2(&mut Instance::with_host(module.clone(), (), handler), &[])
    };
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
    let mut instance = Instance::new(module.clone());
    assert_eq!(run_v2(&mut instance, &[0]), Ok(vec![5]));
    assert_eq!(
        run_v2(&mut instance, &[1]),
        Err(TrapCode::UnknownExternalFunction)
    );
}
