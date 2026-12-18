// Copyright 2026 The Drasi Authors.
// SPDX-License-Identifier: Apache-2.0

//! HTTP routes: the embedded browser UI, the REST API, sign-in and the
//! WebSocket upgrade.
//!
//! The UI shell (`/`, `/assets/*`) carries no data and is public. Every
//! `/api/*` route and `/ws` requires the bearer token when one is configured:
//! as an `Authorization: Bearer` header, the `HttpOnly`/`SameSite=Strict`
//! session cookie set by `POST /api/session` (or by opening the page with
//! `?access_token=` when `allowQueryToken`), or the `access_token` query
//! parameter when `allowQueryToken`.

use crate::component::{Activation, SessionSlot, Settings};
use crate::dashboards::{Dashboard, Draft, DraftBody, DraftError, DRAFT_PREFIX};
use crate::session;
use crate::snapshots;
use axum::{
    body::{Body, Bytes},
    extract::{ws::WebSocketUpgrade, DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Router,
};
use drasi_network_common::{config::SecretString, server::PeerAddress};
use rust_embed::RustEmbed;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, net::IpAddr, sync::Arc};

/// Query parameter accepted as a bearer token when `allowQueryToken` is set.
pub(crate) const QUERY_TOKEN: &str = "access_token";
/// The session cookie holding the (percent-encoded) bearer token.
pub(crate) const SESSION_COOKIE: &str = "drasi_dashboard_token";
/// Seconds a refused client should wait before retrying.
const RETRY_AFTER: HeaderValue = HeaderValue::from_static("1");
const MAX_BODY_BYTES: usize = 1024 * 1024;
/// Client WebSocket messages are small subscription requests.
const MAX_CLIENT_MESSAGE_BYTES: usize = 64 * 1024;
/// Handlebars templates compile with `new Function`, hence `'unsafe-eval'`.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self' 'unsafe-eval'; \
     style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
     connect-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; \
     frame-ancestors 'none'";

#[derive(RustEmbed)]
#[folder = "static/"]
struct Assets;

/// Allowed cross-origin callers.
#[derive(Debug)]
pub(crate) enum Cors {
    Disabled,
    Any,
    Origins(Vec<String>),
}

impl Cors {
    pub(crate) fn from_config(origins: &[String]) -> Self {
        match origins {
            [] => Self::Disabled,
            [any] if any == "*" => Self::Any,
            origins => Self::Origins(origins.to_vec()),
        }
    }

    /// The `Access-Control-Allow-Origin` value for a request from `origin`.
    fn allow(&self, origin: Option<&HeaderValue>) -> Option<HeaderValue> {
        match self {
            Self::Disabled => None,
            Self::Any => Some(HeaderValue::from_static("*")),
            Self::Origins(allowed) => {
                let origin = origin?;
                let text = origin.to_str().ok()?;
                allowed
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(text))
                    .then(|| origin.clone())
            }
        }
    }
}

pub(crate) fn router(activation: Arc<Activation>) -> Router {
    let api = Router::new()
        .route("/api/info", get(info_route))
        .route("/api/session", post(sign_in_route).delete(sign_out_route))
        .route(
            "/api/dashboards",
            get(list_dashboards_route).post(create_dashboard_route),
        )
        .route(
            "/api/dashboards/{id}",
            get(get_dashboard_route)
                .put(update_dashboard_route)
                .delete(delete_dashboard_route),
        )
        .route("/api/queries", get(queries_route))
        .route("/api/queries/{query}/snapshot", get(snapshot_route))
        .route_layer(axum::middleware::from_fn_with_state(
            activation.clone(),
            api_guard,
        ));
    Router::new()
        .route("/", get(index_route))
        .route("/index.html", get(index_route))
        .route("/assets/{*path}", get(asset_route))
        .route("/ws", get(ws_route))
        .merge(api)
        .fallback(|| async { error(StatusCode::NOT_FOUND, "Not found") })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(axum::middleware::map_response(security_headers))
        .with_state(activation)
}

// ------------------------------------------------------------ responses

fn error(code: StatusCode, message: impl Into<String>) -> Response {
    (code, axum::Json(json!({"error": message.into()}))).into_response()
}

fn unavailable(message: &str) -> Response {
    let mut response = error(StatusCode::SERVICE_UNAVAILABLE, message);
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, RETRY_AFTER);
    response
}

fn json_response(code: StatusCode, value: Value) -> Response {
    (code, axum::Json(value)).into_response()
}

/// Headers every response carries; the page also gets its content policy.
async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    let html = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if html {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CONTENT_SECURITY_POLICY),
        );
    }
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

// --------------------------------------------------------- access control

fn peer_ip(peer: Option<Extension<PeerAddress>>) -> Option<IpAddr> {
    peer.map(|Extension(peer)| peer.0.ip())
}

/// Decodes `%XX` escapes; `None` for a malformed escape or invalid UTF-8.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Encodes every byte outside `[A-Za-z0-9-._~]`, so a token is a valid
/// cookie value whatever visible characters it contains.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// The `access_token` query parameter, if present.
pub(crate) fn query_token(query: Option<&str>) -> Option<String> {
    query?
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == QUERY_TOKEN)
        .and_then(|(_, value)| percent_decode(value))
}

/// The session cookie, if present.
pub(crate) fn cookie_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .and_then(|(_, value)| percent_decode(value))
}

fn token_matches(settings: &Settings, token: &str) -> bool {
    settings
        .authenticator
        .authorize(Some(&format!("Bearer {token}")))
}

/// The credential a request was admitted with. An open WebSocket session
/// checks it again whenever the settings may have changed, so a rotated or
/// newly required token also ends sessions admitted under the old settings.
#[derive(Clone, Debug)]
pub(crate) enum Credential {
    /// Admitted while no token was configured.
    Open,
    Token(SecretString),
}

impl Credential {
    pub(crate) fn still_valid(&self, settings: &Settings) -> bool {
        match self {
            Self::Open => !settings.authenticator.enabled(),
            Self::Token(token) => {
                !settings.authenticator.enabled() || token_matches(settings, token.expose())
            }
        }
    }
}

/// The configured token the request presents (header, session cookie or,
/// when allowed, query parameter); `None` when it presents none.
pub(crate) fn credential(
    settings: &Settings,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Option<Credential> {
    if !settings.authenticator.enabled() {
        return Some(Credential::Open);
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let (scheme, token) = value.trim().split_once(' ')?;
            scheme
                .eq_ignore_ascii_case("bearer")
                .then(|| token.trim().to_owned())
        });
    let query = settings
        .allow_query_token
        .then(|| query_token(query))
        .flatten();
    [bearer, cookie_token(headers), query]
        .into_iter()
        .flatten()
        .find(|token| token_matches(settings, token))
        .map(|token| Credential::Token(SecretString::new(token)))
}

fn rate_limited(settings: &Settings, peer: Option<IpAddr>) -> Option<Response> {
    let (Some(limiter), Some(peer)) = (&settings.rate_limiter, peer) else {
        return None;
    };
    if limiter.check(peer) {
        return None;
    }
    let mut response = error(StatusCode::TOO_MANY_REQUESTS, "Client rate limit exceeded");
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, RETRY_AFTER);
    Some(response)
}

/// A cross-origin request (one whose `Origin` names another host) must come
/// from an allowed CORS origin. Browsers always send `Origin` on WebSocket
/// handshakes and on state-changing requests. The request's own host is the
/// `Host` header (HTTP/1.1) or the URI authority (HTTP/2 `:authority`).
fn origin_allowed(settings: &Settings, headers: &HeaderMap, uri: &Uri) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .or_else(|| uri.authority().map(|authority| authority.as_str()));
    let same_origin = origin
        .to_str()
        .ok()
        .and_then(|origin| {
            origin
                .strip_prefix("https://")
                .or_else(|| origin.strip_prefix("http://"))
        })
        .zip(host)
        .is_some_and(|(origin, host)| origin.eq_ignore_ascii_case(host));
    same_origin || settings.cors.allow(Some(origin)).is_some()
}

/// Access control shared by the API and the WebSocket: stopped, per-client
/// rate limit (charged before authentication so failed attempts are limited
/// too), origin, bearer token, then pause.
fn admit(
    activation: &Activation,
    settings: &Settings,
    headers: &HeaderMap,
    uri: &Uri,
    peer: Option<IpAddr>,
    check_token: bool,
) -> Result<(), Box<Response>> {
    if activation.cancel.is_cancelled() {
        return Err(Box::new(unavailable("The dashboard is stopping")));
    }
    if let Some(response) = rate_limited(settings, peer) {
        return Err(Box::new(response));
    }
    if !origin_allowed(settings, headers, uri) {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "Cross-origin request refused",
        )));
    }
    if check_token && credential(settings, headers, uri.query()).is_none() {
        let mut response = error(StatusCode::UNAUTHORIZED, "Missing or invalid bearer token");
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return Err(Box::new(response));
    }
    if activation.is_paused() {
        return Err(Box::new(unavailable("The dashboard is paused")));
    }
    Ok(())
}

fn apply_cors(response: &mut Response, settings: &Settings, origin: Option<&HeaderValue>) {
    let headers = response.headers_mut();
    if matches!(settings.cors, Cors::Origins(_)) {
        headers.append(header::VARY, HeaderValue::from_static("origin"));
    }
    if let Some(allowed) = settings.cors.allow(origin) {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allowed);
    }
}

/// Every `/api` request: CORS preflight (unauthenticated, rate limited), then
/// admission; sign-in and sign-out check the token themselves.
async fn api_guard(
    State(activation): State<Arc<Activation>>,
    peer: Option<Extension<PeerAddress>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(_guard) = activation.gate.enter().await else {
        return unavailable("The dashboard is paused");
    };
    let settings = activation.settings.load();
    let origin = request.headers().get(header::ORIGIN).cloned();
    let peer = peer_ip(peer);
    if request.method() == Method::OPTIONS {
        if let Some(response) = rate_limited(&settings, peer) {
            return response;
        }
        let mut response = StatusCode::NO_CONTENT.into_response();
        apply_cors(&mut response, &settings, origin.as_ref());
        if settings.cors.allow(origin.as_ref()).is_some() {
            let headers = response.headers_mut();
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
            );
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("authorization, content-type"),
            );
            headers.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("600"),
            );
        }
        return response;
    }
    let check_token = request.uri().path() != "/api/session";
    let mut response = match admit(
        &activation,
        &settings,
        request.headers(),
        request.uri(),
        peer,
        check_token,
    ) {
        Err(response) => *response,
        Ok(()) => {
            let mutating = !matches!(*request.method(), Method::GET | Method::HEAD);
            let json_body = request
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("application/json"));
            // Requiring JSON forces a CORS preflight for any cross-site write.
            if mutating && request.method() != Method::DELETE && !json_body {
                error(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "Request bodies must be application/json",
                )
            } else {
                next.run(request).await
            }
        }
    };
    apply_cors(&mut response, &settings, origin.as_ref());
    response
}

// ------------------------------------------------------------- the UI

fn asset(path: &str, headers: &HeaderMap) -> Response {
    let Some(file) = Assets::get(path) else {
        return error(StatusCode::NOT_FOUND, "Not found");
    };
    let etag = format!(
        "\"{}\"",
        file.metadata
            .sha256_hash()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let mut response = if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(',').any(|tag| tag.trim() == etag))
    {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut response = Body::from(file.data.into_owned()).into_response();
        if let Ok(mime) = HeaderValue::from_str(file.metadata.mimetype()) {
            response.headers_mut().insert(header::CONTENT_TYPE, mime);
        }
        response
    };
    let headers = response.headers_mut();
    if let Ok(etag) = HeaderValue::from_str(&etag) {
        headers.insert(header::ETAG, etag);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// The page. With `?access_token=` (when allowed) a valid token becomes the
/// session cookie and the browser is redirected to the bare page, so the
/// token leaves the address bar and history.
async fn index_route(
    State(activation): State<Arc<Activation>>,
    peer: Option<Extension<PeerAddress>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Some(token) = query_token(uri.query()) {
        let Some(_guard) = activation.gate.enter().await else {
            return unavailable("The dashboard is paused");
        };
        let settings = activation.settings.load();
        if !settings.allow_query_token {
            return asset("index.html", &headers);
        }
        if activation.cancel.is_cancelled() {
            return unavailable("The dashboard is stopping");
        }
        if let Some(response) = rate_limited(&settings, peer_ip(peer)) {
            return response;
        }
        let mut response = (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response();
        if settings.authenticator.enabled() && token_matches(&settings, &token) {
            if let Ok(cookie) = session_cookie(&activation, &headers, Some(&token)) {
                response.headers_mut().insert(header::SET_COOKIE, cookie);
            }
        }
        return response;
    }
    asset("index.html", &headers)
}

async fn asset_route(Path(path): Path<String>, headers: HeaderMap) -> Response {
    if path == "index.html" {
        return error(StatusCode::NOT_FOUND, "Not found");
    }
    asset(&path, &headers)
}

// ------------------------------------------------------------- sign-in

/// `Set-Cookie` for a token, or a cookie that expires at once for `None`.
fn session_cookie(
    activation: &Activation,
    headers: &HeaderMap,
    token: Option<&str>,
) -> Result<HeaderValue, axum::http::header::InvalidHeaderValue> {
    let secure = activation.tls
        || headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.eq_ignore_ascii_case("https"));
    let mut cookie = match token {
        Some(token) => format!(
            "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict",
            percent_encode(token)
        ),
        None => format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0"),
    };
    if secure {
        cookie.push_str("; Secure");
    }
    HeaderValue::from_str(&cookie)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignIn {
    token: String,
}

/// Exchanges a token for the session cookie the browser then sends with
/// every API request and the WebSocket handshake.
async fn sign_in_route(
    State(activation): State<Arc<Activation>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let settings = activation.settings.load();
    let Ok(SignIn { token }) = serde_json::from_slice(&body) else {
        return error(StatusCode::BAD_REQUEST, "Expected {\"token\": \"...\"}");
    };
    if !settings.authenticator.enabled() {
        return StatusCode::NO_CONTENT.into_response();
    }
    if !token_matches(&settings, &token) {
        return error(StatusCode::UNAUTHORIZED, "Invalid token");
    }
    match session_cookie(&activation, &headers, Some(&token)) {
        Ok(cookie) => (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response(),
        Err(_) => error(
            StatusCode::BAD_REQUEST,
            "The token cannot be stored in a cookie",
        ),
    }
}

async fn sign_out_route(State(activation): State<Arc<Activation>>, headers: HeaderMap) -> Response {
    match session_cookie(&activation, &headers, None) {
        Ok(cookie) => (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response(),
        Err(_) => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn info_route(State(activation): State<Arc<Activation>>) -> Response {
    let settings = activation.settings.load();
    json_response(
        StatusCode::OK,
        json!({
            "maxDraftDashboards": settings.max_drafts,
            "authenticated": settings.authenticator.enabled(),
            "heartbeatIntervalMs": settings.heartbeat.as_millis() as u64,
        }),
    )
}

// ---------------------------------------------------------- dashboards

fn configured_json(dashboard: &Dashboard) -> Value {
    let mut value = serde_json::to_value(dashboard).unwrap_or_default();
    value["source"] = json!("configuration");
    value["readOnly"] = json!(true);
    value
}

fn draft_json(draft: &Draft) -> Value {
    let mut value = serde_json::to_value(&draft.dashboard).unwrap_or_default();
    value["source"] = json!("draft");
    value["readOnly"] = json!(false);
    value["createdAt"] = json!(draft.created_at);
    value["updatedAt"] = json!(draft.updated_at);
    value
}

fn read_only(id: &str) -> Response {
    error(
        StatusCode::CONFLICT,
        format!(
            "Dashboard {id:?} is declared in the Reaction configuration and is read-only here; \
             change the Reaction resource, or save a copy as a draft"
        ),
    )
}

fn draft_failure(failure: DraftError) -> Response {
    let code = match failure {
        DraftError::Disabled => StatusCode::FORBIDDEN,
        DraftError::Full(_) => StatusCode::CONFLICT,
        DraftError::NotFound => StatusCode::NOT_FOUND,
    };
    error(code, failure.to_string())
}

fn aliases(activation: &Activation) -> BTreeSet<&str> {
    activation.outputs.aliases().collect()
}

fn draft_body(activation: &Activation, body: &Bytes) -> Result<DraftBody, Box<Response>> {
    let invalid = |message: String| Box::new(error(StatusCode::BAD_REQUEST, message));
    let draft: DraftBody = serde_json::from_slice(body)
        .map_err(|failure| invalid(format!("Invalid dashboard: {failure}")))?;
    draft
        .validate(&aliases(activation))
        .map_err(|failure| invalid(format!("Invalid dashboard: {failure:#}")))?;
    Ok(draft)
}

async fn list_dashboards_route(State(activation): State<Arc<Activation>>) -> Response {
    let settings = activation.settings.load();
    let mut drafts = activation.drafts.list();
    drafts.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let dashboards: Vec<Value> = settings
        .dashboards
        .iter()
        .map(configured_json)
        .chain(drafts.iter().map(draft_json))
        .collect();
    json_response(StatusCode::OK, Value::Array(dashboards))
}

async fn get_dashboard_route(
    State(activation): State<Arc<Activation>>,
    Path(id): Path<String>,
) -> Response {
    let settings = activation.settings.load();
    if let Some(dashboard) = settings.dashboards.iter().find(|d| d.id == id) {
        return json_response(StatusCode::OK, configured_json(dashboard));
    }
    match activation.drafts.get(&id) {
        Some(draft) => json_response(StatusCode::OK, draft_json(&draft)),
        None => error(StatusCode::NOT_FOUND, "No such dashboard"),
    }
}

async fn create_dashboard_route(
    State(activation): State<Arc<Activation>>,
    body: Bytes,
) -> Response {
    let settings = activation.settings.load();
    if settings.max_drafts == 0 {
        return draft_failure(DraftError::Disabled);
    }
    let draft = match draft_body(&activation, &body) {
        Ok(draft) => draft,
        Err(response) => return *response,
    };
    match activation.drafts.create(draft, settings.max_drafts) {
        Ok(draft) => {
            activation.definitions_changed();
            json_response(StatusCode::CREATED, draft_json(&draft))
        }
        Err(failure) => draft_failure(failure),
    }
}

async fn update_dashboard_route(
    State(activation): State<Arc<Activation>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let settings = activation.settings.load();
    if settings.dashboards.iter().any(|d| d.id == id) {
        return read_only(&id);
    }
    if !id.starts_with(DRAFT_PREFIX) || activation.drafts.get(&id).is_none() {
        return error(StatusCode::NOT_FOUND, "No such dashboard");
    }
    let draft = match draft_body(&activation, &body) {
        Ok(draft) => draft,
        Err(response) => return *response,
    };
    match activation.drafts.update(&id, draft, settings.max_drafts) {
        Ok(draft) => {
            activation.definitions_changed();
            json_response(StatusCode::OK, draft_json(&draft))
        }
        Err(failure) => draft_failure(failure),
    }
}

async fn delete_dashboard_route(
    State(activation): State<Arc<Activation>>,
    Path(id): Path<String>,
) -> Response {
    let settings = activation.settings.load();
    if settings.dashboards.iter().any(|d| d.id == id) {
        return read_only(&id);
    }
    match activation.drafts.delete(&id) {
        Ok(()) => {
            activation.definitions_changed();
            StatusCode::NO_CONTENT.into_response()
        }
        Err(failure) => draft_failure(failure),
    }
}

// ------------------------------------------------------------- queries

async fn queries_route(State(activation): State<Arc<Activation>>) -> Response {
    let queries: Vec<Value> = activation
        .outputs
        .iter()
        .map(|(alias, output)| {
            json!({"name": alias, "component": output.component.as_str(), "port": output.port.as_str()})
        })
        .collect();
    json_response(StatusCode::OK, json!({"queries": queries}))
}

/// The current local rows: `{query, revision, rows: [{k, v}]}`.
async fn snapshot_route(
    State(activation): State<Arc<Activation>>,
    Path(query): Path<String>,
) -> Response {
    let Some(_output) = activation.outputs.get(&query) else {
        return error(StatusCode::NOT_FOUND, "Unknown query");
    };
    match activation.read(&query).await {
        Ok(snapshot) => {
            let text = format!(
                "{{\"query\":{},\"revision\":{},\"rows\":{}}}",
                Value::from(query),
                snapshot.revision,
                snapshots::rows_json(&snapshot.rows),
            );
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                text,
            )
                .into_response()
        }
        Err(failure) => {
            let mut response = error(failure.status(), failure.message());
            if failure.retryable() {
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, RETRY_AFTER);
            }
            response
        }
    }
}

// ----------------------------------------------------------- WebSocket

async fn ws_route(
    State(activation): State<Arc<Activation>>,
    peer: Option<Extension<PeerAddress>>,
    headers: HeaderMap,
    uri: Uri,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let Some(_guard) = activation.gate.enter().await else {
        return unavailable("The dashboard is paused");
    };
    let settings = activation.settings.load();
    if let Err(response) = admit(&activation, &settings, &headers, &uri, peer_ip(peer), true) {
        return *response;
    }
    let Some(credential) = credential(&settings, &headers, uri.query()) else {
        return error(StatusCode::UNAUTHORIZED, "Missing or invalid bearer token");
    };
    let Ok(upgrade) = upgrade else {
        return error(StatusCode::BAD_REQUEST, "Expected a WebSocket upgrade");
    };
    let Some(slot) = SessionSlot::acquire(&activation.sessions, settings.max_subscribers) else {
        return unavailable("The dashboard session limit is reached");
    };
    let tasks = activation.tasks.clone();
    upgrade
        .max_message_size(MAX_CLIENT_MESSAGE_BYTES)
        .max_frame_size(MAX_CLIENT_MESSAGE_BYTES)
        .on_upgrade(move |socket| {
            tasks.track_future(session::run(socket, activation, slot, credential))
        })
}
