//! Instances that a machine beside the interpreter runs: one that does by hand what the interpreter
//! does for the module, over what the instance hands to it.

use super::{
    pause::{left, postpone, Left, Waiting},
    *,
};
use crate::v2::{
    apart::{Machine, Parts, Run, Stop, MARKS_BELOW, MOST_NEAR},
    Family,
};

/// Each kind of what a machine asks of the instance, but for the tables.
const BODY: &str = r#"(memory 1 3) (data $bytes "abcdefgh")
    (func (export "main") (param i32) (result i32) (local i32)
        (local.set 1 (memory.grow (i32.const 1)))
        (memory.init $bytes (i32.const 70000) (i32.const 1) (i32.const 5))
        (memory.copy (i32.const 9000) (i32.const 69998) (i32.const 8))
        (memory.fill (i32.const 8190) (i32.const 0x107) (i32.const 3))
        (i32.store (i32.const 0) (local.get 0))
        (i32.add (local.get 1) (call $host_hash (i32.const 8190) (i32.const 1000))))"#;

/// The code of [`BODY`].
#[derive(Debug)]
struct ByHand {
    /// Where there is no room for an instance.
    instead: Option<Arc<Module>>,
    /// What the operators cost, and the place of `hash` among the imports.
    costs: Vec<u32>,
    hash: u32,
    /// The signature of the only function.
    signature: u16,
}

#[derive(Default)]
struct Running {
    costs: Vec<u32>,
    hash: u32,
    /// The first register: the local, then the sum.
    register: u32,
}

impl Machine for ByHand {
    fn begin(self: Arc<Self>, module: &Module) -> Result<Box<dyn Run>, Arc<Module>> {
        assert!(module.functions().is_empty() && module.source().is_none());
        match &self.instead {
            Some(module) => Err(module.clone()),
            None => Ok(Box::new(Running {
                costs: self.costs.clone(),
                hash: self.hash,
                register: 0,
            })),
        }
    }

    fn signature(&self, reference: u32) -> u16 {
        assert_eq!(reference as usize, host::FUNCTIONS.len() + 1);
        self.signature
    }
}

impl Running {
    fn add(&mut self, hash: UntypedValue) -> Stop {
        self.register = self.register.wrapping_add(hash.to_bits());
        Stop::Ended
    }
}

impl Run for Running {
    fn start(
        &mut self,
        parts: &mut Parts<'_>,
        entry: usize,
        params: &[UntypedValue],
    ) -> Result<Stop, TrapCode> {
        assert_eq!(entry, 0);
        for cost in &self.costs {
            // what is near is the machine's own to take
            match parts.near_fuel().checked_sub(*cost) {
                Some(left) => parts.set_near_fuel(left),
                None => parts.charge(*cost)?,
            }
        }
        self.register = parts.grow_memory(1)?;
        assert_eq!(parts.memory_len(), 2 * 65536);
        parts.init_memory(0, [70_000, 1, 5])?;
        parts.copy_memory([9000, 69_998, 8])?;
        parts.fill_memory([8190, 0x107, 3])?;
        let origin = parts.origin();
        // SAFETY: the memory begins there and has a word, and its first mark is so far in front.
        unsafe {
            origin.cast::<u32>().write(params[0].to_bits());
            origin.sub(MARKS_BELOW).cast::<u32>().write(1);
        }
        let mut window = [8190, 1000];
        match parts.call_host(self.hash, &mut window) {
            Ok(()) => Ok(self.add(UntypedValue::from_bits(window[0]))),
            Err(TrapCode::InterruptionCalled) => Ok(Stop::Paused { results: 1 }),
            Err(code) => Err(code),
        }
    }

    fn resume(&mut self, _: &mut Parts<'_>, returned: &[UntypedValue]) -> Result<Stop, TrapCode> {
        Ok(self.add(returned[0]))
    }

    fn results(&self, results: &mut [UntypedValue]) {
        results[0] = UntypedValue::from_bits(self.register);
    }

    fn global(&self, _: u32) -> u32 {
        unreachable!("the module has none")
    }
}

/// The module of [`BODY`], and the same with its code by hand.
fn both(has_room: bool) -> [Arc<Module>; 2] {
    let module = Arc::new(compiled_with_fuel(&host::module(BODY)));
    let [function] = module.functions() else {
        panic!("one function");
    };
    let code = module.code(function).iter();
    let costs = code.clone().filter_map(|it| match it.family() {
        Family::Fuel { cost } => Some(cost),
        _ => None,
    });
    let hash = code.clone().find_map(|it| match it.family() {
        Family::CallHost { import, .. } => Some(import),
        _ => None,
    });
    let machine = Arc::new(ByHand {
        instead: (!has_room).then(|| module.clone()),
        costs: costs.collect(),
        hash: hash.unwrap(),
        signature: function.signature(),
    });
    let mut head = module.encode_head();
    let length = head.len();
    head.push(7);
    let (carried, read) = Module::for_machine(&head, machine).unwrap();
    assert_eq!(read, length);
    assert_eq!(carried.encode_head(), head[..length]);
    [module, Arc::new(carried)]
}

fn compiled_with_fuel(wat: &str) -> Module {
    let fuel = FuelConfig {
        bulk_operations: true,
        params_and_locals: true,
        host_schedules: true,
    };
    let wasm = wat::parse_str(wat).unwrap();
    let compiled = Module::compile(
        &wasm,
        "main",
        N_DEFAULT_MAX_MEMORY_PAGES,
        N_DEFAULT_MAX_CODE_LEN,
        &host::import_linker(),
        Some(fuel),
        Source::LeftOut,
    );
    compiled.unwrap().module
}

fn ended(module: &Arc<Module>, limit: u64) -> Left {
    let handler = |caller: &mut HostCaller<'_, Host>, id, params: &[_], results: &mut [_]| {
        host::handler(caller, id, params, results)
    };
    let instance = Instance::with_fuel_limit(module.clone(), Host::default(), handler, Some(limit));
    let mut instance = instance.unwrap();
    let mut results = [UntypedValue::default()];
    let end = match instance.execute(0, &[77.into()], &mut results) {
        Ok(Outcome::Ended) => Ok(typed(&results)),
        Err(Error::Trap(code)) => Err(code),
        other => panic!("{other:?}"),
    };
    left(&instance, end, instance.data())
}

#[test]
fn a_machine_beside_the_interpreter_leaves_what_it_does() {
    // more than what is near, then every limit at which something traps
    let plenty = u64::from(MOST_NEAR) + 1_000_000;
    for has_room in [true, false] {
        let [module, carried] = both(has_room);
        let expected = ended(&module, plenty);
        assert_eq!(ended(&carried, plenty), expected);
        let spent = plenty - expected.remaining();
        assert!(expected.is_end() && spent > 2048, "{expected:?}");
        for limit in [spent, spent - 1] {
            assert_eq!(ended(&carried, limit), ended(&module, limit), "{limit}");
        }
    }
}

#[test]
fn a_machine_beside_the_interpreter_waits_for_its_host() {
    let [expected, by_hand] = both(true).map(|module| {
        let limit = Some(1_000_000);
        let instance = Instance::with_fuel_limit(module, Waiting::default(), postpone, limit);
        let mut instance = instance.unwrap();
        let mut results = [UntypedValue::default()];
        let paused = instance.execute(0, &[77.into()], &mut results);
        assert!(matches!(paused, Ok(Outcome::Paused)), "{paused:?}");
        // the counts come from a module that has no function
        for (returned, results, expected) in [
            (&[][..], &mut results[..], "host results"),
            (&[5.into()], &mut [], "results"),
        ] {
            let refused = instance.resume(returned, results);
            let found = match refused {
                Err(Error::HostResultCount {
                    expected: 1,
                    given: 0,
                }) => "host results",
                Err(Error::ResultCount {
                    expected: 1,
                    given: 0,
                }) => "results",
                other => panic!("{other:?}"),
            };
            assert_eq!(found, expected);
        }
        let again = instance.execute(0, &[], &mut []);
        assert!(matches!(again, Err(Error::Paused)), "{again:?}");
        instance.memory_write(12_288, &[9; 5]).unwrap();
        instance.try_consume_fuel(11).unwrap();
        let ended = instance.resume(&[5.into()], &mut results);
        assert!(matches!(ended, Ok(Outcome::Ended)), "{ended:?}");
        left(&instance, Ok(typed(&results)), &Host::default())
    });
    assert_eq!(by_hand, expected);
}
