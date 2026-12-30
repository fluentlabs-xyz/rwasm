# AGENTS.md

## Repository

This is `fluentlabs-xyz/rwasm`, the rwasm deterministic reduced WebAssembly format and runtime stack.

Normal work should be based on the latest `origin/devel` unless a manager or issue explicitly names another base branch. Before creating or updating a branch, fetch the remote base and make sure your branch is current.

## Working Rules

- Protect local work. Run `git status --short` before editing and again before reporting.
- Do not revert, reset, delete, or overwrite unrelated local changes. If unrelated changes block the task, stop and ask.
- Keep changes scoped to the issue. Avoid drive-by refactors and unrelated formatting churn.
- Use Conventional Commits for commit messages and PR titles, for example `docs: add rwasm agent instructions`.
- After opening or updating a PR, check and report the CI/check status.

## Setup

Expected local setup:

- the Rust toolchain of `rust-toolchain`, with the target `wasm32-unknown-unknown`
- `clang`, `libclang-dev`, and `pkg-config`
- Initialized git submodules

Useful setup commands:

```bash
rustup target add wasm32-unknown-unknown
git submodule update --init --recursive
```

## Canonical Commands

Use the repository Makefile commands as the main local workflow:

```bash
make build
make clippy
make test
```

For small documentation-only changes, `git diff --check` is a reasonable local verification step, but still report that the full build/test commands were not run if you skip them.

## Repository Layout

- `src/` contains the compiler, the module, the interpreter, the memory and the Wasmtime backend.
- `tests/` holds the interpreter and Wasmtime side by side.
- `e2e/` runs the WebAssembly test suite on both.
- `fuzz/` contains the fuzz targets.
- `v1-reference/` holds the machine to the prices and results of rWasm 0.7, at the commit that its `Cargo.toml` names; a workspace of its own, run with `cargo test --manifest-path v1-reference/Cargo.toml`.
- `examples/` contains sample modules and programs.
- `.github/workflows/` contains CI, clippy, coverage, fuzz, and publish workflows.
