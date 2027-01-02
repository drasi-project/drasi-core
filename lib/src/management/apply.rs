// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Applying a definition to an existing instance, previewing it and making
//! values permanent (7, 8.2).
//!
//! Every one of these is a request to the configuration owner: it compiles
//! the definition against the current state (7.2), resolves the words of the
//! request to IDs, checks the refusals of 7.3, and ends in
//! the one place a change is computed and committed (7.1). A preview stops
//! before the commit.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::configuration_change::{ChangeDirective, ChangeMode, ConfigurationChange};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::references::{self, Run};
use super::{AcceptanceReceipt, DesiredInstance};
use crate::application::supplied::{is_supplied, SuppliedObject};
use crate::definition::{
    DefinitionError, DefinitionIssue, GraphDefinition, Location, ProviderRegistry, ResourceRole,
    RoleSection,
};
use crate::graph::{
    ComponentConstruction, ComponentId, ComponentTypeRegistry, ConfigurationValue, GraphSnapshot,
    ResourceId,
};

/// How [`crate::DrasiLib::apply`] treats the definition.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ApplyMode {
    /// The definition is the whole graph: what it omits is removed.
    #[default]
    Replace,
    /// The definition adds and updates; nothing is removed (7.8).
    Merge,
}

/// How a change stops a component that it removes, and a reader that loses its sender with it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChangeStop {
    /// The component finishes the records that it has and those that wait for it
    /// ([`super::ChangeRequest::drain_then_stop`]).
    #[default]
    DrainThenStop,
    /// The component ends its work at once ([`super::ChangeRequest::stop_at_once`]).
    StopAtOnce,
}

/// The options of an apply, a preview or making values permanent (8.2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyOptions {
    /// Whether the definition is the whole graph or a merge.
    pub mode: ApplyMode,
    /// The request's idempotency ID; generated when omitted. A replayed
    /// request returns the original receipt and change.
    pub request_id: Option<String>,
    /// Refuse the request unless the configuration is at this revision;
    /// omitted, it applies to whatever is current.
    pub expected_revision: Option<u64>,
    /// The components that get a new object, by name
    /// ([`super::ChangeRequest::replace`]).
    pub replace: Vec<String>,
    /// The components that throw their data away and begin again, by name
    /// ([`super::ChangeRequest::begin_again`]).
    pub begin_again: Vec<String>,
    /// Whether the change is best effort or all-or-nothing; omitted, it is as
    /// the words of the request say, and best effort without one
    /// ([`super::ChangeRequest::all_or_nothing`]).
    pub change_mode: Option<ChangeMode>,
    /// The time limit of an all-or-nothing change; omitted, the one of the
    /// instance. A request with a time limit that is best effort is refused.
    pub time_limit: Option<std::time::Duration>,
    /// How the change stops what it stops; omitted, it is as the words of the request say,
    /// and [`ChangeStop::DrainThenStop`] without one.
    pub change_stop: Option<ChangeStop>,
}

/// What an apply accepted: its receipt, the change it made and what then
/// waits.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyOutcome {
    /// The revision the request was accepted as; for a request that changed
    /// nothing, the revision it kept.
    pub revision: u64,
    /// The request's receipt.
    pub receipt: AcceptanceReceipt,
    /// The change the request made. A request that changed nothing and
    /// carried no word kept its revision: its change has no operation
    /// and no directive, and is from and to that revision.
    pub change: ConfigurationChange,
    /// What waits in the graph as the request leaves it, and which waits
    /// the request makes and clears (`lib/spec/graph_topology.qnt`, V1): the
    /// same answer [`crate::DrasiLib::preview`] gives for it. A request sent
    /// again with its ID (a replay) answers with the waits of the stored
    /// configuration as it is now, and makes and clears nothing.
    pub findings: super::Findings,
}

impl ApplyOutcome {
    /// The request's ID: the one the request carried, or the one DrasiLib
    /// obtained from the configuration store for a request sent without one.
    /// [`crate::DrasiLib::receipt`] answers with this ID.
    pub fn request_id(&self) -> &str {
        &self.receipt.request_id
    }

    /// Whether the request changed nothing and kept the revision.
    pub fn unchanged(&self) -> bool {
        self.change.operations.is_empty()
            && self.change.directives.is_empty()
            && self.change.from_revision == self.change.revision
    }

    pub(crate) fn new(receipt: AcceptanceReceipt, findings: super::Findings) -> Self {
        let change = receipt
            .change
            .clone()
            .unwrap_or_else(|| empty_change(receipt.revision, &receipt.request_id));
        Self {
            revision: receipt.revision,
            receipt,
            change,
            findings,
        }
    }
}

/// The change of a request that changes nothing.
pub(crate) fn empty_change(revision: u64, request_id: &str) -> ConfigurationChange {
    ConfigurationChange {
        revision,
        from_revision: revision,
        request_id: request_id.to_owned(),
        owner: None,
        mode: ChangeMode::BestEffort,
        reverses: None,
        reason: None,
        operations: Vec::new(),
        directives: Vec::new(),
        erased_unread: Vec::new(),
    }
}

/// The references that [`crate::management::Request::make_permanent`] makes
/// permanent. A secret reference is never selected (3.10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermanentValues {
    /// Every environment and parameter reference.
    All,
    /// The references to these parameters.
    Parameters(Vec<String>),
    /// The references to these environment variables.
    Environment(Vec<String>),
}

impl PermanentValues {
    fn selects(&self, word: &str, name: &str) -> bool {
        match (self, word) {
            (Self::All, "env:" | "env-json:" | "param:") => true,
            (Self::Parameters(names), "param:") => names.iter().any(|each| each == name),
            (Self::Environment(names), "env:" | "env-json:") => {
                names.iter().any(|each| each == name)
            }
            _ => false,
        }
    }
}

/// What a definition request asks the configuration owner for.
#[derive(Debug, Clone, Serialize)]
pub(crate) enum DefinitionRequest {
    /// Apply `definition` in `mode`; a merge also removes the author's
    /// components `removals` names.
    Apply {
        definition: Box<GraphDefinition>,
        mode: ApplyMode,
        words: Words,
        removals: Vec<String>,
        /// The object that the program built for the component of this name, which is the
        /// one entry of the definition.
        #[serde(skip_serializing_if = "Option::is_none")]
        object: Option<(String, SuppliedObject)>,
    },
    /// Make the `selection` of references permanent.
    Permanent {
        selection: PermanentValues,
        words: Words,
    },
    /// A host's change of its own components (4.7).
    Host(super::HostChange),
}

impl DefinitionRequest {
    /// The object of the program that comes with the request.
    pub(crate) fn object(&self) -> Option<&SuppliedObject> {
        match self {
            Self::Apply { object, .. } => object.as_ref().map(|(_, object)| object),
            _ => None,
        }
    }

    /// The name of the component whose object comes with the request.
    pub(crate) fn supplied_component(&self) -> Option<&str> {
        match self {
            Self::Apply { object, .. } => object.as_ref().map(|(name, _)| name.as_str()),
            _ => None,
        }
    }

    /// The host whose own components the request changes; none for an
    /// author's request.
    pub(crate) fn owner(&self) -> Option<&str> {
        match self {
            Self::Host(change) => Some(&change.owner),
            _ => None,
        }
    }
}

/// Where a component of `desired` is written in a definition:
/// `<section>.<name>`.
pub(crate) fn component_location(desired: &DesiredInstance, id: &ComponentId) -> Option<String> {
    desired
        .topology
        .components
        .iter()
        .find(|component| component.descriptor.id() == id)
        .map(|component| {
            Location::root()
                .key(RoleSection::of(component.role).key())
                .key(component.name.as_str())
                .as_str()
                .to_owned()
        })
}

/// The names of the components of `desired` whose object the program supplied.
pub(crate) fn supplied(desired: &DesiredInstance) -> Vec<String> {
    let components = desired.topology.components.iter();
    let supplied = components.filter(|component| component.construction.is_supplied());
    supplied
        .map(|component| component.name.to_string())
        .collect()
}

/// The names of the components with an object that the program supplied: those of `accepted`,
/// and those that `graph` still has, because a component that leaves has its object until its
/// node is gone (`holdsSupplied` of `lib/spec/drasilib_unit.qnt`). Read `accepted` first: an
/// object that comes in between is then not missed.
pub(crate) fn held_supplied(accepted: &DesiredInstance, graph: &GraphSnapshot) -> Vec<String> {
    let mut held: BTreeSet<String> = supplied(accepted).into_iter().collect();
    let nodes = graph.nodes.iter().filter(|node| {
        let settings = graph.specifications.get(node.descriptor.id());
        settings.is_some_and(|it| is_supplied(&it.implementation))
    });
    held.extend(nodes.map(|node| node.name.to_string()));
    held.into_iter().collect()
}

/// The declared component of `desired` named `name`: not one DrasiLib
/// generated.
pub(crate) fn declared<'d>(desired: &'d DesiredInstance, name: &str) -> Option<&'d ComponentId> {
    desired
        .topology
        .components
        .iter()
        .filter(|component| {
            desired
                .configuration
                .origin(component.descriptor.id())
                .is_none()
        })
        .find(|component| component.name.as_str() == name)
        .map(|component| component.descriptor.id())
}

/// `compiled`, the merge of a definition's entries into `current`
/// ([`crate::definition::compile_merge`]), laid over `current` (7.8): each
/// entry's component, with what was generated for it and its input
/// connections, replaces the one it matched or is added; everything else
/// `current` has is kept as it is. The instance-wide parts (providers,
/// parameters, `graph`, `defaults`, `instance`) are the merge's. A generated resource
/// that nothing uses any more is dropped, as a whole compile would not make
/// it.
pub(crate) fn overlay(current: &DesiredInstance, compiled: DesiredInstance) -> DesiredInstance {
    let mut desired = current.clone();
    let entries: BTreeSet<ComponentId> = compiled
        .topology
        .components
        .iter()
        .map(|component| component.descriptor.id().clone())
        .collect();
    detach(&mut desired, &entries, false);
    let added = compiled.topology;
    let topology = &mut desired.topology;
    topology.components.extend(added.components);
    topology.relationships.extend(added.relationships);
    topology
        .boundary_relationships
        .extend(added.boundary_relationships);
    topology
        .component_resources
        .extend(added.component_resources);
    topology.component_plugins.extend(added.component_plugins);
    for resource in added.resources {
        topology.resources.retain(|each| each.id != resource.id);
        topology.resources.push(resource);
    }
    topology
        .resource_configurations
        .extend(added.resource_configurations);
    topology
        .resource_dependencies
        .extend(added.resource_dependencies);
    let record = compiled.configuration;
    desired.configuration.components.extend(record.components);
    desired
        .configuration
        .resource_origins
        .extend(record.resource_origins);
    desired.configuration.references.extend(record.references);
    desired.providers = compiled.providers;
    desired.parameters = compiled.parameters;
    desired.graph = compiled.graph;
    desired.topology.log = super::log_of(desired.graph.as_ref());
    desired.defaults = compiled.defaults;
    desired.instance = compiled.instance;
    drop_unused(&mut desired);
    desired
}

/// `desired` without the components `removed`, what was generated for them,
/// their connections and the resources generated for their
/// slots; a generated resource that nothing uses any more goes with them.
pub(crate) fn without(
    desired: &DesiredInstance,
    removed: &BTreeSet<ComponentId>,
) -> DesiredInstance {
    let mut desired = desired.clone();
    detach(&mut desired, removed, true);
    drop_unused(&mut desired);
    desired
}

/// The components of `desired` that stay when `removed` go and read one of
/// them: through a connection (an input or a bootstrap provider), or
/// through an input that waits for a port of its producer and names it by
/// its ID. A component generated for another counts as the one
/// it was generated for. Each is compiled again from its export, so that
/// what it reads from a removed component waits for that name
/// (`lib/spec/graph_topology.qnt`, T2, T3).
pub(crate) fn readers_of(
    desired: &DesiredInstance,
    removed: &BTreeSet<ComponentId>,
) -> BTreeSet<ComponentId> {
    let origin = |id: &ComponentId| -> ComponentId {
        desired
            .configuration
            .origin(id)
            .map_or_else(|| id.clone(), |origin| origin.component.clone())
    };
    let gone = |id: &ComponentId| removed.contains(id) || removed.contains(&origin(id));
    let mut readers: BTreeSet<ComponentId> = desired
        .topology
        .relationships
        .iter()
        .map(|relationship| &relationship.definition)
        .filter(|edge| gone(&edge.from.component) && !gone(&edge.to.component))
        .map(|edge| origin(&edge.to.component))
        .collect();
    readers.extend(
        desired
            .configuration
            .components
            .iter()
            .filter(|(id, record)| {
                !gone(id)
                    && record.awaiting.inputs.iter().any(|input| {
                        input
                            .producer
                            .as_ref()
                            .is_some_and(|producer| removed.contains(producer))
                    })
            })
            .map(|(id, _)| origin(id)),
    );
    readers
}

/// Takes `components` out of `desired`, with what was generated for them,
/// their input connections and the resources generated for their
/// slots. For a component `removed` for good its output connections
/// go too; otherwise it is about to be laid over again, and the reference
/// sites of declared stores and providers go, because the compile it comes
/// from records them again.
fn detach(desired: &mut DesiredInstance, components: &BTreeSet<ComponentId>, removed: bool) {
    use super::ResourceOrigin as O;
    let mut replaced = components.clone();
    replaced.extend(
        desired
            .topology
            .components
            .iter()
            .filter(|component| {
                desired
                    .configuration
                    .origin(component.descriptor.id())
                    .is_some_and(|origin| components.contains(&origin.component))
            })
            .map(|component| component.descriptor.id().clone()),
    );
    let stale: BTreeSet<ResourceId> = desired
        .configuration
        .resource_origins
        .iter()
        .filter(|(_, origin)| match origin {
            O::Slot { component, .. } => replaced.contains(component),
            _ => false,
        })
        .map(|(resource, _)| resource.clone())
        .collect();
    let connected = |edge: &crate::graph::EdgeDefinition| {
        replaced.contains(&edge.to.component) || removed && replaced.contains(&edge.from.component)
    };
    let topology = &mut desired.topology;
    topology
        .components
        .retain(|component| !replaced.contains(component.descriptor.id()));
    for relationships in [&mut topology.relationships, &mut topology.boundary_relationships] {
        relationships.retain(|edge| !connected(&edge.definition));
    }
    topology
        .component_resources
        .retain(|id, _| !replaced.contains(id));
    topology
        .component_plugins
        .retain(|id, _| !replaced.contains(id));
    topology
        .resources
        .retain(|resource| !stale.contains(&resource.id));
    topology
        .resource_configurations
        .retain(|id, _| !stale.contains(id));
    topology
        .resource_dependencies
        .retain(|id, _| !stale.contains(id));
    let configuration = &mut desired.configuration;
    configuration
        .components
        .retain(|id, _| !replaced.contains(id));
    for record in configuration.components.values_mut() {
        record.inputs.retain(|edge| !connected(edge));
    }
    configuration
        .resource_origins
        .retain(|id, _| !stale.contains(id));
    configuration.references.retain(|site| {
        !site
            .component
            .as_ref()
            .is_some_and(|component| replaced.contains(component))
            && match &site.address {
                super::ReferenceAddress::Configuration { component, .. } => {
                    !replaced.contains(component)
                }
                super::ReferenceAddress::Provider { .. } => removed,
            }
    });
}

/// Drops each generated resource nothing in `desired` uses: an entry for a
/// component's slot or a store.
fn drop_unused(desired: &mut DesiredInstance) {
    use super::ResourceOrigin as O;
    let topology = &desired.topology;
    let mut used: BTreeSet<ResourceId> = BTreeSet::new();
    for component in &topology.components {
        if let ComponentConstruction::Factory(specification) = &component.construction {
            used.extend(specification.dependencies.values().flatten().cloned());
            used.extend(
                specification
                    .configuration
                    .values()
                    .flat_map(ConfigurationValue::resources)
                    .cloned(),
            );
        }
    }
    used.extend(topology.component_resources.values().flatten().cloned());
    // No component names the store of the log.
    let log = super::log_of(desired.graph.as_ref());
    used.extend(log.map(|log| log.store));
    for (resource, origin) in &desired.configuration.resource_origins {
        let collectable = matches!(
            origin,
            O::Slot { .. }
                | O::Provider {
                    role: ResourceRole::StateStore,
                    ..
                }
        );
        if !collectable {
            used.insert(resource.clone());
        }
    }
    for resource in &topology.resources {
        if !desired
            .configuration
            .resource_origins
            .contains_key(&resource.id)
        {
            used.insert(resource.id.clone());
        }
    }
    topology.include_resource_dependencies(&mut used);
    let topology = &mut desired.topology;
    topology
        .resources
        .retain(|resource| used.contains(&resource.id));
    topology
        .resource_configurations
        .retain(|id, _| used.contains(id));
    topology
        .resource_dependencies
        .retain(|id, _| used.contains(id));
    desired
        .configuration
        .resource_origins
        .retain(|id, _| used.contains(id));
}

/// The words of a request, by the names of its components.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Words {
    pub(crate) replace: Vec<String>,
    pub(crate) begin_again: Vec<String>,
}

impl Words {
    pub(crate) fn is_empty(&self) -> bool {
        self.replace.is_empty() && self.begin_again.is_empty()
    }

    /// Each word as a change stores it, for a request that produces `proposed`.
    /// `cannot` says why the graph cannot do what a word asks of a component; its first
    /// value is whether the component is to begin again.
    ///
    /// # Errors
    ///
    /// Returns an error at the place of each name that is no component of `proposed`, and
    /// of each component for which `cannot` has a reason.
    pub(crate) fn by_id(
        &self,
        proposed: &DesiredInstance,
        cannot: impl Fn(bool, &ComponentId) -> Option<String>,
    ) -> Result<Vec<ChangeDirective>, DefinitionError> {
        type Word = fn(Vec<ComponentId>) -> ChangeDirective;
        let words: [(&str, &[String], Word); 2] = [
            ("replace", &self.replace, ChangeDirective::Replace),
            (
                "begin_again",
                &self.begin_again,
                ChangeDirective::BeginAgain,
            ),
        ];
        let mut issues = Vec::new();
        let mut resolved = Vec::new();
        for (word, names, directive) in words {
            let mut ids = Vec::new();
            for (index, name) in names.iter().enumerate() {
                let refusal = match declared(proposed, name) {
                    None => Some(format!(
                        "`{word}` names `{name}`, which is not a component of the configuration the request produces"
                    )),
                    Some(id) => {
                        ids.push(id.clone());
                        let cannot = cannot(word == "begin_again", id);
                        cannot.map(|reason| format!("`{word}` of component `{name}`: {reason}"))
                    }
                };
                let location = Location::root().key(word).index(index);
                issues.extend(refusal.map(|it| DefinitionIssue::new(location.as_str(), it)));
            }
            if !ids.is_empty() {
                resolved.push(directive(ids));
            }
        }
        match issues.is_empty() {
            true => Ok(resolved),
            false => Err(DefinitionError { issues }),
        }
    }
}

/// The JSON type a configuration schema gives the position `tokens` below
/// one of its fields.
fn schema_type(schema: &crate::graph::ConfigurationSchema, tokens: &[String]) -> Option<String> {
    let (first, rest) = tokens.split_first()?;
    let field = schema.fields.get(first.as_str())?;
    if rest.is_empty() && field.constraint.is_none() {
        use crate::graph::ConfigurationType as T;
        return match field.value_type {
            T::Boolean => Some("boolean".into()),
            T::Integer => Some("integer".into()),
            T::String => Some("string".into()),
            T::Object | T::Array | T::Json => None,
        };
    }
    let constraint = field.constraint.as_ref()?;
    let mut position = constraint.position();
    for token in rest {
        position = if token.parse::<usize>().is_ok() {
            position.item()
        } else {
            position.member(token)
        };
    }
    position.json_type().map(str::to_owned)
}

/// The references of one stored value made permanent: whole references
/// picked by `selected` become the values `typed` gives them, picked
/// parameters inside longer strings become their text, and the rest stays
/// as written. Returns whether anything changed.
fn permanent_strings(
    value: &mut Value,
    run: &Run<'_>,
    selected: &mut dyn FnMut(&str, &str) -> bool,
    issues: &mut Vec<String>,
) -> bool {
    match value {
        Value::String(text) if crate::definition::holds_reference(text) => {
            match references::make_permanent(text, run, &mut *selected) {
                Ok(Some(resolved)) => {
                    *value = match resolved {
                        // A whole value read as JSON takes the type its
                        // setting takes; the caller checks it reads back.
                        Value::String(text) => serde_json::from_str::<Value>(text.trim())
                            .ok()
                            .filter(|parsed| !parsed.is_string())
                            .unwrap_or(Value::String(text)),
                        other => other,
                    };
                    true
                }
                Ok(None) => false,
                Err(message) => {
                    issues.push(format!("`{text}`: {message}"));
                    false
                }
            }
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= permanent_strings(item, run, selected, issues);
            }
            changed
        }
        Value::Object(members) => {
            let mut changed = false;
            for member in members.values_mut() {
                changed |= permanent_strings(member, run, selected, issues);
            }
            changed
        }
        _ => false,
    }
}

/// `value`, an authored setting the configuration record keeps as written,
/// with its picked references made permanent. A whole reference to text
/// that reads as a number or a boolean takes that type only when the
/// setting takes it.
fn permanent_setting<T: Serialize + serde::de::DeserializeOwned>(
    value: &T,
    run: &Run<'_>,
    selected: &mut dyn FnMut(&str, &str) -> bool,
    issues: &mut Vec<String>,
) -> Option<T> {
    let original = serde_json::to_value(value).ok()?;
    let mut changed = original.clone();
    if !permanent_strings(&mut changed, run, selected, issues) {
        return None;
    }
    if let Ok(typed) = serde_json::from_value(changed.clone()) {
        return Some(typed);
    }
    // Text that only looked like a number or a boolean stays text.
    let mut text = original;
    permanent_text(&mut text, run, selected);
    serde_json::from_value(text).ok()
}

fn permanent_text(value: &mut Value, run: &Run<'_>, selected: &mut dyn FnMut(&str, &str) -> bool) {
    match value {
        Value::String(text) if crate::definition::holds_reference(text) => {
            if let Ok(Some(resolved)) = references::make_permanent(text, run, &mut *selected) {
                *value = resolved;
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| permanent_text(item, run, selected)),
        Value::Object(members) => members
            .values_mut()
            .for_each(|member| permanent_text(member, run, selected)),
        _ => {}
    }
}

/// The environment value a stored `config` reference to the
/// configuration resource reads, when it is not a secret and `selection`
/// picks it.
fn environment_value(
    value: &ConfigurationValue,
    selection: &PermanentValues,
    picked: &mut BTreeSet<String>,
) -> Option<Result<Value, String>> {
    let (key, default) = match value {
        ConfigurationValue::Reference {
            resource,
            key,
            secret: false,
        } if resource.as_str() == crate::definition::CONFIGURATION_RESOURCE => (key, None),
        ConfigurationValue::Fallback {
            resource,
            key,
            default,
        } if resource.as_str() == crate::definition::CONFIGURATION_RESOURCE => (key, Some(default)),
        _ => return None,
    };
    let (word, name) = key.split_at(key.find(':')? + 1);
    if !selection.selects(word, name) {
        return None;
    }
    picked.insert(format!("{word}{name}"));
    Some(match (std::env::var(name), default) {
        (Ok(text), _) if word == "env-json:" => serde_json::from_str(&text)
            .map_err(|error| format!("`${{{key}}}` is not JSON: {error}")),
        (Ok(text), _) => Ok(Value::String(text)),
        (Err(_), Some(default)) => Ok(default.clone()),
        (Err(_), None) => Err(format!("the environment variable {name} is unset")),
    })
}

/// Makes the environment references of a stored configuration that
/// `selection` picks literals, of the type `json_type` gives each position.
fn permanent_configuration(
    value: &mut ConfigurationValue,
    pointer: &mut Vec<String>,
    json_type: &dyn Fn(&[String]) -> Option<String>,
    selection: &PermanentValues,
    picked: &mut BTreeSet<String>,
    issues: &mut Vec<String>,
) {
    if let Some(resolved) = environment_value(value, selection, picked) {
        match resolved {
            Ok(resolved) => {
                *value = ConfigurationValue::Literal(references::coerce(
                    resolved,
                    json_type(pointer).as_deref(),
                ))
            }
            Err(message) => issues.push(message),
        }
        return;
    }
    match value {
        ConfigurationValue::Object(members) => {
            for (key, member) in members.iter_mut() {
                pointer.push(key.to_string());
                permanent_configuration(member, pointer, json_type, selection, picked, issues);
                pointer.pop();
            }
        }
        ConfigurationValue::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                pointer.push(index.to_string());
                permanent_configuration(item, pointer, json_type, selection, picked, issues);
                pointer.pop();
            }
        }
        _ => {}
    }
}

fn permanent_map(
    configuration: &mut BTreeMap<std::sync::Arc<str>, ConfigurationValue>,
    json_type: &dyn Fn(&[String]) -> Option<String>,
    selection: &PermanentValues,
    picked: &mut BTreeSet<String>,
    issues: &mut Vec<String>,
) {
    for (key, value) in configuration.iter_mut() {
        let mut pointer = vec![key.to_string()];
        permanent_configuration(value, &mut pointer, json_type, selection, picked, issues);
    }
}

/// The parameters the references of `desired` use.
fn used_parameters(desired: &DesiredInstance) -> BTreeSet<String> {
    let mut texts: Vec<String> = desired
        .configuration
        .references
        .iter()
        .map(|site| site.expression.clone())
        .collect();
    let mut collect = |value: Option<Value>| {
        fn walk(value: &Value, texts: &mut Vec<String>) {
            match value {
                Value::String(text) => texts.push(text.clone()),
                Value::Array(items) => items.iter().for_each(|item| walk(item, texts)),
                Value::Object(members) => members.values().for_each(|member| walk(member, texts)),
                _ => {}
            }
        }
        if let Some(value) = value {
            walk(&value, &mut texts);
        }
    };
    collect(serde_json::to_value(&desired.instance).ok());
    collect(serde_json::to_value(&desired.defaults).ok());
    collect(serde_json::to_value(&desired.configuration.components).ok());
    collect(serde_json::to_value(&desired.providers).ok());
    texts
        .iter()
        .flat_map(|text| references::parameters_of(text))
        .collect()
}

/// `current` with the references `selection` picks made permanent (3.10,
/// 3.11): each is resolved with the values of `run` and stored as a literal,
/// its reference site is gone, and a parameter declaration only those
/// references used is removed. It changes the stored state directly, so it
/// needs no export of it.
///
/// A secret is never picked: a `${secret:...}` reference, and an
/// environment reference at a setting the plugin marks secret, are stored as
/// secret references and left as they are.
pub(crate) fn make_permanent(
    current: &DesiredInstance,
    component_types: &ComponentTypeRegistry,
    providers: &ProviderRegistry,
    run: &Run<'_>,
    selection: &PermanentValues,
) -> Result<DesiredInstance, DefinitionError> {
    let mut problems = Vec::new();
    if let PermanentValues::Parameters(names) = selection {
        for name in names {
            if !current.parameters.contains_key(name) {
                problems.push(DefinitionIssue::new(
                    Location::root().key("parameters").key(name).as_str(),
                    format!("parameter `{name}` is not declared"),
                ));
            }
        }
    }
    let mut desired = references::resolve(current, run.parameters)?.desired;
    let before = used_parameters(&desired);
    let mut picked: BTreeSet<String> = BTreeSet::new();
    let mut issues = Vec::new();
    let mut select = |word: &str, name: &str| {
        let selected = selection.selects(word, name);
        if selected {
            picked.insert(format!("{word}{name}"));
        }
        selected
    };
    // Reference sites: the value is already where the site lands.
    let mut sites = Vec::new();
    for mut site in std::mem::take(&mut desired.configuration.references) {
        match references::make_permanent(&site.expression, run, &mut select) {
            Ok(Some(Value::String(text))) if crate::definition::holds_reference(&text) => {
                site.expression = text;
                sites.push(site);
            }
            Ok(Some(_)) => {}
            Ok(None) => sites.push(site),
            Err(message) => {
                issues.push(format!("`{}`: {message}", site.expression));
                sites.push(site);
            }
        }
    }
    desired.configuration.references = sites;
    // The settings the record keeps as written.
    if let Some(instance) = &desired.instance {
        if let Some(changed) = permanent_setting(instance, run, &mut select, &mut issues) {
            desired.instance = Some(changed);
        }
    }
    if let Some(defaults) = &desired.defaults {
        if let Some(changed) = permanent_setting(defaults, run, &mut select, &mut issues) {
            desired.defaults = Some(changed);
        }
    }
    for record in desired.configuration.components.values_mut() {
        if let Some(changed) = permanent_setting(&record.bindings, run, &mut select, &mut issues) {
            record.bindings = changed;
        }
    }
    // Environment references in `config`, of components and of providers.
    for component in &mut desired.topology.components {
        let ComponentConstruction::Factory(specification) = &mut component.construction else {
            continue;
        };
        let component_type = component_types.get(&specification.implementation).cloned();
        let json_type = |tokens: &[String]| {
            component_type.as_ref().and_then(|component_type| {
                schema_type(&component_type.descriptor().configuration, tokens)
            })
        };
        permanent_map(
            &mut specification.configuration,
            &json_type,
            selection,
            &mut picked,
            &mut issues,
        );
    }
    let offered = providers.descriptors();
    let mut entries: Vec<(ResourceId, ResourceRole, String)> = Vec::new();
    for provider in &mut desired.providers {
        let descriptor = offered.iter().find(|descriptor| {
            descriptor.role == provider.role
                && descriptor.implementation.name.as_ref() == provider.kind
                && provider
                    .version
                    .as_deref()
                    .is_none_or(|version| descriptor.implementation.version.as_ref() == version)
        });
        let json_type = |tokens: &[String]| {
            descriptor.and_then(|each| schema_type(&each.configuration, tokens))
        };
        if let Some(config) = &mut provider.config {
            permanent_map(config, &json_type, selection, &mut picked, &mut issues);
        }
        if let Some(resource) = super::provider_resource(provider.role, &provider.name) {
            entries.push((resource, provider.role, provider.name.clone()));
        }
    }
    // A provider's resource entry holds its configuration too.
    for (resource, section, name) in entries {
        let Some(config) = desired
            .providers
            .iter()
            .find(|provider| provider.role == section && provider.name == name)
            .and_then(|provider| provider.config.clone())
        else {
            continue;
        };
        use drasi_contracts::resources::ProviderReference;
        if let Some(
            crate::graph::ResourceEntry::SecretStore {
                provider: ProviderReference::Factory(selector),
            }
            | crate::graph::ResourceEntry::IdentityProvider {
                provider: ProviderReference::Factory(selector),
                ..
            }
            | crate::graph::ResourceEntry::StateStore {
                provider: ProviderReference::Factory(selector),
                ..
            },
        ) = desired.topology.resource_configurations.get_mut(&resource)
        {
            for (key, value) in config {
                if selector.configuration.contains_key(&key) {
                    selector.configuration.insert(key, value);
                }
            }
        }
        // A provider's entry depends on exactly the resources its settings
        // read from, which a value made permanent no longer does.
        if let Some(entry) = desired.topology.resource_configurations.get(&resource) {
            let reads = super::provider_dependencies(entry);
            if reads.is_empty() {
                desired.topology.resource_dependencies.remove(&resource);
            } else {
                desired
                    .topology
                    .resource_dependencies
                    .insert(resource, reads);
            }
        }
    }
    if let PermanentValues::Environment(names) = selection {
        for name in names {
            if !picked.contains(&format!("env:{name}"))
                && !picked.contains(&format!("env-json:{name}"))
            {
                problems.push(DefinitionIssue::new(
                    "",
                    format!(
                        "no environment reference to `{name}` outside a secret setting is stored; a secret is never made permanent"
                    ),
                ));
            }
        }
    }
    problems.extend(
        issues
            .into_iter()
            .map(|message| DefinitionIssue::new("", message)),
    );
    if !problems.is_empty() {
        return Err(DefinitionError { issues: problems });
    }
    let after = used_parameters(&desired);
    desired
        .parameters
        .retain(|name, _| !before.contains(name) || after.contains(name));
    drop_unused_resolver(&mut desired);
    Ok(desired)
}

/// Drops the environment resolver when no stored `config` reads it any more.
fn drop_unused_resolver(desired: &mut DesiredInstance) {
    let Ok(resolver) = ResourceId::try_new(crate::definition::CONFIGURATION_RESOURCE) else {
        return;
    };
    let reads = |configuration: &BTreeMap<std::sync::Arc<str>, ConfigurationValue>| {
        configuration
            .values()
            .any(|value| value.resources().contains(&&resolver))
    };
    let used = desired.topology.components.iter().any(|component| {
        matches!(&component.construction, ComponentConstruction::Factory(specification) if reads(&specification.configuration))
    }) || desired
        .providers
        .iter()
        .any(|provider| provider.config.as_ref().is_some_and(reads));
    if !used {
        desired
            .topology
            .resources
            .retain(|resource| resource.id != resolver);
        desired.topology.resource_configurations.remove(&resolver);
        desired.topology.resource_dependencies.remove(&resolver);
        desired.configuration.resource_origins.remove(&resolver);
    }
}
