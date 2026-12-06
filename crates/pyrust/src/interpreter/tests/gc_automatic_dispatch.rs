// U14e (#3877): an allocation past `gc.get_threshold()[0]` marks an automatic
// collection due, the allocation instruction arms `VM_HOOK_GC`, and the next
// instruction boundary runs it. Neither the hook bit nor the core's due flag
// may stay set afterwards, or every instruction would divert into the cold
// dispatcher.

/// `VM_HOOK_GC` (`runtime/vm/hooks.rs`).
const GC_HOOK_BIT: u8 = 1 << 5;

fn eval_int(interp: &mut Interpreter, expr: &str) -> i64 {
    interp
        .eval_source(expr, None, None)
        .unwrap()
        .as_int()
        .expect("an int")
}

#[test]
fn automatic_collection_runs_from_the_vm_hook_and_disarms() {
    let mut interp = Interpreter::default();
    interp
        .exec_source(
            concat!(
                "import gc\n",
                "class Node: pass\n",
                "def churn(n):\n",
                "    for _ in range(n):\n",
                "        a = Node()\n",
                "        a.me = a\n",
                "gc.collect()\n",
                "before = gc.get_stats()[0]['collections']\n",
                "churn(3000)\n",
                "ran = gc.get_stats()[0]['collections'] - before\n",
                "live = sum(1 for o in gc.get_objects() if type(o) is Node)\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert!(
        eval_int(&mut interp, "ran") >= 3,
        "3000 tracked allocations pass threshold 700 at least 4 times"
    );
    assert!(
        eval_int(&mut interp, "live") < 1000,
        "only cycles made since the last collection (and the few survivors \
         promoted to generation 1) are left"
    );
    assert_eq!(interp.vm_hooks_flags & GC_HOOK_BIT, 0);
    assert!(!pyrust_core::gc_collection_pending());
}

#[test]
fn automatic_collection_respects_disable_and_zero_threshold() {
    let mut interp = Interpreter::default();
    interp
        .exec_source(
            concat!(
                "import gc\n",
                "class Node: pass\n",
                "def churn(n):\n",
                "    for _ in range(n):\n",
                "        a = Node()\n",
                "        a.me = a\n",
                "gc.collect()\n",
                "gc.disable()\n",
                "before = sum(s['collections'] for s in gc.get_stats())\n",
                "churn(3000)\n",
                "gc.enable()\n",
                "gc.set_threshold(0)\n",
                "churn(3000)\n",
                "ran = sum(s['collections'] for s in gc.get_stats()) - before\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert_eq!(eval_int(&mut interp, "ran"), 0);
    assert_eq!(interp.vm_hooks_flags & GC_HOOK_BIT, 0);
    assert!(!pyrust_core::gc_collection_pending());

    // Restoring the threshold collects at the next allocation: the young
    // count is far past it.
    interp
        .exec_source(
            concat!(
                "gc.set_threshold(700, 10, 10)\n",
                "churn(1)\n",
                "ran = sum(s['collections'] for s in gc.get_stats()) - before\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert_eq!(eval_int(&mut interp, "ran"), 1);
    assert_eq!(interp.vm_hooks_flags & GC_HOOK_BIT, 0);
}
