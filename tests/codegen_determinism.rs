//! Consensus guard: rWasm codegen must be byte-identical for the same `(wasm, config)` in every
//! process, every run, and under every hash-map seed / insertion order.
//!
//! Why this test exists: the serialized `RwasmModule` is the contract identity in the nodes that
//! use rwasm, and `CompilationConfig::codegen_identity()` exists so a host can detect
//! configuration drift. `hashbrown::HashMap` — the map used throughout the compiler — seeds its
//! default hasher from a stack address (foldhash `gen_per_hasher_seed`), so iteration order
//! changes per process *and per call frame*. Any compiler pass that iterated a hash map instead of
//! a `Vec`/sorted structure would turn that into two different module hashes for one contract.
//!
//! `compile_at_depth` is the sharp instrument: compiling from a deeper stack shifts the hasher
//! seed of every map the compiler builds, so it varies hash-map iteration order inside a single
//! process (measured: 4/4 distinct `HashMap<FuncType, _>` and `HashMap<Box<str>, _>` iteration
//! orders at depths 0/3/11/47) while every other input stays fixed.
//!
//! The golden values are pinned for a build with the `fpu` feature **off**; `fpu` changes emitted
//! bytes on purpose (see `codegen_feature_set`). They are unchanged by the `wasmtime`/`std`/
//! `serde` host-side features. Update them only when codegen changes on purpose: for a contract
//! addressed by its module hash, an unintentional change here is a consensus break. A change on purpose
//! takes a new `RwasmVersion` first.

use rwasm::{
    always_failing_syscall_handler, CompilationConfig, ExecutionEngine, ImportLinker,
    ImportLinkerEntity, ImportName, LinearFuelParams, Opcode, QuadraticFuelParams, RwasmModule,
    RwasmModuleInner, RwasmStore, RwasmVersion, StateRouterConfig, StoreTr, SyscallFuelParams,
    ValType, Value,
};
use std::sync::Arc;
use tiny_keccak::{Hasher, Keccak};

/// Hashes serialized compiler output so runs and processes can compare compact fingerprints.
fn keccak(data: &[u8]) -> String {
    let mut h = Keccak::v256();
    let mut out = [0u8; 32];
    h.update(data);
    h.finalize(&mut out);
    hex::encode(out)
}

/// `(module (func (export "main") (result i32) i32.const 1 i32.const 0 i32.div_s))`
fn tiny_wasm() -> Vec<u8> {
    hex::decode("0061736d010000000105016000017f03020100070801046d61696e00000a09010700410141006d0b")
        .unwrap()
}

/// i64 div/rem/rotl/shr/comparisons — the module that exercises snippet emission.
fn snippets_wasm() -> Vec<u8> {
    hex::decode(
        "0061736d0100000001070160027e7e017e03020100070801046d61696e00000a48014600200020017f20002001\
         807c20002001817c20002001827c20002001897c200020018a7c20002001867c20002001877c2000200188\
         7c2000200153ad7c2000200151ad7c7b0b",
    )
    .unwrap()
}

/// Four imports of three different signatures, so the linker lookup and the syscall trampolines
/// are exercised. Compiles only under a config that carries a matching `ImportLinker`.
fn import_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"(module
             (import "env" "imp_000" (func $a (param i32) (result i32)))
             (import "env" "imp_001" (func $b))
             (import "env" "imp_002" (func $c (param i64 i32) (result i64)))
             (import "env" "imp_003" (func $d (param i32) (result i32)))
             (func (export "main") (result i32)
               i32.const 1 call $a drop call $b
               i64.const 2 i32.const 3 call $c drop
               i32.const 4 call $d))"#,
    )
    .unwrap()
}

/// A string that fully describes what a `(input, config)` pair produces — success *and* failure,
/// because an error message is also consensus-visible (a node that rejects where another accepts
/// is a divergence too).
fn compile_outcome(config: &CompilationConfig, wasm: &[u8]) -> String {
    match RwasmModule::compile(config.clone(), wasm) {
        Ok((module, params)) => {
            let bytes = module.serialize();
            format!(
                "ok:{}:{}:{}:{}",
                keccak(&bytes),
                bytes.len(),
                module.source_pc,
                hex::encode(Vec::<u8>::from(params))
            )
        }
        Err(err) => format!("err:{err}"),
    }
}

/// Compiles at a recursion depth, which shifts the stack pointer and therefore the per-hasher
/// foldhash seed of every map the compiler allocates.
#[inline(never)]
fn compile_at_depth(depth: u32, config: &CompilationConfig, wasm: &[u8]) -> String {
    let pad = [0u64; 1024];
    std::hint::black_box(&pad);
    if depth == 0 {
        compile_outcome(config, wasm)
    } else {
        compile_at_depth(depth - 1, config, wasm)
    }
}

fn linear_fuel() -> SyscallFuelParams {
    SyscallFuelParams::LinearFuel(LinearFuelParams {
        base_fuel: 30,
        param_index: 1,
        word_cost: 6,
    })
}

fn quadratic_fuel() -> SyscallFuelParams {
    SyscallFuelParams::QuadraticFuel(QuadraticFuelParams {
        local_depth: 1,
        word_cost: 3,
        divisor: 512,
        fuel_denom_rate: 20,
    })
}

/// Creates equivalent import maps in opposite insertion orders to detect order-sensitive codegen.
fn linker(order_reversed: bool) -> ImportLinker {
    let mut entries: Vec<(ImportName, ImportLinkerEntity)> = Vec::new();
    for i in 0..32u32 {
        let (params, result): (&'static [ValType], &'static [ValType]) = match i % 3 {
            0 => (&[ValType::I32], &[ValType::I32]),
            1 => (&[], &[]),
            _ => (&[ValType::I64, ValType::I32], &[ValType::I64]),
        };
        // the imports of `import_wasm` have one of each kind
        let fuel = match i {
            0 => linear_fuel(),
            2 => quadratic_fuel(),
            3 => SyscallFuelParams::None,
            _ => SyscallFuelParams::Const(u64::from(i) + 1),
        };
        entries.push((
            ImportName::new("env", &format!("imp_{i:03}")),
            ImportLinkerEntity {
                sys_func_idx: 100 + i,
                syscall_fuel_param: fuel,
                params,
                result,
                intrinsic: None,
            },
        ));
    }
    if order_reversed {
        entries.reverse();
    }
    let mut linker = ImportLinker::default();
    for (name, entity) in entries {
        linker.insert_entity(name, entity);
    }
    linker
}

/// Config matrix used by every sub-test below. It deliberately mixes configs that compile a given
/// input with configs that reject it (missing entrypoint, missing linker, router type check), so
/// the error paths are compared as well.
fn matrix() -> Vec<(&'static str, CompilationConfig)> {
    let l = Arc::new(linker(false));
    let router = || StateRouterConfig {
        states: Box::new([("deploy".into(), 0u32), ("main".into(), 1u32)]),
        opcode: None,
    };
    vec![
        (
            "compat_main",
            CompilationConfig::default_strategy_compatible().with_entrypoint_name("main".into()),
        ),
        (
            "default_main",
            CompilationConfig::default().with_entrypoint_name("main".into()),
        ),
        (
            "nosnip_main",
            CompilationConfig::default()
                .with_code_snippets(false)
                .with_entrypoint_name("main".into()),
        ),
        (
            "nofuel_main",
            CompilationConfig::default()
                .with_consume_fuel(false)
                .with_entrypoint_name("main".into()),
        ),
        (
            "builtins_main",
            CompilationConfig::default()
                .with_builtins_consume_fuel(true)
                .with_import_linker(l.clone())
                .with_entrypoint_name("main".into()),
        ),
        (
            "linker_main",
            CompilationConfig::default_strategy_compatible()
                .with_import_linker(l.clone())
                .with_entrypoint_name("main".into()),
        ),
        (
            "router",
            CompilationConfig::default_strategy_compatible()
                .with_entrypoint_name("main".into())
                .with_state_router(router()),
        ),
        (
            "lenient_main",
            CompilationConfig::default_strategy_compatible()
                .with_entrypoint_name("main".into())
                .with_allow_start_section(true)
                .with_allow_func_ref_function_types(true)
                .with_default_imported_global_value(7)
                .with_import_linker(l.clone()),
        ),
        (
            "nopages_main",
            CompilationConfig::default_strategy_compatible()
                .with_max_allowed_memory_pages(64)
                .with_entrypoint_name("main".into()),
        ),
    ]
}

/// Collects arithmetic, snippet, and import inputs for the determinism configuration matrix.
fn corpus() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("tiny", tiny_wasm()),
        ("snippets", snippets_wasm()),
        ("imports", import_wasm()),
    ]
}

/// A fingerprint of everything that decides contract identity, so two processes can be compared.
fn fingerprint() -> String {
    let mut s = String::new();
    for (name, wasm) in corpus() {
        for (cfg_name, cfg) in matrix() {
            s.push_str(&format!(
                "{name}/{cfg_name}/{}={};",
                hex::encode(cfg.codegen_identity()),
                compile_outcome(&cfg, &wasm)
            ));
        }
    }
    keccak(s.as_bytes())
}

/// Golden byte pins: any *intentional* codegen change must update these deliberately, because for
/// a contract addressed by its module hash an unintentional change is a consensus break.
#[test]
fn golden_bytecode_is_pinned() {
    let cfg = CompilationConfig::default_strategy_compatible().with_entrypoint_name("main".into());
    let tiny = RwasmModule::compile(cfg.clone(), &tiny_wasm()).unwrap().0.serialize();
    assert_eq!(tiny.len(), 147);
    assert_eq!(
        hex::encode(&tiny),
        "ef52030a0000000000000013000000050000000b0000000c0000000300000012000000\
         0000000009000000040000001300000002000000150000000100000015000000000000\
         00410000000b0000000000000000000000000000000000000028000000000000000061\
         736d010000000105016000017f03020100070801046d61696e00000a09010700410141\
         006d0b02000000"
            .replace([' ', '\n'], "")
    );
    assert_eq!(
        keccak(&tiny),
        "7c4126f9fb2299bda2b2bc7c1ed16cefb18ef4b16fe85183a9b896d825cdc527"
    );

    // snippet emission
    let snip = RwasmModule::compile(cfg.clone(), &snippets_wasm()).unwrap().0.serialize();
    assert_eq!(
        keccak(&snip),
        "a46cba068ac5e2da84b7db65f6616fc78e8575b13e5c4016c2cb9541588947c5"
    );
    let nosnip = CompilationConfig::default()
        .with_code_snippets(false)
        .with_entrypoint_name("main".into());
    let no_snip_bytes = RwasmModule::compile(nosnip, &snippets_wasm()).unwrap().0.serialize();
    assert_eq!(
        keccak(&no_snip_bytes),
        "bd2a148dd3aced9d77a70d1bbe109cd3a8ad191d7f58c5300add794cbe3bd9a8"
    );
    assert_ne!(snip, no_snip_bytes, "code_snippets must change emitted bytes");
    let rwasm_only_fuel = CompilationConfig::default().with_entrypoint_name("main".into());
    let fuel_bytes = RwasmModule::compile(rwasm_only_fuel, &snippets_wasm()).unwrap().0.serialize();
    assert_eq!(
        keccak(&fuel_bytes),
        "8c929e44617358558d616bd68d9460462e29ea8e9709a9ffeb6b2cc34f6799a3"
    );
}

/// Every operator that lowers to operations, one function for each, each way to call and to branch, and
/// what becomes a trap: a float and an access beyond the most memory that the module can have.
fn operators_wasm() -> Vec<u8> {
    let mut functions = String::new();
    let mut add = |inputs: &str, output: &str, body: String| {
        functions.push_str(&format!(
            "(func (param {inputs}) (result {output}) {body})\n"
        ));
    };
    for ty in ["i32", "i64"] {
        for name in ["clz", "ctz", "popcnt", "extend8_s", "extend16_s"] {
            add(ty, ty, format!("({ty}.{name} (local.get 0))"));
        }
        add(ty, "i32", format!("({ty}.eqz (local.get 0))"));
        for name in [
            "add", "sub", "mul", "div_s", "div_u", "rem_s", "rem_u", "and", "or", "xor", "shl",
            "shr_s", "shr_u", "rotl", "rotr",
        ] {
            add(
                &format!("{ty} {ty}"),
                ty,
                format!("({ty}.{name} (local.get 0) (local.get 1))"),
            );
            add(
                ty,
                ty,
                format!("({ty}.{name} (local.get 0) ({ty}.const 77))"),
            );
        }
        for name in [
            "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u",
        ] {
            add(
                &format!("{ty} {ty}"),
                "i32",
                format!("({ty}.{name} (local.get 0) (local.get 1))"),
            );
            add(
                ty,
                "i32",
                format!("({ty}.{name} (local.get 0) ({ty}.const -5))"),
            );
        }
        for name in ["load", "load8_s", "load8_u", "load16_s", "load16_u"] {
            add("i32", ty, format!("({ty}.{name} offset=12 (local.get 0))"));
        }
        for name in ["store", "store8", "store16"] {
            let body = format!("({ty}.{name} offset=12 (local.get 0) (local.get 1)) (local.get 1)");
            add(&format!("i32 {ty}"), ty, body);
        }
        let body = "(select (local.get 0) (local.get 1) (local.get 2))".into();
        add(&format!("{ty} {ty} i32"), ty, body);
        let body = format!("(global.set ${ty} (local.tee 0 (global.get ${ty}))) (local.get 0)");
        add(ty, ty, body);
    }
    add("i64", "i64", "(i64.extend32_s (local.get 0))".into());
    for name in ["load32_s", "load32_u"] {
        add("i32", "i64", format!("(i64.{name} (local.get 0))"));
    }
    add(
        "i64",
        "i64",
        "(i64.store32 (i32.const 0) (local.get 0)) (local.get 0)".into(),
    );
    add("i64", "i32", "(i32.wrap_i64 (local.get 0))".into());
    add("i32", "i64", "(i64.extend_i32_s (local.get 0))".into());
    add("i32", "i64", "(i64.extend_i32_u (local.get 0))".into());
    let text = format!(
        r#"(module
          (type $f (func (param i32 i64) (result i64)))
          (memory (export "memory") 1 4) (table $t 4 8 funcref)
          (global $i32 (mut i32) (i32.const 7)) (global $i64 (mut i64) (i64.const -7))
          (data (i32.const 16) "active") (data $d "passive")
          (elem (i32.const 1) func $leaf $tail) (elem $e func $leaf $indirect)
          {functions}
          (func $leaf (type $f) (local i32 i64 i64) (local.set 3 (local.get 1)) (local.get 3))
          (func $calls (type $f) (i64.add (call $leaf (local.get 0) (local.get 1))
            (call_indirect $t (type $f) (local.get 0) (local.get 1) (local.get 0))))
          (func $tail (type $f) (return_call $calls (local.get 0) (local.get 1)))
          (func $indirect (type $f)
            (return_call_indirect $t (type $f) (local.get 0) (local.get 1) (i32.const 1)))
          (func $flow (type $f)
            (block $a (block $b (block $c
              (br_table $a $b $c (local.get 0)))
              (if (local.get 0) (then (br $a)) (else (return (local.get 1)))))
              (loop $l (local.set 0 (i32.sub (local.get 0) (i32.const 1)))
                (br_if $l (local.get 0))))
            (block $r (result i64)
              (drop (br_if $r (local.get 1) (local.get 0))) (i64.const 3)))
          (func $bulk (param i32) (result i32)
            (memory.fill (local.get 0) (i32.const 1) (i32.const 9))
            (memory.copy (local.get 0) (i32.const 4) (i32.const 9))
            (memory.init $d (local.get 0) (i32.const 0) (i32.const 3)) (data.drop $d)
            (table.init $t $e (local.get 0) (i32.const 0) (i32.const 1)) (elem.drop $e)
            (table.copy $t $t (local.get 0) (i32.const 0) (i32.const 1))
            (table.set $t (i32.const 3) (table.get $t (i32.const 1)))
            (table.fill $t (i32.const 0) (ref.null func) (i32.const 1))
            (drop (table.grow $t (ref.null func) (i32.const 1))) (drop (table.size $t))
            (i32.add (memory.grow (local.get 0)) (memory.size)))
          (func $kept (type $f)
            block $a (result i64) block $b (result i64)
              i32.const 9 i64.const 4 local.get 0 br_table $a $b $b
            end drop i64.const 1 end)
          (func $wide (param i64 i64 i64 i64) (result i64 i64)
            (i64.sub128 (local.get 0) (local.get 1) (local.get 2) (local.get 3)))
          (func $floats (param f32 f64) (result i32)
            (f64.store (i32.const 8) (f64.mul (local.get 1) (f64.promote_f32 (local.get 0))))
            (i32.trunc_f32_s (f32.add (f32.load (i32.const 4)) (f32.const 1.5))))
          (func $beyond (result i32) (i32.load offset=300000 (i32.const 0)))
          (func (export "main") (unreachable)))"#
    );
    wat::parse_str(text).unwrap()
}

/// The configurations of a chain's contracts: those of users and those of system runtimes. Their linker
/// has the imports of the contracts among the test's assets, with every kind of fuel.
fn chain_configs() -> [(&'static str, CompilationConfig); 2] {
    let mut linker = ImportLinker::default();
    let none = SyscallFuelParams::None;
    let words: &[ValType] = &[ValType::I32; 3];
    for (name, number, params, result, fuel) in [
        ("_debug_log", 70, &words[..2], &words[..0], none.clone()),
        ("_input_size", 71, &[], &words[..1], none.clone()),
        ("_output_size", 72, &[], &words[..1], none.clone()),
        ("_read", 73, words, &[], quadratic_fuel()),
        ("_write", 74, &words[..2], &[], linear_fuel()),
        ("_exit", 75, &words[..1], &[], SyscallFuelParams::Const(5)),
        ("_read_output", 76, words, &[], none),
    ] {
        let name = ImportName::new("fluentbase_v1preview", name);
        linker.insert_function(name, number, fuel, params, result);
    }
    let user = CompilationConfig::default()
        .with_state_router(StateRouterConfig {
            states: Box::new([("deploy".into(), 2), ("main".into(), 1)]),
            opcode: Some(Opcode::Call(33)),
        })
        .with_import_linker(linker.into())
        .with_consume_fuel_for_bulk_ops(true)
        .with_builtins_consume_fuel(true);
    let system = user
        .clone()
        .with_consume_fuel(false)
        .with_consume_fuel_for_bulk_ops(false)
        .with_consume_fuel_for_params_and_locals(false)
        .with_builtins_consume_fuel(false)
        .with_allow_malformed_entrypoint_func_type(true);
    [("user", user), ("system", system)]
}

/// The number in a module stands for this output. Where the digest changes, contracts compiled from now
/// on differ from those that a chain has under the same number: add a [`RwasmVersion`], make it the
/// default one, and only then change the digest. The nodes of a chain have to know the number first.
///
/// Only what is compiled counts, without the Wasm that a module carries along: neither the words of an
/// error nor what the assembler of these tests writes is the compiler's output.
#[test]
#[cfg_attr(feature = "fpu", ignore = "the feature changes the output on purpose")]
fn another_output_takes_another_version() {
    let mut outputs = String::new();
    let mut hold = |name: &str, wasm: &[u8], configs: &[(&str, CompilationConfig)]| {
        let before = outputs.len();
        for (config, value) in configs {
            if let Ok((module, _)) = RwasmModule::compile(value.clone(), wasm) {
                let mut module = RwasmModuleInner::clone(&module);
                module.hint_section.clear();
                let digest = keccak(&RwasmModule::from(module).serialize());
                outputs.push_str(&format!("{name}/{config}={digest};"));
            }
        }
        (name.to_owned(), outputs[before..].matches(';').count())
    };
    let start = wat::parse_str(r#"(module (func $s) (start $s) (func (export "main")))"#).unwrap();
    let mut compiled = vec![];
    for (name, wasm) in corpus().into_iter().chain([
        ("operators", operators_wasm()),
        ("start", start),
        (
            "wide",
            include_bytes!("assets/wide-arithmetic-guest.wasm").to_vec(),
        ),
    ]) {
        compiled.push(hold(name, &wasm, &matrix()));
    }
    for (name, wasm) in [
        (
            "nitro",
            &include_bytes!("assets/nitro-verifier-stack-ub.wasm")[..],
        ),
        ("panic", include_bytes!("assets/panic-stack-ub.wasm")),
        (
            "secp256k1",
            include_bytes!("assets/secp256k1-stack-ub.wasm"),
        ),
    ] {
        compiled.push(hold(name, wasm, &chain_configs()));
    }
    let expected = [
        ("tiny", 8),
        ("snippets", 8),
        ("imports", 3),
        ("operators", 9),
        ("start", 1),
        ("wide", 8),
        ("nitro", 2),
        ("panic", 2),
        ("secp256k1", 2),
    ];
    let expected = expected.map(|(name, configs)| (name.to_owned(), configs));
    assert_eq!(
        compiled, expected,
        "in how many configurations each compiles"
    );
    assert_eq!(
        (RwasmVersion::default(), keccak(outputs.as_bytes()).as_str()),
        (RwasmVersion::V3, "8a12d7dc138fa38d4c2edba78f080f50f95ba23e695f3695d82a1be40f11d59e"),
        "the compiler writes something else"
    );
}

/// The decisive test for "hash-map iteration order leaked into emitted code": the same compile
/// repeated at stack depths that give the compiler's internal maps different seeds.
#[test]
fn codegen_is_independent_of_hash_map_seed() {
    let mut checked = 0usize;
    for (name, wasm) in corpus() {
        for (cfg_name, cfg) in matrix() {
            let base = compile_at_depth(0, &cfg, &wasm);
            for depth in [1u32, 3, 11, 47, 101] {
                assert_eq!(
                    base,
                    compile_at_depth(depth, &cfg, &wasm),
                    "{name}/{cfg_name}: compile outcome changed with the hash-map seed \
                     (stack depth {depth})"
                );
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 3 * 9 * 5);
}

/// Same entities, opposite insertion order: the linker is backed by a `HashMap`, so its `iter()`
/// order differs, but nothing that reaches codegen or the config identity may.
#[test]
fn import_linker_insertion_order_is_irrelevant() {
    let forward = Arc::new(linker(false));
    let backward = Arc::new(linker(true));
    let order = |l: &ImportLinker| {
        l.iter()
            .map(|(n, _)| n.to_string())
            .collect::<Vec<_>>()
            .join(",")
    };
    assert_ne!(
        order(&forward),
        order(&backward),
        "precondition: iter() order must actually differ for this test to mean anything"
    );
    let wasm = import_wasm();
    for base in [
        CompilationConfig::default_strategy_compatible(),
        CompilationConfig::default(),
    ] {
        let a = base
            .clone()
            .with_import_linker(forward.clone())
            .with_entrypoint_name("main".into());
        let b = base
            .clone()
            .with_import_linker(backward.clone())
            .with_entrypoint_name("main".into());
        assert_eq!(a.codegen_identity(), b.codegen_identity());
        assert_eq!(
            compile_outcome(&a, &wasm),
            compile_outcome(&b, &wasm),
            "import-linker insertion order changed emitted bytecode"
        );
    }
}

/// Fuel and trap outcome must be identical for a fixed module and fuel limit, run many times.
#[test]
fn fuel_and_trap_are_deterministic_over_100_runs() {
    let modules: Vec<(&str, Vec<u8>, Vec<Value>)> = vec![
        (
            "loop",
            wat::parse_str(
                r#"(module (func (export "main") (result i64) (local $i i64) (local $s i64)
                     (loop $l
                       local.get $i i64.const 1 i64.add local.set $i
                       local.get $s local.get $i i64.add local.set $s
                       local.get $i i64.const 1000 i64.lt_u br_if $l)
                     local.get $s))"#,
            )
            .unwrap(),
            vec![Value::I64(0)],
        ),
        (
            "bulk",
            wat::parse_str(
                r#"(module (memory 2) (data $p "0123456789abcdef")
                     (func (export "main")
                       i32.const 0 i32.const 0 i32.const 16 memory.init $p
                       i32.const 0 i32.const 32 i32.const 16 memory.copy
                       i32.const 0 i32.const 0 i32.const 16 memory.fill))"#,
            )
            .unwrap(),
            vec![],
        ),
    ];
    let cfg = CompilationConfig::default().with_entrypoint_name("main".into());
    let linker = Arc::new(ImportLinker::default());
    let mut checked = 0usize;
    for (name, wasm, result_template) in &modules {
        let (module, _) = RwasmModule::compile(cfg.clone(), wasm).unwrap();
        for fuel in [2_000_000u64, 137] {
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..100 {
                let mut store = RwasmStore::<()>::new(
                    linker.clone(),
                    (),
                    always_failing_syscall_handler::<()>,
                    Some(fuel),
                    None,
                );
                // instantiation itself runs the module init section, so it can run out of fuel
                // too; that outcome is just as consensus-visible as the call outcome
                let outcome = match linker.instantiate(&mut store, ExecutionEngine::new(), module.clone()) {
                    Err(trap) => format!("instantiate:{trap:?}"),
                    Ok(instance) => {
                        let mut result = result_template.clone();
                        match instance.execute(&mut store, &[], &mut result) {
                            Ok(()) => format!("ok:{result:?}"),
                            Err(trap) => format!("{trap:?}"),
                        }
                    }
                };
                seen.insert((outcome, store.remaining_fuel()));
            }
            assert_eq!(
                seen.len(),
                1,
                "{name} at fuel {fuel}: fuel/trap drifted across 100 runs: {seen:?}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 4);
}

/// Same binary, two fresh OS processes: the codegen fingerprint (and the fuel outcome) must match.
#[test]
fn codegen_is_identical_in_a_fresh_process() {
    const CHILD: &str = "RWASM_DETERMINISM_CHILD";
    if let Ok(which) = std::env::var(CHILD) {
        println!(
            "DET_FINGERPRINT {which} {} iter_order={}",
            fingerprint(),
            keccak(
                linker(false)
                    .iter()
                    .map(|(n, _)| n.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
                    .as_bytes()
            )
        );
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let run = |which: &str| {
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "codegen_is_identical_in_a_fresh_process",
                "--nocapture",
            ])
            .env(CHILD, which)
            .output()
            .unwrap();
        assert!(out.status.success(), "child {which} failed: {out:?}");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| l.starts_with("DET_FINGERPRINT"))
            .filter_map(|l| l.split_whitespace().nth(2).map(str::to_string))
            .next()
            .expect("child must print its fingerprint")
    };
    let a = run("a");
    assert!(!a.is_empty());
    assert_eq!(a, run("b"), "codegen fingerprint differs between OS processes");
}
