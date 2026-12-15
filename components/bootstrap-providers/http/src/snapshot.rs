// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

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
