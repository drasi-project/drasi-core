// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_middleware_common::{Mode, Pipeline};
use drasi_plugin_sdk::contracts::{
    ChangeEnvelope, ComponentDescriptor, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, InputBinding, InputEnvelope, OutputCursor, OutputEnvelope,
    OutputReadError, OutputReaders, PortId, StateProjector, StreamId,
};
use drasi_plugin_sdk::lifecycle::{LifecycleResult, StartContext, StopContext};
use drasi_plugin_sdk::types::models::{SourceChange, SourceMiddlewareConfig};
use drasi_plugin_sdk::{PluginComponent, PluginInputBindings, PluginTransformer};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Configuration {
    stream: StreamId,
    middleware: Vec<SourceMiddlewareConfig>,
    pipeline: Vec<String>,
}

struct ProcessingGuard {
    failed: Arc<AtomicBool>,
    complete: bool,
}

impl Drop for ProcessingGuard {
    fn drop(&mut self) {
        if !self.complete {
            self.failed.store(true, Ordering::Release);
        }
    }
}

struct Mapping {
    pipeline: Pipeline,
    component: drasi_plugin_sdk::contracts::ComponentId,
    /// The output its projected cuts belong to. A projected cut keeps the
    /// incarnation of the cut it projects: the projected numbering is that
    /// output's, mapped one envelope per input.
    owner: drasi_plugin_sdk::contracts::OutputNamespace,
    positional: bool,
}

impl Mapping {
    async fn apply(&self, input: &ChangeEnvelope) -> Result<Vec<SourceChange>> {
        let mut output = Vec::new();
        for change in GraphChangeCodec::decode_changes(input)? {
            output.extend(
                self.pipeline
                    .apply(change)
                    .await
                    .with_context(|| format!("middleware pipeline failed in {}", self.component))?,
            );
        }
        Ok(output)
    }
}

#[async_trait]
impl StateProjector for Mapping {
    fn cut_namespace(&self) -> Option<&drasi_plugin_sdk::contracts::OutputNamespace> {
        self.positional.then_some(&self.owner)
    }

    async fn project(&self, batch: ChangeEnvelope) -> Result<ChangeEnvelope, OutputReadError> {
        drasi_plugin_sdk::contracts::validate_state_batch(
            &batch,
            GraphChangeCodec::schema().descriptor(),
        )?;
        let rows = self.apply(&batch).await.map_err(OutputReadError::Failed)?;
        GraphChangeCodec::encode_changes(
            &rows,
            batch.system().stream().clone(),
            batch.system().sequence(),
            None,
        )
        .map_err(|error| OutputReadError::Failed(error.into()))
    }
}

pub(super) struct MiddlewareTransformer {
    descriptor: ComponentDescriptor,
    configuration: Configuration,
    mapping: Arc<Mapping>,
    projectable: bool,
    single_input: Option<InputBinding>,
    /// The output's construction scope and graph.
    scope: (String, String),
    /// The output's identity, with the incarnation the graph assigned this
    /// object at its first start.
    identity: Option<GraphProducerIdentity>,
    sequence: u64,
    running: bool,
    failed: Arc<AtomicBool>,
}

impl Configuration {
    /// The middleware steps the pipeline runs.
    fn steps(&self) -> impl Iterator<Item = &SourceMiddlewareConfig> + '_ {
        self.middleware
            .iter()
            .filter(|step| self.pipeline.iter().any(|name| name == step.name.as_ref()))
    }

    /// Whether the output's current state is the input's, transformed on
    /// read. An event map may create or delete unrelated identities.
    /// Selecting its insert rules alone cannot reconstruct the state of that
    /// history; the stateful middleware maintains that state instead.
    pub(crate) fn projectable(&self) -> bool {
        !self.steps().any(|step| step.kind.as_ref() == "map")
    }
}

/// The configuration, with its pipeline built as construction builds it.
pub(crate) fn parse(value: serde_json::Value) -> Result<Configuration> {
    use drasi_plugin_sdk::contracts::RefusesSetting;
    let configuration: Configuration = serde_json::from_value(value)?;
    Pipeline::new(
        Mode::Events,
        &configuration.middleware,
        &configuration.pipeline,
    )
    .at_setting("middleware")?;
    Ok(configuration)
}

impl MiddlewareTransformer {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        value: serde_json::Value,
        scope: Option<&drasi_plugin_sdk::wire::Scope>,
    ) -> Result<Self> {
        let configuration: Configuration = serde_json::from_value(value)?;
        let pipeline = Pipeline::new(
            Mode::Events,
            &configuration.middleware,
            &configuration.pipeline,
        )?;
        let scope = (
            scope
                .map_or("volatile", |scope| scope.instance_id.as_str())
                .to_owned(),
            scope
                .map_or("volatile", |scope| scope.graph_id.as_str())
                .to_owned(),
        );
        let failed = Arc::new(AtomicBool::new(false));
        let projectable = configuration.projectable();
        let positional = projectable
            && configuration
                .steps()
                .all(|step| step.kind.as_ref() == "relabel");
        let mapping = Arc::new(Mapping {
            pipeline,
            component: descriptor.id().clone(),
            owner: drasi_plugin_sdk::contracts::OutputNamespace::try_new(
                scope.0.clone(),
                scope.1.clone(),
                descriptor.id().clone(),
                configuration.stream.clone(),
            )?,
            positional,
        });
        Ok(Self {
            descriptor,
            configuration,
            mapping,
            projectable,
            single_input: None,
            scope,
            identity: None,
            sequence: 0,
            running: false,
            failed,
        })
    }

    fn check_running(&self) -> Result<()> {
        anyhow::ensure!(self.running, "middleware transformer is not running");
        anyhow::ensure!(
            !self.failed.load(Ordering::Acquire),
            "middleware transformer requires reconstruction before processing"
        );
        Ok(())
    }
}

#[async_trait]
impl PluginComponent for MiddlewareTransformer {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.configuration)?)
    }
    fn output_readers(&self) -> OutputReaders {
        let readers = OutputReaders::new();
        let out = PortId::output();
        if self.projectable {
            readers.with_projection(out, PortId::input(), self.mapping.clone())
        } else {
            readers
        }
    }
    fn input_bindings(&mut self) -> Option<&mut dyn PluginInputBindings> {
        Some(self)
    }
    drasi_plugin_sdk::passive_lifecycle!(initialize);
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if self.failed.load(Ordering::Acquire) {
            return Err(anyhow::anyhow!(
                "middleware transformer must be reconstructed after failed or cancelled processing"
            )
            .into());
        }
        // The object keeps the incarnation of its first start.
        if self.identity.is_none() {
            let identity = GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.configuration.stream.clone(),
                ctx.output_incarnation(&PortId::output())?,
            )?;
            self.identity = Some(identity);
        }
        self.running = true;
        Ok(())
    }
    // Transformation is driven by the host; there are no independent workers.
    drasi_plugin_sdk::passive_lifecycle!(pause, resume);
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
    drasi_plugin_sdk::passive_lifecycle!(dispose);
}

#[async_trait]
impl PluginInputBindings for MiddlewareTransformer {
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> Result<()> {
        self.single_input = match bindings {
            [binding] if binding.input_port.as_str() == "in" => Some(binding.clone()),
            _ => None,
        };
        Ok(())
    }
}

#[async_trait]
impl PluginTransformer for MiddlewareTransformer {
    async fn delivery_completed(&mut self, _outputs: &[OutputEnvelope]) -> Result<()> {
        self.check_running()
    }

    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        self.check_running()?;
        let mut guard = ProcessingGuard {
            failed: self.failed.clone(),
            complete: false,
        };
        anyhow::ensure!(input.port.as_str() == "in", "unknown middleware input port");
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("middleware output sequence exhausted"))?;
        let output = self.mapping.apply(&input.envelope).await?;
        let mut envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &output,
            self.configuration.stream.clone(),
            sequence,
        )?;
        let upstream = if let (Some(owner), Some(binding)) =
            (self.mapping.cut_namespace(), &self.single_input)
        {
            GraphProducerProgress::from_envelope(&input.envelope)?
                .filter(|p| {
                    p.identity().component_id() == &binding.output.component
                        && p.identity().stream() == &binding.stream
                })
                .map(|p| {
                    OutputCursor::try_new(p.identity().clone(), p.sequence())?.projected_by(owner)
                })
                .transpose()?
        } else {
            None
        };
        let identity = self
            .identity
            .as_ref()
            .context("middleware transformer has not started")?;
        let (producer, logical) = upstream
            .as_ref()
            .map_or((identity, sequence), |cut| (cut.producer(), cut.sequence()));
        GraphProducerProgress::annotate(&mut envelope, producer, logical)?;
        self.sequence = sequence;
        guard.complete = true;
        Ok(vec![OutputEnvelope {
            execution_context: input.execution_context,
            port: PortId::try_new("out")?,
            envelope,
        }])
    }
}
