//! The hand corpus: programs that each reach one translation rule or operator edge, with the
//! inputs to run them on. Every program exports `main`.

mod calls;
mod floats;
mod fuel;
mod host;
mod memory;
mod stacks;
mod tables;
mod tail;
mod wide;

use super::{ARITHMETIC, BINARY, UNARY};
use alloc::{borrow::ToOwned, format, string::String, vec, vec::Vec};

/// Fibonacci: `main(n)` is the `n`-th Fibonacci number, wrapping.
pub const FIB: &str = r#"(module
  (func (export "main") (param $n i32) (result i32)
    (local $a i32) (local $b i32) (local $next i32)
    i32.const 1 local.set $b
    block $done
      loop $loop
        local.get $n i32.eqz br_if $done
        local.get $a local.get $b i32.add local.set $next
        local.get $b local.set $a
        local.get $next local.set $b
        local.get $n i32.const 1 i32.sub local.set $n
        br $loop
      end
    end
    local.get $a))"#;

/// An arithmetic loop: `main(n, x)` mixes `x` into an accumulator `n` times.
pub const ARITH_LOOP: &str = r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
          (loop $l
            local.get 2 local.get 0 i32.add local.get 1 i32.xor i32.const 5 i32.rotl local.set 2
            local.get 0 i32.const 1 i32.sub local.tee 0 br_if $l)
          local.get 2))"#;

/// A branchy loop: `main(n)` is the total number of Collatz steps of `n, n-1, …, 1`.
pub const COLLATZ: &str = r#"(module
  (func (export "main") (param $n i32) (result i32) (local $v i32) (local $steps i32)
    block $done
      loop $outer
        local.get $n i32.eqz br_if $done
        local.get $n local.set $v
        block $reached
          loop $inner
            local.get $v i32.const 1 i32.le_u br_if $reached
            local.get $v i32.const 1 i32.and
            if (result i32)
              local.get $v i32.const 3 i32.mul i32.const 1 i32.add
            else
              local.get $v i32.const 1 i32.shr_u
            end
            local.set $v
            local.get $steps i32.const 1 i32.add local.set $steps
            br $inner
          end
        end
        local.get $n i32.const 1 i32.sub local.set $n
        br $outer
      end
    end
    local.get $steps))"#;

/// One corpus program and the inputs to run its `main` on.
#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub wat: String,
    pub inputs: Vec<Vec<i32>>,
}

const EDGES: [i32; 8] = [0, 1, -1, i32::MIN, i32::MAX, 31, 32, 33];

/// Right-hand constants: immediates, the bounds of `i16`, and ones that need a register.
const CONSTANTS: [i32; 11] = [
    0,
    1,
    -1,
    31,
    32,
    33,
    -32768,
    32767,
    32768,
    i32::MIN,
    i32::MAX,
];

fn case(name: &str, wat: &str, inputs: &[&[i32]]) -> Case {
    Case {
        name: name.to_owned(),
        wat: wat.to_owned(),
        inputs: inputs.iter().map(|input| input.to_vec()).collect(),
    }
}

fn singles() -> Vec<Vec<i32>> {
    EDGES.iter().map(|&x| vec![x]).collect()
}

/// Every i32 operator over the edges of its operands, in register and immediate forms.
fn operators() -> Vec<Case> {
    let mut cases = Vec::new();
    for op in UNARY.map(|op| format!("i32.{op}")) {
        cases.push(Case {
            name: op.clone(),
            wat: format!(
                "(module (func (export \"main\") (param i32) (result i32) local.get 0 {op}))"
            ),
            inputs: singles(),
        });
    }
    for op in BINARY.map(|op| format!("i32.{op}")) {
        cases.push(Case {
            name: op.clone(),
            wat: format!(
                "(module (func (export \"main\") (param i32 i32) (result i32) \
                 local.get 0 local.get 1 {op}))"
            ),
            inputs: EDGES
                .iter()
                .flat_map(|&a| EDGES.iter().map(move |&b| vec![a, b]))
                .collect(),
        });
        for c in CONSTANTS {
            cases.push(Case {
                name: format!("{op} by {c}"),
                wat: format!(
                    "(module (func (export \"main\") (param i32) (result i32) \
                     local.get 0 i32.const {c} {op}))"
                ),
                inputs: singles(),
            });
            cases.push(Case {
                name: format!("{c} {op}"),
                wat: format!(
                    "(module (func (export \"main\") (param i32) (result i32) \
                     i32.const {c} local.get 0 {op}))"
                ),
                inputs: singles(),
            });
        }
    }
    cases.push(case(
        "constants on both sides",
        r#"(module (func (export "main") (result i32)
            i32.const 5 i32.const 7 i32.sub
            i32.const 0x12345 i32.const -9 i32.mul i32.add
            i32.const 70000 i32.const 3 i32.shl i32.xor))"#,
        &[&[]],
    ));
    cases
}

/// Translation rules: locals, `select`, frames, branches and returns.
fn control() -> Vec<Case> {
    vec![
        case(
            "select with a local, a constant and a temp first value, then set or tee",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                local.get 1 i32.const 7 local.get 0 select local.set 0
                i32.const -3 local.get 1 local.get 0 select local.tee 2
                local.get 0 local.get 1 i32.add local.get 2 local.get 2 local.get 1 i32.lt_s select local.set 1
                local.get 0 local.get 1 i32.xor i32.add
                local.get 0 i32.const 9 local.get 1 select (result i32) local.tee 1 i32.add))"#,
            &[
                &[0, 5],
                &[3, 5],
                &[-1, 0],
                &[i32::MIN, i32::MAX],
                &[7, -7],
                &[0, 0],
            ],
        ),
        case(
            "set and tee of a local referenced lower on the stack",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0
                local.get 1 local.set 0
                local.get 0 i32.sub
                local.get 1
                local.get 1 local.get 0 i32.add local.set 1
                local.get 1 i32.mul
                local.get 0
                local.get 0 i32.const 3 i32.add local.tee 0
                i32.sub
                i32.add i32.add local.get 0 i32.add))"#,
            &[&[1, 2], &[-5, 9], &[0, 0], &[i32::MAX, i32::MIN]],
        ),
        case(
            "set and tee inside a loop of a local referenced below it",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                i32.const 3 local.set 2
                local.get 0
                loop (result i32)
                  local.get 0 local.get 1 i32.add local.set 0
                  local.get 1
                  local.get 1 i32.const 1 i32.add local.tee 1
                  i32.mul local.get 0 i32.add local.set 0
                  local.get 2 i32.const 1 i32.sub local.tee 2 br_if 0
                  local.get 0
                end
                i32.sub))"#,
            &[&[1, 2], &[100, -3], &[0, 0], &[i32::MIN, 1]],
        ),
        case(
            "a comparison tee'd into a local, then br_if and if, the local read after",
            r#"(module (func (export "main") (param i32) (result i32) (local i32 i32)
                block
                  local.get 0 i32.const 10 i32.lt_s local.tee 1 br_if 0
                  i32.const 100 local.set 2
                end
                local.get 1 i32.const 1000 i32.mul local.get 2 i32.add local.set 2
                local.get 0 i32.const 3 i32.gt_u local.tee 1
                if local.get 2 i32.const 1 i32.add local.set 2 end
                local.get 1 i32.const 10000 i32.mul local.get 2 i32.add))"#,
            &[&[0], &[3], &[4], &[9], &[10], &[-1], &[i32::MAX]],
        ),
        case(
            "br_if and br_table to the function frame carrying a local, a constant and a temp",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                i32.const 9 local.set 2
                block (result i32)
                  local.get 1
                  local.get 0 i32.eqz br_if 1
                  drop
                  i32.const 77
                  local.get 0 i32.const 1 i32.eq br_if 1
                  drop
                  local.get 0 local.get 1 i32.add
                  local.get 0 i32.const 2 i32.eq br_if 1
                  drop
                  local.get 1 i32.const 5 i32.mul
                  local.get 0 i32.const 3 i32.sub
                  br_table 1 1 0
                end
                drop
                local.get 2))"#,
            &[
                &[0, 6],
                &[1, 6],
                &[2, 6],
                &[3, 6],
                &[4, 6],
                &[5, 6],
                &[-1, 6],
            ],
        ),
        case(
            "br to the function frame from nested frames carrying each kind of entry",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                i32.const 4 local.set 2
                block
                  local.get 0 i32.const 1 i32.eq if i32.const 55 br 2 end
                  local.get 0 i32.const 2 i32.eq if local.get 1 br 2 end
                  local.get 0 i32.const 3 i32.eq if local.get 1 i32.const 2 i32.mul br 2 end
                end
                local.get 2))"#,
            &[&[0, 8], &[1, 8], &[2, 8], &[3, 8]],
        ),
        case(
            "if/else materializing a local and a constant param, fused and unfused conditions",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0
                i32.const 40
                local.get 1 i32.const 5 i32.lt_s
                if (param i32) (result i32)
                  local.get 1 i32.add
                else
                  i32.const 2 i32.mul
                  local.get 1 local.set 0
                end
                i32.add
                local.get 0
                i32.const 7
                local.get 1
                if (param i32) (result i32)
                  i32.const 1 i32.add
                else
                  local.get 0 i32.sub
                  i32.const 11 local.set 0
                end
                i32.xor
                local.get 0 i32.add i32.add))"#,
            &[&[1, 2], &[1, 5], &[1, 0], &[-3, 100], &[7, -100]],
        ),
        case(
            "nested blocks with results, br_if with and without moves",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32)
                  block (result i32)
                    local.get 0
                    local.get 1 br_if 0
                    i32.const 3 i32.add
                  end
                  block (param i32) (result i32 i32)
                    local.get 0
                  end
                  i32.sub
                  i32.const 10
                  local.get 0 br_if 0
                  drop
                  i32.const 1 i32.add
                  local.get 1 br_if 0
                end))"#,
            &[&[0, 0], &[0, 1], &[5, 0], &[5, 1], &[-2, 3]],
        ),
        case(
            "br_table out of several levels, carrying a local",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32)
                  block (result i32)
                    block (result i32)
                      local.get 1
                      local.get 0
                      br_table 0 1 2 3
                    end
                    i32.const 100 i32.add
                  end
                  i32.const 1000 i32.add
                end
                i32.const 10000 i32.add))"#,
            &[&[0, 1], &[1, 1], &[2, 1], &[3, 1], &[4, 1], &[-1, 1]],
        ),
        case(
            "br_table out of several levels, a temp already in place",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32)
                  block (result i32)
                    block (result i32)
                      local.get 1 i32.const 1 i32.add
                      local.get 0
                      br_table 0 1 2
                    end
                    i32.const 100 i32.add
                  end
                  i32.const 1000 i32.add
                end))"#,
            &[&[0, 1], &[1, 1], &[2, 1], &[7, 1]],
        ),
        case(
            "if with and without else, with and without results",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                local.get 0 if local.get 1 local.set 2 end
                local.get 0 local.get 1 i32.gt_s if (result i32) local.get 0 else local.get 1 end
                local.get 2 i32.add
                local.get 1 if (param i32) (result i32) i32.const 3 i32.shl end
                local.get 0 i32.eqz if (result i32) i32.const 5 else local.get 2 end
                i32.sub))"#,
            &[&[0, 0], &[0, 4], &[3, 0], &[3, 4], &[-3, -4]],
        ),
        case(
            "loops with params",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32 i32)
                i32.const 4 local.set 1
                local.get 0
                loop (param i32) (result i32)
                  i32.const 3 i32.mul i32.const 1 i32.add
                  local.get 1 i32.const 1 i32.sub local.tee 1 br_if 0
                end
                i32.const 5 local.set 1
                i32.const 1 local.get 0
                loop (param i32 i32) (result i32 i32)
                  local.set 2
                  local.get 2 i32.add
                  local.get 2 i32.const 1 i32.add
                  local.get 1 i32.const 1 i32.sub local.tee 1 br_if 0
                end
                i32.mul i32.add))"#,
            &[&[0, 0], &[1, 0], &[-7, 0], &[i32::MAX, 0]],
        ),
        case(
            "return from inside loops",
            r#"(module (func (export "main") (param i32) (result i32) (local i32)
                loop
                  local.get 1 i32.const 1 i32.add local.set 1
                  local.get 1
                  local.get 1 i32.const 7 i32.eq br_if 1
                  drop
                  local.get 1 local.get 0 i32.ge_s
                  if local.get 1 i32.const 100 i32.mul return end
                  local.get 1 i32.const 50 i32.lt_u br_if 0
                end
                i32.const -1))"#,
            &[&[0], &[3], &[7], &[9], &[60]],
        ),
        case(
            "unreachable",
            r#"(module (func (export "main") (param i32) (result i32)
                local.get 0 if unreachable end
                local.get 0 i32.const 1 i32.add))"#,
            &[&[0], &[1]],
        ),
        case(
            "dead code after br, return and unreachable",
            r#"(module (func (export "main") (param i32) (result i32)
                block br 0 i32.const 1 drop block i32.const 2 drop end end
                local.get 0 if (result i32) i32.const 3 return else local.get 0 end
                local.get 0 i32.eqz if unreachable local.get 0 drop end))"#,
            &[&[0], &[5]],
        ),
        case(
            "zero-result return at the peak stack height",
            r#"(module (func (export "main") (param i32)
                local.get 0 if i32.const 1 i32.const 2 return end
                i32.const 1 drop))"#,
            &[&[0], &[1]],
        ),
        case(
            "empty function",
            r#"(module (func (export "main")))"#,
            &[&[]],
        ),
        case(
            "two results, through a branch to the function frame",
            r#"(module (func (export "main") (param i32 i32) (result i32 i32)
                local.get 1 local.get 0
                local.get 0 i32.eqz br_if 0
                i32.add i32.const 3))"#,
            &[&[0, 4], &[2, 4]],
        ),
        case(
            "several functions, the entry not the first",
            r#"(module
                (func (param i32) (result i32) local.get 0 i32.const 1 i32.add)
                (func (export "main") (param i32) (result i32) local.get 0 i32.const 2 i32.mul))"#,
            &[&[21]],
        ),
        case("fib", FIB, &[&[0], &[1], &[2], &[10], &[47], &[100]]),
        case(
            "arith-loop",
            ARITH_LOOP,
            &[&[1, 0x1234_5678], &[1000, 0x1234_5678]],
        ),
        case("collatz", COLLATZ, &[&[0], &[1], &[2], &[27], &[100]]),
    ]
}

/// Branches carrying several values or jumping to loops, and marks that must not outlive the
/// instruction that set them.
fn carries() -> Vec<Case> {
    vec![
        case(
            "two values through br_if with overlapping moves",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32 i32)
                  i32.const 100
                  local.get 0 local.get 1 i32.add
                  local.get 0 local.get 1 i32.mul
                  local.get 0 br_if 0
                  drop drop drop
                  i32.const 1 i32.const 2
                end
                i32.sub))"#,
            &[&[0, 5], &[3, 5], &[-1, 7]],
        ),
        case(
            "two values through br with overlapping moves",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32 i32)
                  i32.const 100
                  local.get 0 local.get 1 i32.add
                  local.get 0 local.get 1 i32.mul
                  br 0
                end
                i32.sub))"#,
            &[&[0, 5], &[3, 5]],
        ),
        case(
            "two values through br_table with overlapping moves",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32 i32)
                  block (result i32 i32)
                    i32.const 100
                    local.get 0 local.get 1 i32.add
                    local.get 0 local.get 1 i32.mul
                    local.get 0
                    br_table 0 1
                  end
                  i32.add i32.const 1000
                end
                i32.sub))"#,
            &[&[0, 5], &[3, 5], &[1, 2]],
        ),
        case(
            "br_table to a loop carrying a local, default return",
            r#"(module (func (export "main") (param i32) (result i32) (local i32)
                i32.const 3 local.set 1
                local.get 0
                loop (param i32) (result i32)
                  i32.const 7 i32.add local.tee 0
                  local.get 1 i32.const 1 i32.sub local.tee 1
                  br_table 1 0 0
                end))"#,
            &[&[0], &[5], &[-7]],
        ),
        case(
            "br_table to a loop, temp in place",
            r#"(module (func (export "main") (param i32) (result i32) (local i32)
                i32.const 3 local.set 1
                local.get 0
                loop (param i32) (result i32)
                  i32.const 7 i32.add
                  local.get 1 i32.const 1 i32.sub local.tee 1
                  br_table 1 0 0
                end))"#,
            &[&[0], &[5]],
        ),
        case(
            "if with three params, else arm",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 i32.const 5
                local.get 0 i32.const 3 i32.lt_s
                if (param i32 i32 i32) (result i32)
                  i32.add i32.sub
                else
                  i32.mul i32.xor
                end))"#,
            &[&[0, 9], &[3, 9], &[10, -2]],
        ),
        case(
            "mark across a loop end",
            r#"(module (func (export "main") (param i32) (result i32) (local i32)
                block
                  loop (result i32)
                    local.get 0 i32.const 10 i32.lt_s
                  end
                  br_if 0
                  i32.const 5 local.set 1
                end
                loop (result i32)
                  local.get 0 i32.const 3 i32.add
                end
                local.set 1
                local.get 1
                loop (result i32) local.get 0 i32.eqz end
                if (result i32) i32.const 100 else i32.const 200 end
                i32.add))"#,
            &[&[0], &[12], &[-3]],
        ),
        case(
            "br to a loop with a param from a nested block",
            r#"(module (func (export "main") (param i32) (result i32) (local i32)
                i32.const 4 local.set 1
                local.get 0
                loop (param i32) (result i32)
                  block (param i32) (result i32)
                    i32.const 1 i32.add
                    local.get 1 i32.const 1 i32.sub local.tee 1
                    i32.eqz br_if 0
                    local.tee 0
                    br 1
                  end
                end
                local.get 0 i32.add))"#,
            &[&[0], &[10]],
        ),
        case(
            "br_if to a loop with two params needing moves",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                i32.const 3 local.set 2
                local.get 0 local.get 1
                loop (param i32 i32) (result i32 i32)
                  local.set 0 local.set 1
                  local.get 0 local.get 1 i32.add
                  local.get 0
                  local.get 2 i32.const 1 i32.sub local.tee 2
                  br_if 0
                end
                i32.sub))"#,
            &[&[1, 2], &[0, 0], &[-5, 9]],
        ),
        case(
            "tee then set of the same and another local",
            r#"(module (func (export "main") (param i32 i32) (result i32) (local i32)
                local.get 1
                local.get 0 local.get 1 i32.add local.tee 1 local.tee 2
                local.get 1 i32.mul local.set 1
                local.get 1 i32.add local.get 2 i32.add))"#,
            &[&[1, 2], &[7, -3]],
        ),
        case(
            "select then br_if to function frame",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 local.get 0 select
                i32.const 9 local.get 0 local.get 1 i32.lt_u select (result i32)
                local.get 1 i32.const 1 i32.and br_if 0
                i32.const 1 i32.add))"#,
            &[&[1, 2], &[2, 1], &[0, 3], &[5, 0]],
        ),
        case(
            "return of two values with locals and consts",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0
                block (result i32)
                  local.get 1
                  i32.const 3
                  local.get 0
                  br_table 0 1
                end
                i32.add))"#,
            &[&[0, 4], &[1, 4]],
        ),
        case(
            "if without else, param a local set inside",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0
                local.get 1
                if (param i32) (result i32)
                  i32.const 1 i32.add
                  i32.const 50 local.set 0
                end
                local.get 0 i32.add))"#,
            &[&[1, 0], &[1, 1]],
        ),
        case(
            "fused compare at if with const lhs materialized",
            r#"(module (func (export "main") (param i32) (result i32)
                local.get 0
                i32.const 100000 local.get 0 i32.lt_s
                if (param i32) (result i32) i32.const 1 i32.add else i32.const 2 i32.sub end))"#,
            &[&[0], &[200000]],
        ),
    ]
}

/// Every comparison fused into an `if` and a `br_if`, on equal operands among others.
fn fused_comparisons() -> Vec<Case> {
    let edges = [0, 1, -1, i32::MIN, i32::MAX, 5];
    let inputs: Vec<Vec<i32>> = edges
        .iter()
        .flat_map(|&a| edges.iter().map(move |&b| vec![a, b]))
        .collect();
    BINARY[ARITHMETIC..]
        .iter()
        .flat_map(|op| ["local.get 1", "i32.const 5"].map(|rhs| (op, rhs)))
        .map(|(op, rhs)| Case {
            name: format!("i32.{op} with {rhs} fused into if and br_if"),
            wat: format!(
                r#"(module (func (export "main") (param i32 i32) (result i32)
                local.get 0 {rhs} i32.{op} if (result i32) i32.const 10 else i32.const 20 end
                i32.const 1 local.get 0 {rhs} i32.{op} br_if 0
                i32.add))"#
            ),
            inputs: inputs.clone(),
        })
        .collect()
}

/// The hand corpus of programs without imports.
pub fn cases() -> Vec<Case> {
    let mut cases = operators();
    cases.extend(control());
    cases.extend(carries());
    cases.extend(fused_comparisons());
    cases.extend(wide::cases());
    cases.extend(memory::cases());
    cases.extend(calls::cases());
    cases.extend(floats::cases());
    cases.extend(fuel::cases());
    cases.extend(stacks::cases());
    cases.extend(tail::cases());
    cases.extend(tables::cases());
    cases.extend(tables::wide_arithmetic());
    cases
}

/// The programs that import the functions of [`host`](super::host).
pub fn host_cases() -> Vec<Case> {
    let mut cases = host::cases();
    cases.extend(fuel::host_cases());
    cases.extend(stacks::host_cases());
    cases.extend(tail::host_cases());
    cases.extend(tables::host_cases());
    cases
}

/// `main(rounds)` grows the memory by pages that pass v1's guard, are paid and do not fit: each
/// round costs [`GROW_FUEL`] and what its operators do, and moves nothing.
pub use fuel::{EXPENSIVE_GROWS, GROW_FUEL};
pub use stacks::{at_the_end, helper_cases, long_cases, NEAR_THE_END};
pub use tables::that_do_not_instantiate;
