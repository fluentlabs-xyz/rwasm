//! A deterministic host for programs that import functions, one for v1 and v2: the handler is
//! generic over the caller, so a difference between two runs cannot come from it.

use crate::{
    ImportLinker, ImportName, LinearFuelParams, QuadraticFuelParams, StoreTr, SysFuncIdx,
    SyscallFuelParams, TrapCode, ValType, Value,
};
use alloc::{format, string::String, vec, vec::Vec};
use core::fmt::Write;
use num_traits::FromPrimitive;
use wasmparser::{FuncType, Parser, Payload, TypeRef};
use ValType::{F32, F64, I32, I64};

/// What the host keeps from call to call.
#[derive(Debug, Default)]
pub struct Host {
    /// Every call in order, the failing ones included, with floats as their bits: two equal NaNs
    /// are two different floats.
    pub calls: Vec<(SysFuncIdx, Vec<Value>)>,
    /// Set by a call that fails with [`TrapCode::ExecutionHalted`], which v1's `execute` reports
    /// as success with zero results.
    pub halted: bool,
}

/// A function of the host, imported from module `host`.
pub struct HostFunction {
    pub name: &'static str,
    pub id: SysFuncIdx,
    pub params: &'static [ValType],
    pub results: &'static [ValType],
}

const TICK: SysFuncIdx = 0x0102;
const NOTE: SysFuncIdx = 0x0203;
const HASH: SysFuncIdx = 0x0304;
const WRITE: SysFuncIdx = 0x0405;
const FAIL: SysFuncIdx = 0x0506;
const SPLIT: SysFuncIdx = 0x0607;
const MIX: SysFuncIdx = 0x0708;
const FUEL: SysFuncIdx = 0x0809;
const BURN: SysFuncIdx = 0x090a;
const REFUEL: SysFuncIdx = 0x0a0b;
const BLEND: SysFuncIdx = 0x0b0c;

/// The host's functions.
///
/// - `tick`: the number of calls made so far. `note`: nothing but its entry in the log.
/// - `mix`: a value of all its params.
/// - `split`: the low word and the high word, the latter as an i64.
/// - `hash(address, len)` reads memory; `write(address, seed, len)` writes it.
/// - `fail(code)`: the trap of that code, or `code` itself if it is none that ends a run.
/// - `fuel`: the fuel left, or -1 without a limit. `burn(amount)` consumes fuel; `refuel(limit)`
///   replaces the limit.
/// - `blend`: a value of the bits of all its params, two of them floats.
pub const FUNCTIONS: [HostFunction; 11] = [
    HostFunction {
        name: "tick",
        id: TICK,
        params: &[],
        results: &[I32],
    },
    HostFunction {
        name: "note",
        id: NOTE,
        params: &[I32, I64],
        results: &[],
    },
    HostFunction {
        name: "hash",
        id: HASH,
        params: &[I32, I32],
        results: &[I32],
    },
    HostFunction {
        name: "write",
        id: WRITE,
        params: &[I32, I64, I32],
        results: &[],
    },
    HostFunction {
        name: "fail",
        id: FAIL,
        params: &[I32],
        results: &[I32],
    },
    HostFunction {
        name: "split",
        id: SPLIT,
        params: &[I64],
        results: &[I32, I64],
    },
    HostFunction {
        name: "mix",
        id: MIX,
        params: &[I64, I32, I64],
        results: &[I64],
    },
    HostFunction {
        name: "fuel",
        id: FUEL,
        params: &[],
        results: &[I64],
    },
    HostFunction {
        name: "burn",
        id: BURN,
        params: &[I64],
        results: &[],
    },
    HostFunction {
        name: "refuel",
        id: REFUEL,
        params: &[I64],
        results: &[],
    },
    HostFunction {
        name: "blend",
        id: BLEND,
        params: &[F32, I32, F64],
        results: &[F64],
    },
];

/// The fuel schedule of the function `id`: one of each kind, the metered param last and between
/// others.
fn schedule(id: SysFuncIdx) -> SyscallFuelParams {
    match id {
        NOTE => SyscallFuelParams::Const(7),
        HASH => SyscallFuelParams::LinearFuel(LinearFuelParams {
            base_fuel: 3,
            param_index: 1,
            word_cost: 2,
        }),
        WRITE => SyscallFuelParams::QuadraticFuel(QuadraticFuelParams {
            local_depth: 1,
            word_cost: 3,
            divisor: 4,
            fuel_denom_rate: 5,
        }),
        MIX => SyscallFuelParams::LinearFuel(LinearFuelParams {
            base_fuel: 0,
            param_index: 2,
            word_cost: 1,
        }),
        _ => SyscallFuelParams::None,
    }
}

/// The linker that knows [`FUNCTIONS`].
pub fn import_linker() -> ImportLinker {
    let mut linker = ImportLinker::default();
    for function in &FUNCTIONS {
        linker.insert_function(
            ImportName::new("host", function.name),
            function.id,
            schedule(function.id),
            function.params,
            function.results,
        );
    }
    linker
}

/// A linker that knows whatever `wasm` imports, by the place among its imports and free of charge. The
/// types that it names are never freed.
///
/// # Panics
///
/// If `wasm` is no module, or imports anything but functions.
pub fn linker_of(wasm: &[u8]) -> ImportLinker {
    let mut linker = ImportLinker::default();
    let mut types = Vec::new();
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.expect("the Wasm is a module") {
            Payload::TypeSection(section) => {
                let all = section.into_iter_err_on_gc_types();
                types.extend(all.map(|ty| ty.expect("the types are those of functions")));
            }
            Payload::ImportSection(section) => {
                for (id, import) in (0u32..).zip(section.into_imports()) {
                    let import = import.expect("the imports can be read");
                    let TypeRef::Func(ty) = import.ty else {
                        panic!("{} is no function", import.name);
                    };
                    let ty: &FuncType = &types[ty as usize];
                    let leak = |types: &[ValType]| -> &'static [ValType] {
                        Vec::leak(types.to_vec())
                    };
                    linker.insert_function(
                        ImportName::new(import.module, import.name),
                        id,
                        SyscallFuelParams::default(),
                        leak(ty.params()),
                        leak(ty.results()),
                    );
                }
            }
            _ => {}
        }
    }
    linker
}

/// The import declarations of [`FUNCTIONS`], each under the name `$host_` and its own.
pub(super) fn imports() -> String {
    let mut wat = String::new();
    for function in &FUNCTIONS {
        let name = function.name;
        let _ = write!(wat, r#" (import "host" "{name}" (func $host_{name}"#);
        for (keyword, types) in [("param", function.params), ("result", function.results)] {
            for ty in types {
                let _ = write!(wat, " ({keyword} {ty})");
            }
        }
        wat.push_str("))");
    }
    wat
}

/// Serves [`FUNCTIONS`]. A closure around it gives the handler of either VM.
pub fn handler<C: StoreTr<Host>>(
    caller: &mut C,
    id: SysFuncIdx,
    params: &[Value],
    results: &mut [Value],
) -> Result<(), TrapCode> {
    let bits = |value: &Value| match value {
        Value::F32(value) => Value::I32(value.to_bits() as i32),
        Value::F64(value) => Value::I64(value.to_bits() as i64),
        value => value.clone(),
    };
    let logged = (id, params.iter().map(bits).collect());
    caller.data_mut().calls.push(logged);
    match (id, params) {
        (TICK, []) => results[0] = Value::I32(caller.data().calls.len() as i32),
        (NOTE, [Value::I32(_), Value::I64(_)]) => {}
        (HASH, &[Value::I32(address), Value::I32(len)]) => {
            let bytes =
                caller.memory_read_into_vec(address as u32 as usize, len as u32 as usize)?;
            results[0] = Value::I32(bytes.iter().fold(len, |hash, &byte| {
                hash.wrapping_mul(0x0100_0193) ^ i32::from(byte)
            }));
        }
        (WRITE, &[Value::I32(address), Value::I64(seed), Value::I32(len)]) => {
            let address = address as u32 as usize;
            let len = len as u32 as usize;
            // checks the range before a buffer of its size exists
            caller.memory_read_into_vec(address, len)?;
            let mut bytes = vec![0; len];
            for (i, byte) in bytes.iter_mut().enumerate() {
                *byte = (seed.rotate_right(8 * (i as u32 % 8)) as u8).wrapping_add(i as u8);
            }
            caller.memory_write(address, &bytes)?;
        }
        (FAIL, &[Value::I32(code)]) => match u8::try_from(code).ok().and_then(TrapCode::from_u8) {
            // v1 suspends the run on this one instead of ending it
            None | Some(TrapCode::InterruptionCalled) => results[0] = Value::I32(code),
            Some(trap) => {
                caller.data_mut().halted = trap == TrapCode::ExecutionHalted;
                return Err(trap);
            }
        },
        (SPLIT, &[Value::I64(value)]) => {
            results[0] = Value::I32(value as i32);
            results[1] = Value::I64(value >> 32);
        }
        (MIX, &[Value::I64(a), Value::I32(b), Value::I64(c)]) => {
            let mixed = a.wrapping_mul(0x0001_0000_01b3).wrapping_add(i64::from(b));
            results[0] = Value::I64(mixed.rotate_left(17) ^ c);
        }
        (FUEL, []) => {
            results[0] = Value::I64(caller.remaining_fuel().map_or(-1, |fuel| fuel as i64))
        }
        (BURN, &[Value::I64(amount)]) => caller.try_consume_fuel(amount as u64)?,
        (REFUEL, &[Value::I64(limit)]) => caller.reset_fuel(limit as u64),
        (BLEND, &[Value::F32(a), Value::I32(b), Value::F64(c)]) => {
            let mixed = u64::from(a.to_bits() ^ b as u32) << 13;
            results[0] = Value::F64((mixed ^ c.to_bits()).into());
        }
        _ => return Err(TrapCode::UnknownExternalFunction),
    }
    Ok(())
}

/// A module that imports every function of the host, with `body` after the imports.
pub(super) fn module(body: &str) -> String {
    format!("(module{} {body})", imports())
}
