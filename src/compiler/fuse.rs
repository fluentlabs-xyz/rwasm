//! Common runs of operations as one operation each, for the interpreter's loop in registers.
//!
//! A fused operation does what the whole run does and then goes on behind it. It stands in the place
//! of the run's first operation, with that operation's operand; nothing else moves or changes. So a
//! jump into the run finds what it found before, and the operands of the other operations are read
//! where they stand.
//!
//! A run holds no call, no growth, no bulk operation, no direct 64-bit operation and nothing that
//! pauses. Fuel is charged only as the last part of a run. A run is here if it begins at 0.1 % or more
//! of the operations in at least half of a mixed set of modules, which
//! `the_runs_are_common_in_a_set_of_modules` measures.
use crate::{Opcode, Opcode::*};

/// Puts the longest run that begins at an operation in its place, for each one. What stands behind it
/// is then still the compiler's, for the pass goes from the front.
pub(crate) fn fuse(code: &mut [Opcode]) {
    for at in 0..code.len() {
        code[at] = match code[at..] {
            [LocalGet(depth), I32Const(_), I32Add, LocalSet(_), ..] => FusedGetConstAddSet(depth),
            [LocalGet(depth), I32Const(_), I32Add, LocalTee(_), ..] => FusedGetConstAddTee(depth),
            [LocalGet(depth), I32Const(_), I32Add, I32Load(_), ..] => FusedGetConstAddLoad(depth),
            [LocalGet(depth), I32Const(_), I32Add, ..] => FusedGetConstAdd(depth),
            [LocalGet(depth), I32Load(_), LocalSet(_), ..] => FusedGetLoadSet(depth),
            [LocalGet(depth), I32Load(_), LocalGet(_), ..] => FusedGetLoadGet(depth),
            [LocalGet(depth), I32Load(_), ..] => FusedGetLoad(depth),
            [LocalGet(depth), I32Load8U(_), ..] => FusedGetLoad8(depth),
            [LocalGet(depth), LocalGet(_), I32Store(_), ..] => FusedGetGetStore(depth),
            [LocalGet(depth), LocalGet(_), I32Add, ..] => FusedGetGetAdd(depth),
            [LocalGet(depth), LocalGet(_), ..] => FusedGetGet(depth),
            [LocalGet(depth), I64Const32S(_), ..] => FusedGetConst64(depth),
            [I32Const(value), I32Add, LocalSet(_), ..] => FusedConstAddSet(value),
            [I32Const(value), I32Add, LocalTee(_), ..] => FusedConstAddTee(value),
            [I32Const(value), I32Add, ..] => FusedConstAdd(value),
            [I32Const(value), I32And, ..] => FusedConstAnd(value),
            [LocalSet(depth), LocalGet(_), ..] => FusedSetGet(depth),
            [LocalTee(depth), LocalGet(_), ..] => FusedTeeGet(depth),
            [BrIfNez(offset), ConsumeFuel(_), ..] => FusedBrIfNezFuel(offset),
            [I32Ne, BrIfNez(_), ..] => FusedNeBrIfNez,
            [I32LtU, BrIfNez(_), ..] => FusedLtUBrIfNez,
            [Drop, I32Store(_), ..] => FusedDropStore,
            [operation, ..] => operation,
            [] => unreachable!("`at` is a place in the code"),
        };
    }
}

impl Opcode {
    /// The operation that a fused one stands for the run of, or the operation itself.
    #[inline(always)]
    pub(crate) fn unfused(self) -> Self {
        match self {
            FusedGetConstAdd(depth)
            | FusedGetConstAddSet(depth)
            | FusedGetConstAddTee(depth)
            | FusedGetConstAddLoad(depth)
            | FusedGetLoad(depth)
            | FusedGetLoadSet(depth)
            | FusedGetLoadGet(depth)
            | FusedGetLoad8(depth)
            | FusedGetGet(depth)
            | FusedGetGetStore(depth)
            | FusedGetGetAdd(depth)
            | FusedGetConst64(depth) => LocalGet(depth),
            FusedConstAdd(value)
            | FusedConstAddSet(value)
            | FusedConstAddTee(value)
            | FusedConstAnd(value) => I32Const(value),
            FusedSetGet(depth) => LocalSet(depth),
            FusedTeeGet(depth) => LocalTee(depth),
            FusedBrIfNezFuel(offset) => BrIfNez(offset),
            FusedNeBrIfNez => I32Ne,
            FusedLtUBrIfNez => I32LtU,
            FusedDropStore => Drop,
            operation => operation,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
