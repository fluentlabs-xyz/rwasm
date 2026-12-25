//! What v1 takes of its two stacks, asked of v1's own compiler: a program must overflow where it
//! does there.

use crate::{
    compiler::snippets::Snippet,
    v2::{
        module::{Entry, Parts},
        BinaryOp, Error, FuelConfig, ValueType,
    },
    CompilationConfig, ImportLinker, ModuleParser, StateRouterConfig,
};
use alloc::sync::Arc;

/// v1's settings for what the caller of v2's compiler gives.
pub(super) fn config(
    entry: Entry<'_>,
    page_limit: u32,
    code_limit: u32,
    import_linker: &ImportLinker,
    fuel: Option<FuelConfig>,
) -> CompilationConfig {
    let charges = fuel.unwrap_or_default();
    let config = CompilationConfig::default();
    let config = match entry {
        Entry::Named(name) => config.with_entrypoint_name(name.into()),
        // the states and what tells them apart are the caller's: nothing here runs v1's code
        Entry::AnyOf(names) => config.with_state_router(StateRouterConfig {
            states: names.iter().map(|&name| (name.into(), 0)).collect(),
            opcode: None,
        }),
    };
    config
        .with_import_linker(Arc::new(import_linker.clone()))
        .with_max_allowed_memory_pages(page_limit)
        .with_max_code_len(code_limit)
        .with_consume_fuel(fuel.is_some())
        .with_consume_fuel_for_bulk_ops(charges.bulk_operations)
        .with_consume_fuel_for_params_and_locals(charges.params_and_locals)
        .with_builtins_consume_fuel(charges.host_schedules)
}

/// Compiles `wasm`, whose translation is `parts`, for v1 and sets the room of each function and
/// import.
///
/// v1's height counts the temporaries of single operators and of the moves before a branch, a rule
/// of v1's translator that nothing here repeats.
// DANGER: a room below v1's lets a program run on where v1 overflows, and the zkVM would prove that
// run. Compare with v1 at the last slot after any change: `testgen::corpus`, and `tests/care.rs` and
// `tests/stacks.rs` of the zkVM's lowering.
pub(super) fn set_rooms(
    parts: &mut Parts,
    wasm: &[u8],
    config: CompilationConfig,
) -> Result<(), Error> {
    let mut parser = ModuleParser::new(config);
    parser.parse(wasm)?;
    let signatures = &parts.signatures;
    let imports = parts
        .imports
        .iter_mut()
        .map(|import| (import.signature, &mut import.room));
    let functions = parts
        .functions
        .iter_mut()
        .map(|function| (function.signature, &mut function.room));
    for (height, (signature, room)) in parser
        .frame_heights()
        .into_iter()
        .zip(imports.chain(functions))
    {
        let params = signatures[usize::from(signature)].param_words();
        // v1 accepts no function past a `u16`
        *room = u16::try_from(params + height as usize).unwrap_or(u16::MAX);
    }
    Ok(())
}

/// The helper v1 calls for `op` on operands of type `ty`, if it calls one.
// DANGER: with a helper missing here neither the plain nor the careful program knows that v1 can
// overflow at `op`, and the zkVM would prove a run that v1 does not have.
pub(super) fn helper(ty: ValueType, op: BinaryOp) -> Option<Snippet> {
    match ty {
        ValueType::I32 => return None,
        ValueType::I64 => {}
    }
    Some(match op {
        BinaryOp::And | BinaryOp::Or | BinaryOp::Xor => return None,
        BinaryOp::Add => Snippet::I64Add,
        BinaryOp::Sub => Snippet::I64Sub,
        BinaryOp::Mul => Snippet::I64Mul,
        BinaryOp::DivS => Snippet::I64DivS,
        BinaryOp::DivU => Snippet::I64DivU,
        BinaryOp::RemS => Snippet::I64RemS,
        BinaryOp::RemU => Snippet::I64RemU,
        BinaryOp::Shl => Snippet::I64Shl,
        BinaryOp::ShrS => Snippet::I64ShrS,
        BinaryOp::ShrU => Snippet::I64ShrU,
        BinaryOp::Rotl => Snippet::I64RotL,
        BinaryOp::Rotr => Snippet::I64RotR,
        BinaryOp::Eq => Snippet::I64Eq,
        BinaryOp::Ne => Snippet::I64Ne,
        BinaryOp::LtS => Snippet::I64LtS,
        BinaryOp::LtU => Snippet::I64LtU,
        BinaryOp::GtS => Snippet::I64GtS,
        BinaryOp::GtU => Snippet::I64GtU,
        BinaryOp::LeS => Snippet::I64LeS,
        BinaryOp::LeU => Snippet::I64LeU,
        BinaryOp::GeS => Snippet::I64GeS,
        BinaryOp::GeU => Snippet::I64GeU,
    })
}
