use crate::TrapCode;

/// A register of a function's frame: `r0..r(params-1)` are the parameters, then the declared
/// locals, then one register per operand-stack height.
pub type Reg = u16;

/// An instruction index inside the function, absolute.
pub type Target = u16;

/// Lists every instruction family with its members and hands the list to `$callback`.
///
/// Each member carries its record opcode (the register form, then the immediate form where
/// one exists), its variant names, the name of its operation in [`UnaryOp`], [`BinaryOp`] or
/// [`CmpOp`], the `UntypedValue` method that evaluates it and, for binary operations, whether
/// that method can trap. The instruction enum, the operation enums, the codec, the module check
/// and the executor are all generated from this one list, so they cannot drift apart.
macro_rules! for_each_instruction_family {
    ($callback:ident) => {
        $callback! {
            unary {
                0x0010 I32Eqz Eqz i32_eqz,
                0x0011 I32Clz Clz i32_clz,
                0x0012 I32Ctz Ctz i32_ctz,
                0x0013 I32Popcnt Popcnt i32_popcnt,
                0x0014 I32Extend8S Extend8S i32_extend8_s,
                0x0015 I32Extend16S Extend16S i32_extend16_s,
            }
            binary {
                0x0020 0x0040 I32Add I32AddImm Add i32_add pure,
                0x0021 0x0041 I32Sub I32SubImm Sub i32_sub pure,
                0x0022 0x0042 I32Mul I32MulImm Mul i32_mul pure,
                0x0023 0x0043 I32DivS I32DivSImm DivS i32_div_s traps,
                0x0024 0x0044 I32DivU I32DivUImm DivU i32_div_u traps,
                0x0025 0x0045 I32RemS I32RemSImm RemS i32_rem_s traps,
                0x0026 0x0046 I32RemU I32RemUImm RemU i32_rem_u traps,
                0x0027 0x0047 I32And I32AndImm And i32_and pure,
                0x0028 0x0048 I32Or I32OrImm Or i32_or pure,
                0x0029 0x0049 I32Xor I32XorImm Xor i32_xor pure,
                0x002a 0x004a I32Shl I32ShlImm Shl i32_shl pure,
                0x002b 0x004b I32ShrS I32ShrSImm ShrS i32_shr_s pure,
                0x002c 0x004c I32ShrU I32ShrUImm ShrU i32_shr_u pure,
                0x002d 0x004d I32Rotl I32RotlImm Rotl i32_rotl pure,
                0x002e 0x004e I32Rotr I32RotrImm Rotr i32_rotr pure,
                0x002f 0x004f I32Eq I32EqImm Eq i32_eq pure,
                0x0030 0x0050 I32Ne I32NeImm Ne i32_ne pure,
                0x0031 0x0051 I32LtS I32LtSImm LtS i32_lt_s pure,
                0x0032 0x0052 I32LtU I32LtUImm LtU i32_lt_u pure,
                0x0033 0x0053 I32GtS I32GtSImm GtS i32_gt_s pure,
                0x0034 0x0054 I32GtU I32GtUImm GtU i32_gt_u pure,
                0x0035 0x0055 I32LeS I32LeSImm LeS i32_le_s pure,
                0x0036 0x0056 I32LeU I32LeUImm LeU i32_le_u pure,
                0x0037 0x0057 I32GeS I32GeSImm GeS i32_ge_s pure,
                0x0038 0x0058 I32GeU I32GeUImm GeU i32_ge_u pure,
            }
            compare {
                0x0060 0x0070 BrEq BrEqImm Eq i32_eq,
                0x0061 0x0071 BrNe BrNeImm Ne i32_ne,
                0x0062 0x0072 BrLtS BrLtSImm LtS i32_lt_s,
                0x0063 0x0073 BrLtU BrLtUImm LtU i32_lt_u,
                0x0064 0x0074 BrGtS BrGtSImm GtS i32_gt_s,
                0x0065 0x0075 BrGtU BrGtUImm GtU i32_gt_u,
                0x0066 0x0076 BrLeS BrLeSImm LeS i32_le_s,
                0x0067 0x0077 BrLeU BrLeUImm LeU i32_le_u,
                0x0068 0x0078 BrGeS BrGeSImm GeS i32_ge_s,
                0x0069 0x0079 BrGeU BrGeUImm GeU i32_ge_u,
            }
        }
    };
}
pub(crate) use for_each_instruction_family;

macro_rules! define_instructions {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        binary { $($b_code:literal $bi_code:literal $b_var:ident $bi_var:ident $b_op:ident $b_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
    ) => {
        /// A v2 register instruction.
        ///
        /// Every implementation reads all sources before it writes the destination, so a
        /// destination may equal any source. An immediate `rhs: i16` is sign-extended to i32.
        /// Arithmetic and traps are those of Wasm's i32 operators.
        ///
        /// - `Const`: `dst = value`; `Move`: `dst = src`.
        /// - Unary (`I32Eqz` … `I32Extend16S`): `dst = op(src)`.
        /// - Binary (`I32Add` … `I32GeU`) and their `…Imm` forms: `dst = lhs op rhs`.
        /// - `Select`: `if cond == 0 { dst = src }` — Wasm `select` with its first value already
        ///   in `dst`.
        /// - `Br`: jump; `BrEqz`/`BrNez`: jump if `cond == 0` / `cond != 0`.
        /// - Compare-branches (`BrEq` … `BrGeU`) and their `…Imm` forms: jump if `lhs cmp rhs`.
        /// - `BrTable`: followed by `len` `Br` records, executes record `min(index, len - 1)`;
        ///   the last record is the default.
        /// - `Return`: the results are `r(base) .. r(base + count - 1)`.
        /// - `Trap`: traps with `code`.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum Instruction {
            Const { dst: Reg, value: u32 },
            Move { dst: Reg, src: Reg },
            $( $u_var { dst: Reg, src: Reg }, )*
            $(
                $b_var { dst: Reg, lhs: Reg, rhs: Reg },
                $bi_var { dst: Reg, lhs: Reg, rhs: i16 },
            )*
            Select { dst: Reg, src: Reg, cond: Reg },
            Br { target: Target },
            BrEqz { cond: Reg, target: Target },
            BrNez { cond: Reg, target: Target },
            $(
                $c_var { lhs: Reg, rhs: Reg, target: Target },
                $ci_var { lhs: Reg, rhs: i16, target: Target },
            )*
            BrTable { index: Reg, len: u16 },
            Return { base: Reg, count: u16 },
            Trap { code: TrapCode },
        }

        /// The unary i32 operations, each one instruction.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum UnaryOp {
            $( $u_op, )*
        }

        /// The binary i32 operations, each with a register and an immediate instruction.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum BinaryOp {
            $( $b_op, )*
        }

        /// The i32 comparisons a compare-branch tests.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum CmpOp {
            $( $c_op, )*
        }

        impl UnaryOp {
            pub fn instruction(self, dst: Reg, src: Reg) -> Instruction {
                match self {
                    $( Self::$u_op => Instruction::$u_var { dst, src }, )*
                }
            }
        }

        impl BinaryOp {
            pub fn instruction(self, dst: Reg, lhs: Reg, rhs: Reg) -> Instruction {
                match self {
                    $( Self::$b_op => Instruction::$b_var { dst, lhs, rhs }, )*
                }
            }

            pub fn instruction_imm(self, dst: Reg, lhs: Reg, rhs: i16) -> Instruction {
                match self {
                    $( Self::$b_op => Instruction::$bi_var { dst, lhs, rhs }, )*
                }
            }

            /// The comparison this operation computes, if it is one.
            pub fn comparison(self) -> Option<CmpOp> {
                $(
                    if self == Self::$c_op {
                        return Some(CmpOp::$c_op);
                    }
                )*
                None
            }
        }

        impl CmpOp {
            pub fn branch(self, lhs: Reg, rhs: Reg, target: Target) -> Instruction {
                match self {
                    $( Self::$c_op => Instruction::$c_var { lhs, rhs, target }, )*
                }
            }

            pub fn branch_imm(self, lhs: Reg, rhs: i16, target: Target) -> Instruction {
                match self {
                    $( Self::$c_op => Instruction::$ci_var { lhs, rhs, target }, )*
                }
            }
        }

        impl Instruction {
            /// This instruction by its family, with the operation it performs.
            pub fn family(self) -> Family {
                match self {
                    Self::Const { dst, value } => Family::Const { dst, value },
                    Self::Move { dst, src } => Family::Move { dst, src },
                    $( Self::$u_var { dst, src } => Family::Unary { op: UnaryOp::$u_op, dst, src }, )*
                    $(
                        Self::$b_var { dst, lhs, rhs } => {
                            Family::Binary { op: BinaryOp::$b_op, dst, lhs, rhs: Rhs::Reg(rhs) }
                        }
                        Self::$bi_var { dst, lhs, rhs } => {
                            Family::Binary { op: BinaryOp::$b_op, dst, lhs, rhs: Rhs::Imm(rhs) }
                        }
                    )*
                    Self::Select { dst, src, cond } => Family::Select { dst, src, cond },
                    Self::Br { target } => Family::Br { target },
                    Self::BrEqz { cond, target } => Family::BrEqz { cond, target },
                    Self::BrNez { cond, target } => Family::BrNez { cond, target },
                    $(
                        Self::$c_var { lhs, rhs, target } => {
                            Family::BrCmp { op: CmpOp::$c_op, lhs, rhs: Rhs::Reg(rhs), target }
                        }
                        Self::$ci_var { lhs, rhs, target } => {
                            Family::BrCmp { op: CmpOp::$c_op, lhs, rhs: Rhs::Imm(rhs), target }
                        }
                    )*
                    Self::BrTable { index, len } => Family::BrTable { index, len },
                    Self::Return { base, count } => Family::Return { base, count },
                    Self::Trap { code } => Family::Trap { code },
                }
            }

            /// Redirects the register this instruction writes; `false` for one that writes none.
            pub(crate) fn set_result(&mut self, reg: Reg) -> bool {
                match self {
                    Self::Const { dst, .. }
                    | Self::Move { dst, .. }
                    | Self::Select { dst, .. } => *dst = reg,
                    $( Self::$u_var { dst, .. } => *dst = reg, )*
                    $(
                        Self::$b_var { dst, .. } => *dst = reg,
                        Self::$bi_var { dst, .. } => *dst = reg,
                    )*
                    Self::Br { .. }
                    | Self::BrEqz { .. }
                    | Self::BrNez { .. }
                    | Self::BrTable { .. }
                    | Self::Return { .. }
                    | Self::Trap { .. } => return false,
                    $( Self::$c_var { .. } | Self::$ci_var { .. } => return false, )*
                }
                true
            }

            /// The branch target of this instruction, if it has one.
            pub fn target(&self) -> Option<Target> {
                match *self {
                    Self::Br { target }
                    | Self::BrEqz { target, .. }
                    | Self::BrNez { target, .. } => Some(target),
                    $(
                        Self::$c_var { target, .. } => Some(target),
                        Self::$ci_var { target, .. } => Some(target),
                    )*
                    Self::Const { .. }
                    | Self::Move { .. }
                    | Self::Select { .. }
                    | Self::BrTable { .. }
                    | Self::Return { .. }
                    | Self::Trap { .. } => None,
                    $( Self::$u_var { .. } => None, )*
                    $( Self::$b_var { .. } | Self::$bi_var { .. } => None, )*
                }
            }

            /// Redirects the branch target of this instruction; `false` for one that has none.
            pub(crate) fn set_target(&mut self, to: Target) -> bool {
                match self {
                    Self::Br { target }
                    | Self::BrEqz { target, .. }
                    | Self::BrNez { target, .. } => *target = to,
                    $(
                        Self::$c_var { target, .. } => *target = to,
                        Self::$ci_var { target, .. } => *target = to,
                    )*
                    Self::Const { .. }
                    | Self::Move { .. }
                    | Self::Select { .. }
                    | Self::BrTable { .. }
                    | Self::Return { .. }
                    | Self::Trap { .. } => return false,
                    $( Self::$u_var { .. } => return false, )*
                    $( Self::$b_var { .. } | Self::$bi_var { .. } => return false, )*
                }
                true
            }

            /// Every register this instruction names, except `Return`'s `base`.
            pub(crate) fn registers(&self) -> ([Reg; 3], usize) {
                match *self {
                    Self::Const { dst, .. } => ([dst, 0, 0], 1),
                    Self::Move { dst, src } => ([dst, src, 0], 2),
                    $( Self::$u_var { dst, src } => ([dst, src, 0], 2), )*
                    $(
                        Self::$b_var { dst, lhs, rhs } => ([dst, lhs, rhs], 3),
                        Self::$bi_var { dst, lhs, .. } => ([dst, lhs, 0], 2),
                    )*
                    Self::Select { dst, src, cond } => ([dst, src, cond], 3),
                    Self::Br { .. } | Self::Return { .. } | Self::Trap { .. } => ([0; 3], 0),
                    Self::BrEqz { cond, .. } | Self::BrNez { cond, .. } => ([cond, 0, 0], 1),
                    $(
                        Self::$c_var { lhs, rhs, .. } => ([lhs, rhs, 0], 2),
                        Self::$ci_var { lhs, .. } => ([lhs, 0, 0], 1),
                    )*
                    Self::BrTable { index, .. } => ([index, 0, 0], 1),
                }
            }
        }
    };
}

for_each_instruction_family!(define_instructions);

/// The right operand of a binary operation or a compare-branch: a register, or the immediate
/// of the `…Imm` form, sign-extended to i32.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Rhs {
    Reg(Reg),
    Imm(i16),
}

/// An [`Instruction`] by its family: the unary, binary and compare-branch instructions carry
/// their operation instead of one variant per operation and form.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Family {
    Const {
        dst: Reg,
        value: u32,
    },
    Move {
        dst: Reg,
        src: Reg,
    },
    Unary {
        op: UnaryOp,
        dst: Reg,
        src: Reg,
    },
    Binary {
        op: BinaryOp,
        dst: Reg,
        lhs: Reg,
        rhs: Rhs,
    },
    Select {
        dst: Reg,
        src: Reg,
        cond: Reg,
    },
    Br {
        target: Target,
    },
    BrEqz {
        cond: Reg,
        target: Target,
    },
    BrNez {
        cond: Reg,
        target: Target,
    },
    BrCmp {
        op: CmpOp,
        lhs: Reg,
        rhs: Rhs,
        target: Target,
    },
    BrTable {
        index: Reg,
        len: u16,
    },
    Return {
        base: Reg,
        count: u16,
    },
    Trap {
        code: TrapCode,
    },
}

// the executor dispatches on the enum and the codec maps it onto 8-byte records
const _: () = assert!(core::mem::size_of::<Instruction>() == 8);

impl BinaryOp {
    /// `lhs op rhs == rhs op lhs` for every pair of operands.
    pub fn is_commutative(self) -> bool {
        match self {
            Self::Add | Self::Mul | Self::And | Self::Or | Self::Xor | Self::Eq | Self::Ne => true,
            Self::Sub
            | Self::DivS
            | Self::DivU
            | Self::RemS
            | Self::RemU
            | Self::Shl
            | Self::ShrS
            | Self::ShrU
            | Self::Rotl
            | Self::Rotr
            | Self::LtS
            | Self::LtU
            | Self::GtS
            | Self::GtU
            | Self::LeS
            | Self::LeU
            | Self::GeS
            | Self::GeU => false,
        }
    }
}

impl CmpOp {
    /// The comparison that holds exactly when this one does not.
    pub fn inverse(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::LtS => Self::GeS,
            Self::LtU => Self::GeU,
            Self::GtS => Self::LeS,
            Self::GtU => Self::LeU,
            Self::LeS => Self::GtS,
            Self::LeU => Self::GtU,
            Self::GeS => Self::LtS,
            Self::GeU => Self::LtU,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! check_families {
        (
            unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
            binary { $($b_code:literal $bi_code:literal $b_var:ident $bi_var:ident $b_op:ident $b_eval:ident $b_kind:ident,)* }
            compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        ) => {
            $(
                assert_eq!(
                    Instruction::$u_var { dst: 1, src: 2 }.family(),
                    Family::Unary { op: UnaryOp::$u_op, dst: 1, src: 2 },
                );
            )*
            $(
                assert_eq!(
                    Instruction::$b_var { dst: 1, lhs: 2, rhs: 3 }.family(),
                    Family::Binary { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Reg(3) },
                );
                assert_eq!(
                    Instruction::$bi_var { dst: 1, lhs: 2, rhs: -3 }.family(),
                    Family::Binary { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Imm(-3) },
                );
            )*
            $(
                assert_eq!(
                    Instruction::$c_var { lhs: 1, rhs: 2, target: 3 }.family(),
                    Family::BrCmp { op: CmpOp::$c_op, lhs: 1, rhs: Rhs::Reg(2), target: 3 },
                );
                assert_eq!(
                    Instruction::$ci_var { lhs: 1, rhs: -2, target: 3 }.family(),
                    Family::BrCmp { op: CmpOp::$c_op, lhs: 1, rhs: Rhs::Imm(-2), target: 3 },
                );
            )*
        };
    }

    #[test]
    fn every_instruction_names_its_family_and_operation() {
        for_each_instruction_family!(check_families);
        for (instruction, family) in [
            (
                Instruction::Const { dst: 1, value: 7 },
                Family::Const { dst: 1, value: 7 },
            ),
            (
                Instruction::Move { dst: 1, src: 2 },
                Family::Move { dst: 1, src: 2 },
            ),
            (
                Instruction::Select {
                    dst: 1,
                    src: 2,
                    cond: 3,
                },
                Family::Select {
                    dst: 1,
                    src: 2,
                    cond: 3,
                },
            ),
            (Instruction::Br { target: 4 }, Family::Br { target: 4 }),
            (
                Instruction::BrEqz { cond: 1, target: 4 },
                Family::BrEqz { cond: 1, target: 4 },
            ),
            (
                Instruction::BrNez { cond: 1, target: 4 },
                Family::BrNez { cond: 1, target: 4 },
            ),
            (
                Instruction::BrTable { index: 1, len: 3 },
                Family::BrTable { index: 1, len: 3 },
            ),
            (
                Instruction::Return { base: 1, count: 2 },
                Family::Return { base: 1, count: 2 },
            ),
            (
                Instruction::Trap {
                    code: TrapCode::UnreachableCodeReached,
                },
                Family::Trap {
                    code: TrapCode::UnreachableCodeReached,
                },
            ),
        ] {
            assert_eq!(instruction.family(), family);
        }
    }
}
