//! Pure-Rust TLS & X.509 engine backing PyRust's native `ssl` and `_ssl`
//! modules (issue #3252).
//!
//! Built on `rustls` (with the 100% pure-Rust `rustls-rustcrypto` crypto
//! provider — ZERO OpenSSL C dependency, ZERO C/asm crypto), `rustls-pemfile`,
//! `webpki-roots`, `rustls-native-certs`, and `x509-parser`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Cursor, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{
    ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls13ClientSessionValue,
    WebPkiServerVerifier,
};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::{
    Accepted, Acceptor, ProducesTickets, ServerSessionMemoryCache, WebPkiClientVerifier,
};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, Connection, DigitallySignedStruct, KeyLog,
    NamedGroup, PeerIncompatible, ProtocolVersion, RootCertStore, ServerConfig, SignatureScheme,
    SupportedCipherSuite, SupportedProtocolVersion,
};
use x509_parser::extensions::{GeneralName, ParsedExtension};
use x509_parser::prelude::{FromDer, X509Certificate, X509Name};
use x509_parser::time::ASN1Time;

use crate::error::{PyError, Result};
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::{PyDict, PyKey, Value};

// ── SSL / TLS constants matching CPython 3.12 ────────────────────────────────

pub(crate) const CERT_NONE: i64 = 0;
pub(crate) const CERT_OPTIONAL: i64 = 1;
pub(crate) const CERT_REQUIRED: i64 = 2;

pub(crate) const TLS_VERSION_MINIMUM_SUPPORTED: i64 = -2;
pub(crate) const TLS_VERSION_SSLV3: i64 = 0x300;
pub(crate) const TLS_VERSION_TLSV1: i64 = 0x301;
pub(crate) const TLS_VERSION_TLSV1_1: i64 = 0x302;
pub(crate) const TLS_VERSION_TLSV1_2: i64 = 0x303;
pub(crate) const TLS_VERSION_TLSV1_3: i64 = 0x304;
pub(crate) const TLS_VERSION_MAXIMUM_SUPPORTED: i64 = -1;

pub(crate) const PROTOCOL_TLS: i64 = 2;
pub(crate) const PROTOCOL_SSLV23: i64 = 2;
pub(crate) const PROTOCOL_TLSV1: i64 = 3;
pub(crate) const PROTOCOL_TLSV1_1: i64 = 4;
pub(crate) const PROTOCOL_TLSV1_2: i64 = 5;
pub(crate) const PROTOCOL_TLS_CLIENT: i64 = 16;
pub(crate) const PROTOCOL_TLS_SERVER: i64 = 17;

pub(crate) const OP_LEGACY_SERVER_CONNECT: i64 = 0x0000_0004;
pub(crate) const OP_IGNORE_UNEXPECTED_EOF: i64 = 0x0000_0080;
pub(crate) const OP_NO_TICKET: i64 = 0x0000_4000;
pub(crate) const OP_NO_COMPRESSION: i64 = 0x0002_0000;
pub(crate) const OP_SINGLE_ECDH_USE: i64 = 0x0000_0000;
pub(crate) const OP_SINGLE_DH_USE: i64 = 0x0000_0000;
pub(crate) const OP_ENABLE_MIDDLEBOX_COMPAT: i64 = 0x0010_0000;
pub(crate) const OP_CIPHER_SERVER_PREFERENCE: i64 = 0x0040_0000;
pub(crate) const OP_NO_SSLV2: i64 = 0x0000_0000;
pub(crate) const OP_NO_SSLV3: i64 = 0x0200_0000;
pub(crate) const OP_NO_TLSV1: i64 = 0x0400_0000;
pub(crate) const OP_NO_TLSV1_2: i64 = 0x0800_0000;
pub(crate) const OP_NO_TLSV1_1: i64 = 0x1000_0000;
pub(crate) const OP_NO_TLSV1_3: i64 = 0x2000_0000;
pub(crate) const OP_NO_RENEGOTIATION: i64 = 0x4000_0000;
pub(crate) const OP_ALL: i64 = 0x8000_0050;

pub(crate) const VERIFY_DEFAULT: i64 = 0;
pub(crate) const VERIFY_CRL_CHECK_LEAF: i64 = 0x4;
pub(crate) const VERIFY_CRL_CHECK_CHAIN: i64 = 0xC;
pub(crate) const VERIFY_X509_STRICT: i64 = 0x20;
pub(crate) const VERIFY_ALLOW_PROXY_CERTS: i64 = 0x40;
pub(crate) const VERIFY_X509_TRUSTED_FIRST: i64 = 0x8000;
pub(crate) const VERIFY_X509_PARTIAL_CHAIN: i64 = 0x80000;

pub(crate) const PURPOSE_SERVER_AUTH_NID: i64 = 129;
pub(crate) const PURPOSE_CLIENT_AUTH_NID: i64 = 130;
pub(crate) const PURPOSE_SERVER_AUTH_OID: &str = "1.3.6.1.5.5.7.3.1";
pub(crate) const PURPOSE_CLIENT_AUTH_OID: &str = "1.3.6.1.5.5.7.3.2";

pub(crate) const SSL_ERROR_SSL: i64 = 1;
pub(crate) const SSL_ERROR_WANT_READ: i64 = 2;
pub(crate) const SSL_ERROR_WANT_WRITE: i64 = 3;
pub(crate) const SSL_ERROR_WANT_X509_LOOKUP: i64 = 4;
pub(crate) const SSL_ERROR_SYSCALL: i64 = 5;
pub(crate) const SSL_ERROR_ZERO_RETURN: i64 = 6;
pub(crate) const SSL_ERROR_WANT_CONNECT: i64 = 7;
pub(crate) const SSL_ERROR_EOF: i64 = 8;
pub(crate) const SSL_ERROR_INVALID_ERROR_CODE: i64 = 10;

pub(crate) const OPENSSL_VERSION_STR: &str = "rustls 0.23 (pure-Rust TLS, OpenSSL 3.0 compatible)";
pub(crate) const OPENSSL_VERSION_NUMBER_VAL: i64 = 0x3000_0000;

// ── Shared native states ─────────────────────────────────────────────────────

pub(crate) struct MemoryBioInner {
    pub(crate) buf: VecDeque<u8>,
    pub(crate) eof_written: bool,
}

impl MemoryBioInner {
    pub(crate) fn new() -> Self {
        Self {
            buf: VecDeque::new(),
            eof_written: false,
        }
    }

    pub(crate) fn read_bytes(&mut self, n: Option<usize>) -> Vec<u8> {
        let count = match n {
            None => self.buf.len(),
            Some(limit) => limit.min(self.buf.len()),
        };
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            if let Some(b) = self.buf.pop_front() {
                out.push(b);
            }
        }
        out
    }

    pub(crate) fn write_bytes(&mut self, data: &[u8]) -> usize {
        self.buf.extend(data);
        data.len()
    }

    pub(crate) fn pending(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn is_eof(&self) -> bool {
        self.eof_written && self.buf.is_empty()
    }
}

pub(crate) struct MemoryBioState {
    pub(crate) inner: Rc<RefCell<MemoryBioInner>>,
}

/// Per-context handshake counters behind `SSLContext.session_stats()`
/// (OpenSSL's `SSL_CTX_sess_*` statistics).
#[derive(Clone, Copy, Default)]
pub(crate) struct SessionStats {
    pub(crate) connect: i64,
    pub(crate) connect_good: i64,
    pub(crate) accept: i64,
    pub(crate) accept_good: i64,
    pub(crate) hits: i64,
}

/// Source of the identities that tie an `SSLSession` to the context it came
/// from (CPython compares the underlying `SSL_CTX` pointers).
static NEXT_CONTEXT_ID: AtomicU64 = AtomicU64::new(1);

type ClientConfigCache = Rc<RefCell<Option<(u64, Arc<ClientConfig>)>>>;

#[derive(Clone)]
pub(crate) struct SslContextState {
    pub(crate) protocol: i64,
    pub(crate) verify_mode: i64,
    pub(crate) check_hostname: bool,
    pub(crate) minimum_version: i64,
    pub(crate) maximum_version: i64,
    pub(crate) options: i64,
    pub(crate) verify_flags: i64,
    pub(crate) alpn_protocols: Vec<Vec<u8>>,
    /// Enabled TLS 1.2 suites, as indices into [`TLS12_CIPHERS`] in
    /// preference order (the result of the last `set_ciphers()`).
    pub(crate) tls12_ciphers: Vec<usize>,
    /// OpenSSL security level (`@SECLEVEL=N`, default 2).
    pub(crate) security_level: i64,
    /// Key-exchange group pinned by `set_ecdh_curve()` (when rustls has it).
    pub(crate) ecdh_group: Option<NamedGroup>,
    pub(crate) cert_chain: Vec<CertificateDer<'static>>,
    pub(crate) private_key: Option<Vec<u8>>,
    pub(crate) private_key_kind: Option<PrivateKeyKind>,
    pub(crate) use_webpki_roots: bool,
    pub(crate) ca_certs: Vec<CertificateDer<'static>>,
    /// `SSLContext.post_handshake_auth` (TLS 1.3 post-handshake client
    /// authentication); recorded only, as rustls has no PHA.
    pub(crate) post_handshake_auth: bool,
    /// `SSLContext.hostname_checks_common_name`; recorded only, as webpki
    /// never matches the subject common name.
    pub(crate) hostname_checks_common_name: bool,
    /// `SSLContext.num_tickets`: TLS 1.3 tickets a server sends.
    pub(crate) num_tickets: i64,
    /// `SSLContext.keylog_filename` as given, and the sink writing to it.
    pub(crate) keylog_filename: Option<Value>,
    pub(crate) keylog: Option<Arc<KeyLogSink>>,
    /// `SSLContext.sni_callback`.
    pub(crate) sni_callback: Option<Value>,
    pub(crate) context_id: u64,
    /// Shared by every snapshot of one context: handshakes started from a
    /// snapshot still count toward the context's `session_stats()`.
    pub(crate) stats: Rc<RefCell<SessionStats>>,
    /// Server-side session tickets and session-ID cache shared by all
    /// connections of the context, so later handshakes can resume.
    pub(crate) ticketer: Arc<TicketStore>,
    pub(crate) server_sessions: Arc<ServerSessionMemoryCache>,
    /// Client configuration reused while the context's settings stay the
    /// same: rustls only resumes a session under the same verifier object.
    client_config_cache: ClientConfigCache,
}

#[derive(Clone, Copy)]
pub(crate) enum PrivateKeyKind {
    Pkcs1,
    Pkcs8,
    Sec1,
}

impl SslContextState {
    pub(crate) fn new(protocol: i64) -> Result<Self> {
        let (verify_mode, check_hostname, min_ver, max_ver) = match protocol {
            PROTOCOL_TLS_CLIENT => (
                CERT_REQUIRED,
                true,
                TLS_VERSION_TLSV1_2,
                TLS_VERSION_MAXIMUM_SUPPORTED,
            ),
            PROTOCOL_TLS_SERVER => (
                CERT_NONE,
                false,
                TLS_VERSION_TLSV1_2,
                TLS_VERSION_MAXIMUM_SUPPORTED,
            ),
            PROTOCOL_TLS => (
                CERT_NONE,
                false,
                TLS_VERSION_TLSV1_2,
                TLS_VERSION_MAXIMUM_SUPPORTED,
            ),
            PROTOCOL_TLSV1_2 => (CERT_NONE, false, TLS_VERSION_TLSV1_2, TLS_VERSION_TLSV1_2),
            PROTOCOL_TLSV1 | PROTOCOL_TLSV1_1 => (
                CERT_NONE,
                false,
                TLS_VERSION_TLSV1_2,
                TLS_VERSION_MAXIMUM_SUPPORTED,
            ),
            _ => {
                return Err(PyError::named("ValueError", "invalid protocol version"));
            }
        };
        Ok(Self {
            protocol,
            verify_mode,
            check_hostname,
            minimum_version: min_ver,
            maximum_version: max_ver,
            options: OP_ALL
                | OP_NO_SSLV2
                | OP_NO_SSLV3
                | OP_NO_COMPRESSION
                | OP_CIPHER_SERVER_PREFERENCE
                | OP_SINGLE_DH_USE
                | OP_SINGLE_ECDH_USE
                | OP_ENABLE_MIDDLEBOX_COMPAT,
            verify_flags: VERIFY_X509_TRUSTED_FIRST,
            alpn_protocols: Vec::new(),
            tls12_ciphers: evaluate_cipher_string(DEFAULT_CIPHER_STRING)
                .map(|(ciphers, _)| ciphers)
                .unwrap_or_default(),
            security_level: 2,
            ecdh_group: None,
            cert_chain: Vec::new(),
            private_key: None,
            private_key_kind: None,
            use_webpki_roots: false,
            ca_certs: Vec::new(),
            post_handshake_auth: false,
            hostname_checks_common_name: true,
            num_tickets: 2,
            keylog_filename: None,
            keylog: None,
            sni_callback: None,
            context_id: NEXT_CONTEXT_ID.fetch_add(1, Ordering::Relaxed),
            stats: Rc::new(RefCell::new(SessionStats::default())),
            ticketer: Arc::new(TicketStore::new(true)),
            server_sessions: ServerSessionMemoryCache::new(256),
            client_config_cache: Rc::new(RefCell::new(None)),
        })
    }

    /// The rustls provider for this context: CPython's TLS 1.3 suites, the
    /// `set_ciphers()` TLS 1.2 selection, and the `set_ecdh_curve()` group.
    pub(crate) fn build_crypto_provider(&self) -> Arc<CryptoProvider> {
        let base = rustls_rustcrypto::provider();
        let mut cipher_suites: Vec<SupportedCipherSuite> =
            TLS13_CIPHERS.iter().map(|c| c.suite).collect();
        cipher_suites.extend(self.tls12_ciphers.iter().map(|&i| TLS12_CIPHERS[i].suite));
        let mut kx_groups = base.kx_groups.clone();
        if let Some(group) = self.ecdh_group {
            let pinned: Vec<_> = kx_groups
                .iter()
                .copied()
                .filter(|kx| kx.name() == group)
                .collect();
            if !pinned.is_empty() {
                kx_groups = pinned;
            }
        }
        Arc::new(CryptoProvider {
            cipher_suites,
            kx_groups,
            ..base
        })
    }

    /// Settings that shape a client configuration: a change rebuilds it.
    fn client_config_fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (
            self.verify_mode,
            self.check_hostname,
            self.minimum_version,
            self.maximum_version,
            self.options & (OP_NO_TLSV1_2 | OP_NO_TLSV1_3),
            &self.tls12_ciphers,
            self.ecdh_group.map(u16::from),
            self.use_webpki_roots,
        )
            .hash(&mut h);
        for cert in self.ca_certs.iter().chain(&self.cert_chain) {
            cert.as_ref().hash(&mut h);
        }
        self.private_key.hash(&mut h);
        h.finish()
    }

    pub(crate) fn has_server_credentials(&self) -> bool {
        !self.cert_chain.is_empty() && self.private_key.is_some()
    }

    pub(crate) fn clone_private_key(&self) -> Option<PrivateKeyDer<'static>> {
        let bytes = self.private_key.as_ref()?.clone();
        match self.private_key_kind? {
            PrivateKeyKind::Pkcs1 => Some(PrivateKeyDer::Pkcs1(bytes.into())),
            PrivateKeyKind::Pkcs8 => Some(PrivateKeyDer::Pkcs8(bytes.into())),
            PrivateKeyKind::Sec1 => Some(PrivateKeyDer::Sec1(bytes.into())),
        }
    }

    pub(crate) fn set_private_key(&mut self, key: PrivateKeyDer<'static>) {
        match key {
            PrivateKeyDer::Pkcs1(k) => {
                self.private_key = Some(k.secret_pkcs1_der().to_vec());
                self.private_key_kind = Some(PrivateKeyKind::Pkcs1);
            }
            PrivateKeyDer::Pkcs8(k) => {
                self.private_key = Some(k.secret_pkcs8_der().to_vec());
                self.private_key_kind = Some(PrivateKeyKind::Pkcs8);
            }
            PrivateKeyDer::Sec1(k) => {
                self.private_key = Some(k.secret_sec1_der().to_vec());
                self.private_key_kind = Some(PrivateKeyKind::Sec1);
            }
            _ => {}
        }
    }

    pub(crate) fn enabled_protocol_versions(
        &self,
        interp: &mut Interpreter,
    ) -> Result<Vec<&'static SupportedProtocolVersion>> {
        let allow_tls13 = (self.options & OP_NO_TLSV1_3) == 0
            && (self.maximum_version == TLS_VERSION_MAXIMUM_SUPPORTED
                || self.maximum_version >= TLS_VERSION_TLSV1_3)
            && (self.minimum_version == TLS_VERSION_MINIMUM_SUPPORTED
                || self.minimum_version <= TLS_VERSION_TLSV1_3);
        let allow_tls12 = (self.options & OP_NO_TLSV1_2) == 0
            && (self.maximum_version == TLS_VERSION_MAXIMUM_SUPPORTED
                || self.maximum_version >= TLS_VERSION_TLSV1_2)
            && (self.minimum_version == TLS_VERSION_MINIMUM_SUPPORTED
                || self.minimum_version <= TLS_VERSION_TLSV1_2);

        let mut versions: Vec<&'static SupportedProtocolVersion> = Vec::with_capacity(2);
        if allow_tls13 {
            versions.push(&rustls::version::TLS13);
        }
        if allow_tls12 {
            versions.push(&rustls::version::TLS12);
        }
        if versions.is_empty() {
            return Err(raise_ssl_error(
                interp,
                "SSLError",
                SSL_ERROR_SSL,
                "NO_PROTOCOLS_AVAILABLE",
                "no protocols available",
            ));
        }
        Ok(versions)
    }

    pub(crate) fn build_root_store(&self) -> RootCertStore {
        let mut store = RootCertStore::empty();
        if self.use_webpki_roots {
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        for cert in &self.ca_certs {
            let _ = store.add(cert.clone());
        }
        store
    }

    pub(crate) fn load_default_certs(&mut self) {
        self.add_native_certs(rustls_native_certs::load_native_certs().certs);
    }

    /// Trust the OS store; the bundled `webpki-roots` are only a fallback for
    /// hosts whose store is empty, so CAs the OS removed stay untrusted.
    fn add_native_certs(&mut self, certs: Vec<CertificateDer<'static>>) {
        self.use_webpki_roots = certs.is_empty();
        for cert in certs {
            if !self.ca_certs.iter().any(|c| c.as_ref() == cert.as_ref()) {
                self.ca_certs.push(cert);
            }
        }
    }

    /// The client configuration shared by every connection of this context
    /// while its settings stay unchanged (see `client_config_cache`).
    fn base_client_config(&self, interp: &mut Interpreter) -> Result<Arc<ClientConfig>> {
        let fingerprint = self.client_config_fingerprint();
        let cached = self
            .client_config_cache
            .borrow()
            .as_ref()
            .filter(|(fp, _)| *fp == fingerprint)
            .map(|(_, cfg)| Arc::clone(cfg));
        if let Some(cfg) = cached {
            return Ok(cfg);
        }

        let provider = self.build_crypto_provider();
        let versions = self.enabled_protocol_versions(interp)?;
        let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(&versions)
            .map_err(|e| rustls_err_to_py(interp, &e))?;

        let builder = if self.verify_mode == CERT_NONE {
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerifyServerCertVerifier {
                    provider: Arc::clone(&provider),
                }))
        } else {
            let root_store = self.build_root_store();
            if root_store.is_empty() {
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(RejectAllServerCertVerifier {
                        provider: Arc::clone(&provider),
                    }))
            } else {
                let webpki_verifier = WebPkiServerVerifier::builder_with_provider(
                    Arc::new(root_store),
                    Arc::clone(&provider),
                )
                .build()
                .map_err(|e| {
                    raise_ssl_error(
                        interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "VERIFIER_BUILD_FAILED",
                        &format!("failed to build certificate verifier: {e}"),
                    )
                })?;
                if self.check_hostname {
                    builder
                        .dangerous()
                        .with_custom_certificate_verifier(webpki_verifier)
                } else {
                    builder
                        .dangerous()
                        .with_custom_certificate_verifier(Arc::new(ChainOnlyServerCertVerifier {
                            inner: webpki_verifier,
                        }))
                }
            }
        };

        let config = if !self.cert_chain.is_empty()
            && let Some(key) = self.clone_private_key()
        {
            builder
                .with_client_auth_cert(self.cert_chain.clone(), key)
                .map_err(|e| rustls_err_to_py(interp, &e))?
        } else {
            builder.with_no_client_auth()
        };
        let config = Arc::new(config);
        *self.client_config_cache.borrow_mut() = Some((fingerprint, Arc::clone(&config)));
        Ok(config)
    }

    /// A client connection whose sessions (offered and received) go through
    /// `store`.
    pub(crate) fn build_client_connection(
        &self,
        interp: &mut Interpreter,
        server_hostname: Option<&str>,
        store: Arc<ConnSessionStore>,
    ) -> Result<Connection> {
        if self.check_hostname && server_hostname.is_none() {
            return Err(PyError::named(
                "ValueError",
                "check_hostname requires server_hostname",
            ));
        }

        let base_cfg = self.base_client_config(interp)?;
        let mut config = (*base_cfg).clone();
        config.resumption = Resumption::store(store);
        if !self.alpn_protocols.is_empty() {
            config.alpn_protocols = self.alpn_protocols.clone();
        }
        // Enable SNI only when server_hostname was explicitly provided as a DNS name.
        config.enable_sni = server_hostname.is_some();
        if let Some(sink) = &self.keylog {
            config.key_log = Arc::clone(sink) as Arc<dyn KeyLog>;
        }

        let server_name: ServerName<'static> = match server_hostname {
            Some(host) => ServerName::try_from(host.to_string()).map_err(|_| {
                PyError::named("ValueError", format!("invalid server_hostname: {host:?}"))
            })?,
            None => ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into()),
        };

        let conn = ClientConnection::new(Arc::new(config), server_name)
            .map_err(|e| rustls_err_to_py(interp, &e))?;
        Ok(Connection::Client(conn))
    }

    /// The server configuration a connection accepted under this context
    /// uses. Callers check [`Self::has_server_credentials`] first.
    pub(crate) fn build_server_config(
        &self,
        interp: &mut Interpreter,
    ) -> Result<Arc<ServerConfig>> {
        let Some(key) = self.clone_private_key() else {
            return Err(no_shared_cipher_error(interp));
        };
        if self.cert_chain.is_empty() {
            return Err(no_shared_cipher_error(interp));
        }

        let provider = self.build_crypto_provider();
        let versions = self.enabled_protocol_versions(interp)?;
        let builder = ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_protocol_versions(&versions)
            .map_err(|e| rustls_err_to_py(interp, &e))?;

        let builder = match self.verify_mode {
            CERT_NONE => builder.with_no_client_auth(),
            CERT_OPTIONAL => {
                let roots = Arc::new(self.build_root_store());
                let verifier = WebPkiClientVerifier::builder_with_provider(roots, provider)
                    .allow_unauthenticated()
                    .build()
                    .map_err(|e| {
                        raise_ssl_error(
                            interp,
                            "SSLError",
                            SSL_ERROR_SSL,
                            "VERIFIER_BUILD_FAILED",
                            &format!("failed to build client verifier: {e}"),
                        )
                    })?;
                builder.with_client_cert_verifier(verifier)
            }
            CERT_REQUIRED => {
                let roots = Arc::new(self.build_root_store());
                let verifier = WebPkiClientVerifier::builder_with_provider(roots, provider)
                    .build()
                    .map_err(|e| {
                        raise_ssl_error(
                            interp,
                            "SSLError",
                            SSL_ERROR_SSL,
                            "VERIFIER_BUILD_FAILED",
                            &format!("failed to build client verifier: {e}"),
                        )
                    })?;
                builder.with_client_cert_verifier(verifier)
            }
            _ => builder.with_no_client_auth(),
        };

        let mut config = builder
            .with_single_cert(self.cert_chain.clone(), key)
            .map_err(|e| rustls_err_to_py(interp, &e))?;

        if !self.alpn_protocols.is_empty() {
            config.alpn_protocols = self.alpn_protocols.clone();
        }
        config.session_storage = Arc::clone(&self.server_sessions) as _;
        config.ticketer = if self.options & OP_NO_TICKET != 0 {
            Arc::new(TicketStore::new(false))
        } else {
            Arc::clone(&self.ticketer) as _
        };
        config.send_tls13_tickets = usize::try_from(self.num_tickets).unwrap_or(0);
        config.ignore_client_order = self.options & OP_CIPHER_SERVER_PREFERENCE != 0;
        if let Some(sink) = &self.keylog {
            config.key_log = Arc::clone(sink) as Arc<dyn KeyLog>;
        }
        Ok(Arc::new(config))
    }

    /// The `SSLContext.session_stats()` counters (CPython key order).
    pub(crate) fn session_stats_items(&self) -> [(&'static str, i64); 11] {
        let s = *self.stats.borrow();
        [
            ("number", 0),
            ("connect", s.connect),
            ("connect_good", s.connect_good),
            ("connect_renegotiate", 0),
            ("accept", s.accept),
            ("accept_good", s.accept_good),
            ("accept_renegotiate", 0),
            ("hits", s.hits),
            ("misses", 0),
            ("timeouts", 0),
            ("cache_full", 0),
        ]
    }

    /// `(name, protocol, bits)` for the server's suites the client offered,
    /// in the server's preference order (CPython's `shared_ciphers()`).
    pub(crate) fn shared_ciphers(
        &self,
        offered: &[rustls::CipherSuite],
    ) -> Vec<(&'static str, &'static str, i64)> {
        TLS13_CIPHERS
            .iter()
            .chain(self.tls12_ciphers.iter().map(|&i| &TLS12_CIPHERS[i]))
            .filter(|c| offered.contains(&c.suite.suite()))
            .map(|c| (c.name, c.protocol, c.bits))
            .collect()
    }

    /// Every enabled suite, TLS 1.3 first (CPython's `get_ciphers()` order).
    pub(crate) fn enabled_ciphers(&self) -> Vec<&'static CipherInfo> {
        TLS13_CIPHERS
            .iter()
            .chain(self.tls12_ciphers.iter().map(|&i| &TLS12_CIPHERS[i]))
            .collect()
    }

    /// Parses and applies an OpenSSL cipher string (including `@SECLEVEL=N`).
    /// Returns `false` when no cipher can be selected or an invalid `@SECLEVEL`
    /// is specified.
    pub(crate) fn apply_cipher_string(&mut self, spec: &str) -> bool {
        let Some((active, seclevel)) = evaluate_cipher_string(spec) else {
            return false;
        };
        if let Some(level) = seclevel {
            self.security_level = level;
        }
        if active.is_empty() {
            return false;
        }
        self.tls12_ciphers = active;
        true
    }
}

// ── Custom rustls ServerCertVerifiers ────────────────────────────────────────

#[derive(Debug)]
struct RejectAllServerCertVerifier {
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for RejectAllServerCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Err(rustls::Error::InvalidCertificate(
            CertificateError::UnknownIssuer,
        ))
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct NoVerifyServerCertVerifier {
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for NoVerifyServerCertVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct ChainOnlyServerCertVerifier {
    inner: Arc<WebPkiServerVerifier>,
}

impl ServerCertVerifier for ChainOnlyServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        match self.inner.verify_server_cert(
            end_entity,
            intermediates,
            server_name,
            ocsp_response,
            now,
        ) {
            Ok(v) => Ok(v),
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            Err(e) => Err(e),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

// ── Python SSL exception helpers ─────────────────────────────────────────────

/// A plain 1-argument `SSLError(msg)` (`PyErr_SetString(PySSLErrorObject, msg)`),
/// used e.g. by `MemoryBIO.write()` after `write_eof()`.
pub(crate) fn raise_ssl_error_msg(interp: &mut Interpreter, msg: &str) -> PyError {
    let Ok(ssl_mod) = interp.load_module("ssl") else {
        return PyError::named("OSError", msg);
    };
    let Ok(cls) = interp.get_attr(&ssl_mod, "SSLError") else {
        return PyError::named("OSError", msg);
    };
    let args = [ExpandedCallArg {
        name: None,
        value: Value::string(msg),
    }];
    match interp.call_function_expanded(cls, &args) {
        Ok(inst) => PyError::raised(inst),
        Err(_) => PyError::named("OSError", msg),
    }
}

pub(crate) fn raise_ssl_error(
    interp: &mut Interpreter,
    class_name: &str,
    errno_val: i64,
    reason: &str,
    msg: &str,
) -> PyError {
    let full_msg = if reason.is_empty() {
        msg.to_string()
    } else {
        format!("[SSL: {reason}] {msg}")
    };
    let reason = (!reason.is_empty()).then_some(reason);
    build_ssl_error(
        interp,
        class_name,
        errno_val,
        &full_msg,
        Some("SSL"),
        reason,
    )
}

/// An `SSLError` from another OpenSSL library (CPython's
/// `fill_and_set_sslerror`): `[LIB: REASON] msg`, `[LIB] msg` or `msg`.
pub(crate) fn raise_ssl_error_in_library(
    interp: &mut Interpreter,
    errno_val: i64,
    library: Option<&str>,
    reason: Option<&str>,
    msg: &str,
) -> PyError {
    let full_msg = match (library, reason) {
        (Some(lib), Some(reason)) => format!("[{lib}: {reason}] {msg}"),
        (Some(lib), None) => format!("[{lib}] {msg}"),
        _ => msg.to_string(),
    };
    build_ssl_error(interp, "SSLError", errno_val, &full_msg, library, reason)
}

fn build_ssl_error(
    interp: &mut Interpreter,
    class_name: &str,
    errno_val: i64,
    full_msg: &str,
    library: Option<&str>,
    reason: Option<&str>,
) -> PyError {
    let Ok(ssl_mod) = interp.load_module("ssl") else {
        return PyError::named("OSError", full_msg);
    };
    let Ok(cls) = interp.get_attr(&ssl_mod, class_name) else {
        return PyError::named("OSError", full_msg);
    };
    let args = [
        ExpandedCallArg {
            name: None,
            value: Value::int(errno_val),
        },
        ExpandedCallArg {
            name: None,
            value: Value::string(full_msg),
        },
    ];
    let Ok(inst) = interp.call_function_expanded(cls, &args) else {
        return PyError::named("OSError", full_msg);
    };
    let _ = interp.assign_attr(
        inst.clone(),
        "library",
        library.map_or_else(Value::none, Value::string),
    );
    let _ = interp.assign_attr(
        inst.clone(),
        "reason",
        reason.map_or_else(Value::none, Value::string),
    );
    PyError::raised(inst)
}

pub(crate) fn raise_cert_verification_error(
    interp: &mut Interpreter,
    verify_code: i64,
    verify_message: &str,
) -> PyError {
    let full_msg =
        format!("[SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed: {verify_message}");
    let Ok(ssl_mod) = interp.load_module("ssl") else {
        return PyError::named("OSError", full_msg);
    };
    let Ok(cls) = interp.get_attr(&ssl_mod, "SSLCertVerificationError") else {
        return PyError::named("OSError", full_msg);
    };
    let args = [
        ExpandedCallArg {
            name: None,
            value: Value::int(SSL_ERROR_SSL),
        },
        ExpandedCallArg {
            name: None,
            value: Value::string(&full_msg),
        },
    ];
    let Ok(inst) = interp.call_function_expanded(cls, &args) else {
        return PyError::named("OSError", full_msg);
    };
    let _ = interp.assign_attr(inst.clone(), "library", Value::string("SSL"));
    let _ = interp.assign_attr(
        inst.clone(),
        "reason",
        Value::string("CERTIFICATE_VERIFY_FAILED"),
    );
    let _ = interp.assign_attr(inst.clone(), "verify_code", Value::int(verify_code));
    let _ = interp.assign_attr(
        inst.clone(),
        "verify_message",
        Value::string(verify_message),
    );
    PyError::raised(inst)
}

pub(crate) fn raise_want_read(interp: &mut Interpreter) -> PyError {
    raise_ssl_error(
        interp,
        "SSLWantReadError",
        SSL_ERROR_WANT_READ,
        "",
        "The operation did not complete (read)",
    )
}

pub(crate) fn raise_want_write(interp: &mut Interpreter) -> PyError {
    raise_ssl_error(
        interp,
        "SSLWantWriteError",
        SSL_ERROR_WANT_WRITE,
        "",
        "The operation did not complete (write)",
    )
}

pub(crate) fn raise_ssl_eof(interp: &mut Interpreter, detail: &str) -> PyError {
    raise_ssl_error(
        interp,
        "SSLEOFError",
        SSL_ERROR_EOF,
        "UNEXPECTED_EOF_WHILE_READING",
        detail,
    )
}

pub(crate) fn raise_zero_return(interp: &mut Interpreter) -> PyError {
    raise_ssl_error(
        interp,
        "SSLZeroReturnError",
        SSL_ERROR_ZERO_RETURN,
        "",
        "TLS/SSL connection has been closed (EOF)",
    )
}

pub(crate) fn rustls_err_to_py(interp: &mut Interpreter, err: &rustls::Error) -> PyError {
    match err {
        rustls::Error::InvalidCertificate(cert_err) => {
            let (code, msg) = match cert_err {
                CertificateError::UnknownIssuer => (20, "unable to get local issuer certificate"),
                CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
                    (10, "certificate has expired")
                }
                CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
                    (9, "certificate is not yet valid")
                }
                CertificateError::NotValidForName
                | CertificateError::NotValidForNameContext { .. } => {
                    (62, "Hostname mismatch, certificate is not valid for host")
                }
                CertificateError::BadSignature => (7, "certificate signature failure"),
                CertificateError::Revoked => (23, "certificate revoked"),
                CertificateError::InvalidPurpose
                | CertificateError::InvalidPurposeContext { .. } => {
                    (26, "unsupported certificate purpose")
                }
                CertificateError::BadEncoding => (13, "format error in certificate"),
                _ => (18, "certificate verify failed"),
            };
            raise_cert_verification_error(interp, code, msg)
        }
        rustls::Error::NoApplicationProtocol => raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "NO_APPLICATION_PROTOCOL",
            "no application protocol",
        ),
        rustls::Error::AlertReceived(alert) => match alert_reason(u8::from(*alert)) {
            Some((reason, msg)) => raise_ssl_error(interp, "SSLError", SSL_ERROR_SSL, reason, msg),
            None => raise_ssl_error(
                interp,
                "SSLError",
                SSL_ERROR_SSL,
                "TLSV1_ALERT",
                &format!("TLS alert received: {alert:?}"),
            ),
        },
        rustls::Error::PeerIncompatible(PeerIncompatible::NoCipherSuitesInCommon) => {
            no_shared_cipher_error(interp)
        }
        other => raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "SSL_ERROR",
            &other.to_string(),
        ),
    }
}

// ── PEM / DER parsing & formatting ───────────────────────────────────────────

const PEM_HEADER: &str = "-----BEGIN CERTIFICATE-----";
const PEM_FOOTER: &str = "-----END CERTIFICATE-----";

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> std::result::Result<Vec<u8>, &'static str> {
    let mut cleaned: Vec<u8> = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        cleaned.push(b);
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err("Incorrect padding");
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                pad += 1;
                vals[i] = 0;
            } else {
                if pad > 0 {
                    return Err("Invalid base64 padding");
                }
                vals[i] = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return Err("Invalid base64 character"),
                };
            }
        }
        if pad > 2 {
            return Err("Invalid base64 padding");
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

pub(crate) fn der_cert_to_pem_cert(der: &[u8]) -> String {
    let b64 = base64_encode(der);
    let mut out = String::with_capacity(b64.len() + 64);
    out.push_str(PEM_HEADER);
    out.push('\n');
    for chunk in b64.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        out.push('\n');
    }
    out.push_str(PEM_FOOTER);
    out.push('\n');
    out
}

pub(crate) fn pem_cert_to_der_cert(pem: &str) -> Result<Vec<u8>> {
    if !pem.starts_with(PEM_HEADER) {
        return Err(PyError::named(
            "ValueError",
            format!("Invalid PEM encoding; must start with {PEM_HEADER}"),
        ));
    }
    let trimmed = pem.trim();
    if !trimmed.ends_with(PEM_FOOTER) {
        return Err(PyError::named(
            "ValueError",
            format!("Invalid PEM encoding; must end with {PEM_FOOTER}"),
        ));
    }
    let body = &trimmed[PEM_HEADER.len()..trimmed.len() - PEM_FOOTER.len()];
    base64_decode(body).map_err(|msg| PyError::named("ValueError", msg))
}

pub(crate) fn parse_pem_certs(bytes: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    let mut reader = Cursor::new(bytes);
    let mut certs = Vec::new();
    for item in rustls_pemfile::certs(&mut reader) {
        let cert = item.map_err(|e| {
            PyError::named(
                "ValueError",
                format!("failed to parse PEM certificate: {e}"),
            )
        })?;
        certs.push(cert);
    }
    Ok(certs)
}

pub(crate) fn parse_pem_private_key(
    interp: &mut Interpreter,
    bytes: &[u8],
) -> Result<PrivateKeyDer<'static>> {
    let mut reader = Cursor::new(bytes);
    match rustls_pemfile::private_key(&mut reader) {
        Ok(Some(key)) => Ok(key),
        Ok(None) => Err(raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "PEM_LIB",
            "no private key found in PEM file",
        )),
        Err(e) => Err(raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "PEM_LIB",
            &format!("failed to parse private key: {e}"),
        )),
    }
}

pub(crate) fn load_cert_chain_files(
    interp: &mut Interpreter,
    certfile: &Path,
    keyfile: Option<&Path>,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let cert_bytes = fs::read(certfile).map_err(|e| PyError::from_io_error(&e, None))?;
    let certs = parse_pem_certs(&cert_bytes)?;
    if certs.is_empty() {
        return Err(raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "PEM_LIB",
            "no certificates found in certfile",
        ));
    }
    let key_bytes = match keyfile {
        Some(kf) => fs::read(kf).map_err(|e| PyError::from_io_error(&e, None))?,
        None => cert_bytes,
    };
    let key = parse_pem_private_key(interp, &key_bytes)?;
    Ok((certs, key))
}

pub(crate) fn load_ca_certs_from_file(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let bytes = fs::read(path).map_err(|e| PyError::from_io_error(&e, None))?;
    let certs = parse_pem_certs(&bytes)?;
    Ok(certs)
}

pub(crate) fn load_ca_certs_from_dir(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let entries = fs::read_dir(path).map_err(|e| PyError::from_io_error(&e, None))?;
    let mut paths: Vec<_> = entries
        .filter_map(|e| e.ok().map(|de| de.path()))
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    let mut certs = Vec::new();
    for p in paths {
        if let Ok(bytes) = fs::read(&p)
            && let Ok(found) = parse_pem_certs(&bytes)
        {
            certs.extend(found);
        }
    }
    Ok(certs)
}

// ── TLS connection metadata helpers ──────────────────────────────────────────

pub(crate) fn protocol_version_str(conn: &Connection) -> Option<&'static str> {
    match conn.protocol_version()? {
        ProtocolVersion::TLSv1_3 => Some("TLSv1.3"),
        ProtocolVersion::TLSv1_2 => Some("TLSv1.2"),
        ProtocolVersion::TLSv1_1 => Some("TLSv1.1"),
        ProtocolVersion::TLSv1_0 => Some("TLSv1"),
        ProtocolVersion::SSLv3 => Some("SSLv3"),
        _ => Some("UNKNOWN"),
    }
}

pub(crate) fn cipher_tuple(conn: &Connection) -> Option<(&'static str, &'static str, i64)> {
    let suite = conn.negotiated_cipher_suite()?;
    let ver = protocol_version_str(conn)?;
    let (name, bits) = match suite {
        SupportedCipherSuite::Tls13(s) => match s.common.suite {
            rustls::CipherSuite::TLS13_AES_256_GCM_SHA384 => ("TLS_AES_256_GCM_SHA384", 256),
            rustls::CipherSuite::TLS13_AES_128_GCM_SHA256 => ("TLS_AES_128_GCM_SHA256", 128),
            rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => {
                ("TLS_CHACHA20_POLY1305_SHA256", 256)
            }
            _ => ("TLS_AES_256_GCM_SHA384", 256),
        },
        SupportedCipherSuite::Tls12(s) => match s.common.suite {
            rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 => {
                ("ECDHE-ECDSA-AES256-GCM-SHA384", 256)
            }
            rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256 => {
                ("ECDHE-ECDSA-AES128-GCM-SHA256", 128)
            }
            rustls::CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256 => {
                ("ECDHE-ECDSA-CHACHA20-POLY1305", 256)
            }
            rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => {
                ("ECDHE-RSA-AES256-GCM-SHA384", 256)
            }
            rustls::CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => {
                ("ECDHE-RSA-AES128-GCM-SHA256", 128)
            }
            rustls::CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => {
                ("ECDHE-RSA-CHACHA20-POLY1305", 256)
            }
            _ => ("ECDHE-RSA-AES256-GCM-SHA384", 256),
        },
    };
    Some((name, ver, bits))
}

pub(crate) fn selected_alpn(conn: &Connection) -> Option<String> {
    let proto = conn.alpn_protocol()?;
    Some(String::from_utf8_lossy(proto).into_owned())
}

pub(crate) fn peer_leaf_cert_der(conn: &Connection) -> Option<Vec<u8>> {
    let certs = conn.peer_certificates()?;
    certs.first().map(|c| c.as_ref().to_vec())
}

pub(crate) fn peer_cert_chain_der(conn: &Connection) -> Vec<Vec<u8>> {
    conn.peer_certificates()
        .map(|certs| certs.iter().map(|c| c.as_ref().to_vec()).collect())
        .unwrap_or_default()
}

// ── X.509 DER -> CPython certificate dict ────────────────────────────────────

fn oid_to_python_attr_name(oid: &str) -> String {
    match oid {
        "2.5.4.3" => "commonName".to_string(),
        "2.5.4.5" => "serialNumber".to_string(),
        "2.5.4.6" => "countryName".to_string(),
        "2.5.4.7" => "localityName".to_string(),
        "2.5.4.8" => "stateOrProvinceName".to_string(),
        "2.5.4.9" => "streetAddress".to_string(),
        "2.5.4.10" => "organizationName".to_string(),
        "2.5.4.11" => "organizationalUnitName".to_string(),
        "2.5.4.12" => "title".to_string(),
        "2.5.4.4" => "surname".to_string(),
        "2.5.4.42" => "givenName".to_string(),
        "1.2.840.113549.1.9.1" => "emailAddress".to_string(),
        "0.9.2342.19200300.100.1.25" => "domainComponent".to_string(),
        other => other.to_string(),
    }
}

fn x509_name_to_py(name: &X509Name<'_>) -> Value {
    let mut rdns = Vec::new();
    for rdn in name.iter() {
        let mut attrs = Vec::new();
        for attr in rdn.iter() {
            let oid_str = attr.attr_type().to_id_string();
            let key = oid_to_python_attr_name(&oid_str);
            let val = attr
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|_| String::from_utf8_lossy(attr.attr_value().data).into_owned());
            attrs.push(Value::tuple(vec![Value::string(key), Value::string(val)]));
        }
        rdns.push(Value::tuple(attrs));
    }
    Value::tuple(rdns)
}

fn format_asn1_time(t: ASN1Time) -> String {
    let dt = t.to_datetime();
    let month = match dt.month() as u8 {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "Jan",
    };
    format!(
        "{month} {:2} {:02}:{:02}:{:02} {:04} GMT",
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        dt.year()
    )
}

pub(crate) fn parse_cert_der_to_py_dict(der: &[u8]) -> Result<Value> {
    let (_, cert) = X509Certificate::from_der(der)
        .map_err(|e| PyError::named("ValueError", format!("invalid X.509 certificate: {e}")))?;

    let mut dict = PyDict::default();
    dict.insert(PyKey::str_from("subject"), x509_name_to_py(cert.subject()));
    dict.insert(PyKey::str_from("issuer"), x509_name_to_py(cert.issuer()));
    dict.insert(
        PyKey::str_from("version"),
        Value::int(i64::from(cert.version().0) + 1),
    );
    let serial: String = cert
        .raw_serial()
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    dict.insert(PyKey::str_from("serialNumber"), Value::string(serial));
    dict.insert(
        PyKey::str_from("notBefore"),
        Value::string(format_asn1_time(cert.validity().not_before)),
    );
    dict.insert(
        PyKey::str_from("notAfter"),
        Value::string(format_asn1_time(cert.validity().not_after)),
    );

    // Extract Subject Alternative Names if present.
    let mut sans: Vec<Value> = Vec::new();
    for ext in cert.extensions() {
        if let ParsedExtension::SubjectAlternativeName(san) = ext.parsed_extension() {
            for gn in &san.general_names {
                match gn {
                    GeneralName::DNSName(dns) => {
                        sans.push(Value::tuple(vec![
                            Value::string("DNS"),
                            Value::string(*dns),
                        ]));
                    }
                    GeneralName::IPAddress(bytes) => {
                        let ip_str = match bytes.len() {
                            4 => {
                                let arr: [u8; 4] = [bytes[0], bytes[1], bytes[2], bytes[3]];
                                Ipv4Addr::from(arr).to_string()
                            }
                            16 => {
                                let mut arr = [0u8; 16];
                                arr.copy_from_slice(bytes);
                                Ipv6Addr::from(arr).to_string()
                            }
                            _ => format!("{bytes:?}"),
                        };
                        sans.push(Value::tuple(vec![
                            Value::string("IP Address"),
                            Value::string(ip_str),
                        ]));
                    }
                    GeneralName::RFC822Name(email) => {
                        sans.push(Value::tuple(vec![
                            Value::string("email"),
                            Value::string(*email),
                        ]));
                    }
                    GeneralName::URI(uri) => {
                        sans.push(Value::tuple(vec![
                            Value::string("URI"),
                            Value::string(*uri),
                        ]));
                    }
                    _ => {}
                }
            }
        }
    }
    if !sans.is_empty() {
        dict.insert(PyKey::str_from("subjectAltName"), Value::tuple(sans));
    }

    Ok(Value::dict(dict))
}

pub(crate) fn is_ca_cert_der(der: &[u8]) -> bool {
    let Ok((_, cert)) = X509Certificate::from_der(der) else {
        return false;
    };
    cert.is_ca()
}

// ── MemoryBIO-driven TLS I/O helpers ─────────────────────────────────────────

pub(crate) fn flush_tls_to_bio(conn: &mut Connection, outgoing: &Rc<RefCell<MemoryBioInner>>) {
    let mut out_buf = Vec::new();
    while conn.wants_write() {
        out_buf.clear();
        match conn.write_tls(&mut out_buf) {
            Ok(0) => break,
            Ok(_) => {
                outgoing.borrow_mut().write_bytes(&out_buf);
            }
            Err(_) => break,
        }
    }
}

pub(crate) fn bio_do_handshake(
    interp: &mut Interpreter,
    conn: &mut Connection,
    incoming: &Rc<RefCell<MemoryBioInner>>,
    outgoing: &Rc<RefCell<MemoryBioInner>>,
) -> Result<()> {
    loop {
        flush_tls_to_bio(conn, outgoing);
        if !conn.is_handshaking() {
            return Ok(());
        }
        if conn.wants_read() {
            let chunk = incoming.borrow_mut().read_bytes(None);
            if chunk.is_empty() {
                if incoming.borrow().is_eof() {
                    return Err(raise_ssl_eof(
                        interp,
                        "EOF occurred in violation of protocol",
                    ));
                }
                return Err(raise_want_read(interp));
            }
            let mut cursor = Cursor::new(&chunk);
            while (cursor.position() as usize) < chunk.len() {
                let n = conn.read_tls(&mut cursor).map_err(|e| {
                    raise_ssl_error(
                        interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "TLS_READ_ERROR",
                        &e.to_string(),
                    )
                })?;
                if n == 0 {
                    break;
                }
                if let Err(tls_err) = conn.process_new_packets() {
                    // Flush any TLS alert generated before surfacing the error.
                    flush_tls_to_bio(conn, outgoing);
                    return Err(rustls_err_to_py(interp, &tls_err));
                }
            }
            // Any unconsumed trailing bytes stay in incoming for the next call.
            let pos = cursor.position() as usize;
            if pos < chunk.len() {
                let mut inc = incoming.borrow_mut();
                for &b in chunk[pos..].iter().rev() {
                    inc.buf.push_front(b);
                }
            }
        } else if !conn.wants_write() {
            return Ok(());
        }
    }
}

pub(crate) fn bio_read(
    interp: &mut Interpreter,
    conn: &mut Connection,
    incoming: &Rc<RefCell<MemoryBioInner>>,
    outgoing: &Rc<RefCell<MemoryBioInner>>,
    max_len: usize,
) -> Result<Vec<u8>> {
    if max_len == 0 {
        return Ok(Vec::new());
    }
    let mut tmp = vec![0u8; max_len];
    loop {
        match conn.reader().read(&mut tmp) {
            Ok(n) => {
                tmp.truncate(n);
                return Ok(tmp);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                flush_tls_to_bio(conn, outgoing);
                let chunk = incoming.borrow_mut().read_bytes(None);
                if chunk.is_empty() {
                    if incoming.borrow().is_eof() {
                        return Err(raise_ssl_eof(
                            interp,
                            "EOF occurred in violation of protocol",
                        ));
                    }
                    return Err(raise_want_read(interp));
                }
                let mut cursor = Cursor::new(&chunk);
                while (cursor.position() as usize) < chunk.len() {
                    let n = conn.read_tls(&mut cursor).map_err(|err| {
                        raise_ssl_error(
                            interp,
                            "SSLError",
                            SSL_ERROR_SSL,
                            "TLS_READ_ERROR",
                            &err.to_string(),
                        )
                    })?;
                    if n == 0 {
                        break;
                    }
                    match conn.process_new_packets() {
                        Ok(io_state) => {
                            if io_state.plaintext_bytes_to_read() > 0 || io_state.peer_has_closed()
                            {
                                break;
                            }
                        }
                        Err(tls_err) => {
                            flush_tls_to_bio(conn, outgoing);
                            return Err(rustls_err_to_py(interp, &tls_err));
                        }
                    }
                }
                let pos = cursor.position() as usize;
                if pos < chunk.len() {
                    let mut inc = incoming.borrow_mut();
                    for &b in chunk[pos..].iter().rev() {
                        inc.buf.push_front(b);
                    }
                }
                flush_tls_to_bio(conn, outgoing);
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(raise_ssl_eof(
                    interp,
                    "EOF occurred in violation of protocol",
                ));
            }
            Err(e) => {
                return Err(raise_ssl_error(
                    interp,
                    "SSLError",
                    SSL_ERROR_SSL,
                    "TLS_READ_ERROR",
                    &e.to_string(),
                ));
            }
        }
    }
}

pub(crate) fn bio_write(
    interp: &mut Interpreter,
    conn: &mut Connection,
    outgoing: &Rc<RefCell<MemoryBioInner>>,
    data: &[u8],
) -> Result<usize> {
    let n = conn.writer().write(data).map_err(|e| {
        raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "TLS_WRITE_ERROR",
            &e.to_string(),
        )
    })?;
    flush_tls_to_bio(conn, outgoing);
    Ok(n)
}

// ── Socket-backed TLS I/O helpers ────────────────────────────────────────────

fn map_sock_io_err(
    interp: &mut Interpreter,
    handle: &Value,
    err: &io::Error,
    is_read: bool,
) -> PyError {
    if err.kind() == io::ErrorKind::WouldBlock && super::_socket::handle_is_nonblocking(handle) {
        return if is_read {
            raise_want_read(interp)
        } else {
            raise_want_write(interp)
        };
    }
    let timeout = super::_socket::handle_timeout(handle);
    super::_socket::io_error_to_socket_py_pub(err, timeout)
}

pub(crate) fn sock_flush_tls(
    interp: &mut Interpreter,
    conn: &mut Connection,
    handle: &Value,
) -> Result<()> {
    let mut out_buf = Vec::new();
    while conn.wants_write() {
        out_buf.clear();
        let n = conn.write_tls(&mut out_buf).map_err(|e| {
            raise_ssl_error(
                interp,
                "SSLError",
                SSL_ERROR_SSL,
                "TLS_WRITE_ERROR",
                &e.to_string(),
            )
        })?;
        if n == 0 {
            break;
        }
        let mut written = 0usize;
        while written < out_buf.len() {
            match super::_socket::handle_write_raw(handle, &out_buf[written..]) {
                Ok(0) => {
                    return Err(raise_ssl_eof(
                        interp,
                        "EOF occurred in violation of protocol",
                    ));
                }
                Ok(w) => written += w,
                Err(e) => return Err(map_sock_io_err(interp, handle, &e, false)),
            }
        }
    }
    Ok(())
}

fn sock_read_tls_step(
    interp: &mut Interpreter,
    conn: &mut Connection,
    handle: &Value,
) -> Result<usize> {
    let mut wire = [0u8; 16384];
    let n = super::_socket::handle_read_raw(handle, &mut wire)
        .map_err(|e| map_sock_io_err(interp, handle, &e, true))?;
    if n == 0 {
        return Ok(0);
    }
    let mut cursor = Cursor::new(&wire[..n]);
    while (cursor.position() as usize) < n {
        let consumed = conn.read_tls(&mut cursor).map_err(|e| {
            raise_ssl_error(
                interp,
                "SSLError",
                SSL_ERROR_SSL,
                "TLS_READ_ERROR",
                &e.to_string(),
            )
        })?;
        if consumed == 0 {
            break;
        }
        if let Err(tls_err) = conn.process_new_packets() {
            let _ = sock_flush_tls(interp, conn, handle);
            return Err(rustls_err_to_py(interp, &tls_err));
        }
    }
    Ok(n)
}

fn handle_read_exact_raw(handle: &Value, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = super::_socket::handle_read_raw(handle, &mut buf[filled..])?;
        if n == 0 {
            return Ok(false);
        }
        filled += n;
    }
    Ok(true)
}

/// Consume the peer's TLS `close_notify` alert along exact 5-byte TLS record
/// boundaries so that any subsequent cleartext bytes (e.g. after RFC 4217 FTP
/// `CCC` / `SSLSocket.unwrap()`) remain untouched in the kernel socket buffer.
pub(crate) fn sock_tls_shutdown_read(
    interp: &mut Interpreter,
    conn: &mut Connection,
    handle: &Value,
) -> Result<()> {
    let mut probe = [0u8; 1];
    loop {
        match conn.reader().read(&mut probe) {
            Ok(0) => return Ok(()),
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let _ = sock_flush_tls(interp, conn, handle);
                let mut hdr = [0u8; 5];
                let got_hdr = match handle_read_exact_raw(handle, &mut hdr) {
                    Ok(v) => v,
                    Err(_) => return Ok(()),
                };
                if !got_hdr {
                    return Ok(());
                }
                let rec_len = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
                if rec_len > 18_432 {
                    return Ok(());
                }
                let mut record = vec![0u8; 5 + rec_len];
                record[..5].copy_from_slice(&hdr);
                let got_body = match handle_read_exact_raw(handle, &mut record[5..]) {
                    Ok(v) => v,
                    Err(_) => return Ok(()),
                };
                if !got_body {
                    return Ok(());
                }
                let mut cursor = Cursor::new(&record[..]);
                while (cursor.position() as usize) < record.len() {
                    let consumed = match conn.read_tls(&mut cursor) {
                        Ok(n) => n,
                        Err(_) => return Ok(()),
                    };
                    if consumed == 0 {
                        break;
                    }
                    if conn.process_new_packets().is_err() {
                        return Ok(());
                    }
                }
            }
            Err(_) => return Ok(()),
        }
    }
}

pub(crate) fn sock_do_handshake(
    interp: &mut Interpreter,
    conn: &mut Connection,
    handle: &Value,
) -> Result<()> {
    while conn.is_handshaking() {
        sock_flush_tls(interp, conn, handle)?;
        if !conn.is_handshaking() {
            break;
        }
        if conn.wants_read() {
            let n = sock_read_tls_step(interp, conn, handle)?;
            if n == 0 {
                return Err(raise_ssl_eof(
                    interp,
                    "EOF occurred in violation of protocol",
                ));
            }
        }
    }
    sock_flush_tls(interp, conn, handle)?;
    Ok(())
}

pub(crate) fn sock_tls_read(
    interp: &mut Interpreter,
    conn: &mut Connection,
    handle: &Value,
    max_len: usize,
    suppress_ragged_eofs: bool,
) -> Result<Vec<u8>> {
    if max_len == 0 {
        return Ok(Vec::new());
    }
    let mut tmp = vec![0u8; max_len];
    loop {
        match conn.reader().read(&mut tmp) {
            Ok(n) => {
                tmp.truncate(n);
                return Ok(tmp);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                sock_flush_tls(interp, conn, handle)?;
                let n = sock_read_tls_step(interp, conn, handle)?;
                if n == 0 {
                    // Underlying TCP stream hit EOF without close_notify.
                    if suppress_ragged_eofs {
                        return Ok(Vec::new());
                    }
                    return Err(raise_ssl_eof(
                        interp,
                        "EOF occurred in violation of protocol",
                    ));
                }
                sock_flush_tls(interp, conn, handle)?;
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                if suppress_ragged_eofs {
                    return Ok(Vec::new());
                }
                return Err(raise_ssl_eof(
                    interp,
                    "EOF occurred in violation of protocol",
                ));
            }
            Err(e) => {
                return Err(raise_ssl_error(
                    interp,
                    "SSLError",
                    SSL_ERROR_SSL,
                    "TLS_READ_ERROR",
                    &e.to_string(),
                ));
            }
        }
    }
}

pub(crate) fn sock_tls_write(
    interp: &mut Interpreter,
    conn: &mut Connection,
    handle: &Value,
    data: &[u8],
) -> Result<usize> {
    if data.is_empty() {
        return Ok(0);
    }
    let n = conn.writer().write(data).map_err(|e| {
        raise_ssl_error(
            interp,
            "SSLError",
            SSL_ERROR_SSL,
            "TLS_WRITE_ERROR",
            &e.to_string(),
        )
    })?;
    sock_flush_tls(interp, conn, handle)?;
    Ok(n)
}

// ── Cipher catalogue (OpenSSL names, ids and descriptions) ───────────────────

/// One cipher suite as OpenSSL's `SSL_CIPHER_*` accessors describe it.
pub(crate) struct CipherInfo {
    pub(crate) suite: SupportedCipherSuite,
    pub(crate) name: &'static str,
    pub(crate) protocol: &'static str,
    pub(crate) id: i64,
    pub(crate) bits: i64,
    kx: &'static str,
    au: &'static str,
    enc: &'static str,
    pub(crate) symmetric: &'static str,
    pub(crate) kea: &'static str,
    pub(crate) auth: &'static str,
    /// The OpenSSL cipher-string words selecting this (TLS 1.2) suite.
    aliases: &'static [&'static str],
}

impl CipherInfo {
    /// `SSL_CIPHER_description()` without its trailing newline.
    pub(crate) fn description(&self) -> String {
        format!(
            "{:<30} {:<7} Kx={:<8} Au={:<5} Enc={:<22} Mac=AEAD",
            self.name, self.protocol, self.kx, self.au, self.enc
        )
    }
}

/// TLS 1.3 suites in OpenSSL's default `TLS_AES_256_GCM_SHA384:
/// TLS_CHACHA20_POLY1305_SHA256:TLS_AES_128_GCM_SHA256` order.
pub(crate) static TLS13_CIPHERS: [CipherInfo; 3] = [
    CipherInfo {
        suite: rustls_rustcrypto::TLS13_AES_256_GCM_SHA384,
        name: "TLS_AES_256_GCM_SHA384",
        protocol: "TLSv1.3",
        id: 0x0300_1302,
        bits: 256,
        kx: "any",
        au: "any",
        enc: "AESGCM(256)",
        symmetric: "aes-256-gcm",
        kea: "kx-any",
        auth: "auth-any",
        aliases: &[],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS13_CHACHA20_POLY1305_SHA256,
        name: "TLS_CHACHA20_POLY1305_SHA256",
        protocol: "TLSv1.3",
        id: 0x0300_1303,
        bits: 256,
        kx: "any",
        au: "any",
        enc: "CHACHA20/POLY1305(256)",
        symmetric: "chacha20-poly1305",
        kea: "kx-any",
        auth: "auth-any",
        aliases: &[],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS13_AES_128_GCM_SHA256,
        name: "TLS_AES_128_GCM_SHA256",
        protocol: "TLSv1.3",
        id: 0x0300_1301,
        bits: 128,
        kx: "any",
        au: "any",
        enc: "AESGCM(128)",
        symmetric: "aes-128-gcm",
        kea: "kx-any",
        auth: "auth-any",
        aliases: &[],
    },
];

const TLS12_CIPHER_COUNT: usize = 6;

/// TLS 1.2 suites in OpenSSL's internal preference ("master") order, which
/// is the order `ALL` / `HIGH` / `DEFAULT` select them in.
pub(crate) static TLS12_CIPHERS: [CipherInfo; TLS12_CIPHER_COUNT] = [
    CipherInfo {
        suite: rustls_rustcrypto::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
        name: "ECDHE-ECDSA-AES256-GCM-SHA384",
        protocol: "TLSv1.2",
        id: 0x0300_C02C,
        bits: 256,
        kx: "ECDH",
        au: "ECDSA",
        enc: "AESGCM(256)",
        symmetric: "aes-256-gcm",
        kea: "kx-ecdhe",
        auth: "auth-ecdsa",
        aliases: &[
            "ALL", "HIGH", "TLSv1.2", "kECDHE", "kEECDH", "ECDHE", "EECDH", "ECDH", "aECDSA",
            "ECDSA", "AES", "AES256", "AESGCM",
        ],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
        name: "ECDHE-RSA-AES256-GCM-SHA384",
        protocol: "TLSv1.2",
        id: 0x0300_C030,
        bits: 256,
        kx: "ECDH",
        au: "RSA",
        enc: "AESGCM(256)",
        symmetric: "aes-256-gcm",
        kea: "kx-ecdhe",
        auth: "auth-rsa",
        aliases: &[
            "ALL", "HIGH", "TLSv1.2", "kECDHE", "kEECDH", "ECDHE", "EECDH", "ECDH", "aRSA", "AES",
            "AES256", "AESGCM",
        ],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
        name: "ECDHE-ECDSA-CHACHA20-POLY1305",
        protocol: "TLSv1.2",
        id: 0x0300_CCA9,
        bits: 256,
        kx: "ECDH",
        au: "ECDSA",
        enc: "CHACHA20/POLY1305(256)",
        symmetric: "chacha20-poly1305",
        kea: "kx-ecdhe",
        auth: "auth-ecdsa",
        aliases: &[
            "ALL", "HIGH", "TLSv1.2", "kECDHE", "kEECDH", "ECDHE", "EECDH", "ECDH", "aECDSA",
            "ECDSA", "CHACHA20",
        ],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
        name: "ECDHE-RSA-CHACHA20-POLY1305",
        protocol: "TLSv1.2",
        id: 0x0300_CCA8,
        bits: 256,
        kx: "ECDH",
        au: "RSA",
        enc: "CHACHA20/POLY1305(256)",
        symmetric: "chacha20-poly1305",
        kea: "kx-ecdhe",
        auth: "auth-rsa",
        aliases: &[
            "ALL", "HIGH", "TLSv1.2", "kECDHE", "kEECDH", "ECDHE", "EECDH", "ECDH", "aRSA",
            "CHACHA20",
        ],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        name: "ECDHE-ECDSA-AES128-GCM-SHA256",
        protocol: "TLSv1.2",
        id: 0x0300_C02B,
        bits: 128,
        kx: "ECDH",
        au: "ECDSA",
        enc: "AESGCM(128)",
        symmetric: "aes-128-gcm",
        kea: "kx-ecdhe",
        auth: "auth-ecdsa",
        aliases: &[
            "ALL", "HIGH", "TLSv1.2", "kECDHE", "kEECDH", "ECDHE", "EECDH", "ECDH", "aECDSA",
            "ECDSA", "AES", "AES128", "AESGCM",
        ],
    },
    CipherInfo {
        suite: rustls_rustcrypto::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
        name: "ECDHE-RSA-AES128-GCM-SHA256",
        protocol: "TLSv1.2",
        id: 0x0300_C02F,
        bits: 128,
        kx: "ECDH",
        au: "RSA",
        enc: "AESGCM(128)",
        symmetric: "aes-128-gcm",
        kea: "kx-ecdhe",
        auth: "auth-rsa",
        aliases: &[
            "ALL", "HIGH", "TLSv1.2", "kECDHE", "kEECDH", "ECDHE", "EECDH", "ECDH", "aRSA", "AES",
            "AES128", "AESGCM",
        ],
    },
];

/// CPython 3.12's `PY_SSL_DEFAULT_CIPHER_STRING`.
pub(crate) const DEFAULT_CIPHER_STRING: &str =
    "@SECLEVEL=2:ECDH+AESGCM:ECDH+CHACHA20:ECDH+AES:DHE+AES:!aNULL:!eNULL:!aDSS:!SHA1:!AESCCM";

fn cipher_matches(cipher: &CipherInfo, word: &str) -> bool {
    !word.is_empty() && (cipher.name == word || cipher.aliases.contains(&word))
}

/// Evaluates an OpenSSL cipher string over the TLS 1.2 suites rustls
/// implements, following `ssl_cipher_process_rulestr`: rules separated by
/// `:`, ` `, `,` or `;`; `+` inside a rule intersects; prefixes `!` (kill
/// for good), `-` (remove), `+` (move to the end); `@STRENGTH` sorts by key
/// size, `@SECLEVEL=0..=5` updates the security level, and other `@` commands
/// are ignored; `DEFAULT` only counts first. Words OpenSSL knows but no
/// implemented suite matches select nothing.
///
/// Returns `None` on an invalid `@SECLEVEL` argument; otherwise returns the
/// selected suite indices (possibly empty) and any parsed security level.
pub(crate) fn evaluate_cipher_string(spec: &str) -> Option<(Vec<usize>, Option<i64>)> {
    const SEPARATORS: [char; 4] = [':', ' ', ',', ';'];
    let mut active: Vec<usize> = Vec::new();
    let mut killed = [false; TLS12_CIPHER_COUNT];
    let mut seclevel: Option<i64> = None;
    let mut rules = spec;
    if let Some(after) = spec.strip_prefix("DEFAULT")
        && (after.is_empty() || after.starts_with(SEPARATORS))
    {
        active.extend(0..TLS12_CIPHER_COUNT);
        rules = after;
    }
    for token in rules.split(SEPARATORS).filter(|t| !t.is_empty()) {
        if let Some(command) = token.strip_prefix('@') {
            if command == "STRENGTH" {
                active.sort_by_key(|&i| std::cmp::Reverse(TLS12_CIPHERS[i].bits));
            } else if let Some(val) = command.strip_prefix("SECLEVEL=") {
                let level: i64 = val.parse().ok()?;
                if !(0..=5).contains(&level) {
                    return None;
                }
                seclevel = Some(level);
            }
            continue;
        }
        let (op, rule) = match token.as_bytes()[0] {
            op @ (b'!' | b'-' | b'+') => (op, &token[1..]),
            _ => (b'a', token),
        };
        let selected: Vec<usize> = (0..TLS12_CIPHER_COUNT)
            .filter(|&i| {
                rule.split('+')
                    .all(|word| cipher_matches(&TLS12_CIPHERS[i], word))
            })
            .collect();
        match op {
            b'!' => {
                for &i in &selected {
                    killed[i] = true;
                }
                active.retain(|i| !selected.contains(i));
            }
            b'-' => active.retain(|i| !selected.contains(i)),
            b'+' => {
                let (moved, kept): (Vec<usize>, Vec<usize>) =
                    active.iter().copied().partition(|i| selected.contains(i));
                active = kept;
                active.extend(moved);
            }
            _ => {
                for i in selected {
                    if !killed[i] && !active.contains(&i) {
                        active.push(i);
                    }
                }
            }
        }
    }
    Some((active, seclevel))
}

/// What `SSLContext.set_ecdh_curve(name)` does with an OpenSSL curve short
/// name: `None` for names `OBJ_sn2nid` + `SSL_CTX_set1_groups` reject, else
/// the rustls group to pin (`Some(None)` for valid TLS groups rustls lacks,
/// which leave the default groups in place).
pub(crate) fn ecdh_curve_group(name: &[u8]) -> Option<Option<NamedGroup>> {
    match name {
        b"prime256v1" => Some(Some(NamedGroup::secp256r1)),
        b"secp384r1" => Some(Some(NamedGroup::secp384r1)),
        b"X25519" => Some(Some(NamedGroup::X25519)),
        b"secp521r1" | b"X448" | b"secp224r1" | b"secp256k1" | b"secp224k1" | b"secp192k1"
        | b"prime192v1" | b"secp160k1" | b"secp160r1" | b"secp160r2" | b"brainpoolP256r1"
        | b"brainpoolP384r1" | b"brainpoolP512r1" | b"sect163k1" | b"sect163r1" | b"sect163r2"
        | b"sect193r1" | b"sect193r2" | b"sect233k1" | b"sect233r1" | b"sect239k1"
        | b"sect283k1" | b"sect283r1" | b"sect409k1" | b"sect409r1" | b"sect571k1"
        | b"sect571r1" | b"ffdhe2048" | b"ffdhe3072" | b"ffdhe4096" | b"ffdhe6144"
        | b"ffdhe8192" => Some(None),
        _ => None,
    }
}

// ── Locking, time, hex and hashing helpers ───────────────────────────────────

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
}

fn hex_decode(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

fn sha256(data: &[u8]) -> Vec<u8> {
    let hash = match rustls_rustcrypto::TLS13_AES_128_GCM_SHA256 {
        SupportedCipherSuite::Tls13(suite) => suite.common.hash_provider,
        SupportedCipherSuite::Tls12(suite) => suite.common.hash_provider,
    };
    hash.hash(data).as_ref().to_vec()
}

/// 32 random bytes, the size of OpenSSL session ids.
pub(crate) fn random_session_id() -> Result<Vec<u8>> {
    session_id_with(getrandom::getrandom)
}

/// A failed CSPRNG is an `OSError`, never an all-zero (guessable) id.
fn session_id_with(
    fill: impl FnOnce(&mut [u8]) -> std::result::Result<(), getrandom::Error>,
) -> Result<Vec<u8>> {
    let mut id = vec![0u8; 32];
    fill(&mut id).map_err(|e| PyError::named("OSError", format!("getrandom failed: {e}")))?;
    Ok(id)
}

/// An `OSError` for a failed C `fopen()`: CPython opens keylog and DH
/// parameter files through the C runtime, whose errors are errno-based
/// (`[Errno 2] No such file or directory`) even on Windows.
pub(crate) fn crt_io_error(err: &io::Error, filename: &str) -> PyError {
    PyError::from_crt_io_error(err, Some(filename))
}

// ── Key log (SSLContext.keylog_filename) ─────────────────────────────────────

#[cfg(windows)]
const KEYLOG_NEWLINE: &str = "\r\n";
#[cfg(not(windows))]
const KEYLOG_NEWLINE: &str = "\n";

/// NSS key log writer behind `SSLContext.keylog_filename`, writing the
/// lines OpenSSL's keylog callback produces (text mode, so CRLF on Windows).
pub(crate) struct KeyLogSink {
    file: Mutex<fs::File>,
}

impl fmt::Debug for KeyLogSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyLogSink")
    }
}

impl KeyLogSink {
    /// Opens `path` for appending and writes CPython's header line. CPython
    /// writes it when `ftell()` of the fresh append stream is 0: every time
    /// under the Windows CRT, only for an empty file elsewhere.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        let empty = file.metadata().map(|m| m.len() == 0).unwrap_or(true);
        if cfg!(windows) || empty {
            file.write_all(
                format!("# TLS secrets log file, generated by OpenSSL / Python{KEYLOG_NEWLINE}")
                    .as_bytes(),
            )?;
        }
        Ok(Self {
            file: Mutex::new(file),
        })
    }
}

impl KeyLog for KeyLogSink {
    fn log(&self, label: &str, client_random: &[u8], secret: &[u8]) {
        let mut line =
            String::with_capacity(label.len() + 2 * (client_random.len() + secret.len()) + 4);
        line.push_str(label);
        line.push(' ');
        push_hex(&mut line, client_random);
        line.push(' ');
        push_hex(&mut line, secret);
        line.push_str(KEYLOG_NEWLINE);
        let _ = lock(&self.file).write_all(line.as_bytes());
    }
}

// ── Sessions and tickets ─────────────────────────────────────────────────────

/// OpenSSL's default session timeout and ticket lifetime hint, in seconds.
pub(crate) const SESSION_TIMEOUT: i64 = 7200;
const MAX_STORED_TICKETS: usize = 1024;

/// Server-side session tickets. Each ticket is a random handle for the
/// session state kept here, valid for repeated resumption like OpenSSL's
/// stateless tickets, with OpenSSL's 7200 s lifetime hint.
pub(crate) struct TicketStore {
    enabled: bool,
    tickets: Mutex<VecDeque<(Vec<u8>, Vec<u8>)>>,
}

impl fmt::Debug for TicketStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TicketStore")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl TicketStore {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            tickets: Mutex::new(VecDeque::new()),
        }
    }
}

impl ProducesTickets for TicketStore {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn lifetime(&self) -> u32 {
        SESSION_TIMEOUT as u32
    }

    fn encrypt(&self, plain: &[u8]) -> Option<Vec<u8>> {
        let handle = random_session_id().ok()?;
        let mut tickets = lock(&self.tickets);
        if tickets.len() >= MAX_STORED_TICKETS {
            tickets.pop_front();
        }
        tickets.push_back((handle.clone(), plain.to_vec()));
        Some(handle)
    }

    fn decrypt(&self, cipher: &[u8]) -> Option<Vec<u8>> {
        lock(&self.tickets)
            .iter()
            .find(|(handle, _)| handle.as_slice() == cipher)
            .map(|(_, plain)| plain.clone())
    }
}

/// A client session rustls can resume.
#[derive(Debug)]
pub(crate) enum ResumableSession {
    Tls12(Tls12ClientSessionValue),
    Tls13(Tls13ClientSessionValue),
}

/// The state behind one `SSLSession` object.
pub(crate) struct SessionSlot {
    pub(crate) id: Vec<u8>,
    pub(crate) time: i64,
    pub(crate) timeout: i64,
    pub(crate) ticket_lifetime_hint: i64,
    pub(crate) has_ticket: bool,
    /// The `SSLContext` the session belongs to.
    pub(crate) context_id: u64,
    resumable: Mutex<Option<ResumableSession>>,
}

/// The value of `field: value` in a derived `Debug` rendering, for the
/// session fields rustls keeps private (ticket bytes, lifetime, session id).
fn debug_field<'a>(debug: &'a str, field: &str) -> Option<&'a str> {
    let key = format!(" {field}: ");
    let start = debug.find(&key)? + key.len();
    let rest = &debug[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(rest.len());
    Some(&rest[..end])
}

impl SessionSlot {
    /// A session without resumption data: the server's view of a connection,
    /// or a TLS 1.3 client's before the server sent a ticket.
    pub(crate) fn without_ticket(context_id: u64, id: Vec<u8>) -> Self {
        Self {
            id,
            time: unix_now(),
            timeout: SESSION_TIMEOUT,
            ticket_lifetime_hint: 0,
            has_ticket: false,
            context_id,
            resumable: Mutex::new(None),
        }
    }

    fn from_resumable(context_id: u64, value: ResumableSession) -> Self {
        let debug = format!("{value:?}");
        let ticket = debug_field(&debug, "ticket")
            .map(hex_decode)
            .unwrap_or_default();
        let lifetime = debug_field(&debug, "lifetime_secs")
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        // OpenSSL names a ticket-based session by the SHA-256 of the ticket.
        let id = if ticket.is_empty() {
            debug_field(&debug, "session_id")
                .map(hex_decode)
                .unwrap_or_default()
        } else {
            sha256(&ticket)
        };
        Self {
            id,
            time: unix_now(),
            timeout: SESSION_TIMEOUT,
            ticket_lifetime_hint: lifetime,
            has_ticket: !ticket.is_empty(),
            context_id,
            resumable: Mutex::new(Some(value)),
        }
    }

    /// The value to offer for resumption. TLS 1.2 sessions can be offered
    /// repeatedly; a TLS 1.3 ticket can be handed to rustls only once.
    fn resumption_value(&self) -> Option<ResumableSession> {
        let mut slot = lock(&self.resumable);
        match slot.as_ref()? {
            ResumableSession::Tls12(value) => Some(ResumableSession::Tls12(value.clone())),
            ResumableSession::Tls13(_) => slot.take(),
        }
    }
}

/// Per-connection client session store: offers the session set through
/// `SSLSocket.session` / `wrap_*(session=)` and records the ones the server
/// issues, newest last (`SSL_get1_session`).
pub(crate) struct ConnSessionStore {
    context_id: u64,
    seed: Mutex<Option<ResumableSession>>,
    latest: Mutex<Option<Arc<SessionSlot>>>,
    kx_hint: Mutex<Option<NamedGroup>>,
}

impl fmt::Debug for ConnSessionStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnSessionStore")
            .field("context_id", &self.context_id)
            .finish_non_exhaustive()
    }
}

impl ConnSessionStore {
    pub(crate) fn new(context_id: u64, seed: Option<&SessionSlot>) -> Self {
        Self {
            context_id,
            seed: Mutex::new(seed.and_then(SessionSlot::resumption_value)),
            latest: Mutex::new(None),
            kx_hint: Mutex::new(None),
        }
    }

    pub(crate) fn latest(&self) -> Option<Arc<SessionSlot>> {
        lock(&self.latest).clone()
    }

    fn record(&self, value: ResumableSession) {
        let slot = SessionSlot::from_resumable(self.context_id, value);
        *lock(&self.latest) = Some(Arc::new(slot));
    }
}

impl ClientSessionStore for ConnSessionStore {
    fn set_kx_hint(&self, _server_name: ServerName<'static>, group: NamedGroup) {
        *lock(&self.kx_hint) = Some(group);
    }

    fn kx_hint(&self, _server_name: &ServerName<'_>) -> Option<NamedGroup> {
        *lock(&self.kx_hint)
    }

    fn set_tls12_session(&self, _server_name: ServerName<'static>, value: Tls12ClientSessionValue) {
        self.record(ResumableSession::Tls12(value));
    }

    fn tls12_session(&self, _server_name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        match lock(&self.seed).as_ref() {
            Some(ResumableSession::Tls12(value)) => Some(value.clone()),
            _ => None,
        }
    }

    fn remove_tls12_session(&self, _server_name: &ServerName<'static>) {
        let mut seed = lock(&self.seed);
        if matches!(*seed, Some(ResumableSession::Tls12(_))) {
            *seed = None;
        }
    }

    fn insert_tls13_ticket(
        &self,
        _server_name: ServerName<'static>,
        value: Tls13ClientSessionValue,
    ) {
        self.record(ResumableSession::Tls13(value));
    }

    fn take_tls13_ticket(
        &self,
        _server_name: &ServerName<'static>,
    ) -> Option<Tls13ClientSessionValue> {
        let mut seed = lock(&self.seed);
        match seed.take() {
            Some(ResumableSession::Tls13(value)) => Some(value),
            other => {
                *seed = other;
                None
            }
        }
    }
}

/// `SSLSocket.session_reused`: whether the handshake resumed a session.
pub(crate) fn session_reused(conn: &Connection) -> bool {
    conn.handshake_kind() == Some(rustls::HandshakeKind::Resumed)
}

/// `get_channel_binding('tls-unique')`. rustls keeps the Finished messages
/// private, so the binding is exported keying material of the same length
/// (12 bytes on TLS 1.2, the suite hash size on TLS 1.3); both peers derive
/// the same value, unique per connection.
pub(crate) fn tls_unique_binding(conn: &Connection) -> Option<Vec<u8>> {
    if conn.is_handshaking() {
        return None;
    }
    let len = match conn.negotiated_cipher_suite()? {
        SupportedCipherSuite::Tls12(_) => 12,
        SupportedCipherSuite::Tls13(suite) => suite.common.hash_provider.output_len(),
    };
    conn.export_keying_material(vec![0u8; len], b"EXPORTER-PyRust-tls-unique", None)
        .ok()
}

// ── DH parameters (SSLContext.load_dh_params) ────────────────────────────────

/// Why `PEM_read_DHparams` rejected a file.
pub(crate) enum DhParamsError {
    /// `[PEM: NO_START_LINE] no start line`.
    NoStartLine,
    /// `[PEM: BAD_END_LINE] bad end line`.
    BadEndLine,
    /// `[PEM: BAD_BASE64_DECODE] bad base64 decode`.
    BadBase64,
    /// `[PEM] ASN1 lib`.
    Asn1,
    /// An empty body: OpenSSL leaves no error on the queue.
    Empty,
}

/// One DER TLV at `pos`: `(tag, content start, content end)`.
fn der_tlv(der: &[u8], pos: usize) -> Option<(u8, usize, usize)> {
    let tag = *der.get(pos)?;
    let first = *der.get(pos + 1)?;
    let (len, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | usize::from(*der.get(pos + 2 + i)?);
        }
        (len, 2 + n)
    };
    let start = pos + header;
    let end = start.checked_add(len)?;
    (end <= der.len()).then_some((tag, start, end))
}

/// `DHparameter ::= SEQUENCE { prime INTEGER, base INTEGER,
/// privateValueLength INTEGER OPTIONAL }`.
fn is_dh_parameter_der(der: &[u8]) -> bool {
    let Some((0x30, start, end)) = der_tlv(der, 0) else {
        return false;
    };
    if end != der.len() {
        return false;
    }
    let mut pos = start;
    let mut integers = 0;
    while pos < end {
        match der_tlv(der, pos) {
            Some((0x02, s, e)) if e > s && e <= end => {
                integers += 1;
                pos = e;
            }
            _ => return false,
        }
    }
    (2..=3).contains(&integers)
}

/// Checks a DH parameters PEM file the way `PEM_read_DHparams` reads it.
pub(crate) fn validate_dh_params_pem(data: &[u8]) -> std::result::Result<(), DhParamsError> {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines().map(str::trim);
    let label = loop {
        let Some(line) = lines.next() else {
            return Err(DhParamsError::NoStartLine);
        };
        if let Some(label) = line
            .strip_prefix("-----BEGIN ")
            .and_then(|rest| rest.strip_suffix("-----"))
            && matches!(label, "DH PARAMETERS" | "X9.42 DH PARAMETERS")
        {
            break label;
        }
    };
    let footer = format!("-----END {label}-----");
    let mut body = String::new();
    let mut closed = false;
    for line in lines {
        if line == footer {
            closed = true;
            break;
        }
        body.push_str(line);
    }
    if !closed {
        return Err(DhParamsError::BadEndLine);
    }
    if body.is_empty() {
        return Err(DhParamsError::Empty);
    }
    let der = base64_decode(&body).map_err(|_| DhParamsError::BadBase64)?;
    if is_dh_parameter_der(&der) {
        Ok(())
    } else {
        Err(DhParamsError::Asn1)
    }
}

// ── TLS alerts and the server accept phase ───────────────────────────────────

/// A fatal TLS alert record (used before a connection exists to send it).
pub(crate) fn fatal_alert_record(description: u8) -> [u8; 7] {
    [0x15, 0x03, 0x03, 0x00, 0x02, 0x02, description]
}

/// OpenSSL's `SSL_R_*` reason (`SSL_AD_REASON_OFFSET + description`) for a
/// fatal alert received from the peer.
fn alert_reason(description: u8) -> Option<(&'static str, &'static str)> {
    Some(match description {
        10 => (
            "SSLV3_ALERT_UNEXPECTED_MESSAGE",
            "sslv3 alert unexpected message",
        ),
        20 => ("SSLV3_ALERT_BAD_RECORD_MAC", "sslv3 alert bad record mac"),
        21 => (
            "TLSV1_ALERT_DECRYPTION_FAILED",
            "tlsv1 alert decryption failed",
        ),
        22 => ("TLSV1_ALERT_RECORD_OVERFLOW", "tlsv1 alert record overflow"),
        30 => (
            "SSLV3_ALERT_DECOMPRESSION_FAILURE",
            "sslv3 alert decompression failure",
        ),
        40 => (
            "SSLV3_ALERT_HANDSHAKE_FAILURE",
            "sslv3 alert handshake failure",
        ),
        41 => ("SSLV3_ALERT_NO_CERTIFICATE", "sslv3 alert no certificate"),
        42 => ("SSLV3_ALERT_BAD_CERTIFICATE", "sslv3 alert bad certificate"),
        43 => (
            "SSLV3_ALERT_UNSUPPORTED_CERTIFICATE",
            "sslv3 alert unsupported certificate",
        ),
        44 => (
            "SSLV3_ALERT_CERTIFICATE_REVOKED",
            "sslv3 alert certificate revoked",
        ),
        45 => (
            "SSLV3_ALERT_CERTIFICATE_EXPIRED",
            "sslv3 alert certificate expired",
        ),
        46 => (
            "SSLV3_ALERT_CERTIFICATE_UNKNOWN",
            "sslv3 alert certificate unknown",
        ),
        47 => (
            "SSLV3_ALERT_ILLEGAL_PARAMETER",
            "sslv3 alert illegal parameter",
        ),
        48 => ("TLSV1_ALERT_UNKNOWN_CA", "tlsv1 alert unknown ca"),
        49 => ("TLSV1_ALERT_ACCESS_DENIED", "tlsv1 alert access denied"),
        50 => ("TLSV1_ALERT_DECODE_ERROR", "tlsv1 alert decode error"),
        51 => ("TLSV1_ALERT_DECRYPT_ERROR", "tlsv1 alert decrypt error"),
        60 => (
            "TLSV1_ALERT_EXPORT_RESTRICTION",
            "tlsv1 alert export restriction",
        ),
        70 => (
            "TLSV1_ALERT_PROTOCOL_VERSION",
            "tlsv1 alert protocol version",
        ),
        71 => (
            "TLSV1_ALERT_INSUFFICIENT_SECURITY",
            "tlsv1 alert insufficient security",
        ),
        80 => ("TLSV1_ALERT_INTERNAL_ERROR", "tlsv1 alert internal error"),
        86 => (
            "TLSV1_ALERT_INAPPROPRIATE_FALLBACK",
            "tlsv1 alert inappropriate fallback",
        ),
        90 => ("TLSV1_ALERT_USER_CANCELLED", "tlsv1 alert user cancelled"),
        100 => (
            "TLSV1_ALERT_NO_RENEGOTIATION",
            "tlsv1 alert no renegotiation",
        ),
        109 => (
            "TLSV13_ALERT_MISSING_EXTENSION",
            "tlsv13 alert missing extension",
        ),
        110 => ("TLSV1_UNSUPPORTED_EXTENSION", "tlsv1 unsupported extension"),
        111 => (
            "TLSV1_CERTIFICATE_UNOBTAINABLE",
            "tlsv1 certificate unobtainable",
        ),
        112 => ("TLSV1_UNRECOGNIZED_NAME", "tlsv1 unrecognized name"),
        113 => (
            "TLSV1_BAD_CERTIFICATE_STATUS_RESPONSE",
            "tlsv1 bad certificate status response",
        ),
        114 => (
            "TLSV1_BAD_CERTIFICATE_HASH_VALUE",
            "tlsv1 bad certificate hash value",
        ),
        115 => (
            "TLSV1_ALERT_UNKNOWN_PSK_IDENTITY",
            "tlsv1 alert unknown psk identity",
        ),
        116 => (
            "TLSV13_ALERT_CERTIFICATE_REQUIRED",
            "tlsv13 alert certificate required",
        ),
        120 => (
            "TLSV1_ALERT_NO_APPLICATION_PROTOCOL",
            "tlsv1 alert no application protocol",
        ),
        _ => return None,
    })
}

/// `[SSL: NO_SHARED_CIPHER] no shared cipher`: what a server without a
/// certificate reports for a ClientHello (answering it with a
/// `handshake_failure` alert).
pub(crate) fn no_shared_cipher_error(interp: &mut Interpreter) -> PyError {
    raise_ssl_error(
        interp,
        "SSLError",
        SSL_ERROR_SSL,
        "NO_SHARED_CIPHER",
        "no shared cipher",
    )
}

/// A failed accept step. `fatal` failures end the handshake; the others
/// (`SSLWantReadError`, socket timeouts) can be retried.
pub(crate) struct AcceptError {
    pub(crate) error: PyError,
    pub(crate) fatal: bool,
}

impl AcceptError {
    fn fatal(error: PyError) -> Self {
        Self { error, fatal: true }
    }

    fn retry(error: PyError) -> Self {
        Self {
            error,
            fatal: false,
        }
    }
}

fn accept_failure(
    interp: &mut Interpreter,
    err: &rustls::Error,
    mut alert: rustls::server::AcceptedAlert,
) -> (PyError, Vec<u8>) {
    let mut out = Vec::new();
    let _ = alert.write_all(&mut out);
    (rustls_err_to_py(interp, err), out)
}

/// Turns an [`Accepted`] ClientHello into a live server [`Connection`],
/// returning any fatal alert bytes rustls generated on failure.
pub(crate) fn finish_server_accept(
    interp: &mut Interpreter,
    accepted: Accepted,
    config: Arc<ServerConfig>,
) -> std::result::Result<Connection, (PyError, Vec<u8>)> {
    match accepted.into_connection(config) {
        Ok(conn) => Ok(Connection::Server(conn)),
        Err((err, alert)) => Err(accept_failure(interp, &err, alert)),
    }
}

/// Feeds a server's incoming MemoryBIO to `acceptor` until it holds a whole
/// ClientHello. On a protocol error the alert rustls produced is queued on
/// `outgoing`.
pub(crate) fn bio_accept(
    interp: &mut Interpreter,
    acceptor: &mut Acceptor,
    incoming: &Rc<RefCell<MemoryBioInner>>,
    outgoing: &Rc<RefCell<MemoryBioInner>>,
) -> std::result::Result<Accepted, AcceptError> {
    loop {
        match acceptor.accept() {
            Ok(Some(accepted)) => return Ok(accepted),
            Ok(None) => {}
            Err((err, alert)) => {
                let (py_err, alert_bytes) = accept_failure(interp, &err, alert);
                outgoing.borrow_mut().write_bytes(&alert_bytes);
                return Err(AcceptError::fatal(py_err));
            }
        }
        let chunk = incoming.borrow_mut().read_bytes(None);
        if chunk.is_empty() {
            if incoming.borrow().is_eof() {
                return Err(AcceptError::fatal(raise_ssl_eof(
                    interp,
                    "EOF occurred in violation of protocol",
                )));
            }
            return Err(AcceptError::retry(raise_want_read(interp)));
        }
        let mut cursor = Cursor::new(&chunk);
        while (cursor.position() as usize) < chunk.len() {
            match acceptor.read_tls(&mut cursor) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(AcceptError::fatal(raise_ssl_error(
                        interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "TLS_READ_ERROR",
                        &e.to_string(),
                    )));
                }
            }
        }
        let pos = cursor.position() as usize;
        if pos < chunk.len() {
            let mut inc = incoming.borrow_mut();
            for &b in chunk[pos..].iter().rev() {
                inc.buf.push_front(b);
            }
        }
    }
}

/// Writes raw bytes (an alert record) to a socket, ignoring failures: the
/// peer may already be gone.
pub(crate) fn sock_send_raw(handle: &Value, data: &[u8]) {
    let mut written = 0usize;
    while written < data.len() {
        match super::_socket::handle_write_raw(handle, &data[written..]) {
            Ok(0) | Err(_) => return,
            Ok(n) => written += n,
        }
    }
}

/// Socket counterpart of [`bio_accept`].
pub(crate) fn sock_accept(
    interp: &mut Interpreter,
    acceptor: &mut Acceptor,
    handle: &Value,
) -> std::result::Result<Accepted, AcceptError> {
    loop {
        match acceptor.accept() {
            Ok(Some(accepted)) => return Ok(accepted),
            Ok(None) => {}
            Err((err, alert)) => {
                let (py_err, alert_bytes) = accept_failure(interp, &err, alert);
                sock_send_raw(handle, &alert_bytes);
                return Err(AcceptError::fatal(py_err));
            }
        }
        let mut wire = [0u8; 16384];
        let n = super::_socket::handle_read_raw(handle, &mut wire)
            .map_err(|e| AcceptError::retry(map_sock_io_err(interp, handle, &e, true)))?;
        if n == 0 {
            return Err(AcceptError::fatal(raise_ssl_eof(
                interp,
                "EOF occurred in violation of protocol",
            )));
        }
        let mut cursor = Cursor::new(&wire[..n]);
        while (cursor.position() as usize) < n {
            match acceptor.read_tls(&mut cursor) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    return Err(AcceptError::fatal(raise_ssl_error(
                        interp,
                        "SSLError",
                        SSL_ERROR_SSL,
                        "TLS_READ_ERROR",
                        &e.to_string(),
                    )));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webpki_roots_are_only_a_fallback_for_an_empty_os_store() {
        let mut ctx = SslContextState::new(PROTOCOL_TLS_CLIENT).unwrap();
        ctx.add_native_certs(vec![CertificateDer::from(vec![1, 2, 3])]);
        assert!(!ctx.use_webpki_roots);
        assert_eq!(ctx.ca_certs.len(), 1);

        let mut empty = SslContextState::new(PROTOCOL_TLS_CLIENT).unwrap();
        empty.add_native_certs(Vec::new());
        assert!(empty.use_webpki_roots);
        assert!(empty.build_root_store().roots.len() >= webpki_roots::TLS_SERVER_ROOTS.len());
    }

    #[test]
    fn session_id_propagates_csprng_failure() {
        let err = session_id_with(|_| Err(getrandom::Error::UNSUPPORTED)).unwrap_err();
        assert!(err.to_string().contains("OSError"), "{err}");
        assert_eq!(random_session_id().unwrap().len(), 32);
    }
}
