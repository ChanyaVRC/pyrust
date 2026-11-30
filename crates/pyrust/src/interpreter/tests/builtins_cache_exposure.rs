// Issue #3561: handing out a live alias of `builtins.__dict__` permanently
// saturates the canonical builtins module's mutation token, so every builtin
// `LoadGlobal` misses its cache for the rest of the process.  Common stdlib
// imports and `typing.get_type_hints` must not expose it behind the user's
// back; only an explicit Python-level read may.

fn builtins_cache_enabled() -> bool {
    canonical_builtins()
        .borrow()
        .mutation_state()
        .cache_version()
        .is_some()
}

fn assert_builtins_cache_survives(src: &'static str) {
    on_fresh_runtime_thread(move || {
        assert!(builtins_cache_enabled(), "fresh runtime starts cacheable");
        let _interpreter = run_program(src);
        assert!(
            builtins_cache_enabled(),
            "running {src:?} must keep the builtin LoadGlobal cache enabled"
        );
    });
}

#[test]
fn import_typing_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives(
        "import typing\nT = typing.TypeVar('T')\nP = typing.ParamSpec('P')\n",
    );
}

#[test]
fn import_dataclasses_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives(
        "import dataclasses\n@dataclasses.dataclass\nclass D:\n    x: int = 0\nD(1)\n",
    );
}

#[test]
fn import_inspect_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives("import inspect\n");
}

#[test]
fn import_traceback_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives(
        "import traceback\ntry:\n    1 / 0\nexcept ZeroDivisionError:\n    text = traceback.format_exc()\n",
    );
}

#[test]
fn get_type_hints_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives(
        "import typing\nclass B:\n    a: int\nclass C(B):\n    b: 'str'\n\
         hints = typing.get_type_hints(C)\nassert hints == {'a': int, 'b': str}, hints\n",
    );
}

#[test]
fn getframe_without_f_builtins_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives("import sys\nf = sys._getframe()\ncode = f.f_code\n");
}

/// Reading `f_builtins` still yields the exact live `builtins.__dict__`, and
/// that explicit exposure still disables the cache so aliased writes are seen.
#[test]
fn reading_f_builtins_still_exposes_live_builtins_dict() {
    on_fresh_runtime_thread(|| {
        let interpreter = run_program(
            "import sys, builtins\nf = sys._getframe()\nsame = f.f_builtins is builtins.__dict__\n\
             stable = f.f_builtins is f.f_builtins\nf.f_builtins['_probe_3561'] = 7\n\
             seen = _probe_3561 == 7\ndel f.f_builtins['_probe_3561']\n",
        );
        assert!(global_is_true(&interpreter, "same"));
        assert!(global_is_true(&interpreter, "stable"));
        assert!(global_is_true(&interpreter, "seen"));
        assert!(!builtins_cache_enabled());
    });
}

/// Builtins mutations stay visible immediately after `import typing` keeps the
/// builtin lookup cache alive.
#[test]
fn builtins_mutations_after_import_typing_take_effect_immediately() {
    on_fresh_runtime_thread(|| {
        let interpreter = run_program(
            "import typing, builtins\ndef probe():\n    return len([1, 2])\n\
             before = probe()\nsaved = builtins.len\nbuiltins.len = lambda xs: 99\n\
             patched = probe()\ndel builtins.len\ntry:\n    probe()\nexcept NameError:\n    \
             missing = True\nelse:\n    missing = False\nbuiltins.len = saved\nafter = probe()\n",
        );
        assert_eq!(
            interpreter.lookup_name("before").unwrap(),
            Some(Value::int(2))
        );
        assert_eq!(
            interpreter.lookup_name("patched").unwrap(),
            Some(Value::int(99))
        );
        assert!(global_is_true(&interpreter, "missing"));
        assert_eq!(
            interpreter.lookup_name("after").unwrap(),
            Some(Value::int(2))
        );
        assert!(builtins_cache_enabled());
    });
}

/// A class that claims `builtins` as its module and carries annotations still
/// evaluates them against the real `builtins.__dict__` (CPython semantics).
#[test]
fn get_type_hints_evaluates_annotations_of_builtins_module_classes() {
    on_fresh_runtime_thread(|| {
        let interpreter = run_program(
            "import typing\nclass C:\n    x: 'int'\nC.__module__ = 'builtins'\n\
             ok = typing.get_type_hints(C) == {'x': int}\n",
        );
        assert!(global_is_true(&interpreter, "ok"));
    });
}
