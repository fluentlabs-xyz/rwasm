mod family;
mod list;
#[cfg(test)]
mod tests;

use crate::{v2::Error, TrapCode};
use core::{
    convert::Infallible,
    mem::{align_of, size_of},
};
pub use family::{Family, MemoryOffset, Rhs, WideOp};
pub(crate) use list::{flat_list, for_each_instruction, for_each_instruction_family};

/// A register of a function's frame by its number: `r0..r(params-1)` are the parameters, then the
/// declared locals, then one register per operand-stack height.
pub type Reg = u16;

/// The bytes of a register.
pub(crate) const REGISTER_BYTES: u16 = size_of::<u32>() as u16;

/// A register of a function's frame by its distance in bytes from the start of the frame, which is
/// how the module's code names it.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Place(u16);

impl Place {
    /// The place of register `reg`, or `None` where its distance is more than a field holds.
    pub const fn new(reg: Reg) -> Option<Self> {
        match reg.checked_mul(REGISTER_BYTES) {
            Some(bytes) => Some(Self(bytes)),
            None => None,
        }
    }

    /// The number of the register.
    pub const fn register(self) -> Reg {
        self.0 / REGISTER_BYTES
    }

    /// The distance from the start of the frame.
    pub const fn bytes(self) -> u16 {
        self.0
    }
}

impl From<Place> for Reg {
    #[inline]
    fn from(place: Place) -> Self {
        place.register()
    }
}

/// An instruction index inside the function, absolute.
pub type Target = u32;

/// What registers hold of a value: an i32 occupies one, an i64 two consecutive ones, its low word
/// in the first; an operand names the first. A float is there as its bits, a reference as the word
/// that [`crate::v2::Module::callee`] reads.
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

/// The type of a param or result as Wasm has it: an indirect call tells an f32 from an i32, and
/// either from a reference.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum WasmType {
    I32,
    I64,
    F32,
    F64,
    FuncRef,
    ExternRef,
}

impl WasmType {
    pub fn in_registers(self) -> ValueType {
        match self {
            Self::I32 | Self::F32 | Self::FuncRef | Self::ExternRef => ValueType::I32,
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

macro_rules! value_type {
    (i32) => {
        ValueType::I32
    };
    (i64) => {
        ValueType::I64
    };
}

macro_rules! define_instruction {
    ($( $code:literal $var:ident { $($field:ident: $ty:ident $kind:ident),* } $rule:ident; )*) => {
        /// A v2 register instruction. `R` is what names a register: its [`Place`], as the module's
        /// code has it, or its number, a [`Reg`], in code that is still being written.
        ///
        /// Every implementation reads all sources, both words of an i64 included, before it writes
        /// the destination, so a destination may overlap any source. An immediate `rhs: i16` is
        /// sign-extended to the operation's width. Arithmetic, traps and memory accesses are those
        /// of the Wasm operators the variants are named after.
        ///
        /// - `Const`: `dst = value`; `Move`, `Move64`: `dst = src`.
        /// - Unary: `dst = op(src)`; binary and their `…Imm` forms: `dst = lhs op rhs`.
        /// - `Select`, `Select64`: `if cond == 0 { dst = src }` — Wasm `select` with its first
        ///   value already in `dst`; `cond` is an i32.
        /// - Loads and stores: at address `base + offset`, without wrapping. A `…Long` form is
        ///   followed by one `Offset` record that holds its offset; the record is never executed.
        /// - `MemorySize`, `MemoryGrow`: `memory.size`, `memory.grow` by `delta`.
        /// - `MemoryCopy`, `MemoryFill`: `memory.copy` and `memory.fill` of `len` bytes at the
        ///   address in `dst`, the fill with the low byte of `value`.
        /// - `MemoryInit`: `memory.init` of `len` bytes at the address in `dst` with those from
        ///   `src` on of the data segment `source` of the `Objects` record behind it.
        /// - `TableGet`, `TableSet`, `TableSize`: one entry of a table, or how many it has.
        /// - `TableGrow`, `TableFill`: `table.grow` by `delta` and `table.fill` of `len` entries
        ///   from `dst` on, both with the reference in `value`; the `Objects` record behind them
        ///   names the table.
        /// - `TableCopy`, `TableInit`: `table.copy` and `table.init` of `len` entries at `dst` with
        ///   those from `src` on of the table or of the element segment `source` of the `Objects`
        ///   record behind them.
        /// - `ElemDrop`, `DataDrop`: `elem.drop`, `data.drop`.
        /// - `Objects`: the table and the segment or other table of the instruction before it; zero
        ///   for one that this has none of. It is never executed.
        /// - `I64MulWideS`, `I64MulWideU`: the 128 bits of a product of two i64, in the four
        ///   registers from `dst` on, the lowest first. `I64Add128`, `I64Sub128`: a sum and a
        ///   difference of two such numbers.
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
        ///   signature `sig`: one of another traps with `BadSignature`, also where no call can be
        ///   opened any more.
        /// - `CallTable`: as `CallIndirect`, through the table that the `Objects` record behind it
        ///   names; `CallIndirect` is through the first.
        /// - `CallHost`: calls the host function the module's import `import` names, with the
        ///   params and results where `Call` has them; what it leaves of the caller's registers
        ///   from `base` on is unspecified past the results. It traps with `StackOverflow` where
        ///   a `Call` does, before the host sees it, and an error of the host ends the run.
        /// - `ReturnCall`, `ReturnCallIndirect`, `ReturnCallTable`, `ReturnCallHost`: calls whose
        ///   results are the function's own. The params move to the start of the function's frame,
        ///   which the callee takes over, so none of them is a nested call.
        /// - `Fuel`: takes `cost` from the fuel left, or takes nothing and traps with `OutOfFuel`
        ///   where less is left.
        /// - `Return`: the results are the words `r(base) .. r(base + count - 1)`.
        /// - `Trap`: traps with `code`.
        // The module's code is read as this type where it lies: `repr` puts the opcode first and
        // the fields behind it in their order, as the assertions below have it.
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum Instruction<R = Place> {
            $( $var { $($field: $ty),* } = $code, )*
        }

        impl<R> Instruction<R> {
            /// This instruction with each register named by what `name` makes of its name.
            fn renamed<S, E>(self, name: impl Fn(R) -> Result<S, E>) -> Result<Instruction<S>, E> {
                Ok(match self {
                    $( Self::$var { $($field),* } => Instruction::$var { $($field: renamed!($ty name $field)),* }, )*
                })
            }
        }

        impl Instruction {
            /// The two words that the module's code has for this instruction: the opcode and three
            /// `u16`, a field that it does not use as zero.
            pub(crate) fn record(self) -> [u32; 2] {
                match self {
                    $( Self::$var { $($field),* } => {
                        let [opcode, a, b, c] = fields!($code $($ty $field),*).map(u32::from);
                        [opcode | a << 16, b | c << 16]
                    } )*
                }
            }
        }

        // for each opcode a record of known bytes is read as its variant with these fields
        const _: () = {
            $( assert_layout!($code $var { $($ty $field),* }); )*
        };
    };
}

/// A field with its name changed if it names a register.
macro_rules! renamed {
    (R $name:ident $field:ident) => {
        $name($field)?
    };
    ($ty:ident $name:ident $field:ident) => {
        $field
    };
}

/// A field as the `u16` that a record has for it.
macro_rules! field {
    (R $field:ident) => {
        $field.0
    };
    ($ty:ident $field:ident) => {
        $field as u16
    };
}

/// The record of an instruction with these fields.
macro_rules! fields {
    ($code:literal $ty:ident $field:ident) => {
        fields!(@wide $ty $code, 0, $field, { [$code, field!($ty $field), 0, 0] })
    };
    ($code:literal $a_ty:ident $a:ident, $ty:ident $field:ident) => {
        fields!(@wide $ty $code, field!($a_ty $a), $field, { [$code, field!($a_ty $a), field!($ty $field), 0] })
    };
    ($code:literal $a_ty:ident $a:ident, $b_ty:ident $b:ident, $c_ty:ident $c:ident) => {
        [$code, field!($a_ty $a), field!($b_ty $b), field!($c_ty $c)]
    };
    // a 32-bit number, its low half first, lies on a word
    (@wide u32 $code:literal, $a:expr, $number:ident, $narrow:tt) => {
        [$code, $a, $number as u16, ($number >> 16) as u16]
    };
    (@wide Target $($rest:tt)*) => {
        fields!(@wide u32 $($rest)*)
    };
    (@wide $ty:ident $code:literal, $a:expr, $field:ident, $narrow:tt) => {
        $narrow
    };
}

macro_rules! assert_layout {
    ($code:literal $var:ident { $($ty:ident $field:ident),* }) => {
        // none is zero, and the first is a trap code that exists
        let fields = [0x0007u16, 0x2436, 0x5a6c];
        let words = [
            $code | (fields[0] as u32) << 16,
            fields[1] as u32 | (fields[2] as u32) << 16,
        ];
        // SAFETY: the opcode is one of the variants, and of the types of fields only `TrapCode` has
        // values that are none of it; 7 is one.
        let read: Instruction = unsafe { core::mem::transmute::<[u32; 2], Instruction>(words) };
        let Instruction::$var { $($field),* } = read else {
            panic!("the opcode is another instruction's");
        };
        // zero is what `fields` gives for one that the variant does not have
        let [_, a, b, c] = fields!($code $($ty $field),*);
        assert!(a == fields[0] || a == 0);
        assert!(b == fields[1] || b == 0);
        assert!(c == fields[2] || c == 0);
    };
}

for_each_instruction!(define_instruction);

macro_rules! define_instructions {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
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
            pub fn instruction<R>(self, dst: R, src: R) -> Instruction<R> {
                match self {
                    $( Self::$u_op => Instruction::$u_var { dst, src }, )*
                }
            }
        }

        impl UnaryOp64 {
            pub fn instruction<R>(self, dst: R, src: R) -> Instruction<R> {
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
            pub fn instruction<R>(self, ty: ValueType, dst: R, lhs: R, rhs: R) -> Instruction<R> {
                match (self, ty) {
                    $(
                        (Self::$b_op, ValueType::I32) => Instruction::$b_var { dst, lhs, rhs },
                        (Self::$b_op, ValueType::I64) => Instruction::$q_var { dst, lhs, rhs },
                    )*
                }
            }

            /// The immediate instruction on operands of type `ty`.
            pub fn instruction_imm<R>(self, ty: ValueType, dst: R, lhs: R, rhs: i16) -> Instruction<R> {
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
            pub fn branch<R>(self, lhs: R, rhs: R, target: u16) -> Instruction<R> {
                match self {
                    $( Self::$c_op => Instruction::$c_var { lhs, rhs, target }, )*
                }
            }

            pub fn branch_imm<R>(self, lhs: R, rhs: i16, target: u16) -> Instruction<R> {
                match self {
                    $( Self::$c_op => Instruction::$ci_var { lhs, rhs, target }, )*
                }
            }
        }

        impl LoadOp {
            pub fn instruction<R>(self, dst: R, base: R, offset: u16) -> Instruction<R> {
                match self {
                    $( Self::$l_var => Instruction::$l_var { dst, base, offset }, )*
                }
            }

            /// The long form, to be followed by the `Offset` record.
            pub fn instruction_long<R>(self, dst: R, base: R) -> Instruction<R> {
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
            pub fn instruction<R>(self, src: R, base: R, offset: u16) -> Instruction<R> {
                match self {
                    $( Self::$s_var => Instruction::$s_var { src, base, offset }, )*
                }
            }

            /// The long form, to be followed by the `Offset` record.
            pub fn instruction_long<R>(self, src: R, base: R) -> Instruction<R> {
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

        impl<R: Copy + Into<Reg>> Instruction<R> {
            /// This instruction by its family, with the operation it performs.
            pub fn family(self) -> Family {
                match self {
                    Self::Const { dst, value } => Family::Const { dst: dst.into(), value },
                    Self::Move { dst, src } => Family::Move { dst: dst.into(), src: src.into() },
                    Self::Move64 { dst, src } => Family::Move64 { dst: dst.into(), src: src.into() },
                    $( Self::$u_var { dst, src } => Family::Unary { op: UnaryOp::$u_op, dst: dst.into(), src: src.into() }, )*
                    $( Self::$w_var { dst, src } => Family::Unary64 { op: UnaryOp64::$w_op, dst: dst.into(), src: src.into() }, )*
                    $(
                        Self::$b_var { dst, lhs, rhs } => {
                            Family::Binary { op: BinaryOp::$b_op, dst: dst.into(), lhs: lhs.into(), rhs: Rhs::Reg(rhs.into()) }
                        }
                        Self::$bi_var { dst, lhs, rhs } => {
                            Family::Binary { op: BinaryOp::$b_op, dst: dst.into(), lhs: lhs.into(), rhs: Rhs::Imm(rhs) }
                        }
                        Self::$q_var { dst, lhs, rhs } => {
                            Family::Binary64 { op: BinaryOp::$b_op, dst: dst.into(), lhs: lhs.into(), rhs: Rhs::Reg(rhs.into()) }
                        }
                        Self::$qi_var { dst, lhs, rhs } => {
                            Family::Binary64 { op: BinaryOp::$b_op, dst: dst.into(), lhs: lhs.into(), rhs: Rhs::Imm(rhs) }
                        }
                    )*
                    Self::Select { dst, src, cond } => Family::Select { dst: dst.into(), src: src.into(), cond: cond.into() },
                    Self::Select64 { dst, src, cond } => Family::Select64 { dst: dst.into(), src: src.into(), cond: cond.into() },
                    $(
                        Self::$l_var { dst, base, offset } => {
                            Family::Load { op: LoadOp::$l_var, dst: dst.into(), base: base.into(), offset: MemoryOffset::Short(offset) }
                        }
                        Self::$ll_var { dst, base } => {
                            Family::Load { op: LoadOp::$l_var, dst: dst.into(), base: base.into(), offset: MemoryOffset::Long }
                        }
                    )*
                    $(
                        Self::$s_var { src, base, offset } => {
                            Family::Store { op: StoreOp::$s_var, src: src.into(), base: base.into(), offset: MemoryOffset::Short(offset) }
                        }
                        Self::$sl_var { src, base } => {
                            Family::Store { op: StoreOp::$s_var, src: src.into(), base: base.into(), offset: MemoryOffset::Long }
                        }
                    )*
                    Self::Offset { value } => Family::Offset { value },
                    Self::MemorySize { dst } => Family::MemorySize { dst: dst.into() },
                    Self::MemoryGrow { dst, delta } => Family::MemoryGrow { dst: dst.into(), delta: delta.into() },
                    Self::MemoryCopy { dst, src, len } => Family::MemoryCopy { dst: dst.into(), src: src.into(), len: len.into() },
                    Self::MemoryFill { dst, value, len } => Family::MemoryFill { dst: dst.into(), value: value.into(), len: len.into() },
                    Self::MemoryInit { dst, src, len } => Family::MemoryInit { dst: dst.into(), src: src.into(), len: len.into() },
                    Self::TableGet { dst, index, table } => Family::TableGet { dst: dst.into(), index: index.into(), table },
                    Self::TableSet { index, value, table } => Family::TableSet { index: index.into(), value: value.into(), table },
                    Self::TableSize { dst, table } => Family::TableSize { dst: dst.into(), table },
                    Self::TableGrow { dst, value, delta } => Family::TableGrow { dst: dst.into(), value: value.into(), delta: delta.into() },
                    Self::TableFill { dst, value, len } => Family::TableFill { dst: dst.into(), value: value.into(), len: len.into() },
                    Self::TableCopy { dst, src, len } => Family::TableCopy { dst: dst.into(), src: src.into(), len: len.into() },
                    Self::TableInit { dst, src, len } => Family::TableInit { dst: dst.into(), src: src.into(), len: len.into() },
                    Self::ElemDrop { segment } => Family::ElemDrop { segment },
                    Self::DataDrop { segment } => Family::DataDrop { segment },
                    Self::Objects { table, source } => Family::Objects { table, source },
                    Self::I64MulWideS { dst, lhs, rhs } => Family::Wide { op: WideOp::MulS, dst: dst.into(), lhs: lhs.into(), rhs: rhs.into() },
                    Self::I64MulWideU { dst, lhs, rhs } => Family::Wide { op: WideOp::MulU, dst: dst.into(), lhs: lhs.into(), rhs: rhs.into() },
                    Self::I64Add128 { dst, lhs, rhs } => Family::Wide { op: WideOp::Add, dst: dst.into(), lhs: lhs.into(), rhs: rhs.into() },
                    Self::I64Sub128 { dst, lhs, rhs } => Family::Wide { op: WideOp::Sub, dst: dst.into(), lhs: lhs.into(), rhs: rhs.into() },
                    Self::GlobalGet { dst, cell } => Family::GlobalGet { dst: dst.into(), cell },
                    Self::GlobalSet { src, cell } => Family::GlobalSet { src: src.into(), cell },
                    Self::Br { target } => Family::Br { target },
                    Self::BrEqz { cond, target } => Family::BrEqz { cond: cond.into(), target },
                    Self::BrNez { cond, target } => Family::BrNez { cond: cond.into(), target },
                    $(
                        Self::$c_var { lhs, rhs, target } => {
                            Family::BrCmp { op: CmpOp::$c_op, lhs: lhs.into(), rhs: Rhs::Reg(rhs.into()), target: target.into() }
                        }
                        Self::$ci_var { lhs, rhs, target } => {
                            Family::BrCmp { op: CmpOp::$c_op, lhs: lhs.into(), rhs: Rhs::Imm(rhs), target: target.into() }
                        }
                    )*
                    Self::BrTable { index, len } => Family::BrTable { index: index.into(), len },
                    Self::Call { func, base } => Family::Call { func, base: base.into() },
                    Self::CallIndirect { sig, base, index } => Family::CallIndirect { sig, base: base.into(), index: index.into() },
                    Self::CallTable { sig, base, index } => Family::CallTable { sig, base: base.into(), index: index.into() },
                    Self::CallHost { import, base } => Family::CallHost { import, base: base.into() },
                    Self::ReturnCall { func, base } => Family::ReturnCall { func, base: base.into() },
                    Self::ReturnCallIndirect { sig, base, index } => {
                        Family::ReturnCallIndirect { sig, base: base.into(), index: index.into() }
                    }
                    Self::ReturnCallTable { sig, base, index } => {
                        Family::ReturnCallTable { sig, base: base.into(), index: index.into() }
                    }
                    Self::ReturnCallHost { import, base } => Family::ReturnCallHost { import, base: base.into() },
                    Self::Fuel { cost } => Family::Fuel { cost },
                    Self::Return { base, count } => Family::Return { base: base.into(), count },
                    Self::Trap { code } => Family::Trap { code },
                }
            }

        }

        impl Instruction<Reg> {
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
                    | Self::TableGet { dst, .. }
                    | Self::TableSize { dst, .. }
                    | Self::TableGrow { dst, .. }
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
                    | Self::MemoryInit { .. }
                    | Self::TableSet { .. }
                    | Self::TableFill { .. }
                    | Self::TableCopy { .. }
                    | Self::TableInit { .. }
                    | Self::ElemDrop { .. }
                    | Self::DataDrop { .. }
                    | Self::Objects { .. }
                    | Self::I64MulWideS { .. }
                    | Self::I64MulWideU { .. }
                    | Self::I64Add128 { .. }
                    | Self::I64Sub128 { .. }
                    | Self::GlobalSet { .. }
                    | Self::Br { .. }
                    | Self::BrEqz { .. }
                    | Self::BrNez { .. }
                    | Self::BrTable { .. }
                    | Self::Call { .. }
                    | Self::CallIndirect { .. }
                    | Self::CallTable { .. }
                    | Self::CallHost { .. }
                    | Self::ReturnCall { .. }
                    | Self::ReturnCallIndirect { .. }
                    | Self::ReturnCallTable { .. }
                    | Self::ReturnCallHost { .. }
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
                    | Self::MemoryInit { .. }
                    | Self::TableGet { .. }
                    | Self::TableSet { .. }
                    | Self::TableSize { .. }
                    | Self::TableGrow { .. }
                    | Self::TableFill { .. }
                    | Self::TableCopy { .. }
                    | Self::TableInit { .. }
                    | Self::ElemDrop { .. }
                    | Self::DataDrop { .. }
                    | Self::Objects { .. }
                    | Self::I64MulWideS { .. }
                    | Self::I64MulWideU { .. }
                    | Self::I64Add128 { .. }
                    | Self::I64Sub128 { .. }
                    | Self::GlobalGet { .. }
                    | Self::GlobalSet { .. }
                    | Self::BrTable { .. }
                    | Self::Call { .. }
                    | Self::CallIndirect { .. }
                    | Self::CallTable { .. }
                    | Self::CallHost { .. }
                    | Self::ReturnCall { .. }
                    | Self::ReturnCallIndirect { .. }
                    | Self::ReturnCallTable { .. }
                    | Self::ReturnCallHost { .. }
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

/// An operation as the module's code has it: the words of an [`Instruction`].
pub(crate) type Record = [u32; 2];

const _: () = {
    assert!(size_of::<Instruction>() == size_of::<Record>());
    assert!(align_of::<Instruction>() == align_of::<Record>());
};

impl Instruction<Reg> {
    /// This instruction with its registers by their places, or `Err` with one whose distance does
    /// not fit its field.
    pub(crate) fn placed(self) -> Result<Instruction, Reg> {
        self.renamed(|reg| Place::new(reg).ok_or(reg))
    }
}

impl Instruction {
    /// This instruction with its registers by their numbers.
    pub fn numbered(self) -> Instruction<Reg> {
        let Ok(numbered) = self.renamed(|place| Ok::<_, Infallible>(place.register()));
        numbered
    }
}

impl<R: Copy + Into<Reg>> Instruction<R> {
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
            | Family::MemoryInit { .. }
            | Family::TableGet { .. }
            | Family::TableSet { .. }
            | Family::TableSize { .. }
            | Family::TableGrow { .. }
            | Family::TableFill { .. }
            | Family::TableCopy { .. }
            | Family::TableInit { .. }
            | Family::ElemDrop { .. }
            | Family::DataDrop { .. }
            | Family::Objects { .. }
            | Family::Wide { .. }
            | Family::GlobalGet { .. }
            | Family::GlobalSet { .. }
            | Family::BrTable { .. }
            | Family::Call { .. }
            | Family::CallIndirect { .. }
            | Family::CallTable { .. }
            | Family::CallHost { .. }
            | Family::ReturnCall { .. }
            | Family::ReturnCallIndirect { .. }
            | Family::ReturnCallTable { .. }
            | Family::ReturnCallHost { .. }
            | Family::Fuel { .. }
            | Family::Return { .. }
            | Family::Trap { .. } => None,
        }
    }

    /// Whether an `Offset` record holding this load's or store's offset follows it.
    #[cfg(test)]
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

    /// Whether an `Objects` record that names what this instruction works on follows it.
    #[cfg(test)]
    pub(crate) fn has_objects(&self) -> bool {
        matches!(
            self,
            Self::MemoryInit { .. }
                | Self::TableGrow { .. }
                | Self::TableFill { .. }
                | Self::TableCopy { .. }
                | Self::TableInit { .. }
                | Self::CallTable { .. }
                | Self::ReturnCallTable { .. }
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
        // the second pair of a 128-bit number; past the last register there is no frame that has it
        let upper = |pair: Reg, access| Some((pair.saturating_add(2), I64, access));
        let second = if let Family::Wide { op, dst, lhs, rhs } = self.family() {
            match op {
                WideOp::MulS | WideOp::MulU => [upper(dst, Write), None, None],
                WideOp::Add | WideOp::Sub => {
                    [upper(dst, Write), upper(lhs, Read), upper(rhs, Read)]
                }
            }
        } else {
            [None; 3]
        };
        let operands = match self.family() {
            Family::Const { dst, .. }
            | Family::MemorySize { dst }
            | Family::TableSize { dst, .. }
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
            Family::MemoryCopy { dst, src, len }
            | Family::MemoryInit { dst, src, len }
            | Family::TableCopy { dst, src, len }
            | Family::TableInit { dst, src, len } => {
                [dst, src, len].map(|reg| Some((reg, I32, Read)))
            }
            Family::MemoryFill { dst, value, len } | Family::TableFill { dst, value, len } => {
                [dst, value, len].map(|reg| Some((reg, I32, Read)))
            }
            Family::TableGet { dst, index, .. } => {
                [Some((dst, I32, Write)), Some((index, I32, Read)), None]
            }
            Family::TableSet { index, value, .. } => {
                [Some((index, I32, Read)), Some((value, I32, Read)), None]
            }
            Family::TableGrow { dst, value, delta } => [
                Some((dst, I32, Write)),
                Some((value, I32, Read)),
                Some((delta, I32, Read)),
            ],
            Family::Wide { dst, lhs, rhs, .. } => [
                Some((dst, I64, Write)),
                Some((lhs, I64, Read)),
                Some((rhs, I64, Read)),
            ],
            Family::GlobalSet { src, .. } => [Some((src, I32, Read)), None, None],
            Family::BrEqz { cond, .. } | Family::BrNez { cond, .. } => {
                [Some((cond, I32, Read)), None, None]
            }
            Family::BrCmp {
                lhs, rhs: right, ..
            } => [Some((lhs, I32, Read)), rhs(right, I32), None],
            Family::BrTable { index, .. }
            | Family::CallIndirect { index, .. }
            | Family::CallTable { index, .. }
            | Family::ReturnCallIndirect { index, .. }
            | Family::ReturnCallTable { index, .. } => [Some((index, I32, Read)), None, None],
            Family::Offset { .. }
            | Family::Objects { .. }
            | Family::ElemDrop { .. }
            | Family::DataDrop { .. }
            | Family::Br { .. }
            | Family::Call { .. }
            | Family::CallHost { .. }
            | Family::ReturnCall { .. }
            | Family::ReturnCallHost { .. }
            | Family::Fuel { .. }
            | Family::Return { .. }
            | Family::Trap { .. } => [None; 3],
        };
        operands.into_iter().chain(second).flatten()
    }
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
