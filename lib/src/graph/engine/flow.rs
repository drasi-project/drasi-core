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
        consumer: edge.to.component.clone(),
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
        NodeObject::Transformer(transformer) => transformer
            .bind_output_destinations(&bindings)
            .await
            .map_err(|error| component_error(node, "bind output destinations", error)),
        _ => Err(topology(
            "output destination tracking requires a transformer",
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
}

impl FlowProgress {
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
