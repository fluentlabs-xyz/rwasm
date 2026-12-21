#[cfg(test)]
mod tests;

use crate::{
    v2::{instruction::for_each_instruction_family, Error, Instruction, Module},
    UntypedValue,
};
use alloc::vec::Vec;

/// Runs the entry function of v2 modules, reusing one register buffer across runs.
#[derive(Debug, Default)]
pub struct Executor {
    registers: Vec<UntypedValue>,
}

macro_rules! binary_result {
    (pure, $value:expr) => {
        $value
    };
    (traps, $value:expr) => {
        $value.map_err(Error::Trap)?
    };
}

macro_rules! define_run {
    (
        unary { $($u_code:literal $u_var:ident $u_op:ident $u_eval:ident,)* }
        binary { $($b_code:literal $bi_code:literal $b_var:ident $bi_var:ident $b_op:ident $b_eval:ident $b_kind:ident,)* }
        compare { $($c_code:literal $ci_code:literal $c_var:ident $ci_var:ident $c_op:ident $c_eval:ident,)* }
    ) => {
        /// Interprets `code` over `registers` until a `Return` or a trap; a `Return` leaves the
        /// index of its first result register and the count.
        ///
        /// # Safety
        ///
        /// `code` and `registers` are a function of a [`Module`] and a buffer of exactly its
        /// `registers()` size: the module check then bounds every register operand, target,
        /// `BrTable` record and the end of the code.
        unsafe fn run(code: &[Instruction], registers: &mut [UntypedValue]) -> Result<(usize, usize), Error> {
            let code = code.as_ptr();
            let regs = registers.as_mut_ptr();
            // SAFETY (for every use below): the module check bounds register operands by the
            // frame size the buffer has, targets and `BrTable` records by the code length, and
            // ends the code with a `Br`, `Return` or `Trap`, so the fetch never runs past it.
            macro_rules! get {
                ($reg:expr) => {
                    *regs.add($reg as usize)
                };
            }
            macro_rules! set {
                ($reg:expr, $value:expr) => {{
                    let value = $value;
                    *regs.add($reg as usize) = value;
                }};
            }
            let mut pc = 0usize;
            loop {
                match *code.add(pc) {
                    Instruction::Const { dst, value } => set!(dst, UntypedValue::from_bits(value)),
                    Instruction::Move { dst, src } => set!(dst, get!(src)),
                    $( Instruction::$u_var { dst, src } => set!(dst, get!(src).$u_eval()), )*
                    $(
                        Instruction::$b_var { dst, lhs, rhs } => {
                            set!(dst, binary_result!($b_kind, get!(lhs).$b_eval(get!(rhs))))
                        }
                        Instruction::$bi_var { dst, lhs, rhs } => {
                            set!(dst, binary_result!($b_kind, get!(lhs).$b_eval(UntypedValue::from(rhs as i32))))
                        }
                    )*
                    Instruction::Select { dst, src, cond } => {
                        if get!(cond).to_bits() == 0 {
                            set!(dst, get!(src));
                        }
                    }
                    Instruction::Br { target } => {
                        pc = target as usize;
                        continue;
                    }
                    Instruction::BrEqz { cond, target } => {
                        if get!(cond).to_bits() == 0 {
                            pc = target as usize;
                            continue;
                        }
                    }
                    Instruction::BrNez { cond, target } => {
                        if get!(cond).to_bits() != 0 {
                            pc = target as usize;
                            continue;
                        }
                    }
                    $(
                        Instruction::$c_var { lhs, rhs, target } => {
                            if get!(lhs).$c_eval(get!(rhs)).to_bits() != 0 {
                                pc = target as usize;
                                continue;
                            }
                        }
                        Instruction::$ci_var { lhs, rhs, target } => {
                            if get!(lhs).$c_eval(UntypedValue::from(rhs as i32)).to_bits() != 0 {
                                pc = target as usize;
                                continue;
                            }
                        }
                    )*
                    Instruction::BrTable { index, len } => {
                        let last = len as usize - 1;
                        pc += 1 + (get!(index).to_bits() as usize).min(last);
                        continue;
                    }
                    Instruction::Return { base, count } => return Ok((base as usize, count as usize)),
                    Instruction::Trap { code } => return Err(Error::Trap(code)),
                }
                pc += 1;
            }
        }
    };
}

for_each_instruction_family!(define_run);

impl Executor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs the entry function of `module` on `params` and writes its results into `results`.
    ///
    /// Every register but the params starts at zero on every run.
    ///
    /// # Errors
    ///
    /// [`Error::ParamCount`] or [`Error::ResultCount`] when the slices do not match the entry
    /// function's signature, checked before anything runs; [`Error::Trap`] when execution traps.
    pub fn execute(
        &mut self,
        module: &Module,
        params: &[UntypedValue],
        results: &mut [UntypedValue],
    ) -> Result<(), Error> {
        let function = module.entry_function();
        if params.len() != function.params() as usize {
            return Err(Error::ParamCount {
                expected: function.params(),
                given: params.len(),
            });
        }
        if results.len() != function.results() as usize {
            return Err(Error::ResultCount {
                expected: function.results(),
                given: results.len(),
            });
        }
        self.registers.clear();
        self.registers
            .resize(function.registers() as usize, UntypedValue::default());
        self.registers[..params.len()].copy_from_slice(params);
        // SAFETY: `function` belongs to a `Module`, which has passed the module check, and the
        // buffer was just sized to its `registers()`.
        let (base, count) = unsafe { run(function.code(), &mut self.registers) }?;
        results.copy_from_slice(&self.registers[base..base + count]);
        Ok(())
    }
}
