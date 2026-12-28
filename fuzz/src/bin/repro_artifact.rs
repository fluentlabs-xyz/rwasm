//! Writes the module that a target made of an artifact of `cargo fuzz`, whose bytes are those of
//! the fuzzer and no Wasm.

use anyhow::Context;
use libfuzzer_sys::arbitrary::Unstructured;
use std::{env, fs};

fn main() -> anyhow::Result<()> {
    let mut args = env::args().skip(1);
    let artifact = args
        .next()
        .context("usage: repro_artifact <artifact> [out.wasm]")?;
    let out = args.next().unwrap_or_else(|| "repro.wasm".into());
    let wasm = rwasm_fuzz::module(&mut Unstructured::new(&fs::read(&artifact)?))
        .context("the target makes no module of it")?;
    fs::write(&out, &wasm)?;
    eprintln!("wrote {} bytes to {out}", wasm.len());
    Ok(())
}
