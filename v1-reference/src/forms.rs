//! Modules of hand-made records in both stored forms: that of the release `v1-reference`, where a
//! register stands by its number, and that of the rWasm beside it, where it stands by its distance
//! in bytes. The writers share nothing with the encoders of either.

/// An opcode and its three fields, registers by their numbers.
pub type Record = [u16; 4];

/// A module: what its functions can name, and two functions.
#[derive(Clone, Debug)]
pub struct Stage {
    pub metered: bool,
    /// The numbers of i32 params and results of each signature.
    pub signatures: Vec<[u16; 2]>,
    /// The signature of each import.
    pub imports: Vec<u16>,
    pub globals: u32,
    pub tables: u32,
    /// Of elements and of data.
    pub segments: [u32; 2],
    /// Signature, registers and code of each function.
    pub functions: Vec<(u16, u16, Vec<Record>)>,
}

/// Which of the three fields of a record names a place in the frame, by the numbers of the opcodes
/// as the stored form has them. Of an opcode that no instruction has, none.
pub fn places(opcode: u16) -> [bool; 3] {
    match opcode {
        0x01 | 0x81..=0x84 | 0x86 | 0x88 | 0x8b | 0x8c | 0x8e | 0x0a | 0x0c | 0x142 => {
            [true, false, false]
        }
        0x02 | 0x04 | 0x10..=0x15 | 0x40..=0x58 | 0x60..=0x69 | 0x89 | 0x90..=0x98 => {
            [true, true, false]
        }
        0xc0..=0xd8
        | 0x100..=0x10b
        | 0x110..=0x11b
        | 0x120..=0x126
        | 0x130..=0x136
        | 0x140
        | 0x141 => [true, true, false],
        0x03 | 0x05 | 0x20..=0x38 | 0x8a | 0x8d | 0xa0..=0xb8 | 0x143..=0x146 => [true; 3],
        0x148 | 0x14a..=0x14d => [true; 3],
        0x70..=0x79 => [true, false, false],
        // the first field is a signature
        0x0b | 0x0e | 0x0f | 0x87 => [false, true, true],
        _ => [false; 3],
    }
}

/// The two operations of the release that test for the room of helpers, which the form of distances
/// does not have.
pub fn is_of_helpers(opcode: u16) -> bool {
    matches!(opcode, 0x08 | 0x09)
}

fn u32s(bytes: &mut Vec<u8>, words: &[u32]) {
    bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
}

fn u16s(bytes: &mut Vec<u8>, words: &[u16]) {
    bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
}

impl Stage {
    /// What both forms have between the entries and the functions.
    fn write_types(&self, bytes: &mut Vec<u8>) {
        // one entry, function 0
        u32s(bytes, &[1, 0, self.signatures.len() as u32]);
        for signature in &self.signatures {
            u16s(bytes, signature);
            let count: usize = signature.iter().map(|&count| usize::from(count)).sum();
            bytes.resize(bytes.len() + count, 0x7f);
        }
        u32s(bytes, &[self.imports.len() as u32]);
    }

    /// The memory, the globals, the tables and the segments, which both forms write alike.
    fn write_objects(&self, bytes: &mut Vec<u8>) {
        // no pages, a limit of none, no data
        u32s(bytes, &[0, 0, 0]);
        u32s(bytes, &[self.globals]);
        u32s(bytes, &vec![0; self.globals as usize]);
        u32s(bytes, &[self.tables]);
        // each with a limit of nothing and no entries, each segment with nothing
        u32s(bytes, &vec![0; 2 * self.tables as usize]);
        for segments in self.segments {
            u32s(bytes, &[segments]);
            u32s(bytes, &vec![0; 2 * segments as usize]);
        }
    }

    /// The module as the release stores it.
    pub fn in_v1_form(&self) -> Vec<u8> {
        // magic, version, metering, plain, can be instantiated
        let mut bytes = vec![0xef, 0x52, 2, self.metered.into(), 0, 0];
        self.write_types(&mut bytes);
        for &signature in &self.imports {
            u32s(&mut bytes, &[9]);
            u16s(&mut bytes, &[signature]);
            // free, no room, no schedule
            bytes.extend([0; 7]);
        }
        u32s(&mut bytes, &[self.functions.len() as u32]);
        for (signature, registers, code) in &self.functions {
            // no locals, no room, no helpers
            u16s(&mut bytes, &[*signature, 0, *registers, 0, 0, 0]);
            u32s(&mut bytes, &[code.len() as u32]);
            code.iter().for_each(|record| u16s(&mut bytes, record));
        }
        self.write_objects(&mut bytes);
        bytes
    }

    /// The module as the rWasm beside the release stores it.
    ///
    /// # Panics
    ///
    /// If the distance of a register does not fit its field.
    pub fn in_v2_form(&self) -> Vec<u8> {
        let lengths: Vec<_> = self.functions.iter().map(|it| it.2.len() as u32).collect();
        let mut bytes = self.before_the_code(&lengths);
        for (_, _, code) in &self.functions {
            for record in code {
                let mut record = *record;
                let places = places(record[0]);
                for (field, is_place) in record[1..].iter_mut().zip(places) {
                    if is_place {
                        *field = field.checked_mul(4).expect("a register that fits");
                    }
                }
                u16s(&mut bytes, &record);
            }
        }
        // no source
        u32s(&mut bytes, &[0]);
        bytes
    }

    /// The form of [`Self::in_v2_form`] up to the code, with functions of the lengths given.
    pub fn before_the_code(&self, lengths: &[u32]) -> Vec<u8> {
        let mut bytes = vec![0xef, 0x52, 2, self.metered.into(), 0];
        self.write_types(&mut bytes);
        for &signature in &self.imports {
            u32s(&mut bytes, &[9]);
            u16s(&mut bytes, &[signature]);
            bytes.extend([0; 5]);
        }
        u32s(&mut bytes, &[self.functions.len() as u32]);
        for ((signature, registers, _), length) in self.functions.iter().zip(lengths) {
            u16s(&mut bytes, &[*signature, 0, *registers]);
            u32s(&mut bytes, &[*length]);
        }
        self.write_objects(&mut bytes);
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        bytes
    }
}
