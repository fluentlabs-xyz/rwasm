//! The loop that interprets the code of a module.

use super::{registers::Position, Counts, Instance, Outcome, Pause};
use crate::{
    v2::{
        fuel::{bulk_cost, pages_cost, FuelMeter},
        i64_ops,
        instruction::for_each_instruction_family,
        Callee, Function, Instruction, Module, Place,
    },
    Pages, TrapCode, UntypedValue, N_MAX_RECURSION_DEPTH,
};
use core::hint::unreachable_unchecked;

/// Where a `Return` continues: the caller, the instruction after the call and the caller's frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct Caller {
    pub(super) function: u32,
    pub(super) pc: u32,
    pub(super) frame: Position,
}

/// Observes a run; the run loop is compiled once per implementation.
pub(super) trait Observer {
    /// `pc` tells the place in the function's code. It is asked only where someone counts: a place
    /// that the loop has at hand for every instruction is computed for every one.
    fn instruction(&mut self, function: usize, pc: impl FnOnce() -> usize);
    fn entry(&mut self, function: usize);
}

/// The observer of a run that nobody counts.
pub(super) struct Uncounted;

impl Observer for Uncounted {
    #[inline(always)]
    fn instruction(&mut self, _function: usize, _pc: impl FnOnce() -> usize) {}

    #[inline(always)]
    fn entry(&mut self, _function: usize) {}
}

impl Observer for Counts {
    fn instruction(&mut self, function: usize, pc: impl FnOnce() -> usize) {
        self.executed[function][pc()] += 1;
    }

    fn entry(&mut self, function: usize) {
        self.entries[function] += 1;
    }
}

/// The low word of a pair is in its first register. It is read and written by the word: on a 32-bit
/// machine a pair at an address that may not be a multiple of eight is eight accesses otherwise.
///
/// # Safety
///
/// `pair` points at two initialized registers.
#[inline(always)]
unsafe fn read_pair(pair: *const u32) -> u64 {
    // SAFETY: the caller vouches for both registers.
    unsafe { u64::from(pair.add(1).read()) << 32 | u64::from(pair.read()) }
}

/// # Safety
///
/// `pair` points at two writable registers.
#[inline(always)]
unsafe fn write_pair(pair: *mut u32, value: u64) {
    // SAFETY: the caller vouches for both registers.
    unsafe {
        pair.write(value as u32);
        pair.add(1).write((value >> 32) as u32);
    }
}

macro_rules! load_as {
    (u8, $view:ident, $address:expr, $offset:expr) => {
        $view.load8($address, $offset)?
    };
    (i8, $view:ident, $address:expr, $offset:expr) => {
        $view.load8($address, $offset)? as i8
    };
    (u16, $view:ident, $address:expr, $offset:expr) => {
        $view.load16($address, $offset)?
    };
    (i16, $view:ident, $address:expr, $offset:expr) => {
        $view.load16($address, $offset)? as i16
    };
    (u32, $view:ident, $address:expr, $offset:expr) => {
        $view.load($address, $offset)?
    };
    (i32, $view:ident, $address:expr, $offset:expr) => {
        $view.load($address, $offset)? as i32
    };
    (u64, $view:ident, $address:expr, $offset:expr) => {
        $view.load64($address, $offset)?
    };
    (i64, $view:ident, $address:expr, $offset:expr) => {
        $view.load64($address, $offset)? as i64
    };
}

macro_rules! store_as {
    (u8, $view:ident, $address:expr, $offset:expr, $value:expr) => {
        $view.store8($address, $offset, UntypedValue::from_bits($value as u32))?
    };
    (u16, $view:ident, $address:expr, $offset:expr, $value:expr) => {
        $view.store16($address, $offset, UntypedValue::from_bits($value as u32))?
    };
    (u32, $view:ident, $address:expr, $offset:expr, $value:expr) => {
        $view.store($address, $offset, UntypedValue::from_bits($value as u32))?
    };
    (u64, $view:ident, $address:expr, $offset:expr, $value:expr) => {
        $view.store64($address, $offset, $value)?
    };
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
        /// Interprets the module of `instance` from `start` on until its entry function returns,
        /// whose results are then the first registers, or until a host call pauses or something
        /// traps.
        ///
        /// # Safety
        ///
        /// `start` is where a function of the module begins or where one that is called goes on,
        /// and so is each of `instance.calls`, in the order in which they were called. The frame of
        /// each lies in `instance.registers`.
        pub(super) unsafe fn run<T, O: Observer>(
            instance: &mut Instance<T>,
            start: Caller,
            observer: &mut O,
        ) -> Result<Outcome, TrapCode> {
            let Instance {
                module,
                host,
                memory,
                globals,
                tables,
                fuel,
                registers,
                calls,
                paused,
            } = instance;
            let module: &Module = module;
            let functions = module.functions();
            let instructions = module.instructions().as_ptr();
            let charges_bulk = module.metering().charges_bulk();
            let mut stack = registers.as_mut_ptr();
            let mut stack_end = registers.end();
            let mut function = start.function as usize;
            let mut frame = start.frame;
            // SAFETY (for every use below): the module has passed its check, and no one can change
            // it since. That check bounds each register operand, pair and call window by the
            // function's frame, each target, `BrTable`, `Offset` and `Objects` record by its code,
            // each callee, import and global cell by the module, and ends the code with an
            // instruction that goes elsewhere, so the fetch never runs past it. The caller vouches
            // for the first frame, and `enter` lets a function start only once its whole frame lies
            // inside `registers`; whatever moves them takes `stack`, `stack_end` and `regs` anew.
            let mut regs = stack.byte_add(frame.bytes());
            let mut code = instructions.add(functions.get_unchecked(function).start());
            let mut ip = code.add(start.pc as usize);
            // Every load and store of the loop goes through the view. Whatever goes past it borrows
            // the memory, so the view cannot be used again before it is made anew.
            let mut view = memory.view();
            macro_rules! at {
                ($place:expr) => {{
                    let place: Place = $place;
                    regs.byte_add(usize::from(place.bytes()))
                }};
            }
            macro_rules! get {
                ($place:expr) => {
                    at!($place).read()
                };
            }
            macro_rules! get_value {
                (i32, $place:expr) => {
                    get!($place)
                };
                (i64, $place:expr) => {
                    read_pair(at!($place))
                };
            }
            macro_rules! set {
                ($place:expr, $value:expr) => {{
                    let value: u32 = $value;
                    at!($place).write(value);
                }};
            }
            macro_rules! set_value {
                (i32, $place:expr, $value:expr) => {
                    set!($place, $value as u32)
                };
                (i64, $place:expr, $value:expr) => {{
                    let value = $value as u64;
                    write_pair(at!($place), value);
                }};
            }
            macro_rules! get_i128 {
                ($place:expr) => {{
                    let low = at!($place);
                    u128::from(read_pair(low.add(2))) << 64 | u128::from(read_pair(low))
                }};
            }
            macro_rules! set_i128 {
                ($place:expr, $value:expr) => {{
                    let value: u128 = $value;
                    let low = at!($place);
                    write_pair(low, value as u64);
                    write_pair(low.add(2), (value >> 64) as u64);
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
                    match *ip.add(1) {
                        Instruction::Offset { value } => value,
                        _ => unreachable_unchecked(),
                    }
                };
            }
            macro_rules! objects {
                () => {
                    match *ip.add(1) {
                        Instruction::Objects { table, source } => {
                            (usize::from(table), source as usize)
                        }
                        _ => unreachable_unchecked(),
                    }
                };
            }
            macro_rules! load {
                ($dst:expr, $base:expr, $offset:expr, $memory:ident, $value:ident) => {{
                    let value = load_as!($memory, view, untyped!($base), $offset);
                    set_value!($value, $dst, value as $value);
                }};
            }
            macro_rules! store {
                ($src:expr, $base:expr, $offset:expr, $memory:ident, $value:ident) => {{
                    let value = get_value!($value, $src) as $memory;
                    store_as!($memory, view, untyped!($base), $offset, value);
                }};
            }
            // Makes the frame of `callee` at `start` a part of `registers`; no function is entered
            // by another way.
            macro_rules! make_room {
                ($callee:expr, $start:expr) => {{
                    let end = $start.behind($callee.registers());
                    if end > stack_end {
                        if !registers.reach(end) {
                            return Err(no_room(module, $callee, fuel));
                        }
                        stack = registers.as_mut_ptr();
                        stack_end = registers.end();
                    }
                }};
            }
            // Goes on in `callee`, whose params are at the start of `frame`.
            macro_rules! enter {
                ($func:expr, $callee:expr) => {{
                    function = $func as usize;
                    // few, so a call to clear them costs more than they do
                    let mut local = regs.add($callee.params() as usize);
                    let end = local.add($callee.locals() as usize);
                    while local != end {
                        local.write(0);
                        local = local.add(1);
                    }
                    code = instructions.add($callee.start());
                    ip = code;
                    observer.entry(function);
                }};
            }
            // Notes where the call that `ip` is at the last record of goes on.
            macro_rules! open_call {
                () => {
                    calls.push(Caller {
                        function: function as u32,
                        pc: ip.offset_from(code) as u32 + 1,
                        frame,
                    })
                };
            }
            macro_rules! enter_nested {
                ($func:expr, $base:expr) => {{
                    let callee = functions.get_unchecked($func as usize);
                    let start = frame.at($base);
                    make_room!(callee, start);
                    open_call!();
                    frame = start;
                    regs = stack.byte_add(frame.bytes());
                    enter!($func, callee);
                }};
            }
            // The callee takes over the frame, so it is as deep as the function it follows.
            macro_rules! enter_in_place {
                ($func:expr, $base:expr) => {{
                    let callee = functions.get_unchecked($func as usize);
                    make_room!(callee, frame);
                    // the registers may have moved
                    regs = stack.byte_add(frame.bytes());
                    move_down!($base, callee.params());
                    enter!($func, callee);
                }};
            }
            // Moves the registers from `base` on to the start of the frame.
            macro_rules! move_down {
                ($base:expr, $count:expr) => {{
                    let from = at!($base);
                    for register in 0..usize::from($count) {
                        regs.add(register).write(from.add(register).read());
                    }
                }};
            }
            // Calls the host with the params and results from `window` on; `$open` is what a
            // function entered in its place would do to `calls`.
            macro_rules! call_host {
                ($import:expr, $window:expr, $open:block) => {{
                    let import = module.imports().get_unchecked($import as usize);
                    let signature = module.signatures().get_unchecked(usize::from(import.signature));
                    let start: Position = $window;
                    let window = core::slice::from_raw_parts_mut(
                        stack.byte_add(start.bytes()),
                        signature.window_words(),
                    );
                    fuel.charge(import.params_cost)?;
                    fuel.charge(import.schedule.cost(window)?)?;
                    match host.call(memory, fuel, import.id, signature, window) {
                        Ok(()) => view = memory.view(),
                        Err(TrapCode::InterruptionCalled) => {
                            $open;
                            *paused = Some(Pause {
                                window: start,
                                // the module check bounds the words of a signature
                                results: signature.result_words() as u16,
                            });
                            return Ok(Outcome::Paused);
                        }
                        Err(code) => return Err(code),
                    }
                }};
            }
            // Hands the params from `base` on to the host, and its results to the caller.
            macro_rules! call_host_in_place {
                ($import:expr, $base:expr) => {{
                    let signature = module.imports().get_unchecked($import as usize).signature;
                    let types = module.signatures().get_unchecked(usize::from(signature));
                    move_down!($base, types.param_words() as u16);
                    call_host!($import, frame, {});
                    leave!();
                }};
            }
            // Calls entry `index` of `table`; `ip` is at the last record of the instruction.
            macro_rules! call_indirect {
                ($sig:expr, $base:expr, $table:expr, $index:expr) => {{
                    let callee = tables.callee(module, $table, get!($index))?;
                    // the entry is looked at whole before the call is counted, as compiled code does
                    if module.signature_of(callee) != $sig {
                        return Err(TrapCode::BadSignature);
                    }
                    if calls.len() >= N_MAX_RECURSION_DEPTH {
                        return Err(TrapCode::StackOverflow);
                    }
                    match callee {
                        Callee::Function(func) => {
                            enter_nested!(func, $base);
                            continue;
                        }
                        Callee::Import(import) => {
                            call_host!(import, frame.at($base), { open_call!() })
                        }
                    }
                }};
            }
            macro_rules! tail_call_indirect {
                ($sig:expr, $base:expr, $table:expr, $index:expr) => {{
                    let callee = tables.callee(module, $table, get!($index))?;
                    if module.signature_of(callee) != $sig {
                        return Err(TrapCode::BadSignature);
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
                        return Ok(Outcome::Ended);
                    };
                    function = caller.function as usize;
                    frame = caller.frame;
                    regs = stack.byte_add(frame.bytes());
                    code = instructions.add(functions.get_unchecked(function).start());
                    ip = code.add(caller.pc as usize);
                }};
            }
            loop {
                observer.instruction(function, || ip.offset_from(code) as usize);
                match *ip {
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
                            ip = ip.add(1);
                        }
                    )*
                    $(
                        Instruction::$s_var { src, base, offset } => {
                            store!(src, base, u32::from(offset), $s_memory, $s_value)
                        }
                        Instruction::$sl_var { src, base } => {
                            store!(src, base, long_offset!(), $s_memory, $s_value);
                            ip = ip.add(1);
                        }
                    )*
                    // only ever read by the instruction before it, which steps over it
                    Instruction::Offset { .. } | Instruction::Objects { .. } => {
                        unreachable_unchecked()
                    }
                    Instruction::MemorySize { dst } => {
                        set!(dst, view.pages())
                    }
                    Instruction::MemoryGrow { dst, delta } => {
                        let delta = get!(delta);
                        // no charge where the new size, as a signed number, is above the limit
                        let size = view.pages().wrapping_add(delta);
                        if charges_bulk && size as i32 <= module.memory().page_limit as i32 {
                            fuel.charge(pages_cost(delta))?;
                        }
                        let old = Pages::new(delta).and_then(|delta| memory.grow(delta));
                        view = memory.view();
                        set!(dst, old.map_or(u32::MAX, u32::from))
                    }
                    Instruction::MemoryCopy { dst, src, len } => {
                        if charges_bulk {
                            fuel.charge(bulk_cost(get!(len)))?;
                        }
                        memory.copy_within(get!(src) as usize, get!(dst) as usize, get!(len) as usize)?;
                        view = memory.view();
                    }
                    Instruction::MemoryFill { dst, value, len } => {
                        if charges_bulk {
                            fuel.charge(bulk_cost(get!(len)))?;
                        }
                        memory
                            .tracked_mut(get!(dst) as usize, get!(len) as usize)?
                            .fill(get!(value) as u8);
                        view = memory.view();
                    }
                    Instruction::MemoryInit { dst, src, len } => {
                        let (_, segment) = objects!();
                        let (dst, src, len) = (get!(dst), get!(src), get!(len));
                        let bytes = tables.data(module, segment, src, len, || {
                            if charges_bulk {
                                fuel.charge(bulk_cost(len))?;
                            }
                            Ok(())
                        })?;
                        memory.tracked_mut(dst as usize, len as usize)?.copy_from_slice(bytes);
                        view = memory.view();
                        ip = ip.add(1);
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
                        set!(dst, tables.grow(module, fuel, table, get!(value), get!(delta))?);
                        ip = ip.add(1);
                    }
                    Instruction::TableFill { dst, value, len } => {
                        let (table, _) = objects!();
                        tables.fill(module, fuel, table, [get!(dst), get!(value), get!(len)])?;
                        ip = ip.add(1);
                    }
                    Instruction::TableCopy { dst, src, len } => {
                        let (to, from) = objects!();
                        tables.copy(module, fuel, [to, from], [get!(dst), get!(src), get!(len)])?;
                        ip = ip.add(1);
                    }
                    Instruction::TableInit { dst, src, len } => {
                        let (table, segment) = objects!();
                        tables.init(module, fuel, table, segment, [get!(dst), get!(src), get!(len)])?;
                        ip = ip.add(1);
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
                        ip = code.add(target as usize);
                        continue;
                    }
                    Instruction::BrEqz { cond, target } => {
                        if get!(cond) == 0 {
                            ip = code.add(target as usize);
                            continue;
                        }
                    }
                    Instruction::BrNez { cond, target } => {
                        if get!(cond) != 0 {
                            ip = code.add(target as usize);
                            continue;
                        }
                    }
                    $(
                        Instruction::$c_var { lhs, rhs, target } => {
                            if untyped!(lhs).$c_eval(untyped!(rhs)).to_bits() != 0 {
                                ip = code.add(target as usize);
                                continue;
                            }
                        }
                        Instruction::$ci_var { lhs, rhs, target } => {
                            if untyped!(lhs).$c_eval(UntypedValue::from(rhs as i32)).to_bits() != 0 {
                                ip = code.add(target as usize);
                                continue;
                            }
                        }
                    )*
                    Instruction::BrTable { index, len } => {
                        let last = len as usize - 1;
                        ip = ip.add(1 + (get!(index) as usize).min(last));
                        continue;
                    }
                    Instruction::Call { func, base } => {
                        if calls.len() >= N_MAX_RECURSION_DEPTH {
                            return Err(TrapCode::StackOverflow);
                        }
                        enter_nested!(func, base);
                        continue;
                    }
                    Instruction::CallIndirect { sig, base, index } => {
                        call_indirect!(sig, base, 0, index)
                    }
                    Instruction::CallTable { sig, base, index } => {
                        let (table, _) = objects!();
                        ip = ip.add(1);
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
                            return Err(TrapCode::StackOverflow);
                        }
                        call_host!(import, frame.at(base), { open_call!() });
                    }
                    Instruction::Fuel { cost } => fuel.charge(cost)?,
                    Instruction::Return { base, count } => {
                        move_down!(base, count);
                        leave!();
                        continue;
                    }
                    Instruction::Trap { code } => return Err(code),
                }
                ip = ip.add(1);
            }
        }
    };
}

for_each_instruction_family!(define_run);

/// How a call ends whose callee does not fit behind the frames that are open: it takes what the
/// callee charges first, before it is found out.
#[cold]
fn no_room(module: &Module, callee: &Function, fuel: &mut FuelMeter) -> TrapCode {
    if let Some(&Instruction::Fuel { cost }) = module.code(callee).first() {
        if let Err(code) = fuel.charge(cost) {
            return code;
        }
    }
    TrapCode::StackOverflow
}
