//! The entry points of the native `def`s: CPython argument binding (see
//! [`super::args`]) followed by the implementation in the topic modules.

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{self, Bound, Sig, bind};
use super::callargs::{self, Formatter};
use super::frames;
use super::from_callable::{self, Options};
use super::members::{self, Getter};
use super::params;
use super::predicates;
use super::source;
use super::support::{empty, global, sentinel, truthy};

/// Bind `args` to `sig`.
fn bound(sig: &Sig, args: &[ExpandedCallArg]) -> Result<Bound> {
    bind(sig, args)
}

/// A one-argument predicate entry.
fn predicate(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
    f: fn(&mut Interpreter, &Value) -> Result<bool>,
) -> Result<Value> {
    let mut b = bound(sig, args)?;
    let object = b.or_none(0);
    Ok(Value::bool_(f(interp, &object)?))
}

macro_rules! predicate_entries {
    ($($entry:ident => $sig:ident, $impl:path;)*) => {
        $(
            pub(super) fn $entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
                predicate(interp, &args::$sig, args, $impl)
            }
        )*
    };
}

predicate_entries! {
    ismodule => ISMODULE, predicates::ismodule;
    isclass => ISCLASS, predicates::isclass;
    ismethod => ISMETHOD, predicates::ismethod;
    ismethoddescriptor => ISMETHODDESCRIPTOR, predicates::ismethoddescriptor;
    isdatadescriptor => ISDATADESCRIPTOR, predicates::isdatadescriptor;
    ismemberdescriptor => ISMEMBERDESCRIPTOR, predicates::ismemberdescriptor;
    isgetsetdescriptor => ISGETSETDESCRIPTOR, predicates::isgetsetdescriptor;
    isfunction => ISFUNCTION, predicates::isfunction;
    has_coroutine_mark => HAS_COROUTINE_MARK, predicates::has_coroutine_mark;
    iscoroutinefunction => ISCOROUTINEFUNCTION, predicates::iscoroutinefunction;
    isasyncgen => ISASYNCGEN, predicates::isasyncgen;
    isgenerator => ISGENERATOR, predicates::isgenerator;
    iscoroutine => ISCOROUTINE, predicates::iscoroutine;
    isawaitable => ISAWAITABLE, predicates::isawaitable;
    istraceback => ISTRACEBACK, predicates::istraceback;
    isframe => ISFRAME, predicates::isframe;
    iscode => ISCODE, predicates::iscode;
    isbuiltin => ISBUILTIN, predicates::isbuiltin;
    ismethodwrapper => ISMETHODWRAPPER, predicates::ismethodwrapper;
    isroutine => ISROUTINE, predicates::isroutine;
    isabstract => ISABSTRACT, predicates::isabstract;
    signature_is_builtin => SIGNATURE_IS_BUILTIN, from_callable::signature_is_builtin;
    signature_is_functionlike => SIGNATURE_IS_FUNCTIONLIKE, from_callable::signature_is_functionlike;
}

/// A one-argument entry returning a value.
fn unary(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
    f: fn(&mut Interpreter, &Value) -> Result<Value>,
) -> Result<Value> {
    let mut b = bound(sig, args)?;
    let object = b.or_none(0);
    f(interp, &object)
}

macro_rules! unary_entries {
    ($($entry:ident => $sig:ident, $impl:path;)*) => {
        $(
            pub(super) fn $entry(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
                unary(interp, &args::$sig, args, $impl)
            }
        )*
    };
}

unary_entries! {
    markcoroutinefunction => MARKCOROUTINEFUNCTION, predicates::markcoroutinefunction;
    classify_class_attrs => CLASSIFY_CLASS_ATTRS, members::classify_class_attrs;
    getmro => GETMRO, members::getmro;
    indentsize => INDENTSIZE, source::indentsize;
    findclass => FINDCLASS, source::findclass;
    finddoc => FINDDOC, source::finddoc;
    getdoc => GETDOC, source::getdoc;
    cleandoc => CLEANDOC, source::cleandoc;
    getfile => GETFILE, source::getfile;
    getmodulename => GETMODULENAME, source::getmodulename;
    getsourcefile => GETSOURCEFILE, source::getsourcefile;
    findsource => FINDSOURCE, source::findsource;
    getcomments => GETCOMMENTS, source::getcomments;
    getblock => GETBLOCK, source::getblock;
    getsource => GETSOURCE, source::getsource;
    getargs => GETARGS, callargs::getargs;
    getfullargspec => GETFULLARGSPEC, callargs::getfullargspec;
    getargvalues => GETARGVALUES, callargs::getargvalues;
    formatannotationrelativeto => FORMATANNOTATIONRELATIVETO, callargs::formatannotationrelativeto;
    getclosurevars => GETCLOSUREVARS, callargs::getclosurevars;
    get_code_position_from_tb => GET_CODE_POSITION_FROM_TB, frames::get_code_position_from_tb;
    getlineno => GETLINENO, frames::getlineno;
    getgeneratorlocals => GETGENERATORLOCALS, frames::getgeneratorlocals;
    getcoroutinelocals => GETCOROUTINELOCALS, frames::getcoroutinelocals;
    getasyncgenlocals => GETASYNCGENLOCALS, frames::getasyncgenlocals;
    static_getmro => STATIC_GETMRO, members::static_getmro;
    get_dunder_dict_of_class => GET_DUNDER_DICT_OF_CLASS, members::get_dunder_dict_of_class;
    shadowed_dict => SHADOWED_DICT, members::shadowed_dict;
    signature_bound_method => SIGNATURE_BOUND_METHOD, from_callable::signature_bound_method;
    kind_str => KIND_STR, params::kind_str;
    parameter_reduce => PARAMETER_REDUCE, params::parameter_reduce;
    parameter_str => PARAMETER_STR, params::parameter_str;
    parameter_repr => PARAMETER_REPR, params::parameter_repr;
    parameter_hash => PARAMETER_HASH, params::parameter_hash;
    bound_getstate => BA_GETSTATE, params::bound_getstate;
    bound_repr => BA_REPR, params::bound_repr;
    signature_hash_basis => SIGNATURE_HASH_BASIS, params::signature_hash_basis;
    signature_hash => SIGNATURE_HASH, params::signature_hash;
    signature_reduce => SIGNATURE_REDUCE, params::signature_reduce;
    signature_repr => SIGNATURE_REPR, params::signature_repr;
    signature_str => SIGNATURE_STR, params::signature_str;
}

// ---------------------------------------------------------------------------
// Predicates and members
// ---------------------------------------------------------------------------

pub(super) fn get_annotations(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GET_ANNOTATIONS, args)?;
    let obj = b.or_none(0);
    let globals = b.or_none(1);
    let locals = b.or_none(2);
    let eval_str = b.or_bool(3, false);
    callargs::get_annotations(interp, &obj, &globals, &locals, &eval_str)
}

pub(super) fn has_code_flag(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::HAS_CODE_FLAG, args)?;
    let f = b.or_none(0);
    let flag = b.or_none(1);
    Ok(Value::bool_(predicates::has_code_flag(interp, &f, &flag)?))
}

pub(super) fn isgeneratorfunction(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::ISGENERATORFUNCTION, args)?;
    let obj = b.or_none(0);
    Ok(Value::bool_(predicates::has_code_flag_const(
        interp,
        &obj,
        predicates::CO_GENERATOR,
    )?))
}

pub(super) fn isasyncgenfunction(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::ISASYNCGENFUNCTION, args)?;
    let obj = b.or_none(0);
    Ok(Value::bool_(predicates::has_code_flag_const(
        interp,
        &obj,
        predicates::CO_ASYNC_GENERATOR,
    )?))
}

pub(super) fn getmembers_private(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::GETMEMBERS_PRIVATE, args)?;
    let object = b.or_none(0);
    let predicate = b.or_none(1);
    let getter = b.or_none(2);
    members::getmembers_impl(interp, &object, &predicate, &Getter::Other(getter))
}

pub(super) fn getmembers(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETMEMBERS, args)?;
    let object = b.or_none(0);
    let predicate = b.or_none(1);
    members::getmembers_impl(interp, &object, &predicate, &Getter::Getattr)
}

pub(super) fn getmembers_static(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::GETMEMBERS_STATIC, args)?;
    let object = b.or_none(0);
    let predicate = b.or_none(1);
    members::getmembers_impl(interp, &object, &predicate, &Getter::Static)
}

pub(super) fn unwrap(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::UNWRAP, args)?;
    let func = b.or_none(0);
    let stop = b.or_none(1);
    members::unwrap(interp, &func, &stop)
}

pub(super) fn check_instance(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::CHECK_INSTANCE, args)?;
    let obj = b.or_none(0);
    let attr = b.or_none(1);
    members::check_instance(interp, &obj, &attr)
}

pub(super) fn check_class(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::CHECK_CLASS, args)?;
    let klass = b.or_none(0);
    let attr = b.or_none(1);
    members::check_class(interp, &klass, &attr)
}

pub(super) fn shadowed_dict_from_mro_tuple(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SHADOWED_DICT_FROM_MRO_TUPLE, args)?;
    let mro = b.or_none(0);
    let mro = super::support::collect(interp, &mro)?;
    members::shadowed_dict_from_mro(interp, &mro)
}

pub(super) fn getattr_static(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETATTR_STATIC, args)?;
    let obj = b.or_none(0);
    let attr = b.or_none(1);
    let default = b.take(2);
    let default = match default {
        Some(default) => Some(default),
        None => Some(sentinel()?),
    };
    members::getattr_static(interp, &obj, &attr, default)
}

pub(super) fn walktree(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::WALKTREE, args)?;
    let classes = b.or_none(0);
    let children = b.or_none(1);
    let _parent = b.or_none(2);
    members::walktree(interp, &classes, &children)
}

pub(super) fn getclasstree(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETCLASSTREE, args)?;
    let classes = b.or_none(0);
    let unique = b.or_bool(1, false);
    members::getclasstree(interp, &classes, &unique)
}

// ---------------------------------------------------------------------------
// Source
// ---------------------------------------------------------------------------

pub(super) fn getabsfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETABSFILE, args)?;
    let object = b.or_none(0);
    let filename = b.or_none(1);
    source::getabsfile(interp, &object, &filename)
}

pub(super) fn getmodule(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETMODULE, args)?;
    let object = b.or_none(0);
    let filename = b.or_none(1);
    source::getmodule(interp, &object, &filename)
}

pub(super) fn blockfinder_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::BLOCKFINDER_INIT, args)?;
    let this = b.or_none(0);
    source::blockfinder_init(interp, &this)?;
    Ok(Value::none())
}

pub(super) fn blockfinder_tokeneater(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::BLOCKFINDER_TOKENEATER, args)?;
    let this = b.or_none(0);
    let tok_type = b.or_none(1);
    let token = b.or_none(2);
    let srowcol = b.or_none(3);
    let erowcol = b.or_none(4);
    let _line = b.or_none(5);
    source::blockfinder_tokeneater(interp, &this, &tok_type, &token, &srowcol, &erowcol)?;
    Ok(Value::none())
}

pub(super) fn getsourcelines(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETSOURCELINES, args)?;
    let object = b.or_none(0);
    let (lines, lnum) = source::getsourcelines(interp, &object)?;
    Ok(Value::tuple(vec![lines, lnum]))
}

// ---------------------------------------------------------------------------
// Arguments
// ---------------------------------------------------------------------------

pub(super) fn formatannotation(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::FORMATANNOTATION, args)?;
    let annotation = b.or_none(0);
    let base_module = b.or_none(1);
    callargs::formatannotation(interp, &annotation, &base_module)
}

fn formatter(value: Option<Value>) -> Formatter {
    match value {
        Some(value) => Formatter::Custom(value),
        None => Formatter::Default,
    }
}

pub(super) fn formatargvalues(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::FORMATARGVALUES, args)?;
    let a = b.or_none(0);
    let varargs = b.or_none(1);
    let varkw = b.or_none(2);
    let locals = b.or_none(3);
    let formatarg = formatter(b.take(4));
    let formatvarargs = formatter(b.take(5));
    let formatvarkw = formatter(b.take(6));
    let formatvalue = formatter(b.take(7));
    callargs::formatargvalues(
        interp,
        &a,
        &varargs,
        &varkw,
        &locals,
        &formatarg,
        &formatvarargs,
        &formatvarkw,
        &formatvalue,
    )
}

pub(super) fn missing_arguments(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::MISSING_ARGUMENTS, args)?;
    let f_name = b.or_none(0);
    let argnames = b.or_none(1);
    let pos = b.or_none(2);
    let values = b.or_none(3);
    let pos = truthy(interp, &pos)?;
    Err(callargs::missing_arguments(
        interp, &f_name, &argnames, pos, &values,
    ))
}

pub(super) fn too_many(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::TOO_MANY, args)?;
    let f_name = b.or_none(0);
    let a = b.or_none(1);
    let kwonly = b.or_none(2);
    let varargs = b.or_none(3);
    let defcount = b.or_none(4);
    let given = b.or_none(5);
    let values = b.or_none(6);
    let defcount = super::support::int_of(interp, &defcount)?;
    let given = super::support::int_of(interp, &given)?;
    Err(callargs::too_many(
        interp, &f_name, &a, &kwonly, &varargs, defcount, given, &values,
    ))
}

pub(super) fn getcallargs(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETCALLARGS, args)?;
    let func = b.or_none(0);
    let positional = std::mem::take(&mut b.var_pos);
    let named = std::mem::take(&mut b.var_kw);
    callargs::getcallargs(interp, &func, positional, named)
}

// ---------------------------------------------------------------------------
// Frames
// ---------------------------------------------------------------------------

pub(super) fn traceback_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::TRACEBACK_NEW, args)?;
    let cls = b.or_none(0);
    let fields = (1..6).map(|i| b.or_none(i)).collect();
    let positions = b.or_none(6);
    frames::named_tuple_new(interp, "_Traceback", cls, fields, positions)
}

pub(super) fn traceback_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::TRACEBACK_REPR, args)?;
    let this = b.or_none(0);
    frames::named_tuple_repr(interp, &this, "Traceback", &frames::TRACEBACK_FIELDS)
}

pub(super) fn frameinfo_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::FRAMEINFO_NEW, args)?;
    let cls = b.or_none(0);
    let fields = (1..7).map(|i| b.or_none(i)).collect();
    let positions = b.or_none(7);
    frames::named_tuple_new(interp, "_FrameInfo", cls, fields, positions)
}

pub(super) fn frameinfo_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::FRAMEINFO_REPR, args)?;
    let this = b.or_none(0);
    frames::named_tuple_repr(interp, &this, "FrameInfo", &frames::FRAME_INFO_FIELDS)
}

pub(super) fn get_code_position(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::GET_CODE_POSITION, args)?;
    let code = b.or_none(0);
    let index = b.or_none(1);
    frames::get_code_position(interp, &code, &index)
}

pub(super) fn getframeinfo(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETFRAMEINFO, args)?;
    let frame = b.or_none(0);
    let context = b.or_int(1, 1);
    frames::getframeinfo(interp, &frame, &context)
}

pub(super) fn getouterframes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETOUTERFRAMES, args)?;
    let frame = b.or_none(0);
    let context = b.or_int(1, 1);
    frames::getouterframes(interp, &frame, &context)
}

pub(super) fn getinnerframes(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::GETINNERFRAMES, args)?;
    let tb = b.or_none(0);
    let context = b.or_int(1, 1);
    frames::getinnerframes(interp, &tb, &context)
}

pub(super) fn currentframe(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bound(&args::CURRENTFRAME, args)?;
    frames::currentframe(interp)
}

pub(super) fn stack(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::STACK, args)?;
    let context = b.or_int(0, 1);
    frames::stack(interp, &context)
}

pub(super) fn trace(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::TRACE, args)?;
    let context = b.or_int(0, 1);
    frames::trace(interp, &context)
}

pub(super) fn getgeneratorstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::GETGENERATORSTATE, args)?;
    let generator = b.or_none(0);
    frames::getstate(interp, &generator, &frames::GENERATOR)
}

pub(super) fn getcoroutinestate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::GETCOROUTINESTATE, args)?;
    let coroutine = b.or_none(0);
    frames::getstate(interp, &coroutine, &frames::COROUTINE)
}

pub(super) fn getasyncgenstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::GETASYNCGENSTATE, args)?;
    let agen = b.or_none(0);
    frames::getstate(interp, &agen, &frames::ASYNC_GENERATOR)
}

// ---------------------------------------------------------------------------
// Signature helpers
// ---------------------------------------------------------------------------

pub(super) fn signature_get_user_defined_method(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_GET_USER_DEFINED_METHOD, args)?;
    let cls = b.or_none(0);
    let method_name = b.or_none(1);
    let name = super::support::str_of(interp, &method_name)?;
    match from_callable::get_user_defined_method(interp, &cls, &name)? {
        Some(target) => from_callable::callable_value(interp, target),
        None => Ok(Value::none()),
    }
}

pub(super) fn signature_get_partial(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_GET_PARTIAL, args)?;
    let wrapped_sig = b.or_none(0);
    let partial = b.or_none(1);
    let extra_args = match b.take(2) {
        Some(extra) => super::support::collect(interp, &extra)?,
        None => Vec::new(),
    };
    from_callable::signature_get_partial(interp, &wrapped_sig, &partial, extra_args)
}

pub(super) fn signature_strip_non_python_syntax(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_STRIP_NON_PYTHON_SYNTAX, args)?;
    let signature = b.or_none(0);
    let (clean, self_parameter) = from_callable::strip_non_python_syntax(interp, &signature)?;
    Ok(Value::tuple(vec![
        clean,
        self_parameter.map_or_else(Value::none, Value::int),
    ]))
}

pub(super) fn signature_fromstr(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_FROMSTR, args)?;
    let cls = b.or_none(0);
    let obj = b.or_none(1);
    let s = b.or_none(2);
    let skip = b.or_bool(3, true);
    let skip = truthy(interp, &skip)?;
    from_callable::signature_fromstr(interp, &cls, &obj, &s, skip)
}

pub(super) fn signature_from_builtin(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_FROM_BUILTIN, args)?;
    let cls = b.or_none(0);
    let func = b.or_none(1);
    let skip = b.or_bool(2, true);
    let skip = truthy(interp, &skip)?;
    from_callable::signature_from_builtin(interp, &cls, &func, skip)
}

pub(super) fn signature_from_function(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_FROM_FUNCTION, args)?;
    let cls = b.or_none(0);
    let func = b.or_none(1);
    let skip = b.or_bool(2, true);
    let skip = truthy(interp, &skip)?;
    let globals = b.or_none(3);
    let locals = b.or_none(4);
    let eval_str = b.or_bool(5, false);
    let eval_str = truthy(interp, &eval_str)?;
    from_callable::signature_from_function(interp, &cls, &func, skip, &globals, &locals, eval_str)
}

pub(super) fn descriptor_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::DESCRIPTOR_GET, args)?;
    let descriptor = b.or_none(0);
    let obj = b.or_none(1);
    let target = from_callable::descriptor_get(interp, &descriptor, &obj)?;
    from_callable::callable_value(interp, target)
}

pub(super) fn signature_from_callable(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_FROM_CALLABLE, args)?;
    let obj = b.or_none(0);
    let follow = b.or_bool(1, true);
    let skip = b.or_bool(2, true);
    let globals = b.or_none(3);
    let locals = b.or_none(4);
    let eval_str = b.or_bool(5, false);
    let sigcls = b.or_none(6);
    let opts = Options {
        follow_wrapper_chains: truthy(interp, &follow)?,
        skip_bound_arg: truthy(interp, &skip)?,
        globals,
        locals,
        eval_str: truthy(interp, &eval_str)?,
        sigcls,
    };
    from_callable::signature_from_callable(interp, &obj, &opts)
}

/// `Signature.from_callable(obj, follow_wrapped=..., ...)` with `sigcls`.
fn from_callable_with(
    interp: &mut Interpreter,
    sigcls: Value,
    obj: &Value,
    b: &mut Bound,
    first_kw: usize,
) -> Result<Value> {
    let follow = b.or_bool(first_kw, true);
    let globals = b.or_none(first_kw + 1);
    let locals = b.or_none(first_kw + 2);
    let eval_str = b.or_bool(first_kw + 3, false);
    let opts = Options {
        follow_wrapper_chains: truthy(interp, &follow)?,
        skip_bound_arg: true,
        globals,
        locals,
        eval_str: truthy(interp, &eval_str)?,
        sigcls,
    };
    from_callable::signature_from_callable(interp, obj, &opts)
}

pub(super) fn signature_classmethod_from_callable(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_FROM_CALLABLE_METHOD, args)?;
    let cls = b.or_none(0);
    let obj = b.or_none(1);
    from_callable_with(interp, cls, &obj, &mut b, 2)
}

pub(super) fn signature(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_FN, args)?;
    let obj = b.or_none(0);
    // Signature.from_callable(obj, ...) through the module global.
    let follow = b.or_bool(1, true);
    let globals = b.or_none(2);
    let locals = b.or_none(3);
    let eval_str = b.or_bool(4, false);
    let signature_class = global("Signature")?;
    super::support::call_method_kw(
        interp,
        &signature_class,
        "from_callable",
        &[obj],
        &[
            ("follow_wrapped", follow),
            ("globals", globals),
            ("locals", locals),
            ("eval_str", eval_str),
        ],
    )
}

// ---------------------------------------------------------------------------
// Parameter / BoundArguments / Signature methods
// ---------------------------------------------------------------------------

pub(super) fn parameter_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::PARAMETER_INIT, args)?;
    let this = b.or_none(0);
    let name = b.or_none(1);
    let kind = b.or_none(2);
    let default = match b.take(3) {
        Some(default) => default,
        None => empty()?,
    };
    let annotation = match b.take(4) {
        Some(annotation) => annotation,
        None => empty()?,
    };
    params::parameter_init(interp, &this, name, &kind, default, annotation)?;
    Ok(Value::none())
}

pub(super) fn parameter_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::PARAMETER_SETSTATE, args)?;
    let this = b.or_none(0);
    let state = b.or_none(1);
    params::parameter_setstate(interp, &this, &state)?;
    Ok(Value::none())
}

pub(super) fn parameter_replace(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::PARAMETER_REPLACE, args)?;
    let this = b.or_none(0);
    let name = b.take(1);
    let kind = b.take(2);
    let annotation = b.take(3);
    let default = b.take(4);
    params::parameter_replace(interp, &this, name, kind, annotation, default)
}

pub(super) fn parameter_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::PARAMETER_EQ, args)?;
    let this = b.or_none(0);
    let other = b.or_none(1);
    params::parameter_eq(interp, &this, &other)
}

pub(super) fn bound_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::BA_INIT, args)?;
    let this = b.or_none(0);
    let signature = b.or_none(1);
    let arguments = b.or_none(2);
    super::support::set_attr(interp, &this, "arguments", arguments)?;
    super::support::set_attr(interp, &this, "_signature", signature)?;
    Ok(Value::none())
}

pub(super) fn bound_apply_defaults(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::BA_APPLY_DEFAULTS, args)?;
    let this = b.or_none(0);
    params::bound_apply_defaults(interp, &this)?;
    Ok(Value::none())
}

pub(super) fn bound_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::BA_EQ, args)?;
    let this = b.or_none(0);
    let other = b.or_none(1);
    params::bound_eq(interp, &this, &other)
}

pub(super) fn bound_setstate(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::BA_SETSTATE, args)?;
    let this = b.or_none(0);
    let state = b.or_none(1);
    params::bound_setstate(interp, &this, &state)?;
    Ok(Value::none())
}

pub(super) fn signature_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_INIT, args)?;
    let this = b.or_none(0);
    let parameters = b.or_none(1);
    let return_annotation = match b.take(2) {
        Some(annotation) => annotation,
        None => empty()?,
    };
    let validate = b.or_bool(3, true);
    let validate = truthy(interp, &validate)?;
    params::signature_init(interp, &this, &parameters, return_annotation, validate)?;
    Ok(Value::none())
}

pub(super) fn signature_replace(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_REPLACE, args)?;
    let this = b.or_none(0);
    let parameters = b.take(1);
    let return_annotation = b.take(2);
    params::signature_replace(interp, &this, parameters, return_annotation)
}

pub(super) fn signature_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_EQ, args)?;
    let this = b.or_none(0);
    let other = b.or_none(1);
    params::signature_eq(interp, &this, &other)
}

pub(super) fn signature_bind_private(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_BIND_PRIVATE, args)?;
    let this = b.or_none(0);
    let a = b.or_none(1);
    let kwargs = b.or_none(2);
    let partial = b.or_bool(3, false);
    let partial = truthy(interp, &partial)?;
    params::signature_bind(interp, &this, &a, &kwargs, partial)
}

fn bind_entry(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
    partial: bool,
) -> Result<Value> {
    let mut b = bound(sig, args)?;
    let this = b.or_none(0);
    let positional = Value::tuple(std::mem::take(&mut b.var_pos));
    let kwargs = super::support::new_dict();
    for (name, value) in std::mem::take(&mut b.var_kw) {
        super::support::setitem(interp, &kwargs, Value::string(name), value)?;
    }
    // `self._bind(args, kwargs[, partial=True])`
    let mut kw = Vec::new();
    if partial {
        kw.push(("partial", Value::bool_(true)));
    }
    super::support::call_method_kw(interp, &this, "_bind", &[positional, kwargs], &kw)
}

pub(super) fn signature_bind(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    bind_entry(interp, &args::SIGNATURE_BIND, args, false)
}

pub(super) fn signature_bind_partial(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    bind_entry(interp, &args::SIGNATURE_BIND_PARTIAL, args, true)
}

pub(super) fn signature_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bound(&args::SIGNATURE_SETSTATE, args)?;
    let this = b.or_none(0);
    let state = b.or_none(1);
    params::signature_setstate(interp, &this, &state)?;
    Ok(Value::none())
}

pub(super) fn main(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    use crate::builtin_modules::bz2::support::call;
    use crate::builtin_modules::cli_support::{
        Parser, field, flag, print, print_file, str_of, sys_attr, sys_exit, text,
    };
    use crate::builtin_modules::threading::support::try_catch;
    use crate::interpreter::{render_value_repr, value_type_name_str};

    let _ = bound(&args::MAIN, args)?;

    let parser = Parser::new(interp, &[])?;
    parser.add(
        interp,
        &["object"],
        &[(
            "help",
            text("The object to be analysed. It supports the 'module:qualname' syntax"),
        )],
    )?;
    parser.add(
        interp,
        &["-d", "--details"],
        &[
            ("action", text("store_true")),
            (
                "help",
                text("Display info about the module rather than its source code"),
            ),
        ],
    )?;
    let parsed = parser.parse(interp, None)?;
    let target_val = field(interp, &parsed, "object")?;
    let target = str_of(interp, &target_val)?;
    let details = flag(interp, &parsed, "details")?;

    let (mod_name, attrs) = match target.split_once(':') {
        Some((m, a)) => (m, Some(a)),
        None => (target.as_str(), None),
    };

    let importlib = interp.load_module("importlib")?;
    let import_module = interp.get_attr(&importlib, "import_module")?;
    let module = match try_catch(interp, |interp| {
        call(interp, import_module, &[text(mod_name)])
    })? {
        Ok(m) => m,
        Err(caught) => {
            if caught.is("Exception") {
                return caught.handle(interp, |interp, exc| {
                    let exc_type = value_type_name_str(exc);
                    let exc_msg = str_of(interp, exc)?;
                    let msg = format!("Failed to import {mod_name} ({exc_type}: {exc_msg})");
                    let stderr = sys_attr(interp, "stderr")?;
                    print_file(interp, &[text(&msg)], stderr)?;
                    sys_exit(interp, Value::int(2))
                });
            }
            return Err(caught.reraise());
        }
    };

    let mut obj = module.clone();
    if let Some(attr_path) = attrs {
        for part in attr_path.split('.') {
            obj = interp.get_attr(&obj, part)?;
        }
    }

    let mod_dunder_name = interp.get_attr(&module, "__name__")?;
    let builtin_names = sys_attr(interp, "builtin_module_names")?;
    let is_builtin = interp.eval_in(builtin_names, mod_dunder_name)?;
    if truthy(interp, &is_builtin)? {
        let stderr = sys_attr(interp, "stderr")?;
        print_file(
            interp,
            &[text("Can't get info for builtin modules.")],
            stderr,
        )?;
        return sys_exit(interp, Value::int(1));
    }

    let inspect_mod = interp.load_module("inspect")?;
    if details {
        print(interp, &[text(&format!("Target: {target}"))])?;
        let getsourcefile_fn = interp.get_attr(&inspect_mod, "getsourcefile")?;
        let origin = call(interp, getsourcefile_fn, std::slice::from_ref(&module))?;
        let origin_s = str_of(interp, &origin)?;
        print(interp, &[text(&format!("Origin: {origin_s}"))])?;
        let cached = interp.get_attr(&module, "__cached__")?;
        let cached_s = str_of(interp, &cached)?;
        print(interp, &[text(&format!("Cached: {cached_s}"))])?;
        if obj.is_identical_to(&module) {
            let loader = interp.get_attr(&module, "__loader__")?;
            let loader_r = render_value_repr(interp, &loader)?;
            print(interp, &[text(&format!("Loader: {loader_r}"))])?;
            if let Ok(path) = interp.get_attr(&module, "__path__") {
                let path_s = str_of(interp, &path)?;
                print(
                    interp,
                    &[text(&format!("Submodule search path: {path_s}"))],
                )?;
            }
        } else {
            let findsource_fn = interp.get_attr(&inspect_mod, "findsource")?;
            let outcome = try_catch(interp, |interp| {
                call(interp, findsource_fn, std::slice::from_ref(&obj))
            })?;
            match outcome {
                Ok(pair) => {
                    let items = interp.collect_iterable(&pair)?;
                    if let Some(lineno) = items.get(1) {
                        let lineno_s = str_of(interp, lineno)?;
                        print(interp, &[text(&format!("Line: {lineno_s}"))])?;
                    }
                }
                Err(caught) => {
                    if caught.is("Exception") {
                        caught.handle(interp, |_, _| Ok(()))?;
                    } else {
                        return Err(caught.reraise());
                    }
                }
            }
        }
        print(interp, &[text("\n")])?;
    } else {
        let getsource_fn = interp.get_attr(&inspect_mod, "getsource")?;
        let src = call(interp, getsource_fn, &[obj])?;
        print(interp, &[src])?;
    }
    Ok(Value::none())
}
