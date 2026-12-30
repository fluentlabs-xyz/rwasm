//! The v2 wire format, every integer little-endian:
//!
//! - `ef 52` (the rWasm magic), version `02`, one byte for the metering: `00` for none, `01`, or
//!   `02` where bulk operations pay for their size; one byte: `00` for a module that can be
//!   instantiated, `01` or `02` for one that traps then with `MemoryOutOfBounds` or
//!   `TableOutOfBounds`;
//! - `u32` entry count and a `u32` function index per entry, `ffffffff` for one it does not have;
//! - `u32` signature count; per signature `u16` param and result counts, then one byte per type,
//!   params first: `7f` for i32, `7e` for i64, `7d` for f32, `7c` for f64, `70` for a reference to
//!   a function, `6f` for one to something of the host;
//! - `u32` import count; per import the `u32` id of the host function, its `u16` signature index,
//!   the `u32` charge for its params and its schedule, one byte and the fields after it: `00` for
//!   none, `01` and the `u32` cost, `02` and the `u16` param, `u32` word cost and base, `03` and
//!   the `u16` param, `u32` word cost, divisor and rate;
//! - `u32` function count; per function `u16` signature index, locals and registers and a `u32`
//!   instruction count;
//! - `u32` initial pages and page limit, `u32` data segment count; per segment `u32` offset,
//!   `u32` length and the bytes;
//! - `u32` global cell count and a `u32` per cell;
//! - `u32` table count; per table its `u32` limit, a `u32` entry count and a `u32` reference per
//!   entry;
//! - `u32` element segment count; per segment its `u32` declared length, a `u32` count and that
//!   many `u32` references; the data segments that code names likewise, with bytes;
//! - zeros, none to three, up to a multiple of four bytes from the start of the module;
//! - the code of the functions, one behind the other, 8 bytes an instruction: its `u16` opcode and
//!   three `u16` fields, the last two of which can be one `u32`; [`Instruction`] says what they
//!   are. A register is its distance in bytes from the start of the frame, and an unused field is
//!   zero;
//! - the `u32` length of the Wasm that the module was made of, zero where it is left out, and its
//!   bytes.
//!
//! A module has one encoding: the decoder takes no bytes but those that the encoder writes for what
//! they decode to.
//!
//! The version names the output of the compiler. A compiler whose modules differ for the same Wasm
//! takes the next number, `04` first: `01` and `03` are modules of the stack form.

use super::{
    check::{Code, Context},
    check_memory, check_types, tables, Body, DataSegment, Function, Import, Memory, Module, Parts,
    Segment, Signature, Table,
};
#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
use crate::v2::executor::apart::Carried;
use crate::{
    v2::{CheckError, DecodeError, Error, FunctionRule, HostSchedule, Metering, WasmType},
    TrapCode, RWASM_MAGIC_BYTES,
};
use alloc::vec::Vec;

/// The version byte of a module. Versions 1 and 3 are those of the stack form, which rWasm had before
/// and which nothing here reads.
pub const RWASM_VERSION_V2: u8 = 0x02;

/// The version bytes of the stack form.
const STACK_FORM: [u8; 2] = [0x01, 0x03];

/// The bytes of an instruction.
const RECORD_BYTES: usize = 8;

/// The code starts at a multiple of this from the start of the module.
const CODE_ALIGNMENT: usize = 4;

const METERING_OFF: u8 = 0;
const METERING_OPERATORS: u8 = 1;
const METERING_BULK: u8 = 2;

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

/// What the encoding has of a function beside its code.
pub(super) struct Head {
    pub(super) signature: u16,
    pub(super) locals: u16,
    pub(super) registers: u16,
    /// The number of its instructions.
    pub(super) len: u32,
}

/// What the encoding has of a module behind its code: the lists before it and the heads of its
/// functions.
struct Lists {
    parts: Parts<Head>,
    /// The code of all functions.
    code: Vec<u32>,
    /// The number of bytes of the encoding.
    len: usize,
}

/// Writes a module of these `parts`, whose functions have these heads and the code in `words`.
pub(super) fn write<F>(parts: &Parts<F>, head: impl Fn(&F) -> Head, words: &[u32]) -> Vec<u8> {
    let mut writer = Writer { bytes: Vec::new() };
    writer
        .bytes
        .extend_from_slice(&[RWASM_MAGIC_BYTES[0], RWASM_MAGIC_BYTES[1], RWASM_VERSION_V2]);
    writer.bytes.push(match parts.metering {
        Metering::Off => METERING_OFF,
        Metering::Operators => METERING_OPERATORS,
        Metering::OperatorsAndBulk => METERING_BULK,
    });
    writer.bytes.push(match parts.instantiation_trap {
        None => INSTANTIATES,
        Some(TrapCode::TableOutOfBounds) => TABLE_TRAP,
        // neither the compiler nor the decoder has a third
        Some(_) => MEMORY_TRAP,
    });
    writer.count(parts.entries.len());
    for entry in &parts.entries {
        writer.u32(entry.unwrap_or(NO_ENTRY));
    }
    writer.count(parts.signatures.len());
    for Signature {
        params, results, ..
    } in &parts.signatures
    {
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
    writer.count(parts.imports.len());
    for import in &parts.imports {
        writer.u32(import.id);
        writer.u16(import.signature);
        writer.u32(import.params_cost);
        writer.schedule(import.schedule);
    }
    writer.count(parts.functions.len());
    for function in &parts.functions {
        let head = head(function);
        writer.u16(head.signature);
        writer.u16(head.locals);
        writer.u16(head.registers);
        writer.u32(head.len);
    }
    writer.u32(parts.memory.initial_pages);
    writer.u32(parts.memory.page_limit);
    writer.count(parts.memory.data.len());
    for DataSegment { offset, bytes } in &parts.memory.data {
        writer.u32(*offset);
        writer.bytes(bytes);
    }
    writer.words(&parts.globals);
    writer.count(parts.tables.len());
    for Table { entries, limit } in &parts.tables {
        writer.u32(*limit);
        writer.words(entries);
    }
    writer.count(parts.element_segments.len());
    for Segment { declared, items } in &parts.element_segments {
        writer.u32(*declared);
        writer.words(items);
    }
    writer.count(parts.data_segments.len());
    for Segment { declared, items } in &parts.data_segments {
        writer.u32(*declared);
        writer.bytes(items);
    }
    let code = writer.bytes.len().next_multiple_of(CODE_ALIGNMENT);
    writer.bytes.resize(code + size_of_val(words), 0);
    write_words(&mut writer.bytes[code..], words);
    writer.bytes(&parts.source);
    writer.bytes
}

impl Parts {
    /// Writes the module of these parts, whether or not it passes the module check.
    ///
    /// # Errors
    ///
    /// An instruction names a register whose distance does not fit its field.
    pub(crate) fn encode(&self) -> Result<Vec<u8>, CheckError> {
        Ok(self.encode_words(&self.words()?))
    }

    /// The code of all functions as the module has it.
    pub(crate) fn words(&self) -> Result<Vec<u32>, CheckError> {
        let instructions: usize = self.functions.iter().map(|body| body.code.len()).sum();
        let mut words = Vec::with_capacity(instructions);
        for (function, body) in (0u32..).zip(&self.functions) {
            for (pc, instruction) in body.code.iter().enumerate() {
                let placed = instruction.placed().map_err(|reg| {
                    let rule = FunctionRule::RegisterOutOfRange { pc, reg };
                    CheckError::Function { function, rule }
                })?;
                words.push(placed.record());
            }
        }
        Ok(words.into_flattened())
    }

    /// As [`Self::encode`], with the code of the functions in `words`.
    pub(crate) fn encode_words(&self, words: &[u32]) -> Vec<u8> {
        let head = |body: &Body| Head {
            signature: body.signature,
            locals: body.locals,
            registers: body.registers,
            // the compiler's limit is a `u32`
            len: body.code.len() as u32,
        };
        write(self, head, words)
    }
}

impl Module {
    /// Encodes the module in the v2 wire format.
    pub fn encode(&self) -> Vec<u8> {
        let head = |function: &Function| Head {
            signature: function.signature,
            locals: function.locals,
            registers: function.registers,
            len: function.len,
        };
        write(&self.parts, head, self.code.words())
    }

    /// Decodes a module from the v2 wire format and runs the module check on it.
    ///
    /// # Errors
    ///
    /// [`Error::Decode`] for a wrong magic or version, missing or trailing bytes, an unknown value
    /// type, metering, instantiation or schedule, or bytes other than zero before the code;
    /// [`Error::Check`] for a module that decodes but fails the module check.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (module, len) = Self::decode_prefix(bytes)?;
        if len != bytes.len() {
            return Err(DecodeError::TrailingBytes.into());
        }
        Ok(module)
    }

    /// Decodes the module that `bytes` begin with, as [`Self::decode`] does, and gives the number
    /// of its bytes: a deployment has the params of the constructor behind it.
    ///
    /// # Errors
    ///
    /// Those of [`Self::decode`] but for trailing bytes.
    pub fn decode_prefix(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let Lists { parts, code, len } = Lists::read(bytes)?;
        let Parts {
            metering,
            entries,
            signatures,
            imports,
            functions: heads,
            memory,
            globals,
            tables,
            element_segments,
            data_segments,
            instantiation_trap,
            source,
        } = parts;
        check_types(metering, &signatures, &imports)?;
        let functions = functions(&heads, &signatures)?;
        let missing = |&entry: &u32| entry as usize >= functions.len();
        if let Some(entry) = entries.iter().flatten().copied().find(missing) {
            return Err(CheckError::EntryOutOfRange {
                entry,
                functions: functions.len(),
            }
            .into());
        }
        check_memory(&memory)?;
        let callees = imports.len() + functions.len();
        tables::check(&tables, &element_segments, &data_segments, callees)?;
        let context = Context {
            metering,
            signatures: &signatures,
            imports: &imports,
            functions: &functions,
            globals: globals.len(),
            tables: tables.len(),
            element_segments: element_segments.len(),
            data_segments: data_segments.len(),
        };
        let code = Code::checked(code, &functions, &context)?;
        let module = Self {
            parts: Parts {
                metering,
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
                source,
            },
            code,
            #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
            machine: None,
        };
        Ok((module, len))
    }

    /// Encodes the module as [`Self::encode`] does, but as one without functions and without its
    /// Wasm: for a machine that has its code.
    pub fn encode_head(&self) -> Vec<u8> {
        let parts = Parts::<Function> {
            functions: Vec::new(),
            source: Vec::new(),
            ..self.parts.clone()
        };
        write(&parts, |_| unreachable!("there is no function"), &[])
    }

    /// See [`Self::for_machine`].
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    pub(super) fn decode_head(
        bytes: &[u8],
        machine: Carried,
    ) -> Result<(Self, usize), DecodeError> {
        let Lists { parts, len, .. } = Lists::read(bytes)?;
        let Parts {
            metering,
            entries,
            signatures,
            imports,
            functions: _,
            memory,
            globals,
            tables,
            element_segments,
            data_segments,
            instantiation_trap,
            source: _,
        } = parts;
        let module = Self {
            parts: Parts {
                metering,
                entries,
                signatures,
                imports,
                functions: Vec::new(),
                memory,
                globals,
                tables,
                element_segments,
                data_segments,
                instantiation_trap,
                source: Vec::new(),
            },
            code: Code::none(),
            machine: Some(machine),
        };
        Ok((module, len))
    }
}

impl Lists {
    /// Reads the module that `bytes` begin with, and checks nothing but its form.
    fn read(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader { bytes };
        if reader.take::<2>()? != RWASM_MAGIC_BYTES {
            return Err(DecodeError::MagicMismatch);
        }
        let [version] = reader.take::<1>()?;
        if STACK_FORM.contains(&version) {
            return Err(DecodeError::StackForm(version));
        }
        if version != RWASM_VERSION_V2 {
            return Err(DecodeError::UnsupportedVersion(version));
        }
        let metering = match reader.take()? {
            [METERING_OFF] => Metering::Off,
            [METERING_OPERATORS] => Metering::Operators,
            [METERING_BULK] => Metering::OperatorsAndBulk,
            [byte] => return Err(DecodeError::UnknownMetering(byte)),
        };
        let instantiation_trap = match reader.take()? {
            [INSTANTIATES] => None,
            [MEMORY_TRAP] => Some(TrapCode::MemoryOutOfBounds),
            [TABLE_TRAP] => Some(TrapCode::TableOutOfBounds),
            [byte] => return Err(DecodeError::UnknownInstantiation(byte)),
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
        let imports = reader.list(11, |reader| {
            Ok(Import {
                id: reader.u32()?,
                signature: reader.u16()?,
                params_cost: reader.u32()?,
                schedule: reader.schedule()?,
            })
        })?;
        let functions = reader.list(10, |reader| {
            Ok(Head {
                signature: reader.u16()?,
                locals: reader.u16()?,
                registers: reader.u16()?,
                len: reader.u32()?,
            })
        })?;
        let memory = Memory {
            initial_pages: reader.u32()?,
            page_limit: reader.u32()?,
            data: reader.list(8, |reader| {
                Ok(DataSegment {
                    offset: reader.u32()?,
                    bytes: reader.bytes()?.to_vec(),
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
                items: reader.bytes()?.to_vec(),
            })
        })?;
        let read = bytes.len() - reader.bytes.len();
        let padding = reader.split(read.next_multiple_of(CODE_ALIGNMENT) - read)?;
        if padding.iter().any(|&byte| byte != 0) {
            return Err(DecodeError::NonzeroPadding);
        }
        // there are fewer functions than bytes, so the sum of their `u32` lengths fits
        let instructions: u64 = functions.iter().map(|head| u64::from(head.len)).sum();
        if instructions > (reader.bytes.len() / RECORD_BYTES) as u64 {
            return Err(DecodeError::UnexpectedEnd);
        }
        let code = copy_words(reader.split(instructions as usize * RECORD_BYTES)?);
        let source = reader.bytes()?.to_vec();
        let len = bytes.len() - reader.bytes.len();
        Ok(Self {
            parts: Parts {
                metering,
                entries,
                signatures,
                imports,
                functions,
                memory: memory.into(),
                globals,
                tables,
                element_segments,
                data_segments,
                instantiation_trap,
                source,
            },
            code,
            len,
        })
    }
}

/// The functions with these heads, whose code follows each other in this order.
fn functions(heads: &[Head], signatures: &[Signature]) -> Result<Vec<Function>, CheckError> {
    let mut functions = Vec::with_capacity(heads.len());
    let mut start = 0;
    for (function, head) in (0u32..).zip(heads) {
        let signature = head.signature;
        let rule = FunctionRule::SignatureOutOfRange { signature };
        let types = signatures
            .get(usize::from(signature))
            .ok_or(CheckError::Function { function, rule })?;
        functions.push(Function {
            signature,
            // `check_types` bounds the words of a signature
            params: types.param_words() as u16,
            results: types.result_words() as u16,
            locals: head.locals,
            registers: head.registers,
            start,
            len: head.len,
        });
        // the whole code is in memory, 8 bytes an instruction
        start += head.len as usize;
    }
    Ok(functions)
}

/// The words of `bytes`, whose length is a multiple of eight, wherever they lie.
fn copy_words(bytes: &[u8]) -> Vec<u32> {
    let count = bytes.len() / size_of::<u32>();
    let mut words = Vec::<u32>::with_capacity(count);
    // SAFETY: the new allocation holds `count` words and overlaps nothing. `count` words are no
    // more bytes than `bytes` has, every value of those is one of a word, and v2 is built for
    // little-endian machines alone, so the words are those that the encoder wrote.
    unsafe {
        let to = words.as_mut_ptr().cast::<u8>();
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), to, count * size_of::<u32>());
        words.set_len(count);
    }
    words
}

/// Writes `words` over `bytes`, which are as many. The compiler makes one copy of the loop, as long
/// as nothing else happens in it.
fn write_words(bytes: &mut [u8], words: &[u32]) {
    let (places, _) = bytes.as_chunks_mut();
    for (place, word) in places.iter_mut().zip(words) {
        *place = word.to_le_bytes();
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

    /// A `u32` count and that many bytes.
    fn bytes(&mut self, bytes: &[u8]) {
        self.count(bytes.len());
        self.bytes.extend_from_slice(bytes);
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

    /// The next `len` bytes.
    fn split(&mut self, len: usize) -> Result<&'a [u8], DecodeError> {
        let (head, rest) = self
            .bytes
            .split_at_checked(len)
            .ok_or(DecodeError::UnexpectedEnd)?;
        self.bytes = rest;
        Ok(head)
    }

    /// A `u32` count and that many bytes.
    fn bytes(&mut self) -> Result<&'a [u8], DecodeError> {
        let len = self.u32()? as usize;
        self.split(len)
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
