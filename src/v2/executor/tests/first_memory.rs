//! Instances of a few modules one after another and beside one another, as in the program for a
//! block: each begins with the first memory of its module, whatever the others have written.
//!
//! With `proved-interpreter` a memory waits for the next instance of its module; the results are the
//! same in every build.

use super::{
    pause::{left, postpone, Left, Waiting, EVERY_CHARGE},
    *,
};
use crate::v2::testgen::first_bytes;
use alloc::format;
use std::collections::VecDeque;

const PAGE: usize = 65536;

/// Whether the memories of ended instances wait for others.
const WAITS: bool = cfg!(all(
    feature = "proved-interpreter",
    not(feature = "memory-pool")
));

/// A module whose entry runs `code`.
fn module(fields: &str, code: &str) -> Arc<Module> {
    let wat = format!(r#"(module {fields} (func (export "main") {code}))"#);
    let wasm = wat::parse_str(wat).unwrap();
    Arc::new(compile_with(&wasm, Some(EVERY_CHARGE)))
}

/// A new instance of `module`, whose memory has to be the first one.
#[track_caller]
fn begin(module: &Arc<Module>, fuel_limit: Option<u64>) -> Instance<Waiting> {
    let data = Waiting::default();
    let instance = Instance::with_fuel_limit(module.clone(), data, postpone, fuel_limit).unwrap();
    begins_as_its_module_says(&instance);
    instance
}

#[track_caller]
fn begins_as_its_module_says<T>(instance: &Instance<T>) {
    let first = instance.module().memory();
    let expected = first_bytes(first, first.initial_pages as usize * PAGE);
    let found = instance.memory();
    assert_eq!(found.len(), expected.len());
    let differs = found.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(differs, None, "the first byte that is another");
}

/// Runs the entry until it ends, pauses or traps.
fn enter<T>(instance: &mut Instance<T>) -> Result<Outcome, TrapCode> {
    match instance.execute(0, &[], &mut []) {
        Ok(outcome) => Ok(outcome),
        Err(Error::Trap(code)) => Err(code),
        Err(error) => panic!("{error}"),
    }
}

/// Runs `then` on a thread of its own, where no earlier instance has left a memory.
fn alone<R: Send>(then: impl FnOnce() -> R + Send) -> R {
    std::thread::scope(|scope| scope.spawn(then).join().unwrap())
}

#[test]
fn no_way_of_writing_shows_in_the_next_instance() {
    let empty = module("(memory 1)", "");
    for write in WRITES {
        let writes = module(
            r#"(memory 1) (data (i32.const 8) "abc") (data $data "def")
              (data (i32.const 13002) "ghi") (data (i32.const 20470) "jklmnopqrstu")"#,
            write,
        );
        let in_turn = || {
            let mut place = None;
            for next in [&writes, &writes, &empty, &empty, &writes] {
                let mut instance = begin(next, None);
                if let Some(place) = place.filter(|_| WAITS) {
                    assert_eq!(instance.memory().as_ptr() as usize, place, "{write}");
                }
                assert_eq!(enter(&mut instance), Ok(Outcome::Ended));
                place = Some(instance.memory().as_ptr() as usize);
            }
        };
        alone(in_turn);
    }
}

/// Data in every place and order; each module comes after each, and all but one write everywhere.
#[test]
fn data_of_every_shape_come_back() {
    let long = "x".repeat(9000);
    let all_over = "(memory.fill (i32.const 0) (i32.const 0xee)
        (i32.mul (memory.size) (i32.const 65536)))";
    let mut modules = [
        "(memory 1)".to_owned(),
        "(memory 0)".to_owned(),
        "(memory 2)".to_owned(),
        // a later segment covers an earlier one, within a piece and over the edges of several
        format!(
            r#"(memory 1) (data (i32.const 4000) "{long}") (data (i32.const 4090) "0123456789")
              (data (i32.const 4093) "abc") (data (i32.const 3999) "\00\00\00")"#
        ),
        format!(r#"(memory 1) (data (i32.const 4093) "abc") (data (i32.const 4000) "{long}")"#),
        // up to the end, and nothing at the end
        format!(r#"(memory 1) (data (i32.const 56536) "{long}") (data (i32.const 65536) "")"#),
        // whole pieces, and one byte
        format!(
            r#"(memory 2) (data (i32.const 4096) "{}") (data (i32.const 131071) "z")"#,
            "y".repeat(8192)
        ),
        r#"(memory 1) (data (i32.const 9) "") (data (i32.const 9) "")"#.to_owned(),
        r#"(memory 1) (data (i32.const 9) "\00\00\00\00")"#.to_owned(),
    ]
    .map(|fields| module(&fields, all_over))
    .to_vec();
    // a segment that the run copies itself, and then has no more
    modules.push(module(
        r#"(memory 1) (data (i32.const 4095) "ab") (data $passive "0123456789")"#,
        &format!(
            "(memory.init $passive (i32.const 4090) (i32.const 1) (i32.const 9))
             (data.drop $passive) {all_over}"
        ),
    ));
    // the pieces between two that are written stay as they are
    let far = "far".repeat(7000);
    modules.push(module(
        &format!(r#"(memory 1) (data (i32.const 100) "{far}")"#),
        "(i32.store (i32.const 200) (i32.const 0)) (i32.store (i32.const 19000) (i32.const 0))",
    ));
    for one in &modules {
        for other in &modules {
            for next in [one, other, other, one] {
                assert_eq!(enter(&mut begin(next, None)), Ok(Outcome::Ended));
            }
        }
    }
}

/// A module whose data do not fit gets no memory, and its attempts change nobody's.
#[test]
fn data_that_do_not_fit_leave_the_waiting_memories_alone() {
    let fits = module(r#"(memory 1) (data (i32.const 65533) "abc")"#, WRITES[0]);
    let does_not = module(
        r#"(memory 1) (data (i32.const 5) "abc") (data (i32.const 65534) "abc")"#,
        "",
    );
    for _ in 0..3 {
        assert_eq!(enter(&mut begin(&fits, None)), Ok(Outcome::Ended));
        let refused = Instance::with_fuel_limit(does_not.clone(), (), |_, _, _, _| Ok(()), None);
        assert!(matches!(
            refused.err(),
            Some(Error::Instantiation {
                code: TrapCode::MemoryOutOfBounds,
                ..
            })
        ));
        begin(&fits, None);
    }
}

/// Behind the first pages there are zeros again, whether the growth moved the memory or not.
#[test]
fn a_growth_goes_with_its_instance() {
    let grows = module(
        r#"(memory 1) (data (i32.const 65530) "abcdef")"#,
        "(drop (memory.grow (i32.const 2)))
         (if (i64.ne (i64.load (i32.const 65536)) (i64.const 0)) (then unreachable))
         (if (i64.ne (i64.load (i32.const 196600)) (i64.const 0)) (then unreachable))
         (i64.store (i32.const 65532) (i64.const -1))
         (i64.store (i32.const 196600) (i64.const -1))",
    );
    let large = module(r#"(memory 3) (data (i32.const 131000) "abc")"#, WRITES[0]);
    let mut place = None;
    for next in [&grows, &grows, &large, &grows, &large, &large, &grows] {
        let mut instance = begin(next, None);
        if let Some(place) = place.filter(|_| WAITS) {
            assert_eq!(instance.memory().as_ptr(), place);
        }
        assert_eq!(enter(&mut instance), Ok(Outcome::Ended));
        assert_eq!(instance.memory().len(), 3 * PAGE);
        place = Some(instance.memory().as_ptr());
    }
}

/// However a run ends, and where it never does, the next instance knows nothing of it.
#[test]
fn a_run_that_fails_or_is_dropped_leaves_nothing() {
    let write = "(memory.fill (i32.const 3990) (i32.const 7) (i32.const 90000))";
    let writes_and = |code: &str| {
        let fields = r#"(import "host" "tick" (func $tick (result i32))) (memory 2)
            (data (i32.const 4000) "0123456789") (data (i32.const 70000) "abc")"#;
        module(fields, &format!("{write} {code}"))
    };
    let waits =
        writes_and("(drop (call $tick)) (i32.store (i32.const 9) (i32.const 1)) unreachable");
    let endless = writes_and("(loop $l (i32.store (i32.const 9) (i32.const 1)) (br $l))");
    let other = module(r#"(memory 2) (data (i32.const 9) "z")"#, write);
    let paused = || {
        let mut instance = begin(&waits, None);
        assert_eq!(enter(&mut instance), Ok(Outcome::Paused));
        // what the host writes before it goes on
        instance.memory_write(100_000, b"host").unwrap();
        instance
    };
    for next in [&waits, &other, &endless, &waits, &other] {
        let mut instance = paused();
        let end = instance.resume(&untyped(&[1]), &mut []);
        assert!(matches!(
            end,
            Err(Error::Trap(TrapCode::UnreachableCodeReached))
        ));
        drop(instance);
        begin(next, None);

        drop(paused());
        begin(next, None);

        let mut instance = begin(&endless, Some(50_000));
        assert_eq!(enter(&mut instance), Err(TrapCode::OutOfFuel));
        drop(instance);
        begin(next, None);
    }
}

/// Calls of one contract inside one another have a memory each, and each of these waits afterwards.
#[test]
fn open_instances_of_one_module_share_no_byte() {
    let one = module(
        r#"(memory 1) (data (i32.const 60) "abcdefgh")"#,
        "(i32.store (i32.const 62) (i32.add (i32.load (i32.const 62)) (i32.const 1)))",
    );
    let other = module(r#"(memory 1) (data (i32.const 62) "ABCD")"#, WRITES[2]);
    for round in 0..4 {
        let mut open = [&one, &one, &one, &other, &one].map(|it| begin(it, None));
        for _ in 0..=round {
            assert_eq!(enter(&mut open[1]), Ok(Outcome::Ended));
        }
        let expected = [b'a', b'b', b'c' + round + 1, b'd', b'e', b'f', b'g', b'h'];
        assert_eq!(open[1].memory()[60..68], expected);
        for untouched in [0, 2, 3, 4] {
            begins_as_its_module_says(&open[untouched]);
        }
        // the innermost ends first, or the outermost
        if round % 2 == 0 {
            open.reverse();
        }
        for mut instance in open {
            assert_eq!(enter(&mut instance), Ok(Outcome::Ended));
        }
    }
}

/// The memory of a module waits for that module: taken by whoever comes first, its data would have
/// to be copied again.
#[cfg(all(feature = "proved-interpreter", not(feature = "memory-pool")))]
#[test]
fn an_instance_gets_the_memory_that_holds_its_data() {
    let modules = ["abc", "def", "ghi"]
        .map(|data| module(&format!(r#"(memory 1) (data (i32.const 9) "{data}")"#), ""));
    let open = modules.each_ref().map(|it| begin(it, None));
    let places = open.each_ref().map(|it| it.memory().as_ptr());
    drop(open);
    let again = [2, 0, 1].map(|at| (at, begin(&modules[at], None)));
    for (at, instance) in &again {
        assert_eq!(instance.memory().as_ptr(), places[*at], "module {at}");
    }
}

/// An instance that stays keeps what it has written, and has a memory that no other gets.
#[test]
fn a_lasting_instance_keeps_its_memory_to_itself() {
    let counts = module(
        r#"(memory 1) (data (i32.const 4094) "\05\00\00\00")"#,
        "(i32.store (i32.const 4094) (i32.add (i32.load (i32.const 4094)) (i32.const 1)))",
    );
    let lasting = || {
        let config = InstanceConfig {
            is_lasting: true,
            ..InstanceConfig::default()
        };
        let made = Instance::with_config(counts.clone(), (), |_, _, _, _| Ok(()), config).unwrap();
        begins_as_its_module_says(&made);
        made
    };
    drop(begin(&counts, None));
    let mut stays = lasting();
    for round in 1..5 {
        assert_eq!(enter(&mut stays), Ok(Outcome::Ended));
        let mut passing = begin(&counts, None);
        assert_eq!(enter(&mut passing), Ok(Outcome::Ended));
        assert_eq!(passing.memory()[4094], 6);
        assert_eq!(stays.memory()[4094], 5 + round);
    }
    // as the host makes it anew after a failure
    drop(stays);
    let mut stays = lasting();
    drop(begin(&counts, None));
    assert_eq!(enter(&mut stays), Ok(Outcome::Ended));
    assert_eq!(stays.memory()[4094], 6);
}

/// More memories than are kept, so that each pushes out others.
#[test]
fn memories_that_do_not_fit_together_are_made_anew() {
    let modules = [20, 30, 25, 64, 65].map(|pages| {
        let data = "d".repeat(100 * pages);
        module(
            &format!(r#"(memory {pages}) (data (i32.const 65000) "{data}")"#),
            "(memory.fill (i32.const 3) (i32.const 9) (i32.const 200000))",
        )
    });
    for step in 1..5 {
        for at in 0..5 {
            let mut outer = begin(&modules[at * step % 5], None);
            let mut inner = begin(&modules[(at + 1) * step % 5], None);
            assert_eq!(enter(&mut inner), Ok(Outcome::Ended));
            assert_eq!(enter(&mut outer), Ok(Outcome::Ended));
        }
    }
}

/// The corpus and random programs in one long run, some instances always open: each begins with its
/// first memory and ends as on a thread of its own.
#[test]
fn a_long_run_of_many_modules_is_as_each_of_them_alone() {
    let cases = corpus::cases().into_iter().chain(corpus::host_cases());
    let cases = cases.map(|it| (it.name, wat::parse_str(&it.wat).unwrap(), it.inputs));
    let random = (0..150).map(generate_with_host);
    let random = random.map(|it| (format!("seed {}", it.seed), it.wasm, it.inputs));
    let run = |module: &Arc<Module>, input: &[i32]| -> Option<(Instance<Host>, Left)> {
        let handler: HostHandler<Host> =
            |caller, id, params, results| host::handler(caller, id, params, results);
        let limit = Some(1 << 24);
        let made = Instance::with_fuel_limit(module.clone(), Host::default(), handler, limit);
        let mut instance = made.ok()?;
        begins_as_its_module_says(&instance);
        let end = run_v2(&mut instance, input);
        let left = left(&instance, end, instance.data());
        Some((instance, left))
    };
    let mut open = VecDeque::new();
    for (name, wasm, inputs) in cases.chain(random) {
        let module = Arc::new(compile_with(&wasm, Some(EVERY_CHARGE)));
        for input in inputs.iter().take(8) {
            let expected = alone(|| run(&module, input).map(|(_, left)| left));
            let found = run(&module, input).map(|(instance, left)| {
                open.push_back(instance);
                left
            });
            assert!(found == expected, "{name} on {input:?}");
            if open.len() > 3 {
                open.pop_front();
            }
        }
    }
}
