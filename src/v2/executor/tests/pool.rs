//! Memories on slots of a pool, which clears no more than what is marked as written.

use super::*;
use crate::{MemoryPool, MemoryPoolConfig};

/// Every way in which a run writes, each to a page of its own: `main(way)`.
const WRITES: [&str; 9] = [
    "(i32.store8 (i32.const 5000) (i32.const 7))",
    "(i32.store16 (i32.const 9000) (i32.const 7))",
    "(i32.store (i32.const 13000) (i32.const 7))",
    "(i64.store (i32.const 17000) (i64.const 7))",
    // over the end of a page of the host, whose first bytes are then the last ones written
    "(i64.store (i32.const 20476) (i64.const 0x700000000))",
    "(memory.fill (i32.const 25000) (i32.const 7) (i32.const 9))",
    "(memory.copy (i32.const 29000) (i32.const 8) (i32.const 3))",
    "(memory.init $data (i32.const 33000) (i32.const 0) (i32.const 3))",
    // behind a growth
    "(drop (memory.grow (i32.const 1))) (i32.store (i32.const 65544) (i32.const 7))",
];

#[test]
fn an_instance_on_a_used_slot_meets_zeros() {
    for write in WRITES {
        let writes = compile_wat(&format!(
            r#"(module (memory 1) (data (i32.const 8) "abc") (data $data "def")
              (func (export "main") {write}))"#
        ));
        let reads = compile_wat(r#"(module (memory 2) (func (export "main")))"#);
        let pool = MemoryPool::new(MemoryPoolConfig {
            slot_pages: N_DEFAULT_MAX_MEMORY_PAGES,
            // a reset that nobody reads back, so lost marks show here
            verify_reset: false,
            track_dirty: true,
            small_page_prefix: usize::MAX,
            ..MemoryPoolConfig::default()
        });
        let instantiate = |module: &Module| {
            let config = InstanceConfig {
                memory_pool: Some(&pool),
                ..InstanceConfig::default()
            };
            Instance::with_config(module.clone(), (), |_, _, _, _| Ok(()), config).unwrap()
        };
        let mut first = instantiate(&writes);
        assert_eq!(run_v2(&mut first, &[]), Ok(vec![]));
        let written = first.memory().iter().filter(|byte| **byte != 0).count();
        assert!(written > 3, "{write} beside the data");
        let slot = first.memory().as_ptr();
        drop(first);
        let second = instantiate(&reads);
        assert_eq!(second.memory().as_ptr(), slot, "{write}");
        let left = second.memory().iter().position(|byte| *byte != 0);
        assert_eq!(left, None, "{write}");
    }
}

/// A slot that the memory could outgrow would end a `memory.grow` before the limit does.
#[test]
fn a_memory_that_can_outgrow_the_slots_has_a_buffer_of_its_own() {
    let grows = compile_wat(
        r#"(module (memory 1) (func (export "main") (result i32) (memory.grow (i32.const 2))))"#,
    );
    let pool = MemoryPool::new(MemoryPoolConfig {
        slot_pages: 2,
        ..MemoryPoolConfig::default()
    });
    let config = InstanceConfig {
        memory_pool: Some(&pool),
        ..InstanceConfig::default()
    };
    let instance = Instance::with_config(grows, (), |_, _, _, _| Ok(()), config);
    assert_eq!(run_v2(&mut instance.unwrap(), &[]), Ok(vec![1]));
}
