//! Fuel: what a metered module charges.
//!
//! The amounts and the points where they are charged are v1's, so a program consumes the same
//! fuel on both and runs out of it at the same limits.

#[cfg(doc)]
use crate::TrapCode;
use rwasm_fuel_policy::{FUEL_MAX_LINEAR_X, FUEL_MAX_QUADRATIC_X};

/// The most one charge takes. An implementation can keep the fuel left in a signed 32-bit word
/// and refill it: what is left after a charge is then never below `i32::MIN`.
pub const MAX_CHARGE: u32 = 1 << 31;

/// What a metered module charges for beside its Wasm operators, as the flags of v1's
/// [`CompilationConfig`](crate::CompilationConfig) say it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FuelConfig {
    /// `consume_fuel_for_bulk_ops`: the bytes of `memory.copy` and `memory.fill`, the pages of
    /// `memory.grow` and those a memory starts with.
    pub bulk_operations: bool,
    /// `consume_fuel_for_params_and_locals`: the params and locals of every call.
    pub params_and_locals: bool,
    /// `builtins_consume_fuel`: the schedules the import linker gives its functions.
    pub host_schedules: bool,
}

/// Whether a module charges fuel. What its operators, params and locals cost is in its code and
/// what its host calls cost in its imports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Metering {
    /// Nothing is charged.
    #[default]
    Off,
    /// Only what the code and the imports say.
    Operators,
    /// Bulk operations and the initial memory pay for their size too.
    OperatorsAndBulk,
}

impl Metering {
    pub fn is_on(self) -> bool {
        match self {
            Self::Off => false,
            Self::Operators | Self::OperatorsAndBulk => true,
        }
    }

    /// Whether bulk operations and the initial memory pay for their size.
    pub fn charges_bulk(self) -> bool {
        match self {
            Self::Off | Self::Operators => false,
            Self::OperatorsAndBulk => true,
        }
    }
}

/// What a host call costs beside its params. `param` is the place among the param words of the
/// one, `x`, that the cost depends on, and `w = (x + 31) / 32`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HostSchedule {
    #[default]
    None,
    Const(u32),
    /// `word_cost * w + base`; [`TrapCode::IntegerOverflow`] for an `x` above
    /// [`FUEL_MAX_LINEAR_X`].
    Linear {
        param: u16,
        word_cost: u32,
        base: u32,
    },
    /// `(word_cost * w + w * w / divisor) * rate`; [`TrapCode::IntegerOverflow`] for an `x`
    /// above [`FUEL_MAX_QUADRATIC_X`].
    Quadratic {
        param: u16,
        word_cost: u32,
        divisor: u32,
        rate: u32,
    },
}

impl HostSchedule {
    /// Whether the param is one of `param_words`, no divisor is zero, and the cost is at most
    /// [`MAX_CHARGE`] at the largest `x`. No sum or product on the way to the cost then exceeds
    /// a `u32`, unless a `rate` of zero makes nothing of it.
    pub(crate) fn is_valid(self, param_words: usize) -> bool {
        let words = |bytes: u32| u128::from(bytes.div_ceil(32));
        let (param, largest) = match self {
            Self::None => return true,
            Self::Const(cost) => return cost <= MAX_CHARGE,
            Self::Linear {
                param,
                word_cost,
                base,
            } => {
                let words = words(FUEL_MAX_LINEAR_X);
                (param, u128::from(word_cost) * words + u128::from(base))
            }
            Self::Quadratic { divisor: 0, .. } => return false,
            Self::Quadratic {
                param,
                word_cost,
                divisor,
                rate,
            } => {
                let words = words(FUEL_MAX_QUADRATIC_X);
                let cost = u128::from(word_cost) * words + words * words / u128::from(divisor);
                (param, cost * u128::from(rate))
            }
        };
        usize::from(param) < param_words && largest <= u128::from(MAX_CHARGE)
    }
}
