# Compilation and Execution

From the bytes of a Wasm module to the end of a run.

## 1. Compile

`v2::Module::compile` takes the Wasm, the functions that the host may enter, a limit of pages and one of instructions, the import linker, the prices and whether the module keeps its source. It answers with a module or an error, never with a panic, whatever the bytes are.

### The language

`v2::wasm_features` is the explicit list of the proposals that the validator accepts, so another version of `wasmparser` cannot widen the language. On top of what the validator refuses, the compiler refuses:

- a start function, a second memory, and imports of anything but a function;
- an imported function that the linker does not know, or knows with another type;
- floats that are computed: such an operator compiles into `Trap(IllegalOpcode)`. Floats are loaded, stored and passed as bits.

### Limits

| Limit | Value | Above it |
| --- | --- | --- |
| entries of the type section | `v2::MAX_TYPES`, 4096 | `Error::TooManyTypes` |
| registers of a function | `v2::MAX_STACK_SLOTS`, 8205 | `Error::TooManyRegisters` |
| instructions of a module | the caller's; `N_DEFAULT_MAX_CODE_LEN` for a chain | `Error::ModuleTooLarge`, at the first one past it |
| initial pages of the memory | the caller's page limit | `Error::Check` |
| initial entries of a table | `N_MAX_TABLE_SIZE`, 1024 | `Error::Unsupported` |
| one charge of fuel | `v2::MAX_CHARGE`, 2^31 | `Error::Check` or `Error::ImportSchedule` |

A memory or a table that declares a larger maximum compiles: `memory.grow` and `table.grow` give -1 above the limit.

An active segment that reaches outside its memory or table is no error of the compiler. The module traps when it is instantiated.

## 2. Store

`Compiled::bytes` is the stored form, see [module-format.md](./module-format.md). `Module::decode` reads it and checks it: every register, target, call and index of the code lies where the interpreter may reach it.

## 3. Instantiate

`Instance::with_config` makes the memory with its segments, the globals and the tables. It takes the host's data, its handler, a limit of fuel and, with the feature `memory-pool`, a pool for the memory. A metered module can pay for its initial pages here.

## 4. Run

`Instance::execute` enters one of the entries. The memory, the globals, the tables and the fuel stay from one call to the next, after a trap too.

A call of the host charges its price and reaches the handler. A handler that returns `TrapCode::InterruptionCalled` pauses the run, and `Instance::resume` goes on with the results.

## Native code

`wasmtime::compile_wasmtime_module` first runs the compiler above and refuses what it refuses. It then hands the Wasm to Cranelift with the number of registers of each function in the custom section `rwasm.frames`. `WasmtimeExecutor` runs the result behind the same linker and a handler of the same shape.

### Stack limits

Both machines have the same two:

- A call, one of the host included, traps with `StackOverflow` when `N_MAX_RECURSION_DEPTH` (1024) calls are open. A call in tail position opens none.
- A function traps so when its frame, behind the registers of its callers that the call leaves in use, does not end within `MAX_STACK_SLOTS` registers. It has paid its first charge by then.

Compiled code holds them with counters of its own (`wasmtime::RwasmStackLimits`, set by `wasmtime_engine`). A function's prologue traps when its base, its params and its number from `rwasm.frames` exceed the limit. A call site traps when 1024 calls are open, then writes the callee's depth and base to the store. Nothing is written back after the call: the caller has its own counters in registers, and a tail call writes the caller's again.

`WASMTIME_MAX_WASM_STACK` is the size of the native stack: 8 bytes for each register, since Cranelift spills every live value into 8 bytes, and room for each frame of the deepest chain. That room holds 40 values beside the registers, for an expression that a function has on both sides of a call is computed once and kept. A function with many more of them that also recurses to the last depth runs out of the native stack first.

`src/v2/executor/tests/compiled.rs`, `tests/stack-overflow.rs` and `src/wasmtime/tests.rs` hold the two machines together at each boundary.
