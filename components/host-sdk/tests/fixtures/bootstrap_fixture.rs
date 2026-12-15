// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Test-only provider shared by C-boundary tests and the separately built fixture.

use async_trait::async_trait;
use bytes::Bytes;
use drasi_core::{
    interface::StorageDurability,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::graph::*;
use drasi_plugin_sdk as sdk;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::sync::{watch, Mutex};
use tokio_stream::Stream;

pub struct Factory {
    pub progress: bool,
}
impl sdk::BootstrapFactory for Factory {
    fn metadata(&self) -> sdk::BootstrapFactoryMetadata {
        sdk::BootstrapFactoryMetadata {
            implementation: ImplementationIdentity::try_new(
                if self.progress {
                    "fixture.bootstrap-provider/progress"
                } else {
                    "fixture.bootstrap-provider/plain"
                },
                "1",
            )
            .expect("constant bootstrap fixture identity"),
            configuration_version: 1,
            configuration: sdk::config::PublishedSchema {
                fields: BTreeMap::from([
                    (
                        "testSecret".into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type: sdk::config::ValueType::String,
                            required: false,
                            secret: true,
                        },
                    ),
                    (
                        "durability".into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type: sdk::config::ValueType::Object,
                            required: false,
                            secret: false,
                        },
                    ),
                    (
                        "mode".into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type: sdk::config::ValueType::String,
                            required: false,
                            secret: false,
                        },
                    ),
                    (
                        "count".into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type: sdk::config::ValueType::Integer,
                            required: false,
                            secret: false,
                        },
                    ),
                    (
                        "cleanupDelayMs".into(),
                        sdk::config::PublishedField {
                            constraint: None,
                            properties: None,
                            items: None,
                            derived: None,
                            location: false,
                            change: None,
                            value_type: sdk::config::ValueType::Integer,
                            required: false,
                            secret: false,
                        },
                    ),
                ]),
                allow_additional: false,
                conditions: Vec::new(),
            },
            source_progress: self.progress,
            independent_state: false,
            pairing: None,
            fingerprint_version: 1,
        }
    }
    /// A durable provider emitting its own fixture namespace.
    fn describe(
        &self,
        configuration: &serde_json::Value,
    ) -> anyhow::Result<sdk::BootstrapOutputDescription> {
        serde_json::from_value::<Configuration>(configuration.clone())?;
        Ok(sdk::BootstrapOutputDescription {
            completion: sdk::BootstrapCompletionKind::Durable,
            pairing: None,
            namespace: sdk::ElementNamespace::Own,
            identity: None,
        })
    }
    fn create(
        &self,
        request: &sdk::wire::CreateRequest,
        _session: &sdk::BootstrapSession,
        progress: Option<sdk::HostSourceProgress>,
    ) -> anyhow::Result<sdk::PluginBootstrapProvider> {
        let config: Configuration = serde_json::from_value(request.configuration.clone())?;
        anyhow::ensure!(config.count <= 100, "fixture count exceeds limit");
        anyhow::ensure!(
            config
                .test_secret
                .as_deref()
                .is_none_or(|value| value == "fixture-only"),
            "fixture secret was not resolved"
        );
        let invalid_reader = AtomicBool::new(config.mode == "forge-reader");
        Ok(sdk::PluginBootstrapProvider::Durable(Arc::new(Provider {
            config,
            progress,
            worker: Mutex::new(None),
            invalid_reader,
            pending: AtomicBool::new(true),
            prepares: AtomicUsize::new(0),
        })))
    }
}
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Configuration {
    test_secret: Option<String>,
    mode: String,
    count: u64,
    cleanup_delay_ms: u64,
    durability: StorageDurability,
}
impl Default for Configuration {
    fn default() -> Self {
        Self {
            test_secret: None,
            mode: "normal".into(),
            count: 3,
            cleanup_delay_ms: 0,
            durability: StorageDurability::LOCAL_PROCESS_RESTART,
        }
    }
}
struct Worker {
    cancel: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}
struct Provider {
    config: Configuration,
    progress: Option<sdk::HostSourceProgress>,
    worker: Mutex<Option<Worker>>,
    invalid_reader: AtomicBool,
    pending: AtomicBool,
    prepares: AtomicUsize,
}
impl Provider {
    async fn prepare_stateless(&self) -> anyhow::Result<BootstrapPreparation> {
        let initial = self.prepares.fetch_add(1, Ordering::SeqCst) == 0;
        if self.config.mode == "change-reader" {
            self.invalid_reader.store(true, Ordering::Release);
        }
        if let Some(progress) = &self.progress {
            progress.reader().snapshot()?;
        }
        Ok(match self.config.mode.as_str() {
            "reset" => BootstrapPreparation::ResetRequired,
            "refresh" => BootstrapPreparation::RefreshVolatile,
            "reset-once" if initial => BootstrapPreparation::ResetRequired,
            "refresh-once" if initial => BootstrapPreparation::RefreshVolatile,
            _ => BootstrapPreparation::Ready,
        })
    }
}
#[async_trait]
impl sdk::DurableBootstrapProvider for Provider {
    fn validate_subscriber_scope(&self, _: &str, _: &str, _: &ComponentId) -> anyhow::Result<()> {
        Ok(())
    }
    fn recovery_reader(&self) -> Option<drasi_contracts::SourceProgressView> {
        self.progress.as_ref().map(|progress| {
            let reader = progress.reader();
            if self.invalid_reader.load(Ordering::Acquire) {
                drasi_contracts::SourceProgressView::new(Arc::new(reader))
            } else {
                reader
            }
        })
    }
    async fn prepare(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapPreparation> {
        let Some(state) = state else {
            return self.prepare_stateless().await;
        };
        anyhow::ensure!(
            state.durability() == self.config.durability,
            "durability was not preserved"
        );
        if self.config.durability == StorageDurability::VOLATILE {
            return self.prepare_stateless().await;
        }
        let previous = state.read().await?;
        if previous.as_deref() == Some(b"complete".as_slice()) {
            self.pending.store(false, Ordering::Release);
            return self.prepare_stateless().await;
        }
        let bytes = if self.config.mode == "oversize" {
            Bytes::from(vec![1; MAX_BOOTSTRAP_STATE_BYTES + 1])
        } else if self.config.mode == "empty" {
            Bytes::new()
        } else {
            Bytes::from_static(b"initializing")
        };
        if self.config.mode == "ignore-error" {
            let _ = state.write(bytes).await;
        } else {
            state.write(bytes).await?;
            anyhow::ensure!(
                state.read().await?.as_deref() == Some(b"initializing".as_slice()),
                "initialization write not visible"
            );
        }
        if self.config.mode == "require-replay" {
            anyhow::ensure!(
                previous.as_deref() == Some(b"initializing".as_slice()),
                "initialization intent was lost"
            );
        }
        self.prepare_stateless().await
    }
    fn has_pending_snapshot(&self) -> anyhow::Result<bool> {
        Ok(self.pending.load(Ordering::Acquire) && self.config.mode != "no-snapshot")
    }
    async fn snapshot(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        if let Some(state) = state {
            if self.config.durability != StorageDurability::VOLATILE {
                anyhow::ensure!(
                    state.read().await?.as_deref() == Some(b"initializing".as_slice()),
                    "snapshot lost initialization state"
                );
            }
        }
        let mut worker = self.worker.lock().await;
        anyhow::ensure!(worker.is_none(), "snapshot worker not joined");
        let (cancel, mut cancellation) = watch::channel(false);
        let cleanup_delay = self.config.cleanup_delay_ms;
        let join = tokio::spawn(async move {
            while !*cancellation.borrow_and_update() {
                if cancellation.changed().await.is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(cleanup_delay)).await;
        });
        *worker = Some(Worker {
            cancel: cancel.clone(),
            join,
        });
        let count = self.config.count;
        let mode = self.config.mode.clone();
        let stream = async_stream::try_stream! {
            if mode == "pending" { std::future::pending::<()>().await; }
            if mode == "panic" { panic!("fixture bootstrap stream panic"); }
            for sequence in 1..=count {
                tokio::time::sleep(Duration::from_millis(1)).await;
                if mode == "stream-error" { Err(anyhow::anyhow!("fixture bootstrap stream failure"))?; }
                yield GraphChangeCodec::encode_change(
                    SourceChange::Insert { element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new("fixture", &sequence.to_string()),
                            labels: Arc::from([Arc::from("Item")]),
                            effective_from: sequence,
                        },
                        properties: ElementPropertyMap::from(json!({"value": sequence})),
                    }},
                    StreamId::try_new("fixture/out")?, sequence, None,
                )?;
            }
        };
        Ok(BootstrapSnapshot {
            changes: Box::pin(CancelStream {
                inner: Box::pin(stream),
                cancel,
            }),
            watermarks: vec![BootstrapWatermark {
                producer: None,
                stream: StreamId::try_new("fixture/out")?,
                source_id: None,
                sequence: count,
                position: Some(Bytes::from_static(&[0, 255, 128])),
            }],
        })
    }

    async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>> {
        Ok(vec![BootstrapWatermark {
            producer: None,
            stream: StreamId::try_new("fixture/other")?,
            source_id: Some(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                    .expect("fixture UUID"),
            ),
            sequence: u64::MAX,
            position: Some(Bytes::from_static(&[255, 0])),
        }])
    }
    fn completion_state(&self) -> anyhow::Result<Option<Bytes>> {
        if self.config.durability == StorageDurability::VOLATILE {
            return Ok(None);
        }
        Ok(Some(if self.config.mode == "bad-completion" {
            Bytes::from(vec![1; MAX_BOOTSTRAP_STATE_BYTES + 1])
        } else {
            Bytes::from_static(b"complete")
        }))
    }
    async fn stop(&self) -> anyhow::Result<()> {
        let mut worker = self.worker.lock().await;
        if let Some(worker) = worker.as_mut() {
            worker.cancel.send_replace(true);
            (&mut worker.join).await?;
        }
        *worker = None;
        Ok(())
    }
}
struct CancelStream {
    inner: Pin<Box<dyn Stream<Item = anyhow::Result<ChangeEnvelope>> + Send>>,
    cancel: watch::Sender<bool>,
}
impl Stream for CancelStream {
    type Item = anyhow::Result<ChangeEnvelope>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}
impl Drop for CancelStream {
    fn drop(&mut self) {
        self.cancel.send_replace(true);
    }
}
