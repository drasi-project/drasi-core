// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Stateful middleware: the same pipeline as the stateless Continuous Middleware, run
//! as a stateful continuous model whose output is the transformed current state.
//! Storage, bootstrap from a provider or its input, recovery and the output
//! readers are the shared stateful continuous model runtime.

use std::sync::Arc;

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_middleware_common::Pipeline;
use drasi_plugin_sdk::contracts::{ChangeEnvelope, ComponentId, GraphChangeCodec, StreamId};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    continuous_model::{
        self, ContinuousModelLogic, Observations, QueryObservationPhase, StatefulContinuousModel,
    },
    wire::CreateRequest,
    Component, ControlSender, CreatedComponent, Factory, FactoryMetadata, HostProcessingContext,
    ServiceBindings,
};

use crate::config::{self, MiddlewareConfig};

/// Factory kind of the stateful Continuous Middleware.
pub const STATEFUL_MIDDLEWARE_KIND: &str = "drasi.continuous-model/stateful-middleware";

struct MiddlewareLogic {
    pipeline: Pipeline,
    owner: ComponentId,
    stream: StreamId,
}

#[async_trait]
impl ContinuousModelLogic for MiddlewareLogic {
    /// The pipeline keeps no state of its own; the output is the state.
    type State = ();
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> Result<Arc<()>> {
        Ok(Arc::new(()))
    }

    fn prepare(
        &self,
        input: &ChangeEnvelope,
        _scope: Option<ComponentId>,
        _source: Option<ComponentId>,
        _phase: QueryObservationPhase,
    ) -> Result<Vec<SourceChange>> {
        Ok(GraphChangeCodec::decode_changes(input)?)
    }

    async fn evaluate(
        &self,
        _state: &(),
        changes: &mut Vec<SourceChange>,
        _phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> Result<Vec<SourceChange>> {
        let mut output = Vec::new();
        for change in changes.drain(..) {
            output.extend(
                self.pipeline
                    .apply(change)
                    .await
                    .with_context(|| format!("middleware pipeline failed in {}", self.owner))?,
            );
        }
        // A scheduled trigger is not part of the transformed state.
        output.retain(|change| !matches!(change, SourceChange::Future { .. }));
        Ok(output)
    }

    fn project(
        &self,
        input: &ChangeEnvelope,
        _changes: Vec<SourceChange>,
        output: Vec<SourceChange>,
        sequence: u64,
    ) -> Result<Option<ChangeEnvelope>> {
        if output.is_empty() {
            return Ok(None);
        }
        Ok(Some(GraphChangeCodec::derive_changes(
            input,
            &output,
            self.stream.clone(),
            sequence,
        )?))
    }
}

/// Middleware that maintains the transformed current state of its input.
pub struct StatefulContinuousMiddlewareFactory;

impl StatefulContinuousMiddlewareFactory {
    /// The factory's own rules that its schema cannot express: the
    /// pipeline construction builds.
    fn check(&self, request: &drasi_plugin_sdk::wire::DeclareRequest) -> anyhow::Result<()> {
        MiddlewareConfig::parse_stateful(&request.request.configuration)?
            .build()
            .map(drop)
    }
}

impl Factory for StatefulContinuousMiddlewareFactory {
    fn declare(
        &self,
        request: &drasi_plugin_sdk::wire::DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        self.check(request)?;
        continuous_model::declare(request)
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        config::stateful_definition()
    }

    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(STATEFUL_MIDDLEWARE_KIND, &config::stateful_definition())
            .with_capabilities(continuous_model::capabilities(false))
            .with_record_namespace(
                drasi_plugin_sdk::contracts::definition::RecordNamespace::FromInput,
            )
            .with_kind_capabilities(continuous_model::kind_capabilities())
    }
    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> Result<CreatedComponent> {
        continuous_model::validate_reconstruction(request)?;
        let configuration = MiddlewareConfig::parse_stateful(&request.configuration)?;
        let pipeline = configuration.build()?;
        let settings = continuous_model::Settings {
            stream: configuration.stream.clone(),
            capacity: continuous_model::output_capacity(request)?,
            dataset: request.id.to_string(),
            identity: serde_json::json!({
                "middleware": request.configuration["middleware"],
                "pipeline": configuration.pipeline,
            }),
            source_transactions: None,
        };
        let logic = MiddlewareLogic {
            pipeline,
            owner: request.id.clone(),
            stream: configuration.stream,
        };
        Ok(
            Component::ContinuousModel(Box::new(StatefulContinuousModel::new(
                request,
                self.metadata().descriptor(request.id.clone())?,
                services
                    .processing
                    .context("stateful middleware requires host-owned processing")?,
                logic,
                settings,
            )?))
            .into(),
        )
    }
}
