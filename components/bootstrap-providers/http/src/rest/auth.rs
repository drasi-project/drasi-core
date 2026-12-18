// Copyright 2025 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Authentication strategies for HTTP bootstrap requests.

use anyhow::{Context, Result};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Client;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

use super::config::{ApiKeyLocation, AuthConfig};

/// Resolved authentication that can be applied to requests.
pub(crate) enum ResolvedAuth {
    Bearer {
        token: String,
    },
    ApiKeyHeader {
        name: String,
        value: String,
    },
    ApiKeyQuery {
        name: String,
        value: String,
    },
    Basic {
        username: String,
        password: String,
    },
    Oauth2 {
        token_provider: Arc<Oauth2TokenProvider>,
    },
}

/// OAuth2 token provider with caching. Each token request is bounded by
/// `timeout`, and its response by `response_limit` bytes.
pub(crate) struct Oauth2TokenProvider {
    token_url: String,
    client_id: String,
    client_secret: String,
    scopes: Vec<String>,
    client: Client,
    cached_token: RwLock<Option<CachedToken>>,
    response_limit: usize,
    timeout: Duration,
}

#[derive(Clone)]
struct CachedToken {
    access_token: String,
    expires_at: Instant,
}

#[derive(Deserialize)]
struct Oauth2TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: Option<u64>,
}

impl Oauth2TokenProvider {
    pub(crate) fn new(
        token_url: String,
        client_id: String,
        client_secret: String,
        scopes: Vec<String>,
        client: Client,
        timeout: Duration,
        response_limit: usize,
    ) -> Self {
        Self {
            token_url,
            client_id,
            client_secret,
            scopes,
            client,
            cached_token: RwLock::new(None),
            response_limit,
            timeout,
        }
    }

    /// Returns a valid access token, refreshing it if expired.
    pub(crate) async fn token(&self) -> Result<String> {
        // Check cache first under read lock
        {
            let cache = self.cached_token.read().await;
            if let Some(ref cached) = *cache {
                if Instant::now() < cached.expires_at {
                    return Ok(cached.access_token.clone());
                }
            }
        }

        // Acquire write lock and re-check to avoid stampede
        let mut cache = self.cached_token.write().await;
        if let Some(ref cached) = *cache {
            if Instant::now() < cached.expires_at {
                return Ok(cached.access_token.clone());
            }
        }

        // Token expired or not cached, fetch new one
        let token = self.fetch_token().await?;
        let access_token = token.access_token.clone();
        *cache = Some(token);

        Ok(access_token)
    }

    async fn fetch_token(&self) -> Result<CachedToken> {
        let mut form = vec![
            ("grant_type", "client_credentials".to_string()),
            ("client_id", self.client_id.clone()),
            ("client_secret", self.client_secret.clone()),
        ];

        if !self.scopes.is_empty() {
            form.push(("scope", self.scopes.join(" ")));
        }

        let mut response = self
            .client
            .post(&self.token_url)
            .form(&form)
            .timeout(self.timeout)
            .send()
            .await
            .context("Failed to request OAuth2 token")?;
        let status = response.status();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("Failed to read OAuth2 response")?
        {
            anyhow::ensure!(
                chunk.len() <= self.response_limit.saturating_sub(body.len()),
                "OAuth2 token response exceeds byte limit"
            );
            body.extend_from_slice(&chunk);
        }
        anyhow::ensure!(
            status.is_success(),
            "OAuth2 token request returned {status}"
        );
        let token_response: Oauth2TokenResponse =
            serde_json::from_slice(&body).context("Failed to parse OAuth2 token response")?;
        anyhow::ensure!(
            !token_response.access_token.is_empty(),
            "OAuth2 response contains an empty token"
        );
        cached_token(token_response)
    }
}

fn cached_token(response: Oauth2TokenResponse) -> Result<CachedToken> {
    let expires_in = response.expires_in.unwrap_or(3600);
    let expires_at = Instant::now()
        .checked_add(Duration::from_secs(expires_in.saturating_sub(60)))
        .context("OAuth2 token expiry is not representable")?;
    Ok(CachedToken {
        access_token: response.access_token,
        expires_at,
    })
}

/// Resolves the authentication of one endpoint, with the configured (Host-resolved)
/// secret values. `timeout` bounds each OAuth2 token request and
/// `response_limit` its response, in bytes.
pub(crate) fn resolve_auth(
    config: &AuthConfig,
    client: &Client,
    timeout: Duration,
    response_limit: usize,
) -> ResolvedAuth {
    match config {
        AuthConfig::Bearer { token } => ResolvedAuth::Bearer {
            token: token.expose().to_owned(),
        },
        AuthConfig::ApiKey {
            location,
            name,
            value,
        } => {
            let (name, value) = (name.clone(), value.expose().to_owned());
            match location {
                ApiKeyLocation::Header => ResolvedAuth::ApiKeyHeader { name, value },
                ApiKeyLocation::Query => ResolvedAuth::ApiKeyQuery { name, value },
            }
        }
        AuthConfig::Basic { username, password } => ResolvedAuth::Basic {
            username: username.clone(),
            password: password
                .as_ref()
                .map(|password| password.expose().to_owned())
                .unwrap_or_default(),
        },
        AuthConfig::Oauth2ClientCredentials {
            token_url,
            client_id,
            client_secret,
            scopes,
        } => ResolvedAuth::Oauth2 {
            token_provider: Arc::new(Oauth2TokenProvider::new(
                token_url.clone(),
                client_id.clone(),
                client_secret.expose().to_owned(),
                scopes.clone(),
                client.clone(),
                timeout,
                response_limit,
            )),
        },
    }
}

/// Applies resolved authentication to a request builder.
pub(crate) async fn apply_auth(
    builder: reqwest::RequestBuilder,
    auth: &ResolvedAuth,
) -> Result<reqwest::RequestBuilder> {
    match auth {
        ResolvedAuth::Bearer { token } => Ok(builder.bearer_auth(token)),
        ResolvedAuth::ApiKeyHeader { name, value } => {
            let mut headers = HeaderMap::new();
            let header_name = HeaderName::try_from(name.as_str())
                .with_context(|| format!("Invalid header name: {name}"))?;
            let header_value = HeaderValue::from_str(value)
                .with_context(|| format!("Invalid header value for {name}"))?;
            headers.insert(header_name, header_value);
            Ok(builder.headers(headers))
        }
        ResolvedAuth::ApiKeyQuery { name, value } => Ok(builder.query(&[(name, value)])),
        ResolvedAuth::Basic { username, password } => {
            Ok(builder.basic_auth(username, Some(password)))
        }
        ResolvedAuth::Oauth2 { token_provider } => {
            let token = token_provider
                .token()
                .await
                .context("Failed to get OAuth2 token")?;
            Ok(builder.bearer_auth(token))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[tokio::test]
    async fn test_oauth2_token_caching() {
        // Start a mock token server that counts requests
        let request_count = Arc::new(std::sync::atomic::AtomicU64::new(0));

        let app = {
            let request_count = request_count.clone();
            axum::Router::new().route(
                "/token",
                axum::routing::post(move || {
                    let request_count = request_count.clone();
                    async move {
                        request_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        axum::Json(serde_json::json!({
                            "access_token": "test-token-123",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        }))
                    }
                }),
            )
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(); // DevSkim: ignore DS137138
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let token_url = format!("http://127.0.0.1:{}/token", addr.port()); // DevSkim: ignore DS137138
        let client = drasi_http_common::client::builder()
            .expect("client builder")
            .build()
            .expect("client");

        let provider = Oauth2TokenProvider::new(
            token_url,
            "client-id".to_string(),
            "client-secret".to_string(),
            vec!["read".to_string()],
            client,
            Duration::from_secs(5),
            65_536,
        );

        // First call fetches from server
        let token1 = provider.token().await.unwrap();
        assert_eq!(token1, "test-token-123");
        assert_eq!(
            request_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "First call should hit the server"
        );

        // Second call should return cached token (no additional request)
        let token2 = provider.token().await.unwrap();
        assert_eq!(token2, "test-token-123");
        assert_eq!(
            request_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "Second call should use cache, not hit server"
        );
    }

    #[tokio::test]
    async fn test_oauth2_token_refresh_on_expiry() {
        let request_count = Arc::new(std::sync::atomic::AtomicU64::new(0));

        let app = {
            let request_count = request_count.clone();
            axum::Router::new().route(
                "/token",
                axum::routing::post(move || {
                    let request_count = request_count.clone();
                    async move {
                        let count = request_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        axum::Json(serde_json::json!({
                            "access_token": format!("token-{}", count + 1),
                            "expires_in": 1,
                            "token_type": "Bearer"
                        }))
                    }
                }),
            )
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(); // DevSkim: ignore DS137138
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let token_url = format!("http://127.0.0.1:{}/token", addr.port()); // DevSkim: ignore DS137138
        let client = drasi_http_common::client::builder()
            .expect("client builder")
            .build()
            .expect("client");

        let provider = Oauth2TokenProvider::new(
            token_url,
            "client-id".to_string(),
            "client-secret".to_string(),
            vec![],
            client,
            Duration::from_secs(5),
            65_536,
        );

        // First call — token expires immediately (1s - 60s safety = already expired)
        let token1 = provider.token().await.unwrap();
        assert_eq!(token1, "token-1");

        // Second call should refresh since token is already expired
        let token2 = provider.token().await.unwrap();
        assert_eq!(token2, "token-2");
        assert_eq!(
            request_count.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "Expired token should trigger refresh"
        );
    }

    #[tokio::test]
    async fn oauth2_error_names_the_status_without_the_response_body() {
        let app = axum::Router::new().route(
            "/token",
            axum::routing::post(|| async {
                let body = "x".repeat(500);
                (axum::http::StatusCode::BAD_REQUEST, body).into_response()
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(); // DevSkim: ignore DS137138
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let token_url = format!("http://127.0.0.1:{}/token", addr.port()); // DevSkim: ignore DS137138
        let client = drasi_http_common::client::builder()
            .expect("client builder")
            .build()
            .expect("client");

        let provider = Oauth2TokenProvider::new(
            token_url,
            "client-id".to_string(),
            "client-secret".to_string(),
            vec![],
            client,
            Duration::from_secs(5),
            65_536,
        );

        let err_msg = format!("{:#}", provider.token().await.unwrap_err());
        assert!(err_msg.contains("400"), "{err_msg}");
        assert!(
            !err_msg.contains("xxx"),
            "the body is not echoed: {err_msg}"
        );
    }
}
