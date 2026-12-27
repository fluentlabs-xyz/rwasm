//! Tables, the references they hold and the segments that code copies from.

use super::{CheckError, Module};
use crate::N_MAX_TABLE_SIZE;
use alloc::vec::Vec;

/// A table: the references it starts with, and how many entries `table.grow` can give it.
///
/// A reference is a word: zero for null, or one more than the place of a function among the
/// module's imports and then its own functions, which [`Module::callee`] looks up. A reference to
/// something of the host is always null, since no host makes one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Table {
    pub entries: Vec<u32>,
    pub limit: u32,
}

/// What a reference names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callee {
    /// An index into [`Module::imports`].
    Import(u32),
    /// An index into [`Module::functions`].
    Function(u32),
}

/// A segment as `memory.init` or `table.init` finds it at the start.
///
/// Both compare with the length that the segment was `declared` with, dropped or not. One that an
/// instantiation has used up is dropped from the start on, and has no `items`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Segment<T> {
    pub declared: u32,
    pub items: Vec<T>,
}

impl<T> Segment<T> {
    pub(crate) fn passive(items: Vec<T>) -> Self {
        Self {
            // it came from a Wasm binary, which counts in `u32`
            declared: items.len() as u32,
            items,
        }
    }

    pub(crate) fn dropped(declared: usize) -> Self {
        Self {
            declared: declared as u32,
            items: Vec::new(),
        }
    }

    fn is_whole_or_dropped(&self) -> bool {
        self.items.is_empty() || self.items.len() == self.declared as usize
    }
}

/// The reference to the callee at `place`.
pub(crate) fn reference(place: u32) -> u32 {
    place + 1
}

impl Module {
    /// What `reference` names; `None` for null.
    pub fn callee(&self, reference: u32) -> Option<Callee> {
        let place = reference.checked_sub(1)?;
        match place.checked_sub(self.parts.imports.len() as u32) {
            None => Some(Callee::Import(place)),
            Some(function) => {
                ((function as usize) < self.parts.functions.len()).then_some(Callee::Function(function))
            }
        }
    }

    /// The index of the signature of `callee` in [`Module::signatures`].
    pub fn signature_of(&self, callee: Callee) -> u16 {
        match callee {
            Callee::Import(import) => self.parts.imports[import as usize].signature,
            Callee::Function(function) => self.parts.functions[function as usize].signature,
        }
    }

    /// The tables, which an instruction names by index.
    pub fn tables(&self) -> &[Table] {
        &self.parts.tables
    }

    /// The segments that `TableInit` and `ElemDrop` name by index.
    pub fn element_segments(&self) -> &[Segment<u32>] {
        &self.parts.element_segments
    }

    /// The segments that `MemoryInit` and `DataDrop` name by index.
    pub fn data_segments(&self) -> &[Segment<u8>] {
        &self.parts.data_segments
    }
}

/// Checks what the instructions on tables and segments rest on; a module has `callees` imports and
/// functions together.
pub(super) fn check(
    tables: &[Table],
    element_segments: &[Segment<u32>],
    data_segments: &[Segment<u8>],
    callees: usize,
) -> Result<(), CheckError> {
    let named = |references: &[u32]| {
        let largest = references.iter().max();
        largest.is_none_or(|&reference| reference as usize <= callees)
    };
    let sound = |table: &Table| {
        table.limit <= N_MAX_TABLE_SIZE
            && table.entries.len() <= table.limit as usize
            && named(&table.entries)
    };
    if let Some(table) = tables.iter().position(|table| !sound(table)) {
        return Err(CheckError::Table { table });
    }
    let sound = |segment: &Segment<u32>| segment.is_whole_or_dropped() && named(&segment.items);
    if let Some(segment) = element_segments.iter().position(|segment| !sound(segment)) {
        return Err(CheckError::ElementSegment { segment });
    }
    let sound = |segment: &Segment<u8>| segment.is_whole_or_dropped();
    match data_segments.iter().position(|segment| !sound(segment)) {
        Some(segment) => Err(CheckError::DataSegment { segment }),
        None => Ok(()),
    }
}
