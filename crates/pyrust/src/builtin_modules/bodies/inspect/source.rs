//! Source code and documentation extraction: `indentsize`, `_findclass`,
//! `_finddoc`, `getdoc`, `cleandoc`, `getfile`, `getmodulename`,
//! `getsourcefile`, `getabsfile`, `getmodule`, `findsource` (with the
//! `_ClassFinder` walk over `ast.parse`), `getcomments`, `BlockFinder`,
//! `getblock`, `getsourcelines` and `getsource`.
//!
//! As in the source, source lines come from `linecache` (so `doctest`'s
//! patched `getlines` and `linecache.cache` entries for `<...>` file names
//! are honoured), classes are located with `ast.parse`, and `getblock`
//! feeds the lines lazily through the tokenizer behind
//! `tokenize.generate_tokens` (the native lexer, driven line by line, so a
//! block ends before any later tokenizer error is seen).

use crate::builtin_modules::tokenize::lexer::{
    LexError, StatefulLexer, TOK_COMMENT, TOK_DEDENT, TOK_INDENT, TOK_NEWLINE, TOK_NL,
};
use crate::error::{PyError, Result};
use crate::interpreter::Interpreter;
use crate::value::{Value, ValueKind};

use super::members::unwrap;
use super::predicates::{
    is_property, isbuiltin, isclass, iscode, isdatadescriptor, isframe, isfunction,
    ismemberdescriptor, ismethod, ismethoddescriptor, ismodule, istraceback,
};
use super::support::{
    call, call_method, collect, contains, end_of_block, getattr_opt, getattr_or, getitem, global,
    global_attr, hasattr, is, isinstance_builtin, os_error, repr_of, setitem, slice, small_int,
    str_of, text_of, truthy, try_except, type_error, type_name,
};

// ---------------------------------------------------------------------------
// Text primitives (Python `str` semantics)
// ---------------------------------------------------------------------------

fn is_py_space(c: char) -> bool {
    pyrust_builtins::string::is_python_space_cp(c as u32)
}

fn is_word_char(c: char) -> bool {
    c == '_' || pyrust_builtins::string::is_python_alnum(c)
}

/// The text when it is genuine UTF-8 (no lone surrogates), so that every
/// `char`-based std API is sound on it.
fn plain(text: &str) -> bool {
    text.is_ascii() || !pyrust_core::str_has_surrogates(text)
}

/// `str.expandtabs()` (tab size 8).
pub(super) fn expandtabs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0usize;
    for c in text.chars() {
        match c {
            '\t' => {
                let spaces = 8 - column % 8;
                out.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            '\n' | '\r' => {
                out.push(c);
                column = 0;
            }
            _ => {
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

/// `str.lstrip()`.
pub(super) fn lstrip(text: &str) -> &str {
    text.trim_start_matches(is_py_space)
}

/// `str.strip()`.
fn strip(text: &str) -> &str {
    text.trim_matches(is_py_space)
}

/// `len(str)`.
fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// `indentsize(line)` for `str` text.
pub(super) fn indentsize_text(line: &str) -> usize {
    let expline = expandtabs(line);
    char_len(&expline) - char_len(lstrip(&expline))
}

/// `line[:n]` in characters.
fn char_prefix(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}

/// `line[n:]` in characters.
fn char_suffix(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((index, _)) => &text[index..],
        None => "",
    }
}

/// The lines of a list of `str` as Rust strings; `None` when any line is
/// not a genuine-UTF-8 `str` (the caller then takes the Python path).
fn texts(values: &[Value]) -> Option<Vec<String>> {
    values
        .iter()
        .map(|value| text_of(value).filter(|text| plain(text)))
        .collect()
}

// ---------------------------------------------------------------------------
// indentsize / cleandoc / getdoc
// ---------------------------------------------------------------------------

/// `indentsize(line)`.
pub(super) fn indentsize(interp: &mut Interpreter, line: &Value) -> Result<Value> {
    if let Some(text) = text_of(line).filter(|text| plain(text)) {
        return Ok(Value::int(indentsize_text(&text) as i64));
    }
    let expline = call_method(interp, line, "expandtabs", &[])?;
    let stripped = call_method(interp, &expline, "lstrip", &[])?;
    let total = super::support::len(interp, &expline)?;
    let rest = super::support::len(interp, &stripped)?;
    Ok(Value::int(total - rest))
}

/// `cleandoc(doc)` for `str` text.
pub(super) fn cleandoc_text(doc: &str) -> String {
    let expanded = expandtabs(doc);
    let mut lines: Vec<String> = expanded.split('\n').map(str::to_string).collect();
    // Find minimum indentation of any non-blank lines after first line.
    let mut margin = usize::MAX;
    for line in lines.iter().skip(1) {
        let content = char_len(lstrip(line));
        if content > 0 {
            let indent = char_len(line) - content;
            margin = margin.min(indent);
        }
    }
    // Remove indentation.
    if let Some(first) = lines.first_mut() {
        *first = lstrip(first).to_string();
    }
    if margin < usize::MAX {
        for line in lines.iter_mut().skip(1) {
            *line = char_suffix(line, margin).to_string();
        }
    }
    // Remove any trailing or leading blank lines.
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let leading = lines.iter().take_while(|line| line.is_empty()).count();
    lines.drain(..leading);
    lines.join("\n")
}

/// `cleandoc(doc)`.
pub(super) fn cleandoc(interp: &mut Interpreter, doc: &Value) -> Result<Value> {
    if let Some(text) = text_of(doc).filter(|text| plain(text)) {
        return Ok(Value::string(cleandoc_text(&text)));
    }
    let expanded = match try_except(interp, "UnicodeError", |interp| {
        call_method(interp, doc, "expandtabs", &[])
    })? {
        Ok(expanded) => expanded,
        Err(_) => return Ok(Value::none()),
    };
    if let Some(text) = text_of(&expanded).filter(|text| plain(text)) {
        return Ok(Value::string(cleandoc_text(&text)));
    }
    // Not a `str`: run the source's algorithm through the object's own
    // methods (a `bytes` docstring raises `TypeError` on `split('\n')`).
    let lines = call_method(interp, &expanded, "split", &[Value::string("\n")])?;
    let mut lines = collect(interp, &lines)?;
    let mut margin: Option<i64> = None;
    for line in lines.iter().skip(1) {
        let stripped = call_method(interp, line, "lstrip", &[])?;
        let content = super::support::len(interp, &stripped)?;
        if content > 0 {
            let indent = super::support::len(interp, line)? - content;
            margin = Some(margin.map_or(indent, |m| m.min(indent)));
        }
    }
    if let Some(first) = lines.first_mut() {
        *first = call_method(interp, first, "lstrip", &[])?;
    }
    if let Some(margin) = margin {
        for line in lines.iter_mut().skip(1) {
            *line = slice(interp, line, Value::int(margin), Value::none())?;
        }
    }
    while let Some(last) = lines.last() {
        if truthy(interp, last)? {
            break;
        }
        lines.pop();
    }
    while let Some(first) = lines.first() {
        if truthy(interp, first)? {
            break;
        }
        lines.remove(0);
    }
    call_method(interp, &Value::string("\n"), "join", &[Value::list(lines)])
}

/// `_findclass(func)`.
pub(super) fn findclass(interp: &mut Interpreter, func: &Value) -> Result<Value> {
    let modules = global_attr(interp, "sys", "modules")?;
    let module_name = interp.get_attr(func, "__module__")?;
    let mut cls = call_method(interp, &modules, "get", &[module_name])?;
    if cls.is_none() {
        return Ok(Value::none());
    }
    let qualname = interp.get_attr(func, "__qualname__")?;
    let parts = call_method(interp, &qualname, "split", &[Value::string(".")])?;
    let parts = collect(interp, &parts)?;
    for name in parts.iter().take(parts.len().saturating_sub(1)) {
        cls = match name.as_str() {
            Some(name) => interp.get_attr(&cls, name)?,
            None => super::support::call_builtin(interp, "getattr", &[cls, name.clone()])?,
        };
    }
    if !isclass(interp, &cls)? {
        return Ok(Value::none());
    }
    Ok(cls)
}

/// `getattr(obj, name)` with a `str` value name.
fn getattr_value(interp: &mut Interpreter, obj: &Value, name: &Value) -> Result<Value> {
    match name.as_str() {
        Some(text) => interp.get_attr(obj, text),
        None => super::support::call_builtin(interp, "getattr", &[obj.clone(), name.clone()]),
    }
}

/// `_finddoc(obj)`.
pub(super) fn finddoc(interp: &mut Interpreter, obj: &Value) -> Result<Value> {
    if isclass(interp, obj)? {
        let mro = interp.get_attr(obj, "__mro__")?;
        let object_class = super::support::builtin(interp, "object")?;
        for base in collect(interp, &mro)? {
            if !is(&base, &object_class) {
                let Some(doc) = getattr_opt(interp, &base, "__doc__")? else {
                    continue;
                };
                if !doc.is_none() {
                    return Ok(doc);
                }
            }
        }
        return Ok(Value::none());
    }

    let (name, cls) = if ismethod(interp, obj)? {
        let func = interp.get_attr(obj, "__func__")?;
        let name = interp.get_attr(&func, "__name__")?;
        let this = interp.get_attr(obj, "__self__")?;
        let classmethod = if isclass(interp, &this)? {
            let attr = getattr_value_or_none(interp, &this, &name)?;
            let inner = interp.get_attr(&attr, "__func__")?;
            is(&inner, &func)
        } else {
            false
        };
        if classmethod {
            (name, this)
        } else {
            let cls = interp.get_attr(&this, "__class__")?;
            (name, cls)
        }
    } else if isfunction(interp, obj)? {
        let name = interp.get_attr(obj, "__name__")?;
        let cls = findclass(interp, obj)?;
        if cls.is_none() || !is(&getattr_value(interp, &cls, &name)?, obj) {
            return Ok(Value::none());
        }
        (name, cls)
    } else if isbuiltin(interp, obj)? {
        let name = interp.get_attr(obj, "__name__")?;
        let this = interp.get_attr(obj, "__self__")?;
        let classmethod = if isclass(interp, &this)? {
            let qualname = interp.get_attr(&this, "__qualname__")?;
            let joined = format!("{}.{}", str_of(interp, &qualname)?, str_of(interp, &name)?);
            let obj_qualname = interp.get_attr(obj, "__qualname__")?;
            super::support::eq(interp, &Value::string(joined), &obj_qualname)?
        } else {
            false
        };
        if classmethod {
            (name, this)
        } else {
            let cls = interp.get_attr(&this, "__class__")?;
            (name, cls)
        }
    } else if is_property(interp, obj)? {
        // Should be tested before isdatadescriptor().
        let func = interp.get_attr(obj, "fget")?;
        let name = interp.get_attr(&func, "__name__")?;
        let cls = findclass(interp, &func)?;
        if cls.is_none() || !is(&getattr_value(interp, &cls, &name)?, obj) {
            return Ok(Value::none());
        }
        (name, cls)
    } else if ismethoddescriptor(interp, obj)? || isdatadescriptor(interp, obj)? {
        let name = interp.get_attr(obj, "__name__")?;
        let cls = interp.get_attr(obj, "__objclass__")?;
        if !is(&getattr_value(interp, &cls, &name)?, obj) {
            return Ok(Value::none());
        }
        if ismemberdescriptor(interp, obj)? {
            let slots = getattr_or(interp, &cls, "__slots__", Value::none())?;
            if matches!(slots.kind(), ValueKind::Dict(_)) && contains(interp, &slots, &name)? {
                return getitem(interp, &slots, name);
            }
        }
        (name, cls)
    } else {
        return Ok(Value::none());
    };
    let mro = interp.get_attr(&cls, "__mro__")?;
    for base in collect(interp, &mro)? {
        let doc = try_except(interp, "AttributeError", |interp| {
            let member = getattr_value(interp, &base, &name)?;
            interp.get_attr(&member, "__doc__")
        })?;
        let Ok(doc) = doc else {
            continue;
        };
        if !doc.is_none() {
            return Ok(doc);
        }
    }
    Ok(Value::none())
}

/// `getattr(obj, name, None)` with a value name.
fn getattr_value_or_none(interp: &mut Interpreter, obj: &Value, name: &Value) -> Result<Value> {
    match name.as_str() {
        Some(text) => getattr_or(interp, obj, text, Value::none()),
        None => super::support::call_builtin(
            interp,
            "getattr",
            &[obj.clone(), name.clone(), Value::none()],
        ),
    }
}

/// `getdoc(object)`.
pub(super) fn getdoc(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    let Some(mut doc) = getattr_opt(interp, object, "__doc__")? else {
        return Ok(Value::none());
    };
    if doc.is_none() {
        let found = try_except(interp, "AttributeError", |interp| {
            try_except(interp, "TypeError", |interp| finddoc(interp, object))
        })?;
        doc = match found {
            Ok(Ok(doc)) => doc,
            _ => return Ok(Value::none()),
        };
    }
    if !isinstance_builtin(interp, &doc, "str")? {
        return Ok(Value::none());
    }
    cleandoc(interp, &doc)
}

// ---------------------------------------------------------------------------
// Files and modules
// ---------------------------------------------------------------------------

/// `getfile(object)`.
pub(super) fn getfile(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    if ismodule(interp, object)? {
        let file = getattr_or(interp, object, "__file__", Value::none())?;
        if truthy(interp, &file)? {
            return interp.get_attr(object, "__file__");
        }
        let shown = repr_of(interp, object)?;
        return Err(type_error(format!("{shown} is a built-in module")));
    }
    if isclass(interp, object)? {
        if let Some(module_name) = getattr_opt(interp, object, "__module__")? {
            let modules = global_attr(interp, "sys", "modules")?;
            let module = call_method(interp, &modules, "get", std::slice::from_ref(&module_name))?;
            let file = getattr_or(interp, &module, "__file__", Value::none())?;
            if truthy(interp, &file)? {
                return interp.get_attr(&module, "__file__");
            }
            if super::support::eq(interp, &module_name, &Value::string("__main__"))? {
                return Err(os_error("source code not available"));
            }
        }
        let shown = repr_of(interp, object)?;
        return Err(type_error(format!("{shown} is a built-in class")));
    }
    let code = code_of(interp, object)?;
    if iscode(interp, &code)? {
        return interp.get_attr(&code, "co_filename");
    }
    Err(type_error(format!(
        "module, class, method, function, traceback, frame, or code object was expected, got {}",
        type_name(&code)
    )))
}

/// The method → function → code / traceback → frame → code chain of
/// `getfile` and `findsource`.
fn code_of(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    let mut object = object.clone();
    if ismethod(interp, &object)? {
        object = interp.get_attr(&object, "__func__")?;
    }
    if isfunction(interp, &object)? {
        object = interp.get_attr(&object, "__code__")?;
    }
    if istraceback(interp, &object)? {
        object = interp.get_attr(&object, "tb_frame")?;
    }
    if isframe(interp, &object)? {
        object = interp.get_attr(&object, "f_code")?;
    }
    Ok(object)
}

/// `importlib.machinery.<name>`.
fn machinery(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let importlib = global("importlib")?;
    let machinery = interp.get_attr(&importlib, "machinery")?;
    interp.get_attr(&machinery, name)
}

/// `os.path.<name>(*args)`.
fn os_path(interp: &mut Interpreter, name: &str, args: &[Value]) -> Result<Value> {
    let os = global("os")?;
    let path = interp.get_attr(&os, "path")?;
    let func = interp.get_attr(&path, name)?;
    call(interp, func, args)
}

/// `text.endswith(suffix)`.
fn endswith(interp: &mut Interpreter, text: &Value, suffix: &Value) -> Result<bool> {
    if let (Some(text), Some(suffix)) = (text.as_str(), suffix.as_str()) {
        return Ok(text.ends_with(suffix));
    }
    let result = call_method(interp, text, "endswith", std::slice::from_ref(suffix))?;
    truthy(interp, &result)
}

/// `getmodulename(path)`.
pub(super) fn getmodulename(interp: &mut Interpreter, path: &Value) -> Result<Value> {
    let fname = os_path(interp, "basename", std::slice::from_ref(path))?;
    // Check for paths that look like an actual module file
    let all_suffixes = machinery(interp, "all_suffixes")?;
    let suffixes = call(interp, all_suffixes, &[])?;
    let mut suffixes: Vec<(i64, Value)> = collect(interp, &suffixes)?
        .into_iter()
        .map(|suffix| {
            let len = suffix.as_str().map_or(0, |s| s.chars().count() as i64);
            (-len, suffix)
        })
        .collect();
    // try longest suffixes first, in case they overlap
    suffixes.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.as_str().cmp(&b.1.as_str())));
    for (neglen, suffix) in suffixes {
        if endswith(interp, &fname, &suffix)? {
            return slice(interp, &fname, Value::none(), Value::int(neglen));
        }
    }
    Ok(Value::none())
}

/// `getsourcefile(object)`.
pub(super) fn getsourcefile(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    let mut filename = getfile(interp, object)?;
    let mut all_bytecode_suffixes = {
        let debug = machinery(interp, "DEBUG_BYTECODE_SUFFIXES")?;
        collect(interp, &debug)?
    };
    let optimized = machinery(interp, "OPTIMIZED_BYTECODE_SUFFIXES")?;
    all_bytecode_suffixes.extend(collect(interp, &optimized)?);
    let mut is_bytecode = false;
    for suffix in &all_bytecode_suffixes {
        if endswith(interp, &filename, suffix)? {
            is_bytecode = true;
            break;
        }
    }
    if is_bytecode {
        let parts = os_path(interp, "splitext", std::slice::from_ref(&filename))?;
        let stem = getitem(interp, &parts, Value::int(0))?;
        let source_suffixes = machinery(interp, "SOURCE_SUFFIXES")?;
        let first = getitem(interp, &source_suffixes, Value::int(0))?;
        filename = interp.eval_binary(stem, crate::ast::BinaryOp::Add, first)?;
    } else {
        let extension = machinery(interp, "EXTENSION_SUFFIXES")?;
        for suffix in collect(interp, &extension)? {
            if endswith(interp, &filename, &suffix)? {
                return Ok(Value::none());
            }
        }
    }
    // return a filename found in the linecache even if it doesn't exist on disk
    let cache = global_attr(interp, "linecache", "cache")?;
    if contains(interp, &cache, &filename)? {
        return Ok(filename);
    }
    let exists = os_path(interp, "exists", std::slice::from_ref(&filename))?;
    if truthy(interp, &exists)? {
        return Ok(filename);
    }
    // only return a non-existent filename if the module has a PEP 302 loader
    let module = getmodule(interp, object, &filename)?;
    let loader = getattr_or(interp, &module, "__loader__", Value::none())?;
    if !loader.is_none() {
        return Ok(filename);
    }
    let spec = getattr_or(interp, &module, "__spec__", Value::none())?;
    let spec_loader = getattr_or(interp, &spec, "loader", Value::none())?;
    if !spec_loader.is_none() {
        return Ok(filename);
    }
    Ok(Value::none())
}

/// `getabsfile(object, _filename=None)`.
pub(super) fn getabsfile(
    interp: &mut Interpreter,
    object: &Value,
    filename: &Value,
) -> Result<Value> {
    let mut filename = filename.clone();
    if filename.is_none() {
        filename = getsourcefile(interp, object)?;
        if !truthy(interp, &filename)? {
            filename = getfile(interp, object)?;
        }
    }
    let absolute = os_path(interp, "abspath", &[filename])?;
    os_path(interp, "normcase", &[absolute])
}

/// `sys.modules.get(name)`.
fn sys_modules_get(interp: &mut Interpreter, name: &Value) -> Result<Value> {
    let modules = global_attr(interp, "sys", "modules")?;
    call_method(interp, &modules, "get", std::slice::from_ref(name))
}

/// `getmodule(object, _filename=None)`.
pub(super) fn getmodule(
    interp: &mut Interpreter,
    object: &Value,
    filename: &Value,
) -> Result<Value> {
    if ismodule(interp, object)? {
        return Ok(object.clone());
    }
    if let Some(module_name) = getattr_opt(interp, object, "__module__")? {
        return sys_modules_get(interp, &module_name);
    }
    let modulesbyfile = global("modulesbyfile")?;
    // Try the filename to modulename cache
    if !filename.is_none() && contains(interp, &modulesbyfile, filename)? {
        let name = getitem(interp, &modulesbyfile, filename.clone())?;
        return sys_modules_get(interp, &name);
    }
    // Try the cache again with the absolute file name
    let file = try_except(interp, "TypeError", |interp| {
        try_except(interp, "FileNotFoundError", |interp| {
            getabsfile(interp, object, filename)
        })
    })?;
    let file = match file {
        Ok(Ok(file)) => file,
        _ => return Ok(Value::none()),
    };
    if contains(interp, &modulesbyfile, &file)? {
        let name = getitem(interp, &modulesbyfile, file)?;
        return sys_modules_get(interp, &name);
    }
    // Update the filename to module name cache and check yet again
    // Copy sys.modules in order to cope with changes while iterating
    let filesbymodname = global("_filesbymodname")?;
    let modules = global_attr(interp, "sys", "modules")?;
    let copy = call_method(interp, &modules, "copy", &[])?;
    let items = call_method(interp, &copy, "items", &[])?;
    for item in collect(interp, &items)? {
        let pair = collect(interp, &item)?;
        let [modname, module] = <[Value; 2]>::try_from(pair)
            .map_err(|_| PyError::runtime("inspect: bad sys.modules item".into()))?;
        if ismodule(interp, &module)? && hasattr(interp, &module, "__file__")? {
            let f = interp.get_attr(&module, "__file__")?;
            let known = call_method(
                interp,
                &filesbymodname,
                "get",
                &[modname.clone(), Value::none()],
            )?;
            if super::support::eq(interp, &f, &known)? {
                // Have already mapped this module, so skip it
                continue;
            }
            setitem(interp, &filesbymodname, modname.clone(), f)?;
            let f = getabsfile(interp, &module, &Value::none())?;
            // Always map to the name the module knows itself by
            let name = interp.get_attr(&module, "__name__")?;
            setitem(interp, &modulesbyfile, f.clone(), name.clone())?;
            let real = os_path(interp, "realpath", &[f])?;
            setitem(interp, &modulesbyfile, real, name)?;
        }
    }
    if contains(interp, &modulesbyfile, &file)? {
        let name = getitem(interp, &modulesbyfile, file)?;
        return sys_modules_get(interp, &name);
    }
    // Check the main module
    let main = getitem(interp, &modules, Value::string("__main__"))?;
    let Some(name) = getattr_opt(interp, object, "__name__")? else {
        return Ok(Value::none());
    };
    if let Some(found) = getattr_named(interp, &main, &name)?
        && is(&found, object)
    {
        return Ok(main);
    }
    // Check builtins
    let builtin = getitem(interp, &modules, Value::string("builtins"))?;
    if let Some(found) = getattr_named(interp, &builtin, &name)?
        && is(&found, object)
    {
        return Ok(builtin);
    }
    Ok(Value::none())
}

/// `getattr(obj, name)` when `hasattr(obj, name)`.
fn getattr_named(interp: &mut Interpreter, obj: &Value, name: &Value) -> Result<Option<Value>> {
    match name.as_str() {
        Some(text) => getattr_opt(interp, obj, text),
        None => {
            let found = try_except(interp, "AttributeError", |interp| {
                super::support::call_builtin(interp, "getattr", &[obj.clone(), name.clone()])
            })?;
            Ok(found.ok())
        }
    }
}

// ---------------------------------------------------------------------------
// findsource
// ---------------------------------------------------------------------------

/// The `_ClassFinder` walk: the 0-based line of the class named `qualname`
/// (of its first decorator, if any) in the module tree `tree`.
fn find_class_line(
    interp: &mut Interpreter,
    tree: &Value,
    qualname: &Value,
) -> Result<Option<i64>> {
    let Some(qualname) = text_of(qualname) else {
        return Ok(None);
    };
    let mut stack: Vec<String> = Vec::new();
    let body = interp.get_attr(tree, "body")?;
    walk_statements(interp, &body, &qualname, &mut stack)
}

/// Visit the statements of a body list in order.
fn walk_statements(
    interp: &mut Interpreter,
    body: &Value,
    qualname: &str,
    stack: &mut Vec<String>,
) -> Result<Option<i64>> {
    for node in collect(interp, body)? {
        if let Some(line) = walk_node(interp, &node, qualname, stack)? {
            return Ok(Some(line));
        }
    }
    Ok(None)
}

/// Visit one statement (`ast.NodeVisitor` order over its statement-list
/// fields).
fn walk_node(
    interp: &mut Interpreter,
    node: &Value,
    qualname: &str,
    stack: &mut Vec<String>,
) -> Result<Option<i64>> {
    let kind = type_name(node);
    match kind.as_str() {
        "FunctionDef" | "AsyncFunctionDef" => {
            let name = interp.get_attr(node, "name")?;
            stack.push(str_of(interp, &name)?);
            stack.push("<locals>".to_string());
            let found = walk_fields(interp, node, &["body"], qualname, stack)?;
            stack.pop();
            stack.pop();
            Ok(found)
        }
        "ClassDef" => {
            let name = interp.get_attr(node, "name")?;
            stack.push(str_of(interp, &name)?);
            if stack.join(".") == qualname {
                // Return the decorator for the class if present
                let decorators = interp.get_attr(node, "decorator_list")?;
                let decorators = collect(interp, &decorators)?;
                let lineno = match decorators.first() {
                    Some(first) => interp.get_attr(first, "lineno")?,
                    None => interp.get_attr(node, "lineno")?,
                };
                // decrement by one since lines starts with indexing by zero
                let lineno = small_int(&lineno).unwrap_or(0) - 1;
                return Ok(Some(lineno));
            }
            let found = walk_fields(interp, node, &["body"], qualname, stack)?;
            stack.pop();
            Ok(found)
        }
        "If" | "For" | "AsyncFor" | "While" => {
            walk_fields(interp, node, &["body", "orelse"], qualname, stack)
        }
        "With" | "AsyncWith" => walk_fields(interp, node, &["body"], qualname, stack),
        "Try" | "TryStar" => {
            if let Some(found) = walk_fields(interp, node, &["body"], qualname, stack)? {
                return Ok(Some(found));
            }
            let handlers = interp.get_attr(node, "handlers")?;
            for handler in collect(interp, &handlers)? {
                if let Some(found) = walk_fields(interp, &handler, &["body"], qualname, stack)? {
                    return Ok(Some(found));
                }
            }
            walk_fields(interp, node, &["orelse", "finalbody"], qualname, stack)
        }
        "Match" => {
            let cases = interp.get_attr(node, "cases")?;
            for case in collect(interp, &cases)? {
                if let Some(found) = walk_fields(interp, &case, &["body"], qualname, stack)? {
                    return Ok(Some(found));
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

fn walk_fields(
    interp: &mut Interpreter,
    node: &Value,
    fields: &[&str],
    qualname: &str,
    stack: &mut Vec<String>,
) -> Result<Option<i64>> {
    for field in fields {
        let Some(body) = getattr_opt(interp, node, field)? else {
            continue;
        };
        if let Some(found) = walk_statements(interp, &body, qualname, stack)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// The source's function-start pattern
/// `^(\s*def\s)|(\s*async\s+def\s)|(.*(?<!\w)lambda(:|\s))|^(\s*@)` applied
/// with `re.match`.
pub(super) fn matches_def_line(line: &str) -> bool {
    let trimmed = lstrip(line);
    let mut chars = trimmed.chars();
    if let Some(rest) = trimmed.strip_prefix("def")
        && rest.chars().next().is_some_and(is_py_space)
    {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix("async")
        && rest.chars().next().is_some_and(is_py_space)
    {
        let rest = lstrip(rest);
        if let Some(rest) = rest.strip_prefix("def")
            && rest.chars().next().is_some_and(is_py_space)
        {
            return true;
        }
    }
    if chars.next() == Some('@') {
        return true;
    }
    // `.*(?<!\w)lambda(:|\s)`: `.` does not match a newline.
    let head = match line.find('\n') {
        Some(newline) => &line[..newline],
        None => line,
    };
    let mut search = 0usize;
    while let Some(found) = head[search..].find("lambda") {
        let start = search + found;
        let preceded_by_word = line[..start].chars().next_back().is_some_and(is_word_char);
        let after = line[start + "lambda".len()..].chars().next();
        if !preceded_by_word && after.is_some_and(|c| c == ':' || is_py_space(c)) {
            return true;
        }
        search = start + 1;
    }
    false
}

/// `findsource(object)`.
pub(super) fn findsource(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    let mut file = getsourcefile(interp, object)?;
    if truthy(interp, &file)? {
        // Invalidate cache if needed.
        let checkcache = global_attr(interp, "linecache", "checkcache")?;
        call(interp, checkcache, std::slice::from_ref(&file))?;
    } else {
        file = getfile(interp, object)?;
        // Allow filenames in form of "<something>" to pass through.
        // `doctest` monkeypatches `linecache` module to enable
        // inspection, so let `linecache.getlines` to be called.
        let starts = call_method(interp, &file, "startswith", &[Value::string("<")])?;
        let ends = call_method(interp, &file, "endswith", &[Value::string(">")])?;
        if !(truthy(interp, &starts)? && truthy(interp, &ends)?) {
            return Err(os_error("source code not available"));
        }
    }

    let module = getmodule(interp, object, &file)?;
    let getlines = global_attr(interp, "linecache", "getlines")?;
    let lines = if truthy(interp, &module)? {
        let globals = interp.get_attr(&module, "__dict__")?;
        call(interp, getlines, &[file, globals])?
    } else {
        call(interp, getlines, &[file])?
    };
    if !truthy(interp, &lines)? {
        return Err(os_error("could not get source code"));
    }

    if ismodule(interp, object)? {
        return Ok(Value::tuple(vec![lines, Value::int(0)]));
    }

    if isclass(interp, object)? {
        let qualname = interp.get_attr(object, "__qualname__")?;
        let source = call_method(
            interp,
            &Value::string(""),
            "join",
            std::slice::from_ref(&lines),
        )?;
        let ast = global("ast")?;
        let parse = interp.get_attr(&ast, "parse")?;
        let tree = call(interp, parse, &[source])?;
        return match find_class_line(interp, &tree, &qualname)? {
            Some(line_number) => Ok(Value::tuple(vec![lines, Value::int(line_number)])),
            None => Err(os_error("could not find class definition")),
        };
    }

    let code = code_of(interp, object)?;
    if iscode(interp, &code)? {
        let Some(firstlineno) = getattr_opt(interp, &code, "co_firstlineno")? else {
            return Err(os_error("could not find function definition"));
        };
        let mut lnum = super::support::int_of(interp, &firstlineno)? - 1;
        let count = super::support::len(interp, &lines)?;
        while lnum > 0 {
            if lnum >= count {
                return Err(os_error("lineno is out of bounds"));
            }
            let line = getitem(interp, &lines, Value::int(lnum))?;
            let matched = match text_of(&line) {
                Some(text) if plain(&text) => matches_def_line(&text),
                _ => matches_def_line_py(interp, &line)?,
            };
            if matched {
                break;
            }
            lnum -= 1;
        }
        return Ok(Value::tuple(vec![lines, Value::int(lnum)]));
    }
    Err(os_error("could not find code object"))
}

/// The function-start pattern through `re`, for lines that are not plain
/// `str` text.
fn matches_def_line_py(interp: &mut Interpreter, line: &Value) -> Result<bool> {
    let re = global("re")?;
    let compile = interp.get_attr(&re, "compile")?;
    let pattern = call(
        interp,
        compile,
        &[Value::string(
            r"^(\s*def\s)|(\s*async\s+def\s)|(.*(?<!\w)lambda(:|\s))|^(\s*@)",
        )],
    )?;
    let found = call_method(interp, &pattern, "match", std::slice::from_ref(line))?;
    truthy(interp, &found)
}

// ---------------------------------------------------------------------------
// getcomments
// ---------------------------------------------------------------------------

/// `getcomments(object)`.
pub(super) fn getcomments(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    let found = try_except(interp, "OSError", |interp| {
        try_except(interp, "TypeError", |interp| findsource(interp, object))
    })?;
    let (lines, lnum) = match found {
        Ok(Ok(pair)) => {
            let items = collect(interp, &pair)?;
            (items[0].clone(), items[1].clone())
        }
        _ => return Ok(Value::none()),
    };
    let lines = collect(interp, &lines)?;
    let Some(lines) = texts(&lines) else {
        return Err(type_error("inspect.getcomments: source lines must be str"));
    };
    let lnum = small_int(&lnum).unwrap_or(0);

    if ismodule(interp, object)? {
        // Look for a comment block at the top of the file.
        let mut start = 0usize;
        if lines
            .first()
            .is_some_and(|line| char_prefix(line, 2) == "#!")
        {
            start = 1;
        }
        while start < lines.len() && matches!(strip(&lines[start]), "" | "#") {
            start += 1;
        }
        if start < lines.len() && char_prefix(&lines[start], 1) == "#" {
            let mut comments = String::new();
            let mut end = start;
            while end < lines.len() && char_prefix(&lines[end], 1) == "#" {
                comments.push_str(&expandtabs(&lines[end]));
                end += 1;
            }
            return Ok(Value::string(comments));
        }
        return Ok(Value::none());
    }
    // Look for a preceding block of comments at the same indentation.
    if lnum > 0 {
        let lnum = lnum as usize;
        let Some(line) = lines.get(lnum) else {
            return Err(PyError::named(
                "IndexError",
                "list index out of range".to_string(),
            ));
        };
        let indent = indentsize_text(line);
        let mut end = lnum as i64 - 1;
        if end >= 0
            && char_prefix(lstrip(&lines[end as usize]), 1) == "#"
            && indentsize_text(&lines[end as usize]) == indent
        {
            let mut comments = vec![lstrip(&expandtabs(&lines[end as usize])).to_string()];
            if end > 0 {
                end -= 1;
                let mut comment = lstrip(&expandtabs(&lines[end as usize])).to_string();
                while char_prefix(&comment, 1) == "#"
                    && indentsize_text(&lines[end as usize]) == indent
                {
                    comments.insert(0, comment);
                    end -= 1;
                    if end < 0 {
                        break;
                    }
                    comment = lstrip(&expandtabs(&lines[end as usize])).to_string();
                }
            }
            while comments.first().is_some_and(|c| strip(c) == "#") {
                comments.remove(0);
            }
            while comments.last().is_some_and(|c| strip(c) == "#") {
                comments.pop();
            }
            return Ok(Value::string(comments.concat()));
        }
    }
    Ok(Value::none())
}

// ---------------------------------------------------------------------------
// BlockFinder / getblock
// ---------------------------------------------------------------------------

/// The state of a `BlockFinder`.
#[derive(Debug, Clone, Default)]
pub(super) struct BlockFinderState {
    pub(super) indent: i64,
    pub(super) islambda: bool,
    pub(super) started: bool,
    pub(super) passline: bool,
    pub(super) indecorator: bool,
    pub(super) last: i64,
    pub(super) body_col0: Option<i64>,
}

impl BlockFinderState {
    /// `BlockFinder.__init__`.
    pub(super) fn new() -> Self {
        Self {
            last: 1,
            ..Self::default()
        }
    }

    /// `BlockFinder.tokeneater(type, token, srowcol, erowcol, line)`;
    /// `true` where the source raises `EndOfBlock`.
    pub(super) fn tokeneater(
        &mut self,
        tok_type: i64,
        token: &str,
        srowcol: (i64, i64),
        erowcol: (i64, i64),
    ) -> bool {
        if !self.started && !self.indecorator {
            // skip any decorators
            if token == "@" {
                self.indecorator = true;
            // look for the first "def", "class" or "lambda"
            } else if matches!(token, "def" | "class" | "lambda") {
                if token == "lambda" {
                    self.islambda = true;
                }
                self.started = true;
            }
            self.passline = true; // skip to the end of the line
        } else if tok_type == TOK_NEWLINE {
            self.passline = false; // stop skipping when a NEWLINE is seen
            self.last = srowcol.0;
            if self.islambda {
                // lambdas always end at the first NEWLINE
                return true;
            }
            // hitting a NEWLINE when in a decorator without args
            // ends the decorator
            if self.indecorator {
                self.indecorator = false;
            }
        } else if self.passline {
        } else if tok_type == TOK_INDENT {
            if self.body_col0.is_none() && self.started {
                self.body_col0 = Some(erowcol.1);
            }
            self.indent += 1;
            self.passline = true;
        } else if tok_type == TOK_DEDENT {
            self.indent -= 1;
            // the end of matching indent/dedent pairs end a block
            // (note that this only works for "def"/"class" blocks,
            //  not e.g. for "if: else:" or "try: finally:" blocks)
            if self.indent <= 0 {
                return true;
            }
        } else if tok_type == TOK_COMMENT {
            if let Some(body_col0) = self.body_col0
                && srowcol.1 >= body_col0
            {
                // Include comments if indented at least as much as the block
                self.last = srowcol.0;
            }
        } else if self.indent == 0 && tok_type != TOK_COMMENT && tok_type != TOK_NL {
            // any other token on the same indentation level end the previous
            // block as well, except the pseudo-tokens COMMENT and NL.
            return true;
        }
        false
    }
}

/// `BlockFinder.__init__(self)`.
pub(super) fn blockfinder_init(interp: &mut Interpreter, this: &Value) -> Result<()> {
    store_blockfinder(interp, this, &BlockFinderState::new())
}

fn store_blockfinder(
    interp: &mut Interpreter,
    this: &Value,
    state: &BlockFinderState,
) -> Result<()> {
    let set = |interp: &mut Interpreter, name: &str, value: Value| {
        interp.assign_attr(this.clone(), name, value)
    };
    set(interp, "indent", Value::int(state.indent))?;
    set(interp, "islambda", Value::bool_(state.islambda))?;
    set(interp, "started", Value::bool_(state.started))?;
    set(interp, "passline", Value::bool_(state.passline))?;
    set(interp, "indecorator", Value::bool_(state.indecorator))?;
    set(interp, "last", Value::int(state.last))?;
    set(
        interp,
        "body_col0",
        state.body_col0.map_or_else(Value::none, Value::int),
    )?;
    Ok(())
}

fn load_blockfinder(interp: &mut Interpreter, this: &Value) -> Result<BlockFinderState> {
    let flag = |interp: &mut Interpreter, name: &str| -> Result<bool> {
        let value = interp.get_attr(this, name)?;
        truthy(interp, &value)
    };
    let islambda = flag(interp, "islambda")?;
    let started = flag(interp, "started")?;
    let passline = flag(interp, "passline")?;
    let indecorator = flag(interp, "indecorator")?;
    let indent = interp.get_attr(this, "indent")?;
    let last = interp.get_attr(this, "last")?;
    let body_col0 = interp.get_attr(this, "body_col0")?;
    Ok(BlockFinderState {
        indent: super::support::int_of(interp, &indent)?,
        islambda,
        started,
        passline,
        indecorator,
        last: super::support::int_of(interp, &last)?,
        body_col0: if body_col0.is_none() {
            None
        } else {
            Some(super::support::int_of(interp, &body_col0)?)
        },
    })
}

/// A `(row, col)` pair.
fn row_col(interp: &mut Interpreter, value: &Value) -> Result<(i64, i64)> {
    let row = getitem(interp, value, Value::int(0))?;
    let col = getitem(interp, value, Value::int(1))?;
    Ok((
        super::support::int_of(interp, &row)?,
        super::support::int_of(interp, &col)?,
    ))
}

/// `BlockFinder.tokeneater(self, type, token, srowcol, erowcol, line)`.
pub(super) fn blockfinder_tokeneater(
    interp: &mut Interpreter,
    this: &Value,
    tok_type: &Value,
    token: &Value,
    srowcol: &Value,
    erowcol: &Value,
) -> Result<()> {
    let mut state = load_blockfinder(interp, this)?;
    let tok_type = small_int(tok_type).unwrap_or(-1);
    let token = text_of(token).unwrap_or_default();
    let start = row_col(interp, srowcol)?;
    let end = row_col(interp, erowcol)?;
    let ended = state.tokeneater(tok_type, &token, start, end);
    store_blockfinder(interp, this, &state)?;
    if ended {
        return Err(end_of_block());
    }
    Ok(())
}

/// A lexer failure as `tokenize.generate_tokens` raises it.
fn lex_error(interp: &mut Interpreter, lexer: &StatefulLexer, err: LexError) -> PyError {
    // Make sure `tokenize` (and its `TokenError`) is initialised.
    if let Err(load) = interp.load_module("tokenize") {
        return load;
    }
    crate::builtin_modules::tokenize::lex_error_for(lexer, err)
}

/// Run the `BlockFinder` over `lines`; the number of lines of the block.
fn find_block_end(interp: &mut Interpreter, lines: &Value) -> Result<i64> {
    let mut finder = BlockFinderState::new();
    let mut lexer = StatefulLexer::for_tokenize();
    let iter = super::support::call_builtin(interp, "iter", std::slice::from_ref(lines))?;
    let iter = crate::builtin_modules::traceback::support::PyIter::new(interp, &iter)?;
    let step = |finder: &mut BlockFinderState,
                tokens: Vec<crate::builtin_modules::tokenize::lexer::LexToken>| {
        for token in tokens {
            let ended = finder.tokeneater(
                token.tok_type,
                &token.string,
                (i64::from(token.start_line), i64::from(token.start_col)),
                (i64::from(token.end_line), i64::from(token.end_col)),
            );
            if ended {
                return true;
            }
        }
        false
    };
    let mut fed_eof = false;
    while let Some(line) = iter.next(interp)? {
        let Some(text) = text_of(&line) else {
            return Err(type_error(format!(
                "readline() returned a non-string object: {}",
                type_name(&line)
            )));
        };
        if text.is_empty() {
            fed_eof = true;
            break;
        }
        let tokens = match lexer.feed_line(&text) {
            Ok(tokens) => tokens,
            Err(err) => return handle_lex_error(interp, &lexer, err, finder.last),
        };
        if step(&mut finder, tokens) {
            return Ok(finder.last);
        }
        if let Some(err) = lexer.take_deferred_error() {
            return handle_lex_error(interp, &lexer, err, finder.last);
        }
    }
    let _ = fed_eof;
    let tokens = match lexer.finish() {
        Ok(tokens) => tokens,
        Err(err) => return handle_lex_error(interp, &lexer, err, finder.last),
    };
    step(&mut finder, tokens);
    Ok(finder.last)
}

/// `except (EndOfBlock, IndentationError): pass`; other tokenizer errors
/// propagate.
fn handle_lex_error(
    interp: &mut Interpreter,
    lexer: &StatefulLexer,
    err: LexError,
    last: i64,
) -> Result<i64> {
    match err {
        LexError::IndentationError { .. } | LexError::TabError { .. } => Ok(last),
        LexError::TokenError { .. } => Err(lex_error(interp, lexer, err)),
    }
}

/// `getblock(lines)`.
pub(super) fn getblock(interp: &mut Interpreter, lines: &Value) -> Result<Value> {
    let last = find_block_end(interp, lines)?;
    slice(interp, lines, Value::none(), Value::int(last))
}

// ---------------------------------------------------------------------------
// getsourcelines / getsource
// ---------------------------------------------------------------------------

/// `getsourcelines(object)` as `(lines, lnum)`.
pub(super) fn getsourcelines(interp: &mut Interpreter, object: &Value) -> Result<(Value, Value)> {
    let mut object = unwrap(interp, object, &Value::none())?;
    let found = findsource(interp, &object)?;
    let pair = collect(interp, &found)?;
    let (lines, lnum) = (pair[0].clone(), pair[1].clone());

    if istraceback(interp, &object)? {
        object = interp.get_attr(&object, "tb_frame")?;
    }

    // for module or frame that corresponds to module, return all source lines
    let module_frame = if isframe(interp, &object)? {
        let code = interp.get_attr(&object, "f_code")?;
        let name = interp.get_attr(&code, "co_name")?;
        name.as_str() == Some("<module>")
    } else {
        false
    };
    if ismodule(interp, &object)? || module_frame {
        return Ok((lines, Value::int(0)));
    }
    let tail = slice(interp, &lines, lnum.clone(), Value::none())?;
    let block = getblock(interp, &tail)?;
    let start = interp.eval_binary(lnum, crate::ast::BinaryOp::Add, Value::int(1))?;
    Ok((block, start))
}

/// `getsource(object)`.
pub(super) fn getsource(interp: &mut Interpreter, object: &Value) -> Result<Value> {
    let (lines, _) = getsourcelines(interp, object)?;
    call_method(interp, &Value::string(""), "join", &[lines])
}
