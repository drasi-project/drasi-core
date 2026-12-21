// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The configuration change between two desired states (7.3, 7.4).
//!
//! A desired state is split into records ([`configuration_records`]): the
//! `instance` settings, the `graph` (its ID, `defaults`, parameter
//! declarations and pipe requirements), one record per resource ID, one per
//! component ID and one per connection. Every stored fact belongs to exactly
//! one record, so [`apply_change`] can put a state back together from them:
//! applying `diff(a, b)` to `a` gives `b`.
//!
//! - A **resource** record holds what the state has under one resource ID:
//!   its declaration in the graph, its entry, its dependencies, what it was
//!   generated for, and the store, secret store or identity provider
//!   declared under that ID (a declared one is keyed by the ID its entry
//!   has, `state-store/<name>`, `secret-store/<name>` or `identity-provider/<name>`, even
//!   while nothing uses it and it has no entry).
//! - A **component** record holds the component as stored (name, role,
//!   kind, version, configuration with its derived settings, dependency
//!   bindings, ports, streams, `autoStart`, `inputMerge`), its recovery
//!   assertion, `waitForSubscribers`, its control inputs and the producers it
//!   subscribes to, and its configuration-only facts: description,
//!   bindings, origin and input order.
//! - A **connection** record holds the pipe and policy of one connection.
//! - Each environment or parameter reference site belongs to the record its
//!   value lands in. Sites are compared by expression: a changed `${...}` is
//!   an update even when it resolves to the same value.
//!
//! A record is added or deleted when its key appears or goes, and updated
//! when any part of it differs. Generated components and resources are
//! records like any other. Retiring a recovery domain is not a stored
//! fact: it is the one-time `retire` directive (7.5).
//!
//! Both states must be resolved with the values of one run: a setting an
//! environment or parameter reference fills holds the value it last
//! resolved to, and a value that changed only because the environment did
//! is not a difference the request caused. [`diff_in_run`] resolves both
//! states with the values of the run before it diffs them.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::Context;
use drasi_contracts::configuration_change::{
    self as change, ChangeRecord, ConfigurationOperation, ConnectionKey, RecordKey,
};
use drasi_contracts::definition::InputMerge;
use serde_json::Value;

use super::{
    references, AuthoredInput, ComponentBindings, ComponentRecord, DesiredInstance,
    DesiredProvider, GeneratedFor, IdentityBinding, ReferenceSite, ResourceOrigin,
};
use crate::graph::{
    BindingToken, ComponentConstruction, ComponentName, ComponentSpecification, DesiredComponent,
    DesiredRelationship, DesiredTopology, EdgeDefinition, Endpoint, ImplementationIdentity,
    InputMergePolicy, LifecyclePolicy, PipeRequirements, RecoveryRequirement, ResourceId,
    ResourceSpecification,
};

#[cfg(test)]
mod tests;

/// The operations that change `before` into `after`, in the order of their
/// keys: instance, graph, resources, components, connections, and within
/// each by key. It is pure, and two computations give identical operations.
///
/// Both states must be resolved with the values of one run; use
/// [`diff_in_run`] for a stored state whose references were resolved in an
/// earlier run. Updates carry no plan: the configuration owner attaches the
/// plan its planner returns for each updated component
/// ([`ConfigurationOperation::set_plan`]).
///
/// # Errors
///
/// Returns [`crate::DrasiError::InvalidConfig`] for a state whose facts
/// name a component or connection it does not have.
pub fn diff(
    before: &DesiredInstance,
    after: &DesiredInstance,
) -> crate::error::Result<Vec<ConfigurationOperation>> {
    operations(before, after).map_err(crate::DrasiError::invalid_config_cause)
}

/// [`diff`] of `before` and `after` with every environment and parameter
/// reference of each resolved with the values of this run: `parameters`
/// and the process environment. A reference that does not resolve keeps the
/// value it last resolved to.
///
/// # Errors
///
/// As for [`diff`].
pub fn diff_in_run(
    before: &DesiredInstance,
    after: &DesiredInstance,
    parameters: &BTreeMap<String, Value>,
) -> crate::error::Result<Vec<ConfigurationOperation>> {
    diff(
        &references::refresh(before, parameters),
        &references::refresh(after, parameters),
    )
}

/// The records of `desired`, by key.
///
/// # Errors
///
/// As for [`diff`].
pub fn configuration_records(
    desired: &DesiredInstance,
) -> crate::error::Result<BTreeMap<RecordKey, ChangeRecord>> {
    records(desired).map_err(crate::DrasiError::invalid_config_cause)
}

/// `before` with `operations` applied: each addition adds a record it does
/// not have, and each update and deletion finds the record exactly as its
/// before-image says. The format versions and the graph revision are kept
/// from `before`.
///
/// # Errors
///
/// Returns [`crate::DrasiError::InvalidConfig`] when an operation does not
/// match `before`, or a record cannot be stored.
pub fn apply_change(
    before: &DesiredInstance,
    operations: &[ConfigurationOperation],
) -> crate::error::Result<DesiredInstance> {
    apply(before, operations).map_err(crate::DrasiError::invalid_config_cause)
}

fn operations(
    before: &DesiredInstance,
    after: &DesiredInstance,
) -> anyhow::Result<Vec<ConfigurationOperation>> {
    let (mut old, new) = (records(before)?, records(after)?);
    let mut operations = Vec::new();
    for (key, record) in new {
        match old.remove(&key) {
            None => operations.push((key, ConfigurationOperation::Added { record })),
            Some(previous) if previous != record => operations.push((
                key,
                ConfigurationOperation::Updated {
                    before: previous,
                    after: record,
                    plan: None,
                },
            )),
            Some(_) => {}
        }
    }
    operations.extend(
        old.into_iter()
            .map(|(key, before)| (key, ConfigurationOperation::Deleted { before })),
    );
    operations.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(operations
        .into_iter()
        .map(|(_, operation)| operation)
        .collect())
}

fn apply(
    before: &DesiredInstance,
    operations: &[ConfigurationOperation],
) -> anyhow::Result<DesiredInstance> {
    let mut current = records(before)?;
    for operation in operations {
        let key = operation.key();
        match operation {
            ConfigurationOperation::Added { record } => {
                anyhow::ensure!(
                    !matches!(key, RecordKey::Instance | RecordKey::Graph),
                    "the {key} record is never added"
                );
                anyhow::ensure!(
                    current.insert(key.clone(), record.clone()).is_none(),
                    "{key} is added, and the configuration already has it"
                );
            }
            ConfigurationOperation::Updated { before, after, .. } => {
                anyhow::ensure!(
                    before.key() == key,
                    "an update of {key} changes the record's key"
                );
                let slot = current
                    .get_mut(&key)
                    .with_context(|| format!("{key} is updated, and the configuration lacks it"))?;
                anyhow::ensure!(
                    slot == before,
                    "{key} is updated from a record that differs from the configuration's"
                );
                *slot = after.clone();
            }
            ConfigurationOperation::Deleted { before } => {
                anyhow::ensure!(
                    !matches!(key, RecordKey::Instance | RecordKey::Graph),
                    "the {key} record is never deleted"
                );
                let removed = current
                    .remove(&key)
                    .with_context(|| format!("{key} is deleted, and the configuration lacks it"))?;
                anyhow::ensure!(
                    &removed == before,
                    "{key} is deleted as a record that differs from the configuration's"
                );
            }
        }
    }
    compose(before, current)
}

/// The resource a declared store, secret store or identity provider is
/// keyed by.
fn provider_key(provider: &DesiredProvider) -> anyhow::Result<ResourceId> {
    super::record::provider_resource(provider.role, &provider.name).with_context(|| {
        format!(
            "{} declares `{}`, which names no resource",
            provider.role.section(),
            provider.name
        )
    })
}

fn connection_key(edge: &EdgeDefinition) -> ConnectionKey {
    ConnectionKey {
        subscriber: edge.to.component.clone(),
        input_port: edge.to.port.clone(),
        producer: edge.from.component.clone(),
        output_port: edge.from.port.clone(),
    }
}

fn edge(key: &ConnectionKey) -> EdgeDefinition {
    EdgeDefinition::new(
        Endpoint::new(key.producer.clone(), key.output_port.clone()),
        Endpoint::new(key.subscriber.clone(), key.input_port.clone()),
    )
}

fn stored<T: serde::Serialize>(value: &T) -> anyhow::Result<Value> {
    serde_json::to_value(value).context("a stored value cannot be serialized")
}

fn read<T: serde::de::DeserializeOwned>(value: &Value, what: &str) -> anyhow::Result<T> {
    serde_json::from_value(value.clone()).with_context(|| format!("invalid {what}: {value}"))
}

/// A unit variant's stored name.
fn name_of<T: serde::Serialize>(value: &T) -> anyhow::Result<String> {
    match stored(value)? {
        Value::String(name) => Ok(name),
        other => anyhow::bail!("{other} is not stored as a name"),
    }
}

/// Every stored fact of `desired`, as records by key.
fn records(desired: &DesiredInstance) -> anyhow::Result<BTreeMap<RecordKey, ChangeRecord>> {
    let topology = &desired.topology;
    let configuration = &desired.configuration;
    let mut resources: BTreeMap<ResourceId, change::ResourceRecord> = BTreeMap::new();
    for specification in &topology.resources {
        let record = entry(&mut resources, &specification.id);
        anyhow::ensure!(
            record.specification.is_none(),
            "resource {} is declared more than once",
            specification.id
        );
        record.specification = Some(change::ResourceSpecificationRecord {
            purpose: name_of(&specification.purpose)?,
            ownership: name_of(&specification.ownership)?,
            binding: specification.binding.to_string(),
        });
    }
    for (id, resource_entry) in &topology.resource_configurations {
        entry(&mut resources, id).entry = Some(resource_entry.clone());
    }
    for (id, dependencies) in &topology.resource_dependencies {
        if dependencies.is_empty() {
            continue;
        }
        entry(&mut resources, id).dependencies = dependencies
            .iter()
            .map(|(dependency, role)| Ok((dependency.clone(), name_of(role)?)))
            .collect::<anyhow::Result<_>>()?;
    }
    for (id, origin) in &configuration.resource_origins {
        entry(&mut resources, id).origin = Some(origin.into());
    }
    for provider in &desired.providers {
        let record = entry(&mut resources, &provider_key(provider)?);
        anyhow::ensure!(
            record.declaration.is_none(),
            "`{}` is declared more than once",
            provider.name
        );
        record.declaration = Some(change::ProviderDeclaration {
            name: provider.name.clone(),
            role: provider.role,
            kind: provider.kind.clone(),
            version: provider.version.clone(),
            description: provider.description.clone(),
            temporary: provider.temporary,
            owner: provider.owner.clone(),
            context: provider.context.clone(),
            config: provider.config.as_ref().map(|config| {
                config
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.clone()))
                    .collect()
            }),
        });
    }

    let mut components: BTreeMap<crate::graph::ComponentId, change::ComponentRecord> =
        BTreeMap::new();
    for component in &topology.components {
        let record = component_record(component)?;
        anyhow::ensure!(
            components.insert(record.id.clone(), record).is_none(),
            "component {} is declared more than once",
            component.descriptor.id()
        );
    }
    for requirement in &topology.recovery_requirements {
        owner(
            &mut components,
            &requirement.subscriber,
            "a recovery requirement",
        )?
        .recovery
        .push(stored(requirement)?);
    }
    for id in &topology.readiness_required {
        owner(&mut components, id, "waitForSubscribers")?.wait_for_subscribers = true;
    }
    for (producer, subscriber) in &topology.control_connections {
        owner(&mut components, subscriber, "a control connection")?
            .control_inputs
            .push(producer.clone());
    }
    for (producer, subscriber) in &topology.subscriptions {
        owner(&mut components, subscriber, "a subscription")?
            .subscriptions
            .push(producer.clone());
    }
    for (id, provided) in &topology.component_resources {
        owner(&mut components, id, "an instance-provided resource")?
            .resources
            .extend(provided.iter().cloned());
    }
    for (id, plugin) in &topology.component_plugins {
        owner(&mut components, id, "a plugin identity")?.host_plugin = Some(plugin.clone());
    }
    for (id, facts) in &configuration.components {
        let record = owner(&mut components, id, "the configuration record")?;
        record.description = facts.description.clone();
        record.bindings = (&facts.bindings).into();
        record.origin = facts.origin.as_ref().map(|origin| change::GeneratedFor {
            component: origin.component.clone(),
            field: origin.field.clone(),
        });
        record.isolation = facts.isolation.clone();
        record.owner = facts.owner.clone();
        record.input_order = facts.inputs.iter().map(connection_key).collect();
        record.authored_ids = facts.authored_ids.clone();
        record.authored_initial_state = facts
            .authored_initial_state
            .iter()
            .map(connection_key)
            .collect();
        record.authored_fields = facts.authored_fields.clone();
        record.fingerprints = facts.fingerprints.clone();
        record.awaiting = facts.awaiting.clone();
    }

    let mut connections: BTreeMap<ConnectionKey, change::ConnectionRecord> = BTreeMap::new();
    for (relationship, unbound) in topology
        .relationships
        .iter()
        .map(|relationship| (relationship, false))
        .chain(
            topology
                .boundary_relationships
                .iter()
                .map(|relationship| (relationship, true)),
        )
    {
        let key = connection_key(&relationship.definition);
        let record = change::ConnectionRecord {
            subscriber: key.subscriber.clone(),
            input_port: key.input_port.clone(),
            producer: key.producer.clone(),
            output_port: key.output_port.clone(),
            pipe: stored(&relationship.pipe)?,
            policy: stored(&relationship.policy)?,
            unbound,
            references: Vec::new(),
            authored: BTreeSet::new(),
        };
        anyhow::ensure!(
            connections.insert(key, record).is_none(),
            "connection {} is declared more than once",
            relationship.definition.label()
        );
    }

    for input in configuration
        .components
        .values()
        .flat_map(|facts| &facts.authored_inputs)
    {
        connections
            .get_mut(&connection_key(&input.edge))
            .with_context(|| {
                format!(
                    "an authored input field is recorded of connection {}, which is not declared",
                    input.edge.label()
                )
            })?
            .authored
            .insert(input.field);
    }

    for site in canonical_sites(&configuration.references) {
        let image = change::ReferenceSite {
            component: site.component.clone(),
            field: site.field.clone(),
            expression: site.expression.clone(),
            address: stored(&site.address)?,
        };
        match &site.address {
            super::ReferenceAddress::Configuration { component, .. } => {
                owner(&mut components, component, "a reference site")?
                    .references
                    .push(image);
            }
            super::ReferenceAddress::Connection { edge, .. } => connections
                .get_mut(&connection_key(edge))
                .with_context(|| {
                    format!(
                        "the reference of {} lands in connection {}, which is not declared",
                        site.field,
                        edge.label()
                    )
                })?
                .references
                .push(image),
            super::ReferenceAddress::Resource { resource, .. } => {
                entry(&mut resources, resource).references.push(image);
            }
            super::ReferenceAddress::Provider {
                role: section,
                name,
                ..
            } => {
                let id = super::record::provider_resource(*section, name).with_context(|| {
                    format!("the reference of {} names no resource", site.field)
                })?;
                entry(&mut resources, &id).references.push(image);
            }
        }
    }

    let mut records = BTreeMap::new();
    records.insert(
        RecordKey::Instance,
        ChangeRecord::Instance(change::InstanceRecord {
            settings: desired.instance.clone(),
        }),
    );
    records.insert(
        RecordKey::Graph,
        ChangeRecord::Graph(change::GraphRecord {
            graph_id: topology.graph_id.clone(),
            defaults: desired.defaults.clone(),
            parameters: desired.parameters.clone(),
            pipe_requirements: topology.requirements.required().clone(),
            isolation: desired.isolation.clone(),
        }),
    );
    records.extend(
        resources
            .into_iter()
            .map(|(id, record)| (RecordKey::Resource(id), ChangeRecord::Resource(record))),
    );
    records.extend(
        components
            .into_iter()
            .map(|(id, record)| (RecordKey::Component(id), ChangeRecord::Component(record))),
    );
    records.extend(
        connections
            .into_iter()
            .map(|(key, record)| (RecordKey::Connection(key), ChangeRecord::Connection(record))),
    );
    Ok(records)
}

fn entry<'r>(
    resources: &'r mut BTreeMap<ResourceId, change::ResourceRecord>,
    id: &ResourceId,
) -> &'r mut change::ResourceRecord {
    resources
        .entry(id.clone())
        .or_insert_with(|| change::ResourceRecord {
            id: id.clone(),
            specification: None,
            entry: None,
            dependencies: BTreeMap::new(),
            origin: None,
            declaration: None,
            references: Vec::new(),
        })
}

fn owner<'r>(
    components: &'r mut BTreeMap<crate::graph::ComponentId, change::ComponentRecord>,
    id: &crate::graph::ComponentId,
    what: &str,
) -> anyhow::Result<&'r mut change::ComponentRecord> {
    components
        .get_mut(id)
        .with_context(|| format!("{what} names component {id}, which is not declared"))
}

/// The reference sites in their stored order: sorted, without duplicates.
pub(super) fn canonical_sites(sites: &[ReferenceSite]) -> Vec<ReferenceSite> {
    let mut sites = sites.to_vec();
    sites.sort();
    sites.dedup();
    sites
}

fn component_record(component: &DesiredComponent) -> anyhow::Result<change::ComponentRecord> {
    let id = component.descriptor.id().clone();
    let mut record = change::ComponentRecord {
        id: id.clone(),
        name: component.name.to_string(),
        role: component.role,
        kind: None,
        version: None,
        plugin: None,
        configuration_version: None,
        config: BTreeMap::new(),
        dependencies: BTreeMap::new(),
        binding: None,
        description: None,
        descriptor: component.descriptor.clone(),
        completion: component.completion,
        streams: component.streams.clone(),
        auto_start: component.lifecycle.auto_start,
        input_merge: match component.input_merge {
            InputMergePolicy::Arrival => InputMerge::Arrival,
            InputMergePolicy::EventTimeAcrossStreams => InputMerge::EventTime,
        },
        recovery: Vec::new(),
        wait_for_subscribers: false,
        control_inputs: Vec::new(),
        subscriptions: Vec::new(),
        resources: BTreeSet::new(),
        host_plugin: None,
        bindings: change::ComponentBindings::default(),
        origin: None,
        isolation: None,
        owner: None,
        input_order: Vec::new(),
        references: Vec::new(),
        authored_ids: BTreeSet::new(),
        authored_initial_state: BTreeSet::new(),
        authored_fields: BTreeSet::new(),
        fingerprints: None,
        awaiting: change::Awaiting::default(),
    };
    match &component.construction {
        ComponentConstruction::Factory(specification) => {
            anyhow::ensure!(
                specification.descriptor == component.descriptor
                    && specification.role == component.role
                    && specification.completion == component.completion,
                "component {id}'s specification and desired interface disagree"
            );
            record.kind = Some(specification.implementation.name.to_string());
            record.version = Some(specification.implementation.version.to_string());
            record.plugin = specification.implementation.plugin.clone();
            record.configuration_version = Some(specification.configuration_version);
            record.config = specification
                .configuration
                .iter()
                .map(|(key, value)| (key.to_string(), value.clone()))
                .collect();
            record.dependencies = specification
                .dependencies
                .iter()
                .map(|(slot, resources)| (slot.to_string(), resources.clone()))
                .collect();
        }
        ComponentConstruction::External { binding } => {
            record.binding = Some(binding.to_string());
        }
    }
    Ok(record)
}

/// The desired state `records` describe, with the versions and revision of
/// `base`.
fn compose(
    base: &DesiredInstance,
    records: BTreeMap<RecordKey, ChangeRecord>,
) -> anyhow::Result<DesiredInstance> {
    let mut desired = DesiredInstance {
        version: base.version,
        topology: DesiredTopology {
            version: base.topology.version,
            graph_id: base.topology.graph_id.clone(),
            revision: base.topology.revision,
            components: Vec::new(),
            relationships: Vec::new(),
            resources: Vec::new(),
            resource_configurations: BTreeMap::new(),
            resource_dependencies: BTreeMap::new(),
            requirements: PipeRequirements::default(),
            recovery_requirements: Vec::new(),
            boundary_relationships: Vec::new(),
            control_connections: Vec::new(),
            subscriptions: Vec::new(),
            readiness_required: BTreeSet::new(),
            component_resources: BTreeMap::new(),
            component_plugins: BTreeMap::new(),
            awaiting: BTreeMap::new(),
        },
        providers: Vec::new(),
        defaults: None,
        instance: None,
        parameters: BTreeMap::new(),
        isolation: BTreeMap::new(),
        configuration: super::ConfigurationRecord::default(),
    };
    let mut sites = Vec::new();
    let mut site = |image: &change::ReferenceSite| -> anyhow::Result<()> {
        sites.push(ReferenceSite {
            component: image.component.clone(),
            field: image.field.clone(),
            expression: image.expression.clone(),
            address: read(&image.address, "reference address")?,
        });
        Ok(())
    };
    for record in records.into_values() {
        match record {
            ChangeRecord::Instance(record) => desired.instance = record.settings,
            ChangeRecord::Graph(record) => {
                desired.topology.graph_id = record.graph_id;
                desired.defaults = record.defaults;
                desired.parameters = record.parameters;
                desired.topology.requirements = PipeRequirements::new(record.pipe_requirements);
                desired.isolation = record.isolation;
            }
            ChangeRecord::Resource(record) => {
                let id = record.id;
                if let Some(specification) = record.specification {
                    desired.topology.resources.push(ResourceSpecification {
                        id: id.clone(),
                        purpose: read(&Value::String(specification.purpose), "resource role")?,
                        ownership: read(
                            &Value::String(specification.ownership),
                            "resource ownership",
                        )?,
                        binding: Arc::from(specification.binding),
                    });
                }
                if let Some(entry) = record.entry {
                    desired
                        .topology
                        .resource_configurations
                        .insert(id.clone(), entry);
                }
                if !record.dependencies.is_empty() {
                    let dependencies = record
                        .dependencies
                        .into_iter()
                        .map(|(dependency, role)| {
                            Ok((dependency, read(&Value::String(role), "resource role")?))
                        })
                        .collect::<anyhow::Result<_>>()?;
                    desired
                        .topology
                        .resource_dependencies
                        .insert(id.clone(), dependencies);
                }
                if let Some(origin) = record.origin {
                    desired
                        .configuration
                        .resource_origins
                        .insert(id.clone(), origin.into());
                }
                if let Some(declaration) = record.declaration {
                    desired.providers.push(DesiredProvider {
                        name: declaration.name,
                        role: declaration.role,
                        kind: declaration.kind,
                        version: declaration.version,
                        description: declaration.description,
                        temporary: declaration.temporary,
                        owner: declaration.owner,
                        context: declaration.context,
                        config: declaration.config.map(|config| {
                            config
                                .into_iter()
                                .map(|(key, value)| (Arc::from(key.as_str()), value))
                                .collect()
                        }),
                    });
                }
                for image in &record.references {
                    site(image)?;
                }
            }
            ChangeRecord::Component(record) => {
                let id = record.id.clone();
                for image in &record.references {
                    site(image)?;
                }
                compose_component(&mut desired, record)
                    .with_context(|| format!("component {id} cannot be stored"))?;
            }
            ChangeRecord::Connection(record) => {
                let relationship = DesiredRelationship {
                    definition: edge(&record.key()),
                    policy: read(&record.policy, "relationship policy")?,
                    pipe: read(&record.pipe, "pipe")?,
                };
                if record.unbound {
                    desired.topology.boundary_relationships.push(relationship);
                } else {
                    desired.topology.relationships.push(relationship);
                }
                for image in &record.references {
                    site(image)?;
                }
                if !record.authored.is_empty() {
                    let edge = edge(&record.key());
                    desired
                        .configuration
                        .components
                        .entry(edge.to.component.clone())
                        .or_default()
                        .authored_inputs
                        .extend(record.authored.iter().map(|field| AuthoredInput {
                            edge: edge.clone(),
                            field: *field,
                        }));
                }
            }
        }
    }
    let topology = &mut desired.topology;
    topology
        .relationships
        .sort_by(|left, right| left.definition.cmp(&right.definition));
    topology
        .boundary_relationships
        .sort_by(|left, right| left.definition.cmp(&right.definition));
    topology.control_connections.sort();
    topology.subscriptions.sort();
    desired
        .providers
        .sort_by(|left, right| (left.role, &left.name).cmp(&(right.role, &right.name)));
    desired.configuration.references = canonical_sites(&sites);
    Ok(desired)
}

fn compose_component(
    desired: &mut DesiredInstance,
    record: change::ComponentRecord,
) -> anyhow::Result<()> {
    let id = record.id.clone();
    anyhow::ensure!(
        record.descriptor.id() == &id,
        "its descriptor names component {}",
        record.descriptor.id()
    );
    let construction = match (&record.binding, &record.kind, &record.version) {
        (Some(binding), None, None) => {
            anyhow::ensure!(
                record.plugin.is_none()
                    && record.configuration_version.is_none()
                    && record.config.is_empty()
                    && record.dependencies.is_empty(),
                "an object the program built has no factory settings"
            );
            ComponentConstruction::External {
                binding: read::<BindingToken>(&Value::String(binding.clone()), "binding")?,
            }
        }
        (None, Some(_), Some(_)) => ComponentConstruction::Factory(record_specification(&record)?),
        _ => anyhow::bail!("it has neither a factory kind and version nor a binding"),
    };
    let topology = &mut desired.topology;
    topology.components.push(DesiredComponent {
        name: ComponentName::try_new(record.name)?,
        descriptor: record.descriptor,
        role: record.role,
        completion: record.completion,
        streams: record.streams,
        lifecycle: LifecyclePolicy {
            auto_start: record.auto_start,
        },
        input_merge: match record.input_merge {
            InputMerge::Arrival => InputMergePolicy::Arrival,
            InputMerge::EventTime => InputMergePolicy::EventTimeAcrossStreams,
        },
        construction,
    });
    for requirement in &record.recovery {
        let requirement: RecoveryRequirement = read(requirement, "recovery requirement")?;
        anyhow::ensure!(
            requirement.subscriber == id,
            "its recovery requirement is for component {}",
            requirement.subscriber
        );
        topology.recovery_requirements.push(requirement);
    }
    if record.wait_for_subscribers {
        topology.readiness_required.insert(id.clone());
    }
    topology.control_connections.extend(
        record
            .control_inputs
            .into_iter()
            .map(|producer| (producer, id.clone())),
    );
    topology.subscriptions.extend(
        record
            .subscriptions
            .into_iter()
            .map(|producer| (producer, id.clone())),
    );
    if !record.resources.is_empty() {
        topology
            .component_resources
            .insert(id.clone(), record.resources);
    }
    if let Some(plugin) = record.host_plugin {
        topology.component_plugins.insert(id.clone(), plugin);
    }
    let facts = ComponentRecord {
        description: record.description,
        bindings: (&record.bindings).into(),
        origin: record.origin.map(|origin| GeneratedFor {
            component: origin.component,
            field: origin.field,
        }),
        isolation: record.isolation,
        owner: record.owner,
        inputs: record.input_order.iter().map(edge).collect(),
        authored_ids: record.authored_ids,
        authored_initial_state: record.authored_initial_state.iter().map(edge).collect(),
        authored_fields: record.authored_fields,
        authored_inputs: BTreeSet::new(),
        fingerprints: record.fingerprints,
        awaiting: record.awaiting,
    };
    if !facts.is_empty() {
        desired.configuration.components.insert(id, facts);
    }
    Ok(())
}

/// The factory specification a component record holds.
pub(super) fn record_specification(
    record: &change::ComponentRecord,
) -> anyhow::Result<ComponentSpecification> {
    let (Some(kind), Some(version), None) = (&record.kind, &record.version, &record.binding) else {
        anyhow::bail!("component {} is not built by a factory", record.id);
    };
    let implementation = ImplementationIdentity {
        name: Arc::from(kind.as_str()),
        version: Arc::from(version.as_str()),
        plugin: record.plugin.clone(),
    };
    implementation.validate()?;
    Ok(ComponentSpecification {
        descriptor: record.descriptor.clone(),
        role: record.role,
        completion: record.completion,
        implementation,
        configuration_version: record
            .configuration_version
            .context("it has a factory and no configuration version")?,
        configuration: record
            .config
            .iter()
            .map(|(key, value)| (Arc::from(key.as_str()), value.clone()))
            .collect(),
        dependencies: record
            .dependencies
            .iter()
            .map(|(slot, resources)| (Arc::from(slot.as_str()), resources.clone()))
            .collect(),
    })
}

impl From<&ComponentBindings> for change::ComponentBindings {
    fn from(bindings: &ComponentBindings) -> Self {
        Self {
            state_store: bindings.state_store.clone(),
            identity: bindings.identity.as_ref().map(|identity| match identity {
                IdentityBinding::Provider(name) => change::IdentityBinding::Provider(name.clone()),
                IdentityBinding::None => change::IdentityBinding::None,
            }),
            delivery: bindings.delivery.clone(),
            snapshots: bindings.snapshots.clone(),
            admission: bindings.admission.clone(),
            publication: bindings.publication,
        }
    }
}

impl From<&change::ComponentBindings> for ComponentBindings {
    fn from(bindings: &change::ComponentBindings) -> Self {
        Self {
            state_store: bindings.state_store.clone(),
            identity: bindings.identity.as_ref().map(|identity| match identity {
                change::IdentityBinding::Provider(name) => IdentityBinding::Provider(name.clone()),
                change::IdentityBinding::None => IdentityBinding::None,
            }),
            delivery: bindings.delivery.clone(),
            snapshots: bindings.snapshots.clone(),
            admission: bindings.admission.clone(),
            publication: bindings.publication,
        }
    }
}

impl From<&ResourceOrigin> for change::ResourceOrigin {
    fn from(origin: &ResourceOrigin) -> Self {
        match origin {
            ResourceOrigin::Provider {
                role: section,
                name,
            } => Self::Provider {
                role: *section,
                name: name.clone(),
            },
            ResourceOrigin::Slot { component, slot } => Self::Slot {
                component: component.clone(),
                slot: slot.clone(),
            },
            ResourceOrigin::Channel {
                component,
                port,
                state_store: storage,
            } => Self::Channel {
                component: component.clone(),
                port: port.clone(),
                state_store: storage.clone(),
            },
            ResourceOrigin::Pipe {
                edge,
                state_store: storage,
            } => Self::Pipe {
                connection: connection_key(edge),
                state_store: storage.clone(),
            },
            ResourceOrigin::Graph => Self::Graph,
        }
    }
}

impl From<change::ResourceOrigin> for ResourceOrigin {
    fn from(origin: change::ResourceOrigin) -> Self {
        match origin {
            change::ResourceOrigin::Provider {
                role: section,
                name,
            } => Self::Provider {
                role: section,
                name,
            },
            change::ResourceOrigin::Slot { component, slot } => Self::Slot { component, slot },
            change::ResourceOrigin::Channel {
                component,
                port,
                state_store: storage,
            } => Self::Channel {
                component,
                port,
                state_store: storage,
            },
            change::ResourceOrigin::Pipe {
                connection,
                state_store: storage,
            } => Self::Pipe {
                edge: edge(&connection),
                state_store: storage,
            },
            change::ResourceOrigin::Graph => Self::Graph,
        }
    }
}
