/// Whether [`Compiler::compile_jump_if`] lowers `expr` to more than one
/// conditional jump (a boolean operator, chained comparison or conditional
/// expression, possibly under `not`).
fn jump_if_tests_more_than_once(expr: &Expr) -> bool {
    match expr {
        Expr::Unary {
            op: UnaryOp::Not,
            expr: operand,
            ..
        } => jump_if_tests_more_than_once(operand),
        Expr::Binary {
            op: BinaryOp::And | BinaryOp::Or,
            ..
        }
        | Expr::Ternary { .. } => true,
        Expr::Compare { ops, .. } => ops.len() > 1,
        _ => false,
    }
}

impl Compiler {
    /// Compile `expr` for its truth value only, branching instead of
    /// materializing a result (CPython's `compiler_jump_if`, #3730).
    ///
    /// Every emitted jump that is taken when the truth of `expr` equals
    /// `jump_when` is pushed onto `patches` for the caller to point at its
    /// target; control falls through when the truth is `!jump_when`.
    ///
    /// - `a and b` / `a or b` lower to one conditional jump per operand.  An
    ///   operand whose truth decides the opposite outcome jumps to a local
    ///   fall-through label instead, so no merged value register is written
    ///   and each operand's `__bool__` runs exactly once.
    /// - `not e` flips `jump_when`.
    /// - Chained comparisons test each link once (`a < b < c` never re-tests
    ///   the first link's result through a merged register).
    /// - `x if c else y` branches on `c` and then on the chosen arm.
    /// - Every other expression is a leaf: `compile_expr` followed by
    ///   `JumpIfFalse`/`JumpIfTrue`, which the optimizer fuses with a preceding
    ///   comparison into `CmpJump*`.
    ///
    /// Evaluation order, the operands evaluated, and the truth tests performed
    /// are exactly CPython's.  A walrus binding in an operand that may be
    /// skipped is not treated as definitely bound afterwards.
    fn compile_jump_if(&mut self, expr: &Expr, jump_when: bool, patches: &mut Vec<usize>) {
        if self.failed {
            return;
        }
        match expr {
            Expr::Unary {
                op: UnaryOp::Not,
                expr: operand,
                ..
            } => self.compile_jump_if(operand, !jump_when, patches),
            Expr::Binary {
                left,
                op: op @ (BinaryOp::And | BinaryOp::Or),
                right,
                ..
            } => {
                // The truth value of `left` that short-circuits the operator.
                let short_when = matches!(op, BinaryOp::Or);
                if short_when == jump_when {
                    // `left` deciding the operator also decides this jump.
                    self.compile_jump_if(left, jump_when, patches);
                    let after_left = self.def_set;
                    self.compile_jump_if(right, jump_when, patches);
                    self.def_set = after_left;
                } else {
                    // `left` deciding the operator means the jump is not
                    // taken: skip `right` and fall through.
                    let mut fall_through = Vec::new();
                    self.compile_jump_if(left, short_when, &mut fall_through);
                    let after_left = self.def_set;
                    self.compile_jump_if(right, jump_when, patches);
                    self.def_set = after_left;
                    for idx in fall_through {
                        self.patch_jump(idx);
                    }
                }
            }
            Expr::Compare { left, ops } if ops.len() > 1 => {
                self.compile_chained_compare_jump_if(left, ops, jump_when, patches);
            }
            Expr::Ternary { cond, then, else_ } => {
                let mut to_else = Vec::new();
                self.compile_jump_if(cond, false, &mut to_else);
                let after_cond = self.def_set;
                self.compile_jump_if(then, jump_when, patches);
                let then_def_set = self.def_set;
                let to_end = self.emit(Insn::Jump(0));
                for idx in to_else {
                    self.patch_jump(idx);
                }
                self.def_set = after_cond;
                self.compile_jump_if(else_, jump_when, patches);
                self.def_set &= then_def_set;
                self.patch_jump(to_end);
            }
            _ => {
                let cond = self.compile_expr(expr);
                let jmp = self.emit_cond_jump(cond, jump_when);
                self.free_temp(cond);
                patches.push(jmp);
            }
        }
    }

    /// `left op0 c0 op1 c1 ...` in a branch context: every link compares the
    /// previous comparator with the next one (each operand evaluated once,
    /// left to right) and tests that link's result exactly once.  A false
    /// intermediate link decides the whole chain as false.
    fn compile_chained_compare_jump_if(
        &mut self,
        left: &Expr,
        ops: &[(crate::ast::CmpOp, Expr)],
        jump_when: bool,
        patches: &mut Vec<usize>,
    ) {
        let saved_next = self.next_temp;
        let mut chain_false = Vec::new();
        let mut prev = self.compile_expr(left);
        let last = ops.len() - 1;
        for (i, (cmp_op, comparator)) in ops.iter().enumerate() {
            let rhs = self.compile_expr(comparator);
            let result = self.alloc_temp();
            self.emit(Insn::BinOp(result, prev, BinaryOp::from(*cmp_op), rhs));
            if i < last {
                let jmp = self.emit_cond_jump(result, false);
                if jump_when {
                    chain_false.push(jmp);
                } else {
                    patches.push(jmp);
                }
            } else {
                let jmp = self.emit_cond_jump(result, jump_when);
                patches.push(jmp);
            }
            self.free_temp(result);
            prev = rhs;
            if self.failed {
                break;
            }
        }
        // Every operand register is dead once the chain has branched.
        self.next_temp = saved_next;
        for idx in chain_false {
            self.patch_jump(idx);
        }
    }
}
