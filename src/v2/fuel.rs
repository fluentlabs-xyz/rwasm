//! Fuel: what a metered module charges, and the meter an instance charges it to.
//!
//! The amounts and the points where they are charged are fixed: every machine of a chain ends a
//! program at the same limit.

use crate::{TrapCode, N_BYTES_PER_MEMORY_PAGE};
use rwasm_fuel_policy::{
    FUEL_MAX_LINEAR_X, FUEL_MAX_QUADRATIC_X, MEMORY_BYTES_PER_FUEL, MEMORY_BYTES_PER_FUEL_LOG2,
    TABLE_ELEMS_PER_FUEL, TABLE_ELEMS_PER_FUEL_LOG2,
};

/// The most one charge takes. An implementation can keep the fuel left in a 32-bit word and refill
/// it.
pub const MAX_CHARGE: u32 = 1 << 31;

/// What a metered module charges for beside its Wasm operators.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FuelConfig {
    /// The bytes of `memory.copy`, `memory.fill` and `memory.init`, the entries of the like and of
    /// `table.grow`, the pages of `memory.grow` and those a memory starts with.
    pub bulk_operations: bool,
    /// The params and locals of every call.
    pub params_and_locals: bool,
    /// The schedules the import linker gives its functions.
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

    /// The cost of a call with these param words, by a schedule that is valid for them.
    pub(crate) fn cost(self, params: &[u32]) -> Result<u32, TrapCode> {
        let words = |param: u16, most: u32| match params.get(usize::from(param)) {
            Some(&bytes) if bytes <= most => Ok(bytes.div_ceil(32)),
            Some(_) | None => Err(TrapCode::IntegerOverflow),
        };
        Ok(match self {
            Self::None => 0,
            Self::Const(cost) => cost,
            Self::Linear {
                param,
                word_cost,
                base,
            } => words(param, FUEL_MAX_LINEAR_X)?
                .wrapping_mul(word_cost)
                .wrapping_add(base),
            Self::Quadratic {
                param,
                word_cost,
                divisor,
                rate,
            } => {
                let words = words(param, FUEL_MAX_QUADRATIC_X)?;
                let square = words.wrapping_mul(words).checked_div(divisor);
                word_cost
                    .wrapping_mul(words)
                    .wrapping_add(square.unwrap_or_default())
                    .wrapping_mul(rate)
            }
        })
    }
}

/// What an instruction on `len` entries of a table costs where bulk operations pay: one per started
/// 16. It wraps as [`bulk_cost`] does.
pub(crate) fn entries_cost(len: u32) -> u32 {
    len.wrapping_add(TABLE_ELEMS_PER_FUEL - 1) >> TABLE_ELEMS_PER_FUEL_LOG2
}

/// What `memory.copy`, `memory.fill` or `memory.init` of `len` bytes costs where bulk operations pay: one per
/// started 64 bytes. It wraps, but only for a length no memory holds.
pub(crate) fn bulk_cost(len: u32) -> u32 {
    len.wrapping_add(MEMORY_BYTES_PER_FUEL - 1) >> MEMORY_BYTES_PER_FUEL_LOG2
}

/// What `memory.grow` by `pages` costs where bulk operations pay: one per 64 bytes, of a number
/// of bytes that wraps, but only for pages no memory holds.
pub(crate) fn pages_cost(pages: u32) -> u32 {
    pages.wrapping_mul(N_BYTES_PER_MEMORY_PAGE) >> MEMORY_BYTES_PER_FUEL_LOG2
}

/// The most that the near part of a meter holds. A machine beside the interpreter keeps it in a word
/// that it proves to be below 2^29.
pub(crate) const MOST_NEAR: u32 = (1 << 29) - 1;

/// The fuel of an instance. Without a limit, or under one of `u64::MAX`, consumption saturates
/// and no charge fails.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FuelMeter {
    limit: Option<u64>,
    /// The part of what is left that most charges take from: on a 32-bit machine each is then one
    /// comparison and one subtraction.
    near: u32,
    /// What is left beside `near`.
    far: u64,
}

impl FuelMeter {
    pub(crate) fn new(limit: Option<u64>) -> Self {
        let mut meter = Self {
            limit,
            near: 0,
            far: 0,
        };
        meter.set(meter.full());
        meter
    }

    fn set(&mut self, left: u64) {
        self.near = left.min(MOST_NEAR.into()) as u32;
        self.far = left - u64::from(self.near);
    }

    fn left(&self) -> u64 {
        self.far + u64::from(self.near)
    }

    /// Takes `cost`, or nothing and fails with [`TrapCode::OutOfFuel`].
    #[inline(always)]
    pub(crate) fn charge(&mut self, cost: u32) -> Result<(), TrapCode> {
        match self.near.checked_sub(cost) {
            Some(near) => self.near = near,
            None => self.charge_all(cost.into())?,
        }
        Ok(())
    }

    /// As [`Self::charge`], for a cost of any size.
    #[cold]
    #[inline(never)]
    pub(crate) fn charge_all(&mut self, cost: u64) -> Result<(), TrapCode> {
        let left = match self.left().checked_sub(cost) {
            Some(left) => left,
            None if self.full() == u64::MAX => 0,
            None => return Err(TrapCode::OutOfFuel),
        };
        self.set(left);
        Ok(())
    }

    fn full(&self) -> u64 {
        self.limit.unwrap_or(u64::MAX)
    }

    /// The part that most charges take from.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(crate) fn near(&self) -> u32 {
        self.near
    }

    /// Says what charges past the meter have left of [`Self::near`].
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(crate) fn set_near(&mut self, near: u32) {
        debug_assert!(near <= self.near, "a charge gives no fuel");
        self.near = near;
    }

    pub(crate) fn consumed(&self) -> u64 {
        self.full() - self.left()
    }

    pub(crate) fn remaining(&self) -> Option<u64> {
        self.limit.map(|_| self.left())
    }
}
