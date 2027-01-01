use crate::{
    v2::{fuel::FuelMeter, Signature, WasmType},
    ExternRef, FuncRef, GlobalMemory, StoreTr, SysFuncIdx, TrapCode, Value,
};
use alloc::vec::Vec;
use smallvec::SmallVec;

/// Serves the host calls of an [`Instance`](crate::v2::Instance).
///
/// It gets the host's function id, the params, and one zero of its type per result, which it
/// overwrites. An error ends the run with that code, but for [`TrapCode::InterruptionCalled`]: that
/// one [pauses](crate::v2::Outcome::Paused) it, and
/// [`Instance::resume`](crate::v2::Instance::resume) takes the results of the call.
pub type HostHandler<T> =
    fn(&mut HostCaller<'_, T>, SysFuncIdx, &[Value], &mut [Value]) -> Result<(), TrapCode>;

/// What a host function reaches of the instance that called it: the guest's memory, its fuel and
/// the host's data.
pub struct HostCaller<'a, T> {
    pub(super) memory: &'a mut GlobalMemory,
    pub(super) fuel: &'a mut FuelMeter,
    pub(super) data: &'a mut T,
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
        self.fuel.charge_all(delta)
    }

    fn remaining_fuel(&self) -> Option<u64> {
        self.fuel.remaining()
    }

    fn reset_fuel(&mut self, new_fuel_limit: u64) {
        *self.fuel = FuelMeter::new(Some(new_fuel_limit));
    }
}

/// The host of an instance: its data and the handler of its functions.
pub(super) struct Host<T> {
    pub(super) data: T,
    pub(super) handler: HostHandler<T>,
}

/// A host, whatever its data are.
pub(super) trait Serves {
    /// Calls the host's function `id` of type `signature`: the params are the first words of
    /// `window`, and the results replace them. The module check lets no reference into a
    /// `signature`.
    ///
    /// # Errors
    ///
    /// The handler's own; [`TrapCode::BadSignature`] if it leaves a result of another type.
    fn call(
        &mut self,
        memory: &mut GlobalMemory,
        fuel: &mut FuelMeter,
        id: SysFuncIdx,
        signature: &Signature,
        window: &mut [u32],
    ) -> Result<(), TrapCode>;
}

impl<T> Serves for Host<T> {
    #[inline(never)]
    fn call(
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
                WasmType::I32 => Value::I32(word() as i32),
                WasmType::F32 => Value::F32(word().into()),
                WasmType::FuncRef => Value::FuncRef(FuncRef::new(word())),
                WasmType::ExternRef => Value::ExternRef(ExternRef::new(word())),
                WasmType::I64 | WasmType::F64 => {
                    let (low, high) = (word(), word());
                    let bits = u64::from(high) << 32 | u64::from(low);
                    match ty {
                        WasmType::F64 => Value::F64(bits.into()),
                        _ => Value::I64(bits as i64),
                    }
                }
            });
        }
        for ty in signature.results() {
            values.push(match ty {
                WasmType::I32 => Value::I32(0),
                WasmType::I64 => Value::I64(0),
                WasmType::F32 => Value::F32(0.into()),
                WasmType::F64 => Value::F64(0.into()),
                WasmType::FuncRef => Value::FuncRef(FuncRef::null()),
                WasmType::ExternRef => Value::ExternRef(ExternRef::null()),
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
        let halves = |bits: u64| [bits as u32, (bits >> 32) as u32];
        for (ty, value) in signature.results().iter().zip(results) {
            match (ty, value) {
                (WasmType::I32, Value::I32(value)) => set(*value as u32),
                (WasmType::F32, Value::F32(value)) => set(value.to_bits()),
                (WasmType::I64, Value::I64(value)) => {
                    halves(*value as u64).into_iter().for_each(&mut set)
                }
                (WasmType::F64, Value::F64(value)) => {
                    halves(value.to_bits()).into_iter().for_each(&mut set)
                }
                _ => return Err(TrapCode::BadSignature),
            }
        }
        Ok(())
    }
}
