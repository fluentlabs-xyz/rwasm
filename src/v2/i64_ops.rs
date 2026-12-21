//! The i64 operators of Wasm on the bits of their operands. Shift and rotation counts are taken
//! modulo 64; division and remainder trap as Wasm's do.

use crate::{Integer, TrapCode};

macro_rules! define_operators {
    ($($name:ident($($arg:ident: $ty:ty),+) -> $result:ty { $body:expr })*) => {
        $(
            #[inline(always)]
            pub(super) fn $name($($arg: $ty),+) -> $result {
                $body
            }
        )*
    };
}

define_operators! {
    eqz(x: u64) -> bool { x == 0 }
    clz(x: u64) -> u64 { u64::from(x.leading_zeros()) }
    ctz(x: u64) -> u64 { u64::from(x.trailing_zeros()) }
    popcnt(x: u64) -> u64 { u64::from(x.count_ones()) }
    extend8_s(x: u64) -> u64 { x as i8 as u64 }
    extend16_s(x: u64) -> u64 { x as i16 as u64 }
    extend32_s(x: u64) -> u64 { x as i32 as u64 }
    extend_i32_s(x: u32) -> u64 { x as i32 as u64 }
    extend_i32_u(x: u32) -> u64 { u64::from(x) }

    add(a: u64, b: u64) -> u64 { a.wrapping_add(b) }
    sub(a: u64, b: u64) -> u64 { a.wrapping_sub(b) }
    mul(a: u64, b: u64) -> u64 { a.wrapping_mul(b) }
    div_s(a: u64, b: u64) -> Result<u64, TrapCode> {
        Integer::div(a as i64, b as i64).map(|x: i64| x as u64)
    }
    div_u(a: u64, b: u64) -> Result<u64, TrapCode> { Integer::div(a, b) }
    rem_s(a: u64, b: u64) -> Result<u64, TrapCode> {
        Integer::rem(a as i64, b as i64).map(|x: i64| x as u64)
    }
    rem_u(a: u64, b: u64) -> Result<u64, TrapCode> { Integer::rem(a, b) }
    and(a: u64, b: u64) -> u64 { a & b }
    or(a: u64, b: u64) -> u64 { a | b }
    xor(a: u64, b: u64) -> u64 { a ^ b }
    shl(a: u64, b: u64) -> u64 { a.wrapping_shl(b as u32) }
    shr_s(a: u64, b: u64) -> u64 { (a as i64).wrapping_shr(b as u32) as u64 }
    shr_u(a: u64, b: u64) -> u64 { a.wrapping_shr(b as u32) }
    rotl(a: u64, b: u64) -> u64 { a.rotate_left(b as u32) }
    rotr(a: u64, b: u64) -> u64 { a.rotate_right(b as u32) }

    eq(a: u64, b: u64) -> bool { a == b }
    ne(a: u64, b: u64) -> bool { a != b }
    lt_s(a: u64, b: u64) -> bool { (a as i64) < b as i64 }
    lt_u(a: u64, b: u64) -> bool { a < b }
    gt_s(a: u64, b: u64) -> bool { a as i64 > b as i64 }
    gt_u(a: u64, b: u64) -> bool { a > b }
    le_s(a: u64, b: u64) -> bool { a as i64 <= b as i64 }
    le_u(a: u64, b: u64) -> bool { a <= b }
    ge_s(a: u64, b: u64) -> bool { a as i64 >= b as i64 }
    ge_u(a: u64, b: u64) -> bool { a >= b }
}
