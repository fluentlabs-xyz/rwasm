//! The list of what each instruction does to the registers, against what the VM does.
//!
//! An instruction runs from pairs of frames that differ in one register. A register that is not
//! listed as read must make no other difference, and one listed neither as written nor as lost
//! must keep its value. The frames are chosen so that every entry of the list matters: with any
//! one struck out the comparison has to fail.
use super::*;
use crate::v2::{
    instruction::for_each_instruction_family, Access, DataSegment, Family, HostSchedule, Import,
    Memory, Metering, Segment, Table,
};
use alloc::{boxed::Box, format};

/// The registers of the function under test, all of them params of the module's entry.
const FRAME: usize = 10;

/// Operands in registers that no other operand names.
const APART: [Reg; 3] = [0, 3, 6];

/// Operands that coincide, or that overlap by one word where they are pairs.
const TOGETHER: [[Reg; 3]; 11] = [
    [3, 3, 3],
    [3, 3, 6],
    [3, 6, 3],
    [3, 6, 6],
    [3, 4, 6],
    [4, 3, 6],
    [3, 6, 4],
    [4, 6, 3],
    [0, 3, 4],
    [0, 4, 3],
    [4, 4, 3],
];

/// Values for an operand, low word and high: false and true, shift counts on both sides of 32
/// and 64, addresses at the end of the memory's one page and past it, the operands of the
/// divisions that trap.
const VALUES: [(u32, u32); 10] = [
    (0, 0),
    (1, 0),
    (31, 1),
    (33, 0),
    (65, 7),
    (0xfff8, 0),
    (0x1_0000, 0),
    (0, 0x8000_0000),
    (u32::MAX, u32::MAX),
    (0x1234_5678, 0x9abc_def0),
];

const IMMEDIATES: [i16; 5] = [0, 1, 5, 33, -1];

/// One instruction on operands in the given registers, the result's first, with the records that
/// follow it; once per immediate it is tried with. Its branches go two instructions on.
struct Form {
    name: &'static str,
    operands: usize,
    code: Box<dyn Fn([Reg; 3]) -> Vec<Vec<Instruction>>>,
}

macro_rules! define_forms {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {{
        use crate::v2::Instruction::*;
        let form = |name, operands, code: fn([Reg; 3]) -> Vec<Instruction>| Form {
            name,
            operands,
            code: Box::new(move |registers| vec![code(registers)]),
        };
        let with_immediate = |name, code: fn(Reg, Reg, i16) -> Instruction| Form {
            name,
            operands: 2,
            code: Box::new(move |[dst, lhs, _]| {
                IMMEDIATES.map(|rhs| vec![code(dst, lhs, rhs)]).to_vec()
            }),
        };
        vec![
            form("Const", 1, |[dst, ..]| vec![Const { dst, value: 7 }]),
            form("Move", 2, |[dst, src, _]| vec![Move { dst, src }]),
            form("Move64", 2, |[dst, src, _]| vec![Move64 { dst, src }]),
            form("Select", 3, |[dst, src, cond]| vec![Select { dst, src, cond }]),
            form("Select64", 3, |[dst, src, cond]| vec![Select64 { dst, src, cond }]),
            form("MemorySize", 1, |[dst, ..]| vec![MemorySize { dst }]),
            form("MemoryGrow", 2, |[dst, delta, _]| vec![MemoryGrow { dst, delta }]),
            form("MemoryCopy", 3, |[dst, src, len]| vec![MemoryCopy { dst, src, len }]),
            form("MemoryFill", 3, |[dst, value, len]| vec![MemoryFill { dst, value, len }]),
            form("MemoryInit", 3, |[dst, src, len]| {
                vec![MemoryInit { dst, src, len }, Objects { table: 0, source: 1 }]
            }),
            form("TableGet", 2, |[dst, index, _]| vec![TableGet { dst, index, table: 1 }]),
            form("TableSet", 2, |[index, value, _]| vec![TableSet { index, value, table: 1 }]),
            form("TableSize", 1, |[dst, ..]| vec![TableSize { dst, table: 1 }]),
            form("TableGrow", 3, |[dst, value, delta]| {
                vec![TableGrow { dst, value, delta }, Objects { table: 1, source: 0 }]
            }),
            form("TableFill", 3, |[dst, value, len]| {
                vec![TableFill { dst, value, len }, Objects { table: 1, source: 0 }]
            }),
            form("TableCopy", 3, |[dst, src, len]| {
                vec![TableCopy { dst, src, len }, Objects { table: 1, source: 0 }]
            }),
            form("TableInit", 3, |[dst, src, len]| {
                vec![TableInit { dst, src, len }, Objects { table: 1, source: 1 }]
            }),
            form("ElemDrop", 1, |_| vec![ElemDrop { segment: 1 }]),
            form("DataDrop", 1, |_| vec![DataDrop { segment: 1 }]),
            form("I64MulWideS", 3, |[dst, lhs, rhs]| vec![I64MulWideS { dst, lhs, rhs }]),
            form("I64MulWideU", 3, |[dst, lhs, rhs]| vec![I64MulWideU { dst, lhs, rhs }]),
            form("I64Add128", 3, |[dst, lhs, rhs]| vec![I64Add128 { dst, lhs, rhs }]),
            form("I64Sub128", 3, |[dst, lhs, rhs]| vec![I64Sub128 { dst, lhs, rhs }]),
            form("GlobalGet", 1, |[dst, ..]| vec![GlobalGet { dst, cell: 1 }]),
            form("GlobalSet", 2, |[_, src, _]| vec![GlobalSet { src, cell: 1 }]),
            form("Fuel", 1, |_| vec![Fuel { cost: 3 }]),
            form("Trap", 1, |_| vec![Trap { code: TrapCode::UnreachableCodeReached }]),
            form("Br", 1, |_| vec![Br { target: 2 }]),
            form("BrEqz", 2, |[_, cond, _]| vec![BrEqz { cond, target: 2 }]),
            form("BrNez", 2, |[_, cond, _]| vec![BrNez { cond, target: 2 }]),
            form("BrTable", 2, |[_, index, _]| {
                vec![
                    BrTable { index, len: 3 },
                    Br { target: 4 },
                    Br { target: 5 },
                    Br { target: 6 },
                ]
            }),
            $( form(stringify!($u_var), 2, |[dst, src, _]| vec![$u_var { dst, src }]), )*
            $( form(stringify!($w_var), 2, |[dst, src, _]| vec![$w_var { dst, src }]), )*
            $(
                form(stringify!($b_var), 3, |[dst, lhs, rhs]| vec![$b_var { dst, lhs, rhs }]),
                form(stringify!($q_var), 3, |[dst, lhs, rhs]| vec![$q_var { dst, lhs, rhs }]),
                with_immediate(stringify!($bi_var), |dst, lhs, rhs| $bi_var { dst, lhs, rhs }),
                with_immediate(stringify!($qi_var), |dst, lhs, rhs| $qi_var { dst, lhs, rhs }),
            )*
            $(
                form(stringify!($c_var), 3, |[_, lhs, rhs]| vec![$c_var { lhs, rhs, target: 2 }]),
                with_immediate(stringify!($ci_var), |_, lhs, rhs| $ci_var { lhs, rhs, target: 2 }),
            )*
            $(
                form(stringify!($l_var), 2, |[dst, base, _]| vec![$l_var { dst, base, offset: 2 }]),
                form(stringify!($ll_var), 2, |[dst, base, _]| {
                    vec![$ll_var { dst, base }, Offset { value: 2 }]
                }),
            )*
            $(
                form(stringify!($s_var), 3, |[_, src, base]| vec![$s_var { src, base, offset: 2 }]),
                form(stringify!($sl_var), 3, |[_, src, base]| {
                    vec![$sl_var { src, base }, Offset { value: 2 }]
                }),
            )*
        ]
    }};
}

/// What a run leaves that later code or the outside can tell apart.
#[derive(PartialEq)]
struct End {
    trap: Option<TrapCode>,
    /// The frame the instruction left, unless it trapped or returned from it.
    frame: Option<Vec<u32>>,
    /// The words a `Return` gave to its caller.
    returned: Vec<u32>,
    memory: Vec<u8>,
    globals: Vec<u32>,
    fuel: u64,
    counts: Counts,
    host: Vec<Vec<Value>>,
    tables: Tables,
}

/// A module that runs one instruction on a frame.
struct Subject {
    module: Arc<Module>,
    instruction: Instruction,
    /// The words the instruction returns to a caller, if it leaves its frame.
    returns: Option<usize>,
}

const HOST_RESULTS: [i64; 2] = [0x5555, 0x6666_0000_7777];

fn host(
    caller: &mut HostCaller<'_, Vec<Vec<Value>>>,
    _: u32,
    params: &[Value],
    results: &mut [Value],
) -> Result<(), TrapCode> {
    caller.data_mut().push(params.to_vec());
    for (result, value) in results.iter_mut().zip(HOST_RESULTS) {
        match result {
            Value::I32(result) => *result = value as i32,
            Value::I64(result) => *result = value,
            _ => unreachable!("a signature has integers alone"),
        }
    }
    Ok(())
}

impl Subject {
    fn run(&self, frame: &[u32; FRAME]) -> End {
        let mut instance =
            Instance::with_fuel_limit(self.module.clone(), Vec::new(), host, Some(1 << 40))
                .unwrap();
        // below `execute`, which gives up the registers in the end
        let mut counts = Counts {
            executed: self
                .module
                .functions()
                .iter()
                .map(|it| vec![0; self.module.code(it).len()])
                .collect(),
            entries: vec![0; self.module.functions().len()],
        };
        instance.registers.start(FRAME as u16);
        let window = instance.registers.window(Position::START, FRAME);
        window.copy_from_slice(frame);
        let start = Caller {
            function: 0,
            pc: 0,
            frame: Position::START,
        };
        // SAFETY: function 0 begins there, and its frame was just made.
        let trap = unsafe { run(&mut instance, start, &mut counts) }.err();
        let mut registers =
            |words: usize| instance.registers.window(Position::START, words).to_vec();
        End {
            trap,
            frame: (trap.is_none() && self.returns.is_none()).then(|| registers(FRAME)),
            returned: registers(self.returns.unwrap_or(0)),
            memory: instance.memory().to_vec(),
            globals: instance.globals().to_vec(),
            fuel: instance.fuel_consumed(),
            counts,
            host: instance.data().clone(),
            tables: instance.tables.clone(),
        }
    }
}

fn body(signature: u16, code: Vec<Instruction>) -> Body {
    Body {
        signature,
        locals: 0,
        registers: FRAME as u16,
        code,
    }
}

const NOTHING: Instruction = Instruction::Return { base: 0, count: 0 };

fn import(signature: u16) -> Import {
    Import {
        id: 9,
        signature,
        params_cost: 2,
        schedule: HostSchedule::None,
    }
}

fn checked(parts: Parts) -> Arc<Module> {
    Arc::new(Module::from_parts(&parts).unwrap())
}

fn words(count: usize) -> Vec<WasmType> {
    vec![WasmType::I32; count]
}

/// References to the imports of [`parts`], its function and nothing, in no order.
fn references(count: u32) -> Vec<u32> {
    (0..count).map(|i| (i * i / 3 + i) % 8).collect()
}

/// A module whose entry has a param in each register, with a page of memory where `memory` says.
fn parts(memory: bool, code: Vec<Instruction>) -> Parts {
    let pattern = |bytes: u32| (0..bytes).map(|i| (i * 7 + 3) as u8).collect();
    let data = [(0, 192), (0xffc0, 64)].map(|(offset, bytes)| DataSegment {
        offset,
        bytes: pattern(bytes),
    });
    Parts {
        metering: Metering::OperatorsAndBulk,
        entries: vec![Some(0)],
        signatures: vec![Signature::new(words(FRAME), vec![])],
        imports: vec![import(0); 6],
        functions: vec![body(0, code)],
        memory: Memory {
            initial_pages: memory.into(),
            page_limit: 3,
            data: if memory { data.to_vec() } else { vec![] },
        }
        .into(),
        globals: vec![0x1111, 0x2222, 0x3333],
        tables: vec![
            Table::default(),
            Table {
                entries: references(100),
                limit: 200,
            },
        ],
        element_segments: vec![Segment::default(), Segment::passive(references(70))],
        data_segments: vec![Segment::default(), Segment::passive(pattern(70))],
        ..Parts::default()
    }
}

fn touches_memory(instruction: Instruction) -> bool {
    matches!(
        instruction.family(),
        Family::Load { .. }
            | Family::Store { .. }
            | Family::MemorySize { .. }
            | Family::MemoryGrow { .. }
            | Family::MemoryCopy { .. }
            | Family::MemoryFill { .. }
            | Family::MemoryInit { .. }
    )
}

/// What runs from pairs of frames that differ in one register showed.
#[derive(Default)]
struct Shown {
    /// `[r][q]`: `q` ended differently where `r` alone started differently.
    frame: [[bool; FRAME]; FRAME],
    /// `[r]`: something but the frame did.
    elsewhere: [bool; FRAME],
    /// `[q]`: `q` ended with another value than it started with.
    changed: [bool; FRAME],
}

impl Shown {
    fn observe(&mut self, subject: &Subject, frame: &[u32; FRAME]) {
        let end = subject.run(frame);
        for (q, value) in end.frame.iter().flatten().enumerate() {
            self.changed[q] |= *value != frame[q];
        }
        for r in 0..FRAME {
            for value in [frame[r] ^ 1, !frame[r]] {
                let mut other = *frame;
                other[r] = value;
                let mut other = subject.run(&other);
                if let (Some(one), Some(other)) = (&end.frame, &other.frame) {
                    for (q, (one, other)) in one.iter().zip(other).enumerate() {
                        self.frame[r][q] |= one != other;
                    }
                }
                other.frame.clone_from(&end.frame);
                self.elsewhere[r] |= other != end;
            }
        }
    }

    /// Whether a list of accesses allows everything that was shown.
    fn allowed_by(&self, list: &[(usize, Access)]) -> bool {
        let is = |register, access: fn(Access) -> bool| {
            list.iter()
                .any(|&(listed, how)| listed == register && access(how))
        };
        let written = |register| is(register, Access::writes);
        let lost = |register| is(register, |access| access == Access::Lost);
        (0..FRAME).all(|r| {
            let unread_makes_no_difference = is(r, Access::reads)
                || !self.elsewhere[r]
                    && (0..FRAME).all(|q| !self.frame[r][q] || lost(q) || q == r && !written(r));
            unread_makes_no_difference && (written(r) || lost(r) || !self.changed[r])
        })
    }
}

/// The accesses of `instruction` register by register.
fn list(subject: &Subject) -> Vec<(usize, Access)> {
    subject
        .module
        .accesses(subject.instruction.placed().unwrap())
        .flat_map(|(registers, access)| registers.map(move |register| (register.into(), access)))
        .filter(|&(register, _)| register < FRAME)
        .collect()
}

/// The entries of `list` that can be struck out, or lose one of their two sides, and still allow
/// everything that was shown. An access that two entries give a register is not struck out.
fn unnoticed(shown: &Shown, list: &[(usize, Access)]) -> Vec<(usize, Access)> {
    let mut unnoticed = Vec::new();
    for (at, &(register, access)) in list.iter().enumerate() {
        let others = |side: fn(Access) -> bool| {
            let mut entries = list.iter().enumerate();
            entries.any(|(k, &(other, how))| k != at && other == register && side(how))
        };
        let halves = match access {
            Access::Read if others(Access::reads) => vec![],
            Access::Read | Access::Write | Access::Lost => vec![(access, None)],
            Access::ReadWrite => vec![
                (Access::Read, Some(Access::Write)),
                (Access::Write, Some(Access::Read)),
            ],
        };
        for (half, rest) in halves {
            let mut struck = list.to_vec();
            match rest {
                Some(rest) => struck[at].1 = rest,
                None => drop(struck.remove(at)),
            }
            if shown.allowed_by(&struck) {
                unnoticed.push((register, half));
            }
        }
    }
    unnoticed
}

/// Every operand takes each of the values against each value of the next one.
fn frames(registers: [Reg; 3], operands: usize, values: &[(u32, u32)]) -> Vec<[u32; FRAME]> {
    let mut frames = Vec::new();
    let last = if operands == 3 { values.len() } else { 1 };
    for i in 0..values.len() {
        for j in 0..last {
            let mut frame = core::array::from_fn(|r| 0xa0 + 3 * r as u32);
            for (register, value) in registers.into_iter().zip([3 * i + j, i, j]).take(operands) {
                let (low, high) = values[value % values.len()];
                frame[register as usize] = low;
                frame[register as usize + 1] = high;
            }
            frames.push(frame);
        }
    }
    frames
}

#[test]
fn every_instruction_reads_and_writes_the_registers_it_lists() {
    let forms: Vec<Form> = for_each_instruction_family!(define_forms);
    let mut wrong = Vec::new();
    let mut without_effect = Vec::new();
    for form in &forms {
        for registers in [APART].into_iter().chain(TOGETHER) {
            let apart = registers == APART;
            let values = if apart { &VALUES[..] } else { &VALUES[1..5] };
            let frames = frames(registers, form.operands, values);
            let mut shown = Shown::default();
            let mut entries = Vec::new();
            for mut code in (form.code)(registers) {
                let instruction = code[0];
                code.extend([NOTHING; 3]);
                let subject = Subject {
                    module: checked(parts(touches_memory(instruction), code)),
                    instruction,
                    returns: None,
                };
                for frame in &frames {
                    shown.observe(&subject, frame);
                }
                entries = list(&subject);
            }
            if !shown.allowed_by(&entries) {
                wrong.push(format!("{} on {registers:?}", form.name));
            } else if apart {
                let unnoticed = unnoticed(&shown, &entries);
                without_effect.extend(unnoticed.into_iter().map(|entry| (form.name, entry)));
            }
        }
    }
    assert!(wrong.is_empty(), "the VM does more than listed: {wrong:?}");
    // An i64 operand is listed with both its words.
    let high_words = |names: &[&'static str], register| -> Vec<_> {
        names
            .iter()
            .map(|&name| (name, (register, Access::Read)))
            .collect()
    };
    let mut expected = high_words(&["I64Extend8S", "I64Extend16S", "I64Extend32S"], 4);
    expected.extend(high_words(
        &["I64Shl", "I64ShrS", "I64ShrU", "I64Rotl", "I64Rotr"],
        7,
    ));
    expected.extend(high_words(
        &[
            "I64Store8",
            "I64Store8Long",
            "I64Store16",
            "I64Store16Long",
            "I64Store32",
            "I64Store32Long",
        ],
        4,
    ));
    assert_eq!(without_effect, expected);
}

/// Signatures of callees: more params than results, more results than params, neither.
fn signatures() -> [Signature; 3] {
    use WasmType::{I32, I64};
    [
        Signature::new(vec![I32, I64], vec![I64]),
        Signature::new(vec![I32], vec![I32, I64]),
        Signature::new(vec![], vec![]),
    ]
}

/// A callee that shows its params in the globals and leaves other values in its whole frame.
fn callee(signature: u16, types: &Signature, registers: usize) -> Body {
    let params = (0..types.param_words() as u16).map(|at| Instruction::GlobalSet {
        src: at,
        cell: at.into(),
    });
    let fill = (0..registers as u16).map(|dst| Instruction::Const {
        dst,
        value: 0x7000 + u32::from(dst),
    });
    let results = Instruction::Return {
        base: 1,
        count: types.result_words() as u16,
    };
    Body {
        signature,
        locals: 0,
        registers: registers as u16,
        code: params.chain(fill).chain([results]).collect(),
    }
}

/// Every call of the function, the entries of a table or the import of each signature at two places
/// of the frame, the index of a table entry below the window, in it and above it.
fn calls() -> Vec<Subject> {
    let mut subjects = Vec::new();
    for (types, signature) in signatures().iter().zip(1u16..) {
        for base in [0, 5] {
            let mut instructions = vec![
                Instruction::Call { func: 1, base },
                Instruction::CallHost { import: 0, base },
            ];
            let sig = signature;
            for index in [0, 5, 9] {
                instructions.push(Instruction::CallIndirect { sig, base, index });
                instructions.push(Instruction::CallTable { sig, base, index });
            }
            for instruction in instructions {
                let record = Instruction::Objects {
                    table: 1,
                    source: 0,
                };
                let code = if instruction.has_objects() {
                    vec![instruction, record, NOTHING]
                } else {
                    vec![instruction, NOTHING]
                };
                let mut parts = parts(false, code);
                parts.signatures.extend(signatures());
                parts
                    .functions
                    .push(callee(signature, types, FRAME - base as usize));
                // the function, null, the entry and the import
                let entries = vec![3, 0, 2, 1];
                parts.tables = vec![Table { entries, limit: 4 }; 2];
                parts.imports = vec![import(signature)];
                parts.element_segments = vec![];
                subjects.push(Subject {
                    module: checked(parts),
                    instruction,
                    returns: None,
                });
            }
        }
    }
    subjects
}

/// `Return` from a callee whose frame is the entry's, so that every register of it is chosen.
fn returns() -> Vec<Subject> {
    [(0, 0), (0, 3), (4, 3), (1, 3)]
        .into_iter()
        .map(|(base, count)| {
            let instruction = Instruction::Return { base, count };
            let mut parts = parts(false, vec![Instruction::Call { func: 1, base: 0 }, NOTHING]);
            let results = words(count.into());
            parts.signatures.push(Signature::new(words(FRAME), results));
            parts.functions.push(body(1, vec![instruction]));
            Subject {
                module: checked(parts),
                instruction,
                returns: Some(count.into()),
            }
        })
        .collect()
}

#[test]
fn calls_and_returns_read_and_write_the_registers_they_list() {
    for subject in calls().into_iter().chain(returns()) {
        let name = format!("{:?}", subject.instruction);
        let mut shown = Shown::default();
        for index in 0..5 {
            let mut frame = core::array::from_fn(|r| 0xa0 + 3 * r as u32);
            if let Family::CallIndirect { index: at, .. } | Family::CallTable { index: at, .. } =
                subject.instruction.family()
            {
                frame[at as usize] = index;
            }
            shown.observe(&subject, &frame);
        }
        let list = list(&subject);
        assert!(
            shown.allowed_by(&list),
            "{name}: the VM does more than listed"
        );
        // The VM gives a host the params and takes the results, and leaves the other registers.
        let expected = match subject.instruction.family() {
            Family::CallHost { .. } => {
                let lost = list.iter().filter(|(_, access)| *access == Access::Lost);
                lost.copied().collect()
            }
            _ => vec![],
        };
        assert_eq!(unnoticed(&shown, &list), expected, "{name}");
    }
}
