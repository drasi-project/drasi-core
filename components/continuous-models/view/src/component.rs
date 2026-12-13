// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The view as one implementation of the shared stateful continuous model runtime.

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{ChangeEnvelope, ComponentId, GraphChangeCodec, StreamId};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    continuous_model::{
        self, derive_output, ContinuousModelLogic, HostState, Observations, QueryObservationPhase,
    },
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
    /// The checks [`Self::create`] makes: the configuration and its mapper.
    pub(super) fn check(request: &CreateRequest) -> Result<()> {
        Configuration::parse(&request.configuration)?
            .mapper()
            .map(drop)
    }

    pub(super) fn create(request: &CreateRequest) -> Result<(Self, continuous_model::Settings)> {
        let configuration = Configuration::parse(&request.configuration)?;
        let mapper = configuration.mapper()?;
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

#[async_trait]
impl ContinuousModelLogic for ViewLogic {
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
        derive_output(input, &output, &self.stream, sequence)
    }
}
