#[cfg(feature = "proved-interpreter")]
pub(crate) mod anew;
pub(crate) mod block_fuel;
mod codegen_identity;
pub(crate) mod compiled_expr;
mod config;
mod control_flow;
mod drop_keep;
mod error;
mod func_builder;
mod func_type_registry;
#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
pub(crate) mod fuse;
pub mod intrinsic;
mod labels;
mod locals_registry;
mod parser;
mod segment_builder;
pub(crate) mod snippets;
mod translator;
mod type_stack;
mod utils;
mod value_stack;

#[cfg(feature = "proved-interpreter")]
pub use self::anew::{compiled_anew, Stored};
pub use self::{
    codegen_identity::{codegen_feature_set, CODEGEN_FEATURE_FPU},
    config::{CompilationConfig, StateRouterConfig},
    error::CompilationError,
    parser::ModuleParser,
};
use crate::RwasmModule;
use alloc::vec::Vec;

pub struct RwasmCompilationResult {
    pub rwasm_bytecode: Vec<u8>,
    pub constructor_params: Vec<u8>,
}

pub fn compile_wasm_to_rwasm(
    wasm_binary: &[u8],
    compilation_config: CompilationConfig,
) -> Result<RwasmCompilationResult, CompilationError> {
    let (module, params) = RwasmModule::compile(compilation_config, wasm_binary)?;
    Ok(RwasmCompilationResult {
        rwasm_bytecode: module.serialize(),
        constructor_params: params.into_vec(),
    })
}
