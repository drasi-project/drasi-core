// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The Continuous Policy: lifecycle, starting state, incremental evaluation,
//! management and continuation of re-evaluated decisions.

use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use drasi_plugin_sdk::contracts::{
    BootstrapStatus, ChangeEnvelope, ComponentDescriptor, ElementImage, ElementPatch,
    GraphChangeCodec, GraphProducerIdentity, GraphProducerProgress, InputEnvelope, OutputEnvelope,
    OutputReaders, PortId, SystemMetadata,
};
use drasi_plugin_sdk::types::models::{Element, ElementReference, SourceChange};
use drasi_plugin_sdk::{
    lifecycle::{
        ApplyContext, ApplyError, Assessment, DisposeContext, InitializeContext, LifecycleError,
        LifecycleResult, PauseContext, ResumeContext, StartContext, StopContext, UpdateBoundary,
    },
    update_planning::{self, ensure_same_component, inputs_changed},
    wire::ApplyUpdateRequest,
    wire::Scope,
    wire::UpdateRequest,
    BootstrapInput, BoundedBootstrapCuts, PluginBootstrapInput, PluginComponent,
    PluginContinuations, PluginContinuousModel, PluginManagement,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use crate::{
    config::PolicyConfig,
    decide::Live,
    output::{Output, Rows},
};

#[cfg(test)]
mod tests;

/// Most decisions one continuation envelope carries.
pub(crate) const CONTINUATION_BATCH: usize = 1024;
/// Re-evaluations between cooperative yields during an update.
const YIELD_EVERY: usize = 256;

type Key = (Arc<str>, Arc<str>);

fn key(reference: &ElementReference) -> Key {
    (reference.namespace.clone(), reference.element_id.clone())
}

/// Labels and properties: the observable content of a decision row.
fn same_row(left: &Element, right: &Element) -> bool {
    left.metadata().labels == right.metadata().labels && left.properties() == right.properties()
}

/// The change that moves the published row of `reference` to `desired`.
fn row_change(
    published: Option<&Element>,
    desired: Option<&Element>,
    effective_from: u64,
) -> Option<SourceChange> {
    match (published, desired) {
        (None, None) => None,
        (None, Some(desired)) => Some(SourceChange::Insert {
            element: desired.clone(),
        }),
        (Some(published), Some(desired)) if same_row(published, desired) => None,
        (Some(_), Some(desired)) => Some(SourceChange::Replace {
            element: desired.clone(),
        }),
        (Some(published), None) => {
            let mut metadata = published.metadata().clone();
            metadata.effective_from = effective_from;
            Some(SourceChange::Delete { metadata })
        }
    }
}

/// Pure planning used by the factory and the live instance. The proposed
/// configuration is validated, and its policy compiled, exactly as
/// construction would.
pub(crate) fn assess(request: &UpdateRequest) -> Result<Assessment> {
    ensure_same_component(request)?;
    let current = PolicyConfig::parse(request.current.configuration.clone())
        .context("current configuration")?;
    let proposed = PolicyConfig::parse(request.proposed.configuration.clone())
        .context("proposed configuration")?;
    Live::new(proposed.clone()).context("proposed configuration")?;
    Ok(current.plan(&proposed, inputs_changed(request)))
}

pub(crate) struct ContinuousPolicy {
    descriptor: ComponentDescriptor,
    live: Live,
    /// The output's construction scope and graph.
    scope: (String, String),
    /// The output's identity, with the incarnation the graph assigned this
    /// object at its first start.
    identity: Option<GraphProducerIdentity>,
    output: Output,
    sequence: u64,
    /// Complete images of every retained, label-matching input element.
    inputs: HashMap<ElementReference, Element>,
    /// The decision rows downstream has been sent.
    published: Rows,
    /// Re-evaluated decisions that differ from `published`, in key order.
    pending: BTreeMap<Key, (ElementReference, Option<Element>)>,
    /// Latest input effective time; re-evaluated decisions carry it.
    high_water: u64,
    last_system: Option<Arc<SystemMetadata>>,
    /// The input positions this activation's starting state already covers.
    cuts: BoundedBootstrapCuts,
    /// This activation's starting state has been evaluated, or none is
    /// configured.
    initialized: bool,
    started: bool,
    paused: bool,
    retired: bool,
}

impl ContinuousPolicy {
    pub(crate) fn new(
        descriptor: ComponentDescriptor,
        configuration: serde_json::Value,
        scope: Option<&Scope>,
    ) -> Result<Self> {
        let live = Live::new(PolicyConfig::parse(configuration)?)?;
        let scope: (String, String) = (
            scope
                .map_or("volatile", |scope| scope.instance_id.as_str())
                .into(),
            scope
                .map_or("volatile", |scope| scope.graph_id.as_str())
                .into(),
        );
        let output = Output::new()?;
        Ok(Self {
            descriptor,
            live,
            scope,
            identity: None,
            output,
            sequence: 0,
            inputs: HashMap::new(),
            published: Rows::new(),
            pending: BTreeMap::new(),
            high_water: 0,
            last_system: None,
            cuts: BoundedBootstrapCuts::default(),
            initialized: false,
            started: false,
            paused: false,
            retired: false,
        })
    }

    fn ensure_running(&self) -> Result<()> {
        ensure!(
            self.started && !self.paused && !self.retired,
            "Continuous Policy is not running"
        );
        ensure!(
            self.initialized,
            "Continuous Policy has not loaded its starting state"
        );
        Ok(())
    }

    /// Commits one staged batch to the retained inputs.
    fn retain(
        &mut self,
        touched: Vec<(ElementReference, u64)>,
        mut staged: HashMap<ElementReference, Option<Element>>,
    ) {
        for (reference, effective_from) in touched {
            self.pending.remove(&key(&reference));
            self.high_water = self.high_water.max(effective_from);
            match staged.remove(&reference).flatten() {
                Some(element) => self.inputs.insert(reference, element),
                None => self.inputs.remove(&reference),
            };
        }
    }

    fn next_sequence(&self) -> Result<u64> {
        self.sequence
            .checked_add(1)
            .context("policy output sequence exhausted")
    }

    /// Annotates and publishes one output envelope, then commits its sequence.
    fn emit(
        &mut self,
        mut envelope: ChangeEnvelope,
        sequence: u64,
        rows: Vec<(ElementReference, Option<Element>)>,
    ) -> Result<OutputEnvelope> {
        envelope.validate_lineage()?;
        let identity = self
            .identity
            .as_ref()
            .context("the output has no incarnation before it starts")?;
        GraphProducerProgress::annotate(&mut envelope, identity, sequence)?;
        self.output.publish(rows.iter().cloned(), sequence)?;
        for (reference, row) in rows {
            match row {
                Some(row) => self.published.insert(reference, row),
                None => self.published.remove(&reference),
            };
        }
        self.sequence = sequence;
        Ok(OutputEnvelope {
            execution_context: drasi_plugin_sdk::contracts::telemetry::ExecutionContext::current(),
            port: PortId::output(),
            envelope,
        })
    }

    /// Applies one input batch to a staged copy of the retained inputs and
    /// returns the touched references in first-touch order with their latest
    /// effective time. Nothing is committed here.
    fn stage(
        &self,
        changes: Vec<SourceChange>,
    ) -> Result<(
        Vec<(ElementReference, u64)>,
        HashMap<ElementReference, Option<Element>>,
    )> {
        let mut staged: HashMap<ElementReference, Option<Element>> = HashMap::new();
        let mut touched: Vec<(ElementReference, u64)> = Vec::new();
        let mut positions: HashMap<ElementReference, usize> = HashMap::new();
        for change in changes {
            change.validate()?;
            let metadata = match &change {
                SourceChange::Insert { element }
                | SourceChange::Replace { element }
                | SourceChange::Update { element, .. } => element.metadata(),
                SourceChange::Delete { metadata } => metadata,
                SourceChange::Future { .. } => {
                    bail!("policy transforms do not accept scheduled notifications")
                }
            };
            let reference = metadata.reference.clone();
            match positions.get(&reference) {
                Some(&index) => touched[index].1 = metadata.effective_from,
                None => {
                    positions.insert(reference.clone(), touched.len());
                    touched.push((reference.clone(), metadata.effective_from));
                }
            }
            let next = match change {
                SourceChange::Insert { element } | SourceChange::Replace { element } => {
                    Some(element).filter(|element| self.live.selects(element))
                }
                SourceChange::Update {
                    element,
                    removed_properties,
                } => {
                    let base = match staged.get(&reference) {
                        Some(staged) => staged.as_ref(),
                        None => self.inputs.get(&reference),
                    };
                    match base {
                        Some(base) => {
                            let patch = ElementPatch::try_new(
                                ElementImage::try_from(element)?,
                                removed_properties,
                            )?;
                            Some(patch.apply_to(Some(base))?)
                                .filter(|element| self.live.selects(element))
                        }
                        // A patch of an element outside the label filter is ignored.
                        None if !self.live.selects(&element) => None,
                        None => {
                            bail!("policy input patch for {reference} has no retained full image")
                        }
                    }
                }
                SourceChange::Delete { .. } => None,
                SourceChange::Future { .. } => {
                    bail!("policy transforms do not accept scheduled notifications")
                }
            };
            staged.insert(reference, next);
        }
        let mut retained = self.inputs.len();
        for (reference, element) in &staged {
            match (self.inputs.contains_key(reference), element.is_some()) {
                (false, true) => retained += 1,
                (true, false) => retained -= 1,
                _ => {}
            }
        }
        ensure!(
            retained as u64 <= self.live.config.max_retained_inputs,
            "Continuous Policy would retain {retained} inputs, above maxRetainedInputs {}",
            self.live.config.max_retained_inputs
        );
        Ok((touched, staged))
    }

    /// Evaluates every retained input under `live` and returns every row
    /// whose desired decision differs from the published one. A decision
    /// carries `at`, or its input's own effective time without one.
    async fn differences(
        &self,
        live: &Live,
        at: Option<u64>,
        cancelled: impl Fn() -> bool,
    ) -> Result<BTreeMap<Key, (ElementReference, Option<Element>)>> {
        let mut pending = BTreeMap::new();
        for (index, (reference, element)) in self.inputs.iter().enumerate() {
            if index % YIELD_EVERY == YIELD_EVERY - 1 {
                tokio::task::yield_now().await;
                ensure!(!cancelled(), "policy evaluation was cancelled");
            }
            let desired = live.decide(element, at.unwrap_or(element.metadata().effective_from))?;
            if row_change(self.published.get(reference), Some(&desired), 0).is_some() {
                pending.insert(key(reference), (reference.clone(), Some(desired)));
            }
        }
        for reference in self.published.keys() {
            if !self.inputs.contains_key(reference) {
                pending.insert(key(reference), (reference.clone(), None));
            }
        }
        Ok(pending)
    }

    /// Re-evaluates every retained input for a policy update.
    async fn reevaluate(
        &self,
        live: &Live,
        ctx: &ApplyContext,
    ) -> Result<BTreeMap<Key, (ElementReference, Option<Element>)>, ApplyError> {
        self.differences(live, Some(self.high_water), || {
            ctx.cancellation().is_cancelled()
        })
        .await
        .map_err(ApplyError::Failed)
    }
}

/// Restamps a deferred decision so continuation output never moves
/// backwards behind input that was committed after the update.
fn at(mut element: Element, high_water: u64) -> Element {
    let metadata = match &mut element {
        Element::Node { metadata, .. } | Element::Relation { metadata, .. } => metadata,
    };
    metadata.effective_from = metadata.effective_from.max(high_water);
    element
}

#[async_trait]
impl PluginComponent for ContinuousPolicy {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> Result<serde_json::Value> {
        Ok(serde_json::to_value(&self.live.config)?)
    }

    fn management(&mut self) -> Option<&mut dyn PluginManagement> {
        Some(self)
    }

    fn output_readers(&self) -> OutputReaders {
        OutputReaders::new().with_snapshot(PortId::output(), self.output.reader())
    }

    /// The policy was compiled at construction; there is nothing to bind.
    async fn initialize(&mut self, _ctx: &InitializeContext) -> LifecycleResult {
        Ok(())
    }

    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        if ctx.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        if self.retired {
            return Err(anyhow::anyhow!("policy state has been deprovisioned").into());
        }
        if self.started {
            return Err(anyhow::anyhow!("Continuous Policy already started").into());
        }
        // The object keeps the incarnation of its first start.
        if self.identity.is_none() {
            let identity = GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.live.config.stream.clone(),
                ctx.output_incarnation(&PortId::output())?,
            )?;
            self.output.set_identity(identity.clone())?;
            self.identity = Some(identity);
        }
        // A configured starting state replaces the retained inputs: the
        // graph loads the inputs' current state before any live input.
        self.cuts = BoundedBootstrapCuts::default();
        self.initialized = !self.live.config.bootstrap;
        if self.live.config.bootstrap {
            self.inputs.clear();
            self.pending.clear();
        }
        self.output.set_running(true)?;
        self.started = true;
        self.paused = false;
        Ok(())
    }

    /// Transformation is host-driven and completes before returning, so a
    /// pause settles immediately. Input and continuation are refused while
    /// paused; retained state and pending re-evaluations are kept.
    async fn pause(&mut self, _ctx: &PauseContext) -> LifecycleResult {
        if self.started {
            self.paused = true;
        }
        Ok(())
    }

    async fn resume(&mut self, _ctx: &ResumeContext) -> LifecycleResult {
        self.paused = false;
        Ok(())
    }

    /// Nothing is in flight between host calls, so Drain and Abort are the
    /// same. The published decisions survive for a later Start, and so do
    /// the retained inputs unless that Start loads a starting state.
    async fn stop(&mut self, _ctx: &StopContext) -> LifecycleResult {
        if !self.retired {
            self.output.set_running(false)?;
        }
        self.initialized = false;
        self.started = false;
        self.paused = false;
        Ok(())
    }

    /// `Erase` discards the retained inputs, decisions and pending
    /// re-evaluations and retires the snapshot reader.
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        if ctx.erases_owned_state() && !self.retired {
            self.output.retire()?;
            self.inputs.clear();
            self.published.clear();
            self.pending.clear();
            self.cuts = BoundedBootstrapCuts::default();
            self.retired = true;
        }
        Ok(())
    }
}

#[async_trait]
impl PluginManagement for ContinuousPolicy {
    fn assess(&self, request: &UpdateRequest) -> Result<Assessment> {
        let assessment = assess(request)?;
        let proposed = PolicyConfig::parse(request.proposed.configuration.clone())?;
        // Fewer retained inputs than are live cannot be adopted in place.
        if self.inputs.len() as u64 > proposed.max_retained_inputs {
            return Ok(Assessment::supported(
                UpdateBoundary::Replace,
                drasi_plugin_sdk::contracts::ComponentUpdateData::Preserve,
            ));
        }
        Ok(assessment)
    }

    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        if self.retired {
            return Err(ApplyError::refused("policy state has been deprovisioned"));
        }
        let current = PolicyConfig::parse(update.request.current.configuration.clone())
            .map_err(ApplyError::refused)?;
        let proposed = PolicyConfig::parse(update.request.proposed.configuration.clone())
            .map_err(ApplyError::refused)?;
        update_planning::confirm_update(update, "policy", current == self.live.config, || {
            PluginManagement::assess(self, &update.request).map_err(ApplyError::refused)
        })?;
        update_planning::instance_boundary(
            ctx.boundary(),
            "continuous model",
            self.started,
            self.paused,
        )?;
        // Built and evaluated completely before the swap, so a failure leaves
        // the continuous model unchanged.
        let live = Live::new(proposed).map_err(ApplyError::refused)?;
        let pending = self.reevaluate(&live, ctx).await?;
        self.live = live;
        self.pending = pending;
        Ok(())
    }
}

/// The inputs' current state, loaded at every start when the derived
/// `bootstrap` setting is on.
#[async_trait]
impl PluginBootstrapInput<BoundedBootstrapCuts> for ContinuousPolicy {
    fn bootstrap_status(&self) -> Result<BootstrapStatus> {
        let configured = self.live.config.bootstrap;
        Ok(BootstrapStatus {
            configured,
            complete: !configured || self.initialized,
            reset_allowed: false,
        })
    }

    /// Retains one batch of the starting state. Nothing is evaluated or
    /// published until the whole state has arrived.
    async fn bootstrap(&mut self, input: InputEnvelope) -> Result<()> {
        ensure!(
            self.started && !self.retired && !self.initialized,
            "Continuous Policy is not loading a starting state"
        );
        ensure!(input.port == PortId::input(), "unknown policy input port");
        let (touched, staged) = self.stage(GraphChangeCodec::decode_changes(&input.envelope)?)?;
        self.retain(touched, staged);
        Ok(())
    }

    /// Evaluates the loaded state. The decisions of a first start become
    /// the output's starting state; a later start of the same object queues
    /// only the decisions that differ from the ones it last published.
    async fn bootstrap_completed(&mut self, cuts: BoundedBootstrapCuts) -> Result<()> {
        ensure!(
            self.started && !self.retired,
            "Continuous Policy is not running"
        );
        if self.initialized {
            return Ok(());
        }
        let differences = self.differences(&self.live, None, || false).await?;
        if self.sequence == 0 && self.published.is_empty() {
            let rows = differences.into_values().collect::<Vec<_>>();
            self.output.publish(rows.iter().cloned(), 0)?;
            for (reference, row) in rows {
                if let Some(row) = row {
                    self.published.insert(reference, row);
                }
            }
        } else {
            self.pending = differences;
        }
        self.cuts = cuts;
        self.initialized = true;
        Ok(())
    }
}

#[async_trait]
impl PluginContinuousModel for ContinuousPolicy {
    fn bootstrap_input(&mut self) -> Option<BootstrapInput<'_>> {
        Some(BootstrapInput::Bounded(self))
    }

    async fn transform(&mut self, input: InputEnvelope) -> Result<Vec<OutputEnvelope>> {
        self.ensure_running()?;
        ensure!(input.port == PortId::input(), "unknown policy input port");
        ensure!(
            input.envelope.system().control().is_none(),
            "policy transforms accept graph data, not scheduling or recovery controls"
        );
        // The starting state already holds what this input carries.
        if self.cuts.covers(&input.envelope)? {
            return Ok(Vec::new());
        }
        let sequence = self.next_sequence()?;
        let (touched, staged) = self.stage(GraphChangeCodec::decode_changes(&input.envelope)?)?;
        let mut changes = Vec::new();
        let mut rows = Vec::new();
        for (reference, effective_from) in &touched {
            let desired = match staged.get(reference).and_then(Option::as_ref) {
                Some(element) => Some(self.live.decide(element, *effective_from)?),
                None => None,
            };
            if let Some(change) = row_change(
                self.published.get(reference),
                desired.as_ref(),
                *effective_from,
            ) {
                changes.push(change);
                rows.push((reference.clone(), desired));
            }
        }
        let envelope = GraphChangeCodec::derive_changes(
            &input.envelope,
            &changes,
            self.live.config.stream.clone(),
            sequence,
        )?;
        let output = self.emit(envelope, sequence, rows)?;
        self.retain(touched, staged);
        self.last_system = Some(input.envelope.system().clone());
        Ok(vec![output])
    }

    fn continuations(&mut self) -> Option<&mut dyn PluginContinuations> {
        Some(self)
    }
}

#[async_trait]
impl PluginContinuations for ContinuousPolicy {
    fn has_pending_emissions(&self) -> bool {
        self.started && !self.paused && !self.retired && !self.pending.is_empty()
    }

    /// Emits up to [`CONTINUATION_BATCH`] re-evaluated decisions that differ
    /// from what downstream has, after a policy update.
    async fn continue_transform(&mut self) -> Result<Vec<OutputEnvelope>> {
        self.ensure_running()?;
        if self.pending.is_empty() {
            return Ok(Vec::new());
        }
        let sequence = self.next_sequence()?;
        let keys: Vec<Key> = self
            .pending
            .keys()
            .take(CONTINUATION_BATCH)
            .cloned()
            .collect();
        let mut changes = Vec::new();
        let mut rows = Vec::new();
        for key in &keys {
            let (reference, desired) = &self.pending[key];
            let desired = desired.clone().map(|element| at(element, self.high_water));
            if let Some(change) = row_change(
                self.published.get(reference),
                desired.as_ref(),
                self.high_water,
            ) {
                changes.push(change);
                rows.push((reference.clone(), desired));
            }
        }
        let envelope = GraphChangeCodec::encode_changes(
            &changes,
            self.live.config.stream.clone(),
            sequence,
            self.last_system
                .as_ref()
                .and_then(|system| system.timestamp()),
        )?;
        let output = self.emit(envelope, sequence, rows)?;
        for key in keys {
            self.pending.remove(&key);
        }
        Ok(vec![output])
    }
}
