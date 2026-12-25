mod host;
mod tables;
#[cfg(test)]
mod tests;

use crate::{
    v2::{
        fuel::{bulk_cost, pages_cost, FuelMeter},
        i64_ops,
        instruction::for_each_instruction_family,
        Callee, Care, Error, Function, Helpers, Instruction, Module, MAX_STACK_SLOTS,
    },
    GlobalMemory, Pages, TrapCode, UntypedValue, N_MAX_RECURSION_DEPTH,
};
use alloc::{vec, vec::Vec};
use core::hint::unreachable_unchecked;
use host::Host;
pub use host::{HostCaller, HostHandler};
use tables::Tables;

/// A module's state: its memory, its globals, its tables, its fuel and the host's data `T`, which persist
/// from run to run, and the buffers its runs reuse.
pub struct Instance<'m, T = ()> {
    module: &'m Module,
    host: Host<T>,
    memory: GlobalMemory,
    globals: Vec<u32>,
    tables: Tables<'m>,
    fuel: FuelMeter,
    /// [`MAX_STACK_SLOTS`] and the largest frame of the module: no frame starts above them.
    registers: Vec<u32>,
    calls: Vec<Caller>,
}

/// What a counted run executed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// How often each instruction of each function was executed, the one that trapped included. An
    /// `Offset` record is part of the instruction before it and stays at zero.
    pub executed: Vec<Vec<u64>>,
    /// How often each function was entered, the module's entry by the host included.
    pub entries: Vec<u64>,
}

impl Counts {
    /// The instructions executed. A `BrTable` and the `Br` record it selects are two.
    pub fn instructions(&self) -> u64 {
        self.executed.iter().flatten().sum()
    }
}

/// Where a `Return` continues: the caller, the instruction after the call and the caller's frame.
#[derive(Debug, Clone, Copy)]
struct Caller {
    function: u32,
    pc: u32,
    frame: u32,
}

/// Why a run ends before its entry function returns.
enum Stop {
    Trap(TrapCode),
    /// See [`Error::NeedsCare`].
    NeedsCare {
        calls: usize,
        slots: usize,
    },
}

impl From<TrapCode> for Stop {
    fn from(code: TrapCode) -> Self {
        Self::Trap(code)
    }
}

impl From<Stop> for Error {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Trap(code) => Self::Trap(code),
            Stop::NeedsCare { calls, slots } => Self::NeedsCare { calls, slots },
        }
    }
}

/// Observes a run; the run loop is compiled once per implementation.
trait Observer {
    fn instruction(&mut self, function: usize, pc: usize);
    fn entry(&mut self, function: usize);
}

/// The observer of a run that nobody counts.
struct Uncounted;

impl Observer for Uncounted {
    #[inline(always)]
    fn instruction(&mut self, _function: usize, _pc: usize) {}

    #[inline(always)]
    fn entry(&mut self, _function: usize) {}
}

impl Observer for Counts {
    fn instruction(&mut self, function: usize, pc: usize) {
        self.executed[function][pc] += 1;
    }

    fn entry(&mut self, function: usize) {
        self.entries[function] += 1;
    }
}

/// The low word of a pair is in its first register: on a little-endian host the pair is one `u64`.
///
/// # Safety
///
/// `pair` points at two initialized registers.
#[inline(always)]
unsafe fn read_pair(pair: *const u32) -> u64 {
    // SAFETY: the caller vouches for both registers.
    unsafe { pair.cast::<u64>().read_unaligned() }
}

/// # Safety
///
/// `pair` points at two writable registers.
#[inline(always)]
unsafe fn write_pair(pair: *mut u32, value: u64) {
    // SAFETY: the caller vouches for both registers.
    unsafe { pair.cast::<u64>().write_unaligned(value) }
}

macro_rules! binary_result {
    (traps, $value:expr) => {
        $value?
    };
    ($pure_or_compare:ident, $value:expr) => {
        $value
    };
}

macro_rules! define_run {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
        /// Interprets the function `entry` of `module` until it returns or traps; its results are
        /// then the first registers.
        ///
        /// # Safety
        ///
        /// `entry` is a function of `module`, whose tables `tables` are; `registers` holds
        /// [`MAX_STACK_SLOTS`] and its largest frame, `globals` as many cells as it has, and `calls`
        /// is empty.
        #[allow(clippy::too_many_arguments)]
        unsafe fn run<T, O: Observer>(
            module: &Module,
            entry: usize,
            host: &mut Host<T>,
            registers: &mut [u32],
            calls: &mut Vec<Caller>,
            memory: &mut GlobalMemory,
            globals: &mut [u32],
            tables: &mut Tables<'_>,
            fuel: &mut FuelMeter,
            observer: &mut O,
        ) -> Result<(), Stop> {
            let functions = module.functions();
            let plain = module.care() == Care::Plain;
            let charges_bulk = module.metering().charges_bulk();
            let stack = registers.as_mut_ptr();
            let mut function = entry;
            let mut frame = 0usize;
            let mut regs = stack;
            let mut code = functions[function].code().as_ptr();
            let mut pc = 0usize;
            // SAFETY (for every use below): the module check bounds each register operand, pair
            // and call window by the function's frame, each target, `BrTable`, `Offset` and `Objects`
            // record by its code, each callee, import and global cell by the module, and ends the
            // code with one that goes elsewhere, so the fetch never runs past it. A frame
            // is entered only if it starts at most at `MAX_STACK_SLOTS`, so every frame lies
            // inside `registers`.
            macro_rules! get {
                ($reg:expr) => {
                    *regs.add($reg as usize)
                };
            }
            macro_rules! get_value {
                (i32, $reg:expr) => {
                    get!($reg)
                };
                (i64, $reg:expr) => {
                    read_pair(regs.add($reg as usize))
                };
            }
            macro_rules! set {
                ($reg:expr, $value:expr) => {{
                    let value: u32 = $value;
                    *regs.add($reg as usize) = value;
                }};
            }
            macro_rules! set_value {
                (i32, $reg:expr, $value:expr) => {
                    set!($reg, $value as u32)
                };
                (i64, $reg:expr, $value:expr) => {{
                    let value = $value as u64;
                    write_pair(regs.add($reg as usize), value);
                }};
            }
            macro_rules! get_i128 {
                ($reg:expr) => {{
                    let [low, high] = [$reg, $reg + 2].map(|reg| get_value!(i64, reg));
                    u128::from(high) << 64 | u128::from(low)
                }};
            }
            macro_rules! set_i128 {
                ($reg:expr, $value:expr) => {{
                    let value: u128 = $value;
                    set_value!(i64, $reg, value);
                    set_value!(i64, $reg + 2, value >> 64);
                }};
            }
            macro_rules! set_binary64 {
                (compare, $reg:expr, $value:expr) => {
                    set_value!(i32, $reg, $value)
                };
                ($pure_or_traps:ident, $reg:expr, $value:expr) => {
                    set_value!(i64, $reg, $value)
                };
            }
            macro_rules! untyped {
                ($reg:expr) => {
                    UntypedValue::from_bits(get!($reg))
                };
            }
            macro_rules! long_offset {
                () => {
                    match *code.add(pc + 1) {
                        Instruction::Offset { value } => value,
                        _ => unreachable_unchecked(),
                    }
                };
            }
            macro_rules! objects {
                () => {
                    match *code.add(pc + 1) {
                        Instruction::Objects { table, source } => {
                            (usize::from(table), source as usize)
                        }
                        _ => unreachable_unchecked(),
                    }
                };
            }
            macro_rules! load {
                ($dst:expr, $base:expr, $offset:expr, $memory:ident, $value:ident) => {{
                    let value =
                        UntypedValue::load_typed::<$memory>(memory.data(), get!($base), $offset)?;
                    set_value!($value, $dst, value as $value);
                }};
            }
            macro_rules! store {
                ($src:expr, $base:expr, $offset:expr, $memory:ident, $value:ident) => {{
                    let value = get_value!($value, $src) as $memory;
                    memory
                        .store_window(get!($base), $offset, size_of::<$memory>())?
                        .copy_from_slice(&value.to_le_bytes());
                }};
            }
            // Enters `callee` in the frame at `start`, which its params are at the start of; `calls`
            // has every active function but the callee.
            macro_rules! enter {
                ($callee:expr, $start:expr, $depth:expr, $before:block) => {{
                    let callee = functions.get_unchecked($callee as usize);
                    let start = $start;
                    // The registers behind the largest start are why this test is no less a
                    // matter of memory safety than of v1's outcome.
                    if start + usize::from(callee.room()) > MAX_STACK_SLOTS {
                        return Err(no_room(callee, fuel).into());
                    }
                    if plain {
                        needs_care($depth, start, callee.helpers())?;
                    }
                    $before
                    function = $callee as usize;
                    frame = start;
                    regs = stack.add(frame);
                    regs.add(callee.params() as usize)
                        .write_bytes(0, callee.locals() as usize);
                    code = callee.code().as_ptr();
                    pc = 0;
                    observer.entry(function);
                }};
            }
            macro_rules! enter_nested {
                ($callee:expr, $base:expr) => {
                    enter!($callee, frame + $base as usize, calls.len() + 1, {
                        calls.push(Caller {
                            function: function as u32,
                            pc: pc as u32 + 1,
                            frame: frame as u32,
                        });
                    })
                };
            }
            // The callee takes over the frame, so it is as deep as the function it follows.
            macro_rules! enter_in_place {
                ($callee:expr, $base:expr) => {
                    enter!($callee, frame, calls.len(), {
                        let params = functions.get_unchecked($callee as usize).params();
                        core::ptr::copy(regs.add($base as usize), regs, params as usize);
                    })
                };
            }
            // Calls the host with the params and results from `base` on.
            macro_rules! call_host {
                ($import:expr, $base:expr) => {{
                    let import = module.imports().get_unchecked($import as usize);
                    let signature = module.signatures().get_unchecked(import.signature as usize);
                    let window = core::slice::from_raw_parts_mut(
                        regs.add($base as usize),
                        signature.window_words(),
                    );
                    fuel.charge(import.params_cost.into())?;
                    let start = frame + $base as usize;
                    if start + usize::from(import.room) > MAX_STACK_SLOTS {
                        return Err(TrapCode::StackOverflow.into());
                    }
                    fuel.charge(import.schedule.cost(window)?.into())?;
                    host.call(memory, fuel, import.id, signature, window)?;
                }};
            }
            // Hands the params from `base` on to the host, and its results to the caller.
            macro_rules! call_host_in_place {
                ($import:expr, $base:expr) => {{
                    let signature = module.imports().get_unchecked($import as usize).signature;
                    let params = module.signatures().get_unchecked(signature as usize);
                    core::ptr::copy(regs.add($base as usize), regs, params.param_words());
                    call_host!($import, 0);
                    leave!();
                }};
            }
            // Calls entry `index` of `table`; `pc` is at the last record of the instruction.
            macro_rules! call_indirect {
                ($sig:expr, $base:expr, $table:expr, $index:expr) => {{
                    let callee = tables.callee($table, get!($index))?;
                    if calls.len() >= N_MAX_RECURSION_DEPTH {
                        return Err(TrapCode::StackOverflow.into());
                    }
                    if module.signature_of(callee) != $sig {
                        return Err(TrapCode::BadSignature.into());
                    }
                    match callee {
                        Callee::Function(func) => {
                            enter_nested!(func, $base);
                            continue;
                        }
                        Callee::Import(import) => call_host!(import, $base),
                    }
                }};
            }
            macro_rules! tail_call_indirect {
                ($sig:expr, $base:expr, $table:expr, $index:expr) => {{
                    let callee = tables.callee($table, get!($index))?;
                    if module.signature_of(callee) != $sig {
                        return Err(TrapCode::BadSignature.into());
                    }
                    match callee {
                        Callee::Function(func) => enter_in_place!(func, $base),
                        Callee::Import(import) => call_host_in_place!(import, $base),
                    }
                }};
            }
            macro_rules! leave {
                () => {{
                    let Some(caller) = calls.pop() else {
                        return Ok(());
                    };
                    function = caller.function as usize;
                    frame = caller.frame as usize;
                    regs = stack.add(frame);
                    code = functions.get_unchecked(function).code().as_ptr();
                    pc = caller.pc as usize;
                }};
            }
            observer.entry(function);
            loop {
                observer.instruction(function, pc);
                match *code.add(pc) {
                    Instruction::Const { dst, value } => set!(dst, value),
                    Instruction::Move { dst, src } => set!(dst, get!(src)),
                    Instruction::Move64 { dst, src } => set_value!(i64, dst, get_value!(i64, src)),
                    $( Instruction::$u_var { dst, src } => set!(dst, untyped!(src).$u_eval().to_bits()), )*
                    $(
                        Instruction::$w_var { dst, src } => {
                            set_value!($w_dst, dst, i64_ops::$w_eval(get_value!($w_src, src)))
                        }
                    )*
                    $(
                        Instruction::$b_var { dst, lhs, rhs } => {
                            set!(dst, binary_result!($b_kind, untyped!(lhs).$b_eval(untyped!(rhs))).to_bits())
                        }
                        Instruction::$bi_var { dst, lhs, rhs } => {
                            let rhs = UntypedValue::from(rhs as i32);
                            set!(dst, binary_result!($b_kind, untyped!(lhs).$b_eval(rhs)).to_bits())
                        }
                        Instruction::$q_var { dst, lhs, rhs } => {
                            let (lhs, rhs) = (get_value!(i64, lhs), get_value!(i64, rhs));
                            set_binary64!($b_kind, dst, binary_result!($b_kind, i64_ops::$q_eval(lhs, rhs)))
                        }
                        Instruction::$qi_var { dst, lhs, rhs } => {
                            let (lhs, rhs) = (get_value!(i64, lhs), rhs as i64 as u64);
                            set_binary64!($b_kind, dst, binary_result!($b_kind, i64_ops::$q_eval(lhs, rhs)))
                        }
                    )*
                    Instruction::Select { dst, src, cond } => {
                        if get!(cond) == 0 {
                            set!(dst, get!(src));
                        }
                    }
                    Instruction::Select64 { dst, src, cond } => {
                        if get!(cond) == 0 {
                            set_value!(i64, dst, get_value!(i64, src));
                        }
                    }
                    $(
                        Instruction::$l_var { dst, base, offset } => {
                            load!(dst, base, u32::from(offset), $l_memory, $l_value)
                        }
                        Instruction::$ll_var { dst, base } => {
                            load!(dst, base, long_offset!(), $l_memory, $l_value);
                            pc += 1;
                        }
                    )*
                    $(
                        Instruction::$s_var { src, base, offset } => {
                            store!(src, base, u32::from(offset), $s_memory, $s_value)
                        }
                        Instruction::$sl_var { src, base } => {
                            store!(src, base, long_offset!(), $s_memory, $s_value);
                            pc += 1;
                        }
                    )*
                    // only ever read by the instruction before it, which steps over it
                    Instruction::Offset { .. } | Instruction::Objects { .. } => {
                        unreachable_unchecked()
                    }
                    Instruction::MemorySize { dst } => {
                        set!(dst, u32::from(memory.current_pages()))
                    }
                    Instruction::MemoryGrow { dst, delta } => {
                        let delta = get!(delta);
                        // v1 does not charge where its own guard, a signed one, already fails
                        let size = u32::from(memory.current_pages()).wrapping_add(delta);
                        if charges_bulk && size as i32 <= module.memory().page_limit as i32 {
                            fuel.charge(pages_cost(delta).into())?;
                        }
                        let old = Pages::new(delta).and_then(|delta| memory.grow(delta));
                        set!(dst, old.map_or(u32::MAX, u32::from))
                    }
                    Instruction::MemoryCopy { dst, src, len } => {
                        if charges_bulk {
                            fuel.charge(bulk_cost(get!(len)).into())?;
                        }
                        memory.copy_within(get!(src) as usize, get!(dst) as usize, get!(len) as usize)?
                    }
                    Instruction::MemoryFill { dst, value, len } => {
                        if charges_bulk {
                            fuel.charge(bulk_cost(get!(len)).into())?;
                        }
                        memory
                            .tracked_mut(get!(dst) as usize, get!(len) as usize)?
                            .fill(get!(value) as u8)
                    }
                    Instruction::MemoryInit { dst, src, len } => {
                        let (_, segment) = objects!();
                        let (dst, src, len) = (get!(dst), get!(src), get!(len));
                        let bytes = tables.data(segment, src, len, || {
                            if charges_bulk {
                                fuel.charge(bulk_cost(len).into())?;
                            }
                            Ok(())
                        })?;
                        memory.tracked_mut(dst as usize, len as usize)?.copy_from_slice(bytes);
                        pc += 1;
                    }
                    Instruction::TableGet { dst, index, table } => {
                        set!(dst, tables.get(table.into(), get!(index))?)
                    }
                    Instruction::TableSet { index, value, table } => {
                        tables.set(table.into(), get!(index), get!(value))?
                    }
                    Instruction::TableSize { dst, table } => set!(dst, tables.size(table.into())),
                    Instruction::TableGrow { dst, value, delta } => {
                        let (table, _) = objects!();
                        set!(dst, tables.grow(fuel, table, get!(value), get!(delta))?);
                        pc += 1;
                    }
                    Instruction::TableFill { dst, value, len } => {
                        let (table, _) = objects!();
                        tables.fill(fuel, table, [get!(dst), get!(value), get!(len)])?;
                        pc += 1;
                    }
                    Instruction::TableCopy { dst, src, len } => {
                        let (to, from) = objects!();
                        tables.copy(fuel, [to, from], [get!(dst), get!(src), get!(len)])?;
                        pc += 1;
                    }
                    Instruction::TableInit { dst, src, len } => {
                        let (table, segment) = objects!();
                        tables.init(fuel, table, segment, [get!(dst), get!(src), get!(len)])?;
                        pc += 1;
                    }
                    Instruction::ElemDrop { segment } => tables.drop_elements(segment as usize),
                    Instruction::DataDrop { segment } => tables.drop_data(segment as usize),
                    Instruction::I64MulWideS { dst, lhs, rhs } => {
                        let (lhs, rhs) = (get_value!(i64, lhs) as i64, get_value!(i64, rhs) as i64);
                        set_i128!(dst, (i128::from(lhs) * i128::from(rhs)) as u128)
                    }
                    Instruction::I64MulWideU { dst, lhs, rhs } => {
                        let (lhs, rhs) = (get_value!(i64, lhs), get_value!(i64, rhs));
                        set_i128!(dst, u128::from(lhs) * u128::from(rhs))
                    }
                    Instruction::I64Add128 { dst, lhs, rhs } => {
                        set_i128!(dst, get_i128!(lhs).wrapping_add(get_i128!(rhs)))
                    }
                    Instruction::I64Sub128 { dst, lhs, rhs } => {
                        set_i128!(dst, get_i128!(lhs).wrapping_sub(get_i128!(rhs)))
                    }
                    Instruction::GlobalGet { dst, cell } => {
                        set!(dst, *globals.get_unchecked(cell as usize))
                    }
                    Instruction::GlobalSet { src, cell } => {
                        *globals.get_unchecked_mut(cell as usize) = get!(src)
                    }
                    Instruction::Br { target } => {
                        pc = target as usize;
                        continue;
                    }
                    Instruction::BrEqz { cond, target } => {
                        if get!(cond) == 0 {
                            pc = target as usize;
                            continue;
                        }
                    }
                    Instruction::BrNez { cond, target } => {
                        if get!(cond) != 0 {
                            pc = target as usize;
                            continue;
                        }
                    }
                    $(
                        Instruction::$c_var { lhs, rhs, target } => {
                            if untyped!(lhs).$c_eval(untyped!(rhs)).to_bits() != 0 {
                                pc = target as usize;
                                continue;
                            }
                        }
                        Instruction::$ci_var { lhs, rhs, target } => {
                            if untyped!(lhs).$c_eval(UntypedValue::from(rhs as i32)).to_bits() != 0 {
                                pc = target as usize;
                                continue;
                            }
                        }
                    )*
                    Instruction::BrTable { index, len } => {
                        let last = len as usize - 1;
                        pc += 1 + (get!(index) as usize).min(last);
                        continue;
                    }
                    Instruction::Call { func, base } => {
                        if calls.len() >= N_MAX_RECURSION_DEPTH {
                            return Err(TrapCode::StackOverflow.into());
                        }
                        enter_nested!(func, base);
                        continue;
                    }
                    Instruction::CallIndirect { sig, base, index } => {
                        call_indirect!(sig, base, 0, index)
                    }
                    Instruction::CallTable { sig, base, index } => {
                        let (table, _) = objects!();
                        pc += 1;
                        call_indirect!(sig, base, table, index)
                    }
                    Instruction::ReturnCall { func, base } => {
                        enter_in_place!(func, base);
                        continue;
                    }
                    Instruction::ReturnCallIndirect { sig, base, index } => {
                        tail_call_indirect!(sig, base, 0, index);
                        continue;
                    }
                    Instruction::ReturnCallTable { sig, base, index } => {
                        let (table, _) = objects!();
                        tail_call_indirect!(sig, base, table, index);
                        continue;
                    }
                    Instruction::ReturnCallHost { import, base } => {
                        call_host_in_place!(import, base);
                        continue;
                    }
                    Instruction::CallHost { import, base } => {
                        if calls.len() >= N_MAX_RECURSION_DEPTH {
                            return Err(TrapCode::StackOverflow.into());
                        }
                        call_host!(import, base);
                    }
                    Instruction::HelperRoom { calls: nested, slots } => {
                        let helper = Helpers { calls: nested, slots };
                        if !has_room(calls.len(), frame, helper) {
                            return Err(TrapCode::StackOverflow.into());
                        }
                    }
                    Instruction::DivSRoom { lhs, rhs, slots } => {
                        // the operator itself traps between the two calls
                        let overflows = get_value!(i64, lhs) == i64::MIN as u64
                            && get_value!(i64, rhs) == u64::MAX;
                        let helper = Helpers { calls: 2 - u16::from(overflows), slots };
                        if !has_room(calls.len(), frame, helper) {
                            return Err(TrapCode::StackOverflow.into());
                        }
                    }
                    Instruction::Fuel { cost } => fuel.charge(cost.into())?,
                    Instruction::Return { base, count } => {
                        core::ptr::copy(regs.add(base as usize), regs, count as usize);
                        leave!();
                        continue;
                    }
                    Instruction::Trap { code } => return Err(code.into()),
                }
                pc += 1;
            }
        }
    };
}

for_each_instruction_family!(define_run);

/// Fails where v1 might not run one of the `helpers` of a function whose frame starts at `frame`,
/// `calls` calls deep.
fn needs_care(calls: usize, frame: usize, helpers: Helpers) -> Result<(), Stop> {
    if has_room(calls, frame, helpers) {
        return Ok(());
    }
    Err(Stop::NeedsCare {
        calls: calls + usize::from(helpers.calls),
        slots: frame + usize::from(helpers.slots),
    })
}

/// Whether v1 runs `helper` as part of a function whose frame starts at `frame`, `calls` calls
/// deep.
fn has_room(calls: usize, frame: usize, helper: Helpers) -> bool {
    calls + usize::from(helper.calls) <= N_MAX_RECURSION_DEPTH
        && frame + usize::from(helper.slots) <= MAX_STACK_SLOTS
}

/// How a call ends whose callee does not fit the value stack: v1 tests that behind the callee's
/// first charge.
#[cold]
fn no_room(callee: &Function, fuel: &mut FuelMeter) -> TrapCode {
    if let Some(&Instruction::Fuel { cost }) = callee.code().first() {
        if let Err(code) = fuel.charge(cost.into()) {
            return code;
        }
    }
    TrapCode::StackOverflow
}

impl<'m> Instance<'m> {
    /// Instantiates `module` without a host and without a fuel limit: a `CallHost` traps with
    /// [`TrapCode::UnknownExternalFunction`].
    pub fn new(module: &'m Module) -> Self {
        Self::with_host(module, (), |_, _, _, _| {
            Err(TrapCode::UnknownExternalFunction)
        })
    }
}

impl<'m, T> Instance<'m, T> {
    /// Instantiates `module` without a fuel limit: its memory with the data segments in it, its
    /// globals and tables, and room for every frame a run can reach. `handler` serves its host
    /// calls and works on `data`.
    ///
    /// # Panics
    ///
    /// If the module [traps](Module::instantiation_trap) when it is instantiated.
    pub fn with_host(module: &'m Module, data: T, handler: HostHandler<T>) -> Self {
        Self::with_fuel_limit(module, data, handler, None)
            .unwrap_or_else(|error| panic!("{error}, and no charge fails without a fuel limit"))
    }

    /// As [`Instance::with_host`], with `fuel_limit` for everything the instance does, its
    /// instantiation included; `None` is no limit. A limit of `u64::MAX` never runs out.
    ///
    /// # Errors
    ///
    /// [`Error::Instantiation`] when the initial memory costs more than the limit, or the module
    /// [traps](Module::instantiation_trap) then.
    pub fn with_fuel_limit(
        module: &'m Module,
        data: T,
        handler: HostHandler<T>,
        fuel_limit: Option<u64>,
    ) -> Result<Self, Error> {
        let init = module.memory();
        let mut fuel = FuelMeter::new(fuel_limit);
        if module.metering().charges_bulk() {
            fuel.charge(pages_cost(init.initial_pages).into())
                .map_err(|code| Error::Instantiation { code, consumed: 0 })?;
        }
        if let Some(code) = module.instantiation_trap() {
            let consumed = fuel.consumed();
            return Err(Error::Instantiation { code, consumed });
        }
        let mut memory = GlobalMemory::new(
            Pages::new_unchecked(init.initial_pages),
            Pages::new_unchecked(init.page_limit),
        );
        for segment in &init.data {
            memory
                .write(segment.offset as usize, &segment.bytes)
                .expect("the module check bounds every segment by the initial memory");
        }
        let frame = module
            .functions()
            .iter()
            .map(|function| function.registers() as usize)
            .max()
            .unwrap_or(0);
        Ok(Self {
            module,
            host: Host { data, handler },
            memory,
            globals: module.globals().to_vec(),
            tables: Tables::new(module),
            fuel,
            registers: vec![0; MAX_STACK_SLOTS + frame],
            calls: Vec::with_capacity(N_MAX_RECURSION_DEPTH),
        })
    }

    /// Runs the module's entry function on `params` and writes its results into `results`, both
    /// as words: an i64 is two, the low one first.
    ///
    /// The memory, the globals, the tables, the fuel and the host's data are as the last run left
    /// them, a trapped one included; every register of the entry function but the params starts at
    /// zero. A module without an entry function does nothing.
    ///
    /// # Errors
    ///
    /// [`Error::ParamCount`] or [`Error::ResultCount`] when the slices do not match the entry
    /// function's signature, checked before anything runs; [`Error::Trap`] when execution traps
    /// or a host call fails, with the handler's code; [`Error::NeedsCare`] when a plain module
    /// cannot say how it ends.
    pub fn execute(
        &mut self,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> Result<(), Error> {
        self.execute_observed(params, results, &mut Uncounted)
    }

    /// As [`Instance::execute`], on a slower run loop that counts what it executes; the counts
    /// are returned whether the run traps or not.
    ///
    /// # Errors
    ///
    /// As [`Instance::execute`].
    pub fn execute_counted(
        &mut self,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> (Result<(), Error>, Counts) {
        let mut counts = Counts {
            executed: self
                .module
                .functions()
                .iter()
                .map(|function| vec![0; function.code().len()])
                .collect(),
            entries: vec![0; self.module.functions().len()],
        };
        let result = self.execute_observed(params, results, &mut counts);
        (result, counts)
    }

    fn execute_observed(
        &mut self,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
        observer: &mut impl Observer,
    ) -> Result<(), Error> {
        let entry = self.module.entry_function();
        let (expected, returned) = entry.map_or((0, 0), |entry| (entry.params(), entry.results()));
        if params.len() != usize::from(expected) {
            return Err(Error::ParamCount {
                expected,
                given: params.len(),
            });
        }
        if results.len() != usize::from(returned) {
            return Err(Error::ResultCount {
                expected: returned,
                given: results.len(),
            });
        }
        let (Some(entry), Some(function)) = (self.module.entry(), entry) else {
            return Ok(());
        };
        // a run that trapped left its callers behind
        self.calls.clear();
        self.registers[..function.registers() as usize].fill(0);
        for (register, param) in self.registers.iter_mut().zip(params) {
            *register = param.to_bits();
        }
        // SAFETY: the instance's buffers and tables were made for this module, which has passed the
        // module check, and never shrink; `calls` was just cleared.
        unsafe {
            run(
                self.module,
                entry as usize,
                &mut self.host,
                &mut self.registers,
                &mut self.calls,
                &mut self.memory,
                &mut self.globals,
                &mut self.tables,
                &mut self.fuel,
                observer,
            )
        }?;
        for (result, &register) in results.iter_mut().zip(&self.registers) {
            *result = UntypedValue::from_bits(register);
        }
        Ok(())
    }

    /// The linear memory as the last run left it.
    pub fn memory(&self) -> &[u8] {
        self.memory.data()
    }

    /// The host's data as the last run left them.
    pub fn data(&self) -> &T {
        &self.host.data
    }

    /// The host's data, for the next run to work on.
    pub fn data_mut(&mut self) -> &mut T {
        &mut self.host.data
    }

    /// The fuel consumed since instantiation, which is part of it, or since the last
    /// [`Instance::reset_fuel`]. A charge that failed consumed nothing.
    pub fn fuel_consumed(&self) -> u64 {
        self.fuel.consumed()
    }

    /// What is left of the fuel limit; `None` without one.
    pub fn fuel_remaining(&self) -> Option<u64> {
        self.fuel.remaining()
    }

    /// Replaces the fuel limit and forgets what was consumed.
    pub fn reset_fuel(&mut self, fuel_limit: u64) {
        self.fuel = FuelMeter::new(Some(fuel_limit));
    }

    /// The global cells as the last run left them.
    pub fn globals(&self) -> &[u32] {
        &self.globals
    }
}
