mod fuel;
mod function;
mod operator;
mod stacks;
#[cfg(test)]
mod tests;

use crate::{
    compiler::compiled_expr::CompiledExpr,
    v2::{
        module::{Care, DataSegment, Import, Memory, Parts, Signature},
        Error, FuelConfig, HostSchedule, Metering, Module, ValueType,
    },
    CompilationConfig, ImportLinker, ImportName, N_BYTES_PER_MEMORY_PAGE,
    N_MAX_ALLOWED_MEMORY_PAGES, N_MAX_TABLE_SIZE,
};
use alloc::{format, vec, vec::Vec};
use function::FunctionTranslator;
use hashbrown::HashMap;
use wasmparser::{
    ConstExpr, DataKind, DataSectionReader, ElementItems, ElementKind, ElementSectionReader,
    ExternalKind, FuncToValidate, FuncType, FuncValidatorAllocations, GlobalSectionReader,
    ImportSectionReader, MemorySectionReader, Parser, Payload, RefType, TableInit,
    TableSectionReader, TypeRef, TypeSectionReader, ValType, ValidPayload, Validator,
};

/// What the code does about the helpers v1 calls for the i64 operators it has no instructions for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum HelperCalls {
    /// As in a [`Care::Plain`] module.
    #[default]
    Untested,
    /// As in a [`Care::Careful`] one.
    Tested,
    /// v1's test setting `code_snippets` off: a function takes no more of v1's stacks than its
    /// own frame.
    #[cfg(any(test, feature = "v2-testgen"))]
    Inlined,
}

/// The most instructions of a function with compare-branches: their `u16` target reaches every one
/// of them.
const MAX_JOINED: usize = 1 << 16;

/// Every index a `u16` operand names: functions, imports, signatures and global cells.
const MAX_INDICES: usize = 1 << 16;

/// Validates `wasm` with v1's feature set, rejects anything outside the v2 subset, and
/// translates every function into at most `code_limit` instructions in all; the entry is the
/// function exported as `entry`, and `import_linker` resolves the imported ones. With `fuel` it
/// charges for what it runs. v1's compiler then says how much of its value stack each function
/// takes, and refuses what it refuses.
pub(crate) fn compile(
    wasm: &[u8],
    entry: &str,
    page_limit: u32,
    code_limit: u32,
    import_linker: &ImportLinker,
    fuel: Option<FuelConfig>,
    helper_calls: HelperCalls,
) -> Result<Module, Error> {
    let features = CompilationConfig::default().wasm_features();
    let mut validator = Validator::new_with_features(features);
    let mut parser = Parser::new(0);
    parser.set_features(features);
    let mut entry_index = None;
    let mut allocations = FuncValidatorAllocations::default();
    let mut declarations = Declarations {
        fuel,
        helper_calls,
        ..Declarations::default()
    };
    let mut parts = Parts {
        care: match helper_calls {
            HelperCalls::Untested => Care::Plain,
            HelperCalls::Tested => Care::Careful,
            #[cfg(any(test, feature = "v2-testgen"))]
            HelperCalls::Inlined => Care::Plain,
        },
        metering: match fuel {
            None => Metering::Off,
            Some(fuel) if fuel.bulk_operations => Metering::OperatorsAndBulk,
            Some(_) => Metering::Operators,
        },
        ..Parts::default()
    };
    let mut code_left = code_limit as usize;
    for payload in parser.parse_all(wasm) {
        let payload = payload?;
        let valid = validator.payload(&payload)?;
        match &payload {
            Payload::TypeSection(section) => declarations.read_types(section)?,
            Payload::ImportSection(section) => declarations.read_imports(section, import_linker)?,
            Payload::FunctionSection(section) => {
                for index in section.clone() {
                    declarations.functions.push(index?);
                }
                if section.count() as usize > MAX_INDICES {
                    return Err(Error::Unsupported("more than 65536 functions"));
                }
            }
            Payload::TableSection(section) => parts.table = read_table(section)?,
            Payload::MemorySection(section) => {
                parts.memory = declarations.read_memory(section, page_limit)?;
            }
            Payload::TagSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("tags"));
            }
            Payload::GlobalSection(section) => {
                parts.globals = declarations.read_globals(section)?;
            }
            Payload::StartSection { .. } => return Err(Error::Unsupported("start functions")),
            Payload::ElementSection(section) => {
                read_elements(section, &declarations, &mut parts.table)?;
            }
            Payload::DataSection(section) => parts.memory.data = read_data(section)?,
            Payload::ExportSection(section) => {
                for export in section.clone() {
                    let export = export?;
                    if export.kind == ExternalKind::Func && export.name == entry {
                        entry_index = Some(export.index);
                    }
                }
            }
            _ => {}
        }
        if let ValidPayload::Func(to_validate, body) = valid {
            let signature = declarations.signature_of_function(to_validate.index)?;
            let mut translate = |joins| {
                let to_validate = FuncToValidate {
                    resources: to_validate.resources.clone(),
                    ..to_validate
                };
                let mut validator = to_validate.into_validator(core::mem::take(&mut allocations));
                let function = FunctionTranslator::new(&declarations, signature, code_left, joins)
                    .translate(&mut validator, &body);
                allocations = validator.into_allocations();
                function
            };
            let (mut function, mut counted) = translate(true)?;
            if function.code.len() > MAX_JOINED {
                (function, counted) = translate(false)?;
            }
            code_left -= counted;
            parts.functions.push(function);
        }
    }
    parts.entry = declarations
        .own_function(entry_index.ok_or(Error::MissingEntry)?)
        .ok_or(Error::Unsupported("an imported function as the entry"))?;
    parts.signatures = declarations.signatures;
    parts.imports = declarations.imports;
    let v1 = stacks::config(entry, page_limit, code_limit, import_linker, fuel).with_code_snippets(
        match helper_calls {
            HelperCalls::Untested | HelperCalls::Tested => true,
            #[cfg(any(test, feature = "v2-testgen"))]
            HelperCalls::Inlined => false,
        },
    );
    stacks::set_rooms(&mut parts, wasm, v1)?;
    Ok(Module::from_parts(parts)?)
}

/// What function bodies name by index, read from the sections before the code.
#[derive(Default)]
struct Declarations {
    types: Vec<FuncType>,
    signatures: Vec<Signature>,
    /// Per Wasm type the index of its signature, or `None` for a type that uses values outside
    /// the subset: declaring one is no error, using it is.
    type_signatures: Vec<Option<u16>>,
    /// Per Wasm type those of the registers its values take in a function's frame, or `None` for
    /// a type with values that have none.
    type_registers: Vec<Option<Signature>>,
    imports: Vec<Import>,
    /// The Wasm type of each function, the imported ones first.
    functions: Vec<u32>,
    globals: Vec<Global>,
    /// The bytes the memory can have by its declaration alone, whatever the page limit.
    memory_bytes: u64,
    fuel: Option<FuelConfig>,
    helper_calls: HelperCalls,
}

/// How code reads a Wasm global.
#[derive(Debug, Clone, Copy)]
enum Global {
    /// An immutable global is the constant it was initialized with.
    Constant { value: u64, ty: ValueType },
    /// A mutable one lives in the global cells from `cell` on, one per word.
    Cells { cell: u16, ty: ValueType },
}

impl Declarations {
    fn read_types(&mut self, section: &TypeSectionReader) -> Result<(), Error> {
        let mut indices = HashMap::new();
        for ty in section.clone().into_iter_err_on_gc_types() {
            let ty = ty?;
            self.types.push(ty.clone());
            let registers = |types: &[ValType]| -> Result<Vec<_>, Error> {
                types.iter().map(|&ty| register_type(ty)).collect()
            };
            let registers = registers(ty.params()).and_then(|params| {
                registers(ty.results()).map(|results| Signature::new(params, results))
            });
            self.type_registers.push(registers.ok());
            let (Ok(params), Ok(results)) = (value_types(ty.params()), value_types(ty.results()))
            else {
                self.type_signatures.push(None);
                continue;
            };
            let signature = Signature::new(params, results);
            let index = *indices.entry(signature.clone()).or_insert_with(|| {
                self.signatures.push(signature);
                self.signatures.len() - 1
            });
            let index = u16::try_from(index)
                .map_err(|_| Error::Unsupported("more than 65536 signatures"))?;
            self.type_signatures.push(Some(index));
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
            if entity.intrinsic.is_some() {
                return Err(Error::Unsupported("imports the linker marks intrinsic"));
            }
            let signature = self.signature_of_type(ty)?;
            let params = self.signatures[signature as usize].params();
            let mut costs = (0, HostSchedule::None);
            if let Some(config) = self.fuel {
                if config.params_and_locals {
                    costs.0 = fuel::params_cost(params);
                }
                if config.host_schedules {
                    costs.1 = fuel::schedule(&entity.syscall_fuel_param, params)
                        .ok_or(Error::ImportSchedule(name))?;
                }
            }
            let (params_cost, schedule) = costs;
            self.imports.push(Import {
                id: entity.sys_func_idx,
                signature,
                params_cost,
                schedule,
                // v1's compiler gives it once the whole module is translated
                room: 0,
            });
            self.functions.push(ty);
        }
        if self.imports.len() > MAX_INDICES {
            return Err(Error::Unsupported("more than 65536 imports"));
        }
        Ok(())
    }

    /// Reads the globals and returns the initial values of the cells the mutable ones occupy.
    fn read_globals(&mut self, section: &GlobalSectionReader) -> Result<Vec<u32>, Error> {
        let mut cells = Vec::new();
        for global in section.clone() {
            let global = global?;
            let ty = value_type(global.ty.content_type)?;
            let value = evaluate(global.init_expr)?;
            self.globals.push(if global.ty.mutable {
                let cell = u16::try_from(cells.len())
                    .map_err(|_| Error::Unsupported("more than 65536 global cells"))?;
                cells.push(value as u32);
                if ty == ValueType::I64 {
                    cells.push((value >> 32) as u32);
                }
                Global::Cells { cell, ty }
            } else {
                Global::Constant { value, ty }
            });
        }
        if cells.len() > MAX_INDICES {
            return Err(Error::Unsupported("more than 65536 global cells"));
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
    fn signature_of_type(&self, index: u32) -> Result<u16, Error> {
        self.type_signatures[index as usize].ok_or(UNSUPPORTED_TYPE)
    }

    /// The signature of the Wasm function `index`.
    fn signature_of_function(&self, index: u32) -> Result<u16, Error> {
        self.signature_of_type(self.functions[index as usize])
    }

    /// The index among the module's own functions of the Wasm function `index`, or `None` for an
    /// imported one, whose `index` is its place among the imports.
    fn own_function(&self, index: u32) -> Option<u32> {
        index.checked_sub(self.imports.len() as u32)
    }
}

const UNSUPPORTED_TYPE: Error = Error::Unsupported("types other than i32 and i64");

fn value_type(ty: ValType) -> Result<ValueType, Error> {
    match ty {
        ValType::I32 => Ok(ValueType::I32),
        ValType::I64 => Ok(ValueType::I64),
        ValType::F32 | ValType::F64 | ValType::V128 | ValType::Ref(_) => Err(UNSUPPORTED_TYPE),
    }
}

/// The type of the registers a value outside signatures and globals occupies: a float is moved
/// as its bits.
fn register_type(ty: ValType) -> Result<ValueType, Error> {
    match ty {
        ValType::F32 => Ok(ValueType::I32),
        ValType::F64 => Ok(ValueType::I64),
        ty => value_type(ty),
    }
}

fn value_types(types: &[ValType]) -> Result<Vec<ValueType>, Error> {
    types.iter().map(|&ty| value_type(ty)).collect()
}

/// The bits of a constant expression; an i32 is sign-extended.
///
/// Validation lets only an imported global into one, and the subset has none, so no expression
/// needs a value from outside itself.
fn evaluate(expr: ConstExpr) -> Result<u64, Error> {
    CompiledExpr::new(expr)
        .ok()
        .and_then(|expr| expr.eval_const())
        .map(|value| value as u64)
        .ok_or(Error::Unsupported("this constant expression"))
}

fn read_data(section: &DataSectionReader) -> Result<Vec<DataSegment>, Error> {
    let mut data = Vec::new();
    for segment in section.clone() {
        let segment = segment?;
        let DataKind::Active { offset_expr, .. } = segment.kind else {
            return Err(Error::Unsupported("passive data segments"));
        };
        data.push(DataSegment {
            offset: evaluate(offset_expr)? as u32,
            bytes: segment.data.to_vec(),
        });
    }
    Ok(data)
}

fn read_table(section: &TableSectionReader) -> Result<Vec<Option<u32>>, Error> {
    if section.count() > 1 {
        return Err(Error::Unsupported("more than one table"));
    }
    let mut entries = Vec::new();
    for table in section.clone() {
        let table = table?;
        if table.ty.element_type != RefType::FUNCREF {
            return Err(Error::Unsupported(
                "tables of references other than funcref",
            ));
        }
        if !matches!(table.init, TableInit::RefNull) {
            return Err(Error::Unsupported("table initializers"));
        }
        if table.ty.initial > u64::from(N_MAX_TABLE_SIZE) {
            return Err(Error::Unsupported("tables of more than 1024 entries"));
        }
        entries = vec![None; table.ty.initial as usize];
    }
    Ok(entries)
}

/// Writes the active element segments of `section` into `table`, in order.
fn read_elements(
    section: &ElementSectionReader,
    declarations: &Declarations,
    table: &mut [Option<u32>],
) -> Result<(), Error> {
    let own_function = |index| {
        declarations
            .own_function(index)
            .ok_or(Error::Unsupported("imported functions in the table"))
    };
    for (index, segment) in section.clone().into_iter().enumerate() {
        let segment = segment?;
        let offset = match segment.kind {
            ElementKind::Active { offset_expr, .. } => evaluate(offset_expr)? as u32 as usize,
            ElementKind::Passive => return Err(Error::Unsupported("passive element segments")),
            ElementKind::Declared => return Err(Error::Unsupported("declared element segments")),
        };
        let functions = match segment.items {
            ElementItems::Functions(items) => items
                .into_iter()
                .map(|function| own_function(function?).map(Some))
                .collect::<Result<Vec<_>, Error>>()?,
            // validation leaves `ref.func` and `ref.null` in a funcref table without imported
            // globals
            ElementItems::Expressions(_, items) => items
                .into_iter()
                .map(|expr| {
                    let expr = CompiledExpr::new(expr?)
                        .map_err(|_| Error::Unsupported("this constant expression"))?;
                    expr.funcref().map(own_function).transpose()
                })
                .collect::<Result<Vec<_>, Error>>()?,
        };
        table
            .get_mut(offset..)
            .and_then(|entries| entries.get_mut(..functions.len()))
            .ok_or(Error::ElementSegmentOutOfRange { segment: index })?
            .copy_from_slice(&functions);
    }
    Ok(())
}

fn unsupported_operator(operator: &wasmparser::Operator) -> Error {
    Error::UnsupportedOperator(format!("{operator:?}"))
}
