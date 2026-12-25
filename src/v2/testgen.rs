//! Random programs of the v2 subset, and the hand corpus, for differential tests of rWasm v2
//! against v1 here and in its consumers.
//!
//! Every generated program is valid Wasm of the subset, exports `main` taking 0 to 3 i32
//! params and returning one i32, and terminates: a loop only jumps back through a counter
//! local the generator owns and no other code writes, and a function only calls functions
//! generated before it. Traps (division by zero, overflow, `unreachable`, accesses out of
//! bounds, bad indirect calls, errors of the host) are part of what is generated.

mod assembly;
pub mod corpus;
pub mod host;

pub use assembly::{assemble, Assembly};

use crate::{
    v2::{
        compiler::{compile, HelperCalls},
        Entry, Error, FuelConfig,
        ValueType::{self, I32, I64},
    },
    ImportLinker, ValType,
};
use alloc::{format, string::String, vec, vec::Vec};
use core::fmt::Write;
use rand::{rngs::StdRng, Rng, SeedableRng};

/// As [`Module::compile`](crate::v2::Module::compile), for the comparison with v1 under its
/// `code_snippets` setting off: no i64 operator then needs more of v1's stacks than its function.
pub fn compile_inlined<'a>(
    wasm: &[u8],
    entry: impl Into<Entry<'a>>,
    page_limit: u32,
    code_limit: u32,
    import_linker: &ImportLinker,
    fuel: Option<FuelConfig>,
) -> Result<crate::v2::Module, Error> {
    compile(
        wasm,
        entry.into(),
        page_limit,
        code_limit,
        import_linker,
        fuel,
        HelperCalls::Inlined,
    )
}

/// One generated program with the inputs to run it on.
#[derive(Debug, Clone)]
pub struct Program {
    pub seed: u64,
    pub wat: String,
    pub wasm: Vec<u8>,
    pub params: usize,
    pub inputs: Vec<Vec<i32>>,
}

/// The unary operators both widths have, without their type prefix; `eqz` gives an i32.
const UNARY: [&str; 6] = ["eqz", "clz", "ctz", "popcnt", "extend8_s", "extend16_s"];

/// The binary operators without their type prefix; the last ten are the comparisons, which give
/// an i32.
const BINARY: [&str; 25] = [
    "add", "sub", "mul", "div_s", "div_u", "rem_s", "rem_u", "and", "or", "xor", "shl", "shr_s",
    "shr_u", "rotl", "rotr", "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s",
    "ge_u",
];

/// How many of [`BINARY`] have a result of their operands' type.
const ARITHMETIC: usize = 15;

/// The loads with the bytes each reads.
const LOADS: [(&str, i32); 12] = [
    ("i32.load", 4),
    ("i32.load8_s", 1),
    ("i32.load8_u", 1),
    ("i32.load16_s", 2),
    ("i32.load16_u", 2),
    ("i64.load", 8),
    ("i64.load8_s", 1),
    ("i64.load8_u", 1),
    ("i64.load16_s", 2),
    ("i64.load16_u", 2),
    ("i64.load32_s", 4),
    ("i64.load32_u", 4),
];

/// The stores with the bytes each writes.
const STORES: [(&str, i32); 7] = [
    ("i32.store", 4),
    ("i32.store8", 1),
    ("i32.store16", 2),
    ("i64.store", 8),
    ("i64.store8", 1),
    ("i64.store16", 2),
    ("i64.store32", 4),
];

const MAX_DEPTH: u32 = 5;
const MAX_LOOP_DEPTH: u32 = 2;
/// Calls multiply along the call graph, so each function has few.
const MAX_CALLS: u32 = 3;
const TABLE_SIZE: usize = 6;

/// Generates the program for `seed`, which imports nothing; the same seed always gives the same
/// program.
pub fn generate(seed: u64) -> Program {
    program(seed, false)
}

/// Generates a program for `seed` that imports and calls the functions of [`host`].
pub fn generate_with_host(seed: u64) -> Program {
    program(seed, true)
}

fn program(seed: u64, hosted: bool) -> Program {
    let mut rng = StdRng::seed_from_u64(seed);
    let globals = (0..rng.random_range(2..=4))
        .map(|_| (random_type(&mut rng), rng.random_range(0..4) > 0))
        .collect();
    let helpers = rng.random_range(0..=3);
    let mut module = Module {
        globals,
        functions: Vec::new(),
        table: vec![None; TABLE_SIZE],
        in_table: rng.random_range(0..=helpers),
        hosted,
    };
    for slot in &mut module.table {
        if module.in_table > 0 && rng.random_range(0..5) > 0 {
            *slot = Some(rng.random_range(0..module.in_table));
        }
    }
    let mut wat = String::from("(module");
    if hosted {
        wat.push_str(&host::imports());
    }
    for (index, &(ty, mutable)) in module.globals.iter().enumerate() {
        let (name, value) = (ty.name(), interesting(&mut rng, ty));
        let ty = if mutable {
            format!("(mut {name})")
        } else {
            name.into()
        };
        let _ = write!(wat, " (global $g{index} {ty} ({name}.const {value}))");
    }
    let maximum = ["", " 2", " 3"][rng.random_range(0..3)];
    let _ = write!(
        wat,
        r#" (memory 1{maximum}) (data (i32.const {}) "\01\82\03\84\f5\06\87\78\ff\7f\80")"#,
        rng.random_range(0..64)
    );
    let _ = write!(wat, " (table {TABLE_SIZE} funcref)");
    for index in 0..helpers {
        let mut types = |max| {
            (0..rng.random_range(0..=max))
                .map(|_| random_type(&mut rng))
                .collect()
        };
        let signature = Signature {
            params: types(3),
            results: types(2),
        };
        let function = Generator::new(&mut rng, &module, signature.clone()).function();
        let _ = write!(wat, " (func $f{index}{function})");
        module.functions.push(signature);
    }
    for (index, entry) in module.table.iter().enumerate() {
        if let Some(function) = entry {
            let _ = write!(wat, " (elem (i32.const {index}) $f{function})");
        }
    }
    let params = rng.random_range(0..=3);
    let main = Signature {
        params: vec![I32; params],
        results: vec![I32],
    };
    let function = Generator::new(&mut rng, &module, main).function();
    let _ = write!(wat, " (func (export \"main\"){function}))");
    let wasm = wat::parse_str(&wat).expect("the generator writes valid WAT");
    let inputs = (0..4)
        .map(|_| {
            (0..params)
                .map(|_| interesting(&mut rng, I32) as i32)
                .collect()
        })
        .collect();
    Program {
        seed,
        wat,
        wasm,
        params,
        inputs,
    }
}

impl ValueType {
    fn name(self) -> &'static str {
        match self {
            I32 => "i32",
            I64 => "i64",
        }
    }

    fn other(self) -> Self {
        match self {
            I32 => I64,
            I64 => I32,
        }
    }
}

/// ` (keyword type type …)`, or nothing for no types.
fn list(keyword: &str, types: &[ValueType]) -> String {
    if types.is_empty() {
        return String::new();
    }
    let names: Vec<_> = types.iter().map(|ty| ty.name()).collect();
    format!(" ({keyword} {})", names.join(" "))
}

#[derive(Clone)]
struct Signature {
    params: Vec<ValueType>,
    results: Vec<ValueType>,
}

/// What the function being generated can name.
struct Module {
    /// The type of each global and whether it is mutable.
    globals: Vec<(ValueType, bool)>,
    /// The functions generated so far, the ones a new function may call.
    functions: Vec<Signature>,
    table: Vec<Option<usize>>,
    /// The table holds only functions below this index, and only functions from it on call
    /// through the table, so an indirect call cannot recurse either.
    in_table: usize,
    /// Whether the module imports the functions of [`host`].
    hosted: bool,
}

/// A label code inside a frame can branch to.
#[derive(Clone)]
struct Label {
    /// The types of the values a branch to it carries.
    types: Vec<ValueType>,
    /// Loops are left out of random branches: only their counter jumps back.
    is_loop: bool,
}

struct Generator<'a> {
    rng: &'a mut StdRng,
    module: &'a Module,
    signature: Signature,
    out: String,
    /// The params, the locals any code may write and the loop counters.
    locals: Vec<ValueType>,
    /// The locals that are loop counters, which only their loop writes.
    counters: Vec<usize>,
    labels: Vec<Label>,
    loop_depth: u32,
    calls: u32,
    budget: i32,
}

impl<'a> Generator<'a> {
    fn new(rng: &'a mut StdRng, module: &'a Module, signature: Signature) -> Self {
        let mut locals = signature.params.clone();
        for _ in 0..rng.random_range(1..=4) {
            locals.push(random_type(rng));
        }
        let budget = rng.random_range(10..=120);
        Self {
            rng,
            module,
            out: String::new(),
            locals,
            counters: Vec::new(),
            labels: vec![Label {
                types: signature.results.clone(),
                is_loop: false,
            }],
            signature,
            loop_depth: 0,
            calls: 0,
            budget,
        }
    }

    /// The signature, locals and body of the function.
    fn function(mut self) -> String {
        self.stmts(0, 3);
        for ty in self.signature.results.clone() {
            self.value(ty, 0);
        }
        let Signature { params, results } = &self.signature;
        format!(
            "{}{}{}{}",
            list("param", params),
            list("result", results),
            list("local", &self.locals[params.len()..]),
            self.out
        )
    }

    fn emit(&mut self, text: &str) {
        self.out.push(' ');
        self.out.push_str(text);
        self.budget -= 1;
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.rng.random_range(0..100) < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> Option<T> {
        if items.is_empty() {
            return None;
        }
        Some(items[self.rng.random_range(0..items.len())])
    }

    fn exhausted(&self, depth: u32) -> bool {
        self.budget <= 0 || depth >= MAX_DEPTH
    }

    fn some_type(&mut self) -> ValueType {
        random_type(self.rng)
    }

    /// Up to `max` random types.
    fn types(&mut self, max: usize) -> Vec<ValueType> {
        (0..self.rng.random_range(0..=max))
            .map(|_| self.some_type())
            .collect()
    }

    /// Consumes a value of type `ty` into a random local that is no counter.
    fn set_local(&mut self, ty: ValueType) {
        let locals: Vec<usize> = (0..self.locals.len())
            .filter(|i| self.locals[*i] == ty && !self.counters.contains(i))
            .collect();
        match self.pick(&locals) {
            Some(local) => self.emit(&format!("local.set {local}")),
            None => self.emit("drop"),
        }
    }

    /// A random global of type `ty`, mutable if it is to be written.
    fn global(&mut self, ty: ValueType, write: bool) -> Option<usize> {
        let globals = &self.module.globals;
        let globals: Vec<usize> = (0..globals.len())
            .filter(|&i| globals[i].0 == ty && (globals[i].1 || !write))
            .collect();
        self.pick(&globals)
    }

    /// The relative depth of a random label that takes `types` and is not a loop, if any.
    fn branch_target(&mut self, types: &[ValueType]) -> Option<usize> {
        let candidates: Vec<usize> = (0..self.labels.len())
            .filter(|&i| self.labels[i].types == types && !self.labels[i].is_loop)
            .map(|i| self.labels.len() - 1 - i)
            .collect();
        self.pick(&candidates)
    }

    fn open(&mut self, keyword: &str, params: &[ValueType], results: &[ValueType]) {
        self.emit(&format!(
            "{keyword}{}{}",
            list("param", params),
            list("result", results)
        ));
        let is_loop = keyword == "loop";
        let types = if is_loop { params } else { results };
        self.labels.push(Label {
            types: types.to_vec(),
            is_loop,
        });
    }

    fn close(&mut self) {
        self.emit("end");
        self.labels.pop();
    }

    fn constant(&mut self, ty: ValueType) {
        let value = interesting(self.rng, ty);
        self.emit(&format!("{}.const {value}", ty.name()));
    }

    fn leaf(&mut self, ty: ValueType) {
        let locals: Vec<usize> = (0..self.locals.len())
            .filter(|&i| self.locals[i] == ty)
            .collect();
        let global = self.global(ty, false).filter(|_| self.chance(15));
        let local = self.pick(&locals).filter(|_| self.chance(60));
        match (global, local) {
            (Some(global), _) => self.emit(&format!("global.get $g{global}")),
            (None, Some(local)) => self.emit(&format!("local.get {local}")),
            (None, None) => self.constant(ty),
        }
    }

    /// A unary operator from `ty` to `ty`.
    fn unary(&mut self, ty: ValueType) {
        let op = match ty {
            I32 => self.rng.random_range(0..UNARY.len()),
            // past the last one is `extend32_s`; `eqz` is in `convert`
            I64 => self.rng.random_range(1..=UNARY.len()),
        };
        let op = UNARY.get(op).unwrap_or(&"extend32_s");
        self.emit(&format!("{}.{op}", ty.name()));
    }

    /// A binary operator that takes two `ty` and gives one.
    fn binary(&mut self, ty: ValueType) {
        let count = match ty {
            I32 => BINARY.len(),
            I64 => ARITHMETIC,
        };
        let op = BINARY[self.rng.random_range(0..count)];
        self.emit(&format!("{}.{op}", ty.name()));
    }

    /// Turns the value on top of the stack from type `from` into type `to`.
    fn convert(&mut self, from: ValueType, to: ValueType) {
        let ops: &[&str] = match (from, to) {
            (I32, I32) | (I64, I64) => return,
            (I32, I64) => &["i64.extend_i32_s", "i64.extend_i32_u"],
            (I64, I32) => &["i32.wrap_i64", "i32.wrap_i64", "i64.eqz"],
        };
        let op = ops[self.rng.random_range(0..ops.len())];
        self.emit(op);
    }

    /// Pushes an address, inside the memory more often than not.
    fn address(&mut self, depth: u32) {
        self.value(I32, depth);
        if self.chance(85) {
            self.emit("i32.const 0x7ff8 i32.and");
        }
    }

    /// The static offset of an access, in the short or the long form.
    fn offset(&mut self) -> String {
        match self.rng.random_range(0..10) {
            0..4 => String::new(),
            4..8 => format!(" offset={}", self.rng.random_range(1..32)),
            8 => format!(" offset={}", self.rng.random_range(65530..65540)),
            _ => format!(" offset={}", self.rng.random::<u32>()),
        }
    }

    fn load(&mut self, ty: ValueType, depth: u32) {
        self.address(depth);
        let loads: Vec<&str> = LOADS
            .iter()
            .map(|(op, _)| *op)
            .filter(|op| op.starts_with(ty.name()))
            .collect();
        let op = loads[self.rng.random_range(0..loads.len())];
        let offset = self.offset();
        self.emit(&format!("{op}{offset}"));
    }

    fn store(&mut self, depth: u32) {
        let (op, _) = STORES[self.rng.random_range(0..STORES.len())];
        self.address(depth);
        self.value(if op.starts_with("i64") { I64 } else { I32 }, depth);
        let offset = self.offset();
        self.emit(&format!("{op}{offset}"));
    }

    /// Calls a random function, the host's, directly or through the table, and returns the
    /// results it left on the stack; `None` if there is nothing to call.
    fn call(&mut self, depth: u32) -> Option<Vec<ValueType>> {
        if self.module.hosted && self.chance(50) {
            return Some(self.call_host(depth));
        }
        let function = self.module.functions.len();
        if self.calls >= MAX_CALLS || function == 0 {
            return None;
        }
        self.calls += 1;
        let callee = self.rng.random_range(0..function);
        let Signature { params, results } = self.module.functions[callee].clone();
        for &ty in &params {
            self.value(ty, depth);
        }
        if function < self.module.in_table || self.chance(50) {
            self.emit(&format!("call $f{callee}"));
            return Some(results);
        }
        let slot = self
            .module
            .table
            .iter()
            .position(|entry| *entry == Some(callee));
        match slot.filter(|_| self.chance(80)) {
            Some(slot) => self.emit(&format!("i32.const {slot}")),
            None => {
                self.value(I32, depth);
                self.emit("i32.const 7 i32.and");
            }
        }
        self.emit(&format!(
            "call_indirect{}{}",
            list("param", &params),
            list("result", &results)
        ));
        Some(results)
    }

    /// Calls a random function of the host with params that let most calls succeed.
    fn call_host(&mut self, depth: u32) -> Vec<ValueType> {
        let function = &host::FUNCTIONS[self.rng.random_range(0..host::FUNCTIONS.len())];
        let last = function.params.len().saturating_sub(1);
        for (i, &ty) in function.params.iter().enumerate() {
            match function.name {
                "hash" | "write" if i == 0 => self.address(depth),
                "hash" | "write" if i == last => {
                    self.value(I32, depth);
                    self.emit("i32.const 0xff i32.and");
                }
                "fail" if self.chance(15) => {
                    // out of fuel, an illegal opcode or a halt, which no instruction ends with
                    let code = [0x09, 0x0b, 0xff][self.rng.random_range(0..3)];
                    self.emit(&format!("i32.const {code}"));
                }
                "burn" | "refuel" => {
                    let amount = self.rng.random_range(0..500);
                    self.emit(&format!("i64.const {amount}"));
                }
                "fail" => {
                    self.value(I32, depth);
                    self.emit("i32.const 0x100 i32.or");
                }
                _ => {
                    self.value(of_wasm(ty), depth);
                    match ty {
                        ValType::F32 => self.emit("f32.reinterpret_i32"),
                        ValType::F64 => self.emit("f64.reinterpret_i64"),
                        _ => {}
                    }
                }
            }
        }
        self.emit(&format!("call $host_{}", function.name));
        if let [ValType::F64] = function.results {
            self.emit("i64.reinterpret_f64");
        }
        function.results.iter().map(|&ty| of_wasm(ty)).collect()
    }

    /// Pushes one value of type `ty`.
    fn value(&mut self, ty: ValueType, depth: u32) {
        if self.exhausted(depth) || self.chance(25) {
            return self.leaf(ty);
        }
        let depth = depth + 1;
        match self.rng.random_range(0..18) {
            0 | 1 => {
                self.value(ty, depth);
                self.transform(ty, depth);
            }
            2 | 3 => {
                self.value(ty, depth);
                self.value(ty, depth);
                self.binary(ty);
            }
            4 => {
                self.value(ty, depth);
                self.value(ty, depth);
                self.value(I32, depth);
                if self.chance(50) {
                    self.emit("select");
                } else {
                    self.emit(&format!("select (result {})", ty.name()));
                }
            }
            5 => {
                self.open("block", &[], &[ty]);
                self.stmts(depth, 2);
                self.value(ty, depth);
                self.close();
            }
            6 => {
                let second = self.some_type();
                self.open("block", &[], &[ty, second]);
                self.stmts(depth, 1);
                self.value(ty, depth);
                self.value(second, depth);
                self.close();
                self.convert(second, ty);
                self.binary(ty);
            }
            7 => {
                let param = self.some_type();
                self.value(param, depth);
                self.open("block", &[param], &[ty]);
                self.convert(param, ty);
                self.transform(ty, depth);
                self.close();
            }
            8 => {
                self.value(I32, depth);
                self.open("if", &[], &[ty]);
                self.stmts(depth, 1);
                self.value(ty, depth);
                self.emit("else");
                self.stmts(depth, 1);
                self.value(ty, depth);
                self.close();
            }
            9 if self.loop_depth < MAX_LOOP_DEPTH => {
                let counter = self.counter_init();
                self.loop_depth += 1;
                if self.chance(50) {
                    self.open("loop", &[], &[ty]);
                    self.stmts(depth, 2);
                    self.back_edge(counter);
                    self.value(ty, depth);
                } else {
                    self.value(ty, depth);
                    self.open("loop", &[ty], &[ty]);
                    self.transform(ty, depth);
                    self.back_edge(counter);
                }
                self.close();
                self.loop_depth -= 1;
            }
            10 => self.br_table_value(ty, depth),
            11 | 12 => {
                self.value(ty.other(), depth);
                self.convert(ty.other(), ty);
            }
            13 => {
                let operand = self.some_type();
                self.value(operand, depth);
                self.value(operand, depth);
                let op = BINARY[self.rng.random_range(ARITHMETIC..BINARY.len())];
                self.emit(&format!("{}.{op}", operand.name()));
                self.convert(I32, ty);
            }
            14 => self.load(ty, depth),
            15 => match self.call(depth) {
                None => self.leaf(ty),
                Some(results) => {
                    // the first result becomes the value, the others go into locals
                    for &result in results.iter().skip(1).rev() {
                        self.set_local(result);
                    }
                    match results.first() {
                        Some(&result) => self.convert(result, ty),
                        None => self.leaf(ty),
                    }
                }
            },
            16 => {
                if self.chance(50) {
                    self.emit("memory.size");
                } else {
                    let delta = self.rng.random_range(-1..=2);
                    self.emit(&format!("i32.const {delta} memory.grow"));
                }
                self.convert(I32, ty);
            }
            _ => {
                self.value(ty, depth);
                self.value(I32, depth);
                self.open("if", &[ty], &[ty]);
                self.transform(ty, depth);
                if self.chance(50) {
                    self.emit("else");
                    self.transform(ty, depth);
                }
                self.close();
            }
        }
    }

    /// Consumes the value of type `ty` on top of the stack and pushes one.
    fn transform(&mut self, ty: ValueType, depth: u32) {
        if self.exhausted(depth) {
            return self.unary(ty);
        }
        let depth = depth + 1;
        match self.rng.random_range(0..9) {
            0 => self.unary(ty),
            1 | 2 => {
                self.value(ty, depth);
                self.binary(ty);
            }
            3 => {
                self.set_local(ty);
                self.leaf(ty);
            }
            4 => {
                let target = self.branch_target(&[ty]);
                self.value(I32, depth);
                match target {
                    Some(target) => self.emit(&format!("br_if {target}")),
                    None => self.emit("drop"),
                }
            }
            5 => {
                self.value(ty, depth);
                self.value(I32, depth);
                self.emit("select");
            }
            6 => self.stmt(depth),
            7 => {
                self.convert(ty, ty.other());
                self.convert(ty.other(), ty);
            }
            _ => {
                self.value(I32, depth);
                self.open("if", &[ty], &[ty]);
                self.transform(ty, depth);
                self.emit("else");
                self.transform(ty, depth);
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
            let ty = self.some_type();
            self.leaf(ty);
            return self.set_local(ty);
        }
        let depth = depth + 1;
        if self.module.hosted && self.chance(20) {
            for ty in self.call_host(depth).into_iter().rev() {
                self.set_local(ty);
            }
            return;
        }
        match self.rng.random_range(0..16) {
            0 | 1 => {
                let ty = self.some_type();
                self.value(ty, depth);
                self.set_local(ty);
            }
            2 => {
                let ty = self.some_type();
                self.value(ty, depth);
                self.emit("drop");
            }
            3 => {
                self.open("block", &[], &[]);
                self.stmts(depth, 2);
                self.value(I32, depth);
                self.emit("br_if 0");
                self.stmts(depth, 2);
                self.close();
            }
            4 => {
                self.value(I32, depth);
                self.open("if", &[], &[]);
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
                self.open("loop", &[], &[]);
                self.stmts(depth, 3);
                self.back_edge(counter);
                self.close();
                self.loop_depth -= 1;
            }
            6 => {
                // a conditional branch out, carrying what the target takes
                let types = self.types(2);
                if let Some(target) = self.branch_target(&types) {
                    for &ty in &types {
                        self.value(ty, depth);
                    }
                    self.value(I32, depth);
                    self.emit(&format!("br_if {target}"));
                    for _ in types {
                        self.emit("drop");
                    }
                }
            }
            7 => {
                // an unconditional branch out of an `if`, with dead code after it
                let types = self.types(2);
                if let Some(target) = self.branch_target(&types) {
                    self.value(I32, depth);
                    self.open("if", &[], &[]);
                    for &ty in &types {
                        self.value(ty, depth);
                    }
                    self.emit(&format!("br {}", target + 1));
                    if self.chance(30) {
                        self.stmts(depth, 1);
                    }
                    self.close();
                }
            }
            8 => {
                self.value(I32, depth);
                self.open("if", &[], &[]);
                if self.chance(20) {
                    self.emit("unreachable");
                } else {
                    for ty in self.signature.results.clone() {
                        self.value(ty, depth);
                    }
                    self.emit("return");
                }
                self.close();
            }
            9 => {
                self.open("block", &[], &[]);
                self.open("block", &[], &[]);
                self.value(I32, depth);
                self.br_table(&[]);
                self.close();
                self.stmts(depth, 1);
                self.close();
            }
            10 | 11 => self.store(depth),
            12 => {
                let ty = self.some_type();
                if let Some(global) = self.global(ty, true) {
                    self.value(ty, depth);
                    self.emit(&format!("global.set $g{global}"));
                }
            }
            13 => {
                self.address(depth);
                let fill = self.chance(50);
                if fill {
                    self.value(I32, depth);
                } else {
                    self.address(depth);
                }
                self.value(I32, depth);
                self.emit("i32.const 0xff i32.and");
                self.emit(if fill { "memory.fill" } else { "memory.copy" });
            }
            14 => {
                for ty in self.call(depth).unwrap_or_default().into_iter().rev() {
                    self.set_local(ty);
                }
            }
            _ => {
                self.open("block", &[], &[]);
                self.stmts(depth, 2);
                self.close();
            }
        }
    }

    /// A value through a `br_table` out of nested blocks, each block's result transformed.
    fn br_table_value(&mut self, ty: ValueType, depth: u32) {
        let blocks = self.rng.random_range(1..=3);
        for _ in 0..blocks {
            self.open("block", &[], &[ty]);
        }
        self.value(ty, depth);
        self.value(I32, depth);
        self.br_table(&[ty]);
        for _ in 0..blocks {
            self.close();
            self.transform(ty, depth);
        }
    }

    /// A `br_table` to 1 to 4 random labels that take `types`, the innermost one among them.
    fn br_table(&mut self, types: &[ValueType]) {
        let mut targets = String::new();
        for _ in 0..self.rng.random_range(1..=4) {
            let target = self.branch_target(types).unwrap_or(0);
            let _ = write!(targets, " {target}");
        }
        self.emit(&format!("br_table{targets}"));
    }

    /// Allocates a fresh counter local and sets it to the loop's iteration count.
    fn counter_init(&mut self) -> usize {
        let counter = self.locals.len();
        self.locals.push(I32);
        self.counters.push(counter);
        let iterations = self.rng.random_range(1..=3);
        self.emit(&format!("i32.const {iterations} local.set {counter}"));
        counter
    }

    fn back_edge(&mut self, counter: usize) {
        self.emit(&format!(
            "local.get {counter} i32.const 1 i32.sub local.tee {counter} br_if 0"
        ));
    }
}

/// What registers hold of a param or result of the host's functions, which use no references.
fn of_wasm(ty: ValType) -> ValueType {
    match ty {
        ValType::I64 | ValType::F64 => I64,
        _ => I32,
    }
}

fn random_type(rng: &mut StdRng) -> ValueType {
    if rng.random() {
        I32
    } else {
        I64
    }
}

/// A value from the edges of the operators on `ty`, or a random one.
fn interesting(rng: &mut StdRng, ty: ValueType) -> i64 {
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
    const WIDE_EDGES: [i64; 7] = [i64::MIN, i64::MAX, 1 << 32, (1 << 32) - 1, 63, 64, 65];
    if ty == I64 && rng.random_range(0..3) == 0 {
        return match rng.random_range(0..3) {
            0 => rng.random(),
            _ => WIDE_EDGES[rng.random_range(0..WIDE_EDGES.len())],
        };
    }
    i64::from(match rng.random_range(0..4) {
        0 => rng.random(),
        1 => rng.random_range(-100..100),
        _ => EDGES[rng.random_range(0..EDGES.len())],
    })
}
