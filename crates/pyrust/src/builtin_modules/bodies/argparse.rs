// `argparse` module — 100% native Rust port of CPython 3.12.3's
// `Lib/argparse.py` (issues #3150, #3670).
//
// Implements `ArgumentParser`, `ArgumentError`, `ArgumentTypeError`,
// `BooleanOptionalAction`, `FileType`, `HelpFormatter`,
// `ArgumentDefaultsHelpFormatter`, `RawDescriptionHelpFormatter`,
// `RawTextHelpFormatter`, `MetavarTypeHelpFormatter`, `Namespace`, `Action`,
// `_AttributeHolder`, `_ActionsContainer`, `_ArgumentGroup`,
// `_MutuallyExclusiveGroup`, all built-in action classes, and all constants —
// with full Python subclassing support, per-interpreter `gil_local!` state,
// and no Python-source injection.
//
// Reference: CPython 3.12.3 `Lib/argparse.py`

#[path = "argparse/actions.rs"]
mod actions;
#[path = "argparse/container.rs"]
mod container;
#[path = "argparse/docs.rs"]
mod docs;
#[path = "argparse/formatter.rs"]
mod formatter;
#[path = "argparse/parser.rs"]
mod parser;
#[path = "argparse/support.rs"]
mod support;

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use self::formatter::SubactionsIterState;
use self::support::{
    ALL, ONE_OR_MORE, OPTIONAL, PARSER, REMAINDER, SUPPRESS, State, UNRECOGNIZED_ARGS_ATTR,
    VERSION, ZERO_OR_MORE, call, class_of, deprecated_default_val, install_state, set_class_doc,
    suppress_val, with_state,
};
use crate::error::Result;
use crate::interpreter::builtin_args::{OptValueRef, OptionalArg, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

/// The docstring of a native `argparse` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Wire docstrings, nested classes (`HelpFormatter._Section`,
/// `_SubParsersAction._ChoicesPseudoAction`), canonical sentinels (`SUPPRESS`,
/// `_deprecated_default`), `gettext` bindings (`_`, `ngettext`), compiled
/// regex patterns, `__all__`, and per-interpreter `gil_local!` state.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // 1. Remove private helper classes/functions from the public module dict.
    let (section_cls, choices_pseudo_cls, metavar_fmt_cls, subactions_iter_cls, identity_fn) = {
        let mut m = module.borrow_mut();
        let sec = m.attrs.shift_remove("_Section");
        let cpa = m.attrs.shift_remove("_ChoicesPseudoAction");
        let mvf = m.attrs.shift_remove("_MetavarFormatter");
        let sai = m.attrs.shift_remove("_SubactionsIter");
        let id_fn = m
            .attrs
            .shift_remove("_identity")
            .unwrap_or_else(Value::none);
        (
            class_of(sec, "_Section")?,
            class_of(cpa, "_ChoicesPseudoAction")?,
            class_of(mvf, "_MetavarFormatter")?,
            class_of(sai, "_SubactionsIter")?,
            id_fn,
        )
    };

    // 2. Look up all classes defined in `pyrust_module!`.
    let (
        argument_error_class,
        argument_type_error_class,
        help_formatter_class,
        boolean_optional_action_class,
        store_action_class,
        store_const_action_class,
        store_true_action_class,
        store_false_action_class,
        append_action_class,
        append_const_action_class,
        count_action_class,
        help_action_class,
        version_action_class,
        sub_parsers_action_class,
        extend_action_class,
        file_type_class,
        namespace_class,
        argument_group_class,
        mutually_exclusive_group_class,
        argument_parser_class,
    ) = {
        let m = module.borrow();
        (
            class_of(m.get_attr_value("ArgumentError"), "ArgumentError")?,
            class_of(m.get_attr_value("ArgumentTypeError"), "ArgumentTypeError")?,
            class_of(m.get_attr_value("HelpFormatter"), "HelpFormatter")?,
            class_of(
                m.get_attr_value("BooleanOptionalAction"),
                "BooleanOptionalAction",
            )?,
            class_of(m.get_attr_value("_StoreAction"), "_StoreAction")?,
            class_of(m.get_attr_value("_StoreConstAction"), "_StoreConstAction")?,
            class_of(m.get_attr_value("_StoreTrueAction"), "_StoreTrueAction")?,
            class_of(m.get_attr_value("_StoreFalseAction"), "_StoreFalseAction")?,
            class_of(m.get_attr_value("_AppendAction"), "_AppendAction")?,
            class_of(m.get_attr_value("_AppendConstAction"), "_AppendConstAction")?,
            class_of(m.get_attr_value("_CountAction"), "_CountAction")?,
            class_of(m.get_attr_value("_HelpAction"), "_HelpAction")?,
            class_of(m.get_attr_value("_VersionAction"), "_VersionAction")?,
            class_of(m.get_attr_value("_SubParsersAction"), "_SubParsersAction")?,
            class_of(m.get_attr_value("_ExtendAction"), "_ExtendAction")?,
            class_of(m.get_attr_value("FileType"), "FileType")?,
            class_of(m.get_attr_value("Namespace"), "Namespace")?,
            class_of(m.get_attr_value("_ArgumentGroup"), "_ArgumentGroup")?,
            class_of(
                m.get_attr_value("_MutuallyExclusiveGroup"),
                "_MutuallyExclusiveGroup",
            )?,
            class_of(m.get_attr_value("ArgumentParser"), "ArgumentParser")?,
        )
    };

    // 3. Attach nested classes `_Section` and `_ChoicesPseudoAction`.
    {
        let mut sc = section_cls.borrow_mut();
        sc.qualname = "HelpFormatter._Section".to_string();
        sc.attrs.insert(
            "__qualname__".to_string(),
            Value::string("HelpFormatter._Section"),
        );
        sc.bump_mutation_version();
    }
    {
        let mut hfc = help_formatter_class.borrow_mut();
        hfc.attrs.insert(
            "_Section".to_string(),
            Value::py_class(Rc::clone(&section_cls)),
        );
        hfc.bump_mutation_version();
    }
    {
        let mut cpc = choices_pseudo_cls.borrow_mut();
        cpc.qualname = "_SubParsersAction._ChoicesPseudoAction".to_string();
        cpc.attrs.insert(
            "__qualname__".to_string(),
            Value::string("_SubParsersAction._ChoicesPseudoAction"),
        );
        cpc.bump_mutation_version();
    }
    {
        let mut spc = sub_parsers_action_class.borrow_mut();
        spc.attrs.insert(
            "_ChoicesPseudoAction".to_string(),
            Value::py_class(Rc::clone(&choices_pseudo_cls)),
        );
        spc.bump_mutation_version();
    }

    // 4. Attach CPython 3.12.3 docstrings to all documented classes.
    let class_docs: &[(&str, &str)] = &[
        ("_AttributeHolder", docs::ATTRIBUTE_HOLDER_DOC),
        ("HelpFormatter", docs::HELP_FORMATTER_DOC),
        (
            "RawDescriptionHelpFormatter",
            docs::RAW_DESCRIPTION_HELP_FORMATTER_DOC,
        ),
        ("RawTextHelpFormatter", docs::RAW_TEXT_HELP_FORMATTER_DOC),
        (
            "ArgumentDefaultsHelpFormatter",
            docs::ARGUMENT_DEFAULTS_HELP_FORMATTER_DOC,
        ),
        (
            "MetavarTypeHelpFormatter",
            docs::METAVAR_TYPE_HELP_FORMATTER_DOC,
        ),
        ("ArgumentError", docs::ARGUMENT_ERROR_DOC),
        ("ArgumentTypeError", docs::ARGUMENT_TYPE_ERROR_DOC),
        ("Action", docs::ACTION_DOC),
        ("FileType", docs::FILE_TYPE_DOC),
        ("Namespace", docs::NAMESPACE_DOC),
        ("ArgumentParser", docs::ARGUMENT_PARSER_DOC),
    ];
    for (cls_name, doc) in class_docs {
        let cls = class_of(module.borrow().get_attr_value(cls_name), cls_name)?;
        set_class_doc(&cls, doc);
    }

    // 5. Compile standard regexes via `re`.
    let re_mod = interp.load_module("re")?;
    let re_compile = interp.get_attr(&re_mod, "compile")?;
    let re_ascii = interp.get_attr(&re_mod, "ASCII")?;
    let whitespace_matcher = call(
        interp,
        re_compile.clone(),
        &[Value::string(r"\s+"), re_ascii],
    )?;
    let long_break_matcher = call(interp, re_compile.clone(), &[Value::string(r"\n\n\n+")])?;
    let negative_number_matcher =
        call(interp, re_compile, &[Value::string(r"^-\d+$|^-\d*\.\d+$")])?;

    // 6. Bind gettext helpers (`_`, `ngettext`), canonical sentinels, and `__all__`.
    let gettext_mod = interp.load_module("gettext")?;
    let gettext_fn = interp.get_attr(&gettext_mod, "gettext")?;
    let ngettext_fn = interp.get_attr(&gettext_mod, "ngettext")?;

    let suppress = Value::string(SUPPRESS);
    let object_cls = Value::py_class(crate::interpreter::object_class_singleton());
    let deprecated_default = call(interp, object_cls, &[])?;
    let all_val = Value::list(ALL.iter().map(|s| Value::string(*s)).collect());

    {
        let mut m = module.borrow_mut();
        m.attrs.insert("__all__".to_string(), all_val);
        m.attrs.insert("_".to_string(), gettext_fn);
        m.attrs.insert("ngettext".to_string(), ngettext_fn);
        m.attrs.insert("SUPPRESS".to_string(), suppress.clone());
        m.attrs.insert(
            "_deprecated_default".to_string(),
            deprecated_default.clone(),
        );
    }

    // 7. Install per-interpreter `gil_local!` state.
    install_state(State {
        module: Rc::clone(module),
        suppress,
        deprecated_default,
        argument_error_class,
        argument_type_error_class,
        help_formatter_class,
        metavar_formatter_class: metavar_fmt_cls,
        subactions_iter_class: subactions_iter_cls,
        choices_pseudo_action_class: choices_pseudo_cls,
        boolean_optional_action_class,
        store_action_class,
        store_const_action_class,
        store_true_action_class,
        store_false_action_class,
        append_action_class,
        append_const_action_class,
        count_action_class,
        help_action_class,
        version_action_class,
        sub_parsers_action_class,
        extend_action_class,
        file_type_class,
        namespace_class,
        argument_group_class,
        mutually_exclusive_group_class,
        argument_parser_class,
        identity_fn,
        whitespace_matcher,
        long_break_matcher,
        negative_number_matcher,
    });

    Ok(())
}

fn opt_or_none(opt: OptValueRef<'_>) -> Value {
    opt.as_value().cloned().unwrap_or_else(Value::none)
}

fn opt_or_bool(opt: OptValueRef<'_>, default: bool) -> Value {
    opt.as_value()
        .cloned()
        .unwrap_or_else(|| Value::bool_(default))
}

fn opt_or_int(opt: OptValueRef<'_>, default: i64) -> Value {
    opt.as_value()
        .cloned()
        .unwrap_or_else(|| Value::int(default))
}

fn opt_or_str(opt: OptValueRef<'_>, default: &str) -> Value {
    opt.as_value()
        .cloned()
        .unwrap_or_else(|| Value::string(default))
}

fn opt_or_suppress(opt: OptValueRef<'_>) -> Result<Value> {
    match opt.as_value() {
        Some(v) => Ok(v.clone()),
        None => suppress_val(),
    }
}

fn opt_or_deprecated_default(opt: OptValueRef<'_>) -> Result<Value> {
    match opt.as_value() {
        Some(v) => Ok(v.clone()),
        None => deprecated_default_val(),
    }
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__version__" => Value::string(VERSION),
        "OPTIONAL" => Value::string(OPTIONAL),
        "ZERO_OR_MORE" => Value::string(ZERO_OR_MORE),
        "ONE_OR_MORE" => Value::string(ONE_OR_MORE),
        "PARSER" => Value::string(PARSER),
        "REMAINDER" => Value::string(REMAINDER),
        "_UNRECOGNIZED_ARGS_ATTR" => Value::string(UNRECOGNIZED_ARGS_ATTR),
    }

    // ── Private helpers (moved out of module namespace in `post_load_init`) ──

    fn _identity(string: PyValue) -> Result<Value> {
        let _ = _interp;
        Ok(string.0)
    }

    class _Section {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            formatter: PyValue,
            parent: PyValue,
            #[default(OptionalArg::Omitted)] heading: OptValueRef<'_>,
        ) -> Result<Value> {
            formatter::section_init(_interp, self_val.0, formatter.0, parent.0, opt_or_none(heading))
        }

        fn format_help(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::section_format_help(_interp, self_val.0)
        }
    }

    class _MetavarFormatter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            result: PyValue,
        ) -> Result<Value> {
            formatter::metavar_formatter_init(_interp, self_val.0, result.0)
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            tuple_size: PyValue,
        ) -> Result<Value> {
            formatter::metavar_formatter_call(_interp, self_val.0, tuple_size.0)
        }
    }

    #[native_state(SubactionsIterState)]
    class _SubactionsIter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            formatter: PyValue,
            action: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            set_state(
                self_val.0,
                SubactionsIterState {
                    formatter: formatter.0,
                    action: action.0,
                    inner: None,
                    started: false,
                    done: false,
                },
            )?;
            Ok(Value::none())
        }

        fn __iter__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(self_val.0.clone())
        }

        fn __next__(#[state_mut] st: &mut SubactionsIterState) -> Result<Value> {
            formatter::subactions_iter_next(_interp, st)
        }
    }

    // ── Module-level utility functions ───────────────────────────────────────

    fn _copy_items(items: PyValue) -> Result<Value> {
        support::copy_items(_interp, &items.0)
    }

    fn _get_action_name(argument: PyValue) -> Result<Value> {
        support::get_action_name(_interp, &argument.0)
    }

    // ── _AttributeHolder ─────────────────────────────────────────────────────

    class _AttributeHolder {
        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::attr_holder_repr(_interp, self_val.0)
        }

        fn _get_kwargs(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::attr_holder_get_kwargs(_interp, self_val.0)
        }

        fn _get_args(#[positional_only] _self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(actions::attr_holder_get_args())
        }
    }

    // ── HelpFormatters ───────────────────────────────────────────────────────

    class HelpFormatter {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            prog: PyValue,
            #[default(OptionalArg::Omitted)] indent_increment: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] max_help_position: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] width: OptValueRef<'_>,
        ) -> Result<Value> {
            formatter::help_formatter_init(
                _interp,
                self_val.0,
                prog.0,
                opt_or_int(indent_increment, 2),
                opt_or_int(max_help_position, 24),
                opt_or_none(width),
            )
        }

        fn _indent(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::help_formatter_indent(_interp, self_val.0)
        }

        fn _dedent(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::help_formatter_dedent(_interp, self_val.0)
        }

        fn _add_item(
            #[positional_only] self_val: PyValueRef<'_>,
            func: PyValue,
            args: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_add_item(_interp, self_val.0, func.0, args.0)
        }

        fn start_section(
            #[positional_only] self_val: PyValueRef<'_>,
            heading: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_start_section(_interp, self_val.0, heading.0)
        }

        fn end_section(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::help_formatter_end_section(_interp, self_val.0)
        }

        fn add_text(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_add_text(_interp, self_val.0, text.0)
        }

        fn add_usage(
            #[positional_only] self_val: PyValueRef<'_>,
            usage: PyValue,
            actions: PyValue,
            groups: PyValue,
            #[default(OptionalArg::Omitted)] prefix: OptValueRef<'_>,
        ) -> Result<Value> {
            formatter::help_formatter_add_usage(
                _interp,
                self_val.0,
                usage.0,
                actions.0,
                groups.0,
                opt_or_none(prefix),
            )
        }

        fn add_argument(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_add_argument(_interp, self_val.0, action.0)
        }

        fn add_arguments(
            #[positional_only] self_val: PyValueRef<'_>,
            actions: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_add_arguments(_interp, self_val.0, actions.0)
        }

        fn format_help(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            formatter::help_formatter_format_help(_interp, self_val.0)
        }

        fn _join_parts(
            #[positional_only] _self_val: PyValueRef<'_>,
            part_strings: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_join_parts(_interp, part_strings.0)
        }

        fn _format_usage(
            #[positional_only] self_val: PyValueRef<'_>,
            usage: PyValue,
            actions: PyValue,
            groups: PyValue,
            prefix: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_format_usage(
                _interp,
                self_val.0,
                usage.0,
                actions.0,
                groups.0,
                prefix.0,
            )
        }

        fn _format_actions_usage(
            #[positional_only] self_val: PyValueRef<'_>,
            actions: PyValue,
            groups: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_format_actions_usage(_interp, self_val.0, actions.0, groups.0)
        }

        fn _format_text(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_format_text(_interp, self_val.0, text.0)
        }

        fn _format_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_format_action(_interp, self_val.0, action.0)
        }

        fn _format_action_invocation(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_format_action_invocation(_interp, self_val.0, action.0)
        }

        fn _metavar_formatter(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
            default_metavar: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_metavar_formatter(_interp, action.0, default_metavar.0)
        }

        fn _format_args(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
            default_metavar: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_format_args(_interp, self_val.0, action.0, default_metavar.0)
        }

        fn _expand_help(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_expand_help(_interp, self_val.0, action.0)
        }

        fn _iter_indented_subactions(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_iter_indented_subactions(_interp, self_val.0, action.0)
        }

        fn _split_lines(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyValue,
            width: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_split_lines(_interp, self_val.0, text.0, width.0)
        }

        fn _fill_text(
            #[positional_only] self_val: PyValueRef<'_>,
            text: PyValue,
            width: PyValue,
            indent: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_fill_text(_interp, self_val.0, text.0, width.0, indent.0)
        }

        fn _get_help_string(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_get_help_string(_interp, action.0)
        }

        fn _get_default_metavar_for_optional(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_get_default_metavar_for_optional(_interp, action.0)
        }

        fn _get_default_metavar_for_positional(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::help_formatter_get_default_metavar_for_positional(_interp, action.0)
        }
    }

    class RawDescriptionHelpFormatter("HelpFormatter") {
        fn _fill_text(
            #[positional_only] _self_val: PyValueRef<'_>,
            text: PyValue,
            _width: PyValue,
            indent: PyValue,
        ) -> Result<Value> {
            formatter::raw_description_fill_text(_interp, text.0, indent.0)
        }
    }

    class RawTextHelpFormatter("RawDescriptionHelpFormatter") {
        fn _split_lines(
            #[positional_only] _self_val: PyValueRef<'_>,
            text: PyValue,
            _width: PyValue,
        ) -> Result<Value> {
            formatter::raw_text_split_lines(_interp, text.0)
        }
    }

    class ArgumentDefaultsHelpFormatter("HelpFormatter") {
        fn _get_help_string(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::argument_defaults_get_help_string(_interp, action.0)
        }
    }

    class MetavarTypeHelpFormatter("HelpFormatter") {
        fn _get_default_metavar_for_optional(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::metavar_type_get_default_metavar(_interp, action.0)
        }

        fn _get_default_metavar_for_positional(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            formatter::metavar_type_get_default_metavar(_interp, action.0)
        }
    }

    // ── Exceptions ───────────────────────────────────────────────────────────

    class ArgumentError("Exception") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            argument: PyValue,
            message: PyValue,
        ) -> Result<Value> {
            actions::argument_error_init(_interp, self_val.0, argument.0, message.0)
        }

        fn __str__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::argument_error_str(_interp, self_val.0)
        }
    }

    exception ArgumentTypeError(Exception);

    // ── Action hierarchy ─────────────────────────────────────────────────────

    class Action("_AttributeHolder") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] nargs: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#const: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#type: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] choices: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(nargs),
                opt_or_none(r#const),
                opt_or_none(default),
                opt_or_none(r#type),
                opt_or_none(choices),
                opt_or_bool(required, false),
                opt_or_none(help),
                opt_or_none(metavar),
            )
        }

        fn _get_kwargs(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::action_get_kwargs(_interp, self_val.0)
        }

        fn format_usage(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::action_format_usage(_interp, self_val.0)
        }

        fn __call__(
            #[positional_only] _self_val: PyValueRef<'_>,
            _parser: PyValue,
            _namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::action_call(_interp)
        }
    }

    class BooleanOptionalAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#type: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] choices: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::boolean_optional_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(default),
                opt_or_deprecated_default(r#type)?,
                opt_or_deprecated_default(choices)?,
                opt_or_bool(required, false),
                opt_or_none(help),
                opt_or_deprecated_default(metavar)?,
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::boolean_optional_action_call(
                _interp,
                self_val.0,
                namespace.0,
                opt_or_none(option_string),
            )
        }

        fn format_usage(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::boolean_optional_action_format_usage(_interp, self_val.0)
        }
    }

    class _StoreAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] nargs: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#const: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#type: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] choices: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::store_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(nargs),
                opt_or_none(r#const),
                opt_or_none(default),
                opt_or_none(r#type),
                opt_or_none(choices),
                opt_or_bool(required, false),
                opt_or_none(help),
                opt_or_none(metavar),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::store_action_call(_interp, self_val.0, namespace.0, values.0)
        }
    }

    class _StoreConstAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] r#const: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] _metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::store_const_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(r#const),
                opt_or_none(default),
                opt_or_bool(required, false),
                opt_or_none(help),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::store_const_action_call(_interp, self_val.0, namespace.0)
        }
    }

    class _StoreTrueAction("_StoreConstAction") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = with_state(|s| Rc::clone(&s.store_true_action_class))?;
            actions::store_bool_action_init(
                _interp,
                self_val.0,
                cls,
                true,
                option_strings.0,
                dest.0,
                opt_or_bool(default, false),
                opt_or_bool(required, false),
                opt_or_none(help),
            )
        }
    }

    class _StoreFalseAction("_StoreConstAction") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
        ) -> Result<Value> {
            let cls = with_state(|s| Rc::clone(&s.store_false_action_class))?;
            actions::store_bool_action_init(
                _interp,
                self_val.0,
                cls,
                false,
                option_strings.0,
                dest.0,
                opt_or_bool(default, true),
                opt_or_bool(required, false),
                opt_or_none(help),
            )
        }
    }

    class _AppendAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] nargs: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#const: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] r#type: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] choices: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::append_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(nargs),
                opt_or_none(r#const),
                opt_or_none(default),
                opt_or_none(r#type),
                opt_or_none(choices),
                opt_or_bool(required, false),
                opt_or_none(help),
                opt_or_none(metavar),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::append_action_call(_interp, self_val.0, namespace.0, values.0)
        }
    }

    class _AppendConstAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] r#const: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::append_const_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(r#const),
                opt_or_none(default),
                opt_or_bool(required, false),
                opt_or_none(help),
                opt_or_none(metavar),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::append_const_action_call(_interp, self_val.0, namespace.0)
        }
    }

    class _CountAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            dest: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::count_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                dest.0,
                opt_or_none(default),
                opt_or_bool(required, false),
                opt_or_none(help),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::count_action_call(_interp, self_val.0, namespace.0)
        }
    }

    class _HelpAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            #[default(OptionalArg::Omitted)] dest: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::help_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                opt_or_suppress(dest)?,
                opt_or_suppress(default)?,
                opt_or_none(help),
            )
        }

        fn __call__(
            #[positional_only] _self_val: PyValueRef<'_>,
            parser: PyValue,
            _namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::help_action_call(_interp, parser.0)
        }
    }

    class _VersionAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            #[default(OptionalArg::Omitted)] version: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] dest: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::version_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                opt_or_none(version),
                opt_or_suppress(dest)?,
                opt_or_suppress(default)?,
                opt_or_none(help),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            parser: PyValue,
            _namespace: PyValue,
            _values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::version_action_call(_interp, self_val.0, parser.0)
        }
    }

    // Moved onto `_SubParsersAction._ChoicesPseudoAction` in `post_load_init`.
    class _ChoicesPseudoAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            aliases: PyValue,
            help: PyValue,
        ) -> Result<Value> {
            actions::choices_pseudo_action_init(_interp, self_val.0, name.0, aliases.0, help.0)
        }
    }

    class _SubParsersAction("Action") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            option_strings: PyValue,
            prog: PyValue,
            parser_class: PyValue,
            #[default(OptionalArg::Omitted)] dest: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] metavar: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::sub_parsers_action_init(
                _interp,
                self_val.0,
                option_strings.0,
                prog.0,
                parser_class.0,
                opt_or_suppress(dest)?,
                opt_or_bool(required, false),
                opt_or_none(help),
                opt_or_none(metavar),
            )
        }

        fn add_parser(
            #[positional_only] self_val: PyValueRef<'_>,
            name: PyValue,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            actions::sub_parsers_add_parser(_interp, self_val.0, name.0, kwargs)
        }

        fn _get_subactions(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::sub_parsers_get_subactions(_interp, self_val.0)
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::sub_parsers_call(_interp, self_val.0, namespace.0, values.0)
        }
    }

    class _ExtendAction("_AppendAction") {
        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            _parser: PyValue,
            namespace: PyValue,
            values: PyValue,
            #[default(OptionalArg::Omitted)] _option_string: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::extend_action_call(_interp, self_val.0, namespace.0, values.0)
        }
    }

    // ── FileType & Namespace ─────────────────────────────────────────────────

    class FileType {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] mode: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] bufsize: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] encoding: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] errors: OptValueRef<'_>,
        ) -> Result<Value> {
            actions::file_type_init(
                _interp,
                self_val.0,
                opt_or_str(mode, "r"),
                opt_or_int(bufsize, -1),
                opt_or_none(encoding),
                opt_or_none(errors),
            )
        }

        fn __call__(
            #[positional_only] self_val: PyValueRef<'_>,
            string: PyValue,
        ) -> Result<Value> {
            actions::file_type_call(_interp, self_val.0, string.0)
        }

        fn __repr__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            actions::file_type_repr(_interp, self_val.0)
        }
    }

    class Namespace("_AttributeHolder") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            actions::namespace_init(_interp, self_val.0, kwargs)
        }

        fn __eq__(
            #[positional_only] self_val: PyValueRef<'_>,
            other: PyValue,
        ) -> Result<Value> {
            actions::namespace_eq(_interp, self_val.0, other.0)
        }

        fn __contains__(
            #[positional_only] self_val: PyValueRef<'_>,
            key: PyValue,
        ) -> Result<Value> {
            actions::namespace_contains(_interp, self_val.0, key.0)
        }
    }

    // ── Containers & Groups ──────────────────────────────────────────────────

    class _ActionsContainer {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            description: PyValue,
            prefix_chars: PyValue,
            argument_default: PyValue,
            conflict_handler: PyValue,
        ) -> Result<Value> {
            container::container_init(
                _interp,
                self_val.0,
                description.0,
                prefix_chars.0,
                argument_default.0,
                conflict_handler.0,
            )
        }

        fn register(
            #[positional_only] self_val: PyValueRef<'_>,
            registry_name: PyValue,
            value: PyValue,
            object: PyValue,
        ) -> Result<Value> {
            container::container_register(_interp, self_val.0, registry_name.0, value.0, object.0)
        }

        fn _registry_get(
            #[positional_only] self_val: PyValueRef<'_>,
            registry_name: PyValue,
            value: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            container::container_registry_get(
                _interp,
                self_val.0,
                registry_name.0,
                value.0,
                opt_or_none(default),
            )
        }

        fn set_defaults(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::container_set_defaults(_interp, self_val.0, kwargs)
        }

        fn get_default(
            #[positional_only] self_val: PyValueRef<'_>,
            dest: PyValue,
        ) -> Result<Value> {
            container::container_get_default(_interp, self_val.0, dest.0)
        }

        fn add_argument(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::container_add_argument(_interp, self_val.0, args, kwargs)
        }

        fn add_argument_group(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::container_add_argument_group(_interp, self_val.0, args, kwargs)
        }

        fn add_mutually_exclusive_group(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::container_add_mutually_exclusive_group(_interp, self_val.0, kwargs)
        }

        fn _add_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::container_add_action(_interp, self_val.0, action.0)
        }

        fn _remove_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::container_remove_action(_interp, self_val.0, action.0)
        }

        fn _add_container_actions(
            #[positional_only] self_val: PyValueRef<'_>,
            container: PyValue,
        ) -> Result<Value> {
            container::container_add_container_actions(_interp, self_val.0, container.0)
        }

        fn _get_positional_kwargs(
            #[positional_only] _self_val: PyValueRef<'_>,
            dest: PyValue,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::container_get_positional_kwargs(_interp, dest.0, kwargs)
        }

        fn _get_optional_kwargs(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::container_get_optional_kwargs(_interp, self_val.0, args, kwargs)
        }

        fn _pop_action_class(
            #[positional_only] self_val: PyValueRef<'_>,
            kwargs: PyValue,
            #[default(OptionalArg::Omitted)] default: OptValueRef<'_>,
        ) -> Result<Value> {
            container::container_pop_action_class(
                _interp,
                self_val.0,
                kwargs.0,
                opt_or_none(default),
            )
        }

        fn _get_handler(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            container::container_get_handler(_interp, self_val.0)
        }

        fn _check_conflict(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::container_check_conflict(_interp, self_val.0, action.0)
        }

        fn _handle_conflict_error(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
            conflicting_actions: PyValue,
        ) -> Result<Value> {
            container::container_handle_conflict_error(_interp, action.0, conflicting_actions.0)
        }

        fn _handle_conflict_resolve(
            #[positional_only] self_val: PyValueRef<'_>,
            _action: PyValue,
            conflicting_actions: PyValue,
        ) -> Result<Value> {
            container::container_handle_conflict_resolve(
                _interp,
                self_val.0,
                conflicting_actions.0,
            )
        }
    }

    class _ArgumentGroup("_ActionsContainer") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            container: PyValue,
            #[default(OptionalArg::Omitted)] title: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] description: OptValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::argument_group_init(
                _interp,
                self_val.0,
                container.0,
                opt_or_none(title),
                opt_or_none(description),
                kwargs,
            )
        }

        fn _add_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::argument_group_add_action(_interp, self_val.0, action.0)
        }

        fn _remove_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::argument_group_remove_action(_interp, self_val.0, action.0)
        }

        fn add_argument_group(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::argument_group_add_argument_group(_interp, self_val.0, args, kwargs)
        }
    }

    class _MutuallyExclusiveGroup("_ArgumentGroup") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            container: PyValue,
            #[default(OptionalArg::Omitted)] required: OptValueRef<'_>,
        ) -> Result<Value> {
            container::mutex_group_init(
                _interp,
                self_val.0,
                container.0,
                opt_or_bool(required, false),
            )
        }

        fn _add_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::mutex_group_add_action(_interp, self_val.0, action.0)
        }

        fn _remove_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            container::mutex_group_remove_action(_interp, self_val.0, action.0)
        }

        fn add_mutually_exclusive_group(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            container::mutex_group_add_mutex_group(_interp, self_val.0, args, kwargs)
        }
    }

    // ── ArgumentParser ───────────────────────────────────────────────────────

    class ArgumentParser("_AttributeHolder", "_ActionsContainer") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] prog: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] usage: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] description: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] epilog: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] parents: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] formatter_class: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] prefix_chars: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] fromfile_prefix_chars: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] argument_default: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] conflict_handler: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] add_help: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] allow_abbrev: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] exit_on_error: OptValueRef<'_>,
        ) -> Result<Value> {
            let parents_val = parents
                .as_value()
                .cloned()
                .unwrap_or_else(|| Value::list(Vec::new()));
            let formatter_cls = match formatter_class.as_value() {
                Some(v) => v.clone(),
                None => with_state(|s| Value::py_class(Rc::clone(&s.help_formatter_class)))?,
            };
            parser::parser_init(
                _interp,
                self_val.0,
                opt_or_none(prog),
                opt_or_none(usage),
                opt_or_none(description),
                opt_or_none(epilog),
                parents_val,
                formatter_cls,
                opt_or_str(prefix_chars, "-"),
                opt_or_none(fromfile_prefix_chars),
                opt_or_none(argument_default),
                opt_or_str(conflict_handler, "error"),
                opt_or_bool(add_help, true),
                opt_or_bool(allow_abbrev, true),
                opt_or_bool(exit_on_error, true),
            )
        }

        fn _get_kwargs(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::parser_get_kwargs(_interp, self_val.0)
        }

        fn add_subparsers(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            parser::parser_add_subparsers(_interp, self_val.0, kwargs)
        }

        fn _add_action(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            parser::parser_add_action(_interp, self_val.0, action.0)
        }

        fn _get_optional_actions(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::parser_get_optional_actions(_interp, self_val.0)
        }

        fn _get_positional_actions(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::parser_get_positional_actions(_interp, self_val.0)
        }

        fn parse_args(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] args: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] namespace: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_parse_args(_interp, self_val.0, opt_or_none(args), opt_or_none(namespace))
        }

        fn parse_known_args(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] args: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] namespace: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_parse_known_args(
                _interp,
                self_val.0,
                opt_or_none(args),
                opt_or_none(namespace),
            )
        }

        fn _parse_known_args(
            #[positional_only] self_val: PyValueRef<'_>,
            arg_strings: PyValue,
            namespace: PyValue,
        ) -> Result<Value> {
            parser::parser_parse_known_args_impl(_interp, self_val.0, arg_strings.0, namespace.0)
        }

        fn _read_args_from_files(
            #[positional_only] self_val: PyValueRef<'_>,
            arg_strings: PyValue,
        ) -> Result<Value> {
            parser::parser_read_args_from_files(_interp, self_val.0, arg_strings.0)
        }

        fn convert_arg_line_to_args(
            #[positional_only] _self_val: PyValueRef<'_>,
            arg_line: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            Ok(parser::parser_convert_arg_line_to_args(arg_line.0))
        }

        fn _match_argument(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
            arg_strings_pattern: PyValue,
        ) -> Result<Value> {
            parser::parser_match_argument(
                _interp,
                self_val.0,
                action.0,
                arg_strings_pattern.0,
            )
        }

        fn _match_arguments_partial(
            #[positional_only] self_val: PyValueRef<'_>,
            actions: PyValue,
            arg_strings_pattern: PyValue,
        ) -> Result<Value> {
            parser::parser_match_arguments_partial(
                _interp,
                self_val.0,
                actions.0,
                arg_strings_pattern.0,
            )
        }

        fn _parse_optional(
            #[positional_only] self_val: PyValueRef<'_>,
            arg_string: PyValue,
        ) -> Result<Value> {
            parser::parser_parse_optional(_interp, self_val.0, arg_string.0)
        }

        fn _get_option_tuples(
            #[positional_only] self_val: PyValueRef<'_>,
            option_string: PyValue,
        ) -> Result<Value> {
            parser::parser_get_option_tuples(_interp, self_val.0, option_string.0)
        }

        fn _get_nargs_pattern(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
        ) -> Result<Value> {
            parser::parser_get_nargs_pattern(_interp, action.0)
        }

        fn parse_intermixed_args(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] args: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] namespace: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_parse_intermixed_args(
                _interp,
                self_val.0,
                opt_or_none(args),
                opt_or_none(namespace),
            )
        }

        fn parse_known_intermixed_args(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] args: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] namespace: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_parse_known_intermixed_args(
                _interp,
                self_val.0,
                opt_or_none(args),
                opt_or_none(namespace),
            )
        }

        fn _get_values(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
            arg_strings: PyValue,
        ) -> Result<Value> {
            parser::parser_get_values(_interp, self_val.0, action.0, arg_strings.0)
        }

        fn _get_value(
            #[positional_only] self_val: PyValueRef<'_>,
            action: PyValue,
            arg_string: PyValue,
        ) -> Result<Value> {
            parser::parser_get_value(_interp, self_val.0, action.0, arg_string.0)
        }

        fn _check_value(
            #[positional_only] _self_val: PyValueRef<'_>,
            action: PyValue,
            value: PyValue,
        ) -> Result<Value> {
            parser::parser_check_value(_interp, action.0, value.0)
        }

        fn format_usage(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::parser_format_usage(_interp, self_val.0)
        }

        fn format_help(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::parser_format_help(_interp, self_val.0)
        }

        fn _get_formatter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            parser::parser_get_formatter(_interp, self_val.0)
        }

        fn print_usage(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_print_usage(_interp, self_val.0, opt_or_none(file))
        }

        fn print_help(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_print_help(_interp, self_val.0, opt_or_none(file))
        }

        fn _print_message(
            #[positional_only] _self_val: PyValueRef<'_>,
            message: PyValue,
            #[default(OptionalArg::Omitted)] file: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_print_message(_interp, message.0, opt_or_none(file))
        }

        fn exit(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] status: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] message: OptValueRef<'_>,
        ) -> Result<Value> {
            parser::parser_exit(
                _interp,
                self_val.0,
                opt_or_int(status, 0),
                opt_or_none(message),
            )
        }

        fn error(
            #[positional_only] self_val: PyValueRef<'_>,
            message: PyValue,
        ) -> Result<Value> {
            parser::parser_error(_interp, self_val.0, message.0)
        }
    }
}
