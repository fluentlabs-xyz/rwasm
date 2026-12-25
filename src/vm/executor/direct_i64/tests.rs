use super::*;
use crate::{
    always_failing_syscall_handler, compiled_anew, CallStack, CompilationConfig, ImportLinker,
    InstructionPtr, Opcode, RwasmModule, RwasmStore, Stored, ValueStack,
};
use alloc::{format, sync::Arc, vec, vec::Vec};

const OPERATORS: [&str; 22] = [
    "eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u", "add", "sub",
    "mul", "div_s", "div_u", "rem_s", "rem_u", "shl", "shr_s", "shr_u", "rotl", "rotr",
];

const EDGES: [u64; 20] = [
    0,
    1,
    2,
    31,
    32,
    33,
    63,
    64,
    65,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x1_0000_0000,
    0x1_0000_0001,
    0xffff_ffff_0000_0000,
    0x7fff_ffff_ffff_ffff,
    0x8000_0000_0000_0000,
    0x8000_0000_0000_0001,
    0xffff_ffff_ffff_fffe,
    u64::MAX,
];

/// The operator in a module as it is stored, and in the one that runs.
struct Forms {
    stored: RwasmModule,
    direct: RwasmModule,
    /// Where the operator stands in both.
    at: usize,
}

impl Forms {
    fn of(operator: &str) -> Self {
        let result = match operator.split_once('_').map_or(operator, |it| it.0) {
            "eq" | "ne" | "lt" | "gt" | "le" | "ge" => "i32",
            _ => "i64",
        };
        let wasm = format!(
            r#"(module (func (export "main") (param i64 i64) (result {result})
                local.get 0 local.get 1 i64.{operator}))"#
        );
        let config = CompilationConfig::default().with_entrypoint_name("main".into());
        let wasm = wat::parse_str(wasm).unwrap();
        let stored = RwasmModule::compile(config.clone(), &wasm).unwrap().0;
        let direct = compiled_anew(Stored::Module(&stored), [config]).unwrap();
        let mut pairs = stored.code_section.iter().zip(direct.code_section.iter());
        let at = pairs.position(|(stored, direct)| stored != direct).unwrap();
        assert!(pairs.all(|(stored, direct)| stored == direct));
        Self { stored, direct, at }
    }

    /// What `lhs` and `rhs` leave in each form where so many calls and slots are free.
    fn run(&self, lhs: u64, rhs: u64, calls: usize, slots: usize) -> [Outcome; 2] {
        [&self.stored, &self.direct].map(|module| run(module, self.at, lhs, rhs, calls, slots))
    }
}

/// The slots that the operator leaves, or the trap that ends it, and the fuel used until then.
type Outcome = (Result<Vec<u32>, TrapCode>, u64);

fn run(
    module: &RwasmModule,
    at: usize,
    lhs: u64,
    rhs: u64,
    free_calls: usize,
    free_slots: usize,
) -> Outcome {
    let start = InstructionPtr::new(module.code_section.as_ptr());
    let mut call_stack = CallStack::default();
    for _ in 0..N_MAX_RECURSION_DEPTH - free_calls {
        call_stack.push(start);
    }
    let depth = call_stack.len();
    // a slot below the operands, which nobody may touch
    let mut value_stack = ValueStack::new(5, 5 + free_slots);
    value_stack.push(77u32.into());
    for word in [lhs, rhs] {
        value_stack.push((word as u32).into());
        value_stack.push(((word >> 32) as u32).into());
    }
    let mut store = RwasmStore::new(
        Arc::new(ImportLinker::default()),
        (),
        always_failing_syscall_handler,
        Some(1_000_000),
        None,
    );
    let sp = value_stack.stack_ptr();
    let mut ip = start;
    ip.add(at);
    let mut behind = ip;
    behind.add(1);
    let mut executor = RwasmExecutor::new(
        module,
        &mut value_stack,
        sp,
        &mut call_stack,
        ip,
        &mut store,
    );
    let result = loop {
        if let Err(trap) = executor.step(executor.ip.get()) {
            break Err(trap);
        }
        if executor.ip == behind {
            assert_eq!(executor.call_stack.len(), depth);
            executor.value_stack.sync_stack_ptr(executor.sp);
            let slots = executor.value_stack.as_slice().iter();
            break Ok(slots.map(|slot| slot.as_u32()).collect());
        }
    };
    (result, store.fuel_consumed())
}

const ROOM: (usize, usize) = (3, 64);

#[test]
fn an_operator_leaves_what_its_helper_leaves() {
    // xorshift64: random words beside the edges
    let mut word = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = || {
        word ^= word << 13;
        word ^= word >> 7;
        word ^= word << 17;
        word
    };
    let mut pairs: Vec<_> = EDGES
        .iter()
        .flat_map(|lhs| EDGES.map(|rhs| (*lhs, rhs)))
        .collect();
    for _ in 0..200 {
        let (lhs, rhs) = (random(), random());
        // of any length, since a division depends on it
        pairs.push((lhs >> (random() % 64), rhs >> (random() % 64)));
    }
    for operator in OPERATORS {
        let forms = Forms::of(operator);
        let direct = forms.direct.code_section[forms.at];
        assert!((2000..2022).contains(&direct.code()), "{direct:?}");
        for &(lhs, rhs) in &pairs {
            let [stored, direct] = forms.run(lhs, rhs, ROOM.0, ROOM.1);
            assert_eq!(direct, stored, "{lhs:#x} {operator} {rhs:#x}");
        }
    }
}

/// The operands of a division that trap, and some that do not, where one stack or both end anywhere
/// around what the helper and its core need.
#[test]
fn an_operator_ends_where_its_helper_ends() {
    let operands = [
        (1 << 63, u64::MAX),
        (5, 0),
        (0, 0),
        (1 << 63, 0),
        (100, 7),
        (u64::MAX - 5, 3 << 40),
    ];
    let mut traps = vec![];
    for operator in OPERATORS {
        let forms = Forms::of(operator);
        for (lhs, rhs) in operands {
            for calls in 0..=3 {
                for slots in 0..=SLOTS + 4 {
                    let [stored, direct] = forms.run(lhs, rhs, calls, slots);
                    let place =
                        format!("{lhs:#x} {operator} {rhs:#x}, {calls} calls, {slots} slots");
                    assert_eq!(direct, stored, "{place}");
                    traps.extend(stored.0.err());
                }
            }
        }
    }
    traps.sort_unstable();
    traps.dedup();
    let expected = [
        TrapCode::IntegerDivisionByZero,
        TrapCode::IntegerOverflow,
        TrapCode::StackOverflow,
    ];
    assert_eq!(traps, expected);
}

/// The bounds in this module are not wider than they need to be by more than one helper.
#[test]
fn an_operator_with_room_is_one_step() {
    for operator in OPERATORS {
        let forms = Forms::of(operator);
        let Opcode::CallInternal(helper) = forms.stored.code_section[forms.at] else {
            panic!("{operator} calls no helper");
        };
        // without its helper only the operation itself can give a result
        let mut alone = crate::RwasmModuleInner::clone(&forms.direct);
        alone.code_section[helper as usize] = Opcode::Unreachable;
        let alone = RwasmModule::from(alone);
        let run = |calls, slots| run(&alone, forms.at, 9, 4, calls, slots).0;
        assert!(run(CALLS, SLOTS).is_ok(), "{operator}");
        for (calls, slots) in [(CALLS - 1, SLOTS), (CALLS, SLOTS - 1)] {
            let trap = Err(TrapCode::UnreachableCodeReached);
            assert_eq!(run(calls, slots), trap, "{operator}");
        }
    }
}
