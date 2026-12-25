use crate::{v2::Error, TrapCode};
use core::mem::size_of;

/// A register of a function's frame: `r0..r(params-1)` are the parameters, then the declared
/// locals, then one register per operand-stack height.
pub type Reg = u16;

/// An instruction index inside the function, absolute.
pub type Target = u32;

/// What registers hold of a value: an i32 occupies one, an i64 two consecutive ones, its low word
/// in the first; an operand names the first. A float is there as its bits.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum ValueType {
    I32,
    I64,
}

impl ValueType {
    /// The registers a value of this type occupies.
    pub fn words(self) -> usize {
        match self {
            Self::I32 => 1,
            Self::I64 => 2,
        }
    }
}

/// The type of a param or result as Wasm has it: an indirect call tells an f32 from an i32.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum WasmType {
    I32,
    I64,
    F32,
    F64,
}

impl WasmType {
    pub fn in_registers(self) -> ValueType {
        match self {
            Self::I32 | Self::F32 => ValueType::I32,
            Self::I64 | Self::F64 => ValueType::I64,
        }
    }
}

/// What an instruction does with a register.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Access {
    Read,
    /// Written on every way through the instruction that does not trap; the old value is unused.
    Write,
    /// Read and then written, or written on some ways only.
    ReadWrite,
    /// Left with an unspecified value, which no code reads before the next write.
    Lost,
}

impl Access {
    pub fn reads(self) -> bool {
        match self {
            Self::Read | Self::ReadWrite => true,
            Self::Write | Self::Lost => false,
        }
    }

    pub fn writes(self) -> bool {
        match self {
            Self::Write | Self::ReadWrite => true,
            Self::Read | Self::Lost => false,
        }
    }
}

/// Lists every instruction family with its members and hands the list to `$callback`.
///
/// Each member carries its record opcodes, its variant names, the name of its operation in
/// [`UnaryOp`], [`UnaryOp64`], [`BinaryOp`] or [`CmpOp`] and what evaluates it: the `UntypedValue`
/// method for i32, the function of `i64_ops` for i64.
///
/// - `unary64`: the types of the source and of the result.
/// - `binary`: the i32 register and immediate forms, the i64 ones, then whether the operation is
///   `pure`, `traps`, or is a `compare`, whose result is an i32 at either width.
/// - `compare`: the register and the immediate form.
/// - `load`, `store`: the short and the long form, the type in memory, the type of the value.
///
/// The instruction enum, the operation enums, the codec, the module check and the executor are
/// all generated from this one list, so they cannot drift apart.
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
            unary64 {
                0x0090 I64Eqz Eqz eqz i64 i32,
                0x0091 I64Clz Clz clz i64 i64,
                0x0092 I64Ctz Ctz ctz i64 i64,
                0x0093 I64Popcnt Popcnt popcnt i64 i64,
                0x0094 I64Extend8S Extend8S extend8_s i64 i64,
                0x0095 I64Extend16S Extend16S extend16_s i64 i64,
                0x0096 I64Extend32S Extend32S extend32_s i64 i64,
                0x0097 I64ExtendI32S ExtendI32S extend_i32_s i32 i64,
                0x0098 I64ExtendI32U ExtendI32U extend_i32_u i32 i64,
            }
            binary {
                0x0020 0x0040 0x00a0 0x00c0 I32Add I32AddImm I64Add I64AddImm Add i32_add add pure,
                0x0021 0x0041 0x00a1 0x00c1 I32Sub I32SubImm I64Sub I64SubImm Sub i32_sub sub pure,
                0x0022 0x0042 0x00a2 0x00c2 I32Mul I32MulImm I64Mul I64MulImm Mul i32_mul mul pure,
                0x0023 0x0043 0x00a3 0x00c3 I32DivS I32DivSImm I64DivS I64DivSImm DivS i32_div_s div_s traps,
                0x0024 0x0044 0x00a4 0x00c4 I32DivU I32DivUImm I64DivU I64DivUImm DivU i32_div_u div_u traps,
                0x0025 0x0045 0x00a5 0x00c5 I32RemS I32RemSImm I64RemS I64RemSImm RemS i32_rem_s rem_s traps,
                0x0026 0x0046 0x00a6 0x00c6 I32RemU I32RemUImm I64RemU I64RemUImm RemU i32_rem_u rem_u traps,
                0x0027 0x0047 0x00a7 0x00c7 I32And I32AndImm I64And I64AndImm And i32_and and pure,
                0x0028 0x0048 0x00a8 0x00c8 I32Or I32OrImm I64Or I64OrImm Or i32_or or pure,
                0x0029 0x0049 0x00a9 0x00c9 I32Xor I32XorImm I64Xor I64XorImm Xor i32_xor xor pure,
                0x002a 0x004a 0x00aa 0x00ca I32Shl I32ShlImm I64Shl I64ShlImm Shl i32_shl shl pure,
                0x002b 0x004b 0x00ab 0x00cb I32ShrS I32ShrSImm I64ShrS I64ShrSImm ShrS i32_shr_s shr_s pure,
                0x002c 0x004c 0x00ac 0x00cc I32ShrU I32ShrUImm I64ShrU I64ShrUImm ShrU i32_shr_u shr_u pure,
                0x002d 0x004d 0x00ad 0x00cd I32Rotl I32RotlImm I64Rotl I64RotlImm Rotl i32_rotl rotl pure,
                0x002e 0x004e 0x00ae 0x00ce I32Rotr I32RotrImm I64Rotr I64RotrImm Rotr i32_rotr rotr pure,
                0x002f 0x004f 0x00af 0x00cf I32Eq I32EqImm I64Eq I64EqImm Eq i32_eq eq compare,
                0x0030 0x0050 0x00b0 0x00d0 I32Ne I32NeImm I64Ne I64NeImm Ne i32_ne ne compare,
                0x0031 0x0051 0x00b1 0x00d1 I32LtS I32LtSImm I64LtS I64LtSImm LtS i32_lt_s lt_s compare,
                0x0032 0x0052 0x00b2 0x00d2 I32LtU I32LtUImm I64LtU I64LtUImm LtU i32_lt_u lt_u compare,
                0x0033 0x0053 0x00b3 0x00d3 I32GtS I32GtSImm I64GtS I64GtSImm GtS i32_gt_s gt_s compare,
                0x0034 0x0054 0x00b4 0x00d4 I32GtU I32GtUImm I64GtU I64GtUImm GtU i32_gt_u gt_u compare,
                0x0035 0x0055 0x00b5 0x00d5 I32LeS I32LeSImm I64LeS I64LeSImm LeS i32_le_s le_s compare,
                0x0036 0x0056 0x00b6 0x00d6 I32LeU I32LeUImm I64LeU I64LeUImm LeU i32_le_u le_u compare,
                0x0037 0x0057 0x00b7 0x00d7 I32GeS I32GeSImm I64GeS I64GeSImm GeS i32_ge_s ge_s compare,
                0x0038 0x0058 0x00b8 0x00d8 I32GeU I32GeUImm I64GeU I64GeUImm GeU i32_ge_u ge_u compare,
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
            load {
                0x0100 0x0110 I32Load I32LoadLong i32 i32,
                0x0101 0x0111 I32Load8S I32Load8SLong i8 i32,
                0x0102 0x0112 I32Load8U I32Load8ULong u8 i32,
                0x0103 0x0113 I32Load16S I32Load16SLong i16 i32,
                0x0104 0x0114 I32Load16U I32Load16ULong u16 i32,
                0x0105 0x0115 I64Load I64LoadLong i64 i64,
                0x0106 0x0116 I64Load8S I64Load8SLong i8 i64,
                0x0107 0x0117 I64Load8U I64Load8ULong u8 i64,
                0x0108 0x0118 I64Load16S I64Load16SLong i16 i64,
                0x0109 0x0119 I64Load16U I64Load16ULong u16 i64,
                0x010a 0x011a I64Load32S I64Load32SLong i32 i64,
                0x010b 0x011b I64Load32U I64Load32ULong u32 i64,
            }
            store {
                0x0120 0x0130 I32Store I32StoreLong u32 i32,
                0x0121 0x0131 I32Store8 I32Store8Long u8 i32,
                0x0122 0x0132 I32Store16 I32Store16Long u16 i32,
                0x0123 0x0133 I64Store I64StoreLong u64 i64,
                0x0124 0x0134 I64Store8 I64Store8Long u8 i64,
                0x0125 0x0135 I64Store16 I64Store16Long u16 i64,
                0x0126 0x0136 I64Store32 I64Store32Long u32 i64,
            }
        }
    };
}
pub(crate) use for_each_instruction_family;

macro_rules! value_type {
    (i32) => {
        ValueType::I32
    };
    (i64) => {
        ValueType::I64
    };
}

macro_rules! define_instructions {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
        /// A v2 register instruction.
        ///
        /// Every implementation reads all sources, both words of an i64 included, before it writes
        /// the destination, so a destination may overlap any source. An immediate `rhs: i16` is
        /// sign-extended to the operation's width. Arithmetic, traps and memory accesses are those
        /// of the Wasm operators the variants are named after.
        ///
        /// - `Const`: `dst = value`; `Move`, `Move64`: `dst = src`.
        /// - Unary: `dst = op(src)`; binary and their `…Imm` forms: `dst = lhs op rhs`.
        /// - `Select`, `Select64`: `if cond == 0 { dst = src }` — Wasm `select` with its first value
        ///   already in `dst`; `cond` is an i32.
        /// - Loads and stores: at address `base + offset`, without wrapping. A `…Long` form is
        ///   followed by one `Offset` record that holds its offset; the record is never executed.
        /// - `MemorySize`, `MemoryGrow`: `memory.size`, `memory.grow` by `delta`.
        /// - `MemoryCopy`, `MemoryFill`: `memory.copy` and `memory.fill` of `len` bytes at the
        ///   address in `dst`, the fill with the low byte of `value`.
        /// - `GlobalGet`, `GlobalSet`: one 32-bit global cell; an i64 global takes two of each.
        /// - `Br`: jump; `BrEqz`/`BrNez`: jump if `cond == 0` / `cond != 0`.
        /// - Compare-branches (`BrEq` … `BrGeU`) and their `…Imm` forms: jump if `lhs cmp rhs`, on
        ///   i32 operands.
        /// - `BrTable`: followed by `len` `Br` records, executes record `min(index, len - 1)`;
        ///   the last record is the default.
        /// - `Call`: calls function `func`; its frame starts at the caller's `r(base)`, so the
        ///   params are `r(base) ..` before the call and the results after it. The callee's locals
        ///   start at zero. What its registers past them hold at entry, and what the caller's
        ///   from `base` on past the results hold after the call, is unspecified and may differ
        ///   between implementations: a producer never lets an instruction read them before a
        ///   write, and the module check does not verify that.
        /// - `CallIndirect`: the same for the function in table entry `r(index)`, which must have
        ///   signature `sig`.
        /// - `CallHost`: calls the host function the module's import `import` names, with the
        ///   params and results where `Call` has them; what it leaves of the caller's registers
        ///   from `base` on is unspecified past the results. It traps with `StackOverflow` where
        ///   a `Call` does, before the host sees it, and an error of the host ends the run.
        /// - `ReturnCall`, `ReturnCallIndirect`, `ReturnCallHost`: calls whose results are the
        ///   function's own. The params move to the start of the function's frame, which the callee
        ///   takes over, so none of them is a nested call.
        /// - `HelperRoom`, `DivSRoom`: stand in a careful module before each i64 operator that v1
        ///   runs as a call of a small helper, and trap with `StackOverflow` where that call does:
        ///   where `calls` more nested ones, or a frame up to slot `slots` of the function's own,
        ///   do not fit. `DivSRoom` is the signed division's, of `lhs` by `rhs`, which makes two
        ///   nested calls but fails between them where the quotient is no i64.
        /// - `Fuel`: takes `cost` from the fuel left, or takes nothing and traps with `OutOfFuel`
        ///   where less is left.
        /// - `Return`: the results are the words `r(base) .. r(base + count - 1)`.
        /// - `Trap`: traps with `code`.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum Instruction {
            Const { dst: Reg, value: u32 },
            Move { dst: Reg, src: Reg },
            Move64 { dst: Reg, src: Reg },
            $( $u_var { dst: Reg, src: Reg }, )*
            $( $w_var { dst: Reg, src: Reg }, )*
            $(
                $b_var { dst: Reg, lhs: Reg, rhs: Reg },
                $bi_var { dst: Reg, lhs: Reg, rhs: i16 },
                $q_var { dst: Reg, lhs: Reg, rhs: Reg },
                $qi_var { dst: Reg, lhs: Reg, rhs: i16 },
            )*
            Select { dst: Reg, src: Reg, cond: Reg },
            Select64 { dst: Reg, src: Reg, cond: Reg },
            $(
                $l_var { dst: Reg, base: Reg, offset: u16 },
                $ll_var { dst: Reg, base: Reg },
            )*
            $(
                $s_var { src: Reg, base: Reg, offset: u16 },
                $sl_var { src: Reg, base: Reg },
            )*
            Offset { value: u32 },
            MemorySize { dst: Reg },
            MemoryGrow { dst: Reg, delta: Reg },
            MemoryCopy { dst: Reg, src: Reg, len: Reg },
            MemoryFill { dst: Reg, value: Reg, len: Reg },
            GlobalGet { dst: Reg, cell: u16 },
            GlobalSet { src: Reg, cell: u16 },
            Br { target: Target },
            BrEqz { cond: Reg, target: Target },
            BrNez { cond: Reg, target: Target },
            $(
                $c_var { lhs: Reg, rhs: Reg, target: u16 },
                $ci_var { lhs: Reg, rhs: i16, target: u16 },
            )*
            BrTable { index: Reg, len: u16 },
            Call { func: u16, base: Reg },
            CallIndirect { sig: u16, base: Reg, index: Reg },
            CallHost { import: u16, base: Reg },
            ReturnCall { func: u16, base: Reg },
            ReturnCallIndirect { sig: u16, base: Reg, index: Reg },
            ReturnCallHost { import: u16, base: Reg },
            HelperRoom { calls: u16, slots: u16 },
            DivSRoom { lhs: Reg, rhs: Reg, slots: u16 },
            Fuel { cost: u32 },
            Return { base: Reg, count: u16 },
            Trap { code: TrapCode },
        }

        /// The unary i32 operations, each one instruction.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum UnaryOp {
            $( $u_op, )*
        }

        /// The unary operations with an i64 source or result, each one instruction.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum UnaryOp64 {
            $( $w_op, )*
        }

        /// The binary operations, each with a register and an immediate instruction at both
        /// widths; a comparison's result is an i32 at either.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum BinaryOp {
            $( $b_op, )*
        }

        /// The i32 comparisons a compare-branch tests.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum CmpOp {
            $( $c_op, )*
        }

        /// The loads, named after their Wasm operators.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum LoadOp {
            $( $l_var, )*
        }

        /// The stores, named after their Wasm operators.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        pub enum StoreOp {
            $( $s_var, )*
        }

        impl UnaryOp {
            pub fn instruction(self, dst: Reg, src: Reg) -> Instruction {
                match self {
                    $( Self::$u_op => Instruction::$u_var { dst, src }, )*
                }
            }
        }

        impl UnaryOp64 {
            pub fn instruction(self, dst: Reg, src: Reg) -> Instruction {
                match self {
                    $( Self::$w_op => Instruction::$w_var { dst, src }, )*
                }
            }

            pub fn source(self) -> ValueType {
                match self {
                    $( Self::$w_op => value_type!($w_src), )*
                }
            }

            pub fn result(self) -> ValueType {
                match self {
                    $( Self::$w_op => value_type!($w_dst), )*
                }
            }
        }

        impl BinaryOp {
            /// The instruction on operands of type `ty`.
            pub fn instruction(self, ty: ValueType, dst: Reg, lhs: Reg, rhs: Reg) -> Instruction {
                match (self, ty) {
                    $(
                        (Self::$b_op, ValueType::I32) => Instruction::$b_var { dst, lhs, rhs },
                        (Self::$b_op, ValueType::I64) => Instruction::$q_var { dst, lhs, rhs },
                    )*
                }
            }

            /// The immediate instruction on operands of type `ty`.
            pub fn instruction_imm(self, ty: ValueType, dst: Reg, lhs: Reg, rhs: i16) -> Instruction {
                match (self, ty) {
                    $(
                        (Self::$b_op, ValueType::I32) => Instruction::$bi_var { dst, lhs, rhs },
                        (Self::$b_op, ValueType::I64) => Instruction::$qi_var { dst, lhs, rhs },
                    )*
                }
            }

            /// The type of the result on operands of type `ty`: i32 for a comparison.
            pub fn result(self, ty: ValueType) -> ValueType {
                match self.comparison() {
                    Some(_) => ValueType::I32,
                    None => ty,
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
            pub fn branch(self, lhs: Reg, rhs: Reg, target: u16) -> Instruction {
                match self {
                    $( Self::$c_op => Instruction::$c_var { lhs, rhs, target }, )*
                }
            }

            pub fn branch_imm(self, lhs: Reg, rhs: i16, target: u16) -> Instruction {
                match self {
                    $( Self::$c_op => Instruction::$ci_var { lhs, rhs, target }, )*
                }
            }
        }

        impl LoadOp {
            pub fn instruction(self, dst: Reg, base: Reg, offset: u16) -> Instruction {
                match self {
                    $( Self::$l_var => Instruction::$l_var { dst, base, offset }, )*
                }
            }

            /// The long form, to be followed by the `Offset` record.
            pub fn instruction_long(self, dst: Reg, base: Reg) -> Instruction {
                match self {
                    $( Self::$l_var => Instruction::$ll_var { dst, base }, )*
                }
            }

            /// The bytes read from memory.
            pub fn bytes(self) -> usize {
                match self {
                    $( Self::$l_var => size_of::<$l_memory>(), )*
                }
            }

            /// Whether the bytes read are sign-extended to the result; a full-width load
            /// extends nothing.
            pub fn signed(self) -> bool {
                match self {
                    $( Self::$l_var => <$l_memory>::MIN != 0, )*
                }
            }

            pub fn result(self) -> ValueType {
                match self {
                    $( Self::$l_var => value_type!($l_value), )*
                }
            }
        }

        impl StoreOp {
            pub fn instruction(self, src: Reg, base: Reg, offset: u16) -> Instruction {
                match self {
                    $( Self::$s_var => Instruction::$s_var { src, base, offset }, )*
                }
            }

            /// The long form, to be followed by the `Offset` record.
            pub fn instruction_long(self, src: Reg, base: Reg) -> Instruction {
                match self {
                    $( Self::$s_var => Instruction::$sl_var { src, base }, )*
                }
            }

            /// The bytes written to memory: the low bytes of the source.
            pub fn bytes(self) -> usize {
                match self {
                    $( Self::$s_var => size_of::<$s_memory>(), )*
                }
            }

            pub fn source(self) -> ValueType {
                match self {
                    $( Self::$s_var => value_type!($s_value), )*
                }
            }
        }

        impl Instruction {
            /// This instruction by its family, with the operation it performs.
            pub fn family(self) -> Family {
                match self {
                    Self::Const { dst, value } => Family::Const { dst, value },
                    Self::Move { dst, src } => Family::Move { dst, src },
                    Self::Move64 { dst, src } => Family::Move64 { dst, src },
                    $( Self::$u_var { dst, src } => Family::Unary { op: UnaryOp::$u_op, dst, src }, )*
                    $( Self::$w_var { dst, src } => Family::Unary64 { op: UnaryOp64::$w_op, dst, src }, )*
                    $(
                        Self::$b_var { dst, lhs, rhs } => {
                            Family::Binary { op: BinaryOp::$b_op, dst, lhs, rhs: Rhs::Reg(rhs) }
                        }
                        Self::$bi_var { dst, lhs, rhs } => {
                            Family::Binary { op: BinaryOp::$b_op, dst, lhs, rhs: Rhs::Imm(rhs) }
                        }
                        Self::$q_var { dst, lhs, rhs } => {
                            Family::Binary64 { op: BinaryOp::$b_op, dst, lhs, rhs: Rhs::Reg(rhs) }
                        }
                        Self::$qi_var { dst, lhs, rhs } => {
                            Family::Binary64 { op: BinaryOp::$b_op, dst, lhs, rhs: Rhs::Imm(rhs) }
                        }
                    )*
                    Self::Select { dst, src, cond } => Family::Select { dst, src, cond },
                    Self::Select64 { dst, src, cond } => Family::Select64 { dst, src, cond },
                    $(
                        Self::$l_var { dst, base, offset } => {
                            Family::Load { op: LoadOp::$l_var, dst, base, offset: MemoryOffset::Short(offset) }
                        }
                        Self::$ll_var { dst, base } => {
                            Family::Load { op: LoadOp::$l_var, dst, base, offset: MemoryOffset::Long }
                        }
                    )*
                    $(
                        Self::$s_var { src, base, offset } => {
                            Family::Store { op: StoreOp::$s_var, src, base, offset: MemoryOffset::Short(offset) }
                        }
                        Self::$sl_var { src, base } => {
                            Family::Store { op: StoreOp::$s_var, src, base, offset: MemoryOffset::Long }
                        }
                    )*
                    Self::Offset { value } => Family::Offset { value },
                    Self::MemorySize { dst } => Family::MemorySize { dst },
                    Self::MemoryGrow { dst, delta } => Family::MemoryGrow { dst, delta },
                    Self::MemoryCopy { dst, src, len } => Family::MemoryCopy { dst, src, len },
                    Self::MemoryFill { dst, value, len } => Family::MemoryFill { dst, value, len },
                    Self::GlobalGet { dst, cell } => Family::GlobalGet { dst, cell },
                    Self::GlobalSet { src, cell } => Family::GlobalSet { src, cell },
                    Self::Br { target } => Family::Br { target },
                    Self::BrEqz { cond, target } => Family::BrEqz { cond, target },
                    Self::BrNez { cond, target } => Family::BrNez { cond, target },
                    $(
                        Self::$c_var { lhs, rhs, target } => {
                            Family::BrCmp { op: CmpOp::$c_op, lhs, rhs: Rhs::Reg(rhs), target: target.into() }
                        }
                        Self::$ci_var { lhs, rhs, target } => {
                            Family::BrCmp { op: CmpOp::$c_op, lhs, rhs: Rhs::Imm(rhs), target: target.into() }
                        }
                    )*
                    Self::BrTable { index, len } => Family::BrTable { index, len },
                    Self::Call { func, base } => Family::Call { func, base },
                    Self::CallIndirect { sig, base, index } => Family::CallIndirect { sig, base, index },
                    Self::CallHost { import, base } => Family::CallHost { import, base },
                    Self::ReturnCall { func, base } => Family::ReturnCall { func, base },
                    Self::ReturnCallIndirect { sig, base, index } => {
                        Family::ReturnCallIndirect { sig, base, index }
                    }
                    Self::ReturnCallHost { import, base } => Family::ReturnCallHost { import, base },
                    Self::HelperRoom { calls, slots } => Family::HelperRoom { calls, slots },
                    Self::DivSRoom { lhs, rhs, slots } => Family::DivSRoom { lhs, rhs, slots },
                    Self::Fuel { cost } => Family::Fuel { cost },
                    Self::Return { base, count } => Family::Return { base, count },
                    Self::Trap { code } => Family::Trap { code },
                }
            }

            /// Redirects the register this instruction writes, the first of a pair; `false` for
            /// one that writes none it names.
            pub(crate) fn set_result(&mut self, reg: Reg) -> bool {
                match self {
                    Self::Const { dst, .. }
                    | Self::Move { dst, .. }
                    | Self::Move64 { dst, .. }
                    | Self::Select { dst, .. }
                    | Self::Select64 { dst, .. }
                    | Self::MemorySize { dst }
                    | Self::MemoryGrow { dst, .. }
                    | Self::GlobalGet { dst, .. } => *dst = reg,
                    $( Self::$u_var { dst, .. } => *dst = reg, )*
                    $( Self::$w_var { dst, .. } => *dst = reg, )*
                    $(
                        Self::$b_var { dst, .. }
                        | Self::$q_var { dst, .. } => *dst = reg,
                        Self::$bi_var { dst, .. }
                        | Self::$qi_var { dst, .. } => *dst = reg,
                    )*
                    $( Self::$l_var { dst, .. } | Self::$ll_var { dst, .. } => *dst = reg, )*
                    Self::Offset { .. }
                    | Self::MemoryCopy { .. }
                    | Self::MemoryFill { .. }
                    | Self::GlobalSet { .. }
                    | Self::Br { .. }
                    | Self::BrEqz { .. }
                    | Self::BrNez { .. }
                    | Self::BrTable { .. }
                    | Self::Call { .. }
                    | Self::CallIndirect { .. }
                    | Self::CallHost { .. }
                    | Self::ReturnCall { .. }
                    | Self::ReturnCallIndirect { .. }
                    | Self::ReturnCallHost { .. }
                    | Self::HelperRoom { .. }
                    | Self::DivSRoom { .. }
                    | Self::Fuel { .. }
                    | Self::Return { .. }
                    | Self::Trap { .. } => return false,
                    $( Self::$s_var { .. } | Self::$sl_var { .. } => return false, )*
                    $( Self::$c_var { .. } | Self::$ci_var { .. } => return false, )*
                }
                true
            }

            /// Redirects the branch target of this instruction; `false` for one that has none.
            ///
            /// # Errors
            ///
            /// It is a compare-branch, and `to` does not fit the 16 bits of its target.
            pub(crate) fn set_target(&mut self, to: Target) -> Result<bool, Error> {
                let near = u16::try_from(to).map_err(|_| Error::TargetOutOfReach { target: to });
                match self {
                    Self::Br { target }
                    | Self::BrEqz { target, .. }
                    | Self::BrNez { target, .. } => *target = to,
                    $(
                        Self::$c_var { target, .. } => *target = near?,
                        Self::$ci_var { target, .. } => *target = near?,
                    )*
                    Self::Const { .. }
                    | Self::Move { .. }
                    | Self::Move64 { .. }
                    | Self::Select { .. }
                    | Self::Select64 { .. }
                    | Self::Offset { .. }
                    | Self::MemorySize { .. }
                    | Self::MemoryGrow { .. }
                    | Self::MemoryCopy { .. }
                    | Self::MemoryFill { .. }
                    | Self::GlobalGet { .. }
                    | Self::GlobalSet { .. }
                    | Self::BrTable { .. }
                    | Self::Call { .. }
                    | Self::CallIndirect { .. }
                    | Self::CallHost { .. }
                    | Self::ReturnCall { .. }
                    | Self::ReturnCallIndirect { .. }
                    | Self::ReturnCallHost { .. }
                    | Self::HelperRoom { .. }
                    | Self::DivSRoom { .. }
                    | Self::Fuel { .. }
                    | Self::Return { .. }
                    | Self::Trap { .. } => return Ok(false),
                    $( Self::$u_var { .. } => return Ok(false), )*
                    $( Self::$w_var { .. } => return Ok(false), )*
                    $(
                        Self::$b_var { .. }
                        | Self::$bi_var { .. }
                        | Self::$q_var { .. }
                        | Self::$qi_var { .. } => return Ok(false),
                    )*
                    $( Self::$l_var { .. } | Self::$ll_var { .. } => return Ok(false), )*
                    $( Self::$s_var { .. } | Self::$sl_var { .. } => return Ok(false), )*
                }
                Ok(true)
            }
        }
    };
}

for_each_instruction_family!(define_instructions);

// the executor dispatches on the enum and the codec maps it onto 8-byte records
const _: () = assert!(size_of::<Instruction>() == 8);

impl Instruction {
    /// The branch target of this instruction, if it has one.
    pub fn target(&self) -> Option<Target> {
        match self.family() {
            Family::Br { target }
            | Family::BrEqz { target, .. }
            | Family::BrNez { target, .. }
            | Family::BrCmp { target, .. } => Some(target),
            Family::Const { .. }
            | Family::Move { .. }
            | Family::Move64 { .. }
            | Family::Unary { .. }
            | Family::Unary64 { .. }
            | Family::Binary { .. }
            | Family::Binary64 { .. }
            | Family::Select { .. }
            | Family::Select64 { .. }
            | Family::Load { .. }
            | Family::Store { .. }
            | Family::Offset { .. }
            | Family::MemorySize { .. }
            | Family::MemoryGrow { .. }
            | Family::MemoryCopy { .. }
            | Family::MemoryFill { .. }
            | Family::GlobalGet { .. }
            | Family::GlobalSet { .. }
            | Family::BrTable { .. }
            | Family::Call { .. }
            | Family::CallIndirect { .. }
            | Family::CallHost { .. }
            | Family::ReturnCall { .. }
            | Family::ReturnCallIndirect { .. }
            | Family::ReturnCallHost { .. }
            | Family::HelperRoom { .. }
            | Family::DivSRoom { .. }
            | Family::Fuel { .. }
            | Family::Return { .. }
            | Family::Trap { .. } => None,
        }
    }

    /// Whether an `Offset` record holding this load's or store's offset follows it.
    pub(crate) fn is_long(&self) -> bool {
        matches!(
            self.family(),
            Family::Load {
                offset: MemoryOffset::Long,
                ..
            } | Family::Store {
                offset: MemoryOffset::Long,
                ..
            }
        )
    }

    /// Every register operand with its type and what the instruction does with it. The `base` of the
    /// calls and of `Return` is a position in the frame that may equal its size, not a register
    /// operand: [`crate::v2::Module::accesses`] has the registers from there on too.
    pub fn operands(&self) -> impl Iterator<Item = (Reg, ValueType, Access)> {
        use Access::{Read, ReadWrite, Write};
        use ValueType::{I32, I64};
        let rhs = |rhs, ty| match rhs {
            Rhs::Reg(reg) => Some((reg, ty, Read)),
            Rhs::Imm(_) => None,
        };
        let operands = match self.family() {
            Family::Const { dst, .. }
            | Family::MemorySize { dst }
            | Family::GlobalGet { dst, .. } => [Some((dst, I32, Write)), None, None],
            Family::Move { dst, src } | Family::Unary { dst, src, .. } => {
                [Some((dst, I32, Write)), Some((src, I32, Read)), None]
            }
            Family::Move64 { dst, src } => [Some((dst, I64, Write)), Some((src, I64, Read)), None],
            Family::Unary64 { op, dst, src } => [
                Some((dst, op.result(), Write)),
                Some((src, op.source(), Read)),
                None,
            ],
            Family::Binary {
                dst,
                lhs,
                rhs: right,
                ..
            } => [
                Some((dst, I32, Write)),
                Some((lhs, I32, Read)),
                rhs(right, I32),
            ],
            Family::Binary64 {
                op,
                dst,
                lhs,
                rhs: right,
            } => [
                Some((dst, op.result(I64), Write)),
                Some((lhs, I64, Read)),
                rhs(right, I64),
            ],
            Family::Select { dst, src, cond } => [
                Some((dst, I32, ReadWrite)),
                Some((src, I32, Read)),
                Some((cond, I32, Read)),
            ],
            Family::Select64 { dst, src, cond } => [
                Some((dst, I64, ReadWrite)),
                Some((src, I64, Read)),
                Some((cond, I32, Read)),
            ],
            Family::Load { op, dst, base, .. } => [
                Some((dst, op.result(), Write)),
                Some((base, I32, Read)),
                None,
            ],
            Family::Store { op, src, base, .. } => [
                Some((src, op.source(), Read)),
                Some((base, I32, Read)),
                None,
            ],
            Family::MemoryGrow { dst, delta } => {
                [Some((dst, I32, Write)), Some((delta, I32, Read)), None]
            }
            Family::MemoryCopy { dst, src, len } => {
                [dst, src, len].map(|reg| Some((reg, I32, Read)))
            }
            Family::MemoryFill { dst, value, len } => {
                [dst, value, len].map(|reg| Some((reg, I32, Read)))
            }
            Family::GlobalSet { src, .. } => [Some((src, I32, Read)), None, None],
            Family::BrEqz { cond, .. } | Family::BrNez { cond, .. } => {
                [Some((cond, I32, Read)), None, None]
            }
            Family::BrCmp {
                lhs, rhs: right, ..
            } => [Some((lhs, I32, Read)), rhs(right, I32), None],
            Family::DivSRoom { lhs, rhs, .. } => {
                [Some((lhs, I64, Read)), Some((rhs, I64, Read)), None]
            }
            Family::BrTable { index, .. }
            | Family::CallIndirect { index, .. }
            | Family::ReturnCallIndirect { index, .. } => [Some((index, I32, Read)), None, None],
            Family::Offset { .. }
            | Family::Br { .. }
            | Family::Call { .. }
            | Family::CallHost { .. }
            | Family::ReturnCall { .. }
            | Family::ReturnCallHost { .. }
            | Family::HelperRoom { .. }
            | Family::Fuel { .. }
            | Family::Return { .. }
            | Family::Trap { .. } => [None; 3],
        };
        operands.into_iter().flatten()
    }
}

/// The right operand of a binary operation or a compare-branch: a register, or the immediate
/// of the `…Imm` form, sign-extended to the operation's width.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Rhs {
    Reg(Reg),
    Imm(i16),
}

/// Where a load or store takes its offset from.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum MemoryOffset {
    /// The instruction's own field.
    Short(u16),
    /// The `Offset` record that follows the instruction.
    Long,
}

/// An [`Instruction`] by its family: the arithmetic, memory and compare-branch instructions
/// carry their operation instead of one variant per operation and form.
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
    Move64 {
        dst: Reg,
        src: Reg,
    },
    Unary {
        op: UnaryOp,
        dst: Reg,
        src: Reg,
    },
    Unary64 {
        op: UnaryOp64,
        dst: Reg,
        src: Reg,
    },
    Binary {
        op: BinaryOp,
        dst: Reg,
        lhs: Reg,
        rhs: Rhs,
    },
    /// On i64 operands; a comparison's `dst` is one i32 register.
    Binary64 {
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
    Select64 {
        dst: Reg,
        src: Reg,
        cond: Reg,
    },
    Load {
        op: LoadOp,
        dst: Reg,
        base: Reg,
        offset: MemoryOffset,
    },
    Store {
        op: StoreOp,
        src: Reg,
        base: Reg,
        offset: MemoryOffset,
    },
    Offset {
        value: u32,
    },
    MemorySize {
        dst: Reg,
    },
    MemoryGrow {
        dst: Reg,
        delta: Reg,
    },
    MemoryCopy {
        dst: Reg,
        src: Reg,
        len: Reg,
    },
    MemoryFill {
        dst: Reg,
        value: Reg,
        len: Reg,
    },
    GlobalGet {
        dst: Reg,
        cell: u16,
    },
    GlobalSet {
        src: Reg,
        cell: u16,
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
    Call {
        func: u16,
        base: Reg,
    },
    CallIndirect {
        sig: u16,
        base: Reg,
        index: Reg,
    },
    CallHost {
        import: u16,
        base: Reg,
    },
    ReturnCall {
        func: u16,
        base: Reg,
    },
    ReturnCallIndirect {
        sig: u16,
        base: Reg,
        index: Reg,
    },
    ReturnCallHost {
        import: u16,
        base: Reg,
    },
    HelperRoom {
        calls: u16,
        slots: u16,
    },
    DivSRoom {
        lhs: Reg,
        rhs: Reg,
        slots: u16,
    },
    Fuel {
        cost: u32,
    },
    Return {
        base: Reg,
        count: u16,
    },
    Trap {
        code: TrapCode,
    },
}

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
            unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
            binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
            compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
            load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
            store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
        ) => {
            $(
                assert_eq!(
                    Instruction::$u_var { dst: 1, src: 2 }.family(),
                    Family::Unary { op: UnaryOp::$u_op, dst: 1, src: 2 },
                );
            )*
            $(
                assert_eq!(
                    Instruction::$w_var { dst: 1, src: 2 }.family(),
                    Family::Unary64 { op: UnaryOp64::$w_op, dst: 1, src: 2 },
                );
            )*
            $(
                assert_eq!(
                    Instruction::$q_var { dst: 1, lhs: 2, rhs: 3 }.family(),
                    Family::Binary64 { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Reg(3) },
                );
                assert_eq!(
                    Instruction::$qi_var { dst: 1, lhs: 2, rhs: -3 }.family(),
                    Family::Binary64 { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Imm(-3) },
                );
            )*
            $(
                assert_eq!(
                    Instruction::$l_var { dst: 1, base: 2, offset: 3 }.family(),
                    Family::Load { op: LoadOp::$l_var, dst: 1, base: 2, offset: MemoryOffset::Short(3) },
                );
                assert_eq!(
                    Instruction::$ll_var { dst: 1, base: 2 }.family(),
                    Family::Load { op: LoadOp::$l_var, dst: 1, base: 2, offset: MemoryOffset::Long },
                );
            )*
            $(
                assert_eq!(
                    Instruction::$s_var { src: 1, base: 2, offset: 3 }.family(),
                    Family::Store { op: StoreOp::$s_var, src: 1, base: 2, offset: MemoryOffset::Short(3) },
                );
                assert_eq!(
                    Instruction::$sl_var { src: 1, base: 2 }.family(),
                    Family::Store { op: StoreOp::$s_var, src: 1, base: 2, offset: MemoryOffset::Long },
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
            (
                Instruction::Move64 { dst: 1, src: 2 },
                Family::Move64 { dst: 1, src: 2 },
            ),
            (
                Instruction::Select64 {
                    dst: 1,
                    src: 2,
                    cond: 3,
                },
                Family::Select64 {
                    dst: 1,
                    src: 2,
                    cond: 3,
                },
            ),
            (
                Instruction::Offset { value: 7 },
                Family::Offset { value: 7 },
            ),
            (
                Instruction::MemorySize { dst: 1 },
                Family::MemorySize { dst: 1 },
            ),
            (
                Instruction::MemoryGrow { dst: 1, delta: 2 },
                Family::MemoryGrow { dst: 1, delta: 2 },
            ),
            (
                Instruction::MemoryCopy {
                    dst: 1,
                    src: 2,
                    len: 3,
                },
                Family::MemoryCopy {
                    dst: 1,
                    src: 2,
                    len: 3,
                },
            ),
            (
                Instruction::MemoryFill {
                    dst: 1,
                    value: 2,
                    len: 3,
                },
                Family::MemoryFill {
                    dst: 1,
                    value: 2,
                    len: 3,
                },
            ),
            (
                Instruction::GlobalGet { dst: 1, cell: 2 },
                Family::GlobalGet { dst: 1, cell: 2 },
            ),
            (
                Instruction::GlobalSet { src: 1, cell: 2 },
                Family::GlobalSet { src: 1, cell: 2 },
            ),
            (
                Instruction::Call { func: 1, base: 2 },
                Family::Call { func: 1, base: 2 },
            ),
            (
                Instruction::CallIndirect {
                    sig: 1,
                    base: 2,
                    index: 3,
                },
                Family::CallIndirect {
                    sig: 1,
                    base: 2,
                    index: 3,
                },
            ),
            (
                Instruction::CallHost { import: 1, base: 2 },
                Family::CallHost { import: 1, base: 2 },
            ),
            (
                Instruction::ReturnCall { func: 1, base: 2 },
                Family::ReturnCall { func: 1, base: 2 },
            ),
            (
                Instruction::ReturnCallIndirect {
                    sig: 1,
                    base: 2,
                    index: 3,
                },
                Family::ReturnCallIndirect {
                    sig: 1,
                    base: 2,
                    index: 3,
                },
            ),
            (
                Instruction::ReturnCallHost { import: 1, base: 2 },
                Family::ReturnCallHost { import: 1, base: 2 },
            ),
            (
                Instruction::HelperRoom { calls: 1, slots: 2 },
                Family::HelperRoom { calls: 1, slots: 2 },
            ),
            (
                Instruction::DivSRoom {
                    lhs: 1,
                    rhs: 2,
                    slots: 3,
                },
                Family::DivSRoom {
                    lhs: 1,
                    rhs: 2,
                    slots: 3,
                },
            ),
            (Instruction::Fuel { cost: 7 }, Family::Fuel { cost: 7 }),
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
