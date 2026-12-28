use rwasm::{ImportLinker, ImportName, SysFuncIdx, TrapCode, ValType, Value};
use std::sync::{Arc, OnceLock};

/// The functions of `spectest`, by their place in the list.
const FUNCTIONS: [(&str, &[ValType]); 7] = [
    ("print", &[]),
    ("print_i32", &[ValType::I32]),
    ("print_i64", &[ValType::I64]),
    ("print_f32", &[ValType::F32]),
    ("print_f64", &[ValType::F64]),
    ("print_i32_f32", &[ValType::I32, ValType::F32]),
    ("print_f64_f64", &[ValType::F64, ValType::F64]),
];

pub(crate) fn create_import_linker() -> Arc<ImportLinker> {
    static IMPORT_LINKER: OnceLock<Arc<ImportLinker>> = OnceLock::new();
    IMPORT_LINKER
        .get_or_init(|| {
            let mut linker = ImportLinker::default();
            for (id, (name, params)) in (0..).zip(FUNCTIONS) {
                let name = ImportName::new("spectest", name);
                linker.insert_function(name, id, Default::default(), params, &[]);
            }
            linker.into()
        })
        .clone()
}

/// Serves the functions of `spectest`, which give nothing: what they get is kept.
pub(crate) fn print(
    calls: &mut Vec<(SysFuncIdx, Vec<Value>)>,
    id: SysFuncIdx,
    params: &[Value],
) -> Result<(), TrapCode> {
    calls.push((id, params.to_vec()));
    Ok(())
}
