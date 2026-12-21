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

pub(in crate::graph) mod entities;
pub(in crate::graph) mod inventory;

use super::*;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use drasi_contracts::sync::MutexExt;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use entities::encode_entity_key as encode;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::watch;

/// The kind of the graph topology's own inspection node.
const TOPOLOGY_KIND: &str = "drasi.source/topology";

/// One coherent controller publication of a graph's desired and observed state.
///
/// Desired and observed state come from the same publication, never from
/// separately sampled watches.
#[derive(Debug, Clone)]
pub struct GraphInspection {
    /// The publication's sequence number, increasing by one per publication.
    pub sequence: u64,
    /// When the controller published it.
    pub timestamp: DateTime<Utc>,
    /// The desired topology.
    pub desired: Arc<GraphSnapshot>,
    /// The observed component, resource and binding state.
    pub observed: Arc<ObservedGraph>,
}

impl GraphInspection {
    /// Returns the component, resource, plugin version and family, and pipe
    /// entities of this publication.
    ///
    /// A plugin family disappears with its last represented version.
    pub fn topology(&self) -> GraphTopology {
        GraphTopology::new(&self.desired, &self.observed)
    }
}

struct History {
    sequence: u64,
    entries: VecDeque<Arc<GraphInspection>>,
}
struct InspectionState {
    latest: watch::Sender<Arc<GraphInspection>>,
    history: Mutex<History>,
    observers: Mutex<Vec<Weak<dyn PublicationObserver>>>,
}

/// Synchronous, read-only delivery at the publication boundary. Observers must
/// not call back into the controller or inspector while handling a publication.
pub(crate) trait PublicationObserver: Send + Sync {
    fn publish(&self, previous: &GraphInspection, current: &GraphInspection);
}

/// Read-only access to a graph's publications and their bounded history.
///
/// Snapshots have no live component or provider handles. The history keeps
/// the latest 256 publications.
#[derive(Clone)]
pub struct GraphInspector(Arc<InspectionState>);

impl GraphInspector {
    pub(super) fn new(desired: Arc<GraphSnapshot>, observed: Arc<ObservedGraph>) -> Self {
        let initial = Arc::new(GraphInspection {
            sequence: 0,
            timestamp: Utc::now(),
            desired,
            observed,
        });
        Self(Arc::new(InspectionState {
            latest: watch::channel(initial.clone()).0,
            history: Mutex::new(History {
                sequence: 0,
                entries: VecDeque::from([initial]),
            }),
            observers: Mutex::new(Vec::new()),
        }))
    }
    pub(crate) fn observe(&self, observer: &Arc<dyn PublicationObserver>) {
        self.0
            .observers
            .lock_recover()
            .push(Arc::downgrade(observer));
    }
    /// Returns the latest publication.
    pub fn snapshot(&self) -> Arc<GraphInspection> {
        self.0.latest.borrow().clone()
    }
    /// Returns the entities of the latest publication.
    pub fn topology(&self) -> GraphTopology {
        self.snapshot().topology()
    }
    /// Returns a receiver of the latest publication.
    ///
    /// It holds only the latest value: a slow reader skips publications. Use
    /// [`Self::history`] to read every transition.
    pub fn subscribe(&self) -> watch::Receiver<Arc<GraphInspection>> {
        self.0.latest.subscribe()
    }
    /// Returns the retained publications after sequence `after`, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error if publications after `after` were already dropped
    /// from the history, or the history lock is poisoned.
    pub fn history(&self, after: u64) -> GraphResult<Vec<Arc<GraphInspection>>> {
        let history = self
            .0
            .history
            .lock_checked("inspection history ownership")
            .map_err(GraphError::from)?;
        if history
            .entries
            .front()
            .is_some_and(|oldest| after.saturating_add(1) < oldest.sequence)
        {
            return Err(GraphError::topology(
                "requested inspection history has been evicted; read a fresh snapshot",
            ));
        }
        Ok(history
            .entries
            .iter()
            .filter(|entry| entry.sequence > after)
            .cloned()
            .collect())
    }
    // INVARIANT: controller observation sequence exhausted; initial publication
    #[allow(clippy::expect_used)]
    pub(super) fn publish(&self, desired: Arc<GraphSnapshot>, observed: Arc<ObservedGraph>) {
        if self.0.history.is_poisoned() {
            log::error!(
                "Graph inspection history lock is poisoned by a panic; publishing through it"
            );
        }
        // The history holds published snapshots only, so it stays valid after a panic.
        let mut history = self.0.history.lock_recover();
        history.sequence = history
            .sequence
            .checked_add(1)
            .expect("controller observation sequence exhausted");
        let snapshot = Arc::new(GraphInspection {
            sequence: history.sequence,
            timestamp: Utc::now(),
            desired,
            observed,
        });
        let previous = history
            .entries
            .back()
            .cloned()
            .expect("initial publication");
        #[cfg(any(test, feature = "test-support"))]
        crate::graph::component::lifecycle::record_published(
            &previous.observed,
            &snapshot.observed,
        );
        history.entries.push_back(snapshot.clone());
        while history.entries.len() > 256 {
            history.entries.pop_front();
        }
        self.0.latest.send_replace(snapshot.clone());
        self.0.observers.lock_recover().retain(|observer| {
            if let Some(observer) = observer.upgrade() {
                observer.publish(&previous, &snapshot);
                true
            } else {
                false
            }
        });
    }
}

/// A resource that gives components read access to the graph's inspector.
/// DrasiLib builds it for an `inspection` entry.
pub(crate) struct GraphInspectionResource(pub GraphInspector);

/// A state's name in the topology projection: the type's own serialized form,
/// never its `Debug` text.
fn state_name(value: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// A source that publishes the graph's own topology as graph data.
///
/// It reads coherent graph state publications and
/// converges to the latest state; callers needing every transition use history().
/// Raw configuration, secrets, failure messages and handles are not emitted.
/// Component `role` is its role and `kind` its kind (`<publisher>.<role>/<name>`),
/// absent for a component a program built without a factory.
/// Plugin nodes use authoritative host observations, then explicit factory or
/// descriptor provenance; repeated provenance counts a dependent component once.
/// Version-specific `Plugin` nodes retain their existing keys and
/// `USES_PLUGIN` links. `VERSION_OF` links connect them to unversioned
/// `PluginFamily` nodes with version and distinct-component counts.
///
/// `Pipe` nodes and `INPUT_TO_PIPE`/`OUTPUT_FROM_PIPE` links describe
/// each data path. `representation` distinguishes `graphProvider` from
/// `hostSubscription`. Host subscriptions have observed endpoint generations,
/// startup/lifecycle state and readiness policies, not ports, capabilities
/// or binding guarantees. Current peer-readiness flags are not in these snapshots.
/// Existing `FLOWS_TO` relations summarize pipes, not additional delivery
/// paths. Unbound pipes retain their endpoints even when a component is absent;
/// endpoint links are emitted only for present components. Unbound
/// `Relationship` nodes remain available as summaries.
/// `CONTROL_CONNECTION` links describe control-only host wiring and never create
/// pipe nodes. `USES_RESOURCE` includes factory and attached-provider dependencies.
/// `DEPENDS_ON_DATA` normalizes subscriber -> pipe -> producer dependencies; these
/// links describe the existing path, not another delivery or activation policy.
pub struct TopologySource {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    inspector: GraphInspector,
    changes: watch::Receiver<Arc<GraphInspection>>,
    previous: BTreeMap<String, Element>,
    pending: VecDeque<(String, Option<Element>)>,
    sequence: u64,
}

impl TopologySource {
    /// Returns a topology source with this component ID that publishes `inspector`'s
    /// graph on `stream`.
    // INVARIANT: port; topology descriptor
    #[allow(clippy::expect_used)]
    pub fn new(id: ComponentId, stream: StreamId, inspector: GraphInspector) -> Self {
        let changes = inspector.subscribe();
        Self {
            descriptor: ComponentDescriptor::try_new(
                id,
                vec![PortDescriptor::new(
                    PortId::try_new("out").expect("port"),
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("topology descriptor"),
            stream,
            inspector,
            changes,
            previous: BTreeMap::new(),
            pending: VecDeque::new(),
            sequence: 0,
        }
    }
    fn reference(&self, key: &str) -> ElementReference {
        ElementReference::new(self.descriptor.id().as_str(), key)
    }
    fn node(&self, id: &str, label: &str, properties: serde_json::Value) -> Element {
        Element::Node {
            metadata: ElementMetadata {
                reference: self.reference(id),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 0,
            },
            properties: ElementPropertyMap::from(properties),
        }
    }
    fn relation(
        &self,
        id: &str,
        label: &str,
        from: &str,
        to: &str,
        properties: serde_json::Value,
    ) -> Element {
        Element::Relation {
            metadata: ElementMetadata {
                reference: self.reference(id),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 0,
            },
            in_node: self.reference(from),
            out_node: self.reference(to),
            properties: ElementPropertyMap::from(properties),
        }
    }
    fn project(&self, view: &GraphInspection) -> BTreeMap<String, Element> {
        let mut elements = BTreeMap::new();
        let topology = view.topology();
        elements.insert("graph".into(), self.node("graph", "Graph", serde_json::json!({
            "id": topology.graph_id, "revision": topology.revision.0, "runEpoch": topology.run_epoch,
        })));
        for (id, entity) in &topology.nodes {
            let key = id.key();
            match entity {
                GraphEntity::Component(component) => {
                    let node = &component.desired;
                    let observed = component.observed.as_ref();
                    let plugin = component.plugin_identity();
                    let (construction, implementation, configuration_version) =
                        match &component.construction {
                            ComponentEntityConstruction::Factory {
                                implementation,
                                configuration_version,
                            } => (
                                "Factory",
                                Some(implementation),
                                Some(*configuration_version),
                            ),
                            ComponentEntityConstruction::External => ("External", None, None),
                        };
                    let ports: Vec<_> = node
                        .descriptor
                        .ports()
                        .iter()
                        .map(|port| {
                            serde_json::json!({
                                "id": port.id().as_str(), "direction": state_name(port.direction()),
                                "schemaId": port.schema().id().as_str(),
                                "schemaVersion": port.schema().version().value(),
                                "encoding": port.schema().encoding(),
                            })
                        })
                        .collect();
                    elements.insert(key.clone(), self.node(&key, "Component", serde_json::json!({
                        "id": node.descriptor.id().as_str(), "name": node.name.as_str(),
                        "role": state_name(node.role),
                        "kind": component.kind.as_deref(),
                        "construction": construction,
                        "implementation": implementation.map(|identity| identity.name.as_ref()),
                        "implementationVersion": implementation.map(|identity| identity.version.as_ref()),
                        "configurationVersion": configuration_version,
                        "pluginId": plugin.map(|identity| identity.id.as_ref()),
                        "pluginVersion": plugin.map(|identity| identity.version.as_ref()),
                        "ports": ports,
                        "realization": observed.map(|state| state_name(state.realization)),
                        "lifecycle": observed.map(|state| state_name(state.lifecycle)),
                        "health": observed.map(|state| state_name(state.health)),
                        "generation": observed.map(|state| state.generation.0),
                        "operation": observed.map(|state| state.operation.0),
                        "failurePhase": observed.and_then(|state| state.failure.as_ref()).map(|failure| state_name(failure.phase)),
                        "waitingFor": observed.map(|state| &state.waiting_for),
                    })));
                    let relation = format!("owns:{key}");
                    elements.insert(
                        relation.clone(),
                        self.relation(
                            &relation,
                            "HAS_COMPONENT",
                            "graph",
                            &key,
                            serde_json::json!({}),
                        ),
                    );
                }
                GraphEntity::Resource(resource) => {
                    let observed = resource.observed.as_ref();
                    elements.insert(key.clone(), self.node(&key, "BundleResource", serde_json::json!({
                        "id": resource.desired.id.as_str(), "role": state_name(resource.desired.purpose),
                        "ownership": state_name(resource.desired.ownership),
                        "realization": observed.map(|state| state_name(state.realization)),
                        "generation": observed.map(|state| state.generation),
                        "failurePhase": observed.and_then(|state| state.failure.as_ref()).map(|failure| state_name(failure.phase)),
                    })));
                    let relation = format!("v1:declares:{key}");
                    elements.insert(
                        relation.clone(),
                        self.relation(
                            &relation,
                            "HAS_RESOURCE",
                            "graph",
                            &key,
                            serde_json::json!({}),
                        ),
                    );
                }
                GraphEntity::Plugin(plugin) => {
                    elements.insert(
                        key.clone(),
                        self.node(
                            &key,
                            "Plugin",
                            serde_json::json!({
                                "id": plugin.identity.id, "version": plugin.identity.version,
                                "dependentComponentCount": plugin.dependent_component_count(),
                            }),
                        ),
                    );
                }
                GraphEntity::PluginFamily(family) => {
                    elements.insert(
                        key.clone(),
                        self.node(
                            &key,
                            "PluginFamily",
                            serde_json::json!({
                                "id": family.id,
                                "versionCount": family.version_count(),
                                "dependentComponentCount": family.dependent_component_count(),
                            }),
                        ),
                    );
                }
                GraphEntity::Pipe(pipe) => {
                    let definition = &pipe.relationship.definition;
                    let profile = match &pipe.relationship.pipe {
                        DesiredPipe::Bounded { .. } => "Bounded",
                        DesiredPipe::ByteBounded(_) => "ByteBounded",
                        DesiredPipe::Broadcast { .. } => "Broadcast",
                        DesiredPipe::Retained(_) => "Retained",
                        DesiredPipe::Qos(_) => "Qos",
                        DesiredPipe::Ranked(_) => "Ranked",
                        DesiredPipe::External { .. } => "External",
                    };
                    let mut properties = serde_json::json!({
                        "fromComponent": definition.from.component.as_str(), "fromPort": definition.from.port.as_str(),
                        "toComponent": definition.to.component.as_str(), "toPort": definition.to.port.as_str(),
                        "representation": pipe.representation(),
                        "profile": profile, "declaredOnly": pipe.declared_only,
                        "binding": state_name(pipe.binding()),
                        "availability": state_name(pipe.availability()),
                        "generation": pipe.generation(),
                        "capabilities": pipe.capabilities.as_ref().map(PipeCapabilities::supported),
                        "capacity": pipe.capabilities.as_ref().and_then(PipeCapabilities::capacity).map(|capacity| capacity.get()),
                        "orphanPermitted": pipe.relationship.policy.orphan_permitted,
                        "failurePhase": pipe.failure().map(|failure| state_name(failure.phase)),
                    });
                    if let DesiredPipe::ByteBounded(config) = &pipe.relationship.pipe {
                        properties["maxBytes"] = config.max_bytes.into();
                    }
                    elements.insert(key.clone(), self.node(&key, "Pipe", properties));
                    let relation = format!("v1:owns:{key}");
                    elements.insert(
                        relation.clone(),
                        self.relation(&relation, "HAS_PIPE", "graph", &key, serde_json::json!({})),
                    );
                }
                GraphEntity::SubscriptionPipe(pipe) => {
                    let producer = pipe.producer_observed.as_ref();
                    let subscriber = pipe.subscriber_observed.as_ref();
                    elements.insert(key.clone(), self.node(&key, "Pipe", serde_json::json!({
                        "representation": pipe.representation(),
                        "fromComponent": pipe.from.as_str(), "toComponent": pipe.to.as_str(),
                        "producerGeneration": pipe.producer_generation().map(|generation| generation.0),
                        "subscriberGeneration": pipe.subscriber_generation().map(|generation| generation.0),
                        "producerReadiness": {
                            "started": pipe.producer_started(),
                            "lifecycle": producer.map(|state| state_name(state.lifecycle)),
                            "requiresDownstreamReady": pipe.producer_requires_downstream_ready,
                        },
                        "subscriberReadiness": {
                            "started": pipe.subscriber_started(),
                            "lifecycle": subscriber.map(|state| state_name(state.lifecycle)),
                            "requiresDownstreamReady": pipe.subscriber_requires_downstream_ready,
                        },
                        "producerFailurePhase": producer.and_then(|state| state.failure.as_ref()).map(|failure| state_name(failure.phase)),
                        "subscriberFailurePhase": subscriber.and_then(|state| state.failure.as_ref()).map(|failure| state_name(failure.phase)),
                    })));
                    let relation = format!("v1:owns:{key}");
                    elements.insert(
                        relation.clone(),
                        self.relation(&relation, "HAS_PIPE", "graph", &key, serde_json::json!({})),
                    );
                }
            }
        }
        for link in &topology.links {
            let from = link.from.key();
            let to = link.to.key();
            let (key, label, properties) = match &link.kind {
                GraphEntityLinkKind::UsesResource => (
                    format!("uses:{from}:{to}"),
                    "USES_RESOURCE",
                    serde_json::json!({}),
                ),
                GraphEntityLinkKind::DependsOnData => {
                    if !topology.nodes.contains_key(&link.from)
                        || !topology.nodes.contains_key(&link.to)
                    {
                        continue;
                    }
                    (
                        format!("v1:depends-on-data:{from}:{to}"),
                        "DEPENDS_ON_DATA",
                        serde_json::json!({}),
                    )
                }
                GraphEntityLinkKind::DependsOnPlugin => (
                    format!("v1:uses-plugin:{from}:{to}"),
                    "USES_PLUGIN",
                    serde_json::json!({}),
                ),
                GraphEntityLinkKind::VersionOfPlugin => (
                    format!("v1:version-of:{from}:{to}"),
                    "VERSION_OF",
                    serde_json::json!({}),
                ),
                GraphEntityLinkKind::ControlConnection => {
                    if !topology.nodes.contains_key(&link.from)
                        || !topology.nodes.contains_key(&link.to)
                    {
                        continue;
                    }
                    (
                        format!("v1:control-connection:{from}:{to}"),
                        "CONTROL_CONNECTION",
                        serde_json::json!({ "representation": "subscriptionAdjacency" }),
                    )
                }
                GraphEntityLinkKind::PipeInput { port } => {
                    if !topology.nodes.contains_key(&link.from) {
                        continue;
                    }
                    (
                        format!("v1:pipe-input:{to}"),
                        "INPUT_TO_PIPE",
                        serde_json::json!({ "port": port.as_str() }),
                    )
                }
                GraphEntityLinkKind::PipeOutput { port } => {
                    if !topology.nodes.contains_key(&link.to) {
                        continue;
                    }
                    (
                        format!("v1:pipe-output:{from}"),
                        "OUTPUT_FROM_PIPE",
                        serde_json::json!({ "port": port.as_str() }),
                    )
                }
                GraphEntityLinkKind::SubscriptionInput => {
                    if !topology.nodes.contains_key(&link.from) {
                        continue;
                    }
                    (
                        format!("v1:pipe-input:{to}"),
                        "INPUT_TO_PIPE",
                        serde_json::json!({ "representation": PipeRepresentation::HostSubscription }),
                    )
                }
                GraphEntityLinkKind::SubscriptionOutput => {
                    if !topology.nodes.contains_key(&link.to) {
                        continue;
                    }
                    (
                        format!("v1:pipe-output:{from}"),
                        "OUTPUT_FROM_PIPE",
                        serde_json::json!({ "representation": PipeRepresentation::HostSubscription }),
                    )
                }
            };
            elements.insert(
                key.clone(),
                self.relation(&key, label, &from, &to, properties),
            );
        }
        for edge in view.desired.edges.iter() {
            let from = GraphEntityId::Component(edge.definition.from.component.clone()).key();
            let to = GraphEntityId::Component(edge.definition.to.component.clone()).key();
            let key = format!(
                "flow:{from}:{}:{to}:{}",
                encode(edge.definition.from.port.as_str()),
                encode(edge.definition.to.port.as_str())
            );
            let observed = view.observed.relationships.get(&edge.definition);
            elements.insert(key.clone(), self.relation(&key, "FLOWS_TO", &from, &to, serde_json::json!({
                "fromPort": edge.definition.from.port.as_str(), "toPort": edge.definition.to.port.as_str(),
                "pipeId": GraphEntityId::Pipe(edge.definition.clone()).key(), "representation": "pipeSummary",
                "binding": observed.map(|state| state_name(state.binding)),
                "availability": observed.map(|state| state_name(state.availability)),
            })));
        }
        for relationship in view.desired.unbound_relationships.iter() {
            let edge = &relationship.definition;
            let from = GraphEntityId::Component(edge.from.component.clone()).key();
            let to = GraphEntityId::Component(edge.to.component.clone()).key();
            let key = format!(
                "unbound:{from}:{}:{to}:{}",
                encode(edge.from.port.as_str()),
                encode(edge.to.port.as_str())
            );
            let observed = view.observed.relationships.get(edge);
            elements.insert(key.clone(), self.node(&key, "Relationship", serde_json::json!({
                "fromComponent": edge.from.component.as_str(), "fromPort": edge.from.port.as_str(),
                "toComponent": edge.to.component.as_str(), "toPort": edge.to.port.as_str(),
                "pipeId": GraphEntityId::Pipe(edge.clone()).key(), "representation": "pipeSummary",
                "binding": observed.map(|state| state_name(state.binding)).unwrap_or_else(|| state_name(BindingState::Declared)),
                "orphanPermitted": relationship.policy.orphan_permitted,
            })));
            let owner = format!("declares:{key}");
            elements.insert(
                owner.clone(),
                self.relation(
                    &owner,
                    "HAS_RELATIONSHIP",
                    "graph",
                    &key,
                    serde_json::json!({}),
                ),
            );
            for (label, target) in [("FROM_COMPONENT", from), ("TO_COMPONENT", to)] {
                if elements.contains_key(&target) {
                    let relation = format!("{label}:{key}");
                    elements.insert(
                        relation.clone(),
                        self.relation(&relation, label, &key, &target, serde_json::json!({})),
                    );
                }
            }
        }
        elements
    }
    fn refresh(&mut self) {
        let current = self.changes.borrow_and_update().clone();
        let next = self.project(&current);
        self.pending.clear();
        for (id, element) in &next {
            if self.previous.get(id) != Some(element) {
                self.pending.push_back((id.clone(), Some(element.clone())));
            }
        }
        for id in self.previous.keys() {
            if !next.contains_key(id) {
                self.pending.push_back((id.clone(), None));
            }
        }
    }
}

#[async_trait]
impl Component for TopologySource {
    fn description(&self) -> crate::graph::ComponentDescription {
        crate::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    async fn start(&mut self, _context: &crate::graph::StartContext) -> anyhow::Result<()> {
        self.changes = self.inspector.subscribe();
        self.refresh();
        Ok(())
    }
    crate::passive_component_lifecycle!(initialize, pause, resume, stop, dispose);
}
#[async_trait]
impl Source for TopologySource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        loop {
            if let Some((id, element)) = self.pending.pop_front() {
                let timestamp = Utc::now();
                let effective_from = u64::try_from(timestamp.timestamp_millis())?;
                let change = if let Some(element) = &element {
                    let mut emitted = element.clone();
                    match &mut emitted {
                        Element::Node { metadata, .. } | Element::Relation { metadata, .. } => {
                            metadata.effective_from = effective_from
                        }
                    }
                    if self.previous.contains_key(&id) {
                        SourceChange::update(emitted)
                    } else {
                        SourceChange::Insert { element: emitted }
                    }
                } else {
                    let old = self
                        .previous
                        .get(&id)
                        .ok_or_else(|| anyhow::anyhow!("missing topology deletion"))?;
                    let mut metadata = old.metadata().clone();
                    metadata.effective_from = effective_from;
                    SourceChange::Delete { metadata }
                };
                let sequence = self
                    .sequence
                    .checked_add(1)
                    .ok_or_else(|| anyhow::anyhow!("topology producer sequence exhausted"))?;
                let envelope = GraphChangeCodec::encode_change(
                    change,
                    self.stream.clone(),
                    sequence,
                    Some(timestamp),
                )?;
                self.sequence = sequence;
                if let Some(element) = element {
                    self.previous.insert(id, element);
                } else {
                    self.previous.remove(&id);
                }
                return Ok(Some(OutputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("out")?,
                    envelope,
                }));
            }
            self.changes.changed().await?;
            self.refresh();
        }
    }
}

/// A topology source's one typed graph output.
fn topology_descriptor(id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new("out")?,
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )?)
}

/// The factory of [`TopologySource`] components. Its one setting, `stream`,
/// is derived; its `inspection` slot is the graph's own inspector, which
/// DrasiLib builds for an `inspection` entry.
pub struct TopologySourceFactory {
    descriptor: FactoryDescriptor,
}

impl Default for TopologySourceFactory {
    // INVARIANT: a constant implementation identity and settings are valid.
    #[allow(clippy::expect_used)]
    fn default() -> Self {
        Self {
            descriptor: FactoryDescriptor {
                implementation: ImplementationIdentity::try_new(TOPOLOGY_KIND, "1")
                    .expect("implementation"),
                role: ComponentRole::Source,
                configuration_version: 1,
                configuration: ConfigurationSchema {
                    fields: BTreeMap::from([(
                        Arc::from("stream"),
                        ConfigurationField::described(
                            ConfigurationType::String,
                            true,
                            "The stream of the `out` port.",
                            serde_json::json!({
                                drasi_contracts::definition::DERIVED_KEYWORD:
                                    drasi_contracts::definition::DerivedSetting::Stream.as_str(),
                            }),
                        )
                        .expect("constant topology settings"),
                    )]),
                    allow_additional: false,
                },
                dependencies: BTreeMap::from([(
                    Arc::from("inspection"),
                    ResourceRequirement::exactly_one::<GraphInspectionResource>(
                        ResourcePurpose::Inspection,
                    ),
                )]),
            },
        }
    }
}
#[async_trait]
impl ComponentFactory for TopologySourceFactory {
    fn declare(
        &self,
        _request: &crate::graph::DeclareContext<'_>,
    ) -> anyhow::Result<drasi_contracts::InstanceDeclaration> {
        Ok(drasi_contracts::InstanceDeclaration::undeclared())
    }
    fn descriptor(&self) -> &FactoryDescriptor {
        &self.descriptor
    }
    fn record_schemas(&self) -> Vec<Arc<crate::graph::Schema>> {
        vec![GraphChangeCodec::schema()]
    }
    fn record_namespace(
        &self,
        _specification: &ComponentSpecification,
        _port: &crate::graph::PortId,
    ) -> Option<drasi_contracts::definition::RecordNamespace> {
        Some(drasi_contracts::definition::RecordNamespace::ComponentId)
    }
    fn specification_from_config(
        &self,
        id: ComponentId,
        configuration: ConfigurationValue,
    ) -> anyhow::Result<ComponentSpecification> {
        let configuration =
            crate::graph::configuration_settings(&self.descriptor.configuration, configuration)?;
        Ok(ComponentSpecification {
            descriptor: topology_descriptor(id)?,
            role: ComponentRole::Source,
            completion: None,
            implementation: self.descriptor.implementation.clone(),
            configuration_version: self.descriptor.configuration_version,
            configuration,
            dependencies: BTreeMap::new(),
        })
    }
    fn validate(&self, spec: &ComponentSpecification) -> anyhow::Result<()> {
        let expected = topology_descriptor(spec.descriptor.id().clone())?;
        if spec.descriptor != expected {
            anyhow::bail!("topology source requires its typed graph output");
        }
        if let Some(ConfigurationValue::Literal(value)) = spec.configuration.get("stream") {
            StreamId::try_new(
                value
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("invalid topology stream"))?,
            )?;
        }
        Ok(())
    }
    async fn create(
        &self,
        context: ConstructionContext,
    ) -> std::result::Result<ConstructedComponent, ComponentCreationError> {
        let inspector = context
            .resources::<GraphInspectionResource>("inspection")
            .map_err(ComponentCreationError::terminal)?
            .pop()
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!(
                    "missing graph inspection resource"
                ))
            })?;
        let stream = context
            .configuration()
            .get("stream")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                ComponentCreationError::terminal(anyhow::anyhow!("missing topology stream"))
            })?;
        Ok(ConstructedComponent::source(Box::new(TopologySource::new(
            context.component_id.clone(),
            StreamId::try_new(stream).map_err(ComponentCreationError::terminal)?,
            inspector.0.clone(),
        ))))
    }
}
