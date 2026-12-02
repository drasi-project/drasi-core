// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, BootstrapSnapshot, ChangeEnvelope, ComponentId, GraphChangeCodec,
};
use drasi_core_types::models::{Element, SourceChange};
use drasi_http_common::bootstrap::{
    config::HttpBootstrapConfig as RestConfig,
    reader::{HttpSnapshotReader, SnapshotRequest},
};
use drasi_network_common::{
    client_tls::ClientTls,
    config::SecretString,
    http_client::{self, HttpVersion, MAX_REDIRECTS},
};
use drasi_plugin_sdk::{
    bootstrap::validate_subscriber_scope, QuiescentBootstrapProvider, ServedSource, SubscriberScope,
};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::{sync::mpsc, time::Instant};

/// Default `maxResponseBytes`.
pub(crate) const DEFAULT_MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound on `maxResponseBytes`.
pub(crate) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Default `outputCapacity`.
pub(crate) const DEFAULT_OUTPUT_CAPACITY: usize = 64;
/// Upper bound on `outputCapacity`.
pub(crate) const MAX_OUTPUT_CAPACITY: usize = 65_536;
/// Default `maxDurationMs`.
pub(crate) const DEFAULT_MAX_DURATION_MS: u64 = 300_000;
/// Default `shutdownTimeoutMs`.
pub(crate) const DEFAULT_SHUTDOWN_TIMEOUT_MS: u64 = 5_000;

fn response_bytes() -> usize {
    DEFAULT_MAX_RESPONSE_BYTES
}
fn output_capacity() -> usize {
    DEFAULT_OUTPUT_CAPACITY
}
fn duration_ms() -> u64 {
    DEFAULT_MAX_DURATION_MS
}
fn shutdown_ms() -> u64 {
    DEFAULT_SHUTDOWN_TIMEOUT_MS
}

/// The published configuration: the fields of [`HttpBootstrapConfig`] with
/// their serde defaults and the bounds `validate` enforces. `settings` is
/// the typed `drasi_http_common` bootstrap settings object (camelCase at
/// every level; an unknown key at any level is refused when parsed); its
/// endpoints' authentication secrets are secret positions.
pub fn definition() -> drasi_plugin_sdk::ConfigDefinition {
    use drasi_plugin_sdk::{ConfigDefinition, ConfigOption as Field, ConfigType::*};
    use serde_json::json;
    let auth = ConfigDefinition::try_new([
        Field::new(
            "type",
            String,
            true,
            "bearer, api-key, basic or oauth2-client-credentials.",
        )
        .allowed(
            ["bearer", "api-key", "basic", "oauth2-client-credentials"].map(|kind| json!(kind)),
        ),
        Field::new("token", String, false, "Bearer token (bearer).").secret(),
        Field::new(
            "location",
            String,
            false,
            "Where the API key goes (api-key): header or query.",
        )
        .allowed([json!("header"), json!("query")]),
        Field::new(
            "name",
            String,
            false,
            "Header or query parameter name of the API key (api-key).",
        ),
        Field::new("value", String, false, "The API key (api-key).").secret(),
        Field::new("username", String, false, "User name (basic)."),
        Field::new(
            "password",
            String,
            false,
            "Password (basic); empty when absent.",
        )
        .secret(),
        Field::new(
            "tokenUrl",
            String,
            false,
            "Token endpoint (oauth2-client-credentials).",
        ),
        Field::new(
            "clientId",
            String,
            false,
            "Client ID (oauth2-client-credentials).",
        ),
        Field::new(
            "clientSecret",
            String,
            false,
            "Client secret (oauth2-client-credentials).",
        )
        .secret(),
        Field::new(
            "scopes",
            Array,
            false,
            "Scopes requested (oauth2-client-credentials).",
        ),
    ])
    .expect("constant HTTP bootstrap authentication");
    let endpoint = ConfigDefinition::try_new([
        Field::new("url", String, true, "The http:// or https:// URL to read, without credentials or a fragment."),
        Field::new("method", String, false, "GET, POST or PUT.").allowed([json!("GET"), json!("POST"), json!("PUT")]),
        Field::map("headers", false, "Request headers.", Field::item(String, "One header value.")),
        Field::new("body", Json, false, "JSON request body (POST and PUT)."),
        Field::object("auth", false, "Authentication of the endpoint's requests.", auth),
        Field::new("pagination", Object, false, "Pagination: {type: offset-limit|page-number|cursor|link-header|next-url, ...} (see the README)."),
        Field::new("response", Object, true, "Response parsing and element mapping: {itemsPath, contentType, mappings} (see the README)."),
    ])
    .expect("constant HTTP bootstrap endpoint");
    let settings = ConfigDefinition::try_new([
        Field::array("endpoints", true, "HTTP endpoints to read, in order.", Field::item(Object, "One endpoint.").members(endpoint)),
        Field::new("timeoutSeconds", Integer, false, "Deadline of one request, in seconds.").default(30).minimum(1),
        Field::new("maxRetries", Integer, false, "Retries of a failed request.").default(3).minimum(0).maximum(100),
        Field::new("retryDelayMs", Integer, false, "First retry delay ceiling; it doubles per retry, with jitter, up to 60 s, and a 429 or 503 response's Retry-After raises it.").default(1000).minimum(0),
        Field::new("maxPages", Integer, false, "Pages read from one endpoint at most.").default(10_000).minimum(1),
    ])
    .expect("constant HTTP bootstrap settings");
    ConfigDefinition::try_new(
        [
            Field::object("settings", true, "HTTP endpoints to read. Every key is camelCase at every level; unknown keys are refused.", settings),
            Field::new("nodeLabels", Array, false, "Upper bound on the node labels read; empty reads every label. Each query's labels narrow it further.").default(json!([])),
            Field::new("relationLabels", Array, false, "Upper bound on the relation labels read; empty reads every label.").default(json!([])),
            Field::new("maxResponseBytes", Integer, false, "Largest response body accepted, in bytes.").default(DEFAULT_MAX_RESPONSE_BYTES as u64).minimum(1).maximum(MAX_RESPONSE_BYTES as u64),
            Field::new("outputCapacity", Integer, false, "Elements buffered between the HTTP reader and the query.").default(DEFAULT_OUTPUT_CAPACITY as u64).minimum(1).maximum(MAX_OUTPUT_CAPACITY as u64),
            Field::new("maxDurationMs", Integer, false, "Deadline for the whole snapshot.").default(DEFAULT_MAX_DURATION_MS).minimum(1),
            Field::new("shutdownTimeoutMs", Integer, false, "Bound on waiting for the reader to stop.").default(DEFAULT_SHUTDOWN_TIMEOUT_MS).minimum(1),
            Field::new("maxRedirects", Integer, false, "Redirects followed within the endpoint's origin (scheme, host and port); 0 follows none and fails on a redirect status.").default(0).minimum(0).maximum(u64::from(MAX_REDIRECTS)),
            Field::new("httpVersion", String, false, "http1 (HTTP/1.1 only), http2 (HTTP/2 only: ALPN over TLS, prior knowledge over http://) or auto (HTTP/2 when the server offers it through ALPN).").default(json!(HttpVersion::default())).allowed(HttpVersion::VALUES.map(|version| json!(version))),
        ]
        .into_iter()
        .chain(ClientTls::fields("The default roots are the bundled Mozilla roots.", true)),
    )
    .expect("constant HTTP bootstrap configuration")
}

/// The provider's configuration. The served source and stream are not
/// configured: the graph relation (the source whose bootstrap input the
/// provider is connected to) supplies them. `nodeLabels`/`relationLabels`
/// are an upper bound on what the provider reads (empty means every label);
/// each query's declared labels narrow it further.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HttpBootstrapConfig {
    pub settings: RestConfig,
    #[serde(default)]
    pub node_labels: Vec<String>,
    #[serde(default)]
    pub relation_labels: Vec<String>,
    #[serde(default = "response_bytes")]
    pub max_response_bytes: usize,
    #[serde(default = "output_capacity")]
    pub output_capacity: usize,
    #[serde(default = "duration_ms")]
    pub max_duration_ms: u64,
    #[serde(default = "shutdown_ms")]
    pub shutdown_timeout_ms: u64,
    #[serde(default)]
    pub max_redirects: u32,
    #[serde(default)]
    pub http_version: HttpVersion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ca_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_certificate_pem: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_client_private_key_pem: Option<SecretString>,
}

impl HttpBootstrapConfig {
    /// Parses and validates a configuration; unknown keys at any level fail.
    pub fn from_value(value: &serde_json::Value) -> Result<Self> {
        let config: Self = serde_json::from_value(value.clone())?;
        config.validate()?;
        Ok(config)
    }

    /// The client TLS settings of every endpoint.
    pub fn client_tls(&self) -> ClientTls {
        ClientTls {
            ca_pem: self.tls_ca_pem.clone(),
            certificate_pem: self.tls_client_certificate_pem.clone(),
            private_key_pem: self.tls_client_private_key_pem.clone(),
        }
    }

    fn validate(&self) -> Result<()> {
        HttpSnapshotReader::validate_bounded_config(&self.settings)?;
        self.client_tls().validate()?;
        ensure!(
            self.max_redirects <= MAX_REDIRECTS,
            "maxRedirects must not exceed {MAX_REDIRECTS}"
        );
        ensure!(
            (1..=MAX_RESPONSE_BYTES).contains(&self.max_response_bytes),
            "maxResponseBytes must be in 1..=33554432"
        );
        ensure!(
            (1..=MAX_OUTPUT_CAPACITY).contains(&self.output_capacity),
            "outputCapacity must be in 1..=65536"
        );
        ensure!(
            self.settings.max_retries <= 100 && self.settings.max_pages.unwrap_or(10_000) > 0,
            "maxRetries must not exceed 100 and maxPages must be positive"
        );
        for (name, millis) in [
            ("maxDurationMs", self.max_duration_ms),
            ("shutdownTimeoutMs", self.shutdown_timeout_ms),
        ] {
            ensure!(millis > 0, "{name} must be positive");
            Instant::now()
                .checked_add(Duration::from_millis(millis))
                .with_context(|| format!("{name} is not representable"))?;
        }
        Instant::now()
            .checked_add(Duration::from_secs(self.settings.timeout_seconds))
            .context("timeoutSeconds is not representable")?;
        Ok(())
    }
}

struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: tokio::sync::Mutex<()>,
}

pub struct HttpBootstrapProvider {
    config: HttpBootstrapConfig,
    served: ServedSource,
    labels: Option<BootstrapLabels>,
    shared: Arc<Shared>,
    pub(crate) subscriber_scope: Option<SubscriberScope>,
}

impl HttpBootstrapProvider {
    /// A provider emitting `served`'s namespace and stream, selecting only
    /// elements whose labels the query declared (`labels`, `None` = all)
    /// within the configured labels.
    pub fn new(
        config: HttpBootstrapConfig,
        served: ServedSource,
        labels: Option<BootstrapLabels>,
    ) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            shared: Arc::new(Shared {
                worker: SnapshotWorker::new(
                    "HTTP snapshot",
                    Duration::from_millis(config.shutdown_timeout_ms),
                ),
                lifecycle: tokio::sync::Mutex::new(()),
            }),
            config,
            served,
            labels,
            subscriber_scope: None,
        })
    }
}

/// Whether the query's declared labels select a mapped change. The configured
/// labels already bounded what the reader produced.
pub(crate) fn requested(labels: Option<&BootstrapLabels>, change: &SourceChange) -> bool {
    let Some(labels) = labels else {
        return true;
    };
    let element = match change {
        SourceChange::Insert { element } | SourceChange::Update { element, .. } => element,
        _ => return true,
    };
    match element {
        Element::Node { metadata, .. } => metadata
            .labels
            .iter()
            .any(|label| labels.requests_node(label)),
        Element::Relation { metadata, .. } => metadata
            .labels
            .iter()
            .any(|label| labels.requests_relation(label)),
    }
}

struct Reader {
    receiver: mpsc::Receiver<ChangeEnvelope>,
    shared: Arc<Shared>,
    cancel: SnapshotRun,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[async_trait]
impl QuiescentBootstrapProvider for HttpBootstrapProvider {
    fn validate_subscriber_scope(
        &self,
        instance_id: &str,
        graph_id: &str,
        component_id: &ComponentId,
    ) -> Result<()> {
        validate_subscriber_scope(
            self.subscriber_scope.as_ref(),
            instance_id,
            graph_id,
            component_id,
            "HTTP snapshot",
        )
    }

    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        ensure!(
            !self.shared.worker.is_owned().await,
            "HTTP snapshot requires awaited cleanup before another snapshot"
        );
        let config = self.config.clone();
        let served = self.served.clone();
        let labels = self.labels.clone();
        let (outputs, receiver) = mpsc::channel(config.output_capacity);
        let cancel = self.shared.worker.spawn(|worker_cancel| async move {
            let work = async {
                let client = http_client::builder(
                    &config.client_tls(),
                    config.max_redirects,
                    config.http_version,
                )?
                .build()
                .context("Failed to build HTTP client")?;
                let reader = HttpSnapshotReader::bounded(
                    config.settings.clone(),
                    client,
                    config.max_response_bytes,
                )?;
                let mut sequence = 0u64;
                reader
                    .read(
                        SnapshotRequest {
                            source_id: &served.source,
                            node_labels: &config.node_labels,
                            relation_labels: &config.relation_labels,
                        },
                        |change| {
                            let selected = requested(labels.as_ref(), &change);
                            let next = if selected {
                                sequence.checked_add(1)
                            } else {
                                Some(sequence)
                            };
                            if let (true, Some(next)) = (selected, next) {
                                sequence = next;
                            }
                            let stream = served.stream.clone();
                            let outputs = &outputs;
                            async move {
                                if !selected {
                                    return Ok(());
                                }
                                let sequence = next.context("HTTP snapshot sequence exhausted")?;
                                let envelope = GraphChangeCodec::encode_change(
                                    change,
                                    stream,
                                    sequence,
                                    Some(chrono::Utc::now()),
                                )?;
                                outputs.send(envelope).await.context("HTTP snapshot reader closed")?;
                                Ok(())
                            }
                        },
                    )
                    .await?;
                Result::<bool>::Ok(true)
            };
            tokio::select! {
                biased;
                _ = worker_cancel.cancelled() => Ok(false),
                result = tokio::time::timeout(Duration::from_millis(config.max_duration_ms), work) =>
                    result.context("HTTP snapshot exceeded maxDurationMs").and_then(|result| result),
            }
        })
        .await?;
        let reader = Reader {
            receiver,
            shared: self.shared.clone(),
            cancel,
        };
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::try_unfold(
                reader,
                |mut reader| async move {
                    ensure!(!reader.cancel.is_cancelled(), "HTTP snapshot stopped");
                    let change = tokio::select! {
                        biased;
                        _ = reader.cancel.cancelled() => anyhow::bail!("HTTP snapshot stopped"),
                        change = reader.receiver.recv() => change,
                    };
                    if let Some(change) = change {
                        return Ok(Some((change, reader)));
                    }
                    let _lifecycle = reader.shared.lifecycle.lock().await;
                    ensure!(!reader.cancel.is_cancelled(), "HTTP snapshot stopped");
                    ensure!(
                        reader.shared.worker.join().await?.unwrap_or(false),
                        "HTTP snapshot did not complete"
                    );
                    Ok(None)
                },
            )),
            watermarks: Vec::new(),
        })
    }

    async fn stop(&self) -> Result<()> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        self.shared.worker.cancel();
        self.shared.worker.join().await?;
        Ok(())
    }
}
