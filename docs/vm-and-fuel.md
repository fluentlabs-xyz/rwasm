# Fuel, Traps and Host Calls

## Fuel

A module charges fuel only when it was compiled with a `FuelConfig`. An instance without a limit runs on until it ends.

- The operators of a stretch of code without a branch target or a taken branch pay together, before the first of them has an effect. A trap therefore leaves the same fuel behind on every machine.
- A charge above the fuel left takes nothing and ends the run with `OutOfFuel`.
- The price of each operator is in the crate `rwasm-fuel-policy`, which the Wasmtime fork shares.

`FuelConfig` adds what a module pays beside its operators:

| Field | Pays for |
| --- | --- |
| `bulk_operations` | the bytes, entries or pages of `memory.copy`, `memory.fill`, `memory.init`, `memory.grow`, their table counterparts and the initial memory |
| `params_and_locals` | the params and locals of every call |
| `host_schedules` | the schedules that the import linker gives its functions |

A schedule (`SyscallFuelParams`) is a constant, or linear or quadratic in one param, which it counts from the last one. It is charged on every way to the function: a call, a tail call, a call through a table and an entry. A param beyond the range of the schedule traps with `IntegerOverflow`.

### On Wasmtime

Wasmtime charges for operators (`CompilationConfig::consume_fuel`) and for the schedules (`builtins_consume_fuel`), and knows neither of the other two. A module compiled for both with `bulk_operations` and `params_and_locals` off burns the same fuel on both, which `tests/fuel_alignment.rs` and the fuzz target `differential` hold.

A bulk operation is then as cheap for 64 MiB as for a byte, on either machine. Untrusted Wasm belongs on an `Instance`, whose module charges by size.

## Traps

A run ends with a value of `TrapCode`: no fuel left, an access outside a memory or a table, a call through an empty entry or of another type, a division, too many open calls, `unreachable`, a float operator, or what the host's handler returned. The memory and the fuel stay as they were at the trap.

`ExecutionHalted` is what a handler returns to end the program in the middle. `Instance::execute` gives it as a trap, `WasmtimeExecutor::execute` as a success whose results are zero.

## Host calls

- `ImportLinker` gives each function of the host its name, number, type and schedule.
- The handler gets a `HostCaller`, which is a `StoreTr`: it reads and writes the memory, takes fuel and reaches the host's data.
- A handler that returns `InterruptionCalled` pauses the run at the call. The host can read and write the memory meanwhile, and `Instance::resume` goes on. Wasmtime cannot pause.
- Wasmtime reaches a memory through its export alone. Where a module exports none, a handler that reads the memory gets `MemoryOutOfBounds`; the interpreter reads it.

## Memory pool

With the feature `memory-pool` an instance can lease its memory from a `MemoryPool` and gives it back cleared. What a guest sees does not change. [The research report](./research/flu-1501-mmap-cow-memory-pool.md) has the design and the measurements.
