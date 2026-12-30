//! What an instance does for the instructions on its whole memory and for a call of the host, for
//! the interpreter's loop and for a machine beside it. Bulk operations pay where `charges_bulk`,
//! which the metering of the module says.

use crate::{
    v2::{
        executor::{host::Serves, tables::Tables},
        fuel::{bulk_cost, pages_cost, FuelMeter},
        Import, Module, Signature,
    },
    GlobalMemory, Pages, TrapCode,
};

/// Grows a memory of `pages` pages by `delta`; its old size, or `u32::MAX` past its limit.
#[inline(always)]
pub(super) fn grow(
    module: &Module,
    memory: &mut GlobalMemory,
    fuel: &mut FuelMeter,
    charges_bulk: bool,
    pages: u32,
    delta: u32,
) -> Result<u32, TrapCode> {
    // no charge where the new size, as a signed number, is above the limit
    let size = pages.wrapping_add(delta);
    if charges_bulk && size as i32 <= module.memory().page_limit as i32 {
        fuel.charge(pages_cost(delta))?;
    }
    let old = Pages::new(delta).and_then(|delta| memory.grow(delta));
    Ok(old.map_or(u32::MAX, u32::from))
}

#[inline(always)]
fn charge(fuel: &mut FuelMeter, charges_bulk: bool, len: u32) -> Result<(), TrapCode> {
    if charges_bulk {
        fuel.charge(bulk_cost(len))?;
    }
    Ok(())
}

#[inline(always)]
pub(super) fn copy(
    memory: &mut GlobalMemory,
    fuel: &mut FuelMeter,
    charges_bulk: bool,
    [dst, src, len]: [u32; 3],
) -> Result<(), TrapCode> {
    charge(fuel, charges_bulk, len)?;
    memory.copy_within(src as usize, dst as usize, len as usize)
}

#[inline(always)]
pub(super) fn fill(
    memory: &mut GlobalMemory,
    fuel: &mut FuelMeter,
    charges_bulk: bool,
    [dst, value, len]: [u32; 3],
) -> Result<(), TrapCode> {
    charge(fuel, charges_bulk, len)?;
    memory
        .tracked_mut(dst as usize, len as usize)?
        .fill(value as u8);
    Ok(())
}

/// Copies a part of the data segment `segment` of the module.
#[inline(always)]
pub(super) fn init(
    module: &Module,
    tables: &Tables,
    memory: &mut GlobalMemory,
    fuel: &mut FuelMeter,
    charges_bulk: bool,
    segment: usize,
    [dst, src, len]: [u32; 3],
) -> Result<(), TrapCode> {
    let bytes = tables.data(module, segment, src, len, || {
        charge(fuel, charges_bulk, len)
    })?;
    memory
        .tracked_mut(dst as usize, len as usize)?
        .copy_from_slice(bytes);
    Ok(())
}

/// Charges for a call of the function `import` of the host, which has this signature, and makes it:
/// the params are the first words of `window`, and the results replace them.
#[inline(always)]
pub(super) fn call_host(
    host: &mut (impl Serves + ?Sized),
    memory: &mut GlobalMemory,
    fuel: &mut FuelMeter,
    import: &Import,
    signature: &Signature,
    window: &mut [u32],
) -> Result<(), TrapCode> {
    fuel.charge(import.params_cost)?;
    fuel.charge(import.schedule.cost(window)?)?;
    host.call(memory, fuel, import.id, signature, window)
}
