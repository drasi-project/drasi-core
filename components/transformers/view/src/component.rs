// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The view as one implementation of the shared stateful-transformer runtime.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{ChangeEnvelope, ComponentId, GraphChangeCodec, StreamId};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    transformer::{self, HostState, Observations, QueryObservationPhase, TransformerLogic},
    wire::CreateRequest,
    HostProcessingContext,
};

use crate::{config::Configuration, mapping::Mapper, state};

pub(super) struct ViewLogic {
    mapper: Box<dyn Mapper>,
    stream: StreamId,
    state: HostState,
}

impl ViewLogic {
    pub(super) fn create(request: &CreateRequest) -> Result<(Self, transformer::Settings)> {
        let configuration = Configuration::parse(&request.configuration)?;
        let mapper = configuration.mapper()?;
        let settings = transformer::Settings {
            stream: configuration.stream.clone(),
            capacity: transformer::output_capacity(request)?,
            dataset: request.id.to_string(),
            identity: serde_json::json!({
                "middleware": request.configuration["middleware"],
                "pipeline": configuration.pipeline,
            }),
            source_transactions: None,
        };
        Ok((
            Self {
                mapper: Box::new(mapper),
                stream: configuration.stream,
                state: HostState::default(),
            },
            settings,
        ))
    }
}

/// Returns the output envelope for one input envelope's net changes, or `None` when
/// the view did not change.
pub(super) fn project(
    input: &ChangeEnvelope,
    output: &[SourceChange],
    stream: &StreamId,
    sequence: u64,
) -> Result<Option<ChangeEnvelope>> {
    if output.is_empty() {
        return Ok(None);
    }
    let envelope = GraphChangeCodec::derive_changes(input, output, stream.clone(), sequence)?;
    envelope.validate_lineage()?;
    Ok(Some(envelope))
}

#[async_trait]
impl TransformerLogic for ViewLogic {
    /// The view's state lives in its host stores.
    type State = ();
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    fn bind(&self, context: &Arc<HostProcessingContext>) -> Result<Box<dyn Send>> {
        self.state.bind(context)
    }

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
        state::transform(&self.state, changes, &*self.mapper).await
    }

    fn project(
        &self,
        input: &ChangeEnvelope,
        _changes: Vec<SourceChange>,
        output: Vec<SourceChange>,
        sequence: u64,
    ) -> Result<Option<ChangeEnvelope>> {
        project(input, &output, &self.stream, sequence)
    }
}
