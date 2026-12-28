#![no_main]

//! An instance that waits at every host call against one whose host answers at once.
//!
//! The one that waits has its memory in a slot of a [`MemoryPool`], which goes from one input to
//! the next: a module runs where another has written, trapped or grown.

use libfuzzer_sys::{arbitrary::Unstructured, fuzz_target};
use rwasm::{
    v2::{Error, FuelConfig, Instance, InstanceConfig, Outcome},
    wasmtime::compile_wasmtime_module,
    CompilationConfig, MemoryPool, MemoryPoolConfig, ResetPolicy, StoreTr, TrapCode, Value,
};
use rwasm_fuzz::{
    answer, assert_same, compile, exports, linker, module, values, words, zeros, Left, FUEL_LIMIT,
    MAX_CALLS, MAX_MEMORY_PAGES,
};
use std::sync::{atomic::Ordering, OnceLock};

/// Everything that a chain charges for.
const FUEL: FuelConfig = FuelConfig {
    bulk_operations: true,
    params_and_locals: true,
    host_schedules: true,
};

/// The host call that an instance waits for.
type Waiting = Option<(u32, Vec<Value>)>;

/// One for each way to clear a slot.
fn pools() -> &'static [MemoryPool; 5] {
    static POOLS: OnceLock<[MemoryPool; 5]> = OnceLock::new();
    POOLS.get_or_init(|| {
        let policies = [
            MemoryPoolConfig::default_reset_policy(),
            ResetPolicy::Memset,
            ResetPolicy::DiscardDirty,
            ResetPolicy::Discard,
            ResetPolicy::RemapDirty,
        ];
        policies.map(|reset_policy| {
            MemoryPool::new(MemoryPoolConfig {
                slot_pages: MAX_MEMORY_PAGES,
                max_free_slots: 2,
                reset_policy,
                track_dirty: true,
                verify_reset: true,
                // memories then grow over the end of the small pages
                small_page_prefix: 1,
            })
        })
    })
}

fn run(
    instance: &mut Instance<Waiting>,
    entry: usize,
    params: &[Value],
    results: &[Value],
) -> Left {
    let mut out = words(results);
    let mut outcome = instance.execute(entry, &words(params), &mut out);
    let end = loop {
        match outcome {
            Ok(Outcome::Ended) => break Ok(out),
            Ok(Outcome::Paused) => {
                let (id, params) = instance.data_mut().take().expect("a call paused it");
                match answer(instance, id, &params) {
                    Ok(returned) => outcome = instance.resume(&words(&returned), &mut out),
                    // the host ends the run there
                    Err(code) => break Err(code),
                }
            }
            Err(Error::Trap(code)) => break Err(code),
            Err(other) => panic!("{other:?}"),
        }
    };
    Left {
        end,
        fuel: instance.remaining_fuel(),
        memory: instance.memory().to_vec(),
    }
}

fuzz_target!(|data: &[u8]| {
    let u = &mut Unstructured::new(data);
    let Some(wasm) = module(u) else { return };
    let config = CompilationConfig::default()
        .with_max_allowed_memory_pages(MAX_MEMORY_PAGES)
        .with_import_linker(linker());
    let Ok(compiled) = compile_wasmtime_module(config, &wasm) else {
        return;
    };
    let exports = exports(compiled.module());
    let module = compile(&wasm, &exports, FUEL).expect("the other compiler takes it");
    let pool = &pools()[wasm.len() % 5];
    let config = |memory_pool| InstanceConfig {
        fuel_limit: Some(FUEL_LIMIT),
        memory_pool,
        ..InstanceConfig::default()
    };
    let answers = Instance::with_config(
        module.clone(),
        None,
        |caller, id, params, results| {
            results.clone_from_slice(&answer(caller, id, params)?);
            Ok(())
        },
        config(None),
    );
    let waits = Instance::with_config(
        module,
        None,
        |caller, id, params, _| {
            *caller.data_mut() = Some((id, params.to_vec()));
            Err(TrapCode::InterruptionCalled)
        },
        config(Some(pool)),
    );
    let (mut answers, mut waits) = match (answers, waits) {
        (Ok(answers), Ok(waits)) => (answers, waits),
        (
            Err(Error::Instantiation { code, consumed }),
            Err(Error::Instantiation {
                code: other,
                consumed: by_other,
            }),
        ) if (code, consumed) == (other, by_other) => return,
        (answers, waits) => panic!("{:?}, {:?}", answers.err(), waits.err()),
    };
    for (entry, export) in exports.iter().enumerate() {
        for _ in 0..u.int_in_range(1..=MAX_CALLS).unwrap_or(1) {
            let Ok(params) = values(u, &export.params) else {
                return;
            };
            let results = zeros(&export.results);
            let left = run(&mut answers, entry, &params, &results);
            let right = run(&mut waits, entry, &params, &results);
            let what = format!("`{}` of {params:?}", export.name);
            assert_same(&what, &wasm, &left, &right);
            if waits.is_paused() {
                // the host ended the run in the middle
                return;
            }
        }
    }
    drop(waits);
    let failures = pool.stats().reset_failures.load(Ordering::Relaxed);
    assert_eq!(failures, 0, "a slot came back with something in it");
});
