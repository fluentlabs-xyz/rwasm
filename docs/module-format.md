# Module Format

A stored module begins with `EF 52` (the magic bytes of rWasm) and the version `02`. The layout of all that follows is at the head of `src/v2/module/codec.rs`, and each instruction with its fields is described at `Instruction` in `src/v2/instruction.rs`.

- A module holds its signatures, its imports with their prices, its functions, the initial memory, the globals, the tables, the segments and the code. The code lies at a multiple of four bytes and is what the interpreter runs.
- A module can carry the Wasm that it was made of (`Source::Included`).
- A module has exactly one encoding. The decoder refuses any other bytes, so nothing in a stored module can change without a trace.

## Versions

| Version | Module |
| --- | --- |
| `01`, `03` | the stack form that rWasm had up to 0.7: refused |
| `02` | the register form |
| `04` | the next one that is free |

The version names the output of the compiler: with one version, the same Wasm, configuration and import linker give the same bytes. A compiler whose modules differ for the same Wasm takes the next number. The test `the_version_names_the_output_of_the_compiler` holds this.

Every node and every program that proves a block has to know a version before a compiler of the chain writes it. Until then such a module is malformed to them: a node fails the deployment that the others accept, and cannot read such a contract from its state.

## What decides the bytes

All of it is an argument of `Module::compile`: the entries, the page limit, the import linker with its prices, the `FuelConfig` and whether the source is included. The limit of the code size decides only what compiles at all. No Cargo feature changes the bytes.

None of these is recorded in the module. A host that finds modules by their hash carries what they were compiled with beside them. For the native code of Wasmtime, `CompilationConfig::codegen_identity` is the hash of that.

## Constructor params

`Compiled::constructor_params` holds what the Wasm carries in its custom section for the constructor of a contract. It is no part of the module.
