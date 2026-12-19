use super::*;
use crate::mir::ir::mir_const_exact_eq;
use crate::optimizer::control_flow::BytecodeStream;

fn assert_consts_bit_identical(label: &str, a: &[Value], b: &[Value]) {
    assert_eq!(a.len(), b.len(), "{label}: consts len diverged");
    for (idx, (va, vb)) in a.iter().zip(b.iter()).enumerate() {
        assert!(
            mir_const_exact_eq(va, vb),
            "{label}: const[{idx}] diverged: {va:?} vs {vb:?}"
        );
    }
}

fn assert_fn_code_full_bit_identical(label: &str, a: &FnCode, b: &FnCode) {
    assert_eq!(a.insns, b.insns, "{label}: insns diverged");
    assert_eq!(a.descs, b.descs, "{label}: descs diverged");
    assert_eq!(a.filename, b.filename, "{label}: filename diverged");
    assert_eq!(a.qualname, b.qualname, "{label}: qualname diverged");
    assert_eq!(
        a.lineno_table, b.lineno_table,
        "{label}: lineno_table diverged"
    );
    assert_eq!(a.col_table, b.col_table, "{label}: col_table diverged");
    assert_eq!(
        a.first_lineno, b.first_lineno,
        "{label}: first_lineno diverged"
    );
    assert_consts_bit_identical(label, &a.consts, &b.consts);
    assert_eq!(a.names, b.names, "{label}: names diverged");
    assert_eq!(a.num_regs, b.num_regs, "{label}: num_regs diverged");
    assert_eq!(a.num_iters, b.num_iters, "{label}: num_iters diverged");
    assert_eq!(a.num_locals, b.num_locals, "{label}: num_locals diverged");
    assert_eq!(a.cell_slots, b.cell_slots, "{label}: cell_slots diverged");
    assert_eq!(
        a.own_cell_count, b.own_cell_count,
        "{label}: own_cell_count diverged"
    );
    assert_eq!(
        a.is_generator, b.is_generator,
        "{label}: is_generator diverged"
    );
    assert_eq!(
        a.is_coroutine, b.is_coroutine,
        "{label}: is_coroutine diverged"
    );
    assert_eq!(
        a.is_class_method, b.is_class_method,
        "{label}: is_class_method diverged"
    );
    assert_eq!(
        a.is_function_scope, b.is_function_scope,
        "{label}: is_function_scope diverged"
    );
    assert_eq!(a.is_nested, b.is_nested, "{label}: is_nested diverged");
    assert_eq!(
        a.is_inlined_comp, b.is_inlined_comp,
        "{label}: is_inlined_comp diverged"
    );
    assert_eq!(a.exc_table, b.exc_table, "{label}: exc_table diverged");
    assert_eq!(
        a.has_exc_handlers, b.has_exc_handlers,
        "{label}: has_exc_handlers diverged"
    );
    assert_eq!(
        a.global_cache_interest_masks, b.global_cache_interest_masks,
        "{label}: global_cache_interest_masks diverged"
    );
    assert_eq!(
        a.fn_protos.len(),
        b.fn_protos.len(),
        "{label}: fn_protos len diverged"
    );
    for (idx, (pa, pb)) in a.fn_protos.iter().zip(b.fn_protos.iter()).enumerate() {
        assert_fn_code_full_bit_identical(
            &format!("{label}::proto[{idx}]({})", pa.code.qualname),
            &pa.code,
            &pb.code,
        );
    }
}

fn compile_with_real_linenos(src: &str) -> FnCode {
    let (stmts, linenos) = crate::interpreter::Interpreter::parse_source_to_stmts_with_linenos(src)
        .expect("parse failed");
    let empty: HashSet<String> = HashSet::new();
    let names = crate::interpreter::collect_local_names(&[], &stmts, &empty, &empty);
    let local_index = Rc::new(
        (0u32..)
            .zip(names.iter())
            .map(|(i, n)| (n.clone(), i))
            .collect(),
    );
    crate::compiler::compile_script_with_linenos(&stmts, local_index, false, &linenos, "<v20-g3>")
        .expect("compile failed")
}

fn verify_mir_stream_vs_fncode_recursive(label: &str, code: &FnCode) {
    for (idx, proto) in code.fn_protos.iter().enumerate() {
        verify_mir_stream_vs_fncode_recursive(
            &format!("{label}::proto[{idx}]({})", proto.code.qualname),
            &proto.code,
        );
    }

    let via_fncode = crate::mir::optimize_fncode_via_mir(code.clone());
    let ref_stream = BytecodeStream::from_fn_code(
        via_fncode.insns.clone(),
        &via_fncode.lineno_table,
        &via_fncode.col_table,
    );

    let via_stream = crate::mir::optimize_fncode_via_mir_to_stream(code.clone());
    assert_eq!(
        via_stream.insns, ref_stream.insns,
        "{label}: MIR stream insns diverged"
    );
    assert_eq!(
        via_stream.descs, via_fncode.descs,
        "{label}: MIR stream descs diverged"
    );
    assert_eq!(
        via_stream.linenos, ref_stream.locs.linenos,
        "{label}: MIR stream dense linenos diverged from LinenoTable round-trip"
    );
    assert_eq!(
        via_stream.cols, ref_stream.locs.cols,
        "{label}: MIR stream dense cols diverged from ColTable round-trip"
    );
    assert_consts_bit_identical(label, &via_stream.consts, &via_fncode.consts);
    assert_eq!(
        via_stream.names, via_fncode.names,
        "{label}: MIR stream names diverged"
    );
    assert_eq!(
        via_stream.num_regs, via_fncode.num_regs,
        "{label}: MIR stream num_regs diverged"
    );
    assert_eq!(
        via_stream.num_locals, via_fncode.num_locals,
        "{label}: MIR stream num_locals diverged"
    );
    assert_eq!(
        via_stream.num_iters, via_fncode.num_iters,
        "{label}: MIR stream num_iters diverged"
    );
    assert_eq!(
        via_stream.filename, via_fncode.filename,
        "{label}: MIR stream filename diverged"
    );
    assert_eq!(
        via_stream.qualname, via_fncode.qualname,
        "{label}: MIR stream qualname diverged"
    );
    assert_eq!(
        via_stream.first_lineno, via_fncode.first_lineno,
        "{label}: MIR stream first_lineno diverged"
    );
    assert_eq!(
        via_stream.cell_slots, via_fncode.cell_slots,
        "{label}: MIR stream cell_slots diverged"
    );
    assert_eq!(
        via_stream.own_cell_count, via_fncode.own_cell_count,
        "{label}: MIR stream own_cell_count diverged"
    );
}

#[test]
fn v20_g3_mir_to_stream_and_pipeline_bit_for_bit_parity() {
    let cases: &[(&str, &str)] = &[
        (
            "trivial_single_block_defs",
            "\
def f0():
    return None
def f1(x):
    return x
def f2(a, b):
    return a + b
def f3(x):
    t = (1 + 2, 'Hello'.casefold(), (3 * 4, 5))
    return (t, abs(x), type(x) is int)
def f4(d, k):
    d[k] = d.get(k, 0) + 1
    return d[k]
def f5(a, b):
    s = 'pre_' + a + '_mid_' + b + '_end'
    return s
",
        ),
        (
            "multi_branch_and_not_invert",
            "\
def choose(a, b, c):
    if not (a == b):
        r = a + 1
        return r
    elif a < 0 and c > 0:
        r = a + 1
        return r
    elif 'Hi'.lower() == 'hi':
        r = b + c
        return r
    else:
        r = 0
        return r
",
        ),
        (
            "nested_loops_and_while_true_breaks",
            "\
def loops(n, xs):
    total = 0
    for i in range(n):
        j = 0
        while j < i:
            total += j * 2 + 1
            j += 1
    k = 0
    while True:
        if k >= len(xs):
            break
        total += xs[k]
        k += 1
    m = 0
    while True:
        total += m
        m += 1
        if m >= 10:
            break
    return total
",
        ),
        (
            "try_except_finally_and_raise",
            "\
def guarded(xs):
    acc = 0
    for x in xs:
        try:
            if type(x) is not int:
                raise ValueError('bad')
            acc += 100 // x
        except ZeroDivisionError as e:
            acc -= 1
        except ValueError:
            acc -= 2
        finally:
            acc += 1
    return acc
",
        ),
        (
            "closures_generators_async_comprehensions",
            "\
def outer(seed):
    acc = seed + (1 + 2)
    def inner(delta):
        nonlocal acc
        acc = acc + delta
        return acc
    def gen(n):
        for i in range(n):
            yield inner(i)
    async def coro(x):
        return inner(x)
    squares = [i * i for i in range(10) if i % 2 == 0]
    mapping = {i: i + 1 for i in range(5)}
    uniq = {i % 3 for i in range(9)}
    return inner, gen, coro, squares, mapping, uniq
",
        ),
        (
            "classes_and_methods",
            "\
class Base:
    def __init__(self, x):
        self.x = x
    def scale(self, k):
        return self.x * k

class Child(Base):
    def __init__(self, x, y):
        super().__init__(x)
        self.y = y
    def compute(self, n):
        s = self.scale(n)
        for i in range(n):
            s += self.y + i
        return s
",
        ),
        (
            "leaf_binop_inlining_straight_line_and_loop",
            "\
def add2(a, b):
    return a + b

def straight_caller(x, y):
    return add2(x, y)

def loop_caller(n):
    s = 0
    for i in range(n):
        s = add2(s, i)
    return s
",
        ),
    ];

    for (label, src) in cases {
        let raw = compile_with_real_linenos(src);
        verify_mir_stream_vs_fncode_recursive(label, &raw);

        let mut cached_ctx = BytecodeCtx::new();
        let cached = optimize_fn_code_with_ctx(raw.clone(), &mut cached_ctx);
        let mut uncached_ctx = BytecodeCtx::new_uncached();
        let uncached = optimize_fn_code_with_ctx(raw, &mut uncached_ctx);

        assert_fn_code_full_bit_identical(label, &cached, &uncached);
        crate::bytecode::validate::validate_bytecode_invariants(&cached)
            .unwrap_or_else(|e| panic!("{label}: bytecode invariant failed: {e}"));
    }
}

#[test]
fn v20_g3_bytecode_ctx_reuse_zero_leak_across_mixed_siblings() {
    // Interleave huge (>150-insn) multi-block/exception functions (forcing
    // `InlineBoolBuf` onto the heap) with tiny straight-line 1-block functions,
    // verifying zero state leaks across reused `BytecodeCtx` invocations.
    let mut src = String::new();
    for i in 0..24 {
        src.push_str(&format!("def leaf_{i}(x):\n    return x + {i}\n"));
        src.push_str(&format!("def big_{i}(n, xs):\n    acc = {i}\n"));
        src.push_str("    try:\n");
        for k in 0..18 {
            src.push_str(&format!(
                "        if n > {k}:\n            acc += {k} + 1\n"
            ));
        }
        src.push_str("        for v in xs:\n            acc += abs(v)\n");
        src.push_str("    except ValueError:\n        acc = -1\n");
        src.push_str("    return acc\n");
    }

    let raw = compile_with_real_linenos(&src);
    verify_mir_stream_vs_fncode_recursive("mixed_siblings", &raw);

    let mut reused_ctx = BytecodeCtx::new();
    let reused = optimize_fn_code_with_ctx(raw.clone(), &mut reused_ctx);

    let mut uncached_ctx = BytecodeCtx::new_uncached();
    let uncached = optimize_fn_code_with_ctx(raw, &mut uncached_ctx);

    assert_fn_code_full_bit_identical("mixed_siblings", &reused, &uncached);
    crate::bytecode::validate::validate_bytecode_invariants(&reused)
        .expect("mixed_siblings bytecode invariants must hold");
}

#[test]
fn v20_g3_empty_linenos_and_cols_normalized_to_empty() {
    // `compile_fn` passes `&[]` linenos (all zero), matching the zero-alloc
    // empty `SourceLocs` invariant on `optimize_fncode_via_mir_to_stream`.
    let raw = compile_fn("def f(x):\n    return x + 1\n");
    verify_mir_stream_vs_fncode_recursive("empty_locs", &raw);

    let mut cached_ctx = BytecodeCtx::new();
    let cached = optimize_fn_code_with_ctx(raw.clone(), &mut cached_ctx);
    let mut uncached_ctx = BytecodeCtx::new_uncached();
    let uncached = optimize_fn_code_with_ctx(raw, &mut uncached_ctx);
    assert_fn_code_full_bit_identical("empty_locs", &cached, &uncached);
}
