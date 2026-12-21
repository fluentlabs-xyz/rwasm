#[cfg(test)]
mod tests;

use crate::{
    v2::{i64_ops, instruction::for_each_instruction_family, Error, Instruction, Module},
    TrapCode, UntypedValue, N_BYTES_PER_MEMORY_PAGE, N_MAX_RECURSION_DEPTH,
};
use alloc::{vec, vec::Vec};
use core::hint::unreachable_unchecked;

/// A module's state: its memory and globals, which persist from run to run, and the buffers its
/// runs reuse.
#[derive(Debug)]
pub struct Instance<'m> {
    module: &'m Module,
    memory: Vec<u8>,
    globals: Vec<u32>,
    /// Room for the largest frame of the module at every call depth. A callee's frame starts
    /// inside its caller's, so no run reaches the end.
    registers: Vec<u32>,
    calls: Vec<Caller>,
}

/// What a counted run executed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// The instructions executed, the one that trapped included. A `BrTable` and the `Br` record
    /// it selects are two; an `Offset` record is part of the instruction before it.
    pub instructions: u64,
    /// How often each function was entered, the module's entry by the host included.
    pub entries: Vec<u64>,
}

/// Where a `Return` continues: the caller, the instruction after the call and the caller's frame.
#[derive(Debug, Clone, Copy)]
struct Caller {
    function: u32,
    pc: u32,
    frame: u32,
}

/// Observes a run; the run loop is compiled once per implementation.
trait Observer {
    fn instruction(&mut self);
    fn entry(&mut self, function: usize);
}

/// The observer of a run that nobody counts.
struct Uncounted;

impl Observer for Uncounted {
    #[inline(always)]
    fn instruction(&mut self) {}

    #[inline(always)]
    fn entry(&mut self, _function: usize) {}
}

impl Observer for Counts {
    fn instruction(&mut self) {
        self.instructions += 1;
    }

    fn entry(&mut self, function: usize) {
        self.entries[function] += 1;
    }
}

/// The low word of a pair is in its first register on every host.
///
/// # Safety
///
/// `pair` points at two initialized registers.
#[inline(always)]
unsafe fn read_pair(pair: *const u32) -> u64 {
    // SAFETY: the caller vouches for both registers.
    let value = unsafe { pair.cast::<u64>().read_unaligned() };
    if cfg!(target_endian = "big") {
        value.rotate_left(32)
    } else {
        value
    }
}

/// # Safety
///
/// `pair` points at two writable registers.
#[inline(always)]
unsafe fn write_pair(pair: *mut u32, value: u64) {
    let value = if cfg!(target_endian = "big") {
        value.rotate_left(32)
    } else {
        value
    };
    // SAFETY: the caller vouches for both registers.
    unsafe { pair.cast::<u64>().write_unaligned(value) }
}

/// `memory.grow` by `delta` pages: the old page count, or `u32::MAX` above `page_limit` or
/// when the host has no memory left.
fn grow(memory: &mut Vec<u8>, delta: u32, page_limit: u32) -> u32 {
    let page = N_BYTES_PER_MEMORY_PAGE as usize;
    // the module check bounds the page limit, and so the size, by 65,536 pages
    let pages = (memory.len() / page) as u32;
    let within_limit = pages
        .checked_add(delta)
        .is_some_and(|new| new <= page_limit);
    if !within_limit || memory.try_reserve_exact(delta as usize * page).is_err() {
        return u32::MAX;
    }
    memory.resize(memory.len() + delta as usize * page, 0);
    pages
}

/// `memory.copy`: both ranges are checked before a byte is written.
fn copy(memory: &mut [u8], dst: u32, src: u32, len: u32) -> Result<(), TrapCode> {
    let end = u64::from(dst.max(src)) + u64::from(len);
    if end > memory.len() as u64 {
        return Err(TrapCode::MemoryOutOfBounds);
    }
    let src = src as usize;
    memory.copy_within(src..src + len as usize, dst as usize);
    Ok(())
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
        /// Interprets the entry function of `module` until it returns or traps; its results are
        /// then the first registers.
        ///
        /// # Safety
        ///
        /// `registers` holds `N_MAX_RECURSION_DEPTH + 1` times the largest frame of `module`,
        /// `globals` as many cells as the module, and `calls` is empty.
        unsafe fn run<O: Observer>(
            module: &Module,
            registers: &mut [u32],
            calls: &mut Vec<Caller>,
            memory: &mut Vec<u8>,
            globals: &mut [u32],
            observer: &mut O,
        ) -> Result<(), TrapCode> {
            let functions = module.functions();
            let page_limit = module.memory().page_limit;
            let stack = registers.as_mut_ptr();
            let mut function = module.entry() as usize;
            let mut frame = 0usize;
            let mut regs = stack;
            let mut code = functions[function].code().as_ptr();
            let mut pc = 0usize;
            // SAFETY (for every use below): the module check bounds each register operand, pair
            // and call window by the function's frame, each target, `BrTable` record and `Offset`
            // record by its code, each callee and global cell by the module, and ends the code
            // with a `Br`, `Return` or `Trap`, so the fetch never runs past it. A frame starts
            // inside its caller's and at most `N_MAX_RECURSION_DEPTH` calls are active, so
            // every frame lies inside `registers`.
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
            macro_rules! load {
                ($dst:expr, $base:expr, $offset:expr, $memory:ident, $value:ident) => {{
                    let value = UntypedValue::load_typed::<$memory>(memory, get!($base), $offset)?;
                    set_value!($value, $dst, value as $value);
                }};
            }
            macro_rules! store {
                ($src:expr, $base:expr, $offset:expr, $memory:ident, $value:ident) => {{
                    let value = get_value!($value, $src) as $memory;
                    UntypedValue::store_typed::<$memory>(memory, get!($base), $offset, value)?;
                }};
            }
            macro_rules! enter {
                ($callee:expr, $base:expr) => {{
                    calls.push(Caller {
                        function: function as u32,
                        pc: pc as u32 + 1,
                        frame: frame as u32,
                    });
                    function = $callee as usize;
                    frame += $base as usize;
                    regs = stack.add(frame);
                    let callee = functions.get_unchecked(function);
                    regs.add(callee.params() as usize)
                        .write_bytes(0, callee.locals() as usize);
                    code = callee.code().as_ptr();
                    pc = 0;
                    observer.entry(function);
                }};
            }
            observer.entry(function);
            loop {
                observer.instruction();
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
                    Instruction::Offset { .. } => unreachable_unchecked(),
                    Instruction::MemorySize { dst } => {
                        set!(dst, (memory.len() / N_BYTES_PER_MEMORY_PAGE as usize) as u32)
                    }
                    Instruction::MemoryGrow { dst, delta } => {
                        set!(dst, grow(memory, get!(delta), page_limit))
                    }
                    Instruction::MemoryCopy { dst, src, len } => {
                        copy(memory, get!(dst), get!(src), get!(len))?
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
                            return Err(TrapCode::StackOverflow);
                        }
                        enter!(func, base);
                        continue;
                    }
                    Instruction::CallIndirect { sig, base, index } => {
                        let callee = module
                            .table()
                            .get(get!(index) as usize)
                            .ok_or(TrapCode::TableOutOfBounds)?
                            .ok_or(TrapCode::IndirectCallToNull)?;
                        if calls.len() >= N_MAX_RECURSION_DEPTH {
                            return Err(TrapCode::StackOverflow);
                        }
                        if functions.get_unchecked(callee as usize).signature() != sig {
                            return Err(TrapCode::BadSignature);
                        }
                        enter!(callee, base);
                        continue;
                    }
                    Instruction::Return { base, count } => {
                        core::ptr::copy(regs.add(base as usize), regs, count as usize);
                        let Some(caller) = calls.pop() else {
                            return Ok(());
                        };
                        function = caller.function as usize;
                        frame = caller.frame as usize;
                        regs = stack.add(frame);
                        code = functions.get_unchecked(function).code().as_ptr();
                        pc = caller.pc as usize;
                        continue;
                    }
                    Instruction::Trap { code } => return Err(code),
                }
                pc += 1;
            }
        }
    };
}

for_each_instruction_family!(define_run);

impl<'m> Instance<'m> {
    /// Instantiates `module`: its memory with the data segments in it, its globals, and room for
    /// every frame a run can reach.
    pub fn new(module: &'m Module) -> Self {
        let init = module.memory();
        let mut memory = vec![0; init.initial_pages as usize * N_BYTES_PER_MEMORY_PAGE as usize];
        for segment in &init.data {
            // the module check bounds every segment by the initial memory
            let start = segment.offset as usize;
            memory[start..start + segment.bytes.len()].copy_from_slice(&segment.bytes);
        }
        let frame = module
            .functions()
            .iter()
            .map(|function| function.registers() as usize)
            .max()
            .unwrap_or(0);
        Self {
            module,
            memory,
            globals: module.globals().to_vec(),
            registers: vec![0; (N_MAX_RECURSION_DEPTH + 1) * frame],
            calls: Vec::with_capacity(N_MAX_RECURSION_DEPTH),
        }
    }

    /// Runs the module's entry function on `params` and writes its results into `results`, both
    /// as words: an i64 is two, the low one first.
    ///
    /// The memory and the globals are as the last run left them, a trapped one included; every
    /// register of the entry function but the params starts at zero.
    ///
    /// # Errors
    ///
    /// [`Error::ParamCount`] or [`Error::ResultCount`] when the slices do not match the entry
    /// function's signature, checked before anything runs; [`Error::Trap`] when execution traps.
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
            instructions: 0,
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
        let function = self.module.entry_function();
        if params.len() != function.params() as usize {
            return Err(Error::ParamCount {
                expected: function.params(),
                given: params.len(),
            });
        }
        if results.len() != function.results() as usize {
            return Err(Error::ResultCount {
                expected: function.results(),
                given: results.len(),
            });
        }
        // a run that trapped left its callers behind
        self.calls.clear();
        self.registers[..function.registers() as usize].fill(0);
        for (register, param) in self.registers.iter_mut().zip(params) {
            *register = param.to_bits();
        }
        // SAFETY: the instance's buffers were sized for this module, which has passed the module
        // check, and never shrink; `calls` was just cleared.
        unsafe {
            run(
                self.module,
                &mut self.registers,
                &mut self.calls,
                &mut self.memory,
                &mut self.globals,
                observer,
            )
        }
        .map_err(Error::Trap)?;
        for (result, &register) in results.iter_mut().zip(&self.registers) {
            *result = UntypedValue::from_bits(register);
        }
        Ok(())
    }

    /// The linear memory as the last run left it.
    pub fn memory(&self) -> &[u8] {
        &self.memory
    }
}
