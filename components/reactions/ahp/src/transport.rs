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

//! [`ahp::Transport`] over the WebSocket that `drasi-ahp-common` opens, so
//! the source and reaction share one connection stack (URL normalisation,
//! local sockets, token redaction and the cleartext-credential guard). The
//! upstream `ahp-ws` crate pins a newer `tokio-tungstenite`.

use std::time::Duration;

use ahp::{Transport, TransportError, TransportMessage};
use drasi_ahp_common::client::{open_websocket, AhpWebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

pub use drasi_ahp_common::client::redact_url;

/// AHP transport over a WebSocket, over TCP or a local socket.
pub struct WsTransport {
    inner: AhpWebSocket,
}

impl WsTransport {
    /// Connect to `url`, over `socket_path` when set (a Unix domain socket or
    /// a Windows named pipe; `url` then supplies the request path and query).
    /// `bearer_token` is sent as `Authorization: Bearer`; `sends_credentials`
    /// reports tokens sent after connecting, such as `authenticate` tokens.
    pub async fn connect(
        url: &str,
        socket_path: Option<&str>,
        bearer_token: Option<&str>,
        sends_credentials: bool,
        connect_timeout: Duration,
    ) -> anyhow::Result<Self> {
        let inner = open_websocket(
            url,
            socket_path,
            bearer_token,
            sends_credentials,
            connect_timeout,
        )
        .await?;
        Ok(Self { inner })
    }
}

impl Transport for WsTransport {
    async fn send(&mut self, msg: TransportMessage) -> Result<(), TransportError> {
        let frame = match msg {
            TransportMessage::Parsed(m) => Message::Text(
                serde_json::to_string(&m).map_err(|e| TransportError::Protocol(e.to_string()))?,
            ),
            TransportMessage::Text(s) => Message::Text(s),
            TransportMessage::Binary(b) => Message::Binary(b),
        };
        self.inner
            .send(frame)
            .await
            .map_err(|e| TransportError::Io(e.to_string()))
    }

    async fn recv(&mut self) -> Result<Option<TransportMessage>, TransportError> {
        loop {
            match self.inner.next().await {
                None | Some(Ok(Message::Close(_))) => return Ok(None),
                Some(Err(e)) => return Err(TransportError::Io(e.to_string())),
                Some(Ok(Message::Text(s))) => return Ok(Some(TransportMessage::Text(s))),
                Some(Ok(Message::Binary(b))) => return Ok(Some(TransportMessage::Binary(b))),
                Some(Ok(_)) => continue,
            }
        }
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        SinkExt::close(&mut self.inner)
            .await
            .map_err(|e| TransportError::Io(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn connects_to_endpoint_without_path_and_redacts_query() {
        let host = drasi_ahp_common::mock::MockAgentHost::start()
            .await
            .expect("mock host");
        // `code agent host` prints endpoints as `ws://host:port?tkn=…`.
        let url = format!("{}?tkn=secret", host.url());
        WsTransport::connect(&url, None, None, false, Duration::from_secs(5))
            .await
            .expect("connects with a root path");
        assert_eq!(redact_url(&url), format!("{}/?<redacted>", host.url()));
    }

    #[tokio::test]
    async fn refuses_credentials_over_cleartext_to_remote_hosts() {
        let err = WsTransport::connect(
            "ws://agents.example.com/?tkn=secret",
            None,
            None,
            false,
            Duration::from_secs(5),
        )
        .await
        .err()
        .expect("rejected");
        let message = format!("{err:#}");
        assert!(message.contains("unencrypted"), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}
