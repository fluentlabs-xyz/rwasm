//! What the targets share: the modules, their host, and how a call is made and compared.

use libfuzzer_sys::arbitrary::Unstructured;
use rwasm::{
    v2::{self, Entry, EntryType, FuelConfig, Module, Source, WasmType},
    ImportLinker, ImportName, LinearFuelParams, QuadraticFuelParams, StoreTr, SysFuncIdx,
    SyscallFuelParams, TrapCode, UntypedValue, Value, N_DEFAULT_MAX_CODE_LEN,
};
use std::sync::Arc;
use wasm_smith as smith;
use wasmparser::ValType;

/// Fuel for all the calls of an instance.
pub const FUEL_LIMIT: u64 = 20_000_000;

/// The most pages a module can have. A memory is made for every module.
pub const MAX_MEMORY_PAGES: u32 = 64;

/// The exports of a module that are called, and how often each.
pub const MAX_EXPORTS: usize = 6;
pub const MAX_CALLS: u32 = 3;

/// The functions of the host: a module can import any of them.
const HOST: &str = r#"(module
  (import "env" "linear" (func (param i32)))
  (import "env" "quadratic" (func (param i32) (result i32)))
  (import "env" "flat" (func (param i64 i32) (result i64)))
  (import "env" "free" (func))
  (import "env" "wide" (func (param i32 i64) (result i32 i64)))
)"#;

pub fn linker() -> Arc<ImportLinker> {
    const I32: ValType = ValType::I32;
    const I64: ValType = ValType::I64;
    let linear = SyscallFuelParams::LinearFuel(LinearFuelParams {
        base_fuel: 7,
        param_index: 1,
        word_cost: 3,
    });
    let quadratic = SyscallFuelParams::QuadraticFuel(QuadraticFuelParams {
        local_depth: 1,
        word_cost: 3,
        divisor: 2,
        fuel_denom_rate: 1,
    });
    let flat = SyscallFuelParams::Const(11);
    let mut linker = ImportLinker::default();
    let mut function = |name, id, price, params, results| {
        linker.insert_function(ImportName::new("env", name), id, price, params, results)
    };
    function("linear", 1, linear, &[I32], &[]);
    function("quadratic", 2, quadratic, &[I32], &[I32]);
    function("flat", 3, flat, &[I64, I32], &[I64]);
    function("free", 4, SyscallFuelParams::None, &[], &[]);
    function(
        "wide",
        5,
        SyscallFuelParams::Const(2),
        &[I32, I64],
        &[I32, I64],
    );
    linker.into()
}

/// Answers a host call from its params alone, with a write to the memory, a charge or a trap.
///
/// # Errors
///
/// The trap of the call, or of its charge.
pub fn answer<T>(
    store: &mut dyn StoreTr<T>,
    id: SysFuncIdx,
    params: &[Value],
) -> Result<Vec<Value>, TrapCode> {
    match (id, params) {
        (1, [Value::I32(x)]) => {
            // ignored where the memory has no such address
            let _ = store.memory_write(*x as u32 as usize % 4096, &x.to_le_bytes());
            Ok(vec![])
        }
        (2, [Value::I32(i32::MAX)]) => Err(TrapCode::UnreachableCodeReached),
        (2, [Value::I32(x)]) => Ok(vec![Value::I32(x.wrapping_mul(3).wrapping_add(1))]),
        (3, [Value::I64(a), Value::I32(b)]) => {
            store.try_consume_fuel(u64::from(*b as u32 % 64))?;
            Ok(vec![Value::I64(a ^ (i64::from(*b) << 7))])
        }
        (4, []) => Ok(vec![]),
        (5, [Value::I32(a), Value::I64(b)]) => Ok(vec![
            Value::I32(a.wrapping_sub(*b as i32)),
            Value::I64(b.wrapping_add(i64::from(*a))),
        ]),
        _ => Err(TrapCode::UnknownExternalFunction),
    }
}

/// A module that rWasm can take, of the bytes of the fuzzer. Floats are moved and never computed.
pub fn module(u: &mut Unstructured<'_>) -> Option<Vec<u8>> {
    let config = smith::Config {
        bulk_memory_enabled: true,
        multi_value_enabled: true,
        extended_const_enabled: true,
        sign_extension_ops_enabled: true,
        reference_types_enabled: true,
        tail_call_enabled: true,
        wide_arithmetic_enabled: true,
        memory64_enabled: false,
        relaxed_simd_enabled: false,
        simd_enabled: false,
        custom_page_sizes_enabled: false,
        threads_enabled: false,
        shared_everything_threads_enabled: false,
        gc_enabled: false,
        exceptions_enabled: false,
        compact_imports_enabled: false,
        allow_floats: false,
        allow_start_export: false,
        available_imports: Some(wat::parse_str(HOST).expect("it is valid")),
        max_imports: 5,
        min_memories: 1,
        max_memories: 1,
        max_memory32_bytes: u64::from(MAX_MEMORY_PAGES * rwasm::N_BYTES_PER_MEMORY_PAGE),
        min_tables: 1,
        max_tables: 4,
        max_table_elements: rwasm::N_MAX_TABLE_SIZE.into(),
        min_element_segments: 3,
        min_data_segments: 1,
        export_everything: true,
        ..smith::Config::default()
    };
    // the generator can panic on bytes that it has no use for
    let generate = std::panic::AssertUnwindSafe(|| smith::Module::new(config, u));
    let module = std::panic::catch_unwind(generate).ok()?.ok()?;
    Some(module.to_bytes())
}

/// A function that a module exports, with params and results that are integers.
#[derive(Debug, Clone)]
pub struct Export {
    pub name: String,
    pub params: Vec<WasmType>,
    pub results: Vec<WasmType>,
}

/// The first exports of a module that Wasmtime takes.
pub fn exports(module: &wasmtime::Module) -> Vec<Export> {
    fn integers(types: impl Iterator<Item = wasmtime::ValType>) -> Option<Vec<WasmType>> {
        types
            .map(|ty| match ty {
                wasmtime::ValType::I32 => Some(WasmType::I32),
                wasmtime::ValType::I64 => Some(WasmType::I64),
                _ => None,
            })
            .collect()
    }
    let exports = module.exports().filter_map(|export| {
        let ty = export.ty().func()?.clone();
        Some(Export {
            name: export.name().to_owned(),
            params: integers(ty.params())?,
            results: integers(ty.results())?,
        })
    });
    exports.take(MAX_EXPORTS).collect()
}

/// Compiles `wasm` for v2 with an entry for each of `exports`.
///
/// # Errors
///
/// The compiler's.
pub fn compile(wasm: &[u8], exports: &[Export], fuel: FuelConfig) -> Result<Module, v2::Error> {
    let types: Vec<[EntryType; 1]> = exports
        .iter()
        .map(|it| [(&it.params[..], &it.results[..])])
        .collect();
    let entries: Vec<(&str, &[EntryType])> = exports
        .iter()
        .zip(&types)
        .map(|(it, ty)| (&it.name[..], &ty[..]))
        .collect();
    let compiled = Module::compile(
        wasm,
        Entry::Typed(&entries),
        MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &linker(),
        Some(fuel),
        Source::LeftOut,
    )?;
    assert_eq!(Module::decode(&compiled.bytes)?, compiled.module);
    Ok(compiled.module)
}

/// Any values of `types`.
pub fn values(
    u: &mut Unstructured<'_>,
    types: &[WasmType],
) -> libfuzzer_sys::arbitrary::Result<Vec<Value>> {
    types
        .iter()
        .map(|ty| {
            Ok(match ty {
                WasmType::I64 => Value::I64(u.arbitrary()?),
                _ => Value::I32(u.arbitrary()?),
            })
        })
        .collect()
}

/// `values` as the words of v2, the low one of an i64 first.
pub fn words(values: &[Value]) -> Vec<UntypedValue> {
    let mut words = Vec::new();
    for value in values {
        match value {
            Value::I32(value) => words.push((*value).into()),
            Value::I64(value) => {
                words.push((*value as u32).into());
                words.push(((*value >> 32) as u32).into());
            }
            other => unreachable!("{other:?} is no integer"),
        }
    }
    words
}

/// A zero of each type.
pub fn zeros(types: &[WasmType]) -> Vec<Value> {
    types
        .iter()
        .map(|ty| match ty {
            WasmType::I64 => Value::I64(0),
            _ => Value::I32(0),
        })
        .collect()
}

/// What a call left: its results or trap, the fuel and the memory.
#[derive(PartialEq)]
pub struct Left {
    pub end: Result<Vec<UntypedValue>, TrapCode>,
    pub fuel: Option<u64>,
    pub memory: Vec<u8>,
}

/// # Panics
///
/// If the two differ.
pub fn assert_same(what: &str, wasm: &[u8], left: &Left, right: &Left) {
    assert!(
        left == right,
        "{what}: {:?} with fuel {:?}, and {:?} with fuel {:?}; memories equal: {}\nwasm={}",
        left.end,
        left.fuel,
        right.end,
        right.fuel,
        left.memory == right.memory,
        hex::encode(wasm)
    );
}
