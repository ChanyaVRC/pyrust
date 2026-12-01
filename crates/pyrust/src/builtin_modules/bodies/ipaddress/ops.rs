//! Module-level functions and lazy `ProviderIterator` state machines for the
//! native `ipaddress` module (CPython 3.12.3 `Lib/ipaddress.py`).

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use num_traits::{Signed, ToPrimitive, Zero};

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter, ProviderIterator};
use crate::value::{PyDict, Value, ValueKind};

use super::parse::{
    IPV4_ALL_ONES, IPV4LENGTH, IPV6_ALL_ONES, IPV6LENGTH, count_righthand_zero_bits_bigint,
    count_righthand_zero_bits_u128,
};
use super::state::{
    IpState, address_value_error, assertion_error, call, call_builtin, call_method, class_of_value,
    current_classes, get_state, is_addr_or_netmask_error, is_base_address, is_base_network,
    is_builtin_exception, is_exact_v4_addr_class, is_exact_v4_net_class, is_exact_v6_addr_class,
    is_exact_v6_net_class, make_v4_addr, make_v4_net, make_v6_addr, make_v6_net, py_cmp, py_int,
    py_repr, py_str, to_bigint, type_error, value_error, value_from_u32, value_from_u128,
};

// ── Signatures ───────────────────────────────────────────────────────────────

const SIG_IP_ADDRESS: Sig = Sig {
    qualname: "ip_address",
    params: &["address"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_IP_NETWORK: Sig = Sig {
    qualname: "ip_network",
    params: &["address", "strict"],
    defaults: 1,
    kwonly: &[],
    var_kw: false,
};

const SIG_IP_INTERFACE: Sig = Sig {
    qualname: "ip_interface",
    params: &["address"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_V4_INT_TO_PACKED: Sig = Sig {
    qualname: "v4_int_to_packed",
    params: &["address"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_V6_INT_TO_PACKED: Sig = Sig {
    qualname: "v6_int_to_packed",
    params: &["address"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_SPLIT_OPTIONAL_NETMASK: Sig = Sig {
    qualname: "_split_optional_netmask",
    params: &["address"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_FIND_ADDRESS_RANGE: Sig = Sig {
    qualname: "_find_address_range",
    params: &["addresses"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_COUNT_RIGHTHAND_ZERO_BITS: Sig = Sig {
    qualname: "_count_righthand_zero_bits",
    params: &["number", "bits"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_SUMMARIZE_ADDRESS_RANGE: Sig = Sig {
    qualname: "summarize_address_range",
    params: &["first", "last"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_COLLAPSE_INTERNAL: Sig = Sig {
    qualname: "_collapse_addresses_internal",
    params: &["addresses"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_COLLAPSE_ADDRESSES: Sig = Sig {
    qualname: "collapse_addresses",
    params: &["addresses"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

const SIG_GET_MIXED_TYPE_KEY: Sig = Sig {
    qualname: "get_mixed_type_key",
    params: &["obj"],
    defaults: 0,
    kwonly: &[],
    var_kw: false,
};

// ── Helper to build a generator from a ProviderIterator ──────────────────────

type GenStateCell = Rc<RefCell<Box<dyn Any>>>;
type GenAdvanceFn = fn(&mut Interpreter, &GenStateCell) -> Result<Option<Value>>;

pub(super) fn make_generator(state: Box<dyn Any>, advance: GenAdvanceFn) -> Value {
    Value::generator(Box::new(ProviderIterator::new(
        state,
        advance,
        "generator",
        "generator",
        None,
    )))
}

fn take_state<T: Default + 'static>(cell: &Rc<RefCell<Box<dyn Any>>>, label: &str) -> Result<T> {
    let mut guard = cell.borrow_mut();
    let st = guard
        .downcast_mut::<T>()
        .ok_or_else(|| PyError::runtime(format!("ipaddress: corrupted {label} state")))?;
    Ok(std::mem::take(st))
}

fn put_state<T: 'static>(cell: &Rc<RefCell<Box<dyn Any>>>, val: T) {
    if let Ok(mut guard) = cell.try_borrow_mut()
        && let Some(st) = guard.downcast_mut::<T>()
    {
        *st = val;
    }
}

// ── Factory functions ────────────────────────────────────────────────────────

pub(super) fn ip_address(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_IP_ADDRESS, args)?;
    let address = b.take_or_none(0);
    let classes = current_classes()?;

    match call(
        interp,
        Value::py_class(classes.ipv4_address),
        vec![address.clone()],
    ) {
        Ok(val) => return Ok(val),
        Err(err) if is_addr_or_netmask_error(interp, &err) => {}
        Err(err) => return Err(err),
    }

    match call(
        interp,
        Value::py_class(classes.ipv6_address),
        vec![address.clone()],
    ) {
        Ok(val) => return Ok(val),
        Err(err) if is_addr_or_netmask_error(interp, &err) => {}
        Err(err) => return Err(err),
    }

    let shown = py_repr(interp, &address)?;
    Err(value_error(format!(
        "{shown} does not appear to be an IPv4 or IPv6 address"
    )))
}

pub(super) fn ip_network(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_IP_NETWORK, args)?;
    let address = b.take_or_none(0);
    let strict = b.take_or(1, || Value::bool_(true));
    let classes = current_classes()?;

    match call(
        interp,
        Value::py_class(classes.ipv4_network),
        vec![address.clone(), strict.clone()],
    ) {
        Ok(val) => return Ok(val),
        Err(err) if is_addr_or_netmask_error(interp, &err) => {}
        Err(err) => return Err(err),
    }

    match call(
        interp,
        Value::py_class(classes.ipv6_network),
        vec![address.clone(), strict],
    ) {
        Ok(val) => return Ok(val),
        Err(err) if is_addr_or_netmask_error(interp, &err) => {}
        Err(err) => return Err(err),
    }

    let shown = py_repr(interp, &address)?;
    Err(value_error(format!(
        "{shown} does not appear to be an IPv4 or IPv6 network"
    )))
}

pub(super) fn ip_interface(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&SIG_IP_INTERFACE, args)?;
    let address = b.take_or_none(0);
    let classes = current_classes()?;

    match call(
        interp,
        Value::py_class(classes.ipv4_interface),
        vec![address.clone()],
    ) {
        Ok(val) => return Ok(val),
        Err(err) if is_addr_or_netmask_error(interp, &err) => {}
        Err(err) => return Err(err),
    }

    match call(
        interp,
        Value::py_class(classes.ipv6_interface),
        vec![address.clone()],
    ) {
        Ok(val) => return Ok(val),
        Err(err) if is_addr_or_netmask_error(interp, &err) => {}
        Err(err) => return Err(err),
    }

    let shown = py_repr(interp, &address)?;
    Err(value_error(format!(
        "{shown} does not appear to be an IPv4 or IPv6 interface"
    )))
}

pub(super) fn v4_int_to_packed(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_V4_INT_TO_PACKED, args)?;
    let address = b.take_or_none(0);
    if let Some(n) = to_bigint(&address) {
        if n.is_negative() {
            return Err(value_error("Address negative or too large for IPv4"));
        }
        return match n.to_u32() {
            Some(v) => Ok(Value::bytes(v.to_be_bytes().to_vec())),
            None => Err(value_error("Address negative or too large for IPv4")),
        };
    }
    match call_method(interp, &address, "to_bytes", vec![Value::int(4)]) {
        Ok(v) => Ok(v),
        Err(err) if is_builtin_exception(interp, &err, "OverflowError") => {
            Err(value_error("Address negative or too large for IPv4"))
        }
        Err(err) => Err(err),
    }
}

pub(super) fn v6_int_to_packed(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_V6_INT_TO_PACKED, args)?;
    let address = b.take_or_none(0);
    if let Some(n) = to_bigint(&address) {
        if n.is_negative() {
            return Err(value_error("Address negative or too large for IPv6"));
        }
        return match n.to_u128() {
            Some(v) => Ok(Value::bytes(v.to_be_bytes().to_vec())),
            None => Err(value_error("Address negative or too large for IPv6")),
        };
    }
    match call_method(interp, &address, "to_bytes", vec![Value::int(16)]) {
        Ok(v) => Ok(v),
        Err(err) if is_builtin_exception(interp, &err, "OverflowError") => {
            Err(value_error("Address negative or too large for IPv6"))
        }
        Err(err) => Err(err),
    }
}

pub(super) fn split_optional_netmask_parts(
    interp: &mut Interpreter,
    address: &Value,
) -> Result<Vec<String>> {
    let s = py_str(interp, address)?;
    let parts: Vec<String> = s.split('/').map(str::to_string).collect();
    if parts.len() > 2 {
        let shown = py_repr(interp, address)?;
        return Err(address_value_error(format!(
            "Only one '/' permitted in {shown}"
        )));
    }
    Ok(parts)
}

pub(super) fn split_optional_netmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_SPLIT_OPTIONAL_NETMASK, args)?;
    let address = b.take_or_none(0);
    let parts = split_optional_netmask_parts(interp, &address)?;
    Ok(Value::list(parts.into_iter().map(Value::string).collect()))
}

pub(super) fn count_righthand_zero_bits(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_COUNT_RIGHTHAND_ZERO_BITS, args)?;
    let number = b.take_or_none(0);
    let bits = b.take_or_none(1);

    if let (Some(n), Some(b_int)) = (to_bigint(&number), to_bigint(&bits)) {
        if n.is_zero() {
            return Ok(bits);
        }
        let b_usize = b_int.to_usize().unwrap_or(usize::MAX);
        if b_int.is_negative() {
            return Ok(bits);
        }
        let res = count_righthand_zero_bits_bigint(&n, b_usize);
        return Ok(Value::int(res as i64));
    }

    // Fallback to Python arithmetic for exotic operands.
    if py_cmp(interp, &number, BinaryOp::Eq, &Value::int(0))? {
        return Ok(bits);
    }
    let inv = interp.eval_unary(number.clone(), crate::ast::UnaryOp::BitNot)?;
    let sub1 = interp.eval_binary(number, BinaryOp::Sub, Value::int(1))?;
    let masked = interp.eval_binary(inv, BinaryOp::BitAnd, sub1)?;
    let blen = call_method(interp, &masked, "bit_length", vec![])?;
    call_builtin(interp, "min", vec![bits, blen])
}

// ── `_find_address_range` lazy generator ─────────────────────────────────────

#[derive(Default)]
enum FindRangeState {
    Init(Value),
    Running {
        iter: Value,
        first: Value,
        last: Value,
    },
    #[default]
    Done,
}

fn advance_find_range(
    interp: &mut Interpreter,
    cell: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut cur = take_state::<FindRangeState>(cell, "_find_address_range")?;

    loop {
        match cur {
            FindRangeState::Done => return Ok(None),
            FindRangeState::Init(addresses) => {
                let it = call_builtin(interp, "iter", vec![addresses])?;
                let first = match call_builtin(interp, "next", vec![it.clone()]) {
                    Ok(v) => v,
                    Err(err) if is_builtin_exception(interp, &err, "StopIteration") => {
                        return Err(PyError::named(
                            "RuntimeError",
                            "generator raised StopIteration".to_string(),
                        ));
                    }
                    Err(err) => return Err(err),
                };
                cur = FindRangeState::Running {
                    iter: it,
                    last: first.clone(),
                    first,
                };
            }
            FindRangeState::Running {
                iter,
                first,
                mut last,
            } => match call_builtin(interp, "next", vec![iter.clone()]) {
                Ok(ip) => {
                    let consecutive = match (get_state(&ip), get_state(&last)) {
                        (Some(IpState::V4Addr { ip: a }), Some(IpState::V4Addr { ip: b })) => {
                            u64::from(a) == u64::from(b) + 1
                        }
                        (
                            Some(IpState::V6Addr { ip: a, .. }),
                            Some(IpState::V6Addr { ip: b, .. }),
                        ) => b.checked_add(1) == Some(a),
                        _ => {
                            let ip_val = interp.get_attr(&ip, "_ip")?;
                            let last_val = interp.get_attr(&last, "_ip")?;
                            let last_plus_1 =
                                interp.eval_binary(last_val, BinaryOp::Add, Value::int(1))?;
                            py_cmp(interp, &ip_val, BinaryOp::Eq, &last_plus_1)?
                        }
                    };
                    if !consecutive {
                        put_state(
                            cell,
                            FindRangeState::Running {
                                iter,
                                first: ip.clone(),
                                last: ip,
                            },
                        );
                        return Ok(Some(Value::tuple(vec![first, last])));
                    }
                    last = ip;
                    cur = FindRangeState::Running { iter, first, last };
                }
                Err(err) if is_builtin_exception(interp, &err, "StopIteration") => {
                    return Ok(Some(Value::tuple(vec![first, last])));
                }
                Err(err) => return Err(err),
            },
        }
    }
}

pub(super) fn find_address_range(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_FIND_ADDRESS_RANGE, args)?;
    let addresses = b.take_or_none(0);
    Ok(make_generator(
        Box::new(FindRangeState::Init(addresses)),
        advance_find_range,
    ))
}

// ── `summarize_address_range` lazy generator ─────────────────────────────────

#[derive(Default)]
enum SummarizeState {
    Init {
        first: Value,
        last: Value,
    },
    Running {
        version: u8,
        ip_bits: u8,
        all_ones: u128,
        first_int: u128,
        last_int: u128,
    },
    #[default]
    Done,
}

fn summarize_step(
    version: u8,
    ip_bits: u8,
    all_ones: u128,
    first_int: &mut u128,
    last_int: u128,
) -> Result<Option<Value>> {
    if *first_int > last_int {
        return Ok(None);
    }
    let rhs_zeros = count_righthand_zero_bits_u128(*first_int, ip_bits);
    let span = last_int - *first_int;
    let span_bits: u8 = if span == u128::MAX {
        128
    } else {
        let len = span + 1;
        (128 - len.leading_zeros() as u8) - 1
    };
    let nbits = rhs_zeros.min(span_bits);
    let prefixlen = ip_bits - nbits;
    let net = if version == 4 {
        make_v4_net(*first_int as u32, prefixlen)?
    } else {
        make_v6_net(*first_int, None, prefixlen)?
    };
    if nbits == 128 {
        *first_int = u128::MAX;
        return Ok(Some(net));
    }
    let step = 1u128 << nbits;
    match first_int.checked_add(step) {
        Some(next_first) => {
            if next_first - 1 == all_ones {
                // Signal completion by setting first_int > last_int if possible,
                // or handled by caller.
                *first_int = next_first;
                return Ok(Some(net));
            }
            *first_int = next_first;
        }
        None => {
            // Wrapped past u128::MAX (meaning first_int + step - 1 == u128::MAX).
            return Ok(Some(net));
        }
    }
    Ok(Some(net))
}

fn advance_summarize(
    interp: &mut Interpreter,
    cell: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut cur = take_state::<SummarizeState>(cell, "summarize_address_range")?;

    loop {
        match cur {
            SummarizeState::Done => return Ok(None),
            SummarizeState::Init { first, last } => {
                if !(is_base_address(&first) && is_base_address(&last)) {
                    return Err(type_error(
                        "first and last must be IP addresses, not networks",
                    ));
                }
                let first_ver = interp.get_attr(&first, "version")?;
                let last_ver = interp.get_attr(&last, "version")?;
                if !py_cmp(interp, &first_ver, BinaryOp::Eq, &last_ver)? {
                    let fs = py_str(interp, &first)?;
                    let ls = py_str(interp, &last)?;
                    return Err(type_error(format!(
                        "{fs} and {ls} are not of the same version"
                    )));
                }
                if py_cmp(interp, &first, BinaryOp::Gt, &last)? {
                    return Err(value_error("last IP address must be greater than first"));
                }
                let ver_i64 = to_bigint(&first_ver).and_then(|v| v.to_i64());
                let (version, ip_bits, all_ones) = match ver_i64 {
                    Some(4) => (4u8, IPV4LENGTH, u128::from(IPV4_ALL_ONES)),
                    Some(6) => (6u8, IPV6LENGTH, IPV6_ALL_ONES),
                    _ => return Err(value_error("unknown IP version")),
                };
                let first_int = match get_state(&first) {
                    Some(IpState::V4Addr { ip }) => u128::from(ip),
                    Some(IpState::V6Addr { ip, .. }) => ip,
                    _ => {
                        let v = interp.get_attr(&first, "_ip")?;
                        py_int(interp, &v)?
                            .to_u128()
                            .ok_or_else(|| value_error("address out of range"))?
                    }
                };
                let last_int = match get_state(&last) {
                    Some(IpState::V4Addr { ip }) => u128::from(ip),
                    Some(IpState::V6Addr { ip, .. }) => ip,
                    _ => {
                        let v = interp.get_attr(&last, "_ip")?;
                        py_int(interp, &v)?
                            .to_u128()
                            .ok_or_else(|| value_error("address out of range"))?
                    }
                };
                cur = SummarizeState::Running {
                    version,
                    ip_bits,
                    all_ones,
                    first_int,
                    last_int,
                };
            }
            SummarizeState::Running {
                version,
                ip_bits,
                all_ones,
                mut first_int,
                last_int,
            } => {
                if first_int > last_int {
                    return Ok(None);
                }
                let rhs_zeros = count_righthand_zero_bits_u128(first_int, ip_bits);
                let span = last_int - first_int;
                let span_bits: u8 = if span == u128::MAX {
                    128
                } else {
                    let len = span + 1;
                    (128 - len.leading_zeros() as u8) - 1
                };
                let nbits = rhs_zeros.min(span_bits);
                let prefixlen = ip_bits - nbits;
                let net = if version == 4 {
                    make_v4_net(first_int as u32, prefixlen)?
                } else {
                    make_v6_net(first_int, None, prefixlen)?
                };
                let done = if nbits == 128 {
                    true
                } else {
                    let step = 1u128 << nbits;
                    match first_int.checked_add(step) {
                        Some(next_first) => {
                            let hit_end = next_first - 1 == all_ones;
                            first_int = next_first;
                            hit_end
                        }
                        None => true,
                    }
                };
                if !done {
                    put_state(
                        cell,
                        SummarizeState::Running {
                            version,
                            ip_bits,
                            all_ones,
                            first_int,
                            last_int,
                        },
                    );
                }
                return Ok(Some(net));
            }
        }
    }
}

pub(super) fn summarize_address_range(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_SUMMARIZE_ADDRESS_RANGE, args)?;
    let first = b.take_or_none(0);
    let last = b.take_or_none(1);
    Ok(make_generator(
        Box::new(SummarizeState::Init { first, last }),
        advance_summarize,
    ))
}

// ── `_collapse_addresses_internal` & `collapse_addresses` ────────────────────

#[derive(Default)]
enum CollapseInternalState {
    Init(Value),
    YieldingFast(std::vec::IntoIter<Value>),
    Yielding {
        sorted: std::vec::IntoIter<Value>,
        last: Option<Value>,
    },
    #[default]
    Done,
}

fn fast_collapse_nets(nets: &[Value]) -> Option<Result<Vec<Value>>> {
    if nets.is_empty() {
        return Some(Ok(Vec::new()));
    }
    // Check if all elements are exact built-in IPv4Network or all exact IPv6Network.
    let mut version: Option<u8> = None;
    let mut to_merge: Vec<(u128, u8)> = Vec::with_capacity(nets.len());
    for net in nets {
        let ValueKind::PyInstance(rc) = net.kind() else {
            return None;
        };
        let cls = rc.borrow().class.clone();
        match get_state(net) {
            Some(IpState::V4Net {
                network_ip,
                prefixlen,
                ..
            }) if is_exact_v4_net_class(&cls) => {
                if version.is_some_and(|v| v != 4) {
                    return None; // mixed versions -> use Python path for exact TypeError
                }
                version = Some(4);
                to_merge.push((u128::from(network_ip), prefixlen));
            }
            Some(IpState::V6Net {
                network_ip,
                scope_id: None,
                prefixlen,
                ..
            }) if is_exact_v6_net_class(&cls) => {
                if version.is_some_and(|v| v != 6) {
                    return None;
                }
                version = Some(6);
                to_merge.push((network_ip, prefixlen));
            }
            _ => return None,
        }
    }

    let ver = version?;
    let max_prefix: u8 = if ver == 4 { IPV4LENGTH } else { IPV6LENGTH };
    let mut subnets: HashMap<(u128, u8), (u128, u8)> = HashMap::new();
    while let Some((net_ip, prefixlen)) = to_merge.pop() {
        let super_key = if prefixlen == 0 {
            (net_ip, 0)
        } else {
            let new_prefix = prefixlen - 1;
            let shift = max_prefix - new_prefix;
            let super_ip = if shift >= 128 {
                0
            } else {
                net_ip & (u128::MAX << shift)
            };
            (super_ip, new_prefix)
        };
        match subnets.get(&super_key).copied() {
            None => {
                subnets.insert(super_key, (net_ip, prefixlen));
            }
            Some(existing) if existing != (net_ip, prefixlen) => {
                subnets.remove(&super_key);
                to_merge.push(super_key);
            }
            Some(_) => {}
        }
    }

    let mut values: Vec<(u128, u8)> = subnets.into_values().collect();
    // Sort by (network_address, netmask); note larger prefixlen => larger netmask.
    values.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = Vec::with_capacity(values.len());
    let mut last_bcast: Option<u128> = None;
    for (net_ip, prefixlen) in values {
        let hostmask: u128 = if prefixlen == max_prefix {
            0
        } else if prefixlen == 0 {
            if ver == 4 {
                u128::from(IPV4_ALL_ONES)
            } else {
                IPV6_ALL_ONES
            }
        } else {
            (1u128 << (max_prefix - prefixlen)) - 1
        };
        let bcast = net_ip | hostmask;
        if let Some(prev_bcast) = last_bcast
            && prev_bcast >= bcast
        {
            continue;
        }
        let val = if ver == 4 {
            match make_v4_net(net_ip as u32, prefixlen) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            }
        } else {
            match make_v6_net(net_ip, None, prefixlen) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            }
        };
        out.push(val);
        last_bcast = Some(bcast);
    }
    Some(Ok(out))
}

fn advance_collapse_internal(
    interp: &mut Interpreter,
    cell: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut cur = take_state::<CollapseInternalState>(cell, "_collapse_addresses_internal")?;

    loop {
        match cur {
            CollapseInternalState::Done => return Ok(None),
            CollapseInternalState::YieldingFast(mut iter) => {
                if let Some(net) = iter.next() {
                    put_state(cell, CollapseInternalState::YieldingFast(iter));
                    return Ok(Some(net));
                }
                return Ok(None);
            }
            CollapseInternalState::Init(addresses) => {
                let list_val = call_builtin(interp, "list", vec![addresses])?;
                let items: Vec<Value> = match list_val.kind() {
                    ValueKind::List(r) => r.clone(),
                    _ => Vec::new(),
                };

                if let Some(fast) = fast_collapse_nets(&items) {
                    let result = fast?;
                    cur = CollapseInternalState::YieldingFast(result.into_iter());
                    continue;
                }

                // Generic Python path (handles subclasses and mixed-version TypeError).
                let mut to_merge = items;
                let subnets = Value::dict(PyDict::default());
                while let Some(net) = to_merge.pop() {
                    let supernet = call_method(interp, &net, "supernet", vec![])?;
                    let existing = call_method(
                        interp,
                        &subnets,
                        "get",
                        vec![supernet.clone(), Value::none()],
                    )?;
                    if matches!(existing.kind(), ValueKind::None) {
                        call_method(interp, &subnets, "__setitem__", vec![supernet, net])?;
                    } else if py_cmp(interp, &existing, BinaryOp::Ne, &net)? {
                        call_method(interp, &subnets, "pop", vec![supernet.clone()])?;
                        to_merge.push(supernet);
                    }
                }
                let vals = call_method(interp, &subnets, "values", vec![])?;
                let sorted_val = call_builtin(interp, "sorted", vec![vals])?;
                let sorted_items = match sorted_val.kind() {
                    ValueKind::List(r) => r.clone(),
                    _ => Vec::new(),
                };
                cur = CollapseInternalState::Yielding {
                    sorted: sorted_items.into_iter(),
                    last: None,
                };
            }
            CollapseInternalState::Yielding {
                mut sorted,
                mut last,
            } => {
                for net in &mut sorted {
                    if let Some(ref prev) = last {
                        let prev_bcast = interp.get_attr(prev, "broadcast_address")?;
                        let net_bcast = interp.get_attr(&net, "broadcast_address")?;
                        if py_cmp(interp, &prev_bcast, BinaryOp::Ge, &net_bcast)? {
                            continue;
                        }
                    }
                    last = Some(net.clone());
                    put_state(cell, CollapseInternalState::Yielding { sorted, last });
                    return Ok(Some(net));
                }
                return Ok(None);
            }
        }
    }
}

pub(super) fn collapse_addresses_internal(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_COLLAPSE_INTERNAL, args)?;
    let addresses = b.take_or_none(0);
    Ok(make_generator(
        Box::new(CollapseInternalState::Init(addresses)),
        advance_collapse_internal,
    ))
}

pub(super) fn collapse_addresses(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_COLLAPSE_ADDRESSES, args)?;
    let addresses = b.take_or_none(0);

    let mut addrs: Vec<Value> = Vec::new();
    let mut ips: Vec<Value> = Vec::new();
    let mut nets: Vec<Value> = Vec::new();

    let it = call_builtin(interp, "iter", vec![addresses])?;
    loop {
        let ip = match call_builtin(interp, "next", vec![it.clone()]) {
            Ok(v) => v,
            Err(err) if is_builtin_exception(interp, &err, "StopIteration") => break,
            Err(err) => return Err(err),
        };
        if is_base_address(&ip) {
            if let Some(prev) = ips.last() {
                let prev_ver = interp.get_attr(prev, "_version")?;
                let cur_ver = interp.get_attr(&ip, "_version")?;
                if !py_cmp(interp, &prev_ver, BinaryOp::Eq, &cur_ver)? {
                    let s1 = py_str(interp, &ip)?;
                    let s2 = py_str(interp, prev)?;
                    return Err(type_error(format!(
                        "{s1} and {s2} are not of the same version"
                    )));
                }
            }
            ips.push(ip);
        } else {
            let prefixlen = interp.get_attr(&ip, "_prefixlen")?;
            let max_prefixlen = interp.get_attr(&ip, "_max_prefixlen")?;
            if py_cmp(interp, &prefixlen, BinaryOp::Eq, &max_prefixlen)? {
                if let Some(prev) = ips.last() {
                    let prev_ver = interp.get_attr(prev, "_version")?;
                    let cur_ver = interp.get_attr(&ip, "_version")?;
                    if !py_cmp(interp, &prev_ver, BinaryOp::Eq, &cur_ver)? {
                        let s1 = py_str(interp, &ip)?;
                        let s2 = py_str(interp, prev)?;
                        return Err(type_error(format!(
                            "{s1} and {s2} are not of the same version"
                        )));
                    }
                }
                match interp.get_attr(&ip, "ip") {
                    Ok(addr) => ips.push(addr),
                    Err(err) if is_builtin_exception(interp, &err, "AttributeError") => {
                        let net_addr = interp.get_attr(&ip, "network_address")?;
                        ips.push(net_addr);
                    }
                    Err(err) => return Err(err),
                }
            } else {
                if let Some(prev) = nets.last() {
                    let prev_ver = interp.get_attr(prev, "_version")?;
                    let cur_ver = interp.get_attr(&ip, "_version")?;
                    if !py_cmp(interp, &prev_ver, BinaryOp::Eq, &cur_ver)? {
                        let s1 = py_str(interp, &ip)?;
                        let s2 = py_str(interp, prev)?;
                        return Err(type_error(format!(
                            "{s1} and {s2} are not of the same version"
                        )));
                    }
                }
                nets.push(ip);
            }
        }
    }

    if !ips.is_empty() {
        let ips_set = call_builtin(interp, "set", vec![Value::list(ips)])?;
        let sorted_ips_val = call_builtin(interp, "sorted", vec![ips_set])?;
        let sorted_ips = match sorted_ips_val.kind() {
            ValueKind::List(r) => r.clone(),
            _ => Vec::new(),
        };
        if !sorted_ips.is_empty() {
            // Find consecutive address ranges and summarize them.
            let mut range_first = sorted_ips[0].clone();
            let mut range_last = sorted_ips[0].clone();
            let mut ranges: Vec<(Value, Value)> = Vec::new();
            for ip in sorted_ips.into_iter().skip(1) {
                let consecutive = match (get_state(&ip), get_state(&range_last)) {
                    (Some(IpState::V4Addr { ip: a }), Some(IpState::V4Addr { ip: b })) => {
                        u64::from(a) == u64::from(b) + 1
                    }
                    (Some(IpState::V6Addr { ip: a, .. }), Some(IpState::V6Addr { ip: b, .. })) => {
                        b.checked_add(1) == Some(a)
                    }
                    _ => {
                        let ip_val = interp.get_attr(&ip, "_ip")?;
                        let last_val = interp.get_attr(&range_last, "_ip")?;
                        let last_plus_1 =
                            interp.eval_binary(last_val, BinaryOp::Add, Value::int(1))?;
                        py_cmp(interp, &ip_val, BinaryOp::Eq, &last_plus_1)?
                    }
                };
                if !consecutive {
                    ranges.push((range_first, range_last));
                    range_first = ip.clone();
                }
                range_last = ip;
            }
            ranges.push((range_first, range_last));

            for (first, last) in ranges {
                let first_ver = interp.get_attr(&first, "version")?;
                let ver_i64 = to_bigint(&first_ver).and_then(|v| v.to_i64());
                let (version, ip_bits, all_ones) = match ver_i64 {
                    Some(4) => (4u8, IPV4LENGTH, u128::from(IPV4_ALL_ONES)),
                    Some(6) => (6u8, IPV6LENGTH, IPV6_ALL_ONES),
                    _ => return Err(value_error("unknown IP version")),
                };
                let mut first_int = match get_state(&first) {
                    Some(IpState::V4Addr { ip }) => u128::from(ip),
                    Some(IpState::V6Addr { ip, .. }) => ip,
                    _ => {
                        let v = interp.get_attr(&first, "_ip")?;
                        py_int(interp, &v)?
                            .to_u128()
                            .ok_or_else(|| value_error("address out of range"))?
                    }
                };
                let last_int = match get_state(&last) {
                    Some(IpState::V4Addr { ip }) => u128::from(ip),
                    Some(IpState::V6Addr { ip, .. }) => ip,
                    _ => {
                        let v = interp.get_attr(&last, "_ip")?;
                        py_int(interp, &v)?
                            .to_u128()
                            .ok_or_else(|| value_error("address out of range"))?
                    }
                };
                while first_int <= last_int {
                    let prev = first_int;
                    let Some(net) =
                        summarize_step(version, ip_bits, all_ones, &mut first_int, last_int)?
                    else {
                        break;
                    };
                    addrs.push(net);
                    if first_int <= prev || first_int - 1 == all_ones {
                        break;
                    }
                }
            }
        }
    }

    addrs.extend(nets);
    Ok(make_generator(
        Box::new(CollapseInternalState::Init(Value::list(addrs))),
        advance_collapse_internal,
    ))
}

pub(super) fn get_mixed_type_key(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&SIG_GET_MIXED_TYPE_KEY, args)?;
    let obj = b.take_or_none(0);
    if is_base_network(&obj) {
        return call_method(interp, &obj, "_get_networks_key", vec![]);
    }
    if is_base_address(&obj) {
        return call_method(interp, &obj, "_get_address_key", vec![]);
    }
    Ok(Value::not_implemented())
}

// ── Network lazy iterators (`__iter__`, `hosts`, `subnets`, `address_exclude`) ─

#[derive(Default)]
enum NetAddrIterState {
    Init {
        self_val: Value,
        start_offset: u8,
        end_exclusive_bcast: bool,
    },
    Running {
        current: u128,
        end: u128,
        address_class: Value,
        fast_v4: bool,
        fast_v6: bool,
        done: bool,
    },
    #[default]
    Done,
}

fn advance_net_addr_iter(
    interp: &mut Interpreter,
    cell: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut cur = take_state::<NetAddrIterState>(cell, "network iterator")?;

    loop {
        match cur {
            NetAddrIterState::Done => return Ok(None),
            NetAddrIterState::Init {
                self_val,
                start_offset,
                end_exclusive_bcast,
            } => {
                let address_class = interp.get_attr(&self_val, "_address_class")?;
                let (fast_v4, fast_v6) = match address_class.kind() {
                    ValueKind::PyClass(cls) => {
                        (is_exact_v4_addr_class(cls), is_exact_v6_addr_class(cls))
                    }
                    _ => (false, false),
                };
                let (network, broadcast) = match get_state(&self_val) {
                    Some(IpState::V4Net {
                        network_ip,
                        netmask_ip,
                        ..
                    }) => {
                        let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
                        (u128::from(network_ip), u128::from(bcast))
                    }
                    Some(IpState::V6Net {
                        network_ip,
                        netmask_ip,
                        ..
                    }) => {
                        let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
                        (network_ip, bcast)
                    }
                    _ => {
                        let na = interp.get_attr(&self_val, "network_address")?;
                        let ba = interp.get_attr(&self_val, "broadcast_address")?;
                        let n = py_int(interp, &na)?
                            .to_u128()
                            .ok_or_else(|| value_error("network_address out of range"))?;
                        let b = py_int(interp, &ba)?
                            .to_u128()
                            .ok_or_else(|| value_error("broadcast_address out of range"))?;
                        (n, b)
                    }
                };

                let start = match network.checked_add(u128::from(start_offset)) {
                    Some(s) => s,
                    None => return Ok(None),
                };
                let end = if end_exclusive_bcast {
                    match broadcast.checked_sub(1) {
                        Some(e) => e,
                        None => return Ok(None),
                    }
                } else {
                    broadcast
                };
                if start > end {
                    return Ok(None);
                }
                cur = NetAddrIterState::Running {
                    current: start,
                    end,
                    address_class,
                    fast_v4,
                    fast_v6,
                    done: false,
                };
            }
            NetAddrIterState::Running {
                current,
                end,
                address_class,
                fast_v4,
                fast_v6,
                done,
            } => {
                if done || current > end {
                    return Ok(None);
                }
                let item = if fast_v4 {
                    make_v4_addr(current as u32)?
                } else if fast_v6 {
                    make_v6_addr(current, None)?
                } else {
                    call(
                        interp,
                        address_class.clone(),
                        vec![value_from_u128(current)],
                    )?
                };
                let (next_cur, next_done) = if current == end {
                    (current, true)
                } else {
                    match current.checked_add(1) {
                        Some(n) => (n, false),
                        None => (current, true),
                    }
                };
                put_state(
                    cell,
                    NetAddrIterState::Running {
                        current: next_cur,
                        end,
                        address_class,
                        fast_v4,
                        fast_v6,
                        done: next_done,
                    },
                );
                return Ok(Some(item));
            }
        }
    }
}

pub(super) fn make_net_addr_iter(
    self_val: Value,
    start_offset: u8,
    end_exclusive_bcast: bool,
) -> Value {
    make_generator(
        Box::new(NetAddrIterState::Init {
            self_val,
            start_offset,
            end_exclusive_bcast,
        }),
        advance_net_addr_iter,
    )
}

// ── `subnets` lazy generator ─────────────────────────────────────────────────

#[derive(Default)]
enum SubnetsState {
    Init {
        self_val: Value,
        prefixlen_diff: Value,
        new_prefix: Option<Value>,
    },
    Single(Option<Value>),
    Running {
        cls: Value,
        fast_v4: bool,
        fast_v6: bool,
        new_prefixlen: u8,
        current: u128,
        broadcast: u128,
        step: u128,
        done: bool,
    },
    #[default]
    Done,
}

fn advance_subnets(
    interp: &mut Interpreter,
    cell: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut cur = take_state::<SubnetsState>(cell, "subnets")?;

    loop {
        match cur {
            SubnetsState::Done => return Ok(None),
            SubnetsState::Single(val) => return Ok(val),
            SubnetsState::Init {
                self_val,
                prefixlen_diff,
                new_prefix,
            } => {
                let prefixlen_val = interp.get_attr(&self_val, "_prefixlen")?;
                let max_prefixlen_val = interp.get_attr(&self_val, "_max_prefixlen")?;
                let prefixlen = py_int(interp, &prefixlen_val)?
                    .to_i64()
                    .ok_or_else(|| value_error("invalid prefixlen"))?;
                let max_prefixlen = py_int(interp, &max_prefixlen_val)?
                    .to_i64()
                    .ok_or_else(|| value_error("invalid max_prefixlen"))?;

                if prefixlen == max_prefixlen {
                    put_state(cell, SubnetsState::Single(None));
                    return Ok(Some(self_val));
                }

                let mut diff_i64 = to_bigint(&prefixlen_diff)
                    .and_then(|v| v.to_i64())
                    .ok_or_else(|| type_error("prefixlen_diff must be an integer"))?;

                if let Some(np_val) = new_prefix
                    && !matches!(np_val.kind(), ValueKind::None)
                {
                    let np = to_bigint(&np_val)
                        .and_then(|v| v.to_i64())
                        .ok_or_else(|| type_error("new_prefix must be an integer"))?;
                    if np < prefixlen {
                        return Err(value_error("new prefix must be longer"));
                    }
                    if diff_i64 != 1 {
                        return Err(value_error("cannot set prefixlen_diff and new_prefix"));
                    }
                    diff_i64 = np - prefixlen;
                }

                if diff_i64 < 0 {
                    return Err(value_error("prefix length diff must be > 0"));
                }
                let new_prefixlen = prefixlen + diff_i64;
                if new_prefixlen > max_prefixlen {
                    let s = py_str(interp, &self_val)?;
                    return Err(value_error(format!(
                        "prefix length diff {new_prefixlen} is invalid for netblock {s}"
                    )));
                }

                let (start, broadcast) = match get_state(&self_val) {
                    Some(IpState::V4Net {
                        network_ip,
                        netmask_ip,
                        ..
                    }) => {
                        let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
                        (u128::from(network_ip), u128::from(bcast))
                    }
                    Some(IpState::V6Net {
                        network_ip,
                        netmask_ip,
                        ..
                    }) => {
                        let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
                        (network_ip, bcast)
                    }
                    _ => {
                        let na = interp.get_attr(&self_val, "network_address")?;
                        let ba = interp.get_attr(&self_val, "broadcast_address")?;
                        let s = py_int(interp, &na)?
                            .to_u128()
                            .ok_or_else(|| value_error("network_address out of range"))?;
                        let b = py_int(interp, &ba)?
                            .to_u128()
                            .ok_or_else(|| value_error("broadcast_address out of range"))?;
                        (s, b)
                    }
                };

                let host_bits = (max_prefixlen - new_prefixlen) as u32;
                let cls = class_of_value(&self_val)?;
                let (fast_v4, fast_v6) = match cls.kind() {
                    ValueKind::PyClass(c) => (is_exact_v4_net_class(c), is_exact_v6_net_class(c)),
                    _ => (false, false),
                };
                if host_bits >= 128 {
                    let net = if fast_v6 {
                        make_v6_net(start, None, 0)?
                    } else {
                        call(
                            interp,
                            cls,
                            vec![Value::tuple(vec![value_from_u128(start), Value::int(0)])],
                        )?
                    };
                    return Ok(Some(net));
                }
                let step = 1u128 << host_bits;
                cur = SubnetsState::Running {
                    cls,
                    fast_v4,
                    fast_v6,
                    new_prefixlen: new_prefixlen as u8,
                    current: start,
                    broadcast,
                    step,
                    done: false,
                };
            }
            SubnetsState::Running {
                cls,
                fast_v4,
                fast_v6,
                new_prefixlen,
                current,
                broadcast,
                step,
                done,
            } => {
                if done || current > broadcast {
                    return Ok(None);
                }
                let net = if fast_v4 {
                    make_v4_net(current as u32, new_prefixlen)?
                } else if fast_v6 {
                    make_v6_net(current, None, new_prefixlen)?
                } else {
                    let addr_val = if new_prefixlen <= 32 && fast_v4 {
                        value_from_u32(current as u32)
                    } else {
                        value_from_u128(current)
                    };
                    call(
                        interp,
                        cls.clone(),
                        vec![Value::tuple(vec![
                            addr_val,
                            Value::int(i64::from(new_prefixlen)),
                        ])],
                    )?
                };
                let (next_cur, next_done) = match current.checked_add(step) {
                    Some(n) if n <= broadcast => (n, false),
                    _ => (current, true),
                };
                put_state(
                    cell,
                    SubnetsState::Running {
                        cls,
                        fast_v4,
                        fast_v6,
                        new_prefixlen,
                        current: next_cur,
                        broadcast,
                        step,
                        done: next_done,
                    },
                );
                return Ok(Some(net));
            }
        }
    }
}

pub(super) fn make_subnets_iter(
    self_val: Value,
    prefixlen_diff: Value,
    new_prefix: Option<Value>,
) -> Value {
    make_generator(
        Box::new(SubnetsState::Init {
            self_val,
            prefixlen_diff,
            new_prefix,
        }),
        advance_subnets,
    )
}

// ── `address_exclude` lazy generator ─────────────────────────────────────────

#[derive(Default)]
enum AddressExcludeState {
    Init {
        self_val: Value,
        other: Value,
    },
    Running {
        s1: Value,
        s2: Value,
        other: Value,
    },
    #[default]
    Done,
}

fn split_two_subnets(interp: &mut Interpreter, net: &Value) -> Result<(Value, Value)> {
    let it = call_method(interp, net, "subnets", vec![])?;
    let s1 = call_builtin(interp, "next", vec![it.clone()])?;
    let s2 = call_builtin(interp, "next", vec![it])?;
    Ok((s1, s2))
}

fn advance_address_exclude(
    interp: &mut Interpreter,
    cell: &Rc<RefCell<Box<dyn Any>>>,
) -> Result<Option<Value>> {
    let mut cur = take_state::<AddressExcludeState>(cell, "address_exclude")?;

    loop {
        match cur {
            AddressExcludeState::Done => return Ok(None),
            AddressExcludeState::Init { self_val, other } => {
                let self_ver = interp.get_attr(&self_val, "_version")?;
                let other_ver = interp.get_attr(&other, "_version")?;
                if !py_cmp(interp, &self_ver, BinaryOp::Eq, &other_ver)? {
                    let s1 = py_str(interp, &self_val)?;
                    let s2 = py_str(interp, &other)?;
                    return Err(type_error(format!(
                        "{s1} and {s2} are not of the same version"
                    )));
                }
                if !is_base_network(&other) {
                    let s = py_str(interp, &other)?;
                    return Err(type_error(format!("{s} is not a network object")));
                }
                let is_sub = call_method(interp, &other, "subnet_of", vec![self_val.clone()])?;
                if !interp.truthy_value(&is_sub)? {
                    let os = py_str(interp, &other)?;
                    let ss = py_str(interp, &self_val)?;
                    return Err(value_error(format!("{os} not contained in {ss}")));
                }
                if py_cmp(interp, &other, BinaryOp::Eq, &self_val)? {
                    return Ok(None);
                }
                // Normalize other to its class's network representation.
                let other_cls = class_of_value(&other)?;
                let other_na = interp.get_attr(&other, "network_address")?;
                let other_pl = interp.get_attr(&other, "prefixlen")?;
                let other_str = format!(
                    "{}/{}",
                    py_str(interp, &other_na)?,
                    py_str(interp, &other_pl)?
                );
                let other = call(interp, other_cls, vec![Value::string(other_str)])?;
                let (s1, s2) = split_two_subnets(interp, &self_val)?;
                cur = AddressExcludeState::Running { s1, s2, other };
            }
            AddressExcludeState::Running { s1, s2, other } => {
                if py_cmp(interp, &s1, BinaryOp::Eq, &other)? {
                    return Ok(Some(s2));
                }
                if py_cmp(interp, &s2, BinaryOp::Eq, &other)? {
                    return Ok(Some(s1));
                }
                let in_s1 = call_method(interp, &other, "subnet_of", vec![s1.clone()])?;
                if interp.truthy_value(&in_s1)? {
                    let (next_s1, next_s2) = split_two_subnets(interp, &s1)?;
                    put_state(
                        cell,
                        AddressExcludeState::Running {
                            s1: next_s1,
                            s2: next_s2,
                            other,
                        },
                    );
                    return Ok(Some(s2));
                }
                let in_s2 = call_method(interp, &other, "subnet_of", vec![s2.clone()])?;
                if interp.truthy_value(&in_s2)? {
                    let (next_s1, next_s2) = split_two_subnets(interp, &s2)?;
                    put_state(
                        cell,
                        AddressExcludeState::Running {
                            s1: next_s1,
                            s2: next_s2,
                            other,
                        },
                    );
                    return Ok(Some(s1));
                }
                let s1_s = py_str(interp, &s1)?;
                let s2_s = py_str(interp, &s2)?;
                let o_s = py_str(interp, &other)?;
                return Err(assertion_error(format!(
                    "Error performing exclusion: s1: {s1_s} s2: {s2_s} other: {o_s}"
                )));
            }
        }
    }
}

pub(super) fn make_address_exclude_iter(self_val: Value, other: Value) -> Value {
    make_generator(
        Box::new(AddressExcludeState::Init { self_val, other }),
        advance_address_exclude,
    )
}
