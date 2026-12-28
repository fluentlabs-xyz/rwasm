mod func_ref;
mod import_name;
mod nan_preserving_float;
mod trap_code;
mod units;
mod untyped_value;
mod value;

pub use func_ref::*;
pub use import_name::*;
pub use nan_preserving_float::*;
pub use trap_code::*;
pub use units::*;
pub use untyped_value::*;
pub use value::*;

/// The first two bytes of a stored module, 0xef52 (0x52 stands for 'R' in ASCII). The byte behind
/// them is the version of its form.
pub const RWASM_MAGIC_BYTES: [u8; 2] = [0xef, 0x52];

/// The most calls that can be open at once, those of the host included.
pub const N_MAX_RECURSION_DEPTH: usize = 1024;

/// This constant is driven by WebAssembly standard, default
/// memory page size is 64kB
pub const N_BYTES_PER_MEMORY_PAGE: u32 = 65536;

/// A default number of memory pages 1024 pages (64mB)
pub const N_DEFAULT_MAX_MEMORY_PAGES: u32 = 1024;

/// A hard limit on the maximum number of memory pages that can be allocated: half of what Wasm
/// allows, so that the size of a memory fits `u32`.
pub const N_MAX_ALLOWED_MEMORY_PAGES: u32 = 32768;

/// The null of `funcref` and `externref`.
pub const NULL_FUNC_IDX: u32 = 0u32;

/// The most elements of one table. A table that is declared larger is refused at compile time, and
/// `table.grow` fails above it, on the machine of [`v2`](crate::v2) and in Wasmtime alike.
pub const N_MAX_TABLE_SIZE: u32 = 1024;

/// Default bound on the number of instructions a compiled module may contain: 2 Mi instructions,
/// 16 MiB of code.
///
/// Some operators take many instructions - a branch that keeps `k` values moves each of them - so
/// the output size is not proportional to the input size. Compilation runs on untrusted
/// deployments before anything is metered, which makes an unbounded output an out-of-memory attack
/// on the compiler. The bound is checked while the code is emitted, so a rejected module never
/// costs more than the bound itself.
pub const N_DEFAULT_MAX_CODE_LEN: u32 = 2 * 1024 * 1024;

/// The number by which the host knows one of its functions.
pub type SysFuncIdx = u32;
