//! What decides how much fuel a program consumes and where it runs out: each point where paths
//! part or meet, the ends of a path, and the operations that pay for their size.

use super::{case, Case};
use crate::v2::testgen::host::module;
use alloc::vec::Vec;

pub const EXPENSIVE_GROWS: &str = r#"(module (memory 1 2)
  (func (export "main") (param i32) (result i32)
    loop
      i32.const 0x8000ffff memory.grow drop
      local.get 0 i32.const 1 i32.sub local.tee 0 br_if 0
    end
    memory.size))"#;

/// The fuel of one `memory.grow` of [`EXPENSIVE_GROWS`], beside its operator's.
pub const GROW_FUEL: u64 = 0xffff << 10;

pub(super) fn cases() -> Vec<Case> {
    alloc::vec![
        case(
            "code after every kind of block, some of it free",
            r#"(module (memory 1) (global $g (mut i64) (i64.const 1))
              (func $free (param i64 i32) (result i64) (local f32 f64 i32)
                nop local.get 0 drop local.get 0)
              (func $nothing)
              (func (export "main") (param i32 i32) (result i32) (local i64 f64)
                block nop end
                block local.get 0 br_if 0 end
                block local.get 0 br_if 0 i32.const 8 i32.const 1 i32.store end
                block block end i32.const 12 i32.const 2 i32.store end
                local.get 0 if else end
                local.get 0 if nop else i32.const 16 i32.const 3 i32.store end
                local.get 0 if (result i32) i32.const 1 else i32.const 2 end
                if (result i64)
                  global.get $g local.get 1 call $free
                else
                  i64.const 5
                end
                global.set $g
                loop
                  loop
                    local.get 1 i32.const 1 i32.sub local.tee 1 i32.const 0 i32.gt_s br_if 0
                  end
                  local.get 0 i32.const 1 i32.sub local.tee 0 i32.const 0 i32.gt_s br_if 0
                end
                loop end
                call $nothing
                block block block local.get 0 br_table 0 1 2 end nop end call $nothing end
                loop (result i32) local.get 0 local.get 1 i32.lt_s end
                if i32.const 20 i32.const 4 i32.store end
                loop (result i32) local.get 0 i32.const 3 i32.add end local.set 1
                global.get $g i32.wrap_i64 local.get 1 i32.add))"#,
            &[&[0, 0], &[1, 3], &[3, 1], &[-1, -1]],
        ),
        case(
            "a branch that carries values out of the stack, and the code behind it",
            r#"(module (func (export "main") (param i32 i32) (result i32)
                block (result i32)
                  i32.const 11 local.get 1 local.get 0 br_if 0
                  i32.add local.get 0 i32.eqz br_if 1
                  drop i32.const 3
                end
                i32.const 7 i32.mul))"#,
            &[&[0, 0], &[0, 5], &[1, 5]],
        ),
        case(
            "dead code after every end of a path",
            r#"(module (memory 1) (func $f (param i32) (result i32)
                local.get 0 if local.get 0 return i32.const 1 drop end
                block br 0 i32.const 2 drop block end i32.const 3 drop end
                block block local.get 0 br_table 0 1 i32.const 4 drop end end
                block loop br 1 loop i32.const 5 drop end end end
                block (result i32) i32.const 6 br 0 if (result i32) i32.const 7 else i32.const 8 end end)
              (func (export "main") (param i32) (result i32)
                local.get 0 call $f
                local.get 0 i32.const 2 i32.eq if
                  i32.const 0 local.get 0 i32.store
                  unreachable
                  i32.const 4 local.get 0 i32.store
                end))"#,
            &[&[0], &[1], &[2]],
        ),
        case(
            "a load past the declared maximum ends its path",
            r#"(module (memory 1 2) (func (export "main") (param i32) (result i32)
                local.get 0 if
                  i32.const 0 i32.const 1 i32.store
                  local.get 0 i32.load offset=131069
                  i32.const 1 i32.add i32.const 2 i32.mul drop
                end
                i32.const 0 i32.load offset=65532))"#,
            &[&[0], &[1]],
        ),
        case(
            "a store past the declared maximum ends its path",
            r#"(module (memory 1 1) (func (export "main") (param i32) (result i32)
                local.get 0 if
                  local.get 0 i64.const 3 i64.store offset=65529
                  local.get 0 i64.const 3 i64.store offset=65528
                end
                i32.const 9))"#,
            &[&[0], &[1], &[-1]],
        ),
        case(
            "an access past 4 GiB ends its path where no maximum is declared",
            r#"(module (memory 1) (func (export "main") (param i32) (result i32)
                block
                  block block local.get 0 br_table 0 1 2 end
                    local.get 0 i32.load8_u offset=0xffffffff return end
                  local.get 0 i32.load16_u offset=0xffffffff
                  i32.const 5 i32.add return
                end
                i32.const 9))"#,
            &[&[0], &[1], &[2]],
        ),
        case(
            "an access between the page limit and the declared maximum",
            r#"(module (memory 1 60000) (func (export "main") (param i32) (result i32)
                local.get 0 if local.get 0 i32.load offset=0xe0000000 drop end
                i32.const 9))"#,
            &[&[0], &[1]],
        ),
        case(
            "memory.grow that fails before it is charged, after it, and not at all",
            r#"(module (memory 1 3) (func (export "main") (param i32) (result i32)
                local.get 0 memory.grow memory.size i32.const 16 i32.shl i32.add))"#,
            &[
                &[0],
                &[1],
                &[2],
                &[3],
                &[0x7fff_fffe],
                &[0x7fff_ffff],
                &[i32::MIN],
                &[0x8000_ffffu32 as i32],
                &[-1],
                &[-2],
            ],
        ),
        case(
            "copies and fills around 64 bytes and where the rounding wraps",
            r#"(module (memory 2) (func (export "main") (param i32) (result i32)
                i32.const 0 i32.const 7 local.get 0 memory.fill
                i32.const 1 i32.const 0 local.get 0 memory.copy
                i32.const 200 i32.const 0 local.get 0 memory.copy
                local.get 0 i32.load8_u offset=1))"#,
            &[
                &[0],
                &[1],
                &[63],
                &[64],
                &[65],
                &[128],
                &[131072],
                &[131073],
                &[-1],
                &[-62],
                &[-63],
                &[-64],
            ],
        ),
        case(
            "bulk operations that trap leave what ran before them",
            r#"(module (memory 1) (global $g (mut i32) (i32.const 0))
              (func (export "main") (param i32 i32) (result i32)
                local.get 0 global.set $g
                i32.const 4 local.get 0 i32.store
                local.get 0 i32.const 9 local.get 1 memory.fill
                local.get 1 global.set $g
                i32.const 0 local.get 0 local.get 1 memory.copy
                global.get $g))"#,
            &[&[0, 100], &[65500, 36], &[65500, 37], &[1, 0]],
        ),
        Case {
            name: "charges as large as a memory".into(),
            wat: EXPENSIVE_GROWS.into(),
            inputs: alloc::vec![alloc::vec![1], alloc::vec![33]],
        },
    ]
}

pub(super) fn host_cases() -> Vec<Case> {
    let hosted = |name: &str, body: &str, inputs: &[&[i32]]| case(name, &module(body), inputs);
    alloc::vec![
        hosted(
            "a linear schedule around a word, at its largest param and above",
            r#"(memory 1) (func (export "main") (param i32) (result i32)
                 i32.const 0 local.get 0 call $host_hash)"#,
            &[
                &[0],
                &[1],
                &[32],
                &[33],
                &[65536],
                &[1 << 27],
                &[(1 << 27) + 1],
                &[-1],
            ],
        ),
        hosted(
            "a quadratic schedule around a word, at its largest param and above",
            r#"(memory 1) (func (export "main") (param i32) (result i32)
                 i32.const 0 i64.const 0x0102030405060708 local.get 0 call $host_write
                 i32.const 0 i32.load)"#,
            &[
                &[0],
                &[31],
                &[32],
                &[33],
                &[1000],
                &[1_310_720],
                &[1_310_721],
                &[-1],
            ],
        ),
        hosted(
            "a schedule that depends on a param between two wide ones",
            r#"(func (export "main") (param i32) (result i32)
                 i64.const -1 local.get 0 i64.const 5 call $host_mix i32.wrap_i64)"#,
            &[&[0], &[64], &[65], &[(1 << 27) + 1]],
        ),
        hosted(
            "the host reads, consumes and replaces the fuel",
            r#"(func (export "main") (param i32) (result i32)
                 call $host_fuel
                 local.get 0 i64.extend_i32_s call $host_burn
                 call $host_fuel i64.sub
                 i64.const 1000 call $host_refuel
                 local.get 0 i64.extend_i32_s call $host_burn
                 call $host_fuel i64.const 1000 i64.mul i64.add i32.wrap_i64)"#,
            &[&[0], &[1], &[400], &[2000], &[-1]],
        ),
    ]
}
