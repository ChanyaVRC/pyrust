// `re._constants` — native Rust port of CPython 3.12.3's `Lib/re/_constants.py`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::bz2::support::call;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, primitive_class_by_name};

fn builtin_type(name: &str) -> Result<Value> {
    primitive_class_by_name(name)
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime(format!("re._constants: missing builtin class {name}")))
}
use crate::value::{PyDict, PyModule, Value};

pub(crate) const MAGIC: i64 = 20221023;
pub(crate) const MAXREPEAT_INT: i64 = 4_294_967_295;
pub(crate) const MAXGROUPS_INT: i64 = 1_073_741_823;

pub(crate) const SRE_FLAG_TEMPLATE: i64 = 1;
pub(crate) const SRE_FLAG_IGNORECASE: i64 = 2;
pub(crate) const SRE_FLAG_LOCALE: i64 = 4;
pub(crate) const SRE_FLAG_MULTILINE: i64 = 8;
pub(crate) const SRE_FLAG_DOTALL: i64 = 16;
pub(crate) const SRE_FLAG_UNICODE: i64 = 32;
pub(crate) const SRE_FLAG_VERBOSE: i64 = 64;
pub(crate) const SRE_FLAG_DEBUG: i64 = 128;
pub(crate) const SRE_FLAG_ASCII: i64 = 256;

pub(crate) const SRE_INFO_PREFIX: i64 = 1;
pub(crate) const SRE_INFO_LITERAL: i64 = 2;
pub(crate) const SRE_INFO_CHARSET: i64 = 4;

/// All 45 opcode names in CPython 3.12.3 order. The last two (`MIN_REPEAT`,
/// `MAX_REPEAT`) are removed from `OPCODES` after binding to module globals.
pub(crate) const ALL_OPCODE_NAMES: [&str; 45] = [
    "FAILURE",
    "SUCCESS",
    "ANY",
    "ANY_ALL",
    "ASSERT",
    "ASSERT_NOT",
    "AT",
    "BRANCH",
    "CATEGORY",
    "CHARSET",
    "BIGCHARSET",
    "GROUPREF",
    "GROUPREF_EXISTS",
    "IN",
    "INFO",
    "JUMP",
    "LITERAL",
    "MARK",
    "MAX_UNTIL",
    "MIN_UNTIL",
    "NOT_LITERAL",
    "NEGATE",
    "RANGE",
    "REPEAT",
    "REPEAT_ONE",
    "SUBPATTERN",
    "MIN_REPEAT_ONE",
    "ATOMIC_GROUP",
    "POSSESSIVE_REPEAT",
    "POSSESSIVE_REPEAT_ONE",
    "GROUPREF_IGNORE",
    "IN_IGNORE",
    "LITERAL_IGNORE",
    "NOT_LITERAL_IGNORE",
    "GROUPREF_LOC_IGNORE",
    "IN_LOC_IGNORE",
    "LITERAL_LOC_IGNORE",
    "NOT_LITERAL_LOC_IGNORE",
    "GROUPREF_UNI_IGNORE",
    "IN_UNI_IGNORE",
    "LITERAL_UNI_IGNORE",
    "NOT_LITERAL_UNI_IGNORE",
    "RANGE_UNI_IGNORE",
    "MIN_REPEAT",
    "MAX_REPEAT",
];

pub(crate) const ATCODE_NAMES: [&str; 12] = [
    "AT_BEGINNING",
    "AT_BEGINNING_LINE",
    "AT_BEGINNING_STRING",
    "AT_BOUNDARY",
    "AT_NON_BOUNDARY",
    "AT_END",
    "AT_END_LINE",
    "AT_END_STRING",
    "AT_LOC_BOUNDARY",
    "AT_LOC_NON_BOUNDARY",
    "AT_UNI_BOUNDARY",
    "AT_UNI_NON_BOUNDARY",
];

pub(crate) const CHCODE_NAMES: [&str; 18] = [
    "CATEGORY_DIGIT",
    "CATEGORY_NOT_DIGIT",
    "CATEGORY_SPACE",
    "CATEGORY_NOT_SPACE",
    "CATEGORY_WORD",
    "CATEGORY_NOT_WORD",
    "CATEGORY_LINEBREAK",
    "CATEGORY_NOT_LINEBREAK",
    "CATEGORY_LOC_WORD",
    "CATEGORY_LOC_NOT_WORD",
    "CATEGORY_UNI_DIGIT",
    "CATEGORY_UNI_NOT_DIGIT",
    "CATEGORY_UNI_SPACE",
    "CATEGORY_UNI_NOT_SPACE",
    "CATEGORY_UNI_WORD",
    "CATEGORY_UNI_NOT_WORD",
    "CATEGORY_UNI_LINEBREAK",
    "CATEGORY_UNI_NOT_LINEBREAK",
];

/// Opcode indices matching `ALL_OPCODE_NAMES`.
pub(crate) mod op {
    pub const FAILURE: usize = 0;
    pub const SUCCESS: usize = 1;
    pub const ANY: usize = 2;
    pub const ANY_ALL: usize = 3;
    pub const ASSERT: usize = 4;
    pub const ASSERT_NOT: usize = 5;
    pub const AT: usize = 6;
    pub const BRANCH: usize = 7;
    pub const CATEGORY: usize = 8;
    pub const CHARSET: usize = 9;
    pub const BIGCHARSET: usize = 10;
    pub const GROUPREF: usize = 11;
    pub const GROUPREF_EXISTS: usize = 12;
    pub const IN: usize = 13;
    pub const INFO: usize = 14;
    pub const JUMP: usize = 15;
    pub const LITERAL: usize = 16;
    pub const MARK: usize = 17;
    pub const MAX_UNTIL: usize = 18;
    pub const MIN_UNTIL: usize = 19;
    pub const NOT_LITERAL: usize = 20;
    pub const NEGATE: usize = 21;
    pub const RANGE: usize = 22;
    pub const REPEAT: usize = 23;
    pub const REPEAT_ONE: usize = 24;
    pub const SUBPATTERN: usize = 25;
    pub const MIN_REPEAT_ONE: usize = 26;
    pub const ATOMIC_GROUP: usize = 27;
    pub const POSSESSIVE_REPEAT: usize = 28;
    pub const POSSESSIVE_REPEAT_ONE: usize = 29;
    pub const GROUPREF_IGNORE: usize = 30;
    pub const IN_IGNORE: usize = 31;
    pub const LITERAL_IGNORE: usize = 32;
    pub const NOT_LITERAL_IGNORE: usize = 33;
    pub const GROUPREF_LOC_IGNORE: usize = 34;
    pub const IN_LOC_IGNORE: usize = 35;
    pub const LITERAL_LOC_IGNORE: usize = 36;
    pub const NOT_LITERAL_LOC_IGNORE: usize = 37;
    pub const GROUPREF_UNI_IGNORE: usize = 38;
    pub const IN_UNI_IGNORE: usize = 39;
    pub const LITERAL_UNI_IGNORE: usize = 40;
    pub const NOT_LITERAL_UNI_IGNORE: usize = 41;
    pub const RANGE_UNI_IGNORE: usize = 42;
    pub const MIN_REPEAT: usize = 43;
    pub const MAX_REPEAT: usize = 44;
}

/// At-code indices matching `ATCODE_NAMES`.
pub(crate) mod at {
    pub const BEGINNING: usize = 0;
    pub const BEGINNING_LINE: usize = 1;
    pub const BEGINNING_STRING: usize = 2;
    pub const BOUNDARY: usize = 3;
    pub const NON_BOUNDARY: usize = 4;
    pub const END: usize = 5;
    pub const END_LINE: usize = 6;
    pub const END_STRING: usize = 7;
    pub const LOC_BOUNDARY: usize = 8;
    pub const LOC_NON_BOUNDARY: usize = 9;
    pub const UNI_BOUNDARY: usize = 10;
    pub const UNI_NON_BOUNDARY: usize = 11;
}

/// Category-code indices matching `CHCODE_NAMES`.
pub(crate) mod ch {
    pub const DIGIT: usize = 0;
    pub const NOT_DIGIT: usize = 1;
    pub const SPACE: usize = 2;
    pub const NOT_SPACE: usize = 3;
    pub const WORD: usize = 4;
    pub const NOT_WORD: usize = 5;
    pub const LINEBREAK: usize = 6;
    pub const NOT_LINEBREAK: usize = 7;
    pub const LOC_WORD: usize = 8;
    pub const LOC_NOT_WORD: usize = 9;
    pub const UNI_DIGIT: usize = 10;
    pub const UNI_NOT_DIGIT: usize = 11;
    pub const UNI_SPACE: usize = 12;
    pub const UNI_NOT_SPACE: usize = 13;
    pub const UNI_WORD: usize = 14;
    pub const UNI_NOT_WORD: usize = 15;
    pub const UNI_LINEBREAK: usize = 16;
    pub const UNI_NOT_LINEBREAK: usize = 17;
}

/// Cached singleton `_NamedIntConstant` values and module handle for the
/// current interpreter so `re._parser` and `re._compiler` share exact object
/// identity (`op is LITERAL`, `av[1] is MAXREPEAT`, etc.).
pub(crate) struct ConstantsState {
    pub(crate) module: Rc<RefCell<PyModule>>,
    pub(crate) named_int_class: Value,
    pub(crate) error: Value,
    pub(crate) maxrepeat: Value,
    pub(crate) ops: Vec<Value>,
    pub(crate) ats: Vec<Value>,
    pub(crate) chs: Vec<Value>,
}

// Per-interpreter singleton cache for `re._constants`:
// (a) Why: `re._parser` and `re._compiler` must emit the exact `_NamedIntConstant`
//     objects created in `re._constants` (preserving `is` identity).
// (b) Reset on each `post_load_init` (including fresh interpreter or reload).
pyrust_core::gil_local! {
    static STATE: RefCell<Option<Rc<ConstantsState>>> = const { RefCell::new(None) };
}

pub(crate) fn state() -> Result<Rc<ConstantsState>> {
    STATE
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| PyError::runtime("re._constants: module state is not initialised".into()))
}

pub(crate) fn ensure_state(interp: &mut Interpreter) -> Result<Rc<ConstantsState>> {
    if let Some(st) = STATE.with(|slot| slot.borrow().clone()) {
        return Ok(st);
    }
    let _ = interp.load_module("re._constants")?;
    state()
}

/// Copy all non-dunder exports of `re._constants` onto `target` (matching
/// `from ._constants import *` in `re._parser` and `re._compiler`).
pub(crate) fn copy_star_exports(
    interp: &mut Interpreter,
    target: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let consts_mod = interp.load_module("re._constants")?;
    let pairs: Vec<(String, Value)> = match consts_mod.kind() {
        crate::value::ValueKind::PyModule(m) => {
            m.borrow().collect_bound_attrs(|k, _| !k.starts_with('_'))
        }
        _ => Vec::new(),
    };
    let mut dst = target.borrow_mut();
    for (k, v) in pairs {
        dst.insert_attr(k, v);
    }
    Ok(())
}

fn make_named_int(interp: &mut Interpreter, cls: &Value, value: i64, name: &str) -> Result<Value> {
    call(
        interp,
        cls.clone(),
        &[Value::int(value), Value::string(name)],
    )
}

fn build_dict(interp: &mut Interpreter, pairs: &[(&Value, &Value)]) -> Result<Value> {
    let dict = Value::dict(PyDict::default());
    for &(k, v) in pairs {
        interp.dict_set_value(&dict, k.clone(), v.clone())?;
    }
    Ok(dict)
}

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let re_mod = interp.load_module("re")?;
    let error = interp.get_attr(&re_mod, "error")?;
    let named_int_class = module
        .borrow()
        .get_attr_value("_NamedIntConstant")
        .ok_or_else(|| PyError::runtime("re._constants: missing _NamedIntConstant".into()))?;

    let maxrepeat = make_named_int(interp, &named_int_class, MAXREPEAT_INT, "MAXREPEAT")?;

    let mut ops = Vec::with_capacity(ALL_OPCODE_NAMES.len());
    for (i, &name) in ALL_OPCODE_NAMES.iter().enumerate() {
        ops.push(make_named_int(interp, &named_int_class, i as i64, name)?);
    }
    let mut ats = Vec::with_capacity(ATCODE_NAMES.len());
    for (i, &name) in ATCODE_NAMES.iter().enumerate() {
        ats.push(make_named_int(interp, &named_int_class, i as i64, name)?);
    }
    let mut chs = Vec::with_capacity(CHCODE_NAMES.len());
    for (i, &name) in CHCODE_NAMES.iter().enumerate() {
        chs.push(make_named_int(interp, &named_int_class, i as i64, name)?);
    }

    let op_ignore = build_dict(
        interp,
        &[
            (&ops[op::LITERAL], &ops[op::LITERAL_IGNORE]),
            (&ops[op::NOT_LITERAL], &ops[op::NOT_LITERAL_IGNORE]),
        ],
    )?;
    let op_locale_ignore = build_dict(
        interp,
        &[
            (&ops[op::LITERAL], &ops[op::LITERAL_LOC_IGNORE]),
            (&ops[op::NOT_LITERAL], &ops[op::NOT_LITERAL_LOC_IGNORE]),
        ],
    )?;
    let op_unicode_ignore = build_dict(
        interp,
        &[
            (&ops[op::LITERAL], &ops[op::LITERAL_UNI_IGNORE]),
            (&ops[op::NOT_LITERAL], &ops[op::NOT_LITERAL_UNI_IGNORE]),
        ],
    )?;
    let at_multiline = build_dict(
        interp,
        &[
            (&ats[at::BEGINNING], &ats[at::BEGINNING_LINE]),
            (&ats[at::END], &ats[at::END_LINE]),
        ],
    )?;
    let at_locale = build_dict(
        interp,
        &[
            (&ats[at::BOUNDARY], &ats[at::LOC_BOUNDARY]),
            (&ats[at::NON_BOUNDARY], &ats[at::LOC_NON_BOUNDARY]),
        ],
    )?;
    let at_unicode = build_dict(
        interp,
        &[
            (&ats[at::BOUNDARY], &ats[at::UNI_BOUNDARY]),
            (&ats[at::NON_BOUNDARY], &ats[at::UNI_NON_BOUNDARY]),
        ],
    )?;
    let ch_locale = build_dict(
        interp,
        &[
            (&chs[ch::DIGIT], &chs[ch::DIGIT]),
            (&chs[ch::NOT_DIGIT], &chs[ch::NOT_DIGIT]),
            (&chs[ch::SPACE], &chs[ch::SPACE]),
            (&chs[ch::NOT_SPACE], &chs[ch::NOT_SPACE]),
            (&chs[ch::WORD], &chs[ch::LOC_WORD]),
            (&chs[ch::NOT_WORD], &chs[ch::LOC_NOT_WORD]),
            (&chs[ch::LINEBREAK], &chs[ch::LINEBREAK]),
            (&chs[ch::NOT_LINEBREAK], &chs[ch::NOT_LINEBREAK]),
        ],
    )?;
    let ch_unicode = build_dict(
        interp,
        &[
            (&chs[ch::DIGIT], &chs[ch::UNI_DIGIT]),
            (&chs[ch::NOT_DIGIT], &chs[ch::UNI_NOT_DIGIT]),
            (&chs[ch::SPACE], &chs[ch::UNI_SPACE]),
            (&chs[ch::NOT_SPACE], &chs[ch::UNI_NOT_SPACE]),
            (&chs[ch::WORD], &chs[ch::UNI_WORD]),
            (&chs[ch::NOT_WORD], &chs[ch::UNI_NOT_WORD]),
            (&chs[ch::LINEBREAK], &chs[ch::UNI_LINEBREAK]),
            (&chs[ch::NOT_LINEBREAK], &chs[ch::UNI_NOT_LINEBREAK]),
        ],
    )?;

    // OPCODES omits MIN_REPEAT and MAX_REPEAT (last 2 entries).
    let opcodes_list = Value::list(ops[..ops.len() - 2].to_vec());
    let atcodes_list = Value::list(ats.clone());
    let chcodes_list = Value::list(chs.clone());

    {
        let mut m = module.borrow_mut();
        m.insert_attr("error".to_string(), error.clone());
        m.insert_attr("MAXREPEAT".to_string(), maxrepeat.clone());
        for (&name, val) in ALL_OPCODE_NAMES.iter().zip(ops.iter()) {
            m.insert_attr(name.to_string(), val.clone());
        }
        m.insert_attr("OPCODES".to_string(), opcodes_list);
        for (&name, val) in ATCODE_NAMES.iter().zip(ats.iter()) {
            m.insert_attr(name.to_string(), val.clone());
        }
        m.insert_attr("ATCODES".to_string(), atcodes_list);
        for (&name, val) in CHCODE_NAMES.iter().zip(chs.iter()) {
            m.insert_attr(name.to_string(), val.clone());
        }
        m.insert_attr("CHCODES".to_string(), chcodes_list);
        m.insert_attr("OP_IGNORE".to_string(), op_ignore);
        m.insert_attr("OP_LOCALE_IGNORE".to_string(), op_locale_ignore);
        m.insert_attr("OP_UNICODE_IGNORE".to_string(), op_unicode_ignore);
        m.insert_attr("AT_MULTILINE".to_string(), at_multiline);
        m.insert_attr("AT_LOCALE".to_string(), at_locale);
        m.insert_attr("AT_UNICODE".to_string(), at_unicode);
        m.insert_attr("CH_LOCALE".to_string(), ch_locale);
        m.insert_attr("CH_UNICODE".to_string(), ch_unicode);
    }

    STATE.with(|slot| {
        *slot.borrow_mut() = Some(Rc::new(ConstantsState {
            module: Rc::clone(module),
            named_int_class,
            error,
            maxrepeat,
            ops,
            ats,
            chs,
        }));
    });
    Ok(())
}

const SIG_NAMED_INT_NEW: Sig = Sig {
    qualname: "_NamedIntConstant.__new__",
    params: &["cls", "value", "name"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_NAMED_INT_SELF: Sig = Sig {
    qualname: "_NamedIntConstant.__repr__",
    params: &["self"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_NAMED_INT_FORMAT: Sig = Sig {
    qualname: "_NamedIntConstant.__format__",
    params: &["self", "format_spec"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

fn named_int_new(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NAMED_INT_NEW, args)?;
    let cls = b.take_or_none(0);
    let value = b.take_or_none(1);
    let name = b.take_or_none(2);
    let int_cls = builtin_type("int")?;
    let int_new = interp.get_attr(&int_cls, "__new__")?;
    let obj = call(interp, int_new, &[cls, value])?;
    interp.assign_attr(obj.clone(), "name", name)?;
    Ok(obj)
}

fn named_int_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NAMED_INT_SELF, args)?;
    let this = b.take_or_none(0);
    interp.get_attr(&this, "name")
}

fn named_int_format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_NAMED_INT_FORMAT, args)?;
    let this = b.take_or_none(0);
    let spec = b.take_or(1, || Value::string(""));
    if spec.as_str() == Some("") {
        return interp.get_attr(&this, "name");
    }
    let int_cls = builtin_type("int")?;
    let int_format = interp.get_attr(&int_cls, "__format__")?;
    call(interp, int_format, &[this, spec])
}

fn makecodes_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    for arg in args {
        if let Some(kw) = &arg.name {
            return Err(PyError::named(
                "TypeError",
                format!("_makecodes() got an unexpected keyword argument '{kw}'"),
            ));
        }
    }
    let st = ensure_state(interp)?;
    let mut items = Vec::with_capacity(args.len());
    let mut pairs = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
        let item = call(
            interp,
            st.named_int_class.clone(),
            &[Value::int(i as i64), arg.value.clone()],
        )?;
        let item_name = interp.get_attr(&item, "name")?;
        if let Some(s) = item_name.as_str() {
            pairs.push((s.to_string(), item.clone()));
        }
        items.push(item);
    }
    {
        let mut m = st.module.borrow_mut();
        for (k, v) in pairs {
            m.insert_attr(k, v);
        }
    }
    Ok(Value::list(items))
}

pyrust_module! {
    constants {
        "__doc__" => Value::string("Internal support module for sre"),
        "MAGIC" => Value::int(MAGIC),
        "MAXGROUPS" => Value::int(MAXGROUPS_INT),
        "SRE_FLAG_TEMPLATE" => Value::int(SRE_FLAG_TEMPLATE),
        "SRE_FLAG_IGNORECASE" => Value::int(SRE_FLAG_IGNORECASE),
        "SRE_FLAG_LOCALE" => Value::int(SRE_FLAG_LOCALE),
        "SRE_FLAG_MULTILINE" => Value::int(SRE_FLAG_MULTILINE),
        "SRE_FLAG_DOTALL" => Value::int(SRE_FLAG_DOTALL),
        "SRE_FLAG_UNICODE" => Value::int(SRE_FLAG_UNICODE),
        "SRE_FLAG_VERBOSE" => Value::int(SRE_FLAG_VERBOSE),
        "SRE_FLAG_DEBUG" => Value::int(SRE_FLAG_DEBUG),
        "SRE_FLAG_ASCII" => Value::int(SRE_FLAG_ASCII),
        "SRE_INFO_PREFIX" => Value::int(SRE_INFO_PREFIX),
        "SRE_INFO_LITERAL" => Value::int(SRE_INFO_LITERAL),
        "SRE_INFO_CHARSET" => Value::int(SRE_INFO_CHARSET),
    }

    fn _makecodes(args) -> Result<Value> {
        makecodes_fn(_interp, args)
    }

    class _NamedIntConstant("int") {
        constants {
            "__reduce__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            named_int_new(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            named_int_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            named_int_repr(_interp, args)
        }

        fn __format__(args) -> Result<Value> {
            named_int_format(_interp, args)
        }
    }
}
