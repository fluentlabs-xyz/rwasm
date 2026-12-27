//! The tables of an instance and what it has dropped of the module's segments.

use crate::{
    v2::{fuel::entries_cost, fuel::FuelMeter, Callee, Module, Segment},
    TrapCode,
};
use alloc::{vec, vec::Vec};

#[cfg_attr(test, derive(Clone, PartialEq))]
pub(super) struct Tables {
    tables: Vec<Vec<u32>>,
    dropped_elements: Vec<bool>,
    dropped_data: Vec<bool>,
}

/// The part of `items` that `len` items from `start` on are.
fn part<T>(items: &[T], start: u32, len: u32) -> Option<&[T]> {
    items.get(start as usize..)?.get(..len as usize)
}

fn part_mut<T>(items: &mut [T], start: u32, len: u32) -> Option<&mut [T]> {
    items.get_mut(start as usize..)?.get_mut(..len as usize)
}

/// Whether `len` items from `start` on are inside the length that `segment` is declared with,
/// which comes before the charge for them.
fn is_declared<T>(segment: &Segment<T>, start: u32, len: u32) -> bool {
    let left = segment.declared.checked_sub(start);
    left.is_some_and(|left| len <= left)
}

/// Takes the fuel for an instruction on `len` entries.
fn charge(module: &Module, fuel: &mut FuelMeter, len: u32) -> Result<(), TrapCode> {
    if module.metering().charges_bulk() {
        fuel.charge(entries_cost(len))?;
    }
    Ok(())
}

/// The items that a segment still has.
fn items<T>(segment: &Segment<T>, dropped: bool) -> &[T] {
    if dropped {
        &[]
    } else {
        &segment.items
    }
}

/// The module that each of these takes is the one that the tables were made for.
impl Tables {
    pub(super) fn new(module: &Module) -> Self {
        let tables = module.tables().iter();
        Self {
            tables: tables.map(|table| table.entries.clone()).collect(),
            dropped_elements: vec![false; module.element_segments().len()],
            dropped_data: vec![false; module.data_segments().len()],
        }
    }

    #[inline(always)]
    pub(super) fn get(&self, table: usize, index: u32) -> Result<u32, TrapCode> {
        let entry = self.tables[table].get(index as usize);
        entry.copied().ok_or(TrapCode::TableOutOfBounds)
    }

    /// The function that an indirect call through entry `index` calls.
    #[inline(always)]
    pub(super) fn callee(
        &self,
        module: &Module,
        table: usize,
        index: u32,
    ) -> Result<Callee, TrapCode> {
        let reference = self.get(table, index)?;
        module.callee(reference).ok_or(TrapCode::IndirectCallToNull)
    }

    pub(super) fn set(&mut self, table: usize, index: u32, value: u32) -> Result<(), TrapCode> {
        let entry = self.tables[table].get_mut(index as usize);
        *entry.ok_or(TrapCode::TableOutOfBounds)? = value;
        Ok(())
    }

    pub(super) fn size(&self, table: usize) -> u32 {
        self.tables[table].len() as u32
    }

    /// Grows the table and gives its old size, or `u32::MAX` and no charge past its limit.
    pub(super) fn grow(
        &mut self,
        module: &Module,
        fuel: &mut FuelMeter,
        table: usize,
        value: u32,
        delta: u32,
    ) -> Result<u32, TrapCode> {
        let old = self.size(table);
        let limit = module.tables()[table].limit;
        let Some(size) = old.checked_add(delta).filter(|&size| size <= limit) else {
            return Ok(u32::MAX);
        };
        charge(module, fuel, delta)?;
        self.tables[table].resize(size as usize, value);
        Ok(old)
    }

    pub(super) fn fill(
        &mut self,
        module: &Module,
        fuel: &mut FuelMeter,
        table: usize,
        [dst, value, len]: [u32; 3],
    ) -> Result<(), TrapCode> {
        charge(module, fuel, len)?;
        part_mut(&mut self.tables[table], dst, len)
            .ok_or(TrapCode::TableOutOfBounds)?
            .fill(value);
        Ok(())
    }

    pub(super) fn copy(
        &mut self,
        module: &Module,
        fuel: &mut FuelMeter,
        [to, from]: [usize; 2],
        [dst, src, len]: [u32; 3],
    ) -> Result<(), TrapCode> {
        charge(module, fuel, len)?;
        let from = part(&self.tables[from], src, len).ok_or(TrapCode::TableOutOfBounds)?;
        let moved = from.to_vec();
        part_mut(&mut self.tables[to], dst, len)
            .ok_or(TrapCode::TableOutOfBounds)?
            .copy_from_slice(&moved);
        Ok(())
    }

    pub(super) fn init(
        &mut self,
        module: &Module,
        fuel: &mut FuelMeter,
        table: usize,
        segment: usize,
        [dst, src, len]: [u32; 3],
    ) -> Result<(), TrapCode> {
        let from = &module.element_segments()[segment];
        if !is_declared(from, src, len) {
            return Err(TrapCode::TableOutOfBounds);
        }
        charge(module, fuel, len)?;
        let from = part(items(from, self.dropped_elements[segment]), src, len);
        let to = part_mut(&mut self.tables[table], dst, len);
        let (Some(from), Some(to)) = (from, to) else {
            return Err(TrapCode::TableOutOfBounds);
        };
        to.copy_from_slice(from);
        Ok(())
    }

    /// The bytes that `memory.init` copies, once `charge` has taken what `len` of them cost.
    pub(super) fn data<'m>(
        &self,
        module: &'m Module,
        segment: usize,
        src: u32,
        len: u32,
        charge: impl FnOnce() -> Result<(), TrapCode>,
    ) -> Result<&'m [u8], TrapCode> {
        let from = &module.data_segments()[segment];
        if !is_declared(from, src, len) {
            return Err(TrapCode::MemoryOutOfBounds);
        }
        charge()?;
        part(items(from, self.dropped_data[segment]), src, len).ok_or(TrapCode::MemoryOutOfBounds)
    }

    pub(super) fn drop_elements(&mut self, segment: usize) {
        self.dropped_elements[segment] = true;
    }

    pub(super) fn drop_data(&mut self, segment: usize) {
        self.dropped_data[segment] = true;
    }
}
