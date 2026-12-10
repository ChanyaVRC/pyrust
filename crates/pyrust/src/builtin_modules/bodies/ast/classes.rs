//! CPython 3.12.3 `ast` node class hierarchy and per-interpreter `gil_local!`
//! class table.
//!
//! Builds the complete set of `ast.AST` subclasses (abstract bases, module
//! roots, statements, expressions, contexts, operators, match patterns, PEP 695
//! type parameters, legacy `slice`/`Index`/`ExtSlice` and deprecated constant
//! aliases `Num`/`Str`/`Bytes`/`NameConstant`/`Ellipsis`) natively in Rust with
//! exact `_fields`, `_attributes`, `__match_args__`, default class attributes,
//! and `Constant.n`/`Constant.s`/`Tuple.dims` compatibility properties.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use indexmap::IndexMap;

use crate::builtin_modules::macros::link_class_bases;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, lookup_exc_class, primitive_class_by_name, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, PyModule, Value, ValueKind};

use super::parser::AstClasses;

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

pub(super) const LOC_ATTRS: &[&str] = &["lineno", "col_offset", "end_lineno", "end_col_offset"];

const DEPRECATED_CLASS_MESSAGE: &str =
    "{name} is deprecated and will be removed in Python 3.14; use ast.Constant instead";
const DEPRECATED_VALUE_ALIAS_MESSAGE: &str =
    "{name} is deprecated and will be removed in Python 3.14; use value instead";

/// Per-generation cached `ast` classes stored in `gil_local!`.
#[derive(Clone)]
pub(super) struct AstState {
    pub(super) classes: AstClasses,
    pub(super) map: HashMap<String, ClassRc>,
    pub(super) deprecated: HashMap<&'static str, ClassRc>,
}

impl AstState {
    pub(super) fn class(&self, name: &str) -> ClassRc {
        Rc::clone(
            self.map
                .get(name)
                .unwrap_or_else(|| panic!("ast: missing class {name}")),
        )
    }

    pub(super) fn class_val(&self, name: &str) -> Value {
        Value::py_class(self.class(name))
    }

    pub(super) fn is_instance_of(&self, val: &Value, class_name: &str) -> bool {
        let Some(target) = self.map.get(class_name) else {
            return false;
        };
        value_is_instance_of_class(val, target)
    }

    pub(super) fn deprecated_kind(&self, cls: &ClassRc) -> Option<&'static str> {
        for (&name, target) in &self.deprecated {
            if Rc::ptr_eq(cls, target) {
                return Some(name);
            }
        }
        None
    }
}

pyrust_core::gil_local! {
    static AST_STATES: RefCell<Vec<AstState>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn register_state(state: AstState) {
    AST_STATES.with(|s| s.borrow_mut().push(state));
}

pub(super) fn current_state() -> Result<AstState> {
    AST_STATES.with(|s| {
        s.borrow()
            .last()
            .cloned()
            .ok_or_else(|| PyError::runtime("ast module has not been initialized".to_string()))
    })
}

/// Fast MRO check: true when `val` is a `PyInstance` whose class inherits from
/// (or is) `target`.
pub(super) fn value_is_instance_of_class(val: &Value, target: &ClassRc) -> bool {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return false;
    };
    class_is_subclass_of(&inst.borrow().class, target)
}

/// Fast MRO check: true when `cls` is `target` or inherits from `target`.
pub(super) fn class_is_subclass_of(cls: &ClassRc, target: &ClassRc) -> bool {
    let mut stack = vec![Rc::clone(cls)];
    while let Some(cur) = stack.pop() {
        if Rc::ptr_eq(&cur, target) {
            return true;
        }
        let b = cur.borrow();
        if let Some(ref base) = b.base {
            stack.push(Rc::clone(base));
        }
        for eb in &b.extra_bases {
            stack.push(Rc::clone(eb));
        }
    }
    false
}

/// Return `true` if `val` is an instance of `ast.AST` (checks both the latest
/// generation and MRO fallback for multi-generation reloads).
pub(super) fn is_ast_instance(val: &Value) -> bool {
    let ValueKind::PyInstance(inst) = val.kind() else {
        return false;
    };
    let cls = Rc::clone(&inst.borrow().class);
    if AST_STATES.with(|s| {
        s.borrow().last().is_some_and(|st| {
            st.map
                .get("AST")
                .is_some_and(|ast_cls| class_is_subclass_of(&cls, ast_cls))
        })
    }) {
        return true;
    }
    // Fallback for instances created by an earlier generation of `ast`.
    let mut stack = vec![cls];
    while let Some(cur) = stack.pop() {
        let b = cur.borrow();
        if b.name == "AST"
            && b.attrs
                .get("__module__")
                .and_then(|v| v.as_str())
                .is_some_and(|m| m == "ast")
        {
            return true;
        }
        if let Some(ref base) = b.base {
            stack.push(Rc::clone(base));
        }
        for eb in &b.extra_bases {
            stack.push(Rc::clone(eb));
        }
    }
    false
}

fn str_tuple(items: &[&str]) -> Value {
    Value::tuple(items.iter().map(|s| Value::string(*s)).collect())
}

struct NodeSpec {
    name: &'static str,
    base: &'static str,
    fields: &'static [&'static str],
    attrs: &'static [&'static str],
    none_defaults: &'static [&'static str],
    doc: Option<&'static str>,
}

const fn spec(
    name: &'static str,
    base: &'static str,
    fields: &'static [&'static str],
    attrs: &'static [&'static str],
    none_defaults: &'static [&'static str],
) -> NodeSpec {
    NodeSpec {
        name,
        base,
        fields,
        attrs,
        none_defaults,
        doc: None,
    }
}

const fn spec_doc(
    name: &'static str,
    base: &'static str,
    fields: &'static [&'static str],
    attrs: &'static [&'static str],
    none_defaults: &'static [&'static str],
    doc: &'static str,
) -> NodeSpec {
    NodeSpec {
        name,
        base,
        fields,
        attrs,
        none_defaults,
        doc: Some(doc),
    }
}

const LOC_DEFAULTS: &[&str] = &["end_lineno", "end_col_offset"];

/// Complete CPython 3.12.3 `_ast` + `ast` node class specification in exact
/// base-before-subclass declaration order.
const NODE_SPECS: &[NodeSpec] = &[
    // ── Abstract base categories ──
    spec("mod", "AST", &[], &[], &[]),
    spec("stmt", "AST", &[], LOC_ATTRS, LOC_DEFAULTS),
    spec("expr", "AST", &[], LOC_ATTRS, LOC_DEFAULTS),
    spec("expr_context", "AST", &[], &[], &[]),
    spec("boolop", "AST", &[], &[], &[]),
    spec("operator", "AST", &[], &[], &[]),
    spec("unaryop", "AST", &[], &[], &[]),
    spec("cmpop", "AST", &[], &[], &[]),
    spec(
        "comprehension",
        "AST",
        &["target", "iter", "ifs", "is_async"],
        &[],
        &[],
    ),
    spec("excepthandler", "AST", &[], LOC_ATTRS, LOC_DEFAULTS),
    spec(
        "arguments",
        "AST",
        &[
            "posonlyargs",
            "args",
            "vararg",
            "kwonlyargs",
            "kw_defaults",
            "kwarg",
            "defaults",
        ],
        &[],
        &["vararg", "kwarg"],
    ),
    spec(
        "arg",
        "AST",
        &["arg", "annotation", "type_comment"],
        LOC_ATTRS,
        &["annotation", "type_comment", "end_lineno", "end_col_offset"],
    ),
    spec(
        "keyword",
        "AST",
        &["arg", "value"],
        LOC_ATTRS,
        &["arg", "end_lineno", "end_col_offset"],
    ),
    spec(
        "alias",
        "AST",
        &["name", "asname"],
        LOC_ATTRS,
        &["asname", "end_lineno", "end_col_offset"],
    ),
    spec(
        "withitem",
        "AST",
        &["context_expr", "optional_vars"],
        &[],
        &["optional_vars"],
    ),
    spec(
        "match_case",
        "AST",
        &["pattern", "guard", "body"],
        &[],
        &["guard"],
    ),
    spec("pattern", "AST", &[], LOC_ATTRS, &[]),
    spec("type_ignore", "AST", &[], &[], &[]),
    spec("type_param", "AST", &[], LOC_ATTRS, &[]),
    spec_doc("slice", "AST", &[], &[], &[], "Deprecated AST node class."),
    // ── Module roots ──
    spec("Module", "mod", &["body", "type_ignores"], &[], &[]),
    spec("Interactive", "mod", &["body"], &[], &[]),
    spec("Expression", "mod", &["body"], &[], &[]),
    spec("FunctionType", "mod", &["argtypes", "returns"], &[], &[]),
    spec_doc(
        "Suite",
        "mod",
        &[],
        &[],
        &[],
        "Deprecated AST node class.  Unused in Python 3.",
    ),
    // ── Statement nodes ──
    spec(
        "FunctionDef",
        "stmt",
        &[
            "name",
            "args",
            "body",
            "decorator_list",
            "returns",
            "type_comment",
            "type_params",
        ],
        LOC_ATTRS,
        &["returns", "type_comment"],
    ),
    spec(
        "AsyncFunctionDef",
        "stmt",
        &[
            "name",
            "args",
            "body",
            "decorator_list",
            "returns",
            "type_comment",
            "type_params",
        ],
        LOC_ATTRS,
        &["returns", "type_comment"],
    ),
    spec(
        "ClassDef",
        "stmt",
        &[
            "name",
            "bases",
            "keywords",
            "body",
            "decorator_list",
            "type_params",
        ],
        LOC_ATTRS,
        &[],
    ),
    spec("Return", "stmt", &["value"], LOC_ATTRS, &["value"]),
    spec("Delete", "stmt", &["targets"], LOC_ATTRS, &[]),
    spec(
        "Assign",
        "stmt",
        &["targets", "value", "type_comment"],
        LOC_ATTRS,
        &["type_comment"],
    ),
    spec(
        "TypeAlias",
        "stmt",
        &["name", "type_params", "value"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "AugAssign",
        "stmt",
        &["target", "op", "value"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "AnnAssign",
        "stmt",
        &["target", "annotation", "value", "simple"],
        LOC_ATTRS,
        &["value"],
    ),
    spec(
        "For",
        "stmt",
        &["target", "iter", "body", "orelse", "type_comment"],
        LOC_ATTRS,
        &["type_comment"],
    ),
    spec(
        "AsyncFor",
        "stmt",
        &["target", "iter", "body", "orelse", "type_comment"],
        LOC_ATTRS,
        &["type_comment"],
    ),
    spec("While", "stmt", &["test", "body", "orelse"], LOC_ATTRS, &[]),
    spec("If", "stmt", &["test", "body", "orelse"], LOC_ATTRS, &[]),
    spec(
        "With",
        "stmt",
        &["items", "body", "type_comment"],
        LOC_ATTRS,
        &["type_comment"],
    ),
    spec(
        "AsyncWith",
        "stmt",
        &["items", "body", "type_comment"],
        LOC_ATTRS,
        &["type_comment"],
    ),
    spec("Match", "stmt", &["subject", "cases"], LOC_ATTRS, &[]),
    spec(
        "Raise",
        "stmt",
        &["exc", "cause"],
        LOC_ATTRS,
        &["exc", "cause"],
    ),
    spec(
        "Try",
        "stmt",
        &["body", "handlers", "orelse", "finalbody"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "TryStar",
        "stmt",
        &["body", "handlers", "orelse", "finalbody"],
        LOC_ATTRS,
        &[],
    ),
    spec("Assert", "stmt", &["test", "msg"], LOC_ATTRS, &["msg"]),
    spec("Import", "stmt", &["names"], LOC_ATTRS, &[]),
    spec(
        "ImportFrom",
        "stmt",
        &["module", "names", "level"],
        LOC_ATTRS,
        &["module", "level"],
    ),
    spec("Global", "stmt", &["names"], LOC_ATTRS, &[]),
    spec("Nonlocal", "stmt", &["names"], LOC_ATTRS, &[]),
    spec("Expr", "stmt", &["value"], LOC_ATTRS, &[]),
    spec("Pass", "stmt", &[], LOC_ATTRS, &[]),
    spec("Break", "stmt", &[], LOC_ATTRS, &[]),
    spec("Continue", "stmt", &[], LOC_ATTRS, &[]),
    // ── Expression nodes ──
    spec("BoolOp", "expr", &["op", "values"], LOC_ATTRS, &[]),
    spec("NamedExpr", "expr", &["target", "value"], LOC_ATTRS, &[]),
    spec("BinOp", "expr", &["left", "op", "right"], LOC_ATTRS, &[]),
    spec("UnaryOp", "expr", &["op", "operand"], LOC_ATTRS, &[]),
    spec("Lambda", "expr", &["args", "body"], LOC_ATTRS, &[]),
    spec("IfExp", "expr", &["test", "body", "orelse"], LOC_ATTRS, &[]),
    spec("Dict", "expr", &["keys", "values"], LOC_ATTRS, &[]),
    spec("Set", "expr", &["elts"], LOC_ATTRS, &[]),
    spec("ListComp", "expr", &["elt", "generators"], LOC_ATTRS, &[]),
    spec("SetComp", "expr", &["elt", "generators"], LOC_ATTRS, &[]),
    spec(
        "DictComp",
        "expr",
        &["key", "value", "generators"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "GeneratorExp",
        "expr",
        &["elt", "generators"],
        LOC_ATTRS,
        &[],
    ),
    spec("Await", "expr", &["value"], LOC_ATTRS, &[]),
    spec("Yield", "expr", &["value"], LOC_ATTRS, &["value"]),
    spec("YieldFrom", "expr", &["value"], LOC_ATTRS, &[]),
    spec(
        "Compare",
        "expr",
        &["left", "ops", "comparators"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "Call",
        "expr",
        &["func", "args", "keywords"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "FormattedValue",
        "expr",
        &["value", "conversion", "format_spec"],
        LOC_ATTRS,
        &["format_spec"],
    ),
    spec("JoinedStr", "expr", &["values"], LOC_ATTRS, &[]),
    spec("Constant", "expr", &["value", "kind"], LOC_ATTRS, &["kind"]),
    spec(
        "Attribute",
        "expr",
        &["value", "attr", "ctx"],
        LOC_ATTRS,
        &[],
    ),
    spec(
        "Subscript",
        "expr",
        &["value", "slice", "ctx"],
        LOC_ATTRS,
        &[],
    ),
    spec("Starred", "expr", &["value", "ctx"], LOC_ATTRS, &[]),
    spec("Name", "expr", &["id", "ctx"], LOC_ATTRS, &[]),
    spec("List", "expr", &["elts", "ctx"], LOC_ATTRS, &[]),
    spec("Tuple", "expr", &["elts", "ctx"], LOC_ATTRS, &[]),
    spec(
        "Slice",
        "expr",
        &["lower", "upper", "step"],
        LOC_ATTRS,
        &["lower", "upper", "step"],
    ),
    // ── Expression contexts ──
    spec("Load", "expr_context", &[], &[], &[]),
    spec("Store", "expr_context", &[], &[], &[]),
    spec("Del", "expr_context", &[], &[], &[]),
    spec_doc(
        "AugLoad",
        "expr_context",
        &[],
        &[],
        &[],
        "Deprecated AST node class.  Unused in Python 3.",
    ),
    spec_doc(
        "AugStore",
        "expr_context",
        &[],
        &[],
        &[],
        "Deprecated AST node class.  Unused in Python 3.",
    ),
    spec_doc(
        "Param",
        "expr_context",
        &[],
        &[],
        &[],
        "Deprecated AST node class.  Unused in Python 3.",
    ),
    // ── BoolOps ──
    spec("And", "boolop", &[], &[], &[]),
    spec("Or", "boolop", &[], &[], &[]),
    // ── Operators ──
    spec("Add", "operator", &[], &[], &[]),
    spec("Sub", "operator", &[], &[], &[]),
    spec("Mult", "operator", &[], &[], &[]),
    spec("MatMult", "operator", &[], &[], &[]),
    spec("Div", "operator", &[], &[], &[]),
    spec("Mod", "operator", &[], &[], &[]),
    spec("Pow", "operator", &[], &[], &[]),
    spec("LShift", "operator", &[], &[], &[]),
    spec("RShift", "operator", &[], &[], &[]),
    spec("BitOr", "operator", &[], &[], &[]),
    spec("BitXor", "operator", &[], &[], &[]),
    spec("BitAnd", "operator", &[], &[], &[]),
    spec("FloorDiv", "operator", &[], &[], &[]),
    // ── UnaryOps ──
    spec("Invert", "unaryop", &[], &[], &[]),
    spec("Not", "unaryop", &[], &[], &[]),
    spec("UAdd", "unaryop", &[], &[], &[]),
    spec("USub", "unaryop", &[], &[], &[]),
    // ── CmpOps ──
    spec("Eq", "cmpop", &[], &[], &[]),
    spec("NotEq", "cmpop", &[], &[], &[]),
    spec("Lt", "cmpop", &[], &[], &[]),
    spec("LtE", "cmpop", &[], &[], &[]),
    spec("Gt", "cmpop", &[], &[], &[]),
    spec("GtE", "cmpop", &[], &[], &[]),
    spec("Is", "cmpop", &[], &[], &[]),
    spec("IsNot", "cmpop", &[], &[], &[]),
    spec("In", "cmpop", &[], &[], &[]),
    spec("NotIn", "cmpop", &[], &[], &[]),
    // ── Exception handler & TypeIgnore ──
    spec(
        "ExceptHandler",
        "excepthandler",
        &["type", "name", "body"],
        LOC_ATTRS,
        &["type", "name"],
    ),
    spec("TypeIgnore", "type_ignore", &["lineno", "tag"], &[], &[]),
    // ── Match patterns (PEP 634) ──
    spec("MatchValue", "pattern", &["value"], LOC_ATTRS, &[]),
    spec("MatchSingleton", "pattern", &["value"], LOC_ATTRS, &[]),
    spec("MatchSequence", "pattern", &["patterns"], LOC_ATTRS, &[]),
    spec(
        "MatchMapping",
        "pattern",
        &["keys", "patterns", "rest"],
        LOC_ATTRS,
        &["rest"],
    ),
    spec(
        "MatchClass",
        "pattern",
        &["cls", "patterns", "kwd_attrs", "kwd_patterns"],
        LOC_ATTRS,
        &[],
    ),
    spec("MatchStar", "pattern", &["name"], LOC_ATTRS, &["name"]),
    spec(
        "MatchAs",
        "pattern",
        &["pattern", "name"],
        LOC_ATTRS,
        &["pattern", "name"],
    ),
    spec("MatchOr", "pattern", &["patterns"], LOC_ATTRS, &[]),
    // ── Type parameters (PEP 695) ──
    spec(
        "TypeVar",
        "type_param",
        &["name", "bound"],
        LOC_ATTRS,
        &["bound"],
    ),
    spec("ParamSpec", "type_param", &["name"], LOC_ATTRS, &[]),
    spec("TypeVarTuple", "type_param", &["name"], LOC_ATTRS, &[]),
];

fn build_node_class(spec: &NodeSpec, base: ClassRc) -> ClassRc {
    let mut attrs = IndexMap::new();
    attrs.insert("__module__".to_string(), Value::string("ast"));
    if let Some(doc) = spec.doc {
        attrs.insert("__doc__".to_string(), Value::string(doc));
    }
    attrs.insert("_fields".to_string(), str_tuple(spec.fields));
    if !spec.attrs.is_empty() {
        attrs.insert("_attributes".to_string(), str_tuple(spec.attrs));
    }
    attrs.insert("__match_args__".to_string(), str_tuple(spec.fields));
    for &def in spec.none_defaults {
        attrs.insert(def.to_string(), Value::none());
    }
    let cls = Rc::new(RefCell::new(PyClass {
        name: spec.name.to_string(),
        qualname: spec.name.to_string(),
        attrs,
        ..Default::default()
    }));
    link_class_bases(&cls, vec![base]);
    cls
}

fn build_deprecated_const_class(
    name: &'static str,
    constant_cls: ClassRc,
    abc_meta: ClassRc,
    fields: Option<&[&str]>,
    new_fn: Value,
) -> ClassRc {
    let mut attrs = IndexMap::new();
    attrs.insert("__module__".to_string(), Value::string("ast"));
    attrs.insert(
        "__doc__".to_string(),
        Value::string("Deprecated AST node class. Use ast.Constant instead"),
    );
    if let Some(f) = fields {
        attrs.insert("_fields".to_string(), str_tuple(f));
    }
    attrs.insert("__new__".to_string(), new_fn);
    let cls = Rc::new(RefCell::new(PyClass {
        name: name.to_string(),
        qualname: name.to_string(),
        attrs,
        metatype: Some(abc_meta),
        ..Default::default()
    }));
    link_class_bases(&cls, vec![constant_cls]);
    cls
}

/// Emit `DeprecationWarning` matching `warnings._deprecated(name, message=..., remove=(3, 14))`.
pub(super) fn emit_deprecation_warning(
    interp: &mut Interpreter,
    template: &str,
    name: &str,
) -> Result<()> {
    let warnings = interp.load_module("warnings")?;
    let warn_fn = interp.get_attr(&warnings, "warn")?;
    let category = lookup_exc_class("DeprecationWarning")
        .map(Value::py_class)
        .ok_or_else(|| PyError::runtime("DeprecationWarning is missing".to_string()))?;
    let msg = template.replace("{name}", name);
    interp.call_function_expanded(
        warn_fn,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string(msg),
            },
            ExpandedCallArg {
                name: None,
                value: category,
            },
            ExpandedCallArg {
                name: Some("stacklevel".to_string()),
                value: Value::int(2),
            },
        ],
    )?;
    Ok(())
}

pub(super) fn emit_class_deprecated(interp: &mut Interpreter, name: &str) -> Result<()> {
    emit_deprecation_warning(interp, DEPRECATED_CLASS_MESSAGE, name)
}

pub(super) fn emit_value_alias_deprecated(interp: &mut Interpreter, attr: &str) -> Result<()> {
    emit_deprecation_warning(
        interp,
        DEPRECATED_VALUE_ALIAS_MESSAGE,
        &format!("Attribute {attr}"),
    )
}

/// `AST.__init__(self, *args, **kwargs)`.
pub(super) fn ast_init(
    interp: &mut Interpreter,
    self_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let fields_val = interp.get_attr(self_val, "_fields")?;
    let field_vals = interp.collect_iterable(&fields_val)?;
    let mut field_names: Vec<String> = Vec::with_capacity(field_vals.len());
    for fv in &field_vals {
        let Some(s) = fv.as_str() else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "_fields elements must be str, not {}",
                    value_type_name_str(fv)
                ),
            ));
        };
        field_names.push(s.to_string());
    }

    let type_name = value_type_name_str(self_val);
    if args.len() > field_names.len() {
        let n = field_names.len();
        let plural = if n == 1 { "" } else { "s" };
        return Err(PyError::named(
            "TypeError",
            format!("{type_name} constructor takes at most {n} positional argument{plural}"),
        ));
    }

    for (name, val) in field_names.iter().zip(args.iter()) {
        interp.assign_attr(self_val.clone(), name, val.clone())?;
    }

    let pos_count = args.len();
    for (name, val) in kwargs {
        if field_names[..pos_count].iter().any(|f| f == &name) {
            return Err(PyError::named(
                "TypeError",
                format!("{type_name} got multiple values for argument '{name}'"),
            ));
        }
        interp.assign_attr(self_val.clone(), &name, val)?;
    }

    Ok(Value::none())
}

/// `_ABC.__instancecheck__(cls, inst)` for deprecated constant alias classes.
pub(super) fn abc_instancecheck(
    interp: &mut Interpreter,
    cls_val: &Value,
    inst: &Value,
) -> Result<Value> {
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(PyError::named(
            "TypeError",
            "_ABC.__instancecheck__ requires a class".to_string(),
        ));
    };
    let state = current_state()?;
    let dep_kind = state.deprecated_kind(cls_rc);
    if let Some(name) = dep_kind {
        let qualname = cls_rc.borrow().qualname.clone();
        emit_class_deprecated(interp, &format!("ast.{qualname}"))?;
        if !state.is_instance_of(inst, "Constant") {
            return Ok(Value::bool_(false));
        }
        let val = match interp.get_attr(inst, "value") {
            Ok(v) => v,
            Err(e) if e.class_name_is("AttributeError") => return Ok(Value::bool_(false)),
            Err(e) => return Err(e),
        };
        let matched = match name {
            "Num" => matches!(
                val.kind(),
                ValueKind::Int(_)
                    | ValueKind::BigInt(_)
                    | ValueKind::Float(_)
                    | ValueKind::Complex(_, _)
            ),
            "Str" => matches!(val.kind(), ValueKind::Str(_)),
            "Bytes" => matches!(val.kind(), ValueKind::Bytes(_)),
            "NameConstant" => matches!(val.kind(), ValueKind::None | ValueKind::Bool(_)),
            "Ellipsis" => matches!(val.kind(), ValueKind::Ellipsis),
            _ => false,
        };
        return Ok(Value::bool_(matched));
    }

    Ok(Value::bool_(value_is_instance_of_class(inst, cls_rc)))
}

/// `_new(cls, *args, **kwargs)` for `Num`, `Str`, `Bytes`, `NameConstant`.
pub(super) fn legacy_const_new(
    interp: &mut Interpreter,
    cls_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(PyError::named(
            "TypeError",
            "_new requires a class".to_string(),
        ));
    };
    let fields_val = interp.get_attr(cls_val, "_fields")?;
    let field_vals = interp.collect_iterable(&fields_val)?;
    let field_names: Vec<String> = field_vals
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let cls_name = cls_rc.borrow().name.clone();
    for key in kwargs.keys() {
        if let Some(pos) = field_names.iter().position(|f| f == key)
            && pos < args.len()
        {
            return Err(PyError::named(
                "TypeError",
                format!("{cls_name} got multiple values for argument '{key}'"),
            ));
        }
    }

    let state = current_state()?;
    if state.deprecated_kind(cls_rc).is_some() {
        let qualname = cls_rc.borrow().qualname.clone();
        emit_class_deprecated(interp, &format!("ast.{qualname}"))?;
        let constant_cls = state.class_val("Constant");
        let mut call_args = Vec::with_capacity(args.len() + kwargs.len());
        for a in args {
            call_args.push(ExpandedCallArg {
                name: None,
                value: a.clone(),
            });
        }
        for (k, v) in kwargs {
            call_args.push(ExpandedCallArg {
                name: Some(k),
                value: v,
            });
        }
        return interp.call_function_expanded(constant_cls, &call_args);
    }

    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls_rc),
        attrs: InstanceAttrs::new(),
    }))))
}

/// `Ellipsis.__new__(cls, *args, **kwargs)`.
pub(super) fn legacy_ellipsis_new(
    interp: &mut Interpreter,
    cls_val: &Value,
    args: &[Value],
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(PyError::named(
            "TypeError",
            "Ellipsis.__new__ requires a class".to_string(),
        ));
    };
    let state = current_state()?;
    if state.deprecated_kind(cls_rc) == Some("Ellipsis") {
        emit_class_deprecated(interp, "ast.Ellipsis")?;
        let constant_cls = state.class_val("Constant");
        let mut call_args = Vec::with_capacity(1 + args.len() + kwargs.len());
        call_args.push(ExpandedCallArg {
            name: None,
            value: Value::ellipsis(),
        });
        for a in args {
            call_args.push(ExpandedCallArg {
                name: None,
                value: a.clone(),
            });
        }
        for (k, v) in kwargs {
            call_args.push(ExpandedCallArg {
                name: Some(k),
                value: v,
            });
        }
        return interp.call_function_expanded(constant_cls, &call_args);
    }

    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls_rc),
        attrs: InstanceAttrs::new(),
    }))))
}

/// `Index.__new__(cls, value, **kwargs)`.
pub(super) fn legacy_index_new(value: &Value) -> Result<Value> {
    Ok(value.clone())
}

/// `ExtSlice.__new__(cls, dims=(), **kwargs)`.
pub(super) fn legacy_extslice_new(
    interp: &mut Interpreter,
    dims: &Value,
    kwargs: IndexMap<String, Value>,
) -> Result<Value> {
    let state = current_state()?;
    let items = interp.collect_iterable(dims)?;
    let tuple_cls = state.class_val("Tuple");
    let load_cls = state.class_val("Load");
    let load_inst = interp.call_function_expanded(load_cls, &[])?;
    let mut call_args = Vec::with_capacity(2 + kwargs.len());
    call_args.push(ExpandedCallArg {
        name: None,
        value: Value::list(items),
    });
    call_args.push(ExpandedCallArg {
        name: None,
        value: load_inst,
    });
    for (k, v) in kwargs {
        call_args.push(ExpandedCallArg {
            name: Some(k),
            value: v,
        });
    }
    interp.call_function_expanded(tuple_cls, &call_args)
}

/// Module-level `__getattr__(name)` for deprecated constant aliases
/// (`Num`, `Str`, `Bytes`, `NameConstant`, `Ellipsis`).
pub(super) fn module_getattr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let state = current_state()?;
    if let Some(cls) = state.deprecated.get(name) {
        let val = Value::py_class(Rc::clone(cls));
        if let Ok(ast_mod) = interp.load_module("ast")
            && let ValueKind::PyModule(mod_rc) = ast_mod.kind()
        {
            mod_rc
                .borrow_mut()
                .attrs
                .insert(name.to_string(), val.clone());
        }
        emit_class_deprecated(interp, &format!("ast.{name}"))?;
        return Ok(val);
    }
    let mod_obj = interp.load_module("ast").ok();
    Err(PyError::attribute_error(
        format!("module 'ast' has no attribute '{name}'"),
        Some(name.to_string()),
        mod_obj,
    ))
}

/// Construct the entire CPython 3.12.3 `ast` class hierarchy on `module` and
/// register this generation in `gil_local!`.
pub(super) fn init_ast_classes(
    module: &Rc<RefCell<PyModule>>,
    ast_cls: ClassRc,
    abc_meta: ClassRc,
) -> Result<()> {
    // Link `_ABC` as a subclass of `type`.
    if let Some(type_cls) = primitive_class_by_name("type") {
        link_class_bases(&abc_meta, vec![type_cls]);
        abc_meta.borrow_mut().bump_mutation_version();
    }

    let mut map: HashMap<String, ClassRc> = HashMap::with_capacity(NODE_SPECS.len() + 12);
    map.insert("AST".to_string(), Rc::clone(&ast_cls));

    // Build all standard + legacy AST node classes in deterministic spec order.
    let mut ordered_exports: Vec<(&'static str, ClassRc)> =
        Vec::with_capacity(NODE_SPECS.len() + 4);
    for s in NODE_SPECS {
        let base = map
            .get(s.base)
            .cloned()
            .ok_or_else(|| PyError::runtime(format!("ast: missing base class {}", s.base)))?;
        let cls = build_node_class(s, base);
        map.insert(s.name.to_string(), Rc::clone(&cls));
        ordered_exports.push((s.name, cls));
    }

    // Install deprecated `Constant.n`, `Constant.s`, and `Tuple.dims` properties.
    if let Some(constant_cls) = map.get("Constant") {
        let n_prop = pyrust_builtins::property::property_with_doc(
            Value::builtin_function("ast._n_getter"),
            Value::builtin_function("ast._n_setter"),
            Value::none(),
            crate::stdlib_doc::lookup_class_attr("ast", "Constant", "Constant", "n")
                .map(Value::string),
        );
        let s_prop = pyrust_builtins::property::property_with_doc(
            Value::builtin_function("ast._s_getter"),
            Value::builtin_function("ast._s_setter"),
            Value::none(),
            crate::stdlib_doc::lookup_class_attr("ast", "Constant", "Constant", "s")
                .map(Value::string),
        );
        let mut cb = constant_cls.borrow_mut();
        cb.attrs.insert("n".to_string(), n_prop);
        cb.attrs.insert("s".to_string(), s_prop);
        cb.bump_mutation_version();
    }
    if let Some(tuple_cls) = map.get("Tuple") {
        let dims_prop = pyrust_builtins::property::property_with_doc(
            Value::builtin_function("ast._dims_getter"),
            Value::builtin_function("ast._dims_setter"),
            Value::none(),
            crate::stdlib_doc::lookup_class_attr("ast", "Tuple", "Tuple", "dims")
                .map(Value::string),
        );
        let mut tb = tuple_cls.borrow_mut();
        tb.attrs.insert("dims".to_string(), dims_prop);
        tb.bump_mutation_version();
    }

    // Legacy `Index(slice)` and `ExtSlice(slice)` classes.
    let slice_cls = Rc::clone(
        map.get("slice")
            .ok_or_else(|| PyError::runtime("ast: missing slice class".to_string()))?,
    );
    let index_cls = {
        let mut attrs = IndexMap::new();
        attrs.insert("__module__".to_string(), Value::string("ast"));
        attrs.insert(
            "__doc__".to_string(),
            Value::string("Deprecated AST node class. Use the index value directly instead."),
        );
        attrs.insert("_fields".to_string(), str_tuple(&[]));
        attrs.insert("__match_args__".to_string(), str_tuple(&[]));
        attrs.insert(
            "__new__".to_string(),
            Value::builtin_function("ast._index_new"),
        );
        let cls = Rc::new(RefCell::new(PyClass {
            name: "Index".to_string(),
            qualname: "Index".to_string(),
            attrs,
            ..Default::default()
        }));
        link_class_bases(&cls, vec![Rc::clone(&slice_cls)]);
        cls
    };
    map.insert("Index".to_string(), Rc::clone(&index_cls));
    ordered_exports.push(("Index", index_cls));

    let extslice_cls = {
        let mut attrs = IndexMap::new();
        attrs.insert("__module__".to_string(), Value::string("ast"));
        attrs.insert(
            "__doc__".to_string(),
            Value::string("Deprecated AST node class. Use ast.Tuple instead."),
        );
        attrs.insert("_fields".to_string(), str_tuple(&[]));
        attrs.insert("__match_args__".to_string(), str_tuple(&[]));
        attrs.insert(
            "__new__".to_string(),
            Value::builtin_function("ast._extslice_new"),
        );
        let cls = Rc::new(RefCell::new(PyClass {
            name: "ExtSlice".to_string(),
            qualname: "ExtSlice".to_string(),
            attrs,
            ..Default::default()
        }));
        link_class_bases(&cls, vec![slice_cls]);
        cls
    };
    map.insert("ExtSlice".to_string(), Rc::clone(&extslice_cls));
    ordered_exports.push(("ExtSlice", extslice_cls));

    // Deprecated constant aliases (`Num`, `Str`, `Bytes`, `NameConstant`, `Ellipsis`).
    let constant_cls = Rc::clone(
        map.get("Constant")
            .ok_or_else(|| PyError::runtime("ast: missing Constant class".to_string()))?,
    );
    let new_fn = Value::builtin_function("ast._new");
    let ellipsis_new_fn = Value::builtin_function("ast._ellipsis_new");

    let num_cls = build_deprecated_const_class(
        "Num",
        Rc::clone(&constant_cls),
        Rc::clone(&abc_meta),
        Some(&["n"]),
        new_fn.clone(),
    );
    let str_cls = build_deprecated_const_class(
        "Str",
        Rc::clone(&constant_cls),
        Rc::clone(&abc_meta),
        Some(&["s"]),
        new_fn.clone(),
    );
    let bytes_cls = build_deprecated_const_class(
        "Bytes",
        Rc::clone(&constant_cls),
        Rc::clone(&abc_meta),
        Some(&["s"]),
        new_fn.clone(),
    );
    let nameconst_cls = build_deprecated_const_class(
        "NameConstant",
        Rc::clone(&constant_cls),
        Rc::clone(&abc_meta),
        None,
        new_fn,
    );
    let ellipsis_cls = build_deprecated_const_class(
        "Ellipsis",
        constant_cls,
        abc_meta,
        Some(&[]),
        ellipsis_new_fn,
    );

    let mut deprecated: HashMap<&'static str, ClassRc> = HashMap::with_capacity(5);
    deprecated.insert("Num", num_cls);
    deprecated.insert("Str", str_cls);
    deprecated.insert("Bytes", bytes_cls);
    deprecated.insert("NameConstant", nameconst_cls);
    deprecated.insert("Ellipsis", Rc::clone(&ellipsis_cls));

    // Publish all node classes onto the `ast` module in deterministic order.
    {
        let mut mod_ref = module.borrow_mut();
        for (name, cls) in ordered_exports {
            mod_ref.attrs.insert(name.to_string(), Value::py_class(cls));
        }
        mod_ref
            .attrs
            .insert("_ast_Ellipsis".to_string(), Value::py_class(ellipsis_cls));
    }

    let classes = AstClasses::from_map(map.clone());
    register_state(AstState {
        classes,
        map,
        deprecated,
    });
    Ok(())
}
