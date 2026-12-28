mod codegen_identity;
mod config;
mod context;
mod engine;
mod error;
mod import_linker;
mod instance;
mod syscall_handler;
#[cfg(test)]
mod tests;
mod types;

pub use self::{
    config::CompilationConfig,
    context::{SyscallHandler, WasmtimeCaller},
    engine::{wasmtime_engine, WASMTIME_MAX_WASM_STACK},
    error::CompilationError,
    import_linker::wasmtime_import_linker,
    instance::WasmtimeExecutor,
    syscall_handler::wasmtime_syscall_handler,
};
use crate::{v2, ImportLinker, ImportName, N_MAX_ALLOWED_MEMORY_PAGES};
use context::WrappedContext;
use lru::LruCache;
use rwasm_fuel_policy::SyscallFuelParams;
use std::{
    collections::HashMap,
    num::NonZeroUsize,
    ops::Deref,
    sync::{Arc, Mutex, OnceLock},
};

pub type WasmtimeLinker<T> = wasmtime::Linker<WrappedContext<T>>;

/// A compiled Wasmtime module together with the syscall fuel schedule it was compiled under.
///
/// The schedule travels with the module and is charged by the host trampolines that
/// [`WasmtimeExecutor`] installs, which are the only way to the host: by `call`, `call_indirect`, a
/// tail call or an exported import. Cranelift could charge it at `call` sites alone.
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
    /// A module of [`v2`] holds its page limit itself. Wasmtime has no such code, so the
    /// executor applies the cap through its store limiter.
    max_allowed_memory_pages: u32,
}

impl WasmtimeModule {
    /// Pairs a module compiled by `compilation_config`'s engine with that config's syscall fuel
    /// schedule and memory page cap.
    pub fn new(module: wasmtime::Module, compilation_config: &CompilationConfig) -> Self {
        Self {
            module,
            syscall_fuel: Arc::new(syscall_fuel_schedule(compilation_config)),
            max_allowed_memory_pages: compilation_config.max_allowed_memory_pages,
        }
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
        }
    }
}

/// The syscall fuel that a module compiled with this config charges: the linker's parameters when
/// `builtins_consume_fuel` is set, nothing otherwise.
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
    let engine = wasmtime_engine(&compilation_config);
    // SAFETY: forwarded to the caller, see the function's safety contract.
    let module = unsafe { wasmtime::Module::deserialize(&engine, wasmtime_binary) };
    module.map(|module| WasmtimeModule::new(module, &compilation_config))
}

/// What the frame of every function of `wasm_binary` has beside its params, in Wasm index order
/// with the imports first: the registers of the v2 module's functions.
///
/// # Errors
///
/// [`CompilationError::Rwasm`] for a module that no [`v2::Instance`] runs: outside the language, with
/// an import that the linker does not know, above a limit of the config, or with a schedule of an
/// import that no charge can be made by.
fn frame_heights(
    compilation_config: &CompilationConfig,
    wasm_binary: &[u8],
) -> Result<Vec<u32>, CompilationError> {
    let fuel = compilation_config.consume_fuel.then(|| v2::FuelConfig {
        host_schedules: compilation_config.builtins_consume_fuel,
        ..v2::FuelConfig::default()
    });
    let module = v2::Module::compile(
        wasm_binary,
        // which functions the host may enter is not asked here
        v2::Entry::AnyOf(&[]),
        compilation_config.max_allowed_memory_pages,
        compilation_config.max_code_len,
        compilation_config
            .import_linker
            .as_deref()
            .unwrap_or(&ImportLinker::default()),
        fuel,
        v2::Source::LeftOut,
    )?
    .module;
    let imports = module.imports().iter().map(|_| 0);
    let functions = module.functions().iter();
    let beside = functions.map(|it| u32::from(it.registers()) - u32::from(it.params()));
    Ok(imports.chain(beside).collect())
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
/// The compiled code holds the stack limits of rWasm (see [`wasmtime_engine`]) and needs the frame
/// of every function for that. So the binary is first run through the compiler of [`v2`], which also
/// decides what is a module of rWasm at all; the frames travel to Cranelift in the
/// [`wasmtime::RWASM_FRAMES_SECTION`] custom section.
///
/// The host reaches a memory through its export alone. A module that declares a memory and exports
/// none compiles, and a host call that reads the memory then ends in
/// [`crate::TrapCode::MemoryOutOfBounds`], where the interpreter reads it. A host whose calls read
/// memory looks for the export in [`wasmtime::Module::exports`] and runs a module without one on
/// the interpreter.
///
/// # Errors
///
/// [`CompilationError`] says which of the two compilers refuses the module.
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
    let frame_heights = frame_heights(&compilation_config, wasm_binary)?;
    let wasm_binary = with_frame_heights_section(wasm_binary, &frame_heights);
    let module = wasmtime::Module::new(engine, &wasm_binary).map_err(CompilationError::Wasmtime)?;
    Ok(WasmtimeModule::new(module, &compilation_config))
}

const MAX_CACHED_COMPILED_MODULES: usize = 10_000;

/// Like [`compile_wasmtime_module`], but memoizes the compiled module in a process-wide LRU cache.
///
/// The entry is keyed by `module_caching_key` together with the config's
/// [`CompilationConfig::codegen_identity`] and the hash of the binary. A compiled module embeds its
/// engine, which bakes in the config's fuel schedule and stack limit, and carries the config's
/// syscall fuel parameters (see [`WasmtimeModule`]), so two callers sharing a key but not a config
/// get two modules instead of the second silently running on the first caller's metering.
///
/// # Errors
///
/// As [`compile_wasmtime_module`]. A failure is not kept.
pub fn compile_wasmtime_module_cached(
    compilation_config: CompilationConfig,
    wasm_binary: impl AsRef<[u8]>,
    module_caching_key: [u8; 32],
) -> Result<WasmtimeModule, CompilationError> {
    static COMPILED_MODULES: OnceLock<Mutex<LruCache<ModuleCacheKey, WasmtimeModule>>> =
        OnceLock::new();
    let compiled_modules = COMPILED_MODULES.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(MAX_CACHED_COMPILED_MODULES).unwrap(),
        ))
    });
    let wasm_binary = wasm_binary.as_ref();
    let cache_key = (
        module_caching_key,
        compilation_config.codegen_identity(),
        wasm_identity(wasm_binary),
    );
    // held while the module compiles, so concurrent callers with the same key compile once
    let mut guard = compiled_modules.lock().unwrap();
    if let Some(module) = guard.get(&cache_key) {
        return Ok(module.clone());
    }
    let module = compile_wasmtime_module(compilation_config, wasm_binary)?;
    guard.push(cache_key, module.clone());
    Ok(module)
}

/// The key of a cached module: the caller's key, the identity of the config it was compiled with
/// and the identity of the bytecode itself.
///
/// The bytecode hash is what keeps a reused caller key from returning a module compiled from other
/// bytes: a host that keys by contract address and upgrades the contract in place would otherwise
/// execute the previous version's code.
type ModuleCacheKey = ([u8; 32], [u8; 32], [u8; 32]);

/// Hashes the compiled input, so the cache key identifies the module and not just its address.
fn wasm_identity(wasm_binary: &[u8]) -> [u8; 32] {
    use tiny_keccak::{Hasher, Keccak};
    let mut hasher = Keccak::v256();
    hasher.update(wasm_binary);
    let mut identity = [0u8; 32];
    hasher.finalize(&mut identity);
    identity
}
