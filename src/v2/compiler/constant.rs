//! The value of a constant expression.
//!
//! With `extended-const` an expression is an operator chain of any length that the module's size
//! allows, and compilation runs before any fuel is charged. So it is evaluated over a stack of its
//! own and never by recursion, which such a chain would drive through the native stack.

use smallvec::SmallVec;
use wasmparser::{AbstractHeapType, ConstExpr, HeapType, Operator};

/// The bits of `expr`, with an i32 or an f32 sign-extended. A `ref.func` has those that `function`
/// gives for its index, and a null reference is 0.
///
/// `None` for an operator outside the constant subset, `global.get` among them: validation lets
/// only an imported global into an expression, and there are none. `None` too where not exactly one
/// value is left, which validation rules out.
pub(super) fn evaluate(expr: ConstExpr<'_>, function: impl Fn(u32) -> u32) -> Option<i64> {
    let mut reader = expr.get_operators_reader();
    let mut stack = SmallVec::<[i64; 4]>::new();
    loop {
        let value = match reader.read().ok()? {
            Operator::I32Const { value } => i64::from(value),
            Operator::I64Const { value } => value,
            Operator::F32Const { value } => i64::from(value.bits() as i32),
            Operator::F64Const { value } => value.bits() as i64,
            Operator::RefNull {
                hty:
                    HeapType::Abstract {
                        shared: false,
                        ty: AbstractHeapType::Func | AbstractHeapType::Extern,
                    },
            } => 0,
            Operator::RefFunc { function_index } => i64::from(function(function_index)),
            Operator::I32Add => binary(&mut stack, |lhs, rhs| in_i32(lhs, rhs, i32::wrapping_add))?,
            Operator::I32Sub => binary(&mut stack, |lhs, rhs| in_i32(lhs, rhs, i32::wrapping_sub))?,
            Operator::I32Mul => binary(&mut stack, |lhs, rhs| in_i32(lhs, rhs, i32::wrapping_mul))?,
            Operator::I64Add => binary(&mut stack, i64::wrapping_add)?,
            Operator::I64Sub => binary(&mut stack, i64::wrapping_sub)?,
            Operator::I64Mul => binary(&mut stack, i64::wrapping_mul)?,
            Operator::End => break,
            _ => return None,
        };
        stack.push(value);
    }
    reader.finish().ok()?;
    let value = stack.pop()?;
    stack.is_empty().then_some(value)
}

fn binary(stack: &mut SmallVec<[i64; 4]>, apply: impl Fn(i64, i64) -> i64) -> Option<i64> {
    let rhs = stack.pop()?;
    let lhs = stack.pop()?;
    Some(apply(lhs, rhs))
}

fn in_i32(lhs: i64, rhs: i64, apply: impl Fn(i32, i32) -> i32) -> i64 {
    i64::from(apply(lhs as i32, rhs as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use wasmparser::BinaryReader;

    fn bits(operators: &[u8]) -> Option<i64> {
        let expr = ConstExpr::new(BinaryReader::new(operators, 0));
        evaluate(expr, |index| index + 100)
    }

    /// The operators end with `end`, 0x0b.
    #[test]
    fn an_expression_has_the_bits_of_its_value() {
        let cases: &[(&[u8], i64)] = &[
            (&[0x41, 0x79, 0x0b], -7),
            (&[0x42, 0x7f, 0x0b], -1),
            // f32.const -1.0: sign-extended
            (
                &[0x43, 0, 0, 0x80, 0xbf, 0x0b],
                0xffff_ffff_bf80_0000_u64 as i64,
            ),
            (
                &[0x44, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f, 0x0b],
                0x3ff0_0000_0000_0000,
            ),
            (&[0xd0, 0x70, 0x0b], 0),
            (&[0xd0, 0x6f, 0x0b], 0),
            (&[0xd2, 0x02, 0x0b], 102),
            // i32: MAX + 1, MIN - 1, 2^30 * 4
            (
                &[0x41, 0xff, 0xff, 0xff, 0xff, 0x07, 0x41, 1, 0x6a, 0x0b],
                i32::MIN.into(),
            ),
            (
                &[0x41, 0x80, 0x80, 0x80, 0x80, 0x78, 0x41, 1, 0x6b, 0x0b],
                i32::MAX.into(),
            ),
            (
                &[0x41, 0x80, 0x80, 0x80, 0x80, 0x04, 0x41, 4, 0x6c, 0x0b],
                0,
            ),
            // i64: -1 + 2, -1 - 2, -1 * 2
            (&[0x42, 0x7f, 0x42, 2, 0x7c, 0x0b], 1),
            (&[0x42, 0x7f, 0x42, 2, 0x7d, 0x0b], -3),
            (&[0x42, 0x7f, 0x42, 2, 0x7e, 0x0b], -2),
        ];
        for &(operators, value) in cases {
            assert_eq!(bits(operators), Some(value), "{operators:x?}");
        }
    }

    #[test]
    fn what_is_no_constant_expression_has_no_value() {
        let cases: &[&[u8]] = &[
            // an imported global
            &[0x23, 0x00, 0x0b],
            // i32.eqz
            &[0x41, 1, 0x45, 0x0b],
            // ref.null of no reference type
            &[0xd0, 0x7f, 0x0b],
            // two values, none, and an operator without its operands
            &[0x41, 1, 0x41, 2, 0x0b],
            &[0x0b],
            &[0x6a, 0x0b],
            &[0x41, 1, 0x6a, 0x0b],
            // cut short
            &[0x41, 1],
        ];
        for operators in cases {
            assert_eq!(bits(operators), None, "{operators:x?}");
        }
    }

    #[test]
    fn a_long_chain_takes_no_native_stack() {
        const OPERATORS: usize = 300_000;
        let mut chain = vec![0x41, 0];
        for _ in 0..OPERATORS {
            chain.extend([0x41, 1, 0x6a]);
        }
        chain.push(0x0b);
        assert_eq!(bits(&chain), Some(OPERATORS as i64));
    }
}
