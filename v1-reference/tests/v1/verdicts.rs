//! The check of a module against the one that the release has for the same code: one verdict for
//! each.

use rwasm::v2::Module;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU16, Ordering},
        Mutex,
    },
    thread,
};
use v1_reference::{
    cases::{self, Extent},
    forms::{is_of_helpers, Stage},
};

/// What the two checks said of the cases of one opcode.
#[derive(Default, Debug)]
struct Verdicts {
    taken: u64,
    refused: u64,
    different: Vec<String>,
}

impl Verdicts {
    fn compare(&mut self, stage: &Stage) {
        let v1 = rwasm_v1::v2::Module::decode(&stage.in_v1_form());
        let v2 = Module::decode(&stage.in_v2_form());
        match (&v1, &v2) {
            (Ok(_), Ok(_)) => self.taken += 1,
            (Err(_), Err(_)) => self.refused += 1,
            _ if self.different.len() < 5 => {
                let (v1, v2) = (v1.err(), v2.err());
                let functions = &stage.functions;
                let metered = stage.metered;
                self.different.push(format!(
                    "{functions:x?}, metered {metered}: v1 {v1:?}, v2 {v2:?}"
                ));
            }
            _ => {}
        }
    }
}

/// Every opcode with the verdicts on its cases.
fn verdicts() -> BTreeMap<u16, Verdicts> {
    let known: Vec<u16> = cases::opcodes().collect();
    let next = AtomicU16::new(0);
    let all = Mutex::new(BTreeMap::new());
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(4, |threads| threads.get().min(8)) {
            scope.spawn(|| {
                while let Some(&opcode) = known.get(next.fetch_add(1, Ordering::Relaxed) as usize) {
                    let mut verdicts = Verdicts::default();
                    let compare = |stage: &Stage| verdicts.compare(stage);
                    cases::of_opcode(opcode, Extent::Whole, compare);
                    all.lock().unwrap().insert(opcode, verdicts);
                }
            });
        }
    });
    all.into_inner().unwrap()
}

/// Exempt are the operations that the form of distances does not have. That a register lies on no whole one,
/// or a frame does not fit the window, the release cannot say:
/// `the_check_takes_no_place_between_two_registers` and the broken modules of rWasm's own tests are
/// about those.
#[test]
fn a_piece_of_code_is_taken_as_by_the_check_of_the_release() {
    let mut all = verdicts();
    let mut last = Verdicts::default();
    cases::of_the_last_function(|stage| last.compare(stage));
    assert_eq!((last.taken, last.refused), (2, 6), "{last:?}");
    all.insert(0, last);

    let different: Vec<String> = all.values().flat_map(|it| it.different.clone()).collect();
    assert!(different.is_empty(), "{}", different.join("\n"));
    let count = |of: fn(&Verdicts) -> u64| all.values().map(of).sum::<u64>();
    println!(
        "{} taken, {} refused",
        count(|it| it.taken),
        count(|it| it.refused)
    );
    // the cases of an opcode show nothing unless some of them have no fault, and some have one
    for (opcode, verdicts) in &all {
        let stands_alone = !matches!(opcode, 0x06 | 0x0d);
        assert_eq!(
            verdicts.taken > 0,
            stands_alone,
            "{opcode:#x}: {verdicts:?}"
        );
        assert!(verdicts.refused > 0, "{opcode:#x}");
    }
}

#[test]
fn no_other_opcode_is_taken() {
    let known: Vec<u16> = cases::opcodes().collect();
    assert_eq!(known.len(), 215);
    let mut verdicts = Verdicts::default();
    for opcode in (0..=u16::MAX).filter(|opcode| !known.contains(opcode)) {
        cases::of_no_opcode(opcode, |stage| match is_of_helpers(opcode) {
            false => verdicts.compare(stage),
            true => assert!(Module::decode(&stage.in_v2_form()).is_err()),
        });
    }
    assert_eq!(verdicts.different, Vec::<String>::new());
    assert_eq!((verdicts.taken, verdicts.refused), (0, 5 * (65_536 - 217)));
}
