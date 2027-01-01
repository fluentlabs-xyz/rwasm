#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
pub mod apart;
mod bulk;
mod host;
mod registers;
mod run;
mod tables;
#[cfg(test)]
mod tests;

use crate::{
    v2::{
        fuel::{pages_cost, FuelMeter},
        Error, Module,
    },
    GlobalMemory, Pages, StoreTr, TrapCode, UntypedValue,
};
use alloc::{sync::Arc, vec, vec::Vec};
use host::Host;
pub use host::{HostCaller, HostHandler};
use registers::{Position, Registers};
use run::{run, Caller, Observer, Uncounted};
use tables::Tables;

/// A module's state: its memory, its globals, its tables, its fuel and the host's data `T`, which
/// persist from run to run, and where a paused run goes on.
///
/// It shares its module, so whoever brought the bytes of one can drop them, also while a run waits.
pub struct Instance<T = ()> {
    module: Arc<Module>,
    host: Host<T>,
    memory: GlobalMemory,
    globals: Vec<u32>,
    tables: Tables,
    fuel: FuelMeter,
    registers: Registers,
    /// At most [`N_MAX_RECURSION_DEPTH`](crate::N_MAX_RECURSION_DEPTH).
    calls: Vec<Caller>,
    paused: Option<Pause>,
    /// Where another machine than the interpreter runs the code, which has the globals, the table 0
    /// and the registers then: here they stay empty.
    #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
    apart: Option<apart::Apart>,
}

/// What an instance is made with beside its module and its host.
#[derive(Default)]
pub struct InstanceConfig<'a> {
    /// The fuel for everything the instance does, its instantiation included; `None` is no limit. A
    /// limit of `u64::MAX` never runs out.
    pub fuel_limit: Option<u64>,
    /// Whether the instance stays for long after its run. It then leaves the kept buffers of ended
    /// memories, which only the feature `proved-interpreter` has, to those that come and go.
    pub is_lasting: bool,
    /// Where the memory comes from, if a slot of this pool can hold it. Without a pool, or where
    /// that has no slot for it, the memory is one of its own; no result depends on it.
    #[cfg(all(feature = "memory-pool", unix))]
    pub memory_pool: Option<&'a crate::MemoryPool>,
    #[cfg(not(all(feature = "memory-pool", unix)))]
    #[doc(hidden)]
    pub memory_pool: core::marker::PhantomData<&'a ()>,
}

/// How a run came back to the host without a trap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "a paused run has no results yet"]
pub enum Outcome {
    /// The entry function returned.
    Ended,
    /// A host call failed with [`TrapCode::InterruptionCalled`]. The run waits for
    /// [`Instance::resume`]; until then the host can read and write the memory and take fuel.
    Paused,
}

/// What a counted run executed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    /// How often each instruction of each function was executed, the one that trapped included. An
    /// `Offset` record is part of the instruction before it and stays at zero.
    pub executed: Vec<Vec<u64>>,
    /// How often each function was entered, the module's entry by the host included.
    pub entries: Vec<u64>,
}

impl Counts {
    /// The instructions executed. A `BrTable` and the `Br` record it selects are two.
    pub fn instructions(&self) -> u64 {
        self.executed.iter().flatten().sum()
    }
}

/// A host call that has not returned yet. `calls` is as if a function had been entered in its
/// place.
#[derive(Debug, Clone, Copy)]
struct Pause {
    /// Where its results belong.
    window: Position,
    /// How many words they are.
    results: u16,
}

impl Instance {
    /// Instantiates `module` without a host and without a fuel limit: a `CallHost` traps with
    /// [`TrapCode::UnknownExternalFunction`].
    ///
    /// # Panics
    ///
    /// As [`Instance::with_host`].
    pub fn new(module: impl Into<Arc<Module>>) -> Self {
        Self::with_host(module, (), |_, _, _, _| {
            Err(TrapCode::UnknownExternalFunction)
        })
    }
}

impl<T> Instance<T> {
    /// Instantiates `module` without a fuel limit: its memory with the data segments in it, its
    /// globals and its tables. `handler` serves its host calls and works on `data`.
    ///
    /// # Panics
    ///
    /// If the module [traps](Module::instantiation_trap) when it is instantiated.
    pub fn with_host(module: impl Into<Arc<Module>>, data: T, handler: HostHandler<T>) -> Self {
        Self::with_config(module, data, handler, InstanceConfig::default())
            .unwrap_or_else(|error| panic!("{error}, and no charge fails without a fuel limit"))
    }

    /// As [`Instance::with_host`], with `fuel_limit` for everything the instance does, its
    /// instantiation included; `None` is no limit. A limit of `u64::MAX` never runs out.
    ///
    /// # Errors
    ///
    /// As [`Instance::with_config`].
    ///
    /// # Panics
    ///
    /// As [`Instance::with_config`].
    pub fn with_fuel_limit(
        module: impl Into<Arc<Module>>,
        data: T,
        handler: HostHandler<T>,
        fuel_limit: Option<u64>,
    ) -> Result<Self, Error> {
        let config = InstanceConfig {
            fuel_limit,
            ..InstanceConfig::default()
        };
        Self::with_config(module, data, handler, config)
    }

    /// Instantiates `module` with what `config` says. `handler` serves its host calls and works on
    /// `data`.
    ///
    /// # Errors
    ///
    /// [`Error::Instantiation`] when the initial memory costs more than the limit, or the module
    /// [traps](Module::instantiation_trap) then.
    ///
    /// # Panics
    ///
    /// If the machine has no room for the initial memory.
    pub fn with_config(
        module: impl Into<Arc<Module>>,
        data: T,
        handler: HostHandler<T>,
        config: InstanceConfig<'_>,
    ) -> Result<Self, Error> {
        let module = module.into();
        let first = module.shared_memory();
        let mut fuel = FuelMeter::new(config.fuel_limit);
        if module.metering().charges_bulk() {
            fuel.charge(pages_cost(first.initial_pages))
                .map_err(|code| Error::Instantiation { code, consumed: 0 })?;
        }
        if let Some(code) = module.instantiation_trap() {
            let consumed = fuel.consumed();
            return Err(Error::Instantiation { code, consumed });
        }
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        let (module, apart) = match module.machine().map(|it| it.clone().begin(&module)) {
            Some(Ok(run)) => (module, Some(apart::Apart::new(run))),
            Some(Err(instead)) => (instead, None),
            None => (module, None),
        };
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        let is_apart = apart.is_some();
        #[cfg(not(all(feature = "proved-interpreter", not(feature = "memory-pool"))))]
        let is_apart = false;
        let first = module.shared_memory();
        let limit = Pages::new_unchecked(first.page_limit);
        let mut memory = empty_memory(limit, &config, is_apart);
        // the module check holds the initial pages to the limit
        if memory.begin(first).is_none() {
            panic!("no room for a memory of {} pages", first.initial_pages);
        }
        let (globals, tables) = match is_apart {
            #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
            true => (Vec::new(), Tables::behind_first(&module)),
            _ => (module.globals().to_vec(), Tables::new(&module)),
        };
        Ok(Self {
            host: Host { data, handler },
            memory,
            globals,
            tables,
            fuel,
            registers: Registers::default(),
            calls: Vec::new(),
            paused: None,
            #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
            apart,
            module,
        })
    }

    /// Runs the function of `entry`, a place among [`Module::entries`], on `params` and writes its
    /// results into `results`, both as words: an i64 is two, the low one first. Where the run
    /// pauses, [`Instance::resume`] writes them.
    ///
    /// The memory, the globals, the tables, the fuel and the host's data are as the last run left
    /// them, a trapped one included; every register of the entry function but the params starts at
    /// zero. An entry without a function does nothing.
    ///
    /// # Errors
    ///
    /// [`Error::Paused`] while a run waits to be resumed; [`Error::NoEntry`] for an entry that the
    /// module was not compiled with; [`Error::ParamCount`] or [`Error::ResultCount`] when the
    /// slices do not match the entry function's signature. All these before anything runs.
    /// [`Error::Trap`] when execution traps or a host call fails, with the handler's code.
    pub fn execute(
        &mut self,
        entry: usize,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> Result<Outcome, Error> {
        self.execute_observed(entry, params, results, &mut Uncounted)
    }

    /// As [`Instance::execute`], on a slower run loop that counts what it executes; the counts
    /// are returned whether the run traps or not. Those of a run that pauses end there, and there are
    /// none of one that [another machine](apart) makes.
    ///
    /// # Errors
    ///
    /// As [`Instance::execute`].
    pub fn execute_counted(
        &mut self,
        entry: usize,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> (Result<Outcome, Error>, Counts) {
        let functions = self.module.functions();
        let mut counts = Counts {
            executed: functions
                .iter()
                .map(|function| vec![0; self.module.code(function).len()])
                .collect(),
            entries: vec![0; functions.len()],
        };
        let result = self.execute_observed(entry, params, results, &mut counts);
        (result, counts)
    }

    fn execute_observed(
        &mut self,
        entry: usize,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
        observer: &mut impl Observer,
    ) -> Result<Outcome, Error> {
        if self.paused.is_some() {
            return Err(Error::Paused);
        }
        let entries = self.module.entries();
        let &index = entries.get(entry).ok_or(Error::NoEntry { entry })?;
        let (expected, returned) = index.map_or((0, 0), |index| self.module.words_of(index));
        if params.len() != usize::from(expected) {
            return Err(Error::ParamCount {
                expected,
                given: params.len(),
            });
        }
        if results.len() != usize::from(returned) {
            return Err(Error::ResultCount {
                expected: returned,
                given: results.len(),
            });
        }
        let Some(index) = index else {
            return Ok(Outcome::Ended);
        };
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        if self.apart.is_some() {
            return self.start_apart(entry, params, results);
        }
        let function = &self.module.functions()[index as usize];
        self.registers.start(function.registers());
        self.calls.clear();
        let window = self.registers.window(Position::START, params.len());
        for (register, param) in window.iter_mut().zip(params) {
            *register = param.to_bits();
        }
        observer.entry(index as usize);
        let start = Caller {
            function: index,
            pc: 0,
            frame: Position::START,
        };
        // SAFETY: a function of the module begins there, its frame was just made, and no caller of
        // an earlier run is left.
        let outcome = unsafe { run(self, start, observer) };
        self.finish(outcome, results)
    }

    /// Goes on with a paused run as if its host call had returned `returned`, words as those of
    /// [`Instance::execute`], and writes the results of the entry function into `results` where it
    /// ends.
    ///
    /// # Errors
    ///
    /// [`Error::NotPaused`] where no run waits; [`Error::HostResultCount`] or
    /// [`Error::ResultCount`] when the slices do not match the signature of the import or of the
    /// entry function. The run then still waits. [`Error::Trap`] as for [`Instance::execute`].
    pub fn resume(
        &mut self,
        returned: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> Result<Outcome, Error> {
        let pause = self.paused.ok_or(Error::NotPaused)?;
        if returned.len() != usize::from(pause.results) {
            return Err(Error::HostResultCount {
                expected: pause.results,
                given: returned.len(),
            });
        }
        let expected = self.entry_results(&pause);
        if results.len() != usize::from(expected) {
            return Err(Error::ResultCount {
                expected,
                given: results.len(),
            });
        }
        self.paused = None;
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        if self.apart.is_some() {
            return self.resume_apart(returned, results);
        }
        let window = self.registers.window(pause.window, returned.len());
        for (register, word) in window.iter_mut().zip(returned) {
            *register = word.to_bits();
        }
        let outcome = match self.calls.pop() {
            // the call was the last thing that the entry function did
            None => Ok(Outcome::Ended),
            // SAFETY: `run` put it on the list as where a call goes on, with everything below it,
            // and neither the registers nor the module have changed since.
            Some(caller) => unsafe { run(self, caller, &mut Uncounted) },
        };
        self.finish(outcome, results)
    }

    /// How many words the entry function of a paused run returns.
    fn entry_results(&self, pause: &Pause) -> u16 {
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        if let Some(results) = self.results_apart() {
            return results;
        }
        // a function that a tail call put in the place of another returns as many
        let first = self.calls.first();
        first.map_or(pause.results, |entry| {
            self.module.functions()[entry.function as usize].results()
        })
    }

    /// Hands over the results of a run that ended.
    fn finish(
        &mut self,
        outcome: Result<Outcome, TrapCode>,
        results: &mut [UntypedValue],
    ) -> Result<Outcome, Error> {
        if let Ok(Outcome::Ended) = outcome {
            let window = self.registers.window(Position::START, results.len());
            for (result, &mut register) in results.iter_mut().zip(window) {
                *result = UntypedValue::from_bits(register);
            }
        }
        outcome.map_err(Error::Trap)
    }

    pub fn module(&self) -> &Arc<Module> {
        &self.module
    }

    /// Whether a run waits for [`Instance::resume`].
    pub fn is_paused(&self) -> bool {
        self.paused.is_some()
    }

    /// The linear memory as the last run left it.
    pub fn memory(&self) -> &[u8] {
        self.memory.data()
    }

    /// The host's data as the last run left them.
    pub fn data(&self) -> &T {
        &self.host.data
    }

    /// The host's data, for the next run to work on.
    pub fn data_mut(&mut self) -> &mut T {
        &mut self.host.data
    }

    /// The fuel consumed since instantiation, which is part of it, or since the last
    /// [`Instance::reset_fuel`]. A charge that failed consumed nothing.
    pub fn fuel_consumed(&self) -> u64 {
        self.fuel.consumed()
    }

    /// What is left of the fuel limit; `None` without one.
    pub fn fuel_remaining(&self) -> Option<u64> {
        self.fuel.remaining()
    }

    /// Replaces the fuel limit and forgets what was consumed.
    pub fn reset_fuel(&mut self, fuel_limit: u64) {
        self.fuel = FuelMeter::new(Some(fuel_limit));
    }

    /// The global cells as the last run left them; none where [another machine](apart) has them.
    pub fn globals(&self) -> &[u32] {
        &self.globals
    }

    /// What a host function reaches of the instance.
    fn caller(&mut self) -> HostCaller<'_, T> {
        HostCaller {
            memory: &mut self.memory,
            fuel: &mut self.fuel,
            data: &mut self.host.data,
        }
    }
}

/// What the host does to an instance between two runs and while one waits.
impl<T> StoreTr<T> for Instance<T> {
    fn memory_read(&mut self, offset: usize, buffer: &mut [u8]) -> Result<(), TrapCode> {
        self.caller().memory_read(offset, buffer)
    }

    fn memory_read_into_vec(&mut self, offset: usize, length: usize) -> Result<Vec<u8>, TrapCode> {
        self.caller().memory_read_into_vec(offset, length)
    }

    fn memory_write(&mut self, offset: usize, buffer: &[u8]) -> Result<(), TrapCode> {
        self.caller().memory_write(offset, buffer)
    }

    fn data_mut(&mut self) -> &mut T {
        &mut self.host.data
    }

    fn data(&self) -> &T {
        &self.host.data
    }

    fn try_consume_fuel(&mut self, delta: u64) -> Result<(), TrapCode> {
        self.caller().try_consume_fuel(delta)
    }

    fn remaining_fuel(&self) -> Option<u64> {
        self.fuel.remaining()
    }

    fn reset_fuel(&mut self, new_fuel_limit: u64) {
        self.caller().reset_fuel(new_fuel_limit);
    }
}

/// A memory without pages. Whoever grows it from there gets a buffer that an ended memory left,
/// where such are kept. One that another machine writes has its marks below.
fn empty_memory(limit: Pages, config: &InstanceConfig<'_>, is_apart: bool) -> GlobalMemory {
    #[cfg(all(feature = "memory-pool", unix))]
    if let Some(lease) = config
        .memory_pool
        .and_then(|pool| pool.lease_for(limit.into()).ok().flatten())
    {
        return GlobalMemory::pooled(lease, limit);
    }
    let mut memory = match is_apart {
        #[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
        true => GlobalMemory::marked_below(limit),
        _ => GlobalMemory::new(Pages::new_unchecked(0), limit),
    };
    if config.is_lasting {
        memory.set_lasting();
    }
    memory
}
