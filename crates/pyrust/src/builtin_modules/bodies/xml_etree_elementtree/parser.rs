//! `TreeBuilder`, pure-Rust streaming XML 1.0 `XMLParser`, `XMLPullParser`,
//! `IterParseIterator`, and top-level parsing functions (`parse`, `iterparse`,
//! `XML`, `XMLID`, `fromstringlist`).

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use super::{
    XML_NAMESPACE, bind, call, call_method, comment_fn, element_class, error_is,
    iter_parse_iterator_class, make_parse_error, pi_fn, py_eq, required, str_text,
    tree_builder_class, truthy, type_error, type_name, xml_parser_class, xml_pull_parser_class,
};
use crate::builtin_modules::macros::native_state::{
    has_native_state, set_native_state, with_native_state,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{FromValue, PyBytesLike};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator};
use crate::value::{InstanceAttrs, PyDict, PyInstance, Value, ValueKind};

// ── XML 1.0 character classification ─────────────────────────────────────────

fn is_xml_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn is_xml_ws_char(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n')
}

fn is_xml_char(cp: u32) -> bool {
    cp == 0x9
        || cp == 0xA
        || cp == 0xD
        || (0x20..=0xD7FF).contains(&cp)
        || (0xE000..=0xFFFD).contains(&cp)
        || (0x10000..=0x10FFFF).contains(&cp)
}

fn is_name_start_char(ch: char) -> bool {
    let o = ch as u32;
    if o < 128 {
        return ch.is_ascii_alphabetic() || ch == '_' || ch == ':';
    }
    (0xC0..=0xD6).contains(&o)
        || (0xD8..=0xF6).contains(&o)
        || (0xF8..=0x2FF).contains(&o)
        || (0x370..=0x37D).contains(&o)
        || (0x37F..=0x1FFF).contains(&o)
        || (0x200C..=0x200D).contains(&o)
        || (0x2070..=0x218F).contains(&o)
        || (0x2C00..=0x2FEF).contains(&o)
        || (0x3001..=0xD7FF).contains(&o)
        || (0xF900..=0xFDCF).contains(&o)
        || (0xFDF0..=0xFFFD).contains(&o)
        || (0x10000..=0xEFFFF).contains(&o)
}

fn is_name_char(ch: char) -> bool {
    let o = ch as u32;
    if o < 128 {
        return ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '-' | '.');
    }
    is_name_start_char(ch)
        || o == 0xB7
        || (0x0300..=0x036F).contains(&o)
        || (0x203F..=0x2040).contains(&o)
}

fn is_valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !is_name_start_char(first) {
        return false;
    }
    chars.all(is_name_char)
}

fn builtin_entity(name: &str) -> Option<&'static str> {
    match name {
        "lt" => Some("<"),
        "gt" => Some(">"),
        "amp" => Some("&"),
        "apos" => Some("'"),
        "quot" => Some("\""),
        _ => None,
    }
}

// ── TreeBuilder ──────────────────────────────────────────────────────────────

struct TreeBuilderInner {
    data: Vec<String>,
    elem_stack: Vec<Value>,
    last: Option<Value>,
    root: Option<Value>,
    tail: bool,
    element_factory: Option<Value>,
    comment_factory: Option<Value>,
    pi_factory: Option<Value>,
    insert_comments: bool,
    insert_pis: bool,
}

pub(super) struct TreeBuilderState {
    inner: Rc<RefCell<TreeBuilderInner>>,
}

impl TreeBuilderInner {
    fn new(
        element_factory: Option<Value>,
        comment_factory: Option<Value>,
        pi_factory: Option<Value>,
        insert_comments: bool,
        insert_pis: bool,
    ) -> Self {
        Self {
            data: Vec::new(),
            elem_stack: Vec::new(),
            last: None,
            root: None,
            tail: false,
            element_factory,
            comment_factory,
            pi_factory,
            insert_comments,
            insert_pis,
        }
    }
}

fn tb_inner(inst: &Value) -> Result<Rc<RefCell<TreeBuilderInner>>> {
    with_native_state(inst, "TreeBuilder", |st: &TreeBuilderState| {
        Ok(Rc::clone(&st.inner))
    })
}

pub(super) fn make_default_tree_builder(interp: &mut Interpreter) -> Result<Value> {
    let cls = tree_builder_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    let inner = Rc::new(RefCell::new(TreeBuilderInner::new(
        None, None, None, false, false,
    )));
    set_native_state(&inst, TreeBuilderState { inner })?;
    interp.assign_attr(inst.clone(), "insert_comments", Value::bool_(false))?;
    interp.assign_attr(inst.clone(), "insert_pis", Value::bool_(false))?;
    Ok(inst)
}

pub(super) fn tree_builder_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // __init__(self, element_factory=None, *, comment_factory=None, pi_factory=None,
    //          insert_comments=False, insert_pis=False)
    let mut this: Option<Value> = None;
    let mut element_factory: Option<Value> = None;
    let mut comment_factory: Option<Value> = None;
    let mut pi_factory: Option<Value> = None;
    let mut insert_comments = false;
    let mut insert_pis = false;
    let mut pos = 0usize;

    for arg in args {
        if let Some(name) = &arg.name {
            match name.as_str() {
                "self" => {
                    if this.is_some() {
                        return Err(type_error(
                            "TreeBuilder.__init__() got multiple values for argument 'self'",
                        ));
                    }
                    this = Some(arg.value.clone());
                }
                "element_factory" => {
                    if element_factory.is_some() {
                        return Err(type_error(
                            "TreeBuilder.__init__() got multiple values for argument 'element_factory'",
                        ));
                    }
                    element_factory = Some(arg.value.clone());
                }
                "comment_factory" => {
                    comment_factory = Some(arg.value.clone());
                }
                "pi_factory" => {
                    pi_factory = Some(arg.value.clone());
                }
                "insert_comments" => {
                    insert_comments = truthy(interp, &arg.value)?;
                }
                "insert_pis" => {
                    insert_pis = truthy(interp, &arg.value)?;
                }
                other => {
                    return Err(type_error(format!(
                        "TreeBuilder.__init__() got an unexpected keyword argument '{other}'"
                    )));
                }
            }
        } else {
            match pos {
                0 => this = Some(arg.value.clone()),
                1 => element_factory = Some(arg.value.clone()),
                _ => {}
            }
            pos += 1;
        }
    }
    if pos > 2 {
        return Err(type_error(format!(
            "TreeBuilder.__init__() takes from 1 to 2 positional arguments but {pos} were given"
        )));
    }
    let this = this.ok_or_else(|| {
        type_error("TreeBuilder.__init__() missing 1 required positional argument: 'self'")
    })?;

    let ef = element_factory.filter(|v| !v.is_none());
    let cf = comment_factory.filter(|v| !v.is_none());
    let pf = pi_factory.filter(|v| !v.is_none());

    let inner = Rc::new(RefCell::new(TreeBuilderInner::new(
        ef,
        cf,
        pf,
        insert_comments,
        insert_pis,
    )));
    set_native_state(&this, TreeBuilderState { inner })?;
    interp.assign_attr(
        this.clone(),
        "insert_comments",
        Value::bool_(insert_comments),
    )?;
    interp.assign_attr(this, "insert_pis", Value::bool_(insert_pis))?;
    Ok(Value::none())
}

fn tb_flush(interp: &mut Interpreter, inner_rc: &Rc<RefCell<TreeBuilderInner>>) -> Result<()> {
    let pending = {
        let mut st = inner_rc.borrow_mut();
        if st.data.is_empty() {
            None
        } else {
            let text = st.data.concat();
            st.data.clear();
            st.last.clone().map(|last| (last, text, st.tail))
        }
    };
    if let Some((last, text, is_tail)) = pending {
        let attr = if is_tail { "tail" } else { "text" };
        let existing = interp.get_attr(&last, attr)?;
        if !existing.is_none() {
            return Err(PyError::named(
                "AssertionError",
                format!("internal error ({attr})"),
            ));
        }
        interp.assign_attr(last, attr, Value::string(text))?;
    }
    Ok(())
}

pub(super) fn tree_builder_data(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, data] = bind("TreeBuilder.data", ["self", "data"], 0, args)?;
    let inner_rc = tb_inner(&required(this))?;
    let data_val = required(data);
    let text = match str_text(&data_val) {
        Some(s) => s.into_owned(),
        None => {
            return Err(type_error(format!(
                "data() argument 1 must be str, not {}",
                type_name(&data_val)
            )));
        }
    };
    let _ = interp;
    inner_rc.borrow_mut().data.push(text);
    Ok(Value::none())
}

pub(super) fn tree_builder_start(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, tag, attrs] = bind("TreeBuilder.start", ["self", "tag", "attrs"], 0, args)?;
    let inner_rc = tb_inner(&required(this))?;
    tb_flush(interp, &inner_rc)?;

    let tag = required(tag);
    let attrs = required(attrs);
    let factory = inner_rc.borrow().element_factory.clone();
    let elem = match factory {
        Some(f) => call(interp, f, &[tag, attrs])?,
        None => {
            let cls = Value::py_class(element_class()?);
            call(interp, cls, &[tag, attrs])?
        }
    };

    let parent = inner_rc.borrow().elem_stack.last().cloned();
    if let Some(p) = parent {
        call_method(interp, &p, "append", std::slice::from_ref(&elem))?;
    }
    {
        let mut st = inner_rc.borrow_mut();
        if st.elem_stack.is_empty() && st.root.is_none() {
            st.root = Some(elem.clone());
        }
        st.last = Some(elem.clone());
        st.elem_stack.push(elem.clone());
        st.tail = false;
    }
    Ok(elem)
}

pub(super) fn tree_builder_end(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, tag] = bind("TreeBuilder.end", ["self", "tag"], 0, args)?;
    let inner_rc = tb_inner(&required(this))?;
    tb_flush(interp, &inner_rc)?;

    let popped = inner_rc
        .borrow_mut()
        .elem_stack
        .pop()
        .ok_or_else(|| PyError::named("IndexError", "pop from empty list"))?;
    let expected_tag = interp.get_attr(&popped, "tag")?;
    let tag = required(tag);
    if !expected_tag.is_identical_to(&tag) && !py_eq(interp, &expected_tag, &tag)? {
        let exp_s = super::value_str(interp, &expected_tag)?;
        let got_s = super::value_str(interp, &tag)?;
        return Err(PyError::named(
            "AssertionError",
            format!("end tag mismatch (expected {exp_s}, got {got_s})"),
        ));
    }
    {
        let mut st = inner_rc.borrow_mut();
        st.last = Some(popped.clone());
        st.tail = true;
    }
    Ok(popped)
}

pub(super) fn tree_builder_close(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("TreeBuilder.close", ["self"], 0, args)?;
    let inner_rc = tb_inner(&required(this))?;
    let st = inner_rc.borrow();
    if !st.elem_stack.is_empty() {
        return Err(PyError::named("AssertionError", "missing end tags"));
    }
    Ok(st.root.clone().unwrap_or_else(Value::none))
}

fn tb_handle_single(
    interp: &mut Interpreter,
    this: &Value,
    inner_rc: &Rc<RefCell<TreeBuilderInner>>,
    is_comment: bool,
    factory_args: &[Value],
) -> Result<Value> {
    let (factory, insert_flag) = {
        let st = inner_rc.borrow();
        let f = if is_comment {
            st.comment_factory.clone()
        } else {
            st.pi_factory.clone()
        };
        let default_flag = if is_comment {
            st.insert_comments
        } else {
            st.insert_pis
        };
        (f, default_flag)
    };
    // Respect live attribute override on `self.insert_comments` / `self.insert_pis`
    let attr_name = if is_comment {
        "insert_comments"
    } else {
        "insert_pis"
    };
    let insert = match interp.get_attr(this, attr_name) {
        Ok(v) => truthy(interp, &v)?,
        Err(_) => insert_flag,
    };

    let elem = match factory {
        Some(f) => call(interp, f, factory_args)?,
        None => {
            let f = if is_comment { comment_fn()? } else { pi_fn()? };
            call(interp, f, factory_args)?
        }
    };

    if insert {
        tb_flush(interp, inner_rc)?;
        let parent = inner_rc.borrow().elem_stack.last().cloned();
        if let Some(p) = parent {
            call_method(interp, &p, "append", std::slice::from_ref(&elem))?;
        }
        let mut st = inner_rc.borrow_mut();
        st.last = Some(elem.clone());
        st.tail = true;
    }
    Ok(elem)
}

pub(super) fn tree_builder_comment(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, text] = bind("TreeBuilder.comment", ["self", "text"], 0, args)?;
    let this = required(this);
    let inner_rc = tb_inner(&this)?;
    tb_handle_single(interp, &this, &inner_rc, true, &[required(text)])
}

pub(super) fn tree_builder_pi(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, target, text] = bind("TreeBuilder.pi", ["self", "target", "text"], 1, args)?;
    let this = required(this);
    let inner_rc = tb_inner(&this)?;
    let text = text.unwrap_or_else(Value::none);
    tb_handle_single(interp, &this, &inner_rc, false, &[required(target), text])
}

// ── Streaming XML 1.0 Parser (`XMLParser`) ───────────────────────────────────

#[derive(Clone)]
enum EventSink {
    Native(Rc<RefCell<VecDeque<Value>>>),
    Python(Value),
}

impl EventSink {
    fn push(&self, interp: &mut Interpreter, item: Value) -> Result<()> {
        match self {
            EventSink::Native(q) => {
                q.borrow_mut().push_back(item);
                Ok(())
            }
            EventSink::Python(obj) => {
                call_method(interp, obj, "append", &[item])?;
                Ok(())
            }
        }
    }
}

struct OpenElem {
    raw_tag: String,
    expanded_tag: String,
    declared_prefixes: Vec<(String, String)>,
}

struct XmlParserInner {
    target: Value,
    entity: Value,
    detected_encoding: Option<String>,
    bom_checked: bool,
    byte_buf: Vec<u8>,
    str_buf: String,
    pending_cr: bool,

    // 1-based line and 0-based column of the start of `str_buf`
    line: usize,
    col: usize,
    at_doc_start: bool,

    root_seen: bool,
    root_closed: bool,
    doctype_seen: bool,
    closed: bool,

    stack: Vec<OpenElem>,
    ns_stack: Vec<HashMap<String, String>>,
    doctype_entities: HashMap<String, String>,

    events_sink: Option<EventSink>,
    events_set: Option<HashSet<String>>,
}

pub(super) struct XmlParserState {
    inner: Rc<RefCell<XmlParserInner>>,
}

impl XmlParserInner {
    fn new(target: Value, entity: Value, encoding: Option<String>) -> Self {
        let mut root_ns = HashMap::new();
        root_ns.insert("xml".to_string(), XML_NAMESPACE.to_string());
        Self {
            target,
            entity,
            detected_encoding: encoding,
            bom_checked: false,
            byte_buf: Vec::new(),
            str_buf: String::new(),
            pending_cr: false,
            line: 1,
            col: 0,
            at_doc_start: true,
            root_seen: false,
            root_closed: false,
            doctype_seen: false,
            closed: false,
            stack: Vec::new(),
            ns_stack: vec![root_ns],
            doctype_entities: HashMap::new(),
            events_sink: None,
            events_set: None,
        }
    }

    fn pos_at(&self, buf: &str, byte_offset: usize) -> (usize, usize) {
        let clamped = byte_offset.min(buf.len());
        let seg = &buf[..clamped];
        let mut nl = 0usize;
        let mut last_nl = None;
        for (i, ch) in seg.char_indices() {
            if ch == '\n' {
                nl += 1;
                last_nl = Some(i);
            }
        }
        if nl == 0 {
            (self.line, self.col + seg.chars().count())
        } else {
            let after = &seg[last_nl.unwrap() + 1..];
            (self.line + nl, after.chars().count())
        }
    }

    fn advance_pos(&mut self, consumed: &str) {
        let mut nl = 0usize;
        let mut last_nl = None;
        for (i, ch) in consumed.char_indices() {
            if ch == '\n' {
                nl += 1;
                last_nl = Some(i);
            }
        }
        if nl == 0 {
            self.col += consumed.chars().count();
        } else {
            self.line += nl;
            let after = &consumed[last_nl.unwrap() + 1..];
            self.col = after.chars().count();
        }
    }

    fn resolve_ns(&self, prefix: &str) -> Option<&str> {
        for scope in self.ns_stack.iter().rev() {
            if let Some(uri) = scope.get(prefix) {
                return Some(uri.as_str());
            }
        }
        None
    }

    fn wants_event(&self, ev: &str) -> bool {
        self.events_set.as_ref().is_some_and(|s| s.contains(ev))
    }

    fn normalize_newlines(&mut self, mut text: String, final_chunk: bool) -> String {
        if self.pending_cr {
            self.pending_cr = false;
            if text.starts_with('\n') {
                text.remove(0);
            }
        }
        if !final_chunk && text.ends_with('\r') {
            self.pending_cr = true;
            text.pop();
            text.push('\n');
        }
        if text.contains('\r') {
            text = text.replace("\r\n", "\n").replace('\r', "\n");
        }
        text
    }
}

fn xml_parser_inner(inst: &Value) -> Result<Rc<RefCell<XmlParserInner>>> {
    with_native_state(inst, "XMLParser", |st: &XmlParserState| {
        Ok(Rc::clone(&st.inner))
    })
}

pub(super) fn xml_parser_get_entity(inst: &Value) -> Result<Value> {
    let inner = xml_parser_inner(inst)?;
    Ok(inner.borrow().entity.clone())
}

pub(super) fn xml_parser_set_entity(inst: &Value, val: Value) -> Result<Value> {
    let inner = xml_parser_inner(inst)?;
    inner.borrow_mut().entity = val;
    Ok(Value::none())
}

pub(super) fn xml_parser_get_target(inst: &Value) -> Result<Value> {
    let inner = xml_parser_inner(inst)?;
    Ok(inner.borrow().target.clone())
}

pub(super) fn xml_parser_set_target(inst: &Value, val: Value) -> Result<Value> {
    let inner = xml_parser_inner(inst)?;
    inner.borrow_mut().target = val;
    Ok(Value::none())
}

pub(super) fn make_default_xml_parser(interp: &mut Interpreter) -> Result<Value> {
    let target = make_default_tree_builder(interp)?;
    make_xml_parser_with(interp, target, None)
}

pub(super) fn make_xml_parser_with(
    _interp: &mut Interpreter,
    target: Value,
    encoding: Option<String>,
) -> Result<Value> {
    let cls = xml_parser_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    let entity = Value::dict(PyDict::default());
    let inner = Rc::new(RefCell::new(XmlParserInner::new(
        target.clone(),
        entity.clone(),
        encoding,
    )));
    set_native_state(&inst, XmlParserState { inner })?;
    Ok(inst)
}

pub(super) fn xml_parser_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    // __init__(self, *, target=None, encoding=None)
    let mut this: Option<Value> = None;
    let mut target: Option<Value> = None;
    let mut encoding: Option<Value> = None;
    let mut pos = 0usize;
    for arg in args {
        if let Some(name) = &arg.name {
            match name.as_str() {
                "self" => {
                    if this.is_some() {
                        return Err(type_error(
                            "XMLParser.__init__() got multiple values for argument 'self'",
                        ));
                    }
                    this = Some(arg.value.clone());
                }
                "target" => target = Some(arg.value.clone()),
                "encoding" => encoding = Some(arg.value.clone()),
                other => {
                    return Err(type_error(format!(
                        "XMLParser.__init__() got an unexpected keyword argument '{other}'"
                    )));
                }
            }
        } else {
            if pos == 0 {
                this = Some(arg.value.clone());
            }
            pos += 1;
        }
    }
    if pos > 1 {
        return Err(type_error(format!(
            "XMLParser.__init__() takes 1 positional argument but {pos} were given"
        )));
    }
    let this = this.ok_or_else(|| {
        type_error("XMLParser.__init__() missing 1 required positional argument: 'self'")
    })?;

    let target_val = match target {
        Some(v) if !v.is_none() => v,
        _ => make_default_tree_builder(interp)?,
    };
    let enc_opt = match encoding {
        Some(v) if !v.is_none() => match str_text(&v) {
            Some(s) => Some(s.into_owned()),
            None => {
                return Err(type_error(format!(
                    "encoding must be str or None, not {}",
                    type_name(&v)
                )));
            }
        },
        _ => None,
    };
    let entity = Value::dict(PyDict::default());
    let inner = Rc::new(RefCell::new(XmlParserInner::new(
        target_val.clone(),
        entity.clone(),
        enc_opt,
    )));
    set_native_state(&this, XmlParserState { inner })?;
    Ok(Value::none())
}

fn parse_events_set(
    interp: &mut Interpreter,
    events_val: Option<Value>,
) -> Result<HashSet<String>> {
    let mut set = HashSet::new();
    match events_val {
        None => {
            set.insert("end".to_string());
        }
        Some(v) if v.is_none() => {
            set.insert("end".to_string());
        }
        Some(v) => {
            let items = interp.collect_iterable(&v)?;
            for item in items {
                let Some(ev) = str_text(&item) else {
                    let r = super::render_repr(interp, &item)?;
                    return Err(PyError::named("ValueError", format!("unknown event {r}")));
                };
                let ev_s = ev.into_owned();
                if !matches!(
                    ev_s.as_str(),
                    "start" | "end" | "start-ns" | "end-ns" | "comment" | "pi"
                ) {
                    return Err(PyError::named(
                        "ValueError",
                        format!("unknown event '{ev_s}'"),
                    ));
                }
                set.insert(ev_s);
            }
        }
    }
    Ok(set)
}

pub(super) fn xml_parser_setevents(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, events_queue, events_to_report] = bind(
        "XMLParser._setevents",
        ["self", "events_queue", "events_to_report"],
        1,
        args,
    )?;
    let inner_rc = xml_parser_inner(&required(this))?;
    let set = parse_events_set(interp, events_to_report)?;
    let mut st = inner_rc.borrow_mut();
    st.events_sink = Some(EventSink::Python(required(events_queue)));
    st.events_set = Some(set);
    Ok(Value::none())
}

fn attach_native_event_sink(
    parser_val: &Value,
    queue: Rc<RefCell<VecDeque<Value>>>,
    events: HashSet<String>,
) -> Result<()> {
    let inner_rc = xml_parser_inner(parser_val)?;
    let mut st = inner_rc.borrow_mut();
    st.events_sink = Some(EventSink::Native(queue));
    st.events_set = Some(events);
    Ok(())
}

fn sniff_xml_decl_encoding(head: &str) -> Option<String> {
    let rest = head.strip_prefix("<?xml")?;
    let rest = rest.trim_start_matches(is_xml_ws_char);
    let rest = rest.strip_prefix("version")?;
    let rest = rest.trim_start_matches(is_xml_ws_char);
    let rest = rest.strip_prefix('=')?;
    let rest = rest.trim_start_matches(is_xml_ws_char);
    let q = rest.chars().next()?;
    if q != '\'' && q != '"' {
        return None;
    }
    let after_q = &rest[1..];
    let end_ver = after_q.find(q)?;
    let rest = &after_q[end_ver + 1..];
    let rest = rest.trim_start_matches(is_xml_ws_char);
    let rest = rest.strip_prefix("encoding")?;
    let rest = rest.trim_start_matches(is_xml_ws_char);
    let rest = rest.strip_prefix('=')?;
    let rest = rest.trim_start_matches(is_xml_ws_char);
    let q2 = rest.chars().next()?;
    if q2 != '\'' && q2 != '"' {
        return None;
    }
    let after_q2 = &rest[1..];
    let end_enc = after_q2.find(q2)?;
    let enc = &after_q2[..end_enc];
    if enc.is_empty() {
        None
    } else {
        Some(enc.to_string())
    }
}

fn decode_bytes_incremental(
    interp: &mut Interpreter,
    raw: &[u8],
    encoding: &str,
    final_chunk: bool,
) -> Result<(String, Vec<u8>)> {
    if raw.is_empty() {
        return Ok((String::new(), Vec::new()));
    }
    let enc_norm = encoding.to_ascii_lowercase().replace('_', "-");
    if final_chunk {
        if matches!(enc_norm.as_str(), "utf-8" | "utf8" | "u8" | "utf")
            && let Ok(s) = std::str::from_utf8(raw)
        {
            return Ok((s.to_string(), Vec::new()));
        }
        let bval = Value::bytes(raw.to_vec());
        let decoded = call_method(interp, &bval, "decode", &[Value::string(encoding)])?;
        let s = str_text(&decoded)
            .map(|c| c.into_owned())
            .unwrap_or_default();
        return Ok((s, Vec::new()));
    }

    let cut = if matches!(
        enc_norm.as_str(),
        "utf-8" | "utf8" | "u8" | "utf" | "utf-8-sig"
    ) {
        let n = raw.len();
        let mut cut = n;
        for back in 1..=3.min(n) {
            let b = raw[n - back];
            if b < 0x80 {
                break;
            }
            if b >= 0xC0 {
                let expected = if b < 0xE0 {
                    2
                } else if b < 0xF0 {
                    3
                } else {
                    4
                };
                if back < expected {
                    cut = n - back;
                }
                break;
            }
        }
        cut
    } else if matches!(
        enc_norm.as_str(),
        "utf-16" | "utf16" | "utf-16-le" | "utf-16-be"
    ) {
        let mut cut = raw.len() & !1;
        if cut >= 2 {
            let u = if enc_norm == "utf-16-be" {
                ((raw[cut - 2] as u16) << 8) | (raw[cut - 1] as u16)
            } else {
                (raw[cut - 2] as u16) | ((raw[cut - 1] as u16) << 8)
            };
            if (0xD800..=0xDBFF).contains(&u) {
                cut -= 2;
            }
        }
        cut
    } else if matches!(
        enc_norm.as_str(),
        "utf-32" | "utf32" | "utf-32-le" | "utf-32-be"
    ) {
        raw.len() & !3
    } else {
        raw.len()
    };

    if cut == 0 {
        return Ok((String::new(), raw.to_vec()));
    }
    let (head, tail) = raw.split_at(cut);
    if matches!(enc_norm.as_str(), "utf-8" | "utf8" | "u8" | "utf")
        && let Ok(s) = std::str::from_utf8(head)
    {
        return Ok((s.to_string(), tail.to_vec()));
    }
    let bval = Value::bytes(head.to_vec());
    let decoded = call_method(interp, &bval, "decode", &[Value::string(encoding)])?;
    let s = str_text(&decoded)
        .map(|c| c.into_owned())
        .unwrap_or_default();
    Ok((s, tail.to_vec()))
}

fn detect_encoding_and_decode(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    final_chunk: bool,
) -> Result<String> {
    let (raw_snapshot, enc_opt) = {
        let mut st = inner_rc.borrow_mut();
        if st.byte_buf.is_empty() {
            return Ok(String::new());
        }
        if st.detected_encoding.is_none() {
            if !st.bom_checked {
                if st.byte_buf.len() < 4 && !final_chunk {
                    return Ok(String::new());
                }
                st.bom_checked = true;
                if st.byte_buf.starts_with(b"\xff\xfe\x00\x00") {
                    st.detected_encoding = Some("utf-32-le".to_string());
                    st.byte_buf.drain(..4);
                } else if st.byte_buf.starts_with(b"\x00\x00\xfe\xff") {
                    st.detected_encoding = Some("utf-32-be".to_string());
                    st.byte_buf.drain(..4);
                } else if st.byte_buf.starts_with(b"\xef\xbb\xbf") {
                    st.detected_encoding = Some("utf-8".to_string());
                    st.byte_buf.drain(..3);
                } else if st.byte_buf.starts_with(b"\xff\xfe") {
                    st.detected_encoding = Some("utf-16-le".to_string());
                    st.byte_buf.drain(..2);
                } else if st.byte_buf.starts_with(b"\xfe\xff") {
                    st.detected_encoding = Some("utf-16-be".to_string());
                    st.byte_buf.drain(..2);
                } else if st.byte_buf.starts_with(b"\x00<\x00?") {
                    st.detected_encoding = Some("utf-16-be".to_string());
                } else if st.byte_buf.starts_with(b"<\x00?\x00") {
                    st.detected_encoding = Some("utf-16-le".to_string());
                }
            }
            if st.detected_encoding.is_none() {
                if st.byte_buf.starts_with(b"<?xml") {
                    let end_pi = st.byte_buf.windows(2).position(|w| w == b"?>");
                    match end_pi {
                        None if !final_chunk && st.byte_buf.len() < 256 => {
                            return Ok(String::new());
                        }
                        None => {
                            st.detected_encoding = Some("utf-8".to_string());
                        }
                        Some(idx) => {
                            let head: String = st.byte_buf[..idx + 2]
                                .iter()
                                .map(|&b| if b < 128 { b as char } else { '\u{FFFD}' })
                                .collect();
                            st.detected_encoding = Some(
                                sniff_xml_decl_encoding(&head)
                                    .unwrap_or_else(|| "utf-8".to_string()),
                            );
                        }
                    }
                } else {
                    if st.byte_buf.len() < 5 && !final_chunk && b"<?xml".starts_with(&st.byte_buf) {
                        return Ok(String::new());
                    }
                    st.detected_encoding = Some("utf-8".to_string());
                }
            }
        }
        (
            std::mem::take(&mut st.byte_buf),
            st.detected_encoding
                .clone()
                .unwrap_or_else(|| "utf-8".to_string()),
        )
    };

    let (decoded, leftover) =
        decode_bytes_incremental(interp, &raw_snapshot, &enc_opt, final_chunk)?;
    inner_rc.borrow_mut().byte_buf = leftover;
    Ok(decoded)
}

fn parser_error(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    message: &str,
    code: i64,
    buf: &str,
    byte_offset: usize,
) -> PyError {
    let (line, col) = inner_rc.borrow().pos_at(buf, byte_offset);
    make_parse_error(interp, message, code, line, col)
}

fn emit_data(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    text: &str,
) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    let target = inner_rc.borrow().target.clone();
    if let Ok(data_fn) = interp.get_attr(&target, "data") {
        call(interp, data_fn, &[Value::string(text)])?;
    }
    Ok(())
}

fn emit_comment(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    text: &str,
) -> Result<()> {
    let (target, sink, wants) = {
        let st = inner_rc.borrow();
        (
            st.target.clone(),
            st.events_sink.clone(),
            st.wants_event("comment"),
        )
    };
    let mut elem: Option<Value> = None;
    if let Ok(cm_method) = interp.get_attr(&target, "comment") {
        elem = Some(call(interp, cm_method, &[Value::string(text)])?);
    }
    if wants && let Some(sink) = sink {
        let ev_elem = match elem {
            Some(v) if !v.is_none() => v,
            _ => call(interp, comment_fn()?, &[Value::string(text)])?,
        };
        sink.push(
            interp,
            Value::tuple(vec![Value::string("comment"), ev_elem]),
        )?;
    }
    Ok(())
}

fn emit_pi(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    pi_target: &str,
    pi_data: &str,
) -> Result<()> {
    let (target, sink, wants) = {
        let st = inner_rc.borrow();
        (
            st.target.clone(),
            st.events_sink.clone(),
            st.wants_event("pi"),
        )
    };
    let mut elem: Option<Value> = None;
    if let Ok(pi_method) = interp.get_attr(&target, "pi") {
        elem = Some(call(
            interp,
            pi_method,
            &[Value::string(pi_target), Value::string(pi_data)],
        )?);
    }
    if wants && let Some(sink) = sink {
        let ev_elem = match elem {
            Some(v) if !v.is_none() => v,
            _ => call(
                interp,
                pi_fn()?,
                &[Value::string(pi_target), Value::string(pi_data)],
            )?,
        };
        sink.push(interp, Value::tuple(vec![Value::string("pi"), ev_elem]))?;
    }
    Ok(())
}

fn expand_tag(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    raw_name: &str,
    buf: &str,
    offset: usize,
) -> Result<String> {
    if let Some((prefix, local)) = raw_name.split_once(':') {
        if prefix.is_empty()
            || local.is_empty()
            || local.contains(':')
            || !is_valid_name(prefix)
            || !is_valid_name(local)
        {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                offset,
            ));
        }
        let uri_opt = inner_rc.borrow().resolve_ns(prefix).map(str::to_string);
        let Some(uri) = uri_opt else {
            return Err(parser_error(
                interp,
                inner_rc,
                "unbound prefix",
                27,
                buf,
                offset,
            ));
        };
        return Ok(format!("{{{uri}}}{local}"));
    }
    let default_uri = inner_rc.borrow().resolve_ns("").map(str::to_string);
    if let Some(uri) = default_uri
        && !uri.is_empty()
    {
        return Ok(format!("{{{uri}}}{raw_name}"));
    }
    Ok(raw_name.to_string())
}

fn expand_attr(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    raw_name: &str,
    buf: &str,
    offset: usize,
) -> Result<String> {
    if let Some((prefix, local)) = raw_name.split_once(':') {
        if prefix.is_empty()
            || local.is_empty()
            || local.contains(':')
            || !is_valid_name(prefix)
            || !is_valid_name(local)
        {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                offset,
            ));
        }
        let uri_opt = inner_rc.borrow().resolve_ns(prefix).map(str::to_string);
        let Some(uri) = uri_opt else {
            return Err(parser_error(
                interp,
                inner_rc,
                "unbound prefix",
                27,
                buf,
                offset,
            ));
        };
        return Ok(format!("{{{uri}}}{local}"));
    }
    Ok(raw_name.to_string())
}

fn normalize_attr_ws(seg: &str) -> String {
    if !seg.contains(['\t', '\n', '\r']) {
        return seg.to_string();
    }
    seg.chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn unescape(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    text: &str,
    buf: &str,
    base_offset: usize,
    is_attr: bool,
) -> Result<String> {
    if !text.contains('&') {
        return Ok(if is_attr {
            normalize_attr_ws(text)
        } else {
            text.to_string()
        });
    }
    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    let bytes = text.as_bytes();
    while pos < bytes.len() {
        let Some(amp_rel) = text[pos..].find('&') else {
            let seg = &text[pos..];
            if is_attr {
                out.push_str(&normalize_attr_ws(seg));
            } else {
                out.push_str(seg);
            }
            break;
        };
        let amp = pos + amp_rel;
        if amp > pos {
            let seg = &text[pos..amp];
            if is_attr {
                out.push_str(&normalize_attr_ws(seg));
            } else {
                out.push_str(seg);
            }
        }
        let Some(semi_rel) = text[amp + 1..].find(';') else {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                base_offset + amp,
            ));
        };
        let semi = amp + 1 + semi_rel;
        let ref_name = &text[amp + 1..semi];
        if ref_name.is_empty() {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                base_offset + amp,
            ));
        }
        if let Some(num) = ref_name.strip_prefix('#') {
            let cp_res = if let Some(hex) = num.strip_prefix('x') {
                if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    None
                } else {
                    u32::from_str_radix(hex, 16).ok()
                }
            } else if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                None
            } else {
                num.parse::<u32>().ok()
            };
            let Some(cp) = cp_res else {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "not well-formed (invalid token)",
                    4,
                    buf,
                    base_offset + amp,
                ));
            };
            if !is_xml_char(cp) {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "reference to invalid character number",
                    14,
                    buf,
                    base_offset + amp,
                ));
            }
            if let Some(ch) = char::from_u32(cp) {
                out.push(ch);
            }
        } else {
            if !is_valid_name(ref_name) {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "not well-formed (invalid token)",
                    4,
                    buf,
                    base_offset + amp,
                ));
            }
            let resolved = if let Some(v) = builtin_entity(ref_name) {
                Some(v.to_string())
            } else if let Some(v) = inner_rc.borrow().doctype_entities.get(ref_name).cloned() {
                Some(v)
            } else {
                let ent_dict = inner_rc.borrow().entity.clone();
                let lookup = if ent_dict.is_dict() {
                    interp
                        .dict_lookup_value(&ent_dict, &Value::string(ref_name))?
                        .map(|(_, v)| v)
                } else {
                    let got = call_method(
                        interp,
                        &ent_dict,
                        "get",
                        &[Value::string(ref_name), Value::none()],
                    )?;
                    if got.is_none() { None } else { Some(got) }
                };
                match lookup {
                    Some(v) => str_text(&v).map(|s| s.into_owned()),
                    None => None,
                }
            };
            let Some(val) = resolved else {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "undefined entity",
                    11,
                    buf,
                    base_offset + amp,
                ));
            };
            out.push_str(&val);
        }
        pos = semi + 1;
    }
    Ok(out)
}

fn parse_xml_decl(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    content: &str,
    buf: &str,
    offset: usize,
) -> Result<()> {
    let bytes = content.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n && is_xml_ws(bytes[i]) {
        i += 1;
    }
    let mut attrs: Vec<(&str, &str)> = Vec::new();
    while i < n {
        let name_start = i;
        while i < n && !is_xml_ws(bytes[i]) && bytes[i] != b'=' {
            i += 1;
        }
        let name = &content[name_start..i];
        while i < n && is_xml_ws(bytes[i]) {
            i += 1;
        }
        if i >= n || bytes[i] != b'=' {
            return Err(parser_error(
                interp,
                inner_rc,
                "XML or text declaration not well-formed",
                2,
                buf,
                offset,
            ));
        }
        i += 1;
        while i < n && is_xml_ws(bytes[i]) {
            i += 1;
        }
        if i >= n || (bytes[i] != b'\'' && bytes[i] != b'"') {
            return Err(parser_error(
                interp,
                inner_rc,
                "XML or text declaration not well-formed",
                2,
                buf,
                offset,
            ));
        }
        let q = bytes[i];
        i += 1;
        let v_start = i;
        while i < n && bytes[i] != q {
            i += 1;
        }
        if i >= n {
            return Err(parser_error(
                interp,
                inner_rc,
                "XML or text declaration not well-formed",
                2,
                buf,
                offset,
            ));
        }
        let val = &content[v_start..i];
        attrs.push((name, val));
        i += 1;
        if i < n && !is_xml_ws(bytes[i]) {
            return Err(parser_error(
                interp,
                inner_rc,
                "XML or text declaration not well-formed",
                2,
                buf,
                offset,
            ));
        }
        while i < n && is_xml_ws(bytes[i]) {
            i += 1;
        }
    }

    if attrs.is_empty() || attrs[0].0 != "version" {
        return Err(parser_error(
            interp,
            inner_rc,
            "XML or text declaration not well-formed",
            2,
            buf,
            offset,
        ));
    }
    let mut idx = 1usize;
    if idx < attrs.len() && attrs[idx].0 == "encoding" {
        idx += 1;
    }
    if idx < attrs.len() && attrs[idx].0 == "standalone" {
        if !matches!(attrs[idx].1, "yes" | "no") {
            return Err(parser_error(
                interp,
                inner_rc,
                "XML or text declaration not well-formed",
                2,
                buf,
                offset,
            ));
        }
        idx += 1;
    }
    if idx != attrs.len() {
        return Err(parser_error(
            interp,
            inner_rc,
            "XML or text declaration not well-formed",
            2,
            buf,
            offset,
        ));
    }
    Ok(())
}

fn parse_doctype_internal_subset(inner_rc: &Rc<RefCell<XmlParserInner>>, subset: &str) {
    let bytes = subset.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        let Some(rel) = subset[i..].find("<!ENTITY") else {
            break;
        };
        let mut j = i + rel + 8;
        if j >= n || !is_xml_ws(bytes[j]) {
            i = j;
            continue;
        }
        while j < n && is_xml_ws(bytes[j]) {
            j += 1;
        }
        if j < n && bytes[j] == b'%' {
            i = subset[j..].find('>').map_or(n, |k| j + k + 1);
            continue;
        }
        let name_start = j;
        while j < n && !is_xml_ws(bytes[j]) {
            j += 1;
        }
        let name = &subset[name_start..j];
        while j < n && is_xml_ws(bytes[j]) {
            j += 1;
        }
        if j < n && (bytes[j] == b'\'' || bytes[j] == b'"') {
            let q = bytes[j] as char;
            if let Some(v_rel) = subset[j + 1..].find(q) {
                let val = &subset[j + 1..j + 1 + v_rel];
                if !name.is_empty() {
                    let mut st = inner_rc.borrow_mut();
                    st.doctype_entities
                        .entry(name.to_string())
                        .or_insert_with(|| val.to_string());
                }
                let after = j + 1 + v_rel + 1;
                i = subset[after..].find('>').map_or(n, |k| after + k + 1);
                continue;
            }
        }
        i = subset[j..].find('>').map_or(n, |k| j + k + 1);
    }
}

fn parse_start_tag(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    buf: &str,
    pos: usize,
    final_chunk: bool,
) -> Result<Option<usize>> {
    let bytes = buf.as_bytes();
    let n = bytes.len();
    let mut i = pos + 1;
    let mut in_quote: Option<u8> = None;
    let mut tag_end = None;
    while i < n {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            } else if b == b'<' {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "not well-formed (invalid token)",
                    4,
                    buf,
                    i,
                ));
            }
        } else if b == b'\'' || b == b'"' {
            in_quote = Some(b);
        } else if b == b'>' {
            tag_end = Some(i);
            break;
        } else if b == b'<' {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                i,
            ));
        }
        i += 1;
    }
    let Some(tag_end) = tag_end else {
        if final_chunk {
            return Err(parser_error(
                interp,
                inner_rc,
                "unclosed token",
                5,
                buf,
                pos,
            ));
        }
        return Ok(None);
    };

    if inner_rc.borrow().root_closed {
        return Err(parser_error(
            interp,
            inner_rc,
            "junk after document element",
            9,
            buf,
            pos,
        ));
    }

    let mut j = pos + 1;
    let name_start = j;
    while j < tag_end && !is_xml_ws(bytes[j]) && bytes[j] != b'/' {
        j += 1;
    }
    let raw_tag = &buf[name_start..j];
    if !is_valid_name(raw_tag) {
        return Err(parser_error(
            interp,
            inner_rc,
            "not well-formed (invalid token)",
            4,
            buf,
            name_start,
        ));
    }

    let mut raw_attrs: Vec<(&str, String, usize)> = Vec::new();
    let mut raw_attr_names: HashSet<&str> = HashSet::new();
    let mut empty = false;
    while j < tag_end {
        let mut had_ws = false;
        while j < tag_end && is_xml_ws(bytes[j]) {
            had_ws = true;
            j += 1;
        }
        if j >= tag_end {
            break;
        }
        if bytes[j] == b'/' {
            if j + 1 != tag_end {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "not well-formed (invalid token)",
                    4,
                    buf,
                    j,
                ));
            }
            empty = true;
            break;
        }
        if !had_ws {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                j,
            ));
        }
        let a_start = j;
        while j < tag_end && !is_xml_ws(bytes[j]) && bytes[j] != b'=' && bytes[j] != b'/' {
            j += 1;
        }
        let attr_name = &buf[a_start..j];
        if !is_valid_name(attr_name) {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                a_start,
            ));
        }
        if !raw_attr_names.insert(attr_name) {
            return Err(parser_error(
                interp,
                inner_rc,
                "duplicate attribute",
                8,
                buf,
                a_start,
            ));
        }
        while j < tag_end && is_xml_ws(bytes[j]) {
            j += 1;
        }
        if j >= tag_end || bytes[j] != b'=' {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                j,
            ));
        }
        j += 1;
        while j < tag_end && is_xml_ws(bytes[j]) {
            j += 1;
        }
        if j >= tag_end || (bytes[j] != b'\'' && bytes[j] != b'"') {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                j,
            ));
        }
        let q = bytes[j];
        j += 1;
        let v_start = j;
        while j < tag_end && bytes[j] != q {
            j += 1;
        }
        if j >= tag_end {
            return Err(parser_error(
                interp,
                inner_rc,
                "not well-formed (invalid token)",
                4,
                buf,
                v_start,
            ));
        }
        let raw_val = &buf[v_start..j];
        let val = unescape(interp, inner_rc, raw_val, buf, v_start, true)?;
        raw_attrs.push((attr_name, val, a_start));
        j += 1;
    }

    // Namespace declarations first
    let mut ns_scope: HashMap<String, String> = HashMap::new();
    let mut declared_prefixes: Vec<(String, String)> = Vec::new();
    let mut non_ns_attrs: Vec<(&str, String, usize)> = Vec::new();

    for (attr_name, val, a_offset) in raw_attrs {
        if attr_name == "xmlns" {
            ns_scope.insert(String::new(), val.clone());
            declared_prefixes.push((String::new(), val));
        } else if let Some(prefix) = attr_name.strip_prefix("xmlns:") {
            if prefix.is_empty() || prefix.contains(':') || !is_valid_name(prefix) {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "not well-formed (invalid token)",
                    4,
                    buf,
                    a_offset,
                ));
            }
            if prefix == "xmlns" {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "illegal namespace prefix",
                    2,
                    buf,
                    a_offset,
                ));
            }
            if prefix == "xml" && val != XML_NAMESPACE {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "illegal namespace declaration",
                    2,
                    buf,
                    a_offset,
                ));
            }
            if val.is_empty() {
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "syntax error",
                    2,
                    buf,
                    a_offset,
                ));
            }
            ns_scope.insert(prefix.to_string(), val.clone());
            declared_prefixes.push((prefix.to_string(), val));
        } else {
            non_ns_attrs.push((attr_name, val, a_offset));
        }
    }

    inner_rc.borrow_mut().ns_stack.push(ns_scope);

    // Emit start_ns / start-ns
    let (target, sink, wants_start_ns, wants_start, wants_end, wants_end_ns) = {
        let st = inner_rc.borrow();
        (
            st.target.clone(),
            st.events_sink.clone(),
            st.wants_event("start-ns"),
            st.wants_event("start"),
            st.wants_event("end"),
            st.wants_event("end-ns"),
        )
    };
    let start_ns_method = interp.get_attr(&target, "start_ns").ok();
    for (prefix, uri) in &declared_prefixes {
        let mut custom_ret = None;
        if let Some(m) = &start_ns_method {
            custom_ret = Some(call(
                interp,
                m.clone(),
                &[Value::string(prefix), Value::string(uri)],
            )?);
        }
        if wants_start_ns && let Some(s) = &sink {
            let payload = match custom_ret {
                Some(v) if start_ns_method.is_some() => v,
                _ => Value::tuple(vec![Value::string(prefix), Value::string(uri)]),
            };
            s.push(
                interp,
                Value::tuple(vec![Value::string("start-ns"), payload]),
            )?;
        }
    }

    // Expand tag and attributes
    let expanded_tag = expand_tag(interp, inner_rc, raw_tag, buf, name_start)?;
    let attrib = Value::dict(PyDict::default());
    let mut seen_expanded: HashSet<String> = HashSet::new();
    for (attr_name, val, a_offset) in non_ns_attrs {
        let expanded_attr = expand_attr(interp, inner_rc, attr_name, buf, a_offset)?;
        if !seen_expanded.insert(expanded_attr.clone()) {
            return Err(parser_error(
                interp,
                inner_rc,
                "duplicate attribute",
                8,
                buf,
                a_offset,
            ));
        }
        interp.dict_set_value(&attrib, Value::string(expanded_attr), Value::string(val))?;
    }

    inner_rc.borrow_mut().root_seen = true;
    let elem = if let Ok(start_m) = interp.get_attr(&target, "start") {
        call(interp, start_m, &[Value::string(&expanded_tag), attrib])?
    } else {
        Value::none()
    };
    if wants_start && let Some(s) = &sink {
        s.push(interp, Value::tuple(vec![Value::string("start"), elem]))?;
    }

    if empty {
        let end_elem = if let Ok(end_m) = interp.get_attr(&target, "end") {
            call(interp, end_m, &[Value::string(&expanded_tag)])?
        } else {
            Value::none()
        };
        if wants_end && let Some(s) = &sink {
            s.push(interp, Value::tuple(vec![Value::string("end"), end_elem]))?;
        }
        {
            let mut st = inner_rc.borrow_mut();
            st.ns_stack.pop();
            if st.stack.is_empty() {
                st.root_closed = true;
            }
        }
        let end_ns_method = interp.get_attr(&target, "end_ns").ok();
        for (prefix, _uri) in declared_prefixes.iter().rev() {
            let mut custom_ret = None;
            if let Some(m) = &end_ns_method {
                custom_ret = Some(call(interp, m.clone(), &[Value::string(prefix)])?);
            }
            if wants_end_ns && let Some(s) = &sink {
                let payload = custom_ret.unwrap_or_else(Value::none);
                s.push(interp, Value::tuple(vec![Value::string("end-ns"), payload]))?;
            }
        }
    } else {
        inner_rc.borrow_mut().stack.push(OpenElem {
            raw_tag: raw_tag.to_string(),
            expanded_tag,
            declared_prefixes,
        });
    }

    Ok(Some(tag_end + 1))
}

fn parse_end_tag(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    buf: &str,
    pos: usize,
    final_chunk: bool,
) -> Result<Option<usize>> {
    let Some(gt_rel) = buf[pos + 2..].find('>') else {
        if final_chunk {
            return Err(parser_error(
                interp,
                inner_rc,
                "unclosed token",
                5,
                buf,
                pos,
            ));
        }
        return Ok(None);
    };
    let gt = pos + 2 + gt_rel;
    let inner = &buf[pos + 2..gt];
    let raw_tag = inner.trim_end_matches(is_xml_ws_char);
    if raw_tag.is_empty() || !is_valid_name(raw_tag) {
        return Err(parser_error(
            interp,
            inner_rc,
            "not well-formed (invalid token)",
            4,
            buf,
            pos + 2,
        ));
    }
    let popped = inner_rc.borrow_mut().stack.pop();
    let Some(open) = popped else {
        return Err(parser_error(
            interp,
            inner_rc,
            "mismatched tag",
            7,
            buf,
            pos,
        ));
    };
    if raw_tag != open.raw_tag {
        return Err(parser_error(
            interp,
            inner_rc,
            "mismatched tag",
            7,
            buf,
            pos + 2,
        ));
    }

    let (target, sink, wants_end, wants_end_ns) = {
        let st = inner_rc.borrow();
        (
            st.target.clone(),
            st.events_sink.clone(),
            st.wants_event("end"),
            st.wants_event("end-ns"),
        )
    };
    let end_elem = if let Ok(end_m) = interp.get_attr(&target, "end") {
        call(interp, end_m, &[Value::string(&open.expanded_tag)])?
    } else {
        Value::none()
    };
    if wants_end && let Some(s) = &sink {
        s.push(interp, Value::tuple(vec![Value::string("end"), end_elem]))?;
    }

    {
        let mut st = inner_rc.borrow_mut();
        st.ns_stack.pop();
        if st.stack.is_empty() {
            st.root_closed = true;
        }
    }
    let end_ns_method = interp.get_attr(&target, "end_ns").ok();
    for (prefix, _uri) in open.declared_prefixes.iter().rev() {
        let mut custom_ret = None;
        if let Some(m) = &end_ns_method {
            custom_ret = Some(call(interp, m.clone(), &[Value::string(prefix)])?);
        }
        if wants_end_ns && let Some(s) = &sink {
            let payload = custom_ret.unwrap_or_else(Value::none);
            s.push(interp, Value::tuple(vec![Value::string("end-ns"), payload]))?;
        }
    }

    Ok(Some(gt + 1))
}

fn handle_text(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    buf: &str,
    start: usize,
    end: usize,
) -> Result<()> {
    let raw = &buf[start..end];
    let (in_elem, root_closed) = {
        let st = inner_rc.borrow();
        (!st.stack.is_empty(), st.root_closed)
    };
    if !in_elem {
        for (idx, ch) in raw.char_indices() {
            if !is_xml_ws_char(ch) {
                return if root_closed {
                    Err(parser_error(
                        interp,
                        inner_rc,
                        "junk after document element",
                        9,
                        buf,
                        start + idx,
                    ))
                } else {
                    Err(parser_error(
                        interp,
                        inner_rc,
                        "syntax error",
                        2,
                        buf,
                        start + idx,
                    ))
                };
            }
        }
        if !raw.is_empty() {
            inner_rc.borrow_mut().at_doc_start = false;
        }
        return Ok(());
    }

    if let Some(bad) = raw.find("]]>") {
        return Err(parser_error(
            interp,
            inner_rc,
            "not well-formed (invalid token)",
            4,
            buf,
            start + bad,
        ));
    }
    let text = unescape(interp, inner_rc, raw, buf, start, false)?;
    emit_data(interp, inner_rc, &text)
}

fn parse_buffer(
    interp: &mut Interpreter,
    inner_rc: &Rc<RefCell<XmlParserInner>>,
    final_chunk: bool,
) -> Result<()> {
    let buf = {
        let mut st = inner_rc.borrow_mut();
        std::mem::take(&mut st.str_buf)
    };
    let bytes = buf.as_bytes();
    let n = bytes.len();
    let mut pos = 0usize;

    let res = (|| -> Result<()> {
        while pos < n {
            if bytes[pos] != b'<' {
                let lt = buf[pos..].find('<').map(|k| pos + k);
                match lt {
                    None => {
                        if !final_chunk {
                            if let Some(amp_rel) = buf[pos..].rfind('&') {
                                let amp = pos + amp_rel;
                                if !buf[amp..].contains(';') {
                                    if amp > pos {
                                        handle_text(interp, inner_rc, &buf, pos, amp)?;
                                        pos = amp;
                                    }
                                    break;
                                }
                            }
                            let end_text = if buf.ends_with("]]") {
                                n - 2
                            } else if buf.ends_with(']') {
                                n - 1
                            } else {
                                n
                            };
                            if end_text > pos {
                                handle_text(interp, inner_rc, &buf, pos, end_text)?;
                                pos = end_text;
                            }
                            break;
                        }
                        handle_text(interp, inner_rc, &buf, pos, n)?;
                        pos = n;
                        break;
                    }
                    Some(lt_pos) => {
                        handle_text(interp, inner_rc, &buf, pos, lt_pos)?;
                        pos = lt_pos;
                        continue;
                    }
                }
            }

            // bytes[pos] == b'<'
            if pos + 1 >= n {
                if final_chunk {
                    return Err(parser_error(
                        interp,
                        inner_rc,
                        "unclosed token",
                        5,
                        &buf,
                        pos,
                    ));
                }
                break;
            }

            let nxt = bytes[pos + 1];
            if nxt == b'/' {
                let Some(new_pos) = parse_end_tag(interp, inner_rc, &buf, pos, final_chunk)? else {
                    break;
                };
                inner_rc.borrow_mut().at_doc_start = false;
                pos = new_pos;
                continue;
            }

            if nxt == b'?' {
                let Some(end_rel) = buf[pos + 2..].find("?>") else {
                    if final_chunk {
                        return Err(parser_error(
                            interp,
                            inner_rc,
                            "unclosed token",
                            5,
                            &buf,
                            pos,
                        ));
                    }
                    break;
                };
                let end_pi = pos + 2 + end_rel;
                let body = &buf[pos + 2..end_pi];
                let body_bytes = body.as_bytes();
                let mut k = 0usize;
                while k < body_bytes.len() && !is_xml_ws(body_bytes[k]) {
                    k += 1;
                }
                let pi_target = &body[..k];
                if pi_target.is_empty() || !is_valid_name(pi_target) {
                    return Err(parser_error(
                        interp,
                        inner_rc,
                        "not well-formed (invalid token)",
                        4,
                        &buf,
                        pos + 2,
                    ));
                }
                if pi_target.eq_ignore_ascii_case("xml") {
                    let at_start = inner_rc.borrow().at_doc_start;
                    if pi_target != "xml" || !at_start {
                        return Err(parser_error(
                            interp,
                            inner_rc,
                            "XML or text declaration not at start of entity",
                            14,
                            &buf,
                            pos,
                        ));
                    }
                    parse_xml_decl(interp, inner_rc, &body[k..], &buf, pos)?;
                    inner_rc.borrow_mut().at_doc_start = false;
                    pos = end_pi + 2;
                    continue;
                }
                if pi_target.contains(':') {
                    return Err(parser_error(
                        interp,
                        inner_rc,
                        "not well-formed (invalid token)",
                        4,
                        &buf,
                        pos + 2,
                    ));
                }
                let mut d = k;
                while d < body_bytes.len() && is_xml_ws(body_bytes[d]) {
                    d += 1;
                }
                let pi_data = if d < body.len() { &body[d..] } else { "" };
                inner_rc.borrow_mut().at_doc_start = false;
                emit_pi(interp, inner_rc, pi_target, pi_data)?;
                pos = end_pi + 2;
                continue;
            }

            if nxt == b'!' {
                let rem = &buf[pos..];
                if rem.starts_with("<!--") {
                    let Some(end_rel) = buf[pos + 4..].find("-->") else {
                        if final_chunk {
                            return Err(parser_error(
                                interp,
                                inner_rc,
                                "unclosed token",
                                5,
                                &buf,
                                pos,
                            ));
                        }
                        break;
                    };
                    let end_c = pos + 4 + end_rel;
                    let comment_text = &buf[pos + 4..end_c];
                    if comment_text.contains("--") || comment_text.ends_with('-') {
                        return Err(parser_error(
                            interp,
                            inner_rc,
                            "not well-formed (invalid token)",
                            4,
                            &buf,
                            pos,
                        ));
                    }
                    inner_rc.borrow_mut().at_doc_start = false;
                    emit_comment(interp, inner_rc, comment_text)?;
                    pos = end_c + 3;
                    continue;
                }

                if rem.starts_with("<![CDATA[") {
                    if inner_rc.borrow().stack.is_empty() {
                        return Err(parser_error(interp, inner_rc, "syntax error", 2, &buf, pos));
                    }
                    let Some(end_rel) = buf[pos + 9..].find("]]>") else {
                        if final_chunk {
                            return Err(parser_error(
                                interp,
                                inner_rc,
                                "unclosed CDATA section",
                                20,
                                &buf,
                                pos,
                            ));
                        }
                        break;
                    };
                    let end_cd = pos + 9 + end_rel;
                    let cdata = &buf[pos + 9..end_cd];
                    inner_rc.borrow_mut().at_doc_start = false;
                    emit_data(interp, inner_rc, cdata)?;
                    pos = end_cd + 3;
                    continue;
                }

                if rem.starts_with("<!DOCTYPE") {
                    let bad_place = {
                        let st = inner_rc.borrow();
                        st.root_seen || st.doctype_seen
                    };
                    if bad_place {
                        return Err(parser_error(interp, inner_rc, "syntax error", 2, &buf, pos));
                    }
                    let mut k = pos + 9;
                    let mut in_q: Option<u8> = None;
                    let mut bracket_depth: i32 = 0;
                    let mut subset_start: Option<usize> = None;
                    let mut subset_end: Option<usize> = None;
                    let mut found_end = false;
                    while k < n {
                        let c = bytes[k];
                        if let Some(q) = in_q {
                            if c == q {
                                in_q = None;
                            }
                        } else if c == b'\'' || c == b'"' {
                            in_q = Some(c);
                        } else if c == b'[' {
                            if bracket_depth == 0 {
                                subset_start = Some(k + 1);
                            }
                            bracket_depth += 1;
                        } else if c == b']' {
                            bracket_depth -= 1;
                            if bracket_depth == 0 {
                                subset_end = Some(k);
                            }
                        } else if c == b'>' && bracket_depth == 0 {
                            found_end = true;
                            break;
                        }
                        k += 1;
                    }
                    if !found_end {
                        if final_chunk {
                            return Err(parser_error(
                                interp,
                                inner_rc,
                                "unclosed token",
                                5,
                                &buf,
                                pos,
                            ));
                        }
                        break;
                    }
                    if let (Some(ss), Some(se)) = (subset_start, subset_end)
                        && ss <= se
                    {
                        parse_doctype_internal_subset(inner_rc, &buf[ss..se]);
                    }
                    {
                        let mut st = inner_rc.borrow_mut();
                        st.doctype_seen = true;
                        st.at_doc_start = false;
                    }
                    pos = k + 1;
                    continue;
                }

                if !final_chunk
                    && ("<!--".starts_with(rem)
                        || "<![CDATA[".starts_with(rem)
                        || "<!DOCTYPE".starts_with(rem))
                {
                    break;
                }
                return Err(parser_error(
                    interp,
                    inner_rc,
                    "not well-formed (invalid token)",
                    4,
                    &buf,
                    pos,
                ));
            }

            let Some(new_pos) = parse_start_tag(interp, inner_rc, &buf, pos, final_chunk)? else {
                break;
            };
            inner_rc.borrow_mut().at_doc_start = false;
            pos = new_pos;
        }
        Ok(())
    })();

    let mut st = inner_rc.borrow_mut();
    if pos > 0 {
        st.advance_pos(&buf[..pos]);
    }
    st.str_buf = buf[pos..].to_string();
    res
}

pub(super) fn xml_parser_feed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, data] = bind("XMLParser.feed", ["self", "data"], 0, args)?;
    let this = required(this);
    let inner_rc = xml_parser_inner(&this)?;
    if inner_rc.borrow().closed {
        let (line, col) = {
            let st = inner_rc.borrow();
            (st.line, st.col)
        };
        return Err(make_parse_error(interp, "parsing finished", 36, line, col));
    }

    // Keep entity dict synced if user replaced `parser.entity = {...}`
    if let Ok(ent) = interp.get_attr(&this, "entity") {
        inner_rc.borrow_mut().entity = ent;
    }

    let data_val = required(data);
    let chunk = if let Some(s) = str_text(&data_val) {
        let mut owned = s.into_owned();
        let mut st = inner_rc.borrow_mut();
        if st.at_doc_start && !st.bom_checked {
            st.bom_checked = true;
            if let Some(stripped) = owned.strip_prefix('\u{feff}') {
                owned = stripped.to_string();
            }
        }
        owned
    } else if let Ok(bytes_like) =
        PyBytesLike::try_from_value_with_interp(interp, &data_val, "feed", "data")
    {
        inner_rc
            .borrow_mut()
            .byte_buf
            .extend_from_slice(bytes_like.as_bytes());
        detect_encoding_and_decode(interp, &inner_rc, false)?
    } else {
        return Err(type_error(format!(
            "a bytes-like object or str is required, not '{}'",
            type_name(&data_val)
        )));
    };

    if chunk.is_empty() {
        return Ok(Value::none());
    }
    {
        let mut st = inner_rc.borrow_mut();
        let norm = st.normalize_newlines(chunk, false);
        st.str_buf.push_str(&norm);
    }
    parse_buffer(interp, &inner_rc, false)?;
    Ok(Value::none())
}

pub(super) fn xml_parser_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this] = bind("XMLParser.close", ["self"], 0, args)?;
    let this = required(this);
    let inner_rc = xml_parser_inner(&this)?;
    {
        let mut st = inner_rc.borrow_mut();
        if st.closed {
            return Ok(Value::none());
        }
        st.closed = true;
    }
    if let Ok(ent) = interp.get_attr(&this, "entity") {
        inner_rc.borrow_mut().entity = ent;
    }

    let has_bytes = !inner_rc.borrow().byte_buf.is_empty();
    if has_bytes {
        let chunk = detect_encoding_and_decode(interp, &inner_rc, true)?;
        if !chunk.is_empty() {
            let mut st = inner_rc.borrow_mut();
            let norm = st.normalize_newlines(chunk, true);
            st.str_buf.push_str(&norm);
        }
    } else {
        inner_rc.borrow_mut().pending_cr = false;
    }

    parse_buffer(interp, &inner_rc, true)?;

    let (missing_root, unclosed_stack, rem_buf, target) = {
        let st = inner_rc.borrow();
        (
            !st.root_seen,
            !st.stack.is_empty(),
            st.str_buf.clone(),
            st.target.clone(),
        )
    };
    if missing_root || unclosed_stack {
        return Err(parser_error(
            interp,
            &inner_rc,
            "no element found",
            3,
            &rem_buf,
            rem_buf.len(),
        ));
    }
    if let Ok(close_m) = interp.get_attr(&target, "close") {
        return call(interp, close_m, &[]);
    }
    Ok(Value::none())
}

pub(super) fn xml_parser_flush(args: &[ExpandedCallArg]) -> Result<Value> {
    let [_this] = bind("XMLParser.flush", ["self"], 0, args)?;
    Ok(Value::none())
}

// ── XMLPullParser ────────────────────────────────────────────────────────────

struct PullParserInner {
    events_queue: Rc<RefCell<VecDeque<Value>>>,
    parser: Option<Value>,
}

pub(super) struct XmlPullParserState {
    inner: Rc<RefCell<PullParserInner>>,
}

fn pull_inner(inst: &Value) -> Result<Rc<RefCell<PullParserInner>>> {
    with_native_state(inst, "XMLPullParser", |st: &XmlPullParserState| {
        Ok(Rc::clone(&st.inner))
    })
}

pub(super) fn make_pull_parser(
    interp: &mut Interpreter,
    events: Option<Value>,
    parser: Option<Value>,
) -> Result<Value> {
    let cls = xml_pull_parser_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    init_pull_parser(interp, &inst, events, parser)?;
    Ok(inst)
}

fn init_pull_parser(
    interp: &mut Interpreter,
    this: &Value,
    events: Option<Value>,
    parser_arg: Option<Value>,
) -> Result<()> {
    let parser_val = match parser_arg {
        Some(v) if !v.is_none() => v,
        _ => make_default_xml_parser(interp)?,
    };
    let events_set = parse_events_set(interp, events.clone())?;
    let queue = Rc::new(RefCell::new(VecDeque::new()));

    if has_native_state::<XmlParserState>(&parser_val) {
        attach_native_event_sink(&parser_val, Rc::clone(&queue), events_set)?;
    } else {
        // Custom Python parser implementing _setevents(queue, events)
        let collections = interp.load_module("collections")?;
        let deque_cls = interp.get_attr(&collections, "deque")?;
        let py_queue = call(interp, deque_cls, &[])?;
        let ev_arg = events.unwrap_or_else(|| Value::tuple(vec![Value::string("end")]));
        call_method(interp, &parser_val, "_setevents", &[py_queue, ev_arg])?;
    }

    let inner = Rc::new(RefCell::new(PullParserInner {
        events_queue: queue,
        parser: Some(parser_val),
    }));
    set_native_state(this, XmlPullParserState { inner })?;
    Ok(())
}

pub(super) fn xml_pull_parser_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // __init__(self, events=None, *, _parser=None)
    let mut this: Option<Value> = None;
    let mut events: Option<Value> = None;
    let mut parser_arg: Option<Value> = None;
    let mut pos = 0usize;
    for arg in args {
        if let Some(name) = &arg.name {
            match name.as_str() {
                "self" => {
                    if this.is_some() {
                        return Err(type_error(
                            "XMLPullParser.__init__() got multiple values for argument 'self'",
                        ));
                    }
                    this = Some(arg.value.clone());
                }
                "events" => {
                    if events.is_some() {
                        return Err(type_error(
                            "XMLPullParser.__init__() got multiple values for argument 'events'",
                        ));
                    }
                    events = Some(arg.value.clone());
                }
                "_parser" => parser_arg = Some(arg.value.clone()),
                other => {
                    return Err(type_error(format!(
                        "XMLPullParser.__init__() got an unexpected keyword argument '{other}'"
                    )));
                }
            }
        } else {
            match pos {
                0 => this = Some(arg.value.clone()),
                1 => events = Some(arg.value.clone()),
                _ => {}
            }
            pos += 1;
        }
    }
    if pos > 2 {
        return Err(type_error(format!(
            "XMLPullParser.__init__() takes from 1 to 2 positional arguments but {pos} were given"
        )));
    }
    let this = this.ok_or_else(|| {
        type_error("XMLPullParser.__init__() missing 1 required positional argument: 'self'")
    })?;
    init_pull_parser(interp, &this, events, parser_arg)?;
    Ok(Value::none())
}

pub(super) fn xml_pull_parser_feed(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, data] = bind("XMLPullParser.feed", ["self", "data"], 0, args)?;
    let inner_rc = pull_inner(&required(this))?;
    let parser = inner_rc
        .borrow()
        .parser
        .clone()
        .ok_or_else(|| PyError::named("ValueError", "feed() called after end of stream"))?;
    let data = required(data);
    if truthy(interp, &data)?
        && let Err(err) = call_method(interp, &parser, "feed", &[data])
    {
        if error_is(&err, "SyntaxError")
            && let Some(exc_val) = error_to_value(&err)
        {
            inner_rc
                .borrow()
                .events_queue
                .borrow_mut()
                .push_back(exc_val);
            return Ok(Value::none());
        }
        return Err(err);
    }
    Ok(Value::none())
}

fn error_to_value(err: &PyError) -> Option<Value> {
    match err.kind() {
        pyrust_core::PyErrorKind::Raised(v) => Some(v.clone()),
        _ => None,
    }
}

pub(super) fn xml_pull_parser_close_and_return_root(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this] = bind("XMLPullParser._close_and_return_root", ["self"], 0, args)?;
    let inner_rc = pull_inner(&required(this))?;
    let parser = inner_rc.borrow_mut().parser.take();
    match parser {
        Some(p) => call_method(interp, &p, "close", &[]),
        None => Ok(Value::none()),
    }
}

pub(super) fn xml_pull_parser_close(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this] = bind("XMLPullParser.close", ["self"], 0, args)?;
    let inner_rc = pull_inner(&required(this))?;
    let parser = inner_rc.borrow_mut().parser.take();
    if let Some(p) = parser {
        call_method(interp, &p, "close", &[])?;
    }
    Ok(Value::none())
}

pub(super) fn xml_pull_parser_flush(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this] = bind("XMLPullParser.flush", ["self"], 0, args)?;
    let inner_rc = pull_inner(&required(this))?;
    let parser = inner_rc
        .borrow()
        .parser
        .clone()
        .ok_or_else(|| PyError::named("ValueError", "flush() called after end of stream"))?;
    call_method(interp, &parser, "flush", &[])?;
    Ok(Value::none())
}

struct ReadEventsIter {
    queue: Rc<RefCell<VecDeque<Value>>>,
}

pub(super) fn xml_pull_parser_read_events(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("XMLPullParser.read_events", ["self"], 0, args)?;
    let inner_rc = pull_inner(&required(this))?;
    let queue = Rc::clone(&inner_rc.borrow().events_queue);
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(ReadEventsIter { queue }),
        advance_read_events,
        "generator",
        "generator",
        None,
    ))))
}

fn advance_read_events(
    _interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let item = {
        let borrowed = state_rc.borrow();
        let Some(st) = borrowed.downcast_ref::<ReadEventsIter>() else {
            return Ok(None);
        };
        let queue = Rc::clone(&st.queue);
        drop(borrowed);
        queue.borrow_mut().pop_front()
    };
    let Some(ev) = item else {
        return Ok(None);
    };
    let is_exc = match ev.kind() {
        ValueKind::PyInstance(inst) => crate::interpreter::class_is_builtin_exception_subclass(
            &inst.borrow().class,
            "Exception",
        ),
        _ => false,
    };
    if is_exc {
        return Err(PyError::raised(ev));
    }
    Ok(Some(ev))
}

// ── IterParseIterator ────────────────────────────────────────────────────────

struct IterParseInner {
    pull_parser: Value,
    queue: Rc<RefCell<VecDeque<Value>>>,
    source: Value,
    close_source: bool,
    eof: bool,
    done: bool,
}

pub(super) struct IterParseState {
    inner: Rc<RefCell<IterParseInner>>,
}

fn iter_parse_inner(inst: &Value) -> Result<Rc<RefCell<IterParseInner>>> {
    with_native_state(inst, "IterParseIterator", |st: &IterParseState| {
        Ok(Rc::clone(&st.inner))
    })
}

pub(super) fn iter_parse_iter(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("IterParseIterator.__iter__", ["self"], 0, args)?;
    Ok(required(this))
}

pub(super) fn iter_parse_next(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("IterParseIterator.__next__", ["self"], 0, args)?;
    let this = required(this);
    let inner_rc = iter_parse_inner(&this)?;

    loop {
        // 1. Drain any buffered events first
        let buffered = inner_rc.borrow().queue.borrow_mut().pop_front();
        if let Some(ev) = buffered {
            let is_exc = match ev.kind() {
                ValueKind::PyInstance(inst) => {
                    crate::interpreter::class_is_builtin_exception_subclass(
                        &inst.borrow().class,
                        "Exception",
                    )
                }
                _ => false,
            };
            if is_exc {
                close_iter_source(interp, &inner_rc);
                return Err(PyError::raised(ev));
            }
            return Ok(ev);
        }

        let (done, eof, source, pull_parser) = {
            let st = inner_rc.borrow();
            (st.done, st.eof, st.source.clone(), st.pull_parser.clone())
        };
        if done {
            return Err(PyError::named("StopIteration", ""));
        }
        if eof {
            inner_rc.borrow_mut().done = true;
            close_iter_source(interp, &inner_rc);
            return Err(PyError::named("StopIteration", ""));
        }

        // 2. Read next chunk from source
        let data = match call_method(interp, &source, "read", &[Value::int(16 * 1024)]) {
            Ok(d) => d,
            Err(e) => {
                inner_rc.borrow_mut().done = true;
                close_iter_source(interp, &inner_rc);
                return Err(e);
            }
        };

        if !truthy(interp, &data)? {
            inner_rc.borrow_mut().eof = true;
            match call_method(interp, &pull_parser, "_close_and_return_root", &[]) {
                Ok(root) => {
                    let _ = interp.assign_attr(this.clone(), "root", root);
                }
                Err(e) => {
                    inner_rc.borrow_mut().done = true;
                    close_iter_source(interp, &inner_rc);
                    return Err(e);
                }
            }
            close_iter_source(interp, &inner_rc);
            continue;
        }

        if let Err(e) = call_method(interp, &pull_parser, "feed", &[data]) {
            inner_rc.borrow_mut().done = true;
            close_iter_source(interp, &inner_rc);
            return Err(e);
        }
    }
}

fn close_iter_source(interp: &mut Interpreter, inner_rc: &Rc<RefCell<IterParseInner>>) {
    let src_to_close = {
        let mut st = inner_rc.borrow_mut();
        if st.close_source {
            st.close_source = false;
            Some(st.source.clone())
        } else {
            None
        }
    };
    if let Some(src) = src_to_close {
        let _ = call_method(interp, &src, "close", &[]);
    }
}

// ── Top-level parsing functions ──────────────────────────────────────────────

pub(super) fn parse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [source, parser] = bind("parse", ["source", "parser"], 1, args)?;
    let tree = super::element::make_element_tree(interp, Value::none())?;
    call_method(
        interp,
        &tree,
        "parse",
        &[required(source), parser.unwrap_or_else(Value::none)],
    )?;
    Ok(tree)
}

pub(super) fn iterparse(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [source, events, parser] = bind("iterparse", ["source", "events", "parser"], 2, args)?;
    let pull_parser = make_pull_parser(interp, events, parser)?;
    let queue = Rc::clone(&pull_inner(&pull_parser)?.borrow().events_queue);

    let mut source = required(source);
    let has_read = interp.get_attr(&source, "read").is_ok();
    let close_source = !has_read;
    if close_source {
        source = call(
            interp,
            Value::builtin_function("open"),
            &[source, Value::string("rb")],
        )?;
    }

    let cls = iter_parse_iterator_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    let inner = Rc::new(RefCell::new(IterParseInner {
        pull_parser,
        queue,
        source,
        close_source,
        eof: false,
        done: false,
    }));
    set_native_state(&inst, IterParseState { inner })?;
    interp.assign_attr(inst.clone(), "root", Value::none())?;
    Ok(inst)
}

pub(super) fn xml_fromstring(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [text, parser] = bind("XML", ["text", "parser"], 1, args)?;
    let parser_val = match parser {
        Some(v) if truthy(interp, &v)? => v,
        _ => make_default_xml_parser(interp)?,
    };
    call_method(interp, &parser_val, "feed", &[required(text)])?;
    call_method(interp, &parser_val, "close", &[])
}

pub(super) fn xml_id(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [text, parser] = bind("XMLID", ["text", "parser"], 1, args)?;
    let parser_val = match parser {
        Some(v) if truthy(interp, &v)? => v,
        _ => make_default_xml_parser(interp)?,
    };
    call_method(interp, &parser_val, "feed", &[required(text)])?;
    let tree = call_method(interp, &parser_val, "close", &[])?;
    let ids = Value::dict(PyDict::default());
    let iter_val = call_method(interp, &tree, "iter", &[])?;
    for elem in interp.collect_iterable(&iter_val)? {
        let id_val = call_method(interp, &elem, "get", &[Value::string("id")])?;
        if truthy(interp, &id_val)? {
            interp.dict_set_value(&ids, id_val, elem)?;
        }
    }
    Ok(Value::tuple(vec![tree, ids]))
}

pub(super) fn fromstringlist(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [sequence, parser] = bind("fromstringlist", ["sequence", "parser"], 1, args)?;
    let parser_val = match parser {
        Some(v) if truthy(interp, &v)? => v,
        _ => make_default_xml_parser(interp)?,
    };
    for chunk in interp.collect_iterable(&required(sequence))? {
        call_method(interp, &parser_val, "feed", &[chunk])?;
    }
    call_method(interp, &parser_val, "close", &[])
}
