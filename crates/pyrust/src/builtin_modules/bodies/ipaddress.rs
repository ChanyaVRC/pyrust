// `ipaddress` module — 100% native-Rust Python 3.12.3 implementation (issues
// #3205, #3629); there is no Python-source injection.
//
// Port of CPython 3.12.3's `Lib/ipaddress.py`: `IPV4LENGTH`, `IPV6LENGTH`,
// `AddressValueError`, `NetmaskValueError`, `ip_address`, `ip_network`,
// `ip_interface`, `v4_int_to_packed`, `v6_int_to_packed`,
// `summarize_address_range`, `collapse_addresses`, `get_mixed_type_key`, and
// the full class hierarchy (`_IPAddressBase`, `_BaseAddress`, `_BaseNetwork`,
// `_BaseConstants`, `_BaseV4`, `IPv4Address`, `IPv4Interface`, `IPv4Network`,
// `_IPv4Constants`, `_BaseV6`, `IPv6Address`, `IPv6Interface`, `IPv6Network`,
// `_IPv6Constants`).
//
// Each address/network instance carries an invisible native payload (`IpState`
// in `ipaddress/state.rs`) holding raw `u32` / `u128` bit patterns so parsing,
// formatting, containment, arithmetic, ordering, subnet/supernet algebra, and
// RFC classification execute natively with zero interpreter round-trips on the
// hot path, while preserving CPython's `__slots__`, `__dict__`, lazy generator
// iterators (`ProviderIterator`), exact error messages, and subclassability.
//
// Reference: <https://docs.python.org/3.12/library/ipaddress.html>

use std::cell::RefCell;
use std::rc::Rc;

use indexmap::IndexSet;
use pyrust_derive::pyrust_module;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyClass, PyDict, PyKey, PyModule, PySet, Value, ValueKind};

#[path = "ipaddress/docs.rs"]
mod docs;
#[path = "ipaddress/methods.rs"]
mod methods;
#[path = "ipaddress/ops.rs"]
mod ops;
#[path = "ipaddress/parse.rs"]
mod parse;
#[path = "ipaddress/state.rs"]
mod state;

use state::ClassRc;

/// The docstring of a native `ipaddress` callable, by registry key.
pub(crate) fn native_doc(registry_key: &str) -> Option<Option<&'static str>> {
    docs::callable_doc(registry_key)
}

/// CPython 3.12.3 module namespace order for `ipaddress`.
const MODULE_ORDER: &[&str] = &[
    "__doc__",
    "__version__",
    "IPV4LENGTH",
    "IPV6LENGTH",
    "AddressValueError",
    "NetmaskValueError",
    "ip_address",
    "ip_network",
    "ip_interface",
    "v4_int_to_packed",
    "v6_int_to_packed",
    "_split_optional_netmask",
    "_find_address_range",
    "_count_righthand_zero_bits",
    "summarize_address_range",
    "_collapse_addresses_internal",
    "collapse_addresses",
    "get_mixed_type_key",
    "_IPAddressBase",
    "_address_fmt_re",
    "_BaseAddress",
    "_BaseNetwork",
    "_BaseConstants",
    "_BaseV4",
    "IPv4Address",
    "IPv4Interface",
    "IPv4Network",
    "_IPv4Constants",
    "_BaseV6",
    "IPv6Address",
    "IPv6Interface",
    "IPv6Network",
    "_IPv6Constants",
];

fn module_class(module: &Rc<RefCell<PyModule>>, name: &str) -> Result<ClassRc> {
    match module.borrow().attrs.get(name).map(Value::kind) {
        Some(ValueKind::PyClass(cls)) => Ok(Rc::clone(cls)),
        _ => Err(PyError::runtime(format!("ipaddress: missing class {name}"))),
    }
}

fn set_class_attrs(class: &ClassRc, attrs: Vec<(&str, Value)>) {
    let mut cls = class.borrow_mut();
    for (name, val) in attrs {
        cls.attrs.insert(name.to_string(), val);
    }
    cls.bump_mutation_version();
}

fn set_class_slots(class: &ClassRc, names: &[&str]) {
    let mut cls = class.borrow_mut();
    let set: IndexSet<String> = names.iter().map(|s| (*s).to_string()).collect();
    cls.slots = Some(set);
    cls.attrs.insert(
        "__slots__".to_string(),
        Value::tuple(names.iter().map(|s| Value::string(*s)).collect()),
    );
    cls.bump_mutation_version();
}

fn hex_digits_frozenset() -> Value {
    let mut set = PySet::default();
    for ch in "0123456789ABCDEFabcdef".chars() {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        set.insert(PyKey::str_from(s));
    }
    pyrust_builtins::frozenset::frozenset(set)
}

fn make_plain_class(name: &str) -> ClassRc {
    let mut attrs = indexmap::IndexMap::new();
    attrs.insert("__module__".to_string(), Value::string("ipaddress"));
    Rc::new(RefCell::new(PyClass::new(name, name, None, attrs)))
}

/// Post-import hook: wires `__slots__`, exception metadata, `_IPv4Constants` /
/// `_IPv6Constants`, registers the class generation in `gil_local!`, and
/// orders the module namespace deterministically.
pub(crate) fn post_load_init(
    _interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let address_value_error = module_class(module, "AddressValueError")?;
    let netmask_value_error = module_class(module, "NetmaskValueError")?;
    let ip_address_base = module_class(module, "_IPAddressBase")?;
    let base_address = module_class(module, "_BaseAddress")?;
    let base_network = module_class(module, "_BaseNetwork")?;
    let base_constants = make_plain_class("_BaseConstants");
    let base_v4 = module_class(module, "_BaseV4")?;
    let ipv4_address = module_class(module, "IPv4Address")?;
    let ipv4_interface = module_class(module, "IPv4Interface")?;
    let ipv4_network = module_class(module, "IPv4Network")?;
    let ipv4_constants = make_plain_class("_IPv4Constants");
    let base_v6 = module_class(module, "_BaseV6")?;
    let ipv6_address = module_class(module, "IPv6Address")?;
    let ipv6_interface = module_class(module, "IPv6Interface")?;
    let ipv6_network = module_class(module, "IPv6Network")?;
    let ipv6_constants = make_plain_class("_IPv6Constants");

    {
        let mut cls = address_value_error.borrow_mut();
        cls.error_name = Some("ipaddress.AddressValueError");
        cls.attrs.insert(
            "__doc__".to_string(),
            Value::string(docs::ADDRESS_VALUE_ERROR_DOC),
        );
        cls.bump_mutation_version();
    }
    {
        let mut cls = netmask_value_error.borrow_mut();
        cls.error_name = Some("ipaddress.NetmaskValueError");
        cls.attrs.insert(
            "__doc__".to_string(),
            Value::string(docs::NETMASK_VALUE_ERROR_DOC),
        );
        cls.bump_mutation_version();
    }

    // Install CPython's exact `__slots__` layout (so IPv4Address / IPv6Address
    // have no `__dict__`, while IPv4Interface / IPv6Interface / networks do).
    set_class_slots(&ip_address_base, &[]);
    set_class_slots(&base_address, &[]);
    set_class_slots(&base_v4, &[]);
    set_class_slots(&ipv4_address, &["_ip", "__weakref__"]);
    set_class_slots(&base_v6, &[]);
    set_class_slots(&ipv6_address, &["_ip", "_scope_id", "__weakref__"]);

    // Register class generation before allocating constant networks/addresses.
    state::register(state::Classes {
        address_value_error: Rc::clone(&address_value_error),
        netmask_value_error: Rc::clone(&netmask_value_error),
        base_address: Rc::clone(&base_address),
        base_network: Rc::clone(&base_network),
        ipv4_address: Rc::clone(&ipv4_address),
        ipv4_interface: Rc::clone(&ipv4_interface),
        ipv4_network: Rc::clone(&ipv4_network),
        ipv6_address: Rc::clone(&ipv6_address),
        ipv6_interface: Rc::clone(&ipv6_interface),
        ipv6_network: Rc::clone(&ipv6_network),
    });

    // `_BaseConstants` & `_BaseNetwork._constants`
    set_class_attrs(
        &base_constants,
        vec![("_private_networks", Value::list(Vec::new()))],
    );
    set_class_attrs(
        &base_network,
        vec![("_constants", Value::py_class(Rc::clone(&base_constants)))],
    );

    // `_BaseV4` constants
    set_class_attrs(
        &base_v4,
        vec![
            ("_version", Value::int(4)),
            ("_ALL_ONES", state::value_from_u32(parse::IPV4_ALL_ONES)),
            ("_max_prefixlen", Value::int(i64::from(parse::IPV4LENGTH))),
            ("_netmask_cache", Value::dict(PyDict::default())),
        ],
    );

    // `_IPv4Constants` (exact CPython 3.12.3 RFC tables)
    let v4_private_list = parse::V4_PRIVATE_NETWORKS
        .iter()
        .map(|&(net, mask)| {
            let pl = mask.count_ones() as u8;
            state::make_v4_net(net, pl)
        })
        .collect::<Result<Vec<_>>>()?;
    set_class_attrs(
        &ipv4_constants,
        vec![
            (
                "_linklocal_network",
                state::make_v4_net(parse::V4_LINKLOCAL.0, 16)?,
            ),
            (
                "_loopback_network",
                state::make_v4_net(parse::V4_LOOPBACK.0, 8)?,
            ),
            (
                "_multicast_network",
                state::make_v4_net(parse::V4_MULTICAST.0, 4)?,
            ),
            (
                "_public_network",
                state::make_v4_net(parse::V4_PUBLIC.0, 10)?,
            ),
            ("_private_networks", Value::list(v4_private_list)),
            (
                "_reserved_network",
                state::make_v4_net(parse::V4_RESERVED.0, 4)?,
            ),
            ("_unspecified_address", state::make_v4_addr(0)?),
        ],
    );
    set_class_attrs(
        &ipv4_address,
        vec![("_constants", Value::py_class(Rc::clone(&ipv4_constants)))],
    );
    set_class_attrs(
        &ipv4_network,
        vec![
            ("_address_class", Value::py_class(Rc::clone(&ipv4_address))),
            ("_constants", Value::py_class(Rc::clone(&ipv4_constants))),
        ],
    );

    // `_BaseV6` constants
    set_class_attrs(
        &base_v6,
        vec![
            ("_version", Value::int(6)),
            ("_ALL_ONES", state::value_from_u128(parse::IPV6_ALL_ONES)),
            ("_HEXTET_COUNT", Value::int(parse::IPV6_HEXTET_COUNT as i64)),
            ("_HEX_DIGITS", hex_digits_frozenset()),
            ("_max_prefixlen", Value::int(i64::from(parse::IPV6LENGTH))),
            ("_netmask_cache", Value::dict(PyDict::default())),
        ],
    );

    // `_IPv6Constants` (exact CPython 3.12.3 RFC tables)
    let v6_private_list = parse::V6_PRIVATE_NETWORKS
        .iter()
        .map(|&(net, mask)| {
            let pl = mask.count_ones() as u8;
            state::make_v6_net(net, None, pl)
        })
        .collect::<Result<Vec<_>>>()?;
    let v6_reserved_list = parse::V6_RESERVED_NETWORKS
        .iter()
        .map(|&(net, mask)| {
            let pl = mask.count_ones() as u8;
            state::make_v6_net(net, None, pl)
        })
        .collect::<Result<Vec<_>>>()?;
    set_class_attrs(
        &ipv6_constants,
        vec![
            (
                "_linklocal_network",
                state::make_v6_net(parse::V6_LINKLOCAL.0, None, 10)?,
            ),
            (
                "_multicast_network",
                state::make_v6_net(parse::V6_MULTICAST.0, None, 8)?,
            ),
            ("_private_networks", Value::list(v6_private_list)),
            ("_reserved_networks", Value::list(v6_reserved_list)),
            (
                "_sitelocal_network",
                state::make_v6_net(parse::V6_SITELOCAL.0, None, 10)?,
            ),
        ],
    );
    set_class_attrs(
        &ipv6_address,
        vec![("_constants", Value::py_class(Rc::clone(&ipv6_constants)))],
    );
    set_class_attrs(
        &ipv6_network,
        vec![
            ("_address_class", Value::py_class(Rc::clone(&ipv6_address))),
            ("_constants", Value::py_class(Rc::clone(&ipv6_constants))),
        ],
    );

    // Install plain constant container classes and reorder module namespace
    // into exact CPython 3.12.3 order.
    let mut mod_ref = module.borrow_mut();
    mod_ref.attrs.insert(
        "_BaseConstants".to_string(),
        Value::py_class(base_constants),
    );
    mod_ref.attrs.insert(
        "_IPv4Constants".to_string(),
        Value::py_class(ipv4_constants),
    );
    mod_ref.attrs.insert(
        "_IPv6Constants".to_string(),
        Value::py_class(ipv6_constants),
    );
    for name in MODULE_ORDER {
        if let Some(val) = mod_ref.attrs.shift_remove(*name) {
            mod_ref.attrs.insert((*name).to_string(), val);
        }
    }
    Ok(())
}

pyrust_module! {
    constants {
        "__doc__" => Value::string(docs::MODULE_DOC),
        "__version__" => Value::string("1.0"),
        "IPV4LENGTH" => Value::int(i64::from(parse::IPV4LENGTH)),
        "IPV6LENGTH" => Value::int(i64::from(parse::IPV6LENGTH)),
        "_address_fmt_re" => Value::none(),
    }

    exception AddressValueError(ValueError);
    exception NetmaskValueError(ValueError);

    fn ip_address(args) -> Result<Value> {
        ops::ip_address(_interp, args)
    }

    fn ip_network(args) -> Result<Value> {
        ops::ip_network(_interp, args)
    }

    fn ip_interface(args) -> Result<Value> {
        ops::ip_interface(_interp, args)
    }

    fn v4_int_to_packed(args) -> Result<Value> {
        ops::v4_int_to_packed(_interp, args)
    }

    fn v6_int_to_packed(args) -> Result<Value> {
        ops::v6_int_to_packed(_interp, args)
    }

    fn _split_optional_netmask(args) -> Result<Value> {
        ops::split_optional_netmask(_interp, args)
    }

    fn _find_address_range(args) -> Result<Value> {
        ops::find_address_range(_interp, args)
    }

    fn _count_righthand_zero_bits(args) -> Result<Value> {
        ops::count_righthand_zero_bits(_interp, args)
    }

    fn summarize_address_range(args) -> Result<Value> {
        ops::summarize_address_range(_interp, args)
    }

    fn _collapse_addresses_internal(args) -> Result<Value> {
        ops::collapse_addresses_internal(_interp, args)
    }

    fn collapse_addresses(args) -> Result<Value> {
        ops::collapse_addresses(_interp, args)
    }

    fn get_mixed_type_key(args) -> Result<Value> {
        ops::get_mixed_type_key(_interp, args)
    }

    class _IPAddressBase {
        constants {
            "__doc__" => Value::string(docs::IP_ADDRESS_BASE_DOC),
        }

        #[getter]
        fn exploded(args) -> Result<Value> {
            methods::base_exploded(_interp, args)
        }

        #[getter]
        fn compressed(args) -> Result<Value> {
            methods::base_compressed(_interp, args)
        }

        #[getter]
        fn reverse_pointer(args) -> Result<Value> {
            methods::base_reverse_pointer(_interp, args)
        }

        #[getter]
        fn version(args) -> Result<Value> {
            methods::base_version(_interp, args)
        }

        fn _check_int_address(args) -> Result<Value> {
            methods::base_check_int_address(_interp, args)
        }

        fn _check_packed_address(args) -> Result<Value> {
            methods::base_check_packed_address(_interp, args)
        }

        #[classmethod]
        fn _ip_int_from_prefix(args) -> Result<Value> {
            methods::base_ip_int_from_prefix(_interp, args)
        }

        #[classmethod]
        fn _prefix_from_ip_int(args) -> Result<Value> {
            methods::base_prefix_from_ip_int(_interp, args)
        }

        #[classmethod]
        fn _report_invalid_netmask(args) -> Result<Value> {
            methods::base_report_invalid_netmask(_interp, args)
        }

        #[classmethod]
        fn _prefix_from_prefix_string(args) -> Result<Value> {
            methods::base_prefix_from_prefix_string(_interp, args)
        }

        #[classmethod]
        fn _prefix_from_ip_string(args) -> Result<Value> {
            methods::base_prefix_from_ip_string(_interp, args)
        }

        #[classmethod]
        fn _split_addr_prefix(args) -> Result<Value> {
            methods::base_split_addr_prefix(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::base_reduce(_interp, args)
        }
    }

    class _BaseAddress("_IPAddressBase") {
        constants {
            "__doc__" => Value::string(docs::BASE_ADDRESS_DOC),
        }

        fn __int__(args) -> Result<Value> {
            methods::addr_int(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            methods::addr_eq(_interp, args)
        }

        fn __lt__(args) -> Result<Value> {
            methods::addr_lt(_interp, args)
        }

        fn __gt__(args) -> Result<Value> {
            methods::total_ordering_gt(_interp, args)
        }

        fn __le__(args) -> Result<Value> {
            methods::total_ordering_le(_interp, args)
        }

        fn __ge__(args) -> Result<Value> {
            methods::total_ordering_ge(_interp, args)
        }

        fn __add__(args) -> Result<Value> {
            methods::addr_add(_interp, args)
        }

        fn __sub__(args) -> Result<Value> {
            methods::addr_sub(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            methods::addr_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            methods::addr_str(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::addr_hash(_interp, args)
        }

        fn _get_address_key(args) -> Result<Value> {
            methods::addr_get_address_key(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::addr_reduce(_interp, args)
        }

        fn __format__(args) -> Result<Value> {
            methods::addr_format(_interp, args)
        }
    }

    class _BaseNetwork("_IPAddressBase") {
        constants {
            "__doc__" => Value::string(docs::BASE_NETWORK_DOC),
        }

        fn __repr__(args) -> Result<Value> {
            methods::net_repr(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            methods::net_str(_interp, args)
        }

        fn hosts(args) -> Result<Value> {
            methods::net_hosts(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            methods::net_iter(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            methods::net_getitem(_interp, args)
        }

        fn __lt__(args) -> Result<Value> {
            methods::net_lt(_interp, args)
        }

        fn __gt__(args) -> Result<Value> {
            methods::total_ordering_gt(_interp, args)
        }

        fn __le__(args) -> Result<Value> {
            methods::total_ordering_le(_interp, args)
        }

        fn __ge__(args) -> Result<Value> {
            methods::total_ordering_ge(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            methods::net_eq(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::net_hash(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            methods::net_contains(_interp, args)
        }

        fn overlaps(args) -> Result<Value> {
            methods::net_overlaps(_interp, args)
        }

        #[getter]
        fn broadcast_address(args) -> Result<Value> {
            methods::net_broadcast_address(_interp, args)
        }

        #[getter]
        fn hostmask(args) -> Result<Value> {
            methods::net_hostmask(_interp, args)
        }

        #[getter]
        fn with_prefixlen(args) -> Result<Value> {
            methods::net_with_prefixlen(_interp, args)
        }

        #[getter]
        fn with_netmask(args) -> Result<Value> {
            methods::net_with_netmask(_interp, args)
        }

        #[getter]
        fn with_hostmask(args) -> Result<Value> {
            methods::net_with_hostmask(_interp, args)
        }

        #[getter]
        fn num_addresses(args) -> Result<Value> {
            methods::net_num_addresses(_interp, args)
        }

        #[getter]
        fn _address_class(args) -> Result<Value> {
            methods::net_address_class(_interp, args)
        }

        #[getter]
        fn prefixlen(args) -> Result<Value> {
            methods::net_prefixlen(_interp, args)
        }

        fn address_exclude(args) -> Result<Value> {
            methods::net_address_exclude(_interp, args)
        }

        fn compare_networks(args) -> Result<Value> {
            methods::net_compare_networks(_interp, args)
        }

        fn _get_networks_key(args) -> Result<Value> {
            methods::net_get_networks_key(_interp, args)
        }

        fn subnets(args) -> Result<Value> {
            methods::net_subnets(_interp, args)
        }

        fn supernet(args) -> Result<Value> {
            methods::net_supernet(_interp, args)
        }

        #[getter]
        fn is_multicast(args) -> Result<Value> {
            methods::net_is_multicast(_interp, args)
        }

        #[staticmethod]
        fn _is_subnet_of(args) -> Result<Value> {
            methods::net_is_subnet_of_static(_interp, args)
        }

        fn subnet_of(args) -> Result<Value> {
            methods::net_subnet_of(_interp, args)
        }

        fn supernet_of(args) -> Result<Value> {
            methods::net_supernet_of(_interp, args)
        }

        #[getter]
        fn is_reserved(args) -> Result<Value> {
            methods::net_is_reserved(_interp, args)
        }

        #[getter]
        fn is_link_local(args) -> Result<Value> {
            methods::net_is_link_local(_interp, args)
        }

        #[getter]
        fn is_private(args) -> Result<Value> {
            methods::net_is_private(_interp, args)
        }

        #[getter]
        fn is_global(args) -> Result<Value> {
            methods::net_is_global(_interp, args)
        }

        #[getter]
        fn is_unspecified(args) -> Result<Value> {
            methods::net_is_unspecified(_interp, args)
        }

        #[getter]
        fn is_loopback(args) -> Result<Value> {
            methods::net_is_loopback(_interp, args)
        }
    }

    class _BaseV4 {
        constants {
            "__doc__" => Value::string(docs::BASE_V4_DOC),
        }

        fn _explode_shorthand_ip_string(args) -> Result<Value> {
            methods::v4_explode_shorthand(_interp, args)
        }

        #[classmethod]
        fn _make_netmask(args) -> Result<Value> {
            methods::v4_make_netmask(_interp, args)
        }

        #[classmethod]
        fn _ip_int_from_string(args) -> Result<Value> {
            methods::v4_ip_int_from_string(_interp, args)
        }

        #[classmethod]
        fn _parse_octet(args) -> Result<Value> {
            methods::v4_parse_octet(_interp, args)
        }

        #[classmethod]
        fn _string_from_ip_int(args) -> Result<Value> {
            methods::v4_string_from_ip_int(_interp, args)
        }

        fn _reverse_pointer(args) -> Result<Value> {
            methods::v4_reverse_pointer(_interp, args)
        }

        #[getter]
        fn max_prefixlen(args) -> Result<Value> {
            methods::v4_max_prefixlen(_interp, args)
        }

        #[getter]
        fn version(args) -> Result<Value> {
            methods::v4_version(_interp, args)
        }
    }

    class IPv4Address("_BaseV4", "_BaseAddress") {
        constants {
            "__doc__" => Value::string(docs::IPV4_ADDRESS_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::ipv4_addr_init(_interp, args)
        }

        #[getter]
        fn _ip(args) -> Result<Value> {
            methods::ipv4_addr_get_ip(_interp, args)
        }

        #[setter("_ip")]
        fn set_ip(args) -> Result<Value> {
            methods::ipv4_addr_set_ip(_interp, args)
        }

        #[getter]
        fn packed(args) -> Result<Value> {
            methods::ipv4_addr_packed(_interp, args)
        }

        #[getter]
        fn is_reserved(args) -> Result<Value> {
            methods::ipv4_addr_is_reserved(_interp, args)
        }

        #[getter]
        fn is_private(args) -> Result<Value> {
            methods::ipv4_addr_is_private(_interp, args)
        }

        #[getter]
        fn is_global(args) -> Result<Value> {
            methods::ipv4_addr_is_global(_interp, args)
        }

        #[getter]
        fn is_multicast(args) -> Result<Value> {
            methods::ipv4_addr_is_multicast(_interp, args)
        }

        #[getter]
        fn is_unspecified(args) -> Result<Value> {
            methods::ipv4_addr_is_unspecified(_interp, args)
        }

        #[getter]
        fn is_loopback(args) -> Result<Value> {
            methods::ipv4_addr_is_loopback(_interp, args)
        }

        #[getter]
        fn is_link_local(args) -> Result<Value> {
            methods::ipv4_addr_is_link_local(_interp, args)
        }
    }

    class IPv4Interface("IPv4Address") {
        fn __init__(args) -> Result<Value> {
            methods::ipv4_iface_init(_interp, args)
        }

        #[getter]
        fn hostmask(args) -> Result<Value> {
            methods::ipv4_iface_hostmask(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            methods::ipv4_iface_str(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            methods::ipv4_iface_eq(_interp, args)
        }

        fn __lt__(args) -> Result<Value> {
            methods::ipv4_iface_lt(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::ipv4_iface_hash(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::base_reduce(_interp, args)
        }

        #[getter]
        fn ip(args) -> Result<Value> {
            methods::ipv4_iface_ip(_interp, args)
        }

        #[getter]
        fn with_prefixlen(args) -> Result<Value> {
            methods::ipv4_iface_with_prefixlen(_interp, args)
        }

        #[getter]
        fn with_netmask(args) -> Result<Value> {
            methods::ipv4_iface_with_netmask(_interp, args)
        }

        #[getter]
        fn with_hostmask(args) -> Result<Value> {
            methods::ipv4_iface_with_hostmask(_interp, args)
        }
    }

    class IPv4Network("_BaseV4", "_BaseNetwork") {
        constants {
            "__doc__" => Value::string(docs::IPV4_NETWORK_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::ipv4_net_init(_interp, args)
        }

        fn hosts(args) -> Result<Value> {
            methods::ipv4_net_hosts(_interp, args)
        }

        #[getter]
        fn is_global(args) -> Result<Value> {
            methods::ipv4_net_is_global(_interp, args)
        }
    }

    class _BaseV6 {
        constants {
            "__doc__" => Value::string(docs::BASE_V6_DOC),
        }

        #[classmethod]
        fn _make_netmask(args) -> Result<Value> {
            methods::v6_make_netmask(_interp, args)
        }

        #[classmethod]
        fn _ip_int_from_string(args) -> Result<Value> {
            methods::v6_ip_int_from_string(_interp, args)
        }

        #[classmethod]
        fn _parse_hextet(args) -> Result<Value> {
            methods::v6_parse_hextet(_interp, args)
        }

        #[classmethod]
        fn _compress_hextets(args) -> Result<Value> {
            methods::v6_compress_hextets(_interp, args)
        }

        #[classmethod]
        fn _string_from_ip_int(args) -> Result<Value> {
            methods::v6_string_from_ip_int(_interp, args)
        }

        fn _explode_shorthand_ip_string(args) -> Result<Value> {
            methods::v6_explode_shorthand(_interp, args)
        }

        fn _reverse_pointer(args) -> Result<Value> {
            methods::v6_reverse_pointer(_interp, args)
        }

        #[staticmethod]
        fn _split_scope_id(args) -> Result<Value> {
            methods::v6_split_scope_id(_interp, args)
        }

        #[getter]
        fn max_prefixlen(args) -> Result<Value> {
            methods::v6_max_prefixlen(_interp, args)
        }

        #[getter]
        fn version(args) -> Result<Value> {
            methods::v6_version(_interp, args)
        }
    }

    class IPv6Address("_BaseV6", "_BaseAddress") {
        constants {
            "__doc__" => Value::string(docs::IPV6_ADDRESS_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::ipv6_addr_init(_interp, args)
        }

        #[getter]
        fn _ip(args) -> Result<Value> {
            methods::ipv6_addr_get_ip(_interp, args)
        }

        #[setter("_ip")]
        fn set_ip(args) -> Result<Value> {
            methods::ipv6_addr_set_ip(_interp, args)
        }

        #[getter]
        fn _scope_id(args) -> Result<Value> {
            methods::ipv6_addr_get_scope_id(_interp, args)
        }

        #[setter("_scope_id")]
        fn set_scope_id(args) -> Result<Value> {
            methods::ipv6_addr_set_scope_id(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            methods::ipv6_addr_str(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::ipv6_addr_hash(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            methods::ipv6_addr_eq(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::ipv6_addr_reduce(_interp, args)
        }

        #[getter]
        fn scope_id(args) -> Result<Value> {
            methods::ipv6_addr_scope_id(_interp, args)
        }

        #[getter]
        fn packed(args) -> Result<Value> {
            methods::ipv6_addr_packed(_interp, args)
        }

        #[getter]
        fn is_multicast(args) -> Result<Value> {
            methods::ipv6_addr_is_multicast(_interp, args)
        }

        #[getter]
        fn is_reserved(args) -> Result<Value> {
            methods::ipv6_addr_is_reserved(_interp, args)
        }

        #[getter]
        fn is_link_local(args) -> Result<Value> {
            methods::ipv6_addr_is_link_local(_interp, args)
        }

        #[getter]
        fn is_site_local(args) -> Result<Value> {
            methods::ipv6_addr_is_site_local(_interp, args)
        }

        #[getter]
        fn is_private(args) -> Result<Value> {
            methods::ipv6_addr_is_private(_interp, args)
        }

        #[getter]
        fn is_global(args) -> Result<Value> {
            methods::ipv6_addr_is_global(_interp, args)
        }

        #[getter]
        fn is_unspecified(args) -> Result<Value> {
            methods::ipv6_addr_is_unspecified(_interp, args)
        }

        #[getter]
        fn is_loopback(args) -> Result<Value> {
            methods::ipv6_addr_is_loopback(_interp, args)
        }

        #[getter]
        fn ipv4_mapped(args) -> Result<Value> {
            methods::ipv6_addr_ipv4_mapped(_interp, args)
        }

        #[getter]
        fn teredo(args) -> Result<Value> {
            methods::ipv6_addr_teredo(_interp, args)
        }

        #[getter]
        fn sixtofour(args) -> Result<Value> {
            methods::ipv6_addr_sixtofour(_interp, args)
        }
    }

    class IPv6Interface("IPv6Address") {
        fn __init__(args) -> Result<Value> {
            methods::ipv6_iface_init(_interp, args)
        }

        #[getter]
        fn hostmask(args) -> Result<Value> {
            methods::ipv6_iface_hostmask(_interp, args)
        }

        fn __str__(args) -> Result<Value> {
            methods::ipv6_iface_str(_interp, args)
        }

        fn __eq__(args) -> Result<Value> {
            methods::ipv6_iface_eq(_interp, args)
        }

        fn __lt__(args) -> Result<Value> {
            methods::ipv6_iface_lt(_interp, args)
        }

        fn __hash__(args) -> Result<Value> {
            methods::ipv6_iface_hash(_interp, args)
        }

        fn __reduce__(args) -> Result<Value> {
            methods::base_reduce(_interp, args)
        }

        #[getter]
        fn ip(args) -> Result<Value> {
            methods::ipv6_iface_ip(_interp, args)
        }

        #[getter]
        fn with_prefixlen(args) -> Result<Value> {
            methods::ipv6_iface_with_prefixlen(_interp, args)
        }

        #[getter]
        fn with_netmask(args) -> Result<Value> {
            methods::ipv6_iface_with_netmask(_interp, args)
        }

        #[getter]
        fn with_hostmask(args) -> Result<Value> {
            methods::ipv6_iface_with_hostmask(_interp, args)
        }

        #[getter]
        fn is_unspecified(args) -> Result<Value> {
            methods::ipv6_iface_is_unspecified(_interp, args)
        }

        #[getter]
        fn is_loopback(args) -> Result<Value> {
            methods::ipv6_iface_is_loopback(_interp, args)
        }
    }

    class IPv6Network("_BaseV6", "_BaseNetwork") {
        constants {
            "__doc__" => Value::string(docs::IPV6_NETWORK_DOC),
        }

        fn __init__(args) -> Result<Value> {
            methods::ipv6_net_init(_interp, args)
        }

        fn hosts(args) -> Result<Value> {
            methods::ipv6_net_hosts(_interp, args)
        }

        #[getter]
        fn is_site_local(args) -> Result<Value> {
            methods::ipv6_net_is_site_local(_interp, args)
        }
    }
}
