// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! reqwest clients on rustls with the ring provider passed explicitly.
//!
//! reqwest is built with `rustls-no-provider`, so a client built without a
//! preconfigured TLS configuration needs a process-level default provider,
//! which a loaded plugin does not have (issue #781). Every client therefore
//! starts from [`builder`] or [`builder_with`]. Servers are verified against
//! the bundled Mozilla roots (webpki-roots), as reqwest 0.12's `rustls-tls`
//! did, plus any configured CA certificates. Only HTTP/1.1 is offered.

use anyhow::{Context, Result};
use rustls::{
    pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer},
    ClientConfig, RootCertStore,
};
use std::sync::Arc;

/// A client certificate chain and its private key, both PEM.
pub struct IdentityPem<'a> {
    /// The client certificate chain (PEM).
    pub certificate: &'a str,
    /// The client private key (PEM).
    pub private_key: &'a str,
}

/// A rustls configuration that trusts the bundled roots plus every
/// certificate in `ca_pem` and, when given, presents `identity`.
pub fn rustls_config(
    ca_pem: Option<&str>,
    identity: Option<IdentityPem<'_>>,
) -> Result<ClientConfig> {
    let mut roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    if let Some(pem) = ca_pem {
        for certificate in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            roots
                .add(certificate.context("invalid CA certificate PEM")?)
                .context("invalid CA certificate")?;
        }
    }
    let builder =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .context("TLS provider has no safe protocol versions")?
            .with_root_certificates(roots);
    let mut config = match identity {
        Some(identity) => {
            let chain = CertificateDer::pem_slice_iter(identity.certificate.as_bytes())
                .collect::<Result<Vec<_>, _>>()
                .context("invalid client certificate PEM")?;
            let key = PrivateKeyDer::from_pem_slice(identity.private_key.as_bytes())
                .context("invalid client private key PEM")?;
            builder
                .with_client_auth_cert(chain, key)
                .context("invalid client certificate or key")?
        }
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// A client builder that trusts the bundled roots.
pub fn builder() -> Result<reqwest::ClientBuilder> {
    Ok(builder_with(rustls_config(None, None)?))
}

/// A client builder that uses `config` for TLS.
pub fn builder_with(config: ClientConfig) -> reqwest::ClientBuilder {
    reqwest::Client::builder().tls_backend_preconfigured(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configurations_use_ring_and_http1() {
        let config = rustls_config(None, None).expect("configuration");
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
        assert_eq!(
            config.crypto_provider().cipher_suites,
            rustls::crypto::ring::default_provider().cipher_suites
        );
        builder()
            .expect("builder")
            .build()
            .expect("a client without a process-level provider");
    }

    #[test]
    fn ca_and_identity_pem_are_checked() {
        assert!(rustls_config(Some("-----BEGIN CERTIFICATE-----\nnot base64\n"), None).is_err());
        let key = rcgen::KeyPair::generate().expect("key");
        let certificate = rcgen::CertificateParams::new(vec!["client".into()])
            .expect("params")
            .self_signed(&key)
            .expect("certificate");
        let (certificate, private_key) = (certificate.pem(), key.serialize_pem());
        let config = rustls_config(
            Some(&certificate),
            Some(IdentityPem {
                certificate: &certificate,
                private_key: &private_key,
            }),
        )
        .expect("identity");
        assert!(config.client_auth_cert_resolver.has_certs());
        assert!(rustls_config(
            None,
            Some(IdentityPem {
                certificate: &certificate,
                private_key: &certificate,
            })
        )
        .is_err());
    }
}
