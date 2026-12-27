//! What v2's compiler allocates for a module that emits next to nothing: any contract's author
//! chooses it, and no limit on the emitted code bounds it.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
};

use rwasm::{
    v2::{Error, Module, Source, MAX_TYPES},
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

/// What is held is counted for the whole process, so one test runs at a time.
static ALONE: Mutex<()> = Mutex::new(());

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
    let compiled = Module::compile(&wasm, "main", 1, 1 << 20, &linker, None, Source::LeftOut);
    let error = compiled.unwrap_err().to_string();
    assert!(error.contains("type mismatch"), "{error}");
    PEAK.load(Ordering::Relaxed) - before
}

/// The types of a block are held once, however many open blocks have them.
#[test]
fn blocks_of_a_wide_type_take_no_more_memory_than_those_of_a_narrow_one() {
    let _alone = ALONE.lock().unwrap();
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

/// The number of types stands in front of them, so it alone says how much to hold.
#[test]
fn a_module_of_too_many_types_is_refused_before_any_is_read() {
    let _alone = ALONE.lock().unwrap();
    for types in [MAX_TYPES + 1, u32::MAX >> 4] {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        // the number takes four bytes, seven bits in each
        let number = [0, 7, 14, 21].map(|shift| {
            let more = if shift < 21 { 0x80 } else { 0 };
            (types >> shift) as u8 & 0x7f | more
        });
        wasm.push(1);
        let types_len = 100;
        wasm.push(types_len);
        wasm.extend(number);
        wasm.resize(wasm.len() + usize::from(types_len) - number.len(), 0x60);
        let before = HELD.load(Ordering::Relaxed);
        PEAK.store(before, Ordering::Relaxed);
        let linker = ImportLinker::default();
        let compiled = Module::compile(&wasm, "main", 1, 1, &linker, None, Source::LeftOut);
        let held = PEAK.load(Ordering::Relaxed) - before;
        assert!(
            matches!(compiled, Err(Error::TooManyTypes { types: found }) if found == types),
            "{compiled:?}"
        );
        assert!(held < 20_000, "{held} bytes for {types} types");
    }
}
