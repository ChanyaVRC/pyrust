// `zoneinfo` module — 100% native-Rust Python 3.12.3 implementation (PEP 615,
// issues #3226, #3628); there is no Python-source injection.
//
// Port of CPython 3.12.3's `Lib/zoneinfo/` + `Modules/_zoneinfo.c`:
// - Full RFC 8536 TZif v1/v2/v3/v4 binary parser (`zoneinfo/tzif.rs`)
// - POSIX TZ footer string parser and O(1) transition evaluator (including
//   extended TZif v3 hours, negative DST, Southern Hemisphere, M/J/n rules,
//   and exact PEP 495 `fold=0`/`fold=1` gap & fold disambiguation)
// - `ZoneInfo(datetime.tzinfo)` with per-class weak+bounded-LRU strong cache
//   in `gil_local!` (`zoneinfo/state.rs`), `no_cache`, `from_file`,
//   `clear_cache`, `_unpickle`, subclassing, and pickle parity
// - `TZPATH` (dynamic via module `__getattr__` + `__dir__`), `reset_tzpath`,
//   `available_timezones`, `ZoneInfoNotFoundError(KeyError)`, and
//   `InvalidTZPathWarning(RuntimeWarning)` (`zoneinfo/tzpath.rs`)
// - Cross-platform built-in IANA fallback rules when default `TZPATH` and
//   `tzdata` have no zone files (e.g., Windows without tzdata).
//
// Reference: <https://docs.python.org/3.12/library/zoneinfo.html>

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, render_value_repr, value_type_name_str};
use crate::value::{PyModule, Value, ValueKind};

#[path = "zoneinfo/docs.rs"]
mod docs;
#[path = "zoneinfo/state.rs"]
mod state;
#[path = "zoneinfo/tzif.rs"]
mod tzif;
#[path = "zoneinfo/tzpath.rs"]
mod tzpath;

use state::{
    ClassRc, ZoneInfoState, alloc_zoneinfo, cache_clear, cache_get, cache_insert, expect_class_arg,
    is_exact_zoneinfo_class, is_zoneinfo_subclass, make_timedelta, pickling_error, type_error,
    value_error, with_zi_state,
};

/// The docstring of a native `zoneinfo` callable, by registry key.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

const ALL_EXPORTS: &[&str] = &[
    "ZoneInfo",
    "reset_tzpath",
    "available_timezones",
    "TZPATH",
    "ZoneInfoNotFoundError",
    "InvalidTZPathWarning",
];

const MODULE_ORDER: &[&str] = &[
    "__doc__",
    "__all__",
    "__package__",
    "__path__",
    "ZoneInfo",
    "ZoneInfoNotFoundError",
    "InvalidTZPathWarning",
    "reset_tzpath",
    "available_timezones",
    "__getattr__",
    "__dir__",
];

fn all_list() -> Value {
    Value::list(ALL_EXPORTS.iter().map(|s| Value::string(*s)).collect())
}

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module.borrow().attrs.get(name).map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("zoneinfo: missing class {name}"))),
    }
}

/// Post-import hook: links `ZoneInfo` onto `datetime.tzinfo`, configures
/// exception metadata, registers the class generation in `gil_local!`,
/// initializes `TZPATH`, and orders the module namespace deterministically.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let datetime_mod = interp.load_module("datetime")?;
    let tzinfo_val = interp.get_attr(&datetime_mod, "tzinfo")?;
    let tzinfo_cls = match tzinfo_val.kind() {
        ValueKind::PyClass(cls) => Rc::clone(cls),
        _ => {
            return Err(PyError::runtime(
                "zoneinfo: datetime.tzinfo is not a class".to_string(),
            ));
        }
    };

    let zoneinfo_cls = module_class(module, "ZoneInfo")?;
    let not_found_cls = module_class(module, "ZoneInfoNotFoundError")?;
    let invalid_warn_cls = module_class(module, "InvalidTZPathWarning")?;

    link_class_bases(&zoneinfo_cls, vec![tzinfo_cls]);
    {
        let mut cls = zoneinfo_cls.borrow_mut();
        cls.error_name = Some("zoneinfo.ZoneInfo");
        cls.attrs
            .insert("__doc__".to_string(), Value::string(docs::ZONEINFO_DOC));
        cls.bump_mutation_version();
    }
    {
        let mut cls = not_found_cls.borrow_mut();
        cls.error_name = Some("zoneinfo.ZoneInfoNotFoundError");
        cls.attrs.insert(
            "__doc__".to_string(),
            Value::string(docs::ZONEINFO_NOT_FOUND_DOC),
        );
        cls.bump_mutation_version();
    }
    {
        let mut cls = invalid_warn_cls.borrow_mut();
        cls.error_name = Some("zoneinfo.InvalidTZPathWarning");
        cls.attrs.insert(
            "__doc__".to_string(),
            Value::string(docs::INVALID_TZPATH_WARNING_DOC),
        );
        cls.bump_mutation_version();
    }

    state::register(state::Classes {
        zoneinfo: zoneinfo_cls,
        not_found_error: not_found_cls,
        invalid_tzpath_warning: invalid_warn_cls,
    });

    tzpath::reset_tzpath_impl(interp, None, 2)?;

    let mut mod_ref = module.borrow_mut();
    for name in MODULE_ORDER {
        if let Some(val) = mod_ref.attrs.shift_remove(*name) {
            mod_ref.attrs.insert((*name).to_string(), val);
        }
    }
    Ok(())
}

// ── Argument parsing helpers ────────────────────────────────────────────────

fn parse_no_args(args: &[ExpandedCallArg], fn_name: &str) -> Result<()> {
    let mut pos = 0usize;
    for arg in args {
        if let Some(k) = &arg.name {
            return Err(type_error(format!(
                "{fn_name}() got an unexpected keyword argument '{k}'"
            )));
        }
        pos += 1;
    }
    if pos > 0 {
        return Err(type_error(format!(
            "{fn_name}() takes no arguments ({pos} given)"
        )));
    }
    Ok(())
}

fn parse_one_arg(
    args: &[ExpandedCallArg],
    fn_name: &str,
    param_name: &str,
    allow_kw: bool,
) -> Result<Value> {
    let mut val: Option<Value> = None;
    let mut pos_count = 0usize;
    for arg in args {
        match &arg.name {
            None => {
                pos_count += 1;
                if pos_count > 1 {
                    return Err(type_error(format!(
                        "{fn_name}() takes 1 positional argument but {pos_count} were given"
                    )));
                }
                val = Some(arg.value.clone());
            }
            Some(k) if allow_kw && k == param_name => {
                if val.is_some() {
                    return Err(type_error(format!(
                        "{fn_name}() got multiple values for argument '{param_name}'"
                    )));
                }
                val = Some(arg.value.clone());
            }
            Some(k) => {
                return Err(type_error(format!(
                    "{fn_name}() got an unexpected keyword argument '{k}'"
                )));
            }
        }
    }
    val.ok_or_else(|| {
        type_error(format!(
            "{fn_name}() missing 1 required positional argument: '{param_name}'"
        ))
    })
}

fn parse_self_and_one(
    args: &[ExpandedCallArg],
    fn_name: &str,
    param_name: &str,
    allow_kw: bool,
) -> Result<(Value, Value)> {
    let mut receiver: Option<Value> = None;
    let mut param: Option<Value> = None;
    let mut pos_count = 0usize;
    for arg in args {
        match &arg.name {
            None => {
                pos_count += 1;
                if pos_count == 1 {
                    receiver = Some(arg.value.clone());
                } else if pos_count == 2 {
                    param = Some(arg.value.clone());
                } else {
                    return Err(type_error(format!(
                        "{fn_name}() takes 2 positional arguments but {pos_count} were given"
                    )));
                }
            }
            Some(k) if allow_kw && k == param_name => {
                if param.is_some() {
                    return Err(type_error(format!(
                        "{fn_name}() got multiple values for argument '{param_name}'"
                    )));
                }
                param = Some(arg.value.clone());
            }
            Some(k) => {
                return Err(type_error(format!(
                    "{fn_name}() got an unexpected keyword argument '{k}'"
                )));
            }
        }
    }
    let r = receiver.ok_or_else(|| {
        type_error(format!(
            "{fn_name}() missing 1 required positional argument"
        ))
    })?;
    let p = param.ok_or_else(|| {
        type_error(format!(
            "{fn_name}() missing 1 required positional argument: '{param_name}'"
        ))
    })?;
    Ok((r, p))
}

fn parse_self_only(args: &[ExpandedCallArg], fn_name: &str) -> Result<Value> {
    let mut receiver: Option<Value> = None;
    let mut pos_count = 0usize;
    for arg in args {
        match &arg.name {
            None => {
                pos_count += 1;
                if pos_count == 1 {
                    receiver = Some(arg.value.clone());
                } else {
                    return Err(type_error(format!(
                        "{fn_name}() takes no arguments ({} given)",
                        pos_count - 1
                    )));
                }
            }
            Some(k) => {
                return Err(type_error(format!(
                    "{fn_name}() got an unexpected keyword argument '{k}'"
                )));
            }
        }
    }
    receiver.ok_or_else(|| type_error(format!("{fn_name}() missing required receiver argument")))
}

fn expect_str_key<'a>(val: &'a Value, fn_name: &str) -> Result<&'a str> {
    val.as_str().ok_or_else(|| {
        type_error(format!(
            "{fn_name}: key must be str, not '{}'",
            value_type_name_str(val)
        ))
    })
}

fn value_to_i64(val: &Value, attr_name: &str) -> Result<i64> {
    match val.kind() {
        ValueKind::Int(i) => Ok(i),
        ValueKind::Bool(b) => Ok(i64::from(b)),
        _ => Err(type_error(format!(
            "'{attr_name}' must be an integer, not '{}'",
            value_type_name_str(val)
        ))),
    }
}

/// Extract `(ts_local, year, fold)` from a `datetime` or duck-typed object.
fn extract_local_timestamp(interp: &mut Interpreter, dt: &Value) -> Result<(i64, i64, i64)> {
    if let Some(parts) = crate::builtin_modules::datetime::extract_datetime_parts(dt) {
        let ord = tzif::ymd_to_ordinal(parts.year, parts.month, parts.day);
        let ts = tzif::ordinal_hms_to_epoch_secs(ord, parts.hour, parts.minute, parts.second);
        return Ok((ts, parts.year, parts.fold));
    }

    // Duck-typed fallback (matches CPython: `123` raises `AttributeError: ... 'toordinal'`).
    let toordinal_fn = interp.get_attr(dt, "toordinal")?;
    let ord_val = interp.call_function_expanded(toordinal_fn, &[])?;
    let ord = value_to_i64(&ord_val, "toordinal")?;
    let hour = value_to_i64(&interp.get_attr(dt, "hour")?, "hour")?;
    let minute = value_to_i64(&interp.get_attr(dt, "minute")?, "minute")?;
    let second = value_to_i64(&interp.get_attr(dt, "second")?, "second")?;
    let fold = value_to_i64(&interp.get_attr(dt, "fold")?, "fold")?;
    let year = value_to_i64(&interp.get_attr(dt, "year")?, "year")?;
    let ts = tzif::ordinal_hms_to_epoch_secs(ord, hour, minute, second);
    Ok((ts, year, fold))
}

#[derive(Clone, Copy)]
enum QueryKind {
    UtcOffset,
    Dst,
    TzName,
}

fn query_dt(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
    kind: QueryKind,
) -> Result<Value> {
    let (self_val, dt) = parse_self_and_one(args, fn_name, "dt", true)?;

    if dt.is_none() {
        let maybe_res = with_zi_state(&self_val, |st| {
            Ok(st.data.find_trans_none().map(|tt| match kind {
                QueryKind::UtcOffset => (Some(tt.utoff), None),
                QueryKind::Dst => (Some(tt.dstoff), None),
                QueryKind::TzName => (None, Some(tt.tzname.clone())),
            }))
        })?;
        return match maybe_res {
            None => Ok(Value::none()),
            Some((Some(secs), _)) => make_timedelta(interp, secs),
            Some((_, Some(name))) => Ok(Value::string(name)),
            Some((None, None)) => Ok(Value::none()),
        };
    }

    let (ts_local, year, fold) = extract_local_timestamp(interp, &dt)?;
    let (secs_opt, name_opt) = with_zi_state(&self_val, |st| {
        let tt = st.data.find_trans(ts_local, year, fold);
        Ok(match kind {
            QueryKind::UtcOffset => (Some(tt.utoff), None),
            QueryKind::Dst => (Some(tt.dstoff), None),
            QueryKind::TzName => (None, Some(tt.tzname.clone())),
        })
    })?;

    if let Some(secs) = secs_opt {
        make_timedelta(interp, secs)
    } else {
        Ok(Value::string(name_opt.unwrap_or_default()))
    }
}

fn format_zoneinfo_repr(interp: &mut Interpreter, self_val: &Value) -> Result<String> {
    let cls: ClassRc = match self_val.kind() {
        ValueKind::PyInstance(inst) => Rc::clone(&inst.borrow().class),
        _ => {
            return Err(type_error(format!(
                "descriptor '__repr__' requires a 'ZoneInfo' object but received a '{}'",
                value_type_name_str(self_val)
            )));
        }
    };
    let type_name = if is_exact_zoneinfo_class(&cls) {
        "zoneinfo.ZoneInfo".to_string()
    } else {
        cls.borrow().name.clone()
    };
    let (key, file_repr) =
        with_zi_state(self_val, |st| Ok((st.key.clone(), st.file_repr.clone())))?;
    if let Some(k) = key {
        let key_repr = render_value_repr(interp, &k)?;
        Ok(format!("{type_name}(key={key_repr})"))
    } else {
        let frepr = file_repr.unwrap_or_default();
        Ok(format!("{type_name}.from_file({frepr})"))
    }
}

fn construct_from_key(
    interp: &mut Interpreter,
    cls: &ClassRc,
    key_str: &str,
    from_cache: bool,
) -> Result<Value> {
    if !is_zoneinfo_subclass(cls) {
        return Err(type_error(format!(
            "ZoneInfo.__new__(X): X is not a subtype of ZoneInfo (got '{}')",
            cls.borrow().name
        )));
    }
    tzpath::validate_tzfile_path(key_str)?;
    if from_cache && let Some(cached) = cache_get(cls, key_str) {
        return Ok(cached);
    }
    let data = tzpath::load_zone_data_by_key(interp, key_str)?;
    let inst = alloc_zoneinfo(
        cls,
        ZoneInfoState {
            key: Some(Value::string(key_str)),
            file_repr: None,
            from_file: false,
            from_cache,
            data,
        },
    )?;
    if from_cache {
        cache_insert(cls, key_str, inst.clone());
    }
    Ok(inst)
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__all__" => all_list(),
        "__package__" => Value::string("zoneinfo"),
        "__path__" => Value::list(Vec::new()),
    }

    exception ZoneInfoNotFoundError(KeyError);
    exception InvalidTZPathWarning(RuntimeWarning);

    fn reset_tzpath(args) -> Result<Value> {
        let mut to: Option<Value> = None;
        let mut pos_count = 0usize;
        for arg in args {
            match &arg.name {
                None => {
                    pos_count += 1;
                    if pos_count > 1 {
                        return Err(type_error(format!(
                            "reset_tzpath() takes from 0 to 1 positional arguments but {pos_count} were given"
                        )));
                    }
                    to = Some(arg.value.clone());
                }
                Some(k) if k == "to" => {
                    if to.is_some() {
                        return Err(type_error(
                            "reset_tzpath() got multiple values for argument 'to'",
                        ));
                    }
                    to = Some(arg.value.clone());
                }
                Some(k) => {
                    return Err(type_error(format!(
                        "reset_tzpath() got an unexpected keyword argument '{k}'"
                    )));
                }
            }
        }
        tzpath::reset_tzpath_impl(_interp, to, 2)?;
        Ok(Value::none())
    }

    fn available_timezones(args) -> Result<Value> {
        parse_no_args(args, "available_timezones")?;
        tzpath::available_timezones_impl(_interp)
    }

    fn __getattr__(args) -> Result<Value> {
        let name_val = parse_one_arg(args, "__getattr__", "name", true)?;
        let name = name_val.as_str().ok_or_else(|| {
            type_error(format!(
                "attribute name must be string, not '{}'",
                value_type_name_str(&name_val)
            ))
        })?;
        if name == "TZPATH" {
            return Ok(state::get_tzpath_tuple());
        }
        Err(PyError::attribute_error(
            format!("module '{MODULE_NAME}' has no attribute '{name}'"),
            Some(name.to_string()),
            None,
        ))
    }

    fn __dir__(args) -> Result<Value> {
        parse_no_args(args, "__dir__")?;
        let mut names: Vec<String> = Vec::new();
        if let Ok(sys_mod) = _interp.load_module("sys")
            && let Ok(modules) = _interp.get_attr(&sys_mod, "modules")
            && let Ok(get_fn) = _interp.get_attr(&modules, "get")
            && let Ok(zi_mod) = _interp.call_function_expanded(
                get_fn,
                &[ExpandedCallArg {
                    name: None,
                    value: Value::string(MODULE_NAME),
                }],
            )
            && let ValueKind::PyModule(m) = zi_mod.kind()
        {
            names.extend(m.borrow().attrs_snapshot().into_keys());
            for dunder in ["__name__", "__doc__", "__package__", "__loader__", "__spec__"] {
                if !names.iter().any(|n| n == dunder) {
                    names.push(dunder.to_string());
                }
            }
        } else {
            for &name in MODULE_ORDER {
                names.push(name.to_string());
            }
        }
        if !names.iter().any(|n| n == "TZPATH") {
            names.push("TZPATH".to_string());
        }
        names.sort();
        names.dedup();
        Ok(Value::list(names.into_iter().map(Value::string).collect()))
    }

    class ZoneInfo {
        constants {
            "__doc__" => Value::string(docs::ZONEINFO_DOC),
        }

        fn __new__(args) -> Result<Value> {
            let (cls_val, key_val) = parse_self_and_one(args, "ZoneInfo.__new__", "key", true)?;
            let cls = expect_class_arg(&cls_val, "ZoneInfo.__new__")?;
            let key_str = expect_str_key(&key_val, "ZoneInfo")?;
            construct_from_key(_interp, &cls, key_str, true)
        }

        #[classmethod]
        fn __init_subclass__(args) -> Result<Value> {
            let mut cls_val: Option<Value> = None;
            let mut pos_count = 0usize;
            for arg in args {
                match &arg.name {
                    None => {
                        pos_count += 1;
                        if pos_count == 1 {
                            cls_val = Some(arg.value.clone());
                        } else {
                            return Err(type_error(format!(
                                "ZoneInfo.__init_subclass__() takes no arguments ({} given)",
                                pos_count - 1
                            )));
                        }
                    }
                    Some(k) => {
                        return Err(type_error(format!(
                            "ZoneInfo.__init_subclass__() got an unexpected keyword argument '{k}'"
                        )));
                    }
                }
            }
            let cls_val = cls_val.ok_or_else(|| {
                type_error("ZoneInfo.__init_subclass__() missing required cls argument")
            })?;
            let _cls = expect_class_arg(&cls_val, "ZoneInfo.__init_subclass__")?;
            Ok(Value::none())
        }

        #[classmethod]
        fn no_cache(args) -> Result<Value> {
            let (cls_val, key_val) =
                parse_self_and_one(args, "ZoneInfo.no_cache", "key", true)?;
            let cls = expect_class_arg(&cls_val, "ZoneInfo.no_cache")?;
            let key_str = expect_str_key(&key_val, "ZoneInfo.no_cache")?;
            construct_from_key(_interp, &cls, key_str, false)
        }

        #[classmethod]
        fn from_file(args) -> Result<Value> {
            let mut cls_val: Option<Value> = None;
            let mut fobj_val: Option<Value> = None;
            let mut key_val: Option<Value> = None;
            let mut pos_count = 0usize;

            for arg in args {
                match &arg.name {
                    None => {
                        pos_count += 1;
                        match pos_count {
                            1 => cls_val = Some(arg.value.clone()),
                            2 => fobj_val = Some(arg.value.clone()),
                            3 => key_val = Some(arg.value.clone()),
                            _ => {
                                return Err(type_error(format!(
                                    "ZoneInfo.from_file() takes at most 2 arguments ({} given)",
                                    pos_count - 1
                                )));
                            }
                        }
                    }
                    Some(k) if k == "key" => {
                        if key_val.is_some() {
                            return Err(type_error(
                                "ZoneInfo.from_file() got multiple values for argument 'key'",
                            ));
                        }
                        key_val = Some(arg.value.clone());
                    }
                    Some(k) => {
                        return Err(type_error(format!(
                            "ZoneInfo.from_file() got an unexpected keyword argument '{k}'"
                        )));
                    }
                }
            }

            let cls_val = cls_val.ok_or_else(|| {
                type_error("ZoneInfo.from_file() missing required argument: 'cls'")
            })?;
            let fobj = fobj_val.ok_or_else(|| {
                type_error("ZoneInfo.from_file() missing required positional argument: 'fobj'")
            })?;
            let cls = expect_class_arg(&cls_val, "ZoneInfo.from_file")?;
            if !is_zoneinfo_subclass(&cls) {
                return Err(type_error(format!(
                    "ZoneInfo.from_file(X): X is not a subtype of ZoneInfo (got '{}')",
                    cls.borrow().name
                )));
            }

            let key_opt: Option<Value> = match key_val {
                None => None,
                Some(v) if v.is_none() => None,
                Some(v) => Some(v),
            };

            let data = tzif::load_tzif_from_pyfile(_interp, &fobj)?;
            let file_repr = render_value_repr(_interp, &fobj)?;
            alloc_zoneinfo(
                &cls,
                ZoneInfoState {
                    key: key_opt,
                    file_repr: Some(file_repr),
                    from_file: true,
                    from_cache: false,
                    data,
                },
            )
        }

        #[classmethod]
        fn clear_cache(args) -> Result<Value> {
            let mut cls_val: Option<Value> = None;
            let mut only_keys_val: Option<Value> = None;
            let mut pos_count = 0usize;

            for arg in args {
                match &arg.name {
                    None => {
                        pos_count += 1;
                        if pos_count == 1 {
                            cls_val = Some(arg.value.clone());
                        } else {
                            return Err(type_error(format!(
                                "ZoneInfo.clear_cache() takes no positional arguments ({} given)",
                                pos_count - 1
                            )));
                        }
                    }
                    Some(k) if k == "only_keys" => {
                        only_keys_val = Some(arg.value.clone());
                    }
                    Some(k) => {
                        return Err(type_error(format!(
                            "ZoneInfo.clear_cache() got an unexpected keyword argument '{k}'"
                        )));
                    }
                }
            }

            let cls_val = cls_val.ok_or_else(|| {
                type_error("ZoneInfo.clear_cache() missing required argument: 'cls'")
            })?;
            let cls = expect_class_arg(&cls_val, "ZoneInfo.clear_cache")?;

            match only_keys_val {
                None => cache_clear(&cls, None),
                Some(v) if v.is_none() => cache_clear(&cls, None),
                Some(v) => {
                    let items = _interp.collect_iterable(&v)?;
                    let keys: Vec<String> = items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect();
                    cache_clear(&cls, Some(&keys));
                }
            }
            Ok(Value::none())
        }

        #[classmethod]
        fn _unpickle(args) -> Result<Value> {
            let mut pos: Vec<Value> = Vec::with_capacity(3);
            for arg in args {
                if let Some(k) = &arg.name {
                    return Err(type_error(format!(
                        "ZoneInfo._unpickle() got an unexpected keyword argument '{k}'"
                    )));
                }
                pos.push(arg.value.clone());
            }
            if pos.len() != 3 {
                return Err(type_error(format!(
                    "ZoneInfo._unpickle() takes exactly 2 arguments ({} given)",
                    pos.len().saturating_sub(1)
                )));
            }
            let cls_val = pos[0].clone();
            let key_val = pos[1].clone();
            let from_cache = _interp.truthy_value(&pos[2])?;

            if from_cache {
                _interp.call_function_expanded(
                    cls_val,
                    &[ExpandedCallArg {
                        name: None,
                        value: key_val,
                    }],
                )
            } else {
                let no_cache_fn = _interp.get_attr(&cls_val, "no_cache")?;
                _interp.call_function_expanded(
                    no_cache_fn,
                    &[ExpandedCallArg {
                        name: None,
                        value: key_val,
                    }],
                )
            }
        }

        #[getter]
        fn key(args) -> Result<Value> {
            let self_val = parse_self_only(args, "ZoneInfo.key")?;
            with_zi_state(&self_val, |st| {
                Ok(st.key.clone().unwrap_or_else(Value::none))
            })
        }

        fn utcoffset(args) -> Result<Value> {
            query_dt(_interp, args, "ZoneInfo.utcoffset", QueryKind::UtcOffset)
        }

        fn dst(args) -> Result<Value> {
            query_dt(_interp, args, "ZoneInfo.dst", QueryKind::Dst)
        }

        fn tzname(args) -> Result<Value> {
            query_dt(_interp, args, "ZoneInfo.tzname", QueryKind::TzName)
        }

        fn fromutc(args) -> Result<Value> {
            let (self_val, dt) = parse_self_and_one(args, "ZoneInfo.fromutc", "dt", true)?;
            let Some(parts) = crate::builtin_modules::datetime::extract_datetime_parts(&dt) else {
                return Err(type_error("fromutc: argument must be a datetime"));
            };
            if !parts
                .tzinfo
                .as_ref()
                .is_some_and(|tz| tz.is_identical_to(&self_val))
            {
                return Err(value_error("fromutc: dt.tzinfo is not self"));
            }

            let ord = tzif::ymd_to_ordinal(parts.year, parts.month, parts.day);
            let ts_utc =
                tzif::ordinal_hms_to_epoch_secs(ord, parts.hour, parts.minute, parts.second);
            let (utoff, fold) = with_zi_state(&self_val, |st| {
                let (tt, f) = st.data.find_trans_fromutc(ts_utc, parts.year);
                Ok((tt.utoff, f))
            })?;

            let td = make_timedelta(_interp, utoff)?;
            let res = _interp.eval_binary(dt, BinaryOp::Add, td)?;
            if fold {
                let replace_fn = _interp.get_attr(&res, "replace")?;
                return _interp.call_function_expanded(
                    replace_fn,
                    &[ExpandedCallArg {
                        name: Some("fold".to_string()),
                        value: Value::int(1),
                    }],
                );
            }
            Ok(res)
        }

        fn __repr__(args) -> Result<Value> {
            let self_val = parse_self_only(args, "ZoneInfo.__repr__")?;
            Ok(Value::string(format_zoneinfo_repr(_interp, &self_val)?))
        }

        fn __str__(args) -> Result<Value> {
            let self_val = parse_self_only(args, "ZoneInfo.__str__")?;
            let key = with_zi_state(&self_val, |st| Ok(st.key.clone()))?;
            if let Some(k) = key {
                return Ok(k);
            }
            Ok(Value::string(render_value_repr(_interp, &self_val)?))
        }

        fn __reduce__(args) -> Result<Value> {
            let self_val = parse_self_only(args, "ZoneInfo.__reduce__")?;
            let cls: ClassRc = match self_val.kind() {
                ValueKind::PyInstance(inst) => Rc::clone(&inst.borrow().class),
                _ => {
                    return Err(type_error(format!(
                        "descriptor '__reduce__' requires a 'ZoneInfo' object but received a '{}'",
                        value_type_name_str(&self_val)
                    )));
                }
            };
            let (from_file, key, from_cache) = with_zi_state(&self_val, |st| {
                Ok((st.from_file, st.key.clone(), st.from_cache))
            })?;
            if from_file {
                return Err(pickling_error(
                    _interp,
                    "Cannot pickle a ZoneInfo file from a file stream.",
                ));
            }
            let cls_val = Value::py_class(cls);
            let unpickle = _interp.get_attr(&cls_val, "_unpickle")?;
            let key_val = key.unwrap_or_else(Value::none);
            let from_cache_val = Value::int(i64::from(from_cache));
            Ok(Value::tuple(vec![
                unpickle,
                Value::tuple(vec![key_val, from_cache_val]),
            ]))
        }
    }
}
