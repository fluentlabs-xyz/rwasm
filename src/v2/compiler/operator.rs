//! The Wasm operators of the subset, with their indices resolved against the module.

use super::{unsupported_operator, wasm_type, Declarations, Global};
use crate::{
    v2::{
        module::reference, BinaryOp, Error, LoadOp, StoreOp, UnaryOp, UnaryOp64, ValueType,
        WasmType, WideOp,
    },
    TrapCode,
};
use wasmparser::{BlockType, MemArg, Operator};

/// The types a block takes from the operand stack and leaves on it, borrowed: blocks cost a few
/// bytes of Wasm each and can all have one type of a thousand values.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BlockTypes<'a> {
    pub(super) params: &'a [WasmType],
    pub(super) results: &'a [WasmType],
}

/// The subset's operators; everything else is rejected before reachability is looked at, so dead
/// code cannot smuggle an unsupported operator through.
pub(super) enum Op<'a, 'd> {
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
    MemoryFill,
    Bulk(BulkOp),
    Wide(WideOp),
    Drop,
    Select,
    Nop,
    /// Traps with the code and ends the path.
    Trap(TrapCode),
    Block(BlockTypes<'d>),
    Loop(BlockTypes<'d>),
    If(BlockTypes<'d>),
    Else,
    End,
    Br(u32),
    BrIf(u32),
    BrTable(wasmparser::BrTable<'a>),
    Call {
        func: u32,
        signature: u16,
    },
    CallIndirect {
        signature: u16,
        table: u16,
    },
    CallHost {
        import: u32,
        signature: u16,
    },
    /// A call in the place of a `Return`.
    TailCall {
        func: u32,
        signature: u16,
    },
    TailCallIndirect {
        signature: u16,
        table: u16,
    },
    TailCallHost {
        import: u32,
        signature: u16,
    },
    Return,
}

/// The operators on tables and segments, with the numbers they carry.
#[derive(Debug, Clone, Copy)]
pub(super) enum BulkOp {
    TableGet(u16),
    TableSet(u16),
    TableSize(u16),
    TableGrow(u16),
    TableFill(u16),
    TableCopy { to: u16, from: u16 },
    TableInit { table: u16, segment: u32 },
    ElemDrop(u32),
    MemoryInit(u32),
    DataDrop(u32),
}

/// Validation lets a module have at most 100 tables.
fn table(index: u32) -> u16 {
    index as u16
}

fn block_types(ty: BlockType, declarations: &Declarations) -> Result<BlockTypes<'_>, Error> {
    match ty {
        BlockType::Empty => Ok(BlockTypes::default()),
        BlockType::Type(ty) => Ok(BlockTypes {
            params: &[],
            results: match wasm_type(ty)? {
                WasmType::I32 => &[WasmType::I32],
                WasmType::I64 => &[WasmType::I64],
                WasmType::F32 => &[WasmType::F32],
                WasmType::F64 => &[WasmType::F64],
                WasmType::FuncRef => &[WasmType::FuncRef],
                WasmType::ExternRef => &[WasmType::ExternRef],
            },
        }),
        BlockType::FuncType(index) => {
            let signature = declarations.signature_of_type(index);
            let types = &declarations.signatures[usize::from(signature)];
            Ok(BlockTypes {
                params: types.params(),
                results: types.results(),
            })
        }
    }
}

/// Resolves a validated `operator`: every index it carries names something.
#[inline(always)]
pub(super) fn classify<'a, 'd>(
    operator: &Operator<'a>,
    declarations: &'d Declarations,
) -> Result<Op<'a, 'd>, Error> {
    use Operator as O;
    use ValueType::{I32, I64};
    // An access that no size the memory can have holds is v1's unconditional trap: the code after
    // it is dead, which shows in what it charges.
    let never = |bytes: usize, memarg: &MemArg| {
        memarg.offset.saturating_add(bytes as u64) > declarations.memory_bytes
    };
    // validation bounds the offset of an access to a 32-bit memory by `u32::MAX`
    let load = |op: LoadOp, memarg: MemArg| match never(op.bytes(), &memarg) {
        true => Op::Trap(TrapCode::MemoryOutOfBounds),
        false => Op::Load(op, memarg.offset as u32),
    };
    let store = |op: StoreOp, memarg: MemArg| match never(op.bytes(), &memarg) {
        true => Op::Trap(TrapCode::MemoryOutOfBounds),
        false => Op::Store(op, memarg.offset as u32),
    };
    let global = |index: u32| declarations.globals[index as usize];
    Ok(match *operator {
        O::Nop => Op::Nop,
        O::Unreachable => Op::Trap(TrapCode::UnreachableCodeReached),
        O::Block { blockty } => Op::Block(block_types(blockty, declarations)?),
        O::Loop { blockty } => Op::Loop(block_types(blockty, declarations)?),
        O::If { blockty } => Op::If(block_types(blockty, declarations)?),
        O::Else => Op::Else,
        O::End => Op::End,
        O::Br { relative_depth } => Op::Br(relative_depth),
        O::BrIf { relative_depth } => Op::BrIf(relative_depth),
        O::BrTable { ref targets } => Op::BrTable(targets.clone()),
        O::Return => Op::Return,
        O::Drop => Op::Drop,
        O::Select => Op::Select,
        O::TypedSelect { ty } => {
            wasm_type(ty)?;
            Op::Select
        }
        O::LocalGet { local_index } => Op::LocalGet(local_index),
        O::LocalSet { local_index } => Op::LocalSet(local_index),
        O::LocalTee { local_index } => Op::LocalTee(local_index),
        O::GlobalGet { global_index } => Op::GlobalGet(global(global_index)),
        O::GlobalSet { global_index } => Op::GlobalSet(global(global_index)),
        O::Call { function_index } => {
            let signature = declarations.signature_of_function(function_index);
            match declarations.own_function(function_index) {
                Some(func) => Op::Call { func, signature },
                None => Op::CallHost {
                    import: function_index,
                    signature,
                },
            }
        }
        O::CallIndirect {
            type_index,
            table_index,
        } => Op::CallIndirect {
            signature: declarations.signature_of_type(type_index),
            table: table(table_index),
        },
        O::ReturnCall { function_index } => {
            let signature = declarations.signature_of_function(function_index);
            match declarations.own_function(function_index) {
                Some(func) => Op::TailCall { func, signature },
                None => Op::TailCallHost {
                    import: function_index,
                    signature,
                },
            }
        }
        O::ReturnCallIndirect {
            type_index,
            table_index,
        } => Op::TailCallIndirect {
            signature: declarations.signature_of_type(type_index),
            table: table(table_index),
        },
        O::I32Const { value } => Op::Const(I32, u64::from(value as u32)),
        O::I64Const { value } => Op::Const(I64, value as u64),
        O::F32Const { value } => Op::Const(I32, u64::from(value.bits())),
        O::F64Const { value } => Op::Const(I64, value.bits()),
        O::I32ReinterpretF32
        | O::F32ReinterpretI32
        | O::I64ReinterpretF64
        | O::F64ReinterpretI64 => Op::Nop,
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
        O::MemoryFill { .. } => Op::MemoryFill,
        O::MemoryInit { data_index, .. } => Op::Bulk(BulkOp::MemoryInit(data_index)),
        O::DataDrop { data_index } => Op::Bulk(BulkOp::DataDrop(data_index)),
        O::TableGet { table: index } => Op::Bulk(BulkOp::TableGet(table(index))),
        O::TableSet { table: index } => Op::Bulk(BulkOp::TableSet(table(index))),
        O::TableSize { table: index } => Op::Bulk(BulkOp::TableSize(table(index))),
        O::TableGrow { table: index } => Op::Bulk(BulkOp::TableGrow(table(index))),
        O::TableFill { table: index } => Op::Bulk(BulkOp::TableFill(table(index))),
        O::TableCopy {
            dst_table,
            src_table,
        } => Op::Bulk(BulkOp::TableCopy {
            to: table(dst_table),
            from: table(src_table),
        }),
        O::TableInit {
            elem_index,
            table: index,
        } => Op::Bulk(BulkOp::TableInit {
            table: table(index),
            segment: elem_index,
        }),
        O::ElemDrop { elem_index } => Op::Bulk(BulkOp::ElemDrop(elem_index)),
        O::RefNull { .. } => Op::Const(I32, 0),
        O::RefFunc { function_index } => Op::Const(I32, u64::from(reference(function_index))),
        O::RefIsNull => Op::Unary(UnaryOp::Eqz),
        O::I64MulWideS => Op::Wide(WideOp::MulS),
        O::I64MulWideU => Op::Wide(WideOp::MulU),
        O::I64Add128 => Op::Wide(WideOp::Add),
        O::I64Sub128 => Op::Wide(WideOp::Sub),
        // what v1 emits through `impl_fpu_opcode`: a trap in a build without its `fpu` feature
        O::F32Load { .. }
        | O::F32Store { .. }
        | O::F64Load { .. }
        | O::F64Store { .. }
        | O::F32Eq
        | O::F32Ne
        | O::F32Lt
        | O::F32Gt
        | O::F32Le
        | O::F32Ge
        | O::F32Abs
        | O::F32Neg
        | O::F32Ceil
        | O::F32Floor
        | O::F32Trunc
        | O::F32Nearest
        | O::F32Sqrt
        | O::F32Add
        | O::F32Sub
        | O::F32Mul
        | O::F32Div
        | O::F32Min
        | O::F32Max
        | O::F32Copysign
        | O::F64Eq
        | O::F64Ne
        | O::F64Lt
        | O::F64Gt
        | O::F64Le
        | O::F64Ge
        | O::F64Abs
        | O::F64Neg
        | O::F64Ceil
        | O::F64Floor
        | O::F64Trunc
        | O::F64Nearest
        | O::F64Sqrt
        | O::F64Add
        | O::F64Sub
        | O::F64Mul
        | O::F64Div
        | O::F64Min
        | O::F64Max
        | O::F64Copysign
        | O::I32TruncF32S
        | O::I32TruncF32U
        | O::I32TruncF64S
        | O::I32TruncF64U
        | O::I32TruncSatF32S
        | O::I32TruncSatF32U
        | O::I32TruncSatF64S
        | O::I32TruncSatF64U
        | O::I64TruncF32S
        | O::I64TruncF32U
        | O::I64TruncF64S
        | O::I64TruncF64U
        | O::I64TruncSatF32S
        | O::I64TruncSatF32U
        | O::I64TruncSatF64S
        | O::I64TruncSatF64U
        | O::F32ConvertI32S
        | O::F32ConvertI32U
        | O::F32ConvertI64S
        | O::F32ConvertI64U
        | O::F64ConvertI32S
        | O::F64ConvertI32U
        | O::F64ConvertI64S
        | O::F64ConvertI64U
        | O::F32DemoteF64
        | O::F64PromoteF32 => Op::Trap(TrapCode::IllegalOpcode),
        _ => return Err(unsupported_operator(operator)),
    })
}
