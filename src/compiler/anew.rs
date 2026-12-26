//! A stored module held against what this compiler makes of the Wasm in it, and the form in which the
//! VM runs what the compiler made.
use super::snippets::SnippetCall;
use crate::{
    CompilationConfig, CompilationError, ModuleParser, Opcode, RwasmModule, RwasmModuleInner,
    RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1, RWASM_VERSION_V1,
};
use alloc::vec::Vec;
use bincode::{config, enc::write::Writer, error::EncodeError};

/// What is known of a module that this process has not compiled.
#[derive(Clone, Copy, Debug)]
pub enum Stored<'a> {
    /// The bytes that hold the module and nothing else.
    Bytes(&'a [u8]),
    /// The module that the bytes decoded to.
    Module(&'a RwasmModule),
}

/// The module that this compiler makes of the Wasm in `stored` with the first of `configs` that gives
/// `stored`, ready to run. None where no configuration does.
///
/// Nothing in `stored` is relied on: what comes back is the compiler's own.
pub fn compiled_anew(
    stored: Stored<'_>,
    configs: impl IntoIterator<Item = CompilationConfig>,
) -> Option<RwasmModule> {
    let wasm = match stored {
        Stored::Bytes(bytes) => wasm_of(bytes)?,
        Stored::Module(module) => &module.hint_section,
    };
    configs.into_iter().find_map(|config| {
        let mut parser = ModuleParser::new(config);
        parser.parse(wasm).ok()?;
        let compiled = Compiled::from_parser(parser, wasm).ok()?;
        compiled.is(stored).then(|| compiled.into_direct())
    })
}

/// A module as the compiler has made it.
pub(crate) struct Compiled {
    module: RwasmModuleInner,
    /// The places in the code where an operator became the call of a helper.
    calls: Vec<SnippetCall>,
}

impl Compiled {
    pub(crate) fn from_parser(parser: ModuleParser, wasm: &[u8]) -> Result<Self, CompilationError> {
        let (module, _, calls) = parser.assemble(wasm)?;
        Ok(Self { module, calls })
    }

    #[cfg(test)]
    pub(crate) fn new(module: RwasmModuleInner, calls: Vec<SnippetCall>) -> Self {
        Self { module, calls }
    }

    fn is(&self, stored: Stored<'_>) -> bool {
        match stored {
            Stored::Module(module) => **module == self.module,
            Stored::Bytes(bytes) => {
                let mut held = Held {
                    rest: bytes,
                    is_same: true,
                };
                let encoded =
                    bincode::encode_into_writer(&self.module, &mut held, config::legacy());
                encoded.is_ok() && held.is_same && held.rest.is_empty()
            }
        }
    }

    /// The module with each call of a helper and each common run as one operation. The helpers stay,
    /// for the operations that find no room for them.
    pub(crate) fn into_direct(mut self) -> RwasmModule {
        for SnippetCall { snippet, loc } in self.calls {
            let place = &mut self.module.code_section[loc as usize];
            let Opcode::CallInternal(helper) = *place else {
                unreachable!("the translator calls a helper at {loc}, not {place:?}");
            };
            *place = snippet.direct(helper);
        }
        #[cfg(not(feature = "memory-pool"))]
        super::fuse::fuse(&mut self.module.code_section.instr);
        self.module.into()
    }
}

/// The bytes that an encoding is held against as it is made. A difference is noted and is no error of
/// the write: an error to make and to drop would cost a proof more for each operation than the
/// comparison does.
struct Held<'a> {
    /// What the encoding has still to give.
    rest: &'a [u8],
    is_same: bool,
}

impl Writer for &mut Held<'_> {
    #[inline(always)]
    fn write(&mut self, bytes: &[u8]) -> Result<(), EncodeError> {
        match self.rest.split_at_checked(bytes.len()) {
            Some((own, behind)) if own == bytes => self.rest = behind,
            _ => self.is_same = false,
        }
        Ok(())
    }
}

/// The Wasm in an encoded module, found by the lengths of what stands before it. The operations are not
/// decoded, so this alone does not say that the bytes are a module.
fn wasm_of(bytes: &[u8]) -> Option<&[u8]> {
    const MAGIC: [u8; 3] = [RWASM_MAGIC_BYTE_0, RWASM_MAGIC_BYTE_1, RWASM_VERSION_V1];
    let mut rest = bytes.strip_prefix(&MAGIC)?;
    let lengths = operand_lengths();
    for _ in 0..take_length(&mut rest)? {
        let (code, behind) = rest.split_first_chunk()?;
        let operands = *lengths.get(u32::from_le_bytes(*code) as usize)?;
        rest = behind.get(operands..)?;
    }
    let data = take_length(&mut rest)?;
    rest = rest.get(data..)?;
    let elements = take_length(&mut rest)?;
    rest = rest.get(elements.checked_mul(size_of::<u32>())?..)?;
    let wasm = take_length(&mut rest)?;
    rest.get(..wasm)
}

fn take_length(rest: &mut &[u8]) -> Option<usize> {
    let (length, behind) = rest.split_first_chunk()?;
    *rest = behind;
    u64::from_le_bytes(*length).try_into().ok()
}

/// The number of bytes behind the code of each operation that a module without floats may hold.
fn operand_lengths() -> Vec<usize> {
    let decoded = (0u32..).map_while(|code| {
        let mut bytes = [0; 16];
        bytes[..4].copy_from_slice(&code.to_le_bytes());
        bincode::decode_from_slice::<Opcode, _>(&bytes, config::legacy()).ok()
    });
    decoded.map(|(_, read)| read - 4).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    /// Has all sections, a call of a helper of each shape, and a table of branches. It names nothing:
    /// with another name it is another module, and no false one.
    const WASM: &str = r#"(module
        (memory 1) (table 3 funcref) (elem (i32.const 0) 0 1)
        (data (i32.const 8) "\00asm\01\00\00\00\09")
        (func (param i64 i64) (result i64) local.get 0 local.get 1 i64.div_s)
        (func (param i32) (result i32)
            (block (block (block local.get 0 br_table 0 1 2) unreachable) unreachable)
            i64.const 5 i64.const 3000000000000 i64.lt_u)
        (func (export "main")
            i64.const 7 i64.const -2 call 0 i64.const 3 i64.mul drop
            i32.const 0 i32.const 8 i32.const 4 memory.copy))"#;

    fn configs() -> [CompilationConfig; 2] {
        let config = CompilationConfig::default().with_entrypoint_name("main".into());
        [config.clone(), config.with_consume_fuel(false)]
    }

    fn stored(config: CompilationConfig) -> RwasmModule {
        let wasm = wat::parse_str(WASM).unwrap();
        RwasmModule::compile(config, &wasm).unwrap().0
    }

    fn direct_operations(module: &RwasmModule) -> usize {
        let is_direct = |op: &&Opcode| (2000..2022).contains(&op.code());
        module.code_section.iter().filter(is_direct).count()
    }

    #[test]
    fn a_module_of_any_of_the_configurations_is_made_anew() {
        for config in configs() {
            let module = stored(config);
            let bytes = module.serialize();
            assert_eq!(wasm_of(&bytes), Some(&module.hint_section[..]));
            for stored in [Stored::Bytes(&bytes), Stored::Module(&module)] {
                let anew = compiled_anew(stored, configs()).unwrap();
                assert_eq!(direct_operations(&anew), 3);
                // but for those three and the runs it is the stored one
                let mut inner = RwasmModuleInner::clone(&anew);
                for (own, stored) in inner
                    .code_section
                    .iter_mut()
                    .zip(module.code_section.iter())
                {
                    #[cfg(not(feature = "memory-pool"))]
                    {
                        *own = own.unfused();
                    }
                    if own != stored {
                        assert!(matches!(stored, Opcode::CallInternal(_)), "{stored:?}");
                        *own = *stored;
                    }
                }
                assert_eq!(inner, *module);
            }
        }
    }

    #[test]
    fn other_bytes_are_refused_wherever_they_differ() {
        for config in configs() {
            let bytes = stored(config).serialize();
            let anew = |bytes: &[u8]| compiled_anew(Stored::Bytes(bytes), configs());
            let changed = |at: usize| {
                let mut bytes = bytes.clone();
                bytes[at] ^= 1;
                bytes
            };
            let passed: Vec<_> = (0..bytes.len())
                .filter(|&at| anew(&changed(at)).is_some())
                .collect();
            assert_eq!(passed, vec![0; 0]);
            // no optional end, and nothing behind it
            assert!(anew(&bytes[..bytes.len() - 4]).is_none());
            assert!(anew(&[&bytes[..], &[0]].concat()).is_none());
        }
        let config = CompilationConfig::default()
            .with_entrypoint_name("main".into())
            .with_code_snippets(false);
        let other = stored(config);
        assert!(compiled_anew(Stored::Module(&other), configs()).is_none());
    }

    #[test]
    fn a_hostile_length_is_no_module() {
        let bytes = stored(configs()[0].clone()).serialize();
        for length in [u64::MAX, u64::from(u32::MAX), 1 << 32] {
            let mut bytes = bytes.clone();
            bytes[3..11].copy_from_slice(&length.to_le_bytes());
            assert_eq!(wasm_of(&bytes), None);
        }
        let empty = RwasmModule::empty().serialize();
        // the lengths of the code, the data, the elements and the Wasm
        for at in [3, 11, 19, 27] {
            let mut bytes = empty.clone();
            bytes[at..at + 8].copy_from_slice(&(u64::MAX / 4 + 1).to_le_bytes());
            assert_eq!(wasm_of(&bytes), None, "{at}");
        }
    }

    /// The codes of the operations that stand in a module only while it runs begin at 2000. None of
    /// them is read, none that the compiler puts into a module is written, and so no module with one.
    #[test]
    fn an_operation_of_a_running_module_has_no_encoding() {
        for code in 2000..2100u32 {
            let bytes = [code.to_le_bytes(), [1, 0, 0, 0]].concat();
            let decoded = bincode::decode_from_slice::<Opcode, _>(&bytes, config::legacy());
            assert!(decoded.is_err(), "{code} is read as {decoded:?}");
        }
        let in_memory = crate::compiler::snippets::Snippet::ALL[..22]
            .iter()
            .map(|snippet| snippet.direct(7));
        #[cfg(not(feature = "memory-pool"))]
        let in_memory = in_memory.chain(
            crate::compiler::fuse::tests::runs()
                .into_iter()
                .map(|(fused, _)| fused),
        );
        for operation in in_memory {
            assert!(operation.code() >= 2000, "{operation:?}");
            let encoded = bincode::encode_to_vec(operation, config::legacy());
            assert!(encoded.is_err(), "{operation:?} is written as {encoded:?}");
        }
        for config in configs() {
            let ready = compiled_anew(Stored::Module(&stored(config)), configs()).unwrap();
            assert!(bincode::encode_to_vec(&*ready, config::legacy()).is_err());
        }
        // 94 operations without floats, whose codes have no gap
        assert_eq!(operand_lengths().len(), 94);
    }
}
