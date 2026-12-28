//! What ends before any code of a module runs, and modules that have none to run.

use super::*;
use crate::v2::Entry;

/// Under every limit around the charge for the initial memory: first the fuel runs out, then the
/// segment traps, and the trap has consumed that charge and no more.
#[test]
fn a_segment_that_does_not_fit_ends_the_instantiation() {
    let every_charge = FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    };
    for case in corpus::that_do_not_instantiate() {
        let wasm = wat::parse_str(&case.wat).unwrap();
        for fuel in [None, Some(FuelConfig::default()), Some(every_charge)] {
            let module = compile_with(&wasm, fuel);
            let instantiate = |limit| {
                let handler: HostHandler<Host> =
                    |caller, id, params, results| host::handler(caller, id, params, results);
                match Instance::with_fuel_limit(module.clone(), Host::default(), handler, limit) {
                    Err(Error::Instantiation { code, consumed }) => (code, consumed),
                    _ => panic!("{}: instantiated under {limit:?}", case.name),
                }
            };
            let (trap, consumed) = instantiate(None);
            assert_ne!(trap, TrapCode::OutOfFuel, "{}", case.name);
            let pays = fuel == Some(every_charge) && module.memory().initial_pages > 0;
            assert_eq!(consumed > 0, pays, "{}", case.name);
            assert_eq!(instantiate(Some(consumed)), (trap, consumed));
            if pays {
                let below = instantiate(Some(consumed - 1));
                assert_eq!(below, (TrapCode::OutOfFuel, 0));
            }
        }
    }
}

#[test]
fn a_module_without_an_entry_runs_nothing() {
    let wasm = wat::parse_str(
        r#"(module (memory 3) (data (i32.const 7) "a") (func (export "other") unreachable))"#,
    )
    .unwrap();
    let module = Module::compile(
        &wasm,
        Entry::AnyOf(&["main", "deploy"]),
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &ImportLinker::default(),
        None,
        Source::LeftOut,
    )
    .unwrap()
    .module;
    let mut instance = Instance::new(module);
    for entry in 0..2 {
        let (result, counts) = instance.execute_counted(entry, &[], &mut []);
        assert!(matches!(result, Ok(Outcome::Ended)));
        assert_eq!(counts.entries, [0]);
    }
    let beyond = instance.execute(2, &[], &mut []);
    assert!(matches!(beyond, Err(Error::NoEntry { entry: 2 })));
    assert_eq!(instance.memory()[7], b'a');
    assert!(matches!(
        instance.execute(0, &[UntypedValue::from(1)], &mut []),
        Err(Error::ParamCount {
            expected: 0,
            given: 1
        })
    ));
}

/// The entry has the frame of an import, whose window is all it has, at the start of the stack.
#[test]
fn an_import_as_the_entry_gives_its_results() {
    let module = compile_wat(
        r#"(module (import "host" "split" (func $split (param i64) (result i32 i64)))
            (export "main" (func $split)))"#,
    );
    let mut instance = hosted(&module);
    assert_eq!(run_v2(&mut instance, &[5, 6]), Ok(vec![5, 6, 0]));
    assert_eq!(instance.data().calls.len(), 1);
}

/// Each entry runs its own function, on what the other left.
#[test]
fn the_host_chooses_the_entry() {
    let wasm = wat::parse_str(
        r#"(module (memory 1)
          (func (export "deploy") i32.const 0 i32.const 7 i32.store)
          (func (export "main") (param i32) (result i32) i32.const 0 i32.load local.get 0 i32.add))"#,
    )
    .unwrap();
    let entries = Entry::Typed(&[
        ("main", &[(&[WasmType::I32], &[WasmType::I32])]),
        ("deploy", &[(&[], &[])]),
    ]);
    let linker = ImportLinker::default();
    let compiled = Module::compile(&wasm, entries, 1, 99, &linker, None, Source::LeftOut);
    let mut instance = Instance::new(compiled.unwrap().module);
    let mut one = [UntypedValue::default()];
    assert_eq!(
        instance.execute(0, &untyped(&[1]), &mut one).unwrap(),
        Outcome::Ended
    );
    assert_eq!(typed(&one), [1]);
    assert_eq!(instance.execute(1, &[], &mut []).unwrap(), Outcome::Ended);
    assert_eq!(
        instance.execute(0, &untyped(&[1]), &mut one).unwrap(),
        Outcome::Ended
    );
    assert_eq!(typed(&one), [8]);
}

/// `main(len)` copies `len` items of a dropped segment that had three. Beyond the three it ends
/// before it pays for the copy, within them behind that.
#[test]
fn a_dropped_segment_has_no_items() {
    let program = |segment, drop, init| {
        wat::parse_str(format!(
            r#"(module (memory 1) (table 3 funcref) {segment}
              (func $f (export "main") (param i32)
                {drop} ({init} (i32.const 0) (i32.const 0) (local.get 0))))"#
        ))
        .unwrap()
    };
    for (segment, drop, init, trap) in [
        (
            r#"(data "abc")"#,
            "data.drop 0",
            "memory.init 0",
            TrapCode::MemoryOutOfBounds,
        ),
        (
            "(elem func $f $f $f)",
            "elem.drop 0",
            "table.init 0",
            TrapCode::TableOutOfBounds,
        ),
    ] {
        let charges = FuelConfig {
            bulk_operations: true,
            ..FuelConfig::default()
        };
        let end = |drop, len| {
            let module = compile_with(&program(segment, drop, init), Some(charges));
            let mut instance = Instance::new(module);
            let end = run_v2(&mut instance, &[len]);
            (end, instance.fuel_consumed())
        };
        assert_eq!(end("", 3).0, Ok(vec![]), "{init}");
        assert_eq!(end(drop, 0).0, Ok(vec![]), "{init}");
        let (within, paid) = end(drop, 3);
        assert_eq!(within, Err(trap), "{init}");
        let (beyond, before) = end(drop, 4);
        assert_eq!(beyond, Err(trap), "{init}");
        assert!(before < paid, "{init}: {before} and {paid}");
    }
}
