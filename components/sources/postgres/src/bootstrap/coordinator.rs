// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Pairs a PostgreSQL source with its coordinated bootstrap providers. The coordinator constructs the source and opens each query's
//! provider from the same request, so both use one identity, stream,
//! publication, table selection and managed-slot prefix; nothing is copied
//! into the provider's configuration.

use super::{catch_up::PostgresCatchUp, snapshot::Activation, PostgresSnapshot};
use crate::{
    component::PostgresTransactionSource,
    config::{Mode, SourceConfig},
    live::Shared,
};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::{
    BootstrapLabels, BootstrapProtocol, ComponentId, SourceCatchUp, SourceProgressView, StreamId,
};
use drasi_plugin_sdk::{
    Component, ControlSender, CreateRequest, CreatedComponent, DurableBootstrapProvider,
    PluginSourceBootstrapCoordinator, SourceBootstrapLiveProgress, SourceBootstrapProgress,
};
use std::sync::{Arc, Mutex};

pub(crate) struct Coordinator {
    request: CreateRequest,
    mode: Mode,
    config: SourceConfig,
    /// The single query progress owner the coordinator was created for.
    owner: SourceProgressView,
    /// The constructed source's activation settings, once constructed.
    activation: Mutex<Option<Activation>>,
    /// The constructed source's furthest emission and main slot, which its
    /// providers read.
    shared: Arc<Shared>,
}

impl Coordinator {
    /// `config` is the request's configuration, already parsed and validated
    /// by the factory for `mode`.
    pub(crate) fn new(
        request: &CreateRequest,
        mode: Mode,
        config: SourceConfig,
        progress: SourceBootstrapProgress,
    ) -> Result<Self> {
        let scope = request
            .scope
            .as_ref()
            .context("PostgreSQL coordination requires graph scope")?;
        anyhow::ensure!(
            super::offer(mode, config.coordinated_snapshot).is_some(),
            "PostgreSQL {mode:?} source does not coordinate bootstrap without coordinatedSnapshot"
        );
        let SourceBootstrapProgress::Single(owner) = progress;
        anyhow::ensure!(
            owner.graph_id() == scope.graph_id,
            "PostgreSQL coordinator progress belongs to another graph"
        );
        Ok(Self {
            request: request.clone(),
            mode,
            config,
            owner,
            activation: Mutex::new(None),
            shared: Arc::default(),
        })
    }

    /// The source's own port view, when the coordinator was created with
    /// it: the positions its subscribers saved name the main slot.
    fn source_view(&self) -> Option<SourceProgressView> {
        (self.owner.component_id() == &self.request.id).then(|| self.owner.clone())
    }

    fn activation(&self) -> Result<Option<Activation>> {
        Ok(self
            .activation
            .lock()
            .map_err(|_| anyhow::anyhow!("PostgreSQL coordinator activation poisoned"))?
            .clone())
    }

    fn validate_request(&self, request: &CreateRequest) -> Result<()> {
        let (expected, actual) = (
            self.request
                .scope
                .as_ref()
                .context("PostgreSQL coordinator scope is missing")?,
            request
                .scope
                .as_ref()
                .context("PostgreSQL source scope is missing")?,
        );
        anyhow::ensure!(
            request.id == self.request.id
                && request.implementation == self.request.implementation
                && request.configuration_version == self.request.configuration_version
                && request.configuration == self.request.configuration
                && actual.instance_id == expected.instance_id
                && actual.graph_id == expected.graph_id,
            "PostgreSQL source does not match its actual coordinator binding"
        );
        Ok(())
    }

    fn stream(&self) -> Result<StreamId> {
        Ok(StreamId::try_new(self.config.stream.clone())?)
    }
}

#[async_trait]
impl PluginSourceBootstrapCoordinator for Coordinator {
    fn protocol(&self) -> BootstrapProtocol {
        super::protocol(self.mode)
    }

    fn create_source(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        live: SourceBootstrapLiveProgress,
    ) -> Result<CreatedComponent> {
        self.validate_request(request)?;
        let id = request.id.clone();
        let settings = self.config.settings.clone();
        let source = match (self.mode, live) {
            (Mode::Transactions, SourceBootstrapLiveProgress::Single(reader)) => {
                anyhow::ensure!(
                    self.owner.component_id() == reader.component_id(),
                    "PostgreSQL live progress does not match the coordinator owner"
                );
                PostgresTransactionSource::new(
                    id,
                    self.stream()?,
                    settings,
                    reader,
                    self.config.coordinated_snapshot,
                )?
                .with_shared(self.shared.clone())
            }
            (Mode::Rows, SourceBootstrapLiveProgress::Single(reader)) => {
                anyhow::ensure!(
                    self.owner.component_id() == reader.component_id(),
                    "PostgreSQL live progress does not match the coordinator owner"
                );
                PostgresTransactionSource::rows(
                    id,
                    self.stream()?,
                    settings,
                    reader,
                    self.config.coordinated_snapshot,
                    self.config.persistent,
                )?
                .with_shared(self.shared.clone())
            }
        };
        *self
            .activation
            .lock()
            .map_err(|_| anyhow::anyhow!("PostgreSQL coordinator activation poisoned"))? =
            Some(source.activation_handle());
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
            "PostgreSQL bootstrap requires the actual progress of a subscriber of the source"
        );
        // The provider connects with the constructed source's activation
        // credentials (sessions are relayed only while the source is active),
        // or with the source's configured login before it is constructed.
        let activation = self.activation()?;
        let (source, stream, settings) = (
            self.request.id.clone(),
            self.stream()?,
            self.config.settings.clone(),
        );
        let labels = labels.cloned();
        let snapshot = match self.mode {
            Mode::Transactions => PostgresSnapshot::new(source, stream, settings, progress)?,
            Mode::Rows => PostgresSnapshot::rows(source, stream, settings, progress)?,
        };
        Ok(Arc::new(
            snapshot
                .with_labels(labels)
                .with_activation(activation)
                .with_shared(self.shared.clone(), self.source_view()),
        ))
    }

    fn catches_up(&self) -> bool {
        true
    }

    /// Reads the changes the subscriber missed from a temporary copy of the
    /// source's slot, up to where the running source has emitted. The
    /// subscriber's labels do not narrow it: it mirrors the live stream.
    fn open_catch_up(
        &self,
        query: &ComponentId,
        progress: SourceProgressView,
        _labels: Option<&BootstrapLabels>,
        after: &SourceCatchUp,
    ) -> Result<Arc<dyn DurableBootstrapProvider>> {
        anyhow::ensure!(
            self.owner.serves(&self.request.id, query, &progress),
            "PostgreSQL catch-up requires the actual progress of a subscriber of the source"
        );
        Ok(Arc::new(PostgresCatchUp::new(
            self.request.id.clone(),
            self.stream()?,
            self.config.settings.clone(),
            progress,
            self.activation()?,
            self.shared.clone(),
            self.source_view(),
            self.mode == Mode::Rows,
            after.clone(),
        )?))
    }

    /// Providers own their snapshot runs and are stopped individually; the
    /// coordinator holds no worker.
    async fn stop(&self) -> Result<()> {
        Ok(())
    }
}
