use crate::{
    v2::{fuel::FuelMeter, Signature, ValueType},
    CallerTr, GlobalMemory, StoreTr, SysFuncIdx, TrapCode, Value,
};
use alloc::vec::Vec;
use smallvec::SmallVec;

/// Serves the host calls of an [`Instance`](crate::v2::Instance): the shape of v1's
/// [`SyscallHandler`](crate::SyscallHandler), over a [`HostCaller`].
///
/// It gets the host's function id, the params, and one zero of its type per result, which it
/// overwrites. An error ends the run with that code.
pub type HostHandler<T> =
    fn(&mut HostCaller<'_, T>, SysFuncIdx, &[Value], &mut [Value]) -> Result<(), TrapCode>;

/// What a host function reaches of the instance that called it: the guest's memory, its fuel and
/// the host's data.
pub struct HostCaller<'a, T> {
    memory: &'a mut GlobalMemory,
    fuel: &'a mut FuelMeter,
    data: &'a mut T,
}

impl<T> StoreTr<T> for HostCaller<'_, T> {
    fn memory_read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), TrapCode> {
        self.memory.read(offset, buffer)
    }

    fn memory_read_into_vec(&mut self, offset: usize, length: usize) -> Result<Vec<u8>, TrapCode> {
        self.memory.read_into_vec(offset, length)
    }

    fn memory_write(&mut self, offset: usize, buffer: &[u8]) -> Result<(), TrapCode> {
        self.memory.write(offset, buffer)
    }

    fn data_mut(&mut self) -> &mut T {
        self.data
    }

    fn data(&self) -> &T {
        self.data
    }

    fn try_consume_fuel(&mut self, delta: u64) -> Result<(), TrapCode> {
        self.fuel.charge(delta)
    }

    fn remaining_fuel(&self) -> Option<u64> {
        self.fuel.remaining()
    }

    fn reset_fuel(&mut self, new_fuel_limit: u64) {
        *self.fuel = FuelMeter::new(Some(new_fuel_limit));
    }
}

impl<T> CallerTr<T> for HostCaller<'_, T> {}

/// The host of an instance: its data and the handler of its functions.
pub(super) struct Host<T> {
    pub(super) data: T,
    pub(super) handler: HostHandler<T>,
}

impl<T> Host<T> {
    /// Calls the host's function `id` of type `signature`: the params are the first words of
    /// `window`, and the results replace them.
    ///
    /// # Errors
    ///
    /// The handler's own; [`TrapCode::BadSignature`] if it leaves a result of another type.
    #[inline(never)]
    pub(super) fn call(
        &mut self,
        memory: &mut GlobalMemory,
        fuel: &mut FuelMeter,
        id: SysFuncIdx,
        signature: &Signature,
        window: &mut [u32],
    ) -> Result<(), TrapCode> {
        let mut values = SmallVec::<[Value; 16]>::new();
        let mut words = window.iter();
        let mut word = || words.next().copied().unwrap_or_default();
        for ty in signature.params() {
            values.push(match ty {
                ValueType::I32 => Value::I32(word() as i32),
                ValueType::I64 => {
                    let (low, high) = (word(), word());
                    Value::I64((u64::from(high) << 32 | u64::from(low)) as i64)
                }
            });
        }
        for ty in signature.results() {
            values.push(match ty {
                ValueType::I32 => Value::I32(0),
                ValueType::I64 => Value::I64(0),
            });
        }
        let (params, results) = values.split_at_mut(signature.params().len());
        let data = &mut self.data;
        let mut caller = HostCaller { memory, fuel, data };
        (self.handler)(&mut caller, id, params, results)?;
        let mut words = window.iter_mut();
        let mut set = |word: u32| {
            if let Some(register) = words.next() {
                *register = word;
            }
        };
        for (ty, value) in signature.results().iter().zip(results) {
            match (ty, value) {
                (ValueType::I32, Value::I32(value)) => set(*value as u32),
                (ValueType::I64, Value::I64(value)) => {
                    set(*value as u32);
                    set((*value >> 32) as u32);
                }
                _ => return Err(TrapCode::BadSignature),
            }
        }
        Ok(())
    }
}
