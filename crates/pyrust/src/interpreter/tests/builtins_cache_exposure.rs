// Issue #3561: common stdlib imports and `typing.get_type_hints` must not
// expose `builtins.__dict__` behind the user's back.  Issue #3593: an explicit
// Python-level read (`vars(builtins)`, `builtins.__dict__`, `f_builtins`) no
// longer saturates the canonical builtins module's mutation token either: the
// exposed dict is tracked at the storage boundary, so the builtin
// `LoadGlobal` cache stays enabled while it is only read and misses (then
// re-caches) immediately after any mutation through any alias.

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
/// aliased writes through it are seen immediately; since #3593 the exposure
/// itself no longer disables the cache.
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
        assert!(builtins_cache_enabled());
    });
}

/// Issue #3593: every read-only way of exposing `builtins.__dict__` keeps the
/// canonical builtins mutation token cacheable.
#[test]
fn read_only_builtins_dict_exposure_keeps_builtins_cache_enabled() {
    assert_builtins_cache_survives(
        "import builtins, sys\nitems = list(vars(builtins).items())\n\
         d = builtins.__dict__\nn = len(d)\nhas = 'len' in d\nk = list(d)\n\
         fb = sys._getframe().f_builtins\nsame = fb is d and vars(builtins) is d\n\
         assert same and has and n == len(items)\n",
    );
}

/// The `LoadGlobal` entry `probe` holds for `len`, as
/// `(provider_version, matches_canonical_builtins)`.
fn probe_len_builtin_entry(interpreter: &Interpreter) -> Option<(u64, bool)> {
    match load_global_entry(interpreter, "probe", "len") {
        GlobalCacheEntry::BuiltinModule {
            provider_state,
            provider_version,
            ..
        } => Some((
            provider_version,
            provider_state.same_provider(&canonical_builtins().borrow().mutation_state()),
        )),
        _ => None,
    }
}

/// Issue #3593: after a read-only `vars(builtins)` a hot builtin load stays
/// cached, every mutation path of the exposed dict (and of the module itself)
/// advances the token and is observed by the very next call, and the site
/// re-caches cleanly at the new version afterwards.
#[test]
fn exposed_builtins_dict_mutations_invalidate_and_recache_load_global() {
    on_fresh_runtime_thread(|| {
        let mut interpreter = run_program(
            "import builtins\nxs = [1, 2]\norig_len = len\nfake = lambda xs: 7\n\
             def probe():\n    total = 0\n    for _ in range(20):\n        total += len(xs)\n    return total\n\
             items = list(vars(builtins).items())\nd = builtins.__dict__\nr = probe()\nr = probe()\n",
        );
        let state = canonical_builtins().borrow().mutation_state();
        let mut version = state
            .cache_version()
            .expect("read-only exposure keeps the builtins token cacheable");
        assert_eq!(probe_len_builtin_entry(&interpreter), Some((version, true)));

        // (mutation, expected `probe()` result right after it)
        let steps: &[(&str, i64)] = &[
            ("d['len'] = fake", 140),
            ("del d['len']\nd['len'] = orig_len", 40),
            ("d.update(len=fake)", 140),
            ("d.pop('len')\nd.setdefault('len', orig_len)", 40),
            ("d |= {'len': fake}", 140),
            ("builtins.len = orig_len", 40),
            ("builtins.len = fake", 140),
            ("del builtins.len\nbuiltins.len = orig_len", 40),
            ("d['_tmp_3593'] = 1\nd.popitem()", 40),
            ("saved = dict(d)\nd.clear()\nd.update(saved)", 40),
            ("d.update([('len', fake)])", 140),
            (
                "d.update({'len': orig_len, 1: 'non-str key'})\ndel d[1]",
                40,
            ),
        ];
        for &(mutation, expected) in steps {
            interpreter
                .exec_source(&format!("{mutation}\nr = probe()\n"), None, None)
                .unwrap_or_else(|error| panic!("{mutation:?} failed: {error:?}"));
            assert_eq!(
                interpreter.lookup_name("r").unwrap(),
                Some(Value::int(expected)),
                "{mutation:?} must be observed by the next builtin load"
            );
            let now = state
                .cache_version()
                .unwrap_or_else(|| panic!("{mutation:?} must not saturate the builtins token"));
            assert!(
                now > version,
                "{mutation:?} must advance the builtins token"
            );
            version = now;
            assert_eq!(
                probe_len_builtin_entry(&interpreter),
                Some((version, true)),
                "probe must re-cache its len load after {mutation:?}"
            );
        }
    });
}

/// Issue #3593: a deleted builtin reached through the exposed dict raises
/// `NameError` at the next hot load, and restoring it is seen immediately.
#[test]
fn exposed_builtins_dict_delete_is_observed_by_hot_load() {
    on_fresh_runtime_thread(|| {
        let interpreter = run_program(
            "import builtins\nd = vars(builtins)\nsaved = d['abs']\n\
             def probe(i):\n    return abs(i)\n\
             before = [probe(-i) for i in range(10)][-1]\ndel d['abs']\n\
             try:\n    probe(-1)\nexcept NameError:\n    missing = True\nelse:\n    missing = False\n\
             d['abs'] = saved\nafter = probe(-3)\n",
        );
        assert_eq!(
            interpreter.lookup_name("before").unwrap(),
            Some(Value::int(9))
        );
        assert!(global_is_true(&interpreter, "missing"));
        assert_eq!(
            interpreter.lookup_name("after").unwrap(),
            Some(Value::int(3))
        );
        assert!(builtins_cache_enabled());
    });
}

/// A custom `__builtins__` dict in explicit globals stays authoritative and
/// uncached, even when it is the exposed `builtins.__dict__` itself.
#[test]
fn custom_builtins_dict_override_stays_authoritative() {
    on_fresh_runtime_thread(|| {
        let interpreter = run_program(
            "import builtins\nsrc = 'def probe():\\n    return len([1])\\nfirst = probe()\\n'\n\
             custom = {'len': lambda xs: 5}\nns = {'__builtins__': custom}\nexec(src, ns)\n\
             custom['len'] = lambda xs: 6\nsecond = ns['probe']()\n\
             shared = {'__builtins__': builtins.__dict__}\nexec(src, shared)\n\
             builtins.__dict__['len'] = lambda xs: 8\nthird = shared['probe']()\n",
        );
        let ns = interpreter.lookup_name("ns").unwrap().unwrap();
        let first = ns
            .dict_with(|dict| dict.get(&StrKey("first")).cloned())
            .flatten();
        assert_eq!(first, Some(Value::int(5)));
        assert_eq!(
            interpreter.lookup_name("second").unwrap(),
            Some(Value::int(6))
        );
        assert_eq!(
            interpreter.lookup_name("third").unwrap(),
            Some(Value::int(8))
        );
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

/// Issue #4014: `-OO` strips function docstrings to `None` on every repeated
/// closure creation, while normal mode shares one docstring `Value` per
/// `FnProto` without letting per-function mutations leak to siblings.
#[test]
fn make_function_docstring_sharing_and_oo_stripping_4014() {
    on_fresh_runtime_thread(|| {
        let src = "\
def mk():
    def inner():
        'a long docstring shared across closures in issue 4014'
        return 1
    return inner

f1 = mk()
f2 = mk()
same_identity = f1.__doc__ is f2.__doc__
doc_is_none = f1.__doc__ is None and f2.__doc__ is None
f1.__doc__ = 'edited'
sibling_intact = f2.__doc__ == mk().__doc__ and f2.__doc__ is mk().__doc__
";
        let normal = run_program(src);
        assert!(global_is_true(&normal, "same_identity"));
        assert!(!global_is_true(&normal, "doc_is_none"));
        assert!(global_is_true(&normal, "sibling_intact"));

        let tokens = Lexer::new(src).unwrap().into_tokens();
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut oo_interp = Interpreter::default();
        let config = RuntimeConfig {
            optimize: 2,
            ..Default::default()
        };
        oo_interp.set_runtime_config(config);
        oo_interp.exec_program(&program, false).unwrap();
        assert!(global_is_true(&oo_interp, "doc_is_none"));
        assert!(global_is_true(&oo_interp, "same_identity"));
    });
}
