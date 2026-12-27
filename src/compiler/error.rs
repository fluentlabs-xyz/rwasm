use core::fmt::Formatter;
use wasmparser::BinaryReaderError;

#[derive(Debug)]
pub enum CompilationError {
    BranchOffsetOutOfBounds,
    BlockFuelOutOfBounds,
    /// A syscall fuel policy points at a parameter the imported function does not have.
    InvalidSyscallFuelParam,
    /// A constant syscall fuel cost does not fit the `ConsumeFuel` immediate.
    SyscallFuelOutOfBounds,
    NotSupportedExtension,
    DropKeepOutOfBounds,
    BranchTableTargetsOutOfBounds,
    MalformedWasmBinary(BinaryReaderError),
    NotSupportedImportType,
    NotSupportedFuncType,
    UnresolvedImportFunction,
    MalformedImportFunctionType,
    NonDefaultMemoryIndex,
    ConstEvaluationFailed,
    NotSupportedLocalType,
    NotSupportedGlobalType,
    NotSupportedOpcode,
    MaxReadonlyDataReached,
    MissingEntrypoint,
    MalformedFuncType,
    MemoryOutOfBounds,
    TableOutOfBounds,
    /// A function needs more value-stack slots than the runtime provides (`N_MAX_STACK_SIZE`).
    StackHeightExceeded {
        height: u32,
        limit: u32,
    },
    /// The module declares a linear memory but does not export it.
    ///
    /// The Wasmtime backend reaches the instance memory through its exports only, so a memory the
    /// host cannot name would be readable through `StoreTr::memory_read` on rwasm and out of
    /// bounds on Wasmtime.
    MissingMemoryExport,
    StartSectionsAreNotAllowed,
    TooManyFunctionTypes {
        count: u32,
        limit: u32,
    },
    /// The module compiles to more instructions than
    /// [`crate::CompilationConfig::max_code_len`] allows.
    ///
    /// `len` is the size reached when the bound was hit, not the size the module would have had:
    /// the check runs while code is emitted, so the excess is never allocated.
    CodeSizeExceeded {
        len: u32,
        limit: u32,
    },
    /// The config enables fuel injections that only the rwasm strategy implements, so the same
    /// module would burn different fuel on the two strategies; see
    /// [`crate::CompilationConfig::default_strategy_compatible`].
    StrategyIncompatibleConfig,
    /// A table declares more initial elements than [`crate::N_MAX_TABLE_SIZE`] permits.
    TableSizeExceedsLimit {
        size: u32,
        limit: u32,
    },
    /// The compiler of [`v2`](crate::v2), whose functions give the Wasmtime backend its frames,
    /// does not take the module.
    #[cfg(feature = "wasmtime")]
    Registers(alloc::boxed::Box<crate::v2::Error>),
    /// Wasmtime rejected a binary that passed rwasm validation.
    #[cfg(feature = "wasmtime")]
    WasmtimeCompilationFailed(wasmtime::Error),
}

impl core::error::Error for CompilationError {}

impl From<BinaryReaderError> for CompilationError {
    fn from(err: BinaryReaderError) -> Self {
        CompilationError::MalformedWasmBinary(err)
    }
}

impl core::fmt::Display for CompilationError {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        match self {
            CompilationError::BranchOffsetOutOfBounds => write!(f, "branch offset out of bounds"),
            CompilationError::BlockFuelOutOfBounds => write!(f, "block fuel out of bounds"),
            CompilationError::SyscallFuelOutOfBounds => {
                write!(f, "syscall fuel constant out of bounds")
            }
            CompilationError::InvalidSyscallFuelParam => {
                write!(f, "syscall fuel parameter index is out of range")
            }
            CompilationError::NotSupportedExtension => write!(f, "not supported extension"),
            CompilationError::DropKeepOutOfBounds => write!(f, "drop keep out of bounds"),
            CompilationError::BranchTableTargetsOutOfBounds => {
                write!(f, "branch table targets are out of bounds")
            }
            CompilationError::MalformedWasmBinary(err) => {
                write!(f, "malformed wasm binary ({})", err)
            }
            CompilationError::NotSupportedImportType => write!(f, "not supported an import type"),
            CompilationError::NotSupportedFuncType => write!(f, "not supported func type"),
            CompilationError::UnresolvedImportFunction => write!(f, "unresolved import function"),
            CompilationError::MalformedImportFunctionType => {
                write!(f, "malformed import function type")
            }
            CompilationError::NonDefaultMemoryIndex => write!(f, "non default memory index"),
            CompilationError::ConstEvaluationFailed => write!(f, "const evaluation failed"),
            CompilationError::NotSupportedLocalType => write!(f, "not supported local type"),
            CompilationError::NotSupportedGlobalType => write!(f, "not supported global type"),
            CompilationError::NotSupportedOpcode => write!(f, "not supported opcode"),
            CompilationError::MaxReadonlyDataReached => write!(f, "memory segments overflow"),
            CompilationError::MissingEntrypoint => write!(f, "missing entrypoint"),
            CompilationError::MalformedFuncType => write!(f, "malformed func type"),
            CompilationError::MemoryOutOfBounds => write!(f, "out of bounds memory access"),
            CompilationError::TableOutOfBounds => write!(f, "out of bounds table access"),
            CompilationError::StackHeightExceeded { height, limit } => {
                write!(
                    f,
                    "function needs {height} value stack slots, above the limit {limit}"
                )
            }
            CompilationError::MissingMemoryExport => {
                write!(
                    f,
                    "the module declares a linear memory but does not export it"
                )
            }
            CompilationError::StartSectionsAreNotAllowed => {
                write!(f, "start sections are not allowed")
            }
            CompilationError::TooManyFunctionTypes { count, limit } => {
                write!(
                    f,
                    "function type count {count} exceeds compilation limit {limit}"
                )
            }
            CompilationError::CodeSizeExceeded { len, limit } => {
                write!(
                    f,
                    "compiled code size {len} instructions exceeds compilation limit {limit}"
                )
            }
            CompilationError::StrategyIncompatibleConfig => write!(
                f,
                "compilation config enables rwasm-only fuel injections; use \
                 CompilationConfig::default_strategy_compatible()"
            ),
            CompilationError::TableSizeExceedsLimit { size, limit } => {
                write!(f, "table size {size} exceeds compilation limit {limit}")
            }
            #[cfg(feature = "wasmtime")]
            CompilationError::Registers(err) => write!(f, "no register frames ({err})"),
            #[cfg(feature = "wasmtime")]
            CompilationError::WasmtimeCompilationFailed(err) => {
                write!(f, "wasmtime compilation failed ({err})")
            }
        }
    }
}
