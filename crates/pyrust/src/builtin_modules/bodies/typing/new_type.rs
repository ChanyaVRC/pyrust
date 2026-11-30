//! CPython 3.12.3 `typing.NewType`.

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, Value};

use super::args::{self, bind};
use super::support::{caller_module_or_main, repr_of, str_of, type_error};

/// The `Dummy` class attribute holding the `NewType`'s name.
const SUPERCLASS_NAME: &str = "_NewType__superclass_name";

/// `NewType.__init__(self, name, tp)`.
pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::NEW_TYPE_INIT, args)?;
    let this = bound.or_none(0);
    let name = bound.or_none(1);
    let tp = bound.or_none(2);
    interp.assign_attr(this.clone(), "__qualname__", name.clone())?;
    let short = match name.as_str() {
        Some(text) if text.contains('.') => {
            Value::string(text.rsplit('.').next().unwrap_or_default())
        }
        _ => name,
    };
    interp.assign_attr(this.clone(), "__name__", short)?;
    interp.assign_attr(this.clone(), "__supertype__", tp)?;
    let def_mod = caller_module_or_main(interp)?;
    if def_mod.as_str() != Some("typing") {
        interp.assign_attr(this, "__module__", def_mod)?;
    }
    Ok(Value::none())
}

/// `NewType.__call__ = _idfunc`.
pub(super) fn call(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    if args.iter().any(|argument| argument.name.is_some()) {
        return Err(type_error("_typing._idfunc() takes no keyword arguments"));
    }
    let given = args.len().saturating_sub(1);
    if given != 1 {
        return Err(type_error(format!(
            "_typing._idfunc() takes exactly one argument ({given} given)"
        )));
    }
    Ok(args[1].value.clone())
}

/// `NewType.__mro_entries__(self, bases)`: a `Dummy` base whose
/// `__init_subclass__` explains how to "subclass" a `NewType`.
pub(super) fn mro_entries(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut bound = bind(&args::NEW_TYPE_MRO_ENTRIES, args)?;
    let this = bound.or_none(0);
    let superclass_name = interp.get_attr(&this, "__name__")?;
    let mut attrs: IndexMap<String, Value> = IndexMap::new();
    attrs.insert("__module__".to_string(), Value::string("typing"));
    attrs.insert(
        "__init_subclass__".to_string(),
        pyrust_builtins::classmethod::class_method_any(Value::builtin_function(
            "typing._newtype_dummy_init_subclass",
        )),
    );
    attrs.insert(SUPERCLASS_NAME.to_string(), superclass_name);
    attrs.insert("__doc__".to_string(), Value::none());
    let dummy = PyClass::new(
        "Dummy",
        "NewType.__mro_entries__.<locals>.Dummy",
        None,
        attrs,
    );
    Ok(Value::tuple(vec![Value::py_class(Rc::new(RefCell::new(
        dummy,
    )))]))
}

/// `Dummy.__init_subclass__(cls)`.
pub(super) fn dummy_init_subclass(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let cls = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let subclass_name = interp.get_attr(&cls, "__name__")?;
    let superclass_name = interp.get_attr(&cls, SUPERCLASS_NAME)?;
    let superclass_name = str_of(interp, &superclass_name)?;
    let subclass_repr = repr_of(interp, &subclass_name)?;
    let subclass_name = str_of(interp, &subclass_name)?;
    Err(type_error(format!(
        "Cannot subclass an instance of NewType. Perhaps you were looking for: \
         `{subclass_name} = NewType({subclass_repr}, {superclass_name})`"
    )))
}

/// `NewType.__repr__`: `f'{self.__module__}.{self.__qualname__}'`.
pub(super) fn repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    let module = interp.get_attr(&this, "__module__")?;
    let module = str_of(interp, &module)?;
    let qualname = interp.get_attr(&this, "__qualname__")?;
    let qualname = str_of(interp, &qualname)?;
    Ok(Value::string(format!("{module}.{qualname}")))
}

/// `NewType.__reduce__`: the qualified name.
pub(super) fn reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = args
        .first()
        .map(|a| a.value.clone())
        .unwrap_or_else(Value::none);
    interp.get_attr(&this, "__qualname__")
}
