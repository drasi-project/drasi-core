// Copyright 2026 The Drasi Authors.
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

//! Minimal AHP JSON-RPC 2.0 client over WebSocket.
//!
//! The upstream `ahp::Client` fans notifications out through bounded
//! broadcast channels that silently skip messages when a consumer lags. A
//! Drasi source cannot tolerate silent gaps (the mirrored state would drift),
//! so this client delivers every server notification, in wire order, through
//! a bounded queue. If the consumer falls so far behind that the queue fills,
//! the connection is closed instead of dropping an event: the consumer sees
//! every queued event followed by [`ServerEvent::Closed`], and must reconnect
//! and resynchronise from fresh snapshots. Blocking the socket reader instead
//! is not an option because responses to the consumer's own requests arrive
//! on the same socket. It reuses the generated `ahp-types` wire types and the
//! workspace `tokio-tungstenite`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ahp_types::actions::ActionEnvelope;
use ahp_types::messages::{
    JsonRpcError, JsonRpcErrorResponse, JsonRpcMessage, JsonRpcNotification, JsonRpcRequest,
    JsonRpcVersion,
};
use ahp_types::notifications::{
    AuthRequiredParams, SessionAddedParams, SessionRemovedParams, SessionSummaryChangedParams,
};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use log::{debug, warn};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

use crate::sync::FatalAhpError;

/// JSON-RPC error code for "method not found".
const METHOD_NOT_FOUND: i32 = -32601;

/// A server-pushed event, in wire order.
#[derive(Debug, Clone)]
pub enum ServerEvent {
    /// `action` notification.
    Action(ActionEnvelope),
    /// `root/sessionAdded` notification.
    SessionAdded(SessionAddedParams),
    /// `root/sessionRemoved` notification.
    SessionRemoved(SessionRemovedParams),
    /// `root/sessionSummaryChanged` notification.
    SessionSummaryChanged(SessionSummaryChangedParams),
    /// `auth/required` notification.
    AuthRequired(AuthRequiredParams),
    /// The connection closed; no further events will arrive.
    Closed(String),
}

/// Error returned by [`AhpConnection::request`].
#[derive(Debug)]
pub enum RequestError {
    /// The server answered with a JSON-RPC error.
    Rpc(JsonRpcError),
    /// The request did not complete within the configured timeout.
    Timeout,
    /// The connection closed before a response arrived.
    Closed,
    /// The request or response could not be (de)serialized.
    Codec(String),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rpc(e) => write!(f, "AHP error {}: {}", e.code, e.message),
            Self::Timeout => write!(f, "AHP request timed out"),
            Self::Closed => write!(f, "AHP connection closed"),
            Self::Codec(e) => write!(f, "AHP codec error: {e}"),
        }
    }
}

impl std::error::Error for RequestError {}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, JsonRpcError>>>>>;

/// How server-pushed notifications are delivered to the consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventDelivery {
    /// Queue up to this many events. When the queue is full the connection
    /// is closed (never dropping an event silently).
    Bounded(usize),
    /// Discard all notifications (one-shot snapshot readers).
    Discard,
}

/// Ordered stream of server events for one connection.
pub struct ServerEvents {
    rx: mpsc::Receiver<ServerEvent>,
    close_reason: Arc<Mutex<Option<String>>>,
}

impl ServerEvents {
    /// Next event. After the last queued event of a closed connection this
    /// returns [`ServerEvent::Closed`] (repeatedly). Cancellation-safe.
    pub async fn recv(&mut self) -> ServerEvent {
        match self.rx.recv().await {
            Some(event) => event,
            None => ServerEvent::Closed(
                lock(&self.close_reason)
                    .clone()
                    .unwrap_or_else(|| "connection closed".to_string()),
            ),
        }
    }
}

/// An open AHP connection. Dropping it closes the socket.
pub struct AhpConnection {
    outbound: mpsc::UnboundedSender<Message>,
    pending: Pending,
    /// Set by the reader before it fails pending requests on exit.
    closed: Arc<AtomicBool>,
    next_id: AtomicU64,
    request_timeout: Duration,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for AhpConnection {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Install the ring crypto provider for rustls (idempotent).
fn ensure_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Open a local stream socket: a Windows named pipe (`\\.\pipe\…`).
#[cfg(windows)]
pub async fn open_local_socket(path: &str) -> std::io::Result<LocalStream> {
    const ERROR_PIPE_BUSY: i32 = 231;
    let mut attempts = 0;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            // Every pipe instance is in use; the server creates a new one shortly.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && attempts < 50 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => return other,
        }
    }
}

/// Open a local stream socket: a Unix domain socket.
#[cfg(unix)]
pub async fn open_local_socket(path: &str) -> std::io::Result<LocalStream> {
    tokio::net::UnixStream::connect(path).await
}

/// Parse an AHP endpoint, giving it an explicit `/` path when it has none.
///
/// `code agent host` prints endpoints such as `ws://localhost:1234?tkn=…`.
/// Requested verbatim that becomes `GET ?tkn=… HTTP/1.1`, which hosts reject
/// with `400 Bad Request`.
pub fn normalize_url(url: &str) -> Result<url::Url> {
    url::Url::parse(url.trim()).map_err(|e| anyhow!("invalid AHP URL '{}': {e}", redact_url(url)))
}

/// The endpoint without credentials or query string, for logs and status
/// messages. Hosts such as `code agent host` carry their connection token in
/// the query (`?tkn=…`).
pub fn redact_url(url: &str) -> String {
    match url::Url::parse(url.trim()) {
        Ok(mut parsed) => {
            let redacted = parsed.query().is_some();
            parsed.set_query(None);
            parsed.set_fragment(None);
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            let mut out = parsed.to_string();
            if redacted {
                out.push_str("?<redacted>");
            }
            out
        }
        Err(_) => "<invalid AHP URL>".to_string(),
    }
}

/// The stream of a local socket connection.
#[cfg(windows)]
pub type LocalStream = tokio::net::windows::named_pipe::NamedPipeClient;
/// The stream of a local socket connection.
#[cfg(unix)]
pub type LocalStream = tokio::net::UnixStream;

/// An open AHP WebSocket, over TCP (optionally TLS) or a local socket.
pub type AhpWebSocket = futures_util::future::Either<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    tokio_tungstenite::WebSocketStream<LocalStream>,
>;

/// Refuse to send credentials in cleartext to another machine.
///
/// A `ws://` endpoint that is not loopback must not carry a bearer token, a
/// connection token in its query (`?tkn=…`), or resource tokens pushed with
/// `authenticate`: anyone on the network path could read them and take over
/// the host's agents. Use `wss://`, a loopback address, or a local socket.
pub fn ensure_secure_transport(
    endpoint: &url::Url,
    socket_path: Option<&str>,
    sends_credentials: bool,
) -> Result<()> {
    let has_credentials =
        sends_credentials || endpoint.query().is_some() || !endpoint.username().is_empty();
    if socket_path.is_some() || !has_credentials || endpoint.scheme() != "ws" {
        return Ok(());
    }
    let loopback = match endpoint.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if loopback {
        return Ok(());
    }
    Err(anyhow::Error::new(FatalAhpError(format!(
        "refusing to send AHP credentials over unencrypted '{}'; use wss://, a loopback host, or socketPath",
        redact_url(endpoint.as_str())
    ))))
}

/// Open a WebSocket to an AHP host.
///
/// `bearer_token`, when set, is sent as an `Authorization: Bearer` header
/// on the upgrade request. When `socket_path` is set, the WebSocket
/// handshake runs over that local socket (a Unix domain socket, or a
/// Windows named pipe such as the one VS Code's own agent host listens
/// on) instead of TCP; `url` still supplies the request path and query
/// (for example `ws://localhost/?tkn=…`). `sends_credentials` reports
/// secrets the caller will send after connecting (such as `authenticate`
/// tokens), for [`ensure_secure_transport`]. Errors never include the
/// URL's query string.
pub async fn open_websocket(
    url: &str,
    socket_path: Option<&str>,
    bearer_token: Option<&str>,
    sends_credentials: bool,
    connect_timeout: Duration,
) -> Result<AhpWebSocket> {
    use futures_util::future::Either;

    ensure_crypto_provider();
    let endpoint = normalize_url(url)?;
    ensure_secure_transport(
        &endpoint,
        socket_path,
        sends_credentials || bearer_token.is_some(),
    )?;
    // Every message below shows the endpoint without its query string.
    let url = redact_url(url);
    let mut request = endpoint
        .as_str()
        .into_client_request()
        .with_context(|| format!("invalid AHP URL '{url}'"))?;
    if let Some(token) = bearer_token {
        let value =
            HeaderValue::from_str(&format!("Bearer {token}")).context("invalid bearer token")?;
        request.headers_mut().insert("Authorization", value);
    }
    let timed_out = || anyhow!("timed out connecting to AHP host at '{url}'");
    let handshake_error = |e: tokio_tungstenite::tungstenite::Error| {
        match &e {
        tokio_tungstenite::tungstenite::Error::Http(response)
            if response.status().as_u16() == 401 || response.status().as_u16() == 403 =>
        {
            anyhow::Error::new(FatalAhpError(format!(
                "AHP host at '{url}' rejected the connection ({}); check the bearer or connection token",
                response.status()
            )))
        }
        _ => anyhow::Error::new(e).context(format!("failed to connect to AHP host at '{url}'")),
    }
    };
    match socket_path {
        Some(path) => {
            let handshake = async {
                let io = open_local_socket(path)
                    .await
                    .with_context(|| format!("failed to open AHP socket '{path}'"))?;
                tokio_tungstenite::client_async_with_config(request, io, Some(websocket_config()))
                    .await
                    .map_err(handshake_error)
            };
            let (socket, _) = tokio::time::timeout(connect_timeout, handshake)
                .await
                .map_err(|_| timed_out())??;
            Ok(Either::Right(socket))
        }
        None => {
            let connect = tokio_tungstenite::connect_async_with_config(
                request,
                Some(websocket_config()),
                false,
            );
            let (socket, _) = tokio::time::timeout(connect_timeout, connect)
                .await
                .map_err(|_| timed_out())?
                .map_err(handshake_error)?;
            Ok(Either::Left(socket))
        }
    }
}

/// Largest WebSocket message or frame accepted from the host. Chat snapshots
/// carry full turn history (tool output included) and can exceed the
/// tungstenite default of 16 MiB on long-running sessions.
pub const MAX_MESSAGE_BYTES: usize = 256 << 20;

fn websocket_config() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
        max_message_size: Some(MAX_MESSAGE_BYTES),
        max_frame_size: Some(MAX_MESSAGE_BYTES),
        ..Default::default()
    }
}

impl AhpConnection {
    /// Open a connection to an AHP host with [`open_websocket`]. Returns the
    /// connection and the ordered stream of server events.
    pub async fn connect(
        url: &str,
        socket_path: Option<&str>,
        bearer_token: Option<&str>,
        sends_credentials: bool,
        connect_timeout: Duration,
        request_timeout: Duration,
        delivery: EventDelivery,
    ) -> Result<(Self, ServerEvents)> {
        let socket = open_websocket(
            url,
            socket_path,
            bearer_token,
            sends_credentials,
            connect_timeout,
        )
        .await?;
        Ok(Self::start(socket, request_timeout, delivery))
    }

    /// Run the reader and writer tasks for an established WebSocket.
    fn start(
        socket: AhpWebSocket,
        request_timeout: Duration,
        delivery: EventDelivery,
    ) -> (Self, ServerEvents) {
        let (mut sink, mut stream) = socket.split();
        let (outbound_tx, mut outbound_rx) = mpsc::unbounded_channel::<Message>();
        let capacity = match delivery {
            EventDelivery::Bounded(capacity) => capacity.max(1),
            EventDelivery::Discard => 1,
        };
        let (event_tx, event_rx) = mpsc::channel::<ServerEvent>(capacity);
        let event_tx = matches!(delivery, EventDelivery::Bounded(_)).then_some(event_tx);
        let close_reason = Arc::new(Mutex::new(None));
        let closed = Arc::new(AtomicBool::new(false));
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));

        let writer = tokio::spawn(async move {
            while let Some(message) = outbound_rx.recv().await {
                let close = matches!(message, Message::Close(_));
                if let Err(e) = sink.send(message).await {
                    debug!("AHP send failed: {e}");
                    break;
                }
                if close {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let reader_pending = pending.clone();
        let reader_outbound = outbound_tx.clone();
        let reader_close_reason = close_reason.clone();
        let reader_closed = closed.clone();
        let reader = tokio::spawn(async move {
            let reason = loop {
                let message = match stream.next().await {
                    Some(Ok(message)) => message,
                    Some(Err(e)) => break format!("WebSocket error: {e}"),
                    None => break "connection closed".to_string(),
                };
                let text = match message {
                    Message::Text(text) => text,
                    Message::Binary(bytes) => match String::from_utf8(bytes) {
                        Ok(text) => text,
                        Err(_) => {
                            warn!("Ignoring non-UTF-8 AHP frame");
                            continue;
                        }
                    },
                    Message::Close(frame) => {
                        break frame.map_or_else(
                            || "connection closed by host".to_string(),
                            |f| format!("connection closed by host: {}", f.reason),
                        )
                    }
                    _ => continue,
                };
                match serde_json::from_str::<JsonRpcMessage>(&text) {
                    Ok(message) => {
                        if let Err(overflow) = handle_inbound(
                            message,
                            &reader_pending,
                            &reader_outbound,
                            event_tx.as_ref(),
                        ) {
                            warn!("{overflow}; closing the AHP connection to resynchronise");
                            let _ = reader_outbound.send(Message::Close(None));
                            break overflow;
                        }
                    }
                    Err(e) => warn!("Ignoring malformed AHP message: {e}"),
                }
            };
            debug!("AHP connection closed: {reason}");
            // Mark closed before failing pending requests so a request
            // registered concurrently observes one or the other.
            reader_closed.store(true, Ordering::SeqCst);
            fail_pending(&reader_pending);
            *lock(&reader_close_reason) = Some(reason);
            // Dropping the sender lets the consumer drain queued events and
            // then observe `Closed`.
            drop(event_tx);
        });

        (
            Self {
                outbound: outbound_tx,
                pending,
                closed,
                next_id: AtomicU64::new(1),
                request_timeout,
                tasks: vec![reader, writer],
            },
            ServerEvents {
                rx: event_rx,
                close_reason,
            },
        )
    }

    /// Send a JSON-RPC request and await its typed result.
    pub async fn request<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        params: P,
    ) -> std::result::Result<R, RequestError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let params =
            serde_json::to_value(params).map_err(|e| RequestError::Codec(e.to_string()))?;
        let message = JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: JsonRpcVersion::V2,
            id,
            method: method.to_string(),
            params: (!params.is_null()).then_some(params),
        });
        let text =
            serde_json::to_string(&message).map_err(|e| RequestError::Codec(e.to_string()))?;

        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        if self.closed.load(Ordering::SeqCst) || self.outbound.send(Message::Text(text)).is_err() {
            lock(&self.pending).remove(&id);
            return Err(RequestError::Closed);
        }
        let result = match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => return Err(RequestError::Closed),
            Err(_) => {
                lock(&self.pending).remove(&id);
                return Err(RequestError::Timeout);
            }
        };
        let value = result.map_err(RequestError::Rpc)?;
        serde_json::from_value(value).map_err(|e| RequestError::Codec(e.to_string()))
    }

    /// Send a JSON-RPC notification.
    pub fn notify<P: Serialize>(&self, method: &str, params: P) -> Result<()> {
        let params = serde_json::to_value(params)?;
        let message = JsonRpcMessage::Notification(JsonRpcNotification {
            jsonrpc: JsonRpcVersion::V2,
            method: method.to_string(),
            params: (!params.is_null()).then_some(params),
        });
        let text = serde_json::to_string(&message)?;
        if self.outbound.send(Message::Text(text)).is_err() {
            bail!("AHP connection closed");
        }
        Ok(())
    }

    /// Close the connection gracefully.
    pub fn close(&self) {
        let _ = self.outbound.send(Message::Close(None));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fail_pending(pending: &Pending) {
    // Dropping the senders resolves waiters with `RequestError::Closed`.
    lock(pending).clear();
}

/// Route one inbound message. Returns `Err(reason)` when a notification
/// cannot be queued because the event queue is full.
fn handle_inbound(
    message: JsonRpcMessage,
    pending: &Pending,
    outbound: &mpsc::UnboundedSender<Message>,
    events: Option<&mpsc::Sender<ServerEvent>>,
) -> std::result::Result<(), String> {
    match message {
        JsonRpcMessage::SuccessResponse(r) => {
            if let Some(tx) = lock(pending).remove(&r.id) {
                let _ = tx.send(Ok(r.result));
            }
        }
        JsonRpcMessage::ErrorResponse(r) => {
            if let Some(tx) = lock(pending).remove(&r.id) {
                let _ = tx.send(Err(r.error));
            }
        }
        JsonRpcMessage::Notification(n) => {
            let Some(events) = events else {
                return Ok(());
            };
            let params = n.params.unwrap_or(Value::Null);
            let event = match n.method.as_str() {
                "action" => decode(params).map(ServerEvent::Action),
                "root/sessionAdded" => decode(params).map(ServerEvent::SessionAdded),
                "root/sessionRemoved" => decode(params).map(ServerEvent::SessionRemoved),
                "root/sessionSummaryChanged" => {
                    decode(params).map(ServerEvent::SessionSummaryChanged)
                }
                "auth/required" => decode(params).map(ServerEvent::AuthRequired),
                other => {
                    debug!("Ignoring AHP notification '{other}'");
                    return Ok(());
                }
            };
            match event {
                Ok(event) => match events.try_send(event) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        return Err(format!(
                            "AHP event queue overflow ({} events buffered)",
                            events.max_capacity()
                        ));
                    }
                    // Consumer gone; nothing left to deliver to.
                    Err(mpsc::error::TrySendError::Closed(_)) => {}
                },
                Err(e) => warn!("Ignoring undecodable AHP '{}' notification: {e}", n.method),
            }
        }
        JsonRpcMessage::Request(r) => {
            // This client exposes no client-side resources.
            let response = JsonRpcMessage::ErrorResponse(JsonRpcErrorResponse {
                jsonrpc: JsonRpcVersion::V2,
                id: r.id,
                error: JsonRpcError {
                    code: METHOD_NOT_FOUND,
                    message: format!("method '{}' not supported by Drasi", r.method),
                    data: None,
                },
            });
            if let Ok(text) = serde_json::to_string(&response) {
                let _ = outbound.send(Message::Text(text));
            }
        }
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(value: Value) -> serde_json::Result<T> {
    serde_json::from_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::WebSocketStream;

    const WAIT: Duration = Duration::from_secs(10);

    type ServerSocket = WebSocketStream<TcpStream>;

    /// Connect a client to a one-shot in-test WebSocket server whose frames
    /// the test drives directly.
    async fn connect_pair(delivery: EventDelivery) -> (AhpConnection, ServerEvents, ServerSocket) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            tokio_tungstenite::accept_async(tcp)
                .await
                .expect("handshake")
        });
        let (connection, events) =
            AhpConnection::connect(&url, None, None, false, WAIT, WAIT, delivery)
                .await
                .expect("connect");
        let server = tokio::time::timeout(WAIT, server)
            .await
            .expect("server accept timed out")
            .expect("server task");
        (connection, events, server)
    }

    /// Next text frame from the client, parsed as JSON.
    async fn next_json(server: &mut ServerSocket) -> Value {
        loop {
            let message = tokio::time::timeout(WAIT, server.next())
                .await
                .expect("timed out waiting for client frame")
                .expect("client closed")
                .expect("server read");
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).expect("client sent JSON");
            }
        }
    }

    async fn send_json(server: &mut ServerSocket, value: Value) {
        server
            .send(Message::Text(value.to_string()))
            .await
            .expect("server send");
    }

    fn session_removed(n: usize) -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "root/sessionRemoved",
            "params": { "channel": "ahp:/root", "session": format!("ahp:/session/{n}") }
        })
    }

    #[tokio::test]
    async fn request_matches_response_id_and_ignores_bad_frames() {
        let (connection, _events, mut server) = connect_pair(EventDelivery::Bounded(16)).await;

        let host = async {
            let request = next_json(&mut server).await;
            assert_eq!(request["method"], "ping");
            let id = request["id"].as_u64().expect("numeric id");
            server
                .send(Message::Text("not json".into()))
                .await
                .expect("send");
            server
                .send(Message::Binary(vec![0xff, 0xfe]))
                .await
                .expect("send");
            send_json(
                &mut server,
                json!({ "jsonrpc": "2.0", "id": id + 1000, "result": { "wrong": true } }),
            )
            .await;
            // A server-initiated request is answered with "method not found".
            send_json(
                &mut server,
                json!({ "jsonrpc": "2.0", "id": 77, "method": "client/whatever" }),
            )
            .await;
            let reply = next_json(&mut server).await;
            assert_eq!(reply["id"], 77);
            assert_eq!(reply["error"]["code"], METHOD_NOT_FOUND);
            send_json(
                &mut server,
                json!({ "jsonrpc": "2.0", "id": id, "result": { "pong": 1 } }),
            )
            .await;

            // The reader survived the bad frames: a second request works too.
            let request = next_json(&mut server).await;
            let id = request["id"].as_u64().expect("numeric id");
            send_json(
                &mut server,
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "nope" } }),
            )
            .await;
        };
        let client = async {
            let first: Value = connection.request("ping", json!({})).await.expect("ping");
            let second = connection.request::<_, Value>("again", json!({})).await;
            (first, second)
        };
        let ((first, second), ()) =
            tokio::time::timeout(WAIT, async { tokio::join!(client, host) })
                .await
                .expect("timed out");
        assert_eq!(first, json!({ "pong": 1 }));
        match second {
            Err(RequestError::Rpc(e)) => assert_eq!(e.message, "nope"),
            other => panic!("expected RPC error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn pending_requests_fail_when_server_closes() {
        let (connection, mut events, mut server) = connect_pair(EventDelivery::Bounded(16)).await;

        let host = async {
            // Both requests are pending once the server has read them.
            next_json(&mut server).await;
            next_json(&mut server).await;
            server.close(None).await.expect("close");
        };
        let client = async {
            tokio::join!(
                connection.request::<_, Value>("one", json!({})),
                connection.request::<_, Value>("two", json!({})),
            )
        };
        let ((one, two), ()) = tokio::time::timeout(WAIT, async { tokio::join!(client, host) })
            .await
            .expect("timed out");
        assert!(matches!(one, Err(RequestError::Closed)), "got {one:?}");
        assert!(matches!(two, Err(RequestError::Closed)), "got {two:?}");

        let event = tokio::time::timeout(WAIT, events.recv())
            .await
            .expect("timed out");
        assert!(matches!(event, ServerEvent::Closed(_)), "got {event:?}");
        let late = connection.request::<_, Value>("late", json!({})).await;
        assert!(matches!(late, Err(RequestError::Closed)), "got {late:?}");
    }

    #[tokio::test]
    async fn event_queue_overflow_closes_instead_of_dropping() {
        let (_connection, mut events, mut server) = connect_pair(EventDelivery::Bounded(2)).await;

        for n in 0..5 {
            send_json(&mut server, session_removed(n)).await;
        }
        // The client closes the socket once the third event cannot be queued.
        let saw_close = tokio::time::timeout(WAIT, async {
            while let Some(message) = server.next().await {
                if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                    return true;
                }
            }
            true
        })
        .await
        .expect("client never closed the connection");
        assert!(saw_close);

        for n in 0..2 {
            match tokio::time::timeout(WAIT, events.recv())
                .await
                .expect("timed out")
            {
                ServerEvent::SessionRemoved(p) => {
                    assert_eq!(p.session, format!("ahp:/session/{n}"))
                }
                other => panic!("expected queued event {n}, got {other:?}"),
            }
        }
        match tokio::time::timeout(WAIT, events.recv())
            .await
            .expect("timed out")
        {
            ServerEvent::Closed(reason) => assert!(reason.contains("overflow"), "{reason}"),
            other => panic!("expected Closed after queued events, got {other:?}"),
        }
    }

    #[test]
    fn ensure_secure_transport_guards_cleartext_credentials() {
        let check = |url: &str, socket: Option<&str>, sends: bool| {
            ensure_secure_transport(&normalize_url(url).expect("valid"), socket, sends)
        };
        for (url, sends) in [
            ("ws://agents.example.com:4000/?tkn=s3cr3t", false),
            ("ws://user:s3cr3t@agents.example.com/", false),
            ("ws://10.0.0.5:4000/", true),
        ] {
            let err = check(url, None, sends).expect_err(url);
            assert!(err.downcast_ref::<FatalAhpError>().is_some(), "{url}");
            assert!(!format!("{err:#}").contains("s3cr3t"), "{err:#}");
        }
        for (url, sends) in [
            ("wss://agents.example.com/?tkn=s3cr3t", true),
            ("ws://localhost:4000/?tkn=s3cr3t", true),
            ("ws://LOCALHOST:4000/", true),
            ("ws://127.0.0.1:4000/?tkn=s3cr3t", true),
            ("ws://[::1]:4000/?tkn=s3cr3t", true),
            ("ws://agents.example.com:4000/", false),
        ] {
            assert!(check(url, None, sends).is_ok(), "{url}");
        }
        assert!(check(
            "ws://agents.example.com/?tkn=s3cr3t",
            Some("/run/ahp.sock"),
            true
        )
        .is_ok());
    }

    #[tokio::test]
    async fn bearer_token_over_cleartext_remote_is_rejected_before_connecting() {
        let err = AhpConnection::connect(
            "ws://agents.example.invalid:4000/",
            None,
            Some("s3cr3t"),
            false,
            WAIT,
            WAIT,
            EventDelivery::Discard,
        )
        .await
        .err()
        .expect("must refuse");
        assert!(err.downcast_ref::<FatalAhpError>().is_some(), "{err:#}");
        assert!(!format!("{err:#}").contains("s3cr3t"), "{err:#}");
    }

    #[test]
    fn normalize_url_adds_root_path_before_query() {
        // Format printed by `code agent host`.
        let url = normalize_url("ws://localhost:48765?tkn=secret").expect("valid");
        let request = url.as_str().into_client_request().expect("request");
        assert_eq!(
            request.uri().path_and_query().map(|p| p.as_str()),
            Some("/?tkn=secret")
        );
        assert_eq!(
            normalize_url(" wss://host/ahp ").expect("valid").as_str(),
            "wss://host/ahp"
        );
        assert!(normalize_url("not a url").is_err());
    }

    #[test]
    fn redact_url_hides_query_and_credentials() {
        assert_eq!(
            redact_url("ws://localhost:48765?tkn=secret"),
            "ws://localhost:48765/?<redacted>"
        );
        assert_eq!(redact_url("wss://user:pw@host/ahp"), "wss://host/ahp");
        assert_eq!(redact_url("not a url ?tkn=secret"), "<invalid AHP URL>");
    }
}
