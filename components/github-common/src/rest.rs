// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A minimal GitHub REST client. It pins the API version, authenticates each
//! request with a token for the request's repository, follows pagination up
//! to a limit, and classifies every failure: a transient one (connection
//! loss, a timeout, a 5xx, a 429 or a rate-limited 403) may succeed if the
//! same request is made later, possibly after [`GitHubError::retry_after`];
//! anything else is a refusal. It also runs GraphQL queries, at the
//! endpoint beside the REST API's. It makes no decisions of its own.

use crate::auth::{TokenProvider, TokenScope};
use reqwest::{header::HeaderMap, Method, StatusCode};
use serde_json::Value;
use std::{fmt, ops::ControlFlow, sync::Arc, time::Duration};
use url::Url;

/// The REST API version every request pins (`X-GitHub-Api-Version`).
pub const API_VERSION: &str = "2026-03-10";
/// GitHub.com's REST API.
pub const DEFAULT_API_URL: &str = "https://api.github.com/";
/// The most pages a list follows by default (100 items each).
pub const DEFAULT_MAX_PAGES: usize = 100;
/// The default deadline of one request.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// The largest response body read.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
/// Items per page of a list.
pub const PER_PAGE: usize = 100;

/// A failed GitHub request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubError {
    /// The HTTP status, when GitHub answered.
    pub status: Option<u16>,
    /// The same request may succeed later: the connection failed, the
    /// request timed out, GitHub failed (5xx) or rate-limited it (429, or 403
    /// with no rate limit left). Otherwise GitHub refused it.
    pub transient: bool,
    /// How long GitHub asked to wait before trying again, when it said.
    pub retry_after: Option<Duration>,
    /// GitHub's message, or what failed. Never holds a token.
    pub message: String,
}

impl GitHubError {
    /// A transient failure without an answer from GitHub.
    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            status: None,
            transient: true,
            retry_after: None,
            message: message.into(),
        }
    }

    /// A refusal without an answer from GitHub, such as an invalid request
    /// or a page limit.
    pub fn refused(message: impl Into<String>) -> Self {
        Self {
            status: None,
            transient: false,
            retry_after: None,
            message: message.into(),
        }
    }

    /// Whether the object is gone: 404 Not Found, 410 Gone, or 301 Moved
    /// Permanently (an issue transferred to another repository).
    pub fn is_gone(&self) -> bool {
        matches!(self.status, Some(301 | 404 | 410))
    }

    /// Whether the token was refused (401).
    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401)
    }
}

impl fmt::Display for GitHubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(status) => write!(f, "GitHub returned {status}: {}", self.message)?,
            None => write!(f, "GitHub request failed: {}", self.message)?,
        }
        if let Some(delay) = self.retry_after {
            write!(f, " (retry after {}s)", delay.as_secs())?;
        }
        Ok(())
    }
}

impl std::error::Error for GitHubError {}

/// Whether an error chain holds a transient [`GitHubError`].
pub fn is_transient(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<GitHubError>()
            .is_some_and(|e| e.transient)
    })
}

/// How a client reaches GitHub.
#[derive(Clone, Debug)]
pub struct GitHubClientOptions {
    /// The REST API's base URL: `https://api.github.com/`, or
    /// `https://<host>/api/v3/` for GitHub Enterprise Server.
    pub api_url: Url,
    /// The pinned API version.
    pub api_version: String,
    /// The `User-Agent` GitHub requires.
    pub user_agent: String,
    /// The deadline of one request.
    pub timeout: Duration,
    /// The most pages one list follows; a longer list is refused.
    pub max_pages: usize,
}

impl Default for GitHubClientOptions {
    fn default() -> Self {
        Self {
            api_url: default_api_url(),
            api_version: API_VERSION.into(),
            user_agent: "drasi-github".into(),
            timeout: DEFAULT_TIMEOUT,
            max_pages: DEFAULT_MAX_PAGES,
        }
    }
}

fn default_api_url() -> Url {
    // INVARIANT: the constant is a valid URL (`the_default_api_url_parses`).
    #[allow(clippy::expect_used)]
    Url::parse(DEFAULT_API_URL).expect("the default API URL is valid")
}

impl GitHubClientOptions {
    /// Options for the API at `api_url`.
    ///
    /// # Errors
    ///
    /// Returns an error unless `api_url` is an absolute HTTPS URL (or HTTP
    /// on loopback) without credentials, a query or a fragment.
    pub fn for_api(api_url: &str) -> anyhow::Result<Self> {
        Ok(Self {
            api_url: parse_api_url(api_url)?,
            ..Self::default()
        })
    }
}

/// Parses an API base URL, adding the trailing `/` that joining paths needs.
///
/// # Errors
///
/// Returns an error unless `text` is an absolute HTTPS URL (or HTTP on
/// loopback) without credentials, a query or a fragment.
pub fn parse_api_url(text: &str) -> anyhow::Result<Url> {
    let mut url = Url::parse(text)?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        Some(url::Host::Domain(host)) => host == "localhost",
        None => false,
    };
    anyhow::ensure!(
        (url.scheme() == "https" || (url.scheme() == "http" && loopback))
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "the GitHub API URL must use HTTPS (or HTTP on loopback), without credentials, query or fragment"
    );
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url)
}

pub(crate) fn api_url(base: &Url, path: &str) -> Result<Url, GitHubError> {
    if path.starts_with("//") {
        return Err(GitHubError::refused(
            "a scheme-relative API path was refused",
        ));
    }
    let url = base
        .join(path.trim_start_matches('/'))
        .map_err(|error| GitHubError::refused(format!("invalid API path: {error}")))?;
    check_api_origin(base, &url)?;
    Ok(url)
}

fn check_api_origin(base: &Url, url: &Url) -> Result<(), GitHubError> {
    if url.origin() == base.origin()
        && url.path().starts_with(base.path())
        && url.username().is_empty()
        && url.password().is_none()
    {
        Ok(())
    } else {
        Err(GitHubError::refused(
            "a URL outside the GitHub API was refused",
        ))
    }
}

/// One answer from GitHub.
#[derive(Debug)]
pub struct Response {
    /// The HTTP status.
    pub status: StatusCode,
    /// The JSON body (`null` when empty).
    pub body: Value,
    /// The next page (`Link: rel="next"`), when there is one.
    pub next: Option<Url>,
}

/// A GitHub REST client. Clone it freely.
#[derive(Clone)]
pub struct GitHubClient {
    http: reqwest::Client,
    options: Arc<GitHubClientOptions>,
    tokens: Arc<dyn TokenProvider>,
}

impl fmt::Debug for GitHubClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHubClient")
            .field("api_url", &self.options.api_url.as_str())
            .finish_non_exhaustive()
    }
}

/// The HTTP client every GitHub request uses: rustls with the bundled roots,
/// no redirects (a redirect could carry a token elsewhere) and the request
/// deadline.
pub(crate) fn http_client(options: &GitHubClientOptions) -> anyhow::Result<reqwest::Client> {
    Ok(drasi_http_common::client::builder()?
        .user_agent(options.user_agent.clone())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(options.timeout)
        .build()?)
}

impl GitHubClient {
    /// A client authenticating with `tokens`.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid API base URL or if the HTTP client
    /// cannot be built.
    pub fn new(
        mut options: GitHubClientOptions,
        tokens: Arc<dyn TokenProvider>,
    ) -> anyhow::Result<Self> {
        options.api_url = parse_api_url(options.api_url.as_str())?;
        Ok(Self {
            http: http_client(&options)?,
            options: Arc::new(options),
            tokens,
        })
    }

    /// The client's options.
    pub fn options(&self) -> &GitHubClientOptions {
        &self.options
    }

    /// The token provider.
    pub fn tokens(&self) -> &Arc<dyn TokenProvider> {
        &self.tokens
    }

    /// The absolute URL of `path` (relative to the API's base URL).
    ///
    /// # Errors
    ///
    /// Returns a refusal for a path that leaves the API.
    pub fn url(&self, path: &str) -> Result<Url, GitHubError> {
        api_url(&self.options.api_url, path)
    }

    fn check_origin(&self, url: &Url) -> Result<(), GitHubError> {
        check_api_origin(&self.options.api_url, url)
    }

    /// `GET path`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn get(&self, scope: &TokenScope, path: &str) -> Result<Value, GitHubError> {
        Ok(self.request(scope, Method::GET, path, None).await?.body)
    }

    /// `GET path`, or `None` when the object is gone (404, 410 or 301).
    ///
    /// # Errors
    ///
    /// Returns any other [`GitHubError`].
    pub async fn get_optional(
        &self,
        scope: &TokenScope,
        path: &str,
    ) -> Result<Option<Value>, GitHubError> {
        match self.get(scope, path).await {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.is_gone() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `POST path` with a JSON body.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn post(
        &self,
        scope: &TokenScope,
        path: &str,
        body: &Value,
    ) -> Result<Value, GitHubError> {
        Ok(self
            .request(scope, Method::POST, path, Some(body))
            .await?
            .body)
    }

    /// `PATCH path` with a JSON body.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn patch(
        &self,
        scope: &TokenScope,
        path: &str,
        body: &Value,
    ) -> Result<Value, GitHubError> {
        Ok(self
            .request(scope, Method::PATCH, path, Some(body))
            .await?
            .body)
    }

    /// `PUT path` with a JSON body.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn put(
        &self,
        scope: &TokenScope,
        path: &str,
        body: &Value,
    ) -> Result<Value, GitHubError> {
        Ok(self
            .request(scope, Method::PUT, path, Some(body))
            .await?
            .body)
    }

    /// `DELETE path`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn delete(&self, scope: &TokenScope, path: &str) -> Result<Value, GitHubError> {
        Ok(self.request(scope, Method::DELETE, path, None).await?.body)
    }

    /// Runs GraphQL `query`, a document whose operation is named
    /// `operation`, with `variables`, and returns its `data`. A part GitHub
    /// could not find (`NOT_FOUND`) is `null` in it.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`]. An answer with other GraphQL
    /// errors is a refusal, except `RATE_LIMITED`, which is transient.
    pub async fn graphql(
        &self,
        scope: &TokenScope,
        operation: &str,
        query: &str,
        variables: Value,
    ) -> Result<Value, GitHubError> {
        let url = graphql_url(&self.options.api_url);
        let body = serde_json::json!({
            "operationName": operation,
            "query": query,
            "variables": variables,
        });
        let response = self.send(scope, Method::POST, url, Some(&body)).await?;
        graphql_data(response.body)
    }

    /// Every item of a paginated list, following `Link: rel="next"` for at
    /// most [`GitHubClientOptions::max_pages`] pages. A list endpoint that
    /// wraps its items (`{"check_runs": [...]}`) gives the wrapped array.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`], or a refusal when
    /// the list is longer than the page limit.
    pub async fn list(&self, scope: &TokenScope, path: &str) -> Result<Vec<Value>, GitHubError> {
        let mut items = Vec::new();
        self.list_pages(scope, path, |page| {
            items.extend(page);
            ControlFlow::Continue(())
        })
        .await?;
        Ok(items)
    }

    /// Reads a paginated list page by page, newest-first lists included,
    /// until `page` breaks, the list ends or the page limit is reached.
    ///
    /// # Errors
    ///
    /// Returns the first failed page's [`GitHubError`], or a refusal when
    /// more pages remain past the limit and `page` has not broken.
    pub async fn list_pages(
        &self,
        scope: &TokenScope,
        path: &str,
        mut page: impl FnMut(Vec<Value>) -> ControlFlow<()> + Send,
    ) -> Result<(), GitHubError> {
        let separator = if path.contains('?') { '&' } else { '?' };
        let mut next = Some(self.url(&format!("{path}{separator}per_page={PER_PAGE}"))?);
        let mut pages = 0;
        while let Some(url) = next.take() {
            if pages == self.options.max_pages {
                return Err(GitHubError::refused(format!(
                    "the list {path} is longer than {} pages",
                    self.options.max_pages
                )));
            }
            pages += 1;
            let response = self.send(scope, Method::GET, url, None).await?;
            let items = match response.body {
                Value::Array(items) => Some(items),
                Value::Object(mut map) => [
                    "check_runs",
                    "workflow_runs",
                    "statuses",
                    "repositories",
                    "tasks",
                    "installations",
                    "items",
                ]
                .into_iter()
                .find_map(|key| match map.remove(key) {
                    Some(Value::Array(items)) => Some(items),
                    _ => None,
                }),
                _ => None,
            }
            .ok_or_else(|| GitHubError::refused(format!("the list {path} is not a list")))?;
            if page(items).is_break() {
                return Ok(());
            }
            if let Some(url) = response.next {
                self.check_origin(&url)?;
                next = Some(url);
            }
        }
        Ok(())
    }

    /// One request to `path` with a token for `scope`.
    ///
    /// # Errors
    ///
    /// Returns the request's [`GitHubError`].
    pub async fn request(
        &self,
        scope: &TokenScope,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Response, GitHubError> {
        let url = self.url(path)?;
        self.send(scope, method, url, body).await
    }

    async fn send(
        &self,
        scope: &TokenScope,
        method: Method,
        url: Url,
        body: Option<&Value>,
    ) -> Result<Response, GitHubError> {
        let token = self.tokens.token(scope).await?;
        let result = send(
            &self.http,
            &self.options,
            method.clone(),
            url.clone(),
            token.secret(),
            body,
        )
        .await;
        match result {
            // A revoked or expired installation token: take a new one, once.
            Err(error) if error.is_unauthorized() && self.tokens.invalidate(scope, &token) => {
                log::debug!(
                    "GitHub refused the token for {method} {}; retrying once with a new one",
                    url.path()
                );
                let token = self.tokens.token(scope).await?;
                send(&self.http, &self.options, method, url, token.secret(), body).await
            }
            other => other,
        }
    }
}

/// The GraphQL endpoint of the REST API at `api_url`:
/// `https://api.github.com/graphql`, or `https://<host>/api/graphql` for
/// GitHub Enterprise Server's `https://<host>/api/v3/`.
pub fn graphql_url(api_url: &Url) -> Url {
    let path = api_url.path();
    let graphql = match path.strip_suffix("v3/") {
        Some(base) if base.ends_with("/api/") => format!("{base}graphql"),
        _ => format!("{path}graphql"),
    };
    let mut url = api_url.clone();
    url.set_path(&graphql);
    url
}

/// The `data` of a GraphQL answer, or the failure its `errors` state.
fn graphql_data(mut body: Value) -> Result<Value, GitHubError> {
    let errors: Vec<Value> = body["errors"].as_array().cloned().unwrap_or_default();
    let failed: Vec<&Value> = errors
        .iter()
        .filter(|error| error["type"] != "NOT_FOUND")
        .collect();
    if failed.is_empty() {
        return match body.get_mut("data").map(Value::take) {
            Some(data) if !data.is_null() || errors.is_empty() => Ok(data),
            _ => Err(GitHubError::refused("GraphQL answered without data")),
        };
    }
    let message = failed
        .iter()
        .filter_map(|error| error["message"].as_str())
        .collect::<Vec<_>>()
        .join("; ");
    let rate_limited = failed.iter().any(|error| error["type"] == "RATE_LIMITED");
    Err(GitHubError {
        status: Some(200),
        transient: rate_limited,
        retry_after: None,
        message: format!("GraphQL: {message}"),
    })
}

/// Sends one authenticated request and classifies the answer.
pub(crate) async fn send(
    http: &reqwest::Client,
    options: &GitHubClientOptions,
    method: Method,
    url: Url,
    bearer: &str,
    body: Option<&Value>,
) -> Result<Response, GitHubError> {
    let mut request = http
        .request(method, url)
        .bearer_auth(bearer)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", &options.api_version);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request
        .send()
        .await
        .map_err(|error| GitHubError::transport(with_causes(&error.without_url())))?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = read_body(response).await?;
    if !status.is_success() {
        return Err(classify(status, &headers, &bytes));
    }
    let body = if bytes.iter().all(u8::is_ascii_whitespace) {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(|error| GitHubError {
            status: Some(status.as_u16()),
            transient: true,
            retry_after: None,
            message: format!("unreadable response: {error}"),
        })?
    };
    let next = match headers.get("link") {
        Some(header) => {
            let text = header
                .to_str()
                .map_err(|_| GitHubError::refused("the pagination Link header is not text"))?;
            next_link(text)
                .map(|link| {
                    Url::parse(&link).map_err(|error| {
                        GitHubError::refused(format!("invalid next-page URL: {error}"))
                    })
                })
                .transpose()?
        }
        None => None,
    };
    Ok(Response { status, body, next })
}

/// An error and its causes as one line, outermost first. reqwest's own text
/// names only the kind of failure ("error sending request"); its causes say
/// what failed: a refused connection, DNS, TLS or a timeout.
fn with_causes(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        let part = next.to_string();
        if !text.ends_with(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        cause = next.source();
    }
    text
}

async fn read_body(mut response: reqwest::Response) -> Result<Vec<u8>, GitHubError> {
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| GitHubError {
        status: Some(status),
        transient: true,
        retry_after: None,
        message: with_causes(&error.without_url()),
    })? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(GitHubError {
                status: Some(status),
                transient: false,
                retry_after: None,
                message: format!("the response is larger than {MAX_RESPONSE_BYTES} bytes"),
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Classifies a failed answer: 5xx and 429 are transient, and so is a 403
/// that exhausted the rate limit (primary or secondary); every other status
/// is a refusal.
pub(crate) fn classify(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> GitHubError {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(200).collect());
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    let retry_after = header("retry-after")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let exhausted = header("x-ratelimit-remaining") == Some("0");
    let reset = header("x-ratelimit-reset")
        .and_then(|value| value.trim().parse::<i64>().ok())
        .map(|reset| {
            let wait = reset.saturating_sub(chrono::Utc::now().timestamp());
            Duration::from_secs(u64::try_from(wait.max(1)).unwrap_or(1))
        });
    let rate_limited = status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && (exhausted
                || retry_after.is_some()
                || message.to_ascii_lowercase().contains("rate limit")));
    let transient = status.is_server_error() || rate_limited;
    GitHubError {
        status: Some(status.as_u16()),
        transient,
        retry_after: if rate_limited {
            retry_after.or(if exhausted { reset } else { None })
        } else {
            retry_after.filter(|_| transient)
        },
        message,
    }
}

/// The `rel="next"` target of a `Link` header.
pub(crate) fn next_link(header: &str) -> Option<String> {
    link_parts(header, ',').find_map(|part| {
        let mut pieces = link_parts(part.trim(), ';');
        let target = pieces.next()?.trim().strip_prefix('<')?.strip_suffix('>')?;
        pieces
            .any(|piece| {
                piece.split_once('=').is_some_and(|(key, value)| {
                    key.trim().eq_ignore_ascii_case("rel")
                        && value
                            .trim()
                            .trim_matches('"')
                            .split_ascii_whitespace()
                            .any(|relation| relation.eq_ignore_ascii_case("next"))
                })
            })
            .then(|| target.to_owned())
    })
}

fn link_parts(text: &str, separator: char) -> impl Iterator<Item = &str> {
    let (mut target, mut quoted, mut escaped) = (false, false, false);
    text.split(move |character| {
        if escaped {
            escaped = false;
        } else {
            match character {
                '\\' if quoted => escaped = true,
                '"' if !target => quoted = !quoted,
                '<' if !quoted => target = true,
                '>' if !quoted => target = false,
                other if other == separator && !target && !quoted => return true,
                _ => {}
            }
        }
        false
    })
}

#[cfg(test)]
mod tests;
