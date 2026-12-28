//! Codegen identity: what tells apart two configs that compile one Wasm module differently.

use crate::{CompilationConfig, ImportLinker, ImportName};
use rwasm_fuel_policy::SyscallFuelParams;
use tiny_keccak::{Hasher, Keccak};
use wasmparser::ValType;

/// Domain separator for the codegen identity hash; it changes with the layout of the preimage.
const CODEGEN_IDENTITY_DOMAIN: &[u8] = b"rwasm.codegen-identity.v2";

impl CompilationConfig {
    /// Returns a 32-byte fingerprint of this config, its limits included, so that a module cached
    /// for one config never gets past a stricter one.
    ///
    /// Equal identities describe the same settings for a given compiler revision, which is not
    /// hashed.
    pub fn codegen_identity(&self) -> [u8; 32] {
        let mut hasher = IdentityHasher::new();

        hasher.bytes(CODEGEN_IDENTITY_DOMAIN);
        hasher.opt(self.import_linker.as_deref(), IdentityHasher::import_linker);
        hasher.bool(self.consume_fuel);
        hasher.bool(self.builtins_consume_fuel);
        hasher.u32(self.max_allowed_memory_pages);
        hasher.u32(self.max_code_len);

        hasher.finalize()
    }
}

/// Keccak-256 over a length-prefixed preimage.
///
/// Every variable-length element is written with its length first, so no two distinct configs can
/// serialize into the same byte stream.
struct IdentityHasher {
    keccak: Keccak,
}

impl IdentityHasher {
    fn new() -> Self {
        Self {
            keccak: Keccak::v256(),
        }
    }

    fn finalize(self) -> [u8; 32] {
        let mut output = [0u8; 32];
        self.keccak.finalize(&mut output);
        output
    }

    fn u8(&mut self, value: u8) {
        self.keccak.update(&[value]);
    }

    fn u32(&mut self, value: u32) {
        self.keccak.update(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.keccak.update(&value.to_le_bytes());
    }

    fn bool(&mut self, value: bool) {
        self.u8(value as u8);
    }

    fn bytes(&mut self, value: &[u8]) {
        self.u64(value.len() as u64);
        self.keccak.update(value);
    }

    /// Hashes an optional value as a presence tag followed by the value itself.
    fn opt<T>(&mut self, value: Option<T>, hash_value: impl FnOnce(&mut Self, T)) {
        match value {
            Some(value) => {
                self.u8(1);
                hash_value(self, value);
            }
            None => self.u8(0),
        }
    }

    fn val_types(&mut self, val_types: &[ValType]) {
        self.u64(val_types.len() as u64);
        for val_type in val_types {
            self.u8(match *val_type {
                ValType::I32 => 0,
                ValType::I64 => 1,
                ValType::F32 => 2,
                ValType::F64 => 3,
                ValType::V128 => 4,
                ValType::FUNCREF => 5,
                ValType::EXTERNREF => 6,
                // no other reference type reaches a linker signature; hashed apart so the
                // match stays total
                ValType::Ref(_) => 7,
            });
        }
    }

    /// Entries are hashed in sorted import-name order because the linker itself is backed by a
    /// hash map, whose iteration order is not stable across runs.
    fn import_linker(&mut self, import_linker: &ImportLinker) {
        let symbols = import_linker.find_symbols();
        self.u64(symbols.len() as u64);
        for import_name in symbols.iter() {
            self.import_name(import_name);
            let entity = import_linker
                .resolve_by_import_name(import_name)
                .unwrap_or_else(|| unreachable!("rwasm: import linker symbol without an entity"));
            self.u32(entity.sys_func_idx);
            self.val_types(entity.params);
            self.val_types(entity.result);
            self.syscall_fuel_params(&entity.syscall_fuel_param);
        }
    }

    fn import_name(&mut self, import_name: &ImportName) {
        self.bytes(import_name.module().as_bytes());
        self.bytes(import_name.name().as_bytes());
    }

    fn syscall_fuel_params(&mut self, params: &SyscallFuelParams) {
        match params {
            SyscallFuelParams::None => self.u8(0),
            SyscallFuelParams::Const(fuel) => {
                self.u8(1);
                self.u64(*fuel);
            }
            SyscallFuelParams::LinearFuel(params) => {
                self.u8(2);
                self.u32(params.base_fuel);
                self.u32(params.param_index);
                self.u32(params.word_cost);
            }
            SyscallFuelParams::QuadraticFuel(params) => {
                self.u8(3);
                self.u32(params.local_depth);
                self.u32(params.word_cost);
                self.u32(params.divisor);
                self.u32(params.fuel_denom_rate);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::sync::Arc;
    use rwasm_fuel_policy::LinearFuelParams;

    fn import_linker(names: &[(&str, &str, u32)]) -> ImportLinker {
        let mut import_linker = ImportLinker::default();
        for (module, field, sys_func_idx) in names {
            import_linker.insert_function(
                ImportName::new(module, field),
                *sys_func_idx,
                SyscallFuelParams::LinearFuel(LinearFuelParams {
                    base_fuel: 1,
                    param_index: 0,
                    word_cost: 2,
                }),
                &[ValType::I32],
                &[ValType::I64],
            );
        }
        import_linker
    }

    #[test]
    fn identity_is_stable_for_equal_configs() {
        assert_eq!(
            CompilationConfig::default().codegen_identity(),
            CompilationConfig::default().codegen_identity()
        );
    }

    #[test]
    fn identity_tracks_compilation_settings() {
        let default_identity = CompilationConfig::default().codegen_identity();
        let modified = [
            CompilationConfig::default().with_consume_fuel(false),
            CompilationConfig::default().with_builtins_consume_fuel(true),
            CompilationConfig::default().with_max_allowed_memory_pages(1),
            CompilationConfig::default().with_max_code_len(1),
            CompilationConfig::default().with_import_linker(Arc::new(import_linker(&[(
                "env",
                "keccak256",
                0,
            )]))),
        ];
        for config in modified {
            assert_ne!(
                config.codegen_identity(),
                default_identity,
                "identity must change for config {config:?}"
            );
        }
    }

    #[test]
    fn identity_ignores_import_linker_insertion_order() {
        let forward = import_linker(&[("env", "a", 0), ("env", "b", 1), ("other", "a", 2)]);
        let backward = import_linker(&[("other", "a", 2), ("env", "b", 1), ("env", "a", 0)]);
        let identity = |linker: ImportLinker| {
            CompilationConfig::default()
                .with_import_linker(Arc::new(linker))
                .codegen_identity()
        };
        assert_eq!(identity(forward), identity(backward));
    }

    /// `funcref`, `externref` and any other reference type hash apart from each other and from
    /// the value types: a linker signature is part of the identity.
    #[test]
    fn identity_separates_reference_types() {
        let identity = |params: &'static [ValType]| {
            let mut import_linker = ImportLinker::default();
            import_linker.insert_function(
                ImportName::new("env", "f"),
                0,
                SyscallFuelParams::None,
                params,
                &[],
            );
            CompilationConfig::default()
                .with_import_linker(Arc::new(import_linker))
                .codegen_identity()
        };
        let identities = [
            identity(&[ValType::I32]),
            identity(&[ValType::FUNCREF]),
            identity(&[ValType::EXTERNREF]),
            identity(&[ValType::Ref(wasmparser::RefType::FUNC)]),
        ];
        for (i, lhs) in identities.iter().enumerate() {
            for rhs in &identities[i + 1..] {
                assert_ne!(lhs, rhs);
            }
        }
    }
}
