// `_ssl` module — 100% native-Rust internal TLS extension backing `ssl`
// (issue #3252). Re-exports core exceptions, types, feature flags, and
// constants with exact object identity to `ssl`.

use std::cell::RefCell;
use std::rc::Rc;

use pyrust_derive::pyrust_module;

use crate::builtin_modules::ssl_engine::{
    PURPOSE_CLIENT_AUTH_NID, PURPOSE_CLIENT_AUTH_OID, PURPOSE_SERVER_AUTH_NID,
    PURPOSE_SERVER_AUTH_OID, SSL_ERROR_EOF, SSL_ERROR_INVALID_ERROR_CODE, SSL_ERROR_SSL,
    SSL_ERROR_SYSCALL, SSL_ERROR_WANT_CONNECT, SSL_ERROR_WANT_READ, SSL_ERROR_WANT_WRITE,
    SSL_ERROR_WANT_X509_LOOKUP, SSL_ERROR_ZERO_RETURN, TLS_VERSION_MAXIMUM_SUPPORTED,
    TLS_VERSION_MINIMUM_SUPPORTED, TLS_VERSION_SSLV3, TLS_VERSION_TLSV1, TLS_VERSION_TLSV1_1,
    TLS_VERSION_TLSV1_2, TLS_VERSION_TLSV1_3,
};
use crate::error::{PyError, Result};
use crate::interpreter::builtin_args::{OptionalArg, PyBool, PyIndex, PyStr, PyValueRef};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyModule, Value, ValueKind};

const SSL_REEXPORTS: &[&str] = &[
    "SSLError",
    "SSLZeroReturnError",
    "SSLWantReadError",
    "SSLWantWriteError",
    "SSLSyscallError",
    "SSLEOFError",
    "SSLCertVerificationError",
    "MemoryBIO",
    "SSLObject",
    "SSLSession",
    "CERT_NONE",
    "CERT_OPTIONAL",
    "CERT_REQUIRED",
    "PROTOCOL_TLS",
    "PROTOCOL_SSLv23",
    "PROTOCOL_TLSv1",
    "PROTOCOL_TLSv1_1",
    "PROTOCOL_TLSv1_2",
    "PROTOCOL_TLS_CLIENT",
    "PROTOCOL_TLS_SERVER",
    "OP_ALL",
    "OP_NO_SSLv2",
    "OP_NO_SSLv3",
    "OP_NO_TLSv1",
    "OP_NO_TLSv1_1",
    "OP_NO_TLSv1_2",
    "OP_NO_TLSv1_3",
    "OP_NO_COMPRESSION",
    "OP_CIPHER_SERVER_PREFERENCE",
    "OP_SINGLE_DH_USE",
    "OP_SINGLE_ECDH_USE",
    "OP_NO_TICKET",
    "OP_NO_RENEGOTIATION",
    "OP_ENABLE_MIDDLEBOX_COMPAT",
    "OP_IGNORE_UNEXPECTED_EOF",
    "OP_LEGACY_SERVER_CONNECT",
    "VERIFY_DEFAULT",
    "VERIFY_CRL_CHECK_LEAF",
    "VERIFY_CRL_CHECK_CHAIN",
    "VERIFY_X509_STRICT",
    "VERIFY_ALLOW_PROXY_CERTS",
    "VERIFY_X509_TRUSTED_FIRST",
    "VERIFY_X509_PARTIAL_CHAIN",
    "HAS_SNI",
    "HAS_ALPN",
    "HAS_ECDH",
    "HAS_NPN",
    "HAS_SSLv2",
    "HAS_SSLv3",
    "HAS_TLSv1",
    "HAS_TLSv1_1",
    "HAS_TLSv1_2",
    "HAS_TLSv1_3",
    "HAS_NEVER_CHECK_COMMON_NAME",
    "HAS_PHA",
    "HAS_PSK",
    "OPENSSL_VERSION",
    "OPENSSL_VERSION_INFO",
    "OPENSSL_VERSION_NUMBER",
    "RAND_bytes",
    "RAND_status",
    "RAND_add",
];

pub(crate) fn post_load_init(
    interp: &mut Interpreter,
    module: &Rc<RefCell<PyModule>>,
) -> Result<()> {
    let ssl_mod = interp.load_module("ssl")?;
    for &name in SSL_REEXPORTS {
        if let Ok(val) = interp.get_attr(&ssl_mod, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }
    #[cfg(windows)]
    for name in ["enum_certificates", "enum_crls"] {
        if let Ok(val) = interp.get_attr(&ssl_mod, name) {
            module.borrow_mut().insert_attr(name.to_string(), val);
        }
    }
    if let Ok(ctx_cls) = interp.get_attr(&ssl_mod, "SSLContext") {
        module
            .borrow_mut()
            .insert_attr("_SSLContext".to_string(), ctx_cls);
    }
    if let Ok(sock_cls) = interp.get_attr(&ssl_mod, "SSLSocket") {
        module
            .borrow_mut()
            .insert_attr("_SSLSocket".to_string(), sock_cls);
    }
    let cert_cls_opt = module.borrow().attrs.get("Certificate").cloned();
    if let Some(cert_cls) = cert_cls_opt
        && let ValueKind::PyClass(cert_rc) = cert_cls.kind()
    {
        let mut borrowed = cert_rc.borrow_mut();
        borrowed.non_subclassable_name = Some("_ssl.Certificate");
        borrowed.error_name = Some("_ssl.Certificate");
    }
    Ok(())
}

pyrust_module! {
    constants {
        "ALERT_DESCRIPTION_CLOSE_NOTIFY" => Value::int(0),
        "ALERT_DESCRIPTION_UNEXPECTED_MESSAGE" => Value::int(10),
        "ALERT_DESCRIPTION_BAD_RECORD_MAC" => Value::int(20),
        "ALERT_DESCRIPTION_RECORD_OVERFLOW" => Value::int(22),
        "ALERT_DESCRIPTION_DECOMPRESSION_FAILURE" => Value::int(30),
        "ALERT_DESCRIPTION_HANDSHAKE_FAILURE" => Value::int(40),
        "ALERT_DESCRIPTION_BAD_CERTIFICATE" => Value::int(42),
        "ALERT_DESCRIPTION_UNSUPPORTED_CERTIFICATE" => Value::int(43),
        "ALERT_DESCRIPTION_CERTIFICATE_REVOKED" => Value::int(44),
        "ALERT_DESCRIPTION_CERTIFICATE_EXPIRED" => Value::int(45),
        "ALERT_DESCRIPTION_CERTIFICATE_UNKNOWN" => Value::int(46),
        "ALERT_DESCRIPTION_ILLEGAL_PARAMETER" => Value::int(47),
        "ALERT_DESCRIPTION_UNKNOWN_CA" => Value::int(48),
        "ALERT_DESCRIPTION_ACCESS_DENIED" => Value::int(49),
        "ALERT_DESCRIPTION_DECODE_ERROR" => Value::int(50),
        "ALERT_DESCRIPTION_DECRYPT_ERROR" => Value::int(51),
        "ALERT_DESCRIPTION_PROTOCOL_VERSION" => Value::int(70),
        "ALERT_DESCRIPTION_INSUFFICIENT_SECURITY" => Value::int(71),
        "ALERT_DESCRIPTION_INTERNAL_ERROR" => Value::int(80),
        "ALERT_DESCRIPTION_USER_CANCELLED" => Value::int(90),
        "ALERT_DESCRIPTION_NO_RENEGOTIATION" => Value::int(100),
        "ALERT_DESCRIPTION_UNSUPPORTED_EXTENSION" => Value::int(110),
        "ALERT_DESCRIPTION_CERTIFICATE_UNOBTAINABLE" => Value::int(111),
        "ALERT_DESCRIPTION_UNRECOGNIZED_NAME" => Value::int(112),
        "ALERT_DESCRIPTION_BAD_CERTIFICATE_STATUS_RESPONSE" => Value::int(113),
        "ALERT_DESCRIPTION_BAD_CERTIFICATE_HASH_VALUE" => Value::int(114),
        "ALERT_DESCRIPTION_UNKNOWN_PSK_IDENTITY" => Value::int(115),

        "SSL_ERROR_SSL" => Value::int(SSL_ERROR_SSL),
        "SSL_ERROR_WANT_READ" => Value::int(SSL_ERROR_WANT_READ),
        "SSL_ERROR_WANT_WRITE" => Value::int(SSL_ERROR_WANT_WRITE),
        "SSL_ERROR_WANT_X509_LOOKUP" => Value::int(SSL_ERROR_WANT_X509_LOOKUP),
        "SSL_ERROR_SYSCALL" => Value::int(SSL_ERROR_SYSCALL),
        "SSL_ERROR_ZERO_RETURN" => Value::int(SSL_ERROR_ZERO_RETURN),
        "SSL_ERROR_WANT_CONNECT" => Value::int(SSL_ERROR_WANT_CONNECT),
        "SSL_ERROR_EOF" => Value::int(SSL_ERROR_EOF),
        "SSL_ERROR_INVALID_ERROR_CODE" => Value::int(SSL_ERROR_INVALID_ERROR_CODE),

        "OP_ENABLE_KTLS" => Value::int(0x0000_0008),
        "HAS_TLS_UNIQUE" => Value::bool_(true),
        "ENCODING_PEM" => Value::int(1),
        "ENCODING_DER" => Value::int(2),
        "PROTO_MINIMUM_SUPPORTED" => Value::int(TLS_VERSION_MINIMUM_SUPPORTED),
        "PROTO_MAXIMUM_SUPPORTED" => Value::int(TLS_VERSION_MAXIMUM_SUPPORTED),
        "PROTO_SSLv3" => Value::int(TLS_VERSION_SSLV3),
        "PROTO_TLSv1" => Value::int(TLS_VERSION_TLSV1),
        "PROTO_TLSv1_1" => Value::int(TLS_VERSION_TLSV1_1),
        "PROTO_TLSv1_2" => Value::int(TLS_VERSION_TLSV1_2),
        "PROTO_TLSv1_3" => Value::int(TLS_VERSION_TLSV1_3),

        "HOSTFLAG_ALWAYS_CHECK_SUBJECT" => Value::int(1),
        "HOSTFLAG_NO_WILDCARDS" => Value::int(2),
        "HOSTFLAG_NO_PARTIAL_WILDCARDS" => Value::int(4),
        "HOSTFLAG_MULTI_LABEL_WILDCARDS" => Value::int(8),
        "HOSTFLAG_SINGLE_LABEL_SUBDOMAINS" => Value::int(16),
        "HOSTFLAG_NEVER_CHECK_SUBJECT" => Value::int(32),
    }

    class Certificate {
        fn __new__(#[positional_only] _cls: PyValueRef<'_>, #[varargs] _args: &[Value]) -> Result<Value> {
            let _ = _interp;
            Err(PyError::named(
                "TypeError",
                "cannot create '_ssl.Certificate' instances",
            ))
        }

        fn public_bytes(
            #[positional_only] self_val: PyValueRef<'_>,
            #[default(OptionalArg::Omitted)] format: OptionalArg<PyIndex>,
        ) -> Result<Value> {
            let fmt = match format {
                OptionalArg::Provided(idx) => idx.expect_i64(FN_NAME, "format")?,
                OptionalArg::Omitted => 1, // ENCODING_PEM
            };
            match fmt {
                1 => {
                    if let Ok(pem) = _interp.get_attr(self_val.0, "_pem") {
                        return Ok(pem);
                    }
                    Ok(Value::string(""))
                }
                2 => {
                    if let Ok(der) = _interp.get_attr(self_val.0, "_der") {
                        return Ok(der);
                    }
                    Ok(Value::bytes(Vec::new()))
                }
                _ => Err(PyError::named("ValueError", "Unsupported format")),
            }
        }

        fn get_info(#[positional_only] self_val: PyValueRef<'_>) -> Result<Value> {
            if let Ok(info) = _interp.get_attr(self_val.0, "_info") {
                return Ok(info);
            }
            Ok(Value::dict(PyDict::default()))
        }
    }

    fn get_default_verify_paths() -> Result<Value> {
        let _ = _interp;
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
        Ok(Value::tuple(vec![
            Value::string("SSL_CERT_FILE"),
            Value::string(default_cafile),
            Value::string("SSL_CERT_DIR"),
            Value::string(default_capath),
        ]))
    }

    fn txt2obj(
        string: PyStr<'_>,
        #[default(false.into())] name: PyBool,
    ) -> Result<Value> {
        let _ = _interp;
        match string.0.as_ref() {
            PURPOSE_SERVER_AUTH_OID => Ok(Value::tuple(vec![
                Value::int(PURPOSE_SERVER_AUTH_NID),
                Value::string("serverAuth"),
                Value::string("TLS Web Server Authentication"),
                Value::string(PURPOSE_SERVER_AUTH_OID),
            ])),
            PURPOSE_CLIENT_AUTH_OID => Ok(Value::tuple(vec![
                Value::int(PURPOSE_CLIENT_AUTH_NID),
                Value::string("clientAuth"),
                Value::string("TLS Web Client Authentication"),
                Value::string(PURPOSE_CLIENT_AUTH_OID),
            ])),
            "serverAuth" | "TLS Web Server Authentication" if name.0 => Ok(Value::tuple(vec![
                Value::int(PURPOSE_SERVER_AUTH_NID),
                Value::string("serverAuth"),
                Value::string("TLS Web Server Authentication"),
                Value::string(PURPOSE_SERVER_AUTH_OID),
            ])),
            "clientAuth" | "TLS Web Client Authentication" if name.0 => Ok(Value::tuple(vec![
                Value::int(PURPOSE_CLIENT_AUTH_NID),
                Value::string("clientAuth"),
                Value::string("TLS Web Client Authentication"),
                Value::string(PURPOSE_CLIENT_AUTH_OID),
            ])),
            other => Err(PyError::named(
                "ValueError",
                format!("unknown object '{other}'"),
            )),
        }
    }

    fn nid2obj(nid: PyIndex) -> Result<Value> {
        let _ = _interp;
        match nid.expect_i64(FN_NAME, "nid")? {
            PURPOSE_SERVER_AUTH_NID => Ok(Value::tuple(vec![
                Value::int(PURPOSE_SERVER_AUTH_NID),
                Value::string("serverAuth"),
                Value::string("TLS Web Server Authentication"),
                Value::string(PURPOSE_SERVER_AUTH_OID),
            ])),
            PURPOSE_CLIENT_AUTH_NID => Ok(Value::tuple(vec![
                Value::int(PURPOSE_CLIENT_AUTH_NID),
                Value::string("clientAuth"),
                Value::string("TLS Web Client Authentication"),
                Value::string(PURPOSE_CLIENT_AUTH_OID),
            ])),
            other => Err(PyError::named(
                "ValueError",
                format!("unknown NID {other}"),
            )),
        }
    }
}
