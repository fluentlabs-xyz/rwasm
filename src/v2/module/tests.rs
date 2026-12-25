use super::*;
use crate::{
    v2::{
        instruction::for_each_instruction_family,
        testgen::{corpus, host},
        CheckError, DecodeError, FunctionRule,
        Instruction::{self, *},
        ValueType,
    },
    RwasmModule, TrapCode, N_DEFAULT_MAX_CODE_LEN,
};
use alloc::vec;

mod tables;

fn compile(wat: &str) -> Module {
    compile_with(wat, None)
}

fn compile_with(wat: &str, fuel: Option<FuelConfig>) -> Module {
    compile_as(wat, fuel, Care::Plain)
}

fn compile_as(wat: &str, fuel: Option<FuelConfig>, care: Care) -> Module {
    let wasm = wat::parse_str(wat).unwrap();
    Module::compile(
        &wasm,
        "main",
        1024,
        N_DEFAULT_MAX_CODE_LEN,
        &host::import_linker(),
        fuel,
        care,
    )
    .unwrap()
}

fn small() -> Module {
    compile(
        r#"(module (func (export "main") (param i32) (result i32)
            local.get 0 i32.const 1 i32.add))"#,
    )
}

#[test]
fn every_corpus_module_round_trips() {
    for case in corpus::cases().into_iter().chain(corpus::host_cases()) {
        for fuel in [None, Some(FuelConfig::default()), Some(EVERY_CHARGE)] {
            for care in [Care::Plain, Care::Careful] {
                let module = compile_as(&case.wat, fuel, care);
                assert_eq!(
                    Module::decode(&module.encode()).unwrap(),
                    module,
                    "{}",
                    case.name
                );
            }
        }
    }
}

const EVERY_CHARGE: FuelConfig = FuelConfig {
    bulk_operations: true,
    params_and_locals: true,
    host_schedules: true,
};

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
        0xef, 0x52, 0x02, 0x02, 0, 0, // header, metered with bulk operations
        1, 0, 0, 0, 0, 0, 0, 0, // one entry
        4, 0, 0, 0, // four signatures
        2, 0, 0, 0, 0x7f, 0x7e, 2, 0, 1, 0, 0x7f, 0x7f, 0x7f, // `note`, `hash`
        3, 0, 0, 0, 0x7f, 0x7e, 0x7f, 1, 0, 1, 0, 0x7f, 0x7f, // `write`, `main`
        3, 0, 0, 0, // three imports
        0x03, 0x02, 0, 0, 0, 0, 3, 0, 0, 0, 3, 0, // `note`: three param words, three slots
        1, 7, 0, 0, 0, // a constant
        0x04, 0x03, 0, 0, 1, 0, 2, 0, 0, 0, 4, 0, // `hash`: two, and two more slots
        2, 1, 0, 2, 0, 0, 0, 3, 0, 0, 0, // linear in word 1
        0x05, 0x04, 0, 0, 2, 0, 4, 0, 0, 0, 8, 0, // `write`: four, and four more
        3, 3, 0, 3, 0, 0, 0, 4, 0, 0, 0, 5, 0, 0, 0, // quadratic in word 3
        1, 0, 0, 0, 3, 0, 0, 0, 2, 0, // one function
        2, 0, 0, 0, 0, 0, // two slots, no helpers
        2, 0, 0, 0, // two instructions
        0x07, 0, 0, 0, 3, 0, 0, 0, // Fuel 3
        0x84, 0, 0, 0, 1, 0, 0, 0, // Return r0, 1
    ];
    assert_eq!(&bytes[..expected.len()], expected);
    let mut metering = bytes.clone();
    metering[3] = 3;
    assert_eq!(decode_error(&metering), DecodeError::UnknownMetering(3));
    let mut schedule = bytes;
    // the kind of `note`'s
    schedule[60] = 4;
    assert_eq!(decode_error(&schedule), DecodeError::UnknownSchedule(4));
}

#[test]
fn branches_and_tests_for_helpers_encode_to_the_documented_records() {
    let helpers = Helpers {
        calls: 2,
        slots: 0x103,
    };
    let code = vec![
        BrEqz { cond: 1, target: 3 },
        HelperRoom {
            calls: 1,
            slots: 0x102,
        },
        DivSRoom {
            lhs: 1,
            rhs: 2,
            slots: 0x103,
        },
        BrNez { cond: 1, target: 4 },
        BrLtSImm {
            lhs: 1,
            rhs: -1,
            target: 5,
        },
        Br { target: 0 },
    ];
    let mut parts = parts(0, 0, 4, code);
    parts.care = Care::Careful;
    parts.functions[0].helpers = helpers;
    let module = Module::from_parts(parts).unwrap();
    let expected: &[u8] = &[
        0x81, 0, 1, 0, 3, 0, 0, 0, // BrEqz r1, 3
        0x08, 0, 1, 0, 2, 1, 0, 0, // HelperRoom 1, 0x102
        0x09, 0, 1, 0, 2, 0, 3, 1, // DivSRoom r1, r2, 0x103
        0x82, 0, 1, 0, 4, 0, 0, 0, // BrNez r1, 4
        0x72, 0, 1, 0, 0xff, 0xff, 5, 0, // BrLtSImm r1, -1, 5
        0x80, 0, 0, 0, 0, 0, 0, 0, // Br 0
    ];
    let bytes = module.encode();
    let at = bytes
        .windows(expected.len())
        .position(|window| window == expected);
    let at = at.unwrap_or_else(|| panic!("{bytes:02x?}"));
    assert_eq!(Module::decode(&bytes).unwrap(), module);
    // a target has 32 bits, those of the compare-branches 16
    let mut far = bytes.clone();
    far[at + 6] = 1;
    let rule = |bytes: &[u8]| match Module::decode(bytes) {
        Err(Error::Check(CheckError::Function { function: 0, rule })) => rule,
        other => panic!("expected a broken rule, got {other:?}"),
    };
    let target = 0x1_0003;
    assert_eq!(rule(&far), FunctionRule::TargetOutOfRange { pc: 0, target });
    let mut plain = bytes;
    plain[4] = 0;
    assert_eq!(rule(&plain), FunctionRule::Helper { pc: 1 });
}

/// The branches on both stacks' ends rest on what a function says of its helpers.
#[test]
fn the_check_rejects_a_test_for_a_helper_past_what_the_function_says() {
    let helpers = Helpers { calls: 1, slots: 9 };
    let careful = |instruction| {
        let mut parts = parts(0, 0, 4, vec![instruction, RETURN_NOTHING]);
        parts.care = Care::Careful;
        parts.functions[0].helpers = helpers;
        parts
    };
    let room = |calls, slots| HelperRoom { calls, slots };
    let div = |slots| DivSRoom {
        lhs: 0,
        rhs: 2,
        slots,
    };
    assert!(Module::from_parts(careful(room(1, 9))).is_ok());
    for past in [room(2, 9), room(1, 10), div(9)] {
        assert_eq!(rule(careful(past)), FunctionRule::Helper { pc: 0 });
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
    let tail = |function: usize| *module.functions()[function].code().last().unwrap();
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
        [0x0a, 0, 1, 0, 1, 0, 0, 0],
        [0x0c, 0, 2, 0, 0, 0, 0, 0],
        [0x0b, 0, 1, 0, 1, 0, 0, 0],
    ] {
        assert!(bytes.windows(8).any(|window| window == record));
    }
    assert_eq!(Module::decode(&bytes).unwrap(), module);
}

/// The caller of a function gets the results of the callee its tail call names, and a host's are
/// written over the start of the frame.
#[test]
fn the_check_bounds_a_tail_call() {
    let function = |results, registers, code| Body {
        code,
        ..parts(0, results, registers, vec![]).functions.remove(0)
    };
    let check = |params: usize, results: usize, code: Instruction| {
        let types = |count| vec![WasmType::I32; count];
        let mut parts = parts(0, 1, 3, vec![]);
        parts.functions = vec![function(1, 3, vec![code])];
        parts.tables.push(Table::default());
        parts
            .signatures
            .push(Signature::new(types(params), types(results)));
        parts.imports.push(Import {
            id: 1,
            signature: 1,
            params_cost: 0,
            schedule: HostSchedule::None,
            room: 0,
        });
        match Module::from_parts(parts) {
            Err(CheckError::Function { rule, .. }) => Some(rule),
            Ok(_) => None,
            Err(other) => panic!("{other:?}"),
        }
    };
    let indirect = |base| ReturnCallIndirect {
        sig: 1,
        base,
        index: 0,
    };
    let host = |base| ReturnCallHost { import: 0, base };
    for call in [indirect, host] {
        assert_eq!(check(2, 1, call(1)), None);
        let outside = Some(FunctionRule::CallOutOfRange { pc: 0 });
        assert_eq!(check(2, 1, call(2)), outside);
        let count = Some(FunctionRule::ReturnCount { pc: 0, count: 0 });
        assert_eq!(check(2, 0, call(1)), count);
    }
    let own = ReturnCall { func: 0, base: 3 };
    assert_eq!(check(0, 1, own), None);
    let missing = Some(FunctionRule::CalleeOutOfRange { pc: 0, func: 1 });
    assert_eq!(check(0, 1, ReturnCall { func: 1, base: 0 }), missing);
}

#[test]
fn a_small_module_encodes_to_the_documented_bytes() {
    let expected: &[u8] = &[
        0xef, 0x52, 0x02, // magic, version 2
        0, 0, 0, // not metered, plain, can be instantiated
        1, 0, 0, 0, 0, 0, 0, 0, // one entry
        1, 0, 0, 0, // one signature
        1, 0, 1, 0, 0x7f, 0x7f, // one param and one result, both i32
        0, 0, 0, 0, // no imports
        1, 0, 0, 0, // one function
        0, 0, 0, 0, 3, 0, // signature, locals, registers
        3, 0, 0, 0, 0, 0, // room, no helpers
        2, 0, 0, 0, // two instructions
        0x40, 0, 1, 0, 0, 0, 1, 0, // I32AddImm r1, r0, 1
        0x84, 0, 1, 0, 1, 0, 0, 0, // Return r1, 1
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // no pages, limit 0, no data
        0, 0, 0, 0, // no global cells
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // no tables, no segments of either kind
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
        0xef, 0x52, 0x02, 0, 0, 0, // header, not metered, plain, can be instantiated
        1, 0, 0, 0, 0, 0, 0, 0, // one entry
        2, 0, 0, 0, // two signatures
        3, 0, 1, 0, 0x7e, 0x7f, 0x7e, 0x7e, // i64, i32 and i64 params, an i64 result
        1, 0, 0, 0, 0x7e, // an i64 param
        1, 0, 0, 0, 0x08, 0x07, 0, 0, 0,
        0, // one import: the host's 0x708 of the first signature
        0, 0, 0, 0, 5, 0, 0, // free of charge, five slots
        1, 0, 0, 0, 1, 0, 1, 0, 8,
        0, // one function of the second one, one local, eight registers
        8, 0, 0, 0, 0, 0, // eight slots, no helpers
        8, 0, 0, 0, // eight instructions
        0x33, 1, 0, 0, 2, 0, 0, 0, // I64StoreLong r0, r2
        0x06, 0, 0, 0, 0x45, 0x23, 1, 0, // Offset 0x12345
        0x8d, 0, 2, 0, 2, 0, 2, 0, // MemoryFill r2, r2, r2
        0x04, 0, 3, 0, 0, 0, 0, 0, // Move64 r3, r0
        0x01, 0, 5, 0, 4, 0, 0, 0, // Const r5, 4
        0x04, 0, 6, 0, 0, 0, 0, 0, // Move64 r6, r0
        0x8e, 0, 3, 0, 0, 0, 0, 0, // CallHost import 0, r3
        0x84, 0, 3, 0, 0, 0, 0, 0, // Return r3, 0
        1, 0, 0, 0, 2, 0, 0, 0, // one page, limit 2
        1, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, b'a', b'b', // one segment at 3
        2, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, // two global cells
        1, 0, 0, 0, 0, 4, 0, 0, // one table of up to 1024 entries
        2, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0,
        0, // null and `$f`, the second of the imports and functions
        1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0,
        0, // an element segment that declares one entry and is dropped
        1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, // a data segment of two bytes, dropped too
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
const RECORDS: usize = 48;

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
        assert_eq!(
            decode_error(&other),
            DecodeError::UnsupportedVersion(version)
        );
    }
    assert_eq!(
        decode_error(&bytes[..bytes.len() - 1]),
        DecodeError::UnexpectedEnd
    );
    let mut care = bytes.clone();
    care[4] = 2;
    assert_eq!(decode_error(&care), DecodeError::UnknownCare(2));
    let mut instantiation = bytes.clone();
    instantiation[5] = 3;
    assert_eq!(
        decode_error(&instantiation),
        DecodeError::UnknownInstantiation(3)
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(decode_error(&trailing), DecodeError::TrailingBytes);
    assert_eq!(
        decode_error(&patched(0, 0, 0x0fff)),
        DecodeError::UnknownOpcode(0x0fff)
    );
    // `Return` uses two fields
    assert_eq!(
        decode_error(&patched(1, 3, 1)),
        DecodeError::NonzeroUnusedField { opcode: 0x84 }
    );
    let mut trap = patched(1, 0, 0x85);
    trap[RECORDS + 8 + 2..RECORDS + 16].fill(0);
    trap[RECORDS + 8 + 2] = 0x42;
    assert_eq!(decode_error(&trap), DecodeError::UnknownTrapCode(0x42));
    // the result type of the only signature
    for (byte, ty) in [(0x7d, WasmType::F32), (0x7f, WasmType::I32)] {
        let mut typed = bytes.clone();
        typed[23] = byte;
        let module = Module::decode(&typed).unwrap();
        assert_eq!(module.signatures()[0].results(), [ty]);
        assert_eq!(module.encode(), typed);
    }
    let mut vector = bytes.clone();
    vector[23] = 0x7b;
    assert_eq!(decode_error(&vector), DecodeError::UnknownValueType(0x7b));
    // a signature count no input of this size holds
    let mut count = bytes;
    count[14..18].fill(0xff);
    assert_eq!(decode_error(&count), DecodeError::UnexpectedEnd);
}

#[test]
fn decoding_runs_the_module_check() {
    // `I32AddImm`'s destination r9 in a three-register frame
    let result = Module::decode(&patched(0, 1, 9));
    assert!(
        matches!(
            result,
            Err(Error::Check(CheckError::Function {
                function: 0,
                rule: FunctionRule::RegisterOutOfRange { pc: 0, reg: 9 },
            }))
        ),
        "{result:?}"
    );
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

/// A module of one function of `params` i32 params and `results` i32 results.
fn parts(params: u16, results: u16, registers: u16, code: Vec<Instruction>) -> Parts {
    let words = |count| vec![WasmType::I32; count as usize];
    Parts {
        entries: vec![Some(0)],
        signatures: vec![Signature::new(words(params), words(results))],
        functions: vec![Body {
            signature: 0,
            locals: 0,
            registers,
            room: 0,
            helpers: Helpers::default(),
            code,
        }],
        ..Parts::default()
    }
}

fn check(parts: Parts) -> Result<(), CheckError> {
    Module::from_parts(parts).map(|_| ())
}

fn rule(parts: Parts) -> FunctionRule {
    match check(parts) {
        Err(CheckError::Function { function: 0, rule }) => rule,
        other => panic!("expected the function to fail the check, got {other:?}"),
    }
}

fn free_import(signature: u16) -> Import {
    Import {
        id: 9,
        signature,
        params_cost: 0,
        schedule: HostSchedule::None,
        room: 0,
    }
}

const RETURN_NOTHING: Instruction = Return { base: 0, count: 0 };

#[test]
fn the_check_bounds_the_entries() {
    assert_eq!(check(Parts::default()), Ok(()));
    assert_eq!(
        check(Parts {
            entries: vec![None, Some(0), Some(1)],
            ..parts(0, 0, 0, vec![RETURN_NOTHING])
        }),
        Err(CheckError::EntryOutOfRange {
            entry: 1,
            functions: 1
        })
    );
}

#[test]
fn the_check_bounds_the_signatures() {
    let mut missing = parts(0, 0, 0, vec![RETURN_NOTHING]);
    missing.functions[0].signature = 1;
    assert_eq!(
        rule(missing),
        FunctionRule::SignatureOutOfRange { signature: 1 }
    );
    let mut import = parts(0, 0, 0, vec![RETURN_NOTHING]);
    let names = |signature| free_import(signature);
    import.imports = vec![names(0), names(1)];
    assert_eq!(
        check(import),
        Err(CheckError::ImportSignatureOutOfRange { import: 1 })
    );
    let mut large = parts(0, 0, 0, vec![RETURN_NOTHING]);
    large
        .signatures
        .push(Signature::new(vec![], vec![WasmType::I64; 32768]));
    assert_eq!(
        check(large),
        Err(CheckError::SignatureTooLarge { signature: 1 })
    );
}

#[test]
fn the_check_bounds_the_memory_and_its_data() {
    let module = |initial_pages, page_limit, offset| Parts {
        memory: Memory {
            initial_pages,
            page_limit,
            data: vec![DataSegment {
                offset,
                bytes: vec![1; 4],
            }],
        },
        ..parts(0, 0, 0, vec![RETURN_NOTHING])
    };
    assert_eq!(check(module(1, 1, 65532)), Ok(()));
    assert_eq!(
        check(module(1, 1, 65533)),
        Err(CheckError::DataSegmentOutOfRange { segment: 0 })
    );
    assert_eq!(
        check(module(1, 1, u32::MAX)),
        Err(CheckError::DataSegmentOutOfRange { segment: 0 })
    );
    assert_eq!(
        check(module(2, 1, 0)),
        Err(CheckError::MemoryAboveLimit {
            initial_pages: 2,
            page_limit: 1
        })
    );
    assert_eq!(check(module(1, 32768, 0)), Ok(()));
    assert_eq!(
        check(module(1, 32769, 0)),
        Err(CheckError::PageLimitTooLarge { page_limit: 32769 })
    );
}

#[test]
fn the_check_bounds_the_global_cells() {
    for access in [
        |cell| GlobalGet { dst: 0, cell },
        |cell| GlobalSet { src: 0, cell },
    ] {
        let module = |cell| Parts {
            globals: vec![0; 2],
            ..parts(0, 0, 1, vec![access(cell), RETURN_NOTHING])
        };
        assert_eq!(check(module(1)), Ok(()));
        assert_eq!(
            rule(module(2)),
            FunctionRule::GlobalOutOfRange { pc: 0, cell: 2 }
        );
    }
}

/// The callee takes three words and returns one, or the reverse; its caller has five registers.
#[test]
fn the_check_bounds_the_frame_window_of_a_call() {
    let wide = vec![WasmType::I64, WasmType::I32];
    let narrow = vec![WasmType::I32];
    for signature in [
        Signature::new(wide.clone(), narrow.clone()),
        Signature::new(narrow, wide),
    ] {
        for call in [
            |base| Call { func: 1, base },
            |base| CallHost { import: 0, base },
            |base| CallIndirect {
                sig: 1,
                base,
                index: 0,
            },
        ] {
            let module = |base| {
                let mut parts = parts(0, 0, 5, vec![call(base), RETURN_NOTHING]);
                parts.signatures.push(signature.clone());
                parts.imports.push(free_import(1));
                parts.tables.push(Table::default());
                parts.functions.push(Body {
                    signature: 1,
                    locals: 0,
                    registers: 3,
                    room: 0,
                    helpers: Helpers::default(),
                    code: vec![Br { target: 0 }],
                });
                parts
            };
            assert_eq!(check(module(2)), Ok(()));
            assert_eq!(rule(module(3)), FunctionRule::CallOutOfRange { pc: 0 });
            assert_eq!(
                rule(module(u16::MAX)),
                FunctionRule::CallOutOfRange { pc: 0 }
            );
        }
    }
}

#[test]
fn the_check_accepts_a_call_without_params_or_results_at_the_frame_end() {
    let call = Call { func: 0, base: 3 };
    assert_eq!(check(parts(0, 0, 3, vec![call, RETURN_NOTHING])), Ok(()));
    let past = Call { func: 0, base: 4 };
    assert_eq!(
        rule(parts(0, 0, 3, vec![past, RETURN_NOTHING])),
        FunctionRule::CallOutOfRange { pc: 0 }
    );
}

#[test]
fn the_check_rejects_a_call_of_nothing() {
    assert_eq!(
        rule(parts(
            0,
            0,
            0,
            vec![Call { func: 1, base: 0 }, RETURN_NOTHING]
        )),
        FunctionRule::CalleeOutOfRange { pc: 0, func: 1 }
    );
    let host = |imports: usize| Parts {
        imports: vec![free_import(0); imports],
        ..parts(
            0,
            0,
            0,
            vec![CallHost { import: 1, base: 0 }, RETURN_NOTHING],
        )
    };
    assert_eq!(check(host(2)), Ok(()));
    assert_eq!(
        rule(host(1)),
        FunctionRule::ImportOutOfRange { pc: 0, import: 1 }
    );
    let indirect = CallIndirect {
        sig: 1,
        base: 0,
        index: 0,
    };
    let through = |tables| Parts {
        tables: vec![Table::default(); tables],
        ..parts(0, 0, 1, vec![indirect, RETURN_NOTHING])
    };
    assert_eq!(
        rule(through(1)),
        FunctionRule::CallSignatureOutOfRange {
            pc: 0,
            signature: 1
        }
    );
    assert_eq!(
        rule(through(0)),
        FunctionRule::TableOutOfRange { pc: 0, table: 0 }
    );
}

#[test]
fn the_check_ties_every_offset_record_to_a_long_access() {
    let long = I32LoadLong { dst: 0, base: 0 };
    let short = I32Load {
        dst: 0,
        base: 0,
        offset: 0,
    };
    let offset = Offset { value: 0 };
    let jump = |target| BrEqz { cond: 0, target };
    let code = |code: &[Instruction]| parts(0, 0, 1, [code, &[RETURN_NOTHING]].concat());
    assert_eq!(check(code(&[jump(3), long, offset])), Ok(()));
    assert_eq!(
        rule(code(&[long, short])),
        FunctionRule::MissingOffset { pc: 0 }
    );
    assert_eq!(
        rule(code(&[I64StoreLong { src: 0, base: 0 }])),
        FunctionRule::RegisterOutOfRange { pc: 0, reg: 0 }
    );
    assert_eq!(
        rule(code(&[I32StoreLong { src: 0, base: 0 }])),
        FunctionRule::MissingOffset { pc: 0 }
    );
    assert_eq!(rule(code(&[offset])), FunctionRule::StrayOffset { pc: 0 });
    assert_eq!(
        rule(code(&[short, offset])),
        FunctionRule::StrayOffset { pc: 1 }
    );
    assert_eq!(
        rule(code(&[long, offset, offset])),
        FunctionRule::StrayOffset { pc: 2 }
    );
    assert_eq!(
        rule(code(&[jump(2), long, offset])),
        FunctionRule::TargetIsRecord { pc: 0, target: 2 }
    );
    assert_eq!(
        rule(parts(0, 0, 1, vec![long, offset])),
        FunctionRule::NoTerminator
    );
}

#[test]
fn the_check_rejects_a_frame_smaller_than_params_and_locals() {
    let mut small = parts(4, 0, 5, vec![RETURN_NOTHING]);
    small.functions[0].locals = 2;
    assert_eq!(
        rule(small),
        FunctionRule::FrameTooSmall {
            params: 4,
            locals: 2,
            registers: 5
        }
    );
}

#[test]
fn the_check_rejects_empty_code() {
    assert_eq!(rule(parts(0, 0, 0, vec![])), FunctionRule::NoCode);
}

macro_rules! register_operands {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
        vec![
            (I32, |r| Const { dst: r, value: 0 }),
            (I32, |r| Move { dst: r, src: 0 }),
            (I32, |r| Move { dst: 0, src: r }),
            (I64, |r| Move64 { dst: r, src: 0 }),
            (I64, |r| Move64 { dst: 0, src: r }),
            (I32, |r| Select { dst: r, src: 0, cond: 0 }),
            (I32, |r| Select { dst: 0, src: r, cond: 0 }),
            (I32, |r| Select { dst: 0, src: 0, cond: r }),
            (I64, |r| Select64 { dst: r, src: 0, cond: 0 }),
            (I64, |r| Select64 { dst: 0, src: r, cond: 0 }),
            (I32, |r| Select64 { dst: 0, src: 0, cond: r }),
            (I32, |r| MemorySize { dst: r }),
            (I32, |r| MemoryGrow { dst: r, delta: 0 }),
            (I32, |r| MemoryGrow { dst: 0, delta: r }),
            (I32, |r| MemoryCopy { dst: r, src: 0, len: 0 }),
            (I32, |r| MemoryCopy { dst: 0, src: r, len: 0 }),
            (I32, |r| MemoryCopy { dst: 0, src: 0, len: r }),
            (I32, |r| MemoryFill { dst: r, value: 0, len: 0 }),
            (I32, |r| MemoryFill { dst: 0, value: r, len: 0 }),
            (I32, |r| MemoryFill { dst: 0, value: 0, len: r }),
            (I32, |r| GlobalGet { dst: r, cell: 0 }),
            (I32, |r| GlobalSet { src: r, cell: 0 }),
            (I32, |r| BrEqz { cond: r, target: 0 }),
            (I32, |r| BrNez { cond: r, target: 0 }),
            (I32, |r| BrTable { index: r, len: 1 }),
            (I64, |r| DivSRoom { lhs: r, rhs: 0, slots: 0 }),
            (I64, |r| DivSRoom { lhs: 0, rhs: r, slots: 0 }),
            (I32, |r| CallIndirect { sig: 0, base: 0, index: r }),
            (I32, |r| CallTable { sig: 0, base: 0, index: r }),
            (I32, |r| ReturnCallIndirect { sig: 0, base: 0, index: r }),
            (I32, |r| ReturnCallTable { sig: 0, base: 0, index: r }),
            (I32, |r| TableGet { dst: r, index: 0, table: 0 }),
            (I32, |r| TableGet { dst: 0, index: r, table: 0 }),
            (I32, |r| TableSet { index: r, value: 0, table: 0 }),
            (I32, |r| TableSet { index: 0, value: r, table: 0 }),
            (I32, |r| TableSize { dst: r, table: 0 }),
            (I32, |r| TableGrow { dst: r, value: 0, delta: 0 }),
            (I32, |r| TableGrow { dst: 0, value: r, delta: 0 }),
            (I32, |r| TableGrow { dst: 0, value: 0, delta: r }),
            (I32, |r| TableFill { dst: r, value: 0, len: 0 }),
            (I32, |r| TableFill { dst: 0, value: r, len: 0 }),
            (I32, |r| TableFill { dst: 0, value: 0, len: r }),
            (I32, |r| TableCopy { dst: r, src: 0, len: 0 }),
            (I32, |r| TableCopy { dst: 0, src: r, len: 0 }),
            (I32, |r| TableCopy { dst: 0, src: 0, len: r }),
            (I32, |r| TableInit { dst: r, src: 0, len: 0 }),
            (I32, |r| TableInit { dst: 0, src: r, len: 0 }),
            (I32, |r| TableInit { dst: 0, src: 0, len: r }),
            (I32, |r| MemoryInit { dst: r, src: 0, len: 0 }),
            (I32, |r| MemoryInit { dst: 0, src: r, len: 0 }),
            (I32, |r| MemoryInit { dst: 0, src: 0, len: r }),
            $(
                (I32, |r| $u_var { dst: r, src: 0 }),
                (I32, |r| $u_var { dst: 0, src: r }),
            )*
            $(
                ($w_dst, |r| $w_var { dst: r, src: 0 }),
                ($w_src, |r| $w_var { dst: 0, src: r }),
            )*
            $(
                (I32, |r| $b_var { dst: r, lhs: 0, rhs: 0 }),
                (I32, |r| $b_var { dst: 0, lhs: r, rhs: 0 }),
                (I32, |r| $b_var { dst: 0, lhs: 0, rhs: r }),
                (I32, |r| $bi_var { dst: r, lhs: 0, rhs: 0 }),
                (I32, |r| $bi_var { dst: 0, lhs: r, rhs: 0 }),
                (result64!($b_kind), |r| $q_var { dst: r, lhs: 0, rhs: 0 }),
                (I64, |r| $q_var { dst: 0, lhs: r, rhs: 0 }),
                (I64, |r| $q_var { dst: 0, lhs: 0, rhs: r }),
                (result64!($b_kind), |r| $qi_var { dst: r, lhs: 0, rhs: 0 }),
                (I64, |r| $qi_var { dst: 0, lhs: r, rhs: 0 }),
            )*
            $(
                (I32, |r| $c_var { lhs: r, rhs: 0, target: 0 }),
                (I32, |r| $c_var { lhs: 0, rhs: r, target: 0 }),
                (I32, |r| $ci_var { lhs: r, rhs: 0, target: 0 }),
            )*
            $(
                ($l_value, |r| $l_var { dst: r, base: 0, offset: 0 }),
                (I32, |r| $l_var { dst: 0, base: r, offset: 0 }),
                ($l_value, |r| $ll_var { dst: r, base: 0 }),
                (I32, |r| $ll_var { dst: 0, base: r }),
            )*
            $(
                ($s_value, |r| $s_var { src: r, base: 0, offset: 0 }),
                (I32, |r| $s_var { src: 0, base: r, offset: 0 }),
                ($s_value, |r| $sl_var { src: r, base: 0 }),
                (I32, |r| $sl_var { src: 0, base: r }),
            )*
        ]
    };
}

macro_rules! result64 {
    (compare) => {
        I32
    };
    ($pure_or_traps:ident) => {
        I64
    };
}

/// Builds an instruction with one of its operands in the given register.
type WithOperand = fn(u16) -> Instruction;

#[test]
#[allow(non_upper_case_globals)]
fn the_check_bounds_every_register_operand_of_every_instruction() {
    use ValueType::{I32, I64};
    // the instruction list names the types in lower case
    const i32: ValueType = I32;
    const i64: ValueType = I64;
    let operands: Vec<(ValueType, WithOperand)> = for_each_instruction_family!(register_operands);
    for (ty, operand) in operands {
        let module = |reg| {
            let next = if operand(reg).is_long() {
                Offset { value: 0 }
            } else if operand(reg).has_objects() {
                Objects {
                    table: 0,
                    source: 0,
                }
            } else {
                Br { target: 2 }
            };
            let mut parts = parts(0, 0, 4, vec![operand(reg), next, RETURN_NOTHING]);
            parts.globals = vec![0];
            parts.tables = vec![Table::default()];
            parts.element_segments = vec![Segment::default()];
            parts.data_segments = vec![Segment::default()];
            parts.care = Care::Careful;
            parts.functions[0].helpers.calls = 2;
            parts
        };
        let last = 4 - ty.words() as u16;
        assert_eq!(check(module(last)), Ok(()), "{:?}", operand(last));
        for reg in [last + 1, u16::MAX] {
            assert_eq!(
                rule(module(reg)),
                FunctionRule::RegisterOutOfRange { pc: 0, reg },
                "{:?}",
                operand(reg)
            );
        }
    }
}

/// Both halves of a 128-bit value lie in the frame: the low words' pair and the high words'.
#[test]
fn the_check_bounds_the_windows_of_wide_arithmetic() {
    let result = |reg| I64MulWideU {
        dst: reg,
        lhs: 0,
        rhs: 0,
    };
    let left = |reg| I64Add128 {
        dst: 0,
        lhs: reg,
        rhs: 0,
    };
    let right = |reg| I64Sub128 {
        dst: 0,
        lhs: 0,
        rhs: reg,
    };
    for operand in [result, left, right] {
        let module = |reg| parts(0, 0, 6, vec![operand(reg), RETURN_NOTHING]);
        assert_eq!(check(module(2)), Ok(()));
        assert_eq!(
            rule(module(3)),
            FunctionRule::RegisterOutOfRange { pc: 0, reg: 5 }
        );
        assert!(matches!(
            rule(module(u16::MAX)),
            FunctionRule::RegisterOutOfRange { pc: 0, .. }
        ));
    }
}

#[test]
fn the_check_rejects_a_return_past_the_frame_or_of_the_wrong_count() {
    assert_eq!(
        rule(parts(0, 2, 4, vec![Return { base: 3, count: 2 }])),
        FunctionRule::ReturnOutOfRange { pc: 0 }
    );
    assert_eq!(
        rule(parts(0, 1, 4, vec![Return { base: 0, count: 2 }])),
        FunctionRule::ReturnCount { pc: 0, count: 2 }
    );
}

#[test]
fn the_check_accepts_a_zero_result_return_at_the_frame_end() {
    assert_eq!(
        check(parts(0, 0, 3, vec![Return { base: 3, count: 0 }])),
        Ok(())
    );
}

#[test]
fn the_check_rejects_a_target_outside_the_code() {
    assert_eq!(
        rule(parts(
            0,
            0,
            1,
            vec![BrNez { cond: 0, target: 2 }, RETURN_NOTHING]
        )),
        FunctionRule::TargetOutOfRange { pc: 0, target: 2 }
    );
}

#[test]
fn the_check_rejects_a_malformed_branch_table() {
    assert_eq!(
        rule(parts(
            0,
            0,
            1,
            vec![BrTable { index: 0, len: 0 }, RETURN_NOTHING]
        )),
        FunctionRule::EmptyBranchTable { pc: 0 }
    );
    assert_eq!(
        rule(parts(
            0,
            0,
            1,
            vec![
                BrTable { index: 0, len: 2 },
                Br { target: 3 },
                RETURN_NOTHING,
                RETURN_NOTHING
            ]
        )),
        FunctionRule::BranchTableRecords { pc: 0 }
    );
    assert_eq!(
        rule(parts(
            0,
            0,
            1,
            vec![BrTable { index: 0, len: 2 }, Br { target: 0 }]
        )),
        FunctionRule::BranchTableRecords { pc: 0 }
    );
}

#[test]
fn the_check_rejects_code_that_does_not_end_in_a_terminator() {
    assert_eq!(
        rule(parts(
            0,
            0,
            1,
            vec![RETURN_NOTHING, Const { dst: 0, value: 1 }]
        )),
        FunctionRule::NoTerminator
    );
    assert_eq!(
        check(parts(
            0,
            0,
            0,
            vec![Trap {
                code: TrapCode::UnreachableCodeReached
            }]
        )),
        Ok(())
    );
}

#[test]
fn the_check_bounds_every_charge_and_allows_none_in_a_free_module() {
    let module = |metering, cost| Parts {
        metering,
        ..parts(0, 0, 0, vec![Fuel { cost }, RETURN_NOTHING])
    };
    let refused = FunctionRule::FuelCharge { pc: 0 };
    assert_eq!(check(module(Metering::Operators, MAX_CHARGE)), Ok(()));
    assert_eq!(rule(module(Metering::Operators, MAX_CHARGE + 1)), refused);
    assert_eq!(rule(module(Metering::Off, 1)), refused);
}

#[test]
fn the_check_bounds_what_an_import_costs() {
    let module = |metering, params_cost, schedule| {
        let mut parts = parts(2, 0, 2, vec![RETURN_NOTHING]);
        parts.metering = metering;
        parts.imports.push(Import {
            params_cost,
            schedule,
            ..free_import(0)
        });
        check(parts)
    };
    let refused = Err(CheckError::ImportFuel { import: 0 });
    let quadratic = |param, divisor, rate| HostSchedule::Quadratic {
        param,
        word_cost: 0,
        divisor,
        rate,
    };
    // 40,960 words at most, whose square is 1,677,721,600
    for (cost, schedule, expected) in [
        (0, HostSchedule::None, Ok(())),
        (MAX_CHARGE, HostSchedule::Const(MAX_CHARGE), Ok(())),
        (MAX_CHARGE + 1, HostSchedule::None, refused),
        (0, HostSchedule::Const(MAX_CHARGE + 1), refused),
        (0, quadratic(1, 1, 1), Ok(())),
        (0, quadratic(1, 1, 2), refused),
        (0, quadratic(1, 0, 1), refused),
        (0, quadratic(2, 1, 1), refused),
    ] {
        assert_eq!(module(Metering::Operators, cost, schedule), expected);
    }
    assert_eq!(module(Metering::Off, 1, HostSchedule::None), refused);
    assert_eq!(module(Metering::Off, 0, HostSchedule::Const(1)), refused);
}
