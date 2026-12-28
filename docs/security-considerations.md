# Security Considerations

What `rwasm` holds against hostile input, and what it leaves to its host. This is a description and no proof: read it beside the code, the tests and the [audits](../audits).

## Untrusted Wasm

Compile it. `Module::compile` and `compile_wasmtime_module` answer every input with a module or an error. A compiled module runs within its registers, its memory and its tables, and whatever it does wrong is a trap.

Give untrusted Wasm a limit of fuel and compile it with `FuelConfig::bulk_operations`: without that a guest buys a copy of 64 MiB for the price of one byte. Wasmtime cannot charge by size, see [vm-and-fuel.md](./vm-and-fuel.md#on-wasmtime).

## Stored modules

`Module::decode` checks a module before it can run: every register, target, call and index lies inside what it belongs to. Bytes that pass cannot make the interpreter read or write outside its own memory.

The check does not say who wrote the module. In code that no compiler of rWasm wrote:

- charges of fuel can be missing;
- an instruction can read a register before anything was written to it. What it finds there may differ from one machine to another.

So a host that takes modules from others compiles the Wasm itself, or compares the bytes with those of its own compiler. A module has one encoding, so its hash names it.

Native code is another matter. `deserialize_wasmtime_module` is `unsafe`: bytes that somebody could change are arbitrary code in the host's process.

## Panics

Nothing in a module and nothing that a guest does panics. What panics is a mistake of the host, and each function says so in its documentation: `ImportLinker::insert_function` for a name or a number that is taken, `Instance::with_host` for a module that traps when it is instantiated, and any `Instance` for which the machine has no memory.

## The host

A run is as deterministic as the functions of the host. They check their own params, bound their own work and take fuel for it.

A host bounds the size of the Wasm that it compiles. The compiler bounds its own output, the types and the registers.
