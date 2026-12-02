// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Serializable discovery contracts. These are wire data, not ABI structs.

use std::collections::{BTreeMap, BTreeSet};

use drasi_contracts::{
    BootstrapAcceptance, ComponentDescriptor, ComponentId, ComponentName, ComponentRole,
    ComponentSemanticKind, ComponentUpdateMode, ImplementationIdentity, OutputProgress,
    PluginIdentity, PortDescriptor, PortDirection, PortFormatAlternative, PortId, PortKind,
    PortPrimaries, ReactionCompletion, SchemaDescriptor, BOOTSTRAP_INPUT_PORT,
    BOOTSTRAP_OUTPUT_PORT,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::abi;

pub const TARGET: &str = env!("DRASI_COMPUTATION_TARGET");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigType {
    Boolean,
    Integer,
    String,
    ComponentId,
    ComponentName,
    Object,
    Array,
    Json,
}

impl ConfigType {
    pub(crate) fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Boolean => value.is_boolean(),
            Self::Integer => value.as_i64().is_some() || value.as_u64().is_some(),
            Self::String => value.is_string(),
            Self::ComponentId => value
                .as_str()
                .is_some_and(|text| ComponentId::try_new(text).is_ok()),
            Self::ComponentName => value
                .as_str()
                .is_some_and(|text| ComponentName::try_new(text).is_ok()),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::Json => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigField {
    pub value_type: ConfigType,
    pub required: bool,
    /// Host construction requires an unresolved secret reference, never a literal.
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub constraint: Option<drasi_contracts::ConfigurationConstraint>,
    /// The members of an object field. Secret members, at any depth, also
    /// require secret references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<Box<ConfigSchema>>,
    /// The schema of every item of an array field, or of every member of an
    /// object field that declares no `properties` (a map with arbitrary keys).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Box<ConfigField>>,
}

impl ConfigField {
    /// A non-secret field without constraints or nested members.
    pub fn new(value_type: ConfigType, required: bool) -> Self {
        Self {
            value_type,
            required,
            secret: false,
            constraint: None,
            properties: None,
            items: None,
        }
    }

    pub(crate) fn accepts(&self, value: &Value) -> bool {
        self.check("", value).is_ok()
    }

    /// Check a literal value against the type, constraint and nested schemas.
    fn check(&self, path: &str, value: &Value) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.value_type.accepts(value)
                && self
                    .constraint
                    .as_ref()
                    .is_none_or(|constraint| constraint.accepts(value)),
            "configuration field {path} has an incompatible type"
        );
        if let (Some(properties), Some(object)) = (&self.properties, value.as_object()) {
            properties.check_object(path, object)?;
        }
        if let Some(items) = &self.items {
            if let Some(array) = value.as_array() {
                for (index, item) in array.iter().enumerate() {
                    items.check(&format!("{path}[{index}]"), item)?;
                }
            }
            if let Some(object) = value.as_object() {
                for (name, member) in object {
                    items.check(&format!("{path}.{name}"), member)?;
                }
            }
        }
        Ok(())
    }

    /// Whether this field or any nested member is secret.
    pub fn contains_secret(&self) -> bool {
        self.secret
            || self
                .properties
                .as_ref()
                .is_some_and(|properties| properties.contains_secret())
            || self
                .items
                .as_ref()
                .is_some_and(|items| items.contains_secret())
    }

    fn validate_definition(&self, path: &str) -> anyhow::Result<()> {
        if let Some(properties) = &self.properties {
            anyhow::ensure!(
                self.value_type == ConfigType::Object,
                "configuration field {path} declares members but is not an object"
            );
            properties.validate_definition_at(path)?;
        }
        if let Some(items) = &self.items {
            anyhow::ensure!(
                self.value_type == ConfigType::Array
                    || (self.value_type == ConfigType::Object && self.properties.is_none()),
                "configuration field {path} declares items but is neither an array nor a map"
            );
            items.validate_definition(&format!("{path}[]"))?;
        }
        if self.properties.is_some() || self.items.is_some() {
            drasi_contracts::ConfigurationConstraint::try_new(self.structure_schema()).map_err(
                |error| {
                    anyhow::anyhow!("configuration field {path} has an invalid structure: {error}")
                },
            )?;
        }
        Ok(())
    }

    /// The JSON Schema of this field's structure, without descriptions:
    /// types, nested members, items, conditions and constraints. Secret
    /// positions are `writeOnly`.
    pub fn structure_schema(&self) -> Value {
        crate::configuration::field_json_schema(self, None)
    }
}

/// A conditional requirement: while `field` is present (and, when `values`
/// is not empty, equal to one of them), every field in `require` must be
/// present too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigCondition {
    pub field: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<Value>,
    pub require: Vec<String>,
}

impl ConfigCondition {
    fn holds(&self, object: &serde_json::Map<String, Value>) -> bool {
        object
            .get(&self.field)
            .is_some_and(|value| self.values.is_empty() || self.values.contains(value))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigSchema {
    pub fields: BTreeMap<String, ConfigField>,
    pub allow_additional: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<ConfigCondition>,
}

impl ConfigSchema {
    /// Builds a closed schema with non-secret fields.
    pub fn from_fields(fields: impl IntoIterator<Item = (&'static str, ConfigType, bool)>) -> Self {
        Self {
            fields: fields
                .into_iter()
                .map(|(name, value_type, required)| {
                    (name.to_owned(), ConfigField::new(value_type, required))
                })
                .collect(),
            allow_additional: false,
            conditions: Vec::new(),
        }
    }

    pub fn constrain(
        &mut self,
        field: &str,
        constraint: drasi_contracts::ConfigurationConstraint,
    ) -> anyhow::Result<()> {
        self.fields
            .get_mut(field)
            .ok_or_else(|| anyhow::anyhow!("constraint names unknown configuration field {field}"))?
            .constraint = Some(constraint);
        Ok(())
    }

    /// Whether any field, at any depth, is secret.
    pub fn contains_secret(&self) -> bool {
        self.fields.values().any(ConfigField::contains_secret)
    }

    /// Check the declaration itself: nested members only on objects, items
    /// only on arrays, and conditions naming declared fields.
    pub fn validate_definition(&self) -> anyhow::Result<()> {
        self.validate_definition_at("")
    }

    fn validate_definition_at(&self, path: &str) -> anyhow::Result<()> {
        let member = |name: &str| {
            if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            }
        };
        for (name, field) in &self.fields {
            drasi_contracts::validate_identifier("configuration field", name)?;
            field.validate_definition(&member(name))?;
        }
        for condition in &self.conditions {
            for name in std::iter::once(&condition.field).chain(&condition.require) {
                anyhow::ensure!(
                    self.fields.contains_key(name),
                    "configuration condition names unknown field {}",
                    member(name)
                );
            }
            anyhow::ensure!(
                !condition.require.is_empty(),
                "configuration condition on {} requires nothing",
                member(&condition.field)
            );
            let field = &self.fields[&condition.field];
            for value in &condition.values {
                anyhow::ensure!(
                    field.accepts(value),
                    "configuration condition value has the wrong type for {}",
                    member(&condition.field)
                );
            }
        }
        Ok(())
    }

    pub fn validate(&self, configuration: &Value) -> anyhow::Result<()> {
        let object = configuration
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("component configuration must be an object"))?;
        for name in object.keys() {
            drasi_contracts::validate_identifier("configuration field", name)?;
        }
        self.check_object("", object)
    }

    fn check_object(
        &self,
        path: &str,
        object: &serde_json::Map<String, Value>,
    ) -> anyhow::Result<()> {
        let member = |name: &str| {
            if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            }
        };
        for (name, field) in &self.fields {
            anyhow::ensure!(
                !field.required || object.contains_key(name),
                "missing configuration field {}",
                member(name)
            );
        }
        for condition in &self.conditions {
            if condition.holds(object) {
                for name in &condition.require {
                    anyhow::ensure!(
                        object.contains_key(name),
                        "configuration field {} is required when {} is set{}",
                        member(name),
                        member(&condition.field),
                        if condition.values.is_empty() {
                            String::new()
                        } else {
                            format!(" to {}", object[&condition.field])
                        }
                    );
                }
            }
        }
        for (name, value) in object {
            match self.fields.get(name) {
                Some(field) => field.check(&member(name), value)?,
                None => anyhow::ensure!(
                    self.allow_additional,
                    "unknown configuration field {}",
                    member(name)
                ),
            }
        }
        Ok(())
    }
}

/// Only implemented capabilities have fields. Unknown fields are rejected, not
/// ignored. Optional query read semantics use the output-read extension; they
/// do not introduce a query execution role or expose host runtime objects.
///
/// `snapshot_inputs` lists the reaction input ports whose registered handler can
/// replace consumer state from a snapshot. It must match the constructed reaction's
/// actual per-port handlers exactly; an empty list means no input supports it.
///
/// `output_snapshots` and `output_replays` list the output ports for which the
/// constructed component registered a snapshot or replay provider
/// (`PluginComponent::output_readers`). Each list must match the actual
/// registrations exactly and the two are independent; empty lists are omitted
/// from the manifest. `output_follows` lists the output ports whose constructed
/// component registered a snapshot-follow provider (bounded lease: coherent
/// snapshot plus live tail); it is independent of the other two and needs the
/// separately negotiated output-follow extension.
///
/// `port_formats` lists the non-default schemas each existing port actually
/// implements; `FactoryMetadata::ports` stay the defaults. Configuration selects
/// one per port through the optional object field `ports`
/// (`{"out": {"format": "<schema id>-v<version>"}}`). Every alternative schema
/// must also be in the plugin's `schemas`, and the plugin must construct a
/// component whose descriptor matches the selection
/// (`FactoryMetadata::for_configuration`).
///
/// `binds_inputs` and `input_binding_updates` are only valid for a reaction or
/// transformer, which have inputs. The former supplies construction-time
/// bindings and triggers reconstruction when they change; the latter delivers
/// current bindings to the existing component at operation boundaries.
///
/// `primary_ports` optionally designates one primary input and one primary
/// output by port id, for shorthand endpoints that name a component without a
/// port. Each must name an existing port of that direction (checked in
/// `FactoryMetadata::validate`); it is unaffected by format selection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub control: bool,
    pub readiness: bool,
    pub transactional: bool,
    pub continuations: bool,
    /// Poll the transformer's continuation once after successful startup,
    /// before admitting input, so it can replay recovered output.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub startup_continuation: bool,
    pub wakeups: bool,
    pub snapshot_inputs: Vec<PortId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_snapshots: Vec<PortId>,
    /// Configurable one-input views (output -> input). A constructed instance
    /// may project, serve a declared materialized snapshot instead, or offer
    /// neither for an event-only configuration. Inspection names the selection.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub output_projections: BTreeMap<PortId, PortId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_replays: Vec<PortId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_follows: Vec<PortId>,
    /// Optional query read semantics over declared outputs, not an execution role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_queries: Vec<PortId>,
    /// Include canonical output-state observations in query transform replies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub query_observations: bool,
    /// Retained recovery reads after positively completed query cleanup.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub query_recovery_views: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_formats: Vec<PortFormatAlternative>,
    #[serde(default, skip_serializing_if = "PortPrimaries::is_empty")]
    pub primary_ports: PortPrimaries,
    /// The component consumes `CreateRequest::inputs`. The graph then holds
    /// its creation until every incoming output has a declared stream and
    /// reconstructs it when those bindings change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub binds_inputs: bool,
    /// The component receives the graph's current incoming bindings before
    /// start and processing, without requiring construction-time bindings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_binding_updates: bool,
    /// The source answers whether it can still re-read its live stream after
    /// a returning subscriber's position (`PluginSource::reread_check`). The
    /// Host asks before it pins the source's port view back for that
    /// subscriber; declare it with `ComponentDescription::rereads`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reread_check: bool,
    /// Dispose honours `StateIntent::Erase` by permanently erasing owned
    /// state/resources. Never implies permission to erase borrowed/shared state.
    /// Without it the host only requests `StateIntent::Preserve`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub erases_owned_state: bool,
    /// The component exports instance management (`PluginComponent::management`)
    /// for live assessment and Pause/Stop boundary updates. Required exactly
    /// when `update_modes` names a retained-object boundary.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub management: bool,
    /// Update boundaries the component supports, stored with their persisted
    /// names: InPlace is Pause, Restart is Stop and Recreate is Replace. Empty
    /// means unsupported. These declarations are not storage/data proofs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub update_modes: Vec<ComponentUpdateMode>,
    /// The transformer requires the host-owned indexed processing service.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub indexed_processing: bool,
    /// Transaction-owned requests and committed deadline observations through
    /// ScheduledProcessingV1. Requires atomic persistent processing resources.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scheduled_processing: bool,
    /// Also implements an explicitly volatile provider profile. The host must
    /// not grant atomic output or durable bootstrap guarantees to that profile.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub volatile_processing: bool,
    /// Also implements explicitly non-atomic persistent output publication.
    /// This does not grant atomic state/output or shared-group guarantees.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_atomic_publication: bool,
    /// Persistent delivery progress and actual Host-owned output destinations.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub durable_output: bool,
    /// Committed progress published by the input's actual Host processing owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_input_progress: Option<PortId>,
    /// Provider-driven initialization on this input before processing or reads.
    /// Only quiescent, non-progress-bound providers are supported by this profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiescent_bootstrap: Option<PortId>,
    /// Volatile initialization from quiescent records or producer-scoped
    /// output cuts. Rebuilds on start; provides no recoverable input progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounded_bootstrap: Option<PortId>,
    /// The non-indexed consumer reports whether its configuration requests a
    /// provider; ordinary instances can start without allocating bootstrap state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bootstrap_optional: bool,
    /// Optional provider-driven initialization with atomic completion and the
    /// actual processing owner's durable state/progress services.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durable_bootstrap: Option<PortId>,
    /// Optional semantic identity, independent of execution role. A
    /// `Transformer` may declare `Query`; the annotation never selects a
    /// different scheduler, storage path or evaluator owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_kind: Option<ComponentSemanticKind>,
    /// Optional output progress behavior, independent of semantic identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_progress: Option<OutputProgress>,
    /// The Host services this factory's components are constructed with. This
    /// is the only declaration: the Host binds any subset of them together
    /// through the single create entry, the SDK derives every ABI answer from
    /// it, and contradictory combinations are refused here, at plugin load.
    #[serde(default, skip_serializing_if = "HostServices::is_empty")]
    pub services: HostServices,
}

/// Host services a factory declares once. The Host binds any subset of them to
/// one construction and the factory's `create` receives them all together
/// (`ServiceBindings`). Optional services (`source_progress`,
/// `source_admission`, `output_snapshot_reads`) may be left unbound by the
/// graph; `consumer` and indexed processing
/// (`Capabilities::indexed_processing`) are required whenever declared.
/// Factory-level implementations (`activation_credentials`,
/// `bootstrap_coordination`, and update planning through `update_modes`) must
/// be present exactly when declared; `PluginDefinition::new` checks that.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostServices {
    /// A source resumes from the committed progress of one downstream owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_progress: bool,
    /// A single-output source admits events through a Host-owned channel.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_admission: bool,
    /// A reaction or transformer reads committed snapshots of graph outputs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_snapshot_reads: bool,
    /// A handled reaction whose deliveries the Host owns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_reaction: Option<crate::DeliveryReactionMode>,
    /// An ordinary reaction whose input batches the Host collects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reaction_batching: bool,
    /// A source coordinates paired bootstrap providers from its progress owners.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bootstrap_coordination: bool,
    /// Activation credentials from a Host identity resource.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activation_credentials: bool,
    /// On-demand credentials from a Host identity resource, requested with
    /// a bounded context during an activation (`ServiceBindings::credentials`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub credentials: bool,
    /// Durable component-scoped key-value state
    /// (`ServiceBindings::state`); sources and reactions only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub component_state: bool,
}

impl HostServices {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Role rules and the combinations that contradict each other. Everything
    /// else may be declared and bound together.
    fn validate(&self, metadata: &FactoryMetadata, outputs: usize) -> anyhow::Result<()> {
        let role = metadata.role;
        anyhow::ensure!(
            !self.source_progress || role == ComponentRole::Source,
            "source progress requires a source"
        );
        anyhow::ensure!(
            !self.source_admission || (role == ComponentRole::Source && outputs == 1),
            "source admission requires a single-output source"
        );
        anyhow::ensure!(
            !self.output_snapshot_reads
                || matches!(role, ComponentRole::Reaction | ComponentRole::Transformer),
            "output snapshot reads require a reaction or transformer"
        );
        if let Some(mode) = self.delivery_reaction {
            mode.validate_factory(metadata)?;
        }
        anyhow::ensure!(
            !self.reaction_batching || role == ComponentRole::Reaction,
            "host-owned batching requires a reaction"
        );
        anyhow::ensure!(
            !self.component_state
                || matches!(role, ComponentRole::Source | ComponentRole::Reaction),
            "component state requires a source or reaction"
        );
        // Contradictions: each pair names two owners of the same fact.
        anyhow::ensure!(
            !(self.source_admission && self.source_progress),
            "source admission owns the source's replay; it cannot also declare a progress owner"
        );
        anyhow::ensure!(
            !(self.delivery_reaction.is_some() && self.reaction_batching),
            "a consumer's deliveries are Host-owned; it cannot also declare Host-owned batching"
        );
        anyhow::ensure!(
            !self.bootstrap_coordination || (role == ComponentRole::Source && self.source_progress),
            "bootstrap coordination requires a source declaring source progress"
        );
        Ok(())
    }
}

impl Capabilities {
    /// The data input that receives provider bootstrap records, if any.
    pub fn provider_bootstrap(&self) -> Option<&PortId> {
        self.bootstrap_input().map(|(_, port)| port)
    }

    /// The declared bootstrap handler profile and its data input.
    pub fn bootstrap_input(&self) -> Option<(BootstrapAcceptance, &PortId)> {
        self.quiescent_bootstrap
            .as_ref()
            .map(|port| (BootstrapAcceptance::Quiescent, port))
            .or_else(|| {
                self.bounded_bootstrap
                    .as_ref()
                    .map(|port| (BootstrapAcceptance::Bounded, port))
            })
            .or_else(|| {
                self.durable_bootstrap
                    .as_ref()
                    .map(|port| (BootstrapAcceptance::Durable, port))
            })
    }

    pub fn declares_output_reads(&self) -> bool {
        !self.output_snapshots.is_empty()
            || !self.output_projections.is_empty()
            || !self.output_replays.is_empty()
            || !self.output_queries.is_empty()
    }

    pub fn declares_output_follows(&self) -> bool {
        !self.output_follows.is_empty()
    }
}

/// The category of a provider factory, and so the Host resource role of the
/// providers it constructs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderCategory {
    SecretStore,
    Identity,
    Index,
}

impl ProviderCategory {
    /// The protocol version this SDK implements for the category.
    pub fn protocol_version(self) -> u32 {
        match self {
            Self::SecretStore => abi::secret_store::PROTOCOL_VERSION,
            Self::Identity => abi::identity::PROTOCOL_VERSION,
            Self::Index => 1,
        }
    }

    /// The providers-extension category code; index providers have none.
    pub fn abi_category(self) -> Option<u32> {
        match self {
            Self::SecretStore => Some(abi::providers::category::SECRET_STORE),
            Self::Identity => Some(abi::providers::category::IDENTITY),
            Self::Index => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::SecretStore => "secretStore",
            Self::Identity => "identity",
            Self::Index => "index",
        }
    }
}

impl std::fmt::Display for ProviderCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_provider_concurrency() -> u32 {
    16
}

/// The most concurrent requests a provider may declare.
pub const MAX_PROVIDER_CONCURRENCY: u32 = 64;

/// One provider factory's published declaration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderFactoryMetadata {
    /// Provider kind (`drasi.<family>/<name>`) and implementation version.
    /// The plugin's provenance is filled in by the plugin definition.
    pub implementation: ImplementationIdentity,
    pub category: ProviderCategory,
    /// The category protocol the factory implements.
    pub protocol_version: u32,
    pub configuration_version: u32,
    pub configuration: ConfigSchema,
    /// Every configuration field is described.
    pub details: crate::ConfigDetails,
    /// Concurrent requests per provider, 1..=64.
    #[serde(default = "default_provider_concurrency")]
    pub max_concurrency: u32,
    /// Index providers only: storage does not survive the provider.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub volatile: bool,
}

impl ProviderFactoryMetadata {
    /// A declaration with the category's protocol, default concurrency and
    /// the schema and details of `configuration`.
    pub fn new(
        implementation: ImplementationIdentity,
        category: ProviderCategory,
        configuration_version: u32,
        configuration: &crate::ConfigDefinition,
    ) -> Self {
        Self {
            implementation,
            category,
            protocol_version: category.protocol_version(),
            configuration_version,
            configuration: configuration.schema(),
            details: configuration.details(),
            max_concurrency: default_provider_concurrency(),
            volatile: false,
        }
    }

    pub fn validate(&self, plugin: &PluginIdentity) -> anyhow::Result<()> {
        self.implementation.validate()?;
        anyhow::ensure!(
            self.implementation.plugin.as_ref() == Some(plugin),
            "provider factory plugin provenance mismatch"
        );
        anyhow::ensure!(
            self.protocol_version == self.category.protocol_version(),
            "provider factory {} implements {} protocol {} but this SDK supports {}",
            self.implementation.name,
            self.category,
            self.protocol_version,
            self.category.protocol_version()
        );
        anyhow::ensure!(
            self.configuration_version > 0,
            "invalid provider configuration version"
        );
        anyhow::ensure!(
            (1..=MAX_PROVIDER_CONCURRENCY).contains(&self.max_concurrency),
            "provider concurrency must be 1..={MAX_PROVIDER_CONCURRENCY}"
        );
        anyhow::ensure!(
            !self.volatile || self.category == ProviderCategory::Index,
            "only index providers declare volatile storage"
        );
        self.configuration.validate_definition()?;
        crate::configuration::ensure_camel_case_configuration(&self.configuration)?;
        self.details.validate_schema(&self.configuration)?;
        if let Some(field) = self.details.undescribed_field(&self.configuration) {
            anyhow::bail!(
                "provider factory {} does not describe configuration field {field}",
                self.implementation.name
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactoryMetadata {
    pub implementation: ImplementationIdentity,
    pub role: ComponentRole,
    pub configuration_version: u32,
    pub configuration: ConfigSchema,
    pub ports: Vec<PortDescriptor>,
    pub completion: Option<ReactionCompletion>,
    pub capabilities: Capabilities,
}

/// Version `1` of the implementation `name`. It is validated, with the rest
/// of the factory's metadata, when the plugin definition is built.
pub fn implementation(name: impl Into<std::sync::Arc<str>>) -> ImplementationIdentity {
    ImplementationIdentity {
        name: name.into(),
        version: "1".into(),
        plugin: None,
    }
}

/// A data port carrying graph changes, with default pipe requirements.
fn graph_change_port(id: PortId, direction: PortDirection) -> PortDescriptor {
    PortDescriptor::new(
        id,
        direction,
        drasi_contracts::GraphChangeCodec::schema()
            .descriptor()
            .clone(),
        drasi_contracts::PipeRequirements::default(),
    )
}

/// Metadata declarations. Each constructor declares version `1` of the
/// implementation and of its configuration schema, the conventional
/// graph-change ports and no capabilities; [`Self::with_capabilities`] and
/// [`Self::with_ports`] replace those. The identity and ports are validated
/// when the plugin definition is built.
impl FactoryMetadata {
    /// A source with one output port, `out`.
    pub fn source(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: ConfigSchema,
    ) -> Self {
        Self::declare(
            implementation,
            ComponentRole::Source,
            configuration,
            vec![graph_change_port(PortId::output(), PortDirection::Output)],
            None,
        )
    }

    /// A reaction with one input port, `in`, that acknowledges delivery as
    /// `completion` declares.
    pub fn reaction(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: ConfigSchema,
        completion: ReactionCompletion,
    ) -> Self {
        Self::declare(
            implementation,
            ComponentRole::Reaction,
            configuration,
            vec![graph_change_port(PortId::input(), PortDirection::Input)],
            Some(completion),
        )
    }

    /// A transformer with one input port, `in`, and one output port, `out`.
    pub fn transformer(
        implementation: impl Into<std::sync::Arc<str>>,
        configuration: ConfigSchema,
    ) -> Self {
        Self::declare(
            implementation,
            ComponentRole::Transformer,
            configuration,
            vec![
                graph_change_port(PortId::input(), PortDirection::Input),
                graph_change_port(PortId::output(), PortDirection::Output),
            ],
            None,
        )
    }

    fn declare(
        implementation: impl Into<std::sync::Arc<str>>,
        role: ComponentRole,
        configuration: ConfigSchema,
        ports: Vec<PortDescriptor>,
        completion: Option<ReactionCompletion>,
    ) -> Self {
        Self {
            implementation: self::implementation(implementation),
            role,
            configuration_version: 1,
            configuration,
            ports,
            completion,
            capabilities: Capabilities::default(),
        }
    }

    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Replaces the conventional ports.
    pub fn with_ports(mut self, ports: Vec<PortDescriptor>) -> Self {
        self.ports = ports;
        self
    }
}

impl FactoryMetadata {
    pub fn descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        let mut ports = self.ports.clone();
        ports.extend(self.bootstrap_ports()?);
        self.descriptor_with_ports(id, ports)
    }

    /// The descriptor without the host-added bootstrap ports. Plugins may
    /// describe their instances either way; the host exposes [`Self::descriptor`].
    pub fn data_descriptor(&self, id: ComponentId) -> anyhow::Result<ComponentDescriptor> {
        self.descriptor_with_ports(id, self.ports.clone())
    }

    fn descriptor_with_ports(
        &self,
        id: ComponentId,
        ports: Vec<PortDescriptor>,
    ) -> anyhow::Result<ComponentDescriptor> {
        let mut descriptor = ComponentDescriptor::try_new(id, ports)?;
        if let Some(kind) = self.capabilities.semantic_kind {
            descriptor = descriptor.with_semantic_kind(kind);
        }
        if let Some(progress) = self.capabilities.output_progress {
            descriptor = descriptor.with_output_progress(progress);
        }
        match &self.implementation.plugin {
            Some(plugin) => Ok(descriptor.with_plugin_identity(plugin.clone())?),
            None => Ok(descriptor),
        }
    }

    /// The graph bootstrap ports the host adds to every instance. A source
    /// relays its consumers' sessions from an optional provider on
    /// [`BOOTSTRAP_INPUT_PORT`] and serves them on [`BOOTSTRAP_OUTPUT_PORT`]. A
    /// transformer declaring provider bootstrap reads its snapshot from its
    /// inputs' bootstrap outputs, or from a local provider, on
    /// [`BOOTSTRAP_INPUT_PORT`]. A transformer serving output snapshots serves
    /// its committed output to downstream consumers' sessions on
    /// [`BOOTSTRAP_OUTPUT_PORT`]. Plugins never declare bootstrap ports.
    pub fn bootstrap_ports(&self) -> anyhow::Result<Vec<PortDescriptor>> {
        let port = |name: &str, direction| -> anyhow::Result<PortDescriptor> {
            Ok(PortDescriptor::bootstrap(
                PortId::try_new(name)?,
                direction,
                drasi_contracts::GraphChangeCodec::schema()
                    .descriptor()
                    .clone(),
                drasi_contracts::PipeRequirements::default(),
            ))
        };
        Ok(match self.role {
            ComponentRole::Source => vec![
                port(BOOTSTRAP_INPUT_PORT, PortDirection::Input)?,
                port(BOOTSTRAP_OUTPUT_PORT, PortDirection::Output)?,
            ],
            ComponentRole::Transformer => {
                let mut ports = Vec::new();
                if let Some(input) = self.capabilities.provider_bootstrap() {
                    let data = self
                        .ports
                        .iter()
                        .find(|p| p.id() == input && p.direction() == PortDirection::Input)
                        .ok_or_else(|| {
                            anyhow::anyhow!("bootstrap input {input} is not a data input")
                        })?;
                    ports.push(
                        PortDescriptor::bootstrap(
                            PortId::try_new(BOOTSTRAP_INPUT_PORT)?,
                            PortDirection::Input,
                            data.schema().clone(),
                            drasi_contracts::PipeRequirements::default(),
                        )
                        .for_data_port(input.clone()),
                    );
                }
                if self
                    .capabilities
                    .output_snapshots
                    .iter()
                    .any(|port| !self.capabilities.output_projections.contains_key(port))
                {
                    ports.push(port(BOOTSTRAP_OUTPUT_PORT, PortDirection::Output)?);
                }
                ports
            }
            _ => Vec::new(),
        })
    }

    /// The semantic kind of this factory's instances.
    pub fn semantic_kind(&self) -> ComponentSemanticKind {
        self.capabilities
            .semantic_kind
            .unwrap_or_else(|| ComponentSemanticKind::from(self.role))
    }

    pub fn validate(
        &self,
        plugin: &PluginIdentity,
        schemas: &[SchemaDescriptor],
    ) -> anyhow::Result<()> {
        self.implementation.validate()?;
        anyhow::ensure!(
            self.implementation.plugin.as_ref() == Some(plugin),
            "factory plugin provenance does not match its manifest"
        );
        anyhow::ensure!(
            self.configuration_version > 0,
            "invalid configuration version"
        );
        self.configuration.validate_definition()?;
        self.descriptor(ComponentId::try_new(
            "00000000-0000-0000-0000-000000000000",
        )?)?;
        anyhow::ensure!(
            self.ports
                .iter()
                .all(|port| port.kind() == drasi_contracts::PortKind::Data),
            "factories do not declare bootstrap ports; the host adds them"
        );
        let inputs = self
            .ports
            .iter()
            .filter(|p| p.direction() == PortDirection::Input)
            .count();
        let outputs = self.ports.len() - inputs;
        anyhow::ensure!(
            match self.role {
                ComponentRole::Source => inputs == 0 && outputs > 0,
                ComponentRole::Transformer => inputs > 0 && outputs > 0,
                ComponentRole::Reaction => inputs > 0 && outputs == 0,
                ComponentRole::Service => inputs == 0 && outputs == 0,
                // Plugins publish bootstrap providers as bootstrap factories.
                ComponentRole::BootstrapProvider => false,
            },
            "unsupported role or incompatible ports"
        );
        if let Some(kind) = self.capabilities.semantic_kind {
            anyhow::ensure!(
                matches!(
                    (self.role, kind),
                    (
                        ComponentRole::Transformer,
                        ComponentSemanticKind::Query
                            | ComponentSemanticKind::Source
                            | ComponentSemanticKind::Reaction
                    )
                ) || kind == ComponentSemanticKind::from(self.role),
                "factory declares semantic kind {kind:?} that its {:?} role cannot carry",
                self.role
            );
        }
        if let Some(progress) = self.capabilities.output_progress {
            anyhow::ensure!(
                outputs > 0
                    && (self.role != ComponentRole::Source || progress == OutputProgress::Origin),
                "factory declares invalid output progress for its role"
            );
        }
        anyhow::ensure!(
            (self.role == ComponentRole::Reaction) == self.completion.is_some(),
            "only reactions must declare a completion boundary"
        );
        for port in &self.ports {
            anyhow::ensure!(
                schemas.iter().any(|schema| schema == port.schema()),
                "port {} uses an undeclared or conflicting schema",
                port.id()
            );
            if let Some(completion) = self.completion {
                drasi_contracts::validate_reaction_completion(completion, port.requirements())?;
            }
        }
        self.validate_port_formats(schemas)?;
        let c = &self.capabilities;
        anyhow::ensure!(
            !c.readiness || c.control,
            "readiness requires the control interface"
        );
        anyhow::ensure!(
            !c.binds_inputs
                || matches!(
                    self.role,
                    ComponentRole::Reaction | ComponentRole::Transformer
                ),
            "binding inputs requires a reaction or transformer"
        );
        anyhow::ensure!(
            !c.input_binding_updates
                || matches!(
                    self.role,
                    ComponentRole::Reaction | ComponentRole::Transformer
                ),
            "input-binding updates require a reaction or transformer"
        );
        anyhow::ensure!(
            !c.reread_check || self.role == ComponentRole::Source,
            "a re-read check requires a source"
        );
        let mut update_modes = BTreeSet::new();
        for mode in &c.update_modes {
            anyhow::ensure!(update_modes.insert(mode), "duplicate update mode {mode:?}");
        }
        anyhow::ensure!(
            c.management
                == c.update_modes
                    .iter()
                    .any(|mode| *mode != ComponentUpdateMode::Recreate),
            "management must be declared exactly with a Pause or Stop update boundary"
        );
        anyhow::ensure!(
            !c.indexed_processing || (self.role == ComponentRole::Transformer && !c.transactional),
            "indexed processing requires a non-participant transformer"
        );
        anyhow::ensure!(
            !c.volatile_processing
                || (c.indexed_processing && c.committed_input_progress.is_some()),
            "volatile indexed processing requires its own input-progress publication"
        );
        anyhow::ensure!(
            !c.scheduled_processing
                || (c.indexed_processing
                    && c.committed_input_progress.is_some()
                    && c.wakeups
                    && !c.volatile_processing
                    && !c.non_atomic_publication),
            "scheduled processing requires atomic indexed progress and wakeups"
        );
        if let Some(input) = &c.committed_input_progress {
            anyhow::ensure!(
                c.indexed_processing
                    && self.ports.iter().any(|port| {
                        port.direction() == PortDirection::Input && port.id() == input
                    }),
                "committed input progress requires a declared indexed input"
            );
        }
        anyhow::ensure!(
            !c.durable_output
                || (c.indexed_processing
                    && c.committed_input_progress.is_some()
                    && c.startup_continuation),
            "durable output requires indexed progress and startup replay"
        );
        anyhow::ensure!(
            !c.non_atomic_publication || c.durable_output,
            "non-atomic publication requires indexed progress and durable output"
        );
        anyhow::ensure!(
            [
                &c.quiescent_bootstrap,
                &c.bounded_bootstrap,
                &c.durable_bootstrap
            ]
            .into_iter()
            .filter(|port| port.is_some())
            .count()
                <= 1,
            "a transformer declares at most one bootstrap input profile"
        );
        if let Some(input) = c
            .quiescent_bootstrap
            .as_ref()
            .or(c.bounded_bootstrap.as_ref())
        {
            anyhow::ensure!(
                self.role == ComponentRole::Transformer
                    && !c.transactional
                    && !c.indexed_processing
                    && self.ports.iter().any(|port| {
                        port.direction() == PortDirection::Input && port.id() == input
                    }),
                "volatile bootstrap requires a non-indexed, non-participant transformer input"
            );
        }
        if let Some(input) = &c.durable_bootstrap {
            anyhow::ensure!(
                c.indexed_processing && c.committed_input_progress.as_ref() == Some(input),
                "durable bootstrap requires the indexed input's committed progress"
            );
        }
        anyhow::ensure!(
            !c.bootstrap_optional
                || c.quiescent_bootstrap.is_some()
                || c.bounded_bootstrap.is_some(),
            "optional bootstrap requires a quiescent or bounded bootstrap input"
        );
        anyhow::ensure!(
            c.snapshot_inputs.is_empty() || self.role == ComponentRole::Reaction,
            "snapshot capability requires a reaction"
        );
        let mut snapshot_inputs = BTreeSet::new();
        for port in &c.snapshot_inputs {
            anyhow::ensure!(
                snapshot_inputs.insert(port),
                "duplicate snapshot input {port}"
            );
            anyhow::ensure!(
                self.ports
                    .iter()
                    .any(|p| p.id() == port && p.direction() == PortDirection::Input),
                "snapshot input {port} is not a declared input port"
            );
        }
        for (output, input) in &c.output_projections {
            anyhow::ensure!(
                self.ports
                    .iter()
                    .any(|p| p.id() == output && p.direction() == PortDirection::Output)
                    && self
                        .ports
                        .iter()
                        .any(|p| p.id() == input && p.direction() == PortDirection::Input),
                "state projection {output} must name a data output and a data input ({input})"
            );
        }
        for (kind, ports) in [
            ("snapshot", &c.output_snapshots),
            ("replay", &c.output_replays),
            ("follow", &c.output_follows),
            ("query", &c.output_queries),
        ] {
            let mut declared = BTreeSet::new();
            for port in ports {
                anyhow::ensure!(declared.insert(port), "duplicate output {kind} port {port}");
                anyhow::ensure!(
                    self.ports
                        .iter()
                        .any(|p| p.id() == port && p.direction() == PortDirection::Output),
                    "output {kind} port {port} is not a declared output port"
                );
            }
        }
        anyhow::ensure!(
            c.output_queries.is_empty() || self.semantic_kind() == ComponentSemanticKind::Query,
            "query read semantics require a declared query component"
        );
        anyhow::ensure!(
            !c.query_observations
                || (self.role == ComponentRole::Transformer && c.output_queries.len() == 1),
            "query observations require one registered query output on a transformer"
        );
        anyhow::ensure!(
            !c.query_recovery_views || c.query_observations,
            "query recovery views require canonical query observations"
        );
        anyhow::ensure!(
            !(c.continuations || c.wakeups || c.transactional)
                || self.role == ComponentRole::Transformer,
            "transformer capability on another role"
        );
        anyhow::ensure!(
            !c.startup_continuation || c.continuations,
            "startup continuation requires transformer continuations"
        );
        c.services.validate(self, outputs)?;
        anyhow::ensure!(!c.transactional || (inputs == 1 && outputs == 1
            && !c.wakeups && !c.continuations && !c.control && !c.readiness),
            "transaction participants must be linear and cannot own control, wakeups or continuations");
        Ok(())
    }

    pub fn validate_instance(
        &self,
        descriptor: &ComponentDescriptor,
        id: &ComponentId,
    ) -> anyhow::Result<()> {
        let data: Vec<_> = descriptor
            .ports()
            .iter()
            .filter(|port| port.kind() == PortKind::Data)
            .cloned()
            .collect();
        let bootstrap: Vec<_> = descriptor
            .ports()
            .iter()
            .filter(|port| port.kind() == PortKind::Bootstrap)
            .cloned()
            .collect();
        anyhow::ensure!(
            descriptor.id() == id
                && data == self.ports
                && (bootstrap.is_empty() || bootstrap == self.bootstrap_ports()?),
            "component descriptor differs from its factory contract"
        );
        anyhow::ensure!(
            descriptor.plugin_identity().is_none()
                || descriptor.plugin_identity() == self.implementation.plugin.as_ref(),
            "component changed plugin identity"
        );
        anyhow::ensure!(
            descriptor.semantic_kind().is_none()
                || descriptor.semantic_kind() == Some(self.semantic_kind()),
            "component claims unsupported semantic role"
        );
        anyhow::ensure!(
            descriptor.output_progress().is_none()
                || descriptor.output_progress() == self.capabilities.output_progress,
            "component claims unsupported output progress"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMetadata {
    pub abi_version: String,
    pub wire_version: u32,
    pub plugin: PluginIdentity,
    pub factories: Vec<FactoryMetadata>,
    pub schemas: Vec<SchemaDescriptor>,
}

impl PluginMetadata {
    /// Validate the base manifest. Export/load must also validate extension
    /// factories before accepting a plugin with no processing components.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            accepts_abi_version(&self.abi_version) && self.wire_version == abi::WIRE_VERSION,
            "unsupported plugin ABI or wire format"
        );
        drasi_contracts::validate_identifier("plugin", &self.plugin.id)?;
        drasi_contracts::validate_identifier("plugin version", &self.plugin.version)?;
        let mut schema_ids = BTreeSet::new();
        for schema in &self.schemas {
            anyhow::ensure!(
                schema_ids.insert((schema.id(), schema.version().value())),
                "duplicate schema identity/version"
            );
        }
        let mut factories = BTreeSet::new();
        for factory in &self.factories {
            factory.validate(&self.plugin, &self.schemas)?;
            anyhow::ensure!(
                factories.insert(&factory.implementation),
                "duplicate factory"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn optional_processing_capabilities_require_matching_contracts() -> anyhow::Result<()> {
        let schema = drasi_contracts::GraphChangeCodec::schema();
        let plugin = PluginIdentity {
            id: "startup-continuation-test".into(),
            version: "1".into(),
        };
        let mut metadata = FactoryMetadata {
            implementation: ImplementationIdentity::try_new("test/recovered", "1")?,
            role: ComponentRole::Transformer,
            configuration_version: 1,
            configuration: ConfigSchema::from_fields([]),
            ports: vec![
                PortDescriptor::new(
                    PortId::try_new("in")?,
                    PortDirection::Input,
                    schema.descriptor().clone(),
                    Default::default(),
                ),
                PortDescriptor::new(
                    PortId::try_new("out")?,
                    PortDirection::Output,
                    schema.descriptor().clone(),
                    Default::default(),
                ),
            ],
            completion: None,
            capabilities: Capabilities {
                startup_continuation: true,
                ..Default::default()
            },
        };
        metadata.implementation.plugin = Some(plugin.clone());
        let error = metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .expect_err("startup work requires declared continuation support");
        assert!(
            error.to_string().contains("startup continuation"),
            "{error:#}"
        );
        metadata.capabilities.continuations = true;
        metadata.validate(&plugin, &[schema.descriptor().clone()])?;
        metadata.capabilities.transactional = true;
        assert!(metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .is_err());
        metadata.capabilities.transactional = false;
        metadata.capabilities.committed_input_progress = Some(PortId::try_new("in")?);
        assert!(metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .is_err());
        metadata.capabilities.indexed_processing = true;
        metadata.validate(&plugin, &[schema.descriptor().clone()])?;
        metadata.capabilities.committed_input_progress = Some(PortId::try_new("missing")?);
        assert!(metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .is_err());
        metadata.capabilities.committed_input_progress = Some(PortId::try_new("in")?);
        metadata.capabilities.scheduled_processing = true;
        assert!(metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .is_err());
        metadata.capabilities.wakeups = true;
        metadata.validate(&plugin, &[schema.descriptor().clone()])?;
        metadata.capabilities.volatile_processing = true;
        assert!(metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .is_err());
        metadata.capabilities.volatile_processing = false;
        metadata.capabilities.non_atomic_publication = true;
        metadata.capabilities.durable_output = true;
        assert!(metadata
            .validate(&plugin, &[schema.descriptor().clone()])
            .is_err());
        Ok(())
    }

    #[test]
    fn field_schema_preserves_types_requiredness_and_closed_input() -> anyhow::Result<()> {
        let schema = ConfigSchema::from_fields([
            ("stream", ConfigType::String, true),
            ("count", ConfigType::Integer, false),
        ]);
        assert!(!schema.allow_additional);
        assert_eq!(schema.fields["stream"].value_type, ConfigType::String);
        assert!(schema.fields["stream"].required);
        assert!(!schema.fields["count"].required);
        assert!(schema.fields.values().all(|field| !field.secret));
        schema.validate(&json!({"stream": "events"}))?;
        schema.validate(&json!({"stream": "events", "count": 3}))?;
        assert!(schema.validate(&json!({})).is_err());
        assert!(schema.validate(&json!({"stream": 3})).is_err());
        assert!(schema
            .validate(&json!({"stream": "events", "extra": 1}))
            .is_err());
        assert!(!schema.allow_additional);
        Ok(())
    }
}

/// The binary header rule: the same major and minor before 1.0, afterwards the
/// same major with an older or equal minor.
fn accepts_abi_version(version: &str) -> bool {
    abi::accepts_abi_version(version)
}

#[cfg(test)]
mod abi_version_tests {
    #[test]
    fn accepts_only_this_pre_release_version() {
        assert!(super::accepts_abi_version(super::abi::ABI_VERSION));
        assert!(super::accepts_abi_version("0.1.7"));
        assert!(!super::accepts_abi_version("0.0.1"));
        assert!(!super::accepts_abi_version("0.2.0"));
        assert!(!super::accepts_abi_version("0.3.0"));
        assert!(!super::accepts_abi_version("0.1"));
        assert!(!super::accepts_abi_version("5.0.0"));
    }
}
