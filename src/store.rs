use crate::TrapCode;
use alloc::vec::Vec;

pub fn checked_memory_range_end(offset: usize, length: usize) -> Result<usize, TrapCode> {
    offset
        .checked_add(length)
        .ok_or(TrapCode::MemoryOutOfBounds)
}

/// What the host reaches of a program: its memory, its fuel and the data `T` that the host keeps
/// beside it. The machine of [`v2`](crate::v2) and Wasmtime both have it.
pub trait StoreTr<T> {
    fn memory_read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), TrapCode>;

    fn memory_read_into_vec(&mut self, offset: usize, length: usize) -> Result<Vec<u8>, TrapCode>;

    fn memory_write(&mut self, offset: usize, buffer: &[u8]) -> Result<(), TrapCode>;

    fn data_mut(&mut self) -> &mut T;

    fn data(&self) -> &T;

    fn try_consume_fuel(&mut self, delta: u64) -> Result<(), TrapCode>;

    fn remaining_fuel(&self) -> Option<u64>;

    fn reset_fuel(&mut self, new_fuel_limit: u64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_memory_range_end_rejects_overflow() {
        assert_eq!(
            checked_memory_range_end(usize::MAX, 1).unwrap_err(),
            TrapCode::MemoryOutOfBounds
        );
    }
}
