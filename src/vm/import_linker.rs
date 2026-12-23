use crate::{
    intrinsic::Intrinsic, vm::instance::RwasmInstance, ExecutionEngine, ImportName, RwasmModule,
    RwasmStore, TrapCode,
};
use alloc::vec::Vec;
use core::hash::BuildHasher;
use hashbrown::{hash_table, DefaultHashBuilder, HashTable};
use rwasm_fuel_policy::SyscallFuelParams;
use wasmparser::{FuncType, ValType};

// The index tables keep each key's hash beside it: an insert hashes its name once, and growing a
// table re-buckets stored hashes instead of hashing every name again. Under rWasm each 64-bit step
// of the hash is a multi-instruction snippet. Equal hashes never stand for equal keys: a guest's
// hash seeds are known, so a name with the hash of another can be computed.
#[derive(Debug, Default, Clone)]
pub struct ImportLinker {
    entities: Vec<ImportLinkerEntity>,
    name_to_entity: HashTable<NameSlot>,
    idx_to_entity: HashTable<IdxSlot>,
    hasher: DefaultHashBuilder,
}

#[derive(Debug, Clone)]
struct NameSlot {
    hash: u64,
    name: ImportName,
    entity: usize,
}

#[derive(Debug, Clone)]
struct IdxSlot {
    hash: u64,
    sys_func_idx: u32,
    entity: usize,
}

#[derive(Debug, Clone)]
pub struct ImportLinkerEntity {
    pub sys_func_idx: u32,
    pub syscall_fuel_param: SyscallFuelParams,
    pub params: &'static [ValType],
    pub result: &'static [ValType],
    pub intrinsic: Option<Intrinsic>,
}

impl<const N: usize> From<[(ImportName, ImportLinkerEntity); N]> for ImportLinker {
    fn from(arr: [(ImportName, ImportLinkerEntity); N]) -> Self {
        let mut result = Self::default();
        for (import_name, entity) in arr {
            result.insert_entity(import_name, entity);
        }
        result
    }
}

impl ImportLinkerEntity {
    pub fn matches_func_type(&self, func_type: &FuncType) -> bool {
        if func_type.params().len() != self.params.len()
            || func_type.results().len() != self.result.len()
        {
            return false;
        }
        for (a, b) in func_type.params().iter().zip(self.params.iter()) {
            if a != b {
                return false;
            }
        }
        for (a, b) in func_type.results().iter().zip(self.result.iter()) {
            if a != b {
                return false;
            }
        }
        true
    }
}

#[derive(Debug)]
struct ImportLinkerIter<'a> {
    items: hash_table::Iter<'a, NameSlot>,
    entities: &'a Vec<ImportLinkerEntity>,
}

impl<'a> Iterator for ImportLinkerIter<'a> {
    type Item = (ImportName, ImportLinkerEntity);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let slot = self.items.next()?;
        let entity = self.entities.get(slot.entity)?;
        Some((slot.name.clone(), entity.clone()))
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.items.size_hint()
    }
}

impl ImportLinker {
    pub fn instantiate<T>(
        &self,
        store: &mut RwasmStore<T>,
        engine: ExecutionEngine,
        module: RwasmModule,
    ) -> Result<RwasmInstance, TrapCode> {
        RwasmInstance::new(store, engine, module)
    }

    /// Registers an imported function.
    ///
    /// # Panics
    ///
    /// Panics on a duplicate `import_name` or `sys_func_idx`; see [`ImportLinker::insert_entity`].
    pub fn insert_function(
        &mut self,
        import_name: ImportName,
        sys_func_idx: u32,
        syscall_fuel_param: SyscallFuelParams,
        params: &'static [ValType],
        result: &'static [ValType],
    ) {
        self.insert_entity(
            import_name,
            ImportLinkerEntity {
                sys_func_idx,
                syscall_fuel_param,
                params,
                result,
                intrinsic: None,
            },
        );
    }

    /// Registers an import that the compiler replaces with an intrinsic.
    ///
    /// # Panics
    ///
    /// Panics on a duplicate `import_name` or `sys_func_idx`; see [`ImportLinker::insert_entity`].
    pub fn insert_intrinsic(
        &mut self,
        import_name: ImportName,
        sys_func_idx: u32,
        intrinsic: Intrinsic,
        params: &'static [ValType],
        result: &'static [ValType],
    ) {
        self.insert_entity(
            import_name,
            ImportLinkerEntity {
                sys_func_idx,
                syscall_fuel_param: Default::default(),
                params,
                result,
                intrinsic: Some(intrinsic),
            },
        );
    }

    pub fn iter(&self) -> impl Iterator<Item = (ImportName, ImportLinkerEntity)> + use<'_> {
        ImportLinkerIter {
            items: self.name_to_entity.iter(),
            entities: &self.entities,
        }
    }

    /// Registers an import entity.
    ///
    /// # Panics
    ///
    /// Panics if `import_name` or `entity.sys_func_idx` is already registered. The linker is the
    /// host's static description of its own imports, built once at startup from constants, so a
    /// collision is a host programming error and fails fast there rather than at the first
    /// module that resolves the ambiguous name. Guest input never reaches this method.
    pub fn insert_entity(&mut self, import_name: ImportName, entity: ImportLinkerEntity) {
        let sys_func_idx = entity.sys_func_idx;
        let name_hash = self.hasher.hash_one(&import_name);
        let name_slot = match self.name_to_entity.entry(
            name_hash,
            |slot| slot.name == import_name,
            |slot| slot.hash,
        ) {
            hash_table::Entry::Occupied(_) => {
                panic!("import linker name collision: {}", import_name)
            }
            hash_table::Entry::Vacant(slot) => slot,
        };
        let idx_hash = self.hasher.hash_one(sys_func_idx);
        let idx_slot = match self.idx_to_entity.entry(
            idx_hash,
            |slot| slot.sys_func_idx == sys_func_idx,
            |slot| slot.hash,
        ) {
            hash_table::Entry::Occupied(_) => {
                panic!("import linker `sys_func_idx` collision: {}", import_name)
            }
            hash_table::Entry::Vacant(slot) => slot,
        };
        let index = self.entities.len();
        self.entities.push(entity);
        name_slot.insert(NameSlot {
            hash: name_hash,
            name: import_name,
            entity: index,
        });
        idx_slot.insert(IdxSlot {
            hash: idx_hash,
            sys_func_idx,
            entity: index,
        });
    }

    pub fn find_symbols(&self) -> Vec<ImportName> {
        let mut symbols: Vec<ImportName> = self
            .name_to_entity
            .iter()
            .map(|slot| slot.name.clone())
            .collect();
        symbols.sort();
        symbols
    }

    pub fn resolve_by_import_name(&self, import_name: &ImportName) -> Option<&ImportLinkerEntity> {
        let hash = self.hasher.hash_one(import_name);
        let slot = self
            .name_to_entity
            .find(hash, |slot| slot.name == *import_name)?;
        self.entities.get(slot.entity)
    }

    pub fn resolve_by_func_idx(&self, sys_func_idx: u32) -> Option<&ImportLinkerEntity> {
        let hash = self.hasher.hash_one(sys_func_idx);
        let slot = self
            .idx_to_entity
            .find(hash, |slot| slot.sys_func_idx == sys_func_idx)?;
        self.entities.get(slot.entity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The names of `fluentbase_v1preview`; indexes, types and fuel are made up.
    const FIELDS: [&str; 48] = [
        "_exit",
        "_state",
        "_read",
        "_input_size",
        "_write",
        "_output_size",
        "_read_output",
        "_exec",
        "_resume",
        "_forward_output",
        "_fuel",
        "_debug_log",
        "_charge_fuel",
        "_enter_unconstrained",
        "_exit_unconstrained",
        "_keccak256",
        "_keccak256_permute",
        "_sha256_extend",
        "_sha256_compress",
        "_sha256",
        "_blake3",
        "_ed25519_decompress",
        "_ed25519_add",
        "_tower_fp1_bn254_add",
        "_tower_fp1_bn254_sub",
        "_tower_fp1_bn254_mul",
        "_tower_fp1_bls12381_add",
        "_tower_fp1_bls12381_sub",
        "_tower_fp1_bls12381_mul",
        "_tower_fp2_bn254_add",
        "_tower_fp2_bn254_sub",
        "_tower_fp2_bn254_mul",
        "_tower_fp2_bls12381_add",
        "_tower_fp2_bls12381_sub",
        "_tower_fp2_bls12381_mul",
        "_secp256k1_add",
        "_secp256k1_decompress",
        "_secp256k1_double",
        "_secp256r1_add",
        "_secp256r1_decompress",
        "_secp256r1_double",
        "_bls12381_add",
        "_bls12381_decompress",
        "_bls12381_double",
        "_bn254_add",
        "_bn254_double",
        "_uint256_mul_mod",
        "_uint256_x2048_mul",
    ];
    const PARAMS: [&[ValType]; 4] = [&[], &[ValType::I32; 2], &[ValType::I32; 5], &[ValType::I64]];

    fn entries() -> Vec<(ImportName, ImportLinkerEntity)> {
        FIELDS
            .iter()
            .enumerate()
            .map(|(k, field)| {
                let k32 = k as u32;
                let entity = ImportLinkerEntity {
                    sys_func_idx: (k32 / 8) * 0x100 + k32 % 8,
                    syscall_fuel_param: if k % 3 == 0 {
                        SyscallFuelParams::None
                    } else {
                        SyscallFuelParams::Const(7)
                    },
                    params: PARAMS[k % 4],
                    result: PARAMS[(k + 1) % 4],
                    intrinsic: None,
                };
                (ImportName::new("fluentbase_v1preview", field), entity)
            })
            .collect()
    }

    fn panic_message(build: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let payload = std::panic::catch_unwind(build).expect_err("the insert must panic");
        payload
            .downcast_ref::<String>()
            .cloned()
            .expect("insert_entity panics with a formatted message")
    }

    fn filled() -> ImportLinker {
        let mut linker = ImportLinker::default();
        for (name, entity) in entries() {
            linker.insert_entity(name, entity);
        }
        linker
    }

    fn shown(entity: Option<&ImportLinkerEntity>) -> String {
        format!("{entity:?}")
    }

    #[test]
    fn every_entry_is_found_by_its_name_and_index_and_nothing_else_is() {
        let linker = filled();
        let entries = entries();
        for (name, entity) in &entries {
            assert_eq!(
                shown(linker.resolve_by_import_name(name)),
                shown(Some(entity)),
                "{name}"
            );
        }
        for (module, field) in [
            ("fluentbase_v1preview", "_absent"),
            ("fluentbase_v1previe", "_exit"),
            ("fluentbase_v1preview_exit", ""),
        ] {
            let name = ImportName::new(module, field);
            assert!(linker.resolve_by_import_name(&name).is_none(), "{name}");
        }
        for sys_func_idx in 0..0x700 {
            let expected = entries
                .iter()
                .find(|(_, entity)| entity.sys_func_idx == sys_func_idx);
            assert_eq!(
                shown(linker.resolve_by_func_idx(sys_func_idx)),
                shown(expected.map(|(_, entity)| entity)),
                "{sys_func_idx:#x}"
            );
        }
        let mut names: Vec<ImportName> = entries.iter().map(|(name, _)| name.clone()).collect();
        names.sort();
        assert_eq!(linker.find_symbols(), names);
        let sorted = |list: Vec<(ImportName, ImportLinkerEntity)>| {
            let mut list: Vec<String> = list.iter().map(|entry| format!("{entry:?}")).collect();
            list.sort();
            list
        };
        assert_eq!(sorted(linker.iter().collect()), sorted(entries));
    }

    #[test]
    fn a_name_or_index_already_taken_is_refused() {
        let (taken_name, first) = entries().remove(0);
        let fresh = ImportLinkerEntity {
            sys_func_idx: 0x700,
            ..first.clone()
        };
        let fresh_name = ImportName::new("fluentbase_v1preview", "_fresh");
        for (name, entity, message) in [
            (
                taken_name.clone(),
                fresh,
                "import linker name collision: fluentbase_v1preview::_exit",
            ),
            (
                fresh_name,
                first.clone(),
                "import linker `sys_func_idx` collision: fluentbase_v1preview::_fresh",
            ),
            (
                taken_name,
                first,
                "import linker name collision: fluentbase_v1preview::_exit",
            ),
        ] {
            let mut linker = filled();
            let insert = std::panic::AssertUnwindSafe(move || linker.insert_entity(name, entity));
            assert_eq!(panic_message(insert), message);
        }
    }

    #[test]
    fn a_key_with_the_hash_of_another_is_not_taken_for_it() {
        let (name, entity) = entries().remove(0);
        let mut linker = ImportLinker::default();
        linker.entities.push(entity.clone());
        let hash = linker.hasher.hash_one(&name);
        let impostor = ImportName::new("fluentbase_v1preview", "_impostor");
        let slot = NameSlot {
            hash,
            name: impostor,
            entity: 0,
        };
        linker
            .name_to_entity
            .insert_unique(hash, slot, |slot| slot.hash);
        let hash = linker.hasher.hash_one(entity.sys_func_idx);
        let slot = IdxSlot {
            hash,
            sys_func_idx: entity.sys_func_idx + 1,
            entity: 0,
        };
        linker
            .idx_to_entity
            .insert_unique(hash, slot, |slot| slot.hash);

        assert!(linker.resolve_by_import_name(&name).is_none());
        assert!(linker.resolve_by_func_idx(entity.sys_func_idx).is_none());
        let own = ImportLinkerEntity {
            syscall_fuel_param: SyscallFuelParams::Const(99),
            ..entity
        };
        linker.insert_entity(name.clone(), own.clone());
        assert_eq!(
            shown(linker.resolve_by_import_name(&name)),
            shown(Some(&own))
        );
        assert_eq!(
            shown(linker.resolve_by_func_idx(own.sys_func_idx)),
            shown(Some(&own))
        );
    }
}
