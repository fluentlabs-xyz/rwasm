//! The form in which the VM of a proved program runs a module, and what a module has to be for it.
//!
//! The loop checks every access to the stack, the memory, the tables and the sections, but not where
//! the next operation lies ([`InstructionPtr`](crate::InstructionPtr)). That is checked here, once for
//! all operations. So a module may come from any compiler: what it does is up to it, but the loop never
//! leaves its code.
use super::snippets::Snippet;
use crate::{InstructionSet, Opcode, RwasmModule, RwasmModuleInner};
use alloc::{collections::BTreeMap, vec::Vec};

/// `module` as it is run, with each call of a 64-bit helper and each common run as one operation. None
/// where a jump or a call leads out of its code.
///
/// The functions that a table names are not looked at, for a module can put any number there while it
/// runs: the VM looks at each when it is called.
pub fn made_ready(module: RwasmModule) -> Option<RwasmModule> {
    let mut module = RwasmModuleInner::from(module);
    let code = &mut module.code_section.instr;
    if !stays_inside(code) {
        return None;
    }
    let helpers = Helpers::new();
    let mut called = BTreeMap::new();
    for at in 0..code.len() {
        if let Opcode::CallInternal(function) = code[at] {
            // The body of a helper holds no call that is replaced, so it is still whole here.
            let helper = called
                .entry(function)
                .or_insert_with(|| helpers.at(code, function));
            if let Some(helper) = helper {
                code[at] = helper.direct(function);
            }
        }
    }
    // The code of a compiler ends in a jump, a call without a return or a charge that nothing reaches.
    // Most modules have a helper last, and then nothing has to be moved for one more operation.
    if !matches!(code.last(), Some(Opcode::Return)) {
        code.push(Opcode::EndOfCode);
    }
    #[cfg(not(feature = "memory-pool"))]
    super::fuse::fuse(code);
    Some(module.into())
}

/// Whether each jump and call of `code` leads to an operation of it, and the word that names the table
/// of an operation is there.
fn stays_inside(code: &[Opcode]) -> bool {
    code.iter().enumerate().all(|(at, operation)| {
        let place = match *operation {
            Opcode::Br(offset) | Opcode::BrIfEqz(offset) | Opcode::BrIfNez(offset) => {
                at.checked_add_signed(offset.to_i32() as isize)
            }
            // the place of its last target; without one it is a trap
            Opcode::BrTable(targets) => (targets as usize)
                .checked_mul(2)
                .and_then(|length| at.checked_add(length.saturating_sub(1))),
            Opcode::CallInternal(function) | Opcode::ReturnCallInternal(function) => {
                Some(function as usize)
            }
            Opcode::CallIndirect(_) | Opcode::ReturnCallIndirect(_) | Opcode::TableInit(_) => {
                Some(at + 1)
            }
            _ => return true,
        };
        place.is_some_and(|place| place < code.len())
    })
}

/// The functions that the compiler calls for 64-bit operators, as they stand in a module.
struct Helpers(Vec<(Snippet, InstructionSet)>);

impl Helpers {
    fn new() -> Self {
        let body = |snippet: Snippet| {
            let mut body = InstructionSet::default();
            body.op_stack_check(snippet.max_stack_height());
            snippet.emit(&mut body);
            body.op_return();
            (snippet, body)
        };
        Self(Snippet::ALL.into_iter().map(body).collect())
    }

    /// The operator that the function at `start` computes: operation for operation it is the helper of
    /// that operator, whoever wrote it.
    fn at(&self, code: &[Opcode], start: u32) -> Option<Snippet> {
        // of a function that users write the first operation is another one
        let Some(Opcode::StackCheck(_)) = code.get(start as usize) else {
            return None;
        };
        let operators = self.0.iter().map(|(snippet, _)| *snippet);
        operators
            .filter(|snippet| *snippet != Snippet::UDivMod64)
            .find(|snippet| self.is(*snippet, code, start))
    }

    fn is(&self, snippet: Snippet, code: &[Opcode], start: u32) -> bool {
        let (_, body) = &self.0[snippet as usize];
        let own = code.get(start as usize..).unwrap_or_default();
        own.len() >= body.len()
            && own.iter().zip(body.iter()).all(|pair| match pair {
                // the core of the divisions, the only function that a helper calls
                (Opcode::CallInternal(core), Opcode::CallInternal(_)) => {
                    self.is(Snippet::UDivMod64, code, *core)
                }
                (own, helper) => own == helper,
            })
    }
}

#[cfg(test)]
mod tests;
