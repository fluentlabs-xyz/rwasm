mod constant;
mod fuel;
mod function;
mod operator;
#[cfg(test)]
mod tests;

use crate::{
    v2::{
        module::{
            reference, Body, Compiled, DataSegment, Entry, EntryType, Import, Memory, Parts,
            Segment, Signature, Source, Table,
        },
        Error, FuelConfig, HostSchedule, Instruction, Metering, Module, ValueType, WasmType,
    },
    ImportLinker, ImportName, TrapCode, N_BYTES_PER_MEMORY_PAGE, N_MAX_ALLOWED_MEMORY_PAGES,
    N_MAX_TABLE_SIZE,
};
use alloc::{borrow::ToOwned, format, sync::Arc, vec, vec::Vec};
use function::FunctionTranslator;
use hashbrown::HashMap;
use wasmparser::{
    ConstExpr, DataKind, DataSectionReader, ElementItems, ElementKind, ElementSectionReader,
    ExternalKind, FuncToValidate, FuncType, FuncValidatorAllocations, GlobalSectionReader,
    ImportSectionReader, MemorySectionReader, Parser, Payload, TableInit, TableSectionReader,
    TypeRef, TypeSectionReader, ValType, ValidPayload, Validator, WasmFeatures,
};

/// The most types that a module declares, equal ones counted each.
pub const MAX_TYPES: u32 = 4096;

/// The language of rWasm: the Wasm features that a module can use.
///
/// The set is an explicit union of flags, never derived from `WasmFeatures::default()`, so that a
/// `wasmparser` which adds a proposal or turns one on by default leaves it off here. A proposal
/// comes with its operators in the compiler and in the configuration of the Wasmtime engine.
pub fn wasm_features() -> WasmFeatures {
    // `REFERENCE_TYPES` carries the overlong `call_indirect` table-index encoding
    // (`CALL_INDIRECT_OVERLONG`) and `BULK_MEMORY` the `memory.copy`/`memory.fill` subset
    // (`BULK_MEMORY_OPT`), as in wasmparser's own sets.
    WasmFeatures::MUTABLE_GLOBAL
        | WasmFeatures::SATURATING_FLOAT_TO_INT
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::MULTI_VALUE
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::REFERENCE_TYPES
        | WasmFeatures::TAIL_CALL
        | WasmFeatures::EXTENDED_CONST
        | WasmFeatures::WIDE_ARITHMETIC
        // Not proposals: a module can move floats, and `GC_TYPES` is the validator's gate for
        // `externref` (GC instructions and types stay behind `GC`, which is off).
        | WasmFeatures::FLOATS
        | WasmFeatures::GC_TYPES
}

/// The custom section with what a deployment hands to the constructor of the contract.
const CONSTRUCTOR_PARAMS_SECTION: &str = "input";

/// The most instructions of a function with compare-branches: their `u16` target reaches every one
/// of them.
const MAX_JOINED: usize = 1 << 16;

/// Validates `wasm` with [`wasm_features`], rejects anything outside the v2 subset, and
/// translates every function into at most `code_limit` instructions in all; `import_linker`
/// resolves the imported ones, and one that is exported for the `entry` gets a function around it.
/// With `fuel` the module charges for what it runs.
pub(crate) fn compile(
    wasm: &[u8],
    entry: Entry<'_>,
    page_limit: u32,
    code_limit: u32,
    import_linker: &ImportLinker,
    fuel: Option<FuelConfig>,
    source: Source,
) -> Result<Compiled, Error> {
    let features = wasm_features();
    let mut validator = Validator::new_with_features(features);
    let mut parser = Parser::new(0);
    parser.set_features(features);
    let slots = slots(entry);
    let mut entries = vec![None; slots.len()];
    let mut allocations = FuncValidatorAllocations::default();
    let mut declarations = Declarations {
        fuel,
        ..Declarations::default()
    };
    let mut parts = Parts {
        metering: match fuel {
            None => Metering::Off,
            Some(fuel) if fuel.bulk_operations => Metering::OperatorsAndBulk,
            Some(_) => Metering::Operators,
        },
        source: match source {
            Source::LeftOut => Vec::new(),
            Source::Included => wasm.to_vec(),
        },
        ..Parts::default()
    };
    let mut constructor_params = Vec::new();
    let mut code_left = code_limit as usize;
    for payload in parser.parse_all(wasm) {
        let payload = payload?;
        if let Payload::TypeSection(section) = &payload {
            // the validator reserves room for as many as the section says
            let types = section.count();
            if types > MAX_TYPES {
                return Err(Error::TooManyTypes { types });
            }
        }
        let valid = validator.payload(&payload)?;
        match &payload {
            Payload::TypeSection(section) => declarations.read_types(section)?,
            Payload::ImportSection(section) => declarations.read_imports(section, import_linker)?,
            Payload::FunctionSection(section) => {
                for index in section.clone() {
                    declarations.functions.push(index?);
                }
            }
            Payload::TableSection(section) => parts.tables = read_tables(section)?,
            Payload::MemorySection(section) => {
                parts.memory = declarations.read_memory(section, page_limit)?.into();
            }
            Payload::TagSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("tags"));
            }
            Payload::GlobalSection(section) => {
                parts.globals = declarations.read_globals(section)?;
            }
            Payload::StartSection { .. } => return Err(Error::Unsupported("start functions")),
            Payload::ElementSection(section) => read_elements(section, &mut parts)?,
            Payload::DataSection(section) => read_data(section, &mut parts)?,
            Payload::ExportSection(section) => {
                for export in section.clone() {
                    let export = export?;
                    let slots = slots.iter().zip(&mut entries);
                    for (_, entry) in slots.filter(|(slot, _)| {
                        export.kind == ExternalKind::Func && export.name == slot.name
                    }) {
                        *entry = Some(export.index);
                    }
                }
            }
            Payload::CustomSection(section) if section.name() == CONSTRUCTOR_PARAMS_SECTION => {
                constructor_params = section.data().to_vec();
            }
            _ => {}
        }
        if let ValidPayload::Func(to_validate, body) = valid {
            let index = to_validate.index;
            let signature = declarations.signature_of_function(index);
            let mut translate = |joins| {
                let to_validate = FuncToValidate {
                    resources: to_validate.resources.clone(),
                    ..to_validate
                };
                let mut validator = to_validate.into_validator(core::mem::take(&mut allocations));
                let function =
                    FunctionTranslator::new(&declarations, index, signature, code_left, joins)
                        .translate(&mut validator, &body);
                allocations = validator.into_allocations();
                function
            };
            let function = match translate(true) {
                Ok(joined) if joined.code.len() <= MAX_JOINED => joined,
                Ok(_) | Err(Error::TargetOutOfReach { .. }) => translate(false)?,
                Err(err) => return Err(err),
            };
            code_left -= function.code.len();
            parts.functions.push(function);
        }
    }
    if matches!(entry, Entry::Named(_)) && entries.contains(&None) {
        return Err(Error::MissingEntry);
    }
    // the functions around imports, each with the import
    let mut around = Vec::new();
    for (slot, entry) in slots.iter().zip(entries) {
        if let Some(index) = entry {
            let signature = declarations.signature_of_function(index);
            if !slot.takes(&declarations.signatures[usize::from(signature)]) {
                return Err(Error::EntryType(slot.name.to_owned()));
            }
        }
        let entry = entry.map(|index| {
            declarations.own_function(index).unwrap_or_else(|| {
                around.push(index);
                (parts.functions.len() + around.len() - 1) as u32
            })
        });
        parts.entries.push(entry);
    }
    parts.signatures = declarations.signatures;
    parts.imports = declarations.imports;
    if around.len() > code_left {
        return Err(Error::ModuleTooLarge);
    }
    for import in around {
        parts.functions.push(around_import(&parts, import));
    }
    let bytes = parts.encode()?;
    Ok(Compiled {
        module: Module::decode(&bytes)?,
        bytes,
        constructor_params,
    })
}

/// A function that the module can be entered by.
struct Slot<'a> {
    name: &'a str,
    /// The types that it can have, or `None` where it is any one of numbers.
    types: Option<&'a [EntryType<'a>]>,
}

impl Slot<'_> {
    fn takes(&self, signature: &Signature) -> bool {
        let (params, results) = (signature.params(), signature.results());
        match self.types {
            Some(types) => types.contains(&(params, results)),
            None => params.iter().chain(results).all(|ty| match ty {
                WasmType::I32 | WasmType::I64 | WasmType::F32 | WasmType::F64 => true,
                WasmType::FuncRef | WasmType::ExternRef => false,
            }),
        }
    }
}

fn slots(entry: Entry<'_>) -> Vec<Slot<'_>> {
    const NOTHING: &[EntryType] = &[(&[], &[])];
    let slot = |name, types| Slot { name, types };
    match entry {
        Entry::Named(name) => vec![slot(name, None)],
        Entry::AnyOf(names) => names
            .iter()
            .map(|&name| slot(name, Some(NOTHING)))
            .collect(),
        Entry::Typed(slots) => slots
            .iter()
            .map(|&(name, types)| slot(name, Some(types)))
            .collect(),
    }
}

/// A function that is no more than a call of the import. The call is the host's, so nothing is
/// charged here.
fn around_import(parts: &Parts, import: u32) -> Body {
    let signature = parts.imports[import as usize].signature;
    Body {
        signature,
        locals: 0,
        // the module check bounds the words of a signature
        registers: parts.signatures[usize::from(signature)].window_words() as u16,
        code: vec![Instruction::ReturnCallHost { import, base: 0 }],
    }
}

/// What function bodies name by index, read from the sections before the code.
#[derive(Default)]
struct Declarations {
    types: Vec<FuncType>,
    signatures: Vec<Signature>,
    /// Per Wasm type the index of its signature.
    type_signatures: Vec<u16>,
    imports: Vec<Import>,
    /// The Wasm type of each function, the imported ones first.
    functions: Vec<u32>,
    globals: Vec<Global>,
    /// The bytes the memory can have by its declaration alone, whatever the page limit.
    memory_bytes: u64,
    fuel: Option<FuelConfig>,
}

/// How code reads a Wasm global.
#[derive(Debug, Clone, Copy)]
enum Global {
    /// An immutable global is the constant it was initialized with.
    Constant { value: u64, ty: ValueType },
    /// A mutable one lives in the global cells from `cell` on, one per word.
    Cells { cell: u32, ty: ValueType },
}

impl Declarations {
    fn read_types(&mut self, section: &TypeSectionReader) -> Result<(), Error> {
        let mut indices = HashMap::new();
        for ty in section.clone().into_iter_err_on_gc_types() {
            let ty = ty?;
            self.types.push(ty.clone());
            let signature = Signature::new(wasm_types(ty.params())?, wasm_types(ty.results())?);
            let index = *indices.entry(signature.clone()).or_insert_with(|| {
                self.signatures.push(signature);
                self.signatures.len() - 1
            });
            // there are at most `MAX_TYPES`
            self.type_signatures.push(index as u16);
        }
        Ok(())
    }

    fn read_imports(
        &mut self,
        section: &ImportSectionReader,
        import_linker: &ImportLinker,
    ) -> Result<(), Error> {
        for import in section.clone().into_imports() {
            let import = import?;
            let ty = match import.ty {
                TypeRef::Func(ty) | TypeRef::FuncExact(ty) => ty,
                TypeRef::Table(_) => return Err(Error::Unsupported("imported tables")),
                TypeRef::Memory(_) => return Err(Error::Unsupported("imported memories")),
                TypeRef::Global(_) => return Err(Error::Unsupported("imported globals")),
                TypeRef::Tag(_) => return Err(Error::Unsupported("tags")),
            };
            let name = ImportName::new(import.module, import.name);
            let Some(entity) = import_linker.resolve_by_import_name(&name) else {
                return Err(Error::UnknownImport(name));
            };
            if !entity.matches_func_type(&self.types[ty as usize]) {
                return Err(Error::ImportTypeMismatch(name));
            }
            let signature = self.signature_of_type(ty);
            let types = &self.signatures[signature as usize];
            let mut costs = (0, HostSchedule::None);
            if let Some(config) = self.fuel {
                if config.params_and_locals {
                    costs.0 = fuel::params_cost(types);
                }
                if config.host_schedules {
                    costs.1 = fuel::schedule(&entity.syscall_fuel_param, types.params())
                        .ok_or(Error::ImportSchedule(name))?;
                }
            }
            let (params_cost, schedule) = costs;
            self.imports.push(Import {
                id: entity.sys_func_idx,
                signature,
                params_cost,
                schedule,
            });
            self.functions.push(ty);
        }
        Ok(())
    }

    /// Reads the globals and returns the initial values of the cells the mutable ones occupy.
    fn read_globals(&mut self, section: &GlobalSectionReader) -> Result<Vec<u32>, Error> {
        let mut cells = Vec::new();
        for global in section.clone() {
            let global = global?;
            let ty = register_type(global.ty.content_type)?;
            let value = evaluate(global.init_expr)?;
            self.globals.push(if global.ty.mutable {
                let cell = cells.len() as u32;
                cells.push(value as u32);
                if ty == ValueType::I64 {
                    cells.push((value >> 32) as u32);
                }
                Global::Cells { cell, ty }
            } else {
                Global::Constant { value, ty }
            });
        }
        Ok(cells)
    }

    fn read_memory(
        &mut self,
        section: &MemorySectionReader,
        page_limit: u32,
    ) -> Result<Memory, Error> {
        let mut memory = Memory::default();
        // validation allows one memory, of at most 65,536 pages
        for ty in section.clone() {
            let ty = ty?;
            memory.initial_pages = ty.initial as u32;
            let page_limit = page_limit.min(N_MAX_ALLOWED_MEMORY_PAGES);
            memory.page_limit = ty
                .maximum
                .map_or(page_limit, |maximum| page_limit.min(maximum as u32));
            self.memory_bytes = ty
                .maximum
                .map_or(1 << 32, |pages| pages * u64::from(N_BYTES_PER_MEMORY_PAGE));
        }
        Ok(memory)
    }

    /// The signature of the Wasm type `index`.
    fn signature_of_type(&self, index: u32) -> u16 {
        self.type_signatures[index as usize]
    }

    /// The signature of the Wasm function `index`.
    fn signature_of_function(&self, index: u32) -> u16 {
        self.signature_of_type(self.functions[index as usize])
    }

    /// The index among the module's own functions of the Wasm function `index`, or `None` for an
    /// imported one, whose `index` is its place among the imports.
    fn own_function(&self, index: u32) -> Option<u32> {
        index.checked_sub(self.imports.len() as u32)
    }
}

fn wasm_type(ty: ValType) -> Result<WasmType, Error> {
    match ty {
        ValType::I32 => Ok(WasmType::I32),
        ValType::I64 => Ok(WasmType::I64),
        ValType::F32 => Ok(WasmType::F32),
        ValType::F64 => Ok(WasmType::F64),
        ValType::FUNCREF => Ok(WasmType::FuncRef),
        ValType::EXTERNREF => Ok(WasmType::ExternRef),
        ValType::V128 | ValType::Ref(_) => Err(Error::Unsupported(
            "types other than i32, i64, f32, f64, funcref and externref",
        )),
    }
}

fn wasm_types(types: &[ValType]) -> Result<Vec<WasmType>, Error> {
    types.iter().map(|&ty| wasm_type(ty)).collect()
}

/// The type of the registers a value occupies.
fn register_type(ty: ValType) -> Result<ValueType, Error> {
    wasm_type(ty).map(WasmType::in_registers)
}

/// The bits of a constant expression; an i32 is sign-extended.
///
fn evaluate(expr: ConstExpr) -> Result<u64, Error> {
    constant::evaluate(expr, reference)
        .map(|value| value as u64)
        .ok_or(Error::Unsupported("this constant expression"))
}

/// Reads the data segments: the active ones into the memory, in order and up to one that does not
/// fit, where the instantiation traps if no element segment made it trap before.
fn read_data(section: &DataSectionReader, parts: &mut Parts) -> Result<(), Error> {
    let size = u64::from(parts.memory.initial_pages) * u64::from(N_BYTES_PER_MEMORY_PAGE);
    for segment in section.clone() {
        let segment = segment?;
        let bytes = segment.data;
        let DataKind::Active { offset_expr, .. } = segment.kind else {
            parts.data_segments.push(Segment::passive(bytes.to_vec()));
            continue;
        };
        parts.data_segments.push(Segment::dropped(bytes.len()));
        let offset = evaluate(offset_expr)? as u32;
        if u64::from(offset) + bytes.len() as u64 > size {
            parts
                .instantiation_trap
                .get_or_insert(TrapCode::MemoryOutOfBounds);
        }
        if parts.instantiation_trap.is_none() {
            Arc::make_mut(&mut parts.memory).data.push(DataSegment {
                offset,
                bytes: bytes.to_vec(),
            });
        }
    }
    Ok(())
}

fn read_tables(section: &TableSectionReader) -> Result<Vec<Table>, Error> {
    let mut tables = Vec::new();
    for table in section.clone() {
        let table = table?;
        if !matches!(table.init, TableInit::RefNull) {
            return Err(Error::Unsupported("table initializers"));
        }
        let most = u64::from(N_MAX_TABLE_SIZE);
        if table.ty.initial > most {
            return Err(Error::Unsupported("tables of more than 1024 entries"));
        }
        tables.push(Table {
            entries: vec![0; table.ty.initial as usize],
            limit: table.ty.maximum.map_or(most, |maximum| maximum.min(most)) as u32,
        });
    }
    Ok(tables)
}

/// Reads the element segments: the active ones into their tables, in order and up to one that does
/// not fit, where the instantiation traps.
fn read_elements(section: &ElementSectionReader, parts: &mut Parts) -> Result<(), Error> {
    for segment in section.clone() {
        let segment = segment?;
        let references = match segment.items {
            ElementItems::Functions(items) => items
                .into_iter()
                .map(|function| Ok(reference(function?)))
                .collect::<Result<Vec<_>, Error>>()?,
            ElementItems::Expressions(_, items) => items
                .into_iter()
                .map(|expr| Ok(evaluate(expr?)? as u32))
                .collect::<Result<Vec<_>, Error>>()?,
        };
        let (table, offset) = match segment.kind {
            ElementKind::Active {
                table_index,
                offset_expr,
            } => (table_index.unwrap_or(0), evaluate(offset_expr)? as u32),
            ElementKind::Passive => {
                parts.element_segments.push(Segment::passive(references));
                continue;
            }
            // nothing is kept of one, its length included
            ElementKind::Declared => {
                parts.element_segments.push(Segment::default());
                continue;
            }
        };
        let declared = references.len();
        parts.element_segments.push(Segment::dropped(declared));
        let entries = parts.tables[table as usize]
            .entries
            .get_mut(offset as usize..)
            .and_then(|entries| entries.get_mut(..declared));
        match entries {
            Some(entries) => entries.copy_from_slice(&references),
            None => {
                parts
                    .instantiation_trap
                    .get_or_insert(TrapCode::TableOutOfBounds);
            }
        }
    }
    Ok(())
}

fn unsupported_operator(operator: &wasmparser::Operator) -> Error {
    Error::UnsupportedOperator(format!("{operator:?}"))
}
