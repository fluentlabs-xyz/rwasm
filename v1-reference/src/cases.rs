//! Pieces of code, most of them damaged in one record: each field of each operation on both sides
//! of every bound, before each kind of record that may or may not belong to it.

use crate::forms::{places, Record, Stage};
use rwasm::v2::MAX_CHARGE;

/// The registers of the function under test.
const REGISTERS: u16 = 6;
/// As many as no other thing that an operation can name, so that no bound is taken for another.
const TABLES: u32 = 2;
const ELEMENTS: u32 = 3;
const DATA: u32 = 4;
const GLOBALS: u32 = 5;

const BR: u16 = 0x80;
const BR_NEZ: u16 = 0x82;
const BR_TABLE: u16 = 0x83;
const OFFSET: u16 = 0x06;
const OBJECTS: u16 = 0x0d;
const LOAD_LONG: u16 = 0x110;
const MEMORY_INIT: u16 = 0x148;

const RETURN: Record = [0x84, 0, 0, 0];

/// How many cases to make.
#[derive(Clone, Copy, PartialEq)]
pub enum Extent {
    Whole,
    /// A part that every bound still has a case on each side in.
    Part,
}

/// The opcodes that a module can have.
pub fn opcodes() -> impl Iterator<Item = u16> {
    [
        0x01..=0x07,
        0x0a..=0x15,
        0x20..=0x38,
        0x40..=0x58,
        0x60..=0x69,
        0x70..=0x79,
        0x80..=0x8e,
        0x90..=0x98,
        0xa0..=0xb8,
        0xc0..=0xd8,
        0x100..=0x10b,
        0x110..=0x11b,
        0x120..=0x126,
        0x130..=0x136,
        0x140..=0x14d,
    ]
    .into_iter()
    .flatten()
}

/// The modules around the code: one that has everything, one that has nothing.
fn stages() -> [Stage; 2] {
    let signatures = vec![[0, 0], [2, 1], [0, 2], [7, 0], [0, 7], [6, 1], [1, 6]];
    let imports = vec![1, 0, 4];
    let whole = Stage {
        metered: true,
        signatures,
        imports,
        globals: GLOBALS,
        tables: TABLES,
        segments: [ELEMENTS, DATA],
        functions: vec![],
    };
    let bare = Stage {
        metered: false,
        imports: vec![],
        globals: 0,
        tables: 0,
        segments: [0, 0],
        ..whole.clone()
    };
    [whole, bare]
}

/// What stands behind the record under test, which is the first of its function.
fn tails(extent: Extent) -> Vec<Vec<Record>> {
    let objects = |table, source| [OBJECTS, table, source, 0];
    let long_and_objects = vec![
        [LOAD_LONG, 0, 0, 0],
        [OFFSET, 0, 1, 0],
        [MEMORY_INIT, 0, 0, 0],
        objects(0, 0),
        RETURN,
    ];
    let mut tails = vec![
        vec![],
        vec![RETURN],
        vec![[OFFSET, 0, 0, 0], RETURN],
        vec![[OFFSET, 0, 0, 0]],
        vec![objects(0, 0), RETURN],
        vec![objects(0, 0)],
        // both kinds of a record that is an operation's own, for a jump to land on
        long_and_objects,
        // entries of a table of jumps: two, one, one of three
        vec![[BR, 0, 1, 0], [BR, 0, 0, 0]],
        vec![[BR, 0, 0, 0], RETURN],
        vec![[BR, 0, 0, 0], [BR_NEZ, 0, 0, 0], [BR, 0, 0, 0]],
        vec![[BR, 0, 9, 0], [BR, 0, 0, 0]],
    ];
    let bounds = [TABLES, ELEMENTS, DATA];
    for table in [0, TABLES - 1, TABLES, TABLES + 1] {
        for bound in bounds {
            for source in [bound - 1, bound] {
                tails.push(vec![objects(table as u16, source as u16), RETURN]);
            }
        }
    }
    if extent == Extent::Whole {
        tails.extend([
            vec![[OFFSET, 1, 0, 0], RETURN],
            vec![[OFFSET, 0, 0xffff, 0xffff], RETURN],
            vec![[OBJECTS, 0, 0, 1], RETURN],
            vec![[OBJECTS, 0xffff, 0, 0], RETURN],
            vec![[OBJECTS, 0, 0, 0], [OBJECTS, 0, 0, 0], RETURN],
            vec![[OFFSET, 0, 0, 0], [OFFSET, 0, 0, 0], RETURN],
            vec![[0x01, 0, 7, 0], RETURN],
            vec![[0x85, 0, 0, 0]],
            vec![[BR, 1, 0, 0], RETURN],
        ]);
    }
    tails
}

/// What the function behind the one under test begins with.
fn second_functions() -> [Vec<Record>; 3] {
    [
        vec![[BR, 0, 0, 0]],
        vec![[OFFSET, 0, 0, 0], RETURN],
        vec![[OBJECTS, 0, 0, 0], RETURN],
    ]
}

/// The values of each field of `opcode` that is no part of a larger number, and those of the last
/// two as one.
fn fields(opcode: u16, extent: Extent) -> Vec<[u16; 3]> {
    let (registers, numbers): (&[u16], &[u16]) = match extent {
        Extent::Whole => (
            &[0, 2, 3, 4, 5, 6, 7, 16383],
            &[0, 1, 2, 3, 4, 5, 6, 7, 0x100, 0xffff],
        ),
        Extent::Part => (&[0, 4, 6], &[0, 1, 5, 0xffff]),
    };
    let of = |field: usize| match places(opcode)[field] {
        true => registers,
        false => numbers,
    };
    let mut all = Vec::new();
    for &a in of(0) {
        for &b in of(1) {
            all.extend(of(2).iter().map(|&c| [a, b, c]));
        }
    }
    let [_, second, third] = places(opcode);
    if second || third {
        return all;
    }
    // the largest numbers, and those whose sum with a place, or whose product with the size of a
    // record, passes 32 bits and is a small one again
    for number in [
        MAX_CHARGE - 1,
        MAX_CHARGE,
        MAX_CHARGE + 1,
        u32::MAX,
        u32::MAX - 1,
        u32::MAX - 2,
        1 << 29,
        (1 << 29) + 1,
        (1 << 29) + 2,
        (1 << 30) + 1,
        (1 << 31) + 1,
    ] {
        for a in [0, 1] {
            all.push([a, number as u16, (number >> 16) as u16]);
        }
    }
    all
}

/// The kinds of functions that tell the results apart: of none, and of one.
fn signatures(opcode: u16) -> &'static [u16] {
    match opcode {
        // a return, and the calls in tail position
        0x84 | 0x0a..=0x0c | 0x0f => &[0, 1],
        _ => &[0],
    }
}

/// Every case of `opcode`.
pub fn of_opcode(opcode: u16, extent: Extent, mut case: impl FnMut(&Stage)) {
    let tails = tails(extent);
    let [first, others @ ..] = second_functions();
    for mut stage in stages() {
        for &signature in signatures(opcode) {
            let function = (signature, REGISTERS, vec![]);
            stage.functions = vec![function, (0, 1, first.clone())];
            for [a, b, c] in fields(opcode, extent) {
                for tail in &tails {
                    let code = &mut stage.functions[0].2;
                    code.clear();
                    code.push([opcode, a, b, c]);
                    code.extend(tail);
                    // where the function may end too early, by all that could make up for it
                    if tail.last().is_none_or(|last| *last != RETURN) {
                        for second in &others {
                            stage.functions[1].2.clone_from(second);
                            case(&stage);
                        }
                        stage.functions[1].2.clone_from(&first);
                    }
                    case(&stage);
                }
            }
        }
    }
}

/// A table of jumps in the last function of all, which a number of entries can lead out of the
/// code.
pub fn of_the_last_function(mut case: impl FnMut(&Stage)) {
    let [mut stage, _] = stages();
    for len in [
        1u32,
        2,
        3,
        u32::MAX,
        u32::MAX - 1,
        1 << 29,
        (1 << 29) + 1,
        1 << 31,
    ] {
        let table = [BR_TABLE, 0, len as u16, (len >> 16) as u16];
        let code = vec![table, [BR, 0, 0, 0], [BR, 0, 0, 0]];
        stage.functions = vec![(0, 1, vec![RETURN]), (0, 1, code)];
        case(&stage);
    }
}

/// An opcode that no operation has, with a few values in its fields.
pub fn of_no_opcode(opcode: u16, mut case: impl FnMut(&Stage)) {
    let [mut stage, _] = stages();
    for [a, b, c] in [[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1], [0xffff; 3]] {
        stage.functions = vec![(0, REGISTERS, vec![[opcode, a, b, c], RETURN])];
        case(&stage);
    }
}
