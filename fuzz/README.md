# Fuzzing

Three targets on modules of `wasm-smith` that rWasm can take: integer Wasm with one memory and up to four tables, that imports functions of a host with every kind of price. `src/lib.rs` has what they share.

| Target | Holds |
| --- | --- |
| `differential` | the interpreter against Wasmtime: results, traps, fuel and the whole memory after every call, on instances that keep their state |
| `resume_equivalence` | an instance that pauses at every host call, with its memory from a pool, against one that is answered at once |
| `compile_malformed` | the compiler and the decoder on damaged bytes: a result and no panic, and Wasmtime takes just what the interpreter takes |

An error of a module is no finding. A panic is, and so is every difference: its message has the module in hex.

## Run

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
cd fuzz
cargo +nightly fuzz run differential -- -max_total_time=600 -max_len=65536 -len_control=0
```

With `-len_control=0` the inputs are long from the start. A short one makes a module without code.

## Reproduce

The artifact of a crash is the input of the generator and no Wasm. This writes the module of one:

```bash
cargo run -q --manifest-path fuzz/Cargo.toml --bin repro_artifact -- fuzz/artifacts/differential/<artifact> repro.wasm
wasm-tools print repro.wasm
```
