//! The v2 wire format, every integer little-endian:
//!
//! - `ef 52` (the rWasm magic), version `02`, one byte for the metering: `00` for none, `01`, or
//!   `02` where bulk operations pay for their size; one byte: `00` for a plain module, `01` for a
//!   careful one; one byte: `00` for a module that can be instantiated, `01` or `02` for one that
//!   traps then with `MemoryOutOfBounds` or `TableOutOfBounds`;
//! - `u32` entry count and a `u32` function index per entry, `ffffffff` for one it does not have;
//! - `u32` signature count; per signature `u16` param and result counts, then one byte per type,
//!   params first: `7f` for i32, `7e` for i64, `7d` for f32, `7c` for f64, `70` for a reference to
//!   a function, `6f` for one to something of the host;
//! - `u32` import count; per import the `u32` id of the host function, its `u16` signature index,
//!   the `u32` charge for its params, its `u16` room and its schedule, one byte and the fields
//!   after it: `00` for none, `01` and the `u32` cost, `02` and the `u16` param, `u32` word cost
//!   and base, `03` and the `u16` param, `u32` word cost, divisor and rate;
//! - `u32` function count; per function `u16` signature index, locals, registers, room, and nested
//!   calls and slots of its helpers, a `u32` instruction count and that many 8-byte records
//!   `u16 opcode, u16 a, u16 b, u16 c`;
//! - `u32` initial pages and page limit, `u32` data segment count; per segment `u32` offset,
//!   `u32` length and the bytes;
//! - `u32` global cell count and a `u32` per cell;
//! - `u32` table count; per table its `u32` limit, a `u32` entry count and a `u32` reference per
//!   entry;
//! - `u32` element segment count; per segment its `u32` declared length, a `u32` count and that many
//!   `u32` references; the data segments that code names likewise, with bytes.

use super::{
    Body, Care, DataSegment, Helpers, Import, Memory, Module, Parts, Segment, Signature, Table,
};
use crate::{
    v2::{
        instruction::for_each_instruction_family, DecodeError, Error, HostSchedule, Instruction,
        Metering, WasmType,
    },
    TrapCode, RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1,
};
use alloc::vec::Vec;
use num_traits::FromPrimitive;

/// The version byte of a v2 module. The decoder of the stack machine's modules refuses it, and no
/// [`RwasmVersion`](crate::RwasmVersion) takes it.
pub const RWASM_VERSION_V2: u8 = 0x02;

const CONST: u16 = 0x0001;
const MOVE: u16 = 0x0002;
const SELECT: u16 = 0x0003;
const MOVE64: u16 = 0x0004;
const SELECT64: u16 = 0x0005;
const OFFSET: u16 = 0x0006;
const FUEL: u16 = 0x0007;
const BR: u16 = 0x0080;
const BR_EQZ: u16 = 0x0081;
const BR_NEZ: u16 = 0x0082;
const BR_TABLE: u16 = 0x0083;
const RETURN: u16 = 0x0084;
const TRAP: u16 = 0x0085;
const CALL: u16 = 0x0086;
const CALL_INDIRECT: u16 = 0x0087;
const MEMORY_SIZE: u16 = 0x0088;
const MEMORY_GROW: u16 = 0x0089;
const MEMORY_COPY: u16 = 0x008a;
const GLOBAL_GET: u16 = 0x008b;
const GLOBAL_SET: u16 = 0x008c;
const MEMORY_FILL: u16 = 0x008d;
const CALL_HOST: u16 = 0x008e;
const HELPER_ROOM: u16 = 0x0008;
const DIV_S_ROOM: u16 = 0x0009;
const RETURN_CALL: u16 = 0x000a;
const RETURN_CALL_INDIRECT: u16 = 0x000b;
const RETURN_CALL_HOST: u16 = 0x000c;
const OBJECTS: u16 = 0x000d;
const CALL_TABLE: u16 = 0x000e;
const RETURN_CALL_TABLE: u16 = 0x000f;
const TABLE_GET: u16 = 0x0140;
const TABLE_SET: u16 = 0x0141;
const TABLE_SIZE: u16 = 0x0142;
const TABLE_GROW: u16 = 0x0143;
const TABLE_FILL: u16 = 0x0144;
const TABLE_COPY: u16 = 0x0145;
const TABLE_INIT: u16 = 0x0146;
const ELEM_DROP: u16 = 0x0147;
const MEMORY_INIT: u16 = 0x0148;
const DATA_DROP: u16 = 0x0149;
const I64_MUL_WIDE_S: u16 = 0x014a;
const I64_MUL_WIDE_U: u16 = 0x014b;
const I64_ADD128: u16 = 0x014c;
const I64_SUB128: u16 = 0x014d;

const METERING_OFF: u8 = 0;
const METERING_OPERATORS: u8 = 1;
const METERING_BULK: u8 = 2;

const CARE_PLAIN: u8 = 0;
const CARE_CAREFUL: u8 = 1;

const SCHEDULE_NONE: u8 = 0;
const SCHEDULE_CONST: u8 = 1;
const SCHEDULE_LINEAR: u8 = 2;
const SCHEDULE_QUADRATIC: u8 = 3;

const TYPE_I32: u8 = 0x7f;
const TYPE_I64: u8 = 0x7e;
const TYPE_F32: u8 = 0x7d;
const TYPE_F64: u8 = 0x7c;
const TYPE_FUNC_REF: u8 = 0x70;
const TYPE_EXTERN_REF: u8 = 0x6f;

const INSTANTIATES: u8 = 0;
const MEMORY_TRAP: u8 = 1;
const TABLE_TRAP: u8 = 2;

const NO_ENTRY: u32 = u32::MAX;

/// A record whose last two fields hold a number, its low half first.
fn with_number(opcode: u16, a: u16, number: u32) -> [u16; 4] {
    [opcode, a, number as u16, (number >> 16) as u16]
}

macro_rules! define_codec {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
        fn encode_record(instruction: Instruction) -> [u16; 4] {
            match instruction {
                Instruction::Const { dst, value } => with_number(CONST, dst, value),
                Instruction::Move { dst, src } => [MOVE, dst, src, 0],
                Instruction::Move64 { dst, src } => [MOVE64, dst, src, 0],
                $( Instruction::$u_var { dst, src } => [$u_code, dst, src, 0], )*
                $( Instruction::$w_var { dst, src } => [$w_code, dst, src, 0], )*
                $(
                    Instruction::$b_var { dst, lhs, rhs } => [$b_code, dst, lhs, rhs],
                    Instruction::$bi_var { dst, lhs, rhs } => [$bi_code, dst, lhs, rhs as u16],
                    Instruction::$q_var { dst, lhs, rhs } => [$q_code, dst, lhs, rhs],
                    Instruction::$qi_var { dst, lhs, rhs } => [$qi_code, dst, lhs, rhs as u16],
                )*
                Instruction::Select { dst, src, cond } => [SELECT, dst, src, cond],
                Instruction::Select64 { dst, src, cond } => [SELECT64, dst, src, cond],
                $(
                    Instruction::$l_var { dst, base, offset } => [$l_code, dst, base, offset],
                    Instruction::$ll_var { dst, base } => [$ll_code, dst, base, 0],
                )*
                $(
                    Instruction::$s_var { src, base, offset } => [$s_code, src, base, offset],
                    Instruction::$sl_var { src, base } => [$sl_code, src, base, 0],
                )*
                Instruction::Offset { value } => with_number(OFFSET, 0, value),
                Instruction::Fuel { cost } => with_number(FUEL, 0, cost),
                Instruction::MemorySize { dst } => [MEMORY_SIZE, dst, 0, 0],
                Instruction::MemoryGrow { dst, delta } => [MEMORY_GROW, dst, delta, 0],
                Instruction::MemoryCopy { dst, src, len } => [MEMORY_COPY, dst, src, len],
                Instruction::MemoryFill { dst, value, len } => [MEMORY_FILL, dst, value, len],
                Instruction::MemoryInit { dst, src, len } => [MEMORY_INIT, dst, src, len],
                Instruction::TableGet { dst, index, table } => [TABLE_GET, dst, index, table],
                Instruction::TableSet { index, value, table } => [TABLE_SET, index, value, table],
                Instruction::TableSize { dst, table } => [TABLE_SIZE, dst, table, 0],
                Instruction::TableGrow { dst, value, delta } => [TABLE_GROW, dst, value, delta],
                Instruction::TableFill { dst, value, len } => [TABLE_FILL, dst, value, len],
                Instruction::TableCopy { dst, src, len } => [TABLE_COPY, dst, src, len],
                Instruction::TableInit { dst, src, len } => [TABLE_INIT, dst, src, len],
                Instruction::ElemDrop { segment } => with_number(ELEM_DROP, 0, segment),
                Instruction::DataDrop { segment } => with_number(DATA_DROP, 0, segment),
                Instruction::Objects { table, source } => with_number(OBJECTS, table, source),
                Instruction::I64MulWideS { dst, lhs, rhs } => [I64_MUL_WIDE_S, dst, lhs, rhs],
                Instruction::I64MulWideU { dst, lhs, rhs } => [I64_MUL_WIDE_U, dst, lhs, rhs],
                Instruction::I64Add128 { dst, lhs, rhs } => [I64_ADD128, dst, lhs, rhs],
                Instruction::I64Sub128 { dst, lhs, rhs } => [I64_SUB128, dst, lhs, rhs],
                Instruction::GlobalGet { dst, cell } => with_number(GLOBAL_GET, dst, cell),
                Instruction::GlobalSet { src, cell } => with_number(GLOBAL_SET, src, cell),
                Instruction::Br { target } => with_number(BR, 0, target),
                Instruction::BrEqz { cond, target } => with_number(BR_EQZ, cond, target),
                Instruction::BrNez { cond, target } => with_number(BR_NEZ, cond, target),
                $(
                    Instruction::$c_var { lhs, rhs, target } => [$c_code, lhs, rhs, target],
                    Instruction::$ci_var { lhs, rhs, target } => [$ci_code, lhs, rhs as u16, target],
                )*
                Instruction::BrTable { index, len } => with_number(BR_TABLE, index, len),
                Instruction::Call { func, base } => with_number(CALL, base, func),
                Instruction::CallIndirect { sig, base, index } => [CALL_INDIRECT, sig, base, index],
                Instruction::CallTable { sig, base, index } => [CALL_TABLE, sig, base, index],
                Instruction::CallHost { import, base } => with_number(CALL_HOST, base, import),
                Instruction::ReturnCall { func, base } => with_number(RETURN_CALL, base, func),
                Instruction::ReturnCallIndirect { sig, base, index } => [RETURN_CALL_INDIRECT, sig, base, index],
                Instruction::ReturnCallTable { sig, base, index } => [RETURN_CALL_TABLE, sig, base, index],
                Instruction::ReturnCallHost { import, base } => with_number(RETURN_CALL_HOST, base, import),
                Instruction::HelperRoom { calls, slots } => [HELPER_ROOM, calls, slots, 0],
                Instruction::DivSRoom { lhs, rhs, slots } => [DIV_S_ROOM, lhs, rhs, slots],
                Instruction::Return { base, count } => [RETURN, base, count, 0],
                Instruction::Trap { code } => [TRAP, code as u16, 0, 0],
            }
        }

        fn decode_record([opcode, a, b, c]: [u16; 4]) -> Result<Instruction, DecodeError> {
            // of the instructions that `with_number` encodes
            let number = u32::from(b) | u32::from(c) << 16;
            // the fields an instruction leaves unused, which must be zero
            let (instruction, unused) = match opcode {
                CONST => (Instruction::Const { dst: a, value: number }, 0),
                MOVE => (Instruction::Move { dst: a, src: b }, c),
                MOVE64 => (Instruction::Move64 { dst: a, src: b }, c),
                $( $u_code => (Instruction::$u_var { dst: a, src: b }, c), )*
                $( $w_code => (Instruction::$w_var { dst: a, src: b }, c), )*
                $(
                    $b_code => (Instruction::$b_var { dst: a, lhs: b, rhs: c }, 0),
                    $bi_code => (Instruction::$bi_var { dst: a, lhs: b, rhs: c as i16 }, 0),
                    $q_code => (Instruction::$q_var { dst: a, lhs: b, rhs: c }, 0),
                    $qi_code => (Instruction::$qi_var { dst: a, lhs: b, rhs: c as i16 }, 0),
                )*
                SELECT => (Instruction::Select { dst: a, src: b, cond: c }, 0),
                SELECT64 => (Instruction::Select64 { dst: a, src: b, cond: c }, 0),
                $(
                    $l_code => (Instruction::$l_var { dst: a, base: b, offset: c }, 0),
                    $ll_code => (Instruction::$ll_var { dst: a, base: b }, c),
                )*
                $(
                    $s_code => (Instruction::$s_var { src: a, base: b, offset: c }, 0),
                    $sl_code => (Instruction::$sl_var { src: a, base: b }, c),
                )*
                OFFSET => (Instruction::Offset { value: number }, a),
                FUEL => (Instruction::Fuel { cost: number }, a),
                MEMORY_SIZE => (Instruction::MemorySize { dst: a }, b | c),
                MEMORY_GROW => (Instruction::MemoryGrow { dst: a, delta: b }, c),
                MEMORY_COPY => (Instruction::MemoryCopy { dst: a, src: b, len: c }, 0),
                MEMORY_FILL => (Instruction::MemoryFill { dst: a, value: b, len: c }, 0),
                MEMORY_INIT => (Instruction::MemoryInit { dst: a, src: b, len: c }, 0),
                TABLE_GET => (Instruction::TableGet { dst: a, index: b, table: c }, 0),
                TABLE_SET => (Instruction::TableSet { index: a, value: b, table: c }, 0),
                TABLE_SIZE => (Instruction::TableSize { dst: a, table: b }, c),
                TABLE_GROW => (Instruction::TableGrow { dst: a, value: b, delta: c }, 0),
                TABLE_FILL => (Instruction::TableFill { dst: a, value: b, len: c }, 0),
                TABLE_COPY => (Instruction::TableCopy { dst: a, src: b, len: c }, 0),
                TABLE_INIT => (Instruction::TableInit { dst: a, src: b, len: c }, 0),
                ELEM_DROP => (Instruction::ElemDrop { segment: number }, a),
                DATA_DROP => (Instruction::DataDrop { segment: number }, a),
                OBJECTS => (Instruction::Objects { table: a, source: number }, 0),
                I64_MUL_WIDE_S => (Instruction::I64MulWideS { dst: a, lhs: b, rhs: c }, 0),
                I64_MUL_WIDE_U => (Instruction::I64MulWideU { dst: a, lhs: b, rhs: c }, 0),
                I64_ADD128 => (Instruction::I64Add128 { dst: a, lhs: b, rhs: c }, 0),
                I64_SUB128 => (Instruction::I64Sub128 { dst: a, lhs: b, rhs: c }, 0),
                GLOBAL_GET => (Instruction::GlobalGet { dst: a, cell: number }, 0),
                GLOBAL_SET => (Instruction::GlobalSet { src: a, cell: number }, 0),
                BR => (Instruction::Br { target: number }, a),
                BR_EQZ => (Instruction::BrEqz { cond: a, target: number }, 0),
                BR_NEZ => (Instruction::BrNez { cond: a, target: number }, 0),
                $(
                    $c_code => (Instruction::$c_var { lhs: a, rhs: b, target: c }, 0),
                    $ci_code => (Instruction::$ci_var { lhs: a, rhs: b as i16, target: c }, 0),
                )*
                BR_TABLE => (Instruction::BrTable { index: a, len: number }, 0),
                CALL => (Instruction::Call { func: number, base: a }, 0),
                CALL_INDIRECT => (Instruction::CallIndirect { sig: a, base: b, index: c }, 0),
                CALL_TABLE => (Instruction::CallTable { sig: a, base: b, index: c }, 0),
                CALL_HOST => (Instruction::CallHost { import: number, base: a }, 0),
                RETURN_CALL => (Instruction::ReturnCall { func: number, base: a }, 0),
                RETURN_CALL_INDIRECT => (Instruction::ReturnCallIndirect { sig: a, base: b, index: c }, 0),
                RETURN_CALL_TABLE => (Instruction::ReturnCallTable { sig: a, base: b, index: c }, 0),
                RETURN_CALL_HOST => (Instruction::ReturnCallHost { import: number, base: a }, 0),
                HELPER_ROOM => (Instruction::HelperRoom { calls: a, slots: b }, c),
                DIV_S_ROOM => (Instruction::DivSRoom { lhs: a, rhs: b, slots: c }, 0),
                RETURN => (Instruction::Return { base: a, count: b }, c),
                TRAP => {
                    let code = u8::try_from(a)
                        .ok()
                        .and_then(TrapCode::from_u8)
                        .ok_or(DecodeError::UnknownTrapCode(a))?;
                    (Instruction::Trap { code }, b | c)
                }
                _ => return Err(DecodeError::UnknownOpcode(opcode)),
            };
            if unused != 0 {
                return Err(DecodeError::NonzeroUnusedField { opcode });
            }
            Ok(instruction)
        }
    };
}

for_each_instruction_family!(define_codec);

impl Module {
    /// Encodes the module in the v2 wire format.
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = Writer { bytes: Vec::new() };
        writer
            .bytes
            .extend_from_slice(&[RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1, RWASM_VERSION_V2]);
        writer.bytes.push(match self.metering {
            Metering::Off => METERING_OFF,
            Metering::Operators => METERING_OPERATORS,
            Metering::OperatorsAndBulk => METERING_BULK,
        });
        writer.bytes.push(match self.care {
            Care::Plain => CARE_PLAIN,
            Care::Careful => CARE_CAREFUL,
        });
        writer.bytes.push(match self.instantiation_trap {
            None => INSTANTIATES,
            Some(TrapCode::TableOutOfBounds) => TABLE_TRAP,
            // the module check lets no other in
            Some(_) => MEMORY_TRAP,
        });
        writer.count(self.entries.len());
        for entry in &self.entries {
            writer.u32(entry.unwrap_or(NO_ENTRY));
        }
        writer.count(self.signatures.len());
        for Signature { params, results } in &self.signatures {
            // the module check bounds the registers of both, and so their counts, by `u16::MAX`
            writer.u16(params.len() as u16);
            writer.u16(results.len() as u16);
            for ty in params.iter().chain(results) {
                writer.bytes.push(match ty {
                    WasmType::I32 => TYPE_I32,
                    WasmType::I64 => TYPE_I64,
                    WasmType::F32 => TYPE_F32,
                    WasmType::F64 => TYPE_F64,
                    WasmType::FuncRef => TYPE_FUNC_REF,
                    WasmType::ExternRef => TYPE_EXTERN_REF,
                });
            }
        }
        writer.count(self.imports.len());
        for import in &self.imports {
            writer.u32(import.id);
            writer.u16(import.signature);
            writer.u32(import.params_cost);
            writer.u16(import.room);
            writer.schedule(import.schedule);
        }
        writer.count(self.functions.len());
        for function in &self.functions {
            writer.u16(function.signature);
            writer.u16(function.locals);
            writer.u16(function.registers);
            writer.u16(function.room);
            writer.u16(function.helpers.calls);
            writer.u16(function.helpers.slots);
            writer.count(function.code.len());
            for &instruction in &function.code {
                for field in encode_record(instruction) {
                    writer.u16(field);
                }
            }
        }
        writer.u32(self.memory.initial_pages);
        writer.u32(self.memory.page_limit);
        writer.count(self.memory.data.len());
        for DataSegment { offset, bytes } in &self.memory.data {
            writer.u32(*offset);
            writer.count(bytes.len());
            writer.bytes.extend_from_slice(bytes);
        }
        writer.words(&self.globals);
        writer.count(self.tables.len());
        for Table { entries, limit } in &self.tables {
            writer.u32(*limit);
            writer.words(entries);
        }
        writer.count(self.element_segments.len());
        for Segment { declared, items } in &self.element_segments {
            writer.u32(*declared);
            writer.words(items);
        }
        writer.count(self.data_segments.len());
        for Segment { declared, items } in &self.data_segments {
            writer.u32(*declared);
            writer.count(items.len());
            writer.bytes.extend_from_slice(items);
        }
        writer.bytes
    }

    /// Decodes a module from the v2 wire format and runs the module check on it.
    ///
    /// # Errors
    ///
    /// [`Error::Decode`] for a wrong magic or version, missing or trailing bytes, an unknown
    /// opcode, trap code, value type, metering, care, instantiation or schedule, or a nonzero unused field; [`Error::Check`] for a module
    /// that decodes but fails the module check.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader { bytes };
        if reader.take::<2>()? != [RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1] {
            return Err(DecodeError::MagicMismatch.into());
        }
        let [version] = reader.take::<1>()?;
        if version != RWASM_VERSION_V2 {
            return Err(DecodeError::UnsupportedVersion(version).into());
        }
        let metering = match reader.take()? {
            [METERING_OFF] => Metering::Off,
            [METERING_OPERATORS] => Metering::Operators,
            [METERING_BULK] => Metering::OperatorsAndBulk,
            [byte] => return Err(DecodeError::UnknownMetering(byte).into()),
        };
        let care = match reader.take()? {
            [CARE_PLAIN] => Care::Plain,
            [CARE_CAREFUL] => Care::Careful,
            [byte] => return Err(DecodeError::UnknownCare(byte).into()),
        };
        let instantiation_trap = match reader.take()? {
            [INSTANTIATES] => None,
            [MEMORY_TRAP] => Some(TrapCode::MemoryOutOfBounds),
            [TABLE_TRAP] => Some(TrapCode::TableOutOfBounds),
            [byte] => return Err(DecodeError::UnknownInstantiation(byte).into()),
        };
        let entries = reader.list(4, |reader| {
            Ok(Some(reader.u32()?).filter(|&entry| entry != NO_ENTRY))
        })?;
        let signatures = reader.list(4, |reader| {
            let params = reader.u16()?;
            let results = reader.u16()?;
            Ok(Signature::new(
                (0..params)
                    .map(|_| reader.value_type())
                    .collect::<Result<_, _>>()?,
                (0..results)
                    .map(|_| reader.value_type())
                    .collect::<Result<_, _>>()?,
            ))
        })?;
        let imports = reader.list(13, |reader| {
            Ok(Import {
                id: reader.u32()?,
                signature: reader.u16()?,
                params_cost: reader.u32()?,
                room: reader.u16()?,
                schedule: reader.schedule()?,
            })
        })?;
        let functions = reader.list(16, |reader| {
            Ok(Body {
                signature: reader.u16()?,
                locals: reader.u16()?,
                registers: reader.u16()?,
                room: reader.u16()?,
                helpers: Helpers {
                    calls: reader.u16()?,
                    slots: reader.u16()?,
                },
                code: reader.list(8, |reader| {
                    decode_record([reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?])
                })?,
            })
        })?;
        let memory = Memory {
            initial_pages: reader.u32()?,
            page_limit: reader.u32()?,
            data: reader.list(8, |reader| {
                Ok(DataSegment {
                    offset: reader.u32()?,
                    bytes: reader.bytes()?,
                })
            })?,
        };
        let globals = reader.list(4, Reader::u32)?;
        let tables = reader.list(8, |reader| {
            Ok(Table {
                limit: reader.u32()?,
                entries: reader.list(4, Reader::u32)?,
            })
        })?;
        let element_segments = reader.list(8, |reader| {
            Ok(Segment {
                declared: reader.u32()?,
                items: reader.list(4, Reader::u32)?,
            })
        })?;
        let data_segments = reader.list(8, |reader| {
            Ok(Segment {
                declared: reader.u32()?,
                items: reader.bytes()?,
            })
        })?;
        if !reader.bytes.is_empty() {
            return Err(DecodeError::TrailingBytes.into());
        }
        Ok(Self::from_parts(Parts {
            metering,
            care,
            entries,
            signatures,
            imports,
            functions,
            memory,
            globals,
            tables,
            element_segments,
            data_segments,
            instantiation_trap,
        })?)
    }
}

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn words(&mut self, words: &[u32]) {
        self.count(words.len());
        for &word in words {
            self.u32(word);
        }
    }

    fn schedule(&mut self, schedule: HostSchedule) {
        match schedule {
            HostSchedule::None => self.bytes.push(SCHEDULE_NONE),
            HostSchedule::Const(cost) => {
                self.bytes.push(SCHEDULE_CONST);
                self.u32(cost);
            }
            HostSchedule::Linear {
                param,
                word_cost,
                base,
            } => {
                self.bytes.push(SCHEDULE_LINEAR);
                self.u16(param);
                self.u32(word_cost);
                self.u32(base);
            }
            HostSchedule::Quadratic {
                param,
                word_cost,
                divisor,
                rate,
            } => {
                self.bytes.push(SCHEDULE_QUADRATIC);
                self.u16(param);
                self.u32(word_cost);
                self.u32(divisor);
                self.u32(rate);
            }
        }
    }

    /// The length of a list, which came from a Wasm binary or this encoding, both of which
    /// count in `u32`.
    fn count(&mut self, len: usize) {
        self.u32(len as u32);
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (head, rest) = self
            .bytes
            .split_first_chunk::<N>()
            .ok_or(DecodeError::UnexpectedEnd)?;
        self.bytes = rest;
        Ok(*head)
    }

    /// A `u32` count and that many bytes.
    fn bytes(&mut self) -> Result<Vec<u8>, DecodeError> {
        let len = self.u32()? as usize;
        let (head, rest) = self
            .bytes
            .split_at_checked(len)
            .ok_or(DecodeError::UnexpectedEnd)?;
        self.bytes = rest;
        Ok(head.to_vec())
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        self.take().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        self.take().map(u32::from_le_bytes)
    }

    fn value_type(&mut self) -> Result<WasmType, DecodeError> {
        match self.take()? {
            [TYPE_I32] => Ok(WasmType::I32),
            [TYPE_I64] => Ok(WasmType::I64),
            [TYPE_F32] => Ok(WasmType::F32),
            [TYPE_F64] => Ok(WasmType::F64),
            [TYPE_FUNC_REF] => Ok(WasmType::FuncRef),
            [TYPE_EXTERN_REF] => Ok(WasmType::ExternRef),
            [byte] => Err(DecodeError::UnknownValueType(byte)),
        }
    }

    fn schedule(&mut self) -> Result<HostSchedule, DecodeError> {
        match self.take()? {
            [SCHEDULE_NONE] => Ok(HostSchedule::None),
            [SCHEDULE_CONST] => Ok(HostSchedule::Const(self.u32()?)),
            [SCHEDULE_LINEAR] => Ok(HostSchedule::Linear {
                param: self.u16()?,
                word_cost: self.u32()?,
                base: self.u32()?,
            }),
            [SCHEDULE_QUADRATIC] => Ok(HostSchedule::Quadratic {
                param: self.u16()?,
                word_cost: self.u32()?,
                divisor: self.u32()?,
                rate: self.u32()?,
            }),
            [byte] => Err(DecodeError::UnknownSchedule(byte)),
        }
    }

    /// A `u32` count and that many items of at least `item_bytes` bytes each; a count the input
    /// cannot hold fails before anything is allocated for it.
    fn list<T>(
        &mut self,
        item_bytes: usize,
        item: impl Fn(&mut Self) -> Result<T, DecodeError>,
    ) -> Result<Vec<T>, DecodeError> {
        let count = self.u32()? as usize;
        if count > self.bytes.len() / item_bytes {
            return Err(DecodeError::UnexpectedEnd);
        }
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(item(self)?);
        }
        Ok(items)
    }
}
