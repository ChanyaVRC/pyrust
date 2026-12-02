//! XML/HTML/text serialization, namespace registry (`_namespace_map`,
//! `register_namespace`), `tostring`, `tostringlist`, `dump`, and `indent`.

use std::collections::HashMap;

use super::{
    bind, call, call_kw, call_method, comment_fn, element_tree_class, is_element_tree_instance,
    is_qname_instance, namespace_map_dict, pi_fn, render_repr, required, str_text, truthy,
    type_error, type_name, value_str,
};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyKey, PySet, Value, ValueKind};

pub(super) const HTML_EMPTY_TAGS: &[&str] = &[
    "area", "base", "basefont", "br", "col", "embed", "frame", "hr", "img", "input", "isindex",
    "link", "meta", "param", "source", "track", "wbr",
];

pub(super) const DEFAULT_NAMESPACES: &[(&str, &str)] = &[
    ("http://www.w3.org/XML/1998/namespace", "xml"),
    ("http://www.w3.org/1999/xhtml", "html"),
    ("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "rdf"),
    ("http://schemas.xmlsoap.org/wsdl/", "wsdl"),
    ("http://www.w3.org/2001/XMLSchema", "xs"),
    ("http://www.w3.org/2001/XMLSchema-instance", "xsi"),
    ("http://purl.org/dc/elements/1.1/", "dc"),
];

pub(super) fn make_html_empty_set() -> Value {
    let mut set = PySet::default();
    for tag in HTML_EMPTY_TAGS {
        set.insert(PyKey::str_from(tag));
    }
    Value::set(set)
}

pub(super) fn raise_serialization_error(interp: &mut Interpreter, value: &Value) -> PyError {
    let repr = render_repr(interp, value).unwrap_or_else(|_| "?".to_string());
    type_error(format!(
        "cannot serialize {repr} (type {})",
        type_name(value)
    ))
}

/// `register_namespace(prefix, uri)`.
pub(super) fn register_namespace(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [prefix_val, uri_val] = bind("register_namespace", ["prefix", "uri"], 0, args)?;
    let prefix_val = required(prefix_val);
    let uri_val = required(uri_val);

    let Some(prefix) = str_text(&prefix_val) else {
        return Err(type_error(format!(
            "expected string or bytes-like object, got '{}'",
            type_name(&prefix_val)
        )));
    };
    let prefix_owned = prefix.into_owned();
    if let Some(rest) = prefix_owned.strip_prefix("ns")
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(PyError::named(
            "ValueError",
            "Prefix format reserved for internal use",
        ));
    }

    let ns_map = namespace_map_dict()?;
    let items_val = call_method(interp, &ns_map, "items", &[])?;
    let pairs = interp.collect_iterable(&items_val)?;
    for pair in pairs {
        let kv = interp.collect_iterable(&pair)?;
        if kv.len() != 2 {
            continue;
        }
        let key_eq = super::py_eq(interp, &kv[0], &uri_val)?;
        let val_eq = super::py_eq(interp, &kv[1], &prefix_val)?;
        if key_eq || val_eq {
            let _ = call_method(interp, &ns_map, "pop", &[kv[0].clone(), Value::none()]);
        }
    }
    interp.dict_set_value(&ns_map, uri_val, prefix_val)?;
    Ok(Value::none())
}

/// Snapshot the per-interpreter `_namespace_map` into a Rust `Vec<(String, String)>`.
pub(super) fn snapshot_namespace_map() -> Result<Vec<(String, String)>> {
    let ns_map = namespace_map_dict()?;
    let mut out = Vec::new();
    if let Some(d) = ns_map.as_dict() {
        for (k, v) in d.iter() {
            if let PyKey::Str(ks) = k
                && let Some(kstr) = ks.as_str()
                && let Some(vs) = str_text(v)
            {
                out.push((kstr.to_string(), vs.into_owned()));
            }
        }
    }
    Ok(out)
}

pub(super) fn escape_cdata_str(text: &str) -> String {
    if !text.contains(['&', '<', '>']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn escape_attrib_str(text: &str) -> String {
    if !text.contains(['&', '<', '>', '"', '\r', '\n', '\t']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            '\n' => out.push_str("&#10;"),
            '\t' => out.push_str("&#09;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn escape_attrib_html_str(text: &str) -> String {
    if !text.contains(['&', '>', '"']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn require_str(interp: &mut Interpreter, value: &Value) -> Result<String> {
    match str_text(value) {
        Some(s) => Ok(s.into_owned()),
        None => Err(raise_serialization_error(interp, value)),
    }
}

/// Collect `qnames` (full Clark name -> serialized `prefix:local` or `local`)
/// and `namespaces` (`uri -> prefix`) for `elem`.
fn collect_namespaces(
    interp: &mut Interpreter,
    elem: &Value,
    default_namespace: Option<&str>,
) -> Result<(HashMap<String, String>, HashMap<String, String>)> {
    let ns_map_entries = snapshot_namespace_map()?;
    let ns_map: HashMap<String, String> = ns_map_entries.into_iter().collect();

    let mut qnames: HashMap<String, String> = HashMap::new();
    let mut namespaces: HashMap<String, String> = HashMap::new();
    if let Some(def_ns) = default_namespace
        && !def_ns.is_empty()
    {
        namespaces.insert(def_ns.to_string(), String::new());
    }

    let has_default = default_namespace.is_some_and(|s| !s.is_empty());

    let mut add_qname = |qname: &str| -> Result<()> {
        if qnames.contains_key(qname) {
            return Ok(());
        }
        if let Some(rest) = qname.strip_prefix('{') {
            if let Some((uri, tag)) = rest.rsplit_once('}') {
                let prefix = if let Some(p) = namespaces.get(uri) {
                    p.clone()
                } else {
                    let p = match ns_map.get(uri) {
                        Some(mapped) => mapped.clone(),
                        None => format!("ns{}", namespaces.len()),
                    };
                    if p != "xml" {
                        namespaces.insert(uri.to_string(), p.clone());
                    }
                    p
                };
                if !prefix.is_empty() {
                    qnames.insert(qname.to_string(), format!("{prefix}:{tag}"));
                } else {
                    qnames.insert(qname.to_string(), tag.to_string());
                }
                return Ok(());
            }
            // Malformed '{' without '}': Python rsplit raises ValueError
            return Err(PyError::named(
                "ValueError",
                "not enough values to unpack (expected 2, got 1)",
            ));
        }
        if has_default {
            return Err(PyError::named(
                "ValueError",
                "cannot use non-qualified names with default_namespace option",
            ));
        }
        qnames.insert(qname.to_string(), qname.to_string());
        Ok(())
    };

    let cm_fn = comment_fn()?;
    let pi_f = pi_fn()?;

    let iter_val = call_method(interp, elem, "iter", &[])?;
    let all_elems = interp.collect_iterable(&iter_val)?;
    for el in all_elems {
        let tag = interp.get_attr(&el, "tag")?;
        if is_qname_instance(&tag) {
            let text_val = interp.get_attr(&tag, "text")?;
            let text = require_str(interp, &text_val)?;
            add_qname(&text)?;
        } else if let Some(s) = str_text(&tag) {
            add_qname(s.as_ref())?;
        } else if !tag.is_none() && !tag.is_identical_to(&cm_fn) && !tag.is_identical_to(&pi_f) {
            return Err(raise_serialization_error(interp, &tag));
        }

        let items_val = call_method(interp, &el, "items", &[])?;
        for pair in interp.collect_iterable(&items_val)? {
            let kv = interp.collect_iterable(&pair)?;
            if kv.len() != 2 {
                continue;
            }
            let key_val = if is_qname_instance(&kv[0]) {
                interp.get_attr(&kv[0], "text")?
            } else {
                kv[0].clone()
            };
            let key_s = require_str(interp, &key_val)?;
            add_qname(&key_s)?;
            if is_qname_instance(&kv[1]) {
                let v_text = interp.get_attr(&kv[1], "text")?;
                let v_s = require_str(interp, &v_text)?;
                add_qname(&v_s)?;
            }
        }

        let text = interp.get_attr(&el, "text")?;
        if is_qname_instance(&text) {
            let t_text = interp.get_attr(&text, "text")?;
            let t_s = require_str(interp, &t_text)?;
            add_qname(&t_s)?;
        }
    }

    Ok((qnames, namespaces))
}

fn serialize_xml(
    interp: &mut Interpreter,
    chunks: &mut Vec<String>,
    elem: &Value,
    qnames: &HashMap<String, String>,
    namespaces: Option<&HashMap<String, String>>,
    short_empty_elements: bool,
) -> Result<()> {
    let cm_fn = comment_fn()?;
    let pi_f = pi_fn()?;
    let tag = interp.get_attr(elem, "tag")?;
    let text = interp.get_attr(elem, "text")?;

    if tag.is_identical_to(&cm_fn) {
        let s = value_str(interp, &text)?;
        chunks.push(format!("<!--{s}-->"));
    } else if tag.is_identical_to(&pi_f) {
        let s = value_str(interp, &text)?;
        chunks.push(format!("<?{s}?>"));
    } else if tag.is_none() {
        if truthy(interp, &text)? {
            let ts = require_str(interp, &text)?;
            chunks.push(escape_cdata_str(&ts));
        }
        let kids = super::element::children_snapshot(interp, elem)?;
        for child in kids {
            serialize_xml(interp, chunks, &child, qnames, None, short_empty_elements)?;
        }
    } else {
        let tag_key = if is_qname_instance(&tag) {
            let tv = interp.get_attr(&tag, "text")?;
            require_str(interp, &tv)?
        } else {
            require_str(interp, &tag)?
        };
        let qtag = qnames.get(&tag_key).cloned().unwrap_or(tag_key);
        chunks.push(format!("<{qtag}"));

        let items_val = call_method(interp, elem, "items", &[])?;
        let items = interp.collect_iterable(&items_val)?;
        let has_ns = namespaces.is_some_and(|n| !n.is_empty());
        if !items.is_empty() || has_ns {
            if let Some(ns) = namespaces {
                let mut ns_pairs: Vec<(&String, &String)> = ns.iter().collect();
                ns_pairs.sort_by(|a, b| a.1.cmp(b.1));
                for (uri, prefix) in ns_pairs {
                    let esc_uri = escape_attrib_str(uri);
                    if prefix.is_empty() {
                        chunks.push(format!(" xmlns=\"{esc_uri}\""));
                    } else {
                        chunks.push(format!(" xmlns:{prefix}=\"{esc_uri}\""));
                    }
                }
            }
            for pair in items {
                let kv = interp.collect_iterable(&pair)?;
                if kv.len() != 2 {
                    continue;
                }
                let k_val = if is_qname_instance(&kv[0]) {
                    interp.get_attr(&kv[0], "text")?
                } else {
                    kv[0].clone()
                };
                let k_s = require_str(interp, &k_val)?;
                let qk = qnames.get(&k_s).cloned().unwrap_or(k_s);
                let v_str = if is_qname_instance(&kv[1]) {
                    let vt = interp.get_attr(&kv[1], "text")?;
                    let vs = require_str(interp, &vt)?;
                    qnames.get(&vs).cloned().unwrap_or(vs)
                } else {
                    let vs = require_str(interp, &kv[1])?;
                    escape_attrib_str(&vs)
                };
                chunks.push(format!(" {qk}=\"{v_str}\""));
            }
        }

        let kids = super::element::children_snapshot(interp, elem)?;
        let has_text = truthy(interp, &text)?;
        if has_text || !kids.is_empty() || !short_empty_elements {
            chunks.push(">".to_string());
            if has_text {
                let ts = require_str(interp, &text)?;
                chunks.push(escape_cdata_str(&ts));
            }
            for child in kids {
                serialize_xml(interp, chunks, &child, qnames, None, short_empty_elements)?;
            }
            chunks.push(format!("</{qtag}>"));
        } else {
            chunks.push(" />".to_string());
        }
    }

    let tail = interp.get_attr(elem, "tail")?;
    if truthy(interp, &tail)? {
        let ts = require_str(interp, &tail)?;
        chunks.push(escape_cdata_str(&ts));
    }
    Ok(())
}

fn serialize_html(
    interp: &mut Interpreter,
    chunks: &mut Vec<String>,
    elem: &Value,
    qnames: &HashMap<String, String>,
    namespaces: Option<&HashMap<String, String>>,
) -> Result<()> {
    let cm_fn = comment_fn()?;
    let pi_f = pi_fn()?;
    let tag = interp.get_attr(elem, "tag")?;
    let text = interp.get_attr(elem, "text")?;

    if tag.is_identical_to(&cm_fn) {
        let ts = require_str(interp, &text)?;
        chunks.push(format!("<!--{}-->", escape_cdata_str(&ts)));
    } else if tag.is_identical_to(&pi_f) {
        let ts = require_str(interp, &text)?;
        chunks.push(format!("<?{}?>", escape_cdata_str(&ts)));
    } else if tag.is_none() {
        if truthy(interp, &text)? {
            let ts = require_str(interp, &text)?;
            chunks.push(escape_cdata_str(&ts));
        }
        let kids = super::element::children_snapshot(interp, elem)?;
        for child in kids {
            serialize_html(interp, chunks, &child, qnames, None)?;
        }
    } else {
        let tag_key = if is_qname_instance(&tag) {
            let tv = interp.get_attr(&tag, "text")?;
            require_str(interp, &tv)?
        } else {
            require_str(interp, &tag)?
        };
        let qtag = qnames.get(&tag_key).cloned().unwrap_or(tag_key);
        chunks.push(format!("<{qtag}"));

        let items_val = call_method(interp, elem, "items", &[])?;
        let items = interp.collect_iterable(&items_val)?;
        let has_ns = namespaces.is_some_and(|n| !n.is_empty());
        if !items.is_empty() || has_ns {
            if let Some(ns) = namespaces {
                let mut ns_pairs: Vec<(&String, &String)> = ns.iter().collect();
                ns_pairs.sort_by(|a, b| a.1.cmp(b.1));
                for (uri, prefix) in ns_pairs {
                    let esc_uri = escape_attrib_str(uri);
                    if prefix.is_empty() {
                        chunks.push(format!(" xmlns=\"{esc_uri}\""));
                    } else {
                        chunks.push(format!(" xmlns:{prefix}=\"{esc_uri}\""));
                    }
                }
            }
            for pair in items {
                let kv = interp.collect_iterable(&pair)?;
                if kv.len() != 2 {
                    continue;
                }
                let k_val = if is_qname_instance(&kv[0]) {
                    interp.get_attr(&kv[0], "text")?
                } else {
                    kv[0].clone()
                };
                let k_s = require_str(interp, &k_val)?;
                let qk = qnames.get(&k_s).cloned().unwrap_or(k_s);
                let v_str = if is_qname_instance(&kv[1]) {
                    let vt = interp.get_attr(&kv[1], "text")?;
                    let vs = require_str(interp, &vt)?;
                    qnames.get(&vs).cloned().unwrap_or(vs)
                } else {
                    let vs = require_str(interp, &kv[1])?;
                    escape_attrib_html_str(&vs)
                };
                chunks.push(format!(" {qk}=\"{v_str}\""));
            }
        }
        chunks.push(">".to_string());

        let ltag = qtag.to_ascii_lowercase();
        if truthy(interp, &text)? {
            let ts = require_str(interp, &text)?;
            if ltag == "script" || ltag == "style" {
                chunks.push(ts);
            } else {
                chunks.push(escape_cdata_str(&ts));
            }
        }
        let kids = super::element::children_snapshot(interp, elem)?;
        for child in kids {
            serialize_html(interp, chunks, &child, qnames, None)?;
        }
        if !HTML_EMPTY_TAGS.contains(&ltag.as_str()) {
            chunks.push(format!("</{qtag}>"));
        }
    }

    let tail = interp.get_attr(elem, "tail")?;
    if truthy(interp, &tail)? {
        let ts = require_str(interp, &tail)?;
        chunks.push(escape_cdata_str(&ts));
    }
    Ok(())
}

fn serialize_text(interp: &mut Interpreter, chunks: &mut Vec<String>, elem: &Value) -> Result<()> {
    let iter = call_method(interp, elem, "itertext", &[])?;
    for part in interp.collect_iterable(&iter)? {
        let ps = require_str(interp, &part)?;
        chunks.push(ps);
    }
    let tail = interp.get_attr(elem, "tail")?;
    if truthy(interp, &tail)? {
        let ts = require_str(interp, &tail)?;
        chunks.push(ts);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn serialize_to_chunks(
    interp: &mut Interpreter,
    elem: &Value,
    encoding: Option<&str>,
    xml_declaration: Option<bool>,
    default_namespace: Option<&str>,
    method: Option<&str>,
    short_empty_elements: bool,
    declared_encoding: &str,
) -> Result<Vec<String>> {
    let method = match method {
        None | Some("") => "xml",
        Some(m) => m,
    };
    if !matches!(method, "xml" | "html" | "text") {
        return Err(PyError::named(
            "ValueError",
            format!("unknown method {method:?}"),
        ));
    }
    let enc = match encoding {
        None | Some("") => "us-ascii",
        Some(e) => e,
    };

    let mut chunks = Vec::new();
    let emit_decl = method == "xml"
        && match xml_declaration {
            Some(true) => true,
            Some(false) => false,
            None => {
                !enc.eq_ignore_ascii_case("unicode")
                    && !declared_encoding.eq_ignore_ascii_case("utf-8")
                    && !declared_encoding.eq_ignore_ascii_case("us-ascii")
            }
        };
    if emit_decl {
        chunks.push(format!(
            "<?xml version='1.0' encoding='{declared_encoding}'?>\n"
        ));
    }

    match method {
        "text" => serialize_text(interp, &mut chunks, elem)?,
        "xml" => {
            let (qnames, namespaces) = collect_namespaces(interp, elem, default_namespace)?;
            serialize_xml(
                interp,
                &mut chunks,
                elem,
                &qnames,
                Some(&namespaces),
                short_empty_elements,
            )?;
        }
        "html" => {
            let (qnames, namespaces) = collect_namespaces(interp, elem, default_namespace)?;
            serialize_html(interp, &mut chunks, elem, &qnames, Some(&namespaces))?;
        }
        _ => unreachable!(),
    }

    Ok(chunks)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn write_serialized(
    interp: &mut Interpreter,
    elem: &Value,
    file_or_filename: Value,
    encoding: Option<String>,
    xml_declaration: Option<bool>,
    default_namespace: Option<String>,
    method: Option<String>,
    short_empty_elements: bool,
) -> Result<()> {
    let enc = match encoding.as_deref() {
        None | Some("") => "us-ascii".to_string(),
        Some(e) => e.to_string(),
    };
    let is_unicode = enc.eq_ignore_ascii_case("unicode");

    let has_write = interp.get_attr(&file_or_filename, "write").is_ok();
    let declared_enc = if is_unicode {
        if has_write {
            interp
                .get_attr(&file_or_filename, "encoding")
                .ok()
                .and_then(|v| str_text(&v).map(|s| s.into_owned()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "utf-8".to_string())
        } else {
            "utf-8".to_string()
        }
    } else {
        enc.clone()
    };

    let chunks = serialize_to_chunks(
        interp,
        elem,
        Some(&enc),
        xml_declaration,
        default_namespace.as_deref(),
        method.as_deref(),
        short_empty_elements,
        &declared_enc,
    )?;

    let (file_obj, close_file) = if has_write {
        (file_or_filename, false)
    } else if is_unicode {
        let f = call_kw(
            interp,
            Value::builtin_function("open"),
            &[file_or_filename, Value::string("w")],
            &[
                ("encoding", Value::string("utf-8")),
                ("errors", Value::string("xmlcharrefreplace")),
            ],
        )?;
        (f, true)
    } else {
        let f = call(
            interp,
            Value::builtin_function("open"),
            &[file_or_filename, Value::string("wb")],
        )?;
        (f, true)
    };

    let write_res = (|| -> Result<()> {
        let write_fn = interp.get_attr(&file_obj, "write")?;
        if is_unicode {
            for chunk in chunks {
                call(interp, write_fn.clone(), &[Value::string(chunk)])?;
            }
        } else {
            let full = chunks.concat();
            let encoded = encode_str_xmlcharref(interp, &full, &enc)?;
            call(interp, write_fn, &[encoded])?;
        }
        Ok(())
    })();

    if close_file {
        let _ = call_method(interp, &file_obj, "close", &[]);
    }
    write_res
}

fn encode_str_xmlcharref(interp: &mut Interpreter, text: &str, encoding: &str) -> Result<Value> {
    let s = Value::string(text);
    call_method(
        interp,
        &s,
        "encode",
        &[Value::string(encoding), Value::string("xmlcharrefreplace")],
    )
}

// ── Argument parsing helpers ─────────────────────────────────────────────────

#[allow(clippy::type_complexity)]
pub(super) fn parse_write_args(
    args: &[ExpandedCallArg],
) -> Result<(
    Value,
    Value,
    Option<String>,
    Option<bool>,
    Option<String>,
    Option<String>,
    bool,
)> {
    // write(self, file_or_filename, encoding=None, xml_declaration=None,
    //       default_namespace=None, method=None, *, short_empty_elements=True)
    let mut slots: [Option<Value>; 6] = std::array::from_fn(|_| None);
    let mut short_empty: Option<Value> = None;
    let pos_names = [
        "self",
        "file_or_filename",
        "encoding",
        "xml_declaration",
        "default_namespace",
        "method",
    ];
    let mut pos = 0usize;
    for arg in args {
        if let Some(name) = &arg.name {
            if name == "short_empty_elements" {
                if short_empty.is_some() {
                    return Err(type_error(
                        "ElementTree.write() got multiple values for argument 'short_empty_elements'",
                    ));
                }
                short_empty = Some(arg.value.clone());
            } else if let Some(idx) = pos_names.iter().position(|n| n == name) {
                if slots[idx].is_some() {
                    return Err(type_error(format!(
                        "ElementTree.write() got multiple values for argument '{name}'"
                    )));
                }
                slots[idx] = Some(arg.value.clone());
            } else {
                return Err(type_error(format!(
                    "ElementTree.write() got an unexpected keyword argument '{name}'"
                )));
            }
        } else {
            if pos < slots.len() {
                slots[pos] = Some(arg.value.clone());
            }
            pos += 1;
        }
    }
    if pos > slots.len() {
        return Err(type_error(format!(
            "ElementTree.write() takes from 2 to 6 positional arguments but {pos} were given"
        )));
    }
    let this = slots[0].take().ok_or_else(|| {
        type_error("ElementTree.write() missing 1 required positional argument: 'self'")
    })?;
    let file_or_filename = slots[1].take().ok_or_else(|| {
        type_error("ElementTree.write() missing 1 required positional argument: 'file_or_filename'")
    })?;
    let encoding = opt_str_arg(slots[2].take(), "encoding")?;
    let xml_declaration = opt_bool_arg(slots[3].take())?;
    let default_namespace = opt_str_arg(slots[4].take(), "default_namespace")?;
    let method = opt_str_arg(slots[5].take(), "method")?;
    let short_empty_bool = match short_empty {
        None => true,
        Some(v) => v.as_bool(),
    };
    Ok((
        this,
        file_or_filename,
        encoding,
        xml_declaration,
        default_namespace,
        method,
        short_empty_bool,
    ))
}

#[allow(clippy::type_complexity)]
fn parse_tostring_args(
    qualname: &str,
    args: &[ExpandedCallArg],
) -> Result<(
    Value,
    Option<String>,
    Option<String>,
    Option<bool>,
    Option<String>,
    bool,
)> {
    // tostring(element, encoding=None, method=None, *, xml_declaration=None,
    //          default_namespace=None, short_empty_elements=True)
    let mut pos_slots: [Option<Value>; 3] = std::array::from_fn(|_| None);
    let mut xml_decl: Option<Value> = None;
    let mut def_ns: Option<Value> = None;
    let mut short_empty: Option<Value> = None;
    let pos_names = ["element", "encoding", "method"];
    let mut pos = 0usize;
    for arg in args {
        if let Some(name) = &arg.name {
            match name.as_str() {
                "xml_declaration" => {
                    if xml_decl.is_some() {
                        return Err(type_error(format!(
                            "{qualname}() got multiple values for argument 'xml_declaration'"
                        )));
                    }
                    xml_decl = Some(arg.value.clone());
                }
                "default_namespace" => {
                    if def_ns.is_some() {
                        return Err(type_error(format!(
                            "{qualname}() got multiple values for argument 'default_namespace'"
                        )));
                    }
                    def_ns = Some(arg.value.clone());
                }
                "short_empty_elements" => {
                    if short_empty.is_some() {
                        return Err(type_error(format!(
                            "{qualname}() got multiple values for argument 'short_empty_elements'"
                        )));
                    }
                    short_empty = Some(arg.value.clone());
                }
                _ => {
                    if let Some(idx) = pos_names.iter().position(|n| n == name) {
                        if pos_slots[idx].is_some() {
                            return Err(type_error(format!(
                                "{qualname}() got multiple values for argument '{name}'"
                            )));
                        }
                        pos_slots[idx] = Some(arg.value.clone());
                    } else {
                        return Err(type_error(format!(
                            "{qualname}() got an unexpected keyword argument '{name}'"
                        )));
                    }
                }
            }
        } else {
            if pos < pos_slots.len() {
                pos_slots[pos] = Some(arg.value.clone());
            }
            pos += 1;
        }
    }
    if pos > pos_slots.len() {
        return Err(type_error(format!(
            "{qualname}() takes from 1 to 3 positional arguments but {pos} were given"
        )));
    }
    let element = pos_slots[0].take().ok_or_else(|| {
        type_error(format!(
            "{qualname}() missing 1 required positional argument: 'element'"
        ))
    })?;
    let encoding = opt_str_arg(pos_slots[1].take(), "encoding")?;
    let method = opt_str_arg(pos_slots[2].take(), "method")?;
    let xml_declaration = opt_bool_arg(xml_decl)?;
    let default_namespace = opt_str_arg(def_ns, "default_namespace")?;
    let short_empty_bool = match short_empty {
        None => true,
        Some(v) => v.as_bool(),
    };
    Ok((
        element,
        encoding,
        method,
        xml_declaration,
        default_namespace,
        short_empty_bool,
    ))
}

fn opt_str_arg(val: Option<Value>, name: &str) -> Result<Option<String>> {
    match val {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => match str_text(&v) {
            Some(s) => Ok(Some(s.into_owned())),
            None => Err(type_error(format!(
                "{name} must be str or None, not {}",
                type_name(&v)
            ))),
        },
    }
}

fn opt_bool_arg(val: Option<Value>) -> Result<Option<bool>> {
    match val {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => Ok(Some(v.as_bool())),
    }
}

// ── Public functions: tostring, tostringlist, dump, indent ───────────────────

pub(super) fn tostring(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (element, encoding, method, xml_declaration, default_namespace, short_empty) =
        parse_tostring_args("tostring", args)?;
    let exact_unicode = encoding.as_deref() == Some("unicode");
    let enc = match encoding.as_deref() {
        None | Some("") => "us-ascii",
        Some(e) => e,
    };
    if !exact_unicode && enc.eq_ignore_ascii_case("unicode") {
        return Err(type_error("a bytes-like object is required, not 'str'"));
    }
    let declared_enc = if exact_unicode { "utf-8" } else { enc };
    let chunks = serialize_to_chunks(
        interp,
        &element,
        Some(enc),
        xml_declaration,
        default_namespace.as_deref(),
        method.as_deref(),
        short_empty,
        declared_enc,
    )?;
    let full = chunks.concat();
    if exact_unicode {
        Ok(Value::string(full))
    } else {
        encode_str_xmlcharref(interp, &full, enc)
    }
}

pub(super) fn tostringlist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (element, encoding, method, xml_declaration, default_namespace, short_empty) =
        parse_tostring_args("tostringlist", args)?;
    let is_unicode = encoding
        .as_deref()
        .is_some_and(|e| e.eq_ignore_ascii_case("unicode"));
    let enc = match encoding.as_deref() {
        None | Some("") => "us-ascii",
        Some(e) => e,
    };
    let declared_enc = if is_unicode { "utf-8" } else { enc };
    let chunks = serialize_to_chunks(
        interp,
        &element,
        Some(enc),
        xml_declaration,
        default_namespace.as_deref(),
        method.as_deref(),
        short_empty,
        declared_enc,
    )?;
    if is_unicode {
        Ok(Value::list(chunks.into_iter().map(Value::string).collect()))
    } else {
        let mut out = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            out.push(encode_str_xmlcharref(interp, &chunk, enc)?);
        }
        Ok(Value::list(out))
    }
}

pub(super) fn dump(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [elem] = bind("dump", ["elem"], 0, args)?;
    let elem = required(elem);
    let tree = if is_element_tree_instance(&elem) {
        elem
    } else {
        let cls = Value::py_class(element_tree_class()?);
        call(interp, cls, &[elem])?
    };
    let sys_mod = interp.load_module("sys")?;
    let stdout = interp.get_attr(&sys_mod, "stdout")?;
    let write_method = interp.get_attr(&tree, "write")?;
    call_kw(
        interp,
        write_method,
        std::slice::from_ref(&stdout),
        &[("encoding", Value::string("unicode"))],
    )?;
    let root = call_method(interp, &tree, "getroot", &[])?;
    let tail = interp.get_attr(&root, "tail")?;
    let ends_newline = str_text(&tail).is_some_and(|s| s.ends_with('\n'));
    if !ends_newline {
        call_method(interp, &stdout, "write", &[Value::string("\n")])?;
    }
    Ok(Value::none())
}

pub(super) fn indent(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [tree_arg, space_arg, level_arg] = bind("indent", ["tree", "space", "level"], 2, args)?;
    let mut tree = required(tree_arg);
    if is_element_tree_instance(&tree) {
        tree = call_method(interp, &tree, "getroot", &[])?;
    }
    let space = match space_arg {
        None => "  ".to_string(),
        Some(v) => match str_text(&v) {
            Some(s) => s.into_owned(),
            None => {
                return Err(type_error(format!(
                    "can only concatenate str (not \"{}\") to str",
                    type_name(&v)
                )));
            }
        },
    };
    let level: i64 = match level_arg {
        None => 0,
        Some(v) => match v.kind() {
            ValueKind::Int(n) => n,
            ValueKind::Bool(b) => i64::from(b),
            _ => {
                return Err(type_error(format!(
                    "'<' not supported between instances of '{}' and 'int'",
                    type_name(&v)
                )));
            }
        },
    };
    if level < 0 {
        return Err(PyError::named(
            "ValueError",
            format!("Initial indentation level must be >= 0, got {level}"),
        ));
    }
    let kids = super::element::children_snapshot(interp, &tree)?;
    if kids.is_empty() {
        return Ok(Value::none());
    }
    let mut indentations = vec![format!("\n{}", space.repeat(level as usize))];
    indent_children(interp, &tree, 0, &space, &mut indentations)?;
    Ok(Value::none())
}

fn is_blank_or_none(val: &Value) -> bool {
    if val.is_none() {
        return true;
    }
    match str_text(val) {
        Some(s) => s.trim().is_empty(),
        None => false,
    }
}

fn indent_children(
    interp: &mut Interpreter,
    elem: &Value,
    level: usize,
    space: &str,
    indentations: &mut Vec<String>,
) -> Result<()> {
    let child_level = level + 1;
    if child_level >= indentations.len() {
        let next = format!("{}{space}", indentations[level]);
        indentations.push(next);
    }
    let child_indent = indentations[child_level].clone();

    let text = interp.get_attr(elem, "text")?;
    if is_blank_or_none(&text) {
        interp.assign_attr(elem.clone(), "text", Value::string(&child_indent))?;
    }

    let kids = super::element::children_snapshot(interp, elem)?;
    let mut last_child: Option<Value> = None;
    for child in kids {
        let grandkids = super::element::children_snapshot(interp, &child)?;
        if !grandkids.is_empty() {
            indent_children(interp, &child, child_level, space, indentations)?;
        }
        let tail = interp.get_attr(&child, "tail")?;
        if is_blank_or_none(&tail) {
            interp.assign_attr(child.clone(), "tail", Value::string(&child_indent))?;
        }
        last_child = Some(child);
    }

    if let Some(last) = last_child {
        let tail = interp.get_attr(&last, "tail")?;
        if is_blank_or_none(&tail) {
            interp.assign_attr(last, "tail", Value::string(&indentations[level]))?;
        }
    }
    Ok(())
}
