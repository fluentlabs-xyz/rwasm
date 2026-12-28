<p align="center">
  <img src="assets/logo.png" alt="rwasm" width="440">
</p>

<p align="center">
  <strong>A reduced WebAssembly format and runtime for deterministic, metered, proof-friendly execution.</strong>
</p>

<p align="center">
  <a href="https://crates.io/crates/rwasm"><img src="https://img.shields.io/crates/v/rwasm.svg" alt="crates.io"></a>
  <a href="https://docs.rs/rwasm"><img src="https://img.shields.io/docsrs/rwasm" alt="docs.rs"></a>
  <a href="https://github.com/fluentlabs-xyz/rwasm/actions/workflows/ci.yml"><img src="https://github.com/fluentlabs-xyz/rwasm/actions/workflows/ci.yml/badge.svg?branch=devel" alt="CI"></a>
  <a href="https://codecov.io/gh/fluentlabs-xyz/rwasm"><img src="https://codecov.io/gh/fluentlabs-xyz/rwasm/graph/badge.svg?token=9T2PLQQW4L" alt="codecov"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License: Apache-2.0"></a>
</p>

`rwasm` validates a WebAssembly binary and compiles it into **rWasm**: the code of a register machine, which is
cheaper to interpret, to hash and to prove than the original. A `no_std` interpreter runs it. The same Wasm can also
run as native code through a Fluent-maintained Wasmtime fork.

It is built for environments where every run must produce exactly the same result on every machine, such as
blockchains and zero-knowledge provers. Given the same module, inputs and limits, a run is deterministic whenever
the functions of the host are.

rwasm is developed by [Fluent Labs](https://www.fluent.xyz) and is the WebAssembly execution core of the Fluent
network.

## Why rwasm

- **Register code with fixed fields.** Structured control flow becomes jumps, the operand stack becomes registers of
  a frame, and an instruction is eight bytes. The interpreter runs a stored module where it lies.
- **Deterministic by construction.** Every float operator is a trap, malformed input fails validation, and invalid
  execution traps.
- **One price list for both machines.** The interpreter and Wasmtime take their prices from
  [`rwasm-fuel-policy`](https://crates.io/crates/rwasm-fuel-policy) and charge a straight stretch of code before it
  runs, so a trap leaves the same fuel behind on both.
- **One encoding.** A module has exactly one binary form, and the compiler gives the same bytes for the same Wasm and
  settings, so a hash names a contract.
- **Spec-tested, fuzzed, audited.** The end-to-end suite runs the WebAssembly test suite, the fuzzer holds the two
  machines together, and external security reviews are published in [`audits/`](./audits).

## Quick start

```toml
[dependencies]
rwasm = "0.7"
```

The example runs the program in [`examples/fib`](./examples/fib), which exports `main: (i32) -> i32`. Build it and copy
the output next to your source file, or take any Wasm module of your own:

```bash
cargo build -q --release --target wasm32-unknown-unknown --manifest-path examples/fib/Cargo.toml
cp examples/fib/target/wasm32-unknown-unknown/release/fib.wasm .
```

```rust
use rwasm::{
    v2::{FuelConfig, Instance, Module, Outcome, Source},
    ImportLinker, StoreTr, TrapCode, UntypedValue, N_DEFAULT_MAX_CODE_LEN,
    N_DEFAULT_MAX_MEMORY_PAGES,
};

fn main() -> Result<(), rwasm::v2::Error> {
    let wasm: &[u8] = include_bytes!("fib.wasm");

    // 1. Compile, with a charge for everything that a guest can make the host do.
    let fuel = FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    };
    let compiled = Module::compile(
        wasm,
        "main",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &ImportLinker::default(), // the program calls no function of the host
        Some(fuel),
        Source::LeftOut,
    )?;

    // 2. `compiled.bytes` can be stored. `decode` checks a stored module.
    let module = Module::decode(&compiled.bytes)?;

    // 3. Instantiate it with a million units of fuel and run its first entry.
    let mut instance = Instance::with_fuel_limit(
        module,
        (),
        |_, _, _, _| Err(TrapCode::UnknownExternalFunction),
        Some(1_000_000),
    )?;
    let mut result = [UntypedValue::from(0)];
    let outcome = instance.execute(0, &[UntypedValue::from(10)], &mut result)?;

    assert_eq!(outcome, Outcome::Ended);
    assert_eq!(result[0].to_bits(), 55);
    println!("fuel left: {:?}", instance.remaining_fuel());
    Ok(())
}
```

A build without Wasmtime, and one without the standard library:

```toml
[dependencies]
rwasm = { version = "0.7", default-features = false, features = ["std"] }
```

```toml
[dependencies]
rwasm = { version = "0.7", default-features = false }
```

## How it works

```text
Wasm binary
   │  parse + validate      wasmparser, the features of rwasm
   ▼
v2::Module::compile        register code, charges for fuel
   │
   ▼
v2::Module                 binary form, checked before it runs
   │
   ▼
v2::Instance               interpreter, no_std + alloc
```

The functions of the host are declared in an `ImportLinker` and served by a handler.
[pipeline.md](./docs/pipeline.md) has the whole way and [architecture.md](./docs/architecture.md) the parts.

## The two machines

|               | `v2::Instance`                                            | `wasmtime::WasmtimeExecutor`        |
| ------------- | --------------------------------------------------------- | ----------------------------------- |
| Cargo feature | always there                                              | `wasmtime` (on by default)          |
| Environment   | `no_std` + `alloc`, little-endian                         | `std`, little-endian                |
| Runs          | a module, stored or just compiled                         | Wasm, as native code                |
| Fuel          | all of `FuelConfig`                                       | operators and host schedules        |
| A host call   | can pause the run                                         | returns or ends it                  |
| Best for      | untrusted contracts, proofs, few dependencies             | trusted programs, throughput        |

Both take the same language and the same limits, for the compiler of the register machine also decides what Wasmtime
runs. With `bulk_operations` and `params_and_locals` off, both burn the same fuel:
[vm-and-fuel.md](./docs/vm-and-fuel.md#on-wasmtime) says why untrusted Wasm needs them on.

## WebAssembly proposal support

The accepted language is fixed per release and is consensus surface: a module that one node accepts must be
accepted by every node, so proposals are enabled through explicit feature flags
(`v2::wasm_features`, mirrored by the Wasmtime engine configuration) and never by a parser
upgrade alone. rustc's default `wasm32-unknown-unknown` feature set (bulk memory, multi-value, mutable
globals, non-trapping float-to-int, reference types, sign extension) is fully covered, so a stock Rust build
validates.

Status legend: **implemented** means validated, translated and executed on both machines with matching fuel;
**ignored** means the module validates and the feature has no effect; **planned** means accepted work not yet
on `devel`; **not planned** means rejected at validation on both machines.

| Proposal                                  | Spec      | Status          | Notes                                                                                             |
| ----------------------------------------- | --------- | --------------- | ------------------------------------------------------------------------------------------------- |
| MVP, import/export of mutable globals     | 1.0       | implemented     |                                                                                                   |
| Non-trapping float-to-int conversions     | 2.0       | implemented     |                                                                                                   |
| Sign-extension operators                  | 2.0       | implemented     |                                                                                                   |
| Multi-value                               | 2.0       | implemented     |                                                                                                   |
| Reference types                           | 2.0       | implemented     | tables are bounded by `N_MAX_TABLE_SIZE`                                                          |
| Bulk memory operations                    | 2.0       | implemented     | an `Instance` charges them by size where the module is compiled so                                |
| Fixed-width SIMD                          | 2.0       | not planned     | `v128` is rejected at validation; a new value type and a few hundred opcodes for no gain on integer workloads |
| JavaScript BigInt integration             | 2.0       | not applicable  | JavaScript embedding only                                                                         |
| Tail calls                                | 3.0       | implemented     |                                                                                                   |
| Extended constant expressions             | 3.0       | implemented     |                                                                                                   |
| Branch hinting                            | 3.0       | ignored         | a custom section; accepted, not used for code layout                                              |
| Typed function references                 | 3.0       | not planned     | not emitted by Rust guests                                                                        |
| Garbage collection                        | 3.0       | not planned     | not emitted by Rust guests                                                                        |
| Exception handling                        | 3.0       | not planned     | guests build with `panic = "abort"`                                                               |
| Multiple memories                         | 3.0       | not planned     |                                                                                                   |
| Memory64                                  | 3.0       | not planned     | guests are 32-bit; 64-bit addressing reintroduces bounds checks on the native backend             |
| Relaxed SIMD                              | 3.0       | not planned     | non-deterministic by design                                                                       |
| Custom annotation syntax, JS string builtins | 3.0    | not applicable  | text format and JavaScript embedding only                                                         |
| Wide arithmetic                           | phase 4   | implemented     | since 0.7.0: `i64.mul_wide_s/u`, `i64.add128`, `i64.sub128` are one instruction each, the widening multiply and carry that 256-bit and 384-bit arithmetic lacks on wasm32; build guests with `-C target-feature=+wide-arithmetic` |
| Threads                                   | phase 4   | not planned     | execution is single-threaded and deterministic                                                    |
| Compact import section                    | phase 4   | not planned     | encoding-only change; modules import a few dozen functions                                        |
| Custom page sizes                         | phase 3   | not planned     |                                                                                                   |
| Stack switching                           | phase 3   | not planned     |                                                                                                   |
| Component model, memory control           | proposals | not planned     |                                                                                                   |

Phase numbers follow the [WebAssembly proposals process](https://github.com/WebAssembly/proposals); phase 4
proposals are finished and land in the specification release after 3.0.

## Fuel

Fuel bounds a run, so that untrusted code ends at the same place everywhere. A module compiled with a `FuelConfig`
charges for what it runs, and an instance with a limit ends with `OutOfFuel` when the limit does not cover the next
charge. `None` is no limit. `remaining_fuel()` and `reset_fuel()` let a host meter several calls against one budget.

A straight stretch of code is charged whole before its first instruction, and a charge above the fuel left takes
nothing. [vm-and-fuel.md](./docs/vm-and-fuel.md) has the rest.

## Cargo features

| Feature                    | Default | What it does                                                                                                      |
| -------------------------- | :-----: | ----------------------------------------------------------------------------------------------------------------- |
| `std`                      |   yes   | The standard library.                                                                                             |
| `wasmtime`                 |   yes   | The Wasmtime backend, for builds with `std`.                                                                      |
| `cache-compiled-artifacts` |         | A cache on disk for the native code of Wasmtime. Implies `wasmtime`.                                              |
| `serde`                    |         | `serde` for selected types.                                                                                       |
| `memory-pool`              |         | **Experimental.** A pool of mmap-backed memories for instances, Unix hosts only. Implies `std`.                   |
| `proved-interpreter`       |         | **Experimental.** Keeps the memory of an ended instance for the next one, for an interpreter that is itself proved. |
| `v2-testgen`               |         | **Test only.** Programs and modules for the tests of other implementations.                                       |

Test the set of features that you ship. None of them changes the bytes of a module.

## Trust boundary

`Module::decode` checks a stored module, so that no bytes make the interpreter leave its memory. It does not say who
wrote them: code of another compiler can leave out the charges for fuel. For the programs of others compile the
Wasm yourself, or compare the module with what your compiler makes of its Wasm.

The native code of Wasmtime is trusted as it is: never load it from where somebody else could write.

For a chain or a prover pin the version of rwasm, its settings and the toolchain.
[security-considerations.md](./docs/security-considerations.md) says more.

## Documentation

| Document                                                        | Covers                                                          |
| --------------------------------------------------------------- | --------------------------------------------------------------- |
| [Architecture](./docs/architecture.md)                          | The parts and where they lie                                    |
| [Compilation and Execution](./docs/pipeline.md)                 | From Wasm to the end of a run, with every limit                 |
| [Module Format](./docs/module-format.md)                        | The binary form, its versions, what decides the bytes           |
| [Fuel, Traps and Host Calls](./docs/vm-and-fuel.md)             | Prices, traps, the host, the pause at a host call               |
| [Security Considerations](./docs/security-considerations.md)    | What is held against hostile input and what the host has to do  |
| [Memory pool research](./docs/research/flu-1501-mmap-cow-memory-pool.md) | FLU-1501: mmap-backed slots, dirty-page reset, measurements |
| [Contributor Guide](./docs/contributor-guide.md)                | Setup, commands, where a behaviour is tested                    |

The instructions are described at `Instruction` in [`src/v2/instruction.rs`](./src/v2/instruction.rs). The API
reference is at [docs.rs/rwasm](https://docs.rs/rwasm).

## Development

```bash
rustup target add wasm32-unknown-unknown
git submodule update --init --recursive
make build
make clippy
make test
```

`make test` runs the whole WebAssembly test suite too; `cargo test` alone has the crate's own tests. The
[Contributor Guide](./docs/contributor-guide.md) names what else has to be installed.

## Repository layout

| Path                  | Contents                                                                    |
| --------------------- | --------------------------------------------------------------------------- |
| `src/`                | compiler, module, interpreter, memory, Wasmtime backend                     |
| `tests/`              | the two machines side by side                                               |
| `e2e/`                | the WebAssembly test suite                                                  |
| `fuzz/`               | fuzz targets                                                                |
| `v1-reference/`       | the prices and results held to those of rWasm 0.7                           |
| `examples/`           | sample programs                                                             |
| `docs/`               | technical documentation                                                     |
| `audits/`             | external security audit reports                                             |
| `.github/workflows/`  | CI, clippy, coverage, fuzz and publish workflows                            |

## Security audits

External reviews and their follow-up reports are kept in [`audits/`](./audits):

- [Cantina, 2026-02-23](./audits/Cantina_2026_02_23.pdf)
- [Audit report, 2026-05-01](./audits/2026-05-01-rwasm-audit.md)
- [Audit report, 2026-06-18](./audits/2026-06-18-rwasm-audit.md)
- [Audit report, 2026-08-07](./audits/2026-08-07-rwasm-audit.md)

## License

Licensed under the [Apache License, Version 2.0](./LICENSE).
