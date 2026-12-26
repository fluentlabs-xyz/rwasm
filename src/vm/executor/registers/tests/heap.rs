//! A heap that notices a write beside an allocation. The loop writes through pointers, and a write
//! that comes before its check still ends with the right trap.
use core::sync::atomic::{AtomicUsize, Ordering};
use std::alloc::{GlobalAlloc, Layout, System};

/// The bytes of a known value before and behind each allocation, more where it is aligned to more.
const GUARD: usize = 64;
const VALUE: u8 = 0xa7;

/// How many allocations were found with another value beside them when they were freed.
static BROKEN: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static HEAP: Guarded = Guarded;

struct Guarded;

/// The bytes before the allocation and the layout with both guards.
fn guarded(layout: Layout) -> (usize, Layout) {
    let before = GUARD.max(layout.align());
    let size = before + layout.size() + GUARD;
    let whole = Layout::from_size_align(size, layout.align()).expect("a small alignment");
    (before, whole)
}

/// Puts the guards into a new block and gives the allocation in it.
///
/// # Safety
///
/// `block` is null or was allocated with the layout that [`guarded`] gives for `layout`.
unsafe fn guard(block: *mut u8, layout: Layout) -> *mut u8 {
    if block.is_null() {
        return block;
    }
    let (before, _) = guarded(layout);
    // SAFETY: both guards and the allocation lie in the block, by its layout.
    unsafe {
        block.write_bytes(VALUE, before);
        let own = block.add(before);
        own.add(layout.size()).write_bytes(VALUE, GUARD);
        own
    }
}

// SAFETY: each block comes from `System` with room for the allocation at its alignment, and goes back
// with the layout that it was allocated with.
unsafe impl GlobalAlloc for Guarded {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the size is not zero; `guard` gets the block of that layout.
        unsafe { guard(System.alloc(guarded(layout).1), layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        unsafe { guard(System.alloc_zeroed(guarded(layout).1), layout) }
    }

    unsafe fn dealloc(&self, own: *mut u8, layout: Layout) {
        let (before, whole) = guarded(layout);
        // SAFETY: `own` came from `guard` with this layout, so both guards lie in its block.
        unsafe {
            let block = own.sub(before);
            let front = core::slice::from_raw_parts(block, before);
            let back = core::slice::from_raw_parts(own.add(layout.size()), GUARD);
            if front.iter().chain(back).any(|byte| *byte != VALUE) {
                BROKEN.fetch_add(1, Ordering::Relaxed);
            }
            System.dealloc(block, whole)
        }
    }
}

/// Whether no allocation that was freed until now had a write beside it.
pub(super) fn is_whole() -> bool {
    BROKEN.load(Ordering::Relaxed) == 0
}

/// The guards themselves: they see a write of one cell on either side.
#[test]
fn a_write_beside_an_allocation_is_seen() {
    let layout = Layout::new::<[u32; 5]>();
    let (before, whole) = guarded(layout);
    for at in [before as isize - 4, (before + layout.size()) as isize] {
        let mut block = vec![0u8; whole.size()];
        // SAFETY: the block has the size of the guarded layout, and `at` lies in it.
        let front_and_back = unsafe {
            guard(block.as_mut_ptr(), layout);
            block
                .as_mut_ptr()
                .offset(at)
                .cast::<u32>()
                .write_unaligned(7);
            (&block[..before], &block[before + layout.size()..])
        };
        let bytes = front_and_back.0.iter().chain(front_and_back.1);
        assert_eq!(bytes.filter(|byte| **byte != VALUE).count(), 4);
    }
}
