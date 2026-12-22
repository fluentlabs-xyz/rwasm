//! The Wasm operators of the subset, with their indices resolved against the module.

use super::{unsupported_operator, value_type, Declarations, Global};
use crate::{
    v2::{BinaryOp, Error, LoadOp, StoreOp, UnaryOp, UnaryOp64, ValueType},
    TrapCode,
};
use alloc::vec::Vec;
use wasmparser::{BlockType, MemArg, Operator, ValType};

/// The types a block takes from the operand stack and leaves on it.
#[derive(Debug, Clone, Default)]
pub(super) struct BlockTypes {
    pub(super) params: Vec<ValueType>,
    pub(super) results: Vec<ValueType>,
}

/// The subset's operators; everything else is rejected before reachability is looked at, so dead
/// code cannot smuggle an unsupported operator through.
pub(super) enum Op<'a> {
    /// The bits of the value; an i32 leaves the upper half zero.
    Const(ValueType, u64),
    Unary(UnaryOp),
    Unary64(UnaryOp64),
    Binary(ValueType, BinaryOp),
    Wrap,
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    GlobalGet(Global),
    GlobalSet(Global),
    Load(LoadOp, u32),
    Store(StoreOp, u32),
    MemorySize,
    MemoryGrow,
    MemoryCopy,
    Drop,
    Select,
    Nop,
    /// Traps with the code and ends the path.
    Trap(TrapCode),
    Block(BlockTypes),
    Loop(BlockTypes),
    If(BlockTypes),
    Else,
    End,
    Br(u32),
    BrIf(u32),
    BrTable(wasmparser::BrTable<'a>),
    Call {
        func: u16,
        signature: u16,
    },
    CallIndirect {
        signature: u16,
    },
    CallHost {
        import: u16,
        signature: u16,
    },
    Return,
}

fn block_types(ty: BlockType, declarations: &Declarations) -> Result<BlockTypes, Error> {
    match ty {
        BlockType::Empty => Ok(BlockTypes::default()),
        BlockType::Type(ty) => Ok(BlockTypes {
            params: Vec::new(),
            results: alloc::vec![value_type(ty)?],
        }),
        BlockType::FuncType(index) => {
            let ty = &declarations.types[index as usize];
            let types = |types: &[ValType]| -> Result<Vec<_>, Error> {
                types.iter().map(|&ty| value_type(ty)).collect()
            };
            Ok(BlockTypes {
                params: types(ty.params())?,
                results: types(ty.results())?,
            })
        }
    }
}

/// Resolves a validated `operator`: every index it carries names something.
pub(super) fn classify<'a>(
    operator: Operator<'a>,
    declarations: &Declarations,
) -> Result<Op<'a>, Error> {
    use Operator as O;
    use ValueType::{I32, I64};
    // validation bounds the offset of an access to a 32-bit memory by `u32::MAX`
    let load = |op, memarg: MemArg| Op::Load(op, memarg.offset as u32);
    let store = |op, memarg: MemArg| Op::Store(op, memarg.offset as u32);
    let global = |index: u32| declarations.globals[index as usize];
    Ok(match operator {
        O::Nop => Op::Nop,
        O::Unreachable => Op::Trap(TrapCode::UnreachableCodeReached),
        O::Block { blockty } => Op::Block(block_types(blockty, declarations)?),
        O::Loop { blockty } => Op::Loop(block_types(blockty, declarations)?),
        O::If { blockty } => Op::If(block_types(blockty, declarations)?),
        O::Else => Op::Else,
        O::End => Op::End,
        O::Br { relative_depth } => Op::Br(relative_depth),
        O::BrIf { relative_depth } => Op::BrIf(relative_depth),
        O::BrTable { targets } => Op::BrTable(targets),
        O::Return => Op::Return,
        O::Drop => Op::Drop,
        O::Select => Op::Select,
        O::TypedSelect { ty } => {
            value_type(ty)?;
            Op::Select
        }
        O::LocalGet { local_index } => Op::LocalGet(local_index),
        O::LocalSet { local_index } => Op::LocalSet(local_index),
        O::LocalTee { local_index } => Op::LocalTee(local_index),
        O::GlobalGet { global_index } => Op::GlobalGet(global(global_index)),
        O::GlobalSet { global_index } => Op::GlobalSet(global(global_index)),
        O::Call { function_index } => {
            let signature = declarations.signature_of_function(function_index)?;
            // the module has at most 65,536 imports and as many functions of its own
            match declarations.own_function(function_index) {
                Some(func) => Op::Call {
                    func: func as u16,
                    signature,
                },
                None => Op::CallHost {
                    import: function_index as u16,
                    signature,
                },
            }
        }
        O::CallIndirect { type_index, .. } => Op::CallIndirect {
            signature: declarations.signature_of_type(type_index)?,
        },
        O::ReturnCall { .. } | O::ReturnCallIndirect { .. } => {
            return Err(Error::Unsupported("tail calls"));
        }
        O::I32Const { value } => Op::Const(I32, u64::from(value as u32)),
        O::I64Const { value } => Op::Const(I64, value as u64),
        O::I32WrapI64 => Op::Wrap,
        O::I32Eqz => Op::Unary(UnaryOp::Eqz),
        O::I32Clz => Op::Unary(UnaryOp::Clz),
        O::I32Ctz => Op::Unary(UnaryOp::Ctz),
        O::I32Popcnt => Op::Unary(UnaryOp::Popcnt),
        O::I32Extend8S => Op::Unary(UnaryOp::Extend8S),
        O::I32Extend16S => Op::Unary(UnaryOp::Extend16S),
        O::I64Eqz => Op::Unary64(UnaryOp64::Eqz),
        O::I64Clz => Op::Unary64(UnaryOp64::Clz),
        O::I64Ctz => Op::Unary64(UnaryOp64::Ctz),
        O::I64Popcnt => Op::Unary64(UnaryOp64::Popcnt),
        O::I64Extend8S => Op::Unary64(UnaryOp64::Extend8S),
        O::I64Extend16S => Op::Unary64(UnaryOp64::Extend16S),
        O::I64Extend32S => Op::Unary64(UnaryOp64::Extend32S),
        O::I64ExtendI32S => Op::Unary64(UnaryOp64::ExtendI32S),
        O::I64ExtendI32U => Op::Unary64(UnaryOp64::ExtendI32U),
        O::I32Add => Op::Binary(I32, BinaryOp::Add),
        O::I32Sub => Op::Binary(I32, BinaryOp::Sub),
        O::I32Mul => Op::Binary(I32, BinaryOp::Mul),
        O::I32DivS => Op::Binary(I32, BinaryOp::DivS),
        O::I32DivU => Op::Binary(I32, BinaryOp::DivU),
        O::I32RemS => Op::Binary(I32, BinaryOp::RemS),
        O::I32RemU => Op::Binary(I32, BinaryOp::RemU),
        O::I32And => Op::Binary(I32, BinaryOp::And),
        O::I32Or => Op::Binary(I32, BinaryOp::Or),
        O::I32Xor => Op::Binary(I32, BinaryOp::Xor),
        O::I32Shl => Op::Binary(I32, BinaryOp::Shl),
        O::I32ShrS => Op::Binary(I32, BinaryOp::ShrS),
        O::I32ShrU => Op::Binary(I32, BinaryOp::ShrU),
        O::I32Rotl => Op::Binary(I32, BinaryOp::Rotl),
        O::I32Rotr => Op::Binary(I32, BinaryOp::Rotr),
        O::I32Eq => Op::Binary(I32, BinaryOp::Eq),
        O::I32Ne => Op::Binary(I32, BinaryOp::Ne),
        O::I32LtS => Op::Binary(I32, BinaryOp::LtS),
        O::I32LtU => Op::Binary(I32, BinaryOp::LtU),
        O::I32GtS => Op::Binary(I32, BinaryOp::GtS),
        O::I32GtU => Op::Binary(I32, BinaryOp::GtU),
        O::I32LeS => Op::Binary(I32, BinaryOp::LeS),
        O::I32LeU => Op::Binary(I32, BinaryOp::LeU),
        O::I32GeS => Op::Binary(I32, BinaryOp::GeS),
        O::I32GeU => Op::Binary(I32, BinaryOp::GeU),
        O::I64Add => Op::Binary(I64, BinaryOp::Add),
        O::I64Sub => Op::Binary(I64, BinaryOp::Sub),
        O::I64Mul => Op::Binary(I64, BinaryOp::Mul),
        O::I64DivS => Op::Binary(I64, BinaryOp::DivS),
        O::I64DivU => Op::Binary(I64, BinaryOp::DivU),
        O::I64RemS => Op::Binary(I64, BinaryOp::RemS),
        O::I64RemU => Op::Binary(I64, BinaryOp::RemU),
        O::I64And => Op::Binary(I64, BinaryOp::And),
        O::I64Or => Op::Binary(I64, BinaryOp::Or),
        O::I64Xor => Op::Binary(I64, BinaryOp::Xor),
        O::I64Shl => Op::Binary(I64, BinaryOp::Shl),
        O::I64ShrS => Op::Binary(I64, BinaryOp::ShrS),
        O::I64ShrU => Op::Binary(I64, BinaryOp::ShrU),
        O::I64Rotl => Op::Binary(I64, BinaryOp::Rotl),
        O::I64Rotr => Op::Binary(I64, BinaryOp::Rotr),
        O::I64Eq => Op::Binary(I64, BinaryOp::Eq),
        O::I64Ne => Op::Binary(I64, BinaryOp::Ne),
        O::I64LtS => Op::Binary(I64, BinaryOp::LtS),
        O::I64LtU => Op::Binary(I64, BinaryOp::LtU),
        O::I64GtS => Op::Binary(I64, BinaryOp::GtS),
        O::I64GtU => Op::Binary(I64, BinaryOp::GtU),
        O::I64LeS => Op::Binary(I64, BinaryOp::LeS),
        O::I64LeU => Op::Binary(I64, BinaryOp::LeU),
        O::I64GeS => Op::Binary(I64, BinaryOp::GeS),
        O::I64GeU => Op::Binary(I64, BinaryOp::GeU),
        O::I32Load { memarg } => load(LoadOp::I32Load, memarg),
        O::I32Load8S { memarg } => load(LoadOp::I32Load8S, memarg),
        O::I32Load8U { memarg } => load(LoadOp::I32Load8U, memarg),
        O::I32Load16S { memarg } => load(LoadOp::I32Load16S, memarg),
        O::I32Load16U { memarg } => load(LoadOp::I32Load16U, memarg),
        O::I64Load { memarg } => load(LoadOp::I64Load, memarg),
        O::I64Load8S { memarg } => load(LoadOp::I64Load8S, memarg),
        O::I64Load8U { memarg } => load(LoadOp::I64Load8U, memarg),
        O::I64Load16S { memarg } => load(LoadOp::I64Load16S, memarg),
        O::I64Load16U { memarg } => load(LoadOp::I64Load16U, memarg),
        O::I64Load32S { memarg } => load(LoadOp::I64Load32S, memarg),
        O::I64Load32U { memarg } => load(LoadOp::I64Load32U, memarg),
        O::I32Store { memarg } => store(StoreOp::I32Store, memarg),
        O::I32Store8 { memarg } => store(StoreOp::I32Store8, memarg),
        O::I32Store16 { memarg } => store(StoreOp::I32Store16, memarg),
        O::I64Store { memarg } => store(StoreOp::I64Store, memarg),
        O::I64Store8 { memarg } => store(StoreOp::I64Store8, memarg),
        O::I64Store16 { memarg } => store(StoreOp::I64Store16, memarg),
        O::I64Store32 { memarg } => store(StoreOp::I64Store32, memarg),
        O::MemorySize { .. } => Op::MemorySize,
        O::MemoryGrow { .. } => Op::MemoryGrow,
        O::MemoryCopy { .. } => Op::MemoryCopy,
        operator => return Err(unsupported_operator(&operator)),
    })
}
