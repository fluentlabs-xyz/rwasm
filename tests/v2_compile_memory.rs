//! What v2's compiler allocates for a module that emits next to nothing: any contract's author
//! chooses it, and no limit on the emitted code bounds it.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
};

use rwasm::{
    v2::{Care, Module},
    ImportLinker,
};

struct Counting;

static HELD: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(held, Ordering::Relaxed);
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const BLOCKS: usize = 2_000;

/// The most memory held until the compiler refuses `body`, where `$t` returns `results` i64.
fn held(results: usize, body: &str) -> usize {
    let results = " i64".repeat(results);
    let wasm = wat::parse_str(format!(
        r#"(module (type $t (func (result{results}))) (func (export "main") {body}))"#
    ))
    .unwrap();
    let before = HELD.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let linker = ImportLinker::default();
    let compiled = Module::compile(&wasm, "main", 1, 1 << 20, &linker, None, Care::Plain);
    let error = compiled.unwrap_err().to_string();
    assert!(error.contains("type mismatch"), "{error}");
    PEAK.load(Ordering::Relaxed) - before
}

/// The types of a block are held once, however many open blocks have them.
#[test]
fn blocks_of_a_wide_type_take_no_more_memory_than_those_of_a_narrow_one() {
    // refused where all blocks are open: at each end the validator logs the results, though only
    // in a debug build, which would hide what the compiler holds
    let open = "block (type $t) ".repeat(BLOCKS);
    let nested = format!("{open} i32.const 0 i64.eqz") + &" end".repeat(BLOCKS);
    for (name, body) in [
        ("dead", format!("unreachable {nested}")),
        ("entered", nested),
    ] {
        let [narrow, wide] = [1, 1_000].map(|results| held(results, &body));
        assert!(
            wide < narrow + 50_000,
            "{name}: {wide} bytes, {narrow} for blocks of one result"
        );
    }
}
