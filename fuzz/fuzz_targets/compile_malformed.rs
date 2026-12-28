#![no_main]

//! Bytes that somebody chose: the compiler and the decoder of a module answer with a result, and
//! Wasmtime takes no Wasm that v2 refuses, nor the other way round.

use libfuzzer_sys::{arbitrary::Unstructured, fuzz_target};
use rwasm::{
    v2::{FuelConfig, Module},
    wasmtime::compile_wasmtime_module,
    CompilationConfig,
};
use rwasm_fuzz::{compile, linker, module, MAX_MEMORY_PAGES};

/// Changes up to seven bytes.
fn corrupt(u: &mut Unstructured<'_>, bytes: &mut [u8]) {
    for _ in 0..u.arbitrary::<u8>().unwrap_or(1) % 8 {
        if let (Ok(at), Ok(value)) = (u.choose_index(bytes.len()), u.arbitrary()) {
            bytes[at] = value;
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let u = &mut Unstructured::new(data);
    let _ = Module::decode(data);
    let mut wasm = data.to_vec();
    if !data.starts_with(b"\0asm") {
        let Some(valid) = module(u) else { return };
        if let Ok(module) = compile(&valid, &[], FuelConfig::default()) {
            let mut bytes = module.encode();
            corrupt(u, &mut bytes);
            let _ = Module::decode(&bytes);
        }
        wasm = valid;
        corrupt(u, &mut wasm);
    }
    let config = CompilationConfig::default()
        .with_max_allowed_memory_pages(MAX_MEMORY_PAGES)
        .with_import_linker(linker());
    let compiled = compile_wasmtime_module(config, &wasm).err();
    let module = compile(&wasm, &[], FuelConfig::default()).err();
    assert_eq!(
        compiled.is_some(),
        module.is_some(),
        "Wasmtime {compiled:?}, v2 {module:?}\nwasm={}",
        hex::encode(&wasm)
    );
});
