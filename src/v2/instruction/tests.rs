use super::*;

macro_rules! check_families {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
        $(
            assert_eq!(
                Instruction::$u_var { dst: 1, src: 2 }.family(),
                Family::Unary { op: UnaryOp::$u_op, dst: 1, src: 2 },
            );
        )*
        $(
            assert_eq!(
                Instruction::$w_var { dst: 1, src: 2 }.family(),
                Family::Unary64 { op: UnaryOp64::$w_op, dst: 1, src: 2 },
            );
        )*
        $(
            assert_eq!(
                Instruction::$q_var { dst: 1, lhs: 2, rhs: 3 }.family(),
                Family::Binary64 { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Reg(3) },
            );
            assert_eq!(
                Instruction::$qi_var { dst: 1, lhs: 2, rhs: -3 }.family(),
                Family::Binary64 { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Imm(-3) },
            );
        )*
        $(
            assert_eq!(
                Instruction::$l_var { dst: 1, base: 2, offset: 3 }.family(),
                Family::Load { op: LoadOp::$l_var, dst: 1, base: 2, offset: MemoryOffset::Short(3) },
            );
            assert_eq!(
                Instruction::$ll_var { dst: 1, base: 2 }.family(),
                Family::Load { op: LoadOp::$l_var, dst: 1, base: 2, offset: MemoryOffset::Long },
            );
        )*
        $(
            assert_eq!(
                Instruction::$s_var { src: 1, base: 2, offset: 3 }.family(),
                Family::Store { op: StoreOp::$s_var, src: 1, base: 2, offset: MemoryOffset::Short(3) },
            );
            assert_eq!(
                Instruction::$sl_var { src: 1, base: 2 }.family(),
                Family::Store { op: StoreOp::$s_var, src: 1, base: 2, offset: MemoryOffset::Long },
            );
        )*
        $(
            assert_eq!(
                Instruction::$b_var { dst: 1, lhs: 2, rhs: 3 }.family(),
                Family::Binary { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Reg(3) },
            );
            assert_eq!(
                Instruction::$bi_var { dst: 1, lhs: 2, rhs: -3 }.family(),
                Family::Binary { op: BinaryOp::$b_op, dst: 1, lhs: 2, rhs: Rhs::Imm(-3) },
            );
        )*
        $(
            assert_eq!(
                Instruction::$c_var { lhs: 1, rhs: 2, target: 3 }.family(),
                Family::BrCmp { op: CmpOp::$c_op, lhs: 1, rhs: Rhs::Reg(2), target: 3 },
            );
            assert_eq!(
                Instruction::$ci_var { lhs: 1, rhs: -2, target: 3 }.family(),
                Family::BrCmp { op: CmpOp::$c_op, lhs: 1, rhs: Rhs::Imm(-2), target: 3 },
            );
        )*
    };
}

#[test]
fn every_instruction_names_its_family_and_operation() {
    for_each_instruction_family!(check_families);
    for (instruction, family) in [
        (
            Instruction::Const { dst: 1, value: 7 },
            Family::Const { dst: 1, value: 7 },
        ),
        (
            Instruction::Move { dst: 1, src: 2 },
            Family::Move { dst: 1, src: 2 },
        ),
        (
            Instruction::Select {
                dst: 1,
                src: 2,
                cond: 3,
            },
            Family::Select {
                dst: 1,
                src: 2,
                cond: 3,
            },
        ),
        (
            Instruction::Move64 { dst: 1, src: 2 },
            Family::Move64 { dst: 1, src: 2 },
        ),
        (
            Instruction::Select64 {
                dst: 1,
                src: 2,
                cond: 3,
            },
            Family::Select64 {
                dst: 1,
                src: 2,
                cond: 3,
            },
        ),
        (
            Instruction::Offset { value: 7 },
            Family::Offset { value: 7 },
        ),
        (
            Instruction::MemorySize { dst: 1 },
            Family::MemorySize { dst: 1 },
        ),
        (
            Instruction::MemoryGrow { dst: 1, delta: 2 },
            Family::MemoryGrow { dst: 1, delta: 2 },
        ),
        (
            Instruction::MemoryCopy {
                dst: 1,
                src: 2,
                len: 3,
            },
            Family::MemoryCopy {
                dst: 1,
                src: 2,
                len: 3,
            },
        ),
        (
            Instruction::MemoryFill {
                dst: 1,
                value: 2,
                len: 3,
            },
            Family::MemoryFill {
                dst: 1,
                value: 2,
                len: 3,
            },
        ),
        (
            Instruction::MemoryInit {
                dst: 1,
                src: 2,
                len: 3,
            },
            Family::MemoryInit {
                dst: 1,
                src: 2,
                len: 3,
            },
        ),
        (
            Instruction::TableGet {
                dst: 1,
                index: 2,
                table: 3,
            },
            Family::TableGet {
                dst: 1,
                index: 2,
                table: 3,
            },
        ),
        (
            Instruction::TableSet {
                index: 1,
                value: 2,
                table: 3,
            },
            Family::TableSet {
                index: 1,
                value: 2,
                table: 3,
            },
        ),
        (
            Instruction::TableSize { dst: 1, table: 2 },
            Family::TableSize { dst: 1, table: 2 },
        ),
        (
            Instruction::TableGrow {
                dst: 1,
                value: 2,
                delta: 3,
            },
            Family::TableGrow {
                dst: 1,
                value: 2,
                delta: 3,
            },
        ),
        (
            Instruction::TableFill {
                dst: 1,
                value: 2,
                len: 3,
            },
            Family::TableFill {
                dst: 1,
                value: 2,
                len: 3,
            },
        ),
        (
            Instruction::TableCopy {
                dst: 1,
                src: 2,
                len: 3,
            },
            Family::TableCopy {
                dst: 1,
                src: 2,
                len: 3,
            },
        ),
        (
            Instruction::TableInit {
                dst: 1,
                src: 2,
                len: 3,
            },
            Family::TableInit {
                dst: 1,
                src: 2,
                len: 3,
            },
        ),
        (
            Instruction::ElemDrop { segment: 1 },
            Family::ElemDrop { segment: 1 },
        ),
        (
            Instruction::DataDrop { segment: 1 },
            Family::DataDrop { segment: 1 },
        ),
        (
            Instruction::Objects {
                table: 1,
                source: 2,
            },
            Family::Objects {
                table: 1,
                source: 2,
            },
        ),
        (
            Instruction::GlobalGet { dst: 1, cell: 2 },
            Family::GlobalGet { dst: 1, cell: 2 },
        ),
        (
            Instruction::GlobalSet { src: 1, cell: 2 },
            Family::GlobalSet { src: 1, cell: 2 },
        ),
        (
            Instruction::Call { func: 1, base: 2 },
            Family::Call { func: 1, base: 2 },
        ),
        (
            Instruction::CallIndirect {
                sig: 1,
                base: 2,
                index: 3,
            },
            Family::CallIndirect {
                sig: 1,
                base: 2,
                index: 3,
            },
        ),
        (
            Instruction::CallTable {
                sig: 1,
                base: 2,
                index: 3,
            },
            Family::CallTable {
                sig: 1,
                base: 2,
                index: 3,
            },
        ),
        (
            Instruction::CallHost { import: 1, base: 2 },
            Family::CallHost { import: 1, base: 2 },
        ),
        (
            Instruction::ReturnCall { func: 1, base: 2 },
            Family::ReturnCall { func: 1, base: 2 },
        ),
        (
            Instruction::ReturnCallIndirect {
                sig: 1,
                base: 2,
                index: 3,
            },
            Family::ReturnCallIndirect {
                sig: 1,
                base: 2,
                index: 3,
            },
        ),
        (
            Instruction::ReturnCallTable {
                sig: 1,
                base: 2,
                index: 3,
            },
            Family::ReturnCallTable {
                sig: 1,
                base: 2,
                index: 3,
            },
        ),
        (
            Instruction::ReturnCallHost { import: 1, base: 2 },
            Family::ReturnCallHost { import: 1, base: 2 },
        ),
        (
            Instruction::HelperRoom { calls: 1, slots: 2 },
            Family::HelperRoom { calls: 1, slots: 2 },
        ),
        (
            Instruction::DivSRoom {
                lhs: 1,
                rhs: 2,
                slots: 3,
            },
            Family::DivSRoom {
                lhs: 1,
                rhs: 2,
                slots: 3,
            },
        ),
        (Instruction::Fuel { cost: 7 }, Family::Fuel { cost: 7 }),
        (Instruction::Br { target: 4 }, Family::Br { target: 4 }),
        (
            Instruction::BrEqz { cond: 1, target: 4 },
            Family::BrEqz { cond: 1, target: 4 },
        ),
        (
            Instruction::BrNez { cond: 1, target: 4 },
            Family::BrNez { cond: 1, target: 4 },
        ),
        (
            Instruction::BrTable { index: 1, len: 3 },
            Family::BrTable { index: 1, len: 3 },
        ),
        (
            Instruction::Return { base: 1, count: 2 },
            Family::Return { base: 1, count: 2 },
        ),
        (
            Instruction::Trap {
                code: TrapCode::UnreachableCodeReached,
            },
            Family::Trap {
                code: TrapCode::UnreachableCodeReached,
            },
        ),
    ] {
        assert_eq!(instruction.family(), family);
    }
    for op in [WideOp::MulS, WideOp::MulU, WideOp::Add, WideOp::Sub] {
        let family = Family::Wide {
            op,
            dst: 1,
            lhs: 5,
            rhs: 9,
        };
        assert_eq!(op.instruction(1, 5, 9).family(), family);
    }
}
