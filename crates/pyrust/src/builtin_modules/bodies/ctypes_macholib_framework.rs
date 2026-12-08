// `ctypes.macholib.framework` — 100% native-Rust port of CPython 3.12.3's
// `Lib/ctypes/macholib/framework.py` (issue #3983).

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::Result;
use crate::interpreter::builtin_args::PyValue;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value};

const MODULE_DOC: &str = "\nGeneric framework path manipulation\n";

const STRICT_FRAMEWORK_RE_PATTERN: &str = r"(?x)
(?P<location>^.*)(?:^|/)
(?P<name>
    (?P<shortname>\w+).framework/
    (?:Versions/(?P<version>[^/]+)/)?
    (?P=shortname)
    (?:_(?P<suffix>[^_]+))?
)$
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
    let framework_re = call_pos(
        interp,
        compile_fn,
        &[Value::string(STRICT_FRAMEWORK_RE_PATTERN)],
    )?;

    let mut m = module.borrow_mut();
    m.insert_attr("__doc__".to_string(), Value::string(MODULE_DOC));
    m.insert_attr("re".to_string(), re_mod);
    m.insert_attr("STRICT_FRAMEWORK_RE".to_string(), framework_re);
    Ok(())
}

pyrust_module! {
    constants {
        "__package__" => Value::string("ctypes.macholib"),
        "__all__" => Value::list(vec![Value::string("framework_info")]),
    }

    /// A framework name can take one of the following four forms:
    ///     Location/Name.framework/Versions/SomeVersion/Name_Suffix
    ///     Location/Name.framework/Versions/SomeVersion/Name
    ///     Location/Name.framework/Name_Suffix
    ///     Location/Name.framework/Name
    ///
    /// returns None if not found, or a mapping equivalent to:
    ///     dict(
    ///         location='Location',
    ///         name='Name.framework/Versions/SomeVersion/Name_Suffix',
    ///         shortname='Name',
    ///         version='SomeVersion',
    ///         suffix='Suffix',
    ///     )
    ///
    /// Note that SomeVersion and Suffix are optional and may be None
    /// if not present
    fn framework_info(filename: PyValue) -> Result<Value> {
        let self_mod = _interp.load_module("ctypes.macholib.framework")?;
        let framework_re = _interp.get_attr(&self_mod, "STRICT_FRAMEWORK_RE")?;
        let match_fn = _interp.get_attr(&framework_re, "match")?;
        let matched = call_pos(_interp, match_fn, &[filename.0])?;
        if !_interp.truthy_value(&matched)? {
            return Ok(Value::none());
        }
        let groupdict_fn = _interp.get_attr(&matched, "groupdict")?;
        call_pos(_interp, groupdict_fn, &[])
    }
}
