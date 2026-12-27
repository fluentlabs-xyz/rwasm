//! For every rule of the module check a module that breaks it and nothing else.

use crate::{
    v2::{
        module::{Body, Import, Parts, Segment, Signature, Table},
        FunctionRule, HostSchedule, Instruction, Metering, Reg,
        WasmType::{self, I32},
        MAX_CHARGE, MAX_STACK_SLOTS,
    },
    TrapCode,
};
use alloc::{string::String, vec, vec::Vec};
use FunctionRule as Rule;
use Instruction::*;

type Code = Vec<Instruction<Reg>>;

/// A module that breaks one rule of the check in its first function.
pub struct Broken {
    pub name: String,
    pub bytes: Vec<u8>,
    pub rule: FunctionRule,
}

/// The registers of the first function in [`stage`].
const REGISTERS: u16 = 6;

/// A module whose first function has `code`, no params and no results. What an instruction can name
/// is there twice, tables, globals and the segments of both kinds, and there are two functions:
///
/// - signature 0 is `() -> ()`, that of the function, 1 is `(i32, i32) -> i32`, 2 is `() -> (i32,
///   i32)`;
/// - import 0 has signature 1.
pub(crate) fn stage(code: Code) -> Parts {
    let words = |count: usize| vec![I32; count];
    Parts {
        metering: Metering::Operators,
        entries: vec![Some(0)],
        signatures: vec![
            Signature::new(vec![], vec![]),
            Signature::new(words(2), words(1)),
            Signature::new(vec![], words(2)),
        ],
        imports: vec![Import {
            id: 9,
            signature: 1,
            params_cost: 0,
            schedule: HostSchedule::None,
        }],
        functions: vec![
            Body {
                signature: 0,
                locals: 0,
                registers: REGISTERS,
                code,
            },
            Body {
                signature: 1,
                locals: 0,
                registers: 2,
                code: vec![Br { target: 0 }],
            },
        ],
        globals: vec![0; 2],
        tables: vec![
            Table {
                entries: vec![0],
                limit: 1
            };
            2
        ],
        element_segments: vec![Segment::dropped(0); 2],
        data_segments: vec![Segment::dropped(0); 2],
        ..Parts::default()
    }
}

const RETURN: Instruction<Reg> = Return { base: 0, count: 0 };
const OFFSET: Instruction<Reg> = Offset { value: 0 };

const fn objects(table: u16, source: u32) -> Instruction<Reg> {
    Objects { table, source }
}

/// The modules, at least one for each place in the check that refuses something.
pub fn broken() -> Vec<Broken> {
    let mut all = Vec::new();
    code_broken(&mut all);
    records_broken(&mut all);
    parts_broken(&mut all);
    all
}

fn add(all: &mut Vec<Broken>, name: &str, bytes: Vec<u8>, rule: Rule) {
    all.push(Broken {
        name: name.into(),
        bytes,
        rule,
    });
}

/// Modules with an instruction that names or is followed by something wrong.
fn code_broken(all: &mut Vec<Broken>) {
    let mut case = |name: &str, code: Code, rule: Rule| {
        let parts = stage(code);
        let bytes = parts.encode().expect("each register has a place");
        add(all, name, bytes, rule);
    };
    let returning = |instruction| vec![instruction, RETURN];
    let on_table = |instruction, table, source| vec![instruction, objects(table, source), RETURN];

    // values that reach past the six registers
    let register = |reg| Rule::RegisterOutOfRange { pc: 0, reg };
    for (name, instruction, reg) in [
        ("an i32 outside", Const { dst: 6, value: 0 }, 6),
        ("a second i32 outside", Move { dst: 5, src: 6 }, 6),
        ("an i64 outside", Move64 { dst: 5, src: 0 }, 5),
        (
            "a third value outside",
            I64Add {
                dst: 0,
                lhs: 0,
                rhs: 5,
            },
            5,
        ),
        (
            "four registers outside",
            I64MulWideU {
                dst: 3,
                lhs: 0,
                rhs: 0,
            },
            3,
        ),
        ("a condition outside", BrNez { cond: 6, target: 1 }, 6),
        (
            "a compared register outside",
            BrEq {
                lhs: 0,
                rhs: 6,
                target: 1,
            },
            6,
        ),
        (
            "a register compared with a number outside",
            BrEqImm {
                lhs: 6,
                rhs: 0,
                target: 1,
            },
            6,
        ),
        (
            "a global's register outside",
            GlobalGet { dst: 6, cell: 0 },
            6,
        ),
        (
            "a table entry's register outside",
            TableGet {
                dst: 0,
                index: 6,
                table: 0,
            },
            6,
        ),
        (
            "a table size's register outside",
            TableSize { dst: 6, table: 0 },
            6,
        ),
        (
            "an indirect call's index outside",
            CallIndirect {
                sig: 0,
                base: 0,
                index: 6,
            },
            6,
        ),
        (
            "an indirect tail call's index outside",
            ReturnCallIndirect {
                sig: 0,
                base: 0,
                index: 6,
            },
            6,
        ),
    ] {
        case(name, returning(instruction), register(reg));
    }
    case(
        "a long load's register outside",
        vec![I64LoadLong { dst: 5, base: 0 }, OFFSET, RETURN],
        register(5),
    );
    case(
        "a branch table's index outside",
        vec![BrTable { index: 6, len: 1 }, Br { target: 0 }],
        register(6),
    );
    let [dst, src, len] = [0, 0, 0];
    for (name, instruction) in [
        (
            "a table fill's register outside",
            TableFill { dst, value: 6, len },
        ),
        (
            "a table copy's register outside",
            TableCopy { dst, src: 6, len },
        ),
        (
            "a table init's register outside",
            TableInit { dst, src: 6, len },
        ),
        (
            "a memory init's register outside",
            MemoryInit { dst, src: 6, len },
        ),
        (
            "a call through a table with its index outside",
            CallTable {
                sig: 0,
                base: 0,
                index: 6,
            },
        ),
        (
            "a tail call through a table with its index outside",
            ReturnCallTable {
                sig: 0,
                base: 0,
                index: 6,
            },
        ),
    ] {
        case(name, on_table(instruction, 0, 0), register(6));
    }

    // jumps
    for target in [2, u32::MAX] {
        let rule = Rule::TargetOutOfRange { pc: 0, target };
        for (name, jump) in [
            ("a jump behind the code", Br { target }),
            ("a jump at zero behind the code", BrEqz { cond: 0, target }),
        ] {
            case(name, returning(jump), rule);
        }
    }
    let rule = Rule::TargetOutOfRange { pc: 0, target: 2 };
    let [lhs, target] = [0, 2];
    case(
        "a comparison jumps behind the code",
        returning(BrEq {
            lhs,
            rhs: 0,
            target,
        }),
        rule,
    );
    case(
        "a comparison with a number jumps behind the code",
        returning(BrEqImm {
            lhs,
            rhs: 0,
            target,
        }),
        rule,
    );
    let rule = Rule::TargetIsRecord { pc: 0, target: 2 };
    let load = I32LoadLong { dst: 0, base: 0 };
    case(
        "a jump to an offset",
        vec![Br { target: 2 }, load, OFFSET, RETURN],
        rule,
    );
    let fill = TableFill { dst, value: 0, len };
    case(
        "a jump to objects",
        vec![Br { target: 2 }, fill, objects(0, 0), RETURN],
        rule,
    );
    case(
        "a branch table's jump to an offset",
        vec![
            BrTable { index: 0, len: 1 },
            Br { target: 3 },
            load,
            OFFSET,
            RETURN,
        ],
        Rule::TargetIsRecord { pc: 1, target: 3 },
    );

    // branch tables; the function behind this one starts with a jump
    let table = |len| BrTable { index: 0, len };
    case(
        "an empty branch table",
        returning(table(0)),
        Rule::EmptyBranchTable { pc: 0 },
    );
    let rule = Rule::BranchTableRecords { pc: 0 };
    let jump = Br { target: 0 };
    case(
        "a branch table with a jump in the next function",
        vec![table(2), jump],
        rule,
    );
    for len in [3, 1 << 29, u32::MAX] {
        case(
            "a branch table longer than all code",
            vec![table(len), jump],
            rule,
        );
    }
    case(
        "a branch table with another instruction",
        vec![table(2), jump, RETURN],
        rule,
    );

    // records that belong to the instruction before them
    let rule = Rule::MissingOffset { pc: 0 };
    case("a long load without its offset", returning(load), rule);
    case(
        "a long store without its offset",
        returning(I64Store8Long { src: 0, base: 0 }),
        rule,
    );
    case("a long load at the end", vec![load], rule);
    case(
        "an offset alone",
        returning(OFFSET),
        Rule::StrayOffset { pc: 0 },
    );
    case(
        "objects alone",
        returning(objects(0, 0)),
        Rule::StrayObjects { pc: 0 },
    );
    let [value, delta] = [0, 0];
    let [sig, base, index] = [0, 0, 0];
    let grow = TableGrow { dst, value, delta };
    let copy = TableCopy { dst, src, len };
    let table_init = TableInit { dst, src, len };
    let memory_init = MemoryInit { dst, src, len };
    let call = CallTable { sig, base, index };
    let tail = ReturnCallTable { sig, base, index };
    for (name, instruction) in [
        ("a table fill without objects", fill),
        ("a table growth without objects", grow),
        ("a table copy without objects", copy),
        ("a table init without objects", table_init),
        ("a memory init without objects", memory_init),
        ("a call through a table without objects", call),
        ("a tail call through a table without objects", tail),
    ] {
        let rule = Rule::MissingObjects { pc: 0 };
        case(name, returning(instruction), rule);
        case(name, vec![instruction, OFFSET, RETURN], rule);
        case(name, vec![instruction], rule);
    }
    for (name, instruction) in [
        ("a table fill with a source", fill),
        ("a table growth with a source", grow),
        ("a call through a table with a source", call),
        ("a tail call through a table with a source", tail),
    ] {
        case(
            name,
            on_table(instruction, 0, 1),
            Rule::StrayObjects { pc: 1 },
        );
    }
    case(
        "a memory init with a table",
        on_table(memory_init, 1, 0),
        Rule::StrayObjects { pc: 1 },
    );

    // tables, segments and globals: there are two of each
    let no_table = |pc| Rule::TableOutOfRange { pc, table: 2 };
    for (name, instruction) in [
        ("a table fill", fill),
        ("a table growth", grow),
        ("a table copy", copy),
        ("a table init", table_init),
        ("a call through a table", call),
        ("a tail call through a table", tail),
    ] {
        case(name, on_table(instruction, 2, 0), no_table(1));
    }
    case("a table copy's source", on_table(copy, 0, 2), no_table(1));
    let far = u32::MAX;
    case(
        "a table copy's largest source",
        on_table(copy, 0, far),
        Rule::TableOutOfRange { pc: 1, table: far },
    );
    let table = 2;
    for (name, instruction) in [
        ("a table entry read", TableGet { dst, index, table }),
        (
            "a table entry written",
            TableSet {
                index,
                value,
                table,
            },
        ),
        ("a table's size", TableSize { dst, table }),
    ] {
        case(name, returning(instruction), no_table(0));
    }
    for segment in [2, u32::MAX] {
        let rule = |pc| Rule::SegmentOutOfRange { pc, segment };
        case(
            "a table init's segment",
            on_table(table_init, 0, segment),
            rule(1),
        );
        case(
            "a memory init's segment",
            on_table(memory_init, 0, segment),
            rule(1),
        );
        case(
            "an element segment dropped",
            returning(ElemDrop { segment }),
            rule(0),
        );
        case(
            "a data segment dropped",
            returning(DataDrop { segment }),
            rule(0),
        );
    }
    for cell in [2, u32::MAX] {
        let rule = Rule::GlobalOutOfRange { pc: 0, cell };
        case("a global read", returning(GlobalGet { dst, cell }), rule);
        case("a global written", returning(GlobalSet { src, cell }), rule);
    }

    calls_broken(&mut case);

    // fuel, and the end of the code
    case(
        "a charge above the largest",
        returning(Fuel {
            cost: MAX_CHARGE + 1,
        }),
        Rule::FuelCharge { pc: 0 },
    );
    case("no code", vec![], Rule::NoCode);
    for (name, code) in [
        ("a last constant", vec![Const { dst, value: 0 }]),
        ("a last branch", vec![BrNez { cond: 0, target: 0 }]),
        ("a last long load", vec![load, OFFSET]),
        ("a last call through a table", vec![call, objects(0, 0)]),
        ("a last call", vec![Call { func: 0, base: 0 }]),
    ] {
        case(name, code, Rule::NoTerminator);
    }
}

/// Signature 1 takes two registers and gives one, signature 2 the reverse without params; the frame
/// has six.
fn calls_broken(case: &mut impl FnMut(&str, Code, Rule)) {
    let index = 0;
    let own_window = Rule::CallOutOfRange { pc: 0 };
    let through = |call| vec![call, objects(0, 0), RETURN];
    for (base, sig) in [(5, 1), (6, 1), (7, 1), (5, 2)] {
        let table = CallTable { sig, base, index };
        case("a table call's window", through(table), own_window);
        let indirect = CallIndirect { sig, base, index };
        case(
            "an indirect call's window",
            vec![indirect, RETURN],
            own_window,
        );
    }
    let base = 5;
    for (name, call) in [
        ("a call's window", Call { func: 1, base }),
        ("a host call's window", CallHost { import: 0, base }),
    ] {
        case(name, vec![call, RETURN], own_window);
    }
    // through a table and to the host the count of results is a rule of its own
    for func in [2, u32::MAX] {
        let rule = Rule::CalleeOutOfRange { pc: 0, func };
        case(
            "a call of no function",
            vec![Call { func, base: 0 }, RETURN],
            rule,
        );
        case(
            "a tail call of no function",
            vec![ReturnCall { func, base: 0 }],
            rule,
        );
    }
    for import in [1, u32::MAX] {
        let rule = Rule::ImportOutOfRange { pc: 0, import };
        case(
            "a call of no import",
            vec![CallHost { import, base: 0 }, RETURN],
            rule,
        );
        case(
            "a tail call of no import",
            vec![ReturnCallHost { import, base: 0 }],
            rule,
        );
    }
    let (sig, base) = (3, 0);
    let rule = Rule::CallSignatureOutOfRange {
        pc: 0,
        signature: sig,
    };
    case(
        "an indirect call of no signature",
        vec![CallIndirect { sig, base, index }, RETURN],
        rule,
    );
    case(
        "an indirect tail call of no signature",
        vec![ReturnCallIndirect { sig, base, index }],
        rule,
    );
    case(
        "a table call of no signature",
        through(CallTable { sig, base, index }),
        rule,
    );
    // the function gives nothing, and signature 1 gives one word
    let count = Rule::ReturnCount { pc: 0, count: 1 };
    let sig = 1;
    case(
        "a tail call with a result",
        vec![ReturnCall { func: 1, base }],
        count,
    );
    case(
        "a host's tail call with a result",
        vec![ReturnCallHost { import: 0, base }],
        count,
    );
    case(
        "an indirect tail call with a result",
        vec![ReturnCallIndirect { sig, base, index }],
        count,
    );
    case(
        "a table tail call with a result",
        vec![ReturnCallTable { sig, base, index }, objects(0, 0)],
        count,
    );
    case(
        "a return with a result",
        vec![Return { base, count: 1 }],
        count,
    );
    case(
        "a return's start outside",
        vec![Return { base: 7, count: 0 }],
        Rule::ReturnOutOfRange { pc: 0 },
    );
}

/// Modules with a record that the compiler's instructions cannot say.
fn records_broken(all: &mut Vec<Broken>) {
    let mut case = |name: &str, code: Code, at: (usize, usize), bits: u32, rule: Rule| {
        let parts = stage(code);
        let mut words = parts.words().expect("each register has a place");
        words[2 * at.0 + at.1] ^= bits;
        add(all, name, parts.encode_words(&words), rule);
    };
    let returning = |instruction| vec![instruction, RETURN];
    let trap = |code| vec![Trap { code }];
    let nop = Const { dst: 0, value: 0 };

    let unused = Rule::UnusedField { pc: 0 };
    let size = MemorySize { dst: 0 };
    let jump = Br { target: 1 };
    let unreachable = TrapCode::UnreachableCodeReached;
    case(
        "a jump's unused field",
        returning(jump),
        (0, 0),
        1 << 16,
        unused,
    );
    case(
        "a charge's unused field",
        returning(Fuel { cost: 1 }),
        (0, 0),
        1 << 31,
        unused,
    );
    case("one more field unused", returning(size), (0, 1), 1, unused);
    case(
        "two fields unused",
        returning(size),
        (0, 1),
        1 << 16,
        unused,
    );
    case(
        "a move's unused field",
        returning(Move { dst: 0, src: 1 }),
        (0, 1),
        1 << 16,
        unused,
    );
    case(
        "a trap's second field",
        trap(unreachable),
        (0, 1),
        1,
        unused,
    );
    case(
        "a trap's third field",
        trap(unreachable),
        (0, 1),
        1 << 16,
        unused,
    );
    case(
        "a return's unused field",
        vec![RETURN],
        (0, 1),
        1 << 16,
        unused,
    );
    let load = I32LoadLong { dst: 0, base: 0 };
    let offset = Rule::UnusedField { pc: 1 };
    case(
        "an offset's unused field",
        vec![load, OFFSET, RETURN],
        (1, 0),
        1 << 16,
        offset,
    );

    let unknown = |opcode| Rule::UnknownOpcode { pc: 0, opcode };
    // `Const` is 1; there is no 0 and nothing behind 0x14d
    case("opcode zero", returning(nop), (0, 0), 1, unknown(0));
    case(
        "the opcode behind the last",
        returning(nop),
        (0, 0),
        1 ^ 0x14e,
        unknown(0x14e),
    );
    case(
        "the largest opcode",
        returning(nop),
        (0, 0),
        1 ^ 0xffff,
        unknown(0xffff),
    );

    let code = unreachable as u32;
    for wrong in [0x42, 0x0100 | code] {
        let rule = Rule::UnknownTrapCode {
            pc: 0,
            code: wrong as u16,
        };
        case(
            "a trap of no code",
            trap(unreachable),
            (0, 0),
            (code ^ wrong) << 16,
            rule,
        );
    }

    let unaligned = |distance| Rule::UnalignedRegister { pc: 0, distance };
    let call = Call { func: 0, base: 1 };
    for off in 1..4 {
        let rule = unaligned(off as u16);
        case(
            "a place between registers",
            returning(nop),
            (0, 0),
            off << 16,
            rule,
        );
        case(
            "a return between registers",
            vec![RETURN],
            (0, 0),
            off << 16,
            rule,
        );
        let rule = unaligned(4 + off as u16);
        case(
            "a call between registers",
            returning(call),
            (0, 0),
            off << 16,
            rule,
        );
    }
}

/// Modules where something beside the function's code breaks the rule.
fn parts_broken(all: &mut Vec<Broken>) {
    let mut case = |name: &str, change: &dyn Fn(&mut Parts), code: Code, rule: Rule| {
        let mut parts = stage(code);
        change(&mut parts);
        let bytes = parts.encode().expect("each register has a place");
        add(all, name, bytes, rule);
    };
    case(
        "a signature that is not there",
        &|parts| parts.functions[0].signature = 3,
        vec![RETURN],
        Rule::SignatureOutOfRange { signature: 3 },
    );
    let registers = MAX_STACK_SLOTS as u16 + 1;
    case(
        "a frame larger than the window",
        &|parts| parts.functions[0].registers = registers,
        vec![RETURN],
        Rule::FrameTooLarge { registers },
    );
    let [params, locals, registers] = [2, 1, 2];
    case(
        "a frame without room for its locals",
        &|parts| {
            let body = &mut parts.functions[0];
            (body.signature, body.locals, body.registers) = (1, locals, registers);
        },
        vec![Return { base: 0, count: 1 }],
        Rule::FrameTooSmall {
            params,
            locals,
            registers,
        },
    );
    case(
        "locals and params beyond 16 bits",
        &|parts| {
            let body = &mut parts.functions[0];
            (body.signature, body.locals, body.registers) = (1, u16::MAX, registers);
        },
        vec![Return { base: 0, count: 1 }],
        Rule::FrameTooSmall {
            params,
            locals: u16::MAX,
            registers,
        },
    );
    case(
        "a charge in a module without metering",
        &|parts| parts.metering = Metering::Off,
        vec![Fuel { cost: 1 }, RETURN],
        Rule::FuelCharge { pc: 0 },
    );
    let results = |words: usize| {
        move |parts: &mut Parts| {
            parts.signatures[0] = Signature::new(vec![], vec![I32; words]);
        }
    };
    let count = 2;
    case(
        "a return's window",
        &results(2),
        vec![Return { base: 5, count }],
        Rule::ReturnOutOfRange { pc: 0 },
    );
    case(
        "a return of too few",
        &results(2),
        vec![Return { base: 0, count: 1 }],
        Rule::ReturnCount { pc: 0, count: 1 },
    );
    let window = Rule::CallOutOfRange { pc: 0 };
    let sig = 1;
    let index = 0;
    for (base, name) in [
        (5, "a tail call's window"),
        (6, "a tail call's window outside"),
    ] {
        for code in [
            vec![ReturnCall { func: 1, base }],
            vec![ReturnCallHost { import: 0, base }],
            vec![ReturnCallIndirect { sig, base, index }],
            vec![ReturnCallTable { sig, base, index }, objects(0, 0)],
        ] {
            case(name, &results(1), code, window);
        }
    }
    // the callee takes nothing and gives eight registers, which a host writes over the start of the
    // frame
    let eight = |parts: &mut Parts| {
        let many = Signature::new(vec![], vec![WasmType::I64; 4]);
        parts.signatures[0] = many.clone();
        parts.signatures[2] = many;
        parts.imports[0].signature = 2;
    };
    let (sig, base) = (2, 0);
    for code in [
        vec![ReturnCallHost { import: 0, base }],
        vec![ReturnCallIndirect { sig, base, index }],
        vec![ReturnCallTable { sig, base, index }, objects(0, 0)],
    ] {
        case("a host's results past the frame", &eight, code, window);
    }
    case(
        "an indirect call without a table",
        &|parts| parts.tables.clear(),
        vec![
            CallIndirect {
                sig: 0,
                base,
                index,
            },
            RETURN,
        ],
        Rule::TableOutOfRange { pc: 0, table: 0 },
    );
    case(
        "an indirect tail call without a table",
        &|parts| parts.tables.clear(),
        vec![ReturnCallIndirect {
            sig: 0,
            base,
            index,
        }],
        Rule::TableOutOfRange { pc: 0, table: 0 },
    );
    // what the first function lacks stands at the start of the second
    let next = |record: Instruction<Reg>| {
        move |parts: &mut Parts| parts.functions[1].code.insert(0, record)
    };
    case(
        "an offset in the next function",
        &next(OFFSET),
        vec![I32LoadLong { dst: 0, base: 0 }],
        Rule::MissingOffset { pc: 0 },
    );
    let [dst, value, len] = [0; 3];
    case(
        "objects in the next function",
        &next(objects(0, 0)),
        vec![TableFill { dst, value, len }],
        Rule::MissingObjects { pc: 0 },
    );
}
