use rwasm::{v2, CompilationError, TrapCode};
use std::{error::Error, fmt, fmt::Display};

/// Errors that may occur upon Wasm spec test suite execution.
#[derive(Debug)]
pub enum TestError {
    InstanceNotRegistered {
        name: String,
    },
    NoModuleInstancesFound,
    /// The module has a feature of Wasm that rWasm leaves out, or the directive is about one that
    /// does.
    Refused,
    /// The module is not taken for another reason.
    Compilation(CompilationError),
    /// The instantiation or the call ended in a trap.
    Trap(TrapCode),
}

impl Error for TestError {}

impl Display for TestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InstanceNotRegistered { name } => {
                write!(f, "missing module instance with name: {name}")
            }
            Self::NoModuleInstancesFound => {
                write!(f, "found no module instances registered so far")
            }
            Self::Refused => write!(f, "rWasm leaves out what the module has"),
            Self::Compilation(error) => Display::fmt(error, f),
            Self::Trap(code) => Display::fmt(code, f),
        }
    }
}

impl From<CompilationError> for TestError {
    fn from(error: CompilationError) -> Self {
        match error {
            CompilationError::Rwasm(error) if matches!(*error, v2::Error::Unsupported(_)) => {
                Self::Refused
            }
            error => Self::Compilation(error),
        }
    }
}

impl From<TrapCode> for TestError {
    fn from(code: TrapCode) -> Self {
        Self::Trap(code)
    }
}
