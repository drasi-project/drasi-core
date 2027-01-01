// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration record: facts only configuration management needs, kept
//! beside the desired topology and never given to the running graph.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::graph::{ComponentId, DesiredTopology, EdgeDefinition, ResourceId};

/// The resource a declared store, secret store or identity provider is
/// keyed by, and its entry has: `state-store/<name>`, `secret-store/<name>` or
/// `identity-provider/<name>`; `None` for a name no resource ID can hold.
pub(crate) fn provider_resource(role: ResourceRole, name: &str) -> Option<ResourceId> {
    ResourceId::try_new(format!("{}/{name}", role.kebab())).ok()
}

/// The resource a component is bound to for "the secret store of its scope"
/// or "the identity provider of its scope" while its scope has none
/// (`lib/spec/graph_topology.qnt`, T2): one per role, which no declared store
/// or provider can have, because a name holds no `/`. The resource of an
/// unqualified secret reference. It
/// never has an entry, so the component cannot be built until a request
/// declares a store or provider and binds it again.
pub(crate) fn scope_resource(role: ResourceRole) -> Option<ResourceId> {
    ResourceId::try_new(format!("{}/{SCOPE_RESOURCE}", role.kebab())).ok()
}

/// The part of [`scope_resource`] after the role: not a name.
const SCOPE_RESOURCE: &str = "of-the-scope/";

/// The role whose [`scope_resource`] `resource` is.
pub(crate) fn scope_role(resource: &ResourceId) -> Option<ResourceRole> {
    [ResourceRole::SecretStore, ResourceRole::IdentityProvider]
        .into_iter()
        .find(|role| scope_resource(*role).as_ref() == Some(resource))
}

/// The resources the entry of a store, secret store or identity provider is
/// built from: each resource a setting of its provider factory reads its
/// value from (the environment's resolver for `${env:...}`, a secret store
/// for `${secret:...}`). They are dependencies of the entry: the graph builds
/// them first and gives them to the provider's constructor, which resolves
/// the settings against them. A host's provider instance is built already
/// and reads nothing, and every other entry has no settings of its own.
pub(crate) fn provider_dependencies(
    entry: &crate::graph::ResourceEntry,
) -> std::collections::BTreeMap<ResourceId, crate::graph::ResourcePurpose> {
    use crate::graph::ResourceEntry;
    use drasi_contracts::resources::ProviderReference;
    let (ResourceEntry::StateStore {
        provider: ProviderReference::Factory(selector),
        ..
    }
    | ResourceEntry::SecretStore {
        provider: ProviderReference::Factory(selector),
    }
    | ResourceEntry::IdentityProvider {
        provider: ProviderReference::Factory(selector),
        ..
    }) = entry
    else {
        return std::collections::BTreeMap::new();
    };
    selector
        .configuration
        .values()
        .flat_map(crate::graph::ConfigurationValue::resources)
        // A reference names a resolver, and every resolver (a secret store
        // and the environment's) is a secret-store resource.
        .map(|resource| (resource.clone(), crate::graph::ResourcePurpose::SecretStore))
        .collect()
}
pub(crate) use drasi_contracts::configuration_change::{AuthoredField, InputField};
use drasi_contracts::definition::{PortEntry, ResourceRole};

/// The configuration-only facts of a desired state, keyed by the component
/// or resource they describe.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigurationRecord {
    /// The record of each component that has one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<ComponentId, ComponentRecord>,
    /// What each generated resource entry was generated for.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_origins: BTreeMap<ResourceId, ResourceOrigin>,
    /// Where each environment or parameter reference lands in the desired
    /// state. The desired state holds the value each last resolved to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ReferenceSite>,
}

impl ConfigurationRecord {
    /// Whether the record holds nothing.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty() && self.resource_origins.is_empty() && self.references.is_empty()
    }

    /// The component that `id` was generated for, and the field.
    pub fn origin(&self, id: &ComponentId) -> Option<&GeneratedFor> {
        self.components.get(id)?.origin.as_ref()
    }

    /// The isolation group that runs `id`; none for the instance itself.
    pub fn isolation(&self, id: &ComponentId) -> Option<&str> {
        self.components.get(id)?.isolation.as_deref()
    }

    /// The host that owns `id` (4.7); none for a component of the author's
    /// configuration.
    pub fn owner(&self, id: &ComponentId) -> Option<&str> {
        self.components.get(id)?.owner.as_deref()
    }

    /// Puts the record in its stored form: reference sites sorted and
    /// without duplicates, and no empty component record.
    pub(crate) fn canonicalize(&mut self) {
        self.references = super::change::canonical_sites(&self.references);
        self.components.retain(|_, record| !record.is_empty());
    }

    /// Drops the entries of components, resources and connections `topology`
    /// no longer has.
    pub(crate) fn retain_known(&mut self, topology: &DesiredTopology) {
        let (components, resources) = known(topology);
        self.components.retain(|id, _| components.contains(id));
        for record in self.components.values_mut() {
            record.inputs.retain(|edge| connected(topology, edge));
            record
                .authored_inputs
                .retain(|input| connected(topology, &input.edge));
        }
        self.resource_origins.retain(|id, _| resources.contains(id));
        self.references
            .retain(|site| site.address.targets(&components));
    }

    /// Refuses an entry for a component, resource or connection `topology`
    /// does not have.
    pub(crate) fn validate(&self, topology: &DesiredTopology) -> anyhow::Result<()> {
        let (components, resources) = known(topology);
        if let Some(id) = self.components.keys().find(|id| !components.contains(id)) {
            anyhow::bail!("configuration record names undeclared component {id}");
        }
        if let Some(edge) = self
            .components
            .values()
            .flat_map(|record| &record.inputs)
            .find(|edge| !connected(topology, edge))
        {
            anyhow::bail!(
                "the input order names a connection from {} to {} the desired state does not have",
                edge.from.component,
                edge.to.component
            );
        }
        if let Some(edge) = self
            .components
            .values()
            .flat_map(|record| &record.authored_inputs)
            .map(|input| &input.edge)
            .find(|edge| !connected(topology, edge))
        {
            anyhow::bail!(
                "an input field is recorded as authored of a connection from {} to {} the desired state does not have",
                edge.from.component,
                edge.to.component
            );
        }
        if let Some(id) = self
            .resource_origins
            .keys()
            .find(|id| !resources.contains(id))
        {
            anyhow::bail!("resource origin names undeclared resource {id}");
        }
        if let Some(site) = self
            .references
            .iter()
            .find(|site| !site.address.targets(&components))
        {
            anyhow::bail!(
                "the reference of {} lands where the desired state has nothing",
                site.location(topology)
            );
        }
        Ok(())
    }
}

/// The key of the authored field `field` of the input `edge`.
pub(crate) fn authored_input(edge: &EdgeDefinition, field: InputField) -> AuthoredInput {
    AuthoredInput {
        edge: edge.clone(),
        field,
    }
}

fn connected(topology: &DesiredTopology, edge: &EdgeDefinition) -> bool {
    topology
        .relationships
        .iter()
        .any(|relationship| &relationship.definition == edge)
}

fn known(topology: &DesiredTopology) -> (BTreeSet<&ComponentId>, BTreeSet<&ResourceId>) {
    (
        topology
            .components
            .iter()
            .map(|component| component.descriptor.id())
            .collect(),
        topology
            .resources
            .iter()
            .map(|resource| &resource.id)
            .collect(),
    )
}

/// A component's configuration-only facts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentRecord {
    /// The author's free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The stores, identity and settings the author named.
    #[serde(default, skip_serializing_if = "ComponentBindings::is_empty")]
    pub bindings: ComponentBindings,
    /// Set only on a component DrasiLib generated for another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<GeneratedFor>,
    /// The isolation group whose child instance runs the component; none
    /// for the instance itself (4.6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    /// The host that added the component, for a host-owned component
    /// (4.7): a stored fact, never authored. None for a component of the
    /// author's configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The beginning of its data: an ID that is new with each request that adds the component,
    /// gives it another state store or names it in `begin_again`. A store on disk has it beside
    /// the data, and data with another beginning is not read. The owner of the configuration
    /// stores it with the change that it belongs to. No definition, no snapshot and no export has
    /// it. None when the configuration is in memory and the component is the first one with its
    /// ID in this process. The child instance that runs an isolation group has the name of the
    /// group and a `/` before the ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beginning: Option<String>,
    /// The connections into the component in the order its `inputs` are
    /// written, their rank (3.4). Kept for a component with more than one
    /// input; the connections themselves are stored
    /// in canonical order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<EdgeDefinition>,
    /// The ID the author wrote: the component's own when its entry writes
    /// `id`. An export that keeps only authored IDs writes these and no
    /// other (6.3).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_ids: BTreeSet<ComponentId>,
    /// The structural fields the author wrote whose home in the topology
    /// keeps only the effective value (`autoStart`, `bootstrap: inputs`): an
    /// export writes each as stored even when it equals its effective
    /// default (3.13, rule 5).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_fields: BTreeSet<AuthoredField>,
    /// The fields of its inputs the author wrote whose connection keeps only
    /// the effective value (`toPort`), by connection: an export writes each as stored (3.13, rule 5).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_inputs: BTreeSet<AuthoredInput>,
    /// What the component's entry names that the graph does not have yet,
    /// as written (`lib/spec/graph_topology.qnt`, T2): each input whose
    /// producer, or whose port of it, is absent, with its position in `inputs`,
    /// and an absent bootstrap provider. It has no connection while it
    /// waits; the request that adds or declares the part resolves it once,
    /// to the part's ID. This is the one stored fact that names a component
    /// by its name.
    #[serde(default, skip_serializing_if = "Awaiting::is_empty")]
    pub awaiting: Awaiting,
}

pub(crate) use drasi_contracts::configuration_change::{AwaitedInput, Awaiting};

/// An awaited input as an entry writes it: a producer named by its ID
/// under its current name.
pub(crate) fn written_awaited(
    input: &AwaitedInput,
    desired: &super::DesiredInstance,
) -> drasi_contracts::definition::InputEntry {
    let mut entry = input.entry.clone();
    let mut components = desired.topology.components.iter();
    let producer = components.find(|it| Some(it.descriptor.id()) == input.producer.as_ref());
    if let Some(producer) = producer {
        *entry.from_mut() = producer.name.to_string();
    }
    entry
}

/// Why no data connection leaves `producer` for an input that names `port`, or that names no
/// port. It says so also when the port fits by now: a request connects what it makes fit.
fn no_port(producer: &crate::graph::DesiredComponent, port: Option<&str>) -> String {
    let kind = match &producer.construction {
        crate::graph::ComponentConstruction::Factory(specification) => {
            format!(" (kind `{}`)", specification.implementation.name)
        }
        crate::graph::ComponentConstruction::External { .. } => String::new(),
    };
    let name = &producer.name;
    match port {
        Some(port) => format!("`{name}`{kind} has no data output port `{port}`"),
        None => format!("`{name}`{kind} has no primary data output port; name the port"),
    }
}

/// The log of a logged graph, as the graph gets it; none for a memory graph.
pub(crate) fn log_of(
    graph: Option<&drasi_contracts::definition::GraphEntry>,
) -> Option<crate::graph::LogOfGraph> {
    let graph =
        graph.filter(|graph| graph.kind == drasi_contracts::definition::GraphKind::Logged)?;
    let store = graph.state_store.as_deref()?;
    let steps_behind = graph.steps_behind.unwrap_or_default();
    Some(crate::graph::LogOfGraph {
        store: provider_resource(ResourceRole::StateStore, store)?,
        // A graph of this process is never that many steps ahead.
        steps_behind: steps_behind.try_into().unwrap_or(usize::MAX),
    })
}

/// The parts each component of `desired` waits for that its entry names
/// and `desired` does not have (`lib/spec/graph_topology.qnt`, T2): the
/// producer or bootstrap provider no component is named, and
/// the OUT port that its producer does not have. The graph holds the start of
/// each such component ([`crate::graph::DesiredTopology::awaiting`]).
pub(crate) fn awaited_parts(
    desired: &super::DesiredInstance,
) -> BTreeMap<ComponentId, BTreeSet<crate::graph::AwaitedPart>> {
    use crate::graph::AwaitedPart;
    let names: BTreeSet<&str> = desired
        .topology
        .components
        .iter()
        .map(|component| component.name.as_str())
        .collect();
    let ids: BTreeMap<&ComponentId, &crate::graph::DesiredComponent> = desired
        .topology
        .components
        .iter()
        .map(|component| (component.descriptor.id(), component))
        .collect();
    let name = |text: &str| crate::graph::ComponentName::try_new(text).ok();
    let mut awaiting = BTreeMap::new();
    for (id, record) in &desired.configuration.components {
        let mut parts = BTreeSet::new();
        for input in &record.awaiting.inputs {
            let mut absent = false;
            let present = match &input.producer {
                Some(producer) => ids.contains_key(producer),
                None => names.contains(input.entry.from()),
            };
            if !present {
                absent = true;
                if input.producer.is_none() {
                    parts.extend(name(input.entry.from()).map(AwaitedPart::Component));
                }
            }
            // A request resolves what it adds: an input kept waiting with
            // every part present still does not start.
            if !absent {
                match &input.producer {
                    None => parts.extend(name(input.entry.from()).map(AwaitedPart::Component)),
                    Some(id) => parts.extend(ids.get(id).map(|producer| {
                        let port = input.entry.settings().port;
                        AwaitedPart::Port {
                            producer: id.clone(),
                            reason: no_port(producer, port.as_deref()),
                            port,
                        }
                    })),
                }
            }
        }
        if let Some(provider) = &record.awaiting.bootstrap {
            parts.extend(name(&provider.provider).map(AwaitedPart::Component));
        }
        if !parts.is_empty() {
            awaiting.insert(id.clone(), parts);
        }
    }
    awaiting
}

impl ComponentRecord {
    /// Whether the record holds nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The stores, identity and settings an author named for a component, as
/// written in normal form: `None` is a field the author did not write. A
/// field the author wrote is kept even when it equals its effective
/// default (3.13, rule 5), so a later change of `defaults` does not move it.
/// Effective values follow from these and the instance's defaults. A
/// component they name is named by its ID.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentBindings {
    /// The named state store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_store: Option<String>,
    /// The named identity provider, or `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<IdentityBinding>,
    /// The `ports` settings.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ports: BTreeMap<String, PortEntry>,
    /// The `reorderWindowMs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reorder_window_ms: Option<u64>,
}

impl ComponentBindings {
    /// Whether the author wrote none of the fields.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A field of one input that its author wrote (3.13, rule 5).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthoredInput {
    /// The input's connection.
    pub edge: EdgeDefinition,
    /// The field.
    pub field: InputField,
}

/// A component's `identity` as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityBinding {
    /// The named identity provider.
    Provider(String),
    /// `none`: no identity, even when the instance's defaults name one.
    None,
}

/// The component, and its field, a generated component was generated for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedFor {
    /// The component the generated one serves.
    pub component: ComponentId,
    /// The field of that component that asked for it.
    pub field: String,
}

/// What a generated resource entry was generated for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ResourceOrigin {
    /// A declared store, secret store or identity provider.
    Provider {
        /// The section that declares it.
        role: ResourceRole,
        /// Its name.
        name: String,
    },
    /// A component's dependency slot.
    Slot {
        /// The component.
        component: ComponentId,
        /// The slot's name.
        slot: String,
    },
    /// The graph as a whole, for a graph-wide entry such as `configuration`.
    Graph,
}

/// One environment or parameter reference: the field it was written in, the
/// expression as written, and where its resolved value is stored. Each start
/// resolves it again (3.10).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceSite {
    /// The component whose entry the reference is written in; `field` is
    /// then relative to that entry, so that a rename changes nothing here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<ComponentId>,
    /// The field of the definition, for example
    /// `stateStores.main.config.path`, or of the component's entry, for example `config.port`.
    pub field: String,
    /// The value as written: `${env:NAME}`, `${env:NAME:-default}`,
    /// `${param:NAME}`, or a string with parameter references in it.
    pub expression: String,
    /// Where the resolved value is stored.
    pub address: ReferenceAddress,
}

impl ReferenceSite {
    /// The field the reference is written in, in the definition the desired
    /// state `topology` belongs to, for example
    /// `continuousModels.hot.config.limit`.
    pub fn location(&self, topology: &DesiredTopology) -> String {
        let Some(id) = &self.component else {
            return self.field.clone();
        };
        match topology
            .components
            .iter()
            .find(|component| component.descriptor.id() == id)
        {
            Some(component) => format!(
                "{}.{}.{}",
                drasi_contracts::definition::RoleSection::of(component.role).key(),
                component.name,
                self.field
            ),
            None => format!("{id}.{}", self.field),
        }
    }
}

/// Where a resolved reference is stored in the desired state.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ReferenceAddress {
    /// A position in a component's configuration.
    Configuration {
        /// The component.
        component: ComponentId,
        /// The JSON pointer of the position in the configuration object.
        pointer: String,
        /// The JSON type the plugin's schema gives the position, to which a
        /// resolved string is converted; `None` keeps the resolved value.
        json_type: Option<String>,
    },
    /// A position in a declared store's or provider's configuration, both in
    /// its declaration and in its resource entry.
    Provider {
        /// The section that declares it.
        role: ResourceRole,
        /// Its name.
        name: String,
        /// The JSON pointer of the position in the configuration object.
        pointer: String,
        /// As for [`ReferenceAddress::Configuration`].
        json_type: Option<String>,
    },
}

impl ReferenceAddress {
    fn targets(&self, components: &BTreeSet<&ComponentId>) -> bool {
        match self {
            Self::Configuration { component, .. } => components.contains(component),
            Self::Provider { .. } => true,
        }
    }
}
