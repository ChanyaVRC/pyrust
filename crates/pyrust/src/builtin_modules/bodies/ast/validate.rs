//! `compile(ast_object, ...)` input checking, ported from CPython 3.12.3
//! `Python/Python-ast.c` (`obj2ast_*`, the `_PyAST_*` constructors) and
//! `Python/ast.c` (`_PyAST_Validate`).
//!
//! `compile()` of an `ast.AST` tree first converts it to the compiler's
//! internal representation, which demands every required field and location
//! attribute (`TypeError: required field "lineno" missing from stmt`) and
//! rejects ill-typed ones, then validates the tree's shape (`ValueError: empty
//! body on FunctionDef`, `expression must have Load context but has Store
//! instead`, ...).  [`validate_for_compile`] reproduces both passes, in the
//! same order, before the tree is unparsed and compiled.

use crate::error::{PyError, Result};
use crate::interpreter::{Interpreter, render_value_repr, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::classes::{AstState, current_state};
use super::helpers::{extract_list_items, is_python_list, try_getattr};

/// ASDL description of every concrete AST node class that has fields:
/// `(class, sum type or "" for product types, [(field, "<type>[*][?]")])`.
/// Field type suffixes: `*` sequence, `?` optional.
/// One field of a node: `(name, "<type>[*][?]")`.
type FieldSpec = (&'static str, &'static str);
/// One node class: `(class, sum type, fields)`.
type NodeSpec = (&'static str, &'static str, &'static [FieldSpec]);

const NODES: &[NodeSpec] = &[
    ("Break", "stmt", &[]),
    ("Continue", "stmt", &[]),
    ("Pass", "stmt", &[]),
    ("Expression", "mod", &[("body", "expr")]),
    (
        "FunctionType",
        "mod",
        &[("argtypes", "expr*"), ("returns", "expr")],
    ),
    ("Interactive", "mod", &[("body", "stmt*")]),
    (
        "Module",
        "mod",
        &[("body", "stmt*"), ("type_ignores", "type_ignore*")],
    ),
    (
        "AnnAssign",
        "stmt",
        &[
            ("target", "expr"),
            ("annotation", "expr"),
            ("value", "expr?"),
            ("simple", "int"),
        ],
    ),
    ("Assert", "stmt", &[("test", "expr"), ("msg", "expr?")]),
    (
        "Assign",
        "stmt",
        &[
            ("targets", "expr*"),
            ("value", "expr"),
            ("type_comment", "string?"),
        ],
    ),
    (
        "AsyncFor",
        "stmt",
        &[
            ("target", "expr"),
            ("iter", "expr"),
            ("body", "stmt*"),
            ("orelse", "stmt*"),
            ("type_comment", "string?"),
        ],
    ),
    (
        "AsyncFunctionDef",
        "stmt",
        &[
            ("name", "identifier"),
            ("args", "arguments"),
            ("body", "stmt*"),
            ("decorator_list", "expr*"),
            ("returns", "expr?"),
            ("type_comment", "string?"),
            ("type_params", "type_param*"),
        ],
    ),
    (
        "AsyncWith",
        "stmt",
        &[
            ("items", "withitem*"),
            ("body", "stmt*"),
            ("type_comment", "string?"),
        ],
    ),
    (
        "AugAssign",
        "stmt",
        &[("target", "expr"), ("op", "operator"), ("value", "expr")],
    ),
    (
        "ClassDef",
        "stmt",
        &[
            ("name", "identifier"),
            ("bases", "expr*"),
            ("keywords", "keyword*"),
            ("body", "stmt*"),
            ("decorator_list", "expr*"),
            ("type_params", "type_param*"),
        ],
    ),
    ("Delete", "stmt", &[("targets", "expr*")]),
    ("Expr", "stmt", &[("value", "expr")]),
    (
        "For",
        "stmt",
        &[
            ("target", "expr"),
            ("iter", "expr"),
            ("body", "stmt*"),
            ("orelse", "stmt*"),
            ("type_comment", "string?"),
        ],
    ),
    (
        "FunctionDef",
        "stmt",
        &[
            ("name", "identifier"),
            ("args", "arguments"),
            ("body", "stmt*"),
            ("decorator_list", "expr*"),
            ("returns", "expr?"),
            ("type_comment", "string?"),
            ("type_params", "type_param*"),
        ],
    ),
    ("Global", "stmt", &[("names", "identifier*")]),
    (
        "If",
        "stmt",
        &[("test", "expr"), ("body", "stmt*"), ("orelse", "stmt*")],
    ),
    ("Import", "stmt", &[("names", "alias*")]),
    (
        "ImportFrom",
        "stmt",
        &[
            ("module", "identifier?"),
            ("names", "alias*"),
            ("level", "int?"),
        ],
    ),
    (
        "Match",
        "stmt",
        &[("subject", "expr"), ("cases", "match_case*")],
    ),
    ("Nonlocal", "stmt", &[("names", "identifier*")]),
    ("Raise", "stmt", &[("exc", "expr?"), ("cause", "expr?")]),
    ("Return", "stmt", &[("value", "expr?")]),
    (
        "Try",
        "stmt",
        &[
            ("body", "stmt*"),
            ("handlers", "excepthandler*"),
            ("orelse", "stmt*"),
            ("finalbody", "stmt*"),
        ],
    ),
    (
        "TryStar",
        "stmt",
        &[
            ("body", "stmt*"),
            ("handlers", "excepthandler*"),
            ("orelse", "stmt*"),
            ("finalbody", "stmt*"),
        ],
    ),
    (
        "TypeAlias",
        "stmt",
        &[
            ("name", "expr"),
            ("type_params", "type_param*"),
            ("value", "expr"),
        ],
    ),
    (
        "While",
        "stmt",
        &[("test", "expr"), ("body", "stmt*"), ("orelse", "stmt*")],
    ),
    (
        "With",
        "stmt",
        &[
            ("items", "withitem*"),
            ("body", "stmt*"),
            ("type_comment", "string?"),
        ],
    ),
    (
        "Attribute",
        "expr",
        &[
            ("value", "expr"),
            ("attr", "identifier"),
            ("ctx", "expr_context"),
        ],
    ),
    ("Await", "expr", &[("value", "expr")]),
    (
        "BinOp",
        "expr",
        &[("left", "expr"), ("op", "operator"), ("right", "expr")],
    ),
    ("BoolOp", "expr", &[("op", "boolop"), ("values", "expr*")]),
    (
        "Call",
        "expr",
        &[
            ("func", "expr"),
            ("args", "expr*"),
            ("keywords", "keyword*"),
        ],
    ),
    (
        "Compare",
        "expr",
        &[
            ("left", "expr"),
            ("ops", "cmpop*"),
            ("comparators", "expr*"),
        ],
    ),
    (
        "Constant",
        "expr",
        &[("value", "constant"), ("kind", "string?")],
    ),
    ("Dict", "expr", &[("keys", "expr*"), ("values", "expr*")]),
    (
        "DictComp",
        "expr",
        &[
            ("key", "expr"),
            ("value", "expr"),
            ("generators", "comprehension*"),
        ],
    ),
    (
        "FormattedValue",
        "expr",
        &[
            ("value", "expr"),
            ("conversion", "int"),
            ("format_spec", "expr?"),
        ],
    ),
    (
        "GeneratorExp",
        "expr",
        &[("elt", "expr"), ("generators", "comprehension*")],
    ),
    (
        "IfExp",
        "expr",
        &[("test", "expr"), ("body", "expr"), ("orelse", "expr")],
    ),
    ("JoinedStr", "expr", &[("values", "expr*")]),
    ("Lambda", "expr", &[("args", "arguments"), ("body", "expr")]),
    (
        "List",
        "expr",
        &[("elts", "expr*"), ("ctx", "expr_context")],
    ),
    (
        "ListComp",
        "expr",
        &[("elt", "expr"), ("generators", "comprehension*")],
    ),
    (
        "Name",
        "expr",
        &[("id", "identifier"), ("ctx", "expr_context")],
    ),
    (
        "NamedExpr",
        "expr",
        &[("target", "expr"), ("value", "expr")],
    ),
    ("Set", "expr", &[("elts", "expr*")]),
    (
        "SetComp",
        "expr",
        &[("elt", "expr"), ("generators", "comprehension*")],
    ),
    (
        "Slice",
        "expr",
        &[("lower", "expr?"), ("upper", "expr?"), ("step", "expr?")],
    ),
    (
        "Starred",
        "expr",
        &[("value", "expr"), ("ctx", "expr_context")],
    ),
    (
        "Subscript",
        "expr",
        &[
            ("value", "expr"),
            ("slice", "expr"),
            ("ctx", "expr_context"),
        ],
    ),
    (
        "Tuple",
        "expr",
        &[("elts", "expr*"), ("ctx", "expr_context")],
    ),
    ("UnaryOp", "expr", &[("op", "unaryop"), ("operand", "expr")]),
    ("Yield", "expr", &[("value", "expr?")]),
    ("YieldFrom", "expr", &[("value", "expr")]),
    (
        "ExceptHandler",
        "excepthandler",
        &[
            ("type", "expr?"),
            ("name", "identifier?"),
            ("body", "stmt*"),
        ],
    ),
    (
        "MatchAs",
        "pattern",
        &[("pattern", "pattern?"), ("name", "identifier?")],
    ),
    (
        "MatchClass",
        "pattern",
        &[
            ("cls", "expr"),
            ("patterns", "pattern*"),
            ("kwd_attrs", "identifier*"),
            ("kwd_patterns", "pattern*"),
        ],
    ),
    (
        "MatchMapping",
        "pattern",
        &[
            ("keys", "expr*"),
            ("patterns", "pattern*"),
            ("rest", "identifier?"),
        ],
    ),
    ("MatchOr", "pattern", &[("patterns", "pattern*")]),
    ("MatchSequence", "pattern", &[("patterns", "pattern*")]),
    ("MatchSingleton", "pattern", &[("value", "constant")]),
    ("MatchStar", "pattern", &[("name", "identifier?")]),
    ("MatchValue", "pattern", &[("value", "expr")]),
    ("ParamSpec", "type_param", &[("name", "identifier")]),
    (
        "TypeVar",
        "type_param",
        &[("name", "identifier"), ("bound", "expr?")],
    ),
    ("TypeVarTuple", "type_param", &[("name", "identifier")]),
    (
        "TypeIgnore",
        "type_ignore",
        &[("lineno", "int"), ("tag", "string")],
    ),
    (
        "alias",
        "",
        &[("name", "identifier"), ("asname", "identifier?")],
    ),
    (
        "arg",
        "",
        &[
            ("arg", "identifier"),
            ("annotation", "expr?"),
            ("type_comment", "string?"),
        ],
    ),
    (
        "arguments",
        "",
        &[
            ("posonlyargs", "arg*"),
            ("args", "arg*"),
            ("vararg", "arg?"),
            ("kwonlyargs", "arg*"),
            ("kw_defaults", "expr*"),
            ("kwarg", "arg?"),
            ("defaults", "expr*"),
        ],
    ),
    (
        "comprehension",
        "",
        &[
            ("target", "expr"),
            ("iter", "expr"),
            ("ifs", "expr*"),
            ("is_async", "int"),
        ],
    ),
    ("keyword", "", &[("arg", "identifier?"), ("value", "expr")]),
    (
        "match_case",
        "",
        &[
            ("pattern", "pattern"),
            ("guard", "expr?"),
            ("body", "stmt*"),
        ],
    ),
    (
        "withitem",
        "",
        &[("context_expr", "expr"), ("optional_vars", "expr?")],
    ),
];

/// Sum types without fields: `(sum type, members)`.
const ENUM_SUMS: &[(&str, &[&str])] = &[
    ("expr_context", &["Load", "Store", "Del"]),
    ("boolop", &["And", "Or"]),
    (
        "operator",
        &[
            "Add", "Sub", "Mult", "MatMult", "Div", "Mod", "Pow", "LShift", "RShift", "BitOr",
            "BitXor", "BitAnd", "FloorDiv",
        ],
    ),
    ("unaryop", &["Invert", "Not", "UAdd", "USub"]),
    (
        "cmpop",
        &[
            "Eq", "NotEq", "Lt", "LtE", "Gt", "GtE", "Is", "IsNot", "In", "NotIn",
        ],
    ),
];

const LOCATION_ATTRS: [&str; 4] = ["lineno", "col_offset", "end_lineno", "end_col_offset"];

/// CPython's recursion budget for tree conversion
/// (`Py_GetRecursionLimit() * COMPILER_STACK_FRAME_SCALE`).
const MAX_DEPTH: usize = 3000;

/// Sum types whose members carry `lineno`/`col_offset`/... attributes.
fn is_located_sum(ty: &str) -> bool {
    matches!(
        ty,
        "stmt" | "expr" | "excepthandler" | "pattern" | "type_param"
    )
}

/// Product types that carry location attributes.
fn is_located_product(ty: &str) -> bool {
    matches!(ty, "arg" | "keyword" | "alias")
}

struct FieldKind<'a> {
    ty: &'a str,
    list: bool,
    optional: bool,
}

fn parse_kind(kind: &str) -> FieldKind<'_> {
    let mut ty = kind;
    let mut list = false;
    let mut optional = false;
    loop {
        if let Some(rest) = ty.strip_suffix('?') {
            optional = true;
            ty = rest;
        } else if let Some(rest) = ty.strip_suffix('*') {
            list = true;
            ty = rest;
        } else {
            break;
        }
    }
    FieldKind { ty, list, optional }
}

type NodeEntry = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

fn node_spec(class: &str) -> Option<&'static NodeEntry> {
    NODES.iter().find(|(name, _, _)| *name == class)
}

fn type_error(msg: String) -> PyError {
    PyError::named("TypeError", msg)
}

fn value_error(msg: String) -> PyError {
    PyError::named("ValueError", msg)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Load,
    Store,
    Del,
}

impl Ctx {
    fn name(self) -> &'static str {
        match self {
            Ctx::Load => "Load",
            Ctx::Store => "Store",
            Ctx::Del => "Del",
        }
    }
}

struct Checker<'a> {
    interp: &'a mut Interpreter,
    state: AstState,
    depth: usize,
}

/// Check the tree handed to `compile()` the way CPython does and return the
/// first error it would raise.  `root` is already known to be the `mod` node
/// that `mode` requires.
pub(super) fn validate_for_compile(
    interp: &mut Interpreter,
    root: &Value,
    mode: &str,
) -> Result<()> {
    let class = match mode {
        "exec" => "Module",
        "eval" => "Expression",
        "single" => "Interactive",
        _ => return Ok(()),
    };
    let state = current_state()?;
    let mut checker = Checker {
        interp,
        state,
        depth: 0,
    };
    let Some((_, _, fields)) = node_spec(class) else {
        return Ok(());
    };
    let values = checker.conv_fields(root, class, fields)?;
    checker.check_required(class, fields, &values)?;
    match class {
        "Expression" => {
            let body = checker.field(root, "body")?;
            checker.validate_expr(&body, Ctx::Load)
        }
        _ => {
            let body = checker.seq(root, "body")?;
            checker.validate_stmts(&body)
        }
    }
}

// ── Pass 1: `obj2ast_*` ──────────────────────────────────────────────────────

impl Checker<'_> {
    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return Err(PyError::named(
                "RecursionError",
                "maximum recursion depth exceeded during ast construction".to_string(),
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn repr(&mut self, v: &Value) -> Result<String> {
        render_value_repr(self.interp, v)
    }

    fn expected_some_sort(&mut self, ty: &str, v: &Value) -> PyError {
        match self.repr(v) {
            Ok(r) => type_error(format!("expected some sort of {ty}, but got {r}")),
            Err(e) => e,
        }
    }

    /// `obj2ast_int`: `PyLong_Check` and the C `int` range.
    fn check_int(&mut self, v: &Value) -> Result<()> {
        match v.kind() {
            ValueKind::Bool(_) => Ok(()),
            ValueKind::Int(n) => {
                if i32::try_from(n).is_ok() {
                    Ok(())
                } else {
                    Err(PyError::named(
                        "OverflowError",
                        "Python int too large to convert to C int".to_string(),
                    ))
                }
            }
            ValueKind::BigInt(_) => Err(PyError::named(
                "OverflowError",
                "Python int too large to convert to C int".to_string(),
            )),
            _ => {
                let r = self.repr(v)?;
                Err(value_error(format!("invalid integer value: {r}")))
            }
        }
    }

    fn conv_value(&mut self, v: &Value, ty: &str) -> Result<()> {
        match ty {
            "identifier" => {
                if v.is_none() || v.as_str().is_some() {
                    Ok(())
                } else {
                    Err(type_error("AST identifier must be of type str".to_string()))
                }
            }
            "string" => {
                if matches!(v.kind(), ValueKind::Str(_) | ValueKind::Bytes(_)) {
                    Ok(())
                } else {
                    Err(type_error("AST string must be of type str".to_string()))
                }
            }
            "int" => self.check_int(v),
            "constant" => Ok(()),
            "mod" | "type_ignore" => self.conv_plain_sum(v, ty),
            _ if is_located_sum(ty) => self.conv_located_sum(v, ty),
            _ => {
                if let Some((_, members)) = ENUM_SUMS.iter().find(|(name, _)| *name == ty) {
                    if members.iter().any(|m| self.state.is_instance_of(v, m)) {
                        return Ok(());
                    }
                    return Err(self.expected_some_sort(ty, v));
                }
                self.conv_product(v, ty)
            }
        }
    }

    /// Sum types whose members carry location attributes (`stmt`, `expr`, ...):
    /// `None` means "absent", the attributes are read before the member is
    /// identified.
    fn conv_located_sum(&mut self, v: &Value, ty: &str) -> Result<()> {
        if v.is_none() {
            return Ok(());
        }
        self.enter()?;
        let result = stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            self.read_attrs(v, ty)?;
            let Some((name, _, fields)) = NODES
                .iter()
                .find(|(name, cat, _)| *cat == ty && self.state.is_instance_of(v, name))
            else {
                return Err(self.expected_some_sort(ty, v));
            };
            let values = self.conv_fields(v, name, fields)?;
            self.check_required(name, fields, &values)
        });
        self.leave();
        result
    }

    /// `mod` / `type_ignore`: fields only, no location attributes.
    fn conv_plain_sum(&mut self, v: &Value, ty: &str) -> Result<()> {
        self.enter()?;
        let result = stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            let Some((name, _, fields)) = NODES
                .iter()
                .find(|(name, cat, _)| *cat == ty && self.state.is_instance_of(v, name))
            else {
                return Err(self.expected_some_sort(ty, v));
            };
            let values = self.conv_fields(v, name, fields)?;
            self.check_required(name, fields, &values)
        });
        self.leave();
        result
    }

    /// Product types are not type-checked: the object only has to expose the
    /// attributes (fields first, then location attributes).
    fn conv_product(&mut self, v: &Value, ty: &str) -> Result<()> {
        let Some((name, _, fields)) = node_spec(ty) else {
            return Ok(());
        };
        self.enter()?;
        let result = stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            let values = self.conv_fields(v, name, fields)?;
            if is_located_product(name) {
                self.read_attrs(v, name)?;
            }
            self.check_required(name, fields, &values)
        });
        self.leave();
        result
    }

    /// `lineno` / `col_offset` are required; `end_lineno` / `end_col_offset`
    /// fall back to them when absent or `None` (except for patterns and type
    /// parameters, whose end positions are required too).
    fn read_attrs(&mut self, v: &Value, label: &str) -> Result<()> {
        let required = if matches!(label, "pattern" | "type_param") {
            4
        } else {
            2
        };
        for (index, name) in LOCATION_ATTRS.iter().enumerate() {
            match try_getattr(self.interp, v, name)? {
                None if index < required => {
                    return Err(type_error(format!(
                        "required field \"{name}\" missing from {label}"
                    )));
                }
                None => {}
                Some(val) if index >= required && val.is_none() => {}
                Some(val) => self.check_int(&val)?,
            }
        }
        Ok(())
    }

    /// Convert every declared field of `class` in declaration order.  Missing
    /// sequences read as empty; other required fields must be present.
    fn conv_fields(
        &mut self,
        v: &Value,
        class: &str,
        fields: &[(&str, &str)],
    ) -> Result<Vec<Option<Value>>> {
        let mut out = Vec::with_capacity(fields.len());
        for (field, kind) in fields {
            let k = parse_kind(kind);
            let Some(val) = try_getattr(self.interp, v, field)? else {
                if k.list || k.optional {
                    out.push(None);
                    continue;
                }
                return Err(type_error(format!(
                    "required field \"{field}\" missing from {class}"
                )));
            };
            if k.optional && val.is_none() {
                out.push(None);
                continue;
            }
            if k.list {
                if !is_python_list(&val) {
                    return Err(type_error(format!(
                        "{class} field \"{field}\" must be a list, not a {}",
                        value_type_name_str(&val)
                    )));
                }
                for item in extract_list_items(self.interp, &val)? {
                    self.conv_value(&item, k.ty)?;
                }
            } else {
                self.conv_value(&val, k.ty)?;
            }
            out.push(Some(val));
        }
        Ok(out)
    }

    /// The `_PyAST_*` constructors refuse a required pointer field that
    /// converted to `NULL` (i.e. `None`).
    fn check_required(
        &mut self,
        class: &str,
        fields: &[(&str, &str)],
        values: &[Option<Value>],
    ) -> Result<()> {
        for ((field, kind), val) in fields.iter().zip(values) {
            let k = parse_kind(kind);
            if k.optional || k.list {
                continue;
            }
            if (k.ty == "identifier" || is_located_sum(k.ty))
                && val.as_ref().is_none_or(Value::is_none)
            {
                return Err(value_error(format!(
                    "field '{field}' is required for {class}"
                )));
            }
        }
        Ok(())
    }
}

// ── Pass 2: `_PyAST_Validate` ────────────────────────────────────────────────

impl Checker<'_> {
    fn field(&mut self, v: &Value, name: &str) -> Result<Value> {
        Ok(try_getattr(self.interp, v, name)?.unwrap_or_else(Value::none))
    }

    /// A sequence field; absent reads as empty (after pass 1 it is a list).
    fn seq(&mut self, v: &Value, name: &str) -> Result<Vec<Value>> {
        let val = self.field(v, name)?;
        if val.is_none() {
            return Ok(Vec::new());
        }
        extract_list_items(self.interp, &val)
    }

    fn int(&mut self, v: &Value, name: &str) -> Result<Option<i64>> {
        Ok(self.field(v, name)?.as_int())
    }

    /// Name of the concrete member of `ty` that `v` is.
    fn member(&self, v: &Value, ty: &str) -> &'static str {
        NODES
            .iter()
            .find(|(name, cat, _)| *cat == ty && self.state.is_instance_of(v, name))
            .map_or("", |entry| entry.0)
    }

    fn ctx_of(&self, v: &Value) -> Ctx {
        if self.state.is_instance_of(v, "Store") {
            Ctx::Store
        } else if self.state.is_instance_of(v, "Del") {
            Ctx::Del
        } else {
            Ctx::Load
        }
    }

    /// `VALIDATE_POSITIONS`.
    fn validate_positions(&mut self, node: &Value) -> Result<()> {
        let lineno = self.int(node, "lineno")?.unwrap_or(0);
        let col = self.int(node, "col_offset")?.unwrap_or(0);
        let end_lineno = self.int(node, "end_lineno")?.unwrap_or(lineno);
        let end_col = self.int(node, "end_col_offset")?.unwrap_or(col);
        if lineno > end_lineno {
            return Err(value_error(format!(
                "AST node line range ({lineno}, {end_lineno}) is not valid"
            )));
        }
        if (lineno < 0 && end_lineno != lineno) || (col < 0 && col != end_col) {
            return Err(value_error(format!(
                "AST node column range ({col}, {end_col}) for line range ({lineno}, {end_lineno}) is not valid"
            )));
        }
        if lineno == end_lineno && col > end_col {
            return Err(value_error(format!(
                "line {lineno}, column {col}-{end_col} is not a valid range"
            )));
        }
        Ok(())
    }

    fn validate_name(&mut self, name: &Value) -> Result<()> {
        if let Some(s) = name.as_str()
            && matches!(s, "None" | "True" | "False")
        {
            return Err(value_error(format!(
                "identifier field can't represent '{s}' constant"
            )));
        }
        Ok(())
    }

    fn validate_nonempty(&mut self, items: &[Value], what: &str, owner: &str) -> Result<()> {
        if items.is_empty() {
            return Err(value_error(format!("empty {what} on {owner}")));
        }
        Ok(())
    }

    fn validate_body(&mut self, items: &[Value], owner: &str) -> Result<()> {
        self.validate_nonempty(items, "body", owner)?;
        self.validate_stmts(items)
    }

    fn validate_stmts(&mut self, items: &[Value]) -> Result<()> {
        for item in items {
            if item.is_none() {
                return Err(value_error("None disallowed in statement list".to_string()));
            }
            self.validate_stmt(item)?;
        }
        Ok(())
    }

    fn validate_exprs(&mut self, items: &[Value], ctx: Ctx, null_ok: bool) -> Result<()> {
        for item in items {
            if item.is_none() {
                if null_ok {
                    continue;
                }
                return Err(value_error(
                    "None disallowed in expression list".to_string(),
                ));
            }
            self.validate_expr(item, ctx)?;
        }
        Ok(())
    }

    fn validate_opt_expr(&mut self, v: &Value, name: &str, ctx: Ctx) -> Result<()> {
        let e = self.field(v, name)?;
        if e.is_none() {
            Ok(())
        } else {
            self.validate_expr(&e, ctx)
        }
    }

    fn validate_req_expr(&mut self, v: &Value, name: &str, ctx: Ctx) -> Result<()> {
        let e = self.field(v, name)?;
        self.validate_expr(&e, ctx)
    }

    fn validate_assignlist(&mut self, v: &Value, ctx: Ctx) -> Result<()> {
        let targets = self.seq(v, "targets")?;
        self.validate_nonempty(
            &targets,
            "targets",
            if ctx == Ctx::Del { "Delete" } else { "Assign" },
        )?;
        self.validate_exprs(&targets, ctx, false)
    }

    fn validate_withitems(&mut self, items: &[Value]) -> Result<()> {
        for item in items {
            self.validate_req_expr(item, "context_expr", Ctx::Load)?;
            self.validate_opt_expr(item, "optional_vars", Ctx::Store)?;
        }
        Ok(())
    }

    fn validate_keywords(&mut self, items: &[Value]) -> Result<()> {
        for kw in items {
            self.validate_req_expr(kw, "value", Ctx::Load)?;
        }
        Ok(())
    }

    fn validate_arg(&mut self, arg: &Value) -> Result<()> {
        self.validate_positions(arg)?;
        self.validate_opt_expr(arg, "annotation", Ctx::Load)
    }

    fn validate_args(&mut self, items: &[Value]) -> Result<()> {
        for arg in items {
            self.validate_arg(arg)?;
        }
        Ok(())
    }

    fn validate_arguments(&mut self, args: &Value) -> Result<()> {
        let posonly = self.seq(args, "posonlyargs")?;
        let positional = self.seq(args, "args")?;
        self.validate_args(&posonly)?;
        self.validate_args(&positional)?;
        let vararg = self.field(args, "vararg")?;
        if !vararg.is_none() {
            self.validate_arg(&vararg)?;
        }
        let kwonly = self.seq(args, "kwonlyargs")?;
        self.validate_args(&kwonly)?;
        let kwarg = self.field(args, "kwarg")?;
        if !kwarg.is_none() {
            self.validate_arg(&kwarg)?;
        }
        let defaults = self.seq(args, "defaults")?;
        if defaults.len() > posonly.len() + positional.len() {
            return Err(value_error(
                "more positional defaults than args on arguments".to_string(),
            ));
        }
        let kw_defaults = self.seq(args, "kw_defaults")?;
        if kw_defaults.len() != kwonly.len() {
            return Err(value_error(
                "length of kwonlyargs is not the same as kw_defaults on arguments".to_string(),
            ));
        }
        self.validate_exprs(&defaults, Ctx::Load, false)?;
        self.validate_exprs(&kw_defaults, Ctx::Load, true)
    }

    fn validate_comprehension(&mut self, gens: &[Value]) -> Result<()> {
        if gens.is_empty() {
            return Err(value_error("comprehension with no generators".to_string()));
        }
        for comp in gens {
            self.validate_req_expr(comp, "target", Ctx::Store)?;
            self.validate_req_expr(comp, "iter", Ctx::Load)?;
            let ifs = self.seq(comp, "ifs")?;
            self.validate_exprs(&ifs, Ctx::Load, false)?;
        }
        Ok(())
    }

    fn validate_type_params(&mut self, items: &[Value]) -> Result<()> {
        for tp in items {
            if tp.is_none() {
                continue;
            }
            self.validate_positions(tp)?;
            let name = self.field(tp, "name")?;
            self.validate_name(&name)?;
            if self.member(tp, "type_param") == "TypeVar" {
                self.validate_opt_expr(tp, "bound", Ctx::Load)?;
            }
        }
        Ok(())
    }

    fn validate_constant(&mut self, value: &Value) -> Result<()> {
        match value.kind() {
            ValueKind::None
            | ValueKind::Ellipsis
            | ValueKind::Bool(_)
            | ValueKind::Int(_)
            | ValueKind::BigInt(_)
            | ValueKind::Float(_)
            | ValueKind::Complex(_, _)
            | ValueKind::Str(_)
            | ValueKind::Bytes(_) => return Ok(()),
            ValueKind::Tuple(items) => {
                for item in items {
                    self.validate_constant(item)?;
                }
                return Ok(());
            }
            _ => {}
        }
        let ty = value_type_name_str(value);
        if ty == "frozenset" {
            for item in self.interp.collect_iterable(value)? {
                self.validate_constant(&item)?;
            }
            return Ok(());
        }
        Err(type_error(format!("got an invalid type in Constant: {ty}")))
    }

    fn validate_handlers(&mut self, stmt: &Value, owner: &str) -> Result<()> {
        let body = self.seq(stmt, "body")?;
        self.validate_body(&body, owner)?;
        let handlers = self.seq(stmt, "handlers")?;
        let orelse = self.seq(stmt, "orelse")?;
        let finalbody = self.seq(stmt, "finalbody")?;
        if handlers.is_empty() && finalbody.is_empty() {
            return Err(value_error(format!(
                "{owner} has neither except handlers nor finalbody"
            )));
        }
        if handlers.is_empty() && !orelse.is_empty() {
            return Err(value_error(format!(
                "{owner} has orelse but no except handlers"
            )));
        }
        for handler in &handlers {
            self.validate_positions(handler)?;
            self.validate_opt_expr(handler, "type", Ctx::Load)?;
            let hbody = self.seq(handler, "body")?;
            self.validate_body(&hbody, "ExceptHandler")?;
        }
        self.validate_stmts(&finalbody)?;
        self.validate_stmts(&orelse)
    }

    fn validate_stmt(&mut self, stmt: &Value) -> Result<()> {
        self.validate_positions(stmt)?;
        self.enter()?;
        let result = stacker::maybe_grow(64 * 1024, 1024 * 1024, || self.validate_stmt_inner(stmt));
        self.leave();
        result
    }

    fn validate_stmt_inner(&mut self, stmt: &Value) -> Result<()> {
        let kind = self.member(stmt, "stmt");
        match kind {
            "FunctionDef" | "AsyncFunctionDef" => {
                let body = self.seq(stmt, "body")?;
                self.validate_body(&body, kind)?;
                let tps = self.seq(stmt, "type_params")?;
                self.validate_type_params(&tps)?;
                let args = self.field(stmt, "args")?;
                self.validate_arguments(&args)?;
                let decorators = self.seq(stmt, "decorator_list")?;
                self.validate_exprs(&decorators, Ctx::Load, false)?;
                self.validate_opt_expr(stmt, "returns", Ctx::Load)
            }
            "ClassDef" => {
                let body = self.seq(stmt, "body")?;
                self.validate_body(&body, kind)?;
                let tps = self.seq(stmt, "type_params")?;
                self.validate_type_params(&tps)?;
                let bases = self.seq(stmt, "bases")?;
                self.validate_exprs(&bases, Ctx::Load, false)?;
                let keywords = self.seq(stmt, "keywords")?;
                self.validate_keywords(&keywords)?;
                let decorators = self.seq(stmt, "decorator_list")?;
                self.validate_exprs(&decorators, Ctx::Load, false)
            }
            "Return" => self.validate_opt_expr(stmt, "value", Ctx::Load),
            "Delete" => self.validate_assignlist(stmt, Ctx::Del),
            "Assign" => {
                self.validate_assignlist(stmt, Ctx::Store)?;
                self.validate_req_expr(stmt, "value", Ctx::Load)
            }
            "AugAssign" => {
                self.validate_req_expr(stmt, "target", Ctx::Store)?;
                self.validate_req_expr(stmt, "value", Ctx::Load)
            }
            "AnnAssign" => {
                let target = self.field(stmt, "target")?;
                let simple = self.int(stmt, "simple")?.unwrap_or(0);
                if self.member(&target, "expr") != "Name" && simple != 0 {
                    return Err(value_error(
                        "AnnAssign with simple non-Name target".to_string(),
                    ));
                }
                self.validate_expr(&target, Ctx::Store)?;
                self.validate_opt_expr(stmt, "value", Ctx::Load)?;
                self.validate_req_expr(stmt, "annotation", Ctx::Load)
            }
            "TypeAlias" => {
                let name = self.field(stmt, "name")?;
                if self.member(&name, "expr") != "Name" {
                    return Err(type_error("TypeAlias with non-Name name".to_string()));
                }
                self.validate_expr(&name, Ctx::Store)?;
                let tps = self.seq(stmt, "type_params")?;
                self.validate_type_params(&tps)?;
                self.validate_req_expr(stmt, "value", Ctx::Load)
            }
            "For" | "AsyncFor" => {
                self.validate_req_expr(stmt, "target", Ctx::Store)?;
                self.validate_req_expr(stmt, "iter", Ctx::Load)?;
                let body = self.seq(stmt, "body")?;
                self.validate_body(&body, kind)?;
                let orelse = self.seq(stmt, "orelse")?;
                self.validate_stmts(&orelse)
            }
            "While" | "If" => {
                self.validate_req_expr(stmt, "test", Ctx::Load)?;
                let body = self.seq(stmt, "body")?;
                self.validate_body(&body, kind)?;
                let orelse = self.seq(stmt, "orelse")?;
                self.validate_stmts(&orelse)
            }
            "With" | "AsyncWith" => {
                let items = self.seq(stmt, "items")?;
                self.validate_nonempty(&items, "items", kind)?;
                self.validate_withitems(&items)?;
                let body = self.seq(stmt, "body")?;
                self.validate_body(&body, kind)
            }
            "Raise" => {
                let exc = self.field(stmt, "exc")?;
                let cause = self.field(stmt, "cause")?;
                if !exc.is_none() {
                    self.validate_expr(&exc, Ctx::Load)?;
                    if !cause.is_none() {
                        self.validate_expr(&cause, Ctx::Load)?;
                    }
                } else if !cause.is_none() {
                    return Err(value_error("Raise with cause but no exception".to_string()));
                }
                Ok(())
            }
            "Try" | "TryStar" => self.validate_handlers(stmt, kind),
            "Assert" => {
                self.validate_req_expr(stmt, "test", Ctx::Load)?;
                self.validate_opt_expr(stmt, "msg", Ctx::Load)
            }
            "Import" => {
                let names = self.seq(stmt, "names")?;
                self.validate_nonempty(&names, "names", "Import")
            }
            "ImportFrom" => {
                if self.int(stmt, "level")?.unwrap_or(0) < 0 {
                    return Err(value_error("Negative ImportFrom level".to_string()));
                }
                let names = self.seq(stmt, "names")?;
                self.validate_nonempty(&names, "names", "ImportFrom")
            }
            "Global" | "Nonlocal" => {
                let names = self.seq(stmt, "names")?;
                self.validate_nonempty(&names, "names", kind)
            }
            "Expr" => self.validate_req_expr(stmt, "value", Ctx::Load),
            "Match" => {
                self.validate_req_expr(stmt, "subject", Ctx::Load)?;
                let cases = self.seq(stmt, "cases")?;
                self.validate_nonempty(&cases, "cases", "Match")?;
                for case in &cases {
                    let pattern = self.field(case, "pattern")?;
                    self.validate_pattern(&pattern, false)?;
                    self.validate_opt_expr(case, "guard", Ctx::Load)?;
                    let body = self.seq(case, "body")?;
                    self.validate_body(&body, "match_case")?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn validate_patterns(&mut self, items: &[Value], star_ok: bool) -> Result<()> {
        for pattern in items {
            self.validate_pattern(pattern, star_ok)?;
        }
        Ok(())
    }

    fn validate_pattern_match_value(&mut self, exp: &Value) -> Result<()> {
        self.validate_expr(exp, Ctx::Load)?;
        match self.member(exp, "expr") {
            "Constant" => {
                // Ellipsis and immutable sequences are not allowed; use
                // MatchSingleton for True, False and None.
                let value = self.field(exp, "value")?;
                if matches!(
                    value.kind(),
                    ValueKind::Int(_)
                        | ValueKind::BigInt(_)
                        | ValueKind::Float(_)
                        | ValueKind::Complex(_, _)
                        | ValueKind::Str(_)
                        | ValueKind::Bytes(_)
                ) {
                    Ok(())
                } else {
                    Err(value_error(
                        "unexpected constant inside of a literal pattern".to_string(),
                    ))
                }
            }
            // Attribute lookups and f-strings are always permitted.
            "Attribute" | "JoinedStr" => Ok(()),
            "UnaryOp" => {
                // Negative numbers.
                let op = self.field(exp, "op")?;
                let operand = self.field(exp, "operand")?;
                if self.state.is_instance_of(&op, "USub")
                    && self.member(&operand, "expr") == "Constant"
                {
                    let value = self.field(&operand, "value")?;
                    if matches!(
                        value.kind(),
                        ValueKind::Int(_)
                            | ValueKind::BigInt(_)
                            | ValueKind::Float(_)
                            | ValueKind::Complex(_, _)
                    ) {
                        return Ok(());
                    }
                }
                Err(value_error(
                    "patterns may only match literals and attribute lookups".to_string(),
                ))
            }
            "BinOp" => {
                // Complex literals: `real +/- imag`.
                let left = self.field(exp, "left")?;
                let right = self.field(exp, "right")?;
                let op = self.field(exp, "op")?;
                let real_ok = self.is_real_literal(&left);
                let imag_ok = self.member(&right, "expr") == "Constant"
                    && matches!(
                        self.field(&right, "value")?.kind(),
                        ValueKind::Complex(_, _)
                    );
                if (self.state.is_instance_of(&op, "Add") || self.state.is_instance_of(&op, "Sub"))
                    && real_ok
                    && imag_ok
                {
                    return Ok(());
                }
                Err(value_error(
                    "patterns may only match literals and attribute lookups".to_string(),
                ))
            }
            _ => Err(value_error(
                "patterns may only match literals and attribute lookups".to_string(),
            )),
        }
    }

    /// A (possibly negated) real number literal.
    fn is_real_literal(&mut self, exp: &Value) -> bool {
        let numeric = |v: &Value| {
            matches!(
                v.kind(),
                ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Float(_)
            )
        };
        match self.member(exp, "expr") {
            "Constant" => self
                .field(exp, "value")
                .map(|v| numeric(&v))
                .unwrap_or(false),
            "UnaryOp" => {
                let op = self.field(exp, "op");
                let operand = self.field(exp, "operand");
                match (op, operand) {
                    (Ok(op), Ok(operand)) => {
                        self.state.is_instance_of(&op, "USub")
                            && self.member(&operand, "expr") == "Constant"
                            && self
                                .field(&operand, "value")
                                .map(|v| numeric(&v))
                                .unwrap_or(false)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn validate_pattern(&mut self, pattern: &Value, star_ok: bool) -> Result<()> {
        self.validate_positions(pattern)?;
        self.enter()?;
        let result = stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            self.validate_pattern_inner(pattern, star_ok)
        });
        self.leave();
        result
    }

    fn validate_pattern_inner(&mut self, pattern: &Value, star_ok: bool) -> Result<()> {
        let kind = self.member(pattern, "pattern");
        match kind {
            "MatchValue" => {
                let value = self.field(pattern, "value")?;
                self.validate_pattern_match_value(&value)
            }
            "MatchSingleton" => {
                let value = self.field(pattern, "value")?;
                if matches!(value.kind(), ValueKind::None | ValueKind::Bool(_)) {
                    Ok(())
                } else {
                    Err(value_error(
                        "MatchSingleton can only contain True, False and None".to_string(),
                    ))
                }
            }
            "MatchSequence" => {
                let patterns = self.seq(pattern, "patterns")?;
                self.validate_patterns(&patterns, true)
            }
            "MatchMapping" => {
                let keys = self.seq(pattern, "keys")?;
                let patterns = self.seq(pattern, "patterns")?;
                if keys.len() != patterns.len() {
                    return Err(value_error(
                        "MatchMapping doesn't have the same number of keys as patterns".to_string(),
                    ));
                }
                let rest = self.field(pattern, "rest")?;
                if !rest.is_none() {
                    self.validate_name(&rest)?;
                }
                for key in &keys {
                    if key.is_none() {
                        return Err(value_error(
                            "None disallowed in expression list".to_string(),
                        ));
                    }
                    self.validate_expr(key, Ctx::Load)?;
                    let key_kind = self.member(key, "expr");
                    let literal_ok = match key_kind {
                        "Constant" => {
                            let value = self.field(key, "value")?;
                            matches!(
                                value.kind(),
                                ValueKind::None
                                    | ValueKind::Bool(_)
                                    | ValueKind::Int(_)
                                    | ValueKind::BigInt(_)
                                    | ValueKind::Float(_)
                                    | ValueKind::Complex(_, _)
                                    | ValueKind::Str(_)
                                    | ValueKind::Bytes(_)
                            )
                        }
                        "Attribute" | "UnaryOp" | "BinOp" | "JoinedStr" => true,
                        _ => false,
                    };
                    if !literal_ok {
                        return Err(value_error("can't use value as a mapping key".to_string()));
                    }
                }
                self.validate_patterns(&patterns, false)
            }
            "MatchClass" => {
                let attrs = self.seq(pattern, "kwd_attrs")?;
                let kwd_patterns = self.seq(pattern, "kwd_patterns")?;
                if attrs.len() != kwd_patterns.len() {
                    return Err(value_error(
                        "MatchClass doesn't have the same number of keyword attributes as patterns"
                            .to_string(),
                    ));
                }
                let cls = self.field(pattern, "cls")?;
                self.validate_expr(&cls, Ctx::Load)?;
                let mut cur = cls;
                loop {
                    match self.member(&cur, "expr") {
                        "Name" => break,
                        "Attribute" => cur = self.field(&cur, "value")?,
                        _ => {
                            return Err(value_error(
                                "MatchClass cls field can only contain Name or Attribute nodes."
                                    .to_string(),
                            ));
                        }
                    }
                }
                for attr in &attrs {
                    self.validate_name(attr)?;
                }
                let patterns = self.seq(pattern, "patterns")?;
                self.validate_patterns(&patterns, false)?;
                self.validate_patterns(&kwd_patterns, false)
            }
            "MatchStar" => {
                if !star_ok {
                    return Err(value_error("can't use MatchStar here".to_string()));
                }
                let name = self.field(pattern, "name")?;
                if !name.is_none() {
                    self.validate_name(&name)?;
                }
                Ok(())
            }
            "MatchAs" => {
                let name = self.field(pattern, "name")?;
                if !name.is_none() {
                    self.validate_name(&name)?;
                }
                let inner = self.field(pattern, "pattern")?;
                if inner.is_none() {
                    return Ok(());
                }
                if name.is_none() {
                    return Err(value_error(
                        "MatchAs must specify a target name if a pattern is given".to_string(),
                    ));
                }
                self.validate_pattern(&inner, false)
            }
            "MatchOr" => {
                let patterns = self.seq(pattern, "patterns")?;
                if patterns.len() < 2 {
                    return Err(value_error(
                        "MatchOr requires at least 2 patterns".to_string(),
                    ));
                }
                self.validate_patterns(&patterns, false)
            }
            _ => Ok(()),
        }
    }

    fn validate_expr(&mut self, exp: &Value, ctx: Ctx) -> Result<()> {
        self.validate_positions(exp)?;
        self.enter()?;
        let result = stacker::maybe_grow(64 * 1024, 1024 * 1024, || {
            self.validate_expr_inner(exp, ctx)
        });
        self.leave();
        result
    }

    fn validate_expr_inner(&mut self, exp: &Value, ctx: Ctx) -> Result<()> {
        let kind = self.member(exp, "expr");
        // First the expression context.
        match kind {
            "Attribute" | "Subscript" | "Starred" | "Name" | "List" | "Tuple" => {
                if kind == "Name" {
                    let id = self.field(exp, "id")?;
                    self.validate_name(&id)?;
                }
                let actual = {
                    let c = self.field(exp, "ctx")?;
                    self.ctx_of(&c)
                };
                if actual != ctx {
                    return Err(value_error(format!(
                        "expression must have {} context but has {} instead",
                        ctx.name(),
                        actual.name()
                    )));
                }
            }
            _ => {
                if ctx != Ctx::Load {
                    return Err(value_error(format!(
                        "expression which can't be assigned to in {} context",
                        ctx.name()
                    )));
                }
            }
        }
        // Then the expression itself.
        match kind {
            "BoolOp" => {
                let values = self.seq(exp, "values")?;
                if values.len() < 2 {
                    return Err(value_error("BoolOp with less than 2 values".to_string()));
                }
                self.validate_exprs(&values, Ctx::Load, false)
            }
            "BinOp" => {
                self.validate_req_expr(exp, "left", Ctx::Load)?;
                self.validate_req_expr(exp, "right", Ctx::Load)
            }
            "UnaryOp" => self.validate_req_expr(exp, "operand", Ctx::Load),
            "Lambda" => {
                let args = self.field(exp, "args")?;
                self.validate_arguments(&args)?;
                self.validate_req_expr(exp, "body", Ctx::Load)
            }
            "IfExp" => {
                self.validate_req_expr(exp, "test", Ctx::Load)?;
                self.validate_req_expr(exp, "body", Ctx::Load)?;
                self.validate_req_expr(exp, "orelse", Ctx::Load)
            }
            "Dict" => {
                let keys = self.seq(exp, "keys")?;
                let values = self.seq(exp, "values")?;
                if keys.len() != values.len() {
                    return Err(value_error(
                        "Dict doesn't have the same number of keys as values".to_string(),
                    ));
                }
                // `None` keys are `**` unpackings.
                self.validate_exprs(&keys, Ctx::Load, true)?;
                self.validate_exprs(&values, Ctx::Load, false)
            }
            "Set" => {
                let elts = self.seq(exp, "elts")?;
                self.validate_exprs(&elts, Ctx::Load, false)
            }
            "ListComp" | "SetComp" | "GeneratorExp" => {
                let gens = self.seq(exp, "generators")?;
                self.validate_comprehension(&gens)?;
                self.validate_req_expr(exp, "elt", Ctx::Load)
            }
            "DictComp" => {
                let gens = self.seq(exp, "generators")?;
                self.validate_comprehension(&gens)?;
                self.validate_req_expr(exp, "key", Ctx::Load)?;
                self.validate_req_expr(exp, "value", Ctx::Load)
            }
            "Yield" => self.validate_opt_expr(exp, "value", Ctx::Load),
            "YieldFrom" | "Await" => self.validate_req_expr(exp, "value", Ctx::Load),
            "Compare" => {
                let comparators = self.seq(exp, "comparators")?;
                let ops = self.seq(exp, "ops")?;
                if comparators.is_empty() {
                    return Err(value_error("Compare with no comparators".to_string()));
                }
                if comparators.len() != ops.len() {
                    return Err(value_error(
                        "Compare has a different number of comparators and operands".to_string(),
                    ));
                }
                self.validate_exprs(&comparators, Ctx::Load, false)?;
                self.validate_req_expr(exp, "left", Ctx::Load)
            }
            "Call" => {
                self.validate_req_expr(exp, "func", Ctx::Load)?;
                let args = self.seq(exp, "args")?;
                self.validate_exprs(&args, Ctx::Load, false)?;
                let keywords = self.seq(exp, "keywords")?;
                self.validate_keywords(&keywords)
            }
            "Constant" => {
                let value = self.field(exp, "value")?;
                self.validate_constant(&value)
            }
            "JoinedStr" => {
                let values = self.seq(exp, "values")?;
                self.validate_exprs(&values, Ctx::Load, false)
            }
            "FormattedValue" => {
                self.validate_req_expr(exp, "value", Ctx::Load)?;
                self.validate_opt_expr(exp, "format_spec", Ctx::Load)
            }
            "Attribute" => self.validate_req_expr(exp, "value", Ctx::Load),
            "Subscript" => {
                self.validate_req_expr(exp, "value", Ctx::Load)?;
                self.validate_req_expr(exp, "slice", Ctx::Load)
            }
            "Starred" => self.validate_req_expr(exp, "value", ctx),
            "Slice" => {
                self.validate_opt_expr(exp, "lower", Ctx::Load)?;
                self.validate_opt_expr(exp, "upper", Ctx::Load)?;
                self.validate_opt_expr(exp, "step", Ctx::Load)
            }
            "List" | "Tuple" => {
                let elts = self.seq(exp, "elts")?;
                self.validate_exprs(&elts, ctx, false)
            }
            "NamedExpr" => {
                let target = self.field(exp, "target")?;
                if self.member(&target, "expr") != "Name" {
                    return Err(type_error("NamedExpr target must be a Name".to_string()));
                }
                self.validate_req_expr(exp, "value", Ctx::Load)
            }
            _ => Ok(()),
        }
    }
}

/// What `compile(ast_object)` reads from an absent field.
pub(super) enum MissingDefault {
    None,
    EmptyList,
}

/// CPython's default for an attribute `node` lacks: absent sequences are empty
/// and absent optional fields (or `end_lineno` / `end_col_offset`) are `None`.
pub(super) fn missing_default(node: &Value, field: &str) -> Option<MissingDefault> {
    if matches!(field, "end_lineno" | "end_col_offset") {
        return Some(MissingDefault::None);
    }
    let state = current_state().ok()?;
    for (name, _, fields) in NODES {
        if !state.is_instance_of(node, name) {
            continue;
        }
        for (f, kind) in *fields {
            if *f == field {
                let k = parse_kind(kind);
                return if k.list {
                    Some(MissingDefault::EmptyList)
                } else if k.optional {
                    Some(MissingDefault::None)
                } else {
                    None
                };
            }
        }
    }
    None
}

/// The concrete `ast` class `node` is an instance of (its own class or the
/// nearest AST base), if any.
pub(super) fn canonical_class_name(node: &Value) -> Option<&'static str> {
    let state = current_state().ok()?;
    NODES
        .iter()
        .map(|entry| entry.0)
        .chain(
            ENUM_SUMS
                .iter()
                .flat_map(|(_, members)| members.iter().copied()),
        )
        .find(|name| state.is_instance_of(node, name))
}
