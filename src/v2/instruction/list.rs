//! The one list of the instructions, from which all that must agree about them is generated.

/// Lists every instruction family with its members and hands the list to `$callback`.
///
/// Each member carries its record opcodes, its variant names, the name of its operation in
/// [`UnaryOp`], [`UnaryOp64`], [`BinaryOp`] or [`CmpOp`] and what evaluates it: the `UntypedValue`
/// method for i32, the function of `i64_ops` for i64.
///
/// - `unary64`: the types of the source and of the result.
/// - `binary`: the i32 register and immediate forms, the i64 ones, then whether the operation is
///   `pure`, `traps`, or is a `compare`, whose result is an i32 at either width.
/// - `compare`: the register and the immediate form.
/// - `load`, `store`: the short and the long form, the type in memory, the type of the value.
///
/// The instructions of no family are in [`for_each_instruction`], which goes over these too.
macro_rules! for_each_instruction_family {
    ($($callback:ident)::+ $($then:ident)?) => {
        $($callback)::+! {
            $($then)?
            unary {
                0x0010 I32Eqz Eqz i32_eqz,
                0x0011 I32Clz Clz i32_clz,
                0x0012 I32Ctz Ctz i32_ctz,
                0x0013 I32Popcnt Popcnt i32_popcnt,
                0x0014 I32Extend8S Extend8S i32_extend8_s,
                0x0015 I32Extend16S Extend16S i32_extend16_s,
            }
            unary64 {
                0x0090 I64Eqz Eqz eqz i64 i32,
                0x0091 I64Clz Clz clz i64 i64,
                0x0092 I64Ctz Ctz ctz i64 i64,
                0x0093 I64Popcnt Popcnt popcnt i64 i64,
                0x0094 I64Extend8S Extend8S extend8_s i64 i64,
                0x0095 I64Extend16S Extend16S extend16_s i64 i64,
                0x0096 I64Extend32S Extend32S extend32_s i64 i64,
                0x0097 I64ExtendI32S ExtendI32S extend_i32_s i32 i64,
                0x0098 I64ExtendI32U ExtendI32U extend_i32_u i32 i64,
            }
            binary {
                0x0020 0x0040 0x00a0 0x00c0 I32Add I32AddImm I64Add I64AddImm Add i32_add add pure,
                0x0021 0x0041 0x00a1 0x00c1 I32Sub I32SubImm I64Sub I64SubImm Sub i32_sub sub pure,
                0x0022 0x0042 0x00a2 0x00c2 I32Mul I32MulImm I64Mul I64MulImm Mul i32_mul mul pure,
                0x0023 0x0043 0x00a3 0x00c3 I32DivS I32DivSImm I64DivS I64DivSImm DivS i32_div_s div_s traps,
                0x0024 0x0044 0x00a4 0x00c4 I32DivU I32DivUImm I64DivU I64DivUImm DivU i32_div_u div_u traps,
                0x0025 0x0045 0x00a5 0x00c5 I32RemS I32RemSImm I64RemS I64RemSImm RemS i32_rem_s rem_s traps,
                0x0026 0x0046 0x00a6 0x00c6 I32RemU I32RemUImm I64RemU I64RemUImm RemU i32_rem_u rem_u traps,
                0x0027 0x0047 0x00a7 0x00c7 I32And I32AndImm I64And I64AndImm And i32_and and pure,
                0x0028 0x0048 0x00a8 0x00c8 I32Or I32OrImm I64Or I64OrImm Or i32_or or pure,
                0x0029 0x0049 0x00a9 0x00c9 I32Xor I32XorImm I64Xor I64XorImm Xor i32_xor xor pure,
                0x002a 0x004a 0x00aa 0x00ca I32Shl I32ShlImm I64Shl I64ShlImm Shl i32_shl shl pure,
                0x002b 0x004b 0x00ab 0x00cb I32ShrS I32ShrSImm I64ShrS I64ShrSImm ShrS i32_shr_s shr_s pure,
                0x002c 0x004c 0x00ac 0x00cc I32ShrU I32ShrUImm I64ShrU I64ShrUImm ShrU i32_shr_u shr_u pure,
                0x002d 0x004d 0x00ad 0x00cd I32Rotl I32RotlImm I64Rotl I64RotlImm Rotl i32_rotl rotl pure,
                0x002e 0x004e 0x00ae 0x00ce I32Rotr I32RotrImm I64Rotr I64RotrImm Rotr i32_rotr rotr pure,
                0x002f 0x004f 0x00af 0x00cf I32Eq I32EqImm I64Eq I64EqImm Eq i32_eq eq compare,
                0x0030 0x0050 0x00b0 0x00d0 I32Ne I32NeImm I64Ne I64NeImm Ne i32_ne ne compare,
                0x0031 0x0051 0x00b1 0x00d1 I32LtS I32LtSImm I64LtS I64LtSImm LtS i32_lt_s lt_s compare,
                0x0032 0x0052 0x00b2 0x00d2 I32LtU I32LtUImm I64LtU I64LtUImm LtU i32_lt_u lt_u compare,
                0x0033 0x0053 0x00b3 0x00d3 I32GtS I32GtSImm I64GtS I64GtSImm GtS i32_gt_s gt_s compare,
                0x0034 0x0054 0x00b4 0x00d4 I32GtU I32GtUImm I64GtU I64GtUImm GtU i32_gt_u gt_u compare,
                0x0035 0x0055 0x00b5 0x00d5 I32LeS I32LeSImm I64LeS I64LeSImm LeS i32_le_s le_s compare,
                0x0036 0x0056 0x00b6 0x00d6 I32LeU I32LeUImm I64LeU I64LeUImm LeU i32_le_u le_u compare,
                0x0037 0x0057 0x00b7 0x00d7 I32GeS I32GeSImm I64GeS I64GeSImm GeS i32_ge_s ge_s compare,
                0x0038 0x0058 0x00b8 0x00d8 I32GeU I32GeUImm I64GeU I64GeUImm GeU i32_ge_u ge_u compare,
            }
            compare {
                0x0060 0x0070 BrEq BrEqImm Eq i32_eq,
                0x0061 0x0071 BrNe BrNeImm Ne i32_ne,
                0x0062 0x0072 BrLtS BrLtSImm LtS i32_lt_s,
                0x0063 0x0073 BrLtU BrLtUImm LtU i32_lt_u,
                0x0064 0x0074 BrGtS BrGtSImm GtS i32_gt_s,
                0x0065 0x0075 BrGtU BrGtUImm GtU i32_gt_u,
                0x0066 0x0076 BrLeS BrLeSImm LeS i32_le_s,
                0x0067 0x0077 BrLeU BrLeUImm LeU i32_le_u,
                0x0068 0x0078 BrGeS BrGeSImm GeS i32_ge_s,
                0x0069 0x0079 BrGeU BrGeUImm GeU i32_ge_u,
            }
            load {
                0x0100 0x0110 I32Load I32LoadLong i32 i32,
                0x0101 0x0111 I32Load8S I32Load8SLong i8 i32,
                0x0102 0x0112 I32Load8U I32Load8ULong u8 i32,
                0x0103 0x0113 I32Load16S I32Load16SLong i16 i32,
                0x0104 0x0114 I32Load16U I32Load16ULong u16 i32,
                0x0105 0x0115 I64Load I64LoadLong i64 i64,
                0x0106 0x0116 I64Load8S I64Load8SLong i8 i64,
                0x0107 0x0117 I64Load8U I64Load8ULong u8 i64,
                0x0108 0x0118 I64Load16S I64Load16SLong i16 i64,
                0x0109 0x0119 I64Load16U I64Load16ULong u16 i64,
                0x010a 0x011a I64Load32S I64Load32SLong i32 i64,
                0x010b 0x011b I64Load32U I64Load32ULong u32 i64,
            }
            store {
                0x0120 0x0130 I32Store I32StoreLong u32 i32,
                0x0121 0x0131 I32Store8 I32Store8Long u8 i32,
                0x0122 0x0132 I32Store16 I32Store16Long u16 i32,
                0x0123 0x0133 I64Store I64StoreLong u64 i64,
                0x0124 0x0134 I64Store8 I64Store8Long u8 i64,
                0x0125 0x0135 I64Store16 I64Store16Long u16 i64,
                0x0126 0x0136 I64Store32 I64Store32Long u32 i64,
            }
        }
    };
}
pub(crate) use for_each_instruction_family;

/// Lists every instruction with its opcode, its fields in the order a record has them, and the rule
/// of the module check for it, and hands the list to `$callback`.
///
/// Behind the type of a field stands what it is. `R` is a place in the frame: of an `i32`, an
/// `i64` or an `i128`, or the start of a `window`, which can lie at the frame's end; the result of a
/// 64-bit binary operation goes by its kind in [`for_each_instruction_family`]. Every other type is a
/// `number`.
///
/// The instruction enum, the encoder, the table of the module check and the assertion of the layout
/// are all generated from this one list, and the executor from the enum and the families, so they
/// cannot drift apart.
macro_rules! for_each_instruction {
    ($callback:ident) => {
        $crate::v2::instruction::for_each_instruction_family! {
            $crate::v2::instruction::flat_list $callback
        }
    };
}
pub(crate) use for_each_instruction;

macro_rules! flat_list {
    (
        $callback:ident
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        unary64 { $($w_code:literal $w_var:ident $w_op:ident $w_eval:ident $w_src:ident $w_dst:ident,)* }
        binary { $($b_code:literal $bi_code:literal $q_code:literal $qi_code:literal $b_var:ident $bi_var:ident $q_var:ident $qi_var:ident $b_op:ident $b_eval:ident $q_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
        load { $($l_code:literal $ll_code:literal $l_var:ident $ll_var:ident $l_memory:ident $l_value:ident,)* }
        store { $($s_code:literal $sl_code:literal $s_var:ident $sl_var:ident $s_memory:ident $s_value:ident,)* }
    ) => {
        $callback! {
            0x0001 Const { dst: R i32, value: u32 number } One;
            0x0002 Move { dst: R i32, src: R i32 } Two;
            0x0004 Move64 { dst: R i64, src: R i64 } Two;
            $( $u_code $u_var { dst: R i32, src: R i32 } Two; )*
            $( $w_code $w_var { dst: R $w_dst, src: R $w_src } Two; )*
            $(
                $b_code $b_var { dst: R i32, lhs: R i32, rhs: R i32 } Three;
                $bi_code $bi_var { dst: R i32, lhs: R i32, rhs: i16 number } Two;
                $q_code $q_var { dst: R $b_kind, lhs: R i64, rhs: R i64 } Three;
                $qi_code $qi_var { dst: R $b_kind, lhs: R i64, rhs: i16 number } Two;
            )*
            0x0003 Select { dst: R i32, src: R i32, cond: R i32 } Three;
            0x0005 Select64 { dst: R i64, src: R i64, cond: R i32 } Three;
            $(
                $l_code $l_var { dst: R $l_value, base: R i32, offset: u16 number } Two;
                $ll_code $ll_var { dst: R $l_value, base: R i32 } Long;
            )*
            $(
                $s_code $s_var { src: R $s_value, base: R i32, offset: u16 number } Two;
                $sl_code $sl_var { src: R $s_value, base: R i32 } Long;
            )*
            0x0006 Offset { value: u32 number } Offset;
            0x0088 MemorySize { dst: R i32 } One;
            0x0089 MemoryGrow { dst: R i32, delta: R i32 } Two;
            0x008a MemoryCopy { dst: R i32, src: R i32, len: R i32 } Three;
            0x008d MemoryFill { dst: R i32, value: R i32, len: R i32 } Three;
            0x0148 MemoryInit { dst: R i32, src: R i32, len: R i32 } MemoryInit;
            0x0140 TableGet { dst: R i32, index: R i32, table: u16 number } TableEntry;
            0x0141 TableSet { index: R i32, value: R i32, table: u16 number } TableEntry;
            0x0142 TableSize { dst: R i32, table: u16 number } TableSize;
            0x0143 TableGrow { dst: R i32, value: R i32, delta: R i32 } OnTable;
            0x0144 TableFill { dst: R i32, value: R i32, len: R i32 } OnTable;
            0x0145 TableCopy { dst: R i32, src: R i32, len: R i32 } TableCopy;
            0x0146 TableInit { dst: R i32, src: R i32, len: R i32 } TableInit;
            0x0147 ElemDrop { segment: u32 number } ElemDrop;
            0x0149 DataDrop { segment: u32 number } DataDrop;
            0x000d Objects { table: u16 number, source: u32 number } Objects;
            0x014a I64MulWideS { dst: R i128, lhs: R i64, rhs: R i64 } Three;
            0x014b I64MulWideU { dst: R i128, lhs: R i64, rhs: R i64 } Three;
            0x014c I64Add128 { dst: R i128, lhs: R i128, rhs: R i128 } Three;
            0x014d I64Sub128 { dst: R i128, lhs: R i128, rhs: R i128 } Three;
            0x008b GlobalGet { dst: R i32, cell: u32 number } Global;
            0x008c GlobalSet { src: R i32, cell: u32 number } Global;
            0x0080 Br { target: Target number } Jump;
            0x0081 BrEqz { cond: R i32, target: Target number } JumpIf;
            0x0082 BrNez { cond: R i32, target: Target number } JumpIf;
            $(
                $c_code $c_var { lhs: R i32, rhs: R i32, target: u16 number } Compare;
                $ci_code $ci_var { lhs: R i32, rhs: i16 number, target: u16 number } CompareImm;
            )*
            0x0083 BrTable { index: R i32, len: u32 number } BranchTable;
            0x0086 Call { base: R window, func: u32 number } Call;
            0x0087 CallIndirect { sig: u16 number, base: R window, index: R i32 } CallIndirect;
            0x000e CallTable { sig: u16 number, base: R window, index: R i32 } CallTable;
            0x008e CallHost { base: R window, import: u32 number } CallHost;
            0x000a ReturnCall { base: R window, func: u32 number } ReturnCall;
            0x000b ReturnCallIndirect { sig: u16 number, base: R window, index: R i32 } ReturnCallIndirect;
            0x000f ReturnCallTable { sig: u16 number, base: R window, index: R i32 } ReturnCallTable;
            0x000c ReturnCallHost { base: R window, import: u32 number } ReturnCallHost;
            0x0007 Fuel { cost: u32 number } Fuel;
            0x0084 Return { base: R window, count: u16 number } Return;
            0x0085 Trap { code: TrapCode number } Trap;
        }
    };
}
pub(crate) use flat_list;
