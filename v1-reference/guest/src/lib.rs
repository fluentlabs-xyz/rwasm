//! Exports for a host that holds the memory. All memory is asked for with [`alloc`] and never given
//! back: the host makes a new instance instead.

use rwasm::v2;
use rwasm_v1::{CompilationConfig, Opcode, RwasmModule, StateRouterConfig};
use std::sync::Arc;
use wasmparser::{FuncType, Parser, Payload, TypeRef};

/// What tells the two states of a contract apart, as a chain has them: the numbers change nothing
/// here.
const STATE_DEPLOY: u32 = 1;
const STATE_MAIN: u32 = 0;

#[no_mangle]
pub extern "C" fn alloc(len: u32) -> *mut u8 {
    // words, so that what the host writes there begins at one
    Vec::leak(vec![0u32; (len as usize).div_ceil(4)])
        .as_mut_ptr()
        .cast()
}

/// # Safety
///
/// `len` bytes are at `bytes`, which nothing changes meanwhile.
unsafe fn given<'a>(bytes: *const u8, len: u32) -> &'a [u8] {
    // SAFETY: as the caller says.
    unsafe { core::slice::from_raw_parts(bytes, len as usize) }
}

/// Decodes the module at `bytes`: zero if it is one, else the address of a text, its length before
/// it.
///
/// # Safety
///
/// `len` bytes are at `bytes`, which nothing changes meanwhile.
#[no_mangle]
pub unsafe extern "C" fn verdict(bytes: *const u8, len: u32) -> *const u8 {
    // SAFETY: as the caller says.
    match v2::Module::decode(unsafe { given(bytes, len) }) {
        Ok(_) => core::ptr::null(),
        Err(error) => {
            let text = format!("{error:?}");
            let mut answer = (text.len() as u32).to_le_bytes().to_vec();
            answer.extend(text.bytes());
            Vec::leak(answer).as_ptr()
        }
    }
}

/// Runs the modules at `bytes`, each behind its length, in turn and each twice in a row, and returns
/// how many instances that were.
///
/// # Panics
///
/// If an instance does not begin with the first memory of its module.
///
/// # Safety
///
/// `len` bytes are at `bytes`, which nothing changes meanwhile.
#[no_mangle]
pub unsafe extern "C" fn first_memories(bytes: *const u8, len: u32) -> u32 {
    // SAFETY: as the caller says.
    let mut rest = unsafe { given(bytes, len) };
    let mut modules = Vec::new();
    while let Some((len, behind)) = rest.split_first_chunk() {
        let (module, behind) = behind.split_at(u32::from_le_bytes(*len) as usize);
        modules.push(Arc::new(v2::Module::decode(module).expect("a module")));
        rest = behind;
    }
    let mut count = 0;
    for _ in 0..4 {
        for module in modules.iter().flat_map(|module| [module; 2]) {
            let memory = module.memory();
            let len = memory.initial_pages * rwasm::N_BYTES_PER_MEMORY_PAGE;
            let mut first = vec![0; len as usize];
            for segment in &memory.data {
                let start = segment.offset as usize;
                first[start..start + segment.bytes.len()].copy_from_slice(&segment.bytes);
            }
            let mut instance = v2::Instance::new(module.clone());
            assert!(instance.memory() == first, "another first memory");
            let end = instance.execute(0, &[], &mut []);
            assert!(matches!(end, Ok(v2::Outcome::Ended)), "it returns");
            count += 1;
        }
    }
    count
}

/// The linker of a version that gives each import of the Wasm the number of its place, for no
/// charge.
macro_rules! linker {
    ($version:ident, $wasm:expr) => {{
        let mut linker = $version::ImportLinker::default();
        let mut types = Vec::new();
        for payload in Parser::new(0).parse_all($wasm) {
            match payload.expect("the Wasm is a module") {
                Payload::TypeSection(section) => {
                    let all = section.into_iter_err_on_gc_types();
                    types.extend(all.map(|ty| ty.expect("a type of a function")));
                }
                Payload::ImportSection(section) => {
                    for (id, import) in (0u32..).zip(section.into_imports()) {
                        let import = import.expect("an import");
                        let TypeRef::Func(ty) = import.ty else {
                            panic!("{} is no function", import.name);
                        };
                        let ty: &FuncType = &types[ty as usize];
                        linker.insert_function(
                            $version::ImportName::new(import.module, import.name),
                            id,
                            Default::default(),
                            Vec::leak(ty.params().to_vec()),
                            Vec::leak(ty.results().to_vec()),
                        );
                    }
                }
                _ => {}
            }
        }
        linker
    }};
}

/// Compiles the Wasm at `bytes` as a contract's deployment does, with the compiler of the
/// registers, and returns how many bytes the module has.
///
/// # Safety
///
/// `len` bytes are at `bytes`, which nothing changes meanwhile.
#[no_mangle]
pub unsafe extern "C" fn compile(bytes: *const u8, len: u32) -> u32 {
    // SAFETY: as the caller says.
    let wasm = unsafe { given(bytes, len) };
    let linker = linker!(rwasm, wasm);
    let fuel = v2::FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    };
    let compiled = v2::Module::compile(
        wasm,
        v2::Entry::AnyOf(&["main", "deploy"]),
        rwasm::N_DEFAULT_MAX_MEMORY_PAGES,
        rwasm::N_DEFAULT_MAX_CODE_LEN,
        &linker,
        Some(fuel),
        v2::Source::LeftOut,
    );
    let module = compiled.expect("the Wasm is a contract").module;
    module.encode().len() as u32
}

/// As [`compile`], with the compiler of registers that the release has. It runs that of version 1
/// for each module, to end where that ends.
///
/// # Safety
///
/// `len` bytes are at `bytes`, which nothing changes meanwhile.
#[no_mangle]
pub unsafe extern "C" fn compile_released(bytes: *const u8, len: u32) -> u32 {
    use rwasm_v1::v2::{Care, Entry, FuelConfig, Module};
    // SAFETY: as the caller says.
    let wasm = unsafe { given(bytes, len) };
    let fuel = FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    };
    let compiled = Module::compile(
        wasm,
        Entry::AnyOf(&["main", "deploy"]),
        rwasm_v1::N_DEFAULT_MAX_MEMORY_PAGES,
        rwasm_v1::N_DEFAULT_MAX_CODE_LEN,
        &linker!(rwasm_v1, wasm),
        Some(fuel),
        Care::Careful,
    );
    compiled.expect("the Wasm is a contract").encode().len() as u32
}

/// As [`compile`], with the compiler of version 1.
///
/// # Safety
///
/// `len` bytes are at `bytes`, which nothing changes meanwhile.
#[no_mangle]
pub unsafe extern "C" fn compile_v1(bytes: *const u8, len: u32) -> u32 {
    // SAFETY: as the caller says.
    let wasm = unsafe { given(bytes, len) };
    let states = [("deploy".into(), STATE_DEPLOY), ("main".into(), STATE_MAIN)];
    let config = CompilationConfig::default()
        .with_state_router(StateRouterConfig {
            states: states.into(),
            opcode: Some(Opcode::I32Const(STATE_MAIN.into())),
        })
        .with_import_linker(linker!(rwasm_v1, wasm).into())
        .with_consume_fuel(true)
        .with_consume_fuel_for_bulk_ops(true)
        .with_consume_fuel_for_params_and_locals(true)
        .with_builtins_consume_fuel(true);
    let compiled = RwasmModule::compile(config, wasm);
    compiled
        .expect("the Wasm is a contract")
        .0
        .serialize()
        .len() as u32
}
