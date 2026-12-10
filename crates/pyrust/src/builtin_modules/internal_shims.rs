//! Declarative macros generating thin native-Rust `_*` internal C-extension
//! compatibility shims (issue #3250).
//!
//! Each generated shim re-exports the public/internal surface of its existing
//! PyRust stdlib counterpart on first import (via `post_load_init`), keeping
//! exact object identity (`_collections.deque is collections.deque`, etc.) and
//! deterministic insertion-ordered `__dict__` iteration.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_registry::ModuleRegs;
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyIndex, PyNumber, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter, lookup_exc_class};
use crate::value::{PyDict, PyKey, PyModule, PySet, Value, ValueKind};

const SKIP_DUNDERS: &[&str] = &[
    "__name__",
    "__doc__",
    "__package__",
    "__loader__",
    "__spec__",
    "__file__",
    "__path__",
    "__all__",
    "__cached__",
    "__builtins__",
];

fn call_positional(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

/// Copy every non-dunder attribute from `src_module_name` into `dest` in exact
/// insertion order without overwriting attributes already defined on `dest`.
fn copy_all_from(
    interp: &mut Interpreter,
    src_module_name: &str,
    dest: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let src_val = interp.load_module(src_module_name)?;
    let ValueKind::PyModule(src_rc) = src_val.kind() else {
        return Ok(());
    };
    let snapshot = src_rc.borrow().attrs_snapshot();
    let mut dst = dest.borrow_mut();
    for (k, v) in snapshot {
        if SKIP_DUNDERS.contains(&k.as_str()) {
            continue;
        }
        if dst.get_attr_value(&k).is_none() {
            dst.insert_attr(k, v);
        }
    }
    Ok(())
}

/// Copy specific named attributes from `src_module_name` into `dest`.
fn copy_selected_from(
    interp: &mut Interpreter,
    src_module_name: &str,
    names: &[&str],
    dest: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let src_val = interp.load_module(src_module_name)?;
    for &name in names {
        if let Ok(v) = interp.get_attr(&src_val, name) {
            let mut dst = dest.borrow_mut();
            if dst.get_attr_value(name).is_none() {
                dst.insert_attr(name.to_string(), v);
            }
        }
    }
    Ok(())
}

/// Copy `(dest_name, src_name)` attribute aliases from `src_module_name` into `dest`.
fn copy_aliases_from(
    interp: &mut Interpreter,
    src_module_name: &str,
    pairs: &[(&str, &str)],
    dest: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let src_val = interp.load_module(src_module_name)?;
    for &(dst_name, src_name) in pairs {
        if let Ok(v) = interp.get_attr(&src_val, src_name) {
            dest.borrow_mut().insert_attr(dst_name.to_string(), v);
        }
    }
    Ok(())
}

/// Wichura's Algorithm AS 241 for the inverse normal cumulative distribution
/// function, matching CPython 3.12's `_statistics._normal_dist_inv_cdf`
/// (`Modules/_statisticsmodule.c`): only `p` is range-checked; `sigma` is used
/// as given (`NormalDist(mu, 0.0).inv_cdf(p)` returns `mu`).
pub(crate) fn normal_dist_inv_cdf(p: f64, mu: f64, sigma: f64) -> Result<f64> {
    if p <= 0.0 || p >= 1.0 {
        return Err(PyError::named(
            "ValueError",
            "inv_cdf undefined for these parameters",
        ));
    }
    let q = p - 0.5;
    let x = if q.abs() <= 0.425 {
        let r = 0.180625 - q * q;
        let num = (((((((2.509_080_928_730_122_7e3 * r + 3.343_057_558_358_813e4) * r
            + 6.726_577_092_700_87e4)
            * r
            + 4.592_195_393_154_987e4)
            * r
            + 1.373_169_376_550_946e4)
            * r
            + 1.971_590_950_306_551_3e3)
            * r
            + 1.331_416_678_917_843_8e2)
            * r
            + 3.387_132_872_796_366_6)
            * q;
        let den = ((((((5.226_495_278_852_854e3 * r + 2.872_908_573_572_194_3e4) * r
            + 3.930_789_580_009_271e4)
            * r
            + 2.121_379_430_158_659_7e4)
            * r
            + 5.394_196_021_424_751e3)
            * r
            + 6.871_870_074_920_579e2)
            * r
            + 4.231_333_070_160_091e1)
            * r
            + 1.0;
        num / den
    } else {
        let mut r = if q <= 0.0 { p } else { 1.0 - p };
        r = (-r.ln()).sqrt();
        let val = if r <= 5.0 {
            let r = r - 1.6;
            let num = ((((((7.745_450_142_783_414e-4 * r + 2.272_384_498_926_918_4e-2) * r
                + 2.417_807_251_774_506e-1)
                * r
                + 1.270_458_252_452_368_4)
                * r
                + 3.647_848_324_763_204_6)
                * r
                + 5.769_497_221_460_691)
                * r
                + 4.630_337_846_156_546)
                * r
                + 1.423_437_110_749_683_5;
            let den = ((((((1.050_750_071_644_416_8e-9 * r + 5.475_938_084_995_345e-4) * r
                + 1.519_866_656_361_645_7e-2)
                * r
                + 1.481_039_764_274_800_8e-1)
                * r
                + 6.897_673_349_851e-1)
                * r
                + 1.676_384_830_183_803_8)
                * r
                + 2.053_191_626_637_759)
                * r
                + 1.0;
            num / den
        } else {
            let r = r - 5.0;
            let num = ((((((2.010_334_399_292_288_1e-7 * r + 2.711_555_568_743_487_6e-5) * r
                + 1.242_660_947_388_078_4e-3)
                * r
                + 2.653_218_952_657_612_3e-2)
                * r
                + 2.965_605_718_285_048_7e-1)
                * r
                + 1.784_826_539_917_291_3)
                * r
                + 5.463_784_911_164_114)
                * r
                + 6.657_904_643_501_103;
            let den = ((((((2.044_263_103_389_939_7e-15 * r + 1.421_511_758_316_446e-7) * r
                + 1.846_318_317_510_054_8e-5)
                * r
                + 7.868_691_311_456_133e-4)
                * r
                + 1.487_536_129_085_061_5e-2)
                * r
                + 1.369_298_809_227_358e-1)
                * r
                + 5.998_322_065_558_88e-1)
                * r
                + 1.0;
            num / den
        };
        if q < 0.0 { -val } else { val }
    };
    Ok(mu + x * sigma)
}

// ── Shims with Native Extra Functions ────────────────────────────────────────

pub mod _thread {
    use super::*;
    pyrust_module_identity!("_thread");

    pyrust_module! {
        fn _count() -> Result<Value> {
            Ok(Value::int(
                _interp.cold.gil_state.active_worker_count_val() as i64,
            ))
        }

        fn daemon_threads_allowed() -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(true))
        }

        fn _is_main_interpreter() -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(true))
        }

        fn exit() -> Result<Value> {
            let _ = _interp;
            Err(PyError::named("SystemExit", ""))
        }

        fn exit_thread() -> Result<Value> {
            let _ = _interp;
            Err(PyError::named("SystemExit", ""))
        }

        fn interrupt_main(#[default(2i64.into())] _signum: PyIndex) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named("KeyboardInterrupt", ""))
        }

    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        // The native `threading` module carries the C-level `_thread`
        // objects (`lock`, `RLock`, `_local`, `_excepthook`,
        // `_ExceptHookArgs`, `_set_sentinel`, ...); expose them here under
        // their `_thread` names.
        copy_selected_from(
            interp,
            "threading",
            &[
                "TIMEOUT_MAX",
                "get_ident",
                "get_native_id",
                "stack_size",
                "_set_sentinel",
            ],
            module,
        )?;
        copy_aliases_from(
            interp,
            "threading",
            &[
                ("start_new_thread", "_start_new_thread"),
                ("start_new", "_start_new_thread"),
                ("allocate_lock", "_allocate_lock"),
                ("allocate", "_allocate_lock"),
                ("RLock", "_CRLock"),
                ("_local", "local"),
                ("_excepthook", "excepthook"),
                ("_ExceptHookArgs", "ExceptHookArgs"),
            ],
            module,
        )?;
        let th_mod = interp.load_module("threading")?;
        let allocate = interp.get_attr(&th_mod, "_allocate_lock")?;
        let lock = call_positional(interp, allocate, &[])?;
        let lock_type = interp.get_attr(&lock, "__class__")?;
        module
            .borrow_mut()
            .insert_attr("LockType".to_string(), lock_type);
        if let Some(rt_err) = lookup_exc_class("RuntimeError") {
            module
                .borrow_mut()
                .insert_attr("error".to_string(), Value::py_class(rt_err));
        }
        Ok(())
    }
}

pub mod _abc {
    use super::*;
    pyrust_module_identity!("_abc");

    pyrust_module! {
        fn _reset_caches(#[positional_only] _cls: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn _reset_registry(#[positional_only] _cls: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_all_from(interp, "abc", module)
    }
}

pub mod _collections {
    use super::*;
    pyrust_module_identity!("_collections");

    pyrust_module! {
        fn _count_elements(
            #[positional_only] mapping: PyValueRef<'_>,
            #[positional_only] iterable: PyValueRef<'_>,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(iterable.0)?;
            let get_fn = _interp.get_attr(mapping.0, "get")?;
            let setitem_fn = _interp.get_attr(mapping.0, "__setitem__")?;
            for elem in items {
                let cur =
                    call_positional(_interp, get_fn.clone(), &[elem.clone(), Value::int(0)])?;
                let next_val = if let Some(n) = cur.as_int() {
                    Value::int(n + 1)
                } else {
                    let add_fn = _interp.get_attr(&cur, "__add__")?;
                    call_positional(_interp, add_fn, &[Value::int(1)])?
                };
                call_positional(_interp, setitem_fn.clone(), &[elem, next_val])?;
            }
            Ok(Value::none())
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_selected_from(
            interp,
            "collections",
            &[
                "deque",
                "defaultdict",
                "OrderedDict",
                "_deque_iterator",
                "_tuplegetter",
            ],
            module,
        )
    }
}

pub mod _struct {
    use super::*;
    pyrust_module_identity!("_struct");

    pyrust_module! {
        fn _clearcache() -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_all_from(interp, "struct", module)
    }
}

pub mod _json {
    use super::*;
    pyrust_module_identity!("_json");

    pyrust_module! {
        constants {
            "__doc__" => Value::string("json speedups\n"),
        }
    }

    /// `_json` is the accelerator the native `json` package already is: bind
    /// the very objects `json.encoder`, `json.scanner` and `json.decoder`
    /// import from it in CPython (`c_encode_basestring`, `c_make_scanner`,
    /// `c_scanstring`, ...).
    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        for (name, source, attr) in [
            ("encode_basestring", "json.encoder", "c_encode_basestring"),
            (
                "encode_basestring_ascii",
                "json.encoder",
                "c_encode_basestring_ascii",
            ),
            ("make_encoder", "json.encoder", "c_make_encoder"),
            ("make_scanner", "json.scanner", "c_make_scanner"),
            ("scanstring", "json.decoder", "c_scanstring"),
        ] {
            let source = interp.load_module(source)?;
            let value = interp.get_attr(&source, attr)?;
            module.borrow_mut().insert_attr(name.to_string(), value);
        }
        Ok(())
    }
}

pub mod _sre {
    use super::*;
    pyrust_module_identity!("_sre");

    pyrust_module! {
        constants {
            "CODESIZE" => Value::int(4),
            "MAGIC" => Value::int(20221023),
            "MAXREPEAT" => Value::int(4294967295),
            "MAXGROUPS" => Value::int(1073741823),
            "copyright" => Value::string(" SRE 2.2.2 Copyright (c) 1997-2002 by Secret Labs AB "),
        }

        fn getcodesize() -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(4))
        }

        fn ascii_tolower(#[positional_only] c: PyIndex) -> Result<Value> {
            let _ = _interp;
            let cp = c.expect_i64(FN_NAME, "c")?;
            let res = if (b'A' as i64..=b'Z' as i64).contains(&cp) {
                cp + 32
            } else {
                cp
            };
            Ok(Value::int(res))
        }

        fn ascii_iscased(#[positional_only] c: PyIndex) -> Result<Value> {
            let _ = _interp;
            let cp = c.expect_i64(FN_NAME, "c")?;
            let res = (b'A' as i64..=b'Z' as i64).contains(&cp)
                || (b'a' as i64..=b'z' as i64).contains(&cp);
            Ok(Value::bool_(res))
        }

        fn unicode_tolower(#[positional_only] c: PyIndex) -> Result<Value> {
            let _ = _interp;
            let cp = c.expect_i64(FN_NAME, "c")?;
            // The same mapping the native `re` engine folds case with.
            let res = u32::try_from(cp)
                .map(|ch| i64::from(crate::builtin_modules::re_mod::unicode::lower_unicode(ch)))
                .unwrap_or(cp);
            Ok(Value::int(res))
        }

        fn unicode_iscased(#[positional_only] c: PyIndex) -> Result<Value> {
            let _ = _interp;
            let cp = c.expect_i64(FN_NAME, "c")?;
            let res = u32::try_from(cp)
                .is_ok_and(crate::builtin_modules::re_mod::unicode::unicode_iscased);
            Ok(Value::bool_(res))
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_all_from(interp, "re", module)
    }
}

pub mod _warnings {
    use super::*;
    pyrust_module_identity!("_warnings");

    pyrust_module! {
        constants {
            "_defaultaction" => Value::string("default"),
            "_onceregistry" => Value::dict(PyDict::default()),
        }

        fn _filters_mutated() -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_selected_from(
            interp,
            "warnings",
            &["warn", "warn_explicit", "filters"],
            module,
        )
    }
}

pub mod _hashlib {
    use super::*;
    pyrust_module_identity!("_hashlib");

    pyrust_module! {
        exception UnsupportedDigestmodError(ValueError);

        fn get_fips_mode() -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(0))
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_selected_from(interp, "hashlib", &["new", "pbkdf2_hmac", "scrypt"], module)?;
        copy_aliases_from(
            interp,
            "hashlib",
            &[
                ("openssl_md5", "md5"),
                ("openssl_sha1", "sha1"),
                ("openssl_sha224", "sha224"),
                ("openssl_sha256", "sha256"),
                ("openssl_sha384", "sha384"),
                ("openssl_sha512", "sha512"),
                ("openssl_sha3_224", "sha3_224"),
                ("openssl_sha3_256", "sha3_256"),
                ("openssl_sha3_384", "sha3_384"),
                ("openssl_sha3_512", "sha3_512"),
                ("openssl_shake_128", "shake_128"),
                ("openssl_shake_256", "shake_256"),
            ],
            module,
        )?;
        copy_aliases_from(
            interp,
            "hmac",
            &[
                ("compare_digest", "compare_digest"),
                ("HMAC", "HMAC"),
                ("hmac_new", "new"),
                ("hmac_digest", "digest"),
            ],
            module,
        )?;
        let hl = interp.load_module("hashlib")?;
        if let Ok(algos) = interp.get_attr(&hl, "algorithms_guaranteed")
            && let Ok(fs) = call_positional(interp, Value::builtin_function("frozenset"), &[algos])
        {
            module
                .borrow_mut()
                .insert_attr("openssl_md_meth_names".to_string(), fs);
        }
        if let Ok(md5_fn) = interp.get_attr(&hl, "md5")
            && let Ok(h) = call_positional(interp, md5_fn, &[])
            && let Ok(cls) = call_positional(interp, Value::builtin_function("type"), &[h])
        {
            module.borrow_mut().insert_attr("HASH".to_string(), cls);
        }
        if let Ok(shake_fn) = interp.get_attr(&hl, "shake_128")
            && let Ok(h) = call_positional(interp, shake_fn, &[])
            && let Ok(cls) = call_positional(interp, Value::builtin_function("type"), &[h])
        {
            module.borrow_mut().insert_attr("HASHXOF".to_string(), cls);
        }
        Ok(())
    }
}

pub mod _typing {
    use super::*;
    pyrust_module_identity!("_typing");

    pyrust_module! {
        fn _idfunc(#[positional_only] x: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(x.0.clone())
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_selected_from(
            interp,
            "typing",
            &[
                "Generic",
                "ParamSpec",
                "ParamSpecArgs",
                "ParamSpecKwargs",
                "TypeAliasType",
                "TypeVar",
                "TypeVarTuple",
            ],
            module,
        )
    }
}

pub mod _opcode {
    use super::*;
    pyrust_module_identity!("_opcode");

    pyrust_module! {
        fn get_specialization_stats() -> Result<Value> {
            let _ = _interp;
            Ok(Value::dict(PyDict::default()))
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        copy_selected_from(interp, "opcode", &["stack_effect"], module)
    }
}

pub mod _statistics {
    use super::*;
    pyrust_module_identity!("_statistics");

    pyrust_module! {
        fn _normal_dist_inv_cdf(
            #[positional_only] p: PyNumber,
            #[positional_only] mu: PyNumber,
            #[positional_only] sigma: PyNumber,
        ) -> Result<Value> {
            let _ = _interp;
            let res = normal_dist_inv_cdf(p.as_f64(), mu.as_f64(), sigma.as_f64())?;
            Ok(Value::float(res))
        }
    }

    pub(crate) fn init_shim(
        interp: &mut Interpreter,
        module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        // The C `_statistics` module holds only `_normal_dist_inv_cdf`;
        // `statistics` imports it from here, not the other way around.
        let _ = (interp, module);
        Ok(())
    }
}

// ── Declarative Macro for Thin Pure Re-Export Shims ──────────────────────────

macro_rules! define_reexport_shims {
    (
        $(
            $mod_ident:ident {
                $( constants { $($const_key:literal => $const_val:expr),* $(,)? } )?
                init($interp:ident, $module:ident) $init_block:block
            }
        ),* $(,)?
    ) => {
        $(
            pub mod $mod_ident {
                #[allow(unused_imports)]
                use super::*;

                pyrust_module_identity!(stringify!($mod_ident));

                pyrust_module! {
                    $(
                        constants {
                            $($const_key => $const_val,)*
                        }
                    )?
                }

                pub(crate) fn init_shim(
                    $interp: &mut Interpreter,
                    $module: &Rc<RefCell<PyModule>>,
                ) -> Result<()> $init_block
            }
        )*
    };
}

define_reexport_shims! {
    _io {
        init(interp, module) {
            copy_all_from(interp, "io", module)?;
            copy_aliases_from(
                interp,
                "io",
                &[
                    ("_IOBase", "IOBase"),
                    ("_RawIOBase", "RawIOBase"),
                    ("_BufferedIOBase", "BufferedIOBase"),
                    ("_TextIOBase", "TextIOBase"),
                ],
                module,
            )?;
            if let Some(bio) = lookup_exc_class("BlockingIOError") {
                module
                    .borrow_mut()
                    .insert_attr("BlockingIOError".to_string(), Value::py_class(bio));
            }
            Ok(())
        }
    },

    _collections_abc {
        init(interp, module) {
            crate::builtin_modules::collections_abc::populate_private_module(interp, module)
        }
    },

    // `_weakref`: the C types and helpers `weakref` is built from (#3663).
    _weakref {
        constants {
            "__doc__" => Value::string("Weak-reference support module."),
        }
        init(interp, module) {
            copy_selected_from(
                interp,
                "weakref",
                &[
                    "getweakrefcount",
                    "getweakrefs",
                    "_remove_dead_weakref",
                    "ref",
                    "ReferenceType",
                    "proxy",
                    "ProxyType",
                    "CallableProxyType",
                ],
                module,
            )
        }
    },

    _weakrefset {
        constants {
            "__all__" => Value::list(vec![Value::string("WeakSet")]),
        }
        init(interp, module) {
            copy_selected_from(interp, "weakref", &["ref"], module)?;
            copy_selected_from(interp, "types", &["GenericAlias"], module)?;
            copy_selected_from(interp, "weakref", &["_IterationGuard", "WeakSet"], module)
        }
    },

    _ast {
        constants {
            "PyCF_ONLY_AST" => Value::int(1024),
        }
        init(interp, module) {
            copy_all_from(interp, "ast", module)
        }
    },

    _operator {
        init(interp, module) {
            copy_all_from(interp, "operator", module)?;
            copy_aliases_from(interp, "hmac", &[("_compare_digest", "compare_digest")], module)
        }
    },

    _functools {
        init(interp, module) {
            copy_selected_from(interp, "functools", &["reduce", "partial", "cmp_to_key"], module)
        }
    },

    _stat {
        init(interp, module) {
            copy_all_from(interp, "stat", module)
        }
    },

    _csv {
        init(interp, module) {
            crate::builtin_modules::csv::init_csv_shim(interp, module)
        }
    },

    _bisect {
        init(interp, module) {
            copy_selected_from(
                interp,
                "bisect",
                &["bisect_left", "bisect_right", "insort_left", "insort_right"],
                module,
            )
        }
    },

    _heapq {
        init(interp, module) {
            copy_selected_from(
                interp,
                "heapq",
                &[
                    "heapify",
                    "heappop",
                    "heappush",
                    "heappushpop",
                    "heapreplace",
                    "_heapify_max",
                    "_heappop_max",
                    "_heapreplace_max",
                ],
                module,
            )
        }
    },

    _datetime {
        init(interp, module) {
            copy_selected_from(
                interp,
                "datetime",
                &[
                    "MAXYEAR",
                    "MINYEAR",
                    "UTC",
                    "date",
                    "datetime",
                    "time",
                    "timedelta",
                    "timezone",
                    "tzinfo",
                ],
                module,
            )
        }
    },

    _decimal {
        init(interp, module) {
            copy_all_from(interp, "decimal", module)
        }
    },

    _codecs {
        init(interp, module) {
            copy_all_from(interp, "codecs", module)
        }
    },

    _contextvars {
        init(interp, module) {
            copy_selected_from(
                interp,
                "contextvars",
                &["Context", "ContextVar", "Token", "copy_context"],
                module,
            )
        }
    },

    _md5 {
        init(interp, module) {
            copy_selected_from(interp, "hashlib", &["md5"], module)?;
            let hl = interp.load_module("hashlib")?;
            if let Ok(md5_fn) = interp.get_attr(&hl, "md5")
                && let Ok(h) = call_positional(interp, md5_fn, &[])
                && let Ok(cls) = call_positional(interp, Value::builtin_function("type"), &[h])
            {
                module.borrow_mut().insert_attr("MD5Type".to_string(), cls);
            }
            Ok(())
        }
    },

    _sha1 {
        init(interp, module) {
            copy_selected_from(interp, "hashlib", &["sha1"], module)?;
            let hl = interp.load_module("hashlib")?;
            if let Ok(f) = interp.get_attr(&hl, "sha1")
                && let Ok(h) = call_positional(interp, f, &[])
                && let Ok(cls) = call_positional(interp, Value::builtin_function("type"), &[h])
            {
                module.borrow_mut().insert_attr("SHA1Type".to_string(), cls);
            }
            Ok(())
        }
    },

    _sha2 {
        init(interp, module) {
            copy_selected_from(
                interp,
                "hashlib",
                &["sha224", "sha256", "sha384", "sha512"],
                module,
            )?;
            let hl = interp.load_module("hashlib")?;
            if let Ok(f) = interp.get_attr(&hl, "sha256")
                && let Ok(h) = call_positional(interp, f, &[])
                && let Ok(cls) = call_positional(interp, Value::builtin_function("type"), &[h])
            {
                for ty_name in ["SHA224Type", "SHA256Type", "SHA384Type", "SHA512Type"] {
                    module
                        .borrow_mut()
                        .insert_attr(ty_name.to_string(), cls.clone());
                }
            }
            Ok(())
        }
    },

    _sha3 {
        constants {
            "implementation" => Value::string("pyrust"),
        }
        init(interp, module) {
            copy_selected_from(
                interp,
                "hashlib",
                &[
                    "sha3_224",
                    "sha3_256",
                    "sha3_384",
                    "sha3_512",
                    "shake_128",
                    "shake_256",
                ],
                module,
            )
        }
    },

    _blake2 {
        constants {
            "BLAKE2B_MAX_DIGEST_SIZE" => Value::int(64),
            "BLAKE2B_MAX_KEY_SIZE" => Value::int(64),
            "BLAKE2B_SALT_SIZE" => Value::int(16),
            "BLAKE2B_PERSON_SIZE" => Value::int(16),
            "BLAKE2S_MAX_DIGEST_SIZE" => Value::int(32),
            "BLAKE2S_MAX_KEY_SIZE" => Value::int(32),
            "BLAKE2S_SALT_SIZE" => Value::int(8),
            "BLAKE2S_PERSON_SIZE" => Value::int(8),
        }
        init(interp, module) {
            copy_selected_from(interp, "hashlib", &["blake2b", "blake2s"], module)
        }
    },

    _sqlite3 {
        init(interp, module) {
            copy_all_from(interp, "sqlite3", module)
        }
    },

    _elementtree {
        init(interp, module) {
            copy_selected_from(
                interp,
                "xml.etree.ElementTree",
                &["Element", "SubElement", "TreeBuilder", "XMLParser", "ParseError"],
                module,
            )
        }
    },

    _asyncio {
        init(interp, module) {
            copy_all_from(interp, "asyncio", module)
        }
    },

    _zoneinfo {
        init(interp, module) {
            copy_selected_from(interp, "zoneinfo", &["ZoneInfo"], module)
        }
    },

    _uuid {
        constants {
            "has_uuid_generate_time_safe" => Value::int(0),
        }
        init(interp, module) {
            copy_all_from(interp, "uuid", module)
        }
    },

    _threading_local {
        constants {
            "__all__" => Value::list(vec![Value::string("local")]),
        }
        init(interp, module) {
            copy_selected_from(
                interp,
                "threading",
                &["local", "RLock", "current_thread"],
                module,
            )
        }
    },

    // CPython 3.12.3 pure-Python reference modules (#3974).
    _pyio {
        constants {
            "__doc__" => Value::string("Python implementation of the io module.\n"),
        }
        init(interp, module) {
            copy_selected_from(interp, "io", &["__all__"], module)?;
            copy_all_from(interp, "io", module)?;
            copy_aliases_from(interp, "_thread", &[("Lock", "allocate_lock")], module)?;
            let mut flags = PySet::default();
            flags.insert(PyKey::Int(0));
            flags.insert(PyKey::Int(1));
            flags.insert(PyKey::Int(2));
            if let Ok(os_mod) = interp.load_module("os") {
                for name in ["SEEK_HOLE", "SEEK_DATA"] {
                    if let Ok(val) = interp.get_attr(&os_mod, name)
                        && let Some(n) = val.as_int()
                    {
                        flags.insert(PyKey::Int(n));
                    }
                }
            }
            module
                .borrow_mut()
                .insert_attr("valid_seek_flags".to_string(), Value::set(flags));
            Ok(())
        }
    },

    _pydecimal {
        constants {
            "__xname__" => Value::string("_pydecimal"),
            "__name__" => Value::string("decimal"),
            "__all__" => Value::list(
                [
                    "Decimal",
                    "Context",
                    "DecimalTuple",
                    "DefaultContext",
                    "BasicContext",
                    "ExtendedContext",
                    "DecimalException",
                    "Clamped",
                    "InvalidOperation",
                    "DivisionByZero",
                    "Inexact",
                    "Rounded",
                    "Subnormal",
                    "Overflow",
                    "Underflow",
                    "FloatOperation",
                    "DivisionImpossible",
                    "InvalidContext",
                    "ConversionSyntax",
                    "DivisionUndefined",
                    "ROUND_DOWN",
                    "ROUND_HALF_UP",
                    "ROUND_HALF_EVEN",
                    "ROUND_CEILING",
                    "ROUND_FLOOR",
                    "ROUND_UP",
                    "ROUND_HALF_DOWN",
                    "ROUND_05UP",
                    "setcontext",
                    "getcontext",
                    "localcontext",
                    "MAX_PREC",
                    "MAX_EMAX",
                    "MIN_EMIN",
                    "MIN_ETINY",
                    "HAVE_THREADS",
                    "HAVE_CONTEXTVAR",
                ]
                .into_iter()
                .map(Value::string)
                .collect(),
            ),
        }
        init(interp, module) {
            copy_selected_from(interp, "decimal", &["__doc__"], module)?;
            copy_all_from(interp, "decimal", module)
        }
    },

    _pydatetime {
        constants {
            "__doc__" => Value::string(
                "Concrete date/time and related types.\n\n\
                 See http://www.iana.org/time-zones/repository/tz-link.html for\n\
                 time zone and DST data sources.\n",
            ),
            "__all__" => Value::tuple(
                [
                    "date",
                    "datetime",
                    "time",
                    "timedelta",
                    "timezone",
                    "tzinfo",
                    "MINYEAR",
                    "MAXYEAR",
                    "UTC",
                ]
                .into_iter()
                .map(Value::string)
                .collect(),
            ),
        }
        init(interp, module) {
            copy_selected_from(
                interp,
                "datetime",
                &[
                    "MAXYEAR",
                    "MINYEAR",
                    "UTC",
                    "date",
                    "datetime",
                    "time",
                    "timedelta",
                    "timezone",
                    "tzinfo",
                ],
                module,
            )
        }
    },
}

// ── Uniform Registration Dispatch Across All 47 Shims ────────────────────────

macro_rules! register_shim_dispatch {
    ($($mod_ident:ident),* $(,)?) => {
        /// Registry rows for every internal shim module.
        pub(crate) static MODULE_REGS: &[ModuleRegs] = &[
            $(
                ModuleRegs {
                    name: $mod_ident::MODULE_NAME,
                    regs: $mod_ident::REGS,
                },
            )*
        ];

        pub(crate) fn load_builtin_module(name: &str) -> Option<Value> {
            match name {
                $(
                    stringify!($mod_ident) => Some($mod_ident::module()),
                )*
                _ => None,
            }
        }

        pub(crate) fn is_builtin_module(name: &str) -> bool {
            matches!(name, $(stringify!($mod_ident))|*)
        }

        pub(crate) fn post_load_init(
            name: &str,
            interp: &mut Interpreter,
            module: &Rc<RefCell<PyModule>>,
        ) -> Result<bool> {
            match name {
                $(
                    stringify!($mod_ident) => {
                        $mod_ident::init_shim(interp, module)?;
                        Ok(true)
                    }
                )*
                _ => Ok(false),
            }
        }
    };
}

pub mod _tokenize {
    use std::collections::VecDeque;

    use super::*;
    use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state_mut};
    use crate::builtin_modules::tokenize::lexer::{
        LexError, LexToken, StatefulLexer, TOK_COMMENT, TOK_ENDMARKER, TOK_NEWLINE, TOK_NL,
    };
    use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyBool, PyValue, PyValueRef};
    use crate::value::{InstanceAttrs, PyInstance};

    pyrust_module_identity!("_tokenize");

    struct TokenizerIterState {
        readline: Value,
        extra_tokens: bool,
        encoding: Option<String>,
        lexer: StatefulLexer,
        pending: VecDeque<LexToken>,
        deferred: Option<LexError>,
        finished: bool,
    }

    fn lex_err_to_py(err: LexError) -> PyError {
        match err {
            LexError::TokenError { msg, line, col } => {
                PyError::named("SyntaxError", format!("{msg} (line {line}, col {col})"))
            }
            LexError::IndentationError { msg, .. } => PyError::named("IndentationError", msg),
            LexError::TabError { msg, .. } => PyError::named("TabError", msg),
        }
    }

    fn read_next_line(
        interp: &mut Interpreter,
        readline: &Value,
        encoding: Option<&str>,
    ) -> Result<Option<String>> {
        let raw = interp.call_function_expanded(readline.clone(), &[])?;
        match encoding {
            Some(enc) => match raw.kind() {
                ValueKind::Bytes(b) => {
                    if b.is_empty() {
                        return Ok(None);
                    }
                    let decode_fn = interp.get_attr(&raw, "decode")?;
                    let decoded = interp.call_function_expanded(
                        decode_fn,
                        &[ExpandedCallArg {
                            name: None,
                            value: Value::string(enc),
                        }],
                    )?;
                    Ok(Some(decoded.as_str().unwrap_or_default().to_string()))
                }
                _ => Err(PyError::named(
                    "TypeError",
                    "readline() returned a non-bytes object",
                )),
            },
            None => match raw.kind() {
                ValueKind::Str(s) => {
                    if s.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(s.to_string()))
                    }
                }
                _ => Err(PyError::named(
                    "TypeError",
                    "readline() returned a non-string object",
                )),
            },
        }
    }

    fn token_to_tuple(tok: LexToken, extra_tokens: bool, last_line: u32) -> Value {
        if extra_tokens {
            Value::tuple(vec![
                Value::int(tok.tok_type),
                Value::string(tok.string),
                Value::tuple(vec![
                    Value::int(i64::from(tok.start_line)),
                    Value::int(i64::from(tok.start_col)),
                ]),
                Value::tuple(vec![
                    Value::int(i64::from(tok.end_line)),
                    Value::int(i64::from(tok.end_col)),
                ]),
                Value::string(tok.line),
            ])
        } else if tok.tok_type == TOK_NEWLINE {
            Value::tuple(vec![
                Value::int(TOK_NEWLINE),
                Value::string(""),
                Value::tuple(vec![
                    Value::int(i64::from(tok.start_line)),
                    Value::int(i64::from(tok.start_col)),
                ]),
                Value::tuple(vec![
                    Value::int(i64::from(tok.start_line)),
                    Value::int(i64::from(tok.start_col)),
                ]),
                Value::string(tok.line),
            ])
        } else if tok.tok_type == TOK_ENDMARKER {
            Value::tuple(vec![
                Value::int(TOK_ENDMARKER),
                Value::string(""),
                Value::tuple(vec![Value::int(i64::from(last_line)), Value::int(-1)]),
                Value::tuple(vec![Value::int(i64::from(last_line)), Value::int(-1)]),
                Value::string(""),
            ])
        } else {
            Value::tuple(vec![
                Value::int(tok.exact_type),
                Value::string(tok.string),
                Value::tuple(vec![
                    Value::int(i64::from(tok.start_line)),
                    Value::int(i64::from(tok.start_col)),
                ]),
                Value::tuple(vec![
                    Value::int(i64::from(tok.end_line)),
                    Value::int(i64::from(tok.end_col)),
                ]),
                Value::string(tok.line),
            ])
        }
    }

    pyrust_module! {
        constants {
            "__doc__" => Value::string("Tokenizer iterator implemented in native Rust."),
        }

        #[native_state(TokenizerIterState)]
        class TokenizerIter {
            fn __new__(
                #[positional_only] cls: PyValueRef<'_>,
                #[positional_only] source: PyValue,
                #[keyword_only] extra_tokens: PyBool,
                #[keyword_only]
                #[default(OptionalArg::Omitted)]
                encoding: OptValueRef<'_>,
            ) -> Result<Value> {
                let _ = _interp;
                let cls_rc = match cls.0.kind() {
                    ValueKind::PyClass(rc) => Rc::clone(rc),
                    _ => {
                        return Err(PyError::named(
                            "TypeError",
                            "_tokenize.TokenizerIter.__new__(X): X is not a type object",
                        ));
                    }
                };
                let enc = match encoding.as_value() {
                    None => None,
                    Some(v) if v.is_none() => None,
                    Some(v) => match v.as_str() {
                        Some(s) => Some(s.to_string()),
                        None => {
                            return Err(PyError::named(
                                "TypeError",
                                "encoding must be str or None",
                            ));
                        }
                    },
                };
                let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
                    class: cls_rc,
                    attrs: InstanceAttrs::new(),
                })));
                set_native_state(
                    &inst,
                    TokenizerIterState {
                        readline: source.0,
                        extra_tokens: extra_tokens.0,
                        encoding: enc,
                        lexer: StatefulLexer::for_tokenize(),
                        pending: VecDeque::new(),
                        deferred: None,
                        finished: false,
                    },
                )?;
                Ok(inst)
            }

            fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                let _ = _interp;
                Ok(self_val.0.clone())
            }

            fn __next__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
                enum NextStep {
                    Yield(Value),
                    NeedMore,
                    Done,
                    Error(PyError),
                }
                loop {
                    let action = with_native_state_mut::<TokenizerIterState, _>(
                        self_val.0,
                        "TokenizerIter",
                        |st| {
                            while let Some(tok) = st.pending.pop_front() {
                                if !st.extra_tokens
                                    && matches!(tok.tok_type, TOK_COMMENT | TOK_NL)
                                {
                                    continue;
                                }
                                let last_line = st.lexer.line_number();
                                return Ok(NextStep::Yield(token_to_tuple(
                                    tok,
                                    st.extra_tokens,
                                    last_line,
                                )));
                            }
                            if let Some(err) = st.deferred.take() {
                                st.finished = true;
                                return Ok(NextStep::Error(lex_err_to_py(err)));
                            }
                            if st.finished {
                                return Ok(NextStep::Done);
                            }
                            Ok(NextStep::NeedMore)
                        },
                    )?;
                    match action {
                        NextStep::Done => return Err(PyError::named("StopIteration", "")),
                        NextStep::Yield(val) => return Ok(val),
                        NextStep::Error(e) => return Err(e),
                        NextStep::NeedMore => {}
                    }
                    let (readline, encoding) = with_native_state_mut::<TokenizerIterState, _>(
                        self_val.0,
                        "TokenizerIter",
                        |st| Ok((st.readline.clone(), st.encoding.clone())),
                    )?;
                    let line = read_next_line(_interp, &readline, encoding.as_deref())?;
                    with_native_state_mut::<TokenizerIterState, _>(
                        self_val.0,
                        "TokenizerIter",
                        |st| {
                            let produced = match line {
                                Some(text) => st.lexer.feed_line(&text),
                                None => {
                                    st.finished = true;
                                    st.lexer.finish()
                                }
                            };
                            match produced {
                                Ok(tokens) => {
                                    st.pending.extend(tokens);
                                    st.deferred = st.lexer.take_deferred_error();
                                    Ok(())
                                }
                                Err(err) => {
                                    st.finished = true;
                                    Err(lex_err_to_py(err))
                                }
                            }
                        },
                    )?;
                }
            }
        }
    }

    pub(crate) fn init_shim(
        _interp: &mut Interpreter,
        _module: &Rc<RefCell<PyModule>>,
    ) -> Result<()> {
        Ok(())
    }
}

register_shim_dispatch!(
    _thread,
    _io,
    _abc,
    _collections,
    _collections_abc,
    _weakref,
    _weakrefset,
    _ast,
    _struct,
    _operator,
    _functools,
    _stat,
    _csv,
    _json,
    _bisect,
    _heapq,
    _datetime,
    _decimal,
    _sre,
    _warnings,
    _codecs,
    _contextvars,
    _hashlib,
    _md5,
    _sha1,
    _sha2,
    _sha3,
    _blake2,
    _sqlite3,
    _elementtree,
    _asyncio,
    _typing,
    _opcode,
    _tokenize,
    _zoneinfo,
    _uuid,
    _statistics,
    _threading_local,
    _pyio,
    _pydecimal,
    _pydatetime,
);
