use crate::{
    types::codec::{decode_section_bytes, decode_section_vec},
    CompilationConfig, CompilationError, ConstructorParams, HintType, InstructionSet, ModuleParser,
    Opcode,
};
use alloc::{sync::Arc, vec::Vec};
use bincode::{
    de::Decoder,
    enc::Encoder,
    error::{DecodeError, EncodeError},
    Decode, Encode,
};
use core::ops::Deref;

/// Represents a compiled rWasm module.
///
/// An `RwasmModule` encapsulates the executable code, static data, and element (function/table
/// reference) information needed for execution within the rWasm virtual machine.
///
/// It's compiled from Wasm
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Default, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RwasmModule {
    inner: Arc<RwasmModuleInner>,
}

fn _check() {
    fn assert_send_sync<T>() {}
    assert_send_sync::<RwasmModule>();
}

impl RwasmModule {
    pub fn new_or_empty(sink: &[u8]) -> (Self, usize) {
        if sink.is_empty() {
            (Self::empty(), 0)
        } else {
            Self::new(sink)
        }
    }

    pub fn compile(
        config: CompilationConfig,
        wasm_binary: &[u8],
    ) -> Result<(Self, ConstructorParams), CompilationError> {
        let mut parser = ModuleParser::new(config);
        parser.parse(wasm_binary)?;
        let result = parser.finalize(wasm_binary)?;
        Ok(result)
    }

    pub fn empty() -> Self {
        RwasmModuleInner::default().into()
    }

    /// Decodes one rWasm module from a trusted binary.
    ///
    /// # Panics
    ///
    /// Panics if the binary doesn't decode. This is deliberate fail-fast on API misuse: this
    /// entry point is for binaries this crate serialized itself, where a decode failure means the
    /// caller corrupted or mixed up the payload, and crashing loudly beats propagating a
    /// half-decoded module. For bytecode that should report encoding errors as `Result`, use
    /// [`RwasmModule::new_checked`].
    pub fn new(sink: &[u8]) -> (Self, usize) {
        Self::new_checked(sink).unwrap_or_else(|_| unreachable!("rwasm: malformed rwasm binary"))
    }

    /// Decodes one rWasm module and returns the number of bytes consumed.
    ///
    /// # Note
    ///
    /// "Checked" refers to the binary encoding only: this performs **no** structural validation of
    /// the decoded module. Branch targets, call targets, segment indices, and stack offsets are all
    /// taken at face value, so a module accepted here can still trap at any point during execution.
    pub fn new_checked(sink: &[u8]) -> Result<(Self, usize), DecodeError> {
        let (inner, bytes_read): (RwasmModuleInner, usize) =
            bincode::decode_from_slice(sink, bincode::config::legacy())?;
        Ok((inner.into(), bytes_read))
    }

    /// Decodes exactly one rWasm module and rejects trailing bytes.
    ///
    /// # Note
    ///
    /// Just like [`RwasmModule::new_checked`], this validates the encoding but not the structure
    /// of the decoded module.
    pub fn new_checked_exact(sink: &[u8]) -> Result<Self, DecodeError> {
        let (module, bytes_read) = Self::new_checked(sink)?;
        if bytes_read != sink.len() {
            return Err(DecodeError::Other("rwasm: trailing bytes after module"));
        }
        Ok(module)
    }

    /// Serializes the module to its binary encoding.
    ///
    /// # Panics
    ///
    /// Panics if encoding fails, which is unreachable for any constructible module: every field
    /// is a plain owned value with an infallible `bincode` encoding. Kept as a fail-fast guard so
    /// that if a future field ever breaks that property, it crashes loudly here instead of
    /// silently producing a truncated binary.
    pub fn serialize(&self) -> Vec<u8> {
        bincode::encode_to_vec(&*self.inner, bincode::config::legacy())
            .unwrap_or_else(|_| unreachable!("rwasm: failed to serialize module"))
    }

    pub fn hint_type(&self) -> HintType {
        HintType::from_ref(&self.hint_section)
    }
}

impl From<RwasmModuleInner> for RwasmModule {
    fn from(value: RwasmModuleInner) -> Self {
        Self {
            inner: Arc::new(value),
        }
    }
}

impl From<RwasmModule> for RwasmModuleInner {
    /// Copies the module only where another holds it too.
    fn from(module: RwasmModule) -> Self {
        Arc::unwrap_or_clone(module.inner)
    }
}

impl Deref for RwasmModule {
    type Target = RwasmModuleInner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Default, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct RwasmModuleInner {
    /// Which compiler output this is; it stays what it was when the module is encoded again.
    pub version: RwasmVersion,

    /// The main instruction set (bytecode) for this module that includes an entrypoint
    /// and all required functions.
    ///
    /// The source program counter-offset is always 0.
    pub code_section: InstructionSet,

    /// Linear read-only memory data initialized when the module is instantiated.
    pub data_section: Vec<u8>,

    /// Table initializers, function refs for the module's table section.
    pub elem_section: Vec<u32>,

    /// A hint section that stores original bytecode that used as a compiler input.
    /// It can be Wasm, EVM bytecode, or anything else.
    /// Use this section signature bytes to determine the type of the file,
    /// always fallback to EVM if it can't be extracted.
    pub hint_section: Vec<u8>,

    /// A program counter that points to the original bytecode offset, where the execution starts.
    /// But it ignores start and init sections.
    /// If you want to start with init (like the first function run, then use 0 offset, otherwise this PC).
    ///
    /// Note: For old binaries this is always 0.
    pub source_pc: u32,
}

/// Rwasm magic bytes 0xef52 (0x52 stands for 'R' in ASCII)
pub const RWASM_MAGIC_BYTE_0: u8 = 0xef;
pub const RWASM_MAGIC_BYTE_1: u8 = 0x52;

/// The version byte of the modules of all compilers up to 0.7.3.
pub const RWASM_VERSION_V1: u8 = 0x01;

/// The number of a compiler's output, the byte behind the magic of a module.
///
/// The same Wasm and configuration give the same bytes with the same number, in a build without `fpu`. A compiler that writes
/// anything else takes a new number, and every machine of a chain has to know a number before a
/// compiler of that chain writes it: to one that does not, the module is malformed.
///
/// `2` is the version byte of the register machine's modules (`crate::v2`), which are another format.
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Default, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
#[repr(u8)]
pub enum RwasmVersion {
    /// All compilers up to 0.7.3, whose outputs differ among themselves.
    V1 = RWASM_VERSION_V1,
    /// `StackCheck` counts the operand that `return_call_indirect` moves its arguments over.
    #[default]
    V3 = 3,
}

impl RwasmVersion {
    /// The version with this number, if this crate can run it.
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            RWASM_VERSION_V1 => Some(Self::V1),
            3 => Some(Self::V3),
            _ => None,
        }
    }
}

impl Encode for RwasmModuleInner {
    fn encode<E: Encoder>(&self, encoder: &mut E) -> Result<(), EncodeError> {
        Encode::encode(&RWASM_MAGIC_BYTE_0, encoder)?;
        Encode::encode(&RWASM_MAGIC_BYTE_1, encoder)?;
        Encode::encode(&(self.version as u8), encoder)?;
        Encode::encode(&self.code_section, encoder)?;
        Encode::encode(&self.data_section, encoder)?;
        Encode::encode(&self.elem_section, encoder)?;
        Encode::encode(&self.hint_section, encoder)?;
        Encode::encode(&self.source_pc, encoder)?;
        Ok(())
    }
}

impl<Context> Decode<Context> for RwasmModuleInner {
    fn decode<D: Decoder<Context = Context>>(decoder: &mut D) -> Result<Self, DecodeError> {
        let sig0: u8 = Decode::decode(decoder)?;
        let sig1: u8 = Decode::decode(decoder)?;
        if sig0 != RWASM_MAGIC_BYTE_0 || sig1 != RWASM_MAGIC_BYTE_1 {
            return Err(DecodeError::Other("rwasm: invalid magic bytes"));
        }
        let version: u8 = Decode::decode(decoder)?;
        let version = RwasmVersion::from_byte(version)
            .ok_or(DecodeError::Other("rwasm: not supported version"))?;
        let code_section: InstructionSet = Decode::decode(decoder)?;
        let data_section = decode_section_bytes(decoder)?;
        let elem_section: Vec<u32> = decode_section_vec(decoder)?;
        let wasm_section = decode_section_bytes(decoder)?;
        let source_pc: u32 = match Decode::decode(decoder) {
            Ok(source_pc) => source_pc,
            Err(DecodeError::UnexpectedEnd { additional }) => {
                if additional != size_of::<u32>() {
                    return Err(DecodeError::UnexpectedEnd { additional });
                }
                // This field is optional if it's not presented, then fallback to 0
                0
            }
            Err(err) => return Err(err),
        };
        Ok(Self {
            version,
            code_section,
            data_section,
            elem_section,
            hint_section: wasm_section,
            source_pc,
        })
    }
}

impl core::fmt::Display for RwasmModule {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        writeln!(f, "RwasmModule {{")?;
        let mut func_num = 0;
        writeln!(f, " .function_begin_{} (#{})", 0, func_num)?;
        for (pos, opcode) in self.code_section.iter().copied().enumerate() {
            if let Some(Opcode::SignatureCheck(_)) = self.code_section.get(pos) {
                writeln!(f, " .function_end\n")?;
                func_num += 1;
                writeln!(f, " .function_begin_{} (#{})", pos, func_num)?;
            }
            write!(f, "  {:04}: {}", pos, opcode)?;
            if pos == self.source_pc as usize {
                write!(f, "  <- SOURCE")?;
            }
            writeln!(f)?;
        }
        writeln!(f, " .function_end\n")?;
        writeln!(f, " .ro_data: {:x?},", self.data_section.as_slice())?;
        writeln!(f, " .ro_elem: {:?},", self.elem_section.as_slice())?;
        writeln!(f, " .source_pc: {:?},", self.source_pc)?;
        writeln!(f, "}}")?;
        Ok(())
    }
}

#[derive(Default)]
pub struct RwasmModuleBuilder {
    code_section: InstructionSet,
    data_section: Vec<u8>,
    elem_section: Vec<u32>,
    hint_section: Vec<u8>,
    source_pc: u32,
}

impl RwasmModuleBuilder {
    pub fn new(code_section: InstructionSet) -> Self {
        Self {
            code_section,
            ..Default::default()
        }
    }

    pub fn with_data_section(mut self, data: &[u8]) -> Self {
        self.data_section.extend_from_slice(data);
        self
    }

    pub fn with_elem_section(mut self, elem: &[u32]) -> Self {
        self.elem_section.extend_from_slice(elem);
        self
    }

    pub fn with_hint_section(mut self, hint: &[u8]) -> Self {
        self.hint_section = hint.to_vec();
        self
    }

    pub fn with_source_pc(mut self, source_pc: u32) -> Self {
        self.source_pc = source_pc;
        self
    }

    pub fn build(self) -> RwasmModule {
        RwasmModuleInner {
            version: RwasmVersion::default(),
            code_section: self.code_section,
            data_section: self.data_section,
            elem_section: self.elem_section,
            hint_section: self.hint_section,
            source_pc: self.source_pc,
        }
        .into()
    }
}

impl From<RwasmModuleBuilder> for RwasmModule {
    fn from(val: RwasmModuleBuilder) -> Self {
        val.build()
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        instruction_set, RwasmModule, RwasmModuleInner, RwasmVersion, RWASM_MAGIC_BYTE_0,
        RWASM_MAGIC_BYTE_1,
    };
    use bincode::error::DecodeError;
    use hex_literal::hex;

    fn test_module() -> RwasmModuleInner {
        RwasmModuleInner {
            code_section: instruction_set! {
                I32Const(100)
                I32Const(20)
                I32Add
                I32Const(3)
                I32Add
                Drop
            },
            data_section: Default::default(),
            elem_section: vec![],
            hint_section: vec![],
            source_pc: 0,
            ..Default::default()
        }
    }

    #[test]
    fn test_module_encoding() {
        let module = test_module();
        let encoded_module = bincode::encode_to_vec(&module, bincode::config::legacy()).unwrap();
        println!("{}", hex::encode(&encoded_module));
        let module2: RwasmModuleInner;
        (module2, _) =
            bincode::decode_from_slice(&encoded_module, bincode::config::legacy()).unwrap();
        assert_eq!(module, module2);
        assert_eq!(encoded_module, RwasmModule::from(module2).serialize());
    }

    /// A chain keeps contracts of older compilers, whose hash is over these very bytes.
    #[test]
    fn a_module_keeps_its_version_and_unknown_ones_are_refused() {
        let known = [RwasmVersion::V1, RwasmVersion::V3];
        let mut bytes = RwasmModule::from(test_module()).serialize();
        for number in 0..=u8::MAX {
            bytes[2] = number;
            let version = known.into_iter().find(|version| *version as u8 == number);
            match RwasmModule::new_checked_exact(&bytes) {
                Ok(module) => {
                    assert_eq!(Some(module.version), version);
                    assert_eq!(module.serialize(), bytes);
                }
                Err(error) => assert!(version.is_none(), "{number}: {error}"),
            }
        }
    }

    #[test]
    fn test_decode_module_wo_source_pc() {
        const LEGACY_MODULE: &[u8] = &hex!("ef52010600000000000000150000006400000015000000140000003e00000015000000030000003e000000160000000000000000000000050000000000000005000000060000000700000008000000090000000000000000000000");
        let module2: RwasmModuleInner;
        (module2, _) =
            bincode::decode_from_slice(LEGACY_MODULE, bincode::config::legacy()).unwrap();
        assert_eq!(module2.source_pc, 0);
    }

    #[test]
    fn test_decode_rejects_partial_source_pc() {
        let module = test_module();
        let encoded_module = bincode::encode_to_vec(&module, bincode::config::legacy()).unwrap();
        for missing in 1..size_of::<u32>() {
            let truncated_len = encoded_module.len() - missing;
            let err = bincode::decode_from_slice::<RwasmModuleInner, _>(
                &encoded_module[..truncated_len],
                bincode::config::legacy(),
            )
            .expect_err("partial source_pc must be rejected");
            assert!(
                matches!(err, DecodeError::UnexpectedEnd { .. }),
                "expected UnexpectedEnd for missing {missing} bytes, got {err:?}"
            );
        }
    }

    #[test]
    fn test_decode_exact_rejects_trailing_garbage() {
        let module = test_module();
        let mut encoded_module =
            bincode::encode_to_vec(&module, bincode::config::legacy()).unwrap();
        encoded_module.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);

        let (_, bytes_read) = RwasmModule::new_checked(&encoded_module)
            .expect("streaming decode returns consumed length");
        assert_eq!(bytes_read, encoded_module.len() - 4);

        let err = RwasmModule::new_checked_exact(&encoded_module)
            .expect_err("exact decode must reject trailing bytes");
        assert!(matches!(err, DecodeError::Other(_)));
    }

    /// Every section length is attacker-controlled, so a truncated header must be rejected without
    /// allocating the announced capacity. Before the fix these inputs panicked with
    /// `capacity overflow`, or aborted through `handle_alloc_error` for large non-overflowing
    /// lengths.
    #[test]
    fn test_decode_rejects_oversized_section_lengths() {
        // Number of empty sections preceding the one under test, in encoding order:
        // code, data, elem, hint.
        for preceding_sections in 0..4 {
            for bogus_length in [u64::MAX, 1u64 << 40] {
                let mut sink = vec![
                    RWASM_MAGIC_BYTE_0,
                    RWASM_MAGIC_BYTE_1,
                    RwasmVersion::V1 as u8,
                ];
                for _ in 0..preceding_sections {
                    sink.extend_from_slice(&0u64.to_le_bytes());
                }
                sink.extend_from_slice(&bogus_length.to_le_bytes());

                let err = RwasmModule::new_checked(&sink)
                    .expect_err("section length larger than the remaining input must be rejected");
                assert!(
                    matches!(
                        err,
                        DecodeError::UnexpectedEnd { .. } | DecodeError::OutsideUsizeRange(_)
                    ),
                    "unexpected error for section {preceding_sections} \
                     with length {bogus_length}: {err:?}"
                );
            }
        }
    }

    /// A section length that fits the input must still decode, so the bound above cannot be a
    /// blanket size limit.
    #[test]
    fn test_decode_accepts_large_hint_section() {
        let mut module = test_module();
        module.hint_section = vec![0xab; 512 * 1024];
        let encoded_module = bincode::encode_to_vec(&module, bincode::config::legacy()).unwrap();
        let (decoded, _): (RwasmModuleInner, usize) =
            bincode::decode_from_slice(&encoded_module, bincode::config::legacy()).unwrap();
        assert_eq!(module, decoded);
    }

    #[test]
    fn test_endianness() {
        let module = vec![1, 2, 3];
        let encoded_module = bincode::encode_to_vec(&module, bincode::config::legacy()).unwrap();
        println!("{:?}", encoded_module);
        let slc = unsafe {
            core::slice::from_raw_parts(encoded_module.as_ptr().offset(8) as *const u32, 3)
        };
        println!("{:?}", slc);
    }
}
