//! The language that is validated must not be wider than the one that is compiled: an operator that
//! validates but that the compiler does not know would leave the two with other operands from there
//! on.
//!
//! [`wasm_features`] is an explicit union that denies every proposal the compiler has nothing for,
//! so a module that uses one is refused before its code is read.

mod common;

use common::Both;
use rwasm::{v2::wasm_features, ImportLinker};
use wasmparser::WasmFeatures;

/// Why both refuse the module.
fn refused(wasm: &[u8]) -> Option<String> {
    let compiled = Both::new(wasm, ImportLinker::default());
    compiled.err().map(|error| error.to_string())
}

/// Every proposal the compiler does not implement is refused.
///
/// A `wasmparser` upgrade that promotes one of these to on-by-default would otherwise widen the
/// accepted language silently; here it fails.
#[test]
fn test_disabled_proposals_are_rejected() {
    // (proposal, module using it, expected fragment of the validator's message)
    let cases = [
        (
            "simd (operator)",
            r#"(module (func (export "main") (result i32)
                 v128.const i32x4 1 2 3 4 i32x4.extract_lane 0))"#,
            "unexpected SIMD opcode",
        ),
        (
            "simd (v128 local)",
            r#"(module (func (export "main") (local v128) nop))"#,
            "SIMD support is not enabled",
        ),
        (
            "simd (v128 parameter)",
            r#"(module (func (export "main") (param v128) nop))"#,
            "SIMD support is not enabled",
        ),
        (
            "simd (v128 global)",
            r#"(module (global v128 (v128.const i32x4 0 0 0 0)) (func (export "main") nop))"#,
            "SIMD support is not enabled",
        ),
        (
            // Every relaxed-SIMD operator takes or returns a `v128`, so the SIMD gate is what
            // rejects it; there is no shape that reaches the relaxed_simd flag on its own.
            "relaxed_simd",
            r#"(module (func (export "main") (param v128) (result v128)
                 local.get 0 local.get 0 i32x4.relaxed_trunc_f32x4_s))"#,
            "SIMD support is not enabled",
        ),
        (
            "threads",
            r#"(module (memory 1 1 shared) (func (export "main") (result i32)
                 i32.const 0 i32.atomic.load))"#,
            "threads must be enabled for shared memories",
        ),
        (
            "multi_memory",
            r#"(module (memory 1) (memory 1) (func (export "main") nop))"#,
            "multiple memories",
        ),
        (
            "memory64",
            r#"(module (memory i64 1) (func (export "main") nop))"#,
            "memory64 must be enabled for 64-bit memories",
        ),
        (
            "exceptions",
            r#"(module (tag $e (param i32)) (func (export "main") nop))"#,
            "exceptions proposal not enabled",
        ),
        (
            "function_references",
            r#"(module (func (export "main") (param (ref func)) nop))"#,
            "function references",
        ),
        (
            "gc",
            r#"(module (type (struct)) (func (export "main") nop))"#,
            "without the gc feature",
        ),
        (
            "tail_call is on, but call_ref is function_references",
            r#"(module (type $t (func)) (func (export "main") (param (ref $t))
                 local.get 0 call_ref $t))"#,
            "function references",
        ),
    ];

    for (proposal, wat_str, expected) in cases {
        let message = refused(&wat::parse_str(wat_str).unwrap())
            .unwrap_or_else(|| panic!("`{proposal}` must not compile"));
        assert!(message.contains(expected), "`{proposal}`: {message}");
    }
}

/// Pins the feature set itself, including the proposals no core module can express in WAT.
///
/// `wasm_features` is an explicit union, so a `wasmparser` upgrade that turns a proposal on by
/// default changes nothing here. The last assertion is what makes an upgrade that adds a flag
/// fail: every flag this `wasmparser` knows must be in one of the two lists.
#[test]
fn test_wasm_features_denies_every_unimplemented_proposal() {
    let features = wasm_features();

    // The proposals the compiler does implement, pinned so the gate cannot be tightened by
    // accident either.
    let implemented = WasmFeatures::MUTABLE_GLOBAL
        | WasmFeatures::SATURATING_FLOAT_TO_INT
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::MULTI_VALUE
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::REFERENCE_TYPES
        | WasmFeatures::TAIL_CALL
        | WasmFeatures::EXTENDED_CONST
        | WasmFeatures::WIDE_ARITHMETIC
        | WasmFeatures::FLOATS
        | WasmFeatures::GC_TYPES;
    assert_eq!(features, implemented);

    let denied = WasmFeatures::SIMD
        | WasmFeatures::RELAXED_SIMD
        | WasmFeatures::THREADS
        | WasmFeatures::SHARED_EVERYTHING_THREADS
        | WasmFeatures::MULTI_MEMORY
        | WasmFeatures::MEMORY64
        | WasmFeatures::EXCEPTIONS
        | WasmFeatures::LEGACY_EXCEPTIONS
        | WasmFeatures::COMPONENT_MODEL
        | WasmFeatures::FUNCTION_REFERENCES
        | WasmFeatures::GC
        | WasmFeatures::MEMORY_CONTROL
        | WasmFeatures::CUSTOM_PAGE_SIZES
        | WasmFeatures::STACK_SWITCHING
        | WasmFeatures::CUSTOM_DESCRIPTORS
        | WasmFeatures::COMPACT_IMPORTS
        // component-model sub-features: no core module can express them
        | WasmFeatures::CM_VALUES
        | WasmFeatures::CM_NESTED_NAMES
        | WasmFeatures::CM_ASYNC
        | WasmFeatures::CM_ASYNC_STACKFUL
        | WasmFeatures::CM_MORE_ASYNC_BUILTINS
        | WasmFeatures::CM_THREADING
        | WasmFeatures::CM_ERROR_CONTEXT
        | WasmFeatures::CM_FIXED_LENGTH_LISTS
        | WasmFeatures::CM_GC
        | WasmFeatures::CM_MAP
        | WasmFeatures::CM64;
    assert!(
        !features.intersects(denied),
        "a denied proposal is enabled: {:?}",
        features.intersection(denied)
    );

    // `BULK_MEMORY_OPT` and `CALL_INDIRECT_OVERLONG` are subsets of `BULK_MEMORY` and
    // `REFERENCE_TYPES`; every other flag this wasmparser defines is listed above.
    let considered =
        implemented | denied | WasmFeatures::BULK_MEMORY_OPT | WasmFeatures::CALL_INDIRECT_OVERLONG;
    assert_eq!(
        WasmFeatures::all().difference(considered),
        WasmFeatures::empty(),
        "a wasmparser feature flag is neither implemented nor denied here"
    );
}

/// Decoding is feature-dependent too: `wasmparser` reads the memory index of `memory.grow` as
/// a single zero byte without `multi_memory` and as a LEB with it, and a fresh `Parser` defaults
/// to every feature. It gets the same set as the validator here, so an overlong index is malformed,
/// as the spec's `binary.wast` says.
#[test]
fn test_parser_decodes_with_the_validators_feature_set() {
    // `(func (export "main") (result i32) i32.const 0 memory.grow)` with the memory index of
    // `memory.grow` encoded as `0x80 0x00`
    let overlong = b"\0asm\x01\0\0\0\
        \x01\x05\x01\x60\x00\x01\x7f\
        \x03\x02\x01\x00\
        \x05\x03\x01\x00\x01\
        \x07\x08\x01\x04main\x00\x00\
        \x0a\x09\x01\x07\x00\x41\x00\x40\x80\x00\x0b";
    let message = refused(overlong).expect("an overlong memory index must not compile");
    assert!(message.contains("zero byte expected"), "{message}");
    // the same module with a single zero byte is the valid encoding
    let canonical = b"\0asm\x01\0\0\0\
        \x01\x05\x01\x60\x00\x01\x7f\
        \x03\x02\x01\x00\
        \x05\x03\x01\x00\x01\
        \x07\x08\x01\x04main\x00\x00\
        \x0a\x08\x01\x06\x00\x41\x00\x40\x00\x0b";
    assert_eq!(refused(canonical), None);
}
