//! Random programs of the v2 subset, and the hand corpus, for differential tests of rWasm v2
//! against v1 here and in its consumers.
//!
//! Every generated program is valid Wasm of the subset, exports `main` taking 0 to 3 i32
//! params and returning one i32, and terminates: a loop only jumps back through a counter
//! local the generator owns and no other code writes. Traps (division by zero, overflow,
//! `unreachable`) are part of what is generated.

pub mod corpus;

use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use rand::{rngs::StdRng, Rng, SeedableRng};

/// One generated program with the inputs to run it on.
#[derive(Debug, Clone)]
pub struct Program {
    pub seed: u64,
    pub wat: String,
    pub wasm: Vec<u8>,
    pub params: usize,
    pub inputs: Vec<Vec<i32>>,
}

/// Generates the program for `seed`; the same seed always gives the same program.
pub fn generate(seed: u64) -> Program {
    let mut generator = Generator::new(seed);
    generator.stmts(0, 3);
    generator.value(0);
    let Generator {
        mut rng,
        out,
        params,
        locals,
        counters,
        ..
    } = generator;
    let mut wat = String::from("(module (func (export \"main\")");
    for _ in 0..params {
        wat.push_str(" (param i32)");
    }
    wat.push_str(" (result i32)");
    for _ in params..locals + counters {
        wat.push_str(" (local i32)");
    }
    wat.push_str(&out);
    wat.push_str("))");
    let wasm = wat::parse_str(&wat).expect("the generator writes valid WAT");
    let inputs = (0..4)
        .map(|_| (0..params).map(|_| interesting(&mut rng)).collect())
        .collect();
    Program {
        seed,
        wat,
        wasm,
        params: params as usize,
        inputs,
    }
}

const MAX_DEPTH: u32 = 5;
const MAX_LOOP_DEPTH: u32 = 2;

/// A label code inside a frame can branch to.
#[derive(Clone, Copy)]
struct Label {
    /// Values a branch to it carries.
    arity: usize,
    /// Loops are left out of random branches: only their counter jumps back.
    is_loop: bool,
}

struct Generator {
    rng: StdRng,
    out: String,
    params: u32,
    /// Params plus the locals any code may write.
    locals: u32,
    /// Counter locals, declared after `locals`.
    counters: u32,
    labels: Vec<Label>,
    loop_depth: u32,
    budget: i32,
}

impl Generator {
    fn new(seed: u64) -> Self {
        let mut rng = StdRng::seed_from_u64(seed);
        let params = rng.random_range(0..=3);
        let locals = params + rng.random_range(1..=4);
        let budget = rng.random_range(10..=120);
        Self {
            rng,
            out: String::new(),
            params,
            locals,
            counters: 0,
            labels: alloc::vec![Label {
                arity: 1,
                is_loop: false
            }],
            loop_depth: 0,
            budget,
        }
    }

    fn emit(&mut self, text: &str) {
        self.out.push(' ');
        self.out.push_str(text);
        self.budget -= 1;
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.rng.random_range(0..100) < percent
    }

    fn exhausted(&self, depth: u32) -> bool {
        self.budget <= 0 || depth >= MAX_DEPTH
    }

    fn local(&mut self) -> u32 {
        self.rng.random_range(0..self.locals)
    }

    /// The relative depth of a random label with `arity` that is not a loop, if any.
    fn branch_target(&mut self, arity: usize) -> Option<usize> {
        let candidates: Vec<usize> = (0..self.labels.len())
            .filter(|&i| self.labels[i].arity == arity && !self.labels[i].is_loop)
            .map(|i| self.labels.len() - 1 - i)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        Some(candidates[self.rng.random_range(0..candidates.len())])
    }

    fn open(&mut self, header: &str, arity: usize, is_loop: bool) {
        self.emit(header);
        self.labels.push(Label { arity, is_loop });
    }

    fn close(&mut self) {
        self.emit("end");
        self.labels.pop();
    }

    fn leaf(&mut self) {
        if self.chance(50) {
            let value = interesting(&mut self.rng);
            self.emit(&format!("i32.const {value}"));
        } else {
            let local = self.rng.random_range(0..self.locals + self.counters);
            self.emit(&format!("local.get {local}"));
        }
    }

    /// Pushes one value.
    fn value(&mut self, depth: u32) {
        if self.exhausted(depth) || self.chance(30) {
            return self.leaf();
        }
        let depth = depth + 1;
        match self.rng.random_range(0..12) {
            0 | 1 => {
                self.value(depth);
                self.transform(depth);
            }
            2 | 3 => {
                self.value(depth);
                self.value(depth);
                {
                    let op = binary(&mut self.rng);
                    self.emit(op)
                };
            }
            4 => {
                self.value(depth);
                self.value(depth);
                self.value(depth);
                let select = if self.chance(50) {
                    "select"
                } else {
                    "select (result i32)"
                };
                self.emit(select);
            }
            5 => {
                self.open("block (result i32)", 1, false);
                self.stmts(depth, 2);
                self.value(depth);
                self.close();
            }
            6 => {
                self.open("block (result i32 i32)", 2, false);
                self.stmts(depth, 1);
                self.value(depth);
                self.value(depth);
                self.close();
                {
                    let op = binary(&mut self.rng);
                    self.emit(op)
                };
            }
            7 => {
                self.value(depth);
                self.open("block (param i32) (result i32)", 1, false);
                self.transform(depth);
                self.close();
            }
            8 => {
                self.value(depth);
                self.open("if (result i32)", 1, false);
                self.stmts(depth, 1);
                self.value(depth);
                self.emit("else");
                self.stmts(depth, 1);
                self.value(depth);
                self.close();
            }
            9 if self.loop_depth < MAX_LOOP_DEPTH => {
                let counter = self.counter_init();
                self.loop_depth += 1;
                if self.chance(50) {
                    self.open("loop (result i32)", 0, true);
                    self.stmts(depth, 2);
                    self.back_edge(counter);
                    self.value(depth);
                } else {
                    self.value(depth);
                    self.open("loop (param i32) (result i32)", 1, true);
                    self.transform(depth);
                    self.back_edge(counter);
                }
                self.close();
                self.loop_depth -= 1;
            }
            10 => self.br_table_value(depth),
            _ => {
                self.value(depth);
                self.value(depth);
                self.open("if (param i32) (result i32)", 1, false);
                self.transform(depth);
                if self.chance(50) {
                    self.emit("else");
                    self.transform(depth);
                }
                self.close();
            }
        }
    }

    /// Consumes the value on top of the stack and pushes one.
    fn transform(&mut self, depth: u32) {
        if self.exhausted(depth) {
            return {
                let op = unary(&mut self.rng);
                self.emit(op)
            };
        }
        let depth = depth + 1;
        match self.rng.random_range(0..8) {
            0 => {
                let op = unary(&mut self.rng);
                self.emit(op)
            }
            1 | 2 => {
                self.value(depth);
                {
                    let op = binary(&mut self.rng);
                    self.emit(op)
                };
            }
            3 => {
                let local = self.local();
                self.emit(&format!("local.tee {local}"));
            }
            4 => {
                let target = self.branch_target(1);
                self.value(depth);
                match target {
                    Some(target) => self.emit(&format!("br_if {target}")),
                    None => self.emit("drop"),
                }
            }
            5 => {
                self.value(depth);
                self.value(depth);
                self.emit("select");
            }
            6 => self.stmt(depth),
            _ => {
                self.value(depth);
                self.open("if (param i32) (result i32)", 1, false);
                self.transform(depth);
                self.emit("else");
                self.transform(depth);
                self.close();
            }
        }
    }

    fn stmts(&mut self, depth: u32, max: u32) {
        let count = self.rng.random_range(0..=max);
        for _ in 0..count {
            self.stmt(depth);
        }
    }

    /// Leaves the stack as it found it.
    fn stmt(&mut self, depth: u32) {
        if self.exhausted(depth) {
            let local = self.local();
            self.leaf();
            return self.emit(&format!("local.set {local}"));
        }
        let depth = depth + 1;
        match self.rng.random_range(0..11) {
            0 | 1 => {
                self.value(depth);
                let local = self.local();
                self.emit(&format!("local.set {local}"));
            }
            2 => {
                self.value(depth);
                self.emit("drop");
            }
            3 => {
                self.open("block", 0, false);
                self.stmts(depth, 2);
                self.value(depth);
                self.emit("br_if 0");
                self.stmts(depth, 2);
                self.close();
            }
            4 => {
                self.value(depth);
                self.open("if", 0, false);
                self.stmts(depth, 2);
                if self.chance(50) {
                    self.emit("else");
                    self.stmts(depth, 2);
                }
                self.close();
            }
            5 if self.loop_depth < MAX_LOOP_DEPTH => {
                let counter = self.counter_init();
                self.loop_depth += 1;
                self.open("loop", 0, true);
                self.stmts(depth, 3);
                self.back_edge(counter);
                self.close();
                self.loop_depth -= 1;
            }
            6 => {
                // a conditional branch out, carrying what the target takes
                let arity = self.rng.random_range(0..=1);
                if let Some(target) = self.branch_target(arity) {
                    for _ in 0..arity {
                        self.value(depth);
                    }
                    self.value(depth);
                    self.emit(&format!("br_if {target}"));
                    for _ in 0..arity {
                        self.emit("drop");
                    }
                }
            }
            7 => {
                // an unconditional branch out of an `if`, with dead code after it
                let arity = self.rng.random_range(0..=1);
                if let Some(target) = self.branch_target(arity) {
                    self.value(depth);
                    self.open("if", 0, false);
                    for _ in 0..arity {
                        self.value(depth);
                    }
                    self.emit(&format!("br {}", target + 1));
                    if self.chance(30) {
                        self.stmts(depth, 1);
                    }
                    self.close();
                }
            }
            8 => {
                self.value(depth);
                self.open("if", 0, false);
                if self.chance(20) {
                    self.emit("unreachable");
                } else {
                    self.value(depth);
                    self.emit("return");
                }
                self.close();
            }
            9 => {
                self.open("block", 0, false);
                self.open("block", 0, false);
                self.value(depth);
                let mut targets = String::new();
                for _ in 0..self.rng.random_range(1..=4) {
                    let target = self.branch_target(0).unwrap_or(0);
                    let _ = write!(targets, " {target}");
                }
                self.emit(&format!("br_table{targets}"));
                self.close();
                self.stmts(depth, 1);
                self.close();
            }
            _ => {
                self.open("block", 0, false);
                self.stmts(depth, 2);
                self.close();
            }
        }
    }

    /// A value through a `br_table` out of nested blocks, each block's result transformed.
    fn br_table_value(&mut self, depth: u32) {
        let blocks = self.rng.random_range(1..=3);
        for _ in 0..blocks {
            self.open("block (result i32)", 1, false);
        }
        self.value(depth);
        self.value(depth);
        let mut targets = String::new();
        for _ in 0..self.rng.random_range(1..=4) {
            let target = self.branch_target(1).unwrap_or(0);
            let _ = write!(targets, " {target}");
        }
        self.emit(&format!("br_table{targets}"));
        for _ in 0..blocks {
            self.close();
            self.transform(depth);
        }
    }

    /// Allocates a fresh counter local and sets it to the loop's iteration count.
    fn counter_init(&mut self) -> u32 {
        let counter = self.locals + self.counters;
        self.counters += 1;
        let iterations = self.rng.random_range(1..=3);
        self.emit(&format!("i32.const {iterations} local.set {counter}"));
        counter
    }

    fn back_edge(&mut self, counter: u32) {
        self.emit(&format!(
            "local.get {counter} i32.const 1 i32.sub local.tee {counter} br_if 0"
        ));
    }
}

fn unary(rng: &mut StdRng) -> &'static str {
    const UNARY: [&str; 6] = [
        "i32.eqz",
        "i32.clz",
        "i32.ctz",
        "i32.popcnt",
        "i32.extend8_s",
        "i32.extend16_s",
    ];
    UNARY[rng.random_range(0..UNARY.len())]
}

fn binary(rng: &mut StdRng) -> &'static str {
    const BINARY: [&str; 25] = [
        "i32.add",
        "i32.sub",
        "i32.mul",
        "i32.div_s",
        "i32.div_u",
        "i32.rem_s",
        "i32.rem_u",
        "i32.and",
        "i32.or",
        "i32.xor",
        "i32.shl",
        "i32.shr_s",
        "i32.shr_u",
        "i32.rotl",
        "i32.rotr",
        "i32.eq",
        "i32.ne",
        "i32.lt_s",
        "i32.lt_u",
        "i32.gt_s",
        "i32.gt_u",
        "i32.le_s",
        "i32.le_u",
        "i32.ge_s",
        "i32.ge_u",
    ];
    BINARY[rng.random_range(0..BINARY.len())]
}

/// A value from the edges of the i32 operators, or a random one.
fn interesting(rng: &mut StdRng) -> i32 {
    const EDGES: [i32; 16] = [
        0,
        1,
        -1,
        2,
        3,
        5,
        31,
        32,
        33,
        0x7fff,
        -0x8000,
        0x8000,
        -0x8001,
        i32::MIN,
        i32::MAX,
        0x1234_5678,
    ];
    match rng.random_range(0..4) {
        0 => rng.random(),
        1 => rng.random_range(-100..100),
        _ => EDGES[rng.random_range(0..EDGES.len())],
    }
}
