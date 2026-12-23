// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Catch-up requests: a returning persistent subscriber gets the changes it
//! missed from its producer's history, through its paired provider, or from
//! the producer re-reading its live stream, and nothing its siblings receive
//! changes.

use super::*;
use crate::graph::{
    BootstrapPorts, BootstrapRequest, BootstrapState, ChangeEnvelope, ComponentControl,
    ComponentFactory, ComponentSpecification, ConfigurationSchema, ConstructedComponent,
    ConstructionContext, ContinuousModel, DesiredMutation, FactoryDescriptor,
    ImplementationIdentity, PipeBootstrapProvider, PipeProvider, QueryRecoveryPolicy, StartContext,
    SubscriberBootstrapProvider, TopologyBindings,
};
use crate::test_fixtures::replayable_source::{self, ReplayLog, ReplayableSource};
use futures::StreamExt;
use std::collections::BTreeSet;

const DURABLE: u128 = 0x5501;
const SIBLING: u128 = 0x5502;
const PROVIDER: u128 = 0x5503;
const RELAY: u128 = 0x5504;
const SECOND_DURABLE: u128 = 0x5505;
const QUIET: u128 = 0x5506;
const QUIET_PROVIDER: u128 = 0x5507;
const RELAYED: u128 = 0x5508;

fn positions_of(received: &Received) -> Vec<u64> {
    received.0.lock().expect("received").clone()
}

fn range(range: std::ops::RangeInclusive<u64>) -> Vec<u64> {
    range.collect()
}

async fn start(control: &GraphControl, components: &[u128]) {
    let revision = control.desired_snapshot().revision;
    control
        .start_components(
            revision,
            GraphSelection::Exact(components.iter().copied().map(id).collect()),
        )
        .await
        .expect("start");
}

fn failure_of(control: &GraphControl, component: u128) -> Option<String> {
    control.observed().components[&id(component)]
        .failure
        .as_ref()
        .map(|failure| format!("{:?}", failure.cause))
}

async fn running(control: &GraphControl) {
    let all = || {
        control
            .observed()
            .components
            .values()
            .all(|node| node.lifecycle == crate::graph::ComponentLifecycle::Running)
    };
    if tokio::time::timeout(Duration::from_secs(10), async {
        while !all() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .is_err()
    {
        let observed = control.observed();
        let states: Vec<_> = observed
            .components
            .iter()
            .map(|(component, node)| {
                format!("{component}: {:?} {:?}", node.lifecycle, node.failure)
            })
            .collect();
        panic!("timed out waiting for every component running: {states:#?}");
    }
}

/// What a persistent subscriber keeps in its store across restarts and
/// crashes: its rows, the changes it applied and its saved position, each
/// per input entry (a source's direct edge or a path through a relay), and
/// its bootstrap state.
#[derive(Default)]
struct Saved(std::sync::Mutex<SavedState>);

#[derive(Default, Clone)]
struct SavedState {
    recovery_gate: Option<Arc<tokio::sync::Semaphore>>,
    rows: BTreeSet<(SourceProgressKey, u64)>,
    applied: Vec<(SourceProgressKey, u64)>,
    checkpoints: BTreeMap<SourceProgressKey, u64>,
    complete: bool,
    bootstrap: Option<Bytes>,
    resets: u64,
    replayed: u64,
}

impl Saved {
    fn get(&self) -> SavedState {
        self.0.lock().expect("saved").clone()
    }

    fn rows(&self, source: u128) -> Vec<u64> {
        self.rows_on(&SourceProgressKey::Source(id(source)))
    }

    fn applied(&self, source: u128) -> Vec<u64> {
        self.applied_on(&SourceProgressKey::Source(id(source)))
    }

    fn checkpoint(&self, source: u128) -> Option<u64> {
        self.checkpoint_on(&SourceProgressKey::Source(id(source)))
    }

    fn rows_on(&self, key: &SourceProgressKey) -> Vec<u64> {
        self.get()
            .rows
            .into_iter()
            .filter(|(entry, _)| entry == key)
            .map(|(_, at)| at)
            .collect()
    }

    fn applied_on(&self, key: &SourceProgressKey) -> Vec<u64> {
        self.get()
            .applied
            .into_iter()
            .filter(|(entry, _)| entry == key)
            .map(|(_, at)| at)
            .collect()
    }

    fn checkpoint_on(&self, key: &SourceProgressKey) -> Option<u64> {
        self.get().checkpoints.get(key).copied()
    }
}

struct Stored(Arc<Saved>);

#[async_trait::async_trait]
impl BootstrapState for Stored {
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }
    async fn read(&self) -> anyhow::Result<Option<Bytes>> {
        Ok(self.0.get().bootstrap)
    }
    async fn write(&self, state: Bytes) -> anyhow::Result<()> {
        self.0 .0.lock().expect("saved").bootstrap = Some(state);
        Ok(())
    }
}

/// A persistent subscriber that recovers like a query: it bootstraps through
/// its bootstrap edges once, then on every start resumes from its saved
/// positions, applying catch-up replay before live changes. It keys each
/// change as the graph's input progress does (a source's direct edge, or a
/// path through a relay) and drops every change at or before its saved
/// position for that entry.
struct Durable {
    descriptor: ComponentDescriptor,
    saved: Arc<Saved>,
    progress: Arc<QuerySourceProgress>,
    policy: QueryRecoveryPolicy,
    ports: Option<BootstrapPorts>,
    control: Option<ComponentControl>,
    /// Declares that it saves its rows and progress in one transaction, for
    /// recovery assertions.
    atomic: bool,
    /// Edits its declared description.
    declare: fn(&mut crate::graph::ComponentDescription),
    persistent: bool,
}

fn durable_descriptor(component: u128) -> ComponentDescriptor {
    let schema = GraphChangeCodec::schema().descriptor().clone();
    ComponentDescriptor::try_new(
        id(component),
        vec![
            PortDescriptor::new(
                port("in"),
                PortDirection::Input,
                schema.clone(),
                PipeRequirements::default(),
            ),
            PortDescriptor::bootstrap(
                port("bootstrap"),
                PortDirection::Input,
                schema,
                PipeRequirements::default(),
            ),
        ],
    )
    .expect("durable descriptor")
}

/// A persistent subscriber's description: its bootstrap input accepts a
/// durable handover.
fn durable_description() -> crate::graph::ComponentDescription {
    crate::graph::ComponentDescription::undeclared().with_port(
        port("bootstrap"),
        drasi_contracts::PortDescription::BootstrapInput(
            drasi_contracts::BootstrapInputDescription::DURABLE,
        ),
    )
}

/// A persistent subscriber's claims: it provides `persistence`.
fn persistent_claims() -> crate::graph::InstanceClaims {
    crate::graph::InstanceClaims::new().providing(crate::graph::Claim::component(
        crate::graph::Capability::Persistence,
    ))
}

impl Durable {
    fn new(component: u128, saved: &Arc<Saved>, policy: QueryRecoveryPolicy) -> Self {
        Self {
            descriptor: durable_descriptor(component),
            saved: saved.clone(),
            progress: subscriber(component),
            policy,
            ports: None,
            control: None,
            atomic: false,
            declare: |_| {},
            persistent: true,
        }
    }

    /// A subscriber that commits its progress but does not provide
    /// `persistence`: its progress does not survive a restart.
    fn volatile(mut self) -> Self {
        self.persistent = false;
        self
    }

    fn declaring(mut self, declare: fn(&mut crate::graph::ComponentDescription)) -> Self {
        self.declare = declare;
        self
    }

    fn atomic(mut self) -> Self {
        self.atomic = true;
        self
    }

    fn publish(&self, ready: bool) {
        let kept = self.saved.get();
        self.progress.publish(SourceProgressSnapshot {
            ready,
            admitting: ready,
            recovered: ready,
            persistent: true,
            bootstrap_complete: kept.complete,
            checkpoints: kept
                .checkpoints
                .iter()
                .map(|(key, at)| (key.clone(), SourceCheckpoint::new(*at, Some(position(*at)))))
                .collect(),
            ..SourceProgressSnapshot::default()
        });
    }

    /// The input entry and source position of one change.
    fn entry(&self, envelope: &ChangeEnvelope) -> anyhow::Result<(SourceProgressKey, u64)> {
        let progress = crate::graph::recovery::producer_progress::GraphInputProgress::for_query(
            envelope,
            Some(&self.progress),
        )?;
        let at = progress
            .position
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("a change without its position"))?;
        Ok((progress.identity, position_value(at)?))
    }

    /// Apply one change and save it, unless it is at or before the saved
    /// position for its source.
    fn apply(&self, envelope: &ChangeEnvelope, replayed: bool) -> anyhow::Result<()> {
        let (key, at) = self.entry(envelope)?;
        {
            let mut kept = self.saved.0.lock().expect("saved");
            if kept.checkpoints.get(&key).is_some_and(|saved| at <= *saved) {
                return Ok(());
            }
            kept.rows.insert((key.clone(), at));
            kept.applied.push((key.clone(), at));
            kept.checkpoints.insert(key, at);
            kept.replayed += u64::from(replayed);
        }
        self.publish(true);
        Ok(())
    }

    async fn recover(&self, provider: &PipeBootstrapProvider) -> anyhow::Result<()> {
        let state = Arc::new(Stored(self.saved.clone()));
        if provider.prepare_with_state(state.as_ref()).await?
            != crate::graph::BootstrapPreparation::Ready
        {
            if self.policy != QueryRecoveryPolicy::AutoReset {
                return Err(anyhow::Error::new(
                    drasi_contracts::QueryRecoveryError::SourceResetRequired,
                ));
            }
            {
                let mut kept = self.saved.0.lock().expect("saved");
                let resets = kept.resets + 1;
                *kept = SavedState {
                    resets,
                    ..SavedState::default()
                };
            }
            self.publish(false);
            anyhow::ensure!(
                provider.prepare_with_state(state.as_ref()).await?
                    == crate::graph::BootstrapPreparation::Ready,
                "still requires a reset"
            );
        }
        if self.saved.get().complete {
            for record in provider.take_input_replay()? {
                self.apply(&record, true)?;
            }
            return Ok(());
        }
        let mut snapshot = provider.open_snapshot(state.clone()).await?;
        let mut rows = Vec::new();
        while let Some(record) = snapshot.changes.next().await {
            for change in GraphChangeCodec::decode_changes(&record?)? {
                let drasi_core::models::SourceChange::Insert {
                    element: drasi_core::models::Element::Node { metadata, .. },
                } = change
                else {
                    anyhow::bail!("the fixture snapshots inserted items only");
                };
                rows.push((
                    SourceProgressKey::Source(ComponentId::try_new(
                        metadata.reference.namespace.as_ref(),
                    )?),
                    metadata.reference.element_id.parse()?,
                ));
            }
        }
        let mut watermarks = std::mem::take(&mut snapshot.watermarks);
        drop(snapshot);
        watermarks.extend(provider.complete_snapshot().await?);
        let completion = provider.completion_state()?;
        let mut kept = self.saved.0.lock().expect("saved");
        kept.rows.extend(rows);
        for watermark in watermarks {
            let (Some(source), Some(at)) = (watermark.source_id, watermark.position) else {
                continue;
            };
            let at = position_value(&at)?;
            let key = SourceProgressKey::Source(source);
            for path in self.progress.relayed_keys(&key) {
                kept.checkpoints.insert(path, at);
            }
            kept.checkpoints.insert(key, at);
        }
        kept.complete = true;
        if completion.is_some() {
            kept.bootstrap = completion;
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::graph::Component for Durable {
    fn description(&self) -> crate::graph::ComponentDescription {
        let mut description = durable_description();
        (self.declare)(&mut description);
        description
    }
    fn claims(&self) -> crate::graph::InstanceClaims {
        if self.persistent {
            persistent_claims()
        } else {
            crate::graph::InstanceClaims::new()
        }
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        let mut contract = ComponentRecovery::default();
        if self.atomic {
            contract.processing = crate::graph::recovery::ProcessingRecovery::Atomic(
                StorageDurability::LOCAL_PROCESS_RESTART,
            );
        }
        contract.with_committed_progress(self.progress.clone())
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.control = Some(control);
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        self.ports = Some(ports);
    }
    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        self.publish(false);
        if let Some(gate) = self.saved.get().recovery_gate {
            gate.acquire().await?.forget();
        }
        let provider = PipeBootstrapProvider::new(
            GRAPH,
            self.ports.clone().expect("bootstrap ports"),
            self.control.clone().expect("control"),
            Some(self.progress.clone()),
        )?;
        let recovered = self.recover(&provider).await;
        provider.stop().await?;
        recovered?;
        self.publish(true);
        Ok(())
    }
    async fn stop(&mut self, _context: &crate::graph::StopContext) -> anyhow::Result<()> {
        self.publish(false);
        Ok(())
    }
    crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
    crate::passive_component_lifecycle!(@hook pause, PauseContext);
    crate::passive_component_lifecycle!(@hook resume, ResumeContext);
    crate::passive_component_lifecycle!(@hook dispose, DisposeContext);
}

#[async_trait::async_trait]
impl Reaction for Durable {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            input.envelope.system().control().is_none(),
            "the start marker reached the subscriber"
        );
        self.apply(&input.envelope, false)
    }
}

/// Builds a [`Durable`] over shared saved state, so a replacement instance
/// recovers from what the replaced one saved.
struct DurableFactory {
    descriptor: FactoryDescriptor,
    saved: Arc<Saved>,
    policy: QueryRecoveryPolicy,
    /// Holds the next creation until a permit is added.
    gate: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
}

impl DurableFactory {
    fn new(saved: &Arc<Saved>, policy: QueryRecoveryPolicy) -> Arc<Self> {
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(
                    "test.reaction/catch-up-durable",
                    "1",
                )
                .expect("implementation"),
                role: crate::graph::ComponentRole::Reaction,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: BTreeMap::new(),
            },
            saved: saved.clone(),
            policy,
            gate: std::sync::Mutex::new(None),
        })
    }

    fn specification(&self, component: u128) -> ComponentSpecification {
        ComponentSpecification {
            descriptor: durable_descriptor(component),
            role: crate::graph::ComponentRole::Reaction,
            completion: Some(ReactionCompletion::Handled),
            implementation: self.descriptor.implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::new(),
            dependencies: BTreeMap::new(),
        }
    }
}

#[async_trait::async_trait]
impl ComponentFactory for DurableFactory {
    fn declare(
        &self,
        context: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<crate::graph::InstanceDeclaration> {
        Ok(
            crate::graph::InstanceDeclaration::new(durable_description())
                .with_claims(persistent_claims())
                .with_fingerprints(drasi_contracts::Fingerprints::runtime_only(
                    1,
                    &serde_json::to_value(context.configuration)?,
                )),
        )
    }

    fn kind_capabilities(&self) -> crate::graph::KindCapabilities {
        crate::graph::KindCapabilities::new().with_provides(crate::graph::Claim::component(
            crate::graph::Capability::Persistence,
        ))
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, crate::graph::ComponentCreationError> {
        let gate = self.gate.lock().expect("gate").take();
        if let Some(gate) = gate {
            gate.acquire()
                .await
                .map_err(|error| {
                    crate::graph::ComponentCreationError::terminal(anyhow::anyhow!("{error}"))
                })?
                .forget();
        }
        let component = context.specification.descriptor.id().as_uuid().as_u128();
        Ok(ConstructedComponent::reaction(Box::new(Durable::new(
            component,
            &self.saved,
            self.policy,
        ))))
    }
}

/// A stateless relay that keeps the source's positions on what it derives.
/// A gated relay takes a permit for each change, so its path runs at the
/// test's pace.
struct Relay {
    descriptor: ComponentDescriptor,
    sequence: u64,
    gate: Option<Arc<tokio::sync::Semaphore>>,
    /// The changes it derives from each input.
    fanout: u64,
}

impl Relay {
    fn gated(gate: &Arc<tokio::sync::Semaphore>) -> Self {
        Self {
            gate: Some(gate.clone()),
            ..Self::new()
        }
    }

    fn new() -> Self {
        let schema = GraphChangeCodec::schema().descriptor().clone();
        Self {
            descriptor: ComponentDescriptor::try_new(
                id(RELAY),
                vec![
                    PortDescriptor::new(
                        port("in"),
                        PortDirection::Input,
                        schema.clone(),
                        PipeRequirements::default(),
                    ),
                    PortDescriptor::new(
                        port("out"),
                        PortDirection::Output,
                        schema,
                        PipeRequirements::default(),
                    ),
                ],
            )
            .expect("relay descriptor"),
            sequence: 0,
            gate: None,
            fanout: 1,
        }
    }

    /// Derive `fanout` changes from each input.
    fn fanning_out(fanout: u64) -> Self {
        Self {
            fanout,
            ..Self::new()
        }
    }
}

#[async_trait::async_trait]
impl crate::graph::Component for Relay {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::stateless()
    }
    crate::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl ContinuousModel for Relay {
    async fn transform(
        &mut self,
        input: InputEnvelope,
    ) -> anyhow::Result<Vec<crate::graph::OutputEnvelope>> {
        if let Some(gate) = &self.gate {
            gate.acquire().await?.forget();
        }
        let changes = GraphChangeCodec::decode_changes(&input.envelope)?;
        (0..self.fanout)
            .map(|_| {
                self.sequence += 1;
                Ok(crate::graph::OutputEnvelope {
                    execution_context: Default::default(),
                    port: port("out"),
                    envelope: GraphChangeCodec::derive_changes(
                        &input.envelope,
                        &changes,
                        stream("relay/out"),
                        self.sequence,
                    )?,
                })
            })
            .collect()
    }
}

/// How the source answers a returning subscriber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Its paired provider replays the missed changes from history.
    History,
    /// It re-reads its live stream.
    Reread,
}

/// One relaying source and its paired provider.
struct SourceSetup {
    source: u128,
    provider: u128,
    log: Arc<ReplayLog>,
    view: Arc<QuerySourceProgress>,
    requests: Arc<std::sync::Mutex<Vec<BootstrapRequest>>>,
    /// The log keeps what the source admitted, for recovery assertions.
    admitted: bool,
    /// The source gives its ordering rule to its subscribers.
    ruled: bool,
}

impl SourceSetup {
    fn new(source: u128, provider: u128, store: Option<&Arc<Kept>>) -> Self {
        Self::with_log(source, provider, Arc::new(ReplayLog::default()), store)
    }

    fn with_log(
        source: u128,
        provider: u128,
        log: Arc<ReplayLog>,
        store: Option<&Arc<Kept>>,
    ) -> Self {
        Self {
            source,
            provider,
            log,
            view: Arc::new(
                QuerySourceProgress::port_view(
                    GRAPH,
                    id(source),
                    store.map(|store| store.clone() as Arc<dyn StateStore>),
                )
                .expect("view"),
            ),
            requests: Arc::default(),
            admitted: false,
            ruled: true,
        }
    }

    fn admitted(mut self) -> Self {
        self.admitted = true;
        self
    }

    /// Declare no ordering rule, so subscribers order the source's changes
    /// by its numbering.
    fn ruled(mut self, ruled: bool) -> Self {
        self.ruled = ruled;
        self
    }

    fn stream(&self) -> StreamId {
        stream(&format!("source-{:x}/out", self.source))
    }

    fn add(
        &self,
        builder: crate::graph::GraphBuilder,
        answer: Answer,
    ) -> crate::graph::GraphBuilder {
        let mut source = ReplayableSource::new(id(self.source), self.stream(), self.log.clone())
            .with_port_view(self.view.clone())
            .with_relay(answer == Answer::History);
        if answer == Answer::Reread {
            source = source.rereading();
        }
        if self.admitted {
            source = source.admitted(StorageDurability::LOCAL_PROCESS_RESTART);
        }
        if !self.ruled {
            source = source.without_rule();
        }
        builder
            .source(name(&format!("source-{:x}", self.source)), Box::new(source))
            .bind_stream(Endpoint::new(id(self.source), port("out")), self.stream())
            .bootstrap_provider(
                name(&format!("provider-{:x}", self.provider)),
                Box::new(replayable_source::provider(
                    id(self.provider),
                    id(self.source),
                    self.stream(),
                    self.log.clone(),
                    answer == Answer::History,
                    self.requests.clone(),
                )),
            )
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(id(self.provider), port("snapshot")),
                    Endpoint::new(id(self.source), port("bootstrap")),
                ),
                bootstrap_pipe(),
            )
    }

    fn subscribe(
        &self,
        builder: crate::graph::GraphBuilder,
        subscriber: u128,
        pipe: Box<dyn PipeProvider>,
    ) -> crate::graph::GraphBuilder {
        // The data binding owns the subscriber's bootstrap lane.
        builder.connect(
            EdgeDefinition::new(
                Endpoint::new(id(self.source), port("out")),
                Endpoint::new(id(subscriber), port("in")),
            ),
            pipe,
        )
    }

    /// The catch-up requests the provider received.
    fn catch_ups(&self) -> Vec<BootstrapRequest> {
        self.requests
            .lock()
            .expect("requests")
            .iter()
            .filter(|request| request.catch_up_after.is_some())
            .cloned()
            .collect()
    }
}

/// Capacity-2 bounded pipes, the default volatile dispatch.
fn capacity_two() -> Box<dyn PipeProvider> {
    bounded()
}

fn bootstrap_pipe() -> Box<dyn PipeProvider> {
    Box::new(crate::graph::BoundedPipeConfig { capacity: 4 })
}

fn broadcast() -> Box<dyn PipeProvider> {
    Box::new(crate::graph::BroadcastPipeConfig {
        capacity: 64,
        lag_policy: crate::graph::BroadcastLagPolicy::Report,
    })
}

/// One source fanned out to persistent subscribers and a sibling with
/// volatile progress, which must see every change exactly once.
fn fanout(
    source: &SourceSetup,
    answer: Answer,
    durables: &[(u128, &Arc<Saved>)],
    policy: QueryRecoveryPolicy,
    sibling: &Received,
    pipe: fn() -> Box<dyn PipeProvider>,
) -> Graph {
    let mut builder = source
        .add(Graph::builder(GRAPH), answer)
        .reaction(
            name("sibling"),
            Box::new(Collect::new(
                SIBLING,
                sibling,
                ComponentRecovery::default().with_volatile_input_progress(subscriber(SIBLING)),
            )),
        )
        .connect(edge(source.source, SIBLING), pipe());
    for (component, saved) in durables {
        builder = source.subscribe(
            builder.reaction(
                name(&format!("durable-{component:x}")),
                Box::new(Durable::new(*component, saved, policy)),
            ),
            *component,
            pipe(),
        );
    }
    builder.build().expect("graph")
}

async fn returning_subscriber(answer: Answer, pipe: fn() -> Box<dyn PipeProvider>) {
    let source = SourceSetup::new(SOURCE, PROVIDER, None);
    let log = source.log.clone();
    let saved = Arc::new(Saved::default());
    let sibling = Received::default();
    let mut graph = fanout(
        &source,
        answer,
        &[(DURABLE, &saved)],
        QueryRecoveryPolicy::Strict,
        &sibling,
        pipe,
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        log.append(3);
        eventually("both subscribers", || {
            saved.checkpoint(SOURCE) == Some(3) && sibling.count() == 3
        })
        .await;
        stop(&control, DURABLE).await;
        log.append(5);
        eventually("the sibling", || sibling.count() == 8).await;
        // Stopped, it no longer holds the producer's history.
        eventually("the view to release the stopped subscriber", || {
            view_at(&source.view) == Some(8)
        })
        .await;
        start(&control, &[DURABLE]).await;
        let last = log.append(2);
        eventually("the returning subscriber to catch up", || {
            saved.rows(SOURCE) == range(1..=last) && sibling.count() as u64 >= last
        })
        .await;
        tokio::time::sleep(SAVE_INTERVAL * 5).await;
        assert_eq!(saved.applied(SOURCE), range(1..=last), "exact, in order");
        assert_eq!(
            positions_of(&sibling),
            range(1..=last),
            "the sibling sees every change once"
        );
        assert!(failure_of(&control, DURABLE).is_none());
        assert_eq!(log.starts(), 1, "the producer was never restarted");
        let catch_ups = source.catch_ups();
        match answer {
            Answer::History => {
                assert_eq!(log.rereads(), 0, "history answers without a re-read");
                assert_eq!(log.catch_ups(), [3]);
                assert!(saved.get().replayed >= 5, "replayed from history");
                assert_eq!(catch_ups.len(), 1);
                let after = catch_ups[0].catch_up_after.as_deref().expect("catch-up");
                assert_eq!(after.source, id(SOURCE));
                assert_eq!(after.position, Some(position(3)));
            }
            Answer::Reread => {
                // The provider was asked and could not answer; the source's
                // view moved back to the subscriber's saved position.
                assert!(log.catch_ups().is_empty());
                assert_eq!(saved.get().replayed, 0);
                assert_eq!(log.rewinds(), [3]);
            }
        }
        eventually("the view to follow its subscribers again", || {
            view_at(&source.view) == Some(last)
        })
        .await;
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// The paired provider replays
/// the missed changes from history, the source's own cursor is untouched, the
/// stopped subscriber released the source's history, and the siblings see
/// every change once.
async fn a_returning_subscriber_catches_up_from_its_providers_history() {
    returning_subscriber(Answer::History, capacity_two).await;
}

/// Over bounded pipes, without a provider that answers, the subscriber's saved position is carried back to the
/// source through its view, the source re-reads, and the siblings see no
/// repeats.
async fn a_returning_subscriber_catches_up_through_a_reread() {
    returning_subscriber(Answer::Reread, capacity_two).await;
}

/// The same re-read over broadcast pipes, the other volatile dispatch mode.
async fn a_returning_subscriber_catches_up_through_a_reread_over_broadcast_pipes() {
    returning_subscriber(Answer::Reread, broadcast).await;
}

/// When the history after a returning subscriber's position is gone, only
/// that subscriber resets with a new snapshot (AutoReset) or fails (Strict).
async fn history_gone(answer: Answer, policy: QueryRecoveryPolicy) {
    let source = SourceSetup::new(SOURCE, PROVIDER, None);
    let log = source.log.clone();
    let saved = Arc::new(Saved::default());
    let sibling = Received::default();
    let mut graph = fanout(
        &source,
        answer,
        &[(DURABLE, &saved)],
        policy,
        &sibling,
        capacity_two,
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        log.append(3);
        eventually("both subscribers", || {
            saved.checkpoint(SOURCE) == Some(3) && sibling.count() == 3
        })
        .await;
        stop(&control, DURABLE).await;
        log.append(5);
        eventually("the sibling", || sibling.count() == 8).await;
        log.discard_through(6);
        let revision = control.desired_snapshot().revision;
        let started = control
            .start_components(revision, GraphSelection::Exact(vec![id(DURABLE)]))
            .await;
        match policy {
            QueryRecoveryPolicy::AutoReset => {
                started.expect("start");
                let last = log.append(2);
                eventually(
                    "the reset subscriber's new snapshot and live changes",
                    || saved.rows(SOURCE) == range(1..=last),
                )
                .await;
                assert_eq!(saved.get().resets, 1, "{answer:?}");
                assert!(failure_of(&control, DURABLE).is_none());
            }
            QueryRecoveryPolicy::Strict => {
                eventually("the subscriber to fail", || {
                    failure_of(&control, DURABLE).is_some()
                })
                .await;
                let failure = failure_of(&control, DURABLE).expect("failure");
                assert!(failure.contains("requires reset"), "{failure}");
                assert_eq!(saved.rows(SOURCE), range(1..=3), "nothing is lost silently");
                assert_eq!(saved.get().resets, 0);
            }
        }
        let last = log.append(1);
        eventually("the sibling", || sibling.count() as u64 == last).await;
        assert_eq!(positions_of(&sibling), range(1..=last), "{answer:?}");
        assert_eq!(log.starts(), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

async fn history_gone_resets_only_that_subscriber_under_auto_reset() {
    for answer in [Answer::History, Answer::Reread] {
        history_gone(answer, QueryRecoveryPolicy::AutoReset).await;
    }
}

async fn history_gone_fails_only_that_subscriber_under_strict() {
    for answer in [Answer::History, Answer::Reread] {
        history_gone(answer, QueryRecoveryPolicy::Strict).await;
    }
}

/// Two subscribers returning at once from different positions pin the view
/// at the older one; both catch up exactly and the sibling sees no repeats.
async fn two_returning_subscribers_pin_the_oldest_position() {
    two_returning_subscribers(false).await;
}

async fn a_later_checkpoint_can_replay_while_the_older_subscriber_recovers() {
    two_returning_subscribers(true).await;
}

async fn two_returning_subscribers(hold_older: bool) {
    let source = SourceSetup::new(SOURCE, PROVIDER, None);
    let log = source.log.clone();
    let (first, second) = (Arc::new(Saved::default()), Arc::new(Saved::default()));
    let sibling = Received::default();
    let mut graph = fanout(
        &source,
        Answer::Reread,
        &[(DURABLE, &first), (SECOND_DURABLE, &second)],
        QueryRecoveryPolicy::Strict,
        &sibling,
        if hold_older {
            // The entire 6..=8 replay must fit even if sent to the held subscriber.
            || Box::new(crate::graph::BoundedPipeConfig { capacity: 4 })
        } else {
            capacity_two
        },
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        log.append(3);
        eventually("every subscriber", || {
            first.checkpoint(SOURCE) == Some(3)
                && second.checkpoint(SOURCE) == Some(3)
                && sibling.count() == 3
        })
        .await;
        eventually("the view to confirm 3", || view_at(&source.view) == Some(3)).await;
        stop(&control, DURABLE).await;
        log.append(2);
        eventually("the second subscriber", || {
            second.checkpoint(SOURCE) == Some(5)
        })
        .await;
        stop(&control, SECOND_DURABLE).await;
        log.append(3);
        eventually("the sibling", || sibling.count() == 8).await;
        let returning = [DURABLE, SECOND_DURABLE];
        if hold_older {
            eventually("the view to confirm 8", || view_at(&source.view) == Some(8)).await;
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            first.0.lock().expect("saved").recovery_gate = Some(gate.clone());
            tokio::join!(start(&control, &returning), async {
                eventually("the newer subscriber to replay through 8", || {
                    second.checkpoint(SOURCE) == Some(8)
                })
                .await;
                assert_eq!(log.rewinds(), [5]);
                gate.add_permits(1);
            });
        } else {
            start(&control, &returning).await;
        }
        let last = log.append(1);
        eventually("both subscribers to catch up", || {
            for component in returning {
                if let Some(failure) = failure_of(&control, component) {
                    panic!(
                        "subscriber {component:x} failed: {failure}; rewinds: {:?}",
                        log.rewinds()
                    );
                }
            }
            first.rows(SOURCE) == range(1..=last) && second.rows(SOURCE) == range(1..=last)
        })
        .await;
        assert_eq!(first.applied(SOURCE), range(1..=last));
        assert_eq!(second.applied(SOURCE), range(1..=last));
        eventually("the sibling", || sibling.count() as u64 == last).await;
        assert_eq!(positions_of(&sibling), range(1..=last));
        let rewinds = log.rewinds();
        assert!(rewinds.contains(&3), "{rewinds:?}");
        assert!(rewinds.iter().all(|at| *at >= 3), "{rewinds:?}");
        assert_eq!(log.starts(), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A crash while a returning subscriber catches up loses nothing: after the
/// restart it catches up again from its saved position.
async fn a_crash_during_catch_up_recovers_cleanly() {
    let store = Arc::new(Kept::default());
    let log = Arc::new(ReplayLog::default());
    let saved = Arc::new(Saved::default());
    let hold;
    {
        let source = SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store));
        let sibling = Received::default();
        let mut graph = fanout(
            &source,
            Answer::History,
            &[(DURABLE, &saved)],
            QueryRecoveryPolicy::Strict,
            &sibling,
            capacity_two,
        );
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, held) = tokio::join!(run, async {
            running(&control).await;
            log.append(3);
            eventually("both subscribers", || {
                saved.checkpoint(SOURCE) == Some(3) && sibling.count() == 3
            })
            .await;
            stop(&control, DURABLE).await;
            log.append(5);
            eventually("the sibling", || sibling.count() == 8).await;
            let hold = log.hold_catch_ups();
            let revision = control.desired_snapshot().revision;
            let restart =
                control.start_components(revision, GraphSelection::Exact(vec![id(DURABLE)]));
            tokio::pin!(restart);
            tokio::select! {
                result = &mut restart => panic!("catch-up was not held: {result:?}"),
                () = eventually("the catch-up to begin", || log.catch_ups() == [3]) => {}
            }
            // The crash.
            control.cancel();
            hold
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
        hold = held;
    }
    assert_eq!(
        saved.rows(SOURCE),
        range(1..=3),
        "nothing applied before the crash"
    );
    hold.add_permits(16);
    let source = SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store));
    let sibling = Received::default();
    let mut graph = fanout(
        &source,
        Answer::History,
        &[(DURABLE, &saved)],
        QueryRecoveryPolicy::Strict,
        &sibling,
        capacity_two,
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        let last = log.append(1);
        eventually("the subscriber to catch up after the crash", || {
            saved.rows(SOURCE) == range(1..=last)
        })
        .await;
        assert_eq!(saved.applied(SOURCE), range(1..=last));
        assert_eq!(log.catch_ups(), [3, 3]);
        // The sibling keeps no saved progress: after the crash it continues
        // from the recorded view, without repeats.
        eventually("the sibling", || {
            positions_of(&sibling).last() == Some(&last)
        })
        .await;
        let received = positions_of(&sibling);
        assert!(
            received.windows(2).all(|pair| pair[0] < pair[1]),
            "{received:?}"
        );
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A subscriber stopped before a crash, whose producer's recorded position
/// passed it while it was stopped, returns in the new process and is caught
/// up by the producer re-reading: no change is lost although no edge of the
/// new process skipped any.
///
/// Open: a re-read is requested only for edges that skipped
/// changes in this process, so today the subscriber silently misses the
/// changes between its saved position and the producer's recorded one.
/// Producers that catch up from history are not affected.
#[tokio::test(flavor = "current_thread")]
#[ignore = "open: a re-reading producer does not catch up a subscriber that returns in a new process"]
async fn a_subscriber_stopped_before_a_crash_catches_up_through_a_reread_after_it() {
    let store = Arc::new(Kept::default());
    let log = Arc::new(ReplayLog::default());
    let saved = Arc::new(Saved::default());
    {
        let source = SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store));
        let sibling = Received::default();
        let mut graph = fanout(
            &source,
            Answer::Reread,
            &[(DURABLE, &saved)],
            QueryRecoveryPolicy::Strict,
            &sibling,
            capacity_two,
        );
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            log.append(3);
            eventually("both subscribers", || {
                saved.checkpoint(SOURCE) == Some(3) && sibling.count() == 3
            })
            .await;
            stop(&control, DURABLE).await;
            log.append(5);
            eventually("the view to pass the stopped subscriber", || {
                view_at(&source.view) == Some(8)
            })
            .await;
            tokio::time::sleep(SAVE_INTERVAL * 5).await;
            // The crash.
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
    let source = SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store));
    let sibling = Received::default();
    let mut graph = fanout(
        &source,
        Answer::Reread,
        &[(DURABLE, &saved)],
        QueryRecoveryPolicy::Strict,
        &sibling,
        capacity_two,
    );
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        let resumed = log.started_with().last().cloned().expect("resumed");
        assert_eq!(view_position(&resumed), Some(8), "it resumed past it");
        let last = log.append(1);
        eventually("the returning subscriber to catch up", || {
            saved.rows(SOURCE) == range(1..=last)
        })
        .await;
        assert_eq!(saved.applied(SOURCE), range(1..=last), "exact, in order");
        eventually("the sibling", || {
            positions_of(&sibling).last() == Some(&last)
        })
        .await;
        let received = positions_of(&sibling);
        assert!(
            received.windows(2).all(|pair| pair[0] < pair[1]),
            "the sibling sees no repeats: {received:?}"
        );
        assert!(failure_of(&control, DURABLE).is_none());
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A subscriber of two sources that saved a change
/// position for one and only the snapshot handover for the other catches up
/// with both and keeps its committed rows under either policy.
async fn multisource_recovery_keeps_committed_rows_when_only_one_checkpoint_is_missing() {
    for policy in [QueryRecoveryPolicy::Strict, QueryRecoveryPolicy::AutoReset] {
        let active = SourceSetup::new(SOURCE, PROVIDER, None);
        let quiet = SourceSetup::new(QUIET, QUIET_PROVIDER, None);
        let saved = Arc::new(Saved::default());
        let builder = quiet.add(
            active.add(Graph::builder(GRAPH), Answer::History),
            Answer::History,
        );
        let builder = builder.reaction(
            name("durable"),
            Box::new(Durable::new(DURABLE, &saved, policy)),
        );
        let builder = quiet.subscribe(
            active.subscribe(builder, DURABLE, bounded()),
            DURABLE,
            bounded(),
        );
        let mut graph = builder.build().expect("graph");
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            active.log.append(1);
            eventually("the committed change", || {
                saved.checkpoint(SOURCE) == Some(1)
            })
            .await;
            assert_eq!(
                saved.checkpoint(QUIET),
                Some(0),
                "only the snapshot handover"
            );
            stop(&control, DURABLE).await;
            active.log.append(1);
            quiet.log.append(1);
            start(&control, &[DURABLE]).await;
            eventually("both missed changes", || {
                saved.rows(SOURCE) == [1, 2] && saved.rows(QUIET) == [1]
            })
            .await;
            assert_eq!(saved.get().resets, 0, "{policy:?}: nothing was reset");
            assert_eq!(saved.applied(SOURCE), [1, 2]);
            assert_eq!(saved.applied(QUIET), [1]);
            assert_eq!(active.log.catch_ups(), [1]);
            assert_eq!(quiet.log.catch_ups(), [0]);
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

/// A subscriber replaced while its producer runs catches up from the
/// position the replaced instance saved, instead of losing the changes made
/// during the swap or failing.
async fn a_replaced_subscriber_catches_up_from_its_saved_position() {
    for answer in [Answer::History, Answer::Reread] {
        let source = SourceSetup::new(SOURCE, PROVIDER, None);
        let log = source.log.clone();
        let saved = Arc::new(Saved::default());
        let factory = DurableFactory::new(&saved, QueryRecoveryPolicy::Strict);
        let sibling = Received::default();
        let builder = source
            .add(Graph::builder(GRAPH), answer)
            .reaction(
                name("sibling"),
                Box::new(Collect::new(
                    SIBLING,
                    &sibling,
                    ComponentRecovery::default().with_volatile_input_progress(subscriber(SIBLING)),
                )),
            )
            .connect(edge(SOURCE, SIBLING), bounded())
            .component(
                name("durable"),
                factory.specification(DURABLE),
                factory.clone(),
            );
        let mut graph = source
            .subscribe(builder, DURABLE, bounded())
            .build()
            .expect("graph");
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            log.append(3);
            eventually("both subscribers", || {
                saved.checkpoint(SOURCE) == Some(3) && sibling.count() == 3
            })
            .await;
            let before = control.observed().components[&id(DURABLE)].generation;
            // Hold the replacement's construction, so changes happen during
            // the swap.
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            *factory.gate.lock().expect("gate") = Some(gate.clone());
            let desired = control
                .desired_snapshot()
                .select(GraphSelection::Exact(vec![id(DURABLE)]))
                .expect("select")
                .components
                .into_iter()
                .find(|node| node.descriptor.id() == &id(DURABLE))
                .expect("durable");
            let preview = control
                .preview(
                    control.desired_snapshot().revision,
                    vec![DesiredMutation::ReplaceComponent(desired)],
                )
                .await
                .expect("preview");
            let mut bindings = TopologyBindings::default();
            bindings
                .factories
                .register(factory.clone() as Arc<dyn ComponentFactory>)
                .expect("factory");
            let replace = control.reconcile(preview, bindings);
            tokio::pin!(replace);
            let appended = async {
                eventually("the old instance to stop", || {
                    control.observed().components[&id(DURABLE)].lifecycle
                        != crate::graph::ComponentLifecycle::Running
                })
                .await;
                log.append(5);
                eventually("the sibling during the swap", || sibling.count() == 8).await;
                gate.add_permits(1);
            };
            let (replaced, ()) = tokio::join!(&mut replace, appended);
            replaced
                .expect("replace")
                .ensure_committed()
                .expect("committed");
            start(&control, &[DURABLE]).await;
            assert_ne!(
                control.observed().components[&id(DURABLE)].generation,
                before
            );
            let last = log.append(2);
            eventually("the replacement to catch up", || {
                saved.rows(SOURCE) == range(1..=last)
            })
            .await;
            assert_eq!(saved.applied(SOURCE), range(1..=last), "{answer:?}");
            assert!(failure_of(&control, DURABLE).is_none(), "{answer:?}");
            eventually("the sibling", || sibling.count() as u64 == last).await;
            assert_eq!(positions_of(&sibling), range(1..=last), "{answer:?}");
            assert_eq!(log.starts(), 1, "{answer:?}");
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

/// Carried item: a stateless relay keeps no progress, so when only the relay
/// was stopped its subscriber is told what it skipped: a source that re-reads
/// re-reads it for them, and otherwise the subscriber fails instead of
/// silently missing changes.
async fn a_restarted_relay_passes_on_what_it_skipped() {
    for answer in [Answer::Reread, Answer::History] {
        let source = SourceSetup::new(SOURCE, PROVIDER, None);
        let log = source.log.clone();
        let (relayed, sibling) = (Received::default(), Received::default());
        let relayed_progress = subscriber(RELAYED);
        let mut graph = source
            .add(Graph::builder(GRAPH), answer)
            .continuous_model(name("relay"), Box::new(Relay::new()))
            .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
            .reaction(
                name("relayed"),
                Box::new(Collect::new(
                    RELAYED,
                    &relayed,
                    ComponentRecovery::default().with_volatile_input_progress(relayed_progress),
                )),
            )
            .reaction(
                name("sibling"),
                Box::new(Collect::new(
                    SIBLING,
                    &sibling,
                    ComponentRecovery::default(),
                )),
            )
            .connect(edge(SOURCE, RELAY), bounded())
            .connect(edge(RELAY, RELAYED), bounded())
            .connect(edge(SOURCE, SIBLING), bounded())
            .build()
            .expect("graph");
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            log.append(3);
            eventually("both paths", || {
                relayed.count() == 3 && sibling.count() == 3
            })
            .await;
            stop(&control, RELAY).await;
            log.append(5);
            eventually("the sibling", || sibling.count() == 8).await;
            start(&control, &[RELAY]).await;
            let last = log.append(1);
            match answer {
                Answer::Reread => {
                    eventually("the relayed subscriber to catch up", || {
                        relayed.count() as u64 == last
                    })
                    .await;
                    assert_eq!(positions_of(&relayed), range(1..=last));
                    assert_eq!(log.rewinds(), [3]);
                }
                Answer::History => {
                    eventually("the relayed subscriber to be told", || {
                        failure_of(&control, RELAYED).is_some()
                    })
                    .await;
                    let failure = failure_of(&control, RELAYED).expect("failure");
                    assert!(failure.contains("requires reset"), "{failure}");
                    assert_eq!(positions_of(&relayed), range(1..=3));
                }
            }
            eventually("the sibling", || sibling.count() as u64 == last).await;
            assert_eq!(positions_of(&sibling), range(1..=last), "{answer:?}");
            assert_eq!(log.starts(), 1);
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

/// A subscriber behind a running stateless relay that was stopped alone is
/// caught up by the source re-reading: the relay's input edge already
/// delivered the changes it missed, so it passes the re-read on to the relay
/// once, and every other subscriber of the source and of the relay still
/// receives each change once.
async fn a_subscriber_behind_a_running_relay_catches_up_through_a_reread() {
    let source = SourceSetup::new(SOURCE, PROVIDER, None);
    let log = source.log.clone();
    let (relayed, beside, sibling) = (
        Received::default(),
        Received::default(),
        Received::default(),
    );
    let mut graph = source
        .add(Graph::builder(GRAPH), Answer::Reread)
        .continuous_model(name("relay"), Box::new(Relay::new()))
        .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
        .reaction(
            name("relayed"),
            Box::new(Collect::new(
                RELAYED,
                &relayed,
                ComponentRecovery::default().with_volatile_input_progress(subscriber(RELAYED)),
            )),
        )
        .reaction(
            name("beside"),
            Box::new(Collect::new(
                QUIET,
                &beside,
                ComponentRecovery::default().with_volatile_input_progress(subscriber(QUIET)),
            )),
        )
        .reaction(
            name("sibling"),
            Box::new(Collect::new(
                SIBLING,
                &sibling,
                ComponentRecovery::default().with_volatile_input_progress(subscriber(SIBLING)),
            )),
        )
        .connect(edge(SOURCE, RELAY), bounded())
        .connect(edge(RELAY, RELAYED), bounded())
        .connect(edge(RELAY, QUIET), bounded())
        .connect(edge(SOURCE, SIBLING), bounded())
        .build()
        .expect("graph");
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        log.append(3);
        eventually("every subscriber", || {
            relayed.count() == 3 && beside.count() == 3 && sibling.count() == 3
        })
        .await;
        stop(&control, RELAYED).await;
        log.append(5);
        eventually("the running subscribers", || {
            beside.count() == 8 && sibling.count() == 8
        })
        .await;
        start(&control, &[RELAYED]).await;
        let last = log.append(1);
        eventually("the returning subscriber to catch up", || {
            relayed.count() as u64 == last
        })
        .await;
        eventually("the running subscribers", || {
            beside.count() as u64 == last && sibling.count() as u64 == last
        })
        .await;
        tokio::time::sleep(SAVE_INTERVAL * 5).await;
        assert_eq!(positions_of(&relayed), range(1..=last));
        assert_eq!(positions_of(&beside), range(1..=last), "no repeats");
        assert_eq!(positions_of(&sibling), range(1..=last), "no repeats");
        assert_eq!(log.rewinds(), [3]);
        assert_eq!(log.starts(), 1);
        eventually("the view to follow its subscribers again", || {
            view_at(&source.view) == Some(last)
        })
        .await;
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// The entry a subscriber keeps for the source's path through the relay.
fn relay_path() -> SourceProgressKey {
    SourceProgressKey::Path {
        producer: id(SOURCE),
        streams: vec![stream(&format!("source-{SOURCE:x}/out")), stream("relay/out")],
    }
}

fn direct() -> SourceProgressKey {
    SourceProgressKey::Source(id(SOURCE))
}

/// The source reaching a persistent subscriber directly and through a
/// gated stateless relay.
fn diamond(
    source: &SourceSetup,
    answer: Answer,
    saved: &Arc<Saved>,
    gate: &Arc<tokio::sync::Semaphore>,
) -> Graph {
    diamond_builder(
        source,
        answer,
        Durable::new(DURABLE, saved, QueryRecoveryPolicy::Strict),
        gate,
    )
    .build()
    .expect("a subscriber may reach its producer on several paths")
}

fn diamond_builder(
    source: &SourceSetup,
    answer: Answer,
    durable: Durable,
    gate: &Arc<tokio::sync::Semaphore>,
) -> crate::graph::GraphBuilder {
    let builder = source
        .add(Graph::builder(GRAPH), answer)
        .continuous_model(name("relay"), Box::new(Relay::gated(gate)))
        .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
        .reaction(name("durable"), Box::new(durable))
        // Room for the relay's input, so a held relay does not hold back
        // the source (a slow memory pipe would).
        .connect(
            edge(SOURCE, RELAY),
            Box::new(crate::graph::BoundedPipeConfig { capacity: 64 }),
        )
        .connect(edge(RELAY, DURABLE), capacity_two());
    source.subscribe(builder, DURABLE, capacity_two())
}

/// Replaces the stage-4 ruled-diamond refusal: a subscriber reached directly
/// and through a stateless relay keeps one entry per path, so it gets every
/// change exactly once on each path while the two paths run at different
/// speeds, and the producer's view holds the slower path's history. A
/// producer without an ordering rule is tracked per path by its numbering.
async fn a_subscriber_on_two_paths_gets_every_change_once_on_each_at_its_own_pace() {
    for ruled in [true, false] {
        two_paths_at_their_own_pace(ruled).await;
    }
}

async fn two_paths_at_their_own_pace(ruled: bool) {
    let source = SourceSetup::new(SOURCE, PROVIDER, None).ruled(ruled);
    let log = source.log.clone();
    let saved = Arc::new(Saved::default());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let mut graph = diamond(&source, Answer::History, &saved, &gate);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        let last = log.append(5);
        eventually("the direct path", || {
            saved.applied_on(&direct()) == range(1..=last)
        })
        .await;
        tokio::time::sleep(SAVE_INTERVAL * 5).await;
        assert!(
            saved.applied_on(&relay_path()).is_empty(),
            "the relay is held"
        );
        assert_eq!(
            view_at(&source.view),
            Some(0),
            "the slower path holds the producer's history"
        );
        gate.add_permits(3);
        eventually("the relay path's first changes", || {
            saved.applied_on(&relay_path()) == range(1..=3)
        })
        .await;
        eventually("the view to follow the relay path", || {
            view_at(&source.view) == Some(3)
        })
        .await;
        assert_eq!(saved.checkpoint_on(&direct()), Some(last));
        gate.add_permits(64);
        let last = log.append(2);
        eventually("both paths", || {
            saved.applied_on(&direct()) == range(1..=last)
                && saved.applied_on(&relay_path()) == range(1..=last)
        })
        .await;
        eventually("the view", || view_at(&source.view) == Some(last)).await;
        assert!(failure_of(&control, DURABLE).is_none());
        assert_eq!(log.starts(), 1);
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// After a crash, each path recovers from its own saved position: the
/// producer resumes at the older one, and each path drops only what it had,
/// with or without an ordering rule.
async fn a_subscriber_on_two_paths_recovers_each_path_after_a_crash() {
    for ruled in [true, false] {
        two_paths_after_a_crash(ruled).await;
    }
}

async fn two_paths_after_a_crash(ruled: bool) {
    let store = Arc::new(Kept::default());
    let log = Arc::new(ReplayLog::default());
    let saved = Arc::new(Saved::default());
    {
        let source =
            SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store)).ruled(ruled);
        let gate = Arc::new(tokio::sync::Semaphore::new(2));
        let mut graph = diamond(&source, Answer::History, &saved, &gate);
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            log.append(4);
            eventually("both paths at their own pace", || {
                saved.applied_on(&direct()) == range(1..=4)
                    && saved.applied_on(&relay_path()) == range(1..=2)
            })
            .await;
            eventually("the view at the slower path", || {
                view_at(&source.view) == Some(2)
            })
            .await;
            // The crash.
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
    let source = SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store)).ruled(ruled);
    let gate = Arc::new(tokio::sync::Semaphore::new(64));
    let mut graph = diamond(&source, Answer::History, &saved, &gate);
    let run = graph.start().expect("run");
    let control = run.control();
    let (result, ()) = tokio::join!(run, async {
        running(&control).await;
        let last = log.append(1);
        eventually("both paths after the crash", || {
            saved.applied_on(&direct()) == range(1..=last)
                && saved.applied_on(&relay_path()) == range(1..=last)
        })
        .await;
        let resumed = log.started_with().last().cloned().expect("resumed");
        assert_eq!(view_position(&resumed), Some(2), "from the slower path");
        assert!(failure_of(&control, DURABLE).is_none());
        control.cancel();
    });
    assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
}

/// A recovery assertion on the subscriber holds: the producer's view keeps a
/// separate entry for each path, with or without an ordering rule. The graph
/// accepts the assertion when it is built and when each component starts,
/// and after a crash each path recovers from its own saved position.
async fn a_subscriber_on_two_paths_meets_its_recovery_assertion_across_a_restart() {
    for ruled in [true, false] {
        two_paths_meet_a_recovery_assertion(ruled).await;
    }
}

async fn two_paths_meet_a_recovery_assertion(ruled: bool) {
    let requirement = crate::graph::RecoveryRequirement {
        subscriber: id(DURABLE),
        scope: crate::graph::RecoveryScope::Failure(
            drasi_core::interface::FailureMode::ProcessRestart,
        ),
        guarantees: [
            crate::graph::RecoveryGuarantee::Replay,
            crate::graph::RecoveryGuarantee::CommittedProcessing,
        ]
        .into(),
    };
    let store = Arc::new(Kept::default());
    let log = Arc::new(ReplayLog::default());
    let saved = Arc::new(Saved::default());
    for restarted in [false, true] {
        let source = SourceSetup::with_log(SOURCE, PROVIDER, log.clone(), Some(&store))
            .admitted()
            .ruled(ruled);
        let gate = Arc::new(tokio::sync::Semaphore::new(if restarted { 64 } else { 2 }));
        let durable = Durable::new(DURABLE, &saved, QueryRecoveryPolicy::Strict).atomic();
        let mut graph = diamond_builder(&source, Answer::History, durable, &gate)
            .require_recovery(requirement.clone())
            .build()
            .expect("each path keeps its own entry");
        let report = graph.recovery_report(&requirement).expect("report");
        assert!(report.satisfied(), "{:?}", report.issues);
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            if restarted {
                let last = log.append(1);
                eventually("both paths after the restart", || {
                    saved.applied_on(&direct()) == range(1..=last)
                        && saved.applied_on(&relay_path()) == range(1..=last)
                })
                .await;
                let resumed = log.started_with().last().cloned().expect("resumed");
                assert_eq!(view_position(&resumed), Some(2), "from the slower path");
            } else {
                log.append(4);
                eventually("both paths at their own pace", || {
                    saved.applied_on(&direct()) == range(1..=4)
                        && saved.applied_on(&relay_path()) == range(1..=2)
                })
                .await;
                eventually("the view at the slower path", || {
                    view_at(&source.view) == Some(2)
                })
                .await;
            }
            assert!(failure_of(&control, DURABLE).is_none());
            // The crash, then the end of the test.
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

/// When only the relay was stopped, a source that re-reads re-reads for the
/// relay path alone (its direct path drops the repeats); a source that can
/// only answer from history tells the subscriber its relay path has a gap.
async fn a_subscriber_on_two_paths_catches_up_when_only_the_relay_was_stopped() {
    for answer in [Answer::Reread, Answer::History] {
        let source = SourceSetup::new(SOURCE, PROVIDER, None);
        let log = source.log.clone();
        let saved = Arc::new(Saved::default());
        let gate = Arc::new(tokio::sync::Semaphore::new(1024));
        let mut graph = diamond(&source, answer, &saved, &gate);
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            log.append(3);
            eventually("both paths", || {
                saved.checkpoint_on(&direct()) == Some(3)
                    && saved.checkpoint_on(&relay_path()) == Some(3)
            })
            .await;
            stop(&control, RELAY).await;
            log.append(5);
            eventually("the direct path", || {
                saved.checkpoint_on(&direct()) == Some(8)
            })
            .await;
            start(&control, &[RELAY]).await;
            let last = log.append(1);
            match answer {
                Answer::Reread => {
                    eventually("both paths to catch up", || {
                        saved.applied_on(&direct()) == range(1..=last)
                            && saved.applied_on(&relay_path()) == range(1..=last)
                    })
                    .await;
                    assert_eq!(log.rewinds(), [3], "re-read for the relay path");
                    assert!(failure_of(&control, DURABLE).is_none());
                }
                Answer::History => {
                    eventually("the relay path's gap", || {
                        failure_of(&control, DURABLE).is_some()
                    })
                    .await;
                    let failure = failure_of(&control, DURABLE).expect("failure");
                    assert!(failure.contains("requires reset"), "{failure}");
                    assert_eq!(saved.applied_on(&relay_path()), range(1..=3));
                }
            }
            assert_eq!(log.starts(), 1, "{answer:?}");
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

/// A relay that derives two changes from each input passes both on: the
/// second shares the input's position and numbering, so it is numbered by
/// the relay and neither the routed edge nor the subscriber's path entry
/// takes it for a repeat, with or without the source's ordering rule.
async fn a_relay_that_derives_several_changes_from_one_passes_on_every_one() {
    for ruled in [true, false] {
        let log = Arc::new(ReplayLog::default());
        let mut source = ReplayableSource::new(id(SOURCE), stream("source/out"), log.clone());
        if !ruled {
            source = source.without_rule();
        }
        let received = Received::default();
        let mut graph = Graph::builder(GRAPH)
            .source(name("source"), Box::new(source))
            .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
            .continuous_model(name("relay"), Box::new(Relay::fanning_out(2)))
            .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
            .reaction(
                name("sibling"),
                Box::new(Collect::new(
                    SIBLING,
                    &received,
                    ComponentRecovery::default().with_volatile_input_progress(subscriber(SIBLING)),
                )),
            )
            .connect(edge(SOURCE, RELAY), capacity_two())
            .connect(edge(RELAY, SIBLING), capacity_two())
            .build()
            .expect("graph");
        let run = graph.start().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            running(&control).await;
            log.append(3);
            eventually("both changes derived from each input", || {
                positions_of(&received) == [1, 1, 2, 2, 3, 3]
            })
            .await;
            tokio::time::sleep(SAVE_INTERVAL * 5).await;
            assert_eq!(
                positions_of(&received),
                [1, 1, 2, 2, 3, 3],
                "ruled: {ruled}"
            );
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
    }
}

/// A subscriber that commits its progress is refused at bind when neither
/// way of catching it up reaches it: the producer answers only from history
/// and the provider on its bootstrap input is not paired through its offer,
/// or the producer declares neither way, or the subscriber takes no state
/// through its edge from the producer (it has a seed of its own, or declines
/// initial state), so the paired provider never serves it. A paired provider
/// or a producer that re-reads accepts it. A subscriber that declares its
/// progress volatile never asks to be caught up, so it is accepted whatever
/// the producer declares.
#[tokio::test(flavor = "current_thread")]
async fn a_subscriber_that_cannot_catch_up_is_refused_at_bind() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Offer {
        HistoryUnpaired,
        HistoryPaired,
        RereadUnpaired,
        UndeclaredUnpaired,
        UndeclaredVolatileSubscriber,
        HistoryPairedOwnSeed,
        HistoryPairedNoInitialState,
    }
    for offer in [
        Offer::HistoryUnpaired,
        Offer::HistoryPaired,
        Offer::RereadUnpaired,
        Offer::UndeclaredUnpaired,
        Offer::UndeclaredVolatileSubscriber,
        Offer::HistoryPairedOwnSeed,
        Offer::HistoryPairedNoInitialState,
    ] {
        let undeclared = matches!(
            offer,
            Offer::UndeclaredUnpaired | Offer::UndeclaredVolatileSubscriber
        );
        let paired = matches!(
            offer,
            Offer::HistoryPaired | Offer::HistoryPairedOwnSeed | Offer::HistoryPairedNoInitialState
        );
        let saved = Arc::new(Saved::default());
        let mut durable = Durable::new(DURABLE, &saved, QueryRecoveryPolicy::Strict);
        durable = match offer {
            Offer::UndeclaredVolatileSubscriber => durable.volatile(),
            Offer::HistoryPairedOwnSeed => {
                durable.declaring(|description| description.local_seed = true)
            }
            Offer::HistoryPairedNoInitialState => {
                durable.declaring(|description| description.upstream_initial_state = Some(false))
            }
            _ => durable,
        };
        let log = Arc::new(ReplayLog::default());
        let view = Arc::new(QuerySourceProgress::port_view(GRAPH, id(SOURCE), None).expect("view"));
        let mut source = ReplayableSource::new(id(SOURCE), stream("source/out"), log.clone())
            .with_port_view(view)
            .with_relay(!undeclared);
        if offer == Offer::RereadUnpaired {
            source = source.rereading();
        }
        let pairing = paired.then(replayable_source::protocol);
        let mut graph = Graph::builder(GRAPH)
            .source(name("source"), Box::new(source))
            .bind_stream(Endpoint::new(id(SOURCE), port("out")), stream("source/out"))
            .bootstrap_provider(
                name("provider"),
                Box::new(replayable_source::provider_paired(
                    id(PROVIDER),
                    id(SOURCE),
                    stream("source/out"),
                    log,
                    true,
                    Arc::default(),
                    pairing,
                )),
            )
            .connect(
                EdgeDefinition::new(
                    Endpoint::new(id(PROVIDER), port("snapshot")),
                    Endpoint::new(id(SOURCE), port("bootstrap")),
                ),
                bootstrap_pipe(),
            )
            .reaction(name("durable"), Box::new(durable))
            .connect(edge(SOURCE, DURABLE), capacity_two())
            .build()
            .expect("graph");
        let run = graph.run().expect("run");
        let control = run.control();
        let (result, ()) = tokio::join!(run, async {
            control.deployment_report().await.expect("deployment");
            let observed = control.observed();
            let binding = observed.relationships[&edge(SOURCE, DURABLE)].binding;
            let failure = observed.components[&id(DURABLE)].failure.as_ref();
            if matches!(
                offer,
                Offer::HistoryUnpaired
                    | Offer::UndeclaredUnpaired
                    | Offer::HistoryPairedOwnSeed
                    | Offer::HistoryPairedNoInitialState
            ) {
                assert_eq!(binding, crate::graph::BindingState::Failed, "{offer:?}");
                let failure = failure.expect("the subscriber's binding failure");
                assert_eq!(failure.phase, crate::graph::FailurePhase::Binding);
                assert!(
                    matches!(
                        failure.cause.underlying(),
                        GraphError::Incompatible {
                            source: drasi_contracts::Incompatibility::CatchUpUnavailable,
                            ..
                        }
                    ),
                    "{:?}",
                    failure.cause.underlying()
                );
                assert!(observed.components[&id(SOURCE)].failure.is_none());
            } else {
                assert_eq!(binding, crate::graph::BindingState::Bound, "{offer:?}");
                assert!(failure.is_none(), "{offer:?}: {failure:?}");
            }
            control.cancel();
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
        graph.dispose().await.expect("cleanup");
    }
}

#[test]
fn a_reread_pin_is_the_only_way_confirmation_moves_backward() {
    let policy = rule();
    let previous = Recorded {
        checkpoints: BTreeMap::from([(key(), at(8, 8))]),
        ..Recorded::default()
    };
    let members = [active(Some(at(9, 9)))];
    let confirmed = |members: &[MemberState], pins: &[SourceCheckpoint]| {
        reduce(&previous, Some(&policy), members, &BTreeMap::new(), pins)
            .expect("reduce")
            .checkpoints
            .remove(&key())
    };
    assert_eq!(confirmed(&members, &[]), Some(at(9, 9)));
    // Two returning subscribers: the view moves back to the older pin.
    assert_eq!(confirmed(&members, &[at(5, 5), at(3, 3)]), Some(at(3, 3)));
    // A pin after the confirmed position holds nothing back.
    assert_eq!(confirmed(&members, &[at(12, 12)]), Some(at(9, 9)));
    // A recovering member freezes confirmation, but a pin still applies.
    assert_eq!(
        confirmed(&[MemberState::Recovering], &[at(3, 3)]),
        Some(at(3, 3))
    );
}

/// A catch-up request is answered on the requesting subscriber's bootstrap
/// edge only; the typed failures reach it unchanged through the relay.
#[tokio::test]
async fn a_provider_that_cannot_catch_up_fails_the_session_typed() {
    struct Plain;
    #[async_trait::async_trait]
    impl SubscriberBootstrapProvider for Plain {
        async fn snapshot(&self) -> anyhow::Result<crate::graph::BootstrapSnapshot> {
            anyhow::bail!("unused")
        }
    }
    let after =
        crate::graph::SourceCatchUp::new(id(SOURCE), &SourceCheckpoint::new(3, Some(position(3))));
    let error = Plain
        .open_catch_up(&after, Arc::new(Stored(Arc::default())))
        .await
        .err()
        .expect("unsupported");
    assert!(crate::graph::is_catch_up_failure(
        &error,
        crate::graph::CatchUpFailure::Unsupported
    ));
    assert!(!Plain.catches_up());
}

both_flavors!(
    a_returning_subscriber_catches_up_from_its_providers_history,
    a_returning_subscriber_catches_up_through_a_reread,
    a_returning_subscriber_catches_up_through_a_reread_over_broadcast_pipes,
    history_gone_resets_only_that_subscriber_under_auto_reset,
    history_gone_fails_only_that_subscriber_under_strict,
    two_returning_subscribers_pin_the_oldest_position,
    a_later_checkpoint_can_replay_while_the_older_subscriber_recovers,
    a_crash_during_catch_up_recovers_cleanly,
    multisource_recovery_keeps_committed_rows_when_only_one_checkpoint_is_missing,
    a_replaced_subscriber_catches_up_from_its_saved_position,
    a_restarted_relay_passes_on_what_it_skipped,
    a_subscriber_behind_a_running_relay_catches_up_through_a_reread,
    a_subscriber_on_two_paths_gets_every_change_once_on_each_at_its_own_pace,
    a_subscriber_on_two_paths_recovers_each_path_after_a_crash,
    a_subscriber_on_two_paths_catches_up_when_only_the_relay_was_stopped,
    a_subscriber_on_two_paths_meets_its_recovery_assertion_across_a_restart,
    a_relay_that_derives_several_changes_from_one_passes_on_every_one,
);

mod subscription_property;
