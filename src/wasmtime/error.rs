use crate::v2;
use alloc::boxed::Box;
use core::fmt;

/// Why a module is not compiled for Wasmtime.
#[derive(Debug)]
pub enum CompilationError {
    /// The compiler of [`v2`] does not take the module: what it refuses runs nowhere.
    Rwasm(Box<v2::Error>),
    /// Wasmtime refuses a module that the compiler of [`v2`] takes.
    Wasmtime(wasmtime::Error),
}

impl core::error::Error for CompilationError {}

impl From<v2::Error> for CompilationError {
    fn from(error: v2::Error) -> Self {
        Self::Rwasm(Box::new(error))
    }
}

impl fmt::Display for CompilationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rwasm(error) => write!(f, "rwasm compilation failed ({error})"),
            Self::Wasmtime(error) => write!(f, "wasmtime compilation failed ({error})"),
        }
    }
}
