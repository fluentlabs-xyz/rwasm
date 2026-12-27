//! The guest: rWasm in a program of a 32-bit machine.

use std::{path::PathBuf, process::Command};
use wasmtime::{Config, Engine, Instance, Memory, Module, Store, TypedFunc};

/// Builds the guest and returns its Wasm.
///
/// # Panics
///
/// If cargo cannot build it.
fn build() -> Vec<u8> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let target = target.join("guest");
    let built = Command::new(env!("CARGO"))
        .args(["build", "--release", "--locked", "--package", "guest"])
        .args(["--target", "wasm32-unknown-unknown", "--target-dir"])
        .arg(&target)
        .current_dir(&root)
        .status()
        .expect("cargo runs");
    assert!(built.success(), "the guest does not build");
    let wasm = target.join("wasm32-unknown-unknown/release/guest.wasm");
    std::fs::read(wasm).expect("cargo wrote the guest")
}

/// The guest, compiled for this machine.
pub struct Guest {
    engine: Engine,
    module: Module,
}

impl Default for Guest {
    fn default() -> Self {
        Self::new()
    }
}

impl Guest {
    /// # Panics
    ///
    /// If the guest cannot be built.
    pub fn new() -> Self {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).expect("the engine starts");
        let module = Module::new(&engine, build()).expect("the guest is Wasm");
        Self { engine, module }
    }

    /// A guest with a memory of its own.
    ///
    /// # Panics
    ///
    /// If the guest does not have what this crate gives it.
    pub fn start(&self) -> Started {
        let mut store = Store::new(&self.engine, ());
        store.set_fuel(u64::MAX).expect("it takes fuel");
        let instance = Instance::new(&mut store, &self.module, &[]).expect("it imports nothing");
        let memory = instance.get_memory(&mut store, "memory").expect("a memory");
        let alloc = instance.get_typed_func(&mut store, "alloc").expect("alloc");
        Started {
            store,
            instance,
            memory,
            alloc,
        }
    }
}

/// An instance of the guest.
pub struct Started {
    store: Store<()>,
    instance: Instance,
    memory: Memory,
    alloc: TypedFunc<u32, u32>,
}

impl Started {
    /// Room for `len` bytes, all zero.
    ///
    /// # Panics
    ///
    /// If the guest has none.
    pub fn room(&mut self, len: usize) -> u32 {
        let len = u32::try_from(len).expect("it fits the guest");
        let room = self.alloc.call(&mut self.store, len);
        room.expect("the guest has room")
    }

    /// # Panics
    ///
    /// If `at` is no place in the guest's memory with room for `bytes`.
    pub fn write(&mut self, at: u32, bytes: &[u8]) {
        let written = self.memory.write(&mut self.store, at as usize, bytes);
        written.expect("the place is in the memory");
    }

    /// Calls `function` on the `len` bytes at `at`. Returns its answer and how many Wasm operations
    /// it took.
    ///
    /// # Panics
    ///
    /// If the guest traps.
    pub fn call(&mut self, function: &str, at: u32, len: usize) -> (u32, u64) {
        let function: TypedFunc<(u32, u32), u32> = self
            .instance
            .get_typed_func(&mut self.store, function)
            .expect("the guest exports it");
        let before = self.store.get_fuel().expect("it takes fuel");
        let answer = function.call(&mut self.store, (at, len as u32));
        let answer = answer.expect("the guest does not trap");
        let after = self.store.get_fuel().expect("it takes fuel");
        (answer, before - after)
    }

    /// What the guest's decoder says of the `len` bytes at `at`: nothing of a module, else its
    /// error.
    ///
    /// # Panics
    ///
    /// As [`Self::call`].
    pub fn verdict(&mut self, at: u32, len: usize) -> Option<String> {
        let (answer, _) = self.call("verdict", at, len);
        if answer == 0 {
            return None;
        }
        let text = &self.memory.data(&self.store)[answer as usize..];
        let (len, text) = text.split_first_chunk().expect("a length");
        let text = &text[..u32::from_le_bytes(*len) as usize];
        Some(String::from_utf8(text.to_vec()).expect("a text"))
    }
}
