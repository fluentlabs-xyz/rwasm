//! Tables, segments and the instructions on them: their rules and their bytes.

use super::*;

/// A module with an import and a function, two tables and a segment of each kind, whose entry has
/// `registers` registers.
fn with_tables(registers: u16, code: Vec<Instruction>) -> Parts {
    let table = |entries, limit| Table { entries, limit };
    Parts {
        imports: vec![free_import(0)],
        tables: vec![table(vec![0, 2], 1024), table(vec![1], 1)],
        element_segments: vec![Segment::passive(vec![2, 0])],
        data_segments: vec![Segment::passive(vec![1, 2, 3]), Segment::dropped(7)],
        ..parts(0, 0, registers, code)
    }
}

#[test]
fn the_check_bounds_tables_and_segments() {
    let module = |change: fn(&mut Parts)| {
        let mut parts = with_tables(0, vec![RETURN_NOTHING]);
        change(&mut parts);
        check(parts)
    };
    let table = Err(CheckError::Table { table: 1 });
    let elements = Err(CheckError::ElementSegment { segment: 0 });
    let data = Err(CheckError::DataSegment { segment: 1 });
    // a reference is null, the import or the function
    assert_eq!(module(|_| ()), Ok(()));
    assert_eq!(module(|parts| parts.tables[1].entries[0] = 3), table);
    assert_eq!(module(|parts| parts.tables[1].limit = 0), table);
    assert_eq!(module(|parts| parts.tables[1].limit = 1024), Ok(()));
    assert_eq!(module(|parts| parts.tables[1].limit = 1025), table);
    assert_eq!(
        module(|parts| parts.element_segments[0].items[1] = 3),
        elements
    );
    assert_eq!(
        module(|parts| parts.element_segments[0].declared = 3),
        elements
    );
    assert_eq!(
        module(|parts| parts.data_segments[1].items = vec![0; 6]),
        data
    );
    assert_eq!(
        module(|parts| parts.data_segments[1].items = vec![0; 7]),
        Ok(())
    );
}

#[test]
fn the_check_bounds_what_an_instruction_names() {
    let objects = |table, source| Objects { table, source };
    let (dst, len) = (0, 0);
    let init = MemoryInit { dst, src: 0, len };
    let table_init = TableInit { dst, src: 0, len };
    let copy = TableCopy { dst, src: 0, len };
    let fill = TableFill { dst, value: 0, len };
    let grow = TableGrow {
        dst,
        value: 0,
        delta: 0,
    };
    let (sig, base) = (0, 0);
    let call = CallTable {
        sig,
        base,
        index: 0,
    };
    let result =
        |code: &[Instruction]| match check(with_tables(1, [code, &[RETURN_NOTHING]].concat())) {
            Ok(()) => None,
            Err(CheckError::Function { rule, .. }) => Some(rule),
            Err(other) => panic!("{other:?}"),
        };
    let no_table = |pc, table| Some(FunctionRule::TableOutOfRange { pc, table });
    let no_segment = |pc, segment| Some(FunctionRule::SegmentOutOfRange { pc, segment });
    let stray = |pc| Some(FunctionRule::StrayObjects { pc });
    for (code, expected) in [
        (vec![init, objects(0, 1)], None),
        (vec![init, objects(0, 2)], no_segment(1, 2)),
        (vec![init, objects(1, 0)], stray(1)),
        (vec![table_init, objects(1, 0)], None),
        (vec![table_init, objects(1, 1)], no_segment(1, 1)),
        (vec![table_init, objects(2, 0)], no_table(1, 2)),
        (vec![copy, objects(1, 1)], None),
        (vec![copy, objects(2, 1)], no_table(1, 2)),
        (vec![copy, objects(1, 2)], no_table(1, 2)),
        (vec![fill, objects(1, 0)], None),
        (vec![fill, objects(2, 0)], no_table(1, 2)),
        (vec![fill, objects(1, 1)], stray(1)),
        (vec![grow, objects(1, 0)], None),
        (vec![call, objects(1, 0)], None),
        (vec![call, objects(2, 0)], no_table(1, 2)),
        (vec![fill], Some(FunctionRule::MissingObjects { pc: 0 })),
        (vec![objects(0, 0)], stray(0)),
        (vec![fill, objects(0, 0), objects(0, 0)], stray(2)),
        (
            vec![Br { target: 2 }, fill, objects(0, 0)],
            Some(FunctionRule::TargetIsRecord { pc: 0, target: 2 }),
        ),
        (vec![TableSize { dst, table: 1 }], None),
        (vec![TableSize { dst, table: 2 }], no_table(0, 2)),
        (vec![ElemDrop { segment: 0 }], None),
        (vec![ElemDrop { segment: 1 }], no_segment(0, 1)),
        (vec![DataDrop { segment: 1 }], None),
        (vec![DataDrop { segment: 2 }], no_segment(0, 2)),
    ] {
        assert_eq!(result(&code), expected, "{code:?}");
    }
}

/// The record of the table ends the code behind a tail call, and behind nothing else.
#[test]
fn a_tail_call_through_a_table_ends_a_function() {
    let objects = Objects {
        table: 1,
        source: 0,
    };
    let tail = ReturnCallTable {
        sig: 0,
        base: 0,
        index: 0,
    };
    let call = CallTable {
        sig: 0,
        base: 0,
        index: 0,
    };
    assert_eq!(check(with_tables(1, vec![tail, objects])), Ok(()));
    assert_eq!(
        rule(with_tables(1, vec![call, objects])),
        FunctionRule::NoTerminator
    );
}

/// An entry can be an import: its window is then the start of the frame.
#[test]
fn a_tail_call_through_a_table_leaves_room_for_a_hosts_results() {
    for table in [false, true] {
        let module = |registers| {
            let tail = if table {
                vec![
                    ReturnCallTable {
                        sig: 1,
                        base: 0,
                        index: 0,
                    },
                    Objects {
                        table: 1,
                        source: 0,
                    },
                ]
            } else {
                vec![ReturnCallIndirect {
                    sig: 1,
                    base: 0,
                    index: 0,
                }]
            };
            let mut parts = with_tables(registers, tail);
            let results = vec![WasmType::I32; 3];
            parts.signatures.push(Signature::new(vec![], results));
            parts.functions[0].signature = 1;
            parts
        };
        assert_eq!(check(module(3)), Ok(()));
        assert_eq!(rule(module(2)), FunctionRule::CallOutOfRange { pc: 0 });
    }
}

#[test]
fn the_check_keeps_references_from_the_host_and_other_traps_from_an_instantiation() {
    for ty in [WasmType::FuncRef, WasmType::ExternRef] {
        for (params, results) in [(vec![ty], vec![]), (vec![], vec![WasmType::I32, ty])] {
            let mut parts = parts(0, 0, 0, vec![RETURN_NOTHING]);
            parts.signatures.push(Signature::new(params, results));
            assert_eq!(check(parts.clone()), Ok(()));
            parts.imports = vec![free_import(0), free_import(1)];
            assert_eq!(check(parts), Err(CheckError::ImportReference { import: 1 }));
        }
    }
    let trap = |code| Parts {
        instantiation_trap: Some(code),
        ..parts(0, 0, 0, vec![RETURN_NOTHING])
    };
    assert_eq!(check(trap(TrapCode::MemoryOutOfBounds)), Ok(()));
    assert_eq!(check(trap(TrapCode::TableOutOfBounds)), Ok(()));
    assert_eq!(
        check(trap(TrapCode::OutOfFuel)),
        Err(CheckError::InstantiationTrap)
    );
}

#[test]
fn the_instructions_on_tables_and_segments_encode_to_the_documented_records() {
    let (table, source) = (1, 0);
    let mut parts = with_tables(
        12,
        vec![
            TableGet {
                dst: 1,
                index: 2,
                table,
            },
            TableSet {
                index: 1,
                value: 2,
                table,
            },
            TableSize { dst: 1, table },
            TableGrow {
                dst: 1,
                value: 2,
                delta: 3,
            },
            Objects { table, source },
            TableFill {
                dst: 1,
                value: 2,
                len: 3,
            },
            Objects { table, source },
            TableCopy {
                dst: 1,
                src: 2,
                len: 3,
            },
            Objects { table, source: 1 },
            TableInit {
                dst: 1,
                src: 2,
                len: 3,
            },
            Objects { table, source },
            ElemDrop { segment: 0x1_0002 },
            MemoryInit {
                dst: 1,
                src: 2,
                len: 3,
            },
            Objects {
                table: 0,
                source: 0x1_0002,
            },
            DataDrop { segment: 0x1_0002 },
            I64MulWideS {
                dst: 1,
                lhs: 2,
                rhs: 3,
            },
            I64MulWideU {
                dst: 1,
                lhs: 2,
                rhs: 3,
            },
            I64Add128 {
                dst: 1,
                lhs: 2,
                rhs: 3,
            },
            I64Sub128 {
                dst: 1,
                lhs: 2,
                rhs: 3,
            },
            CallTable {
                sig: 0,
                base: 2,
                index: 3,
            },
            Objects { table, source },
            ReturnCallTable {
                sig: 0,
                base: 2,
                index: 3,
            },
            Objects { table, source },
        ],
    );
    parts.element_segments = vec![Segment::dropped(0); 0x1_0003];
    parts.data_segments = vec![Segment::dropped(0); 0x1_0003];
    parts.instantiation_trap = Some(TrapCode::TableOutOfBounds);
    parts.entries = vec![None, Some(0)];
    let module = Module::from_parts(parts).unwrap();
    let expected: &[u8] = &[
        0x40, 1, 1, 0, 2, 0, 1, 0, // TableGet r1, r2 of table 1
        0x41, 1, 1, 0, 2, 0, 1, 0, // TableSet r1, r2 of table 1
        0x42, 1, 1, 0, 1, 0, 0, 0, // TableSize r1 of table 1
        0x43, 1, 1, 0, 2, 0, 3, 0, // TableGrow r1, r2, r3
        0x0d, 0, 1, 0, 0, 0, 0, 0, // of table 1
        0x44, 1, 1, 0, 2, 0, 3, 0, // TableFill r1, r2, r3
        0x0d, 0, 1, 0, 0, 0, 0, 0, // of table 1
        0x45, 1, 1, 0, 2, 0, 3, 0, // TableCopy r1, r2, r3
        0x0d, 0, 1, 0, 1, 0, 0, 0, // in table 1 from table 1
        0x46, 1, 1, 0, 2, 0, 3, 0, // TableInit r1, r2, r3
        0x0d, 0, 1, 0, 0, 0, 0, 0, // in table 1 from segment 0
        0x47, 1, 0, 0, 2, 0, 1, 0, // ElemDrop 0x10002
        0x48, 1, 1, 0, 2, 0, 3, 0, // MemoryInit r1, r2, r3
        0x0d, 0, 0, 0, 2, 0, 1, 0, // from segment 0x10002
        0x49, 1, 0, 0, 2, 0, 1, 0, // DataDrop 0x10002
        0x4a, 1, 1, 0, 2, 0, 3, 0, // I64MulWideS r1, r2, r3
        0x4b, 1, 1, 0, 2, 0, 3, 0, // I64MulWideU r1, r2, r3
        0x4c, 1, 1, 0, 2, 0, 3, 0, // I64Add128 r1, r2, r3
        0x4d, 1, 1, 0, 2, 0, 3, 0, // I64Sub128 r1, r2, r3
        0x0e, 0, 0, 0, 2, 0, 3, 0, // CallTable of signature 0, r2, r3
        0x0d, 0, 1, 0, 0, 0, 0, 0, // through table 1
        0x0f, 0, 0, 0, 2, 0, 3, 0, // ReturnCallTable of signature 0, r2, r3
        0x0d, 0, 1, 0, 0, 0, 0, 0, // through table 1
    ];
    let bytes = module.encode();
    let header: &[u8] = &[
        0xef, 0x52, 0x02, 0, 0, 2, // ends when instantiated, with a trap of a table
        2, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0, // two entries, the first missing
    ];
    assert_eq!(&bytes[..header.len()], header);
    let found = bytes.windows(expected.len()).any(|part| part == expected);
    assert!(found, "{:02x?}", &bytes[..400]);
    assert_eq!(Module::decode(&bytes).unwrap(), module);
}
