//! `collections.UserString` — a port of the pure-Python class in CPython
//! 3.12's `Lib/collections/__init__.py`. The wrapped string lives in the
//! ordinary instance attribute `data`; the `str` methods are described by the
//! [`METHODS`] table (signature, defaults, which arguments unwrap a
//! `UserString`, and whether the result is re-wrapped in `self.__class__`).

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{Sig, bind};
use super::protocol::{
    binop, builtin_type, call, call_method, call_method_kw, contains, full_slice, getitem,
    instance_class, is_builtin_instance, len, new_like, repr,
};
use super::{CanonicalCollectionKind, is_canonical_collection_class_or_subclass};

/// `sys.maxsize`.
const MAXSIZE: i64 = i64::MAX;

fn data(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    super::protocol::instance_attr(interp, this, "data")
}

/// `isinstance(value, UserString)`.
fn is_user_string(value: &Value) -> bool {
    instance_class(value).is_some_and(|class| {
        is_canonical_collection_class_or_subclass(&class, CanonicalCollectionKind::UserString)
    })
}

/// `value.data if isinstance(value, UserString) else value`.
fn unwrap(interp: &mut Interpreter, value: Value) -> Result<Value> {
    if is_user_string(&value) {
        data(interp, &value)
    } else {
        Ok(value)
    }
}

/// `__init__(self, seq)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserString.__init__", &["self", "seq"]), args)?;
    let this = bound.req(0);
    let seq = bound.req(1);
    let value = if is_builtin_instance(&seq, "str") {
        seq
    } else if is_user_string(&seq) {
        let source = data(interp, &seq)?;
        getitem(interp, &source, &full_slice())?
    } else {
        call(interp, builtin_type("str"), &[seq])?
    };
    interp.assign_attr(this, "data", value)?;
    Ok(Value::none())
}

/// `builtin(self.data)` for `__str__`, `__int__`, `__float__`, `__complex__`,
/// `__hash__`, `__len__`, `__repr__`.
pub(super) fn convert(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    builtin: &'static str,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain(qualname, &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    match builtin {
        "repr" => Ok(Value::string(repr(interp, &data)?)),
        "len" => Ok(Value::int(len(interp, &data)?)),
        "hash" => call(interp, Value::builtin_function("hash"), &[data]),
        _ => call(interp, builtin_type(builtin), &[data]),
    }
}

/// `__getnewargs__(self)`: `(self.data[:],)`.
pub(super) fn getnewargs(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserString.__getnewargs__", &["self"]), args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    let copied = getitem(interp, &data, &full_slice())?;
    Ok(Value::tuple(vec![copied]))
}

/// `__eq__` / `__lt__` / `__le__` / `__gt__` / `__ge__`.
pub(super) fn compare(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    qualname: &'static str,
    op: BinaryOp,
) -> Result<Value> {
    let mut bound = bind(&Sig::plain(qualname, &["self", "string"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let data = data(interp, &this)?;
    let other = unwrap(interp, other)?;
    binop(interp, &data, op, &other)
}

/// `__contains__(self, char)`.
pub(super) fn has(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("UserString.__contains__", &["self", "char"]),
        args,
    )?;
    let this = bound.req(0);
    let char = bound.req(1);
    let char = unwrap(interp, char)?;
    let data = data(interp, &this)?;
    Ok(Value::bool_(contains(interp, &data, &char)?))
}

/// `__getitem__(self, index)`: `self.__class__(self.data[index])`.
pub(super) fn get_item(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("UserString.__getitem__", &["self", "index"]),
        args,
    )?;
    let this = bound.req(0);
    let index = bound.req(1);
    let data = data(interp, &this)?;
    let item = getitem(interp, &data, &index)?;
    new_like(interp, &this, &[item])
}

/// `str(value)` unless it already is one.
fn as_str(interp: &mut Interpreter, value: Value) -> Result<Value> {
    if is_builtin_instance(&value, "str") {
        Ok(value)
    } else {
        call(interp, builtin_type("str"), &[value])
    }
}

/// `__add__(self, other)`.
pub(super) fn add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserString.__add__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let right = if is_user_string(&other) {
        data(interp, &other)?
    } else {
        as_str(interp, other)?
    };
    let left = data(interp, &this)?;
    let joined = binop(interp, &left, BinaryOp::Add, &right)?;
    new_like(interp, &this, &[joined])
}

/// `__radd__(self, other)`.
pub(super) fn radd(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserString.__radd__", &["self", "other"]), args)?;
    let this = bound.req(0);
    let other = bound.req(1);
    let left = as_str(interp, other)?;
    let right = data(interp, &this)?;
    let joined = binop(interp, &left, BinaryOp::Add, &right)?;
    new_like(interp, &this, &[joined])
}

/// `__mul__(self, n)` (also `__rmul__`).
pub(super) fn mul(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserString.__mul__", &["self", "n"]), args)?;
    let this = bound.req(0);
    let n = bound.req(1);
    let data = data(interp, &this)?;
    let repeated = binop(interp, &data, BinaryOp::Mul, &n)?;
    new_like(interp, &this, &[repeated])
}

/// `__mod__(self, args)`: `self.__class__(self.data % args)`.
pub(super) fn modulo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&Sig::plain("UserString.__mod__", &["self", "args"]), args)?;
    let this = bound.req(0);
    let operand = bound.req(1);
    let data = data(interp, &this)?;
    let formatted = binop(interp, &data, BinaryOp::Mod, &operand)?;
    new_like(interp, &this, &[formatted])
}

/// `__rmod__(self, template)`: `self.__class__(str(template) % self)`.
pub(super) fn rmodulo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::plain("UserString.__rmod__", &["self", "template"]),
        args,
    )?;
    let this = bound.req(0);
    let template = bound.req(1);
    let template = call(interp, builtin_type("str"), &[template])?;
    let formatted = binop(interp, &template, BinaryOp::Mod, &this)?;
    new_like(interp, &this, &[formatted])
}

/// `encode(self, encoding='utf-8', errors='strict')`.
pub(super) fn encode(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(
        &Sig::with_defaults("UserString.encode", &["self", "encoding", "errors"], 2),
        args,
    )?;
    let this = bound.req(0);
    let encoding = bound
        .take(1)
        .filter(|value| !value.is_none())
        .unwrap_or_else(|| Value::string("utf-8"));
    let errors = bound
        .take(2)
        .filter(|value| !value.is_none())
        .unwrap_or_else(|| Value::string("strict"));
    let data = data(interp, &this)?;
    call_method(interp, &data, "encode", &[encoding, errors])
}

const FORMAT: Sig<'static> = Sig {
    qualname: "UserString.format",
    params: &["self"],
    posonly: 1,
    defaults: 0,
    var_pos: true,
    kwonly: &[],
    var_kw: true,
};

/// `format(self, /, *args, **kwds)`: `self.data.format(*args, **kwds)`.
pub(super) fn format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&FORMAT, args)?;
    let this = bound.req(0);
    let data = data(interp, &this)?;
    call_method_kw(interp, &data, "format", &bound.var_pos, &bound.var_kw)
}

/// A default parameter value of a [`StrMethod`].
#[derive(Clone, Copy)]
enum ArgDefault {
    None,
    Int(i64),
    Bool(bool),
}

impl ArgDefault {
    fn value(self) -> Value {
        match self {
            ArgDefault::None => Value::none(),
            ArgDefault::Int(value) => Value::int(value),
            ArgDefault::Bool(value) => Value::bool_(value),
        }
    }
}

/// One `str`-delegating method: `self.data.<name>(*params[1:], *args)`.
struct StrMethod {
    name: &'static str,
    sig: Sig<'static>,
    /// Defaults for the trailing parameters, in order.
    defaults: &'static [ArgDefault],
    /// Parameter indices whose `UserString` arguments are unwrapped.
    unwrap: &'static [usize],
    /// Wrap the result in `self.__class__`.
    wrap: bool,
}

const fn method(
    name: &'static str,
    qualname: &'static str,
    params: &'static [&'static str],
    wrap: bool,
) -> StrMethod {
    StrMethod {
        name,
        sig: Sig::plain(qualname, params),
        defaults: &[],
        unwrap: &[],
        wrap,
    }
}

const fn method_var_args(
    name: &'static str,
    qualname: &'static str,
    params: &'static [&'static str],
    wrap: bool,
) -> StrMethod {
    StrMethod {
        name,
        sig: Sig::var_args(qualname, params),
        defaults: &[],
        unwrap: &[],
        wrap,
    }
}

const fn method_defaults(
    name: &'static str,
    qualname: &'static str,
    params: &'static [&'static str],
    defaults: &'static [ArgDefault],
    unwrap: &'static [usize],
    wrap: bool,
) -> StrMethod {
    StrMethod {
        name,
        sig: Sig::with_defaults(qualname, params, defaults.len()),
        defaults,
        unwrap,
        wrap,
    }
}

const SUB_START_END: &[&str] = &["self", "sub", "start", "end"];
const RANGE: &[ArgDefault] = &[ArgDefault::Int(0), ArgDefault::Int(MAXSIZE)];
const SELF: &[&str] = &["self"];

const METHODS: &[StrMethod] = &[
    method("capitalize", "UserString.capitalize", SELF, true),
    method("casefold", "UserString.casefold", SELF, true),
    method_var_args("center", "UserString.center", &["self", "width"], true),
    method_defaults(
        "count",
        "UserString.count",
        SUB_START_END,
        RANGE,
        &[1],
        false,
    ),
    StrMethod {
        name: "removeprefix",
        sig: Sig {
            qualname: "UserString.removeprefix",
            params: &["self", "prefix"],
            posonly: 2,
            defaults: 0,
            var_pos: false,
            kwonly: &[],
            var_kw: false,
        },
        defaults: &[],
        unwrap: &[1],
        wrap: true,
    },
    StrMethod {
        name: "removesuffix",
        sig: Sig {
            qualname: "UserString.removesuffix",
            params: &["self", "suffix"],
            posonly: 2,
            defaults: 0,
            var_pos: false,
            kwonly: &[],
            var_kw: false,
        },
        defaults: &[],
        unwrap: &[1],
        wrap: true,
    },
    method_defaults(
        "endswith",
        "UserString.endswith",
        &["self", "suffix", "start", "end"],
        RANGE,
        &[],
        false,
    ),
    method_defaults(
        "expandtabs",
        "UserString.expandtabs",
        &["self", "tabsize"],
        &[ArgDefault::Int(8)],
        &[],
        true,
    ),
    method_defaults("find", "UserString.find", SUB_START_END, RANGE, &[1], false),
    method(
        "format_map",
        "UserString.format_map",
        &["self", "mapping"],
        false,
    ),
    method_defaults(
        "index",
        "UserString.index",
        SUB_START_END,
        RANGE,
        &[],
        false,
    ),
    method("isalpha", "UserString.isalpha", SELF, false),
    method("isalnum", "UserString.isalnum", SELF, false),
    method("isascii", "UserString.isascii", SELF, false),
    method("isdecimal", "UserString.isdecimal", SELF, false),
    method("isdigit", "UserString.isdigit", SELF, false),
    method("isidentifier", "UserString.isidentifier", SELF, false),
    method("islower", "UserString.islower", SELF, false),
    method("isnumeric", "UserString.isnumeric", SELF, false),
    method("isprintable", "UserString.isprintable", SELF, false),
    method("isspace", "UserString.isspace", SELF, false),
    method("istitle", "UserString.istitle", SELF, false),
    method("isupper", "UserString.isupper", SELF, false),
    method("join", "UserString.join", &["self", "seq"], false),
    method_var_args("ljust", "UserString.ljust", &["self", "width"], true),
    method("lower", "UserString.lower", SELF, true),
    method_defaults(
        "lstrip",
        "UserString.lstrip",
        &["self", "chars"],
        &[ArgDefault::None],
        &[],
        true,
    ),
    method("partition", "UserString.partition", &["self", "sep"], false),
    method_defaults(
        "replace",
        "UserString.replace",
        &["self", "old", "new", "maxsplit"],
        &[ArgDefault::Int(-1)],
        &[1, 2],
        true,
    ),
    method_defaults(
        "rfind",
        "UserString.rfind",
        SUB_START_END,
        RANGE,
        &[1],
        false,
    ),
    method_defaults(
        "rindex",
        "UserString.rindex",
        SUB_START_END,
        RANGE,
        &[],
        false,
    ),
    method_var_args("rjust", "UserString.rjust", &["self", "width"], true),
    method(
        "rpartition",
        "UserString.rpartition",
        &["self", "sep"],
        false,
    ),
    method_defaults(
        "rstrip",
        "UserString.rstrip",
        &["self", "chars"],
        &[ArgDefault::None],
        &[],
        true,
    ),
    method_defaults(
        "split",
        "UserString.split",
        &["self", "sep", "maxsplit"],
        &[ArgDefault::None, ArgDefault::Int(-1)],
        &[],
        false,
    ),
    method_defaults(
        "rsplit",
        "UserString.rsplit",
        &["self", "sep", "maxsplit"],
        &[ArgDefault::None, ArgDefault::Int(-1)],
        &[],
        false,
    ),
    method_defaults(
        "splitlines",
        "UserString.splitlines",
        &["self", "keepends"],
        &[ArgDefault::Bool(false)],
        &[],
        false,
    ),
    method_defaults(
        "startswith",
        "UserString.startswith",
        &["self", "prefix", "start", "end"],
        RANGE,
        &[],
        false,
    ),
    method_defaults(
        "strip",
        "UserString.strip",
        &["self", "chars"],
        &[ArgDefault::None],
        &[],
        true,
    ),
    method("swapcase", "UserString.swapcase", SELF, true),
    method("title", "UserString.title", SELF, true),
    method_var_args("translate", "UserString.translate", SELF, true),
    method("upper", "UserString.upper", SELF, true),
    method("zfill", "UserString.zfill", &["self", "width"], true),
];

/// Dispatch the `str`-delegating method registered as `fn_name`
/// (`"collections.UserString.<name>"`).
pub(super) fn str_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    fn_name: &str,
) -> Result<Value> {
    let name = fn_name.rsplit('.').next().unwrap_or(fn_name);
    let Some(spec) = METHODS.iter().find(|spec| spec.name == name) else {
        return Err(PyError::runtime(format!(
            "internal: UserString has no str method {name}"
        )));
    };
    let mut bound = bind(&spec.sig, args)?;
    let this = bound.req(0);
    let n = spec.sig.params.len();
    let first_default = n - spec.defaults.len();
    let mut call_args = Vec::with_capacity(n - 1 + bound.var_pos.len());
    for i in 1..n {
        let value = match bound.take(i) {
            Some(value) => value,
            None => spec.defaults[i - first_default].value(),
        };
        let value = if spec.unwrap.contains(&i) {
            unwrap(interp, value)?
        } else {
            value
        };
        call_args.push(value);
    }
    call_args.append(&mut bound.var_pos);
    let data = data(interp, &this)?;
    let result = call_method(interp, &data, spec.name, &call_args)?;
    if spec.wrap {
        new_like(interp, &this, &[result])
    } else {
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::METHODS;

    #[test]
    fn str_method_table_matches_cpython_signatures() {
        for spec in METHODS {
            assert_eq!(
                spec.sig.qualname,
                format!("UserString.{}", spec.name),
                "qualname of {}",
                spec.name
            );
            assert_eq!(spec.sig.defaults, spec.defaults.len(), "{}", spec.name);
            assert!(spec.unwrap.iter().all(|&i| i < spec.sig.params.len()));
        }
        let names: Vec<&str> = METHODS.iter().map(|spec| spec.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "duplicate UserString methods");
    }
}
