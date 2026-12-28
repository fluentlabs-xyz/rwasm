//! The decoder and its check in a program of a 32-bit machine say what they say here.

use rwasm::v2::{testgen, Module};
use v1_reference::{
    cases::{self, Extent},
    forms::Stage,
    target32::{Guest, Started},
};

/// Room for the largest module of these tests.
const ROOM: usize = 1 << 16;

/// Hands modules to instances of the guest, a new one now and then: what an error is told in stays.
struct Both<'a> {
    guest: &'a Guest,
    started: Started,
    room: u32,
    count: u64,
    different: Vec<String>,
}

impl<'a> Both<'a> {
    fn new(guest: &'a Guest) -> Self {
        let mut started = guest.start();
        Self {
            guest,
            room: started.room(ROOM),
            started,
            count: 0,
            different: Vec::new(),
        }
    }

    /// The verdict on `bytes`, the same on both machines or noted.
    fn verdict(&mut self, bytes: &[u8]) -> Option<String> {
        self.count += 1;
        if self.count.is_multiple_of(1 << 18) {
            self.started = self.guest.start();
            self.room = self.started.room(ROOM);
        }
        assert!(bytes.len() <= ROOM);
        self.started.write(self.room, bytes);
        let there = self.started.verdict(self.room, bytes.len());
        let here = Module::decode(bytes)
            .err()
            .map(|error| format!("{error:?}"));
        if there != here && self.different.len() < 10 {
            let different = format!("{bytes:x?}: there {there:?}, here {here:?}");
            self.different.push(different);
        }
        here
    }

    fn end(self) {
        assert!(self.different.is_empty(), "{}", self.different.join("\n"));
    }
}

fn stage() -> Stage {
    let ret = [0x84, 0, 0, 0];
    Stage {
        metered: true,
        signatures: vec![[0, 0], [2, 1]],
        imports: vec![1],
        globals: 1,
        tables: 1,
        segments: [1, 1],
        functions: vec![(0, 2, vec![[0x02, 0, 1, 0], ret]), (0, 1, vec![ret])],
    }
}

/// A part of what `verdicts` holds against the release, which also knows the largest numbers, and
/// every module that breaks one rule, by the rule's name.
#[test]
fn a_32_bit_machine_gives_the_same_verdicts() {
    let guest = Guest::new();
    let mut both = Both::new(&guest);
    let mut taken = 0;
    for opcode in cases::opcodes() {
        cases::of_opcode(opcode, Extent::Part, |stage| {
            taken += u64::from(both.verdict(&stage.in_v2_form()).is_none());
        });
    }
    cases::of_the_last_function(|stage| {
        both.verdict(&stage.in_v2_form());
    });
    println!("{} cases, {taken} taken", both.count);
    assert!(taken > 1000);
    for broken in testgen::broken() {
        assert!(both.verdict(&broken.bytes).is_some(), "{}", broken.name);
    }
    both.end();
}

/// Lengths of code whose sum, or whose sum in bytes, is a small number again in 32 bits.
#[test]
fn code_lengths_that_pass_32_bits_are_refused() {
    let guest = Guest::new();
    let mut both = Both::new(&guest);
    let stage = stage();
    let whole = stage.in_v2_form();
    assert_eq!(both.verdict(&whole), None);
    let start = stage.before_the_code(&[2, 1]).len();
    let with = |lengths: [u32; 2]| [&stage.before_the_code(&lengths)[..], &whole[start..]].concat();
    assert_eq!(with([2, 1]), whole);
    const HALF: u32 = 1 << 31;
    const BYTES: u32 = 1 << 29;
    for lengths in [
        // the sum is three, as many as there are
        [u32::MAX, 4],
        [4, u32::MAX],
        [HALF + 2, HALF + 1],
        [HALF + 1, HALF + 2],
        // eight times the sum is
        [BYTES + 2, 1],
        [2, BYTES + 1],
        [BYTES / 2 + 2, BYTES / 2 + 1],
        [7 * BYTES + 2, 1],
        [1 << 30, (1 << 30) + 3],
        [u32::MAX, u32::MAX],
    ] {
        let verdict = both.verdict(&with(lengths));
        assert!(verdict.is_some(), "{lengths:?}");
    }
    both.end();
}

/// What names a signature, and what a module can have many of.
#[derive(Clone, Copy, Debug)]
enum Piece {
    Instruction([u16; 4]),
    Function,
    Import,
}

/// The operations that the decoder takes for a module of `count` pieces, each with a signature of
/// `types` params and as many results.
fn work(guest: &Guest, piece: Piece, count: usize, types: u16) -> u64 {
    const REGISTERS: u16 = 1000;
    let ret = [0x84, 0, types, 0];
    let mut stage = Stage {
        metered: false,
        signatures: vec![[types; 2]],
        imports: vec![0],
        globals: 0,
        tables: 1,
        segments: [0, 0],
        functions: vec![(0, REGISTERS, vec![ret])],
    };
    match piece {
        Piece::Instruction(code) => {
            stage.functions[0].2 = vec![code; count];
            stage.functions[0].2.push(ret);
        }
        Piece::Function => stage.functions = vec![stage.functions[0].clone(); count],
        Piece::Import => stage.imports = vec![0; count],
    }
    let bytes = stage.in_v2_form();
    let mut started = guest.start();
    let room = started.room(bytes.len());
    started.write(room, &bytes);
    let (answer, operations) = started.call("verdict", room, bytes.len());
    assert_eq!(answer, 0, "{piece:?}, {types} types");
    operations
}

/// A call takes two bytes of Wasm, and its type can have 1,000 params and 1,000 results: a check
/// that goes through them for each call takes hundreds of times as long for the same bytes.
#[test]
fn the_check_of_a_call_does_not_depend_on_the_number_of_its_types() {
    let guest = Guest::new();
    let pieces = [
        // each with signature, function or import 0 and register 0
        Piece::Instruction([0x86, 0, 0, 0]),
        Piece::Instruction([0x87, 0, 0, 0]),
        Piece::Instruction([0x8e, 0, 0, 0]),
        Piece::Instruction([0x0a, 0, 0, 0]),
        Piece::Instruction([0x0b, 0, 0, 0]),
        Piece::Instruction([0x0c, 0, 0, 0]),
        Piece::Function,
        Piece::Import,
    ];
    let mut slow = Vec::new();
    for piece in pieces {
        // what the signature itself takes is the same for both counts
        let of_1000 = |types| work(&guest, piece, 2000, types) - work(&guest, piece, 1000, types);
        let (few, many) = (of_1000(1), of_1000(1000));
        println!("{piece:?}: {few} and {many} operations for 1000");
        if many > few + few / 10 {
            slow.push(format!("{piece:?}: {few} of one type, {many} of 1000"));
        }
    }
    assert!(slow.is_empty(), "{}", slow.join("\n"));
}

/// Every four bytes of a module as a number that a sum or a product takes past 32 bits.
#[test]
fn no_large_number_in_a_module_wraps() {
    let guest = Guest::new();
    let mut both = Both::new(&guest);
    let mut modules = vec![stage().in_v2_form()];
    // memory, data, tables with entries, schedules
    let wat = r#"(module (import "host" "hash" (func (param i32 i32) (result i32)))
        (import "host" "write" (func (param i32 i64 i32)))
        (memory 1 2) (data (i32.const 3) "abcde") (data "f") (global (mut i64) (i64.const 7))
        (table 3 4 funcref) (elem (i32.const 1) $main) (elem func $main)
        (func $main (export "main") (param i32)))"#;
    let compiled = Module::compile(
        &wat::parse_str(wat).unwrap(),
        "main",
        2,
        99,
        &testgen::host::import_linker(),
        Some(rwasm::v2::FuelConfig {
            bulk_operations: true,
            params_and_locals: true,
            host_schedules: true,
        }),
        rwasm::v2::Source::Included,
    );
    modules.push(compiled.unwrap().module.encode());
    for bytes in modules {
        for at in 0..=bytes.len() - 4 {
            let place = at..at + 4;
            let old = u32::from_le_bytes(bytes[place.clone()].try_into().unwrap());
            let steps = (0..=8).map(|k| old.wrapping_add((1u64 << 32 >> k) as u32));
            let large = (0..8).map(|less| u32::MAX - less);
            for number in steps.chain(large) {
                let mut changed = bytes.clone();
                changed[place.clone()].copy_from_slice(&number.to_le_bytes());
                both.verdict(&changed);
            }
        }
    }
    println!("{} modules", both.count);
    both.end();
}

/// The interpreter of a proved program keeps the memory of an instance that ended for a later one,
/// with the data of its module: whoever ran before, an instance begins with its module's memory.
#[test]
fn a_kept_memory_begins_anew_on_a_32_bit_machine() {
    let data = r#"(memory 1 3) (data (i32.const 8) "abc") (data (i32.const 13002) "ghi")
        (data (i32.const 20470) "jklmnopqrstu") (data (i32.const 20476) "vw") (data $late "xyz")"#;
    let large = format!(
        r#"(memory 12) (data (i32.const 5) "{}")"#,
        "seven b".repeat(100_000)
    );
    let empty = "(memory 2)";
    let mut bytes = Vec::new();
    for (fields, code) in [
        // over the edge of a piece of 4096 bytes, there and in the next one
        (data, "(i64.store (i32.const 4092) (i64.const -1))"),
        (data, "(i32.store8 (i32.const 20471) (i32.const 1))"),
        (
            data,
            "(memory.fill (i32.const 12000) (i32.const 7) (i32.const 9000))",
        ),
        (
            data,
            "(memory.copy (i32.const 40000) (i32.const 0) (i32.const 25000))",
        ),
        (
            data,
            "(memory.init $late (i32.const 65533) (i32.const 0) (i32.const 3))",
        ),
        (
            data,
            "(drop (memory.grow (i32.const 2))) (i32.store (i32.const 65534) (i32.const -1))
             (i32.store (i32.const 196604) (i32.const -1))",
        ),
        (&large, "(i64.store (i32.const 700000) (i64.const -1))"),
        (empty, "(i32.store (i32.const 131068) (i32.const -1))"),
        (empty, ""),
    ] {
        let wat = format!(r#"(module {fields} (func (export "main") {code}))"#);
        let compiled = Module::compile(
            &wat::parse_str(wat).unwrap(),
            "main",
            99,
            99,
            &Default::default(),
            None,
            rwasm::v2::Source::LeftOut,
        );
        let module = compiled.unwrap().module.encode();
        bytes.extend((module.len() as u32).to_le_bytes());
        bytes.extend(module);
    }
    let mut started = Guest::new().start();
    let room = started.room(bytes.len());
    started.write(room, &bytes);
    let (count, _) = started.call("first_memories", room, bytes.len());
    assert_eq!(count, 4 * 9 * 2);
}
