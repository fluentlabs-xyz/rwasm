use crate::{
    intrinsic::Intrinsic,
    v2::{
        testgen::{
            corpus::{ARITH_LOOP, COLLATZ, FIB},
            host,
        },
        Callee, CheckError, Compiled, Entry, Error, FuelConfig, Function, HostSchedule, Import,
        Instruction::*,
        Module, Reg, Segment, Source, Table,
        WasmType::{self, I32},
        MAX_TYPES,
    },
    ImportLinker, ImportName, LinearFuelParams, QuadraticFuelParams, SyscallFuelParams, TrapCode,
    ValType, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES,
};

/// An instruction as the tests write it, with registers by number.
type Instruction = crate::v2::Instruction<Reg>;

fn main(module: &Module) -> &Function {
    let index = module.entries()[0].expect("the module has its first entry");
    &module.functions()[index as usize]
}

/// The code of a function of `module`, as the tests write it.
fn code(module: &Module, function: &Function) -> Vec<Instruction> {
    let code = module.code(function).iter();
    code.map(|instruction| instruction.numbered()).collect()
}

fn compile(wat: &str) -> Result<Module, Error> {
    compile_with(&host::import_linker(), wat)
}

fn compile_with(import_linker: &ImportLinker, wat: &str) -> Result<Module, Error> {
    Module::compile(
        &wat::parse_str(wat).unwrap(),
        "main",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        import_linker,
        None,
        Source::LeftOut,
    )
    .map(|compiled| compiled.module)
}

fn assert_listing(wat: &str, registers: u16, expected: &[Instruction]) {
    let module = compile(wat).unwrap();
    let function = main(&module);
    assert_eq!(code(&module, function), expected);
    assert_eq!(function.registers(), registers);
}

#[test]
fn fib_compiles_to_the_traced_listing() {
    // r0 = n, r1 = a, r2 = b, r3 = next
    assert_listing(
        FIB,
        6,
        &[
            Const { dst: 2, value: 1 },
            BrEqz { cond: 0, target: 7 },
            I32Add {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            Move { dst: 1, src: 2 },
            Move { dst: 2, src: 3 },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            Br { target: 1 },
            Return { base: 1, count: 1 },
        ],
    );
}

#[test]
fn arith_loop_compiles_to_the_traced_listing() {
    // r0, r1 the params, r2 the local, r3 stack slot 0
    assert_listing(
        ARITH_LOOP,
        5,
        &[
            I32Add {
                dst: 3,
                lhs: 2,
                rhs: 0,
            },
            I32Xor {
                dst: 3,
                lhs: 3,
                rhs: 1,
            },
            I32RotlImm {
                dst: 2,
                lhs: 3,
                rhs: 5,
            },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            BrNez { cond: 0, target: 0 },
            Return { base: 2, count: 1 },
        ],
    );
}

#[test]
fn collatz_compiles_to_the_traced_listing() {
    // r0 = n, r1 = v, r2 = steps, r3 stack slot 0 (the `if`'s result)
    assert_listing(
        COLLATZ,
        5,
        &[
            BrEqz {
                cond: 0,
                target: 14,
            },
            Move { dst: 1, src: 0 },
            BrLeUImm {
                lhs: 1,
                rhs: 1,
                target: 12,
            },
            I32AndImm {
                dst: 3,
                lhs: 1,
                rhs: 1,
            },
            BrEqz { cond: 3, target: 8 },
            I32MulImm {
                dst: 3,
                lhs: 1,
                rhs: 3,
            },
            I32AddImm {
                dst: 3,
                lhs: 3,
                rhs: 1,
            },
            Br { target: 9 },
            I32ShrUImm {
                dst: 3,
                lhs: 1,
                rhs: 1,
            },
            Move { dst: 1, src: 3 },
            I32AddImm {
                dst: 2,
                lhs: 2,
                rhs: 1,
            },
            Br { target: 2 },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            Br { target: 0 },
            Return { base: 2, count: 1 },
        ],
    );
}

fn assert_unsupported(wat: &str, what: &str) {
    match compile(wat) {
        Err(Error::Unsupported(found)) => assert_eq!(found, what),
        other => panic!("expected the module to be rejected for {what}, got {other:?}"),
    }
}

#[test]
fn i64_operators_compile_to_register_pairs() {
    // r0, r1 and r2, r3 the params, r4, r5 the local; the stack starts at r6
    assert_listing(
        r#"(module (func (export "main") (param i64 i64) (result i64) (local i64)
            local.get 0 local.get 1 i64.add i64.const 5 i64.mul
            i64.const 0x100000002 i64.xor
            local.get 0 i64.const -1 i64.lt_s
            if (result i64) i64.const 1 else local.get 1 end
            i64.sub local.tee 2))"#,
        12,
        &[
            I64Add {
                dst: 6,
                lhs: 0,
                rhs: 2,
            },
            I64MulImm {
                dst: 6,
                lhs: 6,
                rhs: 5,
            },
            Const { dst: 8, value: 2 },
            Const { dst: 9, value: 1 },
            I64Xor {
                dst: 6,
                lhs: 6,
                rhs: 8,
            },
            I64LtSImm {
                dst: 8,
                lhs: 0,
                rhs: -1,
            },
            BrEqz {
                cond: 8,
                target: 10,
            },
            Const { dst: 8, value: 1 },
            Const { dst: 9, value: 0 },
            Br { target: 11 },
            Move64 { dst: 8, src: 2 },
            I64Sub {
                dst: 4,
                lhs: 6,
                rhs: 8,
            },
            Return { base: 4, count: 2 },
        ],
    );
}

#[test]
fn an_i64_carried_out_of_a_block_moves_as_one() {
    // r0, then r1, r2 the params; `Move64` moves the pair down by one register
    assert_listing(
        r#"(module (func (export "main") (param i32 i64) (result i64)
            block (result i64)
              local.get 0 i32.const 1 i32.add
              local.get 1 i64.const 1 i64.add
              local.get 0 br_if 0
              drop drop i64.const 2
            end
            local.get 1 local.get 0 select))"#,
        8,
        &[
            I32AddImm {
                dst: 3,
                lhs: 0,
                rhs: 1,
            },
            I64AddImm {
                dst: 4,
                lhs: 1,
                rhs: 1,
            },
            BrEqz { cond: 0, target: 5 },
            Move64 { dst: 3, src: 4 },
            Br { target: 7 },
            Const { dst: 3, value: 2 },
            Const { dst: 4, value: 0 },
            Select64 {
                dst: 3,
                src: 1,
                cond: 0,
            },
            Return { base: 3, count: 2 },
        ],
    );
}

#[test]
fn a_wrapped_i64_is_its_low_register() {
    assert_listing(
        r#"(module (func (export "main") (param i64 i64) (result i32)
            local.get 0 i32.wrap_i64
            local.get 1 local.get 0 i64.or i32.wrap_i64
            i32.add i64.const 0x500000007 i32.wrap_i64 i32.xor))"#,
        9,
        &[
            I64Or {
                dst: 5,
                lhs: 2,
                rhs: 0,
            },
            I32Add {
                dst: 4,
                lhs: 0,
                rhs: 5,
            },
            I32XorImm {
                dst: 4,
                lhs: 4,
                rhs: 7,
            },
            Return { base: 4, count: 1 },
        ],
    );
}

#[test]
fn local_set_redirects_only_an_instruction_that_wrote_the_whole_value() {
    // r0, then r1, r2 the params, r3 and r4, r5 the locals; the stack starts at r6. A global of two
    // cells, a wrapped sum and a call are moved; the long load, through its first record, and the
    // extension write the local
    assert_listing(
        r#"(module (memory 1) (global $g (mut i64) (i64.const 4)) (func $f (result i64) i64.const 1)
            (func (export "main") (param i32 i64) (local i32 i64)
             global.get $g local.set 1
             local.get 1 i64.const 1 i64.add i32.wrap_i64 local.set 0
             local.get 0 i64.load offset=70000 local.set 3
             call $f local.set 1
             local.get 0 i64.extend_i32_u local.set 3))"#,
        10,
        &[
            GlobalGet { dst: 6, cell: 0 },
            GlobalGet { dst: 7, cell: 1 },
            Move64 { dst: 1, src: 6 },
            I64AddImm {
                dst: 6,
                lhs: 1,
                rhs: 1,
            },
            Move { dst: 0, src: 6 },
            I64LoadLong { dst: 4, base: 0 },
            Offset { value: 70000 },
            Call { func: 0, base: 6 },
            Move64 { dst: 1, src: 6 },
            I64ExtendI32U { dst: 4, src: 0 },
            Return { base: 6, count: 0 },
        ],
    );
}

#[test]
fn an_offset_above_16_bits_follows_its_access_in_a_record() {
    assert_listing(
        r#"(module (memory 1) (func (export "main") (param i32 i64)
            local.get 0 local.get 1 i64.store offset=65535
            local.get 0 i32.const 4 i32.add i32.const 9 i32.store8 offset=65536
            i32.const 8 local.get 0 i32.load offset=70000 i32.store))"#,
        6,
        &[
            I64Store {
                src: 1,
                base: 0,
                offset: 65535,
            },
            I32AddImm {
                dst: 3,
                lhs: 0,
                rhs: 4,
            },
            Const { dst: 4, value: 9 },
            I32Store8Long { src: 4, base: 3 },
            Offset { value: 65536 },
            I32LoadLong { dst: 4, base: 0 },
            Offset { value: 70000 },
            Const { dst: 3, value: 8 },
            I32Store {
                src: 4,
                base: 3,
                offset: 0,
            },
            Return { base: 3, count: 0 },
        ],
    );
}

#[test]
fn memory_operators_read_locals_in_place() {
    assert_listing(
        r#"(module (memory 1 2) (func (export "main") (param i32) (result i32) (local i32)
            local.get 0 i32.const 0 i32.const 16 memory.copy
            local.get 0 local.get 1 i32.const 16 memory.fill
            i32.const 1 memory.grow local.set 1 memory.size))"#,
        5,
        &[
            Const { dst: 3, value: 0 },
            Const { dst: 4, value: 16 },
            MemoryCopy {
                dst: 0,
                src: 3,
                len: 4,
            },
            Const { dst: 4, value: 16 },
            MemoryFill {
                dst: 0,
                value: 1,
                len: 4,
            },
            Const { dst: 2, value: 1 },
            MemoryGrow { dst: 1, delta: 2 },
            MemorySize { dst: 2 },
            Return { base: 2, count: 1 },
        ],
    );
}

#[test]
fn a_call_places_its_args_and_leaves_the_rest_where_it_is() {
    // r0, then r1, r2 the params; the args are i32, i64, i32 at r5, r6 and r8
    assert_listing(
        r#"(module (func $f (param i32 i64 i32) (result i64) local.get 1)
            (func (export "main") (param i32 i64) (result i64)
             local.get 1
             local.get 0 i64.const 0x100000002 local.get 0 i32.const 1 i32.add call $f
             i64.add))"#,
        10,
        &[
            I32AddImm {
                dst: 8,
                lhs: 0,
                rhs: 1,
            },
            Move { dst: 5, src: 0 },
            Const { dst: 6, value: 2 },
            Const { dst: 7, value: 1 },
            Call { func: 0, base: 5 },
            I64Add {
                dst: 3,
                lhs: 1,
                rhs: 5,
            },
            Return { base: 3, count: 2 },
        ],
    );
}

#[test]
fn a_host_call_has_the_window_of_a_call_and_own_functions_keep_their_indices() {
    // r0, r1 the param; the args are i64, i32, i64 at r2, r4 and r5
    let wat = r#"(module (import "host" "note" (func $note (param i32 i64)))
        (import "host" "mix" (func $mix (param i64 i32 i64) (result i64)))
        (func $f (param i64) (result i64) local.get 0)
        (func (export "main") (param i64) (result i64)
         i64.const 5 i32.const 6 local.get 0 call $mix call $f
         i32.const 1 local.get 0 call $note))"#;
    assert_listing(
        wat,
        7,
        &[
            Const { dst: 2, value: 5 },
            Const { dst: 3, value: 0 },
            Const { dst: 4, value: 6 },
            Move64 { dst: 5, src: 0 },
            CallHost { import: 1, base: 2 },
            Call { func: 0, base: 2 },
            Const { dst: 4, value: 1 },
            Move64 { dst: 5, src: 0 },
            CallHost { import: 0, base: 4 },
            Return { base: 2, count: 2 },
        ],
    );
    let module = compile(wat).unwrap();
    assert_eq!(
        (module.entries(), module.functions().len()),
        (&[Some(1)][..], 2)
    );
    assert_eq!(
        module.imports(),
        [
            Import {
                id: 0x0203,
                signature: 0,
                params_cost: 0,
                schedule: HostSchedule::None,
            },
            Import {
                id: 0x0708,
                signature: 1,
                params_cost: 0,
                schedule: HostSchedule::None,
            },
        ]
    );
}

#[test]
fn a_float_operator_ends_its_path_in_a_trap() {
    // r0 the param, r1 and r2, r3 the locals; reinterpretations leave nothing
    assert_listing(
        r#"(module (func (export "main") (param i32) (result i32) (local f32 f64)
            f64.const 1 local.set 2
            local.get 0 f32.reinterpret_i32 local.set 1
            local.get 0 if local.get 1 local.get 1 f32.add local.set 1 end
            local.get 1 i32.reinterpret_f32))"#,
        6,
        &[
            Const { dst: 2, value: 0 },
            Const {
                dst: 3,
                value: 0x3ff0_0000,
            },
            Move { dst: 1, src: 0 },
            BrEqz { cond: 0, target: 5 },
            Trap {
                code: TrapCode::IllegalOpcode,
            },
            Return { base: 1, count: 1 },
        ],
    );
}

#[test]
fn a_call_of_nothing_needs_no_registers() {
    assert_listing(
        r#"(module (func $f) (func (export "main") call $f call $f))"#,
        0,
        &[
            Call { func: 0, base: 0 },
            Call { func: 0, base: 0 },
            Return { base: 0, count: 0 },
        ],
    );
}

#[test]
fn call_indirect_reads_its_index_in_place() {
    assert_listing(
        r#"(module (table 1 funcref) (type $t (func (param i32) (result i32)))
            (func (export "main") (type $t)
             i32.const 7 local.get 0 call_indirect (type $t)
             i32.const 0 call_indirect (type $t)))"#,
        3,
        &[
            Const { dst: 1, value: 7 },
            CallIndirect {
                sig: 0,
                base: 1,
                index: 0,
            },
            Const { dst: 2, value: 0 },
            CallIndirect {
                sig: 0,
                base: 1,
                index: 2,
            },
            Return { base: 1, count: 1 },
        ],
    );
}

#[test]
fn globals_are_constants_or_cells() {
    assert_listing(
        r#"(module (global $a i64 (i64.const 3)) (global $b (mut i64) (i64.const 4)) (global $c (mut i32) (i32.const 5))
            (func (export "main") (result i32) (local i32)
             global.get $b global.get $a i64.add global.set $b
             global.get $c local.tee 0 i32.const 1 i32.add global.set $c local.get 0))"#,
        5,
        &[
            GlobalGet { dst: 1, cell: 0 },
            GlobalGet { dst: 2, cell: 1 },
            I64AddImm {
                dst: 1,
                lhs: 1,
                rhs: 3,
            },
            GlobalSet { src: 1, cell: 0 },
            GlobalSet { src: 2, cell: 1 },
            GlobalGet { dst: 0, cell: 2 },
            I32AddImm {
                dst: 1,
                lhs: 0,
                rhs: 1,
            },
            GlobalSet { src: 1, cell: 2 },
            Return { base: 0, count: 1 },
        ],
    );
}

#[test]
fn rejects_each_feature_outside_the_subset() {
    let main = r#"(func (export "main"))"#;
    for (module, what) in [
        (
            format!(r#"(import "host" "t" (table 1 funcref)) {main}"#),
            "imported tables",
        ),
        (
            format!(r#"(import "host" "m" (memory 1)) {main}"#),
            "imported memories",
        ),
        (
            format!(r#"(import "host" "g" (global i32)) {main}"#),
            "imported globals",
        ),
        (
            format!("(table 1025 funcref) {main}"),
            "tables of more than 1024 entries",
        ),
        (format!("(func $s) (start $s) {main}"), "start functions"),
    ] {
        assert_unsupported(&format!("(module {module})"), what);
    }
}

#[test]
fn rejects_an_import_the_linker_does_not_serve() {
    const REFERENCE: &[ValType] = &[ValType::EXTERNREF];
    let mut linker = ImportLinker::default();
    let name = |field| ImportName::new("env", field);
    linker.insert_function(name("known"), 7, Default::default(), &[ValType::I32], &[]);
    linker.insert_function(name("reference"), 8, Default::default(), REFERENCE, &[]);
    linker.insert_intrinsic(name("intrinsic"), 9, Intrinsic::Replace(vec![]), &[], &[]);
    let compile = |import: &str| {
        compile_with(
            &linker,
            &format!(r#"(module (import {import}) (func (export "main")))"#),
        )
    };
    assert!(compile(r#""env" "known" (func (param i32))"#).is_ok());
    for (import, unknown) in [
        (r#""env" "other" (func)"#, "env::other"),
        (r#""other" "known" (func (param i32))"#, "other::known"),
    ] {
        match compile(import) {
            Err(Error::UnknownImport(found)) => assert_eq!(found.to_string(), unknown),
            other => panic!("expected {import} to be unknown, got {other:?}"),
        }
    }
    for ty in ["", "(param i64)", "(param i32) (result i32)", "(param f32)"] {
        match compile(&format!(r#""env" "known" (func {ty})"#)) {
            Err(Error::ImportTypeMismatch(found)) => assert_eq!(found, name("known")),
            other => panic!("expected the type {ty} to be refused, got {other:?}"),
        }
    }
    assert!(matches!(
        compile(r#""env" "reference" (func (param externref))"#),
        Err(Error::Check(CheckError::ImportReference { .. }))
    ));
    assert!(matches!(
        compile(r#""env" "intrinsic" (func)"#),
        Err(Error::Unsupported("imports the linker marks intrinsic"))
    ));
}

/// A memory that starts above its limit is refused, and a segment that does not fit is taken: the
/// module then traps when it is instantiated, with the first segment that does not fit, an element
/// segment before any data segment.
#[test]
fn a_segment_that_does_not_fit_traps_at_the_instantiation() {
    let compile =
        |module: &str| compile(&format!(r#"(module {module} (func $f (export "main")))"#));
    assert!(compile("(memory 1024)").is_ok());
    assert!(matches!(
        compile("(memory 1025)"),
        Err(Error::Check(CheckError::MemoryAboveLimit { .. }))
    ));
    let (memory, table) = (TrapCode::MemoryOutOfBounds, TrapCode::TableOutOfBounds);
    let data = r#"(memory 1) (data (i32.const 65535) "ab")"#;
    for (module, trap) in [
        ("(memory 1) (data (i32.const 65536) \"\")", None),
        ("(memory 1) (data (i32.const 65537) \"\")", Some(memory)),
        ("(memory 1) (data (i32.const -1) \"\")", Some(memory)),
        (data, Some(memory)),
        ("(table 2 funcref) (elem (i32.const 1) $f)", None),
        ("(table 2 funcref) (elem (i32.const 2))", None),
        ("(table 2 funcref) (elem (i32.const 3))", Some(table)),
        ("(table 2 funcref) (elem (i32.const 1) $f $f)", Some(table)),
        ("(table 2 funcref) (elem (i32.const -1) $f)", Some(table)),
        (
            &format!("{data} (table 2 funcref) (elem (i32.const 2) $f)"),
            Some(table),
        ),
    ] {
        assert_eq!(
            compile(module).unwrap().instantiation_trap(),
            trap,
            "{module}"
        );
    }
}

/// What an instantiation leaves of tables and segments: a declared element segment is as long as
/// none, an active one is dropped and keeps its length.
#[test]
fn tables_and_segments_hold_references_by_wasm_index() {
    let module = compile_with(
        &host::import_linker(),
        r#"(module (import "host" "tick" (func $tick (result i32)))
            (type $unused (func (param externref funcref)))
            (memory 1) (data (i32.const 2) "ab") (data "cde")
            (table $calls 3 4 funcref) (table $any 1 externref)
            (elem (table $calls) (i32.const 1) func $main $tick)
            (elem funcref (ref.null func) (ref.func $main))
            (elem declare func $main)
            (func $main (export "main") (result i32) i32.const 0))"#,
    )
    .unwrap();
    let table = |entries, limit| Table { entries, limit };
    assert_eq!(
        module.tables(),
        [table(vec![0, 2, 1], 4), table(vec![0], 1024)]
    );
    assert_eq!(
        module.element_segments(),
        [
            Segment::dropped(2),
            Segment::passive(vec![0, 2]),
            Segment::dropped(0)
        ]
    );
    assert_eq!(
        module.data_segments(),
        [Segment::dropped(2), Segment::passive(b"cde".to_vec())]
    );
    assert_eq!(module.callee(0), None);
    assert_eq!(module.callee(1), Some(Callee::Import(0)));
    assert_eq!(module.callee(2), Some(Callee::Function(0)));
    assert_eq!(module.callee(3), None);
}

#[test]
fn instructions_on_tables_and_segments_name_them_in_a_record() {
    // r0 the param, r1 the reference
    assert_listing(
        r#"(module (memory 1) (data "ab") (table 1 funcref) (table $t 1 funcref)
          (elem (i32.const 0) $f) (elem func $f)
          (func $f (result i32) i32.const 0)
          (func (export "main") (param i32) (result i32) (local funcref)
            ref.func $f local.set 1
            local.get 0 local.get 1 table.set $t
            local.get 0 table.get $t ref.is_null drop
            local.get 0 local.get 0 local.get 0 table.init $t 1
            elem.drop 1
            local.get 0 local.get 0 local.get 0 table.copy $t 0
            local.get 0 local.get 0 local.get 0 memory.init 0
            data.drop 0
            local.get 0 local.get 1 local.get 0 table.fill $t
            local.get 1 local.get 0 table.grow $t drop
            table.size $t drop
            local.get 0 call_indirect $t (result i32)))"#,
        5,
        &[
            Const { dst: 1, value: 1 },
            TableSet {
                index: 0,
                value: 1,
                table: 1,
            },
            TableGet {
                dst: 2,
                index: 0,
                table: 1,
            },
            I32Eqz { dst: 2, src: 2 },
            TableInit {
                dst: 0,
                src: 0,
                len: 0,
            },
            Objects {
                table: 1,
                source: 1,
            },
            ElemDrop { segment: 1 },
            TableCopy {
                dst: 0,
                src: 0,
                len: 0,
            },
            Objects {
                table: 1,
                source: 0,
            },
            MemoryInit {
                dst: 0,
                src: 0,
                len: 0,
            },
            Objects {
                table: 0,
                source: 0,
            },
            DataDrop { segment: 0 },
            TableFill {
                dst: 0,
                value: 1,
                len: 0,
            },
            Objects {
                table: 1,
                source: 0,
            },
            TableGrow {
                dst: 2,
                value: 1,
                delta: 0,
            },
            Objects {
                table: 1,
                source: 0,
            },
            TableSize { dst: 2, table: 1 },
            CallTable {
                sig: 0,
                base: 2,
                index: 0,
            },
            Objects {
                table: 1,
                source: 0,
            },
            Return { base: 2, count: 1 },
        ],
    );
}

/// A pair of adjacent locals that are the two halves is read in place; anything else is put
/// together first.
#[test]
fn wide_arithmetic_reads_adjacent_halves_in_place() {
    // r0 to r3 the first number, r4 to r7 the second
    assert_listing(
        r#"(module (func (export "main") (param i64 i64 i64 i64) (result i64 i64)
            local.get 0 local.get 1 local.get 2 local.get 3 i64.add128
            local.get 1 local.get 0 i64.sub128))"#,
        16,
        &[
            I64Add128 {
                dst: 8,
                lhs: 0,
                rhs: 4,
            },
            Move64 { dst: 12, src: 2 },
            Move64 { dst: 14, src: 0 },
            I64Sub128 {
                dst: 8,
                lhs: 8,
                rhs: 12,
            },
            Return { base: 8, count: 4 },
        ],
    );
    assert_listing(
        r#"(module (func (export "main") (param i64 i64) (result i64 i64)
            local.get 0 local.get 1 i64.mul_wide_u))"#,
        8,
        &[
            I64MulWideU {
                dst: 4,
                lhs: 0,
                rhs: 2,
            },
            Return { base: 4, count: 4 },
        ],
    );
}

/// An import has no function of its own among a module's functions, so one that is an entry gets
/// one, behind the others.
#[test]
fn an_import_as_the_entry_is_called_in_place_of_a_function_around_it() {
    let module = compile_with(
        &host::import_linker(),
        r#"(module (import "host" "split" (func $split (param i64) (result i32 i64)))
            (func) (export "main" (func $split)))"#,
    )
    .unwrap();
    assert_eq!(
        (module.entries(), module.functions().len()),
        (&[Some(1)][..], 2)
    );
    let around = &module.functions()[1];
    assert_eq!(
        code(&module, around),
        [ReturnCallHost { import: 0, base: 0 }]
    );
    assert_eq!((around.params(), around.results()), (2, 3));
    assert_eq!(around.registers(), 3);
}

#[test]
fn a_module_has_the_entries_it_exports_of_those_asked_for() {
    let entries = |exports: &str| {
        let wat = format!("(module (func $f) (func $g) {exports})");
        let module = Module::compile(
            &wat::parse_str(wat).unwrap(),
            Entry::AnyOf(&["main", "deploy"]),
            1,
            N_DEFAULT_MAX_CODE_LEN,
            &ImportLinker::default(),
            None,
            Source::LeftOut,
        )
        .unwrap()
        .module;
        module.entries().to_vec()
    };
    let (main, deploy) = (
        r#"(export "main" (func $g))"#,
        r#"(export "deploy" (func $f))"#,
    );
    assert_eq!(entries(""), [None, None]);
    assert_eq!(entries(main), [Some(1), None]);
    assert_eq!(entries(deploy), [None, Some(0)]);
    let both = format!("{main} {deploy}");
    assert_eq!(entries(&both), [Some(1), Some(0)]);
}

#[test]
fn a_module_can_have_no_function_at_all() {
    let wasm = wat::parse_str("(module)").unwrap();
    let compile = |entry| {
        Module::compile(
            &wasm,
            entry,
            1,
            N_DEFAULT_MAX_CODE_LEN,
            &ImportLinker::default(),
            None,
            Source::LeftOut,
        )
        .map(|compiled| compiled.module)
    };
    let module = compile(Entry::AnyOf(&["main", "deploy"])).unwrap();
    assert_eq!(module.functions(), []);
    assert!(matches!(
        compile(Entry::Named("main")),
        Err(Error::MissingEntry)
    ));
}

/// Indices past 16 bits: of a function called, of a global cell and of an import.
#[test]
fn indices_have_32_bits() {
    let functions = "(func $callee (result i32) i32.const 5)";
    let module = compile(&format!(
        r#"(module {} {functions} (func (export "main") (result i32) call $callee))"#,
        "(func)".repeat(1 << 16)
    ))
    .unwrap();
    assert_eq!(
        code(&module, main(&module))[0],
        Call {
            func: 1 << 16,
            base: 0
        }
    );
    assert_eq!(Module::decode(&module.encode()).unwrap(), module);
    let module = compile(&format!(
        r#"(module {} (global $last (mut i32) (i32.const 7))
            (func (export "main") (result i32) global.get $last))"#,
        "(global (mut i64) (i64.const 1))".repeat(1 << 15)
    ))
    .unwrap();
    assert_eq!(
        code(&module, main(&module))[0],
        GlobalGet {
            dst: 0,
            cell: 1 << 16
        }
    );
    let module = compile_with(
        &host::import_linker(),
        &format!(
            r#"(module {} (import "host" "tick" (func $last (result i32)))
                (func (export "main") (result i32) call $last))"#,
            r#"(import "host" "tick" (func (result i32)))"#.repeat(1 << 16)
        ),
    )
    .unwrap();
    assert_eq!(
        code(&module, main(&module))[0],
        CallHost {
            import: 1 << 16,
            base: 0
        }
    );
}

#[test]
fn rejects_a_module_without_the_entry_export() {
    assert!(matches!(
        compile(r#"(module (func (export "other")))"#),
        Err(Error::MissingEntry)
    ));
}

#[test]
fn rejects_invalid_wasm() {
    assert!(matches!(
        compile(r#"(module (func (export "main") (result i32)))"#),
        Err(Error::Wasm(_))
    ));
}

#[test]
fn bounds_the_instructions_of_all_functions_together() {
    let wasm = wat::parse_str(
        r#"(module (func $add (param i32) (result i32) (i32.add (local.get 0) (i32.const 1)))
            (func (export "main") (result i32) (call $add (i32.const 1))))"#,
    )
    .unwrap();
    let compile = |code_limit| {
        Module::compile(
            &wasm,
            "main",
            N_DEFAULT_MAX_MEMORY_PAGES,
            code_limit,
            &ImportLinker::default(),
            None,
            Source::LeftOut,
        )
        .map(|compiled| compiled.module)
    };
    let module = compile(N_DEFAULT_MAX_CODE_LEN).unwrap();
    let functions = module.functions().iter();
    let needed: usize = functions.map(|f| module.code(f).len()).sum();
    assert_eq!(compile(needed as u32).unwrap(), module);
    assert!(matches!(
        compile(needed as u32 - 1),
        Err(Error::ModuleTooLarge)
    ));
}

/// The function around an imported entry counts too.
#[test]
fn bounds_the_functions_around_imports_as_well() {
    let wasm = wat::parse_str(
        r#"(module (import "host" "tick" (func $tick (result i32))) (func)
            (export "main" (func $tick)))"#,
    )
    .unwrap();
    let linker = host::import_linker();
    let compile = |limit| Module::compile(&wasm, "main", 1, limit, &linker, None, Source::LeftOut);
    assert!(compile(2).is_ok());
    assert!(matches!(compile(1), Err(Error::ModuleTooLarge)));
}

#[test]
fn stops_at_the_limit_where_branches_carry_many_values() {
    // Each `br_if` is four bytes of Wasm and moves the 1000 values above the constant.
    let results = "i32 ".repeat(1000);
    let function = format!(
        "(func (result {results}) (block (result {results}) i32.const 0 call $many {} br 0))",
        "i32.const 0 br_if 0 ".repeat(60)
    );
    let wat = format!(
        r#"(module (func $many (result {results}) {}) {} (func (export "main")))"#,
        "i32.const 1 ".repeat(1000),
        function.repeat(40)
    );
    assert!(matches!(compile(&wat), Err(Error::ModuleTooLarge)));
}

/// The longest function whose comparisons are joined to their branches has a target of 65,535.
#[test]
fn a_comparison_is_joined_to_its_branch_as_far_as_its_target_reaches() {
    let main_code = |steps| {
        let steps = "local.get 0 i32.const 3 i32.add local.set 0 ".repeat(steps);
        let wat = format!(
            r#"(module (func (export "main") (param i32) (result i32)
              block local.get 0 i32.const 100 i32.gt_s br_if 0 {steps} end local.get 0))"#
        );
        let module = compile(&wat).unwrap();
        code(&module, main(&module))
    };
    let near = main_code(65_534);
    let mut joined = BrGtSImm {
        lhs: 0,
        rhs: 100,
        target: 65_535,
    };
    assert_eq!((near.len(), near[0]), (65_536, joined));
    let far = main_code(65_535);
    let compares = I32GtSImm {
        dst: 1,
        lhs: 0,
        rhs: 100,
    };
    let branches = BrNez {
        cond: 1,
        target: 65_537,
    };
    assert_eq!((far.len(), &far[..2]), (65_538, &[compares, branches][..]));
    let refused = joined.set_target(65_536);
    assert!(
        matches!(refused, Err(Error::TargetOutOfReach { target: 65_536 })),
        "{refused:?}"
    );
}

/// No function has more registers than all open frames have together: 8,192 and thirteen.
#[test]
fn rejects_a_function_past_the_register_bound() {
    let locals = |count: usize| {
        let locals = " i32".repeat(count);
        compile(&format!(
            r#"(module (func) (func (export "main") (local{locals})))"#
        ))
    };
    let registers = |module: &Module| main(module).registers();
    assert_eq!(registers(&locals(8205).unwrap()), 8205);
    let refused = |result: Result<Module, Error>, function, registers| match result {
        Err(Error::TooManyRegisters {
            function: found,
            registers: needed,
        }) => assert_eq!((found, needed), (function, registers)),
        other => panic!("{other:?}"),
    };
    refused(locals(8206), 1, 8206);
    // 50,000 is the most that the validator takes
    refused(locals(50_000), 1, 8206);
    let operands = |height: usize| {
        let (pushes, drops) = ("local.get 0 ".repeat(height), "drop ".repeat(height));
        compile(&format!(
            r#"(module (func (export "main") (param i64) {pushes} {drops}))"#
        ))
    };
    // the param and each value are two registers
    assert_eq!(registers(&operands(4101).unwrap()), 8204);
    refused(operands(4102), 0, 8206);
}

/// Names of the entries that a chain asks for: the types of each go by its kind.
#[test]
fn an_entry_has_a_type_of_its_kind() {
    let compile = |wat: &str, entry: Entry| {
        let wasm = wat::parse_str(wat).unwrap();
        let linker = host::import_linker();
        Module::compile(&wasm, entry, 1, 100, &linker, None, Source::LeftOut)
    };
    let takes = |ty: &str, entry: Entry| {
        let wat = format!(r#"(module (table 1 funcref) (func (export "main") {ty} unreachable))"#);
        match compile(&wat, entry) {
            Ok(_) => true,
            Err(Error::EntryType(name)) if name == "main" => false,
            Err(other) => panic!("{other}"),
        }
    };
    const NOTHING: &[(&[WasmType], &[WasmType])] = &[(&[], &[]), (&[], &[I32])];
    let typed = &[
        ("main", &[(&[I32, I32][..], &[I32][..])][..]),
        ("deploy", NOTHING),
    ];
    for (ty, named, contract, runtime) in [
        ("", true, true, false),
        ("(param i32 i32) (result i32)", true, false, true),
        ("(param i32 i64) (result i32)", true, false, false),
        ("(param i32 i32)", true, false, false),
        ("(result i32)", true, false, false),
        ("(param i64 f32) (result f64 i32)", true, false, false),
        ("(param funcref)", false, false, false),
        ("(result externref)", false, false, false),
    ] {
        assert_eq!(takes(ty, Entry::Named("main")), named, "{ty}");
        assert_eq!(
            takes(ty, Entry::AnyOf(&["main", "deploy"])),
            contract,
            "{ty}"
        );
        assert_eq!(takes(ty, Entry::Typed(typed)), runtime, "{ty}");
    }
    let deploy = |ty: &str| {
        let wat = format!(r#"(module (func (export "deploy") {ty} unreachable))"#);
        compile(&wat, Entry::Typed(typed))
    };
    for ty in ["", "(result i32)"] {
        assert_eq!(deploy(ty).unwrap().module.entries(), [None, Some(0)]);
    }
    let error = deploy("(param i32)").unwrap_err();
    assert!(
        matches!(&error, Error::EntryType(name) if name == "deploy"),
        "{error}"
    );
    // an import as an entry is held to the same
    let import = r#"(module (import "host" "split" (func $split (param i64) (result i32 i64)))
        (export "main" (func $split)))"#;
    assert!(matches!(
        compile(import, Entry::Typed(typed)),
        Err(Error::EntryType(_))
    ));
}

/// Equal types count each, as they stand in the Wasm.
#[test]
fn rejects_a_module_past_the_bound_on_types() {
    let types = |count: u32| {
        // with that of `main`
        let types = "(type (func))".repeat(count as usize - 1);
        compile(&format!(
            r#"(module {types} (type $main (func (param i32))) (func (export "main") (type $main)))"#
        ))
    };
    assert_eq!(types(MAX_TYPES).unwrap().signatures().len(), 2);
    let error = types(MAX_TYPES + 1).unwrap_err();
    assert!(
        matches!(error, Error::TooManyTypes { types: 4097 }),
        "{error}"
    );
}

/// The last section of the name counts, also an empty one; a section behind the code is one too.
#[test]
fn the_constructor_params_are_those_of_the_last_input_section() {
    let compile = |before: &str, behind: &str| -> Compiled {
        let wat = format!(r#"(module {before} (func (export "main")) {behind})"#);
        let wasm = wat::parse_str(wat).unwrap();
        let linker = ImportLinker::default();
        Module::compile(&wasm, "main", 1, 9, &linker, None, Source::LeftOut).unwrap()
    };
    let section = |name: &str, bytes: &str| format!(r#"(@custom "{name}" (after last) "{bytes}")"#);
    let first = r#"(@custom "input" (before first) "first")"#;
    let none = compile("", "");
    assert!(none.constructor_params.is_empty());
    let other = section("inputs", "x");
    for (before, behind, params) in [
        ("", other.clone(), ""),
        (first, String::new(), "first"),
        (first, section("input", "last") + &other, "last"),
        (first, section("input", ""), ""),
    ] {
        let compiled = compile(before, &behind);
        assert_eq!(compiled.constructor_params, params.as_bytes());
        assert_eq!(compiled.module, none.module);
    }
}

const EVERY_CHARGE: FuelConfig = FuelConfig {
    bulk_operations: true,
    params_and_locals: true,
    host_schedules: true,
};

fn compile_metered(
    import_linker: &ImportLinker,
    wat: &str,
    fuel: FuelConfig,
) -> Result<Module, Error> {
    Module::compile(
        &wat::parse_str(wat).unwrap(),
        "main",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        import_linker,
        Some(fuel),
        Source::LeftOut,
    )
    .map(|compiled| compiled.module)
}

fn assert_metered_listing(wat: &str, expected: &[Instruction]) {
    let module = compile_metered(&host::import_linker(), wat, EVERY_CHARGE).unwrap();
    assert_eq!(code(&module, main(&module)), expected);
}

#[test]
fn a_loop_pays_at_its_head_and_the_code_behind_a_branch_on_its_own() {
    assert_metered_listing(
        FIB,
        &[
            // the entry, one param and three locals; the constant and the set
            Fuel { cost: 1 + 4 + 2 },
            Const { dst: 2, value: 1 },
            // the loop's head, up to the branch out
            Fuel { cost: 3 },
            BrEqz {
                cond: 0,
                target: 10,
            },
            Fuel {
                cost: 4 + 4 + 4 + 1,
            },
            I32Add {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            Move { dst: 1, src: 2 },
            Move { dst: 2, src: 3 },
            I32AddImm {
                dst: 0,
                lhs: 0,
                rhs: -1,
            },
            Br { target: 2 },
            Fuel { cost: 1 },
            Return { base: 1, count: 1 },
        ],
    );
}

#[test]
fn each_arm_of_an_if_and_the_code_after_it_pay_on_their_own() {
    // the comparison is still fused with the branch
    assert_metered_listing(
        r#"(module (memory 1) (func (export "main") (param i32 i64) (result i32)
            local.get 0 i32.const 3 i32.lt_s if (result i32) i32.const 4 else
            i32.const 0 i32.load end
            block end nop drop i32.const 5))"#,
        &[
            Fuel { cost: 1 + 3 + 4 },
            BrGeSImm {
                lhs: 0,
                rhs: 3,
                target: 5,
            },
            Fuel { cost: 1 },
            Const { dst: 3, value: 4 },
            Br { target: 8 },
            Fuel { cost: 1 + 2 },
            Const { dst: 3, value: 0 },
            I32Load {
                dst: 3,
                base: 3,
                offset: 0,
            },
            Fuel { cost: 1 },
            Const { dst: 3, value: 5 },
            Return { base: 3, count: 1 },
        ],
    );
}

#[test]
fn a_branch_that_moves_values_pays_before_it_and_the_code_behind_it_on_its_own() {
    assert_metered_listing(
        r#"(module (func (export "main") (param i32) (result i32)
            block (result i32)
              i32.const 7 local.get 0 local.get 0 br_if 0 i32.add
            end))"#,
        &[
            Fuel { cost: 1 + 1 + 4 },
            BrEqz { cond: 0, target: 4 },
            Move { dst: 1, src: 0 },
            Br { target: 6 },
            Fuel { cost: 1 },
            I32AddImm {
                dst: 1,
                lhs: 0,
                rhs: 7,
            },
            Return { base: 1, count: 1 },
        ],
    );
}

#[test]
fn what_v1_charges_nothing_for_is_not_charged() {
    let operators_only = FuelConfig::default();
    let wat = r#"(module (func (export "main") (param i64) (local i64 i32)
        block nop end block return end))"#;
    let charged = |fuel| {
        let module = compile_metered(&ImportLinker::default(), wat, fuel).unwrap();
        code(&module, main(&module))
    };
    let end = Return { base: 5, count: 0 };
    assert_eq!(charged(EVERY_CHARGE), [Fuel { cost: 1 + 2 + 2 }, end]);
    assert_eq!(charged(operators_only), [Fuel { cost: 1 }, end]);
}

#[test]
fn an_access_no_memory_can_hold_is_a_trap_that_ends_its_path() {
    let module = |memory: &str, access: &str| {
        format!(
            r#"(module (memory {memory}) (func (export "main") (param i32) (result i32)
                local.get 0 {access} drop i32.const 5))"#
        )
    };
    let trap = Trap {
        code: TrapCode::MemoryOutOfBounds,
    };
    for (memory, access) in [
        ("1 1", "i32.load offset=65533"),
        ("1", "i32.load16_u offset=0xffffffff"),
    ] {
        assert_metered_listing(&module(memory, access), &[Fuel { cost: 2 + 1 + 2 }, trap]);
        assert_listing(&module(memory, access), 2, &[trap]);
    }
    for (memory, access) in [
        ("1 1", "i32.load offset=65532"),
        // the page limit does not count
        ("1", "i32.load8_u offset=0xffffffff"),
        ("1 60000", "i32.load offset=0xe0000000"),
    ] {
        let module = compile(&module(memory, access)).unwrap();
        assert!(!code(&module, main(&module)).contains(&trap), "{access}");
    }
}

fn linker(schedule: SyscallFuelParams) -> ImportLinker {
    let mut linker = ImportLinker::default();
    let params = &[ValType::I32, ValType::I64, ValType::I32];
    linker.insert_function(ImportName::new("host", "f"), 7, schedule, params, &[]);
    linker
}

const IMPORTS_F: &str = r#"(module (import "host" "f" (func $f (param i32 i64 i32)))
    (func (export "main") (call $f (i32.const 1) (i64.const 2) (i32.const 3))))"#;

#[test]
fn an_import_carries_the_charges_of_its_calls() {
    let linear = |param_index| {
        SyscallFuelParams::LinearFuel(LinearFuelParams {
            base_fuel: 400,
            param_index,
            word_cost: 500,
        })
    };
    let quadratic = SyscallFuelParams::QuadraticFuel(QuadraticFuelParams {
        local_depth: 1,
        word_cost: 3,
        divisor: 512,
        fuel_denom_rate: 20,
    });
    let import = |schedule: &SyscallFuelParams, fuel| {
        let module = compile_metered(&linker(schedule.clone()), IMPORTS_F, fuel).unwrap();
        let import = module.imports()[0];
        (import.params_cost, import.schedule)
    };
    // the param's place counts words: an i64 before it takes two
    let linear_on = |param| HostSchedule::Linear {
        param,
        word_cost: 500,
        base: 400,
    };
    assert_eq!(import(&linear(1), EVERY_CHARGE), (4, linear_on(3)));
    assert_eq!(import(&linear(3), EVERY_CHARGE), (4, linear_on(0)));
    assert_eq!(
        import(&quadratic, EVERY_CHARGE),
        (
            4,
            HostSchedule::Quadratic {
                param: 3,
                word_cost: 3,
                divisor: 512,
                rate: 20
            },
        )
    );
    assert_eq!(
        import(&SyscallFuelParams::Const(9), EVERY_CHARGE),
        (4, HostSchedule::Const(9))
    );
    assert_eq!(
        import(&linear(1), FuelConfig::default()),
        (0, HostSchedule::None)
    );
}

#[test]
fn rejects_a_schedule_that_cannot_be_charged() {
    let refused =
        |schedule| compile_metered(&linker(schedule), IMPORTS_F, EVERY_CHARGE).unwrap_err();
    let linear = |param_index, word_cost| {
        SyscallFuelParams::LinearFuel(LinearFuelParams {
            base_fuel: 0,
            param_index,
            word_cost,
        })
    };
    // no such param, no param at all, and one that is no length
    for schedule in [
        linear(4, 1),
        linear(0, 1),
        linear(2, 1),
        SyscallFuelParams::Const(1 << 32),
    ] {
        let error = refused(schedule);
        assert!(matches!(error, Error::ImportSchedule(_)), "{error}");
    }
    // at its largest param, 2^22 words, one costs exactly 2^31 and the other more
    assert!(compile_metered(&linker(linear(1, 512)), IMPORTS_F, EVERY_CHARGE).is_ok());
    let error = refused(linear(1, 513));
    assert!(
        matches!(error, Error::Check(CheckError::ImportFuel { import: 0 })),
        "{error}"
    );
}
