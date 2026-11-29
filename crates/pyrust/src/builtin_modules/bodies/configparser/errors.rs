//! The exception classes of `Lib/configparser.py`: their `__init__`s,
//! `Error.__repr__` (also bound as `__str__`) and `ParsingError.append`.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{Value, ValueKind};

use super::args::{self, bind};
use super::support::{
    append, attr, call_builtin, format_of, frame, generation_for, percent, repr_of, set_attr,
    str_text,
};

/// `Error.__init__(self, msg)`: `self.message = msg` and
/// `Exception.__init__(self, msg)`.
fn error_init_impl(interp: &mut Interpreter, this: &Value, msg: Value) -> Result<()> {
    set_attr(interp, this, "message", msg.clone())?;
    set_attr(interp, this, "args", Value::tuple(vec![msg]))
}

/// `Error.__init__(self, msg='')`.
pub(super) fn error_init(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::ERROR_INIT, call_args)?;
    let this = b.or_none(0);
    let msg = b.or(1, || Value::string(""));
    error_init_impl(interp, &this, msg)?;
    Ok(Value::none())
}

/// `Error.__repr__(self)` (`__str__ = __repr__`): `self.message`.
pub(super) fn error_repr(interp: &mut Interpreter, call_args: &[ExpandedCallArg]) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::ERROR_REPR, call_args)?;
    let this = b.or_none(0);
    attr(interp, &this, "message")
}

/// `NoSectionError.__init__(self, section)`.
pub(super) fn no_section_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::NO_SECTION_INIT, call_args)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    // 'No section: %r' % (section,)
    let msg = format!("No section: {}", repr_of(interp, &section)?);
    error_init_impl(interp, &this, Value::string(msg))?;
    set_attr(interp, &this, "section", section.clone())?;
    set_attr(interp, &this, "args", Value::tuple(vec![section]))?;
    Ok(Value::none())
}

/// `" [line {0:2d}]".format(lineno)`.
fn line_suffix(interp: &mut Interpreter, lineno: &Value) -> Result<String> {
    let number = match lineno.kind() {
        ValueKind::Int(n) => format!("{n:>2}"),
        ValueKind::Bool(b) => format!("{:>2}", i64::from(b)),
        _ => {
            let text = call_builtin(interp, "format", &[lineno.clone(), Value::string("2d")])?;
            str_text(&text).unwrap_or_default()
        }
    };
    Ok(format!(" [line {number}]"))
}

/// The `Duplicate*Error` message: `msg` prefixed with `"While reading from
/// <source> [line NN]: <kind> "` or `"<Kind> "`.
fn duplicate_message(
    interp: &mut Interpreter,
    msg: String,
    kind: &str,
    source: &Value,
    lineno: &Value,
) -> Result<String> {
    if source.is_none() {
        let mut title = kind.to_string();
        if let Some(first) = title.get_mut(0..1) {
            first.make_ascii_uppercase();
        }
        return Ok(format!("{title} {msg}"));
    }
    let mut message = format!("While reading from {}", repr_of(interp, source)?);
    if !lineno.is_none() {
        message.push_str(&line_suffix(interp, lineno)?);
    }
    message.push_str(": ");
    message.push_str(kind);
    message.push(' ');
    message.push_str(&msg);
    Ok(message)
}

/// `DuplicateSectionError.__init__(self, section, source=None, lineno=None)`.
pub(super) fn duplicate_section_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::DUP_SECTION_INIT, call_args)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let source = b.or_none(2);
    let lineno = b.or_none(3);
    let msg = format!("{} already exists", repr_of(interp, &section)?);
    let msg = duplicate_message(interp, msg, "section", &source, &lineno)?;
    error_init_impl(interp, &this, Value::string(msg))?;
    set_attr(interp, &this, "section", section.clone())?;
    set_attr(interp, &this, "source", source.clone())?;
    set_attr(interp, &this, "lineno", lineno.clone())?;
    set_attr(
        interp,
        &this,
        "args",
        Value::tuple(vec![section, source, lineno]),
    )?;
    Ok(Value::none())
}

/// `DuplicateOptionError.__init__(self, section, option, source=None,
/// lineno=None)`.
pub(super) fn duplicate_option_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::DUP_OPTION_INIT, call_args)?;
    let this = b.or_none(0);
    let section = b.or_none(1);
    let option = b.or_none(2);
    let source = b.or_none(3);
    let lineno = b.or_none(4);
    let msg = format!(
        "{} in section {} already exists",
        repr_of(interp, &option)?,
        repr_of(interp, &section)?
    );
    let msg = duplicate_message(interp, msg, "option", &source, &lineno)?;
    error_init_impl(interp, &this, Value::string(msg))?;
    set_attr(interp, &this, "section", section.clone())?;
    set_attr(interp, &this, "option", option.clone())?;
    set_attr(interp, &this, "source", source.clone())?;
    set_attr(interp, &this, "lineno", lineno.clone())?;
    set_attr(
        interp,
        &this,
        "args",
        Value::tuple(vec![section, option, source, lineno]),
    )?;
    Ok(Value::none())
}

/// `NoOptionError.__init__(self, option, section)`.
pub(super) fn no_option_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::NO_OPTION_INIT, call_args)?;
    let this = b.or_none(0);
    let option = b.or_none(1);
    let section = b.or_none(2);
    let msg = format!(
        "No option {} in section: {}",
        repr_of(interp, &option)?,
        repr_of(interp, &section)?
    );
    error_init_impl(interp, &this, Value::string(msg))?;
    set_attr(interp, &this, "option", option.clone())?;
    set_attr(interp, &this, "section", section.clone())?;
    set_attr(interp, &this, "args", Value::tuple(vec![option, section]))?;
    Ok(Value::none())
}

/// `InterpolationError.__init__(self, option, section, msg)`.
fn interpolation_error_init_impl(
    interp: &mut Interpreter,
    this: &Value,
    option: Value,
    section: Value,
    msg: Value,
) -> Result<()> {
    error_init_impl(interp, this, msg.clone())?;
    set_attr(interp, this, "option", option.clone())?;
    set_attr(interp, this, "section", section.clone())?;
    set_attr(
        interp,
        this,
        "args",
        Value::tuple(vec![option, section, msg]),
    )
}

/// `InterpolationError.__init__(self, option, section, msg)`.
pub(super) fn interpolation_error_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::INTERP_ERROR_INIT, call_args)?;
    let this = b.or_none(0);
    let option = b.or_none(1);
    let section = b.or_none(2);
    let msg = b.or_none(3);
    interpolation_error_init_impl(interp, &this, option, section, msg)?;
    Ok(Value::none())
}

/// `InterpolationMissingOptionError.__init__(self, option, section, rawval,
/// reference)`.
pub(super) fn interpolation_missing_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::INTERP_MISSING_INIT, call_args)?;
    let this = b.or_none(0);
    let option = b.or_none(1);
    let section = b.or_none(2);
    let rawval = b.or_none(3);
    let reference = b.or_none(4);
    let msg = format!(
        "Bad value substitution: option {} in section {} contains an interpolation key {} \
         which is not a valid option name. Raw value: {}",
        repr_of(interp, &option)?,
        repr_of(interp, &section)?,
        repr_of(interp, &reference)?,
        repr_of(interp, &rawval)?
    );
    interpolation_error_init_impl(
        interp,
        &this,
        option.clone(),
        section.clone(),
        Value::string(msg),
    )?;
    set_attr(interp, &this, "reference", reference.clone())?;
    set_attr(
        interp,
        &this,
        "args",
        Value::tuple(vec![option, section, rawval, reference]),
    )?;
    Ok(Value::none())
}

/// `InterpolationDepthError.__init__(self, option, section, rawval)`.
pub(super) fn interpolation_depth_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::INTERP_DEPTH_INIT, call_args)?;
    let this = b.or_none(0);
    let option = b.or_none(1);
    let section = b.or_none(2);
    let rawval = b.or_none(3);
    let generation = generation_for(&this)?;
    let depth = generation.global("MAX_INTERPOLATION_DEPTH")?;
    let msg = format!(
        "Recursion limit exceeded in value substitution: option {} in section {} contains an \
         interpolation key which cannot be substituted in {} steps. Raw value: {}",
        repr_of(interp, &option)?,
        repr_of(interp, &section)?,
        format_of(interp, &depth)?,
        repr_of(interp, &rawval)?
    );
    interpolation_error_init_impl(
        interp,
        &this,
        option.clone(),
        section.clone(),
        Value::string(msg),
    )?;
    set_attr(
        interp,
        &this,
        "args",
        Value::tuple(vec![option, section, rawval]),
    )?;
    Ok(Value::none())
}

/// `ParsingError.__init__(self, source)`.
pub(super) fn parsing_error_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::PARSING_INIT, call_args)?;
    let this = b.or_none(0);
    let source = b.or_none(1);
    // super().__init__(f'Source contains parsing errors: {source!r}')
    let msg = format!(
        "Source contains parsing errors: {}",
        repr_of(interp, &source)?
    );
    error_init_impl(interp, &this, Value::string(msg))?;
    set_attr(interp, &this, "source", source.clone())?;
    set_attr(interp, &this, "errors", Value::list(Vec::new()))?;
    set_attr(interp, &this, "args", Value::tuple(vec![source]))?;
    Ok(Value::none())
}

/// `ParsingError.append(self, lineno, line)`.
pub(super) fn parsing_error_append(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::PARSING_APPEND, call_args)?;
    let this = b.or_none(0);
    let lineno = b.or_none(1);
    let line = b.or_none(2);
    append_error(interp, &this, lineno, line)?;
    Ok(Value::none())
}

/// The body of `ParsingError.append`.
pub(super) fn append_error(
    interp: &mut Interpreter,
    this: &Value,
    lineno: Value,
    line: Value,
) -> Result<()> {
    let errors = attr(interp, this, "errors")?;
    append(
        interp,
        &errors,
        Value::tuple(vec![lineno.clone(), line.clone()]),
    )?;
    // self.message += '\n\t[line %2d]: %s' % (lineno, line)
    let native = match (lineno.kind(), line.as_str()) {
        (ValueKind::Int(n), Some(text)) => Some(format!("\n\t[line {n:>2}]: {text}")),
        _ => None,
    };
    let suffix = match native {
        Some(text) => Value::string(text),
        None => percent(
            interp,
            "\n\t[line %2d]: %s",
            Value::tuple(vec![lineno, line]),
        )?,
    };
    let message = attr(interp, this, "message")?;
    let joined = match (message.as_str(), suffix.as_str()) {
        (Some(a), Some(b)) => Value::string(format!("{a}{b}")),
        _ => interp.eval_binary(message, BinaryOp::Add, suffix)?,
    };
    set_attr(interp, this, "message", joined)
}

/// `MissingSectionHeaderError.__init__(self, filename, lineno, line)`.
pub(super) fn missing_section_header_init(
    interp: &mut Interpreter,
    call_args: &[ExpandedCallArg],
) -> Result<Value> {
    let _frame = frame(interp)?;
    let mut b = bind(&args::MISSING_HEADER_INIT, call_args)?;
    let this = b.or_none(0);
    let filename = b.or_none(1);
    let lineno = b.or_none(2);
    let line = b.or_none(3);
    let msg = match lineno.kind() {
        ValueKind::Int(n) => Value::string(format!(
            "File contains no section headers.\nfile: {}, line: {n}\n{}",
            repr_of(interp, &filename)?,
            repr_of(interp, &line)?
        )),
        _ => percent(
            interp,
            "File contains no section headers.\nfile: %r, line: %d\n%r",
            Value::tuple(vec![filename.clone(), lineno.clone(), line.clone()]),
        )?,
    };
    error_init_impl(interp, &this, msg)?;
    set_attr(interp, &this, "source", filename.clone())?;
    set_attr(interp, &this, "lineno", lineno.clone())?;
    set_attr(interp, &this, "line", line.clone())?;
    set_attr(
        interp,
        &this,
        "args",
        Value::tuple(vec![filename, lineno, line]),
    )?;
    Ok(Value::none())
}
