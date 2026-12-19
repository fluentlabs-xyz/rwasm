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
// of the hash is a multi-instruction snippet, so hashing dominated building the linker.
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
    use hashbrown::HashMap;

    /// The linker as it was built on `HashMap`s, kept as the oracle for the table-based one.
    #[derive(Default)]
    struct MapLinker {
        entities: Vec<ImportLinkerEntity>,
        name_to_entity: HashMap<ImportName, usize>,
        idx_to_entity: HashMap<u32, usize>,
    }

    impl MapLinker {
        fn insert_entity(&mut self, import_name: ImportName, entity: ImportLinkerEntity) {
            let sys_func_idx = entity.sys_func_idx;
            if self.name_to_entity.contains_key(&import_name) {
                panic!("import linker name collision: {}", import_name)
            } else if self.idx_to_entity.contains_key(&sys_func_idx) {
                panic!("import linker `sys_func_idx` collision: {}", import_name)
            }
            let index = self.entities.len();
            self.entities.push(entity);
            self.name_to_entity.insert(import_name, index);
            self.idx_to_entity.insert(sys_func_idx, index);
        }

        fn resolve_by_import_name(&self, import_name: &ImportName) -> Option<&ImportLinkerEntity> {
            self.entities.get(*self.name_to_entity.get(import_name)?)
        }

        fn resolve_by_func_idx(&self, sys_func_idx: u32) -> Option<&ImportLinkerEntity> {
            self.entities.get(*self.idx_to_entity.get(&sys_func_idx)?)
        }

        fn find_symbols(&self) -> Vec<ImportName> {
            let mut symbols: Vec<ImportName> = self.name_to_entity.keys().cloned().collect();
            symbols.sort();
            symbols
        }
    }

    // The `fluentbase_v1preview` import names: the linker every Fluent system runtime links against.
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

    #[test]
    fn table_linker_resolves_exactly_like_the_map_linker() {
        let mut linker = ImportLinker::default();
        let mut oracle = MapLinker::default();
        for (name, entity) in entries() {
            linker.insert_entity(name.clone(), entity.clone());
            oracle.insert_entity(name, entity);
        }
        let mut probes: Vec<ImportName> = entries().into_iter().map(|(name, _)| name).collect();
        probes.push(ImportName::new("fluentbase_v1preview", "_absent"));
        probes.push(ImportName::new("fluentbase_v1previe", "_exit"));
        probes.push(ImportName::new("fluentbase_v1preview_exit", ""));
        for name in &probes {
            assert_eq!(
                format!("{:?}", linker.resolve_by_import_name(name)),
                format!("{:?}", oracle.resolve_by_import_name(name)),
                "{name}"
            );
        }
        for sys_func_idx in 0..0x700 {
            assert_eq!(
                format!("{:?}", linker.resolve_by_func_idx(sys_func_idx)),
                format!("{:?}", oracle.resolve_by_func_idx(sys_func_idx)),
                "{sys_func_idx:#x}"
            );
        }
        assert_eq!(linker.find_symbols(), oracle.find_symbols());
        let mut listed: Vec<String> = linker
            .iter()
            .map(|(name, entity)| format!("{name} {entity:?}"))
            .collect();
        let mut expected: Vec<String> = oracle
            .name_to_entity
            .iter()
            .map(|(name, &index)| format!("{name} {:?}", oracle.entities[index]))
            .collect();
        listed.sort();
        expected.sort();
        assert_eq!(listed, expected);
    }

    #[test]
    fn table_linker_rejects_the_collisions_the_map_linker_rejects() {
        let mut entries = entries();
        let (first_name, first) = entries[0].clone();
        let (_, mut same_idx) = entries.pop().expect("the list is not empty");
        same_idx.sys_func_idx = first.sys_func_idx;
        let fresh_name = ImportName::new("fluentbase_v1preview", "_fresh");
        let filled = |entries: &Vec<(ImportName, ImportLinkerEntity)>| {
            let mut linker = ImportLinker::default();
            let mut oracle = MapLinker::default();
            for (name, entity) in entries.iter().cloned() {
                linker.insert_entity(name.clone(), entity.clone());
                oracle.insert_entity(name, entity);
            }
            (linker, oracle)
        };
        for (name, entity) in [(first_name, first.clone()), (fresh_name, same_idx)] {
            let (mut linker, mut oracle) = filled(&entries);
            let (n, e) = (name.clone(), entity.clone());
            let ours = panic_message(std::panic::AssertUnwindSafe(move || {
                linker.insert_entity(n, e)
            }));
            let theirs = panic_message(std::panic::AssertUnwindSafe(move || {
                oracle.insert_entity(name, entity)
            }));
            assert_eq!(ours, theirs);
        }
    }
}
