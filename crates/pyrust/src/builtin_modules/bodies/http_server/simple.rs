//! The `def`s of `SimpleHTTPRequestHandler` (`Lib/http/server.py`).
//!
//! Every file-system and URL step goes through the module globals the
//! source uses (`os.path`, `posixpath`, `urllib.parse`, `email.utils`,
//! `datetime`, `mimetypes`, `shutil`, `html`, `io`, `sys`) and through the
//! instance (`self.translate_path()`, `self.guess_type()`,
//! `self.list_directory()`, `self.copyfile()`, `self.send_head()`), so
//! subclasses and patched globals behave as in CPython.

use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star_kwonly_kw};
use crate::builtin_modules::threading::support::try_catch;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::handler::send_error_status;
use super::support::{
    add, affix, attr, call, call_builtin, call_expanded, call_global, call_global_kw,
    chain_context, contains, getitem, global, global_path, in_values, len_of, method, method_kw,
    on_error, percent_str, set_attr, status, str_of, truthy, try_except_pass, try_finally, unpack,
    unpack2,
};

const INIT: Sig = sig_star_kwonly_kw(
    "SimpleHTTPRequestHandler.__init__",
    &["self"],
    0,
    &["directory"],
);
const DO_GET: Sig = sig("SimpleHTTPRequestHandler.do_GET", &["self"], 0);
const DO_HEAD: Sig = sig("SimpleHTTPRequestHandler.do_HEAD", &["self"], 0);
const SEND_HEAD: Sig = sig("SimpleHTTPRequestHandler.send_head", &["self"], 0);
const LIST_DIRECTORY: Sig = sig(
    "SimpleHTTPRequestHandler.list_directory",
    &["self", "path"],
    0,
);
const TRANSLATE_PATH: Sig = sig(
    "SimpleHTTPRequestHandler.translate_path",
    &["self", "path"],
    0,
);
const COPYFILE: Sig = sig(
    "SimpleHTTPRequestHandler.copyfile",
    &["self", "source", "outputfile"],
    0,
);
const GUESS_TYPE: Sig = sig("SimpleHTTPRequestHandler.guess_type", &["self", "path"], 0);

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let mut directory = b.or_none(1);
    let rest = std::mem::take(&mut b.var_pos);
    let kwargs = std::mem::take(&mut b.var_kw);
    if directory.is_none() {
        directory = call_global(interp, &["os", "getcwd"], &[])?;
    }
    let directory = call_global(interp, &["os", "fspath"], &[directory])?;
    set_attr(interp, &this, "directory", directory)?;
    // super().__init__(*args, **kwargs)
    let class = global(interp, "SimpleHTTPRequestHandler")?;
    let proxy = call_builtin(interp, "super", &[class, this])?;
    let base_init = attr(interp, &proxy, "__init__")?;
    call_expanded(interp, base_init, rest, kwargs)?;
    Ok(Value::none())
}

pub(super) fn do_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DO_GET, args)?.req(0);
    let f = method(interp, &this, "send_head", &[])?;
    if truthy(interp, &f)? {
        try_finally(
            interp,
            |interp| {
                let wfile = attr(interp, &this, "wfile")?;
                method(interp, &this, "copyfile", &[f.clone(), wfile])
            },
            |interp| method(interp, &f, "close", &[]).map(|_| ()),
        )?;
    }
    Ok(Value::none())
}

pub(super) fn do_head(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&DO_HEAD, args)?.req(0);
    let f = method(interp, &this, "send_head", &[])?;
    if truthy(interp, &f)? {
        method(interp, &f, "close", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn send_head(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SEND_HEAD, args)?.req(0);
    send_head_impl(interp, &this)
}

/// `SimpleHTTPRequestHandler.send_head(self)`.
pub(super) fn send_head_impl(interp: &mut Interpreter, this: &Value) -> Result<Value> {
    let request_path = attr(interp, this, "path")?;
    let mut path = method(interp, this, "translate_path", &[request_path])?;
    let is_dir = call_global(
        interp,
        &["os", "path", "isdir"],
        std::slice::from_ref(&path),
    )?;
    if truthy(interp, &is_dir)? {
        let request_path = attr(interp, this, "path")?;
        let parts = call_global(interp, &["urllib", "parse", "urlsplit"], &[request_path])?;
        let parts_path = attr(interp, &parts, "path")?;
        if !affix(interp, &parts_path, "endswith", "/")? {
            // redirect browser - doing basically what apache does
            let moved = status(interp, "MOVED_PERMANENTLY")?;
            method(interp, this, "send_response", &[moved])?;
            let mut new_parts = Vec::with_capacity(5);
            for i in 0..5 {
                let part = getitem(interp, &parts, Value::int(i))?;
                new_parts.push(if i == 2 {
                    add(interp, &part, &Value::string("/"))?
                } else {
                    part
                });
            }
            let new_url = call_global(
                interp,
                &["urllib", "parse", "urlunsplit"],
                &[Value::tuple(new_parts)],
            )?;
            method(
                interp,
                this,
                "send_header",
                &[Value::string("Location"), new_url],
            )?;
            method(
                interp,
                this,
                "send_header",
                &[Value::string("Content-Length"), Value::string("0")],
            )?;
            method(interp, this, "end_headers", &[])?;
            return Ok(Value::none());
        }
        let index_pages = attr(interp, this, "index_pages")?;
        let mut found = false;
        for index in interp.collect_iterable(&index_pages)? {
            let index = call_global(interp, &["os", "path", "join"], &[path.clone(), index])?;
            let is_file = call_global(
                interp,
                &["os", "path", "isfile"],
                std::slice::from_ref(&index),
            )?;
            if truthy(interp, &is_file)? {
                path = index;
                found = true;
                break;
            }
        }
        if !found {
            return method(interp, this, "list_directory", &[path]);
        }
    }
    let ctype = method(interp, this, "guess_type", std::slice::from_ref(&path))?;
    // check for trailing "/" which should return 404. See Issue17324
    // The test for this was added in test_httpserver.py
    // However, some OS platforms accept a trailingSlash as a filename
    // See discussion on python-dev and Issue34711 regarding
    // parsing and rejection of filenames with a trailing slash
    if affix(interp, &path, "endswith", "/")? {
        send_error_status(
            interp,
            this,
            "NOT_FOUND",
            Some(Value::string("File not found")),
            None,
        )?;
        return Ok(Value::none());
    }
    let opened = try_except_pass(interp, &["OSError"], |interp| {
        let open = global(interp, "open")?;
        call(interp, open, &[path.clone(), Value::string("rb")])
    })?;
    let Some(f) = opened else {
        send_error_status(
            interp,
            this,
            "NOT_FOUND",
            Some(Value::string("File not found")),
            None,
        )?;
        return Ok(Value::none());
    };

    on_error(
        interp,
        |interp| serve_file(interp, this, &f, &ctype),
        |interp| method(interp, &f, "close", &[]).map(|_| ()),
    )
}

/// The `try:` block of `send_head()` once the file is open.
fn serve_file(interp: &mut Interpreter, this: &Value, f: &Value, ctype: &Value) -> Result<Value> {
    let fileno = method(interp, f, "fileno", &[])?;
    let fs = call_global(interp, &["os", "fstat"], &[fileno])?;
    // Use browser cache if possible
    let headers = attr(interp, this, "headers")?;
    let mut conditional = contains(interp, &Value::string("If-Modified-Since"), &headers)?;
    if conditional {
        let headers = attr(interp, this, "headers")?;
        conditional = !contains(interp, &Value::string("If-None-Match"), &headers)?;
    }
    if conditional && not_modified_since(interp, this, &fs)? {
        let code = status(interp, "NOT_MODIFIED")?;
        method(interp, this, "send_response", &[code])?;
        method(interp, this, "end_headers", &[])?;
        method(interp, f, "close", &[])?;
        return Ok(Value::none());
    }

    let ok = status(interp, "OK")?;
    method(interp, this, "send_response", &[ok])?;
    method(
        interp,
        this,
        "send_header",
        &[Value::string("Content-type"), ctype.clone()],
    )?;
    let size = getitem(interp, &fs, Value::int(6))?;
    let size = str_of(interp, &size)?;
    method(
        interp,
        this,
        "send_header",
        &[Value::string("Content-Length"), size],
    )?;
    let mtime = attr(interp, &fs, "st_mtime")?;
    let modified = method(interp, this, "date_time_string", &[mtime])?;
    method(
        interp,
        this,
        "send_header",
        &[Value::string("Last-Modified"), modified],
    )?;
    method(interp, this, "end_headers", &[])?;
    Ok(f.clone())
}

/// Compare `If-Modified-Since` and the time of last file modification:
/// whether the browser's copy is still current.
fn not_modified_since(interp: &mut Interpreter, this: &Value, fs: &Value) -> Result<bool> {
    let parsed = try_except_pass(
        interp,
        &["TypeError", "IndexError", "OverflowError", "ValueError"],
        |interp| {
            let headers = attr(interp, this, "headers")?;
            let value = getitem(interp, &headers, Value::string("If-Modified-Since"))?;
            call_global(
                interp,
                &["email", "utils", "parsedate_to_datetime"],
                &[value],
            )
        },
    )?;
    // ignore ill-formed values
    let Some(mut ims) = parsed else {
        return Ok(false);
    };
    let tzinfo = attr(interp, &ims, "tzinfo")?;
    if tzinfo.is_none() {
        // obsolete format with no timezone, cf.
        // https://tools.ietf.org/html/rfc7231#section-7.1.1.1
        let utc = global_path(interp, &["datetime", "timezone", "utc"])?;
        ims = method_kw(interp, &ims, "replace", &[], &[("tzinfo", utc)])?;
    }
    let tzinfo = attr(interp, &ims, "tzinfo")?;
    let utc = global_path(interp, &["datetime", "timezone", "utc"])?;
    if !tzinfo.is_identical_to(&utc) {
        return Ok(false);
    }
    // compare to UTC datetime of last modification
    let mtime = attr(interp, fs, "st_mtime")?;
    let utc = global_path(interp, &["datetime", "timezone", "utc"])?;
    let last_modif = call_global(
        interp,
        &["datetime", "datetime", "fromtimestamp"],
        &[mtime, utc],
    )?;
    // remove microseconds, like in If-Modified-Since
    let last_modif = method_kw(
        interp,
        &last_modif,
        "replace",
        &[],
        &[("microsecond", Value::int(0))],
    )?;
    super::support::compare(interp, &last_modif, crate::ast::BinaryOp::Le, &ims)
}

/// `operator.methodcaller('lower')`, the `key=lambda a: a.lower()` of the
/// directory listing sort.
fn lower_key(interp: &mut Interpreter) -> Result<Value> {
    let operator = interp.load_module("operator")?;
    let caller = attr(interp, &operator, "methodcaller")?;
    call(interp, caller, &[Value::string("lower")])
}

pub(super) fn list_directory(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&LIST_DIRECTORY, args)?;
    let this = b.req(0);
    let path = b.req(1);
    let listed = try_catch(interp, |interp| {
        call_global(interp, &["os", "listdir"], std::slice::from_ref(&path))
    })?;
    let entries = match listed {
        Ok(entries) => entries,
        Err(caught) if caught.is("OSError") => {
            caught.handle(interp, |interp, exc| {
                send_error_status(
                    interp,
                    &this,
                    "NOT_FOUND",
                    Some(Value::string("No permission to list directory")),
                    None,
                )
                .map_err(|err| chain_context(interp, err, exc))
            })?;
            return Ok(Value::none());
        }
        Err(caught) => return Err(caught.reraise()),
    };
    let key = lower_key(interp)?;
    method_kw(interp, &entries, "sort", &[], &[("key", key)])?;
    let mut r: Vec<Value> = Vec::new();
    let request_path = attr(interp, &this, "path")?;
    let unquoted = try_catch(interp, |interp| {
        call_global_kw(
            interp,
            &["urllib", "parse", "unquote"],
            std::slice::from_ref(&request_path),
            &[("errors", Value::string("surrogatepass"))],
        )
    })?;
    let displaypath = match unquoted {
        Ok(text) => text,
        Err(caught) if caught.is("UnicodeDecodeError") => {
            caught.handle(interp, |interp, exc| {
                let request_path = attr(interp, &this, "path")?;
                call_global(interp, &["urllib", "parse", "unquote"], &[request_path])
                    .map_err(|err| chain_context(interp, err, exc))
            })?
        }
        Err(caught) => return Err(caught.reraise()),
    };
    let displaypath = call_global_kw(
        interp,
        &["html", "escape"],
        &[displaypath],
        &[("quote", Value::bool_(false))],
    )?;
    let enc = call_global(interp, &["sys", "getfilesystemencoding"], &[])?;
    let displaypath_text = format_field(interp, &displaypath)?;
    let enc_text = format_field(interp, &enc)?;
    let title = format!("Directory listing for {displaypath_text}");
    r.push(Value::string("<!DOCTYPE HTML>"));
    r.push(Value::string("<html lang=\"en\">"));
    r.push(Value::string("<head>"));
    r.push(Value::string(format!("<meta charset=\"{enc_text}\">")));
    r.push(Value::string(format!("<title>{title}</title>\n</head>")));
    r.push(Value::string(format!("<body>\n<h1>{title}</h1>")));
    r.push(Value::string("<hr>\n<ul>"));
    for name in interp.collect_iterable(&entries)? {
        let fullname = call_global(
            interp,
            &["os", "path", "join"],
            &[path.clone(), name.clone()],
        )?;
        let mut displayname = name.clone();
        let mut linkname = name.clone();
        // Append / for directories or @ for symbolic links
        let is_dir = call_global(
            interp,
            &["os", "path", "isdir"],
            std::slice::from_ref(&fullname),
        )?;
        if truthy(interp, &is_dir)? {
            displayname = add(interp, &name, &Value::string("/"))?;
            linkname = add(interp, &name, &Value::string("/"))?;
        }
        let is_link = call_global(interp, &["os", "path", "islink"], &[fullname])?;
        if truthy(interp, &is_link)? {
            displayname = add(interp, &name, &Value::string("@"))?;
            // Note: a link to a directory displays with @ and links with /
        }
        let quoted = call_global_kw(
            interp,
            &["urllib", "parse", "quote"],
            &[linkname],
            &[("errors", Value::string("surrogatepass"))],
        )?;
        let shown = call_global_kw(
            interp,
            &["html", "escape"],
            &[displayname],
            &[("quote", Value::bool_(false))],
        )?;
        r.push(percent_str(
            interp,
            "<li><a href=\"%s\">%s</a></li>",
            vec![quoted, shown],
        )?);
    }
    r.push(Value::string("</ul>\n<hr>\n</body>\n</html>\n"));
    let text = method(interp, &Value::string("\n"), "join", &[Value::list(r)])?;
    let encoded = method(
        interp,
        &text,
        "encode",
        &[enc.clone(), Value::string("surrogateescape")],
    )?;
    let bytes_io = global_path(interp, &["io", "BytesIO"])?;
    let f = call(interp, bytes_io, &[])?;
    method(interp, &f, "write", std::slice::from_ref(&encoded))?;
    method(interp, &f, "seek", &[Value::int(0)])?;
    let ok = status(interp, "OK")?;
    method(interp, &this, "send_response", &[ok])?;
    let content_type = percent_str(interp, "text/html; charset=%s", vec![enc])?;
    method(
        interp,
        &this,
        "send_header",
        &[Value::string("Content-type"), content_type],
    )?;
    let length = len_of(interp, &encoded)?;
    let length = str_of(interp, &length)?;
    method(
        interp,
        &this,
        "send_header",
        &[Value::string("Content-Length"), length],
    )?;
    method(interp, &this, "end_headers", &[])?;
    Ok(f)
}

/// An f-string `{value}` field: `format(value, '')`.
fn format_field(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let formatted = match value.kind() {
        crate::value::ValueKind::Str(_) => value.clone(),
        _ => call_builtin(interp, "format", std::slice::from_ref(value))?,
    };
    Ok(formatted.as_str().unwrap_or_default().to_string())
}

pub(super) fn translate_path(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&TRANSLATE_PATH, args)?;
    let this = b.req(0);
    let mut path = b.req(1);
    // abandon query parameters
    for separator in ["?", "#"] {
        let parts = method(
            interp,
            &path,
            "split",
            &[Value::string(separator), Value::int(1)],
        )?;
        path = getitem(interp, &parts, Value::int(0))?;
    }
    // Don't forget explicit trailing slash when normalizing. Issue17324
    let stripped = method(interp, &path, "rstrip", &[])?;
    let trailing_slash = affix(interp, &stripped, "endswith", "/")?;
    let unquoted = try_catch(interp, |interp| {
        call_global_kw(
            interp,
            &["urllib", "parse", "unquote"],
            std::slice::from_ref(&path),
            &[("errors", Value::string("surrogatepass"))],
        )
    })?;
    path = match unquoted {
        Ok(text) => text,
        Err(caught) if caught.is("UnicodeDecodeError") => {
            let original = path.clone();
            caught.handle(interp, |interp, exc| {
                call_global(interp, &["urllib", "parse", "unquote"], &[original])
                    .map_err(|err| chain_context(interp, err, exc))
            })?
        }
        Err(caught) => return Err(caught.reraise()),
    };
    path = call_global(interp, &["posixpath", "normpath"], &[path])?;
    let words = method(interp, &path, "split", &[Value::string("/")])?;
    let words = interp.collect_iterable(&words)?;
    path = attr(interp, &this, "directory")?;
    let curdir = global_path(interp, &["os", "curdir"])?;
    let pardir = global_path(interp, &["os", "pardir"])?;
    let special = [curdir, pardir];
    for word in words {
        // filter(None, words)
        if !truthy(interp, &word)? {
            continue;
        }
        let dirname = call_global(
            interp,
            &["os", "path", "dirname"],
            std::slice::from_ref(&word),
        )?;
        if truthy(interp, &dirname)? || in_values(interp, &word, &special)? {
            // Ignore components that are not a simple file/directory name
            continue;
        }
        path = call_global(interp, &["os", "path", "join"], &[path, word])?;
    }
    if trailing_slash {
        path = add(interp, &path, &Value::string("/"))?;
    }
    Ok(path)
}

pub(super) fn copyfile(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&COPYFILE, args)?;
    b.req(0);
    let source = b.req(1);
    let outputfile = b.req(2);
    call_global(interp, &["shutil", "copyfileobj"], &[source, outputfile])?;
    Ok(Value::none())
}

pub(super) fn guess_type(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GUESS_TYPE, args)?;
    let this = b.req(0);
    let path = b.req(1);
    let split = call_global(
        interp,
        &["posixpath", "splitext"],
        std::slice::from_ref(&path),
    )?;
    let (_base, ext) = unpack2(interp, &split)?;
    let extensions_map = attr(interp, &this, "extensions_map")?;
    if contains(interp, &ext, &extensions_map)? {
        let extensions_map = attr(interp, &this, "extensions_map")?;
        return getitem(interp, &extensions_map, ext);
    }
    let ext = method(interp, &ext, "lower", &[])?;
    let extensions_map = attr(interp, &this, "extensions_map")?;
    if contains(interp, &ext, &extensions_map)? {
        let extensions_map = attr(interp, &this, "extensions_map")?;
        return getitem(interp, &extensions_map, ext);
    }
    let guessed = call_global(interp, &["mimetypes", "guess_type"], &[path])?;
    let mut parts = unpack(interp, &guessed, 2)?;
    let guess = parts.swap_remove(0);
    if truthy(interp, &guess)? {
        return Ok(guess);
    }
    Ok(Value::string("application/octet-stream"))
}
