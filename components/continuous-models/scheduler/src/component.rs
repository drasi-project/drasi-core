// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Scheduler as one implementation of the shared stateful
//! continuous model runtime.

use std::{
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock, Weak,
    },
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::sync::{MutexExt, RwLockExt};
use drasi_plugin_sdk::contracts::{
    ChangeEnvelope, ComponentId, ComponentUpdatePlan, GraphChangeCodec, StreamId,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    continuous_model::{
        self, derive_output, ContextBinding, ContinuousModelLogic, ContinuousModelUpdates,
        HostState, Observations, QueryObservationPhase, Rows,
    },
    update_planning::{ensure_same_component, inputs_changed},
    wire::{ApplyUpdateRequest, CreateRequest, UpdateRequest},
    HostProcessingContext,
};

use crate::{
    config::{self, SchedulerConfig},
    state::{self, Engine, State},
};

pub(crate) struct SchedulerLogic {
    /// Replaced by an in-place update.
    engine: RwLock<Arc<Engine>>,
    stream: StreamId,
    store: HostState,
    /// The bound operation, for the physical time scheduled work reads.
    clock: ContextBinding<HostProcessingContext>,
    /// The state most recently opened. A rebuild opens a new state while
    /// the runtime still holds this one, and takes its progress.
    current: Mutex<Weak<Mutex<State>>>,
    /// Whether the earliest due time may have changed since last asked.
    schedule_changed: AtomicBool,
}

impl SchedulerLogic {
    /// The checks [`Self::create`] makes, without building the logic; returns
    /// the configuration they accepted.
    pub(crate) fn check(request: &CreateRequest) -> Result<SchedulerConfig> {
        let config = SchedulerConfig::parse(&request.configuration)?;
        Engine::new(config.clone(), &request.id.to_string())?;
        Ok(config)
    }

    pub(crate) fn create(request: &CreateRequest) -> Result<(Self, continuous_model::Settings)> {
        let config = SchedulerConfig::parse(&request.configuration)?;
        let settings = continuous_model::Settings {
            stream: config.stream.clone(),
            capacity: continuous_model::output_capacity(request)?,
            dataset: request.id.to_string(),
            identity: config::identity(&config),
            source_transactions: None,
        };
        let stream = config.stream.clone();
        let engine = Engine::new(config, &request.id.to_string())?;
        Ok((
            Self {
                engine: RwLock::new(Arc::new(engine)),
                stream,
                store: HostState::default(),
                clock: ContextBinding::default(),
                current: Mutex::new(Weak::new()),
                schedule_changed: AtomicBool::new(false),
            },
            settings,
        ))
    }

    pub(crate) fn engine(&self) -> Result<Arc<Engine>> {
        Ok(self.engine.read_checked("scheduler configuration")?.clone())
    }

    /// The state most recently opened, while the runtime holds it.
    fn current(&self) -> Result<Option<Arc<Mutex<State>>>> {
        Ok(self.current.lock_checked("scheduler state")?.upgrade())
    }

    async fn physical_time(&self) -> Result<u64> {
        Ok(self.clock.get()?.physical_time().await?)
    }

    /// Envelopes this logic emits from scheduled work.
    pub(crate) fn envelope(
        &self,
        changes: &[SourceChange],
        sequence: u64,
        effective: u64,
    ) -> Result<Option<ChangeEnvelope>> {
        if changes.is_empty() {
            return Ok(None);
        }
        let timestamp = chrono::DateTime::from_timestamp_millis(i64::try_from(effective)?)
            .context("output time is out of range")?;
        Ok(Some(GraphChangeCodec::encode_changes(
            changes,
            self.stream.clone(),
            sequence,
            Some(timestamp),
        )?))
    }
}

/// Plans an update: in place when only the `live` settings changed, and a
/// reconstruction otherwise. A change of `runtime` settings keeps the state,
/// because the retained state's identity covers only the `state` settings.
pub(crate) fn plan(request: &UpdateRequest) -> Result<ComponentUpdatePlan> {
    ensure_same_component(request)?;
    let current =
        SchedulerConfig::parse(&request.current.configuration).context("current configuration")?;
    let proposed = SchedulerConfig::parse(&request.proposed.configuration)
        .context("proposed configuration")?;
    anyhow::ensure!(
        current.stream == proposed.stream,
        "scheduler updates cannot change the output stream"
    );
    continuous_model::update_plan(
        request,
        !inputs_changed(request) && config::in_place(&current, &proposed),
    )
}

#[async_trait]
impl ContinuousModelLogic for SchedulerLogic {
    type State = Mutex<State>;
    type Prepared = Vec<SourceChange>;
    type Evaluation = Vec<SourceChange>;

    fn bind(&self, context: &Arc<HostProcessingContext>) -> Result<Box<dyn Send>> {
        let store = self.store.bind(context)?;
        let clock = self.clock.bind(context.clone())?;
        Ok(Box::new((store, clock)))
    }

    async fn open(&self, _context: &Arc<HostProcessingContext>) -> Result<Arc<Mutex<State>>> {
        let engine = self.engine()?;
        let previous = self.current()?;
        let opened = Arc::new(Mutex::new(
            State::open(&self.store, &engine, previous.as_deref()).await?,
        ));
        *self.current.lock_checked("scheduler state")? = Arc::downgrade(&opened);
        self.schedule_changed.store(true, Ordering::Release);
        Ok(opened)
    }

    async fn reset(&self, state: &Mutex<State>) -> Result<()> {
        *state.lock_checked("scheduler state")? = State::default();
        self.schedule_changed.store(true, Ordering::Release);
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
        phase: QueryObservationPhase,
        _observations: &Observations,
    ) -> Result<Vec<SourceChange>> {
        let engine = self.engine()?;
        let applied = state::apply(
            &self.store,
            state,
            &engine,
            changes,
            phase == QueryObservationPhase::Steady,
        )
        .await?;
        self.schedule_changed.store(true, Ordering::Release);
        Ok(applied.changes)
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

    fn take_schedule_change(&self) -> bool {
        self.schedule_changed.swap(false, Ordering::AcqRel)
    }

    async fn next_due(&self, state: &Mutex<State>) -> Result<Option<u64>> {
        Ok(state.lock_checked("scheduler state")?.next_due())
    }

    async fn due(
        &self,
        state: &Mutex<State>,
        sequence: u64,
        _observations: &Observations,
    ) -> Result<Option<ChangeEnvelope>> {
        let now = self.physical_time().await?;
        let engine = self.engine()?;
        let fired = state::fire(&self.store, state, &engine, now).await?;
        self.schedule_changed.store(true, Ordering::Release);
        self.envelope(&fired.changes, sequence, fired.effective)
    }

    /// Re-reading the schedules rebuilds the inputs, and each schedule keeps
    /// its progress from the state the rebuild replaces ([`State::open`]).
    fn rebuild_supported(&self) -> bool {
        true
    }

    /// The default keyed difference to the rows a rebuild installs
    /// ([`state::rebuilt_rows`]): the fire rows of schedules that keep their
    /// latest fire stay, and unchanged status rows keep their old image.
    fn difference(
        &self,
        old: &Rows,
        new: &Rows,
        stream: &StreamId,
        sequence: u64,
        _upstream: &StreamId,
    ) -> Result<Option<ChangeEnvelope>> {
        let Some(current) = self.current()? else {
            return continuous_model::difference(old, new, stream.clone(), sequence);
        };
        let engine = self.engine()?;
        let current = current.lock_checked("scheduler state")?;
        let kept = state::rebuilt_rows(old, new, &current, &engine)?;
        continuous_model::difference(old, &kept, stream.clone(), sequence)
    }

    fn updates(&self) -> Option<&dyn ContinuousModelUpdates<Self::State>> {
        Some(self)
    }
}

impl ContinuousModelUpdates<Mutex<State>> for SchedulerLogic {
    fn plan_update(
        &self,
        _state: Option<&Mutex<State>>,
        request: &UpdateRequest,
    ) -> Result<ComponentUpdatePlan> {
        plan(request)
    }

    fn apply_update(&self, request: &ApplyUpdateRequest) -> Result<NonZeroUsize> {
        let proposed = SchedulerConfig::parse(&request.request.proposed.configuration)?;
        // Built completely before the swap, so a failure leaves the scheduler unchanged.
        let engine = Engine::new(proposed, self.engine()?.namespace())?;
        let capacity = continuous_model::output_capacity(&request.request.proposed)?;
        *self.engine.write_checked("scheduler configuration")? = Arc::new(engine);
        self.schedule_changed.store(true, Ordering::Release);
        Ok(capacity)
    }
}
