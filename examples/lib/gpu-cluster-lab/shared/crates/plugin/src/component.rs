// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The telemetry simulator: input rows, the simulation they drive, its
//! timers, and the records it emits.

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    BootstrapStatus, ChangeEnvelope, ComponentDescriptor, GraphChangeCodec, GraphProducerIdentity,
    GraphProducerProgress, InputEnvelope, OutputEnvelope, OutputReaders, PortId, WakeupSource,
};
use drasi_plugin_sdk::types::models::SourceChange;
use drasi_plugin_sdk::{
    lifecycle::{
        DisposeContext, LifecycleError, LifecycleResult, PauseContext, ResumeContext, StartContext,
        StopContext,
    },
    wire::Scope,
    BootstrapInput, BoundedBootstrapCuts, PluginBootstrapInput, PluginComponent,
    PluginContinuousModel, PluginWakeups,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    adapter::{self, ExecutionState, Fleet, PolicyAssessment, Simulation, FLEET_ID},
    config::TelemetrySimulatorContinuousModelConfig,
    output::{Output, Records, Shape},
    rows::{Properties, Rows},
    wake::{Clock, SystemClock, Wake},
};

/// Labels of the records the simulator emits.
pub(crate) mod label {
    /// The latest report of one GPU; key: the GPU's id.
    pub(crate) const GPU_SAMPLE: &str = "GpuSample";
    /// One replica's execution; key: `<workload id>/<replica index>`.
    pub(crate) const POLICY_ENFORCEMENT: &str = "PolicyEnforcement";
    /// How far the saved plan is applied; key: the fleet's id.
    pub(crate) const APPLIED_PLAN: &str = "AppliedPlan";
    /// Timeline events, with the columns of the database table of that
    /// name; key: the event's id.
    pub(crate) const EVENTS: &str = "fleet_events";
}

/// What the simulator reports about itself in the timeline.
pub(crate) mod status {
    pub(crate) const RUNNING: &str = "running";
    pub(crate) const AWAITING_SOURCE: &str = "awaiting-source-bootstrap";
    pub(crate) const AWAITING_POLICY_BOOTSTRAP: &str = "awaiting-policy-bootstrap";
    pub(crate) const AWAITING_POLICY: &str = "awaiting-policy";
    pub(crate) const AWAITING_REAUTHORIZATION: &str = "awaiting-source-reauthorization";
    pub(crate) const APPLICATION_REJECTED: &str = "application-rejected";
    pub(crate) const INITIALIZATION_ERROR: &str = "initialization-error";
    pub(crate) const UNAVAILABLE: &str = "unavailable";
    pub(crate) const STOPPED: &str = "stopped";
}

/// The name events carry in their `component` column.
const COMPONENT: &str = "simulator";
/// The policy decisions are read this long after the rows they depend on
/// last changed, so one change of the tables and the decisions it causes
/// are seen together.
const POLICY_SETTLE_MS: u64 = 100;
/// The newest events kept as records.
const MAX_EVENTS: usize = 128;

/// When the simulator first started, on both clocks. Every later time is
/// measured from here, so deadlines and acknowledgements stay comparable
/// across a stop and the next start.
#[derive(Clone, Copy)]
struct Origin {
    instant: Instant,
    utc_ms: u64,
}

/// A timeline event.
#[derive(Clone, Debug)]
struct Event {
    time_ms: u64,
    kind: &'static str,
    message: String,
    decision_id: Option<Uuid>,
    plan_version: Option<String>,
}

/// What subscribers have been told. An operation that fails restores it, so
/// the next one emits the whole difference again.
#[derive(Clone)]
struct Published {
    records: Records,
    /// Keys of the event records, oldest first.
    events: VecDeque<String>,
    event_sequence: u64,
    /// Events raised while nothing could be emitted.
    held: Vec<Event>,
    /// Where each execution was last reported, as GPU and its location.
    locations: BTreeMap<String, (Uuid, String)>,
    applied_plan_version: Option<String>,
    status: Option<(String, Option<String>)>,
}

/// The changes one operation emits, all effective at `at` (UTC ms).
struct Batch {
    at: u64,
    changes: Vec<SourceChange>,
}

/// One telemetry simulator instance.
pub(crate) struct TelemetrySimulatorContinuousModel {
    descriptor: ComponentDescriptor,
    config: TelemetrySimulatorContinuousModelConfig,
    scope: (String, String),
    clock: Arc<dyn Clock>,
    wake: Arc<Wake>,
    /// The output's identity, with the incarnation the graph assigned this
    /// object at its first start.
    identity: Option<GraphProducerIdentity>,
    output: Output,
    sequence: u64,
    origin: Option<Origin>,
    started: bool,
    paused: bool,
    retired: bool,
    /// This activation has its starting state.
    loaded: bool,
    /// Where this activation's starting state ends on each input.
    cuts: BoundedBootstrapCuts,
    rows: Rows,
    /// Table rows changed since the fleet was last read from them.
    tables_pending: bool,
    /// When the policy decisions are read next, on the monotonic clock.
    policy_due: Option<u64>,
    /// The fleet last accepted from the table rows.
    fleet: Option<Fleet>,
    /// The policy assessment last adopted for `fleet`.
    policy: Option<PolicyAssessment>,
    /// The table rows are a complete, valid fleet that the simulation
    /// follows.
    source_ready: bool,
    /// The source came back under a running simulation, which resumes once a
    /// fresh policy assessment arrives.
    recovering_source: bool,
    simulation: Simulation,
    published: Published,
}

impl TelemetrySimulatorContinuousModel {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        config: TelemetrySimulatorContinuousModelConfig,
        scope: Option<&Scope>,
    ) -> Self {
        Self::with_clock(descriptor, config, scope, Arc::new(SystemClock))
    }

    pub(crate) fn with_clock(
        descriptor: ComponentDescriptor,
        config: TelemetrySimulatorContinuousModelConfig,
        scope: Option<&Scope>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let scope: (String, String) = (
            scope
                .map_or("volatile", |scope| scope.instance_id.as_str())
                .into(),
            scope
                .map_or("volatile", |scope| scope.graph_id.as_str())
                .into(),
        );
        let published = Published {
            records: Records::new(descriptor.id().as_str()),
            events: VecDeque::new(),
            event_sequence: 0,
            held: Vec::new(),
            locations: BTreeMap::new(),
            applied_plan_version: None,
            status: None,
        };
        Self {
            descriptor,
            config,
            scope,
            clock,
            wake: Wake::new(),
            identity: None,
            output: Output::new(),
            sequence: 0,
            origin: None,
            started: false,
            paused: false,
            retired: false,
            loaded: false,
            cuts: BoundedBootstrapCuts::default(),
            rows: Rows::default(),
            tables_pending: false,
            policy_due: None,
            fleet: None,
            policy: None,
            source_ready: false,
            recovering_source: false,
            simulation: Simulation::default(),
            published,
        }
    }

    /// Milliseconds on the monotonic clock since the first start.
    fn now(&self) -> Result<u64> {
        let origin = self
            .origin
            .context("the telemetry simulator has not started")?;
        Ok(u64::try_from(
            self.clock
                .now()
                .saturating_duration_since(origin.instant)
                .as_millis(),
        )?)
    }

    /// The wall-clock time of a monotonic time.
    fn utc_at(&self, monotonic_ms: u64) -> Result<u64> {
        self.origin
            .context("the telemetry simulator has not started")?
            .utc_ms
            .checked_add(monotonic_ms)
            .context("the telemetry simulator's clock is out of range")
    }

    /// When scheduled work is next due, on the monotonic clock: table rows
    /// to read, policy decisions to read, or a GPU report.
    fn due(&self) -> Option<u64> {
        [
            self.tables_pending.then_some(0),
            self.policy_due,
            self.simulation.next_report(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Arms the one wakeup at the earliest scheduled work. Nothing is armed
    /// while stopped, paused or loading the starting state.
    fn reschedule(&self) {
        let open = self.started && !self.paused && !self.retired && self.loaded;
        let deadline = self
            .origin
            .zip(self.due())
            .and_then(|(origin, due)| origin.instant.checked_add(Duration::from_millis(due)));
        self.wake.schedule(open, deadline);
    }

    /// The starting state of this activation is complete: the fleet is read
    /// from it on the first wakeup, and the snapshot opens to readers.
    fn finish_loading(&mut self) -> Result<()> {
        self.loaded = true;
        self.tables_pending = true;
        self.output.set_readable(true)
    }

    fn record(
        &mut self,
        batch: &mut Batch,
        label: &str,
        key: &str,
        value: Properties,
        shape: Shape,
    ) -> Result<bool> {
        let change = self
            .published
            .records
            .record(label, key, value, shape, batch.at)?;
        let changed = change.is_some();
        batch.changes.extend(change);
        Ok(changed)
    }

    /// Adds an event to the timeline and drops the oldest beyond the limit.
    fn raise(&mut self, batch: &mut Batch, event: Event) -> Result<()> {
        let sequence = self
            .published
            .event_sequence
            .checked_add(1)
            .context("the telemetry simulator's event sequence is exhausted")?;
        let key = format!("sim/{sequence}");
        let plan_version = event
            .plan_version
            .as_deref()
            .map(str::parse::<u64>)
            .transpose()
            .context("an event's plan version is not a number")?;
        let value = object(json!({
            "event_id": key,
            "sequence": sequence,
            "fleet_id": FLEET_ID,
            "time_ms": event.time_ms,
            "component": COMPONENT,
            "kind": event.kind,
            "message": event.message,
            "decision_id": event.decision_id.map(|id| id.to_string()),
            "plan_version": plan_version,
        }))?;
        self.record(batch, label::EVENTS, &key, value, Shape::Plain)?;
        self.published.event_sequence = sequence;
        self.published.events.push_back(key);
        while self.published.events.len() > MAX_EVENTS {
            if let Some(oldest) = self.published.events.pop_front() {
                batch.changes.extend(self.published.records.remove(
                    label::EVENTS,
                    &oldest,
                    batch.at,
                ));
            }
        }
        Ok(())
    }

    /// Reports a status; one that repeats the last is not an event.
    fn status(&mut self, batch: &mut Batch, status: &str, error: Option<String>) -> Result<()> {
        if self
            .published
            .status
            .as_ref()
            .is_some_and(|(current, detail)| current == status && *detail == error)
        {
            return Ok(());
        }
        let event = status_event(batch.at, status, error.as_deref());
        self.raise(batch, event)?;
        self.published.status = Some((status.to_owned(), error));
        Ok(())
    }

    /// The source of the fleet is lost: the simulation suspends what it
    /// runs until a complete, valid fleet arrives again.
    fn invalidate(&mut self, batch: &mut Batch, reason: &str) -> Result<()> {
        self.source_ready = false;
        self.recovering_source = false;
        if self.simulation.is_initialized() {
            self.simulation.invalidate_source(self.now()?, reason);
        }
        self.status(batch, status::UNAVAILABLE, Some(reason.into()))
    }

    /// Reads the fleet from the table rows and gives it to the simulation.
    /// Rows that are not a valid fleet make the source unavailable.
    fn observe_tables(&mut self, batch: &mut Batch) -> Result<()> {
        self.tables_pending = false;
        if let Err(error) = self.accept_tables(batch) {
            self.invalidate(batch, &format!("{error:#}"))?;
        }
        Ok(())
    }

    fn accept_tables(&mut self, batch: &mut Batch) -> Result<()> {
        let Some(fleet) = adapter::fleet(&self.rows)? else {
            ensure!(self.fleet.is_none(), "the fleet_state row was removed");
            return self.status(batch, status::AWAITING_SOURCE, None);
        };
        let now = self.now()?;
        if !self.source_ready || self.fleet.is_none() {
            // The first fleet, or the first after the source was lost.
            fleet.validate()?;
            if self.simulation.is_initialized() {
                self.observe_configuration(batch, &fleet)?;
                if let Err(error) = self.simulation.offer_plan(fleet.plan(), now) {
                    self.status(
                        batch,
                        status::AWAITING_REAUTHORIZATION,
                        Some(format!("{error:#}")),
                    )?;
                }
                self.recovering_source = true;
            }
            self.fleet = Some(fleet);
            self.policy = None;
            self.source_ready = !self.recovering_source;
        } else {
            self.fleet = Some(fleet.clone());
            if self.simulation.is_initialized() {
                self.observe_configuration(batch, &fleet)?;
                if let Err(error) = self.simulation.offer_plan(fleet.plan(), now) {
                    self.status(
                        batch,
                        status::APPLICATION_REJECTED,
                        Some(format!("{error:#}")),
                    )?;
                }
            }
        }
        self.policy_due = Some(now.saturating_add(POLICY_SETTLE_MS));
        self.apply_simulation(batch)
    }

    /// Gives the simulation new configuration and telemetry rows, and
    /// withdraws the reports of GPUs that left the configuration.
    fn observe_configuration(&mut self, batch: &mut Batch, fleet: &Fleet) -> Result<()> {
        for gpu_id in self.simulation.observe_configuration(fleet, self.now()?)? {
            batch.changes.extend(self.published.records.remove(
                label::GPU_SAMPLE,
                &gpu_id.to_string(),
                batch.at,
            ));
        }
        Ok(())
    }

    /// Reads the policy decisions. A complete, current set that decides
    /// differently from the last is adopted; anything else leaves the
    /// simulation without a policy.
    fn observe_policy(&mut self, batch: &mut Batch) -> Result<()> {
        let Some(fleet) = &self.fleet else {
            return Ok(());
        };
        match adapter::assessment(fleet, &self.rows) {
            Ok(assessment) => {
                if self.policy.as_ref().map(PolicyAssessment::signature)
                    != Some(assessment.signature())
                {
                    self.accept_policy(batch, assessment)?;
                }
            }
            Err(_) => {
                self.policy = None;
                if self.simulation.is_initialized() {
                    self.simulation.invalidate_policy(self.now()?)?;
                }
                self.status(batch, status::AWAITING_POLICY, None)?;
            }
        }
        Ok(())
    }

    fn accept_policy(&mut self, batch: &mut Batch, assessment: PolicyAssessment) -> Result<()> {
        let now = self.now()?;
        self.policy = Some(assessment.clone());
        if self.simulation.is_initialized() {
            self.simulation.observe_policy(&assessment, now)?;
            if self.recovering_source {
                self.simulation.complete_source_recovery(now)?;
                self.recovering_source = false;
                self.source_ready = true;
            }
        }
        self.apply_simulation(batch)
    }

    /// Starts the simulation once it has a fleet and a policy, and from then
    /// on tries to apply the saved plan.
    fn apply_simulation(&mut self, batch: &mut Batch) -> Result<()> {
        let now = self.now()?;
        let Some(fleet) = &self.fleet else {
            return Ok(());
        };
        if self.simulation.is_initialized() {
            if !self.source_ready {
                return Ok(());
            }
            return match self.simulation.retry(now) {
                Ok(()) => self.status(batch, status::RUNNING, None),
                Err(error) => self.status(
                    batch,
                    status::APPLICATION_REJECTED,
                    Some(format!("{error:#}")),
                ),
            };
        }
        if !self.source_ready {
            return self.status(batch, status::AWAITING_SOURCE, None);
        }
        let Some(policy) = &self.policy else {
            return self.status(batch, status::AWAITING_POLICY_BOOTSTRAP, None);
        };
        match self.simulation.initialize(fleet, policy, now) {
            Ok(()) => self.status(batch, status::RUNNING, None),
            Err(error) => {
                let status = if self.simulation.is_initialized() {
                    status::APPLICATION_REJECTED
                } else {
                    status::INITIALIZATION_ERROR
                };
                self.status(batch, status, Some(format!("{error:#}")))
            }
        }
    }

    /// Brings the execution and plan records up to the simulation, and
    /// raises an event for every execution that changed. It runs once, at
    /// the end of an operation, so a record changes at most once in it.
    fn emit_simulation(&mut self, batch: &mut Batch) -> Result<()> {
        if !self.simulation.is_initialized() {
            return Ok(());
        }
        let executions = self.simulation.executions()?;
        let application = self.simulation.application();
        let applied = application.applied_plan_version.clone();
        let keys = executions
            .iter()
            .map(|execution| execution.id.clone())
            .collect::<BTreeSet<_>>();
        batch.changes.extend(self.published.records.retain(
            label::POLICY_ENFORCEMENT,
            &keys,
            batch.at,
        ));
        self.published.locations.retain(|id, _| keys.contains(id));
        let mut actual = Vec::new();
        for execution in executions {
            let mut record = execution.record;
            record.insert("applied_plan_version".into(), json!(applied));
            record.insert(
                "acknowledged_at_ms".into(),
                json!(self.utc_at(execution.acknowledged_monotonic_ms)?),
            );
            actual.push(Value::Object(record.clone()));
            if !self.record(
                batch,
                label::POLICY_ENFORCEMENT,
                &execution.id,
                record,
                Shape::Keyed,
            )? {
                continue;
            }
            let fleet = self.fleet.as_ref().context("the fleet is missing")?;
            let name = fleet
                .workload_name(execution.workload_id)
                .map_or_else(|| execution.workload_id.to_string(), str::to_owned);
            let destination = fleet
                .gpu_location(execution.gpu_id)
                .unwrap_or_else(|| execution.gpu_id.to_string());
            let decision_id = fleet
                .plan()
                .decision_id()
                .filter(|_| applied == Some(fleet.plan().version().to_string()));
            let previous = self.published.locations.insert(
                execution.id.clone(),
                (execution.gpu_id, destination.clone()),
            );
            let replica = format!("{name} replica {}", execution.replica_index + 1);
            let (kind, message) = match execution.state {
                ExecutionState::Running => match previous {
                    Some((gpu_id, origin)) if gpu_id != execution.gpu_id => (
                        "replica-moved",
                        format!("{replica} moved from {origin} to {destination}."),
                    ),
                    _ => (
                        "execution-running",
                        format!("{replica} is running on {destination}."),
                    ),
                },
                ExecutionState::Suspended => (
                    "suspended",
                    format!("{replica} paused on {destination}; memory retained."),
                ),
                ExecutionState::Fenced => (
                    "fenced",
                    format!("{replica} stopped by policy on {destination}; resources released."),
                ),
            };
            let event = Event {
                time_ms: batch.at,
                kind,
                message,
                decision_id,
                plan_version: applied.clone(),
            };
            self.raise(batch, event)?;
        }
        let fleet = self.fleet.as_ref().context("the fleet is missing")?;
        let decision_id = fleet.plan().decision_id();
        let plan = object(json!({
            "schema_version": 1,
            "fleet_id": FLEET_ID,
            "source_ready": self.source_ready,
            "config_revision": fleet.config_revision().to_string(),
            "application": application,
            "execution": actual,
        }))?;
        self.record(batch, label::APPLIED_PLAN, FLEET_ID, plan, Shape::Keyed)?;
        if applied != self.published.applied_plan_version {
            let event = Event {
                time_ms: batch.at,
                kind: "applied",
                message: "Simulator applied the complete plan. Fresh GPU reports are still \
                          required."
                    .into(),
                decision_id,
                plan_version: applied.clone(),
            };
            self.raise(batch, event)?;
            self.published.applied_plan_version = applied;
        }
        Ok(())
    }

    /// Does the scheduled work that is due: reads changed table rows, reads
    /// the policy decisions, and reports for every GPU whose time has come.
    /// Then the records are brought up to the simulation.
    fn advance(&mut self, batch: &mut Batch) -> Result<()> {
        if self.tables_pending {
            self.observe_tables(batch)?;
        }
        let now = self.now()?;
        if self.policy_due.is_some_and(|due| now >= due) {
            self.policy_due = None;
            if let Err(error) = self.observe_policy(batch) {
                self.invalidate(batch, &format!("{error:#}"))?;
            }
        }
        if self.simulation.is_initialized() {
            for sample in self.simulation.tick(now, batch.at)? {
                self.record(
                    batch,
                    label::GPU_SAMPLE,
                    &sample.gpu_id.to_string(),
                    sample.record,
                    Shape::Keyed,
                )?;
            }
        }
        self.emit_simulation(batch)
    }

    /// Wraps `changes` as the next output, derived from `input` when an
    /// input caused them.
    fn emit(
        &mut self,
        changes: &[SourceChange],
        input: Option<&ChangeEnvelope>,
    ) -> Result<Vec<OutputEnvelope>> {
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .context("the telemetry simulator's output sequence is exhausted")?;
        let stream = self.config.stream.clone();
        let mut envelope = match input {
            Some(input) => {
                let envelope = GraphChangeCodec::derive_changes(input, changes, stream, sequence)?;
                envelope.validate_lineage()?;
                envelope
            }
            None => GraphChangeCodec::encode_changes(
                changes,
                stream,
                sequence,
                chrono::DateTime::from_timestamp_millis(i64::try_from(self.clock.utc_ms()?)?),
            )?,
        };
        let identity = self
            .identity
            .as_ref()
            .context("the output has no incarnation before it starts")?;
        GraphProducerProgress::annotate(&mut envelope, identity, sequence)?;
        self.output.publish(&self.published.records, sequence)?;
        self.sequence = sequence;
        Ok(vec![OutputEnvelope {
            execution_context: drasi_plugin_sdk::contracts::telemetry::ExecutionContext::current(),
            port: PortId::output(),
            envelope,
        }])
    }

    /// Runs one emitting operation. If it fails, subscribers have been told
    /// nothing of it, so what they were told is put back.
    fn operate(
        &mut self,
        input: Option<&ChangeEnvelope>,
        work: impl FnOnce(&mut Self, &mut Batch) -> Result<()>,
    ) -> Result<Vec<OutputEnvelope>> {
        let published = self.published.clone();
        let result = self.attempt(input, work);
        if result.is_err() {
            self.published = published;
        }
        self.reschedule();
        result
    }

    fn attempt(
        &mut self,
        input: Option<&ChangeEnvelope>,
        work: impl FnOnce(&mut Self, &mut Batch) -> Result<()>,
    ) -> Result<Vec<OutputEnvelope>> {
        let mut batch = Batch {
            at: self.clock.utc_ms()?,
            changes: Vec::new(),
        };
        for event in std::mem::take(&mut self.published.held) {
            self.raise(&mut batch, event)?;
        }
        work(self, &mut batch)?;
        self.emit(&batch.changes, input)
    }

    /// The wakeup the simulator's scheduled work is armed on.
    #[cfg(test)]
    pub(crate) fn wake(&self) -> Arc<Wake> {
        self.wake.clone()
    }
}

fn object(value: Value) -> Result<Properties> {
    match value {
        Value::Object(object) => Ok(object),
        other => anyhow::bail!("expected a record, found {other}"),
    }
}

fn status_event(time_ms: u64, status: &str, error: Option<&str>) -> Event {
    Event {
        time_ms,
        kind: "component-status",
        message: match error {
            Some(error) => format!("{COMPONENT}: {status}. {error}"),
            None => format!("{COMPONENT}: {status}"),
        },
        decision_id: None,
        plan_version: None,
    }
}

#[async_trait]
impl PluginComponent for TelemetrySimulatorContinuousModel {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> Result<Value> {
        Ok(serde_json::to_value(&self.config)?)
    }

    fn output_readers(&self) -> OutputReaders {
        OutputReaders::new().with_snapshot(PortId::output(), self.output.reader())
    }

    drasi_plugin_sdk::passive_lifecycle!(initialize);

    /// Begins an activation. With a starting state to load, the rows held
    /// from an earlier activation are dropped and nothing is scheduled until
    /// the load completes; without one, the rows held are the state.
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.retired {
            return Err(anyhow::anyhow!("telemetry simulator state has been removed").into());
        }
        if self.started {
            return Err(anyhow::anyhow!("telemetry simulator already started").into());
        }
        // The object keeps the incarnation of its first start.
        if self.identity.is_none() {
            let identity = GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.config.stream.clone(),
                ctx.output_incarnation(&PortId::output())?,
            )?;
            self.output.set_identity(identity.clone())?;
            self.identity = Some(identity);
        }
        if let Some(floor) = ctx.output_sequence_floors().get(&PortId::output()) {
            self.sequence = self.sequence.max(*floor);
            self.output.advance(self.sequence)?;
        }
        if self.origin.is_none() {
            self.origin = Some(Origin {
                instant: self.clock.now(),
                utc_ms: self.clock.utc_ms()?,
            });
        }
        self.started = true;
        self.paused = false;
        self.cuts = BoundedBootstrapCuts::default();
        if self.config.bootstrap {
            self.rows.clear();
            self.loaded = false;
        } else {
            self.finish_loading()?;
        }
        self.reschedule();
        Ok(())
    }

    /// Stops the timers. Reports that come due while paused are made once,
    /// after Resume.
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        if self.started {
            self.paused = true;
        }
        self.reschedule();
        Ok(())
    }

    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused = false;
        self.reschedule();
        Ok(())
    }

    /// Ends the activation. The simulation loses its source, so every
    /// execution that is not fenced is suspended; the next activation
    /// resumes them once it has a fleet and a fresh policy assessment.
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        if self.started {
            self.source_ready = false;
            self.recovering_source = false;
            if self.simulation.is_initialized() {
                self.simulation
                    .invalidate_source(self.now()?, "component-stopped");
            }
            let stopped = (status::STOPPED.to_owned(), None);
            if self.published.status.as_ref() != Some(&stopped) {
                self.published
                    .held
                    .push(status_event(self.clock.utc_ms()?, status::STOPPED, None));
                self.published.status = Some(stopped);
            }
        }
        self.started = false;
        self.paused = false;
        self.loaded = false;
        self.tables_pending = false;
        self.policy_due = None;
        if !self.retired {
            self.output.set_readable(false)?;
        }
        self.reschedule();
        Ok(())
    }

    /// Erase removes the rows, the simulation, the records and the snapshot.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        if ctx.erases_owned_state() {
            if self.started {
                return Err(anyhow::anyhow!(
                    "stop the telemetry simulator before removing its state"
                )
                .into());
            }
            self.output.retire()?;
            self.rows.clear();
            self.fleet = None;
            self.policy = None;
            self.source_ready = false;
            self.recovering_source = false;
            self.simulation = Simulation::default();
            self.published.records.clear();
            self.published.events.clear();
            self.published.held.clear();
            self.published.locations.clear();
            self.published.applied_plan_version = None;
            self.published.status = None;
            self.tables_pending = false;
            self.policy_due = None;
            self.loaded = false;
            self.retired = true;
            self.reschedule();
        }
        Ok(())
    }
}

#[async_trait]
impl PluginBootstrapInput<BoundedBootstrapCuts> for TelemetrySimulatorContinuousModel {
    fn bootstrap_status(&self) -> Result<BootstrapStatus> {
        Ok(BootstrapStatus {
            configured: self.config.bootstrap,
            complete: !self.config.bootstrap || self.loaded,
            reset_allowed: false,
        })
    }

    /// Takes rows of the starting state. Nothing is emitted for them.
    async fn bootstrap(&mut self, input: InputEnvelope) -> Result<()> {
        ensure!(
            self.started && !self.loaded && !self.retired,
            "the telemetry simulator is not loading its starting state"
        );
        ensure!(
            input.port.as_str() == "in",
            "unknown telemetry simulator input port"
        );
        self.rows
            .apply(GraphChangeCodec::decode_changes(&input.envelope)?)?;
        Ok(())
    }

    /// The starting state is complete up to `cuts`; an input at or before
    /// its cut is already part of it.
    async fn bootstrap_completed(&mut self, cuts: BoundedBootstrapCuts) -> Result<()> {
        ensure!(
            self.started && !self.retired,
            "the telemetry simulator is not running"
        );
        // Without a starting state to load, the start already completed.
        if self.loaded {
            return Ok(());
        }
        self.cuts = cuts;
        self.finish_loading()?;
        self.reschedule();
        Ok(())
    }
}

#[async_trait]
impl PluginContinuousModel for TelemetrySimulatorContinuousModel {
    fn bootstrap_input(&mut self) -> Option<BootstrapInput<'_>> {
        Some(BootstrapInput::Bounded(self))
    }

    /// Applies changed rows and emits what they change at once; the policy
    /// decisions are read after they settle, on a wakeup.
    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        ensure!(
            self.started && self.loaded && !self.retired,
            "the telemetry simulator is not running"
        );
        ensure!(
            input.port.as_str() == "in",
            "unknown telemetry simulator input port"
        );
        ensure!(
            input.envelope.system().control().is_none(),
            "the telemetry simulator accepts graph data, not scheduling or recovery controls"
        );
        if self.cuts.covers(&input.envelope)? {
            return Ok(Vec::new());
        }
        let staged = self
            .rows
            .stage(GraphChangeCodec::decode_changes(&input.envelope)?)?;
        self.operate(Some(&input.envelope), |simulator, batch| {
            let touched = simulator.rows.commit(staged);
            if touched.tables {
                simulator.tables_pending = true;
            }
            if touched.policy {
                simulator.policy_due = Some(simulator.now()?.saturating_add(POLICY_SETTLE_MS));
            }
            simulator.advance(batch)
        })
    }

    fn wakeups(&mut self) -> Option<&mut dyn PluginWakeups> {
        Some(self)
    }
}

#[async_trait]
impl PluginWakeups for TelemetrySimulatorContinuousModel {
    fn wakeup_source(&self) -> Arc<dyn WakeupSource> {
        self.wake.clone()
    }

    async fn on_wakeup(&mut self) -> Result<Vec<OutputEnvelope>> {
        if !self.started || self.paused || self.retired || !self.loaded {
            return Ok(Vec::new());
        }
        self.operate(None, Self::advance)
    }
}

#[cfg(test)]
mod tests;
