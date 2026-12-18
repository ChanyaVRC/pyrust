/// CPython `unicode_concatenate` fast path for `s += t` (issue #2850).
///
/// When an augmented `+=` stores back into the same register as its left
/// operand and both operands are plain `str`, append `t`'s bytes into `s`'s
/// backing in place (relying on `realloc` for amortised O(1)) instead of
/// building a brand-new concatenated string every iteration — turning the
/// classic `s += "x"` loop from O(n²) into O(n).
///
/// Returns `true` when it handled the op (the result is already stored in
/// `regs[dst]`); `false` when the shape doesn't qualify (op isn't `Add`,
/// `dst != lhs`, or either operand isn't a plain `str`), in which case the
/// caller proceeds with its existing path unchanged.
///
/// Str-subclasses are `PyInstance` values (not `TAG_STR`), so `is_str()`
/// naturally excludes them; bytes are `TAG_OPAQUE`, so `bytes += bytes` never
/// reaches here.
#[inline]
fn try_str_inplace_concat(
    regs: &mut RegSlice,
    dst: crate::bytecode::Reg,
    lhs: crate::bytecode::Reg,
    op: BinaryOp,
    rhs: &Value,
) -> bool {
    if op != BinaryOp::Add || dst != lhs {
        return false;
    }
    if !regs[lhs as usize].is_str() || !rhs.is_str() {
        return false;
    }
    let rhs_str = rhs.as_str().unwrap();
    let mut left = std::mem::replace(&mut regs[lhs as usize], Value::unset());
    if left.str_append_in_place(rhs_str) {
        regs[dst as usize] = left;
    } else {
        let mut s = String::with_capacity(left.as_str().unwrap().len() + rhs_str.len());
        s.push_str(left.as_str().unwrap());
        s.push_str(rhs_str);
        regs[dst as usize] = Value::string(s);
    }
    true
}

impl Interpreter {
    #[inline(always)]
    pub(super) fn exec_binop_in_place(
        &mut self,
        regs: &mut RegSlice,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        rhs: crate::bytecode::Reg,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        if let (Some(left), Some(right)) =
            (regs[lhs as usize].as_int(), regs[rhs as usize].as_int())
            && try_store_int_int_fast(&mut regs[dst as usize], left, right, op)
        {
            return Ok(());
        }
        if let Some(result) = num_binop_fast(&regs[lhs as usize], &regs[rhs as usize], op) {
            regs[dst as usize] = result;
            return Ok(());
        }
        if regs[lhs as usize].is_str() && regs[rhs as usize].is_str() {
            let right = regs[rhs as usize].clone();
            if try_str_inplace_concat(regs, dst, lhs, op, &right) {
                return Ok(());
            }
        }
        if try_store_int_bool_arith(regs, dst, lhs, rhs, op) {
            return Ok(());
        }

        let left = vm_read(regs, lhs, num_locals)?;
        let right = vm_read(regs, rhs, num_locals)?;
        let result = if let Some(value) = self.try_inplace_op(&left, op, &right, true)? {
            value
        } else {
            self.eval_binary_aug(left, op, right)?
        };
        regs[dst as usize] = result;
        Ok(())
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_binop_const(
        &mut self,
        regs: &mut RegSlice,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        constant: &Value,
        is_augmented: bool,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        if matches!(op, BinaryOp::Is | BinaryOp::IsNot) && !regs[lhs as usize].is_unset() {
            let identical = regs[lhs as usize].is_identical_to(constant);
            regs[dst as usize] = Value::bool_(identical == matches!(op, BinaryOp::Is));
            return Ok(());
        }
        if let (Some(left), Some(right)) = (regs[lhs as usize].as_int(), constant.as_int())
            && try_store_int_int_fast(&mut regs[dst as usize], left, right, op)
        {
            return Ok(());
        }
        if let Some(result) = num_binop_fast(&regs[lhs as usize], constant, op) {
            regs[dst as usize] = result;
            return Ok(());
        }
        if is_augmented && regs[lhs as usize].is_str() && constant.is_str() {
            let right = constant.clone();
            if try_str_inplace_concat(regs, dst, lhs, op, &right) {
                return Ok(());
            }
        }

        let left = vm_read(regs, lhs, num_locals)?;
        let right = constant.clone();
        let result = if let Some(value) = self.try_inplace_op(&left, op, &right, is_augmented)? {
            value
        } else if is_augmented {
            self.eval_binary_aug(left, op, right)?
        } else {
            self.eval_binary(left, op, right)?
        };
        regs[dst as usize] = result;
        Ok(())
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn exec_binop_immediate(
        &mut self,
        regs: &mut RegSlice,
        dst: crate::bytecode::Reg,
        lhs: crate::bytecode::Reg,
        op: BinaryOp,
        immediate: i16,
        is_augmented: bool,
        num_locals: crate::bytecode::Reg,
    ) -> Result<()> {
        let right_int = immediate as i64;
        if let Some(left) = regs[lhs as usize].as_int()
            && try_store_int_int_fast(&mut regs[dst as usize], left, right_int, op)
        {
            return Ok(());
        }

        let right = Value::int(right_int);
        if let Some(result) = num_binop_fast(&regs[lhs as usize], &right, op) {
            regs[dst as usize] = result;
            return Ok(());
        }

        let left = vm_read(regs, lhs, num_locals)?;
        let result = if let Some(value) = self.try_inplace_op(&left, op, &right, is_augmented)? {
            value
        } else if is_augmented {
            self.eval_binary_aug(left, op, right)?
        } else {
            self.eval_binary(left, op, right)?
        };
        regs[dst as usize] = result;
        Ok(())
    }

    /// Evaluate a compiler-fused, left-to-right `+` chain.
    ///
    /// Strings concatenate in one allocation and small integers accumulate
    /// without intermediate objects. An unsupported operand resumes the
    /// canonical binary protocol from the accumulated prefix.
    pub(super) fn eval_concat_fast(
        &mut self,
        regs: &RegSlice,
        base: crate::bytecode::Reg,
        count: u8,
        num_locals: crate::bytecode::Reg,
    ) -> Result<Value> {
        let base_index = base as usize;
        let count = count as usize;

        if (0..count).all(|index| regs[base_index + index].as_str().is_some()) {
            let total_len = (0..count)
                .map(|index| regs[base_index + index].as_str().unwrap().len())
                .sum();
            let mut result = String::with_capacity(total_len);
            for index in 0..count {
                result.push_str(regs[base_index + index].as_str().unwrap());
            }
            return Ok(Value::string(result));
        }

        if let Some(mut accumulator) = regs[base_index].as_int()
            && let Some(second) = regs[base_index + 1].as_int()
            && let Some(sum) = accumulator.checked_add(second)
        {
            accumulator = sum;
            let mut index = 2;
            while index < count {
                let Some(value) = regs[base_index + index].as_int() else {
                    break;
                };
                let Some(sum) = accumulator.checked_add(value) else {
                    break;
                };
                accumulator = sum;
                index += 1;
            }
            if index == count {
                return Ok(Value::int(accumulator));
            }
            let mut result = Value::int(accumulator);
            while index < count {
                let next = vm_read(regs, base + index as u32, num_locals)?;
                result = self.eval_binary(result, BinaryOp::Add, next)?;
                index += 1;
            }
            return Ok(result);
        }

        let mut result = vm_read(regs, base, num_locals)?;
        for index in 1..count {
            let next = vm_read(regs, base + index as u32, num_locals)?;
            result = self.eval_binary(result, BinaryOp::Add, next)?;
        }
        Ok(result)
    }
}

enum IntFastResult {
    Int(i64),
    Value(Value),
}

#[inline(always)]
fn int_int_fast_raw(a: i64, b: i64, op: BinaryOp) -> Option<IntFastResult> {
    match op {
        BinaryOp::Add => a.checked_add(b).map(IntFastResult::Int),
        BinaryOp::Sub => a.checked_sub(b).map(IntFastResult::Int),
        BinaryOp::Mul => a.checked_mul(b).map(IntFastResult::Int),
        // `%` / `//`: `None` on `b == 0` (ZeroDivisionError) and on the sole
        // `i64::MIN // -1` overflow — eval_binary handles those. Every other
        // case matches `nb_mod` / `nb_floordiv`'s int-int arm exactly.
        BinaryOp::Mod => (b != 0).then(|| IntFastResult::Int(py_mod_i64(a, b))),
        BinaryOp::FloorDiv => (b != 0)
            .then(|| py_mod_i64(a, b))
            .and_then(|m| a.checked_sub(m)?.checked_div(b))
            .map(IntFastResult::Int),
        // `/` → float. Inline only when both operands are exactly f64-representable
        // (`|n| < 2^53`): IEEE division is then correctly rounded and byte-exact
        // with CPython. `b == 0` and larger magnitudes fall through to `nb_div`
        // for the ZeroDivisionError / exact bigint divider (#1923), matching its
        // int-int fast branch exactly.
        BinaryOp::Div => (b != 0 && a.unsigned_abs() < (1 << 53) && b.unsigned_abs() < (1 << 53))
            .then(|| IntFastResult::Value(Value::float(a as f64 / b as f64))),
        BinaryOp::BitAnd => Some(IntFastResult::Int(a & b)),
        BinaryOp::BitOr => Some(IntFastResult::Int(a | b)),
        BinaryOp::BitXor => Some(IntFastResult::Int(a ^ b)),
        BinaryOp::LShift => {
            if b < 0 {
                // Negative shift → ValueError; fall through to eval_binary.
                None
            } else if b >= 64 {
                // Shift count ≥ 64: result is BigInt (or 0 for a==0).
                // Fall through to eval_binary which handles BigInt promotion.
                None
            } else {
                let n = b as u32;
                // Shift left then shift right; if we get back the original
                // value no significant bits were lost and the result fits i64.
                let r = a.wrapping_shl(n);
                if r.wrapping_shr(n) == a {
                    Some(IntFastResult::Int(r))
                } else {
                    // Overflow: fall through for BigInt promotion.
                    None
                }
            }
        }
        BinaryOp::RShift => {
            if b < 0 {
                // Negative shift → ValueError; fall through to eval_binary.
                None
            } else if b >= 64 {
                // Saturate to sign bit (0 for non-negative, -1 for negative).
                // This is safe to handle here without BigInt.
                Some(IntFastResult::Int(if a < 0 { -1 } else { 0 }))
            } else {
                Some(IntFastResult::Int(a >> b))
            }
        }
        BinaryOp::Eq => Some(IntFastResult::Value(Value::bool_(a == b))),
        BinaryOp::Ne => Some(IntFastResult::Value(Value::bool_(a != b))),
        BinaryOp::Lt => Some(IntFastResult::Value(Value::bool_(a < b))),
        BinaryOp::Le => Some(IntFastResult::Value(Value::bool_(a <= b))),
        BinaryOp::Gt => Some(IntFastResult::Value(Value::bool_(a > b))),
        BinaryOp::Ge => Some(IntFastResult::Value(Value::bool_(a >= b))),
        _ => None,
    }
}

#[inline(always)]
fn int_int_fast(a: i64, b: i64, op: BinaryOp) -> Option<Value> {
    match int_int_fast_raw(a, b, op)? {
        IntFastResult::Int(n) => Some(Value::int(n)),
        IntFastResult::Value(v) => Some(v),
    }
}

#[inline(always)]
fn try_store_int_int_fast(dst: &mut Value, a: i64, b: i64, op: BinaryOp) -> bool {
    match int_int_fast_raw(a, b, op) {
        Some(IntFastResult::Int(n)) => {
            dst.set_int(n);
            true
        }
        Some(IntFastResult::Value(v)) => {
            *dst = v;
            true
        }
        None => false,
    }
}

/// `int` payload of an `int` or `bool` operand (`True` is `1`, `False` is `0`).
#[inline(always)]
fn as_int_or_bool(v: &Value) -> Option<i64> {
    match v.as_int() {
        Some(n) => Some(n),
        None if v.is_bool() => Some(v.as_bool() as i64),
        None => None,
    }
}

/// Int lane for a mixed `int` / `bool` operand pair (`x += (k in s)`,
/// `n * flag`).
///
/// `bool` is an `int` subclass with no arithmetic overrides, so for the
/// arithmetic ops below `int ⊕ bool` and `bool ⊕ int` run `int`'s own slot and
/// yield an `int`. Stores the result into `regs[dst]` and returns `true`;
/// returns `false` (nothing stored) when the shape does not qualify, so the
/// caller's generic path owns it:
/// - `bool ⊕ bool` (needs a real `int` operand; `True + True` is still handled
///   generically) and every bitwise op (`True & True` must stay a `bool`);
/// - `// 0` / `% 0` (`ZeroDivisionError`), and results that leave `i64`
///   (`BigInt` promotion): `try_store_int_int_fast` declines both.
#[inline(always)]
pub(super) fn try_store_int_bool_arith(
    regs: &mut RegSlice,
    dst: crate::bytecode::Reg,
    lhs: crate::bytecode::Reg,
    rhs: crate::bytecode::Reg,
    op: BinaryOp,
) -> bool {
    if !matches!(
        op,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::FloorDiv | BinaryOp::Mod
    ) {
        return false;
    }
    let (left, right) = (&regs[lhs as usize], &regs[rhs as usize]);
    let (Some(a), Some(b)) = (as_int_or_bool(left), as_int_or_bool(right)) else {
        return false;
    };
    // At least one operand must be an exact `int`; `bool ⊕ bool` stays generic.
    if left.is_bool() && right.is_bool() {
        return false;
    }
    try_store_int_int_fast(&mut regs[dst as usize], a, b, op)
}

/// Float-float fast path for arithmetic and comparison BinOps.
///
/// Returns `None` for:
/// - Ops that don't apply to floats (e.g. `BitAnd`).
/// - Cases where the Rust float result would diverge from CPython's
///   exception-raising behaviour: `Div`/`FloorDiv`/`Mod` by zero, and
///   `0.0 ** negative` for `Pow`.  The caller falls through to
///   `eval_binary` which raises the correct `ZeroDivisionError`.
///
/// NaN comparisons are handled correctly: Rust float comparisons with NaN
/// always return `false`, matching CPython's `float('nan') < x == False`.
/// `float ** float`, or `None` for the results CPython reports as errors
/// (the slow path raises them): `0.0 ** negative` (`ZeroDivisionError`;
/// Rust returns ±inf) and an overflow from finite operands (`OverflowError`,
/// ERANGE).
///
/// Kept out of line: `float_float_fast` is inlined into every binop handler
/// of the dispatch loop, and `powf` is a libm call anyway.
#[inline(never)]
fn float_pow_fast(a: f64, b: f64) -> Option<Value> {
    if a == 0.0 && b < 0.0 {
        return None;
    }
    let result = a.powf(b);
    if result.is_infinite() && a.is_finite() && b.is_finite() {
        None
    } else {
        Some(Value::float(result))
    }
}

#[inline(always)]
fn float_float_fast(a: f64, b: f64, op: BinaryOp) -> Option<Value> {
    match op {
        BinaryOp::Add => Some(Value::float(a + b)),
        BinaryOp::Sub => Some(Value::float(a - b)),
        BinaryOp::Mul => Some(Value::float(a * b)),
        BinaryOp::Div => {
            if b == 0.0 {
                // ZeroDivisionError: "float division by zero" — fall through.
                None
            } else {
                Some(Value::float(a / b))
            }
        }
        BinaryOp::FloorDiv => {
            if b == 0.0 {
                // ZeroDivisionError — fall through to eval_binary.
                None
            } else {
                // CPython's fmod-based float_divmod: handles inf/nan/signed-zero
                // and keeps `//` consistent with `divmod`/`%` (#2025).
                let (div, _) = float_divmod(a, b);
                Some(Value::float(div))
            }
        }
        BinaryOp::Mod => {
            if b == 0.0 {
                None
            } else {
                let mut r = a % b;
                // Match CPython float_rem: zero result copies sign of divisor;
                // non-zero result is adjusted so sign matches divisor.
                if r == 0.0 {
                    r = r.copysign(b);
                } else if r.signum() != b.signum() {
                    r += b;
                }
                Some(Value::float(r))
            }
        }
        BinaryOp::Pow => float_pow_fast(a, b),
        BinaryOp::Eq => Some(Value::bool_(a == b)),
        BinaryOp::Ne => Some(Value::bool_(a != b)),
        BinaryOp::Lt => Some(Value::bool_(a < b)),
        BinaryOp::Le => Some(Value::bool_(a <= b)),
        BinaryOp::Gt => Some(Value::bool_(a > b)),
        BinaryOp::Ge => Some(Value::bool_(a >= b)),
        _ => None,
    }
}

/// String fast path for BinOps that apply to `str`.
///
/// Currently handles `Add` (concatenation) and comparison operators.
/// Returns `None` for any op that doesn't apply to strings.
#[inline(always)]
fn str_str_fast(a: &str, b: &str, op: BinaryOp) -> Option<Value> {
    match op {
        BinaryOp::Add => {
            let mut s = String::with_capacity(a.len() + b.len());
            s.push_str(a);
            s.push_str(b);
            Some(Value::string(s))
        }
        BinaryOp::Eq => Some(Value::bool_(a == b)),
        BinaryOp::Ne => Some(Value::bool_(a != b)),
        BinaryOp::Lt => Some(Value::bool_(a < b)),
        BinaryOp::Le => Some(Value::bool_(a <= b)),
        BinaryOp::Gt => Some(Value::bool_(a > b)),
        BinaryOp::Ge => Some(Value::bool_(a >= b)),
        _ => None,
    }
}

/// Classify two `Value` operands into a `BinopTypeTag` for the inline cache.
///
/// `Int` is returned only when both values tag as `TAG_INT` (or `BigInt`
/// that fits in i64 via `as_int()`).  `Float` requires both to be true floats
/// (`is_float()`).  `Str` requires both to be strings.  Everything else maps
/// to `Other`.  The tags are mutually exclusive because `as_int()` returns
/// `None` for floats and strings.
#[inline(always)]
fn classify_binop_tag(a: &Value, b: &Value) -> crate::bytecode::BinopTypeTag {
    use crate::bytecode::BinopTypeTag;
    // is_float() is a fast bit-mask check; check it first so Float beats Int
    // for Bool operands (Bool's tag is TAG_BOOL, not TAG_INT, so as_int won't
    // fire for bools, and this branch won't trip for them either).
    if a.is_float() && b.is_float() {
        return BinopTypeTag::Float;
    }
    if a.as_int().is_some() && b.as_int().is_some() {
        return BinopTypeTag::Int;
    }
    // Exactly one float + one int/bool: coercing numeric fast path.  (Both-float
    // and both-int are already handled above, so this only fires for the mixed
    // case.)
    if (a.is_float() && b.as_int().is_some()) || (a.as_int().is_some() && b.is_float()) {
        return BinopTypeTag::NumMixed;
    }
    if a.is_str() && b.is_str() {
        return BinopTypeTag::Str;
    }
    BinopTypeTag::Other
}

/// Coerce a numeric `Value` to `f64` for the mixed int/float fast path: floats
/// pass through; ints/bools convert via `as_int()` (round-to-nearest, matching
/// CPython's `PyLong_AsDouble`).  Returns `None` for non-numeric values and for
/// BigInts beyond i64 range (the caller falls through to `eval_binary`).
#[inline(always)]
fn coerce_num_f64(v: &Value) -> Option<f64> {
    if v.is_float() {
        Some(v.as_float_raw())
    } else {
        v.as_int().map(|i| i as f64)
    }
}

/// Mixed int/float fast path.  Only the arithmetic ops CPython itself computes
/// by coercing the int operand to `f64` are inlined — the coerced result is
/// byte-identical to CPython for every finite i64.  Comparisons (which need
/// exact int/float ordering for `|int| >= 2^53`) and `Pow` (which can yield a
/// complex result for a negative base) return `None` and fall through.
#[inline(always)]
fn num_mixed_fast(a: &Value, b: &Value, op: BinaryOp) -> Option<Value> {
    match op {
        BinaryOp::Add
        | BinaryOp::Sub
        | BinaryOp::Mul
        | BinaryOp::Div
        | BinaryOp::FloorDiv
        | BinaryOp::Mod => float_float_fast(coerce_num_f64(a)?, coerce_num_f64(b)?, op),
        _ => None,
    }
}

/// Unconditional float / mixed-numeric fast path for the `BinOpInPlace` /
/// `BinOpConst` / `BinOpImm` handlers, which don't carry an adaptive inline
/// cache (only `BinOp` does) and otherwise fall straight to `eval_binary` once
/// the int-int fast path misses.  Floats are immutable, so this is identical
/// for augmented (`s += x`) and const-folded plain ops.
///
/// Restricted to the coercion-safe arithmetic ops (same set as `num_mixed_fast`):
/// `Pow` (complex for a negative base) and comparisons fall through to
/// `eval_binary` unchanged.  Returns `None` for any non-float/non-mixed operands
/// so list/set/str in-place handling downstream is untouched.
#[inline(always)]
fn num_binop_fast(a: &Value, b: &Value, op: BinaryOp) -> Option<Value> {
    match op {
        BinaryOp::Add
        | BinaryOp::Sub
        | BinaryOp::Mul
        | BinaryOp::Div
        | BinaryOp::FloorDiv
        | BinaryOp::Mod => {}
        _ => return None,
    }
    if a.is_float() && b.is_float() {
        return float_float_fast(a.as_float_raw(), b.as_float_raw(), op);
    }
    if (a.is_float() && b.as_int().is_some()) || (a.as_int().is_some() && b.is_float()) {
        return num_mixed_fast(a, b, op);
    }
    None
}

/// Truth value of `a <op> b` for two machine ints, as consumed by the fused
/// `CmpJumpIf*` instructions (which only ever test the result's truthiness).
///
/// Besides the six comparisons, `pass_cmpjump_fusion` also fuses bitwise and
/// arithmetic ops (`if x & 1:`, `if x % 2:`, `if x - y:`), so those need an
/// int-int answer too.  Only the truthiness `result != 0` is computed, and any
/// operand shape that could raise or leave `i64` (`x % 0`, `i64::MIN % -1`,
/// overflowing `+ - *`) returns `None` so the slow path owns it.
///
/// `a % b != 0` iff `b` does not divide `a`, which is the same for Python's
/// floored modulo and Rust's truncated remainder (they differ only in sign).
#[inline(always)]
fn int_cmp(a: i64, b: i64, op: BinaryOp) -> Option<bool> {
    match op {
        BinaryOp::Eq => Some(a == b),
        BinaryOp::Ne => Some(a != b),
        BinaryOp::Lt => Some(a < b),
        BinaryOp::Le => Some(a <= b),
        BinaryOp::Gt => Some(a > b),
        BinaryOp::Ge => Some(a >= b),
        BinaryOp::BitAnd => Some(a & b != 0),
        BinaryOp::BitOr => Some(a | b != 0),
        BinaryOp::BitXor => Some(a ^ b != 0),
        BinaryOp::Add => a.checked_add(b).map(|r| r != 0),
        BinaryOp::Sub => a.checked_sub(b).map(|r| r != 0),
        BinaryOp::Mul => a.checked_mul(b).map(|r| r != 0),
        // `checked_rem` is `None` for `b == 0` and `i64::MIN % -1`.
        BinaryOp::Mod => a.checked_rem(b).map(|r| r != 0),
        _ => None,
    }
}

#[inline(always)]
fn str_cmp(a: &str, b: &str, op: BinaryOp) -> Option<bool> {
    match op {
        BinaryOp::Eq => Some(a == b),
        BinaryOp::Ne => Some(a != b),
        BinaryOp::Lt => Some(a < b),
        BinaryOp::Le => Some(a <= b),
        BinaryOp::Gt => Some(a > b),
        BinaryOp::Ge => Some(a >= b),
        _ => None,
    }
}

#[cfg(test)]
mod int_bool_arith_lane_tests {
    use super::{BinaryOp, RegSlice, Value, try_store_int_bool_arith};

    /// Run the lane on `regs = [lhs, rhs, <dst>]`; `Some(result)` when it stored.
    fn lane(lhs: Value, rhs: Value, op: BinaryOp) -> Option<Value> {
        let mut slots = vec![lhs, rhs, Value::none()];
        // SAFETY: `slots` outlives `regs` and is not otherwise accessed.
        let mut regs = unsafe { RegSlice::from_raw(slots.as_mut_ptr(), slots.len()) };
        try_store_int_bool_arith(&mut regs, 2, 0, 1, op).then(|| slots[2].clone())
    }

    fn int_of(v: Option<Value>) -> Option<i64> {
        v.and_then(|v| v.as_int())
    }

    #[test]
    fn int_bool_arithmetic_yields_exact_int() {
        for (a, b, op, want) in [
            (5, true, BinaryOp::Add, 6),
            (5, true, BinaryOp::Sub, 4),
            (5, true, BinaryOp::Mul, 5),
            (-7, true, BinaryOp::FloorDiv, -7),
            (-7, true, BinaryOp::Mod, 0),
            (5, false, BinaryOp::Add, 5),
            (5, false, BinaryOp::Mul, 0),
        ] {
            let got = lane(Value::int(a), Value::bool_(b), op);
            assert!(got.as_ref().is_some_and(|v| !v.is_bool()), "{a} {op:?} {b}");
            assert_eq!(int_of(got), Some(want), "{a} {op:?} {b}");
            let mirrored = lane(Value::bool_(b), Value::int(a), op);
            if matches!(op, BinaryOp::FloorDiv | BinaryOp::Mod) && a == 0 {
                continue;
            }
            assert!(mirrored.as_ref().is_none_or(|v| !v.is_bool()));
        }
        assert_eq!(
            int_of(lane(Value::bool_(true), Value::int(-7), BinaryOp::Mod)),
            Some(-6)
        );
        assert_eq!(
            int_of(lane(Value::bool_(true), Value::int(-7), BinaryOp::FloorDiv)),
            Some(-1)
        );
    }

    #[test]
    fn declines_division_by_false_and_bool_pairs_and_bitwise() {
        for op in [BinaryOp::FloorDiv, BinaryOp::Mod] {
            assert!(lane(Value::int(3), Value::bool_(false), op).is_none());
            assert!(lane(Value::bool_(true), Value::bool_(false), op).is_none());
        }
        for op in [
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::BitAnd,
            BinaryOp::BitOr,
            BinaryOp::BitXor,
        ] {
            assert!(lane(Value::bool_(true), Value::bool_(true), op).is_none());
        }
        for op in [
            BinaryOp::BitAnd,
            BinaryOp::BitOr,
            BinaryOp::BitXor,
            BinaryOp::Eq,
            BinaryOp::Lt,
            BinaryOp::Div,
            BinaryOp::Pow,
        ] {
            assert!(lane(Value::int(2), Value::bool_(true), op).is_none());
        }
    }

    #[test]
    fn declines_non_int_operands_and_i64_overflow() {
        assert!(lane(Value::float(1.5), Value::bool_(true), BinaryOp::Add).is_none());
        assert!(lane(Value::bool_(true), Value::float(1.5), BinaryOp::Add).is_none());
        assert!(lane(Value::string("a"), Value::bool_(true), BinaryOp::Add).is_none());
        // Left to the generic path for BigInt promotion.
        assert!(lane(Value::int(i64::MAX), Value::bool_(true), BinaryOp::Add).is_none());
        assert!(lane(Value::int(i64::MIN), Value::bool_(true), BinaryOp::Sub).is_none());
        // i48 boundary stays an inline int; crossing it boxes but still succeeds.
        let edge = (1_i64 << 47) - 1;
        assert_eq!(
            int_of(lane(Value::int(edge), Value::bool_(true), BinaryOp::Add)),
            Some(edge + 1)
        );
    }
}
