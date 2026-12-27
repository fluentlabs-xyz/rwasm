//! The v2 machine beside the code that Wasmtime compiles of the same Wasm: what the tests of the
//! stack's limits compare.

use rwasm::{
    v2::{self, FuelConfig, HostCaller, Instance, Module, Outcome, Source},
    wasmtime::{compile_wasmtime_module, WasmtimeExecutor},
    CompilationConfig, CompilationError, ImportLinker, StoreTr, TrapCode, TypedCaller,
    UntypedValue, Value, N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES,
};
use std::sync::Arc;

/// Serves every import.
pub type HostFunction = fn(&[Value], &mut [Value]) -> Result<(), TrapCode>;

/// What a run gives, and the fuel that is left of [`FUEL`].
#[derive(Debug, Clone, PartialEq)]
pub struct Ended {
    pub end: Result<Vec<Value>, TrapCode>,
    pub fuel: Option<u64>,
}

pub const FUEL: u64 = 100_000_000;

/// Why neither compiler takes a module.
#[derive(Debug)]
pub struct Refused {
    pub registers: v2::Error,
    pub wasmtime: CompilationError,
}

/// A module compiled for both.
pub struct Both {
    module: Arc<Module>,
    compiled: rwasm::wasmtime::WasmtimeModule,
    linker: Arc<ImportLinker>,
    host: HostFunction,
}

impl Both {
    /// Compiles `wasm`, whose entry is `main` and whose imports `host` serves. Both charge for the
    /// operators and for the calls of the host.
    ///
    /// # Panics
    ///
    /// If one of the compilers takes it and the other does not.
    pub fn new(wasm: &[u8], linker: ImportLinker, host: HostFunction) -> Result<Self, Refused> {
        let linker = Arc::new(linker);
        let fuel = FuelConfig {
            host_schedules: true,
            ..FuelConfig::default()
        };
        let config = CompilationConfig::default_strategy_compatible()
            .with_builtins_consume_fuel(true)
            .with_import_linker(linker.clone());
        let (pages, code) = (N_DEFAULT_MAX_MEMORY_PAGES, N_DEFAULT_MAX_CODE_LEN);
        let module = Module::compile(
            wasm,
            "main",
            pages,
            code,
            &linker,
            Some(fuel),
            Source::LeftOut,
        );
        match (module, compile_wasmtime_module(config, wasm)) {
            (Ok(module), Ok(compiled)) => Ok(Self {
                module: module.module.into(),
                compiled,
                linker,
                host,
            }),
            (Err(registers), Err(wasmtime)) => Err(Refused {
                registers,
                wasmtime,
            }),
            (module, compiled) => panic!(
                "one compiler takes it: v2 {:?}, Wasmtime {:?}",
                module.err(),
                compiled.err()
            ),
        }
    }

    /// Calls `main` on a new instance of each under `fuel`: on that of v2, and on the compiled one.
    /// `results` are values of the types that it gives.
    pub fn run(
        &self,
        params: &[Value],
        results: &[Value],
        fuel: u64,
    ) -> [(&'static str, Ended); 2] {
        [
            ("v2", self.on_v2(params, results, fuel)),
            ("wasmtime", self.on_wasmtime(params, results, fuel)),
        ]
    }

    fn on_v2(&self, params: &[Value], results: &[Value], fuel: u64) -> Ended {
        let mut instance = Instance::with_fuel_limit(
            self.module.clone(),
            self.host,
            |caller: &mut HostCaller<'_, HostFunction>, _, params, results| {
                (caller.data())(params, results)
            },
            Some(fuel),
        )
        .expect("the module can be instantiated");
        let params: Vec<_> = params.iter().flat_map(words).collect();
        let mut out: Vec<_> = results.iter().flat_map(words).collect();
        let end = match instance.execute(0, &params, &mut out) {
            Ok(Outcome::Ended) => {
                let mut words = out.iter().map(|word| word.to_bits());
                let mut word = || words.next().expect("each result has its words");
                Ok(results
                    .iter()
                    .map(|result| match result {
                        Value::I32(_) => Value::I32(word() as i32),
                        Value::I64(_) => {
                            Value::I64((u64::from(word()) | u64::from(word()) << 32) as i64)
                        }
                        other => panic!("no test has the result {other:?}"),
                    })
                    .collect())
            }
            Err(v2::Error::Trap(code)) => Err(code),
            other => panic!("{other:?}"),
        };
        Ended {
            end,
            fuel: instance.fuel_remaining(),
        }
    }

    fn on_wasmtime(&self, params: &[Value], results: &[Value], fuel: u64) -> Ended {
        let mut executor = WasmtimeExecutor::new(
            self.compiled.clone(),
            self.linker.clone(),
            self.host,
            |caller: &mut TypedCaller<'_, HostFunction>,
             _,
             params: &[Value],
             results: &mut [Value]| { (caller.data())(params, results) },
            Some(fuel),
            None,
        )
        .expect("the module can be instantiated");
        let mut results = results.to_vec();
        let end = executor.execute("main", params, &mut results);
        Ended {
            end: end.map(|()| results),
            fuel: executor.remaining_fuel(),
        }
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
