// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration change: what one accepted request changed in an
//! instance's desired configuration (specification 7.4), and the one-time
//! directives it carried.
//!
//! A change is a list of operations on records. Each record is one keyed
//! part of the desired state: the `instance` settings, the `graph` (its
//! defaults and parameters), one `resource`, one `component` or one
//! `connection`. An operation adds a record, updates it (with its whole
//! before and after images) or deletes it. Operations are in a fixed order:
//! instance, graph, resources, components, connections, and within each by
//! key ([`RecordKey`]), so two computations of one change are identical.
//!
//! Records hold the configuration as stored: literals and unresolved
//! references, never a resolved secret. A setting an environment or
//! parameter reference fills holds the value it resolved to in the run the
//! change was computed in, beside the reference itself
//! ([`ReferenceSite`]).
//!
//! These are plain serializable types; DrasiLib computes and applies them.
//! With the `schema` feature they also describe themselves as JSON Schema
//! ([`configuration_change_schema`]). `ConfigurationChange::to_changes`
//! publishes a change as graph data, with the feature `component-contract`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::data::{ComponentId, PortId, ResourceId, StreamId};
use crate::definition::{
    BootstrapProvider, Defaults, GraphEntry, InputEntry, InstanceSettings, IsolationGroup,
    ParameterDefinition, PortEntry, ResourceRole,
};
use crate::resources::ResourceEntry;
use crate::{
    ComponentDescriptor, ComponentRole, ConfigurationValue, PluginIdentity, ReactionCompletion,
};

#[cfg(feature = "component-contract")]
pub mod publication;
#[cfg(test)]
mod tests;

/// One accepted change of an instance's desired configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(title = "Configuration change"))]
pub struct ConfigurationChange {
    /// The revision this change produces.
    pub revision: u64,
    /// The revision it was computed against.
    pub from_revision: u64,
    /// The request's idempotency ID.
    pub request_id: String,
    /// The host that made the change to its own components (4.7); none for
    /// a change of the author's configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// What the request asked for if a part of the change fails.
    pub mode: ChangeMode,
    /// The revision of the entry that this one reverses: the configuration
    /// before an all-or-nothing change is put back. None for every other
    /// change. An entry that reverses is best effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses: Option<u64>,
    /// Why the reversed change was put back. Set exactly when `reverses` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<PutBackReason>,
    /// The operations, in the order of their keys ([`RecordKey`]).
    pub operations: Vec<ConfigurationOperation>,
    /// What the request asks for once, naming components by ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub directives: Vec<ChangeDirective>,
    /// The deleted connections whose subscriber stays and is not running, by
    /// subscriber and producer: the changes it has not read on them are erased
    /// with the connection (7.2). When the change stops at once these are all
    /// the deleted connections, because nobody reads the rest. A preview lists
    /// them; an accepted change lists none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub erased_unread: Vec<ConnectionKey>,
}

impl ConfigurationChange {
    /// The operations that undo this change, in the order of their keys:
    /// applied to the configuration after the change, they give the one
    /// before it. An update with equal images, which only carries a plan,
    /// changes no record and has nothing to undo.
    pub fn reversed_operations(&self) -> Vec<ConfigurationOperation> {
        self.operations
            .iter()
            .filter(|operation| {
                !matches!(operation, ConfigurationOperation::Updated { before, after, .. }
                    if before == after)
            })
            .map(ConfigurationOperation::inverse)
            .collect()
    }
}

/// What happens to a change of which a part fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ChangeMode {
    /// Each component is changed on its own, and nothing is put back.
    BestEffort,
    /// The change is applied whole, or the configuration before it is put
    /// back.
    AllOrNothing,
}

/// Why the configuration before an all-or-nothing change was put back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum PutBackReason {
    /// A component failed because of the change.
    Failed {
        /// The component's name.
        component: String,
        /// Its failure.
        cause: String,
    },
    /// The time limit of the change passed.
    TimeLimit,
    /// The host withdrew the change.
    Withdrawn,
    /// A new instance found the change unfinished in its store.
    NewInstance,
    /// The store of a logged graph failed before the change had ended. No
    /// component failed.
    StoreFailed {
        /// The error of the store.
        cause: String,
    },
}

impl std::fmt::Display for PutBackReason {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed { component, cause } => {
                write!(formatter, "component `{component}` failed: {cause}")
            }
            Self::TimeLimit => formatter.write_str("the time limit of the change passed"),
            Self::Withdrawn => formatter.write_str("the change was withdrawn"),
            Self::NewInstance => formatter.write_str("a new instance found the change unfinished"),
            Self::StoreFailed { cause } => {
                write!(formatter, "the store of the graph failed: {cause}")
            }
        }
    }
}

/// One operation of a change: the same three cases as Drasi's change
/// operations, with whole before and after images.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ConfigurationOperation {
    /// A record the change adds.
    Added {
        /// The record as added.
        record: ChangeRecord,
    },
    /// A record the change updates.
    Updated {
        /// The record before the change.
        before: ChangeRecord,
        /// The record after the change.
        after: ChangeRecord,
        /// For a component, the accepted update: what it loses, as its type
        /// answered, under the operation ID its execution is tracked by. None for a change that
        /// restarts nothing, such as a new name or description.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan: Option<AcceptedPlan>,
    },
    /// A record the change deletes.
    Deleted {
        /// The record before the change.
        before: ChangeRecord,
    },
}

impl ConfigurationOperation {
    /// The key of the record the operation changes.
    pub fn key(&self) -> RecordKey {
        match self {
            Self::Added { record } => record.key(),
            Self::Updated { after, .. } => after.key(),
            Self::Deleted { before } => before.key(),
        }
    }

    /// The operation that undoes this one: an addition becomes a deletion
    /// and the reverse, and an update swaps its images. A plan belongs to
    /// one direction, so the inverse has none.
    pub fn inverse(&self) -> Self {
        match self {
            Self::Added { record } => Self::Deleted {
                before: record.clone(),
            },
            Self::Updated { before, after, .. } => Self::Updated {
                before: after.clone(),
                after: before.clone(),
                plan: None,
            },
            Self::Deleted { before } => Self::Added {
                record: before.clone(),
            },
        }
    }

    /// Attaches the accepted plan of a component update. Returns whether
    /// this is an update of a component, the only operation that carries a
    /// plan.
    pub fn set_plan(&mut self, plan: AcceptedPlan) -> bool {
        match self {
            Self::Updated {
                after: ChangeRecord::Component(_),
                plan: slot,
                ..
            } => {
                *slot = Some(plan);
                true
            }
            _ => false,
        }
    }
}

/// What a planned change of a component throws away (Rule G6). A later value
/// loses more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Loss {
    /// Nothing: the running object goes on.
    #[serde(rename = "nothing")]
    None,
    /// The object: a new one goes on with the data.
    Object,
    /// The data: the component begins again.
    Data,
}

/// A component update that the configuration owner accepted: what it loses, and
/// the operation ID that identifies its execution across retries and process
/// recovery. With the update's before and after images, and a `restart`
/// directive of the same change that names the component, it is the whole
/// accepted update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AcceptedPlan {
    /// The stable identity of the update's execution.
    pub operation_id: String,
    /// What the update loses.
    pub loses: Loss,
}

impl AcceptedPlan {
    /// The accepted plan of operation `operation_id`.
    pub fn new(operation_id: impl Into<String>, loses: Loss) -> Self {
        Self {
            operation_id: operation_id.into(),
            loses,
        }
    }
}

/// A plan of the older form (`mode` and `data`) is an error and never a plan: a reader
/// must not take the absent `loses` for "nothing is lost".
impl<'de> Deserialize<'de> for AcceptedPlan {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Fields {
            operation_id: String,
            loses: Option<Loss>,
            mode: Option<serde::de::IgnoredAny>,
            data: Option<serde::de::IgnoredAny>,
        }
        let fields = Fields::deserialize(deserializer)?;
        if fields.mode.is_some() || fields.data.is_some() {
            return Err(serde::de::Error::custom(format!(
                "the plan of update {} has the older form (`mode` and `data`), which this version does not read",
                fields.operation_id
            )));
        }
        let loses = fields.loses;
        let loses = loses.ok_or_else(|| serde::de::Error::missing_field("loses"))?;
        Ok(Self::new(fields.operation_id, loses))
    }
}

/// The record of one keyed part of the desired configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ChangeRecord {
    /// The instance settings. Never added or deleted.
    Instance(InstanceRecord),
    /// The graph-wide settings. Never added or deleted.
    Graph(GraphRecord),
    /// One resource: a declared store, secret store or identity provider,
    /// or a resource entry DrasiLib generated.
    Resource(ResourceRecord),
    /// One component, declared or generated.
    Component(ComponentRecord),
    /// One connection from a producer's output port to a subscriber's input
    /// port.
    Connection(ConnectionRecord),
}

impl ChangeRecord {
    /// The record's key.
    pub fn key(&self) -> RecordKey {
        match self {
            Self::Instance(_) => RecordKey::Instance,
            Self::Graph(_) => RecordKey::Graph,
            Self::Resource(record) => RecordKey::Resource(record.id.clone()),
            Self::Component(record) => RecordKey::Component(record.id.clone()),
            Self::Connection(record) => RecordKey::Connection(record.key()),
        }
    }
}

/// The key of a record. Its order is the order of a change's operations:
/// instance, graph, resources, components, connections, and within each by
/// key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecordKey {
    /// The one `instance` record.
    Instance,
    /// The one `graph` record.
    Graph,
    /// A resource, by its ID.
    Resource(ResourceId),
    /// A component, by its ID.
    Component(ComponentId),
    /// A connection, by its endpoints.
    Connection(ConnectionKey),
}

impl std::fmt::Display for RecordKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Instance => formatter.write_str("instance"),
            Self::Graph => formatter.write_str("graph"),
            Self::Resource(id) => write!(formatter, "resource {id}"),
            Self::Component(id) => write!(formatter, "component {id}"),
            Self::Connection(key) => write!(
                formatter,
                "connection {}:{} -> {}:{}",
                key.producer, key.output_port, key.subscriber, key.input_port
            ),
        }
    }
}

/// A connection's key: its subscriber and input port, then its producer and
/// output port.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ConnectionKey {
    /// The subscriber's ID.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub subscriber: ComponentId,
    /// The subscriber's input port.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub input_port: PortId,
    /// The producer's ID.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub producer: ComponentId,
    /// The producer's output port.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub output_port: PortId,
}

/// The `instance` record: the authored instance settings, in normal form.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InstanceRecord {
    /// The settings; none when the instance was given none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<InstanceSettings>,
}

/// The `graph` record: the graph's ID and its graph-wide settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GraphRecord {
    /// The graph's ID.
    pub graph_id: String,
    /// The authored `graph`: whether the graph logs its data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<GraphEntry>,
    /// The authored `defaults`, in normal form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<Defaults>,
    /// The declared parameters. The values of a run are never stored.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, ParameterDefinition>,
    /// The declared isolation groups, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub isolation: BTreeMap<String, IsolationGroup>,
}

/// A `component` record: one component as stored, with its
/// configuration-only facts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ComponentRecord {
    /// The component's ID.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub id: ComponentId,
    /// Its name.
    pub name: String,
    /// Its role.
    pub role: ComponentRole,
    /// The kind of the factory that builds it; none for an object the
    /// program built.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The factory's version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The plugin that provides the factory, when its identity names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginIdentity>,
    /// The version of the factory's configuration format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_version: Option<u32>,
    /// Its configuration as stored: literals and unresolved references,
    /// derived settings included.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, ConfigurationValue>,
    /// The resources bound to each of the factory's dependency slots.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "BTreeMap<String, Vec<String>>"))]
    pub dependencies: BTreeMap<String, Vec<ResourceId>>,
    /// The binding of an object the program built, in place of a factory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
    /// The author's free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Its ports and declared facts.
    #[cfg_attr(feature = "schema", schemars(with = "Value"))]
    pub descriptor: ComponentDescriptor,
    /// When a reaction completes an input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<ReactionCompletion>,
    /// The output stream of each output port.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "BTreeMap<String, String>"))]
    pub streams: BTreeMap<PortId, StreamId>,
    /// Whether it starts with the instance.
    pub auto_start: bool,
    /// The resources the instance provides to it.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "BTreeSet<String>"))]
    pub resources: BTreeSet<ResourceId>,
    /// The plugin package the host reported for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_plugin: Option<PluginIdentity>,
    /// The stores, identity and settings the author named.
    #[serde(default, skip_serializing_if = "ComponentBindings::is_empty")]
    pub bindings: ComponentBindings,
    /// Set only on a component DrasiLib generated for another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<GeneratedFor>,
    /// The isolation group whose child instance runs it; none for the
    /// instance itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    /// The host that added it, for a host-owned component (4.7); none for a
    /// component of the author's configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The beginning of its data: an ID that is new with each request that adds the component,
    /// gives it another state store or names it in `begin_again`. A store on disk has it beside
    /// the data, and data with another beginning is not read. It is stored with the change that
    /// it belongs to, and no definition, no snapshot and no export has it. The child instance
    /// that runs an isolation group has the name of the group and a `/` before the ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beginning: Option<String>,
    /// Its input connections in the order its `inputs` are written, when
    /// nothing else keeps that order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_order: Vec<ConnectionKey>,
    /// The environment and parameter references that land in its
    /// configuration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ReferenceSite>,
    /// The ID its author wrote (6.3).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "BTreeSet<String>"))]
    pub authored_ids: BTreeSet<ComponentId>,
    /// The structural fields its author wrote whose stored value does not
    /// say so: an export writes each even when it equals its effective
    /// default (3.13).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored_fields: BTreeSet<AuthoredField>,
    /// What its entry names that the graph does not have yet, kept as
    /// written until a request resolves it.
    #[serde(default, skip_serializing_if = "Awaiting::is_empty")]
    pub awaiting: Awaiting,
}

/// What a component's entry names that the graph does not have yet: the
/// component waits for it (`lib/spec/graph_topology.qnt`, T2). Each part is
/// kept as written, names included, because it has no ID yet; the request
/// that adds or declares the part resolves it once, to its ID.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Awaiting {
    /// Each input whose producer, or whose port of its producer, is absent, with
    /// its position in `inputs`, in the order of their positions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<AwaitedInput>,
    /// The bootstrap provider it names, when it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap: Option<BootstrapProvider>,
}

impl Awaiting {
    /// Whether the component waits for nothing its entry names.
    pub fn is_empty(&self) -> bool {
        self.inputs.is_empty() && self.bootstrap.is_none()
    }
}

/// One input of a component that waits, as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AwaitedInput {
    /// Its position in the component's `inputs`.
    pub position: usize,
    /// The input as written. When `producer` is set, its `from` holds that
    /// ID: an export writes the producer's current name there.
    pub entry: InputEntry,
    /// The producer, when it is present and the input waits only for a port
    /// of it: the input names it by its ID, so a rename of the producer with
    /// `id` keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub producer: Option<ComponentId>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// A structural field of a component's entry that the author wrote and
/// whose stored home holds only its effective value (3.13, rule 5). The
/// fields kept in the record's bindings are stored as written and need no
/// mark.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum AuthoredField {
    /// `autoStart`.
    AutoStart,
    /// `bootstrap: inputs`.
    Bootstrap,
}

/// A field of an input whose stored home, the connection, keeps only its
/// effective value (3.13, rule 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum InputField {
    /// `toPort`, of a component that names its input ports after its producers.
    ToPort,
}

/// The stores, identity and settings an author named for a component, in
/// normal form.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
    /// Whether the author named none of them.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A component's `identity` as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum IdentityBinding {
    /// The named identity provider.
    Provider(String),
    /// `none`: no identity, even when the defaults name one.
    None,
}

/// The component, and its field, a generated component or resource was
/// generated for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct GeneratedFor {
    /// The component it serves.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub component: ComponentId,
    /// The field of that component that asked for it.
    pub field: String,
}

/// One environment or parameter reference: the field it was written in,
/// the expression as written, and where its resolved value is stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReferenceSite {
    /// The component whose entry the reference is written in; `field` is
    /// then relative to that entry, so that renaming the component changes
    /// nothing here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub component: Option<ComponentId>,
    /// The field of the definition, for example
    /// `instance.activationTimeoutMs`, or of the component's entry, for example
    /// `config.port`.
    pub field: String,
    /// The value as written, for example `${param:CAPACITY}`.
    pub expression: String,
    /// Where the resolved value is stored, in DrasiLib's stored form.
    pub address: Value,
}

/// A `connection` record: one connection as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ConnectionRecord {
    /// The subscriber's ID.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub subscriber: ComponentId,
    /// The subscriber's input port.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub input_port: PortId,
    /// The producer's ID.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub producer: ComponentId,
    /// The producer's output port.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub output_port: PortId,
    /// The relationship policy, in DrasiLib's stored form.
    pub policy: Value,
    /// Whether the connection waits for an endpoint the configuration does
    /// not declare.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unbound: bool,
    /// The environment and parameter references that land in it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ReferenceSite>,
    /// The fields of the subscriber's input the author wrote whose stored
    /// value does not say so: an export writes each even when it equals its
    /// effective default (3.13, rule 5).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub authored: BTreeSet<InputField>,
}

impl ConnectionRecord {
    /// The connection's key.
    pub fn key(&self) -> ConnectionKey {
        ConnectionKey {
            subscriber: self.subscriber.clone(),
            input_port: self.input_port.clone(),
            producer: self.producer.clone(),
            output_port: self.output_port.clone(),
        }
    }
}

/// A `resource` record: a declared store, secret store or identity
/// provider, a resource entry, or both, under one resource ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ResourceRecord {
    /// The resource's ID.
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub id: ResourceId,
    /// The declared resource, when the graph declares it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub specification: Option<ResourceSpecificationRecord>,
    /// Its entry: the settings the host's resolver builds it from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<ResourceEntry>,
    /// The resources it depends on, with the purpose each must have.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "schema", schemars(with = "BTreeMap<String, String>"))]
    pub dependencies: BTreeMap<ResourceId, String>,
    /// What a generated entry was generated for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ResourceOrigin>,
    /// The store, secret store or identity provider as declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declaration: Option<ProviderDeclaration>,
    /// The environment and parameter references that land in its entry or
    /// declaration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<ReferenceSite>,
}

/// A declared resource: its purpose, who owns it, and its binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ResourceSpecificationRecord {
    /// What the resource is to the components bound to it.
    pub purpose: String,
    /// Whether the graph owns it or borrows it.
    pub ownership: String,
    /// Its binding name.
    pub binding: String,
}

/// What a generated resource entry was generated for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
        #[cfg_attr(feature = "schema", schemars(with = "String"))]
        component: ComponentId,
        /// The slot's name.
        slot: String,
    },
    /// The graph as a whole.
    Graph,
}

/// A store, secret store or identity provider as declared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProviderDeclaration {
    /// Its name, its identity within its section.
    pub name: String,
    /// The section that declares it.
    pub role: ResourceRole,
    /// The provider factory kind, or `memory` or `application`.
    pub kind: String,
    /// The provider factory version the host resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The author's free text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `true` for a store that asks for a private, empty location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporary: Option<bool>,
    /// An identity provider's operator-fixed properties.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, String>,
    /// Its settings as written; references stay unresolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<BTreeMap<String, ConfigurationValue>>,
    /// The host that declared it, for a host-owned store or provider (4.7);
    /// none for one of the author's configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// What a request asks for once and no definition can say, as a change records it: a word
/// of the request, or the restart that DrasiLib adds. It names components by ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum ChangeDirective {
    /// Each of these components gets a new object, which goes on with the data.
    Replace(#[cfg_attr(feature = "schema", schemars(with = "Vec<String>"))] Vec<ComponentId>),
    /// Each of these components throws its data away and begins again, and so does each
    /// reader after it.
    BeginAgain(#[cfg_attr(feature = "schema", schemars(with = "Vec<String>"))] Vec<ComponentId>),
    /// The request makes these running components wait: each is stopped, and starts again
    /// when what it waits for is there. DrasiLib adds it, and no request can ask for it.
    Restart(#[cfg_attr(feature = "schema", schemars(with = "Vec<String>"))] Vec<ComponentId>),
}

impl ChangeDirective {
    /// The components that it names.
    pub fn components(&self) -> &[ComponentId] {
        match self {
            Self::Replace(components)
            | Self::BeginAgain(components)
            | Self::Restart(components) => components,
        }
    }
}

/// The JSON Schema of [`ConfigurationChange`].
#[cfg(feature = "schema")]
pub fn configuration_change_schema() -> Value {
    let generator = schemars::generate::SchemaSettings::draft07()
        .with_transform(schemars::transform::RecursiveTransform(
            crate::definition::optional_as_condition,
        ))
        .into_generator();
    generator
        .into_root_schema_for::<ConfigurationChange>()
        .to_value()
}
