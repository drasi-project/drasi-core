// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Compiling small definitions against the component types of `components`. Every refusal
//! is asserted at its place in the document.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use serde_json::{json, Value};

use super::super::{DefinitionError, GraphDefinition, GraphDefinitionExt};
use super::{compile, CompileContext, ProviderDescriptor, ProviderRegistry};
use crate::graph::*;
use crate::management::{ComponentRecord, DesiredInstance, IdentityBinding, ResourceOrigin};

mod components;
mod connections;
mod generated;
mod identity;
mod isolation;
mod references;
mod refusals;
mod run_values;
mod slots;
mod temporary;
mod waits;
mod whole_graph;

pub(crate) const INSTANCE: &str = "test-instance";

/// The component kinds of the fixture.
pub(crate) fn component_types() -> ComponentTypeRegistry {
    components::component_types()
}

/// The fixture provider factories.
pub(crate) fn providers() -> ProviderRegistry {
    use crate::definition::ResourceRole::*;
    let required = |value_type, secret: bool| ConfigurationField {
        value_type,
        required: !secret,
        secret,
        constraint: None,
    };
    let schema = |fields: Vec<(&str, ConfigurationField)>| ConfigurationSchema {
        fields: fields
            .into_iter()
            .map(|(name, field)| (Arc::from(name), field))
            .collect(),
        allow_additional: false,
    };
    let descriptor = |section, name: &str, configuration, volatile| ProviderDescriptor {
        role: section,
        implementation: ImplementationIdentity::try_new(name, "1").unwrap(),
        configuration_version: 1,
        configuration,
        json_schema: None,
        // Every state store kind provides both storage services.
        kind_capabilities: match (section, volatile) {
            (StateStore, false) => drasi_contracts::KindCapabilities::state_store(),
            (StateStore, true) => {
                let [indexed, key_value] = drasi_contracts::state_services();
                drasi_contracts::KindCapabilities::new()
                    .with_provides(indexed)
                    .with_provides(key_value)
            }
            (_, true) => drasi_contracts::KindCapabilities::new(),
            (_, false) => drasi_contracts::KindCapabilities::new().with_may_provide(
                drasi_contracts::Claim::component(drasi_contracts::Capability::Persistence),
            ),
        },
        // A store that may persist does, whatever its configuration; it
        // refuses one location by its own rule.
        declare: (!volatile && section == StateStore).then(|| {
            crate::definition::ProviderDeclare::new(|configuration| {
                drasi_contracts::ConfigurationRefusal::ensure(
                    configuration.get("path") != Some(&json!("/refused")),
                    "path",
                    "names a location this store cannot use",
                )?;
                Ok(drasi_contracts::state_store_claims(
                    drasi_core::interface::StorageDurability::LOCAL_PROCESS_RESTART,
                ))
            })
        }),
        // A secret store refuses one path by its own rule.
        validate: (section == SecretStore).then(|| {
            crate::definition::ProviderValidate::new(|configuration| {
                drasi_contracts::ConfigurationRefusal::ensure(
                    configuration.get("path") != Some(&json!("/refused")),
                    "path",
                    "names a file this secret store cannot read",
                )
            })
        }),
    };
    ProviderRegistry::with(vec![
        descriptor(
            SecretStore,
            "test.secret-store/secrets",
            schema(vec![
                ("path", required(ConfigurationType::String, false)),
                ("key", required(ConfigurationType::String, true)),
            ]),
            false,
        ),
        descriptor(
            StateStore,
            "test.state-store/indexes",
            schema(vec![("path", required(ConfigurationType::String, false))]),
            false,
        ),
        descriptor(
            StateStore,
            "test.state-store/volatile-indexes",
            schema(vec![]),
            true,
        ),
        descriptor(
            StateStore,
            "test.state-store/temporary-indexes",
            schema(vec![(
                "path",
                ConfigurationField {
                    constraint: Some(
                        drasi_contracts::ConfigurationConstraint::try_new(
                            json!({"x-drasi-location": true}),
                        )
                        .unwrap(),
                    ),
                    ..required(ConfigurationType::String, false)
                },
            )]),
            false,
        ),
        descriptor(
            IdentityProvider,
            "test.identity-provider/identity",
            schema(vec![]),
            false,
        ),
    ])
    .unwrap()
}

pub(super) fn compile_yaml(text: &str) -> std::result::Result<DesiredInstance, DefinitionError> {
    compile_against(text, None)
}

pub(super) fn compile_against(
    text: &str,
    current: Option<&DesiredInstance>,
) -> std::result::Result<DesiredInstance, DefinitionError> {
    let definition = GraphDefinition::from_yaml(text).unwrap();
    let component_types = component_types();
    let providers = providers();
    let mut context =
        CompileContext::new(&component_types, INSTANCE).with_provider_registry(&providers);
    if let Some(current) = current {
        context = context.with_current(current);
    }
    compile(&definition, &context)
}

/// The message at `location`; fails listing every problem when there is
/// none there.
#[track_caller]
pub(super) fn refused_at(error: &DefinitionError, location: &str) -> String {
    match error.at(location) {
        Some(issue) => issue.message.clone(),
        None => panic!("no problem at `{location}`; the problems are:\n{error}"),
    }
}

#[track_caller]
pub(super) fn refusal(text: &str, location: &str) -> String {
    let error = compile_yaml(text).expect_err("the definition is refused");
    refused_at(&error, location)
}

pub(super) fn component<'d>(desired: &'d DesiredInstance, name: &str) -> &'d DesiredComponent {
    desired
        .topology
        .components
        .iter()
        .find(|component| component.name.as_str() == name)
        .unwrap_or_else(|| panic!("no component `{name}`"))
}

/// The configuration record of the component named `name`.
pub(super) fn record<'d>(desired: &'d DesiredInstance, name: &str) -> &'d ComponentRecord {
    &desired.configuration.components[&id(desired, name)]
}

pub(super) fn configuration<'d>(
    desired: &'d DesiredInstance,
    name: &str,
) -> &'d BTreeMap<Arc<str>, ConfigurationValue> {
    match &component(desired, name).construction {
        ComponentConstruction::Factory(specification) => &specification.configuration,
        ComponentConstruction::External { .. } => panic!("`{name}` has no type"),
    }
}

pub(super) fn literal(value: Value) -> ConfigurationValue {
    ConfigurationValue::Literal(value)
}

pub(super) fn id(desired: &DesiredInstance, name: &str) -> ComponentId {
    component(desired, name).descriptor.id().clone()
}

pub(super) fn endpoint(id: &ComponentId, port: &str) -> Endpoint {
    Endpoint::new(id.clone(), PortId::try_new(port).unwrap())
}

pub(crate) fn relationship<'d>(
    desired: &'d DesiredInstance,
    from: &str,
    to: &str,
) -> &'d DesiredRelationship {
    let (from, to) = (id(desired, from), id(desired, to));
    desired
        .topology
        .relationships
        .iter()
        .find(|edge| edge.definition.from.component == from && edge.definition.to.component == to)
        .unwrap_or_else(|| panic!("no connection from {from} to {to}"))
}
