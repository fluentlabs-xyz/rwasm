# Architecture

`rwasm` compiles integer WebAssembly into the code of a register machine and runs that code. The same Wasm can also run as native code through Wasmtime, held to the same limits and the same fuel.

```text
Wasm binary
  -> v2::Module::compile        parse, validate, translate, meter
  -> v2::Module                 register code that has passed the module check
  -> v2::Instance               the interpreter

Wasm binary
  -> wasmtime::compile_wasmtime_module    the same compiler first, then Cranelift
  -> wasmtime::WasmtimeExecutor           native code
```

## Subsystems

- **Compiler** (`src/v2/compiler/**`): validates the Wasm against a fixed set of features, translates each function into register instructions, puts in the charges for fuel and evaluates the constant expressions of globals and segments.
- **Module** (`src/v2/module/**`): the binary form (`codec.rs`) and the check of a module (`check.rs`), on which the unchecked accesses of the interpreter rest.
- **Instructions** (`src/v2/instruction.rs`, `src/v2/instruction/**`): the list of the instructions with their opcodes and their meaning.
- **Interpreter** (`src/v2/executor/**`): registers, calls, tables, host calls and the pause at one of them.
- **Memory** (`src/vm/memory.rs`, `src/vm/memory_pool.rs`): the linear memory and the pool of slots for it.
- **Host interface**: `ImportLinker` (`src/vm/import_linker.rs`) lists the functions of the host, `StoreTr` (`src/store.rs`) is what the host sees of an instance: its memory, its fuel and its own data.
- **Wasmtime backend** (`src/wasmtime/**`): the engine's configuration, the compilation with the frames of the register machine, and the executor.
- **Test generators** (`src/v2/testgen/**`, feature `v2-testgen`): programs and modules for the tests of other implementations of the machine.

## Design goals

- A run gives the same result, trap, fuel and memory on every machine.
- A stored module is run where it lies, with nothing prepared from it.
- An instruction is small and has fixed fields, so that a proof system can model it.
- The host is reached through declared functions alone.

## Cargo features

The table is in the [README](../README.md#cargo-features). Test the set of features that you ship.
