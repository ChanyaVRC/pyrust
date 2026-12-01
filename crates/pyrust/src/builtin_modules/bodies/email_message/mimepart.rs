//! `MIMEPart` and `EmailMessage` of `Lib/email/message.py`.

use crate::ast::BinaryOp;
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    GenBody, PyIter, Sig, attr, bind, call, call_kw, contains, drive, eq, generation, generator,
    getitem, items_of, length, method, pair, raise_builtin, s, set_attr, setitem, sig, sig_general,
    split_ctype, super_attr, test, truthy, tuple,
};

const INIT: Sig = sig("MIMEPart.__init__", &["self", "policy"], 1);
const AS_STRING: Sig = sig(
    "MIMEPart.as_string",
    &["self", "unixfrom", "maxheaderlen", "policy"],
    3,
);
const STR: Sig = sig("MIMEPart.__str__", &["self"], 0);
const IS_ATTACHMENT: Sig = sig("MIMEPart.is_attachment", &["self"], 0);
const FIND_BODY: Sig = sig(
    "MIMEPart._find_body",
    &["self", "part", "preferencelist"],
    0,
);
const GET_BODY: Sig = sig("MIMEPart.get_body", &["self", "preferencelist"], 1);
const ITER_ATTACHMENTS: Sig = sig("MIMEPart.iter_attachments", &["self"], 0);
const ITER_PARTS: Sig = sig("MIMEPart.iter_parts", &["self"], 0);
const GET_CONTENT: Sig = sig_general(
    "MIMEPart.get_content",
    &["self"],
    0,
    true,
    &["content_manager"],
    true,
);
const SET_CONTENT: Sig = sig_general(
    "MIMEPart.set_content",
    &["self"],
    0,
    true,
    &["content_manager"],
    true,
);
const MAKE_MULTIPART: Sig = sig(
    "MIMEPart._make_multipart",
    &["self", "subtype", "disallowed_subtypes", "boundary"],
    0,
);
const MAKE_RELATED: Sig = sig("MIMEPart.make_related", &["self", "boundary"], 1);
const MAKE_ALTERNATIVE: Sig = sig("MIMEPart.make_alternative", &["self", "boundary"], 1);
const MAKE_MIXED: Sig = sig("MIMEPart.make_mixed", &["self", "boundary"], 1);
const ADD_MULTIPART: Sig = sig_general(
    "MIMEPart._add_multipart",
    &["self", "_subtype"],
    0,
    true,
    &["_disp"],
    true,
);
const ADD_RELATED: Sig = sig_general("MIMEPart.add_related", &["self"], 0, true, &[], true);
const ADD_ALTERNATIVE: Sig = sig_general("MIMEPart.add_alternative", &["self"], 0, true, &[], true);
const ADD_ATTACHMENT: Sig = sig_general("MIMEPart.add_attachment", &["self"], 0, true, &[], true);
const CLEAR: Sig = sig("MIMEPart.clear", &["self"], 0);
const CLEAR_CONTENT: Sig = sig("MIMEPart.clear_content", &["self"], 0);
const EM_SET_CONTENT: Sig = sig_general("EmailMessage.set_content", &["self"], 0, true, &[], true);

/// `callee(*pos, **kw)`.
fn call_expanded(
    interp: &mut Interpreter,
    callee: Value,
    pos: &[Value],
    kw: &[(String, Value)],
) -> Result<Value> {
    let mut expanded: Vec<ExpandedCallArg> = pos
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    expanded.extend(kw.iter().map(|(name, value)| ExpandedCallArg {
        name: Some(name.clone()),
        value: value.clone(),
    }));
    interp.call_function_expanded(callee, &expanded)
}

/// The `MIMEPart` class, for `super()` in its methods.
fn mimepart_class() -> Result<Value> {
    Ok(generation()?.mimepart.clone())
}

pub(super) fn init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&INIT, args)?;
    let this = b.req(0);
    let mut policy = b.or_none(1);
    if policy.is_none() {
        let policy_module = interp.load_module("email.policy")?;
        policy = interp.get_attr(&policy_module, "default")?;
    }
    let parent_init = super_attr(interp, &mimepart_class()?, "MIMEPart", &this, "__init__")?;
    call(interp, parent_init, &[policy])?;
    Ok(Value::none())
}

pub(super) fn as_string(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&AS_STRING, args)?;
    let this = b.req(0);
    let unixfrom = b.or(1, || Value::bool_(false));
    let mut maxheaderlen = b.or_none(2);
    let mut policy = b.or_none(3);
    if policy.is_none() {
        policy = attr(interp, &this, "policy")?;
    }
    if maxheaderlen.is_none() {
        maxheaderlen = attr(interp, &policy, "max_line_length")?;
    }
    let parent = super_attr(interp, &mimepart_class()?, "MIMEPart", &this, "as_string")?;
    call(interp, parent, &[unixfrom, maxheaderlen, policy])
}

pub(super) fn dunder_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&STR, args)?.req(0);
    let policy = attr(interp, &this, "policy")?;
    let clone = attr(interp, &policy, "clone")?;
    let utf8_policy = call_kw(interp, clone, &[], &[("utf8", Value::bool_(true))])?;
    let as_string = attr(interp, &this, "as_string")?;
    call_kw(interp, as_string, &[], &[("policy", utf8_policy)])
}

pub(super) fn is_attachment(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&IS_ATTACHMENT, args)?.req(0);
    let c_d = method(interp, &this, "get", &[s("content-disposition")])?;
    if c_d.is_none() {
        return Ok(Value::bool_(false));
    }
    let disposition = attr(interp, &c_d, "content_disposition")?;
    let result = interp.eval_binary(disposition, BinaryOp::Eq, s("attachment"))?;
    Ok(result)
}

/// `preferencelist.index(subtype)`.
fn index_in(interp: &mut Interpreter, preferencelist: &Value, item: &Value) -> Result<Value> {
    method(interp, preferencelist, "index", std::slice::from_ref(item))
}

/// `_find_body(self, part, preferencelist)`.
enum FindBody {
    Start {
        this: Value,
        part: Value,
        prefs: Value,
    },
    /// `for subpart in part.iter_parts(): yield from self._find_body(...)`.
    Subparts {
        this: Value,
        prefs: Value,
        parts: PyIter,
        sub: Option<PyIter>,
    },
    /// Suspended after `yield (preferencelist.index('related'), part)`.
    Related {
        this: Value,
        part: Value,
        prefs: Value,
    },
    /// `yield from self._find_body(candidate, preferencelist)`.
    Candidate {
        sub: Option<PyIter>,
    },
    Done,
}

impl FindBody {
    /// The rest of a `multipart/related` part after its own `yield`.
    fn related(
        interp: &mut Interpreter,
        this: &Value,
        part: &Value,
        prefs: &Value,
    ) -> Result<Self> {
        let mut candidate = Value::none();
        let start = method(interp, part, "get_param", &[s("start")])?;
        if truthy(interp, &start)? {
            let parts = method(interp, part, "iter_parts", &[])?;
            let iter = PyIter::new(interp, &parts)?;
            while let Some(subpart) = iter.next(interp)? {
                let content_id = getitem(interp, &subpart, &s("content-id"))?;
                if eq(interp, &content_id, &start)? {
                    candidate = subpart;
                    break;
                }
            }
        }
        if candidate.is_none() {
            let subparts = method(interp, part, "get_payload", &[])?;
            candidate = if truthy(interp, &subparts)? {
                getitem(interp, &subparts, &Value::int(0))?
            } else {
                Value::none()
            };
        }
        if candidate.is_none() {
            return Ok(Self::Done);
        }
        let found = method(interp, this, "_find_body", &[candidate, prefs.clone()])?;
        Ok(Self::Candidate {
            sub: Some(PyIter::new(interp, &found)?),
        })
    }
}

impl GenBody for FindBody {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        loop {
            match self {
                Self::Subparts {
                    this,
                    prefs,
                    parts,
                    sub,
                } => {
                    if let Some(value) = drive(interp, sub)? {
                        return Ok(Some(value));
                    }
                    let Some(subpart) = parts.next(interp)? else {
                        *self = Self::Done;
                        return Ok(None);
                    };
                    let found = method(interp, this, "_find_body", &[subpart, prefs.clone()])?;
                    *sub = Some(PyIter::new(interp, &found)?);
                    continue;
                }
                Self::Candidate { sub } => {
                    let value = drive(interp, sub)?;
                    if value.is_none() {
                        *self = Self::Done;
                    }
                    return Ok(value);
                }
                _ => {}
            }
            match std::mem::replace(self, Self::Done) {
                Self::Done | Self::Subparts { .. } | Self::Candidate { .. } => return Ok(None),
                Self::Start { this, part, prefs } => {
                    let attachment = method(interp, &part, "is_attachment", &[])?;
                    if truthy(interp, &attachment)? {
                        return Ok(None);
                    }
                    let ctype = method(interp, &part, "get_content_type", &[])?;
                    let (maintype, subtype) = split_ctype(interp, &ctype)?;
                    if eq(interp, &maintype, &s("text"))? {
                        if contains(interp, &prefs, &subtype)? {
                            let index = index_in(interp, &prefs, &subtype)?;
                            return Ok(Some(tuple(vec![index, part])));
                        }
                        return Ok(None);
                    }
                    if !eq(interp, &maintype, &s("multipart"))? {
                        return Ok(None);
                    }
                    let multipart = method(interp, &this, "is_multipart", &[])?;
                    if !truthy(interp, &multipart)? {
                        return Ok(None);
                    }
                    if !eq(interp, &subtype, &s("related"))? {
                        let parts = method(interp, &part, "iter_parts", &[])?;
                        *self = Self::Subparts {
                            this,
                            prefs,
                            parts: PyIter::new(interp, &parts)?,
                            sub: None,
                        };
                        continue;
                    }
                    if contains(interp, &prefs, &s("related"))? {
                        let index = index_in(interp, &prefs, &s("related"))?;
                        let item = tuple(vec![index, part.clone()]);
                        *self = Self::Related { this, part, prefs };
                        return Ok(Some(item));
                    }
                    *self = Self::related(interp, &this, &part, &prefs)?;
                }
                Self::Related { this, part, prefs } => {
                    *self = Self::related(interp, &this, &part, &prefs)?;
                }
            }
        }
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        match self {
            Self::Subparts { sub, .. } | Self::Candidate { sub } => Some(sub),
            _ => None,
        }
    }
}

pub(super) fn find_body(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&FIND_BODY, args)?;
    let this = b.req(0);
    let part = b.req(1);
    let prefs = b.req(2);
    Ok(generator(FindBody::Start { this, part, prefs }))
}

pub(super) fn get_body(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_BODY, args)?;
    let this = b.req(0);
    let prefs = b.or(1, || tuple(vec![s("related"), s("html"), s("plain")]));
    let mut best_prio = Value::int(length(interp, &prefs)?);
    let mut body = Value::none();
    let found = method(interp, &this, "_find_body", &[this.clone(), prefs])?;
    let iter = PyIter::new(interp, &found)?;
    while let Some(item) = iter.next(interp)? {
        let (prio, part) = pair(interp, &item)?;
        if test(interp, &prio, BinaryOp::Lt, &best_prio)? {
            best_prio = prio.clone();
            body = part;
            if eq(interp, &prio, &Value::int(0))? {
                break;
            }
        }
    }
    Ok(body)
}

/// `iter_attachments()`.
enum IterAttachments {
    Start(Value),
    /// `yield from <list>`.
    List(std::vec::IntoIter<Value>),
    /// The `seen` loop over the parts of a non-related multipart.
    Seen {
        this: Value,
        parts: std::vec::IntoIter<Value>,
        seen: Vec<Value>,
    },
}

impl IterAttachments {
    /// Run the body up to its first `yield`.
    fn begin(interp: &mut Interpreter, this: &Value) -> Result<Option<Self>> {
        let ctype = method(interp, this, "get_content_type", &[])?;
        let (maintype, subtype) = split_ctype(interp, &ctype)?;
        if !eq(interp, &maintype, &s("multipart"))? || eq(interp, &subtype, &s("alternative"))? {
            return Ok(None);
        }
        let payload = method(interp, this, "get_payload", &[])?;
        // Certain malformed messages can have content type set to
        // `multipart/*` but still have single part body, in which case
        // payload.copy() can fail with AttributeError.
        let copied = super::support::try_except(interp, "AttributeError", |interp| {
            method(interp, &payload, "copy", &[])
        })?;
        let Ok(parts) = copied else {
            // payload is not a list, it is most probably a string.
            return Ok(None);
        };

        if eq(interp, &subtype, &s("related"))? {
            // For related, we treat everything but the root as an
            // attachment.  The root may be indicated by 'start'; if there's
            // no start or we can't find the named start, treat the first
            // subpart as the root.
            let start = method(interp, this, "get_param", &[s("start")])?;
            if truthy(interp, &start)? {
                let mut found = false;
                let mut attachments = Vec::new();
                for part in items_of(interp, &parts)? {
                    let content_id = method(interp, &part, "get", &[s("content-id")])?;
                    if eq(interp, &content_id, &start)? {
                        found = true;
                    } else {
                        attachments.push(part);
                    }
                }
                if found {
                    return Ok(Some(Self::List(attachments.into_iter())));
                }
            }
            method(interp, &parts, "pop", &[Value::int(0)])?;
            let rest = items_of(interp, &parts)?;
            return Ok(Some(Self::List(rest.into_iter())));
        }
        // Otherwise we more or less invert the remaining logic in get_body.
        // This only really works in edge cases (ex: non-text related or
        // alternatives) if the sending agent sets content-disposition.
        let parts = items_of(interp, &parts)?;
        Ok(Some(Self::Seen {
            this: this.clone(),
            parts: parts.into_iter(),
            seen: Vec::new(),
        }))
    }
}

impl GenBody for IterAttachments {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Self::Start(this) = self {
            let this = this.clone();
            match Self::begin(interp, &this)? {
                Some(next) => *self = next,
                None => {
                    *self = Self::List(Vec::new().into_iter());
                    return Ok(None);
                }
            }
        }
        match self {
            Self::Start(_) => Ok(None),
            Self::List(items) => Ok(items.next()),
            Self::Seen { this, parts, seen } => {
                for part in parts.by_ref() {
                    let ctype = method(interp, &part, "get_content_type", &[])?;
                    let (maintype, subtype) = split_ctype(interp, &ctype)?;
                    let body_types = attr(interp, this, "_body_types")?;
                    let key = tuple(vec![maintype, subtype.clone()]);
                    if contains(interp, &body_types, &key)? {
                        let attachment = method(interp, &part, "is_attachment", &[])?;
                        if !truthy(interp, &attachment)? {
                            let mut already = false;
                            for item in seen.iter() {
                                if eq(interp, item, &subtype)? {
                                    already = true;
                                    break;
                                }
                            }
                            if !already {
                                seen.push(subtype);
                                continue;
                            }
                        }
                    }
                    return Ok(Some(part));
                }
                Ok(None)
            }
        }
    }
}

pub(super) fn iter_attachments(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&ITER_ATTACHMENTS, args)?.req(0);
    Ok(generator(IterAttachments::Start(this)))
}

/// `iter_parts()`: `if self.is_multipart(): yield from self.get_payload()`.
enum IterParts {
    Start(Value),
    Parts(Option<PyIter>),
}

impl GenBody for IterParts {
    fn step(&mut self, interp: &mut Interpreter) -> Result<Option<Value>> {
        if let Self::Start(this) = self {
            let this = this.clone();
            *self = Self::Parts(None);
            let multipart = method(interp, &this, "is_multipart", &[])?;
            if !truthy(interp, &multipart)? {
                return Ok(None);
            }
            let payload = method(interp, &this, "get_payload", &[])?;
            *self = Self::Parts(Some(PyIter::new(interp, &payload)?));
        }
        match self {
            Self::Parts(sub) => drive(interp, sub),
            Self::Start(_) => Ok(None),
        }
    }

    fn delegate(&mut self) -> Option<&mut Option<PyIter>> {
        match self {
            Self::Parts(sub) => Some(sub),
            Self::Start(_) => None,
        }
    }
}

pub(super) fn iter_parts(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&ITER_PARTS, args)?.req(0);
    Ok(generator(IterParts::Start(this)))
}

/// The content manager of `get_content` / `set_content`.
fn content_manager(interp: &mut Interpreter, this: &Value, given: Value) -> Result<Value> {
    if !given.is_none() {
        return Ok(given);
    }
    let policy = attr(interp, this, "policy")?;
    attr(interp, &policy, "content_manager")
}

pub(super) fn get_content(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&GET_CONTENT, args)?;
    let this = b.req(0);
    let manager = b.or_none(1);
    let manager = content_manager(interp, &this, manager)?;
    let callee = attr(interp, &manager, "get_content")?;
    let mut pos = vec![this];
    pos.append(&mut b.var_pos);
    call_expanded(interp, callee, &pos, &b.var_kw)
}

pub(super) fn set_content(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SET_CONTENT, args)?;
    let this = b.req(0);
    let manager = b.or_none(1);
    let manager = content_manager(interp, &this, manager)?;
    let callee = attr(interp, &manager, "set_content")?;
    let mut pos = vec![this];
    pos.append(&mut b.var_pos);
    call_expanded(interp, callee, &pos, &b.var_kw)?;
    Ok(Value::none())
}

/// `name.lower().startswith('content-')`.
fn is_content_header(interp: &mut Interpreter, name: &Value) -> Result<bool> {
    if let Some(text) = name.as_str() {
        return Ok(super::support::lower(text).starts_with("content-"));
    }
    let lowered = method(interp, name, "lower", &[])?;
    let starts = method(interp, &lowered, "startswith", &[s("content-")])?;
    truthy(interp, &starts)
}

pub(super) fn make_multipart(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&MAKE_MULTIPART, args)?;
    let this = b.req(0);
    let subtype = b.req(1);
    let mut disallowed = b.req(2);
    let boundary = b.req(3);
    let maintype = method(interp, &this, "get_content_maintype", &[])?;
    if eq(interp, &maintype, &s("multipart"))? {
        let existing_subtype = method(interp, &this, "get_content_subtype", &[])?;
        disallowed = interp.eval_binary(disallowed, BinaryOp::Add, tuple(vec![subtype.clone()]))?;
        if contains(interp, &disallowed, &existing_subtype)? {
            let message = method(
                interp,
                &s("Cannot convert {} to {}"),
                "format",
                &[existing_subtype, subtype],
            )?;
            return Err(raise_builtin(interp, "ValueError", &[message]));
        }
    }
    let mut keep_headers = Vec::new();
    let mut part_headers = Vec::new();
    let headers = attr(interp, &this, "_headers")?;
    for item in items_of(interp, &headers)? {
        let (name, value) = pair(interp, &item)?;
        if is_content_header(interp, &name)? {
            part_headers.push(tuple(vec![name, value]));
        } else {
            keep_headers.push(tuple(vec![name, value]));
        }
    }
    if !part_headers.is_empty() {
        // There is existing content, move it to the first subpart.
        let class = crate::interpreter::value_class(&this);
        let policy = attr(interp, &this, "policy")?;
        let part = call_kw(interp, class, &[], &[("policy", policy)])?;
        set_attr(interp, &part, "_headers", Value::list(part_headers))?;
        let payload = attr(interp, &this, "_payload")?;
        set_attr(interp, &part, "_payload", payload)?;
        set_attr(interp, &this, "_payload", Value::list(vec![part]))?;
    } else {
        set_attr(interp, &this, "_payload", Value::list(Vec::new()))?;
    }
    set_attr(interp, &this, "_headers", Value::list(keep_headers))?;
    let ctype = super::support::concat(interp, &s("multipart/"), &subtype)?;
    setitem(interp, &this, &s("Content-Type"), ctype)?;
    if !boundary.is_none() {
        method(interp, &this, "set_param", &[s("boundary"), boundary])?;
    }
    Ok(Value::none())
}

/// `self._make_multipart(subtype, disallowed, boundary)`.
fn make_as(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
    subtype: &str,
    disallowed: &[&str],
) -> Result<Value> {
    let mut b = bind(sig, args)?;
    let this = b.req(0);
    let boundary = b.or_none(1);
    let disallowed = tuple(disallowed.iter().map(|name| s(name)).collect());
    method(
        interp,
        &this,
        "_make_multipart",
        &[s(subtype), disallowed, boundary],
    )?;
    Ok(Value::none())
}

pub(super) fn make_related(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    make_as(
        interp,
        &MAKE_RELATED,
        args,
        "related",
        &["alternative", "mixed"],
    )
}

pub(super) fn make_alternative(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    make_as(interp, &MAKE_ALTERNATIVE, args, "alternative", &["mixed"])
}

pub(super) fn make_mixed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    make_as(interp, &MAKE_MIXED, args, "mixed", &[])
}

pub(super) fn add_multipart(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&ADD_MULTIPART, args)?;
    let this = b.req(0);
    let subtype = b.req(1);
    let disp = b.or_none(2);
    let maintype = method(interp, &this, "get_content_maintype", &[])?;
    let convert = if !eq(interp, &maintype, &s("multipart"))? {
        true
    } else {
        let current = method(interp, &this, "get_content_subtype", &[])?;
        !eq(interp, &current, &subtype)?
    };
    if convert {
        let name = super::support::concat(interp, &s("make_"), &subtype)?;
        let getattr = crate::builtin_modules::email_parseaddr::support::module_attr(
            interp, "builtins", "getattr",
        )?;
        let maker = call(interp, getattr, &[this.clone(), name])?;
        call(interp, maker, &[])?;
    }
    let class = crate::interpreter::value_class(&this);
    let policy = attr(interp, &this, "policy")?;
    let part = call_kw(interp, class, &[], &[("policy", policy)])?;
    let set_content = attr(interp, &part, "set_content")?;
    call_expanded(interp, set_content, &b.var_pos, &b.var_kw)?;
    if truthy(interp, &disp)? && !contains(interp, &part, &s("content-disposition"))? {
        setitem(interp, &part, &s("Content-Disposition"), disp)?;
    }
    method(interp, &this, "attach", &[part])?;
    Ok(Value::none())
}

/// `self._add_multipart(subtype, *args, [_disp=disp,] **kw)`.
fn add_as(
    interp: &mut Interpreter,
    sig: &Sig,
    args: &[ExpandedCallArg],
    subtype: &str,
    disp: Option<&str>,
) -> Result<Value> {
    let mut b = bind(sig, args)?;
    let this = b.req(0);
    let callee = attr(interp, &this, "_add_multipart")?;
    let mut pos = vec![s(subtype)];
    pos.append(&mut b.var_pos);
    let mut kw = Vec::with_capacity(b.var_kw.len() + 1);
    if let Some(disp) = disp {
        kw.push(("_disp".to_string(), s(disp)));
    }
    for (name, value) in std::mem::take(&mut b.var_kw) {
        if disp.is_some() && name == "_disp" {
            return Err(super::support::type_error(
                "email.message.MIMEPart._add_multipart() got multiple values for keyword argument '_disp'",
            ));
        }
        kw.push((name, value));
    }
    call_expanded(interp, callee, &pos, &kw)?;
    Ok(Value::none())
}

pub(super) fn add_related(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    add_as(interp, &ADD_RELATED, args, "related", Some("inline"))
}

pub(super) fn add_alternative(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    add_as(interp, &ADD_ALTERNATIVE, args, "alternative", None)
}

pub(super) fn add_attachment(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    add_as(interp, &ADD_ATTACHMENT, args, "mixed", Some("attachment"))
}

pub(super) fn clear(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&CLEAR, args)?.req(0);
    set_attr(interp, &this, "_headers", Value::list(Vec::new()))?;
    set_attr(interp, &this, "_payload", Value::none())?;
    Ok(Value::none())
}

pub(super) fn clear_content(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&CLEAR_CONTENT, args)?.req(0);
    let headers = attr(interp, &this, "_headers")?;
    let mut kept = Vec::new();
    for item in items_of(interp, &headers)? {
        let (name, value) = pair(interp, &item)?;
        if !is_content_header(interp, &name)? {
            kept.push(tuple(vec![name, value]));
        }
    }
    set_attr(interp, &this, "_headers", Value::list(kept))?;
    set_attr(interp, &this, "_payload", Value::none())?;
    Ok(Value::none())
}

pub(super) fn email_set_content(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&EM_SET_CONTENT, args)?;
    let this = b.req(0);
    let class = generation()?.email_message.clone();
    let parent = super_attr(interp, &class, "EmailMessage", &this, "set_content")?;
    call_expanded(interp, parent, &b.var_pos, &b.var_kw)?;
    if !contains(interp, &this, &s("MIME-Version"))? {
        setitem(interp, &this, &s("MIME-Version"), s("1.0"))?;
    }
    Ok(Value::none())
}
