//! One program on both versions.

use rwasm::v2::{
    testgen::host::{self, Host},
    Error, FuelConfig, Instance, Module, Outcome, Source,
};
use rwasm::{TrapCode, UntypedValue, N_DEFAULT_MAX_CODE_LEN};
use rwasm_v1::{
    v2::testgen::host as host_v1, CompilationConfig, StoreTr as _, StrategyDefinition,
    StrategyExecutor, Value,
};
use std::{fmt::Debug, sync::Arc};
use wasmparser::{Parser, Payload, ValType};

/// A program compiled for both versions with the same charges.
pub struct Pair {
    wasm: Vec<u8>,
    page_limit: u32,
    v1: StrategyDefinition,
    v2: Arc<Module>,
}

/// What [`Pair::run`] found.
#[derive(Default)]
pub struct Found {
    pub differences: Vec<String>,
    /// The fuel that version 1 consumed.
    pub consumed: u64,
    /// The runs that version 1 ended for its stack and version 2 did not.
    pub further: usize,
    /// The runs that version 1 ended for its stack and version 2, in the same state, for the type of
    /// a table's entry: with 1,024 calls open version 1 counts an indirect call before it looks at
    /// the type.
    pub type_first: usize,
}

/// What a run left, in words that both versions have.
#[derive(Debug, PartialEq)]
struct Left {
    end: Result<Vec<i32>, String>,
    globals: Vec<u32>,
    /// Consumed and left.
    fuel: (u64, Option<u64>),
    calls: Vec<String>,
}

const OVERFLOW: TrapCode = TrapCode::StackOverflow;

fn text(value: impl Debug) -> String {
    format!("{value:?}")
}

impl Pair {
    /// # Errors
    ///
    /// Why version 2 does not compile it.
    ///
    /// # Panics
    ///
    /// If version 1 does not compile it.
    pub fn compile(wasm: &[u8], page_limit: u32, fuel: Option<FuelConfig>) -> Result<Self, Error> {
        let further = fuel.unwrap_or_default();
        let config = CompilationConfig::default()
            .with_entrypoint_name("main".into())
            .with_consume_fuel(fuel.is_some())
            .with_consume_fuel_for_bulk_ops(further.bulk_operations)
            .with_consume_fuel_for_params_and_locals(further.params_and_locals)
            .with_builtins_consume_fuel(further.host_schedules)
            .with_max_allowed_memory_pages(page_limit)
            .with_import_linker(Arc::new(host_v1::import_linker()));
        let limit = N_DEFAULT_MAX_CODE_LEN;
        let linker = host::import_linker();
        let source = Source::LeftOut;
        let compiled = Module::compile(wasm, "main", page_limit, limit, &linker, fuel, source)?;
        Ok(Self {
            wasm: wasm.to_vec(),
            page_limit,
            v1: StrategyDefinition::new_as_rwasm(config, wasm).expect("version 1 compiles it"),
            v2: compiled.module.into(),
        })
    }

    fn on_v1(&self, limit: Option<u64>) -> Result<OnV1, String> {
        let handler =
            |caller: &mut rwasm_v1::TypedCaller<'_, host_v1::Host>,
             id,
             params: &[Value],
             results: &mut [Value]| { host_v1::handler(caller, id, params, results) };
        let linker = Arc::new(host_v1::import_linker());
        let host = host_v1::Host::default();
        let pages = Some(self.page_limit);
        let executor = self.v1.create_executor(linker, host, handler, limit, pages);
        Ok(OnV1(executor.map_err(text)?))
    }

    fn on_v2(&self, limit: Option<u64>) -> Result<Instance<Host>, String> {
        let instance = Instance::with_fuel_limit(
            self.v2.clone(),
            Host::default(),
            |caller, id, params, results| host::handler(caller, id, params, results),
            limit,
        );
        instance.map_err(|error| match error {
            Error::Instantiation { code, .. } => text(code),
            error => panic!("{error}"),
        })
    }

    /// Runs the program on every input in turn, on one instance of each version, which keeps its
    /// memory, globals, fuel and log of host calls between runs, and describes each disagreement.
    ///
    /// Where a run of version 1 has no room on its stack and the same one of version 2 goes on, the
    /// two have nothing in common from there on, and both begin anew. The reverse is a
    /// disagreement: nothing takes more of the stack than it did.
    pub fn run(&self, inputs: &[Vec<i32>], limit: Option<u64>) -> Found {
        let mut found = Found::default();
        let (mut v1, mut v2) = match (self.on_v1(limit), self.on_v2(limit)) {
            (Ok(v1), Ok(v2)) => (v1, v2),
            (v1, v2) => {
                let (v1, v2) = (v1.err(), v2.err());
                if v1 != v2 {
                    let difference = format!("instantiation: v1 {v1:?}, v2 {v2:?}");
                    found.differences.push(difference);
                }
                return found;
            }
        };
        let entry = self.v2.entries()[0].expect("`main` is there");
        let results = self.v2.functions()[entry as usize].results().into();
        for input in inputs {
            let mut expected = v1.run(input, results, &self.wasm);
            let left = run_v2(&mut v2, input, results, &self.wasm);
            found.consumed = expected.fuel.0;
            let overflow = Err(text(OVERFLOW));
            let mistyped = Err(text(TrapCode::BadSignature));
            if expected.end == overflow && left.end == mistyped {
                expected.end = mistyped;
                if left == expected {
                    found.type_first += 1;
                } else {
                    expected.end = overflow.clone();
                }
            }
            if expected.end == overflow && left.end != overflow {
                found.further += 1;
                let fresh = (self.on_v1(limit), self.on_v2(limit));
                (v1, v2) = (
                    fresh.0.expect("it was there"),
                    fresh.1.expect("it was there"),
                );
                continue;
            }
            if left != expected {
                let difference =
                    format!("on {input:?} under {limit:?}: v1 {expected:?}, v2 {left:?}");
                found.differences.push(difference);
            }
            let memory = v1.0.snapshot_memory().expect("the rWasm machine has one");
            if v2.memory() != memory {
                let at = memory.iter().zip(v2.memory()).position(|(a, b)| a != b);
                found.differences.push(format!(
                    "on {input:?}: memories of {} and {} bytes differ at {at:?}",
                    memory.len(),
                    v2.memory().len()
                ));
            }
        }
        found
    }

    /// One call of each of `calls`, an input and a fuel limit of its own, on one instance of each
    /// version with a new host for each call, and what differs.
    pub fn calls(&self, calls: &[(Vec<i32>, u64)]) -> Vec<String> {
        let mut v1 = self.on_v1(Some(0)).expect("nothing is charged");
        let mut v2 = self.on_v2(Some(0)).expect("nothing is charged");
        let mut differences = Vec::new();
        for (call, (input, limit)) in calls.iter().enumerate() {
            *v1.0.data_mut() = host_v1::Host::default();
            v1.0.reset_fuel(*limit);
            *v2.data_mut() = Host::default();
            Instance::reset_fuel(&mut v2, *limit);
            let expected = v1.run(input, 1, &self.wasm);
            let left = run_v2(&mut v2, input, 1, &self.wasm);
            if left != expected || v1.0.snapshot_memory().unwrap() != v2.memory() {
                differences.push(format!("call {call}: v1 {expected:?}, v2 {left:?}"));
            }
        }
        differences
    }

    /// How the instantiation under `limit` fails on each version, if it does.
    pub fn instantiation(&self, limit: Option<u64>) -> [Option<String>; 2] {
        [self.on_v1(limit).err(), self.on_v2(limit).err()]
    }
}

struct OnV1(StrategyExecutor<host_v1::Host>);

impl OnV1 {
    fn run(&mut self, input: &[i32], results: usize, wasm: &[u8]) -> Left {
        let params: Vec<Value> = input.iter().map(|&word| Value::I32(word)).collect();
        let mut out = vec![Value::I32(0); results];
        self.0.data_mut().halted = false;
        let mut end = self.0.execute("main", &params, &mut out);
        if self.0.data().halted {
            // version 1 reports a halt as success with zero results
            assert_eq!(end, Ok(()));
            end = Err(rwasm_v1::TrapCode::ExecutionHalted);
        }
        let words = out
            .iter()
            .map(|value| value.i32().expect("results are i32s"));
        let StrategyExecutor::Rwasm { store, .. } = &self.0;
        let mut globals = Vec::new();
        for (i, ty) in mutable_globals(wasm) {
            // the high word of an i64 global `i` is in word `2 * i`, its low word after it
            let word = |k: u32| store.global_word_bits(i * 2 + k);
            match ty {
                ValType::I64 | ValType::F64 => globals.extend([word(1), word(0)]),
                ValType::Ref(_) => globals.push(as_seen(word(0))),
                _ => globals.push(word(0)),
            }
        }
        Left {
            end: end.map(|()| words.collect()).map_err(text),
            globals,
            fuel: (store.fuel_consumed(), self.0.remaining_fuel()),
            calls: self.0.data().calls.iter().map(text).collect(),
        }
    }
}

fn run_v2(instance: &mut Instance<Host>, input: &[i32], results: usize, wasm: &[u8]) -> Left {
    let params: Vec<UntypedValue> = input.iter().map(|&word| word.into()).collect();
    let mut out = vec![UntypedValue::default(); results];
    let end = match instance.execute(0, &params, &mut out) {
        Ok(Outcome::Ended) => Ok(out.iter().map(|word| word.as_i32()).collect()),
        Err(Error::Trap(code)) => Err(text(code)),
        other => panic!("{other:?}"),
    };
    let mut globals = Vec::new();
    // the mutable ones alone have cells
    let mut cells = instance.globals().iter().copied();
    for (_, ty) in mutable_globals(wasm) {
        match ty {
            ValType::I64 | ValType::F64 => globals.extend(cells.by_ref().take(2)),
            ValType::Ref(_) => globals.extend(cells.next().map(as_seen)),
            _ => globals.extend(cells.next()),
        }
    }
    Left {
        end,
        globals,
        fuel: (instance.fuel_consumed(), instance.fuel_remaining()),
        calls: Instance::data(instance).calls.iter().map(text).collect(),
    }
}

/// The index and the type of each mutable global.
fn mutable_globals(wasm: &[u8]) -> Vec<(u32, ValType)> {
    let mut globals = Vec::new();
    for payload in Parser::new(0).parse_all(wasm) {
        if let Payload::GlobalSection(section) = payload.expect("the program is a module") {
            let types = section
                .into_iter()
                .map(|global| global.expect("a global").ty);
            let types = (0..).zip(types).filter(|(_, ty)| ty.mutable);
            globals.extend(types.map(|(i, ty)| (i, ty.content_type)));
        }
    }
    globals
}

/// What a program can tell of a reference: that of version 1 is a place in its code, that of
/// version 2 a number.
fn as_seen(reference: u32) -> u32 {
    u32::from(reference != 0)
}
