//! No code of the compiler reads a register that nothing has written.
//!
//! A function finds its params on entry, which whoever calls it has written, and its locals, which
//! every implementation of the machine sets to zero. Its other registers hold what was left there:
//! in the interpreter by an earlier call of the same run or zero, in a machine beside it also by
//! another module. Code that read one could end differently on the two, and the module check lets
//! it pass.

use super::*;
use crate::v2::{
    module::table::{Entry, Rule, ENTRIES},
    testgen::{
        corpus::{helper_cases, long_cases, that_do_not_instantiate},
        generate, generate_with_host,
    },
};
use alloc::collections::{BTreeMap, BTreeSet};

/// An instruction, by its place, and a register that it reads, though there is a way to it on which
/// the register was not written, or on which a call that may leave anything there came later.
type Unset = (usize, Reg);

/// The unset registers that `code`, a function of `module` with the head `function`, reads. Adds
/// the opcodes of the instructions that it can get to, to `walked`.
fn unset_reads(
    module: &Module,
    function: &Function,
    code: &[crate::v2::Instruction],
    walked: &mut BTreeSet<u16>,
) -> BTreeSet<Unset> {
    let mut unset = BTreeSet::new();
    let given = function.params() + function.locals();
    let entry: Vec<bool> = (0..function.registers()).map(|reg| reg < given).collect();
    let targets = code.iter().filter_map(|instruction| instruction.target());
    let meetings: BTreeSet<_> = targets.map(|target| target as usize).collect();
    // for each place where the walk starts anew, the registers that are set on every way there that
    // was found; that can only become fewer, so what reads an unset one stays found
    let mut before = BTreeMap::from([(0, entry)]);
    let mut open = BTreeSet::from([0]);
    while let Some(start) = open.pop_first() {
        let mut set = before[&start].clone();
        let mut next = Some(start);
        while let Some(pc) = next.take() {
            let instruction = code[pc];
            let first = instruction.record()[0];
            walked.insert(first as u16);
            let accesses: Vec<_> = module.accesses(instruction).collect();
            for (registers, _) in accesses.iter().filter(|(_, access)| access.reads()) {
                let registers = registers.clone();
                unset.extend(
                    registers
                        .filter(|&reg| !set[usize::from(reg)])
                        .map(|reg| (pc, reg)),
                );
            }
            for (registers, access) in accesses {
                if access != Access::Read {
                    let end = registers.end.min(function.registers());
                    set[usize::from(registers.start)..usize::from(end)].fill(access.writes());
                }
            }
            let behind = match instruction.family() {
                // to one of the jumps behind it
                Family::BrTable { len, .. } => len as usize,
                _ => usize::from(!Entry::of(first).rule.ends()),
            };
            let behind = pc + 1..pc + 1 + behind;
            for to in behind.chain(instruction.target().map(|target| target as usize)) {
                if to == pc + 1 && !meetings.contains(&to) {
                    next = Some(to);
                    continue;
                }
                let Some(known) = before.get_mut(&to) else {
                    before.insert(to, set.clone());
                    open.insert(to);
                    continue;
                };
                for (known, set) in known.iter_mut().zip(&set) {
                    if *known && !set {
                        *known = false;
                        open.insert(to);
                    }
                }
            }
        }
    }
    unset
}

/// What was walked over, and what reads an unset register there.
#[derive(Default)]
struct Walk {
    opcodes: BTreeSet<u16>,
    unset: Vec<String>,
}

impl Walk {
    /// Goes over what `compile` makes without fuel and with every charge, which are instructions
    /// between the others.
    fn over(&mut self, name: &str, compile: impl Fn(Option<FuelConfig>) -> Module) {
        for fuel in [None, Some(EVERY_CHARGE)] {
            let module = compile(fuel);
            let charges = if fuel.is_some() {
                "with every charge"
            } else {
                "without fuel"
            };
            for (index, function) in module.functions().iter().enumerate() {
                let code = module.code(function);
                for (pc, reg) in unset_reads(&module, function, code, &mut self.opcodes) {
                    let instruction = code[pc].numbered();
                    self.unset.push(format!(
                        "{name}, {charges}: function {index} reads r{reg} at {pc}, {instruction:?}"
                    ));
                }
            }
        }
    }
}

/// Entries of the operand stack of each kind that the compiler has, in each width: the locals 0, an
/// i32, and 1, an i64, the low half of an i64 local, constants, and what an instruction computed.
const KEPT: [(&str, &str); 7] = [
    ("i32", "local.get 0"),
    ("i32", "local.get 1 i32.wrap_i64"),
    ("i32", "i32.const 70000"),
    ("i32", "local.get 0 i32.const 1 i32.add"),
    ("i64", "local.get 1"),
    ("i64", "i64.const 0x100000002"),
    ("i64", "local.get 1 i64.const 1 i64.add"),
];

/// Code that leaves the operand stack as it is. `KEPT` stands for the code of the entries that are
/// on it, whose types are also those of the label 0 and of the function's results, and `SELF` for
/// the function.
const BETWEEN: [&str; 23] = [
    "local.get 0 local.get 1 call $pair drop drop",
    "i32.const 7 i64.const 7 call $pair local.set 0 local.set 1",
    "local.get 0 i64.const 0x700000007 i32.const 1 call_indirect $t (type $pair)
     local.set 2 local.set 3",
    "i32.const 7 local.get 1 local.get 0 call_indirect $u (type $pair) local.set 0 drop",
    "local.get 1 call $host_split local.set 3 local.set 2",
    "call $host_tick local.set 0",
    "i32.const 9 local.set 0 i64.const 9 local.set 1",
    "local.get 0 i32.const 3 i32.add local.tee 0 local.set 2
     local.get 1 local.get 1 i64.mul local.set 1",
    "local.get 0 i32.const 5 local.get 2 select local.set 0
     i64.const 5 local.get 1 local.get 0 select local.set 1",
    "block (result i64 i32)
       block (result i64 i32) local.get 1 local.get 0 local.get 2 br_table 0 1 0 end
       local.set 0 local.set 1 i64.const 8 local.get 0
     end local.set 2 local.set 3",
    "block (result i32 i64)
       local.get 0 i64.const 4 local.get 2 br_if 0
       local.set 3 i32.const 1 i32.add local.get 3
     end local.set 1 local.set 0",
    "i32.const 3 i64.const 3
     loop (param i32 i64) (result i64)
       local.set 3 local.set 2
       local.get 2 i32.const 1 i32.sub local.get 3 local.get 0 br_if 0
       local.set 1 drop local.get 1
     end local.set 3",
    "local.get 0 if local.get 0 local.get 1 return_call SELF end",
    "local.get 2 if i32.const 7 local.get 1 local.get 0 return_call_indirect $u (type $own) end",
    "local.get 0 if
       unreachable local.get 0 block (result i32) i32.const 1 end drop drop call $host_tick drop
     end",
    "i32.const 0 local.get 0 i32.const 3 memory.fill i32.const 0 i32.const 9 local.get 0 memory.copy
     local.get 0 i32.const 0 i32.const 3 memory.init $bytes data.drop $bytes
     i32.const 1 memory.grow local.set 2",
    "i32.const 0 local.get 0 table.get $t table.set $u
     i32.const 0 local.get 0 i32.const 1 table.copy $t $u
     i32.const 0 i32.const 0 local.get 0 table.init $t $pairs elem.drop $pairs
     ref.null func local.get 0 table.grow $u local.set 2
     i32.const 0 ref.func $pair local.get 0 table.fill $t table.size $t local.set 0",
    "i32.const 8 local.get 1 i64.store offset=70000 local.get 0 i64.load32_s offset=70000 local.set 1
     local.get 1 global.set $wide global.get $wide local.set 3 global.get $low local.set 0",
    "local.get 1 i64.const 1 local.get 3 local.get 1 i64.add128 local.set 1 local.set 3
     local.get 1 i64.const 3 i64.mul_wide_u drop local.set 1",
    "local.get 0 br_if 0",
    "local.get 0 local.get 2 i32.lt_u br_if 0",
    "local.get 2 if KEPT local.get 0 br_table 1 1 end",
    "local.get 2 if KEPT return end",
];

/// Frames around such code that the entries go into or are made in, and `ELSE` is other such code.
const FRAMES: [&str; 6] = [
    "KEPT BETWEEN",
    "block RESULTS KEPT BETWEEN end",
    "KEPT block PARAMS RESULTS BETWEEN end",
    "KEPT loop PARAMS RESULTS BETWEEN end",
    "KEPT local.get 0 if PARAMS RESULTS BETWEEN end",
    "KEPT local.get 0 if PARAMS RESULTS BETWEEN else ELSE end",
];

/// Modules, never run, in which one and two entries of every kind wait in every frame while each of
/// [`BETWEEN`] is done, and are read then. Beside each is the code of its entries.
fn values_that_wait() -> Vec<(String, String)> {
    let alone = KEPT.iter().map(|&kept| vec![kept]);
    let pairs = KEPT
        .iter()
        .flat_map(|&low| KEPT.iter().map(move |&high| vec![low, high]));
    let modules = alone.chain(pairs).map(|entries| {
        let (types, kept): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        let (types, kept) = (types.join(" "), kept.join(" "));
        let mut functions = String::new();
        for frame in FRAMES {
            for (at, between) in BETWEEN.iter().enumerate() {
                let name = format!("$f{}", functions.matches("(func").count());
                let body = frame
                    .replace("BETWEEN", between)
                    .replace("ELSE", BETWEEN[(at + 1) % BETWEEN.len()])
                    .replace("KEPT", &kept)
                    .replace("PARAMS", &format!("(param {types})"))
                    .replace("RESULTS", &format!("(result {types})"))
                    .replace("SELF", &name);
                functions += &format!(
                    "(func {name} (param i32 i64) (result {types}) (local i32 i64) {body})\n"
                );
            }
        }
        let wat = host::module(&format!(
            r#"(type $pair (func (param i32 i64) (result i64 i32)))
            (type $own (func (param i32 i64) (result {types})))
            (memory 1) (data $bytes "abc")
            (table $t 4 funcref) (table $u 4 funcref) (elem $pairs func $pair $pair)
            (global $low (mut i32) (i32.const 0)) (global $wide (mut i64) (i64.const 0))
            (func $pair (type $pair) local.get 1 local.get 0)
            {functions}
            (func (export "main"))"#
        ));
        (kept, wat)
    });
    modules.collect()
}

#[test]
fn compiled_code_reads_no_register_that_nothing_wrote() {
    let mut walk = Walk::default();
    let cases = [
        corpus::cases(),
        corpus::host_cases(),
        helper_cases(),
        long_cases(),
        that_do_not_instantiate(),
    ];
    for case in cases.concat() {
        walk.over(&case.name, |fuel| compile_with(&case.wat, fuel));
    }
    for seed in 0..300 {
        let (alone, hosted) = (generate(seed), generate_with_host(seed));
        for (of, program) in [("generate", alone), ("generate_with_host", hosted)] {
            walk.over(&format!("{of}({seed})"), |fuel| {
                compile_with(&program.wat, fuel)
            });
        }
    }
    for (kept, wat) in values_that_wait() {
        walk.over(&kept, |fuel| compile_with(&wat, fuel));
    }
    let contract = &include_bytes!("../../../../tests/assets/panic-stack-ub.wasm")[..];
    let wide = include_bytes!("../../../../tests/assets/wide-arithmetic-guest.wasm");
    for (name, wasm) in [("a contract", contract), ("wide arithmetic", wide)] {
        let (entry, linker) = (crate::v2::Entry::AnyOf(&[]), host::linker_of(wasm));
        walk.over(name, |fuel| compile_wasm(wasm, entry, &linker, fuel));
    }
    let shown = walk.unset.len().min(20);
    assert!(
        walk.unset.is_empty(),
        "{} reads of unset registers:\n{}",
        walk.unset.len(),
        walk.unset[..shown].join("\n")
    );
    let opcodes =
        (0..ENTRIES.len() as u16).filter(|&opcode| Entry::of(opcode.into()).rule != Rule::Unknown);
    let missed: Vec<_> = opcodes
        .filter(|opcode| !walk.opcodes.contains(opcode))
        .map(|opcode| format!("{opcode:#06x}"))
        .collect();
    assert_eq!(
        missed,
        Vec::<String>::new(),
        "instructions never walked over"
    );
}

/// The place of an instruction in the code of a function, what stands there and what does instead.
type Change = (usize, Instruction, Instruction);

/// Compiled functions with one instruction changed, so that one way through them leaves a register
/// unwritten that is read: each needs another part of the walk to be found.
#[test]
fn a_register_that_one_way_leaves_unwritten_is_found() {
    let find = |body: &str, (pc, from, to): Change, expected: &[Unset]| {
        let module = compile(&format!(
            r#"(module
              (func (export "main") {body})
              (func $pair (param i32 i32) (result i32) local.get 0)
              (func $nothing))"#
        ));
        let function = &module.functions()[0];
        let mut code = module.code(function).to_vec();
        let walk = |code: &[_]| unset_reads(&module, function, code, &mut BTreeSet::new());
        assert_eq!(walk(&code), BTreeSet::new(), "as compiled: {body}");
        assert_eq!(code[pc].numbered(), from, "{pc} of {body}");
        code[pc] = to.placed().unwrap();
        let expected = expected.iter().copied().collect();
        assert_eq!(walk(&code), expected, "{to:?} at {pc} of {body}");
    };
    let constant = |dst, value| Const { dst, value };
    let copy = |dst, src| Move { dst, src };

    // BrEqz to 3, Const, Br to 4, Const, Return
    let arms = "(param i32) (result i32)
        local.get 0 if (result i32) i32.const 5 else i32.const 6 end";
    find(arms, (1, constant(1, 5), constant(0, 5)), &[(4, 1)]);
    find(arms, (3, constant(1, 6), constant(0, 6)), &[(4, 1)]);

    // BrEqz to 4, two Const, Br to 6, two Const, Return
    let halves = "(param i32) (result i64)
        local.get 0 if (result i64) i64.const 0x500000006 else i64.const 0x700000008 end";
    find(halves, (5, constant(2, 7), constant(1, 7)), &[(6, 2)]);

    // BrTable, Br to 3, Br to 5, Move, Br to 7, Move, Br to 8, I32AddImm, Return
    let table = "(param i32 i32) (result i32)
        block (result i32)
          block (result i32) local.get 1 local.get 0 br_table 0 1 end
          i32.const 100 i32.add
        end";
    find(table, (3, copy(2, 1), copy(1, 1)), &[(7, 2)]);
    find(table, (5, copy(2, 1), copy(1, 1)), &[(8, 2)]);

    // I32AddImm, I32AddImm, Call, BrNez to 1, Return
    let back = "(param i32) (result i32)
        local.get 0 i32.const 1 i32.add
        loop (param i32) (result i32)
          i32.const 3 i32.add call $nothing local.get 0 br_if 0
        end";
    let nothing = |base| Call { func: 2, base };
    find(back, (2, nothing(2), nothing(1)), &[(1, 1), (4, 1)]);

    // two Move, Call, Const, I32Add, Return
    let call = "(param i32) (result i32)
        local.get 0 local.get 0 call $pair i32.const 70000 i32.add";
    find(call, (1, copy(2, 0), copy(1, 0)), &[(2, 2)]);
    // where the second arg was before the call
    find(call, (3, constant(2, 70000), constant(0, 70000)), &[(4, 2)]);

    // BrEqz to 4, Move, Const, ReturnCall, Return
    let tail = "(param i32) (result i32)
        local.get 0 if local.get 0 i32.const 4 return_call $pair end local.get 0";
    find(tail, (2, constant(2, 4), constant(1, 4)), &[(3, 2)]);

    // Move, Const, Select, Return
    let select = "(param i32 i32) (result i32) local.get 0 i32.const 7 local.get 1 select";
    find(select, (0, copy(2, 0), copy(1, 0)), &[(2, 2)]);

    // I32Add, Return: the registers are the param, the local and two behind them
    let behind = "(param i32) (result i32) (local i32) local.get 0 local.get 1 i32.add";
    let add = |rhs| I32Add {
        dst: 2,
        lhs: 0,
        rhs,
    };
    find(behind, (0, add(1), add(2)), &[(0, 2)]);
}
