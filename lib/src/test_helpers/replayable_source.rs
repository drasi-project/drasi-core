// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A source with byte positions, an ordering rule, a re-read on resume and a
//! catch-up answer, for subscription tests.
//!
//! Each change is an `Item` node whose position is its big-endian `u64` index
//! in a shared [`ReplayLog`]. Its logical sequence equals its position, so a
//! re-read emits the same logical numbering; the transport sequence always
//! increases. Tests append to the log, ask the running source to re-read from
//! a position, or read the history after a position as a catch-up answer.
//!
//! With a port view ([`ReplayableSource::with_port_view`]) the source starts
//! like a CDC source: it waits until its view is ready, resumes after the
//! confirmed position and numbers its changes above the reserved floor.
//!
//! With a bootstrap relay ([`ReplayableSource::with_relay`]) it serves its
//! subscribers' sessions from a paired [`provider`], which snapshots the log
//! and, when enabled, answers catch-up requests from it. A rereading source
//! ([`ReplayableSource::rereading`]) re-reads its live stream whenever its
//! port view moves back, and answers a catch-up its provider cannot serve
//! from its own history. [`ReplayLog::discard_through`] drops history, so a
//! position before it is no longer available.

use std::sync::{Arc, Mutex};

use bytes::Bytes;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};

use crate::computation::v1::{
    BootstrapPreparation, BootstrapProviderComponent, BootstrapProviderFactory, BootstrapRelay,
    BootstrapRequest, BootstrapState, BootstrapWatermark, ComponentDescription,
    ComponentDescriptor, ComponentId, ComponentRecovery, ComputationBootstrapProvider,
    ComputationBootstrapSnapshot, EnvelopeSource, GraphChangeCodec, InputPositionComparator,
    InputPositionPolicy, OutputEnvelope, PipeRequirements, PortDescriptor, PortDirection, PortId,
    QuerySourceProgress, SourceCatchUp, SourceProgressKey, SourceProgressSnapshot, StreamId,
};
use drasi_contracts::exchange::{SourceEvent, SourceEventWrapper};

pub(crate) fn position(value: u64) -> Bytes {
    Bytes::copy_from_slice(&value.to_be_bytes())
}

pub(crate) fn position_value(bytes: &[u8]) -> anyhow::Result<u64> {
    Ok(u64::from_be_bytes(bytes.try_into()?))
}

struct Ordinal;

impl InputPositionComparator for Ordinal {
    fn is_after(&self, event: &[u8], handled: &[u8]) -> anyhow::Result<bool> {
        Ok(position_value(event)? > position_value(handled)?)
    }
}

#[derive(Default)]
struct LogState {
    /// Number of changes; change `n` (from 1) has position `n`.
    len: u64,
    /// The position after which the source reads next.
    cursor: u64,
    /// Re-read from this position at the next start.
    resume_after: Option<u64>,
    /// How many times the source has started.
    starts: u64,
    /// The port view each start resumed from.
    started_with: Vec<Arc<SourceProgressSnapshot>>,
    /// Positions at or before this are no longer retained.
    floor: u64,
    /// The positions the port view asked the running source to re-read after.
    rewinds: Vec<u64>,
    /// Catch-up requests answered.
    catch_ups: Vec<u64>,
    /// Holds catch-up answers until released, for crash tests.
    hold: Option<Arc<tokio::sync::Semaphore>>,
}

/// The source's history, shared with the test.
#[derive(Default)]
pub(crate) struct ReplayLog {
    state: Mutex<LogState>,
    changed: tokio::sync::Notify,
}

impl ReplayLog {
    fn state(&self) -> std::sync::MutexGuard<'_, LogState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Append `count` changes and return the last position.
    pub(crate) fn append(&self, count: u64) -> u64 {
        let last = {
            let mut state = self.state();
            state.len += count;
            state.len
        };
        self.changed.notify_waiters();
        last
    }

    /// Make the running source re-read every change after `after`.
    pub(crate) fn reread_after(&self, after: u64) {
        self.state().cursor = after;
        self.changed.notify_waiters();
    }

    /// Drop the history through `position`: catching up or re-reading from
    /// before it is no longer possible.
    pub(crate) fn discard_through(&self, position: u64) {
        let mut state = self.state();
        state.floor = state.floor.max(position);
    }

    /// Whether the changes after `after` are still retained.
    pub(crate) fn retains_after(&self, after: u64) -> bool {
        after >= self.state().floor
    }

    /// How many times the port view asked the running source to re-read.
    pub(crate) fn rereads(&self) -> u64 {
        self.state().rewinds.len() as u64
    }

    /// The positions the port view asked the running source to re-read after.
    pub(crate) fn rewinds(&self) -> Vec<u64> {
        self.state().rewinds.clone()
    }

    /// The positions catch-up requests were answered after.
    pub(crate) fn catch_ups(&self) -> Vec<u64> {
        self.state().catch_ups.clone()
    }

    /// Hold catch-up answers until the returned semaphore gets a permit.
    pub(crate) fn hold_catch_ups(&self) -> Arc<tokio::sync::Semaphore> {
        let hold = Arc::new(tokio::sync::Semaphore::new(0));
        self.state().hold = Some(hold.clone());
        hold
    }

    /// Stop holding catch-up answers and release any that are waiting.
    pub(crate) fn release_catch_ups(&self) {
        if let Some(hold) = self.state().hold.take() {
            hold.add_permits(tokio::sync::Semaphore::MAX_PERMITS >> 1);
        }
    }

    /// The position after which the source reads next.
    pub(crate) fn cursor(&self) -> u64 {
        self.state().cursor
    }

    /// The number of changes so far.
    pub(crate) fn len(&self) -> u64 {
        self.state().len
    }

    /// Re-read from `after` if the source has read past it, or from the
    /// oldest change it still retains.
    fn rewind_to(&self, after: u64) {
        {
            let mut state = self.state();
            if after >= state.cursor {
                return;
            }
            state.rewinds.push(after);
            state.cursor = after.max(state.floor);
        }
        self.changed.notify_waiters();
    }

    /// Re-read every change after `after` when the source next starts.
    pub(crate) fn reread_on_start(&self, after: u64) {
        self.state().resume_after = Some(after);
    }

    /// How many times the source has started, so tests can tell that it was
    /// not restarted.
    pub(crate) fn starts(&self) -> u64 {
        self.state().starts
    }

    /// The port view each start resumed from.
    pub(crate) fn started_with(&self) -> Vec<Arc<SourceProgressSnapshot>> {
        self.state().started_with.clone()
    }

    /// The positions a catch-up request after `after` is answered with.
    pub(crate) fn catch_up_after(&self, after: u64) -> Vec<u64> {
        (after + 1..=self.state().len).collect()
    }

    async fn next(&self) -> u64 {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.state();
                if state.cursor < state.len {
                    state.cursor += 1;
                    return state.cursor;
                }
            }
            changed.await;
        }
    }
}

pub(crate) struct ReplayableSource {
    descriptor: ComponentDescriptor,
    source_id: ComponentId,
    stream: StreamId,
    log: Arc<ReplayLog>,
    policy: Arc<InputPositionPolicy>,
    /// Gives its ordering rule to its subscribers.
    ruled: bool,
    transport: u64,
    port: Option<Arc<QuerySourceProgress>>,
    relay: Option<Arc<BootstrapRelay>>,
    description: ComponentDescription,
    /// The port view's re-read requests, as last seen.
    rereads_seen: u64,
    view: Option<tokio::sync::watch::Receiver<Arc<SourceProgressSnapshot>>>,
    admission: Option<drasi_core::interface::StorageDurability>,
}

/// The coordination protocol of the fixture source and its paired provider.
pub(crate) fn protocol() -> drasi_contracts::BootstrapProtocol {
    drasi_contracts::BootstrapProtocol::new("drasi.protocol.test.replayable", 1)
}

impl ReplayableSource {
    pub(crate) fn new(id: ComponentId, stream: StreamId, log: Arc<ReplayLog>) -> Self {
        let policy = Arc::new(
            InputPositionPolicy::new(SourceProgressKey::Source(id.clone()), Arc::new(Ordinal))
                .expect("fixture ordering rule"),
        );
        Self {
            descriptor: ComponentDescriptor::try_new(
                id.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("out").expect("fixture port"),
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("fixture descriptor"),
            source_id: id,
            stream,
            log,
            policy,
            ruled: true,
            transport: 0,
            port: None,
            relay: None,
            description: ComponentDescription::undeclared(),
            rereads_seen: 0,
            view: None,
            admission: None,
        }
    }

    /// Declare that the log keeps what the source admitted with
    /// `durability`, for recovery assertions.
    pub(crate) fn admitted(mut self, durability: drasi_core::interface::StorageDurability) -> Self {
        self.admission = Some(durability);
        self
    }

    /// Serve subscribers' bootstrap sessions from the paired provider on the
    /// `bootstrap` input, through the `snapshot` output. `catch_up` says
    /// whether that provider answers catch-up requests.
    pub(crate) fn with_relay(mut self, catch_up: bool) -> Self {
        let schema = GraphChangeCodec::schema().descriptor().clone();
        let mut ports = self.descriptor.ports().to_vec();
        ports.push(PortDescriptor::bootstrap(
            PortId::try_new(drasi_contracts::BOOTSTRAP_INPUT_PORT).expect("fixture port"),
            PortDirection::Input,
            schema.clone(),
            PipeRequirements::default(),
        ));
        ports.push(PortDescriptor::bootstrap(
            PortId::try_new(drasi_contracts::BOOTSTRAP_OUTPUT_PORT).expect("fixture port"),
            PortDirection::Output,
            schema,
            PipeRequirements::default(),
        ));
        self.descriptor = ComponentDescriptor::try_new(self.source_id.clone(), ports)
            .expect("fixture descriptor");
        self.description = self
            .description
            .with_port(
                PortId::try_new(drasi_contracts::BOOTSTRAP_INPUT_PORT).expect("fixture port"),
                drasi_contracts::PortDescription::BootstrapInput(
                    drasi_contracts::BootstrapInputDescription::SOURCE_RELAY,
                ),
            )
            .with_port(
                PortId::try_new(drasi_contracts::BOOTSTRAP_OUTPUT_PORT).expect("fixture port"),
                drasi_contracts::PortDescription::BootstrapOutput(
                    drasi_contracts::BootstrapOutputDescription::RELAYED,
                ),
            )
            .with_coordination(drasi_contracts::BootstrapCoordination {
                protocol: protocol(),
                required: false,
                catch_up,
            });
        self.relay = Some(BootstrapRelay::new(Arc::new(|_| Ok(Vec::new()))));
        self
    }

    /// Re-read the live stream whenever the port view moves back, and answer
    /// a catch-up the provider cannot serve from the log's retained history.
    pub(crate) fn rereading(mut self) -> Self {
        self.description = self.description.with_rereads();
        if let Some(relay) = &self.relay {
            let log = self.log.clone();
            relay.bind_reread(Arc::new(move |after| {
                let log = log.clone();
                Box::pin(async move {
                    let after = after
                        .position
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("catch-up without a position"))?;
                    Ok(log.retains_after(position_value(after)?))
                })
            }));
        }
        self
    }

    /// Re-read from the view's confirmed position when the view asks.
    fn follow_view(&mut self) -> anyhow::Result<()> {
        let Some(view) = &mut self.view else {
            return Ok(());
        };
        let snapshot = view.borrow_and_update().clone();
        if snapshot.reread_generation <= self.rereads_seen {
            return Ok(());
        }
        self.rereads_seen = snapshot.reread_generation;
        if let Some(confirmed) = snapshot
            .checkpoints
            .get(&SourceProgressKey::Source(self.source_id.clone()))
            .and_then(|checkpoint| checkpoint.source_position.as_deref())
        {
            self.log.rewind_to(position_value(confirmed)?);
        }
        Ok(())
    }

    /// Bind the source's own port view.
    pub(crate) fn with_port_view(mut self, view: Arc<QuerySourceProgress>) -> Self {
        self.port = Some(view);
        self
    }

    pub(crate) fn policy(&self) -> Arc<InputPositionPolicy> {
        self.policy.clone()
    }

    /// Declare no ordering rule: subscribers order its changes by its own
    /// numbering, the logical sequence it gives each change.
    pub(crate) fn without_rule(mut self) -> Self {
        self.ruled = false;
        self
    }
}

/// The source change at `position`, as the fixture emits it.
pub(crate) fn change(source: &ComponentId, position: u64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(source.as_str(), &position.to_string()),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: position,
            },
            properties: ElementPropertyMap::from(serde_json::json!({ "position": position })),
        },
    }
}

#[async_trait::async_trait]
impl crate::computation::v1::ComputationComponent for ReplayableSource {
    fn description(&self) -> crate::computation::v1::ComponentDescription {
        self.description.clone()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        let contract = self
            .admission
            .map_or_else(ComponentRecovery::default, ComponentRecovery::admitted);
        if self.ruled {
            contract.with_consumer_positions(self.policy.clone())
        } else {
            contract
        }
    }
    fn bind_bootstrap(&mut self, ports: crate::computation::v1::BootstrapPorts) {
        if let Some(relay) = &self.relay {
            relay.end_activation();
            relay.bind(ports);
        }
    }
    fn control_handler(&self) -> Option<Arc<dyn crate::computation::v1::ControlHandler>> {
        self.relay
            .clone()
            .map(|relay| relay as Arc<dyn crate::computation::v1::ControlHandler>)
    }
    async fn start(
        &mut self,
        _context: &crate::computation::v1::StartContext,
    ) -> anyhow::Result<()> {
        if let Some(relay) = &self.relay {
            relay.begin_activation();
        }
        let view = match &self.port {
            Some(port) => Some(port.wait_ready().await?),
            None => None,
        };
        if self.description.rereads {
            self.view = self.port.as_ref().map(|port| port.subscribe());
            self.rereads_seen = view.as_ref().map_or(0, |view| view.reread_generation);
        }
        let mut state = self.log.state();
        state.starts += 1;
        if let Some(view) = view {
            if let Some(confirmed) = view
                .checkpoints
                .get(&SourceProgressKey::Source(self.source_id.clone()))
                .and_then(|checkpoint| checkpoint.source_position.as_deref())
            {
                state.cursor = position_value(confirmed)?;
            }
            self.transport = self.transport.max(
                view.transport_sequences
                    .get(&self.stream)
                    .copied()
                    .unwrap_or(0),
            );
            state.started_with.push(view);
        }
        if let Some(after) = state.resume_after.take() {
            state.cursor = after;
        }
        Ok(())
    }
    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    crate::passive_component_lifecycle!(@hook stop, StopContext);
    crate::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait::async_trait]
impl EnvelopeSource for ReplayableSource {
    fn recovery_progress(&self) -> Option<Arc<QuerySourceProgress>> {
        self.port.clone()
    }
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        let at = loop {
            self.follow_view()?;
            let Some(view) = &mut self.view else {
                break self.log.next().await;
            };
            tokio::select! {
                biased;
                changed = view.changed() => changed?,
                at = self.log.next() => break at,
            }
        };
        self.transport += 1;
        let event = SourceEventWrapper::new(
            self.source_id.clone(),
            SourceEvent::Change(change(&self.source_id, at)),
            chrono::Utc::now(),
            at,
        )
        .with_source_position(position(at));
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_source_event(
                Arc::new(event),
                &self.source_id,
                self.stream.clone(),
                self.transport,
                None,
            )?,
        }))
    }
}

/// The source change at `position` as a graph envelope with its position,
/// numbered by its position.
fn envelope(
    source: &ComponentId,
    stream: &StreamId,
    at: u64,
) -> anyhow::Result<crate::computation::v1::ChangeEnvelope> {
    let event = SourceEventWrapper::new(
        source.clone(),
        SourceEvent::Change(change(source, at)),
        chrono::Utc::now(),
        at,
    )
    .with_source_position(position(at));
    Ok(GraphChangeCodec::encode_source_event(
        Arc::new(event),
        source,
        stream.clone(),
        at,
        None,
    )?)
}

/// The fixture's paired provider for one session: a snapshot of every
/// change in the log, or the changes after a catch-up position.
struct LogProvider {
    log: Arc<ReplayLog>,
    source: ComponentId,
    stream: StreamId,
    catch_up: bool,
    after: Option<SourceCatchUp>,
}

impl LogProvider {
    fn after(&self) -> anyhow::Result<Option<u64>> {
        self.after
            .as_ref()
            .and_then(|after| after.position.as_deref())
            .map(position_value)
            .transpose()
    }

    fn read(&self, after: u64) -> ComputationBootstrapSnapshot {
        let head = self.log.len();
        let changes: Vec<_> = (after + 1..=head)
            .map(|at| envelope(&self.source, &self.stream, at))
            .collect();
        ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(changes)),
            watermarks: vec![BootstrapWatermark {
                stream: self.stream.clone(),
                source_id: Some(self.source.clone()),
                sequence: head,
                position: Some(position(head)),
                producer: None,
            }],
        }
    }
}

#[async_trait::async_trait]
impl ComputationBootstrapProvider for LogProvider {
    fn catches_up(&self) -> bool {
        self.catch_up
    }

    async fn prepare_with_state(
        &self,
        _state: &dyn BootstrapState,
    ) -> anyhow::Result<BootstrapPreparation> {
        Ok(match self.after()? {
            Some(after) if !self.log.retains_after(after) => BootstrapPreparation::ResetRequired,
            _ => BootstrapPreparation::Ready,
        })
    }

    async fn snapshot(&self) -> anyhow::Result<ComputationBootstrapSnapshot> {
        Ok(self.read(0))
    }

    async fn open_catch_up(
        &self,
        after: &SourceCatchUp,
        _state: Arc<dyn BootstrapState>,
    ) -> anyhow::Result<ComputationBootstrapSnapshot> {
        let after = position_value(
            after
                .position
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("catch-up without a position"))?,
        )?;
        let hold = {
            let mut state = self.log.state();
            state.catch_ups.push(after);
            state.hold.clone()
        };
        if let Some(hold) = hold {
            hold.acquire().await?.forget();
        }
        Ok(self.read(after))
    }
}

/// The fixture source's paired provider node. Each session gets its own
/// provider; `requests` records them.
pub(crate) fn provider(
    id: ComponentId,
    source: ComponentId,
    stream: StreamId,
    log: Arc<ReplayLog>,
    catch_up: bool,
    requests: Arc<Mutex<Vec<BootstrapRequest>>>,
) -> BootstrapProviderComponent {
    provider_paired(
        id,
        source,
        stream,
        log,
        catch_up,
        requests,
        Some(protocol()),
    )
}

/// The fixture's provider, paired through `pairing` (`None`: unpaired, so it
/// serves snapshots but no catch-up session reaches it as the source's
/// paired provider).
pub(crate) fn provider_paired(
    id: ComponentId,
    source: ComponentId,
    stream: StreamId,
    log: Arc<ReplayLog>,
    catch_up: bool,
    requests: Arc<Mutex<Vec<BootstrapRequest>>>,
    pairing: Option<drasi_contracts::BootstrapProtocol>,
) -> BootstrapProviderComponent {
    let factory: BootstrapProviderFactory = Arc::new(move |request: &BootstrapRequest| {
        requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        Ok(Arc::new(LogProvider {
            log: log.clone(),
            source: source.clone(),
            stream: stream.clone(),
            catch_up,
            after: request.catch_up_after.as_deref().cloned(),
        }) as Arc<dyn ComputationBootstrapProvider>)
    });
    let component = BootstrapProviderComponent::new(id, factory).expect("fixture provider");
    let description = BootstrapProviderComponent::declared_description(
        crate::computation::v1::ComputationComponent::descriptor(&component),
        drasi_contracts::BootstrapOutputDescription {
            completion: drasi_contracts::BootstrapCompletionKind::Durable,
            pairing,
            namespace: drasi_contracts::ElementNamespace::ServedSource,
            identity: None,
        },
    );
    component.with_description(description)
}
