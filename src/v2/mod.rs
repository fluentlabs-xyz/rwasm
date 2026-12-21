//! rWasm v2: register instructions for i32 arithmetic, locals and branches.
//!
//! An experimental slice beside v1, sharing nothing mutable with it: a Wasm module of the subset
//! (i32 operators, locals, `select`, structured control flow and branches; no memory, globals,
//! tables, calls or imports) compiles into a [`Module`] of frame-relative register code, which
//! the [`Executor`] runs. The binary form carries v1's magic with version byte `0x02`.

mod compiler;
mod error;
mod executor;
mod instruction;
mod module;
#[cfg(any(test, feature = "v2-testgen"))]
pub mod testgen;

pub use error::{CheckError, DecodeError, Error, FunctionRule};
pub use executor::Executor;
pub use instruction::{BinaryOp, CmpOp, Family, Instruction, Reg, Rhs, Target, UnaryOp};
pub use module::{Function, Module, MAX_INSTRUCTIONS, MAX_REGISTERS, RWASM_VERSION_V2};
