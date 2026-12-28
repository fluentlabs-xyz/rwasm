//! The machine of v2 beside the code that Wasmtime compiles of the same Wasm: a test runs a module
//! on both, and nothing that a caller sees may differ.

// each test takes its own part
#![allow(dead_code)]

use rwasm::{
    v2::{self, FuelConfig, Instance, Module, Outcome, Source},
    wasmtime::{compile_wasmtime_module, WasmtimeExecutor, WasmtimeModule},
    CompilationConfig, CompilationError, ImportLinker, StoreTr, SysFuncIdx, TrapCode, UntypedValue,
    Value, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES,
};
use std::sync::Arc;

/// Serves every import.
pub type HostFunction = fn(&mut dyn StoreTr<Host>, &[Value], &mut [Value]) -> Result<(), TrapCode>;

/// What an instance keeps for the host.
pub struct Host {
    function: HostFunction,
    /// The host calls so far.
    calls: Vec<(SysFuncIdx, Vec<Value>)>,
    halted: bool,
}

impl Host {
    fn serve(
        caller: &mut dyn StoreTr<Self>,
        id: SysFuncIdx,
        params: &[Value],
        results: &mut [Value],
    ) -> Result<(), TrapCode> {
        let host = caller.data_mut();
        host.calls.push((id, params.to_vec()));
        let ended = (host.function)(caller, params, results);
        caller.data_mut().halted |= ended == Err(TrapCode::ExecutionHalted);
        ended
    }
}

/// For modules without imports.
pub fn no_host(_: &mut dyn StoreTr<Host>, _: &[Value], _: &mut [Value]) -> Result<(), TrapCode> {
    Err(TrapCode::UnknownExternalFunction)
}

/// What a run leaves that its caller sees.
#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    pub end: Result<Vec<Value>, TrapCode>,
    pub fuel: Option<u64>,
    pub calls: Vec<(SysFuncIdx, Vec<Value>)>,
    /// Empty where the module exports no memory.
    pub memory: Vec<u8>,
}

impl Ended {
    pub fn trap(&self) -> Option<TrapCode> {
        self.end.as_ref().err().copied()
    }
}

/// More than any of the programs takes that does not run out of it.
pub const FUEL: u64 = 100_000_000;

/// A module compiled for both.
pub struct Both {
    module: Arc<Module>,
    compiled: WasmtimeModule,
    linker: Arc<ImportLinker>,
}

impl Both {
    /// Compiles `wasm`, whose entry is `main`, with the default limits. Both charge for the
    /// operators and for the calls of the host.
    ///
    /// # Errors
    ///
    /// Why neither compiler takes it.
    ///
    /// # Panics
    ///
    /// If one takes it and the other does not, or not for the same reason.
    pub fn new(wasm: &[u8], linker: ImportLinker) -> Result<Self, v2::Error> {
        Self::with_limits(
            wasm,
            linker,
            N_DEFAULT_MAX_MEMORY_PAGES,
            N_DEFAULT_MAX_CODE_LEN,
        )
    }

    /// As [`Both::new`], for a module of at most `pages` of memory and `code` instructions.
    pub fn with_limits(
        wasm: &[u8],
        linker: ImportLinker,
        pages: u32,
        code: u32,
    ) -> Result<Self, v2::Error> {
        let linker = Arc::new(linker);
        let fuel = FuelConfig {
            host_schedules: true,
            ..FuelConfig::default()
        };
        let config = CompilationConfig::default()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(true)
            .with_max_allowed_memory_pages(pages)
            .with_max_code_len(code)
            .with_import_linker(linker.clone());
        let source = Source::LeftOut;
        let module = Module::compile(wasm, "main", pages, code, &linker, Some(fuel), source);
        match (module, compile_wasmtime_module(config, wasm)) {
            (Ok(module), Ok(compiled)) => Ok(Self {
                module: module.module.into(),
                compiled,
                linker,
            }),
            (Err(error), Err(CompilationError::Rwasm(other))) => {
                assert_eq!(error.to_string(), other.to_string());
                Err(error)
            }
            (module, compiled) => panic!(
                "v2 {:?}, Wasmtime {:?}",
                module.err().map(|error| error.to_string()),
                compiled.err().map(|error| error.to_string())
            ),
        }
    }

    /// A new instance on each, with `fuel` for everything that it does.
    pub fn instances(&self, function: HostFunction, fuel: Option<u64>) -> Instances {
        let host = || Host {
            function,
            calls: Vec::new(),
            halted: false,
        };
        let v2 = Instance::with_fuel_limit(
            self.module.clone(),
            host(),
            |caller, id, params, results| Host::serve(caller, id, params, results),
            fuel,
        );
        let compiled = WasmtimeExecutor::new(
            self.compiled.clone(),
            self.linker.clone(),
            host(),
            |caller, id, params, results| Host::serve(caller, id, params, results),
            fuel,
            None,
        );
        Instances {
            v2: v2.expect("the module can be instantiated"),
            compiled: compiled.expect("the module can be instantiated"),
        }
    }

    /// Runs `main` once on new instances: see [`Instances::run`].
    pub fn run(
        &self,
        host: HostFunction,
        params: &[Value],
        results: &[Value],
        fuel: Option<u64>,
    ) -> Ended {
        self.instances(host, fuel).run(params, results)
    }
}

/// A module instantiated on both.
pub struct Instances {
    v2: Instance<Host>,
    compiled: WasmtimeExecutor<Host>,
}

impl Instances {
    /// What the host does to an instance between two runs, done to each.
    pub fn each(&mut self, mut act: impl FnMut(&mut dyn StoreTr<Host>)) {
        act(&mut self.v2);
        act(&mut self.compiled);
    }

    /// Runs `main` on both. `results` are values of the types that it gives.
    ///
    /// # Panics
    ///
    /// If the runs differ in anything that [`Ended`] has.
    pub fn run(&mut self, params: &[Value], results: &[Value]) -> Ended {
        let words_in: Vec<_> = params.iter().flat_map(words).collect();
        let mut words_out: Vec<_> = results.iter().flat_map(words).collect();
        let end = match self.v2.execute(0, &words_in, &mut words_out) {
            Ok(Outcome::Ended) => Ok(typed(&words_out, results)),
            Err(v2::Error::Trap(code)) => Err(code),
            other => panic!("{other:?}"),
        };
        let compiled = &mut self.compiled;
        let mut values = results.to_vec();
        let mut compiled_end = compiled.execute("main", params, &mut values);
        if compiled.data().halted {
            // reported as success with zero results
            assert_eq!(compiled_end, Ok(()));
            compiled_end = Err(TrapCode::ExecutionHalted);
        }
        // without an export there is none
        let memory = compiled.snapshot_memory().unwrap_or_default();
        let left = Ended {
            end,
            fuel: self.v2.fuel_remaining(),
            calls: self.v2.data().calls.clone(),
            memory: match memory.is_empty() {
                true => Vec::new(),
                false => self.v2.memory().to_vec(),
            },
        };
        let expected = Ended {
            end: compiled_end.map(|()| values),
            fuel: compiled.remaining_fuel(),
            calls: compiled.data().calls.clone(),
            memory,
        };
        assert!(
            left == expected,
            "{params:?}: v2 {:?}, fuel {:?}, calls {:?}; Wasmtime {:?}, fuel {:?}, calls {:?}; \
             memories equal: {}",
            left.end,
            left.fuel,
            left.calls,
            expected.end,
            expected.fuel,
            expected.calls,
            left.memory == expected.memory
        );
        left
    }
}

/// A value as the words of v2, the low one first.
fn words(value: &Value) -> Vec<UntypedValue> {
    let two = |bits: u64| vec![(bits as u32).into(), ((bits >> 32) as u32).into()];
    match value {
        Value::I32(value) => vec![(*value).into()],
        Value::I64(value) => two(*value as u64),
        Value::F32(value) => vec![value.to_bits().into()],
        Value::F64(value) => two(value.to_bits()),
        other => panic!("no test passes {other:?}"),
    }
}

/// `words` as values of the types of `like`.
fn typed(words: &[UntypedValue], like: &[Value]) -> Vec<Value> {
    let mut words = words.iter().map(|word| word.to_bits());
    let mut word = || words.next().expect("each result has its words");
    let values = like.iter().map(|value| match value {
        Value::I32(_) => Value::I32(word() as i32),
        Value::F32(_) => Value::F32(word().into()),
        Value::I64(_) => Value::I64((u64::from(word()) | u64::from(word()) << 32) as i64),
        Value::F64(_) => Value::F64((u64::from(word()) | u64::from(word()) << 32).into()),
        other => panic!("no test has the result {other:?}"),
    });
    values.collect()
}
