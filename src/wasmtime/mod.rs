mod engine;
mod instance;

mod context;
mod import_linker;
mod syscall_handler;
#[cfg(test)]
mod tests;
mod types;

pub use self::{
    context::WasmtimeCaller,
    engine::{wasmtime_engine, WASMTIME_MAX_WASM_STACK},
    import_linker::wasmtime_import_linker,
    instance::WasmtimeExecutor,
    syscall_handler::wasmtime_syscall_handler,
};
use crate::{
    v2, wasmtime::context::WrappedContext, CompilationConfig, CompilationError, ImportLinker,
    ImportName, ModuleParser, N_MAX_ALLOWED_MEMORY_PAGES, N_MAX_TABLE_SIZE,
};
use lru::LruCache;
use rwasm_fuel_policy::SyscallFuelParams;
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    ops::Deref,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use wasmparser::{Parser, Payload};

pub type WasmtimeLinker<T> = wasmtime::Linker<WrappedContext<T>>;

/// A compiled Wasmtime module together with the syscall fuel schedule it was compiled under.
///
/// The rwasm compiler bakes `SyscallFuelParams` into the import trampoline of the bytecode, so
/// every way of reaching an import (`call`, `call_indirect`, tail calls, an exported or `start`
/// import) charges it. The Wasmtime engine used to receive the same schedule and charge it at
/// Cranelift `call` sites, which left every other path unmetered. The schedule now travels with
/// the module and is charged by the host trampolines that [`WasmtimeExecutor`] installs, which
/// are the only way any of those paths can reach the host.
///
/// Derefs to the underlying [`wasmtime::Module`], so exports and types are read as before.
#[derive(Clone, Debug)]
pub struct WasmtimeModule {
    module: wasmtime::Module,
    /// Syscall fuel of every import the compiling config's linker knew, by import name, when the
    /// config enabled `builtins_consume_fuel`; empty otherwise.
    syscall_fuel: Arc<HashMap<ImportName, SyscallFuelParams>>,
    /// The compiling config's `max_allowed_memory_pages`.
    ///
    /// The rwasm compiler bakes this cap into every `memory.grow`, so the instance memory never
    /// exceeds it whatever the store allows. Wasmtime has no such code, so the executor applies
    /// the cap through its store limiter instead.
    max_allowed_memory_pages: u32,
    /// The compiling config's `default_imported_global_value`.
    ///
    /// The rwasm compiler turns every imported global into a global of the module with this
    /// value; the executor defines the imports with it so the module links here as well.
    default_imported_global_value: Option<i64>,
}

impl WasmtimeModule {
    /// Pairs a module compiled by `compilation_config`'s engine with that config's syscall fuel
    /// schedule and memory page cap.
    pub fn new(module: wasmtime::Module, compilation_config: &CompilationConfig) -> Self {
        Self {
            module,
            syscall_fuel: Arc::new(syscall_fuel_schedule(compilation_config)),
            max_allowed_memory_pages: compilation_config.max_allowed_memory_pages,
            default_imported_global_value: compilation_config.default_imported_global_value,
        }
    }

    /// The value the compiling config gave every imported global; see
    /// [`CompilationConfig::default_imported_global_value`].
    pub fn default_imported_global_value(&self) -> Option<i64> {
        self.default_imported_global_value
    }

    /// The compile-time cap on the instance memory, in pages; see
    /// [`CompilationConfig::max_allowed_memory_pages`].
    pub fn max_allowed_memory_pages(&self) -> u32 {
        self.max_allowed_memory_pages
    }

    /// The underlying Wasmtime module.
    pub fn module(&self) -> &wasmtime::Module {
        &self.module
    }

    /// Returns the underlying Wasmtime module, dropping the syscall fuel schedule.
    pub fn into_module(self) -> wasmtime::Module {
        self.module
    }

    /// The syscall fuel charged for each import, by import name.
    pub fn syscall_fuel(&self) -> &HashMap<ImportName, SyscallFuelParams> {
        &self.syscall_fuel
    }
}

impl Deref for WasmtimeModule {
    type Target = wasmtime::Module;

    fn deref(&self) -> &Self::Target {
        &self.module
    }
}

/// A bare module charges no syscall fuel, like a config with `builtins_consume_fuel` off, and
/// leaves the memory cap to the store.
impl From<wasmtime::Module> for WasmtimeModule {
    fn from(module: wasmtime::Module) -> Self {
        Self {
            module,
            syscall_fuel: Arc::default(),
            max_allowed_memory_pages: N_MAX_ALLOWED_MEMORY_PAGES,
            default_imported_global_value: None,
        }
    }
}

/// The syscall fuel a config compiles into its import trampolines: the linker's parameters when
/// `builtins_consume_fuel` is set (mirrors `ModuleParser::process_imports`), nothing otherwise.
fn syscall_fuel_schedule(
    compilation_config: &CompilationConfig,
) -> HashMap<ImportName, SyscallFuelParams> {
    compilation_config
        .import_linker
        .as_ref()
        .filter(|_| compilation_config.builtins_consume_fuel)
        .map(|import_linker| {
            import_linker
                .iter()
                .map(|(name, entity)| (name, entity.syscall_fuel_param))
                .collect()
        })
        .unwrap_or_default()
}

/// Loads a module from bytes produced by `wasmtime::Module::serialize` on a compatible build.
///
/// # Safety
///
/// This is a native-code load, not a parse. `wasmtime::Module::deserialize` trusts
/// `wasmtime_binary` to be an artifact it produced itself and performs no authentication, so
/// attacker-influenced bytes are arbitrary code execution rather than a decode error. The caller
/// must guarantee that the bytes come from a trusted producer and reached this call with their
/// integrity intact (for example, verified by a keyed MAC that the producer computed), and must
/// never pass unauthenticated cache contents or any bytes received from a network peer.
pub unsafe fn deserialize_wasmtime_module(
    compilation_config: CompilationConfig,
    wasmtime_binary: impl AsRef<[u8]>,
) -> wasmtime::Result<WasmtimeModule> {
    #[cfg(feature = "debug-print")]
    print!("parsing wasmtime module... ");
    let start = Instant::now();
    let engine = wasmtime_engine(&compilation_config);
    // SAFETY: forwarded to the caller, see the function's safety contract.
    let module = unsafe { wasmtime::Module::deserialize(&engine, wasmtime_binary) };
    #[cfg(feature = "debug-print")]
    println!("{:?}", start.elapsed());
    module.map(|module| WasmtimeModule::new(module, &compilation_config))
}

/// Applies the rwasm compile-time resource caps to a wasm binary before Wasmtime compiles it.
///
/// `RwasmModule::compile` rejects a module whose declared initial memory exceeds
/// `config.max_allowed_memory_pages` or whose table declares more than [`N_MAX_TABLE_SIZE`]
/// elements. Wasmtime has no compile-time equivalent: its store limiter acts at instantiation,
/// against a cap the runtime picks independently of the compiler. Without this check a deployment
/// whose runtime cap exceeds the compile cap accepts a module on the Wasmtime strategy that the
/// rwasm strategy rejects at compile time.
///
/// Only the section headers up to the code section are read, so this costs a fraction of the
/// compilation itself.
fn check_compile_limits(
    config: &CompilationConfig,
    wasm_binary: &[u8],
) -> Result<(), CompilationError> {
    let mut total_pages: u32 = 0;
    for payload in Parser::new(0).parse_all(wasm_binary) {
        match payload? {
            Payload::MemorySection(section) => {
                for memory_type in section.into_iter() {
                    let initial_pages = u32::try_from(memory_type?.initial)
                        .map_err(|_| CompilationError::MaxReadonlyDataReached)?;
                    total_pages = total_pages.saturating_add(initial_pages);
                    // inclusive, like `SegmentBuilder::add_memory_pages`
                    if total_pages > config.max_allowed_memory_pages {
                        return Err(CompilationError::MaxReadonlyDataReached);
                    }
                }
            }
            Payload::TableSection(section) => {
                for table in section.into_iter() {
                    let size = table?.ty.initial;
                    if size > u64::from(N_MAX_TABLE_SIZE) {
                        return Err(CompilationError::TableSizeExceedsLimit {
                            size: u32::try_from(size).unwrap_or(u32::MAX),
                            limit: N_MAX_TABLE_SIZE,
                        });
                    }
                }
            }
            // every section this check cares about precedes the code section
            Payload::CodeSectionStart { .. } | Payload::End(_) => break,
            _ => {}
        }
    }
    Ok(())
}

/// What the frame of every function of `wasm_binary` has beside its params, in Wasm index order
/// with the imports first: the registers of the v2 module's functions.
///
/// Start functions and imported globals and tables are no part of v2, so no instance of it runs
/// beside the compiled code of a module with one. The frames are those of the stack machine's
/// translator then, which are never smaller than what the operators need.
fn frame_heights(
    compilation_config: &CompilationConfig,
    wasm_binary: &[u8],
) -> Result<Vec<u32>, CompilationError> {
    let compiled = v2::Module::compile(
        wasm_binary,
        // which functions the host may enter is not asked here
        v2::Entry::AnyOf(&[]),
        compilation_config.max_allowed_memory_pages,
        compilation_config.max_code_len,
        compilation_config
            .import_linker
            .as_deref()
            .unwrap_or(&ImportLinker::default()),
        // the frames are the same with fuel, whose prices the executor charges
        None,
        v2::Source::LeftOut,
    );
    match compiled {
        Ok(compiled) => {
            let module = compiled.module;
            let imports = module.imports().iter().map(|_| 0);
            let functions = module.functions().iter();
            let beside = functions.map(|it| u32::from(it.registers()) - u32::from(it.params()));
            Ok(imports.chain(beside).collect())
        }
        Err(v2::Error::Unsupported(_) | v2::Error::UnsupportedOperator(_)) => {
            let mut parser = ModuleParser::new(compilation_config.clone());
            parser.parse(wasm_binary)?;
            Ok(parser.frame_heights())
        }
        Err(v2::Error::Wasm(error)) => Err(CompilationError::MalformedWasmBinary(error)),
        Err(v2::Error::UnknownImport(_)) => Err(CompilationError::UnresolvedImportFunction),
        Err(v2::Error::ImportTypeMismatch(_)) => Err(CompilationError::MalformedImportFunctionType),
        Err(error) => Err(CompilationError::Registers(Box::new(error))),
    }
}

/// Appends the [`wasmtime::RWASM_FRAMES_SECTION`] custom section to `wasm_binary`: one
/// little-endian `u32` per function, in Wasm index order. Custom sections may appear anywhere,
/// so the section goes last and the rest of the binary is left untouched.
pub(crate) fn with_frame_heights_section(wasm_binary: &[u8], frame_heights: &[u32]) -> Vec<u8> {
    fn leb128(out: &mut Vec<u8>, mut value: u32) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }
    let name = wasmtime::RWASM_FRAMES_SECTION.as_bytes();
    let mut payload = Vec::with_capacity(5 + name.len() + frame_heights.len() * 4);
    leb128(&mut payload, name.len() as u32);
    payload.extend_from_slice(name);
    for height in frame_heights {
        payload.extend_from_slice(&height.to_le_bytes());
    }
    let mut binary = Vec::with_capacity(wasm_binary.len() + 6 + payload.len());
    binary.extend_from_slice(wasm_binary);
    binary.push(0); // custom section id
    leb128(&mut binary, payload.len() as u32);
    binary.extend_from_slice(&payload);
    binary
}

/// Compiles a wasm binary with the Wasmtime engine configured by `compilation_config`.
///
/// The compiled code holds the stack limits of rWasm (see [`crate::wasmtime::wasmtime_engine`]) and
/// needs the frame of every function for that, so the binary is first run through the compiler of
/// [`v2`](crate::v2) (see `frame_heights`); the frames travel to Cranelift in the
/// [`wasmtime::RWASM_FRAMES_SECTION`] custom section. Beyond that and Wasmtime's own validation
/// this only enforces the rwasm compile-time resource caps (see [`check_compile_limits`]): the
/// entrypoint and start-section policies of [`crate::RwasmModule::compile`] are not applied.
/// Callers that need both strategies to agree on the accepted language go through
/// [`crate::StrategyDefinition::new_as_wasmtime`], which runs the whole rwasm front end first.
pub fn compile_wasmtime_module(
    compilation_config: CompilationConfig,
    wasm_binary: impl AsRef<[u8]>,
) -> Result<WasmtimeModule, CompilationError> {
    let engine = wasmtime_engine(&compilation_config);
    compile_wasmtime_module_on(&engine, compilation_config, wasm_binary)
}

/// [`compile_wasmtime_module`] on an existing `engine`, which must have been built by
/// [`wasmtime_engine`] for `compilation_config` (or for a config with the same
/// [`CompilationConfig::codegen_identity`]).
///
/// A store instantiates modules of its own engine only, so a module meant for
/// [`WasmtimeExecutor::instantiate`] is compiled on the engine of the module the executor was
/// built with ([`WasmtimeModule::engine`]). A module compiled on an engine of another config
/// runs on that config's fuel schedule and stack limits.
pub fn compile_wasmtime_module_on(
    engine: &wasmtime::Engine,
    compilation_config: CompilationConfig,
    wasm_binary: impl AsRef<[u8]>,
) -> Result<WasmtimeModule, CompilationError> {
    let wasm_binary = wasm_binary.as_ref();
    check_compile_limits(&compilation_config, wasm_binary)?;
    let frame_heights = frame_heights(&compilation_config, wasm_binary)?;
    #[cfg(feature = "debug-print")]
    print!("compiling wasmtime module... ");
    let start = Instant::now();
    let wasm_binary = with_frame_heights_section(wasm_binary, &frame_heights);
    let module = wasmtime::Module::new(engine, &wasm_binary)
        .map_err(CompilationError::WasmtimeCompilationFailed);
    #[cfg(feature = "debug-print")]
    println!("{:?}", start.elapsed());
    let module = module?;
    check_syscall_fuel(&compilation_config, &module)?;
    Ok(WasmtimeModule::new(module, &compilation_config))
}

/// Refuses a fuel schedule of an import that no charge can be made by: a constant above `u32`, or a
/// metered parameter that is no `i32` of the import.
///
/// The compiler of [`v2`](crate::v2) has this rule too, but `frame_heights` runs it without the
/// schedules: with them it would also refuse one whose price can exceed
/// [`v2::MAX_CHARGE`](crate::v2::MAX_CHARGE), which the stack machine and this strategy charge.
fn check_syscall_fuel(
    compilation_config: &CompilationConfig,
    module: &wasmtime::Module,
) -> Result<(), CompilationError> {
    let Some(import_linker) = compilation_config
        .import_linker
        .as_ref()
        .filter(|_| compilation_config.builtins_consume_fuel)
    else {
        return Ok(());
    };
    for import in module.imports() {
        let name = ImportName::new(import.module(), import.name());
        let Some(entity) = import_linker.resolve_by_import_name(&name) else {
            continue;
        };
        match &entity.syscall_fuel_param {
            SyscallFuelParams::Const(base) if u32::try_from(*base).is_err() => {
                return Err(CompilationError::SyscallFuelOutOfBounds);
            }
            policy if !context::meters_an_i32(policy, entity.params) => {
                return Err(CompilationError::InvalidSyscallFuelParam);
            }
            _ => {}
        }
    }
    Ok(())
}

const MAX_CACHED_COMPILED_MODULES: usize = 10_000;

/// Like [`compile_wasmtime_module`], but memoizes the compiled module in a process-wide LRU cache.
///
/// The entry is keyed by `module_caching_key` together with the config's
/// [`CompilationConfig::codegen_identity`]. A compiled module embeds its engine, which bakes in
/// the config's fuel schedule and stack limit, and carries the config's syscall fuel parameters
/// (see [`WasmtimeModule`]), so two callers sharing a key but not a config get two modules
/// instead of the second silently running on the first caller's metering.
///
/// Entries made here are validated by Wasmtime only and never satisfy a lookup from
/// [`crate::StrategyDefinition::new_as_wasmtime`], which caches under its own
/// [`CachePolicy`].
pub fn compile_wasmtime_module_cached(
    compilation_config: CompilationConfig,
    wasm_binary: impl AsRef<[u8]>,
    module_caching_key: [u8; 32],
) -> Result<WasmtimeModule, CompilationError> {
    let wasm_binary = wasm_binary.as_ref();
    compile_wasmtime_module_cached_with(
        compilation_config,
        module_caching_key,
        wasm_identity(wasm_binary),
        CachePolicy::WasmtimeOnly,
        |config| compile_wasmtime_module(config, wasm_binary),
    )
}

/// Which front end validated a cached module.
///
/// The policy is part of the cache key: a module that only Wasmtime validated must never be
/// returned to a caller whose contract includes rwasm validation, or a module rwasm rejects (SIMD,
/// a start section, a missing entrypoint) could be primed under a key by one caller and then
/// accepted under the same key by the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CachePolicy {
    /// Validated by Wasmtime, the rwasm compile-time resource caps and the compiler that gives the
    /// frames, but not by the module-level policies of the rwasm
    /// front end: entrypoint, start section, memory export.
    WasmtimeOnly,
    /// Validated by the full rwasm front end before Wasmtime compiled it.
    RwasmValidated,
}

/// The key of a cached module: the validation policy, the caller's key, the identity of the config
/// it was compiled with and the identity of the bytecode itself.
///
/// The bytecode hash is what keeps a reused caller key from returning a module compiled from other
/// bytes: a host that keys by contract address and upgrades the contract in place would otherwise
/// execute the previous version's code.
type ModuleCacheKey = (CachePolicy, [u8; 32], [u8; 32], [u8; 32]);

/// Hashes the compiled input, so the cache key identifies the module and not just its address.
pub(crate) fn wasm_identity(wasm_binary: &[u8]) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(wasm_binary);
    let mut identity = [0u8; 32];
    hasher.finalize(&mut identity);
    identity
}

/// Returns the module cached under `module_caching_key`, `policy` and `compilation_config`, or
/// compiles it with `compile` and caches the result. The cache lock is held across `compile`, so
/// concurrent callers with the same key compile once.
pub(crate) fn compile_wasmtime_module_cached_with<E>(
    compilation_config: CompilationConfig,
    module_caching_key: [u8; 32],
    wasm_identity: [u8; 32],
    policy: CachePolicy,
    compile: impl FnOnce(CompilationConfig) -> Result<WasmtimeModule, E>,
) -> Result<WasmtimeModule, E> {
    static COMPILED_MODULES: OnceLock<Mutex<LruCache<ModuleCacheKey, WasmtimeModule>>> =
        OnceLock::new();
    let compiled_modules = COMPILED_MODULES.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(MAX_CACHED_COMPILED_MODULES).unwrap(),
        ))
    });
    let cache_key = (
        policy,
        module_caching_key,
        compilation_config.codegen_identity(),
        wasm_identity,
    );
    let mut guard = compiled_modules.lock().unwrap();
    if let Some(module) = guard.get(&cache_key) {
        return Ok(module.clone());
    }
    let module = compile(compilation_config)?;
    guard.push(cache_key, module.clone());
    Ok(module)
}
