// `ctypes.macholib.dylib` — 100% native-Rust port of CPython 3.12.3's
// `Lib/ctypes/macholib/dylib.py` (issue #3983).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::PyValue;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "\nGeneric dylib path manipulation\n";

const DYLIB_RE_PATTERN: &str = r"(?x)
(?P<location>^.*)(?:^|/)
(?P<name>
    (?P<shortname>\w+?)
    (?:\.(?P<version>[^._]+))?
    (?:_(?P<suffix>[^._]+))?
    \.dylib$
)
";

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let compile_fn = interp.get_attr(&re_mod, "compile")?;
    let dylib_re = call_pos(interp, compile_fn, &[Value::string(DYLIB_RE_PATTERN)])?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("DYLIB_RE".to_string(), dylib_re);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("ctypes.macholib"),
        "__all__" => Value::list(vec![Value::string("dylib_info")]),
    }

    /// A dylib name can take one of the following four forms:
    ///     Location/Name.SomeVersion_Suffix.dylib
    ///     Location/Name.SomeVersion.dylib
    ///     Location/Name_Suffix.dylib
    ///     Location/Name.dylib
    ///
    /// returns None if not found or a mapping equivalent to:
    ///     dict(
    ///         location='Location',
    ///         name='Name.SomeVersion_Suffix.dylib',
    ///         shortname='Name',
    ///         version='SomeVersion',
    ///         suffix='Suffix',
    ///     )
    ///
    /// Note that SomeVersion and Suffix are optional and may be None
    /// if not present.
    fn dylib_info(filename: PyValue) -> Result<Value> {
        let self_mod = _interp.load_module("ctypes.macholib.dylib")?;
        let dylib_re = _interp.get_attr(&self_mod, "DYLIB_RE")?;
        let match_fn = _interp.get_attr(&dylib_re, "match")?;
        let matched = call_pos(_interp, match_fn, &[filename.0])?;
        if !_interp.truthy_value(&matched)? {
            return Ok(Value::none());
        }
        let groupdict_fn = _interp.get_attr(&matched, "groupdict")?;
        call_pos(_interp, groupdict_fn, &[])
    }
}
