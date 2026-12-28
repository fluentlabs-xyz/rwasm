//! What a module may have is one decision for the machine of v2 and for compiled code, and both
//! hold a run to it.

mod common;

use common::{no_host, Both, Ended, FUEL};
use rwasm::{
    v2::Error, ImportLinker, TrapCode, Value, N_BYTES_PER_MEMORY_PAGE, N_DEFAULT_MAX_CODE_LEN,
    N_DEFAULT_MAX_MEMORY_PAGES, N_MAX_TABLE_SIZE,
};

fn compile(wat: &str) -> Result<Both, Error> {
    Both::new(&wat::parse_str(wat).unwrap(), ImportLinker::default())
}

/// `main(param)`, which gives an i32.
fn run(both: &Both, param: i32) -> Ended {
    both.run(no_host, &[Value::I32(param)], &[Value::I32(-7)], Some(FUEL))
}

#[test]
fn a_table_has_no_more_than_the_cap() {
    let table = |size: u32| {
        compile(&format!(
            r#"(module (table {size} funcref)
              (func (export "main") (param i32) (result i32) (table.size 0)))"#
        ))
    };
    assert!(table(N_MAX_TABLE_SIZE + 1).is_err());
    let ended = run(&table(N_MAX_TABLE_SIZE).unwrap(), 0);
    assert_eq!(ended.end, Ok(vec![Value::I32(N_MAX_TABLE_SIZE as i32)]));
}

/// A declared maximum above the cap, and above what an i32 holds, says nothing.
#[test]
fn a_table_grows_up_to_the_cap() {
    let both = compile(
        r#"(module (table 1 3000000000 funcref)
          (func (export "main") (param i32) (result i32)
            (table.grow 0 (ref.null func) (local.get 0))))"#,
    )
    .unwrap();
    let mut instances = both.instances(no_host, Some(FUEL));
    let left = N_MAX_TABLE_SIZE as i32 - 1;
    for (delta, before) in [(left + 1, -1), (i32::MAX, -1), (left, 1), (1, -1)] {
        let ended = instances.run(&[Value::I32(delta)], &[Value::I32(0)]);
        assert_eq!(ended.end, Ok(vec![Value::I32(before)]), "{delta}");
    }
}

/// The limit is the one a module is compiled with, for its first pages and for `memory.grow`.
#[test]
fn a_memory_has_no_more_pages_than_the_limit() {
    let wasm = |pages: u32| {
        wat::parse_str(format!(
            r#"(module (memory (export "memory") {pages})
              (func (export "main") (param i32) (result i32) (memory.grow (local.get 0))))"#
        ))
        .unwrap()
    };
    let compile = |pages, limit| {
        let linker = ImportLinker::default();
        Both::with_limits(&wasm(pages), linker, limit, N_DEFAULT_MAX_CODE_LEN)
    };
    for limit in [2, N_DEFAULT_MAX_MEMORY_PAGES] {
        assert!(compile(limit + 1, limit).is_err());
        let both = compile(limit - 1, limit).unwrap();
        let mut instances = both.instances(no_host, Some(FUEL));
        let before = limit as i32 - 1;
        for (delta, expected) in [(2, -1), (1, before), (1, -1), (0, before + 1)] {
            let ended = instances.run(&[Value::I32(delta)], &[Value::I32(0)]);
            assert_eq!(ended.end, Ok(vec![Value::I32(expected)]));
        }
        let bytes = instances.run(&[Value::I32(0)], &[Value::I32(0)]).memory;
        assert_eq!(bytes.len(), (limit * N_BYTES_PER_MEMORY_PAGE) as usize);
    }
}

/// A branch that keeps values takes instructions of its own, so the code can be far longer than the
/// Wasm: a megabyte with a `br_table` could ask for gigabytes.
#[test]
fn code_stops_at_its_limit() {
    // `targets` blocks of 1000 results each, and `entries` branches to them that drop a value
    let wasm = |targets: usize, entries: usize| {
        let entries: String = (0..entries).map(|i| format!(" {}", i % targets)).collect();
        wat::parse_str(format!(
            r#"(module (func (export "main") (param i32) (result i32)
              {open} (i32.const 7) {values} (local.get 0) (br_table {entries} 0) {close}
              {drops}))"#,
            open = format!("(block (result {})", " i32".repeat(1000)).repeat(targets),
            values = "(i32.const 1)".repeat(1000),
            close = ")".repeat(targets),
            drops = "drop ".repeat(999),
        ))
        .unwrap()
    };
    let compile = |wasm: &[u8], limit| {
        let linker = ImportLinker::default();
        Both::with_limits(wasm, linker, N_DEFAULT_MAX_MEMORY_PAGES, limit)
    };
    let expanding = wasm(1000, 1000);
    let error = compile(&expanding, 10_000).err().expect("it is too long");
    assert!(matches!(error, Error::ModuleTooLarge), "{error}");
    assert!(compile(&expanding, 3_000_000).is_ok());
    // entries of one target share its instructions
    let sharing = compile(&wasm(1, 100_000), 210_000).unwrap();
    for index in [0, 50_000, 99_999, 100_000, 7_000_000, -1] {
        assert_eq!(run(&sharing, index).end, Ok(vec![Value::I32(1)]), "{index}");
    }
}

/// The compiler takes no room of its own for the length of a constant expression.
#[test]
fn a_constant_expression_has_any_length() {
    const LENGTH: usize = 50_000;
    let chain = format!("i32.const 0{}", " i32.const 1 i32.add".repeat(LENGTH));
    let both = compile(&format!(
        r#"(module (memory (export "memory") 1) (table 2 funcref) (global $length i32 {chain})
          (data (offset {chain}) "\2a") (elem (offset i32.const 0 i32.const 1 i32.add) $main)
          (func $main (export "main") (param i32) (result i32)
            (i32.add (i32.load8_u (global.get $length))
              (ref.is_null (table.get 0 (local.get 0))))))"#
    ))
    .unwrap();
    assert_eq!(run(&both, 1).end, Ok(vec![Value::I32(42)]));
    assert_eq!(run(&both, 0).end, Ok(vec![Value::I32(43)]));
    assert_eq!(run(&both, 2).end, Err(TrapCode::TableOutOfBounds));
}

/// What the fuzzer found of modules whose limits or fuel once differed between the two.
#[test]
fn modules_of_the_fuzzer_end_alike() {
    let modules = [
        "(table 0 funcref) (memory (export \"memory\") 0) (func (export \"main\") (param i32))",
        "(table 1000 funcref) (table 1000 264955 externref) (memory (export \"memory\") 0 65341)
         (global i32 i32.const 1487) (func (export \"main\") (param i32))",
        "(memory (export \"memory\") 0) (global (mut i32) i32.const 621216000)
         (func (export \"main\") (param i32) (local f32 i64 i32))",
        "(table 610 funcref) (memory (export \"memory\") 1000 30470)
         (global i32 i32.const 0 i32.const 0 i32.mul) (func (export \"main\") (param i32))",
        "(memory (export \"memory\") 1023) (global (mut i32) i32.const 1024)
         (func (export \"main\") (param i32) global.get 0 i32.eqz if return end
          global.get 0 i32.const 1 i32.sub global.set 0 local.get 0 return_call 0)",
        "(memory (export \"memory\") 11 19286) (table 0 externref)
         (func (export \"main\") (param i32) f64.const 0x1.c7c7c7c7c7c7cp+968 table.size 0
          i64.extend_i32_s f32.const 0x1.f8f8f8p+121 unreachable)",
        "(table 159 586 externref) (memory (export \"memory\") 548 50607)
         (global (mut f32) f32.const -0x1.777776p-8)
         (elem declare externref (ref.null extern) (ref.null extern))
         (func (export \"main\") (param i32)) (data \"\\00\") (data (i32.const 0) \"\\00\")",
    ];
    for module in modules {
        let both = compile(&format!("(module {module})")).unwrap();
        both.run(no_host, &[Value::I32(0)], &[], Some(1_000_000));
    }
    let table = "(table 4473 476776 externref) (func (export \"main\") (result f64 f64 f32)
        (local i32) local.get 0 table.size 0 unreachable)";
    let error = compile(&format!("(module {table})")).err().unwrap();
    assert!(matches!(error, Error::Unsupported(_)), "{error}");
}
