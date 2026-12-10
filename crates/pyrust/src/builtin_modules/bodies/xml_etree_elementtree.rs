// `xml.etree.ElementTree` module — 100% native-Rust implementation of
// CPython 3.12.3's `Lib/xml/etree/ElementTree.py` + `_elementtree` (issue #3669).
//
// Provides `Element`, `SubElement`, `Comment`, `ProcessingInstruction`/`PI`,
// `QName`, `ElementTree`, `TreeBuilder`, `XMLParser`, `XMLPullParser`,
// `C14NWriterTarget`, `ParseError`, XML 1.0 streaming parser and XML/HTML/text
// serializer, `XML`/`XMLID`/`fromstring`/`fromstringlist`, `tostring`/
// `tostringlist`, `parse`/`iterparse`, `dump`, `indent`, `canonicalize`,
// `register_namespace`, `_namespace_map`, `iselement`, `HTML_EMPTY`, `VERSION`,
// and `ElementPath`.
//
// Reference: <https://docs.python.org/3/library/xml.etree.elementtree.html>

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyValue, PyValueRef};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, class_is_subclass_of, lookup_exc_class,
    render_value_repr, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, PyModule, Value, ValueKind};

#[path = "xml_etree_elementtree/c14n.rs"]
mod c14n;
#[path = "xml_etree_elementtree/element.rs"]
mod element;
#[path = "xml_etree_elementtree/parser.rs"]
mod parser;
#[path = "xml_etree_elementtree/serialize.rs"]
mod serialize;

type ClassRc = Rc<RefCell<PyClass>>;

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
const ITER_PARSE_CLASS_NAME: &str = "IterParseIterator";

const MODULE_DOC: &str = "\
Lightweight XML support for Python.

 XML is an inherently hierarchical data format, and the most natural way to
 represent it is with a tree.  This module has two classes for this purpose:

    1. ElementTree represents the whole XML document as a tree and

    2. Element represents a single node in this tree.

 Interactions with the whole document (reading and writing to/from files) are
 usually done on the ElementTree level.  Interactions with a single XML element
 and its sub-elements are done on the Element level.
";

const ELEMENT_TREE_DOC: &str = "\
An XML element hierarchy.

    This class also provides support for serialization to and from
    standard XML.
";

const QNAME_DOC: &str = "\
Qualified name wrapper.

    This class can be used to wrap a QName attribute value in order to get
    proper namespace handling on output.
";

const C14N_DOC: &str = "\
Canonicalization writer target for the XMLParser.

    Serialises parse events to XML C14N 2.0.
";

const ALL_NAMES: &[&str] = &[
    "Comment",
    "dump",
    "Element",
    "ElementTree",
    "fromstring",
    "fromstringlist",
    "indent",
    "iselement",
    "iterparse",
    "parse",
    "ParseError",
    "PI",
    "ProcessingInstruction",
    "QName",
    "SubElement",
    "tostring",
    "tostringlist",
    "TreeBuilder",
    "VERSION",
    "XML",
    "XMLID",
    "XMLParser",
    "XMLPullParser",
    "register_namespace",
    "canonicalize",
    "C14NWriterTarget",
];

// ── Per-interpreter module state ─────────────────────────────────────────────

struct ModuleState {
    parse_error_class: ClassRc,
    element_class: ClassRc,
    qname_class: ClassRc,
    element_tree_class: ClassRc,
    tree_builder_class: ClassRc,
    xml_parser_class: ClassRc,
    xml_pull_parser_class: ClassRc,
    iter_parse_iterator_class: ClassRc,
    c14n_writer_target_class: ClassRc,
    comment_fn: Value,
    pi_fn: Value,
    namespace_map: Value,
}

// Thread-local justification:
// (a) Why `gil_local!`: native module functions and methods need access to the
//     module's class objects, factory identities (`Comment`, `ProcessingInstruction`),
//     and the mutable per-interpreter `_namespace_map` dict (`!Send` `Rc` handles).
// (b) Multi-interpreter / multi-threaded impact: `gil_local!` isolates each
//     interpreter and thread so namespace registrations and classes never leak
//     across interpreters.
pyrust_core::gil_local! {
    static STATE: RefCell<Option<ModuleState>> = const { RefCell::new(None) };
}

fn with_module_state<R>(f: impl FnOnce(&ModuleState) -> R) -> Result<R> {
    STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(f)
            .ok_or_else(|| PyError::runtime("xml.etree.ElementTree is not initialised".into()))
    })
}

fn parse_error_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.parse_error_class))
}

fn element_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.element_class))
}

fn qname_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.qname_class))
}

fn element_tree_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.element_tree_class))
}

fn tree_builder_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.tree_builder_class))
}

fn xml_parser_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.xml_parser_class))
}

fn xml_pull_parser_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.xml_pull_parser_class))
}

fn iter_parse_iterator_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.iter_parse_iterator_class))
}

fn c14n_writer_target_class() -> Result<ClassRc> {
    with_module_state(|st| Rc::clone(&st.c14n_writer_target_class))
}

fn comment_fn() -> Result<Value> {
    with_module_state(|st| st.comment_fn.clone())
}

fn pi_fn() -> Result<Value> {
    with_module_state(|st| st.pi_fn.clone())
}

fn namespace_map_dict() -> Result<Value> {
    with_module_state(|st| st.namespace_map.clone())
}

// ── Shared helpers ───────────────────────────────────────────────────────────

fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

fn type_name(value: &Value) -> String {
    value_type_name_str(value).into_owned()
}

fn class_of(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyInstance(inst) => Some(Rc::clone(&inst.borrow().class)),
        _ => None,
    }
}

fn is_instance_of_class(value: &Value, expected: &ClassRc) -> bool {
    match value.kind() {
        ValueKind::PyInstance(inst) => class_is_subclass_of(&inst.borrow().class, expected),
        _ => false,
    }
}

fn is_element_instance(value: &Value) -> bool {
    element_class()
        .map(|cls| is_instance_of_class(value, &cls))
        .unwrap_or(false)
}

fn is_qname_instance(value: &Value) -> bool {
    qname_class()
        .map(|cls| is_instance_of_class(value, &cls))
        .unwrap_or(false)
}

fn is_element_tree_instance(value: &Value) -> bool {
    element_tree_class()
        .map(|cls| is_instance_of_class(value, &cls))
        .unwrap_or(false)
}

fn ensure_dict_subclass(value: &Value, arg_name: &str) -> Result<()> {
    if value.is_dict() {
        return Ok(());
    }
    if let Some(backing) = builtin_data_backing(value)
        && backing.is_dict()
    {
        return Ok(());
    }
    Err(type_error(format!(
        "{arg_name} must be dict, not {}",
        type_name(value)
    )))
}

fn str_text(value: &Value) -> Option<Cow<'_, str>> {
    if let Some(text) = value.as_str() {
        return Some(Cow::Borrowed(text));
    }
    let backing = builtin_data_backing(value)?;
    backing.as_str().map(|text| Cow::Owned(text.to_owned()))
}

fn is_str_instance(value: &Value) -> bool {
    str_text(value).is_some()
}

fn call(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn call_kw(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(&str, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    for (k, v) in kw {
        expanded.push(ExpandedCallArg {
            name: Some((*k).to_string()),
            value: v.clone(),
        });
    }
    interp.call_function_expanded(callee, &expanded)
}

fn call_method(
    interp: &mut Interpreter,
    target: &Value,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    let callee = interp.get_attr(target, name)?;
    call(interp, callee, args)
}

fn truthy(interp: &mut Interpreter, value: &Value) -> Result<bool> {
    if let Some(text) = value.as_str() {
        return Ok(!text.is_empty());
    }
    if value.is_none() {
        return Ok(false);
    }
    interp.truthy_value(value)
}

fn py_eq(interp: &mut Interpreter, a: &Value, b: &Value) -> Result<bool> {
    if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        return Ok(x == y);
    }
    let result = interp.eval_binary(a.clone(), BinaryOp::Eq, b.clone())?;
    truthy(interp, &result)
}

fn value_str(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let Some(text) = value.as_str() {
        return Ok(text.to_string());
    }
    interp.render_value_as_str(value)
}

fn render_repr(interp: &mut Interpreter, value: &Value) -> Result<String> {
    render_value_repr(interp, value)
}

fn next_item(interp: &mut Interpreter, iterator: &Value) -> Result<Option<Value>> {
    interp.try_call_next(iterator)
}

fn error_is(err: &PyError, name: &str) -> bool {
    use crate::interpreter::class_is_builtin_exception_subclass as is_subclass;
    match err.kind() {
        pyrust_core::PyErrorKind::Named(class, _) => class.as_ref() == name,
        pyrust_core::PyErrorKind::Class(class, _) => is_subclass(class, name),
        pyrust_core::PyErrorKind::Raised(exc) => match exc.kind() {
            ValueKind::PyInstance(inst) => is_subclass(&inst.borrow().class, name),
            ValueKind::PyClass(class) => is_subclass(class, name),
            _ => false,
        },
        _ => false,
    }
}

fn warn_category(
    interp: &mut Interpreter,
    message: &str,
    category_name: &str,
    stacklevel: i64,
) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let category = lookup_exc_class(category_name)
        .map(Value::py_class)
        .unwrap_or_else(Value::none);
    call(
        interp,
        warn_fn,
        &[Value::string(message), category, Value::int(stacklevel)],
    )?;
    Ok(())
}

fn make_parse_error(
    interp: &mut Interpreter,
    message: &str,
    code: i64,
    line: usize,
    col: usize,
) -> PyError {
    let full_msg = format!("{message}: line {line}, column {col}");
    if let Ok(cls) = parse_error_class()
        && let Ok(inst) = call(interp, Value::py_class(cls), &[Value::string(&full_msg)])
    {
        let _ = interp.assign_attr(inst.clone(), "code", Value::int(code));
        let _ = interp.assign_attr(
            inst.clone(),
            "position",
            Value::tuple(vec![Value::int(line as i64), Value::int(col as i64)]),
        );
        return PyError::raised(inst);
    }
    PyError::named("ParseError", full_msg)
}

fn make_slice_indices(
    interp: &mut Interpreter,
    key: &Value,
    len: usize,
) -> Result<Option<(i64, i64, i64, usize)>> {
    let Some((lo, hi, st)) = pyrust_builtins::slice::slice_fields(key) else {
        return Ok(None);
    };
    let mut resolve = |bound: Value| -> Result<Value> {
        if bound.is_none() || bound.as_int().is_some() || matches!(bound.kind(), ValueKind::Bool(_))
        {
            return Ok(bound);
        }
        interp.try_value_to_index(&bound)?.ok_or_else(|| {
            type_error("slice indices must be integers or None or have an __index__ method")
        })
    };
    let (lo, hi, st) = (resolve(lo)?, resolve(hi)?, resolve(st)?);
    let (start, stop, step) = pyrust_builtins::slice::compute_indices(len as i64, &lo, &hi, &st)?;
    let count = if step < 0 {
        if stop < start {
            ((start - stop - 1) / -step + 1) as usize
        } else {
            0
        }
    } else if start < stop {
        ((stop - start - 1) / step + 1) as usize
    } else {
        0
    };
    Ok(Some((start, stop, step, count)))
}

// ── Argument binding ─────────────────────────────────────────────────────────

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn format_names(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{n}'")).collect();
    match quoted.len() {
        0 => String::new(),
        1 => quoted[0].clone(),
        2 => format!("{} and {}", quoted[0], quoted[1]),
        n => format!("{}, and {}", quoted[..n - 1].join(", "), quoted[n - 1]),
    }
}

fn bind<const N: usize>(
    qualname: &str,
    params: [&str; N],
    defaults: usize,
    args: &[ExpandedCallArg],
) -> Result<[Option<Value>; N]> {
    let mut slots: [Option<Value>; N] = std::array::from_fn(|_| None);
    let mut positional = 0;
    for arg in args {
        if arg.name.is_none() {
            if positional < N {
                slots[positional] = Some(arg.value.clone());
            }
            positional += 1;
        }
    }
    for arg in args {
        let Some(name) = &arg.name else {
            continue;
        };
        match params.iter().position(|param| param == name) {
            Some(i) if slots[i].is_some() => {
                return Err(type_error(format!(
                    "{qualname}() got multiple values for argument '{name}'"
                )));
            }
            Some(i) => slots[i] = Some(arg.value.clone()),
            None => {
                return Err(type_error(format!(
                    "{qualname}() got an unexpected keyword argument '{name}'"
                )));
            }
        }
    }
    if positional > N {
        let (takes, pl) = if defaults > 0 {
            (format!("from {} to {N}", N - defaults), "s")
        } else {
            (N.to_string(), plural(N))
        };
        return Err(type_error(format!(
            "{qualname}() takes {takes} positional argument{pl} but {positional} {} given",
            if positional == 1 { "was" } else { "were" }
        )));
    }
    let missing: Vec<&str> = (0..N - defaults)
        .filter(|&i| slots[i].is_none())
        .map(|i| params[i])
        .collect();
    if !missing.is_empty() {
        return Err(type_error(format!(
            "{qualname}() missing {} required positional argument{}: {}",
            missing.len(),
            plural(missing.len()),
            format_names(&missing)
        )));
    }
    Ok(slots)
}

fn required(slot: Option<Value>) -> Value {
    slot.unwrap_or_else(Value::none)
}

// ── Python-function wrapper for `Comment`, `ProcessingInstruction`, `register_namespace` ──

#[derive(Clone, Copy)]
enum NativePyFuncKind {
    Comment,
    ProcessingInstruction,
    RegisterNamespace,
}

impl NativePyFuncKind {
    fn name(self) -> &'static str {
        match self {
            Self::Comment => "Comment",
            Self::ProcessingInstruction => "ProcessingInstruction",
            Self::RegisterNamespace => "register_namespace",
        }
    }

    fn doc(self) -> &'static str {
        match self {
            Self::Comment => "Comment element factory.",
            Self::ProcessingInstruction => "Processing Instruction element factory.",
            Self::RegisterNamespace => "Register a namespace prefix.",
        }
    }
}

struct NativePyFuncState(NativePyFuncKind);

fn make_py_func(
    interp: &mut Interpreter,
    func_cls: &ClassRc,
    kind: NativePyFuncKind,
) -> Result<Value> {
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(func_cls),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, NativePyFuncState(kind))?;
    interp.assign_attr(inst.clone(), "__name__", Value::string(kind.name()))?;
    interp.assign_attr(inst.clone(), "__qualname__", Value::string(kind.name()))?;
    interp.assign_attr(
        inst.clone(),
        "__module__",
        Value::string("xml.etree.ElementTree"),
    )?;
    interp.assign_attr(inst.clone(), "__doc__", Value::string(kind.doc()))?;
    Ok(inst)
}

fn py_func_call(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let Some((this, rest)) = args.split_first() else {
        return Err(type_error("function call missing self"));
    };
    let kind = with_native_state(&this.value, "function", |st: &NativePyFuncState| Ok(st.0))?;
    match kind {
        NativePyFuncKind::Comment => element::comment_factory(interp, rest),
        NativePyFuncKind::ProcessingInstruction => element::pi_factory(interp, rest),
        NativePyFuncKind::RegisterNamespace => serialize::register_namespace(interp, rest),
    }
}

fn py_func_repr(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(this) = args.first() else {
        return Err(type_error(
            "__repr__() missing 1 required positional argument",
        ));
    };
    let name = with_native_state(&this.value, "function", |st: &NativePyFuncState| {
        Ok(st.0.name())
    })
    .unwrap_or("function");
    let addr = this.value.value_id().unwrap_or(0);
    Ok(Value::string(format!("<function {name} at {addr:#x}>")))
}

fn py_func_identity(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(this) = args.first() else {
        return Err(type_error("missing self argument"));
    };
    Ok(this.value.clone())
}

fn py_func_reduce(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(this) = args.first() else {
        return Err(type_error(
            "__reduce__() missing 1 required positional argument",
        ));
    };
    let name = with_native_state(&this.value, "function", |st: &NativePyFuncState| {
        Ok(st.0.name())
    })?;
    Ok(Value::string(name))
}

// ── Module wiring ────────────────────────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ep_mod = interp.load_module("xml.etree.ElementPath")?;

    let ns_map = Value::dict(PyDict::default());
    for &(uri, prefix) in serialize::DEFAULT_NAMESPACES {
        interp.dict_set_value(&ns_map, Value::string(uri), Value::string(prefix))?;
    }

    let (
        parse_error_class,
        element_class,
        qname_class,
        element_tree_class,
        tree_builder_class,
        xml_parser_class,
        xml_pull_parser_class,
        iter_parse_iterator_class,
        c14n_writer_target_class,
        function_class,
        xml_fn_val,
    ) = {
        let mut m = module.borrow_mut();
        let class_of_attr = |val: Option<Value>, name: &str| match val.as_ref().map(Value::kind) {
            Some(ValueKind::PyClass(c)) => Ok(Rc::clone(c)),
            _ => Err(PyError::runtime(format!(
                "xml.etree.ElementTree: missing class {name}"
            ))),
        };
        let fn_of_attr = |val: Option<Value>, name: &str| {
            val.ok_or_else(|| {
                PyError::runtime(format!("xml.etree.ElementTree: missing function {name}"))
            })
        };

        let pe = class_of_attr(m.attrs.get("ParseError").cloned(), "ParseError")?;
        let el = class_of_attr(m.attrs.get("Element").cloned(), "Element")?;
        let qn = class_of_attr(m.attrs.get("QName").cloned(), "QName")?;
        let et = class_of_attr(m.attrs.get("ElementTree").cloned(), "ElementTree")?;
        let tb = class_of_attr(m.attrs.get("TreeBuilder").cloned(), "TreeBuilder")?;
        let xp = class_of_attr(m.attrs.get("XMLParser").cloned(), "XMLParser")?;
        let xpp = class_of_attr(m.attrs.get("XMLPullParser").cloned(), "XMLPullParser")?;
        let ipi = class_of_attr(
            m.attrs.shift_remove(ITER_PARSE_CLASS_NAME),
            ITER_PARSE_CLASS_NAME,
        )?;
        let c14n = class_of_attr(m.attrs.get("C14NWriterTarget").cloned(), "C14NWriterTarget")?;
        let func = class_of_attr(m.attrs.shift_remove("function"), "function")?;
        let xml = fn_of_attr(m.attrs.get("XML").cloned(), "XML")?;

        (pe, el, qn, et, tb, xp, xpp, ipi, c14n, func, xml)
    };

    {
        type Getter = pyrust_builtins::native_field_descriptor::NativeFieldGetterFn;
        type Setter = pyrust_builtins::native_field_descriptor::NativeFieldSetterFn;
        let field_specs: &[(&'static str, Option<&'static str>, Getter, Setter)] = &[
            (
                "tag",
                Some("A string identifying what kind of data this element represents"),
                element::get_tag,
                element::set_tag,
            ),
            (
                "attrib",
                Some("A dictionary containing the element's attributes"),
                element::get_attrib,
                element::set_attrib,
            ),
            (
                "text",
                Some("A string of text directly after the start tag, or None"),
                element::get_text,
                element::set_text,
            ),
            (
                "tail",
                Some("A string of text directly after the end tag, or None"),
                element::get_tail,
                element::set_tail,
            ),
        ];
        let descriptors: Vec<(&'static str, Value)> = field_specs
            .iter()
            .map(|&(field, doc, getter, setter)| {
                let desc = pyrust_builtins::native_field_descriptor::custom_native_field_descriptor(
                    pyrust_builtins::native_field_descriptor::NativeFieldKind::Getset,
                    field,
                    "xml.etree.ElementTree.Element",
                    &element_class,
                    doc,
                    getter,
                    Some(setter),
                );
                (field, desc)
            })
            .collect();
        let mut cls = element_class.borrow_mut();
        cls.slots = Some(indexmap::IndexSet::new());
        cls.error_name = Some("xml.etree.ElementTree.Element");
        for (field, desc) in descriptors {
            cls.attrs.insert(field.to_string(), desc);
        }
        cls.bump_mutation_version();
    }

    {
        let mut cls = function_class.borrow_mut();
        cls.attrs
            .insert("__module__".to_string(), Value::string("builtins"));
        cls.bump_mutation_version();
    }

    let comment_fn_val = make_py_func(interp, &function_class, NativePyFuncKind::Comment)?;
    let pi_fn_val = make_py_func(
        interp,
        &function_class,
        NativePyFuncKind::ProcessingInstruction,
    )?;
    let reg_ns_fn_val = make_py_func(interp, &function_class, NativePyFuncKind::RegisterNamespace)?;
    interp.assign_attr(reg_ns_fn_val.clone(), "_namespace_map", ns_map.clone())?;

    STATE.with(|cell| {
        *cell.borrow_mut() = Some(ModuleState {
            parse_error_class,
            element_class,
            qname_class,
            element_tree_class,
            tree_builder_class,
            xml_parser_class,
            xml_pull_parser_class,
            iter_parse_iterator_class,
            c14n_writer_target_class,
            comment_fn: comment_fn_val.clone(),
            pi_fn: pi_fn_val.clone(),
            namespace_map: ns_map.clone(),
        });
    });

    let mut m = module.borrow_mut();
    m.insert_attr("ElementPath".to_string(), ep_mod);
    m.insert_attr("_namespace_map".to_string(), ns_map);
    m.insert_attr("Comment".to_string(), comment_fn_val);
    m.insert_attr("ProcessingInstruction".to_string(), pi_fn_val.clone());
    m.insert_attr("PI".to_string(), pi_fn_val);
    m.insert_attr("register_namespace".to_string(), reg_ns_fn_val);
    m.insert_attr("fromstring".to_string(), xml_fn_val);
    Ok(())
}

// ── Native module definition ─────────────────────────────────────────────────

pyrust_module! {
    constants {
        "__doc__" => Value::string(MODULE_DOC),
        "__package__" => Value::string("xml.etree"),
        "__all__" => Value::list(ALL_NAMES.iter().map(|&n| Value::string(n)).collect()),
        "VERSION" => Value::string("1.3.0"),
        "HTML_EMPTY" => serialize::make_html_empty_set(),
    }

    exception ParseError(SyntaxError);

    /// Return True if *element* appears to be an Element.
    fn iselement(args) -> Result<Value> {
        let [elem] = bind("iselement", ["element"], 0, args)?;
        let has_tag = _interp.get_attr(&required(elem), "tag").is_ok();
        Ok(Value::bool_(has_tag))
    }

    /// Subelement factory which creates an element instance and appends it to parent.
    fn SubElement(args) -> Result<Value> {
        element::subelement_fn(_interp, args)
    }

    /// Generate string representation of XML element.
    fn tostring(args) -> Result<Value> {
        serialize::tostring(_interp, args)
    }

    /// Generate a list of encoded XML chunks for *element*.
    fn tostringlist(args) -> Result<Value> {
        serialize::tostringlist(_interp, args)
    }

    /// Write element tree or element structure to sys.stdout.
    fn dump(args) -> Result<Value> {
        serialize::dump(_interp, args)
    }

    /// Indent an XML document by inserting newlines and indentation space.
    fn indent(args) -> Result<Value> {
        serialize::indent(_interp, args)
    }

    /// Parse XML document into element tree.
    fn parse(args) -> Result<Value> {
        parser::parse(_interp, args)
    }

    /// Incrementally parse XML document into element tree, yielding events.
    fn iterparse(args) -> Result<Value> {
        parser::iterparse(_interp, args)
    }

    /// Parse XML document from string constant.
    fn XML(args) -> Result<Value> {
        parser::xml_fromstring(_interp, args)
    }

    /// Parse XML document from string constant for its IDs.
    fn XMLID(args) -> Result<Value> {
        parser::xml_id(_interp, args)
    }

    /// Parse XML document from sequence of string fragments.
    fn fromstringlist(args) -> Result<Value> {
        parser::fromstringlist(_interp, args)
    }

    /// Convert XML to its C14N 2.0 serialised form.
    fn canonicalize(args) -> Result<Value> {
        c14n::canonicalize(_interp, args)
    }

    #[native_state(element::ElementState)]
    class Element {
        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            element::element_new(args)
        }

        fn __init__(args) -> Result<Value> {
            element::element_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            element::element_repr(_interp, args)
        }

        fn makeelement(args) -> Result<Value> {
            element::element_makeelement(_interp, args)
        }

        fn __copy__(args) -> Result<Value> {
            element::element_copy(_interp, args)
        }

        fn __deepcopy__(args) -> Result<Value> {
            element::element_deepcopy(_interp, args)
        }

        fn __getstate__(args) -> Result<Value> {
            element::element_getstate(_interp, args)
        }

        fn __setstate__(args) -> Result<Value> {
            element::element_setstate(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            let _ = _interp;
            element::element_len(args)
        }

        fn __bool__(args) -> Result<Value> {
            element::element_bool(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            element::element_getitem(_interp, args)
        }

        fn __setitem__(args) -> Result<Value> {
            element::element_setitem(_interp, args)
        }

        fn __delitem__(args) -> Result<Value> {
            element::element_delitem(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            let _ = _interp;
            element::element_iter_children(args)
        }

        fn append(args) -> Result<Value> {
            let _ = _interp;
            element::element_append(args)
        }

        fn extend(args) -> Result<Value> {
            element::element_extend(_interp, args)
        }

        fn insert(args) -> Result<Value> {
            element::element_insert(_interp, args)
        }

        fn remove(args) -> Result<Value> {
            element::element_remove(_interp, args)
        }

        fn clear(args) -> Result<Value> {
            element::element_clear(_interp, args)
        }

        fn get(args) -> Result<Value> {
            element::element_get(_interp, args)
        }

        fn set(args) -> Result<Value> {
            element::element_set(_interp, args)
        }

        fn keys(args) -> Result<Value> {
            element::element_keys(_interp, args)
        }

        fn items(args) -> Result<Value> {
            element::element_items(_interp, args)
        }

        fn find(args) -> Result<Value> {
            element::element_find(_interp, args)
        }

        fn findtext(args) -> Result<Value> {
            element::element_findtext(_interp, args)
        }

        fn findall(args) -> Result<Value> {
            element::element_findall(_interp, args)
        }

        fn iterfind(args) -> Result<Value> {
            element::element_iterfind(_interp, args)
        }

        fn iter(args) -> Result<Value> {
            element::element_iter(_interp, args)
        }

        fn itertext(args) -> Result<Value> {
            let _ = _interp;
            element::element_itertext(args)
        }
    }

    class QName {
        constants {
            "__doc__" => Value::string(QNAME_DOC),
        }

        fn __init__(args) -> Result<Value> {
            element::qname_init(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            element::qname_str(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            element::qname_repr(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            element::qname_hash(_interp, args)
        }

        fn __le__(args) -> Result<Value> {
            element::qname_cmp(_interp, args, "QName.__le__", BinaryOp::Le)
        }

        fn __lt__(args) -> Result<Value> {
            element::qname_cmp(_interp, args, "QName.__lt__", BinaryOp::Lt)
        }

        fn __ge__(args) -> Result<Value> {
            element::qname_cmp(_interp, args, "QName.__ge__", BinaryOp::Ge)
        }

        fn __gt__(args) -> Result<Value> {
            element::qname_cmp(_interp, args, "QName.__gt__", BinaryOp::Gt)
        }

        fn __eq__(args) -> Result<Value> {
            element::qname_cmp(_interp, args, "QName.__eq__", BinaryOp::Eq)
        }
    }

    class ElementTree {
        constants {
            "__doc__" => Value::string(ELEMENT_TREE_DOC),
        }

        fn __new__(args) -> Result<Value> {
            let _ = _interp;
            element::element_tree_new(args)
        }

        fn __init__(args) -> Result<Value> {
            element::element_tree_init(_interp, args)
        }

        fn getroot(args) -> Result<Value> {
            element::element_tree_getroot(_interp, args)
        }

        fn _setroot(args) -> Result<Value> {
            element::element_tree_setroot(_interp, args)
        }

        fn parse(args) -> Result<Value> {
            element::element_tree_parse(_interp, args)
        }

        fn iter(args) -> Result<Value> {
            element::element_tree_iter(_interp, args)
        }

        fn find(args) -> Result<Value> {
            element::element_tree_find(_interp, args)
        }

        fn findtext(args) -> Result<Value> {
            element::element_tree_findtext(_interp, args)
        }

        fn findall(args) -> Result<Value> {
            element::element_tree_findall(_interp, args)
        }

        fn iterfind(args) -> Result<Value> {
            element::element_tree_iterfind(_interp, args)
        }

        fn write(args) -> Result<Value> {
            element::element_tree_write(_interp, args)
        }

        fn write_c14n(args) -> Result<Value> {
            element::element_tree_write_c14n(_interp, args)
        }
    }

    #[native_state(parser::TreeBuilderState)]
    class TreeBuilder {
        fn __init__(args) -> Result<Value> {
            parser::tree_builder_init(_interp, args)
        }

        fn data(args) -> Result<Value> {
            parser::tree_builder_data(_interp, args)
        }

        fn start(args) -> Result<Value> {
            parser::tree_builder_start(_interp, args)
        }

        fn end(args) -> Result<Value> {
            parser::tree_builder_end(_interp, args)
        }

        fn close(args) -> Result<Value> {
            let _ = _interp;
            parser::tree_builder_close(args)
        }

        fn comment(args) -> Result<Value> {
            parser::tree_builder_comment(_interp, args)
        }

        fn pi(args) -> Result<Value> {
            parser::tree_builder_pi(_interp, args)
        }
    }

    #[native_state(parser::XmlParserState)]
    class XMLParser {
        fn __init__(args) -> Result<Value> {
            parser::xml_parser_init(_interp, args)
        }

        #[getter]
        fn entity(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            parser::xml_parser_get_entity(self_val.0)
        }

        #[setter("entity")]
        fn set_entity(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            parser::xml_parser_set_entity(self_val.0, val.0)
        }

        #[getter]
        fn target(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            parser::xml_parser_get_target(self_val.0)
        }

        #[setter("target")]
        fn set_target(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            let _ = _interp;
            parser::xml_parser_set_target(self_val.0, val.0)
        }

        #[getter]
        fn version(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Ok(Value::string("Expat 2.6.0"))
        }

        fn feed(args) -> Result<Value> {
            parser::xml_parser_feed(_interp, args)
        }

        fn close(args) -> Result<Value> {
            parser::xml_parser_close(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            let _ = _interp;
            parser::xml_parser_flush(args)
        }

        fn _setevents(args) -> Result<Value> {
            parser::xml_parser_setevents(_interp, args)
        }
    }

    #[native_state(parser::XmlPullParserState)]
    class XMLPullParser {
        fn __init__(args) -> Result<Value> {
            parser::xml_pull_parser_init(_interp, args)
        }

        fn feed(args) -> Result<Value> {
            parser::xml_pull_parser_feed(_interp, args)
        }

        fn _close_and_return_root(args) -> Result<Value> {
            parser::xml_pull_parser_close_and_return_root(_interp, args)
        }

        fn close(args) -> Result<Value> {
            parser::xml_pull_parser_close(_interp, args)
        }

        fn flush(args) -> Result<Value> {
            parser::xml_pull_parser_flush(_interp, args)
        }

        fn read_events(args) -> Result<Value> {
            let _ = _interp;
            parser::xml_pull_parser_read_events(args)
        }
    }

    #[native_state(parser::IterParseState)]
    class IterParseIterator {
        fn __iter__(args) -> Result<Value> {
            let _ = _interp;
            parser::iter_parse_iter(args)
        }

        fn __next__(args) -> Result<Value> {
            parser::iter_parse_next(_interp, args)
        }
    }

    #[native_state(c14n::C14NState)]
    class C14NWriterTarget {
        constants {
            "__doc__" => Value::string(C14N_DOC),
        }

        fn __init__(args) -> Result<Value> {
            c14n::c14n_init(_interp, args)
        }

        fn data(args) -> Result<Value> {
            let _ = _interp;
            c14n::c14n_data(args)
        }

        fn start_ns(args) -> Result<Value> {
            c14n::c14n_start_ns(_interp, args)
        }

        fn start(args) -> Result<Value> {
            c14n::c14n_start(_interp, args)
        }

        fn end(args) -> Result<Value> {
            c14n::c14n_end(_interp, args)
        }

        fn comment(args) -> Result<Value> {
            c14n::c14n_comment(_interp, args)
        }

        fn pi(args) -> Result<Value> {
            c14n::c14n_pi(_interp, args)
        }

        fn close(args) -> Result<Value> {
            let _ = _interp;
            c14n::c14n_close(args)
        }
    }

    #[native_state(NativePyFuncState)]
    class function {
        fn __call__(args) -> Result<Value> {
            py_func_call(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            let _ = _interp;
            py_func_repr(args)
        }

        fn __copy__(args) -> Result<Value> {
            let _ = _interp;
            py_func_identity(args)
        }

        fn __deepcopy__(args) -> Result<Value> {
            let _ = _interp;
            py_func_identity(args)
        }

        fn __reduce__(args) -> Result<Value> {
            let _ = _interp;
            py_func_reduce(args)
        }
    }
}
