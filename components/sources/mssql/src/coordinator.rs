// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Pairs a SQL Server source that owns a barrier table with its coordinated
//! bootstrap provider. The coordinator constructs the source and opens each
//! subscriber's provider from the same request, so both use one identity,
//! stream, table selection, keys and barrier table: the source owns and
//! declares `barrierTable`, and erases the markers its providers write there.
//!
//! The coordinator also answers catch-up requests: a returning subscriber's
//! provider reads the CDC change tables from the subscriber's saved position
//! up to the head on its own session
//! ([`drasi_mssql_common::capture::catch_up`]), so the live source and its other
//! subscribers are never delayed or restarted.

use crate::{
    component::{ConnectorFactory, MsSqlSource},
    config::MsSqlSourceConfig,
    tiberius_connectors,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_mssql_common::capture::{
    catch_up::CatchUp,
    coordination,
    provider::{CredentialSource, SnapshotProvider},
};
use drasi_plugin_sdk::contracts::sync::MutexExt;
use drasi_plugin_sdk::contracts::{
    BootstrapCoordination, BootstrapLabels, BootstrapPreparation, BootstrapProtocol,
    BootstrapSnapshot, BootstrapState, BootstrapWatermark, ComponentId, SourceCatchUp,
    SourceProgressView, StreamId,
};
use drasi_plugin_sdk::{
    wire::CreateRequest, Component, ControlSender, CreatedComponent, DurableBootstrapProvider,
    PluginSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapProgress,
    SubscriberScope,
};
use std::sync::{Arc, Mutex};

/// Returns the source's coordination offer. Its paired providers catch returning
/// subscribers up from CDC history. With a barrier table they also hand a
/// new subscriber a gap-free snapshot; without one a new subscriber takes no
/// snapshot and starts with the live stream. The source still accepts an
/// unpaired snapshot.
pub fn offer(_config: &MsSqlSourceConfig) -> Option<BootstrapCoordination> {
    Some(BootstrapCoordination {
        protocol: coordination::protocol(),
        required: false,
        catch_up: true,
    })
}

/// Adds the configured source's coordination offer to its declaration.
pub(crate) fn declare(
    request: &drasi_plugin_sdk::wire::DeclareRequest,
    declaration: drasi_plugin_sdk::contracts::InstanceDeclaration,
) -> Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
    let config = MsSqlSourceConfig::from_value(&request.request.configuration)?;
    Ok(match offer(&config) {
        Some(offer) => {
            let relations = declaration.relations.clone().with_coordination(offer);
            declaration.with_relations(relations)
        }
        None => declaration,
    })
}

pub(crate) struct Coordinator {
    request: CreateRequest,
    config: MsSqlSourceConfig,
    /// The source's single progress owner, whose provider this coordinator
    /// opens.
    owner: SourceProgressView,
    /// The constructed source's credentials, once constructed.
    credentials: Mutex<Option<CredentialSource>>,
    connectors: ConnectorFactory,
}

impl Coordinator {
    pub(crate) fn new(
        request: &CreateRequest,
        config: MsSqlSourceConfig,
        progress: SourceBootstrapProgress,
    ) -> Result<Self> {
        let scope = request
            .scope
            .as_ref()
            .context("SQL Server coordination requires graph scope")?;
        let SourceBootstrapProgress::Single(owner) = progress;
        anyhow::ensure!(
            owner.graph_id() == scope.graph_id,
            "SQL Server coordinator progress belongs to another graph"
        );
        Ok(Self {
            request: request.clone(),
            config,
            owner,
            credentials: Mutex::new(None),
            connectors: tiberius_connectors(),
        })
    }

    /// Uses `connectors` for the source and its catch-ups (tests inject an
    /// in-memory database).
    #[cfg(test)]
    pub(crate) fn with_connectors(mut self, connectors: ConnectorFactory) -> Self {
        self.connectors = connectors;
        self
    }

    /// The constructed source's activation credentials, or its literal login
    /// before construction when no identity is bound.
    fn credential_source(&self) -> Result<CredentialSource> {
        let constructed = self
            .credentials
            .lock_checked("SQL Server coordinator credentials")?
            .clone();
        Ok(match constructed {
            Some(credentials) => credentials,
            None => {
                anyhow::ensure!(
                    !self.request.activation_credentials_bound,
                    "SQL Server paired bootstrap authenticates with its source's activation \
                     identity, which exists only once the source is constructed"
                );
                let literal = self.config.settings.literal_authentication();
                Arc::new(move || Ok(literal.clone()))
            }
        })
    }

    fn validate_request(&self, request: &CreateRequest) -> Result<()> {
        drasi_plugin_sdk::ensure_coordinated_request(&self.request, request, "SQL Server")
    }
}

#[async_trait]
impl PluginSourceBootstrapCoordinator for Coordinator {
    fn protocol(&self) -> BootstrapProtocol {
        coordination::protocol()
    }

    fn create_source(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        live: SourceBootstrapLiveProgress,
    ) -> Result<CreatedComponent> {
        self.validate_request(request)?;
        let SourceBootstrapLiveProgress::Single(reader) = live;
        anyhow::ensure!(
            reader.component_id() == self.owner.component_id(),
            "SQL Server live progress does not match the coordinator owner"
        );
        let source = MsSqlSource::new(
            request.id.clone(),
            self.config.clone(),
            reader,
            request.activation_credentials_bound,
            self.connectors.clone(),
        )?;
        *self
            .credentials
            .lock_checked("SQL Server coordinator credentials")? = Some(source.credential_source());
        Ok(Component::Source(Box::new(source)).into())
    }

    fn open(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        labels: Option<&BootstrapLabels>,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "SQL Server bootstrap requires the actual progress of a subscriber of the source"
        );
        if self.config.settings.barrier_table.is_none() {
            return Ok(Arc::new(drasi_plugin_sdk::LiveStartProvider::new(
                &self.request,
                progress,
            )?));
        }
        let scope = SubscriberScope::of_subscriber(&self.request, &progress)?;
        let credentials = self.credential_source()?;
        let inner = SnapshotProvider::coordinated(
            self.request.id.clone(),
            StreamId::try_new(self.config.stream.clone())?,
            self.config.settings.clone(),
            progress,
            credentials,
        )?
        .with_labels(labels.cloned());
        Ok(Arc::new(Provider { scope, inner }))
    }

    fn catches_up(&self) -> bool {
        true
    }

    /// A provider that reads the subscriber's missed changes from the CDC
    /// change tables, on its own session, from its saved position up to the
    /// head; `ResetRequired` when that history is gone.
    fn open_catch_up(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        _labels: Option<&BootstrapLabels>,
        after: &SourceCatchUp,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "SQL Server catch-up requires the actual progress of a subscriber of the source"
        );
        let scope = SubscriberScope::of_subscriber(&self.request, &progress)?;
        Ok(Arc::new(
            CatchUp::new(
                self.request.id.clone(),
                StreamId::try_new(self.config.stream.clone())?,
                self.config.settings.clone(),
                self.connectors.clone(),
                self.credential_source()?,
                progress,
                after.clone(),
            )?
            .with_scope(scope),
        ))
    }

    /// The providers own their snapshot runs and catch-up reads and are
    /// stopped individually.
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
}

struct Provider {
    scope: SubscriberScope,
    inner: SnapshotProvider,
}

#[async_trait]
impl DurableBootstrapProvider for Provider {
    fn validate_subscriber_scope(
        &self,
        instance: &str,
        graph: &str,
        query: &ComponentId,
    ) -> Result<()> {
        self.scope
            .validate(instance, graph, query, "SQL Server bootstrap")
    }
    fn recovery_reader(&self) -> Option<SourceProgressView> {
        self.inner.recovery_reader()
    }
    async fn prepare(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapPreparation> {
        self.inner.prepare()
    }
    fn has_pending_snapshot(&self) -> Result<bool> {
        Ok(false)
    }
    async fn snapshot(&self, _state: Option<&dyn BootstrapState>) -> Result<BootstrapSnapshot> {
        self.inner.snapshot().await
    }
    async fn complete_snapshot(&self) -> Result<Vec<BootstrapWatermark>> {
        self.inner.complete_snapshot().await
    }
    /// The handover is the boundary watermark; there is no other state.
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

    #[test]
    fn every_source_offers_catch_up_and_never_requires_its_provider() -> Result<()> {
        let value = serde_json::json!({
            "stream": "items/out", "host": "h", "database": "d", "user": "u", "password": "p",
            "tables": ["dbo.Items"]
        });
        let mut barrier = value.clone();
        barrier["barrierTable"] = serde_json::json!("dbo.DrasiBarrier");
        for value in [value, barrier] {
            let offered = offer(&MsSqlSourceConfig::from_value(&value)?).context("offered")?;
            assert_eq!(offered.protocol, coordination::protocol());
            assert!(!offered.required);
            assert!(offered.catch_up, "returning subscribers catch up from CDC");
        }
        Ok(())
    }

    /// Without a barrier table a new subscriber's paired provider takes no
    /// snapshot: its session completes at once with nothing.
    #[tokio::test]
    async fn without_a_barrier_a_new_subscriber_starts_with_the_live_stream() -> Result<()> {
        let source = ComponentId::generate();
        let mut request = drasi_plugin_sdk::testing::create_request(
            &crate::MsSqlChangesFactory,
            &source,
            serde_json::json!({
                "stream": "items/out", "host": "h", "database": "d", "user": "u",
                "password": "p", "tables": ["dbo.Items"]
            }),
        );
        request.scope = Some(drasi_plugin_sdk::wire::Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        });
        let config = MsSqlSourceConfig::from_value(&request.configuration)?;
        let reader = |id: &ComponentId| SourceProgressView::new(Arc::new(Owner(id.clone())));
        let coordinator = Coordinator::new(
            &request,
            config,
            SourceBootstrapProgress::Single(reader(&source)),
        )?;
        let query = ComponentId::generate();
        let provider = coordinator.open(&query, reader(&query), None)?;
        provider.validate_subscriber_scope("instance", "graph", &query)?;
        assert!(matches!(
            provider.prepare(None).await?,
            BootstrapPreparation::Ready
        ));
        assert!(provider.snapshot(None).await?.watermarks.is_empty());
        assert!(provider.complete_snapshot().await?.is_empty());
        Ok(())
    }

    struct Owner(ComponentId);
    impl drasi_plugin_sdk::contracts::SourceProgressProvider for Owner {
        fn graph_id(&self) -> &str {
            "graph"
        }
        fn component_id(&self) -> &ComponentId {
            &self.0
        }
        fn snapshot(&self) -> Result<Arc<drasi_plugin_sdk::contracts::SourceProgressSnapshot>> {
            Ok(Default::default())
        }
        fn subscribe(&self) -> Result<Box<dyn drasi_plugin_sdk::contracts::SourceProgressUpdates>> {
            anyhow::bail!("not subscribed in this test")
        }
    }

    /// Created with the source's own port view, the coordinator serves any
    /// subscriber of the source with that subscriber's own progress; created
    /// with one subscriber's progress, it serves only that subscriber, with
    /// that same reader.
    #[test]
    fn the_coordinator_serves_the_sources_subscribers() -> Result<()> {
        let source = ComponentId::generate();
        let mut request = drasi_plugin_sdk::testing::create_request(
            &crate::MsSqlChangesFactory,
            &source,
            serde_json::json!({
                "stream": "items/out", "host": "h", "database": "d", "user": "u",
                "password": "p", "tables": ["dbo.Items"], "barrierTable": "dbo.DrasiBarrier"
            }),
        );
        request.scope = Some(drasi_plugin_sdk::wire::Scope {
            instance_id: "instance".into(),
            graph_id: "graph".into(),
            generation: 1,
        });
        let config = MsSqlSourceConfig::from_value(&request.configuration)?;
        let reader = |id: &ComponentId| SourceProgressView::new(Arc::new(Owner(id.clone())));
        let (first, second) = (ComponentId::generate(), ComponentId::generate());
        let view = Coordinator::new(
            &request,
            config.clone(),
            SourceBootstrapProgress::Single(reader(&source)),
        )?;
        view.open(&first, reader(&first), None)?;
        view.open(&second, reader(&second), None)?;
        assert!(view.open(&first, reader(&second), None).is_err());
        let owner = reader(&first);
        let single = Coordinator::new(
            &request,
            config,
            SourceBootstrapProgress::Single(owner.clone()),
        )?;
        assert!(single.open(&second, reader(&second), None).is_err());
        assert!(single.open(&first, reader(&first), None).is_err());
        single.open(&first, owner, None)?;
        Ok(())
    }
}
