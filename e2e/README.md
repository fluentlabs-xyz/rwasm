# Spec tests

Runs the WebAssembly spec tests of `testsuite` and `src/local` on the machine of v2 and on Wasmtime.
Every call has to give what the spec says, and to leave the same results, trap, fuel, memory and host
calls on both.

rWasm refuses a module with a start function or with an imported global, memory or table, traps at every
float operator, and shows the host the functions of a module and its memory alone. `src/lib.rs` pins for
each file how many modules, calls and reads fall out for that, so a change of the count is a red test.
`imports`, `linking` and `float_memory` are left out as a whole.
