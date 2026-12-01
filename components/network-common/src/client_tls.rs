// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! rustls client connections for database protocols that upgrade an open
//! socket (PostgreSQL, MySQL).
//!
//! Every configuration passes the ring provider explicitly: a plugin library
//! has no process-level default provider (issue #781). Server certificates
//! are checked against the operating system's trust store plus any
//! configured CA certificates.

use anyhow::{Context, Result};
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
use std::sync::{Arc, LazyLock};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{client::TlsStream, TlsConnector};

/// How much of the server's certificate a connection checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerVerification {
    /// Encrypt without checking the certificate or the host name.
    Skip,
    /// Check the certificate chain, but not that it names the host.
    Chain,
    /// Check the certificate chain and that it names the host.
    Full,
}

/// A client certificate chain and its private key.
pub struct ClientIdentity {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

impl ClientIdentity {
    /// Parses a PEM certificate chain and a PEM PKCS#8 private key.
    pub fn from_pkcs8_pem(certificate_pem: &str, key_pem: &str) -> Result<Self> {
        Ok(Self {
            chain: certificates(certificate_pem)?,
            key: PrivatePkcs8KeyDer::from_pem_slice(key_pem.as_bytes())?.into(),
        })
    }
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

    fn certificate(names: Vec<String>) -> (String, String) {
        let key = rcgen::KeyPair::generate().expect("key");
        let certificate = rcgen::CertificateParams::new(names)
            .expect("params")
            .self_signed(&key)
            .expect("certificate");
        (certificate.pem(), key.serialize_pem())
    }

    #[test]
    fn certificates_require_at_least_one() {
        let (pem, _) = certificate(vec!["localhost".into()]);
        assert_eq!(certificates(&pem).expect("certificate").len(), 1);
        let error = certificates("not a certificate").expect_err("no certificate");
        assert!(error.is::<rustls::pki_types::pem::Error>());
    }

    #[test]
    fn identity_requires_a_pkcs8_key() {
        let (certificate_pem, key_pem) = certificate(vec!["client".into()]);
        let identity =
            ClientIdentity::from_pkcs8_pem(&certificate_pem, &key_pem).expect("identity");
        assert_eq!(identity.chain.len(), 1);
        assert!(ClientIdentity::from_pkcs8_pem(&certificate_pem, &certificate_pem).is_err());
    }

    #[test]
    fn configurations_use_the_ring_provider() {
        let (ca, key) = certificate(vec!["localhost".into()]);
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
        let ca_key = rcgen::KeyPair::generate().expect("CA key");
        let mut ca = rcgen::CertificateParams::new(Vec::new()).expect("CA params");
        ca.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let ca = ca.self_signed(&ca_key).expect("CA");
        let key = rcgen::KeyPair::generate().expect("key");
        let server = rcgen::CertificateParams::new(vec!["localhost".into()])
            .expect("params")
            .signed_by(&key, &ca, &ca_key)
            .expect("certificate");
        let (unrelated, _) = certificate(vec!["localhost".into()]);
        let server_config = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_no_client_auth()
            .with_single_cert(
                vec![server.der().clone()],
                PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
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
        let ca = ca.pem();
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
