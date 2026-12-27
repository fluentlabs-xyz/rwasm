//! rWasm v2: register instructions for integer Wasm.
//!
//! A Wasm module compiles into a [`Module`] of frame-relative register code, which an [`Instance`]
//! runs. The bytes of a stored module are what is run, once the module check has passed them. Left
//! out are start functions and imports that the linker replaces with instructions of v1. Float
//! values are moved as bits, and every other float operator traps, as on v1 without its `fpu`
//! feature. The binary form carries v1's magic with version byte `0x02`.
//!
//! A module compiled with a [`FuelConfig`] charges fuel as v1 does under the same flags: the
//! operators of a stretch of code without a branch target or a taken branch pay together, before
//! the first of them has an effect.
//!
//! A run ends with `StackOverflow` where a function would be entered with 1,024 open calls, one of
//! the host included unless it is in tail position, or where the function's frame would end behind
//! the [`MAX_STACK_SLOTS`] registers that all open frames have together.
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

pub use compiler::MAX_TYPES;
pub use error::{CheckError, DecodeError, Error, FunctionRule};
pub use executor::{Counts, HostCaller, HostHandler, Instance, InstanceConfig, Outcome};
pub use fuel::{FuelConfig, HostSchedule, Metering, MAX_CHARGE};
pub use instruction::{
    Access, BinaryOp, CmpOp, Family, Instruction, LoadOp, MemoryOffset, Place, Reg, Rhs, StoreOp,
    Target, UnaryOp, UnaryOp64, ValueType, WasmType, WideOp,
};
pub use module::{
    Callee, Compiled, DataSegment, Entry, EntryType, Function, Import, Memory, Module, Segment,
    Signature, Source, Table, MAX_STACK_SLOTS, RWASM_VERSION_V2,
};
