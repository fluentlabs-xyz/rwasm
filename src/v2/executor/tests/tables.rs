//! What ends before any code of a module runs, and modules that have none to run.

use super::*;
use crate::v2::Entry;

/// Under every limit around the charge for the initial memory: first the fuel runs out, then the
/// segment traps, and the trap has consumed that charge and no more.
#[test]
fn a_segment_that_does_not_fit_ends_the_instantiation_as_on_v1() {
    let every_charge = FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    };
    for case in corpus::that_do_not_instantiate() {
        let wasm = wat::parse_str(&case.wat).unwrap();
        for fuel in [None, Some(FuelConfig::default()), Some(every_charge)] {
            let pair =
                Pair::compile(&wasm, N_DEFAULT_MAX_MEMORY_PAGES, fuel, Helping::Plain).unwrap();
            let instantiate = |limit| {
                let handler: HostHandler<Host> =
                    |caller, id, params, results| host::handler(caller, id, params, results);
                let v2 = Instance::with_fuel_limit(&pair.v2, Host::default(), handler, limit);
                let Err(Error::Instantiation { code, consumed }) = v2 else {
                    panic!("{}: instantiated under {limit:?}", case.name);
                };
                let v1 = pair.instantiate_v1(limit).err();
                assert_eq!(Some(code), v1, "{} under {limit:?}", case.name);
                (code, consumed)
            };
            let (trap, consumed) = instantiate(None);
            assert_ne!(trap, TrapCode::OutOfFuel, "{}", case.name);
            let pays = fuel == Some(every_charge) && pair.v2.memory().initial_pages > 0;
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
        Care::Plain,
    )
    .unwrap();
    let mut instance = Instance::new(&module);
    let (result, counts) = instance.execute_counted(&[], &mut []);
    assert!(result.is_ok());
    assert_eq!(counts.entries, [0]);
    assert_eq!(instance.memory()[7], b'a');
    assert!(matches!(
        instance.execute(&[UntypedValue::from(1)], &mut []),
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
    let mut instance = instantiate_v2(&module);
    assert_eq!(run_v2(&mut instance, &[5, 6]), Ok(vec![5, 6, 0]));
    assert_eq!(instance.data().calls.len(), 1);
}
