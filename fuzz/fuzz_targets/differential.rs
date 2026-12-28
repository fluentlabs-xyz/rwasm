#![no_main]

//! The machine of v2 against Wasmtime: the results, the trap, the fuel and the memory of every
//! call, on instances that keep their state from call to call.

use libfuzzer_sys::{arbitrary::Unstructured, fuzz_target};
use rwasm::{
    v2::{Error, FuelConfig, HostCaller, Instance, Outcome},
    wasmtime::{compile_wasmtime_module, WasmtimeCaller, WasmtimeExecutor},
    CompilationConfig, StoreTr, TrapCode, Value,
};
use rwasm_fuzz::{
    answer, assert_same, compile, exports, linker, module, values, words, zeros, Left, FUEL_LIMIT,
    MAX_CALLS, MAX_MEMORY_PAGES,
};

/// What Wasmtime charges for.
const FUEL: FuelConfig = FuelConfig {
    bulk_operations: false,
    params_and_locals: false,
    host_schedules: true,
};

fn on_v2(
    caller: &mut HostCaller<'_, ()>,
    id: u32,
    params: &[Value],
    results: &mut [Value],
) -> Result<(), TrapCode> {
    results.clone_from_slice(&answer(caller, id, params)?);
    Ok(())
}

fn on_wasmtime(
    caller: &mut WasmtimeCaller<'_, ()>,
    id: u32,
    params: &[Value],
    results: &mut [Value],
) -> Result<(), TrapCode> {
    results.clone_from_slice(&answer(caller, id, params)?);
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    let u = &mut Unstructured::new(data);
    let Some(wasm) = module(u) else { return };
    let config = CompilationConfig::default()
        .with_consume_fuel(true)
        .with_builtins_consume_fuel(true)
        .with_max_allowed_memory_pages(MAX_MEMORY_PAGES)
        .with_import_linker(linker());
    let Ok(compiled) = compile_wasmtime_module(config, &wasm) else {
        assert!(
            compile(&wasm, &[], FUEL).is_err(),
            "v2 takes what Wasmtime does not\nwasm={}",
            hex::encode(&wasm)
        );
        return;
    };
    let exports = exports(compiled.module());
    let module = compile(&wasm, &exports, FUEL).expect("the other compiler takes it");
    let v2 = Instance::with_fuel_limit(module, (), on_v2, Some(FUEL_LIMIT));
    let wasmtime =
        WasmtimeExecutor::new(compiled, linker(), (), on_wasmtime, Some(FUEL_LIMIT), None);
    let (mut v2, mut wasmtime) = match (v2, wasmtime) {
        (Ok(v2), Ok(wasmtime)) => (v2, wasmtime),
        (Err(Error::Instantiation { code, .. }), Err(other)) if code == other => return,
        (v2, wasmtime) => panic!(
            "v2 {:?}, Wasmtime {:?}\nwasm={}",
            v2.err(),
            wasmtime.err(),
            hex::encode(&wasm)
        ),
    };
    for (entry, export) in exports.iter().enumerate() {
        for _ in 0..u.int_in_range(1..=MAX_CALLS).unwrap_or(1) {
            let Ok(params) = values(u, &export.params) else {
                return;
            };
            let mut results = zeros(&export.results);
            let mut out = words(&results);
            let end = match v2.execute(entry, &words(&params), &mut out) {
                Ok(Outcome::Ended) => Ok(out),
                Err(Error::Trap(code)) => Err(code),
                other => panic!("{other:?}"),
            };
            let left = Left {
                end,
                fuel: v2.remaining_fuel(),
                memory: v2.memory().to_vec(),
            };
            let end = wasmtime.execute(&export.name, &params, &mut results);
            let right = Left {
                end: end.map(|()| words(&results)),
                fuel: wasmtime.remaining_fuel(),
                memory: wasmtime.snapshot_memory().expect("it is exported"),
            };
            let what = format!("`{}` of {params:?}", export.name);
            assert_same(&what, &wasm, &left, &right);
        }
    }
});
