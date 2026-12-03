// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The outbound HTTP client of the HTTP reactions and the HTTP bootstrap
//! provider: reqwest on rustls with the ring provider passed explicitly
//! ([`crate::client`]), trusting the bundled Mozilla roots plus the
//! CAs of a [`ClientTls`] and presenting its client certificate (mutual TLS),
//! with a redirect limit and an HTTP version.
//!
//! Redirects are followed only within the origin (scheme, host and port) of
//! the request, so a configured endpoint cannot redirect a request, and the
//! credentials it carries, to another server.

use crate::client::{self, IdentityPem};
use anyhow::Result;
use drasi_network_common::client_tls::ClientTls;
use serde::{Deserialize, Serialize};

/// Upper bound on a configured redirect limit.
pub const MAX_REDIRECTS: u32 = 10;

/// The HTTP versions a client uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HttpVersion {
    /// HTTP/1.1 only, the default.
    #[default]
    Http1,
    /// HTTP/2 only: negotiated by TLS ALPN, or with prior knowledge over
    /// cleartext `http://`.
    Http2,
    /// HTTP/2 when the server offers it through TLS ALPN, otherwise HTTP/1.1.
    Auto,
}

impl HttpVersion {
    /// The published configuration values.
    pub const VALUES: [&'static str; 3] = ["http1", "http2", "auto"];

    fn alpn(self) -> Vec<Vec<u8>> {
        match self {
            Self::Http1 => vec![b"http/1.1".to_vec()],
            Self::Http2 => vec![b"h2".to_vec()],
            Self::Auto => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        }
    }
}

/// A client builder that trusts the bundled roots plus `tls`'s CAs, presents
/// `tls`'s client certificate, follows at most `redirects` same-origin
/// redirects (none when 0) and speaks `version`. Timeouts and pooling stay
/// the caller's.
pub fn builder(
    tls: &ClientTls,
    redirects: u32,
    version: HttpVersion,
) -> Result<reqwest::ClientBuilder> {
    anyhow::ensure!(
        redirects <= MAX_REDIRECTS,
        "at most {MAX_REDIRECTS} redirects may be followed"
    );
    let identity = match (&tls.certificate_pem, &tls.private_key_pem) {
        (Some(certificate), Some(key)) => Some(IdentityPem {
            certificate,
            private_key: key.expose(),
        }),
        _ => None,
    };
    let mut config = client::rustls_config(tls.ca_pem.as_deref(), identity)?;
    config.alpn_protocols = version.alpn();
    let builder = client::builder_with(config).redirect(if redirects == 0 {
        reqwest::redirect::Policy::none()
    } else {
        reqwest::redirect::Policy::custom(move |attempt| {
            let same_origin = attempt
                .previous()
                .first()
                .is_some_and(|first| first.origin() == attempt.url().origin());
            if !same_origin {
                attempt.error("redirect to another origin refused")
            } else if attempt.previous().len() > redirects as usize {
                attempt.error(format!("more than {redirects} redirects"))
            } else {
                attempt.follow()
            }
        })
    });
    Ok(match version {
        HttpVersion::Http1 => builder.http1_only(),
        HttpVersion::Http2 => builder.http2_prior_knowledge(),
        HttpVersion::Auto => builder,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_network_common::{
        config::{SecretString, TlsMaterial},
        server::{serve, ServerOptions},
    };
    use axum::{
        http::{StatusCode, Version},
        response::Redirect,
        routing::get,
        Router,
    };
    use drasi_plugin_sdk::testing::network::{TestCa, Usage};
    use std::{sync::Arc, time::Duration};

    /// Serves `router` on a loopback port, with TLS when `tls` is given.
    async fn server(router: Router, tls: Option<Arc<rustls::ServerConfig>>) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0") // DevSkim: ignore DS137138
            .await
            .expect("listener");
        let port = listener.local_addr().expect("address").port();
        tokio::spawn(serve(
            listener,
            router,
            std::future::pending(),
            ServerOptions {
                tls,
                max_connections: 16,
                header_read_timeout: Duration::from_secs(5),
            },
        ));
        port
    }

    fn router() -> Router {
        Router::new()
            .route("/data", get(|| async { "data" }))
            .route("/hop", get(|| async { Redirect::temporary("/data") }))
            .route(
                "/away",
                get(|| async { Redirect::temporary("http://localhost:9/data") }), // DevSkim: ignore DS137138
            )
            .route("/loop", get(|| async { Redirect::temporary("/loop") }))
    }

    #[tokio::test]
    async fn redirects_are_followed_only_within_the_limit_and_the_origin() {
        let port = server(router(), None).await;
        let url = |path: &str| format!("http://127.0.0.1:{port}{path}"); // DevSkim: ignore DS137138
        let none = builder(&ClientTls::default(), 0, HttpVersion::Http1)
            .expect("builder")
            .build()
            .expect("client");
        let response = none.get(url("/hop")).send().await.expect("response");
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        let some = builder(&ClientTls::default(), 3, HttpVersion::Http1)
            .expect("builder")
            .build()
            .expect("client");
        let response = some.get(url("/hop")).send().await.expect("response");
        assert_eq!(response.text().await.expect("body"), "data");
        let error = some.get(url("/away")).send().await.expect_err("origin");
        assert!(error.is_redirect(), "{error:?}");
        let error = some.get(url("/loop")).send().await.expect_err("limit");
        assert!(error.is_redirect(), "{error:?}");
        assert!(builder(&ClientTls::default(), MAX_REDIRECTS + 1, HttpVersion::Http1).is_err());
    }

    #[tokio::test]
    async fn the_configured_http_version_is_used() {
        let port = server(router(), None).await;
        let url = format!("http://127.0.0.1:{port}/data"); // DevSkim: ignore DS137138
        for (version, expected) in [
            (HttpVersion::Http1, Version::HTTP_11),
            (HttpVersion::Http2, Version::HTTP_2),
            (HttpVersion::Auto, Version::HTTP_11),
        ] {
            let client = builder(&ClientTls::default(), 0, version)
                .expect("builder")
                .build()
                .expect("client");
            let response = client.get(&url).send().await.expect("response");
            assert_eq!(response.version(), expected, "{version:?}");
        }
    }

    #[tokio::test]
    async fn a_private_ca_and_client_certificate_are_used() {
        let ca = TestCa::new("HTTP client fixture CA");
        let server_pem = ca.issue(&["localhost", "127.0.0.1"], Usage::Server);
        let client_pem = ca.issue(&["drasi-client"], Usage::Client);
        let material = TlsMaterial {
            certificate_pem: server_pem.certificate,
            private_key_pem: SecretString::new(server_pem.private_key),
            client_ca_pem: Some(ca.certificate_pem()),
        };
        let tls = material
            .server_config(vec![b"h2".to_vec(), b"http/1.1".to_vec()])
            .expect("server TLS");
        let port = server(router(), Some(tls)).await;
        let url = format!("https://127.0.0.1:{port}/data"); // DevSkim: ignore DS137138
        let get = |tls: ClientTls, version| {
            let url = url.clone();
            async move {
                builder(&tls, 0, version)?
                    .build()?
                    .get(url)
                    .send()
                    .await
                    .map_err(anyhow::Error::from)
            }
        };
        let mutual = ClientTls::new(
            Some(&ca.certificate_pem()),
            Some(&client_pem.certificate),
            Some(&client_pem.private_key),
        );
        let response = get(mutual.clone(), HttpVersion::Auto)
            .await
            .expect("mutual TLS");
        assert_eq!(response.version(), Version::HTTP_2, "ALPN offered h2");
        assert_eq!(
            get(mutual, HttpVersion::Http1)
                .await
                .expect("mutual TLS")
                .version(),
            Version::HTTP_11
        );
        assert!(
            get(ClientTls::default(), HttpVersion::Http1).await.is_err(),
            "unknown CA"
        );
        assert!(
            get(
                ClientTls::new(Some(&ca.certificate_pem()), None, None),
                HttpVersion::Http1
            )
            .await
            .is_err(),
            "the server requires a client certificate"
        );
    }
}
