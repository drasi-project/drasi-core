// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use super::{
    library::PluginOwner,
    proxy::{BoundPositionPolicy, BoundProgress, PluginComponentProxy, SourceBindings},
};
use anyhow::Context as _;
use async_trait::async_trait;
use drasi_lib::graph::*;
use drasi_plugin_abi as abi;
use drasi_plugin_sdk::{
    __host::metadata::FactoryMetadata,
    __host::transport::{checked_table, take_status},
    wire::{self, CreateRequest, Scope},
};
use std::{collections::BTreeMap, sync::Arc};

// INVARIANT: a validated configuration schema compiles
#[allow(clippy::expect_used)]
/// The graph's view of a published plugin schema. A field with nested members or
/// items carries its whole structure as its constraint, so the graph checks
/// nested values and refuses literals at nested secret (`writeOnly`)
/// positions. So do a derived field and a location field, whose structure
/// carries its `x-drasi-derived` or `x-drasi-location` marker for a
/// definition's compiler.
pub fn runtime_configuration_schema(
    schema: &drasi_plugin_sdk::config::PublishedSchema,
) -> ConfigurationSchema {
    use drasi_plugin_sdk::config::ValueType;
    ConfigurationSchema {
        fields: schema
            .fields
            .iter()
            .map(|(name, field)| {
                let constraint = if field.properties.is_some()
                    || field.items.is_some()
                    || field.derived.is_some()
                    || field.location
                {
                    Some(
                        drasi_contracts::ConfigurationConstraint::try_new(field.structure_schema())
                            .expect("a validated configuration schema compiles"),
                    )
                } else {
                    field.constraint.clone()
                };
                (
                    Arc::from(name.as_str()),
                    ConfigurationField {
                        value_type: match field.value_type {
                            ValueType::Boolean => ConfigurationType::Boolean,
                            ValueType::Integer => ConfigurationType::Integer,
                            ValueType::String => ConfigurationType::String,
                            ValueType::ComponentId => ConfigurationType::ComponentId,
                            ValueType::ComponentName => ConfigurationType::ComponentName,
                            ValueType::Object => ConfigurationType::Object,
                            ValueType::Array => ConfigurationType::Array,
                            ValueType::Json => ConfigurationType::Json,
                        },
                        required: field.required,
                        secret: field.secret,
                        constraint,
                    },
                )
            })
            .collect(),
        allow_additional: schema.allow_additional,
    }
}

/// Validate a stored configuration against a plugin's schema; each given key
/// is kept as given, literal or reference, and nothing is resolved. A literal
/// configuration is validated as a whole. In one with references, the graph's
/// validation accepts a reference wherever the schema allows a value and
/// applies the secret rule, and the plugin's details check the literal
/// members. `ports_from` names the setting the component's ports derive
/// from, which cannot take a reference. Returns the literal members, which
/// describe the ports, and the stored configuration.
pub(in crate::plugins) fn stored_configuration(
    schema: &drasi_plugin_sdk::config::PublishedSchema,
    details: Option<&drasi_plugin_sdk::config::PublishedDetails>,
    runtime: &ConfigurationSchema,
    ports_from: Option<&str>,
    configuration: ConfigurationValue,
) -> anyhow::Result<(serde_json::Value, BTreeMap<Arc<str>, ConfigurationValue>)> {
    if let Some(literal) = configuration.literal() {
        schema.validate(&literal)?;
        if let Some(details) = details {
            details.validate(&literal)?;
        }
        let stored = literal
            .as_object()
            .context("validated object")?
            .iter()
            .map(|(name, value)| {
                (
                    Arc::from(name.as_str()),
                    ConfigurationValue::Literal(value.clone()),
                )
            })
            .collect();
        return Ok((literal, stored));
    }
    let ConfigurationValue::Object(members) = configuration else {
        anyhow::bail!("component configuration must be an object");
    };
    if let Some(field) = ports_from {
        if let Some(path) = members
            .get(field)
            .and_then(ConfigurationValue::first_reference)
        {
            let separator = if path.is_empty() || path.starts_with('[') {
                ""
            } else {
                "."
            };
            anyhow::bail!(
                "configuration field {field}{separator}{path} determines the component's ports and cannot take a reference"
            );
        }
    }
    runtime.validate_values(&members, &BTreeMap::new(), &BTreeMap::new())?;
    let literals = serde_json::Value::Object(
        members
            .iter()
            .filter_map(|(name, value)| Some((name.to_string(), value.literal()?)))
            .collect(),
    );
    if let Some(details) = details {
        details.validate(&literals)?;
    }
    Ok((literals, members))
}

fn runtime_descriptor(metadata: &FactoryMetadata) -> FactoryDescriptor {
    FactoryDescriptor {
        implementation: metadata.implementation.clone(),
        role: metadata.role,
        configuration_version: metadata.configuration_version,
        configuration: runtime_configuration_schema(&metadata.configuration),
        dependencies: BTreeMap::new(),
    }
}

pub(in crate::plugins) mod assessment;
mod component_factory;
mod creation;
mod owned_state;
pub(crate) mod query;
mod requests;
#[cfg(test)]
pub(super) mod tests;

pub struct PluginComponentFactory {
    /// The telemetry table: execution-context operations.
    telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// The table when it advertises spans, logs or metrics (the shared scope).
    shared_telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// The table when it advertises handled-time timing.
    timing_telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// The table when it advertises query observations and this factory
    /// supports query instrumentation.
    query_telemetry: Option<abi::telemetry::PluginTelemetry>,
    /// A query factory's declared-query face, set once after the factory is
    /// shared ([`PluginComponentFactory::bind_query_authoring`]).
    pub(super) query_authoring: std::sync::OnceLock<query::DeclaredQueries>,
    metadata: FactoryMetadata,
    configuration_details: Option<drasi_plugin_sdk::config::PublishedDetails>,
    descriptor: FactoryDescriptor,
    port_formats: Option<PortFormatCatalogue>,
    raw: abi::FactoryHandle,
    _plugin: Arc<PluginOwner>,
    codec: Arc<BinaryEnvelopeCodec>,
    schemas: Vec<Arc<Schema>>,
    extensions: FactoryExtensions,
}
// SAFETY: `raw` and the telemetry table are plugin handles whose callbacks the ABI requires to
// be thread-safe, and `_plugin` keeps the library loaded; the other fields are thread-safe.
unsafe impl Send for PluginComponentFactory {}
// SAFETY: as for `Send` above.
unsafe impl Sync for PluginComponentFactory {}

/// The validated extension tables a factory's declared services use. Each is
/// present exactly when the factory declares the service (the loader requires
/// the table at load); the position policy is present whenever the library
/// exports it.
#[derive(Clone, Copy, Default)]
pub(super) struct FactoryExtensions {
    pub(super) recovery: Option<abi::recovery::PluginRecovery>,
    pub(super) position_policy: Option<abi::position_policy::PluginPositionPolicy>,
    pub(super) delivery_reaction: Option<abi::delivery_reaction::PluginDeliveryReaction>,
    pub(super) batching: Option<abi::batching::PluginBatching>,
    pub(super) coordination: Option<abi::bootstrap_coordination::PluginBootstrapCoordination>,
    pub(super) activation_credentials:
        Option<abi::activation_credentials::PluginActivationCredentials>,
    pub(super) source_schema: Option<abi::source_schema::PluginSourceSchema>,
    pub(super) output_reads: Option<abi::output_reads::PluginOutputReads>,
    pub(super) output_follow: Option<abi::output_follow::PluginOutputFollow>,
    pub(super) management: Option<abi::management::PluginManagement>,
    pub(super) owned_state: Option<abi::owned_state::PluginOwnedState>,
}

#[derive(Default)]
pub(super) struct ProcessingCreation {
    pub(super) owner: Option<Arc<QuerySourceProgress>>,
    pub(super) replacement: bool,
    pub(super) update_directive: Option<wire::UpdateDirective>,
}

/// Every Host service bound to one construction, delivered to the plugin
/// together through its single create entry. Bind any subset the factory
/// declares (`Capabilities::services`); required services (indexed
/// processing, delivery-reaction delivery) must be present.
#[derive(Default)]
pub struct PluginServices {
    pub admission: Option<Arc<SourceAdmission>>,
    pub source_progress: Option<Arc<QuerySourceProgress>>,
    pub output_snapshots: Option<super::OutputSnapshotsService>,
    /// Graph-owned volatile handled-input tracking; never passed to the plugin.
    pub input_progress: Option<Arc<QuerySourceProgress>>,
    pub identity: Option<Arc<super::IdentityResource>>,
    pub processing: Option<Arc<super::PluginProcessingResource>>,
    pub source_bootstrap: Option<Arc<super::PluginSourceBootstrapResource>>,
    /// Durable component state. A source with admission and no explicit
    /// state keeps its state with its admission journal.
    pub state: Option<drasi_lib::graph::ComponentState>,
}

impl PluginServices {
    /// A source's bootstrap coordinator and the progress owner it shares
    /// with the source.
    pub fn source_bootstrap(
        coordinator: Arc<super::PluginSourceBootstrapResource>,
        progress: super::PluginSourceBootstrapProgress,
    ) -> Self {
        let super::PluginSourceBootstrapProgress::Single(owner) = progress;
        Self {
            source_progress: Some(owner),
            source_bootstrap: Some(coordinator),
            ..Default::default()
        }
    }
}

/// The bound services of one construction after the Host prepared them.
#[derive(Default)]
struct Bindings {
    admission: Option<Arc<SourceAdmission>>,
    source_progress: Option<Arc<QuerySourceProgress>>,
    output_snapshots: Option<super::OutputSnapshotsService>,
    input_progress: Option<Arc<QuerySourceProgress>>,
    identity: Option<Arc<super::IdentityResource>>,
    processing: Option<super::processing::ProcessingBinding>,
    source_bootstrap: Option<(
        Arc<super::PluginSourceBootstrapResource>,
        bool,
        Option<drasi_lib::graph::OutputCatalogue>,
    )>,
    delivery_reaction: bool,
    state: Option<drasi_lib::graph::ComponentState>,
    /// What the resources bound to each of the component's slots provide,
    /// as the graph accounts for them in every declaration
    /// (`ConstructionContext::bound_claims`). Empty outside a graph.
    claims: drasi_lib::graph::BoundClaims,
}

impl Drop for PluginComponentFactory {
    // INVARIANT: the plugin's callback table was validated to have this entry when it
    // was bound, and `Drop` cannot return an error.
    #[allow(clippy::expect_used)]
    fn drop(&mut self) {
        // SAFETY: the table was checked when the handle was adopted and stays valid while the
        // handle is owned.
        unsafe { (*self.raw.vtable).release.expect("validated")(self.raw.state) };
    }
}

pub(super) fn literal_configuration(
    specification: &ComponentSpecification,
) -> anyhow::Result<serde_json::Value> {
    specification
        .configuration
        .iter()
        .map(|(name, value)| {
            let Some(value) = value.literal() else {
                anyhow::bail!(
                    "update assessment requires literal configuration; unresolved references cannot be assessed"
                );
            };
            Ok((name.to_string(), value))
        })
        .collect::<anyhow::Result<serde_json::Map<_, _>>>()
        .map(serde_json::Value::Object)
}

pub(super) fn update_directive(directive: &ComponentUpdateDirective) -> wire::UpdateDirective {
    wire::UpdateDirective {
        operation_id: directive.operation_id.to_string(),
        plan: directive.plan,
    }
}

impl TransactionalContinuousModelFactory for PluginComponentFactory {
    fn implementation(&self) -> ImplementationIdentity {
        self.metadata.implementation.clone()
    }
    fn configuration_version(&self) -> u32 {
        self.metadata.configuration_version
    }
    fn create(
        &self,
        definition: &TransactionStepDefinition,
    ) -> anyhow::Result<Box<dyn TransactionalContinuousModel>> {
        anyhow::ensure!(
            self.metadata.capabilities.transactional,
            "factory did not opt into transaction participation"
        );
        anyhow::ensure!(
            definition.implementation == self.metadata.implementation
                && definition.configuration_version == self.metadata.configuration_version,
            "transaction implementation/configuration version mismatch"
        );
        Ok(Box::new(
            self.create_component(definition.id.clone(), definition.configuration.clone())?
                .into_transactional()?,
        ))
    }
}
