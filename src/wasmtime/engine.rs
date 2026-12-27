use crate::{v2::MAX_STACK_SLOTS, CompilationConfig, N_MAX_RECURSION_DEPTH};
use wasmtime::{Config, Engine, OptLevel, RwasmStackLimits, Strategy};

/// The stack limits that compiled code holds: those of an [`Instance`](crate::v2::Instance).
///
/// It traps `StackOverflow` exactly where that does: a call once `N_MAX_RECURSION_DEPTH` calls are
/// open, one of the host included, and a function whose frame does not fit [`MAX_STACK_SLOTS`]
/// registers, behind its first charge. The frames are the registers of the functions of the v2
/// module (see [`crate::wasmtime::compile_wasmtime_module`]); neither an operator nor a call of the
/// host takes any beside them.
const RWASM_STACK_LIMITS: RwasmStackLimits = RwasmStackLimits {
    max_call_depth: N_MAX_RECURSION_DEPTH as u32,
    max_stack_slots: MAX_STACK_SLOTS as u32,
    code_snippets: false,
};

/// Native stack bytes Cranelift needs per register of the open frames.
///
/// Every live value is kept in an 8-byte spill slot whatever its Wasm width, so a frame of `i32`
/// values costs twice its rwasm size (measured: 8.2 bytes per register for a maximal frame of live
/// `i32` locals, 4.1 for `i64`).
const NATIVE_BYTES_PER_REGISTER: usize = 8;

/// Native stack bytes allowed per frame of the deepest call chain, on top of the spill budget
/// above: return address, frame pointer, callee-saved registers, outgoing arguments, and the values
/// that no register stands for.
///
/// Measured on aarch64 with Cranelift at `OptLevel::Speed`: a frame with no live values costs
/// 49 bytes; across recursive chains that fill the registers (1 to 60 live `i32` locals per
/// frame, 120 to 1023 frames), the native stack divided by the frame count never exceeded 160
/// bytes, spilled values included.
///
/// Cranelift computes an expression once that a function has on both sides of a call, and keeps its
/// value in 8 bytes across it, where v2 computes it twice and has a register for neither. The
/// allowance has room for 40 of those in each frame of the deepest chain. There is no size that has
/// room for all that a function can have; with this one the whole is 512 KiB, Wasmtime's own
/// default, which a thread's stack has to have room for.
const NATIVE_BYTES_PER_FRAME: usize = 448;

/// The native stack the Wasmtime backend gives Wasm code.
///
/// An execution is bounded by the registers of all open frames and by the number of open calls,
/// and compiled code holds both limits. This has room for the executions that they admit, so the
/// native stack does not run out first unless each frame of a deep chain keeps many values that no
/// register stands for (see `NATIVE_BYTES_PER_FRAME`).
pub const WASMTIME_MAX_WASM_STACK: usize =
    MAX_STACK_SLOTS * NATIVE_BYTES_PER_REGISTER + N_MAX_RECURSION_DEPTH * NATIVE_BYTES_PER_FRAME;

/// Builds a Wasmtime engine for `compilation_config`.
///
/// The engine bakes in the config's fuel metering, so an engine is never shared between configs:
/// each compiled module carries the engine it was built with, and the module cache keys on the
/// config identity. The syscall fuel schedule is deliberately *not* handed to the engine: Cranelift
/// can only charge it at direct `call`/`return_call` sites, which leaves `call_indirect`,
/// `return_call_indirect`, an exported import and a `start` import unmetered. It travels with the
/// [`crate::wasmtime::WasmtimeModule`] instead and is charged by the host trampolines, which every
/// path into an import goes through.
pub fn wasmtime_engine(compilation_config: &CompilationConfig) -> Engine {
    let mut cfg = Config::new();
    cfg.strategy(Strategy::Cranelift);
    cfg.collector(wasmtime::Collector::Null);

    cfg.max_wasm_stack(WASMTIME_MAX_WASM_STACK);
    cfg.rwasm_stack_limits(Some(RWASM_STACK_LIMITS));

    // Leave these alone (defaults are already tuned for 64-bit hosts):
    // - memory_reservation: big VA reservation (e.g. ~4GiB) enabling most bounds checks to disappear
    // - memory_guard_size: guard region (e.g. 32MiB) enabling “trap instead of check” for small offsets
    // cfg.memory_reservation(...);
    // cfg.memory_guard_size(...);

    cfg.wasm_memory64(false);
    cfg.memory_init_cow(false);
    cfg.cranelift_opt_level(OptLevel::Speed);
    cfg.parallel_compilation(true);

    // Mirror `CompilationConfig::wasm_features()`: the Wasmtime engine is enabled by default for
    // proposals the rwasm translator does not implement (SIMD, multi-memory, threads, ...), which
    // used to let a module the rwasm compiler rejects run on this backend. `StrategyDefinition`
    // also compiles with the rwasm compiler first; pinning the features here keeps the low-level
    // `compile_wasmtime_module` entry point — and therefore every caller of it — on the same
    // language.
    cfg.wasm_multi_value(true);
    cfg.wasm_bulk_memory(true);
    cfg.wasm_reference_types(true);
    cfg.wasm_tail_call(true);
    cfg.wasm_extended_const(true);
    cfg.wasm_simd(false);
    cfg.wasm_relaxed_simd(false);
    cfg.wasm_threads(false);
    cfg.wasm_multi_memory(false);
    cfg.wasm_exceptions(false);
    cfg.wasm_component_model(false);
    cfg.wasm_gc(false);
    cfg.wasm_wide_arithmetic(true);
    cfg.wasm_custom_page_sizes(false);

    // Fuel accounting is handled externally via RuntimeContext.
    cfg.consume_fuel(compilation_config.consume_fuel);

    // use caching for artifacts
    #[cfg(feature = "cache-compiled-artifacts")]
    {
        use directories::ProjectDirs;
        use std::path::PathBuf;
        use wasmtime::{Cache, CacheConfig};
        let project_dirs = ProjectDirs::from("com", "bytecodealliance", "wasmtime").unwrap();
        let cache_dir = project_dirs.cache_dir();
        std::fs::create_dir_all(cache_dir).expect("failed to create cache dir");
        let mut cache_config = CacheConfig::default();
        cache_config.with_directory(PathBuf::from(cache_dir));
        let cache = Cache::new(cache_config).expect("failed to create cache config");
        cfg.cache(Some(cache));
    }

    Engine::new(&cfg).unwrap()
}
