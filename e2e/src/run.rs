use super::{error::TestError, profile::LeftOut, TestContext, TestDescriptor};
use anyhow::Result;
use rwasm::{ExternRef, FuncRef, TrapCode, Value, F32, F64};
use wast::{
    core::{AbstractHeapType, HeapType, NanPattern, WastRetCore},
    lexer::Lexer,
    parser::ParseBuffer,
    token::Span,
    QuoteWat, Wast, WastDirective, WastExecute, WastInvoke, WastRet, Wat,
};

/// Runs the Wasm test spec identified by the given name, which leaves out no more and no less than
/// `left_out`.
pub fn run_wasm_spec_test(name: &str, left_out: LeftOut) {
    let test = TestDescriptor::new(name);
    let mut context = TestContext::new(&test);

    let mut lexer = Lexer::new(test.file());
    lexer.allow_confusing_unicode(true);
    let parse_buffer = match ParseBuffer::new_with_lexer(lexer) {
        Ok(buffer) => buffer,
        Err(error) => panic!(
            "failed to create ParseBuffer for {}: {}",
            test.path(),
            error
        ),
    };
    let wast = match wast::parser::parse(&parse_buffer) {
        Ok(wast) => wast,
        Err(error) => panic!(
            "failed to parse `.wast` spec test file for {}: {}",
            test.path(),
            error
        ),
    };

    execute_directives(wast, &mut context).unwrap_or_else(|error| {
        panic!(
            "{}: failed to execute `.wast` directive: {}",
            test.path(),
            error
        )
    });

    println!("profiles: {:#?}", context.profile());
    assert_eq!(*context.profile().left_out(), left_out, "{name}");
}

fn execute_directives(wast: Wast, test_context: &mut TestContext) -> Result<()> {
    'outer: for directive in wast.directives {
        let span = directive.span();
        test_context.profile().bump_directives();
        match directive {
            WastDirective::Module(QuoteWat::Wat(Wat::Module(module))) => {
                module_compilation_succeeds(test_context, span, module);
                test_context.profile().bump_module();
            }
            WastDirective::Module(_) => {
                test_context.profile().bump_quote_module();
                // For the purpose of testing `rwasm` we are not
                // interested in parsing `.wat` files, therefore
                // we silently ignore this case for now.
                // This might change once rwasm supports `.wat` files.
                continue 'outer;
            }
            WastDirective::AssertMalformed {
                span,
                module: QuoteWat::Wat(Wat::Module(module)),
                message,
            } => {
                test_context.profile().bump_assert_malformed();
                module_compilation_fails(test_context, span, module, message);
            }
            WastDirective::AssertMalformed { .. } => {
                test_context.profile().bump_assert_malformed();
            }
            WastDirective::AssertInvalid {
                span,
                module,
                message,
            } => {
                test_context.profile().bump_assert_invalid();
                let module = match extract_module(module) {
                    Some(module) => module,
                    None => continue 'outer,
                };
                module_compilation_fails(test_context, span, module, message);
            }
            WastDirective::Register { span, name, module } => {
                test_context.profile().bump_register();
                let module_name = module.map(|id| id.name());
                let instance = test_context
                    .instance_by_name_or_last(module_name)
                    .unwrap_or_else(|error| {
                        panic!(
                            "{}: failed to load module: {}",
                            test_context.spanned(span),
                            error
                        )
                    });
                test_context.register_instance(name, instance);
            }
            WastDirective::Invoke(wast_invoke) => {
                let span = wast_invoke.span;
                test_context.profile().bump_invoke();
                let invoked = execute_wast_invoke(test_context, span, wast_invoke);
                if is_left_out(test_context, &invoked) {
                    continue 'outer;
                }
                invoked.unwrap_or_else(|error| {
                    panic!(
                        "{}: failed to invoke `.wast` directive: {}",
                        test_context.spanned(span),
                        error
                    )
                });
            }
            WastDirective::AssertTrap {
                span,
                exec,
                message,
            } => {
                test_context.profile().bump_assert_trap();
                let executed = execute_wast_execute(test_context, span, exec);
                if is_left_out(test_context, &executed) {
                    continue 'outer;
                }
                match executed {
                    Ok(results) => panic!(
                        "{}: expected to trap with message '{}' but succeeded with: {:?}",
                        test_context.spanned(span),
                        message,
                        results
                    ),
                    Err(error) => assert_trap(test_context, span, error, message),
                }
            }
            WastDirective::AssertReturn {
                span,
                exec,
                results: expected,
            } => {
                test_context.profile().bump_assert_return();
                let executed = execute_wast_execute(test_context, span, exec);
                if is_left_out(test_context, &executed) {
                    continue 'outer;
                }
                let results = executed.unwrap_or_else(|error| {
                    panic!(
                        "{}: encountered unexpected failure to execute `AssertReturn`: {}",
                        test_context.spanned(span),
                        error
                    )
                });
                assert_results(test_context, span, &results, &expected);
            }
            WastDirective::AssertExhaustion {
                span,
                call,
                message,
            } => {
                test_context.profile().bump_assert_exhaustion();
                let invoked = execute_wast_invoke(test_context, span, call);
                if is_left_out(test_context, &invoked) {
                    continue 'outer;
                }
                match invoked {
                    Ok(results) => {
                        panic!(
                            "{}: expected to fail due to resource exhaustion '{}' but succeeded with: {:?}",
                            test_context.spanned(span),
                            message,
                            results
                        )
                    }
                    Err(error) => assert_trap(test_context, span, error, message),
                }
            }
            WastDirective::AssertUnlinkable {
                span,
                module: Wat::Module(module),
                message,
            } => {
                test_context.profile().bump_assert_unlinkable();
                module_compilation_fails(test_context, span, module, message);
            }
            WastDirective::AssertUnlinkable { .. } => {
                test_context.profile().bump_assert_unlinkable();
            }
            WastDirective::AssertException { span, exec } => {
                test_context.profile().bump_assert_exception();
                if let Ok(results) = execute_wast_execute(test_context, span, exec) {
                    panic!(
                        "{}: expected to fail due to exception but succeeded with: {:?}",
                        test_context.spanned(span),
                        results
                    )
                }
            }
            // module definitions and instances, custom-section assertions, suspensions and
            // threads belong to proposals `rwasm` does not implement
            directive => panic!(
                "{}: unsupported `.wast` directive: {directive:?}",
                test_context.spanned(span)
            ),
        }
    }
    Ok(())
}

/// Whether the directive says nothing about rWasm: it is about a module that rWasm refuses, or it
/// computes with floats. The latter are counted; the module is where it is refused.
fn is_left_out(context: &mut TestContext, ended: &Result<Vec<Value>, TestError>) -> bool {
    let is_float = matches!(ended, Err(TestError::Trap(TrapCode::IllegalOpcode)));
    context.profile().left_out().floats += usize::from(is_float);
    is_float || matches!(ended, Err(TestError::Refused))
}

/// Asserts that the `error` is a trap with the expected `message`.
///
/// # Panics
///
/// - If the `error` is not a trap.
/// - If the trap message of the `error` is not as expected.
fn assert_trap(test_context: &TestContext, span: Span, error: TestError, message: &str) {
    match error {
        TestError::Trap(error) => {
            assert!(
                error.to_string().contains(message),
                "{}: the directive trapped as expected but with an unexpected message\n\
                    expected: {},\n\
                    encountered: {}",
                test_context.spanned(span),
                message,
                error,
            );
        }
        unexpected => panic!(
            "{}: encountered unexpected error: \n\t\
                found: '{unexpected}'\n\t\
                expected: trap with message '{message}'",
            test_context.spanned(span),
        ),
    }
}

/// Asserts that `results` match the `expected` values.
fn assert_results(context: &TestContext, span: Span, results: &[Value], expected: &[WastRet]) {
    assert_eq!(results.len(), expected.len());

    let expected = expected.iter().map(|expected| match expected {
        WastRet::Core(expected) => expected,
        WastRet::Component(expected) => panic!(
            "{:?}: `rwasm` does not support the Wasm `component-model` proposal but found {expected:?}",
            context.spanned(span),
        ),
        expected => panic!(
            "{:?}: unsupported `.wast` result: {expected:?}",
            context.spanned(span),
        ),
    }).collect::<Vec<_>>();
    for (expected, result) in expected.iter().zip(results.iter()) {
        match (result, expected) {
            (Value::I32(result), WastRetCore::I32(expected)) => {
                assert_eq!(result, expected, "in {}", context.spanned(span))
            }
            (Value::I64(result), WastRetCore::I64(expected)) => {
                assert_eq!(result, expected, "in {}", context.spanned(span))
            }
            (Value::F32(result), WastRetCore::F32(expected)) => match expected {
                NanPattern::CanonicalNan | NanPattern::ArithmeticNan => assert!(result.is_nan()),
                NanPattern::Value(expected) => {
                    assert_eq!(
                        result.to_bits(),
                        expected.bits,
                        "in {}",
                        context.spanned(span)
                    );
                }
            },
            (Value::F64(result), WastRetCore::F64(expected)) => match expected {
                NanPattern::CanonicalNan | NanPattern::ArithmeticNan => {
                    assert!(result.is_nan(), "in {}", context.spanned(span))
                }
                NanPattern::Value(expected) => {
                    assert_eq!(
                        result.to_bits(),
                        expected.bits,
                        "in {}",
                        context.spanned(span)
                    );
                }
            },
            (
                Value::FuncRef(funcref),
                WastRetCore::RefNull(Some(HeapType::Abstract {
                    shared: false,
                    ty: AbstractHeapType::Func,
                })),
            ) => {
                assert!(funcref.is_null());
            }
            (
                Value::ExternRef(externref),
                WastRetCore::RefNull(Some(HeapType::Abstract {
                    shared: false,
                    ty: AbstractHeapType::Extern,
                })),
            ) => {
                assert!(externref.is_null());
            }
            (Value::ExternRef(externref), WastRetCore::RefExtern(Some(expected))) => {
                let value = externref.resolve_index();
                assert_eq!(value, *expected + 1);
            }
            (result, expected) => panic!(
                "{}: encountered mismatch in evaluation. expected {:?} but found {:?}",
                context.spanned(span),
                expected,
                result
            ),
        }
    }
}

fn extract_module(quote_wat: QuoteWat) -> Option<wast::core::Module> {
    match quote_wat {
        QuoteWat::Wat(Wat::Module(module)) => Some(module),
        QuoteWat::Wat(Wat::Component(_))
        | QuoteWat::QuoteModule(_, _)
        | QuoteWat::QuoteComponent(_, _) => {
            // rWasm takes the binary form alone
            None
        }
    }
}

fn module_compilation_succeeds(context: &mut TestContext, span: Span, module: wast::core::Module) {
    let name = module.id.map(|id| id.name());
    match context.compile_and_instantiate(module) {
        Ok(_) => {}
        Err(TestError::Refused) => context.leave_out(name),
        Err(error) => panic!(
            "{}: failed to instantiate module but should have succeeded: {:?}",
            context.spanned(span),
            error
        ),
    }
}

fn module_compilation_fails(
    context: &mut TestContext,
    span: Span,
    module: wast::core::Module,
    expected_message: &str,
) {
    let result = context.compile_and_instantiate(module);
    assert!(
        result.is_err(),
        "{}: succeeded to instantiate module but should have failed with: {}",
        context.spanned(span),
        expected_message
    );
}

fn execute_wast_execute(
    context: &mut TestContext,
    span: Span,
    execute: WastExecute,
) -> Result<Vec<Value>, TestError> {
    match execute {
        WastExecute::Invoke(invoke) => execute_wast_invoke(context, span, invoke),
        WastExecute::Wat(Wat::Module(module)) => {
            let instantiated = context.compile_and_instantiate(module);
            let is_refused = matches!(instantiated, Err(TestError::Refused));
            context.profile().left_out().modules += usize::from(is_refused);
            instantiated.map(|_| Vec::new())
        }
        WastExecute::Wat(Wat::Component(_)) => Ok(vec![]),
        WastExecute::Get { .. } => {
            // the host reaches the functions of a module and its memory
            context.profile().left_out().globals += 1;
            Err(TestError::Refused)
        }
    }
}

fn execute_wast_invoke(
    context: &mut TestContext,
    span: Span,
    invoke: WastInvoke,
) -> Result<Vec<Value>, TestError> {
    let module_name = invoke.module.map(|id| id.name());
    let field_name = invoke.name;
    let mut args = <Vec<Value>>::new();
    for arg in invoke.args {
        let value = match arg {
            wast::WastArg::Core(arg) => value(&arg).unwrap_or_else(|| {
                panic!(
                    "{}: encountered unsupported WastArgCore argument: {arg:?}",
                    context.spanned(span)
                )
            }),
            wast::WastArg::Component(arg) => panic!(
                "{}: `rwasm` does not support the Wasm `component-model` but found {arg:?}",
                context.spanned(span)
            ),
            arg => panic!(
                "{}: unsupported `.wast` argument: {arg:?}",
                context.spanned(span)
            ),
        };
        args.push(value);
    }
    context
        .invoke(module_name, field_name, &args)
        .map(|results| results.to_vec())
}

/// Converts the [`WastArgCore`][`wast::core::WastArgCore`] into a [`rwasm::Value`] if possible.
fn value(value: &wast::core::WastArgCore) -> Option<Value> {
    Some(match value {
        wast::core::WastArgCore::I32(arg) => Value::I32(*arg),
        wast::core::WastArgCore::I64(arg) => Value::I64(*arg),
        wast::core::WastArgCore::F32(arg) => Value::F32(F32::from_bits(arg.bits)),
        wast::core::WastArgCore::F64(arg) => Value::F64(F64::from_bits(arg.bits)),
        wast::core::WastArgCore::RefNull(HeapType::Abstract {
            shared: false,
            ty: AbstractHeapType::Func,
        }) => Value::FuncRef(FuncRef::null()),
        wast::core::WastArgCore::RefNull(HeapType::Abstract {
            shared: false,
            ty: AbstractHeapType::Extern,
        }) => Value::ExternRef(ExternRef::null()),
        wast::core::WastArgCore::RefExtern(value) => {
            // We add +1 here because 0 is reserved for null
            Value::ExternRef(ExternRef::new(*value + 1))
        }
        _ => return None,
    })
}
