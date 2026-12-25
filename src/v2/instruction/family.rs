//! The instructions by what they do, which is how everything but the VM and the codec reads them.

use super::{BinaryOp, CmpOp, Instruction, LoadOp, Reg, StoreOp, Target, UnaryOp, UnaryOp64};
use crate::TrapCode;

/// The operations with a 128-bit result: `MulS` and `MulU` on i64, the others on 128 bits.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum WideOp {
    MulS,
    MulU,
    Add,
    Sub,
}

impl WideOp {
    pub fn instruction(self, dst: Reg, lhs: Reg, rhs: Reg) -> Instruction {
        match self {
            Self::MulS => Instruction::I64MulWideS { dst, lhs, rhs },
            Self::MulU => Instruction::I64MulWideU { dst, lhs, rhs },
            Self::Add => Instruction::I64Add128 { dst, lhs, rhs },
            Self::Sub => Instruction::I64Sub128 { dst, lhs, rhs },
        }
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
    MemoryInit {
        dst: Reg,
        src: Reg,
        len: Reg,
    },
    TableGet {
        dst: Reg,
        index: Reg,
        table: u16,
    },
    TableSet {
        index: Reg,
        value: Reg,
        table: u16,
    },
    TableSize {
        dst: Reg,
        table: u16,
    },
    TableGrow {
        dst: Reg,
        value: Reg,
        delta: Reg,
    },
    TableFill {
        dst: Reg,
        value: Reg,
        len: Reg,
    },
    TableCopy {
        dst: Reg,
        src: Reg,
        len: Reg,
    },
    TableInit {
        dst: Reg,
        src: Reg,
        len: Reg,
    },
    ElemDrop {
        segment: u32,
    },
    DataDrop {
        segment: u32,
    },
    Objects {
        table: u16,
        source: u32,
    },
    /// With a result of four registers.
    Wide {
        op: WideOp,
        dst: Reg,
        lhs: Reg,
        rhs: Reg,
    },
    GlobalGet {
        dst: Reg,
        cell: u32,
    },
    GlobalSet {
        src: Reg,
        cell: u32,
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
        len: u32,
    },
    Call {
        func: u32,
        base: Reg,
    },
    CallIndirect {
        sig: u16,
        base: Reg,
        index: Reg,
    },
    CallTable {
        sig: u16,
        base: Reg,
        index: Reg,
    },
    CallHost {
        import: u32,
        base: Reg,
    },
    ReturnCall {
        func: u32,
        base: Reg,
    },
    ReturnCallIndirect {
        sig: u16,
        base: Reg,
        index: Reg,
    },
    ReturnCallTable {
        sig: u16,
        base: Reg,
        index: Reg,
    },
    ReturnCallHost {
        import: u32,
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
