use crate::{
    wasmtime::{
        compile_wasmtime_module, compile_wasmtime_module_on, deserialize_wasmtime_module,
        WasmtimeCaller, WasmtimeExecutor, WasmtimeModule,
    },
    CompilationConfig, CompilationError, ImportLinker, ImportName, StoreTr, SysFuncIdx, TrapCode,
    Value, N_BYTES_PER_MEMORY_PAGE,
};
use rwasm_fuel_policy::{LinearFuelParams, QuadraticFuelParams, SyscallFuelParams};
use std::sync::Arc;
use wasmtime::Module;

/// The host of a module without imports.
fn no_host(
    _: &mut WasmtimeCaller<'_, ()>,
    _: SysFuncIdx,
    _: &[Value],
    _: &mut [Value],
) -> Result<(), TrapCode> {
    Err(TrapCode::UnknownExternalFunction)
}

const DIVISOR: u64 = 10;
const WORD_COST: u64 = 0;

fn get_test_wasmtime_module() -> (WasmtimeModule, Arc<ImportLinker>) {
    let wasm_binary = wat::parse_str(
        r#"
            (module
              (func $default_call (import "call" "linear") (param i32))
              (func $quadratic_call (import "call" "quadratic") (param i32))
              (func (export "main")
                (i32.const 300)
                (call $default_call)
              )
              (func (export "main_with_quadratic")
                (i32.const 300)
                (call $quadratic_call)
              )
              (func (export "main_with_overflow")
                (i32.const 134_217_729)
                (call $default_call)
              )
              (func (export "main_quadratic_with_overflow")
                (i32.const 1_310_721)
                (call $quadratic_call)
              )
            )
            "#,
    )
    .unwrap();
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("call", "quadratic"),
        0xdd,
        SyscallFuelParams::QuadraticFuel(QuadraticFuelParams {
            local_depth: 1,
            word_cost: WORD_COST as u32,
            divisor: DIVISOR as u32,
            fuel_denom_rate: 1,
        }),
        &[wasmparser::ValType::I32],
        &[],
    );

    import_linker.insert_function(
        ImportName::new("call", "linear"),
        0xee,
        SyscallFuelParams::LinearFuel(LinearFuelParams {
            base_fuel: 7,
            param_index: 1,
            word_cost: 5,
        }),
        &[wasmparser::ValType::I32],
        &[],
    );

    let import_linker = Arc::new(import_linker);
    // run with wasmtime
    let compilation_config = CompilationConfig::default()
        .with_consume_fuel(true)
        .with_builtins_consume_fuel(true)
        .with_import_linker(import_linker.clone());

    (
        compile_wasmtime_module(compilation_config, wasm_binary).unwrap(),
        import_linker,
    )
}

#[test]
fn test_call_with_charging_quadratic_wasmtime() {
    let (module, import_linker) = get_test_wasmtime_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker.clone(),
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(100_000),
        None,
    )
    .unwrap();

    wasmtime_worker
        .execute("main_with_quadratic", &[], &mut [])
        .unwrap();
    let words = 300_u64.div_ceil(32);
    assert_eq!(
        wasmtime_worker.store.get_fuel().unwrap(),
        100_000 - (1 + 1 + 10 + WORD_COST * words + words * words / DIVISOR)
    );
}

#[test]
fn test_call_with_charging_linear_wasmtime() {
    let (module, import_linker) = get_test_wasmtime_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker.clone(),
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(100_000),
        None,
    )
    .unwrap();

    wasmtime_worker.execute("main", &[], &mut []).unwrap();
    assert_eq!(
        wasmtime_worker.store.get_fuel().unwrap(),
        100_000 - (1 + 1 + 10 + 10 * 5 + 7)
    );
}

#[test]
fn test_call_with_charging_param_overflow_wasmtime() {
    let (module, import_linker) = get_test_wasmtime_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker.clone(),
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(100_000),
        None,
    )
    .unwrap();

    let err = wasmtime_worker
        .execute("main_with_overflow", &[], &mut [])
        .unwrap_err();
    assert_eq!(err, TrapCode::IntegerOverflow);
    let err = wasmtime_worker
        .execute("main_quadratic_with_overflow", &[], &mut [])
        .unwrap_err();
    assert_eq!(err, TrapCode::IntegerOverflow);
}

#[test]
fn test_wasmtime_executor_missing_entrypoint_returns_trap() {
    let (module, import_linker) = get_test_wasmtime_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(100_000),
        None,
    )
    .unwrap();

    let err = wasmtime_worker
        .execute("missing_export", &[], &mut [])
        .unwrap_err();
    assert_eq!(err, TrapCode::UnknownExternalFunction);
}

/// A module loaded back from `wasmtime::Module::serialize` output carries the same syscall fuel
/// schedule as a freshly compiled one, so its imports are charged identically; `into_module`
/// hands the bare Wasmtime module back to callers that only need the compiled code.
#[test]
fn test_deserialized_module_keeps_its_syscall_fuel_schedule() {
    let (module, import_linker) = get_test_wasmtime_module();
    let compilation_config = CompilationConfig::default()
        .with_consume_fuel(true)
        .with_builtins_consume_fuel(true)
        .with_import_linker(import_linker.clone());
    let serialized = module.serialize().unwrap();
    // SAFETY: the bytes were produced by `serialize` on this very build a moment ago.
    let restored = unsafe { deserialize_wasmtime_module(compilation_config, &serialized) }.unwrap();
    assert_eq!(restored.syscall_fuel(), module.syscall_fuel());
    assert_eq!(restored.syscall_fuel().len(), 2);

    let mut wasmtime_worker = WasmtimeExecutor::new(
        restored,
        import_linker,
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(100_000),
        None,
    )
    .unwrap();
    wasmtime_worker.execute("main", &[], &mut []).unwrap();
    assert_eq!(
        wasmtime_worker.store.get_fuel().unwrap(),
        100_000 - (1 + 1 + 10 + 10 * 5 + 7)
    );

    let bare = module.into_module();
    assert!(bare.exports().any(|export| export.name() == "main"));
}

fn get_test_memory_module() -> (WasmtimeModule, Arc<ImportLinker>) {
    let wasm_binary = wat::parse_str(
        r#"
            (module
              (func $read (import "host" "read") (param i32 i32))
              (memory (export "memory") 1)
              (data (i32.const 0) "\01\02\03\04")
              (func (export "read_ok")
                (i32.const 0)
                (i32.const 4)
                (call $read)
              )
              (func (export "read_oob")
                (i32.const 65536)
                (i32.const 1)
                (call $read)
              )
            )
            "#,
    )
    .unwrap();
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("host", "read"),
        0xab,
        SyscallFuelParams::default(),
        &[wasmparser::ValType::I32, wasmparser::ValType::I32],
        &[],
    );
    let import_linker = Arc::new(import_linker);
    let compilation_config = CompilationConfig::default().with_import_linker(import_linker.clone());

    (
        compile_wasmtime_module(compilation_config, wasm_binary).unwrap(),
        import_linker,
    )
}

fn get_test_module_without_memory() -> (WasmtimeModule, Arc<ImportLinker>) {
    let wasm_binary = wat::parse_str(
        r#"
            (module
              (func $read (import "host" "read") (param i32 i32))
              (func (export "read_missing_memory")
                (i32.const 0)
                (i32.const 1)
                (call $read)
              )
            )
            "#,
    )
    .unwrap();
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("host", "read"),
        0xab,
        SyscallFuelParams::default(),
        &[wasmparser::ValType::I32, wasmparser::ValType::I32],
        &[],
    );
    let import_linker = Arc::new(import_linker);
    let compilation_config = CompilationConfig::default().with_import_linker(import_linker.clone());

    (
        compile_wasmtime_module(compilation_config, wasm_binary).unwrap(),
        import_linker,
    )
}

fn read_memory_syscall(
    caller: &mut WasmtimeCaller<'_, Vec<u8>>,
    _sys_func_idx: u32,
    params: &[Value],
    _result: &mut [Value],
) -> Result<(), TrapCode> {
    let offset = match params[0] {
        Value::I32(value) => value as usize,
        _ => unreachable!("unexpected offset type"),
    };
    let length = match params[1] {
        Value::I32(value) => value as usize,
        _ => unreachable!("unexpected length type"),
    };
    let bytes = caller.memory_read_into_vec(offset, length)?;
    caller.data_mut().extend(bytes);
    Ok(())
}

#[test]
fn test_wasmtime_caller_missing_memory_returns_trap() {
    let (module, import_linker) = get_test_module_without_memory();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .unwrap();

    assert_eq!(
        wasmtime_worker
            .execute("read_missing_memory", &[], &mut [])
            .unwrap_err(),
        TrapCode::MemoryOutOfBounds
    );
}

/// A module without memory snapshots as the zero-page memory the rwasm VM gives it.
#[test]
fn test_wasmtime_snapshot_missing_memory_is_empty() {
    let (module, import_linker) = get_test_module_without_memory();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .unwrap();

    assert_eq!(wasmtime_worker.snapshot_memory(), Ok(Vec::new()));
}

#[test]
fn test_wasmtime_executor_memory_read_into_vec_checks_bounds_before_allocating() {
    let (module, import_linker) = get_test_memory_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .unwrap();

    assert_eq!(
        wasmtime_worker.memory_read_into_vec(0, 4).unwrap(),
        vec![1, 2, 3, 4]
    );
    assert_eq!(
        wasmtime_worker
            .memory_read_into_vec(N_BYTES_PER_MEMORY_PAGE as usize, 1)
            .unwrap_err(),
        TrapCode::MemoryOutOfBounds
    );
    assert_eq!(
        wasmtime_worker
            .memory_read_into_vec(usize::MAX, 1)
            .unwrap_err(),
        TrapCode::MemoryOutOfBounds
    );
}

#[test]
fn test_wasmtime_caller_memory_read_into_vec_checks_bounds_before_allocating() {
    let (module, import_linker) = get_test_memory_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .unwrap();

    wasmtime_worker.execute("read_ok", &[], &mut []).unwrap();
    assert_eq!(wasmtime_worker.data(), &[1, 2, 3, 4]);
    assert_eq!(
        wasmtime_worker
            .execute("read_oob", &[], &mut [])
            .unwrap_err(),
        TrapCode::MemoryOutOfBounds
    );
}

fn get_test_module_without_engine_fuel() -> (WasmtimeModule, Arc<ImportLinker>) {
    let wasm_binary = wat::parse_str(
        r#"
            (module
              (func $probe (import "host" "probe"))
              (memory (export "memory") 1)
              (func (export "main"))
              (func (export "probe") (call $probe))
            )
            "#,
    )
    .unwrap();
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("host", "probe"),
        0xef,
        SyscallFuelParams::default(),
        &[],
        &[],
    );
    let import_linker = Arc::new(import_linker);
    let compilation_config = CompilationConfig::default()
        .with_consume_fuel(false)
        .with_import_linker(import_linker.clone());
    (
        compile_wasmtime_module(compilation_config, wasm_binary).unwrap(),
        import_linker,
    )
}

#[test]
fn test_wasmtime_fuel_accessors_use_engine_metering_when_enabled() {
    let (module, import_linker) = get_test_wasmtime_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(100_000),
        None,
    )
    .unwrap();

    assert_eq!(wasmtime_worker.remaining_fuel(), Some(100_000));
    wasmtime_worker.try_consume_fuel(10).unwrap();
    assert_eq!(wasmtime_worker.store.get_fuel().unwrap(), 99_990);
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(99_990));
    assert_eq!(
        wasmtime_worker.try_consume_fuel(100_000).unwrap_err(),
        TrapCode::OutOfFuel
    );
    wasmtime_worker.reset_fuel(5);
    assert_eq!(wasmtime_worker.store.get_fuel().unwrap(), 5);
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(5));
}

#[test]
fn test_wasmtime_fuel_accessors_use_soft_counter_when_engine_metering_is_off() {
    let (module, import_linker) = get_test_module_without_engine_fuel();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> { Ok(()) },
        Some(1_000),
        None,
    )
    .unwrap();

    assert!(wasmtime_worker.store.get_fuel().is_err());
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(1_000));
    wasmtime_worker.try_consume_fuel(600).unwrap();
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(400));
    assert_eq!(
        wasmtime_worker.try_consume_fuel(401).unwrap_err(),
        TrapCode::OutOfFuel
    );
    wasmtime_worker.reset_fuel(7);
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(7));
    wasmtime_worker.execute("main", &[], &mut []).unwrap();
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(7));
}

#[test]
fn test_wasmtime_executor_exports_follow_the_instance() {
    let (memory_module, import_linker) = get_test_memory_module();
    let module_without_memory = compile_wasmtime_module_on(
        memory_module.engine(),
        CompilationConfig::default().with_import_linker(import_linker.clone()),
        wat::parse_str(
            r#"
            (module
              (func $read (import "host" "read") (param i32 i32))
              (func (export "read_missing_memory")
                (i32.const 0)
                (i32.const 1)
                (call $read)
              )
            )
            "#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        memory_module.clone(),
        import_linker,
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .unwrap();
    wasmtime_worker.execute("read_ok", &[], &mut []).unwrap();
    assert_eq!(wasmtime_worker.data(), &[1, 2, 3, 4]);

    // Re-instantiating through the executor swaps both the function table and the memory.
    wasmtime_worker.instantiate(&module_without_memory).unwrap();
    assert_eq!(
        wasmtime_worker
            .execute("read_missing_memory", &[], &mut [])
            .unwrap_err(),
        TrapCode::MemoryOutOfBounds
    );
    assert_eq!(
        wasmtime_worker
            .execute("read_ok", &[], &mut [])
            .unwrap_err(),
        TrapCode::UnknownExternalFunction
    );
    assert_eq!(
        wasmtime_worker.memory_read_into_vec(0, 1).unwrap_err(),
        TrapCode::MemoryOutOfBounds
    );

    // Instantiating the first module again brings its exports and memory back.
    let replaced = wasmtime_worker.instance();
    wasmtime_worker.instantiate(&memory_module).unwrap();
    assert_ne!(wasmtime_worker.instance(), replaced);
    wasmtime_worker.execute("read_ok", &[], &mut []).unwrap();
    assert_eq!(wasmtime_worker.data(), &[1, 2, 3, 4, 1, 2, 3, 4]);
    assert_eq!(
        wasmtime_worker.memory_read_into_vec(0, 4).unwrap(),
        vec![1, 2, 3, 4]
    );
}

fn get_test_numeric_marshalling_module() -> (WasmtimeModule, Arc<ImportLinker>) {
    let wasm_binary = wat::parse_str(
        r#"
            (module
              (func $mix (import "host" "mix") (param i32 i64 f32 f64) (result i64))
              (func (export "main") (result i64)
                (i32.const -7)
                (i64.const 0x1_0000_0000)
                (f32.const 1.5)
                (f64.const -2.25)
                (call $mix)
              )
              (func (export "add") (param i32 i32) (result i32)
                (i32.add (local.get 0) (local.get 1))
              )
              (func (export "pass_f64") (param f64) (result f64)
                (local.get 0)
              )
              (func (export "widen") (param i32) (result i64)
                (i64.extend_i32_s (local.get 0))
              )
              (func (export "mix_params") (param i32 i64) (result i64)
                (call $mix (local.get 0) (local.get 1) (f32.const 0) (f64.const 0))
              )
              (func (export "pass_f32") (param f32) (result f32)
                (local.get 0)
              )
            )
            "#,
    )
    .unwrap();
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("host", "mix"),
        0xcd,
        SyscallFuelParams::default(),
        &[
            wasmparser::ValType::I32,
            wasmparser::ValType::I64,
            wasmparser::ValType::F32,
            wasmparser::ValType::F64,
        ],
        &[wasmparser::ValType::I64],
    );
    let import_linker = Arc::new(import_linker);
    let compilation_config = CompilationConfig::default().with_import_linker(import_linker.clone());
    (
        compile_wasmtime_module(compilation_config, wasm_binary).unwrap(),
        import_linker,
    )
}

/// Folds every parameter into one `i64` so the test can check each value arrived intact.
fn mix_syscall(
    _caller: &mut WasmtimeCaller<'_, ()>,
    sys_func_idx: u32,
    params: &[Value],
    result: &mut [Value],
) -> Result<(), TrapCode> {
    assert_eq!(sys_func_idx, 0xcd);
    let [Value::I32(a), Value::I64(b), Value::F32(c), Value::F64(d)] = params else {
        panic!("unexpected parameter types: {params:?}");
    };
    assert_eq!(c.to_bits(), 1.5f32.to_bits());
    assert_eq!(d.to_bits(), (-2.25f64).to_bits());
    result[0] = Value::I64(*a as i64 + *b + c.to_bits() as i64 + d.to_bits() as i64);
    Ok(())
}

#[test]
fn test_wasmtime_numeric_imports_round_trip_through_raw_slots() {
    let (module, import_linker) = get_test_numeric_marshalling_module();
    let mut wasmtime_worker =
        WasmtimeExecutor::new(module, import_linker, (), mix_syscall, Some(100_000), None).unwrap();

    let mut result = [Value::I64(0)];
    wasmtime_worker.execute("main", &[], &mut result).unwrap();
    assert_eq!(
        result[0],
        Value::I64(-7 + 0x1_0000_0000 + 1.5f32.to_bits() as i64 + (-2.25f64).to_bits() as i64)
    );
}

#[test]
fn test_wasmtime_numeric_exports_marshal_params_and_results() {
    let (module, import_linker) = get_test_numeric_marshalling_module();
    let mut wasmtime_worker =
        WasmtimeExecutor::new(module, import_linker, (), mix_syscall, Some(100_000), None).unwrap();

    let mut result = [Value::I32(0)];
    wasmtime_worker
        .execute("add", &[Value::I32(40), Value::I32(2)], &mut result)
        .unwrap();
    assert_eq!(result[0], Value::I32(42));

    // Float values pass through untouched (float arithmetic itself is disabled by the engine).
    let mut result = [Value::F64(crate::F64::from_bits(0))];
    wasmtime_worker
        .execute(
            "pass_f64",
            &[Value::F64(crate::F64::from_bits((-2.25f64).to_bits()))],
            &mut result,
        )
        .unwrap();
    assert_eq!(
        result[0],
        Value::F64(crate::F64::from_bits((-2.25f64).to_bits()))
    );

    let mut result = [Value::I64(0)];
    wasmtime_worker
        .execute("widen", &[Value::I32(-1)], &mut result)
        .unwrap();
    assert_eq!(result[0], Value::I64(-1));

    let mut result = [Value::F32(crate::F32::from_bits(0))];
    wasmtime_worker
        .execute(
            "pass_f32",
            &[Value::F32(crate::F32::from_bits(1.5f32.to_bits()))],
            &mut result,
        )
        .unwrap();
    assert_eq!(
        result[0],
        Value::F32(crate::F32::from_bits(1.5f32.to_bits()))
    );

    // Mismatched arity or types are rejected before the call, as the checked path did.
    let mut result = [Value::I32(0)];
    assert_eq!(
        wasmtime_worker
            .execute("add", &[Value::I32(1)], &mut result)
            .unwrap_err(),
        TrapCode::IllegalOpcode
    );
    assert_eq!(
        wasmtime_worker
            .execute("add", &[Value::I64(1), Value::I32(1)], &mut result)
            .unwrap_err(),
        TrapCode::IllegalOpcode
    );
}

#[test]
fn test_wasmtime_raw_import_rejects_mistyped_syscall_results() {
    let (module, import_linker) = get_test_numeric_marshalling_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |_caller, _sys_func_idx, _params, result| -> Result<(), TrapCode> {
            result[0] = Value::I32(1);
            Ok(())
        },
        Some(100_000),
        None,
    )
    .unwrap();

    let mut result = [Value::I64(0)];
    assert_eq!(
        wasmtime_worker
            .execute("main", &[], &mut result)
            .unwrap_err(),
        TrapCode::BadSignature
    );
}

#[test]
fn test_wasmtime_raw_import_halt_is_a_controlled_exit() {
    let (module, import_linker) = get_test_numeric_marshalling_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |_caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> {
            Err(TrapCode::ExecutionHalted)
        },
        Some(100_000),
        None,
    )
    .unwrap();

    let mut result = [Value::I64(0)];
    wasmtime_worker.execute("main", &[], &mut result).unwrap();
    assert_eq!(result[0], Value::I64(0));

    // The halted export never wrote its result, so the caller must not see the parameter bits
    // that are still in the shared slots.
    let mut result = [Value::I64(0)];
    wasmtime_worker
        .execute("mix_params", &[Value::I32(-1), Value::I64(5)], &mut result)
        .unwrap();
    assert_eq!(result[0], Value::I64(0));
}

#[test]
fn test_wasmtime_caller_fuel_accessors_use_engine_metering_when_enabled() {
    let (module, import_linker) = get_test_wasmtime_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> {
            let before = caller.remaining_fuel().unwrap();
            caller.try_consume_fuel(1_000)?;
            assert_eq!(caller.remaining_fuel(), Some(before - 1_000));
            caller.reset_fuel(500);
            assert_eq!(caller.remaining_fuel(), Some(500));
            // Overspending the engine counter is reported, not saturated.
            assert_eq!(
                caller.try_consume_fuel(501).unwrap_err(),
                TrapCode::OutOfFuel
            );
            Ok(())
        },
        Some(100_000),
        None,
    )
    .unwrap();

    wasmtime_worker.execute("main", &[], &mut []).unwrap();
    // Only the instructions after the import call are charged against the reset budget.
    let remaining = wasmtime_worker.store.get_fuel().unwrap();
    assert!(
        (450..=500).contains(&remaining),
        "remaining fuel {remaining}"
    );
}

#[test]
fn test_wasmtime_caller_fuel_accessors_use_soft_counter_when_engine_metering_is_off() {
    let (module, import_linker) = get_test_module_without_engine_fuel();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        0u32,
        |caller, _sys_func_idx, _params, _result| -> Result<(), TrapCode> {
            match *caller.data() {
                0 => {
                    assert_eq!(caller.remaining_fuel(), Some(1_000));
                    caller.try_consume_fuel(600)?;
                    assert_eq!(caller.remaining_fuel(), Some(400));
                    caller.reset_fuel(7);
                    assert_eq!(caller.remaining_fuel(), Some(7));
                    *caller.data_mut() = 1;
                    Ok(())
                }
                _ => caller.try_consume_fuel(8),
            }
        },
        Some(1_000),
        None,
    )
    .unwrap();

    wasmtime_worker.execute("probe", &[], &mut []).unwrap();
    assert_eq!(wasmtime_worker.remaining_fuel(), Some(7));
    // The second probe overspends the soft counter, which surfaces as an out-of-fuel trap.
    assert_eq!(
        wasmtime_worker.execute("probe", &[], &mut []).unwrap_err(),
        TrapCode::OutOfFuel
    );
}

#[test]
fn test_wasmtime_executor_reports_instantiation_errors() {
    let (module, import_linker) = get_test_memory_module();
    // compiled against a linker that knows the import, instantiated with the one that does not
    let mut linking_linker = ImportLinker::default();
    linking_linker.insert_function(
        ImportName::new("missing", "import"),
        0xac,
        SyscallFuelParams::default(),
        &[],
        &[],
    );
    let unlinked_module = compile_wasmtime_module_on(
        module.engine(),
        CompilationConfig::default().with_import_linker(Arc::new(linking_linker)),
        wat::parse_str(
            r#"
            (module
              (func $missing (import "missing" "import"))
              (func (export "main") (call $missing))
            )
            "#,
        )
        .unwrap(),
    )
    .unwrap();

    assert!(WasmtimeExecutor::try_new(
        unlinked_module.clone(),
        import_linker.clone(),
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .is_err());

    // A failed re-instantiation leaves the executor on its previous instance.
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        Vec::new(),
        read_memory_syscall,
        Some(100_000),
        None,
    )
    .unwrap();
    assert!(wasmtime_worker.instantiate(&unlinked_module).is_err());
    wasmtime_worker.execute("read_ok", &[], &mut []).unwrap();
    assert_eq!(wasmtime_worker.data(), &[1, 2, 3, 4]);
}

#[test]
fn test_wasmtime_caller_writes_guest_memory_through_the_cached_handle() {
    let (module, import_linker) = get_test_memory_module();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        Vec::<u8>::new(),
        |caller, _sys_func_idx, params, _result| -> Result<(), TrapCode> {
            let offset = params[0].i32().unwrap() as usize;
            caller.memory_write(offset, &[9, 8, 7, 6])?;
            assert_eq!(
                caller.memory_write(N_BYTES_PER_MEMORY_PAGE as usize, &[1]),
                Err(TrapCode::MemoryOutOfBounds)
            );
            Ok(())
        },
        Some(100_000),
        None,
    )
    .unwrap();

    wasmtime_worker.execute("read_ok", &[], &mut []).unwrap();
    assert_eq!(
        wasmtime_worker.memory_read_into_vec(0, 4).unwrap(),
        vec![9, 8, 7, 6]
    );
}

#[test]
fn test_wasmtime_raw_imports_return_float_results() {
    let wasm_binary = wat::parse_str(
        r#"
            (module
              (func $f32r (import "host" "f32r") (result f32))
              (func $f64r (import "host" "f64r") (result f64))
              (func (export "main") (result f64)
                (drop (call $f32r))
                (call $f64r)
              )
            )
            "#,
    )
    .unwrap();
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("host", "f32r"),
        0x32,
        SyscallFuelParams::default(),
        &[],
        &[wasmparser::ValType::F32],
    );
    import_linker.insert_function(
        ImportName::new("host", "f64r"),
        0x64,
        SyscallFuelParams::default(),
        &[],
        &[wasmparser::ValType::F64],
    );
    let import_linker = Arc::new(import_linker);
    let compilation_config = CompilationConfig::default().with_import_linker(import_linker.clone());
    let module = compile_wasmtime_module(compilation_config, wasm_binary).unwrap();
    let mut wasmtime_worker = WasmtimeExecutor::new(
        module,
        import_linker,
        (),
        |_caller, sys_func_idx, _params, result| -> Result<(), TrapCode> {
            result[0] = match sys_func_idx {
                0x32 => Value::F32(crate::F32::from_bits(1.5f32.to_bits())),
                0x64 => Value::F64(crate::F64::from_bits((-2.25f64).to_bits())),
                _ => unreachable!(),
            };
            Ok(())
        },
        Some(100_000),
        None,
    )
    .unwrap();

    let mut result = [Value::F64(crate::F64::from_bits(0))];
    wasmtime_worker.execute("main", &[], &mut result).unwrap();
    assert_eq!(
        result[0],
        Value::F64(crate::F64::from_bits((-2.25f64).to_bits()))
    );
}

/// No export is asked for as an entry when a module is compiled, so one with a reference in its
/// signature reaches the executor. It gives a null reference as such, and passes a reference
/// parameter through by nullness (`funcref`) or by index (`externref`).
#[test]
fn reference_typed_export_reports_a_null_reference() {
    use crate::{ExternRef, FuncRef};
    let wasm = wat::parse_str(
        r#"(module
            (func (export "main") (result funcref) ref.null func)
            (func (export "numeric") (result i32) i32.const 7)
            (func (export "funcref_id") (param funcref) (result funcref) local.get 0)
            (func (export "externref_id") (param externref) (result externref) local.get 0)
            (func (export "non_null") (result funcref) ref.func 0))"#,
    )
    .unwrap();
    let module = compile_wasmtime_module(CompilationConfig::default(), wasm).unwrap();
    let mut executor = WasmtimeExecutor::new(
        module,
        Arc::new(ImportLinker::default()),
        (),
        no_host,
        None,
        None,
    )
    .unwrap();
    let mut result = [Value::I32(0)];
    executor.execute("main", &[], &mut result).unwrap();
    assert_eq!(result, [Value::FuncRef(FuncRef::null())]);
    executor.execute("numeric", &[], &mut result).unwrap();
    assert_eq!(result, [Value::I32(7)]);
    executor
        .execute(
            "funcref_id",
            &[Value::FuncRef(FuncRef::null())],
            &mut result,
        )
        .unwrap();
    assert_eq!(result, [Value::FuncRef(FuncRef::null())]);
    for index in [0, 5] {
        executor
            .execute(
                "externref_id",
                &[Value::ExternRef(ExternRef::new(index))],
                &mut result,
            )
            .unwrap();
        assert_eq!(result, [Value::ExternRef(ExternRef::new(index))]);
    }
    // a result buffer of another length than the signature is the same mismatch as on the raw path
    assert_eq!(
        executor.execute("main", &[], &mut []),
        Err(TrapCode::IllegalOpcode)
    );
    // a non-null function reference has no counterpart on this backend: a parameter is refused
    // before the call, a result after it, and the buffer keeps what it held
    let mut result = [Value::I32(-1)];
    assert_eq!(
        executor.execute(
            "funcref_id",
            &[Value::FuncRef(FuncRef::new(3))],
            &mut result
        ),
        Err(TrapCode::IllegalOpcode)
    );
    assert_eq!(
        executor.execute("non_null", &[], &mut result),
        Err(TrapCode::IllegalOpcode)
    );
    assert_eq!(result, [Value::I32(-1)]);
}

/// The store limiter follows the compile-time page cap of the module it runs, and a replacement
/// instantiated through `instantiate` brings its own cap.
#[test]
fn memory_grow_follows_the_compile_time_page_cap_of_the_live_module() {
    let wasm = wat::parse_str(
        r#"(module (memory (export "memory") 1)
            (func (export "main") (param i32) (result i32) (memory.grow (local.get 0))))"#,
    )
    .unwrap();
    let compile = |max_allowed_memory_pages: u32| {
        compile_wasmtime_module(
            CompilationConfig::default().with_max_allowed_memory_pages(max_allowed_memory_pages),
            &wasm,
        )
        .unwrap()
    };
    let grow = |executor: &mut WasmtimeExecutor<()>, delta: i32| {
        let mut result = [Value::I32(0)];
        executor
            .execute("main", &[Value::I32(delta)], &mut result)
            .unwrap();
        result[0].i32().unwrap()
    };
    let mut executor = WasmtimeExecutor::new(
        compile(2),
        Arc::new(ImportLinker::default()),
        (),
        no_host,
        None,
        None,
    )
    .unwrap();
    assert_eq!(grow(&mut executor, 2), -1);
    assert_eq!(grow(&mut executor, 1), 1);
    assert_eq!(grow(&mut executor, 1), -1);

    // the replacement may grow to its own cap, the run-time cap still applies on top
    let replacement = compile_wasmtime_module_on(
        executor.store.engine(),
        CompilationConfig::default().with_max_allowed_memory_pages(4),
        &wasm,
    )
    .unwrap();
    executor.instantiate(&replacement).unwrap();
    assert_eq!(grow(&mut executor, 4), -1);
    assert_eq!(grow(&mut executor, 3), 1);
    assert_eq!(grow(&mut executor, 1), -1);
    let mut executor = WasmtimeExecutor::new(
        compile(4),
        Arc::new(ImportLinker::default()),
        (),
        no_host,
        None,
        Some(3),
    )
    .unwrap();
    assert_eq!(grow(&mut executor, 3), -1);
    assert_eq!(grow(&mut executor, 2), 1);
}

/// A module whose instantiation fails must be reported as a trap, never as a panic: the input reaching `WasmtimeExecutor::new` is not pre-validated against
/// the import linker or the store limits.
mod instantiation_failures {
    use super::*;

    fn compile(wat: &str, config: CompilationConfig) -> WasmtimeModule {
        compile_wasmtime_module(config, wat::parse_str(wat).unwrap()).unwrap()
    }

    fn instantiate(
        module: WasmtimeModule,
        max_allowed_memory_pages: Option<u32>,
    ) -> Result<(), TrapCode> {
        WasmtimeExecutor::new(
            module,
            Arc::new(ImportLinker::default()),
            (),
            no_host,
            None,
            max_allowed_memory_pages,
        )
        .map(|_| ())
    }

    /// The module is compiled against a linker that knows the import, without which it is refused,
    /// and instantiated with one that does not.
    #[test]
    fn unresolved_import_is_unknown_external_function() {
        let mut import_linker = ImportLinker::default();
        import_linker.insert_function(
            ImportName::new("host", "missing"),
            1,
            SyscallFuelParams::default(),
            &[],
            &[],
        );
        let module = compile(
            r#"(module (func (import "host" "missing")) (func (export "main")))"#,
            CompilationConfig::default().with_import_linker(Arc::new(import_linker)),
        );
        assert_eq!(
            instantiate(module, None),
            Err(TrapCode::UnknownExternalFunction)
        );
    }

    #[test]
    fn initial_memory_above_the_store_limit_is_memory_out_of_bounds() {
        let module = compile(
            r#"(module (memory 2) (func (export "main")))"#,
            CompilationConfig::default(),
        );
        assert_eq!(
            instantiate(module.clone(), Some(1)),
            Err(TrapCode::MemoryOutOfBounds)
        );
        // the same module instantiates once the store permits its initial memory
        assert_eq!(instantiate(module, Some(2)), Ok(()));
    }

    #[test]
    fn try_new_keeps_the_trap_code_as_error_context() {
        let module = compile(
            r#"(module (memory 2) (func (export "main")))"#,
            CompilationConfig::default(),
        );
        let err = WasmtimeExecutor::try_new(
            module,
            Arc::new(ImportLinker::default()),
            (),
            no_host,
            None,
            Some(1),
        )
        .err()
        .expect("instantiation must fail");
        assert_eq!(
            err.downcast_ref::<TrapCode>(),
            Some(&TrapCode::MemoryOutOfBounds)
        );
    }

    /// A replacement that fails to instantiate leaves the previous module's store limits in
    /// place: the executor installs the replacement's compile-time cap before instantiating and
    /// has to put the previous limits back.
    #[test]
    fn failed_replacement_keeps_the_previous_store_limits() {
        let mut executor = WasmtimeExecutor::new(
            compile(
                r#"(module (memory (export "memory") 1)
                    (func (export "main") (param i32) (result i32)
                        (memory.grow (local.get 0))))"#,
                CompilationConfig::default().with_max_allowed_memory_pages(2),
            ),
            Arc::new(ImportLinker::default()),
            (),
            no_host,
            None,
            Some(3),
        )
        .unwrap();
        // five initial pages exceed the run-time cap of three; the replacement's own cap of
        // eight would let the live module grow to three pages if it stayed in place
        let replacement = compile_wasmtime_module_on(
            executor.store.engine(),
            CompilationConfig::default().with_max_allowed_memory_pages(8),
            wat::parse_str(r#"(module (memory (export "memory") 5) (func (export "main")))"#)
                .unwrap(),
        )
        .unwrap();
        let err = executor
            .instantiate(&replacement)
            .expect_err("instantiation must fail");
        assert_eq!(
            err.downcast_ref::<TrapCode>(),
            Some(&TrapCode::MemoryOutOfBounds)
        );
        let mut grow = |delta: i32| {
            let mut result = [Value::I32(0)];
            executor
                .execute("main", &[Value::I32(delta)], &mut result)
                .unwrap();
            result[0].i32().unwrap()
        };
        assert_eq!(grow(1), 1);
        assert_eq!(grow(1), -1, "the replacement's cap stayed in place");
    }
}

/// The store applies rWasm's table cap, so a module that reaches instantiation with an oversized
/// table (bypassing `compile_wasmtime_module`, e.g. through deserialization) fails with a trap.
#[test]
fn test_initial_table_above_the_cap_is_table_out_of_bounds() {
    use crate::N_MAX_TABLE_SIZE;
    let engine = compile_wasmtime_module(
        CompilationConfig::default(),
        wat::parse_str("(module)").unwrap(),
    )
    .unwrap()
    .engine()
    .clone();
    let wasm = wat::parse_str(format!(
        r#"(module (table {} funcref) (func (export "main")))"#,
        N_MAX_TABLE_SIZE + 1
    ))
    .unwrap();
    // the engine still needs the frame height of the one (empty) function
    let wasm = super::with_frame_heights_section(&wasm, &[0]);
    let module = Module::new(&engine, &wasm).unwrap();
    let err = WasmtimeExecutor::new(
        module.into(),
        Arc::new(ImportLinker::default()),
        (),
        no_host,
        None,
        None,
    )
    .err()
    .expect("instantiation must fail");
    assert_eq!(err, TrapCode::TableOutOfBounds);
}

/// The module cache keys on the compilation config as well as the caller's key: a module carries
/// the engine it was compiled with, so a cross-config hit would run on the first caller's fuel
/// schedule.
#[test]
fn test_module_cache_distinguishes_configs_under_one_key() {
    use crate::wasmtime::compile_wasmtime_module_cached;
    let wasm = wat::parse_str(r#"(module (func (export "main")))"#).unwrap();
    let key = [0x5a; 32];
    let metered = CompilationConfig::default().with_consume_fuel(true);
    let unmetered = CompilationConfig::default().with_consume_fuel(false);
    let metered_module = compile_wasmtime_module_cached(metered.clone(), &wasm, key).unwrap();
    let unmetered_module = compile_wasmtime_module_cached(unmetered, &wasm, key).unwrap();
    // a store meters fuel only if the module's engine was configured to
    let fuel_enabled =
        |module: &WasmtimeModule| wasmtime::Store::new(module.engine(), ()).get_fuel().is_ok();
    assert!(fuel_enabled(&metered_module));
    assert!(!fuel_enabled(&unmetered_module));
    // the same key with the same config is a cache hit
    let again = compile_wasmtime_module_cached(metered, &wasm, key).unwrap();
    assert!(wasmtime::Engine::same(
        metered_module.engine(),
        again.engine()
    ));
}

/// The key also holds the bytes: a host that keys by address and upgrades a contract in place runs
/// the new code.
#[test]
fn test_module_cache_distinguishes_bytes_under_one_key() {
    use crate::wasmtime::compile_wasmtime_module_cached;
    for expected in [11, 22] {
        let wasm = wat::parse_str(format!(
            r#"(module (func (export "main") (result i32) i32.const {expected}))"#
        ))
        .unwrap();
        let config = CompilationConfig::default();
        let module = compile_wasmtime_module_cached(config, &wasm, [0xa5; 32]).unwrap();
        let linker = Arc::new(ImportLinker::default());
        let mut executor = WasmtimeExecutor::new(module, linker, (), no_host, None, None).unwrap();
        let mut result = [Value::I32(0)];
        executor.execute("main", &[], &mut result).unwrap();
        assert_eq!(result[0].i32(), Some(expected));
    }
}

/// Syscall fuel is charged by the host trampoline, so every way of reaching an import pays it:
/// `call_indirect` and `return_call_indirect` through a table entry and an import exported as the
/// entrypoint. Cranelift could charge it at `call` sites only, which would leave all of these free.
#[test]
fn test_syscall_fuel_is_charged_on_every_dispatch_path() {
    const BASE: u64 = 1000;
    fn linker() -> Arc<ImportLinker> {
        let mut import_linker = ImportLinker::default();
        import_linker.insert_function(
            ImportName::new("env", "flat"),
            1,
            SyscallFuelParams::Const(BASE),
            &[],
            &[],
        );
        Arc::new(import_linker)
    }
    fn accept(
        _: &mut WasmtimeCaller<'_, ()>,
        _: u32,
        _: &[Value],
        _: &mut [Value],
    ) -> Result<(), TrapCode> {
        Ok(())
    }
    let cases = [
        ("call", "(func (export \"main\") call $flat)"),
        (
            "call_indirect",
            "(func (export \"main\") (call_indirect (type $t) (i32.const 0)))",
        ),
        (
            "return_call_indirect",
            "(func (export \"main\") (return_call_indirect (type $t) (i32.const 0)))",
        ),
        (
            "ref.func + table.set",
            "(func (export \"main\") (table.set 0 (i32.const 1) (ref.func $flat)) \
             (call_indirect (type $t) (i32.const 1)))",
        ),
        ("export-of-import", "(export \"main\" (func $flat))"),
    ];
    for (label, body) in cases {
        let wasm = wat::parse_str(format!(
            r#"(module
              (type $t (func))
              (import "env" "flat" (func $flat))
              (table 2 funcref)
              (elem (i32.const 0) $flat)
              {body})"#
        ))
        .unwrap();
        let config = CompilationConfig::default()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(true)
            .with_import_linker(linker());
        let module = compile_wasmtime_module(config, &wasm).unwrap();
        let mut executor =
            WasmtimeExecutor::new(module, linker(), (), accept, Some(100_000), None).unwrap();
        executor.execute("main", &[], &mut []).unwrap();
        let consumed = 100_000 - executor.remaining_fuel().unwrap();
        assert!(
            consumed >= BASE,
            "{label}: the syscall fuel must be charged, consumed only {consumed}"
        );
    }
}

/// The schedule belongs to the module: a bare `wasmtime::Module` charges no syscall fuel, and
/// re-instantiating a module compiled under another config swaps the schedule with it.
#[test]
fn test_syscall_fuel_schedule_follows_the_instantiated_module() {
    fn accept(
        _: &mut WasmtimeCaller<'_, ()>,
        _: u32,
        _: &[Value],
        _: &mut [Value],
    ) -> Result<(), TrapCode> {
        Ok(())
    }
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("env", "flat"),
        1,
        SyscallFuelParams::Const(1000),
        &[],
        &[],
    );
    let import_linker = Arc::new(import_linker);
    let wasm = wat::parse_str(
        r#"(module
          (import "env" "flat" (func $flat))
          (func (export "main") call $flat))"#,
    )
    .unwrap();
    let metered = compile_wasmtime_module(
        CompilationConfig::default()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(true)
            .with_import_linker(import_linker.clone()),
        &wasm,
    )
    .unwrap();
    // a store only instantiates modules of its own engine, so the variants share `metered`'s
    let unmetered = compile_wasmtime_module_on(
        metered.engine(),
        CompilationConfig::default()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(false)
            .with_import_linker(import_linker.clone()),
        &wasm,
    )
    .unwrap();
    let bare = WasmtimeModule::from(
        compile_wasmtime_module_on(
            metered.engine(),
            CompilationConfig::default()
                .with_consume_fuel(true)
                .with_builtins_consume_fuel(true)
                .with_import_linker(import_linker.clone()),
            &wasm,
        )
        .unwrap()
        .into_module(),
    );

    let consumed_by = |executor: &mut WasmtimeExecutor<()>| {
        executor.reset_fuel(100_000);
        executor.execute("main", &[], &mut []).unwrap();
        100_000 - executor.remaining_fuel().unwrap()
    };
    let mut executor = WasmtimeExecutor::new(
        metered.clone(),
        import_linker.clone(),
        (),
        accept,
        Some(100_000),
        None,
    )
    .unwrap();
    let with_schedule = consumed_by(&mut executor);
    assert!(with_schedule >= 1000, "metered module: {with_schedule}");

    executor.instantiate(&unmetered).unwrap();
    let without_schedule = consumed_by(&mut executor);
    assert_eq!(with_schedule - without_schedule, 1000, "unmetered module");

    executor.instantiate(&bare).unwrap();
    assert_eq!(consumed_by(&mut executor), without_schedule, "bare module");

    executor.instantiate(&metered).unwrap();
    assert_eq!(consumed_by(&mut executor), with_schedule, "metered again");
}

/// A schedule whose metered parameter does not name an `i32` parameter of the import is refused
/// at compile time, and again when the executor is built for a module that reached it under such a schedule (a deserialized module,
/// or a module paired with the schedule after compilation).
#[test]
fn test_misaddressed_syscall_fuel_parameter_is_rejected_at_instantiation() {
    fn linker(schedule: SyscallFuelParams) -> Arc<ImportLinker> {
        let mut import_linker = ImportLinker::default();
        import_linker.insert_function(
            ImportName::new("env", "lin"),
            1,
            schedule,
            &[wasmparser::ValType::I32],
            &[],
        );
        Arc::new(import_linker)
    }
    fn config(import_linker: &Arc<ImportLinker>) -> CompilationConfig {
        CompilationConfig::default()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(true)
            .with_import_linker(import_linker.clone())
    }
    let misaddressed = linker(SyscallFuelParams::LinearFuel(LinearFuelParams {
        base_fuel: 0,
        param_index: 2,
        word_cost: 1,
    }));
    let wasm = wat::parse_str(
        r#"(module
          (import "env" "lin" (func $lin (param i32)))
          (func (export "main") (i32.const 0) (call $lin)))"#,
    )
    .unwrap();
    let above_u32 = linker(SyscallFuelParams::Const(1 << 32));
    for linker in [&misaddressed, &above_u32] {
        match compile_wasmtime_module(config(linker), &wasm) {
            Err(CompilationError::Rwasm(error)) => {
                assert!(
                    matches!(*error, crate::v2::Error::ImportSchedule(_)),
                    "{error:?}"
                )
            }
            other => panic!("{other:?}"),
        }
    }
    let compiled = compile_wasmtime_module(config(&linker(SyscallFuelParams::Const(1))), &wasm)
        .unwrap()
        .into_module();
    let module = WasmtimeModule::new(compiled, &config(&misaddressed));
    let err = WasmtimeExecutor::new(module, misaddressed, (), no_host, Some(100_000), None)
        .err()
        .expect("the executor must not be built");
    assert_eq!(err, TrapCode::BadSignature);
}

/// The engine's `max_wasm_stack` must hold every chain of frames that fits the two limits of the
/// open calls, whatever the values in them are: compiled code that ran out of it would end where
/// the machine of [`v2`] goes on.
mod native_frame_size {
    use super::*;
    use crate::{
        v2::{Entry, Instance, Module, Outcome, Source, MAX_STACK_SLOTS},
        UntypedValue, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES, N_MAX_RECURSION_DEPTH,
    };

    /// `n` i32 locals loaded from memory (so nothing folds), all live until the final sum.
    fn live_frame(n: usize) -> Vec<u8> {
        let mut body = String::new();
        for i in 0..n {
            body.push_str(&format!(
                "(local.set {i} (i32.load (i32.const {})))\n",
                (i * 4) % N_BYTES_PER_MEMORY_PAGE as usize
            ));
        }
        body.push_str("(i32.const 0)\n");
        for i in 0..n {
            body.push_str(&format!("(local.get {i}) (i32.add)\n"));
        }
        wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1)
                (data (i32.const 0) "\01\00\00\00")
                (func (export "main") (result i32) (local {locals})
                  {body}))"#,
            locals = "i32 ".repeat(n)
        ))
        .unwrap()
    }

    /// Compiles `wasm` for the Wasmtime backend and runs `main` there.
    fn run(wasm: &[u8]) -> Result<Value, TrapCode> {
        let config = CompilationConfig::default();
        let module = compile_wasmtime_module(config, wasm).unwrap();
        let mut executor = WasmtimeExecutor::new(
            module,
            Arc::new(ImportLinker::default()),
            (),
            no_host,
            None,
            None,
        )?;
        let mut result = [Value::I32(0)];
        executor.execute("main", &[], &mut result)?;
        Ok(result[0].clone())
    }

    /// `f(depth)` keeps `live` i32 locals (loaded from memory, so not folded) alive across its
    /// recursive call, so a chain of `depth + 1` frames spills `live` values per frame. Returns
    /// the number of frames that saw a non-zero first local, i.e. `depth + 1` when `live > 0`.
    fn call_chain(live: usize, depth: u32) -> Vec<u8> {
        let mut sets = String::new();
        let mut uses = String::new();
        for i in 0..live {
            sets.push_str(&format!(
                "(local.set {} (i32.load (i32.const {})))\n",
                i + 1,
                (i * 4) % N_BYTES_PER_MEMORY_PAGE as usize
            ));
            uses.push_str(&format!("(local.get {}) (i32.add)\n", i + 1));
        }
        wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1)
                (data (i32.const 0) "\01\00\00\00")
                (func $f (param i32) (result i32) (local {locals})
                  {sets}
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (call $f (i32.sub (local.get 0) (i32.const 1)))))
                  {uses})
                (func (export "main") (result i32) (call $f (i32.const {depth}))))"#,
            locals = "i32 ".repeat(live)
        ))
        .unwrap()
    }

    /// Runs `main` on the machine of [`v2`], and says how many registers the function that it
    /// enters last has.
    fn run_on_v2(wasm: &[u8]) -> (Result<Value, TrapCode>, u16) {
        let compiled = Module::compile(
            wasm,
            Entry::Named("main"),
            N_DEFAULT_MAX_MEMORY_PAGES,
            N_DEFAULT_MAX_CODE_LEN,
            &ImportLinker::default(),
            None,
            Source::LeftOut,
        );
        let module = compiled
            .expect("the module is within the compiler's limits")
            .module;
        let registers = module.functions()[0].registers();
        let mut instance = Instance::new(module);
        let mut result = [UntypedValue::default()];
        let end = match instance.execute(0, &[], &mut result) {
            Ok(Outcome::Ended) => Ok(Value::I32(result[0].into())),
            Err(crate::v2::Error::Trap(code)) => Err(code),
            other => panic!("{other:?}"),
        };
        (end, registers)
    }

    /// The deepest call chains (up to `N_MAX_RECURSION_DEPTH` calls, or all registers, whichever is
    /// reached first) must fit the native stack too: the per-frame allowance in
    /// `WASMTIME_MAX_WASM_STACK` is what pays for their fixed frame cost.
    #[test]
    fn an_accepted_call_chain_fits_the_native_stack() {
        // live i32 locals per frame: the deepest chain, one with a few live values per frame, one
        // that nearly fills both limits at once, and wider frames that fill the registers at a
        // lower depth
        for live in [0usize, 3, 5, 6, 7, 15, 60, 500, 2000] {
            let registers = usize::from(run_on_v2(&call_chain(live, 0)).1);
            // the callee's param is the first register behind the param and the locals of its
            // caller
            let of_registers = (MAX_STACK_SLOTS - registers) / (1 + live);
            let depth = of_registers.min(N_MAX_RECURSION_DEPTH - 1) as u32;
            let wasm = call_chain(live, depth);
            let expected = Ok(Value::I32(if live > 0 { depth as i32 + 1 } else { 0 }));
            assert_eq!(run_on_v2(&wasm).0, expected, "{live} live locals x {depth}");
            assert_eq!(
                run(&wasm),
                expected,
                "{live} live locals x {depth}, compiled"
            );
            let wasm = call_chain(live, depth + 1);
            let expected = Err(TrapCode::StackOverflow);
            assert_eq!(run_on_v2(&wasm).0, expected, "{live} live locals, one more");
            assert_eq!(
                run(&wasm),
                expected,
                "{live} live locals, one more, compiled"
            );
        }
    }

    /// `f(depth)` computes `values` products of its param before and after its recursive call. The
    /// compiler of v2 gives them one register in turn; Cranelift computes each once and keeps it
    /// across the call. Returns the sum of all of them, modulo 2^32.
    fn chain_of_products(values: u32, depth: u32) -> Vec<u8> {
        let sum: String = (0..values)
            .map(|i| {
                format!(
                    "(i32.mul (local.get 0) (i32.const {})) (i32.xor)
",
                    2 * i + 3
                )
            })
            .collect();
        wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1)
                (func $f (param i32) (result i32)
                  (i32.const 1) {sum}
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (call $f (i32.sub (local.get 0) (i32.const 1)))))
                  (i32.add) {sum})
                (func (export "main") (result i32) (call $f (i32.const {depth}))))"#
        ))
        .unwrap()
    }

    /// Values that no register holds take native stack too: there is room for forty in each frame
    /// of the deepest chain.
    #[test]
    fn forty_values_without_registers_fit_each_native_frame() {
        let wasm = chain_of_products(40, N_MAX_RECURSION_DEPTH as u32 - 1);
        let (expected, registers) = run_on_v2(&wasm);
        assert!(
            expected.is_ok() && registers < 10,
            "{expected:?} in {registers}"
        );
        assert_eq!(run(&wasm), expected);
    }

    #[test]
    fn an_accepted_frame_fits_the_native_stack() {
        // two registers for the operands of the sum
        let n = MAX_STACK_SLOTS - 2;
        let wasm = live_frame(n);
        assert_eq!(run_on_v2(&wasm).0, Ok(Value::I32(1)), "{n} live i32 locals");
        assert_eq!(
            run(&wasm),
            Ok(Value::I32(1)),
            "{n} live i32 locals, compiled"
        );
    }
}

/// The frames that compiled code tests are those of the module of [`v2`], attached to the binary as
/// the `rwasm.frames` custom section: for each function, imports first, a `u32` of its registers
/// without its params.
#[test]
fn frame_heights_section_records_every_function() {
    use wasmparser::{Parser, Payload};
    let mut import_linker = ImportLinker::default();
    import_linker.insert_function(
        ImportName::new("env", "quad"),
        1,
        SyscallFuelParams::QuadraticFuel(QuadraticFuelParams {
            local_depth: 1,
            word_cost: 1,
            divisor: 1,
            fuel_denom_rate: 1,
        }),
        &[wasmparser::ValType::I32],
        &[],
    );
    let wasm = wat::parse_str(
        r#"(module
          (import "env" "quad" (func $quad (param i32)))
          (func (export "main") (param i64 i32) (local i32 i64)
            (call $quad (local.get 1)) (drop (call $two)))
          (func $two (result i64) (i64.const 1))
          (func $leaf))"#,
    )
    .unwrap();
    let config = CompilationConfig::default()
        .with_import_linker(Arc::new(import_linker))
        .with_builtins_consume_fuel(true);
    // a host call takes nothing; `main`: three registers of locals and two for the result of
    // `$two`, where the param of the import has one; `$two`: its result; `$leaf`: nothing
    let heights = super::frame_heights(&config, &wasm).unwrap();
    assert_eq!(heights, [0, 3 + 2, 2, 0]);

    let binary = super::with_frame_heights_section(&wasm, &heights);
    let mut found = None;
    for payload in Parser::new(0).parse_all(&binary) {
        if let Payload::CustomSection(section) = payload.unwrap() {
            if section.name() == wasmtime::RWASM_FRAMES_SECTION {
                found = Some(section.data().to_vec());
            }
        }
    }
    let expected: Vec<u8> = heights.iter().flat_map(|h| h.to_le_bytes()).collect();
    assert_eq!(found.as_deref(), Some(expected.as_slice()));
    // the section changes nothing else: the module still compiles and runs
    let module = compile_wasmtime_module(config, &wasm).unwrap();
    assert_eq!(module.module().imports().count(), 1);
}

/// The compile path for Wasmtime runs the compiler of [`v2`] for the frames, so one that has no
/// room there is refused here as well.
#[test]
fn oversized_frame_is_rejected_on_the_wasmtime_path() {
    let compile = |locals: usize| {
        let locals = "(local i32)".repeat(locals);
        let wasm = wat::parse_str(format!(r#"(module (func (export "main") {locals}))"#)).unwrap();
        compile_wasmtime_module(CompilationConfig::default(), &wasm).map(|_| ())
    };
    let most = crate::v2::MAX_STACK_SLOTS;
    compile(most).unwrap();
    let outcome = compile(most + 1);
    let Err(CompilationError::Rwasm(error)) = &outcome else {
        panic!("{outcome:?}");
    };
    assert!(
        matches!(**error, crate::v2::Error::TooManyRegisters { function: 0, registers } if registers == most + 1),
        "{error:?}"
    );
}

/// A linker definition of another type than the import is `UnknownExternalFunction`, as the
/// linker's own resolution reported it: the module was compiled against a host function
/// `env.f: () -> i32` and is instantiated with a linker whose `env.f` takes an `i32`.
#[test]
fn a_definition_of_another_type_is_unknown_external_function() {
    use crate::ValType;
    let linker = |params, results| {
        let mut linker = ImportLinker::default();
        let name = ImportName::new("env", "f");
        linker.insert_function(name, 1, SyscallFuelParams::default(), params, results);
        Arc::new(linker)
    };
    let module = compile_wasmtime_module(
        CompilationConfig::default().with_import_linker(linker(&[], &[ValType::I32])),
        wat::parse_str(
            r#"(module (import "env" "f" (func (result i32)))
                (func (export "main") (result i32) call 0))"#,
        )
        .unwrap(),
    )
    .unwrap();
    let err = WasmtimeExecutor::new(
        module,
        linker(&[ValType::I32], &[]),
        (),
        no_host,
        None,
        None,
    )
    .err()
    .expect("the import must not resolve");
    assert_eq!(err, TrapCode::UnknownExternalFunction);
}

/// The engine has a limited number of slots for instances, and address space for as many.
#[test]
fn an_ended_executor_leaves_its_place() {
    let wasm = wat::parse_str(r#"(module (memory (export "memory") 1) (func (export "main")))"#);
    let module = compile_wasmtime_module(CompilationConfig::default(), wasm.unwrap()).unwrap();
    let linker = Arc::new(ImportLinker::default());
    for _ in 0..40_000 {
        let executor =
            WasmtimeExecutor::new(module.clone(), linker.clone(), (), no_host, None, None);
        executor.unwrap().execute("main", &[], &mut []).unwrap();
    }
}
