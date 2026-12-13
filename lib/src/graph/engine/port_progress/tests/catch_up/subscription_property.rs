// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A seeded, randomised subscription scenario.
//!
//! One graph has a producer with an ordering rule that re-reads for a
//! returning subscriber (`A`), a producer without an ordering rule whose
//! paired provider catches subscribers up from its history (`B`), a stateless
//! relay on `A`, durable and memory subscribers on each, a memory subscriber
//! and a durable subscriber behind the relay, and a reaction that keeps no
//! progress. Each seed draws a sequence of operations: changes, subscribing
//! new queries, unsubscribing, stopping and restarting one subscriber or the
//! relay, replacing a subscriber, a crash and reopen, and a crash while a
//! subscriber's catch-up is in flight.
//!
//! After every step the graph is settled and checked:
//! - every subscriber the step did not disturb received exactly the new
//!   changes, in order, with no repeat (what the reference run, which only
//!   makes the same changes, gives it); at the end each subscriber present
//!   from the start holds exactly what the reference run's copy holds;
//! - every producer's numbering, as each subscriber receives it, increases;
//! - a subscriber that keeps its progress applies every change exactly once
//!   across restarts, replacement and crashes, and was never reset;
//! - a returning subscriber catches up exactly: it asks from its saved
//!   position and gets every change after it once.
//!
//! Each seed first makes one change on each producer. Three cases are left
//! out because they are open: a subscriber of `A` that returns in a new
//! process (a crash during a catch-up picks subscribers of `B` alone), a
//! subscriber of `A` replaced while changes are made (the replaceable one
//! subscribes to `B`), and a relay restarted before anything reached it.
//!
//! The default run is 20 seeds per runtime flavour. `DRASI_SUBSCRIPTION_SEEDS`
//! sets the number of seeds, `DRASI_SUBSCRIPTION_SEED` the first one and
//! `DRASI_SUBSCRIPTION_STEPS` the operations per seed (12 by default). A
//! failure names its seed.

use super::*;
use crate::graph::{ComponentAddition, RelationshipPolicy, RemovalPolicy};
use futures::FutureExt;

const SOURCE_B: u128 = 0x5701;
const PROVIDER_B: u128 = 0x5702;
const REACTION: u128 = 0x5703;
const RELAYED_MEMORY: u128 = 0x5704;
const REPLACEABLE: u128 = 0x5710;
const FIRST_MEMBER: u128 = 0x5711;

/// Splitmix64: a small, dependency-free generator, so a seed is a complete
/// description of a run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Keeps its rows and saved positions across restarts and crashes.
    Durable,
    /// Takes a new snapshot whenever it starts.
    Memory,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Input {
    A,
    B,
    Relay,
}

impl Input {
    fn producer(self) -> u128 {
        match self {
            Input::A => SOURCE,
            Input::B => SOURCE_B,
            Input::Relay => RELAY,
        }
    }

    /// The input entry a subscriber keeps for this edge.
    fn key(self) -> SourceProgressKey {
        match self {
            Input::A => SourceProgressKey::Source(id(SOURCE)),
            Input::B => SourceProgressKey::Source(id(SOURCE_B)),
            Input::Relay => SourceProgressKey::Path {
                producer: id(SOURCE),
                streams: vec![stream(&format!("source-{SOURCE:x}/out")), stream("relay/out")],
            },
        }
    }

    /// The producer whose changes reach the subscriber on this edge.
    fn origin(self) -> Origin {
        match self {
            Input::A | Input::Relay => Origin::A,
            Input::B => Origin::B,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    A,
    B,
}

fn origin_of(key: &SourceProgressKey) -> Origin {
    let producer = match key {
        SourceProgressKey::Source(producer) => producer,
        SourceProgressKey::Path { producer, .. } => producer,
        other => panic!("unexpected input entry {other:?}"),
    };
    if producer == &id(SOURCE) {
        Origin::A
    } else {
        Origin::B
    }
}

/// One change as a subscriber received it on an edge.
#[derive(Clone, Debug)]
struct Delivery {
    run: u64,
    /// The subscriber instance it reached: a replacement's edge starts
    /// without its predecessor's history.
    instance: u64,
    /// Its start: a returning subscriber's edges pass a re-read on in full
    /// and the subscriber drops what it already has.
    epoch: u64,
    key: SourceProgressKey,
    at: u64,
    stream: StreamId,
    sequence: u64,
}

/// One change a subscriber applied (it was after its saved position).
#[derive(Clone, Debug)]
struct Applied {
    epoch: u64,
    key: SourceProgressKey,
    at: u64,
}

#[derive(Default, Clone)]
struct RecordState {
    /// What the subscriber saves: rows per origin, saved positions per input
    /// entry, and its bootstrap state.
    rows: BTreeSet<(Origin, u64)>,
    checkpoints: BTreeMap<SourceProgressKey, u64>,
    complete: bool,
    bootstrap: Option<Bytes>,
    /// Evidence, kept for the checks.
    run: u64,
    instances: u64,
    epoch: u64,
    snapshots: Vec<(u64, Origin, u64)>,
    /// The position each snapshot covered, by start and origin.
    watermarks: BTreeMap<(u64, Origin), u64>,
    applied: Vec<Applied>,
    delivered: Vec<Delivery>,
    /// Start failures, with the run they happened in.
    failures: Vec<(u64, String)>,
}

/// A subscriber's store and the evidence of what it received. It outlives
/// the subscriber's instances: restarts, replacement and crashes.
#[derive(Default)]
struct Record(std::sync::Mutex<RecordState>);

impl Record {
    fn get(&self) -> RecordState {
        self.0.lock().expect("record").clone()
    }

    fn with<T>(&self, change: impl FnOnce(&mut RecordState) -> T) -> T {
        change(&mut self.0.lock().expect("record"))
    }
}

struct RecordStore(Arc<Record>);

#[async_trait::async_trait]
impl BootstrapState for RecordStore {
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        StorageDurability::LOCAL_PROCESS_RESTART
    }
    async fn read(&self) -> anyhow::Result<Option<Bytes>> {
        Ok(self.0.get().bootstrap)
    }
    async fn write(&self, state: Bytes) -> anyhow::Result<()> {
        self.0.with(|kept| kept.bootstrap = Some(state));
        Ok(())
    }
}

/// A query-like subscriber: a durable one recovers from its saved positions
/// (catch-up replay before live changes), a memory one takes a new snapshot
/// on every start. Each drops changes at or before its saved position.
struct Member {
    descriptor: ComponentDescriptor,
    kind: Kind,
    record: Arc<Record>,
    progress: Arc<QuerySourceProgress>,
    ports: Option<BootstrapPorts>,
    control: Option<ComponentControl>,
    instance: u64,
    /// Reached only through the relay, which has no state ports: no
    /// snapshot lane.
    relayed: bool,
}

/// A member's declaration: a durable member provides `persistence`; a
/// memory member does not, so it takes a new snapshot when it returns.
fn member_description(kind: Kind) -> crate::graph::InstanceDeclaration {
    let declaration = crate::graph::InstanceDeclaration::new(durable_description());
    if kind == Kind::Memory {
        declaration
    } else {
        declaration.providing(crate::graph::Claim::component(
            crate::graph::Capability::Persistence,
        ))
    }
}

impl Member {
    fn new(component: u128, kind: Kind, record: &Arc<Record>) -> Self {
        Self {
            descriptor: durable_descriptor(component),
            kind,
            record: record.clone(),
            progress: subscriber(component),
            ports: None,
            control: None,
            instance: record.with(|kept| {
                kept.instances += 1;
                kept.instances
            }),
            relayed: false,
        }
    }

    fn relayed(mut self, relayed: bool) -> Self {
        self.relayed = relayed;
        self
    }

    fn publish(&self, ready: bool) {
        let kept = self.record.get();
        self.progress.publish(SourceProgressSnapshot {
            ready,
            admitting: ready,
            recovered: ready,
            persistent: self.kind == Kind::Durable,
            bootstrap_complete: kept.complete,
            checkpoints: kept
                .checkpoints
                .iter()
                .map(|(key, at)| (key.clone(), SourceCheckpoint::new(*at, Some(position(*at)))))
                .collect(),
            ..SourceProgressSnapshot::default()
        });
    }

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

    fn apply(&self, envelope: &ChangeEnvelope) -> anyhow::Result<()> {
        let (key, at) = self.entry(envelope)?;
        let applied = self.record.with(|kept| {
            if kept.checkpoints.get(&key).is_some_and(|saved| at <= *saved) {
                return false;
            }
            kept.rows.insert((origin_of(&key), at));
            kept.applied.push(Applied {
                epoch: kept.epoch,
                key: key.clone(),
                at,
            });
            kept.checkpoints.insert(key, at);
            true
        });
        if applied {
            self.publish(true);
        }
        Ok(())
    }

    async fn recover(&self, provider: &PipeBootstrapProvider) -> anyhow::Result<()> {
        let state = Arc::new(RecordStore(self.record.clone()));
        if provider.prepare_with_state(state.as_ref()).await?
            != crate::graph::BootstrapPreparation::Ready
        {
            return Err(anyhow::Error::new(
                drasi_contracts::QueryRecoveryError::SourceResetRequired,
            ));
        }
        if self.record.get().complete {
            for record in provider.take_input_replay()? {
                let (key, at) = self.entry(&record)?;
                self.apply(&record)?;
                // Live changes the catch-up covered may still arrive.
                self.record.with(|kept| {
                    let covered = kept
                        .watermarks
                        .entry((kept.epoch, origin_of(&key)))
                        .or_default();
                    *covered = (*covered).max(at);
                });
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
                let source = SourceProgressKey::Source(ComponentId::try_new(
                    metadata.reference.namespace.as_ref(),
                )?);
                rows.push((origin_of(&source), metadata.reference.element_id.parse()?));
            }
        }
        let mut watermarks = std::mem::take(&mut snapshot.watermarks);
        drop(snapshot);
        watermarks.extend(provider.complete_snapshot().await?);
        let completion = provider.completion_state()?;
        self.record.with(|kept| {
            for (origin, at) in rows {
                kept.rows.insert((origin, at));
                kept.snapshots.push((kept.epoch, origin, at));
            }
            for watermark in watermarks {
                let (Some(source), Some(at)) = (watermark.source_id, watermark.position) else {
                    continue;
                };
                let at = position_value(&at).expect("watermark position");
                let key = SourceProgressKey::Source(source);
                kept.watermarks.insert((kept.epoch, origin_of(&key)), at);
                for path in self.progress.relayed_keys(&key) {
                    kept.checkpoints.insert(path, at);
                }
                kept.checkpoints.insert(key, at);
            }
            kept.complete = true;
            if completion.is_some() {
                kept.bootstrap = completion;
            }
        });
        Ok(())
    }
}

#[async_trait::async_trait]
impl crate::graph::Component for Member {
    fn description(&self) -> crate::graph::ComponentDescription {
        member_description(self.kind).relations
    }
    fn claims(&self) -> crate::graph::InstanceClaims {
        member_description(self.kind).claims()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::default().with_committed_progress(self.progress.clone())
    }
    fn bind_control(&mut self, control: ComponentControl) {
        self.control = Some(control);
    }
    fn bind_bootstrap(&mut self, ports: BootstrapPorts) {
        self.ports = Some(ports);
    }
    async fn start(&mut self, _context: &StartContext) -> anyhow::Result<()> {
        let kind = self.kind;
        self.record.with(|kept| {
            kept.epoch += 1;
            if kind == Kind::Memory {
                kept.rows.clear();
                kept.checkpoints.clear();
                kept.complete = false;
                kept.bootstrap = None;
            }
        });
        self.publish(false);
        let ports = self.ports.clone().expect("bootstrap ports");
        if self.relayed {
            // Behind a stateless relay without state ports: no snapshot, the
            // relay path is caught up by the producer re-reading.
            self.record.with(|kept| kept.complete = true);
            self.publish(true);
            return Ok(());
        }
        let provider = PipeBootstrapProvider::new(
            GRAPH,
            ports,
            self.control.clone().expect("control"),
            Some(self.progress.clone()),
        )?;
        let recovered = self.recover(&provider).await;
        provider.stop().await?;
        if let Err(error) = &recovered {
            self.record
                .with(|kept| kept.failures.push((kept.run, format!("{error:#}"))));
        }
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
impl EnvelopeReaction for Member {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(
            input.envelope.system().control().is_none(),
            "the start marker reached the subscriber"
        );
        let (key, at) = self.entry(&input.envelope)?;
        self.record.with(|kept| {
            kept.delivered.push(Delivery {
                run: kept.run,
                instance: self.instance,
                epoch: kept.epoch,
                key,
                at,
                stream: input.envelope.system().stream().clone(),
                sequence: input.envelope.system().sequence(),
            })
        });
        self.apply(&input.envelope)
    }
}

/// Builds the replaceable durable subscriber over its record, so the
/// replacement recovers from what the replaced instance saved.
struct MemberFactory {
    descriptor: FactoryDescriptor,
    record: Arc<Record>,
    gate: std::sync::Mutex<Option<Arc<tokio::sync::Semaphore>>>,
}

impl MemberFactory {
    fn new(record: &Arc<Record>) -> Arc<Self> {
        Arc::new(Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new("test/subscription-member", "1")
                    .expect("implementation"),
                role: crate::graph::ComponentRole::Reaction,
                configuration_version: 1,
                configuration: ConfigurationSchema::default(),
                dependencies: BTreeMap::new(),
            },
            record: record.clone(),
            gate: std::sync::Mutex::new(None),
        })
    }

    fn specification(&self) -> ComponentSpecification {
        ComponentSpecification {
            descriptor: durable_descriptor(REPLACEABLE),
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
impl ComponentFactory for MemberFactory {
    fn declare(
        &self,
        _context: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<crate::graph::InstanceDeclaration> {
        Ok(member_description(Kind::Durable))
    }
    fn kind_capabilities(&self) -> crate::graph::KindCapabilities {
        crate::graph::KindCapabilities::new().with_may_provide(crate::graph::Claim::component(
            crate::graph::Capability::Persistence,
        ))
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn validate(&self, _: &ComponentSpecification) -> anyhow::Result<()> {
        Ok(())
    }
    fn plan_update(
        &self,
        _: &ComponentSpecification,
        _: &ComponentSpecification,
    ) -> anyhow::Result<crate::graph::ComponentUpdatePlan> {
        Ok(crate::graph::ComponentUpdatePlan {
            mode: crate::graph::ComponentUpdateMode::Recreate,
            data: crate::graph::ComponentUpdateData::Preserve,
        })
    }
    async fn create(
        &self,
        _context: ConstructionContext,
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
        Ok(ConstructedComponent::reaction(Box::new(Member::new(
            REPLACEABLE,
            Kind::Durable,
            &self.record,
        ))))
    }
}

/// A reaction without a snapshot: the reaction (no progress at all) and the
/// memory subscriber behind the relay (volatile progress the graph keeps).
struct Observer {
    descriptor: ComponentDescriptor,
    record: Arc<Record>,
    recovery: ComponentRecovery,
}

impl Observer {
    fn new(component: u128, record: &Arc<Record>, recovery: ComponentRecovery) -> Self {
        Self {
            descriptor: ComponentDescriptor::try_new(
                id(component),
                vec![PortDescriptor::new(
                    port("in"),
                    PortDirection::Input,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("observer descriptor"),
            record: record.clone(),
            recovery,
        }
    }
}

#[async_trait::async_trait]
impl crate::graph::Component for Observer {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        self.recovery.clone()
    }
    crate::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeReaction for Observer {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let system = input.envelope.system();
        let at = position_value(
            system
                .source_position()
                .ok_or_else(|| anyhow::anyhow!("a change without its position"))?,
        )?;
        self.record.with(|kept| {
            kept.delivered.push(Delivery {
                run: kept.run,
                instance: 0,
                epoch: 0,
                key: SourceProgressKey::Source(id(SOURCE)),
                at,
                stream: system.stream().clone(),
                sequence: system.sequence(),
            });
            kept.rows.insert((Origin::A, at));
        });
        Ok(())
    }
}

/// The appends an operation makes, in order.
#[derive(Clone, Copy, Debug, Default)]
struct Appends {
    a: u64,
    b: u64,
}

impl Appends {
    fn draw(rng: &mut Rng) -> Self {
        Self {
            a: rng.below(4),
            b: rng.below(4),
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Change(Appends),
    /// A new subscriber; `during` are made while it subscribes.
    Subscribe {
        kind: Kind,
        input: Input,
        during: Appends,
    },
    Unsubscribe {
        pick: u64,
        after: Appends,
    },
    /// Stop one subscriber, make `missed`, start it while making `during`.
    Restart {
        pick: u64,
        missed: Appends,
        during: Appends,
    },
    RestartRelay {
        missed: Appends,
    },
    Replace {
        missed: Appends,
    },
    /// A crash after `before`, once they are handled (`settled`) or while
    /// they are in flight.
    Crash {
        before: Appends,
        settled: bool,
        after: Appends,
    },
    /// Stop a durable subscriber of `B`, make `missed`, and crash while its
    /// catch-up answer is held.
    CrashDuringCatchUp {
        pick: u64,
        missed: Appends,
    },
}

impl Op {
    fn draw(rng: &mut Rng) -> Self {
        match rng.below(20) {
            0..=5 => Op::Change(Appends::draw(rng)),
            6..=8 => Op::Subscribe {
                kind: if rng.below(2) == 0 {
                    Kind::Durable
                } else {
                    Kind::Memory
                },
                input: if rng.below(2) == 0 {
                    Input::A
                } else {
                    Input::B
                },
                during: Appends::draw(rng),
            },
            9 => Op::Unsubscribe {
                pick: rng.next(),
                after: Appends::draw(rng),
            },
            10..=13 => Op::Restart {
                pick: rng.next(),
                missed: Appends::draw(rng),
                during: Appends::draw(rng),
            },
            14 | 15 => Op::RestartRelay {
                missed: Appends::draw(rng),
            },
            16 => Op::Replace {
                missed: Appends::draw(rng),
            },
            17 | 18 => Op::Crash {
                before: Appends::draw(rng),
                settled: rng.below(2) == 0,
                after: Appends::draw(rng),
            },
            _ => Op::CrashDuringCatchUp {
                pick: rng.next(),
                // It misses at least one change, so it asks to catch up.
                missed: Appends {
                    a: rng.below(4),
                    b: 1 + rng.below(3),
                },
            },
        }
    }

    /// The same changes, without the disturbance: the reference run.
    fn reference(&self) -> Vec<Op> {
        let changes = match self {
            Op::Change(appends) => vec![*appends],
            Op::Subscribe { during, .. } => vec![*during],
            Op::Unsubscribe { after, .. } => vec![*after],
            Op::Restart { missed, during, .. } => vec![*missed, *during],
            Op::RestartRelay { missed } | Op::Replace { missed } => vec![*missed],
            Op::Crash { before, after, .. } => vec![*before, *after],
            Op::CrashDuringCatchUp { missed, .. } => vec![*missed],
        };
        changes.into_iter().map(Op::Change).collect()
    }
}

#[derive(Clone)]
struct MemberSpec {
    kind: Kind,
    inputs: Vec<Input>,
    record: Arc<Record>,
    /// Built by the factory, so it can be replaced.
    replaceable: bool,
    /// Present from the start, so the reference run has the same subscriber.
    initial: bool,
}

/// What one step disturbed.
enum Touched {
    Members(BTreeSet<u128>),
    Everything,
}

/// What a step started from, for its checks.
struct Mark {
    lens: BTreeMap<Origin, u64>,
    delivered: BTreeMap<u128, usize>,
    applied: BTreeMap<u128, usize>,
    checkpoints: BTreeMap<u128, BTreeMap<SourceProgressKey, u64>>,
    observed: BTreeMap<u128, usize>,
    catch_ups: usize,
}

struct World {
    seed: u64,
    capacity: usize,
    store: Arc<Kept>,
    a: Arc<ReplayLog>,
    b: Arc<ReplayLog>,
    members: BTreeMap<u128, MemberSpec>,
    factory: Arc<MemberFactory>,
    reaction: Arc<Record>,
    relayed: Arc<Record>,
    next_member: u128,
    runs: u64,
    step: usize,
    /// The checks of a crash step, run once the graph has reopened.
    pending: Option<Mark>,
    /// Changes of `A` in flight to the reaction at a crash: it keeps no
    /// progress, so the producer does not hold them for it.
    reaction_may_miss: BTreeSet<u64>,
    /// Subscribers a step disturbed, and whether the graph ever crashed.
    disturbed: BTreeSet<u128>,
}

fn every(origin: Origin, len: u64) -> Vec<(Origin, u64)> {
    (1..=len).map(|at| (origin, at)).collect()
}

impl World {
    fn new(seed: u64, capacity: usize) -> Self {
        let replaceable = Arc::new(Record::default());
        let mut members = BTreeMap::new();
        let mut add = |component: u128, kind: Kind, inputs: Vec<Input>, record: Arc<Record>| {
            members.insert(
                component,
                MemberSpec {
                    kind,
                    inputs,
                    record,
                    replaceable: component == REPLACEABLE,
                    initial: true,
                },
            );
        };
        // On `B`, which catches up from its history: a subscriber of the
        // re-reading `A` replaced while changes are made may miss one (an
        // open item of stage 8b).
        add(
            REPLACEABLE,
            Kind::Durable,
            vec![Input::B],
            replaceable.clone(),
        );
        let initial = [
            (Kind::Durable, vec![Input::A]),
            (Kind::Durable, vec![Input::B]),
            (Kind::Durable, vec![Input::A, Input::B]),
            (Kind::Durable, vec![Input::Relay]),
            (Kind::Memory, vec![Input::A]),
            (Kind::Memory, vec![Input::B]),
        ];
        let mut next = FIRST_MEMBER;
        for (kind, inputs) in initial {
            add(next, kind, inputs, Arc::new(Record::default()));
            next += 1;
        }
        Self {
            seed,
            capacity,
            store: Arc::new(Kept::default()),
            a: Arc::new(ReplayLog::default()),
            b: Arc::new(ReplayLog::default()),
            members,
            factory: MemberFactory::new(&replaceable),
            reaction: Arc::new(Record::default()),
            relayed: Arc::new(Record::default()),
            next_member: next + 0x40,
            runs: 0,
            step: 0,
            pending: None,
            reaction_may_miss: BTreeSet::new(),
            disturbed: BTreeSet::new(),
        }
    }

    fn pipe(&self) -> Box<dyn PipeProvider> {
        Box::new(crate::graph::BoundedPipeConfig {
            capacity: self.capacity,
        })
    }

    fn len(&self, origin: Origin) -> u64 {
        match origin {
            Origin::A => self.a.len(),
            Origin::B => self.b.len(),
        }
    }

    fn append(&self, appends: Appends) {
        if appends.a > 0 {
            self.a.append(appends.a);
        }
        if appends.b > 0 {
            self.b.append(appends.b);
        }
    }

    fn sources(&self) -> (SourceSetup, SourceSetup) {
        (
            SourceSetup::with_log(SOURCE, PROVIDER, self.a.clone(), Some(&self.store)),
            SourceSetup::with_log(SOURCE_B, PROVIDER_B, self.b.clone(), Some(&self.store))
                .ruled(false),
        )
    }

    fn build(&self, a: &SourceSetup, b: &SourceSetup) -> Graph {
        let mut builder = b.add(
            a.add(Graph::builder(GRAPH), Answer::Reread),
            Answer::History,
        );
        builder = builder
            .transformer(name("relay"), Box::new(Relay::new()))
            .bind_stream(Endpoint::new(id(RELAY), port("out")), stream("relay/out"))
            .connect(edge(SOURCE, RELAY), self.pipe())
            .reaction(
                name("reaction"),
                Box::new(Observer::new(
                    REACTION,
                    &self.reaction,
                    ComponentRecovery::default(),
                )),
            )
            .connect(edge(SOURCE, REACTION), self.pipe())
            .reaction(
                name("relayed-memory"),
                Box::new(Observer::new(
                    RELAYED_MEMORY,
                    &self.relayed,
                    ComponentRecovery::default()
                        .with_volatile_input_progress(subscriber(RELAYED_MEMORY)),
                )),
            )
            .connect(edge(RELAY, RELAYED_MEMORY), self.pipe());
        for (component, spec) in &self.members {
            let label = name(&format!("member-{component:x}"));
            builder = if spec.replaceable {
                builder.component(label, self.factory.specification(), self.factory.clone())
            } else {
                builder.reaction(
                    label,
                    Box::new(
                        Member::new(*component, spec.kind, &spec.record)
                            .relayed(spec.inputs == [Input::Relay]),
                    ),
                )
            };
            for input in &spec.inputs {
                builder = builder.connect(edge(input.producer(), *component), self.pipe());
            }
        }
        builder.build().expect("graph")
    }

    fn context(&self, what: &str) -> String {
        format!("seed {} step {}: {what}", self.seed, self.step)
    }

    fn mark(&self) -> Mark {
        let mut mark = Mark {
            lens: BTreeMap::from([(Origin::A, self.a.len()), (Origin::B, self.b.len())]),
            delivered: BTreeMap::new(),
            applied: BTreeMap::new(),
            checkpoints: BTreeMap::new(),
            observed: BTreeMap::new(),
            catch_ups: self.b.catch_ups().len(),
        };
        for (component, spec) in &self.members {
            let kept = spec.record.get();
            mark.delivered.insert(*component, kept.delivered.len());
            mark.applied.insert(*component, kept.applied.len());
            mark.checkpoints.insert(*component, kept.checkpoints);
        }
        for (component, record) in [(REACTION, &self.reaction), (RELAYED_MEMORY, &self.relayed)] {
            mark.observed
                .insert(component, record.get().delivered.len());
        }
        mark
    }

    /// Waits until every subscriber holds every change and none has failed.
    async fn settle(&self, control: &GraphControl) {
        let done = || {
            for (component, spec) in &self.members {
                if let Some(failure) = failure_of(control, *component) {
                    panic!(
                        "{}",
                        self.context(&format!("member {component:x} failed: {failure}"))
                    );
                }
                let kept = spec.record.get();
                for input in &spec.inputs {
                    let len = self.len(input.origin());
                    if kept.checkpoints.get(&input.key()).copied().unwrap_or(0) != len {
                        return false;
                    }
                    let rows: Vec<_> = kept
                        .rows
                        .iter()
                        .filter(|(origin, _)| *origin == input.origin())
                        .copied()
                        .collect();
                    if rows != every(input.origin(), len) {
                        return false;
                    }
                }
            }
            for component in [REACTION, RELAYED_MEMORY, RELAY, SOURCE, SOURCE_B] {
                if let Some(failure) = failure_of(control, component) {
                    panic!(
                        "{}",
                        self.context(&format!("{component:x} failed: {failure}"))
                    );
                }
            }
            self.relayed.get().rows.len() as u64 == self.a.len() && self.reaction_complete()
        };
        if tokio::time::timeout(Duration::from_secs(20), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .is_err()
        {
            let mut states = Vec::new();
            for (component, spec) in &self.members {
                let kept = spec.record.get();
                states.push(format!(
                    "{component:x} {:?} {:?}: checkpoints {:?}, rows {}, failures {:?}",
                    spec.kind,
                    spec.inputs,
                    kept.checkpoints,
                    kept.rows.len(),
                    kept.failures
                ));
            }
            for (label, record) in [("reaction", &self.reaction), ("relayed", &self.relayed)] {
                states.push(format!("{label}: rows {}", record.get().rows.len()));
            }
            panic!(
                "{}",
                self.context(&format!(
                    "timed out settling at A={} B={}: {states:#?}",
                    self.a.len(),
                    self.b.len()
                ))
            );
        }
    }

    /// Whether the reaction holds every change of `A`, except those it may
    /// have lost in flight at a crash.
    fn reaction_complete(&self) -> bool {
        let rows = self.reaction.get().rows;
        (1..=self.a.len())
            .all(|at| rows.contains(&(Origin::A, at)) || self.reaction_may_miss.contains(&at))
    }

    /// The checks after every step.
    fn check(&self, mark: &Mark, touched: &Touched) {
        for (component, spec) in &self.members {
            self.check_member(*component, spec, mark, touched);
        }
        for (component, record) in [(REACTION, &self.reaction), (RELAYED_MEMORY, &self.relayed)] {
            let kept = record.get();
            let what = self.context(&format!("observer {component:x}"));
            // Within one run, each receives every change once, in order;
            // after a crash it may receive changes again, never lose one.
            let mut last: Option<(u64, u64, u64)> = None;
            for delivery in &kept.delivered {
                if let Some((run, at, sequence)) = last {
                    if run == delivery.run {
                        assert!(delivery.at == at + 1, "{what}: {:?}", kept.delivered);
                        assert!(delivery.sequence > sequence, "{what}: numbering");
                    }
                }
                last = Some((delivery.run, delivery.at, delivery.sequence));
            }
            if component == REACTION {
                assert!(self.reaction_complete(), "{what}: lost a change");
            } else {
                assert_eq!(
                    kept.rows.iter().copied().collect::<Vec<_>>(),
                    every(Origin::A, self.a.len()),
                    "{what}"
                );
            }
            let undisturbed = match touched {
                Touched::Everything => false,
                Touched::Members(members) => !members.contains(&component),
            };
            if undisturbed {
                let new: Vec<_> = kept.delivered[mark.observed[&component]..]
                    .iter()
                    .map(|delivery| delivery.at)
                    .collect();
                assert_eq!(
                    new,
                    range(mark.lens[&Origin::A] + 1..=self.a.len()),
                    "{what}: an undisturbed subscriber gets exactly the new changes"
                );
            }
        }
        assert_eq!(
            self.a.starts(),
            self.runs + 1,
            "{}",
            self.context("A restarted")
        );
        assert_eq!(
            self.b.starts(),
            self.runs + 1,
            "{}",
            self.context("B restarted")
        );
    }

    fn check_member(&self, component: u128, spec: &MemberSpec, mark: &Mark, touched: &Touched) {
        let kept = spec.record.get();
        let what = self.context(&format!(
            "member {component:x} ({:?} on {:?})",
            spec.kind, spec.inputs
        ));
        // A start a crash interrupted may fail; nothing else may.
        let failures: Vec<_> = kept
            .failures
            .iter()
            .filter(|(run, _)| *run == self.runs)
            .collect();
        assert!(failures.is_empty(), "{what}: {failures:?}");
        // A durable subscriber applies every change exactly once over its
        // whole life; a memory one over its current start.
        let since_epoch = match spec.kind {
            Kind::Durable => 0,
            Kind::Memory => kept.epoch,
        };
        for input in &spec.inputs {
            let key = input.key();
            let origin = input.origin();
            let applied: Vec<u64> = kept
                .applied
                .iter()
                .filter(|applied| applied.epoch >= since_epoch && applied.key == key)
                .map(|applied| applied.at)
                .collect();
            assert!(
                applied.windows(2).all(|pair| pair[0] + 1 == pair[1]),
                "{what}: {key:?} applied out of order or with a gap: {applied:?}"
            );
            let snapshot: BTreeSet<u64> = kept
                .snapshots
                .iter()
                .filter(|(epoch, from, _)| *epoch >= since_epoch && *from == origin)
                .map(|(_, _, at)| *at)
                .collect();
            let mut all: Vec<u64> = snapshot.iter().copied().collect();
            assert!(
                applied.iter().all(|at| !snapshot.contains(at)),
                "{what}: {key:?} applied a change its snapshot already had"
            );
            all.extend(&applied);
            all.sort_unstable();
            assert_eq!(
                all,
                range(1..=self.len(origin)),
                "{what}: {key:?} every change exactly once"
            );
        }
        // Each producer's numbering increases on every edge, across restarts
        // of the subscriber and of the producer.
        let mut last: BTreeMap<(&StreamId, u64), u64> = BTreeMap::new();
        for delivery in &kept.delivered {
            // The relay keeps no numbering across a crash.
            let run = if delivery.stream == stream("relay/out") {
                delivery.run
            } else {
                0
            };
            if let Some(previous) = last.insert((&delivery.stream, run), delivery.sequence) {
                assert!(
                    delivery.sequence > previous,
                    "{what}: {} numbered {} after {previous}",
                    delivery.stream,
                    delivery.sequence
                );
            }
        }
        // On an edge with an ordering rule, nothing reaches one start of an
        // instance twice in one run.
        let mut seen: BTreeMap<(u64, u64, u64, &SourceProgressKey), u64> = BTreeMap::new();
        for delivery in &kept.delivered {
            if origin_of(&delivery.key) != Origin::A {
                continue;
            }
            if let Some(previous) = seen.insert(
                (
                    delivery.run,
                    delivery.instance,
                    delivery.epoch,
                    &delivery.key,
                ),
                delivery.at,
            ) {
                assert!(
                    delivery.at > previous,
                    "{what}: {:?} delivered {} after {previous}",
                    delivery.key,
                    delivery.at
                );
            }
        }
        let undisturbed = match touched {
            Touched::Everything => false,
            Touched::Members(members) => !members.contains(&component),
        };
        let Some(&from) = mark.delivered.get(&component) else {
            return;
        };
        if undisturbed {
            // An undisturbed subscriber received exactly the new changes,
            // whatever its siblings did.
            for input in &spec.inputs {
                let key = input.key();
                let origin = input.origin();
                // Changes its own snapshot covered may still arrive live.
                let covered = kept
                    .watermarks
                    .get(&(kept.epoch, origin))
                    .copied()
                    .unwrap_or(0);
                let new: Vec<u64> = kept.delivered[from..]
                    .iter()
                    .filter(|delivery| delivery.key == key && delivery.at > covered)
                    .map(|delivery| delivery.at)
                    .collect();
                assert_eq!(
                    new,
                    range(mark.lens[&origin].max(covered) + 1..=self.len(origin)),
                    "{what}: {key:?} an undisturbed subscriber gets exactly the new changes"
                );
            }
        } else if spec.kind == Kind::Durable {
            // A returning durable subscriber applies exactly what it missed.
            let saved = &mark.checkpoints[&component];
            let applied = &kept.applied[mark.applied[&component]..];
            for input in &spec.inputs {
                let key = input.key();
                let after = saved.get(&key).copied().unwrap_or(0);
                let new: Vec<u64> = applied
                    .iter()
                    .filter(|applied| applied.key == key)
                    .map(|applied| applied.at)
                    .collect();
                assert_eq!(
                    new,
                    range(after + 1..=self.len(input.origin())),
                    "{what}: {key:?} catch-up from its saved position {after}"
                );
            }
        }
    }

    fn pick(&self, pick: u64, filter: impl Fn(&u128, &MemberSpec) -> bool) -> Option<u128> {
        let candidates: Vec<u128> = self
            .members
            .iter()
            .filter(|(component, spec)| filter(component, spec))
            .map(|(component, _)| *component)
            .collect();
        (!candidates.is_empty()).then(|| candidates[(pick % candidates.len() as u64) as usize])
    }

    /// Runs one graph activation until a crash or the end; returns whether it
    /// crashed, and the catch-up hold to release before reopening.
    async fn drive(
        &mut self,
        control: &GraphControl,
        a: &SourceSetup,
        b: &SourceSetup,
        ops: &mut std::collections::VecDeque<Op>,
    ) -> bool {
        running(control).await;
        // After a reopen the producers send again from their recorded
        // positions; let that drain before the next step.
        eventually(
            &self.context("the producers to read to their heads"),
            || self.a.cursor() == self.a.len() && self.b.cursor() == self.b.len(),
        )
        .await;
        tokio::time::sleep(SAVE_INTERVAL * 5).await;
        self.settle(control).await;
        if let Some(mark) = self.pending.take() {
            self.check(&mark, &Touched::Everything);
        }
        while let Some(op) = ops.pop_front() {
            self.step += 1;
            eprintln!("{}", self.context(&format!("{op:?}")));
            let mark = self.mark();
            let touched = match op {
                Op::Change(appends) => {
                    self.append(appends);
                    Touched::Members(BTreeSet::new())
                }
                Op::Subscribe {
                    kind,
                    input,
                    during,
                } => {
                    let component = self.next_member;
                    self.next_member += 1;
                    let record = Arc::new(Record::default());
                    record.with(|kept| kept.run = self.runs);
                    self.members.insert(
                        component,
                        MemberSpec {
                            kind,
                            inputs: vec![input],
                            record: record.clone(),
                            replaceable: false,
                            initial: false,
                        },
                    );
                    let handle = control
                        .add_component(
                            ComponentAddition::new(
                            name(&format!("member-{component:x}")),
                            ConstructedComponent::reaction(Box::new(Member::new(
                                component, kind, &record,
                            ))),
                        )
                        // It starts once its edge, and with it its snapshot
                        // lane, is bound.
                        .auto_start(false),
                        )
                        .await
                        .expect("add subscriber");
                    handle.wait_created().await.expect("created");
                    loop {
                        match control
                            .connect(
                                edge(input.producer(), component),
                                self.pipe(),
                                RelationshipPolicy::default(),
                            )
                            .await
                        {
                            Err(GraphError::StaleGeneration | GraphError::OperationInProgress) => {
                                tokio::task::yield_now().await
                            }
                            result => {
                                result
                                    .expect("connect")
                                    .ensure_committed()
                                    .expect("committed");
                                break;
                            }
                        }
                    }
                    let (started, ()) = tokio::join!(handle.start(), async {
                        self.append(during);
                    });
                    if let Err(error) = started {
                        panic!(
                            "{}",
                            self.context(&format!(
                                "starting {component:x} failed: {error:?}; {:?}",
                                failure_of(control, component)
                            ))
                        );
                    }
                    Touched::Members(BTreeSet::from([component]))
                }
                Op::Unsubscribe { pick, after } => {
                    if let Some(component) = self.pick(pick, |_, spec| !spec.replaceable) {
                        let preview = control
                            .preview(
                                control.desired_snapshot().revision,
                                vec![DesiredMutation::RemoveComponents {
                                    selection: GraphSelection::Exact(vec![id(component)]),
                                    policy: RemovalPolicy::Cascade,
                                }],
                            )
                            .await
                            .expect("preview");
                        control
                            .reconcile(preview, TopologyBindings::default())
                            .await
                            .expect("unsubscribe")
                            .ensure_committed()
                            .expect("committed");
                        let spec = self.members.remove(&component).expect("member");
                        for input in &spec.inputs {
                            let view = match input {
                                Input::B => &b.view,
                                Input::A | Input::Relay => &a.view,
                            };
                            eventually("the producer's view to release the subscriber", || {
                                !view.subscriber_ids().contains(&id(component))
                            })
                            .await;
                        }
                    }
                    self.append(after);
                    Touched::Members(BTreeSet::new())
                }
                Op::Restart {
                    pick,
                    missed,
                    during,
                } => {
                    let component = self.pick(pick, |_, spec| {
                        !spec.inputs.contains(&Input::Relay) || spec.kind == Kind::Durable
                    });
                    if let Some(component) = component {
                        stop(control, component).await;
                    }
                    self.append(missed);
                    if let Some(component) = component {
                        // Its siblings keep receiving while it is stopped.
                        self.settle_except(control, component).await;
                        let handle = control
                            .component_handle_by_id(&id(component))
                            .expect("handle");
                        let (started, ()) = tokio::join!(handle.start(), async {
                            self.append(during);
                        });
                        started.expect("restart subscriber");
                    } else {
                        self.append(during);
                    }
                    Touched::Members(component.into_iter().collect())
                }
                Op::RestartRelay { missed } => {
                    stop(control, RELAY).await;
                    self.append(missed);
                    start(control, &[RELAY]).await;
                    Touched::Members(
                        self.members
                            .iter()
                            .filter(|(_, spec)| spec.inputs.contains(&Input::Relay))
                            .map(|(component, _)| *component)
                            .chain([RELAYED_MEMORY])
                            .collect(),
                    )
                }
                Op::Replace { missed } => {
                    self.replace(control, missed).await;
                    Touched::Members(BTreeSet::from([REPLACEABLE]))
                }
                Op::Crash {
                    before,
                    settled,
                    after,
                } => {
                    self.append(before);
                    if settled {
                        self.settle(control).await;
                    } else {
                        self.reaction_may_miss
                            .extend(mark.lens[&Origin::A] + 1..=self.a.len());
                    }
                    control.cancel();
                    ops.push_front(Op::Change(after));
                    self.pending = Some(mark);
                    return true;
                }
                Op::CrashDuringCatchUp { pick, missed } => {
                    // Only subscribers of `B` alone: a subscriber of the
                    // re-reading `A` that returns in a new process is not
                    // caught up (an open item of stage 8b).
                    let Some(component) = self.pick(pick, |_, spec| {
                        spec.kind == Kind::Durable && spec.inputs == [Input::B]
                    }) else {
                        self.append(missed);
                        self.settle(control).await;
                        control.cancel();
                        self.pending = Some(mark);
                        return true;
                    };
                    self.disturbed.insert(component);
                    stop(control, component).await;
                    self.append(missed);
                    self.settle_except(control, component).await;
                    let asked = self.b.catch_ups().len();
                    let _hold = self.b.hold_catch_ups();
                    let handle = control
                        .component_handle_by_id(&id(component))
                        .expect("handle");
                    let restart = handle.start();
                    tokio::pin!(restart);
                    tokio::select! {
                        result = &mut restart => panic!(
                            "{}",
                            self.context(&format!("catch-up was not held: {result:?}"))
                        ),
                        () = eventually("the catch-up to begin", || {
                            self.b.catch_ups().len() > asked
                        }) => {}
                    }
                    control.cancel();
                    self.pending = Some(mark);
                    return true;
                }
            };
            if let Touched::Members(members) = &touched {
                self.disturbed.extend(members);
            }
            self.settle(control).await;
            self.check(&mark, &touched);
            if let Op::Restart { .. } = op {
                self.check_catch_up(&mark, &touched);
            }
        }
        control.cancel();
        false
    }

    /// A durable subscriber of `B` that returned asked its provider to catch
    /// it up from exactly its saved position.
    fn check_catch_up(&self, mark: &Mark, touched: &Touched) {
        let Touched::Members(members) = touched else {
            return;
        };
        for component in members {
            let Some(spec) = self.members.get(component) else {
                continue;
            };
            if spec.kind != Kind::Durable || !spec.inputs.contains(&Input::B) {
                continue;
            }
            let saved = mark.checkpoints[component]
                .get(&Input::B.key())
                .copied()
                .unwrap_or(0);
            let asked = self.b.catch_ups()[mark.catch_ups..].to_vec();
            assert!(
                asked.contains(&saved),
                "{}",
                self.context(&format!(
                    "member {component:x} saved {saved} but catch-ups asked {asked:?}"
                ))
            );
        }
    }

    /// Waits until every subscriber except `stopped` holds every change.
    async fn settle_except(&self, control: &GraphControl, stopped: u128) {
        let spec = self.members.get(&stopped).cloned();
        let others: Vec<_> = self
            .members
            .iter()
            .filter(|(component, _)| **component != stopped)
            .map(|(component, spec)| (*component, spec.clone()))
            .collect();
        eventually(&self.context("the running subscribers"), || {
            others.iter().all(|(component, spec)| {
                failure_of(control, *component).is_none()
                    && spec.inputs.iter().all(|input| {
                        spec.record
                            .get()
                            .checkpoints
                            .get(&input.key())
                            .copied()
                            .unwrap_or(0)
                            == self.len(input.origin())
                    })
            })
        })
        .await;
        drop(spec);
    }

    async fn replace(&mut self, control: &GraphControl, missed: Appends) {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *self.factory.gate.lock().expect("gate") = Some(gate.clone());
        let desired = control
            .desired_snapshot()
            .select(GraphSelection::Exact(vec![id(REPLACEABLE)]))
            .expect("select")
            .components
            .into_iter()
            .find(|node| node.descriptor.id() == &id(REPLACEABLE))
            .expect("replaceable");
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
            .register(self.factory.clone() as Arc<dyn ComponentFactory>)
            .expect("factory");
        let replace = control.reconcile(preview, bindings);
        tokio::pin!(replace);
        let during = async {
            eventually("the old instance to stop", || {
                control.observed().components[&id(REPLACEABLE)].lifecycle
                    != crate::graph::ComponentLifecycle::Running
            })
            .await;
            self.append(missed);
            gate.add_permits(1);
        };
        let (replaced, ()) = tokio::join!(&mut replace, during);
        replaced
            .expect("replace")
            .ensure_committed()
            .expect("committed");
        start(control, &[REPLACEABLE]).await;
    }

    /// Runs `ops` from a fresh store and returns each initial subscriber's
    /// record.
    async fn run(mut self, ops: Vec<Op>) -> Self {
        let mut ops: std::collections::VecDeque<Op> = ops.into();
        loop {
            let (a, b) = self.sources();
            let mut graph = self.build(&a, &b);
            let run = graph.start().expect("run");
            let control = run.control();
            let (result, crashed) = tokio::join!(run, self.drive(&control, &a, &b, &mut ops));
            assert!(
                matches!(result, Err(GraphError::Cancelled)),
                "{}",
                self.context(&format!("{result:?}"))
            );
            drop(graph);
            self.b.release_catch_ups();
            if !crashed {
                return self;
            }
            self.runs += 1;
            for record in self
                .members
                .values()
                .map(|spec| &spec.record)
                .chain([&self.reaction, &self.relayed])
            {
                record.with(|kept| kept.run += 1);
            }
        }
    }
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .map(|value| {
            value
                .parse()
                .unwrap_or_else(|_| panic!("{name} must be a number"))
        })
        .unwrap_or(default)
}

async fn scenario(seed: u64) {
    let mut rng = Rng(seed);
    let steps = setting("DRASI_SUBSCRIPTION_STEPS", 12);
    let capacity = 1 + rng.below(3) as usize;
    // Every subscriber has a saved position before the first disturbance: a
    // relay restarted before anything reached it is an open item.
    let ops: Vec<Op> = std::iter::once(Op::Change(Appends { a: 1, b: 1 }))
        .chain((0..steps).map(|_| Op::draw(&mut rng)))
        .collect();
    let reference_ops: Vec<Op> = ops.iter().flat_map(Op::reference).collect();
    let reference = World::new(seed, capacity).run(reference_ops).await;
    let disturbed = World::new(seed, capacity).run(ops).await;
    assert_eq!(disturbed.a.len(), reference.a.len());
    assert_eq!(disturbed.b.len(), reference.b.len());
    // Every subscriber present from the start holds what its copy in the
    // reference run holds.
    for (component, spec) in disturbed.members.iter().filter(|(_, spec)| spec.initial) {
        let copy = &reference.members[component];
        assert_eq!(
            spec.record.get().rows,
            copy.record.get().rows,
            "seed {seed}: member {component:x} differs from the reference run"
        );
    }
    if disturbed.runs == 0 {
        assert_eq!(disturbed.reaction.get().rows, reference.reaction.get().rows);
        assert_eq!(disturbed.relayed.get().rows, reference.relayed.get().rows);
        // A subscriber no step disturbed received what the reference run's
        // copy received, change for change on each input (no order is
        // promised across inputs).
        let received = |record: &Record| -> BTreeMap<SourceProgressKey, Vec<u64>> {
            let mut received: BTreeMap<_, Vec<_>> = BTreeMap::new();
            for delivery in record.get().delivered {
                received.entry(delivery.key).or_default().push(delivery.at);
            }
            received
        };
        for (component, spec) in disturbed
            .members
            .iter()
            .filter(|(component, spec)| spec.initial && !disturbed.disturbed.contains(component))
        {
            assert_eq!(
                received(&spec.record),
                received(&reference.members[component].record),
                "seed {seed}: member {component:x} received other changes than in the reference run"
            );
        }
        if !disturbed.disturbed.contains(&REACTION) {
            assert_eq!(received(&disturbed.reaction), received(&reference.reaction));
        }
        if !disturbed.disturbed.contains(&RELAYED_MEMORY) {
            assert_eq!(received(&disturbed.relayed), received(&reference.relayed));
        }
    }
}

async fn every_seed(flavor: &str) {
    let first = setting("DRASI_SUBSCRIPTION_SEED", 1);
    let count = setting("DRASI_SUBSCRIPTION_SEEDS", 20);
    for seed in first..first + count {
        let outcome = std::panic::AssertUnwindSafe(tokio::time::timeout(
            Duration::from_secs(120),
            scenario(seed),
        ))
        .catch_unwind()
        .await;
        let rerun = format!(
            "rerun with DRASI_SUBSCRIPTION_SEED={seed} DRASI_SUBSCRIPTION_SEEDS=1 ({flavor})"
        );
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(_)) => panic!("seed {seed} timed out; {rerun}"),
            Err(panic) => {
                eprintln!("seed {seed} failed; {rerun}");
                std::panic::resume_unwind(panic);
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn random_subscription_changes_leave_every_other_subscriber_exact_current_thread() {
    every_seed("current_thread").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn random_subscription_changes_leave_every_other_subscriber_exact_multi_thread() {
    every_seed("multi_thread").await;
}
