//! Where the stack of the open calls ends: its two limits are those of compiled code, whatever
//! takes the last of it.

mod common;

use common::{no_host, Both, FUEL};
use rwasm::{ImportLinker, TrapCode, Value};

/// How `main` ends.
fn both(wasm: &[u8], params: &[Value], result: Value) -> Result<Value, TrapCode> {
    let both = Both::new(wasm, ImportLinker::default()).expect("the module compiles");
    let ended = both.run(no_host, params, &[result], Some(FUEL));
    ended.end.map(|mut results| results.remove(0))
}

mod i64_operators {
    //! An `i64` operator is one operation and takes nothing of the stack: the largest frame can end
    //! with one.

    use super::both;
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
            let ended = both(&module(op, MAX_STACK_SLOTS - 4), &[], Value::I64(-1));
            assert_eq!(ended, Ok(Value::I64(expected)), "{op}");
        }
    }
}

mod value_stack_window {
    //! Params, locals and operands share the registers, and a call of the host at the last of them
    //! reuses those of its params.

    use crate::common::{no_host, Both, HostFunction, FUEL};
    use rwasm::{
        v2::{self, MAX_STACK_SLOTS},
        ImportLinker, ImportName, SyscallFuelParams, Value,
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
                match Both::new(&wasm, ImportLinker::default()) {
                    Ok(both) => {
                        assert!(registers <= MAX_STACK_SLOTS);
                        let params = vec![zero.clone(); PARAMS];
                        let ended = both.run(no_host, &params, &[Value::I32(-1)], Some(FUEL));
                        assert_eq!(ended.end, Ok(vec![Value::I32(42)]), "{ty}");
                    }
                    Err(refused) => {
                        assert_eq!(registers, MAX_STACK_SLOTS + 1, "{refused}");
                        assert!(
                            matches!(refused, v2::Error::TooManyRegisters { function: 0, registers }
                                if registers == MAX_STACK_SLOTS + 1),
                            "{refused}"
                        );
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
        let host: HostFunction = |_, params, results| {
            results[0] = params[0].clone();
            Ok(())
        };
        let both = Both::new(&wasm, linker).unwrap();
        let ended = both.run(host, &[], &[Value::I64(0)], Some(FUEL));
        let long = Value::I64(0x123456789abcdef0);
        assert_eq!(ended.calls, [(1, vec![long.clone(), Value::I32(7)])]);
        assert_eq!(ended.end, Ok(vec![long]));
    }
}

mod stack_limits {
    //! A run ends where `N_MAX_RECURSION_DEPTH` calls are open, one of the host included, or where
    //! the frames on the call chain no longer fit `MAX_STACK_SLOTS` registers. An `i64` operator
    //! takes nothing of either, a host call no registers.

    use super::both;
    use crate::common::{Both, HostFunction, FUEL};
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
            let ended = both(&wasm, &[Value::I32(deepest)], Value::I32(0));
            assert_eq!(ended, Ok(Value::I32(deepest)), "{kind}");
            for depth in [deepest + 1, 2000, 4000] {
                let ended = both(&wasm, &[Value::I32(depth)], Value::I32(0));
                assert_eq!(ended, Err(TrapCode::StackOverflow), "{kind} {depth}");
            }
        }
    }

    /// A tail call replaces the caller's frame, so it never reaches the depth limit.
    #[test]
    fn tail_calls_do_not_count_towards_the_recursion_limit() {
        let depth = 100 * N_MAX_RECURSION_DEPTH as i32;
        let ended = both(&tail_recursion(), &[Value::I32(depth)], Value::I32(-1));
        assert_eq!(ended, Ok(Value::I32(0)));
    }

    /// A tail call after a plain call in the same frame still replaces that frame: the counters that
    /// the call left are not those of the caller.
    #[test]
    fn tail_calls_after_a_call_do_not_count_towards_the_recursion_limit() {
        let depth = 100 * N_MAX_RECURSION_DEPTH as i32;
        for (kind, wasm) in [
            ("return_call", call_then_tail_recursion()),
            ("return_call_indirect", call_then_tail_indirect_recursion()),
        ] {
            let ended = both(&wasm, &[Value::I32(depth)], Value::I32(-1));
            assert_eq!(ended, Ok(Value::I32(0)), "{kind}");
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
                let ended = both(&wasm, &[Value::I32(depth)], Value::I32(-1));
                assert_eq!(ended, expected, "{op} at depth {depth}");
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
            let ended = both(&nested(OUTER, inner), &[], Value::I32(0));
            assert_eq!(ended, expected, "{inner} locals");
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
        let increment: HostFunction = |_, params, results| {
            results[0] = Value::I32(params[0].i32().unwrap() + 1);
            Ok(())
        };
        const OUTER: usize = 4000;
        let inner = MAX_STACK_SLOTS - OUTER - 1;
        for (inner, expected) in [
            (inner, Ok(vec![Value::I32(6)])),
            (inner + 1, Err(TrapCode::StackOverflow)),
        ] {
            let both = Both::new(&module(OUTER, inner), linker.clone()).unwrap();
            let run = |fuel| both.run(increment, &[], &[Value::I32(-1)], Some(fuel));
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
