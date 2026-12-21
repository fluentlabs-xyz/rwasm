//! rWasm v2: register instructions for i32 arithmetic, locals and branches.
//!
//! An experimental slice beside v1, sharing nothing mutable with it.

#[cfg(any(test, feature = "v2-testgen"))]
pub mod testgen;
