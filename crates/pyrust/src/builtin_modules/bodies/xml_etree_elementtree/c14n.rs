//! Canonical XML 2.0 (`C14NWriterTarget` and `canonicalize`) matching
//! CPython 3.12.3's `Lib/xml/etree/ElementTree.py`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::{
    XML_NAMESPACE, bind, c14n_writer_target_class, call, call_method, required, str_text, truthy,
    type_error, type_name,
};
use crate::builtin_modules::macros::native_state::{set_native_state, with_native_state};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{InstanceAttrs, PyInstance, Value};

fn looks_like_prefix_name(s: &str) -> bool {
    let Some((prefix, local)) = s.split_once(':') else {
        return false;
    };
    !prefix.is_empty()
        && !local.is_empty()
        && prefix.chars().all(|c| c.is_alphanumeric() || c == '_')
        && local.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn escape_cdata_c14n(text: &str) -> String {
    if !text.contains(['&', '<', '>', '\r']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#xD;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_attrib_c14n(text: &str) -> String {
    if !text.contains(['&', '<', '"', '\t', '\n', '\r']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            _ => out.push(ch),
        }
    }
    out
}

struct PendingStart {
    tag: String,
    attrs: Vec<(String, String)>,
}

struct C14NInner {
    write: Value,
    data: Vec<String>,
    with_comments: bool,
    strip_text: bool,
    rewrite_prefixes: bool,
    exclude_attrs: Option<HashSet<String>>,
    exclude_tags: Option<HashSet<String>>,
    qname_aware_tags: Option<HashSet<String>>,
    qname_aware_attrs: Option<HashSet<String>>,

    declared_ns_stack: Vec<Vec<(String, String)>>,
    ns_stack: Vec<Vec<(String, String)>>,
    prefix_map: HashMap<String, String>,
    preserve_space: Vec<bool>,
    pending_start: Option<PendingStart>,
    root_seen: bool,
    root_done: bool,
    ignored_depth: usize,
}

pub(super) struct C14NState {
    inner: Rc<RefCell<C14NInner>>,
}

impl C14NInner {
    fn resolve_prefix_name(&self, prefixed_name: &str) -> Result<String> {
        let Some((prefix, name)) = prefixed_name.split_once(':') else {
            return Err(PyError::named(
                "ValueError",
                format!("Invalid QName \"{prefixed_name}\""),
            ));
        };
        for scope in self.ns_stack.iter().rev() {
            for (uri, p) in scope {
                if p == prefix {
                    return Ok(format!("{{{uri}}}{name}"));
                }
            }
        }
        Err(PyError::named(
            "ValueError",
            format!("Prefix {prefix} of QName \"{prefixed_name}\" is not declared in scope"),
        ))
    }

    fn qname(&mut self, qname: &str) -> Result<(String, String, String)> {
        let (uri, tag) = if let Some(rest) = qname.strip_prefix('{') {
            match rest.rsplit_once('}') {
                Some((u, t)) => (u.to_string(), t.to_string()),
                None => (String::new(), qname.to_string()),
            }
        } else {
            (String::new(), qname.to_string())
        };

        let mut prefixes_seen: HashSet<String> = HashSet::new();
        for scope in self.declared_ns_stack.iter().rev() {
            for (u, prefix) in scope {
                if *u == uri && !prefixes_seen.contains(prefix) {
                    let prefixed = if prefix.is_empty() {
                        tag.clone()
                    } else {
                        format!("{prefix}:{tag}")
                    };
                    return Ok((prefixed, tag, uri));
                }
                prefixes_seen.insert(prefix.clone());
            }
        }

        if self.rewrite_prefixes {
            let prefix = if let Some(p) = self.prefix_map.get(&uri) {
                p.clone()
            } else {
                let p = format!("n{}", self.prefix_map.len());
                self.prefix_map.insert(uri.clone(), p.clone());
                p
            };
            if let Some(top) = self.declared_ns_stack.last_mut() {
                top.push((uri.clone(), prefix.clone()));
            }
            return Ok((format!("{prefix}:{tag}"), tag, uri));
        }

        if uri.is_empty() && !prefixes_seen.contains("") {
            return Ok((tag.clone(), tag, uri));
        }

        let found_in_ns = self
            .ns_stack
            .iter()
            .rev()
            .flat_map(|scope| scope.iter())
            .find(|(u, _)| *u == uri)
            .map(|(_, p)| p.clone());
        if let Some(prefix) = found_in_ns {
            if let Some(top) = self.declared_ns_stack.last_mut() {
                top.push((uri.clone(), prefix.clone()));
            }
            let prefixed = if prefix.is_empty() {
                tag.clone()
            } else {
                format!("{prefix}:{tag}")
            };
            return Ok((prefixed, tag, uri));
        }

        if uri.is_empty() {
            return Ok((tag.clone(), tag, uri));
        }

        Err(PyError::named(
            "ValueError",
            format!("Namespace \"{uri}\" is not declared in scope"),
        ))
    }
}

fn c14n_inner(inst: &Value) -> Result<Rc<RefCell<C14NInner>>> {
    with_native_state(inst, "C14NWriterTarget", |st: &C14NState| {
        Ok(Rc::clone(&st.inner))
    })
}

fn collect_opt_str_set(
    interp: &mut Interpreter,
    val: Option<Value>,
) -> Result<Option<HashSet<String>>> {
    let Some(v) = val else {
        return Ok(None);
    };
    if !truthy(interp, &v)? {
        return Ok(None);
    }
    let mut set = HashSet::new();
    for item in interp.collect_iterable(&v)? {
        if let Some(s) = str_text(&item) {
            set.insert(s.into_owned());
        }
    }
    Ok(Some(set))
}

#[allow(clippy::too_many_arguments)]
fn build_c14n_inner(
    interp: &mut Interpreter,
    write: Value,
    with_comments: bool,
    strip_text: bool,
    rewrite_prefixes: bool,
    qname_aware_tags: Option<Value>,
    qname_aware_attrs: Option<Value>,
    exclude_attrs: Option<Value>,
    exclude_tags: Option<Value>,
) -> Result<C14NInner> {
    let exclude_attrs = collect_opt_str_set(interp, exclude_attrs)?;
    let exclude_tags = collect_opt_str_set(interp, exclude_tags)?;
    let qname_aware_tags = collect_opt_str_set(interp, qname_aware_tags)?;
    let qname_aware_attrs = collect_opt_str_set(interp, qname_aware_attrs)?;

    let declared_ns_stack = vec![vec![(XML_NAMESPACE.to_string(), "xml".to_string())]];
    let mut ns_stack = Vec::new();
    if !rewrite_prefixes {
        ns_stack.push(super::serialize::snapshot_namespace_map()?);
    }
    ns_stack.push(Vec::new());

    Ok(C14NInner {
        write,
        data: Vec::new(),
        with_comments,
        strip_text,
        rewrite_prefixes,
        exclude_attrs,
        exclude_tags,
        qname_aware_tags,
        qname_aware_attrs,
        declared_ns_stack,
        ns_stack,
        prefix_map: HashMap::new(),
        preserve_space: vec![false],
        pending_start: None,
        root_seen: false,
        root_done: false,
        ignored_depth: 0,
    })
}

pub(super) fn c14n_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut this: Option<Value> = None;
    let mut write: Option<Value> = None;
    let mut with_comments = false;
    let mut strip_text = false;
    let mut rewrite_prefixes = false;
    let mut qname_aware_tags: Option<Value> = None;
    let mut qname_aware_attrs: Option<Value> = None;
    let mut exclude_attrs: Option<Value> = None;
    let mut exclude_tags: Option<Value> = None;
    let mut pos = 0usize;

    for arg in args {
        if let Some(name) = &arg.name {
            match name.as_str() {
                "self" => {
                    if this.is_some() {
                        return Err(type_error(
                            "C14NWriterTarget.__init__() got multiple values for argument 'self'",
                        ));
                    }
                    this = Some(arg.value.clone());
                }
                "write" => {
                    if write.is_some() {
                        return Err(type_error(
                            "C14NWriterTarget.__init__() got multiple values for argument 'write'",
                        ));
                    }
                    write = Some(arg.value.clone());
                }
                "with_comments" => with_comments = truthy(interp, &arg.value)?,
                "strip_text" => strip_text = truthy(interp, &arg.value)?,
                "rewrite_prefixes" => rewrite_prefixes = truthy(interp, &arg.value)?,
                "qname_aware_tags" => qname_aware_tags = Some(arg.value.clone()),
                "qname_aware_attrs" => qname_aware_attrs = Some(arg.value.clone()),
                "exclude_attrs" => exclude_attrs = Some(arg.value.clone()),
                "exclude_tags" => exclude_tags = Some(arg.value.clone()),
                other => {
                    return Err(type_error(format!(
                        "C14NWriterTarget.__init__() got an unexpected keyword argument '{other}'"
                    )));
                }
            }
        } else {
            match pos {
                0 => this = Some(arg.value.clone()),
                1 => write = Some(arg.value.clone()),
                _ => {}
            }
            pos += 1;
        }
    }
    if pos > 2 {
        return Err(type_error(format!(
            "C14NWriterTarget.__init__() takes 2 positional arguments but {pos} were given"
        )));
    }
    let this = this.ok_or_else(|| {
        type_error("C14NWriterTarget.__init__() missing 1 required positional argument: 'self'")
    })?;
    let write = write.ok_or_else(|| {
        type_error("C14NWriterTarget.__init__() missing 1 required positional argument: 'write'")
    })?;

    let inner = build_c14n_inner(
        interp,
        write,
        with_comments,
        strip_text,
        rewrite_prefixes,
        qname_aware_tags,
        qname_aware_attrs,
        exclude_attrs,
        exclude_tags,
    )?;
    set_native_state(
        &this,
        C14NState {
            inner: Rc::new(RefCell::new(inner)),
        },
    )?;
    Ok(Value::none())
}

fn c14n_write_str(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<C14NInner>>,
    text: &str,
) -> Result<()> {
    let write_fn = inner_rc.borrow().write.clone();
    call(interp, write_fn, &[Value::string(text)])?;
    Ok(())
}

fn c14n_do_start(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<C14NInner>>,
    tag: String,
    attrs: Vec<(String, String)>,
    qname_text: Option<&str>,
) -> Result<()> {
    let output = {
        let mut st = inner_rc.borrow_mut();
        let filtered_attrs: Vec<(String, String)> = match &st.exclude_attrs {
            Some(excl) => attrs
                .into_iter()
                .filter(|(k, _)| !excl.contains(k))
                .collect(),
            None => attrs,
        };

        let mut qnames: HashSet<String> = HashSet::new();
        qnames.insert(tag.clone());
        for (k, _) in &filtered_attrs {
            qnames.insert(k.clone());
        }

        let mut resolved_names: HashMap<String, String> = HashMap::new();
        if let Some(qt) = qname_text {
            let qn = st.resolve_prefix_name(qt)?;
            qnames.insert(qn.clone());
            resolved_names.insert(qt.to_string(), qn);
        }

        let has_qname_attrs = st.qname_aware_attrs.is_some();
        if has_qname_attrs {
            let qattrs_to_resolve: Vec<String> = filtered_attrs
                .iter()
                .filter(|(k, v)| {
                    st.qname_aware_attrs
                        .as_ref()
                        .is_some_and(|set| set.contains(k))
                        && looks_like_prefix_name(v)
                })
                .map(|(_, v)| v.clone())
                .collect();
            for val in qattrs_to_resolve {
                let qn = st.resolve_prefix_name(&val)?;
                qnames.insert(qn.clone());
                resolved_names.insert(val, qn);
            }
        }

        let mut sorted_qnames: Vec<String> = qnames.into_iter().collect();
        sorted_qnames.sort_by(|a, b| {
            let ka = match a.split_once('}') {
                Some((u, l)) => (u, Some(l)),
                None => (a.as_str(), None),
            };
            let kb = match b.split_once('}') {
                Some((u, l)) => (u, Some(l)),
                None => (b.as_str(), None),
            };
            ka.cmp(&kb)
        });

        let mut parsed_qnames: HashMap<String, (String, String, String)> = HashMap::new();
        for n in sorted_qnames {
            let parsed = st.qname(&n)?;
            parsed_qnames.insert(n, parsed);
        }

        // Write namespace declarations in prefix order
        let mut attr_list: Vec<(String, String)> = st
            .declared_ns_stack
            .last()
            .map(|new_ns| {
                new_ns
                    .iter()
                    .map(|(uri, prefix)| {
                        let attr_name = if prefix.is_empty() {
                            "xmlns".to_string()
                        } else {
                            format!("xmlns:{prefix}")
                        };
                        (attr_name, uri.clone())
                    })
                    .collect()
            })
            .unwrap_or_default();
        attr_list.sort();

        // Followed by attributes in URI+name order
        let mut sorted_attrs = filtered_attrs;
        sorted_attrs.sort_by(|a, b| a.0.cmp(&b.0));

        let mut xml_space: Option<String> = None;
        let xml_space_key = format!("{{{XML_NAMESPACE}}}space");
        for (k, mut v) in sorted_attrs {
            if k == xml_space_key {
                xml_space = Some(v.clone());
            }
            if st
                .qname_aware_attrs
                .as_ref()
                .is_some_and(|set| set.contains(&k))
                && let Some(resolved) = resolved_names.get(&v)
                && let Some((prefixed, _, _)) = parsed_qnames.get(resolved)
            {
                v = prefixed.clone();
            }
            if let Some((attr_qname, attr_name, uri)) = parsed_qnames.get(&k) {
                let final_name = if uri.is_empty() {
                    attr_name.clone()
                } else {
                    attr_qname.clone()
                };
                attr_list.push((final_name, v));
            }
        }

        let preserve = match xml_space.as_deref() {
            Some(s) if !s.is_empty() => s == "preserve",
            _ => *st.preserve_space.last().unwrap_or(&false),
        };
        st.preserve_space.push(preserve);

        let tag_out = parsed_qnames
            .get(&tag)
            .map_or(tag.as_str(), |(p, _, _)| p.as_str());
        let mut out = String::new();
        out.push('<');
        out.push_str(tag_out);
        for (k, v) in attr_list {
            out.push(' ');
            out.push_str(&k);
            out.push_str("=\"");
            out.push_str(&escape_attrib_c14n(&v));
            out.push('"');
        }
        out.push('>');

        if let Some(qt) = qname_text
            && let Some(resolved) = resolved_names.get(qt)
            && let Some((prefixed, _, _)) = parsed_qnames.get(resolved)
        {
            out.push_str(&escape_cdata_c14n(prefixed));
        }

        st.root_seen = true;
        st.ns_stack.push(Vec::new());
        out
    };

    c14n_write_str(interp, inner_rc, &output)
}

fn c14n_flush(interp: &mut Interpreter, inner_rc: &Rc<RefCell<C14NInner>>) -> Result<()> {
    let (data, pending, root_seen) = {
        let mut st = inner_rc.borrow_mut();
        let mut joined = st.data.concat();
        st.data.clear();
        if st.strip_text && !*st.preserve_space.last().unwrap_or(&false) {
            joined = joined.trim().to_string();
        }
        let pending = st.pending_start.take();
        (joined, pending, st.root_seen)
    };

    if let Some(p) = pending {
        let qname_text = if !data.is_empty() && looks_like_prefix_name(&data) {
            Some(data.as_str())
        } else {
            None
        };
        c14n_do_start(interp, inner_rc, p.tag, p.attrs, qname_text)?;
        if qname_text.is_some() {
            return Ok(());
        }
        if !data.is_empty() {
            let escaped = escape_cdata_c14n(&data);
            c14n_write_str(interp, inner_rc, &escaped)?;
        }
        return Ok(());
    }

    if !data.is_empty() && root_seen {
        let escaped = escape_cdata_c14n(&data);
        c14n_write_str(interp, inner_rc, &escaped)?;
    }
    Ok(())
}

pub(super) fn c14n_data(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, data] = bind("C14NWriterTarget.data", ["self", "data"], 0, args)?;
    let inner_rc = c14n_inner(&required(this))?;
    let data_val = required(data);
    let Some(text) = str_text(&data_val) else {
        return Err(type_error(format!(
            "data() argument must be str, not {}",
            type_name(&data_val)
        )));
    };
    let mut st = inner_rc.borrow_mut();
    if st.ignored_depth == 0 {
        st.data.push(text.into_owned());
    }
    Ok(Value::none())
}

pub(super) fn c14n_start_ns(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, prefix, uri] = bind(
        "C14NWriterTarget.start_ns",
        ["self", "prefix", "uri"],
        0,
        args,
    )?;
    let inner_rc = c14n_inner(&required(this))?;
    let (ignored, has_data) = {
        let st = inner_rc.borrow();
        (st.ignored_depth > 0, !st.data.is_empty())
    };
    if ignored {
        return Ok(Value::none());
    }
    if has_data {
        c14n_flush(interp, &inner_rc)?;
    }
    let prefix_val = required(prefix);
    let uri_val = required(uri);
    let prefix_s = str_text(&prefix_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();
    let uri_s = str_text(&uri_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();
    if let Some(top) = inner_rc.borrow_mut().ns_stack.last_mut() {
        top.push((uri_s, prefix_s));
    }
    Ok(Value::none())
}

pub(super) fn c14n_start(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, tag, attrs] = bind("C14NWriterTarget.start", ["self", "tag", "attrs"], 0, args)?;
    let inner_rc = c14n_inner(&required(this))?;
    let tag_val = required(tag);
    let tag_s = str_text(&tag_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();

    let should_ignore = {
        let mut st = inner_rc.borrow_mut();
        if st.exclude_tags.is_some()
            && (st.ignored_depth > 0
                || st
                    .exclude_tags
                    .as_ref()
                    .is_some_and(|set| set.contains(&tag_s)))
        {
            st.ignored_depth += 1;
            true
        } else {
            false
        }
    };
    if should_ignore {
        return Ok(Value::none());
    }

    let need_flush = {
        let st = inner_rc.borrow();
        !st.data.is_empty() || st.pending_start.is_some()
    };
    if need_flush {
        c14n_flush(interp, &inner_rc)?;
    }

    let attrs_val = required(attrs);
    let mut attrs_vec = Vec::new();
    if !attrs_val.is_none() {
        let items = call_method(interp, &attrs_val, "items", &[])?;
        for pair in interp.collect_iterable(&items)? {
            let kv = interp.collect_iterable(&pair)?;
            if kv.len() == 2
                && let (Some(k), Some(v)) = (str_text(&kv[0]), str_text(&kv[1]))
            {
                attrs_vec.push((k.into_owned(), v.into_owned()));
            }
        }
    }

    let is_qname_tag = {
        let mut st = inner_rc.borrow_mut();
        st.declared_ns_stack.push(Vec::new());
        let is_qt = st
            .qname_aware_tags
            .as_ref()
            .is_some_and(|set| set.contains(&tag_s));
        if is_qt {
            st.pending_start = Some(PendingStart {
                tag: tag_s.clone(),
                attrs: attrs_vec.clone(),
            });
        }
        is_qt
    };
    if is_qname_tag {
        return Ok(Value::none());
    }

    c14n_do_start(interp, &inner_rc, tag_s, attrs_vec, None)?;
    Ok(Value::none())
}

pub(super) fn c14n_end(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, tag] = bind("C14NWriterTarget.end", ["self", "tag"], 0, args)?;
    let inner_rc = c14n_inner(&required(this))?;
    {
        let mut st = inner_rc.borrow_mut();
        if st.ignored_depth > 0 {
            st.ignored_depth -= 1;
            return Ok(Value::none());
        }
    }

    let need_flush = {
        let st = inner_rc.borrow();
        !st.data.is_empty() || st.pending_start.is_some()
    };
    if need_flush {
        c14n_flush(interp, &inner_rc)?;
    }

    let tag_val = required(tag);
    let tag_s = str_text(&tag_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();
    let end_tag = {
        let mut st = inner_rc.borrow_mut();
        let (prefixed, _, _) = st.qname(&tag_s)?;
        st.preserve_space.pop();
        st.root_done = st.preserve_space.len() == 1;
        st.declared_ns_stack.pop();
        st.ns_stack.pop();
        format!("</{prefixed}>")
    };
    c14n_write_str(interp, &inner_rc, &end_tag)?;
    Ok(Value::none())
}

pub(super) fn c14n_comment(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, text] = bind("C14NWriterTarget.comment", ["self", "text"], 0, args)?;
    let inner_rc = c14n_inner(&required(this))?;
    let (skip, root_done, root_seen, has_data) = {
        let st = inner_rc.borrow();
        (
            !st.with_comments || st.ignored_depth > 0,
            st.root_done,
            st.root_seen,
            !st.data.is_empty() || st.pending_start.is_some(),
        )
    };
    if skip {
        return Ok(Value::none());
    }
    if root_done {
        c14n_write_str(interp, &inner_rc, "\n")?;
    } else if root_seen && has_data {
        c14n_flush(interp, &inner_rc)?;
    }
    let text_val = required(text);
    let text_s = str_text(&text_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();
    c14n_write_str(
        interp,
        &inner_rc,
        &format!("<!--{}-->", escape_cdata_c14n(&text_s)),
    )?;
    if !root_seen {
        c14n_write_str(interp, &inner_rc, "\n")?;
    }
    Ok(Value::none())
}

pub(super) fn c14n_pi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, target, data] = bind("C14NWriterTarget.pi", ["self", "target", "data"], 0, args)?;
    let inner_rc = c14n_inner(&required(this))?;
    let (skip, root_done, root_seen, has_data) = {
        let st = inner_rc.borrow();
        (
            st.ignored_depth > 0,
            st.root_done,
            st.root_seen,
            !st.data.is_empty() || st.pending_start.is_some(),
        )
    };
    if skip {
        return Ok(Value::none());
    }
    if root_done {
        c14n_write_str(interp, &inner_rc, "\n")?;
    } else if root_seen && has_data {
        c14n_flush(interp, &inner_rc)?;
    }
    let target_val = required(target);
    let data_val = required(data);
    let target_s = str_text(&target_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();
    let data_s = str_text(&data_val)
        .map(|s| s.into_owned())
        .unwrap_or_default();
    let formatted = if data_s.is_empty() {
        format!("<?{target_s}?>")
    } else {
        format!("<?{target_s} {}?>", escape_cdata_c14n(&data_s))
    };
    c14n_write_str(interp, &inner_rc, &formatted)?;
    if !root_seen {
        c14n_write_str(interp, &inner_rc, "\n")?;
    }
    Ok(Value::none())
}

pub(super) fn c14n_close(args: &[ExpandedCallArg]) -> Result<Value> {
    let [_this] = bind("C14NWriterTarget.close", ["self"], 0, args)?;
    Ok(Value::none())
}

// ── canonicalize() ───────────────────────────────────────────────────────────

pub(super) fn canonicalize(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // canonicalize(xml_data=None, *, out=None, from_file=None, **options)
    let mut xml_data: Option<Value> = None;
    let mut out: Option<Value> = None;
    let mut from_file: Option<Value> = None;
    let mut options: Vec<ExpandedCallArg> = Vec::new();
    let mut pos = 0usize;

    for arg in args {
        if let Some(name) = &arg.name {
            match name.as_str() {
                "xml_data" => {
                    if xml_data.is_some() {
                        return Err(type_error(
                            "canonicalize() got multiple values for argument 'xml_data'",
                        ));
                    }
                    xml_data = Some(arg.value.clone());
                }
                "out" => out = Some(arg.value.clone()),
                "from_file" => from_file = Some(arg.value.clone()),
                _ => options.push(arg.clone()),
            }
        } else {
            if pos == 0 {
                xml_data = Some(arg.value.clone());
            }
            pos += 1;
        }
    }
    if pos > 1 {
        return Err(type_error(format!(
            "canonicalize() takes from 0 to 1 positional arguments but {pos} were given"
        )));
    }

    let xml_data = xml_data.filter(|v| !v.is_none());
    let from_file = from_file.filter(|v| !v.is_none());
    let out = out.filter(|v| !v.is_none());

    if xml_data.is_none() && from_file.is_none() {
        return Err(PyError::named(
            "ValueError",
            "Either 'xml_data' or 'from_file' must be provided as input",
        ));
    }

    let (sio, out_obj) = match out {
        Some(o) => (None, o),
        None => {
            let io_mod = interp.load_module("io")?;
            let sio_cls = interp.get_attr(&io_mod, "StringIO")?;
            let sio = call(interp, sio_cls, &[])?;
            (Some(sio.clone()), sio)
        }
    };

    let write_fn = interp.get_attr(&out_obj, "write")?;
    let target_cls = Value::py_class(c14n_writer_target_class()?);
    let mut target_args = Vec::with_capacity(1 + options.len());
    target_args.push(ExpandedCallArg {
        name: None,
        value: write_fn,
    });
    target_args.extend(options);
    let target = interp.call_function_expanded(target_cls, &target_args)?;

    let parser = super::parser::make_xml_parser_with(interp, target, None)?;

    if let Some(data) = xml_data {
        call_method(interp, &parser, "feed", &[data])?;
        call_method(interp, &parser, "close", &[])?;
    } else if let Some(src) = from_file {
        let mut f = src;
        let has_read = interp.get_attr(&f, "read").is_ok();
        let close_f = !has_read;
        if close_f {
            f = call(
                interp,
                Value::builtin_function("open"),
                &[f, Value::string("rb")],
            )?;
        }
        let parse_res = (|| -> Result<()> {
            loop {
                let chunk = call_method(interp, &f, "read", &[Value::int(16 * 1024)])?;
                if !truthy(interp, &chunk)? {
                    break;
                }
                call_method(interp, &parser, "feed", &[chunk])?;
            }
            call_method(interp, &parser, "close", &[])?;
            Ok(())
        })();
        if close_f {
            let _ = call_method(interp, &f, "close", &[]);
        }
        parse_res?;
    }

    match sio {
        Some(buf) => call_method(interp, &buf, "getvalue", &[]),
        None => Ok(Value::none()),
    }
}

#[allow(dead_code)]
fn _make_c14n_instance_guard() -> Option<InstanceAttrs> {
    let _ = PyInstance {
        class: c14n_writer_target_class().ok()?,
        attrs: InstanceAttrs::new(),
    };
    None
}
