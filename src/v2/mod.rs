//! rWasm v2: register instructions for integer Wasm.
//!
//! An experiment beside v1, sharing nothing mutable with it: a Wasm module of the subset (i32 and
//! i64 operators, locals, `select`, structured control flow, one linear memory with
//! `memory.copy` and `memory.fill`, globals, direct calls, calls through one table and calls of
//! imported functions; no table instructions or tail calls) compiles into a [`Module`] of
//! frame-relative register code, which an [`Instance`] runs. Float values are moved as bits, and
//! every other float operator traps, as on v1 without its `fpu` feature; signatures and globals
//! have no floats. The binary form carries v1's magic with version byte `0x02`.
//!
//! A module compiled with a [`FuelConfig`] charges fuel as v1 does under the same flags: the
//! operators of a stretch of code without a branch target or a taken branch pay together, before
//! the first of them has an effect.
//!
//! v1 runs most i64 operators as calls of small helpers, which can overflow its stacks near their
//! ends. A [`Care::Plain`] module says of a run that comes there only that it did; the
//! [`Care::Careful`] module of the same Wasm ends as v1 does everywhere, at the price of a test per
//! such operator.
//!
//! Little-endian hosts only: the low half of an i64 is its first register, so a pair is read and
//! written as one `u64`. The crate leaves this module out on a big-endian host.

mod compiler;
mod error;
mod executor;
mod fuel;
mod i64_ops;
mod instruction;
mod module;
#[cfg(any(test, feature = "v2-testgen"))]
pub mod testgen;

pub use error::{CheckError, DecodeError, Error, FunctionRule};
pub use executor::{Counts, HostCaller, HostHandler, Instance};
pub use fuel::{FuelConfig, HostSchedule, Metering, MAX_CHARGE};
pub use instruction::{
    Access, BinaryOp, CmpOp, Family, Instruction, LoadOp, MemoryOffset, Reg, Rhs, StoreOp, Target,
    UnaryOp, UnaryOp64, ValueType,
};
pub use module::{
    Care, DataSegment, Function, Helpers, Import, Memory, Module, Signature, MAX_REGISTERS,
    MAX_STACK_SLOTS, RWASM_VERSION_V2,
};
