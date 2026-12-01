//! Pure-Rust IPv4/IPv6 parsing, formatting, prefix math, and RFC classification
//! matching CPython 3.12.3's `Lib/ipaddress.py`.

use num_bigint::BigInt;
use num_traits::Zero;

use crate::value::Value;

pub(super) const IPV4LENGTH: u8 = 32;
pub(super) const IPV6LENGTH: u8 = 128;
pub(super) const IPV4_ALL_ONES: u32 = u32::MAX;
pub(super) const IPV6_ALL_ONES: u128 = u128::MAX;
pub(super) const IPV6_HEXTET_COUNT: usize = 8;

/// Format a Rust `&str` the exact way Python's `%r` / `repr(s)` does.
pub(super) fn py_repr_str(s: &str) -> String {
    Value::string(s).repr_raw()
}

/// Format raw bytes the exact way Python's `%r` / `repr(b)` does.
pub(super) fn py_repr_bytes(b: &[u8]) -> String {
    Value::bytes(b.to_vec()).repr_raw()
}

// ── Bitwise / prefix helpers ─────────────────────────────────────────────────

/// `_count_righthand_zero_bits(number, bits)` for any integer.
pub(super) fn count_righthand_zero_bits_bigint(number: &BigInt, bits: usize) -> usize {
    if number.is_zero() {
        return bits;
    }
    let one = BigInt::from(1u8);
    let mask = !number & (number - one);
    let bit_len = mask.bits() as usize;
    bits.min(bit_len)
}

/// Fast-path righthand zero-bit count for `u128`.
#[inline]
pub(super) fn count_righthand_zero_bits_u128(number: u128, bits: u8) -> u8 {
    if number == 0 {
        return bits;
    }
    bits.min(number.trailing_zeros() as u8)
}

/// Turn a prefix length `[0..=32]` into a 32-bit bitwise netmask.
#[inline]
pub(super) const fn v4_netmask_from_prefix(prefixlen: u8) -> u32 {
    if prefixlen == 0 {
        0
    } else if prefixlen >= IPV4LENGTH {
        IPV4_ALL_ONES
    } else {
        IPV4_ALL_ONES ^ (IPV4_ALL_ONES >> prefixlen)
    }
}

/// Turn a prefix length `[0..=128]` into a 128-bit bitwise netmask.
#[inline]
pub(super) const fn v6_netmask_from_prefix(prefixlen: u8) -> u128 {
    if prefixlen == 0 {
        0
    } else if prefixlen >= IPV6LENGTH {
        IPV6_ALL_ONES
    } else {
        IPV6_ALL_ONES ^ (IPV6_ALL_ONES >> prefixlen)
    }
}

/// Return prefix length from a bitwise netmask integer, or `Err(bytes)` when
/// zeroes and ones are intermingled.
pub(super) fn prefix_from_ip_int(ip_int: u128, max_prefixlen: u8) -> Result<u8, Vec<u8>> {
    let trailing_zeroes = count_righthand_zero_bits_u128(ip_int, max_prefixlen);
    let prefixlen = max_prefixlen - trailing_zeroes;
    let leading_ones = if trailing_zeroes >= 128 {
        0
    } else {
        ip_int >> trailing_zeroes
    };
    let all_ones = if prefixlen >= 128 {
        u128::MAX
    } else {
        (1u128 << prefixlen) - 1
    };
    if leading_ones != all_ones {
        let bytes = if max_prefixlen == IPV4LENGTH {
            (ip_int as u32).to_be_bytes().to_vec()
        } else {
            ip_int.to_be_bytes().to_vec()
        };
        return Err(bytes);
    }
    Ok(prefixlen)
}

/// Parse a decimal prefix length string (`"0"`..=`"32"` or `"128"`).
pub(super) fn parse_prefix_string(prefixlen_str: &str, max_prefixlen: u8) -> Option<u8> {
    if prefixlen_str.is_empty() || !prefixlen_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val: u32 = prefixlen_str.parse().ok()?;
    if val <= u32::from(max_prefixlen) {
        Some(val as u8)
    } else {
        None
    }
}

// ── IPv4 parsing & formatting ────────────────────────────────────────────────

/// `_BaseV4._parse_octet(octet_str)` returning either the octet or the exact
/// CPython 3.12.3 `ValueError` message.
pub(super) fn parse_ipv4_octet(octet_str: &str) -> Result<u8, String> {
    if octet_str.is_empty() {
        return Err("Empty octet not permitted".to_string());
    }
    if !octet_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "Only decimal digits permitted in {}",
            py_repr_str(octet_str)
        ));
    }
    if octet_str.len() > 3 {
        return Err(format!(
            "At most 3 characters permitted in {}",
            py_repr_str(octet_str)
        ));
    }
    if octet_str != "0" && octet_str.starts_with('0') {
        return Err(format!(
            "Leading zeros are not permitted in {}",
            py_repr_str(octet_str)
        ));
    }
    let octet_int: u16 = octet_str.parse().map_err(|_| {
        format!(
            "Only decimal digits permitted in {}",
            py_repr_str(octet_str)
        )
    })?;
    if octet_int > 255 {
        return Err(format!("Octet {octet_int} (> 255) not permitted"));
    }
    Ok(octet_int as u8)
}

/// `_BaseV4._ip_int_from_string(ip_str)` returning either the 32-bit integer
/// or the exact CPython 3.12.3 `AddressValueError` message.
pub(super) fn parse_ipv4_str(ip_str: &str) -> Result<u32, String> {
    if ip_str.is_empty() {
        return Err("Address cannot be empty".to_string());
    }
    let mut iter = ip_str.split('.');
    let mut octets = [0u8; 4];
    let mut count = 0usize;
    let mut parts_buf = [""; 4];
    for part in &mut iter {
        if count < 4 {
            parts_buf[count] = part;
        }
        count += 1;
    }
    if count != 4 {
        return Err(format!("Expected 4 octets in {}", py_repr_str(ip_str)));
    }
    for (dst, octet_str) in octets.iter_mut().zip(parts_buf.iter()) {
        *dst = parse_ipv4_octet(octet_str)
            .map_err(|exc| format!("{exc} in {}", py_repr_str(ip_str)))?;
    }
    Ok(u32::from_be_bytes(octets))
}

/// `_BaseV4._string_from_ip_int(ip_int)`.
pub(super) fn format_ipv4(ip: u32) -> String {
    let [a, b, c, d] = ip.to_be_bytes();
    format!("{a}.{b}.{c}.{d}")
}

/// `_BaseV4._reverse_pointer`.
pub(super) fn reverse_pointer_v4(ip: u32) -> String {
    let [a, b, c, d] = ip.to_be_bytes();
    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
}

// ── IPv6 parsing & formatting ────────────────────────────────────────────────

/// `_BaseV6._split_scope_id(ip_str)`.
pub(super) fn split_scope_id(ip_str: &str) -> Result<(&str, Option<&str>), String> {
    match ip_str.split_once('%') {
        None => Ok((ip_str, None)),
        Some((addr, scope_id)) => {
            if scope_id.is_empty() || scope_id.contains('%') {
                return Err(format!("Invalid IPv6 address: \"{}\"", py_repr_str(ip_str)));
            }
            Ok((addr, Some(scope_id)))
        }
    }
}

/// `_BaseV6._parse_hextet(hextet_str)`.
pub(super) fn parse_ipv6_hextet(hextet_str: &str) -> Result<u16, String> {
    if !hextet_str.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Only hex digits permitted in {}",
            py_repr_str(hextet_str)
        ));
    }
    if hextet_str.len() > 4 {
        return Err(format!(
            "At most 4 characters permitted in {}",
            py_repr_str(hextet_str)
        ));
    }
    if hextet_str.is_empty() {
        return Err("invalid literal for int() with base 16: ''".to_string());
    }
    u16::from_str_radix(hextet_str, 16)
        .map_err(|_| format!("Only hex digits permitted in {}", py_repr_str(hextet_str)))
}

/// `_BaseV6._ip_int_from_string(ip_str)` returning either the 128-bit integer
/// or the exact CPython 3.12.3 `AddressValueError` message.
pub(super) fn parse_ipv6_str(ip_str: &str) -> Result<u128, String> {
    if ip_str.is_empty() {
        return Err("Address cannot be empty".to_string());
    }

    let mut parts: Vec<String> = ip_str.split(':').map(str::to_string).collect();
    const MIN_PARTS: usize = 3;
    if parts.len() < MIN_PARTS {
        return Err(format!(
            "At least {MIN_PARTS} parts expected in {}",
            py_repr_str(ip_str)
        ));
    }

    // Embedded IPv4 suffix (e.g. `::ffff:192.0.2.1`)
    if parts.last().is_some_and(|last| last.contains('.')) {
        let last = parts.pop().unwrap_or_default();
        if last.contains('/') {
            return Err(format!(
                "Unexpected '/' in {} in {}",
                py_repr_str(&last),
                py_repr_str(ip_str)
            ));
        }
        let ipv4_int =
            parse_ipv4_str(&last).map_err(|exc| format!("{exc} in {}", py_repr_str(ip_str)))?;
        parts.push(format!("{:x}", (ipv4_int >> 16) & 0xFFFF));
        parts.push(format!("{:x}", ipv4_int & 0xFFFF));
    }

    const MAX_PARTS: usize = IPV6_HEXTET_COUNT + 1;
    if parts.len() > MAX_PARTS {
        return Err(format!(
            "At most {} colons permitted in {}",
            MAX_PARTS - 1,
            py_repr_str(ip_str)
        ));
    }

    let mut skip_index: Option<usize> = None;
    for (i, part) in parts
        .iter()
        .enumerate()
        .take(parts.len().saturating_sub(1))
        .skip(1)
    {
        if part.is_empty() {
            if skip_index.is_some() {
                return Err(format!(
                    "At most one '::' permitted in {}",
                    py_repr_str(ip_str)
                ));
            }
            skip_index = Some(i);
        }
    }

    let (parts_hi, parts_lo, parts_skipped) = if let Some(skip) = skip_index {
        let mut hi = skip;
        let mut lo = parts.len() - skip - 1;
        if parts[0].is_empty() {
            hi -= 1;
            if hi != 0 {
                return Err(format!(
                    "Leading ':' only permitted as part of '::' in {}",
                    py_repr_str(ip_str)
                ));
            }
        }
        if parts[parts.len() - 1].is_empty() {
            lo -= 1;
            if lo != 0 {
                return Err(format!(
                    "Trailing ':' only permitted as part of '::' in {}",
                    py_repr_str(ip_str)
                ));
            }
        }
        if hi + lo >= IPV6_HEXTET_COUNT {
            return Err(format!(
                "Expected at most {} other parts with '::' in {}",
                IPV6_HEXTET_COUNT - 1,
                py_repr_str(ip_str)
            ));
        }
        (hi, lo, IPV6_HEXTET_COUNT - (hi + lo))
    } else {
        if parts.len() != IPV6_HEXTET_COUNT {
            return Err(format!(
                "Exactly {IPV6_HEXTET_COUNT} parts expected without '::' in {}",
                py_repr_str(ip_str)
            ));
        }
        if parts[0].is_empty() {
            return Err(format!(
                "Leading ':' only permitted as part of '::' in {}",
                py_repr_str(ip_str)
            ));
        }
        if parts[parts.len() - 1].is_empty() {
            return Err(format!(
                "Trailing ':' only permitted as part of '::' in {}",
                py_repr_str(ip_str)
            ));
        }
        (parts.len(), 0, 0)
    };

    let mut ip_int: u128 = 0;
    for part in parts.iter().take(parts_hi) {
        let h =
            parse_ipv6_hextet(part).map_err(|exc| format!("{exc} in {}", py_repr_str(ip_str)))?;
        ip_int = (ip_int << 16) | u128::from(h);
    }
    if parts_skipped > 0 {
        if parts_skipped >= 8 {
            ip_int = 0;
        } else {
            ip_int <<= 16 * parts_skipped;
        }
    }
    let lo_start = parts.len() - parts_lo;
    for part in parts.iter().skip(lo_start) {
        let h =
            parse_ipv6_hextet(part).map_err(|exc| format!("{exc} in {}", py_repr_str(ip_str)))?;
        ip_int = (ip_int << 16) | u128::from(h);
    }
    Ok(ip_int)
}

/// `_BaseV6._compress_hextets(hextets)` per RFC 5952.
pub(super) fn compress_hextets(mut hextets: Vec<String>) -> Vec<String> {
    let mut best_start: isize = -1;
    let mut best_len: usize = 0;
    let mut cur_start: isize = -1;
    let mut cur_len: usize = 0;

    for (index, hextet) in hextets.iter().enumerate() {
        if hextet == "0" {
            cur_len += 1;
            if cur_start == -1 {
                cur_start = index as isize;
            }
            if cur_len > best_len {
                best_len = cur_len;
                best_start = cur_start;
            }
        } else {
            cur_len = 0;
            cur_start = -1;
        }
    }

    if best_len > 1 {
        let start = best_start as usize;
        let end = start + best_len;
        if end == hextets.len() {
            hextets.push(String::new());
        }
        hextets.splice(start..end, [String::new()]);
        if start == 0 {
            hextets.insert(0, String::new());
        }
    }
    hextets
}

/// `_BaseV6._string_from_ip_int(ip_int)`.
pub(super) fn format_ipv6(ip: u128) -> String {
    let mut hextets = Vec::with_capacity(8);
    for shift in (0..8).rev() {
        let h = ((ip >> (shift * 16)) & 0xFFFF) as u16;
        hextets.push(format!("{h:x}"));
    }
    compress_hextets(hextets).join(":")
}

/// Exploded 32-hex-digit colon-separated IPv6 string (8 groups of 4 digits).
pub(super) fn explode_ipv6(ip: u128) -> String {
    let mut out = String::with_capacity(39);
    for shift in (0..8).rev() {
        if shift != 7 {
            out.push(':');
        }
        let h = ((ip >> (shift * 16)) & 0xFFFF) as u16;
        use std::fmt::Write;
        let _ = write!(&mut out, "{h:04x}");
    }
    out
}

/// `_BaseV6._reverse_pointer` from an exploded IPv6 string.
pub(super) fn reverse_pointer_v6_from_exploded(exploded: &str) -> String {
    let mut out = String::with_capacity(72);
    let mut first = true;
    for ch in exploded.chars().rev() {
        if ch == ':' {
            continue;
        }
        if !first {
            out.push('.');
        }
        first = false;
        out.push(ch);
    }
    out.push_str(".ip6.arpa");
    out
}

// ── `_BaseAddress.__format__` ────────────────────────────────────────────────

/// Parsed `(#?)(_?)([xbnX])` spec for `_BaseAddress.__format__`.
pub(super) struct IpFormatSpec {
    pub(super) alternate: bool,
    pub(super) grouping: bool,
    pub(super) fmt_base: char,
}

/// Match CPython 3.12.3's `_address_fmt_re = re.compile('(#?)(_?)([xbnX])')`.
pub(super) fn parse_ip_format_spec(fmt: &str) -> Option<IpFormatSpec> {
    let bytes = fmt.as_bytes();
    let mut idx = 0;
    let alternate = if bytes.get(idx) == Some(&b'#') {
        idx += 1;
        true
    } else {
        false
    };
    let grouping = if bytes.get(idx) == Some(&b'_') {
        idx += 1;
        true
    } else {
        false
    };
    if idx + 1 != bytes.len() {
        return None;
    }
    let fmt_base = bytes[idx] as char;
    if !matches!(fmt_base, 'x' | 'b' | 'n' | 'X') {
        return None;
    }
    Some(IpFormatSpec {
        alternate,
        grouping,
        fmt_base,
    })
}

/// Format an integer IP with CPython 3.12.3's `(#?)(_?)([xbnX])` semantics.
pub(super) fn format_ip_numeric(
    ip: u128,
    version: u8,
    max_prefixlen: u8,
    spec: IpFormatSpec,
) -> String {
    let fmt_base = if spec.fmt_base == 'n' {
        if version == 4 { 'b' } else { 'x' }
    } else {
        spec.fmt_base
    };
    let digits_len = if fmt_base == 'b' {
        usize::from(max_prefixlen)
    } else {
        usize::from(max_prefixlen) / 4
    };
    let raw = match fmt_base {
        'b' => format!("{ip:0digits_len$b}"),
        'x' => format!("{ip:0digits_len$x}"),
        'X' => format!("{ip:0digits_len$X}"),
        _ => unreachable!(),
    };
    let prefix = if spec.alternate {
        match fmt_base {
            'b' => "0b",
            'x' => "0x",
            'X' => "0X",
            _ => unreachable!(),
        }
    } else {
        ""
    };
    if !spec.grouping {
        return format!("{prefix}{raw}");
    }
    // Insert '_' every 4 digits from the right (raw.len() is always a multiple of 4).
    let mut grouped = String::with_capacity(prefix.len() + raw.len() + raw.len() / 4);
    grouped.push_str(prefix);
    for (i, ch) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i).is_multiple_of(4) {
            grouped.push('_');
        }
        grouped.push(ch);
    }
    grouped
}

// ── RFC classification tables (exact CPython 3.12.3 `_IPv4Constants` / `_IPv6Constants`) ─

/// `(network_ip, netmask_ip)` pairs for `_IPv4Constants._private_networks`.
pub(super) const V4_PRIVATE_NETWORKS: &[(u32, u32)] = &[
    (0x0000_0000, v4_netmask_from_prefix(8)),  // 0.0.0.0/8
    (0x0A00_0000, v4_netmask_from_prefix(8)),  // 10.0.0.0/8
    (0x7F00_0000, v4_netmask_from_prefix(8)),  // 127.0.0.0/8
    (0xA9FE_0000, v4_netmask_from_prefix(16)), // 169.254.0.0/16
    (0xAC10_0000, v4_netmask_from_prefix(12)), // 172.16.0.0/12
    (0xC000_0000, v4_netmask_from_prefix(29)), // 192.0.0.0/29
    (0xC000_00AA, v4_netmask_from_prefix(31)), // 192.0.0.170/31
    (0xC000_0200, v4_netmask_from_prefix(24)), // 192.0.2.0/24
    (0xC0A8_0000, v4_netmask_from_prefix(16)), // 192.168.0.0/16
    (0xC612_0000, v4_netmask_from_prefix(15)), // 198.18.0.0/15
    (0xC633_6400, v4_netmask_from_prefix(24)), // 198.51.100.0/24
    (0xCB00_7100, v4_netmask_from_prefix(24)), // 203.0.113.0/24
    (0xF000_0000, v4_netmask_from_prefix(4)),  // 240.0.0.0/4
    (0xFFFF_FFFF, v4_netmask_from_prefix(32)), // 255.255.255.255/32
];

pub(super) const V4_LINKLOCAL: (u32, u32) = (0xA9FE_0000, v4_netmask_from_prefix(16)); // 169.254.0.0/16
pub(super) const V4_LOOPBACK: (u32, u32) = (0x7F00_0000, v4_netmask_from_prefix(8)); // 127.0.0.0/8
pub(super) const V4_MULTICAST: (u32, u32) = (0xE000_0000, v4_netmask_from_prefix(4)); // 224.0.0.0/4
pub(super) const V4_PUBLIC: (u32, u32) = (0x6440_0000, v4_netmask_from_prefix(10)); // 100.64.0.0/10
pub(super) const V4_RESERVED: (u32, u32) = (0xF000_0000, v4_netmask_from_prefix(4)); // 240.0.0.0/4

#[inline]
pub(super) const fn v4_in_net(ip: u32, net: (u32, u32)) -> bool {
    (ip & net.1) == net.0
}

#[inline]
pub(super) fn v4_is_private(ip: u32) -> bool {
    V4_PRIVATE_NETWORKS.iter().any(|&net| v4_in_net(ip, net))
}

#[inline]
pub(super) fn v4_is_global(ip: u32) -> bool {
    !v4_in_net(ip, V4_PUBLIC) && !v4_is_private(ip)
}

#[inline]
pub(super) fn v4_net_is_private(net_ip: u32, bcast_ip: u32) -> bool {
    V4_PRIVATE_NETWORKS
        .iter()
        .any(|&net| v4_in_net(net_ip, net) && v4_in_net(bcast_ip, net))
}

#[inline]
pub(super) fn v4_net_is_global(net_ip: u32, bcast_ip: u32) -> bool {
    !(v4_in_net(net_ip, V4_PUBLIC) && v4_in_net(bcast_ip, V4_PUBLIC))
        && !v4_net_is_private(net_ip, bcast_ip)
}

/// `(network_ip, netmask_ip)` pairs for `_IPv6Constants._private_networks`.
pub(super) const V6_PRIVATE_NETWORKS: &[(u128, u128)] = &[
    (1, v6_netmask_from_prefix(128)), // ::1/128
    (0, v6_netmask_from_prefix(128)), // ::/128
    (
        0x0000_0000_0000_0000_0000_FFFF_0000_0000,
        v6_netmask_from_prefix(96),
    ), // ::ffff:0:0/96
    (
        0x0100_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(64),
    ), // 100::/64
    (
        0x2001_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(23),
    ), // 2001::/23
    (
        0x2001_0002_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(48),
    ), // 2001:2::/48
    (
        0x2001_0DB8_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(32),
    ), // 2001:db8::/32
    (
        0x2001_0010_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(28),
    ), // 2001:10::/28
    (
        0xFC00_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(7),
    ), // fc00::/7
    (
        0xFE80_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(10),
    ), // fe80::/10
];

/// `(network_ip, netmask_ip)` pairs for `_IPv6Constants._reserved_networks`.
pub(super) const V6_RESERVED_NETWORKS: &[(u128, u128)] = &[
    (
        0x0000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(8),
    ), // ::/8
    (
        0x0100_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(8),
    ), // 100::/8
    (
        0x0200_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(7),
    ), // 200::/7
    (
        0x0400_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(6),
    ), // 400::/6
    (
        0x0800_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(5),
    ), // 800::/5
    (
        0x1000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(4),
    ), // 1000::/4
    (
        0x4000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(3),
    ), // 4000::/3
    (
        0x6000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(3),
    ), // 6000::/3
    (
        0x8000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(3),
    ), // 8000::/3
    (
        0xA000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(3),
    ), // A000::/3
    (
        0xC000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(3),
    ), // C000::/3
    (
        0xE000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(4),
    ), // E000::/4
    (
        0xF000_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(5),
    ), // F000::/5
    (
        0xF800_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(6),
    ), // F800::/6
    (
        0xFE00_0000_0000_0000_0000_0000_0000_0000,
        v6_netmask_from_prefix(9),
    ), // FE00::/9
];

pub(super) const V6_LINKLOCAL: (u128, u128) = (
    0xFE80_0000_0000_0000_0000_0000_0000_0000,
    v6_netmask_from_prefix(10),
);
pub(super) const V6_MULTICAST: (u128, u128) = (
    0xFF00_0000_0000_0000_0000_0000_0000_0000,
    v6_netmask_from_prefix(8),
);
pub(super) const V6_SITELOCAL: (u128, u128) = (
    0xFEC0_0000_0000_0000_0000_0000_0000_0000,
    v6_netmask_from_prefix(10),
);

#[inline]
pub(super) const fn v6_in_net(ip: u128, net: (u128, u128)) -> bool {
    (ip & net.1) == net.0
}

#[inline]
pub(super) const fn v6_ipv4_mapped(ip: u128) -> Option<u32> {
    if (ip >> 32) == 0xFFFF {
        Some((ip & 0xFFFF_FFFF) as u32)
    } else {
        None
    }
}

#[inline]
pub(super) const fn v6_sixtofour(ip: u128) -> Option<u32> {
    if (ip >> 112) == 0x2002 {
        Some(((ip >> 80) & 0xFFFF_FFFF) as u32)
    } else {
        None
    }
}

#[inline]
pub(super) const fn v6_teredo(ip: u128) -> Option<(u32, u32)> {
    if (ip >> 96) == 0x2001_0000 {
        let server = ((ip >> 64) & 0xFFFF_FFFF) as u32;
        let client = (!ip & 0xFFFF_FFFF) as u32;
        Some((server, client))
    } else {
        None
    }
}

#[inline]
pub(super) fn v6_is_private(ip: u128) -> bool {
    if let Some(v4) = v6_ipv4_mapped(ip) {
        return v4_is_private(v4);
    }
    V6_PRIVATE_NETWORKS.iter().any(|&net| v6_in_net(ip, net))
}

#[inline]
pub(super) fn v6_is_reserved(ip: u128) -> bool {
    V6_RESERVED_NETWORKS.iter().any(|&net| v6_in_net(ip, net))
}

#[inline]
pub(super) fn v6_net_is_private(net_ip: u128, bcast_ip: u128) -> bool {
    V6_PRIVATE_NETWORKS
        .iter()
        .any(|&net| v6_in_net(net_ip, net) && v6_in_net(bcast_ip, net))
}
