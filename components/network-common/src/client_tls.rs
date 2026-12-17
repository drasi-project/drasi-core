// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Client TLS settings ([`ClientTls`]) shared by every outbound connection
//! (the PostgreSQL, MySQL and SQL Server sources and reactions, and the HTTP and
//! gRPC reactions), and rustls client connections for database protocols that
//! upgrade an open socket (PostgreSQL, MySQL).
//!
//! Every configuration passes the ring provider explicitly: a plugin library
//! has no process-level default provider (issue #781). Server certificates
//! are checked against the operating system's trust store plus any
//! configured CA certificates.
//!
//! **Settings.** Every component publishes the same three top-level fields,
//! with the same meaning and limits: [`CA_PEM`], [`CLIENT_CERTIFICATE_PEM`]
//! and the secret [`CLIENT_PRIVATE_KEY_PEM`] (mutual TLS; not offered by SQL
//! Server, whose driver cannot present a client certificate). Each PEM value
//! is at most [`MAX_PEM_BYTES`].
//!
//! **Mode.** The PostgreSQL and MySQL sources, bootstrap providers and reactions
//! share one `sslMode` setting ([`TlsMode`]: `disable`, `prefer`,
//! `require`). The sources and bootstrap providers default to `require`, or
//! `prefer` for a loopback host ([`TlsMode::default_for_host`]); the
//! reactions default to `require` and refuse `prefer`, which would silently
//! send data unencrypted. SQL Server keeps its
//! own `encryption` setting and HTTP and gRPC the URL scheme. When a
//! connection uses TLS, [`ServerVerification::Full`] (the default) checks the
//! chain and the host name; only an explicit `tlsVerify`
//! ([`ServerVerification`], offered by MySQL) weakens it.

use crate::config::SecretString;
use crate::config::MAX_PEM_BYTES;
use anyhow::{Context, Result};
use drasi_contracts::{ChangeClass, ConfigurationRefusal, RefusesSetting};
use drasi_plugin_sdk::{config::Field, config::ValueType};
use rustls::{
    client::{
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        WebPkiServerVerifier,
    },
    crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{
        pem::PemObject, CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime,
    },
    CertificateError, ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{client::TlsStream, TlsConnector};

/// The configuration key of the trusted CA certificates.
pub const CA_PEM: &str = "tlsCaPem";
/// The configuration key of the client certificate chain (mutual TLS).
pub const CLIENT_CERTIFICATE_PEM: &str = "tlsClientCertificatePem";
/// The configuration key of the client certificate's private key (secret).
pub const CLIENT_PRIVATE_KEY_PEM: &str = "tlsClientPrivateKeyPem";

/// Whether a PostgreSQL or MySQL connection uses TLS: the `sslMode`
/// setting, with the same three values for every component. Each component
/// documents its own default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TlsMode {
    /// Plaintext.
    Disable,
    /// TLS when the server offers it, plaintext when it does not. A TLS
    /// connection is verified as with `require`.
    Prefer,
    /// TLS; a server that does not offer it is refused. Verifies the
    /// certificate chain and the host name ([`ServerVerification::Full`]).
    Require,
}

impl TlsMode {
    /// The configuration key.
    pub const KEY: &'static str = "sslMode";

    /// Whether the connection may use TLS.
    pub fn uses_tls(self) -> bool {
        self != Self::Disable
    }

    /// The `sslMode` of a connection to `host` that does not write one:
    /// `require`, or `prefer` when `host` is `localhost` or a loopback
    /// address. A remote server without TLS needs `disable` (or `prefer`)
    /// written.
    pub fn default_for_host(host: &str) -> Self {
        if crate::config::is_loopback_host(host) {
            Self::Prefer
        } else {
            Self::Require
        }
    }

    /// The published `sslMode` option, whose default is
    /// [`Self::default_for_host`]; `detail` (may be empty) is appended to
    /// the shared description. It is bound when a connection opens
    /// (`runtime`).
    pub fn option(detail: &str) -> Field {
        let description = "disable: plaintext. prefer: TLS when the server offers it, \
             plaintext otherwise. require: TLS, refused when the server does not offer it. A \
             TLS connection verifies the certificate chain and the host name.";
        let description = if detail.is_empty() {
            description.to_owned()
        } else {
            format!("{description} {detail}")
        };
        Field::new(Self::KEY, ValueType::String, false, &description)
            .default_description(
                "require; prefer when host is localhost or a loopback address. A remote server \
                 without TLS needs disable (or prefer) written.",
            )
            .allowed(
                [Self::Disable, Self::Prefer, Self::Require]
                    .map(|mode| serde_json::Value::from(mode.to_string())),
            )
            .change(ChangeClass::Runtime)
    }
}

impl std::fmt::Display for TlsMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Disable => "disable",
            Self::Prefer => "prefer",
            Self::Require => "require",
        })
    }
}

/// How much of the server's certificate a connection checks. Configured as
/// `tlsVerify` (`full`, `chain` or `none`) where a component offers it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServerVerification {
    /// Encrypt without checking the certificate or the host name.
    #[serde(rename = "none")]
    Skip,
    /// Checks the certificate chain, but not that it names the host.
    Chain,
    /// Checks the certificate chain and that it names the host. The default.
    #[default]
    Full,
}

/// A client certificate chain and its private key.
pub struct ClientIdentity {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

impl ServerVerification {
    /// The configuration key.
    pub const KEY: &'static str = "tlsVerify";

    /// The published `tlsVerify` option (default `full`), bound when a
    /// connection opens (`runtime`).
    pub fn option() -> Field {
        Field::new(
            Self::KEY,
            ValueType::String,
            false,
            "How a TLS connection checks the server certificate. full: the chain and the host \
             name. chain: the chain only. none: no check (encryption without authentication).",
        )
        .default("full")
        .allowed(["full", "chain", "none"].map(serde_json::Value::from))
        .change(ChangeClass::Runtime)
    }
}

impl ClientIdentity {
    /// Parses a PEM certificate chain and a PEM private key (PKCS#8, PKCS#1
    /// or SEC1).
    pub fn from_pem(certificate_pem: &str, key_pem: &str) -> Result<Self> {
        Ok(Self {
            chain: certificates(certificate_pem)?,
            key: PrivateKeyDer::from_pem_slice(key_pem.as_bytes())?,
        })
    }

    /// Parses a PEM certificate chain and a PEM PKCS#8 private key.
    pub fn from_pkcs8_pem(certificate_pem: &str, key_pem: &str) -> Result<Self> {
        Ok(Self {
            chain: certificates(certificate_pem)?,
            key: PrivatePkcs8KeyDer::from_pem_slice(key_pem.as_bytes())?.into(),
        })
    }
}

/// The client TLS settings of one outbound connection: CA certificates
/// trusted in addition to the default roots, and an optional client
/// certificate and key for mutual TLS. A component keeps the three values as
/// top-level configuration fields ([`CA_PEM`], [`CLIENT_CERTIFICATE_PEM`],
/// [`CLIENT_PRIVATE_KEY_PEM`]) and builds this value from them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientTls {
    pub ca_pem: Option<String>,
    pub certificate_pem: Option<String>,
    pub private_key_pem: Option<SecretString>,
}

impl ClientTls {
    /// Settings from borrowed configuration values.
    pub fn new(
        ca_pem: Option<&str>,
        certificate_pem: Option<&str>,
        private_key_pem: Option<&str>,
    ) -> Self {
        Self {
            ca_pem: ca_pem.map(str::to_owned),
            certificate_pem: certificate_pem.map(str::to_owned),
            private_key_pem: private_key_pem.map(SecretString::new),
        }
    }

    /// Checks every value the same way for every component: each is 1 to
    /// [`MAX_PEM_BYTES`] bytes without NUL (one terminal NUL, as some
    /// generated files end, is ignored); the CA value holds at least one
    /// certificate; the client certificate and key are configured together,
    /// parse, and form a usable identity.
    pub fn validate(&self) -> Result<()> {
        for (field, value) in self.values() {
            if let Some(value) = value {
                document(field, value)?;
            }
        }
        self.ca_certificates()?;
        if let Some(identity) = self.identity()? {
            client_config(ServerVerification::Skip, Vec::new(), Some(identity))
                .with_context(|| {
                    format!("{CLIENT_CERTIFICATE_PEM} and {CLIENT_PRIVATE_KEY_PEM} do not match")
                })
                .at_setting(CLIENT_PRIVATE_KEY_PEM)?;
        }
        Ok(())
    }

    /// Whether any setting is present.
    pub fn is_configured(&self) -> bool {
        self.values().into_iter().any(|(_, value)| value.is_some())
    }

    /// Whether a client certificate (mutual TLS) is configured.
    pub fn has_identity(&self) -> bool {
        self.certificate_pem.is_some() || self.private_key_pem.is_some()
    }

    /// The configured CA certificates; empty when none are configured.
    pub fn ca_certificates(&self) -> Result<Vec<CertificateDer<'static>>> {
        match &self.ca_pem {
            Some(pem) => certificates(document(CA_PEM, pem)?)
                .with_context(|| format!("{CA_PEM} holds no valid PEM certificate"))
                .at_setting(CA_PEM),
            None => Ok(Vec::new()),
        }
    }

    /// The configured client identity; `None` without one.
    pub fn identity(&self) -> Result<Option<ClientIdentity>> {
        match (&self.certificate_pem, &self.private_key_pem) {
            (None, None) => Ok(None),
            (Some(certificate), Some(key)) => {
                let chain = certificates(document(CLIENT_CERTIFICATE_PEM, certificate)?)
                    .with_context(|| {
                        format!("{CLIENT_CERTIFICATE_PEM} holds no valid PEM certificate")
                    })
                    .at_setting(CLIENT_CERTIFICATE_PEM)?;
                let key = PrivateKeyDer::from_pem_slice(
                    document(CLIENT_PRIVATE_KEY_PEM, key.expose())?.as_bytes(),
                )
                .with_context(|| format!("{CLIENT_PRIVATE_KEY_PEM} holds no valid PEM key"))
                .at_setting(CLIENT_PRIVATE_KEY_PEM)?;
                Ok(Some(ClientIdentity { chain, key }))
            }
            (Some(_), None) => Err(ConfigurationRefusal::at(
                CLIENT_PRIVATE_KEY_PEM,
                format!("{CLIENT_CERTIFICATE_PEM} and {CLIENT_PRIVATE_KEY_PEM} must be configured together"),
            )
            .into()),
            (None, Some(_)) => Err(ConfigurationRefusal::at(
                CLIENT_CERTIFICATE_PEM,
                format!("{CLIENT_CERTIFICATE_PEM} and {CLIENT_PRIVATE_KEY_PEM} must be configured together"),
            )
            .into()),
        }
    }

    /// A rustls configuration that trusts the system roots plus the
    /// configured CAs, verifies the server as `verification` says and
    /// presents the configured identity.
    pub fn client_config(&self, verification: ServerVerification) -> Result<ClientConfig> {
        client_config(verification, self.ca_certificates()?, self.identity()?)
    }

    /// The published declarations of the three fields, each bound when a
    /// connection opens (`runtime`). `condition` (empty, or a sentence such
    /// as "Requires sslMode require.") is appended to each description.
    /// Without `mutual`, only [`CA_PEM`] is declared.
    pub fn fields(condition: &str, mutual: bool) -> Vec<Field> {
        let describe = |text: &str| {
            if condition.is_empty() {
                text.to_owned()
            } else {
                format!("{text} {condition}")
            }
        };
        let mut fields = vec![Field::new(
            CA_PEM,
            ValueType::String,
            false,
            &describe(
                "PEM CA certificates trusted in addition to the default roots when verifying \
                 the server certificate (at most 256 KiB).",
            ),
        )
        .change(ChangeClass::Runtime)];
        if mutual {
            fields.push(
                Field::new(
                    CLIENT_CERTIFICATE_PEM,
                    ValueType::String,
                    false,
                    &describe(&format!(
                        "PEM client certificate chain presented for mutual TLS (at most 256 KiB). \
                     Requires {CLIENT_PRIVATE_KEY_PEM}."
                    )),
                )
                .change(ChangeClass::Runtime),
            );
            fields.push(
                Field::new(
                    CLIENT_PRIVATE_KEY_PEM,
                    ValueType::String,
                    false,
                    &describe(&format!(
                        "PEM private key (PKCS#8, PKCS#1 or SEC1) of {CLIENT_CERTIFICATE_PEM}."
                    )),
                )
                .secret()
                .change(ChangeClass::Runtime),
            );
        }
        fields
    }

    /// Which fields differ between two settings, by configuration key, for
    /// update planning.
    pub fn changes(current: &Self, proposed: &Self) -> [(&'static str, bool); 3] {
        [
            (CA_PEM, current.ca_pem != proposed.ca_pem),
            (
                CLIENT_CERTIFICATE_PEM,
                current.certificate_pem != proposed.certificate_pem,
            ),
            (
                CLIENT_PRIVATE_KEY_PEM,
                current.private_key_pem != proposed.private_key_pem,
            ),
        ]
    }

    fn values(&self) -> [(&'static str, Option<&str>); 3] {
        [
            (CA_PEM, self.ca_pem.as_deref()),
            (CLIENT_CERTIFICATE_PEM, self.certificate_pem.as_deref()),
            (
                CLIENT_PRIVATE_KEY_PEM,
                self.private_key_pem.as_ref().map(SecretString::expose),
            ),
        ]
    }
}

/// One checked PEM value, without a terminal NUL.
fn document<'a>(field: &str, value: &'a str) -> Result<&'a str> {
    ConfigurationRefusal::ensure(
        !value.is_empty() && value.len() <= MAX_PEM_BYTES,
        field,
        format!("{field} must be 1..={MAX_PEM_BYTES} bytes"),
    )?;
    let value = value.strip_suffix('\0').unwrap_or(value);
    ConfigurationRefusal::ensure(
        !value.contains('\0'),
        field,
        format!("{field} must not contain NUL"),
    )?;
    Ok(value)
}

/// The ring provider every client configuration uses.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Every certificate in a PEM document; a document without one is an error.
pub fn certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>> {
    let certificates =
        CertificateDer::pem_slice_iter(pem.as_bytes()).collect::<Result<Vec<_>, _>>()?;
    if certificates.is_empty() {
        return Err(rustls::pki_types::pem::Error::NoItemsFound.into());
    }
    Ok(certificates)
}

/// The operating system's trusted roots, loaded once per process.
static SYSTEM_ROOTS: LazyLock<Vec<CertificateDer<'static>>> = LazyLock::new(|| {
    let loaded = rustls_native_certs::load_native_certs();
    for error in &loaded.errors {
        log::warn!("Could not load a system root certificate: {error}");
    }
    loaded.certs
});

/// A client configuration that trusts the system roots plus `ca`, checks the
/// server as `verification` says and, when given, presents `identity`.
pub fn client_config(
    verification: ServerVerification,
    ca: Vec<CertificateDer<'static>>,
    identity: Option<ClientIdentity>,
) -> Result<ClientConfig> {
    let provider = provider();
    let builder = ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .context("TLS provider has no safe protocol versions")?;
    let verifier: Arc<dyn ServerCertVerifier> = match verification {
        ServerVerification::Skip => Arc::new(SkipVerification(provider)),
        ServerVerification::Chain | ServerVerification::Full => {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(SYSTEM_ROOTS.iter().cloned());
            for certificate in ca {
                roots.add(certificate).context("invalid CA certificate")?;
            }
            let webpki = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .context("no trusted root certificates; configure a CA certificate")?;
            if verification == ServerVerification::Chain {
                Arc::new(ChainVerification(webpki))
            } else {
                webpki
            }
        }
    };
    let builder = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    Ok(match identity {
        Some(identity) => builder
            .with_client_auth_cert(identity.chain, identity.key)
            .context("invalid TLS client certificate or key")?,
        None => builder.with_no_client_auth(),
    })
}

/// Runs the TLS handshake over `stream` for `host`. A rejected handshake is
/// reported as its `rustls::Error`.
pub async fn connect<S>(config: Arc<ClientConfig>, host: &str, stream: S) -> Result<TlsStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let name = ServerName::try_from(host.to_owned())
        .with_context(|| format!("invalid TLS server name {host:?}"))?;
    TlsConnector::from(config)
        .connect(name, stream)
        .await
        .map_err(|error| {
            match error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
            {
                Some(tls) => anyhow::Error::new(tls.clone()),
                None => error.into(),
            }
        })
}

/// Accepts any certificate; the handshake signatures are still checked.
#[derive(Debug)]
struct SkipVerification(Arc<CryptoProvider>);

impl ServerCertVerifier for SkipVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Checks the chain but accepts a certificate issued for another name. The
/// WebPKI verifier checks the name only after the chain, so a name mismatch
/// means the chain is valid.
#[derive(Debug)]
struct ChainVerification(Arc<WebPkiServerVerifier>);

impl ServerCertVerifier for ChainVerification {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self
            .0
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
        {
            Err(rustls::Error::InvalidCertificate(
                CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. },
            )) => Ok(ServerCertVerified::assertion()),
            result => result,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0
            .verify_tls12_signature(message, certificate, signature)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0
            .verify_tls13_signature(message, certificate, signature)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::testing::network::{self_signed, TestCa, Usage};

    fn certificate(name: &str) -> (String, String) {
        let certified = self_signed(&[name]);
        (certified.certificate, certified.private_key)
    }

    #[test]
    fn the_default_tls_mode_requires_tls_unless_the_host_is_loopback() {
        for host in [
            "localhost",
            "LOCALHOST",
            "127.0.0.1",
            "127.8.9.10",
            "::1",
            "[::1]",
        ] {
            assert_eq!(TlsMode::default_for_host(host), TlsMode::Prefer, "{host}");
        }
        for host in [
            "db.example",
            "10.0.0.5",
            "0.0.0.0",
            "::",
            "postgres",
            "localhost.example",
            "",
        ] {
            assert_eq!(TlsMode::default_for_host(host), TlsMode::Require, "{host}");
        }
    }

    #[test]
    fn tls_mode_and_verification_take_one_set_of_values() {
        for (value, mode) in [
            ("disable", TlsMode::Disable),
            ("prefer", TlsMode::Prefer),
            ("require", TlsMode::Require),
        ] {
            assert_eq!(
                serde_json::from_value::<TlsMode>(value.into()).unwrap(),
                mode
            );
            assert_eq!(serde_json::to_value(mode).unwrap(), value);
            assert_eq!(mode.to_string(), value);
        }
        for refused in [
            "disabled",
            "if_available",
            "require_verify_ca",
            "require_verify_full",
            "Require",
        ] {
            assert!(
                serde_json::from_value::<TlsMode>(refused.into()).is_err(),
                "{refused}"
            );
        }
        for (value, verification) in [
            ("full", ServerVerification::Full),
            ("chain", ServerVerification::Chain),
            ("none", ServerVerification::Skip),
        ] {
            assert_eq!(
                serde_json::from_value::<ServerVerification>(value.into()).unwrap(),
                verification
            );
            assert_eq!(serde_json::to_value(verification).unwrap(), value);
        }
        assert!(serde_json::from_value::<ServerVerification>("skip".into()).is_err());
    }

    #[test]
    fn certificates_require_at_least_one() {
        let (pem, _) = certificate("localhost");
        assert_eq!(certificates(&pem).expect("certificate").len(), 1);
        let error = certificates("not a certificate").expect_err("no certificate");
        assert!(error.is::<rustls::pki_types::pem::Error>());
    }

    /// One rule set for every component: size, NUL, parsing and pairing.
    #[test]
    fn client_tls_settings_validate_the_same_way_everywhere() {
        let (ca, key) = certificate("localhost");
        assert!(ClientTls::default().validate().is_ok());
        assert!(!ClientTls::default().is_configured());
        let full = ClientTls::new(Some(&ca), Some(&ca), Some(&key));
        full.validate().expect("valid settings");
        assert!(full.is_configured() && full.has_identity());
        assert_eq!(full.ca_certificates().expect("CA").len(), 1);
        full.client_config(ServerVerification::default())
            .expect("configuration");
        // A terminal NUL (as in MySQL-generated CA files) is ignored.
        ClientTls::new(Some(&format!("{ca}\0")), None, None)
            .validate()
            .expect("terminal NUL");
        let oversized = format!("{ca}{}", " ".repeat(MAX_PEM_BYTES));
        for (invalid, field) in [
            (ClientTls::new(Some(""), None, None), CA_PEM),
            (ClientTls::new(Some("not pem"), None, None), CA_PEM),
            (ClientTls::new(Some(&oversized), None, None), CA_PEM),
            (ClientTls::new(Some("a\0b"), None, None), CA_PEM),
            (
                ClientTls::new(None, Some(&ca), None),
                CLIENT_CERTIFICATE_PEM,
            ),
            (
                ClientTls::new(None, None, Some(&key)),
                CLIENT_PRIVATE_KEY_PEM,
            ),
            (
                ClientTls::new(None, Some(&ca), Some(&ca)),
                CLIENT_PRIVATE_KEY_PEM,
            ),
            (
                ClientTls::new(None, Some(&key), Some(&key)),
                CLIENT_CERTIFICATE_PEM,
            ),
        ] {
            let error = invalid.validate().expect_err("invalid settings");
            assert!(format!("{error:#}").contains(field), "{error:#}");
        }
        let (_, other_key) = certificate("other");
        assert!(ClientTls::new(None, Some(&ca), Some(&other_key))
            .validate()
            .is_err());
    }

    #[test]
    fn the_shared_options_are_runtime_where_they_are_declared() {
        let published = drasi_plugin_sdk::config::Schema::new(
            ClientTls::fields("", true)
                .into_iter()
                .chain([TlsMode::option(""), ServerVerification::option()]),
        )
        .published();
        assert_eq!(published.fields.len(), 5);
        for (name, field) in &published.fields {
            assert_eq!(field.change, Some(ChangeClass::Runtime), "{name}");
        }
    }

    #[test]
    fn fields_and_changes_use_one_set_of_names() {
        let names = |fields: Vec<Field>| {
            fields
                .iter()
                .map(|field| field.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(ClientTls::fields("", true)),
            [CA_PEM, CLIENT_CERTIFICATE_PEM, CLIENT_PRIVATE_KEY_PEM]
        );
        assert_eq!(names(ClientTls::fields("Requires TLS.", false)), [CA_PEM]);
        let current = ClientTls::new(Some("a"), None, None);
        let proposed = ClientTls::new(Some("a"), Some("b"), Some("c"));
        assert_eq!(
            ClientTls::changes(&current, &proposed),
            [
                (CA_PEM, false),
                (CLIENT_CERTIFICATE_PEM, true),
                (CLIENT_PRIVATE_KEY_PEM, true)
            ]
        );
        assert_eq!(ServerVerification::default(), ServerVerification::Full);
    }

    #[test]
    fn identity_requires_a_pkcs8_key() {
        let (certificate_pem, key_pem) = certificate("client");
        let identity =
            ClientIdentity::from_pkcs8_pem(&certificate_pem, &key_pem).expect("identity");
        assert_eq!(identity.chain.len(), 1);
        assert!(ClientIdentity::from_pkcs8_pem(&certificate_pem, &certificate_pem).is_err());
    }

    #[test]
    fn configurations_use_the_ring_provider() {
        let (ca, key) = certificate("localhost");
        for verification in [
            ServerVerification::Skip,
            ServerVerification::Chain,
            ServerVerification::Full,
        ] {
            let identity = ClientIdentity::from_pkcs8_pem(&ca, &key).expect("identity");
            let config =
                client_config(verification, certificates(&ca).expect("CA"), Some(identity))
                    .expect("configuration");
            assert_eq!(
                config.crypto_provider().cipher_suites,
                rustls::crypto::ring::default_provider().cipher_suites
            );
            assert!(config.client_auth_cert_resolver.has_certs());
        }
    }

    /// A server certificate for "localhost": `Chain` accepts it for another
    /// host name, `Full` does not, and an unrelated CA fails both.
    #[tokio::test]
    async fn chain_verification_ignores_only_the_host_name() {
        let ca = TestCa::new("client TLS fixture CA");
        let server = ca.issue(&["localhost"], Usage::Server);
        let (unrelated, _) = certificate("localhost");
        let server_config = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                certificates(&server.certificate).expect("server certificate"),
                PrivateKeyDer::from_pem_slice(server.private_key.as_bytes()).expect("server key"),
            )
            .expect("server configuration");
        let server_config = Arc::new(server_config);
        let handshake = |verification, ca: &str, host: &'static str| {
            let server_config = server_config.clone();
            let client = client_config(verification, certificates(ca).expect("CA"), None)
                .expect("client configuration");
            async move {
                let (client_io, server_io) = tokio::io::duplex(16 * 1024);
                let acceptor = tokio_rustls::TlsAcceptor::from(server_config);
                let server = tokio::spawn(async move { acceptor.accept(server_io).await });
                let result = connect(Arc::new(client), host, client_io).await.map(|_| ());
                drop(server.await);
                result
            }
        };
        let ca = ca.certificate_pem();
        handshake(ServerVerification::Full, &ca, "localhost")
            .await
            .expect("full verification");
        handshake(ServerVerification::Chain, &ca, "127.0.0.1")
            .await
            .expect("chain verification ignores the name");
        let error = handshake(ServerVerification::Full, &ca, "127.0.0.1")
            .await
            .expect_err("wrong host name");
        assert!(error.is::<rustls::Error>(), "{error:#}");
        for verification in [ServerVerification::Chain, ServerVerification::Full] {
            let error = handshake(verification, &unrelated, "localhost")
                .await
                .expect_err("unrelated CA");
            assert!(error.is::<rustls::Error>(), "{error:#}");
        }
        handshake(ServerVerification::Skip, &unrelated, "127.0.0.1")
            .await
            .expect("no verification");
    }
}
