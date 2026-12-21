//! The v2 wire format: `ef 52` (the rWasm magic), version `02`, then little-endian `u32` entry
//! index, `u32` function count, and per function `u16` params, results, locals and registers,
//! a `u32` instruction count and that many 8-byte records `u16 opcode, u16 a, u16 b, u16 c`.

use super::{Function, Module};
use crate::{
    v2::{instruction::for_each_instruction_family, DecodeError, Error, Instruction},
    TrapCode, RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1,
};
use alloc::vec::Vec;
use num_traits::FromPrimitive;

/// The version byte of a v2 module; v1's decoder accepts only `0x01`.
pub const RWASM_VERSION_V2: u8 = 0x02;

const CONST: u16 = 0x0001;
const MOVE: u16 = 0x0002;
const SELECT: u16 = 0x0003;
const BR: u16 = 0x0080;
const BR_EQZ: u16 = 0x0081;
const BR_NEZ: u16 = 0x0082;
const BR_TABLE: u16 = 0x0083;
const RETURN: u16 = 0x0084;
const TRAP: u16 = 0x0085;

macro_rules! define_codec {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        binary { $($b_code:literal $bi_code:literal $b_var:ident $bi_var:ident $b_op:ident $b_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
    ) => {
        fn encode_record(instruction: Instruction) -> [u16; 4] {
            match instruction {
                Instruction::Const { dst, value } => [CONST, dst, value as u16, (value >> 16) as u16],
                Instruction::Move { dst, src } => [MOVE, dst, src, 0],
                $( Instruction::$u_var { dst, src } => [$u_code, dst, src, 0], )*
                $(
                    Instruction::$b_var { dst, lhs, rhs } => [$b_code, dst, lhs, rhs],
                    Instruction::$bi_var { dst, lhs, rhs } => [$bi_code, dst, lhs, rhs as u16],
                )*
                Instruction::Select { dst, src, cond } => [SELECT, dst, src, cond],
                Instruction::Br { target } => [BR, target, 0, 0],
                Instruction::BrEqz { cond, target } => [BR_EQZ, cond, target, 0],
                Instruction::BrNez { cond, target } => [BR_NEZ, cond, target, 0],
                $(
                    Instruction::$c_var { lhs, rhs, target } => [$c_code, lhs, rhs, target],
                    Instruction::$ci_var { lhs, rhs, target } => [$ci_code, lhs, rhs as u16, target],
                )*
                Instruction::BrTable { index, len } => [BR_TABLE, index, len, 0],
                Instruction::Return { base, count } => [RETURN, base, count, 0],
                Instruction::Trap { code } => [TRAP, code as u16, 0, 0],
            }
        }

        fn decode_record([opcode, a, b, c]: [u16; 4]) -> Result<Instruction, DecodeError> {
            // the fields an instruction leaves unused, which must be zero
            let (instruction, unused) = match opcode {
                CONST => (Instruction::Const { dst: a, value: b as u32 | (c as u32) << 16 }, 0),
                MOVE => (Instruction::Move { dst: a, src: b }, c),
                $( $u_code => (Instruction::$u_var { dst: a, src: b }, c), )*
                $(
                    $b_code => (Instruction::$b_var { dst: a, lhs: b, rhs: c }, 0),
                    $bi_code => (Instruction::$bi_var { dst: a, lhs: b, rhs: c as i16 }, 0),
                )*
                SELECT => (Instruction::Select { dst: a, src: b, cond: c }, 0),
                BR => (Instruction::Br { target: a }, b | c),
                BR_EQZ => (Instruction::BrEqz { cond: a, target: b }, c),
                BR_NEZ => (Instruction::BrNez { cond: a, target: b }, c),
                $(
                    $c_code => (Instruction::$c_var { lhs: a, rhs: b, target: c }, 0),
                    $ci_code => (Instruction::$ci_var { lhs: a, rhs: b as i16, target: c }, 0),
                )*
                BR_TABLE => (Instruction::BrTable { index: a, len: b }, c),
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
        let records: usize = self.functions.iter().map(|f| f.code.len()).sum();
        let mut bytes = Vec::with_capacity(11 + 12 * self.functions.len() + 8 * records);
        bytes.extend_from_slice(&[RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1, RWASM_VERSION_V2]);
        bytes.extend_from_slice(&self.entry.to_le_bytes());
        // a Wasm module holds at most a million functions, and the decoder reads the count as `u32`
        bytes.extend_from_slice(&(self.functions.len() as u32).to_le_bytes());
        for function in &self.functions {
            for field in [
                function.params,
                function.results,
                function.locals,
                function.registers,
            ] {
                bytes.extend_from_slice(&field.to_le_bytes());
            }
            bytes.extend_from_slice(&(function.code.len() as u32).to_le_bytes());
            for &instruction in &function.code {
                for field in encode_record(instruction) {
                    bytes.extend_from_slice(&field.to_le_bytes());
                }
            }
        }
        bytes
    }

    /// Decodes a module from the v2 wire format and runs the module check on it.
    ///
    /// # Errors
    ///
    /// [`Error::Decode`] for a wrong magic or version, missing or trailing bytes, an unknown
    /// opcode or trap code, or a nonzero unused field; [`Error::Check`] for a module that
    /// decodes but fails the module check.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader { bytes };
        if reader.take::<2>()? != [RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1] {
            return Err(DecodeError::MagicMismatch.into());
        }
        let [version] = reader.take::<1>()?;
        if version != RWASM_VERSION_V2 {
            return Err(DecodeError::UnsupportedVersion(version).into());
        }
        let entry = reader.u32()?;
        let count = reader.u32()?;
        let mut functions = Vec::new();
        for _ in 0..count {
            let params = reader.u16()?;
            let results = reader.u16()?;
            let locals = reader.u16()?;
            let registers = reader.u16()?;
            let len = reader.u32()? as usize;
            // each record is 8 bytes: a count the input cannot hold fails before allocating
            if len > reader.bytes.len() / 8 {
                return Err(DecodeError::UnexpectedEnd.into());
            }
            let mut code = Vec::with_capacity(len);
            for _ in 0..len {
                let record = [reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?];
                code.push(decode_record(record)?);
            }
            functions.push(Function::new(params, results, locals, registers, code));
        }
        if !reader.bytes.is_empty() {
            return Err(DecodeError::TrailingBytes.into());
        }
        Ok(Self::from_parts(entry, functions)?)
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], DecodeError> {
        let (head, rest) = self
            .bytes
            .split_first_chunk::<N>()
            .ok_or(DecodeError::UnexpectedEnd)?;
        self.bytes = rest;
        Ok(*head)
    }

    fn u16(&mut self) -> Result<u16, DecodeError> {
        self.take().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, DecodeError> {
        self.take().map(u32::from_le_bytes)
    }
}
