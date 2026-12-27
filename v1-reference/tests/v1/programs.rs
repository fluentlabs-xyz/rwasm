//! Outcomes: results, traps, memory, globals and calls of the host.

use rwasm::{
    v2::testgen::{corpus, generate, generate_with_host},
    N_DEFAULT_MAX_MEMORY_PAGES, N_MAX_ALLOWED_MEMORY_PAGES,
};
use v1_reference::pair::Pair;

/// What [`Pair::run`] finds for `wasm` without a price.
fn differences(wasm: &[u8], inputs: &[Vec<i32>], page_limit: u32) -> (Vec<String>, usize) {
    match Pair::compile(wasm, page_limit, None) {
        Ok(pair) => {
            let found = pair.run(inputs, None);
            (found.differences, found.further)
        }
        Err(error) => (vec![format!("v2 does not compile it: {error}")], 0),
    }
}

fn programs(case: &corpus::Case) -> (Vec<String>, usize) {
    let wasm = wat::parse_str(&case.wat).unwrap();
    let (differences, further) = differences(&wasm, &case.inputs, N_DEFAULT_MAX_MEMORY_PAGES);
    let name = |difference| format!("{}: {difference}", case.name);
    (differences.into_iter().map(name).collect(), further)
}

/// The programs whose stack ends are there too: where version 1 has no room left version 2 may have
/// some, never the other way round.
#[test]
fn the_corpus_runs_as_on_v1() {
    let mut failures = Vec::new();
    let mut further = 0;
    let cases = [corpus::cases(), corpus::host_cases(), corpus::long_cases()];
    for case in cases.iter().flatten() {
        let (differences, more) = programs(case);
        failures.extend(differences);
        further += more;
        // no program meets the end of the stack that is not about it
        let about = [
            "registers further up",
            "at the last depth",
            "recursion",
            "locals",
            "40,000",
        ];
        if more > 0 && !about.iter().any(|about| case.name.contains(about)) {
            failures.push(format!("{}: {more} runs go further", case.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(further > 0, "no run is where the two rules differ");
}

/// Operators that version 1 runs as calls take nothing of the stack now.
#[test]
fn an_i64_operator_ends_as_on_v1_or_goes_further() {
    let mut failures = Vec::new();
    let mut operators = 0;
    for case in corpus::helper_cases() {
        let (differences, further) = programs(&case);
        failures.extend(differences);
        operators += usize::from(further > 0);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(operators > 0);
}

/// The first seed and the number of seeds that the generated programs run for.
pub fn seeds() -> (u64, u64) {
    let env = |name: &str, default: u64| {
        std::env::var(name).map_or(default, |value| value.parse().expect("a number"))
    };
    (
        env("RWASM_V2_TESTGEN_SEED", 0),
        env("RWASM_V2_TESTGEN_CASES", 300),
    )
}

/// Generated programs from `RWASM_V2_TESTGEN_SEED` (default 0) on, for as many seeds as
/// `RWASM_V2_TESTGEN_CASES` says (default 300), one without and one with a host for each.
#[test]
fn generated_programs_run_as_on_v1() {
    let (first, count) = seeds();
    let seeds = first..first + count;
    let programs = seeds.flat_map(|seed| [generate(seed), generate_with_host(seed)]);
    let mut failures = Vec::new();
    for program in programs {
        let limit = N_DEFAULT_MAX_MEMORY_PAGES;
        let (differences, further) = differences(&program.wasm, &program.inputs, limit);
        if !differences.is_empty() || further > 0 {
            let differences = differences.join("; ");
            failures.push(format!(
                "seed {}: {differences}\n{}",
                program.seed, program.wat
            ));
        }
    }
    let (found, all) = (failures.len(), 2 * count);
    let failures = failures.join("\n\n");
    assert!(
        found == 0,
        "{found} of {all} generated programs differ:\n{failures}"
    );
}

#[test]
fn memory_grows_to_the_compilers_limit_as_on_v1() {
    let above = N_MAX_ALLOWED_MEMORY_PAGES + 1;
    for (memory, limit) in [("1", 3), ("1 8", 3), ("1 2", 3), ("3", 3), ("0", above)] {
        let wasm = wat::parse_str(format!(
            r#"(module (memory {memory}) (func (export "main") (param i32) (result i32)
                local.get 0 memory.grow drop memory.size))"#
        ))
        .unwrap();
        let inputs = match limit {
            3 => [1, 3, 1, 1, -1, 0].map(|pages| vec![pages]).to_vec(),
            // nothing that takes memory
            _ => vec![vec![above as i32], vec![1]],
        };
        let found = differences(&wasm, &inputs, limit);
        assert_eq!(found, (vec![], 0), "(memory {memory}) under {limit}");
    }
}
