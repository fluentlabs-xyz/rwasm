mod function;
#[cfg(test)]
mod tests;

use crate::{
    v2::{Error, Module},
    CompilationConfig,
};
use alloc::{format, vec::Vec};
use function::FunctionTranslator;
use wasmparser::{
    ExternalKind, FuncType, FuncValidatorAllocations, Parser, Payload, ValType, ValidPayload,
    Validator, WasmModuleResources,
};

/// Validates `wasm` with v1's feature set, rejects anything outside the v2 subset, and
/// translates every function; the entry is the function exported as `entry`.
pub(crate) fn compile(wasm: &[u8], entry: &str) -> Result<Module, Error> {
    let features = CompilationConfig::default().wasm_features();
    let mut validator = Validator::new_with_features(features);
    let mut parser = Parser::new(0);
    parser.set_features(features);
    let mut entry_index = None;
    let mut functions = Vec::new();
    let mut allocations = FuncValidatorAllocations::default();
    for payload in parser.parse_all(wasm) {
        let payload = payload?;
        let valid = validator.payload(&payload)?;
        match &payload {
            Payload::ImportSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("imports"));
            }
            Payload::MemorySection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("memories"));
            }
            Payload::DataSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("data segments"));
            }
            Payload::DataCountSection { count, .. } if *count > 0 => {
                return Err(Error::Unsupported("data segments"));
            }
            Payload::TableSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("tables"));
            }
            Payload::ElementSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("element segments"));
            }
            Payload::GlobalSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("globals"));
            }
            Payload::TagSection(section) if section.count() > 0 => {
                return Err(Error::Unsupported("tags"));
            }
            Payload::StartSection { .. } => return Err(Error::Unsupported("start functions")),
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
            let mut validator = to_validate.into_validator(allocations);
            let func_type = function_type(&validator, validator.index())?;
            let function = FunctionTranslator::new(func_type).translate(&mut validator, &body)?;
            functions.push(function);
            allocations = validator.into_allocations();
        }
    }
    let entry = entry_index.ok_or(Error::MissingEntry)?;
    Ok(Module::from_parts(entry, functions)?)
}

/// The signature of function `index`, rejected unless every param and result is i32.
fn function_type<R: WasmModuleResources>(
    validator: &wasmparser::FuncValidator<R>,
    index: u32,
) -> Result<FuncType, Error> {
    let resources = validator.resources();
    let id = resources
        .type_id_of_function(index)
        .expect("the validator knows the type of every function it hands out");
    let func_type = resources.sub_type_at_id(id).unwrap_func().clone();
    ensure_i32(func_type.params())?;
    ensure_i32(func_type.results())?;
    Ok(func_type)
}

fn ensure_i32(types: &[ValType]) -> Result<(), Error> {
    if types.iter().all(|ty| *ty == ValType::I32) {
        Ok(())
    } else {
        Err(Error::Unsupported("types other than i32"))
    }
}

fn unsupported_operator(operator: &wasmparser::Operator) -> Error {
    Error::UnsupportedOperator(format!("{operator:?}"))
}
