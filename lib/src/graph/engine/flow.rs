// Copyright 2026 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The data flow between nodes: incoming and outgoing pipes, output bindings and admission channels.

use super::*;

pub(super) struct PipeGuard(pub(super) BTreeMap<usize, Arc<dyn PipeControl>>);

impl Drop for PipeGuard {
    fn drop(&mut self) {
        for control in self.0.values() {
            control.cancel();
        }
    }
}

pub(super) async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|value| *value).await;
}

/// Resolves once a terminal stop releases the sends of this quiescing node.
pub(super) async fn sends_released(
    quiesce: &mut watch::Receiver<bool>,
    released: &std::sync::atomic::AtomicBool,
) {
    if quiesce
        .wait_for(|value| *value && released.load(Ordering::Acquire))
        .await
        .is_err()
    {
        std::future::pending::<()>().await;
    }
}

pub(super) struct Incoming {
    pub(super) edge: usize,
    pub(super) queue_id: Arc<str>,
    pub(super) producer: super::super::ProducerBoundary,
    pub(super) port: PortId,
    pub(super) receiver: Box<dyn EnvelopeReceiver>,
    pub(super) acknowledgement_required: bool,
    pub(super) pending: Option<PendingInput>,
    pub(super) exhausted: bool,
    pub(super) progress: Arc<FlowProgress>,
    pub(super) delivery: Option<Arc<edge_delivery::EdgeDelivery>>,
}

pub(super) struct Outgoing {
    pub(super) edge: usize,
    pub(super) port: PortId,
    pub(super) sender: Arc<dyn EnvelopeSender>,
    pub(super) progress: Arc<FlowProgress>,
    pub(super) multicast: Option<ResourceId>,
    pub(super) admission_channel: Option<Arc<super::super::QosChannel>>,
    pub(super) destination: Option<Arc<super::super::OutputDestination>>,
    pub(super) queue_id: Arc<str>,
    /// Switch and repeat filter of a volatile edge; durable pipes have none.
    pub(super) delivery: Option<Arc<edge_delivery::EdgeDelivery>>,
    /// A durable edge's member of its producer's port view.
    pub(super) journal: Option<Arc<port_progress::JournalMember>>,
}

/// The persistent `qos` channels each output port of `producer` reaches: on
/// its own edges, or behind the stateless relays it feeds, whose journaled
/// entries carry its marker in their history.
pub(super) type ReachedChannels = BTreeMap<PortId, Vec<Arc<crate::graph::QosChannel>>>;

impl Graph {
    pub(super) fn reached_channels(&self, node: &NodeSnapshot) -> ReachedChannels {
        let mut reached = ReachedChannels::new();
        for port in node.output_streams.keys() {
            let mut channels = Vec::new();
            let mut visited = BTreeSet::new();
            let mut pending = vec![(node.descriptor.id().clone(), Some(port.clone()))];
            while let Some((component, port)) = pending.pop() {
                if !visited.insert((component.clone(), port.clone())) {
                    continue;
                }
                for edge in self.edges.values().filter(|edge| {
                    edge.definition.from.component == component
                        && port
                            .as_ref()
                            .is_none_or(|port| &edge.definition.from.port == port)
                }) {
                    if let DesiredPipe::Qos(config) = &edge.pipe {
                        if let Some(channel) = self
                            .resource_handles
                            .get(&config.resource)
                            .and_then(|handle| handle.get::<crate::graph::QosChannel>().ok())
                        {
                            channels.push(channel);
                        }
                    }
                    let target = &edge.definition.to.component;
                    if self.ids.get(target).is_some_and(|index| {
                        crate::graph::ProducerBoundary::of(&self.nodes[*index])
                            == crate::graph::ProducerBoundary::Relay
                            && self.nodes[*index].role == ComponentRole::ContinuousModel
                    }) {
                        pending.push((target.clone(), None));
                    }
                }
            }
            reached.insert(port.clone(), channels);
        }
        reached
    }
}

/// Assigns each output port of a component object that has none its
/// incarnation ([`super::output_durability`]). The graph keeps a restartable
/// output's incarnation from its first start in the producer's persistent
/// progress (its port view's store), and assigns a new one when that
/// progress is lost; a producer that claims to keep its progress but binds
/// none persistent is refused. A producer that keeps its own durable
/// identity uses the assignment only when it has none stored with its data.
/// Any other output gets a new one above the highest the persistent
/// channels it reaches recorded for it (`reached`), so a restarted
/// producer's new numbering follows what they and their subscribers hold.
pub(super) async fn assign_output_incarnations(
    node: &NodeSnapshot,
    declaration: Option<&drasi_contracts::InstanceDeclaration>,
    incarnations: &mut BTreeMap<PortId, u64>,
    reached: &ReachedChannels,
    port_view: Option<&port_progress::PortView>,
) -> anyhow::Result<()> {
    for (port, stream) in &node.output_streams {
        if incarnations.contains_key(port) {
            continue;
        }
        let mut floor = 0;
        for channel in reached.get(port).into_iter().flatten() {
            floor = floor.max(channel.recorded_incarnation(stream).await?);
        }
        let incarnation = match super::output_durability(node, declaration, port)? {
            super::OutputDurability::KeptByGraph => {
                let kept = match port_view {
                    Some(view) => {
                        view.durable_incarnation(stream, || {
                            crate::graph::incarnations::assign(floor)
                        })
                        .await?
                    }
                    None => None,
                };
                kept.ok_or_else(|| {
                    anyhow::anyhow!(
                        concat!(
                            "output {} ({}) of {} provides restartableOutput and its component ",
                            "persistence, but it keeps no persistent progress, so the graph has ",
                            "nowhere to keep its incarnation: bind persistent progress, or do ",
                            "not claim a durable output"
                        ),
                        port,
                        stream,
                        node.descriptor.id()
                    )
                })?
            }
            super::OutputDurability::Volatile | super::OutputDurability::KeptByProducer => {
                crate::graph::incarnations::assign(floor)
            }
        };
        incarnations.insert(port.clone(), incarnation);
    }
    Ok(())
}

/// The output streams of the producers whose connection to `subscriber`
/// provides `persistence`.
pub(super) fn persistent_connections(
    snapshot: &GraphSnapshot,
    subscriber: &ComponentId,
) -> BTreeSet<StreamId> {
    snapshot
        .edges
        .iter()
        .filter(|edge| &edge.definition.to.component == subscriber)
        .filter(|edge| {
            drasi_contracts::connection_provides(
                &drasi_contracts::InstanceClaims::default(),
                &edge.definition.from.port,
                &edge.capabilities,
            )
            .contains(&drasi_contracts::Capability::Persistence)
        })
        .filter_map(|edge| {
            snapshot
                .nodes
                .iter()
                .find(|node| node.descriptor.id() == &edge.definition.from.component)
                .and_then(|node| node.output_streams.get(&edge.definition.from.port))
                .cloned()
        })
        .collect()
}

pub(super) fn output_destination(
    edge: &EdgeDefinition,
    pipe: &DesiredPipe,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> anyhow::Result<Option<Arc<super::super::OutputDestination>>> {
    let DesiredPipe::Qos(config) = pipe else {
        return Ok(None);
    };
    let channel = resources
        .get(&config.resource)
        .ok_or_else(|| anyhow::anyhow!("output channel resource is missing"))?
        .get::<super::super::QosChannel>()?;
    let Some(journal) = channel.output_journal_identity() else {
        return Ok(None);
    };
    Ok(Some(Arc::new(super::super::OutputDestination {
        output: edge.from.port.clone(),
        component: edge.to.component.clone(),
        input: edge.to.port.clone(),
        journal,
        subscriber: config.subscriber.clone(),
    })))
}

pub(super) fn validate_output_bindings(
    state: &crate::graph::output::bindings::OutputBindingState,
    node: &NodeSnapshot,
    edges: &[EdgeSnapshot],
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    if edges.iter().any(|edge| {
        &edge.definition.from.component == node.descriptor.id()
            && matches!(&edge.pipe, DesiredPipe::Qos(config) if !resources.contains_key(&config.resource))
    }) {
        return state.validate_unresolved()
            .map_err(|error| component_error(node, "validate unresolved output destinations", error.into()));
    }
    let bindings = output_bindings(node, edges, resources)?;
    state
        .validate(&bindings)
        .map_err(|error| component_error(node, "validate output destinations", error.into()))
}

pub(super) fn output_bindings(
    node: &NodeSnapshot,
    edges: &[EdgeSnapshot],
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<super::super::OutputBindings> {
    let result = (|| {
        let destinations = edges
            .iter()
            .filter(|edge| &edge.definition.from.component == node.descriptor.id())
            .filter_map(|edge| {
                output_destination(&edge.definition, &edge.pipe, resources).transpose()
            })
            .take(crate::graph::output::bindings::MAX_DESTINATIONS + 1)
            .map(|destination| destination.map(|destination| (*destination).clone()))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut bindings = super::super::OutputBindings::try_new(destinations)?;
        for edge in edges
            .iter()
            .filter(|edge| &edge.definition.from.component == node.descriptor.id())
        {
            if let DesiredPipe::Qos(config) = &edge.pipe {
                let channel = resources
                    .get(&config.resource)
                    .ok_or_else(|| anyhow::anyhow!("output channel resource is missing"))?
                    .get::<super::super::QosChannel>()?;
                bindings.attach_shared(&edge.definition.from.port, &channel)?;
            }
        }
        Ok(bindings)
    })();
    result.map_err(|error| component_error(node, "validate output destinations", error))
}

/// Supply an opted-in component with the graph's declared incoming bindings.
pub(super) async fn bind_inputs(
    component: &mut NodeObject,
    node: &NodeSnapshot,
    snapshot: &GraphSnapshot,
) -> GraphResult<()> {
    if !component.binds_inputs() {
        return Ok(());
    }
    let bindings = specification::snapshot_input_bindings(snapshot, node.descriptor.id()).map_err(
        |endpoint| {
            component_error(
                node,
                "bind inputs",
                anyhow::anyhow!(
                    "input '{}:{}' has no declared output stream",
                    endpoint.component,
                    endpoint.port
                ),
            )
        },
    )?;
    component
        .bind_inputs(&bindings)
        .await
        .map_err(|error| component_error(node, "bind inputs", error))
}

pub(super) async fn bind_output_destinations(
    component: &mut NodeObject,
    node: &NodeSnapshot,
    outputs: &[Outgoing],
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<()> {
    if component.recovery_contract().output_bindings.is_none() {
        if outputs.iter().any(|output| {
            output
                .admission_channel
                .as_ref()
                .is_some_and(|channel| channel.is_shared())
        }) {
            return Err(topology(
                "shared QoS output requires a producer with transactional destination tracking",
            ));
        }
        return Ok(());
    }
    let bindings = bound_output_destinations(node, outputs, snapshot, resources)?;
    match component {
        NodeObject::ContinuousModel(model) => model
            .bind_output_destinations(&bindings)
            .await
            .map_err(|error| component_error(node, "bind output destinations", error)),
        _ => Err(topology(
            "output destination tracking requires a continuous model",
        )),
    }
}

pub(super) fn bound_output_destinations(
    node: &NodeSnapshot,
    outputs: &[Outgoing],
    snapshot: &GraphSnapshot,
    resources: &BTreeMap<ResourceId, ResourceHandle>,
) -> GraphResult<super::super::OutputBindings> {
    let mut bindings = super::super::OutputBindings::try_new(
        outputs
            .iter()
            .filter_map(|output| output.destination.as_deref().cloned()),
    )
    .map_err(|error| component_error(node, "bind output destinations", error.into()))?;
    for output in outputs {
        if let Some(channel) = &output.admission_channel {
            bindings
                .attach_shared(&output.port, channel)
                .map_err(|error| component_error(node, "bind shared output", error.into()))?;
        }
    }
    if bindings != output_bindings(node, &snapshot.edges, resources)? {
        return Err(component_error(
            node,
            "bind output destinations",
            super::super::OutputBindingError::Invalid(
                "a required output destination is not bound".into(),
            )
            .into(),
        ));
    }
    Ok(bindings)
}

pub(super) fn admission_channel(
    provider: &dyn PipeProvider,
    resources: &BTreeMap<ResourceId, super::super::ResourceHandle>,
) -> GraphResult<Option<Arc<super::super::QosChannel>>> {
    let Some(DesiredPipe::Qos(config)) = provider.specification() else {
        return Ok(None);
    };
    let resource = resources
        .get(&config.resource)
        .ok_or_else(|| GraphError::internal("QoS admission resource is missing"))?;
    resource
        .get::<super::super::QosChannel>()
        .map(Some)
        .map_err(|source| GraphError::ResourceCreation {
            resource: config.resource,
            source: source.into(),
        })
}

#[derive(Default)]
pub(super) struct FlowProgress {
    pub(super) in_flight: AtomicUsize,
    pub(super) notify: tokio::sync::Notify,
    handling: HandlingProgress,
}

/// The handling of what a producer sent on an edge whose producer confirms
/// each output only once its subscriber has handled it
/// ([`FlowProgress::confirm_on_handling`]). Only the producer sends on an
/// edge, and its subscriber takes the pipe's deliveries in order, so the
/// `n`th send is handled once `n` deliveries have finished.
#[derive(Default)]
struct HandlingProgress {
    confirms: std::sync::atomic::AtomicBool,
    sent: std::sync::atomic::AtomicU64,
    finished: std::sync::atomic::AtomicU64,
    changed: tokio::sync::Notify,
}

impl FlowProgress {
    /// The edge's producer confirms each output only once the subscriber
    /// has handled it. Set when the pipe is installed, before any delivery.
    pub(super) fn confirm_on_handling(&self) {
        self.handling.confirms.store(true, Ordering::Release);
    }

    /// Record one accepted send: on an edge that confirms on handling, the
    /// ticket [`Self::handled`] waits for.
    pub(super) fn sent(&self) -> Option<u64> {
        self.handling
            .confirms
            .load(Ordering::Acquire)
            .then(|| self.handling.sent.fetch_add(1, Ordering::AcqRel) + 1)
    }

    /// Completes once the subscriber has finished the delivery of `ticket`:
    /// handled it, or let it go with its instance.
    pub(super) async fn handled(&self, ticket: u64) {
        loop {
            let notified = self.handling.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.handling.finished.load(Ordering::Acquire) >= ticket {
                return;
            }
            notified.await;
        }
    }

    pub(super) async fn drained(&self, edge: usize, control: &dyn PipeControl) -> GraphResult<()> {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.in_flight.load(Ordering::Acquire) == 0
                && control
                    .is_idle()
                    .await
                    .map_err(|source| GraphError::Pipe { edge, source })?
            {
                return Ok(());
            }
            notified.await;
        }
    }
}

pub(super) struct DeliveryWork {
    pub(super) progress: Arc<FlowProgress>,
    pub(super) _activity: Option<crate::graph::pipe::feedback::Work>,
}

impl DeliveryWork {
    pub(super) fn new(progress: Arc<FlowProgress>) -> GraphResult<Self> {
        progress
            .in_flight
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                value.checked_add(1)
            })
            .map_err(|_| GraphError::internal("in-flight delivery counter exhausted"))?;
        progress.notify.notify_one();
        Ok(Self {
            progress,
            _activity: None,
        })
    }
}

impl Drop for DeliveryWork {
    fn drop(&mut self) {
        self.progress.in_flight.fetch_sub(1, Ordering::AcqRel);
        self.progress.notify.notify_one();
        let handling = &self.progress.handling;
        if handling.confirms.load(Ordering::Acquire) {
            handling.finished.fetch_add(1, Ordering::AcqRel);
            handling.changed.notify_waiters();
        }
    }
}

pub(super) struct PendingInput {
    pub(super) delivery: Delivery,
    pub(super) work: DeliveryWork,
}

pub(super) async fn receive(
    input: &mut Incoming,
) -> (&mut Incoming, std::result::Result<(), PipeError>) {
    let activity = crate::graph::pipe::feedback::Activity::current();
    let result = if input.pending.is_some() || input.exhausted {
        Ok(())
    } else {
        let (received, work) = if let Some(activity) = &activity {
            let (received, work) =
                Box::pin(activity.poll_work(false, input.receiver.receive())).await;
            (received, Some(work))
        } else {
            (input.receiver.receive().await, None)
        };
        match received {
            Ok(delivery) => {
                input.exhausted = delivery.is_none();
                let delivery = match (delivery, &input.delivery) {
                    (Some(delivery), Some(edge)) => match edge.receive(delivery) {
                        Ok(delivery) => Some(delivery),
                        Err(error) => return (input, Err(PipeError::Backend(error))),
                    },
                    (delivery, _) => delivery,
                };
                if let Some(delivery) = delivery {
                    match DeliveryWork::new(input.progress.clone()) {
                        Ok(mut delivery_work) => {
                            delivery_work._activity = work;
                            input.pending = Some(PendingInput {
                                delivery,
                                work: delivery_work,
                            });
                        }
                        Err(error) => return (input, Err(PipeError::Backend(error.into()))),
                    }
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    };
    (input, result)
}
