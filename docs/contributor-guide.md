# Contributor Guide

## Setup

- `rustup` with the toolchain of `rust-toolchain` and the target `wasm32-unknown-unknown`
- `clang`, `libclang-dev` and `pkg-config`
- the submodule `e2e/testsuite`, the test suite of WebAssembly

```bash
rustup target add wasm32-unknown-unknown
git submodule update --init --recursive
```

## Commands

| Command | What it does |
| --- | --- |
| `make build` | checks the crate and builds the examples |
| `make clippy` | lints the crate and `e2e` |
| `make test` | runs the tests of the crate and the WebAssembly test suite |
| `cargo test --release --manifest-path v1-reference/Cargo.toml` | holds the prices and results to those of rWasm 0.7 |

`cargo test` alone runs the unit and integration tests of the crate. A test of generated programs takes long in a debug build: use `--release`.

## Where a behaviour is tested

| What | Where |
| --- | --- |
| the compiler, the module check and each instruction | `src/v2/**/tests` |
| the interpreter against native code: results, traps, fuel, memory | `src/v2/executor/tests/compiled.rs`, `tests/` |
| the WebAssembly test suite on both | `e2e/` |
| generated modules on both | `fuzz/` |
| the prices and results of rWasm 0.7 | `v1-reference/` |

## A change of

- **an instruction, the module format or the bytes that the compiler writes** takes a new version, see [module-format.md](./module-format.md#versions);
- **the fuel or a trap** is one of the Wasmtime fork too, and of the chain;
- **the language or a limit** changes what a chain accepts.

The documents change in the same pull request. `CHANGELOG.md` says what a user of the crate has to do.
