//! What a metered module charges, in v1's amounts.

use crate::v2::{module::words, HostSchedule, Signature, WasmType};
use rwasm_fuel_policy::{FuelCosts, SyscallFuelParams};
use wasmparser::Operator;

/// The fuel of `operator`. It goes by the Wasm operator: one that emits nothing or a trap costs
/// what it does in v1.
#[inline(always)]
pub(super) fn operator_cost(operator: &Operator) -> u32 {
    use Operator as O;
    match operator {
        O::Nop
        | O::Drop
        | O::Unreachable
        | O::Block { .. }
        | O::Loop { .. }
        | O::Else
        | O::End
        | O::Return => 0,
        O::Call { .. }
        | O::CallIndirect { .. }
        | O::ReturnCall { .. }
        | O::ReturnCallIndirect { .. } => FuelCosts::CALL,
        O::GlobalGet { .. }
        | O::GlobalSet { .. }
        | O::MemorySize { .. }
        | O::MemoryGrow { .. }
        | O::MemoryCopy { .. }
        | O::MemoryFill { .. }
        | O::MemoryInit { .. }
        | O::DataDrop { .. }
        | O::TableGet { .. }
        | O::TableSet { .. }
        | O::TableSize { .. }
        | O::TableGrow { .. }
        | O::TableFill { .. }
        | O::TableCopy { .. }
        | O::TableInit { .. }
        | O::ElemDrop { .. } => FuelCosts::ENTITY,
        O::I32Load { .. }
        | O::I32Load8S { .. }
        | O::I32Load8U { .. }
        | O::I32Load16S { .. }
        | O::I32Load16U { .. }
        | O::I64Load { .. }
        | O::I64Load8S { .. }
        | O::I64Load8U { .. }
        | O::I64Load16S { .. }
        | O::I64Load16U { .. }
        | O::I64Load32S { .. }
        | O::I64Load32U { .. }
        | O::F32Load { .. }
        | O::F64Load { .. } => FuelCosts::LOAD,
        O::I32Store { .. }
        | O::I32Store8 { .. }
        | O::I32Store16 { .. }
        | O::I64Store { .. }
        | O::I64Store8 { .. }
        | O::I64Store16 { .. }
        | O::I64Store32 { .. }
        | O::F32Store { .. }
        | O::F64Store { .. } => FuelCosts::STORE,
        _ => FuelCosts::BASE,
    }
}

/// The fuel every function pays when it is entered.
pub(super) const ENTRY_COST: u32 = FuelCosts::BASE;

/// The fuel of a call's params: one for each of their registers.
pub(super) fn params_cost(signature: &Signature) -> u32 {
    // the module check bounds the params of a signature by `MAX_REGISTERS`
    FuelCosts::fuel_for_locals(signature.param_words() as u32)
}

/// The fuel of a function's declared locals: one for each, whatever its type.
pub(super) fn locals_cost(locals: usize) -> u32 {
    FuelCosts::fuel_for_locals(locals as u32)
}

/// The schedule `policy` of a host function with these params, or `None` for one that cannot be
/// charged. The policy counts the function's params from the last one, which is 1; the metered
/// one is a length and an i32.
pub(super) fn schedule(policy: &SyscallFuelParams, params: &[WasmType]) -> Option<HostSchedule> {
    let param = |from_last: u32| {
        let index = params.len().checked_sub(from_last as usize)?;
        (*params.get(index)? == WasmType::I32).then_some(())?;
        u16::try_from(words(&params[..index])).ok()
    };
    Some(match policy {
        SyscallFuelParams::None => HostSchedule::None,
        SyscallFuelParams::Const(cost) => HostSchedule::Const(u32::try_from(*cost).ok()?),
        SyscallFuelParams::LinearFuel(policy) => HostSchedule::Linear {
            param: param(policy.param_index)?,
            word_cost: policy.word_cost,
            base: policy.base_fuel,
        },
        SyscallFuelParams::QuadraticFuel(policy) => HostSchedule::Quadratic {
            param: param(policy.local_depth)?,
            word_cost: policy.word_cost,
            divisor: policy.divisor,
            rate: policy.fuel_denom_rate,
        },
    })
}
