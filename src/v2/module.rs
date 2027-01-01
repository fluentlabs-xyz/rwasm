mod check;
mod codec;
mod table;
mod tables;
#[cfg(test)]
mod tests;

#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
use crate::v2::{
    executor::apart::{Carried, Machine},
    DecodeError,
};
use crate::{
    v2::{
        compiler::compile, instruction::REGISTER_BYTES, Access, CheckError, Error, Family,
        FuelConfig, HostSchedule, Instruction, Metering, Reg, WasmType, MAX_CHARGE,
    },
    ImportLinker, SysFuncIdx, TrapCode, N_BYTES_PER_MEMORY_PAGE, N_MAX_ALLOWED_MEMORY_PAGES,
};
use alloc::{sync::Arc, vec::Vec};
use check::Code;
pub use codec::RWASM_VERSION_V2;
use core::ops::Range;
pub(crate) use tables::reference;
pub use tables::{Callee, Segment, Table};

/// The registers of all open frames together: a function whose frame would end behind them traps
/// with [`TrapCode::StackOverflow`] when it is entered. No function has more by itself.
pub const MAX_STACK_SLOTS: usize = 8205;

/// The most registers that the params or the results of a signature occupy.
const MAX_SIGNATURE_WORDS: usize = u16::MAX as usize;

// every distance in a frame, the one of its end included, fits a field of an instruction
const _: () = assert!(MAX_STACK_SLOTS * REGISTER_BYTES as usize <= u16::MAX as usize);

/// The type of a function: its parameters and results in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Signature {
    params: Vec<WasmType>,
    results: Vec<WasmType>,
    // Wasm lets a call of two bytes name a type of 2,000 params and results: whatever asks at each
    // call reads these instead of adding the types up
    param_words: usize,
    result_words: usize,
}

impl Signature {
    pub(crate) fn new(params: Vec<WasmType>, results: Vec<WasmType>) -> Self {
        Self {
            param_words: words(&params),
            result_words: words(&results),
            params,
            results,
        }
    }

    pub fn params(&self) -> &[WasmType] {
        &self.params
    }

    pub fn results(&self) -> &[WasmType] {
        &self.results
    }

    /// The registers the parameters occupy.
    pub fn param_words(&self) -> usize {
        self.param_words
    }

    /// The registers the results occupy.
    pub fn result_words(&self) -> usize {
        self.result_words
    }

    /// The registers a call uses from its `base` on: for the params, then for the results.
    pub fn window_words(&self) -> usize {
        self.param_words().max(self.result_words())
    }
}

/// The registers that values of these types occupy.
pub(crate) fn words(types: &[WasmType]) -> usize {
    types.iter().map(|ty| ty.in_registers().words()).sum()
}

/// A function the module imports from the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Import {
    /// The id the import linker gives the function, which the host's handler is called with.
    pub id: SysFuncIdx,
    /// The index of the function's signature in [`Module::signatures`].
    pub signature: u16,
    /// The fuel a call pays for its params, before the schedule.
    pub params_cost: u32,
    /// What a call pays after that, before the host runs.
    pub schedule: HostSchedule,
}

/// A function of a module that is being made: its registers go by number.
#[derive(Debug, Clone, Default)]
pub(crate) struct Body {
    pub(crate) signature: u16,
    pub(crate) locals: u16,
    pub(crate) registers: u16,
    pub(crate) code: Vec<Instruction<Reg>>,
}

/// One function of a v2 module: its signature and frame size; [`Module::code`] has its code.
/// Parameters, results and locals are counted in registers, two for an i64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    signature: u16,
    params: u16,
    results: u16,
    locals: u16,
    registers: u16,
    /// The index of its first instruction in the code of all functions.
    start: usize,
    /// The number of its instructions.
    len: u32,
}

impl Function {
    /// The index of the function's signature in [`Module::signatures`].
    pub fn signature(&self) -> u16 {
        self.signature
    }

    /// The registers of the parameters, `r0 .. r(params - 1)` at entry.
    pub fn params(&self) -> u16 {
        self.params
    }

    /// The registers every `Return` of the function yields.
    pub fn results(&self) -> u16 {
        self.results
    }

    /// The registers of the declared locals, which follow the parameters and are zero at entry.
    pub fn locals(&self) -> u16 {
        self.locals
    }

    /// The size of the function's frame in registers.
    pub fn registers(&self) -> u16 {
        self.registers
    }

    /// The place of its first instruction among those of the module.
    #[inline(always)]
    pub(crate) fn start(&self) -> usize {
        self.start
    }
}

/// A linear memory: its size at instantiation, the size `memory.grow` cannot pass, and the data
/// it starts with. A module without a memory has one of zero pages that cannot grow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory {
    pub initial_pages: u32,
    pub page_limit: u32,
    /// Copied into the memory in this order; every byte outside them starts at zero.
    pub data: Vec<DataSegment>,
}

/// Bytes a memory starts with from `offset` on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSegment {
    pub offset: u32,
    pub bytes: Vec<u8>,
}

/// The params and results of a function by which a module is entered.
pub type EntryType<'a> = (&'a [WasmType], &'a [WasmType]);

/// The functions a module is entered by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry<'a> {
    /// The one exported under this name, which a module has to have. It takes and returns numbers.
    Named(&'a str),
    /// Those exported under these names, of which a module can lack any: each takes and returns
    /// nothing, and a state without a function ends once the module is instantiated.
    AnyOf(&'a [&'a str]),
    /// As [`Self::AnyOf`], but each has one of the types beside its name.
    Typed(&'a [(&'a str, &'a [EntryType<'a>])]),
}

impl<'a> From<&'a str> for Entry<'a> {
    fn from(name: &'a str) -> Self {
        Self::Named(name)
    }
}

/// Whether a module holds the Wasm that it was made of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    LeftOut,
    Included,
}

/// What [`Module::compile`] makes of a Wasm module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compiled {
    pub module: Module,
    /// The module as [`Module::encode`] writes it: the compiler has made these bytes to decode it
    /// from them.
    pub bytes: Vec<u8>,
    /// The bytes of the custom section `input`, the last one of several, or none: what the
    /// deployment of a contract hands to its constructor. They are no part of the module.
    pub constructor_params: Vec<u8>,
}

/// The parts of a module: its functions with their code before the module check, their heads behind
/// it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Parts<F = Body> {
    pub(crate) metering: Metering,
    pub(crate) entries: Vec<Option<u32>>,
    pub(crate) signatures: Vec<Signature>,
    pub(crate) imports: Vec<Import>,
    pub(crate) functions: Vec<F>,
    /// Shared, since a memory that waits for the next instance names by it what it holds.
    pub(crate) memory: Arc<Memory>,
    pub(crate) globals: Vec<u32>,
    pub(crate) tables: Vec<Table>,
    pub(crate) element_segments: Vec<Segment<u32>>,
    pub(crate) data_segments: Vec<Segment<u8>>,
    pub(crate) instantiation_trap: Option<TrapCode>,
    /// The Wasm that the module was made of; empty where it is left out.
    pub(crate) source: Vec<u8>,
}

/// A v2 module that has passed the module check.
///
/// The check is what makes the executor's unchecked register access and fetch sound, so a
/// `Module` can only come out of [`Module::decode_prefix`], which runs it: [`Module::compile`]
/// writes the bytes of a module and has them decoded too. Nothing outside this crate can change one.
/// [`CheckError`] and [`FunctionRule`](crate::v2::FunctionRule) list its rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    parts: Parts<Function>,
    code: Code,
    /// What runs the module in place of its functions, which are not here then.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    machine: Option<Carried>,
}

impl Module {
    /// Builds a module from its parts if they pass the module check.
    #[cfg(any(test, feature = "v2-testgen"))]
    pub(crate) fn from_parts(parts: &Parts) -> Result<Self, Error> {
        Self::decode(&parts.encode()?)
    }

    /// Compiles the Wasm module `wasm`, to be run from `entry`; of several entries
    /// [`Self::entries`] says which it has.
    ///
    /// Its memory holds at most `page_limit` pages, or its declared maximum or
    /// [`N_MAX_ALLOWED_MEMORY_PAGES`] if one of them is smaller: `memory.grow` fails above this
    /// bound. `import_linker` gives each function the module imports the id the host's handler is
    /// called with, and its type; a module without imports takes an empty one.
    ///
    /// Its functions hold at most `code_limit` instructions together: compilation stops at the
    /// first one past it. The default of a chain is [`crate::N_DEFAULT_MAX_CODE_LEN`].
    ///
    /// With a `fuel` the module charges for what it runs, for its operators and for what the
    /// config names beside them; without one it charges nothing and holds no `Fuel`.
    ///
    /// With its `source` the module is the same but for that.
    ///
    /// # Errors
    ///
    /// [`Error::Wasm`] for an invalid binary; [`Error::Unsupported`] or
    /// [`Error::UnsupportedOperator`] for anything outside the subset, a start function above all;
    /// [`Error::UnknownImport`] or
    /// [`Error::ImportTypeMismatch`] for an imported function the linker does not know or knows
    /// with another type; [`Error::ImportSchedule`] for one whose schedule cannot be charged;
    /// [`Error::MissingEntry`] if no function is exported as [`Entry::Named`];
    /// [`Error::EntryType`] for an entry of another type than `entry` lets it have;
    /// [`Error::TooManyTypes`] for more than [`MAX_TYPES`](crate::v2::MAX_TYPES);
    /// [`Error::TooManyRegisters`] for a function of more than [`MAX_STACK_SLOTS`];
    /// [`Error::ModuleTooLarge`] for a module past `code_limit`;
    /// [`Error::Check`] for a memory that starts above its page limit, or a charge that can exceed
    /// [`MAX_CHARGE`].
    ///
    /// A segment that reaches outside its table or memory is no error of these: the module traps
    /// when it is [instantiated](Self::instantiation_trap).
    pub fn compile<'a>(
        wasm: &[u8],
        entry: impl Into<Entry<'a>>,
        page_limit: u32,
        code_limit: u32,
        import_linker: &ImportLinker,
        fuel: Option<FuelConfig>,
        source: Source,
    ) -> Result<Compiled, Error> {
        compile(
            wasm,
            entry.into(),
            page_limit,
            code_limit,
            import_linker,
            fuel,
            source,
        )
    }

    /// The module that [`Self::encode_head`] wrote at the start of `bytes`, whose code `machine` has,
    /// and the number of its bytes.
    ///
    /// Its parts are not checked, as those of [`Self::decode`] are: the caller knows that they are of a
    /// module that was. The interpreter never runs it, for it has no function.
    ///
    /// # Errors
    ///
    /// [`Error::Decode`] as [`Self::decode`].
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub fn for_machine(
        bytes: &[u8],
        machine: Arc<dyn Machine>,
    ) -> Result<(Self, usize), DecodeError> {
        Self::decode_head(bytes, Carried(machine))
    }

    /// The machine that has the code of the module, if one does.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(crate) fn machine(&self) -> Option<&Arc<dyn Machine>> {
        self.machine.as_ref().map(|carried| &carried.0)
    }

    /// The words of the params and of the results of a function.
    pub(crate) fn words_of(&self, function: u32) -> (u16, u16) {
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        if let Some(machine) = self.machine() {
            let reference = reference(self.imports().len() as u32 + function);
            let signature = &self.signatures()[usize::from(machine.signature(reference))];
            // the check of the module bounds both
            return (
                signature.param_words() as u16,
                signature.result_words() as u16,
            );
        }
        let function = &self.functions()[function as usize];
        (function.params(), function.results())
    }

    pub fn metering(&self) -> Metering {
        self.parts.metering
    }

    /// The function for each of the names that the module was compiled with, by its index, or
    /// `None` where it exports none. [`Instance::execute`](crate::v2::Instance::execute) names one
    /// by its place here.
    pub fn entries(&self) -> &[Option<u32>] {
        &self.parts.entries
    }

    /// The trap that ends the instantiation of the module, behind the charge for its initial
    /// memory: one of its active segments does not fit. No code of it ever runs.
    pub fn instantiation_trap(&self) -> Option<TrapCode> {
        self.parts.instantiation_trap
    }

    /// The signatures `CallIndirect`, [`Function::signature`] and [`Import::signature`] name by
    /// index.
    pub fn signatures(&self) -> &[Signature] {
        &self.parts.signatures
    }

    /// The host functions `CallHost` names by index, in the order of the Wasm module's imports:
    /// two of them can have one id. They are not among [`Module::functions`].
    pub fn imports(&self) -> &[Import] {
        &self.parts.imports
    }

    pub fn functions(&self) -> &[Function] {
        &self.parts.functions
    }

    /// The code of `function`, one of this module's.
    ///
    /// # Panics
    ///
    /// If it is another module's and lies behind the end of the code of this one.
    pub fn code(&self, function: &Function) -> &[Instruction] {
        &self.instructions()[function.start..][..function.len as usize]
    }

    /// The code of all functions, one behind the other.
    pub(crate) fn instructions(&self) -> &[Instruction] {
        self.code.instructions()
    }

    /// The Wasm that the module was made of, where it holds it.
    pub fn source(&self) -> Option<&[u8]> {
        Some(&self.parts.source[..]).filter(|source| !source.is_empty())
    }

    pub fn memory(&self) -> &Memory {
        &self.parts.memory
    }

    /// As [`Self::memory`], for a memory that outlives the instance.
    pub(crate) fn shared_memory(&self) -> &Arc<Memory> {
        &self.parts.memory
    }

    /// The bytes that the module holds on the heap, as whoever keeps many of them counts them. They
    /// can be more than those of its encoding, where a table is as short as what fills it.
    pub fn heap_size(&self) -> usize {
        fn of<T>(items: &[T]) -> usize {
            size_of_val(items)
        }
        let parts = &self.parts;
        let memory = &parts.memory.data;
        let in_segments = memory
            .iter()
            .map(|segment| of(&segment.bytes))
            .chain(parts.data_segments.iter().map(|segment| of(&segment.items)))
            .chain(
                parts
                    .element_segments
                    .iter()
                    .map(|segment| of(&segment.items)),
            )
            .chain(parts.tables.iter().map(|table| of(&table.entries)));
        of(self.instructions())
            + of(&parts.source)
            + of(&parts.functions)
            + of(&parts.entries)
            + of(&parts.signatures)
            + of(&parts.imports)
            + of(&parts.globals)
            + size_of::<Memory>()
            + of(memory)
            + of(&parts.data_segments)
            + of(&parts.element_segments)
            + of(&parts.tables)
            + in_segments.sum::<usize>()
    }

    /// The initial values of the global cells `GlobalGet` and `GlobalSet` name by index.
    pub fn globals(&self) -> &[u32] {
        &self.parts.globals
    }

    /// What `instruction`, one of this module's, does to the registers of its function: its
    /// operands, for a call the params, the results and the registers it leaves unspecified, for a
    /// `Return` or a call in its place what it yields or hands over. It neither reads nor changes
    /// any other register. One in two ranges is read before it is written or lost.
    pub fn accesses(&self, instruction: Instruction) -> impl Iterator<Item = (Range<Reg>, Access)> {
        let call = |signature: u16, base: Reg| {
            let signature = &self.parts.signatures[signature as usize];
            // The module check bounds the window by the frame.
            let params_end = base + signature.param_words() as Reg;
            let results_end = base + signature.result_words() as Reg;
            [
                Some((base..params_end, Access::Read)),
                Some((base..results_end, Access::Write)),
                Some((results_end..Reg::MAX, Access::Lost)),
            ]
        };
        let handed_over = |signature: u16, base: Reg| {
            let words = self.parts.signatures[signature as usize].param_words() as Reg;
            [Some((base..base + words, Access::Read)), None, None]
        };
        let window = match instruction.family() {
            Family::Call { func, base } => {
                call(self.parts.functions[func as usize].signature, base)
            }
            Family::CallIndirect { sig, base, .. } | Family::CallTable { sig, base, .. } => {
                call(sig, base)
            }
            Family::CallHost { import, base } => {
                call(self.parts.imports[import as usize].signature, base)
            }
            Family::ReturnCall { func, base } => {
                handed_over(self.parts.functions[func as usize].signature, base)
            }
            Family::ReturnCallIndirect { sig, base, .. }
            | Family::ReturnCallTable { sig, base, .. } => handed_over(sig, base),
            Family::ReturnCallHost { import, base } => {
                handed_over(self.parts.imports[import as usize].signature, base)
            }
            Family::Return { base, count } => {
                [Some((base..base + count, Access::Read)), None, None]
            }
            Family::Const { .. }
            | Family::Move { .. }
            | Family::Move64 { .. }
            | Family::Unary { .. }
            | Family::Unary64 { .. }
            | Family::Binary { .. }
            | Family::Binary64 { .. }
            | Family::Select { .. }
            | Family::Select64 { .. }
            | Family::Load { .. }
            | Family::Store { .. }
            | Family::Offset { .. }
            | Family::MemorySize { .. }
            | Family::MemoryGrow { .. }
            | Family::MemoryCopy { .. }
            | Family::MemoryFill { .. }
            | Family::MemoryInit { .. }
            | Family::TableGet { .. }
            | Family::TableSet { .. }
            | Family::TableSize { .. }
            | Family::TableGrow { .. }
            | Family::TableFill { .. }
            | Family::TableCopy { .. }
            | Family::TableInit { .. }
            | Family::ElemDrop { .. }
            | Family::DataDrop { .. }
            | Family::Objects { .. }
            | Family::Wide { .. }
            | Family::GlobalGet { .. }
            | Family::GlobalSet { .. }
            | Family::Br { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::BrTable { .. }
            | Family::Fuel { .. }
            | Family::Trap { .. } => [None, None, None],
        };
        instruction
            .operands()
            .map(|(reg, ty, access)| (reg..reg + ty.words() as Reg, access))
            .chain(window.into_iter().flatten())
    }
}

/// Checks the signatures, and the imports, which name them.
fn check_types(
    metering: Metering,
    signatures: &[Signature],
    imports: &[Import],
) -> Result<(), CheckError> {
    let too_large = |signature: &Signature| signature.window_words() > MAX_SIGNATURE_WORDS;
    if let Some(signature) = signatures.iter().position(too_large) {
        return Err(CheckError::SignatureTooLarge { signature });
    }
    let in_range = |import: &Import| (import.signature as usize) < signatures.len();
    if let Some(import) = imports.iter().position(|import| !in_range(import)) {
        return Err(CheckError::ImportSignatureOutOfRange { import });
    }
    let reference = |ty: &WasmType| match ty {
        WasmType::I32 | WasmType::I64 | WasmType::F32 | WasmType::F64 => false,
        WasmType::FuncRef | WasmType::ExternRef => true,
    };
    // found once for a signature, however many imports have it
    let with_references: Vec<bool> = signatures
        .iter()
        .map(|it| it.params.iter().chain(&it.results).any(reference))
        .collect();
    let takes_references = |import: &Import| with_references[import.signature as usize];
    if let Some(import) = imports.iter().position(takes_references) {
        return Err(CheckError::ImportReference { import });
    }
    let payable = |import: &Import| {
        let free = import.params_cost == 0 && import.schedule == HostSchedule::None;
        let param_words = signatures[import.signature as usize].param_words();
        free || metering.is_on()
            && import.params_cost <= MAX_CHARGE
            && import.schedule.is_valid(param_words)
    };
    match imports.iter().position(|import| !payable(import)) {
        Some(import) => Err(CheckError::ImportFuel { import }),
        None => Ok(()),
    }
}

fn check_memory(memory: &Memory) -> Result<(), CheckError> {
    let &Memory {
        initial_pages,
        page_limit,
        ref data,
    } = memory;
    if page_limit > N_MAX_ALLOWED_MEMORY_PAGES {
        return Err(CheckError::PageLimitTooLarge { page_limit });
    }
    if initial_pages > page_limit {
        return Err(CheckError::MemoryAboveLimit {
            initial_pages,
            page_limit,
        });
    }
    let size = u64::from(initial_pages) * u64::from(N_BYTES_PER_MEMORY_PAGE);
    let inside =
        |segment: &DataSegment| u64::from(segment.offset) + segment.bytes.len() as u64 <= size;
    match data.iter().position(|segment| !inside(segment)) {
        Some(segment) => Err(CheckError::DataSegmentOutOfRange { segment }),
        None => Ok(()),
    }
}
