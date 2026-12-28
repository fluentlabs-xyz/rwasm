use crate::{
    error::TestError,
    import_linker::{create_import_linker, print},
};
use rwasm::{
    v2::{self, Entry, EntryType, FuelConfig, Instance, Module, Outcome, Source, WasmType},
    wasmtime::{compile_wasmtime_module, WasmtimeExecutor},
    CompilationConfig, ExternRef, FuncRef, StoreTr, SysFuncIdx, TrapCode, UntypedValue, Value,
    N_DEFAULT_MAX_CODE_LEN, N_DEFAULT_MAX_MEMORY_PAGES,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// The host calls so far.
type Calls = Vec<(SysFuncIdx, Vec<Value>)>;

const FUEL: u64 = 1 << 40;

/// A module instantiated on the machine of v2 and on Wasmtime: every call goes to both, and has to
/// leave the same on them.
#[derive(Clone)]
pub(crate) struct TestingInstanceGroup(Rc<RefCell<Both>>);

struct Both {
    v2: Instance<Calls>,
    compiled: WasmtimeExecutor<Calls>,
    /// The functions that it exports, each at its place among the entries of the module.
    functions: HashMap<String, (usize, Vec<WasmType>)>,
}

impl TestingInstanceGroup {
    pub(crate) fn new(wasm: &[u8]) -> Result<Self, TestError> {
        let linker = create_import_linker();
        let config = CompilationConfig::default()
            .with_consume_fuel(true)
            .with_builtins_consume_fuel(true)
            .with_import_linker(linker.clone());
        let fuel = FuelConfig {
            host_schedules: true,
            ..FuelConfig::default()
        };
        let compiled = compile_wasmtime_module(config, wasm)?;
        let functions: Vec<_> = compiled
            .module()
            .exports()
            .filter_map(|export| {
                let ty = export.ty().func()?.clone();
                let params: Vec<_> = ty.params().map(|ty| wasm_type(&format!("{ty}"))).collect();
                let results: Vec<_> = ty.results().map(|ty| wasm_type(&format!("{ty}"))).collect();
                Some((export.name().to_owned(), params, results))
            })
            .collect();
        let types: Vec<[EntryType; 1]> = functions
            .iter()
            .map(|(_, params, results)| [(&params[..], &results[..])])
            .collect();
        let entries: Vec<(&str, &[EntryType])> = functions
            .iter()
            .zip(&types)
            .map(|((name, ..), ty)| (&name[..], &ty[..]))
            .collect();
        let module = Module::compile(
            wasm,
            Entry::Typed(&entries),
            N_DEFAULT_MAX_MEMORY_PAGES,
            N_DEFAULT_MAX_CODE_LEN,
            &linker,
            Some(fuel),
            Source::LeftOut,
        );
        let module = module.expect("the other compiler takes it");
        let v2 = Instance::with_fuel_limit(
            Module::decode(&module.bytes).expect("it decodes"),
            Calls::new(),
            |caller, id, params, _| print(caller.data_mut(), id, params),
            Some(FUEL),
        );
        let compiled = WasmtimeExecutor::new(
            compiled,
            linker,
            Calls::new(),
            |caller, id, params, _| print(caller.data_mut(), id, params),
            Some(FUEL),
            None,
        );
        let (v2, compiled) = match (v2, compiled) {
            (Ok(v2), Ok(compiled)) => (v2, compiled),
            (Err(v2::Error::Instantiation { code, .. }), Err(other)) => {
                assert_eq!(code, other);
                return Err(code.into());
            }
            (v2, compiled) => panic!("v2 {:?}, Wasmtime {:?}", v2.err(), compiled.err()),
        };
        let functions = functions
            .into_iter()
            .enumerate()
            .map(|(entry, (name, _, results))| (name, (entry, results)))
            .collect();
        Ok(Self(Rc::new(RefCell::new(Both {
            v2,
            compiled,
            functions,
        }))))
    }

    pub(crate) fn execute(&self, name: &str, params: &[Value]) -> Result<Vec<Value>, TestError> {
        Ok(self.0.borrow_mut().execute(name, params)?)
    }
}

impl Both {
    fn execute(&mut self, name: &str, params: &[Value]) -> Result<Vec<Value>, TrapCode> {
        let (entry, types) = &self.functions[name];
        let words_in: Vec<_> = params.iter().flat_map(words).collect();
        // as many words as any of the types has, each a zero
        let mut results = typed(&vec![UntypedValue::default(); 2 * types.len()], types);
        let mut words_out: Vec<_> = results.iter().flat_map(words).collect();
        let v2 = match self.v2.execute(*entry, &words_in, &mut words_out) {
            Ok(Outcome::Ended) => Ok(typed(&words_out, types)),
            Err(v2::Error::Trap(code)) => Err(code),
            other => panic!("{name}: {other:?}"),
        };
        let compiled = self.compiled.execute(name, params, &mut results);
        let compiled = compiled.map(|()| results);
        // floats by their bits
        let bits = |end: &Result<Vec<Value>, _>| {
            let words = |values: &Vec<Value>| values.iter().flat_map(words).collect::<Vec<_>>();
            end.as_ref().map(words).map_err(|code: &TrapCode| *code)
        };
        assert_eq!(bits(&v2), bits(&compiled), "{name} of {params:?}");
        assert_eq!(
            self.v2.fuel_remaining(),
            self.compiled.remaining_fuel(),
            "{name} of {params:?}: fuel"
        );
        assert_eq!(self.v2.data(), self.compiled.data(), "{name}: host calls");
        // without an export there is none
        let memory = self.compiled.snapshot_memory().unwrap_or_default();
        assert!(
            memory.is_empty() || memory == self.v2.memory(),
            "{name} of {params:?}: memory"
        );
        v2
    }
}

fn wasm_type(name: &str) -> WasmType {
    match name {
        "i32" => WasmType::I32,
        "i64" => WasmType::I64,
        "f32" => WasmType::F32,
        "f64" => WasmType::F64,
        "funcref" | "(ref null func)" => WasmType::FuncRef,
        "externref" | "(ref null extern)" => WasmType::ExternRef,
        other => panic!("rWasm has no type {other}"),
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
        Value::FuncRef(value) => vec![value.resolve_index().into()],
        Value::ExternRef(value) => vec![value.resolve_index().into()],
    }
}

fn typed(words: &[UntypedValue], types: &[WasmType]) -> Vec<Value> {
    let mut words = words.iter().map(|word| word.to_bits());
    let mut word = || words.next().expect("each result has its words");
    let values = types.iter().map(|ty| match ty {
        WasmType::I32 => Value::I32(word() as i32),
        WasmType::F32 => Value::F32(word().into()),
        WasmType::I64 => Value::I64((u64::from(word()) | u64::from(word()) << 32) as i64),
        WasmType::F64 => Value::F64((u64::from(word()) | u64::from(word()) << 32).into()),
        WasmType::FuncRef => Value::FuncRef(FuncRef::new(word())),
        WasmType::ExternRef => Value::ExternRef(ExternRef::new(word())),
    });
    values.collect()
}
