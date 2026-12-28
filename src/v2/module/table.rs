//! What the module check knows of each opcode, generated from the list of instructions.

use crate::v2::instruction::{for_each_instruction, Record, Reg, REGISTER_BYTES};

/// What a field of a record is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Field {
    /// Nothing that the instruction uses.
    Unused,
    /// A number, or half of one.
    Number,
    /// A place in the frame, where a value of this size has to lie in the frame.
    Place(Size),
    /// The place where the window of a call or a return starts. How far it reaches, the rule of the
    /// instruction says.
    Window,
}

/// The bytes of a value in registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum Size {
    I32 = 4,
    I64 = 8,
    I128 = 16,
}

impl Field {
    const fn is_place(self) -> bool {
        match self {
            Self::Unused | Self::Number => false,
            Self::Place(_) | Self::Window => true,
        }
    }

    /// The bits of the field that have to be zero.
    const fn zeros(self) -> u32 {
        match self {
            Self::Unused => 0xffff,
            Self::Number => 0,
            Self::Place(_) | Self::Window => REGISTER_BYTES as u32 - 1,
        }
    }

    const fn reach(self) -> u8 {
        match self {
            Self::Unused | Self::Number | Self::Window => 0,
            Self::Place(size) => size as u8,
        }
    }
}

/// Which rules an instruction has beside those that its fields say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rule {
    /// No instruction has the opcode.
    Unknown,
    // no rule more than of the places, which are as many first fields
    One,
    Two,
    Three,
    /// Two places, and an `Offset` record follows.
    Long,
    Offset,
    Jump,
    JumpIf,
    Compare,
    CompareImm,
    BranchTable,
    Fuel,
    Global,
    Return,
    Trap,
    Call,
    CallHost,
    CallIndirect,
    CallTable,
    ReturnCall,
    ReturnCallHost,
    ReturnCallIndirect,
    ReturnCallTable,
    TableEntry,
    TableSize,
    /// Three places, and an `Objects` record with a table follows.
    OnTable,
    TableCopy,
    TableInit,
    MemoryInit,
    Objects,
    ElemDrop,
    DataDrop,
}

impl Rule {
    /// Whether the record only belongs to the instruction before it, so that nothing jumps there.
    pub(super) fn is_record(self) -> bool {
        matches!(self, Self::Offset | Self::Objects)
    }

    /// Whether an instruction of this rule never goes on behind itself.
    pub(super) fn ends(self) -> bool {
        matches!(
            self,
            Self::Jump
                | Self::Return
                | Self::Trap
                | Self::ReturnCall
                | Self::ReturnCallHost
                | Self::ReturnCallIndirect
                | Self::ReturnCallTable
        )
    }
}

/// The table's entry for an opcode.
#[derive(Debug, Clone, Copy)]
pub(super) struct Entry {
    /// The bits of the two words of a record that have to be zero: of a field that is not used all
    /// of them, of a place those below a whole register.
    pub(super) zeros: Record,
    /// The bytes from the place in each field on that have to lie in the frame.
    pub(super) reach: [u8; 3],
    pub(super) rule: Rule,
    pub(super) fields: [Field; 3],
}

// the check finds an entry by a shift alone
const _: () = assert!(size_of::<Entry>() == 16);

impl Entry {
    const UNKNOWN: Self = Self::new([Field::Number; 3], Rule::Unknown);

    const fn new(fields: [Field; 3], rule: Rule) -> Self {
        let [a, b, c] = fields;
        Self {
            zeros: [a.zeros() << 16, b.zeros() | c.zeros() << 16],
            reach: [a.reach(), b.reach(), c.reach()],
            rule,
            fields,
        }
    }

    /// The entry of the opcode of a record's `first` word.
    #[inline(always)]
    pub(super) fn of(first: u32) -> &'static Self {
        ENTRIES
            .get((first & 0xffff) as usize)
            .unwrap_or(&Self::UNKNOWN)
    }

    /// The first register of a value that does not lie in a frame of `frame` bytes, where the
    /// instruction names one.
    #[cold]
    pub(super) fn outside(&self, fields: [u32; 3], frame: u32) -> Option<Reg> {
        let places = self.fields.iter().zip(fields).zip(self.reach);
        places
            .filter(|((field, _), _)| field.is_place())
            .find(|((_, place), reach)| place + u32::from(*reach) > frame)
            // a field has 16 bits
            .map(|((_, place), _)| place as u16 / REGISTER_BYTES)
    }

    /// The distance in a place field of `fields` that lies between two registers, if one does.
    #[cold]
    pub(super) fn unaligned(&self, fields: [u32; 3]) -> Option<u16> {
        self.fields
            .iter()
            .zip(fields)
            .find(|(field, value)| field.is_place() && value & field.zeros() != 0)
            .map(|(_, value)| value as u16)
    }
}

/// One more than the largest opcode; a larger one in the list fails the build.
const OPCODES: usize = 0x14e;

/// What a field of this type and kind is.
macro_rules! field {
    (R i32) => {
        Field::Place(Size::I32)
    };
    (R i64) => {
        Field::Place(Size::I64)
    };
    (R i128) => {
        Field::Place(Size::I128)
    };
    (R window) => {
        Field::Window
    };
    // the result of a 64-bit binary operation, by its kind
    (R pure) => {
        Field::Place(Size::I64)
    };
    (R traps) => {
        Field::Place(Size::I64)
    };
    (R compare) => {
        Field::Place(Size::I32)
    };
    ($number:ident number) => {
        Field::Number
    };
}

/// The three fields of a record; a 32-bit number is the last two.
macro_rules! record {
    (u32 number) => {
        [Field::Unused, Field::Number, Field::Number]
    };
    (Target number) => {
        [Field::Unused, Field::Number, Field::Number]
    };
    ($a:ident $a_kind:ident) => {
        [field!($a $a_kind), Field::Unused, Field::Unused]
    };
    ($a:ident $a_kind:ident, u32 number) => {
        [field!($a $a_kind), Field::Number, Field::Number]
    };
    ($a:ident $a_kind:ident, Target number) => {
        [field!($a $a_kind), Field::Number, Field::Number]
    };
    ($a:ident $a_kind:ident, $b:ident $b_kind:ident) => {
        [field!($a $a_kind), field!($b $b_kind), Field::Unused]
    };
    ($a:ident $a_kind:ident, $b:ident $b_kind:ident, $c:ident $c_kind:ident) => {
        [field!($a $a_kind), field!($b $b_kind), field!($c $c_kind)]
    };
}

macro_rules! entries {
    ($( $code:literal $var:ident { $($field:ident: $ty:ident $kind:ident),* } $rule:ident; )*) => {{
        let mut entries = [Entry::UNKNOWN; OPCODES];
        $( entries[$code] = Entry::new(record!($($ty $kind),*), Rule::$rule); )*
        entries
    }};
}

pub(super) static ENTRIES: [Entry; OPCODES] = for_each_instruction!(entries);
