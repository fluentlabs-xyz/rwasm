use rwasm::{
    v2::{Module, Source},
    ImportLinker, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES,
};

#[no_mangle]
pub fn main() {
    let wasm_binary = wat::parse_str(
        r#"
(module
  (func $const-i32 (result i32) (i32.const 0x132))
  (func (export "as-select-first") (result i32)
    (select (call $const-i32) (i32.const 2) (i32.const 3))
  )
)"#,
    )
    .unwrap();
    let compiled = Module::compile(
        &wasm_binary,
        "as-select-first",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &ImportLinker::default(),
        None,
        Source::LeftOut,
    )
    .unwrap();
    core::hint::black_box(compiled);
}
