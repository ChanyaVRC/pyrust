use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::BinaryOp;
use crate::bytecode::{
    CallInlineBinOpDesc, DescIdx, DictMergeKwCallDesc, FnCode, FnProto, Insn, InsnDesc,
    IntRangeExactGuard, ListExtendCallDesc, MAX_FRAME_REGS, MatchExceptStarDesc, NO_ASSERT_MSG,
    Reg, SetItemKwCallDesc, push_desc,
};
#[cfg(test)]
use crate::bytecode::{NO_ARGS_SPLAT, NO_METACLASS};
use crate::value::{Value, ValueKind, i64_range_native_cursor_safe, range_len};

/// Optimize a compiled `FnCode` and all nested function prototypes.
/// Applies a sequence of peephole passes over each instruction list.
pub fn optimize(code: FnCode) -> FnCode {
    optimize_fn_code(code)
}

// Pipeline pass orchestration.

include!("pipeline/driver.rs");
