//! Linear memory: every load and store at its bounds, `memory.size`, `memory.grow`,
//! `memory.copy` and `memory.fill`, and data segments.

use super::{case, Case};
use crate::v2::testgen::{LOADS, STORES};
use alloc::{format, string::String, vec, vec::Vec};

/// Offsets with a short and a long form, at the bound between them.
const OFFSETS: [i32; 4] = [0, 12, 65535, 65536];

const SIZE: i32 = 2 * 65536;

/// Bases that put an access of `bytes` bytes at the last valid address, one past it, on and off
/// its alignment, and where base plus offset passes 2^32.
fn bases(offset: i32, bytes: i32) -> [i32; 6] {
    let last = SIZE - bytes - offset;
    [
        last,
        last + 1,
        SIZE - 16 - offset,
        SIZE - 15 - offset,
        -1,
        -16,
    ]
}

fn accesses() -> Vec<Case> {
    // sixteen bytes with every sign at the end of the second page
    let data = r#"(memory 2) (data (i32.const 131056) "\80\7f\ff\80\01\82\03\84\f5\06\87\78\89\0a\9b\8c")"#;
    let mut cases = Vec::new();
    for (op, bytes) in LOADS {
        // both halves of an i64 reach the result
        let fold = if op.starts_with("i64") {
            "local.tee 1 i32.wrap_i64 local.get 1 i64.const 32 i64.shr_u i32.wrap_i64 \
             i32.const 31 i32.mul i32.add"
        } else {
            ""
        };
        for offset in OFFSETS {
            cases.push(Case {
                name: format!("{op} offset={offset}"),
                wat: format!(
                    "(module {data} (func (export \"main\") (param i32) (result i32) (local i64) \
                     local.get 0 {op} offset={offset} {fold}))"
                ),
                inputs: bases(offset, bytes).map(|base| vec![base]).to_vec(),
            });
        }
    }
    for (op, bytes) in STORES {
        let value = if op.starts_with("i64") {
            "local.get 1 i64.extend_i32_s i64.const 0x1020304050607 i64.mul"
        } else {
            "local.get 1"
        };
        for offset in OFFSETS {
            cases.push(Case {
                name: format!("{op} offset={offset}"),
                wat: format!(
                    "(module {data} (func (export \"main\") (param i32 i32) (result i32) \
                     local.get 0 {value} {op} offset={offset} \
                     i32.const 131056 i32.load i32.const 131060 i32.load i32.xor \
                     i32.const 131064 i32.load i32.const 131068 i32.load i32.add i32.sub))"
                ),
                inputs: bases(offset, bytes)
                    .map(|base| vec![base, 0x1234_5678])
                    .to_vec(),
            });
        }
    }
    cases
}

fn programs() -> Vec<Case> {
    let copies: Vec<Vec<i32>> = vec![
        vec![4, 0, 12],
        vec![0, 4, 12],
        vec![0, 0, 16],
        vec![65528, 0, 8],
        vec![65529, 0, 8],
        vec![0, 65529, 8],
        vec![65536, 65536, 0],
        vec![65537, 0, 0],
        vec![0, 65537, 0],
        vec![0, 8, -1],
        vec![-4, 0, 8],
        vec![0, -4, 8],
    ];
    let mut cases = vec![
        case(
            "an effective address past 2^32 traps instead of wrapping",
            r#"(module (memory 1) (data (i32.const 0) "\01\02\03\04\05\06\07\08\09\0a\0b\0c\0d\0e\0f\10\11\12\13\14")
              (func (export "main") (param i32 i32) (result i32)
                local.get 1 if (result i32)
                  local.get 0 i32.load offset=0x20
                else
                  local.get 0 i32.load offset=0xfffffff0
                end))"#,
            &[&[-16, 1], &[32, 0], &[0, 0], &[0, 1]],
        ),
        case(
            "loads and stores at constant addresses, of constants and of loaded values",
            r#"(module (memory 1) (data (i32.const 16) "abcdefghijklmnop")
              (func (export "main") (param i32) (result i32) (local i32 i64 i32)
                i32.const 77 local.set 3
                i32.const 16 i64.load local.set 2
                i32.const 24 i32.load offset=65500 local.set 1
                i32.const 32 i32.const 16 i32.load i32.store
                i32.const 40 i64.const 0x1122334455667788 i64.store
                i32.const 0 i32.const 9 i32.store offset=65520
                local.get 0 local.get 2 i64.store offset=48
                local.get 0 i32.const 1 i32.add local.tee 0 i32.load offset=48
                local.get 1 i32.add local.get 3 i32.xor
                i32.const 40 i32.load i32.sub))"#,
            &[&[0], &[3], &[65536]],
        ),
        case(
            "a long load set into a local, the next local read after",
            r#"(module (memory 2) (data (i32.const 65540) "\11\22\33\44\55\66\77\88")
              (func (export "main") (param i32) (result i32) (local i64 i32 i32)
                i32.const 5 local.set 2 i32.const 6 local.set 3
                local.get 0 i64.load offset=65540 local.set 1
                local.get 0 i32.load offset=65544 local.set 2
                local.get 0 i32.load16_u offset=65541 local.tee 2
                local.get 3 i32.mul
                local.get 1 i64.const 24 i64.shr_u i32.wrap_i64 i32.add
                local.get 2 i32.sub))"#,
            &[&[0], &[1], &[-1]],
        ),
        case(
            "memory.grow within and past a declared maximum, new pages zero",
            r#"(module (memory 1 3) (data (i32.const 65532) "\ff\ff\ff\ff")
              (func (export "main") (param i32) (result i32) (local i32)
                local.get 0 memory.grow local.set 1
                memory.size i32.const 65536 i32.mul i32.const 4 i32.sub i32.load
                memory.size i32.const 65536 i32.mul i32.const 4 i32.sub i32.const 7 i32.store
                i32.const 100 i32.mul
                local.get 1 i32.const 10 i32.mul i32.add
                memory.size i32.add))"#,
            &[
                &[0],
                &[1],
                &[-1],
                &[i32::MIN],
                &[2],
                &[1],
                &[1],
                &[0],
                &[65536],
            ],
        ),
        case(
            "memory.grow of a constant, dropped or left on the stack",
            r#"(module (memory 0 2)
              (func (export "main") (result i32)
                memory.size i32.const 1 memory.grow memory.size i32.const 1 memory.grow drop
                memory.size i32.const 16 i32.shl i32.add i32.const 16 i32.shl i32.add i32.add))"#,
            &[&[], &[]],
        ),
        case(
            "data segments in order, overlapping, empty, and at a computed offset",
            r#"(module (memory 1)
              (data (i32.const 4) "aaaaaaaa") (data (i32.const 8) "bb") (data (i32.const 65536) "")
              (data (offset (i32.add (i32.const 6) (i32.mul (i32.const 2) (i32.const 2)))) "c")
              (func (export "main") (param i32) (result i32) local.get 0 i32.load))"#,
            &[&[4], &[8], &[12], &[65532]],
        ),
        Case {
            name: "memory.copy overlapping both ways, empty, and out of bounds".into(),
            wat: bulk_program("local.get 0 local.get 1 local.get 2 memory.copy"),
            inputs: copies,
        },
    ];
    cases.push(Case {
        name: "memory.copy of a constant length between computed addresses".into(),
        wat: bulk_program("local.get 0 i32.const 1 i32.add local.get 1 i32.const 9 memory.copy"),
        inputs: vec![
            vec![2, 0, 0],
            vec![0, 3, 0],
            vec![65526, 0, 0],
            vec![65527, 0, 0],
        ],
    });
    cases.push(Case {
        name: "memory.fill of words and bytes, empty, up to the end and out of bounds".into(),
        wat: bulk_program("local.get 0 local.get 1 local.get 2 memory.fill"),
        inputs: vec![
            vec![4, 0xab, 8],
            vec![1, 0, 6],
            vec![3, 0x1ff, 9],
            vec![0, -256, 2],
            vec![0, 1, 0],
            vec![65520, 7, 16],
            vec![65521, 8, 16],
            vec![65535, 9, 1],
            vec![65536, 1, 0],
            vec![65537, 1, 0],
            vec![65536, 1, 1],
            vec![-1, 1, 0],
            vec![-4, 1, 8],
            vec![0, 1, -1],
            vec![0, 2, 65536],
            vec![0, 3, 65537],
        ],
    });
    cases.push(Case {
        name: "memory.fill of a wrapped i64, constants and a computed length".into(),
        wat: bulk_program(
            "i32.const 5 local.get 0 i64.extend_i32_u i64.const 0x1234567 i64.mul i32.wrap_i64 \
             local.get 1 i32.const 1 i32.add memory.fill",
        ),
        inputs: vec![vec![3, 1, 0], vec![-1, 7, 0], vec![1, -2, 0]],
    });
    cases
}

/// Sixteen distinct bytes at address 0, the bulk operation `bulk`, a mix of the first 16 bytes.
fn bulk_program(bulk: &str) -> String {
    format!(
        r#"(module (memory 1) (data (i32.const 0) "0123456789abcdef")
          (func (export "main") (param i32 i32 i32) (result i32)
            {bulk}
            i32.const 0 i64.load i64.const 0x9e3779b97f4a7c15 i64.mul
            i32.const 0 i64.load offset=8 i64.xor
            i64.const 0x9e3779b97f4a7c15 i64.mul i64.const 32 i64.shr_u i32.wrap_i64))"#
    )
}

pub(super) fn cases() -> Vec<Case> {
    let mut cases = accesses();
    cases.extend(programs());
    cases
}
