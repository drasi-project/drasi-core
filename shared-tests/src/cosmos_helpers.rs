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

//! Test utilities for Azure Cosmos DB integration tests using the Dockerized
//! Azure Cosmos DB Linux vNext emulator via `testcontainers`.

use std::sync::Arc;
use std::time::Duration;

use testcontainers::core::IntoContainerPort;
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Default Docker image repository for the Azure Cosmos DB Linux vNext emulator.
pub const COSMOS_EMULATOR_IMAGE: &str = "mcr.microsoft.com/cosmosdb/linux/azure-cosmos-emulator";

/// Default Docker image tag for the Azure Cosmos DB Linux vNext emulator.
pub const COSMOS_EMULATOR_TAG: &str = "vnext-latest";

/// Well-known master key used by the Azure Cosmos DB emulator.
pub const COSMOS_EMULATOR_KEY: &str =
    "C2y6yDjf5/R+ob0N8A7Cgv30VRDJIWEHLM+4QDU5DE2nQ9nDuVTqobD4b8mGGyPMbIZnqyMsEcaGQy67XIw/Jw==";

/// Start a Dockerized Azure Cosmos DB Linux vNext emulator (or reuse an external
/// emulator if `DRASI_COSMOS_EMULATOR_ENDPOINT` is set) and return a guard that
/// manages container cleanup.
pub async fn setup_cosmos_emulator() -> CosmosEmulatorGuard {
    CosmosEmulatorGuard::new().await
}

#[allow(clippy::unwrap_used)]
async fn setup_cosmos_raw() -> (Option<ContainerAsync<GenericImage>>, String) {
    if let Ok(external) = std::env::var("DRASI_COSMOS_EMULATOR_ENDPOINT") {
        let trimmed = external.trim();
        if !trimmed.is_empty() {
            let endpoint = if trimmed.ends_with('/') {
                trimmed.to_string()
            } else {
                format!("{trimmed}/")
            };
            return (None, endpoint);
        }
    }

    // Retry container creation up to 5 times to work around Docker Desktop's
    // intermittent port-mapping bug (same pattern as redis_helpers.rs).
    for attempt in 0..5u32 {
        let image = GenericImage::new(COSMOS_EMULATOR_IMAGE, COSMOS_EMULATOR_TAG)
            .with_exposed_port(8081.tcp())
            .with_env_var("PROTOCOL", "http")
            .with_env_var("QUERY_BUFFER_SIZE_KB", "16384");

        let container = image
            .start()
            .await
            .expect("Failed to start Azure Cosmos DB vNext emulator container");

        match container.get_host_port_ipv4(8081).await {
            Ok(port) => {
                wait_for_http_ready(port, Duration::from_secs(90))
                    .await
                    .expect("Azure Cosmos DB vNext emulator failed readiness check");
                let endpoint = format!("http://127.0.0.1:{port}/"); // DevSkim: ignore DS137138 DS162092
                return (Some(container), endpoint);
            }
            Err(e) => {
                log::warn!(
                    "Cosmos emulator port mapping failed (attempt {}/5): {e}. Retrying...",
                    attempt + 1
                );
                let _ = container.stop().await;
                drop(container);
            }
        }
    }

    panic!("Failed to start Azure Cosmos DB emulator container with mapped port after 5 attempts");
}

async fn wait_for_http_ready(port: u16, timeout: Duration) -> anyhow::Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    let addr = format!("127.0.0.1:{port}"); // DevSkim: ignore DS162092

    loop {
        if let Ok(Ok(mut stream)) =
            tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(&addr)).await
        {
            let req = format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
            if stream.write_all(req.as_bytes()).await.is_ok() {
                let mut buf = Vec::with_capacity(1024);
                if let Ok(Ok(_)) =
                    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buf)).await
                {
                    let resp = String::from_utf8_lossy(&buf);
                    // Wait for a real HTTP 200/401 response from the Cosmos gateway
                    // (not 503 Service Unavailable or an aborted connection during boot).
                    if let Some(status_line) = resp.lines().next() {
                        if status_line.starts_with("HTTP/")
                            && (status_line.contains(" 200 ") || status_line.contains(" 401 "))
                        {
                            return Ok(());
                        }
                    }
                }
            }
        }

        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "Timed out after {}s waiting for Cosmos DB emulator HTTP readiness on {addr}",
                timeout.as_secs()
            );
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Guard wrapper for a Dockerized Azure Cosmos DB vNext emulator container.
#[derive(Clone)]
pub struct CosmosEmulatorGuard {
    inner: Arc<CosmosEmulatorGuardInner>,
}

struct CosmosEmulatorGuardInner {
    container: std::sync::Mutex<Option<ContainerAsync<GenericImage>>>,
    endpoint: String,
    key: String,
}

impl CosmosEmulatorGuard {
    /// Start a new Cosmos DB vNext emulator container and wait until it is ready.
    pub async fn new() -> Self {
        let (container, endpoint) = setup_cosmos_raw().await;
        let key = std::env::var("DRASI_COSMOS_EMULATOR_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .unwrap_or_else(|| COSMOS_EMULATOR_KEY.to_string());

        Self {
            inner: Arc::new(CosmosEmulatorGuardInner {
                container: std::sync::Mutex::new(container),
                endpoint,
                key,
            }),
        }
    }

    /// HTTP endpoint URL (e.g. `http://127.0.0.1:<port>/`).
    pub fn endpoint(&self) -> &str {
        &self.inner.endpoint
    }

    /// Emulator master key.
    pub fn key(&self) -> &str {
        &self.inner.key
    }

    /// Full Cosmos DB connection string (`AccountEndpoint=...;AccountKey=...;`).
    pub fn connection_string(&self) -> String {
        format!(
            "AccountEndpoint={};AccountKey={};",
            self.inner.endpoint, self.inner.key
        )
    }

    /// Explicitly stop and remove the container.
    pub async fn cleanup(self) {
        let container_to_stop = {
            if let Ok(mut guard) = self.inner.container.lock() {
                guard.take()
            } else {
                None
            }
        };

        if let Some(container) = container_to_stop {
            let id = container.id().to_string();
            if let Err(e) = container.stop().await {
                log::warn!("Error stopping Cosmos emulator container {id}: {e}");
            }
            drop(container);
        }
    }
}

impl Drop for CosmosEmulatorGuardInner {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.container.lock() {
            if let Some(container) = guard.take() {
                let id = container.id().to_string();
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            let _ = container.stop().await;
                            drop(container);
                        });
                    } else {
                        drop(container);
                    }
                }));
                log::debug!("Cosmos emulator container {id} cleaned up in Drop");
            }
        }
    }
}
