//! Random programs written in rWasm itself: three functions or fewer that call each other, and an
//! entry that sets up memory and a table.
use crate::{
    compiler::snippets::Snippet, made_ready, InstructionSet, Opcode, Opcode::*, RwasmModule,
    RwasmModuleInner,
};
use alloc::{vec, vec::Vec};
use rand::{rngs::StdRng, seq::IndexedRandom, Rng, SeedableRng};
use std::sync::LazyLock;

/// The one function of the host that the programs call: an `i32` for an `i32`.
pub(super) const HOST: u32 = 7;
/// The globals that they use, the first of which alone the entry does not set.
pub(super) const GLOBALS: [u32; 3] = [0, 2, 5];

/// How a program uses the stack.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Stack {
    /// As the compiler's code does: each operation has one height, however it is reached, and the
    /// `StackCheck` of a function names its peak.
    Compiled,
    /// Anyhow: some operations, depths and peaks are wrong, branches join different heights, and some
    /// jumps and calls go to any place of the code.
    Arbitrary,
}

/// A module as the compiler gives it and as it runs.
pub(super) struct Program {
    pub(super) stored: RwasmModule,
    pub(super) ready: RwasmModule,
    /// The height that the stack of its function has before each operation, helpers left out.
    pub(super) heights: Vec<Option<u32>>,
}

/// The helpers of the 64-bit operators, which stand at the front of each program, and where each one
/// begins. The first operation is no function: a table's empty entry points to it.
static HELPERS: LazyLock<(Vec<Opcode>, [u32; Snippet::ALL.len()])> = LazyLock::new(|| {
    let mut code = InstructionSet {
        instr: vec![Return],
    };
    let mut starts = [0; Snippet::ALL.len()];
    for (snippet, start) in Snippet::ALL.iter().zip(&mut starts) {
        *start = code.instr.len() as u32;
        code.op_stack_check(snippet.max_stack_height());
        snippet.emit(&mut code);
        code.op_return();
    }
    let core = starts[Snippet::ALL.len() - 1];
    for operation in &mut code.instr {
        if matches!(operation, CallInternal(_)) {
            *operation = CallInternal(core);
        }
    }
    (code.instr, starts)
});

pub(super) fn word(random: &mut StdRng) -> u32 {
    match random.random_range(0..10) {
        0 => 0,
        1 => 1,
        2 => u32::MAX,
        3 => 1 << 31,
        // around the end of the memory
        4 | 5 => 65536 * random.random_range(1..3) - random.random_range(0..6),
        // around the edge of what a mark stands for
        6 => 4096 * random.random_range(1..16) - random.random_range(0..6),
        7 => random.random(),
        _ => random.random_range(0..4096),
    }
}

fn offset(random: &mut StdRng) -> u32 {
    match random.random_range(0..8) {
        0 => word(random),
        _ => random.random_range(0..64),
    }
}

/// A function while it is written.
struct Function<'r> {
    random: &'r mut StdRng,
    code: Vec<Opcode>,
    /// The height of the stack before each operation.
    heights: Vec<u32>,
    height: u32,
    peak: u32,
    /// The height that the locals take.
    locals: u32,
    /// The number of functions that there are besides the entry.
    functions: u32,
    /// The branches whose target is set.
    skips: Vec<usize>,
}

impl Function<'_> {
    fn below(&mut self, bound: u32) -> u32 {
        self.random.random_range(0..bound)
    }

    fn often(&mut self) -> bool {
        self.random.random_bool(0.5)
    }

    /// Adds `operation`, which takes and leaves so many cells.
    fn op(&mut self, operation: Opcode, takes: u32, leaves: u32) {
        self.heights.push(self.height);
        self.code.push(operation);
        self.height = self.height - takes + leaves;
        self.peak = self.peak.max(self.height);
    }

    fn get(&mut self) {
        let depth = 1 + self.below(self.height);
        self.op(LocalGet(depth), 0, 1);
    }

    fn set(&mut self) {
        let depth = 1 + self.below(self.height - 1);
        self.op(LocalSet(depth), 1, 0);
    }

    fn tee(&mut self) {
        let depth = 1 + self.below(self.height);
        self.op(LocalTee(depth), 1, 1);
    }

    fn constant(&mut self) {
        let word = word(self.random);
        self.op(I32Const(word.into()), 0, 1);
    }

    fn offset(&mut self) -> u32 {
        offset(self.random)
    }

    /// Fills the stack above the locals up to `count` cells.
    fn need(&mut self, count: u32) {
        while self.height < self.locals + count {
            match self.often() {
                true => self.get(),
                false => self.constant(),
            }
        }
    }

    /// Adds some operations that belong together.
    fn step(&mut self) {
        if self.height > self.locals + 12 {
            return self.op(BulkDrop(4), 4, 0);
        }
        match self.below(56) {
            0..3 => self.get(),
            3 => self.constant(),
            4 => {
                self.need(1);
                self.set();
                self.maybe(Self::get)
            }
            5 => {
                self.need(1);
                self.tee();
                self.maybe(Self::get)
            }
            6..10 => {
                self.get();
                self.constant();
                self.op(I32Add, 2, 1);
                let offset = self.offset();
                match self.below(6) {
                    0 => self.set(),
                    1 => self.tee(),
                    2 => self.op(I32Load8U(offset), 1, 1),
                    3 => self.op(I32Load(offset), 1, 1),
                    _ => {}
                }
            }
            10..13 => {
                self.get();
                let offset = self.offset();
                match self.often() {
                    true => self.op(I32Load(offset), 1, 1),
                    false => self.op(I32Load8U(offset), 1, 1),
                }
                match self.below(3) {
                    0 => self.set(),
                    1 => self.get(),
                    _ => {}
                }
            }
            13..17 => {
                self.get();
                self.get();
                let offset = self.offset();
                match self.below(5) {
                    0 => self.op(I32Store(offset), 2, 0),
                    1 => self.op(I32Store8(offset), 2, 0),
                    2 => self.op(I32Store16(offset), 2, 0),
                    3 => self.op(I32Add, 2, 1),
                    _ => {}
                }
            }
            17 => {
                self.get();
                let word = word(self.random);
                self.op(I64Const32S(word.into()), 0, 2)
            }
            18 => {
                let word = word(self.random);
                self.op(I64Const32U(word.into()), 0, 2)
            }
            19 | 20 => {
                self.need(1);
                self.constant();
                let operator = *[I32Add, I32And].choose(self.random).unwrap();
                self.op(operator, 2, 1);
                match self.below(4) {
                    0 => self.set(),
                    1 => self.tee(),
                    _ => {}
                }
            }
            21 | 22 => {
                self.need(1);
                self.op(BrIfNez(0.into()), 1, 0);
                self.maybe(Self::fuel)
            }
            23 => {
                self.need(1);
                self.op(BrIfEqz(0.into()), 1, 0)
            }
            24 | 25 => {
                self.need(2);
                let operator = *[I32Ne, I32LtU].choose(self.random).unwrap();
                self.op(operator, 2, 1);
                self.maybe(|function| function.op(BrIfNez(0.into()), 1, 0))
            }
            26 => {
                self.need(3);
                self.op(Drop, 1, 0);
                let offset = self.offset();
                self.op(I32Store(offset), 2, 0)
            }
            27 => self.fuel(),
            28 => {
                let fuel = self.below(12);
                self.op(I32Const(fuel.into()), 0, 1);
                self.op(ConsumeFuelStack, 1, 0)
            }
            29..32 => {
                let operators = [
                    I32Eq, I32LtS, I32GtS, I32GtU, I32LeS, I32LeU, I32GeS, I32GeU, I32Sub, I32Mul,
                    I32Or, I32Xor, I32Shl, I32ShrS, I32ShrU, I32Rotl, I32Rotr, I32DivU, I32DivS,
                    I32RemS, I32RemU,
                ];
                self.need(2);
                let operator = *operators.choose(self.random).unwrap();
                if operator == I32DivS && self.below(4) == 0 {
                    // the one division that overflows
                    self.op(I32Const((1u32 << 31).into()), 0, 1);
                    self.op(I32Const(u32::MAX.into()), 0, 1);
                }
                self.op(operator, 2, 1)
            }
            32 => {
                let operators = [
                    I32Eqz,
                    I32Clz,
                    I32Ctz,
                    I32Popcnt,
                    I32WrapI64,
                    I32Extend8S,
                    I32Extend16S,
                ];
                self.need(1);
                let operator = *operators.choose(self.random).unwrap();
                self.op(operator, 1, 1)
            }
            33 => {
                self.need(2);
                let operator = *[I32Add64, I32Mul64, I32Sub64].choose(self.random).unwrap();
                self.op(operator, 2, 2)
            }
            34 => {
                self.need(4);
                let operator = *[I32And64, I32Or64, I32Xor64].choose(self.random).unwrap();
                self.op(operator, 4, 2)
            }
            35..39 => {
                self.need(4);
                let snippet = Snippet::ALL[self.below(22) as usize];
                let helper = HELPERS.1[snippet as usize];
                let leaves = match snippet.orig_results() {
                    [wasmparser::ValType::I32] => 1,
                    _ => 2,
                };
                self.op(CallInternal(helper), 4, leaves);
            }
            39 => {
                self.need(3);
                self.op(Select, 3, 1)
            }
            40 | 41 => {
                let global = *GLOBALS.choose(self.random).unwrap();
                match self.often() {
                    true => self.op(GlobalGet(global), 0, 1),
                    false => {
                        self.need(1);
                        self.op(GlobalSet(global), 1, 0)
                    }
                }
            }
            42 | 43 if self.functions > 0 => {
                let function = self.below(self.functions);
                // the program puts the functions behind each other
                self.op(CallInternal(UNPLACED + function), 0, 0)
            }
            44 if self.functions > 0 => {
                let signature = self.function_from_table();
                self.op(CallIndirect(signature), 1, 0);
                self.op(TableGet(0), 0, 0)
            }
            45 if self.functions > 0 => {
                // leaves the function in the middle, where a condition says so
                self.need(1);
                let skip = self.code.len();
                self.skips.push(skip);
                self.op(BrIfEqz(4.into()), 1, 0);
                let height = self.height;
                self.op(BulkDrop(height), height, 0);
                match self.often() {
                    true => {
                        let signature = self.function_from_table();
                        self.op(ReturnCallIndirect(signature), 1, 0);
                        self.op(TableGet(0), 0, 0);
                        self.code[skip] = BrIfEqz(5.into())
                    }
                    false => {
                        let function = self.below(self.functions);
                        self.op(ReturnCallInternal(UNPLACED + function), 0, 0);
                        self.op(Return, 0, 0)
                    }
                }
                self.height = height
            }
            46 => {
                self.need(1);
                self.op(Call(HOST), 1, 1)
            }
            47 => {
                let pages = self.below(2);
                self.op(I32Const(pages.into()), 0, 1);
                self.op(MemoryGrow, 1, 1)
            }
            48 => self.op(MemorySize, 0, 1),
            49 => {
                self.need(3);
                let operation = *[MemoryFill, MemoryCopy].choose(self.random).unwrap();
                self.op(operation, 3, 0)
            }
            50 => {
                self.need(1);
                let (from, len) = (self.below(9), self.below(9));
                self.op(I32Const(from.into()), 0, 1);
                self.op(I32Const(len.into()), 0, 1);
                self.op(MemoryInit(1), 3, 0)
            }
            51 | 52 => {
                self.need(1);
                let offset = self.offset();
                let loads = [I32Load16U(offset), I32Load16S(offset), I32Load8S(offset)];
                let load = *loads.choose(self.random).unwrap();
                self.op(load, 1, 1)
            }
            53 => {
                self.need(1);
                let targets = 1 + self.below(3);
                self.op(BrTable(targets), 1, 0);
                for _ in 0..targets {
                    self.op(Br(0.into()), 0, 0);
                    self.op(Return, 0, 0)
                }
            }
            54 => self.op(RefFunc(1), 0, 1),
            _ => {
                let count = self.below(4);
                self.op(BulkConst(count), 0, count);
                if self.height > self.locals && self.below(3) == 0 {
                    self.op(Drop, 1, 0)
                }
            }
        }
    }

    fn maybe(&mut self, more: impl FnOnce(&mut Self)) {
        if self.often() {
            more(self)
        }
    }

    fn fuel(&mut self) {
        let fuel = self.below(9);
        self.op(ConsumeFuel(fuel), 0, 0)
    }

    /// Pushes the number of a table's entry, and says the signature to call it with: mostly right.
    fn function_from_table(&mut self) -> u32 {
        let function = self.below(self.functions + 1);
        self.op(I32Const(function.into()), 0, 1);
        match self.below(8) {
            0 => 2,
            _ => function % 2,
        }
    }

    /// Gives each branch in `body` a target in it: often ahead, or back to where fuel is paid.
    fn join(&mut self, body: core::ops::Range<usize>, stack: Stack) {
        for at in body.clone() {
            let taken = match self.code[at] {
                Br(_) => self.heights[at],
                BrIfNez(_) | BrIfEqz(_) => self.heights[at] - 1,
                _ => continue,
            };
            if self.skips.contains(&at) {
                continue;
            }
            // no target between the two words of an indirect call, and none at the `Return` behind
            // a branch of a table, where the locals are still there
            let fits = |to: &usize| {
                let is_inside = matches!(self.code[*to], TableGet(_))
                    || matches!((self.code[*to - 1], self.code[*to]), (Br(_), Return));
                !is_inside && (stack == Stack::Arbitrary || self.heights[*to] == taken)
            };
            let ahead: Vec<_> = (at + 1..=body.end).filter(fits).collect();
            let back = (body.start..at).filter(fits);
            let back: Vec<_> = back
                .filter(|to| matches!(self.code[*to], ConsumeFuel(1..)))
                .collect();
            let to = match back.choose(self.random) {
                Some(to) if self.random.random_range(0..4) == 0 => *to,
                _ => *ahead.choose(self.random).unwrap_or(&body.end),
            };
            self.code[at].update_branch_offset(to as i32 - at as i32);
        }
    }

    /// Makes some operations others than the compiler would have put there.
    fn spoil(&mut self) {
        for at in 0..self.code.len() {
            if self.random.random_range(0..40) != 0 {
                continue;
            }
            let depths = [2, 3, 40, 9000, 1 << 29, 1 << 31, u32::MAX];
            let depth = *depths.choose(self.random).unwrap();
            match &mut self.code[at] {
                LocalGet(it) | LocalSet(it) | LocalTee(it) => *it = depth,
                StackCheck(it) => *it = depth % 9,
                BulkDrop(it) | BulkConst(it) => *it = it.wrapping_add(depth),
                operation @ (I32Add | Drop | I32Const(_) | GlobalGet(_)) => {
                    let others = [
                        Drop,
                        I32Const(5u32.into()),
                        I32Add,
                        Select,
                        I32Ne,
                        BulkConst(20),
                        I64Const32S(3u32.into()),
                    ];
                    *operation = *others.choose(self.random).unwrap();
                }
                _ => {}
            }
        }
    }
}

/// Gives some jumps, calls and entries of the table another place in the whole code: any one further on,
/// or behind it one that takes fuel, so that a program ends.
fn stray(code: &mut [Opcode], random: &mut StdRng) {
    let paid = |place: &usize| matches!(code[*place], ConsumeFuel(1..));
    let paid: Vec<_> = (0..code.len()).filter(paid).collect();
    for at in HELPERS.0.len()..code.len() {
        if random.random_range(0..6) != 0 {
            continue;
        }
        let to = match random.random_range(at..code.len()) {
            ahead if ahead > at && random.random_bool(0.7) => ahead,
            _ => *paid.choose(random).unwrap_or(&(code.len() - 1)),
        };
        match &mut code[at] {
            operation @ (Br(_) | BrIfEqz(_) | BrIfNez(_)) => {
                operation.update_branch_offset(to as i32 - at as i32)
            }
            CallInternal(function) | ReturnCallInternal(function) => *function = to as u32,
            // whoever calls it may stand anywhere
            RefFunc(function) => *function = *paid.choose(random).unwrap_or(&0) as u32,
            _ => {}
        }
    }
}

/// Added to the number of a function in the operand of a call until its place is known.
const UNPLACED: u32 = 1 << 24;

impl Program {
    pub(super) fn random(random: &mut StdRng, stack: Stack) -> Self {
        let functions = random.random_range(1..4);
        let (mut code, _) = HELPERS.clone();
        let mut starts = vec![];
        let mut heights = vec![None; code.len()];
        for number in 0..=functions {
            let start = code.len();
            starts.push(start as u32);
            let locals = random.random_range(1..6);
            let steps = random.random_range(4..44);
            let mut function = Function {
                random,
                code: vec![],
                heights: vec![],
                height: 0,
                peak: 0,
                locals,
                functions,
                skips: vec![],
            };
            let entry = number == functions;
            if !entry {
                function.op(SignatureCheck(number % 2), 0, 0);
            }
            let stack_check = function.code.len();
            function.op(StackCheck(0), 0, 0);
            if entry {
                let pages = 1 + function.below(2);
                function.op(I32Const(pages.into()), 0, 1);
                function.op(MemoryGrow, 1, 1);
                function.op(Drop, 1, 0);
                for global in &GLOBALS[1..] {
                    function.constant();
                    function.op(GlobalSet(*global), 1, 0);
                }
                function.op(I32Const(0u32.into()), 0, 1);
                function.op(I32Const((functions + 1).into()), 0, 1);
                function.op(TableGrow(0), 2, 1);
                function.op(Drop, 1, 0);
                for (at, start) in starts[..functions as usize].iter().enumerate() {
                    function.op(I32Const((at as u32).into()), 0, 1);
                    function.op(RefFunc(*start), 0, 1);
                    function.op(TableSet(0), 2, 0);
                }
            }
            function.op(ConsumeFuel(1), 0, 0);
            function.op(BulkConst(locals), 0, locals);
            let body = function.code.len();
            for _ in 0..steps {
                function.step();
            }
            while function.height > locals {
                function.op(Drop, 1, 0);
            }
            let end = function.code.len();
            function.op(BulkDrop(locals), locals, 0);
            function.op(Return, 0, 0);
            function.join(body..end, stack);
            function.code[stack_check] = StackCheck(function.peak);
            if stack == Stack::Arbitrary {
                function.spoil();
            }
            code.extend(function.code);
            heights.extend(function.heights.into_iter().map(Some));
        }
        for operation in &mut code {
            if let CallInternal(function @ UNPLACED..) | ReturnCallInternal(function) = operation {
                *function = starts[(*function - UNPLACED) as usize];
            }
        }
        if stack == Stack::Arbitrary {
            stray(&mut code, random);
        }
        let module = RwasmModuleInner {
            code_section: InstructionSet { instr: code },
            data_section: (1..=16).collect(),
            source_pc: starts[functions as usize],
            ..Default::default()
        };
        let stored = RwasmModule::from(module);
        Self {
            ready: made_ready(stored.clone()).unwrap(),
            stored,
            heights,
        }
    }

    /// The program of `number`, and the random numbers that go on from it.
    pub(super) fn numbered(number: u64, stack: Stack) -> (Self, StdRng) {
        let mut random = StdRng::seed_from_u64(number);
        (Self::random(&mut random, stack), random)
    }
}
