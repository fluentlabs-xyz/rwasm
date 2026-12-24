mod codec;
#[cfg(test)]
mod tests;

use crate::{
    v2::{
        compiler::{compile, HelperCalls},
        Access, CheckError, Error, Family, FuelConfig, FunctionRule, HostSchedule, Instruction,
        Metering, Reg, WasmType, MAX_CHARGE,
    },
    ImportLinker, SysFuncIdx, N_BYTES_PER_MEMORY_PAGE, N_MAX_ALLOWED_MEMORY_PAGES,
    N_MAX_STACK_SIZE, N_STACK_TRAMPOLINE_HEADROOM,
};
use alloc::vec::Vec;
pub use codec::RWASM_VERSION_V2;
use core::ops::Range;

/// The most registers a function's frame holds: every register is named by a `u16` operand.
pub const MAX_REGISTERS: usize = u16::MAX as usize;

/// The slots of v1's value stack. A v2 frame starts at the register v1's starts at, so a call
/// has room if its frame's start and [`Function::room`] together are no more than this.
pub const MAX_STACK_SLOTS: usize = N_MAX_STACK_SIZE + N_STACK_TRAMPOLINE_HEADROOM;

/// The type of a function: its parameters and results in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Signature {
    params: Vec<WasmType>,
    results: Vec<WasmType>,
}

impl Signature {
    pub(crate) fn new(params: Vec<WasmType>, results: Vec<WasmType>) -> Self {
        Self { params, results }
    }

    pub fn params(&self) -> &[WasmType] {
        &self.params
    }

    pub fn results(&self) -> &[WasmType] {
        &self.results
    }

    /// The registers the parameters occupy.
    pub fn param_words(&self) -> usize {
        words(&self.params)
    }

    /// The registers the results occupy.
    pub fn result_words(&self) -> usize {
        words(&self.results)
    }

    /// The registers a call uses from its `base` on: for the params, then for the results.
    pub(crate) fn window_words(&self) -> usize {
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
    /// As [`Function::room`], of the function v1 puts around the host call.
    pub room: u16,
}

/// What a module does about the small helpers v1 calls for most i64 operators, which take room on
/// v1's two stacks and overflow them near their ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Care {
    /// Nothing: a run that comes to where a helper of an entered function might not fit ends with
    /// [`Error::NeedsCare`], which is no outcome of the program.
    #[default]
    Plain,
    /// It tests before each such operator, so every run ends as on v1.
    Careful,
}

/// What the i64 operators of a function that v1 runs as calls of small helpers need of its two
/// stacks: the most any one of them does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Helpers {
    /// The nested calls: 0 without such an operator, 1, or 2 for a division or a remainder.
    pub calls: u16,
    /// The value-stack slots from the start of the function's frame to the end of the helper's.
    pub slots: u16,
}

/// What a module holds of a function beside its signature.
#[derive(Debug, Clone)]
pub(crate) struct Body {
    pub(crate) signature: u16,
    pub(crate) locals: u16,
    pub(crate) registers: u16,
    pub(crate) room: u16,
    pub(crate) helpers: Helpers,
    pub(crate) code: Vec<Instruction>,
}

/// One function of a v2 module: its signature, frame size and code. Parameters, results and
/// locals are counted in registers, two for an i64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    signature: u16,
    params: u16,
    results: u16,
    locals: u16,
    registers: u16,
    room: u16,
    helpers: Helpers,
    code: Vec<Instruction>,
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

    /// The value-stack slots v1 demands from the start of the frame on when it enters the
    /// function: its params and the height v1's compiler reserves. It can be less or more than
    /// [`Function::registers`].
    pub fn room(&self) -> u16 {
        self.room
    }

    pub fn helpers(&self) -> Helpers {
        self.helpers
    }

    pub fn code(&self) -> &[Instruction] {
        &self.code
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

/// The parts of a module before the module check.
#[derive(Debug, Clone, Default)]
pub(crate) struct Parts {
    pub(crate) metering: Metering,
    pub(crate) care: Care,
    pub(crate) entry: u32,
    pub(crate) signatures: Vec<Signature>,
    pub(crate) imports: Vec<Import>,
    pub(crate) functions: Vec<Body>,
    pub(crate) memory: Memory,
    pub(crate) globals: Vec<u32>,
    pub(crate) table: Vec<Option<u32>>,
}

/// A v2 module that has passed the module check.
///
/// The check is what makes the executor's unchecked register access and fetch sound, so a
/// `Module` can only come out of [`Module::compile`] or [`Module::decode`], both of which run
/// it, and nothing outside this crate can change one. [`CheckError`] and [`FunctionRule`] list
/// its rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    metering: Metering,
    care: Care,
    entry: u32,
    signatures: Vec<Signature>,
    imports: Vec<Import>,
    functions: Vec<Function>,
    memory: Memory,
    globals: Vec<u32>,
    table: Vec<Option<u32>>,
}

impl Module {
    /// Builds a module from its parts if they pass the module check.
    pub(crate) fn from_parts(parts: Parts) -> Result<Self, CheckError> {
        let Parts {
            metering,
            care,
            entry,
            signatures,
            imports,
            functions,
            memory,
            globals,
            table,
        } = parts;
        if functions.is_empty() {
            return Err(CheckError::NoFunctions);
        }
        if entry as usize >= functions.len() {
            return Err(CheckError::EntryOutOfRange {
                entry,
                functions: functions.len(),
            });
        }
        let too_large = |signature: &Signature| signature.window_words() > MAX_REGISTERS;
        if let Some(signature) = signatures.iter().position(too_large) {
            return Err(CheckError::SignatureTooLarge { signature });
        }
        let in_range = |import: &Import| (import.signature as usize) < signatures.len();
        if let Some(import) = imports.iter().position(|import| !in_range(import)) {
            return Err(CheckError::ImportSignatureOutOfRange { import });
        }
        let payable = |import: &Import| {
            let free = import.params_cost == 0 && import.schedule == HostSchedule::None;
            let param_words = signatures[import.signature as usize].param_words();
            free || metering.is_on()
                && import.params_cost <= MAX_CHARGE
                && import.schedule.is_valid(param_words)
        };
        if let Some(import) = imports.iter().position(|import| !payable(import)) {
            return Err(CheckError::ImportFuel { import });
        }
        let too_high = |import: &Import| usize::from(import.room) > MAX_STACK_SLOTS;
        if let Some(import) = imports.iter().position(too_high) {
            return Err(CheckError::ImportRoom { import });
        }
        check_memory(&memory)?;
        let null_or_function = |entry: &Option<u32>| {
            entry.is_none_or(|function| (function as usize) < functions.len())
        };
        if let Some(entry) = table.iter().position(|entry| !null_or_function(entry)) {
            return Err(CheckError::TableEntryOutOfRange { entry });
        }
        let context = Context {
            metering,
            care,
            signatures: &signatures,
            imports: &imports,
            functions: functions.iter().map(|body| body.signature).collect(),
            globals: globals.len(),
        };
        let functions = (0u32..)
            .zip(functions)
            .map(|(function, body)| {
                context
                    .check(body)
                    .map_err(|rule| CheckError::Function { function, rule })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            metering,
            care,
            entry,
            signatures,
            imports,
            functions,
            memory,
            globals,
            table,
        })
    }

    /// Compiles the Wasm module `wasm` with its function exported as `entry`.
    ///
    /// Its memory holds at most `page_limit` pages, or its declared maximum or
    /// [`N_MAX_ALLOWED_MEMORY_PAGES`] if one of them is smaller: `memory.grow` fails above this
    /// bound. `import_linker` gives each function the module imports the id the host's handler is
    /// called with, and its type, as it does for v1; a module without imports takes an empty one.
    ///
    /// Its functions hold at most `code_limit` instructions together: compilation stops at the
    /// first one past it. v1's default is [`crate::N_DEFAULT_MAX_CODE_LEN`]. What a careful module
    /// has beside the plain one is not counted, so the limit admits both or neither.
    ///
    /// With a `fuel` the module charges for what it runs, for its operators and for what the
    /// config names beside them; without one it charges nothing and holds no `Fuel`.
    ///
    /// # Errors
    ///
    /// [`Error::Wasm`] for an invalid binary; [`Error::Unsupported`] or
    /// [`Error::UnsupportedOperator`] for anything outside the subset; [`Error::UnknownImport`] or
    /// [`Error::ImportTypeMismatch`] for an imported function the linker does not know or knows
    /// with another type; [`Error::ImportSchedule`] for one whose schedule cannot be charged;
    /// [`Error::MissingEntry`] if no function is exported as `entry`;
    /// [`Error::TooManyRegisters`] for a function past the register bound;
    /// [`Error::ModuleTooLarge`] for a module past `code_limit`;
    /// [`Error::ElementSegmentOutOfRange`] for an element segment outside the table;
    /// [`Error::V1`] for a module inside the subset that v1's compiler refuses: a frame of more
    /// than [`crate::N_MAX_STACK_SIZE`] slots, or v1's own code past `code_limit`;
    /// [`Error::Check`] for a memory that starts above its page limit, a data segment outside
    /// it, or a charge that can exceed [`MAX_CHARGE`].
    pub fn compile(
        wasm: &[u8],
        entry: &str,
        page_limit: u32,
        code_limit: u32,
        import_linker: &ImportLinker,
        fuel: Option<FuelConfig>,
        care: Care,
    ) -> Result<Self, Error> {
        compile(
            wasm,
            entry,
            page_limit,
            code_limit,
            import_linker,
            fuel,
            match care {
                Care::Plain => HelperCalls::Untested,
                Care::Careful => HelperCalls::Tested,
            },
        )
    }

    pub fn metering(&self) -> Metering {
        self.metering
    }

    pub fn care(&self) -> Care {
        self.care
    }

    /// The index of the function [`crate::v2::Instance`] runs.
    pub fn entry(&self) -> u32 {
        self.entry
    }

    pub fn entry_function(&self) -> &Function {
        &self.functions[self.entry as usize]
    }

    /// The signatures `CallIndirect`, [`Function::signature`] and [`Import::signature`] name by
    /// index.
    pub fn signatures(&self) -> &[Signature] {
        &self.signatures
    }

    /// The host functions `CallHost` names by index, in the order of the Wasm module's imports:
    /// two of them can have one id. They are not among [`Module::functions`].
    pub fn imports(&self) -> &[Import] {
        &self.imports
    }

    pub fn functions(&self) -> &[Function] {
        &self.functions
    }

    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// The initial values of the global cells `GlobalGet` and `GlobalSet` name by index.
    pub fn globals(&self) -> &[u32] {
        &self.globals
    }

    /// The table `CallIndirect` reads: the index of a function, or `None` for a null entry.
    pub fn table(&self) -> &[Option<u32>] {
        &self.table
    }

    /// What `instruction`, one of this module's, does to the registers of its function: its
    /// operands, for a call the params, the results and the registers it leaves unspecified, for a
    /// `Return` or a call in its place what it yields or hands over. It neither reads nor changes
    /// any other register. One in two ranges is read before it is written or lost.
    pub fn accesses(&self, instruction: Instruction) -> impl Iterator<Item = (Range<Reg>, Access)> {
        let call = |signature: u16, base: Reg| {
            let signature = &self.signatures[signature as usize];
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
            let words = self.signatures[signature as usize].param_words() as Reg;
            [Some((base..base + words, Access::Read)), None, None]
        };
        let window = match instruction.family() {
            Family::Call { func, base } => call(self.functions[func as usize].signature, base),
            Family::CallIndirect { sig, base, .. } => call(sig, base),
            Family::CallHost { import, base } => {
                call(self.imports[import as usize].signature, base)
            }
            Family::ReturnCall { func, base } => {
                handed_over(self.functions[func as usize].signature, base)
            }
            Family::ReturnCallIndirect { sig, base, .. } => handed_over(sig, base),
            Family::ReturnCallHost { import, base } => {
                handed_over(self.imports[import as usize].signature, base)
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
            | Family::GlobalGet { .. }
            | Family::GlobalSet { .. }
            | Family::Br { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::BrTable { .. }
            | Family::HelperRoom { .. }
            | Family::DivSRoom { .. }
            | Family::Fuel { .. }
            | Family::Trap { .. } => [None, None, None],
        };
        instruction
            .operands()
            .map(|(reg, ty, access)| (reg..reg + ty.words() as Reg, access))
            .chain(window.into_iter().flatten())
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

/// What the code of a function may name in its module.
struct Context<'a> {
    metering: Metering,
    care: Care,
    signatures: &'a [Signature],
    imports: &'a [Import],
    /// The signature of each function.
    functions: Vec<u16>,
    globals: usize,
}

impl Context<'_> {
    fn check(&self, body: Body) -> Result<Function, FunctionRule> {
        let Body {
            signature,
            locals,
            registers,
            room,
            helpers,
            code,
        } = body;
        let types = self
            .signatures
            .get(signature as usize)
            .ok_or(FunctionRule::SignatureOutOfRange { signature })?;
        // every signature's words are at most `MAX_REGISTERS`
        let function = Function {
            signature,
            params: types.param_words() as u16,
            results: types.result_words() as u16,
            locals,
            registers,
            room,
            helpers,
            code,
        };
        let room = room.max(helpers.slots);
        if usize::from(room) > MAX_STACK_SLOTS {
            return Err(FunctionRule::Room { room });
        }
        if function.params as usize + locals as usize > registers as usize {
            return Err(FunctionRule::FrameTooSmall {
                params: function.params,
                locals,
                registers,
            });
        }
        let len = function.code.len();
        if len == 0 {
            return Err(FunctionRule::NoCode);
        }
        for pc in 0..len {
            self.check_instruction(&function, pc)?;
        }
        match function.code[len - 1].family() {
            Family::Br { .. }
            | Family::ReturnCall { .. }
            | Family::ReturnCallIndirect { .. }
            | Family::ReturnCallHost { .. }
            | Family::Return { .. }
            | Family::Trap { .. } => Ok(function),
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
            | Family::GlobalGet { .. }
            | Family::GlobalSet { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::BrTable { .. }
            | Family::Call { .. }
            | Family::CallIndirect { .. }
            | Family::CallHost { .. }
            | Family::HelperRoom { .. }
            | Family::DivSRoom { .. }
            | Family::Fuel { .. } => Err(FunctionRule::NoTerminator),
        }
    }

    fn check_instruction(&self, function: &Function, pc: usize) -> Result<(), FunctionRule> {
        let Function {
            results,
            registers,
            helpers,
            code,
            ..
        } = function;
        let instruction = code[pc];
        let in_frame = |base: u16, words: usize| base as usize + words <= *registers as usize;
        for (reg, ty, _) in instruction.operands() {
            if !in_frame(reg, ty.words()) {
                return Err(FunctionRule::RegisterOutOfRange { pc, reg });
            }
        }
        if let Some(target) = instruction.target() {
            match code.get(target as usize) {
                None => return Err(FunctionRule::TargetOutOfRange { pc, target }),
                Some(Instruction::Offset { .. }) => {
                    return Err(FunctionRule::TargetIsOffset { pc, target });
                }
                Some(_) => {}
            }
        }
        match instruction.family() {
            Family::Return { base, count } => {
                if !in_frame(base, count as usize) {
                    return Err(FunctionRule::ReturnOutOfRange { pc });
                }
                if count != *results {
                    return Err(FunctionRule::ReturnCount { pc, count });
                }
            }
            Family::BrTable { len: 0, .. } => return Err(FunctionRule::EmptyBranchTable { pc }),
            Family::BrTable { len: records, .. } => {
                let records = code.get(pc + 1..pc + 1 + records as usize);
                let is_br = |record: &Instruction| matches!(record, Instruction::Br { .. });
                if !records.is_some_and(|records| records.iter().all(is_br)) {
                    return Err(FunctionRule::BranchTableRecords { pc });
                }
            }
            Family::Call { func, base } => {
                let signature = self
                    .functions
                    .get(func as usize)
                    .ok_or(FunctionRule::CalleeOutOfRange { pc, func })?;
                self.check_call(pc, *signature, base, in_frame)?;
            }
            Family::CallIndirect { sig, base, .. } => self.check_call(pc, sig, base, in_frame)?,
            Family::CallHost { import, base } => {
                let &Import { signature, .. } = self
                    .imports
                    .get(import as usize)
                    .ok_or(FunctionRule::ImportOutOfRange { pc, import })?;
                self.check_call(pc, signature, base, in_frame)?;
            }
            Family::ReturnCall { func, base } => {
                let signature = self
                    .functions
                    .get(func as usize)
                    .ok_or(FunctionRule::CalleeOutOfRange { pc, func })?;
                self.check_tail_call(pc, *signature, base, *results, in_frame)?;
            }
            Family::ReturnCallIndirect { sig, base, .. } => {
                self.check_tail_call(pc, sig, base, *results, in_frame)?;
            }
            Family::ReturnCallHost { import, base } => {
                let &Import { signature, .. } = self
                    .imports
                    .get(import as usize)
                    .ok_or(FunctionRule::ImportOutOfRange { pc, import })?;
                self.check_tail_call(pc, signature, base, *results, in_frame)?;
                // the host's window is the start of the frame
                self.check_call(pc, signature, 0, in_frame)?;
            }
            Family::GlobalGet { cell, .. } | Family::GlobalSet { cell, .. } => {
                if cell as usize >= self.globals {
                    return Err(FunctionRule::GlobalOutOfRange { pc, cell });
                }
            }
            Family::Load { .. } | Family::Store { .. } => {
                let offset_follows = matches!(code.get(pc + 1), Some(Instruction::Offset { .. }));
                if instruction.is_long() && !offset_follows {
                    return Err(FunctionRule::MissingOffset { pc });
                }
            }
            Family::HelperRoom { calls, slots } => {
                self.check_helper(pc, *helpers, Helpers { calls, slots })?;
            }
            Family::DivSRoom { slots, .. } => {
                self.check_helper(pc, *helpers, Helpers { calls: 2, slots })?;
            }
            Family::Fuel { cost } => {
                if !self.metering.is_on() || cost > MAX_CHARGE {
                    return Err(FunctionRule::FuelCharge { pc });
                }
            }
            Family::Offset { .. } => {
                if pc == 0 || !code[pc - 1].is_long() {
                    return Err(FunctionRule::StrayOffset { pc });
                }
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
            | Family::MemorySize { .. }
            | Family::MemoryGrow { .. }
            | Family::MemoryCopy { .. }
            | Family::MemoryFill { .. }
            | Family::Br { .. }
            | Family::BrEqz { .. }
            | Family::BrNez { .. }
            | Family::BrCmp { .. }
            | Family::Trap { .. } => {}
        }
        Ok(())
    }

    /// A module tests for a helper only if it is careful, and the function's `helpers`, which say
    /// how far from the ends of the stacks no test is needed, cover the one tested for.
    fn check_helper(&self, pc: usize, helpers: Helpers, one: Helpers) -> Result<(), FunctionRule> {
        let covered = one.calls <= helpers.calls && one.slots <= helpers.slots;
        if self.care != Care::Careful || !covered {
            return Err(FunctionRule::Helper { pc });
        }
        Ok(())
    }

    /// The callee finds its params, and the caller its results, from `base` on inside the
    /// caller's frame.
    fn check_call(
        &self,
        pc: usize,
        signature: u16,
        base: u16,
        in_frame: impl Fn(u16, usize) -> bool,
    ) -> Result<(), FunctionRule> {
        let types = self
            .signatures
            .get(signature as usize)
            .ok_or(FunctionRule::CallSignatureOutOfRange { pc, signature })?;
        if !in_frame(base, types.window_words()) {
            return Err(FunctionRule::CallOutOfRange { pc });
        }
        Ok(())
    }

    /// The callee of a tail call finds its params from `base` on, and gives the function's caller
    /// as many `results` as the function would.
    fn check_tail_call(
        &self,
        pc: usize,
        signature: u16,
        base: u16,
        results: u16,
        in_frame: impl Fn(u16, usize) -> bool,
    ) -> Result<(), FunctionRule> {
        let types = self
            .signatures
            .get(signature as usize)
            .ok_or(FunctionRule::CallSignatureOutOfRange { pc, signature })?;
        if !in_frame(base, types.param_words()) {
            return Err(FunctionRule::CallOutOfRange { pc });
        }
        let count = types.result_words() as u16;
        if count != results {
            return Err(FunctionRule::ReturnCount { pc, count });
        }
        Ok(())
    }
}
