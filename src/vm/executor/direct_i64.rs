//! The 64-bit operators, each as one operation, where the module calls the compiler's helper.
//!
//! An operation gives what the call of its helper gives: the result, or the trap that ends the run,
//! and no fuel either way. A helper checks in this order: room for its call, room on the value stack,
//! the overflow of a signed division, for a division the room of its core's call and stack, and a
//! divisor of zero. With room for all of them only the operands can end it, and no operands are both
//! an overflow and a division by zero. Without it the helper itself runs.
//!
//! The helper also runs where its `StackCheck` could make the buffer of the stack longer. So the buffer
//! is at each moment as long as where all helpers are called, and code whose own `StackCheck` asks for
//! too little finds or misses the same cells.
use crate::{
    compiler::snippets::Snippet, CompiledFunc, InstructionSet, RwasmExecutor, TrapCode,
    N_MAX_RECURSION_DEPTH,
};

/// The calls that a helper makes room for: its own and that of the core of the divisions.
pub(super) const CALLS: usize = 2;
/// The slots above the operands that any helper and that core check for together.
pub(super) const SLOTS: usize =
    (Snippet::MAX_STACK_HEIGHT + InstructionSet::MSH_UDIVMOD64) as usize;

impl<'a, T> RwasmExecutor<'a, T> {
    #[inline(always)]
    fn direct_i64(
        &mut self,
        helper: CompiledFunc,
        operator: impl FnOnce(&mut Self, u64, u64) -> Result<(), TrapCode>,
    ) -> Result<(), TrapCode> {
        let height = self.value_stack.stack_len(self.sp);
        if self.call_stack.len() + CALLS > N_MAX_RECURSION_DEPTH
            || height + SLOTS > self.value_stack.unchecked_len()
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

/// What each operator that cannot trap gives, and its operation in the VM.
macro_rules! operators {
    ($($visit:ident: $name:ident($lhs:ident, $rhs:ident) -> $result:ident $value:block)*) => {
        $(
            #[inline(always)]
            pub(super) fn $name($lhs: u64, $rhs: u64) -> $result $value
        )*

        impl<'a, T> RwasmExecutor<'a, T> {
            $(
                #[inline(always)]
                pub(crate) fn $visit(&mut self, helper: CompiledFunc) -> Result<(), TrapCode> {
                    self.direct_i64(helper, |this, lhs, rhs| {
                        operators!(@push this, $result, $name(lhs, rhs));
                        Ok(())
                    })
                }
            )*
        }
    };
    (@push $this:ident, bool, $value:expr) => {
        $this.sp.push_as(u32::from($value))
    };
    (@push $this:ident, u64, $value:expr) => {
        $this.sp.push_i64($value as i64)
    };
}

// A shift and a rotation take the low six bits of `b`, as the `wrapping_` functions do.
operators! {
    visit_direct_i64_eq: eq(a, b) -> bool { a == b }
    visit_direct_i64_ne: ne(a, b) -> bool { a != b }
    visit_direct_i64_lt_s: lt_s(a, b) -> bool { (a as i64) < b as i64 }
    visit_direct_i64_lt_u: lt_u(a, b) -> bool { a < b }
    visit_direct_i64_gt_s: gt_s(a, b) -> bool { a as i64 > b as i64 }
    visit_direct_i64_gt_u: gt_u(a, b) -> bool { a > b }
    visit_direct_i64_le_s: le_s(a, b) -> bool { a as i64 <= b as i64 }
    visit_direct_i64_le_u: le_u(a, b) -> bool { a <= b }
    visit_direct_i64_ge_s: ge_s(a, b) -> bool { a as i64 >= b as i64 }
    visit_direct_i64_ge_u: ge_u(a, b) -> bool { a >= b }
    visit_direct_i64_add: add(a, b) -> u64 { a.wrapping_add(b) }
    visit_direct_i64_sub: sub(a, b) -> u64 { a.wrapping_sub(b) }
    visit_direct_i64_mul: mul(a, b) -> u64 { a.wrapping_mul(b) }
    visit_direct_i64_shl: shl(a, b) -> u64 { a.wrapping_shl(b as u32) }
    visit_direct_i64_shr_s: shr_s(a, b) -> u64 { (a as i64).wrapping_shr(b as u32) as u64 }
    visit_direct_i64_shr_u: shr_u(a, b) -> u64 { a.wrapping_shr(b as u32) }
    visit_direct_i64_rot_l: rot_l(a, b) -> u64 { a.rotate_left(b as u32 & 63) }
    visit_direct_i64_rot_r: rot_r(a, b) -> u64 { a.rotate_right(b as u32 & 63) }
}

macro_rules! divisions {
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

divisions! {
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
}

#[cfg(test)]
mod tests;
