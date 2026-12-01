//! Instance payloads, `gil_local!` class generation registry, exception
//! constructors, and Python-protocol helpers for the native `ipaddress` module.

use std::cell::RefCell;
use std::rc::Rc;

use num_bigint::BigInt;

use crate::ast::BinaryOp;
use crate::builtin_modules::macros::native_state::{
    set_native_state, try_with_native_state, with_native_state_mut,
};
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, builtin_data_backing, class_is_subclass_of,
    hash_value_with_interp, instantiate_exception, value_type_name_str,
};
use crate::value::{InstanceAttrs, PyClass, PyInstance, Value, ValueKind};

use super::parse::{v4_netmask_from_prefix, v6_netmask_from_prefix};

pub(super) type ClassRc = Rc<RefCell<PyClass>>;

/// Native payload attached to `IPv4Address`, `IPv6Address`, `IPv4Interface`,
/// `IPv6Interface`, `IPv4Network`, and `IPv6Network` instances.
///
/// `IPv4Interface` / `IPv6Interface` inherit from `IPv4Address` / `IPv6Address`
/// and therefore hold `V4Addr` / `V6Addr` plus their ordinary `__dict__`
/// attributes (`network`, `netmask`, `_prefixlen`), matching CPython 3.12.3.
#[derive(Clone, Debug)]
pub(super) enum IpState {
    V4Addr {
        ip: u32,
    },
    V6Addr {
        ip: u128,
        scope_id: Option<String>,
    },
    V4Net {
        network_ip: u32,
        netmask_ip: u32,
        prefixlen: u8,
    },
    V6Net {
        network_ip: u128,
        scope_id: Option<String>,
        netmask_ip: u128,
        prefixlen: u8,
    },
}

/// Every class created for one import generation of `ipaddress`.
#[derive(Clone)]
pub(super) struct Classes {
    pub(super) address_value_error: ClassRc,
    pub(super) netmask_value_error: ClassRc,
    pub(super) base_address: ClassRc,
    pub(super) base_network: ClassRc,
    pub(super) ipv4_address: ClassRc,
    pub(super) ipv4_interface: ClassRc,
    pub(super) ipv4_network: ClassRc,
    pub(super) ipv6_address: ClassRc,
    pub(super) ipv6_interface: ClassRc,
    pub(super) ipv6_network: ClassRc,
}

// Per-interpreter state (`gil_local!`):
// Every import generation after `del sys.modules["ipaddress"]` appends a fresh
// `Classes` record; lookups for constructing new objects use the newest
// generation, while `isinstance` / exception checks match every generation.
pyrust_core::gil_local! {
    static CLASSES: RefCell<Vec<Classes>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn register(classes: Classes) {
    CLASSES.with(|list| list.borrow_mut().push(classes));
}

pub(super) fn current_classes() -> Result<Classes> {
    CLASSES
        .with(|list| list.borrow().last().cloned())
        .ok_or_else(|| PyError::runtime("ipaddress is not initialised".to_string()))
}

// ── Native payload accessors ─────────────────────────────────────────────────

pub(super) fn get_state(value: &Value) -> Option<IpState> {
    try_with_native_state::<IpState, _>(value, Clone::clone)
}

pub(super) fn set_state(value: &Value, state: IpState) -> Result<()> {
    set_native_state(value, state)
}

pub(super) fn update_v4_ip(value: &Value, ip: u32) -> Result<()> {
    with_native_state_mut::<IpState, _>(value, "IPv4Address", |state| {
        if let IpState::V4Addr { ip: slot } = state {
            *slot = ip;
        }
        Ok(())
    })
}

pub(super) fn update_v6_ip(value: &Value, ip: u128) -> Result<()> {
    with_native_state_mut::<IpState, _>(value, "IPv6Address", |state| {
        if let IpState::V6Addr { ip: slot, .. } = state {
            *slot = ip;
        }
        Ok(())
    })
}

pub(super) fn update_v6_scope_id(value: &Value, scope_id: Option<String>) -> Result<()> {
    with_native_state_mut::<IpState, _>(value, "IPv6Address", |state| {
        if let IpState::V6Addr { scope_id: slot, .. } = state {
            *slot = scope_id;
        }
        Ok(())
    })
}

// ── Class / instance checks ──────────────────────────────────────────────────

fn instance_class(value: &Value) -> Option<ClassRc> {
    match value.kind() {
        ValueKind::PyInstance(inst) => Some(Rc::clone(&inst.borrow().class)),
        _ => None,
    }
}

fn is_instance_of_any(value: &Value, select: fn(&Classes) -> &ClassRc) -> bool {
    let Some(cls) = instance_class(value) else {
        return false;
    };
    CLASSES.with(|list| {
        list.borrow()
            .iter()
            .any(|entry| class_is_subclass_of(&cls, select(entry)))
    })
}

pub(super) fn is_base_address(value: &Value) -> bool {
    is_instance_of_any(value, |c| &c.base_address)
}

pub(super) fn is_base_network(value: &Value) -> bool {
    is_instance_of_any(value, |c| &c.base_network)
}

pub(super) fn is_ipv4_interface(value: &Value) -> bool {
    is_instance_of_any(value, |c| &c.ipv4_interface)
}

pub(super) fn is_ipv6_interface(value: &Value) -> bool {
    is_instance_of_any(value, |c| &c.ipv6_interface)
}

pub(super) fn is_ipv6_network(value: &Value) -> bool {
    is_instance_of_any(value, |c| &c.ipv6_network)
}

pub(super) fn is_exact_v4_net_class(cls: &ClassRc) -> bool {
    CLASSES.with(|list| {
        list.borrow()
            .iter()
            .any(|entry| Rc::ptr_eq(&entry.ipv4_network, cls))
    })
}

pub(super) fn is_exact_v6_net_class(cls: &ClassRc) -> bool {
    CLASSES.with(|list| {
        list.borrow()
            .iter()
            .any(|entry| Rc::ptr_eq(&entry.ipv6_network, cls))
    })
}

pub(super) fn is_exact_v4_addr_class(cls: &ClassRc) -> bool {
    CLASSES.with(|list| {
        list.borrow()
            .iter()
            .any(|entry| Rc::ptr_eq(&entry.ipv4_address, cls))
    })
}

pub(super) fn is_exact_v6_addr_class(cls: &ClassRc) -> bool {
    CLASSES.with(|list| {
        list.borrow()
            .iter()
            .any(|entry| Rc::ptr_eq(&entry.ipv6_address, cls))
    })
}

// ── Fast allocators ──────────────────────────────────────────────────────────

pub(super) fn alloc_v4_addr(cls: &ClassRc, ip: u32) -> Result<Value> {
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })));
    set_state(&inst, IpState::V4Addr { ip })?;
    Ok(inst)
}

pub(super) fn make_v4_addr(ip: u32) -> Result<Value> {
    let classes = current_classes()?;
    alloc_v4_addr(&classes.ipv4_address, ip)
}

pub(super) fn alloc_v6_addr(cls: &ClassRc, ip: u128, scope_id: Option<String>) -> Result<Value> {
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs: InstanceAttrs::new(),
    })));
    set_state(&inst, IpState::V6Addr { ip, scope_id })?;
    Ok(inst)
}

pub(super) fn make_v6_addr(ip: u128, scope_id: Option<String>) -> Result<Value> {
    let classes = current_classes()?;
    alloc_v6_addr(&classes.ipv6_address, ip, scope_id)
}

pub(super) fn alloc_v4_net(cls: &ClassRc, network_ip: u32, prefixlen: u8) -> Result<Value> {
    let classes = current_classes()?;
    let netmask_ip = v4_netmask_from_prefix(prefixlen);
    let network_address = alloc_v4_addr(&classes.ipv4_address, network_ip)?;
    let netmask = alloc_v4_addr(&classes.ipv4_address, netmask_ip)?;
    let mut attrs = InstanceAttrs::new();
    attrs.insert("network_address", network_address);
    attrs.insert("netmask", netmask);
    attrs.insert("_prefixlen", Value::int(i64::from(prefixlen)));
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs,
    })));
    set_state(
        &inst,
        IpState::V4Net {
            network_ip,
            netmask_ip,
            prefixlen,
        },
    )?;
    Ok(inst)
}

pub(super) fn make_v4_net(network_ip: u32, prefixlen: u8) -> Result<Value> {
    let classes = current_classes()?;
    alloc_v4_net(&classes.ipv4_network, network_ip, prefixlen)
}

pub(super) fn alloc_v6_net(
    cls: &ClassRc,
    network_ip: u128,
    scope_id: Option<String>,
    prefixlen: u8,
) -> Result<Value> {
    let classes = current_classes()?;
    let netmask_ip = v6_netmask_from_prefix(prefixlen);
    let network_address = alloc_v6_addr(&classes.ipv6_address, network_ip, scope_id.clone())?;
    let netmask = alloc_v6_addr(&classes.ipv6_address, netmask_ip, None)?;
    let mut attrs = InstanceAttrs::new();
    attrs.insert("network_address", network_address);
    attrs.insert("netmask", netmask);
    attrs.insert("_prefixlen", Value::int(i64::from(prefixlen)));
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls),
        attrs,
    })));
    set_state(
        &inst,
        IpState::V6Net {
            network_ip,
            scope_id,
            netmask_ip,
            prefixlen,
        },
    )?;
    Ok(inst)
}

pub(super) fn make_v6_net(
    network_ip: u128,
    scope_id: Option<String>,
    prefixlen: u8,
) -> Result<Value> {
    let classes = current_classes()?;
    alloc_v6_net(&classes.ipv6_network, network_ip, scope_id, prefixlen)
}

// ── Exceptions ───────────────────────────────────────────────────────────────

pub(super) fn type_error(msg: impl Into<String>) -> PyError {
    PyError::named("TypeError", msg.into())
}

pub(super) fn value_error(msg: impl Into<String>) -> PyError {
    PyError::named("ValueError", msg.into())
}

pub(super) fn index_error(msg: impl Into<String>) -> PyError {
    PyError::named("IndexError", msg.into())
}

pub(super) fn not_implemented_error(msg: impl Into<String>) -> PyError {
    PyError::named("NotImplementedError", msg.into())
}

pub(super) fn assertion_error(msg: impl Into<String>) -> PyError {
    PyError::named("AssertionError", msg.into())
}

pub(super) fn unset_attr_error(value: &Value, name: &str) -> PyError {
    PyError::attribute_error(
        format!(
            "'{}' object has no attribute '{name}'",
            value_type_name_str(value)
        ),
        Some(name.to_string()),
        Some(value.clone()),
    )
}

pub(super) fn address_value_error(msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    let cls = CLASSES.with(|list| {
        list.borrow()
            .last()
            .map(|c| Rc::clone(&c.address_value_error))
    });
    match cls {
        Some(class) => PyError::raised(instantiate_exception(class, vec![Value::string(msg)])),
        None => PyError::named("ValueError", msg),
    }
}

pub(super) fn netmask_value_error(msg: impl Into<String>) -> PyError {
    let msg = msg.into();
    let cls = CLASSES.with(|list| {
        list.borrow()
            .last()
            .map(|c| Rc::clone(&c.netmask_value_error))
    });
    match cls {
        Some(class) => PyError::raised(instantiate_exception(class, vec![Value::string(msg)])),
        None => PyError::named("ValueError", msg),
    }
}

pub(super) fn is_address_value_error(interp: &mut Interpreter, err: &PyError) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    is_instance_of_any(&exc, |c| &c.address_value_error)
}

pub(super) fn is_addr_or_netmask_error(interp: &mut Interpreter, err: &PyError) -> bool {
    let Ok(exc) = interp.materialize_pyerror(err.clone()) else {
        return false;
    };
    let Some(cls) = instance_class(&exc) else {
        return false;
    };
    CLASSES.with(|list| {
        list.borrow().iter().any(|entry| {
            class_is_subclass_of(&cls, &entry.address_value_error)
                || class_is_subclass_of(&cls, &entry.netmask_value_error)
        })
    })
}

pub(super) fn is_builtin_exception(interp: &mut Interpreter, err: &PyError, name: &str) -> bool {
    crate::builtin_modules::bz2::support::is_exception(interp, err, name)
}

// ── Python value conversions & protocol helpers ──────────────────────────────

pub(super) fn value_from_u32(n: u32) -> Value {
    Value::int(i64::from(n))
}

pub(super) fn value_from_u128(n: u128) -> Value {
    if let Ok(i) = i64::try_from(n) {
        Value::int(i)
    } else {
        pyrust_core::value_from_bigint(BigInt::from(n))
    }
}

pub(super) fn value_from_bigint(n: BigInt) -> Value {
    pyrust_core::value_from_bigint(n)
}

/// Convert `int`, `bool`, `BigInt`, or an `int` subclass instance to `BigInt`.
pub(super) fn to_bigint(value: &Value) -> Option<BigInt> {
    match value.kind() {
        ValueKind::Bool(b) => Some(BigInt::from(u8::from(b))),
        ValueKind::Int(n) => Some(BigInt::from(n)),
        ValueKind::BigInt(b) => Some(b.clone()),
        ValueKind::PyInstance(_) => builtin_data_backing(value).and_then(|b| match b.kind() {
            ValueKind::Bool(v) => Some(BigInt::from(u8::from(v))),
            ValueKind::Int(n) => Some(BigInt::from(n)),
            ValueKind::BigInt(bi) => Some(bi.clone()),
            _ => None,
        }),
        _ => None,
    }
}

/// `isinstance(value, bytes)` (note: `bytearray` is NOT `bytes`).
pub(super) fn bytes_of(value: &Value) -> Option<Vec<u8>> {
    match value.kind() {
        ValueKind::Bytes(rc) => Some(rc.as_ref().clone()),
        ValueKind::PyInstance(_) => builtin_data_backing(value).and_then(|b| match b.kind() {
            ValueKind::Bytes(rc) => Some(rc.as_ref().clone()),
            _ => None,
        }),
        _ => None,
    }
}

/// `isinstance(value, tuple)`.
pub(super) fn tuple_of(value: &Value) -> Option<Vec<Value>> {
    match value.kind() {
        ValueKind::Tuple(slice) => Some(slice.to_vec()),
        ValueKind::PyInstance(_) => builtin_data_backing(value).and_then(|b| match b.kind() {
            ValueKind::Tuple(slice) => Some(slice.to_vec()),
            _ => None,
        }),
        _ => None,
    }
}

/// `isinstance(value, str)`.
pub(super) fn str_of(value: &Value) -> Option<String> {
    match value.kind() {
        ValueKind::Str(s) => Some(s.to_string()),
        ValueKind::PyInstance(_) => builtin_data_backing(value).and_then(|b| match b.kind() {
            ValueKind::Str(s) => Some(s.to_string()),
            _ => None,
        }),
        _ => None,
    }
}

pub(super) fn call(interp: &mut Interpreter, func: Value, args: Vec<Value>) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .into_iter()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(func, &expanded)
}

pub(super) fn call_method(
    interp: &mut Interpreter,
    obj: &Value,
    name: &str,
    args: Vec<Value>,
) -> Result<Value> {
    let meth = interp.get_attr(obj, name)?;
    call(interp, meth, args)
}

pub(super) fn call_builtin(
    interp: &mut Interpreter,
    name: &str,
    args: Vec<Value>,
) -> Result<Value> {
    let builtins = interp.load_module("builtins")?;
    let func = interp.get_attr(&builtins, name)?;
    call(interp, func, args)
}

pub(super) fn py_str(interp: &mut Interpreter, value: &Value) -> Result<String> {
    if let ValueKind::Str(s) = value.kind() {
        return Ok(s.to_string());
    }
    let s = call_builtin(interp, "str", vec![value.clone()])?;
    str_of(&s).ok_or_else(|| type_error("__str__ returned non-string"))
}

pub(super) fn py_repr(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let s = call_builtin(interp, "repr", vec![value.clone()])?;
    str_of(&s).ok_or_else(|| type_error("__repr__ returned non-string"))
}

pub(super) fn py_int(interp: &mut Interpreter, value: &Value) -> Result<BigInt> {
    if let Some(n) = to_bigint(value) {
        return Ok(n);
    }
    let v = call_builtin(interp, "int", vec![value.clone()])?;
    to_bigint(&v).ok_or_else(|| type_error("__int__ returned non-int"))
}

pub(super) fn py_hash(interp: &mut Interpreter, value: &Value) -> Result<i64> {
    hash_value_with_interp(interp, value)
}

pub(super) fn py_cmp(interp: &mut Interpreter, a: &Value, op: BinaryOp, b: &Value) -> Result<bool> {
    let r = interp.eval_binary(a.clone(), op, b.clone())?;
    interp.truthy_value(&r)
}

pub(super) fn set_inst_attr(inst: &Value, name: &str, val: Value) -> Result<()> {
    match inst.kind() {
        ValueKind::PyInstance(rc) => {
            rc.borrow_mut().attrs.insert(name, val);
            Ok(())
        }
        _ => Err(type_error(format!(
            "'{}' object has no attribute '{name}'",
            value_type_name_str(inst)
        ))),
    }
}

pub(super) fn get_inst_dict_attr(inst: &Value, name: &str) -> Option<Value> {
    match inst.kind() {
        ValueKind::PyInstance(rc) => rc.borrow().attrs.get(name).cloned(),
        _ => None,
    }
}

pub(super) fn class_of_value(value: &Value) -> Result<Value> {
    match value.kind() {
        ValueKind::PyInstance(rc) => Ok(Value::py_class(Rc::clone(&rc.borrow().class))),
        _ => Err(type_error(format!(
            "expected instance, got '{}'",
            value_type_name_str(value)
        ))),
    }
}

pub(super) fn class_name_of_value(value: &Value) -> String {
    match value.kind() {
        ValueKind::PyInstance(rc) => rc.borrow().class.borrow().name.clone(),
        _ => value_type_name_str(value).to_string(),
    }
}
