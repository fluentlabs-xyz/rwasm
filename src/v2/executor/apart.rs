//! Instances whose code another machine than the interpreter runs.
//!
//! A program that is proved can have a cheaper way to run a module than to interpret it. The module
//! then [carries](Module::for_machine) that machine in place of its functions, and an
//! [`Instance`](super::Instance) of it is one as any other: the host reaches its memory, its fuel and
//! its data, and it pauses and goes on. What is not the same: it counts nothing, and its globals are
//! asked of the [`Run`].
//!
//! The memory and the fuel stay with the instance, which hands them to the machine as [`Parts`].
//! There the machine finds all that the interpreter does beside the registers, by the same functions:
//! so what an operation charges, and in which order it traps, is said once.

use super::{
    bulk,
    host::Serves,
    tables::{self, Tables},
    Error, Instance, Outcome, Pause, Position,
};
use crate::{
    v2::{fuel::FuelMeter, Module},
    GlobalMemory, TrapCode, UntypedValue,
};
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::fmt;

/// The bytes of a memory that one mark stands for, see [`Parts::origin`].
pub const MARKED: usize = crate::vm::MARKED;

/// The bytes in front of a memory that hold its marks.
pub const MARKS_BELOW: usize = crate::vm::MARKS_BELOW;

/// The most of the fuel that a machine has at hand, see [`Parts::near_fuel`].
pub const MOST_NEAR: u32 = crate::v2::fuel::MOST_NEAR;

/// The code of one module for a machine beside the interpreter.
pub trait Machine: fmt::Debug + Send + Sync {
    /// Makes room for an instance of `module`, which carries this code: its globals and its table 0,
    /// as the module has them. Its registers are those of [`Run::start`].
    ///
    /// # Errors
    ///
    /// There is no room. The interpreter then runs the module that comes instead: the same one, with
    /// its functions.
    fn begin(self: Arc<Self>, module: &Module) -> Result<Box<dyn Run>, Arc<Module>>;

    /// The index of the signature of what a reference names, which is not null, as
    /// [`Module::signature_of`] has it for a module with its functions.
    fn signature(&self, reference: u32) -> u16;
}

/// An instance on a machine beside the interpreter. Dropped, it gives back its room.
pub trait Run: Send {
    /// Runs the function of an entry, which has one, on `params`, whose number is right.
    ///
    /// # Errors
    ///
    /// The trap of the code or of the host. The memory, the fuel and the tables stay as they are
    /// then.
    fn start(
        &mut self,
        parts: &mut Parts<'_>,
        entry: usize,
        params: &[UntypedValue],
    ) -> Result<Stop, TrapCode>;

    /// Goes on where a call of the host paused, which returned these words, as many as it returns.
    ///
    /// # Errors
    ///
    /// Those of [`Self::start`].
    fn resume(
        &mut self,
        parts: &mut Parts<'_>,
        returned: &[UntypedValue],
    ) -> Result<Stop, TrapCode>;

    /// The first registers of the entry function, where its results are once it has ended.
    fn results(&self, results: &mut [UntypedValue]);

    /// A global cell of the module, as the last run left it.
    fn global(&self, cell: u32) -> u32;
}

/// Why a machine stopped without a trap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The entry function returned.
    Ended,
    /// A call of the host asked for a pause. It returns so many words.
    Paused { results: u16 },
}

/// The machine that a module carries. Two are the same if they are one.
#[derive(Clone, Debug)]
pub(crate) struct Carried(pub(crate) Arc<dyn Machine>);

impl PartialEq for Carried {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Carried {}

/// The run of an instance.
pub(super) struct Apart {
    pub(super) run: Box<dyn Run>,
    /// How many words the entry function returns that ran last.
    results: u16,
}

impl Apart {
    pub(super) fn new(run: Box<dyn Run>) -> Self {
        Self { run, results: 0 }
    }
}

/// What a machine reaches of the instance that it runs, beside its own.
pub struct Parts<'a> {
    module: &'a Module,
    memory: &'a mut GlobalMemory,
    fuel: &'a mut FuelMeter,
    tables: &'a mut Tables,
    host: &'a mut dyn Serves,
}

impl<'a> Parts<'a> {
    pub fn module(&self) -> &'a Module {
        self.module
    }

    /// The bytes of the memory.
    pub fn memory_len(&self) -> usize {
        self.memory.data().len()
    }

    /// The first byte of the memory, which lies where a word may. Any growth moves it.
    ///
    /// The machine may read and write [`Self::memory_len`] bytes there, for as long as no function
    /// here is called. It sets a mark for each write: the word at four times the number of the piece
    /// in the [`MARKS_BELOW`] bytes in front becomes 1, a piece being [`MARKED`] bytes. The eight
    /// bytes behind the memory can be read, and written as they are.
    pub fn origin(&mut self) -> *mut u8 {
        self.memory.origin()
    }

    /// The part of the fuel that the machine may charge by itself, at most [`MOST_NEAR`].
    pub fn near_fuel(&self) -> u32 {
        self.fuel.near()
    }

    /// Says what the machine left of [`Self::near_fuel`].
    pub fn set_near_fuel(&mut self, near: u32) {
        self.fuel.set_near(near);
    }

    /// Charges `cost`, or nothing.
    ///
    /// # Errors
    ///
    /// [`TrapCode::OutOfFuel`] where less is left.
    #[inline(always)]
    pub fn charge(&mut self, cost: u32) -> Result<(), TrapCode> {
        self.fuel.charge(cost)
    }

    fn charges_bulk(&self) -> bool {
        self.module.metering().charges_bulk()
    }

    /// `memory.grow`: the pages that the memory had, or `u32::MAX`.
    ///
    /// # Errors
    ///
    /// [`TrapCode::OutOfFuel`].
    pub fn grow_memory(&mut self, delta: u32) -> Result<u32, TrapCode> {
        let pages = self.memory.current_pages().into();
        let charges_bulk = self.charges_bulk();
        bulk::grow(
            self.module,
            self.memory,
            self.fuel,
            charges_bulk,
            pages,
            delta,
        )
    }

    /// `memory.copy` of `[dst, src, len]`.
    ///
    /// # Errors
    ///
    /// [`TrapCode::OutOfFuel`], or behind the charge [`TrapCode::MemoryOutOfBounds`].
    pub fn copy_memory(&mut self, range: [u32; 3]) -> Result<(), TrapCode> {
        bulk::copy(self.memory, self.fuel, self.charges_bulk(), range)
    }

    /// `memory.fill` of `[dst, value, len]`.
    ///
    /// # Errors
    ///
    /// Those of [`Self::copy_memory`].
    pub fn fill_memory(&mut self, range: [u32; 3]) -> Result<(), TrapCode> {
        bulk::fill(self.memory, self.fuel, self.charges_bulk(), range)
    }

    /// `memory.init` of `[dst, src, len]` from a data segment.
    ///
    /// # Errors
    ///
    /// Those of [`Self::copy_memory`]. A length past the segment as it was declared charges nothing.
    pub fn init_memory(&mut self, segment: u32, range: [u32; 3]) -> Result<(), TrapCode> {
        let charges_bulk = self.charges_bulk();
        bulk::init(
            self.module,
            self.tables,
            self.memory,
            self.fuel,
            charges_bulk,
            segment as usize,
            range,
        )
    }

    /// The entries of a table but the first, whose entries the machine has: this one is empty.
    pub fn table(&mut self, table: u32) -> &mut Vec<u32> {
        self.tables.entries(table as usize)
    }

    /// The size of `table` with `delta` entries more than `old`, once they are paid; `None` past its
    /// limit, where nothing is paid.
    ///
    /// # Errors
    ///
    /// [`TrapCode::OutOfFuel`].
    pub fn grown_table(
        &mut self,
        table: u32,
        old: u32,
        delta: u32,
    ) -> Result<Option<u32>, TrapCode> {
        tables::grown(self.module, self.fuel, table as usize, old, delta)
    }

    /// Charges for `len` entries that an instruction fills or copies.
    ///
    /// # Errors
    ///
    /// [`TrapCode::OutOfFuel`].
    pub fn charge_entries(&mut self, len: u32) -> Result<(), TrapCode> {
        tables::charge(self.module, self.fuel, len)
    }

    /// The references that `table.init` copies from an element segment, once they are paid.
    ///
    /// # Errors
    ///
    /// [`TrapCode::TableOutOfBounds`], [`TrapCode::OutOfFuel`].
    pub fn elements(&mut self, segment: u32, src: u32, len: u32) -> Result<&'a [u32], TrapCode> {
        self.tables
            .elements(self.module, self.fuel, segment as usize, src, len)
    }

    pub fn drop_elements(&mut self, segment: u32) {
        self.tables.drop_elements(segment as usize);
    }

    pub fn drop_data(&mut self, segment: u32) {
        self.tables.drop_data(segment as usize);
    }

    /// Charges for a call of `import` and makes it, with the params in the first words of `window`,
    /// which has room for them and for the results that replace them. That the call may be made at its
    /// depth is for the machine to say.
    ///
    /// # Errors
    ///
    /// The host's, [`TrapCode::InterruptionCalled`] where it asks for a pause, or that of a charge.
    pub fn call_host(&mut self, import: u32, window: &mut [u32]) -> Result<(), TrapCode> {
        let import = &self.module.imports()[import as usize];
        let signature = &self.module.signatures()[usize::from(import.signature)];
        bulk::call_host(self.host, self.memory, self.fuel, import, signature, window)
    }
}

impl<T> Instance<T> {
    /// The machine beside the interpreter that runs this instance, if one does.
    pub fn apart(&self) -> Option<&dyn Run> {
        self.apart.as_ref().map(|apart| &*apart.run)
    }

    /// Runs `with` on the machine of this instance.
    fn on_machine(
        &mut self,
        results: &mut [UntypedValue],
        with: impl FnOnce(&mut Apart, &mut Parts<'_>) -> Result<Stop, TrapCode>,
    ) -> Result<Outcome, Error> {
        let apart = self
            .apart
            .as_mut()
            .expect("the caller has seen the machine");
        let mut parts = Parts {
            module: &self.module,
            memory: &mut self.memory,
            fuel: &mut self.fuel,
            tables: &mut self.tables,
            host: &mut self.host,
        };
        match with(apart, &mut parts).map_err(Error::Trap)? {
            Stop::Ended => {
                apart.run.results(results);
                Ok(Outcome::Ended)
            }
            Stop::Paused { results } => {
                let window = Position::START;
                self.paused = Some(Pause { window, results });
                Ok(Outcome::Paused)
            }
        }
    }

    /// As [`Instance::execute`], once its slices are found to fit.
    pub(super) fn start_apart(
        &mut self,
        entry: usize,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> Result<Outcome, Error> {
        let returned = results.len() as u16;
        self.on_machine(results, |apart, parts| {
            apart.results = returned;
            apart.run.start(parts, entry, params)
        })
    }

    /// As [`Instance::resume`], once its slices are found to fit.
    pub(super) fn resume_apart(
        &mut self,
        returned: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> Result<Outcome, Error> {
        self.on_machine(results, |apart, parts| apart.run.resume(parts, returned))
    }

    /// How many words the entry function returns that ran last on the machine.
    pub(super) fn results_apart(&self) -> Option<u16> {
        self.apart.as_ref().map(|apart| apart.results)
    }
}
