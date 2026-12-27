//! The limits of the stack: whatever fits them must run on the v2 machine and as code that Wasmtime
//! compiles alike.

use rwasm::{CompilationConfig, ExecutionEngine, ImportLinker, RwasmModule, RwasmStore, Value};

#[test]
fn test_stack_overflow_number_of_params() -> anyhow::Result<()> {
    let wat = r#"
(module
  (type (;0;) (func (param i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i32)))
  (func (;0;) (export "main") (type 0) (param i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i32)
    global.get 0
    i32.eqz
    if  ;; label = @1
      unreachable
    end
    global.get 0
    i32.const 1
    i32.sub
    global.set 0)
  (global (;0;) (mut i32) (i32.const 1000))
  (export "" (func 0)))
    "#;
    let wasm_binary = wat::parse_str(wat)?;
    let config = CompilationConfig::default()
        .with_entrypoint_name("main".into())
        .with_allow_malformed_entrypoint_func_type(true);
    let (rwasm_module, _) = RwasmModule::compile(config, &wasm_binary)?;
    println!("{}", rwasm_module);
    let mut store = RwasmStore::<()>::default();
    let instance =
        ImportLinker::default().instantiate(&mut store, ExecutionEngine::new(), rwasm_module)?;
    let mut params = vec![Value::I64(0); 18];
    params.push(Value::I32(0));
    let mut result = [];
    instance.execute(&mut store, &params, &mut result)?;
    Ok(())
}

#[test]
fn test_stack_overflow_32_params() -> anyhow::Result<()> {
    let wat = r#"
(module
  (type (;0;) (func (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)))
  (func (;0;) (export "main") (type 0) (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    global.get 0
    i32.eqz
    if  ;; label = @1
      unreachable
    end
    global.get 0
    i32.const 1
    i32.sub
    global.set 0)
  (global (;0;) (mut i32) (i32.const 1000))
  (export "" (func 0)))
    "#;
    let wasm_binary = wat::parse_str(wat)?;
    let config = CompilationConfig::default()
        .with_entrypoint_name("main".into())
        .with_allow_malformed_entrypoint_func_type(true);
    let (rwasm_module, _) = RwasmModule::compile(config, &wasm_binary)?;
    println!("{}", rwasm_module);
    let mut store = RwasmStore::<()>::default();
    let instance =
        ImportLinker::default().instantiate(&mut store, ExecutionEngine::new(), rwasm_module)?;
    let params = vec![Value::I32(0); 32];
    let mut result = [];
    instance.execute(&mut store, &params, &mut result)?;
    Ok(())
}

#[test]
fn test_stack_overflow_33_params() -> anyhow::Result<()> {
    let wat = r#"
(module
  (type (;0;) (func (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)))
  (func (;0;) (export "main") (type 0) (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    global.get 0
    i32.eqz
    if  ;; label = @1
      unreachable
    end
    global.get 0
    i32.const 1
    i32.sub
    global.set 0)
  (global (;0;) (mut i32) (i32.const 1000))
  (export "" (func 0)))
    "#;
    let wasm_binary = wat::parse_str(wat)?;
    let config = CompilationConfig::default()
        .with_entrypoint_name("main".into())
        .with_allow_malformed_entrypoint_func_type(true);
    let (rwasm_module, _) = RwasmModule::compile(config, &wasm_binary)?;
    println!("{}", rwasm_module);
    let mut store = RwasmStore::<()>::default();
    let instance =
        ImportLinker::default().instantiate(&mut store, ExecutionEngine::new(), rwasm_module)?;
    let params = vec![Value::I32(0); 33];
    let mut result = [];
    instance.execute(&mut store, &params, &mut result)?;
    Ok(())
}

#[cfg(feature = "wasmtime")]
mod common;

/// The v2 machine and the code that Wasmtime compiles hold the limits of the stack each in its own
/// way, and must end every run alike.
#[cfg(feature = "wasmtime")]
mod strategy {
    use crate::common::registers::{Both, FUEL};
    use rwasm::{ImportLinker, TrapCode, Value};

    /// Runs `main` on both: `(machine, outcome)` in the order v2, Wasmtime.
    pub fn both(
        wasm: &[u8],
        params: &[Value],
        result: Value,
    ) -> Vec<(&'static str, Result<Value, TrapCode>)> {
        let no_import = |_: &[Value], _: &mut [Value]| Err(TrapCode::UnknownExternalFunction);
        Both::new(wasm, ImportLinker::default(), no_import)
            .expect("the module compiles")
            .run(params, &[result], FUEL)
            .map(|(name, ended)| (name, ended.end.map(|mut results| results.remove(0))))
            .into()
    }
}

#[cfg(feature = "wasmtime")]
mod i64_operators {
    //! An `i64` operator is one operation and takes nothing of the stack: the largest frame can end
    //! with one.

    use super::strategy::both;
    use rwasm::{v2::MAX_STACK_SLOTS, Value};

    /// `main` computes `op` of 91 in memory and 7, with `locals` i32 locals below the two i64
    /// operands.
    fn module(op: &str, locals: usize) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1) (data (i32.const 0) "\5b")
                (func (export "main") (result i64) {locals}
                  (i64.load (i32.const 0)) (i64.load (i32.const 0)) {op}))"#,
            locals = "(local i32)".repeat(locals)
        ))
        .unwrap()
    }

    #[test]
    fn an_operator_in_the_largest_frame_runs_on_both() {
        let ops = [
            ("i64.add", 182),
            ("i64.mul", 8281),
            ("i64.div_u", 1),
            ("i64.rem_u", 0),
            ("i64.div_s", 1),
            ("i64.rem_s", 0),
        ];
        for (op, expected) in ops {
            let outcomes = both(&module(op, MAX_STACK_SLOTS - 4), &[], Value::I64(-1));
            let expected = Ok(Value::I64(expected));
            assert!(
                outcomes.iter().all(|(_, outcome)| *outcome == expected),
                "{op}: {outcomes:?}"
            );
        }
    }
}

#[cfg(feature = "wasmtime")]
mod value_stack_window {
    //! Params, locals and operands share the registers, and a call of the host at the last of them
    //! reuses those of its params.

    use crate::common::registers::{Both, FUEL};
    use rwasm::{
        v2::{self, MAX_STACK_SLOTS},
        CompilationError, ImportLinker, ImportName, SyscallFuelParams, TrapCode, Value,
    };
    use wasmparser::ValType;

    #[test]
    fn params_count_towards_the_registers() {
        const PARAMS: usize = 100;
        let types = [
            ("i32", Value::I32(0), 1),
            ("i64", Value::I64(0), 2),
            ("f64", Value::F64(0.0.into()), 2),
        ];
        for (ty, zero, width) in types {
            for registers in [MAX_STACK_SLOTS - 1, MAX_STACK_SLOTS, MAX_STACK_SLOTS + 1] {
                let locals = registers - PARAMS * width - 1;
                let wasm = wat::parse_str(format!(
                    r#"(module (func (export "main") {} (result i32) {} (i32.const 42)))"#,
                    format!("(param {ty})").repeat(PARAMS),
                    "(local i32)".repeat(locals)
                ))
                .unwrap();
                let no_import =
                    |_: &[Value], _: &mut [Value]| Err(TrapCode::UnknownExternalFunction);
                match Both::new(&wasm, ImportLinker::default(), no_import) {
                    Ok(both) => {
                        assert!(registers <= MAX_STACK_SLOTS);
                        let params = vec![zero.clone(); PARAMS];
                        for (name, ended) in both.run(&params, &[Value::I32(-1)], FUEL) {
                            assert_eq!(ended.end, Ok(vec![Value::I32(42)]), "{name}");
                        }
                    }
                    Err(refused) => {
                        assert!(registers > MAX_STACK_SLOTS, "{refused:?}");
                        let too_many = |error: &v2::Error| {
                            matches!(error, v2::Error::TooManyRegisters { function: 0, registers }
                                if *registers == MAX_STACK_SLOTS + 1)
                        };
                        assert!(too_many(&refused.registers), "{refused:?}");
                        let CompilationError::Registers(error) = &refused.wasmtime else {
                            panic!("{refused:?}");
                        };
                        assert!(too_many(error), "{refused:?}");
                    }
                }
            }
        }
    }

    /// The results of a host call replace its params even when these are the last registers.
    #[test]
    fn a_host_call_at_the_last_registers_reuses_its_params() {
        let wasm = wat::parse_str(format!(
            r#"(module
            (import "env" "s" (func $s (param i64 i32) (result i64)))
            (func (export "main") (result i64) {}
                i64.const 0x123456789abcdef0 i32.const 7 call $s))"#,
            "(local i32)".repeat(MAX_STACK_SLOTS - 3)
        ))
        .unwrap();
        let mut linker = ImportLinker::default();
        linker.insert_function(
            ImportName::new("env", "s"),
            1,
            SyscallFuelParams::default(),
            &[ValType::I64, ValType::I32],
            &[ValType::I64],
        );
        let host = |params: &[Value], results: &mut [Value]| {
            assert_eq!(params, [Value::I64(0x123456789abcdef0), Value::I32(7)]);
            results[0] = params[0].clone();
            Ok(())
        };
        let both = Both::new(&wasm, linker, host).unwrap();
        for (name, ended) in both.run(&[], &[Value::I64(0)], FUEL) {
            assert_eq!(
                ended.end,
                Ok(vec![Value::I64(0x123456789abcdef0)]),
                "{name}"
            );
        }
    }
}

#[cfg(feature = "wasmtime")]
mod stack_limits {
    //! A run ends where `N_MAX_RECURSION_DEPTH` calls are open, one of the host included, or where
    //! the frames on the call chain no longer fit `MAX_STACK_SLOTS` registers. An `i64` operator
    //! takes nothing of either, a host call no registers.

    use super::strategy::both;
    use crate::common::registers::{Both, FUEL};
    use rwasm::{
        v2::MAX_STACK_SLOTS, ImportLinker, ImportName, TrapCode, Value, N_MAX_RECURSION_DEPTH,
    };
    use rwasm_fuel_policy::{LinearFuelParams, SyscallFuelParams};
    use wasmparser::ValType;

    /// `main(n)` recurses `n` deep: `f(n) = n == 0 ? 0 : 1 + f(n - 1)`.
    fn recursion() -> Vec<u8> {
        wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (func $f (param i32) (result i32)
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (i32.add (i32.const 1) (call $f (i32.sub (local.get 0) (i32.const 1)))))))
                (func (export "main") (param i32) (result i32) (call $f (local.get 0))))"#,
        )
        .unwrap()
    }

    /// Like [`recursion`], through `call_indirect`.
    fn indirect_recursion() -> Vec<u8> {
        wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (type $t (func (param i32) (result i32)))
                (table 1 funcref)
                (elem (i32.const 0) $f)
                (func $f (type $t)
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (i32.add (i32.const 1)
                      (call_indirect (type $t) (i32.sub (local.get 0) (i32.const 1)) (i32.const 0))))))
                (func (export "main") (param i32) (result i32) (call $f (local.get 0))))"#,
        )
        .unwrap()
    }

    /// `main(n)` recurses `n` deep through `return_call`, which pushes no frame.
    fn tail_recursion() -> Vec<u8> {
        wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (func $f (param i32) (result i32)
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (return_call $f (i32.sub (local.get 0) (i32.const 1))))))
                (func (export "main") (param i32) (result i32) (call $f (local.get 0))))"#,
        )
        .unwrap()
    }

    /// `main(n)` recurses `n` deep through `return_call`, after a plain `call` in every frame:
    /// the call leaves the callee's counters in the store, the tail call must publish the
    /// caller's own again.
    fn call_then_tail_recursion() -> Vec<u8> {
        wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (func $g (result i32) (i32.const 1))
                (func $f (param i32) (result i32)
                  (drop (call $g))
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (return_call $f (i32.sub (local.get 0) (i32.const 1))))))
                (func (export "main") (param i32) (result i32) (call $f (local.get 0))))"#,
        )
        .unwrap()
    }

    /// The same chain through `return_call_indirect`.
    fn call_then_tail_indirect_recursion() -> Vec<u8> {
        wat::parse_str(
            r#"(module
                (memory (export "memory") 1)
                (type $t (func (param i32) (result i32)))
                (table 1 funcref)
                (elem (i32.const 0) $f)
                (func $g (result i32) (i32.const 1))
                (func $f (type $t)
                  (drop (call $g))
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.const 0))
                    (else (return_call_indirect (type $t)
                      (i32.sub (local.get 0) (i32.const 1)) (i32.const 0)))))
                (func (export "main") (param i32) (result i32) (call $f (local.get 0))))"#,
        )
        .unwrap()
    }

    /// `main(n)` recurses `n` deep and runs `91 op 7` in the innermost frame, returning the
    /// result's low word.
    fn recursion_then_i64(op: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(module
                (memory (export "memory") 1)
                (func $f (param i32) (result i32)
                  (if (result i32) (i32.eqz (local.get 0))
                    (then (i32.wrap_i64 ({op} (i64.const 91) (i64.const 7))))
                    (else (call $f (i32.sub (local.get 0) (i32.const 1))))))
                (func (export "main") (param i32) (result i32) (call $f (local.get 0))))"#
        ))
        .unwrap()
    }

    /// Both must stop a recursion at the same depth: `N_MAX_RECURSION_DEPTH` calls.
    #[test]
    fn recursion_depth_limit_is_the_same_on_both() {
        for (kind, wasm) in [
            ("call", recursion()),
            ("call_indirect", indirect_recursion()),
        ] {
            // `main` itself is the first frame, so a depth of limit - 1 fills the chain exactly
            let deepest = N_MAX_RECURSION_DEPTH as i32 - 1;
            let control = both(&wasm, &[Value::I32(deepest)], Value::I32(0));
            assert!(
                control
                    .iter()
                    .all(|(_, outcome)| *outcome == Ok(Value::I32(deepest))),
                "{kind} control, depth {deepest}: {control:?}"
            );
            let mut divergences = Vec::new();
            for depth in [deepest + 1, 2000, 4000] {
                let outcomes = both(&wasm, &[Value::I32(depth)], Value::I32(0));
                if outcomes
                    .iter()
                    .any(|(_, outcome)| *outcome != Err(TrapCode::StackOverflow))
                {
                    divergences.push(format!("{kind} depth {depth}: {outcomes:?}"));
                }
            }
            assert!(
                divergences.is_empty(),
                "a recursion past N_MAX_RECURSION_DEPTH must trap StackOverflow on both:\n{}",
                divergences.join("\n")
            );
        }
    }

    /// A tail call replaces the caller's frame, so it never reaches the depth limit.
    #[test]
    fn tail_calls_do_not_count_towards_the_recursion_limit() {
        let depth = 100 * N_MAX_RECURSION_DEPTH as i32;
        let outcomes = both(&tail_recursion(), &[Value::I32(depth)], Value::I32(-1));
        assert!(
            outcomes
                .iter()
                .all(|(_, outcome)| *outcome == Ok(Value::I32(0))),
            "a tail-recursive chain must run on both: {outcomes:?}"
        );
    }

    /// A tail call after a plain call in the same frame still replaces that frame. On Wasmtime
    /// the plain call publishes the callee's depth and base to the store and nothing restores
    /// them, so the tail call has to publish the caller's own counters again; before
    /// `wasmtime-rwasm` 45.0.0-rwasm.4 it did not, and every iteration of such a loop counted
    /// as one more frame until the depth limit trapped.
    #[test]
    fn tail_calls_after_a_call_do_not_count_towards_the_recursion_limit() {
        let depth = 100 * N_MAX_RECURSION_DEPTH as i32;
        for (kind, wasm) in [
            ("return_call", call_then_tail_recursion()),
            ("return_call_indirect", call_then_tail_indirect_recursion()),
        ] {
            let outcomes = both(&wasm, &[Value::I32(depth)], Value::I32(-1));
            assert!(
                outcomes
                    .iter()
                    .all(|(_, outcome)| *outcome == Ok(Value::I32(0))),
                "{kind} after a call must run on both: {outcomes:?}"
            );
        }
    }

    /// An `i64` operator is no call, so it runs in the deepest function.
    #[test]
    fn i64_operators_do_not_count_towards_the_recursion_limit() {
        // (operator, the low word of `91 op 7`)
        for (op, expected) in [("i64.mul", 637), ("i64.div_s", 13), ("i64.rem_u", 0)] {
            let wasm = recursion_then_i64(op);
            // `f(0)` runs `n + 1` calls deep
            let deepest = N_MAX_RECURSION_DEPTH as i32 - 1;
            for (depth, expected) in [
                (deepest, Ok(Value::I32(expected))),
                (deepest + 1, Err(TrapCode::StackOverflow)),
            ] {
                let outcomes = both(&wasm, &[Value::I32(depth)], Value::I32(-1));
                assert!(
                    outcomes.iter().all(|(_, outcome)| *outcome == expected),
                    "{op} at depth {depth}: {outcomes:?}"
                );
            }
        }
    }

    /// Both must stop a call chain when its frames exceed the registers: those of `main` below the
    /// call, and of `$g` its locals and the one of its result.
    #[test]
    fn the_registers_of_a_call_chain_are_limited_alike() {
        let nested = |outer: usize, inner: usize| {
            wat::parse_str(format!(
                r#"(module
                    (memory (export "memory") 1)
                    (func $g (result i32) (local {inner}) (i32.const 7))
                    (func (export "main") (result i32) (local {outer}) (call $g)))"#,
                inner = "i32 ".repeat(inner),
                outer = "i32 ".repeat(outer),
            ))
            .unwrap()
        };
        const OUTER: usize = 4000;
        let inner = MAX_STACK_SLOTS - OUTER - 1;
        for (inner, expected) in [
            (inner, Ok(Value::I32(7))),
            (inner + 1, Err(TrapCode::StackOverflow)),
            (5000, Err(TrapCode::StackOverflow)),
        ] {
            let outcomes = both(&nested(OUTER, inner), &[], Value::I32(0));
            assert!(
                outcomes.iter().all(|(_, outcome)| *outcome == expected),
                "{inner} locals, expected {expected:?}: {outcomes:?}"
            );
        }
    }

    /// A host call at the end of the registers runs whatever its price is made of, and both charge
    /// it alike, down to the last unit.
    #[test]
    fn a_metered_host_call_takes_no_registers() {
        let module = |outer: usize, inner: usize| {
            wat::parse_str(format!(
                r#"(module
                    (import "env" "s" (func $s (param i32) (result i32)))
                    (memory (export "memory") 1)
                    (func $g (result i32) (local {inner}) (call $s (i32.const 5)))
                    (func (export "main") (result i32) (local {outer}) (call $g)))"#,
                inner = "i32 ".repeat(inner),
                outer = "i32 ".repeat(outer),
            ))
            .unwrap()
        };
        let mut linker = ImportLinker::default();
        linker.insert_function(
            ImportName::new("env", "s"),
            1,
            SyscallFuelParams::LinearFuel(LinearFuelParams {
                base_fuel: 10,
                param_index: 1,
                word_cost: 1,
            }),
            &[ValType::I32],
            &[ValType::I32],
        );
        let increment = |params: &[Value], results: &mut [Value]| {
            results[0] = Value::I32(params[0].i32().unwrap() + 1);
            Ok(())
        };
        const OUTER: usize = 4000;
        let inner = MAX_STACK_SLOTS - OUTER - 1;
        for (inner, expected) in [
            (inner, Ok(vec![Value::I32(6)])),
            (inner + 1, Err(TrapCode::StackOverflow)),
        ] {
            let both = Both::new(&module(OUTER, inner), linker.clone(), increment).unwrap();
            let run = |fuel| {
                let [(_, v2), (_, wasmtime)] = both.run(&[], &[Value::I32(-1)], fuel);
                assert_eq!(v2, wasmtime, "{inner} locals with {fuel}");
                v2
            };
            let ended = run(FUEL);
            assert_eq!(ended.end, expected, "{inner} locals");
            // the last charge is that of the call, or of the function that does not fit
            let taken = FUEL - ended.fuel.unwrap();
            assert_eq!(run(taken).end, expected, "{inner} locals");
            assert_eq!(
                run(taken - 1).end,
                Err(TrapCode::OutOfFuel),
                "{inner} locals"
            );
        }
    }
}

/// Blocks in dead code used to push their results onto the emulated stack with nothing ever
/// popping them, so every dead block raised the function's `StackCheck` reservation: a deep
/// recursion then overflowed the rwasm value stack while the Wasmtime backend ran it, and enough
/// dead blocks made a valid module fail with `StackHeightExceeded`.
#[test]
fn dead_code_does_not_grow_the_stack_reservation() {
    use rwasm::{for_each_strategy, Opcode};

    /// `$f(n)` recurses `n` deep; `dead_blocks` blocks follow its `return`.
    fn after_return(dead_blocks: usize) -> Vec<u8> {
        let dead = "(block (result i32) unreachable) ".repeat(dead_blocks);
        wat::parse_str(format!(
            r#"(module
                (func $f (export "main") (param i32) (result i32)
                  (if (result i32) (local.get 0)
                    (then (i32.add (call $f (i32.sub (local.get 0) (i32.const 1))) (i32.const 1)))
                    (else (i32.const 0)))
                  return
                  {dead}
                  unreachable))"#
        ))
        .unwrap()
    }
    /// The blocks are reachable per validation, but nothing leaves the first one.
    fn after_dead_block(dead_blocks: usize) -> Vec<u8> {
        let dead = "(block (result i32) unreachable) ".repeat(dead_blocks);
        wat::parse_str(format!(
            r#"(module (func (export "main") (result i32) {dead} unreachable))"#
        ))
        .unwrap()
    }
    let config =
        CompilationConfig::default_strategy_compatible().with_entrypoint_name("main".into());
    let stack_checks = |wasm: &[u8]| {
        let (module, _) = RwasmModule::compile(config.clone(), wasm).unwrap();
        module
            .code_section
            .iter()
            .filter_map(|opcode| match opcode {
                Opcode::StackCheck(slots) => Some(*slots),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // the reservation is the real peak whatever the amount of dead code
    assert_eq!(
        stack_checks(&after_return(4000)),
        stack_checks(&after_return(0))
    );
    assert_eq!(
        stack_checks(&after_dead_block(4000)),
        stack_checks(&after_dead_block(1))
    );
    assert!(RwasmModule::compile(config.clone(), &after_return(40_000)).is_ok());
    // a recursion of 500 frames completes on both strategies
    let outcomes = for_each_strategy(
        |strategy| {
            let mut executor = strategy.create_executor(
                Default::default(),
                (),
                rwasm::always_failing_syscall_handler,
                None,
                None,
            )?;
            let mut result = [Value::I32(0)];
            Ok(executor
                .execute("main", &[Value::I32(500)], &mut result)
                .map(|()| result[0].clone()))
        },
        config,
        &after_return(4000),
    )
    .unwrap();
    assert_eq!(outcomes, [Ok(Value::I32(500)), Ok(Value::I32(500))]);
}
