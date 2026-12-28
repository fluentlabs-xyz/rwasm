//! Calls, the table and globals.

use super::{case, Case};
use alloc::{vec, vec::Vec};

fn calls() -> Vec<Case> {
    vec![
        case(
            "a call carrying a local, a constant and a temp, values below it read after",
            r#"(module
              (func $mix (param i32 i32 i32) (result i32) (local i32 i32)
                local.get 0 i32.const 3 i32.mul local.get 1 i32.sub local.get 2 i32.xor local.set 4
                i32.const 1000 local.set 0 i32.const 1001 local.set 1
                local.get 3 local.get 4 i32.add)
              (func (export "main") (param i32 i32) (result i32) (local i32)
                i32.const 40 local.set 2
                local.get 0
                i32.const 70000
                local.get 0 local.get 1 i32.add
                local.get 1 i32.const 11 local.get 0 local.get 2 i32.mul
                call $mix
                i32.sub i32.xor i32.add
                local.get 0 i32.add local.get 1 i32.add local.get 2 i32.add))"#,
            &[&[1, 2], &[-7, 9], &[i32::MAX, i32::MIN]],
        ),
        case(
            "a call from a function without registers",
            r#"(module (global $g (mut i32) (i32.const 0))
              (func $f global.get $g i32.const 1 i32.add global.set $g)
              (func $main (call $f) (call $f))
              (func (export "main") (result i32) call $main global.get $g))"#,
            &[&[], &[]],
        ),
        case(
            "params and results of both widths, results through locals and the stack",
            r#"(module
              (func $swap (param i64 i32 i64) (result i64 i32 i64)
                local.get 2 local.get 1 i32.const 1 i32.add local.get 0)
              (func $divide (param i64 i64) (result i64 i64)
                local.get 0 local.get 1 i64.div_s local.get 0 local.get 1 i64.rem_s)
              (func (export "main") (param i32 i32) (result i32) (local i64 i32 i64)
                local.get 0 i64.extend_i32_s i64.const 0x100000001 i64.mul
                local.get 1
                local.get 1 i64.extend_i32_s
                call $swap
                local.set 4 local.set 3 local.set 2
                local.get 4 local.get 2 call $divide
                i64.sub local.get 3 i64.extend_i32_s i64.add
                local.tee 2 i32.wrap_i64
                local.get 2 i64.const 32 i64.shr_u i32.wrap_i64 i32.const 31 i32.mul i32.add))"#,
            &[&[5, 7], &[-100, 9], &[3, 0], &[i32::MIN, -1]],
        ),
        case(
            "a call's results set into locals, the next locals read after",
            r#"(module
              (func $one (param i32) (result i32) local.get 0 i32.const 2 i32.mul)
              (func $wide (param i32) (result i64) local.get 0 i64.extend_i32_s i64.const 40 i64.shl)
              (func (export "main") (param i32 i32 i32) (result i32) (local i64 i32)
                i32.const 77 local.set 4
                local.get 2 call $one local.set 0
                local.get 0 call $wide local.set 3
                local.get 0 i32.const 1 i32.add call $one local.tee 1
                local.get 0 i32.mul local.get 1 i32.sub local.get 2 i32.add local.get 4 i32.add
                local.get 3 i64.const 32 i64.shr_u i32.wrap_i64 i32.xor))"#,
            &[&[1, 2, 3], &[0, 0, -9]],
        ),
        case(
            "declared locals zero on every call, over a frame an earlier callee filled",
            r#"(module
              (func $fill (param i32) (result i32) (local i32 i64 i64)
                local.get 0 local.set 1 i64.const -1 local.set 2 i64.const -1 local.set 3
                local.get 1 local.get 2 i32.wrap_i64 i32.add local.get 3 i32.wrap_i64 i32.sub)
              (func $read (param i32) (result i32) (local i64 i32 i32 i64)
                local.get 1 local.get 4 i64.or i32.wrap_i64
                local.get 1 i64.const 32 i64.shr_u i32.wrap_i64 i32.or
                local.get 2 i32.or local.get 3 i32.or local.get 0 i32.add)
              (func (export "main") (param i32) (result i32)
                local.get 0 call $fill local.get 0 call $read i32.const 100 i32.mul i32.add))"#,
            &[&[5], &[-1]],
        ),
        case(
            "a callee that writes memory the caller reads",
            r#"(module (memory 1)
              (func $put (param i32 i64) local.get 0 local.get 1 i64.store)
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 i32.load
                local.get 0 local.get 1 i64.extend_i32_s i64.const 3 i64.shl call $put
                local.get 0 i32.load i32.const 7 i32.mul i32.add local.get 0 i32.load offset=4 i32.sub))"#,
            &[&[8, 5], &[8, -5], &[65528, 1], &[65529, 1]],
        ),
        case(
            "calls inside blocks and loops, results carried by branches",
            r#"(module
              (func $next (param i64) (result i64) local.get 0 i64.const 3 i64.mul i64.const 1 i64.add)
              (func (export "main") (param i32) (result i32) (local i64)
                local.get 0 i64.extend_i32_s
                loop (param i64) (result i64)
                  call $next local.tee 1
                  local.get 0 i32.const 1 i32.sub local.tee 0 i32.const 0 i32.gt_s br_if 0
                end
                block (param i64) (result i64)
                  call $next
                  local.get 1 call $next i32.wrap_i64 i32.const 1 i32.and br_if 0
                  call $next
                end
                i64.const 7 i64.rem_u i32.wrap_i64))"#,
            &[&[1], &[2], &[30], &[-4]],
        ),
    ]
}

fn recursion() -> Vec<Case> {
    vec![
        case(
            "recursion to the depth bound and past it",
            r#"(module
              (func $down (param i32) (result i32)
                local.get 0 i32.eqz if i32.const 0 return end
                local.get 0
                local.get 0 i32.const 1 i32.sub call $down
                i32.add)
              (func (export "main") (param i32) (result i32)
                local.get 0 i32.const 1 i32.add
                local.get 0 call $down i32.sub))"#,
            // `$down` itself is the first active call
            &[&[0], &[10], &[1022], &[1023], &[1024], &[10], &[5000]],
        ),
        case(
            "mutual recursion with an i64 local live across the call",
            r#"(module
              (func $even (param i32) (result i64) (local i64)
                local.get 0 i64.extend_i32_s local.set 1
                local.get 0 i32.eqz if i64.const 1 return end
                local.get 1 local.get 0 i32.const 1 i32.sub call $odd i64.add local.get 1 i64.xor)
              (func $odd (param i32) (result i64)
                local.get 0 i32.eqz if i64.const 0 return end
                local.get 0 i32.const 1 i32.sub call $even i64.const 5 i64.mul)
              (func (export "main") (param i32) (result i32)
                local.get 0 call $even i32.wrap_i64))"#,
            &[&[0], &[1], &[2], &[7], &[100]],
        ),
        case(
            "endless recursion that never moves the frame",
            "(module (func $f call $f) (func (export \"main\") (result i32) call $f i32.const 1))",
            &[&[], &[]],
        ),
        case(
            "endless recursion that uses its own result",
            r#"(module (func $f (export "main") (result i32) (i32.add (call $f) (i32.const 1))))"#,
            &[&[]],
        ),
    ]
}

fn tables() -> Vec<Case> {
    vec![
        case(
            "call_indirect hitting, null, out of bounds and mismatched",
            // $c takes as many words as $a and $b, in another type
            r#"(module (table 8 funcref)
              (type $binary (func (param i32 i32) (result i32)))
              (type $same (func (param i32 i32) (result i32)))
              (func $a (type $binary) local.get 0 local.get 1 i32.sub)
              (func $b (type $same) local.get 0 local.get 1 i32.mul)
              (func $c (param i64) (result i32) local.get 0 i32.wrap_i64)
              (func $d (param i32 i32))
              (elem (i32.const 1) $a $b $c $d)
              (elem (i32.const 6) funcref (ref.func $b) (ref.null func))
              (func (export "main") (param i32 i32 i32) (result i32)
                local.get 2
                local.get 1 i32.const 3 local.get 0 call_indirect (type $binary)
                i32.const 10 i32.mul i32.add))"#,
            &[
                &[0, 5, 1],
                &[1, 5, 1],
                &[2, 5, 1],
                &[3, 5, 1],
                &[4, 5, 1],
                &[5, 5, 1],
                &[6, 5, 1],
                &[7, 5, 1],
                &[8, 5, 1],
                &[-1, 5, 1],
                &[1, 5, 1],
            ],
        ),
        case(
            "call_indirect through a constant and a computed index",
            r#"(module (table 3 funcref) (elem (i32.const 0) $f $g $f)
              (func $f (param i64) (result i64) local.get 0 i64.const 2 i64.mul)
              (func $g (param i64) (result i64) local.get 0 i64.const 1 i64.sub)
              (func (export "main") (param i32) (result i32)
                local.get 0 i64.extend_i32_s i32.const 1 call_indirect (param i64) (result i64)
                local.get 0 i32.const 3 i32.rem_u call_indirect (param i64) (result i64)
                i32.wrap_i64))"#,
            &[&[0], &[1], &[2], &[-3]],
        ),
        case(
            "at the depth bound an entry of another type ends a call_indirect for its type",
            r#"(module (table 3 funcref) (elem (i32.const 0) $down $leaf)
              (func $leaf (result i32) i32.const 1)
              (func $down (param i32 i32) (result i32)
                local.get 0 i32.eqz
                if local.get 1 call_indirect (result i32) return end
                local.get 0 i32.const 1 i32.sub local.get 1 call $down)
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 local.get 1 call $down))"#,
            &[
                &[1022, 0],
                &[1022, 1],
                &[1022, 2],
                &[1022, 3],
                &[1023, 0],
                &[1023, 1],
                &[1023, 2],
                &[1023, 3],
            ],
        ),
        case(
            "a trap inside a callee, then another run",
            r#"(module (memory 1) (global $g (mut i32) (i32.const 0))
              (func $check (param i32) (result i32) (local i32)
                global.get $g i32.const 1 i32.add global.set $g
                i32.const 0 global.get $g i32.store
                local.get 0 i32.eqz if unreachable end
                i32.const 100 local.get 0 i32.div_s local.get 1 i32.add)
              (func $outer (param i32) (result i32) local.get 0 call $check i32.const 1 i32.add)
              (func (export "main") (param i32) (result i32)
                local.get 0 call $outer global.get $g i32.const 1000 i32.mul i32.add))"#,
            &[&[5], &[0], &[4], &[0], &[0], &[3]],
        ),
    ]
}

fn globals() -> Vec<Case> {
    vec![
        case(
            "globals of both widths, mutable and immutable",
            r#"(module
              (global $c i32 (i32.const -7)) (global $w (mut i64) (i64.const 0x1234567800000001))
              (global $k i64 (i64.const -3)) (global $n (mut i32) (i32.const 70000))
              (global $s i32 (i32.sub (i32.const 1) (i32.const 5)))
              (func (export "main") (param i32) (result i32) (local i64 i32)
                i32.const 9 local.set 2
                global.get $w local.set 1
                local.get 1 global.get $k i64.mul local.get 0 i64.extend_i32_s i64.add global.set $w
                global.get $n local.tee 0 global.get $c i32.add global.set $n
                global.get $w local.tee 1 i64.const 32 i64.shr_u i32.wrap_i64
                global.get $w i32.wrap_i64 i32.xor
                local.get 0 i32.add global.get $n i32.sub local.get 2 i32.mul
                global.get $s i32.add
                i64.const 5 global.set $w))"#,
            &[&[1], &[-9], &[1 << 30]],
        ),
        case(
            "a global read below a write of it keeps its value",
            r#"(module (global $g (mut i64) (i64.const 11)) (global $h (mut i32) (i32.const 3))
              (func (export "main") (param i32) (result i32)
                global.get $g global.get $h
                local.get 0 i64.extend_i32_s global.set $g
                local.get 0 global.set $h
                i64.extend_i32_s i64.sub global.get $g i64.add global.get $h i64.extend_i32_s i64.mul
                i32.wrap_i64))"#,
            &[&[2], &[5], &[-1]],
        ),
    ]
}

pub(super) fn cases() -> Vec<Case> {
    let mut cases = calls();
    cases.extend(recursion());
    cases.extend(tables());
    cases.extend(globals());
    cases
}
