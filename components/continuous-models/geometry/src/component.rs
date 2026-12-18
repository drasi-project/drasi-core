// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Geometry as one implementation of the shared stateful continuous model runtime.

use drasi_plugin_sdk::contracts::sync::{MutexExt, RwLockExt};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex, RwLock},
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    ChangeEnvelope, ComponentId, ComponentUpdatePlan, GraphChangeCodec, StreamId,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    continuous_model::{
        self, derive_output, ContinuousModelLogic, ContinuousModelUpdates, HostState, Observations,
        QueryObservationPhase,
    },
    update_planning::{ensure_same_component, inputs_changed},
    wire::ApplyUpdateRequest,
    wire::CreateRequest,
    wire::UpdateRequest,
    HostProcessingContext,
};

use crate::{
    config::{self, GeometryConfig},
    state::{self, Engine, State},
};

pub(crate) struct GeometryLogic {
    /// Replaced by an in-place update.
    engine: RwLock<Arc<Engine>>,
    stream: StreamId,
    store: HostState,
}

impl GeometryLogic {
    /// The checks [`Self::create`] makes, without building the logic's state.
    pub(crate) fn check(request: &CreateRequest) -> Result<()> {
        let config = GeometryConfig::parse(&request.configuration)?;
        config::identity(&config)?;
        Engine::new(config, &request.id.to_string()).map(drop)
    }

    pub(crate) fn create(request: &CreateRequest) -> Result<(Self, continuous_model::Settings)> {
        let config = GeometryConfig::parse(&request.configuration)?;
        let settings = continuous_model::Settings {
            stream: config.stream.clone(),
            capacity: continuous_model::output_capacity(request)?,
            dataset: request.id.to_string(),
            identity: config::identity(&config)?,
            source_transactions: None,
        };
        let stream = config.stream.clone();
        let engine = Engine::new(config, &request.id.to_string())?;
        Ok((
            Self {
                engine: RwLock::new(Arc::new(engine)),
                stream,
                store: HostState::default(),
            },
            settings,
        ))
    }

    pub(crate) fn engine(&self) -> Result<Arc<Engine>> {
        Ok(self.engine.read_checked("geometry configuration")?.clone())
    }
}

/// Plan an update. While the continuous model runs (`state`), an in-place change
/// must also fit what it retains.
pub(crate) fn plan(
    state: Option<&Mutex<State>>,
    request: &UpdateRequest,
) -> Result<ComponentUpdatePlan> {
    ensure_same_component(request)?;
    let current =
        GeometryConfig::parse(&request.current.configuration).context("current configuration")?;
    let proposed =
        GeometryConfig::parse(&request.proposed.configuration).context("proposed configuration")?;
    let mut in_place = config::in_place(&current, &proposed, inputs_changed(request))?;
    if let (true, Some(state)) = (in_place, state) {
        in_place = state.lock_checked("geometry state")?.fits(&proposed.limits);
    }
    continuous_model::update_plan(request, in_place)
}

#[async_trait]
impl ContinuousModelLogic for GeometryLogic {
    type State = Mutex<State>;
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    fn bind(&self, context: &Arc<HostProcessingContext>) -> Result<Box<dyn Send>> {
        self.store.bind(context)
    }

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> Result<Arc<Mutex<State>>> {
        let engine = self.engine()?;
        Ok(Arc::new(Mutex::new(
            State::open(&self.store, &engine).await?,
        )))
    }

    async fn reset(&self, state: &Mutex<State>) -> Result<()> {
        let sets = self.engine()?.config.sets.len();
        *state.lock_checked("geometry state")? = State::new(sets);
        Ok(())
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
        state: &Mutex<State>,
        changes: &mut Vec<SourceChange>,
        _phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> Result<Vec<SourceChange>> {
        let engine = self.engine()?;
        state::transform(&self.store, state, &engine, changes).await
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

    fn updates(&self) -> Option<&dyn ContinuousModelUpdates<Self::State>> {
        Some(self)
    }
}

impl ContinuousModelUpdates<Mutex<State>> for GeometryLogic {
    fn plan_update(
        &self,
        state: Option<&Mutex<State>>,
        request: &UpdateRequest,
    ) -> Result<ComponentUpdatePlan> {
        plan(state, request)
    }

    fn apply_update(&self, request: &ApplyUpdateRequest) -> Result<NonZeroUsize> {
        let proposed = GeometryConfig::parse(&request.request.proposed.configuration)?;
        // Built completely before the swap, so a failure leaves the continuous model unchanged.
        let engine = Engine::new(proposed, self.engine()?.namespace())?;
        let capacity = continuous_model::output_capacity(&request.request.proposed)?;
        *self.engine.write_checked("geometry configuration")? = Arc::new(engine);
        Ok(capacity)
    }
}
