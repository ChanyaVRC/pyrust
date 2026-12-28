//! Native Rust port of CPython 3.12.3's `ast._Unparser` and `ast.unparse`.
//!
//! Preserves CPython's exact precedence table (`_Precedence`), quote selection
//! (`_str_literal_helper`), f-string rendering (`JoinedStr`/`FormattedValue`),
//! docstrings, PEP 634 `match`/`case`, PEP 654 `try`/`except*`, PEP 695 type
//! parameters & `TypeAlias`, and type comments/ignores.

use std::collections::HashMap;
use std::rc::Rc;

use pyrust_core::{cesu8_codepoints, cp_is_printable};

use crate::error::{PyError, Result};
use crate::interpreter::{
    Interpreter, extract_str_value, is_str_or_str_subclass, render_value_repr, value_type_name_str,
};
use crate::value::{Value, ValueKind};

use super::classes::{AstState, current_state};
use super::helpers::try_getattr;

const INFSTR: &str = "1e309";
const MULTI_QUOTES: &[&str] = &["\"\"\"", "'''"];
const ALL_QUOTES: &[&str] = &["'", "\"", "\"\"\"", "'''"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum Prec {
    NamedExpr = 1,
    Tuple = 2,
    Yield = 3,
    Test = 4,
    Or = 5,
    And = 6,
    Not = 7,
    Cmp = 8,
    Expr = 9, // BOR = EXPR
    Bxor = 10,
    Band = 11,
    Shift = 12,
    Arith = 13,
    Term = 14,
    Factor = 15,
    Power = 16,
    Await = 17,
    Atom = 18,
}

impl Prec {
    const fn next(self) -> Self {
        match self {
            Prec::NamedExpr => Prec::Tuple,
            Prec::Tuple => Prec::Yield,
            Prec::Yield => Prec::Test,
            Prec::Test => Prec::Or,
            Prec::Or => Prec::And,
            Prec::And => Prec::Not,
            Prec::Not => Prec::Cmp,
            Prec::Cmp => Prec::Expr,
            Prec::Expr => Prec::Bxor,
            Prec::Bxor => Prec::Band,
            Prec::Band => Prec::Shift,
            Prec::Shift => Prec::Arith,
            Prec::Arith => Prec::Term,
            Prec::Term => Prec::Factor,
            Prec::Factor => Prec::Power,
            Prec::Power => Prec::Await,
            Prec::Await | Prec::Atom => Prec::Atom,
        }
    }
}

fn node_id(val: &Value) -> usize {
    match val.kind() {
        ValueKind::PyInstance(rc) => Rc::as_ptr(rc) as usize,
        _ => 0,
    }
}

fn list_items(interp: &mut Interpreter, val: &Value) -> Result<Vec<Value>> {
    if let ValueKind::List(l) = val.kind() {
        return Ok(l.iter().cloned().collect());
    }
    if let ValueKind::Tuple(t) = val.kind() {
        return Ok(t.to_vec());
    }
    interp.collect_iterable(val)
}

pyrust_core::gil_local! {
    /// `compile(ast_object)` reads a tree CPython's `PyAST_obj2mod` accepted:
    /// absent sequences are empty and absent optional fields are `None`.
    static LENIENT_MISSING_FIELDS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `node.<attr>`; while compiling an AST object a missing sequence/optional
/// field reads as its CPython default instead of raising `AttributeError`.
fn uattr(interp: &mut Interpreter, node: &Value, attr: &str) -> Result<Value> {
    if !LENIENT_MISSING_FIELDS.with(std::cell::Cell::get) {
        return interp.get_attr(node, attr);
    }
    if let Some(value) = try_getattr(interp, node, attr)? {
        return Ok(value);
    }
    match super::validate::missing_default(node, attr) {
        Some(super::validate::MissingDefault::None) => Ok(Value::none()),
        Some(super::validate::MissingDefault::EmptyList) => Ok(Value::list(Vec::new())),
        None => interp.get_attr(node, attr),
    }
}

fn attr_list(interp: &mut Interpreter, node: &Value, attr: &str) -> Result<Vec<Value>> {
    let val = uattr(interp, node, attr)?;
    list_items(interp, &val)
}

fn attr_truthy(interp: &mut Interpreter, node: &Value, attr: &str) -> Result<bool> {
    let val = uattr(interp, node, attr)?;
    interp.truthy_value(&val)
}

/// While compiling an AST object, spell identifier-valued fields so non-identifier
/// names (`@py_builtins`) survive the unparse → reparse round trip.
fn name_text(attr: &str, text: String) -> String {
    let is_name = matches!(
        attr,
        "name" | "id" | "attr" | "arg" | "asname" | "module" | "rest"
    );
    if is_name && LENIENT_MISSING_FIELDS.with(std::cell::Cell::get) {
        crate::lexer::encode_synthetic_name(&text)
    } else {
        text
    }
}

fn str_attr(interp: &mut Interpreter, node: &Value, attr: &str) -> Result<String> {
    let v = uattr(interp, node, attr)?;
    let text = if is_str_or_str_subclass(&v) {
        extract_str_value(&v)
    } else {
        interp.render_value_as_str(&v)?
    };
    Ok(name_text(attr, text))
}

fn opt_str_attr(interp: &mut Interpreter, node: &Value, attr: &str) -> Result<Option<String>> {
    let Some(v) = try_getattr(interp, node, attr)? else {
        return Ok(None);
    };
    if v.is_none() {
        return Ok(None);
    }
    let text = if is_str_or_str_subclass(&v) {
        extract_str_value(&v)
    } else {
        interp.render_value_as_str(&v)?
    };
    Ok(Some(name_text(attr, text)))
}

fn is_truthy_node(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    if val.is_none() {
        return Ok(false);
    }
    if matches!(val.kind(), ValueKind::PyInstance(_)) {
        return Ok(true);
    }
    interp.truthy_value(val)
}

fn escape_unicode_char(cp: u32, escape_special_whitespace: bool) -> String {
    if !escape_special_whitespace && (cp == 0x0A || cp == 0x09) {
        return char::from_u32(cp).unwrap().to_string();
    }
    if cp == 0x5C || !cp_is_printable(cp) {
        return match cp {
            0x5C => "\\\\".to_string(),
            0x09 => "\\t".to_string(),
            0x0A => "\\n".to_string(),
            0x0D => "\\r".to_string(),
            n if n <= 0xFF => format!("\\x{n:02x}"),
            n if n <= 0xFFFF => format!("\\u{n:04x}"),
            n => format!("\\U{n:08x}"),
        };
    }
    if let Some(c) = char::from_u32(cp) {
        c.to_string()
    } else {
        format!("\\u{cp:04x}")
    }
}

fn str_literal_helper(
    interp: &mut Interpreter,
    string: &str,
    quote_types: &[&'static str],
    escape_special_whitespace: bool,
) -> Result<(String, Vec<&'static str>)> {
    let mut escaped = String::with_capacity(string.len());
    for cp in cesu8_codepoints(string) {
        escaped.push_str(&escape_unicode_char(cp, escape_special_whitespace));
    }

    let mut possible: Vec<&'static str> = quote_types.to_vec();
    if escaped.contains('\n') {
        possible.retain(|q| MULTI_QUOTES.contains(q));
    }
    possible.retain(|q| !escaped.contains(q));

    if possible.is_empty() {
        let repr_str = render_value_repr(interp, &Value::string(string))?;
        let first_ch = repr_str.chars().next().unwrap_or('\'');
        let quote = quote_types
            .iter()
            .copied()
            .find(|q| q.contains(first_ch))
            .unwrap_or(if first_ch == '"' { "\"" } else { "'" });
        let inner = if repr_str.len() >= 2 {
            repr_str[1..repr_str.len() - 1].to_string()
        } else {
            repr_str
        };
        return Ok((inner, vec![quote]));
    }

    if let Some(last_ch) = escaped.chars().last() {
        possible.sort_by_key(|q| q.starts_with(last_ch));
        if possible[0].starts_with(last_ch) {
            let last_len = last_ch.len_utf8();
            let prefix_len = escaped.len() - last_len;
            escaped.insert(prefix_len, '\\');
        }
    }

    Ok((escaped, possible))
}

fn binop_symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "Add" => "+",
        "Sub" => "-",
        "Mult" => "*",
        "MatMult" => "@",
        "Div" => "/",
        "Mod" => "%",
        "LShift" => "<<",
        "RShift" => ">>",
        "BitOr" => "|",
        "BitXor" => "^",
        "BitAnd" => "&",
        "FloorDiv" => "//",
        "Pow" => "**",
        _ => return None,
    })
}

fn binop_prec(sym: &str) -> Prec {
    match sym {
        "+" | "-" => Prec::Arith,
        "*" | "@" | "/" | "%" | "//" => Prec::Term,
        "<<" | ">>" => Prec::Shift,
        "|" => Prec::Expr,
        "^" => Prec::Bxor,
        "&" => Prec::Band,
        "**" => Prec::Power,
        _ => Prec::Atom,
    }
}

fn unop_info(name: &str) -> Option<(&'static str, Prec)> {
    Some(match name {
        "Invert" => ("~", Prec::Factor),
        "Not" => ("not", Prec::Not),
        "UAdd" => ("+", Prec::Factor),
        "USub" => ("-", Prec::Factor),
        _ => return None,
    })
}

fn cmpop_symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "Eq" => "==",
        "NotEq" => "!=",
        "Lt" => "<",
        "LtE" => "<=",
        "Gt" => ">",
        "GtE" => ">=",
        "Is" => "is",
        "IsNot" => "is not",
        "In" => "in",
        "NotIn" => "not in",
        _ => return None,
    })
}

fn boolop_info(name: &str) -> Option<(&'static str, Prec)> {
    Some(match name {
        "And" => ("and", Prec::And),
        "Or" => ("or", Prec::Or),
        _ => return None,
    })
}

pub(super) struct Unparser {
    source: Vec<String>,
    precedences: HashMap<usize, Prec>,
    type_ignores: HashMap<i64, String>,
    indent: usize,
    avoid_backslashes: bool,
    in_try_star: bool,
    /// `compile(ast)`: record the source `lineno` of each output line in `lines`.
    track_lines: bool,
    lines: Vec<u32>,
    pending_line: u32,
}

impl Unparser {
    pub(super) fn new(avoid_backslashes: bool) -> Self {
        Self {
            source: Vec::new(),
            precedences: HashMap::new(),
            type_ignores: HashMap::new(),
            indent: 0,
            avoid_backslashes,
            in_try_star: false,
            track_lines: false,
            lines: vec![1],
            pending_line: 0,
        }
    }

    fn write(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.track_lines {
            let carry = self.lines.last().copied().unwrap_or(1);
            self.lines
                .extend(std::iter::repeat_n(carry, text.matches('\n').count()));
        }
        self.source.push(text);
    }

    /// The next `fill` starts a line that belongs to `node`'s source line.
    fn mark_line(&mut self, interp: &mut Interpreter, node: &Value) -> Result<()> {
        if self.track_lines
            && let Some(n) = try_getattr(interp, node, "lineno")?.and_then(|v| v.as_int())
            && n > 0
        {
            self.pending_line = n as u32;
        }
        Ok(())
    }

    fn maybe_newline(&mut self) {
        if !self.source.is_empty() {
            self.write("\n");
        }
    }

    fn fill(&mut self, text: &str) {
        self.maybe_newline();
        if self.pending_line != 0
            && let Some(line) = self.lines.last_mut()
        {
            *line = std::mem::take(&mut self.pending_line);
        }
        let mut line = "    ".repeat(self.indent);
        line.push_str(text);
        self.write(line);
    }

    fn get_precedence(&self, node: &Value) -> Prec {
        self.precedences
            .get(&node_id(node))
            .copied()
            .unwrap_or(Prec::Test)
    }

    fn set_precedence(&mut self, prec: Prec, node: &Value) {
        self.precedences.insert(node_id(node), prec);
    }

    fn with_parens(&mut self, needed: bool, f: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        if needed {
            self.write("(");
        }
        f(self)?;
        if needed {
            self.write(")");
        }
        Ok(())
    }

    fn require_parens(
        &mut self,
        prec: Prec,
        node: &Value,
        f: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        let needed = self.get_precedence(node) > prec;
        self.with_parens(needed, f)
    }

    fn with_block(
        &mut self,
        extra: Option<&str>,
        f: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        self.write(":");
        if let Some(ex) = extra {
            self.write(ex);
        }
        self.indent += 1;
        let res = f(self);
        self.indent -= 1;
        res
    }

    fn buffered(&mut self, f: impl FnOnce(&mut Self) -> Result<()>) -> Result<Vec<String>> {
        let saved = std::mem::take(&mut self.source);
        let kept_lines = self.lines.len();
        let res = f(self);
        // The caller writes the buffer back, which counts its newlines again.
        self.lines.truncate(kept_lines);
        let buf = std::mem::replace(&mut self.source, saved);
        res?;
        Ok(buf)
    }

    pub(super) fn visit(&mut self, interp: &mut Interpreter, node: &Value) -> Result<String> {
        let state = current_state()?;
        self.source.clear();
        self.traverse_node(interp, &state, node)?;
        Ok(self.source.concat())
    }

    fn traverse_list(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        items: &[Value],
    ) -> Result<()> {
        for item in items {
            self.traverse_node(interp, state, item)?;
        }
        Ok(())
    }

    fn interleave_nodes(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        sep: &str,
        items: &[Value],
    ) -> Result<()> {
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                self.write(sep);
            }
            self.traverse_node(interp, state, item)?;
        }
        Ok(())
    }

    fn items_view_nodes(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        items: &[Value],
    ) -> Result<()> {
        if items.len() == 1 {
            self.traverse_node(interp, state, &items[0])?;
            self.write(",");
        } else {
            self.interleave_nodes(interp, state, ", ", items)?;
        }
        Ok(())
    }

    fn get_raw_docstring(
        &self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<Option<Value>> {
        if !(state.is_instance_of(node, "AsyncFunctionDef")
            || state.is_instance_of(node, "FunctionDef")
            || state.is_instance_of(node, "ClassDef")
            || state.is_instance_of(node, "Module"))
        {
            return Ok(None);
        }
        let body = uattr(interp, node, "body")?;
        let items = list_items(interp, &body)?;
        let Some(first) = items.first() else {
            return Ok(None);
        };
        if !state.is_instance_of(first, "Expr") {
            return Ok(None);
        }
        let val_node = uattr(interp, first, "value")?;
        if state.is_instance_of(&val_node, "Constant") {
            let v = uattr(interp, &val_node, "value")?;
            if is_str_or_str_subclass(&v) {
                return Ok(Some(val_node));
            }
        }
        Ok(None)
    }

    fn get_type_comment(&self, interp: &mut Interpreter, node: &Value) -> Result<Option<String>> {
        if let Some(ln) = try_getattr(interp, node, "lineno")?.and_then(|v| v.as_int())
            && let Some(comment) = self.type_ignores.get(&ln)
        {
            return Ok(Some(format!(" # type: {comment}")));
        }
        if let Some(comment) = opt_str_attr(interp, node, "type_comment")? {
            return Ok(Some(format!(" # type: {comment}")));
        }
        Ok(None)
    }

    fn write_docstring(&mut self, interp: &mut Interpreter, doc_node: &Value) -> Result<()> {
        self.mark_line(interp, doc_node)?;
        self.fill("");
        if let Some(kind) = opt_str_attr(interp, doc_node, "kind")?
            && kind == "u"
        {
            self.write("u");
        }
        let val = uattr(interp, doc_node, "value")?;
        let text = extract_str_value(&val);
        self.write_str_avoiding_backslashes(interp, &text, MULTI_QUOTES)
    }

    fn write_docstring_and_traverse_body(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<()> {
        let body = uattr(interp, node, "body")?;
        let items = list_items(interp, &body)?;
        if let Some(doc) = self.get_raw_docstring(interp, state, node)? {
            self.write_docstring(interp, &doc)?;
            self.traverse_list(interp, state, &items[1..])
        } else {
            self.traverse_list(interp, state, &items)
        }
    }

    fn write_str_avoiding_backslashes(
        &mut self,
        interp: &mut Interpreter,
        text: &str,
        quote_types: &[&'static str],
    ) -> Result<()> {
        let (escaped, quotes) = str_literal_helper(interp, text, quote_types, false)?;
        let q = quotes[0];
        self.write(format!("{q}{escaped}{q}"));
        Ok(())
    }

    fn write_constant(&mut self, interp: &mut Interpreter, val: &Value) -> Result<()> {
        match val.kind() {
            ValueKind::Float(_) | ValueKind::Complex(_, _) => {
                let r = render_value_repr(interp, val)?
                    .replace("inf", INFSTR)
                    .replace("nan", &format!("({INFSTR}-{INFSTR})"));
                self.write(r);
                Ok(())
            }
            ValueKind::Str(_) if self.avoid_backslashes => {
                let s = extract_str_value(val);
                self.write_str_avoiding_backslashes(interp, &s, ALL_QUOTES)
            }
            _ => {
                if self.avoid_backslashes && is_str_or_str_subclass(val) {
                    let s = extract_str_value(val);
                    return self.write_str_avoiding_backslashes(interp, &s, ALL_QUOTES);
                }
                let r = render_value_repr(interp, val)?;
                self.write(r);
                Ok(())
            }
        }
    }

    fn write_constant_tuple_items(
        &mut self,
        interp: &mut Interpreter,
        items: &[Value],
    ) -> Result<()> {
        self.write("(");
        if items.len() == 1 {
            self.write_constant(interp, &items[0])?;
            self.write(",");
        } else {
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    self.write(", ");
                }
                self.write_constant(interp, item)?;
            }
        }
        self.write(")");
        Ok(())
    }

    fn type_params_helper(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<()> {
        let Some(tp_val) = try_getattr(interp, node, "type_params")? else {
            return Ok(());
        };
        if tp_val.is_none() {
            return Ok(());
        }
        let params = list_items(interp, &tp_val)?;
        if !params.is_empty() {
            self.write("[");
            self.interleave_nodes(interp, state, ", ", &params)?;
            self.write("]");
        }
        Ok(())
    }

    fn function_helper(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
        fill_suffix: &str,
    ) -> Result<()> {
        self.maybe_newline();
        let decos = attr_list(interp, node, "decorator_list")?;
        for deco in &decos {
            self.mark_line(interp, deco)?;
            self.fill("@");
            self.traverse_node(interp, state, deco)?;
        }
        let name = str_attr(interp, node, "name")?;
        self.mark_line(interp, node)?;
        self.fill(&format!("{fill_suffix} {name}"));
        self.type_params_helper(interp, state, node)?;
        self.write("(");
        let args = uattr(interp, node, "args")?;
        self.traverse_node(interp, state, &args)?;
        self.write(")");
        let returns = uattr(interp, node, "returns")?;
        if is_truthy_node(interp, &returns)? {
            self.write(" -> ");
            self.traverse_node(interp, state, &returns)?;
        }
        let tc = self.get_type_comment(interp, node)?;
        self.with_block(tc.as_deref(), |u| {
            u.write_docstring_and_traverse_body(interp, state, node)
        })
    }

    fn for_helper(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        prefix: &str,
        node: &Value,
    ) -> Result<()> {
        self.fill(prefix);
        let target = uattr(interp, node, "target")?;
        self.set_precedence(Prec::Tuple, &target);
        self.traverse_node(interp, state, &target)?;
        self.write(" in ");
        let iter_node = uattr(interp, node, "iter")?;
        self.traverse_node(interp, state, &iter_node)?;
        let tc = self.get_type_comment(interp, node)?;
        let body = attr_list(interp, node, "body")?;
        self.with_block(tc.as_deref(), |u| u.traverse_list(interp, state, &body))?;
        let orelse = attr_list(interp, node, "orelse")?;
        if !orelse.is_empty() {
            self.fill("else");
            self.with_block(None, |u| u.traverse_list(interp, state, &orelse))?;
        }
        Ok(())
    }

    fn do_visit_try(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<()> {
        self.fill("try");
        let body = attr_list(interp, node, "body")?;
        self.with_block(None, |u| u.traverse_list(interp, state, &body))?;
        let handlers = attr_list(interp, node, "handlers")?;
        for ex in &handlers {
            self.traverse_node(interp, state, ex)?;
        }
        let orelse = attr_list(interp, node, "orelse")?;
        if !orelse.is_empty() {
            self.fill("else");
            self.with_block(None, |u| u.traverse_list(interp, state, &orelse))?;
        }
        let finalbody = attr_list(interp, node, "finalbody")?;
        if !finalbody.is_empty() {
            self.fill("finally");
            self.with_block(None, |u| u.traverse_list(interp, state, &finalbody))?;
        }
        Ok(())
    }

    fn write_fstring_inner(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
        is_format_spec: bool,
    ) -> Result<()> {
        if state.is_instance_of(node, "JoinedStr") {
            let values = attr_list(interp, node, "values")?;
            for v in &values {
                self.write_fstring_inner(interp, state, v, is_format_spec)?;
            }
            return Ok(());
        }
        if state.is_instance_of(node, "Constant") {
            let v = uattr(interp, node, "value")?;
            if is_str_or_str_subclass(&v) {
                let mut text = extract_str_value(&v).replace('{', "{{").replace('}', "}}");
                if is_format_spec {
                    text = text
                        .replace('\\', "\\\\")
                        .replace('\'', "\\'")
                        .replace('"', "\\\"")
                        .replace('\n', "\\n");
                }
                self.write(text);
                return Ok(());
            }
        }
        if state.is_instance_of(node, "FormattedValue") {
            return self.visit_formatted_value(interp, state, node);
        }
        let r = render_value_repr(interp, node)?;
        Err(PyError::named(
            "ValueError",
            format!("Unexpected node inside JoinedStr, {r}"),
        ))
    }

    fn visit_formatted_value(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<()> {
        self.write("{");
        let inner_node = uattr(interp, node, "value")?;
        let mut inner_unparser = Unparser::new(false);
        inner_unparser.set_precedence(Prec::Test.next(), &inner_node);
        let expr = inner_unparser.visit(interp, &inner_node)?;
        if expr.starts_with('{') {
            self.write(" ");
        }
        self.write(expr);
        let conv = uattr(interp, node, "conversion")?.as_int().unwrap_or(-1);
        if conv != -1
            && let Ok(code) = u32::try_from(conv)
            && let Some(ch) = char::from_u32(code)
        {
            self.write(format!("!{ch}"));
        }
        let format_spec = uattr(interp, node, "format_spec")?;
        if is_truthy_node(interp, &format_spec)? {
            self.write(":");
            self.write_fstring_inner(interp, state, &format_spec, true)?;
        }
        self.write("}");
        Ok(())
    }

    fn visit_joined_str(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<()> {
        self.write("f");
        let values = attr_list(interp, node, "values")?;
        let mut fstring_parts: Vec<(String, bool)> = Vec::with_capacity(values.len());
        for value in &values {
            let buf = self.buffered(|u| u.write_fstring_inner(interp, state, value, false))?;
            let is_const = state.is_instance_of(value, "Constant");
            fstring_parts.push((buf.concat(), is_const));
        }

        let mut new_parts: Vec<String> = Vec::with_capacity(fstring_parts.len());
        let mut quote_types: Vec<&'static str> = ALL_QUOTES.to_vec();
        let mut fallback_to_repr = false;

        for (value, is_constant) in &fstring_parts {
            if *is_constant {
                let (escaped, new_quotes) = str_literal_helper(interp, value, &quote_types, true)?;
                if !new_quotes.iter().any(|q| quote_types.contains(q)) {
                    fallback_to_repr = true;
                    break;
                }
                quote_types = new_quotes;
                new_parts.push(escaped);
            } else {
                if value.contains('\n') {
                    quote_types.retain(|q| MULTI_QUOTES.contains(q));
                }
                new_parts.push(value.clone());
            }
        }

        if fallback_to_repr {
            quote_types = vec!["'''"];
            new_parts.clear();
            for (value, is_constant) in &fstring_parts {
                if *is_constant {
                    let forced = format!("\"{value}");
                    let r = render_value_repr(interp, &Value::string(forced))?;
                    let inner = r
                        .strip_prefix("'\"")
                        .and_then(|s| s.strip_suffix('\''))
                        .unwrap_or(&r);
                    new_parts.push(inner.to_string());
                } else {
                    new_parts.push(value.clone());
                }
            }
        }

        let joined = new_parts.concat();
        let q = quote_types.first().copied().unwrap_or("'");
        self.write(format!("{q}{joined}{q}"));
        Ok(())
    }

    fn traverse_node(
        &mut self,
        interp: &mut Interpreter,
        state: &AstState,
        node: &Value,
    ) -> Result<()> {
        let mut cls_name = value_type_name_str(node);
        if LENIENT_MISSING_FIELDS.with(std::cell::Cell::get)
            && let Some(canonical) = super::validate::canonical_class_name(node)
        {
            // `compile()` of a user subclass (`class MyPass(ast.Pass)`) is
            // judged by the AST class it derives from.
            cls_name = canonical.into();
        }
        if matches!(
            cls_name.as_ref(),
            "FunctionDef"
                | "AsyncFunctionDef"
                | "ClassDef"
                | "Return"
                | "Delete"
                | "Assign"
                | "TypeAlias"
                | "AugAssign"
                | "AnnAssign"
                | "For"
                | "AsyncFor"
                | "While"
                | "If"
                | "With"
                | "AsyncWith"
                | "Match"
                | "Raise"
                | "Try"
                | "TryStar"
                | "Assert"
                | "Import"
                | "ImportFrom"
                | "Global"
                | "Nonlocal"
                | "Expr"
                | "Pass"
                | "Break"
                | "Continue"
                | "ExceptHandler"
        ) {
            self.mark_line(interp, node)?;
        }
        match cls_name.as_ref() {
            "Module" => {
                let ignores = attr_list(interp, node, "type_ignores")?;
                self.type_ignores.clear();
                for ig in &ignores {
                    if let Some(ln) = uattr(interp, ig, "lineno")?.as_int() {
                        let tag = str_attr(interp, ig, "tag")?;
                        self.type_ignores.insert(ln, format!("ignore{tag}"));
                    }
                }
                let res = self.write_docstring_and_traverse_body(interp, state, node);
                self.type_ignores.clear();
                res
            }
            "Interactive" => {
                let body = attr_list(interp, node, "body")?;
                self.traverse_list(interp, state, &body)
            }
            "Expression" => {
                let body = uattr(interp, node, "body")?;
                self.traverse_node(interp, state, &body)
            }
            "FunctionType" => {
                self.write("(");
                let argtypes = attr_list(interp, node, "argtypes")?;
                self.interleave_nodes(interp, state, ", ", &argtypes)?;
                self.write(") -> ");
                let returns = uattr(interp, node, "returns")?;
                self.traverse_node(interp, state, &returns)
            }
            "Expr" => {
                self.fill("");
                let value = uattr(interp, node, "value")?;
                self.set_precedence(Prec::Yield, &value);
                self.traverse_node(interp, state, &value)
            }
            "NamedExpr" => {
                let target = uattr(interp, node, "target")?;
                let value = uattr(interp, node, "value")?;
                self.require_parens(Prec::NamedExpr, node, |u| {
                    u.set_precedence(Prec::Atom, &target);
                    u.set_precedence(Prec::Atom, &value);
                    u.traverse_node(interp, state, &target)?;
                    u.write(" := ");
                    u.traverse_node(interp, state, &value)
                })
            }
            "Import" => {
                self.fill("import ");
                let names = attr_list(interp, node, "names")?;
                self.interleave_nodes(interp, state, ", ", &names)
            }
            "ImportFrom" => {
                self.fill("from ");
                let level = try_getattr(interp, node, "level")?
                    .and_then(|v| v.as_int())
                    .unwrap_or(0)
                    .max(0) as usize;
                self.write(".".repeat(level));
                if let Some(m) = opt_str_attr(interp, node, "module")?
                    && !m.is_empty()
                {
                    self.write(m);
                }
                self.write(" import ");
                let names = attr_list(interp, node, "names")?;
                self.interleave_nodes(interp, state, ", ", &names)
            }
            "Assign" => {
                self.fill("");
                let targets = attr_list(interp, node, "targets")?;
                for target in &targets {
                    self.set_precedence(Prec::Tuple, target);
                    self.traverse_node(interp, state, target)?;
                    self.write(" = ");
                }
                let value = uattr(interp, node, "value")?;
                self.traverse_node(interp, state, &value)?;
                if let Some(tc) = self.get_type_comment(interp, node)? {
                    self.write(tc);
                }
                Ok(())
            }
            "AugAssign" => {
                self.fill("");
                let target = uattr(interp, node, "target")?;
                self.traverse_node(interp, state, &target)?;
                let op = uattr(interp, node, "op")?;
                let op_name = value_type_name_str(&op);
                let sym = binop_symbol(&op_name)
                    .ok_or_else(|| PyError::named("KeyError", format!("'{op_name}'")))?;
                self.write(format!(" {sym}= "));
                let value = uattr(interp, node, "value")?;
                self.traverse_node(interp, state, &value)
            }
            "AnnAssign" => {
                self.fill("");
                let target = uattr(interp, node, "target")?;
                let simple = attr_truthy(interp, node, "simple")?;
                let parens = !simple && state.is_instance_of(&target, "Name");
                self.with_parens(parens, |u| u.traverse_node(interp, state, &target))?;
                self.write(": ");
                let annotation = uattr(interp, node, "annotation")?;
                self.traverse_node(interp, state, &annotation)?;
                let value = uattr(interp, node, "value")?;
                if is_truthy_node(interp, &value)? {
                    self.write(" = ");
                    self.traverse_node(interp, state, &value)?;
                }
                Ok(())
            }
            "Return" => {
                self.fill("return");
                let value = uattr(interp, node, "value")?;
                if is_truthy_node(interp, &value)? {
                    self.write(" ");
                    self.traverse_node(interp, state, &value)?;
                }
                Ok(())
            }
            "Pass" => {
                self.fill("pass");
                Ok(())
            }
            "Break" => {
                self.fill("break");
                Ok(())
            }
            "Continue" => {
                self.fill("continue");
                Ok(())
            }
            "Delete" => {
                self.fill("del ");
                let targets = attr_list(interp, node, "targets")?;
                self.interleave_nodes(interp, state, ", ", &targets)
            }
            "Assert" => {
                self.fill("assert ");
                let test = uattr(interp, node, "test")?;
                self.traverse_node(interp, state, &test)?;
                let msg = uattr(interp, node, "msg")?;
                if is_truthy_node(interp, &msg)? {
                    self.write(", ");
                    self.traverse_node(interp, state, &msg)?;
                }
                Ok(())
            }
            "Global" => {
                self.fill("global ");
                let names = attr_list(interp, node, "names")?;
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(name_text("name", extract_str_value(n)));
                }
                Ok(())
            }
            "Nonlocal" => {
                self.fill("nonlocal ");
                let names = attr_list(interp, node, "names")?;
                for (i, n) in names.iter().enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.write(name_text("name", extract_str_value(n)));
                }
                Ok(())
            }
            "Await" => {
                let value = uattr(interp, node, "value")?;
                self.require_parens(Prec::Await, node, |u| {
                    u.write("await");
                    if is_truthy_node(interp, &value)? {
                        u.write(" ");
                        u.set_precedence(Prec::Atom, &value);
                        u.traverse_node(interp, state, &value)?;
                    }
                    Ok(())
                })
            }
            "Yield" => {
                let value = uattr(interp, node, "value")?;
                self.require_parens(Prec::Yield, node, |u| {
                    u.write("yield");
                    if is_truthy_node(interp, &value)? {
                        u.write(" ");
                        u.set_precedence(Prec::Atom, &value);
                        u.traverse_node(interp, state, &value)?;
                    }
                    Ok(())
                })
            }
            "YieldFrom" => {
                let value = uattr(interp, node, "value")?;
                self.require_parens(Prec::Yield, node, |u| {
                    u.write("yield from ");
                    if !is_truthy_node(interp, &value)? {
                        return Err(PyError::named(
                            "ValueError",
                            "Node can't be used without a value attribute.".to_string(),
                        ));
                    }
                    u.set_precedence(Prec::Atom, &value);
                    u.traverse_node(interp, state, &value)
                })
            }
            "Raise" => {
                self.fill("raise");
                let exc = uattr(interp, node, "exc")?;
                let cause = uattr(interp, node, "cause")?;
                if !is_truthy_node(interp, &exc)? {
                    if is_truthy_node(interp, &cause)? {
                        return Err(PyError::named(
                            "ValueError",
                            "Node can't use cause without an exception.".to_string(),
                        ));
                    }
                    return Ok(());
                }
                self.write(" ");
                self.traverse_node(interp, state, &exc)?;
                if is_truthy_node(interp, &cause)? {
                    self.write(" from ");
                    self.traverse_node(interp, state, &cause)?;
                }
                Ok(())
            }
            "Try" => {
                let prev = self.in_try_star;
                self.in_try_star = false;
                let res = self.do_visit_try(interp, state, node);
                self.in_try_star = prev;
                res
            }
            "TryStar" => {
                let prev = self.in_try_star;
                self.in_try_star = true;
                let res = self.do_visit_try(interp, state, node);
                self.in_try_star = prev;
                res
            }
            "ExceptHandler" => {
                self.fill(if self.in_try_star {
                    "except*"
                } else {
                    "except"
                });
                let typ = uattr(interp, node, "type")?;
                if is_truthy_node(interp, &typ)? {
                    self.write(" ");
                    self.traverse_node(interp, state, &typ)?;
                }
                if let Some(name) = opt_str_attr(interp, node, "name")?
                    && !name.is_empty()
                {
                    self.write(format!(" as {name}"));
                }
                let body = attr_list(interp, node, "body")?;
                self.with_block(None, |u| u.traverse_list(interp, state, &body))
            }
            "ClassDef" => {
                self.maybe_newline();
                let decos = attr_list(interp, node, "decorator_list")?;
                for deco in &decos {
                    self.mark_line(interp, deco)?;
                    self.fill("@");
                    self.traverse_node(interp, state, deco)?;
                }
                let name = str_attr(interp, node, "name")?;
                self.mark_line(interp, node)?;
                self.fill(&format!("class {name}"));
                self.type_params_helper(interp, state, node)?;
                let bases = attr_list(interp, node, "bases")?;
                let keywords = attr_list(interp, node, "keywords")?;
                let has_parens = !bases.is_empty() || !keywords.is_empty();
                self.with_parens(has_parens, |u| {
                    let mut comma = false;
                    for e in &bases {
                        if comma {
                            u.write(", ");
                        } else {
                            comma = true;
                        }
                        u.traverse_node(interp, state, e)?;
                    }
                    for e in &keywords {
                        if comma {
                            u.write(", ");
                        } else {
                            comma = true;
                        }
                        u.traverse_node(interp, state, e)?;
                    }
                    Ok(())
                })?;
                self.with_block(None, |u| {
                    u.write_docstring_and_traverse_body(interp, state, node)
                })
            }
            "FunctionDef" => self.function_helper(interp, state, node, "def"),
            "AsyncFunctionDef" => self.function_helper(interp, state, node, "async def"),
            "TypeVar" => {
                let name = str_attr(interp, node, "name")?;
                self.write(name);
                let bound = uattr(interp, node, "bound")?;
                if is_truthy_node(interp, &bound)? {
                    self.write(": ");
                    self.traverse_node(interp, state, &bound)?;
                }
                Ok(())
            }
            "TypeVarTuple" => {
                let name = str_attr(interp, node, "name")?;
                self.write(format!("*{name}"));
                Ok(())
            }
            "ParamSpec" => {
                let name = str_attr(interp, node, "name")?;
                self.write(format!("**{name}"));
                Ok(())
            }
            "TypeAlias" => {
                self.fill("type ");
                let name = uattr(interp, node, "name")?;
                self.traverse_node(interp, state, &name)?;
                self.type_params_helper(interp, state, node)?;
                self.write(" = ");
                let value = uattr(interp, node, "value")?;
                self.traverse_node(interp, state, &value)
            }
            "For" => self.for_helper(interp, state, "for ", node),
            "AsyncFor" => self.for_helper(interp, state, "async for ", node),
            "If" => {
                self.fill("if ");
                let test = uattr(interp, node, "test")?;
                self.traverse_node(interp, state, &test)?;
                let body = attr_list(interp, node, "body")?;
                self.with_block(None, |u| u.traverse_list(interp, state, &body))?;
                let mut orelse = attr_list(interp, node, "orelse")?;
                while orelse.len() == 1 && state.is_instance_of(&orelse[0], "If") {
                    let elif_node = orelse.pop().unwrap();
                    self.mark_line(interp, &elif_node)?;
                    self.fill("elif ");
                    let elif_test = uattr(interp, &elif_node, "test")?;
                    self.traverse_node(interp, state, &elif_test)?;
                    let elif_body = attr_list(interp, &elif_node, "body")?;
                    self.with_block(None, |u| u.traverse_list(interp, state, &elif_body))?;
                    orelse = attr_list(interp, &elif_node, "orelse")?;
                }
                if !orelse.is_empty() {
                    self.fill("else");
                    self.with_block(None, |u| u.traverse_list(interp, state, &orelse))?;
                }
                Ok(())
            }
            "While" => {
                self.fill("while ");
                let test = uattr(interp, node, "test")?;
                self.traverse_node(interp, state, &test)?;
                let body = attr_list(interp, node, "body")?;
                self.with_block(None, |u| u.traverse_list(interp, state, &body))?;
                let orelse = attr_list(interp, node, "orelse")?;
                if !orelse.is_empty() {
                    self.fill("else");
                    self.with_block(None, |u| u.traverse_list(interp, state, &orelse))?;
                }
                Ok(())
            }
            "With" => {
                self.fill("with ");
                let items = attr_list(interp, node, "items")?;
                self.interleave_nodes(interp, state, ", ", &items)?;
                let tc = self.get_type_comment(interp, node)?;
                let body = attr_list(interp, node, "body")?;
                self.with_block(tc.as_deref(), |u| u.traverse_list(interp, state, &body))
            }
            "AsyncWith" => {
                self.fill("async with ");
                let items = attr_list(interp, node, "items")?;
                self.interleave_nodes(interp, state, ", ", &items)?;
                let tc = self.get_type_comment(interp, node)?;
                let body = attr_list(interp, node, "body")?;
                self.with_block(tc.as_deref(), |u| u.traverse_list(interp, state, &body))
            }
            "JoinedStr" => self.visit_joined_str(interp, state, node),
            "FormattedValue" => self.visit_formatted_value(interp, state, node),
            "Name" => {
                let id = str_attr(interp, node, "id")?;
                self.write(id);
                Ok(())
            }
            "Constant" => {
                let value = uattr(interp, node, "value")?;
                if let ValueKind::Tuple(t) = value.kind() {
                    self.write_constant_tuple_items(interp, t)
                } else if matches!(value.kind(), ValueKind::Ellipsis) {
                    self.write("...");
                    Ok(())
                } else {
                    if let Some(kind) = opt_str_attr(interp, node, "kind")?
                        && kind == "u"
                    {
                        self.write("u");
                    }
                    self.write_constant(interp, &value)
                }
            }
            "List" => {
                self.write("[");
                let elts = attr_list(interp, node, "elts")?;
                self.interleave_nodes(interp, state, ", ", &elts)?;
                self.write("]");
                Ok(())
            }
            "ListComp" => {
                self.write("[");
                let elt = uattr(interp, node, "elt")?;
                self.traverse_node(interp, state, &elt)?;
                let gens = attr_list(interp, node, "generators")?;
                self.traverse_list(interp, state, &gens)?;
                self.write("]");
                Ok(())
            }
            "GeneratorExp" => {
                self.write("(");
                let elt = uattr(interp, node, "elt")?;
                self.traverse_node(interp, state, &elt)?;
                let gens = attr_list(interp, node, "generators")?;
                self.traverse_list(interp, state, &gens)?;
                self.write(")");
                Ok(())
            }
            "SetComp" => {
                self.write("{");
                let elt = uattr(interp, node, "elt")?;
                self.traverse_node(interp, state, &elt)?;
                let gens = attr_list(interp, node, "generators")?;
                self.traverse_list(interp, state, &gens)?;
                self.write("}");
                Ok(())
            }
            "DictComp" => {
                self.write("{");
                let key = uattr(interp, node, "key")?;
                let value = uattr(interp, node, "value")?;
                self.traverse_node(interp, state, &key)?;
                self.write(": ");
                self.traverse_node(interp, state, &value)?;
                let gens = attr_list(interp, node, "generators")?;
                self.traverse_list(interp, state, &gens)?;
                self.write("}");
                Ok(())
            }
            "comprehension" => {
                let is_async = attr_truthy(interp, node, "is_async")?;
                self.write(if is_async { " async for " } else { " for " });
                let target = uattr(interp, node, "target")?;
                self.set_precedence(Prec::Tuple, &target);
                self.traverse_node(interp, state, &target)?;
                self.write(" in ");
                let iter_node = uattr(interp, node, "iter")?;
                let ifs = attr_list(interp, node, "ifs")?;
                let next_p = Prec::Test.next();
                self.set_precedence(next_p, &iter_node);
                for cond in &ifs {
                    self.set_precedence(next_p, cond);
                }
                self.traverse_node(interp, state, &iter_node)?;
                for cond in &ifs {
                    self.write(" if ");
                    self.traverse_node(interp, state, cond)?;
                }
                Ok(())
            }
            "IfExp" => {
                let body = uattr(interp, node, "body")?;
                let test = uattr(interp, node, "test")?;
                let orelse = uattr(interp, node, "orelse")?;
                self.require_parens(Prec::Test, node, |u| {
                    let next_p = Prec::Test.next();
                    u.set_precedence(next_p, &body);
                    u.set_precedence(next_p, &test);
                    u.traverse_node(interp, state, &body)?;
                    u.write(" if ");
                    u.traverse_node(interp, state, &test)?;
                    u.write(" else ");
                    u.set_precedence(Prec::Test, &orelse);
                    u.traverse_node(interp, state, &orelse)
                })
            }
            "Set" => {
                let elts = attr_list(interp, node, "elts")?;
                if !elts.is_empty() {
                    self.write("{");
                    self.interleave_nodes(interp, state, ", ", &elts)?;
                    self.write("}");
                } else {
                    self.write("{*()}");
                }
                Ok(())
            }
            "Dict" => {
                let keys = attr_list(interp, node, "keys")?;
                let values = attr_list(interp, node, "values")?;
                self.write("{");
                for (i, (k, v)) in keys.iter().zip(values.iter()).enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    if k.is_none() {
                        self.write("**");
                        self.set_precedence(Prec::Expr, v);
                        self.traverse_node(interp, state, v)?;
                    } else {
                        self.traverse_node(interp, state, k)?;
                        self.write(": ");
                        self.traverse_node(interp, state, v)?;
                    }
                }
                self.write("}");
                Ok(())
            }
            "Tuple" => {
                let elts = attr_list(interp, node, "elts")?;
                let parens = elts.is_empty() || self.get_precedence(node) > Prec::Tuple;
                self.with_parens(parens, |u| u.items_view_nodes(interp, state, &elts))
            }
            "UnaryOp" => {
                let op = uattr(interp, node, "op")?;
                let op_name = value_type_name_str(&op);
                let (sym, op_prec) = unop_info(&op_name)
                    .ok_or_else(|| PyError::named("KeyError", format!("'{op_name}'")))?;
                let operand = uattr(interp, node, "operand")?;
                self.require_parens(op_prec, node, |u| {
                    u.write(sym);
                    if op_prec != Prec::Factor {
                        u.write(" ");
                    }
                    u.set_precedence(op_prec, &operand);
                    u.traverse_node(interp, state, &operand)
                })
            }
            "BinOp" => {
                let op = uattr(interp, node, "op")?;
                let op_name = value_type_name_str(&op);
                let sym = binop_symbol(&op_name)
                    .ok_or_else(|| PyError::named("KeyError", format!("'{op_name}'")))?;
                let op_prec = binop_prec(sym);
                let left = uattr(interp, node, "left")?;
                let right = uattr(interp, node, "right")?;
                self.require_parens(op_prec, node, |u| {
                    let (left_p, right_p) = if sym == "**" {
                        (op_prec.next(), op_prec)
                    } else {
                        (op_prec, op_prec.next())
                    };
                    u.set_precedence(left_p, &left);
                    u.traverse_node(interp, state, &left)?;
                    u.write(format!(" {sym} "));
                    u.set_precedence(right_p, &right);
                    u.traverse_node(interp, state, &right)
                })
            }
            "Compare" => {
                let left = uattr(interp, node, "left")?;
                let ops = attr_list(interp, node, "ops")?;
                let comparators = attr_list(interp, node, "comparators")?;
                self.require_parens(Prec::Cmp, node, |u| {
                    let next_p = Prec::Cmp.next();
                    u.set_precedence(next_p, &left);
                    for comp in &comparators {
                        u.set_precedence(next_p, comp);
                    }
                    u.traverse_node(interp, state, &left)?;
                    for (o, e) in ops.iter().zip(comparators.iter()) {
                        let oname = value_type_name_str(o);
                        let sym = cmpop_symbol(&oname)
                            .ok_or_else(|| PyError::named("KeyError", format!("'{oname}'")))?;
                        u.write(format!(" {sym} "));
                        u.traverse_node(interp, state, e)?;
                    }
                    Ok(())
                })
            }
            "BoolOp" => {
                let op = uattr(interp, node, "op")?;
                let op_name = value_type_name_str(&op);
                let (sym, mut op_prec) = boolop_info(&op_name)
                    .ok_or_else(|| PyError::named("KeyError", format!("'{op_name}'")))?;
                let values = attr_list(interp, node, "values")?;
                self.require_parens(op_prec, node, |u| {
                    let sep = format!(" {sym} ");
                    for (idx, v) in values.iter().enumerate() {
                        if idx > 0 {
                            u.write(&sep);
                        }
                        op_prec = op_prec.next();
                        u.set_precedence(op_prec, v);
                        u.traverse_node(interp, state, v)?;
                    }
                    Ok(())
                })
            }
            "Attribute" => {
                let value = uattr(interp, node, "value")?;
                self.set_precedence(Prec::Atom, &value);
                self.traverse_node(interp, state, &value)?;
                // Special case: `3.__abs__()` is a SyntaxError; CPython checks
                // `isinstance(node.value, Constant) and isinstance(node.value.value, int)`
                // (which includes `bool` in Python!).
                if state.is_instance_of(&value, "Constant") {
                    let cv = uattr(interp, &value, "value")?;
                    if matches!(
                        cv.kind(),
                        ValueKind::Int(_) | ValueKind::BigInt(_) | ValueKind::Bool(_)
                    ) {
                        self.write(" ");
                    }
                }
                let attr = str_attr(interp, node, "attr")?;
                self.write(format!(".{attr}"));
                Ok(())
            }
            "Call" => {
                let func = uattr(interp, node, "func")?;
                self.set_precedence(Prec::Atom, &func);
                self.traverse_node(interp, state, &func)?;
                self.write("(");
                let args = attr_list(interp, node, "args")?;
                let keywords = attr_list(interp, node, "keywords")?;
                let mut comma = false;
                for e in &args {
                    if comma {
                        self.write(", ");
                    } else {
                        comma = true;
                    }
                    self.traverse_node(interp, state, e)?;
                }
                for e in &keywords {
                    if comma {
                        self.write(", ");
                    } else {
                        comma = true;
                    }
                    self.traverse_node(interp, state, e)?;
                }
                self.write(")");
                Ok(())
            }
            "Subscript" => {
                let value = uattr(interp, node, "value")?;
                let slice_val = uattr(interp, node, "slice")?;
                self.set_precedence(Prec::Atom, &value);
                self.traverse_node(interp, state, &value)?;
                self.write("[");
                if state.is_instance_of(&slice_val, "Tuple") {
                    let elts = attr_list(interp, &slice_val, "elts")?;
                    if !elts.is_empty() {
                        self.items_view_nodes(interp, state, &elts)?;
                    } else {
                        self.traverse_node(interp, state, &slice_val)?;
                    }
                } else {
                    self.traverse_node(interp, state, &slice_val)?;
                }
                self.write("]");
                Ok(())
            }
            "Starred" => {
                self.write("*");
                let value = uattr(interp, node, "value")?;
                self.set_precedence(Prec::Expr, &value);
                self.traverse_node(interp, state, &value)
            }
            "Ellipsis" => {
                self.write("...");
                Ok(())
            }
            "Slice" => {
                let lower = uattr(interp, node, "lower")?;
                if is_truthy_node(interp, &lower)? {
                    self.traverse_node(interp, state, &lower)?;
                }
                self.write(":");
                let upper = uattr(interp, node, "upper")?;
                if is_truthy_node(interp, &upper)? {
                    self.traverse_node(interp, state, &upper)?;
                }
                let step = uattr(interp, node, "step")?;
                if is_truthy_node(interp, &step)? {
                    self.write(":");
                    self.traverse_node(interp, state, &step)?;
                }
                Ok(())
            }
            "Match" => {
                self.fill("match ");
                let subject = uattr(interp, node, "subject")?;
                self.traverse_node(interp, state, &subject)?;
                let cases = attr_list(interp, node, "cases")?;
                self.with_block(None, |u| u.traverse_list(interp, state, &cases))
            }
            "arg" => {
                let arg_name = str_attr(interp, node, "arg")?;
                self.write(arg_name);
                let ann = uattr(interp, node, "annotation")?;
                if is_truthy_node(interp, &ann)? {
                    self.write(": ");
                    self.traverse_node(interp, state, &ann)?;
                }
                Ok(())
            }
            "arguments" => {
                let posonly = attr_list(interp, node, "posonlyargs")?;
                let args = attr_list(interp, node, "args")?;
                let defaults_raw = attr_list(interp, node, "defaults")?;
                let kwonly = attr_list(interp, node, "kwonlyargs")?;
                let kw_defaults = attr_list(interp, node, "kw_defaults")?;
                let vararg = uattr(interp, node, "vararg")?;
                let kwarg = uattr(interp, node, "kwarg")?;

                let mut all_args = Vec::with_capacity(posonly.len() + args.len());
                all_args.extend(posonly.iter().cloned());
                all_args.extend(args.iter().cloned());

                let pad = all_args.len().saturating_sub(defaults_raw.len());
                let mut defaults: Vec<Option<Value>> = Vec::with_capacity(all_args.len());
                defaults.resize(pad, None);
                defaults.extend(defaults_raw.into_iter().map(Some));

                let mut first = true;
                for (index, (a, d)) in all_args.iter().zip(defaults.iter()).enumerate() {
                    if first {
                        first = false;
                    } else {
                        self.write(", ");
                    }
                    self.traverse_node(interp, state, a)?;
                    if let Some(def) = d
                        && is_truthy_node(interp, def)?
                    {
                        self.write("=");
                        self.traverse_node(interp, state, def)?;
                    }
                    if index + 1 == posonly.len() {
                        self.write(", /");
                    }
                }

                let has_vararg = is_truthy_node(interp, &vararg)?;
                if has_vararg || !kwonly.is_empty() {
                    if first {
                        first = false;
                    } else {
                        self.write(", ");
                    }
                    self.write("*");
                    if has_vararg {
                        let vname = str_attr(interp, &vararg, "arg")?;
                        self.write(vname);
                        let vann = uattr(interp, &vararg, "annotation")?;
                        if is_truthy_node(interp, &vann)? {
                            self.write(": ");
                            self.traverse_node(interp, state, &vann)?;
                        }
                    }
                }

                for (a, d) in kwonly.iter().zip(kw_defaults.iter()) {
                    self.write(", ");
                    self.traverse_node(interp, state, a)?;
                    if is_truthy_node(interp, d)? {
                        self.write("=");
                        self.traverse_node(interp, state, d)?;
                    }
                }

                if is_truthy_node(interp, &kwarg)? {
                    if !first {
                        self.write(", ");
                    }
                    let kname = str_attr(interp, &kwarg, "arg")?;
                    self.write(format!("**{kname}"));
                    let kann = uattr(interp, &kwarg, "annotation")?;
                    if is_truthy_node(interp, &kann)? {
                        self.write(": ");
                        self.traverse_node(interp, state, &kann)?;
                    }
                }
                Ok(())
            }
            "keyword" => {
                if let Some(arg) = opt_str_attr(interp, node, "arg")? {
                    self.write(format!("{arg}="));
                } else {
                    self.write("**");
                }
                let value = uattr(interp, node, "value")?;
                self.traverse_node(interp, state, &value)
            }
            "Lambda" => {
                let args = uattr(interp, node, "args")?;
                let body = uattr(interp, node, "body")?;
                self.require_parens(Prec::Test, node, |u| {
                    u.write("lambda");
                    let buf = u.buffered(|u2| u2.traverse_node(interp, state, &args))?;
                    if !buf.is_empty() {
                        u.write(" ");
                        for part in buf {
                            u.write(part);
                        }
                    }
                    u.write(": ");
                    u.set_precedence(Prec::Test, &body);
                    u.traverse_node(interp, state, &body)
                })
            }
            "alias" => {
                let name = str_attr(interp, node, "name")?;
                self.write(name);
                if let Some(asname) = opt_str_attr(interp, node, "asname")?
                    && !asname.is_empty()
                {
                    self.write(format!(" as {asname}"));
                }
                Ok(())
            }
            "withitem" => {
                let ctx = uattr(interp, node, "context_expr")?;
                self.traverse_node(interp, state, &ctx)?;
                let opt = uattr(interp, node, "optional_vars")?;
                if is_truthy_node(interp, &opt)? {
                    self.write(" as ");
                    self.traverse_node(interp, state, &opt)?;
                }
                Ok(())
            }
            "match_case" => {
                let pat = uattr(interp, node, "pattern")?;
                self.mark_line(interp, &pat)?;
                self.fill("case ");
                self.traverse_node(interp, state, &pat)?;
                let guard = uattr(interp, node, "guard")?;
                if is_truthy_node(interp, &guard)? {
                    self.write(" if ");
                    self.traverse_node(interp, state, &guard)?;
                }
                let body = attr_list(interp, node, "body")?;
                self.with_block(None, |u| u.traverse_list(interp, state, &body))
            }
            "MatchValue" => {
                let value = uattr(interp, node, "value")?;
                self.traverse_node(interp, state, &value)
            }
            "MatchSingleton" => {
                let value = uattr(interp, node, "value")?;
                self.write_constant(interp, &value)
            }
            "MatchSequence" => {
                self.write("[");
                let patterns = attr_list(interp, node, "patterns")?;
                self.interleave_nodes(interp, state, ", ", &patterns)?;
                self.write("]");
                Ok(())
            }
            "MatchStar" => {
                let name = opt_str_attr(interp, node, "name")?.unwrap_or_else(|| "_".to_string());
                self.write(format!("*{name}"));
                Ok(())
            }
            "MatchMapping" => {
                let keys = attr_list(interp, node, "keys")?;
                let patterns = attr_list(interp, node, "patterns")?;
                if keys.len() != patterns.len() {
                    return Err(PyError::named(
                        "ValueError",
                        "MatchMapping keys and patterns have different lengths".to_string(),
                    ));
                }
                self.write("{");
                for (i, (k, p)) in keys.iter().zip(patterns.iter()).enumerate() {
                    if i > 0 {
                        self.write(", ");
                    }
                    self.traverse_node(interp, state, k)?;
                    self.write(": ");
                    self.traverse_node(interp, state, p)?;
                }
                if let Some(rest) = opt_str_attr(interp, node, "rest")? {
                    if !keys.is_empty() {
                        self.write(", ");
                    }
                    self.write(format!("**{rest}"));
                }
                self.write("}");
                Ok(())
            }
            "MatchClass" => {
                let cls = uattr(interp, node, "cls")?;
                self.set_precedence(Prec::Atom, &cls);
                self.traverse_node(interp, state, &cls)?;
                self.write("(");
                let patterns = attr_list(interp, node, "patterns")?;
                self.interleave_nodes(interp, state, ", ", &patterns)?;
                let kwd_attrs = attr_list(interp, node, "kwd_attrs")?;
                let kwd_patterns = attr_list(interp, node, "kwd_patterns")?;
                if !kwd_attrs.is_empty() {
                    if kwd_attrs.len() != kwd_patterns.len() {
                        return Err(PyError::named(
                            "ValueError",
                            "MatchClass kwd_attrs and kwd_patterns have different lengths"
                                .to_string(),
                        ));
                    }
                    if !patterns.is_empty() {
                        self.write(", ");
                    }
                    for (i, (attr, pat)) in kwd_attrs.iter().zip(kwd_patterns.iter()).enumerate() {
                        if i > 0 {
                            self.write(", ");
                        }
                        let a = extract_str_value(attr);
                        self.write(format!("{a}="));
                        self.traverse_node(interp, state, pat)?;
                    }
                }
                self.write(")");
                Ok(())
            }
            "MatchAs" => {
                let name = opt_str_attr(interp, node, "name")?;
                let pattern = uattr(interp, node, "pattern")?;
                match name {
                    None => {
                        self.write("_");
                        Ok(())
                    }
                    Some(n) if pattern.is_none() => {
                        self.write(n);
                        Ok(())
                    }
                    Some(n) => self.require_parens(Prec::Test, node, |u| {
                        u.set_precedence(Prec::Expr, &pattern);
                        u.traverse_node(interp, state, &pattern)?;
                        u.write(format!(" as {n}"));
                        Ok(())
                    }),
                }
            }
            "MatchOr" => {
                let patterns = attr_list(interp, node, "patterns")?;
                self.require_parens(Prec::Expr, node, |u| {
                    let next_p = Prec::Expr.next();
                    for p in &patterns {
                        u.set_precedence(next_p, p);
                    }
                    u.interleave_nodes(interp, state, " | ", &patterns)
                })
            }
            _ => Err(PyError::named(
                "TypeError",
                format!("Cannot unparse AST node of type '{cls_name}'"),
            )),
        }
    }
}

pub(super) fn unparse_impl(interp: &mut Interpreter, ast_obj: &Value) -> Result<Value> {
    let mut unparser = Unparser::new(false);
    let out = unparser.visit(interp, ast_obj)?;
    Ok(Value::string(out))
}

/// `unparse_impl` for `compile(ast_object)`: tolerate the absent fields
/// CPython's tree conversion defaults.  Also returns the source `lineno` of
/// each output line so the compiled code keeps the tree's line numbers.
pub(super) fn unparse_lenient(
    interp: &mut Interpreter,
    ast_obj: &Value,
) -> Result<(String, Vec<u32>)> {
    let previous = LENIENT_MISSING_FIELDS.with(|flag| flag.replace(true));
    let mut unparser = Unparser::new(false);
    unparser.track_lines = true;
    let result = unparser.visit(interp, ast_obj);
    LENIENT_MISSING_FIELDS.with(|flag| flag.set(previous));
    Ok((result?, unparser.lines))
}

/// `_Unparser.visit(self, node)`.
pub(super) fn unparser_visit_method(
    interp: &mut Interpreter,
    self_val: &Value,
    node: &Value,
) -> Result<Value> {
    let avoid = try_getattr(interp, self_val, "_avoid_backslashes")?
        .map(|v| interp.truthy_value(&v))
        .transpose()?
        .unwrap_or(false);
    let mut unparser = Unparser::new(avoid);
    let out = unparser.visit(interp, node)?;
    Ok(Value::string(out))
}
