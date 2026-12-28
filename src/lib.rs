#![cfg_attr(not(feature = "std"), no_std)]
#![warn(unused_crate_dependencies)]

extern crate alloc;
extern crate core;

mod store;
mod types;
#[cfg(target_endian = "little")]
pub mod v2;
mod vm;
#[cfg(feature = "wasmtime")]
pub mod wasmtime;

// the pool is compiled on Unix hosts only; elsewhere `memory-pool` pulls `libc` in unused
#[cfg(all(feature = "memory-pool", not(unix)))]
use libc as _;
pub use rwasm_fuel_policy::*;
pub use store::*;
pub use types::*;
pub use vm::*;
pub use wasmparser::{FuncType, ValType};
#[cfg(feature = "wasmtime")]
pub use wasmtime::{CompilationConfig, CompilationError};
