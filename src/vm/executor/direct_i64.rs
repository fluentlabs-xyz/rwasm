//! The 64-bit operators, each as one operation, where the module calls the compiler's helper.
//!
//! An operation gives what the call of its helper gives: the result, or the trap that ends the run,
//! and no fuel either way. A helper checks in this order: room for its call, room on the value stack,
//! the overflow of a signed division, for a division the room of its core's call and stack, and a
//! divisor of zero. With room for all of them only the operands can end it, and no operands are both
//! an overflow and a division by zero. Without it the helper itself runs.
use crate::{
    compiler::snippets::Snippet, CompiledFunc, InstructionSet, RwasmExecutor, TrapCode,
    N_MAX_RECURSION_DEPTH,
};

/// The calls that a helper makes room for: its own and that of the core of the divisions.
const CALLS: usize = 2;
/// The slots above the operands that any helper and that core check for together.
const SLOTS: usize = (Snippet::MAX_STACK_HEIGHT + InstructionSet::MSH_UDIVMOD64) as usize;

impl<'a, T> RwasmExecutor<'a, T> {
    #[inline(always)]
    fn direct_i64(
        &mut self,
        helper: CompiledFunc,
        operator: impl FnOnce(&mut Self, u64, u64) -> Result<(), TrapCode>,
    ) -> Result<(), TrapCode> {
        let height = self.value_stack.stack_len(self.sp);
        if self.call_stack.len() + CALLS > N_MAX_RECURSION_DEPTH
            || height + SLOTS > self.value_stack.maximum_len()
        {
            return self.visit_call_internal(helper);
        }
        let rhs = self.sp.pop_i64() as u64;
        let lhs = self.sp.pop_i64() as u64;
        operator(self, lhs, rhs)?;
        self.ip.add(1);
        Ok(())
    }
}

macro_rules! comparisons {
    ($($visit:ident($lhs:ident, $rhs:ident) => $holds:expr;)*) => {
        impl<'a, T> RwasmExecutor<'a, T> {
            $(
                #[inline(always)]
                pub(crate) fn $visit(&mut self, helper: CompiledFunc) -> Result<(), TrapCode> {
                    self.direct_i64(helper, |this, $lhs, $rhs| {
                        this.sp.push_as(u32::from($holds));
                        Ok(())
                    })
                }
            )*
        }
    };
}

comparisons! {
    visit_direct_i64_eq(a, b) => a == b;
    visit_direct_i64_ne(a, b) => a != b;
    visit_direct_i64_lt_s(a, b) => (a as i64) < b as i64;
    visit_direct_i64_lt_u(a, b) => a < b;
    visit_direct_i64_gt_s(a, b) => a as i64 > b as i64;
    visit_direct_i64_gt_u(a, b) => a > b;
    visit_direct_i64_le_s(a, b) => a as i64 <= b as i64;
    visit_direct_i64_le_u(a, b) => a <= b;
    visit_direct_i64_ge_s(a, b) => a as i64 >= b as i64;
    visit_direct_i64_ge_u(a, b) => a >= b;
}

macro_rules! arithmetic {
    ($($visit:ident($lhs:ident, $rhs:ident) => $result:expr;)*) => {
        impl<'a, T> RwasmExecutor<'a, T> {
            $(
                #[inline(always)]
                pub(crate) fn $visit(&mut self, helper: CompiledFunc) -> Result<(), TrapCode> {
                    self.direct_i64(helper, |this, $lhs, $rhs| {
                        let result: u64 = $result;
                        this.sp.push_i64(result as i64);
                        Ok(())
                    })
                }
            )*
        }
    };
}

// A shift and a rotation take the low six bits of `b`, as the `wrapping_` functions do.
arithmetic! {
    visit_direct_i64_add(a, b) => a.wrapping_add(b);
    visit_direct_i64_sub(a, b) => a.wrapping_sub(b);
    visit_direct_i64_mul(a, b) => a.wrapping_mul(b);
    visit_direct_i64_div_s(a, b) => match (a as i64).checked_div(b as i64) {
        Some(quotient) => quotient as u64,
        None if b == 0 => return Err(TrapCode::IntegerDivisionByZero),
        None => return Err(TrapCode::IntegerOverflow),
    };
    visit_direct_i64_div_u(a, b) => a.checked_div(b).ok_or(TrapCode::IntegerDivisionByZero)?;
    // the smallest number has the remainder 0 for -1, where its quotient overflows
    visit_direct_i64_rem_s(a, b) => match b {
        0 => return Err(TrapCode::IntegerDivisionByZero),
        _ => (a as i64).wrapping_rem(b as i64) as u64,
    };
    visit_direct_i64_rem_u(a, b) => a.checked_rem(b).ok_or(TrapCode::IntegerDivisionByZero)?;
    visit_direct_i64_shl(a, b) => a.wrapping_shl(b as u32);
    visit_direct_i64_shr_s(a, b) => (a as i64).wrapping_shr(b as u32) as u64;
    visit_direct_i64_shr_u(a, b) => a.wrapping_shr(b as u32);
    visit_direct_i64_rot_l(a, b) => a.rotate_left(b as u32 & 63);
    visit_direct_i64_rot_r(a, b) => a.rotate_right(b as u32 & 63);
}

#[cfg(test)]
mod tests;
