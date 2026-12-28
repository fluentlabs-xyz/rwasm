use crate::{ImportLinker, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES};
use alloc::sync::Arc;

/// What Wasmtime compiles a module with: the functions it can import, its limits and what it
/// charges.
#[derive(Clone, Debug)]
pub struct CompilationConfig {
    /// The functions of the host that a module can import. A module without imports needs none.
    pub import_linker: Option<Arc<ImportLinker>>,
    /// Whether the operators of a module charge fuel, by the prices of
    /// [`v2`](crate::v2).
    ///
    /// A bulk operation on a memory or a table costs the same however much it touches: 64 MiB of
    /// `memory.fill` for a handful of fuel. So a guest can buy unbounded work of the host, and
    /// untrusted Wasm belongs on an [`Instance`](crate::v2::Instance), whose module can charge by
    /// size ([`FuelConfig::bulk_operations`](crate::v2::FuelConfig::bulk_operations)).
    pub consume_fuel: bool,
    /// Whether the functions of the host charge the schedules that the linker gives them.
    pub builtins_consume_fuel: bool,
    /// The most pages that the memory of an instance has.
    pub max_allowed_memory_pages: u32,
    /// The most instructions of the module that [`v2`](crate::v2) compiles for the frames; see
    /// [`N_DEFAULT_MAX_CODE_LEN`].
    pub max_code_len: u32,
}

impl Default for CompilationConfig {
    fn default() -> Self {
        Self {
            import_linker: None,
            consume_fuel: true,
            builtins_consume_fuel: false,
            max_allowed_memory_pages: N_DEFAULT_MAX_MEMORY_PAGES,
            max_code_len: N_DEFAULT_MAX_CODE_LEN,
        }
    }
}

impl CompilationConfig {
    pub fn with_import_linker(mut self, import_linker: Arc<ImportLinker>) -> Self {
        self.import_linker = Some(import_linker);
        self
    }

    /// Without fuel for the operators the functions of the host charge none either.
    pub fn with_consume_fuel(mut self, consume_fuel: bool) -> Self {
        self.consume_fuel = consume_fuel;
        if !consume_fuel {
            self.builtins_consume_fuel = false;
        }
        self
    }

    pub fn with_builtins_consume_fuel(mut self, builtins_consume_fuel: bool) -> Self {
        self.builtins_consume_fuel = builtins_consume_fuel;
        self
    }

    pub fn with_max_allowed_memory_pages(mut self, max_allowed_memory_pages: u32) -> Self {
        self.max_allowed_memory_pages = max_allowed_memory_pages;
        self
    }

    pub fn with_max_code_len(mut self, max_code_len: u32) -> Self {
        self.max_code_len = max_code_len;
        self
    }
}
