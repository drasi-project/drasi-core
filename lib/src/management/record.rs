// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration record: facts only configuration management needs, kept
//! beside the desired topology and never given to the running graph.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::graph::{ComponentId, DesiredTopology, EdgeDefinition, PortId, ResourceId};

/// The resource a declared store, secret store or identity provider is
/// keyed by, and its entry has: `storage/<name>`, `secret-store/<name>` or
/// `identity/<name>`; `None` for a name no resource ID can hold.
pub(crate) fn provider_resource(section: ProviderSection, name: &str) -> Option<ResourceId> {
    let prefix = match section {
        ProviderSection::Storage => "storage",
        ProviderSection::SecretStores => "secret-store",
        ProviderSection::IdentityProviders => "identity",
    };
    ResourceId::try_new(format!("{prefix}/{name}")).ok()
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
) -> std::collections::BTreeMap<ResourceId, crate::graph::ResourceRole> {
    use crate::graph::ResourceEntry;
    use drasi_contracts::resources::ProviderReference;
    let (ResourceEntry::Indexes {
        provider: ProviderReference::Factory(selector),
        ..
    }
    | ResourceEntry::SecretStore {
        provider: ProviderReference::Factory(selector),
    }
    | ResourceEntry::Identity {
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
        .map(|resource| (resource.clone(), crate::graph::ResourceRole::SecretStore))
        .collect()
}
use drasi_contracts::configuration_change::SnapshotsBinding;
pub use drasi_contracts::configuration_change::{AuthoredField, ConnectionSetting, InputField};
use drasi_contracts::definition::{Admission, Delivery, ProviderSection, Publication};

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
                .authored_initial_state
                .retain(|edge| connected(topology, edge));
            record
                .authored_inputs
                .retain(|input| connected(topology, &input.edge));
        }
        self.resource_origins.retain(|id, _| resources.contains(id));
        self.references
            .retain(|site| site.address.targets(topology, &components, &resources));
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
            .flat_map(|record| &record.authored_initial_state)
            .find(|edge| !connected(topology, edge))
        {
            anyhow::bail!(
                "`initialState: true` is recorded of a connection from {} to {} the desired state does not have",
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
            .find(|site| !site.address.targets(topology, &components, &resources))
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
    /// The connections into the component in the order its `inputs` are
    /// written, their rank (3.4). Kept for a component with more than one
    /// input whose plugin takes no derived setting that keeps their order
    /// (`inputs` or `inputStreams`); the connections themselves are stored
    /// in canonical order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<EdgeDefinition>,
    /// The IDs the author wrote: the component's own when its entry writes
    /// `id`, and each of its steps' that writes one. An export that keeps
    /// only authored IDs writes these and no other (6.3).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_ids: BTreeSet<ComponentId>,
    /// The connections into the component whose input the author wrote
    /// with `initialState: true` (3.6). Each requires `startingState` of its
    /// producer (M1.d) whether or not the connection has a state lane, which
    /// the connection's policy records only with a lane; a change that
    /// keeps the component matches it against a changed producer, and an
    /// export writes it back.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_initial_state: BTreeSet<EdgeDefinition>,
    /// The structural fields the author wrote whose home in the topology
    /// keeps only the effective value (`autoStart`, `inputMerge`,
    /// `waitForSubscribers`, `bootstrap: inputs`, each `streams` entry): an
    /// export writes each as stored even when it equals its effective
    /// default (3.13, rule 5).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_fields: BTreeSet<AuthoredField>,
    /// The fields of its inputs the author wrote whose connection keeps only
    /// the effective value (`as`, `pipe` and `policy` settings), by
    /// connection: an export writes each as stored (3.13, rule 5).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_inputs: BTreeSet<AuthoredInput>,
    /// The fingerprints, with their version, that the component's
    /// declaration returned when it was configured, for a kind that computes
    /// them: a change is planned from them and from the stored specification
    /// (7.3), so a changed plugin fingerprint version is a state change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprints: Option<drasi_contracts::Fingerprints>,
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
    /// The `delivery` settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// The `snapshots` settings, with the outputs named by component ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshots: Option<SnapshotsBinding>,
    /// The `admission` settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission: Option<Admission>,
    /// The `publication` mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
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
        section: ProviderSection,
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
    /// The channel that keeps one producer port's output in a store: the
    /// `qos` pipes reading that port through that store share it.
    Channel {
        /// The producer.
        component: ComponentId,
        /// The producer's port.
        port: PortId,
        /// The state store's name.
        state_store: String,
    },
    /// The history of the `retained` pipe of one connection.
    Pipe {
        /// The connection.
        edge: EdgeDefinition,
        /// The store that keeps the history, named also when it is volatile
        /// and the entry depends on no store resource.
        state_store: String,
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
    /// The field of the definition, for example `defaults.pipeCapacity`, or
    /// of the component's entry, for example `inputs[0].pipe.capacity`.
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
    /// `continuousModels.hot.inputs[0].pipe.capacity`.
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
    /// A setting of a connection's pipe or policy.
    Connection {
        /// The connection.
        edge: EdgeDefinition,
        /// The setting.
        setting: ConnectionSetting,
    },
    /// A setting of a generated resource entry.
    Resource {
        /// The entry's resource.
        resource: ResourceId,
        /// The setting.
        setting: ResourceSetting,
    },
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
        section: ProviderSection,
        /// Its name.
        name: String,
        /// The JSON pointer of the position in the configuration object.
        pointer: String,
        /// As for [`ReferenceAddress::Configuration`].
        json_type: Option<String>,
    },
}

impl ReferenceAddress {
    fn targets(
        &self,
        topology: &DesiredTopology,
        components: &BTreeSet<&ComponentId>,
        resources: &BTreeSet<&ResourceId>,
    ) -> bool {
        match self {
            Self::Connection { edge, .. } => topology
                .relationships
                .iter()
                .any(|relationship| &relationship.definition == edge),
            Self::Resource { resource, .. } => resources.contains(resource),
            Self::Configuration { component, .. } => components.contains(component),
            Self::Provider { .. } => true,
        }
    }
}

/// A setting of a generated resource entry a reference may fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ResourceSetting {
    /// A `qos` channel's or retained history's capacity.
    Capacity,
    /// A `qos` channel's or retained history's retention.
    Retention,
    /// A `qos` channel's largest entry.
    MaxEntryBytes,
    /// A replay channel's receipts.
    ReceiptCapacity,
    /// An admission journal's most writers.
    MaxProducers,
    /// An admission journal's receipts per writer.
    ReceiptsPerProducer,
    /// A delivery ledger's most streams.
    MaxStreams,
    /// A delivery ledger's receipts per stream.
    ReceiptsPerStream,
    /// The most readers of current output.
    MaxReaders,
    /// How long a read of current output may take.
    TimeoutMs,
}
