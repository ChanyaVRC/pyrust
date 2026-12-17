// Pipeline pass orchestration.

mod driver;

use crate::bytecode::FnCode;

#[cfg(test)]
pub(super) use driver::optimize_fn_code_with_ctx;

/// Optimize a compiled `FnCode` and all nested function prototypes.
/// Applies SSA MIR optimization followed by late-stage bytecode passes.
pub(crate) fn optimize(code: FnCode) -> FnCode {
    driver::optimize_fn_code(code)
}
