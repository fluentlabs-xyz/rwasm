#![cfg(test)]

mod context;
mod descriptor;
mod error;
mod group;
mod import_linker;
mod profile;
mod run;

use self::{
    context::TestContext,
    descriptor::{TestDescriptor, TestSpan},
    error::TestError,
    profile::{LeftOut, TestProfile},
};

// `leaves` pins what a file has that rWasm leaves out: modules with a start function or with an
// imported global, memory or table, calls of float operators, and reads of exported globals.
macro_rules! define_tests {
    (
        let folder = $test_folder:literal;
        let runner = $runner_fn:path;

        $( $(#[$attr:meta])* fn $test_name:ident($file_name:expr)
            $( leaves { $($field:ident: $count:literal),* } )?; )*
    ) => {
        $(
            #[test]
            $( #[$attr] )*
            fn $test_name() {
                #[allow(clippy::needless_update)]
                let left_out = LeftOut { $( $( $field: $count, )* )? ..LeftOut::default() };
                $runner_fn(&format!("{}/{}", $test_folder, $file_name), left_out)
            }
        )*
    };
}

macro_rules! define_spec_tests {
    (
        let runner = $runner_fn:path;

        $( $(#[$attr:meta])* fn $test_name:ident($file_name:expr)
            $( leaves { $($field:ident: $count:literal),* } )?; )*
    ) => {
        define_tests! {
            let folder = "testsuite";
            let runner = $runner_fn;

            $(
                $( #[$attr] )*
                fn $test_name($file_name) $( leaves { $($field: $count),* } )?;
            )*
        }
    };
}

// Proposal spec tests the `testsuite` submodule does not carry yet, copied verbatim into
// `src/local/proposals/<proposal>/`.
define_tests! {
    let folder = "src/local";
    let runner = run::run_wasm_spec_test;

    fn wasm_wide_arithmetic("proposals/wide-arithmetic/wide-arithmetic");
}

define_spec_tests! {
    let runner = run::run_wasm_spec_test;

    fn wasm_address("address") leaves { floats: 38 };
    fn wasm_align("align") leaves { floats: 9 };
    fn wasm_binary_leb128("binary-leb128");
    fn wasm_binary("binary") leaves { modules: 1 };
    fn wasm_block("block") leaves { floats: 2 };
    fn wasm_br("br");
    fn wasm_br_if("br_if");
    fn wasm_br_table("br_table");
    fn wasm_bulk("bulk");
    fn wasm_call("call") leaves { floats: 1 };
    fn wasm_call_indirect("call_indirect") leaves { floats: 24 };
    fn wasm_extended_const_data("proposals/extended-const/data") leaves { modules: 4 };
    fn wasm_extended_const_elem("proposals/extended-const/elem") leaves { modules: 2 };
    fn wasm_extended_const_global("proposals/extended-const/global") leaves { modules: 2 };
    fn wasm_return_call("proposals/tail-call/return_call");
    fn wasm_return_call_indirect("proposals/tail-call/return_call_indirect");
    fn wasm_comments("comments");
    fn wasm_const("const");
    fn wasm_conversions("conversions") leaves { floats: 515 };
    fn wasm_custom("custom");
    fn wasm_data("data") leaves { modules: 3 };
    fn wasm_elem("elem") leaves { modules: 2 };
    fn wasm_endianness("endianness") leaves { floats: 16 };
    fn wasm_exports("exports") leaves { globals: 3 };
    fn wasm_f32("f32") leaves { floats: 2500 };
    fn wasm_f32_bitwise("f32_bitwise") leaves { floats: 360 };
    fn wasm_f32_cmp("f32_cmp") leaves { floats: 2400 };
    fn wasm_f64("f64") leaves { floats: 2500 };
    fn wasm_f64_bitwise("f64_bitwise") leaves { floats: 360 };
    fn wasm_f64_cmp("f64_cmp") leaves { floats: 2400 };
    fn wasm_fac("fac");
    fn wasm_float_exprs("float_exprs") leaves { floats: 804 };
    fn wasm_float_literals("float_literals");
    // fn wasm_float_memory("float_memory"); // reads what its float stores left
    fn wasm_float_misc("float_misc") leaves { floats: 440 };
    fn wasm_forward("forward");
    fn wasm_func("func") leaves { floats: 2 };
    fn wasm_func_ptrs("func_ptrs");
    fn wasm_global("global") leaves { modules: 2 };
    fn wasm_i32("i32");
    fn wasm_i64("i64");
    fn wasm_if("if") leaves { floats: 6 };
    // fn wasm_imports("imports"); // imports other modules
    fn wasm_inline_module("inline-module");
    fn wasm_int_exprs("int_exprs");
    fn wasm_int_literals("int_literals");
    fn wasm_labels("labels");
    fn wasm_left_to_right("left-to-right") leaves { floats: 28 };
    // fn wasm_linking("linking"); // imports other modules
    fn wasm_load("load");
    fn wasm_local_get("local_get") leaves { floats: 2 };
    fn wasm_local_set("local_set") leaves { floats: 1 };
    fn wasm_local_tee("local_tee") leaves { floats: 4 };
    fn wasm_loop("loop") leaves { floats: 18 };
    fn wasm_memory("memory") leaves { floats: 1 };
    fn wasm_memory_copy("memory_copy");
    fn wasm_memory_fill("memory_fill");
    fn wasm_memory_grow("memory_grow");
    fn wasm_memory_init("memory_init");
    fn wasm_memory_redundancy("memory_redundancy") leaves { floats: 2 };
    fn wasm_memory_size("memory_size");
    fn wasm_memory_trap("memory_trap") leaves { floats: 52 };
    fn wasm_names("names");
    fn wasm_nop("nop");
    fn wasm_ref_func("ref_func");
    fn wasm_ref_is_null("ref_is_null");
    fn wasm_ref_null("ref_null");
    fn wasm_return("return");
    fn wasm_select("select");
    fn wasm_skip_stack_guard_page("skip-stack-guard-page");
    fn wasm_stack("stack");
    fn wasm_start("start") leaves { modules: 6 };
    fn wasm_store("store");
    fn wasm_switch("switch");
    fn wasm_table_sub("table-sub");
    fn wasm_table("table");
    fn wasm_table_copy("table_copy");
    fn wasm_table_fill("table_fill");
    fn wasm_table_get("table_get");
    fn wasm_table_grow("table_grow");
    fn wasm_table_init("table_init");
    fn wasm_table_set("table_set");
    fn wasm_table_size("table_size");
    fn wasm_token("token");
    fn wasm_traps("traps") leaves { floats: 10 };
    fn wasm_type("type");
    fn wasm_unreachable("unreachable");
    fn wasm_unreached_invalid("unreached-invalid");
    fn wasm_unreached_valid("unreached-valid");
    fn wasm_unwind("unwind");
    fn wasm_utf8_custom_section_id("utf8-custom-section-id");
    fn wasm_utf8_import_field("utf8-import-field");
    fn wasm_utf8_import_module("utf8-import-module");
    fn wasm_utf8_invalid_encoding("utf8-invalid-encoding");
}
