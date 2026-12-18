// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! One owned, bounded Kubernetes list reader per subscriber session.

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_kubernetes_common::{
    clock, errors, mapping, targets, ApiFailure, DefaultClientProvider, Mapper, NamespaceScope,
    SharedClientProvider, Target, OWNS,
};
use drasi_plugin_sdk::contracts::{
    runtime::workers::{SnapshotRun, SnapshotWorker},
    BootstrapLabels, BootstrapSnapshot, ChangeEnvelope, GraphChangeCodec,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{QuiescentBootstrapProvider, ServedSource};
use futures::TryStreamExt;
use http_body_util::BodyExt;
use kube::api::{ApiResource, DynamicObject, ObjectList};
use serde::{de::DeserializeOwned, Deserialize};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc;

use crate::KubernetesBootstrapConfig;

struct Shared {
    worker: SnapshotWorker<bool>,
    lifecycle: tokio::sync::Mutex<()>,
}

/// A standalone snapshot using shared object IDs, properties and owner relations.
pub struct KubernetesSnapshot {
    config: KubernetesBootstrapConfig,
    served: ServedSource,
    labels: Option<BootstrapLabels>,
    client: SharedClientProvider,
    shared: Arc<Shared>,
}

impl KubernetesSnapshot {
    /// Creates a provider with kube-client's configured connectivity.
    ///
    /// # Errors
    ///
    /// Refuses invalid configuration, without accessing files or the network.
    pub fn new(
        config: KubernetesBootstrapConfig,
        served: ServedSource,
        labels: Option<BootstrapLabels>,
    ) -> Result<Self> {
        Self::with_client_provider(config, served, labels, Arc::new(DefaultClientProvider))
    }

    /// Creates a provider with an injected client provider, without I/O.
    ///
    /// # Errors
    ///
    /// Refuses invalid configuration.
    pub fn with_client_provider(
        config: KubernetesBootstrapConfig,
        served: ServedSource,
        labels: Option<BootstrapLabels>,
        client: SharedClientProvider,
    ) -> Result<Self> {
        config.validate()?;
        Ok(Self {
            shared: Arc::new(Shared {
                worker: SnapshotWorker::new(
                    "Kubernetes snapshot",
                    Duration::from_millis(config.shutdown_timeout_ms),
                ),
                lifecycle: tokio::sync::Mutex::new(()),
            }),
            config,
            served,
            labels,
            client,
        })
    }
}

struct Reader {
    receiver: mpsc::Receiver<ChangeEnvelope>,
    shared: Arc<Shared>,
    run: SnapshotRun,
}

impl Reader {
    fn ensure_run(&self) -> Result<()> {
        ensure!(
            self.shared.worker.is_current(&self.run),
            "Kubernetes snapshot stopped"
        );
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.run.cancel();
    }
}

#[async_trait]
impl QuiescentBootstrapProvider for KubernetesSnapshot {
    async fn snapshot(&self) -> Result<BootstrapSnapshot> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        ensure!(
            !self.shared.worker.is_owned().await,
            "Kubernetes snapshot requires awaited cleanup before another snapshot"
        );
        let (output, receiver) = mpsc::channel(self.config.output_capacity);
        let work = Work {
            config: self.config.clone(),
            served: self.served.clone(),
            labels: self.labels.clone(),
            client: self.client.clone(),
            output,
            calls: 0,
            pages: 0,
            sequence: 0,
        };
        let duration = work.config.duration();
        let run = self
            .shared
            .worker
            .spawn(|cancel| async move {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Ok(false),
                    result = tokio::time::timeout(duration, work.read()) =>
                        result.context("Kubernetes snapshot exceeded maxDurationMs")
                            .and_then(|result| result.map(|()| true))
                            .map_err(errors::classify),
                }
            })
            .await?;
        let reader = Reader {
            receiver,
            shared: self.shared.clone(),
            run,
        };
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::try_unfold(
                reader,
                |mut reader| async move {
                    reader.ensure_run()?;
                    let change = tokio::select! {
                        biased;
                        _ = reader.run.cancelled() => anyhow::bail!("Kubernetes snapshot stopped"),
                        change = reader.receiver.recv() => change,
                    };
                    if let Some(change) = change {
                        return Ok(Some((change, reader)));
                    }
                    let _lifecycle = reader.shared.lifecycle.lock().await;
                    reader.ensure_run()?;
                    ensure!(
                        reader.shared.worker.join().await?.unwrap_or(false),
                        "Kubernetes snapshot did not complete"
                    );
                    Ok(None)
                },
            )),
            watermarks: Vec::new(),
        })
    }

    async fn stop(&self) -> Result<()> {
        let _lifecycle = self.shared.lifecycle.lock().await;
        self.shared.worker.stop().await
    }
}

struct Work {
    config: KubernetesBootstrapConfig,
    served: ServedSource,
    labels: Option<BootstrapLabels>,
    client: SharedClientProvider,
    output: mpsc::Sender<ChangeEnvelope>,
    calls: u32,
    pages: u32,
    sequence: u64,
}

#[derive(Deserialize)]
struct Discovery {
    resources: Vec<DiscoveredResource>,
}

#[derive(Deserialize)]
struct DiscoveredResource {
    name: String,
    kind: String,
    namespaced: bool,
    verbs: Vec<String>,
}

impl Work {
    fn selects_node(&self, kind: &str) -> bool {
        self.labels
            .as_ref()
            .is_none_or(|labels| labels.requests_node(kind))
    }

    fn selects_relations(&self) -> bool {
        self.config.selection.include_owner_relations
            && self
                .labels
                .as_ref()
                .is_none_or(|labels| labels.requests_relation(OWNS))
    }

    async fn read(mut self) -> Result<()> {
        let relations = self.selects_relations();
        let resources: Vec<_> = self
            .config
            .selection
            .resources
            .iter()
            .filter(|resource| self.selects_node(&resource.kind) || relations)
            .cloned()
            .collect();
        if resources.is_empty() {
            return Ok(());
        }
        // The current SDK supplies no activation-credential hook to bootstrap
        // factories. Use explicit connection settings, never a source's token.
        let client = self
            .client
            .client(&self.config.connection, None)
            .await
            .context("create the Kubernetes snapshot client")?;
        let mapper = Mapper::new(self.served.source.as_str(), self.config.selection.mapping());
        for resource in resources {
            let nodes = self.selects_node(&resource.kind);
            let (group, version) = resource.group_version()?;
            let path = if group.is_empty() {
                format!("/api/{version}")
            } else {
                format!("/apis/{group}/{version}")
            };
            let context = format!("discover {} {}", resource.api_version, resource.kind);
            let discovery: Discovery = self
                .request(
                    &client,
                    http::Request::get(path).body(Vec::new())?,
                    &context,
                )
                .await?;
            let discovered = discovery
                .resources
                .into_iter()
                .find(|entry| entry.kind == resource.kind && !entry.name.contains('/'))
                .ok_or_else(|| {
                    ApiFailure::unusable(&context, "resource kind was not discovered")
                })?;
            if !discovered.verbs.iter().any(|verb| verb == "list") {
                return Err(
                    ApiFailure::unusable(&context, "resource does not support list").into(),
                );
            }
            let api_resource = ApiResource {
                group: group.to_owned(),
                version: version.to_owned(),
                api_version: resource.api_version.clone(),
                kind: resource.kind.clone(),
                plural: discovered.name,
            };
            let namespaces = match (discovered.namespaced, self.config.selection.scope()) {
                (false, _) | (true, NamespaceScope::All) => vec![None],
                (true, NamespaceScope::Own) => {
                    vec![Some(client.default_namespace().to_owned())]
                }
                (true, NamespaceScope::Listed(namespaces)) => {
                    namespaces.into_iter().map(Some).collect()
                }
            };
            for namespace in namespaces {
                let target = Target {
                    kind: resource.kind.clone(),
                    api_version: resource.api_version.clone(),
                    resource: api_resource.clone(),
                    namespace,
                };
                self.list(&client, &mapper, &target, nodes, relations)
                    .await?;
            }
        }
        Ok(())
    }

    async fn list(
        &mut self,
        client: &kube::Client,
        mapper: &Mapper,
        target: &Target,
        nodes: bool,
        relations: bool,
    ) -> Result<()> {
        let api = target.api(client.clone());
        let context = format!("list {}", target.describe());
        let mut params = targets::list_params(&self.config.selection, self.config.page_size);
        loop {
            ensure!(
                self.pages < self.config.max_pages,
                "Kubernetes snapshot exceeded maxPages while attempting to {context}"
            );
            self.pages += 1;
            let request = kube::core::Request::new(api.resource_url()).list(&params)?;
            let page: ObjectList<DynamicObject> = self.request(client, request, &context).await?;
            ensure!(
                page.items.len() <= self.config.page_size as usize,
                "{context}: API returned more objects than pageSize"
            );
            for object in &page.items {
                let uid = mapping::uid(object).with_context(|| context.clone())?;
                let at = clock::observed_at();
                if nodes {
                    self.emit(SourceChange::Insert {
                        element: mapper
                            .node(&target.kind, object, at)
                            .with_context(|| format!("{context}: map object {uid}"))?,
                    })
                    .await?;
                }
                if relations {
                    for owner in mapper.owners(object) {
                        self.emit(SourceChange::Insert {
                            element: mapper.relation(&owner, &target.kind, uid, at),
                        })
                        .await?;
                    }
                }
            }
            match page.metadata.continue_.filter(|token| !token.is_empty()) {
                Some(token) => params = params.continue_token(&token),
                None => return Ok(()),
            }
        }
    }

    async fn emit(&mut self, change: SourceChange) -> Result<()> {
        let SourceChange::Insert { element } = &change else {
            anyhow::bail!("Kubernetes snapshot only emits inserts");
        };
        ensure!(
            serde_json::to_vec(element)?.len() <= self.config.max_element_bytes,
            "Kubernetes snapshot element exceeds maxElementBytes"
        );
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("Kubernetes snapshot sequence exhausted")?;
        let envelope = GraphChangeCodec::encode_change(
            change,
            self.served.stream.clone(),
            self.sequence,
            None,
        )?;
        self.output
            .send(envelope)
            .await
            .context("Kubernetes snapshot stream was dropped")
    }

    async fn request<T: DeserializeOwned>(
        &mut self,
        client: &kube::Client,
        request: http::Request<Vec<u8>>,
        context: &str,
    ) -> Result<T> {
        ensure!(
            self.calls < self.config.max_api_calls,
            "Kubernetes snapshot exceeded maxApiCalls while attempting to {context}"
        );
        self.calls += 1;
        let read = async {
            let response = client
                .send(request.map(kube::client::Body::from))
                .await
                .map_err(|error| ApiFailure::from_kube(context, error))?;
            let status = response.status();
            let mut chunks = response.into_body().into_data_stream();
            let mut bytes = Vec::new();
            while let Some(chunk) = chunks
                .try_next()
                .await
                .with_context(|| context.to_owned())?
            {
                ensure!(
                    chunk.len() <= self.config.max_response_bytes.saturating_sub(bytes.len()),
                    "{context}: response exceeds maxResponseBytes"
                );
                bytes.extend_from_slice(&chunk);
            }
            if !status.is_success() {
                let error: kube::core::Status =
                    serde_json::from_slice(&bytes).with_context(|| {
                        format!("{context}: HTTP {status} with an invalid status body")
                    })?;
                return Err(
                    ApiFailure::from_kube(context, kube::Error::Api(Box::new(error))).into(),
                );
            }
            serde_json::from_slice(&bytes).with_context(|| format!("{context}: decode response"))
        };
        tokio::time::timeout(self.config.request_timeout(), read)
            .await
            .with_context(|| format!("{context}: exceeded requestTimeoutMs"))?
    }
}
