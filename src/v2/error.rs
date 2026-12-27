use crate::{v2::MAX_STACK_SLOTS, ImportName, TrapCode};
use alloc::string::String;
use core::fmt::{self, Formatter};
use wasmparser::BinaryReaderError;

/// Everything that can fail in [`crate::v2`]: compiling, decoding, the module check and
/// execution.
#[derive(Debug)]
pub enum Error {
    /// The Wasm binary is malformed or invalid.
    Wasm(BinaryReaderError),
    /// The module uses a Wasm feature outside the v2 subset; the string names it.
    Unsupported(&'static str),
    /// A function uses an operator outside the v2 subset; the string is the operator.
    UnsupportedOperator(String),
    /// The module imports a function the import linker does not know.
    UnknownImport(ImportName),
    /// The module imports a function with another type than the import linker gives it.
    ImportTypeMismatch(ImportName),
    /// The import linker gives a function a fuel schedule that cannot be charged: a constant above
    /// `u32`, or a param that is none of the function's or no i32.
    ImportSchedule(ImportName),
    /// No function is exported under the requested entry name.
    MissingEntry,
    /// The function exported under this entry name has another type than such an entry.
    EntryType(String),
    /// The module declares more types than [`crate::v2::MAX_TYPES`].
    TooManyTypes { types: u32 },
    /// The functions together need more instructions than the caller's limit.
    ModuleTooLarge,
    /// The function, by its index in the Wasm module, needs more registers than the
    /// [`MAX_STACK_SLOTS`] that all open frames have together.
    TooManyRegisters { function: u32, registers: usize },
    /// A comparison joined to its branch jumps farther than its `u16` target names.
    TargetOutOfReach { target: u32 },
    /// The bytes are not a v2 module encoding.
    Decode(DecodeError),
    /// A module failed the check every [`crate::v2::Module`] has passed.
    Check(CheckError),
    /// The number of param words given differs from the entry function's.
    ParamCount { expected: u16, given: usize },
    /// The number of result words given differs from the entry function's.
    ResultCount { expected: u16, given: usize },
    /// The number of words given as the results of a paused host call differs from the import's.
    HostResultCount { expected: u16, given: usize },
    /// The module was compiled without such an entry.
    NoEntry { entry: usize },
    /// A run of the instance waits to be resumed, so it cannot start another.
    Paused,
    /// No run of the instance waits to be resumed.
    NotPaused,
    /// The module could not be instantiated: its initial memory costs more than the fuel limit, or
    /// one of its active segments does not fit. `consumed` is the fuel that it took before that.
    Instantiation { code: TrapCode, consumed: u64 },
    /// Execution trapped.
    Trap(TrapCode),
}

/// Why bytes do not decode as a v2 module.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum DecodeError {
    MagicMismatch,
    /// A module of the stack form, version 1 or 3, which nothing here runs.
    StackForm(u8),
    UnsupportedVersion(u8),
    UnexpectedEnd,
    TrailingBytes,
    /// The bytes that bring the code to a multiple of four are not zero.
    NonzeroPadding,
    UnknownValueType(u8),
    UnknownMetering(u8),
    /// Whether the module can be instantiated.
    UnknownInstantiation(u8),
    /// The kind of an import's fuel schedule.
    UnknownSchedule(u8),
}

/// The rule of the module check a module breaks.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum CheckError {
    EntryOutOfRange {
        entry: u32,
        functions: usize,
    },
    /// The params or the results of a signature need more registers than a frame holds.
    SignatureTooLarge {
        signature: usize,
    },
    /// An import names no signature of the module.
    ImportSignatureOutOfRange {
        import: usize,
    },
    /// An import takes or returns a reference, which the host cannot read or make.
    ImportReference {
        import: usize,
    },
    /// What an import costs: it stands in a module that is not metered, can exceed
    /// [`crate::v2::MAX_CHARGE`], depends on no param word of the function or divides by zero.
    ImportFuel {
        import: usize,
    },
    /// The page limit is above [`crate::N_MAX_ALLOWED_MEMORY_PAGES`].
    PageLimitTooLarge {
        page_limit: u32,
    },
    /// The memory starts with more pages than its limit.
    MemoryAboveLimit {
        initial_pages: u32,
        page_limit: u32,
    },
    /// A data segment reaches outside the initial memory.
    DataSegmentOutOfRange {
        segment: usize,
    },
    /// A table has more entries than its limit, a limit above [`crate::N_MAX_TABLE_SIZE`], or a
    /// reference to no function of the module.
    Table {
        table: usize,
    },
    /// An element segment has some of the entries that it declares and not all, or a reference to
    /// no function of the module.
    ElementSegment {
        segment: usize,
    },
    /// A passive data segment has some of the bytes that it declares and not all.
    DataSegment {
        segment: usize,
    },
    Function {
        function: u32,
        rule: FunctionRule,
    },
}

/// The rule of the module check a function breaks; `pc` is the offending instruction.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FunctionRule {
    /// The function names no signature of the module.
    SignatureOutOfRange {
        signature: u16,
    },
    FrameTooSmall {
        params: u16,
        locals: u16,
        registers: u16,
    },
    /// The function has more registers than the [`MAX_STACK_SLOTS`] of all open frames together.
    FrameTooLarge {
        registers: u16,
    },
    NoCode,
    UnknownOpcode {
        pc: usize,
        opcode: u16,
    },
    UnknownTrapCode {
        pc: usize,
        code: u16,
    },
    /// A field that the instruction does not use is not zero.
    UnusedField {
        pc: usize,
    },
    /// A field that names a register, or the first one of a window, holds a distance between two.
    UnalignedRegister {
        pc: usize,
        distance: u16,
    },
    /// The value whose first register is `reg` does not lie in the frame, or not all of it.
    RegisterOutOfRange {
        pc: usize,
        reg: u16,
    },
    ReturnOutOfRange {
        pc: usize,
    },
    /// A `Return`, or the callee of a tail call, yields another number of registers than the
    /// function's results occupy.
    ReturnCount {
        pc: usize,
        count: u16,
    },
    TargetOutOfRange {
        pc: usize,
        target: u32,
    },
    /// A branch jumps to an `Offset` or `Objects` record.
    TargetIsRecord {
        pc: usize,
        target: u32,
    },
    EmptyBranchTable {
        pc: usize,
    },
    /// A `BrTable` is not followed by as many `Br` records as it counts.
    BranchTableRecords {
        pc: usize,
    },
    /// A direct call names no function of the module.
    CalleeOutOfRange {
        pc: usize,
        func: u32,
    },
    /// An indirect call, or the callee of a direct one, names no signature of the module.
    CallSignatureOutOfRange {
        pc: usize,
        signature: u16,
    },
    /// A call of the host names no import of the module.
    ImportOutOfRange {
        pc: usize,
        import: u32,
    },
    /// The params or the results of a call reach outside the caller's frame.
    CallOutOfRange {
        pc: usize,
    },
    GlobalOutOfRange {
        pc: usize,
        cell: u32,
    },
    /// The long form of a load or store is not followed by its `Offset` record.
    MissingOffset {
        pc: usize,
    },
    /// An `Offset` record does not follow the long form of a load or store.
    StrayOffset {
        pc: usize,
    },
    /// An instruction on a table or a segment, or an `Objects` record, names no table of the module.
    TableOutOfRange {
        pc: usize,
        table: u32,
    },
    SegmentOutOfRange {
        pc: usize,
        segment: u32,
    },
    /// An instruction that takes one is not followed by its `Objects` record.
    MissingObjects {
        pc: usize,
    },
    /// An `Objects` record follows no instruction that takes one, or names what that has none of.
    StrayObjects {
        pc: usize,
    },
    /// A `Fuel` stands in a module that is not metered, or takes more than
    /// [`crate::v2::MAX_CHARGE`].
    FuelCharge {
        pc: usize,
    },
    /// The last instruction is no `Br`, `Return`, tail call or `Trap`.
    NoTerminator,
}

impl From<BinaryReaderError> for Error {
    fn from(err: BinaryReaderError) -> Self {
        Self::Wasm(err)
    }
}

impl From<CheckError> for Error {
    fn from(err: CheckError) -> Self {
        Self::Check(err)
    }
}

impl From<DecodeError> for Error {
    fn from(err: DecodeError) -> Self {
        Self::Decode(err)
    }
}

impl core::error::Error for Error {}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wasm(err) => write!(f, "malformed wasm binary ({err})"),
            Self::Unsupported(what) => write!(f, "rwasm v2 does not support {what}"),
            Self::UnsupportedOperator(op) => write!(f, "rwasm v2 does not support operator {op}"),
            Self::UnknownImport(name) => write!(f, "unknown import {name}"),
            Self::ImportTypeMismatch(name) => {
                write!(f, "import {name} has another type than the host's function")
            }
            Self::ImportSchedule(name) => {
                write!(
                    f,
                    "import {name} has a fuel schedule that cannot be charged"
                )
            }
            Self::MissingEntry => write!(f, "missing entrypoint"),
            Self::ModuleTooLarge => write!(f, "module needs more instructions than its limit"),
            Self::EntryType(name) => write!(f, "entrypoint {name} has another type than its kind"),
            Self::TooManyTypes { types } => write!(f, "module declares {types} types, above 4096"),
            Self::TooManyRegisters {
                function,
                registers,
            } => write!(
                f,
                "function {function} needs {registers} registers, above {MAX_STACK_SLOTS}"
            ),
            Self::TargetOutOfReach { target } => {
                write!(
                    f,
                    "a comparison branches to instruction {target}, above 65535"
                )
            }
            Self::Decode(DecodeError::StackForm(version)) => write!(
                f,
                "a module of the stack form, version {version}; deploy it again"
            ),
            Self::Decode(err) => write!(f, "malformed rwasm v2 binary ({err:?})"),
            Self::Check(err) => write!(f, "rwasm v2 module fails the module check ({err:?})"),
            Self::ParamCount { expected, given } => {
                write!(f, "entry takes {expected} param words, {given} given")
            }
            Self::ResultCount { expected, given } => {
                write!(f, "entry returns {expected} result words, {given} given")
            }
            Self::HostResultCount { expected, given } => {
                write!(
                    f,
                    "host call returns {expected} result words, {given} given"
                )
            }
            Self::NoEntry { entry } => write!(f, "module compiled without an entry {entry}"),
            Self::Paused => write!(f, "a run of the instance waits to be resumed"),
            Self::NotPaused => write!(f, "no run of the instance waits to be resumed"),
            Self::Instantiation { code, .. } => write!(f, "instantiation failed: {code}"),
            Self::Trap(code) => write!(f, "{code}"),
        }
    }
}
