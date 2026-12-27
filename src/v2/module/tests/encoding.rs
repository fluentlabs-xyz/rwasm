//! The bytes of a module.

use super::*;
use crate::v2::testgen::{broken, generate_with_host, Broken};
use tiny_keccak::{Hasher, Keccak};

#[test]
fn the_charges_of_a_module_encode_to_the_documented_bytes() {
    let module = compile_with(
        r#"(module (import "host" "note" (func (param i32 i64)))
            (import "host" "hash" (func (param i32 i32) (result i32)))
            (import "host" "write" (func (param i32 i64 i32)))
            (func (export "main") (param i32) (result i32) local.get 0))"#,
        Some(EVERY_CHARGE),
    );
    let bytes = module.encode();
    let expected: &[u8] = &[
        0xef, 0x52, 0x02, 0x02, 0, // header, metered with bulk operations
        1, 0, 0, 0, 0, 0, 0, 0, // one entry
        4, 0, 0, 0, // four signatures
        2, 0, 0, 0, 0x7f, 0x7e, 2, 0, 1, 0, 0x7f, 0x7f, 0x7f, // `note`, `hash`
        3, 0, 0, 0, 0x7f, 0x7e, 0x7f, 1, 0, 1, 0, 0x7f, 0x7f, // `write`, `main`
        3, 0, 0, 0, // three imports
        0x03, 0x02, 0, 0, 0, 0, 3, 0, 0, 0, // `note`: three param words
        1, 7, 0, 0, 0, // a constant
        0x04, 0x03, 0, 0, 1, 0, 2, 0, 0, 0, // `hash`: two
        2, 1, 0, 2, 0, 0, 0, 3, 0, 0, 0, // linear in word 1
        0x05, 0x04, 0, 0, 2, 0, 4, 0, 0, 0, // `write`: four
        3, 3, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, // quadratic in word 3
        1, 0, 0, 0, 3, 0, 0, 0, 2, 0, // one function
        2, 0, 0, 0, // two instructions
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // no pages, limit 0, no data
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // no cells, tables or segments
        0, 0, // up to a multiple of four
        0x07, 0, 0, 0, 3, 0, 0, 0, // Fuel 3
        0x84, 0, 0, 0, 1, 0, 0, 0, // Return r0, 1
        0, 0, 0, 0, // no source
    ];
    assert_eq!(bytes, expected);
    let mut metering = bytes.clone();
    metering[3] = 3;
    assert_eq!(decode_error(&metering), DecodeError::UnknownMetering(3));
    let mut schedule = bytes;
    // the kind of `note`'s
    schedule[57] = 4;
    assert_eq!(decode_error(&schedule), DecodeError::UnknownSchedule(4));
}

#[test]
fn branches_encode_to_the_documented_records() {
    let code = vec![
        BrEqz { cond: 1, target: 1 },
        BrNez { cond: 1, target: 2 },
        BrLtSImm {
            lhs: 1,
            rhs: -1,
            target: 3,
        },
        Br { target: 0 },
    ];
    let module = Module::from_parts(&parts(0, 0, 4, code)).unwrap();
    let expected: &[u8] = &[
        0x81, 0, 4, 0, 1, 0, 0, 0, // BrEqz r1, 1
        0x82, 0, 4, 0, 2, 0, 0, 0, // BrNez r1, 2
        0x72, 0, 4, 0, 0xff, 0xff, 3, 0, // BrLtSImm r1, -1, 3
        0x80, 0, 0, 0, 0, 0, 0, 0, // Br 0
    ];
    let mut bytes = module.encode();
    let at = bytes
        .windows(expected.len())
        .position(|window| window == expected);
    let at = at.unwrap_or_else(|| panic!("{bytes:02x?}"));
    assert_eq!(Module::decode(&bytes).unwrap(), module);
    // a target has 32 bits, those of the compare-branches 16
    bytes[at + 6] = 1;
    let target = 0x1_0001;
    let rule = FunctionRule::TargetOutOfRange { pc: 0, target };
    assert_eq!(broken_rule(&bytes), rule);
}

/// The rule that the first function of the module in `bytes` breaks.
fn broken_rule(bytes: &[u8]) -> FunctionRule {
    match Module::decode(bytes) {
        Err(Error::Check(CheckError::Function { function: 0, rule })) => rule,
        other => panic!("expected a broken rule, got {other:?}"),
    }
}

#[test]
fn tail_calls_encode_to_the_documented_records() {
    let module = compile(
        r#"(module (import "host" "hash" (func $hash (param i32 i32) (result i32)))
          (table 1 funcref)
          (func $direct (param i32) (result i32) local.get 0 local.get 0 return_call $host)
          (func $host (param i32 i32) (result i32) local.get 0 local.get 1 return_call $hash)
          (func (export "main") (param i32) (result i32)
            local.get 0 local.get 0 return_call_indirect (param i32) (result i32)))"#,
    );
    let tail = |function: usize| {
        let code = module.code(&module.functions()[function]);
        code.last().unwrap().numbered()
    };
    assert_eq!(tail(0), ReturnCall { func: 1, base: 1 });
    assert_eq!(tail(1), ReturnCallHost { import: 0, base: 2 });
    assert_eq!(
        tail(2),
        ReturnCallIndirect {
            sig: 1,
            base: 1,
            index: 0
        }
    );
    let bytes = module.encode();
    for record in [
        [0x0a, 0, 4, 0, 1, 0, 0, 0],
        [0x0c, 0, 8, 0, 0, 0, 0, 0],
        [0x0b, 0, 1, 0, 4, 0, 0, 0],
    ] {
        assert!(bytes.windows(8).any(|window| window == record));
    }
    assert_eq!(Module::decode(&bytes).unwrap(), module);
}

#[test]
fn a_small_module_encodes_to_the_documented_bytes() {
    let expected: &[u8] = &[
        0xef, 0x52, 0x02, // magic, version 2
        0, 0, // not metered, can be instantiated
        1, 0, 0, 0, 0, 0, 0, 0, // one entry
        1, 0, 0, 0, // one signature
        1, 0, 1, 0, 0x7f, 0x7f, // one param and one result, both i32
        0, 0, 0, 0, // no imports
        1, 0, 0, 0, // one function
        0, 0, 0, 0, 3, 0, // signature, locals, registers
        2, 0, 0, 0, // two instructions
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // no pages, limit 0, no data
        0, 0, 0, 0, // no global cells
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // no tables, no segments of either kind
        0, 0, 0, // up to a multiple of four
        0x40, 0, 4, 0, 0, 0, 1, 0, // I32AddImm r1, r0, 1
        0x84, 0, 4, 0, 1, 0, 0, 0, // Return r1, 1
        0, 0, 0, 0, // no source
    ];
    assert_eq!(small().encode(), expected);
}

#[test]
fn every_part_of_a_module_encodes_to_the_documented_bytes() {
    let module = compile(
        r#"(module (import "host" "mix" (func $mix (param i64 i32 i64) (result i64)))
            (memory 1 2) (data (i32.const 3) "ab")
            (global (mut i64) (i64.const 0x200000001)) (table 2 funcref) (elem (i32.const 1) $f)
            (func $f (export "main") (param i64) (local i32)
              local.get 1 local.get 0 i64.store offset=0x12345
              local.get 1 local.get 1 local.get 1 memory.fill
              local.get 0 i32.const 4 local.get 0 call $mix drop))"#,
    );
    let expected: &[u8] = &[
        0xef, 0x52, 0x02, 0, 0, // header, not metered, can be instantiated
        1, 0, 0, 0, 0, 0, 0, 0, // one entry
        2, 0, 0, 0, // two signatures
        3, 0, 1, 0, 0x7e, 0x7f, 0x7e, 0x7e, // i64, i32 and i64 params, an i64 result
        1, 0, 0, 0, 0x7e, // an i64 param
        1, 0, 0, 0, 0x08, 0x07, 0, 0, 0,
        0, // one import: the host's 0x708 of the first signature
        0, 0, 0, 0, 0, // free of charge
        1, 0, 0, 0, 1, 0, 1, 0, 8,
        0, // one function of the second one, one local, eight registers
        8, 0, 0, 0, // eight instructions
        1, 0, 0, 0, 2, 0, 0, 0, // one page, limit 2
        1, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, b'a', b'b', // one segment at 3
        2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, // two global cells
        1, 0, 0, 0, 0, 4, 0, 0, // one table of up to 1024 entries
        2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0,
        0, // null and `$f`, the second of the imports and functions
        1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0,
        0, // an element segment that declares one entry and is dropped
        1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, // a data segment of two bytes, dropped too
        0, 0, 0, // up to a multiple of four
        0x33, 1, 0, 0, 8, 0, 0, 0, // I64StoreLong r0, r2
        0x06, 0, 0, 0, 0x45, 0x23, 1, 0, // Offset 0x12345
        0x8d, 0, 8, 0, 8, 0, 8, 0, // MemoryFill r2, r2, r2
        0x04, 0, 12, 0, 0, 0, 0, 0, // Move64 r3, r0
        0x01, 0, 20, 0, 4, 0, 0, 0, // Const r5, 4
        0x04, 0, 24, 0, 0, 0, 0, 0, // Move64 r6, r0
        0x8e, 0, 12, 0, 0, 0, 0, 0, // CallHost import 0, r3
        0x84, 0, 12, 0, 0, 0, 0, 0, // Return r3, 0
        0, 0, 0, 0, // no source
    ];
    assert_eq!(module.encode(), expected);
    assert_eq!(Module::decode(expected).unwrap(), module);
}

fn decode_error(bytes: &[u8]) -> DecodeError {
    match Module::decode(bytes) {
        Err(Error::Decode(err)) => err,
        other => panic!("expected a decode error, got {other:?}"),
    }
}

/// Where the first record of [`small`] starts in its encoding.
const RECORDS: usize = 72;

/// The bytes of [`small`] with the `field`-th `u16` of its `record`-th record replaced.
fn patched(record: usize, field: usize, value: u16) -> Vec<u8> {
    let mut bytes = small().encode();
    let at = RECORDS + 8 * record + 2 * field;
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    bytes
}

#[test]
fn decoding_rejects_malformed_bytes() {
    let bytes = small().encode();
    let mut magic = bytes.clone();
    magic[1] = 0x53;
    assert_eq!(decode_error(&magic), DecodeError::MagicMismatch);
    for version in [0x01, 0x03] {
        let mut other = bytes.clone();
        other[2] = version;
        assert_eq!(decode_error(&other), DecodeError::StackForm(version));
    }
    let mut later = bytes.clone();
    later[2] = 0x04;
    assert_eq!(decode_error(&later), DecodeError::UnsupportedVersion(4));
    for len in 0..bytes.len() {
        assert_eq!(decode_error(&bytes[..len]), DecodeError::UnexpectedEnd);
    }
    let mut instantiation = bytes.clone();
    instantiation[4] = 3;
    assert_eq!(
        decode_error(&instantiation),
        DecodeError::UnknownInstantiation(3)
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(decode_error(&trailing), DecodeError::TrailingBytes);
    for at in RECORDS - 3..RECORDS {
        let mut padding = bytes.clone();
        padding[at] = 1;
        assert_eq!(decode_error(&padding), DecodeError::NonzeroPadding);
    }
    // the result type of the only signature
    for (byte, ty) in [(0x7d, WasmType::F32), (0x7f, WasmType::I32)] {
        let mut typed = bytes.clone();
        typed[22] = byte;
        let module = Module::decode(&typed).unwrap();
        assert_eq!(module.signatures()[0].results(), [ty]);
        assert_eq!(module.encode(), typed);
    }
    let mut vector = bytes.clone();
    vector[22] = 0x7b;
    assert_eq!(decode_error(&vector), DecodeError::UnknownValueType(0x7b));
    // a signature count no input of this size holds
    let mut count = bytes;
    count[13..17].fill(0xff);
    assert_eq!(decode_error(&count), DecodeError::UnexpectedEnd);
}

#[test]
fn decoding_runs_the_module_check() {
    // `I32AddImm`'s destination r9 in a three-register frame
    let rule = broken_rule(&patched(0, 1, 36));
    assert_eq!(rule, FunctionRule::RegisterOutOfRange { pc: 0, reg: 9 });
}

#[test]
fn v1_refuses_a_v2_binary() {
    let result = RwasmModule::new_checked(&small().encode());
    assert!(
        matches!(
            result,
            Err(bincode::error::DecodeError::Other(
                "rwasm: not supported version"
            ))
        ),
        "{result:?}"
    );
}

/// The largest code lengths: neither their sum nor it times eight may wrap, also on a 32-bit
/// machine.
#[test]
fn code_lengths_beyond_the_bytes_end_the_decoding() {
    let bytes = compile(
        r#"(module (func (export "main")) (func) (func) (func) (func) (func) (func) (func) (func))"#,
    )
    .encode();
    let functions = 9;
    // behind the head, one entry, one signature and no import
    let heads = 5 + 8 + 4 + 4 + 4 + 4;
    let lengths = |lens: &[u32]| {
        let mut bytes = bytes.clone();
        for (function, len) in lens.iter().enumerate() {
            bytes[heads + 10 * function + 6..][..4].copy_from_slice(&len.to_le_bytes());
        }
        Module::decode(&bytes).map_err(|error| match error {
            Error::Decode(error) => error,
            other => panic!("{other:?}"),
        })
    };
    assert!(lengths(&[1; 9]).is_ok());
    let end = Err(DecodeError::UnexpectedEnd);
    for lens in [
        [2, 1, 1, 1, 1, 1, 1, 1, 1],
        // nine more than 2^32
        [u32::MAX, 3, 1, 1, 1, 1, 1, 1, 1],
        // nine more than 2^29, which is 2^32 bytes
        [(1 << 29) + 1, 1, 1, 1, 1, 1, 1, 1, 1],
        [u32::MAX; 9],
    ] {
        assert_eq!(lens.len(), functions);
        assert_eq!(lengths(&lens), end, "{lens:?}");
    }
}

/// The code is copied from wherever it lies.
#[test]
fn a_module_decodes_at_every_address() {
    let module = small();
    let bytes = module.encode();
    for before in 0..8 {
        let moved = [&vec![0xaa; before], &bytes[..]].concat();
        assert_eq!(Module::decode(&moved[before..]).unwrap(), module);
    }
}

#[test]
fn a_module_with_its_source_is_the_same_but_for_that() {
    let wasm =
        wat::parse_str(r#"(module (func (export "main") nop) (@custom "input" "abc"))"#).unwrap();
    let compile = |source| {
        Module::compile(
            &wasm,
            "main",
            1024,
            N_DEFAULT_MAX_CODE_LEN,
            &host::import_linker(),
            None,
            source,
        )
        .unwrap()
    };
    let without = compile(Source::LeftOut);
    let with = compile(Source::Included);
    assert_eq!(without.module.source(), None);
    assert_eq!(with.module.source(), Some(&wasm[..]));
    assert_eq!(with.constructor_params, without.constructor_params);
    let bare = without.module.encode();
    let end = bare.len() - 4;
    assert_eq!(bare[end..], [0; 4]);
    let len = (wasm.len() as u32).to_le_bytes();
    let expected = [&bare[..end], &len, &wasm].concat();
    assert_eq!(with.module.encode(), expected);
    assert_eq!(Module::decode(&expected).unwrap(), with.module);
}

/// A module with every part, and small ones that have every instruction between them.
fn samples() -> Vec<Vec<u8>> {
    let parts = compile_with(
        r#"(module (import "host" "note" (func $note (param i32 i64)))
            (import "host" "hash" (func (param i32 i32) (result i32)))
            (import "host" "write" (func (param i32 i64 i32)))
            (memory 1 2) (data (i32.const 3) "ab") (data $passive "c")
            (global (mut i64) (i64.const 7)) (table 2 funcref) (elem (i32.const 1) $main)
            (elem $elements func $main)
            (func $main (export "main") (param i32)
              local.get 0 i64.const 5 call $note))"#,
        Some(EVERY_CHARGE),
    );
    let mut samples = vec![parts.encode()];
    for part in records::every_instruction().chunks(24) {
        // what the jumps of the instructions meet
        let start = [Return { base: 0, count: 0 }; 2];
        let code = start.iter().chain(part.iter().flatten()).copied();
        let module = Module::from_parts(&records::with(code.collect()));
        samples.push(module.unwrap().encode());
    }
    samples
}

/// What a module's bytes decode to encodes to them: nothing in them can change without a trace.
fn has_one_encoding(bytes: &[u8]) {
    if let Ok(module) = Module::decode(bytes) {
        assert!(module.encode() == bytes, "{module:?}");
    }
}

#[test]
fn every_changed_byte_of_a_module_is_refused_or_kept() {
    for bytes in samples() {
        for at in 0..bytes.len() {
            let mut changed = bytes.clone();
            for byte in 0..=u8::MAX {
                changed[at] = byte;
                has_one_encoding(&changed);
            }
        }
    }
}

/// As a stored contract: random bytes of a large module.
#[test]
fn a_changed_byte_of_a_large_module_is_refused_or_kept() {
    let wasm = include_bytes!("../../../../tests/assets/panic-stack-ub.wasm");
    let module = Module::compile(
        wasm,
        crate::v2::Entry::AnyOf(&["main", "deploy"]),
        1024,
        N_DEFAULT_MAX_CODE_LEN,
        &host::linker_of(wasm),
        Some(EVERY_CHARGE),
        Source::LeftOut,
    )
    .unwrap()
    .module;
    let mut bytes = module.encode();
    let mut random = StdRng::seed_from_u64(1);
    for _ in 0..3000 {
        let at = random.random_range(0..bytes.len());
        let byte = core::mem::replace(&mut bytes[at], random.random());
        has_one_encoding(&bytes);
        bytes[at] = byte;
    }
}

/// A module that differs for the same Wasm is another output of the compiler, and the version byte
/// names that: whoever changes the hash of the output alone raises [`RWASM_VERSION_V2`] to the next
/// free number. Other programs in the corpus change that of the programs too, and are no reason to.
#[test]
fn the_version_names_the_output_of_the_compiler() {
    let (mut programs, mut output) = (Keccak::v256(), Keccak::v256());
    let modules = corpus::cases().into_iter().chain(corpus::host_cases());
    let modules = modules.map(|case| case.wat);
    for wat in modules.chain((0..200).map(|seed| generate_with_host(seed).wat)) {
        programs.update(wat.as_bytes());
        for fuel in [None, Some(FuelConfig::default()), Some(EVERY_CHARGE)] {
            output.update(&compile_with(&wat, fuel).encode());
        }
    }
    let hex = |hash: Keccak| {
        let mut bytes = [0; 32];
        hash.finalize(&mut bytes);
        let hex = bytes.iter().map(|byte| format!("{byte:02x}"));
        hex.collect::<String>()
    };
    assert_eq!(
        hex(programs),
        "c71a8a81b3810927cff07875435748e3f54f9f577de1f9644a4055fb83dc7c26"
    );
    assert_eq!(
        (RWASM_VERSION_V2, &hex(output)[..]),
        (
            0x02,
            "4e3892024f4e50d3fe93d6d6fdbd4f5ae099a3462371d68fc252134e899ec2a7"
        )
    );
}

/// One module for each rule, and the error names it.
#[test]
fn a_module_that_breaks_a_rule_is_refused_by_its_name() {
    let mut wrong = vec![];
    for Broken { name, bytes, rule } in broken() {
        let found = match Module::decode(&bytes) {
            Err(Error::Check(CheckError::Function { function: 0, rule })) => Ok(rule),
            Err(other) => Err(format!("{other:?}")),
            Ok(_) => Err("a module".into()),
        };
        if found != Ok(rule) {
            wrong.push(format!("{name}: {rule:?}, and it is {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
