//! Method, property, classmethod, and staticmethod implementations for all
//! `ipaddress` classes (CPython 3.12.3 `Lib/ipaddress.py`).

use num_bigint::BigInt;
use num_traits::{Signed, ToPrimitive};

use crate::ast::BinaryOp;
use crate::builtin_modules::json::args::{Sig, bind};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{Value, ValueKind};

use super::ops::{
    make_address_exclude_iter, make_net_addr_iter, make_subnets_iter, split_optional_netmask_parts,
};
use super::parse::{
    IPV4_ALL_ONES, IPV4LENGTH, IPV6_ALL_ONES, IPV6LENGTH, V4_LINKLOCAL, V4_LOOPBACK, V4_MULTICAST,
    V4_PUBLIC, V4_RESERVED, V6_LINKLOCAL, V6_MULTICAST, V6_SITELOCAL, compress_hextets,
    explode_ipv6, format_ip_numeric, format_ipv4, format_ipv6, parse_ip_format_spec,
    parse_ipv4_octet, parse_ipv4_str, parse_ipv6_hextet, parse_ipv6_str, parse_prefix_string,
    prefix_from_ip_int, py_repr_bytes, py_repr_str, reverse_pointer_v4,
    reverse_pointer_v6_from_exploded, split_scope_id, v4_in_net, v4_is_global, v4_is_private,
    v4_net_is_global, v4_net_is_private, v4_netmask_from_prefix, v6_in_net, v6_ipv4_mapped,
    v6_is_private, v6_is_reserved, v6_net_is_private, v6_netmask_from_prefix, v6_sixtofour,
    v6_teredo,
};
use super::state::{
    IpState, address_value_error, bytes_of, call, call_builtin, call_method, class_name_of_value,
    class_of_value, get_inst_dict_attr, get_state, index_error, is_address_value_error,
    is_base_address, is_base_network, is_builtin_exception, is_ipv4_interface, is_ipv6_interface,
    is_ipv6_network, make_v4_addr, make_v4_net, make_v6_addr, make_v6_net, netmask_value_error,
    not_implemented_error, py_cmp, py_hash, py_int, py_repr, py_str, set_inst_attr, set_state,
    str_of, to_bigint, tuple_of, type_error, unset_attr_error, update_v4_ip, update_v6_ip,
    update_v6_scope_id, value_error, value_from_bigint, value_from_u32, value_from_u128,
};

// Constant aliases from parse for readability.
const V4_LINKLOCAL_NET: (u32, u32) = V4_LINKLOCAL;
const V4_LOOPBACK_NET: (u32, u32) = V4_LOOPBACK;
const V4_MULTICAST_NET: (u32, u32) = V4_MULTICAST;
const V4_PUBLIC_NET: (u32, u32) = V4_PUBLIC;
const V4_RESERVED_NET: (u32, u32) = V4_RESERVED;
const V6_LINKLOCAL_NET: (u128, u128) = V6_LINKLOCAL;
const V6_MULTICAST_NET: (u128, u128) = V6_MULTICAST;
const V6_SITELOCAL_NET: (u128, u128) = V6_SITELOCAL;

// ── Helper: quick arg extractors ─────────────────────────────────────────────

fn self_arg(args: &[ExpandedCallArg], name: &'static str) -> Result<Value> {
    if args.len() != 1 || args[0].name.is_some() {
        let sig = Sig {
            qualname: name,
            params: &["self"],
            defaults: 0,
            kwonly: &[],
            var_kw: false,
        };
        let mut b = bind(&sig, args)?;
        return Ok(b.take_or_none(0));
    }
    Ok(args[0].value.clone())
}

fn two_args(
    args: &[ExpandedCallArg],
    name: &'static str,
    p0: &'static str,
    p1: &'static str,
) -> Result<(Value, Value)> {
    if args.len() == 2 && args[0].name.is_none() && args[1].name.is_none() {
        return Ok((args[0].value.clone(), args[1].value.clone()));
    }
    // Check positional/keyword binding with exact CPython Sig semantics.
    let params = [p0, p1];
    // For the rare error/kwarg case, build the signature with static names.
    if args.iter().any(|a| a.name.is_some()) {
        let mut s0: Option<Value> = None;
        let mut s1: Option<Value> = None;
        let mut pos = 0usize;
        for a in args {
            match &a.name {
                None => {
                    if pos == 0 {
                        s0 = Some(a.value.clone());
                    } else if pos == 1 {
                        s1 = Some(a.value.clone());
                    }
                    pos += 1;
                }
                Some(k) if k == params[0] => {
                    if s0.is_some() {
                        return Err(type_error(format!(
                            "{name}() got multiple values for argument '{k}'"
                        )));
                    }
                    s0 = Some(a.value.clone());
                }
                Some(k) if k == params[1] => {
                    if s1.is_some() {
                        return Err(type_error(format!(
                            "{name}() got multiple values for argument '{k}'"
                        )));
                    }
                    s1 = Some(a.value.clone());
                }
                Some(k) => {
                    return Err(type_error(format!(
                        "{name}() got an unexpected keyword argument '{k}'"
                    )));
                }
            }
        }
        if pos > 2 {
            return Err(type_error(format!(
                "{name}() takes 2 positional arguments but {pos} were given"
            )));
        }
        return match (s0, s1) {
            (Some(v0), Some(v1)) => Ok((v0, v1)),
            (None, Some(_)) => Err(type_error(format!(
                "{name}() missing 1 required positional argument: '{}'",
                params[0]
            ))),
            (Some(_), None) => Err(type_error(format!(
                "{name}() missing 1 required positional argument: '{}'",
                params[1]
            ))),
            (None, None) => Err(type_error(format!(
                "{name}() missing 2 required positional arguments: '{}' and '{}'",
                params[0], params[1]
            ))),
        };
    }
    if args.len() > 2 {
        return Err(type_error(format!(
            "{name}() takes 2 positional arguments but {} were given",
            args.len()
        )));
    }
    if args.len() == 1 {
        return Err(type_error(format!(
            "{name}() missing 1 required positional argument: '{}'",
            params[1]
        )));
    }
    Err(type_error(format!(
        "{name}() missing 2 required positional arguments: '{}' and '{}'",
        params[0], params[1]
    )))
}

// ── `_IPAddressBase` ─────────────────────────────────────────────────────────

pub(super) fn base_exploded(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_IPAddressBase.exploded")?;
    call_method(interp, &self_val, "_explode_shorthand_ip_string", vec![])
}

pub(super) fn base_compressed(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_IPAddressBase.compressed")?;
    Ok(Value::string(py_str(interp, &self_val)?))
}

pub(super) fn base_reverse_pointer(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_IPAddressBase.reverse_pointer")?;
    call_method(interp, &self_val, "_reverse_pointer", vec![])
}

pub(super) fn base_version(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_IPAddressBase.version")?;
    let ty = call_builtin(interp, "type", vec![self_val])?;
    let ty_s = py_str(interp, &ty)?;
    Err(not_implemented_error(format!(
        "{ty_s:>200} has no version specified"
    )))
}

pub(super) fn base_check_int_address(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, address) =
        two_args(args, "_IPAddressBase._check_int_address", "self", "address")?;
    let ver = interp.get_attr(&self_val, "_version")?;
    let all_ones = interp.get_attr(&self_val, "_ALL_ONES")?;
    let max_pl = interp.get_attr(&self_val, "_max_prefixlen")?;

    let addr_n = py_int(interp, &address)?;
    let ver_i = py_int(interp, &ver)?;
    if addr_n.is_negative() {
        return Err(address_value_error(format!(
            "{addr_n} (< 0) is not permitted as an IPv{ver_i} address"
        )));
    }
    let ones_n = py_int(interp, &all_ones)?;
    if addr_n > ones_n {
        let max_i = py_int(interp, &max_pl)?;
        return Err(address_value_error(format!(
            "{addr_n} (>= 2**{max_i}) is not permitted as an IPv{ver_i} address"
        )));
    }
    Ok(Value::none())
}

pub(super) fn base_check_packed_address(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let sig = Sig {
        qualname: "_IPAddressBase._check_packed_address",
        params: &["self", "address", "expected_len"],
        defaults: 0,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&sig, args)?;
    let self_val = b.take_or_none(0);
    let address = b.take_or_none(1);
    let expected_len = b.take_or_none(2);

    let len_val = call_builtin(interp, "len", vec![address.clone()])?;
    let addr_len = py_int(interp, &len_val)?;
    let exp_len = py_int(interp, &expected_len)?;
    if addr_len != exp_len {
        let ver = interp.get_attr(&self_val, "_version")?;
        let ver_i = py_int(interp, &ver)?;
        let shown = py_repr(interp, &address)?;
        return Err(address_value_error(format!(
            "{shown} (len {addr_len} != {exp_len}) is not permitted as an IPv{ver_i} address"
        )));
    }
    Ok(Value::none())
}

pub(super) fn base_ip_int_from_prefix(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, prefixlen) = two_args(
        args,
        "_IPAddressBase._ip_int_from_prefix",
        "cls",
        "prefixlen",
    )?;
    let all_ones = interp.get_attr(&cls, "_ALL_ONES")?;
    let shifted = interp.eval_binary(all_ones.clone(), BinaryOp::RShift, prefixlen)?;
    interp.eval_binary(all_ones, BinaryOp::BitXor, shifted)
}

pub(super) fn base_prefix_from_ip_int(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, ip_int_val) = two_args(args, "_IPAddressBase._prefix_from_ip_int", "cls", "ip_int")?;
    let max_pl_val = interp.get_attr(&cls, "_max_prefixlen")?;
    let max_pl = py_int(interp, &max_pl_val)?
        .to_u8()
        .ok_or_else(|| value_error("invalid _max_prefixlen"))?;
    let ip_n = py_int(interp, &ip_int_val)?;
    let ip_u128 = ip_n
        .to_u128()
        .ok_or_else(|| value_error("ip_int out of range"))?;
    match prefix_from_ip_int(ip_u128, max_pl) {
        Ok(pl) => Ok(Value::int(i64::from(pl))),
        Err(bytes) => Err(value_error(format!(
            "Netmask pattern {} mixes zeroes & ones",
            py_repr_bytes(&bytes)
        ))),
    }
}

pub(super) fn base_report_invalid_netmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_cls, netmask_str) = two_args(
        args,
        "_IPAddressBase._report_invalid_netmask",
        "cls",
        "netmask_str",
    )?;
    let shown = py_repr(interp, &netmask_str)?;
    Err(netmask_value_error(format!(
        "{shown} is not a valid netmask"
    )))
}

pub(super) fn base_prefix_from_prefix_string(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, prefixlen_str) = two_args(
        args,
        "_IPAddressBase._prefix_from_prefix_string",
        "cls",
        "prefixlen_str",
    )?;
    let max_pl_val = interp.get_attr(&cls, "_max_prefixlen")?;
    let max_pl = py_int(interp, &max_pl_val)?
        .to_u8()
        .ok_or_else(|| value_error("invalid _max_prefixlen"))?;

    let s = match str_of(&prefixlen_str) {
        Some(s) => s,
        None => {
            // Match CPython: calling .isascii() on non-str raises AttributeError.
            let is_ascii = call_method(interp, &prefixlen_str, "isascii", vec![])?;
            let is_ascii_b = interp.truthy_value(&is_ascii)?;
            let is_digit = if is_ascii_b {
                let d = call_method(interp, &prefixlen_str, "isdigit", vec![])?;
                interp.truthy_value(&d)?
            } else {
                false
            };
            if !is_digit {
                return call_method(interp, &cls, "_report_invalid_netmask", vec![prefixlen_str]);
            }
            py_str(interp, &prefixlen_str)?
        }
    };

    match parse_prefix_string(&s, max_pl) {
        Some(pl) => Ok(Value::int(i64::from(pl))),
        None => call_method(interp, &cls, "_report_invalid_netmask", vec![prefixlen_str]),
    }
}

pub(super) fn base_prefix_from_ip_string(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, ip_str) = two_args(
        args,
        "_IPAddressBase._prefix_from_ip_string",
        "cls",
        "ip_str",
    )?;

    let ip_int = match call_method(interp, &cls, "_ip_int_from_string", vec![ip_str.clone()]) {
        Ok(v) => v,
        Err(err) if is_address_value_error(interp, &err) => {
            return call_method(interp, &cls, "_report_invalid_netmask", vec![ip_str]);
        }
        Err(err) => return Err(err),
    };

    match call_method(interp, &cls, "_prefix_from_ip_int", vec![ip_int.clone()]) {
        Ok(pl) => return Ok(pl),
        Err(err) if is_builtin_exception(interp, &err, "ValueError") => {}
        Err(err) => return Err(err),
    }

    let all_ones = interp.get_attr(&cls, "_ALL_ONES")?;
    let inverted = interp.eval_binary(ip_int, BinaryOp::BitXor, all_ones)?;
    match call_method(interp, &cls, "_prefix_from_ip_int", vec![inverted]) {
        Ok(pl) => Ok(pl),
        Err(err) if is_builtin_exception(interp, &err, "ValueError") => {
            call_method(interp, &cls, "_report_invalid_netmask", vec![ip_str])
        }
        Err(err) => Err(err),
    }
}

pub(super) fn base_split_addr_prefix(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (cls, address) = two_args(args, "_IPAddressBase._split_addr_prefix", "cls", "address")?;
    let max_pl = interp.get_attr(&cls, "_max_prefixlen")?;

    if to_bigint(&address).is_some() || bytes_of(&address).is_some() {
        return Ok(Value::tuple(vec![address, max_pl]));
    }

    if let Some(items) = tuple_of(&address) {
        if items.len() > 1 {
            return Ok(address);
        }
        if items.is_empty() {
            return Err(index_error("tuple index out of range"));
        }
        return Ok(Value::tuple(vec![items[0].clone(), max_pl]));
    }

    let parts = split_optional_netmask_parts(interp, &address)?;
    if parts.len() > 1 {
        return Ok(Value::list(parts.into_iter().map(Value::string).collect()));
    }
    Ok(Value::tuple(vec![
        Value::string(parts.into_iter().next().unwrap_or_default()),
        max_pl,
    ]))
}

/// Internal Rust helper matching `_split_addr_prefix` + unpacking `addr, mask = ...`.
fn unpack_addr_prefix(
    interp: &mut Interpreter,
    self_val: &Value,
    address: &Value,
    max_prefixlen: u8,
) -> Result<(Value, Value)> {
    if to_bigint(address).is_some() || bytes_of(address).is_some() {
        return Ok((address.clone(), Value::int(i64::from(max_prefixlen))));
    }
    if let Some(items) = tuple_of(address) {
        return match items.len() {
            0 => Err(index_error("tuple index out of range")),
            1 => Ok((items[0].clone(), Value::int(i64::from(max_prefixlen)))),
            2 => Ok((items[0].clone(), items[1].clone())),
            _ => Err(value_error("too many values to unpack (expected 2)")),
        };
    }
    let _ = self_val;
    let parts = split_optional_netmask_parts(interp, address)?;
    if parts.len() == 2 {
        Ok((
            Value::string(parts[0].clone()),
            Value::string(parts[1].clone()),
        ))
    } else {
        Ok((
            Value::string(parts.into_iter().next().unwrap_or_default()),
            Value::int(i64::from(max_prefixlen)),
        ))
    }
}

pub(super) fn base_reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_IPAddressBase.__reduce__")?;
    let cls = class_of_value(&self_val)?;
    let s = py_str(interp, &self_val)?;
    Ok(Value::tuple(vec![
        cls,
        Value::tuple(vec![Value::string(s)]),
    ]))
}

// ── `_BaseAddress` ───────────────────────────────────────────────────────────

pub(super) fn addr_int(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseAddress.__int__")?;
    match get_state(&self_val) {
        Some(IpState::V4Addr { ip }) => Ok(value_from_u32(ip)),
        Some(IpState::V6Addr { ip, .. }) => Ok(value_from_u128(ip)),
        _ => interp.get_attr(&self_val, "_ip"),
    }
}

pub(super) fn addr_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseAddress.__eq__", "self", "other")?;
    match (get_state(&self_val), get_state(&other)) {
        (Some(IpState::V4Addr { ip: a }), Some(IpState::V4Addr { ip: b })) => {
            return Ok(Value::bool_(a == b));
        }
        (Some(IpState::V6Addr { ip: a, .. }), Some(IpState::V6Addr { ip: b, .. })) => {
            return Ok(Value::bool_(a == b));
        }
        (Some(IpState::V4Addr { .. }), Some(IpState::V6Addr { .. }))
        | (Some(IpState::V6Addr { .. }), Some(IpState::V4Addr { .. })) => {
            return Ok(Value::bool_(false));
        }
        _ => {}
    }

    let self_ip = match interp.get_attr(&self_val, "_ip") {
        Ok(v) => v,
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => {
            return Ok(Value::not_implemented());
        }
        Err(err) => return Err(err),
    };
    let other_ip = match interp.get_attr(&other, "_ip") {
        Ok(v) => v,
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => {
            return Ok(Value::not_implemented());
        }
        Err(err) => return Err(err),
    };
    if !py_cmp(interp, &self_ip, BinaryOp::Eq, &other_ip)? {
        return Ok(Value::bool_(false));
    }
    let self_ver = match interp.get_attr(&self_val, "_version") {
        Ok(v) => v,
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => {
            return Ok(Value::not_implemented());
        }
        Err(err) => return Err(err),
    };
    let other_ver = match interp.get_attr(&other, "_version") {
        Ok(v) => v,
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => {
            return Ok(Value::not_implemented());
        }
        Err(err) => return Err(err),
    };
    Ok(Value::bool_(py_cmp(
        interp,
        &self_ver,
        BinaryOp::Eq,
        &other_ver,
    )?))
}

pub(super) fn addr_lt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseAddress.__lt__", "self", "other")?;
    if !is_base_address(&other) {
        return Ok(Value::not_implemented());
    }
    match (get_state(&self_val), get_state(&other)) {
        (Some(IpState::V4Addr { ip: a }), Some(IpState::V4Addr { ip: b })) => {
            return Ok(Value::bool_(a < b));
        }
        (Some(IpState::V6Addr { ip: a, .. }), Some(IpState::V6Addr { ip: b, .. })) => {
            return Ok(Value::bool_(a < b));
        }
        (Some(IpState::V4Addr { .. }), Some(IpState::V6Addr { .. }))
        | (Some(IpState::V6Addr { .. }), Some(IpState::V4Addr { .. })) => {
            let s1 = py_str(interp, &self_val)?;
            let s2 = py_str(interp, &other)?;
            return Err(type_error(format!(
                "{s1} and {s2} are not of the same version"
            )));
        }
        _ => {}
    }
    let self_ver = interp.get_attr(&self_val, "_version")?;
    let other_ver = interp.get_attr(&other, "_version")?;
    if !py_cmp(interp, &self_ver, BinaryOp::Eq, &other_ver)? {
        let s1 = py_str(interp, &self_val)?;
        let s2 = py_str(interp, &other)?;
        return Err(type_error(format!(
            "{s1} and {s2} are not of the same version"
        )));
    }
    let self_ip = interp.get_attr(&self_val, "_ip")?;
    let other_ip = interp.get_attr(&other, "_ip")?;
    Ok(Value::bool_(py_cmp(
        interp,
        &self_ip,
        BinaryOp::Lt,
        &other_ip,
    )?))
}

/// `@functools.total_ordering` `__gt__`, `__le__`, `__ge__` shared by
/// `_BaseAddress` and `_BaseNetwork`.
pub(super) fn total_ordering_gt(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, other) = two_args(args, "__gt__", "self", "other")?;
    let lt = call_method(interp, &self_val, "__lt__", vec![other.clone()])?;
    if matches!(lt.kind(), ValueKind::NotImplemented) {
        return Ok(Value::not_implemented());
    }
    if interp.truthy_value(&lt)? {
        return Ok(Value::bool_(false));
    }
    Ok(Value::bool_(py_cmp(
        interp,
        &self_val,
        BinaryOp::Ne,
        &other,
    )?))
}

pub(super) fn total_ordering_le(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, other) = two_args(args, "__le__", "self", "other")?;
    let lt = call_method(interp, &self_val, "__lt__", vec![other.clone()])?;
    if matches!(lt.kind(), ValueKind::NotImplemented) {
        return Ok(Value::not_implemented());
    }
    if interp.truthy_value(&lt)? {
        return Ok(Value::bool_(true));
    }
    Ok(Value::bool_(py_cmp(
        interp,
        &self_val,
        BinaryOp::Eq,
        &other,
    )?))
}

pub(super) fn total_ordering_ge(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, other) = two_args(args, "__ge__", "self", "other")?;
    let lt = call_method(interp, &self_val, "__lt__", vec![other])?;
    if matches!(lt.kind(), ValueKind::NotImplemented) {
        return Ok(Value::not_implemented());
    }
    Ok(Value::bool_(!interp.truthy_value(&lt)?))
}

pub(super) fn addr_add(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseAddress.__add__", "self", "other")?;
    let Some(rhs) = to_bigint(&other) else {
        return Ok(Value::not_implemented());
    };
    let lhs = py_int(interp, &self_val)?;
    let cls = class_of_value(&self_val)?;
    call(interp, cls, vec![value_from_bigint(lhs + rhs)])
}

pub(super) fn addr_sub(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseAddress.__sub__", "self", "other")?;
    let Some(rhs) = to_bigint(&other) else {
        return Ok(Value::not_implemented());
    };
    let lhs = py_int(interp, &self_val)?;
    let cls = class_of_value(&self_val)?;
    call(interp, cls, vec![value_from_bigint(lhs - rhs)])
}

pub(super) fn addr_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseAddress.__repr__")?;
    let cls_name = class_name_of_value(&self_val);
    let s = py_str(interp, &self_val)?;
    Ok(Value::string(format!("{cls_name}({})", py_repr_str(&s))))
}

pub(super) fn addr_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseAddress.__str__")?;
    match get_state(&self_val) {
        Some(IpState::V4Addr { ip }) => Ok(Value::string(format_ipv4(ip))),
        Some(IpState::V6Addr { ip, .. }) => Ok(Value::string(format_ipv6(ip))),
        _ => {
            let ip = interp.get_attr(&self_val, "_ip")?;
            let formatted = call_method(interp, &self_val, "_string_from_ip_int", vec![ip])?;
            Ok(Value::string(py_str(interp, &formatted)?))
        }
    }
}

pub(super) fn addr_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseAddress.__hash__")?;
    let hex_str = match get_state(&self_val) {
        Some(IpState::V4Addr { ip }) => format!("{ip:#x}"),
        Some(IpState::V6Addr { ip, .. }) => format!("{ip:#x}"),
        _ => {
            let ip = interp.get_attr(&self_val, "_ip")?;
            let ip_int = call_builtin(interp, "int", vec![ip])?;
            let h = call_builtin(interp, "hex", vec![ip_int])?;
            return Ok(Value::int(py_hash(interp, &h)?));
        }
    };
    Ok(Value::int(py_hash(interp, &Value::string(hex_str))?))
}

pub(super) fn addr_get_address_key(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseAddress._get_address_key")?;
    let ver = interp.get_attr(&self_val, "_version")?;
    Ok(Value::tuple(vec![ver, self_val]))
}

pub(super) fn addr_reduce(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseAddress.__reduce__")?;
    let cls = class_of_value(&self_val)?;
    let ip = interp.get_attr(&self_val, "_ip")?;
    Ok(Value::tuple(vec![cls, Value::tuple(vec![ip])]))
}

pub(super) fn addr_format(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, fmt_val) = two_args(args, "_BaseAddress.__format__", "self", "fmt")?;
    let Some(fmt) = str_of(&fmt_val) else {
        return Err(type_error(format!(
            "__format__() argument must be str, not {}",
            value_type_name_str(&fmt_val)
        )));
    };
    if fmt.is_empty() || fmt.ends_with('s') {
        let s = py_str(interp, &self_val)?;
        return call_builtin(interp, "format", vec![Value::string(s), fmt_val]);
    }
    let Some(spec) = parse_ip_format_spec(&fmt) else {
        // Delegate to `object.__format__(self, fmt)` for exact TypeError message.
        let builtins = interp.load_module("builtins")?;
        let obj_cls = interp.get_attr(&builtins, "object")?;
        return call_method(interp, &obj_cls, "__format__", vec![self_val, fmt_val]);
    };
    let (ip, version, max_prefixlen) = match get_state(&self_val) {
        Some(IpState::V4Addr { ip }) => (u128::from(ip), 4u8, IPV4LENGTH),
        Some(IpState::V6Addr { ip, .. }) => (ip, 6u8, IPV6LENGTH),
        _ => {
            let ip_n = py_int(interp, &self_val)?
                .to_u128()
                .ok_or_else(|| value_error("address out of range"))?;
            let ver_attr = interp.get_attr(&self_val, "_version")?;
            let ver = py_int(interp, &ver_attr)?.to_u8().unwrap_or(4);
            let max_pl_attr = interp.get_attr(&self_val, "_max_prefixlen")?;
            let max_pl = py_int(interp, &max_pl_attr)?.to_u8().unwrap_or(32);
            (ip_n, ver, max_pl)
        }
    };
    Ok(Value::string(format_ip_numeric(
        ip,
        version,
        max_prefixlen,
        spec,
    )))
}

// ── `_BaseNetwork` ───────────────────────────────────────────────────────────

pub(super) fn net_repr(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.__repr__")?;
    let cls_name = class_name_of_value(&self_val);
    let s = py_str(interp, &self_val)?;
    Ok(Value::string(format!("{cls_name}({})", py_repr_str(&s))))
}

pub(super) fn net_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.__str__")?;
    let na = interp.get_attr(&self_val, "network_address")?;
    let pl = interp.get_attr(&self_val, "prefixlen")?;
    let na_s = py_str(interp, &na)?;
    let pl_n = py_int(interp, &pl)?;
    Ok(Value::string(format!("{na_s}/{pl_n}")))
}

pub(super) fn net_hosts(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.hosts")?;
    Ok(make_net_addr_iter(self_val, 1, true))
}

pub(super) fn net_iter(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.__iter__")?;
    Ok(make_net_addr_iter(self_val, 0, false))
}

pub(super) fn net_getitem(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, n_val) = two_args(args, "_BaseNetwork.__getitem__", "self", "n")?;
    // Match CPython: `if n >= 0:` (raises TypeError for slice or non-comparable objects).
    let ge_zero = py_cmp(interp, &n_val, BinaryOp::Ge, &Value::int(0))?;
    let (network, broadcast) = match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            (BigInt::from(network_ip), BigInt::from(bcast))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            (BigInt::from(network_ip), BigInt::from(bcast))
        }
        _ => {
            let na = interp.get_attr(&self_val, "network_address")?;
            let ba = interp.get_attr(&self_val, "broadcast_address")?;
            (py_int(interp, &na)?, py_int(interp, &ba)?)
        }
    };
    let n = to_bigint(&n_val).ok_or_else(|| {
        type_error(format!(
            "unsupported operand type(s) for +: 'int' and '{}'",
            value_type_name_str(&n_val)
        ))
    })?;
    let target = if ge_zero {
        let t = &network + &n;
        if t > broadcast {
            return Err(index_error("address out of range"));
        }
        t
    } else {
        let t = &broadcast + &n + BigInt::from(1u8);
        if t < network {
            return Err(index_error("address out of range"));
        }
        t
    };

    let addr_cls = interp.get_attr(&self_val, "_address_class")?;
    call(interp, addr_cls, vec![value_from_bigint(target)])
}

pub(super) fn net_lt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.__lt__", "self", "other")?;
    if !is_base_network(&other) {
        return Ok(Value::not_implemented());
    }
    match (get_state(&self_val), get_state(&other)) {
        (
            Some(IpState::V4Net {
                network_ip: na,
                netmask_ip: ma,
                ..
            }),
            Some(IpState::V4Net {
                network_ip: nb,
                netmask_ip: mb,
                ..
            }),
        ) => {
            return Ok(Value::bool_(if na != nb { na < nb } else { ma < mb }));
        }
        (
            Some(IpState::V6Net {
                network_ip: na,
                netmask_ip: ma,
                ..
            }),
            Some(IpState::V6Net {
                network_ip: nb,
                netmask_ip: mb,
                ..
            }),
        ) => {
            return Ok(Value::bool_(if na != nb { na < nb } else { ma < mb }));
        }
        (Some(IpState::V4Net { .. }), Some(IpState::V6Net { .. }))
        | (Some(IpState::V6Net { .. }), Some(IpState::V4Net { .. })) => {
            let s1 = py_str(interp, &self_val)?;
            let s2 = py_str(interp, &other)?;
            return Err(type_error(format!(
                "{s1} and {s2} are not of the same version"
            )));
        }
        _ => {}
    }

    let self_ver = interp.get_attr(&self_val, "_version")?;
    let other_ver = interp.get_attr(&other, "_version")?;
    if !py_cmp(interp, &self_ver, BinaryOp::Eq, &other_ver)? {
        let s1 = py_str(interp, &self_val)?;
        let s2 = py_str(interp, &other)?;
        return Err(type_error(format!(
            "{s1} and {s2} are not of the same version"
        )));
    }
    let na1 = interp.get_attr(&self_val, "network_address")?;
    let na2 = interp.get_attr(&other, "network_address")?;
    if py_cmp(interp, &na1, BinaryOp::Ne, &na2)? {
        return Ok(Value::bool_(py_cmp(interp, &na1, BinaryOp::Lt, &na2)?));
    }
    let m1 = interp.get_attr(&self_val, "netmask")?;
    let m2 = interp.get_attr(&other, "netmask")?;
    Ok(Value::bool_(py_cmp(interp, &m1, BinaryOp::Lt, &m2)?))
}

pub(super) fn net_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.__eq__", "self", "other")?;
    match (get_state(&self_val), get_state(&other)) {
        (
            Some(IpState::V4Net {
                network_ip: na,
                netmask_ip: ma,
                ..
            }),
            Some(IpState::V4Net {
                network_ip: nb,
                netmask_ip: mb,
                ..
            }),
        ) => {
            return Ok(Value::bool_(na == nb && ma == mb));
        }
        (
            Some(IpState::V6Net {
                network_ip: na,
                scope_id: sa,
                netmask_ip: ma,
                ..
            }),
            Some(IpState::V6Net {
                network_ip: nb,
                scope_id: sb,
                netmask_ip: mb,
                ..
            }),
        ) => {
            return Ok(Value::bool_(na == nb && sa == sb && ma == mb));
        }
        (Some(IpState::V4Net { .. }), Some(IpState::V6Net { .. }))
        | (Some(IpState::V6Net { .. }), Some(IpState::V4Net { .. })) => {
            return Ok(Value::bool_(false));
        }
        _ => {}
    }

    let get_or_ni = |interp: &mut Interpreter, obj: &Value, attr: &str| -> Result<Option<Value>> {
        match interp.get_attr(obj, attr) {
            Ok(v) => Ok(Some(v)),
            Err(err) if is_builtin_exception(interp, &err, "AttributeError") => Ok(None),
            Err(err) => Err(err),
        }
    };
    let (Some(v1), Some(v2)) = (
        get_or_ni(interp, &self_val, "_version")?,
        get_or_ni(interp, &other, "_version")?,
    ) else {
        return Ok(Value::not_implemented());
    };
    if !py_cmp(interp, &v1, BinaryOp::Eq, &v2)? {
        return Ok(Value::bool_(false));
    }
    let (Some(na1), Some(na2)) = (
        get_or_ni(interp, &self_val, "network_address")?,
        get_or_ni(interp, &other, "network_address")?,
    ) else {
        return Ok(Value::not_implemented());
    };
    if !py_cmp(interp, &na1, BinaryOp::Eq, &na2)? {
        return Ok(Value::bool_(false));
    }
    let (Some(m1), Some(m2)) = (
        get_or_ni(interp, &self_val, "netmask")?,
        get_or_ni(interp, &other, "netmask")?,
    ) else {
        return Ok(Value::not_implemented());
    };
    let mi1 = py_int(interp, &m1)?;
    let mi2 = py_int(interp, &m2)?;
    Ok(Value::bool_(mi1 == mi2))
}

pub(super) fn net_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.__hash__")?;
    let xored = match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => value_from_u32(network_ip ^ netmask_ip),
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => value_from_u128(network_ip ^ netmask_ip),
        _ => {
            let na = interp.get_attr(&self_val, "network_address")?;
            let nm = interp.get_attr(&self_val, "netmask")?;
            value_from_bigint(py_int(interp, &na)? ^ py_int(interp, &nm)?)
        }
    };
    Ok(Value::int(py_hash(interp, &xored)?))
}

pub(super) fn net_contains(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.__contains__", "self", "other")?;
    match (get_state(&self_val), get_state(&other)) {
        (
            Some(IpState::V4Net {
                network_ip,
                netmask_ip,
                ..
            }),
            Some(IpState::V4Addr { ip }),
        ) => {
            return Ok(Value::bool_((ip & netmask_ip) == network_ip));
        }
        (
            Some(IpState::V6Net {
                network_ip,
                netmask_ip,
                ..
            }),
            Some(IpState::V6Addr { ip, .. }),
        ) => {
            return Ok(Value::bool_((ip & netmask_ip) == network_ip));
        }
        (Some(IpState::V4Net { .. }), Some(IpState::V6Addr { .. }))
        | (Some(IpState::V6Net { .. }), Some(IpState::V4Addr { .. }))
        | (Some(IpState::V4Net { .. }), Some(IpState::V4Net { .. }))
        | (Some(IpState::V4Net { .. }), Some(IpState::V6Net { .. }))
        | (Some(IpState::V6Net { .. }), Some(IpState::V4Net { .. }))
        | (Some(IpState::V6Net { .. }), Some(IpState::V6Net { .. })) => {
            return Ok(Value::bool_(false));
        }
        _ => {}
    }

    let self_ver = interp.get_attr(&self_val, "_version")?;
    let other_ver = interp.get_attr(&other, "_version")?;
    if !py_cmp(interp, &self_ver, BinaryOp::Eq, &other_ver)? {
        return Ok(Value::bool_(false));
    }
    if is_base_network(&other) {
        return Ok(Value::bool_(false));
    }
    let other_ip = interp.get_attr(&other, "_ip")?;
    let netmask = interp.get_attr(&self_val, "netmask")?;
    let netmask_ip = interp.get_attr(&netmask, "_ip")?;
    let net_addr = interp.get_attr(&self_val, "network_address")?;
    let net_addr_ip = interp.get_attr(&net_addr, "_ip")?;
    let masked = interp.eval_binary(other_ip, BinaryOp::BitAnd, netmask_ip)?;
    Ok(Value::bool_(py_cmp(
        interp,
        &masked,
        BinaryOp::Eq,
        &net_addr_ip,
    )?))
}

pub(super) fn net_overlaps(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.overlaps", "self", "other")?;
    match (get_state(&self_val), get_state(&other)) {
        (
            Some(IpState::V4Net {
                network_ip: na,
                netmask_ip: ma,
                ..
            }),
            Some(IpState::V4Net {
                network_ip: nb,
                netmask_ip: mb,
                ..
            }),
        ) => {
            let ba = na | (ma ^ IPV4_ALL_ONES);
            let bb = nb | (mb ^ IPV4_ALL_ONES);
            let ov = (na & mb) == nb || (ba & mb) == nb || (nb & ma) == na || (bb & ma) == na;
            return Ok(Value::bool_(ov));
        }
        (
            Some(IpState::V6Net {
                network_ip: na,
                netmask_ip: ma,
                ..
            }),
            Some(IpState::V6Net {
                network_ip: nb,
                netmask_ip: mb,
                ..
            }),
        ) => {
            let ba = na | (ma ^ IPV6_ALL_ONES);
            let bb = nb | (mb ^ IPV6_ALL_ONES);
            let ov = (na & mb) == nb || (ba & mb) == nb || (nb & ma) == na || (bb & ma) == na;
            return Ok(Value::bool_(ov));
        }
        (Some(IpState::V4Net { .. }), Some(IpState::V6Net { .. }))
        | (Some(IpState::V6Net { .. }), Some(IpState::V4Net { .. })) => {
            return Ok(Value::bool_(false));
        }
        _ => {}
    }

    let na1 = interp.get_attr(&self_val, "network_address")?;
    if py_cmp(interp, &na1, BinaryOp::In, &other)? {
        return Ok(Value::bool_(true));
    }
    let ba1 = interp.get_attr(&self_val, "broadcast_address")?;
    if py_cmp(interp, &ba1, BinaryOp::In, &other)? {
        return Ok(Value::bool_(true));
    }
    let na2 = interp.get_attr(&other, "network_address")?;
    if py_cmp(interp, &na2, BinaryOp::In, &self_val)? {
        return Ok(Value::bool_(true));
    }
    let ba2 = interp.get_attr(&other, "broadcast_address")?;
    Ok(Value::bool_(py_cmp(interp, &ba2, BinaryOp::In, &self_val)?))
}

pub(super) fn net_hostmask(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.hostmask")?;
    if let Some(cached) = get_inst_dict_attr(&self_val, "hostmask") {
        return Ok(cached);
    }
    let val = match get_state(&self_val) {
        Some(IpState::V4Net { netmask_ip, .. }) => make_v4_addr(netmask_ip ^ IPV4_ALL_ONES)?,
        Some(IpState::V6Net { netmask_ip, .. }) => make_v6_addr(netmask_ip ^ IPV6_ALL_ONES, None)?,
        _ => {
            let nm = interp.get_attr(&self_val, "netmask")?;
            let all_ones = interp.get_attr(&self_val, "_ALL_ONES")?;
            let hm_int = py_int(interp, &nm)? ^ py_int(interp, &all_ones)?;
            let addr_cls = interp.get_attr(&self_val, "_address_class")?;
            call(interp, addr_cls, vec![value_from_bigint(hm_int)])?
        }
    };
    let _ = set_inst_attr(&self_val, "hostmask", val.clone());
    Ok(val)
}

pub(super) fn net_broadcast_address(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.broadcast_address")?;
    if let Some(cached) = get_inst_dict_attr(&self_val, "broadcast_address") {
        return Ok(cached);
    }
    let val = match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => make_v4_addr(network_ip | (netmask_ip ^ IPV4_ALL_ONES))?,
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => make_v6_addr(network_ip | (netmask_ip ^ IPV6_ALL_ONES), None)?,
        _ => {
            let na = interp.get_attr(&self_val, "network_address")?;
            let hm = interp.get_attr(&self_val, "hostmask")?;
            let ba_int = py_int(interp, &na)? | py_int(interp, &hm)?;
            let addr_cls = interp.get_attr(&self_val, "_address_class")?;
            call(interp, addr_cls, vec![value_from_bigint(ba_int)])?
        }
    };
    let _ = set_inst_attr(&self_val, "broadcast_address", val.clone());
    Ok(val)
}

pub(super) fn net_with_prefixlen(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.with_prefixlen")?;
    let na = interp.get_attr(&self_val, "network_address")?;
    let pl = interp.get_attr(&self_val, "_prefixlen")?;
    Ok(Value::string(format!(
        "{}/{}",
        py_str(interp, &na)?,
        py_int(interp, &pl)?
    )))
}

pub(super) fn net_with_netmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.with_netmask")?;
    let na = interp.get_attr(&self_val, "network_address")?;
    let nm = interp.get_attr(&self_val, "netmask")?;
    Ok(Value::string(format!(
        "{}/{}",
        py_str(interp, &na)?,
        py_str(interp, &nm)?
    )))
}

pub(super) fn net_with_hostmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.with_hostmask")?;
    let na = interp.get_attr(&self_val, "network_address")?;
    let hm = interp.get_attr(&self_val, "hostmask")?;
    Ok(Value::string(format!(
        "{}/{}",
        py_str(interp, &na)?,
        py_str(interp, &hm)?
    )))
}

pub(super) fn net_num_addresses(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.num_addresses")?;
    match get_state(&self_val) {
        Some(IpState::V4Net { prefixlen, .. }) => Ok(Value::int(1i64 << (IPV4LENGTH - prefixlen))),
        Some(IpState::V6Net { prefixlen, .. }) => {
            let bits = usize::from(IPV6LENGTH - prefixlen);
            Ok(value_from_bigint(BigInt::from(1u8) << bits))
        }
        _ => {
            let ba = interp.get_attr(&self_val, "broadcast_address")?;
            let na = interp.get_attr(&self_val, "network_address")?;
            Ok(value_from_bigint(
                py_int(interp, &ba)? - py_int(interp, &na)? + BigInt::from(1u8),
            ))
        }
    }
}

pub(super) fn net_address_class(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork._address_class")?;
    let ty = call_builtin(interp, "type", vec![self_val])?;
    let ty_s = py_str(interp, &ty)?;
    Err(not_implemented_error(format!(
        "{ty_s:>200} has no associated address class"
    )))
}

pub(super) fn net_prefixlen(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.prefixlen")?;
    interp.get_attr(&self_val, "_prefixlen")
}

pub(super) fn net_address_exclude(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.address_exclude", "self", "other")?;
    Ok(make_address_exclude_iter(self_val, other))
}

pub(super) fn net_compare_networks(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.compare_networks", "self", "other")?;
    let self_ver = interp.get_attr(&self_val, "_version")?;
    let other_ver = interp.get_attr(&other, "_version")?;
    if !py_cmp(interp, &self_ver, BinaryOp::Eq, &other_ver)? {
        let s1 = py_str(interp, &self_val)?;
        let s2 = py_str(interp, &other)?;
        return Err(type_error(format!(
            "{s1} and {s2} are not of the same type"
        )));
    }
    let na1 = interp.get_attr(&self_val, "network_address")?;
    let na2 = interp.get_attr(&other, "network_address")?;
    if py_cmp(interp, &na1, BinaryOp::Lt, &na2)? {
        return Ok(Value::int(-1));
    }
    if py_cmp(interp, &na1, BinaryOp::Gt, &na2)? {
        return Ok(Value::int(1));
    }
    let m1 = interp.get_attr(&self_val, "netmask")?;
    let m2 = interp.get_attr(&other, "netmask")?;
    if py_cmp(interp, &m1, BinaryOp::Lt, &m2)? {
        return Ok(Value::int(-1));
    }
    if py_cmp(interp, &m1, BinaryOp::Gt, &m2)? {
        return Ok(Value::int(1));
    }
    Ok(Value::int(0))
}

pub(super) fn net_get_networks_key(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork._get_networks_key")?;
    let ver = interp.get_attr(&self_val, "_version")?;
    let na = interp.get_attr(&self_val, "network_address")?;
    let nm = interp.get_attr(&self_val, "netmask")?;
    Ok(Value::tuple(vec![ver, na, nm]))
}

pub(super) fn net_subnets(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        qualname: "_BaseNetwork.subnets",
        params: &["self", "prefixlen_diff", "new_prefix"],
        defaults: 2,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&SIG, args)?;
    let self_val = b.take_or_none(0);
    let prefixlen_diff = b.take_or(1, || Value::int(1));
    let new_prefix = b.take(2);
    Ok(make_subnets_iter(self_val, prefixlen_diff, new_prefix))
}

pub(super) fn net_supernet(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        qualname: "_BaseNetwork.supernet",
        params: &["self", "prefixlen_diff", "new_prefix"],
        defaults: 2,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&SIG, args)?;
    let self_val = b.take_or_none(0);
    let prefixlen_diff_val = b.take_or(1, || Value::int(1));
    let new_prefix_val = b.take(2);

    let pl_attr = interp.get_attr(&self_val, "_prefixlen")?;
    let prefixlen = py_int(interp, &pl_attr)?
        .to_i64()
        .ok_or_else(|| value_error("invalid prefixlen"))?;
    if prefixlen == 0 {
        return Ok(self_val);
    }

    let mut diff_i64 = to_bigint(&prefixlen_diff_val)
        .and_then(|v| v.to_i64())
        .ok_or_else(|| type_error("prefixlen_diff must be an integer"))?;

    if let Some(np_val) = new_prefix_val
        && !matches!(np_val.kind(), ValueKind::None)
    {
        let np = to_bigint(&np_val)
            .and_then(|v| v.to_i64())
            .ok_or_else(|| type_error("new_prefix must be an integer"))?;
        if np > prefixlen {
            return Err(value_error("new prefix must be shorter"));
        }
        if diff_i64 != 1 {
            return Err(value_error("cannot set prefixlen_diff and new_prefix"));
        }
        diff_i64 = prefixlen - np;
    }

    let new_prefixlen = prefixlen - diff_i64;
    if new_prefixlen < 0 {
        return Err(value_error(format!(
            "current prefixlen is {prefixlen}, cannot have a prefixlen_diff of {diff_i64}"
        )));
    }
    if diff_i64 < 0 {
        return Err(value_error("negative shift count"));
    }

    let na_attr = interp.get_attr(&self_val, "network_address")?;
    let na_int = py_int(interp, &na_attr)?;
    let nm_attr = interp.get_attr(&self_val, "netmask")?;
    let nm_int = py_int(interp, &nm_attr)?;
    let shifted_mask = nm_int << (diff_i64 as usize);
    let new_addr = na_int & shifted_mask;
    let cls = class_of_value(&self_val)?;
    call(
        interp,
        cls,
        vec![Value::tuple(vec![
            value_from_bigint(new_addr),
            Value::int(new_prefixlen),
        ])],
    )
}

pub(super) fn net_is_subnet_of_static(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (a, b) = two_args(args, "_BaseNetwork._is_subnet_of", "a", "b")?;
    let res = (|| -> Result<bool> {
        let va = interp.get_attr(&a, "_version")?;
        let vb = interp.get_attr(&b, "_version")?;
        if !py_cmp(interp, &va, BinaryOp::Eq, &vb)? {
            let sa = py_str(interp, &a)?;
            let sb = py_str(interp, &b)?;
            return Err(type_error(format!(
                "{sa} and {sb} are not of the same version"
            )));
        }
        let na_a = interp.get_attr(&a, "network_address")?;
        let na_b = interp.get_attr(&b, "network_address")?;
        if !py_cmp(interp, &na_b, BinaryOp::Le, &na_a)? {
            return Ok(false);
        }
        let ba_a = interp.get_attr(&a, "broadcast_address")?;
        let ba_b = interp.get_attr(&b, "broadcast_address")?;
        py_cmp(interp, &ba_b, BinaryOp::Ge, &ba_a)
    })();
    match res {
        Ok(v) => Ok(Value::bool_(v)),
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => {
            let sa = py_str(interp, &a)?;
            let sb = py_str(interp, &b)?;
            Err(type_error(format!(
                "Unable to test subnet containment between {sa} and {sb}"
            )))
        }
        Err(err) => Err(err),
    }
}

pub(super) fn net_subnet_of(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.subnet_of", "self", "other")?;
    net_is_subnet_of_static(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: self_val,
            },
            ExpandedCallArg {
                name: None,
                value: other,
            },
        ],
    )
}

pub(super) fn net_supernet_of(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "_BaseNetwork.supernet_of", "self", "other")?;
    net_is_subnet_of_static(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: other,
            },
            ExpandedCallArg {
                name: None,
                value: self_val,
            },
        ],
    )
}

fn net_both_endpoints_prop(
    interp: &mut Interpreter,
    self_val: &Value,
    prop: &str,
) -> Result<Value> {
    let na = interp.get_attr(self_val, "network_address")?;
    let a = interp.get_attr(&na, prop)?;
    if !interp.truthy_value(&a)? {
        return Ok(Value::bool_(false));
    }
    let ba = interp.get_attr(self_val, "broadcast_address")?;
    let b = interp.get_attr(&ba, prop)?;
    Ok(Value::bool_(interp.truthy_value(&b)?))
}

pub(super) fn net_is_multicast(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_multicast")?;
    match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            Ok(Value::bool_(
                v4_in_net(network_ip, V4_MULTICAST_NET) && v4_in_net(bcast, V4_MULTICAST_NET),
            ))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            Ok(Value::bool_(
                v6_in_net(network_ip, V6_MULTICAST_NET) && v6_in_net(bcast, V6_MULTICAST_NET),
            ))
        }
        _ => net_both_endpoints_prop(interp, &self_val, "is_multicast"),
    }
}

pub(super) fn net_is_reserved(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_reserved")?;
    match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            Ok(Value::bool_(
                v4_in_net(network_ip, V4_RESERVED_NET) && v4_in_net(bcast, V4_RESERVED_NET),
            ))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            Ok(Value::bool_(
                v6_is_reserved(network_ip) && v6_is_reserved(bcast),
            ))
        }
        _ => net_both_endpoints_prop(interp, &self_val, "is_reserved"),
    }
}

pub(super) fn net_is_link_local(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_link_local")?;
    match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            Ok(Value::bool_(
                v4_in_net(network_ip, V4_LINKLOCAL_NET) && v4_in_net(bcast, V4_LINKLOCAL_NET),
            ))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            Ok(Value::bool_(
                v6_in_net(network_ip, V6_LINKLOCAL_NET) && v6_in_net(bcast, V6_LINKLOCAL_NET),
            ))
        }
        _ => net_both_endpoints_prop(interp, &self_val, "is_link_local"),
    }
}

pub(super) fn net_is_private(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_private")?;
    match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            Ok(Value::bool_(v4_net_is_private(network_ip, bcast)))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            Ok(Value::bool_(v6_net_is_private(network_ip, bcast)))
        }
        _ => {
            let constants = interp.get_attr(&self_val, "_constants")?;
            let priv_nets = interp.get_attr(&constants, "_private_networks")?;
            let na = interp.get_attr(&self_val, "network_address")?;
            let ba = interp.get_attr(&self_val, "broadcast_address")?;
            let it = call_builtin(interp, "iter", vec![priv_nets])?;
            loop {
                let pnet = match call_builtin(interp, "next", vec![it.clone()]) {
                    Ok(v) => v,
                    Err(err) if is_builtin_exception(interp, &err, "StopIteration") => break,
                    Err(err) => return Err(err),
                };
                if py_cmp(interp, &na, BinaryOp::In, &pnet)?
                    && py_cmp(interp, &ba, BinaryOp::In, &pnet)?
                {
                    return Ok(Value::bool_(true));
                }
            }
            Ok(Value::bool_(false))
        }
    }
}

pub(super) fn net_is_global(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_global")?;
    let priv_val = interp.get_attr(&self_val, "is_private")?;
    Ok(Value::bool_(!interp.truthy_value(&priv_val)?))
}

pub(super) fn net_is_unspecified(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_unspecified")?;
    match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            Ok(Value::bool_(network_ip == 0 && bcast == 0))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            Ok(Value::bool_(network_ip == 0 && bcast == 0))
        }
        _ => net_both_endpoints_prop(interp, &self_val, "is_unspecified"),
    }
}

pub(super) fn net_is_loopback(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseNetwork.is_loopback")?;
    match get_state(&self_val) {
        Some(IpState::V4Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
            Ok(Value::bool_(
                v4_in_net(network_ip, V4_LOOPBACK_NET) && v4_in_net(bcast, V4_LOOPBACK_NET),
            ))
        }
        Some(IpState::V6Net {
            network_ip,
            netmask_ip,
            ..
        }) => {
            let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
            Ok(Value::bool_(network_ip == 1 && bcast == 1))
        }
        _ => net_both_endpoints_prop(interp, &self_val, "is_loopback"),
    }
}

// ── `_BaseV4` ────────────────────────────────────────────────────────────────

pub(super) fn v4_explode_shorthand(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV4._explode_shorthand_ip_string")?;
    Ok(Value::string(py_str(interp, &self_val)?))
}

fn parse_v4_netmask(interp: &mut Interpreter, arg: &Value) -> Result<(u32, u8)> {
    if let Some(n) = to_bigint(arg) {
        if let Some(pl) = n.to_u8()
            && pl <= IPV4LENGTH
        {
            return Ok((v4_netmask_from_prefix(pl), pl));
        }
        let shown = py_repr(interp, arg)?;
        return Err(netmask_value_error(format!(
            "{shown} is not a valid netmask"
        )));
    }
    let s = match str_of(arg) {
        Some(s) => s,
        None => {
            // Trigger CPython's AttributeError on `.isascii()`.
            let _ = call_method(interp, arg, "isascii", vec![])?;
            py_str(interp, arg)?
        }
    };
    if let Some(pl) = parse_prefix_string(&s, IPV4LENGTH) {
        return Ok((v4_netmask_from_prefix(pl), pl));
    }
    if let Ok(ip_int) = parse_ipv4_str(&s) {
        if let Ok(pl) = prefix_from_ip_int(u128::from(ip_int), IPV4LENGTH) {
            return Ok((v4_netmask_from_prefix(pl), pl));
        }
        if let Ok(pl) = prefix_from_ip_int(u128::from(ip_int ^ IPV4_ALL_ONES), IPV4LENGTH) {
            return Ok((v4_netmask_from_prefix(pl), pl));
        }
    }
    let shown = py_repr(interp, arg)?;
    Err(netmask_value_error(format!(
        "{shown} is not a valid netmask"
    )))
}

pub(super) fn v4_make_netmask(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (cls, arg) = two_args(args, "_BaseV4._make_netmask", "cls", "arg")?;
    let (mask_ip, prefixlen) = parse_v4_netmask(interp, &arg)?;
    let _ = cls;
    let netmask = make_v4_addr(mask_ip)?;
    Ok(Value::tuple(vec![
        netmask,
        Value::int(i64::from(prefixlen)),
    ]))
}

pub(super) fn v4_ip_int_from_string(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_cls, ip_str_val) = two_args(args, "_BaseV4._ip_int_from_string", "cls", "ip_str")?;
    let ip_str = match str_of(&ip_str_val) {
        Some(s) => s,
        None => {
            if !interp.truthy_value(&ip_str_val)? {
                return Err(address_value_error("Address cannot be empty"));
            }
            let _ = call_method(interp, &ip_str_val, "split", vec![Value::string(".")])?;
            py_str(interp, &ip_str_val)?
        }
    };
    match parse_ipv4_str(&ip_str) {
        Ok(ip) => Ok(value_from_u32(ip)),
        Err(msg) => Err(address_value_error(msg)),
    }
}

pub(super) fn v4_parse_octet(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_cls, octet_val) = two_args(args, "_BaseV4._parse_octet", "cls", "octet_str")?;
    let s = match str_of(&octet_val) {
        Some(s) => s,
        None => {
            if !interp.truthy_value(&octet_val)? {
                return Err(value_error("Empty octet not permitted"));
            }
            let _ = call_method(interp, &octet_val, "isascii", vec![])?;
            py_str(interp, &octet_val)?
        }
    };
    match parse_ipv4_octet(&s) {
        Ok(v) => Ok(Value::int(i64::from(v))),
        Err(msg) => Err(value_error(msg)),
    }
}

pub(super) fn v4_string_from_ip_int(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_cls, ip_int_val) = two_args(args, "_BaseV4._string_from_ip_int", "cls", "ip_int")?;
    if let Some(n) = to_bigint(&ip_int_val)
        && let Some(u) = n.to_u32()
    {
        return Ok(Value::string(format_ipv4(u)));
    }
    let bytes_val = call_method(
        interp,
        &ip_int_val,
        "to_bytes",
        vec![Value::int(4), Value::string("big")],
    )?;
    let b = bytes_of(&bytes_val).ok_or_else(|| type_error("to_bytes did not return bytes"))?;
    let parts: Vec<String> = b.iter().map(|x| x.to_string()).collect();
    Ok(Value::string(parts.join(".")))
}

pub(super) fn v4_reverse_pointer(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV4._reverse_pointer")?;
    if let Some(IpState::V4Addr { ip }) = get_state(&self_val)
        && !is_ipv4_interface(&self_val)
    {
        return Ok(Value::string(reverse_pointer_v4(ip)));
    }
    let s = py_str(interp, &self_val)?;
    let rev: Vec<&str> = s.split('.').rev().collect();
    Ok(Value::string(format!("{}.in-addr.arpa", rev.join("."))))
}

pub(super) fn v4_max_prefixlen(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV4.max_prefixlen")?;
    interp.get_attr(&self_val, "_max_prefixlen")
}

pub(super) fn v4_version(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV4.version")?;
    interp.get_attr(&self_val, "_version")
}

// ── `IPv4Address` ────────────────────────────────────────────────────────────

fn parse_v4_addr_input(interp: &mut Interpreter, address: &Value) -> Result<u32> {
    if let Some(n) = to_bigint(address) {
        if n.is_negative() {
            return Err(address_value_error(format!(
                "{n} (< 0) is not permitted as an IPv4 address"
            )));
        }
        return match n.to_u32() {
            Some(v) => Ok(v),
            None => Err(address_value_error(format!(
                "{n} (>= 2**32) is not permitted as an IPv4 address"
            ))),
        };
    }
    if let Some(b) = bytes_of(address) {
        if b.len() != 4 {
            let shown = py_repr(interp, address)?;
            return Err(address_value_error(format!(
                "{shown} (len {} != 4) is not permitted as an IPv4 address",
                b.len()
            )));
        }
        return Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    }
    let addr_str = py_str(interp, address)?;
    if addr_str.contains('/') {
        let shown = py_repr(interp, address)?;
        return Err(address_value_error(format!("Unexpected '/' in {shown}")));
    }
    parse_ipv4_str(&addr_str).map_err(address_value_error)
}

pub(super) fn ipv4_addr_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, address) = two_args(args, "IPv4Address.__init__", "self", "address")?;
    let ip = parse_v4_addr_input(interp, &address)?;
    set_state(&self_val, IpState::V4Addr { ip })?;
    Ok(Value::none())
}

pub(super) fn ipv4_addr_get_ip(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address._ip")?;
    match get_state(&self_val) {
        Some(IpState::V4Addr { ip }) => Ok(value_from_u32(ip)),
        _ => Err(unset_attr_error(&self_val, "_ip")),
    }
}

pub(super) fn ipv4_addr_set_ip(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, val) = two_args(args, "IPv4Address._ip", "self", "value")?;
    let ip = py_int(interp, &val)?
        .to_u32()
        .ok_or_else(|| value_error("IPv4 _ip must be in 0..2**32"))?;
    if get_state(&self_val).is_some() {
        update_v4_ip(&self_val, ip)?;
    } else {
        set_state(&self_val, IpState::V4Addr { ip })?;
    }
    Ok(Value::none())
}

fn require_v4_ip(self_val: &Value) -> Result<u32> {
    match get_state(self_val) {
        Some(IpState::V4Addr { ip }) => Ok(ip),
        _ => Err(unset_attr_error(self_val, "_ip")),
    }
}

pub(super) fn ipv4_addr_packed(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.packed")?;
    let ip = require_v4_ip(&self_val)?;
    Ok(Value::bytes(ip.to_be_bytes().to_vec()))
}

pub(super) fn ipv4_addr_is_reserved(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_reserved")?;
    Ok(Value::bool_(v4_in_net(
        require_v4_ip(&self_val)?,
        V4_RESERVED_NET,
    )))
}

pub(super) fn ipv4_addr_is_private(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_private")?;
    Ok(Value::bool_(v4_is_private(require_v4_ip(&self_val)?)))
}

pub(super) fn ipv4_addr_is_global(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_global")?;
    Ok(Value::bool_(v4_is_global(require_v4_ip(&self_val)?)))
}

pub(super) fn ipv4_addr_is_multicast(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_multicast")?;
    Ok(Value::bool_(v4_in_net(
        require_v4_ip(&self_val)?,
        V4_MULTICAST_NET,
    )))
}

pub(super) fn ipv4_addr_is_unspecified(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_unspecified")?;
    Ok(Value::bool_(require_v4_ip(&self_val)? == 0))
}

pub(super) fn ipv4_addr_is_loopback(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_loopback")?;
    Ok(Value::bool_(v4_in_net(
        require_v4_ip(&self_val)?,
        V4_LOOPBACK_NET,
    )))
}

pub(super) fn ipv4_addr_is_link_local(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Address.is_link_local")?;
    Ok(Value::bool_(v4_in_net(
        require_v4_ip(&self_val)?,
        V4_LINKLOCAL_NET,
    )))
}

// ── `IPv4Interface` ──────────────────────────────────────────────────────────

pub(super) fn ipv4_iface_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, address) = two_args(args, "IPv4Interface.__init__", "self", "address")?;
    let (addr, mask) = unpack_addr_prefix(interp, &self_val, &address, IPV4LENGTH)?;
    let ip = parse_v4_addr_input(interp, &addr)?;
    set_state(&self_val, IpState::V4Addr { ip })?;

    let (netmask_ip, prefixlen) = parse_v4_netmask(interp, &mask)?;
    let net_ip = ip & netmask_ip;
    let network = make_v4_net(net_ip, prefixlen)?;
    let netmask = interp.get_attr(&network, "netmask")?;
    set_inst_attr(&self_val, "network", network)?;
    set_inst_attr(&self_val, "netmask", netmask)?;
    set_inst_attr(&self_val, "_prefixlen", Value::int(i64::from(prefixlen)))?;
    Ok(Value::none())
}

pub(super) fn ipv4_iface_hostmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.hostmask")?;
    if let Some(cached) = get_inst_dict_attr(&self_val, "hostmask") {
        return Ok(cached);
    }
    let network = interp.get_attr(&self_val, "network")?;
    let hm = interp.get_attr(&network, "hostmask")?;
    let _ = set_inst_attr(&self_val, "hostmask", hm.clone());
    Ok(hm)
}

pub(super) fn ipv4_iface_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.__str__")?;
    let ip = require_v4_ip(&self_val)?;
    let pl_attr = interp.get_attr(&self_val, "_prefixlen")?;
    let pl = py_int(interp, &pl_attr)?;
    Ok(Value::string(format!("{}/{pl}", format_ipv4(ip))))
}

pub(super) fn ipv4_iface_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "IPv4Interface.__eq__", "self", "other")?;
    let addr_eq_val = addr_eq(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: self_val.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: other.clone(),
            },
        ],
    )?;
    if matches!(addr_eq_val.kind(), ValueKind::NotImplemented)
        || !interp.truthy_value(&addr_eq_val)?
    {
        return Ok(addr_eq_val);
    }
    let self_net = interp.get_attr(&self_val, "network")?;
    match interp.get_attr(&other, "network") {
        Ok(other_net) => Ok(Value::bool_(py_cmp(
            interp,
            &self_net,
            BinaryOp::Eq,
            &other_net,
        )?)),
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => Ok(Value::bool_(false)),
        Err(err) => Err(err),
    }
}

pub(super) fn ipv4_iface_lt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "IPv4Interface.__lt__", "self", "other")?;
    let addr_lt_val = addr_lt(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: self_val.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: other.clone(),
            },
        ],
    )?;
    if matches!(addr_lt_val.kind(), ValueKind::NotImplemented) {
        return Ok(Value::not_implemented());
    }
    let addr_less = interp.truthy_value(&addr_lt_val)?;
    let self_net = interp.get_attr(&self_val, "network")?;
    match interp.get_attr(&other, "network") {
        Ok(other_net) => {
            if py_cmp(interp, &self_net, BinaryOp::Lt, &other_net)? {
                return Ok(Value::bool_(true));
            }
            Ok(Value::bool_(
                py_cmp(interp, &self_net, BinaryOp::Eq, &other_net)? && addr_less,
            ))
        }
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => Ok(Value::bool_(false)),
        Err(err) => Err(err),
    }
}

pub(super) fn ipv4_iface_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.__hash__")?;
    let ip = value_from_u32(require_v4_ip(&self_val)?);
    let pl = interp.get_attr(&self_val, "_prefixlen")?;
    let net = interp.get_attr(&self_val, "network")?;
    let na = interp.get_attr(&net, "network_address")?;
    let na_int = value_from_bigint(py_int(interp, &na)?);
    let tup = Value::tuple(vec![ip, pl, na_int]);
    Ok(Value::int(py_hash(interp, &tup)?))
}

pub(super) fn ipv4_iface_ip(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.ip")?;
    make_v4_addr(require_v4_ip(&self_val)?)
}

pub(super) fn ipv4_iface_with_prefixlen(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.with_prefixlen")?;
    let ip = require_v4_ip(&self_val)?;
    let pl_attr = interp.get_attr(&self_val, "_prefixlen")?;
    let pl = py_str(interp, &pl_attr)?;
    Ok(Value::string(format!("{}/{pl}", format_ipv4(ip))))
}

pub(super) fn ipv4_iface_with_netmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.with_netmask")?;
    let ip = require_v4_ip(&self_val)?;
    let nm_attr = interp.get_attr(&self_val, "netmask")?;
    let nm = py_str(interp, &nm_attr)?;
    Ok(Value::string(format!("{}/{nm}", format_ipv4(ip))))
}

pub(super) fn ipv4_iface_with_hostmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Interface.with_hostmask")?;
    let ip = require_v4_ip(&self_val)?;
    let hm_attr = interp.get_attr(&self_val, "hostmask")?;
    let hm = py_str(interp, &hm_attr)?;
    Ok(Value::string(format!("{}/{hm}", format_ipv4(ip))))
}

// ── `IPv4Network` ────────────────────────────────────────────────────────────

pub(super) fn ipv4_net_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        qualname: "IPv4Network.__init__",
        params: &["self", "address", "strict"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&SIG, args)?;
    let self_val = b.take_or_none(0);
    let address = b.take_or_none(1);
    let strict_val = b.take_or(2, || Value::bool_(true));
    let strict = interp.truthy_value(&strict_val)?;

    let (addr, mask) = unpack_addr_prefix(interp, &self_val, &address, IPV4LENGTH)?;
    let ip = parse_v4_addr_input(interp, &addr)?;
    let (netmask_ip, prefixlen) = parse_v4_netmask(interp, &mask)?;

    let network_addr = make_v4_addr(ip)?;
    let netmask = make_v4_addr(netmask_ip)?;
    set_inst_attr(&self_val, "network_address", network_addr)?;
    set_inst_attr(&self_val, "netmask", netmask)?;
    set_inst_attr(&self_val, "_prefixlen", Value::int(i64::from(prefixlen)))?;
    set_state(
        &self_val,
        IpState::V4Net {
            network_ip: ip,
            netmask_ip,
            prefixlen,
        },
    )?;

    if (ip & netmask_ip) != ip {
        if strict {
            let s = py_str(interp, &self_val)?;
            return Err(value_error(format!("{s} has host bits set")));
        }
        let masked_ip = ip & netmask_ip;
        set_inst_attr(&self_val, "network_address", make_v4_addr(masked_ip)?)?;
        set_state(
            &self_val,
            IpState::V4Net {
                network_ip: masked_ip,
                netmask_ip,
                prefixlen,
            },
        )?;
    }

    Ok(Value::none())
}

pub(super) fn ipv4_net_hosts(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Network.hosts")?;
    if let Some(IpState::V4Net {
        network_ip,
        prefixlen,
        ..
    }) = get_state(&self_val)
    {
        if prefixlen == IPV4LENGTH {
            return Ok(Value::list(vec![make_v4_addr(network_ip)?]));
        }
        if prefixlen == IPV4LENGTH - 1 {
            return Ok(make_net_addr_iter(self_val, 0, false));
        }
    }
    Ok(make_net_addr_iter(self_val, 1, true))
}

pub(super) fn ipv4_net_is_global(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv4Network.is_global")?;
    if let Some(IpState::V4Net {
        network_ip,
        netmask_ip,
        ..
    }) = get_state(&self_val)
    {
        let bcast = network_ip | (netmask_ip ^ IPV4_ALL_ONES);
        return Ok(Value::bool_(v4_net_is_global(network_ip, bcast)));
    }
    let na = interp.get_attr(&self_val, "network_address")?;
    let ba = interp.get_attr(&self_val, "broadcast_address")?;
    let pub_net = make_v4_net(V4_PUBLIC_NET.0, 10)?;
    let in_pub = py_cmp(interp, &na, BinaryOp::In, &pub_net)?
        && py_cmp(interp, &ba, BinaryOp::In, &pub_net)?;
    if in_pub {
        return Ok(Value::bool_(false));
    }
    let priv_val = interp.get_attr(&self_val, "is_private")?;
    Ok(Value::bool_(!interp.truthy_value(&priv_val)?))
}

// ── `_BaseV6` ────────────────────────────────────────────────────────────────

fn parse_v6_netmask(interp: &mut Interpreter, arg: &Value) -> Result<(u128, u8)> {
    if let Some(n) = to_bigint(arg) {
        if let Some(pl) = n.to_u8()
            && pl <= IPV6LENGTH
        {
            return Ok((v6_netmask_from_prefix(pl), pl));
        }
        let shown = py_repr(interp, arg)?;
        return Err(netmask_value_error(format!(
            "{shown} is not a valid netmask"
        )));
    }
    let s = match str_of(arg) {
        Some(s) => s,
        None => {
            let _ = call_method(interp, arg, "isascii", vec![])?;
            py_str(interp, arg)?
        }
    };
    if let Some(pl) = parse_prefix_string(&s, IPV6LENGTH) {
        return Ok((v6_netmask_from_prefix(pl), pl));
    }
    let shown = py_repr(interp, arg)?;
    Err(netmask_value_error(format!(
        "{shown} is not a valid netmask"
    )))
}

pub(super) fn v6_make_netmask(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_cls, arg) = two_args(args, "_BaseV6._make_netmask", "cls", "arg")?;
    let (mask_ip, prefixlen) = parse_v6_netmask(interp, &arg)?;
    let netmask = make_v6_addr(mask_ip, None)?;
    Ok(Value::tuple(vec![
        netmask,
        Value::int(i64::from(prefixlen)),
    ]))
}

pub(super) fn v6_ip_int_from_string(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_cls, ip_str_val) = two_args(args, "_BaseV6._ip_int_from_string", "cls", "ip_str")?;
    let ip_str = match str_of(&ip_str_val) {
        Some(s) => s,
        None => {
            if !interp.truthy_value(&ip_str_val)? {
                return Err(address_value_error("Address cannot be empty"));
            }
            let _ = call_method(interp, &ip_str_val, "split", vec![Value::string(":")])?;
            py_str(interp, &ip_str_val)?
        }
    };
    match parse_ipv6_str(&ip_str) {
        Ok(ip) => Ok(value_from_u128(ip)),
        Err(msg) => Err(address_value_error(msg)),
    }
}

pub(super) fn v6_parse_hextet(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (_cls, hextet_val) = two_args(args, "_BaseV6._parse_hextet", "cls", "hextet_str")?;
    let s = py_str(interp, &hextet_val)?;
    match parse_ipv6_hextet(&s) {
        Ok(v) => Ok(Value::int(i64::from(v))),
        Err(msg) => Err(value_error(msg)),
    }
}

pub(super) fn v6_compress_hextets(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (_cls, hextets_val) = two_args(args, "_BaseV6._compress_hextets", "cls", "hextets")?;
    let list_val = call_builtin(interp, "list", vec![hextets_val])?;
    let items: Vec<Value> = match list_val.kind() {
        ValueKind::List(r) => r.clone(),
        _ => Vec::new(),
    };
    let mut parts = Vec::with_capacity(items.len());
    for item in &items {
        parts.push(py_str(interp, item)?);
    }
    let compressed = compress_hextets(parts);
    Ok(Value::list(
        compressed.into_iter().map(Value::string).collect(),
    ))
}

pub(super) fn v6_string_from_ip_int(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig {
        qualname: "_BaseV6._string_from_ip_int",
        params: &["cls", "ip_int"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&SIG, args)?;
    let cls = b.take_or_none(0);
    let ip_int_val = match b.take(1) {
        Some(v) if !matches!(v.kind(), ValueKind::None) => v,
        _ => {
            let attr = interp.get_attr(&cls, "_ip")?;
            call_builtin(interp, "int", vec![attr])?
        }
    };
    let n = py_int(interp, &ip_int_val)?;
    if n > BigInt::from(IPV6_ALL_ONES) {
        return Err(value_error("IPv6 address is too large"));
    }
    let u = n
        .to_u128()
        .ok_or_else(|| value_error("IPv6 address is negative"))?;
    Ok(Value::string(format_ipv6(u)))
}

pub(super) fn v6_explode_shorthand(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV6._explode_shorthand_ip_string")?;
    let ip_str = if is_ipv6_network(&self_val) {
        let na = interp.get_attr(&self_val, "network_address")?;
        py_str(interp, &na)?
    } else if is_ipv6_interface(&self_val) {
        let ip = interp.get_attr(&self_val, "ip")?;
        py_str(interp, &ip)?
    } else {
        py_str(interp, &self_val)?
    };
    // Exact CPython 3.12.3 behavior: parses `ip_str` via `_ip_int_from_string`
    // (so scoped IPv6Address raises AddressValueError just like CPython 3.12.3).
    let ip_int = parse_ipv6_str(&ip_str).map_err(address_value_error)?;
    let exploded = explode_ipv6(ip_int);
    if is_base_network(&self_val) || is_ipv6_interface(&self_val) {
        let pl_attr = interp.get_attr(&self_val, "_prefixlen")?;
        let pl = py_int(interp, &pl_attr)?;
        return Ok(Value::string(format!("{exploded}/{pl}")));
    }
    Ok(Value::string(exploded))
}

pub(super) fn v6_reverse_pointer(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV6._reverse_pointer")?;
    let exploded_val = interp.get_attr(&self_val, "exploded")?;
    let exploded = py_str(interp, &exploded_val)?;
    Ok(Value::string(reverse_pointer_v6_from_exploded(&exploded)))
}

pub(super) fn v6_split_scope_id(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    const SIG: Sig = Sig {
        qualname: "_BaseV6._split_scope_id",
        params: &["ip_str"],
        defaults: 0,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&SIG, args)?;
    let ip_str_val = b.take_or_none(0);
    let s = match str_of(&ip_str_val) {
        Some(s) => s,
        None => {
            let _ = call_method(interp, &ip_str_val, "partition", vec![Value::string("%")])?;
            py_str(interp, &ip_str_val)?
        }
    };
    let (addr, scope) = split_scope_id(&s).map_err(address_value_error)?;
    let scope_val = match scope {
        Some(sc) => Value::string(sc),
        None => Value::none(),
    };
    Ok(Value::tuple(vec![Value::string(addr), scope_val]))
}

pub(super) fn v6_max_prefixlen(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV6.max_prefixlen")?;
    interp.get_attr(&self_val, "_max_prefixlen")
}

pub(super) fn v6_version(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "_BaseV6.version")?;
    interp.get_attr(&self_val, "_version")
}

// ── `IPv6Address` ────────────────────────────────────────────────────────────

fn parse_v6_addr_input(
    interp: &mut Interpreter,
    address: &Value,
) -> Result<(u128, Option<String>)> {
    if let Some(n) = to_bigint(address) {
        if n.is_negative() {
            return Err(address_value_error(format!(
                "{n} (< 0) is not permitted as an IPv6 address"
            )));
        }
        return match n.to_u128() {
            Some(v) => Ok((v, None)),
            None => Err(address_value_error(format!(
                "{n} (>= 2**128) is not permitted as an IPv6 address"
            ))),
        };
    }
    if let Some(b) = bytes_of(address) {
        if b.len() != 16 {
            let shown = py_repr(interp, address)?;
            return Err(address_value_error(format!(
                "{shown} (len {} != 16) is not permitted as an IPv6 address",
                b.len()
            )));
        }
        let mut arr = [0u8; 16];
        arr.copy_from_slice(&b);
        return Ok((u128::from_be_bytes(arr), None));
    }
    let addr_str = py_str(interp, address)?;
    if addr_str.contains('/') {
        let shown = py_repr(interp, address)?;
        return Err(address_value_error(format!("Unexpected '/' in {shown}")));
    }
    let (addr_part, scope_id) = split_scope_id(&addr_str).map_err(address_value_error)?;
    let scope_owned = scope_id.map(str::to_string);
    let ip = parse_ipv6_str(addr_part).map_err(address_value_error)?;
    Ok((ip, scope_owned))
}

pub(super) fn ipv6_addr_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, address) = two_args(args, "IPv6Address.__init__", "self", "address")?;
    let (ip, scope_id) = parse_v6_addr_input(interp, &address)?;
    set_state(&self_val, IpState::V6Addr { ip, scope_id })?;
    Ok(Value::none())
}

fn require_v6_state(self_val: &Value) -> Result<(u128, Option<String>)> {
    match get_state(self_val) {
        Some(IpState::V6Addr { ip, scope_id }) => Ok((ip, scope_id)),
        _ => Err(unset_attr_error(self_val, "_ip")),
    }
}

pub(super) fn ipv6_addr_get_ip(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address._ip")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(value_from_u128(ip))
}

pub(super) fn ipv6_addr_set_ip(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, val) = two_args(args, "IPv6Address._ip", "self", "value")?;
    let ip = py_int(interp, &val)?
        .to_u128()
        .ok_or_else(|| value_error("IPv6 _ip must be in 0..2**128"))?;
    if get_state(&self_val).is_some() {
        update_v6_ip(&self_val, ip)?;
    } else {
        set_state(&self_val, IpState::V6Addr { ip, scope_id: None })?;
    }
    Ok(Value::none())
}

pub(super) fn ipv6_addr_get_scope_id(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address._scope_id")?;
    match get_state(&self_val) {
        Some(IpState::V6Addr { scope_id, .. }) => Ok(match scope_id {
            Some(s) => Value::string(s),
            None => Value::none(),
        }),
        _ => Err(unset_attr_error(&self_val, "_scope_id")),
    }
}

pub(super) fn ipv6_addr_set_scope_id(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let (self_val, val) = two_args(args, "IPv6Address._scope_id", "self", "value")?;
    let scope = if matches!(val.kind(), ValueKind::None) {
        None
    } else {
        Some(py_str(interp, &val)?)
    };
    if get_state(&self_val).is_some() {
        update_v6_scope_id(&self_val, scope)?;
    } else {
        set_state(
            &self_val,
            IpState::V6Addr {
                ip: 0,
                scope_id: scope,
            },
        )?;
    }
    Ok(Value::none())
}

pub(super) fn ipv6_addr_str(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.__str__")?;
    let (ip, scope_id) = require_v6_state(&self_val)?;
    let base = format_ipv6(ip);
    Ok(Value::string(match scope_id {
        Some(sc) if !sc.is_empty() => format!("{base}%{sc}"),
        _ => base,
    }))
}

pub(super) fn ipv6_addr_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.__hash__")?;
    let (ip, scope_id) = require_v6_state(&self_val)?;
    let scope_val = match scope_id {
        Some(sc) => Value::string(sc),
        None => Value::none(),
    };
    let tup = Value::tuple(vec![value_from_u128(ip), scope_val]);
    Ok(Value::int(py_hash(interp, &tup)?))
}

pub(super) fn ipv6_addr_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "IPv6Address.__eq__", "self", "other")?;
    match (get_state(&self_val), get_state(&other)) {
        (
            Some(IpState::V6Addr {
                ip: a,
                scope_id: sa,
            }),
            Some(IpState::V6Addr {
                ip: b,
                scope_id: sb,
            }),
        ) => return Ok(Value::bool_(a == b && sa == sb)),
        (Some(IpState::V6Addr { .. }), Some(IpState::V4Addr { .. })) => {
            return Ok(Value::bool_(false));
        }
        _ => {}
    }
    let addr_eq_val = addr_eq(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: self_val.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: other.clone(),
            },
        ],
    )?;
    if matches!(addr_eq_val.kind(), ValueKind::NotImplemented) {
        return Ok(Value::not_implemented());
    }
    if !interp.truthy_value(&addr_eq_val)? {
        return Ok(Value::bool_(false));
    }
    let (_, self_scope) = require_v6_state(&self_val)?;
    let self_scope_val = match self_scope {
        Some(s) => Value::string(s),
        None => Value::none(),
    };
    let other_scope_val = match interp.get_attr(&other, "_scope_id") {
        Ok(v) => v,
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => Value::none(),
        Err(err) => return Err(err),
    };
    Ok(Value::bool_(py_cmp(
        interp,
        &self_scope_val,
        BinaryOp::Eq,
        &other_scope_val,
    )?))
}

pub(super) fn ipv6_addr_reduce(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.__reduce__")?;
    let cls = class_of_value(&self_val)?;
    let s = py_str(interp, &self_val)?;
    Ok(Value::tuple(vec![
        cls,
        Value::tuple(vec![Value::string(s)]),
    ]))
}

pub(super) fn ipv6_addr_scope_id(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.scope_id")?;
    let (_, scope_id) = require_v6_state(&self_val)?;
    Ok(match scope_id {
        Some(s) => Value::string(s),
        None => Value::none(),
    })
}

pub(super) fn ipv6_addr_packed(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.packed")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bytes(ip.to_be_bytes().to_vec()))
}

pub(super) fn ipv6_addr_is_multicast(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_multicast")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(v6_in_net(ip, V6_MULTICAST_NET)))
}

pub(super) fn ipv6_addr_is_reserved(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_reserved")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(v6_is_reserved(ip)))
}

pub(super) fn ipv6_addr_is_link_local(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_link_local")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(v6_in_net(ip, V6_LINKLOCAL_NET)))
}

pub(super) fn ipv6_addr_is_site_local(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_site_local")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(v6_in_net(ip, V6_SITELOCAL_NET)))
}

pub(super) fn ipv6_addr_is_private(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_private")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(v6_is_private(ip)))
}

pub(super) fn ipv6_addr_is_global(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_global")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(!v6_is_private(ip)))
}

pub(super) fn ipv6_addr_is_unspecified(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_unspecified")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(ip == 0))
}

pub(super) fn ipv6_addr_is_loopback(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.is_loopback")?;
    let (ip, _) = require_v6_state(&self_val)?;
    Ok(Value::bool_(ip == 1))
}

pub(super) fn ipv6_addr_ipv4_mapped(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.ipv4_mapped")?;
    let (ip, _) = require_v6_state(&self_val)?;
    match v6_ipv4_mapped(ip) {
        Some(v4) => make_v4_addr(v4),
        None => Ok(Value::none()),
    }
}

pub(super) fn ipv6_addr_teredo(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.teredo")?;
    let (ip, _) = require_v6_state(&self_val)?;
    match v6_teredo(ip) {
        Some((server, client)) => Ok(Value::tuple(vec![
            make_v4_addr(server)?,
            make_v4_addr(client)?,
        ])),
        None => Ok(Value::none()),
    }
}

pub(super) fn ipv6_addr_sixtofour(
    _interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Address.sixtofour")?;
    let (ip, _) = require_v6_state(&self_val)?;
    match v6_sixtofour(ip) {
        Some(v4) => make_v4_addr(v4),
        None => Ok(Value::none()),
    }
}

// ── `IPv6Interface` ──────────────────────────────────────────────────────────

pub(super) fn ipv6_iface_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, address) = two_args(args, "IPv6Interface.__init__", "self", "address")?;
    let (addr, mask) = unpack_addr_prefix(interp, &self_val, &address, IPV6LENGTH)?;
    let (ip, scope_id) = parse_v6_addr_input(interp, &addr)?;
    set_state(
        &self_val,
        IpState::V6Addr {
            ip,
            scope_id: scope_id.clone(),
        },
    )?;

    let (netmask_ip, prefixlen) = parse_v6_netmask(interp, &mask)?;
    let masked_ip = ip & netmask_ip;
    // Match CPython 3.12.3: if host bits were set, `IPv6Address(packed & netmask)`
    // constructs from int and drops `scope_id`; otherwise preserves `scope_id`.
    let net_scope = if masked_ip != ip { None } else { scope_id };
    let network = make_v6_net(masked_ip, net_scope, prefixlen)?;
    let netmask = interp.get_attr(&network, "netmask")?;
    set_inst_attr(&self_val, "network", network)?;
    set_inst_attr(&self_val, "netmask", netmask)?;
    set_inst_attr(&self_val, "_prefixlen", Value::int(i64::from(prefixlen)))?;
    Ok(Value::none())
}

pub(super) fn ipv6_iface_hostmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.hostmask")?;
    if let Some(cached) = get_inst_dict_attr(&self_val, "hostmask") {
        return Ok(cached);
    }
    let network = interp.get_attr(&self_val, "network")?;
    let hm = interp.get_attr(&network, "hostmask")?;
    let _ = set_inst_attr(&self_val, "hostmask", hm.clone());
    Ok(hm)
}

pub(super) fn ipv6_iface_str(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.__str__")?;
    let (ip, scope_id) = require_v6_state(&self_val)?;
    let base = format_ipv6(ip);
    let addr_s = match scope_id {
        Some(sc) if !sc.is_empty() => format!("{base}%{sc}"),
        _ => base,
    };
    let pl_attr = interp.get_attr(&self_val, "_prefixlen")?;
    let pl = py_int(interp, &pl_attr)?;
    Ok(Value::string(format!("{addr_s}/{pl}")))
}

pub(super) fn ipv6_iface_eq(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "IPv6Interface.__eq__", "self", "other")?;
    let addr_eq_val = ipv6_addr_eq(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: self_val.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: other.clone(),
            },
        ],
    )?;
    if matches!(addr_eq_val.kind(), ValueKind::NotImplemented)
        || !interp.truthy_value(&addr_eq_val)?
    {
        return Ok(addr_eq_val);
    }
    let self_net = interp.get_attr(&self_val, "network")?;
    match interp.get_attr(&other, "network") {
        Ok(other_net) => Ok(Value::bool_(py_cmp(
            interp,
            &self_net,
            BinaryOp::Eq,
            &other_net,
        )?)),
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => Ok(Value::bool_(false)),
        Err(err) => Err(err),
    }
}

pub(super) fn ipv6_iface_lt(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let (self_val, other) = two_args(args, "IPv6Interface.__lt__", "self", "other")?;
    let addr_lt_val = addr_lt(
        interp,
        &[
            ExpandedCallArg {
                name: None,
                value: self_val.clone(),
            },
            ExpandedCallArg {
                name: None,
                value: other.clone(),
            },
        ],
    )?;
    if matches!(addr_lt_val.kind(), ValueKind::NotImplemented) {
        return Ok(Value::not_implemented());
    }
    let addr_less = interp.truthy_value(&addr_lt_val)?;
    let self_net = interp.get_attr(&self_val, "network")?;
    match interp.get_attr(&other, "network") {
        Ok(other_net) => {
            if py_cmp(interp, &self_net, BinaryOp::Lt, &other_net)? {
                return Ok(Value::bool_(true));
            }
            Ok(Value::bool_(
                py_cmp(interp, &self_net, BinaryOp::Eq, &other_net)? && addr_less,
            ))
        }
        Err(err) if is_builtin_exception(interp, &err, "AttributeError") => Ok(Value::bool_(false)),
        Err(err) => Err(err),
    }
}

pub(super) fn ipv6_iface_hash(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.__hash__")?;
    let (ip, _) = require_v6_state(&self_val)?;
    let pl = interp.get_attr(&self_val, "_prefixlen")?;
    let net = interp.get_attr(&self_val, "network")?;
    let na = interp.get_attr(&net, "network_address")?;
    let na_int = value_from_bigint(py_int(interp, &na)?);
    let tup = Value::tuple(vec![value_from_u128(ip), pl, na_int]);
    Ok(Value::int(py_hash(interp, &tup)?))
}

pub(super) fn ipv6_iface_ip(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.ip")?;
    let (ip, _) = require_v6_state(&self_val)?;
    make_v6_addr(ip, None)
}

pub(super) fn ipv6_iface_with_prefixlen(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.with_prefixlen")?;
    let (ip, _) = require_v6_state(&self_val)?;
    let pl_attr = interp.get_attr(&self_val, "_prefixlen")?;
    let pl = py_str(interp, &pl_attr)?;
    Ok(Value::string(format!("{}/{pl}", format_ipv6(ip))))
}

pub(super) fn ipv6_iface_with_netmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.with_netmask")?;
    let (ip, _) = require_v6_state(&self_val)?;
    let nm_attr = interp.get_attr(&self_val, "netmask")?;
    let nm = py_str(interp, &nm_attr)?;
    Ok(Value::string(format!("{}/{nm}", format_ipv6(ip))))
}

pub(super) fn ipv6_iface_with_hostmask(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.with_hostmask")?;
    let (ip, _) = require_v6_state(&self_val)?;
    let hm_attr = interp.get_attr(&self_val, "hostmask")?;
    let hm = py_str(interp, &hm_attr)?;
    Ok(Value::string(format!("{}/{hm}", format_ipv6(ip))))
}

pub(super) fn ipv6_iface_is_unspecified(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.is_unspecified")?;
    let (ip, _) = require_v6_state(&self_val)?;
    if ip != 0 {
        return Ok(Value::bool_(false));
    }
    let net = interp.get_attr(&self_val, "network")?;
    let u = interp.get_attr(&net, "is_unspecified")?;
    Ok(Value::bool_(interp.truthy_value(&u)?))
}

pub(super) fn ipv6_iface_is_loopback(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Interface.is_loopback")?;
    let (ip, _) = require_v6_state(&self_val)?;
    if ip != 1 {
        return Ok(Value::bool_(false));
    }
    let net = interp.get_attr(&self_val, "network")?;
    let lo = interp.get_attr(&net, "is_loopback")?;
    Ok(Value::bool_(interp.truthy_value(&lo)?))
}

// ── `IPv6Network` ────────────────────────────────────────────────────────────

pub(super) fn ipv6_net_init(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    const SIG: Sig = Sig {
        qualname: "IPv6Network.__init__",
        params: &["self", "address", "strict"],
        defaults: 1,
        kwonly: &[],
        var_kw: false,
    };
    let mut b = bind(&SIG, args)?;
    let self_val = b.take_or_none(0);
    let address = b.take_or_none(1);
    let strict_val = b.take_or(2, || Value::bool_(true));
    let strict = interp.truthy_value(&strict_val)?;

    let (addr, mask) = unpack_addr_prefix(interp, &self_val, &address, IPV6LENGTH)?;
    let (ip, scope_id) = parse_v6_addr_input(interp, &addr)?;
    let (netmask_ip, prefixlen) = parse_v6_netmask(interp, &mask)?;

    let network_addr = make_v6_addr(ip, scope_id.clone())?;
    let netmask = make_v6_addr(netmask_ip, None)?;
    set_inst_attr(&self_val, "network_address", network_addr)?;
    set_inst_attr(&self_val, "netmask", netmask)?;
    set_inst_attr(&self_val, "_prefixlen", Value::int(i64::from(prefixlen)))?;
    set_state(
        &self_val,
        IpState::V6Net {
            network_ip: ip,
            scope_id: scope_id.clone(),
            netmask_ip,
            prefixlen,
        },
    )?;

    if (ip & netmask_ip) != ip {
        if strict {
            let s = py_str(interp, &self_val)?;
            return Err(value_error(format!("{s} has host bits set")));
        }
        let masked_ip = ip & netmask_ip;
        set_inst_attr(&self_val, "network_address", make_v6_addr(masked_ip, None)?)?;
        set_state(
            &self_val,
            IpState::V6Net {
                network_ip: masked_ip,
                scope_id: None,
                netmask_ip,
                prefixlen,
            },
        )?;
    }

    Ok(Value::none())
}

pub(super) fn ipv6_net_hosts(_interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Network.hosts")?;
    if let Some(IpState::V6Net {
        network_ip,
        scope_id,
        prefixlen,
        ..
    }) = get_state(&self_val)
    {
        if prefixlen == IPV6LENGTH {
            return Ok(Value::list(vec![make_v6_addr(network_ip, scope_id)?]));
        }
        if prefixlen == IPV6LENGTH - 1 {
            return Ok(make_net_addr_iter(self_val, 0, false));
        }
    }
    // RFC 4291: exclude network_address (Subnet-Router anycast), include last address.
    Ok(make_net_addr_iter(self_val, 1, false))
}

pub(super) fn ipv6_net_is_site_local(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let self_val = self_arg(args, "IPv6Network.is_site_local")?;
    if let Some(IpState::V6Net {
        network_ip,
        netmask_ip,
        ..
    }) = get_state(&self_val)
    {
        let bcast = network_ip | (netmask_ip ^ IPV6_ALL_ONES);
        return Ok(Value::bool_(
            v6_in_net(network_ip, V6_SITELOCAL_NET) && v6_in_net(bcast, V6_SITELOCAL_NET),
        ));
    }
    net_both_endpoints_prop(interp, &self_val, "is_site_local")
}
