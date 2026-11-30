// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Pairs a tracked MySQL `transactions` source with its paired bootstrap
//! providers. The coordinator constructs the source and opens each query's
//! provider from the same request, so both use one identity, stream, server
//! id, table selection, keys and retention; the provider's configuration
//! repeats none of them.
//!
//! The source serves any number of subscribers. With `startFrom: snapshot` a
//! late subscriber takes its own coordinated snapshot while the source
//! streams; with `startFrom: position` a new subscriber takes no snapshot and
//! starts with the live stream. In both, a returning subscriber that the
//! source has passed catches up through a second, finite binlog reader from
//! the position it saved ([`MySqlCatchUp`]), so the source and its other
//! subscribers are never delayed; when the server no longer retains that
//! position, only that subscriber resets or fails.

use crate::{
    component::MySqlComponent,
    config::{Mode, SourceConfig},
    status_sink,
};
use anyhow::{Context, Result};
use async_trait::async_trait;

use drasi_contracts::{
    BootstrapCoordination, BootstrapLabels, BootstrapPreparation, BootstrapProtocol,
    BootstrapState, BootstrapWatermark, ComponentId, ComputationBootstrapSnapshot, SourceCatchUp,
    SourceProgressView, StreamId,
};
use drasi_mysql_common::replication::{
    coordination, live_start, ActivationCredentials, MySqlCatchUp, MySqlSnapshot, MySqlSource,
    StartFrom,
};
use drasi_plugin_sdk::{
    Component, ControlSender, CreateRequest, CreatedComponent, DurableBootstrapProvider,
    PluginSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapProgress,
};
use std::sync::{Arc, RwLock};

/// The coordination protocol of a source in `mode`, if the mode can pair.
pub fn protocol(mode: Mode) -> Option<BootstrapProtocol> {
    (mode == Mode::Transactions).then(|| coordination::protocol(coordination::TRANSACTIONS))
}

/// The source's coordination offer: its paired providers answer catch-up
/// requests from the binlog. A tracked source starting from a snapshot also
/// requires its paired provider's boundary before it streams; one starting
/// from a position streams at once.
pub fn offer(config: &SourceConfig) -> Option<BootstrapCoordination> {
    let required = match config.settings.start_from {
        StartFrom::Snapshot => true,
        StartFrom::Position => false,
        _ => return None,
    };
    protocol(config.mode).map(|protocol| BootstrapCoordination {
        protocol,
        required,
        catch_up: true,
    })
}

/// Adds the configured source's coordination offer to its description.
pub(crate) fn declare(
    mode: Mode,
    request: &drasi_plugin_sdk::wire::DescribeRequest,
    description: drasi_plugin_sdk::ComponentDescription,
) -> Result<drasi_plugin_sdk::ComponentDescription> {
    let config = SourceConfig::from_value(mode, &request.request.configuration)?;
    Ok(match offer(&config) {
        Some(offer) => description.with_coordination(offer),
        None => description,
    })
}

pub(crate) struct Coordinator {
    protocol: BootstrapProtocol,
    request: CreateRequest,
    config: SourceConfig,
    /// The progress of the query that owns the source's committed cursor.
    owner: SourceProgressView,
    activation: ActivationCredentials,
}

impl Coordinator {
    /// `config` is the request's configuration, already parsed and validated.
    pub(crate) fn new(
        request: &CreateRequest,
        config: SourceConfig,
        progress: SourceBootstrapProgress,
    ) -> Result<Self> {
        let scope = request
            .scope
            .as_ref()
            .context("MySQL coordination requires graph scope")?;
        let protocol = offer(&config)
            .with_context(|| {
                format!(
                    "MySQL {:?} source coordinates bootstrap only with startFrom: snapshot or position",
                    config.mode
                )
            })?
            .protocol;
        let SourceBootstrapProgress::Single(owner) = progress;
        anyhow::ensure!(
            owner.graph_id() == scope.graph_id,
            "MySQL coordinator progress belongs to another graph"
        );
        Ok(Self {
            protocol,
            request: request.clone(),
            config,
            owner,
            activation: Arc::new(RwLock::new(None)),
        })
    }

    fn instance(&self) -> Result<String> {
        Ok(self
            .request
            .scope
            .as_ref()
            .context("MySQL coordinator scope is missing")?
            .instance_id
            .clone())
    }

    fn validate_request(&self, request: &CreateRequest) -> Result<()> {
        let (expected, actual) = (
            self.request
                .scope
                .as_ref()
                .context("MySQL coordinator scope is missing")?,
            request
                .scope
                .as_ref()
                .context("MySQL source scope is missing")?,
        );
        anyhow::ensure!(
            request.id == self.request.id
                && request.implementation == self.request.implementation
                && request.configuration_version == self.request.configuration_version
                && request.configuration == self.request.configuration
                && actual.instance_id == expected.instance_id
                && actual.graph_id == expected.graph_id,
            "MySQL source does not match its actual coordinator binding"
        );
        Ok(())
    }
}

#[async_trait]
impl PluginSourceBootstrapCoordinator for Coordinator {
    fn protocol(&self) -> BootstrapProtocol {
        self.protocol.clone()
    }

    fn create_source(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        live: SourceBootstrapLiveProgress,
    ) -> Result<CreatedComponent> {
        self.validate_request(request)?;
        let id = request.id.clone();
        let stream = StreamId::try_new(self.config.stream.clone())?;
        let engine = self.config.engine_config(&id)?;
        let SourceBootstrapLiveProgress::Single(reader) = live;
        anyhow::ensure!(
            reader.component_id() == self.owner.component_id(),
            "MySQL live progress does not match the coordinator owner"
        );
        let source = if self.config.settings.start_from == StartFrom::Snapshot {
            MySqlSource::with_published_bootstrap(id.clone(), stream, engine, reader)?
        } else {
            MySqlSource::new(id.clone(), stream, engine, Some(reader))?
        };
        Ok(Component::Source(Box::new(MySqlComponent {
            config: self.config.clone(),
            source: source.with_status(status_sink(&id)),
            activation: Some(self.activation.clone()),
        }))
        .into())
    }

    fn open(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "MySQL bootstrap requires the actual progress of a subscriber of the source"
        );
        if self.config.settings.start_from != StartFrom::Snapshot {
            return Ok(Arc::new(LiveStart { progress }));
        }
        let source = self.request.id.clone();
        let stream = StreamId::try_new(self.config.stream.clone())?;
        let engine = self.config.engine_config(&source)?;
        let inner = MySqlSnapshot::new(source, stream, engine, progress)?;
        Ok(Arc::new(Provider {
            instance: self.instance()?,
            inner: inner
                .with_labels(labels.cloned())
                .with_activation(self.activation.clone()),
        }))
    }

    fn catches_up(&self) -> bool {
        true
    }

    /// A second, finite binlog reader from the position `query` saved; the
    /// query's labels do not apply, because it replays whole transactions as
    /// the source emitted them.
    fn open_catch_up(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        _labels: Option<&BootstrapLabels>,
        after: &SourceCatchUp,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "MySQL catch-up requires the actual progress of a subscriber of the source"
        );
        let source = self.request.id.clone();
        let stream = StreamId::try_new(self.config.stream.clone())?;
        let engine = self.config.engine_config(&source)?;
        let inner = MySqlCatchUp::new(source, stream, engine, progress, after.clone())?
            .with_activation(self.activation.clone());
        Ok(Arc::new(CatchUpProvider {
            instance: self.instance()?,
            inner,
        }))
    }

    /// Providers own their snapshot workers and are stopped individually.
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
}

/// A query's coordinated MySQL snapshot.
struct Provider {
    instance: String,
    inner: MySqlSnapshot,
}

#[async_trait]
impl DurableBootstrapProvider for Provider {
    fn validate_query_scope(&self, instance: &str, graph: &str, query: &ComponentId) -> Result<()> {
        anyhow::ensure!(
            self.instance == instance,
            "MySQL bootstrap belongs to another instance"
        );
        self.inner.validate_query_scope(instance, graph, query)
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        self.inner.recovery_reader()
    }
    async fn prepare(&self, state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        let state = state.context("MySQL bootstrap requires query-owned handover state")?;
        self.inner.prepare_with_state(state).await
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }
    async fn snapshot(
        &self,
        state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        let state = state.context("MySQL bootstrap requires query-owned handover state")?;
        self.inner.snapshot_with_state(state).await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot().await
    }
    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        self.inner.completion_state()
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}

/// A new subscriber of a source that starts from a position: it takes no
/// snapshot and starts with the live stream, so its session completes at
/// once with nothing.
struct LiveStart {
    progress: SourceProgressView,
}

#[async_trait]
impl DurableBootstrapProvider for LiveStart {
    fn validate_query_scope(
        &self,
        _instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> Result<()> {
        anyhow::ensure!(
            self.progress.graph_id() == graph && self.progress.component_id() == query,
            "MySQL live start belongs to another query"
        );
        Ok(())
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        Some(self.progress.clone())
    }
    async fn prepare(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        Ok(BootstrapPreparation::Ready)
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }
    async fn snapshot(
        &self,
        _state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        Ok(live_start())
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        Ok(Vec::new())
    }
    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
}

/// A returning query's catch-up from the binlog.
struct CatchUpProvider {
    instance: String,
    inner: MySqlCatchUp,
}

#[async_trait]
impl DurableBootstrapProvider for CatchUpProvider {
    fn validate_query_scope(&self, instance: &str, graph: &str, query: &ComponentId) -> Result<()> {
        anyhow::ensure!(
            self.instance == instance,
            "MySQL catch-up belongs to another instance"
        );
        self.inner.validate_query_scope(instance, graph, query)
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        self.inner.recovery_reader()
    }
    async fn prepare(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        self.inner.prepare().await
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }
    async fn snapshot(
        &self,
        _state: Option<&dyn BootstrapState>,
    ) -> Result<ComputationBootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot()
    }
    /// The query's handover state from its snapshot stays as it is.
    fn completion_state(&self) -> Result<Option<bytes::Bytes>> {
        Ok(None)
    }
    async fn stop(&self) -> Result<()> {
        self.inner.stop().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(mode: Mode, start: &str) -> Result<SourceConfig> {
        let mut value = serde_json::json!({
            "stream": "items/out", "database": "app", "user": "drasi", "startFrom": start,
            "tables": ["items"]
        });
        if start == "position" {
            value["startBinlogFile"] = serde_json::json!("binlog.000001");
            value["startBinlogPosition"] = serde_json::json!(4);
        }
        SourceConfig::from_value(mode, &value)
    }

    #[test]
    fn tracked_starts_offer_catch_up_and_a_snapshot_start_requires_its_provider() -> Result<()> {
        let offered = offer(&config(Mode::Transactions, "snapshot")?).context("offered")?;
        assert!(offered.required);
        assert!(
            offered.catch_up,
            "paired providers answer catch-up requests"
        );
        assert_eq!(Some(offered.protocol), protocol(Mode::Transactions));
        let position = offer(&config(Mode::Transactions, "position")?).context("position")?;
        assert!(
            !position.required && position.catch_up,
            "a position start streams at once and catches its subscribers up"
        );
        for mode in [
            Mode::Changes,
            Mode::UntrackedTransactions,
            Mode::PositionalChanges,
        ] {
            assert_eq!(protocol(mode), None, "untracked sources do not pair");
        }
        Ok(())
    }
}
