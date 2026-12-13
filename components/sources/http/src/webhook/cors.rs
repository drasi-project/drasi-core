// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use crate::config::webhook::CorsConfig;
use anyhow::{ensure, Result};
use axum::http::{HeaderName, HeaderValue, Method};
use std::time::Duration;
use tower_http::cors::{Any, CorsLayer};

pub(crate) fn build_cors_layer(config: &CorsConfig) -> Result<CorsLayer> {
    let origins_any = config.allow_origins == ["*"];
    let headers_any = config.allow_headers == ["*"];
    ensure!(
        !config.allow_credentials
            || (!origins_any && !headers_any && !config.expose_headers.iter().any(|h| h == "*")),
        "credentialed CORS requires explicit origins, allowed headers and exposed headers"
    );
    let mut cors = CorsLayer::new();
    cors = if origins_any {
        cors.allow_origin(Any)
    } else {
        cors.allow_origin(
            config
                .allow_origins
                .iter()
                .map(|origin| origin.parse::<HeaderValue>())
                .collect::<Result<Vec<_>, _>>()?,
        )
    };
    cors = cors.allow_methods(
        config
            .allow_methods
            .iter()
            .map(|method| method.parse::<Method>())
            .collect::<Result<Vec<_>, _>>()?,
    );
    cors = if headers_any {
        cors.allow_headers(Any)
    } else {
        cors.allow_headers(
            config
                .allow_headers
                .iter()
                .map(|name| name.parse::<HeaderName>())
                .collect::<Result<Vec<_>, _>>()?,
        )
    };
    if !config.expose_headers.is_empty() {
        cors = cors.expose_headers(
            config
                .expose_headers
                .iter()
                .map(|name| name.parse::<HeaderName>())
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    Ok(cors
        .allow_credentials(config.allow_credentials)
        .max_age(Duration::from_secs(config.max_age_ms / 1000)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Router};

    /// The `Access-Control-Allow-Origin` a browser on `origin` receives in
    /// answer to a preflight, with `cors` written as the webhook's `cors`.
    async fn allowed_origin(cors: serde_json::Value, origin: &str) -> Option<String> {
        let config: CorsConfig = serde_json::from_value(cors).unwrap();
        let router = Router::new()
            .route("/hook", post(|| async { "ok" }))
            .layer(build_cors_layer(&config).unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let response = drasi_http_common::client::builder()
            .unwrap()
            .build()
            .unwrap()
            .request(reqwest::Method::OPTIONS, format!("http://{address}/hook"))
            .header("origin", origin)
            .header("access-control-request-method", "POST")
            .send()
            .await
            .unwrap();
        server.abort();
        response
            .headers()
            .get("access-control-allow-origin")
            .map(|value| value.to_str().unwrap().to_owned())
    }

    #[tokio::test]
    async fn webhook_cors_allows_no_origin_unless_it_is_listed() {
        let empty: CorsConfig = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(empty.allow_origins.is_empty());
        assert_eq!(empty, CorsConfig::default());
        let origin = "https://dashboard.example";
        for (cors, expected) in [
            (serde_json::json!({}), None),
            (serde_json::json!({"allowOrigins": []}), None),
            (
                serde_json::json!({"allowOrigins": ["https://other.example"]}),
                None,
            ),
            (serde_json::json!({"allowOrigins": [origin]}), Some(origin)),
            (serde_json::json!({"allowOrigins": ["*"]}), Some("*")),
        ] {
            assert_eq!(
                allowed_origin(cors.clone(), origin).await.as_deref(),
                expected,
                "{cors}"
            );
        }
    }
}
