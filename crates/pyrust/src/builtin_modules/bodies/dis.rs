// `dis` module — 100% native Rust port of CPython 3.12.3's `Lib/dis.py`
// (issues #3227, #3546); no Python source is injected.
//
// The public surface is the source's: the `opcode` re-exports
// (`from opcode import *` plus the private tables the source imports, as the
// same objects), `COMPILER_FLAG_NAMES`, `FORMAT_VALUE_CONVERTERS`,
// `MAKE_FUNCTION_FLAGS`, the opcode constants, `_all_opname` / `_all_opmap`
// / `deoptmap`, `UNKNOWN`, the `Positions` / `_Instruction` /
// `_ExceptionTableEntry` named tuples (built with `collections.namedtuple`),
// `Instruction` (with `_disassemble`), `Bytecode`, and every module function
// (`dis`, `distb`, `disassemble` / `disco`, `get_instructions`,
// `findlinestarts`, `findlabels`, `code_info`, `show_code`, `pretty_flags`,
// `main` and the private helpers), in the source's namespace and
// class-dictionary order with its docstrings.
//
// PyRust compiles Python to its own register bytecode, so its code objects
// have an empty `co_code` and keep the compiled `FnCode`.  Wherever the
// source would decode `co_code` (`disassemble`, `get_instructions`,
// `Bytecode`), such code objects are disassembled from their real PyRust
// instructions instead (`dis/fncode.rs`): PyRust opcode names, byte offsets
// of two bytes per instruction (the unit of PyRust's `co_lines()`,
// `co_positions()` and `f_lasti`), line starts from `findlinestarts()`, the
// `FnCode` exception table, and the nested functions and classes (which
// PyRust keeps out of `co_consts`) for `dis()`'s recursion.  Raw CPython
// bytecode strings (`dis(b'...')`, `findlabels(...)`, `_unpack_opargs(...)`,
// code objects whose `co_code` was replaced) go through the source's
// decoder (`dis/bytecode.rs`) on the CPython 3.12.3 opcode tables.
//
// Other deliberate differences: PyRust code objects have no
// `_varname_from_oparg` / `_co_code_adaptive`, so the source's lookups fall
// back to `co_varnames + co_cellvars + co_freevars` and `co_code`; a
// traceback frame whose rebuilt code object has no `FnCode` is resolved to
// the live function's `__code__` (`distb`, `Bytecode.from_traceback`); the
// opcode tables are read from the native `opcode` constants rather than the
// (mutable) module lists.
//
// Layout of `bodies/dis/`: `api` (the functions and methods), `listing`
// (instruction streams, `Instruction._disassemble`, the disassembly
// listings, `code_info`, `pretty_flags`), `bytecode` (CPython bytecode
// strings), `fncode` (PyRust instructions), `tables` (the opcode tables),
// `support` (interpreter plumbing and per-interpreter state), `docs`
// (CPython's docstrings), `tests` (Rust unit tests).
//
// Reference: <https://docs.python.org/3.12/library/dis.html>

#[path = "dis/api.rs"]
mod api;
#[path = "dis/bytecode.rs"]
mod bytecode;
#[path = "dis/docs.rs"]
mod docs;
#[path = "dis/fncode.rs"]
mod fncode;
#[path = "dis/listing.rs"]
mod listing;
#[path = "dis/support.rs"]
mod support;
#[path = "dis/tables.rs"]
mod tables;
#[cfg(test)]
#[path = "dis/tests.rs"]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, PyModule, Value};

/// `__all__` before `+ _opcodes_all`.
const ALL_HEAD: [&str; 11] = [
    "code_info",
    "dis",
    "disassemble",
    "distb",
    "disco",
    "findlinestarts",
    "findlabels",
    "show_code",
    "get_instructions",
    "Instruction",
    "Bytecode",
];

/// The private `opcode` names the source imports.
const OPCODE_PRIVATES: [&str; 7] = [
    "_cache_format",
    "_inline_cache_entries",
    "_nb_ops",
    "_intrinsic_1_descs",
    "_intrinsic_2_descs",
    "_specializations",
    "_specialized_instructions",
];

/// `COMPILER_FLAG_NAMES`.
const COMPILER_FLAG_NAMES: [(i64, &str); 10] = [
    (1, "OPTIMIZED"),
    (2, "NEWLOCALS"),
    (4, "VARARGS"),
    (8, "VARKEYWORDS"),
    (16, "NESTED"),
    (32, "GENERATOR"),
    (64, "NOFREE"),
    (128, "COROUTINE"),
    (256, "ITERABLE_COROUTINE"),
    (512, "ASYNC_GENERATOR"),
];

/// The module namespace after the import-system dunders, in CPython's
/// order (the `opcode` re-exports are spliced in after `io`).
const NAMESPACE_ORDER: &[&str] = &[
    "sys",
    "types",
    "collections",
    "io",
    "cmp_op",
    "hasarg",
    "hasconst",
    "hasname",
    "hasjrel",
    "hasjabs",
    "haslocal",
    "hascompare",
    "hasfree",
    "hasexc",
    "opname",
    "opmap",
    "HAVE_ARGUMENT",
    "EXTENDED_ARG",
    "stack_effect",
    "_cache_format",
    "_inline_cache_entries",
    "_nb_ops",
    "_intrinsic_1_descs",
    "_intrinsic_2_descs",
    "_specializations",
    "_specialized_instructions",
    "__all__",
    "_have_code",
    "FORMAT_VALUE",
    "FORMAT_VALUE_CONVERTERS",
    "MAKE_FUNCTION",
    "MAKE_FUNCTION_FLAGS",
    "LOAD_CONST",
    "RETURN_CONST",
    "LOAD_GLOBAL",
    "BINARY_OP",
    "JUMP_BACKWARD",
    "FOR_ITER",
    "SEND",
    "LOAD_ATTR",
    "LOAD_SUPER_ATTR",
    "CALL_INTRINSIC_1",
    "CALL_INTRINSIC_2",
    "CACHE",
    "_all_opname",
    "_all_opmap",
    "_empty_slot",
    "spec_op",
    "specialized",
    "deoptmap",
    "_try_compile",
    "dis",
    "distb",
    "COMPILER_FLAG_NAMES",
    "pretty_flags",
    "_Unknown",
    "UNKNOWN",
    "_get_code_object",
    "_deoptop",
    "_get_code_array",
    "code_info",
    "_format_code_info",
    "show_code",
    "Positions",
    "_Instruction",
    "_ExceptionTableEntry",
    "_OPNAME_WIDTH",
    "_OPARG_WIDTH",
    "Instruction",
    "get_instructions",
    "_get_const_value",
    "_get_const_info",
    "_get_name_info",
    "_parse_varint",
    "_parse_exception_table",
    "_is_backward_jump",
    "_get_instructions_bytes",
    "disassemble",
    "_disassemble_recursive",
    "_disassemble_bytes",
    "_disassemble_str",
    "disco",
    "_INT_BITS",
    "_INT_OVERFLOW",
    "_unpack_opargs",
    "findlabels",
    "findlinestarts",
    "_find_imports",
    "_find_store_names",
    "Bytecode",
    "main",
];

/// The class-dictionary order of each class.
const CLASS_ORDERS: &[(&str, &[&str])] = &[
    ("_Unknown", &["__module__", "__repr__", "__doc__"]),
    ("Instruction", &["__module__", "__doc__", "_disassemble"]),
    (
        "Bytecode",
        &[
            "__module__",
            "__doc__",
            "__init__",
            "__iter__",
            "__repr__",
            "from_traceback",
            "info",
            "dis",
        ],
    ),
];

/// The docstring of a native `dis` callable, by registry name.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

fn str_list(items: &[&str]) -> Value {
    Value::list(items.iter().map(Value::string).collect())
}

fn dict_of(entries: impl IntoIterator<Item = (PyKey, Value)>) -> Value {
    let mut dict = PyDict::default();
    for (key, value) in entries {
        dict.insert(key, value);
    }
    Value::dict(dict)
}

/// `COMPILER_FLAG_NAMES`.
fn compiler_flag_names() -> Value {
    dict_of(
        COMPILER_FLAG_NAMES
            .iter()
            .map(|&(flag, name)| (PyKey::Int(flag), Value::string(name))),
    )
}

/// `_all_opname`.
fn all_opname() -> Value {
    str_list(
        &tables::TABLES
            .all_opname
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )
}

/// `_all_opmap`: `dict(opmap)` plus the filled-in specialized instructions.
fn all_opmap() -> Value {
    let base = crate::builtin_modules::opcode::OPMAP
        .iter()
        .map(|&(name, code)| (PyKey::str_from(name), Value::int(i64::from(code))));
    let filled = tables::TABLES
        .filled
        .iter()
        .map(|&(slot, name)| (PyKey::str_from(name), Value::int(slot as i64)));
    dict_of(base.chain(filled))
}

/// `deoptmap`.
fn deoptmap() -> Value {
    dict_of(
        crate::builtin_modules::opcode::SPECIALIZATIONS
            .iter()
            .flat_map(|&(base, family)| {
                family
                    .iter()
                    .map(move |&name| (PyKey::str_from(name), Value::string(base)))
            }),
    )
}

/// The loop variables the fill loop leaves behind (`spec_op`, `specialized`).
fn last_filled() -> (Value, Value) {
    tables::TABLES.filled.last().map_or_else(
        || (Value::none(), Value::none()),
        |&(slot, name)| (Value::int(slot as i64), Value::string(name)),
    )
}

/// Move `order`'s names, in that order, behind every other entry.
fn reorder<S: std::hash::BuildHasher>(
    attrs: &mut indexmap::IndexMap<String, Value, S>,
    order: &[&str],
) {
    for name in order {
        if let Some(value) = attrs.shift_remove(*name) {
            attrs.insert((*name).to_string(), value);
        }
    }
}

fn module_value(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<Value> {
    module
        .borrow()
        .get_attr_value(name)
        .ok_or_else(|| PyError::runtime(format!("dis: {name} is missing")))
}

/// `collections.namedtuple(typename, field_names, defaults=..., module='dis')`.
fn namedtuple(
    interp: &mut Interpreter,
    factory: &Value,
    typename: &str,
    fields: Value,
    defaults: Option<Value>,
) -> Result<Value> {
    let mut kw = Vec::new();
    if let Some(defaults) = defaults {
        kw.push(("defaults", defaults));
    }
    kw.push(("module", Value::string("dis")));
    support::call_kw(
        interp,
        factory.clone(),
        &[Value::string(typename), fields],
        &kw,
    )
}

/// Bind what `Lib/dis.py` gets from its imports and module-level
/// statements: `sys` / `types` / `collections` / `io`, the `opcode`
/// re-exports, `_have_code`, `FORMAT_VALUE_CONVERTERS`, the named tuples and
/// their field docs, `Instruction`'s base, `UNKNOWN`, `disco`, and CPython's
/// namespace and class-dictionary order.
pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    // import sys, types, collections, io
    let sys = interp.load_module("sys")?;
    let types = interp.load_module("types")?;
    let collections = interp.load_module("collections")?;
    let io = interp.load_module("io")?;

    // from opcode import *; from opcode import (__all__ as _opcodes_all, ...)
    let opcode = interp.load_module("opcode")?;
    let opcodes_all = interp.get_attr(&opcode, "__all__")?;
    let opcodes_all = interp.collect_iterable(&opcodes_all)?;
    let mut reexports: Vec<(String, Value)> = Vec::new();
    for name in &opcodes_all {
        let Some(name) = support::text_of(name) else {
            continue;
        };
        let value = interp.get_attr(&opcode, &name)?;
        reexports.push((name, value));
    }
    for name in OPCODE_PRIVATES {
        let value = interp.get_attr(&opcode, name)?;
        reexports.push((name.to_string(), value));
    }
    let mut all: Vec<Value> = ALL_HEAD.iter().map(Value::string).collect();
    all.extend(opcodes_all);

    // _have_code = (types.MethodType, types.FunctionType, types.CodeType,
    //               classmethod, staticmethod, type)
    let mut have_code = Vec::new();
    for name in ["MethodType", "FunctionType", "CodeType"] {
        have_code.push(interp.get_attr(&types, name)?);
    }
    for name in ["classmethod", "staticmethod", "type"] {
        have_code.push(support::builtin(interp, name)?);
    }

    // FORMAT_VALUE_CONVERTERS = ((None, ''), (str, 'str'), (repr, 'repr'), (ascii, 'ascii'))
    let mut converters = vec![Value::tuple(vec![Value::none(), Value::string("")])];
    for name in &tables::FORMAT_VALUE_CONVERTER_NAMES[1..] {
        let func = support::builtin(interp, name)?;
        converters.push(Value::tuple(vec![func, Value::string(*name)]));
    }

    // Positions / _Instruction / _ExceptionTableEntry
    let factory = interp.get_attr(&collections, "namedtuple")?;
    let positions = namedtuple(
        interp,
        &factory,
        "Positions",
        str_list(&["lineno", "end_lineno", "col_offset", "end_col_offset"]),
        Some(Value::list(vec![Value::none(); 4])),
    )?;
    let instruction_base = namedtuple(
        interp,
        &factory,
        "_Instruction",
        str_list(&[
            "opname",
            "opcode",
            "arg",
            "argval",
            "argrepr",
            "offset",
            "starts_line",
            "is_jump_target",
            "positions",
        ]),
        Some(Value::list(vec![Value::none()])),
    )?;
    for (field, doc) in docs::INSTRUCTION_FIELD_DOCS {
        let descriptor = interp.get_attr(&instruction_base, field)?;
        interp.assign_attr(descriptor, "__doc__", Value::string(doc))?;
    }
    let exception_entry = namedtuple(
        interp,
        &factory,
        "_ExceptionTableEntry",
        Value::string("start end target depth lasti"),
        None,
    )?;

    // class Instruction(_Instruction)
    let instruction = support::class_value(&module_value(module, "Instruction")?, "Instruction")?;
    crate::builtin_modules::macros::link_class_bases(
        &instruction,
        vec![support::class_value(&instruction_base, "_Instruction")?],
    );

    // UNKNOWN = _Unknown()
    let unknown_class = module_value(module, "_Unknown")?;
    let unknown = support::call(interp, unknown_class, &[])?;

    for (name, order) in CLASS_ORDERS {
        let class = support::class_value(&module_value(module, name)?, name)?;
        let mut class = class.borrow_mut();
        reorder(&mut class.attrs, order);
        class.bump_mutation_version();
    }

    let disassemble = module_value(module, "disassemble")?;
    {
        let mut m = module.borrow_mut();
        for (name, value) in [
            ("sys", sys),
            ("types", types),
            ("collections", collections),
            ("io", io),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        for (name, value) in reexports {
            m.insert_attr(name, value);
        }
        for (name, value) in [
            ("__all__", Value::list(all)),
            ("_have_code", Value::tuple(have_code)),
            ("FORMAT_VALUE_CONVERTERS", Value::tuple(converters)),
            ("UNKNOWN", unknown.clone()),
            ("Positions", positions.clone()),
            ("_Instruction", instruction_base),
            ("_ExceptionTableEntry", exception_entry.clone()),
            ("disco", disassemble),
        ] {
            m.insert_attr(name.to_string(), value);
        }
        reorder(&mut m.attrs, NAMESPACE_ORDER);
    }

    support::install_state(support::Generation {
        module: Rc::clone(module),
        instruction,
        positions: support::class_value(&positions, "Positions")?,
        exception_entry: support::class_value(&exception_entry, "_ExceptionTableEntry")?,
        unknown,
    });
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "FORMAT_VALUE" => Value::int(tables::FORMAT_VALUE),
        "MAKE_FUNCTION" => Value::int(tables::MAKE_FUNCTION),
        "MAKE_FUNCTION_FLAGS" => Value::tuple(
            tables::MAKE_FUNCTION_FLAGS.iter().map(Value::string).collect()
        ),
        "LOAD_CONST" => Value::int(tables::LOAD_CONST),
        "RETURN_CONST" => Value::int(tables::RETURN_CONST),
        "LOAD_GLOBAL" => Value::int(tables::LOAD_GLOBAL),
        "BINARY_OP" => Value::int(tables::BINARY_OP),
        "JUMP_BACKWARD" => Value::int(tables::JUMP_BACKWARD),
        "FOR_ITER" => Value::int(tables::FOR_ITER),
        "SEND" => Value::int(tables::SEND),
        "LOAD_ATTR" => Value::int(tables::LOAD_ATTR),
        "LOAD_SUPER_ATTR" => Value::int(tables::LOAD_SUPER_ATTR),
        "CALL_INTRINSIC_1" => Value::int(tables::CALL_INTRINSIC_1),
        "CALL_INTRINSIC_2" => Value::int(tables::CALL_INTRINSIC_2),
        "CACHE" => Value::int(tables::CACHE),
        "_all_opname" => all_opname(),
        "_all_opmap" => all_opmap(),
        "_empty_slot" => Value::list(
            tables::TABLES.empty_slot.iter().map(|&slot| Value::int(slot as i64)).collect()
        ),
        "spec_op" => last_filled().0,
        "specialized" => last_filled().1,
        "deoptmap" => deoptmap(),
        "COMPILER_FLAG_NAMES" => compiler_flag_names(),
        "_OPNAME_WIDTH" => Value::int(listing::OPNAME_WIDTH),
        "_OPARG_WIDTH" => Value::int(listing::OPARG_WIDTH),
        "_INT_BITS" => Value::int(bytecode::INT_BITS),
        "_INT_OVERFLOW" => Value::int(bytecode::INT_OVERFLOW),
    }

    fn _try_compile(args) -> Result<Value> {
        api::try_compile_entry(_interp, args)
    }

    fn dis(args) -> Result<Value> {
        api::dis_entry(_interp, args)
    }

    fn distb(args) -> Result<Value> {
        api::distb_entry(_interp, args)
    }

    fn pretty_flags(args) -> Result<Value> {
        api::pretty_flags_entry(_interp, args)
    }

    fn _get_code_object(args) -> Result<Value> {
        api::get_code_object_entry(_interp, args)
    }

    fn _deoptop(args) -> Result<Value> {
        api::deoptop_entry(_interp, args)
    }

    fn _get_code_array(args) -> Result<Value> {
        api::get_code_array_entry(_interp, args)
    }

    fn code_info(args) -> Result<Value> {
        api::code_info_entry(_interp, args)
    }

    fn _format_code_info(args) -> Result<Value> {
        api::format_code_info_entry(_interp, args)
    }

    fn show_code(args) -> Result<Value> {
        api::show_code_entry(_interp, args)
    }

    fn get_instructions(args) -> Result<Value> {
        api::get_instructions_entry(_interp, args)
    }

    fn _get_const_value(args) -> Result<Value> {
        api::get_const_value_entry(_interp, args)
    }

    fn _get_const_info(args) -> Result<Value> {
        api::get_const_info_entry(_interp, args)
    }

    fn _get_name_info(args) -> Result<Value> {
        api::get_name_info_entry(_interp, args)
    }

    fn _parse_varint(args) -> Result<Value> {
        api::parse_varint_entry(_interp, args)
    }

    fn _parse_exception_table(args) -> Result<Value> {
        api::parse_exception_table_entry(_interp, args)
    }

    fn _is_backward_jump(args) -> Result<Value> {
        api::is_backward_jump_entry(_interp, args)
    }

    fn _get_instructions_bytes(args) -> Result<Value> {
        api::get_instructions_bytes_entry(_interp, args)
    }

    fn disassemble(args) -> Result<Value> {
        api::disassemble_entry(_interp, args)
    }

    fn _disassemble_recursive(args) -> Result<Value> {
        api::disassemble_recursive_entry(_interp, args)
    }

    fn _disassemble_bytes(args) -> Result<Value> {
        api::disassemble_bytes_entry(_interp, args)
    }

    fn _disassemble_str(args) -> Result<Value> {
        api::disassemble_str_entry(_interp, args)
    }

    fn _unpack_opargs(args) -> Result<Value> {
        api::unpack_opargs_entry(_interp, args)
    }

    fn findlabels(args) -> Result<Value> {
        api::findlabels_entry(_interp, args)
    }

    fn findlinestarts(args) -> Result<Value> {
        api::findlinestarts_entry(_interp, args)
    }

    fn _find_imports(args) -> Result<Value> {
        api::find_imports_entry(_interp, args)
    }

    fn _find_store_names(args) -> Result<Value> {
        api::find_store_names_entry(_interp, args)
    }

    fn main(args) -> Result<Value> {
        api::main_entry(_interp, args)
    }

    class _Unknown {
        constants {
            "__doc__" => Value::none(),
        }

        fn __repr__(args) -> Result<Value> {
            api::unknown_repr(_interp, args)
        }
    }

    class Instruction {
        constants {
            "__doc__" => Value::string(docs::INSTRUCTION_DOC),
        }

        fn _disassemble(args) -> Result<Value> {
            api::instruction_disassemble(_interp, args)
        }
    }

    class Bytecode {
        constants {
            "__doc__" => Value::string(docs::BYTECODE_DOC),
        }

        fn __init__(args) -> Result<Value> {
            api::bytecode_init(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            api::bytecode_iter(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            api::bytecode_repr(_interp, args)
        }

        #[classmethod]
        fn from_traceback(args) -> Result<Value> {
            api::bytecode_from_traceback(_interp, args)
        }

        fn info(args) -> Result<Value> {
            api::bytecode_info(_interp, args)
        }

        fn dis(args) -> Result<Value> {
            api::bytecode_dis(_interp, args)
        }
    }
}
