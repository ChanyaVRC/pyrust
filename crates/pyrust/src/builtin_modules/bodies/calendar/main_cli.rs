// `calendar.main(args)` — the command line front end of CPython 3.12.3's
// `Lib/calendar.py` (`python -m calendar`), driven through the native
// `argparse` exactly like the source does.

use crate::builtin_modules::json::args::{self, Sig};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::{bi, call_kw, call_method, call_pos, module_attr, slice_of, truthy};

const SIG_MAIN: Sig = Sig {
    qualname: "main",
    params: &["args"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

fn add_argument(
    interp: &mut Interpreter,
    group: &Value,
    flags: &[&str],
    kwargs: &[(&str, Value)],
) -> Result<()> {
    let callee = interp.get_attr(group, "add_argument")?;
    let flags: Vec<Value> = flags.iter().map(|f| Value::string(*f)).collect();
    call_kw(interp, callee, &flags, kwargs)?;
    Ok(())
}

fn attr(interp: &mut Interpreter, target: &Value, name: &str) -> Result<Value> {
    interp.get_attr(target, name)
}

fn string(text: &str) -> Value {
    Value::string(text)
}

/// `sys.exit(1)`.
fn sys_exit(interp: &mut Interpreter) -> Result<Value> {
    let sys = interp.load_module("sys")?;
    call_method(interp, &sys, "exit", &[Value::int(1)])
}

fn today_year(interp: &mut Interpreter) -> Result<Value> {
    let datetime = interp.load_module("datetime")?;
    let date = interp.get_attr(&datetime, "date")?;
    let today = call_method(interp, &date, "today", &[])?;
    interp.get_attr(&today, "year")
}

pub(super) fn main(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = args::bind(&SIG_MAIN, args)?;
    let argv = bound.take_or_none(0);

    let argparse = interp.load_module("argparse")?;
    let parser_cls = attr(interp, &argparse, "ArgumentParser")?;
    let parser = call_pos(interp, parser_cls, &[])?;
    let textgroup = call_method(
        interp,
        &parser,
        "add_argument_group",
        &[string("text only arguments")],
    )?;
    let htmlgroup = call_method(
        interp,
        &parser,
        "add_argument_group",
        &[string("html only arguments")],
    )?;
    let int_type = bi(interp, "int")?;
    add_argument(
        interp,
        &textgroup,
        &["-w", "--width"],
        &[
            ("type", int_type.clone()),
            ("default", Value::int(2)),
            ("help", string("width of date column (default 2)")),
        ],
    )?;
    add_argument(
        interp,
        &textgroup,
        &["-l", "--lines"],
        &[
            ("type", int_type.clone()),
            ("default", Value::int(1)),
            ("help", string("number of lines for each week (default 1)")),
        ],
    )?;
    add_argument(
        interp,
        &textgroup,
        &["-s", "--spacing"],
        &[
            ("type", int_type.clone()),
            ("default", Value::int(6)),
            ("help", string("spacing between months (default 6)")),
        ],
    )?;
    add_argument(
        interp,
        &textgroup,
        &["-m", "--months"],
        &[
            ("type", int_type.clone()),
            ("default", Value::int(3)),
            ("help", string("months per row (default 3)")),
        ],
    )?;
    add_argument(
        interp,
        &htmlgroup,
        &["-c", "--css"],
        &[
            ("default", string("calendar.css")),
            ("help", string("CSS to use for page")),
        ],
    )?;
    add_argument(
        interp,
        &parser,
        &["-L", "--locale"],
        &[
            ("default", Value::none()),
            ("help", string("locale to use for month and weekday names")),
        ],
    )?;
    add_argument(
        interp,
        &parser,
        &["-e", "--encoding"],
        &[
            ("default", Value::none()),
            ("help", string("encoding to use for output")),
        ],
    )?;
    add_argument(
        interp,
        &parser,
        &["-t", "--type"],
        &[
            ("default", string("text")),
            (
                "choices",
                Value::tuple(vec![string("text"), string("html")]),
            ),
            ("help", string("output type (text or html)")),
        ],
    )?;
    add_argument(
        interp,
        &parser,
        &["year"],
        &[
            ("nargs", string("?")),
            ("type", int_type.clone()),
            ("help", string("year number")),
        ],
    )?;
    add_argument(
        interp,
        &parser,
        &["month"],
        &[
            ("nargs", string("?")),
            ("type", int_type),
            ("help", string("month number (1-12, text only)")),
        ],
    )?;

    let rest = slice_of(interp, &argv, Value::int(1), Value::none())?;
    let options = call_method(interp, &parser, "parse_args", &[rest])?;

    let opt_locale = attr(interp, &options, "locale")?;
    let opt_encoding = attr(interp, &options, "encoding")?;
    let has_locale = truthy(interp, &opt_locale)?;
    if has_locale && !truthy(interp, &opt_encoding)? {
        call_method(
            interp,
            &parser,
            "error",
            &[string("if --locale is specified --encoding is required")],
        )?;
        sys_exit(interp)?;
    }
    let locale = Value::tuple(vec![opt_locale, opt_encoding.clone()]);

    let sys = interp.load_module("sys")?;
    let kind = attr(interp, &options, "type")?;
    let year = attr(interp, &options, "year")?;
    let month = attr(interp, &options, "month")?;
    if kind.as_str() == Some("html") {
        let cal = if has_locale {
            let cls = module_attr(interp, "LocaleHTMLCalendar")?;
            call_kw(interp, cls, &[], &[("locale", locale)])?
        } else {
            let cls = module_attr(interp, "HTMLCalendar")?;
            call_pos(interp, cls, &[])?
        };
        let encoding = if opt_encoding.is_none() {
            call_method(interp, &sys, "getdefaultencoding", &[])?
        } else {
            opt_encoding
        };
        let css = attr(interp, &options, "css")?;
        let stdout = attr(interp, &sys, "stdout")?;
        let buffer = attr(interp, &stdout, "buffer")?;
        let write = attr(interp, &buffer, "write")?;
        let formatyearpage = attr(interp, &cal, "formatyearpage")?;
        let page_year = if year.is_none() {
            today_year(interp)?
        } else if month.is_none() {
            year
        } else {
            call_method(
                interp,
                &parser,
                "error",
                &[string("incorrect number of arguments")],
            )?;
            sys_exit(interp)?;
            return Ok(Value::none());
        };
        let page = call_kw(
            interp,
            formatyearpage,
            &[page_year],
            &[("encoding", encoding), ("css", css)],
        )?;
        call_pos(interp, write, &[page])?;
    } else {
        let cal = if has_locale {
            let cls = module_attr(interp, "LocaleTextCalendar")?;
            call_kw(interp, cls, &[], &[("locale", locale)])?
        } else {
            let cls = module_attr(interp, "TextCalendar")?;
            call_pos(interp, cls, &[])?
        };
        let width = attr(interp, &options, "width")?;
        let lines = attr(interp, &options, "lines")?;
        let mut optdict: Vec<(&str, Value)> = vec![("w", width), ("l", lines)];
        if month.is_none() {
            let spacing = attr(interp, &options, "spacing")?;
            let months = attr(interp, &options, "months")?;
            optdict.push(("c", spacing));
            optdict.push(("m", months));
        }
        let result = if year.is_none() {
            let formatyear = attr(interp, &cal, "formatyear")?;
            let current = today_year(interp)?;
            call_kw(interp, formatyear, &[current], &optdict)?
        } else if month.is_none() {
            let formatyear = attr(interp, &cal, "formatyear")?;
            call_kw(interp, formatyear, &[year], &optdict)?
        } else {
            let formatmonth = attr(interp, &cal, "formatmonth")?;
            call_kw(interp, formatmonth, &[year, month], &optdict)?
        };
        let stdout = attr(interp, &sys, "stdout")?;
        let (write, result) = if truthy(interp, &opt_encoding)? {
            let encoded = call_method(interp, &result, "encode", &[opt_encoding])?;
            let buffer = attr(interp, &stdout, "buffer")?;
            (attr(interp, &buffer, "write")?, encoded)
        } else {
            (attr(interp, &stdout, "write")?, result)
        };
        call_pos(interp, write, &[result])?;
    }
    Ok(Value::none())
}
