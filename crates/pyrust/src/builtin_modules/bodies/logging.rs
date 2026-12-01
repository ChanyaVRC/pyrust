// `logging` module — 100% native Rust port of CPython 3.12.3's
// `Lib/logging/__init__.py` (issues #3151, #3662).
//
// Implements all standard logging levels, `LogRecord`, `PercentStyle` /
// `StrFormatStyle` / `StringTemplateStyle`, `Formatter` / `BufferingFormatter`,
// `Filter` / `Filterer`, `Handler` / `StreamHandler` / `FileHandler` /
// `NullHandler` / `_StderrHandler` / `lastResort`, `PlaceHolder`, `Manager`,
// `Logger`, `RootLogger`, `LoggerAdapter`, `basicConfig`, `getLogger`,
// `getHandlerByName`, `getHandlerNames`, `disable`, `shutdown`,
// `captureWarnings`, and the module-level convenience functions — with full
// Python subclassing support, per-interpreter `gil_local!` state, and no
// Python-source injection.
//
// Reference: CPython 3.12.3 `Lib/logging/__init__.py`

#[path = "logging/config_api.rs"]
mod config_api;
#[path = "logging/docs.rs"]
mod docs;
#[path = "logging/filter.rs"]
mod filter;
#[path = "logging/formatter.rs"]
mod formatter;
#[path = "logging/handler.rs"]
mod handler;
#[path = "logging/log_file.rs"]
mod log_file;
#[path = "logging/logger.rs"]
mod logger;
#[path = "logging/record.rs"]
mod record;
#[path = "logging/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use self::support::{
    ALL, AUTHOR, BASIC_FORMAT, CRITICAL, DATE, DEBUG, DEFAULT_SRCFILE, ERROR, FATAL, INFO, NOTSET,
    STATUS, State, VERSION, WARN, WARNING, call, class_of, install_state, make_generic_alias,
    normcase_str, set_class_doc, with_state_mut,
};
use crate::error::Result;
use crate::interpreter::builtin_args::{
    OptValueRef, OptionalArg, PyBool, PyIndex, PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value, ValueKind};

/// The docstring of a native `logging` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Wire compiled regexes, `Formatter.converter`, docstrings, level tables,
/// `_STYLES`, `_handlers`, `_handlerList`, `_defaultFormatter`, `lastResort`,
/// `root`, `Logger.root`, `Logger.manager`, `__all__`, and per-interpreter
/// `gil_local!` state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // 1. Remove private helper classes/functions from the public module dict.
    let (rlock_class, handler_ref_class, open_log_file_fn, showwarning_fn) = {
        let mut m = module.borrow_mut();
        let rlock_val = m.attrs.shift_remove("_RLock");
        let href_val = m.attrs.shift_remove("_HandlerRef");
        let open_fn = m
            .attrs
            .shift_remove("_open_log_file")
            .unwrap_or_else(Value::none);
        let sw_fn = m
            .attrs
            .get("_showwarning")
            .cloned()
            .unwrap_or_else(Value::none);
        (
            class_of(rlock_val, "_RLock")?,
            class_of(href_val, "_HandlerRef")?,
            open_fn,
            sw_fn,
        )
    };

    // 2. Attach CPython 3.12.3 docstrings to all classes.
    let class_docs: &[(&str, &str)] = &[
        ("LogRecord", docs::LOG_RECORD_DOC),
        ("Formatter", docs::FORMATTER_DOC),
        ("BufferingFormatter", docs::BUFFERING_FORMATTER_DOC),
        ("Filter", docs::FILTER_DOC),
        ("Filterer", docs::FILTERER_DOC),
        ("Handler", docs::HANDLER_DOC),
        ("StreamHandler", docs::STREAM_HANDLER_DOC),
        ("FileHandler", docs::FILE_HANDLER_DOC),
        ("NullHandler", docs::NULL_HANDLER_DOC),
        ("_StderrHandler", docs::STDERR_HANDLER_DOC),
        ("PlaceHolder", docs::PLACEHOLDER_DOC),
        ("Manager", docs::MANAGER_DOC),
        ("Logger", docs::LOGGER_DOC),
        ("RootLogger", docs::ROOT_LOGGER_DOC),
        ("LoggerAdapter", docs::LOGGER_ADAPTER_DOC),
    ];
    for (cls_name, doc) in class_docs {
        let cls = class_of(module.borrow().get_attr_value(cls_name), cls_name)?;
        set_class_doc(&cls, doc);
    }

    // 3. Wire compiled regexes onto PercentStyle & StrFormatStyle.
    let re_mod = interp.load_module("re")?;
    let re_compile = interp.get_attr(&re_mod, "compile")?;
    let re_i = interp.get_attr(&re_mod, "I")?;

    let pct_pattern = call(
        interp,
        re_compile.clone(),
        &[
            Value::string(r"%\(\w+\)[#0+ -]*(\*|\d+)?(\.(\*|\d+))?[diouxefgcrsa%]"),
            re_i.clone(),
        ],
    )?;
    let fmt_spec = call(
        interp,
        re_compile.clone(),
        &[
            Value::string(
                r"^(.?[<>=^])?[+ -]?#?0?(\d+|\{\w+\})?[,_]?(\.(\d+|\{\w+\}))?[bcdefgnosx%]?$",
            ),
            re_i,
        ],
    )?;
    let field_spec = call(
        interp,
        re_compile,
        &[Value::string(r"^(\d+|\w+)(\.\w+|\[[^\]]+\])*$")],
    )?;

    let pct_cls = class_of(
        module.borrow().get_attr_value("PercentStyle"),
        "PercentStyle",
    )?;
    pct_cls
        .borrow_mut()
        .attrs
        .insert("validation_pattern".to_string(), pct_pattern);
    pct_cls.borrow_mut().bump_mutation_version();

    let str_fmt_cls = class_of(
        module.borrow().get_attr_value("StrFormatStyle"),
        "StrFormatStyle",
    )?;
    {
        let mut c = str_fmt_cls.borrow_mut();
        c.attrs.insert("fmt_spec".to_string(), fmt_spec);
        c.attrs.insert("field_spec".to_string(), field_spec);
        c.bump_mutation_version();
    }

    // 3b. Wire `Handler.name = property(Handler.get_name, Handler.set_name)`.
    let handler_cls = class_of(module.borrow().get_attr_value("Handler"), "Handler")?;
    let (h_get_name, h_set_name) = {
        let hc = handler_cls.borrow();
        (
            hc.attrs
                .get("get_name")
                .cloned()
                .unwrap_or_else(Value::none),
            hc.attrs
                .get("set_name")
                .cloned()
                .unwrap_or_else(Value::none),
        )
    };
    let name_prop = call(
        interp,
        Value::builtin_function("property"),
        &[h_get_name, h_set_name],
    )?;
    {
        let mut hc = handler_cls.borrow_mut();
        hc.attrs.insert("name".to_string(), name_prop);
        hc.bump_mutation_version();
    }

    // 4. Wire `Formatter.converter = time.localtime` and `_startTime = time.time()`.
    let time_mod = interp.load_module("time")?;
    let localtime_fn = interp.get_attr(&time_mod, "localtime")?;
    let time_fn = interp.get_attr(&time_mod, "time")?;
    let start_time_val = call(interp, time_fn, &[])?;
    let start_time = match start_time_val.kind() {
        ValueKind::Float(f) => f,
        ValueKind::Int(n) => n as f64,
        _ => 0.0,
    };

    let formatter_cls = class_of(module.borrow().get_attr_value("Formatter"), "Formatter")?;
    {
        let mut c = formatter_cls.borrow_mut();
        c.attrs.insert("converter".to_string(), localtime_fn);
        c.bump_mutation_version();
    }

    // 5. Build level maps, `_STYLES`, `_handlers`, `_handlerList`, `_lock`, `_srcfile`.
    let srcfile = normcase_str(interp, DEFAULT_SRCFILE)?;

    let mut l2n = PyDict::default();
    for (lvl, name) in [
        (CRITICAL, "CRITICAL"),
        (ERROR, "ERROR"),
        (WARNING, "WARNING"),
        (INFO, "INFO"),
        (DEBUG, "DEBUG"),
        (NOTSET, "NOTSET"),
    ] {
        l2n.insert(PyKey::Int(lvl), Value::string(name));
    }
    let level_to_name = Value::dict(l2n);

    let mut n2l = PyDict::default();
    for (name, lvl) in [
        ("CRITICAL", CRITICAL),
        ("FATAL", FATAL),
        ("ERROR", ERROR),
        ("WARN", WARN),
        ("WARNING", WARNING),
        ("INFO", INFO),
        ("DEBUG", DEBUG),
        ("NOTSET", NOTSET),
    ] {
        n2l.insert(PyKey::str_from(name), Value::int(lvl));
    }
    let name_to_level = Value::dict(n2l);

    let str_tpl_cls = class_of(
        module.borrow().get_attr_value("StringTemplateStyle"),
        "StringTemplateStyle",
    )?;
    let mut styles_map = PyDict::default();
    styles_map.insert(
        PyKey::str_from("%"),
        Value::tuple(vec![
            Value::py_class(Rc::clone(&pct_cls)),
            Value::string(BASIC_FORMAT),
        ]),
    );
    styles_map.insert(
        PyKey::str_from("{"),
        Value::tuple(vec![
            Value::py_class(Rc::clone(&str_fmt_cls)),
            Value::string("{levelname}:{name}:{message}"),
        ]),
    );
    styles_map.insert(
        PyKey::str_from("$"),
        Value::tuple(vec![
            Value::py_class(Rc::clone(&str_tpl_cls)),
            Value::string("${levelname}:${name}:${message}"),
        ]),
    );
    let styles = Value::dict(styles_map);

    let handlers = Value::dict(PyDict::default());
    let handler_list = Value::list(Vec::new());
    let lock = call(interp, Value::py_class(Rc::clone(&rlock_class)), &[])?;

    let logger_cls = class_of(module.borrow().get_attr_value("Logger"), "Logger")?;
    let log_record_cls = class_of(module.borrow().get_attr_value("LogRecord"), "LogRecord")?;
    let root_logger_cls = class_of(module.borrow().get_attr_value("RootLogger"), "RootLogger")?;
    let manager_cls = class_of(module.borrow().get_attr_value("Manager"), "Manager")?;
    let stderr_handler_cls = class_of(
        module.borrow().get_attr_value("_StderrHandler"),
        "_StderrHandler",
    )?;

    let logger_cls_val = Value::py_class(Rc::clone(&logger_cls));
    let log_record_cls_val = Value::py_class(Rc::clone(&log_record_cls));
    let all_val = Value::list(ALL.iter().map(|s| Value::string(*s)).collect());

    // 6. Publish base module attributes and install initial state so instantiating
    //    `_defaultFormatter`, `_defaultLastResort`, `root`, and `manager` works.
    {
        let mut m = module.borrow_mut();
        m.attrs.insert("__all__".to_string(), all_val);
        m.attrs
            .insert("_startTime".to_string(), Value::float(start_time));
        m.attrs
            .insert("_srcfile".to_string(), Value::string(srcfile.clone()));
        m.attrs
            .insert("_levelToName".to_string(), level_to_name.clone());
        m.attrs
            .insert("_nameToLevel".to_string(), name_to_level.clone());
        m.attrs.insert("_lock".to_string(), lock.clone());
        m.attrs.insert("_handlers".to_string(), handlers.clone());
        m.attrs
            .insert("_handlerList".to_string(), handler_list.clone());
        m.attrs.insert("_STYLES".to_string(), styles.clone());
        m.attrs
            .insert("_loggerClass".to_string(), logger_cls_val.clone());
        m.attrs
            .insert("_logRecordFactory".to_string(), log_record_cls_val.clone());
        m.attrs
            .insert("_warnings_showwarning".to_string(), Value::none());
    }

    install_state(State {
        module: Rc::clone(module),
        start_time,
        srcfile,
        level_to_name,
        name_to_level,
        lock,
        handlers,
        handler_list,
        styles,
        default_formatter: Value::none(),
        default_last_resort: Value::none(),
        logger_class: logger_cls_val,
        log_record_factory: log_record_cls_val,
        root: Value::none(),
        manager: Value::none(),
        warnings_showwarning: None,
        rlock_class,
        handler_ref_class,
        showwarning_fn,
        open_log_file_fn,
    });

    // 7. Instantiate `_defaultFormatter`, `_defaultLastResort` / `lastResort`,
    //    `root`, and `Logger.manager`.
    let default_formatter = call(interp, Value::py_class(formatter_cls), &[])?;
    let default_last_resort = call(
        interp,
        Value::py_class(stderr_handler_cls),
        &[Value::int(WARNING)],
    )?;
    let root = call(
        interp,
        Value::py_class(root_logger_cls),
        &[Value::int(WARNING)],
    )?;
    let manager = call(
        interp,
        Value::py_class(manager_cls),
        std::slice::from_ref(&root),
    )?;

    {
        let mut lc = logger_cls.borrow_mut();
        lc.attrs.insert("root".to_string(), root.clone());
        lc.attrs.insert("manager".to_string(), manager.clone());
        lc.bump_mutation_version();
    }

    {
        let mut m = module.borrow_mut();
        m.attrs
            .insert("_defaultFormatter".to_string(), default_formatter.clone());
        m.attrs.insert(
            "_defaultLastResort".to_string(),
            default_last_resort.clone(),
        );
        m.attrs
            .insert("lastResort".to_string(), default_last_resort.clone());
        m.attrs.insert("root".to_string(), root.clone());
    }

    with_state_mut(|s| {
        s.default_formatter = default_formatter;
        s.default_last_resort = default_last_resort;
        s.root = root;
        s.manager = manager;
    })?;

    Ok(())
}

fn opt_or_none(opt: OptValueRef<'_>) -> Value {
    opt.as_value().cloned().unwrap_or_else(Value::none)
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__author__" => Value::string(AUTHOR),
        "__status__" => Value::string(STATUS),
        "__version__" => Value::string(VERSION),
        "__date__" => Value::string(DATE),
        "BASIC_FORMAT" => Value::string(BASIC_FORMAT),
        "CRITICAL" => Value::int(CRITICAL),
        "FATAL" => Value::int(FATAL),
        "ERROR" => Value::int(ERROR),
        "WARNING" => Value::int(WARNING),
        "WARN" => Value::int(WARN),
        "INFO" => Value::int(INFO),
        "DEBUG" => Value::int(DEBUG),
        "NOTSET" => Value::int(NOTSET),
        "raiseExceptions" => Value::bool_(true),
        "logThreads" => Value::bool_(true),
        "logMultiprocessing" => Value::bool_(true),
        "logProcesses" => Value::bool_(true),
        "logAsyncioTasks" => Value::bool_(true),
    }

    // ── Private helpers (moved out of module namespace in `post_load_init`) ──

    fn _open_log_file(args) -> Result<Value> {
        let _ = _interp;
        log_file::open_log_file_impl(FN_NAME, args)
    }

    class _RLock {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::rlock_init(_interp, self_val.0)
        }

        fn acquire(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(true.into())] _blocking: PyBool,
            #[default(OptionalArg::Omitted)] _timeout: OptValueRef<'_>,
        ) -> Result<Value> {
            support::rlock_acquire(_interp, self_val.0)
        }

        fn release(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::rlock_release(_interp, self_val.0)
        }

        fn __enter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::rlock_enter(_interp, self_val.0)
        }

        fn __exit__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] _exc_type: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] _exc_val: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] _exc_tb: OptValueRef<'_>,
        ) -> Result<Value> {
            support::rlock_exit(_interp, self_val.0)
        }

        fn _at_fork_reinit(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::rlock_at_fork_reinit(_interp, self_val.0)
        }
    }

    class _HandlerRef {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            handler: PyValue,
        ) -> Result<Value> {
            support::handler_ref_init(_interp, self_val.0, handler.0)
        }

        fn __call__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            support::handler_ref_call(_interp, self_val.0)
        }
    }

    // ── Level & lock & frame functions ───────────────────────────────────────

    #[py_name = "getLevelNamesMapping"]
    fn get_level_names_mapping() -> Result<Value> {
        support::get_level_names_mapping(_interp)
    }

    #[py_name = "getLevelName"]
    fn get_level_name(level: PyValue) -> Result<Value> {
        support::get_level_name(_interp, &level.0)
    }

    #[py_name = "addLevelName"]
    #[allow(non_snake_case)]
    fn add_level_name(level: PyValue, levelName: PyValue) -> Result<Value> {
        support::add_level_name(_interp, level.0, levelName.0)
    }

    fn currentframe() -> Result<Value> {
        support::currentframe(_interp)
    }

    fn _is_internal_frame(frame: PyValue) -> Result<Value> {
        Ok(Value::bool_(support::is_internal_frame(_interp, &frame.0)?))
    }

    #[py_name = "_checkLevel"]
    fn check_level(level: PyValue) -> Result<Value> {
        support::check_level(_interp, &level.0)
    }

    #[py_name = "_acquireLock"]
    fn acquire_lock() -> Result<Value> {
        support::acquire_lock(_interp)?;
        Ok(Value::none())
    }

    #[py_name = "_releaseLock"]
    fn release_lock() -> Result<Value> {
        support::release_lock(_interp)?;
        Ok(Value::none())
    }

    // ── LogRecord & factories ────────────────────────────────────────────────

    class LogRecord {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            level: PyValue,
            pathname: PyValue,
            lineno: PyValue,
            msg: PyValue,
            args: PyValue,
            exc_info: PyValue,
            #[default(OptionalArg::Omitted)] func: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] sinfo: OptValueRef<'_>,
            #[varkwargs] _kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            record::log_record_init(
                _interp,
                self_val.0,
                name.0,
                level.0,
                pathname.0,
                lineno.0,
                msg.0,
                args.0,
                exc_info.0,
                opt_or_none(func),
                opt_or_none(sinfo),
            )
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            record::log_record_repr(_interp, self_val.0)
        }

        #[py_name = "getMessage"]
        fn get_message(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            record::log_record_get_message(_interp, self_val.0)
        }
    }

    #[py_name = "setLogRecordFactory"]
    fn set_log_record_factory(factory: PyValue) -> Result<Value> {
        let _ = _interp;
        record::set_log_record_factory(factory.0)
    }

    #[py_name = "getLogRecordFactory"]
    fn get_log_record_factory() -> Result<Value> {
        let _ = _interp;
        record::get_log_record_factory()
    }

    #[py_name = "makeLogRecord"]
    fn make_log_record(dict: PyValue) -> Result<Value> {
        record::make_log_record(_interp, dict.0)
    }

    // ── Formatting styles, Formatter, BufferingFormatter ─────────────────────

    class PercentStyle {
        constants {
            "default_format" => Value::string("%(message)s"),
            "asctime_format" => Value::string("%(asctime)s"),
            "asctime_search" => Value::string("%(asctime)"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            fmt: PyValue,
            #[keyword_only] #[default(OptionalArg::Omitted)] defaults: OptValueRef<'_>,
        ) -> Result<Value> {
            formatter::percent_style_init(_interp, self_val.0, fmt.0, opt_or_none(defaults))
        }

        #[py_name = "usesTime"]
        fn uses_time(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::percent_style_uses_time(_interp, self_val.0)
        }

        fn validate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::percent_style_validate(_interp, self_val.0)
        }

        fn _format(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            formatter::percent_style_format_inner(_interp, self_val.0, &record.0)
        }

        fn format(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            formatter::percent_style_format(_interp, self_val.0, &record.0)
        }
    }

    class StrFormatStyle("PercentStyle") {
        constants {
            "default_format" => Value::string("{message}"),
            "asctime_format" => Value::string("{asctime}"),
            "asctime_search" => Value::string("{asctime"),
        }

        fn _format(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            formatter::str_format_style_format_inner(_interp, self_val.0, &record.0)
        }

        fn validate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::str_format_style_validate(_interp, self_val.0)
        }
    }

    class StringTemplateStyle("PercentStyle") {
        constants {
            "default_format" => Value::string("${message}"),
            "asctime_format" => Value::string("${asctime}"),
            "asctime_search" => Value::string("${asctime}"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            formatter::string_template_style_init(_interp, self_val.0, args, &kwargs)
        }

        #[py_name = "usesTime"]
        fn uses_time(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::string_template_style_uses_time(_interp, self_val.0)
        }

        fn validate(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::string_template_style_validate(_interp, self_val.0)
        }

        fn _format(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            formatter::string_template_style_format_inner(_interp, self_val.0, &record.0)
        }
    }

    class Formatter {
        constants {
            "default_time_format" => Value::string("%Y-%m-%d %H:%M:%S"),
            "default_msec_format" => Value::string("%s,%03d"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] fmt: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] datefmt: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] style: OptValueRef<'_>,
            #[default(true.into())] validate: PyBool,
            #[keyword_only] #[default(OptionalArg::Omitted)] defaults: OptValueRef<'_>,
        ) -> Result<Value> {
            let style_val = style
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::string("%"));
            formatter::formatter_init(
                _interp,
                self_val.0,
                opt_or_none(fmt),
                opt_or_none(datefmt),
                style_val,
                validate.0,
                opt_or_none(defaults),
            )
        }

        #[py_name = "formatTime"]
        fn format_time(
            #[positional_only] self_val: PyValueRef<'_>,
            record: PyValue,
            #[default(OptionalArg::Omitted)] datefmt: OptValueRef<'_>,
        ) -> Result<Value> {
            formatter::formatter_format_time(_interp, self_val.0, &record.0, opt_or_none(datefmt))
        }

        #[py_name = "formatException"]
        fn format_exception(
            #[positional_only] _self_val: PyValueRef<'_>,
            ei: PyValue,
        ) -> Result<Value> {
            formatter::formatter_format_exception(_interp, &ei.0)
        }

        #[py_name = "usesTime"]
        fn uses_time(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::formatter_uses_time(_interp, self_val.0)
        }

        #[py_name = "formatMessage"]
        fn format_message(
            #[positional_only] self_val: PyValueRef<'_>,
            record: PyValue,
        ) -> Result<Value> {
            formatter::formatter_format_message(_interp, self_val.0, &record.0)
        }

        #[py_name = "formatStack"]
        fn format_stack(
            #[positional_only] _self_val: PyValueRef<'_>,
            stack_info: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            formatter::formatter_format_stack(stack_info.0)
        }

        fn format(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            formatter::formatter_format(_interp, self_val.0, &record.0)
        }
    }

    class BufferingFormatter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] linefmt: OptValueRef<'_>,
        ) -> Result<Value> {
            formatter::buffering_formatter_init(_interp, self_val.0, opt_or_none(linefmt))
        }

        #[py_name = "formatHeader"]
        fn format_header(
            #[positional_only] _self_val: PyValueRef<'_>,
            _records: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(Value::string(""))
        }

        #[py_name = "formatFooter"]
        fn format_footer(
            #[positional_only] _self_val: PyValueRef<'_>,
            _records: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(Value::string(""))
        }

        fn format(#[positional_only] self_val: PyValueRef<'_>, records: PyValue) -> Result<Value> {
            formatter::buffering_formatter_format(_interp, self_val.0, &records.0)
        }
    }

    // ── Filter & Filterer ────────────────────────────────────────────────────

    class Filter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] name: OptValueRef<'_>,
        ) -> Result<Value> {
            let name_val = name
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::string(""));
            filter::filter_init(_interp, self_val.0, name_val)
        }

        fn filter(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            filter::filter_filter(_interp, self_val.0, &record.0)
        }
    }

    class Filterer {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            filter::filterer_init(_interp, self_val.0)
        }

        #[py_name = "addFilter"]
        fn add_filter(#[positional_only] self_val: PyValueRef<'_>, filter: PyValue) -> Result<Value> {
            filter::filterer_add_filter(_interp, self_val.0, filter.0)
        }

        #[py_name = "removeFilter"]
        fn remove_filter(
            #[positional_only] self_val: PyValueRef<'_>,
            filter: PyValue,
        ) -> Result<Value> {
            filter::filterer_remove_filter(_interp, self_val.0, filter.0)
        }

        fn filter(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            filter::filterer_filter(_interp, self_val.0, record.0)
        }
    }

    // ── Handler functions & classes ──────────────────────────────────────────

    #[py_name = "getHandlerByName"]
    fn get_handler_by_name(name: PyValue) -> Result<Value> {
        handler::get_handler_by_name(_interp, name.0)
    }

    #[py_name = "getHandlerNames"]
    fn get_handler_names() -> Result<Value> {
        handler::get_handler_names(_interp)
    }

    class Handler("Filterer") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] level: OptValueRef<'_>,
        ) -> Result<Value> {
            let lvl = level
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::int(NOTSET));
            handler::handler_init(_interp, self_val.0, &lvl)
        }

        fn get_name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_get_name(_interp, self_val.0)
        }

        fn set_name(#[positional_only] self_val: PyValueRef<'_>, name: PyValue) -> Result<Value> {
            handler::handler_set_name(_interp, self_val.0, name.0)
        }

        #[py_name = "createLock"]
        fn create_lock(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_create_lock(_interp, self_val.0)
        }

        fn _at_fork_reinit(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_at_fork_reinit(_interp, self_val.0)
        }

        fn acquire(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_acquire(_interp, self_val.0)
        }

        fn release(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_release(_interp, self_val.0)
        }

        #[py_name = "setLevel"]
        fn set_level(#[positional_only] self_val: PyValueRef<'_>, level: PyValue) -> Result<Value> {
            handler::handler_set_level(_interp, self_val.0, &level.0)
        }

        fn format(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            handler::handler_format(_interp, self_val.0, &record.0)
        }

        fn emit(#[positional_only] _self_val: PyValueRef<'_>, _record: PyValue) -> Result<Value> {
            let _ = _interp;
            handler::handler_emit()
        }

        fn handle(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            handler::handler_handle(_interp, self_val.0, record.0)
        }

        #[py_name = "setFormatter"]
        fn set_formatter(
            #[positional_only] self_val: PyValueRef<'_>,
            fmt: PyValue,
        ) -> Result<Value> {
            handler::handler_set_formatter(_interp, self_val.0, fmt.0)
        }

        fn flush(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_close(_interp, self_val.0)
        }

        #[py_name = "handleError"]
        fn handle_error(
            #[positional_only] _self_val: PyValueRef<'_>,
            record: PyValue,
        ) -> Result<Value> {
            handler::handler_handle_error(_interp, &record.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::handler_repr(_interp, self_val.0)
        }
    }

    class StreamHandler("Handler") {
        constants {
            "terminator" => Value::string("\n"),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] stream: OptValueRef<'_>,
        ) -> Result<Value> {
            handler::stream_handler_init(_interp, self_val.0, opt_or_none(stream))
        }

        fn flush(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::stream_handler_flush(_interp, self_val.0)
        }

        fn emit(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            handler::stream_handler_emit(_interp, self_val.0, &record.0)
        }

        #[py_name = "setStream"]
        fn set_stream(
            #[positional_only] self_val: PyValueRef<'_>,
            stream: PyValue,
        ) -> Result<Value> {
            handler::stream_handler_set_stream(_interp, self_val.0, stream.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::stream_handler_repr(_interp, self_val.0)
        }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] item: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(make_generic_alias(cls.0, item.0))
        }
    }

    class FileHandler("StreamHandler") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            filename: PyValue,
            #[default(OptionalArg::Omitted)] mode: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(false.into())] delay: PyBool,
            #[default(OptionalArg::Omitted)] errors: OptValueRef<'_>,
        ) -> Result<Value> {
            let mode_val = mode
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::string("a"));
            handler::file_handler_init(
                _interp,
                self_val.0,
                filename.0,
                mode_val,
                opt_or_none(encoding),
                delay.0,
                opt_or_none(errors),
            )
        }

        fn close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::file_handler_close(_interp, self_val.0)
        }

        fn _open(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::file_handler_open(_interp, self_val.0)
        }

        fn emit(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            handler::file_handler_emit(_interp, self_val.0, &record.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::file_handler_repr(_interp, self_val.0)
        }
    }

    class NullHandler("Handler") {
        fn handle(#[positional_only] _self_val: PyValueRef<'_>, _record: PyValue) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn emit(#[positional_only] _self_val: PyValueRef<'_>, _record: PyValue) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        #[py_name = "createLock"]
        fn create_lock(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            handler::null_handler_create_lock(_interp, self_val.0)
        }

        fn _at_fork_reinit(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }
    }

    class _StderrHandler("StreamHandler") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] level: OptValueRef<'_>,
        ) -> Result<Value> {
            let lvl = level
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::int(NOTSET));
            handler::stderr_handler_init(_interp, self_val.0, lvl)
        }

        #[getter]
        fn stream(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            handler::stderr_handler_stream(_interp)
        }
    }

    // ── PlaceHolder, Manager, Logger, RootLogger, LoggerAdapter ──────────────

    class PlaceHolder {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            alogger: PyValue,
        ) -> Result<Value> {
            logger::placeholder_init(_interp, self_val.0, alogger.0)
        }

        fn append(#[positional_only] self_val: PyValueRef<'_>, alogger: PyValue) -> Result<Value> {
            logger::placeholder_append(_interp, self_val.0, alogger.0)
        }
    }

    #[py_name = "setLoggerClass"]
    fn set_logger_class(klass: PyValue) -> Result<Value> {
        logger::set_logger_class(_interp, klass.0)
    }

    #[py_name = "getLoggerClass"]
    fn get_logger_class() -> Result<Value> {
        let _ = _interp;
        logger::get_logger_class()
    }

    class Manager {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            rootnode: PyValue,
        ) -> Result<Value> {
            logger::manager_init(_interp, self_val.0, rootnode.0)
        }

        #[getter]
        fn disable(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::manager_get_disable(_interp, self_val.0)
        }

        #[setter("disable")]
        fn set_disable(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            logger::manager_set_disable(_interp, self_val.0, &value.0)
        }

        #[py_name = "getLogger"]
        fn get_logger(#[positional_only] self_val: PyValueRef<'_>, name: PyValue) -> Result<Value> {
            logger::manager_get_logger(_interp, self_val.0, name.0)
        }

        #[py_name = "setLoggerClass"]
        fn set_logger_class(
            #[positional_only] self_val: PyValueRef<'_>,
            klass: PyValue,
        ) -> Result<Value> {
            logger::manager_set_logger_class(_interp, self_val.0, klass.0)
        }

        #[py_name = "setLogRecordFactory"]
        fn set_log_record_factory(
            #[positional_only] self_val: PyValueRef<'_>,
            factory: PyValue,
        ) -> Result<Value> {
            logger::manager_set_log_record_factory(_interp, self_val.0, factory.0)
        }

        #[py_name = "_fixupParents"]
        fn fixup_parents(
            #[positional_only] self_val: PyValueRef<'_>,
            alogger: PyValue,
        ) -> Result<Value> {
            logger::manager_fixup_parents(_interp, self_val.0, &alogger.0)
        }

        #[py_name = "_fixupChildren"]
        fn fixup_children(
            #[positional_only] _self_val: PyValueRef<'_>,
            ph: PyValue,
            alogger: PyValue,
        ) -> Result<Value> {
            logger::manager_fixup_children(_interp, &ph.0, &alogger.0)
        }

        fn _clear_cache(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::manager_clear_cache(_interp, self_val.0)
        }
    }

    class Logger("Filterer") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[default(OptionalArg::Omitted)] level: OptValueRef<'_>,
        ) -> Result<Value> {
            let lvl = level
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::int(NOTSET));
            logger::logger_init(_interp, self_val.0, name.0, &lvl)
        }

        #[py_name = "setLevel"]
        fn set_level(#[positional_only] self_val: PyValueRef<'_>, level: PyValue) -> Result<Value> {
            logger::logger_set_level(_interp, self_val.0, &level.0)
        }

        fn debug(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_debug(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn info(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_info(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn warning(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_warning(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn warn(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_warn(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn error(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_error(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn exception(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[default(OptionalArg::Omitted)] exc_info: OptValueRef<'_>,
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let ei = exc_info
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(true));
            logger::logger_exception(_interp, self_val.0, msg.0, args, ei, &kwargs)
        }

        fn critical(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_critical(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn fatal(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_fatal(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn log(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_log(_interp, self_val.0, level.0, msg.0, args, &kwargs)
        }

        #[py_name = "findCaller"]
        fn find_caller(
            #[positional_only] _self_val: PyValueRef<'_>,
            #[default(false.into())] stack_info: PyBool,
            #[default(1_i64.into())] stacklevel: PyIndex,
        ) -> Result<Value> {
            let sl = stacklevel.expect_i64(FN_NAME, "stacklevel")?;
            logger::logger_find_caller(_interp, stack_info.0, sl)
        }

        #[py_name = "makeRecord"]
        fn make_record(
            #[positional_only] _self_val: PyValueRef<'_>,
            name: PyValue,
            level: PyValue,
            r#fn: PyValue,
            lno: PyValue,
            msg: PyValue,
            args: PyValue,
            exc_info: PyValue,
            #[default(OptionalArg::Omitted)] func: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] sinfo: OptValueRef<'_>,
        ) -> Result<Value> {
            logger::logger_make_record(
                _interp,
                name.0,
                level.0,
                r#fn.0,
                lno.0,
                msg.0,
                args.0,
                exc_info.0,
                opt_or_none(func),
                opt_or_none(extra),
                opt_or_none(sinfo),
            )
        }

        fn _log(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
            msg: PyValue,
            args: PyValue,
            #[default(OptionalArg::Omitted)] exc_info: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
            #[default(false.into())] stack_info: PyBool,
            #[default(1_i64.into())] stacklevel: PyIndex,
        ) -> Result<Value> {
            let sl = stacklevel.expect_i64(FN_NAME, "stacklevel")?;
            logger::logger_internal_log(
                _interp,
                self_val.0,
                level.0,
                msg.0,
                args.0,
                opt_or_none(exc_info),
                opt_or_none(extra),
                stack_info.0,
                sl,
            )
        }

        fn handle(#[positional_only] self_val: PyValueRef<'_>, record: PyValue) -> Result<Value> {
            logger::logger_handle(_interp, self_val.0, record.0)
        }

        #[py_name = "addHandler"]
        fn add_handler(#[positional_only] self_val: PyValueRef<'_>, hdlr: PyValue) -> Result<Value> {
            logger::logger_add_handler(_interp, self_val.0, hdlr.0)
        }

        #[py_name = "removeHandler"]
        fn remove_handler(
            #[positional_only] self_val: PyValueRef<'_>,
            hdlr: PyValue,
        ) -> Result<Value> {
            logger::logger_remove_handler(_interp, self_val.0, hdlr.0)
        }

        #[py_name = "hasHandlers"]
        fn has_handlers(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_has_handlers(_interp, self_val.0)
        }

        #[py_name = "callHandlers"]
        fn call_handlers(
            #[positional_only] self_val: PyValueRef<'_>,
            record: PyValue,
        ) -> Result<Value> {
            logger::logger_call_handlers(_interp, self_val.0, &record.0)
        }

        #[py_name = "getEffectiveLevel"]
        fn get_effective_level(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_get_effective_level(_interp, self_val.0)
        }

        #[py_name = "isEnabledFor"]
        fn is_enabled_for(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
        ) -> Result<Value> {
            logger::logger_is_enabled_for(_interp, self_val.0, &level.0)
        }

        #[py_name = "getChild"]
        fn get_child(#[positional_only] self_val: PyValueRef<'_>, suffix: PyValue) -> Result<Value> {
            logger::logger_get_child(_interp, self_val.0, suffix.0)
        }

        #[py_name = "getChildren"]
        fn get_children(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_get_children(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_repr(_interp, self_val.0)
        }

        fn __reduce__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_reduce(_interp, self_val.0)
        }
    }

    class RootLogger("Logger") {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>, level: PyValue) -> Result<Value> {
            logger::root_logger_init(_interp, self_val.0, level.0)
        }

        fn __reduce__(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            logger::root_logger_reduce()
        }
    }

    class LoggerAdapter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            logger: PyValue,
            #[default(OptionalArg::Omitted)] extra: OptValueRef<'_>,
        ) -> Result<Value> {
            logger::logger_adapter_init(_interp, self_val.0, logger.0, opt_or_none(extra))
        }

        fn process(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            kwargs: PyValue,
        ) -> Result<Value> {
            logger::logger_adapter_process(_interp, self_val.0, msg.0, kwargs.0)
        }

        fn debug(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_debug(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn info(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_info(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn warning(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_warning(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn warn(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_warn(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn error(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_error(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn exception(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[default(OptionalArg::Omitted)] exc_info: OptValueRef<'_>,
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            let ei = exc_info
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::bool_(true));
            logger::logger_adapter_exception(_interp, self_val.0, msg.0, args, ei, &kwargs)
        }

        fn critical(
            #[positional_only] self_val: PyValueRef<'_>,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_critical(_interp, self_val.0, msg.0, args, &kwargs)
        }

        fn log(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
            msg: PyValue,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_log(_interp, self_val.0, level.0, msg.0, args, &kwargs)
        }

        #[py_name = "isEnabledFor"]
        fn is_enabled_for(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
        ) -> Result<Value> {
            logger::logger_adapter_is_enabled_for(_interp, self_val.0, level.0)
        }

        #[py_name = "setLevel"]
        fn set_level(#[positional_only] self_val: PyValueRef<'_>, level: PyValue) -> Result<Value> {
            logger::logger_adapter_set_level(_interp, self_val.0, level.0)
        }

        #[py_name = "getEffectiveLevel"]
        fn get_effective_level(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_adapter_get_effective_level(_interp, self_val.0)
        }

        #[py_name = "hasHandlers"]
        fn has_handlers(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_adapter_has_handlers(_interp, self_val.0)
        }

        fn _log(
            #[positional_only] self_val: PyValueRef<'_>,
            level: PyValue,
            msg: PyValue,
            args: PyValue,
            #[varkwargs] kwargs: Vec<(String, Value)>,
        ) -> Result<Value> {
            logger::logger_adapter_internal_log(_interp, self_val.0, level.0, msg.0, args.0, &kwargs)
        }

        #[getter]
        fn manager(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_adapter_get_manager(_interp, self_val.0)
        }

        #[setter("manager")]
        fn set_manager(
            #[positional_only] self_val: PyValueRef<'_>,
            value: PyValue,
        ) -> Result<Value> {
            logger::logger_adapter_set_manager(_interp, self_val.0, value.0)
        }

        #[getter]
        fn name(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_adapter_get_name(_interp, self_val.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            logger::logger_adapter_repr(_interp, self_val.0)
        }

        #[classmethod]
        fn __class_getitem__(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] item: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(make_generic_alias(cls.0, item.0))
        }
    }

    // ── Module-level configuration, convenience functions, warnings ──────────

    #[py_name = "basicConfig"]
    fn basic_config(#[varkwargs] kwargs: IndexMap<String, Value>) -> Result<Value> {
        config_api::basic_config(_interp, kwargs)
    }

    #[py_name = "getLogger"]
    fn get_logger(#[default(OptionalArg::Omitted)] name: OptValueRef<'_>) -> Result<Value> {
        logger::get_logger(_interp, opt_or_none(name))
    }

    fn critical(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::critical(_interp, msg.0, args, &kwargs)
    }

    fn fatal(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::fatal(_interp, msg.0, args, &kwargs)
    }

    fn error(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::error(_interp, msg.0, args, &kwargs)
    }

    fn exception(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[default(OptionalArg::Omitted)] exc_info: OptValueRef<'_>,
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        let ei = exc_info
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::bool_(true));
        config_api::exception(_interp, msg.0, args, ei, &kwargs)
    }

    fn warning(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::warning(_interp, msg.0, args, &kwargs)
    }

    fn warn(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::warn(_interp, msg.0, args, &kwargs)
    }

    fn info(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::info(_interp, msg.0, args, &kwargs)
    }

    fn debug(
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::debug(_interp, msg.0, args, &kwargs)
    }

    fn log(
        level: PyValue,
        msg: PyValue,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: Vec<(String, Value)>,
    ) -> Result<Value> {
        config_api::log(_interp, level.0, msg.0, args, &kwargs)
    }

    fn disable(#[default(OptionalArg::Omitted)] level: OptValueRef<'_>) -> Result<Value> {
        let lvl = level
            .as_value()
            .cloned()
            .unwrap_or_else(|| Value::int(CRITICAL));
        config_api::disable(_interp, lvl)
    }

    #[allow(non_snake_case)]
    fn shutdown(#[default(OptionalArg::Omitted)] handlerList: OptValueRef<'_>) -> Result<Value> {
        config_api::shutdown(_interp, handlerList.as_value().cloned())
    }

    fn _showwarning(
        message: PyValue,
        category: PyValue,
        filename: PyValue,
        lineno: PyValue,
        #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        #[default(OptionalArg::Omitted)] line: OptValueRef<'_>,
    ) -> Result<Value> {
        config_api::showwarning(
            _interp,
            message.0,
            category.0,
            filename.0,
            lineno.0,
            opt_or_none(file),
            opt_or_none(line),
        )
    }

    #[py_name = "captureWarnings"]
    fn capture_warnings(capture: PyBool) -> Result<Value> {
        config_api::capture_warnings(_interp, capture.0)
    }
}
