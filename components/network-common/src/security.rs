// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Listener access control: bearer-token and request-signature
//! authentication, per-client rate limiting and TLS server configuration.

use crate::config::{RateLimit, SecretString, TlsMaterial, MAX_PEM_BYTES};
use anyhow::{Context, Result};
use drasi_contracts::{ConfigurationRefusal, RefusesSetting};
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Instant,
};
use subtle::ConstantTimeEq;

/// Authenticates requests: `Authorization: Bearer <token>` against the
/// configured tokens, in constant time with respect to token contents (the
/// scheme is case-insensitive, RFC 7235), and, when configured
/// ([`Authenticator::with_signature`]), an HMAC signature of the body. The
/// listener's tokens and each webhook route's authentication use it.
#[derive(Clone, Debug, Default)]
pub struct Authenticator {
    tokens: Vec<SecretString>,
    #[cfg(feature = "request-signatures")]
    signature: Option<RequestSignature>,
}

impl Authenticator {
    pub fn new(tokens: Vec<SecretString>) -> Self {
        Self {
            tokens,
            #[cfg(feature = "request-signatures")]
            signature: None,
        }
    }

    /// Also requires `signature` of every request body.
    #[cfg(feature = "request-signatures")]
    pub fn with_signature(mut self, signature: RequestSignature) -> Self {
        self.signature = Some(signature);
        self
    }

    /// Whether a token or a signature is configured; without either every
    /// request is accepted.
    pub fn enabled(&self) -> bool {
        #[cfg(feature = "request-signatures")]
        if self.signature.is_some() {
            return true;
        }
        !self.tokens.is_empty()
    }

    /// Checks an `Authorization` header value against the tokens.
    pub fn authorize(&self, authorization: Option<&str>) -> bool {
        self.bearer(authorization).is_ok()
    }

    /// Checks a bare token, presented other than in an `Authorization`
    /// header (such as the SSE reaction's `access_token` query parameter),
    /// against the tokens, in constant time with respect to token contents.
    /// Surrounding whitespace is ignored, as in the header.
    pub fn authorize_token(&self, token: &str) -> bool {
        self.tokens.is_empty() || self.matches(token.trim())
    }

    /// Checks a request: its body's signature and its bearer token, each
    /// when configured. The error names the failed check, for diagnostics
    /// only; never return it to the caller.
    #[cfg(feature = "request-signatures")]
    pub fn verify(
        &self,
        headers: &axum::http::HeaderMap,
        body: &[u8],
    ) -> Result<(), VerificationError> {
        if let Some(signature) = &self.signature {
            signature
                .verify(headers, body)
                .map_err(VerificationError::Signature)?;
        }
        let authorization =
            match headers.get(axum::http::header::AUTHORIZATION) {
                Some(value) => Some(value.to_str().map_err(|_| {
                    VerificationError::Bearer("Invalid Authorization header value")
                })?),
                None => None,
            };
        self.bearer(authorization)
            .map_err(VerificationError::Bearer)
    }

    fn bearer(&self, authorization: Option<&str>) -> Result<(), &'static str> {
        if self.tokens.is_empty() {
            return Ok(());
        }
        let presented = authorization
            .ok_or("Authorization header not found")?
            .trim()
            .split_once(' ')
            .and_then(|(scheme, token)| scheme.eq_ignore_ascii_case("bearer").then(|| token.trim()))
            .ok_or("Authorization header is not a Bearer token")?;
        if self.matches(presented) {
            Ok(())
        } else {
            Err("Bearer token mismatch")
        }
    }

    fn matches(&self, presented: &str) -> bool {
        // Compare against every token so the number of comparisons does not
        // reveal which token matched.
        self.tokens.iter().fold(false, |matched, token| {
            matched | bool::from(token.expose().as_bytes().ct_eq(presented.as_bytes()))
        })
    }
}

#[cfg(feature = "request-signatures")]
pub use signature::{RequestSignature, SignatureAlgorithm, SignatureEncoding};

/// Why [`Authenticator::verify`] refused a request. For diagnostics only;
/// never return it to the caller.
#[cfg(feature = "request-signatures")]
#[derive(Debug, thiserror::Error)]
pub enum VerificationError {
    /// The body's signature is missing or does not match.
    #[error("Signature verification failed: {0:#}")]
    Signature(#[source] anyhow::Error),
    /// The bearer token is missing, malformed or does not match.
    #[error("Bearer token verification failed: {0}")]
    Bearer(&'static str),
}

#[cfg(feature = "request-signatures")]
mod signature {
    use super::SecretString;
    use anyhow::{anyhow, Context, Result};
    use hmac::{Hmac, Mac};
    use subtle::ConstantTimeEq;

    /// The HMAC of a request signature.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SignatureAlgorithm {
        HmacSha1,
        HmacSha256,
    }

    /// How a signature header encodes the MAC.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SignatureEncoding {
        Hex,
        Base64,
    }

    /// An HMAC of the request body that the sender puts in `header`, after
    /// an optional `prefix` (GitHub's `sha256=`, Shopify's base64 MAC).
    #[derive(Clone, Debug)]
    pub struct RequestSignature {
        pub algorithm: SignatureAlgorithm,
        pub secret: SecretString,
        pub header: String,
        pub prefix: Option<String>,
        pub encoding: SignatureEncoding,
    }

    impl RequestSignature {
        pub(super) fn verify(&self, headers: &axum::http::HeaderMap, body: &[u8]) -> Result<()> {
            let value = headers
                .get(&self.header)
                .ok_or_else(|| anyhow!("Signature header '{}' not found", self.header))?
                .to_str()
                .map_err(|_| anyhow!("Invalid signature header value"))?;
            let value = match &self.prefix {
                Some(prefix) => value.strip_prefix(prefix.as_str()).ok_or_else(|| {
                    anyhow!("Signature header missing expected prefix '{prefix}'")
                })?,
                None => value,
            };
            let received = match self.encoding {
                SignatureEncoding::Hex => hex::decode(value).context("Invalid hex signature")?,
                SignatureEncoding::Base64 => {
                    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, value)
                        .context("Invalid base64 signature")?
                }
            };
            let key = self.secret.expose().as_bytes();
            let expected = match self.algorithm {
                SignatureAlgorithm::HmacSha1 => {
                    let mut mac =
                        Hmac::<sha1::Sha1>::new_from_slice(key).context("HMAC-SHA1 key error")?;
                    mac.update(body);
                    mac.finalize().into_bytes().to_vec()
                }
                SignatureAlgorithm::HmacSha256 => {
                    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key)
                        .context("HMAC-SHA256 key error")?;
                    mac.update(body);
                    mac.finalize().into_bytes().to_vec()
                }
            };
            if received.len() == expected.len() && bool::from(received.ct_eq(&expected)) {
                Ok(())
            } else {
                Err(anyhow!("Signature mismatch"))
            }
        }
    }
}

/// Upper bound on tracked client addresses. When exceeded, idle (full) buckets
/// are discarded first; tracking never grows without bound.
const MAX_TRACKED_CLIENTS: usize = 65_536;

struct Bucket {
    tokens: f64,
    updated: Instant,
}

/// Token-bucket rate limiter keyed by client IP address.
pub struct RateLimiter {
    limit: RateLimit,
    buckets: Mutex<HashMap<IpAddr, Bucket>>,
}

impl std::fmt::Debug for RateLimiter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RateLimiter")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

impl RateLimiter {
    pub fn new(limit: RateLimit) -> Self {
        Self {
            limit,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one token for `client`; false when its budget is exhausted.
    pub fn check(&self, client: IpAddr) -> bool {
        self.check_at(client, Instant::now())
    }

    fn check_at(&self, client: IpAddr, now: Instant) -> bool {
        let rate = f64::from(self.limit.per_second);
        let burst = f64::from(self.limit.burst);
        let Ok(mut buckets) = self.buckets.lock() else {
            // A poisoned limiter fails closed rather than silently unlimited.
            return false;
        };
        if buckets.len() >= MAX_TRACKED_CLIENTS && !buckets.contains_key(&client) {
            buckets.retain(|_, bucket| {
                bucket.tokens + now.saturating_duration_since(bucket.updated).as_secs_f64() * rate
                    < burst
            });
            if buckets.len() >= MAX_TRACKED_CLIENTS {
                buckets.clear();
            }
        }
        let bucket = buckets.entry(client).or_insert(Bucket {
            tokens: burst,
            updated: now,
        });
        let refill = now.saturating_duration_since(bucket.updated).as_secs_f64() * rate;
        bucket.tokens = (bucket.tokens + refill).min(burst);
        bucket.updated = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn certificates(pem: &str, field: &str) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>> {
    ConfigurationRefusal::ensure(
        pem.len() <= MAX_PEM_BYTES,
        field,
        format!("{field} exceeds 256 KiB"),
    )?;
    let certificates = rustls_pemfile::certs(&mut pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("{field} is not valid PEM"))
        .at_setting(field)?;
    ConfigurationRefusal::ensure(
        !certificates.is_empty(),
        field,
        format!("{field} contains no certificate"),
    )?;
    Ok(certificates)
}

impl TlsMaterial {
    /// Parses every PEM document and checks that the key matches the leaf.
    pub fn validate(&self) -> Result<()> {
        self.server_config(Vec::new()).map(|_| ())
    }

    /// A rustls server configuration using the ring provider and safe default
    /// protocol versions. `alpn` lists the application protocols to offer.
    pub fn server_config(&self, alpn: Vec<Vec<u8>>) -> Result<Arc<rustls::ServerConfig>> {
        let chain = certificates(&self.certificate_pem, "tlsCertificatePem")?;
        let key_pem = self.private_key_pem.expose();
        ConfigurationRefusal::ensure(
            key_pem.len() <= MAX_PEM_BYTES,
            "tlsPrivateKeyPem",
            "tlsPrivateKeyPem exceeds 256 KiB",
        )?;
        let key = rustls_pemfile::private_key(&mut key_pem.as_bytes())
            .context("tlsPrivateKeyPem is not valid PEM")
            .at_setting("tlsPrivateKeyPem")?
            .context("tlsPrivateKeyPem contains no private key")
            .at_setting("tlsPrivateKeyPem")?;
        let builder = rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .context("TLS provider has no safe protocol versions")?;
        let builder = match &self.client_ca_pem {
            Some(pem) => {
                let mut roots = rustls::RootCertStore::empty();
                for certificate in certificates(pem, "tlsClientCaPem")? {
                    roots
                        .add(certificate)
                        .context("tlsClientCaPem contains an invalid CA certificate")
                        .at_setting("tlsClientCaPem")?;
                }
                let verifier = rustls::server::WebPkiClientVerifier::builder_with_provider(
                    Arc::new(roots),
                    provider(),
                )
                .build()
                .context("tlsClientCaPem cannot verify client certificates")
                .at_setting("tlsClientCaPem")?;
                builder.with_client_cert_verifier(verifier)
            }
            None => builder.with_no_client_auth(),
        };
        let mut config = builder
            .with_single_cert(chain, key)
            .context("tlsPrivateKeyPem does not match tlsCertificatePem")
            .at_setting("tlsPrivateKeyPem")?;
        config.alpn_protocols = alpn;
        Ok(Arc::new(config))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::testing::network::self_signed;
    use std::time::Duration;

    #[test]
    fn bearer_tokens_are_checked_exactly() {
        let auth = Authenticator::new(vec![
            SecretString::new("0123456789abcdef"),
            SecretString::new("fedcba9876543210"),
        ]);
        assert!(auth.authorize(Some("Bearer 0123456789abcdef")));
        assert!(auth.authorize(Some("bearer fedcba9876543210")));
        assert!(!auth.authorize(Some("Bearer 0123456789abcde")));
        assert!(!auth.authorize(Some("Basic 0123456789abcdef")));
        assert!(!auth.authorize(Some("0123456789abcdef")));
        assert!(!auth.authorize(None));
        assert!(Authenticator::default().authorize(None));
    }

    #[cfg(feature = "request-signatures")]
    mod signatures {
        use super::*;
        use axum::http::{HeaderMap, HeaderName, HeaderValue};
        use hmac::{Hmac, Mac};

        fn headers(values: &[(&str, &str)]) -> HeaderMap {
            values
                .iter()
                .map(|(name, value)| {
                    (
                        HeaderName::from_bytes(name.as_bytes()).expect("name"),
                        HeaderValue::from_str(value).expect("value"),
                    )
                })
                .collect()
        }

        fn sha256(key: &str, body: &[u8]) -> Vec<u8> {
            let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key.as_bytes()).expect("key");
            mac.update(body);
            mac.finalize().into_bytes().to_vec()
        }

        fn signature(
            algorithm: SignatureAlgorithm,
            header: &str,
            prefix: Option<&str>,
            encoding: SignatureEncoding,
        ) -> RequestSignature {
            RequestSignature {
                algorithm,
                secret: SecretString::new("signing-secret"),
                header: header.into(),
                prefix: prefix.map(str::to_owned),
                encoding,
            }
        }

        #[test]
        fn hex_and_base64_hmac_signatures_are_verified() {
            let body = b"order data";
            let github = Authenticator::default().with_signature(signature(
                SignatureAlgorithm::HmacSha256,
                "X-Hub-Signature-256",
                Some("sha256="),
                SignatureEncoding::Hex,
            ));
            let valid = format!("sha256={}", hex::encode(sha256("signing-secret", body)));
            assert!(github.enabled());
            github
                .verify(&headers(&[("X-Hub-Signature-256", &valid)]), body)
                .expect("GitHub style");
            let shopify = Authenticator::default().with_signature(signature(
                SignatureAlgorithm::HmacSha256,
                "X-Shopify-Hmac-Sha256",
                None,
                SignatureEncoding::Base64,
            ));
            let encoded = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                sha256("signing-secret", body),
            );
            shopify
                .verify(&headers(&[("X-Shopify-Hmac-Sha256", &encoded)]), body)
                .expect("Shopify style");
            let mut mac = Hmac::<sha1::Sha1>::new_from_slice(b"signing-secret").expect("key");
            mac.update(body);
            let sha1 = Authenticator::default().with_signature(signature(
                SignatureAlgorithm::HmacSha1,
                "X-Signature",
                Some("sha1="),
                SignatureEncoding::Hex,
            ));
            sha1.verify(
                &headers(&[(
                    "X-Signature",
                    &format!("sha1={}", hex::encode(mac.finalize().into_bytes())),
                )]),
                body,
            )
            .expect("SHA-1");
            let error = github
                .verify(
                    &headers(&[("X-Hub-Signature-256", &format!("sha256={}", "0".repeat(64)))]),
                    body,
                )
                .expect_err("mismatch");
            assert!(error.to_string().contains("mismatch"), "{error}");
            let error = github.verify(&HeaderMap::new(), body).expect_err("missing");
            assert!(error.to_string().contains("not found"), "{error}");
        }

        #[test]
        fn a_signature_and_a_bearer_token_must_both_pass() {
            let body = b"body";
            let auth = Authenticator::new(vec![SecretString::new("bearer-token")]).with_signature(
                signature(
                    SignatureAlgorithm::HmacSha256,
                    "X-Signature",
                    None,
                    SignatureEncoding::Hex,
                ),
            );
            let valid = hex::encode(sha256("signing-secret", body));
            auth.verify(
                &headers(&[
                    ("X-Signature", &valid),
                    ("authorization", "Bearer bearer-token"),
                ]),
                body,
            )
            .expect("both");
            let error = auth
                .verify(
                    &headers(&[
                        ("X-Signature", &"0".repeat(64)),
                        ("authorization", "Bearer bearer-token"),
                    ]),
                    body,
                )
                .expect_err("signature");
            assert!(matches!(error, VerificationError::Signature(_)), "{error}");
            let error = auth
                .verify(&headers(&[("X-Signature", &valid)]), body)
                .expect_err("bearer");
            assert!(matches!(error, VerificationError::Bearer(_)), "{error}");
            assert!(error.to_string().contains("not found"), "{error}");
            let error = auth
                .verify(
                    &headers(&[("X-Signature", &valid), ("authorization", "Bearer wrong")]),
                    body,
                )
                .expect_err("bearer");
            assert!(error.to_string().contains("mismatch"), "{error}");
        }

        #[test]
        fn the_bearer_scheme_is_case_insensitive() {
            let auth = Authenticator::new(vec![SecretString::new("bearer-token")]);
            for value in [
                "Bearer bearer-token",
                "bearer bearer-token",
                "BEARER bearer-token",
            ] {
                auth.verify(&headers(&[("authorization", value)]), b"")
                    .expect(value);
            }
            assert!(Authenticator::default()
                .verify(&HeaderMap::new(), b"")
                .is_ok());
        }
    }

    #[test]
    fn rate_limiter_refills_per_client() {
        let limiter = RateLimiter::new(RateLimit {
            per_second: 2,
            burst: 2,
        });
        let start = Instant::now();
        let client: IpAddr = "10.0.0.1".parse().expect("ip");
        let other: IpAddr = "10.0.0.2".parse().expect("ip");
        assert!(limiter.check_at(client, start));
        assert!(limiter.check_at(client, start));
        assert!(!limiter.check_at(client, start));
        assert!(limiter.check_at(other, start));
        assert!(limiter.check_at(client, start + Duration::from_millis(500)));
        assert!(!limiter.check_at(client, start + Duration::from_millis(500)));
    }

    #[test]
    fn valid_tls_material_builds_server_and_mutual_tls_configurations() {
        let server = self_signed(&["localhost"]);
        let client_ca = self_signed(&["client-ca"]);
        let material = TlsMaterial {
            certificate_pem: server.certificate,
            private_key_pem: SecretString::new(server.private_key),
            client_ca_pem: None,
        };
        let config = material
            .server_config(vec![b"h2".to_vec()])
            .expect("server TLS");
        assert_eq!(config.alpn_protocols, vec![b"h2".to_vec()]);
        let mutual = TlsMaterial {
            client_ca_pem: Some(client_ca.certificate),
            ..material.clone()
        };
        mutual.validate().expect("mutual TLS");
        let mismatched = TlsMaterial {
            private_key_pem: SecretString::new(client_ca.private_key),
            ..material
        };
        assert!(mismatched.validate().is_err(), "key must match certificate");
    }

    #[test]
    fn invalid_tls_material_is_rejected() {
        let material = TlsMaterial {
            certificate_pem: "not pem".into(),
            private_key_pem: SecretString::new("not pem"),
            client_ca_pem: None,
        };
        assert!(material.validate().is_err());
    }
}
