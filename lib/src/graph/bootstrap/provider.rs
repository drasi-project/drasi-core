// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! `PipeBootstrapProvider`: bootstraps a subscriber over its bootstrap edges and hands over to live input.

use super::*;

/// A subscriber's bootstrap through its bootstrap edges.
///
/// Each snapshot opens one session per bound bootstrap input and merges them
/// in producer order. Records from a producer that is also one of the
/// subscriber's data inputs are attributed to that input; records from a local
/// [`BootstrapProviderComponent`] are not. A persistent subscriber saves each
/// producer's completion state and returns it with the next request to that
/// producer. A completed bootstrap is reused by a persistent subscriber and by
/// a restarted volatile one that keeps its own input progress and whose
/// connections kept everything sent while it was stopped, and rebuilt by any
/// other volatile one.
pub struct PipeBootstrapProvider {
    pub(super) graph_id: Arc<str>,
    pub(super) component: ComponentId,
    pub(super) ports: BootstrapPorts,
    pub(super) control: ComponentControl,
    pub(super) progress: Option<Arc<QuerySourceProgress>>,
    pub(super) labels: Option<BootstrapLabels>,
    pub(super) completed: AtomicBool,
    pub(super) prepared: Mutex<Option<Prepared>>,
}

impl PipeBootstrapProvider {
    pub fn new(
        graph_id: impl Into<Arc<str>>,
        ports: BootstrapPorts,
        control: ComponentControl,
        progress: Option<Arc<QuerySourceProgress>>,
    ) -> anyhow::Result<Arc<Self>> {
        Self::new_with_labels(graph_id, ports, control, progress, None)
    }

    /// A subscriber that declares the labels it reads (a query) asks every
    /// producer for only those labels; relays forward them to their providers.
    pub fn new_with_labels(
        graph_id: impl Into<Arc<str>>,
        ports: BootstrapPorts,
        control: ComponentControl,
        progress: Option<Arc<QuerySourceProgress>>,
        labels: Option<BootstrapLabels>,
    ) -> anyhow::Result<Arc<Self>> {
        if let Some(labels) = &labels {
            labels.validate()?;
        }
        let graph_id = graph_id.into();
        let component = control.id().clone();
        if let Some(progress) = &progress {
            anyhow::ensure!(
                progress.graph_id() == graph_id.as_ref() && progress.component_id() == &component,
                "bootstrap progress belongs to another component"
            );
        }
        Ok(Arc::new(Self {
            graph_id,
            component,
            ports,
            control,
            progress,
            labels,
            completed: AtomicBool::new(false),
            prepared: Mutex::new(None),
        }))
    }

    /// Record that the subscriber already completed a bootstrap, for a subscriber
    /// without a source progress owner.
    #[cfg(test)]
    pub(crate) fn mark_completed(&self) {
        self.completed.store(true, Ordering::Release);
    }

    pub(super) fn bootstrap_complete(&self) -> bool {
        match &self.progress {
            Some(progress) => progress.snapshot().bootstrap_complete,
            None => self.completed.load(Ordering::Acquire),
        }
    }

    /// A restarted persistent subscriber that completed its bootstrap asks each
    /// producer to restore its own kind of handover without a new snapshot.
    pub(super) async fn resume_producers(
        &self,
        state: &dyn BootstrapState,
        saved: &mut Handovers,
        replay: &mut Vec<ChangeEnvelope>,
    ) -> anyhow::Result<BootstrapPreparation> {
        let edges = self.ports.inputs();
        if saved.len() != edges.len()
            || edges.iter().any(|edge| !saved.contains_key(&edge.producer))
        {
            // A completed subscriber cannot use some other binding's checkpoint,
            // including an older snapshot that saved no output owner.
            return Ok(BootstrapPreparation::ResetRequired);
        }
        let mut changed = false;
        for edge in edges {
            let endpoint = edge.producer.clone();
            let local = edge.local;
            let mut reader = BootstrapSessionReader::new(self.ports.clone(), edge.clone());
            let saved_state = match &saved[&endpoint] {
                Handover::Output { producer } => {
                    let progress = self
                        .progress
                        .as_ref()
                        .ok_or_else(|| {
                            anyhow::anyhow!("output replay requires committed input progress")
                        })?
                        .snapshot();
                    let Some(checkpoint) = progress
                        .checkpoints
                        .get(&SourceProgressKey::Stream(producer.stream().clone()))
                    else {
                        return Ok(BootstrapPreparation::ResetRequired);
                    };
                    anyhow::ensure!(
                        producer.component_id() == &endpoint.component
                            && producer.graph_id() == self.graph_id.as_ref(),
                        "saved output owner belongs to a different bootstrap edge"
                    );
                    let after = OutputCursor::try_new(producer.clone(), checkpoint.sequence)?;
                    reader.replay_after(&self.control, &after, replay).await?;
                    continue;
                }
                Handover::Provider(state) => state.clone(),
            };
            if let Some(after) = self.catch_up_point(&endpoint, local) {
                match self
                    .catch_up(&mut reader, state, saved, &endpoint, after, replay)
                    .await
                {
                    Ok(next) => {
                        changed |= next;
                        continue;
                    }
                    // The producer can only resume this subscriber as before.
                    Err(error) if is_catch_up_failure(&error, CatchUpFailure::Unsupported) => {
                        reader = BootstrapSessionReader::new(self.ports.clone(), edge);
                    }
                    // History is gone: only this subscriber resets or fails.
                    Err(error)
                        if is_catch_up_failure(&error, CatchUpFailure::PositionUnavailable) =>
                    {
                        log::warn!(
                            "Subscriber {} cannot catch up with {}: {error:#}",
                            self.component,
                            endpoint.component
                        );
                        return Ok(BootstrapPreparation::ResetRequired);
                    }
                    Err(error) => return Err(error),
                }
            }
            let Some(bytes) = saved_state else {
                continue;
            };
            reader.resume(&self.control, bytes.clone(), None).await?;
            loop {
                match reader.next().await? {
                    BootstrapSessionItem::State(intent) => {
                        retain_intent(state, saved, &endpoint, intent).await?;
                    }
                    BootstrapSessionItem::Complete { state: next, .. } => {
                        if let Some(next) = next.filter(|next| !matches!(saved.get(&endpoint), Some(Handover::Provider(Some(old))) if old == next)) {
                            saved.insert(endpoint, Handover::Provider(Some(next)));
                            changed = true;
                        }
                        break;
                    }
                    _ => anyhow::bail!("unexpected data in provider handover resume"),
                }
            }
        }
        if changed {
            state.write(encode_sessions(saved)?).await?;
        }
        Ok(BootstrapPreparation::Ready)
    }

    /// The saved position a returning subscriber catches up after: its
    /// committed checkpoint for the source on the other end of a relayed
    /// bootstrap edge.
    pub(super) fn catch_up_point(
        &self,
        endpoint: &OutputEndpoint,
        local: bool,
    ) -> Option<SourceCatchUp> {
        if local {
            return None;
        }
        let progress = self.progress.as_ref()?.snapshot();
        progress
            .checkpoints
            .get(&SourceProgressKey::Source(endpoint.component.clone()))
            .map(|checkpoint| SourceCatchUp::new(endpoint.component.clone(), checkpoint))
    }

    /// Read one catch-up session into `replay`. Each record must come after
    /// the previous one (and the saved position) by the source's ordering
    /// rule, or without one by its numbering; the handover may not be before
    /// the last record. Returns whether the saved provider state changed.
    pub(super) async fn catch_up(
        &self,
        reader: &mut BootstrapSessionReader,
        state: &dyn BootstrapState,
        saved: &mut Handovers,
        endpoint: &OutputEndpoint,
        after: SourceCatchUp,
        replay: &mut Vec<ChangeEnvelope>,
    ) -> anyhow::Result<bool> {
        let saved_state = match saved.get(endpoint) {
            Some(Handover::Provider(state)) => state.clone(),
            _ => None,
        };
        let policy = self
            .progress
            .as_ref()
            .and_then(|progress| progress.input_policy(&endpoint.component));
        let key = SourceProgressKey::Source(endpoint.component.clone());
        let mut last = after.checkpoint();
        reader
            .catch_up(&self.control, after, saved_state.clone(), None)
            .await?;
        let mut caught_up = Vec::new();
        loop {
            match reader.next().await? {
                BootstrapSessionItem::Replay(record) => {
                    let progress =
                        crate::graph::recovery::producer_progress::GraphInputProgress::from_envelope(&record)?;
                    anyhow::ensure!(
                        progress.identity == key,
                        "catch-up from {} replayed another source's change",
                        endpoint.component
                    );
                    let at = SourceCheckpoint::new(progress.sequence, progress.position.clone());
                    anyhow::ensure!(
                        is_after(policy.as_deref(), &at, &last)?,
                        "catch-up from {} is not in the source's order",
                        endpoint.component
                    );
                    last = at;
                    caught_up.push(record);
                }
                BootstrapSessionItem::State(intent) => {
                    retain_intent(state, saved, endpoint, intent).await?;
                }
                BootstrapSessionItem::Complete {
                    watermarks,
                    state: next,
                } => {
                    for watermark in watermarks.iter().filter(|watermark| {
                        watermark.source_id.as_ref() == Some(&endpoint.component)
                    }) {
                        let handover =
                            SourceCheckpoint::new(watermark.sequence, watermark.position.clone());
                        anyhow::ensure!(
                            !is_after(policy.as_deref(), &last, &handover)?,
                            "catch-up from {} replayed past its handover",
                            endpoint.component
                        );
                    }
                    replay.append(&mut caught_up);
                    let changed = next
                        .as_ref()
                        .is_some_and(|next| saved_state.as_ref() != Some(next));
                    if let Some(next) = next.filter(|_| changed) {
                        saved.insert(endpoint.clone(), Handover::Provider(Some(next)));
                    }
                    return Ok(changed);
                }
                _ => anyhow::bail!("a catch-up reply carried a snapshot"),
            }
        }
    }

    pub(super) fn collected(&self) -> anyhow::Result<Arc<Mutex<Collected>>> {
        lock(&self.prepared)
            .as_ref()
            .map(|prepared| prepared.collected.clone())
            .ok_or_else(|| anyhow::anyhow!("graph bootstrap was not prepared"))
    }
}

/// Whether `event` is after `handled`: by the source's ordering rule when
/// both have positions, otherwise by its numbering.
pub(super) fn is_after(
    policy: Option<&InputPositionPolicy>,
    event: &SourceCheckpoint,
    handled: &SourceCheckpoint,
) -> anyhow::Result<bool> {
    match (
        policy,
        event.source_position.as_deref(),
        handled.source_position.as_deref(),
    ) {
        (Some(policy), Some(event), Some(handled)) => policy.is_after(event, handled),
        _ => Ok(event.sequence > handled.sequence),
    }
}

pub(super) async fn retain_intent(
    state: &dyn BootstrapState,
    saved: &mut Handovers,
    endpoint: &OutputEndpoint,
    intent: BootstrapStateIntent,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        persistent(state),
        "a volatile reader cannot confirm a durable bootstrap intent"
    );
    saved.insert(
        endpoint.clone(),
        Handover::Provider(Some(intent.state().clone())),
    );
    state.write(encode_sessions(saved)?).await?;
    intent.acknowledge()
}

/// Request a session on `edge`, resuming from the state saved for its producer.
pub(super) async fn open_reader(
    ports: &BootstrapPorts,
    control: &ComponentControl,
    persistent: bool,
    saved: &Handovers,
    edge: BootstrapInputEdge,
    labels: Option<BootstrapLabels>,
) -> anyhow::Result<BootstrapSessionReader> {
    let reader = BootstrapSessionReader::new(ports.clone(), edge).with_labels(labels);
    let state = match saved.get(&reader.edge().producer) {
        Some(Handover::Provider(state)) => state.clone(),
        _ => None,
    };
    reader.request(control, persistent, state, None).await?;
    Ok(reader)
}

#[async_trait]
impl SubscriberBootstrapProvider for PipeBootstrapProvider {
    fn validate_subscriber_scope(
        &self,
        _: &str,
        graph: &str,
        component: &ComponentId,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            graph == self.graph_id.as_ref() && component == &self.component,
            "graph bootstrap belongs to a different component"
        );
        Ok(())
    }

    fn recovery_reader(&self) -> Option<SourceProgressReader> {
        self.progress.clone().map(SourceProgressReader::Local)
    }

    async fn prepare(&self) -> anyhow::Result<BootstrapPreparation> {
        anyhow::bail!("graph bootstrap requires the subscriber's bootstrap state")
    }

    async fn prepare_with_state(
        &self,
        state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapPreparation> {
        *lock(&self.prepared) = None;
        let persistent = persistent(state);
        let mut saved = saved_handovers(state).await?;
        if self.bootstrap_complete() && !persistent {
            // A subscriber with its own input progress completed its bootstrap
            // in that progress, which lives with its volatile view: a restart
            // keeps both, and when its connections kept everything sent
            // while it was stopped they hold what it has not read, so it
            // resumes. Any other
            // volatile view (a fresh read, or one whose connections skipped
            // changes while it was stopped) is rebuilt whole, including
            // removals that happened while it was stopped.
            if self.progress.is_none() || !self.ports.inputs_kept() {
                self.completed.store(false, Ordering::Release);
                return Ok(BootstrapPreparation::RefreshVolatile);
            }
            *lock(&self.prepared) = Some(Prepared {
                persistent,
                saved,
                replay: Vec::new(),
                collected: Arc::default(),
            });
            return Ok(BootstrapPreparation::Ready);
        }
        let mut replay = Vec::new();
        if self.bootstrap_complete() {
            let preparation = self
                .resume_producers(state, &mut saved, &mut replay)
                .await?;
            if preparation != BootstrapPreparation::Ready {
                return Ok(preparation);
            }
        }
        *lock(&self.prepared) = Some(Prepared {
            persistent,
            saved,
            replay,
            collected: Arc::default(),
        });
        Ok(BootstrapPreparation::Ready)
    }

    async fn prepare_gap_rebuild(
        &self,
        state: &dyn BootstrapState,
        binding: &InputBinding,
        requested: u64,
    ) -> anyhow::Result<Option<OutputCursor>> {
        let inputs = self.ports.inputs();
        let [edge] = inputs.as_slice() else {
            return Ok(None);
        };
        if edge.local
            || !persistent(state)
            || self.ports.outputs().is_empty()
            || edge.producer != binding.output
            || !self.bootstrap_complete()
        {
            return Ok(None);
        }
        let saved = saved_handovers(state).await?;
        let Some(Handover::Output { producer }) = saved.get(&binding.output) else {
            return Ok(None);
        };
        anyhow::ensure!(
            saved.len() == 1
                && producer.persistent()
                && producer.graph_id() == self.graph_id.as_ref()
                && producer.component_id() == &binding.output.component
                && producer.stream() == &binding.stream,
            "rebuild does not match the installed graph output"
        );
        let after = OutputCursor::try_new(producer.clone(), requested)?;
        *lock(&self.prepared) = Some(Prepared {
            persistent: true,
            saved,
            replay: Vec::new(),
            collected: Arc::default(),
        });
        Ok(Some(after))
    }

    async fn prepare_first_input_rebuild(
        &self,
        state: &dyn BootstrapState,
        binding: &InputBinding,
    ) -> anyhow::Result<bool> {
        let inputs = self.ports.inputs();
        let [edge] = inputs.as_slice() else {
            return Ok(false);
        };
        let Some(progress) = &self.progress else {
            return Ok(false);
        };
        // Completed, persistent, and never read: an installed view of no input.
        if edge.local
            || !persistent(state)
            || self.ports.outputs().is_empty()
            || edge.producer != binding.output
            || !self.bootstrap_complete()
            || !progress.snapshot().checkpoints.is_empty()
            || !saved_handovers(state).await?.is_empty()
        {
            return Ok(false);
        }
        *lock(&self.prepared) = Some(Prepared {
            persistent: true,
            saved: Handovers::new(),
            replay: Vec::new(),
            collected: Arc::default(),
        });
        Ok(true)
    }

    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        anyhow::bail!("graph bootstrap requires the subscriber's bootstrap state")
    }

    // INVARIANT: a reader was just opened
    #[allow(clippy::unreachable)]
    async fn open_snapshot(
        &self,
        state: Arc<dyn BootstrapState>,
    ) -> anyhow::Result<BootstrapSnapshot> {
        let (persistent, saved, collected) = {
            let prepared = lock(&self.prepared);
            let prepared = prepared
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("graph bootstrap was not prepared"))?;
            (
                prepared.persistent,
                prepared.saved.clone(),
                prepared.collected.clone(),
            )
        };
        *lock(&collected) = Collected::default();
        let edges = self.ports.inputs();
        anyhow::ensure!(
            !edges.is_empty(),
            "component {} has no bound bootstrap input",
            self.component
        );
        // Inputs are drained one after another, and each is requested only
        // when the previous one completes. Holding one producer's session
        // while waiting for another's would deadlock subscribers that share
        // producers serving one session at a time.
        let mut pending: std::collections::VecDeque<_> = edges.into_iter().collect();
        let first = pending
            .pop_front()
            .context("bootstrap inputs are not empty")?;
        let mut reader = open_reader(
            &self.ports,
            &self.control,
            persistent,
            &saved,
            first,
            self.labels.clone(),
        )
        .await?;
        let mut retained = saved;
        let first = loop {
            match reader.next().await? {
                BootstrapSessionItem::State(intent) => {
                    retain_intent(
                        state.as_ref(),
                        &mut retained,
                        &reader.edge().producer,
                        intent,
                    )
                    .await?;
                }
                item => break item,
            }
        };
        let readers: std::collections::VecDeque<_> = [(reader, Some(first))].into();
        let graph_id = self.graph_id.clone();
        let ports = self.ports.clone();
        let control = self.control.clone();
        let labels = self.labels.clone();
        let changes = futures::stream::try_unfold(
            (readers, pending, collected, retained),
            move |(mut readers, mut pending, collected, mut retained)| {
                let graph_id = graph_id.clone();
                let ports = ports.clone();
                let control = control.clone();
                let state = state.clone();
                let labels = labels.clone();
                async move {
                    loop {
                        if readers.is_empty() {
                            let Some(edge) = pending.pop_front() else {
                                lock(&collected).complete = true;
                                return Ok(None);
                            };
                            let reader = open_reader(
                                &ports,
                                &control,
                                persistent,
                                &retained,
                                edge,
                                labels.clone(),
                            )
                            .await?;
                            readers.push_back((reader, None));
                        }
                        let Some((reader, first)) = readers.front_mut() else {
                            unreachable!("a reader was just opened");
                        };
                        let item = match first.take() {
                            Some(item) => item,
                            None => reader.next().await?,
                        };
                        match item {
                            BootstrapSessionItem::State(intent) => {
                                retain_intent(
                                    state.as_ref(),
                                    &mut retained,
                                    &reader.edge().producer,
                                    intent,
                                )
                                .await?;
                            }
                            BootstrapSessionItem::Record(record) => {
                                if !reader.edge().local {
                                    let mut collected = lock(&collected);
                                    let stream = record.system().stream().clone();
                                    let producer = &reader.edge().producer;
                                    match collected.origins.get(&stream) {
                                        Some(origin) => anyhow::ensure!(
                                            origin.component == producer.component,
                                            "bootstrap stream {stream} is shared by two producers"
                                        ),
                                        None => {
                                            collected.origins.insert(stream, producer.clone());
                                        }
                                    }
                                }
                                return Ok(Some((record, (readers, pending, collected, retained))));
                            }
                            BootstrapSessionItem::Complete { watermarks, state } => {
                                let producer = reader.edge().producer.clone();
                                readers.pop_front();
                                let mut collected = lock(&collected);
                                collected.watermarks.extend(watermarks);
                                if persistent {
                                    collected.states.insert(producer, Handover::Provider(state));
                                }
                            }
                            BootstrapSessionItem::OutputComplete(cut) => {
                                let endpoint = reader.edge().producer.clone();
                                anyhow::ensure!(
                                    cut.producer().component_id() == &endpoint.component,
                                    "snapshot cut belongs to another producer"
                                );
                                readers.pop_front();
                                ports.note_cut(cut.clone());
                                let mut collected = lock(&collected);
                                collected
                                    .watermarks
                                    .push(BootstrapWatermark::from_output(&cut));
                                if persistent {
                                    anyhow::ensure!(
                                        cut.producer().persistent(),
                                        "persistent bootstrap from a volatile output"
                                    );
                                    anyhow::ensure!(
                                        cut.producer().graph_id() == graph_id.as_ref(),
                                        "persistent snapshot cut belongs to a different graph"
                                    );
                                    collected.states.insert(
                                        endpoint,
                                        Handover::Output {
                                            producer: cut.producer().clone(),
                                        },
                                    );
                                }
                            }
                            BootstrapSessionItem::Replay(_) => {
                                anyhow::bail!("unexpected retained envelope in snapshot")
                            }
                        }
                    }
                }
            },
        );
        Ok(BootstrapSnapshot {
            changes: Box::pin(changes),
            watermarks: Vec::new(),
        })
    }

    async fn complete_snapshot(&self) -> anyhow::Result<Vec<BootstrapWatermark>> {
        self.ports.check_windows()?;
        let collected = self.collected()?;
        let mut collected = lock(&collected);
        anyhow::ensure!(
            collected.complete,
            "graph bootstrap sessions did not complete"
        );
        self.completed.store(true, Ordering::Release);
        Ok(std::mem::take(&mut collected.watermarks))
    }

    fn completion_state(&self) -> anyhow::Result<Option<Bytes>> {
        let prepared = lock(&self.prepared);
        let Some(prepared) = prepared.as_ref() else {
            return Ok(None);
        };
        let collected = lock(&prepared.collected);
        if !prepared.persistent || collected.states.is_empty() {
            return Ok(None);
        }
        Ok(Some(encode_sessions(&collected.states)?))
    }

    fn take_input_replay(&self) -> anyhow::Result<Vec<ChangeEnvelope>> {
        let mut prepared = lock(&self.prepared);
        let prepared = prepared
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("graph bootstrap was not prepared"))?;
        Ok(std::mem::take(&mut prepared.replay))
    }

    fn input_origin(&self, stream: &StreamId) -> anyhow::Result<Option<OutputEndpoint>> {
        let collected = self.collected()?;
        let origin = lock(&collected).origins.get(stream).cloned();
        Ok(origin)
    }

    async fn stop(&self) -> anyhow::Result<()> {
        *lock(&self.prepared) = None;
        Ok(())
    }
}
