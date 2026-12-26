use super::*;
use crate::{BranchOffset, CompilationConfig, RwasmModuleInner};
use alloc::vec;
use bincode::config;

/// Has all sections, a call of a helper of each shape, and a table of branches.
const WASM: &str = r#"(module
    (memory 1) (table 3 funcref) (elem (i32.const 0) 0 1)
    (data (i32.const 8) "\00asm\01\00\00\00\09")
    (func (param i64 i64) (result i64) local.get 0 local.get 1 i64.div_s)
    (func (param i32) (result i32)
        (block (block (block local.get 0 br_table 0 1 2) unreachable) unreachable)
        i64.const 5 i64.const 3000000000000 i64.lt_u)
    (func (export "main")
        i64.const 7 i64.const -2 call 0 i64.const 3 i64.mul drop
        i32.const 0 i32.const 8 i32.const 4 memory.copy))"#;

fn stored() -> RwasmModuleInner {
    let config = CompilationConfig::default().with_entrypoint_name("main".into());
    let wasm = wat::parse_str(WASM).unwrap();
    RwasmModule::compile(config, &wasm).unwrap().0.into()
}

fn ready(code: Vec<Opcode>) -> Option<Vec<Opcode>> {
    let mut module = RwasmModuleInner::default();
    module.code_section.instr = code;
    made_ready(module.into()).map(|module| module.code_section.instr.clone())
}

fn run(code: Vec<Opcode>) {
    let mut module = RwasmModuleInner::default();
    module.code_section.instr = code;
    let module = made_ready(module.into()).unwrap();
    let mut store = crate::RwasmStore::new(
        crate::ImportLinker::default().into(),
        (),
        crate::always_failing_syscall_handler,
        None,
        None,
    );
    crate::ExecutionEngine::new()
        .execute(&mut store, &module, &[], &mut [])
        .unwrap();
}

fn is_direct(operation: &Opcode) -> bool {
    (2000..2022).contains(&operation.code())
}

/// The place where each helper begins in `code`, with the helpers.
fn helpers(code: &[Opcode]) -> Vec<(usize, Snippet)> {
    let all = Helpers::new();
    let at = |at| Some((at, all.at(code, at as u32)?));
    (0..code.len()).filter_map(at).collect()
}

#[test]
fn only_helpers_and_runs_become_other_operations() {
    let stored = stored();
    let ready = made_ready(stored.clone().into()).unwrap();
    assert_eq!(
        ready.code_section.iter().filter(|it| is_direct(it)).count(),
        3
    );
    let mut inner = RwasmModuleInner::clone(&ready);
    for (own, stored) in inner
        .code_section
        .iter_mut()
        .zip(stored.code_section.iter())
    {
        #[cfg(not(feature = "memory-pool"))]
        {
            *own = own.unfused();
        }
        if own != stored {
            assert!(matches!(stored, Opcode::CallInternal(_)), "{stored:?}");
            *own = *stored;
        }
    }
    assert_eq!(inner, stored);
}

/// A helper with any one operation changed is run as it stands. So is a division whose core is no more
/// the compiler's.
#[test]
fn a_function_that_is_almost_a_helper_is_called() {
    let code = stored().code_section.instr;
    let found = helpers(&code);
    let operators: Vec<_> = found.iter().map(|(_, snippet)| *snippet).collect();
    assert_eq!(operators.len(), 3, "{operators:?}");
    let core = found[0].0
        + code[found[0].0..]
            .iter()
            .position(|it| matches!(it, Opcode::CallInternal(_)))
            .unwrap();
    let Opcode::CallInternal(core) = code[core] else {
        unreachable!()
    };
    let core = core as usize;
    let length = |snippet: Snippet| Helpers::new().0[snippet as usize].1.len();
    for (start, snippet) in found {
        let mut own = start..start + length(snippet);
        let of_the_core = match snippet {
            Snippet::I64DivS => core..core + length(Snippet::UDivMod64),
            _ => 0..0,
        };
        for at in own.by_ref().chain(of_the_core) {
            let mut code = code.clone();
            code[at] = match code[at] {
                Opcode::StackCheck(height) => Opcode::StackCheck(height + 1),
                Opcode::Return => Opcode::Drop,
                _ => Opcode::Return,
            };
            assert!(
                !helpers(&code).contains(&(start, snippet)),
                "{snippet:?} with {at} changed"
            );
        }
    }
    // cut off by the end of the code, and none at all
    assert_eq!(Helpers::new().at(&code[..core + 3], core as u32), None);
    assert_eq!(Helpers::new().at(&code, u32::MAX), None);
}

#[test]
fn a_jump_out_of_the_code_is_refused_and_one_to_its_edge_is_not() {
    use Opcode::*;
    // the operation under test stands at 1 of 6
    let with = |operation| {
        ready(vec![
            Unreachable,
            operation,
            Unreachable,
            Unreachable,
            Unreachable,
            Return,
        ])
    };
    let jumps: [fn(BranchOffset) -> Opcode; 3] = [Br, BrIfEqz, BrIfNez];
    for jump in jumps {
        for (offset, is_inside) in [
            (-1, true),
            (4, true),
            (-2, false),
            (5, false),
            (i32::MIN, false),
            (i32::MAX, false),
        ] {
            assert_eq!(with(jump(offset.into())).is_some(), is_inside, "{offset}");
        }
    }
    let calls: [fn(u32) -> Opcode; 2] = [CallInternal, ReturnCallInternal];
    for call in calls {
        for (function, is_inside) in [(0, true), (5, true), (6, false), (u32::MAX, false)] {
            assert_eq!(with(call(function)).is_some(), is_inside, "{function}");
        }
    }
    // the last of two targets lies three places on
    for (targets, is_inside) in [(0, true), (2, true), (3, false), (u32::MAX, false)] {
        assert_eq!(with(BrTable(targets)).is_some(), is_inside, "{targets}");
    }
}

/// A 32-bit machine cuts `4 * depth` off, and would find a cell of the stack at such a depth.
#[test]
fn a_local_whose_distance_overflows_32_bits_is_refused() {
    let accesses: [fn(u32) -> Opcode; 3] = [Opcode::LocalGet, Opcode::LocalSet, Opcode::LocalTee];
    for access in accesses {
        for (depth, is_sound) in [
            (0, true),
            ((1 << 30) - 1, true),
            (1 << 30, false),
            ((1 << 30) + 1, false),
            ((3 << 30) + 2, false),
            (u32::MAX, false),
        ] {
            let ready = ready(vec![access(depth), Opcode::Return]);
            assert_eq!(ready.is_some(), is_sound, "{depth}");
        }
    }
}

#[test]
fn a_word_that_names_a_table_has_to_be_there() {
    use Opcode::*;
    for operation in [CallIndirect(0), ReturnCallIndirect(0), TableInit(1)] {
        assert!(ready(vec![Return, operation]).is_none(), "{operation:?}");
        assert!(ready(vec![Return, operation, TableGet(0)]).is_some());
    }
}

#[test]
fn a_code_ends_in_a_return_or_the_mark_of_its_end() {
    use Opcode::*;
    for last in [Drop, ConsumeFuel(0), Br((-1).into()), BrTable(0), Call(0)] {
        let code = ready(vec![Return, last]).unwrap();
        assert_eq!(code, [Return, last, EndOfCode]);
    }
    assert_eq!(ready(vec![Drop, Return]).unwrap(), [Drop, Return]);
    assert_eq!(ready(vec![]).unwrap(), [EndOfCode]);
}

#[test]
#[should_panic(expected = "the code runs past its end")]
fn a_code_that_runs_past_its_end_ends_the_program() {
    run(vec![Opcode::Br(1.into()), Opcode::ConsumeFuel(0)]);
}

/// A table holds whatever number the module puts there.
#[test]
#[should_panic(expected = "a table names no function")]
fn a_call_of_a_function_that_is_none_ends_the_program() {
    use Opcode::*;
    run(vec![
        StackCheck(4),
        RefFunc(1000),
        I32Const(1u32.into()),
        TableGrow(0),
        Drop,
        I32Const(0u32.into()),
        CallIndirect(0),
        TableGet(0),
        Return,
    ]);
}

/// The codes of the operations that stand in a module only while it runs begin at 2000. None of them is
/// read, so no stored module brings one, and none is written.
#[test]
fn an_operation_of_a_running_module_has_no_encoding() {
    for code in 2000..2100u32 {
        let bytes = [code.to_le_bytes(), [1, 0, 0, 0]].concat();
        let decoded = bincode::decode_from_slice::<Opcode, _>(&bytes, config::legacy());
        assert!(decoded.is_err(), "{code} is read as {decoded:?}");
    }
    let in_memory = Snippet::ALL[..22].iter().map(|snippet| snippet.direct(7));
    let in_memory = in_memory.chain([Opcode::EndOfCode]);
    #[cfg(not(feature = "memory-pool"))]
    let in_memory = in_memory.chain(
        crate::compiler::fuse::tests::runs()
            .into_iter()
            .map(|(fused, _)| fused),
    );
    for operation in in_memory {
        assert!(operation.code() >= 2000, "{operation:?}");
        let encoded = bincode::encode_to_vec(operation, config::legacy());
        assert!(encoded.is_err(), "{operation:?} is written as {encoded:?}");
    }
}
