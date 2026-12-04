// `ast` module — 100% native-Rust Python 3.12.3 implementation (issues #3204,
// #3648); there is no Python-source injection.
//
// Components:
// - `ast/parser.rs` + `ast/literals.rs`: Full Python 3.12 recursive-descent
//   parser backed by `tokenize/lexer.rs`, directly materialising `ast.AST`
//   instances with exact UTF-8 byte spans `(lineno, col_offset, end_lineno,
//   end_col_offset)`, `type_comments`, and `type_ignores`.
// - `ast/classes.rs`: Complete CPython 3.12.3 `AST` class hierarchy (all node
//   types including PEP 634 `Match*`, PEP 654 `TryStar`, PEP 695 `TypeAlias`/
//   `TypeVar`/`ParamSpec`/`TypeVarTuple`, legacy `slice`/`Index`/`ExtSlice`,
//   and deprecated `Num`/`Str`/`Bytes`/`NameConstant`/`Ellipsis` via `_ABC`
//   metaclass and module `__getattr__`) cached per-generation in `gil_local!`.
// - `ast/helpers.rs`: `parse`, `literal_eval`, `dump`, `copy_location`,
//   `fix_missing_locations`, `increment_lineno`, lazy generators
//   `iter_fields`/`iter_child_nodes`/`walk`, `get_docstring`,
//   `get_source_segment`, `NodeVisitor`, `NodeTransformer`, and `main`.
// - `ast/unparse.rs`: Full CPython 3.12.3 `_Unparser` and `unparse`.
// - `ast/docs.rs`: CPython 3.12.3 docstrings.
//
// Reference: <https://docs.python.org/3.12/library/ast.html>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexMap;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{PyStr, PyValue, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyModule, Value, ValueKind};

#[path = "ast/classes.rs"]
mod classes;
#[path = "ast/docs.rs"]
mod docs;
#[path = "ast/helpers.rs"]
mod helpers;
#[path = "ast/literals.rs"]
mod literals;
#[path = "ast/parser.rs"]
mod parser;
#[path = "ast/unparse.rs"]
mod unparse;
#[path = "ast/validate.rs"]
mod validate;

/// `compile(ast_object, ...)`: reject trees CPython's `PyAST_obj2mod` /
/// `PyAST_Validate` refuse (missing required fields or locations, ill-typed
/// fields, malformed shapes) before they are unparsed and compiled.
///
/// Returns the tree unparsed to source text.
pub(crate) fn unparse_for_compile(
    interp: &mut Interpreter,
    root: &Value,
    mode: &str,
) -> Result<String> {
    validate::validate_for_compile(interp, root, mode)?;
    let text = unparse::unparse_lenient(interp, root)?;
    text.as_str()
        .map(str::to_owned)
        .ok_or_else(|| PyError::runtime("ast.unparse() did not return str".to_string()))
}

/// The docstring of a native `ast` callable, by registry key.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// Private internal constructor hooks removed from `dir(ast)` after wiring
/// onto their classes in `post_load_init`.
const INTERNAL_HOOKS: &[&str] = &["_ellipsis_new", "_index_new", "_extslice_new"];

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "PyCF_ONLY_AST" => Value::int(1024),
        "PyCF_TYPE_COMMENTS" => Value::int(4096),
        "PyCF_ALLOW_TOP_LEVEL_AWAIT" => Value::int(8192),
    }

    class AST {
        constants {
            "_fields" => Value::tuple(Vec::new()),
            "_attributes" => Value::tuple(Vec::new()),
            "__match_args__" => Value::tuple(Vec::new()),
        }

        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] args: &[Value],
            #[varkwargs] kwargs: IndexMap<String, Value>,
        ) -> Result<Value> {
            classes::ast_init(_interp, self_val.0, args, kwargs)
        }
    }

    class _ABC {
        fn __instancecheck__(
            #[positional_only] cls: PyValueRef<'_>,
            #[positional_only] instance: PyValue,
        ) -> Result<Value> {
            classes::abc_instancecheck(_interp, cls.0, &instance.0)
        }
    }

    class NodeVisitor {
        fn visit(
            #[positional_only] self_val: PyValueRef<'_>,
            node: PyValue,
        ) -> Result<Value> {
            helpers::visitor_visit(_interp, self_val.0, &node.0)
        }

        fn generic_visit(
            #[positional_only] self_val: PyValueRef<'_>,
            node: PyValue,
        ) -> Result<Value> {
            helpers::visitor_generic_visit(_interp, self_val.0, &node.0)
        }

        fn visit_Constant(
            #[positional_only] self_val: PyValueRef<'_>,
            node: PyValue,
        ) -> Result<Value> {
            helpers::visitor_visit_constant(_interp, self_val.0, &node.0)
        }
    }

    class NodeTransformer("NodeVisitor") {
        fn generic_visit(
            #[positional_only] self_val: PyValueRef<'_>,
            node: PyValue,
        ) -> Result<Value> {
            helpers::transformer_generic_visit(_interp, self_val.0, &node.0)
        }
    }

    class _Unparser("NodeVisitor") {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[keyword_only] #[default(PyValue(Value::bool_(false)))] _avoid_backslashes: PyValue,
        ) -> Result<Value> {
            _interp.assign_attr(self_val.0.clone(), "_source", Value::list(Vec::new()))?;
            _interp.assign_attr(self_val.0.clone(), "_indent", Value::int(0))?;
            _interp.assign_attr(self_val.0.clone(), "_avoid_backslashes", _avoid_backslashes.0)?;
            _interp.assign_attr(self_val.0.clone(), "_in_try_star", Value::bool_(false))?;
            Ok(Value::none())
        }

        fn visit(
            #[positional_only] self_val: PyValueRef<'_>,
            node: PyValue,
        ) -> Result<Value> {
            unparse::unparser_visit_method(_interp, self_val.0, &node.0)
        }
    }

    fn parse(
        source: PyValue,
        #[default(PyValue(Value::string("<unknown>")))] filename: PyValue,
        #[default(PyValue(Value::string("exec")))] mode: PyValue,
        #[keyword_only] #[default(PyValue(Value::bool_(false)))] type_comments: PyValue,
        #[keyword_only] #[default(PyValue(Value::none()))] feature_version: PyValue,
    ) -> Result<Value> {
        helpers::parse_impl(
            _interp,
            &source.0,
            &filename.0,
            &mode.0,
            &type_comments.0,
            &feature_version.0,
        )
    }

    fn literal_eval(node_or_string: PyValue) -> Result<Value> {
        helpers::literal_eval_impl(_interp, &node_or_string.0)
    }

    fn dump(
        node: PyValue,
        #[default(PyValue(Value::bool_(true)))] annotate_fields: PyValue,
        #[default(PyValue(Value::bool_(false)))] include_attributes: PyValue,
        #[keyword_only] #[default(PyValue(Value::none()))] indent: PyValue,
    ) -> Result<Value> {
        helpers::dump_impl(
            _interp,
            &node.0,
            &annotate_fields.0,
            &include_attributes.0,
            &indent.0,
        )
    }

    fn copy_location(new_node: PyValue, old_node: PyValue) -> Result<Value> {
        helpers::copy_location_impl(_interp, &new_node.0, &old_node.0)
    }

    fn fix_missing_locations(node: PyValue) -> Result<Value> {
        helpers::fix_missing_locations_impl(_interp, &node.0)
    }

    fn increment_lineno(
        node: PyValue,
        #[default(PyValue(Value::int(1)))] n: PyValue,
    ) -> Result<Value> {
        helpers::increment_lineno_impl(_interp, &node.0, &n.0)
    }

    fn iter_fields(node: PyValue) -> Result<Value> {
        Ok(helpers::iter_fields_gen(node.0))
    }

    fn iter_child_nodes(node: PyValue) -> Result<Value> {
        Ok(helpers::iter_child_nodes_gen(node.0))
    }

    fn get_docstring(
        node: PyValue,
        #[default(PyValue(Value::bool_(true)))] clean: PyValue,
    ) -> Result<Value> {
        helpers::get_docstring_impl(_interp, &node.0, &clean.0)
    }

    fn get_source_segment(
        source: PyValue,
        node: PyValue,
        #[keyword_only] #[default(PyValue(Value::bool_(false)))] padded: PyValue,
    ) -> Result<Value> {
        helpers::get_source_segment_impl(_interp, &source.0, &node.0, &padded.0)
    }

    fn walk(node: PyValue) -> Result<Value> {
        Ok(helpers::walk_gen(node.0))
    }

    fn unparse(ast_obj: PyValue) -> Result<Value> {
        unparse::unparse_impl(_interp, &ast_obj.0)
    }

    fn main() -> Result<Value> {
        helpers::main_impl(_interp)
    }

    fn __getattr__(name: PyStr<'_>) -> Result<Value> {
        classes::module_getattr(_interp, &name.0)
    }

    // ── Deprecated property accessors & legacy constructors ──────────────────

    fn _n_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
        classes::emit_value_alias_deprecated(_interp, "n")?;
        _interp.get_attr(self_val.0, "value")
    }

    fn _n_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
        classes::emit_value_alias_deprecated(_interp, "n")?;
        _interp.assign_attr(self_val.0.clone(), "value", value.0)?;
        Ok(Value::none())
    }

    fn _s_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
        classes::emit_value_alias_deprecated(_interp, "s")?;
        _interp.get_attr(self_val.0, "value")
    }

    fn _s_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
        classes::emit_value_alias_deprecated(_interp, "s")?;
        _interp.assign_attr(self_val.0.clone(), "value", value.0)?;
        Ok(Value::none())
    }

    fn _dims_getter(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
        _interp.get_attr(self_val.0, "elts")
    }

    fn _dims_setter(#[positional_only] self_val: PyValueRef<'_>, value: PyValue) -> Result<Value> {
        _interp.assign_attr(self_val.0.clone(), "elts", value.0)?;
        Ok(Value::none())
    }

    fn _new(
        #[positional_only] cls: PyValueRef<'_>,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        classes::legacy_const_new(_interp, cls.0, args, kwargs)
    }

    fn _ellipsis_new(
        #[positional_only] cls: PyValueRef<'_>,
        #[varargs] args: &[Value],
        #[varkwargs] kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        classes::legacy_ellipsis_new(_interp, cls.0, args, kwargs)
    }

    fn _index_new(
        #[positional_only] _cls: PyValueRef<'_>,
        value: PyValue,
        #[varkwargs] _kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        classes::legacy_index_new(&value.0)
    }

    fn _extslice_new(
        #[positional_only] _cls: PyValueRef<'_>,
        #[default(PyValue(Value::tuple(Vec::new())))] dims: PyValue,
        #[varkwargs] kwargs: IndexMap<String, Value>,
    ) -> Result<Value> {
        classes::legacy_extslice_new(_interp, &dims.0, kwargs)
    }
}

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<classes::ClassRc> {
    match module.borrow().attrs.get(name).map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("ast: missing class {name}"))),
    }
}

/// Post-import hook: constructs the complete CPython 3.12.3 AST class
/// hierarchy onto `module`, installs class docstrings, hides internal
/// constructor hooks, and caches the class generation in `gil_local!`.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ast_cls = module_class(module, "AST")?;
    let abc_cls = module_class(module, "_ABC")?;
    let visitor_cls = module_class(module, "NodeVisitor")?;
    let transformer_cls = module_class(module, "NodeTransformer")?;
    let unparser_cls = module_class(module, "_Unparser")?;

    {
        let mut vc = visitor_cls.borrow_mut();
        vc.attrs
            .insert("__doc__".to_string(), Value::string(docs::NODE_VISITOR_DOC));
        vc.bump_mutation_version();
    }
    {
        let mut tc = transformer_cls.borrow_mut();
        tc.attrs.insert(
            "__doc__".to_string(),
            Value::string(docs::NODE_TRANSFORMER_DOC),
        );
        tc.bump_mutation_version();
    }
    {
        let mut uc = unparser_cls.borrow_mut();
        uc.attrs
            .insert("__doc__".to_string(), Value::string(docs::UNPARSER_DOC));
        uc.bump_mutation_version();
    }

    classes::init_ast_classes(module, ast_cls, abc_cls)?;

    {
        let mut mod_ref = module.borrow_mut();
        for &hook in INTERNAL_HOOKS {
            mod_ref.attrs.shift_remove(hook);
        }
    }

    Ok(())
}
