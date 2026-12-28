// `ssl` module — 100% native-Rust Python 3.12 TLS/SSL wrapper built on
// PyRust's expanded macro toolkit and pure-Rust `rustls` (issue #3252).
//
// ZERO OpenSSL C dependency, no Python-source injection.
//
// Reference: <https://docs.python.org/3.12/library/ssl.html>

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use pyrust_derive::pyrust_module;
use rustls::server::Acceptor;
use rustls::{CipherSuite, Connection, ProtocolVersion};

use crate::builtin_modules::macros::native_state::{
    has_native_state, set_native_state, with_native_state, with_native_state_mut,
};
use crate::builtin_modules::ssl_engine::{
    self, CERT_NONE, CERT_OPTIONAL, CERT_REQUIRED, ConnSessionStore, DhParamsError, KeyLogSink,
    MemoryBioInner, MemoryBioState, OPENSSL_VERSION_NUMBER_VAL, OPENSSL_VERSION_STR, PROTOCOL_TLS,
    PROTOCOL_TLS_CLIENT, PROTOCOL_TLS_SERVER, PROTOCOL_TLSV1, PROTOCOL_TLSV1_1, PROTOCOL_TLSV1_2,
    PURPOSE_CLIENT_AUTH_OID, PURPOSE_SERVER_AUTH_NID, PURPOSE_SERVER_AUTH_OID, SSL_ERROR_SSL,
    SessionSlot, SslContextState, TLS_VERSION_MAXIMUM_SUPPORTED, TLS_VERSION_MINIMUM_SUPPORTED,
    TLS_VERSION_SSLV3, TLS_VERSION_TLSV1, TLS_VERSION_TLSV1_1, TLS_VERSION_TLSV1_2,
    TLS_VERSION_TLSV1_3,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{
    FromValue, OptValueRef, OptionalArg, PyBool, PyBytesLike, PyIndex, PyNumber, PyPath, PyStr,
    PyValue, PyValueRef,
};
use crate::interpreter::{ExpandedCallArg, Interpreter, value_type_name_str};
use crate::value::{InstanceAttrs, PyDict, PyInstance, PyKey, PyModule, Value, ValueKind};

// ── Constants local to ssl / _ssl (issue #3905) ──────────────────────────────

const OP_ENABLE_KTLS: i64 = 0x0000_0008;
const PURPOSE_SERVER_AUTH_SHORTNAME: &str = "serverAuth";
const PURPOSE_SERVER_AUTH_LONGNAME: &str = "TLS Web Server Authentication";
const PURPOSE_CLIENT_AUTH_SHORTNAME: &str = "clientAuth";
const PURPOSE_CLIENT_AUTH_LONGNAME: &str = "TLS Web Client Authentication";

// ── IntEnums and IntFlags ────────────────────────────────────────────────────

crate::pyrust_int_enum! {
    pub(crate) AlertDescription in "ssl" {
        ALERT_DESCRIPTION_CLOSE_NOTIFY = 0,
        ALERT_DESCRIPTION_UNEXPECTED_MESSAGE = 10,
        ALERT_DESCRIPTION_BAD_RECORD_MAC = 20,
        ALERT_DESCRIPTION_RECORD_OVERFLOW = 22,
        ALERT_DESCRIPTION_DECOMPRESSION_FAILURE = 30,
        ALERT_DESCRIPTION_HANDSHAKE_FAILURE = 40,
        ALERT_DESCRIPTION_BAD_CERTIFICATE = 42,
        ALERT_DESCRIPTION_UNSUPPORTED_CERTIFICATE = 43,
        ALERT_DESCRIPTION_CERTIFICATE_REVOKED = 44,
        ALERT_DESCRIPTION_CERTIFICATE_EXPIRED = 45,
        ALERT_DESCRIPTION_CERTIFICATE_UNKNOWN = 46,
        ALERT_DESCRIPTION_ILLEGAL_PARAMETER = 47,
        ALERT_DESCRIPTION_UNKNOWN_CA = 48,
        ALERT_DESCRIPTION_ACCESS_DENIED = 49,
        ALERT_DESCRIPTION_DECODE_ERROR = 50,
        ALERT_DESCRIPTION_DECRYPT_ERROR = 51,
        ALERT_DESCRIPTION_PROTOCOL_VERSION = 70,
        ALERT_DESCRIPTION_INSUFFICIENT_SECURITY = 71,
        ALERT_DESCRIPTION_INTERNAL_ERROR = 80,
        ALERT_DESCRIPTION_USER_CANCELLED = 90,
        ALERT_DESCRIPTION_NO_RENEGOTIATION = 100,
        ALERT_DESCRIPTION_UNSUPPORTED_EXTENSION = 110,
        ALERT_DESCRIPTION_CERTIFICATE_UNOBTAINABLE = 111,
        ALERT_DESCRIPTION_UNRECOGNIZED_NAME = 112,
        ALERT_DESCRIPTION_BAD_CERTIFICATE_STATUS_RESPONSE = 113,
        ALERT_DESCRIPTION_BAD_CERTIFICATE_HASH_VALUE = 114,
        ALERT_DESCRIPTION_UNKNOWN_PSK_IDENTITY = 115,
    }
}

crate::pyrust_int_enum! {
    pub(crate) SSLErrorNumber in "ssl" {
        SSL_ERROR_SSL = crate::builtin_modules::ssl_engine::SSL_ERROR_SSL,
        SSL_ERROR_WANT_READ = crate::builtin_modules::ssl_engine::SSL_ERROR_WANT_READ,
        SSL_ERROR_WANT_WRITE = crate::builtin_modules::ssl_engine::SSL_ERROR_WANT_WRITE,
        SSL_ERROR_WANT_X509_LOOKUP = crate::builtin_modules::ssl_engine::SSL_ERROR_WANT_X509_LOOKUP,
        SSL_ERROR_SYSCALL = crate::builtin_modules::ssl_engine::SSL_ERROR_SYSCALL,
        SSL_ERROR_ZERO_RETURN = crate::builtin_modules::ssl_engine::SSL_ERROR_ZERO_RETURN,
        SSL_ERROR_WANT_CONNECT = crate::builtin_modules::ssl_engine::SSL_ERROR_WANT_CONNECT,
        SSL_ERROR_EOF = crate::builtin_modules::ssl_engine::SSL_ERROR_EOF,
        SSL_ERROR_INVALID_ERROR_CODE = crate::builtin_modules::ssl_engine::SSL_ERROR_INVALID_ERROR_CODE,
    }
}

crate::pyrust_int_enum! {
    pub(crate) VerifyMode in "ssl" {
        CERT_NONE = crate::builtin_modules::ssl_engine::CERT_NONE,
        CERT_OPTIONAL = crate::builtin_modules::ssl_engine::CERT_OPTIONAL,
        CERT_REQUIRED = crate::builtin_modules::ssl_engine::CERT_REQUIRED,
    }
}

crate::pyrust_int_enum! {
    pub(crate) TLSVersion in "ssl" {
        MINIMUM_SUPPORTED = crate::builtin_modules::ssl_engine::TLS_VERSION_MINIMUM_SUPPORTED,
        SSLv3 = crate::builtin_modules::ssl_engine::TLS_VERSION_SSLV3,
        TLSv1 = crate::builtin_modules::ssl_engine::TLS_VERSION_TLSV1,
        TLSv1_1 = crate::builtin_modules::ssl_engine::TLS_VERSION_TLSV1_1,
        TLSv1_2 = crate::builtin_modules::ssl_engine::TLS_VERSION_TLSV1_2,
        TLSv1_3 = crate::builtin_modules::ssl_engine::TLS_VERSION_TLSV1_3,
        MAXIMUM_SUPPORTED = crate::builtin_modules::ssl_engine::TLS_VERSION_MAXIMUM_SUPPORTED,
    }
}

crate::pyrust_int_enum! {
    pub(crate) _SSLMethod in "ssl" {
        PROTOCOL_TLS = crate::builtin_modules::ssl_engine::PROTOCOL_TLS,
        PROTOCOL_SSLv23 = crate::builtin_modules::ssl_engine::PROTOCOL_SSLV23,
        PROTOCOL_TLSv1 = crate::builtin_modules::ssl_engine::PROTOCOL_TLSV1,
        PROTOCOL_TLSv1_1 = crate::builtin_modules::ssl_engine::PROTOCOL_TLSV1_1,
        PROTOCOL_TLSv1_2 = crate::builtin_modules::ssl_engine::PROTOCOL_TLSV1_2,
        PROTOCOL_TLS_CLIENT = crate::builtin_modules::ssl_engine::PROTOCOL_TLS_CLIENT,
        PROTOCOL_TLS_SERVER = crate::builtin_modules::ssl_engine::PROTOCOL_TLS_SERVER,
    }
}

crate::pyrust_int_flag! {
    pub(crate) Options in "ssl" {
        OP_NO_SSLv2 = crate::builtin_modules::ssl_engine::OP_NO_SSLV2,
        OP_SINGLE_DH_USE = crate::builtin_modules::ssl_engine::OP_SINGLE_DH_USE,
        OP_SINGLE_ECDH_USE = crate::builtin_modules::ssl_engine::OP_SINGLE_ECDH_USE,
        OP_LEGACY_SERVER_CONNECT = crate::builtin_modules::ssl_engine::OP_LEGACY_SERVER_CONNECT,
        OP_ENABLE_KTLS = super::OP_ENABLE_KTLS,
        OP_IGNORE_UNEXPECTED_EOF = crate::builtin_modules::ssl_engine::OP_IGNORE_UNEXPECTED_EOF,
        OP_NO_TICKET = crate::builtin_modules::ssl_engine::OP_NO_TICKET,
        OP_NO_COMPRESSION = crate::builtin_modules::ssl_engine::OP_NO_COMPRESSION,
        OP_ENABLE_MIDDLEBOX_COMPAT = crate::builtin_modules::ssl_engine::OP_ENABLE_MIDDLEBOX_COMPAT,
        OP_CIPHER_SERVER_PREFERENCE = crate::builtin_modules::ssl_engine::OP_CIPHER_SERVER_PREFERENCE,
        OP_NO_SSLv3 = crate::builtin_modules::ssl_engine::OP_NO_SSLV3,
        OP_NO_TLSv1 = crate::builtin_modules::ssl_engine::OP_NO_TLSV1,
        OP_NO_TLSv1_2 = crate::builtin_modules::ssl_engine::OP_NO_TLSV1_2,
        OP_NO_TLSv1_1 = crate::builtin_modules::ssl_engine::OP_NO_TLSV1_1,
        OP_NO_TLSv1_3 = crate::builtin_modules::ssl_engine::OP_NO_TLSV1_3,
        OP_NO_RENEGOTIATION = crate::builtin_modules::ssl_engine::OP_NO_RENEGOTIATION,
        OP_ALL = crate::builtin_modules::ssl_engine::OP_ALL,
    }
}

crate::pyrust_int_flag! {
    pub(crate) VerifyFlags in "ssl" {
        VERIFY_DEFAULT = crate::builtin_modules::ssl_engine::VERIFY_DEFAULT,
        VERIFY_CRL_CHECK_LEAF = crate::builtin_modules::ssl_engine::VERIFY_CRL_CHECK_LEAF,
        VERIFY_CRL_CHECK_CHAIN = crate::builtin_modules::ssl_engine::VERIFY_CRL_CHECK_CHAIN,
        VERIFY_X509_STRICT = crate::builtin_modules::ssl_engine::VERIFY_X509_STRICT,
        VERIFY_ALLOW_PROXY_CERTS = crate::builtin_modules::ssl_engine::VERIFY_ALLOW_PROXY_CERTS,
        VERIFY_X509_TRUSTED_FIRST = crate::builtin_modules::ssl_engine::VERIFY_X509_TRUSTED_FIRST,
        VERIFY_X509_PARTIAL_CHAIN = crate::builtin_modules::ssl_engine::VERIFY_X509_PARTIAL_CHAIN,
    }
}

// ── Native state types for SSLSession, SSLObject & SSLSocket ─────────────────

struct SslSessionState {
    slot: Arc<SessionSlot>,
}

enum TlsConnState {
    Client {
        conn: Connection,
        store: Arc<ConnSessionStore>,
    },
    ServerAccepting(Box<Acceptor>),
    ServerActive {
        conn: Connection,
        client_ciphers: Vec<CipherSuite>,
    },
    Failed,
}

impl TlsConnState {
    fn conn(&self) -> Option<&Connection> {
        match self {
            Self::Client { conn, .. } | Self::ServerActive { conn, .. } => Some(conn),
            Self::ServerAccepting(_) | Self::Failed => None,
        }
    }

    fn conn_mut(&mut self) -> Option<&mut Connection> {
        match self {
            Self::Client { conn, .. } | Self::ServerActive { conn, .. } => Some(conn),
            Self::ServerAccepting(_) | Self::Failed => None,
        }
    }

    fn client_store(&self) -> Option<&Arc<ConnSessionStore>> {
        match self {
            Self::Client { store, .. } => Some(store),
            _ => None,
        }
    }

    fn client_ciphers(&self) -> Option<&[CipherSuite]> {
        match self {
            Self::ServerActive { client_ciphers, .. } => Some(client_ciphers),
            _ => None,
        }
    }
}

struct SslObjectState {
    tls: TlsConnState,
    incoming: Rc<RefCell<MemoryBioInner>>,
    outgoing: Rc<RefCell<MemoryBioInner>>,
    context: Value,
    server_side: bool,
    server_hostname: Option<String>,
    verify_mode: i64,
    handshake_started: bool,
    handshake_done: bool,
    shutdown_sent: bool,
    seed_session: Option<Arc<SessionSlot>>,
    fallback_session: Option<Arc<SessionSlot>>,
}

struct SslSocketState {
    tls: Option<TlsConnState>,
    context: Value,
    server_side: bool,
    server_hostname: Option<String>,
    do_handshake_on_connect: bool,
    suppress_ragged_eofs: bool,
    verify_mode: i64,
    handshake_started: bool,
    handshake_done: bool,
    connected: bool,
    pending_session: Option<Value>,
    seed_session: Option<Arc<SessionSlot>>,
    fallback_session: Option<Arc<SessionSlot>>,
}

// ── Helper functions ─────────────────────────────────────────────────────────

fn call_pos(interp: &mut Interpreter, callee: Value, args: &[Value]) -> Result<Value> {
    let expanded: Vec<ExpandedCallArg> = args
        .iter()
        .cloned()
        .map(|value| ExpandedCallArg { name: None, value })
        .collect();
    interp.call_function_expanded(callee, &expanded)
}

fn ssl_mod_attr(interp: &mut Interpreter, name: &str) -> Result<Value> {
    let m = interp.load_module("ssl")?;
    interp.get_attr(&m, name)
}

fn enum_wrap(interp: &mut Interpreter, enum_name: &str, raw: i64) -> Result<Value> {
    if let Ok(cls) = ssl_mod_attr(interp, enum_name)
        && let Ok(val) = call_pos(interp, cls, &[Value::int(raw)])
    {
        return Ok(val);
    }
    Ok(Value::int(raw))
}

fn check_purpose_arg(interp: &mut Interpreter, val: &Value) -> Result<i64> {
    let purpose_cls = ssl_mod_attr(interp, "Purpose")?;
    let is_inst = call_pos(
        interp,
        Value::builtin_function("isinstance"),
        &[val.clone(), purpose_cls],
    )?;
    if !interp.truthy_value(&is_inst)? {
        return Err(PyError::named(
            "TypeError",
            format!(
                "purpose must be a Purpose enum, not {}",
                value_type_name_str(val)
            ),
        ));
    }
    let nid_val = interp.get_attr(val, "nid")?;
    let idx = PyIndex::try_from_value_with_interp(interp, &nid_val, "purpose", "purpose")?;
    idx.expect_i64("purpose", "purpose")
}

fn lookup_asn1_txt(
    string: &str,
    allow_name: bool,
) -> Result<(i64, &'static str, &'static str, &'static str)> {
    match string {
        PURPOSE_SERVER_AUTH_OID => Ok((
            PURPOSE_SERVER_AUTH_NID,
            PURPOSE_SERVER_AUTH_SHORTNAME,
            PURPOSE_SERVER_AUTH_LONGNAME,
            PURPOSE_SERVER_AUTH_OID,
        )),
        PURPOSE_CLIENT_AUTH_OID => Ok((
            ssl_engine::PURPOSE_CLIENT_AUTH_NID,
            PURPOSE_CLIENT_AUTH_SHORTNAME,
            PURPOSE_CLIENT_AUTH_LONGNAME,
            PURPOSE_CLIENT_AUTH_OID,
        )),
        PURPOSE_SERVER_AUTH_SHORTNAME | PURPOSE_SERVER_AUTH_LONGNAME if allow_name => Ok((
            PURPOSE_SERVER_AUTH_NID,
            PURPOSE_SERVER_AUTH_SHORTNAME,
            PURPOSE_SERVER_AUTH_LONGNAME,
            PURPOSE_SERVER_AUTH_OID,
        )),
        PURPOSE_CLIENT_AUTH_SHORTNAME | PURPOSE_CLIENT_AUTH_LONGNAME if allow_name => Ok((
            ssl_engine::PURPOSE_CLIENT_AUTH_NID,
            PURPOSE_CLIENT_AUTH_SHORTNAME,
            PURPOSE_CLIENT_AUTH_LONGNAME,
            PURPOSE_CLIENT_AUTH_OID,
        )),
        other => Err(PyError::named(
            "ValueError",
            format!("unknown object '{other}'"),
        )),
    }
}

fn lookup_asn1_nid(nid: i64) -> Result<(i64, &'static str, &'static str, &'static str)> {
    if nid == PURPOSE_SERVER_AUTH_NID {
        Ok((
            PURPOSE_SERVER_AUTH_NID,
            PURPOSE_SERVER_AUTH_SHORTNAME,
            PURPOSE_SERVER_AUTH_LONGNAME,
            PURPOSE_SERVER_AUTH_OID,
        ))
    } else if nid == ssl_engine::PURPOSE_CLIENT_AUTH_NID {
        Ok((
            ssl_engine::PURPOSE_CLIENT_AUTH_NID,
            PURPOSE_CLIENT_AUTH_SHORTNAME,
            PURPOSE_CLIENT_AUTH_LONGNAME,
            PURPOSE_CLIENT_AUTH_OID,
        ))
    } else {
        Err(PyError::named("ValueError", format!("unknown NID {nid}")))
    }
}

fn make_asn1_tuple(
    interp: &mut Interpreter,
    cls: Value,
    nid: i64,
    shortname: &str,
    longname: &str,
    oid: &str,
) -> Result<Value> {
    let tuple_cls = Value::py_class(
        crate::interpreter::primitive_class_by_name("tuple")
            .ok_or_else(|| PyError::runtime("tuple class not available".to_string()))?,
    );
    let tuple_new = interp.get_attr(&tuple_cls, "__new__")?;
    let items = Value::tuple(vec![
        Value::int(nid),
        Value::string(shortname),
        Value::string(longname),
        Value::string(oid),
    ]);
    call_pos(interp, tuple_new, &[cls, items])
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse OpenSSL/ASN.1 certificate time string (`"%b %d %H:%M:%S %Y GMT"`) into
/// integer UTC epoch seconds matching CPython 3.12's `ssl.cert_time_to_seconds`.
fn parse_cert_time_to_seconds(cert_time: &str) -> Result<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let bad_full = || {
        PyError::named(
            "ValueError",
            format!(
                "time data {} does not match format \"%b %d %H:%M:%S %Y GMT\"",
                Value::string(cert_time).repr_raw()
            ),
        )
    };
    let bytes = cert_time.as_bytes();
    if bytes.len() < 3 || !cert_time.is_char_boundary(3) {
        return Err(bad_full());
    }
    let mon_lower = cert_time[..3].to_ascii_lowercase();
    let Some(mon_idx) = MONTHS.iter().position(|&m| m == mon_lower) else {
        return Err(bad_full());
    };
    let month = (mon_idx as i64) + 1;
    let rest = &cert_time[3..];
    let bad_rest = || {
        PyError::named(
            "ValueError",
            format!(
                "time data {} does not match format ' %d %H:%M:%S %Y GMT'",
                Value::string(rest).repr_raw()
            ),
        )
    };

    let rb = rest.as_bytes();
    let mut i = 0usize;

    let skip_ws = |pos: &mut usize| -> bool {
        let start = *pos;
        while *pos < rb.len() && rb[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        *pos > start
    };

    let parse_digits = |pos: &mut usize, min_len: usize, max_len: usize| -> Option<i64> {
        let start = *pos;
        let mut val: i64 = 0;
        while *pos < rb.len() && (*pos - start) < max_len && rb[*pos].is_ascii_digit() {
            val = val * 10 + i64::from(rb[*pos] - b'0');
            *pos += 1;
        }
        let count = *pos - start;
        if count >= min_len { Some(val) } else { None }
    };

    if !skip_ws(&mut i) {
        return Err(bad_rest());
    }
    let day = parse_digits(&mut i, 1, 2).ok_or_else(bad_rest)?;
    if !(1..=31).contains(&day) {
        return Err(bad_rest());
    }
    if !skip_ws(&mut i) {
        return Err(bad_rest());
    }
    let hour = parse_digits(&mut i, 1, 2).ok_or_else(bad_rest)?;
    if !(0..=23).contains(&hour) {
        return Err(bad_rest());
    }
    if i >= rb.len() || rb[i] != b':' {
        return Err(bad_rest());
    }
    i += 1;
    let minute = parse_digits(&mut i, 1, 2).ok_or_else(bad_rest)?;
    if !(0..=59).contains(&minute) {
        return Err(bad_rest());
    }
    if i >= rb.len() || rb[i] != b':' {
        return Err(bad_rest());
    }
    i += 1;
    let second = parse_digits(&mut i, 1, 2).ok_or_else(bad_rest)?;
    if !(0..=61).contains(&second) {
        return Err(bad_rest());
    }
    if !skip_ws(&mut i) {
        return Err(bad_rest());
    }
    let year = parse_digits(&mut i, 4, 4).ok_or_else(bad_rest)?;
    if year < 1 {
        return Err(bad_rest());
    }
    if !skip_ws(&mut i) {
        return Err(bad_rest());
    }
    if i + 3 > rb.len() || !rb[i..i + 3].eq_ignore_ascii_case(b"gmt") {
        return Err(bad_rest());
    }
    i += 3;
    if i != rb.len() {
        return Err(PyError::named(
            "ValueError",
            format!("unconverted data remains: {}", &rest[i..]),
        ));
    }

    // Match CPython's `calendar.timegm((year, month, day, hour, minute, second))`,
    // which computes `date(year, month, 1).toordinal() - EPOCH + (day - 1)`.
    let days = days_from_civil(year, month, 1) + (day - 1);
    Ok(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

#[cfg(windows)]
mod win_cert_store {
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr;

    use windows_sys::Win32::Foundation::GetLastError;

    use crate::error::{PyError, Result};
    use crate::value::{PyKey, PySet, Value};

    const X509_ASN_ENCODING: u32 = 0x0000_0001;
    const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
    const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;

    const CERT_STORE_PROV_SYSTEM_W: *const c_void = 10 as *const c_void;
    const CERT_STORE_OPEN_EXISTING_FLAG: u32 = 0x0000_4000;
    const CERT_STORE_READONLY_FLAG: u32 = 0x0000_8000;
    const CERT_SYSTEM_STORE_CURRENT_USER: u32 = 1 << 16;
    const CERT_SYSTEM_STORE_LOCAL_MACHINE: u32 = 2 << 16;

    #[repr(C)]
    struct CertContext {
        dw_cert_encoding_type: u32,
        pb_cert_encoded: *const u8,
        cb_cert_encoded: u32,
        p_cert_info: *const c_void,
        h_cert_store: *mut c_void,
    }

    #[repr(C)]
    struct CrlContext {
        dw_cert_encoding_type: u32,
        pb_crl_encoded: *const u8,
        cb_crl_encoded: u32,
        p_crl_info: *const c_void,
        h_cert_store: *mut c_void,
    }

    #[repr(C)]
    struct CtlUsage {
        c_usage_identifier: u32,
        rgpsz_usage_identifier: *const *const c_char,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CertOpenStore(
            lpsz_store_provider: *const c_void,
            dw_encoding_type: u32,
            h_crypt_prov: usize,
            dw_flags: u32,
            pv_para: *const c_void,
        ) -> *mut c_void;
        fn CertCloseStore(h_cert_store: *mut c_void, dw_flags: u32) -> i32;
        fn CertEnumCertificatesInStore(
            h_cert_store: *mut c_void,
            p_prev_cert_context: *const CertContext,
        ) -> *const CertContext;
        fn CertFreeCertificateContext(p_cert_context: *const CertContext) -> i32;
        fn CertEnumCRLsInStore(
            h_cert_store: *mut c_void,
            p_prev_crl_context: *const CrlContext,
        ) -> *const CrlContext;
        fn CertFreeCRLContext(p_crl_context: *const CrlContext) -> i32;
        fn CertGetEnhancedKeyUsage(
            p_cert_context: *const CertContext,
            dw_flags: u32,
            p_usage: *mut c_void,
            pcb_usage: *mut u32,
        ) -> i32;
    }

    struct CertStoreGuard(*mut c_void);

    impl Drop for CertStoreGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` is a valid non-null HCERTSTORE opened by `CertOpenStore`.
                unsafe {
                    CertCloseStore(self.0, 0);
                }
            }
        }
    }

    fn encoding_type_value(encoding: u32) -> Value {
        if encoding == X509_ASN_ENCODING {
            Value::string("x509_asn")
        } else if encoding == PKCS_7_ASN_ENCODING {
            Value::string("pkcs_7_asn")
        } else {
            Value::int(i64::from(encoding))
        }
    }

    fn open_system_store_with_flags(store_name: &str, flags: u32) -> Result<CertStoreGuard> {
        if store_name.contains('\0') {
            return Err(PyError::named("ValueError", "embedded null character"));
        }
        let mut wide: Vec<u16> = store_name.encode_utf16().collect();
        wide.push(0);
        // SAFETY: `wide` is a NUL-terminated UTF-16 store name; flags open
        // the requested system store read-only without mutating the registry.
        let handle =
            unsafe { CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, flags, wide.as_ptr().cast()) };
        if handle.is_null() {
            // SAFETY: `GetLastError` is thread-local and always safe to call.
            let err = unsafe { GetLastError() };
            return Err(PyError::named(
                "OSError",
                format!("[WinError {err}] Failed to open certificate store '{store_name}'"),
            ));
        }
        Ok(CertStoreGuard(handle))
    }

    fn open_system_stores(store_name: &str) -> Result<Vec<CertStoreGuard>> {
        let cu = open_system_store_with_flags(
            store_name,
            CERT_STORE_READONLY_FLAG | CERT_SYSTEM_STORE_CURRENT_USER,
        )?;
        let mut stores = vec![cu];
        if let Ok(lm) = open_system_store_with_flags(
            store_name,
            CERT_STORE_READONLY_FLAG
                | CERT_STORE_OPEN_EXISTING_FLAG
                | CERT_SYSTEM_STORE_LOCAL_MACHINE,
        ) {
            stores.push(lm);
        }
        Ok(stores)
    }

    fn parse_cert_eku(p_cert_ctx: *const CertContext) -> Result<Value> {
        let mut cb_usage: u32 = 0;
        // SAFETY: `p_cert_ctx` is a valid pointer returned by `CertEnumCertificatesInStore`.
        let ok = unsafe { CertGetEnhancedKeyUsage(p_cert_ctx, 0, ptr::null_mut(), &mut cb_usage) };
        if ok == 0 {
            // SAFETY: `GetLastError` is thread-local and always safe to call.
            let err = unsafe { GetLastError() };
            if err == CRYPT_E_NOT_FOUND {
                return Ok(Value::bool_(true));
            }
            return Err(PyError::named(
                "OSError",
                format!("[WinError {err}] CertGetEnhancedKeyUsage failed"),
            ));
        }
        if cb_usage == 0 {
            return Ok(Value::bool_(true));
        }

        let words = (cb_usage as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buf: Vec<usize> = vec![0; words.max(2)];
        // SAFETY: `buf` is properly aligned and has at least `cb_usage` bytes capacity.
        let ok = unsafe {
            CertGetEnhancedKeyUsage(p_cert_ctx, 0, buf.as_mut_ptr().cast(), &mut cb_usage)
        };
        if ok == 0 {
            // SAFETY: `GetLastError` is thread-local and always safe to call.
            let err = unsafe { GetLastError() };
            if err == CRYPT_E_NOT_FOUND {
                return Ok(Value::bool_(true));
            }
            return Err(PyError::named(
                "OSError",
                format!("[WinError {err}] CertGetEnhancedKeyUsage failed"),
            ));
        }

        // SAFETY: `CertGetEnhancedKeyUsage` writes a valid `CTL_USAGE` struct at the start of `buf`.
        let usage = unsafe { &*buf.as_ptr().cast::<CtlUsage>() };
        if usage.c_usage_identifier == 0 {
            // SAFETY: `GetLastError` distinguishes "no EKU / all purposes" (`CRYPT_E_NOT_FOUND`)
            // from "explicitly empty EKU / no purposes" (`ERROR_SUCCESS`).
            let err = unsafe { GetLastError() };
            if err == CRYPT_E_NOT_FOUND {
                return Ok(Value::bool_(true));
            }
            return Ok(pyrust_builtins::frozenset::frozenset(PySet::default()));
        }

        let mut set = PySet::default();
        for idx in 0..(usage.c_usage_identifier as usize) {
            // SAFETY: `rgpsz_usage_identifier` points to `c_usage_identifier` NUL-terminated ASCII OID strings.
            let oid_ptr = unsafe { *usage.rgpsz_usage_identifier.add(idx) };
            if !oid_ptr.is_null() {
                // SAFETY: `oid_ptr` is a valid NUL-terminated C string inside `buf`.
                let oid = unsafe { CStr::from_ptr(oid_ptr) }.to_string_lossy();
                set.insert(PyKey::str_from(oid.as_ref()));
            }
        }
        Ok(pyrust_builtins::frozenset::frozenset(set))
    }

    pub(super) fn enum_certificates(store_name: &str) -> Result<Value> {
        let stores = open_system_stores(store_name)?;
        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::<(Vec<u8>, u32)>::new();
        for store in &stores {
            let mut p_ctx: *const CertContext = ptr::null();
            loop {
                // SAFETY: `store.0` is a valid open store and `p_ctx` is either null or the previous context.
                p_ctx = unsafe { CertEnumCertificatesInStore(store.0, p_ctx) };
                if p_ctx.is_null() {
                    break;
                }
                // SAFETY: `p_ctx` is non-null and valid until the next `CertEnumCertificatesInStore` or free call.
                let (der_bytes, encoding) = unsafe {
                    let ctx = &*p_ctx;
                    let slice = if ctx.pb_cert_encoded.is_null() || ctx.cb_cert_encoded == 0 {
                        &[]
                    } else {
                        std::slice::from_raw_parts(
                            ctx.pb_cert_encoded,
                            ctx.cb_cert_encoded as usize,
                        )
                    };
                    (slice.to_vec(), ctx.dw_cert_encoding_type)
                };
                if !seen.insert((der_bytes.clone(), encoding)) {
                    continue;
                }
                let trust = match parse_cert_eku(p_ctx) {
                    Ok(v) => v,
                    Err(e) => {
                        // SAFETY: Exiting the enumeration loop early requires freeing `p_ctx`.
                        unsafe {
                            CertFreeCertificateContext(p_ctx);
                        }
                        return Err(e);
                    }
                };
                results.push(Value::tuple(vec![
                    Value::bytes(der_bytes),
                    encoding_type_value(encoding),
                    trust,
                ]));
            }
        }
        Ok(Value::list(results))
    }

    pub(super) fn enum_crls(store_name: &str) -> Result<Value> {
        let stores = open_system_stores(store_name)?;
        let mut results = Vec::new();
        let mut seen = std::collections::HashSet::<(Vec<u8>, u32)>::new();
        for store in &stores {
            let mut p_ctx: *const CrlContext = ptr::null();
            loop {
                // SAFETY: `store.0` is a valid open store and `p_ctx` is either null or the previous CRL context.
                p_ctx = unsafe { CertEnumCRLsInStore(store.0, p_ctx) };
                if p_ctx.is_null() {
                    break;
                }
                // SAFETY: `p_ctx` is non-null and valid until the next `CertEnumCRLsInStore` call.
                let (der_bytes, encoding) = unsafe {
                    let ctx = &*p_ctx;
                    let slice = if ctx.pb_crl_encoded.is_null() || ctx.cb_crl_encoded == 0 {
                        &[]
                    } else {
                        std::slice::from_raw_parts(ctx.pb_crl_encoded, ctx.cb_crl_encoded as usize)
                    };
                    (slice.to_vec(), ctx.dw_cert_encoding_type)
                };
                if !seen.insert((der_bytes.clone(), encoding)) {
                    continue;
                }
                results.push(Value::tuple(vec![
                    Value::bytes(der_bytes),
                    encoding_type_value(encoding),
                ]));
            }
        }
        let _ = CertFreeCRLContext;
        Ok(Value::list(results))
    }
}

fn parse_optional_hostname(val: OptValueRef<'_>) -> Result<Option<String>> {
    match val.as_value() {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => {
            if let Some(s) = v.as_str() {
                Ok(Some(s.to_owned()))
            } else if let ValueKind::Bytes(b) = v.kind() {
                let s = std::str::from_utf8(b)
                    .map_err(|_| PyError::named("ValueError", "invalid server_hostname bytes"))?;
                Ok(Some(s.to_owned()))
            } else {
                Err(PyError::named(
                    "TypeError",
                    format!(
                        "server_hostname must be str, bytes, or None, not {}",
                        value_type_name_str(v)
                    ),
                ))
            }
        }
    }
}

fn format_peercert(conn: &Connection, verify_mode: i64, binary_form: bool) -> Result<Value> {
    let Some(der) = ssl_engine::peer_leaf_cert_der(conn) else {
        if binary_form {
            return Ok(Value::none());
        }
        return Ok(Value::dict(PyDict::default()));
    };
    if binary_form {
        return Ok(Value::bytes(der));
    }
    if verify_mode == CERT_NONE {
        // CPython 3.12 returns `{}` when peer certificate verification is disabled.
        return Ok(Value::dict(PyDict::default()));
    }
    ssl_engine::parse_cert_der_to_py_dict(&der)
}

fn format_cipher_value(conn: &Connection) -> Value {
    match ssl_engine::cipher_tuple(conn) {
        Some((name, ver, bits)) => Value::tuple(vec![
            Value::string(name),
            Value::string(ver),
            Value::int(bits),
        ]),
        None => Value::none(),
    }
}

fn format_version_value(conn: &Connection) -> Value {
    match ssl_engine::protocol_version_str(conn) {
        Some(ver) => Value::string(ver),
        None => Value::none(),
    }
}

fn format_alpn_value(conn: &Connection) -> Value {
    match ssl_engine::selected_alpn(conn) {
        Some(proto) => Value::string(proto),
        None => Value::none(),
    }
}

fn write_into_py_buffer(buf_val: &Value, data: &[u8]) -> Result<Value> {
    let (dst_rc, offset, capacity) = super::_socket::extract_writable_buffer_pub(buf_val)?;
    if data.len() > capacity {
        return Err(PyError::named(
            "ValueError",
            "nbytes is greater than the length of the buffer",
        ));
    }
    let mut dst = dst_rc.borrow_mut();
    let end = offset + data.len();
    if end > dst.len() {
        return Err(PyError::named(
            "BufferError",
            "underlying buffer shrunk during read",
        ));
    }
    dst[offset..end].copy_from_slice(data);
    Ok(Value::int(data.len() as i64))
}

fn extract_crt_fopen_path(
    interp: &mut Interpreter,
    val: &Value,
    fn_name: &str,
    arg_name: &str,
) -> Result<(std::path::PathBuf, String, Value)> {
    #[cfg(windows)]
    {
        let _ = (interp, fn_name, arg_name);
        let Some(s) = val.as_str() else {
            return Err(PyError::named(
                "TypeError",
                format!(
                    "str file path expected under Windows, got <class '{}'>",
                    value_type_name_str(val)
                ),
            ));
        };
        if s.contains('\0') {
            return Err(PyError::named("ValueError", "embedded null character"));
        }
        Ok((std::path::PathBuf::from(s), s.to_string(), val.clone()))
    }
    #[cfg(not(windows))]
    {
        let p = PyPath::try_from_value_with_interp(interp, val, fn_name, arg_name)?;
        let disp = p.as_path().to_string_lossy().into_owned();
        let s_val = Value::string(&disp);
        Ok((p.into_path_buf(), disp, s_val))
    }
}

fn is_py_callable(interp: &mut Interpreter, val: &Value) -> Result<bool> {
    let res = call_pos(
        interp,
        Value::builtin_function("callable"),
        std::slice::from_ref(val),
    )?;
    interp.truthy_value(&res)
}

fn make_ssl_session(interp: &mut Interpreter, slot: Arc<SessionSlot>) -> Result<Value> {
    let cls_val = ssl_mod_attr(interp, "SSLSession")?;
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(PyError::runtime(
            "ssl.SSLSession is not a class".to_string(),
        ));
    };
    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls_rc),
        attrs: InstanceAttrs::new(),
    })));
    set_native_state(&inst, SslSessionState { slot })?;
    Ok(inst)
}

fn validate_session_for_conn(
    ctx_id: u64,
    server_side: bool,
    handshake_done: bool,
    session_val: &Value,
) -> Result<Arc<SessionSlot>> {
    if !has_native_state::<SslSessionState>(session_val) {
        return Err(PyError::named("TypeError", "Value is not a SSLSession."));
    }
    let slot = with_native_state::<SslSessionState, _>(session_val, "SSLSession", |s| {
        Ok(Arc::clone(&s.slot))
    })?;
    if slot.context_id != ctx_id {
        return Err(PyError::named(
            "ValueError",
            "Session refers to a different SSLContext.",
        ));
    }
    if server_side {
        return Err(PyError::named(
            "ValueError",
            "Cannot set session for server-side SSLSocket.",
        ));
    }
    if handshake_done {
        return Err(PyError::named(
            "ValueError",
            "Cannot set session after handshake.",
        ));
    }
    Ok(slot)
}

fn current_session_value(
    interp: &mut Interpreter,
    tls: &TlsConnState,
    server_side: bool,
    handshake_done: bool,
    seed_session: Option<&Arc<SessionSlot>>,
    fallback_session: Option<&Arc<SessionSlot>>,
) -> Result<Value> {
    if server_side {
        if handshake_done && let Some(slot) = fallback_session {
            return make_ssl_session(interp, Arc::clone(slot));
        }
        return Ok(Value::none());
    }
    if let Some(store) = tls.client_store()
        && let Some(slot) = store.latest()
    {
        return make_ssl_session(interp, slot);
    }
    if handshake_done {
        if tls.conn().is_some_and(ssl_engine::session_reused)
            && let Some(slot) = seed_session
        {
            return make_ssl_session(interp, Arc::clone(slot));
        }
        if let Some(slot) = fallback_session {
            return make_ssl_session(interp, Arc::clone(slot));
        }
        return Ok(Value::none());
    }
    if let Some(slot) = seed_session {
        return make_ssl_session(interp, Arc::clone(slot));
    }
    Ok(Value::none())
}

fn format_shared_ciphers(ctx_val: &Value, offered: &[CipherSuite]) -> Result<Value> {
    let pairs = with_native_state::<SslContextState, _>(ctx_val, "SSLContext", |ctx| {
        Ok(ctx.shared_ciphers(offered))
    })?;
    let items: Vec<Value> = pairs
        .into_iter()
        .map(|(name, proto, bits)| {
            Value::tuple(vec![
                Value::string(name),
                Value::string(proto),
                Value::int(bits),
            ])
        })
        .collect();
    Ok(Value::list(items))
}

fn get_channel_binding_impl(
    tls: Option<&TlsConnState>,
    handshake_done: bool,
    cb_type: &str,
) -> Result<Value> {
    if cb_type != "tls-unique" {
        let msg = if tls.is_some() {
            format!("'{cb_type}' channel binding type not implemented")
        } else {
            format!("{cb_type} channel binding type not implemented")
        };
        return Err(PyError::named("ValueError", msg));
    }
    if !handshake_done {
        return Ok(Value::none());
    }
    Ok(tls
        .and_then(TlsConnState::conn)
        .and_then(ssl_engine::tls_unique_binding)
        .map(Value::bytes)
        .unwrap_or_else(Value::none))
}

fn verify_client_post_handshake_impl(
    interp: &mut Interpreter,
    tls: &TlsConnState,
    server_side: bool,
    handshake_done: bool,
) -> Result<Value> {
    let is_tls13 = handshake_done
        && tls.conn().and_then(|c| c.protocol_version()) == Some(ProtocolVersion::TLSv1_3);
    if !is_tls13 {
        return Err(ssl_engine::raise_ssl_error(
            interp,
            "SSLError",
            266,
            "WRONG_SSL_VERSION",
            "wrong ssl version",
        ));
    }
    if !server_side {
        return Err(ssl_engine::raise_ssl_error(
            interp,
            "SSLError",
            284,
            "NOT_SERVER",
            "not server",
        ));
    }
    Err(ssl_engine::raise_ssl_error(
        interp,
        "SSLError",
        279,
        "EXTENSION_NOT_RECEIVED",
        "extension not received",
    ))
}

fn run_sni_callback(
    interp: &mut Interpreter,
    self_val: &Value,
    ctx_val: &Value,
    sni: Option<&str>,
) -> std::result::Result<(), u8> {
    let cb_opt = with_native_state::<SslContextState, _>(ctx_val, "SSLContext", |c| {
        Ok(c.sni_callback.clone())
    })
    .ok()
    .flatten();
    let Some(cb) = cb_opt else {
        return Ok(());
    };
    let sni_val = sni.map_or_else(Value::none, Value::string);
    match call_pos(interp, cb, &[self_val.clone(), sni_val, ctx_val.clone()]) {
        Err(_) => Err(80), // ALERT_DESCRIPTION_INTERNAL_ERROR
        Ok(ret) if ret.is_none() => Ok(()),
        Ok(ret) => {
            if let Ok(idx) =
                PyIndex::try_from_value_with_interp(interp, &ret, "sni_callback", "alert")
                && let Ok(code) = idx.expect_i64("sni_callback", "alert")
                && (0..=255).contains(&code)
            {
                return Err(code as u8);
            }
            Err(80)
        }
    }
}

fn record_handshake_start(ctx_val: &Value, server_side: bool) {
    let _ = with_native_state::<SslContextState, _>(ctx_val, "SSLContext", |c| {
        let mut s = c.stats.borrow_mut();
        if server_side {
            s.accept += 1;
        } else {
            s.connect += 1;
        }
        Ok(())
    });
}

fn record_handshake_complete(ctx_val: &Value, server_side: bool, reused: bool) {
    let _ = with_native_state::<SslContextState, _>(ctx_val, "SSLContext", |c| {
        let mut s = c.stats.borrow_mut();
        if server_side {
            s.accept_good += 1;
        } else {
            s.connect_good += 1;
        }
        if reused {
            s.hits += 1;
        }
        Ok(())
    });
}

fn ssl_object_do_handshake_impl(interp: &mut Interpreter, self_val: &Value) -> Result<()> {
    let (already_done, first_start, server_side, ctx_val, incoming, outgoing, acceptor_opt) =
        with_native_state_mut::<SslObjectState, _>(self_val, "SSLObject", |st| {
            if st.handshake_done {
                return Ok((
                    true,
                    false,
                    st.server_side,
                    st.context.clone(),
                    Rc::clone(&st.incoming),
                    Rc::clone(&st.outgoing),
                    None,
                ));
            }
            let first = !st.handshake_started;
            st.handshake_started = true;
            let acc = if matches!(st.tls, TlsConnState::ServerAccepting(_)) {
                match std::mem::replace(&mut st.tls, TlsConnState::Failed) {
                    TlsConnState::ServerAccepting(a) => Some(a),
                    _ => None,
                }
            } else {
                None
            };
            Ok((
                false,
                first,
                st.server_side,
                st.context.clone(),
                Rc::clone(&st.incoming),
                Rc::clone(&st.outgoing),
                acc,
            ))
        })?;
    if already_done {
        return Ok(());
    }
    if first_start {
        record_handshake_start(&ctx_val, server_side);
    }

    if let Some(mut acceptor) = acceptor_opt {
        let accepted = match ssl_engine::bio_accept(interp, &mut acceptor, &incoming, &outgoing) {
            Ok(a) => a,
            Err(acc_err) => {
                if !acc_err.fatal {
                    let _ =
                        with_native_state_mut::<SslObjectState, _>(self_val, "SSLObject", |st| {
                            st.tls = TlsConnState::ServerAccepting(acceptor);
                            Ok(())
                        });
                }
                return Err(acc_err.error);
            }
        };
        let sni = accepted.client_hello().server_name().map(str::to_owned);
        let client_ciphers = accepted.client_hello().cipher_suites().to_vec();
        if let Err(alert_desc) = run_sni_callback(interp, self_val, &ctx_val, sni.as_deref()) {
            outgoing
                .borrow_mut()
                .write_bytes(&ssl_engine::fatal_alert_record(alert_desc));
            return Err(ssl_engine::raise_ssl_error(
                interp,
                "SSLError",
                SSL_ERROR_SSL,
                "CALLBACK_FAILED",
                "callback failed",
            ));
        }
        let active_ctx = with_native_state::<SslObjectState, _>(self_val, "SSLObject", |st| {
            Ok(st.context.clone())
        })?;
        let ctx_snap =
            with_native_state::<SslContextState, _>(&active_ctx, "SSLContext", |c| Ok(c.clone()))?;
        if !ctx_snap.has_server_credentials() {
            outgoing
                .borrow_mut()
                .write_bytes(&ssl_engine::fatal_alert_record(40));
            return Err(ssl_engine::no_shared_cipher_error(interp));
        }
        let server_cfg = ctx_snap.build_server_config(interp)?;
        let conn = match ssl_engine::finish_server_accept(interp, accepted, server_cfg) {
            Ok(c) => c,
            Err((py_err, alert_bytes)) => {
                outgoing.borrow_mut().write_bytes(&alert_bytes);
                return Err(py_err);
            }
        };
        with_native_state_mut::<SslObjectState, _>(self_val, "SSLObject", |st| {
            st.tls = TlsConnState::ServerActive {
                conn,
                client_ciphers,
            };
            st.verify_mode = ctx_snap.verify_mode;
            Ok(())
        })?;
    }

    let (active_ctx, reused) =
        with_native_state_mut::<SslObjectState, _>(self_val, "SSLObject", |st| {
            let Some(conn) = st.tls.conn_mut() else {
                return Err(ssl_engine::raise_ssl_error(
                    interp,
                    "SSLError",
                    SSL_ERROR_SSL,
                    "SSL_ERROR",
                    "TLS handshake failed",
                ));
            };
            ssl_engine::bio_do_handshake(interp, conn, &st.incoming, &st.outgoing)?;
            let reused = ssl_engine::session_reused(conn);
            st.handshake_done = true;
            let ctx_id = with_native_state::<SslContextState, _>(&st.context, "SSLContext", |c| {
                Ok(c.context_id)
            })
            .unwrap_or(0);
            if st.fallback_session.is_none() {
                let id = if st.server_side {
                    ssl_engine::random_session_id()?
                } else {
                    Vec::new()
                };
                st.fallback_session = Some(Arc::new(SessionSlot::without_ticket(ctx_id, id)));
            }
            Ok((st.context.clone(), reused))
        })?;
    record_handshake_complete(&active_ctx, server_side, reused);
    Ok(())
}

fn get_sock_handle(interp: &mut Interpreter, sock_val: &Value) -> Result<Value> {
    interp.get_attr(sock_val, "_handle").map_err(|_| {
        PyError::named(
            "TypeError",
            format!(
                "expected a socket object, got {}",
                value_type_name_str(sock_val)
            ),
        )
    })
}

struct SslSocketInit<'a> {
    context_val: Value,
    ctx_snapshot: &'a SslContextState,
    handle: Value,
    family: Value,
    sock_type: Value,
    proto: Value,
    server_side: bool,
    server_hostname: Option<String>,
    do_handshake_on_connect: bool,
    suppress_ragged_eofs: bool,
    connected: bool,
    session_val: Option<Value>,
}

fn instantiate_ssl_socket(interp: &mut Interpreter, init: SslSocketInit<'_>) -> Result<Value> {
    let cls_val = ssl_mod_attr(interp, "SSLSocket")?;
    let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
        return Err(PyError::runtime("ssl.SSLSocket is not a class".to_string()));
    };
    let mut attrs = InstanceAttrs::new();
    attrs.insert("_handle", init.handle);
    attrs.insert("_family", init.family);
    attrs.insert("_type", init.sock_type);
    attrs.insert("_proto", init.proto);
    attrs.insert("_io_refs", Value::int(0));
    attrs.insert("_closed", Value::bool_(false));

    let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
        class: Rc::clone(cls_rc),
        attrs,
    })));

    let (tls, seed_session, pending_session) = if init.connected {
        if init.server_side {
            if let Some(ref sv) = init.session_val {
                let _ = validate_session_for_conn(init.ctx_snapshot.context_id, true, false, sv)?;
            }
            (
                Some(TlsConnState::ServerAccepting(Box::default())),
                None,
                None,
            )
        } else {
            let seed = match init.session_val {
                Some(ref sv) => Some(validate_session_for_conn(
                    init.ctx_snapshot.context_id,
                    false,
                    false,
                    sv,
                )?),
                None => None,
            };
            let store = Arc::new(ConnSessionStore::new(
                init.ctx_snapshot.context_id,
                seed.as_deref(),
            ));
            let conn = init.ctx_snapshot.build_client_connection(
                interp,
                init.server_hostname.as_deref(),
                Arc::clone(&store),
            )?;
            (Some(TlsConnState::Client { conn, store }), seed, None)
        }
    } else {
        if init.server_side
            && let Some(ref sv) = init.session_val
        {
            let _ = validate_session_for_conn(init.ctx_snapshot.context_id, true, false, sv)?;
        }
        (None, None, init.session_val)
    };

    set_native_state(
        &inst,
        SslSocketState {
            tls,
            context: init.context_val,
            server_side: init.server_side,
            server_hostname: init.server_hostname,
            do_handshake_on_connect: init.do_handshake_on_connect,
            suppress_ragged_eofs: init.suppress_ragged_eofs,
            verify_mode: init.ctx_snapshot.verify_mode,
            handshake_started: false,
            handshake_done: false,
            connected: init.connected,
            pending_session,
            seed_session,
            fallback_session: None,
        },
    )?;

    if init.connected && init.do_handshake_on_connect {
        ssl_socket_do_handshake_impl(interp, &inst)?;
    }

    Ok(inst)
}

fn ssl_socket_ensure_conn(interp: &mut Interpreter, self_val: &Value) -> Result<()> {
    let needs_conn =
        with_native_state::<SslSocketState, _>(self_val, "SSLSocket", |st| Ok(st.tls.is_none()))?;
    if !needs_conn {
        return Ok(());
    }
    let (ctx_val, server_side, hostname, pending_session) =
        with_native_state::<SslSocketState, _>(self_val, "SSLSocket", |st| {
            Ok((
                st.context.clone(),
                st.server_side,
                st.server_hostname.clone(),
                st.pending_session.clone(),
            ))
        })?;
    let ctx_snap =
        with_native_state::<SslContextState, _>(&ctx_val, "SSLContext", |c| Ok(c.clone()))?;
    let (new_tls, seed_session) = if server_side {
        if let Some(ref sv) = pending_session {
            let _ = validate_session_for_conn(ctx_snap.context_id, true, false, sv)?;
        }
        (TlsConnState::ServerAccepting(Box::default()), None)
    } else {
        let seed = match pending_session {
            Some(ref sv) => Some(validate_session_for_conn(
                ctx_snap.context_id,
                false,
                false,
                sv,
            )?),
            None => None,
        };
        let store = Arc::new(ConnSessionStore::new(ctx_snap.context_id, seed.as_deref()));
        let conn =
            ctx_snap.build_client_connection(interp, hostname.as_deref(), Arc::clone(&store))?;
        (TlsConnState::Client { conn, store }, seed)
    };
    with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
        st.tls = Some(new_tls);
        st.seed_session = seed_session;
        st.pending_session = None;
        st.verify_mode = ctx_snap.verify_mode;
        Ok(())
    })
}

fn ssl_socket_do_handshake_impl(interp: &mut Interpreter, self_val: &Value) -> Result<()> {
    let handle = get_sock_handle(interp, self_val)?;
    if super::_socket::is_closed_handle(&handle) {
        return Err(PyError::named(
            "ValueError",
            "operation on closed SSLSocket",
        ));
    }
    ssl_socket_ensure_conn(interp, self_val)?;

    let (already_done, first_start, server_side, ctx_val, acceptor_opt) =
        with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
            if st.handshake_done {
                return Ok((true, false, st.server_side, st.context.clone(), None));
            }
            let first = !st.handshake_started;
            st.handshake_started = true;
            let acc = if matches!(st.tls, Some(TlsConnState::ServerAccepting(_))) {
                match st.tls.replace(TlsConnState::Failed) {
                    Some(TlsConnState::ServerAccepting(a)) => Some(a),
                    _ => None,
                }
            } else {
                None
            };
            Ok((false, first, st.server_side, st.context.clone(), acc))
        })?;
    if already_done {
        return Ok(());
    }
    if first_start {
        record_handshake_start(&ctx_val, server_side);
    }

    if let Some(mut acceptor) = acceptor_opt {
        let accepted = match ssl_engine::sock_accept(interp, &mut acceptor, &handle) {
            Ok(a) => a,
            Err(acc_err) => {
                if !acc_err.fatal {
                    let _ =
                        with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
                            st.tls = Some(TlsConnState::ServerAccepting(acceptor));
                            Ok(())
                        });
                }
                return Err(acc_err.error);
            }
        };
        let sni = accepted.client_hello().server_name().map(str::to_owned);
        let client_ciphers = accepted.client_hello().cipher_suites().to_vec();
        if let Err(alert_desc) = run_sni_callback(interp, self_val, &ctx_val, sni.as_deref()) {
            ssl_engine::sock_send_raw(&handle, &ssl_engine::fatal_alert_record(alert_desc));
            return Err(ssl_engine::raise_ssl_error(
                interp,
                "SSLError",
                SSL_ERROR_SSL,
                "CALLBACK_FAILED",
                "callback failed",
            ));
        }
        let active_ctx = with_native_state::<SslSocketState, _>(self_val, "SSLSocket", |st| {
            Ok(st.context.clone())
        })?;
        let ctx_snap =
            with_native_state::<SslContextState, _>(&active_ctx, "SSLContext", |c| Ok(c.clone()))?;
        if !ctx_snap.has_server_credentials() {
            ssl_engine::sock_send_raw(&handle, &ssl_engine::fatal_alert_record(40));
            return Err(ssl_engine::no_shared_cipher_error(interp));
        }
        let server_cfg = ctx_snap.build_server_config(interp)?;
        let conn = match ssl_engine::finish_server_accept(interp, accepted, server_cfg) {
            Ok(c) => c,
            Err((py_err, alert_bytes)) => {
                ssl_engine::sock_send_raw(&handle, &alert_bytes);
                return Err(py_err);
            }
        };
        with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
            st.tls = Some(TlsConnState::ServerActive {
                conn,
                client_ciphers,
            });
            st.verify_mode = ctx_snap.verify_mode;
            Ok(())
        })?;
    }

    let (active_ctx, reused) =
        with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
            let Some(conn) = st.tls.as_mut().and_then(TlsConnState::conn_mut) else {
                return Err(PyError::named("ValueError", "SSLSocket is not connected"));
            };
            ssl_engine::sock_do_handshake(interp, conn, &handle)?;
            let reused = ssl_engine::session_reused(conn);
            st.handshake_done = true;
            st.connected = true;
            let ctx_id = with_native_state::<SslContextState, _>(&st.context, "SSLContext", |c| {
                Ok(c.context_id)
            })
            .unwrap_or(0);
            if st.fallback_session.is_none() {
                let id = if st.server_side {
                    ssl_engine::random_session_id()?
                } else {
                    Vec::new()
                };
                st.fallback_session = Some(Arc::new(SessionSlot::without_ticket(ctx_id, id)));
            }
            Ok((st.context.clone(), reused))
        })?;
    record_handshake_complete(&active_ctx, server_side, reused);
    Ok(())
}

fn ssl_socket_read_impl(
    interp: &mut Interpreter,
    self_val: &Value,
    len_i64: i64,
    buffer: Option<&Value>,
) -> Result<Value> {
    if len_i64 < 0 {
        return Err(PyError::named("ValueError", "size should not be negative"));
    }
    let handle = get_sock_handle(interp, self_val)?;
    if super::_socket::is_closed_handle(&handle) {
        return Err(PyError::named(
            "ValueError",
            "Read on closed or unwrapped SSL socket.",
        ));
    }
    let need_hs =
        with_native_state::<SslSocketState, _>(self_val, "SSLSocket", |st| Ok(!st.handshake_done))?;
    if need_hs {
        ssl_socket_do_handshake_impl(interp, self_val)?;
    }

    let max_len = if let Some(buf_v) = buffer {
        let (_, _, cap) = super::_socket::extract_writable_buffer_pub(buf_v)?;
        if len_i64 == 0 {
            cap
        } else {
            let req = len_i64 as usize;
            if req > cap {
                return Err(PyError::named(
                    "ValueError",
                    "nbytes is greater than the length of the buffer",
                ));
            }
            req
        }
    } else {
        (len_i64 as usize).min(16 * 1024 * 1024)
    };

    let data = with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
        let suppress = st.suppress_ragged_eofs;
        let Some(conn) = st.tls.as_mut().and_then(TlsConnState::conn_mut) else {
            return Err(PyError::named(
                "ValueError",
                "Read on closed or unwrapped SSL socket.",
            ));
        };
        ssl_engine::sock_tls_read(interp, conn, &handle, max_len, suppress)
    })?;

    if let Some(buf_v) = buffer {
        write_into_py_buffer(buf_v, &data)
    } else {
        Ok(Value::bytes(data))
    }
}

fn ssl_socket_write_impl(interp: &mut Interpreter, self_val: &Value, data: &[u8]) -> Result<usize> {
    let handle = get_sock_handle(interp, self_val)?;
    if super::_socket::is_closed_handle(&handle) {
        return Err(PyError::named(
            "ValueError",
            "Write on closed or unwrapped SSL socket.",
        ));
    }
    let need_hs =
        with_native_state::<SslSocketState, _>(self_val, "SSLSocket", |st| Ok(!st.handshake_done))?;
    if need_hs {
        ssl_socket_do_handshake_impl(interp, self_val)?;
    }
    with_native_state_mut::<SslSocketState, _>(self_val, "SSLSocket", |st| {
        let Some(conn) = st.tls.as_mut().and_then(TlsConnState::conn_mut) else {
            return Err(PyError::named(
                "ValueError",
                "Write on closed or unwrapped SSL socket.",
            ));
        };
        ssl_engine::sock_tls_write(interp, conn, &handle, data)
    })
}

fn get_default_verify_paths_impl(interp: &mut Interpreter) -> Result<Value> {
    let cafile_env = "SSL_CERT_FILE";
    let capath_env = "SSL_CERT_DIR";

    let env_cafile = std::env::var(cafile_env).ok().filter(|s| !s.is_empty());
    let env_capath = std::env::var(capath_env).ok().filter(|s| !s.is_empty());

    let default_cafile = if cfg!(windows) {
        "C:\\Program Files\\Common Files\\SSL/cert.pem"
    } else {
        "/etc/ssl/cert.pem"
    };
    let default_capath = if cfg!(windows) {
        "C:\\Program Files\\Common Files\\SSL/certs"
    } else {
        "/etc/ssl/certs"
    };

    let cafile_candidate = env_cafile.as_deref().unwrap_or(default_cafile);
    let capath_candidate = env_capath.as_deref().unwrap_or(default_capath);

    let cafile_val = if Path::new(cafile_candidate).is_file() {
        Value::string(cafile_candidate)
    } else {
        Value::none()
    };
    let capath_val = if Path::new(capath_candidate).is_dir() {
        Value::string(capath_candidate)
    } else {
        Value::none()
    };

    let dvp_cls = ssl_mod_attr(interp, "DefaultVerifyPaths")?;
    call_pos(
        interp,
        dvp_cls,
        &[
            cafile_val,
            capath_val,
            Value::string(cafile_env),
            Value::string(default_cafile),
            Value::string(capath_env),
            Value::string(default_capath),
        ],
    )
}

// ── Native post-load initialization ──────────────────────────────────────────

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let mod_val = Value::py_module(Rc::clone(module));

    // Install genuine Python IntEnum / IntFlag subclasses and global constants.
    AlertDescription::install_with_globals(interp, &mod_val)?;
    SSLErrorNumber::install_with_globals(interp, &mod_val)?;
    VerifyMode::install_with_globals(interp, &mod_val)?;
    TLSVersion::install(interp, &mod_val)?;
    _SSLMethod::install_with_globals(interp, &mod_val)?;
    Options::install_with_globals(interp, &mod_val)?;
    VerifyFlags::install_with_globals(interp, &mod_val)?;

    // Re-export socket constants that CPython's `ssl` imports from `socket` (#4054).
    let sock_mod = interp.load_module("socket")?;
    for name in ["SOCK_STREAM", "SOL_SOCKET", "SO_TYPE"] {
        if let Ok(val) = interp.get_attr(&sock_mod, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }

    // Alias `CertificateError` to `SSLCertVerificationError` (CPython 3.12 parity).
    let cve_opt = module
        .borrow()
        .attrs
        .get("SSLCertVerificationError")
        .cloned();
    if let Some(cve) = cve_opt {
        module
            .borrow_mut()
            .insert_attr("CertificateError".to_string(), cve);
    }

    // Mark `SSLSession` as non-subclassable (`_ssl.SSLSession`), matching CPython 3.12.
    let sess_cls_opt = module.borrow().attrs.get("SSLSession").cloned();
    if let Some(sess_cls) = sess_cls_opt
        && let ValueKind::PyClass(sess_rc) = sess_cls.kind()
    {
        let mut borrowed = sess_rc.borrow_mut();
        borrowed.non_subclassable_name = Some("_ssl.SSLSession");
        borrowed.error_name = Some("_ssl.SSLSession");
    }

    // Build `DefaultVerifyPaths` as a genuine `collections.namedtuple` (CPython 3.12).
    let collections_mod = interp.load_module("collections")?;
    let namedtuple_fn = interp.get_attr(&collections_mod, "namedtuple")?;
    let dvp_cls = interp.call_function_expanded(
        namedtuple_fn.clone(),
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string("DefaultVerifyPaths"),
            },
            ExpandedCallArg {
                name: None,
                value: Value::string(
                    "cafile capath openssl_cafile_env openssl_cafile openssl_capath_env openssl_capath",
                ),
            },
            ExpandedCallArg {
                name: Some("module".to_string()),
                value: Value::string("ssl"),
            },
        ],
    )?;
    module
        .borrow_mut()
        .insert_attr("DefaultVerifyPaths".to_string(), dvp_cls);

    // Wire `_ASN1Object` to inherit from `namedtuple("_ASN1Object", "nid shortname longname oid")`,
    // then build `class Purpose(_ASN1Object, Enum)` via `enum.EnumType`.
    let asn1_base = interp.call_function_expanded(
        namedtuple_fn,
        &[
            ExpandedCallArg {
                name: None,
                value: Value::string("_ASN1Object"),
            },
            ExpandedCallArg {
                name: None,
                value: Value::string("nid shortname longname oid"),
            },
            ExpandedCallArg {
                name: Some("module".to_string()),
                value: Value::string("ssl"),
            },
        ],
    )?;
    let asn1_cls = module
        .borrow()
        .attrs
        .get("_ASN1Object")
        .cloned()
        .ok_or_else(|| PyError::runtime("ssl._ASN1Object missing".to_string()))?;
    if let (ValueKind::PyClass(asn1_rc), ValueKind::PyClass(base_rc)) =
        (asn1_cls.kind(), asn1_base.kind())
    {
        crate::builtin_modules::macros::link_class_bases(asn1_rc, vec![Rc::clone(base_rc)]);
    }

    let enum_mod = interp.load_module("enum")?;
    let enum_cls = interp.get_attr(&enum_mod, "Enum")?;
    let enum_meta = interp.get_attr(&enum_mod, "EnumType")?;
    let purpose_bases = Value::tuple(vec![asn1_cls, enum_cls]);
    let prepare_fn = interp.get_attr(&enum_meta, "__prepare__")?;
    let ns = call_pos(
        interp,
        prepare_fn,
        &[Value::string("Purpose"), purpose_bases.clone()],
    )?;
    let setitem = interp.get_attr(&ns, "__setitem__")?;
    call_pos(
        interp,
        setitem.clone(),
        &[Value::string("__module__"), Value::string("ssl")],
    )?;
    if let Some(doc) = crate::stdlib_doc::lookup_class("ssl", "Purpose", "Purpose") {
        call_pos(
            interp,
            setitem.clone(),
            &[Value::string("__doc__"), Value::string(doc)],
        )?;
    }
    call_pos(
        interp,
        setitem.clone(),
        &[
            Value::string("SERVER_AUTH"),
            Value::string(PURPOSE_SERVER_AUTH_OID),
        ],
    )?;
    call_pos(
        interp,
        setitem,
        &[
            Value::string("CLIENT_AUTH"),
            Value::string(PURPOSE_CLIENT_AUTH_OID),
        ],
    )?;
    let purpose_cls = call_pos(
        interp,
        enum_meta,
        &[Value::string("Purpose"), purpose_bases, ns],
    )?;
    module
        .borrow_mut()
        .insert_attr("Purpose".to_string(), purpose_cls);

    // Wire `SSLSocket` to inherit from `socket.socket` and re-export `_GLOBAL_DEFAULT_TIMEOUT`.
    let ssl_sock_opt = module.borrow().attrs.get("SSLSocket").cloned();
    if let Ok(sock_mod) = interp.load_module("socket") {
        if let Ok(default_timeout) = interp.get_attr(&sock_mod, "_GLOBAL_DEFAULT_TIMEOUT") {
            module
                .borrow_mut()
                .insert_attr("_GLOBAL_DEFAULT_TIMEOUT".to_string(), default_timeout);
        }
        if let Ok(sock_cls) = interp.get_attr(&sock_mod, "socket")
            && let Some(ssl_sock_cls) = ssl_sock_opt
            && let (ValueKind::PyClass(ss_rc), ValueKind::PyClass(base_rc)) =
                (ssl_sock_cls.kind(), sock_cls.kind())
        {
            crate::builtin_modules::macros::link_class_bases(ss_rc, vec![Rc::clone(base_rc)]);
        }
    }

    // Mirror `_create_default_https_context = create_default_context`,
    // `_create_stdlib_context = _create_unverified_context`, and
    // `SSLSocket` / `SSLObject` class attributes on `SSLContext`.
    let create_default_fn = module.borrow().attrs.get("create_default_context").cloned();
    let create_unverified_fn = module
        .borrow()
        .attrs
        .get("_create_unverified_context")
        .cloned();
    let ssl_sock_cls = module.borrow().attrs.get("SSLSocket").cloned();
    let ssl_obj_cls = module.borrow().attrs.get("SSLObject").cloned();
    let ssl_ctx_cls = module.borrow().attrs.get("SSLContext").cloned();
    if let Some(f) = create_default_fn {
        module
            .borrow_mut()
            .insert_attr("_create_default_https_context".to_string(), f);
    }
    if let Some(f) = create_unverified_fn {
        module
            .borrow_mut()
            .insert_attr("_create_stdlib_context".to_string(), f);
    }
    if let Some(ctx_v) = ssl_ctx_cls
        && let ValueKind::PyClass(ctx_rc) = ctx_v.kind()
    {
        if let Some(ss) = ssl_sock_cls {
            ctx_rc
                .borrow_mut()
                .attrs
                .insert("sslsocket_class".to_string(), ss);
        }
        if let Some(so) = ssl_obj_cls {
            ctx_rc
                .borrow_mut()
                .attrs
                .insert("sslobject_class".to_string(), so);
        }
    }

    Ok(())
}

// ── Native module definition ─────────────────────────────────────────────────

pyrust_module! {
    constants {
        "HAS_SNI" => Value::bool_(true),
        "HAS_ALPN" => Value::bool_(true),
        "HAS_ECDH" => Value::bool_(true),
        "HAS_NPN" => Value::bool_(false),
        "HAS_SSLv2" => Value::bool_(false),
        "HAS_SSLv3" => Value::bool_(false),
        "HAS_TLSv1" => Value::bool_(false),
        "HAS_TLSv1_1" => Value::bool_(false),
        "HAS_TLSv1_2" => Value::bool_(true),
        "HAS_TLSv1_3" => Value::bool_(true),
        "HAS_NEVER_CHECK_COMMON_NAME" => Value::bool_(true),
        "HAS_PHA" => Value::bool_(false),
        "HAS_PSK" => Value::bool_(false),

        "OPENSSL_VERSION" => Value::string(OPENSSL_VERSION_STR),
        "OPENSSL_VERSION_INFO" => Value::tuple(vec![
            Value::int(3),
            Value::int(0),
            Value::int(0),
            Value::int(0),
            Value::int(0),
        ]),
        "OPENSSL_VERSION_NUMBER" => Value::int(OPENSSL_VERSION_NUMBER_VAL),

        "CHANNEL_BINDING_TYPES" => Value::list(vec![Value::string("tls-unique")]),

        "PEM_HEADER" => Value::string("-----BEGIN CERTIFICATE-----"),
        "PEM_FOOTER" => Value::string("-----END CERTIFICATE-----"),
    }

    // ── Exception hierarchy ──────────────────────────────────────────────────

    /// An error raised by the SSL layer.
    exception SSLError(OSError);
    /// The SSL connection has been closed cleanly.
    exception SSLZeroReturnError(SSLError);
    /// Non-blocking socket needs more data to complete operation.
    exception SSLWantReadError(SSLError);
    /// Non-blocking socket needs write readiness to complete operation.
    exception SSLWantWriteError(SSLError);
    /// System error encountered during SSL operation.
    exception SSLSyscallError(SSLError);
    /// Unexpected EOF in violation of the TLS protocol.
    exception SSLEOFError(SSLError);
    /// Certificate verification failed.
    exception SSLCertVerificationError(SSLError, ValueError);

    // ── _ASN1Object ──────────────────────────────────────────────────────────

    class _ASN1Object {
        constants {
            "__slots__" => Value::tuple(Vec::new()),
        }

        fn __new__(#[positional_only] cls: PyValue, oid: PyStr<'_>) -> Result<Value> {
            let (nid, shortname, longname, oid_str) = lookup_asn1_txt(&oid.0, false)?;
            make_asn1_tuple(_interp, cls.0, nid, shortname, longname, oid_str)
        }

        #[classmethod]
        fn fromnid(#[positional_only] cls: PyValue, nid: PyIndex) -> Result<Value> {
            let nid_val = nid.expect_i64(FN_NAME, "nid")?;
            let (nid_out, shortname, longname, oid_str) = lookup_asn1_nid(nid_val)?;
            make_asn1_tuple(_interp, cls.0, nid_out, shortname, longname, oid_str)
        }

        #[classmethod]
        fn fromname(#[positional_only] cls: PyValue, name: PyStr<'_>) -> Result<Value> {
            let (nid, shortname, longname, oid_str) = lookup_asn1_txt(&name.0, true)?;
            make_asn1_tuple(_interp, cls.0, nid, shortname, longname, oid_str)
        }
    }

    // ── SSLSession ───────────────────────────────────────────────────────────

    #[native_state(SslSessionState)]
    class SSLSession {
        constants {
            "__module__" => Value::string("_ssl"),
            "__hash__" => Value::none(),
        }

        fn __new__(args) -> Result<Value> {
            let _ = (_interp, args);
            Err(PyError::named(
                "TypeError",
                "cannot create '_ssl.SSLSession' instances",
            ))
        }

        fn __eq__(
            #[state] st: &SslSessionState,
            other: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            if !has_native_state::<SslSessionState>(other.0) {
                return Ok(Value::not_implemented());
            }
            let eq = with_native_state::<SslSessionState, _>(other.0, "SSLSession", |o| {
                Ok(Arc::ptr_eq(&st.slot, &o.slot)
                    || (!st.slot.id.is_empty() && st.slot.id == o.slot.id))
            })?;
            Ok(Value::bool_(eq))
        }

        fn __ne__(
            #[state] st: &SslSessionState,
            other: PyValueRef<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            if !has_native_state::<SslSessionState>(other.0) {
                return Ok(Value::not_implemented());
            }
            let eq = with_native_state::<SslSessionState, _>(other.0, "SSLSession", |o| {
                Ok(Arc::ptr_eq(&st.slot, &o.slot)
                    || (!st.slot.id.is_empty() && st.slot.id == o.slot.id))
            })?;
            Ok(Value::bool_(!eq))
        }

        #[getter]
        fn id(#[state] st: &SslSessionState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bytes(st.slot.id.clone()))
        }

        #[getter]
        fn time(#[state] st: &SslSessionState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(st.slot.time))
        }

        #[getter]
        fn timeout(#[state] st: &SslSessionState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(st.slot.timeout))
        }

        #[getter]
        fn ticket_lifetime_hint(#[state] st: &SslSessionState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(st.slot.ticket_lifetime_hint))
        }

        #[getter]
        fn has_ticket(#[state] st: &SslSessionState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.slot.has_ticket))
        }
    }

    // ── MemoryBIO ────────────────────────────────────────────────────────────

    #[native_state(MemoryBioState)]
    class MemoryBIO {
        fn __init__(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            set_state(
                self_val.0,
                MemoryBioState {
                    inner: Rc::new(RefCell::new(MemoryBioInner::new())),
                },
            )?;
            Ok(Value::none())
        }

        fn read(
            #[state] st: &MemoryBioState,
            #[default((-1_i64).into())] n: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let count = n.expect_i64(FN_NAME, "n")?;
            let limit = if count < 0 { None } else { Some(count as usize) };
            let bytes = st.inner.borrow_mut().read_bytes(limit);
            Ok(Value::bytes(bytes))
        }

        fn write(
            #[state] st: &MemoryBioState,
            b: PyBytesLike<'_>,
        ) -> Result<Value> {
            let mut inner = st.inner.borrow_mut();
            if inner.eof_written {
                drop(inner);
                return Err(ssl_engine::raise_ssl_error_msg(
                    _interp,
                    "cannot write() after write_eof()",
                ));
            }
            let n = inner.write_bytes(b.as_bytes());
            Ok(Value::int(n as i64))
        }

        fn write_eof(#[state] st: &MemoryBioState) -> Result<Value> {
            let _ = _interp;
            st.inner.borrow_mut().eof_written = true;
            Ok(Value::none())
        }

        #[getter]
        fn pending(#[state] st: &MemoryBioState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(st.inner.borrow().pending() as i64))
        }

        #[getter]
        fn eof(#[state] st: &MemoryBioState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.inner.borrow().is_eof()))
        }
    }

    // ── SSLObject ────────────────────────────────────────────────────────────

    #[native_state(SslObjectState)]
    class SSLObject {
        fn __init__(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "SSLObject does not have a public constructor. Instances are returned by SSLContext.wrap_bio() method.",
            ))
        }

        fn do_handshake(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            ssl_object_do_handshake_impl(_interp, self_val.0)?;
            Ok(Value::none())
        }

        fn read(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(1024_i64.into())] len: PyIndex,
            #[default(OptionalArg::Omitted)] buffer: OptValueRef<'_>,
        ) -> Result<Value> {
            let len_i64 = len.expect_i64(FN_NAME, "len")?;
            if len_i64 < 0 {
                return Err(PyError::named("ValueError", "size should not be negative"));
            }
            let need_hs = with_state(self_val.0, |st| Ok(!st.handshake_done))?;
            if need_hs {
                ssl_object_do_handshake_impl(_interp, self_val.0)?;
            }
            let buf_opt = buffer.as_value().filter(|v| !v.is_none());
            let max_len = if let Some(buf_v) = buf_opt {
                let (_, _, cap) = super::_socket::extract_writable_buffer_pub(buf_v)?;
                if len_i64 == 0 {
                    cap
                } else {
                    let req = len_i64 as usize;
                    if req > cap {
                        return Err(PyError::named(
                            "ValueError",
                            "nbytes is greater than the length of the buffer",
                        ));
                    }
                    req
                }
            } else {
                (len_i64 as usize).min(16 * 1024 * 1024)
            };

            let data = with_state_mut(self_val.0, |st| {
                let incoming = Rc::clone(&st.incoming);
                let outgoing = Rc::clone(&st.outgoing);
                let Some(conn) = st.tls.conn_mut() else {
                    return Err(ssl_engine::raise_ssl_error(
                        _interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "SSL_ERROR",
                        "TLS connection is not active",
                    ));
                };
                ssl_engine::bio_read(_interp, conn, &incoming, &outgoing, max_len)
            })?;
            if let Some(buf_v) = buf_opt {
                write_into_py_buffer(buf_v, &data)
            } else {
                Ok(Value::bytes(data))
            }
        }

        fn write(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let need_hs = with_state(self_val.0, |st| Ok(!st.handshake_done))?;
            if need_hs {
                ssl_object_do_handshake_impl(_interp, self_val.0)?;
            }
            let n = with_state_mut(self_val.0, |st| {
                if st.shutdown_sent {
                    return Err(ssl_engine::raise_zero_return(_interp));
                }
                let outgoing = Rc::clone(&st.outgoing);
                let Some(conn) = st.tls.conn_mut() else {
                    return Err(ssl_engine::raise_ssl_error(
                        _interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "SSL_ERROR",
                        "TLS connection is not active",
                    ));
                };
                ssl_engine::bio_write(_interp, conn, &outgoing, data.as_bytes())
            })?;
            Ok(Value::int(n as i64))
        }

        fn unwrap(#[state_mut] st: &mut SslObjectState) -> Result<Value> {
            let incoming = Rc::clone(&st.incoming);
            let outgoing = Rc::clone(&st.outgoing);
            if let Some(conn) = st.tls.conn_mut() {
                if !st.shutdown_sent {
                    conn.send_close_notify();
                    st.shutdown_sent = true;
                }
                ssl_engine::flush_tls_to_bio(conn, &outgoing);
                // Consume any pending close_notify from incoming if already present.
                if incoming.borrow().pending() > 0 {
                    let _ = ssl_engine::bio_read(_interp, conn, &incoming, &outgoing, 1);
                }
            }
            Ok(Value::none())
        }

        fn pending(#[state] _st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(0))
        }

        fn version(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Ok(Value::none());
            }
            Ok(st
                .tls
                .conn()
                .map(format_version_value)
                .unwrap_or_else(Value::none))
        }

        fn cipher(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Ok(Value::none());
            }
            Ok(st
                .tls
                .conn()
                .map(format_cipher_value)
                .unwrap_or_else(Value::none))
        }

        fn shared_ciphers(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            if !st.server_side || !st.handshake_done {
                return Ok(Value::none());
            }
            let Some(offered) = st.tls.client_ciphers() else {
                return Ok(Value::none());
            };
            format_shared_ciphers(&st.context, offered)
        }

        fn compression(#[state] _st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn selected_alpn_protocol(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Ok(Value::none());
            }
            Ok(st
                .tls
                .conn()
                .map(format_alpn_value)
                .unwrap_or_else(Value::none))
        }

        fn selected_npn_protocol(#[state] _st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn get_channel_binding(
            #[state] st: &SslObjectState,
            #[default("tls-unique".into())] cb_type: PyStr<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            get_channel_binding_impl(Some(&st.tls), st.handshake_done, &cb_type.0)
        }

        fn verify_client_post_handshake(#[state] st: &SslObjectState) -> Result<Value> {
            verify_client_post_handshake_impl(_interp, &st.tls, st.server_side, st.handshake_done)
        }

        fn getpeercert(
            #[state] st: &SslObjectState,
            #[default(false.into())] binary_form: PyBool,
        ) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Err(PyError::named("ValueError", "handshake not done yet"));
            }
            let Some(conn) = st.tls.conn() else {
                return Ok(if binary_form.0 {
                    Value::none()
                } else {
                    Value::dict(PyDict::default())
                });
            };
            format_peercert(conn, st.verify_mode, binary_form.0)
        }

        fn get_unverified_chain(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            let Some(conn) = st.tls.conn() else {
                return Ok(Value::none());
            };
            let certs = ssl_engine::peer_cert_chain_der(conn);
            if certs.is_empty() {
                return Ok(Value::none());
            }
            Ok(Value::list(certs.into_iter().map(Value::bytes).collect()))
        }

        fn get_verified_chain(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            if st.verify_mode == CERT_NONE {
                return Ok(Value::list(Vec::new()));
            }
            let Some(conn) = st.tls.conn() else {
                return Ok(Value::list(Vec::new()));
            };
            let certs = ssl_engine::peer_cert_chain_der(conn);
            Ok(Value::list(certs.into_iter().map(Value::bytes).collect()))
        }

        #[getter]
        fn session(#[state] st: &SslObjectState) -> Result<Value> {
            current_session_value(
                _interp,
                &st.tls,
                st.server_side,
                st.handshake_done,
                st.seed_session.as_ref(),
                st.fallback_session.as_ref(),
            )
        }

        #[setter("session")]
        fn set_session(
            #[positional_only] self_val: PyValueRef<'_>,
            session: PyValue,
        ) -> Result<Value> {
            let (ctx_val, server_side, handshake_done, hostname) =
                with_state(self_val.0, |st| {
                    Ok((
                        st.context.clone(),
                        st.server_side,
                        st.handshake_done,
                        st.server_hostname.clone(),
                    ))
                })?;
            let ctx_snap =
                with_native_state::<SslContextState, _>(&ctx_val, "SSLContext", |c| Ok(c.clone()))?;
            let slot = validate_session_for_conn(
                ctx_snap.context_id,
                server_side,
                handshake_done,
                &session.0,
            )?;
            let store = Arc::new(ConnSessionStore::new(ctx_snap.context_id, Some(&slot)));
            let conn =
                ctx_snap.build_client_connection(_interp, hostname.as_deref(), Arc::clone(&store))?;
            with_state_mut(self_val.0, |st| {
                st.tls = TlsConnState::Client { conn, store };
                st.seed_session = Some(slot);
                Ok(())
            })?;
            Ok(Value::none())
        }

        #[getter]
        fn session_reused(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(
                st.handshake_done && st.tls.conn().is_some_and(ssl_engine::session_reused),
            ))
        }

        #[getter]
        fn server_hostname(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(match &st.server_hostname {
                Some(h) => Value::string(h),
                None => Value::none(),
            })
        }

        #[getter]
        fn server_side(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.server_side))
        }

        #[getter]
        fn context(#[state] st: &SslObjectState) -> Result<Value> {
            let _ = _interp;
            Ok(st.context.clone())
        }

        #[setter("context")]
        fn set_context(#[state_mut] st: &mut SslObjectState, ctx: PyValue) -> Result<Value> {
            let _ = _interp;
            let verify_mode =
                with_native_state::<SslContextState, _>(&ctx.0, "SSLContext", |c| {
                    Ok(c.verify_mode)
                })
                .map_err(|_| {
                    PyError::named("TypeError", "context must be an SSLContext instance")
                })?;
            st.context = ctx.0;
            st.verify_mode = verify_mode;
            Ok(Value::none())
        }
    }

    // ── SSLSocket ────────────────────────────────────────────────────────────

    #[native_state(SslSocketState)]
    class SSLSocket {
        fn __init__(#[positional_only] _self: PyValueRef<'_>) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "SSLSocket does not have a public constructor. Instances are returned by SSLContext.wrap_socket() method.",
            ))
        }

        fn connect(#[positional_only] self_val: PyValueRef<'_>, addr: PyValue) -> Result<Value> {
            let handle = get_sock_handle(_interp, self_val.0)?;
            super::_socket::handle_connect_raw(_interp, &handle, &addr.0)?;
            let do_hs = with_native_state_mut::<SslSocketState, _>(self_val.0, "SSLSocket", |st| {
                st.connected = true;
                Ok(st.do_handshake_on_connect)
            })?;
            ssl_socket_ensure_conn(_interp, self_val.0)?;
            if do_hs {
                ssl_socket_do_handshake_impl(_interp, self_val.0)?;
            }
            Ok(Value::none())
        }

        fn connect_ex(#[positional_only] self_val: PyValueRef<'_>, addr: PyValue) -> Result<Value> {
            let handle = get_sock_handle(_interp, self_val.0)?;
            let rc = super::_socket::handle_connect_ex_raw(_interp, &handle, &addr.0)?;
            if rc == 0 {
                let do_hs =
                    with_native_state_mut::<SslSocketState, _>(self_val.0, "SSLSocket", |st| {
                        st.connected = true;
                        Ok(st.do_handshake_on_connect)
                    })?;
                ssl_socket_ensure_conn(_interp, self_val.0)?;
                if do_hs {
                    ssl_socket_do_handshake_impl(_interp, self_val.0)?;
                }
            }
            Ok(Value::int(rc))
        }

        fn accept(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let handle = get_sock_handle(_interp, self_val.0)?;
            let sock_mod = _interp.load_module("socket")?;
            let get_dt = _interp.get_attr(&sock_mod, "getdefaulttimeout")?;
            let default_timeout = call_pos(_interp, get_dt, &[])?;
            let (new_handle, peer_addr) =
                super::_socket::handle_accept_raw(_interp, &handle, &default_timeout)?;

            let family = _interp.get_attr(self_val.0, "_family")?;
            let sock_type = _interp.get_attr(self_val.0, "_type")?;
            let proto = _interp.get_attr(self_val.0, "_proto")?;

            let (ctx_val, do_hs, suppress) =
                with_native_state::<SslSocketState, _>(self_val.0, "SSLSocket", |st| {
                    Ok((
                        st.context.clone(),
                        st.do_handshake_on_connect,
                        st.suppress_ragged_eofs,
                    ))
                })?;
            let ctx_snap =
                with_native_state::<SslContextState, _>(&ctx_val, "SSLContext", |c| Ok(c.clone()))?;

            let peer_ssl = instantiate_ssl_socket(
                _interp,
                SslSocketInit {
                    context_val: ctx_val,
                    ctx_snapshot: &ctx_snap,
                    handle: new_handle,
                    family,
                    sock_type,
                    proto,
                    server_side: true,
                    server_hostname: None,
                    do_handshake_on_connect: do_hs,
                    suppress_ragged_eofs: suppress,
                    connected: true,
                    session_val: None,
                },
            )?;
            Ok(Value::tuple(vec![peer_ssl, peer_addr]))
        }

        fn do_handshake(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(false.into())] _block: PyBool,
        ) -> Result<Value> {
            ssl_socket_do_handshake_impl(_interp, self_val.0)?;
            Ok(Value::none())
        }

        fn read(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(1024_i64.into())] len: PyIndex,
            #[default(OptionalArg::Omitted)] buffer: OptValueRef<'_>,
        ) -> Result<Value> {
            let len_i64 = len.expect_i64(FN_NAME, "len")?;
            let buf_opt = buffer.as_value().filter(|v| !v.is_none());
            ssl_socket_read_impl(_interp, self_val.0, len_i64, buf_opt)
        }

        fn write(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
        ) -> Result<Value> {
            let n = ssl_socket_write_impl(_interp, self_val.0, data.as_bytes())?;
            Ok(Value::int(n as i64))
        }

        fn recv(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(1024_i64.into())] buflen: PyIndex,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let fl = flags.expect_i64(FN_NAME, "flags")?;
            if fl != 0 {
                return Err(PyError::named(
                    "ValueError",
                    "non-zero flags not allowed in calls to recv() on SSLSocket",
                ));
            }
            let len_i64 = buflen.expect_i64(FN_NAME, "buflen")?;
            ssl_socket_read_impl(_interp, self_val.0, len_i64, None)
        }

        fn recv_into(
            #[positional_only] self_val: PyValueRef<'_>,
            buffer: PyValue,
            #[default(OptionalArg::Omitted)] nbytes: OptValueRef<'_>,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let fl = flags.expect_i64(FN_NAME, "flags")?;
            if fl != 0 {
                return Err(PyError::named(
                    "ValueError",
                    "non-zero flags not allowed in calls to recv_into() on SSLSocket",
                ));
            }
            let req_i64 = match nbytes.as_value() {
                None => 0,
                Some(v) if v.is_none() => 0,
                Some(v) => PyIndex::try_from_value_with_interp(_interp, v, FN_NAME, "nbytes")?
                    .expect_i64(FN_NAME, "nbytes")?,
            };
            ssl_socket_read_impl(_interp, self_val.0, req_i64, Some(&buffer.0))
        }

        fn send(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let fl = flags.expect_i64(FN_NAME, "flags")?;
            if fl != 0 {
                return Err(PyError::named(
                    "ValueError",
                    "non-zero flags not allowed in calls to send() on SSLSocket",
                ));
            }
            let n = ssl_socket_write_impl(_interp, self_val.0, data.as_bytes())?;
            Ok(Value::int(n as i64))
        }

        fn sendall(
            #[positional_only] self_val: PyValueRef<'_>,
            data: PyBytesLike<'_>,
            #[default(0_i64.into())] flags: PyIndex,
        ) -> Result<Value> {
            let fl = flags.expect_i64(FN_NAME, "flags")?;
            if fl != 0 {
                return Err(PyError::named(
                    "ValueError",
                    "non-zero flags not allowed in calls to sendall() on SSLSocket",
                ));
            }
            let bytes = data.as_bytes();
            let mut sent = 0usize;
            while sent < bytes.len() {
                let n = ssl_socket_write_impl(_interp, self_val.0, &bytes[sent..])?;
                if n == 0 {
                    return Err(ssl_engine::raise_ssl_eof(
                        _interp,
                        "EOF occurred in violation of protocol",
                    ));
                }
                sent += n;
            }
            Ok(Value::none())
        }

        fn recvmsg(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: HashMap<String, Value>,
        ) -> Result<Value> {
            let cls = _interp.get_attr(self_val.0, "__class__")?;
            let cls_str = call_pos(_interp, Value::builtin_function("str"), &[cls])?;
            let cls_repr = cls_str.as_str().unwrap_or("<class 'ssl.SSLSocket'>");
            Err(PyError::named(
                "NotImplementedError",
                format!("recvmsg not allowed on instances of {cls_repr}"),
            ))
        }

        fn recvmsg_into(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: HashMap<String, Value>,
        ) -> Result<Value> {
            let cls = _interp.get_attr(self_val.0, "__class__")?;
            let cls_str = call_pos(_interp, Value::builtin_function("str"), &[cls])?;
            let cls_repr = cls_str.as_str().unwrap_or("<class 'ssl.SSLSocket'>");
            Err(PyError::named(
                "NotImplementedError",
                format!("recvmsg_into not allowed on instances of {cls_repr}"),
            ))
        }

        fn sendmsg(
            #[positional_only] self_val: PyValueRef<'_>,
            #[varargs] _args: &[Value],
            #[varkwargs] _kwargs: HashMap<String, Value>,
        ) -> Result<Value> {
            let cls = _interp.get_attr(self_val.0, "__class__")?;
            let cls_str = call_pos(_interp, Value::builtin_function("str"), &[cls])?;
            let cls_repr = cls_str.as_str().unwrap_or("<class 'ssl.SSLSocket'>");
            Err(PyError::named(
                "NotImplementedError",
                format!("sendmsg not allowed on instances of {cls_repr}"),
            ))
        }

        fn unwrap(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let handle = get_sock_handle(_interp, self_val.0)?;
            with_native_state_mut::<SslSocketState, _>(self_val.0, "SSLSocket", |st| {
                if let Some(conn) = st.tls.as_mut().and_then(TlsConnState::conn_mut) {
                    conn.send_close_notify();
                    let _ = ssl_engine::sock_flush_tls(_interp, conn, &handle);
                    let _ = ssl_engine::sock_tls_shutdown_read(_interp, conn, &handle);
                }
                st.tls = None;
                st.handshake_done = false;
                Ok(())
            })?;

            let detached = super::_socket::detach_socket_handle(&handle)?;
            let family = _interp.get_attr(self_val.0, "_family")?;
            let sock_type = _interp.get_attr(self_val.0, "_type")?;
            let proto = _interp.get_attr(self_val.0, "_proto")?;
            let _ = _interp.assign_attr(self_val.0.clone(), "_closed", Value::bool_(true));

            super::_socket::wrap_handle_as_socket(_interp, detached, family, sock_type, proto)
        }

        fn shutdown(#[positional_only] self_val: PyValueRef<'_>, how: PyIndex) -> Result<Value> {
            let how_i64 = how.expect_i64(FN_NAME, "how")?;
            let handle = get_sock_handle(_interp, self_val.0)?;
            with_native_state_mut::<SslSocketState, _>(self_val.0, "SSLSocket", |st| {
                if let Some(conn) = st.tls.as_mut().and_then(TlsConnState::conn_mut) {
                    conn.send_close_notify();
                    let _ = ssl_engine::sock_flush_tls(_interp, conn, &handle);
                }
                Ok(())
            })?;
            super::_socket::handle_shutdown_raw(&handle, how_i64)?;
            Ok(Value::none())
        }

        fn _real_close(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let handle = get_sock_handle(_interp, self_val.0)?;
            let _ = with_native_state_mut::<SslSocketState, _>(self_val.0, "SSLSocket", |st| {
                if let Some(conn) = st.tls.as_mut().and_then(TlsConnState::conn_mut)
                    && st.handshake_done
                    && !super::_socket::is_closed_handle(&handle)
                {
                    conn.send_close_notify();
                    let _ = ssl_engine::sock_flush_tls(_interp, conn, &handle);
                }
                st.tls = None;
                st.handshake_done = false;
                Ok(())
            });
            let _ = super::_socket::handle_close_raw(&handle);
            Ok(Value::none())
        }

        fn pending(#[state] _st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(0))
        }

        fn version(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Ok(Value::none());
            }
            Ok(st
                .tls
                .as_ref()
                .and_then(TlsConnState::conn)
                .map(format_version_value)
                .unwrap_or_else(Value::none))
        }

        fn cipher(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Ok(Value::none());
            }
            Ok(st
                .tls
                .as_ref()
                .and_then(TlsConnState::conn)
                .map(format_cipher_value)
                .unwrap_or_else(Value::none))
        }

        fn shared_ciphers(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            if !st.server_side || !st.handshake_done {
                return Ok(Value::none());
            }
            let Some(offered) = st.tls.as_ref().and_then(TlsConnState::client_ciphers) else {
                return Ok(Value::none());
            };
            format_shared_ciphers(&st.context, offered)
        }

        fn compression(#[state] _st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn selected_alpn_protocol(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Ok(Value::none());
            }
            Ok(st
                .tls
                .as_ref()
                .and_then(TlsConnState::conn)
                .map(format_alpn_value)
                .unwrap_or_else(Value::none))
        }

        fn selected_npn_protocol(#[state] _st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::none())
        }

        fn get_channel_binding(
            #[state] st: &SslSocketState,
            #[default("tls-unique".into())] cb_type: PyStr<'_>,
        ) -> Result<Value> {
            let _ = _interp;
            get_channel_binding_impl(st.tls.as_ref(), st.handshake_done, &cb_type.0)
        }

        fn verify_client_post_handshake(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            let has_tls = with_state(self_val.0, |st| Ok(st.tls.is_some()))?;
            if !has_tls {
                let s = call_pos(
                    _interp,
                    Value::builtin_function("str"),
                    std::slice::from_ref(self_val.0),
                )?;
                let repr_s = s.as_str().unwrap_or("<ssl.SSLSocket>");
                return Err(PyError::named(
                    "ValueError",
                    format!("No SSL wrapper around {repr_s}"),
                ));
            }
            with_state(self_val.0, |st| {
                let Some(ref tls) = st.tls else {
                    return Err(PyError::named(
                        "ValueError",
                        "No SSL wrapper around SSLSocket",
                    ));
                };
                verify_client_post_handshake_impl(_interp, tls, st.server_side, st.handshake_done)
            })
        }

        fn getpeercert(
            #[state] st: &SslSocketState,
            #[default(false.into())] binary_form: PyBool,
        ) -> Result<Value> {
            let _ = _interp;
            if !st.handshake_done {
                return Err(PyError::named("ValueError", "handshake not done yet"));
            }
            let Some(conn) = st.tls.as_ref().and_then(TlsConnState::conn) else {
                return Ok(if binary_form.0 {
                    Value::none()
                } else {
                    Value::dict(PyDict::default())
                });
            };
            format_peercert(conn, st.verify_mode, binary_form.0)
        }

        fn get_unverified_chain(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            let Some(conn) = st.tls.as_ref().and_then(TlsConnState::conn) else {
                return Ok(Value::none());
            };
            let certs = ssl_engine::peer_cert_chain_der(conn);
            if certs.is_empty() {
                return Ok(Value::none());
            }
            Ok(Value::list(certs.into_iter().map(Value::bytes).collect()))
        }

        fn get_verified_chain(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            if st.verify_mode == CERT_NONE {
                return Ok(Value::list(Vec::new()));
            }
            let Some(conn) = st.tls.as_ref().and_then(TlsConnState::conn) else {
                return Ok(Value::list(Vec::new()));
            };
            let certs = ssl_engine::peer_cert_chain_der(conn);
            Ok(Value::list(certs.into_iter().map(Value::bytes).collect()))
        }

        #[getter]
        fn session(#[state] st: &SslSocketState) -> Result<Value> {
            let Some(ref tls) = st.tls else {
                return Ok(Value::none());
            };
            current_session_value(
                _interp,
                tls,
                st.server_side,
                st.handshake_done,
                st.seed_session.as_ref(),
                st.fallback_session.as_ref(),
            )
        }

        #[setter("session")]
        fn set_session(
            #[positional_only] self_val: PyValueRef<'_>,
            session: PyValue,
        ) -> Result<Value> {
            let (has_tls, ctx_val, server_side, handshake_done, hostname) =
                with_state(self_val.0, |st| {
                    Ok((
                        st.tls.is_some(),
                        st.context.clone(),
                        st.server_side,
                        st.handshake_done,
                        st.server_hostname.clone(),
                    ))
                })?;
            if !has_tls {
                with_state_mut(self_val.0, |st| {
                    st.pending_session = if session.0.is_none() {
                        None
                    } else {
                        Some(session.0)
                    };
                    Ok(())
                })?;
                return Ok(Value::none());
            }
            let ctx_snap =
                with_native_state::<SslContextState, _>(&ctx_val, "SSLContext", |c| Ok(c.clone()))?;
            let slot = validate_session_for_conn(
                ctx_snap.context_id,
                server_side,
                handshake_done,
                &session.0,
            )?;
            let store = Arc::new(ConnSessionStore::new(ctx_snap.context_id, Some(&slot)));
            let conn =
                ctx_snap.build_client_connection(_interp, hostname.as_deref(), Arc::clone(&store))?;
            with_state_mut(self_val.0, |st| {
                st.tls = Some(TlsConnState::Client { conn, store });
                st.seed_session = Some(slot);
                st.pending_session = None;
                Ok(())
            })?;
            Ok(Value::none())
        }

        #[getter]
        fn session_reused(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            let Some(ref tls) = st.tls else {
                return Ok(Value::none());
            };
            Ok(Value::bool_(
                st.handshake_done && tls.conn().is_some_and(ssl_engine::session_reused),
            ))
        }

        #[getter]
        fn server_hostname(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            Ok(match &st.server_hostname {
                Some(h) => Value::string(h),
                None => Value::none(),
            })
        }

        #[getter]
        fn server_side(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.server_side))
        }

        #[getter]
        fn context(#[state] st: &SslSocketState) -> Result<Value> {
            let _ = _interp;
            Ok(st.context.clone())
        }

        #[setter("context")]
        fn set_context(#[state_mut] st: &mut SslSocketState, ctx: PyValue) -> Result<Value> {
            let _ = _interp;
            let verify_mode =
                with_native_state::<SslContextState, _>(&ctx.0, "SSLContext", |c| {
                    Ok(c.verify_mode)
                })
                .map_err(|_| {
                    PyError::named("TypeError", "context must be an SSLContext instance")
                })?;
            st.context = ctx.0;
            st.verify_mode = verify_mode;
            Ok(Value::none())
        }
    }

    // ── SSLContext ───────────────────────────────────────────────────────────

    #[native_state(SslContextState)]
    class SSLContext {
        fn __init__(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(PROTOCOL_TLS_CLIENT.into())] protocol: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let proto_val = protocol.expect_i64(FN_NAME, "protocol")?;
            let state = SslContextState::new(proto_val)?;
            set_state(self_val.0, state)?;
            Ok(Value::none())
        }

        #[getter]
        fn protocol(#[state] st: &SslContextState) -> Result<Value> {
            enum_wrap(_interp, "_SSLMethod", st.protocol)
        }

        #[getter]
        fn verify_mode(#[state] st: &SslContextState) -> Result<Value> {
            enum_wrap(_interp, "VerifyMode", st.verify_mode)
        }

        #[setter("verify_mode")]
        fn set_verify_mode(
            #[state_mut] st: &mut SslContextState,
            val: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let v = val.expect_i64(FN_NAME, "verify_mode")?;
            if !matches!(v, CERT_NONE | CERT_OPTIONAL | CERT_REQUIRED) {
                return Err(PyError::named(
                    "ValueError",
                    "invalid value for verify_mode",
                ));
            }
            if v == CERT_NONE && st.check_hostname {
                return Err(PyError::named(
                    "ValueError",
                    "Cannot set verify_mode to CERT_NONE when check_hostname is enabled.",
                ));
            }
            st.verify_mode = v;
            Ok(Value::none())
        }

        #[getter]
        fn check_hostname(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.check_hostname))
        }

        #[setter("check_hostname")]
        fn set_check_hostname(
            #[state_mut] st: &mut SslContextState,
            val: PyBool,
        ) -> Result<Value> {
            let _ = _interp;
            if val.0 && st.verify_mode == CERT_NONE {
                st.verify_mode = CERT_REQUIRED;
            }
            st.check_hostname = val.0;
            Ok(Value::none())
        }

        #[getter]
        fn post_handshake_auth(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.post_handshake_auth))
        }

        #[setter("post_handshake_auth")]
        fn set_post_handshake_auth(
            #[state_mut] st: &mut SslContextState,
            val: PyBool,
        ) -> Result<Value> {
            let _ = _interp;
            st.post_handshake_auth = val.0;
            Ok(Value::none())
        }

        #[getter]
        fn minimum_version(#[state] st: &SslContextState) -> Result<Value> {
            enum_wrap(_interp, "TLSVersion", st.minimum_version)
        }

        #[setter("minimum_version")]
        fn set_minimum_version(
            #[state_mut] st: &mut SslContextState,
            val: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let v = val.expect_i64(FN_NAME, "minimum_version")?;
            if !matches!(
                v,
                TLS_VERSION_MINIMUM_SUPPORTED
                    | TLS_VERSION_SSLV3
                    | TLS_VERSION_TLSV1
                    | TLS_VERSION_TLSV1_1
                    | TLS_VERSION_TLSV1_2
                    | TLS_VERSION_TLSV1_3
                    | TLS_VERSION_MAXIMUM_SUPPORTED
            ) {
                return Err(PyError::named(
                    "ValueError",
                    format!("Unsupported protocol version {v}"),
                ));
            }
            st.minimum_version = v;
            Ok(Value::none())
        }

        #[getter]
        fn maximum_version(#[state] st: &SslContextState) -> Result<Value> {
            enum_wrap(_interp, "TLSVersion", st.maximum_version)
        }

        #[setter("maximum_version")]
        fn set_maximum_version(
            #[state_mut] st: &mut SslContextState,
            val: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let v = val.expect_i64(FN_NAME, "maximum_version")?;
            if !matches!(
                v,
                TLS_VERSION_MINIMUM_SUPPORTED
                    | TLS_VERSION_SSLV3
                    | TLS_VERSION_TLSV1
                    | TLS_VERSION_TLSV1_1
                    | TLS_VERSION_TLSV1_2
                    | TLS_VERSION_TLSV1_3
                    | TLS_VERSION_MAXIMUM_SUPPORTED
            ) {
                return Err(PyError::named(
                    "ValueError",
                    format!("Unsupported protocol version {v}"),
                ));
            }
            st.maximum_version = v;
            Ok(Value::none())
        }

        #[getter]
        fn options(#[state] st: &SslContextState) -> Result<Value> {
            enum_wrap(_interp, "Options", st.options)
        }

        #[setter("options")]
        fn set_options(
            #[state_mut] st: &mut SslContextState,
            val: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            st.options = val.expect_i64(FN_NAME, "options")?;
            Ok(Value::none())
        }

        #[getter]
        fn verify_flags(#[state] st: &SslContextState) -> Result<Value> {
            enum_wrap(_interp, "VerifyFlags", st.verify_flags)
        }

        #[setter("verify_flags")]
        fn set_verify_flags(
            #[state_mut] st: &mut SslContextState,
            val: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            st.verify_flags = val.expect_i64(FN_NAME, "verify_flags")?;
            Ok(Value::none())
        }

        #[getter]
        fn security_level(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(st.security_level))
        }

        #[getter]
        fn num_tickets(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::int(st.num_tickets))
        }

        #[setter("num_tickets")]
        fn set_num_tickets(
            #[state_mut] st: &mut SslContextState,
            val: PyIndex,
        ) -> Result<Value> {
            let _ = _interp;
            let v = val.expect_i64(FN_NAME, "num_tickets")?;
            if v < 0 {
                return Err(PyError::named("ValueError", "value must be non-negative"));
            }
            if st.protocol != PROTOCOL_TLS_SERVER {
                return Err(PyError::named(
                    "ValueError",
                    "SSLContext is not a server context.",
                ));
            }
            st.num_tickets = v;
            Ok(Value::none())
        }

        #[getter]
        fn hostname_checks_common_name(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(Value::bool_(st.hostname_checks_common_name))
        }

        #[setter("hostname_checks_common_name")]
        fn set_hostname_checks_common_name(
            #[state_mut] st: &mut SslContextState,
            val: PyValueRef<'_>,
        ) -> Result<Value> {
            st.hostname_checks_common_name = _interp.truthy_value(val.0)?;
            Ok(Value::none())
        }

        #[getter]
        fn keylog_filename(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(st.keylog_filename.clone().unwrap_or_else(Value::none))
        }

        #[setter("keylog_filename")]
        fn set_keylog_filename(
            #[state_mut] st: &mut SslContextState,
            val: PyValue,
        ) -> Result<Value> {
            if val.0.is_none() {
                st.keylog_filename = None;
                st.keylog = None;
                return Ok(Value::none());
            }
            let (path, display_name, stored) =
                extract_crt_fopen_path(_interp, &val.0, FN_NAME, "keylog_filename")?;
            let sink = KeyLogSink::open(&path)
                .map_err(|e| ssl_engine::crt_io_error(&e, &display_name))?;
            st.keylog_filename = Some(stored);
            st.keylog = Some(Arc::new(sink));
            Ok(Value::none())
        }

        #[getter]
        fn sni_callback(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            Ok(st.sni_callback.clone().unwrap_or_else(Value::none))
        }

        #[setter("sni_callback")]
        fn set_sni_callback(
            #[positional_only] self_val: PyValueRef<'_>,
            val: PyValue,
        ) -> Result<Value> {
            let proto = with_state(self_val.0, |st| Ok(st.protocol))?;
            if proto == PROTOCOL_TLS_CLIENT {
                return Err(PyError::named(
                    "ValueError",
                    "sni_callback cannot be set on TLS_CLIENT context",
                ));
            }
            if val.0.is_none() {
                with_state_mut(self_val.0, |st| {
                    st.sni_callback = None;
                    Ok(())
                })?;
                return Ok(Value::none());
            }
            if !is_py_callable(_interp, &val.0)? {
                return Err(PyError::named("TypeError", "not a callable object"));
            }
            with_state_mut(self_val.0, |st| {
                st.sni_callback = Some(val.0);
                Ok(())
            })?;
            Ok(Value::none())
        }

        fn set_servername_callback(
            #[positional_only] self_val: PyValueRef<'_>,
            server_name_callback: PyValue,
        ) -> Result<Value> {
            if server_name_callback.0.is_none() {
                _interp.assign_attr(self_val.0.clone(), "sni_callback", Value::none())?;
            } else {
                if !is_py_callable(_interp, &server_name_callback.0)? {
                    return Err(PyError::named("TypeError", "not a callable object"));
                }
                _interp.assign_attr(
                    self_val.0.clone(),
                    "sni_callback",
                    server_name_callback.0,
                )?;
            }
            Ok(Value::none())
        }

        fn load_cert_chain(
            #[state_mut] st: &mut SslContextState,
            certfile: PyPath,
            #[default(None)] keyfile: Option<PyPath>,
            #[default(OptionalArg::Omitted)] _password: OptValueRef<'_>,
        ) -> Result<Value> {
            let (certs, key) = ssl_engine::load_cert_chain_files(
                _interp,
                certfile.as_path(),
                keyfile.as_ref().map(PyPath::as_path),
            )?;
            st.cert_chain = certs;
            st.set_private_key(key);
            Ok(Value::none())
        }

        fn load_verify_locations(
            #[state_mut] st: &mut SslContextState,
            #[default(None)] cafile: Option<PyPath>,
            #[default(None)] capath: Option<PyPath>,
            #[default(OptionalArg::Omitted)] cadata: OptValueRef<'_>,
        ) -> Result<Value> {
            let cadata_val = cadata.as_value().filter(|v| !v.is_none());
            if cafile.is_none() && capath.is_none() && cadata_val.is_none() {
                return Err(PyError::named(
                    "TypeError",
                    "cafile, capath and cadata cannot be all omitted",
                ));
            }
            if let Some(cf) = cafile {
                let certs = ssl_engine::load_ca_certs_from_file(cf.as_path())?;
                if certs.is_empty() {
                    return Err(ssl_engine::raise_ssl_error(
                        _interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "NO_CERTIFICATE_OR_CRL_FOUND",
                        "no certificates found in cafile",
                    ));
                }
                st.ca_certs.extend(certs);
            }
            if let Some(cp) = capath {
                let certs = ssl_engine::load_ca_certs_from_dir(cp.as_path())?;
                st.ca_certs.extend(certs);
            }
            if let Some(cd) = cadata_val {
                if let Some(pem_str) = cd.as_str() {
                    if !pem_str.is_ascii() {
                        return Err(PyError::named(
                            "TypeError",
                            "cadata should be an ASCII string or a bytes-like object",
                        ));
                    }
                    let certs = ssl_engine::parse_pem_certs(pem_str.as_bytes())?;
                    if certs.is_empty() {
                        return Err(ssl_engine::raise_ssl_error(
                            _interp,
                            "SSLError",
                            SSL_ERROR_SSL,
                            "NO_CERTIFICATE_OR_CRL_FOUND",
                            "no certificates found in cadata",
                        ));
                    }
                    st.ca_certs.extend(certs);
                } else {
                    let bytes_like =
                        PyBytesLike::try_from_value_with_interp(_interp, cd, FN_NAME, "cadata")?;
                    let raw = bytes_like.as_bytes();
                    if raw.is_empty() {
                        return Err(PyError::named("ValueError", "Empty certificate data"));
                    }
                    if raw.starts_with(b"-----BEGIN") {
                        let certs = ssl_engine::parse_pem_certs(raw)?;
                        st.ca_certs.extend(certs);
                    } else {
                        // Single or concatenated DER certificates.
                        st.ca_certs
                            .push(rustls::pki_types::CertificateDer::from(raw.to_vec()));
                    }
                }
            }
            Ok(Value::none())
        }

        fn load_default_certs(
            #[state_mut] st: &mut SslContextState,
            #[default(OptionalArg::Omitted)] purpose: OptValueRef<'_>,
        ) -> Result<Value> {
            if let Some(p) = purpose.as_value() {
                let _ = check_purpose_arg(_interp, p)?;
            }
            st.load_default_certs();
            Ok(Value::none())
        }

        fn set_default_verify_paths(#[state_mut] st: &mut SslContextState) -> Result<Value> {
            let _ = _interp;
            st.load_default_certs();
            Ok(Value::none())
        }

        fn set_alpn_protocols(
            #[state_mut] st: &mut SslContextState,
            alpn_protocols: PyValue,
        ) -> Result<Value> {
            let items = _interp.collect_iterable(&alpn_protocols.0)?;
            let mut protos = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(PyError::named(
                        "TypeError",
                        "alpn_protocols elements must be str",
                    ));
                };
                if !s.is_ascii() || s.is_empty() || s.len() > 255 {
                    return Err(PyError::named(
                        "ValueError",
                        "ALPN protocol must be non-empty ASCII string of length <= 255",
                    ));
                }
                protos.push(s.as_bytes().to_vec());
            }
            st.alpn_protocols = protos;
            Ok(Value::none())
        }

        fn set_npn_protocols(
            #[positional_only] self_val: PyValueRef<'_>,
            npn_protocols: PyValue,
        ) -> Result<Value> {
            if let Ok(warnings_mod) = _interp.load_module("warnings")
                && let Ok(warn_fn) = _interp.get_attr(&warnings_mod, "warn")
            {
                let dep_warn = _interp
                    .load_module("builtins")
                    .and_then(|b| _interp.get_attr(&b, "DeprecationWarning"))
                    .unwrap_or_else(|_| Value::none());
                let _ = _interp.call_function_expanded(
                    warn_fn,
                    &[
                        ExpandedCallArg {
                            name: None,
                            value: Value::string("ssl NPN is deprecated, use ALPN instead"),
                        },
                        ExpandedCallArg {
                            name: None,
                            value: dep_warn,
                        },
                        ExpandedCallArg {
                            name: Some("stacklevel".to_string()),
                            value: Value::int(2),
                        },
                    ],
                );
            }
            let items = _interp.collect_iterable(&npn_protocols.0)?;
            let mut protos: Vec<u8> = Vec::new();
            for item in items {
                let encoded = call_pos(
                    _interp,
                    Value::builtin_function("bytes"),
                    &[item, Value::string("ascii")],
                )?;
                let bl =
                    PyBytesLike::try_from_value_with_interp(_interp, &encoded, FN_NAME, "protocol")?;
                let raw = bl.as_bytes();
                if raw.is_empty() || raw.len() > 255 {
                    return Err(ssl_engine::raise_ssl_error(
                        _interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "",
                        "NPN protocols must be 1 to 255 in length",
                    ));
                }
                protos.push(raw.len() as u8);
                protos.extend_from_slice(raw);
            }
            let setter = _interp.get_attr(self_val.0, "_set_npn_protocols")?;
            call_pos(_interp, setter, &[Value::bytes(protos)])?;
            Ok(Value::none())
        }

        fn set_ciphers(
            #[state_mut] st: &mut SslContextState,
            cipherlist: PyStr<'_>,
        ) -> Result<Value> {
            if !st.apply_cipher_string(&cipherlist.0) {
                return Err(ssl_engine::raise_ssl_error(
                    _interp,
                    "SSLError",
                    SSL_ERROR_SSL,
                    "NO_CIPHER_MATCH",
                    "No cipher can be selected.",
                ));
            }
            Ok(Value::none())
        }

        fn get_ciphers(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            let ciphers = st.enabled_ciphers();
            let mut out = Vec::with_capacity(ciphers.len());
            for c in ciphers {
                let mut d = PyDict::default();
                d.insert(PyKey::str_from("id"), Value::int(c.id));
                d.insert(PyKey::str_from("name"), Value::string(c.name));
                d.insert(PyKey::str_from("protocol"), Value::string(c.protocol));
                d.insert(
                    PyKey::str_from("description"),
                    Value::string(c.description()),
                );
                d.insert(PyKey::str_from("strength_bits"), Value::int(c.bits));
                d.insert(PyKey::str_from("alg_bits"), Value::int(c.bits));
                d.insert(PyKey::str_from("aead"), Value::bool_(true));
                d.insert(PyKey::str_from("symmetric"), Value::string(c.symmetric));
                d.insert(PyKey::str_from("digest"), Value::none());
                d.insert(PyKey::str_from("kea"), Value::string(c.kea));
                d.insert(PyKey::str_from("auth"), Value::string(c.auth));
                out.push(Value::dict(d));
            }
            Ok(Value::list(out))
        }

        fn set_ecdh_curve(
            #[state_mut] st: &mut SslContextState,
            name: PyPath,
        ) -> Result<Value> {
            let _ = _interp;
            let name_str = name.as_path().to_string_lossy();
            match ssl_engine::ecdh_curve_group(name_str.as_bytes()) {
                Some(group_opt) => {
                    st.ecdh_group = group_opt;
                    Ok(Value::none())
                }
                None => Err(PyError::named(
                    "ValueError",
                    format!("unknown elliptic curve name '{name_str}'"),
                )),
            }
        }

        fn load_dh_params(#[state] _st: &SslContextState, path: PyValue) -> Result<Value> {
            let (path_buf, display, _) =
                extract_crt_fopen_path(_interp, &path.0, FN_NAME, "path")?;
            let data =
                std::fs::read(&path_buf).map_err(|e| ssl_engine::crt_io_error(&e, &display))?;
            match ssl_engine::validate_dh_params_pem(&data) {
                Ok(()) => Ok(Value::none()),
                Err(DhParamsError::NoStartLine) => Err(ssl_engine::raise_ssl_error_in_library(
                    _interp,
                    108,
                    Some("PEM"),
                    Some("NO_START_LINE"),
                    "no start line",
                )),
                Err(DhParamsError::BadEndLine) => Err(ssl_engine::raise_ssl_error_in_library(
                    _interp,
                    102,
                    Some("PEM"),
                    Some("BAD_END_LINE"),
                    "bad end line",
                )),
                Err(DhParamsError::BadBase64) => Err(ssl_engine::raise_ssl_error_in_library(
                    _interp,
                    100,
                    Some("PEM"),
                    Some("BAD_BASE64_DECODE"),
                    "bad base64 decode",
                )),
                Err(DhParamsError::Asn1) => Err(ssl_engine::raise_ssl_error_in_library(
                    _interp,
                    524301,
                    Some("PEM"),
                    None,
                    "ASN1 lib",
                )),
                Err(DhParamsError::Empty) => Err(ssl_engine::raise_ssl_error_in_library(
                    _interp,
                    0,
                    None,
                    None,
                    "unknown error",
                )),
            }
        }

        fn session_stats(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            let mut d = PyDict::default();
            for (k, v) in st.session_stats_items() {
                d.insert(PyKey::str_from(k), Value::int(v));
            }
            Ok(Value::dict(d))
        }

        fn get_ca_certs(
            #[state] st: &SslContextState,
            #[default(false.into())] binary_form: PyBool,
        ) -> Result<Value> {
            let _ = _interp;
            let mut out = Vec::with_capacity(st.ca_certs.len());
            for cert in &st.ca_certs {
                if binary_form.0 {
                    out.push(Value::bytes(cert.as_ref().to_vec()));
                } else if let Ok(dict) = ssl_engine::parse_cert_der_to_py_dict(cert.as_ref()) {
                    out.push(dict);
                }
            }
            Ok(Value::list(out))
        }

        fn cert_store_stats(#[state] st: &SslContextState) -> Result<Value> {
            let _ = _interp;
            let mut x509 = st.ca_certs.len();
            let mut x509_ca = st
                .ca_certs
                .iter()
                .filter(|c| ssl_engine::is_ca_cert_der(c.as_ref()))
                .count();
            if st.use_webpki_roots && x509 == 0 {
                let n = webpki_roots::TLS_SERVER_ROOTS.len();
                x509 = n;
                x509_ca = n;
            }
            let mut d = PyDict::default();
            d.insert(PyKey::str_from("x509"), Value::int(x509 as i64));
            d.insert(PyKey::str_from("crl"), Value::int(0));
            d.insert(PyKey::str_from("x509_ca"), Value::int(x509_ca as i64));
            Ok(Value::dict(d))
        }

        fn wrap_bio(
            #[positional_only] self_val: PyValueRef<'_>,
            incoming: PyValue,
            outgoing: PyValue,
            #[default(false.into())] server_side: PyBool,
            #[default(OptionalArg::Omitted)] server_hostname: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] session: OptValueRef<'_>,
        ) -> Result<Value> {
            if !has_native_state::<MemoryBioState>(&incoming.0) {
                return Err(PyError::named(
                    "TypeError",
                    "incoming must be a MemoryBIO instance",
                ));
            }
            if !has_native_state::<MemoryBioState>(&outgoing.0) {
                return Err(PyError::named(
                    "TypeError",
                    "outgoing must be a MemoryBIO instance",
                ));
            }
            let hostname = parse_optional_hostname(server_hostname)?;
            if server_side.0 && hostname.is_some() {
                return Err(PyError::named(
                    "ValueError",
                    "server_hostname can only be specified in client mode",
                ));
            }
            let inc_rc =
                with_native_state::<MemoryBioState, _>(&incoming.0, "MemoryBIO", |b| {
                    Ok(Rc::clone(&b.inner))
                })?;
            let out_rc =
                with_native_state::<MemoryBioState, _>(&outgoing.0, "MemoryBIO", |b| {
                    Ok(Rc::clone(&b.inner))
                })?;

            let ctx_snap = with_state(self_val.0, |c| Ok(c.clone()))?;
            let session_opt = session.as_value().filter(|v| !v.is_none());
            let (tls, seed_session) = if server_side.0 {
                if let Some(sv) = session_opt {
                    let _ = validate_session_for_conn(ctx_snap.context_id, true, false, sv)?;
                }
                (TlsConnState::ServerAccepting(Box::default()), None)
            } else {
                let seed = match session_opt {
                    Some(sv) => Some(validate_session_for_conn(
                        ctx_snap.context_id,
                        false,
                        false,
                        sv,
                    )?),
                    None => None,
                };
                let store = Arc::new(ConnSessionStore::new(
                    ctx_snap.context_id,
                    seed.as_deref(),
                ));
                let conn = ctx_snap.build_client_connection(
                    _interp,
                    hostname.as_deref(),
                    Arc::clone(&store),
                )?;
                (TlsConnState::Client { conn, store }, seed)
            };

            let cls_val = ssl_mod_attr(_interp, "SSLObject")?;
            let ValueKind::PyClass(cls_rc) = cls_val.kind() else {
                return Err(PyError::runtime("ssl.SSLObject is not a class".to_string()));
            };
            let inst = Value::py_instance(Rc::new(RefCell::new(PyInstance {
                class: Rc::clone(cls_rc),
                attrs: InstanceAttrs::new(),
            })));
            set_native_state(
                &inst,
                SslObjectState {
                    tls,
                    incoming: inc_rc,
                    outgoing: out_rc,
                    context: self_val.0.clone(),
                    server_side: server_side.0,
                    server_hostname: hostname,
                    verify_mode: ctx_snap.verify_mode,
                    handshake_started: false,
                    handshake_done: false,
                    shutdown_sent: false,
                    seed_session,
                    fallback_session: None,
                },
            )?;
            Ok(inst)
        }

        fn wrap_socket(
            #[positional_only] self_val: PyValueRef<'_>,
            sock: PyValue,
            #[default(false.into())] server_side: PyBool,
            #[default(true.into())] do_handshake_on_connect: PyBool,
            #[default(true.into())] suppress_ragged_eofs: PyBool,
            #[default(OptionalArg::Omitted)] server_hostname: OptValueRef<'_>,
            #[default(OptionalArg::Omitted)] session: OptValueRef<'_>,
        ) -> Result<Value> {
            let hostname = parse_optional_hostname(server_hostname)?;
            if server_side.0 && hostname.is_some() {
                return Err(PyError::named(
                    "ValueError",
                    "server_hostname can only be specified in client mode",
                ));
            }

            let raw_handle = get_sock_handle(_interp, &sock.0)?;
            let connected = super::_socket::is_tcp_connected(&raw_handle)?;
            let family = _interp.get_attr(&sock.0, "_family")?;
            let sock_type = _interp.get_attr(&sock.0, "_type")?;
            let proto = _interp.get_attr(&sock.0, "_proto")?;

            // Validate hostname and session requirements before detaching the socket.
            let ctx_snap = with_state(self_val.0, |c| Ok(c.clone()))?;
            if !server_side.0 && ctx_snap.check_hostname && hostname.is_none() {
                return Err(PyError::named(
                    "ValueError",
                    "check_hostname requires server_hostname",
                ));
            }
            let session_val = session.as_value().filter(|v| !v.is_none()).cloned();
            if let Some(ref sv) = session_val
                && (connected || server_side.0)
            {
                let _ = validate_session_for_conn(ctx_snap.context_id, server_side.0, false, sv)?;
            }

            let owned_handle = super::_socket::detach_socket_handle(&raw_handle)?;
            let _ = _interp.assign_attr(sock.0.clone(), "_closed", Value::bool_(true));

            instantiate_ssl_socket(
                _interp,
                SslSocketInit {
                    context_val: self_val.0.clone(),
                    ctx_snapshot: &ctx_snap,
                    handle: owned_handle,
                    family,
                    sock_type,
                    proto,
                    server_side: server_side.0,
                    server_hostname: hostname,
                    do_handshake_on_connect: do_handshake_on_connect.0,
                    suppress_ragged_eofs: suppress_ragged_eofs.0,
                    connected,
                    session_val,
                },
            )
        }
    }

    // ── Module-level helper functions ────────────────────────────────────────

    fn create_default_context(
        #[default(OptionalArg::Omitted)] purpose: OptValueRef<'_>,
        #[keyword_only]
        #[default(None)]
        cafile: Option<PyPath>,
        #[keyword_only]
        #[default(None)]
        capath: Option<PyPath>,
        #[keyword_only]
        #[default(OptionalArg::Omitted)]
        cadata: OptValueRef<'_>,
    ) -> Result<Value> {
        let purpose_val = match purpose.as_value() {
            Some(v) => v.clone(),
            None => {
                let p_cls = ssl_mod_attr(_interp, "Purpose")?;
                _interp.get_attr(&p_cls, "SERVER_AUTH")?
            }
        };
        let purpose_nid = check_purpose_arg(_interp, &purpose_val)?;
        let protocol = if purpose_nid == PURPOSE_SERVER_AUTH_NID {
            PROTOCOL_TLS_CLIENT
        } else {
            PROTOCOL_TLS_SERVER
        };

        let ctx_cls = ssl_mod_attr(_interp, "SSLContext")?;
        let ctx = call_pos(_interp, ctx_cls, &[Value::int(protocol)])?;

        let has_ca = cafile.is_some()
            || capath.is_some()
            || cadata.as_value().is_some_and(|v| !v.is_none());
        if has_ca {
            let load_fn = _interp.get_attr(&ctx, "load_verify_locations")?;
            let cafile_val = cafile
                .map(|p| Value::string(p.as_path().to_string_lossy()))
                .unwrap_or_else(Value::none);
            let capath_val = capath
                .map(|p| Value::string(p.as_path().to_string_lossy()))
                .unwrap_or_else(Value::none);
            let cadata_val = cadata.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(_interp, load_fn, &[cafile_val, capath_val, cadata_val])?;
        } else if purpose_nid == PURPOSE_SERVER_AUTH_NID {
            let load_def = _interp.get_attr(&ctx, "load_default_certs")?;
            call_pos(_interp, load_def, &[purpose_val])?;
        }
        let ignore_env = _interp
            .load_module("sys")
            .and_then(|s| _interp.get_attr(&s, "flags"))
            .and_then(|f| _interp.get_attr(&f, "ignore_environment"))
            .and_then(|v| _interp.truthy_value(&v))
            .unwrap_or(false);
        if !ignore_env
            && let Ok(os_mod) = _interp.load_module("os")
            && let Ok(environ) = _interp.get_attr(&os_mod, "environ")
            && let Ok(get_fn) = _interp.get_attr(&environ, "get")
            && let Ok(kl_val) = call_pos(_interp, get_fn, &[Value::string("SSLKEYLOGFILE")])
            && _interp.truthy_value(&kl_val).unwrap_or(false)
        {
            _interp.assign_attr(ctx.clone(), "keylog_filename", kl_val)?;
        }
        Ok(ctx)
    }

    fn _create_unverified_context(
        #[default(OptionalArg::Omitted)] protocol: OptValueRef<'_>,
        #[keyword_only]
        #[default(CERT_NONE.into())]
        cert_reqs: PyIndex,
        #[keyword_only]
        #[default(false.into())]
        check_hostname: PyBool,
        #[keyword_only]
        #[default(OptionalArg::Omitted)]
        _purpose: OptValueRef<'_>,
        #[keyword_only]
        #[default(None)]
        certfile: Option<PyPath>,
        #[keyword_only]
        #[default(None)]
        keyfile: Option<PyPath>,
        #[keyword_only]
        #[default(None)]
        cafile: Option<PyPath>,
        #[keyword_only]
        #[default(None)]
        capath: Option<PyPath>,
        #[keyword_only]
        #[default(OptionalArg::Omitted)]
        cadata: OptValueRef<'_>,
    ) -> Result<Value> {
        let proto = match protocol.as_value() {
            None => PROTOCOL_TLS_CLIENT,
            Some(v) if v.is_none() => PROTOCOL_TLS_CLIENT,
            Some(v) => PyIndex::try_from_value_with_interp(_interp, v, FN_NAME, "protocol")?
                .expect_i64(FN_NAME, "protocol")?,
        };
        let ctx_cls = ssl_mod_attr(_interp, "SSLContext")?;
        let ctx = call_pos(_interp, ctx_cls, &[Value::int(proto)])?;

        let reqs = cert_reqs.expect_i64(FN_NAME, "cert_reqs")?;
        if !check_hostname.0 {
            _interp.assign_attr(ctx.clone(), "check_hostname", Value::bool_(false))?;
            _interp.assign_attr(ctx.clone(), "verify_mode", Value::int(reqs))?;
        } else {
            _interp.assign_attr(ctx.clone(), "verify_mode", Value::int(reqs))?;
            _interp.assign_attr(ctx.clone(), "check_hostname", Value::bool_(true))?;
        }

        if let Some(cf) = certfile {
            let load_cc = _interp.get_attr(&ctx, "load_cert_chain")?;
            let kf_val = keyfile
                .map(|p| Value::string(p.as_path().to_string_lossy()))
                .unwrap_or_else(Value::none);
            call_pos(
                _interp,
                load_cc,
                &[Value::string(cf.as_path().to_string_lossy()), kf_val],
            )?;
        }
        let has_ca = cafile.is_some()
            || capath.is_some()
            || cadata.as_value().is_some_and(|v| !v.is_none());
        if has_ca {
            let load_vl = _interp.get_attr(&ctx, "load_verify_locations")?;
            let cafile_val = cafile
                .map(|p| Value::string(p.as_path().to_string_lossy()))
                .unwrap_or_else(Value::none);
            let capath_val = capath
                .map(|p| Value::string(p.as_path().to_string_lossy()))
                .unwrap_or_else(Value::none);
            let cadata_val = cadata.as_value().cloned().unwrap_or_else(Value::none);
            call_pos(_interp, load_vl, &[cafile_val, capath_val, cadata_val])?;
        }
        Ok(ctx)
    }

    #[py_name = "DER_cert_to_PEM_cert"]
    fn der_cert_to_pem_cert(der_cert_bytes: PyBytesLike<'_>) -> Result<Value> {
        let _ = _interp;
        Ok(Value::string(ssl_engine::der_cert_to_pem_cert(
            der_cert_bytes.as_bytes(),
        )))
    }

    #[py_name = "PEM_cert_to_DER_cert"]
    fn pem_cert_to_der_cert(pem_cert_string: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        let der = ssl_engine::pem_cert_to_der_cert(&pem_cert_string.0)?;
        Ok(Value::bytes(der))
    }

    fn get_default_verify_paths() -> Result<Value> {
        get_default_verify_paths_impl(_interp)
    }

    fn get_protocol_name(protocol_code: PyValueRef<'_>) -> Result<Value> {
        let code = match protocol_code.0.kind() {
            ValueKind::Int(n) => Some(n),
            ValueKind::Bool(b) => Some(i64::from(b)),
            ValueKind::Float(f) if f.fract() == 0.0 && f.is_finite() => Some(f as i64),
            ValueKind::PyInstance(_) => PyIndex::try_from_value_with_interp(
                _interp,
                protocol_code.0,
                FN_NAME,
                "protocol_code",
            )
            .ok()
            .and_then(|idx| idx.expect_i64(FN_NAME, "protocol_code").ok()),
            _ => None,
        };
        let name = match code {
            Some(PROTOCOL_TLS) => "PROTOCOL_TLS",
            Some(PROTOCOL_TLSV1) => "PROTOCOL_TLSv1",
            Some(PROTOCOL_TLSV1_1) => "PROTOCOL_TLSv1_1",
            Some(PROTOCOL_TLSV1_2) => "PROTOCOL_TLSv1_2",
            Some(PROTOCOL_TLS_CLIENT) => "PROTOCOL_TLS_CLIENT",
            Some(PROTOCOL_TLS_SERVER) => "PROTOCOL_TLS_SERVER",
            _ => "<unknown>",
        };
        Ok(Value::string(name))
    }

    #[py_name = "RAND_bytes"]
    fn rand_bytes(#[positional_only] n: PyIndex) -> Result<Value> {
        let _ = _interp;
        let count = n.expect_i64(FN_NAME, "n")?;
        if count < 0 {
            return Err(PyError::named("ValueError", "num must be positive"));
        }
        let len = usize::try_from(count)
            .map_err(|_| PyError::named("OverflowError", "Python int too large to convert"))?;
        let mut buf = vec![0u8; len];
        if !buf.is_empty() {
            getrandom::getrandom(&mut buf).map_err(|e| {
                PyError::named("OSError", format!("RAND_bytes failed to gather entropy: {e}"))
            })?;
        }
        Ok(Value::bytes(buf))
    }

    #[py_name = "RAND_status"]
    fn rand_status() -> Result<Value> {
        let _ = _interp;
        Ok(Value::bool_(true))
    }

    #[py_name = "RAND_add"]
    fn rand_add(
        #[positional_only] string: PyValueRef<'_>,
        #[positional_only] entropy: PyNumber,
    ) -> Result<Value> {
        // Accept `str` (encoded as UTF-8) or any bytes-like object, matching CPython 3.12.
        if string.0.as_str().is_none() {
            let _bytes = PyBytesLike::try_from_value_with_interp(
                _interp, string.0, FN_NAME, "string",
            )?;
        }
        let _ = entropy.0;
        Ok(Value::none())
    }

    fn cert_time_to_seconds(cert_time: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        let secs = parse_cert_time_to_seconds(&cert_time.0)?;
        Ok(Value::int(secs))
    }

    fn get_server_certificate(
        addr: PyValue,
        #[default(PROTOCOL_TLS_CLIENT.into())] ssl_version: PyIndex,
        #[default(None)] ca_certs: Option<PyPath>,
        #[default(OptionalArg::Omitted)] timeout: OptValueRef<'_>,
    ) -> Result<Value> {
        let items = _interp.collect_iterable(&addr.0)?;
        if items.len() != 2 {
            return Err(PyError::named(
                "ValueError",
                if items.len() < 2 {
                    format!(
                        "not enough values to unpack (expected 2, got {})",
                        items.len()
                    )
                } else {
                    "too many values to unpack (expected 2)".to_string()
                },
            ));
        }
        let host = items[0].clone();
        let proto_val = ssl_version.expect_i64(FN_NAME, "ssl_version")?;
        let cert_reqs = if ca_certs.is_some() {
            CERT_REQUIRED
        } else {
            CERT_NONE
        };

        let create_ctx = ssl_mod_attr(_interp, "_create_stdlib_context")?;
        let cafile_val = ca_certs
            .map(|p| Value::string(p.as_path().to_string_lossy()))
            .unwrap_or_else(Value::none);
        let ctx = _interp.call_function_expanded(
            create_ctx,
            &[
                ExpandedCallArg {
                    name: None,
                    value: Value::int(proto_val),
                },
                ExpandedCallArg {
                    name: Some("cert_reqs".to_string()),
                    value: Value::int(cert_reqs),
                },
                ExpandedCallArg {
                    name: Some("cafile".to_string()),
                    value: cafile_val,
                },
            ],
        )?;

        let sock_mod = _interp.load_module("socket")?;
        let timeout_val = match timeout.as_value() {
            Some(v) => v.clone(),
            None => _interp.get_attr(&sock_mod, "_GLOBAL_DEFAULT_TIMEOUT")?,
        };
        let create_conn = _interp.get_attr(&sock_mod, "create_connection")?;
        let raw_sock = _interp.call_function_expanded(
            create_conn,
            &[
                ExpandedCallArg {
                    name: None,
                    value: addr.0,
                },
                ExpandedCallArg {
                    name: Some("timeout".to_string()),
                    value: timeout_val,
                },
            ],
        )?;

        let wrap_fn = _interp.get_attr(&ctx, "wrap_socket")?;
        let ssl_sock_res = _interp.call_function_expanded(
            wrap_fn,
            &[
                ExpandedCallArg {
                    name: None,
                    value: raw_sock.clone(),
                },
                ExpandedCallArg {
                    name: Some("server_hostname".to_string()),
                    value: host,
                },
            ],
        );
        let ssl_sock = match ssl_sock_res {
            Ok(s) => s,
            Err(e) => {
                if let Ok(close_fn) = _interp.get_attr(&raw_sock, "close") {
                    let _ = call_pos(_interp, close_fn, &[]);
                }
                return Err(e);
            }
        };

        let der_res = (|| -> Result<Value> {
            let getpeercert_fn = _interp.get_attr(&ssl_sock, "getpeercert")?;
            call_pos(_interp, getpeercert_fn, &[Value::bool_(true)])
        })();
        if let Ok(close_fn) = _interp.get_attr(&ssl_sock, "close") {
            let _ = call_pos(_interp, close_fn, &[]);
        }
        if let Ok(close_fn) = _interp.get_attr(&raw_sock, "close") {
            let _ = call_pos(_interp, close_fn, &[]);
        }

        let der_val = der_res?;
        let der_bytes =
            PyBytesLike::try_from_value_with_interp(_interp, &der_val, FN_NAME, "dercert")?;
        Ok(Value::string(ssl_engine::der_cert_to_pem_cert(
            der_bytes.as_bytes(),
        )))
    }

    #[cfg(windows)]
    fn enum_certificates(store_name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        win_cert_store::enum_certificates(&store_name.0)
    }

    #[cfg(windows)]
    fn enum_crls(store_name: PyStr<'_>) -> Result<Value> {
        let _ = _interp;
        win_cert_store::enum_crls(&store_name.0)
    }
}
