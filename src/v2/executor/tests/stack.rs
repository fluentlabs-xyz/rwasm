//! Both limits of the open calls against numbers written by hand: 1,024 calls, and 8,205 registers
//! for all their frames. Every way of entering a function meets both.

use super::*;
use crate::v2::Instruction::*;
use crate::v2::{HostSchedule, Import, Metering, Table};

const SLOTS: u16 = 8205;

/// The ways to enter a function: one of the module, or one that a table has.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Call,
    CallIndirect,
    CallTable,
    ReturnCall,
    ReturnCallIndirect,
    ReturnCallTable,
}

const WAYS: [Way; 6] = [
    Way::Call,
    Way::CallIndirect,
    Way::CallTable,
    Way::ReturnCall,
    Way::ReturnCallIndirect,
    Way::ReturnCallTable,
];

impl Way {
    fn is_tail(self) -> bool {
        matches!(
            self,
            Way::ReturnCall | Way::ReturnCallIndirect | Way::ReturnCallTable
        )
    }

    /// Calls function `func`, which entry `func` of both tables is, with signature 0 and its param
    /// and result in register `base`. The register behind that is lost.
    fn code(self, func: u32, base: Reg) -> Vec<Instruction> {
        let index = base + 1;
        let number = Const {
            dst: index,
            value: func,
        };
        let second = Objects {
            table: 1,
            source: 0,
        };
        let sig = 0;
        match self {
            Way::Call => vec![Call { func, base }],
            Way::ReturnCall => vec![ReturnCall { func, base }],
            Way::CallIndirect => vec![number, CallIndirect { sig, base, index }],
            Way::ReturnCallIndirect => vec![number, ReturnCallIndirect { sig, base, index }],
            Way::CallTable => vec![number, CallTable { sig, base, index }, second],
            Way::ReturnCallTable => vec![number, ReturnCallTable { sig, base, index }, second],
        }
    }
}

/// A module of functions that take and give one number, with registers and code as given. Import 0
/// has the entry behind them in both tables.
fn module(functions: Vec<(u16, Vec<Instruction>)>, metering: Metering) -> Module {
    let count = functions.len() as u32;
    let entries: Vec<u32> = (0..count).map(|func| 2 + func).chain([1]).collect();
    let limit = entries.len() as u32;
    Module::from_parts(&Parts {
        metering,
        entries: vec![Some(0)],
        signatures: vec![Signature::new(vec![WasmType::I32], vec![WasmType::I32])],
        imports: vec![Import {
            id: 9,
            signature: 0,
            params_cost: 0,
            schedule: HostSchedule::None,
        }],
        functions: functions
            .into_iter()
            .map(|(registers, code)| Body {
                signature: 0,
                locals: 0,
                registers,
                code,
            })
            .collect(),
        tables: vec![Table { entries, limit }; 2],
        ..Parts::default()
    })
    .unwrap()
}

/// Runs `module` with a host that adds a hundred.
fn end_of(module: &Module, input: i32, fuel: Option<u64>) -> (Result<Vec<i32>, TrapCode>, u64) {
    let handler: HostHandler<()> = |_, _, params, results| {
        results[0] = Value::I32(params[0].i32().unwrap() + 100);
        Ok(())
    };
    let mut instance = Instance::with_fuel_limit(module.clone(), (), handler, fuel).unwrap();
    let end = run_v2(&mut instance, &[input]);
    (end, instance.fuel_consumed())
}

const OVERFLOW: Result<Vec<i32>, TrapCode> = Err(TrapCode::StackOverflow);

/// `f(n) = f(n - 1) + 1` with `f(0) = last(0)`: `n` calls are open where `last` runs.
fn recursion(way: Way, last: Vec<Instruction>) -> Module {
    let mut code = vec![
        BrEqz { cond: 0, target: 0 },
        I32AddImm {
            dst: 1,
            lhs: 0,
            rhs: -1,
        },
    ];
    code.extend(way.code(0, 1));
    code.extend([
        I32AddImm {
            dst: 1,
            lhs: 1,
            rhs: 1,
        },
        Return { base: 1, count: 1 },
    ]);
    code[0] = BrEqz {
        cond: 0,
        target: code.len() as u32,
    };
    code.extend(last);
    module(vec![(3, code)], Metering::Off)
}

#[test]
fn no_more_than_1024_calls_are_open() {
    let returns = || vec![Return { base: 0, count: 1 }];
    let calls_host = |indirect: bool| {
        let mut code = vec![Const { dst: 1, value: 0 }];
        code.extend(if indirect {
            // entry 1 of the tables is the import
            Way::CallTable.code(1, 1)
        } else {
            vec![CallHost { import: 0, base: 1 }]
        });
        code.push(Return { base: 1, count: 1 });
        code
    };
    let calls_host_last = || vec![ReturnCallHost { import: 0, base: 0 }];
    for way in [Way::Call, Way::CallIndirect, Way::CallTable] {
        for (name, last, most, end) in [
            ("a return", returns(), 1024, 1024),
            ("a call of the host", calls_host(false), 1023, 1123),
            ("one through a table", calls_host(true), 1023, 1123),
            // it opens no call of its own
            ("one in tail position", calls_host_last(), 1024, 1124),
        ] {
            let module = recursion(way, last);
            let on = |n| end_of(&module, n, None).0;
            assert_eq!(on(most), Ok(vec![end]), "{way:?}, {name}");
            assert_eq!(on(most + 1), OVERFLOW, "{way:?}, {name}");
        }
    }
}

/// A call `way` from a frame that starts at register `below`, if that is not zero, with the
/// callee's frame of `registers` at `base` of it. The callers check what they have in their
/// registers when they go on, and the callee ends with a write to its last one.
fn entering(way: Way, below: u16, base: Reg, registers: u16) -> Module {
    let enters = |way: Way, func: u32, base: Reg| {
        let kept = base - 1;
        let mut code = vec![
            Const {
                dst: kept,
                value: 0x5a5a,
            },
            Move { dst: base, src: 0 },
        ];
        code.extend(way.code(func, base));
        code.extend([
            I32SubImm {
                dst: kept,
                lhs: kept,
                rhs: 0x5a5a,
            },
            I32Add {
                dst: base,
                lhs: base,
                rhs: kept,
            },
            Return { base, count: 1 },
        ]);
        (base + 2, code)
    };
    let last = registers - 1;
    let callee = vec![
        Const {
            dst: last,
            value: 7,
        },
        I32Add {
            dst: 0,
            lhs: 0,
            rhs: last,
        },
        Return { base: 0, count: 1 },
    ];
    let mut functions = vec![enters(way, 1, base), (registers, callee)];
    if below != 0 {
        functions = vec![
            enters(Way::Call, 1, below),
            enters(way, 2, base),
            functions.remove(1),
        ];
    }
    module(functions, Metering::Off)
}

#[test]
fn all_frames_together_have_no_more_than_8205_registers() {
    for way in WAYS {
        for (below, base) in [(0, 3), (0, 500), (40, 3), (40, 700), (4000, 9), (8000, 100)] {
            // a call in tail position gives its callee the place of its own frame
            let start = below + if way.is_tail() { 0 } else { base };
            let most = SLOTS - start;
            for (registers, end) in [(2, 9), (most / 3, 9), (most, 9)] {
                let ran = end_of(&entering(way, below, base, registers), 2, None).0;
                assert_eq!(
                    ran,
                    Ok(vec![end]),
                    "{way:?} at {below} + {base}, {registers}"
                );
            }
            if most < SLOTS {
                let ran = end_of(&entering(way, below, base, most + 1), 2, None).0;
                assert_eq!(ran, OVERFLOW, "{way:?} at {below} + {base}");
            }
        }
    }
}

/// The entry's frame alone may be all there is, and a host call at its last register needs none
/// beside.
#[test]
fn a_host_call_takes_no_registers_of_its_own() {
    let code = vec![
        Move {
            dst: SLOTS - 1,
            src: 0,
        },
        CallHost {
            import: 0,
            base: SLOTS - 1,
        },
        Return {
            base: SLOTS - 1,
            count: 1,
        },
    ];
    let whole = module(vec![(SLOTS, code)], Metering::Off);
    assert_eq!(end_of(&whole, 3, None).0, Ok(vec![103]));
}

/// Frames that grow the registers at every few calls, with a value of each caller's kept across.
#[test]
fn a_deep_recursion_keeps_the_registers_of_every_caller() {
    // f(n) = n + f(n - 1), in frames of 91 registers that start 90 apart: 91 of them fit
    let mut code = vec![
        BrEqz { cond: 0, target: 6 },
        Move { dst: 88, src: 0 },
        I32AddImm {
            dst: 90,
            lhs: 0,
            rhs: -1,
        },
        Call { func: 0, base: 90 },
        I32Add {
            dst: 0,
            lhs: 90,
            rhs: 88,
        },
        Return { base: 0, count: 1 },
    ];
    code.push(Return { base: 0, count: 1 });
    let module = module(vec![(91, code)], Metering::Off);
    for n in [0, 1, 2, 5, 40, 90] {
        assert_eq!(end_of(&module, n, None).0, Ok(vec![n * (n + 1) / 2]), "{n}");
    }
    assert_eq!(end_of(&module, 91, None).0, OVERFLOW);
}

/// The callee's first charge is taken before its frame is found not to fit; without the fuel for it
/// the run ends for that. The bound on open calls comes before both.
#[test]
fn an_overflow_is_found_behind_the_first_charge() {
    for way in WAYS {
        let caller = |base: Reg| {
            let mut code = vec![Fuel { cost: 10 }];
            code.extend(way.code(1, base));
            code.push(Return { base, count: 1 });
            (base + 2, code)
        };
        let callee = |registers: u16| {
            let code = vec![Fuel { cost: 100 }, Return { base: 0, count: 1 }];
            (registers, code)
        };
        // a call in tail position never leaves the start, so its callee has to be larger than any
        // frame may be; what is left is a caller below it
        let functions = if way.is_tail() {
            let below = vec![Call { func: 2, base: 4 }, Return { base: 4, count: 1 }];
            let mut code = vec![Fuel { cost: 10 }];
            code.extend(way.code(1, 0));
            code.push(Return { base: 0, count: 1 });
            vec![(6, below), callee(SLOTS - 3), (2, code)]
        } else {
            vec![caller(4), callee(SLOTS - 3)]
        };
        let module = module(functions, Metering::Operators);
        assert_eq!(end_of(&module, 0, Some(110)), (OVERFLOW, 110), "{way:?}");
        let short = (Err(TrapCode::OutOfFuel), 10);
        assert_eq!(end_of(&module, 0, Some(109)), short, "{way:?}");
    }
    let mut code = vec![Fuel { cost: 1 }];
    code.extend(Way::Call.code(0, 0));
    code.push(Return { base: 0, count: 1 });
    let endless = module(vec![(1, code)], Metering::Operators);
    assert_eq!(end_of(&endless, 0, None), (OVERFLOW, 1025));
}

/// Our compiler reads no register that nothing wrote. What does gets the same on every run of an
/// instance, whatever ran on it before and however that ended.
#[test]
fn an_unwritten_register_never_shows_an_earlier_run() {
    let leaves = |value| Const { dst: 5, value };
    let module = module(
        vec![
            // main(0) reads at once, main(1) behind a frame that wrote there, main(2) traps in one
            (
                3,
                vec![
                    BrEqz { cond: 0, target: 3 },
                    Move { dst: 1, src: 0 },
                    Call { func: 1, base: 1 },
                    Call { func: 2, base: 1 },
                    Return { base: 1, count: 1 },
                ],
            ),
            (
                6,
                vec![
                    leaves(77),
                    BrEqImm {
                        lhs: 0,
                        rhs: 1,
                        target: 3,
                    },
                    Trap {
                        code: TrapCode::UnreachableCodeReached,
                    },
                    Return { base: 0, count: 1 },
                ],
            ),
            (6, vec![Return { base: 5, count: 1 }]),
        ],
        Metering::Off,
    );
    let mut instance = Instance::new(module);
    let trap = Err(TrapCode::UnreachableCodeReached);
    for (input, end) in [
        (0, Ok(vec![0])),
        (1, Ok(vec![77])),
        (0, Ok(vec![0])),
        (1, Ok(vec![77])),
        (2, trap),
        (0, Ok(vec![0])),
    ] {
        assert_eq!(run_v2(&mut instance, &[input]), end, "main({input})");
    }
}
