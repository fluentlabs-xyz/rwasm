//! Modules of hand-written v2 code.

use crate::v2::{
    module::{Body, Parts},
    CheckError, Helpers, Instruction, Module, Signature,
    WasmType::I32,
};
use alloc::{vec, vec::Vec};

/// A function of [`assemble`]d code. Its params and results are i32s.
#[derive(Debug, Clone)]
pub struct Assembly {
    pub params: u16,
    pub locals: u16,
    pub results: u16,
    pub registers: u16,
    pub code: Vec<Instruction>,
}

/// A module of functions with exactly the given code, the first its entry, for code that the
/// compiler does not emit. Function `k` has signature `k`; there is no memory, global or import.
///
/// # Errors
///
/// What the module check says of the code.
pub fn assemble(functions: Vec<Assembly>) -> Result<Module, CheckError> {
    let words = |count: u16| vec![I32; count.into()];
    Module::from_parts(Parts {
        entries: vec![Some(0)],
        signatures: functions
            .iter()
            .map(|function| Signature::new(words(function.params), words(function.results)))
            .collect(),
        functions: (0..)
            .zip(functions)
            .map(|(signature, function)| Body {
                signature,
                locals: function.locals,
                registers: function.registers,
                // the least v1 takes for such a frame
                room: function.params + function.locals,
                helpers: Helpers::default(),
                code: function.code,
            })
            .collect(),
        ..Parts::default()
    })
}
