//! How much work the compilers are in a program of a 32-bit machine, in Wasm operations, and how large
//! the modules are that they write: `compilers <contract.wasm>…`.

use v1_reference::target32::Guest;

fn main() {
    let guest = Guest::new();
    let compilers = ["compile", "compile_released", "compile_v1"];
    println!("contract, bytes of Wasm; for each of {compilers:?}: operations, bytes of the module");
    for path in std::env::args().skip(1) {
        let wasm = std::fs::read(&path).expect("the file can be read");
        let counts = compilers.map(|compiler| {
            let mut guest = guest.start();
            let at = guest.room(wasm.len());
            guest.write(at, &wasm);
            let (bytes, operations) = guest.call(compiler, at, wasm.len());
            format!("{operations}, {bytes}")
        });
        let name = path.rsplit('/').next().unwrap_or(&path);
        println!("{name}, {}: {}", wasm.len(), counts.join("; "));
    }
}
