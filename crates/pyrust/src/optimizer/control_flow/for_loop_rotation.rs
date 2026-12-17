use crate::bytecode::Insn;

/// Rotate `for` loops so each iteration dispatches one control instruction
/// instead of two (#3680).
///
/// The compiler closes every `for` loop with an unconditional back-edge:
///
/// ```text
/// h:  ForIter(dst, slot, ->exit)
///     body...
/// b:  Jump(->h)
/// exit:
/// ```
///
/// so each iteration runs `Jump` + `ForIter`.  This pass rewrites the
/// back-edge in place into `b: ForIterBack(dst, slot, ->h+1)`, which advances
/// the iterator itself and jumps straight to the body start, falling through
/// to `exit` once exhausted.  Executing `ForIterBack` at `b` is exactly
/// "jump to `h`, then run the header `ForIter`": the VM steps the inline fast
/// iterator states with `pc` already at `h + 1`, so errors and tracebacks
/// are attributed to `h`.  A user-defined iterator or drivable generator is
/// handed back to the header (`pc = h`), i.e. it takes the unrotated path,
/// so the generator drive keeps its resume pc `h + 1` and its return lands
/// on the shared `exit` (= `b + 1`, also the `ForIterBack` fall-through).
/// The header itself is untouched and still runs on loop entry and for
/// every `continue`.
///
/// The rewrite is 1:1 (no instruction moves, no offset fixups), so it runs
/// last, on the final stream and its exception / source tables:
///
/// - `exc_table` must give `b` the same innermost handler as `h` (always the
///   case for a structured loop; checked so a raise reported at `h` and a
///   raise that used to happen at `h` after the jump stay identical).  On the
///   rare dynamic-handler bail path (an empty table but `SetupExcept` still in
///   the stream) nothing is rotated.
/// - `b` takes over `h`'s line and caret span, so `dis` and line-number
///   queries see the `for` line, as for the header.  `sys.settrace` reports a
///   `ForIterBack` step at its header pc (`line_trace_pc` in the VM hooks), so
///   line events are unchanged by the rotation.
///
/// A header whose body starts with an int side exit on the loop variable,
///
/// ```text
/// h:   ForIter(dst, slot, ->exit)
/// h+1: JumpIfNotInt(dst, ->side_exit)
/// ```
///
/// (the int-loop versioning pass's `IndexedSeq` / dict-key fast copy), closes
/// with the fused `ForIterBackInt(dst, slot, ->h+1)` instead (#3726): an int
/// element resumes at `h + 2` without dispatching the guard, anything else
/// lands on the guard exactly as `ForIterBack` would.
pub(in crate::optimizer) fn pass_rotate_for_loops(
    insns: &mut [Insn],
    exc_table: &[u32],
    lineno_table: &mut [u32],
    col_table: &mut [crate::ast::CaretSpan],
) {
    let n = insns.len();
    if exc_table.is_empty()
        && insns
            .iter()
            .any(|insn| matches!(insn, Insn::SetupExcept(_)))
    {
        return;
    }
    for b in 0..n {
        let Insn::Jump(off) = insns[b] else {
            continue;
        };
        let Some(h) = usize::try_from(b as i64 + 1 + i64::from(off))
            .ok()
            .filter(|&h| h < b)
        else {
            continue;
        };
        let Insn::ForIter(dst, slot, exit_off) = insns[h] else {
            continue;
        };
        // The header must exit exactly to the back-edge's fall-through.
        if h as i64 + 1 + i64::from(exit_off) != b as i64 + 1 {
            continue;
        }
        if !exc_table.is_empty() && exc_table.get(h) != exc_table.get(b) {
            continue;
        }
        // Body start is `h + 1`: offset = (h + 1) - (b + 1).  A guard there
        // lies strictly inside the body (`insns[b]` is the `Jump`), so the
        // fused skip target `h + 2` is a body pc too.
        let body_starts_with_int_guard =
            matches!(insns[h + 1], Insn::JumpIfNotInt(reg, _) if reg == dst);
        insns[b] = if body_starts_with_int_guard {
            Insn::ForIterBackInt(dst, slot, off + 1)
        } else {
            Insn::ForIterBack(dst, slot, off + 1)
        };
        if let (Some(&line), true) = (lineno_table.get(h), b < lineno_table.len()) {
            lineno_table[b] = line;
        }
        if let (Some(&col), true) = (col_table.get(h), b < col_table.len()) {
            col_table[b] = col;
        }
    }
}
