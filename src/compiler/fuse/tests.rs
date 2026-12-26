use super::*;
use crate::{
    compiled_anew, CompilationConfig, ImportLinker, ImportName, RwasmModule, Stored,
    SyscallFuelParams,
};
use alloc::{collections::BTreeMap, format, string::String, sync::Arc, vec, vec::Vec};

/// Each fused operation with its run.
pub(crate) fn runs() -> Vec<(Opcode, Vec<Opcode>)> {
    let get = LocalGet(9);
    let constant = I32Const(8u32.into());
    let add = [get, constant, I32Add];
    let run = |first: &[Opcode], rest: &[Opcode]| [first, rest].concat();
    vec![
        (FusedGetConstAdd(9), add.to_vec()),
        (FusedGetConstAddSet(9), run(&add, &[LocalSet(7)])),
        (FusedGetConstAddTee(9), run(&add, &[LocalTee(7)])),
        (FusedGetConstAddLoad(9), run(&add, &[I32Load(7)])),
        (FusedGetLoad(9), vec![get, I32Load(8)]),
        (FusedGetLoadSet(9), vec![get, I32Load(8), LocalSet(7)]),
        (FusedGetLoadGet(9), vec![get, I32Load(8), LocalGet(7)]),
        (FusedGetLoad8(9), vec![get, I32Load8U(8)]),
        (FusedGetGet(9), vec![get, LocalGet(8)]),
        (FusedGetGetStore(9), vec![get, LocalGet(8), I32Store(7)]),
        (FusedGetGetAdd(9), vec![get, LocalGet(8), I32Add]),
        (FusedGetConst64(9), vec![get, I64Const32S(8u32.into())]),
        (FusedConstAdd(8u32.into()), vec![constant, I32Add]),
        (
            FusedConstAddSet(8u32.into()),
            vec![constant, I32Add, LocalSet(7)],
        ),
        (
            FusedConstAddTee(8u32.into()),
            vec![constant, I32Add, LocalTee(7)],
        ),
        (FusedConstAnd(8u32.into()), vec![constant, I32And]),
        (FusedSetGet(9), vec![LocalSet(9), LocalGet(8)]),
        (FusedTeeGet(9), vec![LocalTee(9), LocalGet(8)]),
        (
            FusedBrIfNezFuel(9.into()),
            vec![BrIfNez(9.into()), ConsumeFuel(8)],
        ),
        (FusedNeBrIfNez, vec![I32Ne, BrIfNez(8.into())]),
        (FusedLtUBrIfNez, vec![I32LtU, BrIfNez(8.into())]),
        (FusedDropStore, vec![Drop, I32Store(8)]),
    ]
}

/// Every run becomes its operation, at the end of the code too, and none that is cut short. What is
/// replaced comes back whole from [`Opcode::unfused`], and nothing else in the run changes but where
/// a run of its own begins.
#[test]
fn a_run_becomes_one_operation_in_the_place_of_its_first() {
    let runs = runs();
    let codes: Vec<_> = runs.iter().map(|(fused, _)| fused.code()).collect();
    assert_eq!(codes, (2022..2044).collect::<Vec<_>>());
    for (fused, run) in &runs {
        for behind in [&[][..], &[Return]] {
            let code = [run, behind].concat();
            let mut ready = code.clone();
            fuse(&mut ready);
            assert_eq!(ready[0], *fused);
            let unfused: Vec<_> = ready.iter().map(|operation| operation.unfused()).collect();
            assert_eq!(unfused, code);
        }
        let mut short = run[..run.len() - 1].to_vec();
        fuse(&mut short);
        assert_ne!(short[0].code(), fused.code());
    }
}

/// The interpreter reads the operand of an operation inside a run without looking which it is.
#[test]
fn an_operand_is_read_where_it_stands() {
    for (_, run) in runs() {
        for fused in [false, true] {
            let mut code = run.clone();
            if fused {
                fuse(&mut code);
            }
            let ip = crate::InstructionPtr::new(code.as_ptr());
            for (distance, operation) in run.iter().enumerate().skip(1) {
                if matches!(operation, I32Add | I32And) {
                    continue;
                }
                // SAFETY: all the others in a run have an operand of 32 bits.
                assert_eq!(unsafe { ip.operand(distance) }, operation.aux_value());
            }
        }
    }
}

/// The rule by which a run is fused, over the Wasm modules of the directory `MODULES`: it begins at
/// 0.1 % or more of the operations in at least half of them.
#[test]
#[ignore = "needs a directory of Wasm modules, contracts and other programs: MODULES=<directory>"]
fn the_runs_are_common_in_a_set_of_modules() {
    let directory = std::env::var("MODULES").expect("MODULES=<directory>");
    let mut paths: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    let mut shares: BTreeMap<String, Vec<f64>> = runs()
        .iter()
        .map(|(fused, _)| (format!("{fused:#}"), vec![]))
        .collect();
    for path in &paths {
        let ready = ready(&std::fs::read(path).unwrap());
        let count = ready.code_section.len() as f64;
        println!("{} has {count} operations", path.display());
        for (name, shares) in &mut shares {
            let is_it = |operation: &&Opcode| format!("{operation:#}") == *name;
            let begins = ready.code_section.iter().filter(is_it).count();
            shares.push(100.0 * begins as f64 / count);
        }
    }
    let mut rare = vec![];
    for (name, shares) in &shares {
        let common = shares.iter().filter(|share| **share >= 0.1).count();
        println!("{name:22} {common:2} of {:2}: {shares:.2?}", paths.len());
        if 2 * common < paths.len() {
            rare.push(name);
        }
    }
    assert!(!paths.is_empty() && rare.is_empty(), "{rare:?}");
}

/// The module as it runs. Only its code matters, so the linker knows whatever the module imports.
fn ready(wasm: &[u8]) -> RwasmModule {
    use wasmparser::{CompositeInnerType, ExternalKind, Parser, Payload, TypeRef};
    let mut linker = ImportLinker::default();
    let (mut types, mut names, mut entries) = (vec![], vec![], vec![]);
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.unwrap() {
            Payload::TypeSection(section) => {
                for ty in section
                    .into_iter()
                    .flat_map(|group| group.unwrap().into_types())
                {
                    if let CompositeInnerType::Func(ty) = ty.composite_type.inner {
                        types.push(ty);
                    }
                }
            }
            Payload::ImportSection(section) => {
                for import in section.into_imports().map(Result::unwrap) {
                    let TypeRef::Func(ty) = import.ty else {
                        continue;
                    };
                    let name = (import.module, import.name);
                    if names.contains(&name) {
                        continue;
                    }
                    names.push(name);
                    let ty = &types[ty as usize];
                    linker.insert_function(
                        ImportName::new(import.module, import.name),
                        names.len() as u32,
                        SyscallFuelParams::default(),
                        ty.params().to_vec().leak(),
                        ty.results().to_vec().leak(),
                    );
                }
            }
            Payload::ExportSection(section) => {
                let exports = section.into_iter().map(Result::unwrap);
                let functions = exports.filter(|export| export.kind == ExternalKind::Func);
                entries.extend(functions.map(|export| export.name));
            }
            _ => {}
        }
    }
    let is_entry = |name: &&&str| ["main", "_start", "__main_argc_argv"].contains(*name);
    let entry = entries.iter().find(is_entry).or(entries.first());
    let config = CompilationConfig::default()
        .with_entrypoint_name((*entry.expect("an exported function")).into())
        .with_import_linker(Arc::new(linker))
        .with_allow_malformed_entrypoint_func_type(true)
        .with_allow_start_section(true)
        .with_allow_func_ref_function_types(true)
        .with_max_allowed_memory_pages(65536)
        .with_max_code_len(100_000_000)
        .with_max_allowed_function_types(100_000)
        .with_default_imported_global_value(1i64);
    let stored = RwasmModule::compile(config.clone(), wasm).unwrap().0;
    compiled_anew(Stored::Module(&stored), [config]).unwrap()
}
