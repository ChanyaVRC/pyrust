// Issue #3859: `sys.monitoring` dispatch costs the VM nothing until some tool
// both enables an event (globally or for a code object) and registers a
// callback for it; only then is the `VM_HOOK_MONITOR` bit armed.

/// `VM_HOOK_MONITOR` (`runtime/vm/hooks.rs`).
const MONITOR_HOOK_BIT: u8 = 1 << 7;

fn monitor_hook_armed(interp: &Interpreter) -> bool {
    interp.vm_hooks_flags & MONITOR_HOOK_BIT != 0
}

#[test]
fn monitoring_arms_vm_hook_only_for_enabled_events_with_callbacks() {
    let mut interp = Interpreter::default();
    interp
        .exec_source(
            concat!(
                "import sys\n",
                "M = sys.monitoring\n",
                "M.use_tool_id(4, 'arm-test')\n",
                "M.set_events(4, M.events.LINE)\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert!(
        !monitor_hook_armed(&interp),
        "an enabled event without a callback must not arm the VM"
    );

    interp
        .exec_source(
            concat!(
                "seen = []\n",
                "M.register_callback(4, M.events.PY_START, ",
                "lambda code, offset: seen.append(code.co_name))\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert!(
        !monitor_hook_armed(&interp),
        "a callback for an event no tool enabled must not arm the VM"
    );

    interp
        .exec_source(
            "M.register_callback(4, M.events.LINE, lambda code, line: None)\n",
            None,
            None,
        )
        .unwrap();
    assert!(monitor_hook_armed(&interp));

    interp
        .exec_source("M.set_events(4, 0)\n", None, None)
        .unwrap();
    assert!(
        !monitor_hook_armed(&interp),
        "clearing the event set must disarm the VM"
    );

    interp
        .exec_source(
            concat!(
                "def f():\n",
                "    return 1\n",
                "M.set_local_events(4, f.__code__, M.events.PY_START)\n",
                "armed_value = f()\n",
                "M.set_local_events(4, f.__code__, 0)\n",
                "f()\n",
                "only_once = seen == ['f']\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert!(!monitor_hook_armed(&interp));
    assert_eq!(
        interp.lookup_name("only_once").unwrap(),
        Some(Value::bool_(true))
    );
}

#[test]
fn monitoring_callbacks_run_with_the_hook_disarmed() {
    // CPython's `tstate->tracing`: no event fires for code a callback runs,
    // and the VM hook comes back once the callback returns.
    let mut interp = Interpreter::default();
    interp
        .exec_source(
            concat!(
                "import sys\n",
                "M = sys.monitoring\n",
                "M.use_tool_id(4, 'reentrancy-test')\n",
                "names = []\n",
                "def helper():\n",
                "    return 2\n",
                "def callback(code, offset):\n",
                "    names.append(code.co_name)\n",
                "    helper()\n",
                "def target():\n",
                "    return helper()\n",
                "M.register_callback(4, M.events.PY_START, callback)\n",
                "M.set_events(4, M.events.PY_START)\n",
                "target()\n",
                "observed = names == ['target', 'helper']\n",
            ),
            None,
            None,
        )
        .unwrap();
    assert!(monitor_hook_armed(&interp));
    // (This source's own `<module>` code reports `PY_START` too.)
    interp
        .exec_source("M.set_events(4, 0)\n", None, None)
        .unwrap();
    assert!(!monitor_hook_armed(&interp));
    assert_eq!(
        interp.lookup_name("observed").unwrap(),
        Some(Value::bool_(true))
    );
}
