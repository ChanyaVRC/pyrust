//! Loop-aware block layout for bytecode emission (#3723).
//!
//! [`DominatorTree::compute`] orders blocks by a plain DFS reverse postorder.
//! That order puts a loop-exit successor wherever the DFS happens to finish
//! it, frequently straight after the branch that leaves the loop.  For
//! `while True: if c: break; body` followed by more code, the whole post-loop
//! tail lands between the loop header and its body, so the late bytecode loop
//! passes (loop inversion, back-edge threading, int-loop versioning), which
//! all expect a loop to be one contiguous range closed by its back-edge, leave
//! the loop alone.
//!
//! [`loop_aware_layout`] keeps the dominator tree but replaces its block order
//! with an emission order in which:
//! - every natural loop occupies one contiguous range starting at its header;
//! - every block that leaves a loop is laid out after that range;
//! - within a loop (and outside all loops) blocks follow the usual DFS reverse
//!   postorder, `succs[0]` preferred as the fallthrough, with each inner loop
//!   collapsed into a single node.
//!
//! The order is still a topological order of every forward CFG edge, so the
//! only backward jumps in the emitted bytecode remain loop back-edges and each
//! block still follows its immediate dominator.  Irreducible control flow
//! (never produced by the Python compiler) keeps the plain order.

use smallvec::SmallVec;

use crate::mir::ir::{BlockId, MirFn};
use crate::mir::verify::DominatorTree;

type Succs = SmallVec<[BlockId; 4]>;

/// Natural-loop nesting forest of a reducible CFG.
///
/// Loops are numbered innermost first: a nested header is dominated by, and so
/// comes later in reverse postorder than, every enclosing loop's header.  A
/// loop's parent therefore always has a larger index than the loop itself.
struct LoopForest {
    /// Header block of each loop (all back-edges into one header form one loop).
    header: Vec<BlockId>,
    /// Immediately enclosing loop (`None` for an outermost loop).
    parent: Vec<Option<usize>>,
    /// Innermost loop containing each block (`None` outside every loop).
    loop_of: Vec<Option<usize>>,
    /// Loop headed by each block.
    headed_by: Vec<Option<usize>>,
}

impl LoopForest {
    /// Build the loop forest of `func`.  Returns `None` when there is no loop
    /// or when the CFG is irreducible (a retreating edge whose target does not
    /// dominate its source).
    fn compute(func: &MirFn, dom: &DominatorTree) -> Option<Self> {
        let n = func.blocks.len();
        let mut preds: Vec<Succs> = vec![Succs::new(); n];
        let mut is_header = vec![false; n];
        let mut has_loop = false;
        for &b in &dom.rpo {
            for s in func.blocks[b.0 as usize].term.successors() {
                preds[s.0 as usize].push(b);
                if dom.rpo_index[s.0 as usize] <= dom.rpo_index[b.0 as usize] {
                    if !dom.dominates(s, b) {
                        return None;
                    }
                    is_header[s.0 as usize] = true;
                    has_loop = true;
                }
            }
        }
        if !has_loop {
            return None;
        }

        let mut forest = Self {
            header: Vec::new(),
            parent: Vec::new(),
            loop_of: vec![None; n],
            headed_by: vec![None; n],
        };
        let mut seen = vec![usize::MAX; n];
        for &h in dom.rpo.iter().rev() {
            let hi = h.0 as usize;
            if !is_header[hi] {
                continue;
            }
            let id = forest.header.len();
            forest.header.push(h);
            forest.parent.push(None);
            forest.headed_by[hi] = Some(id);
            // A header is never inside a loop nested in its own loop.
            forest.loop_of[hi] = Some(id);
            seen[hi] = id;
            // The loop body: everything that reaches a latch without passing
            // through the header.
            let mut work: Vec<BlockId> = preds[hi]
                .iter()
                .copied()
                .filter(|&p| dom.rpo_index[p.0 as usize] >= dom.rpo_index[hi])
                .collect();
            while let Some(b) = work.pop() {
                let bi = b.0 as usize;
                if seen[bi] == id {
                    continue;
                }
                seen[bi] = id;
                if forest.loop_of[bi].is_none() {
                    forest.loop_of[bi] = Some(id);
                }
                // Inner loops are numbered first, so the first enclosing loop
                // to reach an inner header is that loop's immediate parent.
                if let Some(inner) = forest.headed_by[bi]
                    && inner != id
                    && forest.parent[inner].is_none()
                {
                    forest.parent[inner] = Some(id);
                }
                work.extend(preds[bi].iter().copied());
            }
        }
        Some(forest)
    }

    /// Whether block `b` belongs to loop `l` (at any nesting depth).
    fn contains(&self, l: usize, b: BlockId) -> bool {
        let mut cur = self.loop_of[b.0 as usize];
        while let Some(c) = cur {
            if c == l {
                return true;
            }
            cur = self.parent[c];
        }
        false
    }

    /// The node standing for block `b` in the layout graph of `region` (a loop,
    /// or `None` for the code outside every loop): `b` itself when `region` is
    /// its innermost loop, otherwise the header of the child loop of `region`
    /// that contains `b`.  `None` when `b` lies outside `region`.
    fn node_in(&self, region: Option<usize>, b: BlockId) -> Option<BlockId> {
        let mut child = None;
        let mut cur = self.loop_of[b.0 as usize];
        while cur != region {
            let c = cur?;
            child = Some(c);
            cur = self.parent[c];
        }
        Some(child.map_or(b, |c| self.header[c]))
    }

    /// The child loop of `region` collapsed into `node`, if `node` is one.
    fn collapsed_loop(&self, region: Option<usize>, node: BlockId) -> Option<usize> {
        self.headed_by[node.0 as usize].filter(|&l| Some(l) != region)
    }

    /// Lay out `region` starting at `start`: a DFS reverse postorder over the
    /// region's blocks with every child loop collapsed into one node (whose
    /// successors are that loop's exits), then each child loop expanded in
    /// place.  Edges leaving `region` and back-edges to its header are not
    /// part of the region graph.
    fn region_layout(
        &self,
        func: &MirFn,
        region: Option<usize>,
        start: BlockId,
        built: &[(Vec<BlockId>, Vec<BlockId>)],
        visited: &mut [usize],
        mark: usize,
    ) -> Vec<BlockId> {
        let succ_nodes = |node: BlockId| -> Succs {
            let targets: Succs = match self.collapsed_loop(region, node) {
                Some(l) => built[l].1.iter().copied().collect(),
                None => func.blocks[node.0 as usize]
                    .term
                    .successors()
                    .into_iter()
                    .collect(),
            };
            targets
                .into_iter()
                .filter(|&s| region.is_none_or(|r| s != self.header[r]))
                .filter_map(|s| self.node_in(region, s))
                .collect()
        };

        // Successors are popped from the back, so `succs[0]` finishes last
        // and is laid out right after its predecessor (the fallthrough).
        let mut postorder = Vec::new();
        visited[start.0 as usize] = mark;
        let mut stack: Vec<(BlockId, Succs)> = vec![(start, succ_nodes(start))];
        while let Some((node, succs)) = stack.last_mut() {
            if let Some(s) = succs.pop() {
                if visited[s.0 as usize] != mark {
                    visited[s.0 as usize] = mark;
                    let next = succ_nodes(s);
                    stack.push((s, next));
                }
            } else {
                postorder.push(*node);
                stack.pop();
            }
        }

        let mut order = Vec::with_capacity(postorder.len());
        for &node in postorder.iter().rev() {
            match self.collapsed_loop(region, node) {
                Some(l) => order.extend_from_slice(&built[l].0),
                None => order.push(node),
            }
        }
        order
    }

    /// The exit targets of loop `l` (successors outside it), in the order the
    /// enclosing region should prefer to lay them out right after the loop.
    ///
    /// Exits are listed in layout order, so the header's own exit (the
    /// `while cond:` / `for` exit or a top `break`) comes first and keeps
    /// the shape `[h] test → exit; body; Jump h; exit` that loop inversion
    /// expects.  When the loop's last block can itself fall through into an
    /// exit (a bottom `if c: break`), that exit is preferred instead.
    fn loop_exits(
        &self,
        func: &MirFn,
        l: usize,
        layout: &[BlockId],
        listed: &mut [usize],
    ) -> Vec<BlockId> {
        let mut exits = Vec::new();
        for &b in layout {
            for s in func.blocks[b.0 as usize].term.successors() {
                if listed[s.0 as usize] != l && !self.contains(l, s) {
                    listed[s.0 as usize] = l;
                    exits.push(s);
                }
            }
        }
        if let Some(&last) = layout.last()
            && let Some(s) = func.blocks[last.0 as usize]
                .term
                .successors()
                .into_iter()
                .find(|&s| !self.contains(l, s))
            && let Some(pos) = exits.iter().position(|&e| e == s)
        {
            exits[..=pos].rotate_right(1);
        }
        exits
    }
}

/// Replace `dom`'s block order with the loop-aware emission order described in
/// the module docs.  The dominator relation itself is order-independent and is
/// returned unchanged; `rpo` / `rpo_index` then describe the emission order.
pub(super) fn loop_aware_layout(func: &MirFn, mut dom: DominatorTree) -> DominatorTree {
    let Some(forest) = LoopForest::compute(func, &dom) else {
        return dom;
    };
    let n = func.blocks.len();
    let loops = forest.header.len();
    let mut visited = vec![usize::MAX; n];
    let mut listed = vec![usize::MAX; n];
    // Inner loops first: every child loop is laid out before its parent.
    let mut built: Vec<(Vec<BlockId>, Vec<BlockId>)> = Vec::with_capacity(loops);
    for l in 0..loops {
        let layout = forest.region_layout(func, Some(l), forest.header[l], &built, &mut visited, l);
        let exits = forest.loop_exits(func, l, &layout, &mut listed);
        built.push((layout, exits));
    }
    let Some(start) = forest.node_in(None, func.entry) else {
        return dom;
    };
    let order = forest.region_layout(func, None, start, &built, &mut visited, loops);

    // Every reachable block appears exactly once; keep the plain order if that
    // ever fails to hold rather than emit an incomplete function.
    debug_assert_eq!(order.len(), dom.rpo.len(), "layout must cover every block");
    if order.len() != dom.rpo.len() {
        return dom;
    }
    for (idx, &bb) in order.iter().enumerate() {
        dom.rpo_index[bb.0 as usize] = idx;
    }
    dom.rpo = order;
    dom
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::interpreter::Interpreter;
    use crate::mir::ir::{MirBlock, MirFn, MirInst, MirOp, Terminator, Val};
    use crate::mir::lower_ast::lower_ast_to_mir;
    use crate::mir::passes::run_mir_passes;
    use crate::mir::ssa::lower_fncode_to_mir;
    use crate::value::Value;

    /// The optimized MIR of the module and of every function nested in it.
    fn optimized_fns(src: &str) -> Vec<MirFn> {
        let (stmts, linenos) = Interpreter::parse_source_to_stmts_with_linenos(src).unwrap();
        let mut module = lower_ast_to_mir(&stmts, &linenos, "<layout-test>").unwrap();
        let mut fns: Vec<MirFn> = module
            .fn_protos
            .iter()
            .map(|proto| lower_fncode_to_mir(&proto.code))
            .collect();
        fns.push(std::mem::replace(
            &mut module,
            MirFn::empty_for_test("<moved>", 0),
        ));
        for f in &mut fns {
            run_mir_passes(f);
        }
        fns
    }

    /// Check the layout contract on `func`: the same blocks as the plain RPO,
    /// each after its immediate dominator, every non-back edge forward, and
    /// every natural loop one contiguous range opened by its header.
    fn assert_layout_contract(src: &str, func: &MirFn) {
        let plain = DominatorTree::compute(func);
        let layout = loop_aware_layout(func, plain.clone());
        let pos = &layout.rpo_index;
        let mut sorted_plain = plain.rpo.clone();
        let mut sorted_layout = layout.rpo.clone();
        sorted_plain.sort_by_key(|b| b.0);
        sorted_layout.sort_by_key(|b| b.0);
        assert_eq!(sorted_plain, sorted_layout, "{src}");
        for &b in &layout.rpo {
            if let Some(d) = plain.idom[b.0 as usize] {
                assert!(pos[d.0 as usize] < pos[b.0 as usize], "idom first: {src}");
            }
            for s in func.blocks[b.0 as usize].term.successors() {
                if pos[s.0 as usize] <= pos[b.0 as usize] {
                    assert!(plain.dominates(s, b), "only back-edges go backward: {src}");
                }
            }
        }
        let Some(forest) = LoopForest::compute(func, &plain) else {
            assert_eq!(
                layout.rpo, plain.rpo,
                "loop-free code keeps its order: {src}"
            );
            return;
        };
        for (l, &h) in forest.header.iter().enumerate() {
            let members: Vec<usize> = layout
                .rpo
                .iter()
                .filter(|&&b| forest.contains(l, b))
                .map(|b| pos[b.0 as usize])
                .collect();
            let first = pos[h.0 as usize];
            assert_eq!(members[0], first, "the header opens its loop: {src}");
            assert_eq!(
                members,
                (first..first + members.len()).collect::<Vec<_>>(),
                "loop headed by bb{} is contiguous: {src}",
                h.0
            );
        }
    }

    const SHAPES: &[&str] = &[
        // Top break followed by a tail (`test_while_true`).
        "n = 10\nacc = 0\nwhile True:\n    if n == 0:\n        break\n    acc += n\n    n -= 1\nassert acc == 55\nprint(acc)\n",
        // A break discovered on a branch the DFS reaches after its sibling.
        "def f(c):\n    i = 0\n    while True:\n        if c(i):\n            if i > 5:\n                break\n            i += 2\n        else:\n            i += 1\n    return i\n",
        // Returns, a bottom break, and `while ... else`.
        "def f(n):\n    i = 0\n    while i < n:\n        if i == 7:\n            return -1\n        i += 1\n        if i * i > 50:\n            break\n    else:\n        return 0\n    return i\n",
        // Nested loops: an inner top break with an outer tail and `continue`.
        "def f(n):\n    out = 0\n    for i in range(n):\n        j = 0\n        while True:\n            if j >= i:\n                break\n            if j == 3:\n                j += 2\n                continue\n            j += 1\n        if out > 100:\n            continue\n        out += j\n    return out\n",
        // A loop that only leaves through `return` or an exception.
        "def f(n):\n    i = 0\n    while True:\n        try:\n            if i > n:\n                raise ValueError(i)\n            i += 1\n        except KeyError:\n            return -1\n        finally:\n            n -= 1\n",
        // `with` and `try` around and inside loops, generators, comprehensions.
        "def g(xs):\n    for x in xs:\n        with open(x) as fh:\n            if not fh:\n                break\n            yield [c for c in fh if c]\n    try:\n        while xs:\n            xs.pop()\n    finally:\n        pass\n",
        // A loop whose header is the function's entry block.
        "def f():\n    while True:\n        if g():\n            return 1\n",
        // No loop at all.
        "def f(a):\n    if a:\n        return 1\n    return 2\n",
    ];

    #[test]
    fn every_loop_is_contiguous_and_forward_edges_stay_forward() {
        for src in SHAPES {
            for func in optimized_fns(src) {
                assert_layout_contract(src, &func);
            }
        }
    }

    #[test]
    fn top_break_exit_is_laid_out_after_the_loop_body() {
        let funcs = optimized_fns(SHAPES[0]);
        let module = funcs.last().unwrap();
        let layout = loop_aware_layout(module, DominatorTree::compute(module));
        let forest = LoopForest::compute(module, &layout).unwrap();
        assert_eq!(forest.header.len(), 1);
        let h = forest.header[0];
        let Terminator::Branch {
            then_bb, else_bb, ..
        } = module.blocks[h.0 as usize].term
        else {
            panic!("the header tests the break condition");
        };
        let pos = |b: BlockId| layout.rpo_index[b.0 as usize];
        // The body falls through from the header; the exit tail follows the
        // whole loop instead of sitting between the header and the body.
        assert!(!forest.contains(0, then_bb) && forest.contains(0, else_bb));
        assert_eq!(pos(else_bb), pos(h) + 1);
        let last_in_loop = layout
            .rpo
            .iter()
            .filter(|&&b| forest.contains(0, b))
            .map(|&b| pos(b))
            .max()
            .unwrap();
        assert_eq!(pos(then_bb), last_in_loop + 1);
    }

    fn block(id: u32, term: Terminator, preds: &[u32]) -> MirBlock {
        MirBlock {
            id: BlockId(id),
            params: Vec::new(),
            instrs: Vec::new(),
            term,
            term_lineno: 1,
            term_col_span: (0, 0, 0, 0),
            preds: preds.iter().map(|&p| BlockId(p)).collect(),
            exc_depth: 0,
        }
    }

    fn branch(cond: Val, then_bb: u32, else_bb: u32) -> Terminator {
        Terminator::Branch {
            cond,
            then_bb: BlockId(then_bb),
            then_args: Vec::new(),
            else_bb: BlockId(else_bb),
            else_args: Vec::new(),
        }
    }

    #[test]
    fn irreducible_control_flow_keeps_the_plain_order() {
        // bb0 enters the bb1 <-> bb2 cycle at both blocks, so neither
        // dominates the other.
        let mut f = MirFn::empty_for_test("irreducible", 0);
        let c = f.fresh_val();
        let none = f.fresh_val();
        let mut entry = block(0, branch(c, 1, 2), &[]);
        entry.instrs.push(MirInst {
            def: Some(c),
            op: MirOp::Const(Value::bool_(true)),
            lineno: 1,
            col_span: (0, 0, 0, 0),
        });
        entry.instrs.push(MirInst {
            def: Some(none),
            op: MirOp::Const(Value::none()),
            lineno: 1,
            col_span: (0, 0, 0, 0),
        });
        f.blocks.push(entry);
        f.blocks.push(block(1, branch(c, 2, 3), &[0, 2]));
        f.blocks.push(block(2, branch(c, 1, 3), &[0, 1]));
        f.blocks.push(block(3, Terminator::Return(none), &[1, 2]));
        let plain = DominatorTree::compute(&f);
        assert!(LoopForest::compute(&f, &plain).is_none());
        assert_eq!(loop_aware_layout(&f, plain.clone()).rpo, plain.rpo);
    }
}
