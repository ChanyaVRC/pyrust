//! Native `Element`, `QName`, `ElementTree`, and tree iterators for
//! `xml.etree.ElementTree`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use super::{
    bind, call, call_kw, call_method, class_of, comment_fn, element_class, element_tree_class,
    ensure_dict_subclass, is_element_instance, is_qname_instance, is_str_instance,
    make_slice_indices, next_item, pi_fn, py_eq, render_repr, required, str_text, truthy,
    type_error, type_name, value_str, warn_category,
};
use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::{
    has_native_state, set_native_state, with_native_state, with_native_state_mut,
};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, ProviderIterator, builtin_data_backing, is_stop_iteration_error,
    make_iterator,
};
use crate::value::{InstanceAttrs, PyClass, PyDict, PyInstance, Value, ValueKind};

/// Native storage for an `Element` instance (`tag`, `attrib`, `text`, `tail`,
/// and child list).
///
/// Storing children in an `Rc<RefCell<Vec<Value>>>` lets sequence iterators
/// and `Element.iter()`/`itertext()` observe live mutations without holding
/// any borrow across Python callbacks.
pub(super) struct ElementState {
    pub(super) children: Rc<RefCell<Vec<Value>>>,
    pub(super) tag: Value,
    pub(super) attrib: Value,
    pub(super) text: Value,
    pub(super) tail: Value,
}

impl ElementState {
    pub(super) fn new() -> Self {
        Self {
            children: Rc::new(RefCell::new(Vec::new())),
            tag: Value::none(),
            attrib: Value::dict(PyDict::default()),
            text: Value::none(),
            tail: Value::none(),
        }
    }
}

pub(super) fn element_get_field(inst: &Value, name: &str) -> Result<Value> {
    if !has_native_state::<ElementState>(inst) {
        set_native_state(inst, ElementState::new())?;
    }
    with_native_state(
        inst,
        "xml.etree.ElementTree.Element",
        |st: &ElementState| match name {
            "tag" => Ok(st.tag.clone()),
            "attrib" => Ok(st.attrib.clone()),
            "text" => Ok(st.text.clone()),
            "tail" => Ok(st.tail.clone()),
            _ => Err(pyrust_core::py_err!(
                "AttributeError",
                "'xml.etree.ElementTree.Element' object has no attribute '{name}'"
            )),
        },
    )
}

pub(super) fn element_set_or_del_field(
    inst: &Value,
    name: &str,
    value: Option<Value>,
) -> Result<()> {
    let Some(value) = value else {
        return Err(pyrust_core::py_err!(
            "AttributeError",
            "can't delete element attribute"
        ));
    };
    if name == "attrib" {
        ensure_dict_subclass(&value, "attrib")?;
    }
    if !has_native_state::<ElementState>(inst) {
        set_native_state(inst, ElementState::new())?;
    }
    with_native_state_mut(
        inst,
        "xml.etree.ElementTree.Element",
        |st: &mut ElementState| {
            match name {
                "tag" => st.tag = value,
                "attrib" => st.attrib = value,
                "text" => st.text = value,
                "tail" => st.tail = value,
                _ => {
                    return Err(pyrust_core::py_err!(
                        "AttributeError",
                        "'xml.etree.ElementTree.Element' object has no attribute '{name}'"
                    ));
                }
            }
            Ok(())
        },
    )
}

pub(super) fn get_tag(inst: &Value) -> Result<Value> {
    element_get_field(inst, "tag")
}
pub(super) fn set_tag(inst: &Value, val: Option<Value>) -> Result<()> {
    element_set_or_del_field(inst, "tag", val)
}
pub(super) fn get_attrib(inst: &Value) -> Result<Value> {
    element_get_field(inst, "attrib")
}
pub(super) fn set_attrib(inst: &Value, val: Option<Value>) -> Result<()> {
    element_set_or_del_field(inst, "attrib", val)
}
pub(super) fn get_text(inst: &Value) -> Result<Value> {
    element_get_field(inst, "text")
}
pub(super) fn set_text(inst: &Value, val: Option<Value>) -> Result<()> {
    element_set_or_del_field(inst, "text", val)
}
pub(super) fn get_tail(inst: &Value) -> Result<Value> {
    element_get_field(inst, "tail")
}
pub(super) fn set_tail(inst: &Value, val: Option<Value>) -> Result<()> {
    element_set_or_del_field(inst, "tail", val)
}

/// Ensure `inst` has an `ElementState` attached (needed e.g. after `Element.__new__`
/// during unpickling) and return a clone of its child-list handle.
pub(super) fn element_children(inst: &Value) -> Result<Rc<RefCell<Vec<Value>>>> {
    if !has_native_state::<ElementState>(inst) {
        set_native_state(inst, ElementState::new())?;
    }
    with_native_state(inst, "Element", |st: &ElementState| {
        Ok(Rc::clone(&st.children))
    })
}

/// Read an `Element`'s children if it is a native `Element` instance; otherwise
/// collect via Python iteration (for duck-typed elements).
pub(super) fn children_snapshot(interp: &mut Interpreter, elem: &Value) -> Result<Vec<Value>> {
    if has_native_state::<ElementState>(elem) {
        let rc = element_children(elem)?;
        let out = rc.borrow().clone();
        return Ok(out);
    }
    interp.collect_iterable(elem)
}

pub(super) fn assert_is_element(value: &Value) -> Result<()> {
    if !is_element_instance(value) {
        return Err(type_error(format!(
            "expected an Element, not {}",
            type_name(value)
        )));
    }
    Ok(())
}

/// Construct a native `Element` instance directly (fast path for `TreeBuilder`,
/// `Comment`, `ProcessingInstruction`, etc.).
pub(super) fn make_native_element(
    interp: &mut Interpreter,
    tag: Value,
    attrib: Value,
) -> Result<Value> {
    let cls = element_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, ElementState::new())?;
    interp.assign_attr(inst.clone(), "tag", tag)?;
    interp.assign_attr(inst.clone(), "attrib", attrib)?;
    interp.assign_attr(inst.clone(), "text", Value::none())?;
    interp.assign_attr(inst.clone(), "tail", Value::none())?;
    Ok(inst)
}

/// Copy `attrib` (must be a `dict` or subclass) and merge `extra` kwargs.
pub(super) fn build_attrib_dict(
    interp: &mut Interpreter,
    attrib: Option<Value>,
    extra: &[(String, Value)],
) -> Result<Value> {
    let out = Value::dict(PyDict::default());
    if let Some(a) = attrib {
        ensure_dict_subclass(&a, "attrib")?;
        let items = call_method(interp, &a, "items", &[])?;
        for pair in interp.collect_iterable(&items)? {
            let kv = interp.collect_iterable(&pair)?;
            if kv.len() == 2 {
                interp.dict_set_value(&out, kv[0].clone(), kv[1].clone())?;
            }
        }
    }
    for (k, v) in extra {
        interp.dict_set_value(&out, Value::string(k), v.clone())?;
    }
    Ok(out)
}

/// `checkpath()` from CPython's `_elementtree.c`: returns `true` when `tag`
/// might be an ElementPath expression rather than a plain tag name.
pub(super) fn checkpath(tag: &Value) -> bool {
    if let Some(s) = str_text(tag) {
        return checkpath_bytes(s.as_bytes());
    }
    if let ValueKind::Bytes(b) = tag.kind() {
        return checkpath_bytes(b.as_slice());
    }
    if let Some(backing) = builtin_data_backing(tag)
        && let ValueKind::Bytes(b) = backing.kind()
    {
        return checkpath_bytes(b.as_slice());
    }
    true
}

fn checkpath_bytes(bytes: &[u8]) -> bool {
    if bytes.len() >= 3
        && bytes[0] == b'{'
        && (bytes[1] == b'}' || (bytes[1] == b'*' && bytes[2] == b'}'))
    {
        return true;
    }
    let mut start = 0usize;
    while start <= bytes.len() {
        let rest = &bytes[start..];
        let end_rel = rest.iter().position(|&b| b == b'{');
        let seg = match end_rel {
            Some(pos) => &rest[..pos],
            None => rest,
        };
        if seg
            .iter()
            .any(|&b| matches!(b, b'/' | b'*' | b'[' | b'@' | b'.'))
        {
            return true;
        }
        let Some(pos) = end_rel else {
            return false;
        };
        let after_open = start + pos + 1;
        let Some(close_rel) = bytes[after_open..].iter().position(|&b| b == b'}') else {
            return false;
        };
        start = after_open + close_rel + 1;
    }
    false
}

type TagAttribExtra = (Value, Value, Option<Value>, Vec<(String, Value)>);

/// Bind `(self, tag, attrib={}, **extra)` for `Element.__init__` and
/// `(parent, tag, attrib={}, **extra)` for `SubElement`.
pub(super) fn parse_tag_attrib_extra(
    qualname: &str,
    first_name: &str,
    args: &[ExpandedCallArg],
) -> Result<TagAttribExtra> {
    let mut first: Option<Value> = None;
    let mut tag: Option<Value> = None;
    let mut attrib: Option<Value> = None;
    let mut extra: Vec<(String, Value)> = Vec::new();
    let mut pos_count = 0usize;

    for arg in args {
        if let Some(name) = &arg.name {
            if name == first_name {
                if first.is_some() {
                    return Err(type_error(format!(
                        "{qualname}() got multiple values for argument '{first_name}'"
                    )));
                }
                first = Some(arg.value.clone());
            } else if name == "tag" {
                if tag.is_some() {
                    return Err(type_error(format!(
                        "{qualname}() got multiple values for argument 'tag'"
                    )));
                }
                tag = Some(arg.value.clone());
            } else if name == "attrib" {
                if attrib.is_some() {
                    return Err(type_error(format!(
                        "{qualname}() got multiple values for argument 'attrib'"
                    )));
                }
                attrib = Some(arg.value.clone());
            } else {
                extra.push((name.clone(), arg.value.clone()));
            }
        } else {
            match pos_count {
                0 => first = Some(arg.value.clone()),
                1 => tag = Some(arg.value.clone()),
                2 => attrib = Some(arg.value.clone()),
                _ => {}
            }
            pos_count += 1;
        }
    }

    if pos_count > 3 {
        return Err(type_error(format!(
            "{qualname}() takes from 2 to 3 positional arguments but {pos_count} were given"
        )));
    }
    let Some(first_val) = first else {
        return Err(type_error(format!(
            "{qualname}() missing 1 required positional argument: '{first_name}'"
        )));
    };
    let Some(tag_val) = tag else {
        return Err(type_error(format!(
            "{qualname}() missing 1 required positional argument: 'tag'"
        )));
    };
    Ok((first_val, tag_val, attrib, extra))
}

// ── Element methods ──────────────────────────────────────────────────────────

pub(super) fn element_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(first) = args.first() else {
        return Err(type_error("Element.__new__(): not enough arguments"));
    };
    let ValueKind::PyClass(cls) = first.value.kind() else {
        return Err(type_error(format!(
            "Element.__new__(X): X is not a type object ({})",
            type_name(&first.value)
        )));
    };
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, ElementState::new())?;
    Ok(inst)
}

pub(super) fn element_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (this, tag, attrib, extra) = parse_tag_attrib_extra("Element.__init__", "self", args)?;
    let attrib_dict = build_attrib_dict(interp, attrib, &extra)?;
    let children = element_children(&this)?;
    children.borrow_mut().clear();
    interp.assign_attr(this.clone(), "tag", tag)?;
    interp.assign_attr(this.clone(), "attrib", attrib_dict)?;
    interp.assign_attr(this.clone(), "text", Value::none())?;
    interp.assign_attr(this, "tail", Value::none())?;
    Ok(Value::none())
}

pub(super) fn element_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.__repr__", ["self"], 0, args)?;
    let this = required(this);
    let cls_name = class_of(&this)
        .map(|c| c.borrow().name.clone())
        .unwrap_or_else(|| "Element".to_string());
    let tag = interp.get_attr(&this, "tag")?;
    let tag_repr = render_repr(interp, &tag)?;
    let addr = this.value_id().unwrap_or(0);
    Ok(Value::string(format!(
        "<{cls_name} {tag_repr} at {addr:#x}>"
    )))
}

pub(super) fn element_makeelement(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, tag, attrib] = bind("Element.makeelement", ["self", "tag", "attrib"], 0, args)?;
    let this = required(this);
    let cls = interp.get_attr(&this, "__class__")?;
    call(interp, cls, &[required(tag), required(attrib)])
}

pub(super) fn element_copy(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.__copy__", ["self"], 0, args)?;
    let this = required(this);
    let tag = interp.get_attr(&this, "tag")?;
    let attrib = interp.get_attr(&this, "attrib")?;
    let text = interp.get_attr(&this, "text")?;
    let tail = interp.get_attr(&this, "tail")?;
    let elem = call_method(
        interp,
        &this,
        "makeelement",
        &[tag, Value::dict(PyDict::default())],
    )?;
    interp.assign_attr(elem.clone(), "attrib", attrib)?;
    interp.assign_attr(elem.clone(), "text", text)?;
    interp.assign_attr(elem.clone(), "tail", tail)?;
    let children = element_children(&this)?.borrow().clone();
    if has_native_state::<ElementState>(&elem) {
        *element_children(&elem)?.borrow_mut() = children;
    } else {
        let slice_all = crate::interpreter::make_slice_value(None, None, None);
        call_method(
            interp,
            &elem,
            "__setitem__",
            &[slice_all, Value::list(children)],
        )?;
    }
    Ok(elem)
}

pub(super) fn element_deepcopy(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, memo] = bind("Element.__deepcopy__", ["self", "memo"], 0, args)?;
    let this = required(this);
    let memo = required(memo);
    let copy_mod = interp.load_module("copy")?;
    let deepcopy_fn = interp.get_attr(&copy_mod, "deepcopy")?;

    let tag = interp.get_attr(&this, "tag")?;
    let attrib = interp.get_attr(&this, "attrib")?;
    let attrib_copy = call(interp, deepcopy_fn.clone(), &[attrib, memo.clone()])?;
    let elem = call_method(interp, &this, "makeelement", &[tag, attrib_copy])?;

    // memo[id(self)] = elem
    let self_id = Value::int(this.value_id().unwrap_or(0));
    call_method(interp, &memo, "__setitem__", &[self_id, elem.clone()])?;

    let text = interp.get_attr(&this, "text")?;
    let tail = interp.get_attr(&this, "tail")?;
    let text_copy = call(interp, deepcopy_fn.clone(), &[text, memo.clone()])?;
    let tail_copy = call(interp, deepcopy_fn.clone(), &[tail, memo.clone()])?;
    interp.assign_attr(elem.clone(), "text", text_copy)?;
    interp.assign_attr(elem.clone(), "tail", tail_copy)?;

    let children = element_children(&this)?.borrow().clone();
    let mut new_children = Vec::with_capacity(children.len());
    for c in children {
        new_children.push(call(interp, deepcopy_fn.clone(), &[c, memo.clone()])?);
    }
    if has_native_state::<ElementState>(&elem) {
        *element_children(&elem)?.borrow_mut() = new_children;
    } else {
        let slice_all = crate::interpreter::make_slice_value(None, None, None);
        call_method(
            interp,
            &elem,
            "__setitem__",
            &[slice_all, Value::list(new_children)],
        )?;
    }
    Ok(elem)
}

pub(super) fn element_getstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this] = bind("Element.__getstate__", ["self"], 0, args)?;
    let this = required(this);
    let tag = interp.get_attr(&this, "tag")?;
    let attrib = interp.get_attr(&this, "attrib")?;
    let text = interp.get_attr(&this, "text")?;
    let tail = interp.get_attr(&this, "tail")?;
    let children = element_children(&this)?.borrow().clone();
    let state = Value::dict(PyDict::default());
    interp.dict_set_value(&state, Value::string("tag"), tag)?;
    interp.dict_set_value(&state, Value::string("_children"), Value::list(children))?;
    interp.dict_set_value(&state, Value::string("attrib"), attrib)?;
    interp.dict_set_value(&state, Value::string("text"), text)?;
    interp.dict_set_value(&state, Value::string("tail"), tail)?;
    Ok(state)
}

pub(super) fn element_setstate(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, state] = bind("Element.__setstate__", ["self", "state"], 0, args)?;
    let this = required(this);
    let state = required(state);
    let children_rc = element_children(&this)?;
    if state.is_dict() {
        let get_or_none = |interp: &mut Interpreter, key: &str| -> Result<Value> {
            Ok(interp
                .dict_lookup_value(&state, &Value::string(key))?
                .map_or_else(Value::none, |(_, v)| v))
        };
        let tag = get_or_none(interp, "tag")?;
        let attrib_val = get_or_none(interp, "attrib")?;
        let attrib = if attrib_val.is_none() {
            Value::dict(PyDict::default())
        } else {
            attrib_val
        };
        let kids_val = get_or_none(interp, "_children")?;
        let kids = if kids_val.is_none() {
            Vec::new()
        } else {
            interp.collect_iterable(&kids_val)?
        };
        let text = get_or_none(interp, "text")?;
        let tail = get_or_none(interp, "tail")?;
        interp.assign_attr(this.clone(), "tag", tag)?;
        interp.assign_attr(this.clone(), "attrib", attrib)?;
        *children_rc.borrow_mut() = kids;
        interp.assign_attr(this.clone(), "text", text)?;
        interp.assign_attr(this, "tail", tail)?;
    } else {
        let parts = interp.collect_iterable(&state)?;
        if parts.len() != 5 {
            return Err(PyError::named(
                "ValueError",
                "invalid state for Element.__setstate__",
            ));
        }
        let attrib = if parts[1].is_none() {
            Value::dict(PyDict::default())
        } else {
            parts[1].clone()
        };
        let kids = if parts[2].is_none() {
            Vec::new()
        } else {
            interp.collect_iterable(&parts[2])?
        };
        interp.assign_attr(this.clone(), "tag", parts[0].clone())?;
        interp.assign_attr(this.clone(), "attrib", attrib)?;
        *children_rc.borrow_mut() = kids;
        interp.assign_attr(this.clone(), "text", parts[3].clone())?;
        interp.assign_attr(this, "tail", parts[4].clone())?;
    }
    Ok(Value::none())
}

pub(super) fn element_len(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.__len__", ["self"], 0, args)?;
    let children = element_children(&required(this))?;
    let len = children.borrow().len();
    Ok(Value::int(len as i64))
}

pub(super) fn element_bool(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.__bool__", ["self"], 0, args)?;
    let this = required(this);
    warn_category(
        interp,
        "Testing an element's truth value will raise an exception in future versions.  \
         Use specific 'len(elem)' or 'elem is not None' test instead.",
        "DeprecationWarning",
        2,
    )?;
    let children = element_children(&this)?;
    let nonempty = !children.borrow().is_empty();
    Ok(Value::bool_(nonempty))
}

fn resolve_index(interp: &mut Interpreter, key: &Value, len: usize) -> Result<usize> {
    let idx_val = match key.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            let idx = interp.try_value_to_index(key)?.ok_or_else(|| {
                type_error(format!(
                    "Element indices must be integers or slices, not {}",
                    type_name(key)
                ))
            })?;
            idx.as_int().ok_or_else(|| {
                PyError::named("IndexError", "cannot fit 'int' into an index-sized integer")
            })?
        }
    };
    let len_i = len as i64;
    let resolved = if idx_val < 0 {
        idx_val + len_i
    } else {
        idx_val
    };
    if resolved < 0 || resolved >= len_i {
        return Err(PyError::named("IndexError", "child index out of range"));
    }
    Ok(resolved as usize)
}

pub(super) fn element_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, index] = bind("Element.__getitem__", ["self", "index"], 0, args)?;
    let children = element_children(&required(this))?;
    let key = required(index);
    let len = children.borrow().len();
    if let Some((start, _stop, step, count)) = make_slice_indices(interp, &key, len)? {
        let borrow = children.borrow();
        let mut out = Vec::with_capacity(count);
        let mut cur = start;
        for _ in 0..count {
            out.push(borrow[cur as usize].clone());
            cur += step;
        }
        return Ok(Value::list(out));
    }
    let idx = resolve_index(interp, &key, len)?;
    let item = children.borrow()[idx].clone();
    Ok(item)
}

pub(super) fn element_setitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, index, element] =
        bind("Element.__setitem__", ["self", "index", "element"], 0, args)?;
    let children = element_children(&required(this))?;
    let key = required(index);
    let val = required(element);
    let len = children.borrow().len();
    if let Some((start, stop, step, count)) = make_slice_indices(interp, &key, len)? {
        let elements = interp.collect_iterable(&val)?;
        for elt in &elements {
            assert_is_element(elt)?;
        }
        let mut borrow = children.borrow_mut();
        if step == 1 {
            let s = start.clamp(0, borrow.len() as i64) as usize;
            let e = stop.clamp(s as i64, borrow.len() as i64) as usize;
            borrow.splice(s..e, elements);
        } else {
            if elements.len() != count {
                return Err(PyError::named(
                    "ValueError",
                    format!(
                        "attempt to assign sequence of size {} to extended slice of size {count}",
                        elements.len()
                    ),
                ));
            }
            let mut cur = start;
            for elt in elements {
                borrow[cur as usize] = elt;
                cur += step;
            }
        }
        return Ok(Value::none());
    }
    assert_is_element(&val)?;
    let idx = resolve_index(interp, &key, len)?;
    children.borrow_mut()[idx] = val;
    Ok(Value::none())
}

pub(super) fn element_delitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, index] = bind("Element.__delitem__", ["self", "index"], 0, args)?;
    let children = element_children(&required(this))?;
    let key = required(index);
    let len = children.borrow().len();
    if let Some((start, stop, step, count)) = make_slice_indices(interp, &key, len)? {
        let mut borrow = children.borrow_mut();
        if step == 1 {
            let s = start.clamp(0, borrow.len() as i64) as usize;
            let e = stop.clamp(s as i64, borrow.len() as i64) as usize;
            borrow.drain(s..e);
        } else if count > 0 {
            let mut indices = Vec::with_capacity(count);
            let mut cur = start;
            for _ in 0..count {
                indices.push(cur as usize);
                cur += step;
            }
            indices.sort_unstable_by(|a, b| b.cmp(a));
            for i in indices {
                borrow.remove(i);
            }
        }
        return Ok(Value::none());
    }
    let idx = resolve_index(interp, &key, len)?;
    children.borrow_mut().remove(idx);
    Ok(Value::none())
}

/// Live child iterator over `Element` (observes mutations during iteration).
struct ChildIter {
    children: Rc<RefCell<Vec<Value>>>,
    idx: usize,
}

pub(super) fn element_iter_children(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.__iter__", ["self"], 0, args)?;
    let children = element_children(&required(this))?;
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(ChildIter { children, idx: 0 }),
        advance_child_iter,
        "iterator",
        "iterator",
        None,
    ))))
}

fn advance_child_iter(
    _interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut borrowed = state_rc.borrow_mut();
    let Some(st) = borrowed.downcast_mut::<ChildIter>() else {
        return Ok(None);
    };
    let children = st.children.borrow();
    if st.idx < children.len() {
        let item = children[st.idx].clone();
        st.idx += 1;
        Ok(Some(item))
    } else {
        Ok(None)
    }
}

pub(super) fn element_append(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, subelement] = bind("Element.append", ["self", "subelement"], 0, args)?;
    let sub = required(subelement);
    assert_is_element(&sub)?;
    let children = element_children(&required(this))?;
    children.borrow_mut().push(sub);
    Ok(Value::none())
}

pub(super) fn element_extend(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, elements] = bind("Element.extend", ["self", "elements"], 0, args)?;
    let this = required(this);
    let elems_val = required(elements);
    let children = element_children(&this)?;
    let items = if this.is_identical_to(&elems_val) {
        children.borrow().clone()
    } else {
        interp.collect_iterable(&elems_val)?
    };
    for elt in &items {
        assert_is_element(elt)?;
    }
    children.borrow_mut().extend(items);
    Ok(Value::none())
}

pub(super) fn element_insert(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, index, subelement] =
        bind("Element.insert", ["self", "index", "subelement"], 0, args)?;
    let sub = required(subelement);
    assert_is_element(&sub)?;
    let idx_val = required(index);
    let raw_idx = match idx_val.kind() {
        ValueKind::Int(n) => n,
        ValueKind::Bool(b) => i64::from(b),
        _ => {
            let idx = interp.try_value_to_index(&idx_val)?.ok_or_else(|| {
                type_error(format!(
                    "'{}' object cannot be interpreted as an integer",
                    type_name(&idx_val)
                ))
            })?;
            idx.as_int().unwrap_or(i64::MAX)
        }
    };
    let children = element_children(&required(this))?;
    let mut borrow = children.borrow_mut();
    let len = borrow.len() as i64;
    let pos = if raw_idx < 0 {
        (raw_idx + len).max(0) as usize
    } else {
        raw_idx.min(len) as usize
    };
    borrow.insert(pos, sub);
    Ok(Value::none())
}

pub(super) fn element_remove(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, subelement] = bind("Element.remove", ["self", "subelement"], 0, args)?;
    let sub = required(subelement);
    let children = element_children(&required(this))?;
    let snap = children.borrow().clone();
    let mut found = None;
    for (idx, child) in snap.iter().enumerate() {
        if child.is_identical_to(&sub) || py_eq(interp, child, &sub)? {
            found = Some(idx);
            break;
        }
    }
    let Some(idx) = found else {
        return Err(PyError::named(
            "ValueError",
            "list.remove(x): x not in list",
        ));
    };
    let mut borrow = children.borrow_mut();
    if idx < borrow.len() {
        borrow.remove(idx);
    }
    Ok(Value::none())
}

pub(super) fn element_clear(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.clear", ["self"], 0, args)?;
    let this = required(this);
    let attrib = interp.get_attr(&this, "attrib")?;
    call_method(interp, &attrib, "clear", &[])?;
    element_children(&this)?.borrow_mut().clear();
    interp.assign_attr(this.clone(), "text", Value::none())?;
    interp.assign_attr(this, "tail", Value::none())?;
    Ok(Value::none())
}

pub(super) fn element_get(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, key, default] = bind("Element.get", ["self", "key", "default"], 1, args)?;
    let this = required(this);
    let key = required(key);
    let default = default.unwrap_or_else(Value::none);
    let attrib = interp.get_attr(&this, "attrib")?;
    if attrib.is_dict() {
        return Ok(interp
            .dict_lookup_value(&attrib, &key)?
            .map_or(default, |(_, v)| v));
    }
    call_method(interp, &attrib, "get", &[key, default])
}

pub(super) fn element_set(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, key, value] = bind("Element.set", ["self", "key", "value"], 0, args)?;
    let this = required(this);
    let attrib = interp.get_attr(&this, "attrib")?;
    let key = required(key);
    let value = required(value);
    if attrib.is_dict() {
        interp.dict_set_value(&attrib, key, value)?;
    } else {
        call_method(interp, &attrib, "__setitem__", &[key, value])?;
    }
    Ok(Value::none())
}

pub(super) fn element_keys(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.keys", ["self"], 0, args)?;
    let attrib = interp.get_attr(&required(this), "attrib")?;
    let keys = call_method(interp, &attrib, "keys", &[])?;
    Ok(Value::list(interp.collect_iterable(&keys)?))
}

pub(super) fn element_items(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.items", ["self"], 0, args)?;
    let attrib = interp.get_attr(&required(this), "attrib")?;
    let items = call_method(interp, &attrib, "items", &[])?;
    Ok(Value::list(interp.collect_iterable(&items)?))
}

pub(super) fn element_find(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, path, namespaces] = bind("Element.find", ["self", "path", "namespaces"], 1, args)?;
    let this = required(this);
    let path = required(path);
    let namespaces = namespaces.unwrap_or_else(Value::none);
    if namespaces.is_none() && !checkpath(&path) {
        let kids = children_snapshot(interp, &this)?;
        for child in kids {
            let tag = interp.get_attr(&child, "tag")?;
            if tag.is_identical_to(&path) || py_eq(interp, &tag, &path)? {
                return Ok(child);
            }
        }
        return Ok(Value::none());
    }
    let ep = interp.load_module("xml.etree.ElementPath")?;
    call_method(interp, &ep, "find", &[this, path, namespaces])
}

pub(super) fn element_findtext(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, path, default, namespaces] = bind(
        "Element.findtext",
        ["self", "path", "default", "namespaces"],
        2,
        args,
    )?;
    let this = required(this);
    let path = required(path);
    let default = default.unwrap_or_else(Value::none);
    let namespaces = namespaces.unwrap_or_else(Value::none);
    if namespaces.is_none() && !checkpath(&path) {
        let kids = children_snapshot(interp, &this)?;
        for child in kids {
            let tag = interp.get_attr(&child, "tag")?;
            if tag.is_identical_to(&path) || py_eq(interp, &tag, &path)? {
                let text = interp.get_attr(&child, "text")?;
                return Ok(if text.is_none() {
                    Value::string("")
                } else {
                    text
                });
            }
        }
        return Ok(default);
    }
    let ep = interp.load_module("xml.etree.ElementPath")?;
    call_method(interp, &ep, "findtext", &[this, path, default, namespaces])
}

pub(super) fn element_findall(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, path, namespaces] =
        bind("Element.findall", ["self", "path", "namespaces"], 1, args)?;
    let this = required(this);
    let path = required(path);
    let namespaces = namespaces.unwrap_or_else(Value::none);
    if namespaces.is_none() && !checkpath(&path) {
        let kids = children_snapshot(interp, &this)?;
        let mut out = Vec::new();
        for child in kids {
            let tag = interp.get_attr(&child, "tag")?;
            if tag.is_identical_to(&path) || py_eq(interp, &tag, &path)? {
                out.push(child);
            }
        }
        return Ok(Value::list(out));
    }
    let ep = interp.load_module("xml.etree.ElementPath")?;
    call_method(interp, &ep, "findall", &[this, path, namespaces])
}

pub(super) fn element_iterfind(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, path, namespaces] =
        bind("Element.iterfind", ["self", "path", "namespaces"], 1, args)?;
    let ep = interp.load_module("xml.etree.ElementPath")?;
    call_method(
        interp,
        &ep,
        "iterfind",
        &[
            required(this),
            required(path),
            namespaces.unwrap_or_else(Value::none),
        ],
    )
}

// ── Lazy tree iterators: Element.iter() and Element.itertext() ───────────────

struct TreeIterFrame {
    elem: Value,
    children_iter: Option<Value>,
}

struct TreeIterState {
    tag: Option<Value>,
    stack: Vec<TreeIterFrame>,
    yielded_root: bool,
}

pub(super) fn element_iter(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, tag] = bind("Element.iter", ["self", "tag"], 1, args)?;
    let this = required(this);
    let tag_val = tag.unwrap_or_else(Value::none);
    let filter_tag = if tag_val.is_none() || py_eq(interp, &tag_val, &Value::string("*"))? {
        None
    } else {
        Some(tag_val)
    };
    let state = TreeIterState {
        tag: filter_tag,
        stack: vec![TreeIterFrame {
            elem: this,
            children_iter: None,
        }],
        yielded_root: false,
    };
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(Some(state))),
        advance_tree_iter,
        "_element_iterator",
        "_element_iterator",
        None,
    ))))
}

fn advance_tree_iter(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<TreeIterState>>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(Some(st))) => st,
        Some(Some(None)) => {
            restore_tree_iter(state_rc, None);
            return Ok(None);
        }
        Some(None) => return Err(PyError::named("ValueError", "generator already executing")),
        None => return Ok(None),
    };
    let result = tree_iter_step(interp, &mut st);
    let keep = matches!(result, Ok(Some(_)));
    restore_tree_iter(state_rc, keep.then_some(st));
    result.map_err(|err| interp.pep479_wrap_stop_iteration(err))
}

fn restore_tree_iter(state_rc: &Rc<RefCell<Box<dyn Any>>>, st: Option<TreeIterState>) {
    if let Some(slot) = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<TreeIterState>>>()
    {
        *slot = Some(st);
    }
}

fn tree_iter_step(interp: &mut Interpreter, st: &mut TreeIterState) -> Result<Option<Value>> {
    loop {
        if !st.yielded_root {
            st.yielded_root = true;
            if let Some(frame) = st.stack.first() {
                let matches = match &st.tag {
                    None => true,
                    Some(wanted) => {
                        let t = interp.get_attr(&frame.elem, "tag")?;
                        t.is_identical_to(wanted) || py_eq(interp, &t, wanted)?
                    }
                };
                if matches {
                    return Ok(Some(frame.elem.clone()));
                }
            }
        }

        let Some(top) = st.stack.last_mut() else {
            return Ok(None);
        };
        if top.children_iter.is_none() {
            let iter_val = make_iterator(interp, &top.elem)?;
            top.children_iter = Some(iter_val);
        }
        let iter_val = top.children_iter.clone().unwrap();
        match next_item(interp, &iter_val)? {
            Some(child) => {
                let matches = match &st.tag {
                    None => true,
                    Some(wanted) => {
                        let t = interp.get_attr(&child, "tag")?;
                        t.is_identical_to(wanted) || py_eq(interp, &t, wanted)?
                    }
                };
                st.stack.push(TreeIterFrame {
                    elem: child.clone(),
                    children_iter: None,
                });
                if matches {
                    return Ok(Some(child));
                }
            }
            None => {
                st.stack.pop();
            }
        }
    }
}

enum TextIterPhase {
    BeforeText,
    Children {
        iter: Value,
        pending_tail: Option<Value>,
    },
}

struct TextIterFrame {
    elem: Value,
    phase: TextIterPhase,
}

struct TextIterState {
    stack: Vec<TextIterFrame>,
}

pub(super) fn element_itertext(args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("Element.itertext", ["self"], 0, args)?;
    let state = TextIterState {
        stack: vec![TextIterFrame {
            elem: required(this),
            phase: TextIterPhase::BeforeText,
        }],
    };
    Ok(Value::generator(Box::new(ProviderIterator::new(
        Box::new(Some(Some(state))),
        advance_text_iter,
        "_element_iterator",
        "_element_iterator",
        None,
    ))))
}

fn advance_text_iter(
    interp: &mut Interpreter,
    state_rc: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let taken = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<TextIterState>>>()
        .map(Option::take);
    let mut st = match taken {
        Some(Some(Some(st))) => st,
        Some(Some(None)) => {
            restore_text_iter(state_rc, None);
            return Ok(None);
        }
        Some(None) => return Err(PyError::named("ValueError", "generator already executing")),
        None => return Ok(None),
    };
    let result = text_iter_step(interp, &mut st);
    let keep = matches!(result, Ok(Some(_)));
    restore_text_iter(state_rc, keep.then_some(st));
    result.map_err(|err| interp.pep479_wrap_stop_iteration(err))
}

fn restore_text_iter(state_rc: &Rc<RefCell<Box<dyn Any>>>, st: Option<TextIterState>) {
    if let Some(slot) = state_rc
        .borrow_mut()
        .downcast_mut::<Option<Option<TextIterState>>>()
    {
        *slot = Some(st);
    }
}

fn text_iter_step(interp: &mut Interpreter, st: &mut TextIterState) -> Result<Option<Value>> {
    loop {
        let Some(top) = st.stack.last_mut() else {
            return Ok(None);
        };
        match &mut top.phase {
            TextIterPhase::BeforeText => {
                let elem = top.elem.clone();
                let text = interp.get_attr(&elem, "text")?;
                let iter = make_iterator(interp, &elem)?;
                top.phase = TextIterPhase::Children {
                    iter,
                    pending_tail: None,
                };
                if truthy(interp, &text)? {
                    return Ok(Some(text));
                }
            }
            TextIterPhase::Children { iter, pending_tail } => {
                if let Some(child_for_tail) = pending_tail.take() {
                    let tail = interp.get_attr(&child_for_tail, "tail")?;
                    if truthy(interp, &tail)? {
                        return Ok(Some(tail));
                    }
                }
                let iter_clone = iter.clone();
                match next_item(interp, &iter_clone)? {
                    Some(child) => {
                        *pending_tail = Some(child.clone());
                        st.stack.push(TextIterFrame {
                            elem: child,
                            phase: TextIterPhase::BeforeText,
                        });
                    }
                    None => {
                        st.stack.pop();
                    }
                }
            }
        }
    }
}

// ── Factory functions: SubElement, Comment, ProcessingInstruction ────────────

pub(super) fn subelement_fn(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (parent, tag, attrib, extra) = parse_tag_attrib_extra("SubElement", "parent", args)?;
    assert_is_element(&parent)?;
    let attrib_dict = build_attrib_dict(interp, attrib, &extra)?;
    let elem = call_method(interp, &parent, "makeelement", &[tag, attrib_dict])?;
    call_method(interp, &parent, "append", std::slice::from_ref(&elem))?;
    Ok(elem)
}

pub(super) fn comment_factory(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [text] = bind("Comment", ["text"], 1, args)?;
    let text = text.unwrap_or_else(Value::none);
    let elem = make_native_element(interp, comment_fn()?, Value::dict(PyDict::default()))?;
    interp.assign_attr(elem.clone(), "text", text)?;
    Ok(elem)
}

pub(super) fn pi_factory(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [target, text] = bind("ProcessingInstruction", ["target", "text"], 1, args)?;
    let target = required(target);
    let text = text.unwrap_or_else(Value::none);
    let elem = make_native_element(interp, pi_fn()?, Value::dict(PyDict::default()))?;
    let full = if truthy(interp, &text)? {
        let with_space = interp.eval_binary(target, BinaryOp::Add, Value::string(" "))?;
        interp.eval_binary(with_space, BinaryOp::Add, text)?
    } else {
        target
    };
    interp.assign_attr(elem.clone(), "text", full)?;
    Ok(elem)
}

// ── QName ────────────────────────────────────────────────────────────────────

pub(super) fn qname_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this, text_or_uri, tag] = bind("QName.__init__", ["self", "text_or_uri", "tag"], 1, args)?;
    let this = required(this);
    let mut text = required(text_or_uri);
    let tag = tag.unwrap_or_else(Value::none);
    if truthy(interp, &tag)? {
        let uri_s = value_str(interp, &text)?;
        let tag_s = value_str(interp, &tag)?;
        text = Value::string(format!("{{{uri_s}}}{tag_s}"));
    }
    interp.assign_attr(this, "text", text)?;
    Ok(Value::none())
}

pub(super) fn qname_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("QName.__str__", ["self"], 0, args)?;
    interp.get_attr(&required(this), "text")
}

pub(super) fn qname_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("QName.__repr__", ["self"], 0, args)?;
    let this = required(this);
    let cls_name = class_of(&this)
        .map(|c| c.borrow().name.clone())
        .unwrap_or_else(|| "QName".to_string());
    let text = interp.get_attr(&this, "text")?;
    let text_repr = render_repr(interp, &text)?;
    Ok(Value::string(format!("<{cls_name} {text_repr}>")))
}

pub(super) fn qname_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let [this] = bind("QName.__hash__", ["self"], 0, args)?;
    let text = interp.get_attr(&required(this), "text")?;
    call(interp, Value::builtin_function("hash"), &[text])
}

pub(super) fn qname_cmp(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
    op_name: &str,
    op: BinaryOp,
) -> Result<Value> {
    let [this, other] = bind(op_name, ["self", "other"], 0, args)?;
    let lhs = interp.get_attr(&required(this), "text")?;
    let other = required(other);
    let rhs = if is_qname_instance(&other) {
        interp.get_attr(&other, "text")?
    } else {
        other
    };
    interp.eval_binary(lhs, op, rhs)
}

// ── ElementTree ──────────────────────────────────────────────────────────────

pub(super) fn element_tree_new(args: &[ExpandedCallArg]) -> Result<Value> {
    let Some(first) = args.first() else {
        return Err(type_error("ElementTree.__new__(): not enough arguments"));
    };
    let ValueKind::PyClass(cls) = first.value.kind() else {
        return Err(type_error(format!(
            "ElementTree.__new__(X): X is not a type object ({})",
            type_name(&first.value)
        )));
    };
    Ok(Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    }))))
}

pub(super) fn make_element_tree(interp: &mut Interpreter, root: Value) -> Result<Value> {
    let cls = element_tree_class()?;
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: cls,
        attrs: InstanceAttrs::new(),
    })));
    interp.assign_attr(inst.clone(), "_root", root)?;
    Ok(inst)
}

pub(super) fn element_tree_init(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, element, file] = bind("ElementTree.__init__", ["self", "element", "file"], 2, args)?;
    let this = required(this);
    let element = element.unwrap_or_else(Value::none);
    let file = file.unwrap_or_else(Value::none);
    interp.assign_attr(this.clone(), "_root", element)?;
    if truthy(interp, &file)? {
        call_method(interp, &this, "parse", &[file])?;
    }
    Ok(Value::none())
}

pub(super) fn element_tree_getroot(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this] = bind("ElementTree.getroot", ["self"], 0, args)?;
    interp.get_attr(&required(this), "_root")
}

pub(super) fn element_tree_setroot(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, element] = bind("ElementTree._setroot", ["self", "element"], 0, args)?;
    let this = required(this);
    let element = required(element);
    interp.assign_attr(this, "_root", element)?;
    Ok(Value::none())
}

pub(super) fn element_tree_parse(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, source, parser] = bind("ElementTree.parse", ["self", "source", "parser"], 1, args)?;
    let this = required(this);
    let mut source = required(source);
    let parser_arg = parser.unwrap_or_else(Value::none);

    let has_read = interp.get_attr(&source, "read").is_ok();
    let close_source = !has_read;
    if close_source {
        source = call(
            interp,
            Value::builtin_function("open"),
            &[source, Value::string("rb")],
        )?;
    }

    let result = (|| -> Result<Value> {
        let parser = if parser_arg.is_none() {
            super::parser::make_default_xml_parser(interp)?
        } else {
            parser_arg
        };
        loop {
            let data = call_method(interp, &source, "read", &[Value::int(65536)])?;
            if !truthy(interp, &data)? {
                break;
            }
            call_method(interp, &parser, "feed", &[data])?;
        }
        let root = call_method(interp, &parser, "close", &[])?;
        interp.assign_attr(this, "_root", root.clone())?;
        Ok(root)
    })();

    if close_source {
        let _ = call_method(interp, &source, "close", &[]);
    }
    result
}

pub(super) fn element_tree_iter(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, tag] = bind("ElementTree.iter", ["self", "tag"], 1, args)?;
    let root = interp.get_attr(&required(this), "_root")?;
    call_method(interp, &root, "iter", &[tag.unwrap_or_else(Value::none)])
}

fn rewrite_leading_slash(interp: &mut Interpreter, path: Value) -> Result<Value> {
    let starts_slash = match str_text(&path) {
        Some(s) => s.starts_with('/'),
        None => {
            let s0 = crate::interpreter::make_slice_value(None, Some(Value::int(1)), None);
            let prefix = crate::builtin_modules::operator::getitem_value(interp, path.clone(), s0)?;
            py_eq(interp, &prefix, &Value::string("/"))?
        }
    };
    if starts_slash {
        let new_path = interp.eval_binary(Value::string("."), BinaryOp::Add, path)?;
        let path_repr = render_repr(interp, &new_path)?;
        warn_category(
            interp,
            &format!(
                "This search is broken in 1.3 and earlier, and will be \
                 fixed in a future version.  If you rely on the current \
                 behaviour, change it to {path_repr}"
            ),
            "FutureWarning",
            2,
        )?;
        Ok(new_path)
    } else {
        Ok(path)
    }
}

pub(super) fn element_tree_find(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, path, namespaces] =
        bind("ElementTree.find", ["self", "path", "namespaces"], 1, args)?;
    let root = interp.get_attr(&required(this), "_root")?;
    let path = rewrite_leading_slash(interp, required(path))?;
    call_method(
        interp,
        &root,
        "find",
        &[path, namespaces.unwrap_or_else(Value::none)],
    )
}

pub(super) fn element_tree_findtext(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, path, default, namespaces] = bind(
        "ElementTree.findtext",
        ["self", "path", "default", "namespaces"],
        2,
        args,
    )?;
    let root = interp.get_attr(&required(this), "_root")?;
    let path = rewrite_leading_slash(interp, required(path))?;
    call_method(
        interp,
        &root,
        "findtext",
        &[
            path,
            default.unwrap_or_else(Value::none),
            namespaces.unwrap_or_else(Value::none),
        ],
    )
}

pub(super) fn element_tree_findall(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, path, namespaces] = bind(
        "ElementTree.findall",
        ["self", "path", "namespaces"],
        1,
        args,
    )?;
    let root = interp.get_attr(&required(this), "_root")?;
    let path = rewrite_leading_slash(interp, required(path))?;
    call_method(
        interp,
        &root,
        "findall",
        &[path, namespaces.unwrap_or_else(Value::none)],
    )
}

pub(super) fn element_tree_iterfind(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, path, namespaces] = bind(
        "ElementTree.iterfind",
        ["self", "path", "namespaces"],
        1,
        args,
    )?;
    let root = interp.get_attr(&required(this), "_root")?;
    let path = rewrite_leading_slash(interp, required(path))?;
    call_method(
        interp,
        &root,
        "iterfind",
        &[path, namespaces.unwrap_or_else(Value::none)],
    )
}

pub(super) fn element_tree_write(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    // write(self, file_or_filename, encoding=None, xml_declaration=None,
    //       default_namespace=None, method=None, *, short_empty_elements=True)
    let (this, file_or_filename, encoding, xml_declaration, default_namespace, method, short_empty) =
        super::serialize::parse_write_args(args)?;
    let root = interp.get_attr(&this, "_root")?;
    super::serialize::write_serialized(
        interp,
        &root,
        file_or_filename,
        encoding,
        xml_declaration,
        default_namespace,
        method,
        short_empty,
    )?;
    Ok(Value::none())
}

pub(super) fn element_tree_write_c14n(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let [this, file] = bind("ElementTree.write_c14n", ["self", "file"], 0, args)?;
    let write_fn = interp.get_attr(&required(this), "write")?;
    call_kw(
        interp,
        write_fn,
        &[required(file)],
        &[("method", Value::string("c14n"))],
    )
}

#[allow(dead_code)]
fn _unused_imports_guard(_: (&PyClass, fn(&PyError) -> bool)) {
    let _ = (is_str_instance, is_stop_iteration_error);
}
