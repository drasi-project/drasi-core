// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The query-scoped HTTP snapshot: one owned reader per snapshot, whose
//! elements reach the subscriber through a bounded channel.

use crate::rest::reader::{HttpSnapshotReader, SnapshotRequest};
use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_http_common::http_client;
use drasi_plugin_sdk::contracts::{
    runtime::workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, BootstrapSnapshot, ChangeEnvelope, ComponentId, GraphChangeCodec,
};
use drasi_plugin_sdk::types::models::{Element, SourceChange};
use drasi_plugin_sdk::{
    validate_subscriber_scope, QuiescentBootstrapProvider, ServedSource, SubscriberScope,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

use crate::config::HttpBootstrapConfig;

/// What the provider and its snapshot stream share: the owned reader, whose
/// run reports whether the snapshot completed, and the lock that orders
/// `snapshot`, the stream's final join and `stop`.
struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: tokio::sync::Mutex<()>,
}

/// A query-scoped HTTP snapshot: reads the configured REST endpoints and
/// emits the mapped elements in the served source's namespace and stream.
pub struct HttpBootstrapProvider {
    config: HttpBootstrapConfig,
    served: ServedSource,
    labels: Option<BootstrapLabels>,
    shared: Arc<Shared>,
    pub(crate) subscriber_scope: Option<SubscriberScope>,
}

impl HttpBootstrapProvider {
    /// Creates a provider emitting in `served`'s namespace and stream, selecting only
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

/// Returns whether the query's declared labels select a mapped change. The configured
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

/// The snapshot stream's side of a run; dropping it cancels the run.
struct Reader {
    receiver: mpsc::Receiver<ChangeEnvelope>,
    shared: Arc<Shared>,
    cancel: SnapshotRun,
}

impl Reader {
    /// Refuses a stream whose run was stopped or replaced, so it never reads
    /// from or joins a later run.
    fn ensure_run(&self) -> Result<()> {
        ensure!(
            self.shared.worker.is_current(&self.cancel),
            "HTTP snapshot stopped"
        );
        Ok(())
    }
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
                let reader = HttpSnapshotReader::new(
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
                            // Only the requested elements are numbered, from 1.
                            let envelope = requested(labels.as_ref(), &change)
                                .then(|| -> Result<ChangeEnvelope> {
                                    sequence = sequence
                                        .checked_add(1)
                                        .context("HTTP snapshot sequence exhausted")?;
                                    Ok(GraphChangeCodec::encode_change(
                                        change,
                                        served.stream.clone(),
                                        sequence,
                                        Some(chrono::Utc::now()),
                                    )?)
                                })
                                .transpose();
                            let outputs = &outputs;
                            async move {
                                if let Some(envelope) = envelope? {
                                    outputs
                                        .send(envelope)
                                        .await
                                        .context("HTTP snapshot reader closed")?;
                                }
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
                    reader.ensure_run()?;
                    let change = tokio::select! {
                        biased;
                        _ = reader.cancel.cancelled() => anyhow::bail!("HTTP snapshot stopped"),
                        change = reader.receiver.recv() => change,
                    };
                    if let Some(change) = change {
                        return Ok(Some((change, reader)));
                    }
                    let _lifecycle = reader.shared.lifecycle.lock().await;
                    reader.ensure_run()?;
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
        if let Err(error) = self.shared.worker.join().await {
            // A worker still owned did not stop in time; one that is gone
            // failed, and its stream and the worker already reported that.
            if self.shared.worker.is_owned().await {
                return Err(error);
            }
            log::debug!("HTTP snapshot failure seen again at stop: {error:#}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_plugin_sdk::contracts::StreamId;
    use futures::{StreamExt, TryStreamExt};

    fn provider(url: String) -> Result<HttpBootstrapProvider> {
        let config = HttpBootstrapConfig::from_value(&serde_json::json!({
            "settings": {
                "endpoints": [{
                    "url": url,
                    "response": {"mappings": [{"elementType": "node",
                        "template": {"id": "{{item.id}}", "labels": ["Item"]}}]}
                }],
                "maxRetries": 0
            }
        }))?;
        HttpBootstrapProvider::new(
            config,
            ServedSource {
                source: ComponentId::try_new("4a4b64d8-9d8b-5ddd-867d-2f925822946c")?,
                stream: StreamId::try_new("items/out")?,
            },
            None,
        )
    }

    /// A run that failed is reported by its stream and the worker, not again
    /// by `stop`.
    #[tokio::test]
    async fn stop_does_not_report_a_failed_run_again() -> Result<()> {
        // Nothing listens on the port once the listener is dropped.
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port(); // DevSkim: ignore DS137138
        let provider = provider(format!("http://127.0.0.1:{port}/items"))?; // DevSkim: ignore DS137138
        let _unpolled = provider.snapshot().await?;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !provider.shared.worker.is_finished().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        provider.stop().await?;
        assert!(!provider.shared.worker.is_owned().await);
        Ok(())
    }

    #[tokio::test]
    async fn a_stopped_stream_cannot_read_from_or_join_a_later_run() -> Result<()> {
        let app = axum::Router::new().route(
            "/items",
            axum::routing::get(|| async { axum::Json(serde_json::json!([{"id": 1}, {"id": 2}])) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?; // DevSkim: ignore DS137138
        let port = listener.local_addr()?.port();
        tokio::spawn(async move { axum::serve(listener, app).await });
        let provider = provider(format!("http://127.0.0.1:{port}/items"))?; // DevSkim: ignore DS137138
        let mut stale = provider.snapshot().await?.changes;
        provider.stop().await?;
        let current = provider.snapshot().await?.changes;
        assert!(
            stale.next().await.is_some_and(|item| item.is_err()),
            "the stopped run's stream is refused"
        );
        drop(stale);
        let records: Vec<_> = current.try_collect().await?;
        assert_eq!(records.len(), 2, "the later run is untouched");
        provider.stop().await?;
        Ok(())
    }
}
