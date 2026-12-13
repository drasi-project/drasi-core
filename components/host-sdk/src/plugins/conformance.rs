// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs the plugin SDK conformance kit against a built dynamic library.
//!
//! [`LoadedTarget`] drives each component through [`PluginComponentProxy`],
//! the same proxy a host graph uses, so every hook, envelope and error crosses
//! the exported C ABI. The example is compiled but not run, because it needs
//! a built plugin library and a probe:
//!
//! ```no_run
//! # use drasi_host_sdk::plugins::conformance::LoadedTarget;
//! # use drasi_plugin_sdk::testing::{SourceConformance, SourceProbe};
//! # async fn example(
//! #     library_path: &std::path::Path,
//! #     configuration: serde_json::Value,
//! #     probe: &dyn SourceProbe,
//! # ) -> anyhow::Result<()> {
//! let target = LoadedTarget::load(library_path, "drasi.network/http-source")?;
//! SourceConformance::with_target(target, "orders")?
//!     .lifecycle(configuration, probe)
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! Live update application stays linked-only; assessment, lifecycle, dispose
//! and configuration scenarios all run loaded.

use super::{load, PluginComponentFactory, PluginComponentProxy, PluginLibrary};
use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_contracts::component::lifecycle::{
    DisposeReason, LifecycleError, LifecycleResult, OperationScope, StateIntent, StopMode,
};
use drasi_contracts::{ComponentId, InputBinding, InputEnvelope};
use drasi_lib::graph::{
    Component, DisposeContext, EnvelopeReaction, EnvelopeSource, InitializeContext, PauseContext,
    ResumeContext, StartContext, StopContext,
};
use drasi_plugin_sdk::{
    config::PublishedDetails,
    testing::{ConformanceTarget, LifecycleSubject, ReactionSubject, SourceSubject},
    wire::CreateRequest,
    FactoryMetadata,
};
use serde_json::Value;
use std::{path::Path, sync::Arc};

/// A conformance target backed by one factory of a loaded dynamic library.
pub struct LoadedTarget {
    factory: Arc<PluginComponentFactory>,
    _plugin: Arc<PluginLibrary>,
}

impl LoadedTarget {
    /// Loads `library` and selects the factory implementing `name`.
    pub fn load(library: impl AsRef<Path>, name: &str) -> Result<Self> {
        let library = library.as_ref();
        let plugin = load(library)
            .with_context(|| format!("failed to load plugin {}", library.display()))?;
        Self::select(plugin, name)
    }

    /// Selects the factory implementing `name` from an already loaded plugin.
    pub fn select(plugin: Arc<PluginLibrary>, name: &str) -> Result<Self> {
        let factory = plugin
            .factories()
            .iter()
            .find(|factory| factory.metadata().implementation.name.as_ref() == name)
            .cloned()
            .with_context(|| format!("plugin exports no `{name}` factory"))?;
        Ok(Self {
            factory,
            _plugin: plugin,
        })
    }

    pub fn factory(&self) -> &Arc<PluginComponentFactory> {
        &self.factory
    }
}

impl ConformanceTarget for LoadedTarget {
    fn acknowledges_repeated_transitions(&self) -> bool {
        true
    }
    fn metadata(&self) -> FactoryMetadata {
        self.factory.metadata().clone()
    }
    fn configuration_details(&self) -> Option<PublishedDetails> {
        self.factory.configuration_details().cloned()
    }
    fn fingerprints(&self, request: &CreateRequest) -> Result<drasi_contracts::Fingerprints> {
        let descriptor = self
            .factory
            .metadata()
            .for_configuration(&request.configuration)?
            .descriptor(request.id.clone())?;
        self.factory
            .declare_request(request, &descriptor, Default::default(), &[])?
            .fingerprints
            .context("the plugin's declaration carries fingerprints")
    }
    fn create_source(
        &self,
        id: &ComponentId,
        configuration: Value,
    ) -> Result<Box<dyn SourceSubject>> {
        Ok(Box::new(Loaded::new(
            self.factory.create_component(id.clone(), configuration)?,
        )))
    }
    fn create_reaction(
        &self,
        id: &ComponentId,
        configuration: Value,
        inputs: &[InputBinding],
    ) -> Result<Box<dyn ReactionSubject>> {
        Ok(Box::new(Loaded::new(
            self.factory.create_component_with_inputs(
                id.clone(),
                configuration,
                inputs.to_vec(),
            )?,
        )))
    }
}

/// A loaded component the harness drives as the graph does: it is given the
/// incarnations the graph assigns its data outputs at its first start, and
/// keeps them at every later start.
struct Loaded(
    PluginComponentProxy,
    std::collections::BTreeMap<drasi_contracts::PortId, u64>,
);

impl Loaded {
    fn new(proxy: PluginComponentProxy) -> Self {
        let incarnations = drasi_lib::test_support::lifecycle_contexts::incarnations(
            Component::descriptor(&proxy)
                .ports()
                .iter()
                .filter(|port| {
                    port.direction() == drasi_lib::graph::PortDirection::Output
                        && port.kind() == drasi_lib::graph::PortKind::Data
                })
                .map(|port| port.id().clone()),
        );
        Self(proxy, incarnations)
    }
}

// The proxy carries the plugin's classified lifecycle error across the ABI
// inside its `anyhow` chain; `LifecycleError::from` recovers the kind.
fn classified(result: Result<()>) -> LifecycleResult {
    result.map_err(LifecycleError::from)
}

#[async_trait]
impl LifecycleSubject for Loaded {
    fn configuration(&self) -> Result<Value> {
        Component::configuration(&self.0)
    }
    async fn initialize(&mut self, scope: OperationScope) -> LifecycleResult {
        classified(self.0.initialize(&InitializeContext::new(scope)).await)
    }
    async fn start(&mut self, scope: OperationScope) -> LifecycleResult {
        classified(
            self.0
                .start(&StartContext::new(scope).with_output_incarnations(self.1.clone()))
                .await,
        )
    }
    async fn pause(&mut self, scope: OperationScope) -> LifecycleResult {
        classified(self.0.pause(&PauseContext::new(scope)).await)
    }
    async fn resume(&mut self, scope: OperationScope) -> LifecycleResult {
        classified(self.0.resume(&ResumeContext::new(scope)).await)
    }
    async fn stop(&mut self, scope: OperationScope, mode: StopMode) -> LifecycleResult {
        classified(self.0.stop(&StopContext::new(scope, mode)).await)
    }
    async fn dispose(
        &mut self,
        scope: OperationScope,
        reason: DisposeReason,
        intent: StateIntent,
        attempt: u32,
    ) -> LifecycleResult {
        let context = DisposeContext::new(scope, reason, intent, attempt)?;
        classified(self.0.dispose(&context).await)
    }
}

#[async_trait]
impl SourceSubject for Loaded {
    async fn next(&mut self) -> Result<bool> {
        Ok(EnvelopeSource::next(&mut self.0).await?.is_some())
    }
}

#[async_trait]
impl ReactionSubject for Loaded {
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        EnvelopeReaction::handle(&mut self.0, input).await
    }
}
