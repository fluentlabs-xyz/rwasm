use crate::{
    types::{
        AddressOffset, BlockFuel, BranchOffset, BranchTableTargets, CompiledFunc, DataSegmentIdx,
        ElementSegmentIdx, GlobalIdx, LocalDepth, SignatureIdx, TableIdx, UntypedValue,
    },
    MaxStackHeight, NumLocals, SysFuncIdx, TrapCode,
};
use alloc::{format, vec::Vec};
use bincode::{Decode, Encode};

const FPU_OPCODE_OFFSET: u32 = 1000;

/// The operations of the VM, and behind them the sections of those that stand in a module only while
/// it runs. The latter have no encoding: neither is there one to write nor does one decode to them.
macro_rules! define_opcode_enum {
    (
        $(
            $(#[$meta:meta])*
            $(@ $kind:ident)?
            $variant:ident $(($($field:ident : $field_ty:ty),+ $(,)?))? => $code:expr,
        )*
        $(
            ; only_in_memory if $condition:meta {
                $(
                    $memory_variant:ident $(($memory_field:ident : $memory_ty:ty))? => $memory_code:expr,
                )*
            }
        )*
    ) => {
        #[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
        #[repr(u16)]
        pub enum Opcode {
            $(
                $(#[$meta])*
                $variant $(($($field_ty),+))?,
            )*
            $($(
                #[$condition]
                #[cfg_attr(feature = "serde", serde(skip))]
                $memory_variant $(($memory_ty))?,
            )*)*
        }

        impl Opcode {
            pub fn code(&self) -> u32 {
                match self {
                    $(
                        $(#[$meta])*
                        Self::$variant $( ( $(define_opcode_enum!(@ignore $field)),+ ) )? => {
                            define_opcode_enum!(@code $($kind)? $code)
                        }
                    )*
                    $($(
                        #[$condition]
                        Self::$memory_variant $((define_opcode_enum!(@ignore $memory_field)))? => {
                            $memory_code
                        }
                    )*)*
                }
            }
        }

        impl Encode for Opcode {
            fn encode<__E: bincode::enc::Encoder>(
                &self,
                encoder: &mut __E,
            ) -> Result<(), bincode::error::EncodeError> {
                match self {
                    $(
                        $(#[$meta])*
                        Self::$variant $( ( $($field),+ ) )? => {
                            Encode::encode(&define_opcode_enum!(@code $($kind)? $code), encoder)?;
                            $(
                                $(
                                    Encode::encode($field, encoder)?;
                                )+
                            )?
                            Ok(())
                        }
                    )*
                    $($(
                        #[$condition]
                        Self::$memory_variant $((define_opcode_enum!(@ignore $memory_field)))? => {
                            Err(bincode::error::EncodeError::Other(
                                "rwasm: an operation of a running module has no encoding",
                            ))
                        }
                    )*)*
                }
            }
        }

        impl<__Context> Decode<__Context> for Opcode {
            fn decode<__D: bincode::de::Decoder<Context = __Context>>(
                decoder: &mut __D,
            ) -> Result<Self, bincode::error::DecodeError> {
                let code = u32::decode(decoder)?;
                match code {
                    $(
                        $(#[$meta])*
                        code if code == define_opcode_enum!(@code $($kind)? $code) => {
                            Ok(Self::$variant $( ( $(<$field_ty as Decode<__Context>>::decode(decoder)?),+ ) )?)
                        }
                    )*
                    _ => Err(bincode::error::DecodeError::Other("rwasm: invalid opcode")),
                }
            }
        }
    };
    (@ignore $field:ident) => {
        _
    };
    (@code fpu $code:expr) => {
        FPU_OPCODE_OFFSET + $code
    };
    (@code $code:expr) => {
        $code
    };
}

define_opcode_enum! {
    // stack/system
    Unreachable => 0u32,
    Trap(trap_code: TrapCode) => 1u32,
    LocalGet(depth: LocalDepth) => 2u32,
    LocalSet(depth: LocalDepth) => 3u32,
    LocalTee(depth: LocalDepth) => 4u32,
    Br(offset: BranchOffset) => 5u32,
    BrIfEqz(offset: BranchOffset) => 6u32,
    BrIfNez(offset: BranchOffset) => 7u32,
    BrTable(targets: BranchTableTargets) => 8u32,
    ConsumeFuel(fuel: BlockFuel) => 9u32,
    ConsumeFuelStack => 10u32,
    Return => 11u32,
    ReturnCallInternal(func: CompiledFunc) => 12u32,
    ReturnCall(func: SysFuncIdx) => 13u32,
    ReturnCallIndirect(signature: SignatureIdx) => 14u32,
    CallInternal(func: CompiledFunc) => 15u32,
    Call(func: SysFuncIdx) => 16u32,
    CallIndirect(signature: SignatureIdx) => 17u32,
    SignatureCheck(signature: SignatureIdx) => 18u32,
    StackCheck(height: MaxStackHeight) => 19u32,
    RefFunc(func: CompiledFunc) => 20u32,
    I32Const(value: UntypedValue) => 21u32,
    Drop => 22u32,
    Select => 23u32,
    GlobalGet(global: GlobalIdx) => 24u32,
    GlobalSet(global: GlobalIdx) => 25u32,

    // memory
    I32Load(offset: AddressOffset) => 26u32,
    I32Load8S(offset: AddressOffset) => 27u32,
    I32Load8U(offset: AddressOffset) => 28u32,
    I32Load16S(offset: AddressOffset) => 29u32,
    I32Load16U(offset: AddressOffset) => 30u32,
    I32Store(offset: AddressOffset) => 31u32,
    I32Store8(offset: AddressOffset) => 32u32,
    I32Store16(offset: AddressOffset) => 33u32,
    MemorySize => 34u32,
    MemoryGrow => 35u32,
    MemoryFill => 36u32,
    MemoryCopy => 37u32,
    MemoryInit(segment: DataSegmentIdx) => 38u32,
    DataDrop(segment: DataSegmentIdx) => 39u32,

    // table
    TableSize(table: TableIdx) => 40u32,
    TableGrow(table: TableIdx) => 41u32,
    TableFill(table: TableIdx) => 42u32,
    TableGet(table: TableIdx) => 43u32,
    TableSet(table: TableIdx) => 44u32,
    TableCopy(dst: TableIdx, src: TableIdx) => 45u32,
    TableInit(segment: ElementSegmentIdx) => 46u32,
    ElemDrop(segment: ElementSegmentIdx) => 47u32,

    // alu
    I32Eqz => 48u32,
    I32Eq => 49u32,
    I32Ne => 50u32,
    I32LtS => 51u32,
    I32LtU => 52u32,
    I32GtS => 53u32,
    I32GtU => 54u32,
    I32LeS => 55u32,
    I32LeU => 56u32,
    I32GeS => 57u32,
    I32GeU => 58u32,
    I32Clz => 59u32,
    I32Ctz => 60u32,
    I32Popcnt => 61u32,
    I32Add => 62u32,
    I32Sub => 63u32,
    I32Mul => 64u32,
    I32DivS => 65u32,
    I32DivU => 66u32,
    I32RemS => 67u32,
    I32RemU => 68u32,
    I32And => 69u32,
    I32Or => 70u32,
    I32Xor => 71u32,
    I32Shl => 72u32,
    I32ShrS => 73u32,
    I32ShrU => 74u32,
    I32Rotl => 75u32,
    I32Rotr => 76u32,
    I32WrapI64 => 77u32,
    I32Extend8S => 78u32,
    I32Extend16S => 79u32,
    I32Mul64 => 80u32,
    I32Add64 => 81u32,
    BulkConst(locals: NumLocals) => 82u32,
    BulkDrop(locals: NumLocals) => 83u32,
    I32And64 => 84u32,
    I32Or64 => 85u32,
    I32Xor64 => 86u32,
    I32Sub64 => 87u32,
    // push a 64-bit constant whose value fits the single 32-bit immediate: the immediate is
    // pushed as the low limb, then the derived high limb (top of stack = hi), matching the
    // layout two consecutive `I32Const` pushes produce; `S` sign-extends the immediate into
    // the high limb, `U` zero-extends it. Constants needing all 64 bits keep the two-`I32Const`
    // lowering, so `Opcode` stays 8 bytes in memory
    I64Const32S(value: UntypedValue) => 88u32,
    I64Const32U(value: UntypedValue) => 89u32,
    // wide arithmetic (the WebAssembly wide-arithmetic proposal) on two-slot `i64` operands, the
    // low limb below the high limb as everywhere else. `I64Add128`/`I64Sub128` pop `b` then `a`,
    // each a (lo, hi) pair of `i64` words (8 slots), and push the 128-bit sum or difference as
    // lo, hi (4 slots). `I64MulWideS`/`I64MulWideU` pop `b` then `a` (4 slots) and push the
    // signed or unsigned 128-bit product as lo, hi (4 slots). All four work in place on their
    // operand slots, so they need no stack headroom.
    I64Add128 => 90u32,
    I64Sub128 => 91u32,
    I64MulWideS => 92u32,
    I64MulWideU => 93u32,

    // fpu
    @fpu F32Load(offset: AddressOffset) => 0u32,
    @fpu F64Load(offset: AddressOffset) => 1u32,
    @fpu F32Store(offset: AddressOffset) => 2u32,
    @fpu F64Store(offset: AddressOffset) => 3u32,
    @fpu F32Eq => 4u32,
    @fpu F32Ne => 5u32,
    @fpu F32Lt => 6u32,
    @fpu F32Gt => 7u32,
    @fpu F32Le => 8u32,
    @fpu F32Ge => 9u32,
    @fpu F64Eq => 10u32,
    @fpu F64Ne => 11u32,
    @fpu F64Lt => 12u32,
    @fpu F64Gt => 13u32,
    @fpu F64Le => 14u32,
    @fpu F64Ge => 15u32,
    @fpu F32Abs => 16u32,
    @fpu F32Neg => 17u32,
    @fpu F32Ceil => 18u32,
    @fpu F32Floor => 19u32,
    @fpu F32Trunc => 20u32,
    @fpu F32Nearest => 21u32,
    @fpu F32Sqrt => 22u32,
    @fpu F32Add => 23u32,
    @fpu F32Sub => 24u32,
    @fpu F32Mul => 25u32,
    @fpu F32Div => 26u32,
    @fpu F32Min => 27u32,
    @fpu F32Max => 28u32,
    @fpu F32Copysign => 29u32,
    @fpu F64Abs => 30u32,
    @fpu F64Neg => 31u32,
    @fpu F64Ceil => 32u32,
    @fpu F64Floor => 33u32,
    @fpu F64Trunc => 34u32,
    @fpu F64Nearest => 35u32,
    @fpu F64Sqrt => 36u32,
    @fpu F64Add => 37u32,
    @fpu F64Sub => 38u32,
    @fpu F64Mul => 39u32,
    @fpu F64Div => 40u32,
    @fpu F64Min => 41u32,
    @fpu F64Max => 42u32,
    @fpu F64Copysign => 43u32,
    @fpu I32TruncF32S => 44u32,
    @fpu I32TruncF32U => 45u32,
    @fpu I32TruncF64S => 46u32,
    @fpu I32TruncF64U => 47u32,
    @fpu I64TruncF32S => 48u32,
    @fpu I64TruncF32U => 49u32,
    @fpu I64TruncF64S => 50u32,
    @fpu I64TruncF64U => 51u32,
    @fpu F32ConvertI32S => 52u32,
    @fpu F32ConvertI32U => 53u32,
    @fpu F32ConvertI64S => 54u32,
    @fpu F32ConvertI64U => 55u32,
    @fpu F32DemoteF64 => 56u32,
    @fpu F64ConvertI32S => 57u32,
    @fpu F64ConvertI32U => 58u32,
    @fpu F64ConvertI64S => 59u32,
    @fpu F64ConvertI64U => 60u32,
    @fpu F64PromoteF32 => 61u32,
    @fpu I32TruncSatF32S => 62u32,
    @fpu I32TruncSatF32U => 63u32,
    @fpu I32TruncSatF64S => 64u32,
    @fpu I32TruncSatF64U => 65u32,
    @fpu I64TruncSatF32S => 66u32,
    @fpu I64TruncSatF32U => 67u32,
    @fpu I64TruncSatF64S => 68u32,
    @fpu I64TruncSatF64U => 69u32,

    // The calls of the compiler's 64-bit helpers as one operation each (`crate::compiler::ready`),
    // and the place behind the last operation that can run.
    ; only_in_memory if cfg(feature = "proved-interpreter") {
        DirectI64Eq(helper: CompiledFunc) => 2000u32,
        DirectI64Ne(helper: CompiledFunc) => 2001u32,
        DirectI64LtS(helper: CompiledFunc) => 2002u32,
        DirectI64LtU(helper: CompiledFunc) => 2003u32,
        DirectI64GtS(helper: CompiledFunc) => 2004u32,
        DirectI64GtU(helper: CompiledFunc) => 2005u32,
        DirectI64LeS(helper: CompiledFunc) => 2006u32,
        DirectI64LeU(helper: CompiledFunc) => 2007u32,
        DirectI64GeS(helper: CompiledFunc) => 2008u32,
        DirectI64GeU(helper: CompiledFunc) => 2009u32,
        DirectI64Add(helper: CompiledFunc) => 2010u32,
        DirectI64Sub(helper: CompiledFunc) => 2011u32,
        DirectI64Mul(helper: CompiledFunc) => 2012u32,
        DirectI64DivS(helper: CompiledFunc) => 2013u32,
        DirectI64DivU(helper: CompiledFunc) => 2014u32,
        DirectI64RemS(helper: CompiledFunc) => 2015u32,
        DirectI64RemU(helper: CompiledFunc) => 2016u32,
        DirectI64Shl(helper: CompiledFunc) => 2017u32,
        DirectI64ShrS(helper: CompiledFunc) => 2018u32,
        DirectI64ShrU(helper: CompiledFunc) => 2019u32,
        DirectI64RotL(helper: CompiledFunc) => 2020u32,
        DirectI64RotR(helper: CompiledFunc) => 2021u32,
        EndOfCode => 2044u32,
    }

    // The common runs of operations as one operation each (`crate::compiler::fuse`), with the
    // operand of the first operation of the run.
    ; only_in_memory if cfg(all(feature = "proved-interpreter", not(feature = "memory-pool"))) {
        FusedGetConstAdd(depth: LocalDepth) => 2022u32,
        FusedGetConstAddSet(depth: LocalDepth) => 2023u32,
        FusedGetConstAddTee(depth: LocalDepth) => 2024u32,
        FusedGetConstAddLoad(depth: LocalDepth) => 2025u32,
        FusedGetLoad(depth: LocalDepth) => 2026u32,
        FusedGetLoadSet(depth: LocalDepth) => 2027u32,
        FusedGetLoadGet(depth: LocalDepth) => 2028u32,
        FusedGetLoad8(depth: LocalDepth) => 2029u32,
        FusedGetGet(depth: LocalDepth) => 2030u32,
        FusedGetGetStore(depth: LocalDepth) => 2031u32,
        FusedGetGetAdd(depth: LocalDepth) => 2032u32,
        FusedGetConst64(depth: LocalDepth) => 2033u32,
        FusedConstAdd(value: UntypedValue) => 2034u32,
        FusedConstAddSet(value: UntypedValue) => 2035u32,
        FusedConstAddTee(value: UntypedValue) => 2036u32,
        FusedConstAnd(value: UntypedValue) => 2037u32,
        FusedSetGet(depth: LocalDepth) => 2038u32,
        FusedTeeGet(depth: LocalDepth) => 2039u32,
        FusedBrIfNezFuel(offset: BranchOffset) => 2040u32,
        FusedNeBrIfNez => 2041u32,
        FusedLtUBrIfNez => 2042u32,
        FusedDropStore => 2043u32,
    }
}

impl core::fmt::Display for Opcode {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if f.alternate() {
            let name = format!("{:?}", self);
            let name: Vec<_> = name.split('(').collect();
            write!(f, "{}", name[0])
        } else {
            match self {
                Opcode::I32Const(value) => write!(f, "I32Const({})", value),
                Opcode::I64Const32S(value) => write!(f, "I64Const32S({})", value),
                Opcode::I64Const32U(value) => write!(f, "I64Const32U({})", value),
                Opcode::ConsumeFuel(value) => write!(f, "ConsumeFuel({})", value),
                Opcode::Br(value) => write!(f, "Br({})", value.to_i32()),
                Opcode::BrIfEqz(value) => write!(f, "BrIfEqz({})", value.to_i32()),
                Opcode::BrIfNez(value) => write!(f, "BrIfNez({})", value.to_i32()),
                _ => write!(f, "{:?}", self),
            }
        }
    }
}

impl Opcode {
    pub fn update_branch_offset<I: Into<BranchOffset>>(&mut self, new_offset: I) {
        match self {
            Opcode::Br(offset) | Opcode::BrIfEqz(offset) | Opcode::BrIfNez(offset) => {
                *offset = new_offset.into();
            }
            _ => unreachable!(),
        }
    }

    pub fn is_alu_instruction(self) -> bool {
        matches!(
            self,
            Opcode::I32Eq
                | Opcode::I32Eqz
                | Opcode::I32Ne
                | Opcode::I32LtS
                | Opcode::I32LtU
                | Opcode::I32GtU
                | Opcode::I32GtS
                | Opcode::I32LeS
                | Opcode::I32LeU
                | Opcode::I32GeS
                | Opcode::I32GeU
                | Opcode::I32Clz
                | Opcode::I32Ctz
                | Opcode::I32Popcnt
                | Opcode::I32Add
                | Opcode::I32Sub
                | Opcode::I32Mul
                | Opcode::I32DivS
                | Opcode::I32DivU
                | Opcode::I32RemS
                | Opcode::I32RemU
                | Opcode::I32And
                | Opcode::I32Or
                | Opcode::I32Xor
                | Opcode::I32Shl
                | Opcode::I32ShrS
                | Opcode::I32ShrU
                | Opcode::I32Rotl
                | Opcode::I32Rotr
        )
    }

    pub fn is_memory_instruction(self) -> bool {
        matches!(
            self,
            Opcode::I32Load8S(_)
                | Opcode::I32Load8U(_)
                | Opcode::I32Load16S(_)
                | Opcode::I32Load16U(_)
                | Opcode::I32Load(_)
                | Opcode::I32Store8(_)
                | Opcode::I32Store16(_)
                | Opcode::I32Store(_)
        )
    }

    pub fn is_memory_load_instruction(self) -> bool {
        matches!(
            self,
            Opcode::I32Load8S(_)
                | Opcode::I32Load8U(_)
                | Opcode::I32Load16S(_)
                | Opcode::I32Load16U(_)
                | Opcode::I32Load(_)
        )
    }

    pub fn is_memory_store_instruction(self) -> bool {
        matches!(
            self,
            Opcode::I32Store8(_) | Opcode::I32Store16(_) | Opcode::I32Store(_)
        )
    }

    pub fn is_ecall_instruction(self) -> bool {
        matches!(self, Opcode::Call(_) | Opcode::ReturnCall(_))
    }

    pub fn is_branch_instruction(self) -> bool {
        matches!(
            self,
            Opcode::Br(_) | Opcode::BrIfEqz(_) | Opcode::BrIfNez(_)
        )
    }

    pub fn is_jump_instruction(self) -> bool {
        false
    }

    pub fn is_halt(self) -> bool {
        false
    }

    pub fn is_unary_instruction(self) -> bool {
        matches!(
            self,
            Opcode::I32Clz | Opcode::I32Ctz | Opcode::I32Popcnt | Opcode::I32Eqz
        )
    }

    pub fn is_binary_instruction(self) -> bool {
        matches!(
            self,
            Opcode::I32Eq
                | Opcode::I32Ne
                | Opcode::I32LtS
                | Opcode::I32LtU
                | Opcode::I32GtU
                | Opcode::I32GtS
                | Opcode::I32LeS
                | Opcode::I32LeU
                | Opcode::I32GeS
                | Opcode::I32GeU
                | Opcode::I32Add
                | Opcode::I32Sub
                | Opcode::I32Mul
                | Opcode::I32DivS
                | Opcode::I32DivU
                | Opcode::I32RemS
                | Opcode::I32RemU
                | Opcode::I32And
                | Opcode::I32Or
                | Opcode::I32Xor
                | Opcode::I32Shl
                | Opcode::I32ShrS
                | Opcode::I32ShrU
                | Opcode::I32Rotl
                | Opcode::I32Rotr
        )
    }

    pub fn is_nullary(&self) -> bool {
        matches!(
            self,
            Opcode::Br(_) | Opcode::I32Const(_) | Opcode::I64Const32S(_) | Opcode::I64Const32U(_)
        )
    }

    pub fn is_call_instruction(self) -> bool {
        matches!(
            self,
            Opcode::CallIndirect(_)
                | Opcode::CallInternal(_)
                | Opcode::ReturnCallIndirect(_)
                | Opcode::ReturnCallInternal(_)
                | Opcode::Return
        )
    }

    pub fn is_const_instruction(self) -> bool {
        matches!(self, Opcode::I32Const(_) | Opcode::RefFunc(_))
    }

    pub fn is_local_instruction(self) -> bool {
        matches!(
            self,
            Opcode::LocalGet(_) | Opcode::LocalSet(_) | Opcode::LocalTee(_)
        )
    }

    #[inline]
    pub fn aux_value(&self) -> u32 {
        match self {
            Opcode::Trap(trap_code) => *trap_code as u32,
            Opcode::LocalGet(depth) => *depth,
            Opcode::LocalSet(depth) => *depth,
            Opcode::LocalTee(depth) => *depth,
            Opcode::Br(branch_offset) => branch_offset.to_i32() as u32,
            Opcode::BrIfEqz(branch_offset) => branch_offset.to_i32() as u32,
            Opcode::BrIfNez(branch_offset) => branch_offset.to_i32() as u32,
            Opcode::BrTable(target) => *target,
            Opcode::ConsumeFuel(block_fuel) => *block_fuel,
            Opcode::ReturnCallInternal(func) => *func,
            Opcode::ReturnCall(sys_func_id) => *sys_func_id,
            Opcode::ReturnCallIndirect(func) => *func,
            Opcode::CallInternal(sign_id) => *sign_id,
            Opcode::Call(func) => *func,
            Opcode::CallIndirect(sys_func_id) => *sys_func_id,
            Opcode::SignatureCheck(sys_func_id) => *sys_func_id,
            Opcode::StackCheck(max_height) => *max_height,
            Opcode::RefFunc(func) => *func,
            Opcode::I32Const(untyped_value) => untyped_value.to_bits(),
            Opcode::GlobalGet(idx) => *idx,
            Opcode::GlobalSet(idx) => *idx,
            Opcode::I32Load(offset) => *offset,
            Opcode::I32Load8S(offset) => *offset,
            Opcode::I32Load8U(offset) => *offset,
            Opcode::I32Load16S(offset) => *offset,
            Opcode::I32Load16U(offset) => *offset,
            Opcode::I32Store(offset) => *offset,
            Opcode::I32Store8(offset) => *offset,
            Opcode::I32Store16(offset) => *offset,
            Opcode::MemoryInit(seg_id) => *seg_id,
            Opcode::DataDrop(seg_id) => *seg_id,
            Opcode::TableSize(table_id) => *table_id as u32,
            Opcode::TableGrow(table_id) => *table_id as u32,
            Opcode::TableFill(table_id) => *table_id as u32,
            Opcode::TableGet(table_id) => *table_id as u32,
            Opcode::TableSet(table_id) => *table_id as u32,
            Opcode::TableCopy(dst_table_idx, src_table_idx) => {
                (*dst_table_idx as u32) << 16 | (*src_table_idx as u32)
            }
            Opcode::TableInit(ele_seg_id) => *ele_seg_id,
            Opcode::ElemDrop(ele_seg_id) => *ele_seg_id,
            Opcode::I64Const32S(value) => value.to_bits(),
            Opcode::I64Const32U(value) => value.to_bits(),
            _ => 0,
        }
    }
}

#[derive(Default, Debug, PartialEq, Clone, Eq, Hash)]
pub struct OpcodeMeta {
    pub index: usize,
    pub pos: usize,
    pub opcode: u8,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_opcode_encoding() {
        let opcode = Opcode::LocalGet(7);
        let data = bincode::encode_to_vec(opcode, bincode::config::legacy()).unwrap();
        assert_eq!(data, [2, 0, 0, 0, 7, 0, 0, 0]);

        let (decoded, decoded_len): (Opcode, usize) =
            bincode::decode_from_slice(&data, bincode::config::legacy()).unwrap();
        assert_eq!(decoded, opcode);
        assert_eq!(decoded_len, data.len());
    }

    #[test]
    fn test_opcode_encoding_uses_explicit_code() {
        let opcode = Opcode::TableCopy(3, 7);
        let data = bincode::encode_to_vec(opcode, bincode::config::legacy()).unwrap();
        assert_eq!(&data[..4], &opcode.code().to_le_bytes());

        let (decoded, decoded_len): (Opcode, usize) =
            bincode::decode_from_slice(&data, bincode::config::legacy()).unwrap();
        assert_eq!(decoded, opcode);
        assert_eq!(decoded_len, data.len());
    }

    #[test]
    fn test_fpu_opcode_encoding_uses_offset() {
        let opcode = Opcode::F32Load(7);
        let data = bincode::encode_to_vec(opcode, bincode::config::legacy()).unwrap();
        assert_eq!(opcode.code(), 1000);
        assert_eq!(&data[..4], &1000u32.to_le_bytes());

        let (decoded, decoded_len): (Opcode, usize) =
            bincode::decode_from_slice(&data, bincode::config::legacy()).unwrap();
        assert_eq!(decoded, opcode);
        assert_eq!(decoded_len, data.len());
    }

    #[test]
    fn test_opcode_size() {
        // every opcode must keep fitting a single 64-bit register: widening any variant beyond
        // one 32-bit immediate grows every in-memory instruction slot and slows dispatch
        assert_eq!(size_of::<Opcode>(), 8);
    }

    #[test]
    fn test_i64_const32_display() {
        assert_eq!(
            format!("{}", Opcode::I64Const32S(5u32.into())),
            "I64Const32S(5)"
        );
        assert_eq!(
            format!("{}", Opcode::I64Const32U(5u32.into())),
            "I64Const32U(5)"
        );
    }

    #[test]
    fn test_i64_const32_opcode_encoding() {
        for (opcode, code) in [
            (Opcode::I64Const32S(0xAABB_CCDDu32.into()), 88u32),
            (Opcode::I64Const32U(0xAABB_CCDDu32.into()), 89u32),
        ] {
            let data = bincode::encode_to_vec(opcode, bincode::config::legacy()).unwrap();
            assert_eq!(data.len(), 8);
            assert_eq!(&data[..4], &code.to_le_bytes());
            assert_eq!(&data[4..8], &0xAABB_CCDDu32.to_le_bytes());

            let (decoded, decoded_len): (Opcode, usize) =
                bincode::decode_from_slice(&data, bincode::config::legacy()).unwrap();
            assert_eq!(decoded, opcode);
            assert_eq!(decoded_len, data.len());
        }
    }

    #[test]
    fn test_opcode_code_values() {
        let opcodes = [
            Opcode::Unreachable,
            Opcode::Trap(TrapCode::UnreachableCodeReached),
            Opcode::LocalGet(7),
            Opcode::LocalSet(7),
            Opcode::LocalTee(7),
            Opcode::Br(0.into()),
            Opcode::BrIfEqz(0.into()),
            Opcode::BrIfNez(0.into()),
            Opcode::BrTable(0),
            Opcode::ConsumeFuel(0),
            Opcode::ConsumeFuelStack,
            Opcode::Return,
            Opcode::ReturnCallInternal(0),
            Opcode::ReturnCall(0),
            Opcode::ReturnCallIndirect(0),
            Opcode::CallInternal(0),
            Opcode::Call(0),
            Opcode::CallIndirect(0),
            Opcode::SignatureCheck(0),
            Opcode::StackCheck(0),
            Opcode::RefFunc(0),
            Opcode::I32Const(42.into()),
            Opcode::Drop,
            Opcode::Select,
            Opcode::GlobalGet(0),
            Opcode::GlobalSet(0),
            Opcode::I32Load(0),
            Opcode::I32Load8S(0),
            Opcode::I32Load8U(0),
            Opcode::I32Load16S(0),
            Opcode::I32Load16U(0),
            Opcode::I32Store(0),
            Opcode::I32Store8(0),
            Opcode::I32Store16(0),
            Opcode::MemorySize,
            Opcode::MemoryGrow,
            Opcode::MemoryFill,
            Opcode::MemoryCopy,
            Opcode::MemoryInit(0),
            Opcode::DataDrop(0),
            Opcode::TableSize(0),
            Opcode::TableGrow(0),
            Opcode::TableFill(0),
            Opcode::TableGet(0),
            Opcode::TableSet(0),
            Opcode::TableCopy(0, 1),
            Opcode::TableInit(0),
            Opcode::ElemDrop(0),
            Opcode::I32Eqz,
            Opcode::I32Eq,
            Opcode::I32Ne,
            Opcode::I32LtS,
            Opcode::I32LtU,
            Opcode::I32GtS,
            Opcode::I32GtU,
            Opcode::I32LeS,
            Opcode::I32LeU,
            Opcode::I32GeS,
            Opcode::I32GeU,
            Opcode::I32Clz,
            Opcode::I32Ctz,
            Opcode::I32Popcnt,
            Opcode::I32Add,
            Opcode::I32Sub,
            Opcode::I32Mul,
            Opcode::I32DivS,
            Opcode::I32DivU,
            Opcode::I32RemS,
            Opcode::I32RemU,
            Opcode::I32And,
            Opcode::I32Or,
            Opcode::I32Xor,
            Opcode::I32Shl,
            Opcode::I32ShrS,
            Opcode::I32ShrU,
            Opcode::I32Rotl,
            Opcode::I32Rotr,
            Opcode::I32WrapI64,
            Opcode::I32Extend8S,
            Opcode::I32Extend16S,
            Opcode::I32Mul64,
            Opcode::I32Add64,
            Opcode::BulkConst(3),
            Opcode::BulkDrop(3),
            Opcode::I32And64,
            Opcode::I32Or64,
            Opcode::I32Xor64,
            Opcode::I32Sub64,
            Opcode::I64Const32S(42.into()),
            Opcode::I64Const32U(42.into()),
            Opcode::I64Add128,
            Opcode::I64Sub128,
            Opcode::I64MulWideS,
            Opcode::I64MulWideU,
        ];
        for (expected, opcode) in opcodes.iter().enumerate() {
            assert_eq!(opcode.code(), expected as u32, "{opcode:#}");
        }
    }

    /// `aux_value` is the single accessor tracers and circuit backends use to read an opcode's
    /// immediate, so every variant carrying one must surface it (and immediate-less opcodes must
    /// report 0 rather than garbage).
    #[test]
    fn aux_value_surfaces_every_immediate() {
        let cases: &[(Opcode, u32)] = &[
            (
                Opcode::Trap(TrapCode::IntegerOverflow),
                TrapCode::IntegerOverflow as u32,
            ),
            (Opcode::LocalGet(3), 3),
            (Opcode::LocalSet(4), 4),
            (Opcode::LocalTee(5), 5),
            (Opcode::Br((-2i32).into()), (-2i32) as u32),
            (Opcode::BrIfEqz(6i32.into()), 6),
            (Opcode::BrIfNez(7i32.into()), 7),
            (Opcode::BrTable(8), 8),
            (Opcode::ConsumeFuel(9), 9),
            (Opcode::ReturnCallInternal(10), 10),
            (Opcode::ReturnCall(SysFuncIdx::from(11u32)), 11),
            (Opcode::ReturnCallIndirect(12), 12),
            (Opcode::CallInternal(13), 13),
            (Opcode::Call(SysFuncIdx::from(14u32)), 14),
            (Opcode::CallIndirect(15), 15),
            (Opcode::SignatureCheck(16), 16),
            (Opcode::StackCheck(17), 17),
            (Opcode::RefFunc(18), 18),
            (
                Opcode::I32Const(UntypedValue::from(19i32)),
                UntypedValue::from(19i32).to_bits(),
            ),
            (Opcode::GlobalGet(20), 20),
            (Opcode::GlobalSet(21), 21),
            (Opcode::I32Load(22), 22),
            (Opcode::I32Load8S(23), 23),
            (Opcode::I32Load8U(24), 24),
            (Opcode::I32Load16S(25), 25),
            (Opcode::I32Load16U(26), 26),
            (Opcode::I32Store(27), 27),
            (Opcode::I32Store8(28), 28),
            (Opcode::I32Store16(29), 29),
            (Opcode::MemoryInit(30), 30),
            (Opcode::DataDrop(31), 31),
            (Opcode::TableSize(32), 32),
            (Opcode::TableGrow(33), 33),
            (Opcode::TableFill(34), 34),
            (Opcode::TableGet(35), 35),
            (Opcode::TableSet(36), 36),
            (Opcode::TableCopy(3, 7), (3u32 << 16) | 7),
            (Opcode::TableInit(38), 38),
            (Opcode::ElemDrop(39), 39),
            (
                Opcode::I64Const32S(UntypedValue::from_bits(0xDEAD_BEEF)),
                0xDEAD_BEEF,
            ),
            (
                Opcode::I64Const32U(UntypedValue::from_bits(0xDEAD_BEEF)),
                0xDEAD_BEEF,
            ),
            // Opcodes without an immediate report 0.
            (Opcode::I32Add, 0),
            (Opcode::Return, 0),
            (Opcode::Drop, 0),
        ];
        for (opcode, expected) in cases {
            assert_eq!(opcode.aux_value(), *expected, "{opcode:?}");
        }
    }

    #[test]
    fn opcode_class_predicates() {
        assert!(Opcode::I32Eq.is_alu_instruction());
        assert!(Opcode::I32Rotr.is_alu_instruction());
        assert!(!Opcode::I32Load(0).is_alu_instruction());

        assert!(Opcode::Br(1i32.into()).is_nullary());
        assert!(Opcode::I32Const(UntypedValue::from(0i32)).is_nullary());
        assert!(Opcode::I64Const32S(UntypedValue::from(0i32)).is_nullary());
        assert!(Opcode::I64Const32U(UntypedValue::from(0i32)).is_nullary());
        assert!(!Opcode::I32Add.is_nullary());

        assert!(Opcode::CallInternal(1).is_call_instruction());
        assert!(Opcode::CallIndirect(1).is_call_instruction());
        assert!(Opcode::ReturnCallInternal(1).is_call_instruction());
        assert!(Opcode::ReturnCallIndirect(1).is_call_instruction());
        assert!(Opcode::Return.is_call_instruction());
        assert!(!Opcode::Call(SysFuncIdx::from(1u32)).is_call_instruction());

        assert!(Opcode::I32Const(UntypedValue::from(0i32)).is_const_instruction());
        assert!(Opcode::RefFunc(0).is_const_instruction());
        assert!(!Opcode::I32Add.is_const_instruction());

        assert!(Opcode::LocalGet(0).is_local_instruction());
        assert!(Opcode::LocalSet(0).is_local_instruction());
        assert!(Opcode::LocalTee(0).is_local_instruction());
        assert!(!Opcode::GlobalGet(0).is_local_instruction());
    }

    /// The default `Display` spells out immediates (branch offsets as signed values); the
    /// alternate form prints the bare variant name, which the disassembler uses for headings.
    #[test]
    fn display_renders_immediates_and_bare_names() {
        assert_eq!(
            format!("{}", Opcode::I32Const(UntypedValue::from(5i32))),
            "I32Const(5)"
        );
        assert_eq!(format!("{}", Opcode::ConsumeFuel(9)), "ConsumeFuel(9)");
        assert_eq!(format!("{}", Opcode::Br((-3i32).into())), "Br(-3)");
        assert_eq!(format!("{}", Opcode::BrIfEqz(2i32.into())), "BrIfEqz(2)");
        assert_eq!(
            format!("{}", Opcode::BrIfNez((-4i32).into())),
            "BrIfNez(-4)"
        );
        assert_eq!(format!("{}", Opcode::I32Add), "I32Add");
        assert_eq!(format!("{:#}", Opcode::LocalGet(3)), "LocalGet");
        assert_eq!(format!("{:#}", Opcode::I32Add), "I32Add");
    }

    #[test]
    fn update_branch_offset_rewrites_every_branch_kind() {
        for mut opcode in [
            Opcode::Br(0i32.into()),
            Opcode::BrIfEqz(0i32.into()),
            Opcode::BrIfNez(0i32.into()),
        ] {
            opcode.update_branch_offset(-12i32);
            assert_eq!(opcode.aux_value(), (-12i32) as u32);
        }
    }

    #[test]
    #[should_panic]
    fn update_branch_offset_rejects_non_branch() {
        Opcode::I32Add.update_branch_offset(1i32);
    }
}
